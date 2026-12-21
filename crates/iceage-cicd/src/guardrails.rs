use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use iceage_core::bundle::GitProvenance;
use iceage_core::keyring::KeyStatus;
use iceage_core::{IceAgeError, Result};
use iceage_storage::db::{GuardrailRecord, StateDb};
use iceage_storage::iceberg::IcebergSchema;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnDiff {
    pub name: String,
    pub data_type: String,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeChange {
    pub column: String,
    pub from_type: String,
    pub to_type: String,
    pub breaking: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaDiff {
    pub added_columns: Vec<ColumnDiff>,
    pub removed_columns: Vec<ColumnDiff>,
    pub type_changes: Vec<TypeChange>,
    pub nullability_tightened: Vec<String>,
    pub renamed_candidates: Vec<(String, String)>,
    pub has_breaking_changes: bool,
    pub has_any_changes: bool,
    /// `"none" | "additive_nullable" | "breaking"`
    pub classification: String,
}

impl SchemaDiff {
    pub fn none() -> Self {
        Self {
            classification: "none".to_string(),
            ..Default::default()
        }
    }
}

pub fn compute_schema_diff(
    base: Option<&IcebergSchema>,
    head: Option<&IcebergSchema>,
) -> SchemaDiff {
    let (Some(b), Some(h)) = (base, head) else {
        return SchemaDiff::none();
    };

    let base_map: BTreeMap<&str, _> = b.fields.iter().map(|f| (f.name.as_str(), f)).collect();
    let head_map: BTreeMap<&str, _> = h.fields.iter().map(|f| (f.name.as_str(), f)).collect();

    let mut added_columns = Vec::new();
    let mut removed_columns = Vec::new();
    let mut type_changes = Vec::new();
    let mut nullability_tightened = Vec::new();
    let mut has_breaking = false;

    for f in &h.fields {
        let h_type = format_iceberg_type(&f.field_type);
        match base_map.get(f.name.as_str()) {
            None => {
                if f.required {
                    has_breaking = true;
                }
                added_columns.push(ColumnDiff {
                    name: f.name.clone(),
                    data_type: h_type,
                    required: f.required,
                });
            }
            Some(bf) => {
                let b_type = format_iceberg_type(&bf.field_type);
                if b_type != h_type {
                    let breaking = !is_widening_type_change(&b_type, &h_type);
                    if breaking {
                        has_breaking = true;
                    }
                    type_changes.push(TypeChange {
                        column: f.name.clone(),
                        from_type: b_type,
                        to_type: h_type,
                        breaking,
                    });
                }
                if !bf.required && f.required {
                    has_breaking = true;
                    nullability_tightened.push(f.name.clone());
                }
            }
        }
    }

    for f in &b.fields {
        if !head_map.contains_key(f.name.as_str()) {
            has_breaking = true;
            removed_columns.push(ColumnDiff {
                name: f.name.clone(),
                data_type: format_iceberg_type(&f.field_type),
                required: f.required,
            });
        }
    }

    // Heuristic rename detection when columns are both removed and added with matching type
    let mut renamed_candidates = Vec::new();
    for rem in &removed_columns {
        if let Some(add) = added_columns.iter().find(|a| a.data_type == rem.data_type) {
            renamed_candidates.push((rem.name.clone(), add.name.clone()));
        }
    }

    let has_any = !added_columns.is_empty()
        || !removed_columns.is_empty()
        || !type_changes.is_empty()
        || !nullability_tightened.is_empty();

    let classification = if !has_any {
        "none"
    } else if has_breaking {
        "breaking"
    } else {
        "additive_nullable"
    }
    .to_string();

    SchemaDiff {
        added_columns,
        removed_columns,
        type_changes,
        nullability_tightened,
        renamed_candidates,
        has_breaking_changes: has_breaking,
        has_any_changes: has_any,
        classification,
    }
}

fn format_iceberg_type(v: &serde_json::Value) -> String {
    match v.as_str() {
        Some(s) => s.trim().to_ascii_lowercase(),
        None => v.to_string(),
    }
}

fn is_widening_type_change(from_t: &str, to_t: &str) -> bool {
    matches!(
        (from_t, to_t),
        ("int", "long")
            | ("float", "double")
            | ("date", "timestamp")
            | ("date", "timestamptz")
            | ("timestamp", "timestamptz")
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertGuardrailRequest {
    pub scope: String,
    #[serde(default = "default_true")]
    pub require_signed_bundle: bool,
    #[serde(default)]
    pub require_active_signer: bool,
    #[serde(default = "default_true")]
    pub require_gates_pass: bool,
    #[serde(default = "default_schema_policy")]
    pub schema_change_policy: String,
    #[serde(default)]
    pub max_row_delta_percent: Option<f64>,
    #[serde(default)]
    pub require_git_clean: bool,
    #[serde(default = "default_branch_age")]
    pub max_branch_age_hours: i64,
    #[serde(default)]
    pub require_approvals: i64,
    #[serde(default)]
    pub require_independent_approver: bool,
}

fn default_true() -> bool {
    true
}
fn default_schema_policy() -> String {
    "require_approval".to_string()
}
fn default_branch_age() -> i64 {
    24
}

pub fn validate_scope(scope: &str) -> Result<&str> {
    let trimmed = scope.trim();
    if trimmed == "global"
        || trimmed.starts_with("catalog:") && trimmed.len() > "catalog:".len()
        || trimmed.starts_with("ns:") && trimmed.len() > "ns:".len()
        || trimmed.starts_with("table:") && trimmed.len() > "table:".len()
    {
        return Ok(trimmed);
    }
    Err(IceAgeError::InvalidInput(format!(
        "invalid guardrail scope {scope:?} (expected global, catalog:<id>, ns:<ns>, or table:<fqn>)"
    )))
}

pub fn validate_schema_change_policy(policy: &str) -> Result<&str> {
    match policy {
        "allow" | "require_approval" | "block_breaking" => Ok(policy),
        other => Err(IceAgeError::InvalidInput(format!(
            "invalid schema_change_policy {other:?} (expected allow|require_approval|block_breaking)"
        ))),
    }
}

pub fn upsert_guardrail(db: &StateDb, req: UpsertGuardrailRequest) -> Result<GuardrailRecord> {
    let scope = validate_scope(&req.scope)?.to_string();
    let policy = validate_schema_change_policy(&req.schema_change_policy)?.to_string();
    if req.max_branch_age_hours <= 0 {
        return Err(IceAgeError::InvalidInput(
            "max_branch_age_hours must be > 0".into(),
        ));
    }
    if req.require_approvals < 0 {
        return Err(IceAgeError::InvalidInput(
            "require_approvals must be >= 0".into(),
        ));
    }
    if let Some(pct) = req.max_row_delta_percent {
        if pct < 0.0 || !pct.is_finite() {
            return Err(IceAgeError::InvalidInput(
                "max_row_delta_percent must be >= 0".into(),
            ));
        }
    }

    let existing_id = db
        .list_guardrails()?
        .into_iter()
        .find(|g| g.scope == scope)
        .map(|g| g.id);

    let rec = GuardrailRecord {
        id: existing_id.unwrap_or_else(StateDb::new_id),
        scope,
        require_signed_bundle: req.require_signed_bundle,
        require_active_signer: req.require_active_signer,
        require_gates_pass: req.require_gates_pass,
        schema_change_policy: policy,
        max_row_delta_percent: req.max_row_delta_percent,
        require_git_clean: req.require_git_clean,
        max_branch_age_hours: req.max_branch_age_hours,
        require_approvals: req.require_approvals,
        require_independent_approver: req.require_independent_approver,
        updated_at: Utc::now().to_rfc3339(),
    };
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
    let all = db.list_guardrails()?;
    let by_scope: BTreeMap<&str, &GuardrailRecord> =
        all.iter().map(|g| (g.scope.as_str(), g)).collect();

    if let Some(fqn) = target_fqn {
        let tbl_scope = format!("table:{fqn}");
        if let Some(g) = by_scope.get(tbl_scope.as_str()) {
            return Ok((*g).clone());
        }
        if let Some((ns, _)) = fqn.rsplit_once('.') {
            let ns_scope = format!("ns:{ns}");
            if let Some(g) = by_scope.get(ns_scope.as_str()) {
                return Ok((*g).clone());
            }
        }
    }

    let cat_scope = format!("catalog:{catalog_id}");
    if let Some(g) = by_scope.get(cat_scope.as_str()) {
        return Ok((*g).clone());
    }
    if let Some(g) = by_scope.get("global") {
        return Ok((*g).clone());
    }

    Ok(GuardrailRecord {
        id: "guardrail-default".into(),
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
        updated_at: Utc::now().to_rfc3339(),
    })
}

/// Resolve effective guardrail across all PR targets (most specific per target, taking the
/// strictest combination when multiple targets have distinct overrides).
pub fn resolve_guardrail(
    db: &StateDb,
    catalog_id: &str,
    targets: &[String],
) -> Result<GuardrailRecord> {
    if targets.is_empty() {
        return resolve_guardrail_for_target(db, catalog_id, None);
    }
    if targets.len() == 1 {
        return resolve_guardrail_for_target(db, catalog_id, Some(&targets[0]));
    }
    let mut resolved: Vec<GuardrailRecord> = Vec::with_capacity(targets.len());
    for t in targets {
        resolved.push(resolve_guardrail_for_target(db, catalog_id, Some(t))?);
    }
    let mut merged = resolved[0].clone();
    let scopes: BTreeSet<String> = resolved.iter().map(|g| g.scope.clone()).collect();
    if scopes.len() > 1 {
        merged.scope = scopes.into_iter().collect::<Vec<_>>().join(",");
    }
    for g in &resolved[1..] {
        merged.require_signed_bundle |= g.require_signed_bundle;
        merged.require_active_signer |= g.require_active_signer;
        merged.require_gates_pass |= g.require_gates_pass;
        merged.require_git_clean |= g.require_git_clean;
        merged.max_branch_age_hours = merged.max_branch_age_hours.min(g.max_branch_age_hours);
        merged.require_approvals = merged.require_approvals.max(g.require_approvals);
        merged.require_independent_approver |= g.require_independent_approver;
        merged.max_row_delta_percent = match (merged.max_row_delta_percent, g.max_row_delta_percent)
        {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        merged.schema_change_policy =
            stricter_schema_policy(&merged.schema_change_policy, &g.schema_change_policy)
                .to_string();
    }
    Ok(merged)
}

fn stricter_schema_policy<'a>(a: &'a str, b: &'a str) -> &'a str {
    fn rank(p: &str) -> u8 {
        match p {
            "block_breaking" => 3,
            "require_approval" => 2,
            _ => 1,
        }
    }
    if rank(a) >= rank(b) {
        a
    } else {
        b
    }
}

#[derive(Debug, Clone)]
pub struct TargetGuardrailInput {
    pub target: String,
    pub schema_diff: SchemaDiff,
    pub base_rows: Option<i64>,
    pub head_rows: Option<i64>,
    /// Quality gates, post-merge checks or schema-contract entries this change removes or
    /// relaxes compared with the code on `main` (see [`detect_weakened_checks`]).
    pub weakened_checks: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct GuardrailEvalInput {
    pub catalog_id: String,
    pub targets: Vec<TargetGuardrailInput>,
    pub bundle_signed: bool,
    pub signer_status: Option<KeyStatus>,
    pub signature_error: Option<String>,
    pub gates_passed: bool,
    pub gate_failures: Vec<String>,
    pub git_provenance: Option<GitProvenance>,
    pub branch_created_at: DateTime<Utc>,
    pub now: DateTime<Utc>,
    pub approvals: Vec<String>,
    pub schema_change_approved: bool,
    pub author: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuardrailViolation {
    pub rule: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub message: String,
}

/// True for violations that an approval resolves (too few approvals, or a schema change under
/// `require_approval` that has not been approved yet), as opposed to ones no review can fix
/// (failed gates, bad signatures, breaking changes under `block_breaking`).
pub fn is_review_pending(v: &GuardrailViolation) -> bool {
    v.rule == "require_approvals"
        || v.rule == "check_weakening"
        || (v.rule == "schema_change_policy" && v.message.contains("requires explicit"))
}

fn describe_gate(g: &serde_json::Value) -> String {
    let check = g.get("check").and_then(|v| v.as_str()).unwrap_or("?");
    let col = g.get("column").and_then(|v| v.as_str());
    let val = g
        .get("value")
        .or_else(|| g.get("max_percent"))
        .map(|v| v.to_string());
    match (check, col, val) {
        ("sql_assert", _, _) => format!(
            "sql_assert({})",
            g.get("sql").and_then(|v| v.as_str()).unwrap_or("")
        ),
        ("plugin", _, _) => format!(
            "plugin({}/{})",
            g.get("plugin").and_then(|v| v.as_str()).unwrap_or("?"),
            g.get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("quality_check")
        ),
        (c, Some(col), Some(v)) => format!("{c}({col}, {v})"),
        (c, Some(col), None) => format!("{c}({col})"),
        (c, None, Some(v)) => format!("{c}({v})"),
        (c, None, None) => c.to_string(),
    }
}

/// Is `head` at least as strict as `base` for the same check and column?
fn gate_at_least_as_strict(base: &serde_json::Value, head: &serde_json::Value) -> bool {
    let num = |g: &serde_json::Value, k: &str| g.get(k).and_then(|v| v.as_f64());
    match base.get("check").and_then(|v| v.as_str()) {
        Some("min_rows") => match (num(base, "value"), num(head, "value")) {
            (Some(b), Some(h)) => h >= b,
            _ => false,
        },
        Some("max_null_percent") => {
            let b = num(base, "max_percent").or_else(|| num(base, "value"));
            let h = num(head, "max_percent").or_else(|| num(head, "value"));
            matches!((b, h), (Some(b), Some(h)) if h <= b)
        }
        _ => false,
    }
}

fn contract_rank(c: &str) -> u8 {
    match c {
        "strict" => 3,
        "additive" => 2,
        _ => 1,
    }
}

/// Compare the code on `main` (`base`) with a proposed change (`head`) and list, per target,
/// every quality gate that was removed or relaxed, every post-merge (`after`) check that was
/// removed, and every schema-contract column removed or compatibility level loosened.
/// Weakening the checks that protect a table needs an independent approval.
pub fn detect_weakened_checks(
    base: &iceage_core::bundle::Manifest,
    head: &iceage_core::bundle::Manifest,
) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let base_outs = base.resolved_outputs().unwrap_or_default();
    let head_outs = head.resolved_outputs().unwrap_or_default();
    for bo in &base_outs {
        let Some(ho) = head_outs.iter().find(|h| h.target == bo.target) else {
            continue;
        };
        let mut found = Vec::new();
        for g in &bo.gates {
            if ho.gates.contains(g) {
                continue;
            }
            let same_kind: Vec<&serde_json::Value> = ho
                .gates
                .iter()
                .filter(|h| h.get("check") == g.get("check") && h.get("column") == g.get("column"))
                .collect();
            if same_kind.iter().any(|h| gate_at_least_as_strict(g, h)) {
                continue;
            }
            match same_kind.first() {
                Some(h) => found.push(format!(
                    "quality gate relaxed: {} -> {}",
                    describe_gate(g),
                    describe_gate(h)
                )),
                None => found.push(format!("quality gate removed: {}", describe_gate(g))),
            }
        }
        if !found.is_empty() {
            out.entry(bo.target.clone()).or_default().extend(found);
        }
    }
    let primary = head
        .targets()
        .into_iter()
        .next()
        .or_else(|| base.targets().into_iter().next())
        .unwrap_or_default();
    let mut found = Vec::new();
    for rule in &base.after {
        if !head.after.contains(rule) {
            found.push(format!(
                "post-merge check removed: {}{}",
                rule.check,
                rule.column
                    .as_deref()
                    .map(|c| format!("({c})"))
                    .unwrap_or_default()
            ));
        }
    }
    match (&base.schema_contract, &head.schema_contract) {
        (Some(_), None) => found.push("schema contract removed".to_string()),
        (Some(b), Some(h)) => {
            for c in &b.columns {
                if !h.columns.iter().any(|hc| hc.name == c.name) {
                    found.push(format!("schema contract column removed: {}", c.name));
                } else if let Some(hc) = h.columns.iter().find(|hc| hc.name == c.name) {
                    if !c.nullable && hc.nullable {
                        found.push(format!("schema contract column {} now allows NULL", c.name));
                    }
                }
            }
            if contract_rank(&h.compatibility) < contract_rank(&b.compatibility) {
                found.push(format!(
                    "schema contract loosened: {} -> {}",
                    b.compatibility, h.compatibility
                ));
            }
        }
        _ => {}
    }
    if !found.is_empty() {
        out.entry(primary).or_default().extend(found);
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuardrailReport {
    pub passed: bool,
    pub policy_scope: String,
    pub effective_policy: GuardrailRecord,
    pub violations: Vec<GuardrailViolation>,
    pub branch_age_hours: f64,
    pub max_observed_row_delta_percent: Option<f64>,
}

pub fn evaluate_guardrails(db: &StateDb, input: &GuardrailEvalInput) -> Result<GuardrailReport> {
    let target_names: Vec<String> = input.targets.iter().map(|t| t.target.clone()).collect();
    let policy = resolve_guardrail(db, &input.catalog_id, &target_names)?;

    let mut violations = Vec::new();
    let author_norm = input
        .author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut self_approvals_filtered = 0usize;
    let distinct_approvers: BTreeSet<&str> = input
        .approvals
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .filter(|approver| {
            if policy.require_independent_approver {
                if let Some(author) = author_norm {
                    if approver.eq_ignore_ascii_case(author) {
                        self_approvals_filtered += 1;
                        return false;
                    }
                }
            }
            true
        })
        .collect();
    let effective_schema_approved = if policy.require_independent_approver && author_norm.is_some()
    {
        !distinct_approvers.is_empty()
    } else {
        input.schema_change_approved || !distinct_approvers.is_empty()
    };

    // 1. require_signed_bundle (+ require_active_signer)
    if policy.require_signed_bundle {
        if let Some(ref sig_err) = input.signature_error {
            violations.push(GuardrailViolation {
                rule: "require_signed_bundle".into(),
                target: None,
                message: format!("bundle signature invalid: {sig_err}"),
            });
        } else if !input.bundle_signed {
            violations.push(GuardrailViolation {
                rule: "require_signed_bundle".into(),
                target: None,
                message: "bundle must be signed by a trusted Ed25519 key".into(),
            });
        } else {
            match input.signer_status {
                Some(KeyStatus::Active) => {}
                Some(KeyStatus::HistoricalVerifyOnly) => {
                    if policy.require_active_signer {
                        violations.push(GuardrailViolation {
                            rule: "require_active_signer".into(),
                            target: None,
                            message:
                                "signer key is HISTORICAL_VERIFY_ONLY; an ACTIVE signer is required"
                                    .into(),
                        });
                    }
                }
                Some(KeyStatus::Revoked) => {
                    violations.push(GuardrailViolation {
                        rule: "require_signed_bundle".into(),
                        target: None,
                        message: "bundle signer key has been REVOKED".into(),
                    });
                }
                None => {
                    violations.push(GuardrailViolation {
                        rule: "require_signed_bundle".into(),
                        target: None,
                        message: "bundle signer is not registered in keyring".into(),
                    });
                }
            }
        }
    }

    // 2. require_gates_pass
    if policy.require_gates_pass && !input.gates_passed {
        let detail = if input.gate_failures.is_empty() {
            "quality gates or CI checks did not pass".to_string()
        } else {
            format!("quality gates failed: {}", input.gate_failures.join(", "))
        };
        violations.push(GuardrailViolation {
            rule: "require_gates_pass".into(),
            target: None,
            message: detail,
        });
    }

    // 3. schema_change_policy & 4. max_row_delta_percent (per-target using target's own resolved policy)
    let mut max_observed_delta: Option<f64> = None;
    for t in &input.targets {
        let t_policy = resolve_guardrail_for_target(db, &input.catalog_id, Some(&t.target))?;

        if t.schema_diff.has_any_changes {
            match t_policy.schema_change_policy.as_str() {
                "allow" => {}
                "block_breaking" => {
                    if t.schema_diff.has_breaking_changes {
                        violations.push(GuardrailViolation {
                            rule: "schema_change_policy".into(),
                            target: Some(t.target.clone()),
                            message: format!(
                                "breaking schema changes blocked on {} (removed={}, type_changes={}, nullability={})",
                                t.target,
                                t.schema_diff.removed_columns.len(),
                                t.schema_diff.type_changes.iter().filter(|c| c.breaking).count(),
                                t.schema_diff.nullability_tightened.len()
                            ),
                        });
                    }
                }
                "require_approval" => {
                    if !effective_schema_approved {
                        violations.push(GuardrailViolation {
                            rule: "schema_change_policy".into(),
                            target: Some(t.target.clone()),
                            message: format!(
                                "schema change ({}) on {} requires explicit{} approval",
                                t.schema_diff.classification,
                                t.target,
                                if policy.require_independent_approver {
                                    " independent"
                                } else {
                                    ""
                                }
                            ),
                        });
                    }
                }
                _ => {}
            }
        }

        if let (Some(base_r), Some(head_r)) = (t.base_rows, t.head_rows) {
            if base_r > 0 {
                let delta_pct = ((head_r - base_r).abs() as f64 / base_r as f64) * 100.0;
                max_observed_delta =
                    Some(max_observed_delta.map_or(delta_pct, |cur| cur.max(delta_pct)));
                if let Some(max_allowed) = t_policy.max_row_delta_percent {
                    if delta_pct > max_allowed {
                        violations.push(GuardrailViolation {
                            rule: "max_row_delta_percent".into(),
                            target: Some(t.target.clone()),
                            message: format!(
                                "row count on {} changed by {:.2}% (base={}, head={}), exceeding limit of {:.2}%",
                                t.target, delta_pct, base_r, head_r, max_allowed
                            ),
                        });
                    }
                }
            }
        }
    }

    // 4b. Weakened checks always need an approval from someone other than the author,
    // whatever the table's policy says.
    let independent_approvers = input
        .approvals
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .filter(|a| author_norm.is_none_or(|au| !a.eq_ignore_ascii_case(au)))
        .count();
    for t in &input.targets {
        if !t.weakened_checks.is_empty() && independent_approvers == 0 {
            violations.push(GuardrailViolation {
                rule: "check_weakening".into(),
                target: Some(t.target.clone()),
                message: format!(
                    "{}: checks weakened ({}); needs an approval from someone other than the author",
                    t.target,
                    t.weakened_checks.join("; ")
                ),
            });
        }
    }

    // 5. require_git_clean
    if policy.require_git_clean {
        if let Some(ref git) = input.git_provenance {
            if git.dirty {
                violations.push(GuardrailViolation {
                    rule: "require_git_clean".into(),
                    target: None,
                    message: format!(
                        "Git working tree for repo '{}' was dirty at package time",
                        git.repo_id
                    ),
                });
            }
        }
    }

    // 6. max_branch_age_hours
    let age_secs = (input.now - input.branch_created_at).num_seconds().max(0);
    let branch_age_hours = age_secs as f64 / 3600.0;
    if branch_age_hours > policy.max_branch_age_hours as f64 {
        violations.push(GuardrailViolation {
            rule: "max_branch_age_hours".into(),
            target: None,
            message: format!(
                "ephemeral branch age {:.2}h exceeds max_branch_age_hours ({}h); rebase/recheck required",
                branch_age_hours, policy.max_branch_age_hours
            ),
        });
    }

    // 7. require_approvals
    if (distinct_approvers.len() as i64) < policy.require_approvals {
        let suffix = if self_approvals_filtered > 0 {
            format!(
                " ({self_approvals_filtered} self-approval(s) excluded by require_independent_approver)"
            )
        } else {
            String::new()
        };
        violations.push(GuardrailViolation {
            rule: "require_approvals".into(),
            target: None,
            message: format!(
                "PR has {} distinct approval(s), requires at least {}{}",
                distinct_approvers.len(),
                policy.require_approvals,
                suffix
            ),
        });
    }

    Ok(GuardrailReport {
        passed: violations.is_empty(),
        policy_scope: policy.scope.clone(),
        effective_policy: policy,
        violations,
        branch_age_hours,
        max_observed_row_delta_percent: max_observed_delta,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use iceage_storage::iceberg::IcebergField;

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
