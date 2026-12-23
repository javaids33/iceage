//! `handle(method, path, body, actor)`: the playground's answer to the IceAge HTTP API.
//!
//! Routes, request bodies, response shapes, status codes and error codes follow
//! `crates/iceage-server/src/routes.rs` and `web/src/api/types.ts`, so the web UI can talk to the
//! playground through one transport. Routes that need a server, a git checkout, plugins or real
//! credentials answer 501 with [`NOT_AVAILABLE`].

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{json, Value};

use iceage_core::bundle::Manifest;
use iceage_core::guardrails::{guardrail_from_request, is_review_pending, UpsertGuardrailRequest};
use iceage_core::lineage::{BlastRadiusReport, NodeKind};
use iceage_core::pr_rules::{is_open_status, PR_MERGED};
use iceage_core::rbac::Role;
use iceage_core::security::{redact_secrets, validate_identifier};
use iceage_core::{IceAgeError, Result};

use crate::engine::*;
use crate::model::*;
use crate::sql::{run_select, InputTable};

pub const NOT_AVAILABLE: &str =
    "Not available in the playground. Run IceAge yourself: docker compose -f docker-compose.quickstart.yml up";

/// What the playground is, in one paragraph. Shown by `/api/healthz` and `/api/playground/about`.
pub const HONESTY_NOTICE: &str = "This is the IceAge playground. It runs IceAge's real pull-request, guardrail, signing, lineage and audit-chain rules (the same Rust code the product uses) in your browser, over small in-memory tables. It is not the real storage stack: there are no Iceberg metadata files, no Parquet, no LakeSail and no object storage, and SQL runs on GlueSQL instead of Spark. Everything you do stays in this browser tab and affects nobody else.";

/// Path prefixes (after `/api/`) whose routes need a real deployment.
const SERVER_ONLY: &[&str] = &[
    "integrations",
    "plugins",
    "gitops",
    "git-repos",
    "keys",
    "auth",
    "scheduler",
    "catalogs",
    "storage-routes",
    "workflows",
    "workflow-runs",
    "hooks",
    "hook-executions",
    "webhooks",
    "migrations",
    "asset-health",
    "alerts",
];

#[derive(Debug, Clone)]
pub struct ApiResponse {
    pub status: u16,
    pub body: Value,
}

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: u16,
    pub code: String,
    pub message: String,
}

impl ApiError {
    fn new(status: u16, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.to_string(),
            message: message.into(),
        }
    }
    fn bad_request(message: impl Into<String>) -> Self {
        Self::new(400, "INVALID_INPUT", message)
    }
    fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, "NOT_FOUND", message)
    }
    fn forbidden(message: impl Into<String>) -> Self {
        Self::new(403, "FORBIDDEN", message)
    }
    fn not_available() -> Self {
        Self::new(501, "NOT_IN_PLAYGROUND", NOT_AVAILABLE)
    }
    fn into_response(self) -> ApiResponse {
        let body = if self.status == 501 {
            json!({ "error": self.message })
        } else {
            json!({ "error": redact_secrets(&self.message), "code": self.code })
        };
        ApiResponse {
            status: self.status,
            body,
        }
    }
    /// The server's `audit_refusal` rule: 401, 403, 409 and guardrail blocks are recorded.
    fn is_refusal(&self) -> bool {
        matches!(self.status, 401 | 403 | 409) || self.code == "GUARDRAIL_BLOCKED"
    }
}

/// Same status and code mapping as `iceage-server/src/error.rs`.
impl From<IceAgeError> for ApiError {
    fn from(err: IceAgeError) -> Self {
        let msg = err.to_string();
        let (status, code) = match &err {
            IceAgeError::Unauthorized(_) => (401, "UNAUTHORIZED".to_string()),
            IceAgeError::Forbidden(_) => (403, "FORBIDDEN".into()),
            IceAgeError::NotFound(_) => (404, "NOT_FOUND".into()),
            IceAgeError::Conflict(_) => (409, "CONFLICT".into()),
            IceAgeError::InvalidInput(_) | IceAgeError::Bundle(_) | IceAgeError::Cron(_) => {
                (400, "INVALID_INPUT".into())
            }
            IceAgeError::Security(_) => (400, "SECURITY_VIOLATION".into()),
            IceAgeError::Keyring(_) => (400, "KEYRING_ERROR".into()),
            IceAgeError::SailNotConfigured(_) => (422, "SAIL_NOT_CONFIGURED".into()),
            IceAgeError::UntrustedBundle { code, .. } => (422, code.clone()),
            IceAgeError::GuardrailBlocked(_) => (422, "GUARDRAIL_BLOCKED".into()),
            IceAgeError::GateFailed(_) => (422, "GATE_FAILED".into()),
            IceAgeError::HookFailed { .. } => (422, "HOOK_FAILED".into()),
            IceAgeError::TransformFailed(_) => (422, "TRANSFORM_FAILED".into()),
            IceAgeError::Plugin(_) => (422, "PLUGIN_ERROR".into()),
            IceAgeError::Git(_) => (400, "GIT_ERROR".into()),
            IceAgeError::UnsupportedTable(_) => (422, "UNSUPPORTED_TABLE".into()),
            IceAgeError::SandboxUnavailable(_) => (503, "SANDBOX_UNAVAILABLE".into()),
            IceAgeError::Iceberg(_)
            | IceAgeError::Storage(_)
            | IceAgeError::Execution(_)
            | IceAgeError::Http(_) => (502, "UPSTREAM_ERROR".into()),
            IceAgeError::Puffin(_) => (400, "PUFFIN_ERROR".into()),
            IceAgeError::Sqlite(_) | IceAgeError::Io(_) | IceAgeError::Json(_) => {
                (500, "INTERNAL_ERROR".into())
            }
        };
        Self {
            status,
            code,
            message: msg,
        }
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(e: serde_json::Error) -> Self {
        ApiError::bad_request(format!("invalid JSON body: {e}"))
    }
}

type ApiResult<T> = std::result::Result<T, ApiError>;

fn ok(body: Value) -> ApiResult<ApiResponse> {
    Ok(ApiResponse { status: 200, body })
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(q: &str) -> BTreeMap<String, String> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (percent_decode(k), percent_decode(v)),
            None => (percent_decode(p), String::new()),
        })
        .collect()
}

fn parse_body<T: for<'de> Deserialize<'de> + Default>(body: &str) -> ApiResult<T> {
    if body.trim().is_empty() {
        return Ok(T::default());
    }
    Ok(serde_json::from_str(body)?)
}

fn parse_body_required<T: for<'de> Deserialize<'de>>(body: &str) -> ApiResult<T> {
    let text = if body.trim().is_empty() { "{}" } else { body };
    Ok(serde_json::from_str(text)?)
}

fn id_str(v: Option<i64>) -> Value {
    v.map(|x| Value::String(x.to_string()))
        .unwrap_or(Value::Null)
}

fn ids_to_strings(m: &BTreeMap<String, i64>) -> BTreeMap<String, String> {
    m.iter().map(|(k, v)| (k.clone(), v.to_string())).collect()
}

fn rows_json(fields: &[String], rows: &[Row], limit: usize) -> Vec<Value> {
    rows.iter()
        .take(limit)
        .map(|r| {
            Value::Object(
                fields
                    .iter()
                    .zip(r)
                    .map(|(c, v)| (c.clone(), v.to_json()))
                    .collect(),
            )
        })
        .collect()
}

pub fn blast_radius_dto(br: &BlastRadiusReport) -> Value {
    json!({
        "target": br.root_fqn,
        "direct_dependents": br.direct_dependents,
        "transitive_dependents": br.transitive_dependents.iter().map(|d| json!({
            "fqn": d.id, "depth": d.depth, "catalog_id": d.catalog_id,
        })).collect::<Vec<_>>(),
        "affected_schemas": br.affected_schemas,
        "affected_catalogs": br.affected_catalogs,
        "affected_views": br.affected_views,
        "held_tables": br.held_tables,
        "scheduled_pipelines_impacted": br.scheduled_pipelines_impacted,
    })
}

/// Same mapping as the native `map_pr_to_dto`.
pub fn pr_dto(pr: &PullRequest, with_runs: bool) -> Value {
    let ds = &pr.diff_summary;
    let code_diff = if ds.code_diffs.is_empty() {
        Value::Null
    } else {
        Value::String(
            ds.code_diffs
                .iter()
                .map(|c| c.unified_diff.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        )
    };
    let mut schema_diff = Vec::new();
    for sd in ds.schema_diffs.values() {
        for c in &sd.added_columns {
            schema_diff.push(json!({"column": c.name, "change": "added", "before_type": null, "after_type": c.data_type, "breaking": c.required}));
        }
        for c in &sd.removed_columns {
            schema_diff.push(json!({"column": c.name, "change": "removed", "before_type": c.data_type, "after_type": null, "breaking": true}));
        }
        for tc in &sd.type_changes {
            schema_diff.push(json!({"column": tc.column, "change": "type_changed", "before_type": tc.from_type, "after_type": tc.to_type, "breaking": tc.breaking}));
        }
        for nc in &sd.nullability_tightened {
            schema_diff.push(json!({"column": nc, "change": "nullability_changed", "before_type": "nullable", "after_type": "required", "breaking": true}));
        }
    }
    let base_total: i64 = ds.base_rows.values().sum();
    let head_total: i64 = ds.head_rows.values().sum();
    let except_all: i64 = ds.row_diffs.values().map(|r| r.symmetric_diff_count).sum();
    let mut added = Vec::new();
    let mut removed = Vec::new();
    for r in ds.row_diffs.values() {
        added.extend(r.added_sample.iter().cloned().map(Value::Object));
        removed.extend(r.removed_sample.iter().cloned().map(Value::Object));
    }
    added.truncate(20);
    removed.truncate(20);
    let mut row_diff = json!({
        "base_rows": base_total,
        "head_rows": head_total,
        "except_all_count": except_all,
        "sample_added": added,
        "sample_removed": removed,
    });
    if base_total > 0 {
        row_diff["delta_percent"] =
            json!(((head_total - base_total).abs() as f64 / base_total as f64) * 100.0);
    }
    let awaiting_review: Vec<String> = ds
        .guardrails
        .as_ref()
        .map(|g| {
            g.violations
                .iter()
                .filter(|v| is_review_pending(v))
                .map(|v| v.message.clone())
                .collect()
        })
        .unwrap_or_default();
    let guardrail_verdict = ds.guardrails.as_ref().map(|g| {
        json!({
            "passed": g.passed,
            "violations": g.violations.iter().map(|v| v.message.clone()).collect::<Vec<_>>(),
            "warnings": ds.gate_failures,
        })
    });
    let weakened: Vec<String> = ds
        .weakened_checks
        .iter()
        .flat_map(|(t, items)| items.iter().map(move |i| format!("{t}: {i}")))
        .collect();
    let comparison = pr
        .targets
        .first()
        .and_then(|t| ds.comparison.get(t))
        .or_else(|| ds.comparison.values().next())
        .map(|c| {
            json!({
                "mode": c.mode,
                "note": c.note,
                "candidate_inputs": ids_to_strings(&c.candidate_inputs),
                "main_inputs": c.main_inputs.as_ref().map(ids_to_strings),
                "control_snapshot_id": c.control_snapshot_id.map(|v| v.to_string()),
            })
        });
    let blast_radius = match pr.blast_radius.len() {
        0 => Value::Null,
        1 => blast_radius_dto(pr.blast_radius.values().next().expect("one entry")),
        _ => {
            let mut direct = BTreeSet::new();
            let mut trans: BTreeMap<String, Value> = BTreeMap::new();
            let (mut schemas, mut cats, mut views, mut held, mut sched) = (
                BTreeSet::new(),
                BTreeSet::new(),
                BTreeSet::new(),
                BTreeSet::new(),
                BTreeSet::new(),
            );
            for br in pr.blast_radius.values() {
                direct.extend(br.direct_dependents.iter().cloned());
                for d in &br.transitive_dependents {
                    trans.entry(d.id.clone()).or_insert_with(
                        || json!({"fqn": d.id, "depth": d.depth, "catalog_id": d.catalog_id}),
                    );
                }
                schemas.extend(br.affected_schemas.iter().cloned());
                cats.extend(br.affected_catalogs.iter().cloned());
                views.extend(br.affected_views.iter().cloned());
                held.extend(br.held_tables.iter().cloned());
                sched.extend(br.scheduled_pipelines_impacted.iter().cloned());
            }
            json!({
                "target": pr.targets.join(", "),
                "direct_dependents": direct,
                "transitive_dependents": trans.into_values().collect::<Vec<_>>(),
                "affected_schemas": schemas,
                "affected_catalogs": cats,
                "affected_views": views,
                "held_tables": held,
                "scheduled_pipelines_impacted": sched,
            })
        }
    };
    let mut out = json!({
        "id": pr.id,
        "number": pr.number,
        "title": pr.title,
        "description": pr.description,
        "catalog_id": pr.catalog_id,
        "author": pr.author,
        "status": pr.status,
        "branch_name": pr.branch_name,
        "targets": pr.targets,
        "base_snapshots": pr.base_snapshots.iter().map(|(k, v)| (k.clone(), id_str(*v))).collect::<BTreeMap<_, _>>(),
        "head_snapshots": ids_to_strings(&pr.head_snapshots),
        "bundle_sha256": pr.bundle_sha256,
        "git_repo_id": null,
        "git_ref": null,
        "git_commit_sha": null,
        "diff_summary": {
            "code_diff": code_diff,
            "schema_diff": schema_diff,
            "row_diff": row_diff,
            "guardrail_verdict": guardrail_verdict,
            "weakened_checks": weakened,
            "awaiting_review": awaiting_review,
            "comparison": comparison,
        },
        "blast_radius": blast_radius,
        "approvals": pr.approvals.iter().map(|a| a.approver.clone()).collect::<Vec<_>>(),
        "approvals_detail": pr.approvals.iter().map(|a| json!({"approver": a.approver, "approved_at": a.approved_at})).collect::<Vec<_>>(),
        "out_of_date": pr.status == iceage_core::pr_rules::PR_OUT_OF_DATE,
        "expires_at": pr.expires_at,
        "created_at": pr.created_at,
        "updated_at": pr.updated_at,
        "merged_at": pr.merged_at,
    });
    if with_runs {
        // Workflows (CI YAML) do not run in the playground, so every PR has none.
        out["workflow_runs"] = json!([]);
    }
    out
}

#[derive(Debug, Deserialize, Default)]
struct ActorIn {
    #[serde(default)]
    subject: Option<String>,
    #[serde(default)]
    role: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct ApproveIn {
    #[serde(default)]
    approver: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct CloseIn {
    #[serde(default)]
    reject: Option<bool>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct RevertIn {
    #[serde(default)]
    snapshot_id: Option<Value>,
    #[serde(default)]
    run_id: Option<String>,
    #[serde(default)]
    hold: Option<bool>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HoldIn {
    hold: bool,
}

#[derive(Debug, Deserialize)]
struct SqlIn {
    sql: String,
}

#[derive(Debug, Deserialize, Default)]
struct FastForwardIn {
    #[serde(default)]
    expected_main_snapshot: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct BackportIn {
    #[serde(default)]
    source_channel_id: Option<String>,
    #[serde(default)]
    trigger_kind: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct PromoteIn {
    #[serde(default, alias = "channel_tier")]
    tier: Option<String>,
    #[serde(default)]
    schema_version: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct RetireIn {
    #[serde(default)]
    force: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct ConsumerStatusIn {
    #[serde(alias = "migration_status")]
    status: String,
}

#[derive(Debug, Deserialize)]
struct HeartbeatIn {
    consumer_name: String,
    #[serde(default = "hb_kind")]
    consumer_kind: String,
    #[serde(default = "hb_owner")]
    owner: String,
    #[serde(default = "hb_reads")]
    read_count: i64,
}
fn hb_kind() -> String {
    "bi_dashboard".into()
}
fn hb_owner() -> String {
    "analytics".into()
}
fn hb_reads() -> i64 {
    1
}

#[derive(Debug, Deserialize, Default)]
struct ScenarioIn {
    #[serde(default)]
    scenario: Option<String>,
    #[serde(default)]
    catalog_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreatePrIn {
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    catalog_id: Option<String>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    targets: Vec<String>,
    #[serde(default)]
    branch_name: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    runtime: Option<String>,
    #[serde(default)]
    entrypoint: Option<String>,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    inputs: BTreeMap<String, String>,
    #[serde(default)]
    ab_candidates: Vec<Value>,
    /// Playground extension: quality gates for the bundle. The native `POST /api/prs` builds
    /// bundles without gates (use check-in for gated code).
    #[serde(default)]
    gates: Vec<Value>,
    /// Playground extension: the cron schedule recorded in the manifest.
    #[serde(default)]
    schedule: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CheckinIn {
    #[serde(default)]
    name: Option<String>,
    version: String,
    kind: String,
    #[serde(default)]
    runtime: Option<String>,
    entrypoint: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    extra_files: BTreeMap<String, String>,
    #[serde(default)]
    inputs: BTreeMap<String, String>,
    #[serde(default)]
    schedule: Option<String>,
    #[serde(default)]
    gates: Vec<Value>,
    #[serde(default)]
    branch_name: Option<String>,
    #[serde(default)]
    open_pr: Option<bool>,
    #[serde(default)]
    pr_title: Option<String>,
    #[serde(default)]
    pr_description: Option<String>,
    #[serde(default)]
    from_git: Option<Value>,
}

fn parse_snapshot_value(v: &Value) -> ApiResult<i64> {
    match v {
        Value::Number(n) => n
            .as_i64()
            .ok_or_else(|| ApiError::bad_request("snapshot_id is not an integer")),
        Value::String(s) => s
            .trim()
            .parse()
            .map_err(|_| ApiError::bad_request(format!("snapshot_id {s:?} is not a snapshot id"))),
        _ => Err(ApiError::bad_request(
            "snapshot_id must be a string or number",
        )),
    }
}

impl Playground {
    /// Resolve the caller. A known scenario identity keeps its scenario role; anything else is
    /// taken as given (it is the visitor's own tab), defaulting to a read-only visitor.
    pub fn actor_from_json(&self, actor_json: &str) -> Actor {
        let a: ActorIn = serde_json::from_str(if actor_json.trim().is_empty() {
            "{}"
        } else {
            actor_json
        })
        .unwrap_or_default();
        let subject = a
            .subject
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "visitor".to_string());
        let role = self
            .state
            .identities
            .iter()
            .find(|i| i.subject == subject)
            .and_then(|i| Role::parse(&i.role).ok())
            .or_else(|| a.role.as_deref().and_then(|r| Role::parse(r).ok()))
            .unwrap_or(Role::Viewer);
        Actor { subject, role }
    }

    /// Handle one API request. `body` is the JSON request body (may be empty); `actor` is
    /// `{"subject": "...", "role": "..."}` from the identity switcher.
    pub fn handle(&mut self, method: &str, path: &str, body: &str, actor: &str) -> ApiResponse {
        let actor = self.actor_from_json(actor);
        let method = method.trim().to_ascii_uppercase();
        let (path_only, query) = path.split_once('?').unwrap_or((path, ""));
        let query = parse_query(query);
        let segs: Vec<String> = path_only
            .trim_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .map(percent_decode)
            .collect();
        match self.route(&method, &segs, &query, body, &actor) {
            Ok(r) => r,
            Err(e) => e.into_response(),
        }
    }

    fn require(&mut self, actor: &Actor, min: Role, action: &str) -> ApiResult<()> {
        actor
            .role
            .require_at_least(min, action)
            .map_err(ApiError::from)?;
        // The server's AGENT_FORBIDDEN_ACTIONS (crates/iceage-server/src/guard.rs): an agent
        // identity is refused these whatever its role. Keep the two lists in step.
        const AGENT_FORBIDDEN: &[&str] = &[
            "pr.merge",
            "table.revert",
            "alert.ack",
            "alert.resolve",
            "integration.run",
            "guardrail.update",
            "token.create",
            "token.revoke",
            "role_binding.upsert",
            "role_binding.delete",
            "key.create",
            "key.rotate",
            "key.revoke",
            "key.trust",
            "scheduler.pause",
            "scheduler.resume",
            "branch.fast_forward",
            "branch.drop",
            "watch.accept",
        ];
        let is_agent = self
            .state
            .identities
            .iter()
            .any(|i| i.subject == actor.subject && i.agent);
        if is_agent && AGENT_FORBIDDEN.contains(&action) {
            return Err(ApiError::new(
                403,
                "TOKEN_LIMITED",
                format!("agent tokens cannot do {action}: it needs a human with their own token"),
            ));
        }
        Ok(())
    }

    /// Record a DENIED event the way the server's `audit_refusal` does, and pass the error on.
    fn refuse(
        &mut self,
        actor: &Actor,
        action: &str,
        resource_type: &str,
        resource_id: Option<String>,
        e: ApiError,
    ) -> ApiError {
        if e.is_refusal() {
            self.audit(
                actor,
                action,
                resource_type,
                resource_id,
                None,
                "DENIED",
                e.status as i64,
                json!({ "code": e.code, "reason": redact_secrets(&e.message) }),
            );
        }
        e
    }

    fn success(
        &mut self,
        actor: &Actor,
        action: &str,
        resource_type: &str,
        resource_id: Option<String>,
        catalog: bool,
        details: Value,
    ) {
        let cat = catalog.then(|| self.state.catalog.id.clone());
        self.audit(
            actor,
            action,
            resource_type,
            resource_id,
            cat,
            "SUCCESS",
            200,
            details,
        );
    }

    fn check_catalog(&self, id: &str) -> ApiResult<()> {
        if id == self.state.catalog.id {
            Ok(())
        } else {
            Err(ApiError::not_found(format!(
                "Not found: catalog {id} not found (this playground has one catalog, {})",
                self.state.catalog.id
            )))
        }
    }

    fn route(
        &mut self,
        method: &str,
        segs: &[String],
        query: &BTreeMap<String, String>,
        body: &str,
        actor: &Actor,
    ) -> ApiResult<ApiResponse> {
        let s: Vec<&str> = segs.iter().map(String::as_str).collect();
        if s.first() != Some(&"api") {
            return Err(ApiError::not_found(format!(
                "no playground route for {method} /{}",
                segs.join("/")
            )));
        }
        let m = method;
        match (m, &s[1..]) {
            ("GET", ["healthz"]) => ok(self.healthz()),
            ("GET", ["auth", "me"]) => ok(json!({
                "subject": actor.subject,
                "role": actor.role.as_str(),
                "auth_method": AUTH_METHOD,
                "token_id": null,
                "permissions": {
                    "read": actor.role.can_read(),
                    "write_data": actor.role.can_write_data(),
                    "approve_or_merge": actor.role.can_approve_or_merge(),
                    "admin": actor.role.can_admin(),
                }
            })),
            ("GET", ["auth", "config"]) => ok(json!({
                "auth_mode": "playground",
                "oidc_configured": false,
                "oidc_issuer": null,
                "oidc_client_id": null,
                "github_sso_configured": false,
                "bootstrap_admin_token_configured": false,
                "db_backend": {"backend": "in-memory (this browser tab)", "ha_ready": false, "notes": HONESTY_NOTICE},
            })),
            ("GET", ["scheduler", "status"]) => ok(json!({
                "scheduler_leader": false,
                "scheduler_holder_id": "playground",
                "local_node_id": "playground",
                "scheduler_fencing_token": 0,
                "lease_acquired_at": null,
                "lease_expires_at": null,
                "paused": true,
                "last_tick_at": null,
                "db_backend": "in-memory (this browser tab)",
                "db_ha_ready": false,
                "db_notes": "The playground has no scheduler: cron schedules are shown but never fire.",
                "auth_mode": "playground",
            })),
            ("GET", ["catalogs"]) => ok(json!([self.catalog_dto()])),
            ("GET", ["catalogs", cat, "tree"]) => {
                self.check_catalog(cat)?;
                ok(self.tree_dto())
            }
            ("GET", ["catalogs", cat, "tables", fqn]) => {
                self.check_catalog(cat)?;
                let fqn = fqn.to_string();
                self.state.progress.insert(format!("table:{fqn}"));
                ok(self.table_detail_dto(&fqn)?)
            }
            ("POST", ["catalogs", cat, "tables", fqn, "checkin"]) => {
                self.check_catalog(cat)?;
                self.checkin(actor, fqn, body)
            }
            ("POST", ["catalogs", cat, "tables", fqn, "reproduce"]) => {
                self.check_catalog(cat)?;
                self.reproduce(fqn, body)
            }
            ("POST", ["catalogs", cat, "tables", fqn, "revert"]) => {
                self.check_catalog(cat)?;
                self.revert(actor, fqn, body)
            }
            ("POST", ["catalogs", cat, "tables", fqn, "hold"]) => {
                self.check_catalog(cat)?;
                self.set_hold(actor, fqn, body)
            }
            ("POST", ["catalogs", cat, "tables", _fqn, "sql"]) => {
                self.check_catalog(cat)?;
                let req: SqlIn = parse_body_required(body)?;
                ok(self.run_sql(&req.sql)?)
            }
            ("POST", ["catalogs", cat, "tables", fqn, "branches", branch, "drop"]) => {
                self.check_catalog(cat)?;
                self.require(actor, Role::Approver, "branch.drop")?;
                validate_identifier(fqn, true)?;
                validate_identifier(branch, false)?;
                self.drop_branch(fqn, branch)?;
                self.success(
                    actor,
                    "branch.drop",
                    "branch",
                    Some(format!("{fqn}@{branch}")),
                    true,
                    json!({"fqn": fqn, "branch": branch}),
                );
                ok(json!({"ok": true, "fqn": fqn, "dropped_branch": branch}))
            }
            ("POST", ["catalogs", cat, "tables", fqn, "branches", branch, "fast-forward"]) => {
                self.check_catalog(cat)?;
                let (fqn, branch) = (fqn.to_string(), branch.to_string());
                let rid = Some(format!("{fqn}@{branch}"));
                match self.admin_fast_forward(actor, &fqn, &branch, body) {
                    Ok(r) => {
                        self.success(
                            actor,
                            "branch.fast_forward",
                            "branch",
                            rid,
                            true,
                            json!({"fqn": fqn, "branch": branch}),
                        );
                        ok(r)
                    }
                    Err(e) => Err(self.refuse(actor, "branch.fast_forward", "branch", rid, e)),
                }
            }
            ("GET", ["catalogs", cat, "lineage"]) => {
                self.check_catalog(cat)?;
                self.state.progress.insert("lineage".into());
                ok(self.lineage_dto())
            }
            ("GET", ["catalogs", cat, "lineage", "blast-radius", fqn]) => {
                self.check_catalog(cat)?;
                validate_identifier(fqn, true)?;
                self.state.progress.insert(format!("blast_radius:{fqn}"));
                ok(blast_radius_dto(&self.lineage().blast_radius(fqn)))
            }

            ("GET", ["prs"]) => {
                self.refresh_all();
                let prs: Vec<Value> = self
                    .state
                    .prs
                    .iter()
                    .rev()
                    .map(|p| pr_dto(p, true))
                    .collect();
                ok(Value::Array(prs))
            }
            ("POST", ["prs"]) => self.create_pr(actor, body),
            ("GET", ["prs", id]) => {
                let idx = self.pr_idx(id)?;
                self.refresh_out_of_date(idx);
                let n = self.state.prs[idx].number;
                self.state.progress.insert(format!("pr:{n}"));
                ok(pr_dto(&self.state.prs[idx], true))
            }
            ("POST", ["prs", id, "approve"]) => {
                let id = id.to_string();
                match self.approve_route(actor, &id, body) {
                    Ok(r) => ok(r),
                    Err(e) => Err(self.refuse(
                        actor,
                        "pr.approve",
                        "pull_request",
                        Some(self.pr_resource_id(&id)),
                        e,
                    )),
                }
            }
            ("POST", ["prs", id, "merge"]) => {
                let id = id.to_string();
                match self.merge_route(actor, &id) {
                    Ok(r) => ok(r),
                    Err(e) => Err(self.refuse(
                        actor,
                        "pr.merge",
                        "pull_request",
                        Some(self.pr_resource_id(&id)),
                        e,
                    )),
                }
            }
            ("POST", ["prs", id, "close"]) => {
                let id = id.to_string();
                let action = match parse_body::<CloseIn>(body) {
                    Ok(b) if b.reject.unwrap_or(false) => "pr.reject",
                    _ => "pr.close",
                };
                match self.close_route(actor, &id, body) {
                    Ok(r) => Ok(r),
                    Err(e) => Err(self.refuse(
                        actor,
                        action,
                        "pull_request",
                        Some(self.pr_resource_id(&id)),
                        e,
                    )),
                }
            }
            ("POST", ["prs", id, action @ ("recheck" | "update-branch")]) => {
                let action = if *action == "recheck" {
                    "pr.recheck"
                } else {
                    "pr.update_branch"
                };
                let id = id.to_string();
                match self.rebuild_route(actor, &id, action) {
                    Ok(r) => ok(r),
                    Err(e) => Err(self.refuse(
                        actor,
                        action,
                        "pull_request",
                        Some(self.pr_resource_id(&id)),
                        e,
                    )),
                }
            }

            ("GET", ["guardrails"]) => ok(serde_json::to_value(&self.state.guardrails)
                .map_err(|e| ApiError::from(IceAgeError::from(e)))?),
            ("PUT", ["guardrails"]) | ("POST", ["guardrails"]) => {
                self.update_guardrail(actor, body)
            }
            ("GET", ["keys"]) => ok(serde_json::to_value(&self.state.keys)
                .map_err(|e| ApiError::from(IceAgeError::from(e)))?),

            ("GET", ["audit-events"]) => ok(self.audit_list(query)),
            ("GET", ["audit-events", "verify"]) => ok(serde_json::to_value(self.verify_audit())
                .map_err(|e| ApiError::from(IceAgeError::from(e)))?),

            ("POST", ["demo", "seed-multibranch"]) => {
                self.require(actor, Role::Engineer, "demo.seed_multibranch")?;
                let inp: ScenarioIn = parse_body(body)?;
                let res = self.reset_to("starter", inp.catalog_id.as_deref())?;
                self.success(
                    actor,
                    "demo.seed_multibranch",
                    "catalog",
                    Some(self.state.catalog.id.clone()),
                    true,
                    json!({
                        "target_table": res["target_table"],
                        "branches": res["branches"],
                        "channels": res["channels"],
                        "prs_count": res["prs"].as_array().map(|a| a.len()).unwrap_or(0),
                    }),
                );
                ok(res)
            }

            ("GET", ["channels"]) => {
                let cat = query.get("catalog_id").filter(|s| !s.trim().is_empty());
                let asset = query.get("logical_asset").filter(|s| !s.trim().is_empty());
                let list: Vec<Value> = self
                    .state
                    .channels
                    .iter()
                    .filter(|c| cat.is_none_or(|x| &c.catalog_id == x))
                    .filter(|c| asset.is_none_or(|x| &c.logical_asset == x))
                    .map(|c| self.channel_view(c))
                    .collect();
                ok(Value::Array(list))
            }
            ("POST", ["channels"]) => {
                self.require(actor, Role::Engineer, "channel.create")?;
                let req: CreateChannel = parse_body_required(body)?;
                self.check_catalog(&req.catalog_id)?;
                let ch = self.create_channel(req)?;
                self.success(
                    actor,
                    "channel.create",
                    "release_channel",
                    Some(ch.id.clone()),
                    true,
                    json!({"logical_asset": ch.logical_asset, "channel_name": ch.channel_name, "tier": ch.channel_tier}),
                );
                ok(self.channel_view(&ch))
            }
            ("GET", ["channels", id]) => ok(self.channel_detail(id)?),
            ("GET", ["channels", id, "consumers"]) => {
                ok(self.channel_detail(id)?["consumers"].clone())
            }
            ("POST", ["channels", id, "consumers"]) => {
                self.require(actor, Role::Engineer, "channel.consumer.add")?;
                let req: AddConsumer = parse_body_required(body)?;
                let id = id.to_string();
                let c = self.add_consumer(&id, req)?;
                self.success(
                    actor,
                    "channel.consumer.add",
                    "channel_consumer",
                    Some(c.id.clone()),
                    false,
                    json!({"channel_id": id, "consumer_name": c.consumer_name, "status": c.migration_status}),
                );
                ok(serde_json::to_value(c).map_err(|e| ApiError::from(IceAgeError::from(e)))?)
            }
            ("POST", ["channels", id, "consumers", cid, "status"]) => {
                self.require(actor, Role::Engineer, "channel.consumer.status")?;
                let req: ConsumerStatusIn = parse_body_required(body)?;
                let id = id.to_string();
                let c = self.update_consumer_status(&id, cid, &req.status)?;
                self.success(
                    actor,
                    "channel.consumer.status",
                    "channel_consumer",
                    Some(c.id.clone()),
                    false,
                    json!({"channel_id": id, "consumer": c.consumer_name, "status": c.migration_status}),
                );
                ok(serde_json::to_value(c).map_err(|e| ApiError::from(IceAgeError::from(e)))?)
            }
            ("POST", ["channels", id, "heartbeat"]) => {
                let req: HeartbeatIn = parse_body_required(body)?;
                let c = self.heartbeat(
                    id,
                    &req.consumer_name,
                    &req.consumer_kind,
                    &req.owner,
                    req.read_count,
                )?;
                ok(serde_json::to_value(c).map_err(|e| ApiError::from(IceAgeError::from(e)))?)
            }
            ("POST", ["channels", id, "backport"]) => {
                self.require(actor, Role::Engineer, "channel.backport")?;
                let inp: BackportIn = parse_body(body)?;
                let target_id = self.state.channels[self.channel_idx(id)?].id.clone();
                let bp = self.backport_to_lts(
                    &target_id,
                    inp.source_channel_id.as_deref(),
                    inp.trigger_kind.as_deref().unwrap_or("manual"),
                )?;
                self.success(
                    actor,
                    "channel.backport",
                    "release_channel",
                    Some(target_id),
                    true,
                    json!({"backport_id": bp.id, "status": bp.status}),
                );
                ok(serde_json::to_value(bp).map_err(|e| ApiError::from(IceAgeError::from(e)))?)
            }
            ("POST", ["channels", id, "promote"]) => {
                self.require(actor, Role::Approver, "channel.promote")?;
                let inp: PromoteIn = parse_body(body)?;
                let ch =
                    self.promote_channel(id, inp.tier.as_deref(), inp.schema_version.as_deref())?;
                self.success(
                    actor,
                    "channel.promote",
                    "release_channel",
                    Some(ch.id.clone()),
                    true,
                    json!({"channel_name": ch.channel_name, "tier": ch.channel_tier}),
                );
                ok(self.channel_view(&ch))
            }
            ("POST", ["channels", id, "retire"]) => {
                let inp: RetireIn = parse_body(body)?;
                let force = inp.force.unwrap_or(false);
                if force {
                    self.require(actor, Role::Admin, "channel.retire.force")?;
                } else {
                    self.require(actor, Role::Approver, "channel.retire")?;
                }
                let ch = self.retire_channel(id, force)?;
                self.success(
                    actor,
                    "channel.retire",
                    "release_channel",
                    Some(ch.id.clone()),
                    true,
                    json!({"channel_name": ch.channel_name, "force": force}),
                );
                ok(self.channel_view(&ch))
            }

            // Read-only lists of things the playground does not have.
            (
                "GET",
                [list @ ("alerts" | "workflows" | "workflow-runs" | "hooks" | "hook-executions"
                | "webhooks" | "migrations" | "storage-routes")],
            ) => {
                let _ = list;
                ok(json!([]))
            }

            // Playground-only routes.
            // Watched upstream tables (upstream.rs): one partner table, watched from its metadata.
            ("GET", ["watched-tables"]) => ok(self.watch_list_dto()?),
            ("POST", ["watched-tables"]) => Err(ApiError::bad_request(
                "the playground watches one partner table already; registering others needs a real catalog",
            )),
            ("GET", ["watched-tables", id]) => ok(self.watch_detail_dto(id)?),
            ("GET", ["watched-tables", id, "card"]) => ok(self.watch_card_dto(id)?),
            ("POST", ["watched-tables", id, "check"]) => {
                self.require(actor, Role::Engineer, "watch.check")?;
                self.watch_detail_dto(id)?;
                ok(self.watch_check()?)
            }
            ("POST", ["watched-tables", id, "accept"]) => {
                self.watch_detail_dto(id)?;
                ok(self.watch_accept(actor)?)
            }
            ("POST", ["watched-tables", id, "status"]) => {
                self.require(actor, Role::Engineer, "watch.status")?;
                self.watch_detail_dto(id)?;
                let status = serde_json::from_str::<Value>(body)
                    .ok()
                    .and_then(|v| v.get("status").and_then(|s| s.as_str()).map(str::to_string))
                    .unwrap_or_default();
                ok(self.watch_set_status(&status)?)
            }
            ("POST", ["playground", "upstream", "commit"]) => {
                let kind = serde_json::from_str::<Value>(body)
                    .ok()
                    .and_then(|v| v.get("kind").and_then(|s| s.as_str()).map(str::to_string))
                    .unwrap_or_default();
                ok(self.partner_commit(&kind)?)
            }
            ("GET", ["playground", "about"]) => ok(json!({
                "notice": HONESTY_NOTICE,
                "engine": ENGINE_NAME,
                "scenario": self.state.scenario,
                "isolation": "All state lives in this browser tab. Nothing is sent to a server, and no other visitor can see or change it.",
            })),
            ("GET", ["playground", "scenarios"]) => {
                ok(crate::scenarios::scenario_list(&self.state.scenario))
            }
            ("POST", ["playground", "reset"]) => {
                let inp: ScenarioIn = parse_body(body)?;
                let scenario = inp.scenario.unwrap_or_else(|| {
                    if self.state.scenario.is_empty() {
                        "acme".into()
                    } else {
                        self.state.scenario.clone()
                    }
                });
                let res = self.reset_to(&scenario, None)?;
                ok(res)
            }
            ("GET", ["playground", "identities"]) => ok(json!({
                "scenario": self.state.scenario,
                "identities": self.state.identities,
            })),
            ("GET", ["playground", "challenges"]) => ok(self.challenges_dto()),
            ("GET", ["playground", "history"]) => ok(self.history_dto()),
            ("POST", ["playground", "challenges", id, "show-me"]) => ok(self.show_me(id)?),
            ("GET", ["playground", "state"]) => ok(serde_json::to_value(&self.state)
                .map_err(|e| ApiError::from(IceAgeError::from(e)))?),
            ("POST", ["playground", "state"]) => {
                let st = crate::import_state_json(body)?;
                self.state = st;
                ok(json!({"ok": true, "scenario": self.state.scenario}))
            }

            (_, [family, ..]) if SERVER_ONLY.contains(family) => Err(ApiError::not_available()),
            _ => Err(ApiError::not_found(format!(
                "no playground route for {method} /{}",
                segs.join("/")
            ))),
        }
    }

    fn pr_resource_id(&self, id_or_num: &str) -> String {
        self.state
            .pr_index(id_or_num)
            .map(|i| self.state.prs[i].id.clone())
            .unwrap_or_else(|| id_or_num.to_string())
    }

    fn healthz(&self) -> Value {
        json!({
            "status": "ok",
            "version": env!("CARGO_PKG_VERSION"),
            "sail_reachable": false,
            "runtimes": {"sql": true, "wasm": false, "python": false, "node": false, "bash": false, "docker_sandbox": false},
            "catalogs_count": 1,
            "active_catalog": self.state.catalog.id,
            "unread_alerts": 0,
            "overall_health_score": null,
            "scheduler_leader": false,
            "scheduler_holder_id": "playground",
            "scheduler_fencing_token": 0,
            "scheduler_paused": true,
            "last_tick_at": null,
            "db_backend": "in-memory (this browser tab)",
            "db_ha_ready": false,
            "auth_mode": "playground",
            "dev_mode": false,
            "playground": true,
            "engine": ENGINE_NAME,
            "notice": HONESTY_NOTICE,
        })
    }

    fn catalog_dto(&self) -> Value {
        json!({
            "id": self.state.catalog.id,
            "name": self.state.catalog.name,
            "uri": "memory://playground",
            "warehouse": format!("memory://playground/{}", self.state.catalog.id),
            "storage_route_id": null,
            "sail_remote": null,
            "auth_type": "none",
            "is_default": true,
            "created_at": self.state.catalog.created_at,
        })
    }

    /// Code status of one snapshot, as the native DAG reconstruction classifies it.
    pub fn snapshot_code_status(&self, fqn: &str, snap: &Snapshot) -> &'static str {
        match &snap.code {
            Some(c) => self.code_status(fqn, c),
            None if snap.summary.contains_key(SUMMARY_SHA) => "STRIPPED_STATS",
            None if snap.operation == "replace" => "COMPACTION_INHERITED",
            None => "UNMANAGED_WRITE",
        }
    }

    fn tree_dto(&self) -> Value {
        let mut by_ns: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for t in self.state.tables.values() {
            let main = t.main_snapshot();
            let (status, kind, version, has_code) = match main {
                Some(s) => match &s.code {
                    Some(c) => {
                        let m = bundle_from_files(&c.files).and_then(|b| b.manifest()).ok();
                        (
                            self.code_status(&t.fqn, c),
                            m.as_ref().map(|m| m.kind.clone()),
                            m.as_ref().map(|m| m.version.clone()),
                            true,
                        )
                    }
                    None => {
                        let st = self.snapshot_code_status(&t.fqn, s);
                        (
                            st,
                            None,
                            s.summary.get(SUMMARY_VERSION).cloned(),
                            st == "STRIPPED_STATS",
                        )
                    }
                },
                None => ("NONE", None, None, false),
            };
            by_ns.entry(t.namespace().to_string()).or_default().push(json!({
                "fqn": t.fqn,
                "namespace": t.namespace(),
                "name": t.name(),
                "asset_kind": if has_code { "mv" } else { "table" },
                "snapshot_count": t.snapshots.len(),
                "current_snapshot_id": id_str(main.map(|s| s.snapshot_id)),
                "code_status": status,
                "code_kind": kind,
                "code_version": version,
                "hold": t.is_held(),
                "branches": t.refs.keys().collect::<Vec<_>>(),
                "total_records": main.and_then(|s| s.summary.get("total-records")).and_then(|v| v.parse::<i64>().ok()),
                "health_score": null,
            }));
        }
        for v in self.state.views.values() {
            let (ns, name) = v.fqn.rsplit_once('.').unwrap_or(("", &v.fqn));
            by_ns.entry(ns.to_string()).or_default().push(json!({
                "fqn": v.fqn,
                "namespace": ns,
                "name": name,
                "asset_kind": "view",
                "snapshot_count": 0,
                "current_snapshot_id": null,
                "code_status": "NONE",
                "code_kind": null,
                "code_version": null,
                "hold": false,
                "branches": [],
                "total_records": null,
                "health_score": null,
            }));
        }
        let namespaces: Vec<Value> = by_ns
            .into_iter()
            .map(|(ns, mut assets)| {
                assets.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
                json!({"namespace": ns, "assets": assets})
            })
            .collect();
        json!({"catalog_id": self.state.catalog.id, "namespaces": namespaces})
    }

    fn entrypoint_preview(manifest: &Manifest, code: &CodeAttachment, fqn: &str) -> Option<String> {
        let outs = manifest.resolved_outputs().ok()?;
        let out = outs
            .iter()
            .find(|o| o.target == fqn)
            .or_else(|| outs.first())?;
        code.files.get(&out.entrypoint).cloned()
    }

    fn table_detail_dto(&self, fqn: &str) -> ApiResult<Value> {
        validate_identifier(fqn, true)?;
        if let Some(v) = self.state.views.get(fqn) {
            let preview = self.relation_data(fqn).ok().map(|(f, r)| {
                let cols: Vec<String> = f.iter().map(|x| x.name.clone()).collect();
                json!({"columns": cols, "rows": rows_json(&cols, &r, 50), "row_count": r.len().min(50), "elapsed_ms": 0})
            });
            return Ok(json!({
                "catalog_id": self.state.catalog.id,
                "fqn": fqn,
                "asset_kind": "view",
                "location": "",
                "current_snapshot_id": null,
                "hold": false,
                "schema": v.schema.iter().map(|f| json!({"id": f.id, "name": f.name, "type": f.field_type, "required": f.required})).collect::<Vec<_>>(),
                "refs": [],
                "branch_summaries": [],
                "raw_refs": {},
                "snapshots": [],
                "active_manifest": null,
                "active_source": v.sql,
                "active_files": {},
                "active_signer": null,
                "active_code_status": "NONE",
                "git_provenance": null,
                "cron_status": null,
                // Native view details carry no preview; the playground shows the projected rows
                // so the LTS contract is visible.
                "preview": preview,
                "properties": {"playground.view-source": v.source_table},
            }));
        }
        let t = self.table(fqn)?;
        let schema: Vec<Value> = t
            .current_schema()
            .map(|s| {
                s.fields
                    .iter()
                    .map(|f| json!({"id": f.id, "name": f.name, "type": f.field_type, "required": f.required}))
                    .collect()
            })
            .unwrap_or_default();
        let refs: Vec<Value> = t
            .refs
            .iter()
            .map(|(name, r)| {
                let mut v = json!({"name": name, "type": r.ref_type, "snapshot_id": r.snapshot_id.to_string()});
                if let Some(age) = r.max_ref_age_ms {
                    v["max_ref_age_ms"] = json!(age);
                }
                v
            })
            .collect();
        let raw_refs: serde_json::Map<String, Value> = t
            .refs
            .iter()
            .map(|(n, r)| {
                (
                    n.clone(),
                    json!({"snapshot-id": r.snapshot_id, "type": r.ref_type, "max-ref-age-ms": r.max_ref_age_ms}),
                )
            })
            .collect();
        let linked: Vec<&ReleaseChannelRecord> = self
            .state
            .channels
            .iter()
            .filter(|c| c.logical_asset == fqn || c.target_fqn == fqn)
            .collect();
        let rank = |role: &str| match role {
            "production" => 0,
            "lts" => 1,
            "release_tag" => 2,
            "candidate" => 3,
            "quarantined" => 4,
            _ => 5,
        };
        let mut summaries: Vec<(u8, String, Value)> = t
            .refs
            .iter()
            .map(|(name, r)| {
                let snap = t.snapshot(r.snapshot_id);
                let role = classify_ref_role(name, &r.ref_type);
                let heuristic = if name == "main" {
                    Some("CURRENT")
                } else if name.to_ascii_lowercase().contains("lts") {
                    Some("LTS")
                } else if name.to_ascii_lowercase().contains("canary") {
                    Some("CANARY")
                } else {
                    None
                };
                let tier = linked
                    .iter()
                    .find(|c| {
                        c.iceberg_ref.as_deref() == Some(name.as_str())
                            || (name == "main" && c.channel_tier == "CURRENT")
                    })
                    .map(|c| c.channel_tier.clone())
                    .or_else(|| heuristic.map(str::to_string));
                let code_version = snap.and_then(|s| {
                    s.code
                        .as_ref()
                        .and_then(|c| bundle_from_files(&c.files).and_then(|b| b.manifest()).ok())
                        .map(|m| m.version)
                        .or_else(|| s.summary.get(SUMMARY_VERSION).cloned())
                });
                (
                    rank(role),
                    name.clone(),
                    json!({
                        "name": name,
                        "ref_type": r.ref_type,
                        "snapshot_id": r.snapshot_id.to_string(),
                        "schema_id": snap.map(|s| s.schema_id),
                        "max_ref_age_ms": r.max_ref_age_ms,
                        "code_version": code_version,
                        "code_status": snap.map(|s| self.snapshot_code_status(fqn, s)).unwrap_or("NONE"),
                        "row_count": snap.and_then(|s| s.summary.get("total-records")).and_then(|v| v.parse::<i64>().ok()),
                        "channel_tier": tier,
                        "role": role,
                    }),
                )
            })
            .collect();
        summaries.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        let mut snaps: Vec<&Snapshot> = t.snapshots.iter().collect();
        snaps.sort_by_key(|s| (s.sequence_number, s.timestamp_ms));
        let snapshots: Vec<Value> = snaps
            .iter()
            .map(|s| {
                let at: Vec<(&String, &SnapshotRef)> =
                    t.refs.iter().filter(|(_, r)| r.snapshot_id == s.snapshot_id).collect();
                let manifest = s
                    .code
                    .as_ref()
                    .and_then(|c| bundle_from_files(&c.files).and_then(|b| b.manifest()).ok());
                let mut summary = s.summary.clone();
                summary.insert("operation".into(), s.operation.clone());
                json!({
                    "snapshot_id": s.snapshot_id.to_string(),
                    "parent_snapshot_id": s.parent_snapshot_id.map(|p| p.to_string()),
                    "sequence_number": s.sequence_number,
                    "timestamp_ms": s.timestamp_ms,
                    "operation": s.operation,
                    "summary": summary,
                    "refs": at.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
                    "ref_types": at.iter().map(|(n, r)| (n.to_string(), r.ref_type.clone())).collect::<BTreeMap<_, _>>(),
                    "schema_id": s.schema_id,
                    "has_puffin_stats": s.code.is_some(),
                    "code_status": self.snapshot_code_status(fqn, s),
                    "signer": s.code.as_ref().and_then(|c| c.properties.get("signer").cloned()),
                    "bundle_sha256": s.code.as_ref().and_then(|c| c.properties.get("sha256").cloned()).or_else(|| s.summary.get(SUMMARY_SHA).cloned()),
                    "git_provenance": manifest.as_ref().and_then(|m| m.git.clone()),
                    "entrypoint_preview": match (&manifest, &s.code) {
                        (Some(m), Some(c)) => Self::entrypoint_preview(m, c, fqn),
                        _ => None,
                    },
                    "manifest": manifest,
                })
            })
            .collect();

        let main = t.main_snapshot();
        let attached = main.and_then(|m| self.find_code(fqn, m.snapshot_id));
        let main_status = main
            .map(|s| self.snapshot_code_status(fqn, s))
            .unwrap_or("NONE");
        let (mut active_manifest, mut active_source, mut active_files, mut active_signer, mut git) =
            (None, None, BTreeMap::new(), None, None);
        let mut active_code_status = main_status;
        if let Some((sid, code)) = attached {
            if let Ok(m) = bundle_from_files(&code.files).and_then(|b| b.manifest()) {
                active_source = Self::entrypoint_preview(&m, code, fqn);
                git = m.git.clone();
                active_manifest = Some(m);
            }
            active_files = code.files.clone();
            active_signer = code.properties.get("signer").cloned();
            if Some(sid) != main.map(|m| m.snapshot_id) && active_code_status == "UNMANAGED_WRITE" {
                active_code_status = "COMPACTION_INHERITED";
            }
        }
        let has_code = attached.is_some()
            || main
                .map(|s| s.summary.contains_key(SUMMARY_SHA))
                .unwrap_or(false);
        let cron_status = active_manifest
            .as_ref()
            .and_then(|m: &Manifest| m.schedule.clone())
            .and_then(|sched| {
                iceage_core::cron::status(
                    Some(&sched),
                    main.map(|s| s.timestamp_ms),
                    Some(self.now()),
                )
                .ok()
                .map(|st| {
                    json!({
                        "schedule": st.expr,
                        "next_fire": st.next_fire,
                        "last_run": st.last_run,
                        "is_due": st.due,
                        "held": t.is_held(),
                    })
                })
            });
        let preview = main.map(|s| {
            let cols: Vec<String> = t
                .schema(s.schema_id)
                .map(|sc| sc.column_names())
                .unwrap_or_default();
            let rows = rows_json(&cols, &s.rows, 50);
            json!({"columns": cols, "row_count": rows.len(), "rows": rows, "elapsed_ms": 0})
        });
        Ok(json!({
            "catalog_id": self.state.catalog.id,
            "fqn": fqn,
            "asset_kind": if has_code { "mv" } else { "table" },
            "location": t.location,
            "current_snapshot_id": id_str(main.map(|s| s.snapshot_id)),
            "hold": t.is_held(),
            "schema": schema,
            "refs": refs,
            "branch_summaries": summaries.into_iter().map(|(_, _, v)| v).collect::<Vec<_>>(),
            "raw_refs": raw_refs,
            "snapshots": snapshots,
            "active_manifest": active_manifest,
            "active_source": active_source,
            "active_files": active_files,
            "active_signer": active_signer,
            "active_code_status": active_code_status,
            "git_provenance": git,
            "cron_status": cron_status,
            "preview": preview,
            "properties": t.properties,
        }))
    }

    fn lineage_dto(&self) -> Value {
        let g = self.lineage();
        let nodes: Vec<Value> = g
            .nodes
            .iter()
            .map(|n| {
                let node_type = match n.kind {
                    NodeKind::Table => "Table",
                    NodeKind::View => "View",
                    NodeKind::MaterializedView => "MaterializedView",
                    NodeKind::IntegrationSource => "IntegrationSource",
                    NodeKind::ExternalBucket => "ExternalBucket",
                };
                let mut v = json!({
                    "id": n.id,
                    "fqn": n.label,
                    "catalog_id": n.catalog_id,
                    "namespace": n.namespace,
                    "name": n.label.rsplit('.').next().unwrap_or(&n.label),
                    "node_type": node_type,
                    "hold": n.held,
                    "health_score": null,
                });
                let status = self.state.tables.get(&n.id).and_then(|t| {
                    t.main_snapshot()
                        .and_then(|s| self.find_code(&t.fqn, s.snapshot_id))
                        .map(|(_, c)| self.code_status(&t.fqn, c))
                });
                if let Some(st) = status {
                    v["code_status"] = json!(st);
                }
                v
            })
            .collect();
        json!({"nodes": nodes, "edges": g.edges})
    }

    fn run_sql(&self, sql: &str) -> ApiResult<Value> {
        let trimmed = sql.trim();
        if trimmed.is_empty() {
            return Err(ApiError::bad_request("SQL query cannot be empty"));
        }
        let upper = trimmed.to_ascii_uppercase();
        if !(upper.starts_with("SELECT ") || upper.starts_with("WITH ")) {
            return Err(ApiError::bad_request(
                "SQL preview only allows SELECT queries in the playground",
            ));
        }
        let mut data: BTreeMap<String, (Vec<Field>, Vec<Row>)> = BTreeMap::new();
        for fqn in self.state.tables.keys().chain(self.state.views.keys()) {
            if let Ok(d) = self.relation_data(fqn) {
                data.insert(fqn.clone(), d);
            }
        }
        let tables: BTreeMap<String, InputTable<'_>> = data
            .iter()
            .filter(|(_, (f, _))| !f.is_empty())
            .map(|(k, (f, r))| (k.clone(), InputTable { fields: f, rows: r }))
            .collect();
        let out = run_select(trimmed, &tables)?;
        let rows = rows_json(&out.columns, &out.rows, 500);
        Ok(json!({"columns": out.columns, "row_count": rows.len(), "rows": rows, "elapsed_ms": 0}))
    }

    fn audit_list(&self, q: &BTreeMap<String, String>) -> Value {
        let limit = q
            .get("limit")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(100)
            .clamp(1, 1000);
        let f = |k: &str| q.get(k).map(|s| s.trim()).filter(|s| !s.is_empty());
        let (actor, action, rtype) = (f("actor"), f("action"), f("resource_type"));
        let events: Vec<Value> = self
            .state
            .audit
            .iter()
            .rev()
            .filter(|e| actor.is_none_or(|a| e.actor == a))
            .filter(|e| action.is_none_or(|a| e.action == a))
            .filter(|e| rtype.is_none_or(|a| e.resource_type == a))
            .take(limit)
            .map(|e| {
                let id = e.resource_id.clone().unwrap_or_default();
                let label = match e.resource_type.as_str() {
                    "pull_request" => self
                        .state
                        .prs
                        .iter()
                        .find(|p| p.id == id)
                        .map(|p| p.number)
                        .or_else(|| e.details_json.get("pr_number").and_then(|v| v.as_i64()))
                        .map(|n| format!("PR #{n}")),
                    "release_channel" | "channel" => self
                        .state
                        .channels
                        .iter()
                        .find(|c| c.id == id)
                        .map(|c| format!("channel {} {}", c.logical_asset, c.channel_name)),
                    _ => None,
                };
                let mut v = serde_json::to_value(e).unwrap_or_default();
                v["resource_label"] = json!(label);
                v
            })
            .collect();
        Value::Array(events)
    }

    fn checkin(&mut self, actor: &Actor, fqn: &str, body: &str) -> ApiResult<ApiResponse> {
        self.require(actor, Role::Engineer, "table.checkin")?;
        validate_identifier(fqn, true)?;
        let req: CheckinIn = parse_body_required(body)?;
        if req.from_git.is_some() {
            return Err(ApiError::not_available());
        }
        let files = inline_bundle_files(
            &[fqn.to_string()],
            req.name.as_deref(),
            &req.version,
            &req.kind,
            req.runtime.as_deref(),
            &req.entrypoint,
            &req.code,
            &req.extra_files,
            &req.inputs,
            req.schedule.as_deref(),
            &req.gates,
        )?;
        let (bundle, signed) = self.sign_files(&files)?;
        let sha = bundle.sha256()?;
        if req.open_pr.unwrap_or(true) {
            let pr = self.open_pr(OpenPrRequest {
                title: req
                    .pr_title
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| format!("Update {fqn} (v{})", req.version)),
                description: req.pr_description.unwrap_or_default(),
                author: actor.subject.clone(),
                files,
                branch_name: req.branch_name,
            })?;
            self.success(
                actor,
                "pr.open",
                "pull_request",
                Some(pr.id.clone()),
                true,
                json!({"pr_number": pr.number, "title": pr.title, "author": pr.author, "status": pr.status, "targets": [fqn]}),
            );
            return ok(json!({
                "ok": true,
                "branch_name": pr.branch_name,
                "snapshot_id": pr.head_snapshots.get(fqn).map(|v| v.to_string()),
                "bundle_sha256": sha,
                "pr_id": pr.id,
                "pr_number": pr.number,
                "sandbox_mode": null,
                "message": format!("Opened PR #{} on branch {}", pr.number, pr.branch_name),
            }));
        }
        let branch = req
            .branch_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("chk_{}", &sha[..10]));
        let res = self.build_on_branch(&files, &signed, &branch, None)?;
        let failures: Vec<String> = res
            .outputs
            .iter()
            .flat_map(|o| o.gate_failures.clone())
            .collect();
        if !failures.is_empty() {
            for o in &res.outputs {
                let _ = self.drop_branch(&o.target, &branch);
            }
            return Err(IceAgeError::GateFailed(failures).into());
        }
        ok(json!({
            "ok": true,
            "branch_name": branch,
            "snapshot_id": res.outputs.first().map(|o| o.snapshot_id.to_string()),
            "bundle_sha256": sha,
            "pr_id": null,
            "pr_number": null,
            "sandbox_mode": null,
            "message": format!("Built on branch {branch}"),
        }))
    }

    fn reproduce(&mut self, fqn: &str, body: &str) -> ApiResult<ApiResponse> {
        validate_identifier(fqn, true)?;
        let inp: RevertIn = parse_body(body)?;
        let t = self.table(fqn)?;
        let snap = match &inp.snapshot_id {
            Some(v) => parse_snapshot_value(v)?,
            None => t
                .ref_snapshot_id("main")
                .ok_or_else(|| ApiError::not_found(format!("table {fqn} has no snapshot")))?,
        };
        let code = t
            .snapshot(snap)
            .and_then(|s| s.code.clone())
            .ok_or_else(|| {
                ApiError::bad_request(format!(
                    "snapshot {snap} of {fqn} has no attached code to reproduce"
                ))
            })?;
        let pins = code
            .properties
            .get(SUMMARY_INPUTS)
            .and_then(|s| serde_json::from_str::<BTreeMap<String, i64>>(s).ok());
        let id = self.new_id();
        let branch = format!("repro_{}", &id[..8]);
        let res = self.build_on_branch(
            &code.files,
            &signed_only(&code.properties),
            &branch,
            pins.as_ref(),
        )?;
        let out = res.outputs.iter().find(|o| o.target == fqn);
        let diff = out.map(|o| self.diff_snapshots(fqn, o.snapshot_id, snap, 0));
        for o in &res.outputs {
            let _ = self.drop_branch(&o.target, &branch);
        }
        let diff_rows = diff.map(|d| d.symmetric_diff_count).unwrap_or(0);
        ok(json!({
            "reproduced": out.is_some() && diff_rows == 0,
            "snapshot_id": snap.to_string(),
            "diff_rows": diff_rows,
            "elapsed_ms": 0,
            "details": if pins.is_some() {
                "Re-ran the attached code on its recorded input snapshots and compared rows with EXCEPT ALL."
            } else {
                "The snapshot does not record its input snapshots, so the code ran on current main inputs."
            },
        }))
    }

    fn revert(&mut self, actor: &Actor, fqn: &str, body: &str) -> ApiResult<ApiResponse> {
        self.require(actor, Role::Approver, "table.revert")?;
        validate_identifier(fqn, true)?;
        let req: RevertIn = parse_body(body)?;
        if req.run_id.is_some() {
            return Err(ApiError::bad_request(
                "reverting a whole run needs the run history of a real deployment; revert the table instead",
            ));
        }
        let reason = req
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .ok_or_else(|| {
                ApiError::bad_request(
                    "reason is required in the playground: say why you are rolling back (it goes into the audit log)",
                )
            })?
            .to_string();
        let snap = req
            .snapshot_id
            .as_ref()
            .map(parse_snapshot_value)
            .transpose()?;
        let hold = req.hold.unwrap_or(true);
        let (from, to) = self.revert_table(fqn, snap, hold)?;
        self.success(
            actor,
            "table.revert",
            "table",
            Some(fqn.to_string()),
            true,
            json!({
                "reverted_to_snapshot_id": to.to_string(),
                "reverted_from_snapshot_id": from.to_string(),
                "hold": hold,
                "run_id": null,
                "reason": reason,
            }),
        );
        ok(
            json!({"ok": true, "fqn": fqn, "reverted_to_snapshot_id": to.to_string(), "hold": hold, "elapsed_ms": 0}),
        )
    }

    fn set_hold(&mut self, actor: &Actor, fqn: &str, body: &str) -> ApiResult<ApiResponse> {
        self.require(actor, Role::Approver, "table.hold")?;
        validate_identifier(fqn, true)?;
        let req: HoldIn = parse_body_required(body)?;
        let fqn_s = fqn.to_string();
        {
            let t =
                self.state.tables.get_mut(&fqn_s).ok_or_else(|| {
                    ApiError::not_found(format!("Not found: table {fqn} not found"))
                })?;
            if req.hold {
                t.properties.insert(HOLD_PROPERTY.into(), "true".into());
            } else {
                t.properties.remove(HOLD_PROPERTY);
            }
        }
        self.success(
            actor,
            if req.hold {
                "table.hold_enable"
            } else {
                "table.hold_release"
            },
            "table",
            Some(fqn_s),
            true,
            json!({"hold": req.hold}),
        );
        ok(json!({"ok": true, "hold": req.hold}))
    }

    fn admin_fast_forward(
        &mut self,
        actor: &Actor,
        fqn: &str,
        branch: &str,
        body: &str,
    ) -> ApiResult<Value> {
        self.require(actor, Role::Admin, "branch.fast_forward")?;
        validate_identifier(fqn, true)?;
        validate_identifier(branch, false)?;
        if let Some(pr) = self.state.prs.iter().find(|p| {
            p.branch_name == branch
                && !matches!(p.status.as_str(), "MERGED" | "CLOSED" | "REJECTED")
        }) {
            return Err(IceAgeError::Conflict(format!(
                "branch {branch} belongs to open PR #{} ({}); merge it through the PR so gates and approvals apply",
                pr.number, pr.status
            ))
            .into());
        }
        let inp: FastForwardIn = parse_body(body)?;
        let expected = match inp.expected_main_snapshot {
            Some(s) if !s.trim().is_empty() => {
                Some(Some(s.trim().parse::<i64>().map_err(|_| {
                    ApiError::bad_request(format!(
                        "expected_main_snapshot {s:?} is not a snapshot id"
                    ))
                })?))
            }
            _ => None,
        };
        self.fast_forward(fqn, branch, expected)?;
        self.refresh_all();
        Ok(json!({"ok": true, "fqn": fqn, "fast_forwarded_branch": branch}))
    }

    fn create_pr(&mut self, actor: &Actor, body: &str) -> ApiResult<ApiResponse> {
        self.require(actor, Role::Engineer, "pr.open")?;
        let req: CreatePrIn = parse_body_required(body)?;
        if let Some(cat) = req.catalog_id.as_deref().filter(|c| !c.trim().is_empty()) {
            self.check_catalog(cat)?;
        }
        if !req.ab_candidates.is_empty() {
            return Err(ApiError::bad_request(
                "A/B trials are not available in the playground",
            ));
        }
        let mut targets = req.targets.clone();
        if targets.is_empty() {
            if let Some(t) = req
                .target
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
            {
                targets.push(t.to_string());
            }
        }
        if targets.is_empty() {
            return Err(ApiError::bad_request(
                "At least one target table is required",
            ));
        }
        let code = req
            .code
            .as_deref()
            .ok_or_else(|| ApiError::bad_request("code is required when creating a PR"))?;
        let files = inline_bundle_files(
            &targets,
            None,
            req.version.as_deref().unwrap_or("1.0.0"),
            req.kind.as_deref().unwrap_or("sql"),
            req.runtime.as_deref(),
            req.entrypoint.as_deref().unwrap_or("query.sql"),
            code,
            &BTreeMap::new(),
            &req.inputs,
            req.schedule.as_deref(),
            &req.gates,
        )?;
        let pr = self.open_pr(OpenPrRequest {
            title: req.title,
            description: req.description.unwrap_or_default(),
            author: actor.subject.clone(),
            files,
            branch_name: req.branch_name,
        })?;
        self.success(
            actor,
            "pr.open",
            "pull_request",
            Some(pr.id.clone()),
            true,
            json!({"pr_number": pr.number, "title": pr.title, "author": pr.author, "status": pr.status, "targets": targets}),
        );
        ok(pr_dto(&pr, true))
    }

    fn approve_route(&mut self, actor: &Actor, id: &str, body: &str) -> ApiResult<Value> {
        self.require(actor, Role::Approver, "pr.approve")?;
        let inp: ApproveIn = parse_body(body)?;
        // Every playground identity counts as authenticated, so a named approver must be the
        // caller (the server's `resolve_approver` for tokens).
        let approver = match inp.approver.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            Some(name) if name != actor.subject => {
                return Err(ApiError::forbidden(format!(
                    "approver {name:?} does not match the authenticated identity {:?}; approvals are recorded under the caller",
                    actor.subject
                )))
            }
            _ => actor.subject.clone(),
        };
        let pr = self.approve_pr(id, &approver)?;
        self.success(
            actor,
            "pr.approve",
            "pull_request",
            Some(pr.id.clone()),
            true,
            json!({"pr_number": pr.number, "approver": approver, "status": pr.status}),
        );
        Ok(pr_dto(&pr, false))
    }

    fn merge_route(&mut self, actor: &Actor, id: &str) -> ApiResult<Value> {
        self.require(actor, Role::Approver, "pr.merge")?;
        let pr = self.merge_pr(id)?;
        self.success(
            actor,
            "pr.merge",
            "pull_request",
            Some(pr.id.clone()),
            true,
            json!({"pr_number": pr.number, "branch": pr.branch_name}),
        );
        Ok(pr_dto(&pr, false))
    }

    fn close_route(&mut self, actor: &Actor, id: &str, body: &str) -> ApiResult<ApiResponse> {
        self.require(actor, Role::Engineer, "pr.close")?;
        let inp: CloseIn = parse_body(body)?;
        let reject = inp.reject.unwrap_or(false);
        // Same rule as the server: an Engineer may close or reject only PRs they opened;
        // Approver and Admin may close any.
        let idx = self.pr_idx(id)?;
        let (author, number) = {
            let p = &self.state.prs[idx];
            (p.author.clone(), p.number)
        };
        if actor.role < Role::Approver && author != actor.subject {
            return Err(ApiError::from(IceAgeError::Forbidden(format!(
                "role '{}' may {} only pull requests it opened; PR {} was opened by another user",
                actor.role.as_str(),
                if reject { "pr.reject" } else { "pr.close" },
                number
            ))));
        }
        let mut pr = self.close_pr(id, reject)?;
        if let Some(reason) = inp.reason.filter(|s| !s.trim().is_empty()) {
            pr.description = if pr.description.trim().is_empty() {
                reason.trim().to_string()
            } else {
                format!("{}\n\n[Closed: {}]", pr.description, reason.trim())
            };
            let idx = self.pr_idx(&pr.id)?;
            self.state.prs[idx].description = pr.description.clone();
        }
        self.success(
            actor,
            if reject { "pr.reject" } else { "pr.close" },
            "pull_request",
            Some(pr.id.clone()),
            true,
            json!({"pr_number": pr.number, "status": pr.status}),
        );
        ok(pr_dto(&pr, false))
    }

    fn rebuild_route(&mut self, actor: &Actor, id: &str, action: &str) -> ApiResult<Value> {
        self.require(actor, Role::Engineer, action)?;
        let before = self.state.prs[self.pr_idx(id)?].status.clone();
        let pr = self.update_pr_branch(id)?;
        self.success(
            actor,
            action,
            "pull_request",
            Some(pr.id.clone()),
            true,
            json!({
                "pr_number": pr.number,
                "status_before": before,
                "status": pr.status,
                "head_snapshots": ids_to_strings(&pr.head_snapshots),
            }),
        );
        Ok(pr_dto(&pr, true))
    }

    fn update_guardrail(&mut self, actor: &Actor, body: &str) -> ApiResult<ApiResponse> {
        self.require(actor, Role::Admin, "guardrail.update")?;
        let req: UpsertGuardrailRequest = parse_body_required(body)?;
        let scope = req.scope.trim().to_string();
        let id = match self.state.guardrails.iter().find(|g| g.scope == scope) {
            Some(g) => g.id.clone(),
            None => self.new_id(),
        };
        let rec = guardrail_from_request(req, id, self.now_str())?;
        self.state.guardrails.retain(|g| g.scope != rec.scope);
        self.state.guardrails.push(rec.clone());
        self.success(
            actor,
            "guardrail.update",
            "guardrail",
            Some(rec.scope.clone()),
            false,
            json!({
                "require_approvals": rec.require_approvals,
                "require_independent_approver": rec.require_independent_approver,
                "schema_change_policy": rec.schema_change_policy,
            }),
        );
        ok(serde_json::to_value(rec).map_err(|e| ApiError::from(IceAgeError::from(e)))?)
    }

    /// Whether a PR (by number) is merged.
    pub fn pr_merged(&self, number: i64) -> bool {
        self.state
            .prs
            .iter()
            .any(|p| p.number == number && p.status == PR_MERGED)
    }

    /// Whether a PR (by number) is still open.
    pub fn pr_open(&self, number: i64) -> bool {
        self.state
            .prs
            .iter()
            .any(|p| p.number == number && is_open_status(&p.status))
    }
}

/// Convenience for routes that only need an `IceAgeError` → `ApiError` conversion.
pub fn map_err<T>(r: Result<T>) -> std::result::Result<T, ApiError> {
    r.map_err(ApiError::from)
}
