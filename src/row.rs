//! One row of a result.

use std::sync::Arc;

use cactusdb_protocol::packstream::Pack;

use crate::convert::FromValue;
use crate::error::{Error, Result};
use crate::value::Value;

/// A row: the values of one record, addressed by column name or position.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    columns: Arc<[String]>,
    values: Vec<Value>,
}

impl Row {
    pub(crate) fn from_record(columns: &Arc<[String]>, record: Vec<Pack>) -> Result<Row> {
        if record.len() != columns.len() {
            return Err(Error::Protocol(format!(
                "a record has {} values for {} columns",
                record.len(),
                columns.len()
            )));
        }
        Ok(Row {
            columns: Arc::clone(columns),
            values: record
                .into_iter()
                .map(Value::from_pack)
                .collect::<Result<_>>()?,
        })
    }

    /// The column names, in order.
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// The values, in column order.
    pub fn values(&self) -> &[Value] {
        &self.values
    }

    /// The values, consuming the row.
    pub fn into_values(self) -> Vec<Value> {
        self.values
    }

    /// The number of columns.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// `true` if the row has no columns.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// The value in column `name`, if there is one (the first, if the name is repeated).
    pub fn value(&self, name: &str) -> Option<&Value> {
        self.columns
            .iter()
            .position(|c| c == name)
            .map(|i| &self.values[i])
    }

    /// Reads column `name` as `T`.
    ///
    /// # Errors
    /// [`Error::Decode`] if there is no such column or the value is not a `T`.
    pub fn get<T: FromValue>(&self, name: &str) -> Result<T> {
        let Some(i) = self.columns.iter().position(|c| c == name) else {
            return Err(Error::Decode(format!(
                "no column `{name}` (columns: {})",
                self.columns.join(", ")
            )));
        };
        T::from_value(self.values[i].clone())
            .map_err(|e| Error::Decode(format!("column `{name}`: {}", strip(&e))))
    }

    /// Reads the column at position `index` as `T`.
    ///
    /// # Errors
    /// [`Error::Decode`] if the index is out of range or the value is not a `T`.
    pub fn get_at<T: FromValue>(&self, index: usize) -> Result<T> {
        let Some(v) = self.values.get(index) else {
            return Err(Error::Decode(format!(
                "no column {index} (the row has {})",
                self.values.len()
            )));
        };
        T::from_value(v.clone())
            .map_err(|e| Error::Decode(format!("column {index}: {}", strip(&e))))
    }
}

fn strip(e: &Error) -> String {
    match e {
        Error::Decode(m) => m.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> Row {
        let cols: Arc<[String]> = Arc::from(vec!["name".to_string(), "age".to_string()]);
        Row::from_record(&cols, vec![Pack::str("Ada"), Pack::Int(36)]).unwrap()
    }

    #[test]
    fn typed_access_by_name_and_position() {
        let r = row();
        assert_eq!(r.get::<String>("name").unwrap(), "Ada");
        assert_eq!(r.get_at::<i64>(1).unwrap(), 36);
        assert_eq!(r.value("age"), Some(&Value::Int(36)));
        let e = r.get::<String>("age").unwrap_err().to_string();
        assert!(
            e.contains("column `age`") && e.contains("expected a string"),
            "{e}"
        );
        let e = r.get::<i64>("nope").unwrap_err().to_string();
        assert!(e.contains("name, age"), "{e}");
        assert!(r.get_at::<i64>(5).is_err());
    }

    #[test]
    fn wrong_arity_is_a_protocol_error() {
        let cols: Arc<[String]> = Arc::from(vec!["a".to_string()]);
        assert!(matches!(
            Row::from_record(&cols, vec![]),
            Err(Error::Protocol(_))
        ));
    }
}
