//! Iceberg REST catalog proxy with branch protection.
//!
//! Engines that speak the Iceberg REST protocol (PyIceberg, Spark, Flink, Trino, ...) point their
//! catalog URI at `http://<iceage>/iceberg` instead of the real catalog. IceAge forwards every call
//! to the catalog it already knows (a row in `catalogs`), using IceAge's own credentials for that
//! catalog, and looks at table commits on the way through:
//!
//! - `observe`: everything passes; IceAge records commits (audit log) and reads (consumers).
//! - `enforce`: a commit that moves a protected ref (`main` by default) of a protected table is
//!   refused with an Iceberg `ForbiddenException` (HTTP 403) that names the PR flow. Branch commits
//!   pass.
//! - `redirect`: the same commit is rewritten onto a new branch `<prefix>_<id>` and committed
//!   there; IceAge then opens a data PR for that branch (`iceage_cicd::external`). The engine sees
//!   a successful commit; `main` does not move until the PR merges.
//!
//! Clients select the IceAge catalog with `warehouse=<catalog id>`; `/v1/config` returns
//! `overrides.prefix = <catalog id>`, so later calls are `/iceberg/v1/<catalog id>/...`. Calls
//! without a prefix go to the default catalog.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use serde::{Deserialize, Serialize};

use iceage_cicd::channels::HeartbeatRequest;
use iceage_cicd::external::{
    open_external_pr, ExternalWrite, OpenExternalPrRequest, SOURCE_PROXY_REDIRECT,
    SOURCE_WAP_BRANCH,
};
use iceage_cicd::pr::CicdContext;
use iceage_core::rbac::{ActorContext, Role};
use iceage_core::security::validate_identifier;
use iceage_storage::db::CatalogRecord;

use crate::auth::{record_audit, AuthenticatedUser};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub const POLICY_KV_PREFIX: &str = "iceberg_proxy_policy:";
pub const READS_KV_PREFIX: &str = "iceberg_proxy_reads:";

// ---------------------------------------------------------------------------
// Policy
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyMode {
    Observe,
    Enforce,
    Redirect,
}

impl ProxyMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProxyMode::Observe => "observe",
            ProxyMode::Enforce => "enforce",
            ProxyMode::Redirect => "redirect",
        }
    }
}

fn default_mode() -> ProxyMode {
    ProxyMode::Observe
}
fn default_protected_refs() -> Vec<String> {
    vec!["main".into()]
}
fn default_true() -> bool {
    true
}
fn default_branch_prefix() -> String {
    "ext".into()
}
fn default_consumer_header() -> String {
    "x-iceage-consumer".into()
}

/// Per-catalog proxy policy, stored in `kv_state` under `iceberg_proxy_policy:<catalog id>`.
/// A catalog without a policy is proxied in `observe` mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProxyPolicy {
    #[serde(default)]
    pub catalog_id: String,
    #[serde(default = "default_mode")]
    pub mode: ProxyMode,
    /// Refs no engine may move directly.
    #[serde(default = "default_protected_refs")]
    pub protected_refs: Vec<String>,
    /// Tables the policy covers, as `ns.table` patterns with `*` wildcards. Empty means all.
    #[serde(default)]
    pub tables: Vec<String>,
    /// Let commits whose new snapshots are all `replace` (compaction) move protected refs.
    #[serde(default = "default_true")]
    pub allow_compaction: bool,
    /// Refuse dropping or renaming protected tables (enforce and redirect modes).
    #[serde(default = "default_true")]
    pub protect_ddl: bool,
    /// Open a data PR for each redirected commit.
    #[serde(default = "default_true")]
    pub open_pr: bool,
    /// Redirected commits go to `<branch_prefix>_<8 hex chars>`.
    #[serde(default = "default_branch_prefix")]
    pub branch_prefix: String,
    /// Header that names a reading consumer.
    #[serde(default = "default_consumer_header")]
    pub consumer_header: String,
}

impl ProxyPolicy {
    pub fn observe(catalog_id: &str) -> Self {
        Self {
            catalog_id: catalog_id.to_string(),
            mode: ProxyMode::Observe,
            protected_refs: default_protected_refs(),
            tables: vec![],
            allow_compaction: true,
            protect_ddl: true,
            open_pr: true,
            branch_prefix: default_branch_prefix(),
            consumer_header: default_consumer_header(),
        }
    }

    pub fn covers(&self, fqn: &str) -> bool {
        self.tables.is_empty() || self.tables.iter().any(|p| glob_match(p, fqn))
    }

    fn validate(&self) -> Result<(), String> {
        if self.protected_refs.is_empty() {
            return Err("protected_refs cannot be empty".into());
        }
        for r in &self.protected_refs {
            validate_identifier(r, false).map_err(|e| e.to_string())?;
        }
        validate_identifier(&self.branch_prefix, false).map_err(|e| e.to_string())?;
        if self.consumer_header.trim().is_empty()
            || HeaderName::from_bytes(self.consumer_header.trim().as_bytes()).is_err()
        {
            return Err("consumer_header must be a valid header name".into());
        }
        Ok(())
    }
}

pub fn load_policy(state: &AppState, catalog_id: &str) -> ProxyPolicy {
    state
        .db
        .get_kv(&format!("{POLICY_KV_PREFIX}{catalog_id}"))
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value::<ProxyPolicy>(v).ok())
        .map(|mut p| {
            p.catalog_id = catalog_id.to_string();
            p
        })
        .unwrap_or_else(|| ProxyPolicy::observe(catalog_id))
}

/// `*` matches any run of characters (including dots); matching is case-insensitive.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let t: Vec<char> = text.to_ascii_lowercase().chars().collect();
    let (mut pi, mut ti, mut star, mut mark) = (0usize, 0usize, None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

// ---------------------------------------------------------------------------
// Commit classification (pure, unit tested)
// ---------------------------------------------------------------------------

/// Updates that change the whole table (every ref's readers see them).
const TABLE_WIDE_ACTIONS: [&str; 7] = [
    "set-current-schema",
    "set-default-spec",
    "set-default-sort-order",
    "set-location",
    "upgrade-format-version",
    "remove-schemas",
    "remove-partition-specs",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Forward unchanged. `class` says why (`unprotected`, `branch_write`, `metadata`, `create`,
    /// `compaction`, or `observed` in observe mode).
    Pass { class: String },
    /// Refuse with 403.
    Refuse { reason: String },
    /// Forward `body` (rewritten onto `branch`) instead.
    Redirect {
        body: serde_json::Value,
        branch: String,
        original_ref: String,
        /// `assert-ref-snapshot-id` of the protected ref, if the commit had one.
        base_snapshot: Option<Option<i64>>,
        notes: Vec<String>,
    },
}

impl Decision {
    pub fn label(&self) -> &str {
        match self {
            Decision::Pass { class } => class,
            Decision::Refuse { .. } => "refused",
            Decision::Redirect { .. } => "redirected",
        }
    }
}

fn arr<'a>(change: &'a serde_json::Value, key: &str) -> &'a [serde_json::Value] {
    change
        .get(key)
        .and_then(|v| v.as_array())
        .map(|v| v.as_slice())
        .unwrap_or(&[])
}

fn action(u: &serde_json::Value) -> &str {
    u.get("action").and_then(|v| v.as_str()).unwrap_or("")
}

fn touches_iceage_props(u: &serde_json::Value) -> bool {
    let in_updates = u
        .get("updates")
        .and_then(|v| v.as_object())
        .map(|m| m.keys().any(|k| k.starts_with("table-code.")))
        .unwrap_or(false);
    let in_removals = u
        .get("removals")
        .and_then(|v| v.as_array())
        .map(|v| {
            v.iter()
                .any(|k| k.as_str().is_some_and(|k| k.starts_with("table-code.")))
        })
        .unwrap_or(false);
    in_updates || in_removals
}

/// Decide what to do with one table change (`{requirements, updates}`) under `mode`. In observe
/// mode the result is always `Pass`.
pub fn decide_commit(
    policy: &ProxyPolicy,
    mode: ProxyMode,
    fqn: &str,
    change: &serde_json::Value,
    branch: &str,
) -> Decision {
    if !policy.covers(fqn) {
        return Decision::Pass {
            class: "unprotected".into(),
        };
    }
    let reqs = arr(change, "requirements");
    let updates = arr(change, "updates");
    let is_protected = |r: &str| policy.protected_refs.iter().any(|p| p == r);

    if reqs
        .iter()
        .any(|r| r.get("type").and_then(|v| v.as_str()) == Some("assert-create"))
    {
        return Decision::Pass {
            class: "create".into(),
        };
    }

    let mut protected_set: Vec<String> = Vec::new();
    let mut any_branch_ref = false;
    let mut table_wide: Vec<String> = Vec::new();
    for u in updates {
        let a = action(u);
        let ref_name = u.get("ref-name").and_then(|v| v.as_str()).unwrap_or("");
        match a {
            "set-snapshot-ref" if is_protected(ref_name) => {
                if !protected_set.iter().any(|r| r == ref_name) {
                    protected_set.push(ref_name.to_string());
                }
            }
            "set-snapshot-ref" => any_branch_ref = true,
            "remove-snapshot-ref" if is_protected(ref_name) => {
                return refuse_or_observe(
                    mode,
                    format!("removing protected ref '{ref_name}' of {fqn} is not allowed"),
                );
            }
            "set-properties" | "remove-properties" if touches_iceage_props(u) => {
                return refuse_or_observe(
                    mode,
                    format!("properties under 'table-code.' on {fqn} are managed by IceAge"),
                );
            }
            a if TABLE_WIDE_ACTIONS.contains(&a) => table_wide.push(a.to_string()),
            _ => {}
        }
    }

    if protected_set.is_empty() {
        if !table_wide.is_empty() {
            return refuse_or_observe(
                mode,
                format!(
                    "{} on {fqn} changes what every reader of '{}' sees; open an IceAge PR for schema or layout changes",
                    table_wide.join(", "),
                    policy.protected_refs[0]
                ),
            );
        }
        return Decision::Pass {
            class: if any_branch_ref {
                "branch_write"
            } else {
                "metadata"
            }
            .into(),
        };
    }

    if protected_set.len() > 1 {
        return refuse_or_observe(
            mode,
            format!(
                "one commit moves several protected refs ({}) of {fqn}",
                protected_set.join(", ")
            ),
        );
    }
    let original_ref = protected_set[0].clone();

    // Compaction rewrites files without changing rows.
    let added: Vec<&serde_json::Value> = updates
        .iter()
        .filter(|u| action(u) == "add-snapshot")
        .collect();
    let compaction_only = !added.is_empty()
        && added.iter().all(|u| {
            u.pointer("/snapshot/summary/operation")
                .and_then(|v| v.as_str())
                == Some("replace")
        });
    if compaction_only && policy.allow_compaction && table_wide.is_empty() {
        return Decision::Pass {
            class: "compaction".into(),
        };
    }

    let pr_hint = format!(
        "Commits to '{original_ref}' of {fqn} are protected by IceAge. Write to a branch instead (Spark: spark.wap.branch or INSERT INTO {fqn}.branch_<name>; PyIceberg: append(df, branch=...); Flink: toBranch) and open a data PR with POST /api/prs/from-branch, or ask an admin to set the proxy to redirect mode."
    );
    match mode {
        ProxyMode::Observe => Decision::Pass {
            class: "observed".into(),
        },
        ProxyMode::Enforce => Decision::Refuse { reason: pr_hint },
        ProxyMode::Redirect => {
            let other_wide: Vec<&str> = table_wide
                .iter()
                .map(String::as_str)
                .filter(|a| *a != "set-current-schema")
                .collect();
            if !other_wide.is_empty() {
                return Decision::Refuse {
                    reason: format!(
                        "{} cannot be redirected to a branch (it changes the whole table). {pr_hint}",
                        other_wide.join(", ")
                    ),
                };
            }
            let mut notes = Vec::new();
            let mut new_updates = Vec::new();
            for u in updates {
                match action(u) {
                    "set-snapshot-ref"
                        if u.get("ref-name").and_then(|v| v.as_str())
                            == Some(original_ref.as_str()) =>
                    {
                        let mut u2 = u.clone();
                        u2["ref-name"] = serde_json::json!(branch);
                        u2["type"] = serde_json::json!("branch");
                        new_updates.push(u2);
                    }
                    "set-current-schema" => notes.push(
                        "set-current-schema was held back; merging the PR makes the branch snapshot's schema current".into(),
                    ),
                    _ => new_updates.push(u.clone()),
                }
            }
            let mut new_reqs: Vec<serde_json::Value> = reqs.to_vec();
            new_reqs.push(serde_json::json!({
                "type": "assert-ref-snapshot-id",
                "ref": branch,
                "snapshot-id": null,
            }));
            let base_snapshot = reqs
                .iter()
                .find(|r| {
                    r.get("type").and_then(|v| v.as_str()) == Some("assert-ref-snapshot-id")
                        && r.get("ref").and_then(|v| v.as_str()) == Some(original_ref.as_str())
                })
                .map(|r| r.get("snapshot-id").and_then(|v| v.as_i64()));
            let mut body = change.clone();
            body["requirements"] = serde_json::Value::Array(new_reqs);
            body["updates"] = serde_json::Value::Array(new_updates);
            Decision::Redirect {
                body,
                branch: branch.to_string(),
                original_ref,
                base_snapshot,
                notes,
            }
        }
    }
}

fn refuse_or_observe(mode: ProxyMode, reason: String) -> Decision {
    if mode == ProxyMode::Observe {
        Decision::Pass {
            class: "observed".into(),
        }
    } else {
        Decision::Refuse { reason }
    }
}

// ---------------------------------------------------------------------------
// Path handling
// ---------------------------------------------------------------------------

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 3 <= bytes.len() {
            if let Some(v) = std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// False if any path segment is `.` or `..` (also percent-encoded) or contains a backslash.
pub fn path_is_safe(path: &str) -> bool {
    path.split('/').all(|seg| {
        let d = percent_decode(seg);
        d != "." && d != ".." && !d.contains('\\') && !d.contains('/')
    })
}

/// `ns` path segment (levels joined by 0x1F, percent-encoded) + table -> `a.b.table`.
pub fn fqn_from_segments(ns_seg: &str, table_seg: &str) -> String {
    let ns = percent_decode(ns_seg).replace('\u{1f}', ".");
    format!("{ns}.{}", percent_decode(table_seg))
}

fn fqn_from_identifier(ident: &serde_json::Value) -> Option<String> {
    let ns: Vec<&str> = ident
        .get("namespace")?
        .as_array()?
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    let name = ident.get("name")?.as_str()?;
    Some(format!("{}.{name}", ns.join(".")))
}

const ROOT_SEGMENTS: [&str; 4] = ["namespaces", "tables", "transactions", "views"];

/// Split the path after `/iceberg/v1` into (catalog prefix, path after the prefix).
pub fn split_prefix(rest: &str) -> (Option<String>, String) {
    let rest = rest.trim_start_matches('/');
    let first = rest.split('/').next().unwrap_or("");
    if first.is_empty() || first == "config" || first == "oauth" || ROOT_SEGMENTS.contains(&first) {
        (None, rest.to_string())
    } else {
        let after = rest[first.len()..].trim_start_matches('/').to_string();
        (Some(percent_decode(first)), after)
    }
}

// ---------------------------------------------------------------------------
// Upstream
// ---------------------------------------------------------------------------

fn http() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .expect("reqwest client")
    })
}

type ConfigCache = Mutex<HashMap<String, (Instant, serde_json::Value)>>;

fn upstream_config_cache() -> &'static ConfigCache {
    static C: OnceLock<ConfigCache> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The `warehouse` value to send upstream: the catalog's warehouse unless it is a storage URI
/// (the Apache REST fixture and IceAge's seeded catalogs store `s3://...` there).
fn upstream_warehouse(cat: &CatalogRecord) -> Option<String> {
    let w = cat.warehouse.trim();
    if w.is_empty() || w.contains("://") {
        None
    } else {
        Some(w.to_string())
    }
}

async fn upstream_config(
    state: &AppState,
    cat: &CatalogRecord,
) -> Result<serde_json::Value, String> {
    let key = format!("{}|{}", cat.id, cat.uri);
    if let Ok(cache) = upstream_config_cache().lock() {
        if let Some((at, v)) = cache.get(&key) {
            if at.elapsed() < Duration::from_secs(60) {
                return Ok(v.clone());
            }
        }
    }
    let rest = state.rest_client(cat);
    let mut req = http().get(format!("{}/v1/config", rest.base_url()));
    if let Some(w) = upstream_warehouse(cat) {
        req = req.query(&[("warehouse", w)]);
    }
    if let Some(auth) = rest
        .authorization_header()
        .await
        .map_err(|e| e.to_string())?
    {
        req = req.header("Authorization", auth);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!(
            "upstream /v1/config HTTP {}: {text}",
            status.as_u16()
        ));
    }
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if let Ok(mut cache) = upstream_config_cache().lock() {
        cache.insert(key, (Instant::now(), v.clone()));
    }
    Ok(v)
}

pub fn upstream_prefix(cfg: &serde_json::Value) -> Option<String> {
    cfg.pointer("/overrides/prefix")
        .or_else(|| cfg.pointer("/defaults/prefix"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim_matches('/').to_string())
        .filter(|s| !s.is_empty())
}

const FORWARDED_REQUEST_HEADERS: [&str; 5] = [
    "content-type",
    "accept",
    "x-iceberg-access-delegation",
    "idempotency-key",
    "if-none-match",
];
const FORWARDED_RESPONSE_HEADERS: [&str; 2] = ["content-type", "etag"];

struct Upstream {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

async fn forward(
    state: &AppState,
    cat: &CatalogRecord,
    method: &Method,
    path: &str,
    query: Option<&str>,
    headers: &HeaderMap,
    body: Bytes,
) -> Result<Upstream, String> {
    let cfg = upstream_config(state, cat).await?;
    let rest = state.rest_client(cat);
    let prefix = upstream_prefix(&cfg)
        .map(|p| format!("{p}/"))
        .unwrap_or_default();
    let mut url = format!("{}/v1/{prefix}{path}", rest.base_url());
    if let Some(q) = query.filter(|q| !q.is_empty()) {
        url.push('?');
        url.push_str(q);
    }
    let mut req = http().request(method.clone(), &url);
    for h in FORWARDED_REQUEST_HEADERS {
        if let Some(v) = headers.get(h) {
            req = req.header(h, v.as_bytes());
        }
    }
    if let Some(auth) = rest
        .authorization_header()
        .await
        .map_err(|e| e.to_string())?
    {
        req = req.header("Authorization", auth);
    }
    if !body.is_empty() {
        req = req.body(body);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("upstream {url}: {e}"))?;
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut out_headers = HeaderMap::new();
    for h in FORWARDED_RESPONSE_HEADERS {
        if let Some(v) = resp.headers().get(h) {
            if let (Ok(n), Ok(val)) = (
                HeaderName::from_bytes(h.as_bytes()),
                HeaderValue::from_bytes(v.as_bytes()),
            ) {
                out_headers.insert(n, val);
            }
        }
    }
    let body = resp.bytes().await.map_err(|e| e.to_string())?;
    Ok(Upstream {
        status,
        headers: out_headers,
        body,
    })
}

// ---------------------------------------------------------------------------
// Responses and identity
// ---------------------------------------------------------------------------

pub fn iceberg_error(status: StatusCode, typ: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(serde_json::json!({
            "error": {"message": message.into(), "type": typ, "code": status.as_u16()}
        })),
    )
        .into_response()
}

fn bad_gateway(e: String) -> Response {
    iceberg_error(
        StatusCode::BAD_GATEWAY,
        "ServiceUnavailableException",
        format!("IceAge proxy could not reach the catalog: {e}"),
    )
}

fn upstream_response(up: Upstream, extra: &[(&str, String)]) -> Response {
    let mut resp = (up.status, up.body).into_response();
    let h = resp.headers_mut();
    for (k, v) in up.headers.iter() {
        h.insert(k.clone(), v.clone());
    }
    for (k, v) in extra {
        if let (Ok(n), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            h.insert(n, val);
        }
    }
    resp
}

fn header_str(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn engine_of(headers: &HeaderMap) -> Option<String> {
    header_str(headers, "x-iceage-engine")
        .or_else(|| header_str(headers, "user-agent"))
        .or_else(|| header_str(headers, "x-client-version"))
}

/// Who is reading, for channel consumers: the consumer header, else the subject of an IceAge API
/// token. A dev actor header (`X-IceAge-Actor`) names a caller, not a consumer, so it does not
/// register one (it still shows in the per-table read counter).
fn reader_of(policy: &ProxyPolicy, headers: &HeaderMap, user: &ActorContext) -> Option<String> {
    header_str(headers, &policy.consumer_header.to_ascii_lowercase()).or_else(|| {
        matches!(user.auth_method.as_str(), "pat" | "bootstrap_token").then(|| user.subject.clone())
    })
}

// ---------------------------------------------------------------------------
// Handler
// ---------------------------------------------------------------------------

pub async fn iceberg_proxy_handler(
    State(state): State<AppState>,
    user: Result<AuthenticatedUser, ApiError>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let user = match user {
        Ok(u) => u,
        // Outside enforced mode, a bearer token that is not an IceAge token is ignored rather
        // than refused: PyIceberg 0.12 sends `Authorization: Bearer None` when no token is set,
        // and tokens meant for the upstream catalog never go upstream anyway.
        Err(_) if state.auth_config.mode != iceage_core::rbac::AuthMode::Enforced => {
            let mut parts = axum::http::Request::new(()).into_parts().0;
            parts.headers = headers.clone();
            parts.headers.remove(axum::http::header::AUTHORIZATION);
            match <AuthenticatedUser as axum::extract::FromRequestParts<AppState>>::from_request_parts(
                &mut parts, &state,
            )
            .await
            {
                Ok(u) => u,
                Err(e) => return iceberg_error(e.status, "NotAuthorizedException", e.message),
            }
        }
        Err(e) => {
            let typ = if e.status == StatusCode::FORBIDDEN {
                "ForbiddenException"
            } else {
                "NotAuthorizedException"
            };
            return iceberg_error(e.status, typ, e.message);
        }
    };
    let raw = uri.path().strip_prefix("/iceberg/v1").unwrap_or("");
    if !path_is_safe(raw) {
        // The upstream URL is built from this path and sent with IceAge's credentials, so
        // `..` must not be able to climb out of the catalog's `/v1/` API.
        return iceberg_error(
            StatusCode::BAD_REQUEST,
            "BadRequestException",
            "path segments '.' and '..' are not allowed",
        );
    }
    let (prefix, path) = split_prefix(raw);
    let query = uri.query();

    if path == "config" && method == Method::GET {
        return config(&state, query).await;
    }
    if path.starts_with("oauth/") {
        return iceberg_error(
            StatusCode::BAD_REQUEST,
            "BadRequestException",
            "IceAge's Iceberg REST proxy does not issue OAuth2 tokens; send an IceAge API token (token=iceage_pat_...) or, in dev mode, no credential",
        );
    }

    let cat = match prefix.as_deref() {
        Some(p) => state.catalog_record(p),
        None => default_catalog(&state),
    };
    let cat = match cat {
        Ok(c) => c,
        Err(e) => {
            return iceberg_error(
                StatusCode::NOT_FOUND,
                "NoSuchCatalogException",
                e.to_string(),
            )
        }
    };
    let policy = load_policy(&state, &cat.id);

    let min_role = if method == Method::GET || method == Method::HEAD {
        Role::Viewer
    } else {
        Role::Engineer
    };
    if let Err(e) = user.require(min_role, "iceberg_proxy") {
        return iceberg_error(StatusCode::FORBIDDEN, "ForbiddenException", e.message);
    }

    let segs: Vec<&str> = path.split('/').collect();
    let request_id = uuid::Uuid::new_v4().simple().to_string();
    let ctx = ReqCtx {
        state: &state,
        user: &user,
        cat: &cat,
        policy: &policy,
        path: &path,
        query,
        headers: &headers,
        request_id: &request_id,
    };

    // Table commit
    if method == Method::POST && segs.len() == 4 && segs[0] == "namespaces" && segs[2] == "tables" {
        let fqn = fqn_from_segments(segs[1], segs[3]);
        return commit_table(&ctx, &fqn, body).await;
    }
    // Multi-table transaction
    if method == Method::POST && segs == ["transactions", "commit"] {
        return commit_transaction(&ctx, body).await;
    }
    // Drop / rename of protected tables
    let ddl_target = if method == Method::DELETE
        && segs.len() == 4
        && segs[0] == "namespaces"
        && segs[2] == "tables"
    {
        Some(("drop_table", fqn_from_segments(segs[1], segs[3])))
    } else if method == Method::POST && segs == ["tables", "rename"] {
        serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v.get("source").and_then(fqn_from_identifier))
            .map(|f| ("rename_table", f))
    } else {
        None
    };
    if let Some((op, fqn)) = ddl_target {
        let blocked =
            policy.mode != ProxyMode::Observe && policy.protect_ddl && policy.covers(&fqn);
        let details = serde_json::json!({"mode": policy.mode.as_str(), "request_id": request_id});
        if blocked {
            let msg = format!(
                "IceAge: {op} on {fqn} is refused; the table is protected by the proxy policy of catalog '{}'",
                cat.id
            );
            ctx.audit(&fqn, op, "DENIED", 403, details);
            return iceberg_error(StatusCode::FORBIDDEN, "ForbiddenException", msg);
        }
        let up = match forward(&state, &cat, &method, &path, query, &headers, body).await {
            Ok(u) => u,
            Err(e) => return bad_gateway(e),
        };
        let outcome = if up.status.is_success() {
            "PASSED"
        } else {
            "FAILED"
        };
        ctx.audit(&fqn, op, outcome, up.status.as_u16() as i64, details);
        return upstream_response(up, &[]);
    }

    // Everything else passes through.
    let up = match forward(&state, &cat, &method, &path, query, &headers, body).await {
        Ok(u) => u,
        Err(e) => return bad_gateway(e),
    };
    let mut extra = Vec::new();
    if method == Method::GET
        && up.status.is_success()
        && segs.len() == 4
        && segs[0] == "namespaces"
        && (segs[2] == "tables" || segs[2] == "views")
    {
        let fqn = fqn_from_segments(segs[1], segs[3]);
        let n = record_read(&state, &cat, &policy, &fqn, &headers, &user);
        extra.push(("x-iceage-consumer-recorded", n.to_string()));
    }
    upstream_response(up, &extra)
}

struct ReqCtx<'a> {
    state: &'a AppState,
    user: &'a AuthenticatedUser,
    cat: &'a CatalogRecord,
    policy: &'a ProxyPolicy,
    path: &'a str,
    query: Option<&'a str>,
    headers: &'a HeaderMap,
    request_id: &'a str,
}

impl ReqCtx<'_> {
    fn audit(&self, fqn: &str, op: &str, outcome: &str, status: i64, details: serde_json::Value) {
        record_audit(
            self.state,
            self.user,
            &format!("iceberg_proxy.{op}"),
            "table",
            Some(fqn.to_string()),
            Some(self.cat.id.clone()),
            outcome,
            status,
            details,
        );
    }

    async fn forward_post(&self, body: Bytes) -> Result<Upstream, String> {
        forward(
            self.state,
            self.cat,
            &Method::POST,
            self.path,
            self.query,
            self.headers,
            body,
        )
        .await
    }
}

fn default_catalog(state: &AppState) -> iceage_core::Result<CatalogRecord> {
    let cats = state.db.list_catalogs()?;
    cats.iter()
        .find(|c| c.is_default)
        .or_else(|| cats.first())
        .cloned()
        .ok_or_else(|| iceage_core::IceAgeError::NotFound("no catalogs configured".into()))
}

async fn config(state: &AppState, query: Option<&str>) -> Response {
    let warehouse = query.and_then(|q| {
        q.split('&').find_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            (k == "warehouse").then(|| percent_decode(v))
        })
    });
    let cat = match warehouse.as_deref().filter(|w| !w.is_empty()) {
        Some(w) => state.catalog_record(w),
        None => default_catalog(state),
    };
    let cat = match cat {
        Ok(c) => c,
        Err(e) => {
            return iceberg_error(
                StatusCode::BAD_REQUEST,
                "BadRequestException",
                format!("warehouse must be an IceAge catalog id: {e}"),
            )
        }
    };
    let up = match upstream_config(state, &cat).await {
        Ok(v) => v,
        Err(e) => return bad_gateway(e),
    };
    Json(rewrite_config(&up, &cat.id)).into_response()
}

/// Upstream config with the proxy's prefix. `uri` is removed from defaults and overrides, or a
/// client would follow it to the real catalog and bypass IceAge.
pub fn rewrite_config(up: &serde_json::Value, catalog_id: &str) -> serde_json::Value {
    let mut defaults = up
        .get("defaults")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    let mut overrides = up
        .get("overrides")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    defaults.remove("uri");
    defaults.remove("prefix");
    overrides.remove("uri");
    overrides.insert("prefix".into(), serde_json::json!(catalog_id));
    let mut out = serde_json::json!({"defaults": defaults, "overrides": overrides});
    if let Some(ep) = up.get("endpoints") {
        out["endpoints"] = ep.clone();
    }
    out
}

fn new_branch(policy: &ProxyPolicy) -> String {
    format!(
        "{}_{}",
        policy.branch_prefix,
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    )
}

async fn commit_table(ctx: &ReqCtx<'_>, fqn: &str, body: Bytes) -> Response {
    let change: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return iceberg_error(
                StatusCode::BAD_REQUEST,
                "BadRequestException",
                format!("invalid commit body: {e}"),
            )
        }
    };
    let policy = ctx.policy;
    let branch = new_branch(policy);
    let decision = decide_commit(policy, policy.mode, fqn, &change, &branch);
    let engine = engine_of(ctx.headers);
    let actions: Vec<&str> = arr(&change, "updates").iter().map(action).collect();
    let mut details = serde_json::json!({
        "mode": policy.mode.as_str(),
        "decision": decision.label(),
        "updates": actions,
        "engine": engine,
        "request_id": ctx.request_id,
    });
    // In observe mode, record what enforce mode would have done.
    if policy.mode == ProxyMode::Observe {
        details["enforce_would"] =
            serde_json::json!(
                decide_commit(policy, ProxyMode::Enforce, fqn, &change, &branch).label()
            );
    }

    match decision {
        Decision::Refuse { reason } => {
            details["reason"] = serde_json::json!(reason);
            ctx.audit(fqn, "commit", "DENIED", 403, details);
            iceberg_error(
                StatusCode::FORBIDDEN,
                "ForbiddenException",
                format!("IceAge: {reason}"),
            )
        }
        Decision::Pass { class } => {
            let up = match ctx.forward_post(body).await {
                Ok(u) => u,
                Err(e) => return bad_gateway(e),
            };
            details["upstream_status"] = serde_json::json!(up.status.as_u16());
            let outcome = if !up.status.is_success() {
                "FAILED"
            } else if policy.mode == ProxyMode::Observe {
                "OBSERVED"
            } else {
                "PASSED"
            };
            ctx.audit(fqn, "commit", outcome, up.status.as_u16() as i64, details);
            upstream_response(up, &[("x-iceage-proxy-decision", class)])
        }
        Decision::Redirect {
            body: new_body,
            branch,
            original_ref,
            base_snapshot,
            notes,
        } => {
            let bytes = Bytes::from(serde_json::to_vec(&new_body).unwrap_or_default());
            let up = match ctx.forward_post(bytes).await {
                Ok(u) => u,
                Err(e) => return bad_gateway(e),
            };
            details["branch"] = serde_json::json!(branch);
            details["upstream_status"] = serde_json::json!(up.status.as_u16());
            if !up.status.is_success() {
                ctx.audit(fqn, "commit", "FAILED", up.status.as_u16() as i64, details);
                return upstream_response(up, &[]);
            }
            let mut extra = vec![
                ("x-iceage-proxy-decision", "redirected".to_string()),
                ("x-iceage-redirected-to", branch.clone()),
            ];
            if policy.open_pr {
                let mut bases = BTreeMap::new();
                if let Some(b) = base_snapshot {
                    bases.insert(fqn.to_string(), b);
                }
                if let Some(n) = spawn_external_pr(
                    ctx,
                    engine.clone(),
                    vec![fqn.to_string()],
                    bases,
                    branch.clone(),
                    original_ref,
                    notes,
                ) {
                    details["pr_number"] = serde_json::json!(n);
                    extra.push(("x-iceage-pr", n.to_string()));
                }
            }
            ctx.audit(
                fqn,
                "commit",
                "REDIRECTED",
                up.status.as_u16() as i64,
                details,
            );
            upstream_response(up, &extra)
        }
    }
}

async fn commit_transaction(ctx: &ReqCtx<'_>, body: Bytes) -> Response {
    let mut txn: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return iceberg_error(
                StatusCode::BAD_REQUEST,
                "BadRequestException",
                format!("invalid transaction body: {e}"),
            )
        }
    };
    let policy = ctx.policy;
    let branch = new_branch(policy);
    let engine = engine_of(ctx.headers);
    let mut redirected: Vec<String> = Vec::new();
    let mut bases = BTreeMap::new();
    let mut notes = Vec::new();
    let mut original = policy.protected_refs[0].clone();
    let mut labels = Vec::new();
    let changes = txn
        .get_mut("table-changes")
        .and_then(|v| v.as_array_mut())
        .map(std::mem::take)
        .unwrap_or_default();
    let mut new_changes = Vec::with_capacity(changes.len());
    for ch in changes {
        let fqn = ch
            .get("identifier")
            .and_then(fqn_from_identifier)
            .unwrap_or_default();
        let d = decide_commit(policy, policy.mode, &fqn, &ch, &branch);
        labels.push(serde_json::json!({"table": fqn, "decision": d.label()}));
        match d {
            Decision::Refuse { reason } => {
                ctx.audit(
                    &fqn,
                    "transaction_commit",
                    "DENIED",
                    403,
                    serde_json::json!({"mode": policy.mode.as_str(), "reason": reason, "request_id": ctx.request_id, "engine": engine}),
                );
                return iceberg_error(
                    StatusCode::FORBIDDEN,
                    "ForbiddenException",
                    format!("IceAge: {reason}"),
                );
            }
            Decision::Pass { .. } => new_changes.push(ch),
            Decision::Redirect {
                body,
                original_ref,
                base_snapshot,
                notes: n,
                ..
            } => {
                if let Some(b) = base_snapshot {
                    bases.insert(fqn.clone(), b);
                }
                notes.extend(n);
                original = original_ref;
                redirected.push(fqn);
                new_changes.push(body);
            }
        }
    }
    txn["table-changes"] = serde_json::Value::Array(new_changes);
    let bytes = Bytes::from(serde_json::to_vec(&txn).unwrap_or_default());
    let up = match ctx.forward_post(bytes).await {
        Ok(u) => u,
        Err(e) => return bad_gateway(e),
    };
    let mut details = serde_json::json!({"mode": policy.mode.as_str(), "tables": labels, "request_id": ctx.request_id, "engine": engine, "upstream_status": up.status.as_u16()});
    let mut extra = Vec::new();
    if up.status.is_success() && !redirected.is_empty() {
        details["branch"] = serde_json::json!(branch);
        extra.push(("x-iceage-redirected-to", branch.clone()));
        if policy.open_pr {
            if let Some(n) = spawn_external_pr(
                ctx,
                engine.clone(),
                redirected.clone(),
                bases,
                branch,
                original,
                notes,
            ) {
                details["pr_number"] = serde_json::json!(n);
                extra.push(("x-iceage-pr", n.to_string()));
            }
        }
    }
    let outcome = if !up.status.is_success() {
        "FAILED"
    } else if !redirected.is_empty() {
        "REDIRECTED"
    } else if policy.mode == ProxyMode::Observe {
        "OBSERVED"
    } else {
        "PASSED"
    };
    ctx.audit(
        &redirected.join(","),
        "transaction_commit",
        outcome,
        up.status.as_u16() as i64,
        details,
    );
    upstream_response(up, &extra)
}

/// Reserve a PR number and open the PR in the background (diffs and gates can take seconds; the
/// engine's commit should not wait for them).
fn spawn_external_pr(
    ctx: &ReqCtx<'_>,
    engine: Option<String>,
    targets: Vec<String>,
    bases: BTreeMap<String, Option<i64>>,
    branch: String,
    original_ref: String,
    notes: Vec<String>,
) -> Option<i64> {
    let number = ctx.state.db.next_pr_number().ok()?;
    let state = ctx.state.clone();
    let cat = ctx.cat.clone();
    let writer = ctx.user.subject.clone();
    let request_id = ctx.request_id.to_string();
    tokio::spawn(async move {
        let res = open_pr_for_branch(
            &state,
            &cat,
            OpenExternalPrRequest {
                title: format!(
                    "{} write to {} (redirected from '{original_ref}')",
                    engine.clone().unwrap_or_else(|| "Engine".into()),
                    targets.join(", ")
                ),
                description: format!(
                    "Opened by IceAge's Iceberg REST proxy (request {request_id}). The commit targeted '{original_ref}' and was written to branch '{branch}' instead."
                ),
                branch_name: branch,
                targets: targets.clone(),
                base_snapshots: bases,
                external: ExternalWrite {
                    source: SOURCE_PROXY_REDIRECT.into(),
                    writer: writer.clone(),
                    engine,
                    original_ref: Some(original_ref),
                    request_id: Some(request_id.clone()),
                    fast_forward: BTreeMap::new(),
                    notes,
                },
                reserved_number: Some(number),
            },
        )
        .await;
        let actor = ActorContext {
            subject: writer,
            role: Role::Engineer,
            auth_method: "iceberg_proxy".into(),
            token_id: None,
        };
        match res {
            Ok(d) => record_audit(
                &state,
                &actor,
                "iceberg_proxy.open_pr",
                "pull_request",
                Some(d.pr.id.clone()),
                Some(cat.id.clone()),
                "SUCCESS",
                200,
                serde_json::json!({"pr_number": d.pr.number, "status": d.pr.status, "request_id": request_id, "targets": targets}),
            ),
            Err(e) => {
                tracing::warn!("proxy could not open PR #{number}: {e}");
                record_audit(
                    &state,
                    &actor,
                    "iceberg_proxy.open_pr",
                    "pull_request",
                    None,
                    Some(cat.id.clone()),
                    "FAILED",
                    500,
                    serde_json::json!({"pr_number": number, "error": e.to_string(), "request_id": request_id, "targets": targets}),
                );
            }
        }
    });
    Some(number)
}

async fn open_pr_for_branch(
    state: &AppState,
    cat: &CatalogRecord,
    req: OpenExternalPrRequest,
) -> iceage_core::Result<iceage_cicd::pr::PrDetails> {
    let rest = state.rest_client(cat);
    let router = state.router()?;
    let sail = state.sail_client(cat)?;
    let keyring = state.keyring()?;
    let ctx = CicdContext {
        db: state.db.clone(),
        catalog_id: &cat.id,
        rest: &rest,
        router: &router,
        sail: sail.as_ref(),
        keyring: &keyring,
        plugins: Some(state.plugins.clone()),
        alerts: &state.alerts,
        hooks: &state.hooks,
        workflows: &state.workflows,
        polyglot: state.polyglot.clone(),
    };
    open_external_pr(&ctx, req).await
}

/// Record a table or view load: a per-table read counter, and a heartbeat on each release channel
/// of that table when the reader names itself. Returns the number of channels recorded.
fn record_read(
    state: &AppState,
    cat: &CatalogRecord,
    policy: &ProxyPolicy,
    fqn: &str,
    headers: &HeaderMap,
    user: &ActorContext,
) -> usize {
    let reader = reader_of(policy, headers, user);
    let engine = engine_of(headers).unwrap_or_else(|| "iceberg-rest-client".into());
    let key = format!("{READS_KV_PREFIX}{}:{fqn}", cat.id);
    let mut v = state
        .db
        .get_kv(&key)
        .ok()
        .flatten()
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({"count": 0, "readers": {}}));
    v["count"] = serde_json::json!(v["count"].as_i64().unwrap_or(0) + 1);
    v["last_at"] = serde_json::json!(Utc::now().to_rfc3339());
    let who = reader
        .clone()
        .unwrap_or_else(|| match user.auth_method.as_str() {
            "dev_header" => format!("actor:{}", user.subject),
            _ => "(unnamed)".into(),
        });
    if !v["readers"].is_object() {
        v["readers"] = serde_json::json!({});
    }
    let prev = v["readers"][&who].as_i64().unwrap_or(0);
    v["readers"][&who] = serde_json::json!(prev + 1);
    let _ = state.db.put_kv(&key, &v);

    let Some(reader) = reader else { return 0 };
    let wanted_ref = header_str(headers, "x-iceage-ref");
    let Ok(channels) = state.db.list_release_channels(Some(&cat.id), None) else {
        return 0;
    };
    let mut n = 0;
    for ch in channels {
        if ch.channel_tier == "RETIRED" || !ch.target_fqn.eq_ignore_ascii_case(fqn) {
            continue;
        }
        let ch_ref = ch.iceberg_ref.clone().unwrap_or_else(|| "main".into());
        let matches = match &wanted_ref {
            Some(r) => &ch_ref == r,
            None => ch_ref == "main" || ch.backing_mode == "compat_view",
        };
        if !matches {
            continue;
        }
        if state
            .channels
            .record_heartbeat(
                &ch.id,
                HeartbeatRequest {
                    consumer_name: reader.clone(),
                    consumer_kind: "iceberg_rest_client".into(),
                    owner: "self-service".into(),
                    query_engine: engine.clone(),
                    snapshot_id: ch.last_published_snapshot_id,
                    rows_scanned: 0,
                    read_count: 1,
                },
            )
            .is_ok()
        {
            n += 1;
        }
    }
    n
}

// ---------------------------------------------------------------------------
// Management API
// ---------------------------------------------------------------------------

pub async fn list_policies(
    State(state): State<AppState>,
    user: AuthenticatedUser,
) -> ApiResult<Json<Vec<ProxyPolicy>>> {
    user.require(Role::Viewer, "iceberg_proxy.policy.read")?;
    let cats = state.db.list_catalogs()?;
    Ok(Json(
        cats.iter().map(|c| load_policy(&state, &c.id)).collect(),
    ))
}

pub async fn put_policy(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(catalog_id): Path<String>,
    Json(mut policy): Json<ProxyPolicy>,
) -> ApiResult<Json<ProxyPolicy>> {
    user.require(Role::Admin, "iceberg_proxy.policy.write")?;
    let cat = state.catalog_record(&catalog_id)?;
    policy.catalog_id = cat.id.clone();
    policy.validate().map_err(ApiError::bad_request)?;
    let value = serde_json::to_value(&policy).map_err(iceage_core::IceAgeError::from)?;
    state
        .db
        .put_kv(&format!("{POLICY_KV_PREFIX}{}", cat.id), &value)?;
    record_audit(
        &state,
        &user,
        "iceberg_proxy.policy.update",
        "catalog",
        Some(cat.id.clone()),
        Some(cat.id.clone()),
        "SUCCESS",
        200,
        value,
    );
    Ok(Json(policy))
}

#[derive(Deserialize)]
pub struct ReadsQuery {
    catalog_id: Option<String>,
    table: Option<String>,
}

/// Read counters the proxy recorded for one table (`?catalog_id=&table=`).
pub async fn get_reads(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Query(q): Query<ReadsQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    user.require(Role::Viewer, "iceberg_proxy.reads")?;
    let cat = match q.catalog_id.as_deref() {
        Some(id) => state.catalog_record(id)?,
        None => default_catalog(&state)?,
    };
    let table = q
        .table
        .ok_or_else(|| ApiError::bad_request("table is required"))?;
    Ok(Json(
        state
            .db
            .get_kv(&format!("{READS_KV_PREFIX}{}:{table}", cat.id))?
            .unwrap_or_else(|| serde_json::json!({"count": 0, "readers": {}})),
    ))
}

#[derive(Deserialize)]
pub struct FromBranchInput {
    pub catalog_id: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub targets: Vec<String>,
    pub branch: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Engine that wrote the branch, for the record.
    #[serde(default)]
    pub engine: Option<String>,
}

/// Open a data PR for a branch another engine already wrote (write-audit-publish).
pub async fn open_pr_from_branch(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Json(req): Json<FromBranchInput>,
) -> ApiResult<Json<iceage_cicd::pr::PrDetails>> {
    user.require(Role::Engineer, "pr.open")?;
    let cat = match req.catalog_id.as_deref() {
        Some(id) => state.catalog_record(id)?,
        None => default_catalog(&state)?,
    };
    let mut targets = req.targets.clone();
    if let Some(t) = req
        .target
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        targets.push(t.to_string());
    }
    let details = open_pr_for_branch(
        &state,
        &cat,
        OpenExternalPrRequest {
            title: req.title.clone().unwrap_or_else(|| {
                format!("Review branch '{}' of {}", req.branch, targets.join(", "))
            }),
            description: req.description.clone().unwrap_or_default(),
            branch_name: req.branch.clone(),
            targets: targets.clone(),
            base_snapshots: BTreeMap::new(),
            external: ExternalWrite {
                source: SOURCE_WAP_BRANCH.into(),
                writer: user.subject.clone(),
                engine: req.engine.clone(),
                original_ref: None,
                request_id: None,
                fast_forward: BTreeMap::new(),
                notes: vec![],
            },
            reserved_number: None,
        },
    )
    .await?;
    record_audit(
        &state,
        &user,
        "pr.open_from_branch",
        "pull_request",
        Some(details.pr.id.clone()),
        Some(cat.id.clone()),
        "SUCCESS",
        200,
        serde_json::json!({"number": details.pr.number, "branch": req.branch, "targets": targets}),
    );
    Ok(Json(details))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pol(mode: ProxyMode) -> ProxyPolicy {
        let mut p = ProxyPolicy::observe("site-a");
        p.mode = mode;
        p
    }

    fn append_to(r: &str) -> serde_json::Value {
        serde_json::json!({
            "requirements": [
                {"type": "assert-table-uuid", "uuid": "u"},
                {"type": "assert-ref-snapshot-id", "ref": r, "snapshot-id": 42}
            ],
            "updates": [
                {"action": "add-snapshot", "snapshot": {"snapshot-id": 43, "parent-snapshot-id": 42,
                  "summary": {"operation": "append"}}},
                {"action": "set-snapshot-ref", "ref-name": r, "type": "branch", "snapshot-id": 43}
            ]
        })
    }

    #[test]
    fn glob() {
        assert!(glob_match("*", "a.b"));
        assert!(glob_match("interop.*", "interop.orders"));
        assert!(!glob_match("interop.*", "mart.orders"));
        assert!(glob_match("INTEROP.ord*", "interop.orders"));
        assert!(glob_match("a.b", "a.b"));
        assert!(!glob_match("a.b", "a.bc"));
    }

    #[test]
    fn append_to_main_by_mode() {
        let c = append_to("main");
        assert_eq!(
            decide_commit(
                &pol(ProxyMode::Observe),
                ProxyMode::Observe,
                "interop.t",
                &c,
                "ext_1"
            ),
            Decision::Pass {
                class: "observed".into()
            }
        );
        match decide_commit(
            &pol(ProxyMode::Enforce),
            ProxyMode::Enforce,
            "interop.t",
            &c,
            "ext_1",
        ) {
            Decision::Refuse { reason } => assert!(reason.contains("/api/prs/from-branch")),
            d => panic!("{d:?}"),
        }
        match decide_commit(
            &pol(ProxyMode::Redirect),
            ProxyMode::Redirect,
            "interop.t",
            &c,
            "ext_1",
        ) {
            Decision::Redirect {
                body,
                branch,
                original_ref,
                base_snapshot,
                ..
            } => {
                assert_eq!(branch, "ext_1");
                assert_eq!(original_ref, "main");
                assert_eq!(base_snapshot, Some(Some(42)));
                let ups = body["updates"].as_array().unwrap();
                assert_eq!(ups[1]["ref-name"], "ext_1");
                assert_eq!(ups[1]["snapshot-id"], 43);
                let reqs = body["requirements"].as_array().unwrap();
                // keeps the assertion on main, adds "branch must not exist"
                assert!(reqs
                    .iter()
                    .any(|r| r["ref"] == "main" && r["snapshot-id"] == 42));
                assert!(reqs
                    .iter()
                    .any(|r| r["ref"] == "ext_1" && r["snapshot-id"].is_null()));
            }
            d => panic!("{d:?}"),
        }
    }

    #[test]
    fn branch_writes_and_unprotected_tables_pass() {
        let c = append_to("audit");
        assert_eq!(
            decide_commit(
                &pol(ProxyMode::Enforce),
                ProxyMode::Enforce,
                "interop.t",
                &c,
                "x"
            ),
            Decision::Pass {
                class: "branch_write".into()
            }
        );
        let mut p = pol(ProxyMode::Enforce);
        p.tables = vec!["mart.*".into()];
        assert_eq!(
            decide_commit(&p, ProxyMode::Enforce, "interop.t", &append_to("main"), "x"),
            Decision::Pass {
                class: "unprotected".into()
            }
        );
    }

    #[test]
    fn compaction_create_and_table_wide_changes() {
        let mut c = append_to("main");
        c["updates"][0]["snapshot"]["summary"]["operation"] = serde_json::json!("replace");
        assert_eq!(
            decide_commit(&pol(ProxyMode::Enforce), ProxyMode::Enforce, "n.t", &c, "x"),
            Decision::Pass {
                class: "compaction".into()
            }
        );
        let create = serde_json::json!({"requirements": [{"type": "assert-create"}], "updates": [
            {"action": "set-snapshot-ref", "ref-name": "main", "type": "branch", "snapshot-id": 1}]});
        assert_eq!(
            decide_commit(
                &pol(ProxyMode::Enforce),
                ProxyMode::Enforce,
                "n.t",
                &create,
                "x"
            ),
            Decision::Pass {
                class: "create".into()
            }
        );
        let schema = serde_json::json!({"requirements": [], "updates": [
            {"action": "add-schema", "schema": {}}, {"action": "set-current-schema", "schema-id": -1}]});
        assert!(matches!(
            decide_commit(
                &pol(ProxyMode::Redirect),
                ProxyMode::Redirect,
                "n.t",
                &schema,
                "x"
            ),
            Decision::Refuse { .. }
        ));
        // set-current-schema alongside a data commit is held back on redirect
        let mut c = append_to("main");
        c["updates"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"action": "set-current-schema", "schema-id": 1}));
        match decide_commit(
            &pol(ProxyMode::Redirect),
            ProxyMode::Redirect,
            "n.t",
            &c,
            "x",
        ) {
            Decision::Redirect { body, notes, .. } => {
                assert!(!body["updates"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|u| u["action"] == "set-current-schema"));
                assert_eq!(notes.len(), 1);
            }
            d => panic!("{d:?}"),
        }
        let props = serde_json::json!({"requirements": [], "updates": [
            {"action": "remove-properties", "removals": ["table-code.hold"]}]});
        assert!(matches!(
            decide_commit(
                &pol(ProxyMode::Enforce),
                ProxyMode::Enforce,
                "n.t",
                &props,
                "x"
            ),
            Decision::Refuse { .. }
        ));
        let ok_props = serde_json::json!({"requirements": [], "updates": [
            {"action": "set-properties", "updates": {"write.wap.enabled": "true"}}]});
        assert_eq!(
            decide_commit(
                &pol(ProxyMode::Enforce),
                ProxyMode::Enforce,
                "n.t",
                &ok_props,
                "x"
            ),
            Decision::Pass {
                class: "metadata".into()
            }
        );
        let drop_main = serde_json::json!({"requirements": [], "updates": [
            {"action": "remove-snapshot-ref", "ref-name": "main"}]});
        assert!(matches!(
            decide_commit(
                &pol(ProxyMode::Redirect),
                ProxyMode::Redirect,
                "n.t",
                &drop_main,
                "x"
            ),
            Decision::Refuse { .. }
        ));
    }

    #[test]
    fn paths_and_config() {
        assert_eq!(split_prefix("/config"), (None, "config".into()));
        assert_eq!(
            split_prefix("/site-a/namespaces/ns/tables/t"),
            (Some("site-a".into()), "namespaces/ns/tables/t".into())
        );
        assert_eq!(
            split_prefix("/namespaces/ns"),
            (None, "namespaces/ns".into())
        );
        assert_eq!(fqn_from_segments("a%1Fb", "t"), "a.b.t");
        assert!(path_is_safe("/site-a/namespaces/a%1Fb/tables/t"));
        assert!(!path_is_safe("/site-a/../../api/management"));
        assert!(!path_is_safe("/site-a/%2e%2E/x"));
        assert!(!path_is_safe("/site-a/a%2Fb"));
        assert_eq!(percent_decode("a%2"), "a%2");
        let up = serde_json::json!({"defaults": {"uri": "http://real", "clients": "4"},
            "overrides": {"prefix": "upstream", "uri": "http://real"}, "endpoints": ["GET /v1/config"]});
        let out = rewrite_config(&up, "site-a");
        assert_eq!(out["overrides"]["prefix"], "site-a");
        assert!(out["overrides"].get("uri").is_none());
        assert!(out["defaults"].get("uri").is_none());
        assert_eq!(out["defaults"]["clients"], "4");
        assert_eq!(upstream_prefix(&up).as_deref(), Some("upstream"));
    }

    // End to end through the router, against a mock upstream catalog.
    mod e2e {
        use super::super::*;
        use axum::routing::{get, post};
        use axum::Router;
        use std::sync::{Arc, Mutex as StdMutex};

        type Seen = Arc<StdMutex<Vec<(String, serde_json::Value)>>>;

        async fn mock_upstream() -> (String, Seen) {
            let seen: Seen = Arc::new(StdMutex::new(Vec::new()));
            let s1 = seen.clone();
            let s2 = seen.clone();
            let s3 = seen.clone();
            let app = Router::new()
                .route(
                    "/v1/config",
                    get(|| async {
                        Json(serde_json::json!({"defaults": {"uri": "http://bypass"},
                            "overrides": {"prefix": "up", "uri": "http://bypass"}}))
                    }),
                )
                .route(
                    "/v1/up/namespaces/interop/tables/t",
                    get(move || {
                        let s = s1.clone();
                        async move {
                            s.lock().unwrap().push(("load".into(), serde_json::json!(null)));
                            Json(serde_json::json!({"metadata-location": "m", "metadata": {"format-version": 2}}))
                        }
                    })
                    .post(move |Json(b): Json<serde_json::Value>| {
                        let s = s2.clone();
                        async move {
                            s.lock().unwrap().push(("commit".into(), b));
                            Json(serde_json::json!({"metadata-location": "m2", "metadata": {"format-version": 2}}))
                        }
                    })
                    .delete(move || {
                        let s = s3.clone();
                        async move {
                            s.lock().unwrap().push(("drop".into(), serde_json::json!(null)));
                            StatusCode::NO_CONTENT
                        }
                    }),
                )
                .route("/v1/up/namespaces", post(|| async { StatusCode::OK }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            (format!("http://{addr}"), seen)
        }

        #[tokio::test]
        async fn proxy_modes_end_to_end() {
            let (up, seen) = mock_upstream().await;
            let tmp = tempfile::TempDir::new().unwrap();
            let state = AppState::init(tmp.path().to_path_buf(), None).unwrap();
            let mut cat = state.catalog_record("site-a").unwrap();
            cat.uri = up.clone();
            state.db.upsert_catalog(&cat).unwrap();
            let app = crate::routes::build_router(state.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let base = format!("http://{addr}/iceberg/v1");
            let c = reqwest::Client::new();

            // config: our prefix, no uri a client could follow around the proxy
            let cfg: serde_json::Value = c
                .get(format!("{base}/config?warehouse=site-a"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(cfg["overrides"]["prefix"], "site-a");
            assert!(cfg["overrides"].get("uri").is_none() && cfg["defaults"].get("uri").is_none());

            // load table passes through (upstream prefix "up" added) and records the reader
            let r = c
                .get(format!("{base}/site-a/namespaces/interop/tables/t"))
                .header("X-IceAge-Consumer", "finance-dash")
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 200);
            let reads = state
                .db
                .get_kv("iceberg_proxy_reads:site-a:interop.t")
                .unwrap()
                .unwrap();
            assert_eq!(reads["readers"]["finance-dash"], 1);

            let commit = serde_json::json!({
                "requirements": [{"type": "assert-ref-snapshot-id", "ref": "main", "snapshot-id": 1}],
                "updates": [{"action": "add-snapshot", "snapshot": {"snapshot-id": 2, "summary": {"operation": "append"}}},
                            {"action": "set-snapshot-ref", "ref-name": "main", "type": "branch", "snapshot-id": 2}]});
            let url = format!("{base}/site-a/namespaces/interop/tables/t");
            let commits = |seen: &Seen| {
                seen.lock()
                    .unwrap()
                    .iter()
                    .filter(|(k, _)| k == "commit")
                    .count()
            };

            // observe (default): forwarded unchanged, audited with what enforce would do
            let r = c.post(&url).json(&commit).send().await.unwrap();
            assert_eq!(r.status(), 200);
            assert_eq!(commits(&seen), 1);
            assert_eq!(seen.lock().unwrap().last().unwrap().1, commit);
            let ev = state
                .db
                .list_audit_events(10, None, Some("iceberg_proxy.commit"), None)
                .unwrap();
            assert_eq!(ev[0].outcome, "OBSERVED");
            assert_eq!(ev[0].details_json["enforce_would"], "refused");

            // enforce: 403 ForbiddenException, upstream not called
            let mut p = ProxyPolicy::observe("site-a");
            p.mode = ProxyMode::Enforce;
            let r = c
                .put(format!("http://{addr}/api/iceberg-proxy/policies/site-a"))
                .json(&p)
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 200);
            let r = c.post(&url).json(&commit).send().await.unwrap();
            assert_eq!(r.status(), 403);
            let body: serde_json::Value = r.json().await.unwrap();
            assert_eq!(body["error"]["type"], "ForbiddenException");
            assert!(body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("protected by IceAge"));
            assert_eq!(commits(&seen), 1);
            // branch commits still pass in enforce mode
            let mut on_branch = commit.clone();
            on_branch["updates"][1]["ref-name"] = serde_json::json!("audit");
            on_branch["requirements"][0]["ref"] = serde_json::json!("audit");
            assert_eq!(
                c.post(&url).json(&on_branch).send().await.unwrap().status(),
                200
            );
            assert_eq!(commits(&seen), 2);
            // dropping a protected table is refused
            assert_eq!(c.delete(&url).send().await.unwrap().status(), 403);

            // redirect: forwarded onto a fresh branch
            p.mode = ProxyMode::Redirect;
            p.open_pr = false;
            c.put(format!("http://{addr}/api/iceberg-proxy/policies/site-a"))
                .json(&p)
                .send()
                .await
                .unwrap();
            let r = c.post(&url).json(&commit).send().await.unwrap();
            assert_eq!(r.status(), 200);
            let branch = r
                .headers()
                .get("x-iceage-redirected-to")
                .unwrap()
                .to_str()
                .unwrap()
                .to_string();
            assert!(branch.starts_with("ext_"));
            let sent = seen.lock().unwrap().last().unwrap().1.clone();
            assert_eq!(sent["updates"][1]["ref-name"], serde_json::json!(branch));
            let ev = state
                .db
                .list_audit_events(10, None, Some("iceberg_proxy.commit"), None)
                .unwrap();
            assert_eq!(ev[0].outcome, "REDIRECTED");
        }
    }
}
