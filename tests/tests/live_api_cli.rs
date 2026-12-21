use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use arrow::array::Int64Array;
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::RecordBatch;
use reqwest::StatusCode;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::net::TcpListener;

use iceage_exec::sail::CatalogBridge;
use iceage_server::{build_router, AppState};

use iceage_integration_tests::{
    cleanup_ephemeral_namespace, create_ephemeral_namespace, live_router, sail_client,
    site_a_client,
};

fn iceage_bin() -> PathBuf {
    let exe = if cfg!(windows) {
        "iceage.exe"
    } else {
        "iceage"
    };
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let release = root.join("target").join("release").join(exe);
    if release.is_file() {
        return release;
    }
    let debug = root.join("target").join("debug").join(exe);
    if debug.is_file() {
        return debug;
    }
    panic!(
        "iceage binary not found at {} or {}; run `cargo build --release --workspace` first",
        release.display(),
        debug.display()
    );
}

fn run_cli(bin: &Path, data_dir: &Path, state_db: &Path, args: &[&str]) -> Value {
    let out = Command::new(bin)
        .env("ICEAGE_DATA_DIR", data_dir)
        .arg("--state-db")
        .arg(state_db)
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("failed to execute {:?} {:?}: {e}", bin, args));
    assert!(
        out.status.success(),
        "iceage {:?} failed (code={:?}):\nstdout: {}\nstderr: {}",
        args,
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!(
            "expected JSON stdout from `iceage {:?}`: {e}\nstdout:\n{stdout}",
            args
        )
    })
}

async fn run_cli_remote(
    bin: &Path,
    api_url: &str,
    data_dir: &Path,
    state_db: &Path,
    args: &[&str],
) -> Value {
    let mut full = vec!["--api-url", api_url];
    full.extend_from_slice(args);
    let out = tokio::process::Command::new(bin)
        .env("ICEAGE_DATA_DIR", data_dir)
        .arg("--state-db")
        .arg(state_db)
        .args(&full)
        .output()
        .await
        .unwrap_or_else(|e| panic!("failed to execute {:?} {:?}: {e}", bin, full));
    assert!(
        out.status.success(),
        "iceage {:?} failed (code={:?}):\nstdout: {}\nstderr: {}",
        full,
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!(
            "expected JSON stdout from `iceage {:?}`: {e}\nstdout:\n{stdout}",
            full
        )
    })
}

async fn spawn_ephemeral_server() -> (String, TempDir) {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join(".iceage").join("state.db");
    let state = AppState::init(tmp.path().to_path_buf(), Some(db_path)).unwrap();
    let app = build_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), tmp)
}

#[test]
fn live_cli_subcommands_against_binary() {
    let bin = iceage_bin();
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path();
    let state_db = data_dir.join(".iceage").join("state.db");

    // 1. Human status output
    let human_out = Command::new(&bin)
        .env("ICEAGE_DATA_DIR", data_dir)
        .arg("--state-db")
        .arg(&state_db)
        .arg("status")
        .output()
        .expect("run iceage status");
    assert!(
        human_out.status.success(),
        "status stderr: {}",
        String::from_utf8_lossy(&human_out.stderr)
    );
    let human_str = String::from_utf8_lossy(&human_out.stdout);
    assert!(human_str.contains("site-a"), "status stdout: {human_str}");
    assert!(human_str.contains("site-b"), "status stdout: {human_str}");

    // 2. JSON status
    let status_json = run_cli(&bin, data_dir, &state_db, &["--json", "status"]);
    assert_eq!(status_json["catalog"], "site-a");
    assert!(status_json["catalogs_count"].as_u64().unwrap_or(0) >= 2);
    assert!(status_json["tables_count"].as_u64().unwrap_or(0) >= 5);

    // 3. Log story.anomalies
    let log_json = run_cli(
        &bin,
        data_dir,
        &state_db,
        &["--json", "log", "story.anomalies", "--limit", "20"],
    );
    assert_eq!(log_json["dag"]["fqn"], "story.anomalies");
    assert!(log_json["dag"]["branches"]["bad_18b1f6"].is_number());
    assert!(
        log_json["dag"]["nodes"]
            .as_array()
            .map(|a| a.len())
            .unwrap_or(0)
            >= 10
    );

    // 4. Diff story.anomalies between schema-compatible snapshot 1510735008915837175 and bad_18b1f6
    let diff_json = run_cli(
        &bin,
        data_dir,
        &state_db,
        &[
            "--json",
            "diff",
            "story.anomalies",
            "--base",
            "1510735008915837175",
            "--head",
            "bad_18b1f6",
        ],
    );
    assert!(
        diff_json["row_diff"]["symmetric_diff_count"]
            .as_i64()
            .unwrap_or(0)
            > 0,
        "expected row diff between 1510735008915837175 and bad_18b1f6: {diff_json}"
    );

    // 5. Keys generate & list
    let gen_key = run_cli(
        &bin,
        data_dir,
        &state_db,
        &[
            "--json",
            "keys",
            "generate",
            "--label",
            "cli-qa-key",
            "--owner",
            "qa",
        ],
    );
    assert_eq!(gen_key["status"], "ACTIVE");
    assert_eq!(gen_key["label"], "cli-qa-key");

    let keys_list = run_cli(&bin, data_dir, &state_db, &["--json", "keys", "list"]);
    assert!(
        keys_list
            .as_array()
            .unwrap()
            .iter()
            .any(|k| k["label"] == "cli-qa-key"),
        "expected cli-qa-key in keys list: {keys_list}"
    );

    // 6. Plugins list (dbt-iceage)
    let plugins_list = run_cli(&bin, data_dir, &state_db, &["--json", "plugins", "list"]);
    assert!(
        plugins_list
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "dbt-iceage"),
        "expected dbt-iceage in plugins list: {plugins_list}"
    );

    // 7. Guardrails list
    let guardrails = run_cli(&bin, data_dir, &state_db, &["--json", "guardrails", "list"]);
    assert!(
        guardrails
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["scope"] == "global"),
        "expected global guardrail: {guardrails}"
    );

    // 8. Health (cached/summary)
    let health = run_cli(&bin, data_dir, &state_db, &["--json", "health"]);
    assert!(
        health.get("average_score").is_some() || health.get("overall_score").is_some(),
        "unexpected health JSON: {health}"
    );
}

#[tokio::test]
async fn live_rest_api_discovery_and_64bit_snapshot_precision() {
    let (base, _tmp) = spawn_ephemeral_server().await;
    let http = reqwest::Client::new();

    // 1. /api/healthz
    let hz: Value = http
        .get(format!("{base}/api/healthz"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hz["status"], "ok");
    assert_eq!(hz["sail_reachable"], true);
    assert!(hz["catalogs_count"].as_u64().unwrap_or(0) >= 2);
    assert_eq!(hz["active_catalog"], "site-a");

    // 2. /api/catalogs
    let cats: Vec<Value> = http
        .get(format!("{base}/api/catalogs"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(cats.iter().any(|c| c["id"] == "site-a"));
    assert!(cats.iter().any(|c| c["id"] == "site-b"));

    // 3. /api/catalogs/site-a/tree
    let tree_a: Value = http
        .get(format!("{base}/api/catalogs/site-a/tree"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let nss_a = tree_a["namespaces"].as_array().unwrap();
    let story_assets = nss_a
        .iter()
        .find(|n| n["namespace"] == "story")
        .expect("story namespace in site-a tree")["assets"]
        .as_array()
        .unwrap();
    assert!(story_assets.iter().any(|a| a["fqn"] == "story.anomalies"));

    // 4. /api/catalogs/site-a/tables/story.anomalies — verify 64-bit snapshot IDs as exact strings
    let detail_resp = http
        .get(format!("{base}/api/catalogs/site-a/tables/story.anomalies"))
        .send()
        .await
        .unwrap();
    assert_eq!(detail_resp.status(), StatusCode::OK);
    let detail: Value = detail_resp.json().await.unwrap();

    let ground_truth = site_a_client()
        .load_table_fqn("story.anomalies")
        .await
        .expect("load story.anomalies directly");
    let expected_cur = ground_truth
        .metadata
        .current_snapshot()
        .expect("current snapshot")
        .snapshot_id;
    // Ensure snapshot ID is indeed > 2^53 so string encoding prevents JS precision loss
    assert!(
        expected_cur > (1_i64 << 53),
        "expected 64-bit snapshot ID > 2^53, got {expected_cur}"
    );
    assert_eq!(
        detail["current_snapshot_id"].as_str(),
        Some(expected_cur.to_string().as_str()),
        "current_snapshot_id must be exact string representation of i64"
    );

    let api_refs = detail["refs"].as_array().unwrap();
    for (ref_name, ref_val) in &ground_truth.metadata.refs {
        let found = api_refs
            .iter()
            .find(|r| r["name"].as_str() == Some(ref_name.as_str()))
            .unwrap_or_else(|| panic!("missing ref {ref_name} in API response"));
        assert_eq!(
            found["snapshot_id"].as_str(),
            Some(ref_val.snapshot_id.to_string().as_str()),
            "ref {ref_name} snapshot_id string mismatch"
        );
    }

    let api_snaps = detail["snapshots"].as_array().unwrap();
    assert_eq!(api_snaps.len(), ground_truth.metadata.snapshots.len());
    for snap in &ground_truth.metadata.snapshots {
        let expected_str = snap.snapshot_id.to_string();
        assert!(
            api_snaps
                .iter()
                .any(|s| s["snapshot_id"].as_str() == Some(expected_str.as_str())),
            "missing exact 64-bit snapshot_id {expected_str} in API snapshots"
        );
    }

    // 5. /api/catalogs/site-b/tree
    let tree_b: Value = http
        .get(format!("{base}/api/catalogs/site-b/tree"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let nss_b = tree_b["namespaces"].as_array().unwrap();
    let iot_assets = nss_b
        .iter()
        .find(|n| n["namespace"] == "iot")
        .expect("iot namespace in site-b tree")["assets"]
        .as_array()
        .unwrap();
    assert!(iot_assets.iter().any(|a| a["fqn"] == "iot.anomalies"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_rest_api_and_cli_ephemeral_checkin_pr_checks_merge_health_revert_cleanup() {
    let bin = iceage_bin();
    let (base, tmp) = spawn_ephemeral_server().await;
    let cli_tmp = TempDir::new().unwrap();
    let cli_db = cli_tmp.path().join(".iceage").join("cli.db");
    let http = reqwest::Client::new();

    let site_a = site_a_client();
    let router = live_router();
    let sail = sail_client().await.expect("connect to live LakeSail");
    let ns = create_ephemeral_namespace(&site_a)
        .await
        .expect("create ephemeral namespace on site-a");

    let outcome: Result<(), String> = async {
        let raw_fqn = format!("{ns}.raw_events");
        let dst_fqn = format!("{ns}.agg_events");

        // Seed raw_events (2 rows) via LakeSail CatalogBridge so Sail SQL reads it cleanly
        let bridge = CatalogBridge {
            catalog_id: "site-a",
            rest: &site_a,
            router: &router,
            sail: Some(&sail),
        };
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("val", DataType::Int64, false),
        ]));
        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1, 2])),
                Arc::new(Int64Array::from(vec![10, 20])),
            ],
        )
        .unwrap();
        bridge
            .write_arrow_to_branch(&raw_fqn, None, &[batch], BTreeMap::new())
            .await
            .map_err(|e| format!("seed raw_events: {e}"))?;

        // 1. Key generation via CLI --api-url against live REST server
        let gen_key = run_cli_remote(
            &bin,
            &base,
            cli_tmp.path(),
            &cli_db,
            &[
                "--json",
                "keys",
                "generate",
                "--label",
                "api-e2e-key",
                "--owner",
                "qa",
            ],
        )
        .await;
        if gen_key["status"] != "ACTIVE" {
            return Err(format!("expected ACTIVE key, got {gen_key}"));
        }
        let key_id = gen_key["key_id"].as_str().unwrap().to_string();

        // 2. Check-in v1 via POST /api/catalogs/site-a/tables/{fqn}/checkin (opening PR #1)
        let checkin_resp = http
            .post(format!("{base}/api/catalogs/site-a/tables/{dst_fqn}/checkin"))
            .json(&json!({
                "version": "1.0.0",
                "kind": "sql",
                "entrypoint": "query.sql",
                "code": "SELECT id, val FROM {{raw}}",
                "inputs": { "raw": raw_fqn },
                "gates": [{ "check": "min_rows", "value": 1 }],
                "signing_key_id": key_id,
                "open_pr": true,
                "pr_title": "Seed agg_events v1"
            }))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !checkin_resp.status().is_success() {
            let txt = checkin_resp.text().await.unwrap_or_default();
            return Err(format!("checkin v1 failed: {txt}"));
        }
        let checkin: Value = checkin_resp.json().await.map_err(|e| e.to_string())?;
        let pr1_id = checkin["pr_id"]
            .as_str()
            .ok_or_else(|| format!("missing pr_id: {checkin}"))?
            .to_string();

        let pr1_detail: Value = http
            .get(format!("{base}/api/prs/{pr1_id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if pr1_detail["workflow_runs"][0]["status"] != "PASSED" {
            return Err(format!("PR #1 workflow did not pass: {pr1_detail}"));
        }

        // Approve & merge PR #1 via REST API
        let app1 = http
            .post(format!("{base}/api/prs/{pr1_id}/approve"))
            .json(&json!({ "approver": "qa-rest" }))
            .send()
            .await
            .unwrap();
        if !app1.status().is_success() {
            return Err(format!("approve PR #1 failed: {}", app1.text().await.unwrap()));
        }
        let m1 = http
            .post(format!("{base}/api/prs/{pr1_id}/merge"))
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        if !m1.status().is_success() {
            return Err(format!("merge PR #1 failed: {}", m1.text().await.unwrap()));
        }

        let tbl_v1: Value = http
            .get(format!("{base}/api/catalogs/site-a/tables/{dst_fqn}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let snap_v1 = tbl_v1["current_snapshot_id"]
            .as_str()
            .ok_or_else(|| "missing v1 current_snapshot_id".to_string())?
            .to_string();

        // 3. Create PR #2 via POST /api/prs (additive column + row value change)
        let pr2_resp = http
            .post(format!("{base}/api/prs"))
            .json(&json!({
                "title": "Add tag column and double val",
                "description": "QA v2 PR",
                "catalog_id": "site-a",
                "target": dst_fqn,
                "kind": "sql",
                "entrypoint": "query.sql",
                "code": "SELECT id, val * 2 AS val, CAST('v2' AS STRING) AS tag FROM {{raw}}",
                "version": "2.0.0",
                "inputs": { "raw": raw_fqn },
                "signing_key_id": key_id
            }))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !pr2_resp.status().is_success() {
            return Err(format!("POST /api/prs v2 failed: {}", pr2_resp.text().await.unwrap()));
        }
        let pr2: Value = pr2_resp.json().await.map_err(|e| e.to_string())?;
        let pr2_id = pr2["id"].as_str().unwrap().to_string();

        // Verify workflow checks, schema diff, and row diff on PR #2 via CLI --api-url `pr show`
        let pr2_cli = run_cli_remote(
            &bin,
            &base,
            cli_tmp.path(),
            &cli_db,
            &["--json", "pr", "show", &pr2_id],
        )
        .await;
        if pr2_cli["status"] != "BLOCKED" {
            return Err(format!("expected PR #2 status BLOCKED until approved, got {}", pr2_cli["status"]));
        }
        let steps = pr2_cli["workflow_runs"][0]["steps"]
            .as_array()
            .ok_or_else(|| format!("missing workflow steps on PR #2: {pr2_cli}"))?;
        if steps.len() < 5 || !steps[..4].iter().all(|s| s["status"] == "PASSED") {
            return Err(format!("expected first 4 workflow steps PASSED on PR #2: {steps:?}"));
        }
        if pr2_cli["diff_summary"]["guardrail_verdict"]["passed"] != false {
            return Err(format!("expected guardrail_verdict.passed=false prior to approval: {pr2_cli}"));
        }
        let schema_diff = pr2_cli["diff_summary"]["schema_diff"]
            .as_array()
            .ok_or_else(|| "missing schema_diff".to_string())?;
        if !schema_diff.iter().any(|s| s["column"] == "tag" && s["change"] == "added") {
            return Err(format!("expected added 'tag' column in schema_diff: {schema_diff:?}"));
        }
        if pr2_cli["diff_summary"]["row_diff"]["except_all_count"]
            .as_i64()
            .unwrap_or(0)
            <= 0
        {
            return Err(format!("expected non-zero EXCEPT ALL diff on PR #2: {pr2_cli}"));
        }

        // Approve and merge PR #2 via CLI --api-url
        let approved_cli = run_cli_remote(
            &bin,
            &base,
            cli_tmp.path(),
            &cli_db,
            &["--json", "pr", "approve", &pr2_id, "--approver", "qa-cli"],
        )
        .await;
        if !approved_cli["approvals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == "qa-cli")
        {
            return Err(format!("expected qa-cli in approvals: {approved_cli}"));
        }
        let merged_cli = run_cli_remote(
            &bin,
            &base,
            cli_tmp.path(),
            &cli_db,
            &["--json", "pr", "merge", &pr2_id],
        )
        .await;
        if merged_cli["status"] != "MERGED" {
            return Err(format!("expected MERGED status: {merged_cli}"));
        }

        // 3b. Open PR #3 and reject/close via POST /api/prs/{id}/close (verify branch dropped)
        let pr3_resp = http
            .post(format!("{base}/api/prs"))
            .json(&json!({
                "title": "Rejected candidate PR",
                "catalog_id": "site-a",
                "target": dst_fqn,
                "kind": "sql",
                "entrypoint": "query.sql",
                "code": "SELECT id, val * 99 AS val FROM {{raw}}",
                "version": "2.1.0-reject",
                "inputs": { "raw": raw_fqn },
                "signing_key_id": key_id
            }))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !pr3_resp.status().is_success() {
            return Err(format!("POST /api/prs v3 failed: {}", pr3_resp.text().await.unwrap()));
        }
        let pr3: Value = pr3_resp.json().await.map_err(|e| e.to_string())?;
        let pr3_id = pr3["id"].as_str().unwrap().to_string();
        let pr3_branch = pr3["branch_name"].as_str().unwrap().to_string();

        let close_resp = http
            .post(format!("{base}/api/prs/{pr3_id}/close"))
            .json(&json!({ "reject": true }))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !close_resp.status().is_success() {
            return Err(format!("close PR #3 failed: {}", close_resp.text().await.unwrap()));
        }
        let closed_pr3: Value = close_resp.json().await.unwrap();
        if closed_pr3["status"] != "REJECTED" {
            return Err(format!("expected REJECTED status on PR #3: {closed_pr3}"));
        }
        let tbl_after_close: Value = http
            .get(format!("{base}/api/catalogs/site-a/tables/{dst_fqn}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if tbl_after_close["refs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["name"].as_str() == Some(pr3_branch.as_str()))
        {
            return Err(format!("rejected PR #3 branch {pr3_branch} still present on {dst_fqn}"));
        }

        // 4. Evaluate Asset Health via POST /api/asset-health/evaluate
        let eval_resp = http
            .post(format!("{base}/api/asset-health/evaluate"))
            .json(&json!({ "catalog_id": "site-a" }))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !eval_resp.status().is_success() {
            return Err(format!(
                "POST /api/asset-health/evaluate failed: {}",
                eval_resp.text().await.unwrap()
            ));
        }
        let health: Value = eval_resp.json().await.unwrap();
        let assets = health["assets"].as_array().unwrap();
        if !assets.iter().any(|a| a["asset_fqn"] == dst_fqn) {
            return Err(format!("expected {dst_fqn} in evaluated asset health"));
        }
        if !assets.iter().any(|a| a["asset_fqn"] == "story.anomalies") {
            return Err("expected story.anomalies in evaluated asset health".into());
        }

        // 5. 1-commit revert via POST /api/catalogs/site-a/tables/{fqn}/revert
        let rev_resp = http
            .post(format!("{base}/api/catalogs/site-a/tables/{dst_fqn}/revert"))
            .json(&json!({
                "snapshot_id": snap_v1,
                "hold": true
            }))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !rev_resp.status().is_success() {
            return Err(format!("revert failed: {}", rev_resp.text().await.unwrap()));
        }
        let rev_json: Value = rev_resp.json().await.unwrap();
        if rev_json["reverted_to_snapshot_id"].as_str() != Some(snap_v1.as_str()) {
            return Err(format!("revert snapshot mismatch: {rev_json} vs {snap_v1}"));
        }
        if rev_json["hold"] != true {
            return Err(format!("expected hold=true after revert: {rev_json}"));
        }

        // Confirm table detail reflects reverted v1 snapshot, v1.0.0 manifest, and hold=true
        let tbl_after: Value = http
            .get(format!("{base}/api/catalogs/site-a/tables/{dst_fqn}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if tbl_after["current_snapshot_id"].as_str() != Some(snap_v1.as_str()) {
            return Err(format!(
                "expected current_snapshot_id={snap_v1} after revert, got {}",
                tbl_after["current_snapshot_id"]
            ));
        }
        if tbl_after["hold"] != true {
            return Err("expected hold=true on table detail after revert".into());
        }
        if tbl_after["active_manifest"]["version"] != "1.0.0" {
            return Err(format!(
                "expected reverted manifest version 1.0.0, got {}",
                tbl_after["active_manifest"]
            ));
        }

        Ok(())
    }
    .await;

    let _ = sail.release_session().await;
    drop(tmp);
    let cleanup_res = cleanup_ephemeral_namespace(&site_a, &ns).await;
    outcome.unwrap_or_else(|m| panic!("{m}"));
    cleanup_res.expect("cleanup ephemeral namespace on site-a");

    // Verify ephemeral namespace is removed
    let remaining: Vec<String> = site_a
        .list_namespaces()
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.join("."))
        .collect();
    assert!(
        !remaining.contains(&ns),
        "ephemeral namespace {ns} leaked after cleanup"
    );
}
