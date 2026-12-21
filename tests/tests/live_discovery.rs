use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use arrow::array::{Float64Array, Int64Array, StringArray};
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::RecordBatch;

use iceage_core::bundle::Bundle;
use iceage_core::keyring::{sign_bundle, signing_key_from_hex, verify_bundle, KeyStatus, Keyring};
use iceage_storage::dag::{reconstruct_table_dag, CodeStatus};
use iceage_storage::iceberg::{
    attach_code, find_code, read_blobs_for_snapshot, scan_table, write_arrow_snapshot, SUMMARY_RUN,
    SUMMARY_SHA, SUMMARY_VERSION,
};
use iceage_storage::lineage::{LineageGraph, LineageTableInput};

use iceage_integration_tests::{
    cleanup_ephemeral_namespace, create_ephemeral_namespace, live_router, site_a_client,
    site_b_client,
};

const EXPECTED_SITE_A_NAMESPACES: &[&str] = &[
    "story", "mart", "iot", "sales", "polyglot", "checked", "shop", "ops", "live", "raw", "lake",
    "studio",
];

#[tokio::test]
async fn live_discovers_all_demo_namespaces_and_tables_on_both_sites() {
    let site_a = site_a_client();
    let site_b = site_b_client();

    let ns_a: BTreeSet<String> = site_a
        .list_namespaces()
        .await
        .expect("site-a /v1/namespaces")
        .into_iter()
        .map(|parts| parts.join("."))
        .collect();

    for expected in EXPECTED_SITE_A_NAMESPACES {
        assert!(
            ns_a.contains(*expected),
            "site-a missing expected namespace {expected:?}; discovered={ns_a:?}"
        );
    }

    let story_tables: BTreeSet<String> = site_a
        .list_tables("story")
        .await
        .expect("site-a story tables")
        .into_iter()
        .map(|t| t.fqn())
        .collect();
    assert!(story_tables.contains("story.anomalies"));
    assert!(story_tables.contains("story.readings"));

    let mart_tables: BTreeSet<String> = site_a
        .list_tables("mart")
        .await
        .expect("site-a mart tables")
        .into_iter()
        .map(|t| t.fqn())
        .collect();
    assert!(mart_tables.contains("mart.clean_orders"));
    assert!(mart_tables.contains("mart.daily_revenue"));
    assert!(mart_tables.contains("mart.order_sizes"));

    let ns_b: BTreeSet<String> = site_b
        .list_namespaces()
        .await
        .expect("site-b /v1/namespaces")
        .into_iter()
        .map(|parts| parts.join("."))
        .collect();
    assert!(
        ns_b.contains("iot"),
        "site-b missing 'iot' namespace; discovered={ns_b:?}"
    );

    let site_b_iot: BTreeSet<String> = site_b
        .list_tables("iot")
        .await
        .expect("site-b iot tables")
        .into_iter()
        .map(|t| t.fqn())
        .collect();
    assert!(site_b_iot.contains("iot.anomalies"));
    assert!(site_b_iot.contains("iot.ops_dashboard"));
    assert!(site_b_iot.contains("iot.sensor_readings"));

    // Scan site-b iot.anomalies directly via object_store (non-Sail catalog read path)
    let router = live_router();
    let loaded_b = site_b
        .load_table_fqn("iot.anomalies")
        .await
        .expect("load site-b iot.anomalies");
    let batches_b = scan_table(&router, &loaded_b.metadata, Some("main"), Some(5))
        .await
        .expect("scan site-b iot.anomalies");
    let rows_b: usize = batches_b.iter().map(|b| b.num_rows()).sum();
    assert!(rows_b > 0, "expected rows from site-b iot.anomalies");
}

#[tokio::test]
async fn live_story_anomalies_dag_puffin_and_one_click_key_trust() {
    let site_a = site_a_client();
    let router = live_router();

    let loaded = site_a
        .load_table_fqn("story.anomalies")
        .await
        .expect("load story.anomalies");
    assert!(
        loaded.metadata.refs.contains_key("main"),
        "story.anomalies must have 'main' ref"
    );
    assert!(
        loaded.metadata.refs.contains_key("bad_18b1f6"),
        "story.anomalies must preserve historical 'bad_18b1f6' branch"
    );
    assert!(
        loaded.metadata.snapshots.len() >= 10,
        "expected >=10 snapshots on story.anomalies, got {}",
        loaded.metadata.snapshots.len()
    );

    // Reconstruct DAG with an empty keyring: unknown signers must be non-fatal UNREGISTERED_SIGNER.
    let empty_kr = Keyring::default();
    let dag_untrusted = reconstruct_table_dag(&router, "story.anomalies", &loaded.metadata, &empty_kr)
        .await
        .expect("reconstruct story.anomalies DAG");
    assert_eq!(dag_untrusted.nodes.len(), loaded.metadata.snapshots.len());
    assert!(dag_untrusted.branches.contains_key("bad_18b1f6"));

    let puffin_nodes: Vec<_> = dag_untrusted
        .nodes
        .iter()
        .filter(|n| n.has_puffin_stats && n.manifest.is_some())
        .collect();
    assert!(
        !puffin_nodes.is_empty(),
        "expected Puffin manifests extracted on story.anomalies"
    );

    let unregistered_signers: BTreeSet<String> = puffin_nodes
        .iter()
        .filter(|n| n.code_status == CodeStatus::UnregisteredSigner)
        .filter_map(|n| n.signer.clone())
        .collect();
    assert!(
        !unregistered_signers.is_empty(),
        "expected ephemeral demo signers classified as UNREGISTERED_SIGNER"
    );

    // Verify 1-click key trust promotion: trust the signer of the current main snapshot.
    let main_node = dag_untrusted
        .nodes
        .iter()
        .find(|n| Some(n.snapshot_id) == dag_untrusted.main_snapshot_id)
        .expect("main node in DAG");
    let main_signer = main_node
        .signer
        .as_deref()
        .expect("main snapshot on story.anomalies should have a signer");
    assert!(
        main_node.entrypoint_preview.is_some(),
        "expected entrypoint preview from Puffin bundle"
    );

    let mut hist_kr = Keyring::default();
    hist_kr
        .import_public_key(
            main_signer,
            "trusted-demo-historical",
            "demo",
            KeyStatus::HistoricalVerifyOnly,
        )
        .expect("import as HISTORICAL_VERIFY_ONLY");
    let dag_hist = reconstruct_table_dag(&router, "story.anomalies", &loaded.metadata, &hist_kr)
        .await
        .expect("reconstruct with historical key");
    let main_hist = dag_hist
        .nodes
        .iter()
        .find(|n| Some(n.snapshot_id) == dag_hist.main_snapshot_id)
        .unwrap();
    assert_eq!(main_hist.code_status, CodeStatus::HistoricalVerified);

    let mut active_kr = Keyring::default();
    active_kr
        .import_public_key(main_signer, "trusted-demo-active", "demo", KeyStatus::Active)
        .expect("import as ACTIVE");
    let dag_active = reconstruct_table_dag(&router, "story.anomalies", &loaded.metadata, &active_kr)
        .await
        .expect("reconstruct with active key");
    let main_active = dag_active
        .nodes
        .iter()
        .find(|n| Some(n.snapshot_id) == dag_active.main_snapshot_id)
        .unwrap();
    assert_eq!(main_active.code_status, CodeStatus::SignedVerified);

    // Direct Parquet scan via object_store (non-Sail read path) on story.readings (PyArrow-written)
    let loaded_readings = site_a
        .load_table_fqn("story.readings")
        .await
        .expect("load story.readings");
    let reading_batches = scan_table(&router, &loaded_readings.metadata, Some("main"), Some(5))
        .await
        .expect("scan story.readings");
    assert!(
        reading_batches.iter().map(|b| b.num_rows()).sum::<usize>() > 0,
        "expected rows from story.readings scan"
    );

    // Also scan story.anomalies (Sail 0.8.0-written) via scan_table:
    let batches = scan_table(&router, &loaded.metadata, Some("main"), Some(5))
        .await
        .expect("scan story.anomalies");
    let total_rows: usize = batches.iter().map(|b| b.num_rows()).sum();
    assert!(total_rows > 0, "expected rows from story.anomalies scan");
}

#[tokio::test]
async fn live_mart_lineage_and_cross_bucket_blast_radius() {
    let site_a = site_a_client();
    let site_b = site_b_client();
    let router = live_router();
    let kr = Keyring::default();

    let mut inputs: Vec<LineageTableInput> = Vec::new();
    for fqn in [
        "raw.orders",
        "mart.clean_orders",
        "mart.daily_revenue",
        "mart.order_sizes",
    ] {
        let loaded = site_a.load_table_fqn(fqn).await.expect(fqn);
        let dag = reconstruct_table_dag(&router, fqn, &loaded.metadata, &kr)
            .await
            .expect("reconstruct DAG");
        let main_manifest = dag
            .nodes
            .iter()
            .find(|n| Some(n.snapshot_id) == dag.main_snapshot_id)
            .and_then(|n| n.manifest.clone());

        if fqn == "mart.daily_revenue" {
            let main_node = dag
                .nodes
                .iter()
                .find(|n| Some(n.snapshot_id) == dag.main_snapshot_id)
                .expect("mart.daily_revenue main node");
            assert!(
                main_node.summary.contains_key(SUMMARY_RUN),
                "mart.daily_revenue main snapshot should record table-code.run"
            );
            let m = main_manifest
                .as_ref()
                .expect("mart.daily_revenue must have Puffin manifest");
            assert!(
                !m.outputs.is_empty(),
                "mart.daily_revenue shares multi-table shop_mart outputs"
            );
        }

        let held = loaded.metadata.is_held();
        inputs.push(LineageTableInput {
            catalog_id: "site-a".into(),
            fqn: fqn.into(),
            location: loaded.metadata.location,
            held,
            is_view: false,
            manifest: main_manifest,
        });
    }

    // Include site-b iot tables in the same LineageGraph to verify cross-bucket node modeling.
    for fqn in ["iot.sensor_readings", "iot.anomalies", "iot.ops_dashboard"] {
        let loaded = site_b.load_table_fqn(fqn).await.expect(fqn);
        let dag = reconstruct_table_dag(&router, fqn, &loaded.metadata, &kr)
            .await
            .expect("reconstruct site-b DAG");
        let main_manifest = dag
            .nodes
            .iter()
            .find(|n| Some(n.snapshot_id) == dag.main_snapshot_id)
            .and_then(|n| n.manifest.clone());
        let held = loaded.metadata.is_held();
        inputs.push(LineageTableInput {
            catalog_id: "site-b".into(),
            fqn: format!("site-b:{fqn}"),
            location: loaded.metadata.location,
            held,
            is_view: false,
            manifest: main_manifest,
        });
    }

    let graph = LineageGraph::build(&inputs, &[], &[]);
    assert!(graph.nodes.iter().any(|n| n.bucket.as_deref() == Some("warehouse")));
    assert!(graph.nodes.iter().any(|n| n.bucket.as_deref() == Some("othersite")));

    let br = graph.blast_radius("raw.orders");
    assert!(
        br.direct_dependents
            .iter()
            .any(|d| d == "mart.clean_orders" || d == "mart.daily_revenue" || d == "mart.order_sizes"),
        "expected mart.* dependents from raw.orders, got {:?}",
        br.direct_dependents
    );
    assert!(
        br.affected_schemas.contains(&"mart".to_string()),
        "expected 'mart' in affected_schemas, got {:?}",
        br.affected_schemas
    );
}

#[tokio::test]
async fn live_isolated_ephemeral_namespace_write_branch_ff_drop_and_cleanup_on_both_sites() {
    for (site_name, client, _bucket) in [
        ("site-a", site_a_client(), "s3://warehouse/"),
        ("site-b", site_b_client(), "s3://othersite/"),
    ] {
        let router = live_router();
        let ns = create_ephemeral_namespace(&client)
            .await
            .unwrap_or_else(|e| panic!("{site_name} create_ephemeral_namespace failed: {e}"));

        // Run inner test and always clean up ephemeral namespace regardless of outcome.
        let outcome: Result<(), String> = async {
            let fqn = format!("{ns}.events");

            // 1. Write initial v1 snapshot on main via Parquet + Avro manifest + REST CommitTable
            let schema_v1 = Arc::new(Schema::new(vec![
                Field::new("id", DataType::Int64, false),
                Field::new("label", DataType::Utf8, true),
                Field::new("score", DataType::Float64, true),
            ]));
            let batch_v1 = RecordBatch::try_new(
                schema_v1.clone(),
                vec![
                    Arc::new(Int64Array::from(vec![1, 2])),
                    Arc::new(StringArray::from(vec!["alpha", "beta"])),
                    Arc::new(Float64Array::from(vec![1.0, 2.0])),
                ],
            )
            .map_err(|e| format!("{site_name} batch_v1: {e}"))?;

            let mut props_v1 = BTreeMap::new();
            props_v1.insert(SUMMARY_VERSION.into(), "1.0.0".into());
            let snap_v1 = write_arrow_snapshot(&client, &router, &fqn, None, &[batch_v1], props_v1)
                .await
                .map_err(|e| format!("{site_name} write v1: {e}"))?;

            // Scan main rows back
            let loaded_v1 = client
                .load_table_fqn(&fqn)
                .await
                .map_err(|e| format!("{site_name} load v1: {e}"))?;
            let scanned_v1 = scan_table(&router, &loaded_v1.metadata, Some("main"), None)
                .await
                .map_err(|e| format!("{site_name} scan v1: {e}"))?;
            let rows_v1: usize = scanned_v1.iter().map(|b| b.num_rows()).sum();
            if rows_v1 != 2 {
                return Err(format!("{site_name} expected 2 rows on main, got {rows_v1}"));
            }

            // 2. Create ephemeral branch `pr_test`, write signed bundle + additive column schema
            client
                .create_branch(&fqn, "pr_test", Some(snap_v1))
                .await
                .map_err(|e| format!("{site_name} create_branch: {e}"))?;

            let mut files = BTreeMap::new();
            files.insert(
                "manifest.json".to_string(),
                serde_json::to_vec(&serde_json::json!({
                    "name": "events",
                    "version": "2.0.0",
                    "kind": "exec",
                    "runtime": "python",
                    "target": fqn,
                    "entrypoint": "transform.py",
                    "inputs": {}
                }))
                .unwrap(),
            );
            files.insert(
                "transform.py".to_string(),
                b"print('ok')\n".to_vec(),
            );
            let bundle = Bundle::new(files).map_err(|e| format!("{site_name} bundle: {e}"))?;
            let mut kr = Keyring::default();
            let (_k, priv_hex) = kr.generate_key("e2e-test-key", "qa").unwrap();
            let sk = signing_key_from_hex(&priv_hex).unwrap();
            let signed_props = sign_bundle(&bundle, &sk).unwrap();
            let packed = bundle.pack().unwrap();

            let mut snap_props_v2 = BTreeMap::new();
            snap_props_v2.insert(SUMMARY_SHA.into(), signed_props["sha256"].clone());
            snap_props_v2.insert(SUMMARY_VERSION.into(), "2.0.0".into());

            let schema_v2 = Arc::new(Schema::new(vec![
                Field::new("id", DataType::Int64, false),
                Field::new("label", DataType::Utf8, true),
                Field::new("score", DataType::Float64, true),
                Field::new("note", DataType::Utf8, true),
            ]));
            let batch_v2 = RecordBatch::try_new(
                schema_v2,
                vec![
                    Arc::new(Int64Array::from(vec![1, 2, 3])),
                    Arc::new(StringArray::from(vec!["alpha", "beta", "gamma"])),
                    Arc::new(Float64Array::from(vec![1.0, 2.0, 3.5])),
                    Arc::new(StringArray::from(vec![Some("ok"), Some("ok"), Some("new")])),
                ],
            )
            .map_err(|e| format!("{site_name} batch_v2: {e}"))?;

            let snap_v2 = write_arrow_snapshot(
                &client,
                &router,
                &fqn,
                Some("pr_test"),
                &[batch_v2],
                snap_props_v2,
            )
            .await
            .map_err(|e| format!("{site_name} write v2 on branch: {e}"))?;

            let stats_meta = attach_code(
                &client,
                &router,
                &fqn,
                snap_v2,
                packed,
                signed_props,
            )
            .await
            .map_err(|e| format!("{site_name} attach_code: {e}"))?;

            // PyIceberg 0.12 invariant: `blob-metadata` must omit `rustlake-table-code-v1`.
            if !stats_meta.blob_metadata.is_empty() {
                return Err(format!(
                    "{site_name} expected empty blob-metadata in StatisticsFile, got {:?}",
                    stats_meta.blob_metadata
                ));
            }

            // 3. Fast-forward `main` to `pr_test` with compare-and-swap on `snap_v1`, then drop branch
            client
                .fast_forward_branch(&fqn, "pr_test", Some(snap_v1))
                .await
                .map_err(|e| format!("{site_name} fast_forward_branch: {e}"))?;
            client
                .drop_branch(&fqn, "pr_test")
                .await
                .map_err(|e| format!("{site_name} drop_branch: {e}"))?;

            let loaded_after = client
                .load_table_fqn(&fqn)
                .await
                .map_err(|e| format!("{site_name} load after ff: {e}"))?;
            if loaded_after.metadata.refs.contains_key("pr_test") {
                return Err(format!("{site_name} branch pr_test still exists after drop"));
            }

            let scanned_after = scan_table(&router, &loaded_after.metadata, Some("main"), None)
                .await
                .map_err(|e| format!("{site_name} scan after ff: {e}"))?;
            let rows_after: usize = scanned_after.iter().map(|b| b.num_rows()).sum();
            if rows_after != 3 {
                return Err(format!(
                    "{site_name} expected 3 rows on main after fast-forward, got {rows_after}"
                ));
            }

            // Verify Puffin blob on `main` passes cryptographic verification and DAG reconstruction
            let blobs = read_blobs_for_snapshot(&router, &loaded_after.metadata, snap_v2)
                .await
                .map_err(|e| format!("{site_name} read_blobs_for_snapshot: {e}"))?;
            if blobs.is_empty() {
                return Err(format!("{site_name} expected Puffin blob on snapshot {snap_v2}"));
            }
            let found = find_code(&router, &loaded_after.metadata, None)
                .await
                .map_err(|e| format!("{site_name} find_code: {e}"))?
                .map_err(|r| format!("{site_name} NoCodeReason: {}", r.message()))?;
            let verified = verify_bundle(&found.payload, &found.properties, &kr, Some(&fqn), true)
                .map_err(|e| format!("{site_name} verify_bundle: {e}"))?;
            if verified.bundle.manifest().unwrap().version != "2.0.0" {
                return Err(format!("{site_name} manifest version mismatch"));
            }

            Ok(())
        }
        .await;

        let cleanup_res = cleanup_ephemeral_namespace(&client, &ns).await;
        outcome.unwrap_or_else(|msg| panic!("{msg}"));
        cleanup_res.unwrap_or_else(|e| panic!("{site_name} cleanup failed: {e}"));

        // Verify ephemeral namespace is gone
        let remaining_ns: Vec<String> = client
            .list_namespaces()
            .await
            .unwrap()
            .into_iter()
            .map(|p| p.join("."))
            .collect();
        assert!(
            !remaining_ns.contains(&ns),
            "{site_name} ephemeral namespace {ns} leaked after cleanup"
        );
    }
}
