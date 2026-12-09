//! The async result: rows streamed from the server in batches.

use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use cactusdb_protocol::packstream::Pack;

use super::pool::PooledConn;
use super::transport::Conn;
use crate::error::{Error, Result};
use crate::row::Row;
use crate::session::Event;
use crate::stream::{Action, ResultCore};
use crate::summary::Summary;

pub(crate) enum Holder<'a> {
    Owned(PooledConn),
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

struct Inner<'a> {
    holder: Holder<'a>,
    core: ResultCore,
    fetch: i64,
}

impl Inner<'_> {
    async fn next_row(&mut self) -> Option<Result<Row>> {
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
                    if let Err(e) = conn.send(&bytes).await {
                        self.core.fail();
                        return Some(Err(e));
                    }
                    self.core.request_sent();
                }
                Action::Read => match self.holder.conn().read_event().await {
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
}

type InFlight<'a> = Pin<Box<dyn Future<Output = (Inner<'a>, Option<Result<Row>>)> + Send + 'a>>;

/// The rows of a statement, read as you pull them with [`next`](ResultSet::next) (or as a
/// [`Stream`](futures_core::Stream)).
///
/// It holds a connection until it is finished or dropped. Dropping it early cannot `await`, so the
/// connection is reset when it is next checked out; read to the end, or call
/// [`consume`](ResultSet::consume), to hand the connection back clean.
#[must_use = "a result holds a connection until it is read or dropped"]
pub struct ResultSet<'a> {
    columns: Arc<[String]>,
    inner: Option<Inner<'a>>,
    in_flight: Option<InFlight<'a>>,
}

impl std::fmt::Debug for ResultSet<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResultSet")
            .field("columns", &self.columns)
            .finish_non_exhaustive()
    }
}

impl<'a> ResultSet<'a> {
    pub(crate) async fn start(
        mut holder: Holder<'a>,
        cypher: &str,
        params: Pack,
        extra: Pack,
        fetch: i64,
    ) -> Result<ResultSet<'a>> {
        let conn = holder.conn();
        let mut bytes = conn.session.run(cypher, params, extra);
        bytes.extend(conn.session.pull(fetch));
        conn.send(&bytes).await?;
        let run = match conn.read_event().await? {
            Event::Run(r) => r,
            other => {
                return Err(other
                    .into_error()
                    .unwrap_or_else(|| Error::Protocol("unexpected answer to RUN".into())));
            }
        };
        let core = ResultCore::opened(run.fields, run.t_first);
        Ok(ResultSet {
            columns: Arc::clone(&core.columns),
            inner: Some(Inner {
                holder,
                core,
                fetch,
            }),
            in_flight: None,
        })
    }

    /// The column names.
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// What the statement did; `None` until the last row has been read.
    pub fn summary(&self) -> Option<&Summary> {
        self.inner.as_ref().and_then(|i| i.core.summary())
    }

    fn poll_in_flight(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Row>>> {
        let Some(fut) = self.in_flight.as_mut() else {
            return Poll::Ready(None);
        };
        match fut.as_mut().poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready((inner, item)) => {
                self.inner = Some(inner);
                self.in_flight = None;
                Poll::Ready(item)
            }
        }
    }

    fn poll_next_row(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Row>>> {
        if self.in_flight.is_some() {
            return self.poll_in_flight(cx);
        }
        let Some(inner) = self.inner.as_mut() else {
            return Poll::Ready(None);
        };
        // Rows already buffered cost no I/O and no allocation.
        if let Some(row) = inner.core.try_pop() {
            return Poll::Ready(Some(Ok(row)));
        }
        if inner.core.is_finished() {
            return Poll::Ready(None);
        }
        let mut inner = self.inner.take().expect("checked above");
        self.in_flight = Some(Box::pin(async move {
            let item = inner.next_row().await;
            (inner, item)
        }));
        self.poll_in_flight(cx)
    }

    /// The next row, `None` at the end of the result.
    pub async fn next(&mut self) -> Option<Result<Row>> {
        poll_fn(|cx| self.poll_next_row(cx)).await
    }

    /// Reads every row.
    ///
    /// # Errors
    /// The first error of the stream; rows before it are lost.
    pub async fn collect_rows(mut self) -> Result<Vec<Row>> {
        let mut rows = Vec::new();
        while let Some(r) = self.next().await {
            rows.push(r?);
        }
        Ok(rows)
    }

    /// The only row of the result.
    ///
    /// # Errors
    /// [`Error::Decode`] if the result has no rows or more than one.
    pub async fn single(mut self) -> Result<Row> {
        let Some(first) = self.next().await else {
            return Err(Error::Decode("expected exactly one row, found none".into()));
        };
        let first = first?;
        if self.next().await.transpose()?.is_some() {
            return Err(Error::Decode("expected exactly one row, found more".into()));
        }
        Ok(first)
    }

    /// Discards the rows that are left (the server skips them) and returns the summary. Leaves the
    /// connection clean.
    pub async fn consume(mut self) -> Result<Summary> {
        if self.in_flight.is_some() {
            poll_fn(|cx| self.poll_in_flight(cx)).await.transpose()?;
        }
        let Some(mut inner) = self.inner.take() else {
            return Err(Error::Protocol(
                "the result was lost to a failed read".into(),
            ));
        };
        inner.core.start_discarding();
        while let Some(r) = inner.next_row().await {
            r?;
        }
        inner
            .core
            .take_summary()
            .ok_or_else(|| Error::Protocol("the result ended without a summary".into()))
    }
}

impl futures_core::Stream for ResultSet<'_> {
    type Item = Result<Row>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut().poll_next_row(cx)
    }
}
