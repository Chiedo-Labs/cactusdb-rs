//! Values that travel in parameters and results: the plain types, graph entities and the
//! temporal and spatial structures.

use std::collections::BTreeMap;
use std::fmt;

use cactusdb_protocol::packstream::{Pack, Structure};
use cactusdb_protocol::structure::{self as st, Kind};

use crate::error::{Error, Result};

/// A map of property names to values (ordered by name, so output is deterministic).
pub type Map = BTreeMap<String, Value>;

/// Any value a query can take or return.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Value {
    /// `null`
    Null,
    /// A boolean.
    Bool(bool),
    /// A 64-bit integer.
    Int(i64),
    /// A 64-bit float.
    Float(f64),
    /// A string.
    String(String),
    /// A byte array. The client can encode and decode it, but CactusDB 0.1 refuses byte arrays as
    /// query parameters (`TypeError`).
    Bytes(Vec<u8>),
    /// A list.
    List(Vec<Value>),
    /// A map.
    Map(Map),
    /// A node (results only).
    Node(Node),
    /// A relationship (results only).
    Relationship(Relationship),
    /// A path (results only).
    Path(Path),
    /// A date.
    Date(Date),
    /// A time of day with a UTC offset.
    Time(Time),
    /// A time of day without a time zone.
    LocalTime(LocalTime),
    /// A date and time with a UTC offset.
    DateTime(DateTime),
    /// A date and time with a named time zone.
    DateTimeZoneId(DateTimeZoneId),
    /// A date and time without a time zone.
    LocalDateTime(LocalDateTime),
    /// A duration.
    Duration(Duration),
    /// A two-dimensional point.
    Point2D(Point2D),
    /// A three-dimensional point.
    Point3D(Point3D),
}

/// A node.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// The integer id (may be reused after a delete; prefer `element_id`).
    pub id: i64,
    /// The element id.
    pub element_id: String,
    /// The labels.
    pub labels: Vec<String>,
    /// The properties.
    pub properties: Map,
}

/// A relationship with its end points.
#[derive(Debug, Clone, PartialEq)]
pub struct Relationship {
    /// The integer id.
    pub id: i64,
    /// The element id.
    pub element_id: String,
    /// The id of the start node.
    pub start_id: i64,
    /// The id of the end node.
    pub end_id: i64,
    /// The element id of the start node.
    pub start_element_id: String,
    /// The element id of the end node.
    pub end_element_id: String,
    /// The relationship type.
    pub rel_type: String,
    /// The properties.
    pub properties: Map,
}

/// A path: `nodes.len() == relationships.len() + 1`, both in walk order, and relationship `i`
/// connects node `i` and node `i + 1` (in either direction; see `start_id` and `end_id`).
#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    /// The nodes in the order the path visits them.
    pub nodes: Vec<Node>,
    /// The relationships in the order the path walks them.
    pub relationships: Vec<Relationship>,
}

/// A calendar date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date {
    /// Days since 1970-01-01.
    pub days: i64,
}

/// A time of day with a UTC offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Time {
    /// Nanoseconds since midnight, local time.
    pub nanos_of_day: i64,
    /// The offset from UTC in seconds.
    pub offset_seconds: i32,
}

/// A time of day without a time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct LocalTime {
    /// Nanoseconds since midnight.
    pub nanos_of_day: i64,
}

/// A date and time with a UTC offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateTime {
    /// Seconds since the epoch, in UTC.
    pub seconds: i64,
    /// The nanosecond part.
    pub nanos: u32,
    /// The offset from UTC in seconds.
    pub offset_seconds: i32,
}

/// A date and time with a named time zone. The client has no time zone database, so
/// [`Display`](fmt::Display) shows the instant in UTC followed by the zone id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DateTimeZoneId {
    /// Seconds since the epoch, in UTC.
    pub seconds: i64,
    /// The nanosecond part.
    pub nanos: u32,
    /// The zone id, for example `Europe/Paris`.
    pub zone_id: String,
}

/// A date and time without a time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct LocalDateTime {
    /// Seconds since 1970-01-01T00:00, reading the local time as if it were UTC.
    pub seconds: i64,
    /// The nanosecond part.
    pub nanos: u32,
}

/// A duration in the calendar units Cypher uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Duration {
    /// Months.
    pub months: i64,
    /// Days.
    pub days: i64,
    /// Seconds.
    pub seconds: i64,
    /// The nanosecond part.
    pub nanos: i32,
}

/// A point in a two-dimensional coordinate system.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point2D {
    /// The spatial reference system id (7203 Cartesian, 4326 WGS-84).
    pub srid: i64,
    /// The x (or longitude) coordinate.
    pub x: f64,
    /// The y (or latitude) coordinate.
    pub y: f64,
}

/// A point in a three-dimensional coordinate system.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point3D {
    /// The spatial reference system id.
    pub srid: i64,
    /// The x (or longitude) coordinate.
    pub x: f64,
    /// The y (or latitude) coordinate.
    pub y: f64,
    /// The z coordinate.
    pub z: f64,
}

const NANOS_PER_SEC: i64 = 1_000_000_000;
const SECS_PER_DAY: i64 = 86_400;

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = i64::from(if m > 2 { m - 3 } else { m + 9 });
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn write_date(f: &mut fmt::Formatter<'_>, days: i64) -> fmt::Result {
    let (y, m, d) = civil_from_days(days);
    write!(f, "{y:04}-{m:02}-{d:02}")
}

fn write_time(f: &mut fmt::Formatter<'_>, nanos_of_day: i64) -> fmt::Result {
    let secs = nanos_of_day.div_euclid(NANOS_PER_SEC);
    let frac = nanos_of_day.rem_euclid(NANOS_PER_SEC);
    write!(
        f,
        "{:02}:{:02}:{:02}",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )?;
    if frac != 0 {
        let s = format!("{frac:09}");
        write!(f, ".{}", s.trim_end_matches('0'))?;
    }
    Ok(())
}

fn write_instant(f: &mut fmt::Formatter<'_>, seconds: i64, nanos: u32) -> fmt::Result {
    write_date(f, seconds.div_euclid(SECS_PER_DAY))?;
    f.write_str("T")?;
    write_time(
        f,
        seconds.rem_euclid(SECS_PER_DAY) * NANOS_PER_SEC + i64::from(nanos),
    )
}

fn write_offset(f: &mut fmt::Formatter<'_>, offset: i32) -> fmt::Result {
    if offset == 0 {
        return f.write_str("Z");
    }
    let sign = if offset < 0 { '-' } else { '+' };
    let o = offset.unsigned_abs();
    write!(f, "{sign}{:02}:{:02}", o / 3600, o / 60 % 60)
}

impl Date {
    /// The date `year`-`month`-`day`, or `None` if that day does not exist.
    pub fn from_ymd(year: i64, month: u32, day: u32) -> Option<Date> {
        if !(1..=12).contains(&month) || day == 0 {
            return None;
        }
        let days = days_from_civil(year, month, day);
        (civil_from_days(days) == (year, month, day)).then_some(Date { days })
    }

    /// `(year, month, day)`.
    pub fn ymd(&self) -> (i64, u32, u32) {
        civil_from_days(self.days)
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_date(f, self.days)
    }
}

impl fmt::Display for LocalTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_time(f, self.nanos_of_day)
    }
}

impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_time(f, self.nanos_of_day)?;
        write_offset(f, self.offset_seconds)
    }
}

impl fmt::Display for LocalDateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_instant(f, self.seconds, self.nanos)
    }
}

impl fmt::Display for DateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_instant(f, self.seconds + i64::from(self.offset_seconds), self.nanos)?;
        write_offset(f, self.offset_seconds)
    }
}

impl fmt::Display for DateTimeZoneId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_instant(f, self.seconds, self.nanos)?;
        write!(f, "Z[{}]", self.zone_id)
    }
}

impl fmt::Display for Duration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "P{}M{}DT{}", self.months, self.days, self.seconds)?;
        if self.nanos != 0 {
            let s = format!("{:09}", self.nanos.unsigned_abs());
            write!(f, ".{}", s.trim_end_matches('0'))?;
        }
        f.write_str("S")
    }
}

impl Value {
    /// A short name of the kind of value, for error messages.
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Int(_) => "integer",
            Value::Float(_) => "float",
            Value::String(_) => "string",
            Value::Bytes(_) => "bytes",
            Value::List(_) => "list",
            Value::Map(_) => "map",
            Value::Node(_) => "node",
            Value::Relationship(_) => "relationship",
            Value::Path(_) => "path",
            Value::Date(_) => "date",
            Value::Time(_) => "time",
            Value::LocalTime(_) => "local time",
            Value::DateTime(_) => "datetime",
            Value::DateTimeZoneId(_) => "datetime with zone id",
            Value::LocalDateTime(_) => "local datetime",
            Value::Duration(_) => "duration",
            Value::Point2D(_) => "2D point",
            Value::Point3D(_) => "3D point",
        }
    }

    /// `true` for `null`.
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    pub(crate) fn from_pack(p: Pack) -> Result<Value> {
        Ok(match p {
            Pack::Null => Value::Null,
            Pack::Bool(b) => Value::Bool(b),
            Pack::Int(i) => Value::Int(i),
            Pack::Float(f) => Value::Float(f),
            Pack::Bytes(b) => Value::Bytes(b),
            Pack::String(s) => Value::String(s),
            Pack::List(l) => {
                Value::List(l.into_iter().map(Value::from_pack).collect::<Result<_>>()?)
            }
            Pack::Map(m) => Value::Map(map_from_pack(m)?),
            Pack::Struct(s) => from_struct(s)?,
        })
    }

    /// Encodes a parameter value. Nodes, relationships and paths cannot be sent.
    pub(crate) fn to_pack(&self) -> Result<Pack> {
        fn st(kind: Kind, fields: Vec<Pack>) -> Pack {
            Pack::Struct(Structure {
                tag: kind.tag(),
                fields,
            })
        }
        Ok(match self {
            Value::Null => Pack::Null,
            Value::Bool(b) => Pack::Bool(*b),
            Value::Int(i) => Pack::Int(*i),
            Value::Float(f) => Pack::Float(*f),
            Value::String(s) => Pack::String(s.clone()),
            Value::Bytes(b) => Pack::Bytes(b.clone()),
            Value::List(l) => Pack::List(l.iter().map(Value::to_pack).collect::<Result<_>>()?),
            Value::Map(m) => Pack::Map(
                m.iter()
                    .map(|(k, v)| Ok((k.clone(), v.to_pack()?)))
                    .collect::<Result<_>>()?,
            ),
            Value::Node(_) | Value::Relationship(_) | Value::Path(_) => {
                return Err(Error::InvalidArgument(format!(
                    "a {} cannot be sent as a parameter; send its properties or id instead",
                    self.type_name()
                )));
            }
            Value::Date(d) => st(Kind::Date, vec![Pack::Int(d.days)]),
            Value::Time(t) => st(
                Kind::Time,
                vec![
                    Pack::Int(t.nanos_of_day),
                    Pack::Int(t.offset_seconds.into()),
                ],
            ),
            Value::LocalTime(t) => st(Kind::LocalTime, vec![Pack::Int(t.nanos_of_day)]),
            Value::DateTime(t) => st(
                Kind::DateTime,
                vec![
                    Pack::Int(t.seconds),
                    Pack::Int(t.nanos.into()),
                    Pack::Int(t.offset_seconds.into()),
                ],
            ),
            Value::DateTimeZoneId(t) => st(
                Kind::DateTimeZoneId,
                vec![
                    Pack::Int(t.seconds),
                    Pack::Int(t.nanos.into()),
                    Pack::String(t.zone_id.clone()),
                ],
            ),
            Value::LocalDateTime(t) => st(
                Kind::LocalDateTime,
                vec![Pack::Int(t.seconds), Pack::Int(t.nanos.into())],
            ),
            Value::Duration(d) => st(
                Kind::Duration,
                vec![
                    Pack::Int(d.months),
                    Pack::Int(d.days),
                    Pack::Int(d.seconds),
                    Pack::Int(d.nanos.into()),
                ],
            ),
            Value::Point2D(p) => st(
                Kind::Point2D,
                vec![Pack::Int(p.srid), Pack::Float(p.x), Pack::Float(p.y)],
            ),
            Value::Point3D(p) => st(
                Kind::Point3D,
                vec![
                    Pack::Int(p.srid),
                    Pack::Float(p.x),
                    Pack::Float(p.y),
                    Pack::Float(p.z),
                ],
            ),
        })
    }
}

fn map_from_pack(m: Vec<(String, Pack)>) -> Result<Map> {
    m.into_iter()
        .map(|(k, v)| Ok((k, Value::from_pack(v)?)))
        .collect()
}

/// Reads the fields of one structure by position, with errors that name the structure.
struct Fields {
    kind: Kind,
    v: Vec<Pack>,
}

impl Fields {
    fn take(&mut self, i: usize) -> Pack {
        std::mem::replace(&mut self.v[i], Pack::Null)
    }
    fn bad(&self, i: usize, what: &str) -> Error {
        Error::Decode(format!("{} field {i} must be {what}", self.kind.name()))
    }
    fn int(&mut self, i: usize) -> Result<i64> {
        match self.take(i) {
            Pack::Int(n) => Ok(n),
            _ => Err(self.bad(i, "an integer")),
        }
    }
    fn small(&mut self, i: usize) -> Result<i32> {
        let n = self.int(i)?;
        i32::try_from(n).map_err(|_| self.bad(i, "a 32-bit integer"))
    }
    fn nanos(&mut self, i: usize) -> Result<u32> {
        let n = self.int(i)?;
        u32::try_from(n)
            .ok()
            .filter(|n| *n < 1_000_000_000)
            .ok_or_else(|| self.bad(i, "below 1,000,000,000"))
    }
    fn float(&mut self, i: usize) -> Result<f64> {
        match self.take(i) {
            Pack::Float(f) => Ok(f),
            _ => Err(self.bad(i, "a float")),
        }
    }
    fn string(&mut self, i: usize) -> Result<String> {
        match self.take(i) {
            Pack::String(s) => Ok(s),
            _ => Err(self.bad(i, "a string")),
        }
    }
    /// A string that may be absent (element ids); falls back to `default`.
    fn string_or(&mut self, i: usize, default: impl FnOnce() -> String) -> Result<String> {
        match self.take(i) {
            Pack::Null => Ok(default()),
            Pack::String(s) => Ok(s),
            _ => Err(self.bad(i, "a string")),
        }
    }
    fn map(&mut self, i: usize) -> Result<Map> {
        match self.take(i) {
            Pack::Map(m) => map_from_pack(m),
            _ => Err(self.bad(i, "a map")),
        }
    }
    fn list(&mut self, i: usize) -> Result<Vec<Pack>> {
        match self.take(i) {
            Pack::List(l) => Ok(l),
            _ => Err(self.bad(i, "a list")),
        }
    }
}

fn node_from(p: Pack) -> Result<Node> {
    match from_struct_expect(p, Kind::Node)? {
        Value::Node(n) => Ok(n),
        _ => unreachable!("Kind::Node builds a node"),
    }
}

fn from_struct_expect(p: Pack, kind: Kind) -> Result<Value> {
    match p {
        Pack::Struct(s) if s.tag == kind.tag() => from_struct(s),
        _ => Err(Error::Decode(format!(
            "expected a {} structure",
            kind.name()
        ))),
    }
}

/// A relationship as it appears inside a path.
struct Unbound {
    id: i64,
    element_id: String,
    rel_type: String,
    properties: Map,
}

fn unbound_from(p: Pack) -> Result<Unbound> {
    let Pack::Struct(s) = p else {
        return Err(Error::Decode(
            "a path lists relationships as structures".into(),
        ));
    };
    if s.tag != Kind::UnboundRelationship.tag() || s.fields.len() != st::fields::UNBOUND_REL {
        return Err(Error::Decode("a path lists unbound relationships".into()));
    }
    let mut f = Fields {
        kind: Kind::UnboundRelationship,
        v: s.fields,
    };
    let id = f.int(st::unbound_relationship::ID)?;
    Ok(Unbound {
        id,
        rel_type: f.string(st::unbound_relationship::TYPE)?,
        properties: f.map(st::unbound_relationship::PROPERTIES)?,
        element_id: f.string_or(st::unbound_relationship::ELEMENT_ID, || id.to_string())?,
    })
}

fn from_struct(s: Structure) -> Result<Value> {
    let kind = Kind::from_tag(s.tag)
        .ok_or_else(|| Error::Decode(format!("unknown structure tag 0x{:02X}", s.tag)))?;
    if s.fields.len() != kind.field_count() {
        return Err(Error::Decode(format!(
            "{} has {} fields, expected {}",
            kind.name(),
            s.fields.len(),
            kind.field_count()
        )));
    }
    let mut f = Fields { kind, v: s.fields };
    Ok(match kind {
        Kind::Node => {
            let id = f.int(st::node::ID)?;
            let labels = f
                .list(st::node::LABELS)?
                .into_iter()
                .map(|l| match l {
                    Pack::String(s) => Ok(s),
                    _ => Err(Error::Decode("node labels must be strings".into())),
                })
                .collect::<Result<_>>()?;
            Value::Node(Node {
                id,
                labels,
                properties: f.map(st::node::PROPERTIES)?,
                element_id: f.string_or(st::node::ELEMENT_ID, || id.to_string())?,
            })
        }
        Kind::Relationship => {
            use st::relationship as r;
            let id = f.int(r::ID)?;
            let start_id = f.int(r::START_ID)?;
            let end_id = f.int(r::END_ID)?;
            Value::Relationship(Relationship {
                id,
                start_id,
                end_id,
                rel_type: f.string(r::TYPE)?,
                properties: f.map(r::PROPERTIES)?,
                element_id: f.string_or(r::ELEMENT_ID, || id.to_string())?,
                start_element_id: f.string_or(r::START_ELEMENT_ID, || start_id.to_string())?,
                end_element_id: f.string_or(r::END_ELEMENT_ID, || end_id.to_string())?,
            })
        }
        Kind::UnboundRelationship => {
            return Err(Error::Decode(
                "an unbound relationship only appears inside a path".into(),
            ));
        }
        Kind::Path => {
            let nodes = f
                .list(st::path::NODES)?
                .into_iter()
                .map(node_from)
                .collect::<Result<Vec<_>>>()?;
            let rels = f
                .list(st::path::RELATIONSHIPS)?
                .into_iter()
                .map(unbound_from)
                .collect::<Result<Vec<_>>>()?;
            let seq = f.list(st::path::SEQUENCE)?;
            Value::Path(build_path(nodes, rels, &seq)?)
        }
        Kind::Date => Value::Date(Date {
            days: f.int(st::date::DAYS)?,
        }),
        Kind::Time => Value::Time(Time {
            nanos_of_day: f.int(st::time::NANOS)?,
            offset_seconds: f.small(st::time::OFFSET_SECONDS)?,
        }),
        Kind::LocalTime => Value::LocalTime(LocalTime {
            nanos_of_day: f.int(st::local_time::NANOS)?,
        }),
        Kind::DateTime => Value::DateTime(DateTime {
            seconds: f.int(st::date_time::SECONDS)?,
            nanos: f.nanos(st::date_time::NANOS)?,
            offset_seconds: f.small(st::date_time::OFFSET_SECONDS)?,
        }),
        Kind::DateTimeZoneId => Value::DateTimeZoneId(DateTimeZoneId {
            seconds: f.int(st::date_time_zone_id::SECONDS)?,
            nanos: f.nanos(st::date_time_zone_id::NANOS)?,
            zone_id: f.string(st::date_time_zone_id::ZONE_ID)?,
        }),
        Kind::LocalDateTime => Value::LocalDateTime(LocalDateTime {
            seconds: f.int(st::local_date_time::SECONDS)?,
            nanos: f.nanos(st::local_date_time::NANOS)?,
        }),
        Kind::Duration => Value::Duration(Duration {
            months: f.int(st::duration::MONTHS)?,
            days: f.int(st::duration::DAYS)?,
            seconds: f.int(st::duration::SECONDS)?,
            nanos: f.small(st::duration::NANOS)?,
        }),
        Kind::Point2D => Value::Point2D(Point2D {
            srid: f.int(st::point::SRID)?,
            x: f.float(st::point::X)?,
            y: f.float(st::point::Y)?,
        }),
        Kind::Point3D => Value::Point3D(Point3D {
            srid: f.int(st::point::SRID)?,
            x: f.float(st::point::X)?,
            y: f.float(st::point::Y)?,
            z: f.float(st::point::Z)?,
        }),
    })
}

fn build_path(nodes: Vec<Node>, rels: Vec<Unbound>, seq: &[Pack]) -> Result<Path> {
    let bad = |m: &str| Error::Decode(format!("path: {m}"));
    if seq.len() & 1 == 1 {
        return Err(bad("the sequence has an odd length"));
    }
    if nodes.is_empty() {
        return Err(bad("a path has at least one node"));
    }
    let mut out_nodes = vec![nodes[0].clone()];
    let mut out_rels = Vec::with_capacity(seq.len() / 2);
    let mut cur = 0usize;
    #[allow(clippy::chunks_exact_to_as_chunks)] // as_chunks needs a newer rustc than the MSRV
    for pair in seq.chunks_exact(2) {
        let (Pack::Int(step), Pack::Int(next)) = (&pair[0], &pair[1]) else {
            return Err(bad("the sequence must hold integers"));
        };
        let (ri, forward) =
            st::decode_step(*step).ok_or_else(|| bad("invalid relationship step"))?;
        let rel = rels
            .get(ri)
            .ok_or_else(|| bad("relationship index out of range"))?;
        let ni = usize::try_from(*next)
            .ok()
            .filter(|n| *n < nodes.len())
            .ok_or_else(|| bad("node index out of range"))?;
        let (s, e) = if forward { (cur, ni) } else { (ni, cur) };
        out_rels.push(Relationship {
            id: rel.id,
            element_id: rel.element_id.clone(),
            start_id: nodes[s].id,
            end_id: nodes[e].id,
            start_element_id: nodes[s].element_id.clone(),
            end_element_id: nodes[e].element_id.clone(),
            rel_type: rel.rel_type.clone(),
            properties: rel.properties.clone(),
        });
        out_nodes.push(nodes[ni].clone());
        cur = ni;
    }
    Ok(Path {
        nodes: out_nodes,
        relationships: out_rels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(tag: u8, fields: Vec<Pack>) -> Pack {
        Pack::Struct(Structure { tag, fields })
    }

    fn node(id: i64) -> Pack {
        s(
            Kind::Node.tag(),
            vec![
                Pack::Int(id),
                Pack::List(vec![Pack::str("L")]),
                Pack::map([("k", Pack::Int(id))]),
                Pack::str(format!("n{id}")),
            ],
        )
    }

    #[test]
    fn plain_values_round_trip() {
        let v = Value::Map(Map::from([
            (
                "a".into(),
                Value::List(vec![Value::Int(1), Value::Null, Value::Float(2.5)]),
            ),
            ("b".into(), Value::Bytes(vec![1, 2])),
            ("c".into(), Value::String("x".into())),
            ("d".into(), Value::Bool(true)),
        ]));
        assert_eq!(Value::from_pack(v.to_pack().unwrap()).unwrap(), v);
    }

    #[test]
    fn temporals_and_points_round_trip() {
        let all = [
            Value::Date(Date { days: 19_000 }),
            Value::Time(Time {
                nanos_of_day: 5,
                offset_seconds: -3600,
            }),
            Value::LocalTime(LocalTime { nanos_of_day: 42 }),
            Value::DateTime(DateTime {
                seconds: 1_700_000_000,
                nanos: 7,
                offset_seconds: 7200,
            }),
            Value::DateTimeZoneId(DateTimeZoneId {
                seconds: 1,
                nanos: 2,
                zone_id: "Europe/Paris".into(),
            }),
            Value::LocalDateTime(LocalDateTime {
                seconds: -5,
                nanos: 999_999_999,
            }),
            Value::Duration(Duration {
                months: 14,
                days: 3,
                seconds: -4,
                nanos: 500,
            }),
            Value::Point2D(Point2D {
                srid: 7203,
                x: 1.5,
                y: -2.0,
            }),
            Value::Point3D(Point3D {
                srid: 9157,
                x: 1.0,
                y: 2.0,
                z: 3.0,
            }),
        ];
        for v in all {
            assert_eq!(Value::from_pack(v.to_pack().unwrap()).unwrap(), v, "{v:?}");
        }
    }

    #[test]
    fn entities_cannot_be_parameters() {
        let n = Value::from_pack(node(1)).unwrap();
        assert!(matches!(n.to_pack(), Err(Error::InvalidArgument(_))));
        let Value::Node(n) = n else { panic!() };
        assert_eq!(
            (n.id, n.element_id.as_str(), n.labels.as_slice()),
            (1, "n1", &["L".to_string()][..])
        );
    }

    #[test]
    fn relationship_decodes() {
        let r = s(
            Kind::Relationship.tag(),
            vec![
                Pack::Int(9),
                Pack::Int(1),
                Pack::Int(2),
                Pack::str("KNOWS"),
                Pack::map([("since", Pack::Int(2020))]),
                Pack::str("r9"),
                Pack::str("n1"),
                Pack::str("n2"),
            ],
        );
        let Value::Relationship(r) = Value::from_pack(r).unwrap() else {
            panic!()
        };
        assert_eq!((r.rel_type.as_str(), r.start_id, r.end_id), ("KNOWS", 1, 2));
        assert_eq!(r.properties["since"], Value::Int(2020));
    }

    #[test]
    fn path_follows_the_walk_and_directions() {
        let unbound = |id: i64| {
            s(
                Kind::UnboundRelationship.tag(),
                vec![
                    Pack::Int(id),
                    Pack::str("T"),
                    Pack::Map(vec![]),
                    Pack::str(format!("r{id}")),
                ],
            )
        };
        // nodes a(1) b(2) c(3); walk a -r1-> b <-r2- c ... r2 stored as c->b, walked backwards
        let p = s(
            Kind::Path.tag(),
            vec![
                Pack::List(vec![node(1), node(2), node(3)]),
                Pack::List(vec![unbound(10), unbound(20)]),
                Pack::List(vec![
                    Pack::Int(st::encode_step(0, true)),
                    Pack::Int(1),
                    Pack::Int(st::encode_step(1, false)),
                    Pack::Int(2),
                ]),
            ],
        );
        let Value::Path(p) = Value::from_pack(p).unwrap() else {
            panic!()
        };
        assert_eq!(p.nodes.iter().map(|n| n.id).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(
            (p.relationships[0].start_id, p.relationships[0].end_id),
            (1, 2)
        );
        assert_eq!(
            (p.relationships[1].start_id, p.relationships[1].end_id),
            (3, 2)
        );
    }

    #[test]
    fn malformed_structures_are_errors_not_panics() {
        assert!(Value::from_pack(s(0x01, vec![])).is_err(), "unknown tag");
        assert!(
            Value::from_pack(s(Kind::Node.tag(), vec![Pack::Int(1)])).is_err(),
            "field count"
        );
        assert!(
            Value::from_pack(s(Kind::Date.tag(), vec![Pack::str("x")])).is_err(),
            "type"
        );
        let bad_nanos = s(
            Kind::LocalDateTime.tag(),
            vec![Pack::Int(0), Pack::Int(1_000_000_000)],
        );
        assert!(Value::from_pack(bad_nanos).is_err());
        let path = s(
            Kind::Path.tag(),
            vec![
                Pack::List(vec![node(1)]),
                Pack::List(vec![]),
                Pack::List(vec![Pack::Int(1), Pack::Int(0)]),
            ],
        );
        assert!(
            Value::from_pack(path).is_err(),
            "relationship index out of range"
        );
    }

    #[test]
    fn calendar_arithmetic() {
        assert_eq!(Date::from_ymd(1970, 1, 1), Some(Date { days: 0 }));
        assert_eq!(Date::from_ymd(2024, 2, 29).unwrap().ymd(), (2024, 2, 29));
        assert_eq!(Date::from_ymd(2023, 2, 29), None);
        assert_eq!(Date { days: -1 }.to_string(), "1969-12-31");
        let dt = DateTime {
            seconds: 1_700_000_000,
            nanos: 500_000_000,
            offset_seconds: 3600,
        };
        assert_eq!(dt.to_string(), "2023-11-14T23:13:20.5+01:00");
        let t = Time {
            nanos_of_day: 3_661 * NANOS_PER_SEC,
            offset_seconds: 0,
        };
        assert_eq!(t.to_string(), "01:01:01Z");
        assert_eq!(
            LocalDateTime {
                seconds: 0,
                nanos: 0
            }
            .to_string(),
            "1970-01-01T00:00:00"
        );
    }
}
