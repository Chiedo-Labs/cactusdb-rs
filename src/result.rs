//! The result of a statement: rows streamed from the server in batches.

use cactusdb_protocol::packstream::Pack;

use crate::error::{Error, Result};
use crate::pool::PooledConn;
use crate::row::Row;
use crate::session::Event;
use crate::stream::{Action, ResultCore};
use crate::summary::Summary;
use crate::transport::blocking::Conn;

/// Who owns the connection a result reads from.
pub(crate) enum Holder<'a> {
    /// A connection on loan from the pool: it goes back when the result is dropped.
    Owned(PooledConn),
    /// The connection of a transaction.
    Borrowed(&'a mut Conn),
    /// The result finished and handed its connection back.
    Released,
}

impl Holder<'_> {
    fn conn(&mut self) -> &mut Conn {
        match self {
            Holder::Owned(p) => p,
            Holder::Borrowed(c) => c,
            Holder::Released => unreachable!("a finished result does no I/O"),
        }
    }

    /// Gives a pooled connection back as soon as the result is finished, not when it is dropped.
    fn release(&mut self) {
        if matches!(self, Holder::Owned(_)) {
            *self = Holder::Released;
        }
    }
}

/// The rows of a statement, read as you iterate.
///
/// `ResultSet` is an [`Iterator`] of `Result<Row>`. It holds a connection until it is finished or
/// dropped; dropping it early tells the server to discard the rest, so an unread result does not
/// pin a snapshot. After the last row, [`summary`](ResultSet::summary) says what the statement did.
#[must_use = "a result holds a connection until it is read or dropped"]
pub struct ResultSet<'a> {
    holder: Holder<'a>,
    core: ResultCore,
    fetch: i64,
}

impl std::fmt::Debug for ResultSet<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResultSet")
            .field("columns", &self.core.columns)
            .finish_non_exhaustive()
    }
}

impl<'a> ResultSet<'a> {
    /// Sends `RUN` and the first `PULL` together and reads the answer to `RUN`.
    pub(crate) fn start(
        mut holder: Holder<'a>,
        cypher: &str,
        params: Pack,
        extra: Pack,
        fetch: i64,
    ) -> Result<ResultSet<'a>> {
        let conn = holder.conn();
        let mut bytes = conn.session.run(cypher, params, extra);
        bytes.extend(conn.session.pull(fetch));
        conn.send(&bytes)?;
        let run = match conn.read_event()? {
            Event::Run(r) => r,
            other => {
                return Err(other
                    .into_error()
                    .unwrap_or_else(|| Error::Protocol("unexpected answer to RUN".into())));
            }
        };
        Ok(ResultSet {
            holder,
            core: ResultCore::opened(run.fields, run.t_first),
            fetch,
        })
    }

    /// The column names.
    pub fn columns(&self) -> &[String] {
        &self.core.columns
    }

    /// What the statement did; `None` until the last row has been read.
    pub fn summary(&self) -> Option<&Summary> {
        self.core.summary()
    }

    fn next_row(&mut self) -> Option<Result<Row>> {
        loop {
            match self.core.next_action() {
                Action::Row(r) => return Some(Ok(r)),
                Action::Done => {
                    self.holder.release();
                    return None;
                }
                a @ (Action::SendPull | Action::SendDiscard) => {
                    let conn = self.holder.conn();
                    let bytes = if matches!(a, Action::SendPull) {
                        conn.session.pull(self.fetch)
                    } else {
                        conn.session.discard()
                    };
                    if let Err(e) = conn.send(&bytes) {
                        self.core.fail();
                        return Some(Err(e));
                    }
                    self.core.request_sent();
                }
                Action::Read => match self.holder.conn().read_event() {
                    Ok(ev) => {
                        if let Err(e) = self.core.on_event(ev) {
                            return Some(Err(e));
                        }
                    }
                    Err(e) => {
                        self.core.fail();
                        return Some(Err(e));
                    }
                },
            }
        }
    }

    /// Reads every row.
    ///
    /// # Errors
    /// The first error of the stream; rows before it are lost.
    pub fn collect_rows(self) -> Result<Vec<Row>> {
        self.collect()
    }

    /// The only row of the result.
    ///
    /// # Errors
    /// [`Error::Decode`] if the result has no rows or more than one.
    pub fn single(mut self) -> Result<Row> {
        let Some(first) = self.next_row() else {
            return Err(Error::Decode("expected exactly one row, found none".into()));
        };
        let first = first?;
        if self.next_row().transpose()?.is_some() {
            return Err(Error::Decode("expected exactly one row, found more".into()));
        }
        Ok(first)
    }

    /// Discards the rows that are left (the server skips them) and returns the summary.
    ///
    /// # Errors
    /// The statement's failure, if it fails while finishing.
    pub fn consume(mut self) -> Result<Summary> {
        self.core.start_discarding();
        while let Some(r) = self.next_row() {
            r?;
        }
        self.core
            .take_summary()
            .ok_or_else(|| Error::Protocol("the result ended without a summary".into()))
    }
}

impl Iterator for ResultSet<'_> {
    type Item = Result<Row>;

    fn next(&mut self) -> Option<Self::Item> {
        self.next_row()
    }
}

impl Drop for ResultSet<'_> {
    fn drop(&mut self) {
        if !self.core.is_finished() {
            self.core.start_discarding();
            while self.next_row().is_some() {}
        }
    }
}
