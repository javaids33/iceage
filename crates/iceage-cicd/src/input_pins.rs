//! Links between a PR and another team's change, kept in the state database's key-value store.
//!
//! - **Input pins.** A PR can be built on an input snapshot that is not on the input's `main`
//!   yet (an upstream PR's head). Such a PR must not merge until the upstream change is on `main`
//!   and the PR has been rebuilt on it (`update-branch`): [`check_pinned_inputs`].
//! - **Fixed notices.** A PR can name the upstream-change notices (alerts) it answers; merging it
//!   resolves them: [`resolve_fixed_notices`].
//!
//! The PR record itself is not changed, so these links work for every merge path that calls the
//! functions here.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use iceage_core::bundle::Manifest;
use iceage_core::{IceAgeError, Result};
use iceage_exec::runner::pin_external_inputs;
use iceage_storage::db::{PullRequestRecord, StateDb};
use iceage_storage::iceberg::{IcebergRestClient, TableMetadata};

use crate::alerts::AlertEngine;

const PINS_PREFIX: &str = "pr_input_pins:";
const FIXES_PREFIX: &str = "pr_fixes_notices:";
/// Most notices one PR may name.
pub const MAX_FIXED_NOTICES: usize = 20;

#[derive(Debug, Serialize, Deserialize)]
struct PinRecord {
    /// The inputs the caller pinned: alias -> snapshot.
    pins: BTreeMap<String, i64>,
    /// The bundle's inputs: alias -> table.
    inputs: BTreeMap<String, String>,
    /// The PR's head snapshots when it was built on these pins. A rebuild changes them, which
    /// ends the restriction.
    head_snapshots: serde_json::Value,
}

/// Current `main` snapshots of the manifest's inputs, with `requested` (alias -> snapshot) laid
/// over them. Refuses an alias that is not an input of the bundle.
pub async fn with_current_pins(
    rest: &IcebergRestClient,
    manifest: &Manifest,
    requested: &BTreeMap<String, i64>,
) -> Result<BTreeMap<String, i64>> {
    if let Some(alias) = requested.keys().find(|a| !manifest.inputs.contains_key(*a)) {
        let known: Vec<&str> = manifest.inputs.keys().map(String::as_str).collect();
        return Err(IceAgeError::InvalidInput(format!(
            "input {alias:?} is not an input of this bundle (inputs: {})",
            known.join(", ")
        )));
    }
    let mut pins = pin_external_inputs(rest, manifest).await?;
    pins.extend(requested.iter().map(|(a, id)| (a.clone(), *id)));
    Ok(pins)
}

/// Remember which inputs `pr` was built on pinned snapshots of.
pub fn record_input_pins(
    db: &StateDb,
    pr: &PullRequestRecord,
    pins: &BTreeMap<String, i64>,
    inputs: &BTreeMap<String, String>,
) -> Result<()> {
    let rec = PinRecord {
        pins: pins.clone(),
        inputs: inputs.clone(),
        head_snapshots: pr.head_snapshots_json.clone(),
    };
    db.put_kv(
        &format!("{PINS_PREFIX}{}", pr.id),
        &serde_json::to_value(rec)?,
    )
}

/// Pins that are not the input's current `main`, as `alias=snapshot`.
fn pins_off_main(rec: &PinRecord, main_now: &BTreeMap<String, Option<i64>>) -> Vec<String> {
    rec.pins
        .iter()
        .filter(|(alias, id)| main_now.get(*alias).copied().flatten() != Some(**id))
        .map(|(alias, id)| format!("{alias}={id}"))
        .collect()
}

/// Where one pinned input snapshot stands against its input table, and what to do next.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PinState {
    pub alias: String,
    pub table: String,
    /// Snapshot ids as strings: they do not fit a JavaScript number.
    pub pinned_snapshot_id: String,
    pub main_snapshot_id: Option<String>,
    /// `on_main`, `merged` (on main, which has moved on), `waiting` (on another branch),
    /// `orphaned` (on no branch), `expired` (gone from the table) or `unknown`.
    pub state: String,
    pub next_step: String,
}

/// Snapshot ids from `start` back through its parents.
fn ancestry(md: &TableMetadata, start: i64) -> Vec<i64> {
    let mut out = Vec::new();
    let mut cur = Some(start);
    while let Some(id) = cur {
        if out.contains(&id) {
            break;
        }
        out.push(id);
        cur = md.snapshot_by_id(id).and_then(|s| s.parent_snapshot_id);
    }
    out
}

/// Classify `pinned` against the table's `main` and its other branches and tags.
pub fn classify_pin(md: &TableMetadata, pinned: i64) -> (&'static str, String) {
    let main = md.current_snapshot().map(|s| s.snapshot_id);
    if main == Some(pinned) {
        return (
            "on_main",
            "Nothing to do: the pinned snapshot is the input's main.".into(),
        );
    }
    if md.snapshot_by_id(pinned).is_none() {
        return (
            "expired",
            "The pinned snapshot is no longer in the input table. Run update-branch to rebuild \
             on main, or check in again pinned to a snapshot that exists."
                .into(),
        );
    }
    if main.is_some_and(|m| ancestry(md, m).contains(&pinned)) {
        return (
            "merged",
            "The pinned snapshot is on main and main has moved on since. Run update-branch to \
             rebuild on the latest main."
                .into(),
        );
    }
    let mut on: Vec<&str> = md
        .refs
        .iter()
        .filter(|(name, r)| {
            name.as_str() != "main"
                && if r.ref_type == "tag" {
                    r.snapshot_id == pinned
                } else {
                    ancestry(md, r.snapshot_id).contains(&pinned)
                }
        })
        .map(|(name, _)| name.as_str())
        .collect();
    on.sort_unstable();
    if !on.is_empty() {
        return (
            "waiting",
            format!(
                "The pinned snapshot is on {} and not on main yet. Wait for that change to \
                 merge, then run update-branch.",
                on.join(", ")
            ),
        );
    }
    (
        "orphaned",
        "The pinned snapshot is on no branch and not on main: the upstream change was rebuilt \
         (for example merged while out of date) or closed. If it merged, run update-branch to \
         rebuild on main; if it is still open, check in again pinned to its new head."
            .into(),
    )
}

fn pin_record(db: &StateDb, pr: &PullRequestRecord) -> Result<Option<PinRecord>> {
    let Some(raw) = db.get_kv(&format!("{PINS_PREFIX}{}", pr.id))? else {
        return Ok(None);
    };
    let Ok(rec) = serde_json::from_value::<PinRecord>(raw) else {
        return Ok(None);
    };
    // A rebuild since (head snapshots changed) built the PR on main: the pins no longer apply.
    Ok((rec.head_snapshots == pr.head_snapshots_json).then_some(rec))
}

/// The state of each input `pr` is pinned to; empty when it has no pins in force.
pub async fn pin_states(
    db: &StateDb,
    rest: &IcebergRestClient,
    pr: &PullRequestRecord,
) -> Result<Vec<PinState>> {
    let Some(rec) = pin_record(db, pr)? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for (alias, pinned) in &rec.pins {
        let table = rec.inputs.get(alias).cloned().unwrap_or_default();
        let (main, state, next_step) = match rest.load_table_fqn(&table).await {
            Ok(l) => {
                let (state, next) = classify_pin(&l.metadata, *pinned);
                (
                    l.metadata
                        .current_snapshot()
                        .map(|s| s.snapshot_id.to_string()),
                    state.to_string(),
                    next,
                )
            }
            Err(e) => (
                None,
                "unknown".into(),
                format!("Could not load {table}: {e}"),
            ),
        };
        out.push(PinState {
            alias: alias.clone(),
            table,
            pinned_snapshot_id: pinned.to_string(),
            main_snapshot_id: main,
            state,
            next_step,
        });
    }
    Ok(out)
}

/// The notices `pr_id` says it answers.
pub fn fixed_notices(db: &StateDb, pr_id: &str) -> Result<Vec<String>> {
    Ok(db
        .get_kv(&format!("{FIXES_PREFIX}{pr_id}"))?
        .and_then(|raw| serde_json::from_value(raw).ok())
        .unwrap_or_default())
}

/// Refuses (`Conflict`) a PR built on input snapshots that are not on `main` now. A PR that was
/// rebuilt since (its head snapshots changed) is built on current `main` and passes.
pub async fn check_pinned_inputs(
    db: &StateDb,
    rest: &IcebergRestClient,
    pr: &PullRequestRecord,
) -> Result<()> {
    let Some(rec) = pin_record(db, pr)? else {
        return Ok(());
    };
    let mut main_now = BTreeMap::new();
    let mut why = BTreeMap::new();
    for (alias, pinned) in &rec.pins {
        let Some(fqn) = rec.inputs.get(alias) else {
            continue;
        };
        let md = rest.load_table_fqn(fqn).await?.metadata;
        main_now.insert(alias.clone(), md.current_snapshot().map(|s| s.snapshot_id));
        let (state, next) = classify_pin(&md, *pinned);
        why.insert(format!("{alias}={pinned}"), format!("{state}: {next}"));
    }
    let off = pins_off_main(&rec, &main_now);
    if off.is_empty() {
        return Ok(());
    }
    let detail: Vec<String> = off
        .iter()
        .map(|p| match why.get(p) {
            Some(w) => format!("{p} ({w})"),
            None => p.clone(),
        })
        .collect();
    Err(IceAgeError::Conflict(format!(
        "PR #{} cannot merge: inputs pinned to snapshots that are not on main: {}",
        pr.number,
        detail.join("; ")
    )))
}

/// Remember the notices that `pr_id` answers.
pub fn link_fixed_notices(db: &StateDb, pr_id: &str, notice_ids: &[String]) -> Result<()> {
    if notice_ids.is_empty() {
        return Ok(());
    }
    db.put_kv(
        &format!("{FIXES_PREFIX}{pr_id}"),
        &serde_json::to_value(notice_ids)?,
    )
}

/// After `pr_id` merged: resolve the notices it answered and drop its links. Returns the ids
/// that were resolved.
pub fn resolve_fixed_notices(
    db: &StateDb,
    alerts: &AlertEngine,
    pr_id: &str,
) -> Result<Vec<String>> {
    let mut resolved = Vec::new();
    if let Some(raw) = db.get_kv(&format!("{FIXES_PREFIX}{pr_id}"))? {
        let ids: Vec<String> = serde_json::from_value(raw).unwrap_or_default();
        for id in ids {
            if alerts.resolve_alert(&id)? {
                resolved.push(id);
            }
        }
    }
    db.delete_kv(&format!("{FIXES_PREFIX}{pr_id}"))?;
    db.delete_kv(&format!("{PINS_PREFIX}{pr_id}"))?;
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use arrow::array::Int64Array;
    use arrow::datatypes::{DataType, Field, Schema as ArrowSchema};
    use arrow::record_batch::RecordBatch;
    use iceage_core::bundle::Bundle;
    use iceage_core::keyring::{sign_bundle, signing_key_from_hex, Keyring};
    use iceage_exec::polyglot::PolyglotConfig;
    use iceage_storage::iceberg::{attach_code, write_arrow_snapshot};
    use iceage_storage::routes::StorageRouter;
    use object_store::memory::InMemory;

    use super::*;
    use crate::alerts::{AlertCategory, AlertSeverity, NewAlert};
    use crate::hooks::HookEngine;
    use crate::pr::{
        merge_pr, open_pr, update_pr_branch, CicdContext, OpenPrRequest, PR_MERGED, PR_READY,
    };
    use crate::workflows::WorkflowEngine;

    fn record(pins: &[(&str, i64)]) -> PinRecord {
        PinRecord {
            pins: pins.iter().map(|(a, i)| (a.to_string(), *i)).collect(),
            inputs: BTreeMap::new(),
            head_snapshots: serde_json::json!({}),
        }
    }

    #[test]
    fn a_pin_is_off_main_unless_it_is_the_current_main_snapshot() {
        let rec = record(&[("a", 1), ("b", 2), ("c", 3)]);
        let main_now = BTreeMap::from([
            ("a".to_string(), Some(1)),
            ("b".to_string(), Some(9)),
            ("c".to_string(), None),
        ]);
        assert_eq!(pins_off_main(&rec, &main_now), ["b=2", "c=3"]);
        let all_on_main = BTreeMap::from([
            ("a".to_string(), Some(1)),
            ("b".to_string(), Some(2)),
            ("c".to_string(), Some(3)),
        ]);
        assert!(pins_off_main(&rec, &all_on_main).is_empty());
    }

    #[test]
    fn a_pin_is_classified_by_where_it_sits_in_the_input_table() {
        // 1 <- 2 <- 3 (main); 2 <- 4 (branch pr_9); 5 on no branch; tag t on 1.
        let md: TableMetadata = serde_json::from_value(serde_json::json!({
            "current-snapshot-id": 3,
            "snapshots": [
                {"snapshot-id": 1, "sequence-number": 1},
                {"snapshot-id": 2, "parent-snapshot-id": 1, "sequence-number": 2},
                {"snapshot-id": 3, "parent-snapshot-id": 2, "sequence-number": 3},
                {"snapshot-id": 4, "parent-snapshot-id": 2, "sequence-number": 4},
                {"snapshot-id": 5, "parent-snapshot-id": 1, "sequence-number": 5}
            ],
            "refs": {
                "main": {"snapshot-id": 3, "type": "branch"},
                "pr_9": {"snapshot-id": 4, "type": "branch"},
                "t": {"snapshot-id": 1, "type": "tag"}
            }
        }))
        .unwrap();
        let state = |id| classify_pin(&md, id).0;
        assert_eq!(state(3), "on_main");
        assert_eq!(state(2), "merged");
        assert_eq!(state(4), "waiting");
        assert!(classify_pin(&md, 4).1.contains("pr_9"));
        assert_eq!(state(5), "orphaned");
        assert_eq!(state(99), "expired");
    }

    #[test]
    fn merging_resolves_the_notices_a_pr_answers_and_only_those() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone());
        let mk = |title: &str| {
            alerts
                .emit(NewAlert {
                    severity: AlertSeverity::Warning,
                    category: AlertCategory::UpstreamChange,
                    catalog_id: Some("cat".into()),
                    asset_fqn: Some("mart.daily".into()),
                    title: title.into(),
                    message: String::new(),
                    details_json: serde_json::json!({}),
                })
                .unwrap()
                .id
        };
        let (fixed, other) = (mk("one"), mk("two"));
        link_fixed_notices(&db, "pr-1", std::slice::from_ref(&fixed)).unwrap();

        let resolved = resolve_fixed_notices(&db, &alerts, "pr-1").unwrap();
        assert_eq!(resolved, std::slice::from_ref(&fixed));
        let status = |id: &str| {
            alerts
                .list_alerts(None)
                .unwrap()
                .into_iter()
                .find(|a| a.id == id)
                .unwrap()
                .status
        };
        assert_eq!(status(&fixed), "RESOLVED");
        assert_eq!(status(&other), "OPEN");
        // The link is gone, so a second call resolves nothing.
        assert!(resolve_fixed_notices(&db, &alerts, "pr-1")
            .unwrap()
            .is_empty());
    }

    fn id_val_batch(ids: &[i64]) -> RecordBatch {
        let schema = Arc::new(ArrowSchema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("val", DataType::Int64, false),
        ]));
        RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(ids.to_vec())),
                Arc::new(Int64Array::from(
                    ids.iter().map(|i| i * 10).collect::<Vec<_>>(),
                )),
            ],
        )
        .unwrap()
    }

    fn passthrough_bundle(version: &str, target: &str) -> Bundle {
        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            serde_json::to_vec(&serde_json::json!({
                "name": "orders_out",
                "version": version,
                "kind": "exec",
                "runtime": "python",
                "protocol": "jsonl",
                "target": target,
                "entrypoint": "run.py",
                "inputs": {"src": "raw.orders"},
            }))
            .unwrap(),
        );
        let script = "import json, os, sys\nwith open(os.path.join(os.environ['IN_DIR'], 'src.jsonl')) as f:\n    for line in f:\n        r = json.loads(line)\n        sys.stdout.write(json.dumps({'id': r['id'], 'val': r['val']}) + '\\n')\n";
        files.insert("run.py".into(), script.as_bytes().to_vec());
        Bundle::new(files).unwrap()
    }

    /// A fix PR built on an upstream PR's snapshot cannot merge until that snapshot is on the
    /// input's `main` and the PR was rebuilt; `update-branch` (a rebuild on current `main`)
    /// lifts the restriction.
    #[tokio::test]
    async fn pr_built_on_a_pinned_input_snapshot_merges_only_after_update_branch() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();
        let t = "mart.orders_out";

        let in1 = write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("main"),
            &[id_val_batch(&[1, 2, 3])],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let b1 = passthrough_bundle("1.0.0", t);
        let p1 = sign_bundle(&b1, &sk).unwrap();
        let main1 = write_arrow_snapshot(
            &rest,
            &router,
            t,
            Some("main"),
            &[id_val_batch(&[1, 2, 3])],
            p1.clone(),
        )
        .await
        .unwrap();
        let mut blob = p1;
        blob.insert("inputs".into(), serde_json::json!({"src": in1}).to_string());
        attach_code(&rest, &router, t, main1, b1.pack().unwrap(), blob)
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

        // The upstream team's PR head: a snapshot of raw.orders that is not on main.
        let upstream_head = write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("up_pr"),
            &[id_val_batch(&[1, 2, 3, 4])],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        assert_ne!(upstream_head, in1);

        let b2 = passthrough_bundle("2.0.0", t);
        let p2 = sign_bundle(&b2, &sk).unwrap();
        let opened = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Adapt to upstream".into(),
                description: String::new(),
                author: "alice".into(),
                payload: b2.pack().unwrap(),
                signed_props: p2,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
                pins_override: Some(BTreeMap::from([("src".to_string(), upstream_head)])),
            },
        )
        .await
        .unwrap();
        // It was built on the upstream snapshot: 4 rows, not main's 3.
        assert_eq!(opened.diff_summary.head_rows[t], 4);
        let candidate_inputs = &opened.diff_summary.comparison[t].candidate_inputs;
        assert_eq!(candidate_inputs.get("src"), Some(&upstream_head));
        assert_eq!(
            opened.pr.status, PR_READY,
            "{:?}",
            opened.diff_summary.guardrails
        );
        record_input_pins(
            &db,
            &opened.pr,
            &BTreeMap::from([("src".to_string(), upstream_head)]),
            &BTreeMap::from([("src".to_string(), "raw.orders".to_string())]),
        )
        .unwrap();

        // Refused while the pinned snapshot is not on main.
        let err = check_pinned_inputs(&db, &rest, &opened.pr)
            .await
            .unwrap_err();
        assert!(matches!(err, IceAgeError::Conflict(_)), "err={err:?}");
        let msg = err.to_string();
        assert!(
            msg.contains(&format!(
                "inputs pinned to snapshots that are not on main: src={upstream_head}"
            )),
            "{msg}"
        );
        // It says where the pin is and what to do next.
        assert!(
            msg.contains("waiting: The pinned snapshot is on up_pr and not on main yet")
                && msg.contains("then run update-branch"),
            "{msg}"
        );

        // The upstream change merges: raw.orders main moves on.
        let in2 = write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("main"),
            &[id_val_batch(&[1, 2, 3, 4])],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        // Still refused until the PR is rebuilt: it was built on `upstream_head`, not on main.
        assert!(check_pinned_inputs(&db, &rest, &opened.pr).await.is_err());

        // update-branch rebuilds on current main's input snapshot and lifts the restriction.
        let updated = update_pr_branch(&ctx, &opened.pr.id).await.unwrap();
        let rebuilt_inputs = &updated.diff_summary.comparison[t].candidate_inputs;
        assert_eq!(rebuilt_inputs.get("src"), Some(&in2));
        check_pinned_inputs(&db, &rest, &updated.pr).await.unwrap();
        let merged = merge_pr(&ctx, &opened.pr.id).await.unwrap();
        assert_eq!(merged.status, PR_MERGED);
    }
}
