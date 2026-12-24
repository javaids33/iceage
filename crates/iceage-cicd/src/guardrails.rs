//! Guardrails backed by the state database. The rules themselves live in
//! [`iceage_core::guardrails`] (pure, shared with the browser playground); these wrappers load the
//! stored policies and call them.

use chrono::Utc;

use iceage_core::guardrails::{self as rules, SchemaFieldRef};
use iceage_core::Result;
use iceage_storage::db::{GuardrailRecord, StateDb};
use iceage_storage::iceberg::IcebergSchema;

pub use iceage_core::guardrails::{
    detect_weakened_checks, is_review_pending, validate_schema_change_policy, validate_scope,
    ColumnDiff, GuardrailEvalInput, GuardrailReport, GuardrailViolation, SchemaDiff,
    TargetGuardrailInput, TypeChange, UpsertGuardrailRequest,
};

fn field_refs(schema: &IcebergSchema) -> Vec<SchemaFieldRef<'_>> {
    schema
        .fields
        .iter()
        .map(|f| SchemaFieldRef {
            name: &f.name,
            field_type: &f.field_type,
            required: f.required,
        })
        .collect()
}

pub fn compute_schema_diff(
    base: Option<&IcebergSchema>,
    head: Option<&IcebergSchema>,
) -> SchemaDiff {
    let b = base.map(field_refs);
    let h = head.map(field_refs);
    rules::compute_field_diff(b.as_deref(), h.as_deref())
}

pub fn upsert_guardrail(db: &StateDb, req: UpsertGuardrailRequest) -> Result<GuardrailRecord> {
    let scope = validate_scope(&req.scope)?.to_string();
    let existing_id = db
        .list_guardrails()?
        .into_iter()
        .find(|g| g.scope == scope)
        .map(|g| g.id);
    let rec = rules::guardrail_from_request(
        req,
        existing_id.unwrap_or_else(StateDb::new_id),
        Utc::now().to_rfc3339(),
    )?;
    db.upsert_guardrail(&rec)?;
    Ok(rec)
}

/// Resolve the most specific guardrail matching `(catalog_id, target_fqn)`:
/// `table:<fqn>` > `ns:<ns>` > `catalog:<id>` > `global`.
pub fn resolve_guardrail_for_target(
    db: &StateDb,
    catalog_id: &str,
    target_fqn: Option<&str>,
) -> Result<GuardrailRecord> {
    Ok(rules::resolve_for_target(
        &db.list_guardrails()?,
        catalog_id,
        target_fqn,
    ))
}

/// Resolve effective guardrail across all PR targets (most specific per target, taking the
/// strictest combination when multiple targets have distinct overrides).
pub fn resolve_guardrail(
    db: &StateDb,
    catalog_id: &str,
    targets: &[String],
) -> Result<GuardrailRecord> {
    Ok(rules::resolve(&db.list_guardrails()?, catalog_id, targets))
}

pub fn evaluate_guardrails(db: &StateDb, input: &GuardrailEvalInput) -> Result<GuardrailReport> {
    Ok(rules::evaluate(&db.list_guardrails()?, input))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use iceage_core::bundle::GitProvenance;
    use iceage_core::keyring::KeyStatus;
    use iceage_storage::iceberg::IcebergField;
    use std::collections::BTreeSet;

    fn schema_with(fields: &[(&str, &str, bool)]) -> IcebergSchema {
        IcebergSchema {
            schema_type: "struct".into(),
            schema_id: 1,
            fields: fields
                .iter()
                .enumerate()
                .map(|(i, (name, ty, req))| IcebergField {
                    id: (i + 1) as i32,
                    name: (*name).into(),
                    required: *req,
                    field_type: serde_json::json!(ty),
                    doc: None,
                })
                .collect(),
        }
    }

    #[test]
    fn scope_precedence_table_ns_catalog_global() {
        let db = StateDb::open_in_memory().unwrap();
        upsert_guardrail(
            &db,
            UpsertGuardrailRequest {
                scope: "catalog:site-a".into(),
                require_signed_bundle: true,
                require_active_signer: false,
                require_gates_pass: true,
                schema_change_policy: "allow".into(),
                max_row_delta_percent: Some(50.0),
                require_git_clean: false,
                max_branch_age_hours: 12,
                require_approvals: 1,
                require_independent_approver: false,
                require_human_approvals: 0,
            },
        )
        .unwrap();
        upsert_guardrail(
            &db,
            UpsertGuardrailRequest {
                scope: "ns:mart".into(),
                require_signed_bundle: true,
                require_active_signer: false,
                require_gates_pass: true,
                schema_change_policy: "block_breaking".into(),
                max_row_delta_percent: Some(25.0),
                require_git_clean: false,
                max_branch_age_hours: 24,
                require_approvals: 2,
                require_independent_approver: false,
                require_human_approvals: 0,
            },
        )
        .unwrap();
        upsert_guardrail(
            &db,
            UpsertGuardrailRequest {
                scope: "table:mart.daily_revenue".into(),
                require_signed_bundle: true,
                require_active_signer: true,
                require_gates_pass: true,
                schema_change_policy: "block_breaking".into(),
                max_row_delta_percent: Some(10.0),
                require_git_clean: true,
                max_branch_age_hours: 6,
                require_approvals: 3,
                require_independent_approver: true,
                require_human_approvals: 0,
            },
        )
        .unwrap();

        let g_tbl =
            resolve_guardrail_for_target(&db, "site-a", Some("mart.daily_revenue")).unwrap();
        assert_eq!(g_tbl.scope, "table:mart.daily_revenue");
        assert_eq!(g_tbl.require_approvals, 3);

        let g_ns = resolve_guardrail_for_target(&db, "site-a", Some("mart.other")).unwrap();
        assert_eq!(g_ns.scope, "ns:mart");

        let g_cat = resolve_guardrail_for_target(&db, "site-a", Some("story.anomalies")).unwrap();
        assert_eq!(g_cat.scope, "catalog:site-a");

        let g_glob = resolve_guardrail_for_target(&db, "site-b", Some("iot.anomalies")).unwrap();
        assert_eq!(g_glob.scope, "global");
    }

    #[test]
    fn evaluates_all_7_guardrail_policies_and_schema_classification() {
        let db = StateDb::open_in_memory().unwrap();
        upsert_guardrail(
            &db,
            UpsertGuardrailRequest {
                scope: "table:mart.orders".into(),
                require_signed_bundle: true,
                require_active_signer: true,
                require_gates_pass: true,
                schema_change_policy: "block_breaking".into(),
                max_row_delta_percent: Some(20.0),
                require_git_clean: true,
                max_branch_age_hours: 24,
                require_approvals: 2,
                require_independent_approver: true,
                require_human_approvals: 0,
            },
        )
        .unwrap();

        let base = schema_with(&[
            ("id", "long", true),
            ("amount", "double", false),
            ("legacy", "string", false),
        ]);
        let additive_head = schema_with(&[
            ("id", "long", true),
            ("amount", "double", false),
            ("legacy", "string", false),
            ("note", "string", false),
        ]);
        let additive_diff = compute_schema_diff(Some(&base), Some(&additive_head));
        assert_eq!(additive_diff.classification, "additive_nullable");
        assert!(!additive_diff.has_breaking_changes);

        let breaking_head = schema_with(&[
            ("id", "int", true), // narrowing long -> int
            ("amount", "double", true), // nullability tightened
                                 // legacy removed
        ]);
        let breaking_diff = compute_schema_diff(Some(&base), Some(&breaking_head));
        assert_eq!(breaking_diff.classification, "breaking");
        assert!(breaking_diff.has_breaking_changes);
        assert_eq!(breaking_diff.removed_columns.len(), 1);
        assert_eq!(breaking_diff.type_changes.len(), 1);

        let now = Utc::now();

        // Failing all 7 policies at once
        let bad_report = evaluate_guardrails(
            &db,
            &GuardrailEvalInput {
                agent_approvers: Vec::new(),
                catalog_id: "site-a".into(),
                targets: vec![TargetGuardrailInput {
                    target: "mart.orders".into(),
                    schema_diff: breaking_diff,
                    base_rows: Some(100),
                    head_rows: Some(160), // 60% delta > 20%
                    weakened_checks: vec![],
                }],
                bundle_signed: true,
                signer_status: Some(KeyStatus::HistoricalVerifyOnly), // fails require_active_signer
                signature_error: None,
                gates_passed: false,
                gate_failures: vec!["min_rows(10)".into()],
                git_provenance: Some(GitProvenance {
                    repo_id: "r1".into(),
                    remote_url: None,
                    branch: Some("main".into()),
                    commit_sha: "abc".into(),
                    author: None,
                    message: None,
                    dirty: true, // fails require_git_clean
                    subpath: None,
                }),
                branch_created_at: now - Duration::hours(30), // fails max_branch_age_hours=24
                now,
                approvals: vec!["alice".into(), "alice".into()], // only 1 distinct < 2
                schema_change_approved: false,
                author: Some("alice".into()),
                requested_by: None,
            },
        )
        .unwrap();

        assert!(!bad_report.passed);
        let rules: BTreeSet<&str> = bad_report
            .violations
            .iter()
            .map(|v| v.rule.as_str())
            .collect();
        assert!(rules.contains("require_active_signer"));
        assert!(rules.contains("require_gates_pass"));
        assert!(rules.contains("schema_change_policy"));
        assert!(rules.contains("max_row_delta_percent"));
        assert!(rules.contains("require_git_clean"));
        assert!(rules.contains("max_branch_age_hours"));
        assert!(rules.contains("require_approvals"));

        // Passing with additive nullable schema, active signer, clean git, fresh branch, 2 distinct approvers
        let good_report = evaluate_guardrails(
            &db,
            &GuardrailEvalInput {
                agent_approvers: Vec::new(),
                catalog_id: "site-a".into(),
                targets: vec![TargetGuardrailInput {
                    target: "mart.orders".into(),
                    schema_diff: additive_diff,
                    base_rows: Some(100),
                    head_rows: Some(115), // 15% <= 20%
                    weakened_checks: vec![],
                }],
                bundle_signed: true,
                signer_status: Some(KeyStatus::Active),
                signature_error: None,
                gates_passed: true,
                gate_failures: vec![],
                git_provenance: Some(GitProvenance {
                    repo_id: "r1".into(),
                    remote_url: None,
                    branch: Some("main".into()),
                    commit_sha: "abc".into(),
                    author: None,
                    message: None,
                    dirty: false,
                    subpath: None,
                }),
                branch_created_at: now - Duration::hours(2),
                now,
                approvals: vec!["alice".into(), "bob".into()],
                schema_change_approved: false,
                author: Some("charlie".into()),
                requested_by: None,
            },
        )
        .unwrap();
        assert!(
            good_report.passed,
            "violations={:?}",
            good_report.violations
        );

        // Self-approval excluded when require_independent_approver is enabled
        let self_approved = evaluate_guardrails(
            &db,
            &GuardrailEvalInput {
                agent_approvers: Vec::new(),
                catalog_id: "site-a".into(),
                targets: vec![TargetGuardrailInput {
                    target: "mart.orders".into(),
                    schema_diff: SchemaDiff::none(),
                    base_rows: Some(100),
                    head_rows: Some(105),
                    weakened_checks: vec![],
                }],
                bundle_signed: true,
                signer_status: Some(KeyStatus::Active),
                signature_error: None,
                gates_passed: true,
                gate_failures: vec![],
                git_provenance: None,
                branch_created_at: now - Duration::hours(1),
                now,
                approvals: vec!["alice".into(), "bob".into()],
                schema_change_approved: true,
                author: Some("alice".into()),
                requested_by: None,
            },
        )
        .unwrap();
        assert!(!self_approved.passed);
        assert!(self_approved
            .violations
            .iter()
            .any(|v| v.rule == "require_approvals" && v.message.contains("self-approval")));
    }
}

#[cfg(test)]
mod review_pending_tests {
    use super::*;

    fn v(rule: &str, msg: &str) -> GuardrailViolation {
        GuardrailViolation {
            rule: rule.into(),
            target: None,
            message: msg.into(),
        }
    }

    #[test]
    fn approvals_are_pending_review_but_gates_and_breaking_changes_are_not() {
        assert!(is_review_pending(&v(
            "require_approvals",
            "PR has 0 distinct approval(s), requires at least 1"
        )));
        assert!(is_review_pending(&v(
            "schema_change_policy",
            "schema change (additive_nullable) on t requires explicit independent approval"
        )));
        assert!(!is_review_pending(&v(
            "schema_change_policy",
            "breaking schema change on t is blocked"
        )));
        assert!(!is_review_pending(&v(
            "require_gates_pass",
            "quality gates failed: not_null(revenue)"
        )));
    }
}

#[cfg(test)]
mod weakened_check_tests {
    use super::*;
    use iceage_core::bundle::Manifest;
    use iceage_core::keyring::KeyStatus;

    fn manifest(v: serde_json::Value) -> Manifest {
        serde_json::from_value(v).unwrap()
    }

    fn base_manifest() -> Manifest {
        manifest(serde_json::json!({
            "name": "rev", "version": "1.0.0", "kind": "sql", "target": "mart.rev", "entrypoint": "q.sql",
            "gates": [
                {"check": "min_rows", "value": 100},
                {"check": "not_null", "column": "order_id"},
                {"check": "max_null_percent", "column": "region", "value": 5}
            ],
            "after": [{"check": "row_count_drop", "percent": 20.0}],
            "schema_contract": {"compatibility": "strict", "columns": [
                {"name": "order_id", "type": "long", "nullable": false},
                {"name": "region", "type": "string"}
            ]}
        }))
    }

    #[test]
    fn unchanged_or_stricter_checks_are_not_weakening() {
        let base = base_manifest();
        assert!(detect_weakened_checks(&base, &base).is_empty());
        let mut stricter = base_manifest();
        stricter.version = "1.1.0".into();
        stricter.gates[0] = serde_json::json!({"check": "min_rows", "value": 500});
        stricter.gates[2] =
            serde_json::json!({"check": "max_null_percent", "column": "region", "value": 1});
        assert!(detect_weakened_checks(&base, &stricter).is_empty());
    }

    #[test]
    fn removed_relaxed_gates_and_loosened_contracts_are_reported() {
        let base = base_manifest();
        let head = manifest(serde_json::json!({
            "name": "rev", "version": "2.0.0", "kind": "sql", "target": "mart.rev", "entrypoint": "q.sql",
            "gates": [
                {"check": "min_rows", "value": 10},
                {"check": "max_null_percent", "column": "region", "value": 50}
            ],
            "schema_contract": {"compatibility": "additive", "columns": [
                {"name": "order_id", "type": "long", "nullable": true}
            ]}
        }));
        let w = detect_weakened_checks(&base, &head);
        let items = &w["mart.rev"];
        let has = |needle: &str| items.iter().any(|i| i.contains(needle));
        assert!(has("quality gate relaxed: min_rows"), "{items:?}");
        assert!(has("quality gate removed: not_null"), "{items:?}");
        assert!(has("quality gate relaxed: max_null_percent"), "{items:?}");
        assert!(has("post-merge check removed: row_count_drop"), "{items:?}");
        assert!(has("schema contract column removed: region"), "{items:?}");
        assert!(has("order_id now allows NULL"), "{items:?}");
        assert!(
            has("schema contract loosened: strict -> additive"),
            "{items:?}"
        );
    }

    fn eval(db: &StateDb, approvals: Vec<String>) -> GuardrailReport {
        let now = Utc::now();
        evaluate_guardrails(
            db,
            &GuardrailEvalInput {
                agent_approvers: Vec::new(),
                catalog_id: "site-a".into(),
                targets: vec![TargetGuardrailInput {
                    target: "mart.rev".into(),
                    schema_diff: SchemaDiff::none(),
                    base_rows: Some(100),
                    head_rows: Some(100),
                    weakened_checks: vec!["quality gate removed: not_null(order_id)".into()],
                }],
                bundle_signed: true,
                signer_status: Some(KeyStatus::Active),
                signature_error: None,
                gates_passed: true,
                gate_failures: vec![],
                git_provenance: None,
                branch_created_at: now,
                now,
                approvals,
                schema_change_approved: false,
                author: Some("alice".into()),
                requested_by: None,
            },
        )
        .unwrap()
    }

    #[test]
    fn weakening_needs_an_approval_from_someone_other_than_the_author() {
        let db = StateDb::open_in_memory().unwrap();
        let none = eval(&db, vec![]);
        let v = none
            .violations
            .iter()
            .find(|v| v.rule == "check_weakening")
            .expect("weakened checks are a guardrail violation");
        assert!(is_review_pending(v), "an approval resolves it");
        assert!(v.message.contains("someone other than the author"));

        let self_only = eval(&db, vec!["alice".into()]);
        assert!(self_only
            .violations
            .iter()
            .any(|v| v.rule == "check_weakening"));

        let independent = eval(&db, vec!["bob".into()]);
        assert!(!independent
            .violations
            .iter()
            .any(|v| v.rule == "check_weakening"));
    }
}
