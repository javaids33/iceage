//! Review of the native Iceberg writer, the catalog client, the storage router and the DAG.
//!
//! Tests named `bug_*` reproduce defects and are `#[ignore]`d so the suite stays green; run them
//! with `cargo test -p iceage-storage --test review_storage_core -- --ignored`. The other tests
//! pin behaviour that had no test.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use arrow::array::{Array, ArrayRef, Int32Array, Int64Array, RecordBatch, StringArray};
use arrow::datatypes::{DataType, Field, Schema};
use axum::extract::{OriginalUri, State};
use axum::http::Method;
use axum::Router;
use object_store::memory::InMemory;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use serde_json::{json, Value};

use iceage_core::bundle::Bundle;
use iceage_core::keyring::{sign_bundle, signing_key_from_hex, Keyring};
use iceage_core::puffin::{self, build_statistics_file_metadata, Blob, RUSTLAKE_TABLE_CODE_V1};
use iceage_storage::dag::{reconstruct_table_dag, CodeStatus};
use iceage_storage::iceberg::{
    attach_code, encode_manifest_list_avro, parse_manifest_list, write_arrow_snapshot,
    IcebergRestClient, ManifestListWrite, TableMetadata,
};
use iceage_storage::routes::StorageRouter;

// ---------------------------------------------------------------------------------------------
// A recording, in-process Iceberg REST catalog that serves one fixed table.
// ---------------------------------------------------------------------------------------------

#[derive(Clone)]
struct Mock {
    metadata: Arc<Value>,
    /// (method, path and query, JSON body) of every request but `GET /v1/config`.
    seen: Arc<Mutex<Vec<(String, String, Value)>>>,
}

async fn handler(
    State(m): State<Mock>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    body: axum::body::Bytes,
) -> axum::Json<Value> {
    if uri.path().ends_with("/v1/config") {
        return axum::Json(json!({"defaults": {}, "overrides": {}}));
    }
    m.seen.lock().unwrap().push((
        method.to_string(),
        uri.to_string(),
        serde_json::from_slice(&body).unwrap_or(Value::Null),
    ));
    axum::Json(json!({
        "metadata-location": "s3://warehouse/ns/t/metadata/1.metadata.json",
        "metadata": *m.metadata,
    }))
}

async fn mock_catalog(metadata: Value) -> (IcebergRestClient, Mock) {
    let mock = Mock {
        metadata: Arc::new(metadata),
        seen: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new().fallback(handler).with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let rest = IcebergRestClient::new(format!("http://{addr}"), "none", json!({}));
    (rest, mock)
}

fn posts(mock: &Mock) -> Vec<Value> {
    mock.seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _, _)| m == "POST")
        .map(|(_, _, b)| b.clone())
        .collect()
}

/// A format v2, unpartitioned table `ns.t` at `s3://warehouse/ns/t` with `fields` as schema 0
/// and `main` at snapshot 10.
fn table(fields: Value, extra: Value) -> Value {
    let mut t = json!({
        "format-version": 2,
        "table-uuid": "00000000-0000-0000-0000-000000000001",
        "location": "s3://warehouse/ns/t",
        "last-sequence-number": 1,
        "last-updated-ms": 0,
        "last-column-id": 10,
        "current-schema-id": 0,
        "schemas": [{"type": "struct", "schema-id": 0, "fields": fields}],
        "partition-specs": [{"spec-id": 0, "fields": []}],
        "default-spec-id": 0,
        "current-snapshot-id": 10,
        "snapshots": [{
            "snapshot-id": 10, "sequence-number": 1, "timestamp-ms": 1,
            "manifest-list": "", "summary": {"operation": "append"}, "schema-id": 0
        }],
        "refs": {"main": {"snapshot-id": 10, "type": "branch"}},
    });
    for (k, v) in extra.as_object().unwrap() {
        t[k] = v.clone();
    }
    t
}

fn memory_router() -> (StorageRouter, Arc<InMemory>) {
    let mem = Arc::new(InMemory::new());
    (
        StorageRouter::default().with_memory_store("s3://warehouse/", mem.clone()),
        mem,
    )
}

/// Every data file the writer put under the table's `data/` directory, decoded.
async fn written_data(router: &StorageRouter) -> Vec<RecordBatch> {
    let mut out = Vec::new();
    for path in router
        .list_prefix("s3://warehouse/ns/t/data/")
        .await
        .unwrap()
    {
        let bytes = router.get_bytes(&path).await.unwrap();
        let reader = ParquetRecordBatchReaderBuilder::try_new(bytes)
            .unwrap()
            .build()
            .unwrap();
        out.extend(reader.map(|b| b.unwrap()));
    }
    out
}

fn batch(cols: Vec<(&str, ArrayRef)>) -> RecordBatch {
    let schema = Schema::new(
        cols.iter()
            .map(|(n, a)| Field::new(*n, a.data_type().clone(), true))
            .collect::<Vec<_>>(),
    );
    RecordBatch::try_new(Arc::new(schema), cols.into_iter().map(|(_, a)| a).collect()).unwrap()
}

// ---------------------------------------------------------------------------------------------
// Bug reproductions
// ---------------------------------------------------------------------------------------------

/// The writer reuses the table's schema when the column names match and casts the batches to it
/// with Arrow's default (`safe: true`) cast, which turns every value that does not fit into
/// NULL. Here a long that overflows `int` and a string that is not a number are committed as
/// NULLs, with no error. (The reader refuses the same situation: see
/// `a_value_that_does_not_fit_the_schema_type_is_an_error_not_null`.)
#[tokio::test]
async fn bug_native_write_turns_values_that_do_not_fit_into_null() {
    let (rest, mock) = mock_catalog(table(
        json!([
            {"id": 1, "name": "id", "required": false, "type": "int"},
            {"id": 2, "name": "amount", "required": false, "type": "long"},
        ]),
        json!({}),
    ))
    .await;
    let (router, _) = memory_router();
    let input = batch(vec![
        ("id", Arc::new(Int64Array::from(vec![1, 3_000_000_000]))),
        ("amount", Arc::new(StringArray::from(vec!["12", "n/a"]))),
    ]);
    let res = write_arrow_snapshot(&rest, &router, "ns.t", None, &[input], BTreeMap::new()).await;
    if res.is_err() {
        return; // refusing the write is the fix
    }
    let committed = posts(&mock)
        .iter()
        .any(|b| b["updates"][0]["action"] == "add-snapshot");
    let written = written_data(&router).await;
    let nulls: usize = written
        .iter()
        .flat_map(|b| b.columns().iter().map(|c| c.null_count()))
        .sum();
    assert!(
        !committed || nulls == 0,
        "a snapshot was committed with {nulls} NULL(s) that the input did not have: {written:?}"
    );
}

/// `iceberg_type_to_arrow` maps every nested Iceberg type (struct, list, map) to `Utf8`, and the
/// writer aligns batches to that. A table with a struct column (created by Spark, say) that gets
/// a native write with a string column of that name is committed with a Parquet string column
/// carrying the struct's field id: every engine then fails to read the table.
#[tokio::test]
async fn bug_native_write_writes_a_string_into_a_struct_column() {
    let (rest, mock) = mock_catalog(table(
        json!([
            {"id": 1, "name": "id", "required": false, "type": "long"},
            {"id": 2, "name": "payload", "required": false, "type": {
                "type": "struct",
                "fields": [{"id": 3, "name": "x", "required": false, "type": "long"}]
            }},
        ]),
        json!({}),
    ))
    .await;
    let (router, _) = memory_router();
    let input = batch(vec![
        ("id", Arc::new(Int64Array::from(vec![1]))),
        ("payload", Arc::new(StringArray::from(vec![r#"{"x": 1}"#]))),
    ]);
    let res = write_arrow_snapshot(&rest, &router, "ns.t", None, &[input], BTreeMap::new()).await;
    if res.is_err() {
        return; // refusing the write is the fix
    }
    let committed = posts(&mock)
        .iter()
        .any(|b| b["updates"][0]["action"] == "add-snapshot");
    let written = written_data(&router).await;
    let payload_types: Vec<DataType> = written
        .iter()
        .filter_map(|b| b.column_by_name("payload").map(|c| c.data_type().clone()))
        .collect();
    assert!(
        !committed
            || payload_types
                .iter()
                .all(|t| matches!(t, DataType::Struct(_))),
        "committed a data file whose struct column `payload` holds {payload_types:?}"
    );
}

/// A table with a list or map column (or a write whose data has one) is refused before anything
/// is written or committed.
#[tokio::test]
async fn fixes_native_write_refuses_list_and_map_columns() {
    for ty in [
        json!({"type": "list", "element-id": 3, "element": "long", "element-required": false}),
        json!({"type": "map", "key-id": 3, "key": "string", "value-id": 4, "value": "long",
               "value-required": false}),
    ] {
        let (rest, mock) = mock_catalog(table(
            json!([
                {"id": 1, "name": "id", "required": false, "type": "long"},
                {"id": 2, "name": "nested", "required": false, "type": ty},
            ]),
            json!({}),
        ))
        .await;
        let (router, _) = memory_router();
        let input = batch(vec![
            ("id", Arc::new(Int64Array::from(vec![1]))),
            ("nested", Arc::new(StringArray::from(vec!["[1]"]))),
        ]);
        let err = write_arrow_snapshot(&rest, &router, "ns.t", None, &[input], BTreeMap::new())
            .await
            .expect_err("nested column must be refused");
        let msg = err.to_string();
        assert!(
            msg.contains("nested") && msg.contains("not supported"),
            "{msg}"
        );
        assert!(matches!(
            err,
            iceage_core::error::IceAgeError::UnsupportedTable(_)
        ));
        assert!(written_data(&router).await.is_empty());
        assert!(posts(&mock).is_empty(), "nothing may be committed");
    }
}

/// `attach_code` reads the snapshot's existing statistics file to keep its other blobs, but turns
/// any read error into "no blobs" (`unwrap_or_default`). A spec-valid Puffin file IceAge cannot
/// decode (here an `lz4` blob; a transient storage error does the same) is then replaced by a
/// file holding only the code blob, and the other engine's statistics are gone from the table.
#[tokio::test]
async fn bug_attach_code_drops_statistics_it_cannot_read() {
    let (router, _) = memory_router();
    // A Puffin file with one theta sketch blob compressed with lz4 (valid per the Puffin spec).
    let blob_bytes = b"lz4-frame-bytes".to_vec();
    let footer = json!({
        "blobs": [{
            "type": "apache-datasketches-theta-v1", "fields": [1],
            "snapshot-id": 10, "sequence-number": 1,
            "offset": 4, "length": blob_bytes.len(),
            "compression-codec": "lz4"
        }],
        "properties": {"created-by": "Trino"}
    });
    let payload = serde_json::to_vec(&footer).unwrap();
    let mut file = puffin::MAGIC.to_vec();
    file.extend_from_slice(&blob_bytes);
    file.extend_from_slice(puffin::MAGIC);
    file.extend_from_slice(&payload);
    file.extend_from_slice(&(payload.len() as i32).to_le_bytes());
    file.extend_from_slice(&0u32.to_le_bytes());
    file.extend_from_slice(puffin::MAGIC);
    let footer_size = 4 + payload.len() + 12;
    let old_path = "s3://warehouse/ns/t/metadata/10-theta.stats";
    router.put_bytes(old_path, file.clone()).await.unwrap();

    let (rest, mock) = mock_catalog(table(
        json!([{"id": 1, "name": "id", "required": false, "type": "long"}]),
        json!({"statistics": [{
            "snapshot-id": 10,
            "statistics-path": old_path,
            "file-size-in-bytes": file.len(),
            "file-footer-size-in-bytes": footer_size,
            "blob-metadata": [{
                "type": "apache-datasketches-theta-v1", "snapshot-id": 10,
                "sequence-number": 1, "fields": [1], "properties": {}
            }]
        }]}),
    ))
    .await;

    let res = attach_code(
        &rest,
        &router,
        "ns.t",
        10,
        b"bundle".to_vec(),
        BTreeMap::new(),
    )
    .await;
    // Must take the "keep the blob" branch: the lz4 blob is copied through unchanged.
    res.expect("attach_code keeps blobs it cannot decode");
    let set_stats = posts(&mock)
        .into_iter()
        .find(|b| b["updates"][0]["action"] == "set-statistics")
        .expect("attach_code committed statistics");
    let stats = &set_stats["updates"][0]["statistics"];
    let new_path = stats["statistics-path"].as_str().unwrap().to_string();
    let raw = puffin::read_raw(&router.get_bytes(&new_path).await.unwrap()).unwrap();
    let theta = raw
        .iter()
        .find(|b| b.blob_type == "apache-datasketches-theta-v1")
        .unwrap_or_else(|| panic!("the theta sketch was dropped"));
    assert_eq!(theta.stored, blob_bytes, "blob bytes must be identical");
    assert_eq!(theta.codec.as_deref(), Some("lz4"));
    assert_eq!(theta.fields, vec![1]);
    assert_eq!((theta.snapshot_id, theta.sequence_number), (10, 1));
    assert!(raw.iter().any(|b| b.blob_type == RUSTLAKE_TABLE_CODE_V1));
    // The code blob stays out of table-metadata `blob-metadata`; the other blob is listed.
    let listed: Vec<&str> = stats["blob-metadata"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["type"].as_str().unwrap())
        .collect();
    assert_eq!(listed, vec!["apache-datasketches-theta-v1"]);
}

/// A statistics file with a corrupt footer cannot be read, so `attach_code` refuses: it names the
/// path, says nothing was replaced, and posts no `set-statistics`.
#[tokio::test]
async fn fixes_attach_code_refuses_unreadable_statistics_file() {
    let (router, _) = memory_router();
    let old_path = "s3://warehouse/ns/t/metadata/10-bad.stats";
    router
        .put_bytes(
            old_path,
            b"PFA1 this is not a valid puffin file PFA1".to_vec(),
        )
        .await
        .unwrap();
    let (rest, mock) = mock_catalog(table(
        json!([{"id": 1, "name": "id", "required": false, "type": "long"}]),
        json!({"statistics": [{
            "snapshot-id": 10, "statistics-path": old_path,
            "file-size-in-bytes": 41, "file-footer-size-in-bytes": 12, "blob-metadata": []
        }]}),
    ))
    .await;
    let err = attach_code(&rest, &router, "ns.t", 10, b"b".to_vec(), BTreeMap::new())
        .await
        .expect_err("an unreadable statistics file must refuse");
    let msg = err.to_string();
    assert!(msg.contains(old_path), "error must name the path: {msg}");
    assert!(msg.contains("nothing was replaced"), "{msg}");
    assert!(
        !posts(&mock)
            .iter()
            .any(|b| b["updates"][0]["action"] == "set-statistics"),
        "no set-statistics may be posted"
    );
}

/// A referenced statistics file that does not exist leaves nothing to preserve: proceed.
#[tokio::test]
async fn fixes_attach_code_proceeds_when_statistics_file_missing() {
    let (router, _) = memory_router();
    let (rest, mock) = mock_catalog(table(
        json!([{"id": 1, "name": "id", "required": false, "type": "long"}]),
        json!({"statistics": [{
            "snapshot-id": 10,
            "statistics-path": "s3://warehouse/ns/t/metadata/10-gone.stats",
            "file-size-in-bytes": 1, "file-footer-size-in-bytes": 1, "blob-metadata": []
        }]}),
    ))
    .await;
    attach_code(&rest, &router, "ns.t", 10, b"b".to_vec(), BTreeMap::new())
        .await
        .expect("a missing statistics file does not block attaching code");
    assert!(posts(&mock)
        .iter()
        .any(|b| b["updates"][0]["action"] == "set-statistics"));
}

/// Multi-level namespaces: the Iceberg REST spec joins namespace levels with the unit separator
/// (`%1F`) in a path, but every route formats the namespace with `.`. `a.b.t` is sent as the
/// single-level namespace `"a.b"`, while `create_namespace` creates `["a", "b"]`.
#[tokio::test]
async fn bug_multi_level_namespace_is_not_encoded_with_the_unit_separator() {
    let (rest, mock) = mock_catalog(table(json!([]), json!({}))).await;
    let _ = rest.load_table_fqn("a.b.t").await;
    let path = mock.seen.lock().unwrap()[0].1.clone();
    assert!(
        path.ends_with("/v1/namespaces/a%1Fb/tables/t"),
        "requested {path}"
    );
}

/// A single-level namespace is unchanged by the unit-separator encoding.
#[tokio::test]
async fn fixes_single_level_namespace_path_unchanged() {
    let (rest, mock) = mock_catalog(table(json!([]), json!({}))).await;
    let _ = rest.load_table_fqn("ns.t").await;
    let path = mock.seen.lock().unwrap()[0].1.clone();
    assert!(
        path.ends_with("/v1/namespaces/ns/tables/t"),
        "requested {path}"
    );
}

/// Reserved characters in a namespace level or table name are percent-encoded, so they cannot
/// add path segments or a query string.
#[tokio::test]
async fn fixes_namespace_level_with_reserved_chars_is_percent_encoded() {
    let (rest, mock) = mock_catalog(table(json!([]), json!({}))).await;
    let _ = rest.load_table("a/b?x.c", "t u").await;
    let path = mock.seen.lock().unwrap()[0].1.clone();
    assert!(
        path.ends_with("/v1/namespaces/a%2Fb%3Fx%1Fc/tables/t%20u"),
        "requested {path}"
    );
}

/// `create_branch` commits `set-snapshot-ref` with no requirement, so it silently re-points an
/// existing branch, and turns an existing tag (an "immutable" release marker) into a branch.
/// `channels.rs` checks for the ref first, which leaves a window, and `create_tag` has the same
/// check-then-commit race.
#[tokio::test]
async fn bug_create_branch_overwrites_an_existing_tag() {
    let (rest, mock) = mock_catalog(table(
        json!([]),
        json!({
            "snapshots": [
                {"snapshot-id": 10, "sequence-number": 1, "timestamp-ms": 1,
                 "manifest-list": "", "summary": {"operation": "append"}},
                {"snapshot-id": 20, "parent-snapshot-id": 10, "sequence-number": 2,
                 "timestamp-ms": 2, "manifest-list": "", "summary": {"operation": "append"}}
            ],
            "refs": {
                "main": {"snapshot-id": 20, "type": "branch"},
                "release_v1": {"snapshot-id": 10, "type": "tag"}
            }
        }),
    ))
    .await;
    let res = rest.create_branch("ns.t", "release_v1", Some(20)).await;
    if res.is_err() {
        return;
    }
    let commit = posts(&mock).pop().expect("a commit was sent");
    let asserts_absent = commit["requirements"].as_array().unwrap().iter().any(|r| {
        r["type"] == "assert-ref-snapshot-id"
            && r["ref"] == "release_v1"
            && r["snapshot-id"].is_null()
    });
    assert!(
        asserts_absent,
        "create_branch re-pointed the existing tag with no requirement: {commit}"
    );
}

/// `create_tag` asserts the ref is absent, so a concurrent create loses with a conflict.
#[tokio::test]
async fn fixes_create_tag_asserts_absent() {
    let (rest, mock) = mock_catalog(table(json!([]), json!({}))).await;
    rest.create_tag("ns.t", "release_v2", 10, None)
        .await
        .unwrap();
    let commit = posts(&mock).pop().expect("a commit was sent");
    assert!(
        commit["requirements"].as_array().unwrap().iter().any(|r| {
            r["type"] == "assert-ref-snapshot-id"
                && r["ref"] == "release_v2"
                && r["snapshot-id"].is_null()
        }),
        "no absent-ref requirement: {commit}"
    );
}

/// With no storage route configured, the router still resolves any `file://` URI to the IceAge
/// server's own filesystem, rooted at `/`. Table locations, manifest lists and statistics paths
/// come from catalog metadata that any catalog writer controls (`LOCATION 'file:///...'` in
/// Spark), so a native write, `attach_code` or a scan touches the server host's files.
#[tokio::test]
async fn bug_router_writes_local_files_without_a_configured_route() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("written-by-iceage.parquet");
    let uri = url::Url::from_file_path(&target).unwrap().to_string();
    let router = StorageRouter::new(vec![]);
    let res = router.put_bytes(&uri, b"x".to_vec()).await;
    assert!(
        res.is_err() && !target.exists(),
        "an unrouted file:// URI wrote {}",
        target.display()
    );
}

/// The DAG reports `SignedVerified` (shown as SIGNED_VERIFIED) for a snapshot whose attached
/// bundle is validly signed but targets another table: `reconstruct_table_dag` calls
/// `verify_signature_raw`, which checks only the signature, and picks the bundle's first output
/// when none targets the table. A signed bundle copied from any table onto a snapshot written by
/// anything else is displayed as verified code. (The scheduler passes `Some(&fqn)` to
/// `verify_bundle`; the DAG does not.)
#[tokio::test]
async fn bug_dag_verifies_a_bundle_signed_for_another_table() {
    let (router, _) = memory_router();
    let mut kr = Keyring::default();
    let (_id, private) = kr.generate_key("ci", "eng").unwrap();
    let sk = signing_key_from_hex(&private).unwrap();
    let bundle = Bundle::new(BTreeMap::from([
        (
            "manifest.json".to_string(),
            br#"{"name":"x","version":"1.0.0","kind":"sql","target":"other.table","entrypoint":"q.sql"}"#
                .to_vec(),
        ),
        ("q.sql".to_string(), b"SELECT 1".to_vec()),
    ]))
    .unwrap();
    let props = sign_bundle(&bundle, &sk).unwrap();
    let blob = Blob::new_table_code(10, 1, bundle.pack().unwrap(), props);
    let (bytes, footer) = puffin::write(std::slice::from_ref(&blob), "iceage 0.1").unwrap();
    let path = "s3://warehouse/ns/t/metadata/10.stats";
    router.put_bytes(path, bytes.clone()).await.unwrap();

    let mut meta: TableMetadata = serde_json::from_value(table(json!([]), json!({}))).unwrap();
    meta.statistics = vec![build_statistics_file_metadata(
        10,
        path,
        bytes.len(),
        footer,
        &[blob],
    )];
    let dag = reconstruct_table_dag(&router, "ns.t", &meta, &kr)
        .await
        .unwrap();
    assert_eq!(
        dag.nodes[0].code_status,
        CodeStatus::TargetMismatch,
        "a bundle that writes other.table is shown as the verified code of ns.t"
    );
    assert!(dag.nodes[0].entrypoint_preview.is_none());
}

/// A bundle signed by a registered key that does target the table is still `SignedVerified`.
#[tokio::test]
async fn fixes_dag_signed_bundle_for_this_table_still_verified() {
    let (router, _) = memory_router();
    let mut kr = Keyring::default();
    let (_id, private) = kr.generate_key("ci", "eng").unwrap();
    let sk = signing_key_from_hex(&private).unwrap();
    let bundle = Bundle::new(BTreeMap::from([
        (
            "manifest.json".to_string(),
            br#"{"name":"x","version":"1.0.0","kind":"sql","target":"ns.t","entrypoint":"q.sql"}"#
                .to_vec(),
        ),
        ("q.sql".to_string(), b"SELECT 1".to_vec()),
    ]))
    .unwrap();
    let props = sign_bundle(&bundle, &sk).unwrap();
    let blob = Blob::new_table_code(10, 1, bundle.pack().unwrap(), props);
    let (bytes, footer) = puffin::write(std::slice::from_ref(&blob), "iceage 0.1").unwrap();
    let path = "s3://warehouse/ns/t/metadata/10.stats";
    router.put_bytes(path, bytes.clone()).await.unwrap();

    let mut meta: TableMetadata = serde_json::from_value(table(json!([]), json!({}))).unwrap();
    meta.statistics = vec![build_statistics_file_metadata(
        10,
        path,
        bytes.len(),
        footer,
        &[blob],
    )];
    let dag = reconstruct_table_dag(&router, "ns.t", &meta, &kr)
        .await
        .unwrap();
    assert_eq!(dag.nodes[0].code_status, CodeStatus::SignedVerified);
    assert!(dag.nodes[0].entrypoint_preview.is_some());
}

/// `sync_current_schema_to_main` (run after a Spark Connect rollback) sets the current schema with
/// no requirement, so a schema change committed between its load and its commit (a column added
/// by Spark, say) is silently reverted.
#[tokio::test]
async fn bug_sync_current_schema_to_main_asserts_nothing() {
    let (rest, mock) = mock_catalog(table(
        json!([{"id": 1, "name": "id", "required": false, "type": "long"}]),
        json!({
            "current-schema-id": 1,
            "schemas": [
                {"type": "struct", "schema-id": 0,
                 "fields": [{"id": 1, "name": "id", "required": false, "type": "long"}]},
                {"type": "struct", "schema-id": 1,
                 "fields": [{"id": 1, "name": "id", "required": false, "type": "long"},
                            {"id": 2, "name": "extra", "required": false, "type": "string"}]}
            ]
        }),
    ))
    .await;
    rest.sync_current_schema_to_main("ns.t").await.unwrap();
    let commit = posts(&mock).pop().expect("a commit was sent");
    assert_eq!(commit["updates"][0]["action"], "set-current-schema");
    let asserts_current = commit["requirements"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["type"] == "assert-current-schema-id" && r["current-schema-id"] == 1);
    assert!(asserts_current, "no assert-current-schema-id: {commit}");
}

// ---------------------------------------------------------------------------------------------
// Passing tests for behaviour that had none
// ---------------------------------------------------------------------------------------------

/// A native write to `main` asserts the ref and the table uuid, records the parent, the next
/// sequence number and the schema id, and writes summary totals that match the data.
#[tokio::test]
async fn native_write_commit_asserts_ref_and_records_lineage_and_totals() {
    let (rest, mock) = mock_catalog(table(
        json!([{"id": 1, "name": "id", "required": false, "type": "long"}]),
        json!({}),
    ))
    .await;
    let (router, _) = memory_router();
    let input = batch(vec![("id", Arc::new(Int64Array::from(vec![1, 2, 3])))]);
    let snap_id = write_arrow_snapshot(&rest, &router, "ns.t", None, &[input], BTreeMap::new())
        .await
        .unwrap();
    let commits = posts(&mock);
    assert_eq!(commits.len(), 1, "names and types match: no schema commit");
    let c = &commits[0];
    let reqs = c["requirements"].as_array().unwrap();
    assert!(reqs.iter().any(|r| r["type"] == "assert-ref-snapshot-id"
        && r["ref"] == "main"
        && r["snapshot-id"] == 10));
    assert!(reqs.iter().any(|r| r["type"] == "assert-table-uuid"));
    let snap = &c["updates"][0]["snapshot"];
    assert_eq!(snap["snapshot-id"], snap_id);
    assert_eq!(snap["parent-snapshot-id"], 10);
    assert_eq!(snap["sequence-number"], 2);
    assert_eq!(snap["schema-id"], 0);
    let s = &snap["summary"];
    assert_eq!(s["operation"], "overwrite");
    assert_eq!(s["total-records"], "3");
    assert_eq!(s["added-records"], "3");
    assert_eq!(s["total-data-files"], "1");
    assert_eq!(s["total-delete-files"], "0");
    assert_eq!(c["updates"][1]["action"], "set-snapshot-ref");
    assert_eq!(c["updates"][1]["snapshot-id"], snap_id);

    // The manifest list it points at is readable and carries the same sequence number.
    let ml = router
        .get_bytes(snap["manifest-list"].as_str().unwrap())
        .await
        .unwrap();
    let entries = parse_manifest_list(&ml).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].sequence_number, 2);
    assert_eq!(entries[0].content, 0);

    // The data file carries the Iceberg field id, so field-id readers map it.
    let written = written_data(&router).await;
    let f = written[0].schema().field(0).clone();
    assert_eq!(
        f.metadata().get("PARQUET:field_id").map(String::as_str),
        Some("1")
    );
}

/// A write to a branch that does not exist yet asserts the ref is absent (`null`), so it cannot
/// overwrite a branch created meanwhile, and leaves the current schema alone.
#[tokio::test]
async fn native_write_to_a_new_branch_asserts_the_ref_is_absent() {
    let (rest, mock) = mock_catalog(table(
        json!([{"id": 1, "name": "id", "required": false, "type": "int"}]),
        json!({}),
    ))
    .await;
    let (router, _) = memory_router();
    let input = batch(vec![("id", Arc::new(Int32Array::from(vec![7])))]);
    write_arrow_snapshot(
        &rest,
        &router,
        "ns.t",
        Some("pr_1"),
        &[input],
        BTreeMap::new(),
    )
    .await
    .unwrap();
    let commits = posts(&mock);
    let c = commits.last().unwrap();
    assert!(c["requirements"].as_array().unwrap().iter().any(|r| {
        r["type"] == "assert-ref-snapshot-id" && r["ref"] == "pr_1" && r["snapshot-id"].is_null()
    }));
    assert!(commits
        .iter()
        .flat_map(|c| c["updates"].as_array().unwrap().iter())
        .all(|u| u["action"] != "set-current-schema"));
}

fn col(id: i64, name: &str, ty: &str) -> Value {
    json!({"id": id, "name": name, "required": false, "type": ty})
}

fn schema_json(id: i64, fields: Vec<Value>) -> Value {
    json!({"type": "struct", "schema-id": id, "fields": fields})
}

fn a_and_c_batch() -> RecordBatch {
    batch(vec![
        ("a", Arc::new(Int64Array::from(vec![1]))),
        ("c", Arc::new(StringArray::from(vec!["x"]))),
    ])
}

/// Schema 0 had `a` and `c` (id 2); schema 1, the current one, dropped `c`. Writing `c` again adds
/// a new column with a new id (spec, "Schema Evolution": ids are never reused), so files written
/// before the drop do not show their old `c` values again.
#[tokio::test]
async fn fixes_readded_column_gets_a_new_field_id() {
    let (rest, mock) = mock_catalog(table(
        json!([col(1, "a", "long")]),
        json!({
            "last-column-id": 2,
            "current-schema-id": 1,
            "schemas": [
                schema_json(0, vec![col(1, "a", "long"), col(2, "c", "string")]),
                schema_json(1, vec![col(1, "a", "long")]),
            ],
        }),
    ))
    .await;
    // The mock replies with the table as it was, so only the request is checked.
    let _ = rest
        .align_arrow_to_schema("ns.t", &[a_and_c_batch()], true)
        .await;
    let commit = posts(&mock).pop().expect("a schema commit was sent");
    let add = commit["updates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["action"] == "add-schema")
        .expect("add-schema");
    let fields = add["schema"]["fields"].as_array().unwrap();
    assert_eq!(fields[0]["id"], 1, "`a` keeps its id");
    let c_id = fields[1]["id"].as_i64().unwrap();
    assert!(c_id > 2, "`c` got id {c_id}, the id of the dropped column");
    assert_eq!(add["last-column-id"], c_id);
    assert_eq!(add["schema"]["schema-id"], 2);
    assert!(commit["requirements"].as_array().unwrap().iter().any(|r| {
        r["type"] == "assert-last-assigned-field-id" && r["last-assigned-field-id"] == 2
    }));
}

/// A schema added for a non-main branch (id above the current one) is reused when the same output
/// is written again: no third schema, same field ids.
#[tokio::test]
async fn fixes_branch_schema_is_reused_on_a_second_write() {
    let (rest, mock) = mock_catalog(table(
        json!([col(1, "a", "long")]),
        json!({
            "last-column-id": 3,
            "current-schema-id": 1,
            "schemas": [
                schema_json(0, vec![col(1, "a", "long"), col(2, "c", "string")]),
                schema_json(1, vec![col(1, "a", "long")]),
                schema_json(2, vec![col(1, "a", "long"), col(3, "c", "string")]),
            ],
        }),
    ))
    .await;
    let w = rest
        .align_arrow_to_schema("ns.t", &[a_and_c_batch()], false)
        .await
        .unwrap();
    assert_eq!(w.schema_id, 2);
    assert!(posts(&mock).is_empty(), "no schema was added");
}

/// An output with the current schema's columns keeps the current schema.
#[tokio::test]
async fn fixes_unchanged_output_keeps_the_current_schema() {
    let (rest, mock) = mock_catalog(table(
        json!([col(1, "a", "long")]),
        json!({
            "last-column-id": 2,
            "current-schema-id": 1,
            "schemas": [
                schema_json(0, vec![col(1, "a", "long"), col(2, "c", "string")]),
                schema_json(1, vec![col(1, "a", "long")]),
            ],
        }),
    ))
    .await;
    let input = batch(vec![("a", Arc::new(Int64Array::from(vec![1])))]);
    let w = rest
        .align_arrow_to_schema("ns.t", &[input], true)
        .await
        .unwrap();
    assert_eq!(w.schema_id, 1);
    assert!(posts(&mock).is_empty(), "no schema was added");
}

/// Manifest list round trip at the extremes of the i64 fields.
#[test]
fn manifest_list_round_trips_extreme_values() {
    let bytes = encode_manifest_list_avro(
        i64::MAX,
        i64::MAX,
        Some(1),
        &[ManifestListWrite {
            manifest_path: "s3://w/ns/t/metadata/m.avro",
            manifest_length: i64::MAX,
            content: 1,
            partition_spec_id: i32::MAX,
            added_files_count: i32::MAX,
            added_rows_count: i64::MAX,
        }],
    )
    .unwrap();
    let e = parse_manifest_list(&bytes).unwrap();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].sequence_number, i64::MAX);
    assert_eq!(e[0].partition_spec_id, i32::MAX);
    assert_eq!(e[0].content, 1);
}

/// Hostile bytes never panic the manifest parsers.
#[test]
fn manifest_parsers_reject_garbage_without_panicking() {
    for bytes in [
        &b""[..],
        b"Obj\x01",
        b"Obj\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
        &[0xff; 64][..],
    ] {
        assert!(parse_manifest_list(bytes).is_err());
        assert!(iceage_storage::iceberg::parse_manifest_entries(bytes, 0).is_err());
    }
}

/// The code blob is kept out of the table's `blob-metadata` (PyIceberg 0.12) but stays in the
/// Puffin footer, and a stats file that holds only the code blob round-trips.
#[test]
fn code_blob_stays_in_the_footer_but_not_in_blob_metadata() {
    let blob = Blob {
        codec: None,
        ..Blob::new_table_code(10, 1, b"bundle".to_vec(), BTreeMap::new())
    };
    let (bytes, footer) = puffin::write(std::slice::from_ref(&blob), "iceage 0.1").unwrap();
    let meta =
        build_statistics_file_metadata(10, "p", bytes.len(), footer, std::slice::from_ref(&blob));
    assert!(meta.blob_metadata.is_empty());
    let back = puffin::read(&bytes).unwrap();
    assert_eq!(back, vec![blob]);
    assert_eq!(back[0].blob_type, RUSTLAKE_TABLE_CODE_V1);
    // The footer size recorded matches the file layout (magic + JSON + 12 trailing bytes).
    assert_eq!(
        &bytes[bytes.len() - footer..bytes.len() - footer + 4],
        puffin::MAGIC
    );
}

fn test_route(
    id: &str,
    prefix: &str,
    provider: iceage_storage::routes::StorageProvider,
    config: Value,
) -> iceage_storage::routes::StorageRouteConfig {
    iceage_storage::routes::StorageRouteConfig {
        id: id.into(),
        name: id.into(),
        scheme: prefix.split("://").next().unwrap().into(),
        prefix: prefix.into(),
        provider,
        config_json: config,
        credentials_json: json!({}),
        created_at: "2026-12-21T00:00:00Z".into(),
    }
}

#[test]
fn fixes_route_prefix_respects_path_boundary() {
    use iceage_storage::routes::StorageProvider::Minio;
    let router = StorageRouter::new(vec![
        test_route("a", "s3://bucket", Minio, json!({})),
        test_route("deep", "s3://bucket/deep", Minio, json!({})),
        test_route("slash", "s3://trail/", Minio, json!({})),
    ]);
    let id = |uri: &str| router.match_route(uri).map(|r| r.id.clone());
    assert_eq!(id("s3://bucket"), Some("a".into()));
    assert_eq!(id("s3://bucket/key"), Some("a".into()));
    assert_eq!(id("s3://bucket-other/key"), None);
    assert_eq!(id("s3://bucketx"), None);
    // Longest prefix still wins, and also only on a boundary.
    assert_eq!(id("s3://bucket/deep/x"), Some("deep".into()));
    assert_eq!(id("s3://bucket/deeper/x"), Some("a".into()));
    assert_eq!(id("s3://trail/x"), Some("slash".into()));
    assert_eq!(id("s3://trailing/x"), None);
    assert!(router.resolve("s3://bucket-other/key").is_err());
}

#[tokio::test]
async fn fixes_file_route_confines_to_root() {
    use iceage_storage::routes::StorageProvider::Local;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("wh");
    std::fs::create_dir_all(&root).unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let prefix = url::Url::from_file_path(&root).unwrap().to_string();
    let prefix = prefix.trim_end_matches('/').to_string();
    let router = StorageRouter::new(vec![test_route(
        "local",
        &prefix,
        Local,
        json!({"root_path": root.to_str().unwrap()}),
    )]);

    // Inside the root works.
    router
        .put_bytes(&format!("{prefix}/ns/t/a.txt"), b"ok".to_vec())
        .await
        .unwrap();
    assert!(root.join("ns/t/a.txt").exists());
    assert_eq!(
        router
            .get_bytes(&format!("{prefix}/ns/t/a.txt"))
            .await
            .unwrap()
            .as_ref(),
        b"ok"
    );

    // `..` is refused, for writes and reads.
    let escape = format!("{prefix}/../outside/pwned.txt");
    assert!(router.put_bytes(&escape, b"x".to_vec()).await.is_err());
    assert!(!outside.join("pwned.txt").exists());
    assert!(router.get_bytes(&escape).await.is_err());
    let mid = format!("{prefix}/ns/../../outside/pwned.txt");
    assert!(router.put_bytes(&mid, b"x".to_vec()).await.is_err());
    assert!(!outside.join("pwned.txt").exists());

    // A file:// URI outside the route prefix has no route.
    let other = url::Url::from_file_path(outside.join("f.txt"))
        .unwrap()
        .to_string();
    let err = router.put_bytes(&other, b"x".to_vec()).await.unwrap_err();
    assert!(
        err.to_string().contains("no storage route matches"),
        "{err}"
    );
    assert!(!outside.join("f.txt").exists());

    // A sibling directory sharing the prefix text is not covered.
    let sibling = format!("{prefix}-sibling/f.txt");
    assert!(router.put_bytes(&sibling, b"x".to_vec()).await.is_err());

    // A symlinked directory pointing out of the root is not followed.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        let via = format!("{prefix}/link/pwned.txt");
        assert!(router.put_bytes(&via, b"x".to_vec()).await.is_err());
        assert!(!outside.join("pwned.txt").exists());
    }
}

#[tokio::test]
async fn fixes_memory_scheme_still_works_without_route() {
    // memory:// is served from an in-process InMemory store and cannot reach the filesystem.
    let mem = Arc::new(InMemory::new());
    let router = StorageRouter::default().with_memory_store("memory://playground", mem);
    router
        .put_bytes("memory://playground/ns/t/a.bin", b"m".to_vec())
        .await
        .unwrap();
    assert_eq!(
        router
            .get_bytes("memory://playground/ns/t/a.bin")
            .await
            .unwrap()
            .as_ref(),
        b"m"
    );
    assert!(router
        .exists("memory://playground/ns/t/a.bin")
        .await
        .unwrap());
    // No route and no registered store: an error, never a filesystem write.
    assert!(router
        .put_bytes("memory://other/x", b"m".to_vec())
        .await
        .is_err());
}
