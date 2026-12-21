use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use arrow::array::{Int64Array, StringArray};
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::RecordBatch;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{Duration, Utc};
use parquet::arrow::ArrowWriter;
use tokio::net::TcpListener;

use iceage_cicd::alerts::AlertEngine;
use iceage_cicd::hooks::HookEngine;
use iceage_cicd::workflows::{WorkflowBundleContext, WorkflowEngine};
use iceage_core::bundle::Bundle;
use iceage_core::keyring::{sign_bundle, signing_key_from_hex, Keyring};
use iceage_core::plugin::{PluginActionRequest, PluginCapability, PluginExecutor, PluginKind};
use iceage_exec::polyglot::PolyglotConfig;
use iceage_ops::health::{evaluate_catalog_health, HealthEvalContext};
use iceage_ops::integrations::{
    run_integration, upsert_integration, IntegrationExecContext, UpsertIntegrationRequest,
};
use iceage_ops::plugins::PluginRegistry;
use iceage_storage::db::StateDb;
use iceage_storage::iceberg::{attach_code, scan_table, write_arrow_snapshot};

use iceage_integration_tests::{
    cleanup_ephemeral_namespace, create_ephemeral_namespace, live_router, site_b_client,
};

fn repo_plugins_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("plugins")
}

#[tokio::test]
async fn live_plugin_discovery_and_dbt_iceage_execution() {
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let plugins_dir = repo_plugins_dir();
    let sample_project = plugins_dir.join("dbt-iceage").join("sample_project");
    assert!(sample_project.is_dir(), "missing sample_project at {}", sample_project.display());

    let registry = PluginRegistry::new(db.clone()).with_search_dirs(vec![plugins_dir.clone()]);
    let discovered = registry.discover_plugins(&[]).expect("discover plugins");
    let dbt = discovered
        .iter()
        .find(|p| p.id == "dbt-iceage")
        .expect("dbt-iceage plugin must be discovered");
    assert_eq!(dbt.kind, PluginKind::CliJsonRpc);
    assert!(dbt.capabilities.contains(&PluginCapability::WorkflowAction));
    assert!(dbt.capabilities.contains(&PluginCapability::QualityCheck));
    assert!(dbt.capabilities.contains(&PluginCapability::TableTransform));

    // 1. Execute `compile_and_test`
    let compile_resp = registry
        .execute_action(PluginActionRequest {
            plugin_id: "dbt-iceage".into(),
            action: "compile_and_test".into(),
            inputs: serde_json::json!({
                "project_dir": sample_project.to_string_lossy(),
                "select": "stg_orders",
                "use_dbt_cli": false,
            }),
            context: BTreeMap::from([("catalog_id".into(), "site-a".into())]),
        })
        .await
        .expect("dbt compile_and_test");
    assert_eq!(compile_resp.status, "passed");
    assert!(!compile_resp.checks.is_empty());
    assert!(compile_resp.checks.iter().all(|c| c.ok));

    // 2. Execute `run_model_pr`
    let pr_resp = registry
        .execute_action(PluginActionRequest {
            plugin_id: "dbt-iceage".into(),
            action: "run_model_pr".into(),
            inputs: serde_json::json!({
                "project_dir": sample_project.to_string_lossy(),
                "select": "stg_orders",
                "target_table": "mart.stg_orders",
                "schedule": "0 * * * *",
                "use_dbt_cli": false,
            }),
            context: BTreeMap::from([("catalog_id".into(), "site-a".into())]),
        })
        .await
        .expect("dbt run_model_pr");
    assert_eq!(pr_resp.status, "passed");
    assert!(
        pr_resp.artifacts.get("manifest_patch").is_some() || pr_resp.artifacts.get("sql").is_some(),
        "expected compiled sql or manifest_patch in artifacts: {:?}",
        pr_resp.artifacts
    );

    // 3. Wire PluginRegistry as dyn PluginExecutor into WorkflowEngine
    let wf_engine = WorkflowEngine::new(db.clone());
    let yaml = format!(
        r#"name: dbt-ci-workflow
on:
  manual: {{}}
jobs:
  dbt:
    steps:
      - name: Run dbt compile_and_test
        uses: plugin/dbt-iceage/compile_and_test
        with:
          project_dir: {:?}
          select: stg_orders
          use_dbt_cli: false
"#,
        sample_project.to_string_lossy()
    );
    let wf = wf_engine
        .upsert_workflow_yaml(&yaml, None, true)
        .expect("upsert dbt workflow");

    let mut files = BTreeMap::new();
    files.insert(
        "manifest.json".into(),
        br#"{"name":"dummy","version":"1.0.0","kind":"sql","target":"mart.stg_orders","entrypoint":"q.sql","inputs":{}}"#.to_vec(),
    );
    files.insert("q.sql".into(), b"SELECT 1".to_vec());
    let bundle = Bundle::new(files).unwrap();
    let mut kr = Keyring::default();
    let (_k, priv_hex) = kr.generate_key("dbt-wf", "qa").unwrap();
    let sk = signing_key_from_hex(&priv_hex).unwrap();
    let signed = sign_bundle(&bundle, &sk).unwrap();
    let payload = bundle.pack().unwrap();

    let rest = site_b_client();
    let router = live_router();
    let exec_arc: Arc<dyn PluginExecutor> = Arc::new(registry);
    let mut wf_ctx = WorkflowBundleContext {
        catalog_id: "site-b",
        branch: "main".into(),
        pr_id: None,
        payload: &payload,
        signed_props: &signed,
        rest: &rest,
        router: &router,
        sail: None,
        keyring: &kr,
        plugins: Some(exec_arc),
        lineage: None,
        approvals: vec![],
        branch_created_at: Utc::now(),
        precomputed_build: None,
        base_snapshots: BTreeMap::new(),
        base_rows: BTreeMap::new(),
        polyglot: PolyglotConfig::from_env(true),
    };
    let (run_with_steps, _) = wf_engine
        .run_workflow_by_id(&wf.id, "manual", Some("qa"), &mut wf_ctx)
        .await
        .expect("run dbt workflow step");
    assert_eq!(run_with_steps.run.status, "PASSED");
    assert_eq!(run_with_steps.steps[0].status, "PASSED");
}

#[tokio::test]
async fn live_data_integration_object_store_and_http_with_downstream_mv_trigger() {
    let site_b = site_b_client();
    let router = live_router();
    let ns = create_ephemeral_namespace(&site_b)
        .await
        .expect("create ephemeral namespace on site-b");

    let pq_uri = format!("s3://othersite/{ns}_staging/orders.parquet");
    let csv_uri = format!("s3://othersite/{ns}_staging/orders.csv");
    let json_uri = format!("s3://othersite/{ns}_staging/orders.json");

    let outcome: Result<(), String> = async {
        let raw_fqn = format!("{ns}.raw_orders");
        let mv_fqn = format!("{ns}.orders_summary_mv");
        let csv_fqn = format!("{ns}.csv_orders");
        let json_fqn = format!("{ns}.json_orders");
        let http_fqn = format!("{ns}.http_orders");

        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());

        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ops-ci", "qa@iceage").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();

        // 1. Upload Parquet, CSV, and JSON staging files to MinIO (`s3://othersite/`)
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("region", DataType::Utf8, false),
            Field::new("amount", DataType::Int64, false),
        ]));
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1, 2, 3])),
                Arc::new(StringArray::from(vec!["us", "eu", "us"])),
                Arc::new(Int64Array::from(vec![100, 250, 50])),
            ],
        )
        .unwrap();
        let mut pq_buf = Vec::new();
        {
            let mut w = ArrowWriter::try_new(&mut pq_buf, schema.clone(), None).unwrap();
            w.write(&batch).unwrap();
            w.close().unwrap();
        }
        router
            .put_bytes(&pq_uri, pq_buf)
            .await
            .map_err(|e| format!("upload parquet: {e}"))?;
        router
            .put_bytes(&csv_uri, b"id,region,amount\n10,apac,300\n11,eu,120\n".to_vec())
            .await
            .map_err(|e| format!("upload csv: {e}"))?;
        router
            .put_bytes(
                &json_uri,
                br#"[{"id":20,"region":"latam","amount":450}]"#.to_vec(),
            )
            .await
            .map_err(|e| format!("upload json: {e}"))?;

        // 2. Seed raw_orders (empty/initial) and downstream MV `orders_summary_mv` with signed Puffin code
        let init_batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![0])),
                Arc::new(StringArray::from(vec!["seed"])),
                Arc::new(Int64Array::from(vec![0])),
            ],
        )
        .unwrap();
        write_arrow_snapshot(&site_b, &router, &raw_fqn, Some("main"), &[init_batch], BTreeMap::new())
            .await
            .map_err(|e| format!("seed raw_fqn: {e}"))?;

        let mut mv_files = BTreeMap::new();
        mv_files.insert(
            "manifest.json".to_string(),
            serde_json::to_vec(&serde_json::json!({
                "name": "orders_summary_mv",
                "version": "1.0.0",
                "kind": "exec",
                "runtime": "python",
                "protocol": "jsonl",
                "target": mv_fqn,
                "entrypoint": "agg.py",
                "inputs": { "raw": raw_fqn }
            }))
            .unwrap(),
        );
        mv_files.insert(
            "agg.py".to_string(),
            br#"import json, os, sys
totals = {}
with open(os.path.join(os.environ["IN_DIR"], "raw.jsonl")) as f:
    for line in f:
        if not line.strip():
            continue
        r = json.loads(line)
        reg = r["region"]
        totals[reg] = totals.get(reg, 0) + int(r["amount"])
for reg, amt in sorted(totals.items()):
    sys.stdout.write(json.dumps({"region": reg, "total_amount": amt}) + "\n")
"#
            .to_vec(),
        );
        let mv_bundle = Bundle::new(mv_files).unwrap();
        let mv_signed = sign_bundle(&mv_bundle, &sk).unwrap();
        let mv_seed_schema = Arc::new(Schema::new(vec![
            Field::new("region", DataType::Utf8, true),
            Field::new("total_amount", DataType::Int64, true),
        ]));
        let mv_seed = RecordBatch::try_new(
            mv_seed_schema,
            vec![
                Arc::new(StringArray::from(vec!["seed"])),
                Arc::new(Int64Array::from(vec![0])),
            ],
        )
        .unwrap();
        let mv_snap = write_arrow_snapshot(
            &site_b,
            &router,
            &mv_fqn,
            Some("main"),
            &[mv_seed],
            mv_signed.clone(),
        )
        .await
        .map_err(|e| format!("seed mv_fqn: {e}"))?;
        attach_code(&site_b, &router, &mv_fqn, mv_snap, mv_bundle.pack().unwrap(), mv_signed)
            .await
            .map_err(|e| format!("attach_code mv_fqn: {e}"))?;

        let ctx = IntegrationExecContext {
            db: db.clone(),
            catalog_id: "site-b",
            rest: &site_b,
            router: &router,
            sail: None,
            keyring: &kr,
            plugins: None,
            alerts: &alerts,
            hooks: &hooks,
            workflows: &workflows,
            polyglot: PolyglotConfig::from_env(true),
        };

        // 3. Configure and run Parquet object_store integration with trigger_downstream=true
        let integ_pq = upsert_integration(
            &db,
            UpsertIntegrationRequest {
                id: None,
                name: format!("pq-{ns}"),
                connector_type: "object_store".into(),
                config_json: serde_json::json!({
                    "uri_prefix": pq_uri,
                    "format": "parquet"
                }),
                credentials_json: serde_json::json!({}),
                target_catalog_id: "site-b".into(),
                target_table: raw_fqn.clone(),
                write_mode: "overwrite".into(),
                schedule: None,
                trigger_downstream: true,
                enabled: true,
            },
        )
        .map_err(|e| e.to_string())?;

        let run_pq = run_integration(&ctx, &integ_pq.id)
            .await
            .map_err(|e| format!("run_integration parquet: {e}"))?;
        assert_eq!(run_pq.status, "SUCCEEDED");
        assert_eq!(run_pq.rows_ingested, 3);
        let snap_id = run_pq.snapshot_id.expect("snapshot_id");
        let downstream: Vec<String> =
            serde_json::from_value(run_pq.downstream_triggered_json.clone()).unwrap();
        assert!(
            downstream.contains(&mv_fqn),
            "expected downstream MV {mv_fqn} triggered, got {downstream:?}"
        );

        // Verify Iceberg snapshot summary carries provenance properties
        let loaded_raw = site_b.load_table_fqn(&raw_fqn).await.unwrap();
        let raw_snap = loaded_raw.metadata.snapshot_by_id(snap_id).unwrap();
        assert_eq!(
            raw_snap
                .summary
                .additional_properties
                .get("iceage.integration_id")
                .map(String::as_str),
            Some(integ_pq.id.as_str())
        );
        assert_eq!(
            raw_snap
                .summary
                .additional_properties
                .get("iceage.run_id")
                .map(String::as_str),
            Some(run_pq.id.as_str())
        );

        // Verify downstream MV has updated aggregated rows (eu=250, us=150)
        let loaded_mv = site_b.load_table_fqn(&mv_fqn).await.unwrap();
        let mv_batches = scan_table(&router, &loaded_mv.metadata, Some("main"), None)
            .await
            .unwrap();
        let mv_rows: usize = mv_batches.iter().map(|b| b.num_rows()).sum();
        assert_eq!(mv_rows, 2, "expected 2 aggregated regions (eu, us) in downstream MV");

        // 4. Verify CSV and JSON object_store connectors
        let integ_csv = upsert_integration(
            &db,
            UpsertIntegrationRequest {
                id: None,
                name: format!("csv-{ns}"),
                connector_type: "object_store".into(),
                config_json: serde_json::json!({ "uri_prefix": csv_uri, "format": "csv" }),
                credentials_json: serde_json::json!({}),
                target_catalog_id: "site-b".into(),
                target_table: csv_fqn.clone(),
                write_mode: "overwrite".into(),
                schedule: None,
                trigger_downstream: false,
                enabled: true,
            },
        )
        .unwrap();
        let run_csv = run_integration(&ctx, &integ_csv.id)
            .await
            .map_err(|e| format!("run_integration csv: {e}"))?;
        assert_eq!(run_csv.rows_ingested, 2);

        let integ_json = upsert_integration(
            &db,
            UpsertIntegrationRequest {
                id: None,
                name: format!("json-{ns}"),
                connector_type: "object_store".into(),
                config_json: serde_json::json!({ "uri_prefix": json_uri, "format": "json" }),
                credentials_json: serde_json::json!({}),
                target_catalog_id: "site-b".into(),
                target_table: json_fqn.clone(),
                write_mode: "overwrite".into(),
                schedule: None,
                trigger_downstream: false,
                enabled: true,
            },
        )
        .unwrap();
        let run_json = run_integration(&ctx, &integ_json.id)
            .await
            .map_err(|e| format!("run_integration json: {e}"))?;
        assert_eq!(run_json.rows_ingested, 1);

        // 5. Verify HTTP API connector against in-process Axum JSON endpoint
        let app = Router::new().route(
            "/records",
            get(|| async {
                Json(serde_json::json!({
                    "records": [
                        { "id": 100, "region": "us", "amount": 55 },
                        { "id": 101, "region": "jp", "amount": 85 }
                    ]
                }))
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let integ_http = upsert_integration(
            &db,
            UpsertIntegrationRequest {
                id: None,
                name: format!("http-{ns}"),
                connector_type: "http_api".into(),
                config_json: serde_json::json!({
                    "url": format!("http://{addr}/records"),
                    "json_pointer": "/records"
                }),
                credentials_json: serde_json::json!({}),
                target_catalog_id: "site-b".into(),
                target_table: http_fqn.clone(),
                write_mode: "append".into(),
                schedule: None,
                trigger_downstream: false,
                enabled: true,
            },
        )
        .unwrap();
        let run_http = run_integration(&ctx, &integ_http.id)
            .await
            .map_err(|e| format!("run_integration http_api: {e}"))?;
        assert_eq!(run_http.rows_ingested, 2);
        let http_snap_id = run_http.snapshot_id.unwrap();
        let loaded_http = site_b.load_table_fqn(&http_fqn).await.unwrap();
        let http_snap = loaded_http.metadata.snapshot_by_id(http_snap_id).unwrap();
        assert_eq!(
            http_snap
                .summary
                .additional_properties
                .get("iceage.integration_id")
                .map(String::as_str),
            Some(integ_http.id.as_str())
        );

        Ok(())
    }
    .await;

    // Best-effort cleanup of MinIO staging objects + ephemeral Iceberg namespace
    for uri in [&pq_uri, &csv_uri, &json_uri] {
        if let Ok((store, path)) = router.resolve(uri) {
            let _ = store.delete(&path).await;
        }
    }
    let cleanup_res = cleanup_ephemeral_namespace(&site_b, &ns).await;
    outcome.unwrap_or_else(|m| panic!("{m}"));
    cleanup_res.expect("cleanup site-b integration namespace");
}

#[tokio::test]
async fn live_asset_health_evaluation_detects_unsigned_stale_branch_and_healthy_mv() {
    let site_b = site_b_client();
    let router = live_router();
    let ns = create_ephemeral_namespace(&site_b)
        .await
        .expect("create ephemeral namespace on site-b");

    let outcome: Result<(), String> = async {
        let healthy_fqn = format!("{ns}.healthy_mv");
        let unsigned_fqn = format!("{ns}.unsigned_tbl");
        let stale_fqn = format!("{ns}.stale_tbl");

        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("health-ci", "qa@iceage").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();

        let schema = Arc::new(Schema::new(vec![Field::new("id", DataType::Int64, false)]));
        let batch = RecordBatch::try_new(
            schema,
            vec![Arc::new(Int64Array::from(vec![1, 2, 3]))],
        )
        .unwrap();

        // Helper to write a signed MV
        for fqn in [&healthy_fqn, &stale_fqn] {
            let mut files = BTreeMap::new();
            files.insert(
                "manifest.json".to_string(),
                serde_json::to_vec(&serde_json::json!({
                    "name": fqn.replace('.', "_"),
                    "version": "1.0.0",
                    "kind": "exec",
                    "runtime": "python",
                    "target": fqn,
                    "entrypoint": "run.py",
                    "inputs": {}
                }))
                .unwrap(),
            );
            files.insert("run.py".into(), b"print('ok')".to_vec());
            let b = Bundle::new(files).unwrap();
            let s = sign_bundle(&b, &sk).unwrap();
            let sid = write_arrow_snapshot(&site_b, &router, fqn, Some("main"), &[batch.clone()], s.clone())
                .await
                .map_err(|e| format!("seed {fqn}: {e}"))?;
            attach_code(&site_b, &router, fqn, sid, b.pack().unwrap(), s)
                .await
                .map_err(|e| format!("attach {fqn}: {e}"))?;
        }

        // Create stale branch on stale_fqn
        site_b
            .create_branch(&stale_fqn, "try_abandoned", None)
            .await
            .map_err(|e| format!("create stale branch: {e}"))?;

        // Seed unsigned_fqn without Puffin stats
        write_arrow_snapshot(&site_b, &router, &unsigned_fqn, Some("main"), &[batch], BTreeMap::new())
            .await
            .map_err(|e| format!("seed unsigned_fqn: {e}"))?;

        // Evaluate catalog health 30h in the future so `try_abandoned` exceeds 24h max_branch_age_hours
        let future_now = Utc::now() + Duration::hours(30);
        let summary = evaluate_catalog_health(&HealthEvalContext {
            db: db.clone(),
            catalog_id: "site-b",
            rest: &site_b,
            router: &router,
            sail: None,
            keyring: &kr,
            alerts: &alerts,
            now: Some(future_now),
        })
        .await
        .map_err(|e| format!("evaluate_catalog_health: {e}"))?;

        // Must cover both existing live site-b tables (iot.anomalies) and our ephemeral tables
        assert!(
            summary.assets.iter().any(|a| a.asset_fqn == "iot.anomalies"),
            "expected existing site-b iot.anomalies in health summary"
        );

        let healthy = summary
            .assets
            .iter()
            .find(|a| a.asset_fqn == healthy_fqn)
            .expect("healthy_mv health record");
        assert_eq!(healthy.asset_kind, "mv");
        assert_eq!(healthy.contract_score, 100);
        assert_eq!(healthy.unsigned_writes_count, 0);
        assert_eq!(healthy.score, 100);

        let unsigned = summary
            .assets
            .iter()
            .find(|a| a.asset_fqn == unsigned_fqn)
            .expect("unsigned_tbl health record");
        assert_eq!(unsigned.asset_kind, "table");
        assert!(unsigned.unsigned_writes_count >= 1);
        assert!(unsigned.contract_score < 70);

        let stale = summary
            .assets
            .iter()
            .find(|a| a.asset_fqn == stale_fqn)
            .expect("stale_tbl health record");
        assert_eq!(stale.stale_branches_count, 1);
        assert!(stale.maintenance_score < 70);

        let emitted = db.list_alerts(None).unwrap();
        let cats: HashSet<String> = emitted
            .iter()
            .filter(|a| a.asset_fqn.as_deref().unwrap_or("").starts_with(&format!("{ns}.")))
            .map(|a| a.category.clone())
            .collect();
        assert!(cats.contains("unsigned_write"), "cats={cats:?}");
        assert!(cats.contains("branch_age"), "cats={cats:?}");

        Ok(())
    }
    .await;

    let cleanup_res = cleanup_ephemeral_namespace(&site_b, &ns).await;
    outcome.unwrap_or_else(|m| panic!("{m}"));
    cleanup_res.expect("cleanup site-b health namespace");
}
