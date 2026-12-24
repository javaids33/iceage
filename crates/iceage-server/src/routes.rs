use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Instant;

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chrono::Utc;
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};

use iceage_cicd::alerts::{AlertCategory, AlertSeverity, NewAlert, UpsertWebhookRequest};
use iceage_cicd::channels::{
    AddConsumerRequest, ChannelDetailView, ChannelView, CreateChannelRequest, HeartbeatRequest,
};
use iceage_cicd::guardrails::{upsert_guardrail, UpsertGuardrailRequest};
use iceage_cicd::hooks::UpsertHookRequest;
use iceage_cicd::input_pins;
use iceage_cicd::migrations::CreateMigrationRequest;
use iceage_cicd::pr::{
    approve_pr_as, close_pr, merge_pr, open_ab_trial, open_pr, revert_table, CicdContext,
    OpenPrRequest, PrDiffSummary as CicdPrDiffSummary,
};
use iceage_cicd::workflows::{WorkflowBundleContext, WorkflowRunWithSteps};
use iceage_core::bundle::{Bundle, GitProvenance, Manifest};
use iceage_core::cron;
use iceage_core::guardrails::SchemaDiff;
use iceage_core::keyring::{sign_bundle, KeyStatus, TrustedKey};
use iceage_core::plugin::{PluginActionRequest, PluginExecutor, PluginInfo};
use iceage_core::puffin::RUSTLAKE_TABLE_CODE_V1;
use iceage_core::rbac::Role;
use iceage_core::security::{redact_secrets, validate_identifier};
use iceage_core::IceAgeError;
use iceage_exec::git_repo::{
    diff_commits, list_commits, package_from_git, sync_repo, validate_git_location, GitCommitInfo,
};
use iceage_exec::polyglot::available_runtimes;
use iceage_exec::runner::{
    execute_bundle_on_branch, reproduce_snapshot, BuildBranchOptions, ExecContext,
};
use iceage_exec::sail::{batches_to_json_rows, CatalogBridge, SailClient};
use iceage_ops::gitops::{
    apply_gitops_import, export_deployment_snapshot, export_to_git_branch_at,
    load_bundle_from_git_branch, plan_gitops_import,
};
use iceage_ops::health::{
    evaluate_catalog_health, list_latest_health, summarize_health, HealthEvalContext,
};
use iceage_ops::integrations::{
    delete_integration, list_integration_runs, list_integrations, run_integration,
    upsert_integration, IntegrationExecContext, IntegrationView, UpsertIntegrationRequest,
};
use iceage_storage::dag::{reconstruct_table_dag, BranchSummary, CodeStatus as DagCodeStatus};
use iceage_storage::db::{
    AlertRecord, ApiTokenRecord, AuditChainVerification, AuditEventRecord, CatalogRecord,
    ChannelBackportRecord, GitRepoRecord, GuardrailRecord, HookExecutionRecord, HookRecord,
    IntegrationRunRecord, MigrationRecord, PullRequestRecord, ReleaseChannelConsumerRecord,
    RoleBindingRecord, WorkflowRecord, WorkflowRunRecord, WorkflowStepRecord,
};
use iceage_storage::iceberg::{
    find_code, live_record_count, read_blobs_for_snapshot, scan_table, HOLD_PROPERTY, SUMMARY_SHA,
    SUMMARY_VERSION,
};
use iceage_storage::lineage::{
    BlastRadiusReport, LineageGraph, LineageIntegrationInput, LineageMigrationInput,
    LineageTableInput, NodeKind,
};
use iceage_storage::routes::{mask_json_secrets, StorageProvider, StorageRouteConfig};

use crate::assets::{serve_index, static_or_spa_fallback};
use crate::auth::{generate_pat, record_audit, AuthenticatedUser};
use crate::demo::{seed_multibranch_demo, SeedMultibranchResponse};
use crate::error::{ApiError, ApiResult};
use crate::state::{AppState, SCHEDULER_LEASE_NAME};

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(serve_index))
        // System & Scheduler
        .route("/api/healthz", get(healthz))
        .route("/api/scheduler/status", get(scheduler_status_handler))
        .route("/api/scheduler/runs", get(scheduler_runs_handler))
        .route("/api/scheduler/pause", post(scheduler_pause_handler))
        .route("/api/scheduler/resume", post(scheduler_resume_handler))
        // Enterprise Auth, RBAC & Tamper-Evident Audit Log
        .route("/api/auth/me", get(auth_me_handler))
        .route("/api/auth/config", get(auth_config_handler))
        .route(
            "/api/auth/tokens",
            get(list_tokens_handler).post(create_token_handler),
        )
        .route("/api/auth/tokens/{id}", delete(revoke_token_handler))
        .route(
            "/api/auth/role-bindings",
            get(list_role_bindings_handler).post(upsert_role_binding_handler),
        )
        .route(
            "/api/auth/role-bindings/{id}",
            delete(delete_role_binding_handler),
        )
        .route("/api/audit-events", get(list_audit_events_handler))
        .route("/api/audit-events/verify", get(verify_audit_chain_handler))
        // Demo Seeder
        .route("/api/demo/seed-multibranch", post(seed_multibranch_handler))
        // LTS Release Channels & Consumer Telemetry
        .route(
            "/api/channels",
            get(list_channels_handler).post(create_channel_handler),
        )
        .route("/api/channels/{id}", get(get_channel_handler))
        .route(
            "/api/channels/{id}/consumers",
            get(list_channel_consumers_handler).post(add_channel_consumer_handler),
        )
        .route(
            "/api/channels/{id}/consumers/{cid}/status",
            post(update_channel_consumer_status_handler),
        )
        .route(
            "/api/channels/{id}/heartbeat",
            post(channel_heartbeat_handler),
        )
        .route(
            "/api/channels/{id}/consumers/heartbeat",
            post(channel_heartbeat_handler),
        )
        .route(
            "/api/channels/{id}/backport",
            post(channel_backport_handler),
        )
        .route("/api/channels/{id}/promote", post(channel_promote_handler))
        .route("/api/channels/{id}/retire", post(channel_retire_handler))
        // GitOps Export / Plan / Import
        .route("/api/gitops/bundle", get(gitops_bundle_handler))
        .route("/api/gitops/export", post(gitops_export_handler))
        .route("/api/gitops/plan", post(gitops_plan_handler))
        .route("/api/gitops/import", post(gitops_import_handler))
        // Catalogs & Storage Routes
        .route("/api/catalogs", get(list_catalogs).post(create_catalog))
        .route("/api/catalogs/{id}", delete(delete_catalog_handler))
        .route(
            "/api/storage-routes",
            get(list_storage_routes).post(create_storage_route),
        )
        .route(
            "/api/storage-routes/{id}",
            delete(delete_storage_route_handler),
        )
        // Explorer, DAG, Check-In, Branch Ops & Revert
        .route("/api/catalogs/{id}/tree", get(get_catalog_tree))
        .route("/api/catalogs/{id}/tables/{fqn}", get(get_table_detail))
        .route(
            "/api/catalogs/{id}/tables/{fqn}/branches/{branch}/drop",
            post(drop_branch_handler),
        )
        .route(
            "/api/catalogs/{id}/tables/{fqn}/branches/{branch}/fast-forward",
            post(fast_forward_branch_handler),
        )
        .route(
            "/api/catalogs/{id}/tables/{fqn}/checkin",
            post(checkin_table),
        )
        .route(
            "/api/catalogs/{id}/tables/{fqn}/reproduce",
            post(reproduce_table_handler),
        )
        .route(
            "/api/catalogs/{id}/tables/{fqn}/revert-plan",
            get(revert_plan_handler),
        )
        .route(
            "/api/catalogs/{id}/tables/{fqn}/revert",
            post(revert_table_handler),
        )
        .route(
            "/api/catalogs/{id}/tables/{fqn}/hold",
            post(set_hold_handler),
        )
        .route("/api/catalogs/{id}/tables/{fqn}/sql", post(run_sql_handler))
        .route(
            "/api/catalogs/{id}/tables/{fqn}/canary",
            post(canary_table_handler),
        )
        // Lineage & Migrations
        .route("/api/catalogs/{id}/lineage", get(get_lineage))
        .route(
            "/api/catalogs/{id}/lineage/blast-radius/{fqn}",
            get(get_blast_radius),
        )
        .route(
            "/api/migrations",
            get(list_migrations).post(create_migration),
        )
        .route("/api/migrations/{id}/advance", post(advance_migration))
        .route("/api/migrations/{id}/retire", post(retire_migration))
        // Pull Requests & A/B
        .route("/api/prs", get(list_prs).post(create_pr))
        .route("/api/prs/{id}", get(get_pr).patch(edit_pr_handler))
        .route("/api/prs/{id}/approve", post(approve_pr_handler))
        .route("/api/prs/{id}/merge", post(merge_pr_handler))
        .route("/api/prs/{id}/close", post(close_pr_handler))
        .route("/api/prs/{id}/recheck", post(recheck_pr_handler))
        .route(
            "/api/prs/{id}/update-branch",
            post(update_pr_branch_handler),
        )
        // Workflows / Actions
        .route("/api/workflows", get(list_workflows).post(create_workflow))
        .route(
            "/api/workflows/{id}/trigger",
            post(trigger_workflow_handler),
        )
        .route("/api/workflow-runs", get(list_workflow_runs))
        .route("/api/workflow-runs/{id}", get(get_workflow_run))
        // Git Repos
        .route("/api/git-repos", get(list_git_repos).post(create_git_repo))
        .route("/api/git-repos/{id}", delete(delete_git_repo_handler))
        .route("/api/git-repos/{id}/commits", get(list_git_commits))
        .route("/api/git-repos/{id}/diff", get(get_git_diff))
        .route("/api/git-repos/{id}/open-pr", post(open_pr_from_git))
        // Data Integrations
        .route(
            "/api/integrations",
            get(list_integrations_handler).post(create_integration_handler),
        )
        .route("/api/integrations/{id}", delete(delete_integration_handler))
        .route("/api/integrations/{id}/run", post(run_integration_handler))
        .route(
            "/api/integrations/{id}/runs",
            get(list_integration_runs_handler),
        )
        // Asset Health
        .route("/api/asset-health", get(get_asset_health))
        .route("/api/asset-health/evaluate", post(evaluate_asset_health))
        .route("/api/asset-health/{fqn}", get(get_asset_health_detail))
        // Guardrails, Hooks, Keys, Alerts, Webhooks, Plugins
        .route(
            "/api/guardrails",
            get(list_guardrails).put(update_guardrail),
        )
        .route("/api/hooks", get(list_hooks).post(create_hook))
        .route("/api/hooks/{id}", delete(delete_hook_handler))
        .route("/api/hook-executions", get(list_hook_executions))
        .route("/api/keys", get(list_keys).post(create_or_generate_key))
        .route("/api/keys/{id}/rotate", post(rotate_key_handler))
        .route("/api/keys/{id}/revoke", post(revoke_key_handler))
        .route("/api/keys/{id}/trust", post(trust_key_handler))
        .route("/api/alerts", get(list_alerts))
        .route("/api/notices", post(create_notice_handler))
        .route(
            "/api/watched-tables",
            get(crate::watch_api::list_watches_handler)
                .post(crate::watch_api::register_watch_handler),
        )
        .route(
            "/api/watched-tables/{id}",
            get(crate::watch_api::get_watch_handler).delete(crate::watch_api::delete_watch_handler),
        )
        .route(
            "/api/watched-tables/{id}/check",
            post(crate::watch_api::check_watch_handler),
        )
        .route(
            "/api/watched-tables/{id}/accept",
            post(crate::watch_api::accept_watch_handler),
        )
        .route(
            "/api/watched-tables/{id}/status",
            post(crate::watch_api::set_watch_status_handler),
        )
        .route(
            "/api/watched-tables/{id}/card",
            get(crate::watch_api::watch_card_handler),
        )
        .route(
            "/api/watched-tables/{id}/views",
            post(crate::watch_api::create_watch_view_handler),
        )
        .route(
            "/api/watched-tables/{id}/views/{view_id}",
            delete(crate::watch_api::delete_watch_view_handler),
        )
        .route(
            "/api/catalogs/{id}/watch-only",
            post(crate::watch_api::set_catalog_watch_only_handler),
        )
        // Experimental agents: locked until an admin sets a model provider and key.
        .route("/api/agents", get(crate::agents_api::get_agents_handler))
        .route(
            "/api/agents/config",
            axum::routing::put(crate::agents_api::put_agents_config_handler),
        )
        .route(
            "/api/agents/test",
            post(crate::agents_api::test_agents_handler),
        )
        .route(
            "/api/agents/runs",
            get(crate::agents_api::list_agent_runs_handler),
        )
        .route(
            "/api/watched-tables/{id}/explain",
            post(crate::agents_api::explain_watch_handler),
        )
        .route(
            "/api/prs/{id}/coordinate",
            get(crate::agents_api::get_pr_coordination_handler)
                .post(crate::agents_api::coordinate_pr_handler),
        )
        .route("/api/alerts/{id}/ack", post(ack_alert_handler))
        .route("/api/alerts/{id}/resolve", post(resolve_alert_handler))
        .route("/api/webhooks", get(list_webhooks).post(create_webhook))
        .route("/api/webhooks/{id}", delete(delete_webhook_handler))
        .route("/api/webhooks/{id}/test", post(test_webhook_handler))
        .route("/api/plugins", get(list_plugins))
        .route("/api/plugins/discover", post(discover_plugins_handler))
        .route("/api/plugins/{id}/toggle", post(toggle_plugin_handler))
        .route("/api/plugins/{id}/execute", post(execute_plugin_handler))
        .fallback(static_or_spa_fallback)
        // Role check and audit for every state-changing route (see `guard::ROUTE_POLICIES`).
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::guard::enforce_route_policy,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::auth::require_auth_when_enforced,
        ))
        // Same-origin only unless ICEAGE_CORS_ALLOWED_ORIGINS lists more (see `guard::cors_layer`).
        .layer(crate::guard::cors_layer(
            &crate::guard::allowed_origins_from_env(),
        ))
        // Outermost: refuse non-loopback Host values in dev_header mode (DNS rebinding).
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::guard::enforce_dev_host,
        ))
        .with_state(state)
}

// ---------------------------------------------------------------------------
// Flexible JSON helpers (prevent 64-bit Iceberg snapshot ID precision loss in JS)
// ---------------------------------------------------------------------------

fn deserialize_opt_i64_flexible<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let val: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    match val {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Number(n)) => n
            .as_i64()
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom("expected i64 snapshot_id")),
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                trimmed
                    .parse::<i64>()
                    .map(Some)
                    .map_err(|_| serde::de::Error::custom(format!("invalid i64 snapshot_id {s:?}")))
            }
        }
        Some(other) => Err(serde::de::Error::custom(format!(
            "expected string or integer snapshot_id, got {other}"
        ))),
    }
}

/// `{"alias": <snapshot id>}` where each id is a JSON string or integer.
fn deserialize_pins_flexible<'de, D>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw: Option<BTreeMap<String, serde_json::Value>> = Option::deserialize(deserializer)?;
    raw.unwrap_or_default()
        .into_iter()
        .map(|(alias, v)| {
            let id = match &v {
                serde_json::Value::Number(n) => n.as_i64(),
                serde_json::Value::String(s) => s.trim().parse::<i64>().ok(),
                _ => None,
            };
            id.map(|id| (alias.clone(), id)).ok_or_else(|| {
                serde::de::Error::custom(format!(
                    "snapshot id for {alias:?} must be a string or integer, got {v}"
                ))
            })
        })
        .collect()
}

fn map_code_status(s: &DagCodeStatus) -> &'static str {
    match s {
        DagCodeStatus::SignedVerified | DagCodeStatus::HistoricalVerified => "SIGNED_VERIFIED",
        DagCodeStatus::TargetMismatch => "TARGET_MISMATCH",
        DagCodeStatus::UnregisteredSigner => "UNREGISTERED_SIGNER",
        DagCodeStatus::RevokedSigner | DagCodeStatus::TamperedOrInvalid => "REVOKED_SIGNER",
        DagCodeStatus::CompactionInherited => "COMPACTION_INHERITED",
        DagCodeStatus::UnmanagedWrite => "UNMANAGED_WRITE",
        DagCodeStatus::StrippedStats => "STRIPPED_STATS",
        DagCodeStatus::NoSnapshots => "NONE",
    }
}

fn slugify_id(name: &str) -> String {
    let s: String = name
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = s.trim_matches('-').to_string();
    if trimmed.is_empty() {
        iceage_storage::db::StateDb::new_id()
    } else {
        trimmed
    }
}

// ---------------------------------------------------------------------------
// 1. Healthz
// ---------------------------------------------------------------------------

async fn healthz(State(state): State<AppState>) -> ApiResult<Json<serde_json::Value>> {
    let catalogs = state.db.list_catalogs()?;
    let active = catalogs
        .iter()
        .find(|c| c.is_default)
        .or_else(|| catalogs.first());
    let active_catalog = active
        .map(|c| c.id.clone())
        .unwrap_or_else(|| "site-a".into());

    let sail_uri = active
        .and_then(|c| c.sail_remote.clone())
        .or_else(|| catalogs.iter().find_map(|c| c.sail_remote.clone()));

    let sail_reachable = if let Some(uri) = sail_uri {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            let client = SailClient::connect(&uri).await?;
            client.sql_query("SELECT 1").await
        })
        .await
        .map(|r| r.is_ok())
        .unwrap_or(false)
    } else {
        false
    };

    let runtimes = available_runtimes().await;
    let unread_alerts = state.db.list_alerts(Some("OPEN"))?.len();
    let health_records = state.db.list_latest_asset_health(None)?;
    let overall_health_score = if health_records.is_empty() {
        None
    } else {
        let sum: i64 = health_records.iter().map(|h| h.score).sum();
        Some((sum as f64 / health_records.len() as f64).round() as i64)
    };

    let lease = state.db.get_lease(SCHEDULER_LEASE_NAME).ok().flatten();
    let now_utc = Utc::now();
    let lease_active = lease
        .as_ref()
        .and_then(|l| chrono::DateTime::parse_from_rfc3339(&l.expires_at).ok())
        .map(|exp| exp.with_timezone(&Utc) > now_utc)
        .unwrap_or(false);
    let scheduler_leader = lease
        .as_ref()
        .map(|l| lease_active && l.holder_id == state.scheduler.holder_id)
        .unwrap_or(false);
    let scheduler_fencing_token = lease.as_ref().map(|l| l.fencing_token).unwrap_or(0);

    Ok(Json(serde_json::json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "sail_reachable": sail_reachable,
        "runtimes": runtimes,
        "catalogs_count": catalogs.len(),
        "active_catalog": active_catalog,
        "unread_alerts": unread_alerts,
        "overall_health_score": overall_health_score,
        "scheduler_leader": scheduler_leader,
        "scheduler_holder_id": lease.as_ref().map(|l| l.holder_id.clone()).unwrap_or_else(|| state.scheduler.holder_id.clone()),
        "scheduler_fencing_token": scheduler_fencing_token,
        "scheduler_paused": state.scheduler.is_paused(),
        "last_tick_at": state.scheduler.last_tick_at(),
        "db_backend": state.scheduler.db_backend.backend,
        "db_ha_ready": state.scheduler.db_backend.ha_ready,
        "auth_mode": state.auth_config.mode.as_str(),
        "dev_mode": state.auth_config.mode != iceage_core::rbac::AuthMode::Enforced,
        "dev_auth_network_exposed": state.auth_config.dev_auth_network_exposed,
    })))
}

// ---------------------------------------------------------------------------
// 2. Catalogs & Storage Routes
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct CatalogDto {
    id: String,
    name: String,
    uri: String,
    warehouse: String,
    storage_route_id: Option<String>,
    sail_remote: Option<String>,
    auth_type: String,
    is_default: bool,
    created_at: String,
}

impl From<CatalogRecord> for CatalogDto {
    fn from(c: CatalogRecord) -> Self {
        Self {
            id: c.id,
            name: c.name,
            uri: c.uri,
            warehouse: c.warehouse,
            storage_route_id: c.storage_route_id,
            sail_remote: c.sail_remote,
            auth_type: c.auth_type,
            is_default: c.is_default,
            created_at: c.created_at,
        }
    }
}

#[derive(Deserialize)]
struct CreateCatalogInput {
    #[serde(default)]
    id: Option<String>,
    name: String,
    uri: String,
    warehouse: String,
    #[serde(default)]
    storage_route_id: Option<String>,
    #[serde(default)]
    sail_remote: Option<String>,
    #[serde(default)]
    auth_type: Option<String>,
    #[serde(default)]
    auth_config: Option<serde_json::Value>,
    #[serde(default)]
    is_default: Option<bool>,
}

async fn list_catalogs(State(state): State<AppState>) -> ApiResult<Json<Vec<CatalogDto>>> {
    let cats: Vec<CatalogDto> = state
        .db
        .list_catalogs()?
        .into_iter()
        .map(CatalogDto::from)
        .collect();
    Ok(Json(cats))
}

async fn create_catalog(
    State(state): State<AppState>,
    Json(input): Json<CreateCatalogInput>,
) -> ApiResult<Json<CatalogDto>> {
    if input.name.trim().is_empty()
        || input.uri.trim().is_empty()
        || input.warehouse.trim().is_empty()
    {
        return Err(ApiError::bad_request(
            "Catalog name, uri, and warehouse are required",
        ));
    }
    let id = input
        .id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| slugify_id(&input.name));
    let rec = CatalogRecord {
        id,
        name: input.name.trim().to_string(),
        uri: input.uri.trim().to_string(),
        warehouse: input.warehouse.trim().to_string(),
        storage_route_id: input.storage_route_id.filter(|s| !s.trim().is_empty()),
        sail_remote: input.sail_remote.filter(|s| !s.trim().is_empty()),
        auth_type: input.auth_type.unwrap_or_else(|| "none".to_string()),
        auth_config_json: input.auth_config.unwrap_or_else(|| serde_json::json!({})),
        is_default: input.is_default.unwrap_or(false),
        created_at: Utc::now().to_rfc3339(),
    };
    state.db.upsert_catalog(&rec)?;
    Ok(Json(CatalogDto::from(rec)))
}

async fn delete_catalog_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let deleted = state.db.delete_catalog(&id)?;
    if !deleted {
        return Err(ApiError::not_found(format!("Catalog {id:?} not found")));
    }
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Serialize)]
struct StorageRouteDto {
    id: String,
    name: String,
    scheme: String,
    prefix: String,
    provider: StorageProvider,
    config_json: serde_json::Value,
    credentials_json: serde_json::Value,
    created_at: String,
}

impl From<StorageRouteConfig> for StorageRouteDto {
    fn from(r: StorageRouteConfig) -> Self {
        let masked = r.masked();
        Self {
            id: masked.id,
            name: masked.name,
            scheme: masked.scheme,
            prefix: masked.prefix,
            provider: masked.provider,
            config_json: mask_json_secrets(&masked.config_json),
            credentials_json: masked.credentials_json,
            created_at: masked.created_at,
        }
    }
}

#[derive(Deserialize)]
struct CreateStorageRouteInput {
    #[serde(default)]
    id: Option<String>,
    name: String,
    scheme: String,
    prefix: String,
    provider: String,
    #[serde(default)]
    config: Option<serde_json::Value>,
    #[serde(default)]
    credentials: Option<serde_json::Value>,
}

async fn list_storage_routes(
    State(state): State<AppState>,
) -> ApiResult<Json<Vec<StorageRouteDto>>> {
    let routes: Vec<StorageRouteDto> = state
        .db
        .list_storage_routes()?
        .into_iter()
        .map(StorageRouteDto::from)
        .collect();
    Ok(Json(routes))
}

async fn create_storage_route(
    State(state): State<AppState>,
    Json(input): Json<CreateStorageRouteInput>,
) -> ApiResult<Json<StorageRouteDto>> {
    if input.name.trim().is_empty() || input.prefix.trim().is_empty() {
        return Err(ApiError::bad_request(
            "Storage route name and prefix are required",
        ));
    }
    let provider = StorageProvider::parse(&input.provider)?;
    let id = input
        .id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| slugify_id(&input.name));
    let route = StorageRouteConfig {
        id,
        name: input.name.trim().to_string(),
        scheme: input.scheme.trim().to_string(),
        prefix: input.prefix.trim().to_string(),
        provider,
        config_json: input.config.unwrap_or_else(|| serde_json::json!({})),
        credentials_json: input.credentials.unwrap_or_else(|| serde_json::json!({})),
        created_at: Utc::now().to_rfc3339(),
    };
    state.db.upsert_storage_route(&route)?;
    Ok(Json(StorageRouteDto::from(route)))
}

async fn delete_storage_route_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let deleted = state.db.delete_storage_route(&id)?;
    if !deleted {
        return Err(ApiError::not_found(format!(
            "Storage route {id:?} not found"
        )));
    }
    Ok(Json(serde_json::json!({ "ok": true })))
}

// ---------------------------------------------------------------------------
// 3. Catalog Tree, Table Detail, Check-In, Reproduce, Revert, Hold, SQL
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct TreeAssetDto {
    fqn: String,
    namespace: String,
    name: String,
    asset_kind: &'static str,
    snapshot_count: usize,
    current_snapshot_id: Option<String>,
    code_status: &'static str,
    code_kind: Option<String>,
    code_version: Option<String>,
    hold: bool,
    branches: Vec<String>,
    total_records: Option<i64>,
    health_score: Option<i64>,
}

#[derive(Serialize)]
struct TreeNamespaceDto {
    namespace: String,
    assets: Vec<TreeAssetDto>,
}

#[derive(Serialize)]
struct CatalogTreeDto {
    catalog_id: String,
    namespaces: Vec<TreeNamespaceDto>,
}

async fn get_catalog_tree(
    State(state): State<AppState>,
    Path(catalog_id): Path<String>,
) -> ApiResult<Json<CatalogTreeDto>> {
    let cat = state.catalog_record(&catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let keyring = state.keyring()?;

    let health_map: HashMap<String, i64> = state
        .db
        .list_latest_asset_health(Some(&cat.id))?
        .into_iter()
        .map(|h| (h.asset_fqn, h.score))
        .collect();

    let nss = rest.list_namespaces().await?;
    let mut ns_dtos = Vec::new();

    for ns_parts in nss {
        let ns = ns_parts.join(".");
        let mut assets = Vec::new();

        let table_idents = rest.list_tables(&ns).await.unwrap_or_default();
        for ident in table_idents {
            let fqn = ident.fqn();
            let Ok(loaded) = rest.load_table_fqn(&fqn).await else {
                continue;
            };
            let meta = loaded.metadata;
            let cur_snap = meta.current_snapshot();
            let cur_snap_id = cur_snap.map(|s| s.snapshot_id);
            let total_records =
                cur_snap.and_then(|s| live_record_count(&s.summary.additional_properties));
            let branches: Vec<String> = meta.refs.keys().cloned().collect();

            let mut code_status = "NONE";
            let mut code_kind: Option<String> = None;
            let mut code_version: Option<String> = None;
            let mut has_code = false;

            if let Some(snap) = cur_snap {
                let blobs = read_blobs_for_snapshot(&router, &meta, snap.snapshot_id)
                    .await
                    .unwrap_or_default();
                if let Some(blob) = blobs
                    .into_iter()
                    .find(|b| b.blob_type == RUSTLAKE_TABLE_CODE_V1)
                {
                    has_code = true;
                    code_kind = blob.properties.get("kind").cloned();
                    code_version = blob.properties.get("version").cloned();
                    let mut targets_table = false;
                    if let Ok(bundle) = Bundle::unpack(&blob.payload) {
                        if let Ok(m) = bundle.manifest() {
                            targets_table = iceage_core::keyring::manifest_targets_table(&m, &fqn);
                            code_kind = Some(m.kind);
                            code_version = Some(m.version);
                        }
                    }
                    code_status = match iceage_core::keyring::verify_signature_raw(
                        &blob.payload,
                        &blob.properties,
                    ) {
                        Ok(signer) => match keyring.get_by_pubkey(&signer) {
                            Some(k) => match k.status {
                                KeyStatus::Active | KeyStatus::HistoricalVerifyOnly => {
                                    if targets_table {
                                        "SIGNED_VERIFIED"
                                    } else {
                                        "TARGET_MISMATCH"
                                    }
                                }
                                KeyStatus::Revoked => "REVOKED_SIGNER",
                            },
                            None => "UNREGISTERED_SIGNER",
                        },
                        Err(_) => "REVOKED_SIGNER",
                    };
                } else if snap.summary.additional_properties.contains_key(SUMMARY_SHA) {
                    has_code = true;
                    code_status = "STRIPPED_STATS";
                    code_version = snap
                        .summary
                        .additional_properties
                        .get(SUMMARY_VERSION)
                        .cloned();
                } else if snap.summary.operation.as_deref() == Some("replace") {
                    // Check compaction inheritance
                    if let Ok(Ok(found)) = find_code(&router, &meta, Some(snap.snapshot_id)).await {
                        has_code = true;
                        code_status = "COMPACTION_INHERITED";
                        code_kind = found.properties.get("kind").cloned();
                        code_version = found.properties.get("version").cloned();
                    } else {
                        code_status = "UNMANAGED_WRITE";
                    }
                } else {
                    code_status = "UNMANAGED_WRITE";
                }
            }

            let asset_kind = if has_code { "mv" } else { "table" };
            let health_score = health_map.get(&fqn).copied();

            assets.push(TreeAssetDto {
                fqn: fqn.clone(),
                namespace: ns.clone(),
                name: ident.name,
                asset_kind,
                snapshot_count: meta.snapshots.len(),
                current_snapshot_id: cur_snap_id.map(|id| id.to_string()),
                code_status,
                code_kind,
                code_version,
                hold: meta.is_held(),
                branches,
                total_records,
                health_score,
            });
        }

        let view_idents = rest.list_views(&ns).await.unwrap_or_default();
        for v_ident in view_idents {
            let v_fqn = v_ident.fqn();
            assets.push(TreeAssetDto {
                fqn: v_fqn.clone(),
                namespace: ns.clone(),
                name: v_ident.name,
                asset_kind: "view",
                snapshot_count: 0,
                current_snapshot_id: None,
                code_status: "NONE",
                code_kind: None,
                code_version: None,
                hold: false,
                branches: Vec::new(),
                total_records: None,
                health_score: health_map.get(&v_fqn).copied(),
            });
        }

        assets.sort_by(|a, b| a.name.cmp(&b.name));
        ns_dtos.push(TreeNamespaceDto {
            namespace: ns,
            assets,
        });
    }

    ns_dtos.sort_by(|a, b| a.namespace.cmp(&b.namespace));
    Ok(Json(CatalogTreeDto {
        catalog_id: cat.id,
        namespaces: ns_dtos,
    }))
}

#[derive(Serialize)]
struct SchemaFieldDto {
    id: i32,
    name: String,
    #[serde(rename = "type")]
    field_type: String,
    required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    doc: Option<String>,
}

#[derive(Serialize)]
struct SnapshotRefDto {
    name: String,
    #[serde(rename = "type")]
    ref_type: String,
    snapshot_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_ref_age_ms: Option<i64>,
}

#[derive(Serialize)]
struct BranchSummaryDto {
    name: String,
    ref_type: String,
    snapshot_id: String,
    schema_id: Option<i32>,
    max_ref_age_ms: Option<i64>,
    code_version: Option<String>,
    code_status: &'static str,
    row_count: Option<i64>,
    channel_tier: Option<String>,
    role: String,
}

#[derive(Serialize)]
struct CommitNodeDto {
    snapshot_id: String,
    parent_snapshot_id: Option<String>,
    sequence_number: i64,
    timestamp_ms: i64,
    operation: String,
    summary: BTreeMap<String, String>,
    refs: Vec<String>,
    ref_types: BTreeMap<String, String>,
    schema_id: Option<i32>,
    has_puffin_stats: bool,
    code_status: &'static str,
    signer: Option<String>,
    bundle_sha256: Option<String>,
    manifest: Option<Manifest>,
    git_provenance: Option<GitProvenance>,
    entrypoint_preview: Option<String>,
}

#[derive(Serialize)]
struct CronStatusDto {
    schedule: Option<String>,
    next_fire: Option<String>,
    last_run: Option<String>,
    is_due: bool,
    held: bool,
}

#[derive(Serialize)]
struct QueryResultDto {
    columns: Vec<String>,
    rows: Vec<serde_json::Map<String, serde_json::Value>>,
    row_count: usize,
    elapsed_ms: u64,
}

#[derive(Deserialize)]
struct TableDetailQuery {
    #[serde(default)]
    with_git: Option<bool>,
}

#[derive(Serialize)]
struct TableDetailDto {
    catalog_id: String,
    fqn: String,
    asset_kind: &'static str,
    location: String,
    current_snapshot_id: Option<String>,
    hold: bool,
    schema: Vec<SchemaFieldDto>,
    refs: Vec<SnapshotRefDto>,
    branch_summaries: Vec<BranchSummaryDto>,
    raw_refs: serde_json::Value,
    snapshots: Vec<CommitNodeDto>,
    active_manifest: Option<Manifest>,
    active_source: Option<String>,
    active_files: BTreeMap<String, String>,
    active_signer: Option<String>,
    active_code_status: &'static str,
    git_provenance: Option<GitProvenance>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    git_commits: Vec<GitCommitInfo>,
    cron_status: Option<CronStatusDto>,
    preview: Option<QueryResultDto>,
    /// Why there is no preview, when the table could not be read (for example delete files the
    /// native reader cannot apply, or no storage route for the table's location).
    #[serde(skip_serializing_if = "Option::is_none")]
    preview_error: Option<String>,
    properties: BTreeMap<String, String>,
}

async fn get_table_detail(
    State(state): State<AppState>,
    Path((catalog_id, fqn)): Path<(String, String)>,
    Query(q): Query<TableDetailQuery>,
) -> ApiResult<Json<TableDetailDto>> {
    validate_identifier(&fqn, true)?;
    let cat = state.catalog_record(&catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let keyring = state.keyring()?;

    let loaded = match rest.load_table_fqn(&fqn).await {
        Ok(l) => l,
        Err(IceAgeError::NotFound(_)) => {
            // Check if this is an Iceberg view
            let (ns, vname) = iceage_storage::iceberg::TableIdent::parse(&fqn)?;
            let view_val = rest.load_view(&ns, &vname).await?;
            return Ok(Json(view_detail_dto(&cat.id, &fqn, &view_val)));
        }
        Err(e) => return Err(e.into()),
    };

    let dag = reconstruct_table_dag(&router, &fqn, &loaded.metadata, &keyring).await?;
    let meta = &loaded.metadata;

    let schema: Vec<SchemaFieldDto> = meta
        .current_schema()
        .map(|s| {
            s.fields
                .iter()
                .map(|f| SchemaFieldDto {
                    id: f.id,
                    name: f.name.clone(),
                    field_type: match f.field_type.as_str() {
                        Some(st) => st.to_string(),
                        None => f.field_type.to_string(),
                    },
                    required: f.required,
                    doc: f.doc.clone(),
                })
                .collect()
        })
        .unwrap_or_default();

    let refs: Vec<SnapshotRefDto> = meta
        .refs
        .iter()
        .map(|(name, r)| SnapshotRefDto {
            name: name.clone(),
            ref_type: r.ref_type.clone(),
            snapshot_id: r.snapshot_id.to_string(),
            max_ref_age_ms: r.max_ref_age_ms,
        })
        .collect();

    // Enrich branch_summaries with release channel tiers (if any channel tracks this ref/table)
    let linked_channels = state
        .db
        .list_release_channels(Some(&cat.id), Some(&fqn))
        .unwrap_or_default();
    let branch_summaries: Vec<BranchSummaryDto> = dag
        .branch_summaries
        .iter()
        .map(|b: &BranchSummary| {
            let tier = linked_channels
                .iter()
                .find(|c| {
                    c.iceberg_ref.as_deref() == Some(b.name.as_str())
                        || (b.name == "main" && c.channel_tier == "CURRENT")
                })
                .map(|c| c.channel_tier.clone())
                .or_else(|| b.channel_tier.clone());
            BranchSummaryDto {
                name: b.name.clone(),
                ref_type: b.ref_type.clone(),
                snapshot_id: b.snapshot_id.to_string(),
                schema_id: b.schema_id,
                max_ref_age_ms: b.max_ref_age_ms,
                code_version: b.code_version.clone(),
                code_status: map_code_status(&b.code_status),
                row_count: b.row_count,
                channel_tier: tier,
                role: b.role.clone(),
            }
        })
        .collect();

    let snapshots: Vec<CommitNodeDto> = dag
        .nodes
        .iter()
        .map(|n| CommitNodeDto {
            snapshot_id: n.snapshot_id.to_string(),
            parent_snapshot_id: n.parent_snapshot_id.map(|p| p.to_string()),
            sequence_number: n.sequence_number,
            timestamp_ms: n.timestamp_ms,
            operation: n.operation.clone().unwrap_or_else(|| "unknown".to_string()),
            summary: n.summary.clone(),
            refs: n.refs.clone(),
            ref_types: n.ref_types.clone(),
            schema_id: n.schema_id,
            has_puffin_stats: n.has_puffin_stats,
            code_status: map_code_status(&n.code_status),
            signer: n.signer.clone(),
            bundle_sha256: n.code_sha256.clone(),
            manifest: n.manifest.clone(),
            git_provenance: n.git_provenance.clone(),
            entrypoint_preview: n.entrypoint_preview.clone(),
        })
        .collect();

    let main_node = dag
        .main_snapshot_id
        .and_then(|mid| dag.nodes.iter().find(|n| n.snapshot_id == mid));

    let mut active_manifest = main_node.and_then(|n| n.manifest.clone());
    let mut active_source = main_node.and_then(|n| n.entrypoint_preview.clone());
    let mut active_files = BTreeMap::new();
    let mut active_signer = main_node.and_then(|n| n.signer.clone());
    let mut active_code_status = main_node
        .map(|n| map_code_status(&n.code_status))
        .unwrap_or("NONE");
    let mut git_provenance = main_node.and_then(|n| n.git_provenance.clone());
    let mut has_active_code = main_node.map(|n| n.has_puffin_stats).unwrap_or(false);

    if let Ok(Ok(attached)) = find_code(&router, meta, None).await {
        has_active_code = true;
        active_signer = attached.properties.get("signer").cloned().or(active_signer);
        if let Ok(bundle) = Bundle::unpack(&attached.payload) {
            if let Ok(m) = bundle.manifest() {
                git_provenance = m.git.clone().or(git_provenance);
                if let Ok(outs) = m.resolved_outputs() {
                    if let Some(out_spec) = outs
                        .iter()
                        .find(|o| o.target == fqn)
                        .or_else(|| outs.first())
                    {
                        if let Some(bytes) = bundle.files.get(&out_spec.entrypoint) {
                            if m.kind != "wasm" {
                                active_source = Some(String::from_utf8_lossy(bytes).into_owned());
                            }
                        }
                    }
                }
                active_manifest = Some(m);
            }
            for (path, bytes) in &bundle.files {
                if !path.ends_with(".wasm") {
                    if let Ok(txt) = std::str::from_utf8(bytes) {
                        active_files.insert(path.clone(), txt.to_string());
                    }
                }
            }
        }
        if active_code_status == "NONE" || active_code_status == "COMPACTION_INHERITED" {
            if active_code_status == "NONE" {
                active_code_status = "COMPACTION_INHERITED";
            }
        }
    }

    let asset_kind = if has_active_code
        || meta
            .current_snapshot()
            .map(|s| s.summary.additional_properties.contains_key(SUMMARY_SHA))
            .unwrap_or(false)
    {
        "mv"
    } else {
        "table"
    };

    let cron_status = active_manifest.as_ref().and_then(|m| {
        m.schedule.as_deref().and_then(|sched| {
            let last_ms = meta.current_snapshot().map(|s| s.timestamp_ms);
            cron::status(Some(sched), last_ms, None)
                .ok()
                .map(|st| CronStatusDto {
                    schedule: st.expr,
                    next_fire: st.next_fire,
                    last_run: st.last_run,
                    is_due: st.due,
                    held: meta.is_held(),
                })
        })
    });

    // Scan up to 50 rows for immediate data preview
    let mut preview_error = None;
    let preview = if meta.current_snapshot().is_some() {
        let t0 = Instant::now();
        match scan_table(&router, meta, None, Some(50)).await {
            Ok(batches) => {
                let columns: Vec<String> = batches
                    .first()
                    .map(|b| {
                        b.schema()
                            .fields()
                            .iter()
                            .map(|f| f.name().clone())
                            .collect()
                    })
                    .unwrap_or_else(|| schema.iter().map(|s| s.name.clone()).collect());
                let rows = batches_to_json_rows(&batches, 50);
                let row_count = rows.len();
                Some(QueryResultDto {
                    columns,
                    rows,
                    row_count,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                })
            }
            Err(e) => {
                preview_error = Some(redact_secrets(&e.to_string()));
                None
            }
        }
    } else {
        None
    };

    let mut git_commits = Vec::new();
    if q.with_git.unwrap_or(false) {
        let mut seen_repos = BTreeSet::new();
        let all_gps = git_provenance
            .iter()
            .chain(dag.nodes.iter().filter_map(|n| n.git_provenance.as_ref()));
        let repos = state.db.list_git_repos().unwrap_or_default();
        for gp in all_gps {
            if seen_repos.insert(gp.repo_id.clone()) {
                if let Some(repo) = repos
                    .iter()
                    .find(|r| r.id == gp.repo_id || r.name == gp.repo_id)
                {
                    if let Ok(path) = sync_repo(repo, &state.repos_dir()).await {
                        if let Ok(cs) = list_commits(&path, gp.subpath.as_deref(), 25).await {
                            git_commits.extend(cs);
                        }
                    }
                }
            }
        }
    }

    Ok(Json(TableDetailDto {
        catalog_id: cat.id,
        fqn,
        asset_kind,
        location: meta.location.clone(),
        current_snapshot_id: dag.main_snapshot_id.map(|id| id.to_string()),
        hold: meta.is_held(),
        schema,
        refs,
        branch_summaries,
        raw_refs: dag.raw_refs,
        snapshots,
        active_manifest,
        active_source,
        active_files,
        active_signer,
        active_code_status,
        git_provenance,
        git_commits,
        cron_status,
        preview,
        preview_error,
        properties: meta.properties.clone(),
    }))
}

fn view_detail_dto(catalog_id: &str, fqn: &str, view_val: &serde_json::Value) -> TableDetailDto {
    let sql_src = view_val
        .pointer("/metadata/versions/0/representations/0/sql")
        .or_else(|| view_val.pointer("/view-version/representations/0/sql"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let schema = view_val
        .pointer("/metadata/schemas/0/fields")
        .or_else(|| view_val.pointer("/schema/fields"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .enumerate()
                .map(|(i, f)| SchemaFieldDto {
                    id: f
                        .get("id")
                        .and_then(|x| x.as_i64())
                        .unwrap_or((i + 1) as i64) as i32,
                    name: f
                        .get("name")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    field_type: f
                        .get("type")
                        .and_then(|x| x.as_str())
                        .unwrap_or("string")
                        .to_string(),
                    required: f.get("required").and_then(|x| x.as_bool()).unwrap_or(false),
                    doc: f.get("doc").and_then(|x| x.as_str()).map(str::to_string),
                })
                .collect()
        })
        .unwrap_or_default();
    let location = view_val
        .pointer("/metadata/location")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    TableDetailDto {
        catalog_id: catalog_id.to_string(),
        fqn: fqn.to_string(),
        asset_kind: "view",
        location,
        current_snapshot_id: None,
        hold: false,
        schema,
        refs: vec![],
        branch_summaries: vec![],
        raw_refs: serde_json::json!({}),
        snapshots: vec![],
        active_manifest: None,
        active_source: sql_src,
        active_files: BTreeMap::new(),
        active_signer: None,
        active_code_status: "NONE",
        git_provenance: None,
        git_commits: Vec::new(),
        cron_status: None,
        preview: None,
        preview_error: None,
        properties: BTreeMap::new(),
    }
}

#[derive(Deserialize)]
struct FromGitInput {
    repo_id: String,
    git_ref: String,
    #[serde(default)]
    subpath: Option<String>,
}

#[derive(Deserialize)]
struct CheckinInput {
    #[serde(default)]
    name: Option<String>,
    version: String,
    kind: String,
    #[serde(default)]
    runtime: Option<String>,
    #[serde(default)]
    protocol: Option<String>,
    entrypoint: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    extra_files: BTreeMap<String, String>,
    #[serde(default)]
    inputs: BTreeMap<String, String>,
    #[serde(default)]
    schedule: Option<String>,
    #[serde(default)]
    gates: Vec<serde_json::Value>,
    #[serde(default)]
    output_schema: BTreeMap<String, String>,
    #[serde(default)]
    signing_key_id: Option<String>,
    #[serde(default)]
    branch_name: Option<String>,
    #[serde(default)]
    open_pr: Option<bool>,
    #[serde(default)]
    pr_title: Option<String>,
    #[serde(default)]
    pr_description: Option<String>,
    #[serde(default)]
    from_git: Option<FromGitInput>,
    /// Build on these input snapshots (alias -> snapshot id) instead of the inputs' `main`, for
    /// example an upstream PR's head. The PR cannot merge until each is on its input's `main`
    /// (`update-branch` rebuilds it on `main`).
    #[serde(default, deserialize_with = "deserialize_pins_flexible")]
    input_pins: BTreeMap<String, i64>,
    /// Upstream-change notices this PR answers; merging the PR resolves them.
    #[serde(default)]
    fixes_notices: Vec<String>,
}

#[derive(Serialize)]
struct CheckinResponseDto {
    ok: bool,
    branch_name: String,
    snapshot_id: Option<String>,
    bundle_sha256: String,
    pr_id: Option<String>,
    pr_number: Option<i64>,
    sandbox_mode: Option<String>,
    message: String,
}

/// Refuses `fixes_notices` ids that are not open upstream-change notices (or that come with a
/// check-in that opens no PR to merge).
/// Branch names a caller may not choose: `main` (a build there would publish without review) and
/// the prefixes IceAge gives its own branches (PRs, A/B trials, scheduled and integration runs,
/// canaries), so a caller cannot take over or pre-seed another run's branch.
pub(crate) fn check_caller_branch_name(b: &str) -> ApiResult<()> {
    validate_identifier(b, false)?;
    const RESERVED: [&str; 5] = ["pr_", "try_", "sched_", "integ_", "canary_"];
    let lower = b.to_ascii_lowercase();
    if lower == "main" || RESERVED.iter().any(|p| lower.starts_with(p)) {
        return Err(ApiError::bad_request(format!(
            "branch name {b:?} is reserved: choose a name that is not main and does not start with \
             {}",
            RESERVED.join(", ")
        )));
    }
    Ok(())
}

fn check_fixed_notices(state: &AppState, ids: &[String], opens_pr: bool) -> ApiResult<()> {
    if ids.is_empty() {
        return Ok(());
    }
    if !opens_pr {
        return Err(ApiError::bad_request(
            "fixes_notices needs a check-in that opens a PR (open_pr is false)",
        ));
    }
    if ids.len() > input_pins::MAX_FIXED_NOTICES {
        return Err(ApiError::bad_request(format!(
            "fixes_notices names {} notices; at most {} per PR",
            ids.len(),
            input_pins::MAX_FIXED_NOTICES
        )));
    }
    // Look each id up directly: a list of recent alerts would miss an older notice.
    for id in ids {
        let is_notice = state
            .db
            .get_alert_by_id(id)?
            .is_some_and(|a| a.category == AlertCategory::UpstreamChange.as_str());
        if !is_notice {
            return Err(ApiError::bad_request(format!(
                "fixes_notices: {id:?} is not an upstream-change notice"
            )));
        }
    }
    Ok(())
}

async fn checkin_table(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path((catalog_id, fqn)): Path<(String, String)>,
    Json(req): Json<CheckinInput>,
) -> ApiResult<Json<CheckinResponseDto>> {
    user.require(Role::Engineer, "table.checkin")?;
    validate_identifier(&fqn, true)?;
    let opening = req.open_pr.unwrap_or(true);
    // A build that opens no PR is reviewed by nobody: agent tokens must open one.
    if !opening && user.0.agent {
        return Err(ApiError::forbidden(
            "agent tokens must open a PR to check in (open_pr cannot be false)",
        ));
    }
    if let Some(b) = req
        .branch_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        check_caller_branch_name(b)?;
    }
    check_fixed_notices(&state, &req.fixes_notices, opening)?;
    let cat = state.catalog_record(&catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let keyring = state.keyring()?;
    let (_key_rec, signing_key) = state.load_signing_key(req.signing_key_id.as_deref())?;

    let (payload, signed_props, bundle_sha, git_repo_id, git_ref, git_commit_sha) =
        if let Some(ref fg) = req.from_git {
            let repo = state
                .db
                .list_git_repos()?
                .into_iter()
                .find(|r| r.id == fg.repo_id || r.name == fg.repo_id)
                .ok_or_else(|| {
                    ApiError::not_found(format!("Git repo {:?} not found", fg.repo_id))
                })?;
            let repo_path = sync_repo(&repo, &state.repos_dir()).await?;
            let remote_url = (repo.source_type == "remote").then_some(repo.location.as_str());
            let packaged = package_from_git(
                &repo.id,
                &repo_path,
                remote_url,
                &fg.git_ref,
                fg.subpath.as_deref(),
                &signing_key,
                Some(&keyring),
                Some(&fqn),
            )
            .await?;
            let payload = packaged.bundle.pack()?;
            (
                payload,
                packaged.signed_props,
                packaged.sha256,
                Some(repo.id),
                Some(fg.git_ref.clone()),
                Some(packaged.provenance.commit_sha),
            )
        } else {
            let bundle = build_inline_bundle(
                std::slice::from_ref(&fqn),
                req.name.as_deref(),
                &req.version,
                &req.kind,
                req.runtime.as_deref(),
                req.protocol.as_deref(),
                &req.entrypoint,
                &req.code,
                &req.extra_files,
                &req.inputs,
                req.schedule.as_deref(),
                &req.gates,
                &req.output_schema,
            )?;
            let sha = bundle.sha256()?;
            let signed_props = sign_bundle(&bundle, &signing_key)?;
            let payload = bundle.pack()?;
            (payload, signed_props, sha, None, None, None)
        };

    // Pins for the inputs the caller named; the others stay on current `main`.
    let pins = if req.input_pins.is_empty() {
        None
    } else {
        let manifest = Bundle::unpack(&payload)?.manifest()?;
        let pins = input_pins::with_current_pins(&rest, &manifest, &req.input_pins).await?;
        Some((pins, manifest.inputs))
    };
    // Notices the PR answers must be about its own tables; checked before it is opened.
    if !req.fixes_notices.is_empty() {
        let targets = Bundle::unpack(&payload)?.manifest()?.targets();
        input_pins::validate_fixed_notices(&state.db, &cat.id, &targets, &req.fixes_notices)?;
    }
    // A PR built on pinned snapshots gets its pins recorded under its branch before it exists,
    // so it can never be without them.
    let branch_name = match (&pins, req.branch_name.clone()) {
        (Some((p, inputs)), b) if opening => {
            let b = b.unwrap_or_else(|| {
                format!(
                    "pr_pinned_{}",
                    &uuid::Uuid::new_v4().simple().to_string()[..12]
                )
            });
            let named: BTreeMap<String, i64> = p
                .iter()
                .filter(|(a, _)| req.input_pins.contains_key(*a))
                .map(|(a, id)| (a.clone(), *id))
                .collect();
            input_pins::record_input_pins_for_branch(&state.db, &b, &named, inputs, None)?;
            Some(b)
        }
        (_, b) => b,
    };

    let pinned_branch = branch_name.clone();
    if opening {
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
        let details = open_pr(
            &cicd_ctx,
            OpenPrRequest {
                title: req
                    .pr_title
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| format!("Update {fqn} (v{})", req.version)),
                description: req.pr_description.unwrap_or_default(),
                author: user.actor_name(),
                payload,
                signed_props,
                branch_name,
                git_repo_id,
                git_ref,
                git_commit_sha,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
                pins_override: pins.as_ref().map(|(p, _)| p.clone()),
            },
        )
        .await;
        let details = match details {
            Ok(d) => d,
            Err(e) => {
                // No PR came of it: its branch's pins must not attach to a later PR.
                if let (Some(_), Some(b)) = (&pins, &pinned_branch) {
                    let _ = state
                        .db
                        .delete_kv(&format!("{}{b}", input_pins::BRANCH_PINS_PREFIX));
                }
                return Err(e.into());
            }
        };
        if let Some((_, inputs)) = &pins {
            input_pins::record_input_pins(&state.db, &details.pr, &req.input_pins, inputs, None)?;
        }
        input_pins::link_fixed_notices(&state.db, &details.pr, &req.fixes_notices)?;
        record_audit(
            &state,
            &user,
            "pr.open",
            "pull_request",
            Some(details.pr.id.clone()),
            Some(cat.id.clone()),
            "SUCCESS",
            200,
            serde_json::json!({
                "pr_number": details.pr.number,
                "title": details.pr.title,
                "author": details.pr.author,
                "status": details.pr.status,
                "targets": [fqn.clone()],
                "input_pins": req.input_pins,
                "fixes_notices": req.fixes_notices,
            }),
        );

        let head_snap = details
            .pr
            .head_snapshots_json
            .as_object()
            .and_then(|m| m.get(&fqn))
            .and_then(|v| v.as_i64())
            .map(|id| id.to_string());

        Ok(Json(CheckinResponseDto {
            ok: true,
            branch_name: details.pr.branch_name.clone(),
            snapshot_id: head_snap,
            bundle_sha256: bundle_sha,
            pr_id: Some(details.pr.id),
            pr_number: Some(details.pr.number),
            sandbox_mode: None,
            message: format!(
                "Opened PR #{} on branch {}",
                details.pr.number, details.pr.branch_name
            ),
        }))
    } else {
        let branch = req
            .branch_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("chk_{}", &bundle_sha[..10]));
        let exec_ctx = ExecContext {
            catalog_id: &cat.id,
            rest: &rest,
            router: &router,
            sail: sail.as_ref(),
            keyring: &keyring,
            plugins: Some(state.plugins.clone()),
        };
        let res = execute_bundle_on_branch(
            &exec_ctx,
            &payload,
            &signed_props,
            Some(&fqn),
            &BuildBranchOptions {
                branch: branch.clone(),
                run_id: None,
                require_active_signer: false,
                polyglot: state.polyglot.clone(),
                fuel: None,
                fail_on_gate: true,
                pins_override: pins.map(|(p, _)| p),
            },
        )
        .await?;
        let first_out = res.outputs.first();
        let snap_id = first_out.map(|o| o.snapshot_id.to_string());
        let sandbox_mode = first_out
            .and_then(|o| o.sandbox_mode)
            .map(|m| match m {
                iceage_exec::polyglot::SandboxMode::ContainerIsolated => "container_isolated",
                iceage_exec::polyglot::SandboxMode::DevFallback => "dev_fallback",
            })
            .map(str::to_string);

        Ok(Json(CheckinResponseDto {
            ok: true,
            branch_name: res.branch,
            snapshot_id: snap_id,
            bundle_sha256: res.bundle_sha256,
            pr_id: None,
            pr_number: None,
            sandbox_mode,
            message: format!("Built on branch {branch}"),
        }))
    }
}

#[allow(clippy::too_many_arguments)]
fn build_inline_bundle(
    targets: &[String],
    name: Option<&str>,
    version: &str,
    kind: &str,
    runtime: Option<&str>,
    protocol: Option<&str>,
    entrypoint: &str,
    code: &str,
    extra_files: &BTreeMap<String, String>,
    inputs: &BTreeMap<String, String>,
    schedule: Option<&str>,
    gates: &[serde_json::Value],
    output_schema: &BTreeMap<String, String>,
) -> ApiResult<Bundle> {
    if targets.is_empty() {
        return Err(ApiError::bad_request(
            "At least one target table is required",
        ));
    }
    for t in targets {
        validate_identifier(t, true)?;
    }

    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let entry_bytes = if kind == "wasm" {
        let cleaned: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        B64.decode(cleaned.as_bytes())
            .map_err(|e| ApiError::bad_request(format!("Invalid base64 WASM payload: {e}")))?
    } else {
        code.as_bytes().to_vec()
    };
    files.insert(entrypoint.to_string(), entry_bytes);
    for (k, v) in extra_files {
        files.insert(k.clone(), v.as_bytes().to_vec());
    }

    let primary = &targets[0];
    let short_name = name
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| primary.rsplit('.').next().unwrap_or(primary).to_string());

    let mut manifest_obj = if targets.len() == 1 {
        serde_json::json!({
            "name": short_name,
            "version": version,
            "kind": kind,
            "target": primary,
            "entrypoint": entrypoint,
            "inputs": inputs,
            "gates": gates,
        })
    } else {
        let outputs: Vec<serde_json::Value> = targets
            .iter()
            .enumerate()
            .map(|(idx, t)| {
                let out_name = t
                    .rsplit('.')
                    .next()
                    .map(|s| format!("{s}_{idx}"))
                    .unwrap_or_else(|| format!("out_{idx}"));
                serde_json::json!({
                    "name": out_name,
                    "target": t,
                    "entrypoint": entrypoint,
                    "gates": gates,
                })
            })
            .collect();
        serde_json::json!({
            "name": short_name,
            "version": version,
            "kind": kind,
            "inputs": inputs,
            "outputs": outputs,
            "gates": gates,
        })
    };
    let obj = manifest_obj.as_object_mut().unwrap();
    if let Some(rt) = runtime.filter(|s| !s.trim().is_empty()) {
        obj.insert("runtime".into(), serde_json::Value::String(rt.to_string()));
    }
    if let Some(proto) = protocol.filter(|s| !s.trim().is_empty()) {
        obj.insert(
            "protocol".into(),
            serde_json::Value::String(proto.to_string()),
        );
    }
    if let Some(sched) = schedule.filter(|s| !s.trim().is_empty()) {
        obj.insert(
            "schedule".into(),
            serde_json::Value::String(sched.to_string()),
        );
    }
    if !output_schema.is_empty() {
        obj.insert(
            "output_schema".into(),
            serde_json::to_value(output_schema).unwrap(),
        );
    }

    files.insert(
        "manifest.json".to_string(),
        serde_json::to_vec_pretty(&manifest_obj).map_err(IceAgeError::from)?,
    );
    Ok(Bundle::new(files)?)
}

#[derive(Deserialize)]
struct ReproduceInput {
    #[serde(default, deserialize_with = "deserialize_opt_i64_flexible")]
    snapshot_id: Option<i64>,
}

#[derive(Serialize)]
struct ReproduceResponseDto {
    reproduced: bool,
    snapshot_id: String,
    diff_rows: i64,
    elapsed_ms: u64,
    details: Option<String>,
}

async fn reproduce_table_handler(
    State(state): State<AppState>,
    Path((catalog_id, fqn)): Path<(String, String)>,
    body: Option<Json<ReproduceInput>>,
) -> ApiResult<Json<ReproduceResponseDto>> {
    validate_identifier(&fqn, true)?;
    let cat = state.catalog_record(&catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let keyring = state.keyring()?;

    let req_snap = body.and_then(|b| b.0.snapshot_id);
    let resolved_snap = match req_snap {
        Some(id) => id,
        None => rest
            .load_table_fqn(&fqn)
            .await?
            .metadata
            .current_snapshot()
            .map(|s| s.snapshot_id)
            .ok_or_else(|| ApiError::not_found(format!("table {fqn} has no snapshots")))?,
    };

    let t0 = Instant::now();
    let exec_ctx = ExecContext {
        catalog_id: &cat.id,
        rest: &rest,
        router: &router,
        sail: sail.as_ref(),
        keyring: &keyring,
        plugins: Some(state.plugins.clone()),
    };
    let (reproduced, diff) =
        reproduce_snapshot(&exec_ctx, &fqn, Some(resolved_snap), &state.polyglot).await?;

    Ok(Json(ReproduceResponseDto {
        reproduced,
        snapshot_id: resolved_snap.to_string(),
        diff_rows: diff.symmetric_diff_count,
        elapsed_ms: t0.elapsed().as_millis() as u64,
        details: Some(format!(
            "left_only={}, right_only={}",
            diff.left_only_count, diff.right_only_count
        )),
    }))
}

#[derive(Deserialize)]
struct RevertInput {
    #[serde(default, deserialize_with = "deserialize_opt_i64_flexible")]
    snapshot_id: Option<i64>,
    #[serde(default)]
    run_id: Option<String>,
    #[serde(default)]
    hold: Option<bool>,
    /// Why the revert was made; recorded in the audit log.
    #[serde(default)]
    reason: Option<String>,
    /// Revert without `snapshot_id` even if that drops commits IceAge did not write.
    #[serde(default)]
    force: bool,
    /// Not supported on this route: previews use `GET .../revert-plan`. Accepted only so a
    /// request that asks for a preview is refused instead of being carried out.
    #[serde(default)]
    dry_run: Option<bool>,
}

#[derive(Deserialize)]
struct RevertPlanQuery {
    #[serde(default, deserialize_with = "deserialize_opt_i64_flexible")]
    snapshot_id: Option<i64>,
}

#[derive(Serialize)]
struct RevertResponseDto {
    ok: bool,
    fqn: String,
    reverted_to_snapshot_id: String,
    hold: bool,
    elapsed_ms: u64,
    /// Why that snapshot was chosen.
    explanation: Option<String>,
    /// Set when `hold` is true: scheduled runs are paused and how to resume them.
    hold_note: Option<String>,
}

/// `GET …/revert-plan`: which snapshot a revert would restore, why, and which commits it would
/// drop. Read-only. (A separate route rather than a flag on the POST, so a client talking to a
/// server that lacks it gets a 404 instead of a real revert.)
async fn revert_plan_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path((catalog_id, fqn)): Path<(String, String)>,
    Query(q): Query<RevertPlanQuery>,
) -> ApiResult<Json<iceage_cicd::pr::RevertPlan>> {
    user.require(Role::Approver, "table.revert_plan")?;
    validate_identifier(&fqn, true)?;
    let cat = state.catalog_record(&catalog_id)?;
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
    let loaded = rest.load_table_fqn(&fqn).await?;
    Ok(Json(
        iceage_cicd::pr::plan_revert(&cicd_ctx, &fqn, &loaded.metadata, q.snapshot_id).await?,
    ))
}

async fn revert_table_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path((catalog_id, fqn)): Path<(String, String)>,
    Json(req): Json<RevertInput>,
) -> ApiResult<Json<RevertResponseDto>> {
    user.require(Role::Approver, "table.revert")?;
    validate_identifier(&fqn, true)?;
    if req.dry_run == Some(true) {
        return Err(ApiError::bad_request(
            "dry_run is not supported here; nothing was changed. Use GET \
             /api/catalogs/{catalog}/tables/{fqn}/revert-plan to preview a revert",
        ));
    }
    let cat = state.catalog_record(&catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let keyring = state.keyring()?;
    let hold = req.hold.unwrap_or(true);

    let t0 = Instant::now();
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

    let outcome = revert_table(
        &cicd_ctx,
        if req.run_id.is_some() {
            None
        } else {
            Some(&fqn)
        },
        req.snapshot_id,
        req.run_id.as_deref(),
        hold,
        req.force,
    )
    .await;
    let outcome = match outcome {
        Ok(o) => o,
        Err(e) => {
            // PARTIAL: some tables of a run were reverted before it stopped (the message lists
            // them). REFUSED: `main` moved after planning, nothing changed. FAILED: anything
            // else, including a refusal to drop foreign commits (nothing changed either).
            let msg = iceage_core::security::redact_secrets(&e.to_string());
            let outcome = if msg.starts_with(iceage_cicd::pr::REVERT_PARTIAL_MARKER) {
                "PARTIAL"
            } else if matches!(e, IceAgeError::Conflict(_)) {
                "REFUSED"
            } else {
                "FAILED"
            };
            let api_err: crate::error::ApiError = e.into();
            record_audit(
                &state,
                &user,
                "table.revert",
                "table",
                Some(fqn.clone()),
                Some(cat.id.clone()),
                outcome,
                api_err.status.as_u16() as i64,
                serde_json::json!({
                    "requested_snapshot_id": req.snapshot_id.map(|s| s.to_string()),
                    "run_id": req.run_id,
                    "force": req.force,
                    "error": msg,
                }),
            );
            return Err(api_err);
        }
    };

    let reverted_snap = outcome
        .reverted_targets
        .get(&fqn)
        .or_else(|| outcome.reverted_targets.values().next())
        .copied()
        .unwrap_or(0);

    record_audit(
        &state,
        &user,
        "table.revert",
        "table",
        Some(fqn.clone()),
        Some(cat.id.clone()),
        "SUCCESS",
        200,
        serde_json::json!({
            "reverted_to_snapshot_id": reverted_snap.to_string(),
            "hold": outcome.hold_applied,
            "run_id": req.run_id,
            "reason": req.reason.as_deref().map(str::trim).filter(|r| !r.is_empty()),
        }),
    );

    let explanation = outcome
        .explanations
        .get(&fqn)
        .or_else(|| outcome.explanations.values().next())
        .cloned();
    Ok(Json(RevertResponseDto {
        ok: true,
        fqn,
        reverted_to_snapshot_id: reverted_snap.to_string(),
        hold: outcome.hold_applied,
        elapsed_ms: t0.elapsed().as_millis() as u64,
        explanation,
        hold_note: outcome
            .hold_applied
            .then(|| iceage_cicd::pr::HOLD_NOTE.to_string()),
    }))
}

#[derive(Deserialize, Default)]
struct CanaryInput {
    /// Input snapshots to build on (alias -> snapshot id, a string or an integer); inputs not
    /// named stay on their current `main`.
    #[serde(default, deserialize_with = "deserialize_pins_flexible")]
    pins: BTreeMap<String, i64>,
    /// Input snapshots of the control build the head is compared with (same shape as `pins`);
    /// inputs not named use their current `main`.
    #[serde(default, deserialize_with = "deserialize_pins_flexible")]
    base_pins: BTreeMap<String, i64>,
}

#[derive(Serialize)]
struct CanaryGateDto {
    target: String,
    passed: bool,
    failures: Vec<String>,
}

#[derive(Serialize)]
struct CanaryResponseDto {
    /// The build succeeded and every gate passed.
    ok: bool,
    table: String,
    /// What `schema_diff` and `row_diff` compare the head with: a control build of the same code.
    baseline: &'static str,
    /// Input snapshots of the head build.
    pins_used: BTreeMap<String, String>,
    /// Input snapshots of the control build.
    control_pins_used: BTreeMap<String, String>,
    /// Set when the control build failed; then there is no head build and no diff.
    control_error: Option<String>,
    build_error: Option<String>,
    gate_results: Vec<CanaryGateDto>,
    schema_diff: Vec<SchemaDiffItemDto>,
    row_diff: Option<RowDiffDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    row_diff_error: Option<String>,
    /// Columns the table's SQL code reads, per input alias (`"*"` for `SELECT *`, `"?"` for
    /// columns that cannot be tied to one input). Empty for code that is not SQL.
    columns_used: BTreeMap<String, Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    columns_used_error: Option<String>,
    elapsed_ms: u64,
}

/// Builds the table's current code on temporary branch `canary_<id>` against the given input
/// snapshots and, as a control, against `base_pins`, reports what differs between the two, and
/// drops both branches. A failed build is
/// a normal answer (`ok: false`, `build_error` set), not an HTTP error.
async fn canary_table_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path((catalog_id, fqn)): Path<(String, String)>,
    body: Option<Json<CanaryInput>>,
) -> ApiResult<Json<CanaryResponseDto>> {
    user.require(Role::Engineer, "table.canary")?;
    validate_identifier(&fqn, true)?;
    let (requested, base_requested) = body.map(|b| (b.0.pins, b.0.base_pins)).unwrap_or_default();
    let cat = state.catalog_record(&catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let keyring = state.keyring()?;
    let t0 = Instant::now();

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
    let c = iceage_cicd::canary::run_canary(&cicd_ctx, &fqn, &requested, &base_requested).await?;
    let ok = c.ok();
    let row_diff = c.row_diff.map(|r| RowDiffDto {
        base_rows: r.base_rows,
        head_rows: r.head_rows,
        except_all_count: r.diff.symmetric_diff_count,
        delta_percent: (r.base_rows > 0)
            .then(|| (r.head_rows - r.base_rows).abs() as f64 / r.base_rows as f64 * 100.0),
        sample_added: r.diff.added_sample,
        sample_removed: r.diff.removed_sample,
    });
    Ok(Json(CanaryResponseDto {
        ok,
        table: fqn,
        baseline: c.baseline,
        pins_used: c
            .pins_used
            .iter()
            .map(|(a, id)| (a.clone(), id.to_string()))
            .collect(),
        control_pins_used: c
            .control_pins_used
            .iter()
            .map(|(a, id)| (a.clone(), id.to_string()))
            .collect(),
        control_error: c.control_error.map(|e| redact_secrets(&e)),
        build_error: c.build_error.map(|e| redact_secrets(&e)),
        gate_results: c
            .gate_results
            .into_iter()
            .map(|g| CanaryGateDto {
                target: g.target,
                passed: g.failures.is_empty(),
                failures: g.failures,
            })
            .collect(),
        schema_diff: c
            .schema_diff
            .as_ref()
            .map(schema_diff_items)
            .unwrap_or_default(),
        row_diff,
        row_diff_error: c.row_diff_error.map(|e| redact_secrets(&e)),
        columns_used: c.columns_used,
        columns_used_error: c.columns_used_error,
        elapsed_ms: t0.elapsed().as_millis() as u64,
    }))
}

#[derive(Deserialize)]
struct HoldInput {
    hold: bool,
}

async fn set_hold_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path((catalog_id, fqn)): Path<(String, String)>,
    Json(req): Json<HoldInput>,
) -> ApiResult<Json<serde_json::Value>> {
    user.require(Role::Approver, "table.hold")?;
    validate_identifier(&fqn, true)?;
    let cat = state.catalog_record(&catalog_id)?;
    let rest = state.rest_client(&cat);
    if req.hold {
        let mut props = BTreeMap::new();
        props.insert(HOLD_PROPERTY.to_string(), "true".to_string());
        rest.set_properties(&fqn, props).await?;
    } else {
        rest.remove_properties(
            &fqn,
            vec![
                HOLD_PROPERTY.to_string(),
                iceage_cicd::scheduler::HOLD_REASON_PROPERTY.to_string(),
            ],
        )
        .await?;
    }
    record_audit(
        &state,
        &user,
        if req.hold {
            "table.hold_enable"
        } else {
            "table.hold_release"
        },
        "table",
        Some(fqn),
        Some(cat.id),
        "SUCCESS",
        200,
        serde_json::json!({ "hold": req.hold }),
    );
    Ok(Json(serde_json::json!({ "ok": true, "hold": req.hold })))
}

#[derive(Deserialize)]
struct SqlInput {
    sql: String,
}

async fn run_sql_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    headers: HeaderMap,
    Path((catalog_id, fqn)): Path<(String, String)>,
    Json(req): Json<SqlInput>,
) -> ApiResult<Json<QueryResultDto>> {
    user.require(Role::Viewer, "table.sql")?;
    let trimmed = req.sql.trim();
    // Every query is audited: who, which catalog, a hash and a short prefix of the text, and
    // whether it ran.
    let sql_digest = hex::encode(Sha256::digest(trimmed.as_bytes()));
    let sql_prefix: String = redact_secrets(trimmed).chars().take(200).collect();
    let audit = |outcome: &str, status: u16, extra: serde_json::Value| {
        let mut details = serde_json::json!({
            "fqn": fqn,
            "sql_sha256": sql_digest,
            "sql_prefix": sql_prefix,
            "sql_bytes": trimmed.len(),
        });
        if let (Some(d), Some(e)) = (details.as_object_mut(), extra.as_object()) {
            d.extend(e.clone());
        }
        record_audit(
            &state,
            &user,
            "table.sql",
            "table",
            Some(fqn.clone()),
            Some(catalog_id.clone()),
            outcome,
            status as i64,
            details,
        );
    };
    // Viewers may call this route and the engine writes straight to `main`, so only a single
    // read-only query may reach it (see `iceage_core::sql_guard`).
    if let Err(e) = iceage_core::sql_guard::validate_read_only_query(trimmed) {
        let err = ApiError::from(e);
        audit("DENIED", 400, serde_json::json!({ "reason": err.message }));
        return Err(err);
    }
    match run_sql_preview(&state, &headers, &catalog_id, trimmed).await {
        Ok(res) => {
            audit(
                "SUCCESS",
                200,
                serde_json::json!({ "row_count": res.row_count, "elapsed_ms": res.elapsed_ms }),
            );
            Ok(Json(res))
        }
        Err(err) => {
            audit(
                "FAILED",
                err.status.as_u16(),
                serde_json::json!({ "reason": err.message }),
            );
            Err(err)
        }
    }
}

async fn run_sql_preview(
    state: &AppState,
    headers: &HeaderMap,
    catalog_id: &str,
    trimmed: &str,
) -> ApiResult<QueryResultDto> {
    let cat = state.catalog_record(catalog_id)?;
    let sail = state
        .sail_client(&cat)?
        .ok_or_else(|| IceAgeError::SailNotConfigured(cat.id.clone()))?;

    let t0 = Instant::now();
    let batches = sail.sql_query(trimmed).await?;
    let columns: Vec<String> = batches
        .first()
        .map(|b| {
            b.schema()
                .fields()
                .iter()
                .map(|f| f.name().clone())
                .collect()
        })
        .unwrap_or_default();
    let rows = batches_to_json_rows(&batches, 500);
    let row_count = rows.len();

    // Passively record LTS/channel consumer heartbeat when querying a tracked channel target_fqn
    let consumer_hdr = headers
        .get("x-iceage-consumer")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let _ = state.channels.record_passive_sql_read(
        &cat.id,
        trimmed,
        consumer_hdr,
        "sail",
        row_count as i64,
    );

    Ok(QueryResultDto {
        columns,
        rows,
        row_count,
        elapsed_ms: t0.elapsed().as_millis() as u64,
    })
}

// ---------------------------------------------------------------------------
// 4. Lineage & Migrations
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct LineageNodeDto {
    id: String,
    fqn: String,
    catalog_id: String,
    namespace: String,
    name: String,
    node_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    code_status: Option<&'static str>,
    hold: bool,
    health_score: Option<i64>,
}

#[derive(Serialize)]
struct LineageResponseDto {
    nodes: Vec<LineageNodeDto>,
    edges: Vec<iceage_storage::lineage::LineageEdge>,
}

#[derive(Serialize)]
struct TransitiveDependentDto {
    fqn: String,
    depth: usize,
    catalog_id: String,
}

#[derive(Serialize)]
struct BlastRadiusDto {
    target: String,
    direct_dependents: Vec<String>,
    transitive_dependents: Vec<TransitiveDependentDto>,
    affected_schemas: Vec<String>,
    affected_catalogs: Vec<String>,
    affected_views: Vec<String>,
    held_tables: Vec<String>,
    scheduled_pipelines_impacted: Vec<String>,
}

async fn build_lineage_graph_for_catalog(
    state: &AppState,
    catalog_id: &str,
) -> ApiResult<(
    LineageGraph,
    HashMap<String, &'static str>,
    HashMap<String, i64>,
)> {
    let cat = state.catalog_record(catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let keyring = state.keyring()?;

    let health_map: HashMap<String, i64> = state
        .db
        .list_latest_asset_health(Some(&cat.id))?
        .into_iter()
        .map(|h| (h.asset_fqn, h.score))
        .collect();

    let mut table_inputs = Vec::new();
    let mut code_statuses: HashMap<String, &'static str> = HashMap::new();

    let nss = rest.list_namespaces().await.unwrap_or_default();
    for ns_parts in nss {
        let ns = ns_parts.join(".");
        for ident in rest.list_tables(&ns).await.unwrap_or_default() {
            let fqn = ident.fqn();
            if let Ok(loaded) = rest.load_table_fqn(&fqn).await {
                let mut manifest = None;
                if let Ok(Ok(code)) = find_code(&router, &loaded.metadata, None).await {
                    if let Ok(bundle) = Bundle::unpack(&code.payload) {
                        manifest = bundle.manifest().ok();
                    }
                    let targets_table = manifest
                        .as_ref()
                        .is_some_and(|m| iceage_core::keyring::manifest_targets_table(m, &fqn));
                    let st = match iceage_core::keyring::verify_signature_raw(
                        &code.payload,
                        &code.properties,
                    ) {
                        Ok(signer) => match keyring.get_by_pubkey(&signer) {
                            Some(k) if k.status == KeyStatus::Revoked => "REVOKED_SIGNER",
                            Some(_) if !targets_table => "TARGET_MISMATCH",
                            Some(_) => "SIGNED_VERIFIED",
                            None => "UNREGISTERED_SIGNER",
                        },
                        Err(_) => "REVOKED_SIGNER",
                    };
                    code_statuses.insert(fqn.clone(), st);
                }
                let held = loaded.metadata.is_held();
                table_inputs.push(LineageTableInput {
                    catalog_id: cat.id.clone(),
                    fqn,
                    location: loaded.metadata.location,
                    held,
                    is_view: false,
                    manifest,
                });
            }
        }
        for v_ident in rest.list_views(&ns).await.unwrap_or_default() {
            let v_fqn = v_ident.fqn();
            table_inputs.push(LineageTableInput {
                catalog_id: cat.id.clone(),
                fqn: v_fqn,
                location: String::new(),
                held: false,
                is_view: true,
                manifest: None,
            });
        }
    }

    let integ_inputs: Vec<LineageIntegrationInput> = state
        .db
        .list_integrations()?
        .into_iter()
        .filter(|i| i.target_catalog_id == cat.id)
        .map(|i| {
            let src = i
                .config_json
                .get("uri_prefix")
                .or_else(|| i.config_json.get("source_uri"))
                .or_else(|| i.config_json.get("uri"))
                .or_else(|| i.config_json.get("url"))
                .or_else(|| i.config_json.get("table"))
                .and_then(|v| v.as_str())
                .unwrap_or(&i.connector_type)
                .to_string();
            LineageIntegrationInput {
                name: i.name,
                source_uri: src,
                target_catalog_id: i.target_catalog_id,
                target_table: i.target_table,
            }
        })
        .collect();

    let mig_inputs: Vec<LineageMigrationInput> = state
        .db
        .list_migrations()?
        .into_iter()
        .filter(|m| m.catalog_id == cat.id && m.status != "RETIRED")
        .map(|m| LineageMigrationInput {
            catalog_id: m.catalog_id,
            v1_table: m.v1_table,
            v2_table: m.v2_table,
            compat_view: m.compat_view,
        })
        .collect();

    let graph = LineageGraph::build(&table_inputs, &integ_inputs, &mig_inputs);
    Ok((graph, code_statuses, health_map))
}

async fn get_lineage(
    State(state): State<AppState>,
    Path(catalog_id): Path<String>,
) -> ApiResult<Json<LineageResponseDto>> {
    let (graph, code_statuses, health_map) =
        build_lineage_graph_for_catalog(&state, &catalog_id).await?;

    let nodes = graph
        .nodes
        .into_iter()
        .map(|n| {
            let node_type = match n.kind {
                NodeKind::Table => "Table",
                NodeKind::View => "View",
                NodeKind::MaterializedView => "MaterializedView",
                NodeKind::IntegrationSource => "IntegrationSource",
                NodeKind::ExternalBucket => "ExternalBucket",
            };
            let short = n.label.rsplit('.').next().unwrap_or(&n.label).to_string();
            let health_score = health_map.get(&n.id).copied();
            let code_status = code_statuses.get(&n.id).copied();
            LineageNodeDto {
                id: n.id,
                fqn: n.label,
                catalog_id: n.catalog_id,
                namespace: n.namespace,
                name: short,
                node_type,
                code_status,
                hold: n.held,
                health_score,
            }
        })
        .collect();

    Ok(Json(LineageResponseDto {
        nodes,
        edges: graph.edges,
    }))
}

async fn get_blast_radius(
    State(state): State<AppState>,
    Path((catalog_id, fqn)): Path<(String, String)>,
) -> ApiResult<Json<BlastRadiusDto>> {
    let (graph, _, _) = build_lineage_graph_for_catalog(&state, &catalog_id).await?;
    let br = graph.blast_radius(&fqn);
    Ok(Json(map_blast_radius(&br)))
}

fn map_blast_radius(br: &BlastRadiusReport) -> BlastRadiusDto {
    BlastRadiusDto {
        target: br.root_fqn.clone(),
        direct_dependents: br.direct_dependents.clone(),
        transitive_dependents: br
            .transitive_dependents
            .iter()
            .map(|d| TransitiveDependentDto {
                fqn: d.id.clone(),
                depth: d.depth,
                catalog_id: d.catalog_id.clone(),
            })
            .collect(),
        affected_schemas: br.affected_schemas.clone(),
        affected_catalogs: br.affected_catalogs.clone(),
        affected_views: br.affected_views.clone(),
        held_tables: br.held_tables.clone(),
        scheduled_pipelines_impacted: br.scheduled_pipelines_impacted.clone(),
    }
}

async fn list_migrations(State(state): State<AppState>) -> ApiResult<Json<Vec<MigrationRecord>>> {
    Ok(Json(state.migrations.list_migrations()?))
}

async fn create_migration(
    State(state): State<AppState>,
    Json(req): Json<CreateMigrationRequest>,
) -> ApiResult<Json<MigrationRecord>> {
    let cat = state.catalog_record(&req.catalog_id)?;
    let rest = state.rest_client(&cat);
    let sail = state.sail_client(&cat)?;
    let rec = state
        .migrations
        .create_migration(&rest, sail.as_ref(), req)
        .await?;
    Ok(Json(rec))
}

#[derive(Deserialize)]
struct AdvanceMigrationInput {
    #[serde(default)]
    status: Option<String>,
}

async fn advance_migration(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<AdvanceMigrationInput>>,
) -> ApiResult<Json<MigrationRecord>> {
    let status = body.and_then(|b| b.0.status);
    Ok(Json(
        state.migrations.advance_migration(&id, status.as_deref())?,
    ))
}

async fn retire_migration(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<MigrationRecord>> {
    let mig = state
        .migrations
        .get_migration(&id)?
        .ok_or_else(|| ApiError::not_found(format!("Migration {id:?} not found")))?;
    let cat = state.catalog_record(&mig.catalog_id)?;
    let rest = state.rest_client(&cat);
    let sail = state.sail_client(&cat)?;
    let retired = state
        .migrations
        .retire_migration(&rest, sail.as_ref(), &state.alerts, &id)
        .await?;
    Ok(Json(retired))
}

// ---------------------------------------------------------------------------
// 5. Pull Requests & A/B
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct SchemaDiffItemDto {
    column: String,
    change: &'static str,
    before_type: Option<String>,
    after_type: Option<String>,
    breaking: bool,
}

/// The changed columns of one table, in the shape of a PR's `schema_diff`.
fn schema_diff_items(sd: &SchemaDiff) -> Vec<SchemaDiffItemDto> {
    let mut items = Vec::new();
    for col in &sd.added_columns {
        items.push(SchemaDiffItemDto {
            column: col.name.clone(),
            change: "added",
            before_type: None,
            after_type: Some(col.data_type.clone()),
            breaking: col.required,
        });
    }
    for col in &sd.removed_columns {
        items.push(SchemaDiffItemDto {
            column: col.name.clone(),
            change: "removed",
            before_type: Some(col.data_type.clone()),
            after_type: None,
            breaking: true,
        });
    }
    for tc in &sd.type_changes {
        items.push(SchemaDiffItemDto {
            column: tc.column.clone(),
            change: "type_changed",
            before_type: Some(tc.from_type.clone()),
            after_type: Some(tc.to_type.clone()),
            breaking: tc.breaking,
        });
    }
    for nc in &sd.nullability_tightened {
        items.push(SchemaDiffItemDto {
            column: nc.clone(),
            change: "nullability_changed",
            before_type: Some("nullable".into()),
            after_type: Some("required".into()),
            breaking: true,
        });
    }
    items
}

#[derive(Serialize)]
struct RowDiffDto {
    base_rows: i64,
    head_rows: i64,
    except_all_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    delta_percent: Option<f64>,
    sample_added: Vec<serde_json::Map<String, serde_json::Value>>,
    sample_removed: Vec<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Serialize)]
struct GuardrailVerdictDto {
    passed: bool,
    violations: Vec<String>,
    warnings: Vec<String>,
}

#[derive(Serialize)]
struct PrDiffSummaryDto {
    code_diff: Option<String>,
    schema_diff: Vec<SchemaDiffItemDto>,
    row_diff: Option<RowDiffDto>,
    guardrail_verdict: Option<GuardrailVerdictDto>,
    /// Gates or contracts this PR removes or loosens ("target: what changed").
    weakened_checks: Vec<String>,
    /// Guardrail messages that an approval from the right person would resolve.
    awaiting_review: Vec<String>,
    /// How the row-diff baseline was produced, for the primary target.
    comparison: Option<PrComparisonDto>,
}

#[derive(Serialize)]
struct PrComparisonDto {
    mode: String,
    note: String,
    candidate_inputs: BTreeMap<String, String>,
    main_inputs: Option<BTreeMap<String, String>>,
    control_snapshot_id: Option<String>,
}

#[derive(Serialize)]
struct ApprovalDto {
    approver: String,
    approved_at: Option<String>,
    agent: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    assessment: Option<iceage_cicd::pr::Assessment>,
}

#[derive(Serialize)]
struct WorkflowRunDto {
    id: String,
    workflow_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    workflow_name: Option<String>,
    trigger_type: String,
    trigger_ref: Option<String>,
    pr_id: Option<String>,
    status: String,
    started_at: String,
    finished_at: Option<String>,
    summary_json: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    steps: Option<Vec<WorkflowStepRecord>>,
}

#[derive(Serialize)]
struct PullRequestDto {
    id: String,
    number: i64,
    title: String,
    description: String,
    catalog_id: String,
    author: String,
    status: String,
    branch_name: String,
    targets: Vec<String>,
    base_snapshots: BTreeMap<String, serde_json::Value>,
    head_snapshots: BTreeMap<String, String>,
    bundle_sha256: String,
    git_repo_id: Option<String>,
    git_ref: Option<String>,
    git_commit_sha: Option<String>,
    diff_summary: Option<PrDiffSummaryDto>,
    blast_radius: Option<BlastRadiusDto>,
    approvals: Vec<String>,
    approvals_detail: Vec<ApprovalDto>,
    out_of_date: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    workflow_runs: Option<Vec<WorkflowRunDto>>,
    expires_at: Option<String>,
    created_at: String,
    updated_at: String,
    merged_at: Option<String>,
    /// Inputs this PR was built on pinned snapshots of, and where each stands now (detail only).
    #[serde(skip_serializing_if = "Option::is_none")]
    input_pins: Option<Vec<input_pins::PinState>>,
    /// Upstream-change notices this PR answers; merging it resolves them (detail only).
    #[serde(skip_serializing_if = "Option::is_none")]
    fixes_notices: Option<Vec<String>>,
}

fn map_pr_to_dto(pr: PullRequestRecord, wf_runs: Option<Vec<WorkflowRunDto>>) -> PullRequestDto {
    let targets: Vec<String> = serde_json::from_value(pr.targets_json.clone()).unwrap_or_default();
    let raw_base: BTreeMap<String, Option<i64>> =
        serde_json::from_value(pr.base_snapshots_json.clone()).unwrap_or_default();
    let base_snapshots = raw_base
        .into_iter()
        .map(|(k, v)| {
            (
                k,
                match v {
                    Some(id) => serde_json::Value::String(id.to_string()),
                    None => serde_json::Value::Null,
                },
            )
        })
        .collect();
    let raw_head: BTreeMap<String, i64> =
        serde_json::from_value(pr.head_snapshots_json.clone()).unwrap_or_default();
    let head_snapshots = raw_head
        .into_iter()
        .map(|(k, v)| (k, v.to_string()))
        .collect();
    let approvals = iceage_cicd::pr::approver_names(&pr.approvals_json);
    let approvals_detail = iceage_cicd::pr::parse_approvals(&pr.approvals_json)
        .into_iter()
        .map(|a| ApprovalDto {
            approver: a.approver,
            approved_at: a.approved_at,
            agent: a.agent,
            assessment: a.assessment,
        })
        .collect();
    let out_of_date = pr.status == iceage_cicd::pr::PR_OUT_OF_DATE;
    let ids_to_strings = |m: &BTreeMap<String, i64>| -> BTreeMap<String, String> {
        m.iter().map(|(k, v)| (k.clone(), v.to_string())).collect()
    };

    let diff_summary = serde_json::from_value::<CicdPrDiffSummary>(pr.diff_summary_json.clone())
        .ok()
        .map(|ds| {
            let code_diff = if ds.code_diffs.is_empty() {
                None
            } else {
                Some(
                    ds.code_diffs
                        .iter()
                        .map(|c| c.unified_diff.as_str())
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
            };
            let schema_diff = ds
                .schema_diffs
                .values()
                .flat_map(schema_diff_items)
                .collect();
            let base_rows_total: i64 = ds.base_rows.values().sum();
            let head_rows_total: i64 = ds.head_rows.values().sum();
            let except_all_count: i64 = ds.row_diffs.values().map(|r| r.symmetric_diff_count).sum();
            let mut sample_added = Vec::new();
            let mut sample_removed = Vec::new();
            for r in ds.row_diffs.values() {
                sample_added.extend(r.added_sample.iter().cloned());
                sample_removed.extend(r.removed_sample.iter().cloned());
            }
            sample_added.truncate(20);
            sample_removed.truncate(20);
            let delta_percent = if base_rows_total > 0 {
                Some(
                    ((head_rows_total - base_rows_total).abs() as f64 / base_rows_total as f64)
                        * 100.0,
                )
            } else {
                None
            };
            let row_diff = Some(RowDiffDto {
                base_rows: base_rows_total,
                head_rows: head_rows_total,
                except_all_count,
                delta_percent,
                sample_added,
                sample_removed,
            });
            let awaiting_review: Vec<String> = ds
                .guardrails
                .as_ref()
                .map(|g| {
                    g.violations
                        .iter()
                        .filter(|v| iceage_cicd::guardrails::is_review_pending(v))
                        .map(|v| v.message.clone())
                        .collect()
                })
                .unwrap_or_default();
            let guardrail_verdict = ds.guardrails.map(|g| GuardrailVerdictDto {
                passed: g.passed,
                violations: g.violations.into_iter().map(|v| v.message).collect(),
                warnings: ds.gate_failures.clone(),
            });
            let weakened_checks = ds
                .weakened_checks
                .iter()
                .flat_map(|(t, items)| items.iter().map(move |i| format!("{t}: {i}")))
                .collect();
            let primary = targets.first();
            let comparison = primary
                .and_then(|t| ds.comparison.get(t))
                .or_else(|| ds.comparison.values().next())
                .map(|c| PrComparisonDto {
                    mode: c.mode.clone(),
                    note: c.note.clone(),
                    candidate_inputs: ids_to_strings(&c.candidate_inputs),
                    main_inputs: c.main_inputs.as_ref().map(ids_to_strings),
                    control_snapshot_id: c.control_snapshot_id.map(|v| v.to_string()),
                });

            PrDiffSummaryDto {
                code_diff,
                schema_diff,
                row_diff,
                guardrail_verdict,
                weakened_checks,
                awaiting_review,
                comparison,
            }
        });

    let blast_map: BTreeMap<String, BlastRadiusReport> =
        serde_json::from_value(pr.blast_radius_json.clone()).unwrap_or_default();
    let blast_radius = if blast_map.is_empty() {
        None
    } else if blast_map.len() == 1 {
        blast_map.values().next().map(map_blast_radius)
    } else {
        // Merge across multi-table targets
        let mut direct = BTreeSet::new();
        let mut trans_map: BTreeMap<String, TransitiveDependentDto> = BTreeMap::new();
        let mut schemas = BTreeSet::new();
        let mut catalogs = BTreeSet::new();
        let mut views = BTreeSet::new();
        let mut held = BTreeSet::new();
        let mut sched = BTreeSet::new();
        for br in blast_map.values() {
            direct.extend(br.direct_dependents.iter().cloned());
            for d in &br.transitive_dependents {
                trans_map
                    .entry(d.id.clone())
                    .or_insert_with(|| TransitiveDependentDto {
                        fqn: d.id.clone(),
                        depth: d.depth,
                        catalog_id: d.catalog_id.clone(),
                    });
            }
            schemas.extend(br.affected_schemas.iter().cloned());
            catalogs.extend(br.affected_catalogs.iter().cloned());
            views.extend(br.affected_views.iter().cloned());
            held.extend(br.held_tables.iter().cloned());
            sched.extend(br.scheduled_pipelines_impacted.iter().cloned());
        }
        Some(BlastRadiusDto {
            target: targets.join(", "),
            direct_dependents: direct.into_iter().collect(),
            transitive_dependents: trans_map.into_values().collect(),
            affected_schemas: schemas.into_iter().collect(),
            affected_catalogs: catalogs.into_iter().collect(),
            affected_views: views.into_iter().collect(),
            held_tables: held.into_iter().collect(),
            scheduled_pipelines_impacted: sched.into_iter().collect(),
        })
    };

    PullRequestDto {
        id: pr.id,
        number: pr.number,
        title: pr.title,
        description: pr.description,
        catalog_id: pr.catalog_id,
        author: pr.author,
        status: pr.status,
        branch_name: pr.branch_name,
        targets,
        base_snapshots,
        head_snapshots,
        bundle_sha256: pr.bundle_sha256,
        git_repo_id: pr.git_repo_id,
        git_ref: pr.git_ref,
        git_commit_sha: pr.git_commit_sha,
        diff_summary,
        blast_radius,
        approvals,
        approvals_detail,
        out_of_date,
        workflow_runs: wf_runs,
        expires_at: pr.expires_at,
        created_at: pr.created_at,
        updated_at: pr.updated_at,
        merged_at: pr.merged_at,
        input_pins: None,
        fixes_notices: None,
    }
}

fn workflow_name_map(state: &AppState) -> HashMap<String, String> {
    state
        .workflows
        .list_workflows()
        .unwrap_or_default()
        .into_iter()
        .map(|w| (w.id, w.name))
        .collect()
}

fn map_workflow_run(
    run: WorkflowRunRecord,
    wf_names: &HashMap<String, String>,
    steps: Option<Vec<WorkflowStepRecord>>,
) -> WorkflowRunDto {
    let wf_name = wf_names.get(&run.workflow_id).cloned().or_else(|| {
        run.summary_json
            .get("workflow_name")
            .and_then(|v| v.as_str())
            .map(str::to_string)
    });
    WorkflowRunDto {
        id: run.id,
        workflow_id: run.workflow_id,
        workflow_name: wf_name,
        trigger_type: run.trigger_type,
        trigger_ref: run.trigger_ref,
        pr_id: run.pr_id,
        status: run.status,
        started_at: run.started_at,
        finished_at: run.finished_at,
        summary_json: run.summary_json,
        steps,
    }
}

fn map_workflow_runs_with_steps(
    runs: Vec<WorkflowRunWithSteps>,
    wf_names: &HashMap<String, String>,
) -> Vec<WorkflowRunDto> {
    runs.into_iter()
        .map(|r| map_workflow_run(r.run, wf_names, Some(r.steps)))
        .collect()
}

#[derive(Deserialize)]
struct AbCandidateInput {
    #[serde(default)]
    label: Option<String>,
    kind: String,
    #[serde(default)]
    runtime: Option<String>,
    entrypoint: String,
    code: String,
}

#[derive(Deserialize)]
struct CreatePrInput {
    title: String,
    #[serde(default)]
    description: Option<String>,
    catalog_id: String,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    targets: Vec<String>,
    #[serde(default)]
    branch_name: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    runtime: Option<String>,
    #[serde(default)]
    entrypoint: Option<String>,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    inputs: BTreeMap<String, String>,
    #[serde(default)]
    signing_key_id: Option<String>,
    #[serde(default)]
    check_reproduces: Option<bool>,
    #[serde(default)]
    ab_candidates: Vec<AbCandidateInput>,
}

async fn list_prs(State(state): State<AppState>) -> ApiResult<Json<Vec<PullRequestDto>>> {
    let prs = state.db.list_pull_requests()?;
    let wf_names = workflow_name_map(&state);
    let mut out = Vec::with_capacity(prs.len());
    for pr in prs {
        let pr = refresh_pr_freshness(&state, pr).await;
        let runs: Vec<WorkflowRunDto> = state
            .workflows
            .list_runs(Some(&pr.id))
            .unwrap_or_default()
            .into_iter()
            .map(|r| map_workflow_run(r, &wf_names, None))
            .collect();
        out.push(map_pr_to_dto(pr, Some(runs)));
    }
    Ok(Json(out))
}

/// Marks an open PR `OUT_OF_DATE` when main has moved on one of its targets since the branch
/// was built (and clears it again once the branch is updated). Errors leave the PR unchanged:
/// listing PRs must not fail because a catalog is briefly unreachable.
async fn refresh_pr_freshness(state: &AppState, pr: PullRequestRecord) -> PullRequestRecord {
    if !iceage_cicd::pr::is_open_status(&pr.status) {
        return pr;
    }
    let Ok(cat) = state.catalog_record(&pr.catalog_id) else {
        return pr;
    };
    let rest = state.rest_client(&cat);
    match iceage_cicd::pr::refresh_out_of_date(&state.db, &rest, pr.clone()).await {
        Ok(updated) => updated,
        Err(e) => {
            tracing::debug!(pr = pr.number, error = %e, "could not check whether PR is out of date");
            pr
        }
    }
}

/// The author recorded on a PR. With a real credential it is always the authenticated subject;
/// the local dev modes accept a name from the request, for single-user demos.
fn pr_author(user: &AuthenticatedUser, requested: Option<&str>) -> String {
    let real_credential = matches!(user.auth_method.as_str(), "pat" | "bootstrap_token");
    match requested.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) if !real_credential => name.to_string(),
        _ => user.actor_name(),
    }
}

async fn get_pr(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<PullRequestDto>> {
    let pr = state
        .db
        .get_pull_request(&id)?
        .ok_or_else(|| ApiError::not_found(format!("Pull request {id} not found")))?;
    let pr = refresh_pr_freshness(&state, pr).await;
    let wf_names = workflow_name_map(&state);
    let runs_raw = state.workflows.list_runs(Some(&pr.id)).unwrap_or_default();
    let runs = runs_raw
        .into_iter()
        .map(|r| {
            let steps = state.db.list_workflow_steps(&r.id).ok();
            map_workflow_run(r, &wf_names, steps)
        })
        .collect();
    let pins = match state.catalog_record(&pr.catalog_id) {
        Ok(cat) => {
            let rest = state.rest_client(&cat);
            match input_pins::pin_states(&state.db, &rest, &pr).await {
                Ok(p) => Some(p),
                Err(e) => {
                    tracing::warn!("pin states for PR #{}: {e}", pr.number);
                    None
                }
            }
        }
        Err(_) => None,
    };
    let fixes = input_pins::fixed_notices(&state.db, &pr.id).ok();
    let mut dto = map_pr_to_dto(pr, Some(runs));
    dto.input_pins = pins.filter(|p| !p.is_empty());
    dto.fixes_notices = fixes.filter(|f| !f.is_empty());
    Ok(Json(dto))
}

#[derive(Debug, Deserialize)]
struct EditPrInput {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

const MAX_PR_TITLE_CHARS: usize = 300;
const MAX_PR_DESCRIPTION_CHARS: usize = 50_000;

/// Change an open PR's title or description. The code under review is unchanged, so approvals
/// stand; the audit log records the edit. An Engineer may edit only PRs they opened.
async fn edit_pr_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    Json(req): Json<EditPrInput>,
) -> ApiResult<Json<PullRequestDto>> {
    user.require(Role::Engineer, "pr.edit")?;
    if req.title.is_none() && req.description.is_none() {
        return Err(ApiError::bad_request("Give a title, a description or both"));
    }
    let mut pr = state
        .db
        .get_pull_request(&id)?
        .ok_or_else(|| ApiError::not_found(format!("Pull request {id} not found")))?;
    // An agent edits only its own PRs, whatever its role: a description is what reviewers and
    // the coordinator read.
    if (user.role() < Role::Approver || user.0.agent) && pr.author != user.actor_name() {
        return Err(ApiError::from(IceAgeError::Forbidden(format!(
            "role '{}' may edit only pull requests it opened; PR {} was opened by another user",
            user.role().as_str(),
            pr.number
        ))));
    }
    if !iceage_core::pr_rules::is_open_status(&pr.status) {
        return Err(ApiError::from(IceAgeError::Conflict(format!(
            "PR #{} is {}; only open PRs can be edited",
            pr.number,
            pr.status.to_ascii_lowercase()
        ))));
    }
    let (read_status, read_updated_at) = (pr.status.clone(), pr.updated_at.clone());
    if let Some(t) = req.title {
        let t = t.trim();
        if t.is_empty() || t.chars().count() > MAX_PR_TITLE_CHARS {
            return Err(ApiError::bad_request(format!(
                "A title must be 1 to {MAX_PR_TITLE_CHARS} characters"
            )));
        }
        pr.title = t.to_string();
    }
    if let Some(d) = req.description {
        if d.chars().count() > MAX_PR_DESCRIPTION_CHARS {
            return Err(ApiError::bad_request(format!(
                "A description must be at most {MAX_PR_DESCRIPTION_CHARS} characters"
            )));
        }
        pr.description = d;
    }
    pr.updated_at = Utc::now().to_rfc3339();
    if !state
        .db
        .update_pull_request_if(&pr, &read_status, &read_updated_at)?
    {
        return Err(ApiError::from(IceAgeError::Conflict(format!(
            "PR #{} changed while it was being edited; reload it and try again",
            pr.number
        ))));
    }
    Ok(Json(map_pr_to_dto(pr, None)))
}

async fn create_pr(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Json(req): Json<CreatePrInput>,
) -> ApiResult<Json<PullRequestDto>> {
    user.require(Role::Engineer, "pr.open")?;
    let author = pr_author(&user, req.author.as_deref());
    let mut targets = req.targets.clone();
    if targets.is_empty() {
        if let Some(ref t) = req.target {
            if !t.trim().is_empty() {
                targets.push(t.trim().to_string());
            }
        }
    }
    let primary_target = targets
        .first()
        .cloned()
        .ok_or_else(|| ApiError::bad_request("At least one target table is required"))?;

    let cat = state.catalog_record(&req.catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let keyring = state.keyring()?;
    let (_key_rec, signing_key) = state.load_signing_key(req.signing_key_id.as_deref())?;
    let wf_names = workflow_name_map(&state);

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

    if !req.ab_candidates.is_empty() {
        let mut releases = Vec::with_capacity(req.ab_candidates.len());
        for (idx, cand) in req.ab_candidates.iter().enumerate() {
            let ver = cand
                .label
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("1.0.{idx}"));
            let bundle = build_inline_bundle(
                std::slice::from_ref(&primary_target),
                None,
                &ver,
                &cand.kind,
                cand.runtime.as_deref(),
                None,
                &cand.entrypoint,
                &cand.code,
                &BTreeMap::new(),
                &req.inputs,
                None,
                &[],
                &BTreeMap::new(),
            )?;
            let signed = sign_bundle(&bundle, &signing_key)?;
            releases.push((bundle.pack()?, signed));
        }
        let ab_res = open_ab_trial(&cicd_ctx, &req.title, &author, releases).await?;
        let first_pr_id = ab_res
            .first()
            .map(|r| r.pr_id.clone())
            .ok_or_else(|| ApiError::bad_request("No A/B candidate PRs created"))?;
        let pr = state
            .db
            .get_pull_request(&first_pr_id)?
            .ok_or_else(|| ApiError::not_found("Created candidate PR not found"))?;
        for r in &ab_res {
            record_audit(
                &state,
                &user,
                "pr.open",
                "pull_request",
                Some(r.pr_id.clone()),
                Some(cat.id.clone()),
                "SUCCESS",
                200,
                serde_json::json!({ "title": req.title, "author": author, "candidate": true }),
            );
        }
        return Ok(Json(map_pr_to_dto(pr, None)));
    }

    let code = req
        .code
        .as_deref()
        .ok_or_else(|| ApiError::bad_request("code is required when creating a PR"))?;
    let kind = req.kind.as_deref().unwrap_or("sql");
    let entrypoint = req.entrypoint.as_deref().unwrap_or("query.sql");
    let version = req.version.as_deref().unwrap_or("1.0.0");

    let bundle = build_inline_bundle(
        &targets,
        None,
        version,
        kind,
        req.runtime.as_deref(),
        None,
        entrypoint,
        code,
        &BTreeMap::new(),
        &req.inputs,
        None,
        &[],
        &BTreeMap::new(),
    )?;
    let signed_props = sign_bundle(&bundle, &signing_key)?;
    let payload = bundle.pack()?;

    let details = open_pr(
        &cicd_ctx,
        OpenPrRequest {
            title: req.title,
            description: req.description.unwrap_or_default(),
            author: author.clone(),
            payload,
            signed_props,
            branch_name: match req.branch_name {
                Some(b) if !b.trim().is_empty() => {
                    check_caller_branch_name(b.trim())?;
                    Some(b.trim().to_string())
                }
                _ => None,
            },
            git_repo_id: None,
            git_ref: None,
            git_commit_sha: None,
            is_ab_trial: false,
            check_reproduces: req.check_reproduces.unwrap_or(false),
            lineage_override: None,
            pins_override: None,
        },
    )
    .await?;
    record_audit(
        &state,
        &user,
        "pr.open",
        "pull_request",
        Some(details.pr.id.clone()),
        Some(cat.id.clone()),
        "SUCCESS",
        200,
        serde_json::json!({
            "pr_number": details.pr.number,
            "title": details.pr.title,
            "author": author,
            "status": details.pr.status,
            "targets": targets,
        }),
    );

    let runs = map_workflow_runs_with_steps(details.workflow_runs, &wf_names);
    Ok(Json(map_pr_to_dto(details.pr, Some(runs))))
}

#[derive(Deserialize)]
struct ApproveInput {
    #[serde(default)]
    approver: Option<String>,
    /// Required from agent tokens. Parsed by hand so a wrong shape gets a message that explains it.
    #[serde(default)]
    assessment: Option<serde_json::Value>,
}

async fn approve_pr_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    body: Option<Json<ApproveInput>>,
) -> ApiResult<Json<PullRequestDto>> {
    let (requested, assessment) = body.map_or((None, None), |b| (b.0.approver, b.0.assessment));
    let attempt = user
        .require(Role::Approver, "pr.approve")
        .and_then(|_| parse_assessment(assessment, user.agent))
        .and_then(|assessment| {
            crate::auth::resolve_approver(&user, requested).map(|a| (a, assessment))
        })
        .and_then(|(approver, assessment)| {
            approve_pr_as(&state.db, &id, &approver, user.agent, assessment)
                .map(|pr| (pr, approver))
                .map_err(ApiError::from)
        });
    let (pr, approver) = attempt.inspect_err(|e| {
        crate::auth::audit_refusal(
            &state,
            &user,
            "pr.approve",
            "pull_request",
            Some(id.clone()),
            e,
        )
    })?;
    record_audit(
        &state,
        &user,
        "pr.approve",
        "pull_request",
        Some(pr.id.clone()),
        Some(pr.catalog_id.clone()),
        "SUCCESS",
        200,
        serde_json::json!({ "pr_number": pr.number, "approver": approver, "agent": user.agent, "status": pr.status }),
    );
    Ok(Json(map_pr_to_dto(pr, None)))
}

/// An agent approval must carry an impact assessment; a human one may.
fn parse_assessment(
    raw: Option<serde_json::Value>,
    agent: bool,
) -> ApiResult<Option<iceage_cicd::pr::Assessment>> {
    let shape = iceage_cicd::pr::ASSESSMENT_SHAPE;
    match raw.filter(|v| !v.is_null()) {
        None if agent => Err(ApiError::bad_request(format!(
            "agent approvals must include an impact assessment: send {shape}"
        ))),
        None => Ok(None),
        Some(v) => serde_json::from_value::<iceage_cicd::pr::Assessment>(v)
            .map_err(|e| {
                ApiError::bad_request(format!("invalid assessment ({e}); expected {shape}"))
            })
            .and_then(|a| a.validated().map_err(ApiError::from))
            .map(Some),
    }
}

async fn merge_pr_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
) -> ApiResult<Json<PullRequestDto>> {
    user.require(Role::Approver, "pr.merge").inspect_err(|e| {
        crate::auth::audit_refusal(
            &state,
            &user,
            "pr.merge",
            "pull_request",
            Some(id.clone()),
            e,
        )
    })?;
    let pr_rec = state
        .db
        .get_pull_request(&id)?
        .ok_or_else(|| ApiError::not_found(format!("Pull request {id} not found")))?;
    let cat = state.catalog_record(&pr_rec.catalog_id)?;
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
    // merge_pr refuses a PR built on input snapshots that are not on main, and resolves the
    // notices the PR answered.
    let merged = merge_pr(&cicd_ctx, &id)
        .await
        .map_err(ApiError::from)
        .inspect_err(|e| {
            crate::auth::audit_refusal(
                &state,
                &user,
                "pr.merge",
                "pull_request",
                Some(id.clone()),
                e,
            )
        })?;
    let resolved_key = format!("{}{}", iceage_cicd::pr::RESOLVED_ON_MERGE_PREFIX, merged.id);
    let resolved_notices = state
        .db
        .get_kv(&resolved_key)
        .ok()
        .flatten()
        .unwrap_or_else(|| serde_json::json!([]));
    let _ = state.db.delete_kv(&resolved_key);
    record_audit(
        &state,
        &user,
        "pr.merge",
        "pull_request",
        Some(merged.id.clone()),
        Some(merged.catalog_id.clone()),
        "SUCCESS",
        200,
        serde_json::json!({
            "pr_number": merged.number,
            "branch": merged.branch_name,
            "resolved_notices": resolved_notices,
        }),
    );
    Ok(Json(map_pr_to_dto(merged, None)))
}

#[derive(Deserialize)]
struct ClosePrInput {
    #[serde(default)]
    reject: Option<bool>,
    #[serde(default)]
    reason: Option<String>,
}

async fn close_pr_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    body: Option<Json<ClosePrInput>>,
) -> ApiResult<Json<PullRequestDto>> {
    user.require(Role::Engineer, "pr.close")?;
    let pr_rec = state
        .db
        .get_pull_request(&id)?
        .ok_or_else(|| ApiError::not_found(format!("Pull request {id} not found")))?;
    // An Engineer may close or reject only PRs they opened; Approver and Admin may close any.
    let reject_requested = body.as_ref().and_then(|b| b.reject).unwrap_or(false);
    if (user.role() < Role::Approver || user.0.agent) && pr_rec.author != user.actor_name() {
        let action = if reject_requested {
            "pr.reject"
        } else {
            "pr.close"
        };
        return Err(ApiError::from(IceAgeError::Forbidden(format!(
            "role '{}' may {} only pull requests it opened; PR {} was opened by another user",
            user.role().as_str(),
            action,
            pr_rec.number
        ))));
    }
    let cat = state.catalog_record(&pr_rec.catalog_id)?;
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
    let input = body.map(|b| b.0).unwrap_or(ClosePrInput {
        reject: None,
        reason: None,
    });
    let reject = input.reject.unwrap_or(false);
    let mut closed = close_pr(&cicd_ctx, &id, reject).await?;
    if let Some(reason) = input.reason.filter(|s| !s.trim().is_empty()) {
        if closed.description.trim().is_empty() {
            closed.description = reason.trim().to_string();
        } else {
            closed.description = format!("{}\n\n[Closed: {}]", closed.description, reason.trim());
        }
        state.db.upsert_pull_request(&closed)?;
    }
    record_audit(
        &state,
        &user,
        if reject { "pr.reject" } else { "pr.close" },
        "pull_request",
        Some(closed.id.clone()),
        Some(closed.catalog_id.clone()),
        "SUCCESS",
        200,
        serde_json::json!({ "pr_number": closed.number, "status": closed.status }),
    );
    Ok(Json(map_pr_to_dto(closed, None)))
}

async fn recheck_pr_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
) -> ApiResult<Json<PullRequestDto>> {
    rebuild_pr_branch(state, user, id, "pr.recheck").await
}

/// Rebuilds the PR branch on top of the current main (keeps approvals, re-runs every check).
async fn update_pr_branch_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
) -> ApiResult<Json<PullRequestDto>> {
    rebuild_pr_branch(state, user, id, "pr.update_branch").await
}

async fn rebuild_pr_branch(
    state: AppState,
    user: AuthenticatedUser,
    id: String,
    action: &'static str,
) -> ApiResult<Json<PullRequestDto>> {
    user.require(Role::Engineer, action)?;
    let pr_rec = state
        .db
        .get_pull_request(&id)?
        .ok_or_else(|| ApiError::not_found(format!("Pull request {id} not found")))?;
    let cat = state.catalog_record(&pr_rec.catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let keyring = state.keyring()?;
    let wf_names = workflow_name_map(&state);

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
    let before_status = pr_rec.status.clone();
    let details = iceage_cicd::pr::update_pr_branch(&cicd_ctx, &id)
        .await
        .map_err(ApiError::from)
        .inspect_err(|e| {
            crate::auth::audit_refusal(&state, &user, action, "pull_request", Some(id.clone()), e)
        })?;
    record_audit(
        &state,
        &user,
        action,
        "pull_request",
        Some(details.pr.id.clone()),
        Some(details.pr.catalog_id.clone()),
        "SUCCESS",
        200,
        serde_json::json!({
            "pr_number": details.pr.number,
            "status_before": before_status,
            "status": details.pr.status,
            "head_snapshots": details.pr.head_snapshots_json,
        }),
    );
    let runs = map_workflow_runs_with_steps(details.workflow_runs, &wf_names);
    Ok(Json(map_pr_to_dto(details.pr, Some(runs))))
}

// ---------------------------------------------------------------------------
// 6. Workflows / Actions
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct WorkflowDto {
    id: String,
    name: String,
    source_path: Option<String>,
    definition_yaml: String,
    triggers: serde_json::Value,
    enabled: bool,
    created_at: String,
    updated_at: String,
}

impl From<WorkflowRecord> for WorkflowDto {
    fn from(w: WorkflowRecord) -> Self {
        Self {
            id: w.id,
            name: w.name,
            source_path: w.source_path,
            definition_yaml: w.definition_yaml,
            triggers: w.triggers_json,
            enabled: w.enabled,
            created_at: w.created_at,
            updated_at: w.updated_at,
        }
    }
}

#[derive(Deserialize)]
struct CreateWorkflowInput {
    #[serde(default)]
    name: Option<String>,
    definition_yaml: String,
    #[serde(default)]
    source_path: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
}

async fn list_workflows(State(state): State<AppState>) -> ApiResult<Json<Vec<WorkflowDto>>> {
    let list = state
        .workflows
        .list_workflows()?
        .into_iter()
        .map(WorkflowDto::from)
        .collect();
    Ok(Json(list))
}

async fn create_workflow(
    State(state): State<AppState>,
    Json(req): Json<CreateWorkflowInput>,
) -> ApiResult<Json<WorkflowDto>> {
    let mut yaml = req.definition_yaml;
    if let Some(ref name) = req.name {
        if !name.trim().is_empty() && !yaml.contains("\nname:") && !yaml.starts_with("name:") {
            yaml = format!("name: {}\n{yaml}", name.trim());
        }
    }
    let rec = state.workflows.upsert_workflow_yaml(
        &yaml,
        req.source_path.as_deref(),
        req.enabled.unwrap_or(true),
    )?;
    Ok(Json(WorkflowDto::from(rec)))
}

#[derive(Deserialize)]
struct TriggerWorkflowInput {
    #[serde(default)]
    trigger_ref: Option<String>,
    #[serde(default)]
    catalog_id: Option<String>,
}

async fn trigger_workflow_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<TriggerWorkflowInput>>,
) -> ApiResult<Json<WorkflowRunDto>> {
    let wf = state
        .workflows
        .get_workflow(&id)?
        .ok_or_else(|| ApiError::not_found(format!("Workflow {id:?} not found")))?;
    let def = iceage_cicd::workflows::WorkflowDefinition::parse_yaml(&wf.definition_yaml)?;
    let wf_names = workflow_name_map(&state);

    let payload_input = body.map(|b| b.0).unwrap_or(TriggerWorkflowInput {
        trigger_ref: None,
        catalog_id: None,
    });
    let cat_id = payload_input.catalog_id.unwrap_or_else(|| {
        state
            .db
            .list_catalogs()
            .unwrap_or_default()
            .into_iter()
            .find(|c| c.is_default)
            .map(|c| c.id)
            .unwrap_or_else(|| "site-a".into())
    });

    // If a table FQN with attached Puffin code is passed as trigger_ref, run full WorkflowBundleContext
    if let Some(ref tref) = payload_input.trigger_ref {
        if let Ok(cat) = state.catalog_record(&cat_id) {
            let rest = state.rest_client(&cat);
            let router = state.router()?;
            if let Ok(loaded) = rest.load_table_fqn(tref).await {
                if let Ok(Ok(code)) = find_code(&router, &loaded.metadata, None).await {
                    let sail = state.sail_client(&cat)?;
                    let keyring = state.keyring()?;
                    let mut wf_ctx = WorkflowBundleContext {
                        catalog_id: &cat.id,
                        branch: "main".into(),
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
                        branch_created_at: Utc::now(),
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
                        .run_workflow_by_id(&wf.id, "manual", Some(tref), &mut wf_ctx)
                        .await?;
                    return Ok(Json(map_workflow_run(
                        run_res.run,
                        &wf_names,
                        Some(run_res.steps),
                    )));
                }
            }
        }
    }

    // Manual workflow run without a specific bundle: execute any `plugin/*` steps and record
    // catalog-level readiness checks for built-in `iceage/*` steps.
    let run_id = iceage_storage::db::StateDb::new_id();
    let started_at = Utc::now().to_rfc3339();
    let mut run = WorkflowRunRecord {
        id: run_id.clone(),
        workflow_id: wf.id.clone(),
        trigger_type: "manual".to_string(),
        trigger_ref: payload_input.trigger_ref.or_else(|| Some(cat_id.clone())),
        pr_id: None,
        status: "RUNNING".to_string(),
        started_at,
        finished_at: None,
        summary_json: serde_json::json!({ "workflow_name": wf.name, "catalog_id": cat_id }),
    };
    state.db.upsert_workflow_run(&run)?;

    let mut steps_out = Vec::new();
    let mut step_index = 0i64;
    let mut any_failed = false;

    for (job_id, job) in &def.jobs {
        for step_def in &job.steps {
            let step_id = iceage_storage::db::StateDb::new_id();
            let step_started = Utc::now().to_rfc3339();
            let t0 = Instant::now();
            let step_name = step_def
                .name
                .clone()
                .unwrap_or_else(|| format!("{job_id}: {}", step_def.uses));

            let (status, exit_code, log_text, output_json) = if let Some(rest_path) =
                step_def.uses.trim().strip_prefix("plugin/")
            {
                match rest_path.split_once('/') {
                    Some((plugin_id, action)) => {
                        let mut context = BTreeMap::new();
                        context.insert("catalog_id".into(), cat_id.clone());
                        match state
                            .plugins
                            .execute_action(PluginActionRequest {
                                plugin_id: plugin_id.to_string(),
                                action: action.to_string(),
                                inputs: step_def.with_params.clone(),
                                context,
                            })
                            .await
                        {
                            Ok(resp) => {
                                let ok = resp.status == "passed";
                                if !ok && !step_def.continue_on_error {
                                    any_failed = true;
                                }
                                (
                                    if ok { "PASSED" } else { "FAILED" }.to_string(),
                                    if ok { 0 } else { 1 },
                                    redact_secrets(&resp.logs.join("\n")),
                                    serde_json::to_value(&resp).unwrap_or_default(),
                                )
                            }
                            Err(e) => {
                                if !step_def.continue_on_error {
                                    any_failed = true;
                                }
                                (
                                    "FAILED".to_string(),
                                    1,
                                    redact_secrets(&e.to_string()),
                                    serde_json::json!({ "error": redact_secrets(&e.to_string()) }),
                                )
                            }
                        }
                    }
                    None => {
                        if !step_def.continue_on_error {
                            any_failed = true;
                        }
                        (
                            "FAILED".to_string(),
                            1,
                            format!("Invalid plugin step {:?}", step_def.uses),
                            serde_json::json!({}),
                        )
                    }
                }
            } else {
                let msg = format!(
                    "Manual run step '{}' ({}) evaluated against catalog '{}'",
                    step_name, step_def.uses, cat_id
                );
                (
                    "PASSED".to_string(),
                    0,
                    msg,
                    serde_json::json!({ "catalog_id": cat_id, "mode": "manual" }),
                )
            };

            let step_rec = WorkflowStepRecord {
                id: step_id,
                run_id: run_id.clone(),
                step_index,
                name: step_name,
                action_type: step_def.uses.clone(),
                status,
                exit_code: Some(exit_code),
                duration_ms: Some(t0.elapsed().as_millis() as i64),
                log_text,
                output_json,
                started_at: step_started,
                finished_at: Some(Utc::now().to_rfc3339()),
            };
            state.db.upsert_workflow_step(&step_rec)?;
            steps_out.push(step_rec);
            step_index += 1;
        }
    }

    run.status = if any_failed { "FAILED" } else { "PASSED" }.to_string();
    run.finished_at = Some(Utc::now().to_rfc3339());
    run.summary_json = serde_json::json!({
        "workflow_name": wf.name,
        "catalog_id": cat_id,
        "steps_total": steps_out.len(),
        "steps_passed": steps_out.iter().filter(|s| s.status == "PASSED").count(),
        "steps_failed": steps_out.iter().filter(|s| s.status == "FAILED").count(),
    });
    state.db.upsert_workflow_run(&run)?;

    Ok(Json(map_workflow_run(run, &wf_names, Some(steps_out))))
}

async fn list_workflow_runs(State(state): State<AppState>) -> ApiResult<Json<Vec<WorkflowRunDto>>> {
    let wf_names = workflow_name_map(&state);
    let runs = state
        .workflows
        .list_runs(None)?
        .into_iter()
        .map(|r| map_workflow_run(r, &wf_names, None))
        .collect();
    Ok(Json(runs))
}

async fn get_workflow_run(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<WorkflowRunDto>> {
    let wf_names = workflow_name_map(&state);
    let WorkflowRunWithSteps { run, steps } = state.workflows.get_run_with_steps(&id)?;
    Ok(Json(map_workflow_run(run, &wf_names, Some(steps))))
}

// ---------------------------------------------------------------------------
// 7. Git Repos
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct CreateGitRepoInput {
    name: String,
    source_type: String,
    location: String,
    #[serde(default)]
    default_branch: Option<String>,
    #[serde(default)]
    transforms_root: Option<String>,
}

async fn list_git_repos(State(state): State<AppState>) -> ApiResult<Json<Vec<GitRepoRecord>>> {
    Ok(Json(state.db.list_git_repos()?))
}

async fn create_git_repo(
    State(state): State<AppState>,
    Json(input): Json<CreateGitRepoInput>,
) -> ApiResult<Json<GitRepoRecord>> {
    if input.name.trim().is_empty() {
        return Err(ApiError::bad_request("Git repo name cannot be empty"));
    }
    validate_git_location(&input.source_type, &input.location)?;
    let rec = GitRepoRecord {
        id: iceage_storage::db::StateDb::new_id(),
        name: input.name.trim().to_string(),
        source_type: input.source_type,
        location: input.location.trim().to_string(),
        local_checkout_path: None,
        default_branch: input.default_branch.unwrap_or_else(|| "main".to_string()),
        transforms_root: input.transforms_root.filter(|s| !s.trim().is_empty()),
        last_synced_at: None,
        created_at: Utc::now().to_rfc3339(),
    };
    let checkout_path = sync_repo(&rec, &state.repos_dir()).await?;
    let mut synced = rec;
    synced.local_checkout_path = Some(checkout_path.to_string_lossy().to_string());
    synced.last_synced_at = Some(Utc::now().to_rfc3339());
    state.db.upsert_git_repo(&synced)?;
    Ok(Json(synced))
}

async fn delete_git_repo_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    if !state.db.delete_git_repo(&id)? {
        return Err(ApiError::not_found(format!("Git repo {id:?} not found")));
    }
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Deserialize)]
struct GitCommitsQuery {
    #[serde(default)]
    subpath: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn list_git_commits(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<GitCommitsQuery>,
) -> ApiResult<Json<Vec<iceage_exec::git_repo::GitCommitInfo>>> {
    let repo = state
        .db
        .list_git_repos()?
        .into_iter()
        .find(|r| r.id == id || r.name == id)
        .ok_or_else(|| ApiError::not_found(format!("Git repo {id:?} not found")))?;
    let repo_path = sync_repo(&repo, &state.repos_dir()).await?;
    let subpath = q.subpath.or(repo.transforms_root);
    let commits = list_commits(&repo_path, subpath.as_deref(), q.limit.unwrap_or(50)).await?;
    Ok(Json(commits))
}

#[derive(Deserialize)]
struct GitDiffQuery {
    base: String,
    head: String,
    #[serde(default)]
    subpath: Option<String>,
}

async fn get_git_diff(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<GitDiffQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let repo = state
        .db
        .list_git_repos()?
        .into_iter()
        .find(|r| r.id == id || r.name == id)
        .ok_or_else(|| ApiError::not_found(format!("Git repo {id:?} not found")))?;
    let repo_path = sync_repo(&repo, &state.repos_dir()).await?;
    let diff = diff_commits(&repo_path, &q.base, &q.head, q.subpath.as_deref()).await?;
    Ok(Json(serde_json::json!({ "diff": diff })))
}

#[derive(Deserialize)]
struct OpenPrFromGitInput {
    git_ref: String,
    #[serde(default)]
    subpath: Option<String>,
    catalog_id: String,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    branch_name: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    check_reproduces: Option<bool>,
    #[serde(default)]
    signing_key_id: Option<String>,
}

async fn open_pr_from_git(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    Json(req): Json<OpenPrFromGitInput>,
) -> ApiResult<Json<PullRequestDto>> {
    user.require(Role::Engineer, "pr.open_from_git")?;
    // The author is always the caller. Naming someone else would let the caller approve their
    // own change under `require_independent_approver`, so a different name is refused.
    if let Some(named) = req
        .author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if named != user.subject() {
            return Err(ApiError::forbidden(format!(
                "author {named:?} does not match the authenticated identity {:?}; \
                 pull requests are opened under the caller",
                user.subject()
            )));
        }
    }
    let author = user.actor_name();
    if let Some(ref t) = req.target {
        validate_identifier(t, true)?;
    }
    let repo = state
        .db
        .list_git_repos()?
        .into_iter()
        .find(|r| r.id == id || r.name == id)
        .ok_or_else(|| ApiError::not_found(format!("Git repo {id:?} not found")))?;
    let repo_path = sync_repo(&repo, &state.repos_dir()).await?;
    let cat = state.catalog_record(&req.catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let keyring = state.keyring()?;
    let (_key_rec, signing_key) = state.load_signing_key(req.signing_key_id.as_deref())?;

    let remote_url = (repo.source_type == "remote").then_some(repo.location.as_str());
    let packaged = package_from_git(
        &repo.id,
        &repo_path,
        remote_url,
        &req.git_ref,
        req.subpath.as_deref(),
        &signing_key,
        Some(&keyring),
        req.target.as_deref(),
    )
    .await?;

    let wf_names = workflow_name_map(&state);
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
    let targets_label = req.target.clone().unwrap_or_else(|| {
        packaged
            .bundle
            .manifest()
            .map(|m| m.targets().join(", "))
            .unwrap_or_default()
    });
    let title = req
        .title
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            format!(
                "Deploy {} from {}@{}",
                targets_label, repo.name, req.git_ref
            )
        });
    let details = open_pr(
        &cicd_ctx,
        OpenPrRequest {
            title,
            description: req
                .description
                .or_else(|| packaged.provenance.message.clone())
                .unwrap_or_default(),
            author: author.clone(),
            payload: packaged.bundle.pack()?,
            signed_props: packaged.signed_props,
            branch_name: match req.branch_name {
                Some(b) if !b.trim().is_empty() => {
                    check_caller_branch_name(b.trim())?;
                    Some(b.trim().to_string())
                }
                _ => None,
            },
            git_repo_id: Some(repo.id),
            git_ref: Some(req.git_ref),
            git_commit_sha: Some(packaged.provenance.commit_sha),
            is_ab_trial: false,
            check_reproduces: req.check_reproduces.unwrap_or(false),
            lineage_override: None,
            pins_override: None,
        },
    )
    .await?;
    record_audit(
        &state,
        &user,
        "pr.open_from_git",
        "pull_request",
        Some(details.pr.id.clone()),
        Some(cat.id.clone()),
        "SUCCESS",
        200,
        serde_json::json!({
            "pr_number": details.pr.number,
            "author": author,
            "git_repo_id": details.pr.git_repo_id,
            "git_ref": details.pr.git_ref,
            "git_commit_sha": details.pr.git_commit_sha,
            "git_commit_author": packaged.provenance.author,
            "status": details.pr.status,
        }),
    );

    let runs = map_workflow_runs_with_steps(details.workflow_runs, &wf_names);
    Ok(Json(map_pr_to_dto(details.pr, Some(runs))))
}

// ---------------------------------------------------------------------------
// 8. Data Integrations
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct IntegrationDto {
    id: String,
    name: String,
    connector_type: String,
    config: serde_json::Value,
    target_catalog_id: String,
    target_table: String,
    write_mode: String,
    schedule: Option<String>,
    trigger_downstream: bool,
    enabled: bool,
    last_run_at: Option<String>,
    created_at: String,
}

impl From<IntegrationView> for IntegrationDto {
    fn from(v: IntegrationView) -> Self {
        Self {
            id: v.id,
            name: v.name,
            connector_type: v.connector_type,
            config: v.config_json,
            target_catalog_id: v.target_catalog_id,
            target_table: v.target_table,
            write_mode: v.write_mode,
            schedule: v.schedule,
            trigger_downstream: v.trigger_downstream,
            enabled: v.enabled,
            last_run_at: v.last_run_at,
            created_at: v.created_at,
        }
    }
}

#[derive(Serialize)]
struct IntegrationRunDto {
    id: String,
    integration_id: String,
    status: String,
    rows_ingested: i64,
    snapshot_id: Option<String>,
    downstream_triggered: Vec<String>,
    error: Option<String>,
    started_at: String,
    finished_at: Option<String>,
    /// `SUCCEEDED`, `FAILED`, `SKIPPED`, or absent when no rebuild ran. `status` is the ingest's.
    downstream_status: Option<String>,
    downstream_errors: Vec<String>,
}

impl From<IntegrationRunRecord> for IntegrationRunDto {
    fn from(r: IntegrationRunRecord) -> Self {
        let downstream = serde_json::from_value(r.downstream_triggered_json).unwrap_or_default();
        Self {
            id: r.id,
            integration_id: r.integration_id,
            status: r.status,
            rows_ingested: r.rows_ingested,
            snapshot_id: r.snapshot_id.map(|s| s.to_string()),
            downstream_triggered: downstream,
            error: r.error,
            started_at: r.started_at,
            finished_at: r.finished_at,
            downstream_status: r.downstream_status,
            downstream_errors: serde_json::from_value(r.downstream_errors_json).unwrap_or_default(),
        }
    }
}

#[derive(Deserialize)]
struct CreateIntegrationInput {
    #[serde(default)]
    id: Option<String>,
    name: String,
    connector_type: String,
    #[serde(default)]
    config: Option<serde_json::Value>,
    #[serde(default)]
    config_json: Option<serde_json::Value>,
    #[serde(default)]
    credentials: Option<serde_json::Value>,
    #[serde(default)]
    credentials_json: Option<serde_json::Value>,
    target_catalog_id: String,
    target_table: String,
    #[serde(default)]
    write_mode: Option<String>,
    #[serde(default)]
    schedule: Option<String>,
    #[serde(default)]
    trigger_downstream: Option<bool>,
    #[serde(default)]
    enabled: Option<bool>,
}

async fn list_integrations_handler(
    State(state): State<AppState>,
) -> ApiResult<Json<Vec<IntegrationDto>>> {
    let list = list_integrations(&state.db)?
        .into_iter()
        .map(IntegrationDto::from)
        .collect();
    Ok(Json(list))
}

async fn create_integration_handler(
    State(state): State<AppState>,
    Json(input): Json<CreateIntegrationInput>,
) -> ApiResult<Json<IntegrationDto>> {
    let mut cfg = input
        .config
        .or(input.config_json)
        .unwrap_or_else(|| serde_json::json!({}));
    // Normalize UI `source_uri` -> `uri_prefix` (+ optional wildcard `glob`) for `object_store`
    if input.connector_type == "object_store" {
        if let Some(obj) = cfg.as_object_mut() {
            if !obj.contains_key("uri_prefix") && !obj.contains_key("uri") {
                if let Some(src) = obj
                    .get("source_uri")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                {
                    if let Some((dir_part, file_part)) = src.rsplit_once('/') {
                        if file_part.contains('*') || file_part.contains('?') {
                            obj.insert(
                                "uri_prefix".into(),
                                serde_json::Value::String(format!("{dir_part}/")),
                            );
                            if !obj.contains_key("glob") {
                                obj.insert(
                                    "glob".into(),
                                    serde_json::Value::String(file_part.to_string()),
                                );
                            }
                        } else {
                            obj.insert("uri_prefix".into(), serde_json::Value::String(src));
                        }
                    } else {
                        obj.insert("uri_prefix".into(), serde_json::Value::String(src));
                    }
                }
            }
        }
    }

    let creds = input
        .credentials
        .or(input.credentials_json)
        .unwrap_or_else(|| serde_json::json!({}));

    let view = upsert_integration(
        &state.db,
        UpsertIntegrationRequest {
            id: input.id,
            name: input.name,
            connector_type: input.connector_type,
            config_json: cfg,
            credentials_json: creds,
            target_catalog_id: input.target_catalog_id,
            target_table: input.target_table,
            write_mode: input.write_mode.unwrap_or_else(|| "append".to_string()),
            schedule: input.schedule,
            trigger_downstream: input.trigger_downstream.unwrap_or(true),
            enabled: input.enabled.unwrap_or(true),
        },
    )?;
    Ok(Json(IntegrationDto::from(view)))
}

async fn delete_integration_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    if !delete_integration(&state.db, &id)? {
        return Err(ApiError::not_found(format!("Integration {id:?} not found")));
    }
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn run_integration_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<IntegrationRunDto>> {
    let integ = state
        .db
        .list_integrations()?
        .into_iter()
        .find(|i| i.id == id || i.name == id)
        .ok_or_else(|| ApiError::not_found(format!("Integration {id:?} not found")))?;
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
    let run = run_integration(&exec_ctx, &integ.id).await?;
    Ok(Json(IntegrationRunDto::from(run)))
}

async fn list_integration_runs_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<IntegrationRunDto>>> {
    let runs = list_integration_runs(&state.db, &id)?
        .into_iter()
        .map(IntegrationRunDto::from)
        .collect();
    Ok(Json(runs))
}

// ---------------------------------------------------------------------------
// 9. Asset Health
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct AssetHealthItemDto {
    id: String,
    catalog_id: String,
    asset_fqn: String,
    asset_kind: String,
    score: i64,
    freshness_score: i64,
    quality_score: i64,
    contract_score: i64,
    maintenance_score: i64,
    stale_branches_count: i64,
    unsigned_writes_count: i64,
    issues: serde_json::Value,
    checked_at: String,
}

impl From<iceage_storage::db::AssetHealthRecord> for AssetHealthItemDto {
    fn from(h: iceage_storage::db::AssetHealthRecord) -> Self {
        Self {
            id: h.id,
            catalog_id: h.catalog_id,
            asset_fqn: h.asset_fqn,
            asset_kind: h.asset_kind,
            score: h.score,
            freshness_score: h.freshness_score,
            quality_score: h.quality_score,
            contract_score: h.contract_score,
            maintenance_score: h.maintenance_score,
            stale_branches_count: h.stale_branches_count,
            unsigned_writes_count: h.unsigned_writes_count,
            issues: h.issues_json,
            checked_at: h.checked_at,
        }
    }
}

#[derive(Serialize)]
struct AssetHealthSummaryDto {
    /// `null` when every evaluated catalog was unreachable: there is no score to show.
    overall_score: Option<i64>,
    /// `"ok"`, `"partial"` (some tables or namespaces errored) or `"unreachable"`.
    status: String,
    errored_count: usize,
    errors: Vec<iceage_ops::health::HealthAssetError>,
    unreachable_catalogs: Vec<UnreachableCatalogDto>,
    total_assets: usize,
    healthy_count: usize,
    warning_count: usize,
    critical_count: usize,
    assets: Vec<AssetHealthItemDto>,
}

#[derive(Serialize)]
struct UnreachableCatalogDto {
    catalog_id: String,
    error: String,
}

fn map_health_summary(s: iceage_ops::health::HealthSummary) -> AssetHealthSummaryDto {
    let unreachable = s.status == "unreachable";
    AssetHealthSummaryDto {
        overall_score: if unreachable {
            None
        } else {
            Some(s.average_score.round() as i64)
        },
        status: s.status.clone(),
        errored_count: s.errors.len(),
        errors: s.errors.clone(),
        unreachable_catalogs: if unreachable {
            vec![UnreachableCatalogDto {
                catalog_id: s.catalog_id.clone(),
                error: s.error.clone().unwrap_or_default(),
            }]
        } else {
            Vec::new()
        },
        total_assets: s.total_assets,
        healthy_count: s.healthy_count,
        warning_count: s.warning_count,
        critical_count: s.critical_count,
        assets: s.assets.into_iter().map(AssetHealthItemDto::from).collect(),
    }
}

#[derive(Deserialize)]
struct HealthQuery {
    #[serde(default)]
    catalog: Option<String>,
}

async fn get_asset_health(
    State(state): State<AppState>,
    Query(q): Query<HealthQuery>,
) -> ApiResult<Json<AssetHealthSummaryDto>> {
    let cat_filter = q.catalog.as_deref().filter(|s| !s.trim().is_empty());
    let records = list_latest_health(&state.db, cat_filter)?;
    let summary = summarize_health(cat_filter.unwrap_or("all"), records);
    Ok(Json(map_health_summary(summary)))
}

#[derive(Deserialize)]
struct EvaluateHealthInput {
    #[serde(default)]
    catalog_id: Option<String>,
}

async fn evaluate_asset_health(
    State(state): State<AppState>,
    body: Option<Json<EvaluateHealthInput>>,
) -> ApiResult<Json<AssetHealthSummaryDto>> {
    let requested_cat = body.and_then(|b| b.0.catalog_id);
    let catalogs = state.db.list_catalogs()?;
    let targets: Vec<CatalogRecord> = if let Some(cid) = requested_cat {
        vec![state.catalog_record(&cid)?]
    } else {
        catalogs
    };

    let router = state.router()?;
    let keyring = state.keyring()?;
    let mut all_records = Vec::new();
    let mut all_errors = Vec::new();
    let mut unreachable_catalogs = Vec::new();
    let mut evaluated_catalogs = 0usize;
    for cat in targets {
        let rest = state.rest_client(&cat);
        let sail = state.sail_client(&cat)?;
        let ctx = HealthEvalContext {
            db: state.db.clone(),
            catalog_id: &cat.id,
            rest: &rest,
            router: &router,
            sail: sail.as_ref(),
            keyring: &keyring,
            alerts: &state.alerts,
            now: None,
            namespaces: None,
        };
        let summary = evaluate_catalog_health(&ctx).await?;
        evaluated_catalogs += 1;
        if summary.status == "unreachable" {
            unreachable_catalogs.push(UnreachableCatalogDto {
                catalog_id: summary.catalog_id.clone(),
                error: summary.error.clone().unwrap_or_default(),
            });
        }
        all_errors.extend(summary.errors);
        all_records.extend(summary.assets);
    }

    let combined = summarize_health("all", all_records);
    let mut dto = map_health_summary(combined);
    let all_unreachable =
        evaluated_catalogs > 0 && unreachable_catalogs.len() == evaluated_catalogs;
    dto.status = if all_unreachable {
        "unreachable"
    } else if !unreachable_catalogs.is_empty() || !all_errors.is_empty() {
        "partial"
    } else {
        "ok"
    }
    .to_string();
    if all_unreachable {
        dto.overall_score = None;
    }
    dto.errored_count = all_errors.len();
    dto.errors = all_errors;
    dto.unreachable_catalogs = unreachable_catalogs;
    Ok(Json(dto))
}

async fn get_asset_health_detail(
    State(state): State<AppState>,
    Path(fqn): Path<String>,
) -> ApiResult<Json<AssetHealthItemDto>> {
    let all = list_latest_health(&state.db, None)?;
    let found = all
        .into_iter()
        .find(|h| h.asset_fqn == fqn || format!("{}.{}", h.catalog_id, h.asset_fqn) == fqn)
        .ok_or_else(|| ApiError::not_found(format!("Health record for {fqn:?} not found")))?;
    Ok(Json(AssetHealthItemDto::from(found)))
}

// ---------------------------------------------------------------------------
// 10. Guardrails, Hooks, Keys, Alerts, Webhooks, Plugins
// ---------------------------------------------------------------------------

async fn list_guardrails(State(state): State<AppState>) -> ApiResult<Json<Vec<GuardrailRecord>>> {
    Ok(Json(state.db.list_guardrails()?))
}

async fn update_guardrail(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Json(req): Json<UpsertGuardrailRequest>,
) -> ApiResult<Json<GuardrailRecord>> {
    user.require(Role::Admin, "guardrail.update")?;
    let updated = upsert_guardrail(&state.db, req)?;
    record_audit(
        &state,
        &user,
        "guardrail.update",
        "guardrail",
        Some(updated.scope.clone()),
        None,
        "SUCCESS",
        200,
        serde_json::json!({
            "require_approvals": updated.require_approvals,
            "require_independent_approver": updated.require_independent_approver,
            "require_human_approvals": updated.require_human_approvals,
            "schema_change_policy": updated.schema_change_policy
        }),
    );
    Ok(Json(updated))
}

#[derive(Deserialize)]
struct HooksQuery {
    #[serde(default)]
    point: Option<String>,
}

async fn list_hooks(
    State(state): State<AppState>,
    Query(q): Query<HooksQuery>,
) -> ApiResult<Json<Vec<HookRecord>>> {
    let pt = q.point.as_deref().filter(|s| !s.trim().is_empty());
    Ok(Json(state.hooks.list_hooks(pt)?))
}

async fn create_hook(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Json(req): Json<UpsertHookRequest>,
) -> ApiResult<Json<HookRecord>> {
    user.require(Role::Admin, "hook.upsert")?;
    let hook = state.hooks.upsert_hook(req)?;
    record_audit(
        &state,
        &user,
        "hook.upsert",
        "hook",
        Some(hook.id.clone()),
        None,
        "SUCCESS",
        200,
        serde_json::json!({ "name": hook.name, "point": hook.point }),
    );
    Ok(Json(hook))
}

async fn delete_hook_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    user.require(Role::Admin, "hook.delete")?;
    if !state.hooks.delete_hook(&id)? {
        return Err(ApiError::not_found(format!("Hook {id:?} not found")));
    }
    record_audit(
        &state,
        &user,
        "hook.delete",
        "hook",
        Some(id),
        None,
        "SUCCESS",
        200,
        serde_json::json!({}),
    );
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Serialize)]
struct HookExecutionDto {
    id: String,
    hook_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    hook_name: Option<String>,
    point: String,
    context_id: String,
    status: String,
    auto_rolled_back: bool,
    output_text: String,
    duration_ms: i64,
    executed_at: String,
}

async fn list_hook_executions(
    State(state): State<AppState>,
) -> ApiResult<Json<Vec<HookExecutionDto>>> {
    let hook_names: HashMap<String, String> = state
        .hooks
        .list_hooks(None)?
        .into_iter()
        .map(|h| (h.id, h.name))
        .collect();
    let execs = state
        .hooks
        .list_executions()?
        .into_iter()
        .map(|ex: HookExecutionRecord| HookExecutionDto {
            hook_name: hook_names.get(&ex.hook_id).cloned(),
            id: ex.id,
            hook_id: ex.hook_id,
            point: ex.point,
            context_id: ex.context_id,
            status: ex.status,
            auto_rolled_back: ex.auto_rolled_back,
            output_text: ex.output_text,
            duration_ms: ex.duration_ms,
            executed_at: ex.executed_at,
        })
        .collect();
    Ok(Json(execs))
}

async fn list_keys(State(state): State<AppState>) -> ApiResult<Json<Vec<TrustedKey>>> {
    Ok(Json(state.db.list_trusted_keys()?))
}

#[derive(Deserialize)]
struct KeyCreateInput {
    action: String,
    label: String,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    public_key_hex: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    algorithm: Option<String>,
    #[serde(default)]
    external_key_ref: Option<String>,
    #[serde(default)]
    provider_config: Option<serde_json::Value>,
}

async fn create_or_generate_key(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Json(input): Json<KeyCreateInput>,
) -> ApiResult<Json<TrustedKey>> {
    user.require(Role::Admin, "key.create")?;
    if input.label.trim().is_empty() {
        return Err(ApiError::bad_request("Key label cannot be empty"));
    }
    let owner = input
        .owner
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "data-eng".to_string());
    let mut keyring = state.keyring()?;

    match input.action.as_str() {
        "generate" => {
            let (key, priv_hex) = keyring.generate_key(input.label.trim(), owner)?;
            state.save_private_key(&key.key_id, &priv_hex)?;
            state.db.upsert_trusted_key(&key)?;
            record_audit(
                &state,
                &user,
                "key.generate",
                "key",
                Some(key.key_id.clone()),
                None,
                "SUCCESS",
                200,
                serde_json::json!({ "label": key.label, "provider": key.provider }),
            );
            Ok(Json(key))
        }
        "import" | "register_external" => {
            let pk_hex = input.public_key_hex.as_deref().ok_or_else(|| {
                ApiError::bad_request("public_key_hex is required for import/external registration")
            })?;
            let status = match input.status.as_deref() {
                Some(s) => KeyStatus::parse(s)?,
                None => KeyStatus::Active,
            };
            let provider = input
                .provider
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("local_ed25519");
            let algorithm = input
                .algorithm
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("ed25519");
            let key = keyring.register_key_with_provider(
                pk_hex,
                input.label.trim(),
                owner,
                status,
                provider,
                algorithm,
                input.external_key_ref.filter(|s| !s.trim().is_empty()),
                input
                    .provider_config
                    .unwrap_or_else(|| serde_json::json!({})),
            )?;
            state.db.upsert_trusted_key(&key)?;
            record_audit(
                &state,
                &user,
                "key.import",
                "key",
                Some(key.key_id.clone()),
                None,
                "SUCCESS",
                200,
                serde_json::json!({ "label": key.label, "provider": key.provider, "algorithm": key.algorithm }),
            );
            Ok(Json(key))
        }
        other => Err(ApiError::bad_request(format!(
            "Unknown key action {other:?} (expected 'generate', 'import', or 'register_external')"
        ))),
    }
}

async fn rotate_key_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
) -> ApiResult<Json<TrustedKey>> {
    user.require(Role::Admin, "key.rotate")?;
    let mut keyring = state.keyring()?;
    let existing = keyring
        .get_by_id(&id)
        .cloned()
        .ok_or_else(|| ApiError::not_found(format!("Key {id:?} not found")))?;
    let new_label = format!("{}-rotated", existing.label);
    let (old_key, new_key, priv_hex) =
        keyring.rotate_key(&existing.key_id, new_label, existing.owner)?;
    state.save_private_key(&new_key.key_id, &priv_hex)?;
    state.db.upsert_trusted_key(&old_key)?;
    state.db.upsert_trusted_key(&new_key)?;
    record_audit(
        &state,
        &user,
        "key.rotate",
        "key",
        Some(new_key.key_id.clone()),
        None,
        "SUCCESS",
        200,
        serde_json::json!({ "old_key_id": old_key.key_id, "new_key_id": new_key.key_id }),
    );
    Ok(Json(new_key))
}

#[derive(Deserialize)]
struct RevokeKeyInput {
    #[serde(default)]
    reason: Option<String>,
}

async fn revoke_key_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    body: Option<Json<RevokeKeyInput>>,
) -> ApiResult<Json<TrustedKey>> {
    user.require(Role::Admin, "key.revoke")?;
    let mut keyring = state.keyring()?;
    let reason = body
        .and_then(|b| b.0.reason)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Revoked via API".to_string());
    let revoked = keyring.revoke_key(&id, reason.clone())?;
    state.db.upsert_trusted_key(&revoked)?;
    record_audit(
        &state,
        &user,
        "key.revoke",
        "key",
        Some(revoked.key_id.clone()),
        None,
        "SUCCESS",
        200,
        serde_json::json!({ "reason": reason }),
    );
    Ok(Json(revoked))
}

#[derive(Deserialize)]
struct TrustKeyInput {
    #[serde(default)]
    public_key_hex: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

async fn trust_key_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    body: Option<Json<TrustKeyInput>>,
) -> ApiResult<Json<TrustedKey>> {
    user.require(Role::Admin, "key.trust")?;
    let input = body.map(|b| b.0).unwrap_or(TrustKeyInput {
        public_key_hex: None,
        label: None,
        owner: None,
        status: None,
    });
    let mut keyring = state.keyring()?;
    let status = match input.status.as_deref() {
        Some(s) => KeyStatus::parse(s)?,
        None => KeyStatus::HistoricalVerifyOnly,
    };

    let existing_pk = keyring
        .get_by_id(&id)
        .map(|k| k.public_key_hex.clone())
        .or_else(|| input.public_key_hex.clone())
        .unwrap_or_else(|| id.clone());

    let label = input
        .label
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "trusted-key".to_string());
    let owner = input
        .owner
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "demo".to_string());

    let key = keyring.import_public_key(&existing_pk, label, owner, status)?;
    state.db.upsert_trusted_key(&key)?;
    record_audit(
        &state,
        &user,
        "key.trust",
        "key",
        Some(key.key_id.clone()),
        None,
        "SUCCESS",
        200,
        serde_json::json!({ "status": key.status.as_str() }),
    );
    Ok(Json(key))
}

/// Longest text kept from a notice string field.
const NOTICE_TEXT_MAX: usize = 1000;

fn clip_text(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if out.len() < s.len() {
        out.push('…');
    }
    out
}

/// A copy of caller-supplied JSON that is bounded in size (long strings, long arrays, many keys
/// and deep nesting are cut). It is stored and shown, never interpreted.
fn clip_json(v: &serde_json::Value, depth: usize) -> serde_json::Value {
    use serde_json::Value;
    match v {
        Value::String(s) => Value::String(clip_text(s, NOTICE_TEXT_MAX)),
        Value::Array(items) if depth > 0 => Value::Array(
            items
                .iter()
                .take(100)
                .map(|i| clip_json(i, depth - 1))
                .collect(),
        ),
        Value::Object(map) if depth > 0 => Value::Object(
            map.iter()
                .take(100)
                .map(|(k, i)| (clip_text(k, 200), clip_json(i, depth - 1)))
                .collect(),
        ),
        Value::Array(_) | Value::Object(_) => Value::Null,
        other => other.clone(),
    }
}

#[derive(Deserialize)]
struct NoticeUpstream {
    instance: String,
    table: String,
    #[serde(default)]
    pr: serde_json::Value,
    #[serde(default)]
    url: Option<String>,
}

#[derive(Deserialize)]
struct NoticeInput {
    catalog_id: String,
    target_fqn: String,
    upstream: NoticeUpstream,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    changes: Vec<serde_json::Value>,
    #[serde(default)]
    canary: Option<serde_json::Value>,
    #[serde(default)]
    columns_used: Option<serde_json::Value>,
    #[serde(default)]
    deadline: Option<String>,
}

/// Records a warning that an upstream team plans a change to a table `target_fqn` reads. The
/// body is untrusted text from another instance: it is clipped and stored in the alert, and
/// nothing in it is acted on.
async fn create_notice_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Json(req): Json<NoticeInput>,
) -> ApiResult<Json<serde_json::Value>> {
    user.require(Role::Viewer, "notice.create")?;
    validate_identifier(&req.target_fqn, true)?;
    let cat = state.catalog_record(&req.catalog_id)?;
    let text = |s: &str, max: usize| clip_text(s, max);
    // Only a web link is kept, so a stored value can never be a `javascript:` or `data:` URL.
    let url = req
        .upstream
        .url
        .as_deref()
        .map(str::trim)
        .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
        .map(|u| text(u, 2000));
    let details = serde_json::json!({
        // A notice posted here warns; it never holds the table's refreshes. Only IceAge's own
        // canary, run by the coordinator on a PR in this catalog, can make a notice hold.
        "holds": false,
        "upstream": {
            "instance": text(&req.upstream.instance, 200),
            "table": text(&req.upstream.table, 300),
            "pr": clip_json(&req.upstream.pr, 1),
            "url": url,
        },
        "summary": text(&req.summary, NOTICE_TEXT_MAX),
        "changes": req.changes.iter().take(100).map(|c| clip_json(c, 4)).collect::<Vec<_>>(),
        "canary": req.canary.as_ref().map(|c| clip_json(c, 5)),
        "columns_used": req.columns_used.as_ref().map(|c| clip_json(c, 4)),
        "deadline": req.deadline.as_deref().map(|d| text(d, 100)),
        "reported_by": user.subject(),
    });
    let alert = state.alerts.emit(NewAlert {
        severity: AlertSeverity::Warning,
        category: AlertCategory::UpstreamChange,
        catalog_id: Some(cat.id),
        asset_fqn: Some(req.target_fqn.clone()),
        title: format!("Upstream change announced for {}", req.target_fqn),
        message: text(&req.summary, NOTICE_TEXT_MAX),
        details_json: details,
    })?;
    Ok(Json(serde_json::json!({ "notice_id": alert.id })))
}

#[derive(Serialize)]
struct AlertDto {
    id: String,
    severity: String,
    category: String,
    catalog_id: Option<String>,
    asset_fqn: Option<String>,
    title: String,
    message: String,
    details: serde_json::Value,
    status: String,
    created_at: String,
    resolved_at: Option<String>,
}

impl From<AlertRecord> for AlertDto {
    fn from(a: AlertRecord) -> Self {
        Self {
            id: a.id,
            severity: a.severity,
            category: a.category,
            catalog_id: a.catalog_id,
            asset_fqn: a.asset_fqn,
            title: a.title,
            message: a.message,
            details: a.details_json,
            status: a.status,
            created_at: a.created_at,
            resolved_at: a.resolved_at,
        }
    }
}

#[derive(Deserialize)]
struct AlertsQuery {
    #[serde(default)]
    status: Option<String>,
}

async fn list_alerts(
    State(state): State<AppState>,
    Query(q): Query<AlertsQuery>,
) -> ApiResult<Json<Vec<AlertDto>>> {
    let list = state
        .alerts
        .list_alerts(q.status.as_deref())?
        .into_iter()
        .map(AlertDto::from)
        .collect();
    Ok(Json(list))
}

async fn ack_alert_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<AlertDto>> {
    if !state.alerts.ack_alert(&id)? {
        return Err(ApiError::not_found(format!("Alert {id:?} not found")));
    }
    let updated = state
        .alerts
        .list_alerts(None)?
        .into_iter()
        .find(|a| a.id == id)
        .ok_or_else(|| ApiError::not_found(format!("Alert {id:?} not found")))?;
    Ok(Json(AlertDto::from(updated)))
}

async fn resolve_alert_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<AlertDto>> {
    if !state.alerts.resolve_alert(&id)? {
        return Err(ApiError::not_found(format!("Alert {id:?} not found")));
    }
    let updated = state
        .alerts
        .list_alerts(None)?
        .into_iter()
        .find(|a| a.id == id)
        .ok_or_else(|| ApiError::not_found(format!("Alert {id:?} not found")))?;
    Ok(Json(AlertDto::from(updated)))
}

#[derive(Serialize)]
struct WebhookDto {
    id: String,
    name: String,
    url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    secret: Option<String>,
    events: Vec<String>,
    enabled: bool,
    last_status: Option<i64>,
    last_error: Option<String>,
    last_delivered_at: Option<String>,
    created_at: String,
}

impl From<iceage_storage::db::WebhookRecord> for WebhookDto {
    fn from(w: iceage_storage::db::WebhookRecord) -> Self {
        let events: Vec<String> = serde_json::from_value(w.events_json).unwrap_or_default();
        Self {
            id: w.id,
            name: w.name,
            url: iceage_core::security::mask_webhook_url(&w.url),
            secret: w
                .secret
                .filter(|s| !s.is_empty())
                .map(|_| "***".to_string()),
            events,
            enabled: w.enabled,
            last_status: w.last_status,
            last_error: w.last_error,
            last_delivered_at: w.last_delivered_at,
            created_at: w.created_at,
        }
    }
}

async fn list_webhooks(State(state): State<AppState>) -> ApiResult<Json<Vec<WebhookDto>>> {
    let list = state
        .alerts
        .list_webhooks()?
        .into_iter()
        .map(WebhookDto::from)
        .collect();
    Ok(Json(list))
}

async fn create_webhook(
    State(state): State<AppState>,
    Json(req): Json<UpsertWebhookRequest>,
) -> ApiResult<Json<WebhookDto>> {
    let mut req = req;
    // An edit form that echoes back the masked URL/secret must not overwrite the stored values.
    if let Some(existing) = req.id.as_deref().and_then(|id| {
        state
            .alerts
            .list_webhooks()
            .ok()?
            .into_iter()
            .find(|w| w.id == id)
    }) {
        if iceage_core::security::is_masked_webhook_form_of(&req.url, &existing.url) {
            req.url = existing.url.clone();
        }
        if req.secret.as_deref() == Some("***") {
            req.secret = existing.secret.clone();
        }
    }
    let wh = state.alerts.upsert_webhook(req)?;
    Ok(Json(WebhookDto::from(wh)))
}

async fn delete_webhook_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    if !state.alerts.delete_webhook(&id)? {
        return Err(ApiError::not_found(format!("Webhook {id:?} not found")));
    }
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn test_webhook_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let deliveries = state.alerts.test_webhook(&id).await?;
    let last = deliveries.last();
    let ok = last
        .and_then(|d| d.http_status)
        .map(|s| (200..300).contains(&s))
        .unwrap_or(false);
    Ok(Json(serde_json::json!({
        "ok": ok,
        "http_status": last.and_then(|d| d.http_status),
        "error": last.and_then(|d| d.error.clone()),
    })))
}

async fn list_plugins(State(state): State<AppState>) -> ApiResult<Json<Vec<PluginInfo>>> {
    Ok(Json(state.plugins.list_plugins_sync()?))
}

async fn discover_plugins_handler(
    State(state): State<AppState>,
) -> ApiResult<Json<Vec<PluginInfo>>> {
    Ok(Json(state.discover_plugins()?))
}

#[derive(Deserialize)]
struct TogglePluginInput {
    enabled: bool,
}

async fn toggle_plugin_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<TogglePluginInput>,
) -> ApiResult<Json<PluginInfo>> {
    Ok(Json(state.plugins.set_enabled(&id, req.enabled)?))
}

#[derive(Deserialize)]
struct ExecutePluginInput {
    action: String,
    #[serde(default)]
    inputs: serde_json::Value,
    #[serde(default)]
    context: BTreeMap<String, String>,
}

async fn execute_plugin_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ExecutePluginInput>,
) -> ApiResult<Json<iceage_core::plugin::PluginActionResponse>> {
    let resp = state
        .plugins
        .execute_action(PluginActionRequest {
            plugin_id: id,
            action: req.action,
            inputs: req.inputs,
            context: req.context,
        })
        .await?;
    Ok(Json(resp))
}

// ---------------------------------------------------------------------------
// 11. HA Scheduler Status, Pause & Resume
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct SchedulerRunsQuery {
    #[serde(default)]
    catalog_id: Option<String>,
    #[serde(default)]
    table: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

/// Scheduled build history (most recent first), with any open failure streak per table.
async fn scheduler_runs_handler(
    State(state): State<AppState>,
    _user: AuthenticatedUser,
    Query(q): Query<SchedulerRunsQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    use iceage_core::security::redact_secrets;
    let mut runs = state.db.list_scheduled_runs(
        q.catalog_id.as_deref(),
        q.table.as_deref(),
        q.limit.unwrap_or(100).min(1000),
    )?;
    // Errors can quote transform output or connection strings.
    for r in &mut runs {
        r.error = r.error.as_deref().map(redact_secrets);
    }
    let streak = match (&q.catalog_id, &q.table) {
        (Some(c), Some(t)) => {
            iceage_cicd::job_state::load_streak(&state.db, &iceage_cicd::job_state::build_job(c, t))
                .map(|mut s| {
                    s.last_error = redact_secrets(&s.last_error);
                    s
                })
        }
        _ => None,
    };
    Ok(Json(
        serde_json::json!({ "runs": runs, "failure_streak": streak }),
    ))
}

async fn scheduler_status_handler(
    State(state): State<AppState>,
) -> ApiResult<Json<serde_json::Value>> {
    let lease = state.db.get_lease(SCHEDULER_LEASE_NAME)?;
    let now_utc = Utc::now();
    let lease_active = lease
        .as_ref()
        .and_then(|l| chrono::DateTime::parse_from_rfc3339(&l.expires_at).ok())
        .map(|exp| exp.with_timezone(&Utc) > now_utc)
        .unwrap_or(false);
    let scheduler_leader = lease
        .as_ref()
        .map(|l| lease_active && l.holder_id == state.scheduler.holder_id)
        .unwrap_or(false);

    Ok(Json(serde_json::json!({
        "scheduler_leader": scheduler_leader,
        "scheduler_holder_id": lease.as_ref().map(|l| l.holder_id.clone()).unwrap_or_else(|| state.scheduler.holder_id.clone()),
        "local_node_id": state.scheduler.holder_id,
        "scheduler_fencing_token": lease.as_ref().map(|l| l.fencing_token).unwrap_or(0),
        "lease_acquired_at": lease.as_ref().map(|l| l.acquired_at.clone()),
        "lease_expires_at": lease.as_ref().map(|l| l.expires_at.clone()),
        "paused": state.scheduler.is_paused(),
        "last_tick_at": state.scheduler.last_tick_at(),
        "db_backend": state.scheduler.db_backend.backend,
        "db_ha_ready": state.scheduler.db_backend.ha_ready,
        "db_notes": state.scheduler.db_backend.notes,
        "auth_mode": state.auth_config.mode.as_str(),
        "dev_mode": state.auth_config.mode != iceage_core::rbac::AuthMode::Enforced,
    })))
}

async fn scheduler_pause_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
) -> ApiResult<Json<serde_json::Value>> {
    user.require(Role::Admin, "scheduler.pause")?;
    state.set_scheduler_paused(true, user.subject())?;
    record_audit(
        &state,
        &user,
        "scheduler.pause",
        "scheduler",
        Some(SCHEDULER_LEASE_NAME.to_string()),
        None,
        "SUCCESS",
        200,
        serde_json::json!({ "paused": true }),
    );
    Ok(Json(serde_json::json!({ "ok": true, "paused": true })))
}

async fn scheduler_resume_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
) -> ApiResult<Json<serde_json::Value>> {
    user.require(Role::Admin, "scheduler.resume")?;
    state.set_scheduler_paused(false, user.subject())?;
    record_audit(
        &state,
        &user,
        "scheduler.resume",
        "scheduler",
        Some(SCHEDULER_LEASE_NAME.to_string()),
        None,
        "SUCCESS",
        200,
        serde_json::json!({ "paused": false }),
    );
    Ok(Json(serde_json::json!({ "ok": true, "paused": false })))
}

// ---------------------------------------------------------------------------
// 12. Enterprise Auth, RBAC Tokens, Role Bindings & Tamper-Evident Audit Log
// ---------------------------------------------------------------------------

async fn auth_me_handler(user: AuthenticatedUser) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(serde_json::json!({
        "subject": user.0.subject,
        "role": user.0.role.as_str(),
        "auth_method": user.0.auth_method,
        "token_id": user.0.token_id,
        "agent": user.0.agent,
        "scopes": user.0.scopes,
        "permissions": {
            "read": user.0.role.can_read(),
            "write_data": user.0.role.can_write_data(),
            "approve_or_merge": user.0.role.can_approve_or_merge(),
            "admin": user.0.role.can_admin(),
        }
    })))
}

async fn auth_config_handler(State(state): State<AppState>) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(serde_json::json!({
        "auth_mode": state.auth_config.mode.as_str(),
        "oidc_configured": state.auth_config.oidc_configured,
        "oidc_issuer": state.auth_config.oidc_issuer,
        "oidc_client_id": state.auth_config.oidc_client_id,
        "github_sso_configured": state.auth_config.github_sso_configured,
        "bootstrap_admin_token_configured": state.auth_config.bootstrap_admin_token_configured,
        "dev_auth_network_exposed": state.auth_config.dev_auth_network_exposed,
        "db_backend": state.scheduler.db_backend,
    })))
}

async fn list_tokens_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
) -> ApiResult<Json<Vec<ApiTokenRecord>>> {
    user.require(Role::Admin, "token.list")?;
    Ok(Json(state.db.list_api_tokens()?))
}

#[derive(Deserialize)]
struct CreateTokenInput {
    name: String,
    #[serde(default)]
    subject: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    expires_in_days: Option<i64>,
    /// The token is held by an AI agent (see `docs/SECURITY.md`).
    #[serde(default)]
    agent: bool,
    /// Action names the token may call as writes (for example `pr.approve`). Unset means no limit.
    #[serde(default)]
    scopes: Option<Vec<String>>,
}

/// Longest token lifetime accepted by `POST /api/auth/tokens` (10 years).
const MAX_TOKEN_EXPIRY_DAYS: i64 = 3650;

async fn create_token_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Json(input): Json<CreateTokenInput>,
) -> ApiResult<Json<serde_json::Value>> {
    user.require(Role::Admin, "token.create")?;
    if input.name.trim().is_empty() {
        return Err(ApiError::bad_request("token name cannot be empty"));
    }
    let role_str = input.role.as_deref().unwrap_or("engineer");
    let role = Role::parse(role_str)?;
    let subject = input
        .subject
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| input.name.trim().to_string());
    let scopes = match input.scopes {
        None => None,
        Some(list) => {
            let mut clean: Vec<String> = Vec::new();
            for s in list {
                let s = s.trim().to_string();
                if s.is_empty() || s.len() > 64 {
                    return Err(ApiError::bad_request(
                        "scopes must be non-empty action names such as \"pr.approve\"",
                    ));
                }
                if !clean.contains(&s) {
                    clean.push(s);
                }
            }
            Some(clean)
        }
    };
    let (raw_token, token_hash) = generate_pat();
    let now = Utc::now();
    let expires_at = match input.expires_in_days {
        None => None,
        Some(d) => {
            let when = (1..=MAX_TOKEN_EXPIRY_DAYS)
                .contains(&d)
                .then(|| chrono::Duration::try_days(d))
                .flatten()
                .and_then(|dur| now.checked_add_signed(dur))
                .ok_or_else(|| {
                    ApiError::bad_request(format!(
                        "expires_in_days must be between 1 and {MAX_TOKEN_EXPIRY_DAYS}"
                    ))
                })?;
            Some(when.to_rfc3339())
        }
    };
    let rec = ApiTokenRecord {
        id: iceage_storage::db::StateDb::new_id(),
        name: input.name.trim().to_string(),
        token_hash,
        subject: subject.clone(),
        role: role.as_str().to_string(),
        created_by: user.subject().to_string(),
        created_at: now.to_rfc3339(),
        expires_at: expires_at.clone(),
        revoked_at: None,
        agent: input.agent,
        scopes,
    };
    state.db.insert_api_token(&rec)?;
    record_audit(
        &state,
        &user,
        "token.create",
        "api_token",
        Some(rec.id.clone()),
        None,
        "SUCCESS",
        200,
        serde_json::json!({ "name": rec.name, "subject": subject, "role": rec.role, "agent": rec.agent, "scopes": rec.scopes }),
    );
    Ok(Json(serde_json::json!({
        "id": rec.id,
        "name": rec.name,
        "subject": rec.subject,
        "role": rec.role,
        "created_by": rec.created_by,
        "created_at": rec.created_at,
        "expires_at": rec.expires_at,
        "agent": rec.agent,
        "scopes": rec.scopes,
        "token": raw_token,
    })))
}

async fn revoke_token_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    user.require(Role::Admin, "token.revoke")?;
    if !state.db.revoke_api_token(&id)? {
        return Err(ApiError::not_found(format!(
            "API token {id:?} not found or already revoked"
        )));
    }
    record_audit(
        &state,
        &user,
        "token.revoke",
        "api_token",
        Some(id),
        None,
        "SUCCESS",
        200,
        serde_json::json!({}),
    );
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn list_role_bindings_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
) -> ApiResult<Json<Vec<RoleBindingRecord>>> {
    user.require(Role::Viewer, "role_binding.list")?;
    Ok(Json(state.db.list_role_bindings()?))
}

#[derive(Deserialize)]
struct UpsertRoleBindingInput {
    subject: String,
    role: String,
    #[serde(default)]
    provider: Option<String>,
}

async fn upsert_role_binding_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Json(input): Json<UpsertRoleBindingInput>,
) -> ApiResult<Json<RoleBindingRecord>> {
    user.require(Role::Admin, "role_binding.upsert")?;
    if input.subject.trim().is_empty() {
        return Err(ApiError::bad_request("subject cannot be empty"));
    }
    let role = Role::parse(&input.role)?;
    let rec = RoleBindingRecord {
        id: iceage_storage::db::StateDb::new_id(),
        subject: input.subject.trim().to_string(),
        role: role.as_str().to_string(),
        provider: input
            .provider
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "local".to_string()),
        created_at: Utc::now().to_rfc3339(),
    };
    state.db.upsert_role_binding(&rec)?;
    record_audit(
        &state,
        &user,
        "role_binding.upsert",
        "role_binding",
        Some(rec.id.clone()),
        None,
        "SUCCESS",
        200,
        serde_json::json!({ "subject": rec.subject, "role": rec.role, "provider": rec.provider }),
    );
    Ok(Json(rec))
}

async fn delete_role_binding_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    user.require(Role::Admin, "role_binding.delete")?;
    if !state.db.delete_role_binding(&id)? {
        return Err(ApiError::not_found(format!(
            "Role binding {id:?} not found"
        )));
    }
    record_audit(
        &state,
        &user,
        "role_binding.delete",
        "role_binding",
        Some(id),
        None,
        "SUCCESS",
        200,
        serde_json::json!({}),
    );
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Deserialize)]
struct AuditQuery {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    actor: Option<String>,
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    resource_type: Option<String>,
}

async fn list_audit_events_handler(
    State(state): State<AppState>,
    Query(q): Query<AuditQuery>,
) -> ApiResult<Json<Vec<AuditEventDto>>> {
    let events = state.db.list_audit_events(
        q.limit.unwrap_or(100),
        q.actor.as_deref().filter(|s| !s.trim().is_empty()),
        q.action.as_deref().filter(|s| !s.trim().is_empty()),
        q.resource_type.as_deref().filter(|s| !s.trim().is_empty()),
    )?;
    let prs: BTreeMap<String, i64> = state
        .db
        .list_pull_requests()
        .unwrap_or_default()
        .into_iter()
        .map(|p| (p.id, p.number))
        .collect();
    let channels: BTreeMap<String, String> = state
        .db
        .list_release_channels(None, None)
        .unwrap_or_default()
        .into_iter()
        .map(|c| (c.id, format!("{} {}", c.logical_asset, c.channel_name)))
        .collect();
    let out = events
        .into_iter()
        .map(|ev| {
            let id = ev.resource_id.clone().unwrap_or_default();
            let pr_number_detail = ev.details_json.get("pr_number").and_then(|v| v.as_i64());
            let resource_label = match ev.resource_type.as_str() {
                "pull_request" => prs
                    .get(&id)
                    .copied()
                    .or(pr_number_detail)
                    .map(|n| format!("PR #{n}")),
                "release_channel" | "channel" => {
                    channels.get(&id).map(|name| format!("channel {name}"))
                }
                _ => None,
            };
            AuditEventDto {
                event: ev,
                resource_label,
            }
        })
        .collect();
    Ok(Json(out))
}

#[derive(Serialize)]
struct AuditEventDto {
    #[serde(flatten)]
    event: AuditEventRecord,
    /// Human-readable name for the resource (e.g. "PR #2"), when one is known.
    resource_label: Option<String>,
}

async fn verify_audit_chain_handler(
    State(state): State<AppState>,
) -> ApiResult<Json<AuditChainVerification>> {
    Ok(Json(state.db.verify_audit_chain()?))
}

// ---------------------------------------------------------------------------
// 13. Multi-Branch Drop & Fast-Forward Operations
// ---------------------------------------------------------------------------

async fn drop_branch_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path((catalog_id, fqn, branch)): Path<(String, String, String)>,
) -> ApiResult<Json<serde_json::Value>> {
    user.require(Role::Approver, "branch.drop")?;
    validate_identifier(&fqn, true)?;
    validate_identifier(&branch, false)?;
    let cat = state.catalog_record(&catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let bridge = CatalogBridge {
        catalog_id: &cat.id,
        rest: &rest,
        router: &router,
        sail: sail.as_ref(),
    };
    bridge.drop_branch(&fqn, &branch).await?;
    record_audit(
        &state,
        &user,
        "branch.drop",
        "branch",
        Some(format!("{fqn}@{branch}")),
        Some(cat.id),
        "SUCCESS",
        200,
        serde_json::json!({ "fqn": fqn, "branch": branch }),
    );
    Ok(Json(
        serde_json::json!({ "ok": true, "fqn": fqn, "dropped_branch": branch }),
    ))
}

#[derive(Deserialize, Default)]
struct FastForwardInput {
    /// The `main` snapshot the caller looked at; the move is refused if `main` has changed since.
    #[serde(default)]
    expected_main_snapshot: Option<String>,
}

/// Break-glass move of `main` to a branch head, outside the PR flow. Admin only, and refused
/// while the branch has an open PR: those must go through the gated, approved merge instead.
async fn fast_forward_branch_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path((catalog_id, fqn, branch)): Path<(String, String, String)>,
    body: Option<Json<FastForwardInput>>,
) -> ApiResult<Json<serde_json::Value>> {
    let refuse = |e: ApiError| {
        crate::auth::audit_refusal(
            &state,
            &user,
            "branch.fast_forward",
            "branch",
            Some(format!("{fqn}@{branch}")),
            &e,
        );
        e
    };
    user.require(Role::Admin, "branch.fast_forward")
        .map_err(refuse)?;
    validate_identifier(&fqn, true)?;
    validate_identifier(&branch, false)?;
    if let Some(pr) = state.db.list_pull_requests()?.into_iter().find(|p| {
        p.catalog_id == catalog_id
            && p.branch_name == branch
            && !matches!(p.status.as_str(), "MERGED" | "CLOSED" | "REJECTED")
    }) {
        return Err(refuse(ApiError::from(IceAgeError::Conflict(format!(
            "branch {branch} belongs to open PR #{} ({}); merge it through the PR so gates and approvals apply",
            pr.number, pr.status
        )))));
    }
    let expected_main = match body.and_then(|b| b.0.expected_main_snapshot) {
        Some(s) if !s.trim().is_empty() => Some(s.trim().parse::<i64>().map_err(|_| {
            ApiError::bad_request(format!("expected_main_snapshot {s:?} is not a snapshot id"))
        })?),
        _ => None,
    };
    let cat = state.catalog_record(&catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let bridge = CatalogBridge {
        catalog_id: &cat.id,
        rest: &rest,
        router: &router,
        sail: sail.as_ref(),
    };
    bridge
        .fast_forward_branch(&fqn, &branch, expected_main)
        .await
        .map_err(|e| refuse(ApiError::from(e)))?;
    record_audit(
        &state,
        &user,
        "branch.fast_forward",
        "branch",
        Some(format!("{fqn}@{branch}")),
        Some(cat.id),
        "SUCCESS",
        200,
        serde_json::json!({ "fqn": fqn, "branch": branch }),
    );
    Ok(Json(
        serde_json::json!({ "ok": true, "fqn": fqn, "fast_forwarded_branch": branch }),
    ))
}

// ---------------------------------------------------------------------------
// 14. Software-Style LTS & Release Channels
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ChannelsQuery {
    #[serde(default)]
    catalog_id: Option<String>,
    #[serde(default)]
    logical_asset: Option<String>,
}

async fn list_channels_handler(
    State(state): State<AppState>,
    Query(q): Query<ChannelsQuery>,
) -> ApiResult<Json<Vec<ChannelView>>> {
    Ok(Json(state.channels.list_channels(
        q.catalog_id.as_deref().filter(|s| !s.trim().is_empty()),
        q.logical_asset.as_deref().filter(|s| !s.trim().is_empty()),
    )?))
}

async fn get_channel_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<ChannelDetailView>> {
    Ok(Json(state.channels.get_channel_detail(&id)?))
}

async fn create_channel_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Json(req): Json<CreateChannelRequest>,
) -> ApiResult<Json<ChannelView>> {
    user.require(Role::Engineer, "channel.create")?;
    let cat = state.catalog_record(&req.catalog_id)?;
    let rest = state.rest_client(&cat);
    let sail = state.sail_client(&cat)?;
    let created = state
        .channels
        .create_channel(&rest, sail.as_ref(), req)
        .await?;
    record_audit(
        &state,
        &user,
        "channel.create",
        "release_channel",
        Some(created.channel.id.clone()),
        Some(created.channel.catalog_id.clone()),
        "SUCCESS",
        200,
        serde_json::json!({
            "logical_asset": created.channel.logical_asset,
            "channel_name": created.channel.channel_name,
            "tier": created.channel.channel_tier
        }),
    );
    Ok(Json(created))
}

async fn list_channel_consumers_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<ReleaseChannelConsumerRecord>>> {
    let detail = state.channels.get_channel_detail(&id)?;
    Ok(Json(detail.consumers))
}

async fn add_channel_consumer_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    Json(req): Json<AddConsumerRequest>,
) -> ApiResult<Json<ReleaseChannelConsumerRecord>> {
    user.require(Role::Engineer, "channel.consumer.add")?;
    let c = state.channels.add_consumer(&id, req)?;
    record_audit(
        &state,
        &user,
        "channel.consumer.add",
        "channel_consumer",
        Some(c.id.clone()),
        None,
        "SUCCESS",
        200,
        serde_json::json!({ "channel_id": id, "consumer_name": c.consumer_name, "status": c.migration_status }),
    );
    Ok(Json(c))
}

#[derive(Deserialize)]
struct UpdateConsumerStatusInput {
    #[serde(alias = "migration_status")]
    status: String,
}

async fn update_channel_consumer_status_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path((id, cid)): Path<(String, String)>,
    Json(req): Json<UpdateConsumerStatusInput>,
) -> ApiResult<Json<ReleaseChannelConsumerRecord>> {
    user.require(Role::Engineer, "channel.consumer.status")?;
    let updated = state
        .channels
        .update_consumer_status(&id, &cid, &req.status)?;
    record_audit(
        &state,
        &user,
        "channel.consumer.status",
        "channel_consumer",
        Some(updated.id.clone()),
        None,
        "SUCCESS",
        200,
        serde_json::json!({ "channel_id": id, "consumer": updated.consumer_name, "status": updated.migration_status }),
    );
    Ok(Json(updated))
}

async fn channel_heartbeat_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<HeartbeatRequest>,
) -> ApiResult<Json<ReleaseChannelConsumerRecord>> {
    Ok(Json(state.channels.record_heartbeat(&id, req)?))
}

#[derive(Deserialize)]
struct BackportChannelInput {
    #[serde(default)]
    source_channel_id: Option<String>,
    #[serde(default)]
    trigger_kind: Option<String>,
}

async fn channel_backport_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    body: Option<Json<BackportChannelInput>>,
) -> ApiResult<Json<ChannelBackportRecord>> {
    user.require(Role::Engineer, "channel.backport")?;
    let detail = state.channels.get_channel_detail(&id)?;
    let cat = state.catalog_record(&detail.channel.channel.catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let inp = body.map(|b| b.0).unwrap_or(BackportChannelInput {
        source_channel_id: None,
        trigger_kind: None,
    });
    let bp = state
        .channels
        .backport_to_lts(
            &rest,
            &router,
            sail.as_ref(),
            &detail.channel.channel.id,
            inp.source_channel_id.as_deref(),
            inp.trigger_kind.as_deref().unwrap_or("manual"),
        )
        .await?;
    record_audit(
        &state,
        &user,
        "channel.backport",
        "release_channel",
        Some(detail.channel.channel.id),
        Some(cat.id),
        "SUCCESS",
        200,
        serde_json::json!({ "backport_id": bp.id, "status": bp.status }),
    );
    Ok(Json(bp))
}

#[derive(Deserialize)]
struct PromoteChannelInput {
    #[serde(default, alias = "channel_tier")]
    tier: Option<String>,
    #[serde(default)]
    schema_version: Option<String>,
}

async fn channel_promote_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    body: Option<Json<PromoteChannelInput>>,
) -> ApiResult<Json<ChannelView>> {
    user.require(Role::Approver, "channel.promote")?;
    let inp = body.map(|b| b.0).unwrap_or(PromoteChannelInput {
        tier: None,
        schema_version: None,
    });
    let promoted =
        state
            .channels
            .promote_channel(&id, inp.tier.as_deref(), inp.schema_version.as_deref())?;
    record_audit(
        &state,
        &user,
        "channel.promote",
        "release_channel",
        Some(promoted.channel.id.clone()),
        Some(promoted.channel.catalog_id.clone()),
        "SUCCESS",
        200,
        serde_json::json!({ "channel_name": promoted.channel.channel_name, "tier": promoted.channel.channel_tier }),
    );
    Ok(Json(promoted))
}

#[derive(Deserialize)]
struct RetireChannelInput {
    #[serde(default)]
    force: Option<bool>,
}

async fn channel_retire_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    body: Option<Json<RetireChannelInput>>,
) -> ApiResult<Json<ChannelView>> {
    let force = body.and_then(|b| b.0.force).unwrap_or(false);
    if force {
        user.require(Role::Admin, "channel.retire.force")?;
    } else {
        user.require(Role::Approver, "channel.retire")?;
    }
    let detail = state.channels.get_channel_detail(&id)?;
    let cat = state.catalog_record(&detail.channel.channel.catalog_id)?;
    let rest = state.rest_client(&cat);
    let sail = state.sail_client(&cat)?;
    let retired = state
        .channels
        .retire_channel(&rest, sail.as_ref(), &state.alerts, &id, force)
        .await?;
    record_audit(
        &state,
        &user,
        "channel.retire",
        "release_channel",
        Some(retired.channel.id.clone()),
        Some(retired.channel.catalog_id.clone()),
        "SUCCESS",
        200,
        serde_json::json!({ "channel_name": retired.channel.channel_name, "force": force }),
    );
    Ok(Json(retired))
}

// ---------------------------------------------------------------------------
// 15. GitOps Full Deployment Export / Plan / Import
// ---------------------------------------------------------------------------

async fn collect_catalog_manifests_and_refs(
    state: &AppState,
) -> (
    BTreeMap<String, serde_json::Value>,
    BTreeMap<String, serde_json::Value>,
) {
    let mut manifests = BTreeMap::new();
    let mut refs = BTreeMap::new();
    let Ok(router) = state.router() else {
        return (manifests, refs);
    };
    let Ok(cats) = state.db.list_catalogs() else {
        return (manifests, refs);
    };
    for cat in cats {
        let rest = state.rest_client(&cat);
        let Ok(nss) =
            tokio::time::timeout(std::time::Duration::from_secs(2), rest.list_namespaces())
                .await
                .unwrap_or_else(|_| Err(IceAgeError::Http("timeout".into())))
        else {
            continue;
        };
        for ns_parts in nss {
            let ns = ns_parts.join(".");
            for ident in rest.list_tables(&ns).await.unwrap_or_default() {
                let fqn = ident.fqn();
                if let Ok(loaded) = rest.load_table_fqn(&fqn).await {
                    let key = format!("{}/{}", cat.id, fqn);
                    refs.insert(
                        key.clone(),
                        serde_json::to_value(&loaded.metadata.refs).unwrap_or_default(),
                    );
                    if let Ok(Ok(code)) = find_code(&router, &loaded.metadata, None).await {
                        if let Ok(bundle) = Bundle::unpack(&code.payload) {
                            if let Ok(mv) = bundle.manifest_value() {
                                manifests.insert(key, mv);
                            }
                        }
                    }
                }
            }
        }
    }
    (manifests, refs)
}

async fn gitops_bundle_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
) -> ApiResult<Json<iceage_ops::gitops::GitOpsBundle>> {
    user.require(Role::Viewer, "gitops.bundle")?;
    let (manifests, refs) = collect_catalog_manifests_and_refs(&state).await;
    let bundle = export_deployment_snapshot(&state.db, &manifests, &refs)?;
    Ok(Json(bundle))
}

#[derive(Deserialize)]
struct GitOpsExportInput {
    repo_id: String,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    subpath: Option<String>,
    #[serde(default)]
    commit_message: Option<String>,
    #[serde(default)]
    push: Option<bool>,
}

async fn gitops_export_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Json(req): Json<GitOpsExportInput>,
) -> ApiResult<Json<iceage_ops::gitops::GitOpsExportResult>> {
    user.require(Role::Engineer, "gitops.export")?;
    let repo = state
        .db
        .list_git_repos()?
        .into_iter()
        .find(|r| r.id == req.repo_id || r.name == req.repo_id)
        .ok_or_else(|| ApiError::not_found(format!("Git repo {:?} not found", req.repo_id)))?;
    let repo_path = sync_repo(&repo, &state.repos_dir()).await?;
    let branch = req
        .branch
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("iceage-gitops-{}", Utc::now().format("%Y%m%d")));
    let msg = req
        .commit_message
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "chore(iceage): export full deployment snapshot".to_string());
    let (manifests, refs) = collect_catalog_manifests_and_refs(&state).await;
    let result = export_to_git_branch_at(
        &state.db,
        &repo_path,
        &branch,
        req.subpath.as_deref(),
        &msg,
        req.push.unwrap_or(false),
        &manifests,
        &refs,
    )
    .await?;
    record_audit(
        &state,
        &user,
        "gitops.export",
        "git_repo",
        Some(repo.id),
        None,
        "SUCCESS",
        200,
        serde_json::json!({
            "branch": result.branch,
            "commit_sha": result.commit_sha,
            "files_written": result.files_written
        }),
    );
    Ok(Json(result))
}

#[derive(Deserialize)]
struct GitOpsImportInput {
    #[serde(default)]
    repo_id: Option<String>,
    #[serde(default, alias = "branch")]
    git_ref: Option<String>,
    #[serde(default)]
    subpath: Option<String>,
    #[serde(default)]
    files: Option<BTreeMap<String, String>>,
    #[serde(default)]
    env_overrides: BTreeMap<String, String>,
    #[serde(default)]
    dry_run: Option<bool>,
}

async fn resolve_gitops_input_files(
    state: &AppState,
    req: &GitOpsImportInput,
) -> ApiResult<BTreeMap<String, String>> {
    if let Some(ref f) = req.files {
        if !f.is_empty() {
            return Ok(f.clone());
        }
    }
    let repo_id = req.repo_id.as_deref().ok_or_else(|| {
        ApiError::bad_request("provide either 'files' map or 'repo_id' + 'git_ref'")
    })?;
    let git_ref = req.git_ref.as_deref().unwrap_or("main");
    let repo = state
        .db
        .list_git_repos()?
        .into_iter()
        .find(|r| r.id == repo_id || r.name == repo_id)
        .ok_or_else(|| ApiError::not_found(format!("Git repo {repo_id:?} not found")))?;
    let repo_path = sync_repo(&repo, &state.repos_dir()).await?;
    let files = load_bundle_from_git_branch(&repo_path, git_ref, req.subpath.as_deref()).await?;
    Ok(files)
}

async fn gitops_plan_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Json(req): Json<GitOpsImportInput>,
) -> ApiResult<Json<iceage_ops::gitops::GitOpsPlan>> {
    user.require(Role::Viewer, "gitops.plan")?;
    let files = resolve_gitops_input_files(&state, &req).await?;
    let plan = plan_gitops_import(&state.db, &files, &req.env_overrides)?;
    Ok(Json(plan))
}

async fn gitops_import_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Json(req): Json<GitOpsImportInput>,
) -> ApiResult<Json<iceage_ops::gitops::GitOpsImportResult>> {
    user.require(Role::Admin, "gitops.import")?;
    let files = resolve_gitops_input_files(&state, &req).await?;
    let dry_run = req.dry_run.unwrap_or(false);
    let result = apply_gitops_import(&state.db, &files, &req.env_overrides, dry_run)?;
    if !dry_run {
        record_audit(
            &state,
            &user,
            "gitops.import",
            "gitops",
            req.repo_id.clone().or(req.git_ref.clone()),
            None,
            "SUCCESS",
            200,
            serde_json::json!({
                "created": result.plan.summary.create,
                "updated": result.plan.summary.update,
                "unchanged": result.plan.summary.unchanged,
            }),
        );
    }
    Ok(Json(result))
}

// ---------------------------------------------------------------------------
// 16. 1-Command Multi-Branch Enterprise Demo Seeder
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct SeedDemoInput {
    #[serde(default)]
    catalog_id: Option<String>,
}

async fn seed_multibranch_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    body: Option<Json<SeedDemoInput>>,
) -> ApiResult<Json<SeedMultibranchResponse>> {
    user.require(Role::Admin, "demo.seed_multibranch")?;
    let cat_id = body
        .and_then(|b| b.0.catalog_id)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "site-a".to_string());
    let res = seed_multibranch_demo(&state, &cat_id).await?;
    record_audit(
        &state,
        &user,
        "demo.seed_multibranch",
        "catalog",
        Some(cat_id.clone()),
        Some(cat_id),
        "SUCCESS",
        200,
        serde_json::json!({
            "target_table": res.target_table,
            "branches": res.branches,
            "channels": res.channels,
            "prs_count": res.prs.len(),
        }),
    );
    Ok(Json(res))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_accept_string_or_integer_snapshot_ids() {
        let c: CanaryInput =
            serde_json::from_str(r#"{"pins": {"a": "9007199254740993", "b": 42}}"#).unwrap();
        assert_eq!(c.pins["a"], 9_007_199_254_740_993);
        assert_eq!(c.pins["b"], 42);
        let none: CanaryInput = serde_json::from_str("{}").unwrap();
        assert!(none.pins.is_empty());
        assert!(none.base_pins.is_empty());
        let b: CanaryInput =
            serde_json::from_str(r#"{"base_pins": {"a": "7"}, "pins": {"a": 8}}"#).unwrap();
        assert_eq!((b.base_pins["a"], b.pins["a"]), (7, 8));
        assert!(serde_json::from_str::<CanaryInput>(r#"{"pins": {"a": "x"}}"#).is_err());
        assert!(serde_json::from_str::<CanaryInput>(r#"{"pins": {"a": 1.5}}"#).is_err());
        assert!(serde_json::from_str::<CanaryInput>(r#"{"pins": {"a": null}}"#).is_err());
    }

    #[test]
    fn checkin_input_pins_and_fixed_notices_default_to_empty() {
        let base = r#""version":"1","kind":"sql","entrypoint":"q.sql""#;
        let c: CheckinInput = serde_json::from_str(&format!("{{{base}}}")).unwrap();
        assert!(c.input_pins.is_empty() && c.fixes_notices.is_empty());
        let c: CheckinInput = serde_json::from_str(&format!(
            r#"{{{base},"input_pins":{{"payments":"123"}},"fixes_notices":["n1"]}}"#
        ))
        .unwrap();
        assert_eq!(c.input_pins["payments"], 123);
        assert_eq!(c.fixes_notices, ["n1"]);
    }

    #[test]
    fn clip_json_bounds_strings_arrays_and_depth() {
        let v = serde_json::json!({"s": "y".repeat(5000), "a": vec![1; 500], "d": {"d": {"d": {"d": 1}}}});
        let c = clip_json(&v, 2);
        assert!(c["s"].as_str().unwrap().chars().count() <= NOTICE_TEXT_MAX + 1);
        assert_eq!(c["a"].as_array().unwrap().len(), 100);
        assert!(c["d"]["d"].is_null(), "nesting past the limit is cut");
    }

    #[test]
    fn fixes_notices_must_name_upstream_change_notices() {
        let tmp = tempfile::TempDir::new().unwrap();
        let state = AppState::init(tmp.path().to_path_buf(), None).unwrap();
        let mk = |category| {
            state
                .alerts
                .emit(NewAlert {
                    severity: AlertSeverity::Warning,
                    category,
                    catalog_id: None,
                    asset_fqn: None,
                    title: "t".into(),
                    message: String::new(),
                    details_json: serde_json::json!({}),
                })
                .unwrap()
                .id
        };
        let notice = mk(AlertCategory::UpstreamChange);
        let other = mk(AlertCategory::Freshness);
        check_fixed_notices(&state, &[], true).unwrap();
        check_fixed_notices(&state, std::slice::from_ref(&notice), true).unwrap();
        assert!(check_fixed_notices(&state, &[other], true).is_err());
        assert!(check_fixed_notices(&state, &["missing".into()], true).is_err());
        // Without a PR there is nothing to merge, so nothing to resolve.
        assert!(check_fixed_notices(&state, &[notice], false).is_err());
    }
}
