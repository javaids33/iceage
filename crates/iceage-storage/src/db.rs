use std::path::Path;
use std::sync::Mutex;

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use iceage_core::keyring::{KeyStatus, TrustedKey};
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuardrailRecord {
    pub id: String,
    pub scope: String,
    pub require_signed_bundle: bool,
    pub require_active_signer: bool,
    pub require_gates_pass: bool,
    pub schema_change_policy: String,
    pub max_row_delta_percent: Option<f64>,
    pub require_git_clean: bool,
    pub max_branch_age_hours: i64,
    pub require_approvals: i64,
    pub updated_at: String,
}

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
    pub snapshot_id: Option<i64>,
    pub downstream_triggered_json: serde_json::Value,
    pub error: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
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

pub struct StateDb {
    conn: Mutex<Connection>,
}

fn map_sql(e: rusqlite::Error) -> IceAgeError {
    IceAgeError::Sqlite(e.to_string())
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
                ("route-warehouse", "minio-warehouse", "s3://warehouse/", "warehouse"),
                ("route-othersite", "minio-othersite", "s3://othersite/", "othersite"),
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
            .query_row("SELECT COUNT(*) FROM guardrails WHERE scope = 'global'", [], |r| r.get(0))
            .map_err(map_sql)?;
        if guardrail_count == 0 {
            conn.execute(
                "INSERT INTO guardrails (id, scope, require_signed_bundle, require_active_signer, require_gates_pass, schema_change_policy, max_row_delta_percent, require_git_clean, max_branch_age_hours, require_approvals, updated_at)
                 VALUES ('guardrail-global', 'global', 1, 0, 1, 'require_approval', NULL, 0, 24, 0, ?1)",
                params![now],
            )
            .map_err(map_sql)?;
        }

        let wf_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM workflows WHERE name = 'iceage-data-ci'", [], |r| r.get(0))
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
                "SELECT key_id, public_key_hex, label, owner, status, created_at, rotated_at, revoked_at, reason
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
                ))
            })
            .map_err(map_sql)?;
        let mut out = Vec::new();
        for row in rows {
            let (key_id, public_key_hex, label, owner, status_s, created_at, rotated_at, revoked_at, reason) =
                row.map_err(map_sql)?;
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
            });
        }
        Ok(out)
    }

    pub fn upsert_trusted_key(&self, key: &TrustedKey) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO trusted_keys (key_id, public_key_hex, label, owner, status, created_at, rotated_at, revoked_at, reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(public_key_hex) DO UPDATE SET
                key_id=excluded.key_id, label=excluded.label, owner=excluded.owner,
                status=excluded.status, rotated_at=excluded.rotated_at,
                revoked_at=excluded.revoked_at, reason=excluded.reason",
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
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(map_sql)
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
    pub fn next_pr_number(&self) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        let max_num: Option<i64> = conn
            .query_row("SELECT MAX(number) FROM pull_requests", [], |r| r.get(0))
            .map_err(map_sql)?;
        Ok(max_num.unwrap_or(0) + 1)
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
                head_snapshots_json=excluded.head_snapshots_json, diff_summary_json=excluded.diff_summary_json,
                blast_radius_json=excluded.blast_radius_json, approvals_json=excluded.approvals_json,
                updated_at=excluded.updated_at, merged_at=excluded.merged_at",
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
        let rows = stmt
            .query_map([], |r| {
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
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(map_sql)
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
                    triggers_json: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                    enabled: r.get::<_, i64>(5)? != 0,
                    created_at: r.get(6)?,
                    updated_at: r.get(7)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(map_sql)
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
            stmt.query_map(params![pid], map_row).map_err(map_sql)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_sql)?
        } else {
            stmt.query_map([], map_row).map_err(map_sql)?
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
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(map_sql)
    }

    // ---- Guardrails ----
    pub fn list_guardrails(&self) -> Result<Vec<GuardrailRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, scope, require_signed_bundle, require_active_signer, require_gates_pass, schema_change_policy, max_row_delta_percent, require_git_clean, max_branch_age_hours, require_approvals, updated_at FROM guardrails ORDER BY scope ASC")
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
                    updated_at: r.get(10)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(map_sql)
    }

    pub fn upsert_guardrail(&self, g: &GuardrailRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO guardrails (id, scope, require_signed_bundle, require_active_signer, require_gates_pass, schema_change_policy, max_row_delta_percent, require_git_clean, max_branch_age_hours, require_approvals, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
             ON CONFLICT(scope) DO UPDATE SET
                require_signed_bundle=excluded.require_signed_bundle,
                require_active_signer=excluded.require_active_signer,
                require_gates_pass=excluded.require_gates_pass,
                schema_change_policy=excluded.schema_change_policy,
                max_row_delta_percent=excluded.max_row_delta_percent,
                require_git_clean=excluded.require_git_clean,
                max_branch_age_hours=excluded.max_branch_age_hours,
                require_approvals=excluded.require_approvals,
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
            stmt.query_map(params![pt], map_row).map_err(map_sql)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_sql)?
        } else {
            stmt.query_map([], map_row).map_err(map_sql)?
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
        let n = conn.execute("DELETE FROM hooks WHERE id = ?1", params![id]).map_err(map_sql)?;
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
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(map_sql)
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
            stmt.query_map(params![st], map_row).map_err(map_sql)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_sql)?
        } else {
            stmt.query_map([], map_row).map_err(map_sql)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_sql)?
        };
        Ok(rows)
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
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(map_sql)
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
        let n = conn.execute("DELETE FROM webhooks WHERE id = ?1", params![id]).map_err(map_sql)?;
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

    pub fn list_webhook_deliveries(&self, webhook_id: Option<&str>) -> Result<Vec<WebhookDeliveryRecord>> {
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
            stmt.query_map(params![wid], map_row).map_err(map_sql)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_sql)?
        } else {
            stmt.query_map([], map_row).map_err(map_sql)?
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
                    credentials_json: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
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
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(map_sql)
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
        let n = conn.execute("DELETE FROM integrations WHERE id = ?1", params![id]).map_err(map_sql)?;
        Ok(n > 0)
    }

    pub fn upsert_integration_run(&self, run: &IntegrationRunRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO integration_runs (id, integration_id, status, rows_ingested, snapshot_id, downstream_triggered_json, error, started_at, finished_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
             ON CONFLICT(id) DO UPDATE SET
                status=excluded.status, rows_ingested=excluded.rows_ingested, snapshot_id=excluded.snapshot_id,
                downstream_triggered_json=excluded.downstream_triggered_json, error=excluded.error, finished_at=excluded.finished_at",
            params![
                run.id, run.integration_id, run.status, run.rows_ingested, run.snapshot_id,
                run.downstream_triggered_json.to_string(), run.error, run.started_at, run.finished_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn list_integration_runs(&self, integration_id: &str) -> Result<Vec<IntegrationRunRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, integration_id, status, rows_ingested, snapshot_id, downstream_triggered_json, error, started_at, finished_at FROM integration_runs WHERE integration_id = ?1 ORDER BY started_at DESC LIMIT 50")
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![integration_id], |r| {
                Ok(IntegrationRunRecord {
                    id: r.get(0)?,
                    integration_id: r.get(1)?,
                    status: r.get(2)?,
                    rows_ingested: r.get(3)?,
                    snapshot_id: r.get(4)?,
                    downstream_triggered_json: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
                    error: r.get(6)?,
                    started_at: r.get(7)?,
                    finished_at: r.get(8)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(map_sql)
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

    pub fn list_latest_asset_health(&self, catalog_id: Option<&str>) -> Result<Vec<AssetHealthRecord>> {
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
            stmt.query_map(params![cid], map_row).map_err(map_sql)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_sql)?
        } else {
            stmt.query_map([], map_row).map_err(map_sql)?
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
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(map_sql)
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
                    capabilities_json: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
                    config_json: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
                    enabled: r.get::<_, i64>(7)? != 0,
                    installed_at: r.get(8)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(map_sql)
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeds_defaults_idempotently_and_creates_all_19_tables() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("state.db");
        let db = StateDb::open(&db_path).unwrap();

        // Verify all 19 tables exist
        let expected = [
            "catalogs", "storage_routes", "trusted_keys", "git_repos", "pull_requests",
            "workflows", "workflow_runs", "workflow_steps", "guardrails", "hooks",
            "hook_executions", "alerts", "webhooks", "webhook_deliveries", "integrations",
            "integration_runs", "asset_health_snapshots", "migrations", "plugins",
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
}
