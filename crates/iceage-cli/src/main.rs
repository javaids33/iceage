mod cli;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use clap::Parser;
use serde_json::{json, Value};

use iceage_cicd::alerts::UpsertWebhookRequest;
use iceage_cicd::channels::{CreateChannelRequest, HeartbeatRequest};
use iceage_cicd::guardrails::{
    compute_schema_diff, evaluate_guardrails, resolve_guardrail_for_target, upsert_guardrail,
    GuardrailEvalInput, SchemaDiff, TargetGuardrailInput, UpsertGuardrailRequest,
};
use iceage_cicd::hooks::{HookContext, UpsertHookRequest};
use iceage_cicd::migrations::CreateMigrationRequest;
use iceage_cicd::pr::{
    approve_pr, close_pr, merge_pr, open_ab_trial, open_pr, revert_table, CicdContext,
    OpenPrRequest, PrDiffSummary,
};
use iceage_cicd::workflows::WorkflowBundleContext;
use iceage_core::bundle::Bundle;
use iceage_core::keyring::{sign_bundle, KeyStatus};
use iceage_core::plugin::{PluginActionRequest, PluginExecutor};
use iceage_core::security::{redact_secrets, validate_identifier};
use iceage_exec::git_repo::{list_commits, package_from_git, sync_repo};
use iceage_exec::runner::{execute_bundle_on_branch, BuildBranchOptions, ExecContext};
use iceage_exec::sail::arrow_diff_rows;
use iceage_ops::gitops::{
    apply_gitops_import, export_deployment_snapshot, export_to_git_branch_at,
    load_bundle_from_git_branch, plan_gitops_import,
};
use iceage_ops::health::{
    evaluate_catalog_health, list_latest_health, summarize_health, HealthEvalContext,
};
use iceage_ops::integrations::{
    list_integration_runs, list_integrations, run_integration, upsert_integration,
    IntegrationExecContext, UpsertIntegrationRequest,
};
use iceage_ops::plugin_conformance::{run_conformance, ConformanceOptions};
use iceage_ops::plugin_install::{generate_publisher_key, pack_plugin, AuditActor, InstallOptions};
use iceage_server::AppState;
use iceage_storage::dag::reconstruct_table_dag;
use iceage_storage::iceberg::{find_code, scan_table};

use cli::{
    AlertCommands, AuditCommands, ChannelCommands, Cli, Commands, DemoCommands, DiffArgs,
    GitopsCommands, GuardrailCommands, HealthArgs, HookCommands, IntegrationCommands, KeyCommands,
    LogArgs, MigrateCommands, PluginCommands, PrCommands, RevertArgs, RunArgs, SyncArgs,
};

fn build_env_filter(json_mode: bool) -> tracing_subscriber::EnvFilter {
    if json_mode {
        tracing_subscriber::EnvFilter::new("error")
    } else {
        tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"))
    }
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(build_env_filter(cli.json))
        .with_target(false)
        .init();

    if let Err(err) = run_cli(cli).await {
        eprintln!("error: {}", redact_secrets(&err.to_string()));
        std::process::exit(1);
    }
}

fn resolve_data_dir(state_db: Option<&Path>) -> PathBuf {
    if let Ok(d) = std::env::var("ICEAGE_DATA_DIR") {
        if !d.trim().is_empty() {
            return PathBuf::from(d);
        }
    }
    if let Some(db) = state_db {
        if let Some(p) = db.parent() {
            if p.file_name().and_then(|s| s.to_str()) == Some(".iceage") {
                if let Some(root) = p.parent() {
                    if !root.as_os_str().is_empty() {
                        return root.to_path_buf();
                    }
                }
            }
            if !p.as_os_str().is_empty() {
                return p.to_path_buf();
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn print_out(json_mode: bool, val: &Value, human: impl FnOnce()) {
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(val).unwrap_or_else(|_| "{}".into())
        );
    } else {
        human();
    }
}

fn parse_git_spec(spec: &str) -> Result<(String, String)> {
    spec.split_once(':')
        .map(|(r, g)| (r.trim().to_string(), g.trim().to_string()))
        .filter(|(r, g)| !r.is_empty() && !g.is_empty())
        .ok_or_else(|| anyhow!("--from-git must have format <repo_id_or_name>:<git_ref>"))
}

struct ApiClient {
    base: String,
    token: Option<String>,
    http: reqwest::Client,
}

impl ApiClient {
    fn new(base: &str, token: Option<&str>) -> Self {
        Self {
            base: base.trim_end_matches('/').to_string(),
            token: token
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            http: reqwest::Client::new(),
        }
    }

    fn attach_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(ref tok) = self.token {
            req.header("Authorization", format!("Bearer {tok}"))
        } else {
            req
        }
    }

    async fn get(&self, path: &str) -> Result<Value> {
        let resp = self
            .attach_auth(self.http.get(format!("{}{path}", self.base)))
            .send()
            .await?;
        self.decode_resp(resp).await
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value> {
        let resp = self
            .attach_auth(self.http.post(format!("{}{path}", self.base)).json(&body))
            .send()
            .await?;
        self.decode_resp(resp).await
    }

    async fn put(&self, path: &str, body: Value) -> Result<Value> {
        let resp = self
            .attach_auth(self.http.put(format!("{}{path}", self.base)).json(&body))
            .send()
            .await?;
        self.decode_resp(resp).await
    }

    async fn del(&self, path: &str) -> Result<Value> {
        let resp = self
            .attach_auth(self.http.delete(format!("{}{path}", self.base)))
            .send()
            .await?;
        self.decode_resp(resp).await
    }

    async fn decode_resp(&self, resp: reqwest::Response) -> Result<Value> {
        let status = resp.status();
        let text = resp.text().await?;
        let val: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
        if !status.is_success() {
            let msg = val.get("error").and_then(|v| v.as_str()).unwrap_or(&text);
            bail!("HTTP {}: {}", status.as_u16(), msg);
        }
        Ok(val)
    }
}

async fn run_cli(cli: Cli) -> Result<()> {
    let data_dir = resolve_data_dir(cli.state_db.as_deref());

    if let Commands::Serve(args) = cli.command {
        iceage_server::serve(&args.bind, data_dir, cli.state_db, args.bg_interval)
            .await
            .map_err(|e| anyhow!(e))?;
        return Ok(());
    }

    if let Some(ref api_url) = cli.api_url {
        let api = ApiClient::new(api_url, cli.token.as_deref());
        if run_remote(&api, &cli).await? {
            return Ok(());
        }
    }

    let state = AppState::init(data_dir, cli.state_db.clone())?;
    run_local(&state, &cli).await
}

#[allow(clippy::too_many_arguments)]
fn merge_guardrail_payload(
    existing_list: &[Value],
    scope: &str,
    require_signed: Option<bool>,
    require_active_signer: Option<bool>,
    require_gates: Option<bool>,
    schema_policy: Option<&str>,
    max_row_delta: Option<f64>,
    require_git_clean: Option<bool>,
    max_branch_age: Option<i64>,
    require_approvals: Option<i64>,
    require_independent_approver: Option<bool>,
) -> Value {
    let base = existing_list
        .iter()
        .find(|g| g.get("scope").and_then(|v| v.as_str()) == Some(scope))
        .or_else(|| {
            existing_list
                .iter()
                .find(|g| g.get("scope").and_then(|v| v.as_str()) == Some("global"))
        });

    let cur_signed = base
        .and_then(|g| g.get("require_signed_bundle"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let cur_active = base
        .and_then(|g| g.get("require_active_signer"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let cur_gates = base
        .and_then(|g| g.get("require_gates_pass"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let cur_schema = base
        .and_then(|g| g.get("schema_change_policy"))
        .and_then(|v| v.as_str())
        .unwrap_or("require_approval");
    let cur_delta = base
        .and_then(|g| g.get("max_row_delta_percent"))
        .and_then(|v| v.as_f64());
    let cur_git_clean = base
        .and_then(|g| g.get("require_git_clean"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let cur_branch_age = base
        .and_then(|g| g.get("max_branch_age_hours"))
        .and_then(|v| v.as_i64())
        .unwrap_or(24);
    let cur_approvals = base
        .and_then(|g| g.get("require_approvals"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let cur_independent = base
        .and_then(|g| g.get("require_independent_approver"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    json!({
        "scope": scope,
        "require_signed_bundle": require_signed.unwrap_or(cur_signed),
        "require_active_signer": require_active_signer.unwrap_or(cur_active),
        "require_gates_pass": require_gates.unwrap_or(cur_gates),
        "schema_change_policy": schema_policy.unwrap_or(cur_schema),
        "max_row_delta_percent": max_row_delta.or(cur_delta),
        "require_git_clean": require_git_clean.unwrap_or(cur_git_clean),
        "max_branch_age_hours": max_branch_age.unwrap_or(cur_branch_age),
        "require_approvals": require_approvals.unwrap_or(cur_approvals),
        "require_independent_approver": require_independent_approver.unwrap_or(cur_independent),
    })
}

fn count_open_prs(prs: &[Value]) -> usize {
    prs.iter()
        .filter(|p| {
            !matches!(
                p.get("status").and_then(|v| v.as_str()).unwrap_or(""),
                "MERGED" | "CLOSED" | "REJECTED"
            )
        })
        .count()
}

/// Handles commands directly against remote `iceage serve` HTTP API when `--api-url` is provided.
/// Returns `Ok(true)` if handled remotely, `Ok(false)` to fall back to local execution.
async fn run_remote(api: &ApiClient, cli: &Cli) -> Result<bool> {
    let cat = &cli.catalog;
    match &cli.command {
        Commands::Status => {
            let hz = api.get("/api/healthz").await?;
            let cats = api.get("/api/catalogs").await?;
            let routes = api.get("/api/storage-routes").await?;
            let prs = api.get("/api/prs").await?;
            let alerts = api.get("/api/alerts?status=OPEN").await?;
            let health = api.get(&format!("/api/asset-health?catalog={cat}")).await?;
            let tree = api.get(&format!("/api/catalogs/{cat}/tree")).await.ok();

            let mut tables_count = 0usize;
            let mut held_tables = Vec::new();
            if let Some(ref t) = tree {
                for ns in t["namespaces"].as_array().into_iter().flatten() {
                    for asset in ns["assets"].as_array().into_iter().flatten() {
                        tables_count += 1;
                        if asset["hold"].as_bool().unwrap_or(false) {
                            if let Some(fqn) = asset["fqn"].as_str() {
                                held_tables.push(fqn.to_string());
                            }
                        }
                    }
                }
            }
            let open_prs_count = count_open_prs(prs.as_array().map(Vec::as_slice).unwrap_or(&[]));
            let open_alerts_count = alerts.as_array().map(|a| a.len()).unwrap_or(0);
            let catalogs_count = cats.as_array().map(|a| a.len()).unwrap_or(0);
            let routes_count = routes.as_array().map(|a| a.len()).unwrap_or(0);
            let health_score = health["overall_score"].as_i64().unwrap_or(100);

            let out = json!({
                "catalog": cat,
                "catalogs_count": catalogs_count,
                "storage_routes_count": routes_count,
                "tables_count": tables_count,
                "held_tables": held_tables,
                "open_prs_count": open_prs_count,
                "open_alerts_count": open_alerts_count,
                "health_score": health_score,
                "healthz": hz,
                "catalogs": cats,
            });
            print_out(cli.json, &out, || {
                println!(
                    "IceAge Status (remote API) | catalog={} | sail_reachable={} | tables={} | open_prs={} | open_alerts={} | health={}/100",
                    cat,
                    hz["sail_reachable"].as_bool().unwrap_or(false),
                    tables_count,
                    open_prs_count,
                    open_alerts_count,
                    health_score,
                );
                if let Some(arr) = cats.as_array() {
                    println!("Catalogs ({}):", arr.len());
                    for c in arr {
                        println!(
                            "  - {} ({}) warehouse={}",
                            c["id"].as_str().unwrap_or(""),
                            c["uri"].as_str().unwrap_or(""),
                            c["warehouse"].as_str().unwrap_or("")
                        );
                    }
                }
            });
            Ok(true)
        }
        Commands::Log(args) => {
            let query = if args.with_git { "?with_git=true" } else { "" };
            let detail = api
                .get(&format!(
                    "/api/catalogs/{cat}/tables/{}{query}",
                    args.table_fqn
                ))
                .await?;
            let git_commits = detail
                .get("git_commits")
                .cloned()
                .unwrap_or_else(|| json!([]));
            let out = json!({
                "catalog_id": cat,
                "dag": {
                    "fqn": detail["fqn"],
                    "location": detail["location"],
                    "held": detail["hold"],
                    "main_snapshot_id": detail["current_snapshot_id"],
                    "nodes": detail["snapshots"],
                },
                "git_provenance": detail["git_provenance"],
                "git_commits": git_commits,
            });
            print_out(cli.json, &out, || {
                println!(
                    "Commit Log for {}.{} (hold={})",
                    cat,
                    args.table_fqn,
                    detail["hold"].as_bool().unwrap_or(false)
                );
                if let Some(snaps) = detail["snapshots"].as_array() {
                    for s in snaps.iter().rev().take(args.limit) {
                        println!(
                            "  * {} | op={} | refs={} | code={} | signer={}",
                            s["snapshot_id"].as_str().unwrap_or(""),
                            s["operation"].as_str().unwrap_or(""),
                            s["refs"]
                                .as_array()
                                .map(|r| r
                                    .iter()
                                    .filter_map(|v| v.as_str())
                                    .collect::<Vec<_>>()
                                    .join(","))
                                .filter(|r| !r.is_empty())
                                .unwrap_or_else(|| "-".into()),
                            s["code_status"].as_str().unwrap_or(""),
                            s["signer"].as_str().unwrap_or("-"),
                        );
                    }
                }
                if let Some(gcs) = git_commits.as_array() {
                    if !gcs.is_empty() {
                        println!("Linked Git Commits:");
                        for gc in gcs {
                            println!(
                                "  [{}] {} - {} ({})",
                                gc["short_sha"].as_str().unwrap_or(""),
                                gc["timestamp"].as_str().unwrap_or(""),
                                gc["message"].as_str().unwrap_or(""),
                                gc["author"].as_str().unwrap_or("")
                            );
                        }
                    }
                }
            });
            Ok(true)
        }
        Commands::Pr { action } => match action {
            PrCommands::List { status } => {
                let prs = api.get("/api/prs").await?;
                let filtered: Vec<Value> = prs
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|p| {
                        status
                            .as_deref()
                            .map(|st| p["status"].as_str().unwrap_or("").eq_ignore_ascii_case(st))
                            .unwrap_or(true)
                    })
                    .collect();
                let v = Value::Array(filtered.clone());
                print_out(cli.json, &v, || {
                    for p in &filtered {
                        println!(
                            "#{} [{}] {} ({})",
                            p["number"],
                            p["status"].as_str().unwrap_or(""),
                            p["title"].as_str().unwrap_or(""),
                            p["branch_name"].as_str().unwrap_or("")
                        );
                    }
                });
                Ok(true)
            }
            PrCommands::Show { id } => {
                let pr = api.get(&format!("/api/prs/{id}")).await?;
                print_out(cli.json, &pr, || {
                    println!(
                        "PR #{} [{}] {}\nBranch: {} | Targets: {}\nApprovals: {}",
                        pr["number"],
                        pr["status"].as_str().unwrap_or(""),
                        pr["title"].as_str().unwrap_or(""),
                        pr["branch_name"].as_str().unwrap_or(""),
                        pr["targets"],
                        pr["approvals"],
                    );
                });
                Ok(true)
            }
            PrCommands::Approve { id, approver } => {
                let pr = api
                    .post(
                        &format!("/api/prs/{id}/approve"),
                        json!({ "approver": approver }),
                    )
                    .await?;
                print_out(cli.json, &pr, || {
                    println!(
                        "Approved PR #{} [{}]",
                        pr["number"],
                        pr["status"].as_str().unwrap_or("")
                    );
                });
                Ok(true)
            }
            PrCommands::Merge { id } => {
                let pr = api.post(&format!("/api/prs/{id}/merge"), json!({})).await?;
                print_out(cli.json, &pr, || {
                    println!("Merged PR #{} -> main", pr["number"]);
                });
                Ok(true)
            }
            PrCommands::UpdateBranch { id } | PrCommands::Recheck { id } => {
                let action = if matches!(action, PrCommands::Recheck { .. }) {
                    "recheck"
                } else {
                    "update-branch"
                };
                let pr = api
                    .post(&format!("/api/prs/{id}/{action}"), json!({}))
                    .await?;
                print_out(cli.json, &pr, || {
                    println!(
                        "Rebuilt PR #{} on current main [{}]",
                        pr["number"],
                        pr["status"].as_str().unwrap_or("unknown")
                    );
                });
                Ok(true)
            }
            PrCommands::Close { id, reject } => {
                let pr = api
                    .post(&format!("/api/prs/{id}/close"), json!({ "reject": reject }))
                    .await?;
                print_out(cli.json, &pr, || {
                    println!(
                        "Closed PR #{} [{}]",
                        pr["number"],
                        pr["status"].as_str().unwrap_or("")
                    );
                });
                Ok(true)
            }
            PrCommands::Open(args) => {
                if let Some(ref fg) = args.from_git {
                    let (repo, git_ref) = parse_git_spec(fg)?;
                    let pr = api
                        .post(
                            &format!("/api/git-repos/{repo}/open-pr"),
                            json!({
                                "git_ref": git_ref,
                                "subpath": args.subpath,
                                "catalog_id": cat,
                                "target": args.target,
                                "branch_name": args.branch,
                                "title": args.title,
                                "description": args.description,
                                "author": args.author,
                                "check_reproduces": args.check_reproduces,
                                "signing_key_id": args.signing_key,
                            }),
                        )
                        .await?;
                    print_out(cli.json, &pr, || {
                        println!("Opened PR #{} from Git", pr["number"]);
                    });
                    return Ok(true);
                }
                if args.bundle.is_some() {
                    return Ok(false);
                }
                let target = args
                    .target
                    .as_deref()
                    .ok_or_else(|| anyhow!("--target is required for inline PR"))?;
                let pr = api
                    .post(
                        "/api/prs",
                        json!({
                            "title": args.title,
                            "description": args.description,
                            "catalog_id": cat,
                            "target": target,
                            "branch_name": args.branch,
                            "author": args.author,
                            "kind": args.kind,
                            "runtime": args.runtime,
                            "entrypoint": args.entrypoint,
                            "code": args.code,
                            "version": args.version,
                            "check_reproduces": args.check_reproduces,
                            "signing_key_id": args.signing_key,
                        }),
                    )
                    .await?;
                print_out(cli.json, &pr, || {
                    println!(
                        "Opened PR #{} [{}]",
                        pr["number"],
                        pr["status"].as_str().unwrap_or("")
                    );
                });
                Ok(true)
            }
            PrCommands::Ab(_) => Ok(false),
        },
        Commands::Revert(args) => {
            let fqn = args.table_fqn.as_deref().unwrap_or("_group_");
            let hold = !args.no_hold && args.hold;
            let res = api
                .post(
                    &format!("/api/catalogs/{cat}/tables/{fqn}/revert"),
                    json!({
                        "snapshot_id": args.snapshot.map(|s| s.to_string()),
                        "run_id": args.run,
                        "hold": hold,
                    }),
                )
                .await?;
            print_out(cli.json, &res, || {
                println!(
                    "Reverted {} to snapshot {} (hold={})",
                    res["fqn"].as_str().unwrap_or(fqn),
                    res["reverted_to_snapshot_id"].as_str().unwrap_or(""),
                    res["hold"].as_bool().unwrap_or(hold),
                );
            });
            Ok(true)
        }
        Commands::Migrate { action } => match action {
            MigrateCommands::List => {
                let list = api.get("/api/migrations").await?;
                print_out(cli.json, &list, || {
                    for m in list.as_array().into_iter().flatten() {
                        println!(
                            "{} [{}] {} -> {} (mode={})",
                            m["name"].as_str().unwrap_or(""),
                            m["status"].as_str().unwrap_or(""),
                            m["v1_table"].as_str().unwrap_or(""),
                            m["v2_table"].as_str().unwrap_or(""),
                            m["mode"].as_str().unwrap_or(""),
                        );
                    }
                });
                Ok(true)
            }
            MigrateCommands::Create {
                name,
                v1,
                v2,
                compat_view,
                mode,
                sunset,
                notes,
            } => {
                let m = api
                    .post(
                        "/api/migrations",
                        json!({
                            "name": name,
                            "catalog_id": cat,
                            "v1_table": v1,
                            "v2_table": v2,
                            "compat_view": compat_view,
                            "mode": mode,
                            "sunset_at": sunset,
                            "notes": notes,
                        }),
                    )
                    .await?;
                print_out(cli.json, &m, || {
                    println!(
                        "Created migration '{}' [{}]",
                        m["name"].as_str().unwrap_or(""),
                        m["status"].as_str().unwrap_or("")
                    );
                });
                Ok(true)
            }
            MigrateCommands::Advance { id, status } => {
                let m = api
                    .post(
                        &format!("/api/migrations/{id}/advance"),
                        json!({ "status": status }),
                    )
                    .await?;
                print_out(cli.json, &m, || {
                    println!(
                        "Advanced migration '{}' -> {}",
                        m["name"].as_str().unwrap_or(""),
                        m["status"].as_str().unwrap_or("")
                    );
                });
                Ok(true)
            }
            MigrateCommands::Retire { id } => {
                let m = api
                    .post(&format!("/api/migrations/{id}/retire"), json!({}))
                    .await?;
                print_out(cli.json, &m, || {
                    println!(
                        "Retired migration '{}' -> {}",
                        m["name"].as_str().unwrap_or(""),
                        m["status"].as_str().unwrap_or("")
                    );
                });
                Ok(true)
            }
        },
        Commands::Integrations { action } => match action {
            IntegrationCommands::List => {
                let list = api.get("/api/integrations").await?;
                print_out(cli.json, &list, || {
                    for i in list.as_array().into_iter().flatten() {
                        println!(
                            "{} ({}) -> {}.{}",
                            i["name"].as_str().unwrap_or(""),
                            i["connector_type"].as_str().unwrap_or(""),
                            i["target_catalog_id"].as_str().unwrap_or(""),
                            i["target_table"].as_str().unwrap_or(""),
                        );
                    }
                });
                Ok(true)
            }
            IntegrationCommands::Add {
                name,
                connector,
                target,
                config,
                credentials,
                write_mode,
                schedule,
                no_downstream,
            } => {
                let cfg: Value = serde_json::from_str(config)?;
                let creds: Value = serde_json::from_str(credentials)?;
                let created = api
                    .post(
                        "/api/integrations",
                        json!({
                            "name": name,
                            "connector_type": connector,
                            "config": cfg,
                            "credentials": creds,
                            "target_catalog_id": cat,
                            "target_table": target,
                            "write_mode": write_mode,
                            "schedule": schedule,
                            "trigger_downstream": !no_downstream,
                        }),
                    )
                    .await?;
                print_out(cli.json, &created, || {
                    println!(
                        "Saved integration '{}'",
                        created["name"].as_str().unwrap_or("")
                    );
                });
                Ok(true)
            }
            IntegrationCommands::Run { id } => {
                let run = api
                    .post(&format!("/api/integrations/{id}/run"), json!({}))
                    .await?;
                print_out(cli.json, &run, || {
                    println!(
                        "Integration run {} [{}] rows={}",
                        run["id"].as_str().unwrap_or(""),
                        run["status"].as_str().unwrap_or(""),
                        run["rows_ingested"].as_i64().unwrap_or(0)
                    );
                });
                Ok(true)
            }
            IntegrationCommands::History { id } => {
                let runs = api.get(&format!("/api/integrations/{id}/runs")).await?;
                print_out(cli.json, &runs, || {
                    for r in runs.as_array().into_iter().flatten() {
                        println!(
                            "{} [{}] rows={} started={}",
                            r["id"].as_str().unwrap_or(""),
                            r["status"].as_str().unwrap_or(""),
                            r["rows_ingested"],
                            r["started_at"].as_str().unwrap_or(""),
                        );
                    }
                });
                Ok(true)
            }
        },
        Commands::Sync(args) => {
            if let Some(ref id) = args.integration {
                let run = api
                    .post(&format!("/api/integrations/{id}/run"), json!({}))
                    .await?;
                print_out(cli.json, &run, || {
                    println!(
                        "Synced '{}' [{}] rows={}",
                        id,
                        run["status"].as_str().unwrap_or(""),
                        run["rows_ingested"]
                    );
                });
            } else {
                let list = api.get("/api/integrations").await?;
                let mut results = Vec::new();
                for i in list.as_array().into_iter().flatten() {
                    if i["enabled"].as_bool().unwrap_or(true) {
                        if let Some(id) = i["id"].as_str() {
                            results.push(
                                api.post(&format!("/api/integrations/{id}/run"), json!({}))
                                    .await?,
                            );
                        }
                    }
                }
                let val = Value::Array(results);
                print_out(cli.json, &val, || {
                    println!(
                        "Synced {} integration(s)",
                        val.as_array().map(|a| a.len()).unwrap_or(0)
                    );
                });
            }
            Ok(true)
        }
        Commands::Health(args) => {
            let res = if args.eval {
                api.post("/api/asset-health/evaluate", json!({ "catalog_id": cat }))
                    .await?
            } else if let Some(ref fqn) = args.table_fqn {
                api.get(&format!("/api/asset-health/{fqn}")).await?
            } else {
                api.get(&format!("/api/asset-health?catalog={cat}")).await?
            };
            print_out(cli.json, &res, || {
                if let Some(score) = res.get("overall_score").and_then(|v| v.as_i64()) {
                    println!(
                        "Catalog {} Asset Health: {}/100 (total={}, healthy={}, warning={}, critical={})",
                        cat,
                        score,
                        res["total_assets"],
                        res["healthy_count"],
                        res["warning_count"],
                        res["critical_count"],
                    );
                } else {
                    println!(
                        "{}.{} score={}/100 (fresh={} qual={} contract={} maint={})",
                        res["catalog_id"].as_str().unwrap_or(cat),
                        res["asset_fqn"].as_str().unwrap_or(""),
                        res["score"],
                        res["freshness_score"],
                        res["quality_score"],
                        res["contract_score"],
                        res["maintenance_score"],
                    );
                }
            });
            Ok(true)
        }
        Commands::Guardrails { action } => match action {
            GuardrailCommands::List => {
                let list = api.get("/api/guardrails").await?;
                print_out(cli.json, &list, || {
                    for g in list.as_array().into_iter().flatten() {
                        println!(
                            "scope={} signed={} active_signer={} gates={} schema={} max_delta={:?} approvals={}",
                            g["scope"].as_str().unwrap_or(""),
                            g["require_signed_bundle"],
                            g["require_active_signer"],
                            g["require_gates_pass"],
                            g["schema_change_policy"].as_str().unwrap_or(""),
                            g["max_row_delta_percent"],
                            g["require_approvals"],
                        );
                    }
                });
                Ok(true)
            }
            GuardrailCommands::Set {
                scope,
                require_signed,
                require_active_signer,
                require_gates,
                schema_policy,
                max_row_delta,
                require_git_clean,
                max_branch_age,
                require_approvals,
                require_independent_approver,
            } => {
                let current = api.get("/api/guardrails").await?;
                let merged = merge_guardrail_payload(
                    current.as_array().map(Vec::as_slice).unwrap_or(&[]),
                    scope,
                    *require_signed,
                    *require_active_signer,
                    *require_gates,
                    schema_policy.as_deref(),
                    *max_row_delta,
                    *require_git_clean,
                    *max_branch_age,
                    *require_approvals,
                    *require_independent_approver,
                );
                let updated = api.put("/api/guardrails", merged).await?;
                print_out(cli.json, &updated, || {
                    println!(
                        "Updated guardrail scope '{}'",
                        updated["scope"].as_str().unwrap_or("")
                    );
                });
                Ok(true)
            }
            GuardrailCommands::Check { .. } => Ok(false),
        },
        Commands::Hooks { action } => match action {
            HookCommands::List { point } => {
                let q = point
                    .as_deref()
                    .map(|p| format!("?point={p}"))
                    .unwrap_or_default();
                let list = api.get(&format!("/api/hooks{q}")).await?;
                print_out(cli.json, &list, || {
                    for h in list.as_array().into_iter().flatten() {
                        println!(
                            "{} [{}] point={} kind={} cmd={}",
                            h["id"].as_str().unwrap_or(""),
                            h["name"].as_str().unwrap_or(""),
                            h["point"].as_str().unwrap_or(""),
                            h["kind"].as_str().unwrap_or(""),
                            h["command_or_ref"].as_str().unwrap_or(""),
                        );
                    }
                });
                Ok(true)
            }
            HookCommands::Add {
                name,
                point,
                kind,
                command,
                scope,
                critical,
                timeout,
            } => {
                let h = api
                    .post(
                        "/api/hooks",
                        json!({
                            "name": name,
                            "point": point,
                            "kind": kind,
                            "command_or_ref": command,
                            "scope": scope,
                            "critical": critical,
                            "enabled": true,
                            "timeout_sec": timeout,
                        }),
                    )
                    .await?;
                print_out(cli.json, &h, || {
                    println!(
                        "Added hook '{}' ({})",
                        h["name"].as_str().unwrap_or(""),
                        h["id"]
                    );
                });
                Ok(true)
            }
            HookCommands::Remove { id } => {
                let res = api.del(&format!("/api/hooks/{id}")).await?;
                print_out(cli.json, &res, || {
                    println!("Removed hook {id}");
                });
                Ok(true)
            }
            HookCommands::Test { .. } => Ok(false),
        },
        Commands::Alerts { action } => match action {
            AlertCommands::List { status } => {
                let q = status
                    .as_deref()
                    .map(|s| format!("?status={s}"))
                    .unwrap_or_default();
                let list = api.get(&format!("/api/alerts{q}")).await?;
                print_out(cli.json, &list, || {
                    for a in list.as_array().into_iter().flatten() {
                        println!(
                            "{} [{}] {} ({}) - {}",
                            a["id"].as_str().unwrap_or(""),
                            a["severity"].as_str().unwrap_or(""),
                            a["title"].as_str().unwrap_or(""),
                            a["status"].as_str().unwrap_or(""),
                            a["message"].as_str().unwrap_or(""),
                        );
                    }
                });
                Ok(true)
            }
            AlertCommands::Ack { id } => {
                let a = api
                    .post(&format!("/api/alerts/{id}/ack"), json!({}))
                    .await?;
                print_out(cli.json, &a, || println!("Alert {id} ACKED"));
                Ok(true)
            }
            AlertCommands::Resolve { id } => {
                let a = api
                    .post(&format!("/api/alerts/{id}/resolve"), json!({}))
                    .await?;
                print_out(cli.json, &a, || println!("Alert {id} RESOLVED"));
                Ok(true)
            }
            AlertCommands::Webhooks {
                add_name,
                add_url,
                secret,
                events,
                remove_id,
            } => {
                if let Some(rem) = remove_id {
                    let res = api.del(&format!("/api/webhooks/{rem}")).await?;
                    print_out(cli.json, &res, || println!("Removed webhook {rem}"));
                } else if let (Some(name), Some(url)) = (add_name, add_url) {
                    let wh = api
                        .post(
                            "/api/webhooks",
                            json!({
                                "name": name,
                                "url": url,
                                "secret": secret,
                                "events": events,
                                "enabled": true,
                            }),
                        )
                        .await?;
                    print_out(cli.json, &wh, || {
                        println!("Saved webhook '{}'", wh["name"].as_str().unwrap_or(""))
                    });
                } else {
                    let list = api.get("/api/webhooks").await?;
                    print_out(cli.json, &list, || {
                        for w in list.as_array().into_iter().flatten() {
                            println!(
                                "{} [{}] -> {}",
                                w["id"].as_str().unwrap_or(""),
                                w["name"].as_str().unwrap_or(""),
                                w["url"].as_str().unwrap_or("")
                            );
                        }
                    });
                }
                Ok(true)
            }
            AlertCommands::TestWebhook { id } => {
                let res = api
                    .post(&format!("/api/webhooks/{id}/test"), json!({}))
                    .await?;
                print_out(cli.json, &res, || {
                    println!(
                        "Webhook test ok={} status={}",
                        res["ok"], res["http_status"]
                    );
                });
                Ok(true)
            }
        },
        Commands::Keys { action } => match action {
            KeyCommands::List => {
                let list = api.get("/api/keys").await?;
                print_out(cli.json, &list, || {
                    for k in list.as_array().into_iter().flatten() {
                        println!(
                            "{} [{}] label={} owner={}",
                            k["key_id"].as_str().unwrap_or(""),
                            k["status"].as_str().unwrap_or(""),
                            k["label"].as_str().unwrap_or(""),
                            k["owner"].as_str().unwrap_or(""),
                        );
                    }
                });
                Ok(true)
            }
            KeyCommands::Generate { label, owner } => {
                let k = api
                    .post(
                        "/api/keys",
                        json!({ "action": "generate", "label": label, "owner": owner }),
                    )
                    .await?;
                print_out(cli.json, &k, || {
                    println!(
                        "Generated ACTIVE key {} ({})",
                        k["key_id"].as_str().unwrap_or(""),
                        k["label"]
                    );
                });
                Ok(true)
            }
            KeyCommands::Import {
                pubkey,
                label,
                owner,
                status,
            } => {
                let k = api
                    .post(
                        "/api/keys",
                        json!({
                            "action": "import",
                            "public_key_hex": pubkey,
                            "label": label,
                            "owner": owner,
                            "status": status,
                        }),
                    )
                    .await?;
                print_out(cli.json, &k, || {
                    println!(
                        "Imported key {} [{}]",
                        k["key_id"].as_str().unwrap_or(""),
                        k["status"].as_str().unwrap_or("")
                    );
                });
                Ok(true)
            }
            KeyCommands::Trust {
                id_or_pubkey,
                label,
                owner,
                status,
            } => {
                let k = api
                    .post(
                        &format!("/api/keys/{id_or_pubkey}/trust"),
                        json!({
                            "public_key_hex": id_or_pubkey,
                            "label": label,
                            "owner": owner,
                            "status": status,
                        }),
                    )
                    .await?;
                print_out(cli.json, &k, || {
                    println!(
                        "Trusted key {} [{}]",
                        k["key_id"].as_str().unwrap_or(""),
                        k["status"].as_str().unwrap_or("")
                    );
                });
                Ok(true)
            }
            KeyCommands::Rotate { key_id } => {
                let k = api
                    .post(&format!("/api/keys/{key_id}/rotate"), json!({}))
                    .await?;
                print_out(cli.json, &k, || {
                    println!(
                        "Rotated {key_id} -> new ACTIVE key {}",
                        k["key_id"].as_str().unwrap_or("")
                    );
                });
                Ok(true)
            }
            KeyCommands::Revoke { key_id, reason } => {
                let k = api
                    .post(
                        &format!("/api/keys/{key_id}/revoke"),
                        json!({ "reason": reason }),
                    )
                    .await?;
                print_out(cli.json, &k, || {
                    println!(
                        "Revoked key {} ({})",
                        k["key_id"].as_str().unwrap_or(""),
                        reason
                    );
                });
                Ok(true)
            }
            KeyCommands::Export => {
                let list = api.get("/api/keys").await?;
                let doc = json!({
                    "version": 1,
                    "updated_at": chrono::Utc::now().to_rfc3339(),
                    "keys": list,
                });
                println!("{}", serde_json::to_string_pretty(&doc)?);
                Ok(true)
            }
        },
        Commands::Plugins { action } => match action {
            PluginCommands::List => {
                let list = api.get("/api/plugins").await?;
                print_out(cli.json, &list, || {
                    for p in list.as_array().into_iter().flatten() {
                        println!(
                            "{} v{} ({}) enabled={} {}",
                            p["id"].as_str().unwrap_or(""),
                            p["version"].as_str().unwrap_or(""),
                            p["kind"].as_str().unwrap_or(""),
                            p["enabled"],
                            if p["pin"].is_null() && p["api_version"].as_u64().unwrap_or(0) == 0 {
                                "[local, legacy manifest]".to_string()
                            } else {
                                pin_label(&p["pin"])
                            },
                        );
                    }
                });
                Ok(true)
            }
            PluginCommands::Discover => {
                let list = api.post("/api/plugins/discover", json!({})).await?;
                print_out(cli.json, &list, || {
                    println!(
                        "Discovered {} plugin(s)",
                        list.as_array().map(|a| a.len()).unwrap_or(0)
                    );
                });
                Ok(true)
            }
            PluginCommands::Enable { id } => {
                let p = api
                    .post(
                        &format!("/api/plugins/{id}/toggle"),
                        json!({ "enabled": true }),
                    )
                    .await?;
                print_out(cli.json, &p, || println!("Enabled plugin {id}"));
                Ok(true)
            }
            PluginCommands::Disable { id } => {
                let p = api
                    .post(
                        &format!("/api/plugins/{id}/toggle"),
                        json!({ "enabled": false }),
                    )
                    .await?;
                print_out(cli.json, &p, || println!("Disabled plugin {id}"));
                Ok(true)
            }
            PluginCommands::Run {
                id,
                action,
                inputs,
                table,
            } => {
                let inp_val: Value = serde_json::from_str(inputs)?;
                let mut ctx_map = serde_json::Map::new();
                ctx_map.insert("catalog_id".into(), Value::String(cat.clone()));
                if let Some(t) = table {
                    ctx_map.insert("table".into(), Value::String(t.clone()));
                }
                let res = api
                    .post(
                        &format!("/api/plugins/{id}/execute"),
                        json!({
                            "action": action,
                            "inputs": inp_val,
                            "context": ctx_map,
                        }),
                    )
                    .await?;
                print_out(cli.json, &res, || {
                    println!(
                        "Plugin {id}/{action} -> {}",
                        res["status"].as_str().unwrap_or("")
                    );
                    for l in res["logs"].as_array().into_iter().flatten() {
                        if let Some(s) = l.as_str() {
                            println!("  {s}");
                        }
                    }
                });
                Ok(true)
            }
            PluginCommands::Install {
                source,
                approve,
                sha256,
                digest,
                publisher_key,
                require_signed,
            } => {
                let res = api
                    .post(
                        "/api/plugins/install",
                        json!({
                            "source": source,
                            "approve": approve,
                            "sha256": sha256,
                            "expect_digest": digest,
                            "publisher_key": publisher_key,
                            "require_signed": require_signed,
                        }),
                    )
                    .await?;
                print_out(cli.json, &res, || print_install_outcome(&res));
                exit_if_not_applied(&res);
                Ok(true)
            }
            PluginCommands::Update {
                id,
                to,
                yes,
                approve,
                allow_publisher_change,
            } => {
                let res = match to {
                    None => api.get(&format!("/api/plugins/{id}/updates")).await?,
                    Some(tag) => {
                        api.post(
                            &format!("/api/plugins/{id}/updates"),
                            json!({
                                "to": tag,
                                "confirm": yes,
                                "approve": approve,
                                "allow_publisher_change": allow_publisher_change,
                            }),
                        )
                        .await?
                    }
                };
                print_out(cli.json, &res, || {
                    if to.is_none() {
                        print_update_check(&res)
                    } else {
                        print_install_outcome(&res)
                    }
                });
                exit_if_not_applied(&res);
                Ok(true)
            }
            PluginCommands::Remove { id, force } => {
                let res = api.del(&format!("/api/plugins/{id}?force={force}")).await?;
                print_out(cli.json, &res, || {
                    println!("Removed plugin {id}");
                });
                Ok(true)
            }
            PluginCommands::Test { .. }
            | PluginCommands::Pack { .. }
            | PluginCommands::Keygen { .. }
            | PluginCommands::Digest { .. }
            | PluginCommands::Search { .. } => Ok(false),
        },
        Commands::Channels { action } => match action {
            ChannelCommands::List { asset } => {
                let mut qs = vec![format!("catalog_id={cat}")];
                if let Some(a) = asset {
                    qs.push(format!("logical_asset={a}"));
                }
                let list = api.get(&format!("/api/channels?{}", qs.join("&"))).await?;
                print_out(cli.json, &list, || {
                    for c in list.as_array().into_iter().flatten() {
                        println!(
                            "{} [{}] {}:{} -> {} (consumers={} progress={}%)",
                            c["id"].as_str().unwrap_or(""),
                            c["channel_tier"].as_str().unwrap_or(""),
                            c["logical_asset"].as_str().unwrap_or(""),
                            c["channel_name"].as_str().unwrap_or(""),
                            c["target_fqn"].as_str().unwrap_or(""),
                            c["consumers_total"],
                            c["consumer_progress_pct"],
                        );
                    }
                });
                Ok(true)
            }
            ChannelCommands::Create {
                asset,
                name,
                tier,
                backing_mode,
                target,
                source_table,
                iceberg_ref,
                schema_version,
                sunset,
                sunset_policy,
                create_compat_view,
            } => {
                let ch = api
                    .post(
                        "/api/channels",
                        json!({
                            "catalog_id": cat,
                            "logical_asset": asset,
                            "channel_name": name,
                            "channel_tier": tier,
                            "backing_mode": backing_mode,
                            "target_fqn": target,
                            "source_table": source_table,
                            "iceberg_ref": iceberg_ref,
                            "schema_version": schema_version,
                            "sunset_at": sunset,
                            "sunset_policy": sunset_policy,
                            "create_compat_view": create_compat_view,
                        }),
                    )
                    .await?;
                print_out(cli.json, &ch, || {
                    println!(
                        "Saved channel '{}:{}' [{}] ({})",
                        ch["logical_asset"].as_str().unwrap_or(asset),
                        ch["channel_name"].as_str().unwrap_or(name),
                        ch["channel_tier"].as_str().unwrap_or(tier),
                        ch["id"].as_str().unwrap_or(""),
                    );
                });
                Ok(true)
            }
            ChannelCommands::Show { id } => {
                let detail = api.get(&format!("/api/channels/{id}")).await?;
                print_out(cli.json, &detail, || {
                    let ch = &detail["channel"];
                    println!(
                        "Channel {}:{} [{}] target={} mode={} consumers={} progress={}%",
                        ch["logical_asset"].as_str().unwrap_or(""),
                        ch["channel_name"].as_str().unwrap_or(""),
                        ch["channel_tier"].as_str().unwrap_or(""),
                        ch["target_fqn"].as_str().unwrap_or(""),
                        ch["backing_mode"].as_str().unwrap_or(""),
                        ch["consumers_total"],
                        ch["consumer_progress_pct"],
                    );
                });
                Ok(true)
            }
            ChannelCommands::Backport { id, source } => {
                let bp = api
                    .post(
                        &format!("/api/channels/{id}/backport"),
                        json!({ "source_channel_id": source, "trigger_kind": "cli" }),
                    )
                    .await?;
                print_out(cli.json, &bp, || {
                    println!(
                        "Backport {} [{}] source_snap={} target_snap={}",
                        bp["id"].as_str().unwrap_or(""),
                        bp["status"].as_str().unwrap_or(""),
                        bp["source_snapshot_id"],
                        bp["target_snapshot_id"],
                    );
                });
                Ok(true)
            }
            ChannelCommands::Promote {
                id,
                tier,
                schema_version,
            } => {
                let ch = api
                    .post(
                        &format!("/api/channels/{id}/promote"),
                        json!({ "tier": tier, "schema_version": schema_version }),
                    )
                    .await?;
                print_out(cli.json, &ch, || {
                    println!(
                        "Promoted channel '{}' -> {}",
                        ch["channel_name"].as_str().unwrap_or(id),
                        ch["channel_tier"].as_str().unwrap_or(""),
                    );
                });
                Ok(true)
            }
            ChannelCommands::Retire { id, force } => {
                let ch = api
                    .post(
                        &format!("/api/channels/{id}/retire"),
                        json!({ "force": force }),
                    )
                    .await?;
                print_out(cli.json, &ch, || {
                    println!(
                        "Retired channel '{}' -> {}",
                        ch["channel_name"].as_str().unwrap_or(id),
                        ch["channel_tier"].as_str().unwrap_or("RETIRED"),
                    );
                });
                Ok(true)
            }
            ChannelCommands::Consumers { id } => {
                let list = api.get(&format!("/api/channels/{id}/consumers")).await?;
                print_out(cli.json, &list, || {
                    for c in list.as_array().into_iter().flatten() {
                        println!(
                            "{} [{}] kind={} owner={} reads_total={}",
                            c["consumer_name"].as_str().unwrap_or(""),
                            c["migration_status"].as_str().unwrap_or(""),
                            c["consumer_kind"].as_str().unwrap_or(""),
                            c["owner"].as_str().unwrap_or(""),
                            c["read_count_total"],
                        );
                    }
                });
                Ok(true)
            }
            ChannelCommands::Heartbeat {
                id,
                consumer,
                kind,
                owner,
                engine,
                reads,
                rows_scanned,
            } => {
                let rec = api
                    .post(
                        &format!("/api/channels/{id}/consumers/heartbeat"),
                        json!({
                            "consumer_name": consumer,
                            "consumer_kind": kind,
                            "owner": owner,
                            "query_engine": engine,
                            "read_count": reads,
                            "rows_scanned": rows_scanned,
                        }),
                    )
                    .await?;
                print_out(cli.json, &rec, || {
                    println!(
                        "Recorded heartbeat for '{}' total_reads={}",
                        rec["consumer_name"].as_str().unwrap_or(consumer),
                        rec["read_count_total"],
                    );
                });
                Ok(true)
            }
            ChannelCommands::MarkMigrated {
                id,
                consumer,
                status,
            } => {
                let rec = api
                    .post(
                        &format!("/api/channels/{id}/consumers/{consumer}/status"),
                        json!({ "status": status }),
                    )
                    .await?;
                print_out(cli.json, &rec, || {
                    println!(
                        "Consumer '{}' -> {}",
                        rec["consumer_name"].as_str().unwrap_or(consumer),
                        rec["migration_status"].as_str().unwrap_or(status),
                    );
                });
                Ok(true)
            }
        },
        Commands::Gitops { action } => match action {
            GitopsCommands::Export {
                repo,
                branch,
                subpath,
                push,
                message,
                out,
            } => {
                if let Some(dir) = out {
                    let bundle = api.get("/api/gitops/bundle").await?;
                    write_gitops_bundle_to_dir(&bundle, dir)?;
                    print_out(cli.json, &bundle, || {
                        println!("Exported GitOps bundle to {}", dir.display());
                    });
                    return Ok(true);
                }
                let repo_id = repo
                    .as_deref()
                    .ok_or_else(|| anyhow!("provide --repo <id_or_name> or --out <dir>"))?;
                let res = api
                    .post(
                        "/api/gitops/export",
                        json!({
                            "repo_id": repo_id,
                            "branch": branch,
                            "subpath": subpath,
                            "push": push,
                            "commit_message": message,
                        }),
                    )
                    .await?;
                print_out(cli.json, &res, || {
                    println!(
                        "Exported GitOps snapshot to branch '{}' commit={} files={}",
                        res["branch"].as_str().unwrap_or(branch),
                        res["commit_sha"].as_str().unwrap_or(""),
                        res["files_written"],
                    );
                });
                Ok(true)
            }
            GitopsCommands::Diff {
                repo,
                git_ref,
                subpath,
                dir,
            } => {
                let body = if let Some(d) = dir {
                    let files = read_gitops_files_from_dir(d)?;
                    json!({ "files": files })
                } else {
                    json!({
                        "repo_id": repo,
                        "git_ref": git_ref,
                        "subpath": subpath,
                    })
                };
                let plan = api.post("/api/gitops/plan", body).await?;
                print_out(cli.json, &plan, || {
                    println!(
                        "GitOps Plan: create={} update={} unchanged={} missing_secrets={}",
                        plan["summary"]["create"],
                        plan["summary"]["update"],
                        plan["summary"]["unchanged"],
                        plan["missing_secrets"]
                            .as_array()
                            .map(|a| a.len())
                            .unwrap_or(0),
                    );
                });
                Ok(true)
            }
            GitopsCommands::Import {
                repo,
                git_ref,
                subpath,
                dir,
                dry_run,
            } => {
                let body = if let Some(d) = dir {
                    let files = read_gitops_files_from_dir(d)?;
                    json!({ "files": files, "dry_run": dry_run })
                } else {
                    json!({
                        "repo_id": repo,
                        "git_ref": git_ref,
                        "subpath": subpath,
                        "dry_run": dry_run,
                    })
                };
                let res = api.post("/api/gitops/import", body).await?;
                print_out(cli.json, &res, || {
                    println!(
                        "GitOps Import applied={} dry_run={} create={} update={} unchanged={}",
                        res["applied"],
                        res["dry_run"],
                        res["plan"]["summary"]["create"],
                        res["plan"]["summary"]["update"],
                        res["plan"]["summary"]["unchanged"],
                    );
                });
                Ok(true)
            }
        },
        Commands::Audit { action } => match action {
            AuditCommands::List {
                limit,
                actor,
                action: act,
                resource_type,
            } => {
                let mut qs = vec![format!("limit={limit}")];
                if let Some(a) = actor {
                    qs.push(format!("actor={a}"));
                }
                if let Some(ac) = act {
                    qs.push(format!("action={ac}"));
                }
                if let Some(rt) = resource_type {
                    qs.push(format!("resource_type={rt}"));
                }
                let list = api
                    .get(&format!("/api/audit-events?{}", qs.join("&")))
                    .await?;
                print_out(cli.json, &list, || {
                    for ev in list.as_array().into_iter().flatten() {
                        println!(
                            "{} | {} ({}) | {} {} [{}]",
                            ev["ts"].as_str().unwrap_or(""),
                            ev["actor"].as_str().unwrap_or(""),
                            ev["actor_role"].as_str().unwrap_or(""),
                            ev["action"].as_str().unwrap_or(""),
                            ev["resource_type"].as_str().unwrap_or(""),
                            ev["outcome"].as_str().unwrap_or(""),
                        );
                    }
                });
                Ok(true)
            }
            AuditCommands::Verify => {
                let res = api.get("/api/audit-events/verify").await?;
                print_out(cli.json, &res, || {
                    println!(
                        "Audit Chain valid={} checked={}/{} head={}",
                        res["valid"],
                        res["checked_events"],
                        res["total_events"],
                        res["head_hash"].as_str().unwrap_or("-"),
                    );
                });
                Ok(true)
            }
        },
        Commands::Demo { action } => match action {
            DemoCommands::SeedMultibranch => {
                let res = api
                    .post("/api/demo/seed-multibranch", json!({ "catalog_id": cat }))
                    .await?;
                print_out(cli.json, &res, || {
                    println!(
                        "Seeded multi-branch demo on {} -> {} (branches={})",
                        res["catalog_id"].as_str().unwrap_or(cat),
                        res["target_table"]
                            .as_str()
                            .unwrap_or("mart.orders_revenue"),
                        res["branches"],
                    );
                });
                Ok(true)
            }
        },
        Commands::Diff(_) | Commands::Run(_) | Commands::Serve(_) => Ok(false),
    }
}

async fn run_local(state: &AppState, cli: &Cli) -> Result<()> {
    match &cli.command {
        Commands::Status => cmd_status(state, cli).await,
        Commands::Log(args) => cmd_log(state, cli, args).await,
        Commands::Diff(args) => cmd_diff(state, cli, args).await,
        Commands::Pr { action } => cmd_pr(state, cli, action).await,
        Commands::Revert(args) => cmd_revert(state, cli, args).await,
        Commands::Migrate { action } => cmd_migrate(state, cli, action).await,
        Commands::Run(args) => cmd_run(state, cli, args).await,
        Commands::Sync(args) => cmd_sync(state, cli, args).await,
        Commands::Integrations { action } => cmd_integrations(state, cli, action).await,
        Commands::Health(args) => cmd_health(state, cli, args).await,
        Commands::Guardrails { action } => cmd_guardrails(state, cli, action).await,
        Commands::Hooks { action } => cmd_hooks(state, cli, action).await,
        Commands::Alerts { action } => cmd_alerts(state, cli, action).await,
        Commands::Keys { action } => cmd_keys(state, cli, action).await,
        Commands::Plugins { action } => cmd_plugins(state, cli, action).await,
        Commands::Channels { action } => cmd_channels(state, cli, action).await,
        Commands::Gitops { action } => cmd_gitops(state, cli, action).await,
        Commands::Audit { action } => cmd_audit(state, cli, action).await,
        Commands::Demo { action } => cmd_demo(state, cli, action).await,
        Commands::Serve(_) => unreachable!(),
    }
}

async fn cmd_status(state: &AppState, cli: &Cli) -> Result<()> {
    let catalogs = state.db.list_catalogs()?;
    let routes = state.db.list_storage_routes()?;
    let prs = state.db.list_pull_requests()?;
    let open_prs: Vec<_> = prs
        .iter()
        .filter(|p| !matches!(p.status.as_str(), "MERGED" | "CLOSED" | "REJECTED"))
        .collect();
    let alerts = state.alerts.list_alerts(Some("OPEN"))?;
    let health = summarize_health("all", list_latest_health(&state.db, None)?);

    let mut tables_count = 0usize;
    let mut held_tables = Vec::new();
    if let Ok(cat) = state.catalog_record(&cli.catalog) {
        let rest = state.rest_client(&cat);
        if let Ok(nss) = rest.list_namespaces().await {
            for ns_parts in nss {
                let ns = ns_parts.join(".");
                for ident in rest.list_tables(&ns).await.unwrap_or_default() {
                    tables_count += 1;
                    let fqn = ident.fqn();
                    if let Ok(loaded) = rest.load_table_fqn(&fqn).await {
                        if loaded.metadata.is_held() {
                            held_tables.push(fqn);
                        }
                    }
                }
            }
        }
    }

    let out = json!({
        "catalog": cli.catalog,
        "catalogs_count": catalogs.len(),
        "storage_routes_count": routes.len(),
        "tables_count": tables_count,
        "held_tables": held_tables,
        "open_prs_count": open_prs.len(),
        "open_alerts_count": alerts.len(),
        "health_score": health.average_score.round() as i64,
    });
    print_out(cli.json, &out, || {
        println!(
            "IceAge Status | catalog={} | tables={} | held={} | open_prs={} | open_alerts={} | health={}/100",
            cli.catalog,
            tables_count,
            held_tables.len(),
            open_prs.len(),
            alerts.len(),
            health.average_score.round() as i64,
        );
        for c in &catalogs {
            println!(
                "  catalog {} -> {} (warehouse={}, sail={})",
                c.id,
                c.uri,
                c.warehouse,
                c.sail_remote.as_deref().unwrap_or("REST-only")
            );
        }
        if !held_tables.is_empty() {
            println!("  held tables: {}", held_tables.join(", "));
        }
    });
    Ok(())
}

async fn cmd_log(state: &AppState, cli: &Cli, args: &LogArgs) -> Result<()> {
    validate_identifier(&args.table_fqn, true)?;
    let cat = state.catalog_record(&cli.catalog)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let keyring = state.keyring()?;
    let loaded = rest.load_table_fqn(&args.table_fqn).await?;
    let dag = reconstruct_table_dag(&router, &args.table_fqn, &loaded.metadata, &keyring).await?;

    let mut git_commits = Vec::new();
    if args.with_git {
        let mut seen_repos = std::collections::BTreeSet::new();
        for node in &dag.nodes {
            if let Some(ref gp) = node.git_provenance {
                if seen_repos.insert(gp.repo_id.clone()) {
                    if let Some(repo) = state
                        .db
                        .list_git_repos()?
                        .into_iter()
                        .find(|r| r.id == gp.repo_id || r.name == gp.repo_id)
                    {
                        if let Ok(path) = sync_repo(&repo, &state.repos_dir()).await {
                            if let Ok(cs) =
                                list_commits(&path, gp.subpath.as_deref(), args.limit).await
                            {
                                git_commits.extend(cs);
                            }
                        }
                    }
                }
            }
        }
    }

    let out = json!({
        "catalog_id": cat.id,
        "dag": dag,
        "git_commits": git_commits,
    });
    print_out(cli.json, &out, || {
        println!(
            "Table {}.{} | main={} | held={}",
            cat.id,
            dag.fqn,
            dag.main_snapshot_id
                .map(|id| id.to_string())
                .unwrap_or_else(|| "none".into()),
            dag.held
        );
        for n in dag.nodes.iter().rev().take(args.limit) {
            println!(
                "  * {} | seq={} | op={} | refs={} | status={} | ver={} | signer={}",
                n.snapshot_id,
                n.sequence_number,
                n.operation.as_deref().unwrap_or("-"),
                if n.refs.is_empty() {
                    "-".to_string()
                } else {
                    n.refs.join(",")
                },
                serde_json::to_value(&n.code_status)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_else(|| "-".into()),
                n.code_version.as_deref().unwrap_or("-"),
                n.signer
                    .as_deref()
                    .map(|s| &s[..s.len().min(12)])
                    .unwrap_or("-"),
            );
        }
        if !git_commits.is_empty() {
            println!("Linked Git Commits:");
            for gc in &git_commits {
                println!(
                    "  [{}] {} - {} ({})",
                    gc.short_sha, gc.timestamp, gc.message, gc.author
                );
            }
        }
    });
    Ok(())
}

async fn cmd_diff(state: &AppState, cli: &Cli, args: &DiffArgs) -> Result<()> {
    validate_identifier(&args.table_fqn, true)?;
    let cat = state.catalog_record(&cli.catalog)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let loaded = rest.load_table_fqn(&args.table_fqn).await?;

    let resolve_snap = |spec: &str| -> Result<i64> {
        if let Some(r) = loaded.metadata.refs.get(spec) {
            Ok(r.snapshot_id)
        } else if let Ok(id) = spec.parse::<i64>() {
            loaded
                .metadata
                .snapshot_by_id(id)
                .map(|s| s.snapshot_id)
                .ok_or_else(|| anyhow!("snapshot {id} not found on {}", args.table_fqn))
        } else {
            bail!(
                "branch/ref or snapshot {spec:?} not found on {}",
                args.table_fqn
            )
        }
    };

    let base_snap = resolve_snap(&args.base)?;
    let head_snap = resolve_snap(&args.head)?;

    let base_schema = loaded
        .metadata
        .snapshot_by_id(base_snap)
        .and_then(|s| s.schema_id)
        .and_then(|id| loaded.metadata.schemas.iter().find(|sc| sc.schema_id == id));
    let head_schema = loaded
        .metadata
        .snapshot_by_id(head_snap)
        .and_then(|s| s.schema_id)
        .and_then(|id| loaded.metadata.schemas.iter().find(|sc| sc.schema_id == id));
    let schema_diff = compute_schema_diff(base_schema, head_schema);

    let row_diff = if let Some(ref s) = sail {
        let left = format!("SELECT * FROM {} VERSION AS OF {head_snap}", args.table_fqn);
        let right = format!("SELECT * FROM {} VERSION AS OF {base_snap}", args.table_fqn);
        s.sample_diff_rows(&left, &right, args.limit).await?
    } else {
        let b_str = base_snap.to_string();
        let h_str = head_snap.to_string();
        let left = scan_table(&router, &loaded.metadata, Some(&h_str), None).await?;
        let right = scan_table(&router, &loaded.metadata, Some(&b_str), None).await?;
        arrow_diff_rows(&left, &right, args.limit)?
    };

    let base_code = find_code(&router, &loaded.metadata, Some(base_snap))
        .await
        .ok()
        .and_then(|r| r.ok());
    let head_code = find_code(&router, &loaded.metadata, Some(head_snap))
        .await
        .ok()
        .and_then(|r| r.ok());
    let code_changed = base_code.as_ref().map(|c| c.properties.get("sha256"))
        != head_code.as_ref().map(|c| c.properties.get("sha256"));

    let out = json!({
        "table": args.table_fqn,
        "base_snapshot": base_snap.to_string(),
        "head_snapshot": head_snap.to_string(),
        "code_changed": code_changed,
        "schema_diff": schema_diff,
        "row_diff": row_diff,
    });
    print_out(cli.json, &out, || {
        println!(
            "Diff {} ({} [{}] .. {} [{}])",
            args.table_fqn, args.base, base_snap, args.head, head_snap
        );
        println!("  code_changed: {code_changed}");
        println!("  schema: {}", schema_diff.classification);
        println!(
            "  rows: symmetric_diff={} (head_only={}, base_only={})",
            row_diff.symmetric_diff_count, row_diff.left_only_count, row_diff.right_only_count
        );
    });
    Ok(())
}

async fn cmd_pr(state: &AppState, cli: &Cli, action: &PrCommands) -> Result<()> {
    let cat = state.catalog_record(&cli.catalog)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let keyring = state.keyring()?;

    let cicd_ctx = CicdContext {
        db: state.db.clone(),
        catalog_id: &cat.id,
        rest: &rest,
        router: &router,
        sail: sail.as_ref(),
        keyring: &keyring,
        plugins: Some(state.plugins.clone()),
        alerts: &state.alerts,
        hooks: &state.hooks,
        workflows: &state.workflows,
        polyglot: state.polyglot.clone(),
    };

    match action {
        PrCommands::List { status } => {
            let prs: Vec<_> = state
                .db
                .list_pull_requests()?
                .into_iter()
                .filter(|p| {
                    status
                        .as_deref()
                        .map(|s| p.status.eq_ignore_ascii_case(s))
                        .unwrap_or(true)
                })
                .collect();
            let val = serde_json::to_value(&prs)?;
            print_out(cli.json, &val, || {
                for p in &prs {
                    println!(
                        "#{} [{}] {} ({})",
                        p.number, p.status, p.title, p.branch_name
                    );
                }
            });
        }
        PrCommands::Show { id } => {
            let pr = state
                .db
                .get_pull_request(id)?
                .ok_or_else(|| anyhow!("PR {id:?} not found"))?;
            let val = serde_json::to_value(&pr)?;
            print_out(cli.json, &val, || {
                println!(
                    "PR #{} [{}] {}\nBranch: {} -> main\nTargets: {}\nApprovals: {}",
                    pr.number,
                    pr.status,
                    pr.title,
                    pr.branch_name,
                    pr.targets_json,
                    pr.approvals_json
                );
            });
        }
        PrCommands::Approve { id, approver } => {
            let pr = approve_pr(&state.db, id, approver)?;
            let val = serde_json::to_value(&pr)?;
            print_out(cli.json, &val, || {
                println!("Approved PR #{} [{}]", pr.number, pr.status);
            });
        }
        PrCommands::Merge { id } => {
            let pr = merge_pr(&cicd_ctx, id).await?;
            let val = serde_json::to_value(&pr)?;
            print_out(cli.json, &val, || {
                println!("Merged PR #{} onto main", pr.number);
            });
        }
        PrCommands::UpdateBranch { id } | PrCommands::Recheck { id } => {
            let details = iceage_cicd::pr::update_pr_branch(&cicd_ctx, id).await?;
            let val = serde_json::to_value(&details.pr)?;
            print_out(cli.json, &val, || {
                println!(
                    "Rebuilt PR #{} on current main [{}]",
                    details.pr.number, details.pr.status
                );
            });
        }
        PrCommands::Close { id, reject } => {
            let pr = close_pr(&cicd_ctx, id, *reject).await?;
            let val = serde_json::to_value(&pr)?;
            print_out(cli.json, &val, || {
                println!("Closed PR #{} [{}]", pr.number, pr.status);
            });
        }
        PrCommands::Open(args) => {
            let (_k, sk) = state.load_signing_key(args.signing_key.as_deref())?;
            let (payload, signed_props, git_repo_id, git_ref, git_commit_sha) =
                if let Some(ref fg) = args.from_git {
                    let (repo_id, gref) = parse_git_spec(fg)?;
                    let repo = state
                        .db
                        .list_git_repos()?
                        .into_iter()
                        .find(|r| r.id == repo_id || r.name == repo_id)
                        .ok_or_else(|| anyhow!("Git repo {repo_id:?} not found"))?;
                    let repo_path = sync_repo(&repo, &state.repos_dir()).await?;
                    let remote_url =
                        (repo.source_type == "remote").then_some(repo.location.as_str());
                    let pkg = package_from_git(
                        &repo.id,
                        &repo_path,
                        remote_url,
                        &gref,
                        args.subpath.as_deref(),
                        &sk,
                        Some(&keyring),
                        args.target.as_deref(),
                    )
                    .await?;
                    (
                        pkg.bundle.pack()?,
                        pkg.signed_props,
                        Some(repo.id),
                        Some(gref),
                        Some(pkg.provenance.commit_sha),
                    )
                } else if let Some(ref bdir) = args.bundle {
                    let bundle = Bundle::from_dir(bdir)
                        .with_context(|| format!("loading bundle from {}", bdir.display()))?;
                    let signed = sign_bundle(&bundle, &sk)?;
                    (bundle.pack()?, signed, None, None, None)
                } else {
                    let target = args.target.as_deref().ok_or_else(|| {
                        anyhow!("provide --bundle, --from-git, or --target + --code")
                    })?;
                    let kind = args.kind.as_deref().unwrap_or("sql");
                    let ep = args.entrypoint.as_deref().unwrap_or("query.sql");
                    let code = args.code.as_deref().ok_or_else(|| {
                        anyhow!("--code is required when not using --bundle or --from-git")
                    })?;
                    let mut files = BTreeMap::new();
                    files.insert(ep.to_string(), code.as_bytes().to_vec());
                    let mut m = json!({
                        "name": target.rsplit('.').next().unwrap_or(target),
                        "version": args.version,
                        "kind": kind,
                        "target": target,
                        "entrypoint": ep,
                        "inputs": {},
                    });
                    if let Some(ref rt) = args.runtime {
                        m.as_object_mut()
                            .unwrap()
                            .insert("runtime".into(), json!(rt));
                    }
                    files.insert("manifest.json".into(), serde_json::to_vec_pretty(&m)?);
                    let bundle = Bundle::new(files)?;
                    let signed = sign_bundle(&bundle, &sk)?;
                    (bundle.pack()?, signed, None, None, None)
                };

            let details = open_pr(
                &cicd_ctx,
                OpenPrRequest {
                    title: args.title.clone(),
                    description: args.description.clone(),
                    author: args.author.clone(),
                    payload,
                    signed_props,
                    branch_name: args.branch.clone(),
                    git_repo_id,
                    git_ref,
                    git_commit_sha,
                    is_ab_trial: false,
                    check_reproduces: args.check_reproduces,
                    lineage_override: None,
                },
            )
            .await?;

            let val = serde_json::to_value(&details)?;
            print_out(cli.json, &val, || {
                println!(
                    "Opened PR #{} [{}] branch={} sha={}",
                    details.pr.number,
                    details.pr.status,
                    details.pr.branch_name,
                    details.pr.bundle_sha256
                );
            });
        }
        PrCommands::Ab(args) => {
            let (_k, sk) = state.load_signing_key(args.signing_key.as_deref())?;
            let mut releases = Vec::with_capacity(args.bundles.len());
            for dir in &args.bundles {
                let mut bundle = Bundle::from_dir(dir)?;
                if let Some(ref target) = args.target {
                    validate_identifier(target, true)?;
                    let mut mv = bundle.manifest_value()?;
                    mv.as_object_mut()
                        .unwrap()
                        .insert("target".into(), json!(target));
                    bundle
                        .files
                        .insert("manifest.json".into(), serde_json::to_vec_pretty(&mv)?);
                }
                let signed = sign_bundle(&bundle, &sk)?;
                releases.push((bundle.pack()?, signed));
            }
            let res = open_ab_trial(&cicd_ctx, &args.title, &args.author, releases).await?;
            let val = serde_json::to_value(&res)?;
            print_out(cli.json, &val, || {
                for c in &res {
                    println!(
                        "Candidate v{} -> PR #{} [{}] branch={} diff_rows={}",
                        c.version, c.pr_number, c.status, c.branch, c.symmetric_diff_count
                    );
                }
            });
        }
    }
    Ok(())
}

async fn cmd_revert(state: &AppState, cli: &Cli, args: &RevertArgs) -> Result<()> {
    let cat = state.catalog_record(&cli.catalog)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let keyring = state.keyring()?;

    let cicd_ctx = CicdContext {
        db: state.db.clone(),
        catalog_id: &cat.id,
        rest: &rest,
        router: &router,
        sail: sail.as_ref(),
        keyring: &keyring,
        plugins: Some(state.plugins.clone()),
        alerts: &state.alerts,
        hooks: &state.hooks,
        workflows: &state.workflows,
        polyglot: state.polyglot.clone(),
    };
    let hold = !args.no_hold && args.hold;
    let outcome = revert_table(
        &cicd_ctx,
        args.table_fqn.as_deref(),
        args.snapshot,
        args.run.as_deref(),
        hold,
    )
    .await?;
    let val = serde_json::to_value(&outcome)?;
    print_out(cli.json, &val, || {
        println!(
            "1-commit revert complete (hold={}): {:?}",
            outcome.hold_applied, outcome.reverted_targets
        );
    });
    Ok(())
}

async fn cmd_migrate(state: &AppState, cli: &Cli, action: &MigrateCommands) -> Result<()> {
    match action {
        MigrateCommands::List => {
            let list = state.migrations.list_migrations()?;
            let val = serde_json::to_value(&list)?;
            print_out(cli.json, &val, || {
                for m in &list {
                    println!(
                        "{} [{}] {} -> {} (mode={})",
                        m.name, m.status, m.v1_table, m.v2_table, m.mode
                    );
                }
            });
        }
        MigrateCommands::Create {
            name,
            v1,
            v2,
            compat_view,
            mode,
            sunset,
            notes,
        } => {
            let cat = state.catalog_record(&cli.catalog)?;
            let rest = state.rest_client(&cat);
            let sail = state.sail_client(&cat)?;
            let rec = state
                .migrations
                .create_migration(
                    &rest,
                    sail.as_ref(),
                    CreateMigrationRequest {
                        name: name.clone(),
                        catalog_id: cat.id,
                        v1_table: v1.clone(),
                        v2_table: v2.clone(),
                        compat_view: compat_view.clone(),
                        mode: mode.clone(),
                        sunset_at: sunset.clone(),
                        v1_columns: vec![],
                        notes: notes.clone(),
                    },
                )
                .await?;
            let val = serde_json::to_value(&rec)?;
            print_out(cli.json, &val, || {
                println!("Created migration '{}' [{}]", rec.name, rec.status);
            });
        }
        MigrateCommands::Advance { id, status } => {
            let rec = state.migrations.advance_migration(id, status.as_deref())?;
            let val = serde_json::to_value(&rec)?;
            print_out(cli.json, &val, || {
                println!("Migration '{}' -> {}", rec.name, rec.status);
            });
        }
        MigrateCommands::Retire { id } => {
            let mig = state
                .migrations
                .get_migration(id)?
                .ok_or_else(|| anyhow!("migration {id:?} not found"))?;
            let cat = state.catalog_record(&mig.catalog_id)?;
            let rest = state.rest_client(&cat);
            let sail = state.sail_client(&cat)?;
            let rec = state
                .migrations
                .retire_migration(&rest, sail.as_ref(), &state.alerts, id)
                .await?;
            let val = serde_json::to_value(&rec)?;
            print_out(cli.json, &val, || {
                println!("Retired migration '{}' -> {}", rec.name, rec.status);
            });
        }
    }
    Ok(())
}

async fn cmd_run(state: &AppState, cli: &Cli, args: &RunArgs) -> Result<()> {
    let cat = state.catalog_record(&cli.catalog)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let keyring = state.keyring()?;

    if let Some(ref wf_id) = args.workflow {
        let fqn = args
            .bundle_dir_or_table
            .as_deref()
            .ok_or_else(|| anyhow!("provide <table_fqn> when running --workflow"))?;
        let loaded = rest.load_table_fqn(fqn).await?;
        let code = find_code(&router, &loaded.metadata, None)
            .await?
            .map_err(|r| anyhow!(r.message()))?;
        let branch = args.branch.clone().unwrap_or_else(|| "main".to_string());
        let mut wf_ctx = WorkflowBundleContext {
            catalog_id: &cat.id,
            branch,
            pr_id: None,
            payload: &code.payload,
            signed_props: &code.properties,
            rest: &rest,
            router: &router,
            sail: sail.as_ref(),
            keyring: &keyring,
            plugins: Some(state.plugins.clone()),
            lineage: None,
            approvals: vec![],
            branch_created_at: chrono::Utc::now(),
            precomputed_build: None,
            base_snapshots: BTreeMap::new(),
            base_rows: BTreeMap::new(),
            polyglot: state.polyglot.clone(),
            author: None,
            diff_against: BTreeMap::new(),
            weakened_checks: BTreeMap::new(),
        };
        let (run_res, _) = state
            .workflows
            .run_workflow_by_id(wf_id, "manual", Some(fqn), &mut wf_ctx)
            .await?;
        let val = serde_json::to_value(&run_res)?;
        print_out(cli.json, &val, || {
            println!("Workflow run {} [{}]", run_res.run.id, run_res.run.status);
        });
        return Ok(());
    }

    let (_k, sk) = state.load_signing_key(args.signing_key.as_deref())?;
    let (payload, signed_props) = if let Some(ref fg) = args.from_git {
        let (repo_id, gref) = parse_git_spec(fg)?;
        let repo = state
            .db
            .list_git_repos()?
            .into_iter()
            .find(|r| r.id == repo_id || r.name == repo_id)
            .ok_or_else(|| anyhow!("Git repo {repo_id:?} not found"))?;
        let repo_path = sync_repo(&repo, &state.repos_dir()).await?;
        let remote_url = (repo.source_type == "remote").then_some(repo.location.as_str());
        let pkg = package_from_git(
            &repo.id,
            &repo_path,
            remote_url,
            &gref,
            args.subpath.as_deref(),
            &sk,
            Some(&keyring),
            None,
        )
        .await?;
        (pkg.bundle.pack()?, pkg.signed_props)
    } else {
        let target_arg = args
            .bundle_dir_or_table
            .as_deref()
            .ok_or_else(|| anyhow!("provide <bundle_dir_or_table> or --from-git or --workflow"))?;
        let p = Path::new(target_arg);
        if p.is_dir() {
            let bundle = Bundle::from_dir(p)?;
            let signed = sign_bundle(&bundle, &sk)?;
            (bundle.pack()?, signed)
        } else {
            validate_identifier(target_arg, true)?;
            let loaded = rest.load_table_fqn(target_arg).await?;
            let code = find_code(&router, &loaded.metadata, None)
                .await?
                .map_err(|r| anyhow!(r.message()))?;
            (code.payload, code.properties)
        }
    };

    let mut opts = BuildBranchOptions::default();
    if let Some(ref b) = args.branch {
        opts.branch = b.clone();
    }
    opts.polyglot = state.polyglot.clone();

    let exec_ctx = ExecContext {
        catalog_id: &cat.id,
        rest: &rest,
        router: &router,
        sail: sail.as_ref(),
        keyring: &keyring,
        plugins: Some(state.plugins.clone()),
    };
    let res = execute_bundle_on_branch(&exec_ctx, &payload, &signed_props, None, &opts).await?;
    let val = serde_json::to_value(&res)?;
    print_out(cli.json, &val, || {
        println!(
            "Built {} output(s) on branch '{}' (run_id={})",
            res.outputs.len(),
            res.branch,
            res.run_id
        );
        for o in &res.outputs {
            println!(
                "  -> {} snapshot={} rows={}",
                o.target, o.snapshot_id, o.rows
            );
        }
    });
    Ok(())
}

async fn cmd_sync(state: &AppState, cli: &Cli, args: &SyncArgs) -> Result<()> {
    if let Some(ref id) = args.integration {
        run_single_integration(state, cli, id).await
    } else {
        let list = state.db.list_integrations()?;
        let mut runs = Vec::new();
        for i in list.into_iter().filter(|x| x.enabled) {
            let r = exec_integration_record(state, &i.id).await?;
            runs.push(r);
        }
        let val = serde_json::to_value(&runs)?;
        print_out(cli.json, &val, || {
            println!("Synced {} integration(s)", runs.len());
        });
        Ok(())
    }
}

async fn exec_integration_record(
    state: &AppState,
    id_or_name: &str,
) -> Result<iceage_storage::db::IntegrationRunRecord> {
    let integ = state
        .db
        .list_integrations()?
        .into_iter()
        .find(|i| i.id == id_or_name || i.name == id_or_name)
        .ok_or_else(|| anyhow!("integration {id_or_name:?} not found"))?;
    let cat = state.catalog_record(&integ.target_catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let keyring = state.keyring()?;

    let exec_ctx = IntegrationExecContext {
        db: state.db.clone(),
        catalog_id: &cat.id,
        rest: &rest,
        router: &router,
        sail: sail.as_ref(),
        keyring: &keyring,
        plugins: Some(state.plugins.clone()),
        alerts: &state.alerts,
        hooks: &state.hooks,
        workflows: &state.workflows,
        polyglot: state.polyglot.clone(),
    };
    Ok(run_integration(&exec_ctx, &integ.id).await?)
}

async fn run_single_integration(state: &AppState, cli: &Cli, id: &str) -> Result<()> {
    let run = exec_integration_record(state, id).await?;
    let val = serde_json::to_value(&run)?;
    print_out(cli.json, &val, || {
        println!(
            "Integration run {} [{}] rows={} snapshot={:?}",
            run.id, run.status, run.rows_ingested, run.snapshot_id
        );
    });
    Ok(())
}

async fn cmd_integrations(state: &AppState, cli: &Cli, action: &IntegrationCommands) -> Result<()> {
    match action {
        IntegrationCommands::List => {
            let list = list_integrations(&state.db)?;
            let val = serde_json::to_value(&list)?;
            print_out(cli.json, &val, || {
                for i in &list {
                    println!(
                        "{} ({}) -> {}.{}",
                        i.name, i.connector_type, i.target_catalog_id, i.target_table
                    );
                }
            });
        }
        IntegrationCommands::Add {
            name,
            connector,
            target,
            config,
            credentials,
            write_mode,
            schedule,
            no_downstream,
        } => {
            let cfg: Value = serde_json::from_str(config)?;
            let creds: Value = serde_json::from_str(credentials)?;
            let view = upsert_integration(
                &state.db,
                UpsertIntegrationRequest {
                    id: None,
                    name: name.clone(),
                    connector_type: connector.clone(),
                    config_json: cfg,
                    credentials_json: creds,
                    target_catalog_id: cli.catalog.clone(),
                    target_table: target.clone(),
                    write_mode: write_mode.clone(),
                    schedule: schedule.clone(),
                    trigger_downstream: !no_downstream,
                    enabled: true,
                },
            )?;
            let val = serde_json::to_value(&view)?;
            print_out(cli.json, &val, || {
                println!("Saved integration '{}' ({})", view.name, view.id);
            });
        }
        IntegrationCommands::Run { id } => {
            run_single_integration(state, cli, id).await?;
        }
        IntegrationCommands::History { id } => {
            let runs = list_integration_runs(&state.db, id)?;
            let val = serde_json::to_value(&runs)?;
            print_out(cli.json, &val, || {
                for r in &runs {
                    println!(
                        "{} [{}] rows={} started={}",
                        r.id, r.status, r.rows_ingested, r.started_at
                    );
                }
            });
        }
    }
    Ok(())
}

async fn cmd_health(state: &AppState, cli: &Cli, args: &HealthArgs) -> Result<()> {
    let summary = if args.eval {
        let cat = state.catalog_record(&cli.catalog)?;
        let rest = state.rest_client(&cat);
        let router = state.router()?;
        let sail = state.sail_client(&cat)?;
        let keyring = state.keyring()?;
        let ctx = HealthEvalContext {
            db: state.db.clone(),
            catalog_id: &cat.id,
            rest: &rest,
            router: &router,
            sail: sail.as_ref(),
            keyring: &keyring,
            alerts: &state.alerts,
            now: None,
        };
        evaluate_catalog_health(&ctx).await?
    } else {
        let recs = list_latest_health(&state.db, Some(&cli.catalog))?;
        summarize_health(&cli.catalog, recs)
    };

    if let Some(ref fqn) = args.table_fqn {
        let item = summary
            .assets
            .into_iter()
            .find(|a| &a.asset_fqn == fqn)
            .ok_or_else(|| anyhow!("no health snapshot for {fqn:?} in {}", cli.catalog))?;
        let val = serde_json::to_value(&item)?;
        print_out(cli.json, &val, || {
            println!(
                "{}.{} score={}/100 (fresh={} quality={} contract={} maint={})",
                item.catalog_id,
                item.asset_fqn,
                item.score,
                item.freshness_score,
                item.quality_score,
                item.contract_score,
                item.maintenance_score,
            );
        });
    } else {
        let val = serde_json::to_value(&summary)?;
        print_out(cli.json, &val, || {
            println!(
                "Catalog {} Health: {:.0}/100 (total={}, healthy={}, warning={}, critical={})",
                summary.catalog_id,
                summary.average_score,
                summary.total_assets,
                summary.healthy_count,
                summary.warning_count,
                summary.critical_count
            );
            for a in &summary.assets {
                println!("  {} [{}] score={}/100", a.asset_fqn, a.asset_kind, a.score);
            }
        });
    }
    Ok(())
}

async fn cmd_guardrails(state: &AppState, cli: &Cli, action: &GuardrailCommands) -> Result<()> {
    match action {
        GuardrailCommands::List => {
            let list = state.db.list_guardrails()?;
            let val = serde_json::to_value(&list)?;
            print_out(cli.json, &val, || {
                for g in &list {
                    println!(
                        "scope={} signed={} active_signer={} gates={} schema={} max_delta={:?} approvals={}",
                        g.scope,
                        g.require_signed_bundle,
                        g.require_active_signer,
                        g.require_gates_pass,
                        g.schema_change_policy,
                        g.max_row_delta_percent,
                        g.require_approvals,
                    );
                }
            });
        }
        GuardrailCommands::Set {
            scope,
            require_signed,
            require_active_signer,
            require_gates,
            schema_policy,
            max_row_delta,
            require_git_clean,
            max_branch_age,
            require_approvals,
            require_independent_approver,
        } => {
            let existing = state.db.list_guardrails()?;
            let cur = existing
                .iter()
                .find(|g| g.scope == *scope)
                .cloned()
                .unwrap_or(resolve_guardrail_for_target(&state.db, &cli.catalog, None)?);
            let updated = upsert_guardrail(
                &state.db,
                UpsertGuardrailRequest {
                    scope: scope.clone(),
                    require_signed_bundle: require_signed.unwrap_or(cur.require_signed_bundle),
                    require_active_signer: require_active_signer
                        .unwrap_or(cur.require_active_signer),
                    require_gates_pass: require_gates.unwrap_or(cur.require_gates_pass),
                    schema_change_policy: schema_policy.clone().unwrap_or(cur.schema_change_policy),
                    max_row_delta_percent: max_row_delta.or(cur.max_row_delta_percent),
                    require_git_clean: require_git_clean.unwrap_or(cur.require_git_clean),
                    max_branch_age_hours: max_branch_age.unwrap_or(cur.max_branch_age_hours),
                    require_approvals: require_approvals.unwrap_or(cur.require_approvals),
                    require_independent_approver: require_independent_approver
                        .unwrap_or(cur.require_independent_approver),
                },
            )?;
            let val = serde_json::to_value(&updated)?;
            print_out(cli.json, &val, || {
                println!("Updated guardrail policy '{}'", updated.scope);
            });
        }
        GuardrailCommands::Check { pr_id } => {
            let pr = state
                .db
                .get_pull_request(pr_id)?
                .ok_or_else(|| anyhow!("PR {pr_id:?} not found"))?;
            let targets: Vec<String> = serde_json::from_value(pr.targets_json)?;
            let approvals = iceage_cicd::pr::approver_names(&pr.approvals_json);
            let ds: PrDiffSummary = serde_json::from_value(pr.diff_summary_json)?;
            let created_at = chrono::DateTime::parse_from_rfc3339(&pr.created_at)
                .map(|d| d.with_timezone(&chrono::Utc))
                .unwrap_or_else(|_| chrono::Utc::now());
            let t_inputs = targets
                .iter()
                .map(|t| TargetGuardrailInput {
                    target: t.clone(),
                    schema_diff: ds
                        .schema_diffs
                        .get(t)
                        .cloned()
                        .unwrap_or_else(SchemaDiff::none),
                    base_rows: ds.base_rows.get(t).copied(),
                    head_rows: ds.head_rows.get(t).copied(),
                    weakened_checks: ds.weakened_checks.get(t).cloned().unwrap_or_default(),
                })
                .collect();
            let report = evaluate_guardrails(
                &state.db,
                &GuardrailEvalInput {
                    catalog_id: pr.catalog_id,
                    targets: t_inputs,
                    bundle_signed: true,
                    signer_status: Some(KeyStatus::Active),
                    signature_error: None,
                    gates_passed: ds.gate_failures.is_empty(),
                    gate_failures: ds.gate_failures,
                    git_provenance: ds.git_provenance,
                    branch_created_at: created_at,
                    now: chrono::Utc::now(),
                    approvals,
                    schema_change_approved: false,
                    author: Some(pr.author.clone()),
                },
            )?;
            let val = serde_json::to_value(&report)?;
            print_out(cli.json, &val, || {
                println!(
                    "Guardrails for PR #{}: passed={} (scope={})",
                    pr.number, report.passed, report.policy_scope
                );
                for v in &report.violations {
                    println!("  [VIOLATION] {}: {}", v.rule, v.message);
                }
            });
        }
    }
    Ok(())
}

async fn cmd_hooks(state: &AppState, cli: &Cli, action: &HookCommands) -> Result<()> {
    match action {
        HookCommands::List { point } => {
            let list = state.hooks.list_hooks(point.as_deref())?;
            let val = serde_json::to_value(&list)?;
            print_out(cli.json, &val, || {
                for h in &list {
                    println!(
                        "{} [{}] point={} kind={} critical={} cmd={}",
                        h.id, h.name, h.point, h.kind, h.critical, h.command_or_ref
                    );
                }
            });
        }
        HookCommands::Add {
            name,
            point,
            kind,
            command,
            scope,
            critical,
            timeout,
        } => {
            if kind == "plugin" {
                iceage_ops::plugins::check_plugin_hook_permission(&state.plugins, point, command)?;
            }
            let h = state.hooks.upsert_hook(UpsertHookRequest {
                id: None,
                name: name.clone(),
                point: point.clone(),
                scope: scope.clone(),
                kind: kind.clone(),
                command_or_ref: command.clone(),
                critical: *critical,
                enabled: true,
                timeout_sec: *timeout,
            })?;
            let val = serde_json::to_value(&h)?;
            print_out(cli.json, &val, || {
                println!("Added hook '{}' ({})", h.name, h.id);
            });
        }
        HookCommands::Remove { id } => {
            let ok = state.hooks.delete_hook(id)?;
            if !ok {
                bail!("hook {id:?} not found");
            }
            print_out(cli.json, &json!({ "ok": true }), || {
                println!("Removed hook {id}");
            });
        }
        HookCommands::Test { id, target, branch } => {
            let hook = state
                .hooks
                .list_hooks(None)?
                .into_iter()
                .find(|h| h.id == *id || h.name == *id)
                .ok_or_else(|| anyhow!("hook {id:?} not found"))?;
            let cat = state.catalog_record(&cli.catalog)?;
            let sail = state.sail_client(&cat)?;
            let targets = target.iter().cloned().collect::<Vec<_>>();
            let ctx = HookContext {
                context_id: "cli-test",
                catalog_id: &cat.id,
                targets: &targets,
                branch: branch.as_deref(),
                sail: sail.as_ref(),
                plugins: Some(state.plugins.clone()),
            };
            let execs = state.hooks.run_hooks(&hook.point, &ctx).await?;
            let matching: Vec<_> = execs.into_iter().filter(|e| e.hook_id == hook.id).collect();
            let val = serde_json::to_value(&matching)?;
            print_out(cli.json, &val, || {
                for ex in &matching {
                    println!("Hook '{}' [{}]: {}", hook.name, ex.status, ex.output_text);
                }
            });
        }
    }
    Ok(())
}

async fn cmd_alerts(state: &AppState, cli: &Cli, action: &AlertCommands) -> Result<()> {
    match action {
        AlertCommands::List { status } => {
            let list = state.alerts.list_alerts(status.as_deref())?;
            let val = serde_json::to_value(&list)?;
            print_out(cli.json, &val, || {
                for a in &list {
                    println!(
                        "{} [{}] {} ({}) - {}",
                        a.id, a.severity, a.title, a.status, a.message
                    );
                }
            });
        }
        AlertCommands::Ack { id } => {
            if !state.alerts.ack_alert(id)? {
                bail!("alert {id:?} not found");
            }
            print_out(cli.json, &json!({ "ok": true, "status": "ACKED" }), || {
                println!("Alert {id} ACKED");
            });
        }
        AlertCommands::Resolve { id } => {
            if !state.alerts.resolve_alert(id)? {
                bail!("alert {id:?} not found");
            }
            print_out(
                cli.json,
                &json!({ "ok": true, "status": "RESOLVED" }),
                || {
                    println!("Alert {id} RESOLVED");
                },
            );
        }
        AlertCommands::Webhooks {
            add_name,
            add_url,
            secret,
            events,
            remove_id,
        } => {
            if let Some(rem) = remove_id {
                if !state.alerts.delete_webhook(rem)? {
                    bail!("webhook {rem:?} not found");
                }
                print_out(cli.json, &json!({ "ok": true }), || {
                    println!("Removed webhook {rem}");
                });
            } else if let (Some(name), Some(url)) = (add_name, add_url) {
                let wh = state.alerts.upsert_webhook(UpsertWebhookRequest {
                    id: None,
                    name: name.clone(),
                    url: url.clone(),
                    secret: secret.clone(),
                    events: events.clone(),
                    enabled: true,
                })?;
                let val = serde_json::to_value(&wh)?;
                print_out(cli.json, &val, || {
                    println!("Saved webhook '{}' ({})", wh.name, wh.id);
                });
            } else {
                let list = state.alerts.list_webhooks()?;
                let val = serde_json::to_value(&list)?;
                print_out(cli.json, &val, || {
                    for w in &list {
                        println!("{} [{}] -> {}", w.id, w.name, w.url);
                    }
                });
            }
        }
        AlertCommands::TestWebhook { id } => {
            let deliveries = state.alerts.test_webhook(id).await?;
            let val = serde_json::to_value(&deliveries)?;
            print_out(cli.json, &val, || {
                for d in &deliveries {
                    println!(
                        "Attempt {}: status={:?} err={:?}",
                        d.attempt, d.http_status, d.error
                    );
                }
            });
        }
    }
    Ok(())
}

async fn cmd_keys(state: &AppState, cli: &Cli, action: &KeyCommands) -> Result<()> {
    let mut keyring = state.keyring()?;
    match action {
        KeyCommands::List => {
            let keys = keyring.keys();
            let val = serde_json::to_value(&keys)?;
            print_out(cli.json, &val, || {
                for k in &keys {
                    println!(
                        "{} [{}] label={} owner={}",
                        k.key_id,
                        k.status.as_str(),
                        k.label,
                        k.owner
                    );
                }
            });
        }
        KeyCommands::Generate { label, owner } => {
            let (key, priv_hex) = keyring.generate_key(label, owner)?;
            state.save_private_key(&key.key_id, &priv_hex)?;
            state.db.upsert_trusted_key(&key)?;
            let val = serde_json::to_value(&key)?;
            print_out(cli.json, &val, || {
                println!(
                    "Generated ACTIVE key {} (pubkey={}...)",
                    key.key_id,
                    &key.public_key_hex[..16]
                );
            });
        }
        KeyCommands::Import {
            pubkey,
            label,
            owner,
            status,
        } => {
            let st = KeyStatus::parse(status)?;
            let key = keyring.import_public_key(pubkey, label, owner, st)?;
            state.db.upsert_trusted_key(&key)?;
            let val = serde_json::to_value(&key)?;
            print_out(cli.json, &val, || {
                println!("Imported key {} [{}]", key.key_id, key.status.as_str());
            });
        }
        KeyCommands::Trust {
            id_or_pubkey,
            label,
            owner,
            status,
        } => {
            let st = KeyStatus::parse(status)?;
            let pk = keyring
                .get_by_id(id_or_pubkey)
                .map(|k| k.public_key_hex.clone())
                .unwrap_or_else(|| id_or_pubkey.clone());
            let key = keyring.import_public_key(&pk, label, owner, st)?;
            state.db.upsert_trusted_key(&key)?;
            let val = serde_json::to_value(&key)?;
            print_out(cli.json, &val, || {
                println!("Trusted key {} [{}]", key.key_id, key.status.as_str());
            });
        }
        KeyCommands::Rotate { key_id } => {
            let existing = keyring
                .get_by_id(key_id)
                .cloned()
                .ok_or_else(|| anyhow!("key {key_id:?} not found"))?;
            let (old, new_k, priv_hex) = keyring.rotate_key(
                &existing.key_id,
                format!("{}-rotated", existing.label),
                existing.owner,
            )?;
            state.save_private_key(&new_k.key_id, &priv_hex)?;
            state.db.upsert_trusted_key(&old)?;
            state.db.upsert_trusted_key(&new_k)?;
            let val = serde_json::to_value(&new_k)?;
            print_out(cli.json, &val, || {
                println!(
                    "Rotated {} -> HISTORICAL_VERIFY_ONLY; new ACTIVE key {}",
                    old.key_id, new_k.key_id
                );
            });
        }
        KeyCommands::Revoke { key_id, reason } => {
            let rev = keyring.revoke_key(key_id, reason)?;
            state.db.upsert_trusted_key(&rev)?;
            let val = serde_json::to_value(&rev)?;
            print_out(cli.json, &val, || {
                println!("Revoked key {} ({})", rev.key_id, reason);
            });
        }
        KeyCommands::Export => {
            let doc = keyring.to_doc();
            println!("{}", serde_json::to_string_pretty(&doc)?);
        }
    }
    Ok(())
}

async fn cmd_plugins(state: &AppState, cli: &Cli, action: &PluginCommands) -> Result<()> {
    match action {
        PluginCommands::List => {
            let list = state.plugins.list_plugins_sync()?;
            let val = serde_json::to_value(&list)?;
            print_out(cli.json, &val, || {
                for p in &list {
                    let pin = serde_json::to_value(&p.pin).unwrap_or(Value::Null);
                    println!(
                        "{} v{} ({}) enabled={} {}",
                        p.id,
                        p.version,
                        iceage_ops::plugins::kind_to_db_str(&p.kind),
                        p.enabled,
                        if p.pin.is_some() {
                            pin_label(&pin)
                        } else if p.api_version == 0 {
                            "[local, legacy manifest]".to_string()
                        } else {
                            "[local]".to_string()
                        }
                    );
                }
            });
        }
        PluginCommands::Discover => {
            let list = state.discover_plugins()?;
            let val = serde_json::to_value(&list)?;
            print_out(cli.json, &val, || {
                println!("Discovered {} plugin(s)", list.len());
                for p in &list {
                    println!("  - {} v{}", p.id, p.version);
                }
            });
        }
        PluginCommands::Enable { id } => {
            let p = state.plugins.set_enabled(id, true)?;
            let val = serde_json::to_value(&p)?;
            print_out(cli.json, &val, || println!("Enabled plugin {}", p.id));
        }
        PluginCommands::Disable { id } => {
            let p = state.plugins.set_enabled(id, false)?;
            let val = serde_json::to_value(&p)?;
            print_out(cli.json, &val, || println!("Disabled plugin {}", p.id));
        }
        PluginCommands::Run {
            id,
            action,
            inputs,
            table,
        } => {
            let inp_val: Value = serde_json::from_str(inputs)?;
            let mut context = BTreeMap::new();
            context.insert("catalog_id".into(), cli.catalog.clone());
            if let Some(t) = table {
                context.insert("table".into(), t.clone());
            }
            let res = state
                .plugins
                .execute_action(PluginActionRequest {
                    plugin_id: id.clone(),
                    action: action.clone(),
                    inputs: inp_val,
                    context,
                })
                .await?;
            let val = serde_json::to_value(&res)?;
            print_out(cli.json, &val, || {
                println!("Plugin {id}/{action} -> {}", res.status);
                for l in &res.logs {
                    println!("  {l}");
                }
            });
        }
        PluginCommands::Install {
            source,
            approve,
            sha256,
            digest,
            publisher_key,
            require_signed,
        } => {
            let out = state
                .plugin_installer
                .install(
                    source,
                    InstallOptions {
                        approve: *approve,
                        sha256: sha256.clone(),
                        expect_digest: digest.clone(),
                        publisher_key: publisher_key.clone(),
                        require_signed: *require_signed,
                        allow_publisher_change: false,
                    },
                    &AuditActor::local_cli(),
                )
                .await?;
            let val = serde_json::to_value(&out)?;
            print_out(cli.json, &val, || print_install_outcome(&val));
            exit_if_not_applied(&val);
        }
        PluginCommands::Update {
            id,
            to,
            yes,
            approve,
            allow_publisher_change,
        } => match to {
            None => {
                let chk = state.plugin_installer.check_updates(id).await?;
                let val = serde_json::to_value(&chk)?;
                print_out(cli.json, &val, || print_update_check(&val));
            }
            Some(tag) => {
                let out = state
                    .plugin_installer
                    .update(
                        id,
                        tag,
                        *yes,
                        InstallOptions {
                            approve: *approve,
                            allow_publisher_change: *allow_publisher_change,
                            ..Default::default()
                        },
                        &AuditActor::local_cli(),
                    )
                    .await?;
                let val = serde_json::to_value(&out)?;
                print_out(cli.json, &val, || print_install_outcome(&val));
                exit_if_not_applied(&val);
            }
        },
        PluginCommands::Remove { id, force } => {
            let out = state
                .plugin_installer
                .remove(id, *force, &AuditActor::local_cli())?;
            let val = serde_json::to_value(&out)?;
            print_out(cli.json, &val, || {
                println!(
                    "Removed plugin {} (store dir deleted: {})",
                    out.plugin_id, out.store_dir_deleted
                );
                for h in &out.disabled_hooks {
                    println!("  disabled hook {h}");
                }
            });
        }
        PluginCommands::Test {
            dir,
            strict,
            fixtures,
        } => {
            let rep = run_conformance(
                dir,
                &ConformanceOptions {
                    strict: *strict,
                    fixtures_dir: fixtures.clone(),
                },
            )
            .await?;
            let val = serde_json::to_value(&rep)?;
            print_out(cli.json, &val, || {
                println!("Conformance: {} ({})", rep.plugin_id, rep.dir);
                for s in &rep.steps {
                    let mark = match s.result.as_str() {
                        "pass" => "PASS",
                        "fail" => "FAIL",
                        _ => "SKIP",
                    };
                    if s.detail.is_empty() {
                        println!("  {mark}  {}", s.name);
                    } else {
                        println!("  {mark}  {} — {}", s.name, s.detail);
                    }
                }
                for c in &rep.captured {
                    println!(
                        "  captured {} body: {}",
                        c["method"].as_str().unwrap_or(""),
                        serde_json::to_string(&c["body"]).unwrap_or_default()
                    );
                }
                println!(
                    "{}",
                    if rep.passed {
                        "RESULT: conformant"
                    } else {
                        "RESULT: NOT conformant"
                    }
                );
            });
            if !rep.passed {
                return Err(anyhow!("plugin {} is not conformant", rep.plugin_id));
            }
        }
        PluginCommands::Pack {
            dir,
            out,
            signing_key_file,
        } => {
            let key = match signing_key_file {
                Some(p) => Some(std::fs::read_to_string(p)?.trim().to_string()),
                None => None,
            };
            let res = pack_plugin(dir, out, key.as_deref())?;
            let val = serde_json::to_value(&res)?;
            print_out(cli.json, &val, || {
                println!("Packed {} {}", res.plugin_id, res.version);
                println!("  archive  {}", res.archive);
                println!("  sha256   {}", res.archive_sha256);
                println!("  digest   {}", res.digest);
                println!("  signed   {}", res.signed);
                println!("  sums     {}", res.sha256sums);
            });
        }
        PluginCommands::Keygen { out } => {
            if out.exists() {
                return Err(anyhow!(
                    "{} already exists; refusing to overwrite a key",
                    out.display()
                ));
            }
            let (private_hex, public_hex) = generate_publisher_key();
            std::fs::write(out, &private_hex)?;
            let val = json!({ "private_key_file": out, "public_key": public_hex });
            print_out(cli.json, &val, || {
                println!(
                    "Private key written to {} (keep it secret; store it as a CI secret)",
                    out.display()
                );
                println!("Add to iceage-plugin.yaml:\n  publisher:\n    name: <you>\n    key: {public_hex}");
            });
        }
        PluginCommands::Digest { dir } => {
            let d = iceage_ops::plugins::compute_tree_digest(dir)?;
            print_out(cli.json, &json!({ "digest": d }), || println!("{d}"));
        }
        PluginCommands::Search { query } => {
            let idx = state.plugin_installer.load_index().await?;
            let q = query.as_deref().unwrap_or("").to_ascii_lowercase();
            let hits: Vec<_> = idx
                .plugins
                .iter()
                .filter(|e| {
                    q.is_empty()
                        || e.id.to_ascii_lowercase().contains(&q)
                        || e.description.to_ascii_lowercase().contains(&q)
                })
                .cloned()
                .collect();
            let val = serde_json::to_value(&hits)?;
            print_out(cli.json, &val, || {
                for e in &hits {
                    println!(
                        "{:<28} {:<10} {:<12} {}  ({})",
                        e.id,
                        e.tier,
                        e.kind,
                        e.description,
                        e.source_at(&e.latest)
                    );
                }
            });
        }
    }
    Ok(())
}

fn pin_label(pin: &Value) -> String {
    if pin.is_null() {
        return "[local]".into();
    }
    format!(
        "[{} {} {}{}]",
        pin["source"].as_str().unwrap_or(""),
        pin["digest"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(19)
            .collect::<String>(),
        if pin["signature_verified"].as_bool().unwrap_or(false) {
            "signed"
        } else {
            "unsigned"
        },
        if pin["publisher_trusted"].as_bool().unwrap_or(false) {
            ", trusted publisher"
        } else {
            ""
        }
    )
}

/// `install` without `--approve` and `update --to` without `--yes` only show a plan. Exit 2 so
/// scripts cannot mistake the plan for an install.
fn exit_if_not_applied(v: &Value) {
    if matches!(
        v["status"].as_str(),
        Some("approval_required") | Some("confirmation_required")
    ) {
        std::process::exit(2);
    }
}

fn print_install_outcome(v: &Value) {
    let plan = &v["plan"];
    println!("{}", v["message"].as_str().unwrap_or(""));
    println!(
        "  plugin     {} {} ({})",
        plan["plugin_id"].as_str().unwrap_or(""),
        plan["manifest_version"].as_str().unwrap_or(""),
        plan["kind"].as_str().unwrap_or("")
    );
    println!("  source     {}", plan["source"].as_str().unwrap_or(""));
    println!("  digest     {}", plan["digest"].as_str().unwrap_or(""));
    if let Some(a) = plan["archive_sha256"].as_str() {
        println!("  archive    sha256 {a} (checked)");
    }
    if let Some(c) = plan["commit"].as_str() {
        println!("  commit     {c}");
    }
    let publisher = &plan["publisher"];
    println!(
        "  publisher  {} — signature {}{}",
        publisher["name"].as_str().unwrap_or("(none)"),
        plan["signature"].as_str().unwrap_or(""),
        if plan["publisher_trusted"].as_bool().unwrap_or(false) {
            ", key trusted in keyring"
        } else {
            ""
        }
    );
    println!("  permissions requested:");
    for l in plan["permission_lines"].as_array().into_iter().flatten() {
        println!("    {}", l.as_str().unwrap_or(""));
    }
    if let Some(added) = plan.get("added_permissions").filter(|a| !a.is_null()) {
        println!("  new since the installed version (needs --approve):");
        if let Ok(p) =
            serde_json::from_value::<iceage_core::plugin::PluginPermissions>(added.clone())
        {
            for l in p.summary_lines() {
                println!("    {l}");
            }
        }
    }
    for w in plan["warnings"].as_array().into_iter().flatten() {
        println!("  warning: {}", w.as_str().unwrap_or(""));
    }
}

fn print_update_check(v: &Value) {
    println!(
        "{} installed {} from {}",
        v["plugin_id"].as_str().unwrap_or(""),
        v["current"].as_str().unwrap_or(""),
        v["source"].as_str().unwrap_or("")
    );
    let newer: Vec<&str> = v["newer"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t.as_str())
        .collect();
    if newer.is_empty() {
        println!("  up to date");
    } else {
        println!("  newer: {}", newer.join(", "));
        println!(
            "  apply with: iceage plugins update {} --to {} --yes",
            v["plugin_id"].as_str().unwrap_or(""),
            newer.last().unwrap()
        );
    }
}

async fn cmd_channels(state: &AppState, cli: &Cli, action: &ChannelCommands) -> Result<()> {
    match action {
        ChannelCommands::List { asset } => {
            let list = state
                .channels
                .list_channels(Some(&cli.catalog), asset.as_deref())?;
            let val = serde_json::to_value(&list)?;
            print_out(cli.json, &val, || {
                for c in &list {
                    println!(
                        "{} [{}] {}:{} -> {} (consumers={} progress={:.1}%)",
                        c.channel.id,
                        c.channel.channel_tier,
                        c.channel.logical_asset,
                        c.channel.channel_name,
                        c.channel.target_fqn,
                        c.consumers_total,
                        c.consumer_progress_pct,
                    );
                }
            });
        }
        ChannelCommands::Create {
            asset,
            name,
            tier,
            backing_mode,
            target,
            source_table,
            iceberg_ref,
            schema_version,
            sunset,
            sunset_policy,
            create_compat_view,
        } => {
            let cat = state.catalog_record(&cli.catalog)?;
            let rest = state.rest_client(&cat);
            let sail = state.sail_client(&cat)?;
            let created = state
                .channels
                .create_channel(
                    &rest,
                    sail.as_ref(),
                    CreateChannelRequest {
                        catalog_id: cat.id,
                        logical_asset: asset.clone(),
                        channel_name: name.clone(),
                        channel_tier: tier.clone(),
                        backing_mode: backing_mode.clone(),
                        target_fqn: target.clone(),
                        source_table: source_table.clone(),
                        iceberg_ref: iceberg_ref.clone(),
                        schema_version: schema_version.clone(),
                        pinned_bundle_sha256: None,
                        migration_id: None,
                        auto_backport: true,
                        sunset_at: sunset.clone(),
                        sunset_policy: sunset_policy.clone(),
                        compat_columns: vec![],
                        create_compat_view: *create_compat_view,
                    },
                )
                .await?;
            let val = serde_json::to_value(&created)?;
            print_out(cli.json, &val, || {
                println!(
                    "Saved channel '{}:{}' [{}] ({})",
                    created.channel.logical_asset,
                    created.channel.channel_name,
                    created.channel.channel_tier,
                    created.channel.id,
                );
            });
        }
        ChannelCommands::Show { id } => {
            let detail = state.channels.get_channel_detail(id)?;
            let val = serde_json::to_value(&detail)?;
            print_out(cli.json, &val, || {
                let c = &detail.channel;
                println!(
                    "Channel {}:{} [{}] target={} consumers={} progress={:.1}%",
                    c.channel.logical_asset,
                    c.channel.channel_name,
                    c.channel.channel_tier,
                    c.channel.target_fqn,
                    c.consumers_total,
                    c.consumer_progress_pct,
                );
            });
        }
        ChannelCommands::Backport { id, source } => {
            let detail = state.channels.get_channel_detail(id)?;
            let cat = state.catalog_record(&detail.channel.channel.catalog_id)?;
            let rest = state.rest_client(&cat);
            let router = state.router()?;
            let sail = state.sail_client(&cat)?;
            let bp = state
                .channels
                .backport_to_lts(
                    &rest,
                    &router,
                    sail.as_ref(),
                    &detail.channel.channel.id,
                    source.as_deref(),
                    "cli",
                )
                .await?;
            let val = serde_json::to_value(&bp)?;
            print_out(cli.json, &val, || {
                println!("Backport {} [{}]", bp.id, bp.status);
            });
        }
        ChannelCommands::Promote {
            id,
            tier,
            schema_version,
        } => {
            let ch =
                state
                    .channels
                    .promote_channel(id, tier.as_deref(), schema_version.as_deref())?;
            let val = serde_json::to_value(&ch)?;
            print_out(cli.json, &val, || {
                println!(
                    "Promoted channel '{}' -> {}",
                    ch.channel.channel_name, ch.channel.channel_tier
                );
            });
        }
        ChannelCommands::Retire { id, force } => {
            let detail = state.channels.get_channel_detail(id)?;
            let cat = state.catalog_record(&detail.channel.channel.catalog_id)?;
            let rest = state.rest_client(&cat);
            let sail = state.sail_client(&cat)?;
            let ch = state
                .channels
                .retire_channel(&rest, sail.as_ref(), &state.alerts, id, *force)
                .await?;
            let val = serde_json::to_value(&ch)?;
            print_out(cli.json, &val, || {
                println!("Retired channel '{}'", ch.channel.channel_name);
            });
        }
        ChannelCommands::Consumers { id } => {
            let detail = state.channels.get_channel_detail(id)?;
            let val = serde_json::to_value(&detail.consumers)?;
            print_out(cli.json, &val, || {
                for c in &detail.consumers {
                    println!(
                        "{} [{}] kind={} owner={} reads_total={}",
                        c.consumer_name,
                        c.migration_status,
                        c.consumer_kind,
                        c.owner,
                        c.read_count_total
                    );
                }
            });
        }
        ChannelCommands::Heartbeat {
            id,
            consumer,
            kind,
            owner,
            engine,
            reads,
            rows_scanned,
        } => {
            let rec = state.channels.record_heartbeat(
                id,
                HeartbeatRequest {
                    consumer_name: consumer.clone(),
                    consumer_kind: kind.clone(),
                    owner: owner.clone(),
                    query_engine: engine.clone(),
                    snapshot_id: None,
                    rows_scanned: *rows_scanned,
                    read_count: *reads,
                },
            )?;
            let val = serde_json::to_value(&rec)?;
            print_out(cli.json, &val, || {
                println!(
                    "Recorded heartbeat for '{}' total_reads={}",
                    rec.consumer_name, rec.read_count_total
                );
            });
        }
        ChannelCommands::MarkMigrated {
            id,
            consumer,
            status,
        } => {
            let rec = state
                .channels
                .update_consumer_status(id, consumer, status)?;
            let val = serde_json::to_value(&rec)?;
            print_out(cli.json, &val, || {
                println!(
                    "Consumer '{}' -> {}",
                    rec.consumer_name, rec.migration_status
                );
            });
        }
    }
    Ok(())
}

fn write_gitops_bundle_to_dir(bundle_val: &Value, dir: &Path) -> Result<()> {
    let files = bundle_val
        .get("files")
        .and_then(|v| v.as_object())
        .ok_or_else(|| anyhow!("GitOps bundle missing 'files' map"))?;
    std::fs::create_dir_all(dir)?;
    for (rel, content_val) in files {
        if let Some(content) = content_val.as_str() {
            let dest = iceage_core::security::safe_join_within(dir, rel)?;
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&dest, content.as_bytes())?;
        }
    }
    Ok(())
}

fn read_gitops_files_from_dir(dir: &Path) -> Result<BTreeMap<String, String>> {
    if !dir.is_dir() {
        bail!("GitOps directory does not exist: {}", dir.display());
    }
    let mut out = BTreeMap::new();
    collect_dir_utf8(dir, dir, &mut out)?;
    Ok(out)
}

fn collect_dir_utf8(root: &Path, cur: &Path, out: &mut BTreeMap<String, String>) -> Result<()> {
    for entry in std::fs::read_dir(cur)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().and_then(|s| s.to_str()) == Some(".git") {
                continue;
            }
            collect_dir_utf8(root, &path, out)?;
        } else if path.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if let Ok(content) = std::fs::read_to_string(&path) {
                    out.insert(rel_str, content);
                }
            }
        }
    }
    Ok(())
}

async fn cmd_gitops(state: &AppState, cli: &Cli, action: &GitopsCommands) -> Result<()> {
    match action {
        GitopsCommands::Export {
            repo,
            branch,
            subpath,
            push,
            message,
            out,
        } => {
            let manifests = BTreeMap::new();
            let refs = BTreeMap::new();
            if let Some(dir) = out {
                let bundle = export_deployment_snapshot(&state.db, &manifests, &refs)?;
                let val = serde_json::to_value(&bundle)?;
                write_gitops_bundle_to_dir(&val, dir)?;
                print_out(cli.json, &val, || {
                    println!(
                        "Exported {} GitOps file(s) to {}",
                        bundle.files.len(),
                        dir.display()
                    );
                });
                return Ok(());
            }
            let repo_spec = repo
                .as_deref()
                .ok_or_else(|| anyhow!("provide --repo <id_or_name_or_path> or --out <dir>"))?;
            let repo_path = resolve_local_gitops_repo_path(state, repo_spec).await?;
            let res = export_to_git_branch_at(
                &state.db,
                &repo_path,
                branch,
                subpath.as_deref(),
                message,
                *push,
                &manifests,
                &refs,
            )
            .await?;
            let val = serde_json::to_value(&res)?;
            print_out(cli.json, &val, || {
                println!(
                    "Exported GitOps snapshot to branch '{}' commit={} files={}",
                    res.branch, res.commit_sha, res.files_written
                );
            });
        }
        GitopsCommands::Diff {
            repo,
            git_ref,
            subpath,
            dir,
        } => {
            let files = if let Some(d) = dir {
                read_gitops_files_from_dir(d)?
            } else {
                let repo_spec = repo
                    .as_deref()
                    .ok_or_else(|| anyhow!("provide --repo <id_or_name_or_path> or --dir <dir>"))?;
                let repo_path = resolve_local_gitops_repo_path(state, repo_spec).await?;
                load_bundle_from_git_branch(&repo_path, git_ref, subpath.as_deref()).await?
            };
            let plan = plan_gitops_import(&state.db, &files, &BTreeMap::new())?;
            let val = serde_json::to_value(&plan)?;
            print_out(cli.json, &val, || {
                println!(
                    "GitOps Diff Plan: create={} update={} unchanged={} missing_secrets={}",
                    plan.summary.create,
                    plan.summary.update,
                    plan.summary.unchanged,
                    plan.missing_secrets.len()
                );
            });
        }
        GitopsCommands::Import {
            repo,
            git_ref,
            subpath,
            dir,
            dry_run,
        } => {
            let files = if let Some(d) = dir {
                read_gitops_files_from_dir(d)?
            } else {
                let repo_spec = repo
                    .as_deref()
                    .ok_or_else(|| anyhow!("provide --repo <id_or_name_or_path> or --dir <dir>"))?;
                let repo_path = resolve_local_gitops_repo_path(state, repo_spec).await?;
                load_bundle_from_git_branch(&repo_path, git_ref, subpath.as_deref()).await?
            };
            let mut res = apply_gitops_import(&state.db, &files, &BTreeMap::new(), *dry_run)?;
            if !*dry_run {
                let pins = iceage_ops::gitops::plugin_pins_from_files(&files)?;
                if !pins.is_empty() {
                    res.plugin_restores = state
                        .plugin_installer
                        .restore_pins(&pins, &AuditActor::local_cli())
                        .await;
                }
            }
            let val = serde_json::to_value(&res)?;
            print_out(cli.json, &val, || {
                println!(
                    "GitOps Import applied={} dry_run={} create={} update={} unchanged={}",
                    res.applied,
                    res.dry_run,
                    res.plan.summary.create,
                    res.plan.summary.update,
                    res.plan.summary.unchanged
                );
            });
        }
    }
    Ok(())
}

async fn resolve_local_gitops_repo_path(state: &AppState, spec: &str) -> Result<PathBuf> {
    if let Some(repo) = state
        .db
        .list_git_repos()?
        .into_iter()
        .find(|r| r.id == spec || r.name == spec)
    {
        return Ok(sync_repo(&repo, &state.repos_dir()).await?);
    }
    let p = PathBuf::from(spec);
    if p.exists() {
        return Ok(p);
    }
    bail!("Git repo {spec:?} not found in StateDb or local filesystem")
}

async fn cmd_audit(state: &AppState, cli: &Cli, action: &AuditCommands) -> Result<()> {
    match action {
        AuditCommands::List {
            limit,
            actor,
            action: act,
            resource_type,
        } => {
            let list = state.db.list_audit_events(
                *limit,
                actor.as_deref(),
                act.as_deref(),
                resource_type.as_deref(),
            )?;
            let val = serde_json::to_value(&list)?;
            print_out(cli.json, &val, || {
                for ev in &list {
                    println!(
                        "{} | {} ({}) | {} {} [{}]",
                        ev.ts, ev.actor, ev.actor_role, ev.action, ev.resource_type, ev.outcome
                    );
                }
            });
        }
        AuditCommands::Verify => {
            let res = state.db.verify_audit_chain()?;
            let val = serde_json::to_value(&res)?;
            print_out(cli.json, &val, || {
                println!(
                    "Audit Chain valid={} checked={}/{} head={}",
                    res.valid,
                    res.checked_events,
                    res.total_events,
                    res.head_hash.as_deref().unwrap_or("-"),
                );
            });
        }
    }
    Ok(())
}

async fn cmd_demo(state: &AppState, cli: &Cli, action: &DemoCommands) -> Result<()> {
    match action {
        DemoCommands::SeedMultibranch => {
            let res = iceage_server::demo::seed_multibranch_demo(state, &cli.catalog)
                .await
                .map_err(|e| anyhow!(e))?;
            let val = serde_json::to_value(&res)?;
            print_out(cli.json, &val, || {
                println!(
                    "Seeded multi-branch demo on {} -> {}",
                    res.catalog_id, res.target_table,
                );
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use tokio::net::TcpListener;

    #[test]
    fn clap_debug_assert_passes() {
        Cli::command().debug_assert();
    }

    #[test]
    fn guardrails_set_merge_preserves_unspecified_fields() {
        let existing = vec![json!({
            "scope": "global",
            "require_signed_bundle": true,
            "require_active_signer": false,
            "require_gates_pass": true,
            "schema_change_policy": "block_breaking",
            "max_row_delta_percent": 12.5,
            "require_git_clean": true,
            "max_branch_age_hours": 18,
            "require_approvals": 2,
        })];
        // Update only `require_approvals` on global -> must preserve `max_row_delta_percent=12.5`, `block_breaking`, `require_git_clean=true`, etc.
        let merged = merge_guardrail_payload(
            &existing,
            "global",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(3),
            Some(true),
        );
        assert_eq!(merged["scope"], "global");
        assert_eq!(merged["schema_change_policy"], "block_breaking");
        assert_eq!(merged["max_row_delta_percent"], 12.5);
        assert_eq!(merged["require_git_clean"], true);
        assert_eq!(merged["max_branch_age_hours"], 18);
        assert_eq!(merged["require_approvals"], 3);
        assert_eq!(merged["require_independent_approver"], true);
    }

    #[test]
    fn count_open_prs_excludes_merged_closed_rejected() {
        let prs = vec![
            json!({"status": "OPEN"}),
            json!({"status": "READY"}),
            json!({"status": "BLOCKED"}),
            json!({"status": "MERGED"}),
            json!({"status": "CLOSED"}),
            json!({"status": "REJECTED"}),
        ];
        assert_eq!(count_open_prs(&prs), 3);
    }

    #[test]
    fn json_mode_suppresses_info_logs_for_stdout_purity() {
        let json_filter = build_env_filter(true).to_string();
        assert_eq!(json_filter, "error");
        let text_filter = build_env_filter(false).to_string();
        assert!(!text_filter.is_empty());
    }

    #[tokio::test]
    async fn remote_api_guardrails_merge_hooks_filter_and_health_catalog() {
        let tmp = tempfile::TempDir::new().unwrap();
        let state = AppState::init(tmp.path().to_path_buf(), None).unwrap();

        // Seed guardrails, hooks, and asset health across two catalogs
        upsert_guardrail(
            &state.db,
            UpsertGuardrailRequest {
                scope: "global".into(),
                require_signed_bundle: true,
                require_active_signer: false,
                require_gates_pass: true,
                schema_change_policy: "block_breaking".into(),
                max_row_delta_percent: Some(10.0),
                require_git_clean: true,
                max_branch_age_hours: 12,
                require_approvals: 2,
                require_independent_approver: false,
            },
        )
        .unwrap();

        state
            .hooks
            .upsert_hook(UpsertHookRequest {
                id: None,
                name: "pre-h".into(),
                point: "pre-merge".into(),
                scope: "global".into(),
                kind: "exec".into(),
                command_or_ref: "echo pre".into(),
                critical: true,
                enabled: true,
                timeout_sec: 10,
            })
            .unwrap();
        state
            .hooks
            .upsert_hook(UpsertHookRequest {
                id: None,
                name: "post-h".into(),
                point: "post-merge".into(),
                scope: "global".into(),
                kind: "exec".into(),
                command_or_ref: "echo post".into(),
                critical: true,
                enabled: true,
                timeout_sec: 10,
            })
            .unwrap();

        let app = iceage_server::build_router(state);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base_url = format!("http://{addr}");
        let api = ApiClient::new(&base_url, None);

        // Remote guardrails set preserving unspecified fields
        let cli_set = Cli::try_parse_from([
            "iceage",
            "--api-url",
            &base_url,
            "--json",
            "guardrails",
            "set",
            "--scope",
            "global",
            "--require-active-signer",
            "true",
        ])
        .unwrap();
        assert!(run_remote(&api, &cli_set).await.unwrap());
        let after = api.get("/api/guardrails").await.unwrap();
        let global = &after.as_array().unwrap()[0];
        assert_eq!(global["require_active_signer"], true);
        assert_eq!(global["max_row_delta_percent"], 10.0);
        assert_eq!(global["schema_change_policy"], "block_breaking");
        assert_eq!(global["require_approvals"], 2);

        // Remote hooks list --point post-merge
        let filtered = api.get("/api/hooks?point=post-merge").await.unwrap();
        let arr = filtered.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["name"], "post-h");
    }
}
