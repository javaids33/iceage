use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use iceage_core::cron;
use iceage_core::keyring::verify_bundle;
use iceage_core::IceAgeError;
use iceage_core::Result;
use iceage_exec::runner::{
    execute_bundle_on_branch, pin_external_inputs, read_pins_prop, BuildBranchOptions, ExecContext,
};
use iceage_exec::sail::{exact_live_rows, CatalogBridge, SailClient};
use iceage_storage::iceberg::{find_code, IcebergRestClient};
use iceage_storage::routes::StorageRouter;

use iceage_storage::db::{ScheduledRunRecord, StateDb};

use crate::alerts::{AlertCategory, AlertSeverity, NewAlert};
use crate::channels::ChannelEngine;
use crate::hooks::HookContext;
use crate::job_state;
use crate::pr::CicdContext;
use crate::table_lock;
use crate::workflows::WorkflowBundleContext;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriggeredRefresh {
    pub bundle_sha256: String,
    pub targets: Vec<String>,
    pub reason: String,
    pub branch: String,
    pub snapshots: BTreeMap<String, i64>,
    pub rolled_back: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SchedulerTickReport {
    pub catalog_id: String,
    pub scanned_tables: usize,
    pub triggered_bundles: Vec<TriggeredRefresh>,
    pub skipped_held: Vec<String>,
    pub skipped_untrusted: Vec<String>,
    /// Tables whose scheduled run produced exactly the rows and schema already on `main`;
    /// nothing was committed, so open PR branches stay current.
    #[serde(default)]
    pub unchanged: Vec<String>,
    pub errors: Vec<String>,
    /// Due, but waiting out the backoff after earlier failures: `"<table> (n failures, next
    /// attempt <time>)"`.
    #[serde(default)]
    pub skipped_backoff: Vec<String>,
    /// Due, but another build or merge in this server holds the table; retried next tick.
    #[serde(default)]
    pub skipped_busy: Vec<String>,
    /// Built, but `main` moved while it ran, so the fast-forward was refused and the result
    /// discarded (status `SKIPPED_MAIN_MOVED`); retried on the next eligible tick.
    #[serde(default)]
    pub skipped_main_moved: Vec<String>,
    /// Due at scan time, but by the time the table lock was taken a target had been put on hold
    /// or its `main` had moved (for example a revert): not built this tick.
    #[serde(default)]
    pub skipped_changed: Vec<String>,
    /// Due, but an upstream change the table was warned about is on `main` while the PR that
    /// fixes the table is open or the notice is unresolved: `"<table> (fix PR #n)"` or
    /// `"<table> (notice …)"`. Rebuilt once the fix merges or a person resolves the notice.
    #[serde(default)]
    pub skipped_waiting_upstream: Vec<String>,
}

/// Run status recorded in `scheduled_runs`.
pub const RUN_SUCCEEDED: &str = "SUCCEEDED";
pub const RUN_UNCHANGED: &str = "UNCHANGED";
pub const RUN_FAILED: &str = "FAILED";
pub const RUN_ROLLED_BACK: &str = "ROLLED_BACK";
pub const RUN_SKIPPED_MAIN_MOVED: &str = "SKIPPED_MAIN_MOVED";
/// Some targets of a multi-table bundle were fast-forwarded and others refused because their
/// `main` moved; the run's error lists each target's outcome.
pub const RUN_PARTIAL_MAIN_MOVED: &str = "PARTIAL_MAIN_MOVED";
/// The build succeeded but changed a target's column names or types, and the target's guardrail
/// `schema_change_policy` is not `allow`: nothing was fast-forwarded, the table was put on hold.
pub const RUN_SCHEMA_CHANGE_BLOCKED: &str = "SCHEMA_CHANGE_BLOCKED";
/// Table property naming why the scheduler's schema gate put a table on hold. Only holds that
/// carry this value are released automatically when a reviewed PR merges into the table.
pub const HOLD_REASON_PROPERTY: &str = "iceage.hold_reason";
pub const HOLD_REASON_SCHEMA_CHANGE: &str = "schema_change";

/// Dedup key of the drift alert the schema gate raises for `fqn`.
pub fn schema_gate_dedup_key(fqn: &str) -> String {
    format!("schema_change_blocked:{fqn}")
}

/// After a reviewed PR merged: lift the hold the schema gate put on each target (and only that
/// hold) and resolve the gate's drift alert. Returns the released targets.
pub async fn release_schema_gate_holds(
    ctx: &CicdContext<'_>,
    targets: &[String],
    pr_number: i64,
) -> Vec<String> {
    let mut released = Vec::new();
    for t in targets {
        let Ok(l) = ctx.rest.load_table_fqn(t).await else {
            continue;
        };
        if l.metadata
            .properties
            .get(HOLD_REASON_PROPERTY)
            .map(String::as_str)
            != Some(HOLD_REASON_SCHEMA_CHANGE)
        {
            continue;
        }
        let removals = vec![
            iceage_storage::iceberg::HOLD_PROPERTY.to_string(),
            HOLD_REASON_PROPERTY.to_string(),
        ];
        if let Err(e) = ctx.rest.remove_properties(t, removals).await {
            tracing::warn!(table = %t, "could not release schema-change hold: {e}");
            continue;
        }
        let resolved = ctx
            .alerts
            .resolve_dedup(Some(ctx.catalog_id), Some(t), &schema_gate_dedup_key(t))
            .unwrap_or(0);
        tracing::info!(
            table = %t,
            alerts_resolved = resolved,
            "schema-change hold released: reviewed PR #{pr_number} published the schema"
        );
        released.push(t.clone());
    }
    released
}

/// Reason of a run forced because a PR that fixed a failing table was merged.
pub const REASON_FORCED_AFTER_FIX: &str = "forced_after_fix_merge";
/// Consecutive main-moved discards after which the bundle backs off like a failing build.
pub const MAIN_MOVED_BACKOFF_AFTER: u32 = 3;

/// `kv_state` key the scheduler writes when a scheduled run found nothing to commit
/// (`main_snapshot`, `checked_at_ms`, `pins`). Health reads it to judge freshness.
pub fn sched_key(catalog_id: &str, fqn: &str) -> String {
    format!("sched:{catalog_id}:{fqn}")
}

fn fix_merge_key(catalog_id: &str, fqn: &str) -> String {
    format!("fixmerge:{catalog_id}:{fqn}")
}

/// After a PR merge: every target whose scheduled build is failing (an open failure streak) is
/// marked so the next tick builds it at once, ignoring backoff, with reason
/// `forced_after_fix_merge`. Returns the marked targets.
pub fn mark_rerun_after_fix_merge(ctx: &CicdContext<'_>, targets: &[String]) -> Vec<String> {
    let mut marked = Vec::new();
    for t in targets {
        let failing = job_state::load_streak(&ctx.db, &job_state::build_job(ctx.catalog_id, t));
        if failing.is_some()
            && ctx
                .db
                .put_kv(
                    &fix_merge_key(ctx.catalog_id, t),
                    &serde_json::json!({ "marked_at": Utc::now().to_rfc3339() }),
                )
                .is_ok()
        {
            marked.push(t.clone());
        }
    }
    marked
}

pub fn fix_merge_marked(ctx: &CicdContext<'_>, targets: &[String]) -> bool {
    targets.iter().any(|t| {
        matches!(
            ctx.db.get_kv(&fix_merge_key(ctx.catalog_id, t)),
            Ok(Some(_))
        )
    })
}

/// A target and its `(added, removed, retyped)` columns.
type TargetColumnChanges = (String, Vec<String>, Vec<String>, Vec<String>);

/// `(added, removed, retyped)` column descriptions between two `(name, type)` lists.
fn column_changes(
    base: &[(String, String)],
    head: &[(String, String)],
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let b: BTreeMap<&str, &str> = base.iter().map(|(n, t)| (n.as_str(), t.as_str())).collect();
    let h: BTreeMap<&str, &str> = head.iter().map(|(n, t)| (n.as_str(), t.as_str())).collect();
    let added = h
        .iter()
        .filter(|(n, _)| !b.contains_key(*n))
        .map(|(n, t)| format!("{n} {t}"))
        .collect();
    let removed = b
        .iter()
        .filter(|(n, _)| !h.contains_key(*n))
        .map(|(n, t)| format!("{n} {t}"))
        .collect();
    let retyped = b
        .iter()
        .filter_map(|(n, bt)| {
            h.get(n)
                .filter(|ht| *ht != bt)
                .map(|ht| format!("{n} {bt} -> {ht}"))
        })
        .collect();
    (added, removed, retyped)
}

/// Last scheduled run that found nothing to commit for this table, if `main` has not moved since.
fn last_unchanged_run(
    ctx: &CicdContext<'_>,
    fqn: &str,
    main_snapshot: Option<i64>,
) -> Option<(i64, BTreeMap<String, i64>)> {
    let v = ctx.db.get_kv(&sched_key(ctx.catalog_id, fqn)).ok()??;
    if v.get("main_snapshot").and_then(|x| x.as_i64()) != main_snapshot {
        return None;
    }
    let at = v.get("checked_at_ms")?.as_i64()?;
    let pins = serde_json::from_value(v.get("pins")?.clone()).ok()?;
    Some((at, pins))
}

/// The input snapshots a rebuild of `manifest` will read, or why it must not run now.
///
/// Call it with the targets' table lock held, and build with exactly these pins
/// (`pins_override`). The pins are taken first and the wait checked after, so an upstream change
/// that lands in between is either seen by the check or not read by the build. A target whose
/// upstream change is on main while the fix for it is still an open PR keeps its last good data:
/// rebuilding it would run the old code on the changed input. The same holds while a notice about
/// that change is unresolved, fix or not. Forced runs wait too. If the wait cannot be checked,
/// the run waits.
pub async fn pin_inputs_unless_waiting(
    ctx: &CicdContext<'_>,
    manifest: &iceage_core::bundle::Manifest,
    targets: &[String],
) -> std::result::Result<BTreeMap<String, i64>, String> {
    let pins = pin_external_inputs(ctx.rest, manifest)
        .await
        .map_err(|e| format!("{} (could not pin inputs: {e})", targets.join(",")))?;
    for t in targets {
        let why =
            match crate::input_pins::fix_pr_waiting(&ctx.db, ctx.rest, ctx.catalog_id, t).await {
                Ok(Some(n)) => Some(format!("fix PR #{n}")),
                Ok(None) => crate::input_pins::open_notice_waiting(
                    &ctx.db,
                    ctx.rest,
                    ctx.alerts,
                    ctx.catalog_id,
                    t,
                )
                .await
                .unwrap_or_else(|e| Some(format!("could not check notices: {e}"))),
                Err(e) => Some(format!("could not check for a fix PR: {e}")),
            };
        if let Some(why) = why {
            return Err(format!("{t} ({why})"));
        }
    }
    Ok(pins)
}

/// A rebuild of `targets` must not publish a schema change nobody reviewed. Unless a target's
/// guardrail allows schema changes, drop `branch`, hold each changed target and raise one alert.
/// Returns the message when the build was blocked.
#[allow(clippy::too_many_arguments)]
pub async fn schema_gate(
    ctx: &CicdContext<'_>,
    bridge: &CatalogBridge<'_>,
    targets: &[String],
    branch: &str,
    base_snapshots: &BTreeMap<String, i64>,
    head_snapshots: &BTreeMap<String, i64>,
    reason: &str,
    errors: &mut Vec<String>,
) -> Option<String> {
    let primary = targets.first()?.clone();
    let mut schema_changes: Vec<TargetColumnChanges> = Vec::new();
    // A schema that cannot be read is not a schema that did not change: such a run is not
    // published (fail closed) and is tried again next tick, without a hold.
    let mut unreadable: Vec<String> = Vec::new();
    for t in targets {
        let Some(&head) = head_snapshots.get(t) else {
            continue;
        };
        let Some(&base) = base_snapshots.get(t) else {
            // A table with no main snapshot yet: its first build, nothing to compare.
            continue;
        };
        let l = match ctx.rest.load_table_fqn(t).await {
            Ok(l) => l,
            Err(e) => {
                unreadable.push(format!(
                    "{t}: could not load the table to compare schemas: {e}"
                ));
                continue;
            }
        };
        let shape = |id: i64| {
            l.metadata.snapshot_schema(id).map(|sc| {
                sc.fields
                    .iter()
                    .map(|f| (f.name.clone(), f.field_type.to_string()))
                    .collect::<Vec<_>>()
            })
        };
        let (Some(b), Some(h)) = (shape(base), shape(head)) else {
            unreadable.push(format!(
                "{t}: the schema of snapshot {base} or {head} is not in the table metadata"
            ));
            continue;
        };
        if b == h {
            continue;
        }
        let allowed =
            crate::guardrails::resolve_guardrail_for_target(&ctx.db, ctx.catalog_id, Some(t))
                .map(|g| g.schema_change_policy == "allow")
                .unwrap_or(false);
        if !allowed {
            let (a, r, c) = column_changes(&b, &h);
            schema_changes.push((t.clone(), a, r, c));
        }
    }
    if schema_changes.is_empty() && !unreadable.is_empty() {
        for t in targets {
            let _ = bridge.drop_branch(t, branch).await;
        }
        let msg = format!(
            "Not published: the schema check could not run ({}). The next tick tries again.",
            unreadable.join("; ")
        );
        return Some(msg);
    }
    if schema_changes.is_empty() {
        return None;
    }
    let mut held = Vec::new();
    for t in targets {
        let _ = bridge.drop_branch(t, branch).await;
    }
    for (t, ..) in &schema_changes {
        let mut props = BTreeMap::new();
        props.insert(
            iceage_storage::iceberg::HOLD_PROPERTY.to_string(),
            "true".to_string(),
        );
        props.insert(
            HOLD_REASON_PROPERTY.to_string(),
            HOLD_REASON_SCHEMA_CHANGE.to_string(),
        );
        match ctx.rest.set_properties(t, props).await {
            Ok(_) => held.push(t.clone()),
            Err(e) => errors.push(format!("{t}: hold failed: {e}")),
        }
    }
    let desc: Vec<String> = schema_changes
        .iter()
        .map(|(t, a, r, c)| {
            format!(
                "{t}: added [{}]; removed [{}]; retyped [{}]",
                a.join(", "),
                r.join(", "),
                c.join(", ")
            )
        })
        .collect();
    let msg = format!(
        "Unreviewed rebuild would change the schema, so it was not published and the table was put on hold. {} A reviewed PR is needed to publish this schema change.",
        desc.join(" | ")
    );
    tracing::warn!(catalog = %ctx.catalog_id, targets = ?targets, "{msg}");
    if let Err(e) = ctx.alerts.emit(
        NewAlert {
            severity: AlertSeverity::Warning,
            category: AlertCategory::Drift,
            catalog_id: Some(ctx.catalog_id.to_string()),
            asset_fqn: Some(primary.clone()),
            title: format!(
                "Scheduled rebuild blocked: schema change on {}",
                targets.join(", ")
            ),
            message: msg.clone(),
            details_json: serde_json::json!({
                "reason": reason,
                "changes": schema_changes.iter().map(|(t, a, r, c)| serde_json::json!({
                    "target": t, "added": a, "removed": r, "retyped": c
                })).collect::<Vec<_>>(),
                "held": held,
            }),
        }
        .with_dedup_key(schema_gate_dedup_key(&primary)),
    ) {
        tracing::warn!("failed to raise schema-change alert: {e}");
    }
    Some(msg)
}

pub async fn tick_schedules(
    ctx: &CicdContext<'_>,
    namespace_filter: Option<&[String]>,
    force: bool,
    now: Option<DateTime<Utc>>,
) -> Result<SchedulerTickReport> {
    let cur_time = now.unwrap_or_else(Utc::now);
    let mut report = SchedulerTickReport {
        catalog_id: ctx.catalog_id.to_string(),
        ..Default::default()
    };

    let namespaces: Vec<String> = if let Some(ns) = namespace_filter {
        ns.to_vec()
    } else {
        ctx.rest
            .list_namespaces()
            .await?
            .into_iter()
            .map(|parts| parts.join("."))
            .collect()
    };

    let mut seen_shas: BTreeSet<String> = BTreeSet::new();
    // (bundle, signed properties, reason, `main` of each target as seen while scanning)
    #[allow(clippy::type_complexity)]
    let mut due_bundles: Vec<(
        Vec<u8>,
        BTreeMap<String, String>,
        String,
        BTreeMap<String, Option<i64>>,
    )> = Vec::new();
    let mut backoff_seen: BTreeSet<String> = BTreeSet::new();

    for ns in namespaces {
        let idents = ctx.rest.list_tables(&ns).await.unwrap_or_default();
        for ident in idents {
            let fqn = ident.fqn();
            report.scanned_tables += 1;
            let Ok(loaded) = ctx.rest.load_table_fqn(&fqn).await else {
                continue;
            };
            if loaded.metadata.is_held() {
                report.skipped_held.push(fqn);
                continue;
            }
            let Ok(Ok(code)) = find_code(ctx.router, &loaded.metadata, None).await else {
                continue;
            };
            let verified = match verify_bundle(
                &code.payload,
                &code.properties,
                ctx.keyring,
                Some(&fqn),
                false,
            ) {
                Ok(v) => v,
                Err(e) => {
                    report.skipped_untrusted.push(format!("{fqn}: {e}"));
                    continue;
                }
            };
            let Ok(manifest) = verified.bundle.manifest() else {
                continue;
            };
            let sha = match verified.bundle.sha256() {
                Ok(s) => s,
                Err(_) => continue,
            };
            if !seen_shas.insert(sha.clone()) {
                continue;
            }

            // Respect hold on ANY target of a multi-table bundle
            let targets = manifest.targets();
            let mut any_held = false;
            let mut scan_mains = BTreeMap::new();
            for t in &targets {
                if let Ok(tl) = ctx.rest.load_table_fqn(t).await {
                    if tl.metadata.is_held() {
                        any_held = true;
                        report.skipped_held.push(t.clone());
                    }
                    scan_mains.insert(
                        t.clone(),
                        tl.metadata.current_snapshot().map(|s| s.snapshot_id),
                    );
                } else {
                    scan_mains.insert(t.clone(), None);
                }
            }
            if any_held {
                continue;
            }

            let main_snap = loaded.metadata.current_snapshot().map(|s| s.snapshot_id);
            let unchanged_run = last_unchanged_run(ctx, &fqn, main_snap);

            // Check if inputs advanced or cron schedule is due
            let after_fix = !force && fix_merge_marked(ctx, &targets);
            let reason = if force {
                Some("forced".to_string())
            } else if after_fix {
                Some(REASON_FORCED_AFTER_FIX.to_string())
            } else {
                let mut why = None;
                // A bundle that lists its own target as an input would see that input move after
                // every run it commits; that is not an input change. (Manifest validation rejects
                // such bundles; this guards ones attached before it did.)
                let self_aliases: BTreeSet<String> =
                    manifest.self_inputs().into_iter().map(|(a, _)| a).collect();
                if !self_aliases.is_empty() {
                    report.errors.push(format!(
                        "{fqn}: inputs {self_aliases:?} name the bundle's own target; ignored for input-change triggers"
                    ));
                }
                if manifest.inputs.keys().any(|a| !self_aliases.contains(a)) {
                    if let (Ok(current_pins), Ok(stored_pins)) = (
                        pin_external_inputs(ctx.rest, &manifest).await,
                        read_pins_prop(&code.properties),
                    ) {
                        let external = || {
                            manifest
                                .inputs
                                .keys()
                                .filter(|a| !self_aliases.contains(*a))
                        };
                        let stored_ext: BTreeMap<String, Option<i64>> = external()
                            .map(|a| (a.clone(), stored_pins.get(a).copied()))
                            .collect();
                        let current_ext: BTreeMap<String, Option<i64>> = external()
                            .map(|a| (a.clone(), current_pins.get(a).copied()))
                            .collect();
                        let checked_ext = unchanged_run.as_ref().map(|(_, p)| {
                            external()
                                .map(|a| (a.clone(), p.get(a).copied()))
                                .collect::<BTreeMap<String, Option<i64>>>()
                        });
                        if stored_ext != current_ext && checked_ext.as_ref() != Some(&current_ext) {
                            why = Some("inputs_changed".to_string());
                        }
                    }
                }
                if why.is_none() {
                    if let Some(ref sched_expr) = manifest.schedule {
                        let snap_ts = loaded
                            .metadata
                            .snapshot_by_id(code.snapshot_id)
                            .map(|s| s.timestamp_ms)
                            .max(unchanged_run.as_ref().map(|(at, _)| *at));
                        match cron::is_due(sched_expr, snap_ts, Some(cur_time)) {
                            Ok(true) => why = Some(format!("schedule_due({sched_expr})")),
                            Ok(false) => {}
                            Err(e) => {
                                report
                                    .errors
                                    .push(format!("{fqn}: invalid schedule {sched_expr:?}: {e}"));
                            }
                        }
                    }
                }
                why
            };

            if let Some(r) = reason {
                // After failures, wait out the backoff (a forced run does not).
                let primary = targets.first().cloned().unwrap_or_else(|| fqn.clone());
                if !force && !after_fix {
                    // Build failures back off; so does a bundle whose result was discarded
                    // three times in a row because main kept moving.
                    if let Some(streak) = job_state::in_backoff(
                        &ctx.db,
                        &job_state::build_job(ctx.catalog_id, &primary),
                        cur_time,
                    )
                    .or_else(|| {
                        job_state::in_backoff(
                            &ctx.db,
                            &job_state::main_moved_job(ctx.catalog_id, &primary),
                            cur_time,
                        )
                    }) {
                        if backoff_seen.insert(primary.clone()) {
                            report.skipped_backoff.push(format!(
                                "{primary} ({} failures, next attempt {})",
                                streak.failures, streak.next_attempt_at
                            ));
                        }
                        continue;
                    }
                }
                let keep = ["sha256", "version", "kind", "signer", "signature"];
                let mut signed_only = BTreeMap::new();
                for k in keep {
                    if let Some(v) = code.properties.get(k) {
                        signed_only.insert(k.to_string(), v.clone());
                    }
                }
                due_bundles.push((code.payload, signed_only, r, scan_mains));
            }
        }
    }

    for (payload, signed_props, reason, scan_mains) in due_bundles {
        let branch = format!("sched_{}", &Uuid::new_v4().simple().to_string()[..10]);
        let bundle = match iceage_core::bundle::Bundle::unpack(&payload) {
            Ok(b) => b,
            Err(e) => {
                report.errors.push(e.to_string());
                continue;
            }
        };
        let manifest = match bundle.manifest() {
            Ok(m) => m,
            Err(e) => {
                report.errors.push(e.to_string());
                continue;
            }
        };
        let targets = manifest.targets();
        let Some(primary) = targets.first().cloned() else {
            continue;
        };
        let build_job = job_state::build_job(ctx.catalog_id, &primary);
        let moved_job = job_state::main_moved_job(ctx.catalog_id, &primary);

        // Do not race this server's own PR builds and merges on the same tables: if one holds
        // them, try again next tick rather than stall the tick.
        let Some(_table_guard) = table_lock::try_lock_tables(ctx.rest.base_url(), &targets) else {
            report.skipped_busy.push(targets.join(","));
            continue;
        };
        let started_at = Utc::now().to_rfc3339();
        let record_run = |status: &str, error: Option<String>, snaps: &BTreeMap<String, i64>| {
            record_scheduled_run(
                &ctx.db,
                ctx.catalog_id,
                &targets,
                &reason,
                status,
                error,
                snaps,
                &started_at,
            );
        };

        // Capture base snapshots for fast-forward and potential auto-rollback, re-checking each
        // target now that the lock is held (see `recheck_after_lock`).
        let (base_snapshots, base_rows) =
            match recheck_after_lock(ctx.rest, ctx.router, ctx.sail, &targets, &scan_mains).await {
                Ok(b) => b,
                Err(Recheck::Uncountable(why)) => {
                    // Exact rows, or no run: the row-delta guardrail never sees a guessed base.
                    report.errors.push(format!("{}: {why}", targets.join(",")));
                    record_run(RUN_FAILED, Some(why), &BTreeMap::new());
                    continue;
                }
                Err(Recheck::Skip(why)) => {
                    tracing::info!(targets = ?targets, "not building this tick: {why}");
                    if why.ends_with(HELD_SUFFIX) {
                        report.skipped_held.extend(targets.iter().cloned());
                    }
                    report
                        .skipped_changed
                        .push(format!("{}: {why}", targets.join(",")));
                    continue;
                }
            };

        // Under the lock: the inputs this run reads, and whether it must wait for an upstream fix.
        let pins = match pin_inputs_unless_waiting(ctx, &manifest, &targets).await {
            Ok(p) => p,
            Err(w) => {
                report.skipped_waiting_upstream.push(w);
                continue;
            }
        };
        // The run goes ahead: only now is a forced rebuild after a fix merge used up. A run
        // that was skipped above keeps the mark and is forced again next tick.
        for t in &targets {
            let _ = ctx.db.delete_kv(&fix_merge_key(ctx.catalog_id, t));
        }

        let bridge = CatalogBridge {
            catalog_id: ctx.catalog_id,
            rest: ctx.rest,
            router: ctx.router,
            sail: ctx.sail,
        };

        let build_res = match execute_bundle_on_branch(
            &ExecContext {
                catalog_id: ctx.catalog_id,
                rest: ctx.rest,
                router: ctx.router,
                sail: ctx.sail,
                keyring: ctx.keyring,
                plugins: ctx.plugins.clone(),
            },
            &payload,
            &signed_props,
            None,
            &BuildBranchOptions {
                branch: branch.clone(),
                run_id: None,
                require_active_signer: false,
                polyglot: ctx.polyglot.clone(),
                fuel: None,
                fail_on_gate: true,
                pins_override: Some(pins.clone()),
            },
        )
        .await
        {
            Ok(r) => r,
            Err(e) => {
                for t in &targets {
                    let _ = bridge.drop_branch(t, &branch).await;
                }
                let msg = e.to_string();
                let streak = record_build_failure(ctx, &build_job, &targets, &reason, &msg);
                report.errors.push(format!(
                    "{}: {msg} (failure {} in a row; next attempt {})",
                    targets.join(","),
                    streak.failures,
                    streak.next_attempt_at
                ));
                record_run(RUN_FAILED, Some(msg), &BTreeMap::new());
                continue;
            }
        };

        // Trigger any `schedule` workflows for auditability
        let mut wf_ctx = WorkflowBundleContext {
            catalog_id: ctx.catalog_id,
            branch: branch.clone(),
            pr_id: None,
            payload: &payload,
            signed_props: &signed_props,
            rest: ctx.rest,
            router: ctx.router,
            sail: ctx.sail,
            keyring: ctx.keyring,
            plugins: ctx.plugins.clone(),
            lineage: None,
            approvals: vec![],
            branch_created_at: cur_time,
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
            .trigger_matching("schedule", targets.first().map(String::as_str), &mut wf_ctx)
            .await;

        let mut head_snapshots = BTreeMap::new();
        for o in &build_res.outputs {
            head_snapshots.insert(o.target.clone(), o.snapshot_id);
        }

        // A run that reproduces main exactly (same columns, same rows) commits nothing, so open
        // PRs built on the current main stay mergeable.
        let mut identical = !base_snapshots.is_empty();
        for t in &targets {
            let (Some(&base), Some(&head)) = (base_snapshots.get(t), head_snapshots.get(t)) else {
                identical = false;
                break;
            };
            let same_schema = match ctx.rest.load_table_fqn(t).await {
                Ok(l) => {
                    let shape = |id: i64| {
                        l.metadata.snapshot_schema(id).map(|sc| {
                            sc.fields
                                .iter()
                                .map(|f| (f.name.clone(), f.field_type.to_string()))
                                .collect::<Vec<_>>()
                        })
                    };
                    shape(base).is_some() && shape(base) == shape(head)
                }
                Err(_) => false,
            };
            if !same_schema {
                identical = false;
                break;
            }
            match bridge.diff_snapshots(t, head, Some(base), 0).await {
                Ok(d) if d.symmetric_diff_count == 0 => {}
                _ => {
                    identical = false;
                    break;
                }
            }
        }
        if identical {
            let now_ms = Utc::now().timestamp_millis();
            for t in &targets {
                let _ = bridge.drop_branch(t, &branch).await;
                let _ = ctx.db.put_kv(
                    &sched_key(ctx.catalog_id, t),
                    &serde_json::json!({
                        "main_snapshot": base_snapshots.get(t),
                        "checked_at_ms": now_ms,
                        "pins": build_res.pins,
                    }),
                );
                report.unchanged.push(t.clone());
            }
            record_build_success(ctx, &build_job, &moved_job, &targets);
            record_run(RUN_UNCHANGED, None, &base_snapshots);
            continue;
        }

        // A scheduled rebuild must not publish a schema change nobody reviewed.
        if let Some(msg) = schema_gate(
            ctx,
            &bridge,
            &targets,
            &branch,
            &base_snapshots,
            &head_snapshots,
            &reason,
            &mut report.errors,
        )
        .await
        {
            report.errors.push(format!("{}: {msg}", targets.join(",")));
            record_run(RUN_SCHEMA_CHANGE_BLOCKED, Some(msg), &head_snapshots);
            continue;
        }

        let mut main_moved = Vec::new();
        let mut ff_errors = Vec::new();
        let mut merged = Vec::new();
        for t in &targets {
            let expected_base = base_snapshots.get(t).copied();
            let res = match head_snapshots.get(t) {
                // Merge exactly the snapshot that was built and checked, nothing written later.
                Some(head) => {
                    bridge
                        .fast_forward_reviewed(t, &branch, expected_base, *head)
                        .await
                }
                None => bridge.fast_forward_branch(t, &branch, expected_base).await,
            };
            match res {
                Ok(()) => merged.push(t.clone()),
                Err(IceAgeError::Conflict(e)) => main_moved.push(format!("{t}: {e}")),
                Err(e) => ff_errors.push(format!("{t}: fast-forward failed: {e}")),
            }
            let _ = bridge.drop_branch(t, &branch).await;
        }
        if !main_moved.is_empty() {
            // Not a fault of the job: someone else committed to `main` while it ran (for
            // example a PR merge). The catalog refused the stale result, which is right; say so
            // once and try again on the next eligible tick. After MAIN_MOVED_BACKOFF_AFTER such
            // discards in a row the bundle backs off, so a table that another writer updates
            // constantly does not rebuild every tick for nothing.
            let msg = if merged.is_empty() {
                format!(
                    "scheduled result discarded because main moved while it ran: {}",
                    main_moved.join("; ")
                )
            } else {
                format!(
                    "partly merged: {} fast-forwarded; discarded because main moved: {}",
                    merged.join(", "),
                    main_moved.join("; ")
                )
            };
            let streak = job_state::load_streak(&ctx.db, &moved_job)
                .map(|s| s.failures)
                .unwrap_or(0)
                + 1;
            tracing::warn!(catalog = %ctx.catalog_id, targets = ?targets, "{msg}");
            job_state::record_failure(
                &ctx.db,
                ctx.alerts,
                &moved_job,
                Utc::now(),
                &msg,
                streak >= MAIN_MOVED_BACKOFF_AFTER,
                |_| NewAlert {
                    severity: AlertSeverity::Warning,
                    category: AlertCategory::Freshness,
                    catalog_id: Some(ctx.catalog_id.to_string()),
                    asset_fqn: Some(primary.clone()),
                    title: format!(
                        "Scheduled result {} on {}: main moved",
                        if merged.is_empty() {
                            "discarded"
                        } else {
                            "partly merged"
                        },
                        targets.join(", ")
                    ),
                    message: msg.clone(),
                    details_json: serde_json::json!({
                        "reason": reason,
                        "base_snapshots": base_snapshots,
                        "discarded_snapshots": head_snapshots,
                        "merged_targets": merged,
                    }),
                },
            );
            let moved: Vec<&String> = targets.iter().filter(|t| !merged.contains(t)).collect();
            report.skipped_main_moved.push(
                moved
                    .iter()
                    .map(|t| t.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
            );
            report.errors.extend(ff_errors);
            if merged.is_empty() {
                record_run(RUN_SKIPPED_MAIN_MOVED, Some(msg), &head_snapshots);
            } else {
                let merged_heads: BTreeMap<String, i64> = head_snapshots
                    .iter()
                    .filter(|(t, _)| merged.contains(*t))
                    .map(|(t, s)| (t.clone(), *s))
                    .collect();
                record_run(RUN_PARTIAL_MAIN_MOVED, Some(msg), &merged_heads);
            }
            continue;
        }
        if !ff_errors.is_empty() {
            let msg = ff_errors.join("; ");
            record_build_failure(ctx, &build_job, &targets, &reason, &msg);
            report.errors.extend(ff_errors);
            record_run(RUN_FAILED, Some(msg), &head_snapshots);
            continue;
        }

        let mut rolled_back = false;
        let mut after_error = None;
        if !manifest.after.is_empty() {
            let post_ctx = HookContext {
                context_id: &build_res.run_id,
                catalog_id: ctx.catalog_id,
                targets: &targets,
                branch: Some("main"),
                sail: ctx.sail,
                plugins: ctx.plugins.clone(),
            };
            if let Err(e) = ctx
                .hooks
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
                .await
            {
                if let IceAgeError::HookFailed {
                    auto_rolled_back, ..
                } = &e
                {
                    rolled_back = *auto_rolled_back;
                }
                after_error = Some(e.to_string());
            }
        }

        if let Some(err) = after_error {
            // The post-merge check raised its own critical alert and put the table on hold.
            record_run(
                if rolled_back {
                    RUN_ROLLED_BACK
                } else {
                    RUN_FAILED
                },
                Some(err),
                &head_snapshots,
            );
        } else {
            record_build_success(ctx, &build_job, &moved_job, &targets);
            record_run(RUN_SUCCEEDED, None, &head_snapshots);
            // Experimental, off unless ICEAGE_AUTO_BACKPORT=1.
            if crate::channels::auto_backport_enabled() {
                for r in ChannelEngine::new(ctx.db.clone())
                    .auto_backport_after_merge(
                        ctx.rest,
                        ctx.router,
                        ctx.sail,
                        ctx.alerts,
                        ctx.catalog_id,
                        &targets,
                        "scheduled",
                        "scheduler",
                    )
                    .await
                {
                    if let Err(e) = r {
                        report.errors.push(format!("auto-backport {e}"));
                    }
                }
            }
        }

        report.triggered_bundles.push(TriggeredRefresh {
            bundle_sha256: build_res.bundle_sha256,
            targets,
            reason,
            branch,
            snapshots: head_snapshots,
            rolled_back,
        });
    }

    Ok(report)
}

#[allow(clippy::too_many_arguments)]
const HELD_SUFFIX: &str = "was put on hold";

/// Why [`recheck_after_lock`] refused a run.
enum Recheck {
    /// The target changed since the scan (held, or `main` moved): skip this tick.
    Skip(String),
    /// The base rows of a target cannot be counted exactly: the run fails with the reason.
    Uncountable(String),
}

/// `main` snapshot and exact row count per target, read under the table lock. The scan that
/// found the bundle due ran without the lock, so a target that has since been put on hold (a
/// revert sets it) or whose `main` moved is refused ([`Recheck::Skip`]): building on top of the
/// new `main` would undo what just happened to it. The row-delta guardrail needs an exact base
/// count, so a target whose rows cannot be counted refuses the run ([`Recheck::Uncountable`]).
async fn recheck_after_lock(
    rest: &IcebergRestClient,
    router: &StorageRouter,
    sail: Option<&SailClient>,
    targets: &[String],
    scan_mains: &BTreeMap<String, Option<i64>>,
) -> std::result::Result<(BTreeMap<String, i64>, BTreeMap<String, i64>), Recheck> {
    let mut base_snapshots = BTreeMap::new();
    let mut base_rows = BTreeMap::new();
    for t in targets {
        let Ok(tl) = rest.load_table_fqn(t).await else {
            continue;
        };
        if tl.metadata.is_held() {
            return Err(Recheck::Skip(format!("{t} {HELD_SUFFIX}")));
        }
        let main_now = tl.metadata.current_snapshot().map(|s| s.snapshot_id);
        if scan_mains.get(t).copied().flatten() != main_now {
            return Err(Recheck::Skip(format!("main on {t} moved since the scan")));
        }
        if let Some(snap) = tl.metadata.current_snapshot() {
            base_snapshots.insert(t.clone(), snap.snapshot_id);
            // Summary when it proves the count, else manifests and deletes, else COUNT(*).
            let cnt = exact_live_rows(router, sail, t, &tl.metadata, snap)
                .await
                .map_err(|e| Recheck::Uncountable(format!("{t}: {e}")))?;
            base_rows.insert(t.clone(), cnt);
        }
    }
    Ok((base_snapshots, base_rows))
}

#[allow(clippy::too_many_arguments)]
fn record_scheduled_run(
    db: &StateDb,
    catalog_id: &str,
    targets: &[String],
    reason: &str,
    status: &str,
    error: Option<String>,
    snapshots: &BTreeMap<String, i64>,
    started_at: &str,
) {
    let rec = ScheduledRunRecord {
        id: StateDb::new_id(),
        catalog_id: catalog_id.to_string(),
        targets: targets.to_vec(),
        reason: reason.to_string(),
        status: status.to_string(),
        error,
        snapshots: snapshots
            .iter()
            .map(|(k, v)| (k.clone(), v.to_string()))
            .collect(),
        started_at: started_at.to_string(),
        finished_at: Utc::now().to_rfc3339(),
    };
    if let Err(e) = db.insert_scheduled_run(&rec) {
        tracing::warn!("failed to record scheduled run: {e}");
    }
}

/// Count a failed build in the table's streak (shared with downstream rebuilds after a sync):
/// one alert when the streak starts, then backoff.
pub fn record_build_failure(
    ctx: &CicdContext<'_>,
    build_job: &str,
    targets: &[String],
    reason: &str,
    msg: &str,
) -> job_state::FailureStreak {
    job_state::record_failure(
        &ctx.db,
        ctx.alerts,
        build_job,
        Utc::now(),
        msg,
        true,
        |_| NewAlert {
            severity: AlertSeverity::Warning,
            category: AlertCategory::Freshness,
            catalog_id: Some(ctx.catalog_id.to_string()),
            asset_fqn: targets.first().cloned(),
            title: format!("Scheduled refresh failed on {}", targets.join(", ")),
            message: msg.to_string(),
            details_json: serde_json::json!({
                "reason": reason,
                "backoff": "retries after 1, 2, 4 … minutes, at most hourly; one alert per failure streak",
            }),
        },
    )
}

/// End the table's failure streak (one recovery alert if there was one) and any "main moved"
/// streak.
pub fn record_build_success(
    ctx: &CicdContext<'_>,
    build_job: &str,
    moved_job: &str,
    targets: &[String],
) {
    job_state::record_success(&ctx.db, ctx.alerts, build_job, |streak| NewAlert {
        severity: AlertSeverity::Info,
        category: AlertCategory::Freshness,
        catalog_id: Some(ctx.catalog_id.to_string()),
        asset_fqn: targets.first().cloned(),
        title: format!("Scheduled refresh recovered on {}", targets.join(", ")),
        message: format!(
            "Succeeded after {} failed attempt(s) since {}",
            streak.failures, streak.first_failed_at
        ),
        details_json: serde_json::json!({ "failures": streak.failures }),
    });
    job_state::clear_streak(&ctx.db, ctx.alerts, moved_job);
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::array::Int64Array;
    use arrow::datatypes::{DataType, Field, Schema as ArrowSchema};
    use arrow::record_batch::RecordBatch;
    use iceage_core::bundle::Bundle;
    use iceage_core::keyring::{sign_bundle, signing_key_from_hex, Keyring};
    use iceage_exec::polyglot::PolyglotConfig;
    use iceage_storage::db::StateDb;
    use iceage_storage::iceberg::{
        attach_code, write_arrow_snapshot, IcebergRestClient, HOLD_PROPERTY,
    };
    use iceage_storage::routes::StorageRouter;
    use object_store::memory::InMemory;
    use std::sync::Arc;

    use crate::alerts::AlertEngine;
    use crate::hooks::HookEngine;
    use crate::workflows::WorkflowEngine;

    #[tokio::test]
    async fn scheduler_detects_input_advance_and_respects_hold() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _st) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();

        let schema = Arc::new(ArrowSchema::new(vec![Field::new(
            "id",
            DataType::Int64,
            false,
        )]));
        let b1 = RecordBatch::try_new(schema.clone(), vec![Arc::new(Int64Array::from(vec![1]))])
            .unwrap();
        let b2 =
            RecordBatch::try_new(schema, vec![Arc::new(Int64Array::from(vec![1, 2]))]).unwrap();

        let in_snap1 = write_arrow_snapshot(
            &rest,
            &router,
            "raw.src",
            Some("main"),
            &[b1.clone()],
            BTreeMap::new(),
        )
        .await
        .unwrap();

        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            br#"{"name":"dst","version":"1.0.0","kind":"exec","runtime":"python","protocol":"jsonl","target":"mart.dst","entrypoint":"run.py","inputs":{"src":"raw.src"},"schedule":"@hourly"}"#.to_vec(),
        );
        files.insert(
            "run.py".into(),
            br#"import os, sys
with open(os.path.join(os.environ['IN_DIR'], 'src.jsonl')) as f:
    for line in f:
        sys.stdout.write(line)
"#
            .to_vec(),
        );
        let bundle = Bundle::new(files).unwrap();
        let signed = sign_bundle(&bundle, &sk).unwrap();
        let dst_snap1 = write_arrow_snapshot(
            &rest,
            &router,
            "mart.dst",
            Some("main"),
            &[b1],
            signed.clone(),
        )
        .await
        .unwrap();
        let mut blob_props = signed.clone();
        blob_props.insert(
            "inputs".into(),
            serde_json::json!({"src": in_snap1}).to_string(),
        );
        attach_code(
            &rest,
            &router,
            "mart.dst",
            dst_snap1,
            bundle.pack().unwrap(),
            blob_props,
        )
        .await
        .unwrap();

        let ctx = CicdContext {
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

        // Advance input snapshot -> scheduler should refresh mart.dst
        write_arrow_snapshot(
            &rest,
            &router,
            "raw.src",
            Some("main"),
            &[b2.clone()],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let r1 = tick_schedules(&ctx, Some(&["mart".to_string()]), false, None)
            .await
            .unwrap();
        assert_eq!(r1.triggered_bundles.len(), 1);
        assert_eq!(r1.triggered_bundles[0].reason, "inputs_changed");

        // Place mart.dst on hold and advance input again -> scheduler skips it
        rest.set_properties(
            "mart.dst",
            BTreeMap::from([(HOLD_PROPERTY.into(), "true".into())]),
        )
        .await
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "raw.src",
            Some("main"),
            &[b2],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let r2 = tick_schedules(&ctx, Some(&["mart".to_string()]), false, None)
            .await
            .unwrap();
        assert!(r2.triggered_bundles.is_empty());
        assert_eq!(r2.skipped_held, vec!["mart.dst"]);
    }

    #[tokio::test]
    async fn scheduler_skips_commit_when_output_is_identical() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _st) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();

        let schema = Arc::new(ArrowSchema::new(vec![Field::new(
            "id",
            DataType::Int64,
            false,
        )]));
        let rows =
            RecordBatch::try_new(schema, vec![Arc::new(Int64Array::from(vec![1, 2]))]).unwrap();
        let in_snap1 = write_arrow_snapshot(
            &rest,
            &router,
            "raw.src",
            Some("main"),
            std::slice::from_ref(&rows),
            BTreeMap::new(),
        )
        .await
        .unwrap();

        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            br#"{"name":"dst","version":"1.0.0","kind":"exec","runtime":"python","protocol":"jsonl","target":"mart.dst","entrypoint":"run.py","inputs":{"src":"raw.src"},"schedule":"@hourly"}"#.to_vec(),
        );
        files.insert(
            "run.py".into(),
            br#"import os, sys
with open(os.path.join(os.environ['IN_DIR'], 'src.jsonl')) as f:
    for line in f:
        sys.stdout.write(line)
"#
            .to_vec(),
        );
        let bundle = Bundle::new(files).unwrap();
        let signed = sign_bundle(&bundle, &sk).unwrap();
        let dst_snap1 = write_arrow_snapshot(
            &rest,
            &router,
            "mart.dst",
            Some("main"),
            std::slice::from_ref(&rows),
            signed.clone(),
        )
        .await
        .unwrap();
        let mut blob_props = signed.clone();
        blob_props.insert(
            "inputs".into(),
            serde_json::json!({"src": in_snap1}).to_string(),
        );
        attach_code(
            &rest,
            &router,
            "mart.dst",
            dst_snap1,
            bundle.pack().unwrap(),
            blob_props,
        )
        .await
        .unwrap();
        let ctx = CicdContext {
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

        // The input gets a new snapshot with the same rows: the scheduled run reproduces main.
        write_arrow_snapshot(
            &rest,
            &router,
            "raw.src",
            Some("main"),
            &[rows],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let r1 = tick_schedules(&ctx, Some(&["mart".to_string()]), false, None)
            .await
            .unwrap();
        assert!(
            r1.triggered_bundles.is_empty(),
            "{:?}",
            r1.triggered_bundles
        );
        assert_eq!(r1.unchanged, vec!["mart.dst"]);
        let after = rest.load_table_fqn("mart.dst").await.unwrap();
        assert_eq!(
            after.metadata.current_snapshot().unwrap().snapshot_id,
            dst_snap1,
            "an identical scheduled run must not commit a new main snapshot"
        );
        assert_eq!(
            after.metadata.refs.len(),
            1,
            "the scheduled branch is dropped: {:?}",
            after.metadata.refs.keys().collect::<Vec<_>>()
        );

        // Nothing changed since that check, so the next tick does not run it again.
        let r2 = tick_schedules(&ctx, Some(&["mart".to_string()]), false, None)
            .await
            .unwrap();
        assert!(r2.triggered_bundles.is_empty());
        assert!(r2.unchanged.is_empty(), "{:?}", r2.unchanged);
    }

    struct Fx {
        db: Arc<StateDb>,
        alerts: AlertEngine,
        hooks: HookEngine,
        workflows: WorkflowEngine,
        rest: IcebergRestClient,
        router: StorageRouter,
        kr: Keyring,
        sk: ed25519_dalek::SigningKey,
    }

    async fn fx() -> Fx {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let (rest_url, _st) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        Fx {
            alerts: AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]),
            hooks: HookEngine::new(db.clone()),
            workflows: WorkflowEngine::new(db.clone()),
            db,
            rest: IcebergRestClient::new(&rest_url, "none", serde_json::json!({})),
            router: StorageRouter::default()
                .with_memory_store("s3://othersite/", Arc::new(InMemory::new())),
            kr,
            sk: signing_key_from_hex(&priv_hex).unwrap(),
        }
    }

    impl Fx {
        fn ctx(&self) -> CicdContext<'_> {
            CicdContext {
                db: self.db.clone(),
                catalog_id: "site-b",
                rest: &self.rest,
                router: &self.router,
                sail: None,
                keyring: &self.kr,
                plugins: None,
                alerts: &self.alerts,
                hooks: &self.hooks,
                workflows: &self.workflows,
                polyglot: PolyglotConfig::from_env(true),
            }
        }

        async fn write(&self, fqn: &str, ids: &[i64]) -> i64 {
            write_arrow_snapshot(
                &self.rest,
                &self.router,
                fqn,
                Some("main"),
                &[ids_batch(ids)],
                BTreeMap::new(),
            )
            .await
            .unwrap()
        }

        /// `raw.src` with `src_ids`, and `mart.dst` built by `script` with the code attached,
        /// pinned to that input (plus `extra_pins`).
        async fn seed(
            &self,
            manifest: serde_json::Value,
            script: &str,
            src_ids: &[i64],
            extra_pins: serde_json::Value,
        ) -> i64 {
            let in_snap = self.write("raw.src", src_ids).await;
            let mut files = BTreeMap::new();
            files.insert(
                "manifest.json".into(),
                serde_json::to_vec(&manifest).unwrap(),
            );
            files.insert("run.py".into(), script.as_bytes().to_vec());
            // Built directly, not with `Bundle::new`, so a test can attach a manifest that
            // validation now rejects (as bundles attached by older versions may be).
            let bundle = Bundle { files };
            let signed = sign_bundle(&bundle, &self.sk).unwrap();
            let dst = write_arrow_snapshot(
                &self.rest,
                &self.router,
                "mart.dst",
                Some("main"),
                &[ids_batch(src_ids)],
                signed.clone(),
            )
            .await
            .unwrap();
            let mut pins = serde_json::json!({ "src": in_snap });
            if let Some(extra) = extra_pins.as_object() {
                for (k, v) in extra {
                    pins[k] = v.clone();
                }
            }
            let mut blob_props = signed;
            blob_props.insert("inputs".into(), pins.to_string());
            attach_code(
                &self.rest,
                &self.router,
                "mart.dst",
                dst,
                bundle.pack().unwrap(),
                blob_props,
            )
            .await
            .unwrap();
            dst
        }

        async fn refs(&self) -> Vec<String> {
            let m = self.rest.load_table_fqn("mart.dst").await.unwrap().metadata;
            m.refs.keys().cloned().collect()
        }

        fn alerts_titled(&self, needle: &str) -> Vec<iceage_storage::db::AlertRecord> {
            self.alerts
                .list_alerts(None)
                .unwrap()
                .into_iter()
                .filter(|a| a.title.contains(needle))
                .collect()
        }
    }

    fn ids_batch(ids: &[i64]) -> RecordBatch {
        let schema = Arc::new(ArrowSchema::new(vec![Field::new(
            "id",
            DataType::Int64,
            false,
        )]));
        RecordBatch::try_new(schema, vec![Arc::new(Int64Array::from(ids.to_vec()))]).unwrap()
    }

    fn manifest(extra: serde_json::Value) -> serde_json::Value {
        let mut m = serde_json::json!({
            "name": "dst", "version": "1.0.0", "kind": "exec", "runtime": "python",
            "protocol": "jsonl", "target": "mart.dst", "entrypoint": "run.py",
            "inputs": {"src": "raw.src"}, "schedule": "@hourly"
        });
        for (k, v) in extra.as_object().unwrap() {
            m[k] = v.clone();
        }
        m
    }

    /// Fails while the input holds id 0; otherwise copies it.
    const FAIL_ON_ZERO: &str = r#"import json, os, sys
rows = [json.loads(l) for l in open(os.path.join(os.environ['IN_DIR'], 'src.jsonl'))]
if any(r['id'] == 0 for r in rows):
    sys.exit('bad input row')
for r in rows:
    sys.stdout.write(json.dumps(r) + "\n")
"#;

    /// B4: a failing scheduled build backs off (1, 2, 4 … minutes), raises one alert per failure
    /// streak, records each attempt, and on recovery resolves the alert and raises one recovery
    /// alert. B2-style: no `sched_*` branch is left behind.
    #[tokio::test]
    async fn failing_build_backs_off_alerts_once_and_recovers() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let f = fx().await;
        f.seed(
            manifest(serde_json::json!({})),
            FAIL_ON_ZERO,
            &[1],
            serde_json::json!({}),
        )
        .await;
        let ctx = f.ctx();
        f.write("raw.src", &[0]).await; // bad input arrives

        let r1 = tick_schedules(&ctx, Some(&["mart".to_string()]), false, None)
            .await
            .unwrap();
        assert!(r1.triggered_bundles.is_empty());
        assert_eq!(r1.errors.len(), 1, "{:?}", r1.errors);
        assert!(
            r1.errors[0].contains("failure 1 in a row"),
            "{:?}",
            r1.errors
        );

        // Next tick: still due (input changed), but inside the 1-minute backoff.
        let r2 = tick_schedules(&ctx, Some(&["mart".to_string()]), false, None)
            .await
            .unwrap();
        assert_eq!(r2.skipped_backoff.len(), 1, "{r2:?}");
        assert!(r2.errors.is_empty());

        // After the backoff it runs again, fails again, and does not alert again.
        let later = Utc::now() + chrono::Duration::minutes(2);
        let r3 = tick_schedules(&ctx, Some(&["mart".to_string()]), false, Some(later))
            .await
            .unwrap();
        assert!(
            r3.errors[0].contains("failure 2 in a row"),
            "{:?}",
            r3.errors
        );
        let streak = job_state::load_streak(&f.db, "build:site-b:mart.dst").unwrap();
        assert_eq!(streak.failures, 2);
        let next = DateTime::parse_from_rfc3339(&streak.next_attempt_at).unwrap();
        assert!(next.with_timezone(&Utc) > Utc::now() + chrono::Duration::seconds(100));
        assert_eq!(f.alerts_titled("Scheduled refresh failed").len(), 1);
        let runs =
            f.db.list_scheduled_runs(Some("site-b"), Some("mart.dst"), 10)
                .unwrap();
        assert_eq!(runs.len(), 2);
        assert!(runs.iter().all(|r| r.status == RUN_FAILED));
        assert_eq!(f.refs().await, vec!["main"], "no sched_* branch left");

        // Input fixed: the next eligible run succeeds and recovers once.
        f.write("raw.src", &[1, 2]).await;
        let much_later = Utc::now() + chrono::Duration::minutes(10);
        let r4 = tick_schedules(&ctx, Some(&["mart".to_string()]), false, Some(much_later))
            .await
            .unwrap();
        assert_eq!(r4.triggered_bundles.len(), 1, "{r4:?}");
        assert!(job_state::load_streak(&f.db, "build:site-b:mart.dst").is_none());
        let failed = f.alerts_titled("Scheduled refresh failed");
        assert_eq!(failed[0].status, "RESOLVED");
        assert_eq!(f.alerts_titled("Scheduled refresh recovered").len(), 1);
        let runs =
            f.db.list_scheduled_runs(Some("site-b"), Some("mart.dst"), 10)
                .unwrap();
        assert_eq!(runs[0].status, RUN_SUCCEEDED);
    }

    /// B7: a scheduled result whose fast-forward is refused because `main` moved is recorded as
    /// SKIPPED_MAIN_MOVED, alerted once, and does not overwrite the newer commit.
    #[tokio::test]
    async fn refused_fast_forward_is_recorded_and_alerted() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let f = fx().await;
        let slow = r#"import os, sys, time
time.sleep(3)
for line in open(os.path.join(os.environ['IN_DIR'], 'src.jsonl')):
    sys.stdout.write(line)
"#;
        f.seed(
            manifest(serde_json::json!({})),
            slow,
            &[1],
            serde_json::json!({}),
        )
        .await;
        f.write("raw.src", &[1, 2]).await;
        let ctx = f.ctx();
        let mart = ["mart".to_string()];
        let (report, concurrent) =
            tokio::join!(tick_schedules(&ctx, Some(&mart), false, None), async {
                tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
                f.write("mart.dst", &[7]).await // e.g. a PR merge lands meanwhile
            });
        let report = report.unwrap();
        assert_eq!(report.skipped_main_moved, vec!["mart.dst"], "{report:?}");
        assert!(report.triggered_bundles.is_empty());
        let meta = f.rest.load_table_fqn("mart.dst").await.unwrap().metadata;
        assert_eq!(meta.current_snapshot().unwrap().snapshot_id, concurrent);
        assert_eq!(f.refs().await, vec!["main"]);
        let runs = f.db.list_scheduled_runs(None, None, 10).unwrap();
        assert_eq!(runs[0].status, RUN_SKIPPED_MAIN_MOVED);
        assert_eq!(f.alerts_titled("main moved").len(), 1);
        assert!(job_state::in_backoff(&f.db, "main_moved:site-b:mart.dst", Utc::now()).is_none());
    }

    /// M1: a bundle found due by the (unlocked) scan is not built if, by the time the lock is
    /// held, a target was put on hold or its main moved (a revert does both).
    #[tokio::test]
    async fn a_revert_after_the_scan_stops_the_build() {
        let f = fx().await;
        let first = f.write("mart.dst", &[1]).await;
        let targets = vec!["mart.dst".to_string()];
        let scan = BTreeMap::from([("mart.dst".to_string(), Some(first))]);
        let recheck = |scan| {
            let (f, targets) = (&f, &targets);
            async move { recheck_after_lock(&f.rest, &f.router, None, targets, &scan).await }
        };
        let Ok((base, rows)) = recheck(scan.clone()).await else {
            panic!("recheck refused");
        };
        assert_eq!(rows["mart.dst"], 1, "exact base rows");
        assert_eq!(base["mart.dst"], first);

        let second = f.write("mart.dst", &[1, 2]).await;
        let Err(Recheck::Skip(err)) = recheck(scan).await else {
            panic!("expected a skip");
        };
        assert!(err.contains("moved since the scan"), "{err}");

        f.rest
            .set_properties(
                "mart.dst",
                BTreeMap::from([(HOLD_PROPERTY.into(), "true".into())]),
            )
            .await
            .unwrap();
        let scan = BTreeMap::from([("mart.dst".to_string(), Some(second))]);
        let Err(Recheck::Skip(err)) = recheck(scan).await else {
            panic!("expected a skip");
        };
        assert!(err.ends_with(HELD_SUFFIX), "{err}");
    }

    /// A run revert that reverts one table and is then refused on the next must say which
    /// tables it already reverted (not "nothing changed").
    #[tokio::test]
    async fn run_revert_that_stops_partway_names_what_it_reverted() {
        use iceage_storage::iceberg::{SUMMARY_RUN, SUMMARY_SHA};
        let f = fx().await;
        let code = |run: Option<&str>| {
            let mut p = BTreeMap::from([(SUMMARY_SHA.to_string(), "sha".to_string())]);
            if let Some(r) = run {
                p.insert(SUMMARY_RUN.to_string(), r.to_string());
            }
            p
        };
        let mut before = BTreeMap::new();
        for t in ["mart.a", "mart.b"] {
            let b = write_arrow_snapshot(
                &f.rest,
                &f.router,
                t,
                Some("main"),
                &[ids_batch(&[1])],
                code(None),
            )
            .await
            .unwrap();
            before.insert(t, b);
            write_arrow_snapshot(
                &f.rest,
                &f.router,
                t,
                Some("main"),
                &[ids_batch(&[2])],
                code(Some("r1")),
            )
            .await
            .unwrap();
        }
        // A pre-rollback hook during which another writer commits to mart.b.
        let (rest2, router2) = (f.rest.clone(), f.router.clone());
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(move || {
                let (rest, router) = (rest2.clone(), router2.clone());
                async move {
                    write_arrow_snapshot(
                        &rest,
                        &router,
                        "mart.b",
                        Some("main"),
                        &[ids_batch(&[9])],
                        BTreeMap::new(),
                    )
                    .await
                    .unwrap();
                    "ok"
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        f.hooks
            .upsert_hook(crate::hooks::UpsertHookRequest {
                id: None,
                name: "other-writer".into(),
                point: "pre-rollback".into(),
                scope: "global".into(),
                kind: "http".into(),
                command_or_ref: format!("http://{addr}/"),
                critical: true,
                enabled: true,
                timeout_sec: 10,
            })
            .unwrap();

        let err = crate::pr::revert_table(&f.ctx(), None, None, Some("r1"), true, false)
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(matches!(err, IceAgeError::Conflict(_)), "{err:?}");
        assert!(msg.contains(crate::pr::REVERT_PARTIAL_MARKER), "{msg}");
        assert!(
            msg.contains(&format!("mart.a -> {}", before["mart.a"])),
            "{msg}"
        );
        assert!(msg.contains("then mart.b failed"), "{msg}");
        let a = f.rest.load_table_fqn("mart.a").await.unwrap().metadata;
        assert_eq!(a.current_snapshot().unwrap().snapshot_id, before["mart.a"]);
        assert!(a.is_held());
    }

    /// Main-moved discards back off after MAIN_MOVED_BACKOFF_AFTER in a row.
    #[test]
    fn main_moved_backs_off_after_three_in_a_row() {
        let db = StateDb::open_in_memory().unwrap();
        let alerts = AlertEngine::new(Arc::new(StateDb::open_in_memory().unwrap()));
        let job = job_state::main_moved_job("site-b", "mart.dst");
        let now = Utc::now();
        for n in 1..=MAIN_MOVED_BACKOFF_AFTER {
            assert!(
                job_state::in_backoff(&db, &job, now).is_none(),
                "before #{n}"
            );
            job_state::record_failure(
                &db,
                &alerts,
                &job,
                now,
                "moved",
                n >= MAIN_MOVED_BACKOFF_AFTER,
                |_| NewAlert {
                    severity: AlertSeverity::Warning,
                    category: AlertCategory::Freshness,
                    catalog_id: None,
                    asset_fqn: None,
                    title: "moved".into(),
                    message: String::new(),
                    details_json: serde_json::json!({}),
                },
            );
        }
        assert!(job_state::in_backoff(&db, &job, now).is_some());
    }

    /// B8: the scheduler does not race this server's own PR build or merge on a table.
    #[tokio::test]
    async fn busy_table_is_skipped_until_the_lock_is_free() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let f = fx().await;
        f.seed(
            manifest(serde_json::json!({})),
            FAIL_ON_ZERO,
            &[1],
            serde_json::json!({}),
        )
        .await;
        f.write("raw.src", &[1, 2]).await;
        let ctx = f.ctx();
        let guard = table_lock::lock_tables(f.rest.base_url(), &["mart.dst".to_string()]).await;
        let r1 = tick_schedules(&ctx, Some(&["mart".to_string()]), false, None)
            .await
            .unwrap();
        assert_eq!(r1.skipped_busy, vec!["mart.dst"]);
        assert!(r1.triggered_bundles.is_empty());
        drop(guard);
        let r2 = tick_schedules(&ctx, Some(&["mart".to_string()]), false, None)
            .await
            .unwrap();
        assert_eq!(r2.triggered_bundles.len(), 1, "{r2:?}");
    }

    /// A bundle attached with its own target as an input (allowed before validation rejected
    /// it) must not rebuild itself on every tick: the scheduler refuses it with the reason, and
    /// nothing is built or committed.
    #[tokio::test]
    async fn own_target_listed_as_input_is_refused_not_rebuilt() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let f = fx().await;
        let m = manifest(serde_json::json!({
            "inputs": {"src": "raw.src", "me": "mart.dst"},
            "schedule": "* * * * *"
        }));
        // The stored pin for `me` is an older snapshot, as it is after any committed run.
        let dst = f
            .seed(m, FAIL_ON_ZERO, &[1], serde_json::json!({ "me": 12345 }))
            .await;
        f.write("raw.src", &[1, 2]).await;
        let ctx = f.ctx();
        for i in 0..3 {
            let later = Utc::now() + chrono::Duration::minutes(2 * i);
            let r = tick_schedules(&ctx, Some(&["mart".to_string()]), false, Some(later))
                .await
                .unwrap();
            assert!(r.triggered_bundles.is_empty(), "{r:?}");
            assert!(
                r.skipped_untrusted
                    .iter()
                    .any(|e| e.contains("cannot read its own target")),
                "{r:?}"
            );
        }
        let meta = f.rest.load_table_fqn("mart.dst").await.unwrap().metadata;
        assert_eq!(meta.current_snapshot().unwrap().snapshot_id, dst);
        assert_eq!(f.refs().await, vec!["main"]);
    }

    /// An instance scoped to some namespaces does not build bundles in the others.
    #[tokio::test]
    async fn namespace_scope_limits_which_tables_are_scanned() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let f = fx().await;
        f.seed(
            manifest(serde_json::json!({})),
            FAIL_ON_ZERO,
            &[1],
            serde_json::json!({}),
        )
        .await;
        let ctx = f.ctx();
        let raw_only = ["raw".to_string()];
        let r = tick_schedules(&ctx, Some(&raw_only), true, None)
            .await
            .unwrap();
        assert!(
            r.triggered_bundles.is_empty() && r.unchanged.is_empty(),
            "{r:?}"
        );
        assert_eq!(r.scanned_tables, 1, "only raw.src is scanned: {r:?}");
        let both = ["raw".to_string(), "mart".to_string()];
        let r = tick_schedules(&ctx, Some(&both), true, None).await.unwrap();
        assert_eq!(r.scanned_tables, 2, "{r:?}");
        assert_eq!(r.triggered_bundles.len() + r.unchanged.len(), 1, "{r:?}");
    }

    /// A table whose scheduled build failed is rebuilt on the next tick once a fix is merged
    /// (reason `forced_after_fix_merge`, no backoff); success clears the streak and the alert.
    #[tokio::test]
    async fn fix_merge_forces_a_rerun_that_clears_the_failure() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let f = fx().await;
        f.seed(
            manifest(serde_json::json!({})),
            FAIL_ON_ZERO,
            &[1],
            serde_json::json!({}),
        )
        .await;
        let ctx = f.ctx();
        let mart = ["mart".to_string()];
        let targets = vec!["mart.dst".to_string()];
        f.write("raw.src", &[0]).await;
        let r1 = tick_schedules(&ctx, Some(&mart), false, None)
            .await
            .unwrap();
        assert_eq!(r1.errors.len(), 1, "{r1:?}");
        assert_eq!(f.alerts_titled("Scheduled refresh failed").len(), 1);
        // A table that is not failing is not marked.
        assert!(mark_rerun_after_fix_merge(&ctx, &["raw.src".to_string()]).is_empty());
        assert!(!fix_merge_marked(&ctx, &targets));

        // The input is repaired and the PR merges; the build is still inside its backoff.
        f.write("raw.src", &[1, 2]).await;
        let r2 = tick_schedules(&ctx, Some(&mart), false, None)
            .await
            .unwrap();
        assert_eq!(r2.skipped_backoff.len(), 1, "{r2:?}");
        assert_eq!(mark_rerun_after_fix_merge(&ctx, &targets), targets);

        let r3 = tick_schedules(&ctx, Some(&mart), false, None)
            .await
            .unwrap();
        assert_eq!(r3.triggered_bundles.len(), 1, "{r3:?}");
        assert_eq!(r3.triggered_bundles[0].reason, REASON_FORCED_AFTER_FIX);
        assert!(job_state::load_streak(&f.db, "build:site-b:mart.dst").is_none());
        assert_eq!(
            f.alerts_titled("Scheduled refresh failed")[0].status,
            "RESOLVED"
        );
        let runs =
            f.db.list_scheduled_runs(Some("site-b"), Some("mart.dst"), 10)
                .unwrap();
        assert_eq!(runs[0].status, RUN_SUCCEEDED);
        assert_eq!(runs[0].reason, REASON_FORCED_AFTER_FIX);
        assert!(!fix_merge_marked(&ctx, &targets), "the mark is used up");
    }

    const COPY_ALL: &str = r#"import os, sys
for l in open(os.path.join(os.environ['IN_DIR'], 'src.jsonl')):
    sys.stdout.write(l)
"#;

    fn two_col_batch(ids: &[i64]) -> RecordBatch {
        let schema = Arc::new(ArrowSchema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("note", DataType::Int64, true),
        ]));
        RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(ids.to_vec())),
                Arc::new(Int64Array::from(ids.to_vec())),
            ],
        )
        .unwrap()
    }

    /// `SELECT *` over an input that gained a column: the scheduled rebuild is not published,
    /// the table is put on hold, and one drift alert names the new column.
    #[tokio::test]
    async fn scheduled_rebuild_with_new_column_is_blocked_and_held() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let f = fx().await;
        let before = f
            .seed(
                manifest(serde_json::json!({})),
                COPY_ALL,
                &[1],
                serde_json::json!({}),
            )
            .await;
        let ctx = f.ctx();
        let mart = ["mart".to_string()];
        write_arrow_snapshot(
            &f.rest,
            &f.router,
            "raw.src",
            Some("main"),
            &[two_col_batch(&[1, 2])],
            BTreeMap::new(),
        )
        .await
        .unwrap();

        let r = tick_schedules(&ctx, Some(&mart), false, None)
            .await
            .unwrap();
        assert!(r.triggered_bundles.is_empty(), "{r:?}");
        let after = f.rest.load_table_fqn("mart.dst").await.unwrap().metadata;
        assert_eq!(
            after.current_snapshot().map(|s| s.snapshot_id),
            Some(before),
            "main did not move"
        );
        assert!(after.is_held());
        assert_eq!(
            after
                .properties
                .get(HOLD_REASON_PROPERTY)
                .map(String::as_str),
            Some(HOLD_REASON_SCHEMA_CHANGE)
        );
        assert_eq!(f.refs().await, vec!["main"], "build branch dropped");
        let runs =
            f.db.list_scheduled_runs(Some("site-b"), Some("mart.dst"), 10)
                .unwrap();
        assert_eq!(runs[0].status, RUN_SCHEMA_CHANGE_BLOCKED);
        let alerts = f.alerts_titled("schema change");
        assert_eq!(alerts.len(), 1, "{alerts:?}");
        assert_eq!(alerts[0].category, "drift");
        assert_eq!(
            alerts[0].details_json["dedup_key"],
            schema_gate_dedup_key("mart.dst")
        );
        assert!(
            alerts[0].message.contains("added [note"),
            "{}",
            alerts[0].message
        );
        assert!(alerts[0].message.contains("reviewed PR is needed"));
        // On hold: the next tick leaves it alone and does not alert again.
        let r2 = tick_schedules(&ctx, Some(&mart), false, None)
            .await
            .unwrap();
        assert!(r2.skipped_held.contains(&"mart.dst".to_string()), "{r2:?}");
        assert_eq!(f.alerts_titled("schema change").len(), 1);
    }

    /// With `schema_change_policy = allow` the same rebuild is published.
    #[tokio::test]
    async fn scheduled_rebuild_with_new_column_publishes_when_policy_allows() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let f = fx().await;
        f.seed(
            manifest(serde_json::json!({})),
            COPY_ALL,
            &[1],
            serde_json::json!({}),
        )
        .await;
        crate::guardrails::upsert_guardrail(
            &f.db,
            crate::guardrails::UpsertGuardrailRequest {
                scope: "global".into(),
                require_signed_bundle: true,
                require_active_signer: false,
                require_gates_pass: true,
                schema_change_policy: "allow".into(),
                max_row_delta_percent: None,
                require_git_clean: false,
                max_branch_age_hours: 24,
                require_approvals: 0,
                require_independent_approver: false,
                require_human_approvals: 0,
            },
        )
        .unwrap();
        let ctx = f.ctx();
        write_arrow_snapshot(
            &f.rest,
            &f.router,
            "raw.src",
            Some("main"),
            &[two_col_batch(&[1, 2])],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let r = tick_schedules(&ctx, Some(&["mart".to_string()]), false, None)
            .await
            .unwrap();
        assert_eq!(r.triggered_bundles.len(), 1, "{r:?}");
        assert!(!f
            .rest
            .load_table_fqn("mart.dst")
            .await
            .unwrap()
            .metadata
            .is_held());
        assert!(f.alerts_titled("schema change").is_empty());
    }

    #[test]
    fn column_changes_lists_added_removed_and_retyped() {
        let s = |v: &[(&str, &str)]| -> Vec<(String, String)> {
            v.iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect()
        };
        let (a, r, c) = column_changes(
            &s(&[("id", "long"), ("old", "string"), ("n", "int")]),
            &s(&[("id", "long"), ("new", "string"), ("n", "long")]),
        );
        assert_eq!(a, vec!["new string"]);
        assert_eq!(r, vec!["old string"]);
        assert_eq!(c, vec!["n int -> long"]);
    }
}
