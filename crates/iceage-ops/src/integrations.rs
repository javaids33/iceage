use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::sync::Arc;

use arrow::array::{
    ArrayRef, BinaryBuilder, BooleanBuilder, Date32Builder, Float32Builder, Float64Builder,
    Int16Builder, Int32Builder, Int64Builder, StringBuilder, TimestampMicrosecondBuilder,
};
use arrow::compute::concat_batches;
use arrow::datatypes::{DataType, Field, Schema as ArrowSchema, TimeUnit};
use arrow::record_batch::RecordBatch;
use bytes::Bytes;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use mysql_async::prelude::Queryable;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use tokio_postgres::types::Type as PgType;
use tokio_postgres::NoTls;
use url::Url;
use uuid::Uuid;

use iceage_cicd::alerts::{AlertCategory, AlertEngine, AlertSeverity, NewAlert};
use iceage_cicd::channels::ChannelEngine;
use iceage_cicd::hooks::{HookContext, HookEngine};
use iceage_cicd::job_state;
use iceage_cicd::table_lock::lock_tables;
use iceage_cicd::workflows::{WorkflowBundleContext, WorkflowEngine};
use iceage_core::bundle::{Bundle, Manifest};
use iceage_core::keyring::{verify_bundle, Keyring};
use iceage_core::plugin::PluginExecutor;
use iceage_core::security::{redact_secrets, validate_identifier};
use iceage_core::{IceAgeError, Result};
use iceage_exec::polyglot::PolyglotConfig;
use iceage_exec::runner::{execute_bundle_on_branch, BuildBranchOptions, ExecContext};
use iceage_exec::sail::{exact_live_rows, CatalogBridge, SailClient};
use iceage_storage::db::{IntegrationRecord, IntegrationRunRecord, StateDb};
use iceage_storage::iceberg::{
    align_batches_to_schema, check_native_format_version, check_native_write, commit_retry_backoff,
    find_code, is_commit_conflict, scan_table, table_write_lock, write_arrow_snapshot,
    write_arrow_snapshot_with, AttachedCode, IcebergRestClient, RefExpectation,
    COMMIT_CONFLICT_RETRIES,
};
use iceage_storage::lineage::{LineageGraph, LineageIntegrationInput, LineageTableInput, NodeKind};
use iceage_storage::routes::{mask_json_secrets, StorageRouter};

pub const CONNECTOR_TYPES: &[&str] = &["object_store", "postgres", "mysql", "http_api"];
pub const WRITE_MODES: &[&str] = &["append", "overwrite"];
const MAX_HTTP_PAGES: usize = 25;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertIntegrationRequest {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub connector_type: String,
    #[serde(default)]
    pub config_json: serde_json::Value,
    #[serde(default)]
    pub credentials_json: serde_json::Value,
    pub target_catalog_id: String,
    pub target_table: String,
    #[serde(default = "default_write_mode")]
    pub write_mode: String,
    #[serde(default)]
    pub schedule: Option<String>,
    #[serde(default = "default_true")]
    pub trigger_downstream: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_write_mode() -> String {
    "append".to_string()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrationView {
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

impl From<IntegrationRecord> for IntegrationView {
    fn from(r: IntegrationRecord) -> Self {
        Self {
            id: r.id,
            name: r.name,
            connector_type: r.connector_type,
            config_json: mask_url_creds_in_json(&mask_json_secrets(&r.config_json)),
            credentials_json: mask_url_creds_in_json(&mask_json_secrets(&r.credentials_json)),
            target_catalog_id: r.target_catalog_id,
            target_table: r.target_table,
            write_mode: r.write_mode,
            schedule: r.schedule,
            trigger_downstream: r.trigger_downstream,
            enabled: r.enabled,
            last_run_at: r.last_run_at,
            created_at: r.created_at,
        }
    }
}

pub struct IntegrationExecContext<'a> {
    pub db: Arc<StateDb>,
    pub catalog_id: &'a str,
    pub rest: &'a IcebergRestClient,
    pub router: &'a StorageRouter,
    pub sail: Option<&'a SailClient>,
    pub keyring: &'a Keyring,
    pub plugins: Option<Arc<dyn PluginExecutor>>,
    pub alerts: &'a AlertEngine,
    pub hooks: &'a HookEngine,
    pub workflows: &'a WorkflowEngine,
    pub polyglot: PolyglotConfig,
}

pub fn list_integrations(db: &StateDb) -> Result<Vec<IntegrationView>> {
    Ok(db
        .list_integrations()?
        .into_iter()
        .map(IntegrationView::from)
        .collect())
}

pub fn get_integration(db: &StateDb, id_or_name: &str) -> Result<Option<IntegrationView>> {
    Ok(db
        .list_integrations()?
        .into_iter()
        .find(|i| i.id == id_or_name || i.name == id_or_name)
        .map(IntegrationView::from))
}

pub fn upsert_integration(db: &StateDb, req: UpsertIntegrationRequest) -> Result<IntegrationView> {
    if req.name.trim().is_empty() {
        return Err(IceAgeError::InvalidInput(
            "integration name cannot be empty".into(),
        ));
    }
    if !CONNECTOR_TYPES.contains(&req.connector_type.as_str()) {
        return Err(IceAgeError::InvalidInput(format!(
            "unsupported connector_type {:?} (expected one of {CONNECTOR_TYPES:?})",
            req.connector_type
        )));
    }
    if !WRITE_MODES.contains(&req.write_mode.as_str()) {
        return Err(IceAgeError::InvalidInput(format!(
            "unsupported write_mode {:?} (expected append|overwrite)",
            req.write_mode
        )));
    }
    validate_identifier(&req.target_table, true)?;
    if let Some(ref sched) = req.schedule {
        if !sched.trim().is_empty() {
            iceage_core::cron::parse(sched)?;
        }
    }

    let existing = db
        .list_integrations()?
        .into_iter()
        .find(|i| req.id.as_deref() == Some(i.id.as_str()) || i.name == req.name);

    // Preserve existing stored secrets if masked placeholder "***" is sent back by UI
    // (including embedded credentials inside config_json.connection_url / url / dsn)
    let (merged_config, merged_creds) = match existing.as_ref() {
        Some(prev) => (
            merge_masked_secrets(&prev.config_json, &req.config_json),
            merge_masked_secrets(&prev.credentials_json, &req.credentials_json),
        ),
        None => (req.config_json, req.credentials_json),
    };

    let rec = IntegrationRecord {
        id: req
            .id
            .or_else(|| existing.as_ref().map(|e| e.id.clone()))
            .unwrap_or_else(StateDb::new_id),
        name: req.name.trim().to_string(),
        connector_type: req.connector_type,
        config_json: if merged_config.is_null() {
            serde_json::json!({})
        } else {
            merged_config
        },
        credentials_json: if merged_creds.is_null() {
            serde_json::json!({})
        } else {
            merged_creds
        },
        target_catalog_id: req.target_catalog_id,
        target_table: req.target_table,
        write_mode: req.write_mode,
        schedule: req.schedule.filter(|s| !s.trim().is_empty()),
        trigger_downstream: req.trigger_downstream,
        enabled: req.enabled,
        last_run_at: existing.as_ref().and_then(|e| e.last_run_at.clone()),
        created_at: existing
            .map(|e| e.created_at)
            .unwrap_or_else(|| Utc::now().to_rfc3339()),
    };
    db.upsert_integration(&rec)?;
    Ok(IntegrationView::from(rec))
}

pub fn delete_integration(db: &StateDb, id: &str) -> Result<bool> {
    db.delete_integration(id)
}

pub fn list_integration_runs(
    db: &StateDb,
    integration_id: &str,
) -> Result<Vec<IntegrationRunRecord>> {
    db.list_integration_runs(integration_id)
}

fn mask_url_creds_in_json(val: &serde_json::Value) -> serde_json::Value {
    match val {
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                let lower = k.to_ascii_lowercase();
                if matches!(lower.as_str(), "connection_url" | "url" | "dsn") {
                    if let Some(s) = v.as_str() {
                        out.insert(k.clone(), serde_json::Value::String(redact_secrets(s)));
                        continue;
                    }
                }
                out.insert(k.clone(), mask_url_creds_in_json(v));
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(arr.iter().map(mask_url_creds_in_json).collect())
        }
        other => other.clone(),
    }
}

fn restore_masked_url_credentials(prev_str: &str, new_str: &str) -> String {
    if new_str == "***" {
        return prev_str.to_string();
    }
    if let (Ok(prev_u), Ok(mut new_u)) = (Url::parse(prev_str), Url::parse(new_str)) {
        if new_u.password() == Some("***")
            && new_u.scheme() == prev_u.scheme()
            && new_u.host_str() == prev_u.host_str()
            && new_u.port() == prev_u.port()
            && new_u.username() == prev_u.username()
        {
            if let Some(prev_pw) = prev_u.password() {
                if prev_pw != "***" && new_u.set_password(Some(prev_pw)).is_ok() {
                    return new_u.to_string();
                }
            }
        }
    }
    // Also support libpq-style key=value DSN strings containing `password=***`
    let pw_re = regex::Regex::new(r"(?i)\b(password\s*=\s*)('(?:\\.|[^'\\])*'|[^\s]+)").unwrap();
    if new_str.contains("password=***") || new_str.contains("PASSWORD=***") {
        if let Some(caps) = pw_re.captures(prev_str) {
            if let Some(prev_pw) = caps.get(2).map(|m| m.as_str()) {
                if prev_pw != "***" {
                    return pw_re
                        .replace(new_str, |c: &regex::Captures| {
                            if c.get(2).map(|m| m.as_str()) == Some("***") {
                                format!("{}{prev_pw}", &c[1])
                            } else {
                                c[0].to_string()
                            }
                        })
                        .into_owned();
                }
            }
        }
    }
    new_str.to_string()
}

fn merge_masked_secrets(
    existing: &serde_json::Value,
    incoming: &serde_json::Value,
) -> serde_json::Value {
    match (existing, incoming) {
        (prev, serde_json::Value::String(s)) if s == "***" => prev.clone(),
        (serde_json::Value::Object(prev_map), serde_json::Value::Object(new_map)) => {
            let mut out = serde_json::Map::new();
            for (k, v) in new_map {
                if v.as_str() == Some("***") {
                    if let Some(prev_val) = prev_map.get(k) {
                        out.insert(k.clone(), prev_val.clone());
                        continue;
                    }
                }
                let lower = k.to_ascii_lowercase();
                if matches!(lower.as_str(), "connection_url" | "url" | "dsn") {
                    if let (Some(prev_s), Some(new_s)) =
                        (prev_map.get(k).and_then(|pv| pv.as_str()), v.as_str())
                    {
                        out.insert(
                            k.clone(),
                            serde_json::Value::String(restore_masked_url_credentials(
                                prev_s, new_s,
                            )),
                        );
                        continue;
                    }
                }
                if let Some(prev_val) = prev_map.get(k) {
                    if prev_val.is_object() && v.is_object() {
                        out.insert(k.clone(), merge_masked_secrets(prev_val, v));
                        continue;
                    }
                }
                out.insert(k.clone(), v.clone());
            }
            serde_json::Value::Object(out)
        }
        _ => incoming.clone(),
    }
}

/// True when a scheduled integration should run at `now`: its cron is due since `last_run_at`
/// and it is not waiting out a backoff after failed ingests.
pub fn integration_due(db: &StateDb, integ: &IntegrationRecord, now: DateTime<Utc>) -> bool {
    if !integ.enabled {
        return false;
    }
    let Some(sched_expr) = integ.schedule.as_deref() else {
        return false;
    };
    let last_run_ms = integ
        .last_run_at
        .as_deref()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis());
    if !iceage_core::cron::is_due(sched_expr, last_run_ms, Some(now)).unwrap_or(false) {
        return false;
    }
    job_state::in_backoff(db, &job_state::integration_job(&integ.id), now).is_none()
}

/// What the downstream rebuilds after a sync did.
#[derive(Debug, Clone, Default)]
struct DownstreamOutcome {
    triggered: Vec<String>,
    /// `"<table>: <error>"` per dependent that failed or was skipped.
    errors: Vec<String>,
    failed: bool,
    skipped: bool,
}

impl DownstreamOutcome {
    fn status(&self) -> Option<&'static str> {
        if self.failed {
            Some("FAILED")
        } else if !self.triggered.is_empty() {
            Some("SUCCEEDED")
        } else if self.skipped {
            Some("SKIPPED")
        } else {
            None
        }
    }
}

/// Execute an integration run: extract from connector -> write to target Iceberg table
/// with provenance summary -> trigger downstream DAG/MVs & `on_integration` workflows.
///
/// The run's `status` is the ingest's. Once the ingest has committed, the run is `SUCCEEDED`
/// with its rows and snapshot and `last_run_at` moves, even if a downstream rebuild then fails;
/// that is reported in `downstream_status` / `downstream_errors_json` and alerted per table.
pub async fn run_integration(
    ctx: &IntegrationExecContext<'_>,
    id_or_name: &str,
) -> Result<IntegrationRunRecord> {
    let mut integ = ctx
        .db
        .list_integrations()?
        .into_iter()
        .find(|i| i.id == id_or_name || i.name == id_or_name)
        .ok_or_else(|| IceAgeError::NotFound(format!("integration {id_or_name:?} not found")))?;

    if !integ.enabled {
        return Err(IceAgeError::InvalidInput(format!(
            "integration '{}' is disabled",
            integ.name
        )));
    }
    validate_identifier(&integ.target_table, true)?;

    let run_id = StateDb::new_id();
    let started_at = Utc::now().to_rfc3339();
    let mut run_rec = IntegrationRunRecord {
        id: run_id.clone(),
        integration_id: integ.id.clone(),
        status: "RUNNING".to_string(),
        rows_ingested: 0,
        snapshot_id: None,
        downstream_triggered_json: serde_json::json!([]),
        error: None,
        started_at,
        finished_at: None,
        downstream_status: None,
        downstream_errors_json: serde_json::json!([]),
    };
    ctx.db.upsert_integration_run(&run_rec)?;
    let job = job_state::integration_job(&integ.id);

    match ingest(ctx, &integ, &run_id).await {
        Ok((rows_ingested, snapshot_id)) => {
            // The ingest is committed: record it now, so a downstream failure cannot hide it.
            let now = Utc::now().to_rfc3339();
            run_rec.rows_ingested = rows_ingested as i64;
            run_rec.snapshot_id = snapshot_id;
            ctx.db.upsert_integration_run(&run_rec)?;
            integ.last_run_at = Some(now);
            ctx.db.upsert_integration(&integ)?;
            job_state::record_success(&ctx.db, ctx.alerts, &job, |streak| NewAlert {
                severity: AlertSeverity::Info,
                category: AlertCategory::Integration,
                catalog_id: Some(ctx.catalog_id.to_string()),
                asset_fqn: Some(integ.target_table.clone()),
                title: format!("Integration '{}' recovered", integ.name),
                message: format!(
                    "Ingest succeeded after {} failed run(s) since {}",
                    streak.failures, streak.first_failed_at
                ),
                details_json: serde_json::json!({ "integration_id": integ.id, "run_id": run_id }),
            });

            let downstream = if rows_ingested > 0 && integ.trigger_downstream {
                trigger_downstream_pipeline(ctx, &integ).await
            } else {
                DownstreamOutcome::default()
            };
            run_rec.status = "SUCCEEDED".to_string();
            run_rec.downstream_triggered_json = serde_json::to_value(&downstream.triggered)?;
            run_rec.downstream_status = downstream.status().map(str::to_string);
            run_rec.downstream_errors_json = serde_json::to_value(
                downstream
                    .errors
                    .iter()
                    .map(|e| redact_secrets(e))
                    .collect::<Vec<_>>(),
            )?;
            run_rec.finished_at = Some(Utc::now().to_rfc3339());
            ctx.db.upsert_integration_run(&run_rec)?;
            Ok(run_rec)
        }
        Err(e) => {
            let msg = redact_secrets(&e.to_string());
            run_rec.status = "FAILED".to_string();
            run_rec.error = Some(msg.clone());
            run_rec.finished_at = Some(Utc::now().to_rfc3339());
            let _ = ctx.db.upsert_integration_run(&run_rec);

            // One alert per failure streak; scheduled runs back off (see `integration_due`).
            let streak = job_state::record_failure(
                &ctx.db,
                ctx.alerts,
                &job,
                Utc::now(),
                &msg,
                true,
                |_| NewAlert {
                    severity: AlertSeverity::Critical,
                    category: AlertCategory::Integration,
                    catalog_id: Some(ctx.catalog_id.to_string()),
                    asset_fqn: Some(integ.target_table.clone()),
                    title: format!("Integration '{}' failed", integ.name),
                    message: msg.clone(),
                    details_json: serde_json::json!({
                        "integration_id": integ.id,
                        "run_id": run_id,
                        "connector_type": integ.connector_type,
                    }),
                },
            );
            tracing::debug!(
                integration = %integ.name,
                failures = streak.failures,
                next_attempt = %streak.next_attempt_at,
                "integration ingest failed"
            );
            Err(e)
        }
    }
}

/// Extract from the connector and commit to the target table. Returns rows and snapshot.
async fn ingest(
    ctx: &IntegrationExecContext<'_>,
    integ: &IntegrationRecord,
    run_id: &str,
) -> Result<(usize, Option<i64>)> {
    let (batches, source_uri) = match integ.connector_type.as_str() {
        "object_store" => fetch_object_store_connector(ctx.router, integ).await?,
        "postgres" => fetch_postgres_connector(integ).await?,
        "mysql" => fetch_mysql_connector(integ).await?,
        "http_api" => fetch_http_api_connector(integ).await?,
        other => {
            return Err(IceAgeError::InvalidInput(format!(
                "unsupported connector_type {other:?}"
            )));
        }
    };

    let rows_ingested: usize = batches.iter().map(|b| b.num_rows()).sum();
    if rows_ingested == 0 {
        return Ok((0, None));
    }

    let mut snap_props = BTreeMap::new();
    snap_props.insert("iceage.integration_id".to_string(), integ.id.clone());
    snap_props.insert("iceage.source_uri".to_string(), redact_secrets(&source_uri));
    snap_props.insert("iceage.run_id".to_string(), run_id.to_string());

    let snapshot_id = write_integration_batches(
        ctx.rest,
        ctx.router,
        ctx.sail,
        &integ.target_table,
        &integ.write_mode,
        &batches,
        snap_props,
    )
    .await?;

    Ok((rows_ingested, Some(snapshot_id)))
}

async fn write_integration_batches(
    rest: &IcebergRestClient,
    router: &StorageRouter,
    sail: Option<&SailClient>,
    target_table: &str,
    write_mode: &str,
    batches: &[RecordBatch],
    snap_props: BTreeMap<String, String>,
) -> Result<i64> {
    let append = write_mode == "append";
    let existing = match rest.load_table_fqn(target_table).await {
        Ok(l) => Some(l),
        Err(IceAgeError::NotFound(_)) => None,
        Err(e) => return Err(e),
    };
    // Every check that can refuse the write runs before the schema is aligned (a catalog commit).
    if let Some(l) = &existing {
        check_native_format_version(&l.metadata, "writer")?;
    }

    if !append {
        // Overwrite: the bridge picks LakeSail or the native writer (the native writer when the
        // snapshot being replaced has delete files) and checks the partition spec first.
        let bridge = CatalogBridge {
            catalog_id: "",
            rest,
            router,
            sail,
        };
        return bridge
            .write_arrow_to_branch(target_table, None, batches, snap_props)
            .await;
    }

    if let Some(sail_client) = sail {
        // Append through LakeSail: it writes with the table's own partition spec and leaves
        // existing data and delete files as they are. LakeSail writes with the current schema,
        // so the written shape is made current first; the table lock keeps another IceAge write
        // from aligning (and undoing) in between, and a failed append undoes its own change.
        let lock = table_write_lock(target_table);
        let _guard = lock.lock().await;
        let a = rest
            .align_arrow_to_schema(target_table, batches, true)
            .await?;
        let written = sail_client
            .write_arrow_to_branch(target_table, None, &a.aligned, snap_props, true)
            .await;
        if written.is_err() {
            rest.undo_current_schema_change(target_table, &a).await;
        }
        written?;
        let refreshed = rest.load_table_fqn(target_table).await?;
        let snap_id = refreshed
            .metadata
            .current_snapshot()
            .map(|s| s.snapshot_id)
            .ok_or_else(|| {
                IceAgeError::Iceberg(format!(
                    "target table {target_table} missing main snapshot after Sail write"
                ))
            })?;
        return Ok(snap_id);
    }

    if append {
        // An append is written as main's rows plus the new ones. If another writer moves main
        // meanwhile, re-read main and recompute instead of replacing their commit.
        let mut attempt = 0usize;
        loop {
            // Only a missing table means "nothing to append to". Any other read error must stop
            // the sync: falling through would overwrite main with just the new rows.
            let existing = match rest.load_table_fqn(target_table).await {
                Ok(t) => t,
                Err(IceAgeError::NotFound(_)) => break,
                Err(e) => return Err(e),
            };
            let Some(base) = existing.metadata.current_snapshot().map(|s| s.snapshot_id) else {
                break;
            };
            // Read what is there (read-only; refuses delete files it cannot apply) and check the
            // combined rows against the format version and partition spec before anything is
            // changed.
            let mut combined = scan_table(router, &existing.metadata, None, None).await?;
            combined.extend(batches.iter().cloned());
            check_native_write(rest, target_table, &combined).await?;
            // One batch with one schema: the writer aligns it to the table (under the table
            // lock it takes) and commits only if main is still at `base`.
            let merged = if combined.len() > 1 {
                let schema = combined[0].schema();
                let same = align_batches_to_schema(&combined, schema.clone())?;
                vec![concat_batches(&schema, &same)
                    .map_err(|e| IceAgeError::Iceberg(format!("concat_batches failed: {e}")))?]
            } else {
                combined
            };
            match write_arrow_snapshot_with(
                rest,
                router,
                target_table,
                None,
                &merged,
                snap_props.clone(),
                RefExpectation::Exactly(Some(base)),
            )
            .await
            {
                Ok(id) => return Ok(id),
                Err(e) if is_commit_conflict(&e) && attempt < COMMIT_CONFLICT_RETRIES => {
                    attempt += 1;
                    tracing::warn!(
                        table = target_table,
                        attempt,
                        "append lost a race, recomputing: {e}"
                    );
                    commit_retry_backoff(attempt).await;
                }
                Err(e) => return Err(e),
            }
        }
    }

    // Overwrite (or an append to an empty table): the rows are the new content of main. The
    // commit asserts main is where it was when the batches were aligned, so a commit that lands
    // in between is not replaced; the sync fails with a conflict and runs again later.
    write_arrow_snapshot(rest, router, target_table, None, batches, snap_props).await
}

/// Why a dependent must not be rebuilt now that its lock is held, if it must not: a target was
/// put on hold, could not be reloaded, or its `main` moved since `mains_seen` was read (a merge
/// landed while this run waited; rebuilding the code read before would overwrite it).
async fn changed_under_lock(
    rest: &IcebergRestClient,
    targets: &[String],
    mains_seen: &BTreeMap<String, Option<i64>>,
) -> Option<String> {
    for t in targets {
        match rest.load_table_fqn(t).await {
            Ok(l) if l.metadata.is_held() => return Some(format!("{t} was put on hold")),
            Ok(l) => {
                let now = l.metadata.current_snapshot().map(|s| s.snapshot_id);
                if mains_seen.get(t).copied().flatten() != now {
                    return Some(format!("main on {t} moved while this run waited"));
                }
            }
            Err(e) => return Some(format!("{t} could not be reloaded under the lock: {e}")),
        }
    }
    None
}

async fn trigger_downstream_pipeline(
    ctx: &IntegrationExecContext<'_>,
    integ: &IntegrationRecord,
) -> DownstreamOutcome {
    let lineage =
        build_lineage_for_catalog(ctx.db.as_ref(), ctx.rest, ctx.router, ctx.catalog_id).await;
    let br = lineage.blast_radius(&integ.target_table);

    let mut out = DownstreamOutcome::default();
    let mut seen_shas = BTreeSet::new();

    for dep in &br.transitive_dependents {
        if dep.kind != NodeKind::MaterializedView {
            continue;
        }
        let Ok(loaded) = ctx.rest.load_table_fqn(&dep.id).await else {
            continue;
        };
        if loaded.metadata.is_held() {
            continue;
        }
        let Ok(Ok(code)) = find_code(ctx.router, &loaded.metadata, None).await else {
            continue;
        };
        let Ok(verified) = verify_bundle(
            &code.payload,
            &code.properties,
            ctx.keyring,
            Some(&dep.id),
            false,
        ) else {
            continue;
        };
        let Ok(manifest) = verified.bundle.manifest() else {
            continue;
        };
        let Ok(sha) = verified.bundle.sha256() else {
            continue;
        };
        if !seen_shas.insert(sha) {
            continue;
        }

        let targets = manifest.targets();
        let primary = targets.first().cloned().unwrap_or_else(|| dep.id.clone());
        let build_job = job_state::build_job(ctx.catalog_id, &primary);
        // A table that keeps failing waits out its backoff here too (the scheduler shares it).
        if let Some(streak) = job_state::in_backoff(&ctx.db, &build_job, Utc::now()) {
            out.skipped = true;
            out.errors.push(format!(
                "{primary}: skipped, waiting out backoff after {} failures (next attempt {})",
                streak.failures, streak.next_attempt_at
            ));
            continue;
        }
        let branch = format!("integ_{}", &Uuid::new_v4().simple().to_string()[..10]);
        // The code above was read before the lock. Note where each target's main was, so a
        // merge that lands while this run waits for the lock is not overwritten by old code.
        let mut mains_seen = BTreeMap::new();
        for t in &targets {
            let main = if t == &dep.id {
                loaded.metadata.current_snapshot().map(|s| s.snapshot_id)
            } else {
                match ctx.rest.load_table_fqn(t).await {
                    Ok(l) => l.metadata.current_snapshot().map(|s| s.snapshot_id),
                    Err(_) => None,
                }
            };
            mains_seen.insert(t.clone(), main);
        }
        let table_guard = lock_tables(ctx.rest.base_url(), &targets).await;
        if let Some(why) = changed_under_lock(ctx.rest, &targets, &mains_seen).await {
            drop(table_guard);
            out.skipped = true;
            out.errors.push(format!(
                "{primary}: not rebuilt: {why}; the next run builds its current code"
            ));
            continue;
        }
        // Same rule as the scheduler, under the lock: a table warned about an upstream change
        // that is now on main keeps its last good data until its fix merges or the notice is
        // resolved; otherwise it is built on exactly the inputs pinned here.
        let pins = match iceage_cicd::scheduler::pin_inputs_unless_waiting(
            &ctx.cicd(),
            &manifest,
            &targets,
        )
        .await
        {
            Ok(p) => p,
            Err(w) => {
                drop(table_guard);
                out.skipped = true;
                out.errors
                    .push(format!("{primary}: waiting for an upstream fix: {w}"));
                continue;
            }
        };
        let res = rebuild_dependent(
            ctx, &lineage, &dep.id, &code, &manifest, &targets, &branch, pins,
        )
        .await;
        // Whatever happened, the temporary branch must not outlive the run.
        let bridge = CatalogBridge {
            catalog_id: ctx.catalog_id,
            rest: ctx.rest,
            router: ctx.router,
            sail: ctx.sail,
        };
        for t in &targets {
            let _ = bridge.drop_branch(t, &branch).await;
        }
        drop(table_guard);
        match res {
            Ok(Rebuild::Held) => {}
            Ok(Rebuild::SchemaBlocked(msg)) => {
                out.skipped = true;
                out.errors.push(format!("{primary}: {msg}"));
            }
            Ok(Rebuild::Uncountable(t, e)) => {
                // One view that cannot be counted does not stop the other dependents.
                let msg = redact_secrets(&e.to_string());
                tracing::warn!(
                    "integration '{}': not rebuilding {}: {msg}",
                    integ.name,
                    dep.id
                );
                let _ = ctx.alerts.emit(NewAlert {
                    severity: AlertSeverity::Warning,
                    category: AlertCategory::Integration,
                    catalog_id: Some(ctx.catalog_id.to_string()),
                    asset_fqn: Some(t),
                    title: format!(
                        "Integration '{}' did not rebuild downstream view {}",
                        integ.name, dep.id
                    ),
                    message: msg,
                    details_json: serde_json::json!({
                        "integration_id": integ.id,
                        "view": dep.id,
                        "reason": "row count of the view's target is unknown",
                    }),
                });
            }
            Ok(Rebuild::Done) => {
                out.triggered.extend(targets.iter().cloned());
                job_state::record_success(&ctx.db, ctx.alerts, &build_job, |streak| NewAlert {
                    severity: AlertSeverity::Info,
                    category: AlertCategory::Freshness,
                    catalog_id: Some(ctx.catalog_id.to_string()),
                    asset_fqn: Some(primary.clone()),
                    title: format!("Scheduled refresh recovered on {}", targets.join(", ")),
                    message: format!(
                        "Rebuilt after integration '{}' following {} failed attempt(s)",
                        integ.name, streak.failures
                    ),
                    details_json: serde_json::json!({ "integration_id": integ.id }),
                });
                job_state::clear_streak(
                    &ctx.db,
                    ctx.alerts,
                    &job_state::main_moved_job(ctx.catalog_id, &primary),
                );
                // Experimental, off unless ICEAGE_AUTO_BACKPORT=1.
                if iceage_cicd::channels::auto_backport_enabled() {
                    for r in ChannelEngine::new(ctx.db.clone())
                        .auto_backport_after_merge(
                            ctx.rest,
                            ctx.router,
                            ctx.sail,
                            ctx.alerts,
                            ctx.catalog_id,
                            &targets,
                            "integration",
                            "scheduler",
                        )
                        .await
                    {
                        if let Err(e) = r {
                            out.errors.push(format!("auto-backport {e}"));
                        }
                    }
                }
            }
            Err(e) => {
                out.failed = true;
                let msg = redact_secrets(&e.to_string());
                out.errors.push(format!("{primary}: {msg}"));
                // A post-merge rule failure already rolled back, held and alerted; a refused
                // fast-forward means main moved and the scheduler retries. Count other failures
                // in the table's streak: one alert per streak, then backoff.
                let counts =
                    !matches!(e, IceAgeError::HookFailed { .. } | IceAgeError::Conflict(_));
                if counts {
                    job_state::record_failure(
                        &ctx.db,
                        ctx.alerts,
                        &build_job,
                        Utc::now(),
                        &msg,
                        true,
                        |_| NewAlert {
                            severity: AlertSeverity::Warning,
                            category: AlertCategory::Freshness,
                            catalog_id: Some(ctx.catalog_id.to_string()),
                            asset_fqn: Some(primary.clone()),
                            title: format!("Scheduled refresh failed on {}", targets.join(", ")),
                            message: msg.clone(),
                            details_json: serde_json::json!({
                                "reason": format!("downstream of integration '{}'", integ.name),
                                "integration_id": integ.id,
                            }),
                        },
                    );
                }
            }
        }
    }

    out
}

/// What [`rebuild_dependent`] did when it did not fail.
enum Rebuild {
    /// A target is on hold: nothing done.
    Held,
    /// The base rows of this target cannot be counted exactly, so the row-delta guardrail would
    /// see a guess: nothing done.
    Uncountable(String, IceAgeError),
    /// The build would publish a schema change nobody reviewed: not merged, target held.
    SchemaBlocked(String),
    /// Built, checked and merged.
    Done,
}

impl IntegrationExecContext<'_> {
    fn cicd(&self) -> iceage_cicd::pr::CicdContext<'_> {
        iceage_cicd::pr::CicdContext {
            db: self.db.clone(),
            catalog_id: self.catalog_id,
            rest: self.rest,
            router: self.router,
            sail: self.sail,
            keyring: self.keyring,
            plugins: self.plugins.clone(),
            alerts: self.alerts,
            hooks: self.hooks,
            workflows: self.workflows,
            polyglot: self.polyglot.clone(),
        }
    }
}

/// Build one dependent on `branch`, run its workflows, fast-forward `main`, then its post-merge
/// rules. Returns [`Rebuild::Held`] or [`Rebuild::Uncountable`] when nothing was done. The caller
/// drops `branch` whatever this returns.
#[allow(clippy::too_many_arguments)]
async fn rebuild_dependent(
    ctx: &IntegrationExecContext<'_>,
    lineage: &LineageGraph,
    dep_id: &str,
    code: &AttachedCode,
    manifest: &Manifest,
    targets: &[String],
    branch: &str,
    pins: BTreeMap<String, i64>,
) -> Result<Rebuild> {
    let mut base_snapshots = BTreeMap::new();
    let mut base_rows = BTreeMap::new();
    let mut uncountable = None;
    for t in targets {
        if let Ok(tl) = ctx.rest.load_table_fqn(t).await {
            if tl.metadata.is_held() {
                return Ok(Rebuild::Held);
            }
            if let Some(snap) = tl.metadata.current_snapshot() {
                base_snapshots.insert(t.clone(), snap.snapshot_id);
                // Exact rows, or this view is not rebuilt: workflow guardrails never see a
                // guessed base.
                match exact_live_rows(ctx.router, ctx.sail, t, &tl.metadata, snap).await {
                    Ok(cnt) => {
                        base_rows.insert(t.clone(), cnt);
                    }
                    Err(e) => {
                        // Keep looping: a later target may be on hold, which wins.
                        if uncountable.is_none() {
                            uncountable = Some((t.clone(), e));
                        }
                    }
                }
            }
        }
    }
    if let Some((t, e)) = uncountable {
        return Ok(Rebuild::Uncountable(t, e));
    }

    let keep = ["sha256", "version", "kind", "signer", "signature"];
    let mut signed_only = BTreeMap::new();
    for k in keep {
        if let Some(v) = code.properties.get(k) {
            signed_only.insert(k.to_string(), v.clone());
        }
    }

    let build_res = execute_bundle_on_branch(
        &ExecContext {
            catalog_id: ctx.catalog_id,
            rest: ctx.rest,
            router: ctx.router,
            sail: ctx.sail,
            keyring: ctx.keyring,
            plugins: ctx.plugins.clone(),
        },
        &code.payload,
        &signed_only,
        None,
        &BuildBranchOptions {
            branch: branch.to_string(),
            run_id: None,
            require_active_signer: false,
            polyglot: ctx.polyglot.clone(),
            fuel: None,
            fail_on_gate: true,
            pins_override: Some(pins),
        },
    )
    .await?;

    let mut wf_ctx = WorkflowBundleContext {
        catalog_id: ctx.catalog_id,
        branch: branch.to_string(),
        pr_id: None,
        payload: &code.payload,
        signed_props: &signed_only,
        rest: ctx.rest,
        router: ctx.router,
        sail: ctx.sail,
        keyring: ctx.keyring,
        plugins: ctx.plugins.clone(),
        lineage: Some(lineage),
        approvals: vec![],
        branch_created_at: Utc::now(),
        precomputed_build: Some(build_res.clone()),
        base_snapshots: base_snapshots
            .iter()
            .map(|(k, v)| (k.clone(), Some(*v)))
            .collect(),
        base_rows,
        polyglot: ctx.polyglot.clone(),
        author: None,
        diff_against: BTreeMap::new(),
        weakened_checks: BTreeMap::new(),
    };
    let _ = ctx
        .workflows
        .trigger_matching("integration", Some(dep_id), &mut wf_ctx)
        .await?;

    let bridge = CatalogBridge {
        catalog_id: ctx.catalog_id,
        rest: ctx.rest,
        router: ctx.router,
        sail: ctx.sail,
    };
    let mut head_snapshots = BTreeMap::new();
    for o in &build_res.outputs {
        head_snapshots.insert(o.target.clone(), o.snapshot_id);
    }
    // Like a scheduled rebuild, a rebuild after an integration sync must not publish a schema
    // change nobody reviewed.
    let mut gate_errors = Vec::new();
    if let Some(msg) = iceage_cicd::scheduler::schema_gate(
        &ctx.cicd(),
        &bridge,
        targets,
        branch,
        &base_snapshots,
        &head_snapshots,
        "integration",
        &mut gate_errors,
    )
    .await
    {
        let mut m = msg;
        if !gate_errors.is_empty() {
            m = format!("{m} ({})", gate_errors.join("; "));
        }
        return Ok(Rebuild::SchemaBlocked(m));
    }
    for t in targets {
        let expected_base = base_snapshots.get(t).copied();
        match head_snapshots.get(t) {
            Some(head) => {
                bridge
                    .fast_forward_reviewed(t, branch, expected_base, *head)
                    .await?
            }
            None => bridge.fast_forward_branch(t, branch, expected_base).await?,
        }
    }

    if !manifest.after.is_empty() {
        let post_ctx = HookContext {
            context_id: &build_res.run_id,
            catalog_id: ctx.catalog_id,
            targets,
            branch: Some("main"),
            sail: ctx.sail,
            plugins: ctx.plugins.clone(),
        };
        ctx.hooks
            .run_post_merge_and_enforce(
                &post_ctx,
                ctx.rest,
                ctx.router,
                ctx.keyring,
                ctx.alerts,
                &base_snapshots,
                &head_snapshots,
                &manifest.after,
                false,
                &ctx.polyglot,
            )
            .await?;
    }
    Ok(Rebuild::Done)
}

async fn build_lineage_for_catalog(
    db: &StateDb,
    rest: &IcebergRestClient,
    router: &StorageRouter,
    catalog_id: &str,
) -> LineageGraph {
    let nss = rest.list_namespaces().await.unwrap_or_default();
    let mut table_inputs = Vec::new();
    for ns_parts in nss {
        let ns = ns_parts.join(".");
        let idents = rest.list_tables(&ns).await.unwrap_or_default();
        for ident in idents {
            let fqn = ident.fqn();
            if let Ok(loaded) = rest.load_table_fqn(&fqn).await {
                let manifest = match find_code(router, &loaded.metadata, None).await {
                    Ok(Ok(code)) => Bundle::unpack(&code.payload)
                        .ok()
                        .and_then(|b| b.manifest().ok()),
                    _ => None,
                };
                let held = loaded.metadata.is_held();
                table_inputs.push(LineageTableInput {
                    catalog_id: catalog_id.to_string(),
                    fqn,
                    location: loaded.metadata.location,
                    held,
                    is_view: false,
                    manifest,
                });
            }
        }
    }

    let integ_inputs: Vec<LineageIntegrationInput> = db
        .list_integrations()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| i.target_catalog_id == catalog_id)
        .map(|i| {
            let src = i
                .config_json
                .get("uri_prefix")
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

    LineageGraph::build(&table_inputs, &integ_inputs, &[])
}

// ---------------------------------------------------------------------------
// 1. Object Store Connector (Parquet, CSV, JSON/JSONL)
// ---------------------------------------------------------------------------

async fn fetch_object_store_connector(
    router: &StorageRouter,
    integ: &IntegrationRecord,
) -> Result<(Vec<RecordBatch>, String)> {
    let uri_prefix = integ
        .config_json
        .get("uri_prefix")
        .or_else(|| integ.config_json.get("uri"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            IceAgeError::InvalidInput(
                "object_store integration missing config_json.uri_prefix".into(),
            )
        })?;

    let glob_pattern = integ
        .config_json
        .get("glob")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let explicit_format = integ
        .config_json
        .get("format")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase());

    let has_header = integ
        .config_json
        .get("has_header")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let delimiter = integ
        .config_json
        .get("delimiter")
        .and_then(|v| v.as_str())
        .and_then(|s| s.bytes().next())
        .unwrap_or(b',');

    let mut uris = if uri_prefix.ends_with('/') {
        router.list_prefix(uri_prefix).await?
    } else {
        let listed = router.list_prefix(uri_prefix).await.unwrap_or_default();
        if listed.is_empty() && router.exists(uri_prefix).await.unwrap_or(false) {
            vec![uri_prefix.to_string()]
        } else {
            listed
        }
    };

    uris.sort();
    if let Some(pat) = glob_pattern {
        let regex = glob_to_regex(pat)?;
        uris.retain(|u| regex.is_match(u));
    }

    let mut all_batches = Vec::new();
    for uri in uris {
        let file_name = uri.rsplit('/').next().unwrap_or("");
        if file_name.is_empty() || file_name.starts_with('_') || file_name.starts_with('.') {
            continue;
        }
        let fmt = explicit_format
            .clone()
            .or_else(|| infer_format_from_uri(&uri))
            .ok_or_else(|| {
                IceAgeError::InvalidInput(format!(
                    "cannot infer object_store file format for {uri:?}; set config_json.format"
                ))
            })?;
        let bytes = router.get_bytes(&uri).await?;
        let mut batches = parse_object_bytes(&bytes, &fmt, has_header, delimiter)?;
        all_batches.append(&mut batches);
    }

    if all_batches.len() > 1 {
        let target_schema = all_batches[0].schema();
        all_batches = align_batches_to_schema(&all_batches, target_schema)?;
    }

    Ok((all_batches, uri_prefix.to_string()))
}

fn infer_format_from_uri(uri: &str) -> Option<String> {
    let lower = uri.to_ascii_lowercase();
    if lower.ends_with(".parquet") || lower.ends_with(".pq") {
        Some("parquet".to_string())
    } else if lower.ends_with(".csv") {
        Some("csv".to_string())
    } else if lower.ends_with(".jsonl") || lower.ends_with(".ndjson") {
        Some("jsonl".to_string())
    } else if lower.ends_with(".json") {
        Some("json".to_string())
    } else {
        None
    }
}

fn glob_to_regex(pat: &str) -> Result<regex::Regex> {
    let mut re = String::from("^.*");
    for ch in pat.chars() {
        match ch {
            '*' => re.push_str(".*"),
            '?' => re.push('.'),
            '.' | '+' | '(' | ')' | '|' | '^' | '$' | '[' | ']' | '{' | '}' | '\\' => {
                re.push('\\');
                re.push(ch);
            }
            c => re.push(c),
        }
    }
    re.push('$');
    regex::Regex::new(&re)
        .map_err(|e| IceAgeError::InvalidInput(format!("invalid glob pattern {pat:?}: {e}")))
}

pub fn parse_object_bytes(
    bytes: &Bytes,
    format: &str,
    has_header: bool,
    delimiter: u8,
) -> Result<Vec<RecordBatch>> {
    match format {
        "parquet" => {
            let builder = ParquetRecordBatchReaderBuilder::try_new(bytes.clone())
                .map_err(|e| IceAgeError::Storage(format!("Parquet decode failed: {e}")))?;
            let reader = builder
                .build()
                .map_err(|e| IceAgeError::Storage(format!("Parquet reader build failed: {e}")))?;
            let mut out = Vec::new();
            for b in reader {
                out.push(b.map_err(|e| IceAgeError::Storage(format!("Parquet batch error: {e}")))?);
            }
            Ok(out)
        }
        "csv" => {
            let fmt = arrow::csv::reader::Format::default()
                .with_header(has_header)
                .with_delimiter(delimiter);
            let (schema, _) = fmt
                .infer_schema(Cursor::new(bytes.as_ref()), Some(1000))
                .map_err(|e| IceAgeError::Storage(format!("CSV schema inference failed: {e}")))?;
            let reader = arrow::csv::ReaderBuilder::new(Arc::new(schema))
                .with_format(fmt)
                .build(Cursor::new(bytes.as_ref()))
                .map_err(|e| IceAgeError::Storage(format!("CSV reader init failed: {e}")))?;
            let mut out = Vec::new();
            for b in reader {
                out.push(b.map_err(|e| IceAgeError::Storage(format!("CSV batch error: {e}")))?);
            }
            Ok(out)
        }
        "json" | "jsonl" => {
            let trimmed = std::str::from_utf8(bytes.as_ref())
                .map_err(|e| IceAgeError::Storage(format!("JSON is not UTF-8: {e}")))?
                .trim();
            if trimmed.is_empty() {
                return Ok(Vec::new());
            }
            if trimmed.starts_with('[') {
                let val: serde_json::Value = serde_json::from_str(trimmed)
                    .map_err(|e| IceAgeError::Storage(format!("invalid JSON array: {e}")))?;
                let rows = extract_json_object_rows(&val, None)?;
                if rows.is_empty() {
                    return Ok(Vec::new());
                }
                return Ok(vec![json_rows_to_record_batch(&rows)?]);
            }

            let mut cursor = Cursor::new(bytes.as_ref());
            let (schema, _) =
                arrow::json::reader::infer_json_schema_from_seekable(&mut cursor, Some(1000))
                    .map_err(|e| {
                        IceAgeError::Storage(format!("JSONL schema inference failed: {e}"))
                    })?;
            cursor.set_position(0);
            let reader = arrow::json::ReaderBuilder::new(Arc::new(schema))
                .build(cursor)
                .map_err(|e| IceAgeError::Storage(format!("JSONL reader init failed: {e}")))?;
            let mut out = Vec::new();
            for b in reader {
                out.push(b.map_err(|e| IceAgeError::Storage(format!("JSONL batch error: {e}")))?);
            }
            Ok(out)
        }
        other => Err(IceAgeError::InvalidInput(format!(
            "unsupported object_store format {other:?} (expected parquet|csv|json|jsonl)"
        ))),
    }
}

// ---------------------------------------------------------------------------
// 2. PostgreSQL Connector (`tokio-postgres`)
// ---------------------------------------------------------------------------

pub fn build_readonly_sql(config: &serde_json::Value) -> Result<(String, String)> {
    if let Some(table) = config
        .get("table")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        validate_identifier(table, true)?;
        return Ok((format!("SELECT * FROM {table}"), table.to_string()));
    }
    let query = config
        .get("query")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            IceAgeError::InvalidInput(
                "DB integration requires config_json.table or config_json.query".into(),
            )
        })?;

    let stripped = query.trim_end_matches(';').trim();
    if stripped.contains(';') {
        return Err(IceAgeError::Security(
            "multi-statement SQL query is forbidden in DB connector".into(),
        ));
    }
    let upper = stripped.to_ascii_uppercase();
    if !(upper.starts_with("SELECT ") || upper.starts_with("WITH ")) {
        return Err(IceAgeError::Security(
            "DB connector query must be a read-only SELECT or WITH statement".into(),
        ));
    }
    Ok((
        format!("SELECT * FROM ({stripped}) AS iceage_src"),
        "query".to_string(),
    ))
}

pub fn build_postgres_conn_str(
    config: &serde_json::Value,
    creds: &serde_json::Value,
) -> Result<String> {
    if let Some(url) = config
        .get("connection_url")
        .or_else(|| creds.get("connection_url"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(url.to_string());
    }
    let host = config
        .get("host")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            IceAgeError::InvalidInput("postgres integration missing host or connection_url".into())
        })?;
    let port = config.get("port").and_then(|v| v.as_u64()).unwrap_or(5432);
    let db = config
        .get("database")
        .and_then(|v| v.as_str())
        .unwrap_or("postgres");
    let user = config
        .get("user")
        .or_else(|| creds.get("user"))
        .and_then(|v| v.as_str())
        .unwrap_or("postgres");
    let password = creds
        .get("password")
        .or_else(|| config.get("password"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let sslmode = config
        .get("sslmode")
        .and_then(|v| v.as_str())
        .unwrap_or("disable");
    // libpq key=value DSN: every value is single-quoted, with `\` and `'` backslash-escaped, so a
    // value can't end early or inject extra keywords.
    Ok(format!(
        "host={} port={port} dbname={} user={} password={} sslmode={}",
        libpq_quote(host),
        libpq_quote(db),
        libpq_quote(user),
        libpq_quote(password),
        libpq_quote(sslmode),
    ))
}

fn libpq_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for c in value.chars() {
        if c == '\\' || c == '\'' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('\'');
    out
}

pub fn pg_type_to_arrow(pg_ty: &PgType) -> DataType {
    match *pg_ty {
        PgType::BOOL => DataType::Boolean,
        PgType::INT2 => DataType::Int16,
        PgType::INT4 => DataType::Int32,
        PgType::INT8 | PgType::OID => DataType::Int64,
        PgType::FLOAT4 => DataType::Float32,
        PgType::FLOAT8 => DataType::Float64,
        PgType::BYTEA => DataType::Binary,
        PgType::DATE => DataType::Date32,
        PgType::TIMESTAMP => DataType::Timestamp(TimeUnit::Microsecond, None),
        PgType::TIMESTAMPTZ => DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into())),
        _ => DataType::Utf8,
    }
}

pub fn naive_date_to_arrow_days(d: NaiveDate) -> i32 {
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
    (d - epoch).num_days() as i32
}

pub fn naive_datetime_to_arrow_micros(ndt: NaiveDateTime) -> i64 {
    ndt.and_utc().timestamp_micros()
}

pub fn utc_datetime_to_arrow_micros(dt: DateTime<Utc>) -> i64 {
    dt.timestamp_micros()
}

async fn fetch_postgres_connector(integ: &IntegrationRecord) -> Result<(Vec<RecordBatch>, String)> {
    let conn_str = build_postgres_conn_str(&integ.config_json, &integ.credentials_json)?;
    let (sql, label) = build_readonly_sql(&integ.config_json)?;

    let (client, connection) = tokio_postgres::connect(&conn_str, NoTls)
        .await
        .map_err(|e| {
            IceAgeError::Storage(redact_secrets(&format!("Postgres connect failed: {e}")))
        })?;

    tokio::spawn(async move {
        if let Err(e) = connection.await {
            tracing::warn!(
                "postgres connection error: {}",
                redact_secrets(&e.to_string())
            );
        }
    });

    let rows = client.query(&sql, &[]).await.map_err(|e| {
        IceAgeError::Storage(redact_secrets(&format!("Postgres query failed: {e}")))
    })?;

    if rows.is_empty() {
        return Ok((Vec::new(), format!("postgres://{label}")));
    }

    let cols = rows[0].columns();
    let fields: Vec<Field> = cols
        .iter()
        .map(|c| Field::new(c.name(), pg_type_to_arrow(c.type_()), true))
        .collect();
    let schema = Arc::new(ArrowSchema::new(fields));
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(cols.len());

    for (idx, col) in cols.iter().enumerate() {
        let dt = pg_type_to_arrow(col.type_());
        let arr: ArrayRef = match dt {
            DataType::Boolean => {
                let mut b = BooleanBuilder::new();
                for r in &rows {
                    b.append_option(r.try_get::<_, Option<bool>>(idx).ok().flatten());
                }
                Arc::new(b.finish())
            }
            DataType::Int16 => {
                let mut b = Int16Builder::new();
                for r in &rows {
                    b.append_option(r.try_get::<_, Option<i16>>(idx).ok().flatten());
                }
                Arc::new(b.finish())
            }
            DataType::Int32 => {
                let mut b = Int32Builder::new();
                for r in &rows {
                    b.append_option(r.try_get::<_, Option<i32>>(idx).ok().flatten());
                }
                Arc::new(b.finish())
            }
            DataType::Int64 => {
                let mut b = Int64Builder::new();
                for r in &rows {
                    b.append_option(r.try_get::<_, Option<i64>>(idx).ok().flatten());
                }
                Arc::new(b.finish())
            }
            DataType::Float32 => {
                let mut b = Float32Builder::new();
                for r in &rows {
                    b.append_option(r.try_get::<_, Option<f32>>(idx).ok().flatten());
                }
                Arc::new(b.finish())
            }
            DataType::Float64 => {
                let mut b = Float64Builder::new();
                for r in &rows {
                    b.append_option(r.try_get::<_, Option<f64>>(idx).ok().flatten());
                }
                Arc::new(b.finish())
            }
            DataType::Binary => {
                let mut b = BinaryBuilder::new();
                for r in &rows {
                    match r.try_get::<_, Option<Vec<u8>>>(idx).ok().flatten() {
                        Some(v) => b.append_value(v),
                        None => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Date32 => {
                let mut b = Date32Builder::new();
                for r in &rows {
                    b.append_option(
                        r.try_get::<_, Option<NaiveDate>>(idx)
                            .ok()
                            .flatten()
                            .map(naive_date_to_arrow_days),
                    );
                }
                Arc::new(b.finish())
            }
            DataType::Timestamp(_, tz) => {
                let mut b = TimestampMicrosecondBuilder::new();
                for r in &rows {
                    if tz.is_some() {
                        b.append_option(
                            r.try_get::<_, Option<DateTime<Utc>>>(idx)
                                .ok()
                                .flatten()
                                .map(utc_datetime_to_arrow_micros),
                        );
                    } else {
                        b.append_option(
                            r.try_get::<_, Option<NaiveDateTime>>(idx)
                                .ok()
                                .flatten()
                                .map(naive_datetime_to_arrow_micros),
                        );
                    }
                }
                let finished = b.finish();
                if tz.is_some() {
                    Arc::new(finished.with_timezone("UTC"))
                } else {
                    Arc::new(finished)
                }
            }
            _ => {
                let mut b = StringBuilder::new();
                for r in &rows {
                    if let Ok(v) = r.try_get::<_, Option<String>>(idx) {
                        b.append_option(v);
                    } else if let Ok(v) = r.try_get::<_, Option<i64>>(idx) {
                        b.append_option(v.map(|n| n.to_string()));
                    } else if let Ok(v) = r.try_get::<_, Option<i32>>(idx) {
                        b.append_option(v.map(|n| n.to_string()));
                    } else if let Ok(v) = r.try_get::<_, Option<f64>>(idx) {
                        b.append_option(v.map(|n| n.to_string()));
                    } else if let Ok(v) = r.try_get::<_, Option<bool>>(idx) {
                        b.append_option(v.map(|v| v.to_string()));
                    } else {
                        b.append_null();
                    }
                }
                Arc::new(b.finish())
            }
        };
        arrays.push(arr);
    }

    let batch = RecordBatch::try_new(schema, arrays)
        .map_err(|e| IceAgeError::Storage(format!("Postgres RecordBatch build failed: {e}")))?;
    Ok((vec![batch], format!("postgres://{label}")))
}

// ---------------------------------------------------------------------------
// 3. MySQL Connector (`mysql_async`)
// ---------------------------------------------------------------------------

pub fn build_mysql_url(config: &serde_json::Value, creds: &serde_json::Value) -> Result<String> {
    if let Some(url) = config
        .get("connection_url")
        .or_else(|| creds.get("connection_url"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(url.to_string());
    }
    let host = config
        .get("host")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            IceAgeError::InvalidInput("mysql integration missing host or connection_url".into())
        })?;
    let port = config.get("port").and_then(|v| v.as_u64()).unwrap_or(3306);
    let db = config
        .get("database")
        .and_then(|v| v.as_str())
        .unwrap_or("mysql");
    let user = config
        .get("user")
        .or_else(|| creds.get("user"))
        .and_then(|v| v.as_str())
        .unwrap_or("root");
    let password = creds
        .get("password")
        .or_else(|| config.get("password"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    // Build through `Url` so user, password and database are percent-encoded and can't change
    // the host or truncate the URL.
    let invalid =
        |what: &str| IceAgeError::InvalidInput(format!("mysql integration has invalid {what}"));
    let mut url = Url::parse("mysql://placeholder/").map_err(|_| invalid("host"))?;
    url.set_host(Some(host)).map_err(|_| invalid("host"))?;
    url.set_port(Some(u16::try_from(port).map_err(|_| invalid("port"))?))
        .map_err(|_| invalid("port"))?;
    // `Url` leaves `%` alone in userinfo, so escape it first or "%41" would decode to "A".
    url.set_username(&user.replace('%', "%25"))
        .map_err(|_| invalid("user"))?;
    if !password.is_empty() {
        url.set_password(Some(&password.replace('%', "%25")))
            .map_err(|_| invalid("password"))?;
    }
    url.path_segments_mut()
        .map_err(|_| invalid("database"))?
        .clear()
        .push(db);
    Ok(url.to_string())
}

pub fn mysql_type_to_arrow(col_ty: mysql_async::consts::ColumnType) -> DataType {
    use mysql_async::consts::ColumnType as CT;
    match col_ty {
        CT::MYSQL_TYPE_BIT => DataType::Boolean,
        CT::MYSQL_TYPE_TINY | CT::MYSQL_TYPE_SHORT | CT::MYSQL_TYPE_YEAR => DataType::Int32,
        CT::MYSQL_TYPE_LONG | CT::MYSQL_TYPE_INT24 | CT::MYSQL_TYPE_LONGLONG => DataType::Int64,
        CT::MYSQL_TYPE_FLOAT => DataType::Float32,
        CT::MYSQL_TYPE_DOUBLE => DataType::Float64,
        CT::MYSQL_TYPE_DATE => DataType::Date32,
        CT::MYSQL_TYPE_DATETIME | CT::MYSQL_TYPE_TIMESTAMP => {
            DataType::Timestamp(TimeUnit::Microsecond, None)
        }
        CT::MYSQL_TYPE_BLOB
        | CT::MYSQL_TYPE_TINY_BLOB
        | CT::MYSQL_TYPE_MEDIUM_BLOB
        | CT::MYSQL_TYPE_LONG_BLOB => DataType::Binary,
        _ => DataType::Utf8,
    }
}

pub fn mysql_rows_to_record_batch(
    col_specs: &[(String, mysql_async::consts::ColumnType)],
    rows: &[Vec<mysql_async::Value>],
) -> Result<RecordBatch> {
    let fields: Vec<Field> = col_specs
        .iter()
        .map(|(name, ty)| Field::new(name, mysql_type_to_arrow(*ty), true))
        .collect();
    let schema = Arc::new(ArrowSchema::new(fields));
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(col_specs.len());

    for (idx, (_, col_ty)) in col_specs.iter().enumerate() {
        let dt = mysql_type_to_arrow(*col_ty);
        let arr: ArrayRef = match dt {
            DataType::Boolean => {
                let mut b = BooleanBuilder::new();
                for row in rows {
                    match row.get(idx) {
                        Some(mysql_async::Value::Int(v)) => b.append_value(*v != 0),
                        Some(mysql_async::Value::UInt(v)) => b.append_value(*v != 0),
                        Some(mysql_async::Value::Bytes(bs)) => {
                            b.append_value(bs.first().copied().unwrap_or(0) != 0);
                        }
                        _ => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Int32 => {
                let mut b = Int32Builder::new();
                for row in rows {
                    match row.get(idx) {
                        Some(mysql_async::Value::Int(v)) => b.append_value(*v as i32),
                        Some(mysql_async::Value::UInt(v)) => b.append_value(*v as i32),
                        Some(mysql_async::Value::Bytes(bs)) => {
                            if let Ok(n) = String::from_utf8_lossy(bs).parse::<i32>() {
                                b.append_value(n);
                            } else {
                                b.append_null();
                            }
                        }
                        _ => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Int64 => {
                let mut b = Int64Builder::new();
                for row in rows {
                    match row.get(idx) {
                        Some(mysql_async::Value::Int(v)) => b.append_value(*v),
                        Some(mysql_async::Value::UInt(v)) => b.append_value(*v as i64),
                        Some(mysql_async::Value::Bytes(bs)) => {
                            if let Ok(n) = String::from_utf8_lossy(bs).parse::<i64>() {
                                b.append_value(n);
                            } else {
                                b.append_null();
                            }
                        }
                        _ => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Float32 => {
                let mut b = Float32Builder::new();
                for row in rows {
                    match row.get(idx) {
                        Some(mysql_async::Value::Float(v)) => b.append_value(*v),
                        Some(mysql_async::Value::Double(v)) => b.append_value(*v as f32),
                        Some(mysql_async::Value::Bytes(bs)) => {
                            if let Ok(n) = String::from_utf8_lossy(bs).parse::<f32>() {
                                b.append_value(n);
                            } else {
                                b.append_null();
                            }
                        }
                        _ => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Float64 => {
                let mut b = Float64Builder::new();
                for row in rows {
                    match row.get(idx) {
                        Some(mysql_async::Value::Double(v)) => b.append_value(*v),
                        Some(mysql_async::Value::Float(v)) => b.append_value(*v as f64),
                        Some(mysql_async::Value::Int(v)) => b.append_value(*v as f64),
                        Some(mysql_async::Value::UInt(v)) => b.append_value(*v as f64),
                        Some(mysql_async::Value::Bytes(bs)) => {
                            if let Ok(n) = String::from_utf8_lossy(bs).parse::<f64>() {
                                b.append_value(n);
                            } else {
                                b.append_null();
                            }
                        }
                        _ => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Date32 => {
                let mut b = Date32Builder::new();
                let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
                for row in rows {
                    match row.get(idx) {
                        Some(mysql_async::Value::Date(y, m, d, _, _, _, _)) => {
                            if let Some(nd) =
                                NaiveDate::from_ymd_opt(*y as i32, *m as u32, *d as u32)
                            {
                                b.append_value((nd - epoch).num_days() as i32);
                            } else {
                                b.append_null();
                            }
                        }
                        _ => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Timestamp(_, _) => {
                let mut b = TimestampMicrosecondBuilder::new();
                for row in rows {
                    match row.get(idx) {
                        Some(mysql_async::Value::Date(y, m, d, h, min, s, us)) => {
                            if let Some(nd) =
                                NaiveDate::from_ymd_opt(*y as i32, *m as u32, *d as u32)
                            {
                                if let Some(ndt) =
                                    nd.and_hms_micro_opt(*h as u32, *min as u32, *s as u32, *us)
                                {
                                    b.append_value(ndt.and_utc().timestamp_micros());
                                    continue;
                                }
                            }
                            b.append_null();
                        }
                        _ => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Binary => {
                let mut b = BinaryBuilder::new();
                for row in rows {
                    match row.get(idx) {
                        Some(mysql_async::Value::Bytes(bs)) => b.append_value(bs),
                        _ => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
            _ => {
                let mut b = StringBuilder::new();
                for row in rows {
                    match row.get(idx) {
                        None | Some(mysql_async::Value::NULL) => b.append_null(),
                        Some(mysql_async::Value::Bytes(bs)) => {
                            b.append_value(String::from_utf8_lossy(bs).as_ref());
                        }
                        Some(mysql_async::Value::Int(v)) => b.append_value(v.to_string()),
                        Some(mysql_async::Value::UInt(v)) => b.append_value(v.to_string()),
                        Some(mysql_async::Value::Float(v)) => b.append_value(v.to_string()),
                        Some(mysql_async::Value::Double(v)) => b.append_value(v.to_string()),
                        Some(mysql_async::Value::Date(y, m, d, h, min, s, _)) => {
                            b.append_value(format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{s:02}"));
                        }
                        Some(mysql_async::Value::Time(neg, d, h, m, s, _)) => {
                            let sign = if *neg { "-" } else { "" };
                            b.append_value(format!("{sign}{d}d {h:02}:{m:02}:{s:02}"));
                        }
                    }
                }
                Arc::new(b.finish())
            }
        };
        arrays.push(arr);
    }

    RecordBatch::try_new(schema, arrays)
        .map_err(|e| IceAgeError::Storage(format!("MySQL RecordBatch build failed: {e}")))
}

async fn fetch_mysql_connector(integ: &IntegrationRecord) -> Result<(Vec<RecordBatch>, String)> {
    let url = build_mysql_url(&integ.config_json, &integ.credentials_json)?;
    let (sql, label) = build_readonly_sql(&integ.config_json)?;

    let pool = mysql_async::Pool::new(url.as_str());
    let mut conn = pool
        .get_conn()
        .await
        .map_err(|e| IceAgeError::Storage(redact_secrets(&format!("MySQL connect failed: {e}"))))?;

    let result: Vec<mysql_async::Row> = conn
        .query(&sql)
        .await
        .map_err(|e| IceAgeError::Storage(redact_secrets(&format!("MySQL query failed: {e}"))))?;

    drop(conn);
    let _ = pool.disconnect().await;

    if result.is_empty() {
        return Ok((Vec::new(), format!("mysql://{label}")));
    }

    let col_specs: Vec<(String, mysql_async::consts::ColumnType)> = result[0]
        .columns_ref()
        .iter()
        .map(|c| (c.name_str().into_owned(), c.column_type()))
        .collect();
    let raw_rows: Vec<Vec<mysql_async::Value>> = result
        .into_iter()
        .map(|r| {
            r.unwrap_raw()
                .into_iter()
                .map(|opt| opt.unwrap_or(mysql_async::Value::NULL))
                .collect()
        })
        .collect();

    let batch = mysql_rows_to_record_batch(&col_specs, &raw_rows)?;
    Ok((vec![batch], format!("mysql://{label}")))
}

// ---------------------------------------------------------------------------
// 4. HTTP / REST API Connector (`reqwest`)
// ---------------------------------------------------------------------------

async fn fetch_http_api_connector(integ: &IntegrationRecord) -> Result<(Vec<RecordBatch>, String)> {
    let base_url = integ
        .config_json
        .get("url")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .ok_or_else(|| {
            IceAgeError::InvalidInput(
                "http_api integration missing valid http(s) config_json.url".into(),
            )
        })?;

    let method = match integ
        .config_json
        .get("method")
        .and_then(|v| v.as_str())
        .unwrap_or("GET")
        .to_ascii_uppercase()
        .as_str()
    {
        "GET" => Method::GET,
        "POST" => Method::POST,
        other => {
            return Err(IceAgeError::InvalidInput(format!(
                "unsupported http_api method {other:?}"
            )));
        }
    };

    let json_pointer = integ
        .config_json
        .get("json_pointer")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let pagination_mode = integ
        .config_json
        .get("pagination")
        .and_then(|v| v.as_str())
        .unwrap_or("none");
    let next_url_pointer = integ
        .config_json
        .get("next_url_pointer")
        .and_then(|v| v.as_str())
        .unwrap_or("/next");
    let page_param = integ
        .config_json
        .get("page_param")
        .and_then(|v| v.as_str())
        .unwrap_or("page");
    let max_pages = integ
        .config_json
        .get("max_pages")
        .and_then(|v| v.as_u64())
        .unwrap_or(10)
        .clamp(1, MAX_HTTP_PAGES as u64) as usize;

    let client = Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| IceAgeError::Http(e.to_string()))?;

    let mut all_rows: Vec<serde_json::Map<String, serde_json::Value>> = Vec::new();
    let mut current_url = Some(base_url.to_string());
    let mut page_num = 1usize;

    while let Some(url_str) = current_url.take() {
        let request_url = if pagination_mode == "page_param" {
            let mut u = Url::parse(&url_str)
                .map_err(|e| IceAgeError::InvalidInput(format!("invalid url {url_str:?}: {e}")))?;
            u.query_pairs_mut()
                .append_pair(page_param, &page_num.to_string());
            u.to_string()
        } else {
            url_str
        };

        let mut req = client.request(method.clone(), &request_url);
        if let Some(headers) = integ.config_json.get("headers").and_then(|v| v.as_object()) {
            for (k, v) in headers {
                if let Some(val) = v.as_str() {
                    req = req.header(k, val);
                }
            }
        }
        req = apply_http_auth(req, &integ.config_json, &integ.credentials_json)?;
        if method == Method::POST {
            if let Some(body) = integ.config_json.get("body") {
                req = req.json(body);
            }
        }

        let resp = req
            .send()
            .await
            .map_err(|e| IceAgeError::Http(redact_secrets(&e.to_string())))?;
        let status = resp.status();
        let body_text = resp
            .text()
            .await
            .map_err(|e| IceAgeError::Http(redact_secrets(&e.to_string())))?;
        if !status.is_success() {
            return Err(IceAgeError::Http(redact_secrets(&format!(
                "http_api returned HTTP {}: {}",
                status.as_u16(),
                body_text.chars().take(400).collect::<String>()
            ))));
        }

        let payload: serde_json::Value = serde_json::from_str(&body_text)
            .map_err(|e| IceAgeError::Http(format!("http_api response is not valid JSON: {e}")))?;
        let page_rows = extract_json_object_rows(&payload, json_pointer)?;
        let fetched_count = page_rows.len();
        all_rows.extend(page_rows);

        if page_num >= max_pages {
            break;
        }
        match pagination_mode {
            "next_url_pointer" => {
                if let Some(next_u) = payload
                    .pointer(next_url_pointer)
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    let resolved =
                        if next_u.starts_with("http://") || next_u.starts_with("https://") {
                            next_u.to_string()
                        } else {
                            Url::parse(base_url)
                                .and_then(|b| b.join(next_u))
                                .map(|u| u.to_string())
                                .map_err(|e| {
                                    IceAgeError::Http(format!("invalid next url {next_u:?}: {e}"))
                                })?
                        };
                    current_url = Some(resolved);
                    page_num += 1;
                }
            }
            "page_param" if fetched_count > 0 => {
                page_num += 1;
                current_url = Some(base_url.to_string());
            }
            _ => {}
        }
    }

    if all_rows.is_empty() {
        return Ok((Vec::new(), base_url.to_string()));
    }
    let batch = json_rows_to_record_batch(&all_rows)?;
    Ok((vec![batch], base_url.to_string()))
}

fn apply_http_auth(
    mut req: reqwest::RequestBuilder,
    config: &serde_json::Value,
    creds: &serde_json::Value,
) -> Result<reqwest::RequestBuilder> {
    let auth_type = config
        .get("auth_type")
        .or_else(|| config.get("auth"))
        .and_then(|v| v.as_str())
        .unwrap_or("none");
    match auth_type {
        "" | "none" => Ok(req),
        "bearer" => {
            let token = creds
                .get("token")
                .or_else(|| creds.get("bearer_token"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    IceAgeError::InvalidInput("bearer auth missing credentials_json.token".into())
                })?;
            req = req.bearer_auth(token);
            Ok(req)
        }
        "api_key" => {
            let header_name = config
                .get("api_key_header")
                .and_then(|v| v.as_str())
                .unwrap_or("X-API-Key");
            let key = creds
                .get("api_key")
                .or_else(|| creds.get("token"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    IceAgeError::InvalidInput(
                        "api_key auth missing credentials_json.api_key".into(),
                    )
                })?;
            req = req.header(header_name, key);
            Ok(req)
        }
        "basic" => {
            let user = creds
                .get("username")
                .or_else(|| config.get("username"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let pass = creds.get("password").and_then(|v| v.as_str());
            req = req.basic_auth(user, pass);
            Ok(req)
        }
        other => Err(IceAgeError::InvalidInput(format!(
            "unsupported http_api auth_type {other:?}"
        ))),
    }
}

pub fn extract_json_object_rows(
    root: &serde_json::Value,
    pointer: Option<&str>,
) -> Result<Vec<serde_json::Map<String, serde_json::Value>>> {
    let target = match pointer {
        Some(ptr) => root.pointer(ptr).ok_or_else(|| {
            IceAgeError::InvalidInput(format!("json_pointer {ptr:?} not found in JSON payload"))
        })?,
        None => root,
    };

    match target {
        serde_json::Value::Array(items) => {
            let mut rows = Vec::with_capacity(items.len());
            for item in items {
                let obj = item.as_object().ok_or_else(|| {
                    IceAgeError::InvalidInput("expected JSON array of objects".into())
                })?;
                rows.push(obj.clone());
            }
            Ok(rows)
        }
        serde_json::Value::Object(obj) => Ok(vec![obj.clone()]),
        serde_json::Value::Null => Ok(Vec::new()),
        other => Err(IceAgeError::InvalidInput(format!(
            "expected JSON array or object at pointer, got {other:?}"
        ))),
    }
}

pub fn json_rows_to_record_batch(
    rows: &[serde_json::Map<String, serde_json::Value>],
) -> Result<RecordBatch> {
    if rows.is_empty() {
        return Ok(RecordBatch::new_empty(Arc::new(ArrowSchema::empty())));
    }

    let mut col_types: BTreeMap<String, DataType> = BTreeMap::new();
    for row in rows {
        for (k, v) in row {
            let inferred = match v {
                serde_json::Value::Null => continue,
                serde_json::Value::Bool(_) => DataType::Boolean,
                serde_json::Value::Number(n) if n.is_i64() => DataType::Int64,
                serde_json::Value::Number(_) => DataType::Float64,
                _ => DataType::Utf8,
            };
            col_types
                .entry(k.clone())
                .and_modify(|existing| {
                    *existing = promote_arrow_type(existing, &inferred);
                })
                .or_insert(inferred);
        }
    }
    // Ensure columns that were null in every row still appear as Utf8
    for row in rows {
        for k in row.keys() {
            col_types.entry(k.clone()).or_insert(DataType::Utf8);
        }
    }

    let fields: Vec<Field> = col_types
        .iter()
        .map(|(name, dt)| Field::new(name, dt.clone(), true))
        .collect();
    let schema = Arc::new(ArrowSchema::new(fields.clone()));
    let mut cols: Vec<ArrayRef> = Vec::with_capacity(fields.len());

    for f in &fields {
        let name = f.name();
        let arr: ArrayRef = match f.data_type() {
            DataType::Boolean => {
                let mut b = BooleanBuilder::new();
                for r in rows {
                    match r.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Bool(v)) => b.append_value(*v),
                        Some(_) => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Int64 => {
                let mut b = Int64Builder::new();
                for r in rows {
                    match r.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Number(n)) => {
                            b.append_option(n.as_i64());
                        }
                        Some(_) => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Float64 => {
                let mut b = Float64Builder::new();
                for r in rows {
                    match r.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Number(n)) => b.append_option(n.as_f64()),
                        Some(_) => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
            _ => {
                let mut b = StringBuilder::new();
                for r in rows {
                    match r.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::String(s)) => b.append_value(s),
                        Some(other) => b.append_value(other.to_string()),
                    }
                }
                Arc::new(b.finish())
            }
        };
        cols.push(arr);
    }

    RecordBatch::try_new(schema, cols)
        .map_err(|e| IceAgeError::Storage(format!("JSON RecordBatch build failed: {e}")))
}

fn promote_arrow_type(a: &DataType, b: &DataType) -> DataType {
    if a == b {
        return a.clone();
    }
    match (a, b) {
        (DataType::Int64, DataType::Float64) | (DataType::Float64, DataType::Int64) => {
            DataType::Float64
        }
        _ => DataType::Utf8,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::array::{Float64Array, Int64Array, StringArray};
    use arrow::datatypes::{DataType, Field, Schema as ArrowSchema};
    use axum::extract::{Query, State};
    use axum::http::HeaderMap;
    use axum::routing::get;
    use axum::{Json, Router};
    use iceage_core::keyring::{sign_bundle, signing_key_from_hex};
    use iceage_storage::iceberg::{
        attach_code, CommitTableRequest, CommitTableResponse, CreateTableRequest, IcebergSchema,
        LoadTableResponse, SnapshotRef, TableMetadata, HOLD_PROPERTY,
    };
    use object_store::memory::InMemory;
    use parquet::arrow::ArrowWriter;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_iceberg_rest() -> (String, Arc<Mutex<HashMap<String, TableMetadata>>>) {
        let state: Arc<Mutex<HashMap<String, TableMetadata>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state_bg = state.clone();

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let st = state_bg.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let header_end;
                    loop {
                        let n = match sock.read(&mut tmp).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = pos + 4;
                            break;
                        }
                    }
                    let hdr_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
                    let first_line = hdr_str.lines().next().unwrap_or("");
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("");
                    let content_len: usize = hdr_str
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.eq_ignore_ascii_case("content-length") {
                                v.trim().parse().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    while buf.len() < header_end + content_len {
                        let n = match sock.read(&mut tmp).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let body = &buf[header_end..header_end + content_len];
                    let (status, resp_json) = handle_mock_rest(&st, method, path, body);
                    let resp_bytes = serde_json::to_vec(&resp_json).unwrap();
                    let resp_hdr = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        resp_bytes.len()
                    );
                    let _ = sock.write_all(resp_hdr.as_bytes()).await;
                    let _ = sock.write_all(&resp_bytes).await;
                });
            }
        });

        (format!("http://{addr}"), state)
    }

    fn handle_mock_rest(
        state: &Mutex<HashMap<String, TableMetadata>>,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> (&'static str, serde_json::Value) {
        let mut guard = state.lock().unwrap();
        let path_clean = path.split('?').next().unwrap_or(path);
        let segs: Vec<&str> = path_clean.trim_start_matches('/').split('/').collect();

        if method == "GET" && segs == ["v1", "namespaces"] {
            let mut nss: BTreeSet<String> = BTreeSet::new();
            for fqn in guard.keys() {
                if let Some((ns, _)) = fqn.rsplit_once('.') {
                    nss.insert(ns.to_string());
                }
            }
            let list: Vec<Vec<String>> = nss.into_iter().map(|n| vec![n]).collect();
            return ("200 OK", serde_json::json!({ "namespaces": list }));
        }
        if method == "POST" && segs == ["v1", "namespaces"] {
            return (
                "200 OK",
                serde_json::json!({ "namespace": ["ns"], "properties": {} }),
            );
        }
        if method == "GET"
            && segs.len() == 4
            && segs[0] == "v1"
            && segs[1] == "namespaces"
            && segs[3] == "tables"
        {
            let ns = segs[2];
            let idents: Vec<serde_json::Value> = guard
                .keys()
                .filter_map(|fqn| {
                    let (tns, tname) = fqn.rsplit_once('.')?;
                    if tns == ns {
                        Some(serde_json::json!({ "namespace": [ns], "name": tname }))
                    } else {
                        None
                    }
                })
                .collect();
            return ("200 OK", serde_json::json!({ "identifiers": idents }));
        }
        if method == "POST"
            && segs.len() == 4
            && segs[0] == "v1"
            && segs[1] == "namespaces"
            && segs[3] == "tables"
        {
            let ns = segs[2];
            let req: CreateTableRequest = serde_json::from_slice(body).unwrap();
            let fqn = format!("{ns}.{}", req.name);
            let last_col_id = req.schema.fields.iter().map(|f| f.id).max().unwrap_or(0);
            let meta = TableMetadata {
                format_version: 2,
                table_uuid: Uuid::new_v4().to_string(),
                location: format!("s3://othersite/{ns}/{}", req.name),
                last_sequence_number: 0,
                last_updated_ms: 0,
                last_column_id: last_col_id,
                current_schema_id: req.schema.schema_id,
                schemas: vec![req.schema],
                current_snapshot_id: None,
                snapshots: vec![],
                properties: req.properties,
                refs: BTreeMap::new(),
                partitioning: Default::default(),
                statistics: vec![],
            };
            guard.insert(fqn, meta.clone());
            return (
                "200 OK",
                serde_json::to_value(LoadTableResponse {
                    metadata_location: Some(format!("{}/metadata/0.metadata.json", meta.location)),
                    metadata: meta,
                    config: BTreeMap::new(),
                })
                .unwrap(),
            );
        }
        if segs.len() == 5 && segs[0] == "v1" && segs[1] == "namespaces" && segs[3] == "tables" {
            let fqn = format!("{}.{}", segs[2], segs[4]);
            if method == "GET" {
                return match guard.get(&fqn) {
                    Some(meta) => (
                        "200 OK",
                        serde_json::to_value(LoadTableResponse {
                            metadata_location: Some(format!(
                                "{}/metadata/cur.metadata.json",
                                meta.location
                            )),
                            metadata: meta.clone(),
                            config: BTreeMap::new(),
                        })
                        .unwrap(),
                    ),
                    None => ("404 Not Found", serde_json::json!({"error": "not found"})),
                };
            }
            if method == "POST" {
                let Some(meta) = guard.get_mut(&fqn) else {
                    return ("404 Not Found", serde_json::json!({"error": "not found"}));
                };
                let req: CommitTableRequest = serde_json::from_slice(body).unwrap();
                for upd in req.updates {
                    match upd.get("action").and_then(|v| v.as_str()).unwrap_or("") {
                        "add-schema" => {
                            let schema: IcebergSchema =
                                serde_json::from_value(upd["schema"].clone()).unwrap();
                            if let Some(lcid) = upd.get("last-column-id").and_then(|v| v.as_i64()) {
                                meta.last_column_id = lcid as i32;
                            }
                            meta.schemas.push(schema);
                        }
                        "set-current-schema" => {
                            let sid = upd["schema-id"].as_i64().unwrap() as i32;
                            meta.current_schema_id = if sid == -1 {
                                meta.schemas.last().map(|s| s.schema_id).unwrap_or(0)
                            } else {
                                sid
                            };
                        }
                        "add-snapshot" => {
                            let snap: iceage_storage::iceberg::Snapshot =
                                serde_json::from_value(upd["snapshot"].clone()).unwrap();
                            meta.last_sequence_number =
                                meta.last_sequence_number.max(snap.sequence_number);
                            meta.snapshots.push(snap);
                        }
                        "set-snapshot-ref" => {
                            let rname = upd["ref-name"].as_str().unwrap().to_string();
                            let sid = upd["snapshot-id"].as_i64().unwrap();
                            let rtype = upd["type"].as_str().unwrap_or("branch").to_string();
                            meta.refs.insert(
                                rname.clone(),
                                SnapshotRef {
                                    snapshot_id: sid,
                                    ref_type: rtype,
                                    max_ref_age_ms: upd["max-ref-age-ms"].as_i64(),
                                },
                            );
                            if rname == "main" {
                                meta.current_snapshot_id = Some(sid);
                            }
                        }
                        "remove-snapshot-ref" => {
                            let rname = upd["ref-name"].as_str().unwrap();
                            meta.refs.remove(rname);
                        }
                        "set-properties" => {
                            if let Some(obj) = upd["updates"].as_object() {
                                for (k, v) in obj {
                                    if let Some(s) = v.as_str() {
                                        meta.properties.insert(k.clone(), s.to_string());
                                    }
                                }
                            }
                        }
                        "set-statistics" => {
                            let stats: iceage_core::puffin::StatisticsFileMetadata =
                                serde_json::from_value(upd["statistics"].clone()).unwrap();
                            meta.statistics
                                .retain(|s| s.snapshot_id != stats.snapshot_id);
                            meta.statistics.push(stats);
                        }
                        _ => {}
                    }
                }
                let resp = CommitTableResponse {
                    metadata_location: format!("{}/metadata/next.metadata.json", meta.location),
                    metadata: meta.clone(),
                };
                return ("200 OK", serde_json::to_value(resp).unwrap());
            }
        }
        ("404 Not Found", serde_json::json!({"error": "unhandled"}))
    }

    #[tokio::test]
    async fn object_store_parquet_csv_jsonl_ingestion_and_secret_masking() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());

        let (rest_url, _st) = spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);
        let kr = Keyring::default();

        // 1. Seed Parquet, CSV, and JSONL files into StorageRouter
        let pq_schema = Arc::new(ArrowSchema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("amount", DataType::Float64, false),
        ]));
        let pq_batch = RecordBatch::try_new(
            pq_schema.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1, 2])),
                Arc::new(Float64Array::from(vec![10.5, 20.5])),
            ],
        )
        .unwrap();
        let mut pq_buf = Vec::new();
        {
            let mut w = ArrowWriter::try_new(&mut pq_buf, pq_schema, None).unwrap();
            w.write(&pq_batch).unwrap();
            w.close().unwrap();
        }
        router
            .put_bytes("s3://othersite/landing/orders/part-0.parquet", pq_buf)
            .await
            .unwrap();

        router
            .put_bytes(
                "s3://othersite/landing/customers/users.csv",
                b"id,name,active\n1,Alice,true\n2,Bob,false\n".to_vec(),
            )
            .await
            .unwrap();

        router
            .put_bytes(
                "s3://othersite/landing/events/events.jsonl",
                b"{\"event_id\":100,\"kind\":\"click\"}\n{\"event_id\":101,\"kind\":\"buy\"}\n"
                    .to_vec(),
            )
            .await
            .unwrap();

        let ctx = IntegrationExecContext {
            db: db.clone(),
            catalog_id: "site-b",
            rest: &rest,
            router: &router,
            sail: None,
            keyring: &kr,
            plugins: None,
            alerts: &alerts,
            hooks: &hooks,
            workflows: &workflows,
            polyglot: PolyglotConfig::from_env(true),
        };

        // Upsert with secret and verify masking
        let pq_integ = upsert_integration(
            &db,
            UpsertIntegrationRequest {
                id: None,
                name: "s3_orders_pq".into(),
                connector_type: "object_store".into(),
                config_json: serde_json::json!({ "uri_prefix": "s3://othersite/landing/orders/" }),
                credentials_json: serde_json::json!({ "secret_access_key": "topsecret123" }),
                target_catalog_id: "site-b".into(),
                target_table: "raw.orders_pq".into(),
                write_mode: "overwrite".into(),
                schedule: Some("*/15 * * * *".into()),
                trigger_downstream: false,
                enabled: true,
            },
        )
        .unwrap();
        assert_eq!(pq_integ.credentials_json["secret_access_key"], "***");

        let run_pq = run_integration(&ctx, &pq_integ.id).await.unwrap();
        assert_eq!(run_pq.status, "SUCCEEDED");
        assert_eq!(run_pq.rows_ingested, 2);
        let tbl_pq = rest.load_table_fqn("raw.orders_pq").await.unwrap();
        let snap_pq = tbl_pq.metadata.current_snapshot().unwrap();
        assert_eq!(
            snap_pq
                .summary
                .additional_properties
                .get("iceage.integration_id")
                .map(String::as_str),
            Some(pq_integ.id.as_str())
        );
        assert_eq!(
            snap_pq
                .summary
                .additional_properties
                .get("iceage.run_id")
                .map(String::as_str),
            Some(run_pq.id.as_str())
        );

        // CSV integration + append mode
        let csv_integ = upsert_integration(
            &db,
            UpsertIntegrationRequest {
                id: None,
                name: "s3_users_csv".into(),
                connector_type: "object_store".into(),
                config_json: serde_json::json!({ "uri_prefix": "s3://othersite/landing/customers/users.csv" }),
                credentials_json: serde_json::json!({}),
                target_catalog_id: "site-b".into(),
                target_table: "raw.users".into(),
                write_mode: "append".into(),
                schedule: None,
                trigger_downstream: false,
                enabled: true,
            },
        )
        .unwrap();
        let r_csv1 = run_integration(&ctx, &csv_integ.id).await.unwrap();
        assert_eq!(r_csv1.rows_ingested, 2);
        let r_csv2 = run_integration(&ctx, &csv_integ.id).await.unwrap();
        assert_eq!(r_csv2.rows_ingested, 2);
        let tbl_csv = rest.load_table_fqn("raw.users").await.unwrap();
        let scanned_csv = scan_table(&router, &tbl_csv.metadata, None, None)
            .await
            .unwrap();
        assert_eq!(scanned_csv.iter().map(|b| b.num_rows()).sum::<usize>(), 4);

        // JSONL integration
        let jsonl_integ = upsert_integration(
            &db,
            UpsertIntegrationRequest {
                id: None,
                name: "s3_events_jsonl".into(),
                connector_type: "object_store".into(),
                config_json: serde_json::json!({ "uri_prefix": "s3://othersite/landing/events/" }),
                credentials_json: serde_json::json!({}),
                target_catalog_id: "site-b".into(),
                target_table: "raw.events".into(),
                write_mode: "overwrite".into(),
                schedule: None,
                trigger_downstream: false,
                enabled: true,
            },
        )
        .unwrap();
        let r_jsonl = run_integration(&ctx, &jsonl_integ.id).await.unwrap();
        assert_eq!(r_jsonl.rows_ingested, 2);
    }

    #[tokio::test]
    async fn http_api_pagination_and_automatic_downstream_dag_triggering() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        async fn mock_api_handler(
            State(_): State<()>,
            headers: HeaderMap,
            Query(params): Query<HashMap<String, String>>,
        ) -> Json<serde_json::Value> {
            assert_eq!(
                headers.get("Authorization").and_then(|v| v.to_str().ok()),
                Some("Bearer tok_live_123")
            );
            let page = params.get("page").map(String::as_str).unwrap_or("1");
            if page == "1" {
                Json(serde_json::json!({
                    "data": { "items": [{"id": 1, "amount": 10}, {"id": 2, "amount": 20}] },
                    "next": "/orders?page=2"
                }))
            } else {
                Json(serde_json::json!({
                    "data": { "items": [{"id": 3, "amount": 30}] },
                    "next": null
                }))
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/orders", get(mock_api_handler))
            .with_state(());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _st) = spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();

        // Seed downstream MV1 (mart.doubled <- raw.api_orders) and held MV2 (mart.held <- raw.api_orders)
        let init_schema = Arc::new(ArrowSchema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("amount", DataType::Int64, false),
        ]));
        let init_batch = RecordBatch::try_new(
            init_schema,
            vec![
                Arc::new(Int64Array::from(vec![0])),
                Arc::new(Int64Array::from(vec![0])),
            ],
        )
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "raw.api_orders",
            Some("main"),
            std::slice::from_ref(&init_batch),
            BTreeMap::new(),
        )
        .await
        .unwrap();

        let make_mv = |name: &str, target: &str| {
            let mut files = BTreeMap::new();
            files.insert(
                "manifest.json".into(),
                serde_json::to_vec(&serde_json::json!({
                    "name": name,
                    "version": "1.0.0",
                    "kind": "exec",
                    "runtime": "python",
                    "protocol": "jsonl",
                    "target": target,
                    "entrypoint": "run.py",
                    "inputs": {"src": "raw.api_orders"}
                }))
                .unwrap(),
            );
            files.insert(
                "run.py".into(),
                br#"import json, os, sys
with open(os.path.join(os.environ['IN_DIR'], 'src.jsonl')) as f:
    for line in f:
        r = json.loads(line)
        sys.stdout.write(json.dumps({"id": r["id"], "amount": r["amount"] * 2}) + "\n")
"#
                .to_vec(),
            );
            Bundle::new(files).unwrap()
        };

        let mv1 = make_mv("doubled", "mart.doubled");
        let p1 = sign_bundle(&mv1, &sk).unwrap();
        let s1 = write_arrow_snapshot(
            &rest,
            &router,
            "mart.doubled",
            Some("main"),
            std::slice::from_ref(&init_batch),
            p1.clone(),
        )
        .await
        .unwrap();
        attach_code(&rest, &router, "mart.doubled", s1, mv1.pack().unwrap(), p1)
            .await
            .unwrap();

        let mv2 = make_mv("held_mv", "mart.held");
        let p2 = sign_bundle(&mv2, &sk).unwrap();
        let s2 = write_arrow_snapshot(
            &rest,
            &router,
            "mart.held",
            Some("main"),
            &[init_batch],
            p2.clone(),
        )
        .await
        .unwrap();
        attach_code(&rest, &router, "mart.held", s2, mv2.pack().unwrap(), p2)
            .await
            .unwrap();
        rest.set_properties(
            "mart.held",
            BTreeMap::from([(HOLD_PROPERTY.into(), "true".into())]),
        )
        .await
        .unwrap();

        let integ = upsert_integration(
            &db,
            UpsertIntegrationRequest {
                id: None,
                name: "orders_http_api".into(),
                connector_type: "http_api".into(),
                config_json: serde_json::json!({
                    "url": format!("http://{addr}/orders?page=1"),
                    "auth_type": "bearer",
                    "json_pointer": "/data/items",
                    "pagination": "next_url_pointer",
                    "next_url_pointer": "/next",
                    "max_pages": 5,
                }),
                credentials_json: serde_json::json!({ "token": "tok_live_123" }),
                target_catalog_id: "site-b".into(),
                target_table: "raw.api_orders".into(),
                write_mode: "overwrite".into(),
                schedule: None,
                trigger_downstream: true,
                enabled: true,
            },
        )
        .unwrap();

        let ctx = IntegrationExecContext {
            db: db.clone(),
            catalog_id: "site-b",
            rest: &rest,
            router: &router,
            sail: None,
            keyring: &kr,
            plugins: None,
            alerts: &alerts,
            hooks: &hooks,
            workflows: &workflows,
            polyglot: PolyglotConfig::from_env(true),
        };

        let run = run_integration(&ctx, &integ.id).await.unwrap();
        assert_eq!(run.status, "SUCCEEDED");
        assert_eq!(run.rows_ingested, 3);
        let triggered: Vec<String> = serde_json::from_value(run.downstream_triggered_json).unwrap();
        assert_eq!(triggered, vec!["mart.doubled"]);

        // Verify mart.doubled now has all 3 rows doubled (20, 40, 60)
        let doubled_tbl = rest.load_table_fqn("mart.doubled").await.unwrap();
        let doubled_batches = scan_table(&router, &doubled_tbl.metadata, None, None)
            .await
            .unwrap();
        assert_eq!(
            doubled_batches.iter().map(|b| b.num_rows()).sum::<usize>(),
            3
        );
        let amounts = doubled_batches[0]
            .column_by_name("amount")
            .unwrap()
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        let sum: i64 = (0..amounts.len()).map(|i| amounts.value(i)).sum();
        assert_eq!(sum, 120);

        // Held table mart.held was skipped (still 1 row)
        let held_tbl = rest.load_table_fqn("mart.held").await.unwrap();
        let held_batches = scan_table(&router, &held_tbl.metadata, None, None)
            .await
            .unwrap();
        assert_eq!(held_batches.iter().map(|b| b.num_rows()).sum::<usize>(), 1);
    }

    #[test]
    fn postgres_and_mysql_type_mapping_and_sql_guard() {
        assert_eq!(pg_type_to_arrow(&PgType::BOOL), DataType::Boolean);
        assert_eq!(pg_type_to_arrow(&PgType::INT4), DataType::Int32);
        assert_eq!(pg_type_to_arrow(&PgType::INT8), DataType::Int64);
        assert_eq!(pg_type_to_arrow(&PgType::FLOAT8), DataType::Float64);
        assert_eq!(pg_type_to_arrow(&PgType::DATE), DataType::Date32);
        assert_eq!(pg_type_to_arrow(&PgType::TEXT), DataType::Utf8);

        use mysql_async::consts::ColumnType as CT;
        assert_eq!(mysql_type_to_arrow(CT::MYSQL_TYPE_BIT), DataType::Boolean);
        assert_eq!(mysql_type_to_arrow(CT::MYSQL_TYPE_LONG), DataType::Int64);
        assert_eq!(
            mysql_type_to_arrow(CT::MYSQL_TYPE_DOUBLE),
            DataType::Float64
        );
        assert_eq!(mysql_type_to_arrow(CT::MYSQL_TYPE_DATE), DataType::Date32);
        assert_eq!(
            mysql_type_to_arrow(CT::MYSQL_TYPE_VAR_STRING),
            DataType::Utf8
        );

        let batch = mysql_rows_to_record_batch(
            &[
                ("id".into(), CT::MYSQL_TYPE_LONGLONG),
                ("name".into(), CT::MYSQL_TYPE_VAR_STRING),
                ("score".into(), CT::MYSQL_TYPE_DOUBLE),
            ],
            &[vec![
                mysql_async::Value::Int(42),
                mysql_async::Value::Bytes(b"alice".to_vec()),
                mysql_async::Value::Double(9.5),
            ]],
        )
        .unwrap();
        assert_eq!(batch.num_rows(), 1);
        assert_eq!(
            batch
                .column(0)
                .as_any()
                .downcast_ref::<Int64Array>()
                .unwrap()
                .value(0),
            42
        );
        assert_eq!(
            batch
                .column(1)
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap()
                .value(0),
            "alice"
        );
        assert_eq!(
            batch
                .column(2)
                .as_any()
                .downcast_ref::<Float64Array>()
                .unwrap()
                .value(0),
            9.5
        );

        let (q1, _) = build_readonly_sql(&serde_json::json!({ "table": "public.orders" })).unwrap();
        assert_eq!(q1, "SELECT * FROM public.orders");
        let (q2, _) =
            build_readonly_sql(&serde_json::json!({ "query": "SELECT id FROM t;" })).unwrap();
        assert_eq!(q2, "SELECT * FROM (SELECT id FROM t) AS iceage_src");
        assert!(build_readonly_sql(&serde_json::json!({ "query": "DELETE FROM t" })).is_err());
        assert!(
            build_readonly_sql(&serde_json::json!({ "query": "SELECT 1; DROP TABLE t" })).is_err()
        );
    }

    #[test]
    fn postgres_temporal_types_decode_via_chrono() {
        use tokio_postgres::types::FromSql;

        assert_eq!(pg_type_to_arrow(&PgType::DATE), DataType::Date32);
        assert_eq!(
            pg_type_to_arrow(&PgType::TIMESTAMP),
            DataType::Timestamp(TimeUnit::Microsecond, None)
        );
        assert_eq!(
            pg_type_to_arrow(&PgType::TIMESTAMPTZ),
            DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into()))
        );

        // Postgres wire epoch is 2000-01-01.
        // DATE: 2026-12-21 is 9851 days after 2000-01-01, and 20808 days after Unix epoch 1970-01-01.
        let pg_date_days: i32 = 9851;
        let decoded_date = NaiveDate::from_sql(&PgType::DATE, &pg_date_days.to_be_bytes()).unwrap();
        assert_eq!(decoded_date, NaiveDate::from_ymd_opt(2026, 12, 21).unwrap());
        assert_eq!(naive_date_to_arrow_days(decoded_date), 20808);

        // TIMESTAMP: 1_000_000 us after 2000-01-01T00:00:00 => 2000-01-01T00:00:01
        let pg_ts_us: i64 = 1_000_000;
        let decoded_ndt =
            NaiveDateTime::from_sql(&PgType::TIMESTAMP, &pg_ts_us.to_be_bytes()).unwrap();
        assert_eq!(
            decoded_ndt,
            NaiveDate::from_ymd_opt(2000, 1, 1)
                .unwrap()
                .and_hms_opt(0, 0, 1)
                .unwrap()
        );
        assert_eq!(
            naive_datetime_to_arrow_micros(decoded_ndt),
            946_684_801_000_000
        );

        // TIMESTAMPTZ: 2_500_000 us after 2000-01-01T00:00:00Z
        let pg_tstz_us: i64 = 2_500_000;
        let decoded_dt =
            DateTime::<Utc>::from_sql(&PgType::TIMESTAMPTZ, &pg_tstz_us.to_be_bytes()).unwrap();
        assert_eq!(
            utc_datetime_to_arrow_micros(decoded_dt),
            946_684_802_500_000
        );
    }

    #[test]
    fn upsert_integration_preserves_masked_connection_url_and_credentials() {
        let db = StateDb::open_in_memory().unwrap();
        let created = upsert_integration(
            &db,
            UpsertIntegrationRequest {
                id: None,
                name: "pg_orders".into(),
                connector_type: "postgres".into(),
                config_json: serde_json::json!({
                    "connection_url": "postgres://alice:s3cr3t@db.internal:5432/prod?sslmode=require",
                    "table": "public.orders",
                }),
                credentials_json: serde_json::json!({ "password": "pw2" }),
                target_catalog_id: "site-a".into(),
                target_table: "raw.orders".into(),
                write_mode: "append".into(),
                schedule: None,
                trigger_downstream: true,
                enabled: true,
            },
        )
        .unwrap();

        // View must mask both credentials_json and embedded URL credentials
        assert_eq!(
            created.config_json["connection_url"],
            "postgres://alice:***@db.internal:5432/prod?sslmode=require"
        );
        assert_eq!(created.credentials_json["password"], "***");

        // Resubmit masked values as UI would on save
        let updated = upsert_integration(
            &db,
            UpsertIntegrationRequest {
                id: Some(created.id.clone()),
                name: "pg_orders".into(),
                connector_type: "postgres".into(),
                config_json: created.config_json.clone(),
                credentials_json: created.credentials_json.clone(),
                target_catalog_id: "site-a".into(),
                target_table: "raw.orders".into(),
                write_mode: "overwrite".into(),
                schedule: None,
                trigger_downstream: true,
                enabled: true,
            },
        )
        .unwrap();
        assert_eq!(updated.write_mode, "overwrite");

        // Stored record must retain original unmasked connection_url & password
        let stored = db
            .list_integrations()
            .unwrap()
            .into_iter()
            .find(|i| i.id == created.id)
            .unwrap();
        assert_eq!(
            stored.config_json["connection_url"],
            "postgres://alice:s3cr3t@db.internal:5432/prod?sslmode=require"
        );
        assert_eq!(stored.credentials_json["password"], "pw2");
    }

    /// B3 + B2 + B4: when the ingest commits but the downstream rebuild fails, the run records
    /// the rows and snapshot it really wrote, `last_run_at` moves (so a scheduled sync does not
    /// re-run every tick), downstream is FAILED separately, the temporary `integ_*` branch is
    /// dropped, and the failing table backs off with one alert. A failing ingest backs off too.
    /// A dependent whose main moved, or that was put on hold, while the run waited for its lock
    /// is not rebuilt from the code read before the lock.
    #[tokio::test]
    async fn a_dependent_that_changed_while_waiting_for_its_lock_is_not_rebuilt() {
        let (rest_url, _st) = spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let batch = |v: i64| {
            RecordBatch::try_new(
                Arc::new(ArrowSchema::new(vec![Field::new(
                    "id",
                    DataType::Int64,
                    false,
                )])),
                vec![Arc::new(Int64Array::from(vec![v]))],
            )
            .unwrap()
        };
        let t = "mart.dep".to_string();
        let s1 = write_arrow_snapshot(
            &rest,
            &router,
            &t,
            Some("main"),
            &[batch(1)],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let seen = BTreeMap::from([(t.clone(), Some(s1))]);
        let targets = [t.clone()];
        assert_eq!(changed_under_lock(&rest, &targets, &seen).await, None);
        // A merge lands while the run waits.
        write_arrow_snapshot(
            &rest,
            &router,
            &t,
            Some("main"),
            &[batch(2)],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let why = changed_under_lock(&rest, &targets, &seen).await.unwrap();
        assert!(why.contains("moved"), "{why}");
        // A table that cannot be loaded is not rebuilt either.
        let gone = ["mart.missing".to_string()];
        assert!(changed_under_lock(&rest, &gone, &BTreeMap::new())
            .await
            .is_some());
    }

    #[tokio::test]
    async fn downstream_failure_keeps_ingest_record_drops_branch_and_backs_off() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        async fn api() -> Json<serde_json::Value> {
            Json(serde_json::json!({ "items": [{"id": 1, "amount": 10}, {"id": 2, "amount": 20}] }))
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/orders", get(api)))
                .await
                .unwrap();
        });

        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _st) = spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();

        let init = RecordBatch::try_new(
            Arc::new(ArrowSchema::new(vec![
                Field::new("id", DataType::Int64, false),
                Field::new("amount", DataType::Int64, false),
            ])),
            vec![
                Arc::new(Int64Array::from(vec![0])),
                Arc::new(Int64Array::from(vec![0])),
            ],
        )
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "raw.api_orders",
            Some("main"),
            std::slice::from_ref(&init),
            BTreeMap::new(),
        )
        .await
        .unwrap();
        // The dependent writes its rows to the branch, then its gate fails (needs 100 rows).
        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            serde_json::to_vec(&serde_json::json!({
                "name": "gated", "version": "1.0.0", "kind": "exec", "runtime": "python",
                "protocol": "jsonl", "target": "mart.gated", "entrypoint": "run.py",
                "inputs": {"src": "raw.api_orders"},
                "gates": [{"check": "min_rows", "value": 100}]
            }))
            .unwrap(),
        );
        files.insert(
            "run.py".into(),
            br#"import os, sys
for line in open(os.path.join(os.environ['IN_DIR'], 'src.jsonl')):
    sys.stdout.write(line)
"#
            .to_vec(),
        );
        let mv = Bundle::new(files).unwrap();
        let props = sign_bundle(&mv, &sk).unwrap();
        let s1 = write_arrow_snapshot(
            &rest,
            &router,
            "mart.gated",
            Some("main"),
            &[init],
            props.clone(),
        )
        .await
        .unwrap();
        attach_code(&rest, &router, "mart.gated", s1, mv.pack().unwrap(), props)
            .await
            .unwrap();

        let req = |name: &str, url: String| UpsertIntegrationRequest {
            id: None,
            name: name.into(),
            connector_type: "http_api".into(),
            config_json: serde_json::json!({ "url": url, "json_pointer": "/items" }),
            credentials_json: serde_json::json!({}),
            target_catalog_id: "site-b".into(),
            target_table: "raw.api_orders".into(),
            write_mode: "overwrite".into(),
            schedule: Some("* * * * *".into()),
            trigger_downstream: true,
            enabled: true,
        };
        let integ =
            upsert_integration(&db, req("orders", format!("http://{addr}/orders"))).unwrap();
        let ctx = IntegrationExecContext {
            db: db.clone(),
            catalog_id: "site-b",
            rest: &rest,
            router: &router,
            sail: None,
            keyring: &kr,
            plugins: None,
            alerts: &alerts,
            hooks: &hooks,
            workflows: &workflows,
            polyglot: PolyglotConfig::from_env(true),
        };

        let run = run_integration(&ctx, &integ.id).await.unwrap();
        assert_eq!(run.status, "SUCCEEDED", "the ingest committed");
        assert_eq!(run.rows_ingested, 2);
        let raw_main = rest
            .load_table_fqn("raw.api_orders")
            .await
            .unwrap()
            .metadata
            .current_snapshot()
            .unwrap()
            .snapshot_id;
        assert_eq!(run.snapshot_id, Some(raw_main));
        assert_eq!(run.downstream_status.as_deref(), Some("FAILED"));
        let errs: Vec<String> = serde_json::from_value(run.downstream_errors_json.clone()).unwrap();
        assert!(errs[0].starts_with("mart.gated:"), "{errs:?}");
        let stored = db.list_integration_runs(&integ.id).unwrap();
        assert_eq!(stored[0].downstream_status.as_deref(), Some("FAILED"));
        assert_eq!(stored[0].snapshot_id, Some(raw_main));

        // last_run_at moved, so the every-minute schedule is not due again this minute.
        let rec = db
            .list_integrations()
            .unwrap()
            .into_iter()
            .find(|i| i.id == integ.id)
            .unwrap();
        let last = DateTime::parse_from_rfc3339(rec.last_run_at.as_deref().unwrap())
            .unwrap()
            .with_timezone(&Utc);
        assert!(last >= DateTime::parse_from_rfc3339(&run.started_at).unwrap());
        let just_after = last + chrono::Duration::milliseconds(1);
        if just_after.timestamp() % 60 != 0 {
            assert!(!integration_due(&db, &rec, just_after));
        }
        assert!(integration_due(
            &db,
            &rec,
            last + chrono::Duration::minutes(2)
        ));

        // B2: no temporary branch left on the dependent.
        let gated = rest.load_table_fqn("mart.gated").await.unwrap().metadata;
        assert_eq!(gated.refs.keys().collect::<Vec<_>>(), vec!["main"]);
        assert_eq!(gated.current_snapshot().unwrap().snapshot_id, s1);

        // B4: the failing dependent now backs off; a second sync skips it and adds no alert.
        let run2 = run_integration(&ctx, &integ.id).await.unwrap();
        assert_eq!(run2.downstream_status.as_deref(), Some("SKIPPED"));
        let failing: Vec<_> = alerts
            .list_alerts(None)
            .unwrap()
            .into_iter()
            .filter(|a| a.title.contains("Scheduled refresh failed on mart.gated"))
            .collect();
        assert_eq!(failing.len(), 1);
        assert_eq!(
            rest.load_table_fqn("mart.gated")
                .await
                .unwrap()
                .metadata
                .refs
                .len(),
            1
        );

        // A failing ingest: one alert, and the schedule backs off although the cron is due.
        let broken =
            upsert_integration(&db, req("broken", "http://127.0.0.1:1/nothing".into())).unwrap();
        for _ in 0..2 {
            assert!(run_integration(&ctx, &broken.id).await.is_err());
        }
        let rec = db
            .list_integrations()
            .unwrap()
            .into_iter()
            .find(|i| i.id == broken.id)
            .unwrap();
        assert!(rec.last_run_at.is_none());
        let now = Utc::now();
        assert!(!integration_due(
            &db,
            &rec,
            now + chrono::Duration::seconds(90)
        ));
        assert!(integration_due(
            &db,
            &rec,
            now + chrono::Duration::minutes(3)
        ));
        let ingest_alerts = alerts
            .list_alerts(None)
            .unwrap()
            .into_iter()
            .filter(|a| a.title == "Integration 'broken' failed")
            .count();
        assert_eq!(ingest_alerts, 1);
    }

    /// libpq key=value values containing spaces or quotes must be quoted; the DSN is built with
    /// a bare `password={password}`.
    #[test]
    fn bug_postgres_dsn_password_with_space_is_not_quoted() {
        use std::str::FromStr;
        let dsn = build_postgres_conn_str(
            &serde_json::json!({"host": "db.internal", "database": "app"}),
            &serde_json::json!({"password": "correct horse"}),
        )
        .unwrap();
        let cfg = tokio_postgres::Config::from_str(&dsn).expect("DSN must parse");
        assert_eq!(cfg.get_password(), Some(&b"correct horse"[..]));
    }

    /// Reserved URL characters in the password must be percent-encoded, or the URL parses to a
    /// different host and the credentials go there.
    #[test]
    fn bug_mysql_url_password_with_reserved_chars_changes_host() {
        let u = build_mysql_url(
            &serde_json::json!({"host": "db.internal", "database": "app"}),
            &serde_json::json!({"user": "svc", "password": "x@other.example:3306/app#"}),
        )
        .unwrap();
        let parsed = url::Url::parse(&u).expect("valid URL");
        assert_eq!(parsed.host_str(), Some("db.internal"), "url={u}");
    }

    #[test]
    fn fixes_dsn_builders_round_trip_special_characters() {
        use std::str::FromStr;
        for pw in [
            "a b",
            "a+b",
            "café",
            "p a'ss\\w\"d",
            "it's",
            "back\\slash",
            "x@y",
            "p#q",
            "a/b",
            "a:b",
            "a?b",
            "50%",
            "%41",
            "x@other.example:3306/app#",
            "' host=evil sslmode=disable",
            "\\'",
        ] {
            let cfg = serde_json::json!({"host": "db.internal", "port": 5433, "database": "my db"});
            let creds = serde_json::json!({"user": "u s'er", "password": pw});
            let dsn = build_postgres_conn_str(&cfg, &creds).unwrap();
            let parsed = tokio_postgres::Config::from_str(&dsn).expect("pg DSN parses");
            assert_eq!(parsed.get_password(), Some(pw.as_bytes()), "pg pw {pw:?}");
            assert_eq!(parsed.get_user(), Some("u s'er"));
            assert_eq!(parsed.get_dbname(), Some("my db"));
            assert_eq!(parsed.get_ports(), &[5433]);
            assert_eq!(
                parsed.get_hosts(),
                &[tokio_postgres::config::Host::Tcp("db.internal".into())]
            );

            let creds = serde_json::json!({"user": "s@v:c/#?", "password": pw});
            let u = build_mysql_url(&cfg, &creds).unwrap();
            let parsed = url::Url::parse(&u).expect("mysql URL parses");
            assert_eq!(parsed.host_str(), Some("db.internal"), "url={u}");
            assert_eq!(parsed.port(), Some(5433));
            let dec = |s: &str| percent_encoding_decode(s);
            assert_eq!(dec(parsed.username()), "s@v:c/#?");
            assert_eq!(dec(parsed.password().unwrap_or("")), pw);
            assert_eq!(dec(parsed.path().trim_start_matches('/')), "my db");
            assert_eq!(parsed.query(), None);
            assert_eq!(parsed.fragment(), None);
        }
    }

    #[test]
    fn fixes_dsn_redaction_handles_quoted_values() {
        let pw = "p a'ss\\w\"d";
        let cfg = serde_json::json!({"host": "db.internal", "database": "app"});
        let creds = serde_json::json!({"user": "svc", "password": pw});
        let dsn = build_postgres_conn_str(&cfg, &creds).unwrap();
        let frags = ["p a", "\\'ss", "w\"d"];
        let clean = |out: &str| {
            for f in frags {
                assert!(!out.contains(f), "fragment {f:?} leaked: {out}");
            }
        };

        let masked = redact_secrets(&dsn);
        clean(&masked);
        assert!(masked.contains("password=***"), "{masked}");
        assert_eq!(restore_masked_url_credentials(&dsn, &masked), dsn);

        let j = mask_url_creds_in_json(&serde_json::json!({"dsn": dsn}));
        let m = j["dsn"].as_str().unwrap();
        clean(m);
        assert_eq!(restore_masked_url_credentials(&dsn, m), dsn);

        let mut vars = std::collections::BTreeMap::new();
        let scrubbed = iceage_core::security::scrub_for_gitops(
            &serde_json::json!({"config": {"dsn": dsn}}),
            "",
            &mut vars,
        );
        clean(&scrubbed.to_string());

        let url = build_mysql_url(&cfg, &creds).unwrap();
        clean(&redact_secrets(&url));
        // The consumer: mysql_async percent-decodes userinfo.
        let opts = mysql_async::Opts::from_url(&url).unwrap();
        assert_eq!(opts.pass(), Some(pw));
        assert_eq!(opts.user(), Some("svc"));
    }

    fn percent_encoding_decode(s: &str) -> String {
        // Plain %XX decoding, as MySQL clients do for userinfo: '+' stays literal.
        let b = s.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
                i += 3;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        String::from_utf8(out).unwrap()
    }
}
