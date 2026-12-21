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
use iceage_exec::sail::{exact_live_rows, CatalogBridge};
use iceage_storage::iceberg::find_code;

use crate::alerts::{AlertCategory, AlertSeverity, NewAlert};
use crate::hooks::HookContext;
use crate::pr::CicdContext;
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
}

fn sched_key(catalog_id: &str, fqn: &str) -> String {
    format!("sched:{catalog_id}:{fqn}")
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

pub async fn tick_schedules(
    ctx: &CicdContext<'_>,
    namespace_filter: Option<&str>,
    force: bool,
    now: Option<DateTime<Utc>>,
) -> Result<SchedulerTickReport> {
    let cur_time = now.unwrap_or_else(Utc::now);
    let mut report = SchedulerTickReport {
        catalog_id: ctx.catalog_id.to_string(),
        ..Default::default()
    };

    let namespaces: Vec<String> = if let Some(ns) = namespace_filter {
        vec![ns.to_string()]
    } else {
        ctx.rest
            .list_namespaces()
            .await?
            .into_iter()
            .map(|parts| parts.join("."))
            .collect()
    };

    let mut seen_shas: BTreeSet<String> = BTreeSet::new();
    let mut due_bundles: Vec<(Vec<u8>, BTreeMap<String, String>, String)> = Vec::new();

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
            for t in &targets {
                if let Ok(tl) = ctx.rest.load_table_fqn(t).await {
                    if tl.metadata.is_held() {
                        any_held = true;
                        report.skipped_held.push(t.clone());
                    }
                }
            }
            if any_held {
                continue;
            }

            let main_snap = loaded.metadata.current_snapshot().map(|s| s.snapshot_id);
            let unchanged_run = last_unchanged_run(ctx, &fqn, main_snap);

            // Check if inputs advanced or cron schedule is due
            let reason = if force {
                Some("forced".to_string())
            } else {
                let mut why = None;
                if !manifest.inputs.is_empty() {
                    if let (Ok(current_pins), Ok(stored_pins)) = (
                        pin_external_inputs(ctx.rest, &manifest).await,
                        read_pins_prop(&code.properties),
                    ) {
                        let stored_ext: BTreeMap<String, Option<i64>> = manifest
                            .inputs
                            .keys()
                            .map(|a| (a.clone(), stored_pins.get(a).copied()))
                            .collect();
                        let current_ext: BTreeMap<String, Option<i64>> = manifest
                            .inputs
                            .keys()
                            .map(|a| (a.clone(), current_pins.get(a).copied()))
                            .collect();
                        let checked_ext = unchanged_run.as_ref().map(|(_, p)| {
                            manifest
                                .inputs
                                .keys()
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
                let keep = ["sha256", "version", "kind", "signer", "signature"];
                let mut signed_only = BTreeMap::new();
                for k in keep {
                    if let Some(v) = code.properties.get(k) {
                        signed_only.insert(k.to_string(), v.clone());
                    }
                }
                due_bundles.push((code.payload, signed_only, r));
            }
        }
    }

    for (payload, signed_props, reason) in due_bundles {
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

        // Capture base snapshots for fast-forward and potential auto-rollback
        let mut base_snapshots = BTreeMap::new();
        let mut base_rows = BTreeMap::new();
        let mut rows_error = None;
        for t in &targets {
            if let Ok(tl) = ctx.rest.load_table_fqn(t).await {
                if let Some(snap) = tl.metadata.current_snapshot() {
                    base_snapshots.insert(t.clone(), snap.snapshot_id);
                    // Exact rows, or no run: the row-delta guardrail never sees a guessed base.
                    match exact_live_rows(ctx.router, ctx.sail, t, &tl.metadata, snap).await {
                        Ok(cnt) => {
                            base_rows.insert(t.clone(), cnt);
                        }
                        Err(e) => {
                            rows_error = Some(format!("{t}: {e}"));
                            break;
                        }
                    }
                }
            }
        }
        if let Some(e) = rows_error {
            report.errors.push(e);
            continue;
        }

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
                pins_override: None,
            },
        )
        .await
        {
            Ok(r) => r,
            Err(e) => {
                let bridge = CatalogBridge {
                    catalog_id: ctx.catalog_id,
                    rest: ctx.rest,
                    router: ctx.router,
                    sail: ctx.sail,
                };
                for t in &targets {
                    let _ = bridge.drop_branch(t, &branch).await;
                }
                let _ = ctx.alerts.emit(NewAlert {
                    severity: AlertSeverity::Warning,
                    category: AlertCategory::Freshness,
                    catalog_id: Some(ctx.catalog_id.to_string()),
                    asset_fqn: targets.first().cloned(),
                    title: format!("Scheduled refresh failed on {}", targets.join(", ")),
                    message: e.to_string(),
                    details_json: serde_json::json!({ "reason": reason }),
                });
                report.errors.push(format!("{}: {e}", targets.join(",")));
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
            continue;
        }

        let mut ff_ok = true;
        for t in &targets {
            let expected_base = base_snapshots.get(t).copied();
            if let Err(e) = bridge.fast_forward_branch(t, &branch, expected_base).await {
                report.errors.push(format!("{t}: fast-forward failed: {e}"));
                ff_ok = false;
            }
            let _ = bridge.drop_branch(t, &branch).await;
        }
        if !ff_ok {
            continue;
        }

        let mut rolled_back = false;
        if !manifest.after.is_empty() {
            let post_ctx = HookContext {
                context_id: &build_res.run_id,
                catalog_id: ctx.catalog_id,
                targets: &targets,
                branch: Some("main"),
                sail: ctx.sail,
                plugins: ctx.plugins.clone(),
            };
            if let Err(IceAgeError::HookFailed {
                auto_rolled_back, ..
            }) = ctx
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
                rolled_back = auto_rolled_back;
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
        let r1 = tick_schedules(&ctx, Some("mart"), false, None)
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
        let r2 = tick_schedules(&ctx, Some("mart"), false, None)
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
        let r1 = tick_schedules(&ctx, Some("mart"), false, None)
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
        let r2 = tick_schedules(&ctx, Some("mart"), false, None)
            .await
            .unwrap();
        assert!(r2.triggered_bundles.is_empty());
        assert!(r2.unchanged.is_empty(), "{:?}", r2.unchanged);
    }
}
