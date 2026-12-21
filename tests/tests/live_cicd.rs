use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use arrow::array::{Int64Array, StringArray};
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::RecordBatch;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use chrono::{Duration, Utc};
use tokio::net::TcpListener;

use iceage_cicd::alerts::{
    verify_hmac_sha256, AlertEngine, UpsertWebhookRequest,
};
use iceage_cicd::hooks::{HookEngine, UpsertHookRequest};
use iceage_cicd::migrations::{CreateMigrationRequest, MigrationEngine};
use iceage_cicd::pr::{approve_pr, close_pr, merge_pr, open_pr, revert_table, CicdContext, OpenPrRequest};
use iceage_cicd::workflows::WorkflowEngine;
use iceage_core::bundle::Bundle;
use iceage_core::keyring::{sign_bundle, signing_key_from_hex, Keyring};
use iceage_core::IceAgeError;
use iceage_exec::polyglot::PolyglotConfig;
use iceage_exec::sail::CatalogBridge;
use iceage_storage::db::StateDb;
use iceage_storage::iceberg::{find_code, scan_table, write_arrow_snapshot, SUMMARY_RUN};

use iceage_integration_tests::{
    cleanup_ephemeral_namespace, create_ephemeral_namespace, live_router, sail_client,
    site_a_client, site_b_client,
};

fn make_sql_single_bundle(
    version: &str,
    name: &str,
    target: &str,
    input_fqn: &str,
    sql: &str,
) -> Bundle {
    let mut files = BTreeMap::new();
    files.insert(
        "manifest.json".to_string(),
        serde_json::to_vec(&serde_json::json!({
            "name": name,
            "version": version,
            "kind": "sql",
            "target": target,
            "entrypoint": "query.sql",
            "inputs": { "raw": input_fqn },
            "gates": [{ "check": "min_rows", "value": 1 }]
        }))
        .unwrap(),
    );
    files.insert("query.sql".to_string(), sql.as_bytes().to_vec());
    Bundle::new(files).unwrap()
}

fn make_sql_multi_bundle(
    version: &str,
    input_fqn: &str,
    clean_fqn: &str,
    rev_fqn: &str,
    multiplier: i64,
) -> Bundle {
    let mut files = BTreeMap::new();
    files.insert(
        "manifest.json".to_string(),
        serde_json::to_vec(&serde_json::json!({
            "name": "qa_mart",
            "version": version,
            "kind": "sql",
            "inputs": { "orders": input_fqn },
            "outputs": [
                {
                    "name": "clean_orders",
                    "target": clean_fqn,
                    "entrypoint": "clean.sql",
                    "gates": [{ "check": "min_rows", "value": 1 }]
                },
                {
                    "name": "daily_revenue",
                    "target": rev_fqn,
                    "entrypoint": "rev.sql",
                    "gates": [{ "check": "min_rows", "value": 1 }]
                }
            ]
        }))
        .unwrap(),
    );
    files.insert(
        "clean.sql".to_string(),
        format!("SELECT id, category, amount * {multiplier} AS amount FROM {{{{orders}}}}")
            .into_bytes(),
    );
    files.insert(
        "rev.sql".to_string(),
        b"SELECT category, SUM(amount) AS total_amount FROM {{clean_orders}} GROUP BY category"
            .to_vec(),
    );
    Bundle::new(files).unwrap()
}

#[tokio::test]
async fn live_single_and_multi_table_pr_workflow_guardrails_merge_revert_and_close_on_site_a() {
    let site_a = site_a_client();
    let router = live_router();
    let sail = sail_client().await.expect("connect to live LakeSail");
    let ns = create_ephemeral_namespace(&site_a)
        .await
        .expect("create ephemeral namespace");

    let outcome: Result<(), String> = async {
        let raw_fqn = format!("{ns}.raw_orders");
        let clean_fqn = format!("{ns}.clean_orders");
        let rev_fqn = format!("{ns}.daily_revenue");

        // Seed raw_orders via CatalogBridge
        let bridge = CatalogBridge {
            catalog_id: "site-a",
            rest: &site_a,
            router: &router,
            sail: Some(&sail),
        };
        let raw_schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("category", DataType::Utf8, false),
            Field::new("amount", DataType::Int64, false),
        ]));
        let raw_batch = RecordBatch::try_new(
            raw_schema,
            vec![
                Arc::new(Int64Array::from(vec![1, 2, 3])),
                Arc::new(StringArray::from(vec!["books", "games", "books"])),
                Arc::new(Int64Array::from(vec![10, 20, 30])),
            ],
        )
        .unwrap();
        bridge
            .write_arrow_to_branch(&raw_fqn, None, &[raw_batch], BTreeMap::new())
            .await
            .map_err(|e| format!("seed raw_orders: {e}"))?;

        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());

        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("cicd-qa-key", "qa@iceage").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();

        let ctx = CicdContext {
            db: db.clone(),
            catalog_id: "site-a",
            rest: &site_a,
            router: &router,
            sail: Some(&sail),
            keyring: &kr,
            plugins: None,
            alerts: &alerts,
            hooks: &hooks,
            workflows: &workflows,
            polyglot: PolyglotConfig::from_env(true),
        };

        // 1. Seed initial multi-table v1 via PR #1
        let b_v1 = make_sql_multi_bundle("1.0.0", &raw_fqn, &clean_fqn, &rev_fqn, 1);
        let p_v1 = sign_bundle(&b_v1, &sk).unwrap();
        let pr1 = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Seed mart v1".into(),
                description: "Initial multi-table build".into(),
                author: "qa".into(),
                payload: b_v1.pack().unwrap(),
                signed_props: p_v1,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
            },
        )
        .await
        .map_err(|e| format!("open PR #1: {e}"))?;
        assert_eq!(pr1.workflow_runs.len(), 1);
        assert_eq!(pr1.workflow_runs[0].run.status, "PASSED");
        approve_pr(&db, &pr1.pr.id, "reviewer").map_err(|e| e.to_string())?;
        let m1 = merge_pr(&ctx, &pr1.pr.id)
            .await
            .map_err(|e| format!("merge PR #1: {e}"))?;
        assert_eq!(m1.status, "MERGED");

        let clean_v1_snap = site_a
            .load_table_fqn(&clean_fqn)
            .await
            .unwrap()
            .metadata
            .current_snapshot()
            .unwrap()
            .snapshot_id;
        let rev_v1_snap = site_a
            .load_table_fqn(&rev_fqn)
            .await
            .unwrap()
            .metadata
            .current_snapshot()
            .unwrap()
            .snapshot_id;

        // 2. Single-table PR #2 with additive nullable column (`tag`) on clean_orders -> blocked until approved -> merge
        let b_single = make_sql_single_bundle(
            "1.1.0",
            "clean_orders",
            &clean_fqn,
            &raw_fqn,
            "SELECT id, category, amount, CAST('v1_1' AS STRING) AS tag FROM {{raw}}",
        );
        let p_single = sign_bundle(&b_single, &sk).unwrap();
        let pr2 = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Add tag column to clean_orders".into(),
                description: "Additive schema evolution".into(),
                author: "qa".into(),
                payload: b_single.pack().unwrap(),
                signed_props: p_single,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: true,
                lineage_override: None,
            },
        )
        .await
        .map_err(|e| format!("open PR #2: {e}"))?;
        // Checks pass; the PR waits for the review the guardrail requires.
        assert_eq!(pr2.pr.status, iceage_cicd::pr::PR_AWAITING_REVIEW);
        assert_eq!(
            pr2.diff_summary.schema_diffs[&clean_fqn].classification,
            "additive_nullable"
        );
        assert!(pr2.diff_summary.row_diffs[&clean_fqn].symmetric_diff_count > 0);
        assert!(!pr2.diff_summary.code_diffs.is_empty());

        approve_pr(&db, &pr2.pr.id, "lead").map_err(|e| e.to_string())?;
        merge_pr(&ctx, &pr2.pr.id)
            .await
            .map_err(|e| format!("merge PR #2: {e}"))?;

        let clean_v1_1_snap = site_a
            .load_table_fqn(&clean_fqn)
            .await
            .unwrap()
            .metadata
            .current_snapshot()
            .unwrap()
            .snapshot_id;
        assert_ne!(clean_v1_1_snap, clean_v1_snap);

        // 3. Close/reject candidate PR #3 -> ephemeral `try_*` branch cleanly dropped
        let b_cand = make_sql_single_bundle(
            "1.2.0-ab",
            "clean_orders",
            &clean_fqn,
            &raw_fqn,
            "SELECT id, category, amount * 99 AS amount FROM {{raw}}",
        );
        let p_cand = sign_bundle(&b_cand, &sk).unwrap();
        let pr3 = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Candidate x99".into(),
                description: "Close me".into(),
                author: "qa".into(),
                payload: b_cand.pack().unwrap(),
                signed_props: p_cand,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: true,
                check_reproduces: false,
                lineage_override: None,
            },
        )
        .await
        .map_err(|e| format!("open PR #3: {e}"))?;
        assert!(pr3.pr.branch_name.starts_with("try_"));
        let closed = close_pr(&ctx, &pr3.pr.id, true)
            .await
            .map_err(|e| format!("close PR #3: {e}"))?;
        assert_eq!(closed.status, "REJECTED");
        let after_close_tbl = site_a.load_table_fqn(&clean_fqn).await.unwrap();
        assert!(!after_close_tbl.metadata.refs.contains_key(&pr3.pr.branch_name));

        // 4. Multi-table PR #4 (v2.0.0, multiplier=2) -> approve -> merge -> 1-commit revert by run_id
        let b_v2 = make_sql_multi_bundle("2.0.0", &raw_fqn, &clean_fqn, &rev_fqn, 2);
        let p_v2 = sign_bundle(&b_v2, &sk).unwrap();
        let pr4 = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Multi-table v2 x2".into(),
                description: "Bump multiplier".into(),
                author: "qa".into(),
                payload: b_v2.pack().unwrap(),
                signed_props: p_v2,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
            },
        )
        .await
        .map_err(|e| format!("open PR #4: {e}"))?;
        approve_pr(&db, &pr4.pr.id, "lead").map_err(|e| e.to_string())?;
        merge_pr(&ctx, &pr4.pr.id)
            .await
            .map_err(|e| format!("merge PR #4: {e}"))?;

        let rev_after_v2 = site_a.load_table_fqn(&rev_fqn).await.unwrap();
        let v2_run_id = rev_after_v2
            .metadata
            .current_snapshot()
            .unwrap()
            .summary
            .additional_properties
            .get(SUMMARY_RUN)
            .cloned()
            .ok_or_else(|| "missing table-code.run on merged multi-table snapshot".to_string())?;

        // Revert entire run_id group in 1 commit per table with hold=true
        let rev_outcome = revert_table(&ctx, None, None, Some(&v2_run_id), true)
            .await
            .map_err(|e| format!("revert_table by run_id failed: {e}"))?;
        assert_eq!(rev_outcome.reverted_targets.get(&clean_fqn), Some(&clean_v1_1_snap));
        assert_eq!(rev_outcome.reverted_targets.get(&rev_fqn), Some(&rev_v1_snap));
        assert!(rev_outcome.hold_applied);

        // Verify both main snapshot AND Puffin code version reverted
        let rev_tbl_reverted = site_a.load_table_fqn(&rev_fqn).await.unwrap();
        assert!(rev_tbl_reverted.metadata.is_held());
        let rev_code = find_code(&router, &rev_tbl_reverted.metadata, None)
            .await
            .unwrap()
            .unwrap();
        let rev_manifest = Bundle::unpack(&rev_code.payload).unwrap().manifest().unwrap();
        assert_eq!(rev_manifest.version, "1.0.0");

        Ok(())
    }
    .await;

    let _ = sail.release_session().await;
    let cleanup_res = cleanup_ephemeral_namespace(&site_a, &ns).await;
    outcome.unwrap_or_else(|m| panic!("{m}"));
    cleanup_res.expect("cleanup site-a ephemeral namespace");
}

#[derive(Clone, Default)]
struct WebhookCapture {
    received: Arc<Mutex<Vec<(Option<String>, Bytes)>>>,
}

async fn webhook_sink(
    State(cap): State<WebhookCapture>,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, &'static str) {
    let sig = headers
        .get("X-IceAge-Signature-256")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    cap.received.lock().unwrap().push((sig, body));
    (StatusCode::OK, "ok")
}

#[tokio::test]
async fn live_post_merge_critical_hook_and_after_rule_auto_rollback_hold_alert_webhook_on_site_b() {
    let site_b = site_b_client();
    let router = live_router();
    let ns = create_ephemeral_namespace(&site_b)
        .await
        .expect("create ephemeral namespace on site-b");

    let outcome: Result<(), String> = async {
        let src_fqn = format!("{ns}.src_events");
        let dst_fqn = format!("{ns}.dst_events");

        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());

        // Start in-process Axum webhook receiver
        let cap = WebhookCapture::default();
        let app = Router::new()
            .route("/alert", post(webhook_sink))
            .with_state(cap.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let secret = "qa_webhook_secret";
        alerts
            .upsert_webhook(UpsertWebhookRequest {
                id: None,
                name: "qa-sink".into(),
                url: format!("http://{addr}/alert"),
                secret: Some(secret.into()),
                events: vec!["hook_failure".into()],
                enabled: true,
            })
            .unwrap();

        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("siteb-ci", "qa@iceage").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();

        // Seed src_events and dst_events v1 (val = 10, 20 -> sum 30)
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("val", DataType::Int64, false),
        ]));
        let batch_v1 = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1, 2])),
                Arc::new(Int64Array::from(vec![10, 20])),
            ],
        )
        .unwrap();
        write_arrow_snapshot(&site_b, &router, &src_fqn, Some("main"), &[batch_v1.clone()], BTreeMap::new())
            .await
            .map_err(|e| format!("seed src_events: {e}"))?;
        let base_snap = write_arrow_snapshot(&site_b, &router, &dst_fqn, Some("main"), &[batch_v1], BTreeMap::new())
            .await
            .map_err(|e| format!("seed dst_events: {e}"))?;

        let ctx = CicdContext {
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

        // Part A: `after` max_change rule failure triggers atomic auto-rollback + hold + critical alert + webhook
        let mut files_after = BTreeMap::new();
        files_after.insert(
            "manifest.json".to_string(),
            serde_json::to_vec(&serde_json::json!({
                "name": "dst_events",
                "version": "2.0.0",
                "kind": "exec",
                "runtime": "python",
                "protocol": "jsonl",
                "target": dst_fqn,
                "entrypoint": "run.py",
                "inputs": { "src": src_fqn },
                "after": [{ "check": "max_change", "column": "val", "percent": 10.0 }]
            }))
            .unwrap(),
        );
        files_after.insert(
            "run.py".to_string(),
            br#"import json, os, sys
with open(os.path.join(os.environ["IN_DIR"], "src.jsonl")) as f:
    for line in f:
        r = json.loads(line)
        sys.stdout.write(json.dumps({"id": r["id"], "val": r["val"] * 10}) + "\n")
"#
            .to_vec(),
        );
        let b_after = Bundle::new(files_after).unwrap();
        let p_after = sign_bundle(&b_after, &sk).unwrap();
        let pr_after = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Spike val x10 (breaks max_change)".into(),
                description: "Should auto-rollback".into(),
                author: "qa".into(),
                payload: b_after.pack().unwrap(),
                signed_props: p_after,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
            },
        )
        .await
        .map_err(|e| format!("open pr_after: {e}"))?;
        approve_pr(&db, &pr_after.pr.id, "qa").unwrap();

        let err_a = merge_pr(&ctx, &pr_after.pr.id).await.unwrap_err();
        assert!(
            matches!(err_a, IceAgeError::HookFailed { auto_rolled_back: true, .. }),
            "expected HookFailed(auto_rolled_back=true), got {err_a:?}"
        );

        let loaded_after_a = site_b.load_table_fqn(&dst_fqn).await.unwrap();
        assert_eq!(
            loaded_after_a.metadata.current_snapshot().unwrap().snapshot_id,
            base_snap
        );
        assert!(loaded_after_a.metadata.is_held());
        let rows_after_a = scan_table(&router, &loaded_after_a.metadata, Some("main"), None)
            .await
            .unwrap();
        assert_eq!(rows_after_a[0].num_rows(), 2);

        // Verify webhook received signed payload
        {
            let recv = cap.received.lock().unwrap();
            assert_eq!(recv.len(), 1);
            let sig = recv[0].0.as_ref().expect("HMAC signature header");
            assert!(verify_hmac_sha256(secret, &recv[0].1, sig));
        }

        // Part B: critical post-merge exec hook failure also auto-rolls back + sets hold + delivers webhook
        site_b
            .remove_properties(&dst_fqn, vec!["table-code.hold".to_string()])
            .await
            .unwrap();

        hooks
            .upsert_hook(UpsertHookRequest {
                id: None,
                name: "fail-post-merge".into(),
                point: "post-merge".into(),
                scope: format!("table:{dst_fqn}"),
                kind: "exec".into(),
                command_or_ref: "exit 42".into(),
                critical: true,
                enabled: true,
                timeout_sec: 10,
            })
            .unwrap();

        let mut files_hook = BTreeMap::new();
        files_hook.insert(
            "manifest.json".to_string(),
            serde_json::to_vec(&serde_json::json!({
                "name": "dst_events",
                "version": "2.1.0",
                "kind": "exec",
                "runtime": "python",
                "protocol": "jsonl",
                "target": dst_fqn,
                "entrypoint": "run.py",
                "inputs": { "src": src_fqn }
            }))
            .unwrap(),
        );
        files_hook.insert(
            "run.py".to_string(),
            br#"import json, os, sys
with open(os.path.join(os.environ["IN_DIR"], "src.jsonl")) as f:
    for line in f:
        r = json.loads(line)
        sys.stdout.write(json.dumps({"id": r["id"], "val": r["val"] + 1}) + "\n")
"#
            .to_vec(),
        );
        let b_hook = Bundle::new(files_hook).unwrap();
        let p_hook = sign_bundle(&b_hook, &sk).unwrap();
        let pr_hook = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Post-merge critical hook test".into(),
                description: "".into(),
                author: "qa".into(),
                payload: b_hook.pack().unwrap(),
                signed_props: p_hook,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
            },
        )
        .await
        .map_err(|e| format!("open pr_hook: {e}"))?;
        approve_pr(&db, &pr_hook.pr.id, "qa").unwrap();

        let err_b = merge_pr(&ctx, &pr_hook.pr.id).await.unwrap_err();
        assert!(
            matches!(err_b, IceAgeError::HookFailed { auto_rolled_back: true, .. }),
            "expected HookFailed(auto_rolled_back=true), got {err_b:?}"
        );

        let loaded_after_b = site_b.load_table_fqn(&dst_fqn).await.unwrap();
        assert_eq!(
            loaded_after_b.metadata.current_snapshot().unwrap().snapshot_id,
            base_snap
        );
        assert!(loaded_after_b.metadata.is_held());

        let hook_execs = hooks.list_executions().unwrap();
        assert!(hook_execs.iter().filter(|e| e.auto_rolled_back).count() >= 2);
        assert_eq!(cap.received.lock().unwrap().len(), 2);

        Ok(())
    }
    .await;

    let cleanup_res = cleanup_ephemeral_namespace(&site_b, &ns).await;
    outcome.unwrap_or_else(|m| panic!("{m}"));
    cleanup_res.expect("cleanup site-b ephemeral namespace");
}

#[tokio::test]
async fn live_dual_version_compat_view_migration_and_sunset_alert_on_site_a() {
    let site_a = site_a_client();
    let router = live_router();
    let sail = sail_client().await.expect("connect to live LakeSail");
    let ns = create_ephemeral_namespace(&site_a)
        .await
        .expect("create ephemeral namespace");

    let outcome: Result<(), String> = async {
        let v1_fqn = format!("{ns}.orders_v1");
        let v2_fqn = format!("{ns}.orders_v2");
        let view_fqn = format!("{ns}.orders_compat");

        let s1 = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("amount", DataType::Int64, false),
        ]));
        let b1 = RecordBatch::try_new(
            s1,
            vec![
                Arc::new(Int64Array::from(vec![1, 2])),
                Arc::new(Int64Array::from(vec![50, 75])),
            ],
        )
        .unwrap();
        write_arrow_snapshot(&site_a, &router, &v1_fqn, Some("main"), &[b1], BTreeMap::new())
            .await
            .map_err(|e| format!("seed v1: {e}"))?;

        let s2 = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("amount", DataType::Int64, false),
            Field::new("currency", DataType::Utf8, true),
        ]));
        let b2 = RecordBatch::try_new(
            s2,
            vec![
                Arc::new(Int64Array::from(vec![1, 2])),
                Arc::new(Int64Array::from(vec![50, 75])),
                Arc::new(StringArray::from(vec!["USD", "EUR"])),
            ],
        )
        .unwrap();
        write_arrow_snapshot(&site_a, &router, &v2_fqn, Some("main"), &[b2], BTreeMap::new())
            .await
            .map_err(|e| format!("seed v2: {e}"))?;

        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let mig_engine = MigrationEngine::new(db.clone());

        let past_sunset = (Utc::now() - Duration::days(1)).to_rfc3339();
        let mig = mig_engine
            .create_migration(
                &site_a,
                Some(&sail),
                CreateMigrationRequest {
                    name: format!("mig-{ns}"),
                    catalog_id: "site-a".into(),
                    v1_table: v1_fqn.clone(),
                    v2_table: v2_fqn.clone(),
                    compat_view: Some(view_fqn.clone()),
                    mode: "compat_view".into(),
                    sunset_at: Some(past_sunset),
                    v1_columns: vec![],
                    notes: Some("QA dual-version compat view test".into()),
                },
            )
            .await
            .map_err(|e| format!("create_migration: {e}"))?;
        assert_eq!(mig.status, "ACTIVE");

        // Verify Iceberg REST view exists
        site_a
            .load_view(&ns, "orders_compat")
            .await
            .map_err(|e| format!("load_view orders_compat: {e}"))?;

        // Advance ACTIVE -> DEPRECATED -> SUNSET_READY and evaluate sunset check
        let m2 = mig_engine.advance_migration(&mig.id, None).unwrap();
        assert_eq!(m2.status, "DEPRECATED");
        let m3 = mig_engine.advance_migration(&mig.id, None).unwrap();
        assert_eq!(m3.status, "SUNSET_READY");

        let checks = mig_engine
            .check_sunsets(&alerts, None, 7)
            .await
            .map_err(|e| format!("check_sunsets: {e}"))?;
        assert_eq!(checks.len(), 1);
        assert!(checks[0].overdue);
        assert_eq!(checks[0].alert_emitted.as_deref(), Some("critical"));

        let open_alerts = alerts.list_alerts(Some("OPEN")).unwrap();
        assert!(open_alerts
            .iter()
            .any(|a| a.severity == "critical" && a.category == "migration"));

        // Retire migration and confirm view is dropped
        let retired = mig_engine
            .retire_migration(&site_a, Some(&sail), &alerts, &mig.id)
            .await
            .map_err(|e| format!("retire_migration: {e}"))?;
        assert_eq!(retired.status, "RETIRED");
        assert!(site_a.load_view(&ns, "orders_compat").await.is_err());

        Ok(())
    }
    .await;

    let _ = sail.release_session().await;
    let cleanup_res = cleanup_ephemeral_namespace(&site_a, &ns).await;
    outcome.unwrap_or_else(|m| panic!("{m}"));
    cleanup_res.expect("cleanup site-a migration namespace");
}
