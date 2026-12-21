//! Iceberg partition specs and partition transforms for IceAge's native writer.
//!
//! The native writer (`iceberg::write_arrow_snapshot`) writes one Parquet file per partition and
//! records the table's default `spec-id` and each file's partition tuple in the manifest, so
//! partition-filtered reads in other engines keep working. Transforms it cannot compute are
//! refused before anything is written ([`resolve_write_spec`]).
//!
//! Supported: `identity`, `year`, `month`, `day`, `hour`, `bucket[N]`, `truncate[W]` (int, long,
//! string) and `void`, on top-level primitive columns of type boolean, int, long, float, double,
//! date, timestamp, timestamptz and string (each transform only on the types the Iceberg spec
//! allows). Refused: decimal, binary, fixed, uuid, time and nanosecond timestamps as partition
//! sources, nested source columns, and any other transform.

use std::collections::BTreeMap;

use arrow::array::{Array, ArrayRef, AsArray, RecordBatch, UInt32Array};
use arrow::compute::{cast, take};
use arrow::datatypes::{
    DataType, Date32Type, Float32Type, Float64Type, Int32Type, Int64Type, TimeUnit,
    TimestampMicrosecondType,
};
use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use iceage_core::{IceAgeError, Result};

use crate::iceberg::IcebergSchema;

const MICROS_PER_HOUR: i64 = 3_600_000_000;
const MICROS_PER_DAY: i64 = 86_400_000_000;
/// Days from 0001-01-01 (CE day 1) to 1970-01-01.
const UNIX_EPOCH_CE_DAYS: i32 = 719_163;

/// What to do instead, appended to every refusal.
pub const PARTITION_REFUSAL_HINT: &str = "Nothing was written. Configure a Spark Connect engine \
     (sail_remote) for this catalog so the engine writes the table, or change the table's \
     partition spec to supported transforms.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartitionField {
    #[serde(rename = "source-id")]
    pub source_id: i32,
    #[serde(rename = "field-id", default, skip_serializing_if = "Option::is_none")]
    pub field_id: Option<i32>,
    pub name: String,
    pub transform: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartitionSpec {
    #[serde(rename = "spec-id", default)]
    pub spec_id: i32,
    #[serde(default)]
    pub fields: Vec<PartitionField>,
}

/// Partition-spec fields of table metadata (flattened into `TableMetadata`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartitionMetadata {
    #[serde(
        rename = "partition-specs",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub partition_specs: Vec<PartitionSpec>,
    #[serde(
        rename = "default-spec-id",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub default_spec_id: Option<i32>,
    /// Format v1 only: the table's single spec, without `spec-id` (and possibly without field ids).
    #[serde(
        rename = "partition-spec",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub legacy_partition_spec: Option<Vec<PartitionField>>,
}

impl PartitionMetadata {
    /// The spec new data files must be written with.
    pub fn default_spec(&self) -> Result<PartitionSpec> {
        let id = self.default_spec_id.unwrap_or(0);
        if let Some(s) = self.partition_specs.iter().find(|s| s.spec_id == id) {
            return Ok(s.clone());
        }
        if !self.partition_specs.is_empty() {
            return Err(IceAgeError::UnsupportedTable(format!(
                "table metadata names default-spec-id {id}, but no partition spec has that id"
            )));
        }
        if let Some(fields) = &self.legacy_partition_spec {
            let fields = fields
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let mut f = f.clone();
                    f.field_id.get_or_insert(1000 + i as i32);
                    f
                })
                .collect();
            return Ok(PartitionSpec { spec_id: 0, fields });
        }
        Ok(PartitionSpec {
            spec_id: id,
            fields: Vec::new(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transform {
    Identity,
    Year,
    Month,
    Day,
    Hour,
    Bucket(u32),
    Truncate(u32),
    Void,
}

impl Transform {
    pub fn parse(s: &str) -> Option<Self> {
        let t = s.trim().to_ascii_lowercase();
        let arg = |prefix: &str| -> Option<u32> {
            let inner = t
                .strip_prefix(prefix)?
                .strip_prefix('[')?
                .strip_suffix(']')?;
            let n: u32 = inner.trim().parse().ok()?;
            (n > 0 && n <= i32::MAX as u32).then_some(n)
        };
        Some(match t.as_str() {
            "identity" => Self::Identity,
            "year" => Self::Year,
            "month" => Self::Month,
            "day" => Self::Day,
            "hour" => Self::Hour,
            "void" => Self::Void,
            _ if t.starts_with("bucket") => Self::Bucket(arg("bucket")?),
            _ if t.starts_with("truncate") => Self::Truncate(arg("truncate")?),
            _ => return None,
        })
    }
}

/// Iceberg primitive types the native writer can partition on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceType {
    Boolean,
    Int,
    Long,
    Float,
    Double,
    Date,
    Timestamp,
    TimestampTz,
    String,
}

impl SourceType {
    pub fn parse(v: &serde_json::Value) -> Option<Self> {
        Some(match v.as_str()?.trim().to_ascii_lowercase().as_str() {
            "boolean" => Self::Boolean,
            "int" => Self::Int,
            "long" => Self::Long,
            "float" => Self::Float,
            "double" => Self::Double,
            "date" => Self::Date,
            "timestamp" => Self::Timestamp,
            "timestamptz" => Self::TimestampTz,
            "string" => Self::String,
            _ => return None,
        })
    }

    fn avro_type(self) -> serde_json::Value {
        match self {
            Self::Boolean => "boolean".into(),
            Self::Int => "int".into(),
            Self::Long => "long".into(),
            Self::Float => "float".into(),
            Self::Double => "double".into(),
            Self::String => "string".into(),
            Self::Date => serde_json::json!({"type": "int", "logicalType": "date"}),
            Self::Timestamp => serde_json::json!(
                {"type": "long", "logicalType": "timestamp-micros", "adjust-to-utc": false}
            ),
            Self::TimestampTz => serde_json::json!(
                {"type": "long", "logicalType": "timestamp-micros", "adjust-to-utc": true}
            ),
        }
    }

    fn arrow_type(self) -> DataType {
        match self {
            Self::Boolean => DataType::Boolean,
            Self::Int => DataType::Int32,
            Self::Long => DataType::Int64,
            Self::Float => DataType::Float32,
            Self::Double => DataType::Float64,
            Self::String => DataType::Utf8,
            Self::Date => DataType::Date32,
            Self::Timestamp => DataType::Timestamp(TimeUnit::Microsecond, None),
            Self::TimestampTz => DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into())),
        }
    }
}

fn transform_allowed(t: Transform, s: SourceType) -> bool {
    use SourceType as S;
    match t {
        Transform::Identity | Transform::Void => true,
        Transform::Year | Transform::Month | Transform::Day => {
            matches!(s, S::Date | S::Timestamp | S::TimestampTz)
        }
        Transform::Hour => matches!(s, S::Timestamp | S::TimestampTz),
        Transform::Bucket(_) => matches!(
            s,
            S::Int | S::Long | S::Date | S::Timestamp | S::TimestampTz | S::String
        ),
        Transform::Truncate(_) => matches!(s, S::Int | S::Long | S::String),
    }
}

/// Avro type of the partition value a transform produces.
fn result_avro_type(t: Transform, s: SourceType) -> serde_json::Value {
    match t {
        Transform::Identity | Transform::Void | Transform::Truncate(_) => s.avro_type(),
        Transform::Year | Transform::Month | Transform::Hour | Transform::Bucket(_) => "int".into(),
        Transform::Day => SourceType::Date.avro_type(),
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedPartitionField {
    pub field_id: i32,
    pub name: String,
    pub transform: Transform,
    pub source_name: String,
    pub source_type: SourceType,
}

/// The table's default partition spec, checked against what the native writer can compute.
#[derive(Debug, Clone)]
pub struct ResolvedSpec {
    pub spec_id: i32,
    pub fields: Vec<ResolvedPartitionField>,
    /// The spec's `fields` as JSON, for the manifest's `partition-spec` metadata.
    pub fields_json: serde_json::Value,
}

impl ResolvedSpec {
    pub fn unpartitioned(spec_id: i32) -> Self {
        Self {
            spec_id,
            fields: Vec::new(),
            fields_json: serde_json::json!([]),
        }
    }

    pub fn is_partitioned(&self) -> bool {
        !self.fields.is_empty()
    }

    /// Avro record type of `data_file.partition` (field id 102) for this spec.
    pub fn avro_partition_type(&self) -> serde_json::Value {
        let fields: Vec<serde_json::Value> = self
            .fields
            .iter()
            .map(|f| {
                serde_json::json!({
                    "name": avro_safe_name(&f.name),
                    "type": ["null", result_avro_type(f.transform, f.source_type)],
                    "default": null,
                    "field-id": f.field_id,
                })
            })
            .collect();
        serde_json::json!({"type": "record", "name": "r102", "fields": fields})
    }

    /// Avro value of a partition tuple, matching [`Self::avro_partition_type`].
    pub fn avro_partition_value(&self, key: &PartitionKey) -> apache_avro::types::Value {
        use apache_avro::types::Value;
        let fields = self
            .fields
            .iter()
            .zip(key)
            .map(|(f, v)| {
                let inner = match v {
                    None => Value::Union(0, Box::new(Value::Null)),
                    Some(pv) => Value::Union(1, Box::new(pv.to_avro())),
                };
                (avro_safe_name(&f.name), inner)
            })
            .collect();
        Value::Record(fields)
    }
}

/// Resolve and check the table's default partition spec for a native write. `input_columns`
/// are the columns of the data about to be written (`None` when nothing will be written).
/// Refuses, with [`IceAgeError::UnsupportedTable`], any spec the writer cannot fill correctly.
pub fn resolve_write_spec(
    fqn: &str,
    partitioning: &PartitionMetadata,
    schema: &IcebergSchema,
    input_columns: Option<&[String]>,
) -> Result<ResolvedSpec> {
    let spec = partitioning.default_spec().map_err(|e| match e {
        IceAgeError::UnsupportedTable(m) => {
            IceAgeError::UnsupportedTable(format!("{fqn}: {m}. {PARTITION_REFUSAL_HINT}"))
        }
        other => other,
    })?;
    let refuse = |why: String| {
        IceAgeError::UnsupportedTable(format!(
            "{fqn} is partitioned (spec {}) and IceAge's native writer cannot write it: {why}. {PARTITION_REFUSAL_HINT}",
            spec.spec_id
        ))
    };
    let mut fields = Vec::with_capacity(spec.fields.len());
    for pf in &spec.fields {
        let field_id = pf
            .field_id
            .ok_or_else(|| refuse(format!("partition field {:?} has no field-id", pf.name)))?;
        let transform = Transform::parse(&pf.transform).ok_or_else(|| {
            refuse(format!(
                "partition field {:?} uses transform {:?}, which is not supported",
                pf.name, pf.transform
            ))
        })?;
        let source = schema
            .fields
            .iter()
            .find(|f| f.id == pf.source_id)
            .ok_or_else(|| {
                refuse(format!(
                    "partition field {:?} is derived from field id {}, which is not a top-level column of the current schema",
                    pf.name, pf.source_id
                ))
            })?;
        let source_type = SourceType::parse(&source.field_type).ok_or_else(|| {
            refuse(format!(
                "partition field {:?} is derived from column {:?} of type {}, which is not supported as a partition source",
                pf.name, source.name, source.field_type
            ))
        })?;
        if !transform_allowed(transform, source_type) {
            return Err(refuse(format!(
                "transform {:?} cannot be applied to column {:?} of type {}",
                pf.transform, source.name, source.field_type
            )));
        }
        if let Some(cols) = input_columns {
            if !cols.iter().any(|c| c == &source.name) {
                return Err(refuse(format!(
                    "the data being written has no column {:?}, which partition field {:?} is derived from",
                    source.name, pf.name
                )));
            }
        }
        fields.push(ResolvedPartitionField {
            field_id,
            name: pf.name.clone(),
            transform,
            source_name: source.name.clone(),
            source_type,
        });
    }
    Ok(ResolvedSpec {
        spec_id: spec.spec_id,
        fields,
        fields_json: serde_json::to_value(&spec.fields)?,
    })
}

/// One partition value. Floats are kept as bits so tuples can be grouped and ordered.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PartitionValue {
    Bool(bool),
    Int(i32),
    Long(i64),
    FloatBits(u32),
    DoubleBits(u64),
    Str(String),
}

impl PartitionValue {
    fn to_avro(&self) -> apache_avro::types::Value {
        use apache_avro::types::Value;
        match self {
            Self::Bool(b) => Value::Boolean(*b),
            Self::Int(i) => Value::Int(*i),
            Self::Long(l) => Value::Long(*l),
            Self::FloatBits(b) => Value::Float(f32::from_bits(*b)),
            Self::DoubleBits(b) => Value::Double(f64::from_bits(*b)),
            Self::Str(s) => Value::String(s.clone()),
        }
    }
}

pub type PartitionKey = Vec<Option<PartitionValue>>;

/// Split `batch` into one batch per partition tuple, in tuple order.
pub fn split_by_partition(
    spec: &ResolvedSpec,
    batch: &RecordBatch,
) -> Result<Vec<(PartitionKey, RecordBatch)>> {
    let n = batch.num_rows();
    if !spec.is_partitioned() {
        return Ok(vec![(Vec::new(), batch.clone())]);
    }
    let mut columns: Vec<Vec<Option<PartitionValue>>> = Vec::with_capacity(spec.fields.len());
    for f in &spec.fields {
        let idx = batch.schema().index_of(&f.source_name).map_err(|_| {
            IceAgeError::UnsupportedTable(format!(
                "partition source column {:?} is missing from the data being written. {PARTITION_REFUSAL_HINT}",
                f.source_name
            ))
        })?;
        columns.push(transform_column(f, batch.column(idx))?);
    }
    let mut groups: BTreeMap<PartitionKey, Vec<u32>> = BTreeMap::new();
    for row in 0..n {
        let key: PartitionKey = columns.iter().map(|c| c[row].clone()).collect();
        groups.entry(key).or_default().push(row as u32);
    }
    let mut out = Vec::with_capacity(groups.len());
    for (key, rows) in groups {
        let idx = UInt32Array::from(rows);
        let cols = batch
            .columns()
            .iter()
            .map(|c| take(c.as_ref(), &idx, None))
            .collect::<std::result::Result<Vec<ArrayRef>, _>>()
            .map_err(|e| IceAgeError::Iceberg(format!("partition split failed: {e}")))?;
        let part = RecordBatch::try_new(batch.schema(), cols)
            .map_err(|e| IceAgeError::Iceberg(format!("partition split failed: {e}")))?;
        out.push((key, part));
    }
    Ok(out)
}

fn days_to_date(days: i32) -> Result<NaiveDate> {
    NaiveDate::from_num_days_from_ce_opt(days.saturating_add(UNIX_EPOCH_CE_DAYS))
        .ok_or_else(|| IceAgeError::Iceberg(format!("date out of range: {days} days from 1970")))
}

fn year_of(days: i32) -> Result<i32> {
    Ok(days_to_date(days)?.year() - 1970)
}

fn month_of(days: i32) -> Result<i32> {
    let d = days_to_date(days)?;
    Ok((d.year() - 1970) * 12 + d.month0() as i32)
}

fn micros_to_days(t: i64) -> Result<i32> {
    i32::try_from(t.div_euclid(MICROS_PER_DAY))
        .map_err(|_| IceAgeError::Iceberg(format!("timestamp out of range: {t}")))
}

/// `truncate[W]` of an int: `v - (((v % W) + W) % W)`, wrapping on overflow like Iceberg Java.
fn truncate_i32(v: i32, w: u32) -> i32 {
    v.wrapping_sub(v.rem_euclid(w as i32))
}

/// `truncate[W]` of a long, wrapping on overflow like Iceberg Java.
fn truncate_i64(v: i64, w: u32) -> i64 {
    v.wrapping_sub(v.rem_euclid(w as i64))
}

fn bucket(hash: i32, n: u32) -> i32 {
    (hash & i32::MAX) % n as i32
}

fn bucket_long(v: i64, n: u32) -> i32 {
    bucket(murmur3_32(&v.to_le_bytes()), n)
}

/// Apply one partition transform to a column. Nulls map to a null partition value.
fn transform_column(
    f: &ResolvedPartitionField,
    col: &ArrayRef,
) -> Result<Vec<Option<PartitionValue>>> {
    use PartitionValue as P;
    use SourceType as S;
    use Transform as T;
    let n = col.len();
    if f.transform == T::Void {
        return Ok(vec![None; n]);
    }
    let want = f.source_type.arrow_type();
    let arr = if col.data_type() == &want {
        col.clone()
    } else {
        cast(col.as_ref(), &want).map_err(|e| {
            IceAgeError::Iceberg(format!(
                "partition source {:?}: cannot read {:?} as {want:?}: {e}",
                f.source_name,
                col.data_type()
            ))
        })?
    };
    let mut out = Vec::with_capacity(n);
    macro_rules! each {
        ($a:expr, |$v:ident| $body:expr) => {{
            let a = $a;
            for i in 0..n {
                if a.is_null(i) {
                    out.push(None);
                } else {
                    let $v = a.value(i);
                    out.push(Some($body));
                }
            }
        }};
    }
    match (f.source_type, f.transform) {
        (S::Boolean, T::Identity) => each!(arr.as_boolean(), |v| P::Bool(v)),
        (S::Float, T::Identity) => each!(arr.as_primitive::<Float32Type>(), |v| P::FloatBits(
            v.to_bits()
        )),
        (S::Double, T::Identity) => each!(arr.as_primitive::<Float64Type>(), |v| P::DoubleBits(
            v.to_bits()
        )),
        (S::Int, t) => each!(arr.as_primitive::<Int32Type>(), |v| match t {
            T::Bucket(b) => P::Int(bucket_long(v as i64, b)),
            T::Truncate(w) => P::Int(truncate_i32(v, w)),
            _ => P::Int(v),
        }),
        (S::Long, t) => each!(arr.as_primitive::<Int64Type>(), |v| match t {
            T::Bucket(b) => P::Int(bucket_long(v, b)),
            T::Truncate(w) => P::Long(truncate_i64(v, w)),
            _ => P::Long(v),
        }),
        (S::Date, t) => {
            let a = arr.as_primitive::<Date32Type>();
            for i in 0..n {
                if a.is_null(i) {
                    out.push(None);
                    continue;
                }
                let d = a.value(i);
                out.push(Some(match t {
                    T::Year => P::Int(year_of(d)?),
                    T::Month => P::Int(month_of(d)?),
                    T::Bucket(b) => P::Int(bucket_long(d as i64, b)),
                    _ => P::Int(d), // identity, day
                }));
            }
        }
        (S::Timestamp | S::TimestampTz, t) => {
            let a = arr.as_primitive::<TimestampMicrosecondType>();
            for i in 0..n {
                if a.is_null(i) {
                    out.push(None);
                    continue;
                }
                let ts = a.value(i);
                out.push(Some(match t {
                    T::Year => P::Int(year_of(micros_to_days(ts)?)?),
                    T::Month => P::Int(month_of(micros_to_days(ts)?)?),
                    T::Day => P::Int(micros_to_days(ts)?),
                    T::Hour => {
                        P::Int(i32::try_from(ts.div_euclid(MICROS_PER_HOUR)).map_err(|_| {
                            IceAgeError::Iceberg(format!("timestamp out of range: {ts}"))
                        })?)
                    }
                    T::Bucket(b) => P::Int(bucket_long(ts, b)),
                    _ => P::Long(ts), // identity
                }));
            }
        }
        (S::String, t) => each!(arr.as_string::<i32>(), |v| match t {
            T::Bucket(b) => P::Int(bucket(murmur3_32(v.as_bytes()), b)),
            T::Truncate(w) => P::Str(v.chars().take(w as usize).collect()),
            _ => P::Str(v.to_string()),
        }),
        (s, t) => {
            return Err(IceAgeError::UnsupportedTable(format!(
                "transform {t:?} on {s:?} is not supported. {PARTITION_REFUSAL_HINT}"
            )))
        }
    }
    Ok(out)
}

/// 32-bit Murmur3 (x86 variant, seed 0), as used by Iceberg's `bucket` transform.
pub fn murmur3_32(data: &[u8]) -> i32 {
    const C1: u32 = 0xcc9e_2d51;
    const C2: u32 = 0x1b87_3593;
    let mut h: u32 = 0;
    let (chunks, rem) = data.as_chunks::<4>();
    for ch in chunks {
        let mut k = u32::from_le_bytes(*ch);
        k = k.wrapping_mul(C1).rotate_left(15).wrapping_mul(C2);
        h ^= k;
        h = h.rotate_left(13).wrapping_mul(5).wrapping_add(0xe654_6b64);
    }
    if !rem.is_empty() {
        let mut k: u32 = 0;
        for (i, b) in rem.iter().enumerate() {
            k ^= (*b as u32) << (8 * i);
        }
        k = k.wrapping_mul(C1).rotate_left(15).wrapping_mul(C2);
        h ^= k;
    }
    h ^= data.len() as u32;
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    h as i32
}

/// Avro names must match `[A-Za-z_][A-Za-z0-9_]*`; Iceberg readers match partition fields by
/// field id, so other characters are replaced the way Iceberg Java does (`_x<HEX>`).
fn avro_safe_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for (i, c) in name.chars().enumerate() {
        let ok = c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit());
        if ok {
            out.push(c);
        } else if i == 0 && c.is_ascii_digit() {
            out.push('_');
            out.push(c);
        } else {
            out.push_str(&format!("_x{:X}", c as u32));
        }
    }
    if out.is_empty() {
        out.push('_');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iceberg::IcebergField;
    use arrow::array::{Date32Array, Int64Array, StringArray, TimestampMicrosecondArray};
    use arrow::datatypes::{Field, Schema};
    use std::sync::Arc;

    fn schema() -> IcebergSchema {
        let f = |id, name: &str, t: &str| IcebergField {
            id,
            name: name.into(),
            required: false,
            field_type: serde_json::json!(t),
            doc: None,
        };
        IcebergSchema {
            schema_type: "struct".into(),
            schema_id: 0,
            fields: vec![
                f(1, "id", "long"),
                f(2, "day", "date"),
                f(3, "ts", "timestamp"),
                f(4, "name", "string"),
                f(5, "amount", "decimal(10, 2)"),
            ],
        }
    }

    fn parts(spec_json: serde_json::Value) -> PartitionMetadata {
        serde_json::from_value(spec_json).unwrap()
    }

    fn one_field(source_id: i32, transform: &str) -> PartitionMetadata {
        parts(serde_json::json!({
            "default-spec-id": 1,
            "partition-specs": [
                {"spec-id": 0, "fields": []},
                {"spec-id": 1, "fields": [
                    {"source-id": source_id, "field-id": 1000, "name": "p", "transform": transform}
                ]}
            ]
        }))
    }

    #[test]
    fn murmur3_matches_iceberg_spec_vectors() {
        // Iceberg spec, Appendix B: 32-bit hash requirements.
        assert_eq!(murmur3_32(&34i64.to_le_bytes()), 2017239379); // int / long 34
        assert_eq!(murmur3_32(&17486i64.to_le_bytes()), -653330422); // date 2017-11-16
        assert_eq!(murmur3_32(&1510871468000000i64.to_le_bytes()), -2047944441); // timestamp 2017-11-16T22:31:08
        assert_eq!(murmur3_32(b"iceberg"), 1210000089);
        assert_eq!(murmur3_32(&[0, 1, 2, 3]), -188683207);
    }

    #[test]
    fn date_and_timestamp_transforms() {
        // 2017-11-16 = 17486 days; 22:31:08 that day.
        assert_eq!(year_of(17486).unwrap(), 47);
        assert_eq!(month_of(17486).unwrap(), 47 * 12 + 10);
        assert_eq!(year_of(-1).unwrap(), -1); // 1969-12-31
        assert_eq!(month_of(-1).unwrap(), -1);
        let ts = 1510871468000000i64;
        assert_eq!(micros_to_days(ts).unwrap(), 17486);
        assert_eq!(micros_to_days(-1).unwrap(), -1);
        assert_eq!(ts.div_euclid(MICROS_PER_HOUR), 419686);
    }

    #[test]
    fn truncate_matches_spec_and_wraps_at_the_minimum() {
        // Iceberg spec examples: truncate[10] of 1 is 0, of -1 is -10.
        assert_eq!(truncate_i32(1, 10), 0);
        assert_eq!(truncate_i32(-1, 10), -10);
        assert_eq!(truncate_i64(-1, 10), -10);
        assert_eq!(truncate_i32(i32::MAX, 10), 2147483640);
        // Java: Integer.MIN_VALUE - 2 wraps; no panic in debug builds.
        assert_eq!(truncate_i32(i32::MIN, 10), i32::MIN.wrapping_sub(2));
        assert_eq!(truncate_i64(i64::MIN, 10), i64::MIN.wrapping_sub(2));
        assert_eq!(
            truncate_i32(i32::MIN, i32::MAX as u32),
            i32::MIN.wrapping_sub(2147483646)
        );
    }

    #[test]
    fn transform_parse_accepts_known_and_rejects_others() {
        assert_eq!(Transform::parse("identity"), Some(Transform::Identity));
        assert_eq!(Transform::parse("bucket[16]"), Some(Transform::Bucket(16)));
        assert_eq!(
            Transform::parse("truncate[4]"),
            Some(Transform::Truncate(4))
        );
        assert_eq!(Transform::parse("bucket[0]"), None);
        assert_eq!(Transform::parse("zorder"), None);
        assert_eq!(Transform::parse("bucket"), None);
    }

    #[test]
    fn unpartitioned_default_spec_resolves_to_its_spec_id() {
        let p = parts(serde_json::json!({
            "default-spec-id": 2,
            "partition-specs": [{"spec-id": 0, "fields": [
                {"source-id": 2, "field-id": 1000, "name": "day", "transform": "identity"}]},
                {"spec-id": 2, "fields": []}]
        }));
        let r = resolve_write_spec("ns.t", &p, &schema(), None).unwrap();
        assert_eq!(r.spec_id, 2);
        assert!(!r.is_partitioned());
        let none =
            resolve_write_spec("ns.t", &PartitionMetadata::default(), &schema(), None).unwrap();
        assert_eq!(none.spec_id, 0);
        assert!(!none.is_partitioned());
    }

    #[test]
    fn legacy_v1_partition_spec_gets_field_ids() {
        let p = parts(serde_json::json!({
            "partition-spec": [{"source-id": 2, "name": "day", "transform": "identity"}]
        }));
        let r = resolve_write_spec("ns.t", &p, &schema(), None).unwrap();
        assert_eq!(r.spec_id, 0);
        assert_eq!(r.fields[0].field_id, 1000);
    }

    #[test]
    fn unsupported_partition_specs_are_refused_before_writing() {
        let cols: Vec<String> = ["id", "day", "ts", "name", "amount"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        for (source, transform, why) in [
            (2, "zorder", "not supported"),
            (5, "identity", "not supported as a partition source"),
            (4, "day", "cannot be applied"),
            (2, "hour", "cannot be applied"),
            (99, "identity", "not a top-level column"),
        ] {
            let err = resolve_write_spec(
                "ns.t",
                &one_field(source, transform),
                &schema(),
                Some(&cols),
            )
            .unwrap_err();
            match err {
                IceAgeError::UnsupportedTable(m) => {
                    assert!(m.contains(why), "{transform}: {m}");
                    assert!(m.contains("Nothing was written"), "{m}");
                }
                other => panic!("expected UnsupportedTable, got {other:?}"),
            }
        }
        // Missing partition source column in the data.
        let err = resolve_write_spec(
            "ns.t",
            &one_field(2, "identity"),
            &schema(),
            Some(&["id".to_string()]),
        )
        .unwrap_err();
        assert!(
            matches!(err, IceAgeError::UnsupportedTable(m) if m.contains("has no column \"day\""))
        );
        // Default spec id with no matching spec.
        let bad = parts(
            serde_json::json!({"default-spec-id": 7, "partition-specs": [{"spec-id": 0, "fields": []}]}),
        );
        assert!(matches!(
            resolve_write_spec("ns.t", &bad, &schema(), None),
            Err(IceAgeError::UnsupportedTable(_))
        ));
    }

    #[test]
    fn split_groups_rows_by_partition_tuple() {
        let p = parts(serde_json::json!({
            "default-spec-id": 0,
            "partition-specs": [{"spec-id": 0, "fields": [
                {"source-id": 2, "field-id": 1000, "name": "day", "transform": "identity"},
                {"source-id": 3, "field-id": 1001, "name": "ts_hour", "transform": "hour"},
                {"source-id": 4, "field-id": 1002, "name": "name_trunc", "transform": "truncate[2]"},
                {"source-id": 1, "field-id": 1003, "name": "id_bucket", "transform": "bucket[4]"}
            ]}]
        }));
        let cols: Vec<String> = ["id", "day", "ts", "name"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let spec = resolve_write_spec("ns.t", &p, &schema(), Some(&cols)).unwrap();
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, true),
            Field::new("day", DataType::Date32, true),
            Field::new("ts", DataType::Timestamp(TimeUnit::Microsecond, None), true),
            Field::new("name", DataType::Utf8, true),
        ]));
        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![34, 34, 34])),
                Arc::new(Date32Array::from(vec![Some(17486), Some(17486), None])),
                Arc::new(TimestampMicrosecondArray::from(vec![
                    1510871468000000,
                    1510871468000000,
                    1510871468000000,
                ])),
                Arc::new(StringArray::from(vec!["iceberg", "ice", "iceberg"])),
            ],
        )
        .unwrap();
        let groups = split_by_partition(&spec, &batch).unwrap();
        // (day, hour, trunc, bucket): rows 0 and 1 share every value; row 2 has a null day.
        assert_eq!(groups.len(), 2);
        let total: usize = groups.iter().map(|(_, b)| b.num_rows()).sum();
        assert_eq!(total, 3);
        let bucket_34 = (2017239379 & i32::MAX) % 4;
        let null_day = groups.iter().find(|(k, _)| k[0].is_none()).unwrap();
        assert_eq!(null_day.1.num_rows(), 1);
        let dated = groups.iter().find(|(k, _)| k[0].is_some()).unwrap();
        assert_eq!(
            dated.0,
            vec![
                Some(PartitionValue::Int(17486)),
                Some(PartitionValue::Int(419686)),
                Some(PartitionValue::Str("ic".into())),
                Some(PartitionValue::Int(bucket_34)),
            ]
        );
        assert_eq!(dated.1.num_rows(), 2);
        // The Avro partition type carries the partition field ids and nullable result types.
        let avro = spec.avro_partition_type();
        assert_eq!(avro["fields"][0]["field-id"], 1000);
        assert_eq!(avro["fields"][0]["type"][1]["logicalType"], "date");
        assert_eq!(avro["fields"][3]["type"][1], "int");
    }

    #[test]
    fn avro_names_are_sanitised() {
        assert_eq!(avro_safe_name("day"), "day");
        assert_eq!(avro_safe_name("1st"), "_1st");
        assert_eq!(avro_safe_name("a-b"), "a_x2Db");
    }
}
