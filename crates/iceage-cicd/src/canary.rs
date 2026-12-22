//! Canary build: run a table's current code against input snapshots that are not on the inputs'
//! `main` (for example an upstream PR's head) and report what would change, without merging or
//! keeping anything. The upstream team asks this before merging, to learn which downstream
//! tables would break.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use uuid::Uuid;

use iceage_core::bundle::{Bundle, Manifest};
use iceage_core::guardrails::SchemaDiff;
use iceage_core::{IceAgeError, Result};
use iceage_exec::runner::{execute_bundle_on_branch, BuildBranchOptions, ExecContext};
use iceage_exec::sail::{CatalogBridge, DiffPreview};
use iceage_storage::iceberg::find_code;

use crate::guardrails::compute_schema_diff;
use crate::input_pins::with_current_pins;
use crate::pr::{signed_only, CicdContext};

#[derive(Debug, Clone, Serialize)]
pub struct CanaryGate {
    pub target: String,
    pub failures: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CanaryRowDiff {
    /// Rows the control build wrote.
    pub base_rows: i64,
    /// Rows the canary build wrote.
    pub head_rows: i64,
    pub diff: DiffPreview,
}

#[derive(Debug, Clone, Serialize)]
pub struct CanaryOutcome {
    /// What the head is compared with: always `"control"`.
    pub baseline: &'static str,
    /// Input snapshots of the head build.
    pub pins_used: BTreeMap<String, i64>,
    /// Input snapshots of the control build.
    pub control_pins_used: BTreeMap<String, i64>,
    /// Why the control build failed. No head build or diff is made then.
    pub control_error: Option<String>,
    /// Why the build failed (for example a column the code reads is gone).
    pub build_error: Option<String>,
    pub gate_results: Vec<CanaryGate>,
    /// The control's schema against the head's; `None` when a build failed.
    pub schema_diff: Option<SchemaDiff>,
    pub row_diff: Option<CanaryRowDiff>,
    /// Why the row diff could not be computed.
    pub row_diff_error: Option<String>,
    /// Columns the SQL code reads, per input alias (see `sql_guard::columns_used_by_input`).
    pub columns_used: BTreeMap<String, Vec<String>>,
    pub columns_used_error: Option<String>,
}

impl CanaryOutcome {
    /// The build succeeded and every gate passed.
    pub fn ok(&self) -> bool {
        self.control_error.is_none()
            && self.build_error.is_none()
            && self.gate_results.iter().all(|g| g.failures.is_empty())
    }
}

/// Columns each input is read for by the SQL entrypoints of `bundle`. Code that is not SQL
/// reads columns the text does not show, so it reports none.
pub fn columns_used_by_bundle(
    bundle: &Bundle,
    manifest: &Manifest,
) -> std::result::Result<BTreeMap<String, Vec<String>>, String> {
    if manifest.kind != "sql" {
        return Ok(BTreeMap::new());
    }
    let aliases: Vec<String> = manifest.inputs.keys().cloned().collect();
    let mut used: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for out in manifest.resolved_outputs().map_err(|e| e.to_string())? {
        let Some(bytes) = bundle.files.get(&out.entrypoint) else {
            continue;
        };
        let sql = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
        let per_input = iceage_core::sql_guard::columns_used_by_input(sql, &aliases)
            .map_err(|e| e.to_string())?;
        for (alias, cols) in per_input {
            used.entry(alias).or_default().extend(cols);
        }
    }
    Ok(used
        .into_iter()
        .map(|(alias, cols)| (alias, cols.into_iter().collect()))
        .collect())
}

/// Build `fqn`'s current code twice, each on its own temporary branch: a control on `base_pins`
/// and a head on `requested` (alias -> snapshot id; inputs left out use their current `main`).
/// Schema and rows of the head are compared with the control, not with the table's `main`, so
/// input data that changed since `main` was built does not show up as a difference. Both
/// branches are dropped. A failing build is reported in the outcome; an error is returned only
/// when the canary cannot be set up (no such table, no code, an unknown alias).
pub async fn run_canary(
    ctx: &CicdContext<'_>,
    fqn: &str,
    requested: &BTreeMap<String, i64>,
    base_requested: &BTreeMap<String, i64>,
) -> Result<CanaryOutcome> {
    // One build or merge per table at a time in this server, as for PRs.
    let _table_guard =
        crate::table_lock::lock_tables(ctx.rest.base_url(), std::slice::from_ref(&fqn.to_string()))
            .await;
    let loaded = ctx.rest.load_table_fqn(fqn).await?;
    let main_snap = loaded
        .metadata
        .current_snapshot()
        .map(|s| s.snapshot_id)
        .ok_or_else(|| IceAgeError::NotFound(format!("table {fqn} has no snapshots")))?;
    let code = find_code(ctx.router, &loaded.metadata, Some(main_snap))
        .await?
        .map_err(|r| IceAgeError::NotFound(r.message()))?;
    let bundle = Bundle::unpack(&code.payload)?;
    let manifest = bundle.manifest()?;
    let pins_used = with_current_pins(ctx.rest, &manifest, requested).await?;
    let control_pins_used = with_current_pins(ctx.rest, &manifest, base_requested).await?;
    let (columns_used, columns_used_error) = match columns_used_by_bundle(&bundle, &manifest) {
        Ok(c) => (c, None),
        Err(e) => (BTreeMap::new(), Some(e)),
    };

    let exec_ctx = ExecContext {
        catalog_id: ctx.catalog_id,
        rest: ctx.rest,
        router: ctx.router,
        sail: ctx.sail,
        keyring: ctx.keyring,
        plugins: ctx.plugins.clone(),
    };
    let signed = signed_only(&code.properties);
    let build = |prefix: &str, pins: &BTreeMap<String, i64>| {
        let branch = format!("{prefix}_{}", &Uuid::new_v4().simple().to_string()[..8]);
        let opts = BuildBranchOptions {
            branch,
            run_id: None,
            require_active_signer: false,
            polyglot: ctx.polyglot.clone(),
            fuel: None,
            fail_on_gate: false,
            pins_override: Some(pins.clone()),
        };
        let (exec_ctx, payload, signed) = (&exec_ctx, &code.payload, &signed);
        async move { execute_bundle_on_branch(exec_ctx, payload, signed, Some(fqn), &opts).await }
    };

    let mut out = CanaryOutcome {
        baseline: "control",
        pins_used,
        control_pins_used,
        control_error: None,
        build_error: None,
        gate_results: Vec::new(),
        schema_diff: None,
        row_diff: None,
        row_diff_error: None,
        columns_used,
        columns_used_error,
    };
    let bridge = ctx.bridge();
    // (target, branch) of every branch that exists and must be dropped.
    let mut created: Vec<(String, String)> = Vec::new();

    let control = build("canary_ctl", &out.control_pins_used).await;
    match &control {
        Ok(res) => created.extend(
            res.outputs
                .iter()
                .map(|o| (o.target.clone(), res.branch.clone())),
        ),
        Err(e) => out.control_error = Some(e.to_string()),
    }
    let control_head = control
        .as_ref()
        .ok()
        .and_then(|r| r.outputs.iter().find(|o| o.target == fqn));
    if out.control_error.is_none() && control_head.is_none() {
        out.control_error = Some(format!("the code did not write {fqn} in the control build"));
    }

    if let (None, Some(control_head)) = (&out.control_error, control_head) {
        match build("canary", &out.pins_used).await {
            Err(e) => out.build_error = Some(e.to_string()),
            Ok(res) => {
                created.extend(
                    res.outputs
                        .iter()
                        .map(|o| (o.target.clone(), res.branch.clone())),
                );
                out.gate_results = res
                    .outputs
                    .iter()
                    .map(|o| CanaryGate {
                        target: o.target.clone(),
                        failures: o.gate_failures.clone(),
                    })
                    .collect();
                match res.outputs.iter().find(|o| o.target == fqn) {
                    None => out.build_error = Some(format!("the code did not write {fqn}")),
                    Some(head) => {
                        diff_with_control(
                            &mut out,
                            &bridge,
                            fqn,
                            (control_head.snapshot_id, control_head.rows as i64),
                            (head.snapshot_id, head.rows as i64),
                        )
                        .await;
                    }
                }
            }
        }
    }
    // The branches only exist for the comparison.
    for (target, branch) in &created {
        match bridge.drop_branch(target, branch).await {
            Ok(()) | Err(IceAgeError::NotFound(_)) => {}
            Err(e) => tracing::warn!(
                "canary branch {branch} could not be dropped from {target}; drop it by hand: {e}"
            ),
        }
    }
    Ok(out)
}

/// Schema and row diff of the head build against the control build; each is
/// `(snapshot id, rows written)`.
async fn diff_with_control(
    out: &mut CanaryOutcome,
    bridge: &CatalogBridge<'_>,
    fqn: &str,
    control: (i64, i64),
    head: (i64, i64),
) {
    let loaded = match bridge.rest.load_table_fqn(fqn).await {
        Ok(l) => l,
        Err(e) => {
            out.row_diff_error = Some(e.to_string());
            return;
        }
    };
    out.schema_diff = Some(compute_schema_diff(
        loaded.metadata.snapshot_schema(control.0),
        loaded.metadata.snapshot_schema(head.0),
    ));
    match bridge
        .diff_snapshots(fqn, head.0, Some(control.0), 20)
        .await
    {
        Ok(diff) => {
            out.row_diff = Some(CanaryRowDiff {
                base_rows: control.1,
                head_rows: head.1,
                diff,
            })
        }
        Err(e) => out.row_diff_error = Some(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use arrow::array::Int64Array;
    use arrow::datatypes::{DataType, Field, Schema as ArrowSchema};
    use arrow::record_batch::RecordBatch;
    use iceage_core::keyring::{sign_bundle, signing_key_from_hex, Keyring};
    use iceage_exec::polyglot::PolyglotConfig;
    use iceage_storage::db::StateDb;
    use iceage_storage::iceberg::{attach_code, write_arrow_snapshot, IcebergRestClient};
    use iceage_storage::routes::StorageRouter;
    use object_store::memory::InMemory;

    use super::*;
    use crate::alerts::AlertEngine;
    use crate::hooks::HookEngine;
    use crate::workflows::WorkflowEngine;

    fn batch(ids: &[i64], with_val: bool) -> RecordBatch {
        let mut fields = vec![Field::new("id", DataType::Int64, false)];
        let mut cols: Vec<Arc<dyn arrow::array::Array>> =
            vec![Arc::new(Int64Array::from(ids.to_vec()))];
        if with_val {
            fields.push(Field::new("val", DataType::Int64, false));
            cols.push(Arc::new(Int64Array::from(
                ids.iter().map(|i| i * 10).collect::<Vec<_>>(),
            )));
        }
        RecordBatch::try_new(Arc::new(ArrowSchema::new(fields)), cols).unwrap()
    }

    fn batch_scaled(ids: &[i64], factor: i64) -> RecordBatch {
        let schema = Arc::new(ArrowSchema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("val", DataType::Int64, false),
        ]));
        RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(ids.to_vec())),
                Arc::new(Int64Array::from(
                    ids.iter().map(|i| i * factor).collect::<Vec<_>>(),
                )),
            ],
        )
        .unwrap()
    }

    /// Copies `id` and `val` of every input row (so it fails when `val` is gone).
    fn passthrough_bundle(target: &str) -> Bundle {
        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            serde_json::to_vec(&serde_json::json!({
                "name": "orders_out",
                "version": "1.0.0",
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

    fn sql_bundle(sql: &str) -> Bundle {
        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            serde_json::to_vec(&serde_json::json!({
                "name": "daily",
                "version": "1.0.0",
                "kind": "sql",
                "target": "mart.daily",
                "entrypoint": "q.sql",
                "inputs": {"payments": "raw.payments", "customers": "raw.customers"},
            }))
            .unwrap(),
        );
        files.insert("q.sql".into(), sql.as_bytes().to_vec());
        Bundle::new(files).unwrap()
    }

    #[test]
    fn columns_used_by_bundle_reads_sql_entrypoints_only() {
        let sql = "SELECT p.id, SUM(p.amount) AS total, c.region \
                   FROM {{payments}} p JOIN {{customers}} c ON p.customer_id = c.id \
                   GROUP BY p.id, c.region";
        let b = sql_bundle(sql);
        let used = columns_used_by_bundle(&b, &b.manifest().unwrap()).unwrap();
        assert_eq!(used["payments"], ["amount", "customer_id", "id"]);
        assert_eq!(used["customers"], ["id", "region"]);

        let py = passthrough_bundle("mart.orders_out");
        assert!(columns_used_by_bundle(&py, &py.manifest().unwrap())
            .unwrap()
            .is_empty());
    }

    /// The canary builds the downstream code on the pinned upstream snapshots, reports the diff
    /// against `main`, reports a failing build without an HTTP-style error, and leaves no branch.
    #[tokio::test]
    async fn canary_reports_diffs_and_failures_and_drops_its_branch() {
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
            &[batch(&[1, 2, 3], true)],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let b1 = passthrough_bundle(t);
        let p1 = sign_bundle(&b1, &sk).unwrap();
        let main1 = write_arrow_snapshot(
            &rest,
            &router,
            t,
            Some("main"),
            &[batch(&[1, 2, 3], true)],
            p1.clone(),
        )
        .await
        .unwrap();
        let mut blob = p1;
        blob.insert("inputs".into(), serde_json::json!({"src": in1}).to_string());
        attach_code(&rest, &router, t, main1, b1.pack().unwrap(), blob)
            .await
            .unwrap();
        // Two "upstream PR" heads that are not on main: one adds a row, one drops `val`.
        let up_rows = write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("up_rows"),
            &[batch(&[1, 2, 3, 4], true)],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let up_drop = write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("up_drop"),
            &[batch(&[1, 2, 3], false)],
            BTreeMap::new(),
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
        let only_main = |rest: &IcebergRestClient| {
            let rest = rest.clone();
            async move {
                let refs = rest.load_table_fqn(t).await.unwrap().metadata.refs;
                refs.keys().cloned().collect::<Vec<_>>()
            }
        };

        // No pins: current main inputs, so nothing changes.
        let same = run_canary(&ctx, t, &BTreeMap::new(), &BTreeMap::new())
            .await
            .unwrap();
        assert!(same.ok(), "{same:?}");
        assert_eq!(same.pins_used["src"], in1);
        assert_eq!(same.row_diff.as_ref().unwrap().diff.symmetric_diff_count, 0);

        // An upstream PR that adds a row: one row differs.
        let added = run_canary(
            &ctx,
            t,
            &BTreeMap::from([("src".to_string(), up_rows)]),
            &BTreeMap::new(),
        )
        .await
        .unwrap();
        assert!(added.ok(), "{added:?}");
        assert_eq!(added.pins_used["src"], up_rows);
        let rd = added.row_diff.as_ref().unwrap();
        assert_eq!((rd.base_rows, rd.head_rows), (3, 4));
        assert_eq!(rd.diff.symmetric_diff_count, 1);
        assert!(!added.schema_diff.as_ref().unwrap().has_any_changes);

        // An upstream PR that drops `val`: the downstream build fails, and it says why.
        let broken = run_canary(
            &ctx,
            t,
            &BTreeMap::from([("src".to_string(), up_drop)]),
            &BTreeMap::new(),
        )
        .await
        .unwrap();
        assert!(!broken.ok());
        assert!(broken.build_error.is_some(), "{broken:?}");
        assert!(broken.row_diff.is_none());

        // An alias the bundle does not have is refused.
        let err = run_canary(
            &ctx,
            t,
            &BTreeMap::from([("nope".to_string(), 1)]),
            &BTreeMap::new(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, IceAgeError::InvalidInput(_)), "{err:?}");

        // Values-only upstream change (val * 100, same schema) on a PR branch, and then the
        // input's main gains a row that the PR does not have.
        let up_cents = write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("up_cents"),
            &[batch_scaled(&[1, 2, 3], 1000)],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let in2 = write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("main"),
            &[batch(&[1, 2, 3, 4], true)],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let head = BTreeMap::from([("src".to_string(), up_cents)]);
        // Against the PR's base: only the changed values differ, nothing is added or reshaped.
        let ctl = run_canary(&ctx, t, &head, &BTreeMap::from([("src".to_string(), in1)]))
            .await
            .unwrap();
        assert!(ctl.ok(), "{ctl:?}");
        assert_eq!(ctl.baseline, "control");
        assert_eq!(ctl.control_pins_used["src"], in1);
        assert_eq!(ctl.pins_used["src"], up_cents);
        let rd = ctl.row_diff.as_ref().unwrap();
        assert_eq!((rd.base_rows, rd.head_rows), (3, 3));
        assert_eq!(rd.diff.symmetric_diff_count, 6, "3 rows out, 3 rows in");
        assert!(!ctl.schema_diff.as_ref().unwrap().has_any_changes);
        // Without base_pins the control is built on the input's new main (4 rows): the row
        // that main gained shows up as a difference. That is the noise base_pins removes.
        let noisy = run_canary(&ctx, t, &head, &BTreeMap::new()).await.unwrap();
        assert_eq!(noisy.control_pins_used["src"], in2);
        assert_eq!(noisy.row_diff.as_ref().unwrap().base_rows, 4);
        // A control build that fails is reported as such, with no head build and no diff.
        let bad_ctl = run_canary(
            &ctx,
            t,
            &head,
            &BTreeMap::from([("src".to_string(), up_drop)]),
        )
        .await
        .unwrap();
        assert!(!bad_ctl.ok());
        assert!(bad_ctl.control_error.is_some(), "{bad_ctl:?}");
        assert!(bad_ctl.build_error.is_none() && bad_ctl.row_diff.is_none());
        assert!(bad_ctl.gate_results.is_empty());

        // No canary branch is left behind, and main did not move.
        assert_eq!(only_main(&rest).await, ["main"]);
        let now = rest.load_table_fqn(t).await.unwrap().metadata;
        assert_eq!(now.current_snapshot().unwrap().snapshot_id, main1);
    }
}
