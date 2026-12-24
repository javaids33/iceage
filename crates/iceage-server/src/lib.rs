pub mod assets;
pub mod auth;
pub mod background;
pub mod demo;
pub mod downstream_api;
pub mod error;
pub mod guard;
pub mod routes;
pub mod state;
pub mod watch_api;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use tokio::net::TcpListener;

use iceage_core::Result;

pub use background::{run_background_tick, spawn_background_loop, BackgroundHandle};
pub use routes::build_router;
pub use state::AppState;

pub async fn serve(
    bind: &str,
    data_dir: PathBuf,
    state_db: Option<PathBuf>,
    background_interval_secs: u64,
) -> Result<()> {
    let addr: SocketAddr = bind.parse().map_err(|e| {
        iceage_core::IceAgeError::InvalidInput(format!("invalid bind address {bind:?}: {e}"))
    })?;
    // Refuse dev_header auth on a network-reachable address unless explicitly opted in.
    let dev_auth_exposed = iceage_core::rbac::check_dev_auth_bind(
        iceage_core::rbac::AuthMode::from_env(),
        &addr,
        iceage_core::rbac::insecure_dev_auth_allowed_from_env(),
    )?;

    let mut state = AppState::init(data_dir, state_db)?;
    state.auth_config.dev_auth_network_exposed = dev_auth_exposed;
    // Transform processes must not outlive the server, and a hard kill must not leave staged
    // input rows on disk.
    let (bound, removed) = iceage_exec::child_procs::prepare_host(&state.polyglot);
    tracing::info!(
        children_die_with_server = bound,
        stale_exec_dirs_removed = removed,
        "transform process hygiene"
    );
    // Remove exec containers a previous run left behind (labelled, past their deadline).
    iceage_exec::polyglot::sweep_orphan_containers(&state.polyglot.docker_command).await;
    if dev_auth_exposed {
        warn_insecure_dev_auth(&addr);
    }
    let bg = if background_interval_secs > 0 {
        Some(spawn_background_loop(
            state.clone(),
            Duration::from_secs(background_interval_secs),
        ))
    } else {
        None
    };

    let mut app = build_router(state);
    if dev_auth_exposed {
        app = app.layer(axum::middleware::from_fn(
            warn_insecure_dev_auth_on_requests,
        ));
    }
    let listener = TcpListener::bind(addr).await?;
    tracing::info!("IceAge server listening on http://{addr}");

    let res = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await;

    if let Some(handle) = bg {
        handle.stop().await;
    }

    res.map_err(|e| iceage_core::IceAgeError::Http(format!("server error: {e}")))?;
    Ok(())
}

fn warn_insecure_dev_auth(addr: &SocketAddr) {
    tracing::warn!(
        "INSECURE: dev_header auth is reachable on {addr} because {}=1 is set. Anyone who can \
         reach this port can act as any user, including an admin, and can bypass the \
         independent-approver rule. Use this for local evaluation only; set \
         ICEAGE_AUTH_MODE=enforced for shared use.",
        iceage_core::rbac::ALLOW_INSECURE_DEV_AUTH_ENV
    );
}

/// Seconds between repeated "dev auth is exposed" warnings while requests keep arriving.
const INSECURE_DEV_AUTH_WARN_INTERVAL_SECS: u64 = 300;

static LAST_INSECURE_DEV_AUTH_WARN: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// True when a warning is due: the first call, then at most once per `interval` seconds.
fn rate_limited_warning_due(last: &std::sync::atomic::AtomicU64, now: u64, interval: u64) -> bool {
    use std::sync::atomic::Ordering;
    let prev = last.load(Ordering::Relaxed);
    if prev != 0 && now.saturating_sub(prev) < interval {
        return false;
    }
    last.compare_exchange(prev, now.max(1), Ordering::Relaxed, Ordering::Relaxed)
        .is_ok()
}

/// Repeats the startup warning when requests arrive, at most once every few minutes.
async fn warn_insecure_dev_auth_on_requests(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if rate_limited_warning_due(
        &LAST_INSECURE_DEV_AUTH_WARN,
        now,
        INSECURE_DEV_AUTH_WARN_INTERVAL_SECS,
    ) {
        tracing::warn!(
            method = %req.method(),
            path = %req.uri().path(),
            "INSECURE: serving a request with dev_header auth on a network-reachable address \
             ({}=1). Callers are not authenticated.",
            iceage_core::rbac::ALLOW_INSECURE_DEV_AUTH_ENV
        );
    }
    next.run(req).await
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("IceAge server received shutdown signal");
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Bytes;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use iceage_cicd::alerts::{AlertCategory, AlertSeverity, NewAlert};
    use std::process::Command as StdCommand;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tempfile::TempDir;

    #[test]
    fn insecure_dev_auth_request_warning_is_rate_limited() {
        let last = std::sync::atomic::AtomicU64::new(0);
        assert!(rate_limited_warning_due(&last, 1_000, 300));
        assert!(!rate_limited_warning_due(&last, 1_001, 300));
        assert!(!rate_limited_warning_due(&last, 1_299, 300));
        assert!(rate_limited_warning_due(&last, 1_300, 300));
    }

    #[tokio::test]
    async fn serve_refuses_dev_auth_on_non_loopback_bind() {
        // Only meaningful when the test environment has not opted in or switched modes.
        if std::env::var(iceage_core::rbac::ALLOW_INSECURE_DEV_AUTH_ENV).is_ok()
            || std::env::var("ICEAGE_AUTH_MODE").is_ok()
        {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let err = serve("0.0.0.0:0", tmp.path().to_path_buf(), None, 0)
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("refusing to start"), "{msg}");
        assert!(
            msg.contains(iceage_core::rbac::ALLOW_INSECURE_DEV_AUTH_ENV),
            "{msg}"
        );
    }

    async fn spawn_test_server() -> (String, AppState, TempDir) {
        let tmp = TempDir::new().unwrap();
        let state = AppState::init(tmp.path().to_path_buf(), None).unwrap();
        let app = build_router(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), state, tmp)
    }

    #[tokio::test]
    async fn healthz_and_spa_embedding_and_404_api() {
        let (base, _state, _tmp) = spawn_test_server().await;
        let client = reqwest::Client::new();

        let hz: serde_json::Value = client
            .get(format!("{base}/api/healthz"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(hz["status"], "ok");
        assert_eq!(hz["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(hz["catalogs_count"], 2);
        assert_eq!(hz["active_catalog"], "site-a");
        assert!(hz["runtimes"]["wasm"].as_bool().unwrap());

        // Root & SPA fallback return HTML 200
        let root_resp = client.get(format!("{base}/")).send().await.unwrap();
        assert_eq!(root_resp.status(), StatusCode::OK);
        let ct = root_resp
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(ct.contains("text/html"), "content-type={ct}");
        let html = root_resp.text().await.unwrap();
        assert!(html.contains("<html") || html.contains("<!doctype") || html.contains("<!DOCTYPE"));

        let spa_resp = client.get(format!("{base}/prs/42")).send().await.unwrap();
        assert_eq!(spa_resp.status(), StatusCode::OK);

        // Unknown /api/* route returns 404 JSON
        let missing_api = client
            .get(format!("{base}/api/does-not-exist"))
            .send()
            .await
            .unwrap();
        assert_eq!(missing_api.status(), StatusCode::NOT_FOUND);
        let err_json: serde_json::Value = missing_api.json().await.unwrap();
        assert_eq!(err_json["code"], "NOT_FOUND");
    }

    #[tokio::test]
    async fn keys_guardrails_hooks_and_secret_redaction_routes() {
        let (base, _state, _tmp) = spawn_test_server().await;
        let client = reqwest::Client::new();

        // Generate key -> rotate -> revoke -> trust
        let gen_resp = client
            .post(format!("{base}/api/keys"))
            .json(&serde_json::json!({
                "action": "generate",
                "label": "ci-prod",
                "owner": "platform"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(gen_resp.status(), StatusCode::OK);
        let gen_key: serde_json::Value = gen_resp.json().await.unwrap();
        let key_id = gen_key["key_id"].as_str().unwrap().to_string();
        assert_eq!(gen_key["status"], "ACTIVE");
        assert!(gen_key.get("private_key_hex").is_none());

        let rot_key: serde_json::Value = client
            .post(format!("{base}/api/keys/{key_id}/rotate"))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(rot_key["status"], "ACTIVE");
        assert_ne!(rot_key["key_id"], key_id);

        let rev_key: serde_json::Value = client
            .post(format!("{base}/api/keys/{key_id}/revoke"))
            .json(&serde_json::json!({ "reason": "rotated out" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(rev_key["status"], "REVOKED");

        let trust_resp = client
            .post(format!("{base}/api/keys/{key_id}/trust"))
            .json(&serde_json::json!({
                "public_key_hex": gen_key["public_key_hex"],
                "label": "historical-key",
                "status": "HISTORICAL_VERIFY_ONLY"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(trust_resp.status(), StatusCode::OK);
        let trusted: serde_json::Value = trust_resp.json().await.unwrap();
        assert_eq!(trusted["status"], "HISTORICAL_VERIFY_ONLY");

        // Guardrails GET & PUT
        let gr_list: Vec<serde_json::Value> = client
            .get(format!("{base}/api/guardrails"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(gr_list.len(), 1);
        assert_eq!(gr_list[0]["scope"], "global");

        let updated_gr: serde_json::Value = client
            .put(format!("{base}/api/guardrails"))
            .json(&serde_json::json!({
                "scope": "global",
                "require_signed_bundle": true,
                "require_active_signer": true,
                "require_gates_pass": true,
                "schema_change_policy": "block_breaking",
                "max_row_delta_percent": 15.0,
                "require_git_clean": true,
                "max_branch_age_hours": 12,
                "require_approvals": 1
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(updated_gr["schema_change_policy"], "block_breaking");
        assert_eq!(updated_gr["require_approvals"], 1);

        // Hooks CRUD
        let created_hook: serde_json::Value = client
            .post(format!("{base}/api/hooks"))
            .json(&serde_json::json!({
                "name": "pre-merge-lint",
                "point": "pre-merge",
                "scope": "global",
                "kind": "exec",
                "command_or_ref": "echo ok",
                "critical": true,
                "enabled": true,
                "timeout_sec": 15
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let hook_id = created_hook["id"].as_str().unwrap().to_string();

        let hooks: Vec<serde_json::Value> = client
            .get(format!("{base}/api/hooks"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(hooks.len(), 1);

        let del_hook = client
            .delete(format!("{base}/api/hooks/{hook_id}"))
            .send()
            .await
            .unwrap();
        assert_eq!(del_hook.status(), StatusCode::OK);

        // Storage routes mask credentials
        let route_resp: serde_json::Value = client
            .post(format!("{base}/api/storage-routes"))
            .json(&serde_json::json!({
                "name": "aws-prod",
                "scheme": "s3",
                "prefix": "s3://prod-bucket/",
                "provider": "aws_s3",
                "config": { "region": "us-east-1" },
                "credentials": { "access_key_id": "AKIA123", "secret_access_key": "topsecretvalue" }
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(route_resp["credentials_json"]["secret_access_key"], "***");

        // Error redaction check: invalid catalog ID or error message containing secret
        let bad_resp = client
            .post(format!(
                "{base}/api/catalogs/site-a/tables/bad;password=secret123/hold"
            ))
            .json(&serde_json::json!({ "hold": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
        let bad_text = bad_resp.text().await.unwrap();
        assert!(!bad_text.contains("secret123"), "secret leaked: {bad_text}");
    }

    #[tokio::test]
    async fn alerts_webhooks_plugins_and_git_repos_routes() {
        let (base, state, _tmp) = spawn_test_server().await;
        let client = reqwest::Client::new();

        // Emit alert & ack/resolve
        let alert = state
            .alerts
            .emit(NewAlert {
                severity: AlertSeverity::Warning,
                category: AlertCategory::Freshness,
                catalog_id: Some("site-a".into()),
                asset_fqn: Some("story.anomalies".into()),
                title: "SLA delay".into(),
                message: "Delay with Bearer secret_tok_999".into(),
                details_json: serde_json::json!({}),
            })
            .unwrap();
        assert!(!alert.message.contains("secret_tok_999"));

        let acked: serde_json::Value = client
            .post(format!("{base}/api/alerts/{}/ack", alert.id))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(acked["status"], "ACKED");

        let resolved: serde_json::Value = client
            .post(format!("{base}/api/alerts/{}/resolve", alert.id))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(resolved["status"], "RESOLVED");

        // Mock webhook target
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = hits.clone();
        let mock_app = Router::new().route(
            "/wh",
            post(move |_body: Bytes| {
                let h = hits_bg.clone();
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, "ok")
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let wh_addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, mock_app).await.unwrap();
        });

        let wh: serde_json::Value = client
            .post(format!("{base}/api/webhooks"))
            .json(&serde_json::json!({
                "name": "pager",
                "url": format!("http://{wh_addr}/wh"),
                "secret": "whsec_supersecret",
                "events": ["*"],
                "enabled": true
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(wh["secret"], "***");
        let wh_id = wh["id"].as_str().unwrap().to_string();

        let test_wh: serde_json::Value = client
            .post(format!("{base}/api/webhooks/{wh_id}/test"))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(test_wh["ok"], true);
        assert_eq!(test_wh["http_status"], 200);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Plugins discover + toggle + execute (if dbt-iceage plugin dir is present)
        let discovered: Vec<serde_json::Value> = client
            .post(format!("{base}/api/plugins/discover"))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if let Some(dbt) = discovered.iter().find(|p| p["id"] == "dbt-iceage") {
            assert_eq!(dbt["enabled"], true);
            let toggled: serde_json::Value = client
                .post(format!("{base}/api/plugins/dbt-iceage/toggle"))
                .json(&serde_json::json!({ "enabled": false }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(toggled["enabled"], false);
            let reenabled: serde_json::Value = client
                .post(format!("{base}/api/plugins/dbt-iceage/toggle"))
                .json(&serde_json::json!({ "enabled": true }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(reenabled["enabled"], true);
        }

        // Local Git repo connect -> commits -> diff -> delete
        let git_tmp = TempDir::new().unwrap();
        let repo_dir = git_tmp.path();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo_dir)
            .args(["init", "-b", "main"])
            .output()
            .unwrap();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo_dir)
            .args(["config", "user.name", "Test"])
            .output()
            .unwrap();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo_dir)
            .args(["config", "user.email", "test@iceage.dev"])
            .output()
            .unwrap();
        std::fs::write(repo_dir.join("q.sql"), b"SELECT 1").unwrap();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo_dir)
            .args(["add", "."])
            .output()
            .unwrap();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo_dir)
            .args(["commit", "-m", "c1"])
            .output()
            .unwrap();
        std::fs::write(repo_dir.join("q.sql"), b"SELECT 2").unwrap();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo_dir)
            .args(["add", "."])
            .output()
            .unwrap();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo_dir)
            .args(["commit", "-m", "c2"])
            .output()
            .unwrap();

        let repo_resp: serde_json::Value = client
            .post(format!("{base}/api/git-repos"))
            .json(&serde_json::json!({
                "name": "local-repo",
                "source_type": "local",
                "location": repo_dir.to_string_lossy().to_string(),
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let repo_id = repo_resp["id"].as_str().unwrap().to_string();

        let commits: Vec<serde_json::Value> = client
            .get(format!("{base}/api/git-repos/{repo_id}/commits"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(commits.len(), 2);

        let diff_res: serde_json::Value = client
            .get(format!(
                "{base}/api/git-repos/{repo_id}/diff?base={}&head={}",
                commits[1]["sha"].as_str().unwrap(),
                commits[0]["sha"].as_str().unwrap()
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(diff_res["diff"].as_str().unwrap().contains("+SELECT 2"));

        let del_repo = client
            .delete(format!("{base}/api/git-repos/{repo_id}"))
            .send()
            .await
            .unwrap();
        assert_eq!(del_repo.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn workflows_integrations_health_migrations_prs_and_sail_not_configured() {
        let (base, _state, _tmp) = spawn_test_server().await;
        let client = reqwest::Client::new();

        // Seeded default workflow exists
        let wfs: Vec<serde_json::Value> = client
            .get(format!("{base}/api/workflows"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(wfs.iter().any(|w| w["name"] == "iceage-data-ci"));
        let wf_id = wfs[0]["id"].as_str().unwrap().to_string();

        // Trigger manual workflow run
        let run: serde_json::Value = client
            .post(format!("{base}/api/workflows/{wf_id}/trigger"))
            .json(&serde_json::json!({ "catalog_id": "site-a" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(run["status"], "PASSED");
        let run_id = run["id"].as_str().unwrap().to_string();

        let run_detail: serde_json::Value = client
            .get(format!("{base}/api/workflow-runs/{run_id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(run_detail["steps"].as_array().unwrap().len() >= 5);

        // Integrations CRUD with source_uri -> uri_prefix normalization
        let integ: serde_json::Value = client
            .post(format!("{base}/api/integrations"))
            .json(&serde_json::json!({
                "name": "s3-orders",
                "connector_type": "object_store",
                "config": { "source_uri": "s3://warehouse/incoming/*.parquet", "format": "parquet" },
                "target_catalog_id": "site-a",
                "target_table": "raw.orders",
                "write_mode": "append"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(integ["config"]["uri_prefix"], "s3://warehouse/incoming/");
        assert_eq!(integ["config"]["glob"], "*.parquet");
        let integ_id = integ["id"].as_str().unwrap().to_string();
        let del_int = client
            .delete(format!("{base}/api/integrations/{integ_id}"))
            .send()
            .await
            .unwrap();
        assert_eq!(del_int.status(), StatusCode::OK);

        // Empty lists return valid JSON arrays/summaries
        let health: serde_json::Value = client
            .get(format!("{base}/api/asset-health"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(health["overall_score"], 100);

        let prs: Vec<serde_json::Value> = client
            .get(format!("{base}/api/prs"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(prs.is_empty());

        let migs: Vec<serde_json::Value> = client
            .get(format!("{base}/api/migrations"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(migs.is_empty());

        // site-b has sail_remote == None -> SQL preview returns 422 SAIL_NOT_CONFIGURED
        let sql_resp = client
            .post(format!(
                "{base}/api/catalogs/site-b/tables/iot.anomalies/sql"
            ))
            .json(&serde_json::json!({ "sql": "SELECT 1" }))
            .send()
            .await
            .unwrap();
        assert_eq!(sql_resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let sql_err: serde_json::Value = sql_resp.json().await.unwrap();
        assert_eq!(sql_err["code"], "SAIL_NOT_CONFIGURED");
    }

    #[tokio::test]
    async fn asset_health_catalog_filter_hooks_point_filter_and_close_pr_reason() {
        let (base, state, _tmp) = spawn_test_server().await;
        let client = reqwest::Client::new();

        // Seed asset health in site-a and site-b
        let now = chrono::Utc::now().to_rfc3339();
        state
            .db
            .insert_asset_health(&iceage_storage::db::AssetHealthRecord {
                id: "h-a".into(),
                catalog_id: "site-a".into(),
                asset_fqn: "story.anomalies".into(),
                asset_kind: "mv".into(),
                score: 90,
                freshness_score: 90,
                quality_score: 90,
                contract_score: 90,
                maintenance_score: 90,
                stale_branches_count: 0,
                unsigned_writes_count: 0,
                issues_json: serde_json::json!([]),
                checked_at: now.clone(),
            })
            .unwrap();
        state
            .db
            .insert_asset_health(&iceage_storage::db::AssetHealthRecord {
                id: "h-b".into(),
                catalog_id: "site-b".into(),
                asset_fqn: "iot.anomalies".into(),
                asset_kind: "mv".into(),
                score: 50,
                freshness_score: 50,
                quality_score: 50,
                contract_score: 50,
                maintenance_score: 50,
                stale_branches_count: 1,
                unsigned_writes_count: 0,
                issues_json: serde_json::json!([]),
                checked_at: now.clone(),
            })
            .unwrap();

        let site_b_health: serde_json::Value = client
            .get(format!("{base}/api/asset-health?catalog=site-b"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(site_b_health["total_assets"], 1);
        assert_eq!(site_b_health["overall_score"], 50);
        assert_eq!(site_b_health["assets"][0]["asset_fqn"], "iot.anomalies");

        // Hooks filter ?point=post-merge
        for (name, point) in [("pre", "pre-merge"), ("post", "post-merge")] {
            client
                .post(format!("{base}/api/hooks"))
                .json(&serde_json::json!({
                    "name": name,
                    "point": point,
                    "scope": "global",
                    "kind": "exec",
                    "command_or_ref": "echo ok",
                    "critical": true,
                    "enabled": true,
                    "timeout_sec": 10
                }))
                .send()
                .await
                .unwrap();
        }
        let post_hooks: Vec<serde_json::Value> = client
            .get(format!("{base}/api/hooks?point=post-merge"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(post_hooks.len(), 1);
        assert_eq!(post_hooks[0]["name"], "post");

        // Close PR with reject=true & reason
        let pr_rec = iceage_storage::db::PullRequestRecord {
            id: "pr-close-1".into(),
            number: 99,
            title: "Test PR".into(),
            description: String::new(),
            catalog_id: "site-a".into(),
            author: "tester".into(),
            status: "OPEN".into(),
            branch_name: "pr_99".into(),
            targets_json: serde_json::json!([]),
            base_snapshots_json: serde_json::json!({}),
            head_snapshots_json: serde_json::json!({}),
            bundle_sha256: "abc".into(),
            git_repo_id: None,
            git_ref: None,
            git_commit_sha: None,
            diff_summary_json: serde_json::json!({}),
            blast_radius_json: serde_json::json!({}),
            approvals_json: serde_json::json!([]),
            expires_at: None,
            created_at: now.clone(),
            updated_at: now,
            merged_at: None,
        };
        state.db.upsert_pull_request(&pr_rec).unwrap();

        let closed: serde_json::Value = client
            .post(format!("{base}/api/prs/pr-close-1/close"))
            .json(&serde_json::json!({ "reject": true, "reason": "Superseded by v2" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(closed["status"], "REJECTED");
        assert_eq!(closed["description"], "Superseded by v2");
    }

    fn seed_open_pr(state: &AppState, id: &str, author: &str) {
        let now = chrono::Utc::now().to_rfc3339();
        state
            .db
            .upsert_pull_request(&iceage_storage::db::PullRequestRecord {
                id: id.into(),
                number: 77,
                title: "t".into(),
                description: String::new(),
                catalog_id: "site-a".into(),
                author: author.into(),
                status: "OPEN".into(),
                branch_name: format!("pr/{id}"),
                targets_json: serde_json::json!([]),
                base_snapshots_json: serde_json::json!({}),
                head_snapshots_json: serde_json::json!({}),
                bundle_sha256: String::new(),
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                diff_summary_json: serde_json::json!({}),
                blast_radius_json: serde_json::json!({}),
                approvals_json: serde_json::json!([]),
                expires_at: None,
                created_at: now.clone(),
                updated_at: now,
                merged_at: None,
            })
            .unwrap();
    }

    #[tokio::test]
    async fn notice_route_stores_clipped_untrusted_text_and_merge_link_resolves_it() {
        let (base, state, _tmp) = spawn_test_server().await;
        let client = reqwest::Client::new();
        let long = "x".repeat(50_000);
        let resp = client
            .post(format!("{base}/api/notices"))
            .json(&serde_json::json!({
                "catalog_id": "site-a",
                "target_fqn": "mart.daily",
                "upstream": {
                    "instance": long,
                    "table": "raw.payments",
                    "pr": 42,
                    "url": "javascript:alert(1)"
                },
                "summary": long,
                "changes": [{"column": "amount", "change": "removed", "note": long}],
                "canary": {"ok": false, "build_error": long},
                "columns_used": {"payments": ["amount"]},
                "deadline": "2026-01-31"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let notice_id = resp.json::<serde_json::Value>().await.unwrap()["notice_id"]
            .as_str()
            .unwrap()
            .to_string();

        let alerts: Vec<serde_json::Value> = client
            .get(format!("{base}/api/alerts?status=OPEN"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let a = alerts.iter().find(|a| a["id"] == notice_id).unwrap();
        assert_eq!(a["category"], "upstream_change");
        assert_eq!(a["severity"], "warning");
        assert_eq!(a["asset_fqn"], "mart.daily");
        assert_eq!(a["title"], "Upstream change announced for mart.daily");
        assert!(a["message"].as_str().unwrap().chars().count() <= 1001);
        let d = &a["details"];
        assert!(d["upstream"]["instance"].as_str().unwrap().chars().count() <= 201);
        assert!(d["changes"][0]["note"].as_str().unwrap().chars().count() <= 1001);
        assert!(
            d["upstream"]["url"].is_null(),
            "only http(s) links are kept"
        );
        assert_eq!(d["upstream"]["pr"], 42);
        assert_eq!(d["columns_used"]["payments"][0], "amount");
        assert_eq!(d["deadline"], "2026-01-31");

        // Bad input is refused.
        for body in [
            serde_json::json!({"catalog_id": "site-a", "target_fqn": "x; DROP", "upstream": {"instance": "i", "table": "t"}}),
            serde_json::json!({"catalog_id": "nope", "target_fqn": "mart.daily", "upstream": {"instance": "i", "table": "t"}}),
        ] {
            let r = client
                .post(format!("{base}/api/notices"))
                .json(&body)
                .send()
                .await
                .unwrap();
            assert!(r.status().is_client_error(), "{body}: {}", r.status());
        }

        // A PR that names the notice resolves it when it merges (the merge handler calls this
        // after `merge_pr` succeeds); an unrelated open alert stays open.
        seed_open_pr(&state, "pr-fix", "alice@corp");
        let mut fix = state.db.get_pull_request("pr-fix").unwrap().unwrap();
        // A PR cannot answer a notice about a table it does not change.
        let err = iceage_cicd::input_pins::link_fixed_notices(
            &state.db,
            &fix,
            std::slice::from_ref(&notice_id),
        )
        .unwrap_err();
        assert!(err.to_string().contains("does not change"), "{err}");
        fix.targets_json = serde_json::json!(["mart.daily"]);
        iceage_cicd::input_pins::link_fixed_notices(
            &state.db,
            &fix,
            std::slice::from_ref(&notice_id),
        )
        .unwrap();
        let resolved =
            iceage_cicd::input_pins::resolve_fixed_notices(&state.db, &state.alerts, "pr-fix")
                .unwrap();
        assert_eq!(resolved, [notice_id.clone()]);
        let after: Vec<serde_json::Value> = client
            .get(format!("{base}/api/alerts?status=RESOLVED"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(after.iter().any(|a| a["id"] == notice_id));
    }

    #[tokio::test]
    async fn fixes_engineer_cannot_close_or_reject_others_pr() {
        let (base, state, _tmp) = spawn_test_server().await;
        let client = reqwest::Client::new();
        seed_open_pr(&state, "pr-others", "alice@corp");
        for body in [serde_json::json!({}), serde_json::json!({ "reject": true })] {
            let resp = client
                .post(format!("{base}/api/prs/pr-others/close"))
                .header("X-IceAge-Actor", "bob@corp")
                .header("X-IceAge-Role", "engineer")
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::FORBIDDEN);
            let err: serde_json::Value = resp.json().await.unwrap();
            assert_eq!(err["code"], "FORBIDDEN");
            let pr = state.db.get_pull_request("pr-others").unwrap().unwrap();
            assert_eq!(pr.status, "OPEN");
        }
        // An approver may close another user's PR.
        let resp = client
            .post(format!("{base}/api/prs/pr-others/close"))
            .header("X-IceAge-Actor", "carol@corp")
            .header("X-IceAge-Role", "approver")
            .json(&serde_json::json!({ "reject": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let pr = state.db.get_pull_request("pr-others").unwrap().unwrap();
        assert_eq!(pr.status, "REJECTED");
    }

    #[tokio::test]
    async fn fixes_engineer_can_close_own_pr() {
        let (base, state, _tmp) = spawn_test_server().await;
        let client = reqwest::Client::new();
        seed_open_pr(&state, "pr-own", "bob@corp");
        let resp = client
            .post(format!("{base}/api/prs/pr-own/close"))
            .header("X-IceAge-Actor", "bob@corp")
            .header("X-IceAge-Role", "engineer")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let pr = state.db.get_pull_request("pr-own").unwrap().unwrap();
        assert_eq!(pr.status, "CLOSED");
    }

    #[tokio::test]
    async fn enterprise_auth_rbac_audit_scheduler_channels_and_gitops_routes() {
        let (base, state, tmp) = spawn_test_server().await;
        let client = reqwest::Client::new();

        // 1. RBAC: viewer header rejected (403) on admin endpoints (create token, pause scheduler)
        let denied = client
            .post(format!("{base}/api/scheduler/pause"))
            .header("X-IceAge-Actor", "intern@corp")
            .header("X-IceAge-Role", "viewer")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);

        // 2. Create PAT token as admin -> authenticate via Bearer -> revoke -> 401
        let tok_resp: serde_json::Value = client
            .post(format!("{base}/api/auth/tokens"))
            .json(&serde_json::json!({
                "name": "ci-approver",
                "subject": "ci-bot@corp",
                "role": "approver",
                "expires_in_days": 30
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let raw_pat = tok_resp["token"].as_str().unwrap().to_string();
        let tok_id = tok_resp["id"].as_str().unwrap().to_string();
        assert!(raw_pat.starts_with("iceage_pat_"));

        let me: serde_json::Value = client
            .get(format!("{base}/api/auth/me"))
            .header("Authorization", format!("Bearer {raw_pat}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(me["subject"], "ci-bot@corp");
        assert_eq!(me["role"], "approver");
        assert_eq!(me["auth_method"], "pat");

        let rev = client
            .delete(format!("{base}/api/auth/tokens/{tok_id}"))
            .send()
            .await
            .unwrap();
        assert_eq!(rev.status(), StatusCode::OK);

        let after_rev = client
            .get(format!("{base}/api/auth/me"))
            .header("Authorization", format!("Bearer {raw_pat}"))
            .send()
            .await
            .unwrap();
        assert_eq!(after_rev.status(), StatusCode::UNAUTHORIZED);

        // 3. Scheduler pause/resume + status + healthz fields
        let paused: serde_json::Value = client
            .post(format!("{base}/api/scheduler/pause"))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(paused["paused"], true);
        let sched_st: serde_json::Value = client
            .get(format!("{base}/api/scheduler/status"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(sched_st["paused"], true);
        assert_eq!(sched_st["db_backend"], "sqlite");
        // The pause survives a restart (a new AppState on the same data dir).
        let restarted = AppState::init(tmp.path().to_path_buf(), None).unwrap();
        assert!(restarted.scheduler.is_paused());
        let resumed: serde_json::Value = client
            .post(format!("{base}/api/scheduler/resume"))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(resumed["paused"], false);
        let restarted = AppState::init(tmp.path().to_path_buf(), None).unwrap();
        assert!(!restarted.scheduler.is_paused());

        // 4. Register external HashiCorp Vault KMS key
        let mut kr = iceage_core::keyring::Keyring::default();
        let (k_gen, _) = kr.generate_key("tmp", "ops").unwrap();
        let ext_key: serde_json::Value = client
            .post(format!("{base}/api/keys"))
            .json(&serde_json::json!({
                "action": "register_external",
                "label": "vault-prod",
                "owner": "secops",
                "public_key_hex": k_gen.public_key_hex,
                "provider": "hashicorp_vault",
                "algorithm": "ed25519",
                "external_key_ref": "iceage-prod-ed25519",
                "provider_config": { "addr": "https://vault.internal:8200", "mount": "transit" }
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(ext_key["provider"], "hashicorp_vault");
        assert_eq!(ext_key["external_key_ref"], "iceage-prod-ed25519");

        // 5. LTS Release Channel CRUD + Consumer Heartbeat + Progress
        let ch: serde_json::Value = client
            .post(format!("{base}/api/channels"))
            .json(&serde_json::json!({
                "catalog_id": "site-a",
                "logical_asset": "mart.orders_revenue",
                "channel_name": "v1-lts",
                "channel_tier": "LTS",
                "backing_mode": "compat_view",
                "target_fqn": "mart.orders_revenue_v1_lts",
                "schema_version": "1.0.0",
                "sunset_at": "2027-06-01T00:00:00Z",
                "sunset_policy": "WARN_ONLY",
                "create_compat_view": false
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let ch_id = ch["id"].as_str().unwrap().to_string();

        let hb: serde_json::Value = client
            .post(format!("{base}/api/channels/{ch_id}/heartbeat"))
            .json(&serde_json::json!({
                "consumer_name": "looker:cfo_daily",
                "query_engine": "sail",
                "read_count": 42
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(hb["read_count_total"], 42);

        // 6. GitOps bundle + export to local repo branch + plan
        let git_tmp = TempDir::new().unwrap();
        let repo_dir = git_tmp.path();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo_dir)
            .args(["init", "-b", "main"])
            .output()
            .unwrap();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo_dir)
            .args(["config", "user.name", "Test"])
            .output()
            .unwrap();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo_dir)
            .args(["config", "user.email", "test@iceage.dev"])
            .output()
            .unwrap();
        std::fs::write(repo_dir.join("README.md"), b"gitops").unwrap();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo_dir)
            .args(["add", "."])
            .output()
            .unwrap();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo_dir)
            .args(["commit", "-m", "init"])
            .output()
            .unwrap();

        let repo_rec: serde_json::Value = client
            .post(format!("{base}/api/git-repos"))
            .json(&serde_json::json!({
                "name": "gitops-test",
                "source_type": "local",
                "location": repo_dir.to_string_lossy().to_string(),
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let repo_id = repo_rec["id"].as_str().unwrap().to_string();

        let exp: serde_json::Value = client
            .post(format!("{base}/api/gitops/export"))
            .json(&serde_json::json!({
                "repo_id": repo_id,
                "branch": "gitops-snap",
                "push": false
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(exp["branch"], "gitops-snap");
        assert!(exp["files_written"].as_u64().unwrap() >= 3);

        let plan: serde_json::Value = client
            .post(format!("{base}/api/gitops/plan"))
            .json(&serde_json::json!({
                "repo_id": repo_id,
                "branch": "gitops-snap"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(plan["summary"]["create"], 0);

        // 7. Tamper-evident Audit Chain has recorded mutations and verifies 100% valid!
        let events: Vec<serde_json::Value> = client
            .get(format!("{base}/api/audit-events"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            events.len() >= 5,
            "expected audit events, got {}",
            events.len()
        );

        let verify: serde_json::Value = client
            .get(format!("{base}/api/audit-events/verify"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(verify["valid"], true);
        assert!(state.db.verify_audit_chain().unwrap().valid);
    }
}
