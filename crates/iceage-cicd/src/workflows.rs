use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use iceage_core::bundle::{Bundle, GitProvenance};
use iceage_core::keyring::{verify_bundle, KeyStatus, Keyring};
use iceage_core::plugin::{PluginActionRequest, PluginExecutor};
use iceage_core::security::redact_secrets;
use iceage_core::{IceAgeError, Result};
use iceage_exec::polyglot::PolyglotConfig;
use iceage_exec::runner::{
    execute_bundle_on_branch, BuildBranchOptions, BundleExecutionResult, ExecContext,
};
use iceage_exec::sail::{CatalogBridge, DiffPreview, SailClient};
use iceage_storage::db::{StateDb, WorkflowRecord, WorkflowRunRecord, WorkflowStepRecord};
use iceage_storage::iceberg::IcebergRestClient;
use iceage_storage::lineage::{BlastRadiusReport, LineageGraph};
use iceage_storage::routes::StorageRouter;

use crate::guardrails::{
    compute_schema_diff, evaluate_guardrails, GuardrailEvalInput, GuardrailReport, SchemaDiff,
    TargetGuardrailInput,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowStepDef {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    pub uses: String,
    #[serde(default, rename = "with")]
    pub with_params: serde_json::Value,
    #[serde(default)]
    pub continue_on_error: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowJobDef {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub steps: Vec<WorkflowStepDef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowDefinition {
    pub name: String,
    #[serde(default)]
    pub on: serde_yaml::Value,
    #[serde(default)]
    pub jobs: BTreeMap<String, WorkflowJobDef>,
}

impl WorkflowDefinition {
    pub fn parse_yaml(yaml_str: &str) -> Result<Self> {
        let def: Self = serde_yaml::from_str(yaml_str)
            .map_err(|e| IceAgeError::InvalidInput(format!("invalid workflow YAML: {e}")))?;
        if def.name.trim().is_empty() {
            return Err(IceAgeError::InvalidInput(
                "workflow YAML 'name' cannot be empty".into(),
            ));
        }
        if def.jobs.is_empty() {
            return Err(IceAgeError::InvalidInput(
                "workflow YAML must define at least one job".into(),
            ));
        }
        Ok(def)
    }

    pub fn triggers_map(&self) -> BTreeMap<String, bool> {
        let mut map = BTreeMap::new();
        match &self.on {
            serde_yaml::Value::String(s) => {
                map.insert(s.clone(), true);
            }
            serde_yaml::Value::Sequence(seq) => {
                for item in seq {
                    if let Some(s) = item.as_str() {
                        map.insert(s.to_string(), true);
                    }
                }
            }
            serde_yaml::Value::Mapping(m) => {
                for (k, _) in m {
                    if let Some(s) = k.as_str() {
                        map.insert(s.to_string(), true);
                    }
                }
            }
            _ => {}
        }
        map
    }

    pub fn matches_trigger(&self, trigger_type: &str) -> bool {
        self.triggers_map()
            .get(trigger_type)
            .copied()
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowRunWithSteps {
    pub run: WorkflowRunRecord,
    pub steps: Vec<WorkflowStepRecord>,
}

pub struct WorkflowBundleContext<'a> {
    pub catalog_id: &'a str,
    pub branch: String,
    pub pr_id: Option<String>,
    pub payload: &'a [u8],
    pub signed_props: &'a BTreeMap<String, String>,
    pub rest: &'a IcebergRestClient,
    pub router: &'a StorageRouter,
    pub sail: Option<&'a SailClient>,
    pub keyring: &'a Keyring,
    pub plugins: Option<Arc<dyn PluginExecutor>>,
    pub lineage: Option<&'a LineageGraph>,
    pub approvals: Vec<String>,
    pub branch_created_at: chrono::DateTime<Utc>,
    pub precomputed_build: Option<BundleExecutionResult>,
    pub base_snapshots: BTreeMap<String, Option<i64>>,
    pub base_rows: BTreeMap<String, i64>,
    pub polyglot: PolyglotConfig,
    /// PR author, so approvals by the author do not count as independent.
    pub author: Option<String>,
    /// Per target: compare the branch against this snapshot instead of `main` (a control
    /// rebuilt from main's code on the candidate's pinned inputs).
    pub diff_against: BTreeMap<String, i64>,
    /// Per target: checks this change weakens compared with main's code.
    pub weakened_checks: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Default)]
pub struct WorkflowEvalArtifacts {
    pub verified_signer: Option<String>,
    pub signer_status: Option<KeyStatus>,
    pub bundle_signed: bool,
    pub signature_error: Option<String>,
    pub git_provenance: Option<GitProvenance>,
    pub build_result: Option<BundleExecutionResult>,
    pub schema_diffs: BTreeMap<String, SchemaDiff>,
    pub row_diffs: BTreeMap<String, DiffPreview>,
    pub blast_radius: BTreeMap<String, BlastRadiusReport>,
    pub guardrail_report: Option<GuardrailReport>,
}

impl WorkflowEvalArtifacts {
    pub fn merge(&mut self, other: Self) {
        if other.verified_signer.is_some() {
            self.verified_signer = other.verified_signer;
        }
        if other.signer_status.is_some() {
            self.signer_status = other.signer_status;
        }
        if let Some(err) = other.signature_error {
            self.signature_error = Some(err);
            self.bundle_signed = false;
        } else {
            self.bundle_signed |= other.bundle_signed;
        }
        if other.git_provenance.is_some() {
            self.git_provenance = other.git_provenance;
        }
        if other.build_result.is_some() {
            self.build_result = other.build_result;
        }
        self.schema_diffs.extend(other.schema_diffs);
        self.row_diffs.extend(other.row_diffs);
        self.blast_radius.extend(other.blast_radius);
        if let Some(rep) = other.guardrail_report {
            match &mut self.guardrail_report {
                None => self.guardrail_report = Some(rep),
                Some(existing) => {
                    for v in rep.violations {
                        if !existing.violations.iter().any(|ev| {
                            ev.rule == v.rule && ev.target == v.target && ev.message == v.message
                        }) {
                            existing.violations.push(v);
                        }
                    }
                    existing.passed = existing.violations.is_empty();
                }
            }
        }
    }
}

#[derive(Clone)]
pub struct WorkflowEngine {
    db: Arc<StateDb>,
}

impl WorkflowEngine {
    pub fn new(db: Arc<StateDb>) -> Self {
        Self { db }
    }

    pub fn list_workflows(&self) -> Result<Vec<WorkflowRecord>> {
        self.db.list_workflows()
    }

    pub fn get_workflow(&self, id_or_name: &str) -> Result<Option<WorkflowRecord>> {
        Ok(self
            .db
            .list_workflows()?
            .into_iter()
            .find(|w| w.id == id_or_name || w.name == id_or_name))
    }

    pub fn upsert_workflow_yaml(
        &self,
        yaml_str: &str,
        source_path: Option<&str>,
        enabled: bool,
    ) -> Result<WorkflowRecord> {
        let def = WorkflowDefinition::parse_yaml(yaml_str)?;
        let triggers_json = serde_json::to_value(def.triggers_map())?;
        let now = Utc::now().to_rfc3339();
        let existing = self.get_workflow(&def.name)?;
        let rec = WorkflowRecord {
            id: existing
                .as_ref()
                .map(|w| w.id.clone())
                .unwrap_or_else(StateDb::new_id),
            name: def.name,
            source_path: source_path
                .map(str::to_string)
                .or_else(|| existing.and_then(|w| w.source_path)),
            definition_yaml: yaml_str.to_string(),
            triggers_json,
            enabled,
            created_at: Utc::now().to_rfc3339(),
            updated_at: now,
        };
        self.db.upsert_workflow(&rec)?;
        Ok(rec)
    }

    pub fn list_runs(&self, pr_id: Option<&str>) -> Result<Vec<WorkflowRunRecord>> {
        self.db.list_workflow_runs(pr_id)
    }

    pub fn get_run_with_steps(&self, run_id: &str) -> Result<WorkflowRunWithSteps> {
        let run = self
            .db
            .list_workflow_runs(None)?
            .into_iter()
            .find(|r| r.id == run_id)
            .ok_or_else(|| IceAgeError::NotFound(format!("workflow run {run_id} not found")))?;
        let steps = self.db.list_workflow_steps(run_id)?;
        Ok(WorkflowRunWithSteps { run, steps })
    }

    /// Execute all enabled workflows matching `trigger_type`.
    pub async fn trigger_matching(
        &self,
        trigger_type: &str,
        trigger_ref: Option<&str>,
        ctx: &mut WorkflowBundleContext<'_>,
    ) -> Result<(Vec<WorkflowRunWithSteps>, WorkflowEvalArtifacts)> {
        let workflows = self.db.list_workflows()?;
        let mut runs = Vec::new();
        let mut merged_artifacts = WorkflowEvalArtifacts::default();

        for wf in workflows {
            if !wf.enabled {
                continue;
            }
            let def = match WorkflowDefinition::parse_yaml(&wf.definition_yaml) {
                Ok(d) => d,
                Err(_) => continue,
            };
            if !def.matches_trigger(trigger_type) {
                continue;
            }
            let (run_res, artifacts) = self
                .execute_workflow(&wf, &def, trigger_type, trigger_ref, ctx)
                .await?;
            runs.push(run_res);
            merged_artifacts.merge(artifacts);
        }
        Ok((runs, merged_artifacts))
    }

    pub async fn run_workflow_by_id(
        &self,
        workflow_id_or_name: &str,
        trigger_type: &str,
        trigger_ref: Option<&str>,
        ctx: &mut WorkflowBundleContext<'_>,
    ) -> Result<(WorkflowRunWithSteps, WorkflowEvalArtifacts)> {
        let wf = self.get_workflow(workflow_id_or_name)?.ok_or_else(|| {
            IceAgeError::NotFound(format!("workflow {workflow_id_or_name} not found"))
        })?;
        let def = WorkflowDefinition::parse_yaml(&wf.definition_yaml)?;
        self.execute_workflow(&wf, &def, trigger_type, trigger_ref, ctx)
            .await
    }

    async fn execute_workflow(
        &self,
        wf: &WorkflowRecord,
        def: &WorkflowDefinition,
        trigger_type: &str,
        trigger_ref: Option<&str>,
        ctx: &mut WorkflowBundleContext<'_>,
    ) -> Result<(WorkflowRunWithSteps, WorkflowEvalArtifacts)> {
        let run_id = StateDb::new_id();
        let started_at = Utc::now().to_rfc3339();
        let mut run = WorkflowRunRecord {
            id: run_id.clone(),
            workflow_id: wf.id.clone(),
            trigger_type: trigger_type.to_string(),
            trigger_ref: trigger_ref.map(str::to_string),
            pr_id: ctx.pr_id.clone(),
            status: "RUNNING".to_string(),
            started_at,
            finished_at: None,
            summary_json: serde_json::json!({ "workflow_name": wf.name }),
        };
        self.db.upsert_workflow_run(&run)?;

        let mut artifacts = WorkflowEvalArtifacts::default();
        if let Some(ref pre) = ctx.precomputed_build {
            artifacts.build_result = Some(pre.clone());
        }

        let mut steps_out = Vec::new();
        let mut step_index: i64 = 0;
        let mut any_failed = false;

        for (job_id, job) in &def.jobs {
            for step_def in &job.steps {
                let step_id = StateDb::new_id();
                let step_name = step_def
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("{job_id}: {}", step_def.uses));
                let step_start = Instant::now();
                let step_started_at = Utc::now().to_rfc3339();

                let outcome = self.execute_step(step_def, ctx, &mut artifacts).await;

                let duration_ms = step_start.elapsed().as_millis() as i64;
                let step_finished_at = Utc::now().to_rfc3339();

                let (status, exit_code, log_text, output_json) = match outcome {
                    Ok((logs, out_val)) => {
                        ("PASSED".to_string(), 0i64, redact_secrets(&logs), out_val)
                    }
                    Err(e) => {
                        if !step_def.continue_on_error {
                            any_failed = true;
                        }
                        (
                            "FAILED".to_string(),
                            1i64,
                            redact_secrets(&e.to_string()),
                            serde_json::json!({ "error": redact_secrets(&e.to_string()) }),
                        )
                    }
                };

                let step_rec = WorkflowStepRecord {
                    id: step_id,
                    run_id: run_id.clone(),
                    step_index,
                    name: step_name,
                    action_type: step_def.uses.clone(),
                    status,
                    exit_code: Some(exit_code),
                    duration_ms: Some(duration_ms),
                    log_text,
                    output_json,
                    started_at: step_started_at,
                    finished_at: Some(step_finished_at),
                };
                self.db.upsert_workflow_step(&step_rec)?;
                steps_out.push(step_rec);
                step_index += 1;
            }
        }

        run.status = if any_failed { "FAILED" } else { "PASSED" }.to_string();
        run.finished_at = Some(Utc::now().to_rfc3339());
        run.summary_json = serde_json::json!({
            "workflow_name": wf.name,
            "steps_total": steps_out.len(),
            "steps_passed": steps_out.iter().filter(|s| s.status == "PASSED").count(),
            "steps_failed": steps_out.iter().filter(|s| s.status == "FAILED").count(),
            "guardrails_passed": artifacts.guardrail_report.as_ref().map(|g| g.passed),
        });
        self.db.upsert_workflow_run(&run)?;

        Ok((
            WorkflowRunWithSteps {
                run,
                steps: steps_out,
            },
            artifacts,
        ))
    }

    async fn execute_step(
        &self,
        step: &WorkflowStepDef,
        ctx: &mut WorkflowBundleContext<'_>,
        artifacts: &mut WorkflowEvalArtifacts,
    ) -> Result<(String, serde_json::Value)> {
        let uses = step.uses.trim();
        match uses {
            "iceage/verify-signature@v1" => {
                let require_active = step
                    .with_params
                    .get("require_active_signer")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                match verify_bundle(
                    ctx.payload,
                    ctx.signed_props,
                    ctx.keyring,
                    None,
                    require_active,
                ) {
                    Ok(vb) => {
                        let manifest = vb.bundle.manifest()?;
                        artifacts.verified_signer = Some(vb.signer.clone());
                        artifacts.signer_status = Some(vb.key_status);
                        artifacts.bundle_signed = true;
                        artifacts.git_provenance = manifest.git.clone();
                        let log = format!(
                            "Verified Ed25519 bundle signature: sha256={}, signer={}, status={}",
                            vb.bundle.sha256()?,
                            vb.signer,
                            vb.key_status.as_str()
                        );
                        let out = serde_json::json!({
                            "signer": vb.signer,
                            "key_status": vb.key_status.as_str(),
                            "version": manifest.version,
                            "kind": manifest.kind,
                        });
                        Ok((log, out))
                    }
                    Err(e) => {
                        artifacts.bundle_signed = false;
                        artifacts.signature_error = Some(e.to_string());
                        Err(e)
                    }
                }
            }
            "iceage/build-branch@v1" => {
                if let Some(ref existing) = artifacts.build_result {
                    let log = format!(
                        "Using branch build '{}' (run_id={}, outputs={})",
                        existing.branch,
                        existing.run_id,
                        existing.outputs.len()
                    );
                    let out = serde_json::to_value(existing)?;
                    return Ok((log, out));
                }
                let exec_ctx = ExecContext {
                    catalog_id: ctx.catalog_id,
                    rest: ctx.rest,
                    router: ctx.router,
                    sail: ctx.sail,
                    keyring: ctx.keyring,
                    plugins: ctx.plugins.clone(),
                };
                let opts = BuildBranchOptions {
                    branch: ctx.branch.clone(),
                    run_id: None,
                    require_active_signer: false,
                    polyglot: ctx.polyglot.clone(),
                    fuel: None,
                    fail_on_gate: false,
                    pins_override: None,
                };
                let res =
                    execute_bundle_on_branch(&exec_ctx, ctx.payload, ctx.signed_props, None, &opts)
                        .await?;
                let log = format!(
                    "Built {} output(s) on branch '{}' (run_id={})",
                    res.outputs.len(),
                    res.branch,
                    res.run_id
                );
                let out = serde_json::to_value(&res)?;
                artifacts.build_result = Some(res);
                Ok((log, out))
            }
            "iceage/quality-gates@v1" => {
                let Some(ref build) = artifacts.build_result else {
                    return Err(IceAgeError::Execution(
                        "quality-gates step requires build-branch output".into(),
                    ));
                };
                let mut failures = Vec::new();
                for o in &build.outputs {
                    for f in &o.gate_failures {
                        failures.push(format!("{}: {f}", o.target));
                    }
                }
                let out = serde_json::json!({
                    "passed": failures.is_empty(),
                    "failures": failures,
                    "outputs": build.outputs.iter().map(|o| serde_json::json!({
                        "target": o.target,
                        "rows": o.rows,
                        "gate_failures": o.gate_failures,
                    })).collect::<Vec<_>>(),
                });
                if failures.is_empty() {
                    Ok(("All manifest quality gates passed".into(), out))
                } else {
                    Err(IceAgeError::GateFailed(failures))
                }
            }
            "iceage/diff-branch@v1" => {
                let bundle = Bundle::unpack(ctx.payload)?;
                let manifest = bundle.manifest()?;
                let targets = manifest.targets();
                let bridge = CatalogBridge {
                    catalog_id: ctx.catalog_id,
                    rest: ctx.rest,
                    router: ctx.router,
                    sail: ctx.sail,
                };

                let mut total_sym_diff = 0i64;
                for target in &targets {
                    let loaded = ctx.rest.load_table_fqn(target).await?;
                    let base_snap = ctx.base_snapshots.get(target).copied().flatten();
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
                    let branch_schema = loaded
                        .metadata
                        .refs
                        .get(&ctx.branch)
                        .and_then(|r| loaded.metadata.snapshot_by_id(r.snapshot_id))
                        .and_then(|s| s.schema_id)
                        .and_then(|id| loaded.metadata.schemas.iter().find(|sc| sc.schema_id == id))
                        .or_else(|| loaded.metadata.current_schema());

                    let sdiff = compute_schema_diff(base_schema, branch_schema);
                    artifacts.schema_diffs.insert(target.clone(), sdiff);

                    let rdiff = match (ctx.diff_against.get(target), base_snap) {
                        (Some(control), _) => {
                            let head = loaded
                                .metadata
                                .refs
                                .get(&ctx.branch)
                                .map(|r| r.snapshot_id)
                                .ok_or_else(|| {
                                    IceAgeError::NotFound(format!(
                                        "branch {:?} on {target}",
                                        ctx.branch
                                    ))
                                })?;
                            bridge
                                .diff_snapshots(target, head, Some(*control), 20)
                                .await?
                        }
                        (None, Some(_)) => bridge.diff_branch(target, &ctx.branch, 20).await?,
                        (None, None) => DiffPreview::default(),
                    };
                    total_sym_diff += rdiff.symmetric_diff_count;
                    artifacts.row_diffs.insert(target.clone(), rdiff);
                }

                let log = format!(
                    "Computed schema & row diffs across {} target(s) (symmetric_diff_rows={total_sym_diff})",
                    targets.len()
                );
                let out = serde_json::json!({
                    "schema_diffs": artifacts.schema_diffs,
                    "row_diffs": artifacts.row_diffs,
                });
                Ok((log, out))
            }
            "iceage/evaluate-guardrails@v1" => {
                let bundle = Bundle::unpack(ctx.payload)?;
                let manifest = bundle.manifest()?;
                let targets = manifest.targets();

                let mut target_inputs = Vec::with_capacity(targets.len());
                for t in &targets {
                    let sdiff = artifacts
                        .schema_diffs
                        .get(t)
                        .cloned()
                        .unwrap_or_else(SchemaDiff::none);
                    let base_r = ctx.base_rows.get(t).copied();
                    let head_r = artifacts
                        .build_result
                        .as_ref()
                        .and_then(|b| b.outputs.iter().find(|o| &o.target == t))
                        .map(|o| o.rows as i64);
                    target_inputs.push(TargetGuardrailInput {
                        target: t.clone(),
                        schema_diff: sdiff,
                        base_rows: base_r,
                        head_rows: head_r,
                        weakened_checks: ctx.weakened_checks.get(t).cloned().unwrap_or_default(),
                    });
                    if let Some(lin) = ctx.lineage {
                        artifacts
                            .blast_radius
                            .insert(t.clone(), lin.blast_radius(t));
                    }
                }

                let gates_passed = artifacts
                    .build_result
                    .as_ref()
                    .map(|b| b.outputs.iter().all(|o| o.gate_failures.is_empty()))
                    .unwrap_or(true);
                let gate_failures: Vec<String> = artifacts
                    .build_result
                    .as_ref()
                    .map(|b| {
                        b.outputs
                            .iter()
                            .flat_map(|o| o.gate_failures.clone())
                            .collect()
                    })
                    .unwrap_or_default();

                let report = evaluate_guardrails(
                    &self.db,
                    &GuardrailEvalInput {
                        agent_approvers: Vec::new(),
                        catalog_id: ctx.catalog_id.to_string(),
                        targets: target_inputs,
                        bundle_signed: artifacts.bundle_signed,
                        signer_status: artifacts.signer_status,
                        signature_error: artifacts.signature_error.clone(),
                        gates_passed,
                        gate_failures,
                        git_provenance: artifacts.git_provenance.clone().or(manifest.git.clone()),
                        branch_created_at: ctx.branch_created_at,
                        now: Utc::now(),
                        approvals: ctx.approvals.clone(),
                        schema_change_approved: !ctx.approvals.is_empty(),
                        author: ctx.author.clone(),
                        requested_by: None,
                    },
                )?;

                // CI runs when the PR opens, before anyone can have reviewed it. Missing approvals
                // are a pending review, not a failed check: report them, but only fail the step on
                // violations a review cannot fix. Merge re-evaluates every rule, approvals included.
                let (awaiting_review, blocking): (Vec<_>, Vec<_>) = report
                    .violations
                    .iter()
                    .cloned()
                    .partition(crate::guardrails::is_review_pending);
                let out = serde_json::json!({
                    "guardrails": report,
                    "awaiting_review": awaiting_review.iter().map(|v| v.message.clone()).collect::<Vec<_>>(),
                    "blast_radius": artifacts.blast_radius,
                });
                artifacts.guardrail_report = Some(report);

                if blocking.is_empty() && awaiting_review.is_empty() {
                    Ok(("All guardrails passed".into(), out))
                } else if blocking.is_empty() {
                    Ok((
                        format!(
                            "Guardrails passed; awaiting review: {}",
                            awaiting_review
                                .iter()
                                .map(|v| v.message.as_str())
                                .collect::<Vec<_>>()
                                .join("; ")
                        ),
                        out,
                    ))
                } else {
                    let msgs: Vec<String> = blocking.into_iter().map(|v| v.message).collect();
                    Err(IceAgeError::GuardrailBlocked(msgs))
                }
            }
            _ if uses.starts_with("plugin/") => {
                let rest_path = uses.strip_prefix("plugin/").unwrap();
                let (plugin_id, action) = rest_path.split_once('/').ok_or_else(|| {
                    IceAgeError::InvalidInput(format!(
                        "plugin step must be 'plugin/<plugin_id>/<action_name>', got {uses:?}"
                    ))
                })?;
                let exec = ctx.plugins.as_deref().ok_or_else(|| {
                    IceAgeError::Plugin(format!(
                        "workflow references plugin '{plugin_id}/{action}' but no PluginExecutor is configured"
                    ))
                })?;

                let mut context = BTreeMap::new();
                context.insert("catalog_id".into(), ctx.catalog_id.to_string());
                context.insert("branch".into(), ctx.branch.clone());
                if let Some(ref pid) = ctx.pr_id {
                    context.insert("pr_id".into(), pid.clone());
                }

                let resp = exec
                    .execute_action(PluginActionRequest {
                        plugin_id: plugin_id.to_string(),
                        action: action.to_string(),
                        inputs: step.with_params.clone(),
                        context,
                    })
                    .await?;

                let log = resp.logs.join("\n");
                let out = serde_json::to_value(&resp)?;
                if resp.status == "passed" {
                    Ok((log, out))
                } else {
                    Err(IceAgeError::Plugin(format!(
                        "plugin {plugin_id}/{action} failed: {log}"
                    )))
                }
            }
            other => Err(IceAgeError::InvalidInput(format!(
                "unknown workflow action {other:?}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::array::Int64Array;
    use arrow::datatypes::{DataType, Field, Schema as ArrowSchema};
    use arrow::record_batch::RecordBatch;
    use async_trait::async_trait;
    use iceage_core::keyring::{sign_bundle, signing_key_from_hex};
    use iceage_core::plugin::{PluginActionResponse, PluginCheckResult, PluginInfo};
    use iceage_storage::iceberg::write_arrow_snapshot;
    use object_store::memory::InMemory;

    struct MockPluginExecutor {
        should_pass: bool,
    }

    #[async_trait]
    impl PluginExecutor for MockPluginExecutor {
        async fn list_plugins(&self) -> Result<Vec<PluginInfo>> {
            Ok(vec![])
        }

        async fn execute_action(&self, req: PluginActionRequest) -> Result<PluginActionResponse> {
            Ok(PluginActionResponse {
                status: if self.should_pass { "passed" } else { "failed" }.into(),
                logs: vec![format!(
                    "ran plugin {}/{} with inputs={} secret=supersecret123",
                    req.plugin_id, req.action, req.inputs
                )],
                artifacts: serde_json::json!({ "compiled": true }),
                checks: vec![PluginCheckResult {
                    name: "dbt_not_null".into(),
                    ok: self.should_pass,
                    detail: "mock check".into(),
                }],
            })
        }
    }

    #[tokio::test]
    async fn declarative_workflow_executes_builtin_and_plugin_steps_with_redaction() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let wf_engine = WorkflowEngine::new(db.clone());

        let yaml = r#"name: pr-ci-with-dbt
on:
  pull_request: {}
jobs:
  ci:
    steps:
      - name: Verify Signature
        uses: iceage/verify-signature@v1
      - name: Build Branch
        uses: iceage/build-branch@v1
      - name: Quality Gates
        uses: iceage/quality-gates@v1
      - name: Diff Branch
        uses: iceage/diff-branch@v1
      - name: Guardrails
        uses: iceage/evaluate-guardrails@v1
      - name: dbt Check
        uses: plugin/dbt-iceage/compile_and_test
        with:
          select: stg_orders
"#;
        let wf = wf_engine
            .upsert_workflow_yaml(yaml, Some(".iceage/workflows/ci.yaml"), true)
            .unwrap();

        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        // Seed base input & target tables
        let in_schema = Arc::new(ArrowSchema::new(vec![Field::new(
            "id",
            DataType::Int64,
            false,
        )]));
        let in_batch =
            RecordBatch::try_new(in_schema, vec![Arc::new(Int64Array::from(vec![1, 2, 3]))])
                .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "raw.events",
            Some("main"),
            &[in_batch.clone()],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let base_snap = write_arrow_snapshot(
            &rest,
            &router,
            "mart.out",
            Some("main"),
            &[in_batch],
            BTreeMap::new(),
        )
        .await
        .unwrap();

        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            br#"{"name":"out","version":"1.0.0","kind":"exec","runtime":"python","protocol":"jsonl","target":"mart.out","entrypoint":"run.py","inputs":{"e":"raw.events"},"gates":[{"check":"min_rows","value":2}]}"#.to_vec(),
        );
        files.insert(
            "run.py".into(),
            br#"import json, os, sys
with open(os.path.join(os.environ["IN_DIR"], "e.jsonl")) as f:
    for line in f:
        row = json.loads(line)
        sys.stdout.write(json.dumps({"id": row["id"] * 10}) + "\n")
"#
            .to_vec(),
        );
        let bundle = Bundle::new(files).unwrap();
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();
        let signed = sign_bundle(&bundle, &sk).unwrap();
        let payload = bundle.pack().unwrap();

        let mut ctx = WorkflowBundleContext {
            catalog_id: "site-b",
            branch: "pr_1".into(),
            pr_id: Some("pr-1".into()),
            payload: &payload,
            signed_props: &signed,
            rest: &rest,
            router: &router,
            sail: None,
            keyring: &kr,
            plugins: Some(Arc::new(MockPluginExecutor { should_pass: true })),
            lineage: None,
            approvals: vec![],
            branch_created_at: Utc::now(),
            precomputed_build: None,
            base_snapshots: BTreeMap::from([("mart.out".into(), Some(base_snap))]),
            base_rows: BTreeMap::from([("mart.out".into(), 3)]),
            polyglot: PolyglotConfig::from_env(true),
            author: None,
            diff_against: BTreeMap::new(),
            weakened_checks: BTreeMap::new(),
        };

        let (run_res, _artifacts) = wf_engine
            .run_workflow_by_id(&wf.id, "pull_request", Some("pr-1"), &mut ctx)
            .await
            .unwrap();
        assert_eq!(run_res.run.status, "PASSED");
        assert_eq!(run_res.steps.len(), 6);
        assert!(run_res.steps.iter().all(|s| s.status == "PASSED"));
        // Secret in plugin logs must be redacted
        let plugin_step = &run_res.steps[5];
        assert!(!plugin_step.log_text.contains("supersecret123"));
        assert!(plugin_step.log_text.contains("secret=***"));
    }

    #[tokio::test]
    async fn trigger_matching_merges_artifacts_across_multiple_workflows() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let wf_engine = WorkflowEngine::new(db.clone());

        // Second workflow alphabetically ("z-plugin-only") does NOT build or evaluate guardrails;
        // default "iceage-data-ci" runs first and produces build_result, diffs, and guardrail_report.
        let plugin_yaml = r#"name: z-plugin-only
on:
  pull_request: {}
jobs:
  lint:
    steps:
      - name: dbt Check
        uses: plugin/dbt-iceage/compile_and_test
        with:
          select: stg_orders
"#;
        wf_engine
            .upsert_workflow_yaml(plugin_yaml, Some(".iceage/workflows/z-plugin.yaml"), true)
            .unwrap();

        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        let in_schema = Arc::new(ArrowSchema::new(vec![Field::new(
            "id",
            DataType::Int64,
            false,
        )]));
        let in_batch =
            RecordBatch::try_new(in_schema, vec![Arc::new(Int64Array::from(vec![1, 2]))]).unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "raw.events",
            Some("main"),
            &[in_batch.clone()],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let base_snap = write_arrow_snapshot(
            &rest,
            &router,
            "mart.out",
            Some("main"),
            &[in_batch],
            BTreeMap::new(),
        )
        .await
        .unwrap();

        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            br#"{"name":"out","version":"1.0.0","kind":"exec","runtime":"python","protocol":"jsonl","target":"mart.out","entrypoint":"run.py","inputs":{"e":"raw.events"},"gates":[{"check":"min_rows","value":1}]}"#.to_vec(),
        );
        files.insert(
            "run.py".into(),
            br#"import json, os, sys
with open(os.path.join(os.environ["IN_DIR"], "e.jsonl")) as f:
    for line in f:
        row = json.loads(line)
        sys.stdout.write(json.dumps({"id": row["id"] * 10}) + "\n")
"#
            .to_vec(),
        );
        let bundle = Bundle::new(files).unwrap();
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();
        let signed = sign_bundle(&bundle, &sk).unwrap();
        let payload = bundle.pack().unwrap();

        let mut ctx = WorkflowBundleContext {
            catalog_id: "site-b",
            branch: "pr_merge_test".into(),
            pr_id: Some("pr-merge-1".into()),
            payload: &payload,
            signed_props: &signed,
            rest: &rest,
            router: &router,
            sail: None,
            keyring: &kr,
            plugins: Some(Arc::new(MockPluginExecutor { should_pass: true })),
            lineage: None,
            approvals: vec![],
            branch_created_at: Utc::now(),
            precomputed_build: None,
            base_snapshots: BTreeMap::from([("mart.out".into(), Some(base_snap))]),
            base_rows: BTreeMap::from([("mart.out".into(), 2)]),
            polyglot: PolyglotConfig::from_env(true),
            author: None,
            diff_against: BTreeMap::new(),
            weakened_checks: BTreeMap::new(),
        };

        let (runs, artifacts) = wf_engine
            .trigger_matching("pull_request", Some("pr-merge-1"), &mut ctx)
            .await
            .unwrap();
        assert_eq!(runs.len(), 2);
        assert!(artifacts.bundle_signed);
        assert!(artifacts.verified_signer.is_some());
        assert!(artifacts.build_result.is_some());
        assert!(artifacts.schema_diffs.contains_key("mart.out"));
        assert!(artifacts.row_diffs.contains_key("mart.out"));
        assert!(artifacts.guardrail_report.is_some());
    }
}
