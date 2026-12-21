use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arrow::array::{Float64Array, Int64Array, StringArray};
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::RecordBatch;
use tempfile::TempDir;
use tokio::process::Command;

use iceage_core::bundle::Bundle;
use iceage_core::keyring::{sign_bundle, signing_key_from_hex, Keyring};
use iceage_core::IceAgeError;
use iceage_exec::git_repo::{diff_commits, list_commits, package_from_git};
use iceage_exec::polyglot::{execute_polyglot, PolyglotConfig, SandboxMode};
use iceage_exec::runner::{
    execute_bundle_on_branch, reproduce_snapshot, BuildBranchOptions, ExecContext,
};
use iceage_exec::sail::{batches_to_json_rows, CatalogBridge};
use iceage_exec::wasm_sandbox::execute_wasm;
use iceage_storage::iceberg::{find_code, scan_table};

use iceage_integration_tests::{
    cleanup_ephemeral_namespace, create_ephemeral_namespace, live_router, sail_client,
    site_a_client,
};

async fn git_exec(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .await
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test]
async fn live_sail_sql_query_except_all_and_jobs() {
    let sail = sail_client().await.expect("connect to live LakeSail");

    let jobs_count = sail.sail_jobs_count().await.expect("system.execution.jobs");
    assert!(jobs_count >= 0);

    // Read-only SQL queries on existing demo tables
    let rev_batches = sail
        .sql_query("SELECT COUNT(*) AS n FROM mart.daily_revenue")
        .await
        .expect("query mart.daily_revenue");
    let rev_rows = batches_to_json_rows(&rev_batches, 5);
    assert_eq!(rev_rows.len(), 1);
    let rev_count = rev_rows[0]["n"].as_i64().unwrap_or(0);
    assert!(rev_count > 0, "expected rows in mart.daily_revenue");

    // EXCEPT ALL self-diff must be 0
    let self_diff = sail
        .except_all_diff_count("SELECT * FROM story.anomalies", "SELECT * FROM story.anomalies")
        .await
        .expect("self except_all_diff_count");
    assert_eq!(self_diff, 0);

    // EXCEPT ALL between main and quarantined bad_18b1f6 branch
    let branch_diff = sail
        .sample_diff_rows(
            "SELECT * FROM story.anomalies.branch_bad_18b1f6",
            "SELECT * FROM story.anomalies",
            10,
        )
        .await
        .expect("sample_diff_rows story.anomalies vs bad_18b1f6");
    assert!(
        branch_diff.symmetric_diff_count > 0,
        "expected non-zero EXCEPT ALL diff between main and bad_18b1f6"
    );

    sail.release_session().await.expect("release session");
}

#[tokio::test]
async fn live_sail_sql_bundle_branch_gates_fast_forward_reproduce_and_cleanup() {
    let site_a = site_a_client();
    let router = live_router();
    let sail = sail_client().await.expect("connect to live LakeSail");
    let ns = create_ephemeral_namespace(&site_a)
        .await
        .expect("create ephemeral namespace");

    let outcome: Result<(), String> = async {
        let src_fqn = format!("{ns}.raw_items");
        let dst_fqn = format!("{ns}.curated_items");

        let bridge = CatalogBridge {
            catalog_id: "site-a",
            rest: &site_a,
            router: &router,
            sail: Some(&sail),
        };

        let schema = Arc::new(Schema::new(vec![
            Field::new("item_id", DataType::Int64, false),
            Field::new("category", DataType::Utf8, false),
            Field::new("amount", DataType::Float64, false),
        ]));
        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1, 2, 3])),
                Arc::new(StringArray::from(vec!["a", "b", "a"])),
                Arc::new(Float64Array::from(vec![10.0, 20.0, 30.0])),
            ],
        )
        .map_err(|e| e.to_string())?;

        bridge
            .write_arrow_to_branch(&src_fqn, None, &[batch], BTreeMap::new())
            .await
            .map_err(|e| format!("seed src_fqn failed: {e}"))?;

        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("live-exec-ci", "qa@iceage").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();

        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".to_string(),
            serde_json::to_vec(&serde_json::json!({
                "name": "curated_items",
                "version": "1.0.0",
                "kind": "sql",
                "target": dst_fqn,
                "entrypoint": "query.sql",
                "inputs": { "raw": src_fqn },
                "gates": [
                    { "check": "min_rows", "value": 2 },
                    { "check": "unique", "column": "category" },
                    { "check": "not_null", "column": "total_amount" }
                ]
            }))
            .unwrap(),
        );
        files.insert(
            "query.sql".to_string(),
            b"SELECT category, SUM(amount) AS total_amount FROM {{raw}} GROUP BY category"
                .to_vec(),
        );
        let bundle = Bundle::new(files).map_err(|e| e.to_string())?;
        let signed = sign_bundle(&bundle, &sk).map_err(|e| e.to_string())?;
        let payload = bundle.pack().map_err(|e| e.to_string())?;

        let ctx = ExecContext {
            catalog_id: "site-a",
            rest: &site_a,
            router: &router,
            sail: Some(&sail),
            keyring: &kr,
            plugins: None,
        };

        let opts = BuildBranchOptions {
            branch: "pr_exec".to_string(),
            require_active_signer: true,
            ..Default::default()
        };
        let res = execute_bundle_on_branch(&ctx, &payload, &signed, Some(&dst_fqn), &opts)
            .await
            .map_err(|e| format!("execute_bundle_on_branch failed: {e}"))?;
        assert_eq!(res.outputs.len(), 1);
        assert_eq!(res.outputs[0].rows, 2);
        assert!(res.outputs[0].gate_failures.is_empty());

        // Fast-forward main to pr_exec and drop pr_exec
        bridge
            .fast_forward_branch(&dst_fqn, "pr_exec", None)
            .await
            .map_err(|e| format!("fast_forward_branch failed: {e}"))?;
        bridge
            .drop_branch(&dst_fqn, "pr_exec")
            .await
            .map_err(|e| format!("drop_branch failed: {e}"))?;

        // Reproduce main snapshot bit-for-bit on LakeSail (0 EXCEPT ALL diffs)
        let (reproduced, diff) = reproduce_snapshot(&ctx, &dst_fqn, None, &PolyglotConfig::default())
            .await
            .map_err(|e| format!("reproduce_snapshot failed: {e}"))?;
        if !reproduced || diff.symmetric_diff_count != 0 {
            return Err(format!(
                "expected reproducible snapshot, got reproduced={reproduced} diff={diff:?}"
            ));
        }

        Ok(())
    }
    .await;

    let _ = sail.release_session().await;
    let cleanup_res = cleanup_ephemeral_namespace(&site_a, &ns).await;
    outcome.unwrap_or_else(|m| panic!("{m}"));
    cleanup_res.expect("cleanup ephemeral namespace");
}

#[tokio::test]
async fn wasm_anomaly_detector_executes_against_live_story_readings() {
    let wasm_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("transforms/anomaly_detector/transform.wasm");
    assert!(
        wasm_path.exists(),
        "missing anomaly_detector transform.wasm at {}",
        wasm_path.display()
    );
    let wasm_bytes = std::fs::read(&wasm_path).expect("read transform.wasm");

    let site_a = site_a_client();
    let router = live_router();
    let loaded = site_a
        .load_table_fqn("story.readings")
        .await
        .expect("load story.readings");
    let reading_batches = scan_table(&router, &loaded.metadata, Some("main"), Some(500))
        .await
        .expect("scan story.readings");
    assert!(!reading_batches.is_empty());

    let mut inputs = BTreeMap::new();
    inputs.insert("readings".to_string(), reading_batches);

    let out = execute_wasm(&wasm_bytes, &inputs, None).expect("execute anomaly_detector.wasm");
    let total_rows: usize = out.iter().map(|b| b.num_rows()).sum();
    assert!(total_rows > 0, "expected anomalies detected in story.readings");
    assert!(out[0].schema().field_with_name("z_score").is_ok());
}

#[tokio::test]
async fn polyglot_exec_runner_jsonl_and_fail_closed_sandbox() {
    let mut files = BTreeMap::new();
    files.insert(
        "manifest.json".to_string(),
        serde_json::to_vec(&serde_json::json!({
            "name": "py_norm",
            "version": "1.0.0",
            "kind": "exec",
            "runtime": "python",
            "protocol": "jsonl",
            "target": "iceage_test.py_norm",
            "entrypoint": "transform.py",
            "inputs": { "src": "iceage_test.src" },
            "output_schema": { "id": "int64", "doubled": "float64" }
        }))
        .unwrap(),
    );
    files.insert(
        "transform.py".to_string(),
        br#"import json, os, sys
in_path = os.path.join(os.environ["IN_DIR"], "src.jsonl")
with open(in_path, "r", encoding="utf-8") as f:
    for line in f:
        if not line.strip():
            continue
        row = json.loads(line)
        print(json.dumps({"id": int(row["id"]), "doubled": float(row["v"]) * 2.0}))
"#
        .to_vec(),
    );
    let bundle = Bundle::new(files).unwrap();

    let schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("v", DataType::Float64, false),
    ]));
    let batch = RecordBatch::try_new(
        schema,
        vec![
            Arc::new(Int64Array::from(vec![10, 20])),
            Arc::new(Float64Array::from(vec![1.5, 2.5])),
        ],
    )
    .unwrap();
    let mut inputs = BTreeMap::new();
    inputs.insert("src".to_string(), vec![batch]);

    // 1. Force dev_fallback explicitly and verify SandboxMode::DevFallback + warning
    let mut dev_cfg = PolyglotConfig::from_env(true);
    dev_cfg.force_dev_fallback = true;
    let res = execute_polyglot(&bundle, None, &inputs, &dev_cfg)
        .await
        .expect("python jsonl dev_fallback");
    assert_eq!(res.sandbox_mode, SandboxMode::DevFallback);
    assert!(
        res.warning
            .as_deref()
            .unwrap_or("")
            .contains("Unisolated dev fallback"),
        "expected explicit dev fallback warning"
    );
    let rows = batches_to_json_rows(&res.batches, 10);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"].as_i64(), Some(10));
    assert_eq!(rows[1]["doubled"].as_f64(), Some(5.0));

    // 2. When Docker command is unreachable and allow_dev_fallback == false, must fail closed
    let mut closed_cfg = PolyglotConfig::from_env(false);
    closed_cfg.docker_command = "nonexistent-docker-binary-for-test".to_string();
    closed_cfg.allow_dev_fallback = false;
    closed_cfg.force_dev_fallback = false;
    let err = execute_polyglot(&bundle, None, &inputs, &closed_cfg)
        .await
        .unwrap_err();
    assert!(
        matches!(err, IceAgeError::SandboxUnavailable(_)),
        "expected SandboxUnavailable, got {err:?}"
    );
}

#[tokio::test]
async fn local_git_repo_from_git_packaging_and_live_branch_provenance() {
    let tmp = TempDir::new().unwrap();
    let repo = tmp.path();

    git_exec(repo, &["init", "-b", "main"]).await;
    git_exec(repo, &["config", "user.name", "QA Engineer"]).await;
    git_exec(repo, &["config", "user.email", "qa@iceage.dev"]).await;

    let site_a = site_a_client();
    let router = live_router();
    let sail = sail_client().await.expect("connect to live LakeSail");
    let ns = create_ephemeral_namespace(&site_a)
        .await
        .expect("create ephemeral namespace");

    let outcome: Result<(), String> = async {
        let src_fqn = format!("{ns}.git_src");
        let dst_fqn = format!("{ns}.git_dst");

        let bridge = CatalogBridge {
            catalog_id: "site-a",
            rest: &site_a,
            router: &router,
            sail: Some(&sail),
        };
        let schema = Arc::new(Schema::new(vec![
            Field::new("k", DataType::Int64, false),
            Field::new("v", DataType::Int64, false),
        ]));
        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1, 2])),
                Arc::new(Int64Array::from(vec![100, 200])),
            ],
        )
        .unwrap();
        bridge
            .write_arrow_to_branch(&src_fqn, None, &[batch], BTreeMap::new())
            .await
            .map_err(|e| format!("seed git_src: {e}"))?;

        let sub = repo.join("transforms/demo");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            sub.join("manifest.json"),
            serde_json::to_vec(&serde_json::json!({
                "name": "git_demo",
                "version": "1.0.0",
                "kind": "sql",
                "target": dst_fqn,
                "entrypoint": "q.sql",
                "inputs": { "s": src_fqn }
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(sub.join("q.sql"), b"SELECT k, v FROM {{s}}").unwrap();
        git_exec(repo, &["add", "."]).await;
        git_exec(repo, &["commit", "-m", "v1 transform"]).await;

        std::fs::write(sub.join("q.sql"), b"SELECT k, v * 2 AS v2 FROM {{s}}").unwrap();
        git_exec(repo, &["add", "."]).await;
        git_exec(repo, &["commit", "-m", "v2 double value"]).await;

        let commits = list_commits(repo, Some("transforms/demo"), 10)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(commits.len(), 2);
        let diff = diff_commits(repo, &commits[1].sha, &commits[0].sha, Some("transforms/demo"))
            .await
            .map_err(|e| e.to_string())?;
        assert!(diff.contains("+SELECT k, v * 2 AS v2 FROM {{s}}"));

        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("git-ci", "qa@iceage.dev").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();

        let packaged = package_from_git(
            "local-qa-repo",
            repo,
            None,
            "HEAD",
            Some("transforms/demo"),
            &sk,
            Some(&kr),
            None,
        )
        .await
        .map_err(|e| format!("package_from_git failed: {e}"))?;
        assert!(!packaged.provenance.dirty);
        assert_eq!(packaged.provenance.commit_sha, commits[0].sha);

        let payload = packaged.bundle.pack().map_err(|e| e.to_string())?;
        let ctx = ExecContext {
            catalog_id: "site-a",
            rest: &site_a,
            router: &router,
            sail: Some(&sail),
            keyring: &kr,
            plugins: None,
        };
        let exec_res = execute_bundle_on_branch(
            &ctx,
            &payload,
            &packaged.signed_props,
            Some(&dst_fqn),
            &BuildBranchOptions {
                branch: "pr_from_git".to_string(),
                require_active_signer: true,
                ..Default::default()
            },
        )
        .await
        .map_err(|e| format!("execute_bundle_on_branch from git failed: {e}"))?;
        assert_eq!(exec_res.outputs[0].rows, 2);

        // Verify git provenance was persisted inside the Puffin blob on the branch snapshot
        let loaded = site_a.load_table_fqn(&dst_fqn).await.map_err(|e| e.to_string())?;
        let code = find_code(&router, &loaded.metadata, Some(exec_res.outputs[0].snapshot_id))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|r| r.message())?;
        let unpacked = Bundle::unpack(&code.payload).map_err(|e| e.to_string())?;
        let manifest = unpacked.manifest().map_err(|e| e.to_string())?;
        let git_meta = manifest
            .git
            .ok_or_else(|| "missing manifest.git in Puffin blob".to_string())?;
        assert_eq!(git_meta.commit_sha, commits[0].sha);
        assert_eq!(git_meta.subpath.as_deref(), Some("transforms/demo"));
        assert!(!git_meta.dirty);

        bridge
            .fast_forward_branch(&dst_fqn, "pr_from_git", None)
            .await
            .map_err(|e| e.to_string())?;
        bridge
            .drop_branch(&dst_fqn, "pr_from_git")
            .await
            .map_err(|e| e.to_string())?;

        let (repro, diff_res) =
            reproduce_snapshot(&ctx, &dst_fqn, None, &PolyglotConfig::default())
                .await
                .map_err(|e| format!("reproduce from git failed: {e}"))?;
        if !repro || diff_res.symmetric_diff_count != 0 {
            return Err(format!("expected 0 diffs on reproduce, got {diff_res:?}"));
        }

        Ok(())
    }
    .await;

    let _ = sail.release_session().await;
    let cleanup_res = cleanup_ephemeral_namespace(&site_a, &ns).await;
    outcome.unwrap_or_else(|m| panic!("{m}"));
    cleanup_res.expect("cleanup ephemeral namespace");
}
