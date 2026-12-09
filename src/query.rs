//! What a query is, independent of how it is sent.

use std::time::Duration;

use cactusdb_protocol::message::build;
use cactusdb_protocol::packstream::Pack;

use crate::convert::IntoValue;
use crate::error::{Error, Result};
use crate::value::Value;

/// A statement with its parameters and options.
#[derive(Debug, Clone)]
pub(crate) struct QuerySpec {
    pub(crate) cypher: String,
    pub(crate) params: Vec<(String, Value)>,
    pub(crate) timeout: Option<Duration>,
    pub(crate) read_only: bool,
}

impl QuerySpec {
    pub(crate) fn new(cypher: String, read_only: bool) -> Self {
        QuerySpec {
            cypher,
            params: Vec::new(),
            timeout: None,
            read_only,
        }
    }

    /// Sets a parameter; a later value for the same name replaces the earlier one.
    pub(crate) fn set(&mut self, name: String, value: Value) {
        match self.params.iter_mut().find(|(k, _)| *k == name) {
            Some(slot) => slot.1 = value,
            None => self.params.push((name, value)),
        }
    }

    pub(crate) fn set_all<K: Into<String>, V: IntoValue>(
        &mut self,
        params: impl IntoIterator<Item = (K, V)>,
    ) {
        for (k, v) in params {
            self.set(k.into(), v.into_value());
        }
    }

    pub(crate) fn params_pack(&self) -> Result<Pack> {
        let mut out = Vec::with_capacity(self.params.len());
        for (k, v) in &self.params {
            let p = v
                .to_pack()
                .map_err(|e| Error::InvalidArgument(format!("parameter `${k}`: {}", strip(&e))))?;
            out.push((k.clone(), p));
        }
        Ok(Pack::Map(out))
    }
}

fn strip(e: &Error) -> String {
    match e {
        Error::InvalidArgument(m) => m.clone(),
        other => other.to_string(),
    }
}

/// The `extra` map of `RUN` (autocommit) or `BEGIN`: `db`, `mode`, `tx_timeout`.
pub(crate) fn extra(
    graph: Option<&str>,
    read_only: bool,
    timeout: Option<Duration>,
) -> Result<Pack> {
    let mut extra = build::extra(graph, read_only.then_some("r"));
    if let (Some(t), Pack::Map(m)) = (timeout, &mut extra) {
        if t.is_zero() {
            return Err(Error::InvalidArgument(
                "a timeout must be greater than zero".into(),
            ));
        }
        let ms = i64::try_from(t.as_millis().max(1)).unwrap_or(i64::MAX);
        m.push(("tx_timeout".into(), Pack::Int(ms)));
    }
    Ok(extra)
}

/// Options of an explicit transaction.
#[derive(Debug, Clone, Copy, Default)]
pub struct TxOptions {
    pub(crate) read_only: bool,
    pub(crate) timeout: Option<Duration>,
}

impl TxOptions {
    /// Options for a read-write transaction with no time limit of its own.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads only: a write fails with `Neo.ClientError.General.ReadOnly`.
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }

    /// A time limit the server enforces on the whole transaction.
    pub fn timeout(mut self, d: Duration) -> Self {
        self.timeout = Some(d);
        self
    }
}

/// Graph names that `CREATE GRAPH` and `DROP GRAPH` can carry safely: the server reads them as a
/// word of a statement, so anything else would change the statement.
pub(crate) fn check_graph_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 63
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if ok {
        Ok(())
    } else {
        Err(Error::InvalidArgument(format!(
            "graph name `{name}`: use 1 to 63 letters, digits, `.`, `_` or `-`"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_parameters_replace_earlier_ones() {
        let mut q = QuerySpec::new("RETURN $a".into(), false);
        q.set("a".into(), Value::Int(1));
        q.set("a".into(), Value::Int(2));
        q.set_all([("b", 3)]);
        let Pack::Map(m) = q.params_pack().unwrap() else {
            panic!()
        };
        assert_eq!(
            m,
            vec![
                ("a".to_string(), Pack::Int(2)),
                ("b".to_string(), Pack::Int(3))
            ]
        );
    }

    #[test]
    fn extra_carries_graph_mode_and_timeout() {
        let p = extra(Some("social"), true, Some(Duration::from_millis(1500))).unwrap();
        assert_eq!(p.get("db"), Some(&Pack::str("social")));
        assert_eq!(p.get("mode"), Some(&Pack::str("r")));
        assert_eq!(p.get("tx_timeout"), Some(&Pack::Int(1500)));
        let p = extra(None, false, None).unwrap();
        assert_eq!(p, Pack::Map(vec![]));
        assert!(extra(None, false, Some(Duration::ZERO)).is_err());
    }

    #[test]
    fn graph_names_cannot_inject_statements() {
        assert!(check_graph_name("social-2.v1_x").is_ok());
        for bad in ["", "a b", "a;DROP", "`x`", &"x".repeat(64)] {
            assert!(check_graph_name(bad).is_err(), "{bad}");
        }
    }
}
