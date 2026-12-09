//! A graph handle and its query builder.

use std::sync::Arc;
use std::time::Duration;

use cactusdb_protocol::packstream::Pack;

use crate::client::Client;
use crate::convert::IntoValue;
use crate::error::{Error, Result};
use crate::query::{QuerySpec, TxOptions, extra};
use crate::result::{Holder, ResultSet};
use crate::session::Event;
use crate::summary::Summary;
use crate::tx::Transaction;

/// A graph on the server: a cheap, cloneable, `Send + Sync` handle. Queries take a connection from
/// the client's pool for as long as they run.
#[derive(Debug, Clone)]
pub struct Graph {
    pub(crate) client: Client,
    /// `None` runs on the server's default graph.
    pub(crate) name: Option<Arc<str>>,
}

impl Graph {
    /// The graph's name, or `None` for the server's default graph.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// A statement that may write.
    pub fn query(&self, cypher: impl Into<String>) -> Query {
        Query {
            graph: self.clone(),
            spec: QuerySpec::new(cypher.into(), false),
        }
    }

    /// A statement that must not write: the server runs it in read mode and refuses a write.
    pub fn ro_query(&self, cypher: impl Into<String>) -> Query {
        Query {
            graph: self.clone(),
            spec: QuerySpec::new(cypher.into(), true),
        }
    }

    /// Starts a read-write transaction.
    pub fn begin(&self) -> Result<Transaction> {
        self.begin_with(TxOptions::new())
    }

    /// Starts a read-only transaction: all its statements see one snapshot.
    pub fn begin_read(&self) -> Result<Transaction> {
        self.begin_with(TxOptions::new().read_only())
    }

    /// Starts a transaction with options (read-only, a time limit).
    pub fn begin_with(&self, options: TxOptions) -> Result<Transaction> {
        let pool = &self.client.inner.pool;
        let timeout = options.timeout.or(pool.cfg.query_timeout);
        let extra = extra(self.name(), options.read_only, timeout)?;
        let mut conn = pool.acquire()?;
        let bytes = conn.session.begin(extra);
        match conn.request(&bytes)? {
            Event::Begin => Ok(Transaction::new(conn, pool.cfg.fetch_size)),
            other => Err(other
                .into_error()
                .unwrap_or_else(|| Error::Protocol("unexpected answer to BEGIN".into()))),
        }
    }
}

/// A statement being built: add parameters and a time limit, then [`execute`](Query::execute).
#[derive(Debug, Clone)]
#[must_use = "a query does nothing until it is executed"]
pub struct Query {
    graph: Graph,
    spec: QuerySpec,
}

impl Query {
    /// Sets a parameter (`$name` in the statement). Setting a name twice keeps the last value.
    pub fn param(mut self, name: impl Into<String>, value: impl IntoValue) -> Self {
        self.spec.set(name.into(), value.into_value());
        self
    }

    /// Sets several parameters.
    pub fn params<K: Into<String>, V: IntoValue>(
        mut self,
        params: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        self.spec.set_all(params);
        self
    }

    /// A time limit the server enforces on this statement.
    pub fn timeout(mut self, limit: Duration) -> Self {
        self.spec.timeout = Some(limit);
        self
    }

    /// Runs the statement. Rows are read from the returned [`ResultSet`] as you iterate it.
    ///
    /// # Errors
    /// A statement the server rejects (syntax, a write in `ro_query`, ...), a parameter that cannot
    /// be sent, or a connection problem.
    pub fn execute(self) -> Result<ResultSet<'static>> {
        let pool = &self.graph.client.inner.pool;
        let timeout = self.spec.timeout.or(pool.cfg.query_timeout);
        let extra = extra(self.graph.name(), self.spec.read_only, timeout)?;
        let params: Pack = self.spec.params_pack()?;
        let conn = pool.acquire()?;
        ResultSet::start(
            Holder::Owned(conn),
            &self.spec.cypher,
            params,
            extra,
            pool.cfg.fetch_size,
        )
    }

    /// Runs the statement and discards its rows: for writes and schema statements. Returns the
    /// [`Summary`] (what changed).
    pub fn run(self) -> Result<Summary> {
        self.execute()?.consume()
    }
}
