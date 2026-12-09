//! Converting Rust values to query parameters ([`IntoValue`]) and result values to Rust types
//! ([`FromValue`]).

use std::collections::{BTreeMap, HashMap};

use crate::error::{Error, Result};
use crate::value::*;

/// A type that can be sent as a query parameter.
///
/// Implemented for booleans, integers up to 64 bits (not `u64` and `usize`, which may not fit: use
/// `i64::try_from`), floats, strings, `Option`, `Vec`, slices, arrays, maps with string keys, the
/// temporal and point types, and [`Value`] itself. Byte arrays are `Value::Bytes` (which CactusDB 0.1
/// does not accept as a parameter).
pub trait IntoValue {
    /// Converts to a [`Value`].
    fn into_value(self) -> Value;
}

/// A type that can be read from a result [`Value`].
pub trait FromValue: Sized {
    /// Converts, or explains why the value has the wrong type or is out of range.
    fn from_value(value: Value) -> Result<Self>;
}

fn mismatch<T>(expected: &str, found: &Value) -> Result<T> {
    Err(Error::Decode(format!(
        "expected {expected}, found {}",
        found.type_name()
    )))
}

impl IntoValue for Value {
    fn into_value(self) -> Value {
        self
    }
}
impl IntoValue for bool {
    fn into_value(self) -> Value {
        Value::Bool(self)
    }
}
macro_rules! int_into {
    ($($t:ty),*) => {$(
        impl IntoValue for $t {
            fn into_value(self) -> Value { Value::Int(i64::from(self)) }
        }
    )*};
}
int_into!(i8, i16, i32, i64, u8, u16, u32);
impl IntoValue for f64 {
    fn into_value(self) -> Value {
        Value::Float(self)
    }
}
impl IntoValue for f32 {
    fn into_value(self) -> Value {
        Value::Float(f64::from(self))
    }
}
impl IntoValue for String {
    fn into_value(self) -> Value {
        Value::String(self)
    }
}
impl IntoValue for &str {
    fn into_value(self) -> Value {
        Value::String(self.to_owned())
    }
}
impl IntoValue for &String {
    fn into_value(self) -> Value {
        Value::String(self.clone())
    }
}
impl<T: IntoValue> IntoValue for Option<T> {
    fn into_value(self) -> Value {
        self.map_or(Value::Null, IntoValue::into_value)
    }
}
impl<T: IntoValue> IntoValue for Vec<T> {
    fn into_value(self) -> Value {
        Value::List(self.into_iter().map(IntoValue::into_value).collect())
    }
}
impl<T: IntoValue + Clone> IntoValue for &[T] {
    fn into_value(self) -> Value {
        Value::List(self.iter().cloned().map(IntoValue::into_value).collect())
    }
}
impl<T: IntoValue, const N: usize> IntoValue for [T; N] {
    fn into_value(self) -> Value {
        Value::List(self.into_iter().map(IntoValue::into_value).collect())
    }
}
impl<K: Into<String>, V: IntoValue> IntoValue for HashMap<K, V> {
    fn into_value(self) -> Value {
        Value::Map(
            self.into_iter()
                .map(|(k, v)| (k.into(), v.into_value()))
                .collect(),
        )
    }
}
impl<K: Into<String>, V: IntoValue> IntoValue for BTreeMap<K, V> {
    fn into_value(self) -> Value {
        Value::Map(
            self.into_iter()
                .map(|(k, v)| (k.into(), v.into_value()))
                .collect(),
        )
    }
}
macro_rules! struct_into {
    ($($t:ident),*) => {$(
        impl IntoValue for $t {
            fn into_value(self) -> Value { Value::$t(self) }
        }
        impl From<$t> for Value {
            fn from(v: $t) -> Value { Value::$t(v) }
        }
    )*};
}
struct_into!(
    Date,
    Time,
    LocalTime,
    DateTime,
    DateTimeZoneId,
    LocalDateTime,
    Duration,
    Point2D,
    Point3D
);

impl FromValue for Value {
    fn from_value(value: Value) -> Result<Self> {
        Ok(value)
    }
}
impl FromValue for bool {
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Bool(b) => Ok(b),
            v => mismatch("a boolean", &v),
        }
    }
}
macro_rules! int_from {
    ($($t:ty),*) => {$(
        impl FromValue for $t {
            fn from_value(value: Value) -> Result<Self> {
                match value {
                    Value::Int(i) => <$t>::try_from(i).map_err(|_| {
                        Error::Decode(format!("{i} is out of range for {}", stringify!($t)))
                    }),
                    v => mismatch("an integer", &v),
                }
            }
        }
    )*};
}
int_from!(i8, i16, i32, i64, u8, u16, u32, u64, usize, isize);
impl FromValue for f64 {
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Float(f) => Ok(f),
            v => mismatch("a float", &v),
        }
    }
}
impl FromValue for f32 {
    fn from_value(value: Value) -> Result<Self> {
        f64::from_value(value).map(|f| f as f32)
    }
}
impl FromValue for String {
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::String(s) => Ok(s),
            v => mismatch("a string", &v),
        }
    }
}
impl<T: FromValue> FromValue for Option<T> {
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Null => Ok(None),
            v => T::from_value(v).map(Some),
        }
    }
}
impl<T: FromValue> FromValue for Vec<T> {
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::List(l) => l.into_iter().map(T::from_value).collect(),
            v => mismatch("a list", &v),
        }
    }
}
impl<T: FromValue> FromValue for HashMap<String, T> {
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Map(m) => m
                .into_iter()
                .map(|(k, v)| Ok((k, T::from_value(v)?)))
                .collect(),
            v => mismatch("a map", &v),
        }
    }
}
impl<T: FromValue> FromValue for BTreeMap<String, T> {
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Map(m) => m
                .into_iter()
                .map(|(k, v)| Ok((k, T::from_value(v)?)))
                .collect(),
            v => mismatch("a map", &v),
        }
    }
}
macro_rules! struct_from {
    ($($t:ident => $name:literal),*) => {$(
        impl FromValue for $t {
            fn from_value(value: Value) -> Result<Self> {
                match value {
                    Value::$t(x) => Ok(x),
                    v => mismatch($name, &v),
                }
            }
        }
    )*};
}
struct_from!(
    Node => "a node", Relationship => "a relationship", Path => "a path", Date => "a date",
    Time => "a time", LocalTime => "a local time", DateTime => "a datetime",
    DateTimeZoneId => "a datetime with zone id", LocalDateTime => "a local datetime",
    Duration => "a duration", Point2D => "a 2D point", Point3D => "a 3D point"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_convert() {
        assert_eq!(5u8.into_value(), Value::Int(5));
        assert_eq!("x".into_value(), Value::String("x".into()));
        assert_eq!(Some(1.5).into_value(), Value::Float(1.5));
        assert_eq!(None::<i32>.into_value(), Value::Null);
        assert_eq!(
            vec![1, 2].into_value(),
            Value::List(vec![Value::Int(1), Value::Int(2)])
        );
        assert_eq!(
            HashMap::from([("a", true)]).into_value(),
            Value::Map(Map::from([("a".into(), Value::Bool(true))]))
        );
    }

    #[test]
    fn results_convert_with_range_checks() {
        assert_eq!(u8::from_value(Value::Int(255)).unwrap(), 255);
        assert!(u8::from_value(Value::Int(256)).is_err());
        assert!(u32::from_value(Value::Int(-1)).is_err());
        assert!(
            i64::from_value(Value::Float(1.0)).is_err(),
            "no silent float to int"
        );
        assert_eq!(Option::<String>::from_value(Value::Null).unwrap(), None);
        assert_eq!(
            Vec::<i64>::from_value(Value::List(vec![Value::Int(1)])).unwrap(),
            vec![1]
        );
        let e = String::from_value(Value::Int(1)).unwrap_err().to_string();
        assert!(e.contains("expected a string, found integer"), "{e}");
    }
}
