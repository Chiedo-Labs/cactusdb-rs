//! Explicit transactions (async).

use cactusdb_protocol::packstream::Pack;

use super::pool::PooledConn;
use super::result::{Holder, ResultSet};
use crate::admin::tx_failed;
use crate::convert::IntoValue;
use crate::error::{Error, Result};
use crate::query::QuerySpec;
use crate::session::Event;
use crate::summary::Summary;

/// An open transaction: one connection, one statement at a time (a statement's [`ResultSet`]
/// borrows the transaction).
///
/// Dropping a transaction without [`commit`](Transaction::commit) cannot `await` a rollback; the
/// connection is reset (which rolls back) when the pool next hands it out. Call
/// [`rollback`](Transaction::rollback) to do it now.
#[derive(Debug)]
pub struct Transaction {
    conn: Option<PooledConn>,
    fetch: i64,
}

impl Transaction {
    pub(crate) fn new(conn: PooledConn, fetch: i64) -> Self {
        Transaction {
            conn: Some(conn),
            fetch,
        }
    }

    /// A statement in this transaction. Whether the transaction may write was decided when it began.
    pub fn query(&mut self, cypher: impl Into<String>) -> TxQuery<'_> {
        TxQuery {
            tx: self,
            spec: QuerySpec::new(cypher.into(), false),
        }
    }

    /// Same as [`query`](Transaction::query); a read-only transaction is chosen with
    /// [`Graph::begin_read`](super::Graph::begin_read).
    pub fn ro_query(&mut self, cypher: impl Into<String>) -> TxQuery<'_> {
        TxQuery {
            tx: self,
            spec: QuerySpec::new(cypher.into(), true),
        }
    }

    /// Brings the connection to a state where a new request can be sent, after a result was
    /// dropped unread or a future was cancelled.
    async fn ready(&mut self) -> Result<&mut PooledConn> {
        let conn = self.conn.as_mut().expect("connection until drop");
        if conn.writing || conn.broken {
            return Err(Error::Protocol(
                "a request of this transaction was cancelled part-way; the transaction is lost"
                    .into(),
            ));
        }
        if conn.session.owed() > 0 || conn.session.streaming() {
            conn.settle().await?;
        }
        Ok(conn)
    }

    /// Makes the changes permanent. Returns the commit's bookmark, if the server gave one.
    pub async fn commit(mut self) -> Result<Option<String>> {
        let conn = self.ready().await?;
        if conn.session.failed() {
            return Err(tx_failed());
        }
        let bytes = conn.session.commit();
        match conn.request(&bytes).await? {
            Event::Commit(c) => Ok(c.bookmark),
            other => Err(other
                .into_error()
                .unwrap_or_else(|| Error::Protocol("unexpected answer to COMMIT".into()))),
        }
    }

    /// Discards the changes.
    pub async fn rollback(mut self) -> Result<()> {
        let conn = self.ready().await?;
        if conn.session.failed() {
            return conn.reset().await; // a failed transaction can only be reset
        }
        let bytes = conn.session.rollback();
        match conn.request(&bytes).await? {
            Event::Rollback => Ok(()),
            other => Err(other
                .into_error()
                .unwrap_or_else(|| Error::Protocol("unexpected answer to ROLLBACK".into()))),
        }
    }
}

/// A statement of a transaction. It has no time limit of its own: set one with
/// [`TxOptions::timeout`](crate::TxOptions::timeout) when the transaction begins.
#[derive(Debug)]
#[must_use = "a query does nothing until it is executed"]
pub struct TxQuery<'t> {
    tx: &'t mut Transaction,
    spec: QuerySpec,
}

impl<'t> TxQuery<'t> {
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

    /// Runs the statement.
    pub async fn execute(self) -> Result<ResultSet<'t>> {
        let TxQuery { tx, spec } = self;
        let params = spec.params_pack()?;
        let fetch = tx.fetch;
        let conn = tx.ready().await?;
        if conn.session.failed() {
            return Err(tx_failed());
        }
        ResultSet::start(
            Holder::Borrowed(conn),
            &spec.cypher,
            params,
            Pack::Map(vec![]),
            fetch,
        )
        .await
    }

    /// Runs the statement and discards its rows. Returns the [`Summary`].
    pub async fn run(self) -> Result<Summary> {
        self.execute().await?.consume().await
    }
}
