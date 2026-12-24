//! Per-file column statistics from Iceberg manifests: counts and lower/upper bounds, keyed by field
//! id. Everything here reads metadata files only (manifest lists and manifests), never data files,
//! so it works with a credential limited to a table's `metadata/` prefix.

use std::collections::BTreeMap;
use std::io::Cursor;

use apache_avro::types::Value;
use apache_avro::Reader as AvroReader;
use serde::{Deserialize, Serialize};

use iceage_core::{IceAgeError, Result};

use crate::iceberg::{
    avro_as_i32, avro_as_i64, avro_as_str, avro_field, read_manifest_list, Snapshot,
};
use crate::routes::StorageRouter;

/// Manifest entry status (Iceberg spec): 0 EXISTING, 1 ADDED, 2 DELETED.
pub const STATUS_EXISTING: i32 = 0;
pub const STATUS_ADDED: i32 = 1;
pub const STATUS_DELETED: i32 = 2;

/// One manifest entry with the statistics the writer recorded for it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileStats {
    pub status: i32,
    /// Snapshot that added or deleted the file (inherited from the manifest when null).
    pub snapshot_id: Option<i64>,
    /// 0 = data, 1 = position deletes, 2 = equality deletes.
    pub content: i32,
    pub file_path: String,
    pub record_count: i64,
    pub value_counts: BTreeMap<i32, i64>,
    pub null_counts: BTreeMap<i32, i64>,
    pub lower_bounds: BTreeMap<i32, Vec<u8>>,
    pub upper_bounds: BTreeMap<i32, Vec<u8>>,
}

/// The files a snapshot itself added and deleted, and how many manifest bytes were read.
#[derive(Debug, Clone, Default)]
pub struct SnapshotChanges {
    pub added: Vec<FileStats>,
    pub deleted: Vec<FileStats>,
    pub manifest_bytes: u64,
    /// Row-level delete files (position or equality) the snapshot added.
    pub added_delete_files: usize,
    /// Entries that change the table but are not data files this snapshot added or removed:
    /// delete files it removed, and entries in manifests it wrote that are marked added or
    /// deleted under another snapshot's id.
    pub unattributed_entries: usize,
}

fn kv_records(df: &[(String, Value)], name: &str) -> Vec<(i32, Value)> {
    let Some(mut v) = avro_field(df, name) else {
        return Vec::new();
    };
    while let Value::Union(_, inner) = v {
        v = inner;
    }
    match v {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| {
                let Value::Record(kv) = item else {
                    return None;
                };
                let key = avro_field(kv, "key").and_then(avro_as_i32)?;
                Some((key, avro_field(kv, "value")?.clone()))
            })
            .collect(),
        Value::Map(m) => m
            .iter()
            .filter_map(|(k, v)| Some((k.parse().ok()?, v.clone())))
            .collect(),
        _ => Vec::new(),
    }
}

fn as_bytes(v: &Value) -> Option<Vec<u8>> {
    match v {
        Value::Bytes(b) => Some(b.clone()),
        Value::Fixed(_, b) => Some(b.clone()),
        Value::Union(_, inner) => as_bytes(inner),
        _ => None,
    }
}

/// Parse every entry of a manifest, including DELETED ones, with its column statistics.
/// `manifest_snapshot_id` is the manifest's `added_snapshot_id`, inherited by entries whose own
/// snapshot id is null (format v2).
pub fn parse_manifest_stats(
    bytes: &[u8],
    manifest_snapshot_id: Option<i64>,
) -> Result<Vec<FileStats>> {
    let reader = AvroReader::new(Cursor::new(bytes))
        .map_err(|e| IceAgeError::Iceberg(format!("manifest Avro open failed: {e}")))?;
    let mut out = Vec::new();
    for item in reader {
        let val =
            item.map_err(|e| IceAgeError::Iceberg(format!("manifest Avro entry error: {e}")))?;
        let Value::Record(fields) = val else {
            continue;
        };
        let Some(Value::Record(df)) = avro_field(&fields, "data_file") else {
            continue;
        };
        let counts = |name: &str| -> BTreeMap<i32, i64> {
            kv_records(df, name)
                .into_iter()
                .filter_map(|(k, v)| Some((k, avro_as_i64(&v)?)))
                .collect()
        };
        let bounds = |name: &str| -> BTreeMap<i32, Vec<u8>> {
            kv_records(df, name)
                .into_iter()
                .filter_map(|(k, v)| Some((k, as_bytes(&v)?)))
                .collect()
        };
        out.push(FileStats {
            status: avro_field(&fields, "status")
                .and_then(avro_as_i32)
                .unwrap_or(STATUS_ADDED),
            snapshot_id: avro_field(&fields, "snapshot_id")
                .and_then(avro_as_i64)
                .or(manifest_snapshot_id),
            content: avro_field(df, "content").and_then(avro_as_i32).unwrap_or(0),
            file_path: avro_field(df, "file_path")
                .and_then(avro_as_str)
                .unwrap_or_default()
                .to_string(),
            record_count: avro_field(df, "record_count")
                .and_then(avro_as_i64)
                .unwrap_or(0),
            value_counts: counts("value_counts"),
            null_counts: counts("null_value_counts"),
            lower_bounds: bounds("lower_bounds"),
            upper_bounds: bounds("upper_bounds"),
        });
    }
    Ok(out)
}

/// The data files a snapshot added and deleted. Only manifests written by that snapshot can hold
/// its ADDED and DELETED entries, so the others are skipped (v1 lists without
/// `added_snapshot_id` are read whole and filtered by entry).
pub async fn read_snapshot_changes(
    router: &StorageRouter,
    snap: &Snapshot,
) -> Result<SnapshotChanges> {
    let mut out = SnapshotChanges::default();
    for m in read_manifest_list(router, snap).await? {
        // A manifest an earlier snapshot wrote records none of this snapshot's changes.
        if m.added_snapshot_id.is_some_and(|id| id != snap.snapshot_id) {
            continue;
        }
        let written_here = m.added_snapshot_id == Some(snap.snapshot_id);
        let bytes = router.get_bytes(&m.manifest_path).await?;
        out.manifest_bytes += bytes.len() as u64;
        for e in parse_manifest_stats(&bytes, m.added_snapshot_id)? {
            if e.status != STATUS_ADDED && e.status != STATUS_DELETED {
                continue;
            }
            if e.snapshot_id != Some(snap.snapshot_id) {
                // In a manifest this snapshot wrote, an added or deleted entry belongs to it.
                if written_here {
                    out.unattributed_entries += 1;
                }
                continue;
            }
            match (m.content != 0 || e.content != 0, e.status) {
                (true, STATUS_ADDED) => out.added_delete_files += 1,
                (true, _) => out.unattributed_entries += 1,
                (false, STATUS_ADDED) => out.added.push(e),
                (false, _) => out.deleted.push(e),
            }
        }
    }
    Ok(out)
}

/// Every live data file of a snapshot, with its statistics.
pub async fn read_live_files(router: &StorageRouter, snap: &Snapshot) -> Result<Vec<FileStats>> {
    let mut out = Vec::new();
    for m in read_manifest_list(router, snap).await? {
        if m.content != 0 {
            continue;
        }
        let bytes = router.get_bytes(&m.manifest_path).await?;
        out.extend(
            parse_manifest_stats(&bytes, m.added_snapshot_id)?
                .into_iter()
                .filter(|e| e.content == 0 && e.status != STATUS_DELETED),
        );
    }
    Ok(out)
}

pub use iceage_core::watch_rules::{
    decode_bound, is_numeric, is_temporal, primitive_type_name, BoundValue,
};

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_bounds_by_type_and_by_write_type_after_promotion() {
        assert_eq!(
            decode_bound(&json!("int"), &7i32.to_le_bytes()),
            Some(BoundValue::Int(7))
        );
        assert_eq!(
            decode_bound(&json!("long"), &(1i64 << 40).to_le_bytes()),
            Some(BoundValue::Int(1 << 40))
        );
        // int -> long promotion: an old file's 4-byte bound.
        assert_eq!(
            decode_bound(&json!("long"), &5000i32.to_le_bytes()),
            Some(BoundValue::Int(5000))
        );
        assert_eq!(
            decode_bound(&json!("double"), &2.5f64.to_le_bytes()),
            Some(BoundValue::Float(2.5))
        );
        // float -> double promotion.
        assert_eq!(
            decode_bound(&json!("double"), &1.5f32.to_le_bytes()),
            Some(BoundValue::Float(1.5))
        );
        assert_eq!(
            decode_bound(&json!("string"), b"EUR"),
            Some(BoundValue::Str("EUR".into()))
        );
        assert_eq!(
            decode_bound(&json!("date"), &20798i32.to_le_bytes()),
            Some(BoundValue::Int(20798))
        );
        // decimal(10,2): unscaled -1234 -> -12.34
        assert_eq!(
            decode_bound(&json!("decimal(10,2)"), &(-1234i16).to_be_bytes()),
            Some(BoundValue::Float(-12.34))
        );
        assert_eq!(decode_bound(&json!("double"), &[1, 2, 3]), None);
        assert!(is_temporal(&json!("timestamptz")) && !is_temporal(&json!("long")));
        assert!(is_numeric(&json!("decimal(9,3)")) && !is_numeric(&json!("string")));
    }

    #[test]
    fn parses_counts_and_bounds_and_inherits_the_manifest_snapshot() {
        use apache_avro::{Schema, Writer};
        let schema = Schema::parse_str(
            r#"{"type":"record","name":"manifest_entry","fields":[
              {"name":"status","type":"int"},
              {"name":"snapshot_id","type":["null","long"],"default":null},
              {"name":"data_file","type":{"type":"record","name":"r2","fields":[
                {"name":"content","type":"int"},
                {"name":"file_path","type":"string"},
                {"name":"record_count","type":"long"},
                {"name":"value_counts","type":["null",{"type":"array","items":{"type":"record","name":"k1","fields":[{"name":"key","type":"int"},{"name":"value","type":"long"}]}}],"default":null},
                {"name":"null_value_counts","type":["null",{"type":"array","items":{"type":"record","name":"k2","fields":[{"name":"key","type":"int"},{"name":"value","type":"long"}]}}],"default":null},
                {"name":"lower_bounds","type":["null",{"type":"array","items":{"type":"record","name":"k3","fields":[{"name":"key","type":"int"},{"name":"value","type":"bytes"}]}}],"default":null},
                {"name":"upper_bounds","type":["null",{"type":"array","items":{"type":"record","name":"k4","fields":[{"name":"key","type":"int"},{"name":"value","type":"bytes"}]}}],"default":null}
              ]}}]}"#,
        )
        .unwrap();
        let kv_long = |k: i32, v: i64| {
            Value::Record(vec![
                ("key".into(), Value::Int(k)),
                ("value".into(), Value::Long(v)),
            ])
        };
        let kv_bytes = |k: i32, v: Vec<u8>| {
            Value::Record(vec![
                ("key".into(), Value::Int(k)),
                ("value".into(), Value::Bytes(v)),
            ])
        };
        let entry = |status: i32, sid: Option<i64>, path: &str| {
            Value::Record(vec![
                ("status".into(), Value::Int(status)),
                (
                    "snapshot_id".into(),
                    match sid {
                        Some(s) => Value::Union(1, Box::new(Value::Long(s))),
                        None => Value::Union(0, Box::new(Value::Null)),
                    },
                ),
                (
                    "data_file".into(),
                    Value::Record(vec![
                        ("content".into(), Value::Int(0)),
                        ("file_path".into(), Value::String(path.into())),
                        ("record_count".into(), Value::Long(10)),
                        (
                            "value_counts".into(),
                            Value::Union(1, Box::new(Value::Array(vec![kv_long(1, 10)]))),
                        ),
                        (
                            "null_value_counts".into(),
                            Value::Union(1, Box::new(Value::Array(vec![kv_long(1, 2)]))),
                        ),
                        (
                            "lower_bounds".into(),
                            Value::Union(
                                1,
                                Box::new(Value::Array(vec![kv_bytes(
                                    1,
                                    3i64.to_le_bytes().to_vec(),
                                )])),
                            ),
                        ),
                        (
                            "upper_bounds".into(),
                            Value::Union(
                                1,
                                Box::new(Value::Array(vec![kv_bytes(
                                    1,
                                    12i64.to_le_bytes().to_vec(),
                                )])),
                            ),
                        ),
                    ]),
                ),
            ])
        };
        let mut w = Writer::new(&schema, Vec::new());
        w.append(entry(STATUS_ADDED, None, "s3://b/t/data/a.parquet"))
            .unwrap();
        w.append(entry(STATUS_DELETED, Some(7), "s3://b/t/data/b.parquet"))
            .unwrap();
        let bytes = w.into_inner().unwrap();
        let got = parse_manifest_stats(&bytes, Some(42)).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(
            got[0].snapshot_id,
            Some(42),
            "null snapshot id inherits the manifest's"
        );
        assert_eq!(got[1].snapshot_id, Some(7));
        assert_eq!(got[1].status, STATUS_DELETED);
        assert_eq!(got[0].value_counts.get(&1), Some(&10));
        assert_eq!(got[0].null_counts.get(&1), Some(&2));
        assert_eq!(
            decode_bound(&json!("long"), &got[0].lower_bounds[&1]),
            Some(BoundValue::Int(3))
        );
        assert_eq!(
            decode_bound(&json!("long"), &got[0].upper_bounds[&1]),
            Some(BoundValue::Int(12))
        );
    }
}
