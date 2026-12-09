//! Explicit transactions.

use cactusdb_protocol::packstream::Pack;

use crate::admin::tx_failed;
use crate::convert::IntoValue;
use crate::error::{Error, Result};
use crate::pool::PooledConn;
use crate::query::QuerySpec;
use crate::result::{Holder, ResultSet};
use crate::session::Event;
use crate::summary::Summary;

/// An open transaction. It holds one connection and runs one statement at a time: a statement's
/// [`ResultSet`] borrows the transaction, so it must be read (or dropped) before the next one.
///
/// Dropping a transaction without [`commit`](Transaction::commit) rolls it back.
#[derive(Debug)]
pub struct Transaction {
    conn: Option<PooledConn>,
    fetch: i64,
    done: bool,
}

impl Transaction {
    pub(crate) fn new(conn: PooledConn, fetch: i64) -> Self {
        Transaction {
            conn: Some(conn),
            fetch,
            done: false,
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
    /// [`Graph::begin_read`](crate::Graph::begin_read).
    pub fn ro_query(&mut self, cypher: impl Into<String>) -> TxQuery<'_> {
        TxQuery {
            tx: self,
            spec: QuerySpec::new(cypher.into(), true),
        }
    }

    /// Makes the changes permanent. Returns the commit's bookmark, if the server gave one.
    ///
    /// # Errors
    /// The server refused the commit (the transaction is then over), or the connection failed.
    pub fn commit(mut self) -> Result<Option<String>> {
        self.done = true;
        let conn = self.conn.as_mut().expect("connection until drop");
        if conn.session.failed() {
            return Err(tx_failed());
        }
        let bytes = conn.session.commit();
        match conn.request(&bytes)? {
            Event::Commit(c) => Ok(c.bookmark),
            other => Err(other
                .into_error()
                .unwrap_or_else(|| Error::Protocol("unexpected answer to COMMIT".into()))),
        }
    }

    /// Discards the changes.
    ///
    /// # Errors
    /// The connection failed.
    pub fn rollback(mut self) -> Result<()> {
        self.done = true;
        let conn = self.conn.as_mut().expect("connection until drop");
        if conn.session.failed() {
            return conn.reset(); // a failed transaction can only be reset
        }
        let bytes = conn.session.rollback();
        match conn.request(&bytes)? {
            Event::Rollback => Ok(()),
            other => Err(other
                .into_error()
                .unwrap_or_else(|| Error::Protocol("unexpected answer to ROLLBACK".into()))),
        }
    }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        if let Some(conn) = self.conn.as_mut()
            && conn.session.in_tx()
            && !conn.session.failed()
            && !conn.broken
        {
            let bytes = conn.session.rollback();
            let _ = conn.request(&bytes); // best effort: otherwise the pool resets it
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
    ///
    /// # Errors
    /// As [`Query::execute`](crate::Query::execute); a failure also ends the transaction's
    /// usefulness: roll it back.
    pub fn execute(self) -> Result<ResultSet<'t>> {
        let TxQuery { tx, spec } = self;
        let params = spec.params_pack()?;
        let fetch = tx.fetch;
        let conn = tx.conn.as_mut().expect("connection until drop");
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
    }

    /// Runs the statement and discards its rows. Returns the [`Summary`].
    pub fn run(self) -> Result<Summary> {
        self.execute()?.consume()
    }
}
