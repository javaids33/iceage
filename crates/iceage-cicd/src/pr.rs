use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use iceage_core::bundle::{Bundle, GitProvenance, Manifest};
use iceage_core::keyring::{verify_bundle, Keyring};
use iceage_core::plugin::PluginExecutor;
use iceage_core::security::validate_identifier;
use iceage_core::{IceAgeError, Result};
use iceage_exec::polyglot::PolyglotConfig;
use iceage_exec::runner::{
    execute_bundle_on_branch, read_pins_prop, BuildBranchOptions, BundleExecutionResult,
    ExecContext,
};
use iceage_exec::sail::{exact_live_rows, CatalogBridge, DiffPreview, SailClient};
use iceage_storage::db::{PullRequestRecord, StateDb};
use iceage_storage::iceberg::{
    find_code, read_blobs_for_snapshot, IcebergRestClient, TableMetadata, HOLD_PROPERTY,
    SUMMARY_RUN, SUMMARY_SHA,
};
use iceage_storage::lineage::{BlastRadiusReport, LineageGraph, LineageTableInput};
use iceage_storage::routes::StorageRouter;

use crate::alerts::{AlertCategory, AlertEngine, AlertSeverity, NewAlert};
use crate::guardrails::{
    compute_schema_diff, detect_weakened_checks, evaluate_guardrails, is_review_pending,
    resolve_guardrail, GuardrailEvalInput, GuardrailReport, SchemaDiff, TargetGuardrailInput,
};
use crate::hooks::{HookContext, HookEngine};
use crate::workflows::{WorkflowBundleContext, WorkflowEngine, WorkflowRunWithSteps};

/// PR states and the storage-free rules around them live in `iceage_core::pr_rules`, shared with
/// the browser playground.
pub use iceage_core::pr_rules::{
    agent_approver_names, approver_names, derive_status, is_open_status, parse_approvals,
    unified_diff, Approval, Assessment, ASSESSMENT_SHAPE, PR_AWAITING_REVIEW, PR_CHECKS_FAILING,
    PR_CLOSED, PR_MERGED, PR_OUT_OF_DATE, PR_READY, PR_REJECTED,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeDiffEntry {
    pub file: String,
    pub unified_diff: String,
}

/// How a PR's row diff was computed for one target.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComparisonInfo {
    /// `main_snapshot` (main was built on the same inputs, so the branch is diffed against main),
    /// `control_rebuild` (main's code was re-run on the candidate's inputs and the branch is
    /// diffed against that control), or `new_table`.
    pub mode: String,
    pub note: String,
    pub candidate_inputs: BTreeMap<String, i64>,
    #[serde(default)]
    pub main_inputs: Option<BTreeMap<String, i64>>,
    #[serde(default)]
    pub control_snapshot_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrDiffSummary {
    pub code_diffs: Vec<CodeDiffEntry>,
    pub schema_diffs: BTreeMap<String, SchemaDiff>,
    pub row_diffs: BTreeMap<String, DiffPreview>,
    pub git_provenance: Option<GitProvenance>,
    pub gate_failures: Vec<String>,
    pub guardrails: Option<GuardrailReport>,
    pub base_rows: BTreeMap<String, i64>,
    pub head_rows: BTreeMap<String, i64>,
    pub check_reproduces: bool,
    #[serde(default)]
    pub weakened_checks: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub comparison: BTreeMap<String, ComparisonInfo>,
    #[serde(default = "default_true")]
    pub workflows_passed: bool,
    /// When the PR branch was last built (on open or "Update branch"). Rows stored before this
    /// field existed have none; see `branch_age_reference`.
    #[serde(default)]
    pub branch_built_at: Option<DateTime<Utc>>,
}

/// The instant the branch-age guardrail measures from: when the branch was last built, or the
/// PR's creation time for rows stored without a build time. Used by every evaluation of the
/// guardrail so that open, approve, update and merge agree with `expires_at`.
fn branch_age_reference(pr: &PullRequestRecord) -> DateTime<Utc> {
    pr.diff_summary_json
        .get("branch_built_at")
        .and_then(|v| v.as_str())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .or_else(|| DateTime::parse_from_rfc3339(&pr.created_at).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(Utc::now)
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrDetails {
    pub pr: PullRequestRecord,
    pub diff_summary: PrDiffSummary,
    pub blast_radius: BTreeMap<String, BlastRadiusReport>,
    pub workflow_runs: Vec<WorkflowRunWithSteps>,
}

pub struct CicdContext<'a> {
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

impl CicdContext<'_> {
    fn exec_ctx(&self) -> ExecContext<'_> {
        ExecContext {
            catalog_id: self.catalog_id,
            rest: self.rest,
            router: self.router,
            sail: self.sail,
            keyring: self.keyring,
            plugins: self.plugins.clone(),
        }
    }

    pub(crate) fn bridge(&self) -> CatalogBridge<'_> {
        CatalogBridge {
            catalog_id: self.catalog_id,
            rest: self.rest,
            router: self.router,
            sail: self.sail,
        }
    }
}

pub struct OpenPrRequest {
    pub title: String,
    pub description: String,
    pub author: String,
    pub payload: Vec<u8>,
    pub signed_props: BTreeMap<String, String>,
    pub branch_name: Option<String>,
    pub git_repo_id: Option<String>,
    pub git_ref: Option<String>,
    pub git_commit_sha: Option<String>,
    pub is_ab_trial: bool,
    pub check_reproduces: bool,
    pub lineage_override: Option<LineageGraph>,
    /// Build on these input snapshots instead of the inputs' current `main` snapshots (every
    /// input of the bundle needs one). `None` pins current `main`.
    pub pins_override: Option<BTreeMap<String, i64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AbCandidateResult {
    pub version: String,
    pub branch: String,
    pub pr_id: String,
    pub pr_number: i64,
    pub status: String,
    pub gate_failures: Vec<String>,
    pub symmetric_diff_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevertOutcome {
    pub catalog_id: String,
    pub reverted_targets: BTreeMap<String, i64>,
    pub hold_applied: bool,
    pub run_id: Option<String>,
    /// Per table: why that snapshot was chosen.
    #[serde(default)]
    pub explanations: BTreeMap<String, String>,
}

/// What a revert of one table would do. Computing it changes nothing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevertPlan {
    pub fqn: String,
    /// `main` now.
    pub current_snapshot_id: Option<i64>,
    /// The snapshot `main` would be set to.
    pub snapshot_id: i64,
    /// Why that snapshot.
    pub explanation: String,
    /// Snapshots in `main`'s history the revert would drop.
    pub discarded_snapshots: Vec<i64>,
    /// Of those, the ones IceAge did not write (commits by other engines or tools). A revert
    /// that did not name its snapshot refuses to drop them unless forced.
    pub foreign_snapshots: Vec<i64>,
}

/// Start of the error of a multi-table revert that reverted some tables and then stopped.
pub const REVERT_PARTIAL_MARKER: &str = "revert stopped partway";

/// Note shown after a revert that set the hold.
pub const HOLD_NOTE: &str = "table-code.hold=true is set, so scheduled (cron and input-triggered) runs of this table are paused until it is cleared: POST /api/catalogs/<catalog>/tables/<table>/hold with {\"hold\": false}, or the Hold toggle on the table page";

/// Inputs for building and evaluating a PR candidate.
struct CandidateSpec<'a> {
    pr_id: &'a str,
    pr_number: i64,
    branch_name: &'a str,
    payload: &'a [u8],
    signed_props: &'a BTreeMap<String, String>,
    author: &'a str,
    approvals: Vec<String>,
    agent_approvers: Vec<String>,
    branch_created_at: DateTime<Utc>,
    check_reproduces: bool,
    lineage_override: Option<LineageGraph>,
    /// Rebuilding an existing PR: once the table locks are held, the stored PR must still be open.
    require_open_pr: bool,
    /// Input snapshots to build on; `None` pins each input's current `main`.
    pins_override: Option<BTreeMap<String, i64>>,
}

struct CandidateOutcome {
    targets: Vec<String>,
    manifest: Manifest,
    bundle_sha: String,
    base_snapshots: BTreeMap<String, Option<i64>>,
    head_snapshots: BTreeMap<String, i64>,
    diff_summary: PrDiffSummary,
    blast_radius: BTreeMap<String, BlastRadiusReport>,
    workflow_runs: Vec<WorkflowRunWithSteps>,
    status: &'static str,
}

/// main's state for one target before the candidate is built.
#[derive(Default)]
struct BaseState {
    snapshot: Option<i64>,
    rows: Option<i64>,
    bundle: Option<Bundle>,
    payload: Option<Vec<u8>>,
    signed_props: Option<BTreeMap<String, String>>,
    pins: Option<BTreeMap<String, i64>>,
}

const SIGNED_PROPS: [&str; 5] = ["sha256", "version", "kind", "signer", "signature"];

pub fn signed_only(props: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    SIGNED_PROPS
        .iter()
        .filter_map(|k| props.get(*k).map(|v| (k.to_string(), v.clone())))
        .collect()
}

async fn load_base_state(ctx: &CicdContext<'_>, target: &str) -> Result<BaseState> {
    let mut st = BaseState::default();
    let loaded = match ctx.rest.load_table_fqn(target).await {
        Ok(l) => l,
        Err(IceAgeError::NotFound(_)) => return Ok(st),
        Err(e) => return Err(e),
    };
    let Some(snap) = loaded.metadata.current_snapshot() else {
        return Ok(st);
    };
    st.snapshot = Some(snap.snapshot_id);
    // Exact, or the PR is refused: the row-delta guardrail never runs against a guessed base.
    st.rows = Some(exact_live_rows(ctx.router, ctx.sail, target, &loaded.metadata, snap).await?);
    if let Ok(Ok(code)) = find_code(ctx.router, &loaded.metadata, Some(snap.snapshot_id)).await {
        st.pins = read_pins_prop(&code.properties).ok();
        if let Ok(b) = Bundle::unpack(&code.payload) {
            st.bundle = Some(b);
        }
        st.signed_props = Some(signed_only(&code.properties));
        st.payload = Some(code.payload);
    }
    Ok(st)
}

/// The snapshot `branch` points at on each of `targets` that has it. A table that does not
/// exist yet has no branch; any other catalog error is returned, so callers fail closed.
async fn branch_heads(
    ctx: &CicdContext<'_>,
    targets: &[String],
    branch: &str,
) -> Result<BTreeMap<String, i64>> {
    let mut out = BTreeMap::new();
    for t in targets {
        match ctx.rest.load_table_fqn(t).await {
            Ok(l) => {
                if let Some(r) = l.metadata.refs.get(branch) {
                    out.insert(t.clone(), r.snapshot_id);
                }
            }
            Err(IceAgeError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

/// How many taken `pr_<n>` names `open_pr` skips before it gives up with a conflict.
const MAX_TAKEN_PR_NAMES: i64 = 50;

/// Refuse to build onto a generated branch name (`pr_<n>`, `try_<sha>`) that already exists on a
/// target: IceAge did not create it, so it must neither overwrite nor, after a failed build,
/// drop it.
async fn ensure_branch_is_free(
    ctx: &CicdContext<'_>,
    targets: &[String],
    branch: &str,
) -> Result<()> {
    let taken = branch_heads(ctx, targets, branch).await?;
    if taken.is_empty() {
        return Ok(());
    }
    let tables: Vec<&str> = taken.keys().map(String::as_str).collect();
    Err(IceAgeError::Conflict(format!(
        "branch {branch} already exists on {}. IceAge did not create it for this PR, so it will not build onto it or drop it. Drop or rename that branch first",
        tables.join(", ")
    )))
}

/// After a failed PR build, drop `branch` from the targets where this build wrote it. `written`
/// holds the snapshot the build wrote on each target (empty when the build itself failed: the
/// runner then cleans up what it created). Each drop asserts the branch still points at that
/// snapshot, so a branch someone else created or moved is kept.
async fn drop_failed_candidate_branch(
    ctx: &CicdContext<'_>,
    branch: &str,
    written: &BTreeMap<String, i64>,
) {
    if branch == "main" {
        return;
    }
    for (t, snap) in written {
        match ctx.rest.drop_branch_at(t, branch, *snap).await {
            Ok(_) => tracing::info!("PR build failed: dropped branch {branch} from {t}"),
            Err(e) => tracing::warn!(
                "PR build failed and branch {branch} could not be dropped from {t} (it no longer points at the snapshot this build wrote); drop it by hand if this build left it: {e}"
            ),
        }
    }
}

fn main_snapshot_info(
    candidate_inputs: &BTreeMap<String, i64>,
    main_inputs: Option<BTreeMap<String, i64>>,
    note: &str,
) -> ComparisonInfo {
    ComparisonInfo {
        mode: "main_snapshot".into(),
        note: note.to_string(),
        candidate_inputs: candidate_inputs.clone(),
        main_inputs,
        control_snapshot_id: None,
    }
}

fn target_inputs(
    targets: &[String],
    schema_diffs: &BTreeMap<String, SchemaDiff>,
    base_rows: &BTreeMap<String, i64>,
    head_rows: &BTreeMap<String, i64>,
    weakened: &BTreeMap<String, Vec<String>>,
) -> Vec<TargetGuardrailInput> {
    targets
        .iter()
        .map(|t| TargetGuardrailInput {
            target: t.clone(),
            schema_diff: schema_diffs
                .get(t)
                .cloned()
                .unwrap_or_else(SchemaDiff::none),
            base_rows: base_rows.get(t).copied(),
            head_rows: head_rows.get(t).copied(),
            weakened_checks: weakened.get(t).cloned().unwrap_or_default(),
        })
        .collect()
}

/// Build the candidate onto `spec.branch_name` (on top of current `main`), rebuild main's code on
/// the same pinned inputs when main was built from different input snapshots, run CI workflows,
/// and compute diffs, weakened checks and guardrails.
///
/// `written` receives the snapshot the build wrote on each target as soon as the build succeeds,
/// so a caller can remove exactly those if a later step fails.
async fn build_and_evaluate(
    ctx: &CicdContext<'_>,
    spec: CandidateSpec<'_>,
    written: &mut BTreeMap<String, i64>,
) -> Result<CandidateOutcome> {
    let verified = verify_bundle(spec.payload, spec.signed_props, ctx.keyring, None, false)?;
    let bundle = &verified.bundle;
    let manifest = bundle.manifest()?;
    manifest.validate()?;
    let bundle_sha = bundle.sha256()?;
    let targets = manifest.targets();
    for t in &targets {
        validate_identifier(t, true)?;
    }
    // One build or merge per table at a time in this server (the scheduler skips a busy table).
    let _table_guard = crate::table_lock::lock_tables(ctx.rest.base_url(), &targets).await;

    // A merge or close may have finished while this build waited for the lock.
    if spec.require_open_pr {
        let stored = load_pr(&ctx.db, spec.pr_id)?;
        if !is_open_status(&stored.status) {
            return Err(IceAgeError::Conflict(format!(
                "PR #{} is {}; it changed while waiting to be rebuilt",
                stored.number,
                stored.status.to_ascii_lowercase()
            )));
        }
    }

    // 1. main's state per target
    let mut bases: BTreeMap<String, BaseState> = BTreeMap::new();
    for t in &targets {
        bases.insert(t.clone(), load_base_state(ctx, t).await?);
    }
    let base_snapshots: BTreeMap<String, Option<i64>> =
        bases.iter().map(|(t, b)| (t.clone(), b.snapshot)).collect();
    let mut base_rows: BTreeMap<String, i64> = bases
        .iter()
        .filter_map(|(t, b)| b.rows.map(|r| (t.clone(), r)))
        .collect();

    // 2. pre-build hooks
    let hook_ctx = HookContext {
        context_id: spec.pr_id,
        catalog_id: ctx.catalog_id,
        targets: &targets,
        branch: Some(spec.branch_name),
        sail: ctx.sail,
        plugins: ctx.plugins.clone(),
    };
    ctx.hooks.run_hooks("pre-build", &hook_ctx).await?;

    // 3. Build the candidate (gate failures are recorded, not fatal)
    let build_res = execute_bundle_on_branch(
        &ctx.exec_ctx(),
        spec.payload,
        spec.signed_props,
        None,
        &BuildBranchOptions {
            branch: spec.branch_name.to_string(),
            run_id: None,
            require_active_signer: false,
            polyglot: ctx.polyglot.clone(),
            fuel: None,
            fail_on_gate: false,
            pins_override: spec.pins_override.clone(),
        },
    )
    .await?;

    let mut head_snapshots: BTreeMap<String, i64> = BTreeMap::new();
    let mut head_rows: BTreeMap<String, i64> = BTreeMap::new();
    let mut gate_failures = Vec::new();
    for o in &build_res.outputs {
        written.insert(o.target.clone(), o.snapshot_id);
        head_snapshots.insert(o.target.clone(), o.snapshot_id);
        head_rows.insert(o.target.clone(), o.rows as i64);
        for f in &o.gate_failures {
            gate_failures.push(format!("{}: {f}", o.target));
        }
    }
    let candidate_inputs: BTreeMap<String, i64> = manifest
        .inputs
        .keys()
        .filter_map(|a| build_res.pins.get(a).map(|id| (a.clone(), *id)))
        .collect();

    // 4. Fair comparison: if main was built from other input snapshots, re-run main's code on
    //    the candidate's inputs into a temporary control branch and diff against that.
    let mut comparison: BTreeMap<String, ComparisonInfo> = BTreeMap::new();
    let mut diff_against: BTreeMap<String, i64> = BTreeMap::new();
    let mut control_branches: Vec<(String, String)> = Vec::new();
    let mut controls_by_sha: BTreeMap<String, std::result::Result<BundleExecutionResult, String>> =
        BTreeMap::new();
    for t in &targets {
        let base = &bases[t];
        if base.snapshot.is_none() {
            comparison.insert(
                t.clone(),
                ComparisonInfo {
                    mode: "new_table".into(),
                    note: "New table: every row is new.".into(),
                    candidate_inputs: candidate_inputs.clone(),
                    main_inputs: None,
                    control_snapshot_id: None,
                },
            );
            continue;
        }
        let (Some(base_bundle), Some(payload), Some(props)) =
            (&base.bundle, &base.payload, &base.signed_props)
        else {
            comparison.insert(
                t.clone(),
                main_snapshot_info(
                    &candidate_inputs,
                    None,
                    "main has no code attached, so the branch is compared with main's rows as they are.",
                ),
            );
            continue;
        };
        let Ok(base_manifest) = base_bundle.manifest() else {
            continue;
        };
        let main_pins: BTreeMap<String, i64> = base_manifest
            .inputs
            .keys()
            .filter_map(|a| {
                base.pins
                    .as_ref()
                    .and_then(|p| p.get(a))
                    .map(|id| (a.clone(), *id))
            })
            .collect();
        // Control pins: the candidate's snapshot for each input main's code reads.
        let mut control_pins = BTreeMap::new();
        let mut pinnable = true;
        for (alias, fqn) in &base_manifest.inputs {
            let same = manifest.inputs.get(alias) == Some(fqn);
            match (same, build_res.pins.get(alias)) {
                (true, Some(id)) => {
                    control_pins.insert(alias.clone(), *id);
                }
                _ => pinnable = false,
            }
        }
        if !pinnable || control_pins == main_pins {
            let note = if pinnable {
                "main was built from the same input snapshots, so the row diff shows only the effect of the code change."
            } else {
                "This change reads different inputs than main, so the row diff also includes input differences."
            };
            comparison.insert(
                t.clone(),
                main_snapshot_info(&candidate_inputs, Some(main_pins), note),
            );
            continue;
        }
        let base_sha = base_bundle.sha256().unwrap_or_default();
        if !controls_by_sha.contains_key(&base_sha) {
            let ctl_branch = format!(
                "ctl_{}_{}",
                spec.pr_number,
                &Uuid::new_v4().simple().to_string()[..6]
            );
            let res = execute_bundle_on_branch(
                &ctx.exec_ctx(),
                payload,
                props,
                None,
                &BuildBranchOptions {
                    branch: ctl_branch,
                    run_id: None,
                    require_active_signer: false,
                    polyglot: ctx.polyglot.clone(),
                    fuel: None,
                    fail_on_gate: false,
                    pins_override: Some(control_pins.clone()),
                },
            )
            .await;
            if let Ok(ref r) = res {
                for o in &r.outputs {
                    control_branches.push((o.target.clone(), r.branch.clone()));
                }
            }
            controls_by_sha.insert(base_sha.clone(), res.map_err(|e| e.to_string()));
        }
        match &controls_by_sha[&base_sha] {
            Ok(r) => match r.outputs.iter().find(|o| &o.target == t) {
                Some(o) => {
                    diff_against.insert(t.clone(), o.snapshot_id);
                    base_rows.insert(t.clone(), o.rows as i64);
                    comparison.insert(
                        t.clone(),
                        ComparisonInfo {
                            mode: "control_rebuild".into(),
                            note: if main_pins.is_empty() {
                                "main does not record which input snapshots it was built from, so IceAge re-ran main's code on the same input snapshots as this change. The row diff shows only the effect of the code change.".into()
                            } else {
                                "Inputs changed since main was built, so IceAge re-ran main's code on the same input snapshots as this change. The row diff shows only the effect of the code change.".into()
                            },
                            candidate_inputs: candidate_inputs.clone(),
                            main_inputs: Some(main_pins),
                            control_snapshot_id: Some(o.snapshot_id),
                        },
                    );
                }
                None => {
                    comparison.insert(
                        t.clone(),
                        main_snapshot_info(
                            &candidate_inputs,
                            Some(main_pins),
                            "main's code does not write this table, so the branch is compared with main as it is.",
                        ),
                    );
                }
            },
            Err(e) => {
                comparison.insert(
                    t.clone(),
                    main_snapshot_info(
                        &candidate_inputs,
                        Some(main_pins),
                        &format!("Could not re-run main's code on the new inputs ({e}); the row diff against main includes input changes."),
                    ),
                );
            }
        }
    }

    // 5. Weakened checks vs main's code
    let mut weakened_checks: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for t in &targets {
        if let Some(bm) = bases[t].bundle.as_ref().and_then(|b| b.manifest().ok()) {
            for (tgt, items) in detect_weakened_checks(&bm, &manifest) {
                let entry = weakened_checks.entry(tgt).or_default();
                for i in items {
                    if !entry.contains(&i) {
                        entry.push(i);
                    }
                }
            }
        }
    }

    // 6. Lineage for blast radius
    let lineage = match spec.lineage_override {
        Some(g) => g,
        None => build_catalog_lineage(ctx.rest, ctx.router, ctx.catalog_id)
            .await
            .unwrap_or_default(),
    };

    // 7. pull_request workflows
    let mut wf_ctx = WorkflowBundleContext {
        catalog_id: ctx.catalog_id,
        branch: spec.branch_name.to_string(),
        pr_id: Some(spec.pr_id.to_string()),
        payload: spec.payload,
        signed_props: spec.signed_props,
        rest: ctx.rest,
        router: ctx.router,
        sail: ctx.sail,
        keyring: ctx.keyring,
        plugins: ctx.plugins.clone(),
        lineage: Some(&lineage),
        approvals: spec.approvals.clone(),
        branch_created_at: spec.branch_created_at,
        precomputed_build: Some(build_res.clone()),
        base_snapshots: base_snapshots.clone(),
        base_rows: base_rows.clone(),
        polyglot: ctx.polyglot.clone(),
        author: Some(spec.author.to_string()),
        diff_against: diff_against.clone(),
        weakened_checks: weakened_checks.clone(),
    };
    let wf_result = ctx
        .workflows
        .trigger_matching("pull_request", Some(spec.branch_name), &mut wf_ctx)
        .await;

    // 8. Fill in anything the workflows did not compute
    let bridge = ctx.bridge();
    let fill: Result<_> = async {
        let (wf_runs, mut artifacts) = wf_result?;
        for target in &targets {
            let loaded = ctx.rest.load_table_fqn(target).await?;
            let head_snap = head_snapshots.get(target).copied();
            if !artifacts.schema_diffs.contains_key(target) {
                let base_schema = bases[target]
                    .snapshot
                    .and_then(|sid| loaded.metadata.snapshot_schema(sid));
                let head_schema = head_snap.and_then(|sid| loaded.metadata.snapshot_schema(sid));
                artifacts.schema_diffs.insert(
                    target.clone(),
                    compute_schema_diff(base_schema, head_schema),
                );
            }
            if !artifacts.row_diffs.contains_key(target) {
                let rdiff = match (head_snap, diff_against.get(target), bases[target].snapshot) {
                    (Some(h), Some(c), _) => bridge.diff_snapshots(target, h, Some(*c), 20).await?,
                    (Some(h), None, Some(b)) => {
                        bridge.diff_snapshots(target, h, Some(b), 20).await?
                    }
                    _ => DiffPreview::default(),
                };
                artifacts.row_diffs.insert(target.clone(), rdiff);
            }
            if !artifacts.blast_radius.contains_key(target) {
                artifacts
                    .blast_radius
                    .insert(target.clone(), lineage.blast_radius(target));
            }
        }
        Ok((wf_runs, artifacts))
    }
    .await;

    // Control branches are only needed for the diff.
    for (t, b) in &control_branches {
        let _ = bridge.drop_branch(t, b).await;
    }
    let (wf_runs, artifacts) = fill?;

    let guardrail_report = match artifacts.guardrail_report {
        Some(rep) => rep,
        None => evaluate_guardrails(
            &ctx.db,
            &GuardrailEvalInput {
                catalog_id: ctx.catalog_id.to_string(),
                targets: target_inputs(
                    &targets,
                    &artifacts.schema_diffs,
                    &base_rows,
                    &head_rows,
                    &weakened_checks,
                ),
                bundle_signed: true,
                signer_status: Some(verified.key_status),
                signature_error: None,
                gates_passed: gate_failures.is_empty(),
                gate_failures: gate_failures.clone(),
                git_provenance: manifest.git.clone(),
                branch_created_at: spec.branch_created_at,
                now: Utc::now(),
                approvals: spec.approvals.clone(),
                agent_approvers: spec.agent_approvers.clone(),
                schema_change_approved: !spec.approvals.is_empty(),
                author: Some(spec.author.to_string()),
                requested_by: crate::input_pins::requested_by(
                    &ctx.db,
                    spec.pr_id,
                    spec.branch_name,
                )?,
            },
        )?,
    };

    let base_bundles: BTreeMap<String, Bundle> = bases
        .iter()
        .filter_map(|(t, b)| b.bundle.clone().map(|bb| (t.clone(), bb)))
        .collect();
    let code_diffs = compute_code_diffs(&manifest, bundle, &base_bundles);
    let workflows_passed = wf_runs.iter().all(|r| r.run.status == "PASSED");
    let status = derive_status(Some(&guardrail_report), &gate_failures, workflows_passed);

    let diff_summary = PrDiffSummary {
        code_diffs,
        schema_diffs: artifacts.schema_diffs,
        row_diffs: artifacts.row_diffs,
        git_provenance: manifest.git.clone(),
        gate_failures,
        guardrails: Some(guardrail_report),
        base_rows,
        head_rows,
        check_reproduces: spec.check_reproduces,
        weakened_checks,
        comparison,
        workflows_passed,
        branch_built_at: Some(spec.branch_created_at),
    };

    Ok(CandidateOutcome {
        targets,
        manifest,
        bundle_sha,
        base_snapshots,
        head_snapshots,
        diff_summary,
        blast_radius: artifacts.blast_radius,
        workflow_runs: wf_runs,
        status,
    })
}

pub async fn open_pr(ctx: &CicdContext<'_>, req: OpenPrRequest) -> Result<PrDetails> {
    // Verify before allocating a PR number.
    let verified = verify_bundle(&req.payload, &req.signed_props, ctx.keyring, None, false)?;
    let bundle_sha = verified.bundle.sha256()?;

    let targets = verified.bundle.manifest()?.targets();
    // Reserved, so a concurrent open never gets the same number (and `pr_<n>` branch).
    let mut pr_number = ctx.db.reserve_pr_number(1)?;
    let pr_id = StateDb::new_id();
    // A generated name belongs to this PR only. `pr_<n>` skips numbers whose branch already
    // exists on a target (made by someone else, or by another IceAge install on this catalog);
    // `try_<sha>` is refused when taken. A taken branch is never built onto or dropped.
    let generated = req.branch_name.is_none() || req.is_ab_trial;
    let branch_name = if req.is_ab_trial {
        let name = format!("try_{}", &bundle_sha[..12]);
        ensure_branch_is_free(ctx, &targets, &name).await?;
        name
    } else if let Some(ref b) = req.branch_name {
        validate_identifier(b, false)?;
        // A PR is built on its own branch and merged by review: never built on main itself.
        if b.eq_ignore_ascii_case("main") {
            return Err(IceAgeError::InvalidInput(
                "a PR cannot be built on main; name another branch".into(),
            ));
        }
        b.clone()
    } else {
        let first = pr_number;
        loop {
            let name = format!("pr_{pr_number}");
            match ensure_branch_is_free(ctx, &targets, &name).await {
                Ok(()) => break name,
                Err(IceAgeError::Conflict(e)) if pr_number - first < MAX_TAKEN_PR_NAMES => {
                    tracing::info!("{e}; trying the next PR number");
                    pr_number = ctx.db.reserve_pr_number(pr_number + 1)?;
                }
                Err(e) => return Err(e),
            }
        }
    };

    let now = Utc::now();
    let mut written = BTreeMap::new();
    let built = build_and_evaluate(
        ctx,
        CandidateSpec {
            pr_id: &pr_id,
            pr_number,
            branch_name: &branch_name,
            payload: &req.payload,
            signed_props: &req.signed_props,
            author: &req.author,
            approvals: vec![],
            agent_approvers: vec![],
            branch_created_at: now,
            check_reproduces: req.check_reproduces,
            lineage_override: req.lineage_override,
            require_open_pr: false,
            pins_override: req.pins_override,
        },
        &mut written,
    )
    .await;
    let out = match built {
        Ok(out) => out,
        Err(e) => {
            // Remove the snapshots this build wrote on its generated branch. A caller-named
            // branch is left alone.
            if generated {
                drop_failed_candidate_branch(ctx, &branch_name, &written).await;
            }
            return Err(e);
        }
    };

    let policy = resolve_guardrail(&ctx.db, ctx.catalog_id, &out.targets)?;
    let expires_at = (now + Duration::hours(policy.max_branch_age_hours.max(1))).to_rfc3339();
    let git = out.manifest.git.clone();
    let pr = PullRequestRecord {
        id: pr_id,
        number: pr_number,
        title: req.title,
        description: req.description,
        catalog_id: ctx.catalog_id.to_string(),
        author: req.author,
        status: out.status.to_string(),
        branch_name,
        targets_json: serde_json::to_value(&out.targets)?,
        base_snapshots_json: serde_json::to_value(&out.base_snapshots)?,
        head_snapshots_json: serde_json::to_value(&out.head_snapshots)?,
        bundle_sha256: out.bundle_sha,
        git_repo_id: req
            .git_repo_id
            .or_else(|| git.as_ref().map(|g| g.repo_id.clone())),
        git_ref: req
            .git_ref
            .or_else(|| git.as_ref().and_then(|g| g.branch.clone())),
        git_commit_sha: req
            .git_commit_sha
            .or_else(|| git.as_ref().map(|g| g.commit_sha.clone())),
        diff_summary_json: serde_json::to_value(&out.diff_summary)?,
        blast_radius_json: serde_json::to_value(&out.blast_radius)?,
        approvals_json: serde_json::json!([]),
        expires_at: Some(expires_at),
        created_at: now.to_rfc3339(),
        updated_at: now.to_rfc3339(),
        merged_at: None,
    };
    ctx.db.upsert_pull_request(&pr)?;

    Ok(PrDetails {
        pr,
        diff_summary: out.diff_summary,
        blast_radius: out.blast_radius,
        workflow_runs: out.workflow_runs,
    })
}

/// Build several candidate releases on ephemeral `try_<sha12>` branches and compare each with
/// live `main` (experimental).
pub async fn open_ab_trial(
    ctx: &CicdContext<'_>,
    title_prefix: &str,
    author: &str,
    releases: Vec<(Vec<u8>, BTreeMap<String, String>)>,
) -> Result<Vec<AbCandidateResult>> {
    let mut results = Vec::with_capacity(releases.len());
    for (idx, (payload, signed_props)) in releases.into_iter().enumerate() {
        let bundle = Bundle::unpack(&payload)?;
        let manifest = bundle.manifest()?;
        let details = open_pr(
            ctx,
            OpenPrRequest {
                title: format!(
                    "{title_prefix} (candidate {}: v{})",
                    idx + 1,
                    manifest.version
                ),
                description: format!("Candidate v{}", manifest.version),
                author: author.to_string(),
                payload,
                signed_props,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: true,
                check_reproduces: false,
                lineage_override: None,
                pins_override: None,
            },
        )
        .await?;

        let sym_diff: i64 = details
            .diff_summary
            .row_diffs
            .values()
            .map(|d| d.symmetric_diff_count)
            .sum();

        results.push(AbCandidateResult {
            version: manifest.version,
            branch: details.pr.branch_name,
            pr_id: details.pr.id,
            pr_number: details.pr.number,
            status: details.pr.status,
            gate_failures: details.diff_summary.gate_failures,
            symmetric_diff_count: sym_diff,
        });
    }
    Ok(results)
}

fn load_pr(db: &StateDb, id_or_num: &str) -> Result<PullRequestRecord> {
    db.get_pull_request(id_or_num)?
        .ok_or_else(|| IceAgeError::NotFound(format!("pull request {id_or_num} not found")))
}

pub fn approve_pr(db: &StateDb, id_or_num: &str, approver: &str) -> Result<PullRequestRecord> {
    approve_pr_as(db, id_or_num, approver, false, None)
}

/// Record an approval. `agent` says the approver's token was an agent token; such an approval
/// counts toward `require_approvals` but not `require_human_approvals`. The assessment is stored
/// with the approval.
pub fn approve_pr_as(
    db: &StateDb,
    id_or_num: &str,
    approver: &str,
    agent: bool,
    assessment: Option<Assessment>,
) -> Result<PullRequestRecord> {
    let approver_clean = approver.trim();
    if approver_clean.is_empty() {
        return Err(IceAgeError::InvalidInput("approver cannot be empty".into()));
    }
    let mut pr = load_pr(db, id_or_num)?;
    let (read_status, read_updated_at) = (pr.status.clone(), pr.updated_at.clone());
    if !is_open_status(&pr.status) {
        return Err(IceAgeError::Conflict(format!(
            "cannot approve PR #{} because it is {}",
            pr.number,
            pr.status.to_ascii_lowercase()
        )));
    }

    let targets: Vec<String> = serde_json::from_value(pr.targets_json.clone()).unwrap_or_default();
    let policy = resolve_guardrail(db, &pr.catalog_id, &targets)?;
    iceage_core::pr_rules::check_self_approval(&policy, pr.number, &pr.author, approver_clean)?;

    let mut approvals = parse_approvals(&pr.approvals_json);
    if !approvals.iter().any(|a| a.approver == approver_clean) {
        approvals.push(Approval {
            approver: approver_clean.to_string(),
            approved_at: Some(Utc::now().to_rfc3339()),
            agent,
            assessment,
        });
    }
    pr.approvals_json = serde_json::to_value(&approvals)?;
    pr.updated_at = Utc::now().to_rfc3339();
    let names: Vec<String> = approvals.iter().map(|a| a.approver.clone()).collect();

    // Re-evaluate guardrails with updated approvals
    if let Ok(mut diff_summary) =
        serde_json::from_value::<PrDiffSummary>(pr.diff_summary_json.clone())
    {
        let created_at = branch_age_reference(&pr);
        let prev_violations = diff_summary
            .guardrails
            .as_ref()
            .map(|g| g.violations.clone())
            .unwrap_or_default();
        let (bundle_signed, signer_status, signature_error) =
            iceage_core::guardrails::infer_signer_state_from_report(
                diff_summary.guardrails.as_ref(),
            );
        let prev_had_gate_violation = prev_violations
            .iter()
            .any(|v| v.rule == "require_gates_pass");
        let gates_passed = diff_summary.gate_failures.is_empty() && !prev_had_gate_violation;

        let mut report = evaluate_guardrails(
            db,
            &GuardrailEvalInput {
                catalog_id: pr.catalog_id.clone(),
                targets: target_inputs(
                    &targets,
                    &diff_summary.schema_diffs,
                    &diff_summary.base_rows,
                    &diff_summary.head_rows,
                    &diff_summary.weakened_checks,
                ),
                bundle_signed,
                signer_status,
                signature_error,
                gates_passed,
                gate_failures: diff_summary.gate_failures.clone(),
                git_provenance: diff_summary.git_provenance.clone(),
                branch_created_at: created_at,
                now: Utc::now(),
                schema_change_approved: !names.is_empty(),
                approvals: names,
                agent_approvers: approvals
                    .iter()
                    .filter(|a| a.agent)
                    .map(|a| a.approver.clone())
                    .collect(),
                author: Some(pr.author.clone()),
                requested_by: crate::input_pins::requested_by(db, &pr.id, &pr.branch_name)?,
            },
        )?;

        // Keep violations an approval cannot clear (signer, gates, git-clean, branch age).
        for prev_v in &prev_violations {
            if !is_review_pending(prev_v)
                && !report
                    .violations
                    .iter()
                    .any(|v| v.rule == prev_v.rule && v.target == prev_v.target)
            {
                report.violations.push(prev_v.clone());
            }
        }
        report.passed = report.violations.is_empty();
        if pr.status != PR_OUT_OF_DATE {
            pr.status = derive_status(
                Some(&report),
                &diff_summary.gate_failures,
                diff_summary.workflows_passed,
            )
            .to_string();
        }
        diff_summary.guardrails = Some(report);
        pr.diff_summary_json = serde_json::to_value(&diff_summary)?;
    }

    if !db.update_pull_request_if(&pr, &read_status, &read_updated_at)? {
        return Err(IceAgeError::Conflict(format!(
            "PR #{} changed while the approval was being recorded; try again",
            pr.number
        )));
    }
    Ok(pr)
}

/// Targets whose `main` moved since the PR branch was built: `(target, built_on, main_now)`.
pub async fn stale_targets(
    rest: &IcebergRestClient,
    pr: &PullRequestRecord,
) -> Result<Vec<(String, Option<i64>, Option<i64>)>> {
    let targets: Vec<String> = serde_json::from_value(pr.targets_json.clone()).unwrap_or_default();
    let base_snapshots: BTreeMap<String, Option<i64>> =
        serde_json::from_value(pr.base_snapshots_json.clone()).unwrap_or_default();
    let mut out = Vec::new();
    for t in targets {
        let current = match rest.load_table_fqn(&t).await {
            Ok(l) => l.metadata.current_snapshot().map(|s| s.snapshot_id),
            Err(IceAgeError::NotFound(_)) => None,
            Err(e) => return Err(e),
        };
        let expected = base_snapshots.get(&t).copied().flatten();
        if current != expected {
            out.push((t, expected, current));
        }
    }
    Ok(out)
}

fn describe_snapshot(id: Option<i64>) -> String {
    id.map(|v| v.to_string())
        .unwrap_or_else(|| "no snapshot".into())
}

/// Rebuild the PR branch on top of current `main` with the PR's code, then re-run its checks.
/// Approvals are kept: the code under review has not changed.
pub async fn update_pr_branch(ctx: &CicdContext<'_>, id_or_num: &str) -> Result<PrDetails> {
    let mut pr = load_pr(&ctx.db, id_or_num)?;
    let (read_status, read_updated_at) = (pr.status.clone(), pr.updated_at.clone());
    if !is_open_status(&pr.status) {
        return Err(IceAgeError::Conflict(format!(
            "PR #{} is {}; only open PRs can be updated",
            pr.number,
            pr.status.to_ascii_lowercase()
        )));
    }
    let targets: Vec<String> = serde_json::from_value(pr.targets_json.clone())?;
    let head_snapshots: BTreeMap<String, i64> =
        serde_json::from_value(pr.head_snapshots_json.clone())?;
    let prev_summary: Option<PrDiffSummary> =
        serde_json::from_value(pr.diff_summary_json.clone()).ok();
    let primary = targets
        .first()
        .ok_or_else(|| IceAgeError::InvalidInput("PR has no targets".into()))?;
    let head_snap = head_snapshots
        .get(primary)
        .copied()
        .ok_or_else(|| IceAgeError::NotFound("PR has no built branch snapshot".into()))?;
    let loaded = ctx.rest.load_table_fqn(primary).await?;
    let code = find_code(ctx.router, &loaded.metadata, Some(head_snap))
        .await?
        .map_err(|r| IceAgeError::NotFound(r.message()))?;
    let signed = signed_only(&code.properties);

    // Rebuild from current main: drop the old branch first.
    let bridge = ctx.bridge();
    for t in &targets {
        match bridge.drop_branch(t, &pr.branch_name).await {
            Ok(()) | Err(IceAgeError::NotFound(_)) => {}
            Err(e) => tracing::warn!("drop_branch({t}, {}) before rebuild: {e}", pr.branch_name),
        }
    }
    // The rebuild starts from no branch; if a drop failed, stop here rather than build onto (and
    // later drop) a branch in an unknown state.
    ensure_branch_is_free(ctx, &targets, &pr.branch_name).await?;

    let now = Utc::now();
    let mut written = BTreeMap::new();
    let built = build_and_evaluate(
        ctx,
        CandidateSpec {
            pr_id: &pr.id,
            pr_number: pr.number,
            branch_name: &pr.branch_name,
            payload: &code.payload,
            signed_props: &signed,
            author: &pr.author,
            approvals: approver_names(&pr.approvals_json),
            agent_approvers: agent_approver_names(&pr.approvals_json),
            branch_created_at: now,
            check_reproduces: prev_summary.map(|s| s.check_reproduces).unwrap_or(false),
            lineage_override: None,
            require_open_pr: true,
            // The rebuild pins current `main`, so a PR built on an upstream PR's snapshot is
            // rebuilt on the merged upstream change.
            pins_override: None,
        },
        &mut written,
    )
    .await;
    let out = match built {
        Ok(out) => out,
        Err(e) => {
            // Remove the snapshots the failed rebuild wrote.
            drop_failed_candidate_branch(ctx, &pr.branch_name, &written).await;
            return Err(e);
        }
    };

    let policy = resolve_guardrail(&ctx.db, ctx.catalog_id, &out.targets)?;
    pr.status = out.status.to_string();
    pr.base_snapshots_json = serde_json::to_value(&out.base_snapshots)?;
    pr.head_snapshots_json = serde_json::to_value(&out.head_snapshots)?;
    pr.diff_summary_json = serde_json::to_value(&out.diff_summary)?;
    pr.blast_radius_json = serde_json::to_value(&out.blast_radius)?;
    pr.expires_at = Some((now + Duration::hours(policy.max_branch_age_hours.max(1))).to_rfc3339());
    pr.updated_at = now.to_rfc3339();
    if !ctx
        .db
        .update_pull_request_if(&pr, &read_status, &read_updated_at)?
    {
        // The PR changed while this rebuild ran (for example a merge or close finished).
        drop_failed_candidate_branch(ctx, &pr.branch_name, &written).await;
        return Err(IceAgeError::Conflict(format!(
            "PR #{} changed while its branch was being updated; reload it and try again",
            pr.number
        )));
    }

    Ok(PrDetails {
        pr,
        diff_summary: out.diff_summary,
        blast_radius: out.blast_radius,
        workflow_runs: out.workflow_runs,
    })
}

/// Re-run the PR's checks. The branch is always rebuilt on top of current `main`, so a PR whose
/// base went stale is brought up to date as part of the recheck.
pub async fn recheck_pr(ctx: &CicdContext<'_>, id_or_num: &str) -> Result<PrDetails> {
    let pr = load_pr(&ctx.db, id_or_num)?;
    if !is_open_status(&pr.status) {
        return Err(IceAgeError::Conflict(format!(
            "PR #{} is {}; only open PRs can be rechecked",
            pr.number,
            pr.status.to_ascii_lowercase()
        )));
    }
    update_pr_branch(ctx, id_or_num).await
}

/// Mark an open PR `OUT_OF_DATE` when `main` moved since its branch was built, or restore its
/// evaluated status when it is current again. Returns the (possibly updated) record.
pub async fn refresh_out_of_date(
    db: &StateDb,
    rest: &IcebergRestClient,
    mut pr: PullRequestRecord,
) -> Result<PullRequestRecord> {
    if !is_open_status(&pr.status) {
        return Ok(pr);
    }
    let stale = !stale_targets(rest, &pr).await?.is_empty();
    let new_status = if stale {
        PR_OUT_OF_DATE.to_string()
    } else if matches!(pr.status.as_str(), PR_OUT_OF_DATE | "BLOCKED" | "OPEN") {
        match serde_json::from_value::<PrDiffSummary>(pr.diff_summary_json.clone()) {
            Ok(s) => derive_status(s.guardrails.as_ref(), &s.gate_failures, s.workflows_passed)
                .to_string(),
            Err(_) => pr.status.clone(),
        }
    } else {
        pr.status.clone()
    };
    if new_status != pr.status {
        let (read_status, read_updated_at) = (pr.status.clone(), pr.updated_at.clone());
        pr.status = new_status;
        pr.updated_at = Utc::now().to_rfc3339();
        if !db.update_pull_request_if(&pr, &read_status, &read_updated_at)? {
            // Someone else changed the PR (a merge, close or rebuild): theirs wins.
            return load_pr(db, &pr.id);
        }
    }
    Ok(pr)
}

pub async fn close_pr(
    ctx: &CicdContext<'_>,
    id_or_num: &str,
    reject: bool,
) -> Result<PullRequestRecord> {
    let first = load_pr(&ctx.db, id_or_num)?;
    // The same table lock a merge holds: a close cannot land in the middle of a merge of this PR
    // (dropping its branch, or being overwritten by MERGED). Read the PR again under the lock.
    let lock_targets: Vec<String> =
        serde_json::from_value(first.targets_json.clone()).unwrap_or_default();
    let _table_guard = crate::table_lock::lock_tables(ctx.rest.base_url(), &lock_targets).await;
    let mut pr = load_pr(&ctx.db, &first.id)?;
    let (read_status, read_updated_at) = (pr.status.clone(), pr.updated_at.clone());
    if pr.status == PR_MERGED {
        return Err(IceAgeError::Conflict(format!(
            "PR #{} is already merged; revert the table instead",
            pr.number
        )));
    }
    if !is_open_status(&pr.status) {
        return Err(IceAgeError::Conflict(format!(
            "PR #{} is already {}",
            pr.number,
            pr.status.to_ascii_lowercase()
        )));
    }

    let targets: Vec<String> = serde_json::from_value(pr.targets_json.clone()).unwrap_or_default();
    let bridge = ctx.bridge();
    for target in &targets {
        match bridge.drop_branch(target, &pr.branch_name).await {
            Ok(()) | Err(IceAgeError::NotFound(_)) => {}
            Err(e) => {
                tracing::warn!("drop_branch({}, {}) warning: {e}", target, pr.branch_name);
            }
        }
    }

    pr.status = if reject { PR_REJECTED } else { PR_CLOSED }.to_string();
    pr.expires_at = None;
    pr.updated_at = Utc::now().to_rfc3339();
    if !ctx
        .db
        .update_pull_request_if(&pr, &read_status, &read_updated_at)?
    {
        return Err(IceAgeError::Conflict(format!(
            "PR #{} changed while it was being closed; reload it and try again",
            pr.number
        )));
    }
    // Its change will not land: downstream tables warned about it stop waiting for it now.
    match crate::input_pins::release_notices_of_closed_pr(&ctx.db, ctx.rest, ctx.alerts, &pr).await
    {
        Ok(ids) if !ids.is_empty() => {
            tracing::info!(pr = pr.number, released = ?ids, "notices about a closed PR released")
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(pr = pr.number, "could not release notices: {e}"),
    }
    Ok(pr)
}

/// Refuse a merge unless every `pull_request` workflow passed on the PR's current build.
/// The latest run of each workflow counts (a rebuild starts new runs). No workflows, no check.
fn check_pr_workflows(
    ctx: &CicdContext<'_>,
    pr: &PullRequestRecord,
    summary: &PrDiffSummary,
) -> Result<()> {
    let mut latest: BTreeMap<String, iceage_storage::db::WorkflowRunRecord> = BTreeMap::new();
    // Runs come newest first; keep the first one seen per workflow.
    for r in ctx.db.list_workflow_runs(Some(&pr.id))? {
        if r.trigger_type == "pull_request" {
            latest.entry(r.workflow_id.clone()).or_insert(r);
        }
    }
    let name_of = |r: &iceage_storage::db::WorkflowRunRecord| {
        r.summary_json
            .get("workflow_name")
            .and_then(|v| v.as_str())
            .unwrap_or(&r.workflow_id)
            .to_string()
    };
    let running: Vec<String> = latest
        .values()
        .filter(|r| r.status != "PASSED" && r.status != "FAILED")
        .map(name_of)
        .collect();
    if !running.is_empty() {
        return Err(IceAgeError::Conflict(format!(
            "PR #{} cannot be merged: workflows still running: {}. Wait for them to finish.",
            pr.number,
            running.join(", ")
        )));
    }
    let failed: Vec<String> = latest
        .values()
        .filter(|r| r.status == "FAILED")
        .map(name_of)
        .collect();
    if !failed.is_empty() || !summary.workflows_passed {
        let names = if failed.is_empty() {
            "see the PR's workflow runs".to_string()
        } else {
            failed.join(", ")
        };
        return Err(IceAgeError::Conflict(format!(
            "PR #{} cannot be merged: pull_request workflows failed: {names}. Fix the problem and update the branch.",
            pr.number
        )));
    }
    Ok(())
}

/// Key under which a merge records the notices it resolved, for the merge's audit event.
pub const RESOLVED_ON_MERGE_PREFIX: &str = "pr_resolved_notices:";

pub async fn merge_pr(ctx: &CicdContext<'_>, id_or_num: &str) -> Result<PullRequestRecord> {
    let pr = load_pr(&ctx.db, id_or_num)?;
    if !is_open_status(&pr.status) {
        return Err(IceAgeError::Conflict(format!(
            "PR #{} cannot be merged because it is {}",
            pr.number,
            pr.status.to_ascii_lowercase()
        )));
    }

    let targets: Vec<String> = serde_json::from_value(pr.targets_json.clone())?;
    let _table_guard = crate::table_lock::lock_tables(ctx.rest.base_url(), &targets).await;

    // Another merge (or a rebuild) of this PR may have finished while we waited for the lock:
    // read it again and decide on what is stored now.
    let mut pr = load_pr(&ctx.db, &pr.id)?;
    if !is_open_status(&pr.status) {
        return Err(IceAgeError::Conflict(format!(
            "PR #{} cannot be merged because it is {}",
            pr.number,
            pr.status.to_ascii_lowercase()
        )));
    }
    if serde_json::from_value::<Vec<String>>(pr.targets_json.clone())? != targets {
        return Err(IceAgeError::Conflict(format!(
            "PR #{} changed its targets while waiting to merge; try again",
            pr.number
        )));
    }
    // A PR built on an upstream PR's snapshot publishes only once that change is on main and the
    // PR was built on it. Checked here, under the lock, so no merge path skips it.
    crate::input_pins::check_pinned_inputs(&ctx.db, ctx.rest, &pr).await?;

    let base_snapshots: BTreeMap<String, Option<i64>> =
        serde_json::from_value(pr.base_snapshots_json.clone())?;
    let head_snapshots: BTreeMap<String, i64> =
        serde_json::from_value(pr.head_snapshots_json.clone())?;
    let approvals = approver_names(&pr.approvals_json);
    let agent_approvers = agent_approver_names(&pr.approvals_json);
    let diff_summary: PrDiffSummary = serde_json::from_value(pr.diff_summary_json.clone())?;

    // 0. `pull_request` workflows must have passed for the current build. This is the same
    //    result that makes a PR CHECKS_FAILING, so the status and the merge cannot disagree.
    check_pr_workflows(ctx, &pr, &diff_summary)?;

    // 1. main must not have moved since the branch was built.
    let stale = stale_targets(ctx.rest, &pr).await?;
    if let Some((target, expected, current)) = stale.first() {
        pr.status = PR_OUT_OF_DATE.to_string();
        pr.updated_at = Utc::now().to_rfc3339();
        let _ = ctx.db.upsert_pull_request(&pr);
        return Err(IceAgeError::Conflict(format!(
            "main on {target} has moved since PR #{} was built (built on snapshot {}, main is now {}). Update the branch, then merge.",
            pr.number,
            describe_snapshot(*expected),
            describe_snapshot(*current)
        )));
    }

    // 2. Load attached bundle from branch snapshot and verify signature + keyring state
    let primary = targets
        .first()
        .ok_or_else(|| IceAgeError::InvalidInput("PR has no targets".into()))?;
    let primary_head = head_snapshots
        .get(primary)
        .copied()
        .ok_or_else(|| IceAgeError::NotFound("PR has no built branch snapshot".into()))?;
    let primary_loaded = ctx.rest.load_table_fqn(primary).await?;
    let code = find_code(ctx.router, &primary_loaded.metadata, Some(primary_head))
        .await?
        .map_err(|r| IceAgeError::NotFound(r.message()))?;

    let (bundle_signed, signer_status, signature_error, manifest_opt) =
        match verify_bundle(&code.payload, &code.properties, ctx.keyring, None, false) {
            Ok(vb) => (true, Some(vb.key_status), None, vb.bundle.manifest().ok()),
            Err(e) => (false, None, Some(e.to_string()), None),
        };

    // 3. Evaluate every guardrail again at merge time (branch age and approvals included)
    let created_at = branch_age_reference(&pr);
    let report = evaluate_guardrails(
        &ctx.db,
        &GuardrailEvalInput {
            catalog_id: ctx.catalog_id.to_string(),
            targets: target_inputs(
                &targets,
                &diff_summary.schema_diffs,
                &diff_summary.base_rows,
                &diff_summary.head_rows,
                &diff_summary.weakened_checks,
            ),
            bundle_signed,
            signer_status,
            signature_error,
            gates_passed: diff_summary.gate_failures.is_empty(),
            gate_failures: diff_summary.gate_failures.clone(),
            git_provenance: diff_summary
                .git_provenance
                .clone()
                .or_else(|| manifest_opt.as_ref().and_then(|m| m.git.clone())),
            branch_created_at: created_at,
            now: Utc::now(),
            schema_change_approved: !approvals.is_empty(),
            approvals,
            agent_approvers,
            author: Some(pr.author.clone()),
            requested_by: crate::input_pins::requested_by(&ctx.db, &pr.id, &pr.branch_name)?,
        },
    )?;

    if !report.passed {
        let msgs: Vec<String> = report
            .violations
            .iter()
            .map(|v| v.message.clone())
            .collect();
        return Err(IceAgeError::GuardrailBlocked(msgs));
    }

    // 4. Run pre-merge hooks
    let hook_ctx = HookContext {
        context_id: &pr.id,
        catalog_id: ctx.catalog_id,
        targets: &targets,
        branch: Some(&pr.branch_name),
        sail: ctx.sail,
        plugins: ctx.plugins.clone(),
    };
    ctx.hooks.run_hooks("pre-merge", &hook_ctx).await?;

    // 5. Fast-forward `main` on all targets (keep ephemeral branch until post-merge succeeds)
    let bridge = ctx.bridge();
    for target in &targets {
        let expected_base = base_snapshots.get(target).copied().flatten();
        // Merge exactly the reviewed snapshot: a later write to the PR branch is refused.
        let head = head_snapshots.get(target).copied().ok_or_else(|| {
            IceAgeError::NotFound(format!(
                "PR #{} has no built snapshot for {target}",
                pr.number
            ))
        })?;
        bridge
            .fast_forward_reviewed(target, &pr.branch_name, expected_base, head)
            .await?;
    }

    // 6. Post-merge hooks + manifest `after` rules + `reproduces` check
    //    (rollback of ALL targets + hold + critical alert on critical failure)
    let mut non_null_bases = BTreeMap::new();
    for (t, snap_opt) in &base_snapshots {
        if let Some(sid) = snap_opt {
            non_null_bases.insert(t.clone(), *sid);
        }
    }
    let after_rules = manifest_opt.map(|m| m.after).unwrap_or_default();
    let post_ctx = HookContext {
        context_id: &pr.id,
        catalog_id: ctx.catalog_id,
        targets: &targets,
        branch: Some("main"),
        sail: ctx.sail,
        plugins: ctx.plugins.clone(),
    };

    if let Err(err) = ctx
        .hooks
        .run_post_merge_and_enforce(
            &post_ctx,
            ctx.rest,
            ctx.router,
            ctx.keyring,
            ctx.alerts,
            &non_null_bases,
            &head_snapshots,
            &after_rules,
            diff_summary.check_reproduces,
            &ctx.polyglot,
        )
        .await
    {
        pr.status = PR_CHECKS_FAILING.to_string();
        pr.updated_at = Utc::now().to_rfc3339();
        let _ = ctx.db.upsert_pull_request(&pr);
        return Err(err);
    }

    // 7. Drop ephemeral branch only after post-merge verification succeeds
    for target in &targets {
        let _ = bridge.drop_branch(target, &pr.branch_name).await;
    }

    let now_str = Utc::now().to_rfc3339();
    pr.status = PR_MERGED.to_string();
    pr.expires_at = None;
    pr.updated_at = now_str.clone();
    pr.merged_at = Some(now_str);
    ctx.db.upsert_pull_request(&pr)?;

    // The notices this PR answered are resolved by the merge. The merge is done; a failure here is
    // logged, and the notices stay open (their tables keep waiting, stale rather than wrong).
    match crate::input_pins::resolve_fixed_notices(&ctx.db, ctx.alerts, &pr.id) {
        Ok(ids) if !ids.is_empty() => {
            tracing::info!(pr = pr.number, notices = ?ids, "resolved the notices this PR answered");
            let _ = ctx.db.put_kv(
                &format!("{RESOLVED_ON_MERGE_PREFIX}{}", pr.id),
                &serde_json::json!(ids),
            );
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(
            pr = pr.number,
            "merged, but its notices were not resolved: {e}"
        ),
    }

    // A target whose scheduled build was failing is rebuilt on the next scheduler tick
    // (reason `forced_after_fix_merge`, no backoff), so the fix is proven and its alert resolved.
    // A table the scheduler's schema gate held is released: this reviewed PR published the schema.
    let released = crate::scheduler::release_schema_gate_holds(ctx, &targets, pr.number).await;
    if !released.is_empty() {
        tracing::info!(pr = pr.number, targets = ?released, "released schema-change holds");
    }
    let rerun = crate::scheduler::mark_rerun_after_fix_merge(ctx, &targets);
    if !rerun.is_empty() {
        tracing::info!(pr = pr.number, targets = ?rerun, "marked for rebuild after fix merge");
    }

    // Experimental: LTS channels with auto_backport follow main (ICEAGE_AUTO_BACKPORT=1 only).
    if crate::channels::auto_backport_enabled() {
        for r in crate::channels::ChannelEngine::new(ctx.db.clone())
            .auto_backport_after_merge(
                ctx.rest,
                ctx.router,
                ctx.sail,
                ctx.alerts,
                ctx.catalog_id,
                &targets,
                "pr",
                &format!("pr-merge:#{}", pr.number),
            )
            .await
        {
            if let Err(e) = r {
                tracing::warn!(pr = pr.number, "auto-backport after merge: {e}");
            }
        }
    }
    Ok(pr)
}

/// 1-commit revert (`rollback_to_snapshot`) restoring both data and attached Puffin code together.
/// Supports either a single `(table_fqn, optional target_snapshot_id)` OR a multi-table `run_id` group.
///
/// A revert that does not name its snapshot (default target, or a run) refuses to drop commits
/// IceAge did not write unless `force` is set. The tables are locked against this server's own
/// scheduled builds and merges for the duration.
pub async fn revert_table(
    ctx: &CicdContext<'_>,
    table_fqn: Option<&str>,
    target_snapshot_id: Option<i64>,
    run_id: Option<&str>,
    hold: bool,
    force: bool,
) -> Result<RevertOutcome> {
    let lock_targets: Vec<String> = table_fqn.map(|t| vec![t.to_string()]).unwrap_or_default();
    let _single_guard = crate::table_lock::lock_tables(ctx.rest.base_url(), &lock_targets).await;
    let mut plan: BTreeMap<String, i64> = BTreeMap::new();
    // `main` of each target as it was when the plan was made: the rollback asserts it, so a
    // commit that lands while pre-rollback hooks run is not silently discarded.
    let mut expected_main: BTreeMap<String, i64> = BTreeMap::new();
    let mut explanations: BTreeMap<String, String> = BTreeMap::new();

    if let Some(rid) = run_id {
        // Discover all tables in catalog whose current snapshot (or history) matches `table-code.run == rid`
        let nss = ctx.rest.list_namespaces().await?;
        for ns_parts in nss {
            let ns = ns_parts.join(".");
            let idents = ctx.rest.list_tables(&ns).await.unwrap_or_default();
            for ident in idents {
                let fqn = ident.fqn();
                let Ok(loaded) = ctx.rest.load_table_fqn(&fqn).await else {
                    continue;
                };
                let Some(cur) = loaded.metadata.current_snapshot() else {
                    continue;
                };
                let matches_run = cur
                    .summary
                    .additional_properties
                    .get(SUMMARY_RUN)
                    .map(|v| v == rid)
                    .unwrap_or(false);
                if matches_run {
                    let prior =
                        find_prior_code_snapshot(ctx.router, &loaded.metadata, cur.snapshot_id)
                            .await?;
                    let prev = prior.snapshot_id;
                    let mut foreign = Vec::new();
                    for id in snapshots_dropped_by(&loaded.metadata, prev) {
                        if !is_iceage_snapshot(ctx.router, &loaded.metadata, id).await {
                            foreign.push(id);
                        }
                    }
                    if !foreign.is_empty() && !force {
                        return Err(foreign_refusal(&fqn, prev, &foreign));
                    }
                    expected_main.insert(fqn.clone(), cur.snapshot_id);
                    explanations.insert(
                        fqn.clone(),
                        if prior.iceage_written {
                            format!(
                                "snapshot {prev} is the last IceAge-written snapshot before run {rid} ({} commit(s) back)",
                                prior.commits_back
                            )
                        } else {
                            format!(
                                "no IceAge-written snapshot before run {rid}; reverting one commit to its parent, snapshot {prev}"
                            )
                        },
                    );
                    plan.insert(fqn, prev);
                }
            }
        }
        if plan.is_empty() {
            return Err(IceAgeError::NotFound(format!(
                "no tables found on main with {SUMMARY_RUN}={rid}"
            )));
        }
    } else {
        let fqn = table_fqn.ok_or_else(|| {
            IceAgeError::InvalidInput("revert requires table_fqn or run_id".into())
        })?;
        validate_identifier(fqn, true)?;
        let loaded = ctx.rest.load_table_fqn(fqn).await?;
        if let Some(cur) = loaded.metadata.current_snapshot() {
            expected_main.insert(fqn.to_string(), cur.snapshot_id);
        }
        let p = plan_revert(ctx, fqn, &loaded.metadata, target_snapshot_id).await?;
        if target_snapshot_id.is_none() && !p.foreign_snapshots.is_empty() && !force {
            return Err(foreign_refusal(fqn, p.snapshot_id, &p.foreign_snapshots));
        }
        explanations.insert(fqn.to_string(), p.explanation);
        let snap_id = p.snapshot_id;
        plan.insert(fqn.to_string(), snap_id);
    }

    let targets: Vec<String> = plan.keys().cloned().collect();
    // A run revert found its tables by scanning; lock them now (a single table is already
    // locked). The rollback still asserts each table's `main` as planned.
    let _run_guard = if run_id.is_some() {
        Some(crate::table_lock::lock_tables(ctx.rest.base_url(), &targets).await)
    } else {
        None
    };
    let context_id = run_id
        .map(|r| format!("revert-run-{r}"))
        .unwrap_or_else(|| format!("revert-{}", targets.join(",")));

    let hook_ctx = HookContext {
        context_id: &context_id,
        catalog_id: ctx.catalog_id,
        targets: &targets,
        branch: Some("main"),
        sail: ctx.sail,
        plugins: ctx.plugins.clone(),
    };
    ctx.hooks.run_hooks("pre-rollback", &hook_ctx).await?;

    let bridge = CatalogBridge {
        catalog_id: ctx.catalog_id,
        rest: ctx.rest,
        router: ctx.router,
        sail: ctx.sail,
    };

    let mut done: Vec<String> = Vec::new();
    for (fqn, snap_id) in &plan {
        let step = async {
            bridge
                .rollback_to_snapshot(fqn, *snap_id, expected_main.get(fqn).copied())
                .await?;
            if hold {
                let mut props = BTreeMap::new();
                props.insert(HOLD_PROPERTY.to_string(), "true".to_string());
                ctx.rest.set_properties(fqn, props).await?;
            }
            Ok::<(), IceAgeError>(())
        }
        .await;
        match step {
            Ok(()) => done.push(format!("{fqn} -> {snap_id}")),
            // Nothing changed yet: report the error as it is.
            Err(e) if done.is_empty() => return Err(e),
            // Some tables were already reverted: say exactly which, so callers (and the audit
            // log) do not record "nothing changed".
            Err(e) => {
                let msg = format!(
                    "{REVERT_PARTIAL_MARKER}: reverted {} (hold={hold}), then {fqn} failed and the rest were not attempted: {e}",
                    done.join(", ")
                );
                return Err(match e {
                    IceAgeError::Conflict(_) => IceAgeError::Conflict(msg),
                    _ => IceAgeError::Execution(msg),
                });
            }
        }
    }

    ctx.hooks.run_hooks("post-rollback", &hook_ctx).await?;

    let _ = ctx.alerts.emit(NewAlert {
        severity: AlertSeverity::Warning,
        category: AlertCategory::Migration,
        catalog_id: Some(ctx.catalog_id.to_string()),
        asset_fqn: targets.first().cloned(),
        title: format!("Reverted {}", targets.join(", ")),
        message: format!(
            "Rolled back {}{}",
            plan.iter()
                .map(|(t, s)| format!("{t} to snapshot {s}"))
                .collect::<Vec<_>>()
                .join(", "),
            if hold {
                "; scheduled runs are on hold"
            } else {
                ""
            }
        ),
        details_json: serde_json::json!({
            "reverted_targets": plan,
            "hold_applied": hold,
            "run_id": run_id,
        }),
    });

    Ok(RevertOutcome {
        catalog_id: ctx.catalog_id.to_string(),
        reverted_targets: plan,
        explanations,
        hold_applied: hold,
        run_id: run_id.map(str::to_string),
    })
}

/// Where a revert of `fqn` without an explicit snapshot goes, and why.
///
/// If `main`'s history contains the head of a merged IceAge PR, the target is `main` as it was
/// just before that PR merged (the base recorded with the PR, which a merge requires to equal
/// `main`), so the revert undoes the PR and any scheduled runs of its code on top. Otherwise it
/// is the previous IceAge-written snapshot.
/// Whether IceAge wrote this snapshot: it has the code summary key or an `iceage.*` summary key
/// (integrations, backports, migrations), or its Puffin statistics file holds IceAge's code blob
/// (a snapshot written through Sail may have code but no summary keys). See [`has_code_blob`].
pub async fn is_iceage_snapshot(
    router: &StorageRouter,
    metadata: &TableMetadata,
    snapshot_id: i64,
) -> bool {
    let Some(snap) = metadata.snapshot_by_id(snapshot_id) else {
        return false;
    };
    let props = &snap.summary.additional_properties;
    props.contains_key(SUMMARY_SHA)
        || props.keys().any(|k| k.starts_with("iceage."))
        || has_code_blob(router, metadata, snapshot_id).await
}

/// Whether the snapshot's Puffin statistics file contains IceAge's code blob. Having a statistics
/// file is not enough: other engines write their own (Trino `ANALYZE`, Spark
/// `compute_table_stats`, LakeSail). The code blob is deliberately left out of the table
/// metadata's `blob-metadata` (PyIceberg cannot load a table that lists it), so the file itself
/// is read. A file that cannot be read counts as no code: a revert then lists the snapshot as
/// foreign and asks for `--snapshot` or `--force`, which is the safe side.
async fn has_code_blob(router: &StorageRouter, metadata: &TableMetadata, snapshot_id: i64) -> bool {
    if metadata.statistics_for(snapshot_id).is_none() {
        return false;
    }
    match read_blobs_for_snapshot(router, metadata, snapshot_id).await {
        Ok(blobs) => blobs
            .iter()
            .any(|b| b.blob_type == iceage_core::puffin::RUSTLAKE_TABLE_CODE_V1),
        Err(e) => {
            tracing::warn!(
                snapshot_id,
                "statistics file could not be read; not counting it as IceAge code: {e}"
            );
            false
        }
    }
}

/// Snapshots on `main`'s history (newest first) that are not ancestors of `target`, i.e. the
/// commits pointing `main` at `target` would drop.
fn snapshots_dropped_by(metadata: &TableMetadata, target: i64) -> Vec<i64> {
    let ancestors = |from: Option<i64>| {
        let mut out = Vec::new();
        let mut walk = from;
        while let Some(id) = walk {
            if out.contains(&id) {
                break;
            }
            out.push(id);
            walk = metadata
                .snapshot_by_id(id)
                .and_then(|s| s.parent_snapshot_id);
        }
        out
    };
    let keep = ancestors(Some(target));
    ancestors(metadata.current_snapshot().map(|s| s.snapshot_id))
        .into_iter()
        .take_while(|id| !keep.contains(id))
        .filter(|id| metadata.snapshot_by_id(*id).is_some())
        .collect()
}

/// Plan a revert of `fqn`: the snapshot to restore (`snapshot`, or [`default_revert_target`])
/// and what it would drop.
pub async fn plan_revert(
    ctx: &CicdContext<'_>,
    fqn: &str,
    metadata: &TableMetadata,
    snapshot: Option<i64>,
) -> Result<RevertPlan> {
    let (snapshot_id, explanation) = match snapshot {
        Some(id) => {
            if metadata.snapshot_by_id(id).is_none() {
                return Err(IceAgeError::NotFound(format!(
                    "snapshot {id} not found on {fqn}"
                )));
            }
            (id, format!("snapshot {id} was asked for"))
        }
        None => default_revert_target(ctx, fqn, metadata).await?,
    };
    let discarded = snapshots_dropped_by(metadata, snapshot_id);
    let mut foreign = Vec::new();
    for &id in &discarded {
        if !is_iceage_snapshot(ctx.router, metadata, id).await {
            foreign.push(id);
        }
    }
    Ok(RevertPlan {
        fqn: fqn.to_string(),
        current_snapshot_id: metadata.current_snapshot().map(|s| s.snapshot_id),
        snapshot_id,
        explanation,
        discarded_snapshots: discarded,
        foreign_snapshots: foreign,
    })
}

/// Refusal for a revert that did not name its snapshot and would drop commits IceAge did not
/// write.
fn foreign_refusal(fqn: &str, target: i64, foreign: &[i64]) -> IceAgeError {
    IceAgeError::InvalidInput(format!(
        "reverting {fqn} to snapshot {target} would also drop {} commit(s) that IceAge did not write (snapshots {}); nothing was changed. Check them, then pass --snapshot to choose the snapshot yourself, or --force (API: \"force\": true)",
        foreign.len(),
        foreign
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

pub async fn default_revert_target(
    ctx: &CicdContext<'_>,
    fqn: &str,
    metadata: &TableMetadata,
) -> Result<(i64, String)> {
    let cur = metadata
        .current_snapshot()
        .ok_or_else(|| IceAgeError::NotFound(format!("table {fqn} has no current snapshot")))?
        .snapshot_id;
    // `main`'s history, newest first. A parent missing from the metadata (expired) is kept as
    // the last entry, so a PR whose head snapshot was expired is still recognised; `cut_at`
    // records it so the fallback message can say the history is incomplete.
    let mut chain = Vec::new();
    let mut cut_at = None;
    let mut walk = Some(cur);
    while let Some(id) = walk {
        if chain.contains(&id) {
            break;
        }
        chain.push(id);
        let Some(snap) = metadata.snapshot_by_id(id) else {
            cut_at = Some(id);
            break;
        };
        walk = snap.parent_snapshot_id;
    }
    let merged: Vec<PullRequestRecord> = ctx
        .db
        .list_pull_requests()?
        .into_iter()
        .filter(|p| p.catalog_id == ctx.catalog_id && p.status == PR_MERGED)
        .collect();
    for (depth, sid) in chain.iter().enumerate() {
        let hit = merged.iter().find(|p| {
            serde_json::from_value::<BTreeMap<String, i64>>(p.head_snapshots_json.clone())
                .ok()
                .and_then(|h| h.get(fqn).copied())
                == Some(*sid)
        });
        let Some(pr) = hit else {
            continue;
        };
        let base =
            serde_json::from_value::<BTreeMap<String, Option<i64>>>(pr.base_snapshots_json.clone())
                .ok()
                .and_then(|b| b.get(fqn).copied().flatten());
        let when = pr.merged_at.as_deref().unwrap_or("?");
        return match base {
            Some(b) if metadata.snapshot_by_id(b).is_some() => Ok((
                b,
                format!(
                    "snapshot {b} is main as it was just before PR #{} ({:?}) was merged at {when}; restoring it undoes the PR{}",
                    pr.number,
                    pr.title,
                    if depth > 0 {
                        format!(" and the {depth} commit(s) made on top of it since (for example scheduled runs)")
                    } else {
                        String::new()
                    }
                ),
            )),
            Some(b) => Err(IceAgeError::NotFound(format!(
                "PR #{} was merged on top of snapshot {b}, which has been expired from {fqn}'s metadata, so it cannot be restored; pass --snapshot with a snapshot that still exists",
                pr.number
            ))),
            None => Err(IceAgeError::InvalidInput(format!(
                "PR #{} created {fqn}, so there is no pre-merge snapshot to restore; pass --snapshot",
                pr.number
            ))),
        };
    }
    if let Some(missing) = cut_at {
        return Err(IceAgeError::NotFound(format!(
            "main's history on {fqn} stops at snapshot {missing}, which has been expired, and no merged IceAge PR was found before it; pass --snapshot"
        )));
    }
    let prior = find_prior_code_snapshot(ctx.router, metadata, cur).await?;
    let id = prior.snapshot_id;
    let why = if prior.iceage_written {
        let n = prior.commits_back;
        format!(
            "no merged IceAge PR in main's history; snapshot {id} is the previous IceAge-written snapshot ({n} commit{} back)",
            if n == 1 { "" } else { "s" }
        )
    } else {
        format!(
            "no merged IceAge PR and no earlier IceAge-written snapshot in main's history; reverting one commit to its parent, snapshot {id}"
        )
    };
    Ok((id, why))
}

/// The snapshot a default revert falls back to, and how it was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PriorSnapshot {
    pub snapshot_id: i64,
    /// Commits between `main` and this snapshot (1 = its parent).
    pub commits_back: usize,
    /// `false` when no earlier snapshot carries IceAge's code, so this is just the parent.
    pub iceage_written: bool,
}

async fn find_prior_code_snapshot(
    router: &StorageRouter,
    metadata: &TableMetadata,
    from_snapshot_id: i64,
) -> Result<PriorSnapshot> {
    let cur = metadata
        .snapshot_by_id(from_snapshot_id)
        .ok_or_else(|| IceAgeError::NotFound(format!("snapshot {from_snapshot_id} not found")))?;
    let parent = cur.parent_snapshot_id;
    let mut walk = parent;
    let mut commits_back = 0usize;
    while let Some(sid) = walk {
        let Some(snap) = metadata.snapshot_by_id(sid) else {
            break;
        };
        commits_back += 1;
        if snap.summary.additional_properties.contains_key(SUMMARY_SHA)
            || has_code_blob(router, metadata, sid).await
        {
            return Ok(PriorSnapshot {
                snapshot_id: sid,
                commits_back,
                iceage_written: true,
            });
        }
        walk = snap.parent_snapshot_id;
    }
    parent
        .map(|p| PriorSnapshot {
            snapshot_id: p,
            commits_back: 1,
            iceage_written: false,
        })
        .ok_or_else(|| IceAgeError::NotFound("no earlier snapshot available to revert to".into()))
}

async fn build_catalog_lineage(
    rest: &IcebergRestClient,
    router: &StorageRouter,
    catalog_id: &str,
) -> Result<LineageGraph> {
    let nss = rest.list_namespaces().await.unwrap_or_default();
    let mut inputs = Vec::new();
    for ns_parts in nss {
        let ns = ns_parts.join(".");
        let tables = rest.list_tables(&ns).await.unwrap_or_default();
        for ident in tables {
            let fqn = ident.fqn();
            if let Ok(loaded) = rest.load_table_fqn(&fqn).await {
                let manifest = match find_code(router, &loaded.metadata, None).await {
                    Ok(Ok(code)) => Bundle::unpack(&code.payload)
                        .ok()
                        .and_then(|b| b.manifest().ok()),
                    _ => None,
                };
                let held = loaded.metadata.is_held();
                inputs.push(LineageTableInput {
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
    Ok(LineageGraph::build(&inputs, &[], &[]))
}

fn compute_code_diffs(
    manifest: &Manifest,
    new_bundle: &Bundle,
    base_bundles: &BTreeMap<String, Bundle>,
) -> Vec<CodeDiffEntry> {
    let mut diffs = Vec::new();
    let Some(base_bundle) = base_bundles.values().next() else {
        // Brand new table code: show all files as additions
        for (file, bytes) in &new_bundle.files {
            if let Ok(txt) = std::str::from_utf8(bytes) {
                diffs.push(CodeDiffEntry {
                    file: file.clone(),
                    unified_diff: unified_diff("/dev/null", "", file, txt),
                });
            }
        }
        return diffs;
    };

    let mut files_to_compare: BTreeSet<String> = BTreeSet::new();
    files_to_compare.insert("manifest.json".to_string());
    if let Ok(outs) = manifest.resolved_outputs() {
        for o in outs {
            files_to_compare.insert(o.entrypoint);
        }
    }
    for f in base_bundle.files.keys().chain(new_bundle.files.keys()) {
        if f.ends_with(".sql")
            || f.ends_with(".py")
            || f.ends_with(".js")
            || f.ends_with(".sh")
            || f.ends_with(".rs")
            // Docs shipped in the signed bundle, such as a table's AGENTS.md contract: a change to
            // them is a change reviewers must see.
            || f.ends_with(".md")
        {
            files_to_compare.insert(f.clone());
        }
    }

    for file in files_to_compare {
        let old_bytes = base_bundle
            .files
            .get(&file)
            .map(Vec::as_slice)
            .unwrap_or(b"");
        let new_bytes = new_bundle
            .files
            .get(&file)
            .map(Vec::as_slice)
            .unwrap_or(b"");
        if old_bytes == new_bytes {
            continue;
        }
        match (
            std::str::from_utf8(old_bytes),
            std::str::from_utf8(new_bytes),
        ) {
            (Ok(a), Ok(b)) => {
                diffs.push(CodeDiffEntry {
                    file: file.clone(),
                    unified_diff: unified_diff(&format!("a/{file}"), a, &format!("b/{file}"), b),
                });
            }
            _ => {
                diffs.push(CodeDiffEntry {
                    file,
                    unified_diff: format!(
                        "Binary files differ (old={} bytes, new={} bytes)",
                        old_bytes.len(),
                        new_bytes.len()
                    ),
                });
            }
        }
    }
    diffs
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::array::Int64Array;
    use arrow::datatypes::{DataType, Field, Schema as ArrowSchema};
    use arrow::record_batch::RecordBatch;
    use iceage_core::keyring::{sign_bundle, signing_key_from_hex};
    use iceage_storage::iceberg::{attach_code, write_arrow_snapshot};
    use object_store::memory::InMemory;

    fn make_python_bundle(version: &str, target: &str, multiplier: i64, extra_col: bool) -> Bundle {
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
                "gates": [{"check": "min_rows", "value": 1}]
            }))
            .unwrap(),
        );
        let script = if extra_col {
            format!(
                "import json, os, sys\nwith open(os.path.join(os.environ['IN_DIR'], 'src.jsonl')) as f:\n    for line in f:\n        r = json.loads(line)\n        sys.stdout.write(json.dumps({{'id': r['id'], 'val': r['val'] * {multiplier}, 'z_note': 'v2'}}) + '\\n')\n"
            )
        } else {
            format!(
                "import json, os, sys\nwith open(os.path.join(os.environ['IN_DIR'], 'src.jsonl')) as f:\n    for line in f:\n        r = json.loads(line)\n        sys.stdout.write(json.dumps({{'id': r['id'], 'val': r['val'] * {multiplier}}}) + '\\n')\n"
            )
        };
        files.insert("run.py".into(), script.into_bytes());
        Bundle::new(files).unwrap()
    }

    #[test]
    fn code_diff_shows_changes_to_bundled_markdown_contracts() {
        let base = make_python_bundle("1.0.0", "mart.out", 1, false);
        let mut files = base.files.clone();
        files.insert("AGENTS.md".into(), b"amount is USD dollars\n".to_vec());
        let with_doc = Bundle::new(files.clone()).unwrap();
        let manifest = with_doc.manifest().unwrap();
        let bases = BTreeMap::from([("mart.out".to_string(), base)]);
        let added = compute_code_diffs(&manifest, &with_doc, &bases);
        assert!(added.iter().any(|d| d.file == "AGENTS.md" && d.unified_diff.contains("+amount is USD dollars")), "{added:?}");

        files.insert("AGENTS.md".into(), b"amount is USD cents\n".to_vec());
        let changed = Bundle::new(files).unwrap();
        let bases = BTreeMap::from([("mart.out".to_string(), with_doc)]);
        let diff = compute_code_diffs(&manifest, &changed, &bases);
        let d = diff
            .iter()
            .find(|d| d.file == "AGENTS.md")
            .expect("AGENTS.md diff");
        assert!(
            d.unified_diff.contains("-amount is USD dollars")
                && d.unified_diff.contains("+amount is USD cents")
        );
    }

    #[tokio::test]
    async fn full_pr_open_diff_approve_merge_and_close_lifecycle() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());

        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();

        // Seed input table and base target table (v1)
        let in_schema = Arc::new(ArrowSchema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("val", DataType::Int64, false),
        ]));
        let in_batch = RecordBatch::try_new(
            in_schema,
            vec![
                Arc::new(Int64Array::from(vec![1, 2])),
                Arc::new(Int64Array::from(vec![10, 20])),
            ],
        )
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("main"),
            &[in_batch.clone()],
            BTreeMap::new(),
        )
        .await
        .unwrap();

        let b1 = make_python_bundle("1.0.0", "mart.orders_out", 1, false);
        let p1 = sign_bundle(&b1, &sk).unwrap();
        let base_snap = write_arrow_snapshot(
            &rest,
            &router,
            "mart.orders_out",
            Some("main"),
            &[in_batch],
            p1.clone(),
        )
        .await
        .unwrap();
        attach_code(
            &rest,
            &router,
            "mart.orders_out",
            base_snap,
            b1.pack().unwrap(),
            p1,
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

        // 1. Open PR #1 with v2 (adds nullable column 'note' and multiplies val * 2)
        let b2 = make_python_bundle("2.0.0", "mart.orders_out", 2, true);
        let p2 = sign_bundle(&b2, &sk).unwrap();
        let pr1 = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Multiply val x2 and add note".into(),
                description: "v2 transform".into(),
                author: "alice".into(),
                payload: b2.pack().unwrap(),
                signed_props: p2.clone(),
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: true,
                lineage_override: None,
                pins_override: None,
            },
        )
        .await
        .unwrap();

        // Awaiting review: the require_approval schema change policy needs an approval
        assert_eq!(pr1.pr.status, PR_AWAITING_REVIEW);
        assert!(!pr1.diff_summary.code_diffs.is_empty());
        assert_eq!(
            pr1.diff_summary.schema_diffs["mart.orders_out"].classification,
            "additive_nullable"
        );
        assert!(pr1.diff_summary.row_diffs["mart.orders_out"].symmetric_diff_count > 0);
        assert_eq!(pr1.workflow_runs.len(), 1);
        // CI passes: the only open guardrail item is the missing approval, which is a pending
        // review (the PR stays BLOCKED above), not a failed check.
        assert_eq!(pr1.workflow_runs[0].run.status, "PASSED");

        // 2. Open PR #2 and close it -> branch cleanly dropped
        let b_alt = make_python_bundle("2.0.1", "mart.orders_out", 3, false);
        let p_alt = sign_bundle(&b_alt, &sk).unwrap();
        let pr2 = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Candidate x3".into(),
                description: "try".into(),
                author: "bob".into(),
                payload: b_alt.pack().unwrap(),
                signed_props: p_alt,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: true,
                check_reproduces: false,
                lineage_override: None,
                pins_override: None,
            },
        )
        .await
        .unwrap();
        assert!(pr2.pr.branch_name.starts_with("try_"));
        let closed = close_pr(&ctx, &pr2.pr.id, true).await.unwrap();
        assert_eq!(closed.status, "REJECTED");
        let tbl_after_close = rest.load_table_fqn("mart.orders_out").await.unwrap();
        assert!(!tbl_after_close
            .metadata
            .refs
            .contains_key(&pr2.pr.branch_name));

        // 3. Approve PR #1 and merge -> fast-forwards main, drops branch, check_reproduces passes
        let approved = approve_pr(&db, &pr1.pr.id, "reviewer1").unwrap();
        assert_eq!(approved.status, "READY");
        // M2: two merges of the same PR at once. One merges; the other waits for the table lock,
        // then sees the PR is already merged instead of marking it OUT_OF_DATE.
        let (first, second) = tokio::join!(merge_pr(&ctx, &pr1.pr.id), merge_pr(&ctx, &pr1.pr.id));
        let (merged, lost) = match (first, second) {
            (Ok(m), Err(e)) | (Err(e), Ok(m)) => (m, e),
            other => panic!("exactly one merge must win: {other:?}"),
        };
        assert!(lost.to_string().contains("because it is merged"), "{lost}");
        assert_eq!(merged.status, "MERGED");
        assert_eq!(
            db.get_pull_request(&pr1.pr.id).unwrap().unwrap().status,
            "MERGED",
            "the losing merge must not overwrite the stored status"
        );
        let tbl_after_merge = rest.load_table_fqn("mart.orders_out").await.unwrap();
        assert!(!tbl_after_merge
            .metadata
            .refs
            .contains_key(&pr1.pr.branch_name));
        let new_main_snap = tbl_after_merge
            .metadata
            .current_snapshot()
            .unwrap()
            .snapshot_id;
        assert_ne!(new_main_snap, base_snap);

        // A scheduled run of the merged code commits on top of the merge.
        let sched_batch = RecordBatch::try_new(
            Arc::new(ArrowSchema::new(vec![
                Field::new("id", DataType::Int64, false),
                Field::new("val", DataType::Int64, false),
            ])),
            vec![
                Arc::new(Int64Array::from(vec![1, 2])),
                Arc::new(Int64Array::from(vec![22, 44])),
            ],
        )
        .unwrap();
        let mut sched_props = p2.clone();
        sched_props.insert(
            SUMMARY_SHA.to_string(),
            "sha-of-the-merged-code".to_string(),
        );
        let sched_snap = write_arrow_snapshot(
            &rest,
            &router,
            "mart.orders_out",
            Some("main"),
            std::slice::from_ref(&sched_batch),
            sched_props,
        )
        .await
        .unwrap();
        let after_sched = rest.load_table_fqn("mart.orders_out").await.unwrap();
        assert_eq!(
            after_sched
                .metadata
                .snapshot_by_id(sched_snap)
                .unwrap()
                .parent_snapshot_id,
            Some(new_main_snap)
        );

        // Without a snapshot, revert targets main as it was before PR #1 merged (not the
        // previous IceAge commit, which is the merge itself), and says why.
        let (planned, why) = default_revert_target(&ctx, "mart.orders_out", &after_sched.metadata)
            .await
            .unwrap();
        assert_eq!(planned, base_snap);
        assert!(why.contains(&format!("PR #{}", merged.number)), "{why}");
        assert!(why.contains("1 commit(s) made on top"), "{why}");

        // M4: another engine commits on top. The default revert would drop that commit too, so
        // it is listed and refused unless forced.
        let foreign_snap = write_arrow_snapshot(
            &rest,
            &router,
            "mart.orders_out",
            Some("main"),
            &[sched_batch],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let with_foreign = rest.load_table_fqn("mart.orders_out").await.unwrap();
        let plan = plan_revert(&ctx, "mart.orders_out", &with_foreign.metadata, None)
            .await
            .unwrap();
        assert_eq!(plan.snapshot_id, base_snap);
        assert_eq!(plan.foreign_snapshots, vec![foreign_snap]);
        assert_eq!(
            plan.discarded_snapshots,
            vec![foreign_snap, sched_snap, new_main_snap]
        );
        let refused = revert_table(&ctx, Some("mart.orders_out"), None, None, true, false)
            .await
            .unwrap_err()
            .to_string();
        assert!(refused.contains(&foreign_snap.to_string()), "{refused}");
        let still = rest
            .load_table_fqn("mart.orders_out")
            .await
            .unwrap()
            .metadata;
        assert_eq!(still.current_snapshot().unwrap().snapshot_id, foreign_snap);
        assert!(!still.is_held(), "a refused revert changes nothing");
        // Naming the snapshot is an explicit choice: no refusal.
        let named = plan_revert(&ctx, "mart.orders_out", &still, Some(base_snap))
            .await
            .unwrap();
        assert_eq!(named.foreign_snapshots, vec![foreign_snap]);

        // 4. 1-commit revert back to v1 with hold=true (forced past the foreign commit)
        let why = plan.explanation.clone();
        let rev = revert_table(&ctx, Some("mart.orders_out"), None, None, true, true)
            .await
            .unwrap();
        assert_eq!(rev.reverted_targets["mart.orders_out"], base_snap);
        assert_eq!(rev.explanations["mart.orders_out"], why);
        let tbl_after_rev = rest.load_table_fqn("mart.orders_out").await.unwrap();
        assert_eq!(
            tbl_after_rev
                .metadata
                .current_snapshot()
                .unwrap()
                .snapshot_id,
            base_snap
        );
        assert!(tbl_after_rev.metadata.is_held());

        // With no merged PR in main's history any more, the default falls back to one IceAge
        // commit back; base_snap is the table's first snapshot, so there is none.
        assert!(matches!(
            default_revert_target(&ctx, "mart.orders_out", &tbl_after_rev.metadata).await,
            Err(IceAgeError::NotFound(_))
        ));

        // A bundle that reads its own target is refused when the PR is opened.
        let mut files = b2.files.clone();
        let mut mv: serde_json::Value = serde_json::from_slice(&files["manifest.json"]).unwrap();
        mv["inputs"]["me"] = serde_json::json!("mart.orders_out");
        files.insert("manifest.json".into(), serde_json::to_vec(&mv).unwrap());
        let selfish = Bundle { files };
        let err = open_pr(
            &ctx,
            OpenPrRequest {
                title: "reads itself".into(),
                description: String::new(),
                author: "alice".into(),
                payload: selfish.pack().unwrap(),
                signed_props: sign_bundle(&selfish, &sk).unwrap(),
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
                pins_override: None,
            },
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string().contains("cannot read its own target"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn merge_pr_rejects_stale_base_snapshot_when_main_advances() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();

        let schema = Arc::new(ArrowSchema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("val", DataType::Int64, false),
        ]));
        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(Int64Array::from(vec![10])),
            ],
        )
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("main"),
            &[batch.clone()],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "mart.orders_out",
            Some("main"),
            &[batch.clone()],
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

        let b = make_python_bundle("2.0.0", "mart.orders_out", 2, false);
        let p = sign_bundle(&b, &sk).unwrap();
        let pr = open_pr(
            &ctx,
            OpenPrRequest {
                title: "x2".into(),
                description: "".into(),
                author: "alice".into(),
                payload: b.pack().unwrap(),
                signed_props: p,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
                pins_override: None,
            },
        )
        .await
        .unwrap();

        // Advance main behind PR's back
        write_arrow_snapshot(
            &rest,
            &router,
            "mart.orders_out",
            Some("main"),
            &[batch],
            BTreeMap::new(),
        )
        .await
        .unwrap();

        let err = merge_pr(&ctx, &pr.pr.id).await.unwrap_err();
        assert!(matches!(err, IceAgeError::Conflict(_)), "err={err:?}");
    }

    #[tokio::test]
    async fn ab_trial_builds_multiple_candidates_on_try_branches() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();

        let schema = Arc::new(ArrowSchema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("val", DataType::Int64, false),
        ]));
        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1, 2])),
                Arc::new(Int64Array::from(vec![10, 20])),
            ],
        )
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("main"),
            &[batch.clone()],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "mart.orders_out",
            Some("main"),
            &[batch],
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

        let c1 = make_python_bundle("2.0.0-a", "mart.orders_out", 1, false);
        let c2 = make_python_bundle("2.0.0-b", "mart.orders_out", 3, false);
        let p1 = sign_bundle(&c1, &sk).unwrap();
        let p2 = sign_bundle(&c2, &sk).unwrap();

        let res = open_ab_trial(
            &ctx,
            "AB Val Test",
            "alice",
            vec![(c1.pack().unwrap(), p1), (c2.pack().unwrap(), p2)],
        )
        .await
        .unwrap();

        assert_eq!(res.len(), 2);
        assert!(res[0].branch.starts_with("try_"));
        assert!(res[1].branch.starts_with("try_"));
        assert_eq!(res[0].symmetric_diff_count, 0);
        assert_eq!(res[1].symmetric_diff_count, 4);
    }

    #[tokio::test]
    async fn merge_pr_blocks_unapproved_schema_change_and_succeeds_after_approve() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        crate::guardrails::upsert_guardrail(
            &db,
            crate::guardrails::UpsertGuardrailRequest {
                scope: "global".into(),
                require_signed_bundle: true,
                require_active_signer: false,
                require_gates_pass: true,
                schema_change_policy: "require_approval".into(),
                max_row_delta_percent: None,
                require_git_clean: false,
                max_branch_age_hours: 24,
                require_approvals: 0,
                require_independent_approver: false,
                require_human_approvals: 0,
            },
        )
        .unwrap();

        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();

        let schema = Arc::new(ArrowSchema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("val", DataType::Int64, false),
        ]));
        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(Int64Array::from(vec![10])),
            ],
        )
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("main"),
            &[batch.clone()],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "mart.orders_out",
            Some("main"),
            &[batch],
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

        // Add nullable column -> additive_nullable schema change, require_approvals == 0,
        // schema_change_policy == "require_approval"
        let b2 = make_python_bundle("2.0.0", "mart.orders_out", 2, true);
        let p2 = sign_bundle(&b2, &sk).unwrap();
        let details = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Add nullable column".into(),
                description: "".into(),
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
                pins_override: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(details.pr.status, PR_AWAITING_REVIEW);

        // merge_pr MUST block unapproved schema changes even when require_approvals == 0
        let err = merge_pr(&ctx, &details.pr.id).await.unwrap_err();
        assert!(
            matches!(err, IceAgeError::GuardrailBlocked(_)),
            "err={err:?}"
        );

        // After approve_pr, PR becomes READY and merge_pr succeeds
        let approved = approve_pr(&db, &details.pr.id, "reviewer1").unwrap();
        assert_eq!(approved.status, "READY");
        let merged = merge_pr(&ctx, &details.pr.id).await.unwrap();
        assert_eq!(merged.status, "MERGED");
    }

    #[test]
    fn approve_pr_as_records_agent_flag_and_assessment() {
        let db = StateDb::open_in_memory().unwrap();
        let now = Utc::now().to_rfc3339();
        db.upsert_pull_request(&PullRequestRecord {
            id: "pr-agent-1".into(),
            number: 1,
            title: "t".into(),
            description: "".into(),
            catalog_id: "site-a".into(),
            author: "alice".into(),
            status: "AWAITING_REVIEW".into(),
            branch_name: "pr_1".into(),
            targets_json: serde_json::json!(["mart.revenue"]),
            base_snapshots_json: serde_json::json!({}),
            head_snapshots_json: serde_json::json!({}),
            bundle_sha256: "abc".into(),
            git_repo_id: None,
            git_ref: None,
            git_commit_sha: None,
            diff_summary_json: serde_json::json!({}),
            blast_radius_json: serde_json::json!({}),
            approvals_json: serde_json::json!([]),
            expires_at: None,
            created_at: now.clone(),
            updated_at: now,
            merged_at: None,
        })
        .unwrap();
        let assessment = Assessment {
            risk: "low".into(),
            summary: "additive".into(),
            factors: vec![iceage_core::pr_rules::AssessmentFactor {
                name: "schema".into(),
                finding: "nullable column".into(),
                evidence: "diff".into(),
            }],
            relied_on: vec![],
        };
        let pr = approve_pr_as(&db, "pr-agent-1", "bot", true, Some(assessment.clone())).unwrap();
        let pr = approve_pr(&db, &pr.id, "bob").unwrap();
        let detail = parse_approvals(&pr.approvals_json);
        assert!(detail[0].agent && detail[0].assessment.as_ref() == Some(&assessment));
        assert!(!detail[1].agent && detail[1].assessment.is_none());
        assert_eq!(agent_approver_names(&pr.approvals_json), vec!["bot"]);
        assert_eq!(approver_names(&pr.approvals_json), vec!["bot", "bob"]);
    }

    #[test]
    fn approve_pr_rejects_self_approval_when_require_independent_approver_enabled() {
        let db = StateDb::open_in_memory().unwrap();
        crate::guardrails::upsert_guardrail(
            &db,
            crate::guardrails::UpsertGuardrailRequest {
                scope: "global".into(),
                require_signed_bundle: true,
                require_active_signer: false,
                require_gates_pass: true,
                schema_change_policy: "allow".into(),
                max_row_delta_percent: None,
                require_git_clean: false,
                max_branch_age_hours: 24,
                require_approvals: 1,
                require_independent_approver: true,
                require_human_approvals: 0,
            },
        )
        .unwrap();

        let now = Utc::now().to_rfc3339();
        let pr = PullRequestRecord {
            id: "pr-indep-1".into(),
            number: 1,
            title: "Revenue update".into(),
            description: "".into(),
            catalog_id: "site-a".into(),
            author: "alice".into(),
            status: "BLOCKED".into(),
            branch_name: "pr_1".into(),
            targets_json: serde_json::json!(["mart.revenue"]),
            base_snapshots_json: serde_json::json!({}),
            head_snapshots_json: serde_json::json!({}),
            bundle_sha256: "abc".into(),
            git_repo_id: None,
            git_ref: None,
            git_commit_sha: None,
            diff_summary_json: serde_json::json!({}),
            blast_radius_json: serde_json::json!({}),
            approvals_json: serde_json::json!([]),
            expires_at: None,
            created_at: now.clone(),
            updated_at: now,
            merged_at: None,
        };
        db.upsert_pull_request(&pr).unwrap();

        let err = approve_pr(&db, "pr-indep-1", "alice").unwrap_err();
        assert!(matches!(err, IceAgeError::Forbidden(_)), "err={err:?}");

        let ok = approve_pr(&db, "pr-indep-1", "bob").unwrap();
        assert_eq!(approver_names(&ok.approvals_json), vec!["bob"]);
        let detail = parse_approvals(&ok.approvals_json);
        assert!(
            detail[0].approved_at.is_some(),
            "approval records when it was given"
        );
    }

    #[tokio::test]
    async fn approve_pr_keeps_blocked_status_when_historical_signer_blocked() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        crate::guardrails::upsert_guardrail(
            &db,
            crate::guardrails::UpsertGuardrailRequest {
                scope: "global".into(),
                require_signed_bundle: true,
                require_active_signer: true,
                require_gates_pass: true,
                schema_change_policy: "require_approval".into(),
                max_row_delta_percent: None,
                require_git_clean: false,
                max_branch_age_hours: 24,
                require_approvals: 0,
                require_independent_approver: false,
                require_human_approvals: 0,
            },
        )
        .unwrap();

        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        let mut kr = Keyring::default();
        let (old_k, old_priv_hex) = kr.generate_key("ci-old", "eng").unwrap();
        let old_sk = signing_key_from_hex(&old_priv_hex).unwrap();
        kr.rotate_key(&old_k.key_id, "ci-new", "eng").unwrap();

        let schema = Arc::new(ArrowSchema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("val", DataType::Int64, false),
        ]));
        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(Int64Array::from(vec![10])),
            ],
        )
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("main"),
            &[batch.clone()],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "mart.orders_out",
            Some("main"),
            &[batch],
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

        let b = make_python_bundle("2.0.0", "mart.orders_out", 2, false);
        let p = sign_bundle(&b, &old_sk).unwrap();
        let details = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Signed by HISTORICAL_VERIFY_ONLY key".into(),
                description: "".into(),
                author: "alice".into(),
                payload: b.pack().unwrap(),
                signed_props: p,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
                pins_override: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(details.pr.status, PR_CHECKS_FAILING);

        let after_approve = approve_pr(&db, &details.pr.id, "reviewer1").unwrap();
        assert_eq!(after_approve.status, PR_CHECKS_FAILING);
        let summary: PrDiffSummary =
            serde_json::from_value(after_approve.diff_summary_json).unwrap();
        let report = summary.guardrails.unwrap();
        assert!(!report.passed);
        assert!(report
            .violations
            .iter()
            .any(|v| v.rule == "require_active_signer"));
    }

    #[tokio::test]
    async fn merge_pr_preserves_branch_on_post_merge_failure_and_recheck_updates_head_snapshots() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        use crate::hooks::UpsertHookRequest;
        use axum::http::StatusCode;
        use axum::routing::post;
        use axum::Router;
        use tokio::net::TcpListener;

        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();

        let schema = Arc::new(ArrowSchema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("val", DataType::Int64, false),
        ]));
        let batch1 = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(Int64Array::from(vec![10])),
            ],
        )
        .unwrap();
        let batch2 = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1, 2])),
                Arc::new(Int64Array::from(vec![10, 20])),
            ],
        )
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("main"),
            &[batch1],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let base_snap = write_arrow_snapshot(
            &rest,
            &router,
            "mart.orders_out",
            Some("main"),
            &[batch2.clone()],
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

        let b = make_python_bundle("2.0.0", "mart.orders_out", 2, false);
        let p = sign_bundle(&b, &sk).unwrap();
        let details = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Post-merge rollback preserves branch".into(),
                description: "".into(),
                author: "alice".into(),
                payload: b.pack().unwrap(),
                signed_props: p,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
                pins_override: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(details.pr.status, "READY");
        let old_head_snaps: BTreeMap<String, i64> =
            serde_json::from_value(details.pr.head_snapshots_json.clone()).unwrap();

        // Add new input data and run recheck_pr -> rebuilds branch, updating head_snapshots_json & head_rows
        write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("main"),
            &[batch2],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let rechecked = recheck_pr(&ctx, &details.pr.id).await.unwrap();
        let new_head_snaps: BTreeMap<String, i64> =
            serde_json::from_value(rechecked.pr.head_snapshots_json.clone()).unwrap();
        assert_ne!(
            new_head_snaps["mart.orders_out"],
            old_head_snaps["mart.orders_out"]
        );
        assert_eq!(rechecked.diff_summary.head_rows["mart.orders_out"], 2);

        // Register failing critical post-merge hook
        let app = Router::new().route(
            "/fail",
            post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom") }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        hooks
            .upsert_hook(UpsertHookRequest {
                id: None,
                name: "fail-post-merge".into(),
                point: "post-merge".into(),
                scope: "global".into(),
                kind: "http".into(),
                command_or_ref: format!("http://{addr}/fail"),
                critical: true,
                enabled: true,
                timeout_sec: 5,
            })
            .unwrap();

        let err = merge_pr(&ctx, &details.pr.id).await.unwrap_err();
        assert!(matches!(
            err,
            IceAgeError::HookFailed {
                auto_rolled_back: true,
                ..
            }
        ));

        // Main rolled back to base_snap, held, AND ephemeral branch preserved for inspection
        let meta = rest
            .load_table_fqn("mart.orders_out")
            .await
            .unwrap()
            .metadata;
        assert_eq!(meta.current_snapshot().unwrap().snapshot_id, base_snap);
        assert!(meta.is_held());
        assert!(meta.refs.contains_key(&details.pr.branch_name));
    }

    fn make_filter_bundle(version: &str, target: &str, skip_id: Option<i64>) -> Bundle {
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
        let skip = skip_id
            .map(|i| i.to_string())
            .unwrap_or_else(|| "None".into());
        let script = format!(
            "import json, os, sys\nwith open(os.path.join(os.environ['IN_DIR'], 'src.jsonl')) as f:\n    for line in f:\n        r = json.loads(line)\n        if r['id'] == {skip}:\n            continue\n        sys.stdout.write(json.dumps({{'id': r['id'], 'val': r['val']}}) + '\\n')\n"
        );
        files.insert("run.py".into(), script.into_bytes());
        Bundle::new(files).unwrap()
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

    /// Inputs gained a row after main was built. The PR's row diff must count only the effect of
    /// the code change (one filtered row), not the new input row.
    #[tokio::test]
    async fn pr_row_diff_rebuilds_main_on_the_same_inputs() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();

        let in1 = write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("main"),
            &[id_val_batch(&[1, 2])],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let b1 = make_filter_bundle("1.0.0", "mart.orders_out", None);
        let p1 = sign_bundle(&b1, &sk).unwrap();
        let main_snap = write_arrow_snapshot(
            &rest,
            &router,
            "mart.orders_out",
            Some("main"),
            &[id_val_batch(&[1, 2])],
            p1.clone(),
        )
        .await
        .unwrap();
        let mut blob = p1.clone();
        blob.insert("inputs".into(), serde_json::json!({"src": in1}).to_string());
        attach_code(
            &rest,
            &router,
            "mart.orders_out",
            main_snap,
            b1.pack().unwrap(),
            blob,
        )
        .await
        .unwrap();
        // The input moves on after main was built.
        let in2 = write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("main"),
            &[id_val_batch(&[1, 2, 3])],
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
        let b2 = make_filter_bundle("2.0.0", "mart.orders_out", Some(2));
        let p2 = sign_bundle(&b2, &sk).unwrap();
        let details = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Drop order 2".into(),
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
                pins_override: None,
            },
        )
        .await
        .unwrap();

        let t = "mart.orders_out";
        let cmp = &details.diff_summary.comparison[t];
        assert_eq!(cmp.mode, "control_rebuild", "{cmp:?}");
        assert_eq!(cmp.candidate_inputs.get("src"), Some(&in2));
        assert_eq!(
            cmp.main_inputs.as_ref().and_then(|m| m.get("src")),
            Some(&in1)
        );
        let rd = &details.diff_summary.row_diffs[t];
        assert_eq!(
            rd.symmetric_diff_count, 1,
            "only the filtered row counts; the new input row does not: {rd:?}"
        );
        assert_eq!(details.diff_summary.base_rows[t], 3, "control rows");
        assert_eq!(details.diff_summary.head_rows[t], 2);

        let tbl = rest.load_table_fqn(t).await.unwrap();
        assert!(
            !tbl.metadata.refs.keys().any(|r| r.starts_with("ctl_")),
            "control branch is dropped: {:?}",
            tbl.metadata.refs.keys().collect::<Vec<_>>()
        );
        assert_eq!(
            tbl.metadata.current_snapshot().unwrap().snapshot_id,
            main_snap
        );
        let head = details.pr.head_snapshots_json[t].as_i64().unwrap();
        let head_snap = tbl
            .metadata
            .snapshots
            .iter()
            .find(|s| s.snapshot_id == head)
            .unwrap();
        let pins: BTreeMap<String, i64> = serde_json::from_str(
            head_snap
                .summary
                .additional_properties
                .get(iceage_storage::iceberg::SUMMARY_INPUTS)
                .expect("table-code.inputs written to the snapshot summary"),
        )
        .unwrap();
        assert_eq!(pins.get("src"), Some(&in2));
    }

    /// Iceberg keeps one current schema per table. Writing a wider schema to a PR branch must not
    /// make main's later snapshots look wider, and merging the branch makes its schema current.
    #[tokio::test]
    async fn branch_writes_keep_main_snapshots_on_mains_schema() {
        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);
        let t = "mart.orders_out";
        let narrow = id_val_batch(&[1, 2]);
        let wide = {
            let schema = Arc::new(ArrowSchema::new(vec![
                Field::new("id", DataType::Int64, false),
                Field::new("val", DataType::Int64, false),
                Field::new("extra", DataType::Int64, true),
            ]));
            RecordBatch::try_new(
                schema,
                vec![
                    Arc::new(Int64Array::from(vec![1, 2])),
                    Arc::new(Int64Array::from(vec![10, 20])),
                    Arc::new(Int64Array::from(vec![7, 7])),
                ],
            )
            .unwrap()
        };
        let cols = |m: &iceage_storage::iceberg::TableMetadata, snap: i64| -> Vec<String> {
            m.snapshot_schema(snap)
                .unwrap()
                .fields
                .iter()
                .map(|f| f.name.clone())
                .collect()
        };

        let s1 = write_arrow_snapshot(
            &rest,
            &router,
            t,
            Some("main"),
            &[narrow.clone()],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let feat = write_arrow_snapshot(&rest, &router, t, Some("feat"), &[wide], BTreeMap::new())
            .await
            .unwrap();
        let m = rest.load_table_fqn(t).await.unwrap().metadata;
        assert_eq!(cols(&m, feat), vec!["id", "val", "extra"]);
        assert_eq!(
            m.current_schema().unwrap().fields.len(),
            2,
            "a branch write leaves the table's current schema on main's"
        );

        // A later main write (e.g. a scheduled run or hotfix) stays on the narrow schema.
        let s2 = write_arrow_snapshot(&rest, &router, t, Some("main"), &[narrow], BTreeMap::new())
            .await
            .unwrap();
        let m = rest.load_table_fqn(t).await.unwrap().metadata;
        assert_eq!(cols(&m, s1), vec!["id", "val"]);
        assert_eq!(cols(&m, s2), vec!["id", "val"]);

        // Tags are immutable: re-tagging the same snapshot is a no-op, moving it is refused.
        rest.create_tag(t, "v1", s1, None).await.unwrap();
        rest.create_tag(t, "v1", s1, None).await.unwrap();
        let err = rest.create_tag(t, "v1", s2, None).await.unwrap_err();
        assert!(matches!(err, IceAgeError::Conflict(_)), "err={err:?}");

        // Merging the branch makes its schema current, in the same commit.
        rest.fast_forward_branch(t, "feat", Some(s2)).await.unwrap();
        let m = rest.load_table_fqn(t).await.unwrap().metadata;
        assert_eq!(m.current_snapshot().unwrap().snapshot_id, feat);
        assert_eq!(m.current_schema().unwrap().fields.len(), 3);
    }

    /// main moves after a PR is opened: the PR shows OUT_OF_DATE, merge is refused with a plain
    /// message, and "Update branch" rebuilds it on the new main so it can merge.
    #[tokio::test]
    async fn out_of_date_pr_is_refused_then_merges_after_update_branch() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);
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
        let b1 = make_filter_bundle("1.0.0", t, None);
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
        let mut blob = p1.clone();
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
        let b2 = make_filter_bundle("2.0.0", t, Some(2));
        let p2 = sign_bundle(&b2, &sk).unwrap();
        let opened = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Drop order 2".into(),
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
                pins_override: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            opened.pr.status, PR_READY,
            "{:?}",
            opened.diff_summary.guardrails
        );

        // Someone else changes main (a hotfix).
        let main2 = write_arrow_snapshot(
            &rest,
            &router,
            t,
            Some("main"),
            &[id_val_batch(&[1, 2, 3, 4])],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let refreshed = refresh_out_of_date(&db, &rest, opened.pr.clone())
            .await
            .unwrap();
        assert_eq!(refreshed.status, PR_OUT_OF_DATE);

        let err = merge_pr(&ctx, &opened.pr.id).await.unwrap_err();
        let msg = err.to_string();
        assert!(matches!(err, IceAgeError::Conflict(_)), "err={err:?}");
        assert!(msg.contains("Update the branch"), "{msg}");
        assert!(
            !msg.contains("Some("),
            "no debug formatting in user messages: {msg}"
        );

        let updated = update_pr_branch(&ctx, &opened.pr.id).await.unwrap();
        assert_eq!(updated.pr.status, PR_READY);
        let base: BTreeMap<String, Option<i64>> =
            serde_json::from_value(updated.pr.base_snapshots_json.clone()).unwrap();
        assert_eq!(base[t], Some(main2), "rebuilt on top of the new main");
        assert!(updated.pr.expires_at.is_some());
        let merged = merge_pr(&ctx, &opened.pr.id).await.unwrap();
        assert_eq!(merged.status, PR_MERGED);
        assert!(merged.expires_at.is_none(), "merged PRs do not expire");
    }

    /// Two PRs opened at the same time get different numbers (reserved in the state DB) and so
    /// different branches; neither build touches the other's branch.
    #[tokio::test]
    async fn concurrent_opens_get_distinct_numbers_and_branches() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);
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
        let b1 = make_filter_bundle("1.0.0", t, None);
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
        let mut blob = p1.clone();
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
        let req = |skip: i64| {
            let b = make_filter_bundle("2.0.0", t, Some(skip));
            let p = sign_bundle(&b, &sk).unwrap();
            OpenPrRequest {
                title: format!("Drop order {skip}"),
                description: String::new(),
                author: "alice".into(),
                payload: b.pack().unwrap(),
                signed_props: p,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
                pins_override: None,
            }
        };
        let (a, b) = tokio::join!(open_pr(&ctx, req(1)), open_pr(&ctx, req(2)));
        let (a, b) = (a.unwrap(), b.unwrap());
        let mut numbers = vec![a.pr.number, b.pr.number];
        numbers.sort();
        assert_eq!(numbers, vec![1, 2]);
        assert_ne!(a.pr.branch_name, b.pr.branch_name);
        let refs = rest.load_table_fqn(t).await.unwrap().metadata.refs;
        let heads: BTreeMap<String, i64> =
            serde_json::from_value(a.pr.head_snapshots_json.clone()).unwrap();
        assert_eq!(
            refs.get(&a.pr.branch_name).map(|r| r.snapshot_id),
            heads.get(t).copied()
        );
        let heads: BTreeMap<String, i64> =
            serde_json::from_value(b.pr.head_snapshots_json.clone()).unwrap();
        assert_eq!(
            refs.get(&b.pr.branch_name).map(|r| r.snapshot_id),
            heads.get(t).copied()
        );
    }

    #[tokio::test]
    async fn generated_branch_that_already_exists_is_refused_and_kept() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);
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
        let b1 = make_filter_bundle("1.0.0", t, None);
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
        let mut blob = p1.clone();
        blob.insert("inputs".into(), serde_json::json!({"src": in1}).to_string());
        attach_code(&rest, &router, t, main1, b1.pack().unwrap(), blob)
            .await
            .unwrap();
        // A branch named like IceAge's first PR, made by someone else (or an earlier IceAge
        // install), with data on it.
        let theirs = write_arrow_snapshot(
            &rest,
            &router,
            t,
            Some("pr_1"),
            &[id_val_batch(&[7, 8])],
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
        let b2 = make_filter_bundle("2.0.0", t, Some(2));
        let p2 = sign_bundle(&b2, &sk).unwrap();
        let req = |is_ab_trial: bool| OpenPrRequest {
            title: "Drop order 2".into(),
            description: String::new(),
            author: "alice".into(),
            payload: b2.pack().unwrap(),
            signed_props: p2.clone(),
            branch_name: None,
            git_repo_id: None,
            git_ref: None,
            git_commit_sha: None,
            is_ab_trial,
            check_reproduces: false,
            lineage_override: None,
            pins_override: None,
        };
        let head = |name: &'static str| {
            let rest = &rest;
            async move {
                rest.load_table_fqn(t)
                    .await
                    .unwrap()
                    .metadata
                    .refs
                    .get(name)
                    .map(|r| r.snapshot_id)
            }
        };

        // PR #1's branch name is taken: the PR gets the next free number and their branch is
        // neither built onto nor dropped.
        let opened = open_pr(&ctx, req(false)).await.unwrap();
        assert_eq!(opened.pr.number, 2);
        assert_eq!(opened.pr.branch_name, "pr_2");
        assert_eq!(
            head("pr_1").await,
            Some(theirs),
            "their branch is untouched"
        );

        // A rebuild of PR #2 drops and rebuilds only its own branch.
        update_pr_branch(&ctx, &opened.pr.id).await.unwrap();
        assert_eq!(head("pr_1").await, Some(theirs));
        assert!(head("pr_2").await.is_some());

        // Two A/B trials of the same bundle share a try_<sha> name: the second is refused and
        // the first trial's branch is kept.
        let first = open_pr(&ctx, req(true)).await.unwrap();
        let try_head = rest
            .load_table_fqn(t)
            .await
            .unwrap()
            .metadata
            .refs
            .get(&first.pr.branch_name)
            .map(|r| r.snapshot_id);
        assert!(try_head.is_some());
        let err = open_pr(&ctx, req(true)).await.unwrap_err();
        assert!(matches!(err, IceAgeError::Conflict(_)), "{err:?}");
        assert!(err.to_string().contains("already exists"), "{err}");
        let after = rest
            .load_table_fqn(t)
            .await
            .unwrap()
            .metadata
            .refs
            .get(&first.pr.branch_name)
            .map(|r| r.snapshot_id);
        assert_eq!(after, try_head);
    }

    /// M4: a statistics file only marks a snapshot as IceAge's when it holds IceAge's code blob.
    /// Other engines write Puffin statistics too (Trino ANALYZE, Spark compute_table_stats), and
    /// a Sail-written IceAge snapshot may carry code but no summary keys.
    #[tokio::test]
    async fn revert_plan_counts_a_stats_file_as_iceage_only_if_it_holds_code() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone());
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let kr = Keyring::default();
        let t = "mart.stats_mix";
        let write = |rows: &'static [i64]| {
            let (rest, router) = (&rest, &router);
            async move {
                write_arrow_snapshot(
                    rest,
                    router,
                    t,
                    Some("main"),
                    &[id_val_batch(rows)],
                    BTreeMap::new(),
                )
                .await
                .unwrap()
            }
        };

        let base = write(&[1]).await;
        // IceAge snapshot written without summary keys (as through Sail), code in Puffin.
        let iceage = write(&[1, 2]).await;
        let bundle = make_filter_bundle("1.0.0", t, None);
        attach_code(
            &rest,
            &router,
            t,
            iceage,
            bundle.pack().unwrap(),
            BTreeMap::new(),
        )
        .await
        .unwrap();
        // Another engine's commit, with a theta sketch statistics file of its own.
        let foreign = write(&[1, 2, 3]).await;
        let meta = rest.load_table_fqn(t).await.unwrap().metadata;
        let seq = meta.snapshot_by_id(foreign).unwrap().sequence_number;
        let theta = iceage_core::puffin::Blob {
            blob_type: "apache-datasketches-theta-v1".into(),
            snapshot_id: foreign,
            sequence_number: seq,
            payload: vec![7u8; 16],
            fields: vec![1],
            codec: None,
            properties: BTreeMap::from([("ndv".to_string(), "3".to_string())]),
        };
        let (bytes, footer) =
            iceage_core::puffin::write(std::slice::from_ref(&theta), "other-engine").unwrap();
        let path = format!(
            "{}/metadata/{foreign}-theta.stats",
            meta.location.trim_end_matches('/')
        );
        router.put_bytes(&path, bytes.clone()).await.unwrap();
        let stats = iceage_core::puffin::build_statistics_file_metadata(
            foreign,
            path,
            bytes.len(),
            footer,
            &[theta],
        );
        rest.set_statistics(t, &stats).await.unwrap();

        let meta = rest.load_table_fqn(t).await.unwrap().metadata;
        assert!(meta.statistics_for(foreign).is_some());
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
        assert!(is_iceage_snapshot(&router, &meta, iceage).await);
        assert!(!is_iceage_snapshot(&router, &meta, foreign).await);
        let plan = plan_revert(&ctx, t, &meta, Some(base)).await.unwrap();
        assert_eq!(plan.discarded_snapshots, vec![foreign, iceage]);
        assert_eq!(plan.foreign_snapshots, vec![foreign]);
        // Without a snapshot, the fallback target is the previous IceAge-written snapshot, so
        // the foreign one (stats and all) is not mistaken for it.
        assert_eq!(
            find_prior_code_snapshot(&router, &meta, foreign)
                .await
                .unwrap(),
            PriorSnapshot {
                snapshot_id: iceage,
                commits_back: 1,
                iceage_written: true,
            }
        );
        let (target, why) = default_revert_target(&ctx, t, &meta).await.unwrap();
        assert_eq!(target, iceage);
        assert!(why.contains("(1 commit back)"), "{why}");
        // N1: with no earlier IceAge snapshot, the fallback is the parent and is not called
        // IceAge-written.
        assert_eq!(
            find_prior_code_snapshot(&router, &meta, iceage)
                .await
                .unwrap(),
            PriorSnapshot {
                snapshot_id: base,
                commits_back: 1,
                iceage_written: false,
            }
        );
    }

    // ---------------------------------------------------------------------------------------
    // Review (review/server-cicd): fixtures and tests for PR state races and merge gating.
    // Tests named `bug_*` reproduce a defect and are ignored so the suite stays green.
    // ---------------------------------------------------------------------------------------

    struct ReviewFx {
        db: Arc<StateDb>,
        alerts: AlertEngine,
        hooks: HookEngine,
        workflows: WorkflowEngine,
        rest: IcebergRestClient,
        router: StorageRouter,
        kr: Keyring,
        sk: ed25519_dalek::SigningKey,
    }

    const REVIEW_T: &str = "mart.orders_out";

    impl ReviewFx {
        /// `raw.orders` and `mart.orders_out` on main, the target carrying signed code v1.
        async fn new() -> Option<Self> {
            if !iceage_exec::polyglot::available_runtimes().await.python {
                return None;
            }
            let db = Arc::new(StateDb::open_in_memory().unwrap());
            let (rest_url, _st) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
            let mut kr = Keyring::default();
            let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
            let fx = Self {
                alerts: AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]),
                hooks: HookEngine::new(db.clone()),
                workflows: WorkflowEngine::new(db.clone()),
                db,
                rest: IcebergRestClient::new(&rest_url, "none", serde_json::json!({})),
                router: StorageRouter::default()
                    .with_memory_store("s3://othersite/", Arc::new(InMemory::new())),
                kr,
                sk: signing_key_from_hex(&priv_hex).unwrap(),
            };
            let in1 = write_arrow_snapshot(
                &fx.rest,
                &fx.router,
                "raw.orders",
                Some("main"),
                &[id_val_batch(&[1, 2, 3])],
                BTreeMap::new(),
            )
            .await
            .unwrap();
            let b1 = make_filter_bundle("1.0.0", REVIEW_T, None);
            let p1 = sign_bundle(&b1, &fx.sk).unwrap();
            let main1 = write_arrow_snapshot(
                &fx.rest,
                &fx.router,
                REVIEW_T,
                Some("main"),
                &[id_val_batch(&[1, 2, 3])],
                p1.clone(),
            )
            .await
            .unwrap();
            let mut blob = p1;
            blob.insert("inputs".into(), serde_json::json!({"src": in1}).to_string());
            attach_code(
                &fx.rest,
                &fx.router,
                REVIEW_T,
                main1,
                b1.pack().unwrap(),
                blob,
            )
            .await
            .unwrap();
            Some(fx)
        }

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

        /// Opens a PR whose code drops order 2.
        async fn open(&self) -> PrDetails {
            let b2 = make_filter_bundle("2.0.0", REVIEW_T, Some(2));
            let p2 = sign_bundle(&b2, &self.sk).unwrap();
            open_pr(
                &self.ctx(),
                OpenPrRequest {
                    title: "Drop order 2".into(),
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
                    pins_override: None,
                },
            )
            .await
            .unwrap()
        }

        async fn main_of(&self, fqn: &str) -> Option<i64> {
            self.rest
                .load_table_fqn(fqn)
                .await
                .unwrap()
                .metadata
                .current_snapshot()
                .map(|s| s.snapshot_id)
        }
    }

    /// A read of the PR list (`GET /api/prs`, `GET /api/prs/{id}`) calls `refresh_out_of_date`
    /// with the row it read before awaiting the catalog. If a merge finishes in that window, the
    /// refresh writes its stale copy back: the MERGED PR becomes OUT_OF_DATE, `merged_at` is
    /// cleared, and after "Update branch" the same PR merges a second time.
    #[tokio::test]
    async fn bug_pr_read_refresh_reopens_merged_pr() {
        let Some(fx) = ReviewFx::new().await else {
            return;
        };
        let opened = fx.open().await;
        assert_eq!(opened.pr.status, PR_READY);
        // The GET handler has read the row and is awaiting the catalog...
        let read_by_get = fx.db.get_pull_request(&opened.pr.id).unwrap().unwrap();
        // ...while the merge completes.
        let merged = merge_pr(&fx.ctx(), &opened.pr.id).await.unwrap();
        assert_eq!(merged.status, PR_MERGED);
        let main_after_merge = fx.main_of(REVIEW_T).await;
        // The GET finishes with its stale copy.
        let _ = refresh_out_of_date(&fx.db, &fx.rest, read_by_get)
            .await
            .unwrap();
        let stored = fx.db.get_pull_request(&opened.pr.id).unwrap().unwrap();
        assert_eq!(
            stored.status, PR_MERGED,
            "a read-path refresh overwrote a merged PR (now {}, merged_at {:?})",
            stored.status, stored.merged_at
        );
        // Consequence when the above holds: the PR can be rebuilt and merged again.
        let again = update_pr_branch(&fx.ctx(), &opened.pr.id).await;
        assert!(again.is_err(), "a merged PR must not be rebuilt");
        assert_eq!(fx.main_of(REVIEW_T).await, main_after_merge);
    }

    /// `update_pr_branch` checks that the PR is open, drops its branch, and only then waits for
    /// the table lock (inside `build_and_evaluate`). Unlike `merge_pr` it does not re-read the PR
    /// once the lock is held, so a merge that finishes while it waits is overwritten: the PR is
    /// stored as open again with its approvals.
    #[tokio::test]
    async fn bug_update_branch_overwrites_pr_merged_while_it_waited() {
        let Some(fx) = ReviewFx::new().await else {
            return;
        };
        let opened = fx.open().await;
        let branch = opened.pr.branch_name.clone();
        // Someone holds the table (as a merge does).
        let guard =
            crate::table_lock::lock_tables(fx.rest.base_url(), &[REVIEW_T.to_string()]).await;
        let id = opened.pr.id.clone();
        let update = async {
            let ctx = fx.ctx();
            update_pr_branch(&ctx, &id).await
        };
        let finish_merge = async {
            // Wait until the update has read the PR and dropped its branch (it is now blocked
            // on the lock), then record the merge that the lock holder completed.
            for _ in 0..200 {
                let refs = fx
                    .rest
                    .load_table_fqn(REVIEW_T)
                    .await
                    .unwrap()
                    .metadata
                    .refs
                    .clone();
                if !refs.contains_key(&branch) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            let mut pr = fx.db.get_pull_request(&id).unwrap().unwrap();
            pr.status = PR_MERGED.to_string();
            pr.merged_at = Some(Utc::now().to_rfc3339());
            fx.db.upsert_pull_request(&pr).unwrap();
            drop(guard);
        };
        let (res, ()) = tokio::join!(update, finish_merge);
        let stored = fx.db.get_pull_request(&opened.pr.id).unwrap().unwrap();
        assert_eq!(
            stored.status,
            PR_MERGED,
            "update_pr_branch reopened a PR merged while it waited (result ok={})",
            res.is_ok()
        );
    }

    /// `approve_pr` and `close_pr` read the PR, then write it back whole. If a merge finishes in
    /// between, they must report a conflict and leave MERGED alone.
    #[tokio::test]
    async fn fixes_approve_and_close_do_not_overwrite_merged() {
        let Some(fx) = ReviewFx::new().await else {
            return;
        };
        let opened = fx.open().await;
        let stale = fx.db.get_pull_request(&opened.pr.id).unwrap().unwrap();
        merge_pr(&fx.ctx(), &opened.pr.id).await.unwrap();
        // A direct stale write is refused by the compare-and-set.
        let mut later = stale.clone();
        later.status = PR_CLOSED.to_string();
        assert!(!fx
            .db
            .update_pull_request_if(&later, &stale.status, &stale.updated_at)
            .unwrap());
        // The public entry points see MERGED and refuse.
        assert!(approve_pr(&fx.db, &opened.pr.id, "bob").is_err());
        assert!(close_pr(&fx.ctx(), &opened.pr.id, false).await.is_err());
        let stored = fx.db.get_pull_request(&opened.pr.id).unwrap().unwrap();
        assert_eq!(stored.status, PR_MERGED);
        assert!(stored.merged_at.is_some());
    }

    #[tokio::test]
    async fn fixes_close_refuses_already_closed_pr() {
        let Some(fx) = ReviewFx::new().await else {
            return;
        };
        let opened = fx.open().await;
        close_pr(&fx.ctx(), &opened.pr.id, false).await.unwrap();
        assert!(close_pr(&fx.ctx(), &opened.pr.id, false).await.is_err());
        assert!(close_pr(&fx.ctx(), &opened.pr.id, true).await.is_err());
        let stored = fx.db.get_pull_request(&opened.pr.id).unwrap().unwrap();
        assert_eq!(stored.status, PR_CLOSED);
    }

    /// A `pull_request` workflow failed, so the PR is CHECKS_FAILING, yet `merge_pr` only checks
    /// that the status is "open" and re-evaluates guardrails (which do not include workflow
    /// results). The failing CI run does not block the merge.
    #[tokio::test]
    async fn bug_merge_ignores_failed_pr_workflow() {
        let Some(fx) = ReviewFx::new().await else {
            return;
        };
        // A required CI workflow whose plugin step cannot run (no plugin executor): it fails.
        fx.workflows
            .upsert_workflow_yaml(
                "name: required-ci\non:\n  pull_request: {}\njobs:\n  ci:\n    steps:\n      - name: lint\n        uses: plugin/linter/check\n",
                Some(".iceage/workflows/ci.yaml"),
                true,
            )
            .unwrap();
        let opened = fx.open().await;
        let summary: PrDiffSummary =
            serde_json::from_value(opened.pr.diff_summary_json.clone()).unwrap();
        assert!(
            !summary.workflows_passed,
            "precondition: the workflow failed"
        );
        assert_eq!(opened.pr.status, PR_CHECKS_FAILING);
        let res = merge_pr(&fx.ctx(), &opened.pr.id).await;
        assert!(
            res.is_err(),
            "a PR whose CI workflow failed was merged: status {:?}",
            res.map(|p| p.status)
        );
    }

    /// A `pull_request` workflow run that has not finished blocks the merge, with its own message.
    #[tokio::test]
    async fn fixes_merge_blocks_on_running_workflow() {
        let Some(fx) = ReviewFx::new().await else {
            return;
        };
        let opened = fx.open().await;
        let wf = fx
            .workflows
            .upsert_workflow_yaml(
                "name: slow-ci\non:\n  pull_request: {}\njobs:\n  ci:\n    steps: []\n",
                None,
                true,
            )
            .unwrap();
        fx.db
            .upsert_workflow_run(&iceage_storage::db::WorkflowRunRecord {
                id: "run-slow".into(),
                workflow_id: wf.id.clone(),
                trigger_type: "pull_request".into(),
                trigger_ref: Some(opened.pr.branch_name.clone()),
                pr_id: Some(opened.pr.id.clone()),
                status: "RUNNING".into(),
                started_at: Utc::now().to_rfc3339(),
                finished_at: None,
                summary_json: serde_json::json!({ "workflow_name": "slow-ci" }),
            })
            .unwrap();
        let err = merge_pr(&fx.ctx(), &opened.pr.id).await.unwrap_err();
        assert!(matches!(err, IceAgeError::Conflict(_)), "{err}");
        let msg = err.to_string();
        assert!(
            msg.contains("still running") && msg.contains("slow-ci"),
            "{msg}"
        );
        let stored = fx.db.get_pull_request(&opened.pr.id).unwrap().unwrap();
        assert!(is_open_status(&stored.status));
    }

    /// With no `pull_request` workflows configured, merging works as before.
    #[tokio::test]
    async fn fixes_merge_without_workflows_still_works() {
        let Some(fx) = ReviewFx::new().await else {
            return;
        };
        // The state DB seeds a default workflow; turn every workflow off.
        for wf in fx.workflows.list_workflows().unwrap() {
            fx.workflows
                .upsert_workflow_yaml(&wf.definition_yaml, None, false)
                .unwrap();
        }
        let opened = fx.open().await;
        assert!(fx
            .db
            .list_workflow_runs(Some(&opened.pr.id))
            .unwrap()
            .is_empty());
        let merged = merge_pr(&fx.ctx(), &opened.pr.id).await.unwrap();
        assert_eq!(merged.status, PR_MERGED);
    }

    /// Merging a fix for a target whose scheduled build is failing marks it for an immediate
    /// rebuild; merging into a healthy table marks nothing.
    #[tokio::test]
    async fn merge_marks_a_failing_target_for_rerun_after_fix() {
        let Some(fx) = ReviewFx::new().await else {
            return;
        };
        for wf in fx.workflows.list_workflows().unwrap() {
            fx.workflows
                .upsert_workflow_yaml(&wf.definition_yaml, None, false)
                .unwrap();
        }
        let ctx = fx.ctx();
        let targets = vec![REVIEW_T.to_string()];
        let opened = fx.open().await;
        crate::scheduler::record_build_failure(
            &ctx,
            &crate::job_state::build_job(ctx.catalog_id, REVIEW_T),
            &targets,
            "schedule_due",
            "boom",
        );
        assert!(!crate::scheduler::fix_merge_marked(&ctx, &targets));
        merge_pr(&ctx, &opened.pr.id).await.unwrap();
        assert!(crate::scheduler::fix_merge_marked(&ctx, &targets));
    }

    #[tokio::test]
    async fn merge_into_a_healthy_target_marks_no_rerun() {
        let Some(fx) = ReviewFx::new().await else {
            return;
        };
        for wf in fx.workflows.list_workflows().unwrap() {
            fx.workflows
                .upsert_workflow_yaml(&wf.definition_yaml, None, false)
                .unwrap();
        }
        let ctx = fx.ctx();
        let opened = fx.open().await;
        merge_pr(&ctx, &opened.pr.id).await.unwrap();
        assert!(!crate::scheduler::fix_merge_marked(
            &ctx,
            &[REVIEW_T.to_string()]
        ));
    }

    /// A hold set by the scheduler's schema gate is lifted when a reviewed PR merges into the
    /// table: hold and reason are removed, the drift alert is resolved, and the scheduler builds
    /// the table again.
    #[tokio::test]
    async fn merge_releases_a_schema_gate_hold_and_resolves_its_alert() {
        use crate::alerts::{AlertCategory, AlertSeverity, NewAlert};
        let Some(fx) = ReviewFx::new().await else {
            return;
        };
        for wf in fx.workflows.list_workflows().unwrap() {
            fx.workflows
                .upsert_workflow_yaml(&wf.definition_yaml, None, false)
                .unwrap();
        }
        let ctx = fx.ctx();
        let opened = fx.open().await;
        fx.rest
            .set_properties(
                REVIEW_T,
                BTreeMap::from([
                    (HOLD_PROPERTY.to_string(), "true".to_string()),
                    (
                        crate::scheduler::HOLD_REASON_PROPERTY.to_string(),
                        crate::scheduler::HOLD_REASON_SCHEMA_CHANGE.to_string(),
                    ),
                ]),
            )
            .await
            .unwrap();
        fx.alerts
            .emit(
                NewAlert {
                    severity: AlertSeverity::Warning,
                    category: AlertCategory::Drift,
                    catalog_id: Some(ctx.catalog_id.to_string()),
                    asset_fqn: Some(REVIEW_T.to_string()),
                    title: "Scheduled rebuild blocked: schema change".into(),
                    message: "x".into(),
                    details_json: serde_json::json!({}),
                }
                .with_dedup_key(crate::scheduler::schema_gate_dedup_key(REVIEW_T)),
            )
            .unwrap();

        merge_pr(&ctx, &opened.pr.id).await.unwrap();
        let meta = fx.rest.load_table_fqn(REVIEW_T).await.unwrap().metadata;
        assert!(!meta.is_held());
        assert!(!meta
            .properties
            .contains_key(crate::scheduler::HOLD_REASON_PROPERTY));
        assert!(fx.alerts.list_alerts(Some("OPEN")).unwrap().is_empty());
        assert_eq!(fx.alerts.list_alerts(Some("RESOLVED")).unwrap().len(), 1);

        // The test bundle has no schedule of its own, so force the tick; the point is that the
        // table is no longer skipped as held.
        let r = crate::scheduler::tick_schedules(&ctx, Some(&["mart".to_string()]), true, None)
            .await
            .unwrap();
        assert!(r.skipped_held.is_empty(), "{r:?}");
        assert_eq!(r.triggered_bundles.len() + r.unchanged.len(), 1, "{r:?}");
    }

    /// Holds that are not the schema gate's (post-merge check, revert, manual) survive a merge.
    #[tokio::test]
    async fn merge_keeps_holds_that_are_not_schema_gate_holds() {
        let Some(fx) = ReviewFx::new().await else {
            return;
        };
        for wf in fx.workflows.list_workflows().unwrap() {
            fx.workflows
                .upsert_workflow_yaml(&wf.definition_yaml, None, false)
                .unwrap();
        }
        let ctx = fx.ctx();
        let opened = fx.open().await;
        fx.rest
            .set_properties(
                REVIEW_T,
                BTreeMap::from([(HOLD_PROPERTY.to_string(), "true".to_string())]),
            )
            .await
            .unwrap();
        merge_pr(&ctx, &opened.pr.id).await.unwrap();
        let meta = fx.rest.load_table_fqn(REVIEW_T).await.unwrap().metadata;
        assert!(meta.is_held(), "a plain hold is not released by a merge");
    }

    /// The branch-age guardrail says "rebase/recheck required", and `update_pr_branch` rebuilds
    /// the branch and extends `expires_at`, but `merge_pr` (and `approve_pr`) measure the age from
    /// `pr.created_at`, which an update never changes. A PR older than `max_branch_age_hours`
    /// (24h by default) can never merge, even right after "Update branch" reported READY.
    #[tokio::test]
    async fn bug_branch_age_not_reset_by_update_branch() {
        let Some(fx) = ReviewFx::new().await else {
            return;
        };
        let opened = fx.open().await;
        // The same PR, opened 30 hours ago (`upsert_pull_request` keeps `created_at` on
        // conflict, so the aged copy is stored under its own id; it owns the same branch).
        let mut aged = opened.pr.clone();
        aged.id = "pr-aged".into();
        aged.number = 999;
        aged.created_at = (Utc::now() - Duration::hours(30)).to_rfc3339();
        fx.db.upsert_pull_request(&aged).unwrap();
        let updated = update_pr_branch(&fx.ctx(), &aged.id).await.unwrap();
        assert_eq!(
            updated.pr.status, PR_READY,
            "update-branch reports the PR ready"
        );
        let res = merge_pr(&fx.ctx(), &aged.id).await;
        assert!(
            res.is_ok(),
            "freshly rebuilt branch refused for age: {:?}",
            res.err().map(|e| e.to_string())
        );
    }

    /// Rows stored before `branch_built_at` existed fall back to `created_at`; newer rows use the
    /// build time, so an old PR whose branch was just rebuilt is not "too old".
    #[test]
    fn fixes_old_rows_without_build_time_fall_back_to_created_at() {
        let created = Utc::now() - Duration::hours(30);
        let built = Utc::now() - Duration::hours(1);
        let mut pr = PullRequestRecord {
            id: "pr-age".into(),
            number: 1,
            title: "t".into(),
            description: "".into(),
            catalog_id: "site-a".into(),
            author: "alice".into(),
            status: PR_READY.into(),
            branch_name: "pr_1".into(),
            targets_json: serde_json::json!([]),
            base_snapshots_json: serde_json::json!({}),
            head_snapshots_json: serde_json::json!({}),
            bundle_sha256: "abc".into(),
            git_repo_id: None,
            git_ref: None,
            git_commit_sha: None,
            diff_summary_json: serde_json::json!({}),
            blast_radius_json: serde_json::json!({}),
            approvals_json: serde_json::json!([]),
            expires_at: None,
            created_at: created.to_rfc3339(),
            updated_at: created.to_rfc3339(),
            merged_at: None,
        };
        let parse = |s: &str| DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc);
        assert_eq!(branch_age_reference(&pr), parse(&created.to_rfc3339()));
        pr.diff_summary_json = serde_json::json!({ "branch_built_at": built.to_rfc3339() });
        assert_eq!(branch_age_reference(&pr), parse(&built.to_rfc3339()));
        pr.diff_summary_json = serde_json::json!({ "branch_built_at": null });
        assert_eq!(branch_age_reference(&pr), parse(&created.to_rfc3339()));
    }

    /// Approval state machine on stored records (no catalog needed): every terminal state
    /// refuses an approval and leaves the row alone; every open state accepts one; approving
    /// twice does not add a second approval; self-approval is refused whatever the case or
    /// surrounding spaces when the policy requires an independent approver.
    #[test]
    fn approval_state_machine_on_stored_prs() {
        let db = StateDb::open_in_memory().unwrap();
        crate::guardrails::upsert_guardrail(
            &db,
            crate::guardrails::UpsertGuardrailRequest {
                scope: "global".into(),
                require_signed_bundle: true,
                require_active_signer: false,
                require_gates_pass: true,
                schema_change_policy: "allow".into(),
                max_row_delta_percent: None,
                require_git_clean: false,
                max_branch_age_hours: 24,
                require_approvals: 1,
                require_independent_approver: true,
                require_human_approvals: 0,
            },
        )
        .unwrap();
        let now = Utc::now().to_rfc3339();
        let record = |n: i64, status: &str| PullRequestRecord {
            id: format!("pr-sm-{n}"),
            number: n,
            title: "t".into(),
            description: "".into(),
            catalog_id: "site-a".into(),
            author: "alice".into(),
            status: status.into(),
            branch_name: format!("pr_{n}"),
            targets_json: serde_json::json!(["mart.revenue"]),
            base_snapshots_json: serde_json::json!({}),
            head_snapshots_json: serde_json::json!({}),
            bundle_sha256: "abc".into(),
            git_repo_id: None,
            git_ref: None,
            git_commit_sha: None,
            diff_summary_json: serde_json::json!({}),
            blast_radius_json: serde_json::json!({}),
            approvals_json: serde_json::json!([]),
            expires_at: None,
            created_at: now.clone(),
            updated_at: now.clone(),
            merged_at: None,
        };
        let states = [
            PR_READY,
            PR_AWAITING_REVIEW,
            PR_CHECKS_FAILING,
            PR_OUT_OF_DATE,
            PR_MERGED,
            PR_CLOSED,
            PR_REJECTED,
        ];
        for (i, status) in states.iter().enumerate() {
            let pr = record(i as i64 + 1, status);
            db.upsert_pull_request(&pr).unwrap();
            for me in ["alice", " Alice ", "ALICE"] {
                let err = approve_pr(&db, &pr.id, me).unwrap_err();
                if is_open_status(status) {
                    assert!(
                        matches!(err, IceAgeError::Forbidden(_)),
                        "{status} {me:?}: {err:?}"
                    );
                } else {
                    assert!(
                        matches!(err, IceAgeError::Conflict(_)),
                        "{status} {me:?}: {err:?}"
                    );
                }
            }
            let res = approve_pr(&db, &pr.id, "bob");
            let stored = db.get_pull_request(&pr.id).unwrap().unwrap();
            if is_open_status(status) {
                res.unwrap();
                let again = approve_pr(&db, &pr.id, " bob ").unwrap();
                assert_eq!(
                    approver_names(&again.approvals_json),
                    vec!["bob"],
                    "{status}"
                );
            } else {
                assert!(
                    matches!(res, Err(IceAgeError::Conflict(_))),
                    "{status}: {res:?}"
                );
                assert_eq!(stored.status, *status, "a refused approval changed the row");
                assert!(
                    approver_names(&stored.approvals_json).is_empty(),
                    "{status}"
                );
            }
        }
        assert!(matches!(
            approve_pr(&db, "pr-sm-1", "  "),
            Err(IceAgeError::InvalidInput(_))
        ));
        assert!(matches!(
            approve_pr(&db, "pr-missing", "bob"),
            Err(IceAgeError::NotFound(_))
        ));
    }
}
