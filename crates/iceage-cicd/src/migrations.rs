use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use iceage_core::security::validate_identifier;
use iceage_core::{IceAgeError, Result};
use iceage_exec::sail::SailClient;
use iceage_storage::db::{MigrationRecord, StateDb};
use iceage_storage::iceberg::{IcebergField, IcebergRestClient, IcebergSchema, TableIdent};

use crate::alerts::{AlertCategory, AlertEngine, AlertSeverity, NewAlert};

pub const MIGRATION_STATUSES: &[&str] = &["ACTIVE", "DEPRECATED", "SUNSET_READY", "RETIRED"];
pub const MIGRATION_MODES: &[&str] = &["compat_view", "dual_table"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateMigrationRequest {
    pub name: String,
    pub catalog_id: String,
    pub v1_table: String,
    pub v2_table: String,
    #[serde(default)]
    pub compat_view: Option<String>,
    #[serde(default = "default_mode")]
    pub mode: String, // "compat_view" | "dual_table"
    #[serde(default)]
    pub sunset_at: Option<String>,
    #[serde(default)]
    pub v1_columns: Vec<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

fn default_mode() -> String {
    "compat_view".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationSunsetCheck {
    pub migration_id: String,
    pub name: String,
    pub status: String,
    pub sunset_at: Option<String>,
    pub overdue: bool,
    pub days_remaining: Option<i64>,
    pub alert_emitted: Option<String>,
}

#[derive(Clone)]
pub struct MigrationEngine {
    db: Arc<StateDb>,
}

impl MigrationEngine {
    pub fn new(db: Arc<StateDb>) -> Self {
        Self { db }
    }

    pub fn list_migrations(&self) -> Result<Vec<MigrationRecord>> {
        self.db.list_migrations()
    }

    pub fn get_migration(&self, id_or_name: &str) -> Result<Option<MigrationRecord>> {
        Ok(self
            .db
            .list_migrations()?
            .into_iter()
            .find(|m| m.id == id_or_name || m.name == id_or_name))
    }

    pub async fn create_migration(
        &self,
        rest: &IcebergRestClient,
        sail: Option<&SailClient>,
        req: CreateMigrationRequest,
    ) -> Result<MigrationRecord> {
        if req.name.trim().is_empty() {
            return Err(IceAgeError::InvalidInput(
                "migration name cannot be empty".into(),
            ));
        }
        if !MIGRATION_MODES.contains(&req.mode.as_str()) {
            return Err(IceAgeError::InvalidInput(format!(
                "invalid migration mode {:?} (expected compat_view | dual_table)",
                req.mode
            )));
        }
        validate_identifier(&req.v1_table, true)?;
        validate_identifier(&req.v2_table, true)?;
        if let Some(ref cv) = req.compat_view {
            validate_identifier(cv, true)?;
        }
        if let Some(ref sa) = req.sunset_at {
            DateTime::parse_from_rfc3339(sa).map_err(|e| {
                IceAgeError::InvalidInput(format!(
                    "invalid sunset_at RFC3339 timestamp {sa:?}: {e}"
                ))
            })?;
        }

        let compat_view_fqn = if req.mode == "compat_view" {
            Some(
                req.compat_view
                    .clone()
                    .unwrap_or_else(|| format!("{}_compat_v1", req.v1_table)),
            )
        } else {
            req.compat_view.clone()
        };

        if req.mode == "compat_view" {
            let view_fqn = compat_view_fqn.as_ref().unwrap();
            validate_identifier(view_fqn, true)?;
            let (proj_cols, view_schema) =
                resolve_v1_projection(rest, &req.v1_table, &req.v2_table, &req.v1_columns).await?;
            let col_list = proj_cols
                .iter()
                .map(|c| format!("`{c}`"))
                .collect::<Vec<_>>()
                .join(", ");
            let view_sql = format!("SELECT {col_list} FROM {}", req.v2_table);

            let mut sail_ok = false;
            if let Some(s) = sail {
                if s.sql_exec(&format!("CREATE OR REPLACE VIEW {view_fqn} AS {view_sql}"))
                    .await
                    .is_ok()
                {
                    sail_ok = true;
                }
            }

            let (view_ns, view_name) = TableIdent::parse(view_fqn)?;
            let view_body = serde_json::json!({
                "name": view_name,
                "schema": view_schema,
                "view-version": {
                    "version-id": 1,
                    "timestamp-ms": Utc::now().timestamp_millis(),
                    "schema-id": view_schema.schema_id,
                    "summary": { "engine-name": "iceage" },
                    "representations": [{
                        "type": "sql",
                        "sql": view_sql,
                        "dialect": "spark"
                    }],
                    "default-namespace": view_ns.split('.').collect::<Vec<_>>(),
                },
                "properties": {
                    "iceage.migration": req.name,
                    "iceage.v1_table": req.v1_table,
                    "iceage.v2_table": req.v2_table,
                }
            });
            if let Err(e) = rest.create_view(&view_ns, &view_body).await {
                if !sail_ok {
                    return Err(e);
                }
            }
        }

        let now = Utc::now().to_rfc3339();
        let rec = MigrationRecord {
            id: StateDb::new_id(),
            name: req.name.trim().to_string(),
            catalog_id: req.catalog_id,
            v1_table: req.v1_table,
            v2_table: req.v2_table,
            compat_view: compat_view_fqn,
            mode: req.mode,
            status: "ACTIVE".to_string(),
            sunset_at: req.sunset_at,
            v1_reads_estimate: 0,
            notes: req.notes,
            created_at: now.clone(),
            updated_at: now,
        };
        self.db.upsert_migration(&rec)?;
        Ok(rec)
    }

    pub fn update_v1_reads_estimate(
        &self,
        id_or_name: &str,
        reads: i64,
    ) -> Result<MigrationRecord> {
        let mut mig = self
            .get_migration(id_or_name)?
            .ok_or_else(|| IceAgeError::NotFound(format!("migration {id_or_name:?} not found")))?;
        mig.v1_reads_estimate = reads;
        mig.updated_at = Utc::now().to_rfc3339();
        self.db.upsert_migration(&mig)?;
        Ok(mig)
    }

    pub fn advance_migration(
        &self,
        id_or_name: &str,
        explicit_status: Option<&str>,
    ) -> Result<MigrationRecord> {
        let mut mig = self
            .get_migration(id_or_name)?
            .ok_or_else(|| IceAgeError::NotFound(format!("migration {id_or_name:?} not found")))?;

        let next = match explicit_status {
            Some(s) => {
                if !MIGRATION_STATUSES.contains(&s) {
                    return Err(IceAgeError::InvalidInput(format!(
                        "invalid migration status {s:?}"
                    )));
                }
                s.to_string()
            }
            None => match mig.status.as_str() {
                "ACTIVE" => "DEPRECATED".to_string(),
                "DEPRECATED" => "SUNSET_READY".to_string(),
                "SUNSET_READY" => "RETIRED".to_string(),
                "RETIRED" => {
                    return Err(IceAgeError::Conflict(format!(
                        "migration '{}' is already RETIRED",
                        mig.name
                    )));
                }
                _ => "DEPRECATED".to_string(),
            },
        };

        mig.status = next;
        mig.updated_at = Utc::now().to_rfc3339();
        self.db.upsert_migration(&mig)?;
        Ok(mig)
    }

    pub async fn retire_migration(
        &self,
        rest: &IcebergRestClient,
        sail: Option<&SailClient>,
        alerts: &AlertEngine,
        id_or_name: &str,
    ) -> Result<MigrationRecord> {
        let mut mig = self
            .get_migration(id_or_name)?
            .ok_or_else(|| IceAgeError::NotFound(format!("migration {id_or_name:?} not found")))?;

        if let Some(ref view_fqn) = mig.compat_view {
            if let Some(s) = sail {
                let _ = s.sql_exec(&format!("DROP VIEW IF EXISTS {view_fqn}")).await;
            }
            if let Ok((ns, vname)) = TableIdent::parse(view_fqn) {
                let _ = rest.drop_view(&ns, &vname).await;
            }
        }

        mig.status = "RETIRED".to_string();
        mig.updated_at = Utc::now().to_rfc3339();
        self.db.upsert_migration(&mig)?;

        let _ = alerts.emit(NewAlert {
            severity: AlertSeverity::Info,
            category: AlertCategory::Migration,
            catalog_id: Some(mig.catalog_id.clone()),
            asset_fqn: Some(mig.v2_table.clone()),
            title: format!("Migration '{}' retired", mig.name),
            message: format!(
                "v1 table/view '{}' retired in favor of '{}'",
                mig.compat_view.as_deref().unwrap_or(&mig.v1_table),
                mig.v2_table
            ),
            details_json: serde_json::json!({
                "migration_id": mig.id,
                "v1_table": mig.v1_table,
                "v2_table": mig.v2_table,
                "compat_view": mig.compat_view,
            }),
        });

        Ok(mig)
    }

    /// Evaluate sunset deadlines on all active/deprecated/sunset_ready migrations and emit alerts
    /// when `now > sunset_at` (critical) or within `warn_days` of `sunset_at` (warning).
    pub async fn check_sunsets(
        &self,
        alerts: &AlertEngine,
        now: Option<DateTime<Utc>>,
        warn_days: i64,
    ) -> Result<Vec<MigrationSunsetCheck>> {
        let cur = now.unwrap_or_else(Utc::now);
        let migrations = self.db.list_migrations()?;
        let mut checks = Vec::new();

        for mig in migrations {
            if mig.status == "RETIRED" {
                continue;
            }
            let Some(ref sunset_str) = mig.sunset_at else {
                checks.push(MigrationSunsetCheck {
                    migration_id: mig.id,
                    name: mig.name,
                    status: mig.status,
                    sunset_at: None,
                    overdue: false,
                    days_remaining: None,
                    alert_emitted: None,
                });
                continue;
            };
            let Ok(sunset_dt) = DateTime::parse_from_rfc3339(sunset_str) else {
                continue;
            };
            let sunset_utc = sunset_dt.with_timezone(&Utc);
            let delta = sunset_utc - cur;
            let days_remaining = delta.num_days();
            let overdue = cur > sunset_utc;

            let mut emitted_sev = None;
            if overdue {
                if let Ok(Some(_)) = alerts
                    .emit_and_deliver_dedup(NewAlert {
                        severity: AlertSeverity::Critical,
                        category: AlertCategory::Migration,
                        catalog_id: Some(mig.catalog_id.clone()),
                        asset_fqn: Some(mig.v1_table.clone()),
                        title: format!("Migration '{}' past sunset deadline", mig.name),
                        message: format!(
                            "v1 '{}' passed sunset_at ({sunset_str}) with {} estimated v1 reads; retire or extend",
                            mig.v1_table, mig.v1_reads_estimate
                        ),
                        details_json: serde_json::json!({
                            "migration_id": mig.id,
                            "status": mig.status,
                            "sunset_at": sunset_str,
                            "v1_reads_estimate": mig.v1_reads_estimate,
                        }),
                    })
                    .await
                {
                    emitted_sev = Some("critical".to_string());
                }
            } else if days_remaining <= warn_days {
                if let Ok(Some(_)) = alerts
                    .emit_and_deliver_dedup(NewAlert {
                        severity: AlertSeverity::Warning,
                        category: AlertCategory::Migration,
                        catalog_id: Some(mig.catalog_id.clone()),
                        asset_fqn: Some(mig.v1_table.clone()),
                        title: format!(
                            "Migration '{}' approaching sunset ({days_remaining}d left)",
                            mig.name
                        ),
                        message: format!(
                            "v1 '{}' sunsets at {sunset_str} (v2='{}')",
                            mig.v1_table, mig.v2_table
                        ),
                        details_json: serde_json::json!({
                            "migration_id": mig.id,
                            "status": mig.status,
                            "sunset_at": sunset_str,
                            "days_remaining": days_remaining,
                        }),
                    })
                    .await
                {
                    emitted_sev = Some("warning".to_string());
                }
            }

            checks.push(MigrationSunsetCheck {
                migration_id: mig.id,
                name: mig.name,
                status: mig.status,
                sunset_at: Some(sunset_str.clone()),
                overdue,
                days_remaining: Some(days_remaining),
                alert_emitted: emitted_sev,
            });
        }

        Ok(checks)
    }
}

async fn resolve_v1_projection(
    rest: &IcebergRestClient,
    v1_table: &str,
    v2_table: &str,
    explicit_cols: &[String],
) -> Result<(Vec<String>, IcebergSchema)> {
    let v2_loaded = rest.load_table_fqn(v2_table).await?;
    let v2_schema = v2_loaded
        .metadata
        .current_schema()
        .ok_or_else(|| IceAgeError::Iceberg(format!("v2 table {v2_table} has no schema")))?;
    let v2_map: BTreeMap<&str, &IcebergField> = v2_schema
        .fields
        .iter()
        .map(|f| (f.name.as_str(), f))
        .collect();

    if !explicit_cols.is_empty() {
        let mut fields = Vec::with_capacity(explicit_cols.len());
        for (i, c) in explicit_cols.iter().enumerate() {
            validate_identifier(c, false)?;
            let ftype = v2_map
                .get(c.as_str())
                .map(|f| f.field_type.clone())
                .unwrap_or_else(|| serde_json::json!("string"));
            fields.push(IcebergField {
                id: (i + 1) as i32,
                name: c.clone(),
                required: false,
                field_type: ftype,
                doc: None,
            });
        }
        return Ok((
            explicit_cols.to_vec(),
            IcebergSchema {
                schema_type: "struct".into(),
                schema_id: 0,
                fields,
            },
        ));
    }

    if let Ok(v1_loaded) = rest.load_table_fqn(v1_table).await {
        if let Some(v1_schema) = v1_loaded.metadata.current_schema() {
            let cols: Vec<String> = v1_schema
                .fields
                .iter()
                .filter(|f| v2_map.contains_key(f.name.as_str()))
                .map(|f| f.name.clone())
                .collect();
            if !cols.is_empty() {
                return Ok((cols, v1_schema.clone()));
            }
        }
    }

    let cols: Vec<String> = v2_schema.fields.iter().map(|f| f.name.clone()).collect();
    Ok((cols, v2_schema.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::array::{Int64Array, StringArray};
    use arrow::datatypes::{DataType, Field, Schema as ArrowSchema};
    use arrow::record_batch::RecordBatch;
    use chrono::Duration;
    use iceage_storage::iceberg::write_arrow_snapshot;
    use iceage_storage::routes::StorageRouter;
    use object_store::memory::InMemory;

    #[tokio::test]
    async fn migration_compat_view_lifecycle_and_sunset_alerting() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let engine = MigrationEngine::new(db.clone());
        let (rest_url, _st) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        // Seed v1 and v2 tables
        let s1 = Arc::new(ArrowSchema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("amount", DataType::Int64, false),
        ]));
        let b1 = RecordBatch::try_new(
            s1,
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(Int64Array::from(vec![50])),
            ],
        )
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "mart.orders_v1",
            Some("main"),
            &[b1],
            BTreeMap::new(),
        )
        .await
        .unwrap();

        let s2 = Arc::new(ArrowSchema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("amount", DataType::Int64, false),
            Field::new("currency", DataType::Utf8, true),
        ]));
        let b2 = RecordBatch::try_new(
            s2,
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(Int64Array::from(vec![50])),
                Arc::new(StringArray::from(vec!["USD"])),
            ],
        )
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "mart.orders_v2",
            Some("main"),
            &[b2],
            BTreeMap::new(),
        )
        .await
        .unwrap();

        let past_sunset = (Utc::now() - Duration::days(2)).to_rfc3339();
        let mig = engine
            .create_migration(
                &rest,
                None,
                CreateMigrationRequest {
                    name: "orders-v1-to-v2".into(),
                    catalog_id: "site-b".into(),
                    v1_table: "mart.orders_v1".into(),
                    v2_table: "mart.orders_v2".into(),
                    compat_view: Some("mart.orders_compat".into()),
                    mode: "compat_view".into(),
                    sunset_at: Some(past_sunset),
                    v1_columns: vec![],
                    notes: Some("Adds currency column".into()),
                },
            )
            .await
            .unwrap();
        assert_eq!(mig.status, "ACTIVE");
        assert_eq!(mig.compat_view.as_deref(), Some("mart.orders_compat"));

        // Advance ACTIVE -> DEPRECATED -> SUNSET_READY
        let m2 = engine.advance_migration(&mig.id, None).unwrap();
        assert_eq!(m2.status, "DEPRECATED");
        let m3 = engine.advance_migration(&mig.id, None).unwrap();
        assert_eq!(m3.status, "SUNSET_READY");

        // Sunset check emits critical alert because now > sunset_at
        let checks = engine.check_sunsets(&alerts, None, 14).await.unwrap();
        assert_eq!(checks.len(), 1);
        assert!(checks[0].overdue);
        assert_eq!(checks[0].alert_emitted.as_deref(), Some("critical"));

        let open_alerts = alerts.list_alerts(Some("OPEN")).unwrap();
        assert_eq!(
            open_alerts
                .iter()
                .filter(|a| a.severity == "critical" && a.category == "migration")
                .count(),
            1
        );

        // Second periodic tick must deduplicate the existing OPEN alert
        let checks2 = engine.check_sunsets(&alerts, None, 14).await.unwrap();
        assert_eq!(checks2.len(), 1);
        assert!(checks2[0].alert_emitted.is_none());
        assert_eq!(
            alerts
                .list_alerts(Some("OPEN"))
                .unwrap()
                .iter()
                .filter(|a| a.severity == "critical" && a.category == "migration")
                .count(),
            1
        );

        // Retire migration -> RETIRED + drops compat view + info alert
        let retired = engine
            .retire_migration(&rest, None, &alerts, &mig.id)
            .await
            .unwrap();
        assert_eq!(retired.status, "RETIRED");

        // Further sunset checks skip RETIRED migrations
        let after_checks = engine.check_sunsets(&alerts, None, 14).await.unwrap();
        assert!(after_checks.is_empty());
    }
}
