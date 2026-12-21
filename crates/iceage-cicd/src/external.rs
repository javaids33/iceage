//! Data PRs for writes IceAge did not make.
//!
//! Two sources produce them:
//! - `proxy_redirect`: another engine committed to a protected ref (`main`) through IceAge's
//!   Iceberg REST proxy, and the proxy rewrote the commit onto an ephemeral branch;
//! - `wap_branch`: an engine wrote a branch itself (Spark `spark.wap.branch`, PyIceberg
//!   `append(..., branch=)`, Flink `toBranch`) and someone asked IceAge to review it.
//!
//! These PRs carry no code bundle, so there is nothing to sign, rebuild or re-run. Review is by
//! the schema diff, the `EXCEPT ALL` row diff against the snapshot the write was based on, the
//! quality gates of the code on `main` (when `main` has code attached), the table's guardrails,
//! and an approval from someone other than the writer. Merging fast-forwards `main` only when the
//! branch descends from `main`'s current snapshot.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use iceage_core::bundle::Bundle;
use iceage_core::keyring::KeyStatus;
use iceage_core::security::validate_identifier;
use iceage_core::{IceAgeError, Result};
use iceage_exec::sail::DiffPreview;
use iceage_storage::db::{PullRequestRecord, StateDb};
use iceage_storage::iceberg::{find_code, TableMetadata};
use iceage_storage::lineage::BlastRadiusReport;

use crate::guardrails::{
    compute_schema_diff, evaluate_guardrails, resolve_guardrail, GuardrailEvalInput,
    GuardrailReport, GuardrailViolation, SchemaDiff,
};
use crate::pr::{
    build_catalog_lineage, derive_status, is_open_status, target_inputs, CicdContext,
    ComparisonInfo, PrDetails, PrDiffSummary, PR_OUT_OF_DATE,
};

/// Guardrail rule raised for every external write until someone other than the writer approves.
pub use iceage_core::guardrails::EXTERNAL_WRITE_RULE;
/// Guardrail rule raised when the branch does not descend from `main` (merging would not be a
/// fast-forward, for example a redirected rollback). An approval does not clear it.
pub const NOT_FAST_FORWARD_RULE: &str = "not_fast_forward";
/// `PullRequestRecord.bundle_sha256` value for PRs without code.
pub const EXTERNAL_BUNDLE_MARKER: &str = "external";

pub const SOURCE_PROXY_REDIRECT: &str = "proxy_redirect";
pub const SOURCE_WAP_BRANCH: &str = "wap_branch";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExternalWrite {
    /// `proxy_redirect` or `wap_branch`.
    pub source: String,
    /// Who wrote it: the token subject or actor seen by the proxy, or the caller who opened the PR
    /// for a WAP branch.
    pub writer: String,
    /// Engine as reported by the client (`X-IceAge-Engine` or `User-Agent`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    /// The ref the engine tried to commit to (for redirects).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_ref: Option<String>,
    /// Proxy request id, to find the audit event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Per target: does the branch head descend from the base snapshot?
    #[serde(default)]
    pub fast_forward: BTreeMap<String, bool>,
    /// Updates the proxy removed from the commit (for example `set-current-schema`), and other
    /// facts a reviewer should know.
    #[serde(default)]
    pub notes: Vec<String>,
}

pub struct OpenExternalPrRequest {
    pub title: String,
    pub description: String,
    pub branch_name: String,
    pub targets: Vec<String>,
    /// `main`'s snapshot the write was based on, per target. Missing entries are derived from the
    /// branch's ancestry (the newest snapshot that is also in `main`'s history).
    pub base_snapshots: BTreeMap<String, Option<i64>>,
    pub external: ExternalWrite,
    /// A PR number reserved earlier (the proxy reserves one so it can return it to the client).
    pub reserved_number: Option<i64>,
}

/// Snapshot ids from `start` back to the root, following `parent-snapshot-id`.
pub fn ancestry(meta: &TableMetadata, start: Option<i64>) -> Vec<i64> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut cur = start;
    while let Some(id) = cur {
        if !seen.insert(id) {
            break;
        }
        out.push(id);
        cur = meta.snapshot_by_id(id).and_then(|s| s.parent_snapshot_id);
    }
    out
}

/// The newest snapshot in `head`'s history that `main` also has: where the branch forked.
pub fn fork_point(meta: &TableMetadata, head: i64) -> Option<i64> {
    let main_hist: BTreeSet<i64> = ancestry(meta, meta.current_snapshot().map(|s| s.snapshot_id))
        .into_iter()
        .collect();
    ancestry(meta, Some(head))
        .into_iter()
        .find(|id| main_hist.contains(id))
}

fn total_records(meta: &TableMetadata, snapshot: i64) -> Option<i64> {
    meta.snapshot_by_id(snapshot).and_then(|s| {
        s.summary
            .additional_properties
            .get("total-records")
            .and_then(|v| v.parse::<i64>().ok())
    })
}

/// Guardrails for an external write, from the stored evaluation. Used when the PR opens, on each
/// approval, and again at merge time.
#[allow(clippy::too_many_arguments)]
pub fn external_guardrail_report(
    db: &StateDb,
    catalog_id: &str,
    targets: &[String],
    summary: &PrDiffSummary,
    ext: &ExternalWrite,
    approvals: &[String],
    created_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<GuardrailReport> {
    // Signature rules do not apply (there is no code); they are replaced by the review rule below.
    let mut report = evaluate_guardrails(
        db,
        &GuardrailEvalInput {
            catalog_id: catalog_id.to_string(),
            targets: target_inputs(
                targets,
                &summary.schema_diffs,
                &summary.base_rows,
                &summary.head_rows,
                &summary.weakened_checks,
            ),
            bundle_signed: true,
            signer_status: Some(KeyStatus::Active),
            signature_error: None,
            gates_passed: summary.gate_failures.is_empty(),
            gate_failures: summary.gate_failures.clone(),
            git_provenance: None,
            branch_created_at: created_at,
            now,
            approvals: approvals.to_vec(),
            schema_change_approved: !approvals.is_empty(),
            author: Some(ext.writer.clone()),
        },
    )?;

    for t in targets {
        if ext.fast_forward.get(t) == Some(&false) {
            report.violations.push(GuardrailViolation {
                rule: NOT_FAST_FORWARD_RULE.into(),
                target: Some(t.clone()),
                message: format!(
                    "{t}: the branch does not descend from the snapshot it was based on, so merging would not be a fast-forward. Write it again on top of current main."
                ),
            });
        }
    }

    let writer = ext.writer.trim();
    let independent = approvals
        .iter()
        .map(|a| a.trim())
        .filter(|a| !a.is_empty() && !a.eq_ignore_ascii_case(writer))
        .count();
    if independent == 0 {
        report.violations.push(GuardrailViolation {
            rule: EXTERNAL_WRITE_RULE.into(),
            target: None,
            message: format!(
                "written by {} through {} without signed code; needs an approval from someone other than the writer",
                if writer.is_empty() { "an unnamed client" } else { writer },
                ext.source
            ),
        });
    }
    report.passed = report.violations.is_empty();
    Ok(report)
}

struct Evaluation {
    base_snapshots: BTreeMap<String, Option<i64>>,
    head_snapshots: BTreeMap<String, i64>,
    summary: PrDiffSummary,
    blast_radius: BTreeMap<String, BlastRadiusReport>,
}

async fn evaluate(
    ctx: &CicdContext<'_>,
    branch: &str,
    targets: &[String],
    base_hint: &BTreeMap<String, Option<i64>>,
    mut ext: ExternalWrite,
) -> Result<Evaluation> {
    let bridge = ctx.bridge();
    let mut base_snapshots = BTreeMap::new();
    let mut head_snapshots = BTreeMap::new();
    let mut schema_diffs: BTreeMap<String, SchemaDiff> = BTreeMap::new();
    let mut row_diffs: BTreeMap<String, DiffPreview> = BTreeMap::new();
    let mut base_rows = BTreeMap::new();
    let mut head_rows = BTreeMap::new();
    let mut gate_failures = Vec::new();
    let mut comparison = BTreeMap::new();

    for t in targets {
        let loaded = ctx.rest.load_table_fqn(t).await?;
        let meta = &loaded.metadata;
        let head = meta
            .refs
            .get(branch)
            .map(|r| r.snapshot_id)
            .ok_or_else(|| IceAgeError::NotFound(format!("branch {branch:?} on {t}")))?;
        let base = match base_hint.get(t) {
            Some(b) => *b,
            None => fork_point(meta, head),
        };
        let ff = match base {
            Some(b) => ancestry(meta, Some(head)).contains(&b),
            None => meta.current_snapshot().is_none(),
        };
        ext.fast_forward.insert(t.clone(), ff);
        base_snapshots.insert(t.clone(), base);
        head_snapshots.insert(t.clone(), head);
        if let Some(r) = base.and_then(|b| total_records(meta, b)) {
            base_rows.insert(t.clone(), r);
        }
        if let Some(r) = total_records(meta, head) {
            head_rows.insert(t.clone(), r);
        }
        schema_diffs.insert(
            t.clone(),
            compute_schema_diff(
                base.and_then(|b| meta.snapshot_schema(b)),
                meta.snapshot_schema(head),
            ),
        );
        match bridge.diff_snapshots(t, head, base, 20).await {
            Ok(d) => {
                row_diffs.insert(t.clone(), d);
            }
            Err(e) => gate_failures.push(format!("{t}: row diff unavailable: {e}")),
        }

        // The checks that protect main apply to foreign writes too: run the quality gates of the
        // code attached to main's snapshot (plugin gates are skipped) on the branch.
        let mut note = format!(
            "Write by {} ({}). Diffed against snapshot {} that it was based on.",
            ext.writer,
            ext.source,
            base.map(|b| b.to_string())
                .unwrap_or_else(|| "none (new table)".into())
        );
        let main_snap = meta.current_snapshot().map(|s| s.snapshot_id);
        if let Some(ms) = main_snap {
            if let Ok(Ok(code)) = find_code(ctx.router, meta, Some(ms)).await {
                let gates: Vec<serde_json::Value> = Bundle::unpack(&code.payload)
                    .ok()
                    .and_then(|b| b.manifest().ok())
                    .and_then(|m| m.resolved_outputs().ok())
                    .and_then(|outs| outs.into_iter().find(|o| &o.target == t))
                    .map(|o| o.gates)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|g| g.get("check").and_then(|v| v.as_str()) != Some("plugin"))
                    .collect();
                if !gates.is_empty() {
                    match bridge.check_gates(t, Some(branch), None, &gates).await {
                        Ok(fails) => {
                            for f in fails {
                                gate_failures.push(format!("{t}: {f}"));
                            }
                        }
                        Err(e) => gate_failures.push(format!("{t}: gates could not run: {e}")),
                    }
                    note.push_str(&format!(
                        " Ran the {} quality gate(s) of the code on main against the branch.",
                        gates.len()
                    ));
                } else {
                    note.push_str(" The code on main has no gates for this table.");
                }
            } else {
                note.push_str(" main has no code attached, so no quality gates ran.");
            }
        }
        comparison.insert(
            t.clone(),
            ComparisonInfo {
                mode: "external_write".into(),
                note,
                candidate_inputs: BTreeMap::new(),
                main_inputs: None,
                control_snapshot_id: None,
            },
        );
    }

    let lineage = build_catalog_lineage(ctx.rest, ctx.router, ctx.catalog_id)
        .await
        .unwrap_or_default();
    let blast_radius = targets
        .iter()
        .map(|t| (t.clone(), lineage.blast_radius(t)))
        .collect();

    Ok(Evaluation {
        base_snapshots,
        head_snapshots,
        summary: PrDiffSummary {
            code_diffs: vec![],
            schema_diffs,
            row_diffs,
            git_provenance: None,
            gate_failures,
            guardrails: None,
            base_rows,
            head_rows,
            check_reproduces: false,
            weakened_checks: BTreeMap::new(),
            comparison,
            workflows_passed: true,
            external: Some(ext),
        },
        blast_radius,
    })
}

/// Open a PR for a branch IceAge did not write.
pub async fn open_external_pr(
    ctx: &CicdContext<'_>,
    req: OpenExternalPrRequest,
) -> Result<PrDetails> {
    validate_identifier(&req.branch_name, false)?;
    if req.branch_name == "main" {
        return Err(IceAgeError::InvalidInput(
            "a PR branch cannot be 'main'".into(),
        ));
    }
    if req.targets.is_empty() {
        return Err(IceAgeError::InvalidInput("no target tables given".into()));
    }
    for t in &req.targets {
        validate_identifier(t, true)?;
    }
    let number = match req.reserved_number {
        Some(n) => n,
        None => ctx.db.next_pr_number()?,
    };
    let now = Utc::now();
    let writer = req.external.writer.clone();

    let mut eval = evaluate(
        ctx,
        &req.branch_name,
        &req.targets,
        &req.base_snapshots,
        req.external,
    )
    .await?;
    let ext = eval.summary.external.clone().expect("external set");
    let report = external_guardrail_report(
        &ctx.db,
        ctx.catalog_id,
        &req.targets,
        &eval.summary,
        &ext,
        &[],
        now,
        now,
    )?;
    let mut status = derive_status(
        Some(&report),
        &eval.summary.gate_failures,
        eval.summary.workflows_passed,
    );
    // Based on a main that has since moved: reviewable, but not mergeable as is.
    let stale = crate::pr::stale_targets(
        ctx.rest,
        &PullRequestRecord {
            id: String::new(),
            number,
            title: String::new(),
            description: String::new(),
            catalog_id: ctx.catalog_id.to_string(),
            author: String::new(),
            status: String::new(),
            branch_name: req.branch_name.clone(),
            targets_json: serde_json::to_value(&req.targets)?,
            base_snapshots_json: serde_json::to_value(&eval.base_snapshots)?,
            head_snapshots_json: serde_json::json!({}),
            bundle_sha256: String::new(),
            git_repo_id: None,
            git_ref: None,
            git_commit_sha: None,
            diff_summary_json: serde_json::json!({}),
            blast_radius_json: serde_json::json!({}),
            approvals_json: serde_json::json!([]),
            expires_at: None,
            created_at: String::new(),
            updated_at: String::new(),
            merged_at: None,
        },
    )
    .await?;
    if !stale.is_empty() {
        status = PR_OUT_OF_DATE;
    }
    eval.summary.guardrails = Some(report);

    let policy = resolve_guardrail(&ctx.db, ctx.catalog_id, &req.targets)?;
    let pr = PullRequestRecord {
        id: StateDb::new_id(),
        number,
        title: req.title,
        description: req.description,
        catalog_id: ctx.catalog_id.to_string(),
        author: writer,
        status: status.to_string(),
        branch_name: req.branch_name,
        targets_json: serde_json::to_value(&req.targets)?,
        base_snapshots_json: serde_json::to_value(&eval.base_snapshots)?,
        head_snapshots_json: serde_json::to_value(&eval.head_snapshots)?,
        bundle_sha256: EXTERNAL_BUNDLE_MARKER.into(),
        git_repo_id: None,
        git_ref: None,
        git_commit_sha: None,
        diff_summary_json: serde_json::to_value(&eval.summary)?,
        blast_radius_json: serde_json::to_value(&eval.blast_radius)?,
        approvals_json: serde_json::json!([]),
        expires_at: Some((now + Duration::hours(policy.max_branch_age_hours.max(1))).to_rfc3339()),
        created_at: now.to_rfc3339(),
        updated_at: now.to_rfc3339(),
        merged_at: None,
    };
    ctx.db.upsert_pull_request(&pr)?;
    Ok(PrDetails {
        pr,
        diff_summary: eval.summary,
        blast_radius: eval.blast_radius,
        workflow_runs: vec![],
    })
}

/// Re-run the diffs and gates of an external PR on its existing branch. Nothing is rebuilt.
pub async fn recheck_external_pr(
    ctx: &CicdContext<'_>,
    mut pr: PullRequestRecord,
) -> Result<PrDetails> {
    if !is_open_status(&pr.status) {
        return Err(IceAgeError::Conflict(format!(
            "PR #{} is {}; only open PRs can be rechecked",
            pr.number,
            pr.status.to_ascii_lowercase()
        )));
    }
    let targets: Vec<String> = serde_json::from_value(pr.targets_json.clone())?;
    let bases: BTreeMap<String, Option<i64>> =
        serde_json::from_value(pr.base_snapshots_json.clone())?;
    let prev: PrDiffSummary = serde_json::from_value(pr.diff_summary_json.clone())?;
    let mut ext = prev
        .external
        .ok_or_else(|| IceAgeError::InvalidInput("not an external PR".into()))?;
    ext.fast_forward.clear();
    let mut eval = evaluate(ctx, &pr.branch_name, &targets, &bases, ext).await?;
    let ext = eval.summary.external.clone().expect("external set");
    let approvals = crate::pr::approver_names(&pr.approvals_json);
    let created_at = DateTime::parse_from_rfc3339(&pr.created_at)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    let report = external_guardrail_report(
        &ctx.db,
        ctx.catalog_id,
        &targets,
        &eval.summary,
        &ext,
        &approvals,
        created_at,
        Utc::now(),
    )?;
    let stale = crate::pr::stale_targets(ctx.rest, &pr).await?;
    pr.status = if stale.is_empty() {
        derive_status(
            Some(&report),
            &eval.summary.gate_failures,
            eval.summary.workflows_passed,
        )
    } else {
        PR_OUT_OF_DATE
    }
    .to_string();
    eval.summary.guardrails = Some(report);
    pr.head_snapshots_json = serde_json::to_value(&eval.head_snapshots)?;
    pr.diff_summary_json = serde_json::to_value(&eval.summary)?;
    pr.blast_radius_json = serde_json::to_value(&eval.blast_radius)?;
    pr.updated_at = Utc::now().to_rfc3339();
    ctx.db.upsert_pull_request(&pr)?;
    Ok(PrDetails {
        pr,
        diff_summary: eval.summary,
        blast_radius: eval.blast_radius,
        workflow_runs: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use iceage_storage::iceberg::{Snapshot, SnapshotRef};

    fn snap(id: i64, parent: Option<i64>) -> Snapshot {
        serde_json::from_value(serde_json::json!({
            "snapshot-id": id,
            "parent-snapshot-id": parent,
            "sequence-number": 0,
            "timestamp-ms": 0,
            "summary": {"operation": "append"},
            "manifest-list": "s3://x/y"
        }))
        .unwrap()
    }

    fn meta(snaps: Vec<Snapshot>, refs: &[(&str, i64)]) -> TableMetadata {
        let mut m: TableMetadata = serde_json::from_value(serde_json::json!({
            "format-version": 2,
            "table-uuid": "00000000-0000-0000-0000-000000000000",
            "location": "s3://x",
        }))
        .unwrap();
        m.snapshots = snaps;
        for (name, id) in refs {
            m.refs.insert(
                name.to_string(),
                serde_json::from_value::<SnapshotRef>(
                    serde_json::json!({"snapshot-id": id, "type": "branch"}),
                )
                .unwrap(),
            );
        }
        m
    }

    #[test]
    fn fork_point_finds_newest_shared_snapshot() {
        // 1 <- 2 (main) <- 3 <- 4 (ext)
        let m = meta(
            vec![
                snap(1, None),
                snap(2, Some(1)),
                snap(3, Some(2)),
                snap(4, Some(3)),
            ],
            &[("main", 2), ("ext", 4)],
        );
        assert_eq!(fork_point(&m, 4), Some(2));
        assert_eq!(ancestry(&m, Some(4)), vec![4, 3, 2, 1]);
    }

    #[test]
    fn fork_point_when_main_moved_on() {
        // 1 <- 2 <- 5 (main) ; 2 <- 3 (ext)
        let m = meta(
            vec![
                snap(1, None),
                snap(2, Some(1)),
                snap(3, Some(2)),
                snap(5, Some(2)),
            ],
            &[("main", 5), ("ext", 3)],
        );
        assert_eq!(fork_point(&m, 3), Some(2));
    }

    #[test]
    fn external_report_needs_independent_approval_and_fast_forward() {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = StateDb::open(&tmp.path().join("s.db")).unwrap();
        let targets = vec!["interop.orders".to_string()];
        let mut ext = ExternalWrite {
            source: SOURCE_PROXY_REDIRECT.into(),
            writer: "etl-bot".into(),
            engine: Some("PyIceberg/0.12.0".into()),
            original_ref: Some("main".into()),
            request_id: None,
            fast_forward: BTreeMap::from([("interop.orders".to_string(), true)]),
            notes: vec![],
        };
        let summary = PrDiffSummary {
            code_diffs: vec![],
            schema_diffs: BTreeMap::new(),
            row_diffs: BTreeMap::new(),
            git_provenance: None,
            gate_failures: vec![],
            guardrails: None,
            base_rows: BTreeMap::new(),
            head_rows: BTreeMap::new(),
            check_reproduces: false,
            weakened_checks: BTreeMap::new(),
            comparison: BTreeMap::new(),
            workflows_passed: true,
            external: Some(ext.clone()),
        };
        let now = Utc::now();
        let r = external_guardrail_report(&db, "site-a", &targets, &summary, &ext, &[], now, now)
            .unwrap();
        assert!(!r.passed);
        assert!(r.violations.iter().any(|v| v.rule == EXTERNAL_WRITE_RULE));
        // review-pending, so the PR shows "awaiting review", not "checks failing"
        assert_eq!(derive_status(Some(&r), &[], true), "AWAITING_REVIEW");

        // The writer approving their own write does not count.
        let r = external_guardrail_report(
            &db,
            "site-a",
            &targets,
            &summary,
            &ext,
            &["etl-bot".into()],
            now,
            now,
        )
        .unwrap();
        assert!(!r.passed);

        let r = external_guardrail_report(
            &db,
            "site-a",
            &targets,
            &summary,
            &ext,
            &["alice".into()],
            now,
            now,
        )
        .unwrap();
        assert!(r.passed, "{:?}", r.violations);

        // Not a fast-forward: approval does not help.
        ext.fast_forward.insert("interop.orders".into(), false);
        let r = external_guardrail_report(
            &db,
            "site-a",
            &targets,
            &summary,
            &ext,
            &["alice".into()],
            now,
            now,
        )
        .unwrap();
        assert!(r.violations.iter().any(|v| v.rule == NOT_FAST_FORWARD_RULE));
        assert_eq!(derive_status(Some(&r), &[], true), "CHECKS_FAILING");
    }
}
