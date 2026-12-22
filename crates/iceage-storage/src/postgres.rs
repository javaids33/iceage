use serde::{Deserialize, Serialize};
use url::Url;

use iceage_core::security::redact_secrets;
use iceage_core::{IceAgeError, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbBackendInfo {
    /// `"sqlite"` | `"postgres"`
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sanitized_url: Option<String>,
    pub ha_ready: bool,
    pub configured: bool,
    pub notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostgresProbeResult {
    pub reachable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Inspect `ICEAGE_DATABASE_URL` and parse/validate backend configuration with zero panics.
pub fn detect_backend_from_env() -> DbBackendInfo {
    match std::env::var("ICEAGE_DATABASE_URL") {
        Ok(raw) if !raw.trim().is_empty() => parse_database_url(raw.trim()),
        _ => DbBackendInfo {
            backend: "sqlite".to_string(),
            sanitized_url: None,
            ha_ready: false,
            configured: true,
            notes: "Using the embedded SQLite state store (.iceage/state.db). Run a single IceAge replica.".to_string(),
        },
    }
}

/// Parse a database URL (`sqlite://...` or `postgres://...` / `postgresql://...`) safely,
/// stripping embedded credentials from `sanitized_url`.
pub fn parse_database_url(raw: &str) -> DbBackendInfo {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("sqlite:") {
        return DbBackendInfo {
            backend: "sqlite".to_string(),
            sanitized_url: if trimmed.is_empty() {
                None
            } else {
                Some(redact_secrets(trimmed))
            },
            ha_ready: false,
            configured: true,
            notes: "SQLite local state database configured".to_string(),
        };
    }

    if trimmed.starts_with("postgres://") || trimmed.starts_with("postgresql://") {
        match Url::parse(trimmed) {
            Ok(mut parsed) => {
                let has_host = parsed.host_str().map(|h| !h.is_empty()).unwrap_or(false);
                if parsed.password().is_some() {
                    let _ = parsed.set_password(Some("***"));
                }
                if !has_host {
                    return DbBackendInfo {
                        backend: "postgres".to_string(),
                        sanitized_url: Some(parsed.to_string()),
                        ha_ready: false,
                        configured: false,
                        notes: "ICEAGE_DATABASE_URL is missing a hostname; falling back to SQLite for local state".to_string(),
                    };
                }
                DbBackendInfo {
                    backend: "postgres".to_string(),
                    sanitized_url: Some(parsed.to_string()),
                    // State (including the scheduler lease) is still stored in SQLite in v0.1.0,
                    // so a Postgres URL does not make multiple replicas safe yet.
                    ha_ready: false,
                    configured: true,
                    notes: "Postgres URL parsed and can be probed, but v0.1.0 still keeps all state in local SQLite; run a single replica.".to_string(),
                }
            }
            Err(e) => DbBackendInfo {
                backend: "sqlite".to_string(),
                sanitized_url: Some(redact_secrets(trimmed)),
                ha_ready: false,
                configured: false,
                notes: format!(
                    "Invalid ICEAGE_DATABASE_URL ({}); falling back to local SQLite",
                    redact_secrets(&e.to_string())
                ),
            },
        }
    } else {
        DbBackendInfo {
            backend: "sqlite".to_string(),
            sanitized_url: Some(redact_secrets(trimmed)),
            ha_ready: false,
            configured: false,
            notes: "Unrecognized ICEAGE_DATABASE_URL scheme (expected sqlite:// or postgres://); falling back to local SQLite".to_string(),
        }
    }
}

/// Probe PostgreSQL connectivity with a bounded timeout (non-TLS local/VPC probe).
pub async fn probe_postgres(database_url: &str) -> Result<PostgresProbeResult> {
    let info = parse_database_url(database_url);
    if info.backend != "postgres" || !info.configured {
        return Err(IceAgeError::InvalidInput(info.notes));
    }

    let connect_fut = tokio_postgres::connect(database_url, tokio_postgres::NoTls);
    match tokio::time::timeout(std::time::Duration::from_secs(3), connect_fut).await {
        Ok(Ok((client, conn))) => {
            tokio::spawn(async move {
                let _ = conn.await;
            });
            let ver: Option<String> = client
                .query_one("SHOW server_version", &[])
                .await
                .ok()
                .and_then(|row| row.try_get::<_, String>(0).ok());
            Ok(PostgresProbeResult {
                reachable: true,
                server_version: ver,
                error: None,
            })
        }
        Ok(Err(e)) => Ok(PostgresProbeResult {
            reachable: false,
            server_version: None,
            error: Some(redact_secrets(&e.to_string())),
        }),
        Err(_) => Ok(PostgresProbeResult {
            reachable: false,
            server_version: None,
            error: Some("Postgres probe timed out after 3s".to_string()),
        }),
    }
}

/// Complete PostgreSQL v2 DDL schema matching IceAge's SQLite control-plane state model
/// (including Enterprise Auth/RBAC, Tamper-Evident Audit Log, HA Scheduler Leases, and LTS Release Channels).
pub const POSTGRES_SCHEMA_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS schema_migrations (
    version BIGINT PRIMARY KEY,
    applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS storage_routes (
    id TEXT PRIMARY KEY,
    name TEXT UNIQUE NOT NULL,
    scheme TEXT NOT NULL,
    prefix TEXT NOT NULL,
    provider TEXT NOT NULL,
    config_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    credentials_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS catalogs (
    id TEXT PRIMARY KEY,
    name TEXT UNIQUE NOT NULL,
    uri TEXT NOT NULL,
    warehouse TEXT NOT NULL,
    storage_route_id TEXT,
    sail_remote TEXT,
    auth_type TEXT NOT NULL DEFAULT 'none',
    auth_config_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    is_default BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS trusted_keys (
    key_id TEXT PRIMARY KEY,
    public_key_hex TEXT UNIQUE NOT NULL,
    label TEXT NOT NULL,
    owner TEXT NOT NULL,
    status TEXT NOT NULL,
    created_at TEXT NOT NULL,
    rotated_at TEXT,
    revoked_at TEXT,
    reason TEXT,
    provider TEXT NOT NULL DEFAULT 'local_ed25519',
    algorithm TEXT NOT NULL DEFAULT 'ed25519',
    external_key_ref TEXT,
    provider_config_json JSONB NOT NULL DEFAULT '{}'::jsonb
);

CREATE TABLE IF NOT EXISTS git_repos (
    id TEXT PRIMARY KEY,
    name TEXT UNIQUE NOT NULL,
    source_type TEXT NOT NULL,
    location TEXT NOT NULL,
    local_checkout_path TEXT,
    default_branch TEXT NOT NULL,
    transforms_root TEXT,
    last_synced_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS pull_requests (
    id TEXT PRIMARY KEY,
    number BIGINT UNIQUE NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    catalog_id TEXT NOT NULL,
    author TEXT NOT NULL,
    status TEXT NOT NULL,
    branch_name TEXT NOT NULL,
    targets_json JSONB NOT NULL,
    base_snapshots_json JSONB NOT NULL,
    head_snapshots_json JSONB NOT NULL,
    bundle_sha256 TEXT NOT NULL,
    git_repo_id TEXT,
    git_ref TEXT,
    git_commit_sha TEXT,
    diff_summary_json JSONB NOT NULL,
    blast_radius_json JSONB NOT NULL,
    approvals_json JSONB NOT NULL,
    expires_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    merged_at TEXT
);

CREATE TABLE IF NOT EXISTS workflows (
    id TEXT PRIMARY KEY,
    name TEXT UNIQUE NOT NULL,
    source_path TEXT,
    definition_yaml TEXT NOT NULL,
    triggers_json JSONB NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS workflow_runs (
    id TEXT PRIMARY KEY,
    workflow_id TEXT NOT NULL,
    trigger_type TEXT NOT NULL,
    trigger_ref TEXT,
    pr_id TEXT,
    status TEXT NOT NULL,
    started_at TEXT NOT NULL,
    finished_at TEXT,
    summary_json JSONB NOT NULL
);

CREATE TABLE IF NOT EXISTS workflow_steps (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    step_index BIGINT NOT NULL,
    name TEXT NOT NULL,
    action_type TEXT NOT NULL,
    status TEXT NOT NULL,
    exit_code BIGINT,
    duration_ms BIGINT,
    log_text TEXT NOT NULL,
    output_json JSONB NOT NULL,
    started_at TEXT NOT NULL,
    finished_at TEXT
);

CREATE TABLE IF NOT EXISTS guardrails (
    id TEXT PRIMARY KEY,
    scope TEXT UNIQUE NOT NULL,
    require_signed_bundle BOOLEAN NOT NULL DEFAULT TRUE,
    require_active_signer BOOLEAN NOT NULL DEFAULT FALSE,
    require_gates_pass BOOLEAN NOT NULL DEFAULT TRUE,
    schema_change_policy TEXT NOT NULL DEFAULT 'require_approval',
    max_row_delta_percent DOUBLE PRECISION,
    require_git_clean BOOLEAN NOT NULL DEFAULT FALSE,
    max_branch_age_hours BIGINT NOT NULL DEFAULT 24,
    require_approvals BIGINT NOT NULL DEFAULT 0,
    require_independent_approver BOOLEAN NOT NULL DEFAULT FALSE,
    require_human_approvals BIGINT NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL
);
ALTER TABLE guardrails ADD COLUMN IF NOT EXISTS require_human_approvals BIGINT NOT NULL DEFAULT 0;

CREATE TABLE IF NOT EXISTS hooks (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    point TEXT NOT NULL,
    scope TEXT NOT NULL,
    kind TEXT NOT NULL,
    command_or_ref TEXT NOT NULL,
    critical BOOLEAN NOT NULL DEFAULT TRUE,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    timeout_sec BIGINT NOT NULL DEFAULT 60,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS hook_executions (
    id TEXT PRIMARY KEY,
    hook_id TEXT NOT NULL,
    point TEXT NOT NULL,
    context_id TEXT NOT NULL,
    status TEXT NOT NULL,
    auto_rolled_back BOOLEAN NOT NULL DEFAULT FALSE,
    output_text TEXT NOT NULL,
    duration_ms BIGINT NOT NULL DEFAULT 0,
    executed_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS alerts (
    id TEXT PRIMARY KEY,
    severity TEXT NOT NULL,
    category TEXT NOT NULL,
    catalog_id TEXT,
    asset_fqn TEXT,
    title TEXT NOT NULL,
    message TEXT NOT NULL,
    details_json JSONB NOT NULL,
    status TEXT NOT NULL DEFAULT 'OPEN',
    created_at TEXT NOT NULL,
    resolved_at TEXT
);

CREATE TABLE IF NOT EXISTS webhooks (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    url TEXT NOT NULL,
    secret TEXT,
    events_json JSONB NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    last_status BIGINT,
    last_error TEXT,
    last_delivered_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS webhook_deliveries (
    id TEXT PRIMARY KEY,
    webhook_id TEXT NOT NULL,
    alert_id TEXT NOT NULL,
    attempt BIGINT NOT NULL,
    http_status BIGINT,
    response_body TEXT,
    error TEXT,
    delivered_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS integrations (
    id TEXT PRIMARY KEY,
    name TEXT UNIQUE NOT NULL,
    connector_type TEXT NOT NULL,
    config_json JSONB NOT NULL,
    credentials_json JSONB NOT NULL,
    target_catalog_id TEXT NOT NULL,
    target_table TEXT NOT NULL,
    write_mode TEXT NOT NULL DEFAULT 'append',
    schedule TEXT,
    trigger_downstream BOOLEAN NOT NULL DEFAULT TRUE,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    last_run_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS integration_runs (
    id TEXT PRIMARY KEY,
    integration_id TEXT NOT NULL,
    status TEXT NOT NULL,
    rows_ingested BIGINT NOT NULL DEFAULT 0,
    snapshot_id BIGINT,
    downstream_triggered_json JSONB NOT NULL DEFAULT '[]'::jsonb,
    error TEXT,
    started_at TEXT NOT NULL,
    finished_at TEXT
);
ALTER TABLE integration_runs ADD COLUMN IF NOT EXISTS downstream_status TEXT;
ALTER TABLE integration_runs ADD COLUMN IF NOT EXISTS downstream_errors_json JSONB NOT NULL DEFAULT '[]'::jsonb;

CREATE TABLE IF NOT EXISTS scheduled_runs (
    id TEXT PRIMARY KEY,
    catalog_id TEXT NOT NULL,
    targets_json JSONB NOT NULL,
    reason TEXT NOT NULL,
    status TEXT NOT NULL,
    error TEXT,
    snapshots_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    started_at TEXT NOT NULL,
    finished_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_scheduled_runs_catalog_finished ON scheduled_runs (catalog_id, finished_at DESC);
CREATE INDEX IF NOT EXISTS idx_scheduled_runs_finished ON scheduled_runs (finished_at);

CREATE TABLE IF NOT EXISTS asset_health_snapshots (
    id TEXT PRIMARY KEY,
    catalog_id TEXT NOT NULL,
    asset_fqn TEXT NOT NULL,
    asset_kind TEXT NOT NULL,
    score BIGINT NOT NULL,
    freshness_score BIGINT NOT NULL,
    quality_score BIGINT NOT NULL,
    contract_score BIGINT NOT NULL,
    maintenance_score BIGINT NOT NULL,
    stale_branches_count BIGINT NOT NULL DEFAULT 0,
    unsigned_writes_count BIGINT NOT NULL DEFAULT 0,
    issues_json JSONB NOT NULL DEFAULT '[]'::jsonb,
    checked_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS migrations (
    id TEXT PRIMARY KEY,
    name TEXT UNIQUE NOT NULL,
    catalog_id TEXT NOT NULL,
    v1_table TEXT NOT NULL,
    v2_table TEXT NOT NULL,
    compat_view TEXT,
    mode TEXT NOT NULL,
    status TEXT NOT NULL,
    sunset_at TEXT,
    v1_reads_estimate BIGINT NOT NULL DEFAULT 0,
    notes TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS plugins (
    id TEXT PRIMARY KEY,
    name TEXT UNIQUE NOT NULL,
    version TEXT NOT NULL,
    kind TEXT NOT NULL,
    manifest_path TEXT NOT NULL,
    capabilities_json JSONB NOT NULL,
    config_json JSONB NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    installed_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS api_tokens (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    token_hash TEXT UNIQUE NOT NULL,
    subject TEXT NOT NULL,
    role TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT,
    revoked_at TEXT,
    agent BOOLEAN NOT NULL DEFAULT FALSE,
    scopes_json TEXT
);
ALTER TABLE api_tokens ADD COLUMN IF NOT EXISTS agent BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE api_tokens ADD COLUMN IF NOT EXISTS scopes_json TEXT;

CREATE TABLE IF NOT EXISTS role_bindings (
    id TEXT PRIMARY KEY,
    subject TEXT NOT NULL,
    role TEXT NOT NULL,
    provider TEXT NOT NULL DEFAULT 'local',
    created_at TEXT NOT NULL,
    UNIQUE(subject, provider)
);

CREATE TABLE IF NOT EXISTS audit_events (
    id TEXT PRIMARY KEY,
    ts TEXT NOT NULL,
    actor TEXT NOT NULL,
    actor_role TEXT NOT NULL,
    auth_method TEXT NOT NULL,
    action TEXT NOT NULL,
    resource_type TEXT NOT NULL,
    resource_id TEXT,
    catalog_id TEXT,
    outcome TEXT NOT NULL,
    status_code BIGINT NOT NULL,
    details_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    prev_hash TEXT NOT NULL,
    event_hash TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS scheduler_leases (
    lease_name TEXT PRIMARY KEY,
    holder_id TEXT NOT NULL,
    acquired_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    fencing_token BIGINT NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS release_channels (
    id TEXT PRIMARY KEY,
    catalog_id TEXT NOT NULL,
    logical_asset TEXT NOT NULL,
    channel_name TEXT NOT NULL,
    channel_tier TEXT NOT NULL,
    backing_mode TEXT NOT NULL,
    target_fqn TEXT NOT NULL,
    iceberg_ref TEXT,
    schema_version TEXT NOT NULL,
    pinned_bundle_sha256 TEXT,
    migration_id TEXT,
    auto_backport BOOLEAN NOT NULL DEFAULT FALSE,
    sunset_at TEXT,
    sunset_policy TEXT NOT NULL DEFAULT 'WARN_ONLY',
    last_published_snapshot_id BIGINT,
    last_published_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(catalog_id, logical_asset, channel_name)
);

CREATE TABLE IF NOT EXISTS release_channel_consumers (
    id TEXT PRIMARY KEY,
    channel_id TEXT NOT NULL REFERENCES release_channels(id) ON DELETE CASCADE,
    consumer_name TEXT NOT NULL,
    consumer_kind TEXT NOT NULL DEFAULT 'bi_dashboard',
    owner TEXT NOT NULL DEFAULT 'analytics',
    contact_channel TEXT,
    migration_status TEXT NOT NULL DEFAULT 'ON_LTS',
    read_count_total BIGINT NOT NULL DEFAULT 0,
    read_count_24h BIGINT NOT NULL DEFAULT 0,
    first_seen_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    migrated_at TEXT,
    metadata_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    UNIQUE(channel_id, consumer_name)
);

CREATE TABLE IF NOT EXISTS channel_read_events (
    id TEXT PRIMARY KEY,
    channel_id TEXT NOT NULL REFERENCES release_channels(id) ON DELETE CASCADE,
    consumer_id TEXT NOT NULL REFERENCES release_channel_consumers(id) ON DELETE CASCADE,
    query_engine TEXT NOT NULL,
    snapshot_id BIGINT,
    rows_scanned BIGINT,
    observed_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS channel_backports (
    id TEXT PRIMARY KEY,
    source_channel_id TEXT NOT NULL,
    target_channel_id TEXT NOT NULL,
    trigger_kind TEXT NOT NULL,
    source_snapshot_id BIGINT,
    target_snapshot_id BIGINT,
    status TEXT NOT NULL,
    error TEXT,
    started_at TEXT NOT NULL,
    finished_at TEXT
);
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_postgres_and_sqlite_urls_without_leaking_passwords() {
        let pg =
            parse_database_url("postgres://iceage:super_secret_pw@pg.internal:5432/iceage_prod");
        assert_eq!(pg.backend, "postgres");
        assert!(!pg.ha_ready, "state is not stored in Postgres yet");
        assert!(pg.configured);
        let sanitized = pg.sanitized_url.unwrap();
        assert!(!sanitized.contains("super_secret_pw"));
        assert!(sanitized.contains("pg.internal:5432/iceage_prod"));

        let sq = parse_database_url("");
        assert_eq!(sq.backend, "sqlite");
        assert!(!sq.ha_ready);

        let bad = parse_database_url("mysql://foo:bar@host/db");
        assert_eq!(bad.backend, "sqlite");
        assert!(!bad.configured);
        assert!(!bad.sanitized_url.unwrap().contains("bar"));

        assert!(POSTGRES_SCHEMA_DDL.contains("audit_events"));
        assert!(POSTGRES_SCHEMA_DDL.contains("scheduler_leases"));
        assert!(POSTGRES_SCHEMA_DDL.contains("release_channels"));
        assert!(POSTGRES_SCHEMA_DDL.contains("CREATE TABLE IF NOT EXISTS scheduled_runs"));
        assert!(POSTGRES_SCHEMA_DDL.contains("downstream_errors_json"));
        assert!(POSTGRES_SCHEMA_DDL.contains("auto_backport BOOLEAN NOT NULL DEFAULT FALSE"));
    }
}
