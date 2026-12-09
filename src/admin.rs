//! Graph administration results, shared by both clients.

use crate::error::{Error, Result};
use crate::row::Row;

/// One graph of the server, as `SHOW GRAPHS` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GraphInfo {
    /// The graph's (lower-case) name.
    pub name: String,
    /// `true` for the graph used when a client selects none.
    pub is_default: bool,
    /// The number of nodes.
    pub nodes: u64,
    /// The number of relationships.
    pub relationships: u64,
    /// The log sequence number of the last committed write.
    pub lsn: u64,
}

pub(crate) fn graph_infos(rows: Vec<Row>) -> Result<Vec<GraphInfo>> {
    rows.iter()
        .map(|r| {
            Ok(GraphInfo {
                name: r.get("name")?,
                is_default: r.get("default")?,
                nodes: r.get("nodes")?,
                relationships: r.get("relationships")?,
                lsn: r.get("lsn")?,
            })
        })
        .collect::<Result<_, Error>>()
}

/// The error for using a transaction after one of its statements failed.
pub(crate) fn tx_failed() -> Error {
    Error::Server {
        code: "Neo.ClientError.Transaction.TransactionMarkedAsFailed".into(),
        message:
            "a statement of this transaction failed; roll it back (or drop it) and start a new one"
                .into(),
    }
}
