use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use chrono::{Duration, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// Iceberg snapshot ids are 64-bit and routinely exceed 2^53, which JavaScript rounds. Serialize
/// them as JSON strings, like every other snapshot id in the API, and accept either a string or a
/// number when reading (older GitOps exports and clients send numbers).
pub mod snapshot_id_str {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &Option<i64>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(id) => s.serialize_str(&id.to_string()),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Num(i64),
            Str(String),
        }
        match Option::<Raw>::deserialize(d)? {
            None => Ok(None),
            Some(Raw::Num(n)) => Ok(Some(n)),
            Some(Raw::Str(t)) if t.trim().is_empty() => Ok(None),
            Some(Raw::Str(t)) => t.trim().parse().map(Some).map_err(serde::de::Error::custom),
        }
    }
}

use uuid::Uuid;

use iceage_core::audit::{
    compute_event_hash as compute_audit_event_hash, verify_chain, AuditChainRow,
};
pub use iceage_core::audit::{AuditChainVerification, AuditEventRecord, NewAuditEvent};
use iceage_core::keyring::{KeyStatus, TrustedKey};
use iceage_core::rbac::AuthMode;
use iceage_core::{IceAgeError, Result};

use crate::routes::{StorageProvider, StorageRouteConfig};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogRecord {
    pub id: String,
    pub name: String,
    pub uri: String,
    pub warehouse: String,
    pub storage_route_id: Option<String>,
    pub sail_remote: Option<String>,
    pub auth_type: String,
    pub auth_config_json: serde_json::Value,
    pub is_default: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitRepoRecord {
    pub id: String,
    pub name: String,
    pub source_type: String,
    pub location: String,
    pub local_checkout_path: Option<String>,
    pub default_branch: String,
    pub transforms_root: Option<String>,
    pub last_synced_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PullRequestRecord {
    pub id: String,
    pub number: i64,
    pub title: String,
    pub description: String,
    pub catalog_id: String,
    pub author: String,
    pub status: String,
    pub branch_name: String,
    pub targets_json: serde_json::Value,
    pub base_snapshots_json: serde_json::Value,
    pub head_snapshots_json: serde_json::Value,
    pub bundle_sha256: String,
    pub git_repo_id: Option<String>,
    pub git_ref: Option<String>,
    pub git_commit_sha: Option<String>,
    pub diff_summary_json: serde_json::Value,
    pub blast_radius_json: serde_json::Value,
    pub approvals_json: serde_json::Value,
    pub expires_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub merged_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowRecord {
    pub id: String,
    pub name: String,
    pub source_path: Option<String>,
    pub definition_yaml: String,
    pub triggers_json: serde_json::Value,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowRunRecord {
    pub id: String,
    pub workflow_id: String,
    pub trigger_type: String,
    pub trigger_ref: Option<String>,
    pub pr_id: Option<String>,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub summary_json: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowStepRecord {
    pub id: String,
    pub run_id: String,
    pub step_index: i64,
    pub name: String,
    pub action_type: String,
    pub status: String,
    pub exit_code: Option<i64>,
    pub duration_ms: Option<i64>,
    pub log_text: String,
    pub output_json: serde_json::Value,
    pub started_at: String,
    pub finished_at: Option<String>,
}

/// Defined in `iceage-core` so the guardrail rules can run without a database.
pub use iceage_core::guardrails::GuardrailRecord;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookRecord {
    pub id: String,
    pub name: String,
    pub point: String,
    pub scope: String,
    pub kind: String,
    pub command_or_ref: String,
    pub critical: bool,
    pub enabled: bool,
    pub timeout_sec: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookExecutionRecord {
    pub id: String,
    pub hook_id: String,
    pub point: String,
    pub context_id: String,
    pub status: String,
    pub auto_rolled_back: bool,
    pub output_text: String,
    pub duration_ms: i64,
    pub executed_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertRecord {
    pub id: String,
    pub severity: String,
    pub category: String,
    pub catalog_id: Option<String>,
    pub asset_fqn: Option<String>,
    pub title: String,
    pub message: String,
    pub details_json: serde_json::Value,
    pub status: String,
    pub created_at: String,
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookRecord {
    pub id: String,
    pub name: String,
    pub url: String,
    pub secret: Option<String>,
    pub events_json: serde_json::Value,
    pub enabled: bool,
    pub last_status: Option<i64>,
    pub last_error: Option<String>,
    pub last_delivered_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookDeliveryRecord {
    pub id: String,
    pub webhook_id: String,
    pub alert_id: String,
    pub attempt: i64,
    pub http_status: Option<i64>,
    pub response_body: Option<String>,
    pub error: Option<String>,
    pub delivered_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrationRecord {
    pub id: String,
    pub name: String,
    pub connector_type: String,
    pub config_json: serde_json::Value,
    pub credentials_json: serde_json::Value,
    pub target_catalog_id: String,
    pub target_table: String,
    pub write_mode: String,
    pub schedule: Option<String>,
    pub trigger_downstream: bool,
    pub enabled: bool,
    pub last_run_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrationRunRecord {
    pub id: String,
    pub integration_id: String,
    pub status: String,
    pub rows_ingested: i64,
    #[serde(default, with = "crate::db::snapshot_id_str")]
    pub snapshot_id: Option<i64>,
    pub downstream_triggered_json: serde_json::Value,
    pub error: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    /// Outcome of the downstream rebuilds, separate from the ingest's `status`:
    /// `SUCCEEDED`, `FAILED` (at least one dependent failed), `SKIPPED` or `None` (not run).
    #[serde(default)]
    pub downstream_status: Option<String>,
    /// One line per dependent that failed or was skipped.
    #[serde(default)]
    pub downstream_errors_json: serde_json::Value,
}

/// `scheduled_runs` keeps this many days of history...
/// `kv_state` marker: the one-time reset of `auto_backport` on channels from 0.1.x has run.
pub const AUTO_BACKPORT_RESET_KEY: &str = "migration:auto_backport_reset_0_1_2";

pub const SCHEDULED_RUNS_KEEP_DAYS: i64 = 30;
/// ...and at most this many rows.
pub const SCHEDULED_RUNS_KEEP_ROWS: i64 = 10_000;

/// One scheduled (cron or input-triggered) build attempt.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledRunRecord {
    pub id: String,
    pub catalog_id: String,
    pub targets: Vec<String>,
    pub reason: String,
    /// `SUCCEEDED`, `UNCHANGED`, `FAILED`, `ROLLED_BACK` or `SKIPPED_MAIN_MOVED`.
    pub status: String,
    pub error: Option<String>,
    pub snapshots: BTreeMap<String, String>,
    pub started_at: String,
    pub finished_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetHealthRecord {
    pub id: String,
    pub catalog_id: String,
    pub asset_fqn: String,
    pub asset_kind: String,
    pub score: i64,
    pub freshness_score: i64,
    pub quality_score: i64,
    pub contract_score: i64,
    pub maintenance_score: i64,
    pub stale_branches_count: i64,
    pub unsigned_writes_count: i64,
    pub issues_json: serde_json::Value,
    pub checked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationRecord {
    pub id: String,
    pub name: String,
    pub catalog_id: String,
    pub v1_table: String,
    pub v2_table: String,
    pub compat_view: Option<String>,
    pub mode: String,
    pub status: String,
    pub sunset_at: Option<String>,
    pub v1_reads_estimate: i64,
    pub notes: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginRecord {
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: String,
    pub manifest_path: String,
    pub capabilities_json: serde_json::Value,
    pub config_json: serde_json::Value,
    pub enabled: bool,
    pub installed_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiTokenRecord {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing)]
    pub token_hash: String,
    pub subject: String,
    pub role: String,
    pub created_by: String,
    pub created_at: String,
    pub expires_at: Option<String>,
    pub revoked_at: Option<String>,
    /// Held by an AI agent: barred from merging, reverting and administration (see the route guard).
    #[serde(default)]
    pub agent: bool,
    /// When set, the token may only call write routes whose action name is listed.
    #[serde(default)]
    pub scopes: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleBindingRecord {
    pub id: String,
    pub subject: String,
    pub role: String,
    pub provider: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchedulerLeaseRecord {
    pub lease_name: String,
    pub holder_id: String,
    pub acquired_at: String,
    pub expires_at: String,
    pub fencing_token: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseChannelRecord {
    pub id: String,
    pub catalog_id: String,
    pub logical_asset: String,
    pub channel_name: String,
    pub channel_tier: String,
    pub backing_mode: String,
    pub target_fqn: String,
    pub iceberg_ref: Option<String>,
    pub schema_version: String,
    pub pinned_bundle_sha256: Option<String>,
    pub migration_id: Option<String>,
    pub auto_backport: bool,
    pub sunset_at: Option<String>,
    pub sunset_policy: String,
    #[serde(default, with = "crate::db::snapshot_id_str")]
    pub last_published_snapshot_id: Option<i64>,
    pub last_published_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseChannelConsumerRecord {
    pub id: String,
    pub channel_id: String,
    pub consumer_name: String,
    pub consumer_kind: String,
    pub owner: String,
    pub contact_channel: Option<String>,
    pub migration_status: String,
    pub read_count_total: i64,
    pub read_count_24h: i64,
    pub first_seen_at: String,
    pub last_seen_at: String,
    pub migrated_at: Option<String>,
    pub metadata_json: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelReadEventRecord {
    pub id: String,
    pub channel_id: String,
    pub consumer_id: String,
    pub query_engine: String,
    #[serde(default, with = "crate::db::snapshot_id_str")]
    pub snapshot_id: Option<i64>,
    pub rows_scanned: i64,
    pub observed_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelBackportRecord {
    pub id: String,
    pub source_channel_id: String,
    pub target_channel_id: String,
    pub trigger_kind: String,
    #[serde(default, with = "crate::db::snapshot_id_str")]
    pub source_snapshot_id: Option<i64>,
    #[serde(default, with = "crate::db::snapshot_id_str")]
    pub target_snapshot_id: Option<i64>,
    pub status: String,
    pub error: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
}

pub struct StateDb {
    pub(crate) conn: Mutex<Connection>,
}

fn next_pr_number_locked(conn: &Connection) -> Result<i64> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS pr_number_reservations (
             number INTEGER PRIMARY KEY,
             reserved_at TEXT NOT NULL
         );",
    )
    .map_err(map_sql)?;
    let max_num: Option<i64> = conn
        .query_row(
            "SELECT MAX(n) FROM (
                 SELECT MAX(number) AS n FROM pull_requests
                 UNION ALL SELECT MAX(number) FROM pr_number_reservations
             )",
            [],
            |r| r.get(0),
        )
        .map_err(map_sql)?;
    Ok(max_num.unwrap_or(0) + 1)
}

pub(crate) fn map_sql(e: rusqlite::Error) -> IceAgeError {
    IceAgeError::Sqlite(e.to_string())
}

fn pull_request_from_row(r: &rusqlite::Row) -> rusqlite::Result<PullRequestRecord> {
    Ok(PullRequestRecord {
        id: r.get(0)?,
        number: r.get(1)?,
        title: r.get(2)?,
        description: r.get(3)?,
        catalog_id: r.get(4)?,
        author: r.get(5)?,
        status: r.get(6)?,
        branch_name: r.get(7)?,
        targets_json: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
        base_snapshots_json: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
        head_snapshots_json: serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or_default(),
        bundle_sha256: r.get(11)?,
        git_repo_id: r.get(12)?,
        git_ref: r.get(13)?,
        git_commit_sha: r.get(14)?,
        diff_summary_json: serde_json::from_str(&r.get::<_, String>(15)?).unwrap_or_default(),
        blast_radius_json: serde_json::from_str(&r.get::<_, String>(16)?).unwrap_or_default(),
        approvals_json: serde_json::from_str(&r.get::<_, String>(17)?).unwrap_or_default(),
        expires_at: r.get(18)?,
        created_at: r.get(19)?,
        updated_at: r.get(20)?,
        merged_at: r.get(21)?,
    })
}

impl StateDb {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path).map_err(map_sql)?;
        Self::init_conn(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().map_err(map_sql)?;
        Self::init_conn(conn)
    }

    fn init_conn(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA busy_timeout=5000;
             PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA foreign_keys=ON;",
        )
        .map_err(map_sql)?;
        let db = Self {
            conn: Mutex::new(conn),
        };
        db.migrate()?;
        db.seed_defaults()?;
        Ok(db)
    }

    fn migrate(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS storage_routes (
                id TEXT PRIMARY KEY,
                name TEXT UNIQUE NOT NULL,
                scheme TEXT NOT NULL,
                prefix TEXT NOT NULL,
                provider TEXT NOT NULL,
                config_json TEXT NOT NULL,
                credentials_json TEXT NOT NULL,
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
                auth_config_json TEXT NOT NULL DEFAULT '{}',
                is_default INTEGER NOT NULL DEFAULT 0,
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
                reason TEXT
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
                number INTEGER UNIQUE NOT NULL,
                title TEXT NOT NULL,
                description TEXT NOT NULL,
                catalog_id TEXT NOT NULL,
                author TEXT NOT NULL,
                status TEXT NOT NULL,
                branch_name TEXT NOT NULL,
                targets_json TEXT NOT NULL,
                base_snapshots_json TEXT NOT NULL,
                head_snapshots_json TEXT NOT NULL,
                bundle_sha256 TEXT NOT NULL,
                git_repo_id TEXT,
                git_ref TEXT,
                git_commit_sha TEXT,
                diff_summary_json TEXT NOT NULL,
                blast_radius_json TEXT NOT NULL,
                approvals_json TEXT NOT NULL,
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
                triggers_json TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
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
                summary_json TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS workflow_steps (
                id TEXT PRIMARY KEY,
                run_id TEXT NOT NULL,
                step_index INTEGER NOT NULL,
                name TEXT NOT NULL,
                action_type TEXT NOT NULL,
                status TEXT NOT NULL,
                exit_code INTEGER,
                duration_ms INTEGER,
                log_text TEXT NOT NULL,
                output_json TEXT NOT NULL,
                started_at TEXT NOT NULL,
                finished_at TEXT
            );

            CREATE TABLE IF NOT EXISTS guardrails (
                id TEXT PRIMARY KEY,
                scope TEXT UNIQUE NOT NULL,
                require_signed_bundle INTEGER NOT NULL DEFAULT 1,
                require_active_signer INTEGER NOT NULL DEFAULT 0,
                require_gates_pass INTEGER NOT NULL DEFAULT 1,
                schema_change_policy TEXT NOT NULL DEFAULT 'require_approval',
                max_row_delta_percent REAL,
                require_git_clean INTEGER NOT NULL DEFAULT 0,
                max_branch_age_hours INTEGER NOT NULL DEFAULT 24,
                require_approvals INTEGER NOT NULL DEFAULT 0,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS hooks (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                point TEXT NOT NULL,
                scope TEXT NOT NULL,
                kind TEXT NOT NULL,
                command_or_ref TEXT NOT NULL,
                critical INTEGER NOT NULL DEFAULT 1,
                enabled INTEGER NOT NULL DEFAULT 1,
                timeout_sec INTEGER NOT NULL DEFAULT 60,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS hook_executions (
                id TEXT PRIMARY KEY,
                hook_id TEXT NOT NULL,
                point TEXT NOT NULL,
                context_id TEXT NOT NULL,
                status TEXT NOT NULL,
                auto_rolled_back INTEGER NOT NULL DEFAULT 0,
                output_text TEXT NOT NULL,
                duration_ms INTEGER NOT NULL DEFAULT 0,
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
                details_json TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'OPEN',
                created_at TEXT NOT NULL,
                resolved_at TEXT
            );

            CREATE TABLE IF NOT EXISTS webhooks (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                url TEXT NOT NULL,
                secret TEXT,
                events_json TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                last_status INTEGER,
                last_error TEXT,
                last_delivered_at TEXT,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS webhook_deliveries (
                id TEXT PRIMARY KEY,
                webhook_id TEXT NOT NULL,
                alert_id TEXT NOT NULL,
                attempt INTEGER NOT NULL,
                http_status INTEGER,
                response_body TEXT,
                error TEXT,
                delivered_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS integrations (
                id TEXT PRIMARY KEY,
                name TEXT UNIQUE NOT NULL,
                connector_type TEXT NOT NULL,
                config_json TEXT NOT NULL,
                credentials_json TEXT NOT NULL,
                target_catalog_id TEXT NOT NULL,
                target_table TEXT NOT NULL,
                write_mode TEXT NOT NULL DEFAULT 'append',
                schedule TEXT,
                trigger_downstream INTEGER NOT NULL DEFAULT 1,
                enabled INTEGER NOT NULL DEFAULT 1,
                last_run_at TEXT,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS integration_runs (
                id TEXT PRIMARY KEY,
                integration_id TEXT NOT NULL,
                status TEXT NOT NULL,
                rows_ingested INTEGER NOT NULL DEFAULT 0,
                snapshot_id INTEGER,
                downstream_triggered_json TEXT NOT NULL DEFAULT '[]',
                error TEXT,
                started_at TEXT NOT NULL,
                finished_at TEXT
            );

            CREATE TABLE IF NOT EXISTS scheduled_runs (
                id TEXT PRIMARY KEY,
                catalog_id TEXT NOT NULL,
                targets_json TEXT NOT NULL,
                reason TEXT NOT NULL,
                status TEXT NOT NULL,
                error TEXT,
                snapshots_json TEXT NOT NULL DEFAULT '{}',
                started_at TEXT NOT NULL,
                finished_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS asset_health_snapshots (
                id TEXT PRIMARY KEY,
                catalog_id TEXT NOT NULL,
                asset_fqn TEXT NOT NULL,
                asset_kind TEXT NOT NULL,
                score INTEGER NOT NULL,
                freshness_score INTEGER NOT NULL,
                quality_score INTEGER NOT NULL,
                contract_score INTEGER NOT NULL,
                maintenance_score INTEGER NOT NULL,
                stale_branches_count INTEGER NOT NULL DEFAULT 0,
                unsigned_writes_count INTEGER NOT NULL DEFAULT 0,
                issues_json TEXT NOT NULL DEFAULT '[]',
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
                v1_reads_estimate INTEGER NOT NULL DEFAULT 0,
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
                capabilities_json TEXT NOT NULL,
                config_json TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                installed_at TEXT NOT NULL
            );
            ",
        )
        .map_err(map_sql)?;

        let applied: Option<i64> = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE version = 1",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql)?;
        if applied.is_none() {
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (1, ?1)",
                params![Utc::now().to_rfc3339()],
            )
            .map_err(map_sql)?;
        }

        // ---- v2 Migration: Enterprise Auth/RBAC, Tamper-Evident Audit, Leases, KMS, Release Channels ----
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS api_tokens (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                token_hash TEXT UNIQUE NOT NULL,
                subject TEXT NOT NULL,
                role TEXT NOT NULL,
                created_by TEXT NOT NULL,
                created_at TEXT NOT NULL,
                expires_at TEXT,
                revoked_at TEXT
            );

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
                status_code INTEGER NOT NULL,
                details_json TEXT NOT NULL DEFAULT '{}',
                prev_hash TEXT NOT NULL,
                event_hash TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS scheduler_leases (
                lease_name TEXT PRIMARY KEY,
                holder_id TEXT NOT NULL,
                acquired_at TEXT NOT NULL,
                expires_at TEXT NOT NULL,
                fencing_token INTEGER NOT NULL DEFAULT 1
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
                auto_backport INTEGER NOT NULL DEFAULT 0,
                sunset_at TEXT,
                sunset_policy TEXT NOT NULL DEFAULT 'WARN_ONLY',
                last_published_snapshot_id INTEGER,
                last_published_at TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                UNIQUE(catalog_id, logical_asset, channel_name)
            );

            CREATE TABLE IF NOT EXISTS release_channel_consumers (
                id TEXT PRIMARY KEY,
                channel_id TEXT NOT NULL,
                consumer_name TEXT NOT NULL,
                consumer_kind TEXT NOT NULL DEFAULT 'bi_dashboard',
                owner TEXT NOT NULL DEFAULT 'analytics',
                contact_channel TEXT,
                migration_status TEXT NOT NULL DEFAULT 'ON_LTS',
                read_count_total INTEGER NOT NULL DEFAULT 0,
                read_count_24h INTEGER NOT NULL DEFAULT 0,
                first_seen_at TEXT NOT NULL,
                last_seen_at TEXT NOT NULL,
                migrated_at TEXT,
                metadata_json TEXT NOT NULL DEFAULT '{}',
                UNIQUE(channel_id, consumer_name)
            );

            CREATE TABLE IF NOT EXISTS channel_consumer_read_buckets (
                consumer_id TEXT NOT NULL,
                hour INTEGER NOT NULL,
                reads INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (consumer_id, hour)
            );

            CREATE TABLE IF NOT EXISTS channel_read_events (
                id TEXT PRIMARY KEY,
                channel_id TEXT NOT NULL,
                consumer_id TEXT NOT NULL,
                query_engine TEXT NOT NULL DEFAULT 'sail',
                snapshot_id INTEGER,
                rows_scanned INTEGER NOT NULL DEFAULT 0,
                observed_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS kv_state (
                key TEXT PRIMARY KEY,
                value_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS channel_backports (
                id TEXT PRIMARY KEY,
                source_channel_id TEXT NOT NULL,
                target_channel_id TEXT NOT NULL,
                trigger_kind TEXT NOT NULL,
                source_snapshot_id INTEGER,
                target_snapshot_id INTEGER,
                status TEXT NOT NULL,
                error TEXT,
                started_at TEXT NOT NULL,
                finished_at TEXT
            );
            ",
        )
        .map_err(map_sql)?;

        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_scheduled_runs_catalog_finished
                 ON scheduled_runs (catalog_id, finished_at DESC);
             CREATE INDEX IF NOT EXISTS idx_scheduled_runs_finished
                 ON scheduled_runs (finished_at);",
        )
        .map_err(map_sql)?;
        ensure_column(&conn, "integration_runs", "downstream_status", "TEXT")?;
        ensure_column(
            &conn,
            "integration_runs",
            "downstream_errors_json",
            "TEXT NOT NULL DEFAULT '[]'",
        )?;
        ensure_column(
            &conn,
            "guardrails",
            "require_independent_approver",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        ensure_column(
            &conn,
            "trusted_keys",
            "provider",
            "TEXT NOT NULL DEFAULT 'local_ed25519'",
        )?;
        ensure_column(
            &conn,
            "trusted_keys",
            "algorithm",
            "TEXT NOT NULL DEFAULT 'ed25519'",
        )?;
        ensure_column(&conn, "trusted_keys", "external_key_ref", "TEXT")?;
        ensure_column(&conn, "api_tokens", "agent", "INTEGER NOT NULL DEFAULT 0")?;
        ensure_column(&conn, "api_tokens", "scopes_json", "TEXT")?;
        ensure_column(
            &conn,
            "guardrails",
            "require_human_approvals",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        ensure_column(
            &conn,
            "trusted_keys",
            "provider_config_json",
            "TEXT NOT NULL DEFAULT '{}'",
        )?;

        let applied_v2: Option<i64> = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE version = 2",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql)?;
        if applied_v2.is_none() {
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (2, ?1)",
                params![Utc::now().to_rfc3339()],
            )
            .map_err(map_sql)?;
        }

        // Once per database: 0.1.x stored `auto_backport = 1` on every channel created through the
        // CLI or the API (both defaulted to true) although nothing read it. Such a value is not a
        // choice, so it is cleared; otherwise setting ICEAGE_AUTO_BACKPORT=1 later would start
        // backporting every old channel. Channels set to true after this runs are kept. The marker
        // is a kv_state key rather than a schema_migrations version so it cannot collide with a
        // version number another branch adds.
        crate::watch_store::migrate(&conn)?;
        crate::agent_store::migrate(&conn)?;
        // One IMMEDIATE transaction for the check, the UPDATE and the marker: two processes
        // opening the same 0.1.x database at once serialize here (the second waits on the busy
        // timeout, then sees the marker), so neither fails start-up on the marker's key nor
        // clears a flag the other process's user has set since.
        let tx =
            rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)
                .map_err(map_sql)?;
        let reset_done: Option<String> = tx
            .query_row(
                "SELECT value_json FROM kv_state WHERE key = ?1",
                params![AUTO_BACKPORT_RESET_KEY],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql)?;
        if reset_done.is_none() {
            let cleared = tx
                .execute(
                    "UPDATE release_channels SET auto_backport = 0 WHERE auto_backport != 0",
                    [],
                )
                .map_err(map_sql)?;
            tx.execute(
                "INSERT OR IGNORE INTO kv_state (key, value_json, updated_at) VALUES (?1, ?2, ?3)",
                params![
                    AUTO_BACKPORT_RESET_KEY,
                    serde_json::json!({ "cleared": cleared }).to_string(),
                    Utc::now().to_rfc3339()
                ],
            )
            .map_err(map_sql)?;
            tx.commit().map_err(map_sql)?;
            if cleared > 0 {
                tracing::warn!(
                    cleared,
                    "auto_backport was cleared on channels created before 0.1.2 (it was never \
                     used there); set it again per channel if wanted. It runs only with \
                     ICEAGE_AUTO_BACKPORT=1"
                );
            }
        }
        Ok(())
    }

    fn seed_defaults(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let now = Utc::now().to_rfc3339();

        let s3_endpoint = std::env::var("ICEAGE_S3_ENDPOINT")
            .or_else(|_| std::env::var("EXT_S3_ENDPOINT"))
            .unwrap_or_else(|_| "http://127.0.0.1:19000".to_string());
        let access_key = std::env::var("AWS_ACCESS_KEY_ID").unwrap_or_else(|_| "admin".to_string());
        let secret_key =
            std::env::var("AWS_SECRET_ACCESS_KEY").unwrap_or_else(|_| "password".to_string());
        let region = std::env::var("AWS_REGION").unwrap_or_else(|_| "us-east-1".to_string());

        let cat_a_uri = std::env::var("ICEAGE_CATALOG_A_URI")
            .or_else(|_| std::env::var("EXT_CATALOG_URI"))
            .unwrap_or_else(|_| "http://127.0.0.1:18181".to_string());
        let cat_b_uri = std::env::var("ICEAGE_CATALOG_B_URI")
            .or_else(|_| std::env::var("EXT_CATALOG_B_URI"))
            .unwrap_or_else(|_| "http://127.0.0.1:18182".to_string());
        let sail_remote = std::env::var("ICEAGE_SAIL_REMOTE")
            .or_else(|_| std::env::var("EXT_SAIL_REMOTE"))
            .unwrap_or_else(|_| "sc://127.0.0.1:15051".to_string());

        let route_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM storage_routes", [], |r| r.get(0))
            .map_err(map_sql)?;
        if route_count == 0 {
            let creds = serde_json::json!({
                "access_key_id": access_key,
                "secret_access_key": secret_key,
            })
            .to_string();
            for (id, name, prefix, bucket) in [
                (
                    "route-warehouse",
                    "minio-warehouse",
                    "s3://warehouse/",
                    "warehouse",
                ),
                (
                    "route-othersite",
                    "minio-othersite",
                    "s3://othersite/",
                    "othersite",
                ),
                ("route-jobs", "minio-jobs", "s3://jobs/", "jobs"),
            ] {
                let cfg = serde_json::json!({
                    "endpoint": s3_endpoint,
                    "region": region,
                    "bucket_name": bucket,
                    "allow_http": true,
                    "path_style": true,
                })
                .to_string();
                conn.execute(
                    "INSERT INTO storage_routes (id, name, scheme, prefix, provider, config_json, credentials_json, created_at)
                     VALUES (?1, ?2, 's3', ?3, 'minio', ?4, ?5, ?6)",
                    params![id, name, prefix, cfg, creds, now],
                )
                .map_err(map_sql)?;
            }
        }

        let cat_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM catalogs", [], |r| r.get(0))
            .map_err(map_sql)?;
        if cat_count == 0 {
            conn.execute(
                "INSERT INTO catalogs (id, name, uri, warehouse, storage_route_id, sail_remote, auth_type, auth_config_json, is_default, created_at)
                 VALUES ('site-a', 'site-a (MinIO warehouse + LakeSail)', ?1, 's3://warehouse/', 'route-warehouse', ?2, 'none', '{}', 1, ?3)",
                params![cat_a_uri, sail_remote, now],
            )
            .map_err(map_sql)?;
            conn.execute(
                "INSERT INTO catalogs (id, name, uri, warehouse, storage_route_id, sail_remote, auth_type, auth_config_json, is_default, created_at)
                 VALUES ('site-b', 'site-b (MinIO othersite)', ?1, 's3://othersite/', 'route-othersite', NULL, 'none', '{}', 0, ?2)",
                params![cat_b_uri, now],
            )
            .map_err(map_sql)?;
        }

        let guardrail_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM guardrails WHERE scope = 'global'",
                [],
                |r| r.get(0),
            )
            .map_err(map_sql)?;
        if guardrail_count == 0 {
            let default_indep = if AuthMode::from_env() == AuthMode::Enforced {
                1
            } else {
                0
            };
            conn.execute(
                "INSERT INTO guardrails (id, scope, require_signed_bundle, require_active_signer, require_gates_pass, schema_change_policy, max_row_delta_percent, require_git_clean, max_branch_age_hours, require_approvals, require_independent_approver, require_human_approvals, updated_at)
                 VALUES ('guardrail-global', 'global', 1, 0, 1, 'require_approval', NULL, 0, 24, 0, ?1, 0, ?2)",
                params![default_indep, now],
            )
            .map_err(map_sql)?;
        }

        let wf_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM workflows WHERE name = 'iceage-data-ci'",
                [],
                |r| r.get(0),
            )
            .map_err(map_sql)?;
        if wf_count == 0 {
            let default_yaml = r#"name: iceage-data-ci
on:
  pull_request: {}
  push:
    branches: [main]
  integration: {}
  manual: {}
jobs:
  validate_and_diff:
    steps:
      - name: Verify Bundle Signature & Keyring
        uses: iceage/verify-signature@v1
      - name: Build on Ephemeral Iceberg Branch
        uses: iceage/build-branch@v1
      - name: Run Manifest Quality Gates
        uses: iceage/quality-gates@v1
      - name: Compute Schema & Row Diff (EXCEPT ALL)
        uses: iceage/diff-branch@v1
      - name: Evaluate Guardrails & Blast Radius
        uses: iceage/evaluate-guardrails@v1
"#;
            conn.execute(
                "INSERT INTO workflows (id, name, source_path, definition_yaml, triggers_json, enabled, created_at, updated_at)
                 VALUES ('wf-data-ci', 'iceage-data-ci', '.iceage/workflows/iceage-data-ci.yaml', ?1, ?2, 1, ?3, ?3)",
                params![
                    default_yaml,
                    r#"{"pull_request":true,"push":true,"integration":true,"manual":true}"#,
                    now
                ],
            )
            .map_err(map_sql)?;
        }

        Ok(())
    }

    // ---- Storage Routes ----
    pub fn list_storage_routes(&self) -> Result<Vec<StorageRouteConfig>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, name, scheme, prefix, provider, config_json, credentials_json, created_at
                 FROM storage_routes ORDER BY length(prefix) DESC, name ASC",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map([], |r| {
                let provider_s: String = r.get(4)?;
                let cfg_s: String = r.get(5)?;
                let creds_s: String = r.get(6)?;
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    provider_s,
                    cfg_s,
                    creds_s,
                    r.get::<_, String>(7)?,
                ))
            })
            .map_err(map_sql)?;
        let mut out = Vec::new();
        for row in rows {
            let (id, name, scheme, prefix, provider_s, cfg_s, creds_s, created_at) =
                row.map_err(map_sql)?;
            out.push(StorageRouteConfig {
                id,
                name,
                scheme,
                prefix,
                provider: StorageProvider::parse(&provider_s)?,
                config_json: serde_json::from_str(&cfg_s).unwrap_or_else(|_| serde_json::json!({})),
                credentials_json: serde_json::from_str(&creds_s)
                    .unwrap_or_else(|_| serde_json::json!({})),
                created_at,
            });
        }
        Ok(out)
    }

    pub fn upsert_storage_route(&self, route: &StorageRouteConfig) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO storage_routes (id, name, scheme, prefix, provider, config_json, credentials_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                name=excluded.name, scheme=excluded.scheme, prefix=excluded.prefix,
                provider=excluded.provider, config_json=excluded.config_json,
                credentials_json=excluded.credentials_json",
            params![
                route.id,
                route.name,
                route.scheme,
                route.prefix,
                route.provider.as_str(),
                route.config_json.to_string(),
                route.credentials_json.to_string(),
                route.created_at,
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn delete_storage_route(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute("DELETE FROM storage_routes WHERE id = ?1", params![id])
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    // ---- Catalogs ----
    pub fn list_catalogs(&self) -> Result<Vec<CatalogRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, name, uri, warehouse, storage_route_id, sail_remote, auth_type, auth_config_json, is_default, created_at
                 FROM catalogs ORDER BY is_default DESC, id ASC",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map([], |r| {
                let auth_s: String = r.get(7)?;
                Ok(CatalogRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    uri: r.get(2)?,
                    warehouse: r.get(3)?,
                    storage_route_id: r.get(4)?,
                    sail_remote: r.get(5)?,
                    auth_type: r.get(6)?,
                    auth_config_json: serde_json::from_str(&auth_s)
                        .unwrap_or_else(|_| serde_json::json!({})),
                    is_default: r.get::<_, i64>(8)? != 0,
                    created_at: r.get(9)?,
                })
            })
            .map_err(map_sql)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(map_sql)?);
        }
        Ok(out)
    }

    pub fn get_catalog(&self, id: &str) -> Result<Option<CatalogRecord>> {
        Ok(self.list_catalogs()?.into_iter().find(|c| c.id == id))
    }

    pub fn upsert_catalog(&self, cat: &CatalogRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        if cat.is_default {
            conn.execute("UPDATE catalogs SET is_default = 0", [])
                .map_err(map_sql)?;
        }
        conn.execute(
            "INSERT INTO catalogs (id, name, uri, warehouse, storage_route_id, sail_remote, auth_type, auth_config_json, is_default, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET
                name=excluded.name, uri=excluded.uri, warehouse=excluded.warehouse,
                storage_route_id=excluded.storage_route_id, sail_remote=excluded.sail_remote,
                auth_type=excluded.auth_type, auth_config_json=excluded.auth_config_json,
                is_default=excluded.is_default",
            params![
                cat.id,
                cat.name,
                cat.uri,
                cat.warehouse,
                cat.storage_route_id,
                cat.sail_remote,
                cat.auth_type,
                cat.auth_config_json.to_string(),
                if cat.is_default { 1 } else { 0 },
                cat.created_at,
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn delete_catalog(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute("DELETE FROM catalogs WHERE id = ?1", params![id])
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    // ---- Trusted Keys ----
    pub fn list_trusted_keys(&self) -> Result<Vec<TrustedKey>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT key_id, public_key_hex, label, owner, status, created_at, rotated_at, revoked_at, reason,
                        provider, algorithm, external_key_ref, provider_config_json
                 FROM trusted_keys ORDER BY created_at ASC",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, String>(10)?,
                    r.get::<_, Option<String>>(11)?,
                    r.get::<_, String>(12)?,
                ))
            })
            .map_err(map_sql)?;
        let mut out = Vec::new();
        for row in rows {
            let (
                key_id,
                public_key_hex,
                label,
                owner,
                status_s,
                created_at,
                rotated_at,
                revoked_at,
                reason,
                provider,
                algorithm,
                external_key_ref,
                provider_config_s,
            ) = row.map_err(map_sql)?;
            out.push(TrustedKey {
                key_id,
                public_key_hex,
                label,
                owner,
                status: KeyStatus::parse(&status_s)?,
                created_at,
                rotated_at,
                revoked_at,
                reason,
                provider,
                algorithm,
                external_key_ref,
                provider_config: serde_json::from_str(&provider_config_s)
                    .unwrap_or_else(|_| serde_json::json!({})),
            });
        }
        Ok(out)
    }

    pub fn upsert_trusted_key(&self, key: &TrustedKey) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO trusted_keys (
                key_id, public_key_hex, label, owner, status, created_at, rotated_at, revoked_at, reason,
                provider, algorithm, external_key_ref, provider_config_json
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(public_key_hex) DO UPDATE SET
                key_id=excluded.key_id, label=excluded.label, owner=excluded.owner,
                status=excluded.status, rotated_at=excluded.rotated_at,
                revoked_at=excluded.revoked_at, reason=excluded.reason,
                provider=excluded.provider, algorithm=excluded.algorithm,
                external_key_ref=excluded.external_key_ref,
                provider_config_json=excluded.provider_config_json",
            params![
                key.key_id,
                key.public_key_hex.to_lowercase(),
                key.label,
                key.owner,
                key.status.as_str(),
                key.created_at,
                key.rotated_at,
                key.revoked_at,
                key.reason,
                key.provider,
                key.algorithm,
                key.external_key_ref,
                key.provider_config.to_string(),
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    // ---- Git Repos ----
    pub fn list_git_repos(&self) -> Result<Vec<GitRepoRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, name, source_type, location, local_checkout_path, default_branch, transforms_root, last_synced_at, created_at FROM git_repos ORDER BY created_at DESC")
            .map_err(map_sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(GitRepoRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    source_type: r.get(2)?,
                    location: r.get(3)?,
                    local_checkout_path: r.get(4)?,
                    default_branch: r.get(5)?,
                    transforms_root: r.get(6)?,
                    last_synced_at: r.get(7)?,
                    created_at: r.get(8)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    pub fn upsert_git_repo(&self, repo: &GitRepoRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO git_repos (id, name, source_type, location, local_checkout_path, default_branch, transforms_root, last_synced_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
                name=excluded.name, source_type=excluded.source_type, location=excluded.location,
                local_checkout_path=excluded.local_checkout_path, default_branch=excluded.default_branch,
                transforms_root=excluded.transforms_root, last_synced_at=excluded.last_synced_at",
            params![
                repo.id, repo.name, repo.source_type, repo.location,
                repo.local_checkout_path, repo.default_branch, repo.transforms_root,
                repo.last_synced_at, repo.created_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn delete_git_repo(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute("DELETE FROM git_repos WHERE id = ?1", params![id])
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    // ---- Pull Requests ----
    /// The number after every PR and every reserved PR number.
    pub fn next_pr_number(&self) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        next_pr_number_locked(&conn)
    }

    /// Reserve a PR number (at least `at_least`) that no PR and no earlier reservation uses, so
    /// concurrent `open_pr` calls, in this process or another one on the same database, never
    /// build on the same `pr_<n>` branch. Reservations are kept; a PR that fails to open leaves
    /// a gap in the numbering.
    pub fn reserve_pr_number(&self, at_least: i64) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        loop {
            let n = next_pr_number_locked(&conn)?.max(at_least);
            match conn.execute(
                "INSERT INTO pr_number_reservations (number, reserved_at) VALUES (?1, ?2)",
                params![n, Utc::now().to_rfc3339()],
            ) {
                Ok(_) => return Ok(n),
                Err(rusqlite::Error::SqliteFailure(e, _))
                    if e.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    continue
                }
                Err(e) => return Err(map_sql(e)),
            }
        }
    }

    pub fn upsert_pull_request(&self, pr: &PullRequestRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO pull_requests (
                id, number, title, description, catalog_id, author, status, branch_name,
                targets_json, base_snapshots_json, head_snapshots_json, bundle_sha256,
                git_repo_id, git_ref, git_commit_sha, diff_summary_json, blast_radius_json,
                approvals_json, expires_at, created_at, updated_at, merged_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22)
             ON CONFLICT(id) DO UPDATE SET
                title=excluded.title, description=excluded.description, status=excluded.status,
                branch_name=excluded.branch_name, targets_json=excluded.targets_json,
                base_snapshots_json=excluded.base_snapshots_json,
                head_snapshots_json=excluded.head_snapshots_json, bundle_sha256=excluded.bundle_sha256,
                diff_summary_json=excluded.diff_summary_json,
                blast_radius_json=excluded.blast_radius_json, approvals_json=excluded.approvals_json,
                expires_at=excluded.expires_at, updated_at=excluded.updated_at,
                merged_at=excluded.merged_at",
            params![
                pr.id, pr.number, pr.title, pr.description, pr.catalog_id, pr.author, pr.status,
                pr.branch_name, pr.targets_json.to_string(), pr.base_snapshots_json.to_string(),
                pr.head_snapshots_json.to_string(), pr.bundle_sha256, pr.git_repo_id, pr.git_ref,
                pr.git_commit_sha, pr.diff_summary_json.to_string(), pr.blast_radius_json.to_string(),
                pr.approvals_json.to_string(), pr.expires_at, pr.created_at, pr.updated_at, pr.merged_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    /// Compare-and-set update of a PR row: writes the mutable fields only if the stored row still
    /// has `expected_status` and `expected_updated_at` (what the caller read). Returns whether it
    /// applied; `false` means another writer changed or removed the row first.
    pub fn update_pull_request_if(
        &self,
        pr: &PullRequestRecord,
        expected_status: &str,
        expected_updated_at: &str,
    ) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute(
                "UPDATE pull_requests SET
                    title=?1, description=?2, status=?3, branch_name=?4, targets_json=?5,
                    base_snapshots_json=?6, head_snapshots_json=?7, bundle_sha256=?8,
                    diff_summary_json=?9, blast_radius_json=?10, approvals_json=?11,
                    expires_at=?12, updated_at=?13, merged_at=?14
                 WHERE id=?15 AND status=?16 AND updated_at=?17",
                params![
                    pr.title,
                    pr.description,
                    pr.status,
                    pr.branch_name,
                    pr.targets_json.to_string(),
                    pr.base_snapshots_json.to_string(),
                    pr.head_snapshots_json.to_string(),
                    pr.bundle_sha256,
                    pr.diff_summary_json.to_string(),
                    pr.blast_radius_json.to_string(),
                    pr.approvals_json.to_string(),
                    pr.expires_at,
                    pr.updated_at,
                    pr.merged_at,
                    pr.id,
                    expected_status,
                    expected_updated_at
                ],
            )
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    pub fn list_pull_requests(&self) -> Result<Vec<PullRequestRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, number, title, description, catalog_id, author, status, branch_name,
                        targets_json, base_snapshots_json, head_snapshots_json, bundle_sha256,
                        git_repo_id, git_ref, git_commit_sha, diff_summary_json, blast_radius_json,
                        approvals_json, expires_at, created_at, updated_at, merged_at
                 FROM pull_requests ORDER BY number DESC",
            )
            .map_err(map_sql)?;
        let rows = stmt.query_map([], pull_request_from_row).map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    /// Open PRs of one catalog only (not merged, closed or rejected): the scheduler asks this on
    /// every tick, so it must not read every PR ever opened.
    pub fn list_open_pull_requests_in(&self, catalog_id: &str) -> Result<Vec<PullRequestRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, number, title, description, catalog_id, author, status, branch_name,
                        targets_json, base_snapshots_json, head_snapshots_json, bundle_sha256,
                        git_repo_id, git_ref, git_commit_sha, diff_summary_json, blast_radius_json,
                        approvals_json, expires_at, created_at, updated_at, merged_at
                 FROM pull_requests
                 WHERE catalog_id = ?1 AND status NOT IN ('MERGED', 'CLOSED', 'REJECTED')
                 ORDER BY number DESC",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![catalog_id], pull_request_from_row)
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    pub fn get_pull_request(&self, id_or_num: &str) -> Result<Option<PullRequestRecord>> {
        let all = self.list_pull_requests()?;
        if let Ok(num) = id_or_num.parse::<i64>() {
            if let Some(found) = all.iter().find(|p| p.number == num) {
                return Ok(Some(found.clone()));
            }
        }
        Ok(all.into_iter().find(|p| p.id == id_or_num))
    }

    // ---- Workflows & Runs ----
    pub fn list_workflows(&self) -> Result<Vec<WorkflowRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, name, source_path, definition_yaml, triggers_json, enabled, created_at, updated_at FROM workflows ORDER BY name ASC")
            .map_err(map_sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(WorkflowRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    source_path: r.get(2)?,
                    definition_yaml: r.get(3)?,
                    triggers_json: serde_json::from_str(&r.get::<_, String>(4)?)
                        .unwrap_or_default(),
                    enabled: r.get::<_, i64>(5)? != 0,
                    created_at: r.get(6)?,
                    updated_at: r.get(7)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    pub fn upsert_workflow(&self, wf: &WorkflowRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO workflows (id, name, source_path, definition_yaml, triggers_json, enabled, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(id) DO UPDATE SET
                name=excluded.name, source_path=excluded.source_path, definition_yaml=excluded.definition_yaml,
                triggers_json=excluded.triggers_json, enabled=excluded.enabled, updated_at=excluded.updated_at",
            params![
                wf.id, wf.name, wf.source_path, wf.definition_yaml,
                wf.triggers_json.to_string(), if wf.enabled { 1 } else { 0 },
                wf.created_at, wf.updated_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn upsert_workflow_run(&self, run: &WorkflowRunRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO workflow_runs (id, workflow_id, trigger_type, trigger_ref, pr_id, status, started_at, finished_at, summary_json)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
             ON CONFLICT(id) DO UPDATE SET
                status=excluded.status, finished_at=excluded.finished_at, summary_json=excluded.summary_json",
            params![
                run.id, run.workflow_id, run.trigger_type, run.trigger_ref, run.pr_id,
                run.status, run.started_at, run.finished_at, run.summary_json.to_string()
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn list_workflow_runs(&self, pr_id: Option<&str>) -> Result<Vec<WorkflowRunRecord>> {
        let conn = self.conn.lock().unwrap();
        let sql = if pr_id.is_some() {
            "SELECT id, workflow_id, trigger_type, trigger_ref, pr_id, status, started_at, finished_at, summary_json FROM workflow_runs WHERE pr_id = ?1 ORDER BY started_at DESC"
        } else {
            "SELECT id, workflow_id, trigger_type, trigger_ref, pr_id, status, started_at, finished_at, summary_json FROM workflow_runs ORDER BY started_at DESC LIMIT 100"
        };
        let mut stmt = conn.prepare(sql).map_err(map_sql)?;
        let map_row = |r: &rusqlite::Row| {
            Ok(WorkflowRunRecord {
                id: r.get(0)?,
                workflow_id: r.get(1)?,
                trigger_type: r.get(2)?,
                trigger_ref: r.get(3)?,
                pr_id: r.get(4)?,
                status: r.get(5)?,
                started_at: r.get(6)?,
                finished_at: r.get(7)?,
                summary_json: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
            })
        };
        let rows = if let Some(pid) = pr_id {
            stmt.query_map(params![pid], map_row)
                .map_err(map_sql)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_sql)?
        } else {
            stmt.query_map([], map_row)
                .map_err(map_sql)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_sql)?
        };
        Ok(rows)
    }

    pub fn upsert_workflow_step(&self, step: &WorkflowStepRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO workflow_steps (id, run_id, step_index, name, action_type, status, exit_code, duration_ms, log_text, output_json, started_at, finished_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
             ON CONFLICT(id) DO UPDATE SET
                status=excluded.status, exit_code=excluded.exit_code, duration_ms=excluded.duration_ms,
                log_text=excluded.log_text, output_json=excluded.output_json, finished_at=excluded.finished_at",
            params![
                step.id, step.run_id, step.step_index, step.name, step.action_type,
                step.status, step.exit_code, step.duration_ms, step.log_text,
                step.output_json.to_string(), step.started_at, step.finished_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn list_workflow_steps(&self, run_id: &str) -> Result<Vec<WorkflowStepRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, run_id, step_index, name, action_type, status, exit_code, duration_ms, log_text, output_json, started_at, finished_at FROM workflow_steps WHERE run_id = ?1 ORDER BY step_index ASC")
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![run_id], |r| {
                Ok(WorkflowStepRecord {
                    id: r.get(0)?,
                    run_id: r.get(1)?,
                    step_index: r.get(2)?,
                    name: r.get(3)?,
                    action_type: r.get(4)?,
                    status: r.get(5)?,
                    exit_code: r.get(6)?,
                    duration_ms: r.get(7)?,
                    log_text: r.get(8)?,
                    output_json: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
                    started_at: r.get(10)?,
                    finished_at: r.get(11)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    // ---- Guardrails ----
    pub fn list_guardrails(&self) -> Result<Vec<GuardrailRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, scope, require_signed_bundle, require_active_signer, require_gates_pass, schema_change_policy, max_row_delta_percent, require_git_clean, max_branch_age_hours, require_approvals, require_independent_approver, require_human_approvals, updated_at FROM guardrails ORDER BY scope ASC")
            .map_err(map_sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(GuardrailRecord {
                    id: r.get(0)?,
                    scope: r.get(1)?,
                    require_signed_bundle: r.get::<_, i64>(2)? != 0,
                    require_active_signer: r.get::<_, i64>(3)? != 0,
                    require_gates_pass: r.get::<_, i64>(4)? != 0,
                    schema_change_policy: r.get(5)?,
                    max_row_delta_percent: r.get(6)?,
                    require_git_clean: r.get::<_, i64>(7)? != 0,
                    max_branch_age_hours: r.get(8)?,
                    require_approvals: r.get(9)?,
                    require_independent_approver: r.get::<_, i64>(10)? != 0,
                    require_human_approvals: r.get(11)?,
                    updated_at: r.get(12)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    pub fn upsert_guardrail(&self, g: &GuardrailRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO guardrails (id, scope, require_signed_bundle, require_active_signer, require_gates_pass, schema_change_policy, max_row_delta_percent, require_git_clean, max_branch_age_hours, require_approvals, require_independent_approver, require_human_approvals, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
             ON CONFLICT(scope) DO UPDATE SET
                require_signed_bundle=excluded.require_signed_bundle,
                require_active_signer=excluded.require_active_signer,
                require_gates_pass=excluded.require_gates_pass,
                schema_change_policy=excluded.schema_change_policy,
                max_row_delta_percent=excluded.max_row_delta_percent,
                require_git_clean=excluded.require_git_clean,
                max_branch_age_hours=excluded.max_branch_age_hours,
                require_approvals=excluded.require_approvals,
                require_independent_approver=excluded.require_independent_approver,
                require_human_approvals=excluded.require_human_approvals,
                updated_at=excluded.updated_at",
            params![
                g.id, g.scope,
                if g.require_signed_bundle { 1 } else { 0 },
                if g.require_active_signer { 1 } else { 0 },
                if g.require_gates_pass { 1 } else { 0 },
                g.schema_change_policy,
                g.max_row_delta_percent,
                if g.require_git_clean { 1 } else { 0 },
                g.max_branch_age_hours,
                g.require_approvals,
                if g.require_independent_approver { 1 } else { 0 },
                g.require_human_approvals,
                g.updated_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    // ---- Hooks ----
    pub fn list_hooks(&self, point: Option<&str>) -> Result<Vec<HookRecord>> {
        let conn = self.conn.lock().unwrap();
        let sql = if point.is_some() {
            "SELECT id, name, point, scope, kind, command_or_ref, critical, enabled, timeout_sec, created_at FROM hooks WHERE point = ?1 ORDER BY created_at ASC"
        } else {
            "SELECT id, name, point, scope, kind, command_or_ref, critical, enabled, timeout_sec, created_at FROM hooks ORDER BY point ASC, created_at ASC"
        };
        let mut stmt = conn.prepare(sql).map_err(map_sql)?;
        let map_row = |r: &rusqlite::Row| {
            Ok(HookRecord {
                id: r.get(0)?,
                name: r.get(1)?,
                point: r.get(2)?,
                scope: r.get(3)?,
                kind: r.get(4)?,
                command_or_ref: r.get(5)?,
                critical: r.get::<_, i64>(6)? != 0,
                enabled: r.get::<_, i64>(7)? != 0,
                timeout_sec: r.get(8)?,
                created_at: r.get(9)?,
            })
        };
        let rows = if let Some(pt) = point {
            stmt.query_map(params![pt], map_row)
                .map_err(map_sql)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_sql)?
        } else {
            stmt.query_map([], map_row)
                .map_err(map_sql)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_sql)?
        };
        Ok(rows)
    }

    pub fn upsert_hook(&self, h: &HookRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO hooks (id, name, point, scope, kind, command_or_ref, critical, enabled, timeout_sec, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
             ON CONFLICT(id) DO UPDATE SET
                name=excluded.name, point=excluded.point, scope=excluded.scope, kind=excluded.kind,
                command_or_ref=excluded.command_or_ref, critical=excluded.critical,
                enabled=excluded.enabled, timeout_sec=excluded.timeout_sec",
            params![
                h.id, h.name, h.point, h.scope, h.kind, h.command_or_ref,
                if h.critical { 1 } else { 0 }, if h.enabled { 1 } else { 0 },
                h.timeout_sec, h.created_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn delete_hook(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute("DELETE FROM hooks WHERE id = ?1", params![id])
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    pub fn insert_hook_execution(&self, exec: &HookExecutionRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO hook_executions (id, hook_id, point, context_id, status, auto_rolled_back, output_text, duration_ms, executed_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                exec.id, exec.hook_id, exec.point, exec.context_id, exec.status,
                if exec.auto_rolled_back { 1 } else { 0 }, exec.output_text, exec.duration_ms, exec.executed_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn list_hook_executions(&self) -> Result<Vec<HookExecutionRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, hook_id, point, context_id, status, auto_rolled_back, output_text, duration_ms, executed_at FROM hook_executions ORDER BY executed_at DESC LIMIT 200")
            .map_err(map_sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(HookExecutionRecord {
                    id: r.get(0)?,
                    hook_id: r.get(1)?,
                    point: r.get(2)?,
                    context_id: r.get(3)?,
                    status: r.get(4)?,
                    auto_rolled_back: r.get::<_, i64>(5)? != 0,
                    output_text: r.get(6)?,
                    duration_ms: r.get(7)?,
                    executed_at: r.get(8)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    // ---- Alerts & Webhooks ----
    pub fn insert_alert(&self, alert: &AlertRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO alerts (id, severity, category, catalog_id, asset_fqn, title, message, details_json, status, created_at, resolved_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                alert.id, alert.severity, alert.category, alert.catalog_id, alert.asset_fqn,
                alert.title, alert.message, alert.details_json.to_string(), alert.status,
                alert.created_at, alert.resolved_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    /// Every open or acknowledged alert of `category` about `asset_fqn`, with no limit: the
    /// alerts that hold a table must all be seen, however many others there are.
    pub fn list_unresolved_alerts_for(
        &self,
        category: &str,
        asset_fqn: &str,
    ) -> Result<Vec<AlertRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, severity, category, catalog_id, asset_fqn, title, message, details_json, \
                 status, created_at, resolved_at FROM alerts WHERE category = ?1 AND asset_fqn = ?2 \
                 AND status IN ('OPEN', 'ACKED') ORDER BY created_at ASC",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![category, asset_fqn], |r| {
                Ok(AlertRecord {
                    id: r.get(0)?,
                    severity: r.get(1)?,
                    category: r.get(2)?,
                    catalog_id: r.get(3)?,
                    asset_fqn: r.get(4)?,
                    title: r.get(5)?,
                    message: r.get(6)?,
                    details_json: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
                    status: r.get(8)?,
                    created_at: r.get(9)?,
                    resolved_at: r.get(10)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    /// Every alert in `status`, oldest first, with no limit: for deduplication and resolution,
    /// which must see every match ([`StateDb::list_alerts`] shows the newest 200).
    pub fn list_all_alerts_in(&self, status: &str) -> Result<Vec<AlertRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, severity, category, catalog_id, asset_fqn, title, message, details_json, \
                 status, created_at, resolved_at FROM alerts WHERE status = ?1 ORDER BY created_at ASC",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![status], |r| {
                Ok(AlertRecord {
                    id: r.get(0)?,
                    severity: r.get(1)?,
                    category: r.get(2)?,
                    catalog_id: r.get(3)?,
                    asset_fqn: r.get(4)?,
                    title: r.get(5)?,
                    message: r.get(6)?,
                    details_json: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
                    status: r.get(8)?,
                    created_at: r.get(9)?,
                    resolved_at: r.get(10)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    /// OPEN alerts about one asset of one catalog (`IS` matches a missing catalog or asset too).
    /// Dedup reads this on every emit, so it must not read every open alert.
    pub fn list_open_alerts_about(
        &self,
        catalog_id: Option<&str>,
        asset_fqn: Option<&str>,
    ) -> Result<Vec<AlertRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, severity, category, catalog_id, asset_fqn, title, message, details_json, \
                 status, created_at, resolved_at FROM alerts WHERE status = 'OPEN' AND catalog_id IS ?1 AND asset_fqn IS ?2 \
                 ORDER BY created_at ASC",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![catalog_id, asset_fqn], |r| {
                Ok(AlertRecord {
                    id: r.get(0)?,
                    severity: r.get(1)?,
                    category: r.get(2)?,
                    catalog_id: r.get(3)?,
                    asset_fqn: r.get(4)?,
                    title: r.get(5)?,
                    message: r.get(6)?,
                    details_json: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
                    status: r.get(8)?,
                    created_at: r.get(9)?,
                    resolved_at: r.get(10)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    /// OPEN and ACKED alerts of one category in one catalog.
    pub fn list_unresolved_alerts_in(
        &self,
        category: &str,
        catalog_id: &str,
    ) -> Result<Vec<AlertRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, severity, category, catalog_id, asset_fqn, title, message, details_json, \
                 status, created_at, resolved_at FROM alerts WHERE category = ?1 AND catalog_id = ?2 \
                 AND status IN ('OPEN', 'ACKED') ORDER BY created_at ASC",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![category, catalog_id], |r| {
                Ok(AlertRecord {
                    id: r.get(0)?,
                    severity: r.get(1)?,
                    category: r.get(2)?,
                    catalog_id: r.get(3)?,
                    asset_fqn: r.get(4)?,
                    title: r.get(5)?,
                    message: r.get(6)?,
                    details_json: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
                    status: r.get(8)?,
                    created_at: r.get(9)?,
                    resolved_at: r.get(10)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    /// One alert by id.
    pub fn get_alert_by_id(&self, id: &str) -> Result<Option<AlertRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, severity, category, catalog_id, asset_fqn, title, message, details_json, \
             status, created_at, resolved_at FROM alerts WHERE id = ?1",
            params![id],
            |r| {
                Ok(AlertRecord {
                    id: r.get(0)?,
                    severity: r.get(1)?,
                    category: r.get(2)?,
                    catalog_id: r.get(3)?,
                    asset_fqn: r.get(4)?,
                    title: r.get(5)?,
                    message: r.get(6)?,
                    details_json: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
                    status: r.get(8)?,
                    created_at: r.get(9)?,
                    resolved_at: r.get(10)?,
                })
            },
        )
        .optional()
        .map_err(map_sql)
    }

    pub fn list_alerts(&self, status: Option<&str>) -> Result<Vec<AlertRecord>> {
        let conn = self.conn.lock().unwrap();
        let sql = if status.is_some() {
            "SELECT id, severity, category, catalog_id, asset_fqn, title, message, details_json, status, created_at, resolved_at FROM alerts WHERE status = ?1 ORDER BY created_at DESC LIMIT 200"
        } else {
            "SELECT id, severity, category, catalog_id, asset_fqn, title, message, details_json, status, created_at, resolved_at FROM alerts ORDER BY created_at DESC LIMIT 200"
        };
        let mut stmt = conn.prepare(sql).map_err(map_sql)?;
        let map_row = |r: &rusqlite::Row| {
            Ok(AlertRecord {
                id: r.get(0)?,
                severity: r.get(1)?,
                category: r.get(2)?,
                catalog_id: r.get(3)?,
                asset_fqn: r.get(4)?,
                title: r.get(5)?,
                message: r.get(6)?,
                details_json: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
                status: r.get(8)?,
                created_at: r.get(9)?,
                resolved_at: r.get(10)?,
            })
        };
        let rows = if let Some(st) = status {
            stmt.query_map(params![st], map_row)
                .map_err(map_sql)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_sql)?
        } else {
            stmt.query_map([], map_row)
                .map_err(map_sql)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_sql)?
        };
        Ok(rows)
    }

    /// Refresh an existing alert in place (used when a deduplicated alert recurs).
    pub fn update_alert_content(
        &self,
        id: &str,
        severity: &str,
        category: &str,
        title: &str,
        message: &str,
        details_json: &serde_json::Value,
    ) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute(
                "UPDATE alerts SET severity = ?2, category = ?3, title = ?4, message = ?5, details_json = ?6 WHERE id = ?1",
                params![id, severity, category, title, message, details_json.to_string()],
            )
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    pub fn update_alert_status(&self, id: &str, status: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let resolved_at = if status == "RESOLVED" {
            Some(Utc::now().to_rfc3339())
        } else {
            None
        };
        let n = conn
            .execute(
                "UPDATE alerts SET status = ?2, resolved_at = COALESCE(?3, resolved_at) WHERE id = ?1",
                params![id, status, resolved_at],
            )
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    pub fn list_webhooks(&self) -> Result<Vec<WebhookRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, name, url, secret, events_json, enabled, last_status, last_error, last_delivered_at, created_at FROM webhooks ORDER BY created_at DESC")
            .map_err(map_sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(WebhookRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    url: r.get(2)?,
                    secret: r.get(3)?,
                    events_json: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                    enabled: r.get::<_, i64>(5)? != 0,
                    last_status: r.get(6)?,
                    last_error: r.get(7)?,
                    last_delivered_at: r.get(8)?,
                    created_at: r.get(9)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    pub fn upsert_webhook(&self, wh: &WebhookRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO webhooks (id, name, url, secret, events_json, enabled, last_status, last_error, last_delivered_at, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
             ON CONFLICT(id) DO UPDATE SET
                name=excluded.name, url=excluded.url, secret=excluded.secret,
                events_json=excluded.events_json, enabled=excluded.enabled,
                last_status=excluded.last_status, last_error=excluded.last_error,
                last_delivered_at=excluded.last_delivered_at",
            params![
                wh.id, wh.name, wh.url, wh.secret, wh.events_json.to_string(),
                if wh.enabled { 1 } else { 0 }, wh.last_status, wh.last_error,
                wh.last_delivered_at, wh.created_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn delete_webhook(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute("DELETE FROM webhooks WHERE id = ?1", params![id])
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    pub fn record_webhook_delivery(&self, d: &WebhookDeliveryRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO webhook_deliveries (id, webhook_id, alert_id, attempt, http_status, response_body, error, delivered_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                d.id, d.webhook_id, d.alert_id, d.attempt, d.http_status,
                d.response_body, d.error, d.delivered_at
            ],
        )
        .map_err(map_sql)?;
        conn.execute(
            "UPDATE webhooks SET last_status = ?2, last_error = ?3, last_delivered_at = ?4 WHERE id = ?1",
            params![d.webhook_id, d.http_status, d.error, d.delivered_at],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn list_webhook_deliveries(
        &self,
        webhook_id: Option<&str>,
    ) -> Result<Vec<WebhookDeliveryRecord>> {
        let conn = self.conn.lock().unwrap();
        let sql = if webhook_id.is_some() {
            "SELECT id, webhook_id, alert_id, attempt, http_status, response_body, error, delivered_at FROM webhook_deliveries WHERE webhook_id = ?1 ORDER BY delivered_at DESC LIMIT 100"
        } else {
            "SELECT id, webhook_id, alert_id, attempt, http_status, response_body, error, delivered_at FROM webhook_deliveries ORDER BY delivered_at DESC LIMIT 100"
        };
        let mut stmt = conn.prepare(sql).map_err(map_sql)?;
        let map_row = |r: &rusqlite::Row| {
            Ok(WebhookDeliveryRecord {
                id: r.get(0)?,
                webhook_id: r.get(1)?,
                alert_id: r.get(2)?,
                attempt: r.get(3)?,
                http_status: r.get(4)?,
                response_body: r.get(5)?,
                error: r.get(6)?,
                delivered_at: r.get(7)?,
            })
        };
        let rows = if let Some(wid) = webhook_id {
            stmt.query_map(params![wid], map_row)
                .map_err(map_sql)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_sql)?
        } else {
            stmt.query_map([], map_row)
                .map_err(map_sql)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_sql)?
        };
        Ok(rows)
    }

    // ---- Integrations ----
    pub fn list_integrations(&self) -> Result<Vec<IntegrationRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, name, connector_type, config_json, credentials_json, target_catalog_id, target_table, write_mode, schedule, trigger_downstream, enabled, last_run_at, created_at FROM integrations ORDER BY name ASC")
            .map_err(map_sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(IntegrationRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    connector_type: r.get(2)?,
                    config_json: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                    credentials_json: serde_json::from_str(&r.get::<_, String>(4)?)
                        .unwrap_or_default(),
                    target_catalog_id: r.get(5)?,
                    target_table: r.get(6)?,
                    write_mode: r.get(7)?,
                    schedule: r.get(8)?,
                    trigger_downstream: r.get::<_, i64>(9)? != 0,
                    enabled: r.get::<_, i64>(10)? != 0,
                    last_run_at: r.get(11)?,
                    created_at: r.get(12)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    pub fn upsert_integration(&self, i: &IntegrationRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO integrations (id, name, connector_type, config_json, credentials_json, target_catalog_id, target_table, write_mode, schedule, trigger_downstream, enabled, last_run_at, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
             ON CONFLICT(id) DO UPDATE SET
                name=excluded.name, connector_type=excluded.connector_type, config_json=excluded.config_json,
                credentials_json=excluded.credentials_json, target_catalog_id=excluded.target_catalog_id,
                target_table=excluded.target_table, write_mode=excluded.write_mode, schedule=excluded.schedule,
                trigger_downstream=excluded.trigger_downstream, enabled=excluded.enabled, last_run_at=excluded.last_run_at",
            params![
                i.id, i.name, i.connector_type, i.config_json.to_string(), i.credentials_json.to_string(),
                i.target_catalog_id, i.target_table, i.write_mode, i.schedule,
                if i.trigger_downstream { 1 } else { 0 }, if i.enabled { 1 } else { 0 },
                i.last_run_at, i.created_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn delete_integration(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute("DELETE FROM integrations WHERE id = ?1", params![id])
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    pub fn upsert_integration_run(&self, run: &IntegrationRunRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO integration_runs (id, integration_id, status, rows_ingested, snapshot_id, downstream_triggered_json, error, started_at, finished_at, downstream_status, downstream_errors_json)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
             ON CONFLICT(id) DO UPDATE SET
                status=excluded.status, rows_ingested=excluded.rows_ingested, snapshot_id=excluded.snapshot_id,
                downstream_triggered_json=excluded.downstream_triggered_json, error=excluded.error, finished_at=excluded.finished_at,
                downstream_status=excluded.downstream_status, downstream_errors_json=excluded.downstream_errors_json",
            params![
                run.id, run.integration_id, run.status, run.rows_ingested, run.snapshot_id,
                run.downstream_triggered_json.to_string(), run.error, run.started_at, run.finished_at,
                run.downstream_status,
                if run.downstream_errors_json.is_null() { "[]".to_string() } else { run.downstream_errors_json.to_string() }
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn list_integration_runs(&self, integration_id: &str) -> Result<Vec<IntegrationRunRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, integration_id, status, rows_ingested, snapshot_id, downstream_triggered_json, error, started_at, finished_at, downstream_status, downstream_errors_json FROM integration_runs WHERE integration_id = ?1 ORDER BY started_at DESC LIMIT 50")
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![integration_id], |r| {
                Ok(IntegrationRunRecord {
                    id: r.get(0)?,
                    integration_id: r.get(1)?,
                    status: r.get(2)?,
                    rows_ingested: r.get(3)?,
                    snapshot_id: r.get(4)?,
                    downstream_triggered_json: serde_json::from_str(&r.get::<_, String>(5)?)
                        .unwrap_or_default(),
                    error: r.get(6)?,
                    started_at: r.get(7)?,
                    finished_at: r.get(8)?,
                    downstream_status: r.get(9)?,
                    downstream_errors_json: serde_json::from_str(&r.get::<_, String>(10)?)
                        .unwrap_or_default(),
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    // ---- Asset Health ----
    pub fn insert_asset_health(&self, h: &AssetHealthRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO asset_health_snapshots (id, catalog_id, asset_fqn, asset_kind, score, freshness_score, quality_score, contract_score, maintenance_score, stale_branches_count, unsigned_writes_count, issues_json, checked_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            params![
                h.id, h.catalog_id, h.asset_fqn, h.asset_kind, h.score,
                h.freshness_score, h.quality_score, h.contract_score, h.maintenance_score,
                h.stale_branches_count, h.unsigned_writes_count, h.issues_json.to_string(), h.checked_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn list_latest_asset_health(
        &self,
        catalog_id: Option<&str>,
    ) -> Result<Vec<AssetHealthRecord>> {
        let conn = self.conn.lock().unwrap();
        let sql = if catalog_id.is_some() {
            "SELECT h.id, h.catalog_id, h.asset_fqn, h.asset_kind, h.score, h.freshness_score, h.quality_score, h.contract_score, h.maintenance_score, h.stale_branches_count, h.unsigned_writes_count, h.issues_json, h.checked_at
             FROM asset_health_snapshots h
             INNER JOIN (
                SELECT catalog_id, asset_fqn, MAX(checked_at) AS max_ts
                FROM asset_health_snapshots WHERE catalog_id = ?1 GROUP BY catalog_id, asset_fqn
             ) m ON h.catalog_id = m.catalog_id AND h.asset_fqn = m.asset_fqn AND h.checked_at = m.max_ts
             ORDER BY h.score ASC, h.asset_fqn ASC"
        } else {
            "SELECT h.id, h.catalog_id, h.asset_fqn, h.asset_kind, h.score, h.freshness_score, h.quality_score, h.contract_score, h.maintenance_score, h.stale_branches_count, h.unsigned_writes_count, h.issues_json, h.checked_at
             FROM asset_health_snapshots h
             INNER JOIN (
                SELECT catalog_id, asset_fqn, MAX(checked_at) AS max_ts
                FROM asset_health_snapshots GROUP BY catalog_id, asset_fqn
             ) m ON h.catalog_id = m.catalog_id AND h.asset_fqn = m.asset_fqn AND h.checked_at = m.max_ts
             ORDER BY h.score ASC, h.asset_fqn ASC"
        };
        let mut stmt = conn.prepare(sql).map_err(map_sql)?;
        let map_row = |r: &rusqlite::Row| {
            Ok(AssetHealthRecord {
                id: r.get(0)?,
                catalog_id: r.get(1)?,
                asset_fqn: r.get(2)?,
                asset_kind: r.get(3)?,
                score: r.get(4)?,
                freshness_score: r.get(5)?,
                quality_score: r.get(6)?,
                contract_score: r.get(7)?,
                maintenance_score: r.get(8)?,
                stale_branches_count: r.get(9)?,
                unsigned_writes_count: r.get(10)?,
                issues_json: serde_json::from_str(&r.get::<_, String>(11)?).unwrap_or_default(),
                checked_at: r.get(12)?,
            })
        };
        let rows = if let Some(cid) = catalog_id {
            stmt.query_map(params![cid], map_row)
                .map_err(map_sql)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_sql)?
        } else {
            stmt.query_map([], map_row)
                .map_err(map_sql)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_sql)?
        };
        Ok(rows)
    }

    // ---- Migrations ----
    pub fn list_migrations(&self) -> Result<Vec<MigrationRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, name, catalog_id, v1_table, v2_table, compat_view, mode, status, sunset_at, v1_reads_estimate, notes, created_at, updated_at FROM migrations ORDER BY created_at DESC")
            .map_err(map_sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(MigrationRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    catalog_id: r.get(2)?,
                    v1_table: r.get(3)?,
                    v2_table: r.get(4)?,
                    compat_view: r.get(5)?,
                    mode: r.get(6)?,
                    status: r.get(7)?,
                    sunset_at: r.get(8)?,
                    v1_reads_estimate: r.get(9)?,
                    notes: r.get(10)?,
                    created_at: r.get(11)?,
                    updated_at: r.get(12)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    pub fn upsert_migration(&self, m: &MigrationRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO migrations (id, name, catalog_id, v1_table, v2_table, compat_view, mode, status, sunset_at, v1_reads_estimate, notes, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
             ON CONFLICT(id) DO UPDATE SET
                compat_view=excluded.compat_view, mode=excluded.mode, status=excluded.status,
                sunset_at=excluded.sunset_at, v1_reads_estimate=excluded.v1_reads_estimate,
                notes=excluded.notes, updated_at=excluded.updated_at",
            params![
                m.id, m.name, m.catalog_id, m.v1_table, m.v2_table, m.compat_view,
                m.mode, m.status, m.sunset_at, m.v1_reads_estimate, m.notes,
                m.created_at, m.updated_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    // ---- Plugins ----
    pub fn list_plugins(&self) -> Result<Vec<PluginRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, name, version, kind, manifest_path, capabilities_json, config_json, enabled, installed_at FROM plugins ORDER BY name ASC")
            .map_err(map_sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(PluginRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    version: r.get(2)?,
                    kind: r.get(3)?,
                    manifest_path: r.get(4)?,
                    capabilities_json: serde_json::from_str(&r.get::<_, String>(5)?)
                        .unwrap_or_default(),
                    config_json: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
                    enabled: r.get::<_, i64>(7)? != 0,
                    installed_at: r.get(8)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    pub fn upsert_plugin(&self, p: &PluginRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO plugins (id, name, version, kind, manifest_path, capabilities_json, config_json, enabled, installed_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
             ON CONFLICT(id) DO UPDATE SET
                name=excluded.name, version=excluded.version, kind=excluded.kind,
                manifest_path=excluded.manifest_path, capabilities_json=excluded.capabilities_json,
                config_json=excluded.config_json, enabled=excluded.enabled",
            params![
                p.id, p.name, p.version, p.kind, p.manifest_path,
                p.capabilities_json.to_string(), p.config_json.to_string(),
                if p.enabled { 1 } else { 0 }, p.installed_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn new_id() -> String {
        Uuid::new_v4().to_string()
    }

    // ---- API Tokens ----
    pub fn insert_api_token(&self, tok: &ApiTokenRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO api_tokens (id, name, token_hash, subject, role, created_by, created_at, expires_at, revoked_at, agent, scopes_json)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                tok.id,
                tok.name,
                tok.token_hash,
                tok.subject,
                tok.role,
                tok.created_by,
                tok.created_at,
                tok.expires_at,
                tok.revoked_at,
                tok.agent as i64,
                tok.scopes
                    .as_ref()
                    .map(|s| serde_json::to_string(s).unwrap_or_else(|_| "[]".into())),
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn list_api_tokens(&self) -> Result<Vec<ApiTokenRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, name, token_hash, subject, role, created_by, created_at, expires_at, revoked_at, agent, scopes_json
                 FROM api_tokens ORDER BY created_at DESC",
            )
            .map_err(map_sql)?;
        let rows = stmt.query_map([], map_token_row).map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    pub fn find_active_token_by_hash(&self, token_hash: &str) -> Result<Option<ApiTokenRecord>> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT id, name, token_hash, subject, role, created_by, created_at, expires_at, revoked_at, agent, scopes_json
                 FROM api_tokens WHERE token_hash = ?1 AND revoked_at IS NULL",
                params![token_hash],
                map_token_row,
            )
            .optional()
            .map_err(map_sql)?;
        if let Some(ref rec) = row {
            if let Some(ref exp) = rec.expires_at {
                if let Ok(exp_dt) = chrono::DateTime::parse_from_rfc3339(exp) {
                    if Utc::now() > exp_dt.with_timezone(&Utc) {
                        return Ok(None);
                    }
                }
            }
        }
        Ok(row)
    }

    pub fn revoke_api_token(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute(
                "UPDATE api_tokens SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
                params![id, Utc::now().to_rfc3339()],
            )
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    // ---- Role Bindings ----
    pub fn list_role_bindings(&self) -> Result<Vec<RoleBindingRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, subject, role, provider, created_at FROM role_bindings ORDER BY subject ASC")
            .map_err(map_sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(RoleBindingRecord {
                    id: r.get(0)?,
                    subject: r.get(1)?,
                    role: r.get(2)?,
                    provider: r.get(3)?,
                    created_at: r.get(4)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    pub fn upsert_role_binding(&self, rb: &RoleBindingRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO role_bindings (id, subject, role, provider, created_at)
             VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT(subject, provider) DO UPDATE SET
                role=excluded.role",
            params![rb.id, rb.subject, rb.role, rb.provider, rb.created_at],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn delete_role_binding(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute("DELETE FROM role_bindings WHERE id = ?1", params![id])
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    pub fn find_role_for_subject(&self, subject: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT role FROM role_bindings WHERE lower(subject) = lower(?1)")
            .map_err(map_sql)?;
        let roles: Vec<String> = stmt
            .query_map(params![subject], |r| r.get(0))
            .map_err(map_sql)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)?;
        let best = roles
            .into_iter()
            .filter_map(|r| iceage_core::rbac::Role::parse(&r).ok())
            .max();
        Ok(best.map(|r| r.as_str().to_string()))
    }

    // ---- Tamper-Evident Hash-Chained Audit Log ----
    pub fn append_audit_event(&self, ev: NewAuditEvent) -> Result<AuditEventRecord> {
        let conn = self.conn.lock().unwrap();
        let prev_hash: String = conn
            .query_row(
                "SELECT event_hash FROM audit_events ORDER BY rowid DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql)?
            .unwrap_or_else(|| "GENESIS".to_string());

        let id = Self::new_id();
        let ts = Utc::now().to_rfc3339();
        let details_str = serde_json::to_string(&ev.details_json)?;
        let event_hash = compute_audit_event_hash(
            &id,
            &ts,
            &ev.actor,
            &ev.actor_role,
            &ev.auth_method,
            &ev.action,
            &ev.resource_type,
            ev.resource_id.as_deref(),
            ev.catalog_id.as_deref(),
            &ev.outcome,
            ev.status_code,
            &details_str,
            &prev_hash,
        );

        conn.execute(
            "INSERT INTO audit_events (
                id, ts, actor, actor_role, auth_method, action, resource_type, resource_id,
                catalog_id, outcome, status_code, details_json, prev_hash, event_hash
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![
                id,
                ts,
                ev.actor,
                ev.actor_role,
                ev.auth_method,
                ev.action,
                ev.resource_type,
                ev.resource_id,
                ev.catalog_id,
                ev.outcome,
                ev.status_code,
                details_str,
                prev_hash,
                event_hash,
            ],
        )
        .map_err(map_sql)?;

        Ok(AuditEventRecord {
            id,
            ts,
            actor: ev.actor,
            actor_role: ev.actor_role,
            auth_method: ev.auth_method,
            action: ev.action,
            resource_type: ev.resource_type,
            resource_id: ev.resource_id,
            catalog_id: ev.catalog_id,
            outcome: ev.outcome,
            status_code: ev.status_code,
            details_json: ev.details_json,
            prev_hash,
            event_hash,
        })
    }

    pub fn list_audit_events(
        &self,
        limit: usize,
        actor: Option<&str>,
        action: Option<&str>,
        resource_type: Option<&str>,
    ) -> Result<Vec<AuditEventRecord>> {
        let conn = self.conn.lock().unwrap();
        let lim = limit.clamp(1, 1000) as i64;
        let mut stmt = conn
            .prepare(
                "SELECT id, ts, actor, actor_role, auth_method, action, resource_type, resource_id,
                        catalog_id, outcome, status_code, details_json, prev_hash, event_hash
                 FROM audit_events
                 WHERE (?1 IS NULL OR actor = ?1)
                   AND (?2 IS NULL OR action = ?2)
                   AND (?3 IS NULL OR resource_type = ?3)
                 ORDER BY rowid DESC
                 LIMIT ?4",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![actor, action, resource_type, lim], |r| {
                let d_str: String = r.get(11)?;
                Ok(AuditEventRecord {
                    id: r.get(0)?,
                    ts: r.get(1)?,
                    actor: r.get(2)?,
                    actor_role: r.get(3)?,
                    auth_method: r.get(4)?,
                    action: r.get(5)?,
                    resource_type: r.get(6)?,
                    resource_id: r.get(7)?,
                    catalog_id: r.get(8)?,
                    outcome: r.get(9)?,
                    status_code: r.get(10)?,
                    details_json: serde_json::from_str(&d_str)
                        .unwrap_or_else(|_| serde_json::json!({})),
                    prev_hash: r.get(12)?,
                    event_hash: r.get(13)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    pub fn verify_audit_chain(&self) -> Result<AuditChainVerification> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, ts, actor, actor_role, auth_method, action, resource_type, resource_id,
                        catalog_id, outcome, status_code, details_json, prev_hash, event_hash
                 FROM audit_events ORDER BY rowid ASC",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(AuditChainRow {
                    id: r.get(0)?,
                    ts: r.get(1)?,
                    actor: r.get(2)?,
                    actor_role: r.get(3)?,
                    auth_method: r.get(4)?,
                    action: r.get(5)?,
                    resource_type: r.get(6)?,
                    resource_id: r.get(7)?,
                    catalog_id: r.get(8)?,
                    outcome: r.get(9)?,
                    status_code: r.get(10)?,
                    details_str: r.get(11)?,
                    prev_hash: r.get(12)?,
                    event_hash: r.get(13)?,
                })
            })
            .map_err(map_sql)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)?;
        Ok(verify_chain(rows))
    }

    // ---- HA Scheduler Leases ----
    pub fn try_acquire_or_renew_lease(
        &self,
        lease_name: &str,
        holder_id: &str,
        ttl_secs: i64,
    ) -> Result<Option<SchedulerLeaseRecord>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().map_err(map_sql)?;
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let expires_str = (now + Duration::seconds(ttl_secs.max(1))).to_rfc3339();

        let existing: Option<SchedulerLeaseRecord> = tx
            .query_row(
                "SELECT lease_name, holder_id, acquired_at, expires_at, fencing_token
                 FROM scheduler_leases WHERE lease_name = ?1",
                params![lease_name],
                |r| {
                    Ok(SchedulerLeaseRecord {
                        lease_name: r.get(0)?,
                        holder_id: r.get(1)?,
                        acquired_at: r.get(2)?,
                        expires_at: r.get(3)?,
                        fencing_token: r.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(map_sql)?;

        let result = match existing {
            None => {
                let rec = SchedulerLeaseRecord {
                    lease_name: lease_name.to_string(),
                    holder_id: holder_id.to_string(),
                    acquired_at: now_str.clone(),
                    expires_at: expires_str.clone(),
                    fencing_token: 1,
                };
                tx.execute(
                    "INSERT INTO scheduler_leases (lease_name, holder_id, acquired_at, expires_at, fencing_token)
                     VALUES (?1,?2,?3,?4,?5)",
                    params![
                        rec.lease_name,
                        rec.holder_id,
                        rec.acquired_at,
                        rec.expires_at,
                        rec.fencing_token
                    ],
                )
                .map_err(map_sql)?;
                Some(rec)
            }
            Some(cur) if cur.holder_id == holder_id => {
                let rec = SchedulerLeaseRecord {
                    lease_name: cur.lease_name,
                    holder_id: cur.holder_id,
                    acquired_at: cur.acquired_at,
                    expires_at: expires_str.clone(),
                    fencing_token: cur.fencing_token,
                };
                tx.execute(
                    "UPDATE scheduler_leases SET expires_at = ?2 WHERE lease_name = ?1",
                    params![lease_name, expires_str],
                )
                .map_err(map_sql)?;
                Some(rec)
            }
            Some(cur) => {
                let expired = chrono::DateTime::parse_from_rfc3339(&cur.expires_at)
                    .map(|dt| now >= dt.with_timezone(&Utc))
                    .unwrap_or(true);
                if expired {
                    let next_token = cur.fencing_token + 1;
                    let rec = SchedulerLeaseRecord {
                        lease_name: lease_name.to_string(),
                        holder_id: holder_id.to_string(),
                        acquired_at: now_str.clone(),
                        expires_at: expires_str.clone(),
                        fencing_token: next_token,
                    };
                    tx.execute(
                        "UPDATE scheduler_leases SET holder_id = ?2, acquired_at = ?3, expires_at = ?4, fencing_token = ?5
                         WHERE lease_name = ?1",
                        params![lease_name, holder_id, now_str, expires_str, next_token],
                    )
                    .map_err(map_sql)?;
                    Some(rec)
                } else {
                    None
                }
            }
        };

        tx.commit().map_err(map_sql)?;
        Ok(result)
    }

    pub fn get_lease(&self, lease_name: &str) -> Result<Option<SchedulerLeaseRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT lease_name, holder_id, acquired_at, expires_at, fencing_token
             FROM scheduler_leases WHERE lease_name = ?1",
            params![lease_name],
            |r| {
                Ok(SchedulerLeaseRecord {
                    lease_name: r.get(0)?,
                    holder_id: r.get(1)?,
                    acquired_at: r.get(2)?,
                    expires_at: r.get(3)?,
                    fencing_token: r.get(4)?,
                })
            },
        )
        .optional()
        .map_err(map_sql)
    }

    pub fn release_lease(&self, lease_name: &str, holder_id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute(
                "DELETE FROM scheduler_leases WHERE lease_name = ?1 AND holder_id = ?2",
                params![lease_name, holder_id],
            )
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    // ---- Software-Style LTS & Release Channels ----
    pub fn list_release_channels(
        &self,
        catalog_id: Option<&str>,
        logical_asset: Option<&str>,
    ) -> Result<Vec<ReleaseChannelRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, catalog_id, logical_asset, channel_name, channel_tier, backing_mode,
                        target_fqn, iceberg_ref, schema_version, pinned_bundle_sha256, migration_id,
                        auto_backport, sunset_at, sunset_policy, last_published_snapshot_id,
                        last_published_at, created_at, updated_at
                 FROM release_channels
                 WHERE (?1 IS NULL OR catalog_id = ?1)
                   AND (?2 IS NULL OR logical_asset = ?2)
                 ORDER BY logical_asset ASC, channel_name ASC",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![catalog_id, logical_asset], map_channel_row)
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    pub fn get_release_channel(&self, id_or_name: &str) -> Result<Option<ReleaseChannelRecord>> {
        let all = self.list_release_channels(None, None)?;
        Ok(all.into_iter().find(|c| {
            c.id == id_or_name
                || c.channel_name == id_or_name
                || format!("{}:{}", c.logical_asset, c.channel_name) == id_or_name
        }))
    }

    pub fn upsert_release_channel(&self, ch: &ReleaseChannelRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO release_channels (
                id, catalog_id, logical_asset, channel_name, channel_tier, backing_mode,
                target_fqn, iceberg_ref, schema_version, pinned_bundle_sha256, migration_id,
                auto_backport, sunset_at, sunset_policy, last_published_snapshot_id,
                last_published_at, created_at, updated_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)
             ON CONFLICT(catalog_id, logical_asset, channel_name) DO UPDATE SET
                channel_tier=excluded.channel_tier,
                backing_mode=excluded.backing_mode,
                target_fqn=excluded.target_fqn,
                iceberg_ref=excluded.iceberg_ref,
                schema_version=excluded.schema_version,
                pinned_bundle_sha256=excluded.pinned_bundle_sha256,
                migration_id=excluded.migration_id,
                auto_backport=excluded.auto_backport,
                sunset_at=excluded.sunset_at,
                sunset_policy=excluded.sunset_policy,
                last_published_snapshot_id=excluded.last_published_snapshot_id,
                last_published_at=excluded.last_published_at,
                updated_at=excluded.updated_at",
            params![
                ch.id,
                ch.catalog_id,
                ch.logical_asset,
                ch.channel_name,
                ch.channel_tier,
                ch.backing_mode,
                ch.target_fqn,
                ch.iceberg_ref,
                ch.schema_version,
                ch.pinned_bundle_sha256,
                ch.migration_id,
                if ch.auto_backport { 1 } else { 0 },
                ch.sunset_at,
                ch.sunset_policy,
                ch.last_published_snapshot_id,
                ch.last_published_at,
                ch.created_at,
                ch.updated_at,
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    /// Delete a channel together with its consumers, read events and backport history.
    pub fn delete_release_channel(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        for sql in [
            "DELETE FROM release_channel_consumers WHERE channel_id = ?1",
            "DELETE FROM channel_read_events WHERE channel_id = ?1",
            "DELETE FROM channel_backports WHERE target_channel_id = ?1 OR source_channel_id = ?1",
        ] {
            conn.execute(sql, params![id]).map_err(map_sql)?;
        }
        let n = conn
            .execute("DELETE FROM release_channels WHERE id = ?1", params![id])
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    /// Delete a channel consumer (and its read events).
    pub fn delete_channel_consumer(&self, channel_id: &str, consumer_id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM channel_read_events WHERE channel_id = ?1 AND consumer_id = ?2",
            params![channel_id, consumer_id],
        )
        .map_err(map_sql)?;
        let n = conn
            .execute(
                "DELETE FROM release_channel_consumers WHERE channel_id = ?1 AND id = ?2",
                params![channel_id, consumer_id],
            )
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    /// Delete a pull request record with its workflow runs and steps.
    pub fn delete_pull_request(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM workflow_steps WHERE run_id IN (SELECT id FROM workflow_runs WHERE pr_id = ?1)",
            params![id],
        )
        .map_err(map_sql)?;
        conn.execute("DELETE FROM workflow_runs WHERE pr_id = ?1", params![id])
            .map_err(map_sql)?;
        let n = conn
            .execute("DELETE FROM pull_requests WHERE id = ?1", params![id])
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    // ---- Small key/value state (scheduler bookkeeping) ----
    pub fn get_kv(&self, key: &str) -> Result<Option<serde_json::Value>> {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn
            .query_row(
                "SELECT value_json FROM kv_state WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql)?;
        Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
    }

    pub fn put_kv(&self, key: &str, value: &serde_json::Value) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO kv_state (key, value_json, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
            params![key, value.to_string(), Utc::now().to_rfc3339()],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn delete_kv(&self, key: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute("DELETE FROM kv_state WHERE key = ?1", params![key])
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    // ---- Scheduled build history ----
    /// Insert a run and prune old ones: runs older than [`SCHEDULED_RUNS_KEEP_DAYS`] days, and
    /// all but the newest [`SCHEDULED_RUNS_KEEP_ROWS`] rows.
    pub fn insert_scheduled_run(&self, run: &ScheduledRunRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let cutoff =
            (chrono::Utc::now() - chrono::Duration::days(SCHEDULED_RUNS_KEEP_DAYS)).to_rfc3339();
        conn.execute(
            "DELETE FROM scheduled_runs WHERE finished_at < ?1",
            params![cutoff],
        )
        .map_err(map_sql)?;
        conn.execute(
            "DELETE FROM scheduled_runs WHERE rowid <= (SELECT MAX(rowid) FROM scheduled_runs) - ?1",
            params![SCHEDULED_RUNS_KEEP_ROWS - 1],
        )
        .map_err(map_sql)?;
        conn.execute(
            "INSERT INTO scheduled_runs (id, catalog_id, targets_json, reason, status, error, snapshots_json, started_at, finished_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                run.id,
                run.catalog_id,
                serde_json::to_string(&run.targets)?,
                run.reason,
                run.status,
                run.error,
                serde_json::to_string(&run.snapshots)?,
                run.started_at,
                run.finished_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    /// Most recent first. `target` keeps runs whose targets include that table (exact name).
    pub fn list_scheduled_runs(
        &self,
        catalog_id: Option<&str>,
        target: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ScheduledRunRecord>> {
        let conn = self.conn.lock().unwrap();
        // Served by idx_scheduled_runs_catalog_finished; the table is pruned on insert.
        let mut stmt = conn
            .prepare(
                "SELECT id, catalog_id, targets_json, reason, status, error, snapshots_json, started_at, finished_at
                 FROM scheduled_runs
                 WHERE (?1 IS NULL OR catalog_id = ?1)
                   AND (?2 IS NULL OR EXISTS (SELECT 1 FROM json_each(scheduled_runs.targets_json) WHERE value = ?2))
                 ORDER BY finished_at DESC, rowid DESC
                 LIMIT ?3",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![catalog_id, target, limit as i64], |r| {
                Ok(ScheduledRunRecord {
                    id: r.get(0)?,
                    catalog_id: r.get(1)?,
                    targets: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
                    reason: r.get(3)?,
                    status: r.get(4)?,
                    error: r.get(5)?,
                    snapshots: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
                    started_at: r.get(7)?,
                    finished_at: r.get(8)?,
                })
            })
            .map_err(map_sql)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(map_sql)?);
        }
        Ok(out)
    }

    pub fn delete_kv_prefix(&self, prefix: &str) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute(
                "DELETE FROM kv_state WHERE substr(key, 1, length(?1)) = ?1",
                params![prefix],
            )
            .map_err(map_sql)?;
        Ok(n)
    }

    pub fn list_channel_consumers(
        &self,
        channel_id: &str,
    ) -> Result<Vec<ReleaseChannelConsumerRecord>> {
        self.list_channel_consumers_at(channel_id, chrono::Utc::now().timestamp())
    }

    /// Lists consumers with `read_count_24h` summed from hourly buckets in the 24 hours up to
    /// `now_ts` (unix seconds). The window is hour-granular: it covers the current hour and the
    /// 23 before it.
    pub fn list_channel_consumers_at(
        &self,
        channel_id: &str,
        now_ts: i64,
    ) -> Result<Vec<ReleaseChannelConsumerRecord>> {
        let min_hour = now_ts.div_euclid(3600) - 23;
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, channel_id, consumer_name, consumer_kind, owner, contact_channel,
                        migration_status, read_count_total,
                        MAX(0, COALESCE((SELECT SUM(b.reads) FROM channel_consumer_read_buckets b
                                  WHERE b.consumer_id = c.id AND b.hour >= ?2), 0)),
                        first_seen_at, last_seen_at, migrated_at, metadata_json
                 FROM release_channel_consumers c
                 WHERE channel_id = ?1
                 ORDER BY read_count_total DESC, consumer_name ASC",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![channel_id, min_hour], map_consumer_row)
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    pub fn get_channel_consumer(
        &self,
        channel_id: &str,
        id_or_name: &str,
    ) -> Result<Option<ReleaseChannelConsumerRecord>> {
        Ok(self
            .list_channel_consumers(channel_id)?
            .into_iter()
            .find(|c| c.id == id_or_name || c.consumer_name == id_or_name))
    }

    /// Upserts a consumer. `read_count_24h` on the record is ignored: reads are recorded by the
    /// server through [`StateDb::record_consumer_reads`], never set by callers.
    pub fn upsert_channel_consumer(&self, c: &ReleaseChannelConsumerRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO release_channel_consumers (
                id, channel_id, consumer_name, consumer_kind, owner, contact_channel,
                migration_status, read_count_total, read_count_24h, first_seen_at,
                last_seen_at, migrated_at, metadata_json
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
             ON CONFLICT(channel_id, consumer_name) DO UPDATE SET
                consumer_kind=excluded.consumer_kind,
                owner=excluded.owner,
                contact_channel=excluded.contact_channel,
                migration_status=excluded.migration_status,
                read_count_total=excluded.read_count_total,
                last_seen_at=excluded.last_seen_at,
                migrated_at=excluded.migrated_at,
                metadata_json=excluded.metadata_json",
            params![
                c.id,
                c.channel_id,
                c.consumer_name,
                c.consumer_kind,
                c.owner,
                c.contact_channel,
                c.migration_status,
                c.read_count_total,
                0_i64,
                c.first_seen_at,
                c.last_seen_at,
                c.migrated_at,
                c.metadata_json.to_string(),
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn record_consumer_reads(
        &self,
        channel_id: &str,
        consumer_name: &str,
        n: i64,
    ) -> Result<()> {
        self.record_consumer_reads_at(channel_id, consumer_name, n, chrono::Utc::now().timestamp())
    }

    /// Adds `n` (> 0) reads to the hourly bucket for `now_ts` and prunes buckets older than 24h.
    pub fn record_consumer_reads_at(
        &self,
        channel_id: &str,
        consumer_name: &str,
        n: i64,
        now_ts: i64,
    ) -> Result<()> {
        if n <= 0 {
            return Ok(());
        }
        let hour = now_ts.div_euclid(3600);
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM channel_consumer_read_buckets WHERE hour < ?1",
            params![hour - 23],
        )
        .map_err(map_sql)?;
        conn.execute(
            "INSERT INTO channel_consumer_read_buckets (consumer_id, hour, reads)
             SELECT id, ?3, ?4 FROM release_channel_consumers
             WHERE channel_id = ?1 AND consumer_name = ?2
             ON CONFLICT(consumer_id, hour) DO UPDATE SET reads = reads + excluded.reads",
            params![channel_id, consumer_name, hour, n],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn insert_channel_read_event(&self, ev: &ChannelReadEventRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO channel_read_events (id, channel_id, consumer_id, query_engine, snapshot_id, rows_scanned, observed_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                ev.id,
                ev.channel_id,
                ev.consumer_id,
                ev.query_engine,
                ev.snapshot_id,
                ev.rows_scanned,
                ev.observed_at,
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn list_channel_backports(
        &self,
        channel_id: Option<&str>,
    ) -> Result<Vec<ChannelBackportRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, source_channel_id, target_channel_id, trigger_kind, source_snapshot_id,
                        target_snapshot_id, status, error, started_at, finished_at
                 FROM channel_backports
                 WHERE (?1 IS NULL OR target_channel_id = ?1 OR source_channel_id = ?1)
                 ORDER BY started_at DESC
                 LIMIT 100",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![channel_id], |r| {
                Ok(ChannelBackportRecord {
                    id: r.get(0)?,
                    source_channel_id: r.get(1)?,
                    target_channel_id: r.get(2)?,
                    trigger_kind: r.get(3)?,
                    source_snapshot_id: r.get(4)?,
                    target_snapshot_id: r.get(5)?,
                    status: r.get(6)?,
                    error: r.get(7)?,
                    started_at: r.get(8)?,
                    finished_at: r.get(9)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    pub fn upsert_channel_backport(&self, bp: &ChannelBackportRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO channel_backports (
                id, source_channel_id, target_channel_id, trigger_kind, source_snapshot_id,
                target_snapshot_id, status, error, started_at, finished_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
             ON CONFLICT(id) DO UPDATE SET
                source_snapshot_id=excluded.source_snapshot_id,
                target_snapshot_id=excluded.target_snapshot_id,
                status=excluded.status,
                error=excluded.error,
                finished_at=excluded.finished_at",
            params![
                bp.id,
                bp.source_channel_id,
                bp.target_channel_id,
                bp.trigger_kind,
                bp.source_snapshot_id,
                bp.target_snapshot_id,
                bp.status,
                bp.error,
                bp.started_at,
                bp.finished_at,
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }
}

fn ensure_column(conn: &Connection, table: &str, column: &str, col_def: &str) -> Result<()> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(map_sql)?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(map_sql)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(map_sql)?;
    if !cols.iter().any(|c| c.eq_ignore_ascii_case(column)) {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {col_def}"),
            [],
        )
        .map_err(map_sql)?;
    }
    Ok(())
}

fn map_token_row(r: &rusqlite::Row) -> rusqlite::Result<ApiTokenRecord> {
    let scopes_json: Option<String> = r.get(10)?;
    Ok(ApiTokenRecord {
        id: r.get(0)?,
        name: r.get(1)?,
        token_hash: r.get(2)?,
        subject: r.get(3)?,
        role: r.get(4)?,
        created_by: r.get(5)?,
        created_at: r.get(6)?,
        expires_at: r.get(7)?,
        revoked_at: r.get(8)?,
        agent: r.get::<_, i64>(9)? != 0,
        // An unreadable scope list must not widen the token, so it becomes "no write scopes".
        scopes: scopes_json.map(|j| serde_json::from_str(&j).unwrap_or_default()),
    })
}

fn map_channel_row(r: &rusqlite::Row) -> rusqlite::Result<ReleaseChannelRecord> {
    Ok(ReleaseChannelRecord {
        id: r.get(0)?,
        catalog_id: r.get(1)?,
        logical_asset: r.get(2)?,
        channel_name: r.get(3)?,
        channel_tier: r.get(4)?,
        backing_mode: r.get(5)?,
        target_fqn: r.get(6)?,
        iceberg_ref: r.get(7)?,
        schema_version: r.get(8)?,
        pinned_bundle_sha256: r.get(9)?,
        migration_id: r.get(10)?,
        auto_backport: r.get::<_, i64>(11)? != 0,
        sunset_at: r.get(12)?,
        sunset_policy: r.get(13)?,
        last_published_snapshot_id: r.get(14)?,
        last_published_at: r.get(15)?,
        created_at: r.get(16)?,
        updated_at: r.get(17)?,
    })
}

fn map_consumer_row(r: &rusqlite::Row) -> rusqlite::Result<ReleaseChannelConsumerRecord> {
    let meta_s: String = r.get(12)?;
    Ok(ReleaseChannelConsumerRecord {
        id: r.get(0)?,
        channel_id: r.get(1)?,
        consumer_name: r.get(2)?,
        consumer_kind: r.get(3)?,
        owner: r.get(4)?,
        contact_channel: r.get(5)?,
        migration_status: r.get(6)?,
        read_count_total: r.get(7)?,
        read_count_24h: r.get(8)?,
        first_seen_at: r.get(9)?,
        last_seen_at: r.get(10)?,
        migrated_at: r.get(11)?,
        metadata_json: serde_json::from_str(&meta_s).unwrap_or_else(|_| serde_json::json!({})),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn consumer(reads_total: i64, reads_24h: i64) -> ReleaseChannelConsumerRecord {
        ReleaseChannelConsumerRecord {
            id: StateDb::new_id(),
            channel_id: "ch1".into(),
            consumer_name: "dash".into(),
            consumer_kind: "bi_dashboard".into(),
            owner: "analytics".into(),
            contact_channel: None,
            migration_status: "ON_LTS".into(),
            read_count_total: reads_total,
            read_count_24h: reads_24h,
            first_seen_at: "2026-01-01T00:00:00Z".into(),
            last_seen_at: "2026-01-01T00:00:00Z".into(),
            migrated_at: None,
            metadata_json: serde_json::json!({}),
        }
    }

    #[test]
    fn fixes_read_count_24h_drops_old_reads() {
        let db = StateDb::open_in_memory().unwrap();
        let t0 = 1_800_000_000_i64;
        db.upsert_channel_consumer(&consumer(0, 0)).unwrap();
        db.record_consumer_reads_at("ch1", "dash", 5, t0).unwrap();
        db.record_consumer_reads_at("ch1", "dash", 2, t0 + 7200)
            .unwrap();
        let c = db
            .list_channel_consumers_at("ch1", t0 + 7200)
            .unwrap()
            .remove(0);
        assert_eq!(c.read_count_24h, 7);
        // 25h after the first reads only the later two are inside the window.
        let c = db
            .list_channel_consumers_at("ch1", t0 + 25 * 3600)
            .unwrap()
            .remove(0);
        assert_eq!(c.read_count_24h, 2);
        let c = db
            .list_channel_consumers_at("ch1", t0 + 30 * 3600)
            .unwrap()
            .remove(0);
        assert_eq!(c.read_count_24h, 0);
    }

    #[test]
    fn fixes_client_cannot_lower_or_negate_read_count() {
        let db = StateDb::open_in_memory().unwrap();
        let t0 = 1_800_000_000_i64;
        db.upsert_channel_consumer(&consumer(0, 0)).unwrap();
        db.record_consumer_reads_at("ch1", "dash", 100, t0).unwrap();
        // A client re-registering with a lower or negative value changes nothing.
        for v in [0, -50, 9999] {
            let mut c = consumer(100, v);
            c.id = db.list_channel_consumers_at("ch1", t0).unwrap()[0]
                .id
                .clone();
            db.upsert_channel_consumer(&c).unwrap();
        }
        let now = chrono::Utc::now().timestamp();
        let c = db
            .list_channel_consumers_at("ch1", t0 + 3600)
            .unwrap()
            .remove(0);
        assert_eq!(c.read_count_24h, 100);
        let c = db
            .list_channel_consumers_at("ch1", t0 + 24 * 3600)
            .unwrap()
            .remove(0);
        assert_eq!(c.read_count_24h, 0);
        let _ = now;
    }

    #[test]
    fn read_count_buckets_table_is_added_to_a_pre_existing_database() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("old.db");
        {
            // Old schema: consumers table with a lifetime-style read_count_24h, no buckets table.
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE release_channel_consumers (
                    id TEXT PRIMARY KEY, channel_id TEXT NOT NULL, consumer_name TEXT NOT NULL,
                    consumer_kind TEXT NOT NULL DEFAULT 'bi_dashboard',
                    owner TEXT NOT NULL DEFAULT 'analytics', contact_channel TEXT,
                    migration_status TEXT NOT NULL DEFAULT 'ON_LTS',
                    read_count_total INTEGER NOT NULL DEFAULT 0,
                    read_count_24h INTEGER NOT NULL DEFAULT 0,
                    first_seen_at TEXT NOT NULL, last_seen_at TEXT NOT NULL, migrated_at TEXT,
                    metadata_json TEXT NOT NULL DEFAULT '{}', UNIQUE(channel_id, consumer_name));
                 INSERT INTO release_channel_consumers (id, channel_id, consumer_name,
                    read_count_total, read_count_24h, first_seen_at, last_seen_at)
                 VALUES ('c1', 'ch1', 'dash', 500, 500, 'x', 'x');",
            )
            .unwrap();
        }
        let db = StateDb::open(&path).unwrap();
        let c = db.list_channel_consumers("ch1").unwrap().remove(0);
        // The old lifetime-style figure is not a 24h count; the total is kept.
        assert_eq!((c.read_count_total, c.read_count_24h), (500, 0));
    }

    #[test]
    fn seeds_defaults_idempotently_and_creates_all_19_tables() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("state.db");
        let db = StateDb::open(&db_path).unwrap();

        // Verify all 19 tables exist
        let expected = [
            "catalogs",
            "storage_routes",
            "trusted_keys",
            "git_repos",
            "pull_requests",
            "workflows",
            "workflow_runs",
            "workflow_steps",
            "guardrails",
            "hooks",
            "hook_executions",
            "alerts",
            "webhooks",
            "webhook_deliveries",
            "integrations",
            "integration_runs",
            "asset_health_snapshots",
            "migrations",
            "plugins",
        ];
        {
            let conn = db.conn.lock().unwrap();
            for tbl in expected {
                let count: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                        params![tbl],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(count, 1, "missing table {tbl}");
            }
        }

        let cats = db.list_catalogs().unwrap();
        assert_eq!(cats.len(), 2);
        assert_eq!(cats[0].id, "site-a");
        assert_eq!(cats[1].id, "site-b");
        assert!(cats[0].sail_remote.is_some());
        assert!(cats[1].sail_remote.is_none());

        let routes = db.list_storage_routes().unwrap();
        assert_eq!(routes.len(), 3);
        assert_eq!(db.list_guardrails().unwrap().len(), 1);
        assert_eq!(db.list_workflows().unwrap().len(), 1);

        // Re-opening must be idempotent
        drop(db);
        let db2 = StateDb::open(&db_path).unwrap();
        assert_eq!(db2.list_catalogs().unwrap().len(), 2);
        assert_eq!(db2.list_storage_routes().unwrap().len(), 3);
    }

    #[test]
    fn v2_audit_hash_chain_detects_tampering_and_leases_fence_correctly() {
        let db = StateDb::open_in_memory().unwrap();

        // Append 3 chained audit events
        let e1 = db
            .append_audit_event(NewAuditEvent {
                actor: "alice".into(),
                actor_role: "admin".into(),
                auth_method: "pat".into(),
                action: "key.generate".into(),
                resource_type: "key".into(),
                resource_id: Some("k1".into()),
                catalog_id: None,
                outcome: "SUCCESS".into(),
                status_code: 200,
                details_json: serde_json::json!({ "label": "ci" }),
            })
            .unwrap();
        assert_eq!(e1.prev_hash, "GENESIS");

        let e2 = db
            .append_audit_event(NewAuditEvent {
                actor: "bob".into(),
                actor_role: "approver".into(),
                auth_method: "pat".into(),
                action: "pr.merge".into(),
                resource_type: "pr".into(),
                resource_id: Some("pr-1".into()),
                catalog_id: Some("site-a".into()),
                outcome: "SUCCESS".into(),
                status_code: 200,
                details_json: serde_json::json!({ "branch": "feat_v2" }),
            })
            .unwrap();
        assert_eq!(e2.prev_hash, e1.event_hash);

        let verify_ok = db.verify_audit_chain().unwrap();
        assert!(verify_ok.valid);
        assert_eq!(verify_ok.total_events, 2);
        assert_eq!(verify_ok.head_hash.as_deref(), Some(e2.event_hash.as_str()));

        // Tamper directly with SQLite row -> verification MUST catch it
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "UPDATE audit_events SET actor = 'mallory' WHERE id = ?1",
                params![e1.id],
            )
            .unwrap();
        }
        let verify_bad = db.verify_audit_chain().unwrap();
        assert!(!verify_bad.valid);
        assert_eq!(verify_bad.broken_event_id.as_deref(), Some(e1.id.as_str()));

        // Scheduler lease acquisition, renewal, contention, and failover fencing
        let l1 = db
            .try_acquire_or_renew_lease("background-scheduler", "node-1", 45)
            .unwrap()
            .unwrap();
        assert_eq!(l1.holder_id, "node-1");
        assert_eq!(l1.fencing_token, 1);

        // Second node cannot steal active lease
        let stolen = db
            .try_acquire_or_renew_lease("background-scheduler", "node-2", 45)
            .unwrap();
        assert!(stolen.is_none());

        // Same holder renews keeping fencing_token
        let renewed = db
            .try_acquire_or_renew_lease("background-scheduler", "node-1", 45)
            .unwrap()
            .unwrap();
        assert_eq!(renewed.fencing_token, 1);

        // Expire lease in DB -> node-2 acquires with incremented fencing_token = 2
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "UPDATE scheduler_leases SET expires_at = '2020-01-01T00:00:00Z' WHERE lease_name = 'background-scheduler'",
                [],
            )
            .unwrap();
        }
        let l2 = db
            .try_acquire_or_renew_lease("background-scheduler", "node-2", 45)
            .unwrap()
            .unwrap();
        assert_eq!(l2.holder_id, "node-2");
        assert_eq!(l2.fencing_token, 2);
    }

    /// A database from 0.1.x has `auto_backport = 1` on channels that never chose it; the first
    /// open after upgrading clears it once, and a later explicit `true` is kept.
    #[test]
    fn auto_backport_from_0_1_x_is_cleared_once() {
        let db = StateDb::open_in_memory().unwrap();
        let now = Utc::now().to_rfc3339();
        let mut ch = ReleaseChannelRecord {
            id: "ch-1".into(),
            catalog_id: "site-a".into(),
            logical_asset: "orders".into(),
            channel_name: "lts_v1".into(),
            channel_tier: "LTS".into(),
            backing_mode: "pinned_ref".into(),
            target_fqn: "mart.orders".into(),
            iceberg_ref: None,
            schema_version: "v1".into(),
            pinned_bundle_sha256: None,
            migration_id: None,
            auto_backport: true,
            sunset_at: None,
            sunset_policy: "WARN".into(),
            last_published_snapshot_id: None,
            last_published_at: None,
            created_at: now.clone(),
            updated_at: now,
        };
        let stored = |db: &StateDb| {
            db.get_release_channel("ch-1")
                .unwrap()
                .unwrap()
                .auto_backport
        };
        // As a 0.1.x database: the row says true and the reset has never run.
        db.upsert_release_channel(&ch).unwrap();
        db.delete_kv(AUTO_BACKPORT_RESET_KEY).unwrap();
        db.migrate().unwrap();
        assert!(!stored(&db), "0.1.x value is cleared");
        assert_eq!(
            db.get_kv(AUTO_BACKPORT_RESET_KEY).unwrap().unwrap()["cleared"],
            1
        );
        // Chosen after the upgrade: kept across later opens.
        ch.auto_backport = true;
        db.upsert_release_channel(&ch).unwrap();
        db.migrate().unwrap();
        assert!(stored(&db), "a choice made after the reset is kept");
    }

    /// L1: two processes opening the same 0.1.x database at once both start, and the reset
    /// runs exactly once.
    #[test]
    fn concurrent_opens_of_a_0_1_x_database_reset_auto_backport_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let now = Utc::now().to_rfc3339();
        {
            let db = StateDb::open(&path).unwrap();
            db.upsert_release_channel(&ReleaseChannelRecord {
                id: "ch-1".into(),
                catalog_id: "site-a".into(),
                logical_asset: "orders".into(),
                channel_name: "lts_v1".into(),
                channel_tier: "LTS".into(),
                backing_mode: "pinned_ref".into(),
                target_fqn: "mart.orders".into(),
                iceberg_ref: None,
                schema_version: "v1".into(),
                pinned_bundle_sha256: None,
                migration_id: None,
                auto_backport: true,
                sunset_at: None,
                sunset_policy: "WARN".into(),
                last_published_snapshot_id: None,
                last_published_at: None,
                created_at: now.clone(),
                updated_at: now,
            })
            .unwrap();
            db.delete_kv(AUTO_BACKPORT_RESET_KEY).unwrap();
        }
        let opens: Vec<_> = (0..4)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || StateDb::open(&path).map(|_| ()))
            })
            .collect();
        for o in opens {
            o.join().unwrap().unwrap();
        }
        let db = StateDb::open(&path).unwrap();
        assert!(
            !db.get_release_channel("ch-1")
                .unwrap()
                .unwrap()
                .auto_backport
        );
        assert_eq!(
            db.get_kv(AUTO_BACKPORT_RESET_KEY).unwrap().unwrap()["cleared"],
            1
        );
    }

    #[test]
    fn scheduled_runs_are_filtered_exactly_and_pruned() {
        let db = StateDb::open_in_memory().unwrap();
        let run = |id: &str, targets: &[&str], finished_at: String| ScheduledRunRecord {
            id: id.into(),
            catalog_id: "site-a".into(),
            targets: targets.iter().map(|t| t.to_string()).collect(),
            reason: "schedule_due".into(),
            status: "SUCCEEDED".into(),
            error: None,
            snapshots: Default::default(),
            started_at: finished_at.clone(),
            finished_at,
        };
        let now = chrono::Utc::now();
        db.insert_scheduled_run(&run(
            "old",
            &["ns.a"],
            (now - chrono::Duration::days(40)).to_rfc3339(),
        ))
        .unwrap();
        db.insert_scheduled_run(&run("r1", &["ns.a", "ns.b"], now.to_rfc3339()))
            .unwrap();
        db.insert_scheduled_run(&run("r2", &["ns.A"], now.to_rfc3339()))
            .unwrap();
        let ids = |t: Option<&str>| -> Vec<String> {
            db.list_scheduled_runs(Some("site-a"), t, 10)
                .unwrap()
                .into_iter()
                .map(|r| r.id)
                .collect()
        };
        // The 40-day-old run was pruned by the later inserts; names match exactly.
        assert_eq!(ids(Some("ns.a")), ["r1"]);
        assert_eq!(ids(Some("ns.b")), ["r1"]);
        assert_eq!(ids(None).len(), 2);
        assert_eq!(db.list_scheduled_runs(None, None, 1).unwrap().len(), 1);

        for i in 0..SCHEDULED_RUNS_KEEP_ROWS + 5 {
            db.insert_scheduled_run(&run(&format!("n{i}"), &["ns.c"], now.to_rfc3339()))
                .unwrap();
        }
        let conn = db.conn.lock().unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM scheduled_runs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, SCHEDULED_RUNS_KEEP_ROWS);
    }

    fn token(name: &str, agent: bool, scopes: Option<Vec<String>>) -> ApiTokenRecord {
        ApiTokenRecord {
            id: StateDb::new_id(),
            name: name.into(),
            token_hash: format!("hash-{name}"),
            subject: name.into(),
            role: "approver".into(),
            created_by: "test".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            expires_at: None,
            revoked_at: None,
            agent,
            scopes,
        }
    }

    #[test]
    fn token_agent_flag_and_scopes_round_trip() {
        let db = StateDb::open_in_memory().unwrap();
        db.insert_api_token(&token("human", false, None)).unwrap();
        db.insert_api_token(&token("bot", true, Some(vec!["pr.approve".into()])))
            .unwrap();
        db.insert_api_token(&token("mute", true, Some(vec![])))
            .unwrap();
        let human = db.find_active_token_by_hash("hash-human").unwrap().unwrap();
        assert!(!human.agent && human.scopes.is_none());
        let bot = db.find_active_token_by_hash("hash-bot").unwrap().unwrap();
        assert!(bot.agent);
        assert_eq!(bot.scopes, Some(vec!["pr.approve".to_string()]));
        let mute = db.find_active_token_by_hash("hash-mute").unwrap().unwrap();
        assert_eq!(mute.scopes, Some(vec![]));
        assert_eq!(db.list_api_tokens().unwrap().len(), 3);
    }

    #[test]
    fn old_databases_gain_the_new_columns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        {
            let db = StateDb::open(&path).unwrap();
            db.insert_api_token(&token("old", false, None)).unwrap();
            let conn = db.conn.lock().unwrap();
            conn.execute_batch(
                "ALTER TABLE api_tokens DROP COLUMN agent;
                 ALTER TABLE api_tokens DROP COLUMN scopes_json;
                 ALTER TABLE guardrails DROP COLUMN require_human_approvals;",
            )
            .unwrap();
        }
        let db = StateDb::open(&path).unwrap();
        let old = db.find_active_token_by_hash("hash-old").unwrap().unwrap();
        assert!(!old.agent && old.scopes.is_none());
        assert_eq!(db.list_guardrails().unwrap()[0].require_human_approvals, 0);
    }
}
