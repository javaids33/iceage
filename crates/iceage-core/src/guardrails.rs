//! Guardrail rules for data pull requests: schema diff classification, weakened-check detection,
//! policy resolution by scope and the evaluation itself.
//!
//! These are pure functions over plain data. `iceage-cicd` wraps them with the state database
//! (`iceage_cicd::guardrails`), and the in-browser playground calls them directly, so both apply
//! exactly the same rules.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::bundle::{GitProvenance, Manifest};
use crate::keyring::KeyStatus;
use crate::{IceAgeError, Result};

/// A stored guardrail policy for one scope (`global`, `catalog:<id>`, `ns:<ns>`, `table:<fqn>`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuardrailRecord {
    pub id: String,
    pub scope: String,
    pub require_signed_bundle: bool,
    pub require_active_signer: bool,
    pub require_gates_pass: bool,
    pub schema_change_policy: String,
    pub max_row_delta_percent: Option<f64>,
    pub require_git_clean: bool,
    pub max_branch_age_hours: i64,
    pub require_approvals: i64,
    #[serde(default)]
    pub require_independent_approver: bool,
    /// Approvals needed from non-agent (human) approvers; agent approvals still count toward
    /// `require_approvals`.
    #[serde(default)]
    pub require_human_approvals: i64,
    pub updated_at: String,
}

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

/// One column of a snapshot schema, as the schema diff sees it. `field_type` is the Iceberg type
/// as JSON (a string such as `"long"` for primitives).
#[derive(Debug, Clone, Copy)]
pub struct SchemaFieldRef<'a> {
    pub name: &'a str,
    pub field_type: &'a serde_json::Value,
    pub required: bool,
}

/// Classify the change between two snapshot schemas (`None` on either side means "no diff").
pub fn compute_field_diff(
    base: Option<&[SchemaFieldRef<'_>]>,
    head: Option<&[SchemaFieldRef<'_>]>,
) -> SchemaDiff {
    let (Some(b), Some(h)) = (base, head) else {
        return SchemaDiff::none();
    };

    let base_map: BTreeMap<&str, &SchemaFieldRef<'_>> = b.iter().map(|f| (f.name, f)).collect();
    let head_map: BTreeMap<&str, &SchemaFieldRef<'_>> = h.iter().map(|f| (f.name, f)).collect();

    let mut added_columns = Vec::new();
    let mut removed_columns = Vec::new();
    let mut type_changes = Vec::new();
    let mut nullability_tightened = Vec::new();
    let mut has_breaking = false;

    for f in h {
        let h_type = format_iceberg_type(f.field_type);
        match base_map.get(f.name) {
            None => {
                if f.required {
                    has_breaking = true;
                }
                added_columns.push(ColumnDiff {
                    name: f.name.to_string(),
                    data_type: h_type,
                    required: f.required,
                });
            }
            Some(bf) => {
                let b_type = format_iceberg_type(bf.field_type);
                if b_type != h_type {
                    let breaking = !is_widening_type_change(&b_type, &h_type);
                    if breaking {
                        has_breaking = true;
                    }
                    type_changes.push(TypeChange {
                        column: f.name.to_string(),
                        from_type: b_type,
                        to_type: h_type,
                        breaking,
                    });
                }
                if !bf.required && f.required {
                    has_breaking = true;
                    nullability_tightened.push(f.name.to_string());
                }
            }
        }
    }

    for f in b {
        if !head_map.contains_key(f.name) {
            has_breaking = true;
            removed_columns.push(ColumnDiff {
                name: f.name.to_string(),
                data_type: format_iceberg_type(f.field_type),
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

/// Parse `decimal(P, S)` (spaces allowed anywhere) into `(P, S)`.
fn parse_decimal(t: &str) -> Option<(u32, u32)> {
    let compact: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    let inner = compact.strip_prefix("decimal(")?.strip_suffix(')')?;
    let (p, s) = inner.split_once(',')?;
    Some((p.parse().ok()?, s.parse().ok()?))
}

/// Whether changing a column from `from_t` to `to_t` is a valid type promotion in Iceberg format
/// v2 (spec, "Schema Evolution"): `int` to `long`, `float` to `double`, and `decimal(P, S)` to
/// `decimal(P', S)` with `P' > P` (same scale). Anything else is breaking.
///
/// `date` to `timestamp` / `timestamp_ns` is a valid promotion only in format v3. IceAge's
/// native reader and writer are v2-only, so it counts as breaking here; it may be allowed when
/// v3 is supported. `timestamp` to `timestamptz` is never a promotion.
fn is_widening_type_change(from_t: &str, to_t: &str) -> bool {
    if matches!((from_t, to_t), ("int", "long") | ("float", "double")) {
        return true;
    }
    match (parse_decimal(from_t), parse_decimal(to_t)) {
        (Some((p, s)), Some((p2, s2))) => s == s2 && p2 > p,
        _ => false,
    }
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
    #[serde(default)]
    pub require_human_approvals: i64,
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

/// Validate an upsert request and build the record to store under `id`.
pub fn guardrail_from_request(
    req: UpsertGuardrailRequest,
    id: String,
    updated_at: String,
) -> Result<GuardrailRecord> {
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
    if req.require_human_approvals < 0 {
        return Err(IceAgeError::InvalidInput(
            "require_human_approvals must be >= 0".into(),
        ));
    }
    if let Some(pct) = req.max_row_delta_percent {
        if pct < 0.0 || !pct.is_finite() {
            return Err(IceAgeError::InvalidInput(
                "max_row_delta_percent must be >= 0".into(),
            ));
        }
    }
    Ok(GuardrailRecord {
        id,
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
        require_human_approvals: req.require_human_approvals,
        updated_at,
    })
}

/// The policy that applies when no stored guardrail matches.
pub fn default_guardrail() -> GuardrailRecord {
    GuardrailRecord {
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
        require_human_approvals: 0,
        updated_at: Utc::now().to_rfc3339(),
    }
}

/// Resolve the most specific guardrail matching `(catalog_id, target_fqn)` among `all`:
/// `table:<fqn>` > `ns:<ns>` > `catalog:<id>` > `global` > [`default_guardrail`].
pub fn resolve_for_target(
    all: &[GuardrailRecord],
    catalog_id: &str,
    target_fqn: Option<&str>,
) -> GuardrailRecord {
    let by_scope: BTreeMap<&str, &GuardrailRecord> =
        all.iter().map(|g| (g.scope.as_str(), g)).collect();

    if let Some(fqn) = target_fqn {
        let tbl_scope = format!("table:{fqn}");
        if let Some(g) = by_scope.get(tbl_scope.as_str()) {
            return (*g).clone();
        }
        if let Some((ns, _)) = fqn.rsplit_once('.') {
            let ns_scope = format!("ns:{ns}");
            if let Some(g) = by_scope.get(ns_scope.as_str()) {
                return (*g).clone();
            }
        }
    }

    let cat_scope = format!("catalog:{catalog_id}");
    if let Some(g) = by_scope.get(cat_scope.as_str()) {
        return (*g).clone();
    }
    if let Some(g) = by_scope.get("global") {
        return (*g).clone();
    }
    default_guardrail()
}

/// Resolve the effective guardrail across all PR targets (most specific per target, taking the
/// strictest combination when multiple targets have distinct overrides).
pub fn resolve(all: &[GuardrailRecord], catalog_id: &str, targets: &[String]) -> GuardrailRecord {
    if targets.is_empty() {
        return resolve_for_target(all, catalog_id, None);
    }
    if targets.len() == 1 {
        return resolve_for_target(all, catalog_id, Some(&targets[0]));
    }
    let resolved: Vec<GuardrailRecord> = targets
        .iter()
        .map(|t| resolve_for_target(all, catalog_id, Some(t)))
        .collect();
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
        merged.require_human_approvals = merged
            .require_human_approvals
            .max(g.require_human_approvals);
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
    merged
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
    /// The subset of `approvals` given with an agent token (they do not count toward
    /// `require_human_approvals`).
    pub agent_approvers: Vec<String>,
    pub schema_change_approved: bool,
    pub author: Option<String>,
    /// For a PR an agent opened (author `agent:...`): the person or token that asked for it. Their
    /// approval does not count as the human approval such a PR always needs.
    pub requested_by: Option<String>,
}

/// Authors of PRs that a model wrote. Such a PR always needs one human approval from someone
/// other than the person who asked for it, whatever the guardrail says.
pub fn is_agent_author(author: &str) -> bool {
    author
        .trim()
        .get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case("agent:"))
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
        || v.rule == "require_human_approvals"
        || v.rule == "agent_pr_human_approval"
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
pub fn detect_weakened_checks(base: &Manifest, head: &Manifest) -> BTreeMap<String, Vec<String>> {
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

/// Evaluate every guardrail for one PR candidate against the stored policies `all`.
pub fn evaluate(all: &[GuardrailRecord], input: &GuardrailEvalInput) -> GuardrailReport {
    let target_names: Vec<String> = input.targets.iter().map(|t| t.target.clone()).collect();
    let policy = resolve(all, &input.catalog_id, &target_names);

    let mut violations = Vec::new();
    let author_norm = input
        .author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut self_approvals_filtered = 0usize;
    // Names compare without letter case everywhere: "Alice" and "alice" are one approver.
    let distinct_approvers: BTreeSet<String> = input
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
        .map(str::to_ascii_lowercase)
        .collect();
    // People only: an agent's approval never stands in for a person's.
    let human_approvers = distinct_approvers
        .iter()
        .filter(|a| {
            !is_agent_author(a)
                && !input
                    .agent_approvers
                    .iter()
                    .any(|g| g.trim().eq_ignore_ascii_case(a))
        })
        .count();
    // A schema change under `require_approval` needs a person's approval. Callers that pass no
    // approver names (only the flag) keep the flag.
    let effective_schema_approved = if policy.require_independent_approver && author_norm.is_some()
    {
        human_approvers > 0
    } else {
        human_approvers > 0 || (input.schema_change_approved && input.approvals.is_empty())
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
        let t_policy = resolve_for_target(all, &input.catalog_id, Some(&t.target));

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
                "require_approval" if !effective_schema_approved => {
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

    // 8. require_human_approvals
    if (human_approvers as i64) < policy.require_human_approvals {
        violations.push(GuardrailViolation {
            rule: "require_human_approvals".into(),
            target: None,
            message: format!(
                "PR has {human_approvers} human approval(s), requires at least {} (agent approvals do not count)",
                policy.require_human_approvals
            ),
        });
    }

    // 9. A PR a model wrote needs a person, whatever the policy: one approval that is neither an
    //    agent's nor from whoever asked the agent for this PR.
    if author_norm.is_some_and(is_agent_author) {
        let requester = input
            .requested_by
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let people = input
            .approvals
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .filter(|a| {
                !input
                    .agent_approvers
                    .iter()
                    .any(|g| g.trim().eq_ignore_ascii_case(a))
            })
            .filter(|a| !is_agent_author(a))
            .filter(|a| author_norm.is_none_or(|au| !a.eq_ignore_ascii_case(au)))
            .filter(|a| requester.is_none_or(|r| !a.eq_ignore_ascii_case(r)))
            .collect::<BTreeSet<_>>()
            .len();
        if people == 0 {
            violations.push(GuardrailViolation {
                rule: "agent_pr_human_approval".into(),
                target: None,
                message: format!(
                    "an agent wrote this PR, so it needs an approval from a person{}; agent \
                     approvals do not count",
                    requester
                        .map(|r| format!(" other than {r}, who asked for it"))
                        .unwrap_or_default()
                ),
            });
        }
    }

    GuardrailReport {
        passed: violations.is_empty(),
        policy_scope: policy.scope.clone(),
        effective_policy: policy,
        violations,
        branch_age_hours,
        max_observed_row_delta_percent: max_observed_delta,
    }
}

/// Recover the signer state recorded in an earlier report (used when approvals change and the
/// guardrails are re-evaluated without re-verifying the bundle).
pub fn infer_signer_state_from_report(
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

#[cfg(test)]
mod type_change_tests {
    use super::*;

    #[test]
    fn allows_the_v2_promotions() {
        for (a, b) in [
            ("int", "long"),
            ("float", "double"),
            ("decimal(10,2)", "decimal(12,2)"),
            ("decimal(10, 2)", "decimal(12,2)"),
            ("decimal( 9 , 0 )", "decimal(38, 0)"),
        ] {
            assert!(is_widening_type_change(a, b), "{a} -> {b}");
        }
    }

    #[test]
    fn refuses_everything_else() {
        for (a, b) in [
            ("long", "int"),
            ("double", "float"),
            ("int", "double"),
            ("date", "timestamp"),
            ("date", "timestamptz"),
            ("date", "timestamp_ns"),
            ("timestamp", "timestamptz"),
            ("timestamptz", "timestamp"),
            ("decimal(12,2)", "decimal(10,2)"),
            ("decimal(10,2)", "decimal(10,2)"),
            ("decimal(10,2)", "decimal(12,3)"),
            ("decimal(10,2)", "long"),
            ("int", "decimal(10,0)"),
            ("decimal(x,2)", "decimal(12,2)"),
        ] {
            assert!(!is_widening_type_change(a, b), "{a} -> {b}");
        }
    }

    #[test]
    fn parses_decimal_with_spaces() {
        assert_eq!(parse_decimal("decimal(10, 2)"), Some((10, 2)));
        assert_eq!(parse_decimal("decimal(10,2"), None);
    }
}

#[cfg(test)]
mod human_approval_tests {
    use super::*;

    fn policy(scope: &str, approvals: i64, human: i64, independent: bool) -> GuardrailRecord {
        GuardrailRecord {
            scope: scope.into(),
            require_signed_bundle: false,
            require_approvals: approvals,
            require_human_approvals: human,
            require_independent_approver: independent,
            ..default_guardrail()
        }
    }

    fn input(approvals: &[&str], agents: &[&str], author: &str) -> GuardrailEvalInput {
        GuardrailEvalInput {
            catalog_id: "c".into(),
            targets: vec![TargetGuardrailInput {
                target: "ns.t".into(),
                schema_diff: SchemaDiff::none(),
                base_rows: None,
                head_rows: None,
                weakened_checks: vec![],
            }],
            bundle_signed: true,
            signer_status: None,
            signature_error: None,
            gates_passed: true,
            gate_failures: vec![],
            git_provenance: None,
            branch_created_at: Utc::now(),
            now: Utc::now(),
            approvals: approvals.iter().map(|s| s.to_string()).collect(),
            agent_approvers: agents.iter().map(|s| s.to_string()).collect(),
            schema_change_approved: !approvals.is_empty(),
            author: Some(author.into()),
            requested_by: None,
        }
    }

    fn rules(r: &GuardrailReport) -> Vec<&str> {
        r.violations.iter().map(|v| v.rule.as_str()).collect()
    }

    #[test]
    fn agent_approvals_count_toward_approvals_but_not_human_approvals() {
        let all = [policy("global", 2, 1, false)];
        let r = evaluate(&all, &input(&["bot", "bot2"], &["bot", "bot2"], "alice"));
        assert_eq!(rules(&r), ["require_human_approvals"]);
        assert!(is_review_pending(&r.violations[0]));
        let r = evaluate(&all, &input(&["bot", "bob"], &["bot"], "alice"));
        assert!(r.passed, "{:?}", r.violations);
    }

    #[test]
    fn an_agent_pr_needs_a_person_other_than_its_requester_whatever_the_policy() {
        let all = vec![policy("global", 0, 0, false)];
        let mut i = input(&[], &[], "agent:coordinate-downstream");
        i.requested_by = Some("alice".into());
        let r = evaluate(&all, &i);
        assert_eq!(rules(&r), ["agent_pr_human_approval"]);
        assert!(is_review_pending(&r.violations[0]));
        // The requester, an agent token and the author itself do not count.
        i.approvals = vec![
            "alice".into(),
            "bot".into(),
            "agent:coordinate-downstream".into(),
        ];
        i.agent_approvers = vec!["bot".into()];
        assert_eq!(rules(&evaluate(&all, &i)), ["agent_pr_human_approval"]);
        // Another person does.
        i.approvals.push("bob".into());
        assert!(evaluate(&all, &i).passed);
        // A person's own PR under the same policy needs nothing.
        assert!(evaluate(&all, &input(&[], &[], "carol")).passed);
    }

    /// A schema change under `require_approval` needs a person: an agent's approval, however
    /// many, does not clear it. Approver names compare without letter case.
    #[test]
    fn agent_names_are_recognised_in_any_letter_case() {
        assert!(
            is_agent_author("agent:x")
                && is_agent_author(" Agent:Bot")
                && is_agent_author("AGENT:y")
        );
        assert!(!is_agent_author("agent") && !is_agent_author("agentx:y") && !is_agent_author("é"));
        let all = vec![policy("global", 0, 0, false)];
        let mut i = input(&["Agent:Bot"], &[], "agent:coordinate-downstream");
        i.requested_by = Some("alice".into());
        assert_eq!(rules(&evaluate(&all, &i)), ["agent_pr_human_approval"]);
    }

    #[test]
    fn a_schema_change_needs_a_persons_approval_and_names_ignore_case() {
        let all = [policy("global", 2, 0, false)]; // default policy: require_approval
        let changed = |approvals: &[&str], agents: &[&str]| {
            let mut i = input(approvals, agents, "alice");
            i.targets[0].schema_diff = SchemaDiff {
                has_any_changes: true,
                classification: "additive_nullable".into(),
                ..SchemaDiff::none()
            };
            i
        };
        let r = evaluate(
            &all,
            &changed(&["bot", "agent:fixer"], &["bot", "agent:fixer"]),
        );
        assert!(
            rules(&r).contains(&"schema_change_policy"),
            "{:?}",
            r.violations
        );
        let r = evaluate(&all, &changed(&["bot", "bob"], &["bot"]));
        assert!(r.passed, "{:?}", r.violations);
        // "Bob" and "bob" are one approver, not two.
        let r = evaluate(&all, &changed(&["Bob", "bob"], &[]));
        assert!(
            rules(&r).contains(&"require_approvals"),
            "{:?}",
            r.violations
        );
    }

    #[test]
    fn human_approvals_respect_independent_approver() {
        let all = [policy("global", 0, 1, true)];
        let r = evaluate(&all, &input(&["alice", "bot"], &["bot"], "alice"));
        assert_eq!(rules(&r), ["require_human_approvals"]);
        let r = evaluate(&all, &input(&["alice", "bob"], &[], "alice"));
        assert!(r.passed);
    }

    #[test]
    fn default_zero_changes_nothing() {
        let r = evaluate(
            &[policy("global", 0, 0, false)],
            &input(&["bot"], &["bot"], "alice"),
        );
        assert!(r.passed);
    }

    #[test]
    fn scopes_merge_with_max() {
        let all = [
            policy("ns:a", 0, 2, false),
            policy("table:a.t", 0, 1, false),
        ];
        let merged = resolve(&all, "c", &["a.t".to_string()]);
        assert_eq!(merged.require_human_approvals, 1);
        let all = [
            policy("table:a.t", 0, 1, false),
            policy("table:a.u", 0, 3, false),
        ];
        let merged = resolve(&all, "c", &["a.t".to_string(), "a.u".to_string()]);
        assert_eq!(merged.require_human_approvals, 3);
    }

    #[test]
    fn negative_value_is_refused_and_missing_field_defaults_to_zero() {
        let req: UpsertGuardrailRequest =
            serde_json::from_value(serde_json::json!({"scope": "global"})).unwrap();
        assert_eq!(req.require_human_approvals, 0);
        let req: UpsertGuardrailRequest = serde_json::from_value(
            serde_json::json!({"scope": "global", "require_human_approvals": -1}),
        )
        .unwrap();
        assert!(guardrail_from_request(req, "id".into(), "t".into()).is_err());
    }
}
