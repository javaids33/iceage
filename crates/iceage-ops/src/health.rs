use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use iceage_cicd::alerts::{AlertCategory, AlertEngine, AlertSeverity, NewAlert};
use iceage_cicd::guardrails::resolve_guardrail_for_target;
use iceage_core::bundle::{AfterRule, Bundle, Manifest, SchemaContract};
use iceage_core::cron;
use iceage_core::keyring::{verify_signature_raw, KeyStatus, Keyring};
use iceage_core::security::redact_secrets;
use iceage_core::{IceAgeError, Result};
use iceage_exec::sail::{CatalogBridge, SailClient};
use iceage_storage::db::{AssetHealthRecord, IntegrationRecord, StateDb};
use iceage_storage::iceberg::{
    find_code, live_record_count, scan_table, IcebergRestClient, NoCodeReason, TableMetadata,
};
use iceage_storage::routes::StorageRouter;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthIssue {
    pub severity: String, // "info" | "warning" | "critical"
    pub category: String,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthSummary {
    pub catalog_id: String,
    pub total_assets: usize,
    pub healthy_count: usize,  // score >= 70
    pub warning_count: usize,  // 40 <= score < 70
    pub critical_count: usize, // score < 40
    pub average_score: f64,
    pub assets: Vec<AssetHealthRecord>,
    /// `"ok"`, `"partial"` (some namespaces or tables could not be evaluated) or `"unreachable"`
    /// (the catalog listing failed, so no score exists and none must be shown).
    #[serde(default = "status_ok")]
    pub status: String,
    /// Redacted error message when `status` is `"unreachable"`.
    #[serde(default)]
    pub error: Option<String>,
    /// Tables and namespaces that failed to list, load or evaluate. Not scored.
    #[serde(default)]
    pub errors: Vec<HealthAssetError>,
}

fn status_ok() -> String {
    "ok".to_string()
}

/// A table or namespace that could not be evaluated in a health run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthAssetError {
    pub catalog_id: String,
    pub asset_fqn: String,
    /// Redacted with `redact_secrets`.
    pub message: String,
}

impl HealthSummary {
    pub fn errored_count(&self) -> usize {
        self.errors.len()
    }
}

pub struct HealthEvalContext<'a> {
    pub db: Arc<StateDb>,
    pub catalog_id: &'a str,
    pub rest: &'a IcebergRestClient,
    pub router: &'a StorageRouter,
    pub sail: Option<&'a SailClient>,
    pub keyring: &'a Keyring,
    pub alerts: &'a AlertEngine,
    pub now: Option<DateTime<Utc>>,
    /// Evaluate only these namespaces (`None` = all). Set from `ICEAGE_SCHEDULER_NAMESPACES` so an
    /// instance raises no health or unsigned-write alerts for tables it does not manage.
    pub namespaces: Option<&'a [String]>,
}

pub fn list_latest_health(
    db: &StateDb,
    catalog_id: Option<&str>,
) -> Result<Vec<AssetHealthRecord>> {
    db.list_latest_asset_health(catalog_id)
}

pub fn get_asset_health(
    db: &StateDb,
    catalog_id: &str,
    fqn: &str,
) -> Result<Option<AssetHealthRecord>> {
    Ok(db
        .list_latest_asset_health(Some(catalog_id))?
        .into_iter()
        .find(|h| h.asset_fqn == fqn))
}

pub fn summarize_health(catalog_id: &str, assets: Vec<AssetHealthRecord>) -> HealthSummary {
    let total_assets = assets.len();
    let healthy_count = assets.iter().filter(|a| a.score >= 70).count();
    let warning_count = assets
        .iter()
        .filter(|a| a.score >= 40 && a.score < 70)
        .count();
    let critical_count = assets.iter().filter(|a| a.score < 40).count();
    let average_score = if total_assets == 0 {
        100.0
    } else {
        assets.iter().map(|a| a.score as f64).sum::<f64>() / total_assets as f64
    };
    HealthSummary {
        catalog_id: catalog_id.to_string(),
        total_assets,
        healthy_count,
        warning_count,
        critical_count,
        average_score,
        assets,
        status: status_ok(),
        error: None,
        errors: Vec::new(),
    }
}

/// Evaluate all tables, views, MVs (`rustlake-table-code-v1`), and integrations in `ctx.catalog_id`,
/// persist `asset_health_snapshots`, and emit alerts + webhooks on breaches.
pub async fn evaluate_catalog_health(ctx: &HealthEvalContext<'_>) -> Result<HealthSummary> {
    let now = ctx.now.unwrap_or_else(Utc::now);
    let mut records = Vec::new();

    let nss = match ctx.rest.list_namespaces().await {
        Ok(nss) => nss,
        Err(e) => return Ok(unreachable_summary(ctx, &e.to_string()).await),
    };
    // The catalog answers again: close the "unreachable" alert raised for it, if any.
    if let Err(e) = ctx.alerts.resolve_dedup(
        Some(ctx.catalog_id),
        None,
        &unreachable_dedup_key(ctx.catalog_id),
    ) {
        tracing::warn!(catalog = %ctx.catalog_id, "health: failed to resolve unreachable alert: {}", redact_secrets(&e.to_string()));
    }
    let mut errors: Vec<HealthAssetError> = Vec::new();
    let mut note_error = |asset_fqn: &str, e: &IceAgeError| {
        errors.push(HealthAssetError {
            catalog_id: ctx.catalog_id.to_string(),
            asset_fqn: asset_fqn.to_string(),
            message: redact_secrets(&e.to_string()),
        });
    };
    for ns_parts in nss {
        let ns = ns_parts.join(".");
        if ctx.namespaces.is_some_and(|only| !only.contains(&ns)) {
            continue;
        }
        let tables = match ctx.rest.list_tables(&ns).await {
            Ok(t) => t,
            Err(IceAgeError::NotFound(_)) => {
                tracing::debug!(catalog = %ctx.catalog_id, %ns, "namespace vanished during health run");
                continue;
            }
            Err(e) => {
                tracing::warn!(catalog = %ctx.catalog_id, %ns, "health: listing tables failed: {}", redact_secrets(&e.to_string()));
                note_error(&ns, &e);
                continue;
            }
        };
        for ident in tables {
            let fqn = ident.fqn();
            let evaluated = match ctx.rest.load_table_fqn(&fqn).await {
                Ok(loaded) => evaluate_table_asset(ctx, &fqn, &loaded.metadata, now).await,
                Err(e) => Err(e),
            };
            match evaluated {
                Ok(rec) => {
                    ctx.db.insert_asset_health(&rec)?;
                    records.push(rec);
                }
                Err(IceAgeError::NotFound(_)) => {
                    tracing::debug!(catalog = %ctx.catalog_id, %fqn, "table dropped during health run; skipped");
                }
                Err(e) => {
                    tracing::warn!(catalog = %ctx.catalog_id, %fqn, "health: table evaluation failed: {}", redact_secrets(&e.to_string()));
                    note_error(&fqn, &e);
                }
            }
        }

        // Many REST catalogs do not implement views; a failed view listing is not a catalog fault.
        let views = ctx.rest.list_views(&ns).await.unwrap_or_else(|e| {
            tracing::debug!(catalog = %ctx.catalog_id, %ns, "health: listing views failed: {}", redact_secrets(&e.to_string()));
            Vec::new()
        });
        for v_ident in views {
            let v_fqn = v_ident.fqn();
            let rec = AssetHealthRecord {
                id: StateDb::new_id(),
                catalog_id: ctx.catalog_id.to_string(),
                asset_fqn: v_fqn,
                asset_kind: "view".to_string(),
                score: 100,
                freshness_score: 100,
                quality_score: 100,
                contract_score: 100,
                maintenance_score: 100,
                stale_branches_count: 0,
                unsigned_writes_count: 0,
                issues_json: serde_json::json!([]),
                checked_at: now.to_rfc3339(),
            };
            ctx.db.insert_asset_health(&rec)?;
            records.push(rec);
        }
    }

    let integrations = ctx.db.list_integrations()?;
    for integ in integrations
        .into_iter()
        .filter(|i| i.target_catalog_id == ctx.catalog_id)
    {
        let rec = evaluate_integration_asset(ctx, &integ, now).await?;
        ctx.db.insert_asset_health(&rec)?;
        records.push(rec);
    }

    let mut summary = summarize_health(ctx.catalog_id, records);
    if !errors.is_empty() {
        summary.status = "partial".to_string();
        summary.errors = errors;
    }
    Ok(summary)
}

fn unreachable_dedup_key(catalog_id: &str) -> String {
    format!("health_catalog_unreachable:{catalog_id}")
}

/// Build the summary for a catalog whose listing failed, and raise one deduped alert for it.
/// No asset records are written and no score is reported.
async fn unreachable_summary(ctx: &HealthEvalContext<'_>, raw_error: &str) -> HealthSummary {
    let error = redact_secrets(raw_error);
    tracing::warn!(catalog = %ctx.catalog_id, "health: catalog unreachable: {error}");
    let alert = NewAlert {
        severity: AlertSeverity::Critical,
        category: AlertCategory::Integration,
        catalog_id: Some(ctx.catalog_id.to_string()),
        asset_fqn: None,
        title: format!("Catalog {} is unreachable", ctx.catalog_id),
        message: format!(
            "Health could not be evaluated because listing the catalog failed: {error}"
        ),
        details_json: serde_json::json!({ "error": error }),
    }
    .with_dedup_key(unreachable_dedup_key(ctx.catalog_id));
    if let Err(e) = ctx.alerts.emit_and_deliver_dedup(alert).await {
        tracing::warn!(catalog = %ctx.catalog_id, "health: failed to emit unreachable alert: {}", redact_secrets(&e.to_string()));
    }
    let mut summary = summarize_health(ctx.catalog_id, Vec::new());
    summary.average_score = 0.0;
    summary.status = "unreachable".to_string();
    summary.error = Some(error);
    summary
}

async fn evaluate_table_asset(
    ctx: &HealthEvalContext<'_>,
    fqn: &str,
    metadata: &TableMetadata,
    now: DateTime<Utc>,
) -> Result<AssetHealthRecord> {
    let mut issues: Vec<HealthIssue> = Vec::new();
    let mut alerts_to_emit: Vec<NewAlert> = Vec::new();

    // Inspect attached code (if any) on current main snapshot
    let code_res = find_code(ctx.router, metadata, None).await?;
    let mut manifest_opt: Option<Manifest> = None;
    let mut asset_kind = "table".to_string();

    // ---- 1. Contract Score (25%) ----
    let mut contract_score: i64 = 100;
    let mut unsigned_writes_count: i64 = 0;

    // Count historical unmanaged writes across snapshots for observability
    for snap in &metadata.snapshots {
        let has_stats = metadata.statistics_for(snap.snapshot_id).is_some();
        let has_sha = snap
            .summary
            .additional_properties
            .contains_key("table-code.sha256");
        let is_replace = snap.summary.operation.as_deref() == Some("replace");
        if !has_stats && !has_sha && !is_replace {
            unsigned_writes_count += 1;
        }
    }

    match code_res {
        Ok(code) => {
            asset_kind = "mv".to_string();
            if let Ok(bundle) = Bundle::unpack(&code.payload) {
                manifest_opt = bundle.manifest().ok();
            }
            match verify_signature_raw(&code.payload, &code.properties) {
                Ok(signer) => match ctx.keyring.get_by_pubkey(&signer) {
                    Some(k) => match k.status {
                        KeyStatus::Active => {}
                        KeyStatus::HistoricalVerifyOnly => {
                            contract_score = (contract_score - 10).max(0);
                            issues.push(HealthIssue {
                                severity: "info".into(),
                                category: "contract".into(),
                                code: "historical_signer".into(),
                                message: format!(
                                    "Current snapshot signed by HISTORICAL_VERIFY_ONLY key {}",
                                    k.key_id
                                ),
                            });
                        }
                        KeyStatus::Revoked => {
                            contract_score = 0;
                            unsigned_writes_count = unsigned_writes_count.max(1);
                            let msg = format!(
                                "Current snapshot on {fqn} is signed by REVOKED key {}",
                                k.key_id
                            );
                            issues.push(HealthIssue {
                                severity: "critical".into(),
                                category: "unsigned_write".into(),
                                code: "revoked_signer".into(),
                                message: msg.clone(),
                            });
                            alerts_to_emit.push(NewAlert {
                                severity: AlertSeverity::Critical,
                                category: AlertCategory::UnsignedWrite,
                                catalog_id: Some(ctx.catalog_id.to_string()),
                                asset_fqn: Some(fqn.to_string()),
                                title: format!("Revoked signer detected on {fqn}"),
                                message: msg,
                                details_json: serde_json::json!({ "key_id": k.key_id, "signer": signer }),
                            });
                        }
                    },
                    None => {
                        contract_score = (contract_score - 30).max(0);
                        issues.push(HealthIssue {
                            severity: "warning".into(),
                            category: "contract".into(),
                            code: "unregistered_signer".into(),
                            message: format!(
                                "Current snapshot signer {}... is not registered in keyring",
                                signer.chars().take(12).collect::<String>()
                            ),
                        });
                    }
                },
                Err(e) => {
                    contract_score = 0;
                    unsigned_writes_count = unsigned_writes_count.max(1);
                    let msg = format!("Bundle signature verification failed on {fqn}: {e}");
                    issues.push(HealthIssue {
                        severity: "critical".into(),
                        category: "unsigned_write".into(),
                        code: "invalid_signature".into(),
                        message: msg.clone(),
                    });
                    alerts_to_emit.push(NewAlert {
                        severity: AlertSeverity::Critical,
                        category: AlertCategory::UnsignedWrite,
                        catalog_id: Some(ctx.catalog_id.to_string()),
                        asset_fqn: Some(fqn.to_string()),
                        title: format!("Invalid bundle signature on {fqn}"),
                        message: msg,
                        details_json: serde_json::json!({}),
                    });
                }
            }
        }
        Err(NoCodeReason::NoSnapshots) => {
            contract_score = 80;
            issues.push(HealthIssue {
                severity: "info".into(),
                category: "contract".into(),
                code: "no_snapshots".into(),
                message: "Table has no snapshots yet".into(),
            });
        }
        Err(NoCodeReason::UnmanagedWrite(sid)) => {
            unsigned_writes_count = unsigned_writes_count.max(1);
            // Integration-ingested tables carry explicit integration provenance
            let is_integration_write = metadata
                .snapshot_by_id(sid)
                .map(|s| {
                    s.summary
                        .additional_properties
                        .contains_key("iceage.integration_id")
                })
                .unwrap_or(false);
            if is_integration_write {
                contract_score = 95;
            } else {
                contract_score = 55;
                let msg =
                    format!("Snapshot {sid} on {fqn} was written without attached table code");
                issues.push(HealthIssue {
                    severity: "warning".into(),
                    category: "unsigned_write".into(),
                    code: "unmanaged_write".into(),
                    message: msg.clone(),
                });
                alerts_to_emit.push(NewAlert {
                    severity: AlertSeverity::Warning,
                    category: AlertCategory::UnsignedWrite,
                    catalog_id: Some(ctx.catalog_id.to_string()),
                    asset_fqn: Some(fqn.to_string()),
                    title: format!("Unmanaged write detected on {fqn}"),
                    message: msg,
                    details_json: serde_json::json!({ "snapshot_id": sid }),
                });
            }
        }
        Err(NoCodeReason::StrippedStats(sid)) => {
            unsigned_writes_count = unsigned_writes_count.max(1);
            contract_score = 20;
            let msg = format!(
                "Snapshot {sid} on {fqn} carries table-code.sha256 but its Puffin statistics file was stripped"
            );
            issues.push(HealthIssue {
                severity: "critical".into(),
                category: "unsigned_write".into(),
                code: "stripped_stats".into(),
                message: msg.clone(),
            });
            alerts_to_emit.push(NewAlert {
                severity: AlertSeverity::Critical,
                category: AlertCategory::UnsignedWrite,
                catalog_id: Some(ctx.catalog_id.to_string()),
                asset_fqn: Some(fqn.to_string()),
                title: format!("Stripped Puffin statistics on {fqn}"),
                message: msg,
                details_json: serde_json::json!({ "snapshot_id": sid }),
            });
        }
        Err(NoCodeReason::Expired(sid)) => {
            contract_score = 40;
            issues.push(HealthIssue {
                severity: "warning".into(),
                category: "contract".into(),
                code: "expired_code_snapshot".into(),
                message: format!("Code-carrying snapshot {sid} has expired"),
            });
        }
    }

    // Check schema_contract drift if manifest declares one
    if let Some(ref m) = manifest_opt {
        if let Some(ref contract) = m.schema_contract {
            let drift_issues = check_schema_contract_drift(metadata, contract);
            if !drift_issues.is_empty() {
                let is_breaking = drift_issues.iter().any(|(_, brk)| *brk);
                let penalty = if is_breaking { 50 } else { 25 };
                contract_score = (contract_score - penalty).max(0);
                let joined: Vec<String> = drift_issues.into_iter().map(|(msg, _)| msg).collect();
                let msg = format!("Schema contract drift on {fqn}: {}", joined.join("; "));
                issues.push(HealthIssue {
                    severity: if is_breaking { "critical" } else { "warning" }.into(),
                    category: "drift".into(),
                    code: "schema_contract_drift".into(),
                    message: msg.clone(),
                });
                alerts_to_emit.push(NewAlert {
                    severity: if is_breaking {
                        AlertSeverity::Critical
                    } else {
                        AlertSeverity::Warning
                    },
                    category: AlertCategory::Drift,
                    catalog_id: Some(ctx.catalog_id.to_string()),
                    asset_fqn: Some(fqn.to_string()),
                    title: format!("Schema contract drift on {fqn}"),
                    message: msg,
                    details_json: serde_json::json!({ "compatibility": contract.compatibility }),
                });
            }
        }
    }

    // ---- 2. Freshness Score (30%) ----
    let mut freshness_score: i64 = 100;
    if let Some(ref m) = manifest_opt {
        if let Some(ref sched_expr) = m.schedule {
            // A scheduled run that found nothing to change is as fresh as a commit (B5).
            let main = metadata.current_snapshot();
            let last_ms = main.map(|s| s.timestamp_ms).max(unchanged_run_ms(
                &ctx.db,
                ctx.catalog_id,
                fqn,
                main.map(|s| s.snapshot_id),
            ));
            freshness_score = evaluate_schedule_freshness(
                fqn,
                sched_expr,
                last_ms,
                now,
                ctx.catalog_id,
                &mut issues,
                &mut alerts_to_emit,
            );
        }
    } else if metadata.current_snapshot().is_none() {
        freshness_score = 80;
    }

    // ---- 3. Quality Score (30%) ----
    let mut quality_score: i64 = 100;
    let anomaly_deduction = evaluate_volume_anomaly(
        fqn,
        metadata,
        manifest_opt
            .as_ref()
            .map(|m| m.after.as_slice())
            .unwrap_or(&[]),
        ctx.catalog_id,
        &mut issues,
        &mut alerts_to_emit,
    );
    quality_score = (quality_score - anomaly_deduction).max(0);

    if let Some(ref m) = manifest_opt {
        if !m.gates.is_empty() && metadata.current_snapshot().is_some() {
            let bridge = CatalogBridge {
                catalog_id: ctx.catalog_id,
                rest: ctx.rest,
                router: ctx.router,
                sail: ctx.sail,
            };
            let arrow_only_gates = filter_health_gates(&m.gates, ctx.sail.is_some());
            if !arrow_only_gates.is_empty() {
                let batches_opt = if ctx.sail.is_none() {
                    scan_table(ctx.router, metadata, None, Some(10_000))
                        .await
                        .ok()
                } else {
                    None
                };
                if let Ok(failures) = bridge
                    .check_gates(fqn, None, batches_opt.as_deref(), &arrow_only_gates)
                    .await
                {
                    if !failures.is_empty() {
                        quality_score = (quality_score - 50).max(0);
                        let msg = format!("Quality gates failed on {fqn}: {}", failures.join(", "));
                        issues.push(HealthIssue {
                            severity: "critical".into(),
                            category: "quality".into(),
                            code: "gate_failure".into(),
                            message: msg.clone(),
                        });
                        alerts_to_emit.push(NewAlert {
                            severity: AlertSeverity::Critical,
                            category: AlertCategory::Quality,
                            catalog_id: Some(ctx.catalog_id.to_string()),
                            asset_fqn: Some(fqn.to_string()),
                            title: format!("Quality gate failure on {fqn}"),
                            message: msg,
                            details_json: serde_json::json!({ "failures": failures }),
                        });
                    }
                }
            }
        }
    }

    // ---- 4. Maintenance Score (15%) ----
    let mut maintenance_score: i64 = 100;
    let max_branch_age_hours = resolve_guardrail_for_target(&ctx.db, ctx.catalog_id, Some(fqn))
        .map(|g| g.max_branch_age_hours)
        .unwrap_or(24);
    let now_ms = now.timestamp_millis();
    let max_age_ms = max_branch_age_hours * 3_600_000;

    let mut stale_branches_count: i64 = 0;
    for (ref_name, snap_ref) in &metadata.refs {
        if ref_name == "main" {
            continue;
        }
        // Tags (release markers, audit points) are long-lived by design; only branches can be
        // stale. An empty type counts as a branch, which is the Iceberg default for a ref.
        if !(snap_ref.ref_type.is_empty() || snap_ref.ref_type == "branch") {
            continue;
        }
        if let Some(snap) = metadata.snapshot_by_id(snap_ref.snapshot_id) {
            let age_ms = now_ms.saturating_sub(snap.timestamp_ms);
            if age_ms > max_age_ms {
                stale_branches_count += 1;
                let age_hours = age_ms as f64 / 3_600_000.0;
                let msg = format!(
                    "Branch '{ref_name}' on {fqn} is {:.1}h old (exceeds {max_branch_age_hours}h limit)",
                    age_hours
                );
                issues.push(HealthIssue {
                    severity: "warning".into(),
                    category: "branch_age".into(),
                    code: "stale_branch".into(),
                    message: msg.clone(),
                });
                alerts_to_emit.push(NewAlert {
                    severity: AlertSeverity::Warning,
                    category: AlertCategory::BranchAge,
                    catalog_id: Some(ctx.catalog_id.to_string()),
                    asset_fqn: Some(fqn.to_string()),
                    title: format!("Stale branch '{ref_name}' on {fqn}"),
                    message: msg,
                    details_json: serde_json::json!({
                        "branch": ref_name,
                        "age_hours": age_hours,
                        "max_branch_age_hours": max_branch_age_hours,
                    }),
                });
            }
        }
    }
    if stale_branches_count > 0 {
        maintenance_score = (maintenance_score - stale_branches_count * 45).max(0);
    }

    if metadata.snapshots.len() > 25 {
        maintenance_score = (maintenance_score - 30).max(0);
        issues.push(HealthIssue {
            severity: "warning".into(),
            category: "maintenance".into(),
            code: "uncompacted_snapshots".into(),
            message: format!(
                "{} snapshots present on {fqn} (> 25); snapshot expiration/compaction recommended",
                metadata.snapshots.len()
            ),
        });
    }

    if metadata.is_held() {
        maintenance_score = (maintenance_score - 25).max(0);
        issues.push(HealthIssue {
            severity: "warning".into(),
            category: "maintenance".into(),
            code: "table_held".into(),
            message: format!("Table {fqn} has table-code.hold=true; scheduled refreshes paused"),
        });
    }

    let score = ((0.30 * freshness_score as f64)
        + (0.30 * quality_score as f64)
        + (0.25 * contract_score as f64)
        + (0.15 * maintenance_score as f64))
        .round()
        .clamp(0.0, 100.0) as i64;

    if score < 70 {
        let sev = if score < 40 {
            AlertSeverity::Critical
        } else {
            AlertSeverity::Warning
        };
        let cat = if contract_score <= freshness_score && contract_score <= quality_score {
            AlertCategory::UnsignedWrite
        } else if quality_score <= freshness_score {
            AlertCategory::Quality
        } else {
            AlertCategory::Freshness
        };
        alerts_to_emit.push(
            NewAlert {
                severity: sev,
                category: cat,
                catalog_id: Some(ctx.catalog_id.to_string()),
                asset_fqn: Some(fqn.to_string()),
                title: format!("Asset health degraded on {fqn}"),
                message: issues
                    .iter()
                    .map(|i| i.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; "),
                details_json: serde_json::json!({
                    "score": score,
                    "freshness_score": freshness_score,
                    "quality_score": quality_score,
                    "contract_score": contract_score,
                    "maintenance_score": maintenance_score,
                }),
            }
            .with_dedup_key(format!("health_degraded:{fqn}")),
        );
    }

    for alert in alerts_to_emit {
        if let Err(e) = ctx.alerts.emit_and_deliver_dedup(alert).await {
            tracing::warn!(catalog = %ctx.catalog_id, "health: failed to emit alert: {}", redact_secrets(&e.to_string()));
        }
    }

    Ok(AssetHealthRecord {
        id: StateDb::new_id(),
        catalog_id: ctx.catalog_id.to_string(),
        asset_fqn: fqn.to_string(),
        asset_kind,
        score,
        freshness_score,
        quality_score,
        contract_score,
        maintenance_score,
        stale_branches_count,
        unsigned_writes_count,
        issues_json: serde_json::to_value(&issues)?,
        checked_at: now.to_rfc3339(),
    })
}

async fn evaluate_integration_asset(
    ctx: &HealthEvalContext<'_>,
    integ: &IntegrationRecord,
    now: DateTime<Utc>,
) -> Result<AssetHealthRecord> {
    let fqn = format!("integration:{}", integ.name);
    let mut issues = Vec::new();
    let mut alerts_to_emit = Vec::new();

    let last_run_ms = integ
        .last_run_at
        .as_deref()
        .and_then(|ts| DateTime::parse_from_rfc3339(ts).ok())
        .map(|dt| dt.timestamp_millis());

    let freshness_score = if let Some(ref sched_expr) = integ.schedule {
        evaluate_schedule_freshness(
            &fqn,
            sched_expr,
            last_run_ms,
            now,
            ctx.catalog_id,
            &mut issues,
            &mut alerts_to_emit,
        )
    } else if last_run_ms.is_none() {
        80
    } else {
        100
    };

    let runs = ctx.db.list_integration_runs(&integ.id).unwrap_or_default();
    let mut quality_score = 100i64;
    if let Some(latest) = runs.first() {
        if latest.status == "FAILED" {
            quality_score = 20;
            let msg = format!(
                "Latest run of integration '{}' failed: {}",
                integ.name,
                latest.error.as_deref().unwrap_or("unknown error")
            );
            issues.push(HealthIssue {
                severity: "critical".into(),
                category: "integration".into(),
                code: "integration_run_failed".into(),
                message: msg.clone(),
            });
            alerts_to_emit.push(NewAlert {
                severity: AlertSeverity::Critical,
                category: AlertCategory::Integration,
                catalog_id: Some(ctx.catalog_id.to_string()),
                asset_fqn: Some(fqn.clone()),
                title: format!("Integration '{}' health critical", integ.name),
                message: msg,
                details_json: serde_json::json!({ "integration_id": integ.id }),
            });
        }
    }

    let contract_score = if integ.enabled { 100 } else { 75 };
    let maintenance_score = 100;
    let score = ((0.30 * freshness_score as f64)
        + (0.30 * quality_score as f64)
        + (0.25 * contract_score as f64)
        + (0.15 * maintenance_score as f64))
        .round()
        .clamp(0.0, 100.0) as i64;

    for alert in alerts_to_emit {
        if let Err(e) = ctx.alerts.emit_and_deliver_dedup(alert).await {
            tracing::warn!(catalog = %ctx.catalog_id, "health: failed to emit alert: {}", redact_secrets(&e.to_string()));
        }
    }

    Ok(AssetHealthRecord {
        id: StateDb::new_id(),
        catalog_id: ctx.catalog_id.to_string(),
        asset_fqn: fqn,
        asset_kind: "integration".to_string(),
        score,
        freshness_score,
        quality_score,
        contract_score,
        maintenance_score,
        stale_branches_count: 0,
        unsigned_writes_count: 0,
        issues_json: serde_json::to_value(&issues)?,
        checked_at: now.to_rfc3339(),
    })
}

fn filter_health_gates(gates: &[serde_json::Value], has_sail: bool) -> Vec<serde_json::Value> {
    gates
        .iter()
        .filter(|g| {
            let chk = g.get("check").and_then(|v| v.as_str()).unwrap_or("");
            !matches!(chk, "plugin") && (chk != "sql_assert" || has_sail)
        })
        .cloned()
        .collect()
}

/// When the scheduler last ran this table and found its output equal to `main`, provided `main`
/// is still the snapshot it compared against.
fn unchanged_run_ms(
    db: &StateDb,
    catalog_id: &str,
    fqn: &str,
    main_snapshot: Option<i64>,
) -> Option<i64> {
    let v = db
        .get_kv(&iceage_cicd::scheduler::sched_key(catalog_id, fqn))
        .ok()??;
    if v.get("main_snapshot").and_then(|x| x.as_i64()) != main_snapshot {
        return None;
    }
    v.get("checked_at_ms")?.as_i64()
}

fn evaluate_schedule_freshness(
    fqn: &str,
    sched_expr: &str,
    last_run_ms: Option<i64>,
    now: DateTime<Utc>,
    catalog_id: &str,
    issues: &mut Vec<HealthIssue>,
    alerts: &mut Vec<NewAlert>,
) -> i64 {
    let Ok(sched) = cron::parse(sched_expr) else {
        issues.push(HealthIssue {
            severity: "warning".into(),
            category: "freshness".into(),
            code: "invalid_schedule".into(),
            message: format!("Invalid schedule expression {sched_expr:?} on {fqn}"),
        });
        return 70;
    };

    let due = cron::is_due(sched_expr, last_run_ms, Some(now)).unwrap_or(false);
    if !due {
        return 100;
    }

    let Some(last_ms) = last_run_ms else {
        let msg = format!("Scheduled asset {fqn} ({sched_expr}) has never run");
        issues.push(HealthIssue {
            severity: "warning".into(),
            category: "freshness".into(),
            code: "sla_never_ran".into(),
            message: msg.clone(),
        });
        alerts.push(NewAlert {
            severity: AlertSeverity::Warning,
            category: AlertCategory::Freshness,
            catalog_id: Some(catalog_id.to_string()),
            asset_fqn: Some(fqn.to_string()),
            title: format!("Freshness SLA breach on {fqn}"),
            message: msg,
            details_json: serde_json::json!({ "schedule": sched_expr }),
        });
        return 40;
    };

    let period_secs = match sched.interval_seconds {
        Some(s) => s.max(60),
        None => {
            if let (Ok(prev), Ok(next)) = (
                cron::previous_fire(sched_expr, Some(now)),
                cron::next_fire(sched_expr, Some(now), None),
            ) {
                (next - prev).num_seconds().max(60)
            } else {
                3600
            }
        }
    };

    let prev_expected_ms = cron::previous_fire(sched_expr, Some(now))
        .map(|dt| dt.timestamp_millis())
        .unwrap_or_else(|_| now.timestamp_millis() - period_secs * 1000);
    let lag_secs = ((now.timestamp_millis() - last_ms).max(0)) / 1000;
    let overdue_secs = ((prev_expected_ms - last_ms).max(0)) / 1000;
    let ratio = (lag_secs as f64) / (period_secs as f64);

    let score = if ratio >= 5.0 {
        0
    } else if ratio >= 3.0 {
        20
    } else if ratio >= 1.5 {
        45
    } else {
        65
    };

    let severity = if score <= 20 {
        AlertSeverity::Critical
    } else {
        AlertSeverity::Warning
    };
    let msg = format!(
        "Freshness SLA breach on {fqn}: schedule '{sched_expr}' overdue by {}s (lag={}s, period={}s)",
        overdue_secs.max(lag_secs),
        lag_secs,
        period_secs
    );
    issues.push(HealthIssue {
        severity: severity.as_str().to_string(),
        category: "freshness".into(),
        code: "sla_breach".into(),
        message: msg.clone(),
    });
    alerts.push(NewAlert {
        severity,
        category: AlertCategory::Freshness,
        catalog_id: Some(catalog_id.to_string()),
        asset_fqn: Some(fqn.to_string()),
        title: format!("Freshness SLA breach on {fqn}"),
        message: msg,
        details_json: serde_json::json!({
            "schedule": sched_expr,
            "lag_seconds": lag_secs,
            "period_seconds": period_secs,
        }),
    });

    score
}

fn evaluate_volume_anomaly(
    fqn: &str,
    metadata: &TableMetadata,
    after_rules: &[AfterRule],
    catalog_id: &str,
    issues: &mut Vec<HealthIssue>,
    alerts: &mut Vec<NewAlert>,
) -> i64 {
    // Walk main-line history to extract trailing `total-records` series
    let mut history_rev: Vec<i64> = Vec::new();
    let mut walk = metadata
        .refs
        .get("main")
        .map(|r| r.snapshot_id)
        .or(metadata.current_snapshot_id);
    let mut visited = HashSet::new();
    while let Some(sid) = walk {
        if !visited.insert(sid) || history_rev.len() >= 12 {
            break;
        }
        let Some(snap) = metadata.snapshot_by_id(sid) else {
            break;
        };
        // Live rows; a snapshot with delete files has an unknown count from its summary, so the
        // series stops there (a gap would compare non-adjacent snapshots).
        let Some(cnt) = live_record_count(&snap.summary.additional_properties) else {
            break;
        };
        history_rev.push(cnt);
        walk = snap.parent_snapshot_id;
    }

    if history_rev.len() < 2 {
        return 0;
    }

    let current = history_rev[0] as f64;
    let trailing = &history_rev[1..];
    let prev = trailing[0] as f64;
    let mean = trailing.iter().map(|&v| v as f64).sum::<f64>() / trailing.len() as f64;

    let mut deduction = 0i64;

    // Evaluate manifest `after` max_change rules against immediate predecessor
    for rule in after_rules {
        if rule.check == "max_change" {
            if let Some(limit_pct) = rule.percent {
                if prev > 0.0 {
                    let pct = ((current - prev).abs() / prev) * 100.0;
                    if pct > limit_pct {
                        deduction = deduction.max(45);
                        let msg = format!(
                            "Row volume change {:.1}% on {fqn} exceeds after.max_change limit ({limit_pct}%)",
                            pct
                        );
                        issues.push(HealthIssue {
                            severity: "warning".into(),
                            category: "quality".into(),
                            code: "after_max_change_breach".into(),
                            message: msg.clone(),
                        });
                        alerts.push(NewAlert {
                            severity: AlertSeverity::Warning,
                            category: AlertCategory::Quality,
                            catalog_id: Some(catalog_id.to_string()),
                            asset_fqn: Some(fqn.to_string()),
                            title: format!("Volume change rule breached on {fqn}"),
                            message: msg,
                            details_json: serde_json::json!({
                                "previous_records": prev,
                                "current_records": current,
                                "change_percent": pct,
                            }),
                        });
                    }
                }
            }
        }
    }

    if mean > 0.0 {
        let z_score = if trailing.len() >= 2 {
            let var = trailing
                .iter()
                .map(|&v| {
                    let d = (v as f64) - mean;
                    d * d
                })
                .sum::<f64>()
                / (trailing.len() as f64);
            let stddev = var.sqrt();
            if stddev > 0.0 {
                Some((current - mean) / stddev)
            } else {
                None
            }
        } else {
            None
        };

        let drop_pct = ((mean - current) / mean) * 100.0;
        let spike_pct = ((current - mean) / mean) * 100.0;

        if drop_pct >= 50.0 || (drop_pct >= 20.0 && z_score.map(|z| z <= -2.5).unwrap_or(false)) {
            let penalty = if drop_pct >= 80.0 { 70 } else { 55 };
            deduction = deduction.max(penalty);
            let msg = format!(
                "Row volume anomaly drop on {fqn}: current={current:.0}, trailing_mean={mean:.1} (-{drop_pct:.1}%{})",
                z_score.map(|z| format!(", z={z:.2}")).unwrap_or_default()
            );
            issues.push(HealthIssue {
                severity: "critical".into(),
                category: "quality".into(),
                code: "volume_anomaly_drop".into(),
                message: msg.clone(),
            });
            alerts.push(NewAlert {
                severity: AlertSeverity::Critical,
                category: AlertCategory::Quality,
                catalog_id: Some(catalog_id.to_string()),
                asset_fqn: Some(fqn.to_string()),
                title: format!("Volume anomaly drop detected on {fqn}"),
                message: msg,
                details_json: serde_json::json!({
                    "current_records": current,
                    "trailing_mean": mean,
                    "drop_percent": drop_pct,
                    "z_score": z_score,
                }),
            });
        } else if spike_pct >= 300.0
            || (spike_pct >= 50.0 && z_score.map(|z| z >= 3.0).unwrap_or(false))
        {
            deduction = deduction.max(35);
            let msg = format!(
                "Row volume anomaly spike on {fqn}: current={current:.0}, trailing_mean={mean:.1} (+{spike_pct:.1}%{})",
                z_score.map(|z| format!(", z={z:.2}")).unwrap_or_default()
            );
            issues.push(HealthIssue {
                severity: "warning".into(),
                category: "quality".into(),
                code: "volume_anomaly_spike".into(),
                message: msg.clone(),
            });
            alerts.push(NewAlert {
                severity: AlertSeverity::Warning,
                category: AlertCategory::Quality,
                catalog_id: Some(catalog_id.to_string()),
                asset_fqn: Some(fqn.to_string()),
                title: format!("Volume anomaly spike detected on {fqn}"),
                message: msg,
                details_json: serde_json::json!({
                    "current_records": current,
                    "trailing_mean": mean,
                    "spike_percent": spike_pct,
                    "z_score": z_score,
                }),
            });
        }
    }

    deduction
}

fn check_schema_contract_drift(
    metadata: &TableMetadata,
    contract: &SchemaContract,
) -> Vec<(String, bool)> {
    let Some(cur_schema) = metadata.current_schema() else {
        return Vec::new();
    };
    let actual: BTreeMap<&str, (&str, bool)> = cur_schema
        .fields
        .iter()
        .map(|f| {
            let ty = f.field_type.as_str().unwrap_or("complex");
            (f.name.as_str(), (ty, f.required))
        })
        .collect();

    let mut diffs = Vec::new();
    let compat = contract.compatibility.as_str();
    let mut declared_names = HashSet::new();

    for c in &contract.columns {
        declared_names.insert(c.name.as_str());
        match actual.get(c.name.as_str()) {
            None => {
                diffs.push((format!("missing contracted column '{}'", c.name), true));
            }
            Some((actual_ty, _)) => {
                if !types_compatible(&c.data_type, actual_ty) {
                    diffs.push((
                        format!(
                            "column '{}' type '{}' drifted from contracted '{}'",
                            c.name, actual_ty, c.data_type
                        ),
                        compat != "breaking_allowed",
                    ));
                }
            }
        }
    }

    if compat == "strict" {
        for name in actual.keys() {
            if !declared_names.contains(name) {
                diffs.push((
                    format!("undeclared column '{name}' violates strict schema_contract"),
                    false,
                ));
            }
        }
    }

    diffs
}

fn types_compatible(contract_ty: &str, iceberg_ty: &str) -> bool {
    let norm = |s: &str| match s.trim().to_ascii_lowercase().as_str() {
        "int64" | "long" => "long",
        "int32" | "int" => "int",
        "float64" | "double" => "double",
        "float32" | "float" => "float",
        "bool" | "boolean" => "boolean",
        "utf8" | "large_string" | "string" => "string",
        "date32" | "date" => "date",
        other => {
            if other == "timestamp" {
                "timestamp"
            } else {
                "other"
            }
        }
    };
    let a = norm(contract_ty);
    let b = norm(iceberg_ty);
    if a == "other" || b == "other" {
        contract_ty.eq_ignore_ascii_case(iceberg_ty)
    } else {
        a == b
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone};
    use iceage_core::bundle::SchemaContractColumn;
    use iceage_core::keyring::{sign_bundle, signing_key_from_hex};
    use iceage_core::puffin::{self, build_statistics_file_metadata, Blob};
    use iceage_storage::iceberg::{
        IcebergField, IcebergSchema, Snapshot, SnapshotRef, SnapshotSummary,
    };
    use object_store::memory::InMemory;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use uuid::Uuid;

    async fn spawn_health_mock_rest(tables: HashMap<String, TableMetadata>) -> String {
        let state = Arc::new(Mutex::new(tables));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let st = state.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    loop {
                        let n = match sock.read(&mut tmp).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let hdr = String::from_utf8_lossy(&buf);
                    let first = hdr.lines().next().unwrap_or("");
                    let path = first.split_whitespace().nth(1).unwrap_or("");
                    let path_clean = path.split('?').next().unwrap_or(path);
                    let segs: Vec<&str> = path_clean.trim_start_matches('/').split('/').collect();

                    let (status, body) = {
                        let guard = st.lock().unwrap();
                        if segs == ["v1", "namespaces"] {
                            let mut nss = std::collections::BTreeSet::new();
                            for fqn in guard.keys() {
                                if let Some((ns, _)) = fqn.rsplit_once('.') {
                                    nss.insert(ns.to_string());
                                }
                            }
                            let list: Vec<Vec<String>> = nss.into_iter().map(|n| vec![n]).collect();
                            ("200 OK", serde_json::json!({ "namespaces": list }))
                        } else if segs.len() == 4 && segs[3] == "tables" {
                            let ns = segs[2];
                            let idents: Vec<serde_json::Value> = guard
                                .keys()
                                .filter_map(|fqn| {
                                    let (tns, tname) = fqn.rsplit_once('.')?;
                                    if tns == ns {
                                        Some(
                                            serde_json::json!({ "namespace": [ns], "name": tname }),
                                        )
                                    } else {
                                        None
                                    }
                                })
                                .collect();
                            ("200 OK", serde_json::json!({ "identifiers": idents }))
                        } else if segs.len() == 4 && segs[3] == "views" {
                            ("200 OK", serde_json::json!({ "identifiers": [] }))
                        } else if segs.len() == 5 && segs[3] == "tables" {
                            let fqn = format!("{}.{}", segs[2], segs[4]);
                            // Test hooks: `*_boom` tables answer 500, `*_ghost` tables 404 (listed, then dropped).
                            if segs[4].ends_with("_boom") {
                                (
                                    "500 Internal Server Error",
                                    serde_json::json!({"error": "boom password=hunter2"}),
                                )
                            } else if segs[4].ends_with("_ghost") {
                                ("404 Not Found", serde_json::json!({"error": "gone"}))
                            } else {
                                match guard.get(&fqn) {
                                    Some(meta) => (
                                        "200 OK",
                                        serde_json::json!({
                                            "metadata-location": format!("{}/metadata/0.json", meta.location),
                                            "metadata": meta,
                                            "config": {}
                                        }),
                                    ),
                                    None => {
                                        ("404 Not Found", serde_json::json!({"error": "not found"}))
                                    }
                                }
                            }
                        } else {
                            ("404 Not Found", serde_json::json!({"error": "unhandled"}))
                        }
                    };

                    let bytes = serde_json::to_vec(&body).unwrap();
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        bytes.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.write_all(&bytes).await;
                });
            }
        });

        format!("http://{addr}")
    }

    #[allow(clippy::too_many_arguments)]
    async fn build_signed_mv_meta(
        router: &StorageRouter,
        fqn: &str,
        priv_hex: &str,
        schedule: Option<&str>,
        contract: Option<SchemaContract>,
        record_counts: &[i64],
        snap_timestamps_ms: &[i64],
        stale_branch: Option<(&str, i64)>,
    ) -> TableMetadata {
        let sk = signing_key_from_hex(priv_hex).unwrap();
        let mut files = BTreeMap::new();
        let manifest_val = serde_json::json!({
            "name": fqn.replace('.', "_"),
            "version": "1.0.0",
            "kind": "sql",
            "target": fqn,
            "entrypoint": "q.sql",
            "inputs": {},
            "schedule": schedule,
            "schema_contract": contract,
        });
        files.insert(
            "manifest.json".into(),
            serde_json::to_vec(&manifest_val).unwrap(),
        );
        files.insert("q.sql".into(), b"SELECT 1 AS id".to_vec());
        let bundle = Bundle::new(files).unwrap();
        let signed = sign_bundle(&bundle, &sk).unwrap();
        let packed = bundle.pack().unwrap();

        let mut snapshots = Vec::new();
        let mut statistics = Vec::new();
        let mut parent = None;
        for (idx, (&cnt, &ts)) in record_counts
            .iter()
            .zip(snap_timestamps_ms.iter())
            .enumerate()
        {
            let sid = (idx + 1) as i64 * 100;
            let seq = (idx + 1) as i64;
            snapshots.push(Snapshot {
                snapshot_id: sid,
                parent_snapshot_id: parent,
                sequence_number: seq,
                timestamp_ms: ts,
                manifest_list: String::new(),
                summary: SnapshotSummary {
                    operation: Some("overwrite".into()),
                    // As Iceberg writers record it: no delete files.
                    additional_properties: BTreeMap::from([
                        ("total-records".into(), cnt.to_string()),
                        ("total-delete-files".into(), "0".into()),
                    ]),
                },
                schema_id: Some(0),
            });
            parent = Some(sid);
        }

        let main_sid = snapshots.last().unwrap().snapshot_id;
        let blob = Blob::new_table_code(main_sid, snapshots.len() as i64, packed, signed);
        let (pbytes, footer) = puffin::write(std::slice::from_ref(&blob), "iceage 0.1").unwrap();
        let spath = format!(
            "s3://warehouse/{}/metadata/{main_sid}.stats",
            fqn.replace('.', "/")
        );
        router.put_bytes(&spath, pbytes.clone()).await.unwrap();
        statistics.push(build_statistics_file_metadata(
            main_sid,
            spath,
            pbytes.len(),
            footer,
            &[blob],
        ));

        let mut refs = BTreeMap::from([(
            "main".into(),
            SnapshotRef {
                snapshot_id: main_sid,
                ref_type: "branch".into(),
                max_ref_age_ms: None,
            },
        )]);
        if let Some((bname, b_ts)) = stale_branch {
            let b_sid = 9999;
            snapshots.push(Snapshot {
                snapshot_id: b_sid,
                parent_snapshot_id: Some(main_sid),
                sequence_number: 99,
                timestamp_ms: b_ts,
                manifest_list: String::new(),
                summary: SnapshotSummary::default(),
                schema_id: Some(0),
            });
            refs.insert(
                bname.into(),
                SnapshotRef {
                    snapshot_id: b_sid,
                    ref_type: "branch".into(),
                    max_ref_age_ms: None,
                },
            );
        }

        TableMetadata {
            format_version: 2,
            table_uuid: Uuid::new_v4().to_string(),
            location: format!("s3://warehouse/{}", fqn.replace('.', "/")),
            last_sequence_number: snapshots.len() as i64,
            last_updated_ms: *snap_timestamps_ms.last().unwrap_or(&0),
            last_column_id: 1,
            current_schema_id: 0,
            schemas: vec![IcebergSchema {
                schema_type: "struct".into(),
                schema_id: 0,
                fields: vec![IcebergField {
                    id: 1,
                    name: "id".into(),
                    required: true,
                    field_type: serde_json::json!("long"),
                    doc: None,
                }],
            }],
            current_snapshot_id: Some(main_sid),
            snapshots,
            properties: BTreeMap::new(),
            refs,
            partitioning: Default::default(),
            statistics,
        }
    }

    #[tokio::test]
    async fn asset_health_detects_sla_breach_anomaly_unmanaged_revoked_drift_and_stale_branch() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://warehouse/", mem);

        let mut kr = Keyring::default();
        let (_k_active, priv_active) = kr.generate_key("ci-active", "eng").unwrap();

        let (k_rev, priv_rev) = kr.generate_key("ci-revoked", "eng").unwrap();
        kr.revoke_key(&k_rev.key_id, "key leaked").unwrap();

        let now = Utc.with_ymd_and_hms(2026, 12, 20, 10, 20, 0).unwrap();
        let recent_ms = (now - Duration::minutes(2)).timestamp_millis();
        let old_ms = (now - Duration::hours(4)).timestamp_millis();
        let stale_branch_ms = (now - Duration::hours(36)).timestamp_millis();

        let mut tables = HashMap::new();

        // 1. Healthy MV
        tables.insert(
            "mart.healthy".into(),
            build_signed_mv_meta(
                &router,
                "mart.healthy",
                &priv_active,
                Some("*/15 * * * *"),
                None,
                &[100, 102, 105],
                &[recent_ms - 120_000, recent_ms - 60_000, recent_ms],
                None,
            )
            .await,
        );

        // 2. Freshness SLA breach + Stale branch (> 24h)
        tables.insert(
            "mart.stale_sla".into(),
            build_signed_mv_meta(
                &router,
                "mart.stale_sla",
                &priv_active,
                Some("*/15 * * * *"),
                None,
                &[100],
                &[old_ms],
                Some(("try_abandoned", stale_branch_ms)),
            )
            .await,
        );

        // 3. Volume anomaly drop (1000 -> 1000 -> 1000 -> 100 = 90% drop)
        tables.insert(
            "mart.anomaly_drop".into(),
            build_signed_mv_meta(
                &router,
                "mart.anomaly_drop",
                &priv_active,
                None,
                None,
                &[1000, 1010, 990, 100],
                &[
                    recent_ms - 3000,
                    recent_ms - 2000,
                    recent_ms - 1000,
                    recent_ms,
                ],
                None,
            )
            .await,
        );

        // 4. Revoked signer + schema contract drift (expects 'revenue' column missing)
        let contract = SchemaContract {
            compatibility: "strict".into(),
            columns: vec![
                SchemaContractColumn {
                    name: "id".into(),
                    data_type: "long".into(),
                    nullable: false,
                },
                SchemaContractColumn {
                    name: "revenue".into(),
                    data_type: "double".into(),
                    nullable: false,
                },
            ],
        };
        tables.insert(
            "mart.revoked_drift".into(),
            build_signed_mv_meta(
                &router,
                "mart.revoked_drift",
                &priv_rev,
                None,
                Some(contract),
                &[50],
                &[recent_ms],
                None,
            )
            .await,
        );

        // 5. Unmanaged write (no Puffin stats)
        tables.insert(
            "raw.unmanaged".into(),
            TableMetadata {
                format_version: 2,
                table_uuid: "u5".into(),
                location: "s3://warehouse/raw/unmanaged".into(),
                last_sequence_number: 1,
                last_updated_ms: recent_ms,
                last_column_id: 1,
                current_schema_id: 0,
                schemas: vec![],
                current_snapshot_id: Some(500),
                snapshots: vec![Snapshot {
                    snapshot_id: 500,
                    parent_snapshot_id: None,
                    sequence_number: 1,
                    timestamp_ms: recent_ms,
                    manifest_list: String::new(),
                    summary: SnapshotSummary {
                        operation: Some("append".into()),
                        additional_properties: BTreeMap::from([
                            ("total-records".into(), "42".into()),
                            ("total-delete-files".into(), "0".into()),
                        ]),
                    },
                    schema_id: Some(0),
                }],
                properties: BTreeMap::new(),
                refs: BTreeMap::from([(
                    "main".into(),
                    SnapshotRef {
                        snapshot_id: 500,
                        ref_type: "branch".into(),
                        max_ref_age_ms: None,
                    },
                )]),
                partitioning: Default::default(),
                statistics: vec![],
            },
        );

        let rest_url = spawn_health_mock_rest(tables).await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));

        let summary = evaluate_catalog_health(&HealthEvalContext {
            db: db.clone(),
            catalog_id: "site-a",
            rest: &rest,
            router: &router,
            sail: None,
            keyring: &kr,
            alerts: &alerts,
            now: Some(now),
            namespaces: None,
        })
        .await
        .unwrap();

        assert_eq!(summary.total_assets, 5);

        let by_name: HashMap<&str, &AssetHealthRecord> = summary
            .assets
            .iter()
            .map(|a| (a.asset_fqn.as_str(), a))
            .collect();

        let healthy = by_name["mart.healthy"];
        assert_eq!(healthy.score, 100);

        let stale = by_name["mart.stale_sla"];
        assert_eq!(stale.freshness_score, 0);
        assert_eq!(stale.stale_branches_count, 1);
        assert!(stale.maintenance_score < 60);
        assert!(stale.score < 70);

        let anom = by_name["mart.anomaly_drop"];
        assert!(anom.quality_score <= 30, "quality={}", anom.quality_score);

        let rev = by_name["mart.revoked_drift"];
        assert_eq!(rev.contract_score, 0);
        assert!(rev.unsigned_writes_count >= 1);

        let unm = by_name["raw.unmanaged"];
        assert_eq!(unm.unsigned_writes_count, 1);
        assert!(unm.contract_score < 70);

        // Persisted in SQLite asset_health_snapshots
        let latest = list_latest_health(&db, Some("site-a")).unwrap();
        assert_eq!(latest.len(), 5);

        // Alerts emitted for SLA breach, stale branch, volume anomaly, revoked signer, drift, unmanaged write
        let emitted_alerts = db.list_alerts(None).unwrap();
        let categories: HashSet<&str> =
            emitted_alerts.iter().map(|a| a.category.as_str()).collect();
        assert!(categories.contains("freshness"), "cats={categories:?}");
        assert!(categories.contains("branch_age"), "cats={categories:?}");
        assert!(categories.contains("quality"), "cats={categories:?}");
        assert!(categories.contains("unsigned_write"), "cats={categories:?}");
        assert!(categories.contains("drift"), "cats={categories:?}");
    }

    /// B5: a scheduled run that found nothing to change counts as fresh while `main` is unchanged.
    #[test]
    fn unchanged_scheduled_run_counts_as_fresh_until_main_moves() {
        let db = StateDb::open_in_memory().unwrap();
        // 30 s into a minute, so the check 20 s ago is after this minute's cron fire. (With the
        // wall clock, a minute boundary inside those 20 s made the run due and the test flaky.)
        let minute_ms = Utc::now().timestamp_millis() / 60_000 * 60_000;
        let now = DateTime::<Utc>::from_timestamp_millis(minute_ms + 30_000).unwrap();
        let old_commit_ms = now.timestamp_millis() - 10 * 60_000;
        let checked_ms = now.timestamp_millis() - 20_000;
        let fresh = |last: Option<i64>| {
            let (mut issues, mut alerts) = (Vec::new(), Vec::new());
            let score = evaluate_schedule_freshness(
                "ns.t",
                "* * * * *",
                last,
                now,
                "site-a",
                &mut issues,
                &mut alerts,
            );
            (score, alerts.len())
        };

        // Without a marker, a 10-minute-old commit on a per-minute schedule is a breach.
        assert_eq!(unchanged_run_ms(&db, "site-a", "ns.t", Some(7)), None);
        let (score, alerts) = fresh(Some(old_commit_ms));
        assert!(score < 100 && alerts == 1, "score={score} alerts={alerts}");

        db.put_kv(
            &iceage_cicd::scheduler::sched_key("site-a", "ns.t"),
            &serde_json::json!({ "main_snapshot": 7, "checked_at_ms": checked_ms, "pins": {} }),
        )
        .unwrap();
        let last = Some(old_commit_ms).max(unchanged_run_ms(&db, "site-a", "ns.t", Some(7)));
        assert_eq!(last, Some(checked_ms));
        assert_eq!(fresh(last), (100, 0));

        // Once main moves, the marker no longer speaks for it.
        assert_eq!(unchanged_run_ms(&db, "site-a", "ns.t", Some(8)), None);
        assert_eq!(unchanged_run_ms(&db, "site-b", "ns.t", Some(7)), None);
    }

    #[test]
    fn quality_gate_filter_always_excludes_plugin_and_gates_sql_assert_on_sail() {
        let gates = vec![
            serde_json::json!({ "check": "min_rows", "value": 1 }),
            serde_json::json!({ "check": "plugin", "plugin": "dbt-iceage", "action": "compile_and_test" }),
            serde_json::json!({ "check": "sql_assert", "sql": "SELECT true AS ok" }),
            serde_json::json!({ "check": "not_null", "column": "id" }),
        ];

        let no_sail = filter_health_gates(&gates, false);
        let no_sail_checks: Vec<&str> = no_sail
            .iter()
            .map(|g| g["check"].as_str().unwrap())
            .collect();
        assert_eq!(no_sail_checks, vec!["min_rows", "not_null"]);

        let with_sail = filter_health_gates(&gates, true);
        let with_sail_checks: Vec<&str> = with_sail
            .iter()
            .map(|g| g["check"].as_str().unwrap())
            .collect();
        assert_eq!(with_sail_checks, vec!["min_rows", "sql_assert", "not_null"]);
    }

    #[tokio::test]
    async fn periodic_health_ticks_deduplicate_open_alerts_and_webhooks() {
        use axum::http::StatusCode;
        use axum::routing::post;
        use axum::Router;
        use iceage_cicd::alerts::UpsertWebhookRequest;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let deliveries = Arc::new(AtomicUsize::new(0));
        let deliveries_bg = deliveries.clone();

        let app = Router::new().route(
            "/wh",
            post(move || {
                let d = deliveries_bg.clone();
                async move {
                    d.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, "ok")
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        alerts
            .upsert_webhook(UpsertWebhookRequest {
                id: None,
                name: "health-wh".into(),
                url: format!("http://{addr}/wh"),
                secret: None,
                events: vec!["*".into()],
                enabled: true,
            })
            .unwrap();

        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://warehouse/", mem);
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 10, 20, 0).unwrap();
        let old_ms = (now - Duration::hours(4)).timestamp_millis();

        let mut tables = HashMap::new();
        tables.insert(
            "mart.stale_sla".into(),
            build_signed_mv_meta(
                &router,
                "mart.stale_sla",
                &priv_hex,
                Some("*/15 * * * *"),
                None,
                &[100],
                &[old_ms],
                None,
            )
            .await,
        );
        let rest_url = spawn_health_mock_rest(tables).await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));

        let ctx = HealthEvalContext {
            db: db.clone(),
            catalog_id: "site-a",
            rest: &rest,
            router: &router,
            sail: None,
            keyring: &kr,
            alerts: &alerts,
            now: Some(now),
            namespaces: None,
        };

        // Tick 1: emits alert(s) and delivers webhook
        evaluate_catalog_health(&ctx).await.unwrap();
        let tick1_alerts = alerts.list_alerts(Some("OPEN")).unwrap();
        assert!(!tick1_alerts.is_empty());
        let tick1_count = tick1_alerts.len();
        let tick1_deliveries = deliveries.load(Ordering::SeqCst);
        assert_eq!(tick1_deliveries, tick1_count);

        // Tick 2: no duplicate OPEN alerts or duplicate webhook deliveries
        evaluate_catalog_health(&ctx).await.unwrap();
        let tick2_alerts = alerts.list_alerts(Some("OPEN")).unwrap();
        assert_eq!(tick2_alerts.len(), tick1_count);
        assert_eq!(deliveries.load(Ordering::SeqCst), tick1_deliveries);

        // Resolve one OPEN alert -> Tick 3 re-emits only that alert
        alerts.resolve_alert(&tick2_alerts[0].id).unwrap();
        evaluate_catalog_health(&ctx).await.unwrap();
        let tick3_alerts = alerts.list_alerts(Some("OPEN")).unwrap();
        assert_eq!(tick3_alerts.len(), tick1_count);
        assert_eq!(deliveries.load(Ordering::SeqCst), tick1_deliveries + 1);
    }

    fn health_ctx<'a>(
        db: &Arc<StateDb>,
        rest: &'a IcebergRestClient,
        router: &'a StorageRouter,
        kr: &'a Keyring,
        alerts: &'a AlertEngine,
        now: DateTime<Utc>,
    ) -> HealthEvalContext<'a> {
        HealthEvalContext {
            db: db.clone(),
            catalog_id: "site-a",
            rest,
            router,
            sail: None,
            keyring: kr,
            alerts,
            now: Some(now),
            namespaces: None,
        }
    }

    /// Release tags (`create_tag`, e.g. `release_v1_0`) are long-lived by design; only branches
    /// can be "stale".
    #[tokio::test]
    async fn bug_health_flags_release_tags_as_stale_branches() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://warehouse/", mem);
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 10, 20, 0).unwrap();
        let recent_ms = (now - Duration::minutes(2)).timestamp_millis();
        let tag_ms = (now - Duration::days(30)).timestamp_millis();
        let mut meta = build_signed_mv_meta(
            &router,
            "mart.tagged",
            &priv_hex,
            None,
            None,
            &[100],
            &[recent_ms],
            Some(("release_v1_0", tag_ms)),
        )
        .await;
        meta.refs.get_mut("release_v1_0").unwrap().ref_type = "tag".into();
        let rest_url =
            spawn_health_mock_rest(HashMap::from([("mart.tagged".to_string(), meta)])).await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));

        let summary = evaluate_catalog_health(&health_ctx(&db, &rest, &router, &kr, &alerts, now))
            .await
            .unwrap();
        let rec = &summary.assets[0];
        assert_eq!(rec.stale_branches_count, 0, "a tag is not a stale branch");
        assert_eq!(rec.maintenance_score, 100);
    }

    /// A ref with no type is a branch (the Iceberg default), so it can still be stale.
    #[tokio::test]
    async fn fixes_health_ref_without_type_counts_as_branch() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://warehouse/", mem);
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 10, 20, 0).unwrap();
        let recent_ms = (now - Duration::minutes(2)).timestamp_millis();
        let old_ms = (now - Duration::days(30)).timestamp_millis();
        let mut meta = build_signed_mv_meta(
            &router,
            "mart.untyped",
            &priv_hex,
            None,
            None,
            &[100],
            &[recent_ms],
            Some(("old_ref", old_ms)),
        )
        .await;
        meta.refs.get_mut("old_ref").unwrap().ref_type = String::new();
        let rest_url =
            spawn_health_mock_rest(HashMap::from([("mart.untyped".to_string(), meta)])).await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));

        let summary = evaluate_catalog_health(&health_ctx(&db, &rest, &router, &kr, &alerts, now))
            .await
            .unwrap();
        assert_eq!(summary.assets[0].stale_branches_count, 1);
    }

    /// The "Asset health degraded" title embeds the score, and dedup keys on the title, so every
    /// score change opens another alert (and webhook) for the same asset while the first is open.
    #[tokio::test]
    async fn bug_health_degraded_alert_refires_when_score_changes() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://warehouse/", mem);
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let last = Utc.with_ymd_and_hms(2026, 12, 20, 6, 0, 0).unwrap();
        let last_ms = last.timestamp_millis();
        // Hourly schedule + a 90% volume drop keeps the score under 70 on both ticks.
        let meta = build_signed_mv_meta(
            &router,
            "mart.decaying",
            &priv_hex,
            Some("0 * * * *"),
            None,
            &[1000, 1010, 990, 100],
            &[last_ms - 3000, last_ms - 2000, last_ms - 1000, last_ms],
            None,
        )
        .await;
        let rest_url =
            spawn_health_mock_rest(HashMap::from([("mart.decaying".to_string(), meta)])).await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));

        let t1 = last + Duration::minutes(130); // lag ratio ~2.2 -> freshness 45
        let t2 = last + Duration::minutes(250); // lag ratio ~4.2 -> freshness 20
        let s1 = evaluate_catalog_health(&health_ctx(&db, &rest, &router, &kr, &alerts, t1))
            .await
            .unwrap();
        let s2 = evaluate_catalog_health(&health_ctx(&db, &rest, &router, &kr, &alerts, t2))
            .await
            .unwrap();
        assert!(s1.assets[0].score < 70 && s2.assets[0].score < 70);
        assert_ne!(s1.assets[0].score, s2.assets[0].score);

        let degraded: Vec<_> = alerts
            .list_alerts(Some("OPEN"))
            .unwrap()
            .into_iter()
            .filter(|a| {
                a.title
                    .starts_with("Asset health degraded on mart.decaying")
            })
            .collect();
        assert_eq!(
            degraded.len(),
            1,
            "one open degraded alert per asset, got: {:?}",
            degraded.iter().map(|a| &a.title).collect::<Vec<_>>()
        );
    }

    /// An unreachable catalog must not read as a perfectly healthy one.
    #[tokio::test]
    async fn bug_health_unreachable_catalog_reports_healthy() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone());
        let router = StorageRouter::default();
        let kr = Keyring::default();
        // Bind then drop, so the port refuses connections.
        let dead = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let rest = IcebergRestClient::new(format!("http://{dead}"), "none", serde_json::json!({}));
        let ctx = health_ctx(&db, &rest, &router, &kr, &alerts, Utc::now());
        let s = evaluate_catalog_health(&ctx).await.unwrap();
        assert_eq!(s.status, "unreachable");
        assert!(s.error.as_deref().is_some_and(|e| !e.is_empty()));
        assert_eq!(s.total_assets, 0);
        assert!(db
            .list_latest_asset_health(Some("site-a"))
            .unwrap()
            .is_empty());
        // A second run raises no second alert for the same catalog.
        evaluate_catalog_health(&ctx).await.unwrap();
        let open = db.list_alerts(Some("OPEN")).unwrap();
        let unreachable: Vec<_> = open
            .iter()
            .filter(|a| a.title.contains("unreachable"))
            .collect();
        assert_eq!(unreachable.len(), 1, "got: {open:?}");

        // Once the catalog answers again, that alert is resolved.
        let live_url = spawn_health_mock_rest(HashMap::new()).await;
        let live = IcebergRestClient::new(&live_url, "none", serde_json::json!({}));
        let ctx = health_ctx(&db, &live, &router, &kr, &alerts, Utc::now());
        evaluate_catalog_health(&ctx).await.unwrap();
        let still_open: Vec<_> = db
            .list_alerts(Some("OPEN"))
            .unwrap()
            .into_iter()
            .filter(|a| a.title.contains("unreachable"))
            .collect();
        assert!(still_open.is_empty(), "got: {still_open:?}");
        assert_eq!(
            db.list_alerts(Some("RESOLVED"))
                .unwrap()
                .iter()
                .filter(|a| a.title.contains("unreachable"))
                .count(),
            1
        );
    }

    async fn two_good_tables_and_one(
        router: &StorageRouter,
        priv_hex: &str,
        now: DateTime<Utc>,
        extra: &str,
    ) -> HashMap<String, TableMetadata> {
        let recent_ms = (now - Duration::minutes(2)).timestamp_millis();
        let mut tables = HashMap::new();
        for name in ["mart.a", "mart.b"] {
            let meta = build_signed_mv_meta(
                router,
                name,
                priv_hex,
                None,
                None,
                &[100],
                &[recent_ms],
                None,
            )
            .await;
            tables.insert(name.to_string(), meta);
        }
        let meta = build_signed_mv_meta(
            router,
            extra,
            priv_hex,
            None,
            None,
            &[100],
            &[recent_ms],
            None,
        )
        .await;
        tables.insert(extra.to_string(), meta);
        tables
    }

    #[tokio::test]
    async fn fixes_health_one_bad_table_does_not_abort_run() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://warehouse/", mem);
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 10, 20, 0).unwrap();
        let tables = two_good_tables_and_one(&router, &priv_hex, now, "mart.c_boom").await;
        let rest_url = spawn_health_mock_rest(tables).await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));

        let s = evaluate_catalog_health(&health_ctx(&db, &rest, &router, &kr, &alerts, now))
            .await
            .unwrap();
        assert_eq!(s.status, "partial");
        assert_eq!(s.total_assets, 2, "the two good tables are evaluated");
        assert_eq!(s.errored_count(), 1);
        assert_eq!(s.errors[0].asset_fqn, "mart.c_boom");
        assert!(
            !s.errors[0].message.contains("hunter2"),
            "{:?}",
            s.errors[0]
        );
    }

    #[tokio::test]
    async fn fixes_health_dropped_table_mid_run_is_skipped() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://warehouse/", mem);
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 10, 20, 0).unwrap();
        let tables = two_good_tables_and_one(&router, &priv_hex, now, "mart.c_ghost").await;
        let rest_url = spawn_health_mock_rest(tables).await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));

        let s = evaluate_catalog_health(&health_ctx(&db, &rest, &router, &kr, &alerts, now))
            .await
            .unwrap();
        assert_eq!(s.status, "ok");
        assert_eq!(s.total_assets, 2);
        assert_eq!(s.errored_count(), 0, "a 404 is not counted as an error");
    }

    /// Pins the severity contract: a snapshot that claims code but lost its Puffin file is
    /// critical (and alerts); a code snapshot that was merely expired is a warning.
    #[tokio::test]
    async fn stripped_stats_is_critical_and_expired_code_snapshot_is_warning() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://warehouse/", mem);
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 10, 20, 0).unwrap();
        let ts = (now - Duration::minutes(2)).timestamp_millis();

        // Stripped: the main snapshot carries table-code.sha256 but its statistics entry is gone.
        let mut stripped = build_signed_mv_meta(
            &router,
            "mart.stripped",
            &priv_hex,
            None,
            None,
            &[5],
            &[ts],
            None,
        )
        .await;
        stripped.statistics.clear();
        stripped.snapshots[0]
            .summary
            .additional_properties
            .insert("table-code.sha256".into(), "ab".repeat(32));

        // Expired: main is a `replace` whose code-carrying parent has been expired away.
        let mut expired = build_signed_mv_meta(
            &router,
            "mart.expired",
            &priv_hex,
            None,
            None,
            &[5],
            &[ts],
            None,
        )
        .await;
        expired.statistics.clear();
        expired.snapshots[0].summary.operation = Some("replace".into());
        expired.snapshots[0].parent_snapshot_id = Some(42);

        let rest_url = spawn_health_mock_rest(HashMap::from([
            ("mart.stripped".to_string(), stripped),
            ("mart.expired".to_string(), expired),
        ]))
        .await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let summary = evaluate_catalog_health(&health_ctx(&db, &rest, &router, &kr, &alerts, now))
            .await
            .unwrap();

        let issue = |fqn: &str, code: &str| -> Option<String> {
            let rec = summary.assets.iter().find(|a| a.asset_fqn == fqn)?;
            rec.issues_json.as_array()?.iter().find_map(|i| {
                (i["code"] == code).then(|| i["severity"].as_str().unwrap_or("").to_string())
            })
        };
        assert_eq!(
            issue("mart.stripped", "stripped_stats").as_deref(),
            Some("critical")
        );
        assert_eq!(
            issue("mart.expired", "expired_code_snapshot").as_deref(),
            Some("warning")
        );
        let open = alerts.list_alerts(Some("OPEN")).unwrap();
        assert!(open
            .iter()
            .any(|a| a.title == "Stripped Puffin statistics on mart.stripped"
                && a.severity == "critical"));
    }
}
