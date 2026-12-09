//! What a statement did, available once its result is fully read.

use std::time::Duration;

use cactusdb_protocol::metadata::{PullSuccess, QueryType as WireType, Stats};

use crate::value::Value;

/// The kind of statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum QueryType {
    /// Only read.
    ReadOnly,
    /// Wrote and did not read.
    WriteOnly,
    /// Read and wrote.
    ReadWrite,
    /// Changed the schema (an index or a constraint).
    Schema,
}

/// What a statement changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Counters {
    /// The statement changed something (possibly something with no counter, like removed properties).
    pub contains_updates: bool,
    /// Nodes created.
    pub nodes_created: u64,
    /// Nodes deleted.
    pub nodes_deleted: u64,
    /// Relationships created.
    pub relationships_created: u64,
    /// Relationships deleted.
    pub relationships_deleted: u64,
    /// Properties set.
    pub properties_set: u64,
    /// Labels added.
    pub labels_added: u64,
    /// Labels removed.
    pub labels_removed: u64,
    /// Indexes added.
    pub indexes_added: u64,
    /// Indexes removed.
    pub indexes_removed: u64,
    /// Constraints added.
    pub constraints_added: u64,
    /// Constraints removed.
    pub constraints_removed: u64,
}

impl From<&Stats> for Counters {
    fn from(s: &Stats) -> Self {
        Counters {
            contains_updates: s.contains_updates,
            nodes_created: s.nodes_created,
            nodes_deleted: s.nodes_deleted,
            relationships_created: s.relationships_created,
            relationships_deleted: s.relationships_deleted,
            properties_set: s.properties_set,
            labels_added: s.labels_added,
            labels_removed: s.labels_removed,
            indexes_added: s.indexes_added,
            indexes_removed: s.indexes_removed,
            constraints_added: s.constraints_added,
            constraints_removed: s.constraints_removed,
        }
    }
}

/// The summary of a finished result.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Summary {
    /// The kind of statement, if the server said.
    pub query_type: Option<QueryType>,
    /// What the statement changed.
    pub counters: Counters,
    /// The graph the statement ran on.
    pub graph: Option<String>,
    /// The bookmark of the commit (autocommit statements).
    pub bookmark: Option<String>,
    /// Time until the first record was available, as the server measured it.
    pub result_available_after: Option<Duration>,
    /// Time until the last record was consumed, as the server measured it.
    pub result_consumed_after: Option<Duration>,
    /// The plan of an `EXPLAIN`, as the server sent it.
    pub plan: Option<Value>,
    /// The profiled plan of a `PROFILE`, as the server sent it.
    pub profile: Option<Value>,
}

fn millis(ms: Option<i64>) -> Option<Duration> {
    ms.and_then(|m| u64::try_from(m).ok())
        .map(Duration::from_millis)
}

impl Summary {
    pub(crate) fn from_wire(t_first: Option<i64>, p: PullSuccess) -> Summary {
        Summary {
            query_type: p.query_type.map(|t| match t {
                WireType::ReadOnly => QueryType::ReadOnly,
                WireType::WriteOnly => QueryType::WriteOnly,
                WireType::ReadWrite => QueryType::ReadWrite,
                WireType::Schema => QueryType::Schema,
            }),
            counters: p.stats.as_ref().map(Counters::from).unwrap_or_default(),
            graph: p.db,
            bookmark: p.bookmark,
            result_available_after: millis(t_first),
            result_consumed_after: millis(p.t_last),
            plan: p.plan.and_then(|v| Value::from_pack(v).ok()),
            profile: p.profile.and_then(|v| Value::from_pack(v).ok()),
        }
    }
}
