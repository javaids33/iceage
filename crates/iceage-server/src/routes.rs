use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Instant;

use axum::extract::{Path, Query, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chrono::Utc;
use serde::{Deserialize, Deserializer, Serialize};
use tower_http::cors::CorsLayer;

use iceage_cicd::alerts::UpsertWebhookRequest;
use iceage_cicd::guardrails::{upsert_guardrail, UpsertGuardrailRequest};
use iceage_cicd::hooks::UpsertHookRequest;
use iceage_cicd::migrations::CreateMigrationRequest;
use iceage_cicd::pr::{
    approve_pr, close_pr, merge_pr, open_ab_trial, open_pr, recheck_pr, revert_table,
    CicdContext, OpenPrRequest, PrDiffSummary as CicdPrDiffSummary,
};
use iceage_cicd::workflows::{WorkflowBundleContext, WorkflowRunWithSteps};
use iceage_core::bundle::{Bundle, GitProvenance, Manifest};
use iceage_core::cron;
use iceage_core::keyring::{sign_bundle, KeyStatus, TrustedKey};
use iceage_core::plugin::{PluginActionRequest, PluginExecutor, PluginInfo};
use iceage_core::puffin::RUSTLAKE_TABLE_CODE_V1;
use iceage_core::security::{redact_secrets, validate_identifier};
use iceage_core::IceAgeError;
use iceage_exec::git_repo::{
    diff_commits, list_commits, package_from_git, sync_repo, validate_git_location, GitCommitInfo,
};
use iceage_exec::polyglot::available_runtimes;
use iceage_exec::runner::{execute_bundle_on_branch, reproduce_snapshot, BuildBranchOptions, ExecContext};
use iceage_exec::sail::{batches_to_json_rows, SailClient};
use iceage_ops::health::{evaluate_catalog_health, list_latest_health, summarize_health, HealthEvalContext};
use iceage_ops::integrations::{
    delete_integration, list_integration_runs, list_integrations, run_integration,
    upsert_integration, IntegrationExecContext, IntegrationView, UpsertIntegrationRequest,
};
use iceage_storage::dag::{reconstruct_table_dag, CodeStatus as DagCodeStatus};
use iceage_storage::db::{
    AlertRecord, CatalogRecord, GitRepoRecord, GuardrailRecord, HookExecutionRecord, HookRecord,
    IntegrationRunRecord, MigrationRecord, PullRequestRecord, WorkflowRecord, WorkflowRunRecord,
    WorkflowStepRecord,
};
use iceage_storage::iceberg::{
    find_code, read_blobs_for_snapshot, scan_table, HOLD_PROPERTY, SUMMARY_SHA, SUMMARY_VERSION,
};
use iceage_storage::lineage::{
    BlastRadiusReport, LineageGraph, LineageIntegrationInput, LineageMigrationInput,
    LineageTableInput, NodeKind,
};
use iceage_storage::routes::{mask_json_secrets, StorageProvider, StorageRouteConfig};

use crate::assets::{serve_index, static_or_spa_fallback};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(serve_index))
        // System
        .route("/api/healthz", get(healthz))
        // Catalogs & Storage Routes
        .route("/api/catalogs", get(list_catalogs).post(create_catalog))
        .route("/api/catalogs/{id}", delete(delete_catalog_handler))
        .route(
            "/api/storage-routes",
            get(list_storage_routes).post(create_storage_route),
        )
        .route("/api/storage-routes/{id}", delete(delete_storage_route_handler))
        // Explorer, DAG, Check-In & Revert
        .route("/api/catalogs/{id}/tree", get(get_catalog_tree))
        .route("/api/catalogs/{id}/tables/{fqn}", get(get_table_detail))
        .route("/api/catalogs/{id}/tables/{fqn}/checkin", post(checkin_table))
        .route(
            "/api/catalogs/{id}/tables/{fqn}/reproduce",
            post(reproduce_table_handler),
        )
        .route("/api/catalogs/{id}/tables/{fqn}/revert", post(revert_table_handler))
        .route("/api/catalogs/{id}/tables/{fqn}/hold", post(set_hold_handler))
        .route("/api/catalogs/{id}/tables/{fqn}/sql", post(run_sql_handler))
        // Lineage & Migrations
        .route("/api/catalogs/{id}/lineage", get(get_lineage))
        .route(
            "/api/catalogs/{id}/lineage/blast-radius/{fqn}",
            get(get_blast_radius),
        )
        .route("/api/migrations", get(list_migrations).post(create_migration))
        .route("/api/migrations/{id}/advance", post(advance_migration))
        .route("/api/migrations/{id}/retire", post(retire_migration))
        // Pull Requests & A/B
        .route("/api/prs", get(list_prs).post(create_pr))
        .route("/api/prs/{id}", get(get_pr))
        .route("/api/prs/{id}/approve", post(approve_pr_handler))
        .route("/api/prs/{id}/merge", post(merge_pr_handler))
        .route("/api/prs/{id}/close", post(close_pr_handler))
        .route("/api/prs/{id}/recheck", post(recheck_pr_handler))
        // Workflows / Actions
        .route("/api/workflows", get(list_workflows).post(create_workflow))
        .route("/api/workflows/{id}/trigger", post(trigger_workflow_handler))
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
        .route("/api/integrations/{id}/runs", get(list_integration_runs_handler))
        // Asset Health
        .route("/api/asset-health", get(get_asset_health))
        .route("/api/asset-health/evaluate", post(evaluate_asset_health))
        .route("/api/asset-health/{fqn}", get(get_asset_health_detail))
        // Guardrails, Hooks, Keys, Alerts, Webhooks, Plugins
        .route("/api/guardrails", get(list_guardrails).put(update_guardrail))
        .route("/api/hooks", get(list_hooks).post(create_hook))
        .route("/api/hooks/{id}", delete(delete_hook_handler))
        .route("/api/hook-executions", get(list_hook_executions))
        .route("/api/keys", get(list_keys).post(create_or_generate_key))
        .route("/api/keys/{id}/rotate", post(rotate_key_handler))
        .route("/api/keys/{id}/revoke", post(revoke_key_handler))
        .route("/api/keys/{id}/trust", post(trust_key_handler))
        .route("/api/alerts", get(list_alerts))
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
        .layer(CorsLayer::permissive())
        .with_state(state)
}

// ---------------------------------------------------------------------------
// Flexible JSON helpers (prevent 64-bit Iceberg snapshot ID precision loss in JS)
// ---------------------------------------------------------------------------

fn deserialize_opt_i64_flexible<'de, D>(deserializer: D) -> std::result::Result<Option<i64>, D::Error>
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

fn map_code_status(s: &DagCodeStatus) -> &'static str {
    match s {
        DagCodeStatus::SignedVerified | DagCodeStatus::HistoricalVerified => "SIGNED_VERIFIED",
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
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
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
    let active_catalog = active.map(|c| c.id.clone()).unwrap_or_else(|| "site-a".into());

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

    Ok(Json(serde_json::json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "sail_reachable": sail_reachable,
        "runtimes": runtimes,
        "catalogs_count": catalogs.len(),
        "active_catalog": active_catalog,
        "unread_alerts": unread_alerts,
        "overall_health_score": overall_health_score,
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
    if input.name.trim().is_empty() || input.uri.trim().is_empty() || input.warehouse.trim().is_empty() {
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
        return Err(ApiError::not_found(format!("Storage route {id:?} not found")));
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
            let total_records = cur_snap.and_then(|s| {
                s.summary
                    .additional_properties
                    .get("total-records")
                    .and_then(|v| v.parse::<i64>().ok())
            });
            let branches: Vec<String> = meta.refs.keys().cloned().collect();

            let mut code_status = "NONE";
            let mut code_kind: Option<String> = None;
            let mut code_version: Option<String> = None;
            let mut has_code = false;

            if let Some(snap) = cur_snap {
                let blobs = read_blobs_for_snapshot(&router, &meta, snap.snapshot_id)
                    .await
                    .unwrap_or_default();
                if let Some(blob) = blobs.into_iter().find(|b| b.blob_type == RUSTLAKE_TABLE_CODE_V1)
                {
                    has_code = true;
                    code_kind = blob.properties.get("kind").cloned();
                    code_version = blob.properties.get("version").cloned();
                    if let Ok(bundle) = Bundle::unpack(&blob.payload) {
                        if let Ok(m) = bundle.manifest() {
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
                                    "SIGNED_VERIFIED"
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
            operation: n
                .operation
                .clone()
                .unwrap_or_else(|| "unknown".to_string()),
            summary: n.summary.clone(),
            refs: n.refs.clone(),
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
                    if let Some(out_spec) = outs.iter().find(|o| o.target == fqn).or_else(|| outs.first()) {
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
            cron::status(Some(sched), last_ms, None).ok().map(|st| CronStatusDto {
                schedule: st.expr,
                next_fire: st.next_fire,
                last_run: st.last_run,
                is_due: st.due,
                held: meta.is_held(),
            })
        })
    });

    // Scan up to 50 rows for immediate data preview
    let preview = if meta.current_snapshot().is_some() {
        let t0 = Instant::now();
        match scan_table(&router, meta, None, Some(50)).await {
            Ok(batches) => {
                let columns: Vec<String> = batches
                    .first()
                    .map(|b| b.schema().fields().iter().map(|f| f.name().clone()).collect())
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
            Err(_) => None,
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
                    id: f.get("id").and_then(|x| x.as_i64()).unwrap_or((i + 1) as i64) as i32,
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

async fn checkin_table(
    State(state): State<AppState>,
    Path((catalog_id, fqn)): Path<(String, String)>,
    Json(req): Json<CheckinInput>,
) -> ApiResult<Json<CheckinResponseDto>> {
    validate_identifier(&fqn, true)?;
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
                .ok_or_else(|| ApiError::not_found(format!("Git repo {:?} not found", fg.repo_id)))?;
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

    if req.open_pr.unwrap_or(true) {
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
                author: "studio-user".to_string(),
                payload,
                signed_props,
                branch_name: req.branch_name,
                git_repo_id,
                git_ref,
                git_commit_sha,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
            },
        )
        .await?;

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
            message: format!("Opened PR #{} on branch {}", details.pr.number, details.pr.branch_name),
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
        return Err(ApiError::bad_request("At least one target table is required"));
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
        obj.insert("protocol".into(), serde_json::Value::String(proto.to_string()));
    }
    if let Some(sched) = schedule.filter(|s| !s.trim().is_empty()) {
        obj.insert("schedule".into(), serde_json::Value::String(sched.to_string()));
    }
    if !output_schema.is_empty() {
        obj.insert("output_schema".into(), serde_json::to_value(output_schema).unwrap());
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
}

#[derive(Serialize)]
struct RevertResponseDto {
    ok: bool,
    fqn: String,
    reverted_to_snapshot_id: String,
    hold: bool,
    elapsed_ms: u64,
}

async fn revert_table_handler(
    State(state): State<AppState>,
    Path((catalog_id, fqn)): Path<(String, String)>,
    Json(req): Json<RevertInput>,
) -> ApiResult<Json<RevertResponseDto>> {
    validate_identifier(&fqn, true)?;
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
        if req.run_id.is_some() { None } else { Some(&fqn) },
        req.snapshot_id,
        req.run_id.as_deref(),
        hold,
    )
    .await?;

    let reverted_snap = outcome
        .reverted_targets
        .get(&fqn)
        .or_else(|| outcome.reverted_targets.values().next())
        .copied()
        .unwrap_or(0);

    Ok(Json(RevertResponseDto {
        ok: true,
        fqn,
        reverted_to_snapshot_id: reverted_snap.to_string(),
        hold: outcome.hold_applied,
        elapsed_ms: t0.elapsed().as_millis() as u64,
    }))
}

#[derive(Deserialize)]
struct HoldInput {
    hold: bool,
}

async fn set_hold_handler(
    State(state): State<AppState>,
    Path((catalog_id, fqn)): Path<(String, String)>,
    Json(req): Json<HoldInput>,
) -> ApiResult<Json<serde_json::Value>> {
    validate_identifier(&fqn, true)?;
    let cat = state.catalog_record(&catalog_id)?;
    let rest = state.rest_client(&cat);
    if req.hold {
        let mut props = BTreeMap::new();
        props.insert(HOLD_PROPERTY.to_string(), "true".to_string());
        rest.set_properties(&fqn, props).await?;
    } else {
        rest.remove_properties(&fqn, vec![HOLD_PROPERTY.to_string()])
            .await?;
    }
    Ok(Json(serde_json::json!({ "ok": true, "hold": req.hold })))
}

#[derive(Deserialize)]
struct SqlInput {
    sql: String,
}

async fn run_sql_handler(
    State(state): State<AppState>,
    Path((catalog_id, _fqn)): Path<(String, String)>,
    Json(req): Json<SqlInput>,
) -> ApiResult<Json<QueryResultDto>> {
    let trimmed = req.sql.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad_request("SQL query cannot be empty"));
    }
    let upper = trimmed.to_ascii_uppercase();
    if !(upper.starts_with("SELECT ")
        || upper.starts_with("WITH ")
        || upper.starts_with("SHOW ")
        || upper.starts_with("DESCRIBE ")
        || upper.starts_with("EXPLAIN "))
    {
        return Err(ApiError::bad_request(
            "SQL preview only allows SELECT, WITH, SHOW, DESCRIBE, or EXPLAIN queries",
        ));
    }

    let cat = state.catalog_record(&catalog_id)?;
    let sail = state
        .sail_client(&cat)?
        .ok_or_else(|| IceAgeError::SailNotConfigured(cat.id.clone()))?;

    let t0 = Instant::now();
    let batches = sail.sql_query(trimmed).await?;
    let columns: Vec<String> = batches
        .first()
        .map(|b| b.schema().fields().iter().map(|f| f.name().clone()).collect())
        .unwrap_or_default();
    let rows = batches_to_json_rows(&batches, 500);
    let row_count = rows.len();

    Ok(Json(QueryResultDto {
        columns,
        rows,
        row_count,
        elapsed_ms: t0.elapsed().as_millis() as u64,
    }))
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
                    let st = match iceage_core::keyring::verify_signature_raw(
                        &code.payload,
                        &code.properties,
                    ) {
                        Ok(signer) => match keyring.get_by_pubkey(&signer) {
                            Some(k) if k.status == KeyStatus::Revoked => "REVOKED_SIGNER",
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
    Ok(Json(state.migrations.advance_migration(&id, status.as_deref())?))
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
    #[serde(skip_serializing_if = "Option::is_none")]
    workflow_runs: Option<Vec<WorkflowRunDto>>,
    expires_at: Option<String>,
    created_at: String,
    updated_at: String,
    merged_at: Option<String>,
}

fn map_pr_to_dto(
    pr: PullRequestRecord,
    wf_runs: Option<Vec<WorkflowRunDto>>,
) -> PullRequestDto {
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
    let approvals: Vec<String> =
        serde_json::from_value(pr.approvals_json.clone()).unwrap_or_default();

    let diff_summary =
        serde_json::from_value::<CicdPrDiffSummary>(pr.diff_summary_json.clone())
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
                let mut schema_diff = Vec::new();
                for (_t, sd) in &ds.schema_diffs {
                    for col in &sd.added_columns {
                        schema_diff.push(SchemaDiffItemDto {
                            column: col.name.clone(),
                            change: "added",
                            before_type: None,
                            after_type: Some(col.data_type.clone()),
                            breaking: col.required,
                        });
                    }
                    for col in &sd.removed_columns {
                        schema_diff.push(SchemaDiffItemDto {
                            column: col.name.clone(),
                            change: "removed",
                            before_type: Some(col.data_type.clone()),
                            after_type: None,
                            breaking: true,
                        });
                    }
                    for tc in &sd.type_changes {
                        schema_diff.push(SchemaDiffItemDto {
                            column: tc.column.clone(),
                            change: "type_changed",
                            before_type: Some(tc.from_type.clone()),
                            after_type: Some(tc.to_type.clone()),
                            breaking: tc.breaking,
                        });
                    }
                    for nc in &sd.nullability_tightened {
                        schema_diff.push(SchemaDiffItemDto {
                            column: nc.clone(),
                            change: "nullability_changed",
                            before_type: Some("nullable".into()),
                            after_type: Some("required".into()),
                            breaking: true,
                        });
                    }
                }
                let base_rows_total: i64 = ds.base_rows.values().sum();
                let head_rows_total: i64 = ds.head_rows.values().sum();
                let except_all_count: i64 = ds
                    .row_diffs
                    .values()
                    .map(|r| r.symmetric_diff_count)
                    .sum();
                let mut sample_added = Vec::new();
                let mut sample_removed = Vec::new();
                for r in ds.row_diffs.values() {
                    sample_added.extend(r.added_sample.iter().cloned());
                    sample_removed.extend(r.removed_sample.iter().cloned());
                }
                sample_added.truncate(20);
                sample_removed.truncate(20);
                let delta_percent = if base_rows_total > 0 {
                    Some(((head_rows_total - base_rows_total).abs() as f64 / base_rows_total as f64) * 100.0)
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
                let guardrail_verdict = ds.guardrails.map(|g| GuardrailVerdictDto {
                    passed: g.passed,
                    violations: g.violations.into_iter().map(|v| v.message).collect(),
                    warnings: ds.gate_failures.clone(),
                });

                PrDiffSummaryDto {
                    code_diff,
                    schema_diff,
                    row_diff,
                    guardrail_verdict,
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
                trans_map.entry(d.id.clone()).or_insert_with(|| TransitiveDependentDto {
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
        workflow_runs: wf_runs,
        expires_at: pr.expires_at,
        created_at: pr.created_at,
        updated_at: pr.updated_at,
        merged_at: pr.merged_at,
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

async fn get_pr(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<PullRequestDto>> {
    let pr = state
        .db
        .get_pull_request(&id)?
        .ok_or_else(|| ApiError::not_found(format!("Pull Request {id:?} not found")))?;
    let wf_names = workflow_name_map(&state);
    let runs_raw = state.workflows.list_runs(Some(&pr.id)).unwrap_or_default();
    let runs = runs_raw
        .into_iter()
        .map(|r| {
            let steps = state.db.list_workflow_steps(&r.id).ok();
            map_workflow_run(r, &wf_names, steps)
        })
        .collect();
    Ok(Json(map_pr_to_dto(pr, Some(runs))))
}

async fn create_pr(
    State(state): State<AppState>,
    Json(req): Json<CreatePrInput>,
) -> ApiResult<Json<PullRequestDto>> {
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
        let ab_res = open_ab_trial(
            &cicd_ctx,
            &req.title,
            req.author.as_deref().unwrap_or("studio-user"),
            releases,
        )
        .await?;
        let first_pr_id = ab_res
            .first()
            .map(|r| r.pr_id.clone())
            .ok_or_else(|| ApiError::bad_request("No A/B candidate PRs created"))?;
        let pr = state
            .db
            .get_pull_request(&first_pr_id)?
            .ok_or_else(|| ApiError::not_found("Created A/B PR not found"))?;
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
            author: req.author.unwrap_or_else(|| "studio-user".to_string()),
            payload,
            signed_props,
            branch_name: req.branch_name,
            git_repo_id: None,
            git_ref: None,
            git_commit_sha: None,
            is_ab_trial: false,
            check_reproduces: req.check_reproduces.unwrap_or(false),
            lineage_override: None,
        },
    )
    .await?;

    let runs = map_workflow_runs_with_steps(details.workflow_runs, &wf_names);
    Ok(Json(map_pr_to_dto(details.pr, Some(runs))))
}

#[derive(Deserialize)]
struct ApproveInput {
    #[serde(default)]
    approver: Option<String>,
}

async fn approve_pr_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<ApproveInput>>,
) -> ApiResult<Json<PullRequestDto>> {
    let approver = body
        .and_then(|b| b.0.approver)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "data-eng".to_string());
    let pr = approve_pr(&state.db, &id, &approver)?;
    Ok(Json(map_pr_to_dto(pr, None)))
}

async fn merge_pr_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<PullRequestDto>> {
    let pr_rec = state
        .db
        .get_pull_request(&id)?
        .ok_or_else(|| ApiError::not_found(format!("Pull Request {id:?} not found")))?;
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
    let merged = merge_pr(&cicd_ctx, &id).await?;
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
    Path(id): Path<String>,
    body: Option<Json<ClosePrInput>>,
) -> ApiResult<Json<PullRequestDto>> {
    let pr_rec = state
        .db
        .get_pull_request(&id)?
        .ok_or_else(|| ApiError::not_found(format!("Pull Request {id:?} not found")))?;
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
    Ok(Json(map_pr_to_dto(closed, None)))
}

async fn recheck_pr_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<PullRequestDto>> {
    let pr_rec = state
        .db
        .get_pull_request(&id)?
        .ok_or_else(|| ApiError::not_found(format!("Pull Request {id:?} not found")))?;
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
    let details = recheck_pr(&cicd_ctx, &id).await?;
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

            let (status, exit_code, log_text, output_json) =
                if let Some(rest_path) = step_def.uses.trim().strip_prefix("plugin/") {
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

async fn list_workflow_runs(
    State(state): State<AppState>,
) -> ApiResult<Json<Vec<WorkflowRunDto>>> {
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
    Path(id): Path<String>,
    Json(req): Json<OpenPrFromGitInput>,
) -> ApiResult<Json<PullRequestDto>> {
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
    let targets_label = req
        .target
        .clone()
        .unwrap_or_else(|| packaged.bundle.manifest().map(|m| m.targets().join(", ")).unwrap_or_default());
    let title = req
        .title
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("Deploy {} from {}@{}", targets_label, repo.name, req.git_ref));
    let details = open_pr(
        &cicd_ctx,
        OpenPrRequest {
            title,
            description: req
                .description
                .or_else(|| packaged.provenance.message.clone())
                .unwrap_or_default(),
            author: req
                .author
                .or_else(|| packaged.provenance.author.clone())
                .unwrap_or_else(|| "git-sync".to_string()),
            payload: packaged.bundle.pack()?,
            signed_props: packaged.signed_props,
            branch_name: req.branch_name,
            git_repo_id: Some(repo.id),
            git_ref: Some(req.git_ref),
            git_commit_sha: Some(packaged.provenance.commit_sha),
            is_ab_trial: false,
            check_reproduces: req.check_reproduces.unwrap_or(false),
            lineage_override: None,
        },
    )
    .await?;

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
                if let Some(src) = obj.get("source_uri").and_then(|v| v.as_str()).map(str::to_string) {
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
    overall_score: i64,
    total_assets: usize,
    healthy_count: usize,
    warning_count: usize,
    critical_count: usize,
    assets: Vec<AssetHealthItemDto>,
}

fn map_health_summary(s: iceage_ops::health::HealthSummary) -> AssetHealthSummaryDto {
    AssetHealthSummaryDto {
        overall_score: s.average_score.round() as i64,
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
        };
        let summary = evaluate_catalog_health(&ctx).await?;
        all_records.extend(summary.assets);
    }

    let combined = summarize_health("all", all_records);
    Ok(Json(map_health_summary(combined)))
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

async fn list_guardrails(
    State(state): State<AppState>,
) -> ApiResult<Json<Vec<GuardrailRecord>>> {
    Ok(Json(state.db.list_guardrails()?))
}

async fn update_guardrail(
    State(state): State<AppState>,
    Json(req): Json<UpsertGuardrailRequest>,
) -> ApiResult<Json<GuardrailRecord>> {
    Ok(Json(upsert_guardrail(&state.db, req)?))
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
    Json(req): Json<UpsertHookRequest>,
) -> ApiResult<Json<HookRecord>> {
    Ok(Json(state.hooks.upsert_hook(req)?))
}

async fn delete_hook_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    if !state.hooks.delete_hook(&id)? {
        return Err(ApiError::not_found(format!("Hook {id:?} not found")));
    }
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
}

async fn create_or_generate_key(
    State(state): State<AppState>,
    Json(input): Json<KeyCreateInput>,
) -> ApiResult<Json<TrustedKey>> {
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
            Ok(Json(key))
        }
        "import" => {
            let pk_hex = input
                .public_key_hex
                .as_deref()
                .ok_or_else(|| ApiError::bad_request("public_key_hex is required for import"))?;
            let status = match input.status.as_deref() {
                Some(s) => KeyStatus::parse(s)?,
                None => KeyStatus::Active,
            };
            let key = keyring.import_public_key(pk_hex, input.label.trim(), owner, status)?;
            state.db.upsert_trusted_key(&key)?;
            Ok(Json(key))
        }
        other => Err(ApiError::bad_request(format!(
            "Unknown key action {other:?} (expected 'generate' or 'import')"
        ))),
    }
}

async fn rotate_key_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<TrustedKey>> {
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
    Ok(Json(new_key))
}

#[derive(Deserialize)]
struct RevokeKeyInput {
    #[serde(default)]
    reason: Option<String>,
}

async fn revoke_key_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<RevokeKeyInput>>,
) -> ApiResult<Json<TrustedKey>> {
    let mut keyring = state.keyring()?;
    let reason = body
        .and_then(|b| b.0.reason)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Revoked via API".to_string());
    let revoked = keyring.revoke_key(&id, reason)?;
    state.db.upsert_trusted_key(&revoked)?;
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
    Path(id): Path<String>,
    body: Option<Json<TrustKeyInput>>,
) -> ApiResult<Json<TrustedKey>> {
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
    Ok(Json(key))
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
            url: w.url,
            secret: w.secret.filter(|s| !s.is_empty()).map(|_| "***".to_string()),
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
