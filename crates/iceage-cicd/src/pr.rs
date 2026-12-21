use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use iceage_core::bundle::{Bundle, GitProvenance, Manifest};
use iceage_core::keyring::{verify_bundle, KeyStatus, Keyring};
use iceage_core::plugin::PluginExecutor;
use iceage_core::security::validate_identifier;
use iceage_core::{IceAgeError, Result};
use iceage_exec::polyglot::PolyglotConfig;
use iceage_exec::runner::{execute_bundle_on_branch, BuildBranchOptions, ExecContext};
use iceage_exec::sail::{CatalogBridge, DiffPreview, SailClient};
use iceage_storage::db::{PullRequestRecord, StateDb};
use iceage_storage::iceberg::{
    find_code, IcebergRestClient, TableMetadata, HOLD_PROPERTY, SUMMARY_RUN, SUMMARY_SHA,
};
use iceage_storage::lineage::{BlastRadiusReport, LineageGraph, LineageTableInput};
use iceage_storage::routes::StorageRouter;

use crate::alerts::{AlertCategory, AlertEngine, AlertSeverity, NewAlert};
use crate::guardrails::{
    compute_schema_diff, evaluate_guardrails, resolve_guardrail, GuardrailEvalInput,
    GuardrailReport, SchemaDiff, TargetGuardrailInput,
};
use crate::hooks::{HookContext, HookEngine};
use crate::workflows::{WorkflowBundleContext, WorkflowEngine, WorkflowRunWithSteps};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeDiffEntry {
    pub file: String,
    pub unified_diff: String,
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
}

pub async fn open_pr(ctx: &CicdContext<'_>, req: OpenPrRequest) -> Result<PrDetails> {
    // 1. Verify bundle signature and unpack
    let verified = verify_bundle(&req.payload, &req.signed_props, ctx.keyring, None, false)?;
    let bundle = &verified.bundle;
    let manifest = bundle.manifest()?;
    let bundle_sha = bundle.sha256()?;
    let targets = manifest.targets();
    for t in &targets {
        validate_identifier(t, true)?;
    }

    let pr_number = ctx.db.next_pr_number()?;
    let pr_id = StateDb::new_id();
    let branch_name = if req.is_ab_trial {
        format!("try_{}", &bundle_sha[..12])
    } else if let Some(ref b) = req.branch_name {
        validate_identifier(b, false)?;
        b.clone()
    } else {
        format!("pr_{pr_number}")
    };

    // 2. Capture base snapshots, base schemas, base row counts, and base code bundle
    let mut base_snapshots: BTreeMap<String, Option<i64>> = BTreeMap::new();
    let mut base_rows: BTreeMap<String, i64> = BTreeMap::new();
    let mut base_bundles: BTreeMap<String, Bundle> = BTreeMap::new();

    for target in &targets {
        match ctx.rest.load_table_fqn(target).await {
            Ok(loaded) => {
                let snap_id = loaded.metadata.current_snapshot().map(|s| s.snapshot_id);
                base_snapshots.insert(target.clone(), snap_id);
                if let Some(sid) = snap_id {
                    if let Some(snap) = loaded.metadata.snapshot_by_id(sid) {
                        if let Some(cnt) = snap
                            .summary
                            .additional_properties
                            .get("total-records")
                            .and_then(|v| v.parse::<i64>().ok())
                        {
                            base_rows.insert(target.clone(), cnt);
                        }
                    }
                    if let Ok(Ok(code)) = find_code(ctx.router, &loaded.metadata, Some(sid)).await {
                        if let Ok(prev_bundle) = Bundle::unpack(&code.payload) {
                            base_bundles.insert(target.clone(), prev_bundle);
                        }
                    }
                }
            }
            Err(IceAgeError::NotFound(_)) => {
                base_snapshots.insert(target.clone(), None);
            }
            Err(e) => return Err(e),
        }
    }

    // 3. Run pre-build hooks
    let hook_ctx = HookContext {
        context_id: &pr_id,
        catalog_id: ctx.catalog_id,
        targets: &targets,
        branch: Some(&branch_name),
        sail: ctx.sail,
        plugins: ctx.plugins.clone(),
    };
    ctx.hooks.run_hooks("pre-build", &hook_ctx).await?;

    // 4. Build bundle on ephemeral branch (capturing gate failures rather than aborting PR creation)
    let build_opts = BuildBranchOptions {
        branch: branch_name.clone(),
        run_id: None,
        require_active_signer: false,
        polyglot: ctx.polyglot.clone(),
        fuel: None,
        fail_on_gate: false,
    };
    let build_res = execute_bundle_on_branch(
        &ExecContext {
            catalog_id: ctx.catalog_id,
            rest: ctx.rest,
            router: ctx.router,
            sail: ctx.sail,
            keyring: ctx.keyring,
            plugins: ctx.plugins.clone(),
        },
        &req.payload,
        &req.signed_props,
        None,
        &build_opts,
    )
    .await?;

    let mut head_snapshots: BTreeMap<String, i64> = BTreeMap::new();
    let mut head_rows: BTreeMap<String, i64> = BTreeMap::new();
    let mut gate_failures = Vec::new();
    for o in &build_res.outputs {
        head_snapshots.insert(o.target.clone(), o.snapshot_id);
        head_rows.insert(o.target.clone(), o.rows as i64);
        for f in &o.gate_failures {
            gate_failures.push(format!("{}: {f}", o.target));
        }
    }

    // 5. Build or use LineageGraph for blast-radius analysis
    let lineage = match &req.lineage_override {
        Some(g) => g.clone(),
        None => build_catalog_lineage(ctx.rest, ctx.router, ctx.catalog_id)
            .await
            .unwrap_or_default(),
    };

    // 6. Trigger pull_request workflows (verifies signature, runs quality gates, computes diffs & guardrails)
    let now = Utc::now();
    let mut wf_ctx = WorkflowBundleContext {
        catalog_id: ctx.catalog_id,
        branch: branch_name.clone(),
        pr_id: Some(pr_id.clone()),
        payload: &req.payload,
        signed_props: &req.signed_props,
        rest: ctx.rest,
        router: ctx.router,
        sail: ctx.sail,
        keyring: ctx.keyring,
        plugins: ctx.plugins.clone(),
        lineage: Some(&lineage),
        approvals: vec![],
        branch_created_at: now,
        precomputed_build: Some(build_res.clone()),
        base_snapshots: base_snapshots.clone(),
        base_rows: base_rows.clone(),
        polyglot: ctx.polyglot.clone(),
    };

    let (wf_runs, mut artifacts) = ctx
        .workflows
        .trigger_matching("pull_request", Some(&branch_name), &mut wf_ctx)
        .await?;

    // Ensure schema diffs, row diffs, blast radius, and guardrail report are always populated
    // even if user disabled default CI workflow.
    let bridge = CatalogBridge {
        catalog_id: ctx.catalog_id,
        rest: ctx.rest,
        router: ctx.router,
        sail: ctx.sail,
    };
    for target in &targets {
        if !artifacts.schema_diffs.contains_key(target) {
            let loaded = ctx.rest.load_table_fqn(target).await?;
            let base_snap = base_snapshots.get(target).copied().flatten();
            let base_schema = base_snap
                .and_then(|sid| loaded.metadata.snapshot_by_id(sid))
                .and_then(|s| s.schema_id)
                .and_then(|id| loaded.metadata.schemas.iter().find(|sc| sc.schema_id == id))
                .or_else(|| {
                    if base_snap.is_some() {
                        loaded.metadata.current_schema()
                    } else {
                        None
                    }
                });
            let head_schema = head_snapshots
                .get(target)
                .and_then(|sid| loaded.metadata.snapshot_by_id(*sid))
                .and_then(|s| s.schema_id)
                .and_then(|id| loaded.metadata.schemas.iter().find(|sc| sc.schema_id == id))
                .or_else(|| loaded.metadata.current_schema());
            artifacts.schema_diffs.insert(
                target.clone(),
                compute_schema_diff(base_schema, head_schema),
            );
        }
        if !artifacts.row_diffs.contains_key(target) {
            let base_snap = base_snapshots.get(target).copied().flatten();
            let rdiff = if base_snap.is_some() {
                bridge.diff_branch(target, &branch_name, 20).await?
            } else {
                DiffPreview::default()
            };
            artifacts.row_diffs.insert(target.clone(), rdiff);
        }
        if !artifacts.blast_radius.contains_key(target) {
            artifacts
                .blast_radius
                .insert(target.clone(), lineage.blast_radius(target));
        }
    }

    let guardrail_report = match artifacts.guardrail_report {
        Some(rep) => rep,
        None => {
            let t_inputs = targets
                .iter()
                .map(|t| TargetGuardrailInput {
                    target: t.clone(),
                    schema_diff: artifacts
                        .schema_diffs
                        .get(t)
                        .cloned()
                        .unwrap_or_else(SchemaDiff::none),
                    base_rows: base_rows.get(t).copied(),
                    head_rows: head_rows.get(t).copied(),
                })
                .collect();
            evaluate_guardrails(
                &ctx.db,
                &GuardrailEvalInput {
                    catalog_id: ctx.catalog_id.to_string(),
                    targets: t_inputs,
                    bundle_signed: true,
                    signer_status: Some(verified.key_status),
                    signature_error: None,
                    gates_passed: gate_failures.is_empty(),
                    gate_failures: gate_failures.clone(),
                    git_provenance: manifest.git.clone(),
                    branch_created_at: now,
                    now,
                    approvals: vec![],
                    schema_change_approved: false,
                    author: Some(req.author.clone()),
                },
            )?
        }
    };

    // 7. Compute unified code diff vs main's Puffin bundle
    let code_diffs = compute_code_diffs(&manifest, bundle, &base_bundles);

    let policy = resolve_guardrail(&ctx.db, ctx.catalog_id, &targets)?;
    let expires_at = (now + Duration::hours(policy.max_branch_age_hours.max(1))).to_rfc3339();
    let all_wf_passed = wf_runs.iter().all(|r| r.run.status == "PASSED");
    let status = if guardrail_report.passed && gate_failures.is_empty() && all_wf_passed {
        "READY"
    } else {
        "BLOCKED"
    }
    .to_string();

    let diff_summary = PrDiffSummary {
        code_diffs,
        schema_diffs: artifacts.schema_diffs,
        row_diffs: artifacts.row_diffs,
        git_provenance: manifest.git.clone(),
        gate_failures,
        guardrails: Some(guardrail_report),
        base_rows,
        head_rows,
        check_reproduces: req.check_reproduces,
    };

    let pr = PullRequestRecord {
        id: pr_id,
        number: pr_number,
        title: req.title,
        description: req.description,
        catalog_id: ctx.catalog_id.to_string(),
        author: req.author,
        status,
        branch_name,
        targets_json: serde_json::to_value(&targets)?,
        base_snapshots_json: serde_json::to_value(&base_snapshots)?,
        head_snapshots_json: serde_json::to_value(&head_snapshots)?,
        bundle_sha256: bundle_sha,
        git_repo_id: req
            .git_repo_id
            .or_else(|| manifest.git.as_ref().map(|g| g.repo_id.clone())),
        git_ref: req
            .git_ref
            .or_else(|| manifest.git.as_ref().and_then(|g| g.branch.clone())),
        git_commit_sha: req
            .git_commit_sha
            .or_else(|| manifest.git.as_ref().map(|g| g.commit_sha.clone())),
        diff_summary_json: serde_json::to_value(&diff_summary)?,
        blast_radius_json: serde_json::to_value(&artifacts.blast_radius)?,
        approvals_json: serde_json::json!([]),
        expires_at: Some(expires_at),
        created_at: now.to_rfc3339(),
        updated_at: now.to_rfc3339(),
        merged_at: None,
    };
    ctx.db.upsert_pull_request(&pr)?;

    Ok(PrDetails {
        pr,
        diff_summary,
        blast_radius: artifacts.blast_radius,
        workflow_runs: wf_runs,
    })
}

/// Build multiple A/B candidate releases on ephemeral `try_<sha12>` branches and compare each
/// against live `main`.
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
                description: format!("A/B trial candidate v{}", manifest.version),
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

pub fn approve_pr(db: &StateDb, id_or_num: &str, approver: &str) -> Result<PullRequestRecord> {
    let approver_clean = approver.trim();
    if approver_clean.is_empty() {
        return Err(IceAgeError::InvalidInput("approver cannot be empty".into()));
    }
    let mut pr = db
        .get_pull_request(id_or_num)?
        .ok_or_else(|| IceAgeError::NotFound(format!("pull request {id_or_num:?} not found")))?;
    if matches!(pr.status.as_str(), "MERGED" | "CLOSED" | "REJECTED") {
        return Err(IceAgeError::Conflict(format!(
            "cannot approve PR #{} with status {}",
            pr.number, pr.status
        )));
    }

    let targets: Vec<String> = serde_json::from_value(pr.targets_json.clone()).unwrap_or_default();
    let policy = resolve_guardrail(db, &pr.catalog_id, &targets)?;
    if policy.require_independent_approver && approver_clean.eq_ignore_ascii_case(pr.author.trim())
    {
        return Err(IceAgeError::Forbidden(format!(
            "self-approval forbidden: PR #{} author '{}' cannot approve their own PR (require_independent_approver is enabled)",
            pr.number, pr.author
        )));
    }

    let mut approvals: Vec<String> =
        serde_json::from_value(pr.approvals_json.clone()).unwrap_or_default();
    if !approvals.iter().any(|a| a == approver_clean) {
        approvals.push(approver_clean.to_string());
    }
    pr.approvals_json = serde_json::to_value(&approvals)?;
    pr.updated_at = Utc::now().to_rfc3339();

    // Re-evaluate guardrails with updated approvals
    if let Ok(mut diff_summary) =
        serde_json::from_value::<PrDiffSummary>(pr.diff_summary_json.clone())
    {
        let created_at = DateTime::parse_from_rfc3339(&pr.created_at)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let t_inputs = targets
            .iter()
            .map(|t| TargetGuardrailInput {
                target: t.clone(),
                schema_diff: diff_summary
                    .schema_diffs
                    .get(t)
                    .cloned()
                    .unwrap_or_else(SchemaDiff::none),
                base_rows: diff_summary.base_rows.get(t).copied(),
                head_rows: diff_summary.head_rows.get(t).copied(),
            })
            .collect();

        let prev_violations = diff_summary
            .guardrails
            .as_ref()
            .map(|g| g.violations.as_slice())
            .unwrap_or(&[]);

        let (bundle_signed, signer_status, signature_error) =
            infer_signer_state_from_guardrails(diff_summary.guardrails.as_ref());
        let prev_had_gate_violation = prev_violations
            .iter()
            .any(|v| v.rule == "require_gates_pass");
        let gates_passed = diff_summary.gate_failures.is_empty() && !prev_had_gate_violation;
        let schema_change_approved = approvals.iter().any(|a| !a.trim().is_empty());

        let mut report = evaluate_guardrails(
            db,
            &GuardrailEvalInput {
                catalog_id: pr.catalog_id.clone(),
                targets: t_inputs,
                bundle_signed,
                signer_status,
                signature_error,
                gates_passed,
                gate_failures: diff_summary.gate_failures.clone(),
                git_provenance: diff_summary.git_provenance.clone(),
                branch_created_at: created_at,
                now: Utc::now(),
                approvals,
                schema_change_approved,
                author: Some(pr.author.clone()),
            },
        )?;

        // Preserve any non-approval violations (e.g. signer/gate/git-clean/branch-age)
        // from the prior evaluation that cannot be cleared solely by PR approval.
        for prev_v in prev_violations {
            let is_approval_rule = matches!(
                prev_v.rule.as_str(),
                "require_approvals" | "schema_change_policy"
            );
            if !is_approval_rule
                && !report
                    .violations
                    .iter()
                    .any(|v| v.rule == prev_v.rule && v.target == prev_v.target)
            {
                report.violations.push(prev_v.clone());
            }
        }
        report.passed = report.violations.is_empty();

        pr.status = if report.passed && gates_passed {
            "READY"
        } else {
            "BLOCKED"
        }
        .to_string();
        diff_summary.guardrails = Some(report);
        pr.diff_summary_json = serde_json::to_value(&diff_summary)?;
    }

    db.upsert_pull_request(&pr)?;
    Ok(pr)
}

fn infer_signer_state_from_guardrails(
    prev_report: Option<&GuardrailReport>,
) -> (bool, Option<KeyStatus>, Option<String>) {
    let Some(rep) = prev_report else {
        return (false, None, None);
    };
    for v in &rep.violations {
        if v.rule == "require_active_signer" {
            return (true, Some(KeyStatus::HistoricalVerifyOnly), None);
        }
        if v.rule == "require_signed_bundle" {
            if v.message.contains("REVOKED") {
                return (true, Some(KeyStatus::Revoked), None);
            }
            if v.message.contains("not registered") {
                return (true, None, None);
            }
            if let Some(err) = v.message.strip_prefix("bundle signature invalid: ") {
                return (false, None, Some(err.to_string()));
            }
            return (false, None, None);
        }
    }
    (true, Some(KeyStatus::Active), None)
}

pub async fn recheck_pr(ctx: &CicdContext<'_>, id_or_num: &str) -> Result<PrDetails> {
    let mut pr = ctx
        .db
        .get_pull_request(id_or_num)?
        .ok_or_else(|| IceAgeError::NotFound(format!("pull request {id_or_num:?} not found")))?;
    if matches!(pr.status.as_str(), "MERGED" | "CLOSED" | "REJECTED") {
        return Err(IceAgeError::Conflict(format!(
            "cannot recheck PR #{} with status {}",
            pr.number, pr.status
        )));
    }

    let targets: Vec<String> = serde_json::from_value(pr.targets_json.clone())?;
    let base_snapshots: BTreeMap<String, Option<i64>> =
        serde_json::from_value(pr.base_snapshots_json.clone())?;
    let head_snapshots: BTreeMap<String, i64> =
        serde_json::from_value(pr.head_snapshots_json.clone())?;
    let approvals: Vec<String> =
        serde_json::from_value(pr.approvals_json.clone()).unwrap_or_default();
    let prev_summary: PrDiffSummary = serde_json::from_value(pr.diff_summary_json.clone())?;

    let primary = targets
        .first()
        .ok_or_else(|| IceAgeError::InvalidInput("PR has no targets".into()))?;
    let head_snap = head_snapshots
        .get(primary)
        .copied()
        .ok_or_else(|| IceAgeError::NotFound("PR missing head snapshot".into()))?;
    let loaded = ctx.rest.load_table_fqn(primary).await?;
    let code = find_code(ctx.router, &loaded.metadata, Some(head_snap))
        .await?
        .map_err(|r| IceAgeError::NotFound(r.message()))?;

    let created_at = DateTime::parse_from_rfc3339(&pr.created_at)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    let lineage = build_catalog_lineage(ctx.rest, ctx.router, ctx.catalog_id)
        .await
        .unwrap_or_default();

    let mut wf_ctx = WorkflowBundleContext {
        catalog_id: ctx.catalog_id,
        branch: pr.branch_name.clone(),
        pr_id: Some(pr.id.clone()),
        payload: &code.payload,
        signed_props: &code.properties,
        rest: ctx.rest,
        router: ctx.router,
        sail: ctx.sail,
        keyring: ctx.keyring,
        plugins: ctx.plugins.clone(),
        lineage: Some(&lineage),
        approvals: approvals.clone(),
        branch_created_at: created_at,
        precomputed_build: None,
        base_snapshots,
        base_rows: prev_summary.base_rows.clone(),
        polyglot: ctx.polyglot.clone(),
    };

    let (wf_runs, artifacts) = ctx
        .workflows
        .trigger_matching("pull_request", Some(&pr.branch_name), &mut wf_ctx)
        .await?;

    let (new_head_snapshots, new_head_rows, new_gate_failures) =
        if let Some(ref build_res) = artifacts.build_result {
            let mut snaps = BTreeMap::new();
            let mut rows = BTreeMap::new();
            let mut failures = Vec::new();
            for o in &build_res.outputs {
                snaps.insert(o.target.clone(), o.snapshot_id);
                rows.insert(o.target.clone(), o.rows as i64);
                for f in &o.gate_failures {
                    failures.push(format!("{}: {f}", o.target));
                }
            }
            (snaps, rows, failures)
        } else {
            (
                head_snapshots,
                prev_summary.head_rows,
                prev_summary.gate_failures,
            )
        };
    pr.head_snapshots_json = serde_json::to_value(&new_head_snapshots)?;

    let all_wf_passed = wf_runs.iter().all(|r| r.run.status == "PASSED");
    let guardrails_passed = artifacts
        .guardrail_report
        .as_ref()
        .map(|g| g.passed)
        .unwrap_or(true);
    pr.status = if guardrails_passed && new_gate_failures.is_empty() && all_wf_passed {
        "READY"
    } else {
        "BLOCKED"
    }
    .to_string();
    pr.updated_at = Utc::now().to_rfc3339();

    let updated_summary = PrDiffSummary {
        code_diffs: prev_summary.code_diffs,
        schema_diffs: artifacts.schema_diffs,
        row_diffs: artifacts.row_diffs,
        git_provenance: artifacts.git_provenance.or(prev_summary.git_provenance),
        gate_failures: new_gate_failures,
        guardrails: artifacts.guardrail_report,
        base_rows: prev_summary.base_rows,
        head_rows: new_head_rows,
        check_reproduces: prev_summary.check_reproduces,
    };
    pr.diff_summary_json = serde_json::to_value(&updated_summary)?;
    pr.blast_radius_json = serde_json::to_value(&artifacts.blast_radius)?;
    ctx.db.upsert_pull_request(&pr)?;

    Ok(PrDetails {
        pr,
        diff_summary: updated_summary,
        blast_radius: artifacts.blast_radius,
        workflow_runs: wf_runs,
    })
}

pub async fn close_pr(
    ctx: &CicdContext<'_>,
    id_or_num: &str,
    reject: bool,
) -> Result<PullRequestRecord> {
    let mut pr = ctx
        .db
        .get_pull_request(id_or_num)?
        .ok_or_else(|| IceAgeError::NotFound(format!("pull request {id_or_num:?} not found")))?;
    if pr.status == "MERGED" {
        return Err(IceAgeError::Conflict(format!(
            "PR #{} is already MERGED; use revert instead",
            pr.number
        )));
    }

    let targets: Vec<String> = serde_json::from_value(pr.targets_json.clone()).unwrap_or_default();
    let bridge = CatalogBridge {
        catalog_id: ctx.catalog_id,
        rest: ctx.rest,
        router: ctx.router,
        sail: ctx.sail,
    };
    for target in &targets {
        match bridge.drop_branch(target, &pr.branch_name).await {
            Ok(()) | Err(IceAgeError::NotFound(_)) => {}
            Err(e) => {
                tracing::warn!("drop_branch({}, {}) warning: {e}", target, pr.branch_name);
            }
        }
    }

    pr.status = if reject { "REJECTED" } else { "CLOSED" }.to_string();
    pr.updated_at = Utc::now().to_rfc3339();
    ctx.db.upsert_pull_request(&pr)?;
    Ok(pr)
}

pub async fn merge_pr(ctx: &CicdContext<'_>, id_or_num: &str) -> Result<PullRequestRecord> {
    let mut pr = ctx
        .db
        .get_pull_request(id_or_num)?
        .ok_or_else(|| IceAgeError::NotFound(format!("pull request {id_or_num:?} not found")))?;
    if matches!(pr.status.as_str(), "MERGED" | "CLOSED" | "REJECTED") {
        return Err(IceAgeError::Conflict(format!(
            "PR #{} cannot be merged in status {}",
            pr.number, pr.status
        )));
    }

    let targets: Vec<String> = serde_json::from_value(pr.targets_json.clone())?;
    let base_snapshots: BTreeMap<String, Option<i64>> =
        serde_json::from_value(pr.base_snapshots_json.clone())?;
    let head_snapshots: BTreeMap<String, i64> =
        serde_json::from_value(pr.head_snapshots_json.clone())?;
    let approvals: Vec<String> =
        serde_json::from_value(pr.approvals_json.clone()).unwrap_or_default();
    let diff_summary: PrDiffSummary = serde_json::from_value(pr.diff_summary_json.clone())?;

    // 1. Check base snapshot freshness across ALL targets
    for target in &targets {
        let loaded = ctx.rest.load_table_fqn(target).await?;
        let current_main = loaded.metadata.current_snapshot().map(|s| s.snapshot_id);
        let expected_base = base_snapshots.get(target).copied().flatten();
        if current_main != expected_base {
            return Err(IceAgeError::Conflict(format!(
                "base snapshot on {target} is stale: expected {expected_base:?}, current main is {current_main:?}"
            )));
        }
    }

    // 2. Load attached bundle from branch snapshot and verify signature + keyring state
    let primary = targets
        .first()
        .ok_or_else(|| IceAgeError::InvalidInput("PR has no targets".into()))?;
    let primary_head = head_snapshots
        .get(primary)
        .copied()
        .ok_or_else(|| IceAgeError::NotFound("PR missing head snapshot".into()))?;
    let primary_loaded = ctx.rest.load_table_fqn(primary).await?;
    let code = find_code(ctx.router, &primary_loaded.metadata, Some(primary_head))
        .await?
        .map_err(|r| IceAgeError::NotFound(r.message()))?;

    let (bundle_signed, signer_status, signature_error, manifest_opt) =
        match verify_bundle(&code.payload, &code.properties, ctx.keyring, None, false) {
            Ok(vb) => (true, Some(vb.key_status), None, vb.bundle.manifest().ok()),
            Err(e) => (false, None, Some(e.to_string()), None),
        };

    // 3. Evaluate all 7 guardrails fresh at merge time (including branch age & approvals)
    let created_at = DateTime::parse_from_rfc3339(&pr.created_at)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    let t_inputs = targets
        .iter()
        .map(|t| TargetGuardrailInput {
            target: t.clone(),
            schema_diff: diff_summary
                .schema_diffs
                .get(t)
                .cloned()
                .unwrap_or_else(SchemaDiff::none),
            base_rows: diff_summary.base_rows.get(t).copied(),
            head_rows: diff_summary.head_rows.get(t).copied(),
        })
        .collect();

    let schema_change_approved = approvals.iter().any(|a| !a.trim().is_empty());
    let report = evaluate_guardrails(
        &ctx.db,
        &GuardrailEvalInput {
            catalog_id: ctx.catalog_id.to_string(),
            targets: t_inputs,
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
            approvals,
            schema_change_approved,
            author: Some(pr.author.clone()),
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
    let bridge = CatalogBridge {
        catalog_id: ctx.catalog_id,
        rest: ctx.rest,
        router: ctx.router,
        sail: ctx.sail,
    };
    for target in &targets {
        let expected_base = base_snapshots.get(target).copied().flatten();
        bridge
            .fast_forward_branch(target, &pr.branch_name, expected_base)
            .await?;
    }

    // 6. Run post-merge hooks + manifest `after` rules + `reproduces` check
    //    (atomic rollback of ALL targets + hold + critical alert on critical failure!)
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
        pr.status = "BLOCKED".to_string();
        pr.updated_at = Utc::now().to_rfc3339();
        let _ = ctx.db.upsert_pull_request(&pr);
        return Err(err);
    }

    // 7. Drop ephemeral branch only after post-merge verification succeeds
    for target in &targets {
        let _ = bridge.drop_branch(target, &pr.branch_name).await;
    }

    let now_str = Utc::now().to_rfc3339();
    pr.status = "MERGED".to_string();
    pr.updated_at = now_str.clone();
    pr.merged_at = Some(now_str);
    ctx.db.upsert_pull_request(&pr)?;
    Ok(pr)
}

/// 1-commit revert (`rollback_to_snapshot`) restoring both data and attached Puffin code together.
/// Supports either a single `(table_fqn, optional target_snapshot_id)` OR a multi-table `run_id` group.
pub async fn revert_table(
    ctx: &CicdContext<'_>,
    table_fqn: Option<&str>,
    target_snapshot_id: Option<i64>,
    run_id: Option<&str>,
    hold: bool,
) -> Result<RevertOutcome> {
    let mut plan: BTreeMap<String, i64> = BTreeMap::new();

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
                    let prev = find_prior_code_snapshot(&loaded.metadata, cur.snapshot_id)?;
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
        let snap_id = match target_snapshot_id {
            Some(id) => {
                if loaded.metadata.snapshot_by_id(id).is_none() {
                    return Err(IceAgeError::NotFound(format!(
                        "snapshot {id} not found on {fqn}"
                    )));
                }
                id
            }
            None => {
                let cur = loaded.metadata.current_snapshot().ok_or_else(|| {
                    IceAgeError::NotFound(format!("table {fqn} has no current snapshot"))
                })?;
                find_prior_code_snapshot(&loaded.metadata, cur.snapshot_id)?
            }
        };
        plan.insert(fqn.to_string(), snap_id);
    }

    let targets: Vec<String> = plan.keys().cloned().collect();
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

    for (fqn, snap_id) in &plan {
        bridge.rollback_to_snapshot(fqn, *snap_id).await?;
        if hold {
            let mut props = BTreeMap::new();
            props.insert(HOLD_PROPERTY.to_string(), "true".to_string());
            ctx.rest.set_properties(fqn, props).await?;
        }
    }

    ctx.hooks.run_hooks("post-rollback", &hook_ctx).await?;

    let _ = ctx.alerts.emit(NewAlert {
        severity: AlertSeverity::Warning,
        category: AlertCategory::Migration,
        catalog_id: Some(ctx.catalog_id.to_string()),
        asset_fqn: targets.first().cloned(),
        title: format!("1-commit revert executed on {}", targets.join(", ")),
        message: format!("Rolled back {:?} (hold={hold})", plan),
        details_json: serde_json::json!({
            "reverted_targets": plan,
            "hold_applied": hold,
            "run_id": run_id,
        }),
    });

    Ok(RevertOutcome {
        catalog_id: ctx.catalog_id.to_string(),
        reverted_targets: plan,
        hold_applied: hold,
        run_id: run_id.map(str::to_string),
    })
}

fn find_prior_code_snapshot(metadata: &TableMetadata, from_snapshot_id: i64) -> Result<i64> {
    let cur = metadata
        .snapshot_by_id(from_snapshot_id)
        .ok_or_else(|| IceAgeError::NotFound(format!("snapshot {from_snapshot_id} not found")))?;
    let mut walk = cur.parent_snapshot_id;
    let mut fallback_parent = walk;
    while let Some(sid) = walk {
        let Some(snap) = metadata.snapshot_by_id(sid) else {
            break;
        };
        if snap.summary.additional_properties.contains_key(SUMMARY_SHA)
            || metadata.statistics_for(sid).is_some()
        {
            return Ok(sid);
        }
        if fallback_parent.is_none() {
            fallback_parent = Some(sid);
        }
        walk = snap.parent_snapshot_id;
    }
    fallback_parent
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

/// Produce a clean LCS-backed unified diff between two text strings.
pub fn unified_diff(label_a: &str, text_a: &str, label_b: &str, text_b: &str) -> String {
    let a: Vec<&str> = text_a.lines().collect();
    let b: Vec<&str> = text_b.lines().collect();
    if a == b {
        return String::new();
    }

    let n = a.len();
    let m = b.len();
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut out = format!("--- {label_a}\n+++ {label_b}\n@@ -1,{n} +1,{m} @@\n");
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            out.push_str(&format!(" {}\n", a[i]));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push_str(&format!("-{}\n", a[i]));
            i += 1;
        } else {
            out.push_str(&format!("+{}\n", b[j]));
            j += 1;
        }
    }
    while i < n {
        out.push_str(&format!("-{}\n", a[i]));
        i += 1;
    }
    while j < m {
        out.push_str(&format!("+{}\n", b[j]));
        j += 1;
    }
    out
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
                signed_props: p2,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: true,
                lineage_override: None,
            },
        )
        .await
        .unwrap();

        // Blocked on require_approval schema change policy until approved
        assert_eq!(pr1.pr.status, "BLOCKED");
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
        let merged = merge_pr(&ctx, &pr1.pr.id).await.unwrap();
        assert_eq!(merged.status, "MERGED");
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

        // 4. 1-commit revert back to v1 with hold=true
        let rev = revert_table(&ctx, Some("mart.orders_out"), None, None, true)
            .await
            .unwrap();
        assert_eq!(rev.reverted_targets["mart.orders_out"], base_snap);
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
            },
        )
        .await
        .unwrap();
        assert_eq!(details.pr.status, "BLOCKED");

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
        let approvals: Vec<String> = serde_json::from_value(ok.approvals_json).unwrap();
        assert_eq!(approvals, vec!["bob"]);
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
            },
        )
        .await
        .unwrap();
        assert_eq!(details.pr.status, "BLOCKED");

        let after_approve = approve_pr(&db, &details.pr.id, "reviewer1").unwrap();
        assert_eq!(after_approve.status, "BLOCKED");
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
}
