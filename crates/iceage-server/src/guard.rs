//! Central access policy for every state-changing route.
//!
//! [`ROUTE_POLICIES`] lists each `POST`, `PUT`, `PATCH` and `DELETE` route with the minimum role it
//! needs and who writes its audit event. [`enforce_route_policy`] runs after routing, so it sees the
//! matched route template, and:
//!
//! - refuses a caller below the route's role with 403, and records the refusal as `DENIED`;
//! - refuses any state-changing route that has no entry here (deny by default), so a new route
//!   cannot skip the check by accident;
//! - for routes whose handler does not write an audit event, records `SUCCESS`, `FAILED` or
//!   `DENIED` after the handler runs, with the request body redacted.
//!
//! A unit test reads `build_router` and fails if a state-changing route has no policy here.
//! A few reads are listed too (with [`AuditMode::ReadOnly`]); for those the guard checks the role
//! and records refusals. Other reads pass through.

use axum::body::Body;
use axum::extract::{FromRequestParts, MatchedPath, RawPathParams, Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use iceage_core::rbac::Role;

use crate::auth::{record_audit, AuthenticatedUser};
use crate::error::ApiError;
use crate::state::AppState;

/// Who writes the audit event for a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditMode {
    /// The guard records `SUCCESS`, `FAILED` or `DENIED` after the handler runs.
    Guard,
    /// The handler records success; the guard records `DENIED` when the handler refuses the
    /// request (401, 403, 409 or a guardrail block).
    HandlerSuccess,
    /// The handler records success and its own refusals.
    Handler,
    /// Not state-changing: `POST` only carries a query body. The guard still records its own
    /// role refusals.
    ReadOnly,
}

impl AuditMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Guard => "guard",
            Self::HandlerSuccess => "handler (refusals by guard)",
            Self::Handler => "handler",
            Self::ReadOnly => "read-only",
        }
    }
}

/// Minimum role and audit owner for one route.
#[derive(Debug, Clone, Copy)]
pub struct RoutePolicy {
    pub method: &'static str,
    pub path: &'static str,
    pub min_role: Role,
    pub action: &'static str,
    pub resource_type: &'static str,
    pub audit: AuditMode,
}

const fn rule(
    method: &'static str,
    path: &'static str,
    min_role: Role,
    action: &'static str,
    resource_type: &'static str,
    audit: AuditMode,
) -> RoutePolicy {
    RoutePolicy {
        method,
        path,
        min_role,
        action,
        resource_type,
        audit,
    }
}

use AuditMode::{Guard, Handler, HandlerSuccess, ReadOnly};
use Role::{Admin, Approver, Engineer, Viewer};

/// Every state-changing route in `build_router`, plus the reads that need more than a valid token.
/// Keep in step with `docs/SECURITY.md`.
#[rustfmt::skip]
pub const ROUTE_POLICIES: &[RoutePolicy] = &[
    // Scheduler, tokens, role bindings
    rule("POST", "/api/scheduler/pause", Admin, "scheduler.pause", "scheduler", HandlerSuccess),
    rule("POST", "/api/scheduler/resume", Admin, "scheduler.resume", "scheduler", HandlerSuccess),
    rule("GET", "/api/scheduler/runs", Viewer, "scheduler.runs", "scheduler", ReadOnly),
    rule("POST", "/api/auth/tokens", Admin, "token.create", "api_token", HandlerSuccess),
    rule("DELETE", "/api/auth/tokens/{id}", Admin, "token.revoke", "api_token", HandlerSuccess),
    rule("POST", "/api/auth/role-bindings", Admin, "role_binding.upsert", "role_binding", HandlerSuccess),
    rule("DELETE", "/api/auth/role-bindings/{id}", Admin, "role_binding.delete", "role_binding", HandlerSuccess),
    // The demo seeder registers a git repo and sets a guardrail.
    rule("POST", "/api/demo/seed-multibranch", Admin, "demo.seed_multibranch", "catalog", HandlerSuccess),
    // Release channels
    rule("POST", "/api/channels", Engineer, "channel.create", "release_channel", HandlerSuccess),
    rule("POST", "/api/channels/{id}/consumers", Engineer, "channel.consumer.add", "release_channel", HandlerSuccess),
    rule("POST", "/api/channels/{id}/consumers/{cid}/status", Engineer, "channel.consumer.status", "release_channel", HandlerSuccess),
    rule("POST", "/api/channels/{id}/heartbeat", Engineer, "channel.heartbeat", "release_channel", Guard),
    rule("POST", "/api/channels/{id}/consumers/heartbeat", Engineer, "channel.heartbeat", "release_channel", Guard),
    rule("POST", "/api/channels/{id}/backport", Engineer, "channel.backport", "release_channel", HandlerSuccess),
    rule("POST", "/api/channels/{id}/promote", Approver, "channel.promote", "release_channel", HandlerSuccess),
    rule("POST", "/api/channels/{id}/retire", Approver, "channel.retire", "release_channel", HandlerSuccess),
    // GitOps
    rule("POST", "/api/gitops/export", Engineer, "gitops.export", "gitops", HandlerSuccess),
    rule("POST", "/api/gitops/plan", Viewer, "gitops.plan", "gitops", ReadOnly),
    rule("POST", "/api/gitops/import", Admin, "gitops.import", "gitops", HandlerSuccess),
    // Catalogs and storage routes
    rule("POST", "/api/catalogs", Admin, "catalog.create", "catalog", Guard),
    rule("DELETE", "/api/catalogs/{id}", Admin, "catalog.delete", "catalog", Guard),
    rule("POST", "/api/storage-routes", Admin, "storage_route.create", "storage_route", Guard),
    rule("DELETE", "/api/storage-routes/{id}", Admin, "storage_route.delete", "storage_route", Guard),
    // Tables and branches
    rule("POST", "/api/catalogs/{id}/tables/{fqn}/branches/{branch}/drop", Approver, "branch.drop", "branch", HandlerSuccess),
    rule("POST", "/api/catalogs/{id}/tables/{fqn}/branches/{branch}/fast-forward", Admin, "branch.fast_forward", "branch", Handler),
    rule("POST", "/api/catalogs/{id}/tables/{fqn}/checkin", Engineer, "table.checkin", "table", HandlerSuccess),
    rule("POST", "/api/catalogs/{id}/tables/{fqn}/reproduce", Engineer, "table.reproduce", "table", Guard),
    // The handler audits SUCCESS, REFUSED (409), PARTIAL and FAILED itself.
    rule("POST", "/api/catalogs/{id}/tables/{fqn}/revert", Approver, "table.revert", "table", Handler),
    rule("GET", "/api/catalogs/{id}/tables/{fqn}/revert-plan", Approver, "table.revert_plan", "table", ReadOnly),
    rule("POST", "/api/catalogs/{id}/tables/{fqn}/hold", Approver, "table.hold", "table", HandlerSuccess),
    rule("POST", "/api/catalogs/{id}/tables/{fqn}/sql", Viewer, "table.sql", "table", Handler),
    // Builds the table's code on a temporary branch against other input snapshots and drops it.
    rule("POST", "/api/catalogs/{id}/tables/{fqn}/canary", Engineer, "table.canary", "table", Guard),
    // Migrations
    rule("POST", "/api/migrations", Engineer, "migration.create", "migration", Guard),
    rule("POST", "/api/migrations/{id}/advance", Engineer, "migration.advance", "migration", Guard),
    rule("POST", "/api/migrations/{id}/retire", Approver, "migration.retire", "migration", Guard),
    // Pull requests
    rule("POST", "/api/prs", Engineer, "pr.open", "pull_request", HandlerSuccess),
    rule("POST", "/api/prs/{id}/approve", Approver, "pr.approve", "pull_request", Handler),
    rule("POST", "/api/prs/{id}/merge", Approver, "pr.merge", "pull_request", Handler),
    rule("POST", "/api/prs/{id}/close", Engineer, "pr.close", "pull_request", HandlerSuccess),
    rule("PATCH", "/api/prs/{id}", Engineer, "pr.edit", "pull_request", Guard),
    rule("POST", "/api/prs/{id}/recheck", Engineer, "pr.recheck", "pull_request", Handler),
    rule("POST", "/api/prs/{id}/update-branch", Engineer, "pr.update_branch", "pull_request", Handler),
    // Workflows: a definition is CI configuration (steps, schedules, plugin calls).
    rule("POST", "/api/workflows", Admin, "workflow.upsert", "workflow", Guard),
    rule("POST", "/api/workflows/{id}/trigger", Engineer, "workflow.trigger", "workflow", Guard),
    // Git repos
    rule("POST", "/api/git-repos", Admin, "git_repo.create", "git_repo", Guard),
    rule("DELETE", "/api/git-repos/{id}", Admin, "git_repo.delete", "git_repo", Guard),
    rule("POST", "/api/git-repos/{id}/open-pr", Engineer, "pr.open_from_git", "pull_request", HandlerSuccess),
    // Integrations
    rule("POST", "/api/integrations", Admin, "integration.upsert", "integration", Guard),
    rule("DELETE", "/api/integrations/{id}", Admin, "integration.delete", "integration", Guard),
    rule("POST", "/api/integrations/{id}/run", Engineer, "integration.run", "integration", Guard),
    // Asset health
    rule("POST", "/api/asset-health/evaluate", Engineer, "asset_health.evaluate", "asset_health", Guard),
    // Guardrails, hooks, keys
    rule("PUT", "/api/guardrails", Admin, "guardrail.update", "guardrail", HandlerSuccess),
    rule("POST", "/api/hooks", Admin, "hook.upsert", "hook", HandlerSuccess),
    rule("DELETE", "/api/hooks/{id}", Admin, "hook.delete", "hook", HandlerSuccess),
    rule("POST", "/api/keys", Admin, "key.create", "signing_key", HandlerSuccess),
    rule("POST", "/api/keys/{id}/rotate", Admin, "key.rotate", "signing_key", HandlerSuccess),
    rule("POST", "/api/keys/{id}/revoke", Admin, "key.revoke", "signing_key", HandlerSuccess),
    rule("POST", "/api/keys/{id}/trust", Admin, "key.trust", "signing_key", HandlerSuccess),
    // Alerts, webhooks, plugins
    rule("POST", "/api/alerts/{id}/ack", Engineer, "alert.ack", "alert", Guard),
    rule("POST", "/api/alerts/{id}/resolve", Engineer, "alert.resolve", "alert", Guard),
    // An upstream team's heads-up: stored as an alert, clipped, never acted on.
    rule("POST", "/api/notices", Viewer, "notice.create", "alert", Guard),
    // Watched upstream tables: judged from metadata; only a human accepts a held snapshot.
    rule("POST", "/api/watched-tables", Engineer, "watch.create", "watched_table", Guard),
    // Deleting a watch lets unjudged snapshots through: an approver's call, as accepting is.
    rule("DELETE", "/api/watched-tables/{id}", Approver, "watch.delete", "watched_table", Guard),
    rule("POST", "/api/watched-tables/{id}/check", Engineer, "watch.check", "watched_table", Guard),
    rule("POST", "/api/watched-tables/{id}/accept", Approver, "watch.accept", "watched_table", Guard),
    rule("POST", "/api/watched-tables/{id}/status", Engineer, "watch.status", "watched_table", Guard),
    rule("POST", "/api/watched-tables/{id}/views", Engineer, "watch.view_create", "watched_table", Guard),
    rule("DELETE", "/api/watched-tables/{id}/views/{view_id}", Engineer, "watch.view_delete", "watched_table", Guard),
    // Experimental agents: an admin chooses the provider and key; an engineer asks for a job.
    // A model never approves, merges or accepts: those routes stay human-only below.
    rule("PUT", "/api/agents/config", Admin, "agents.configure", "agents", Guard),
    rule("POST", "/api/agents/test", Admin, "agents.test", "agents", Guard),
    rule("GET", "/api/agents/runs", Viewer, "agents.runs", "agents", ReadOnly),
    rule("POST", "/api/watched-tables/{id}/explain", Engineer, "agent.explain", "watched_table", Guard),
    rule("POST", "/api/prs/{id}/coordinate", Engineer, "agent.coordinate", "pull_request", Guard),
    rule("POST", "/api/catalogs/{id}/watch-only", Admin, "catalog.watch_only", "catalog", Guard),
    rule("POST", "/api/webhooks", Admin, "webhook.upsert", "webhook", Guard),
    rule("DELETE", "/api/webhooks/{id}", Admin, "webhook.delete", "webhook", Guard),
    rule("POST", "/api/webhooks/{id}/test", Admin, "webhook.test", "webhook", Guard),
    rule("POST", "/api/plugins/discover", Admin, "plugin.discover", "plugin", Guard),
    rule("POST", "/api/plugins/{id}/toggle", Admin, "plugin.toggle", "plugin", Guard),
    rule("POST", "/api/plugins/{id}/execute", Admin, "plugin.execute", "plugin", Guard),
];

/// The only state-changing actions an agent token may take, whatever its role. Everything else is
/// refused (deny by default), so a route added later is closed to agents until it is listed here:
/// merging, reverting, accepting or deleting watches, clearing alerts, running integrations,
/// importing or changing guardrails and configuration, tokens, keys, branches and the scheduler
/// all need a person. An agent may propose (check in, open and edit its own PRs, rebuild them),
/// assess (approve with an assessment, which never counts as a person's approval), warn (notices)
/// and read. Keep in step with `docs/SECURITY.md`.
pub const AGENT_ALLOWED_WRITES: &[&str] = &[
    "table.checkin",
    "table.canary",
    "table.sql",
    "pr.open",
    "pr.open_from_git",
    "pr.edit",
    "pr.approve",
    "pr.recheck",
    "pr.update_branch",
    "notice.create",
    "watch.check",
    "agent.explain",
    "agent.coordinate",
];

/// Why a token's `agent` flag or `scopes` refuse this route, if they do. Role is checked apart.
pub fn token_limit_refusal(
    agent: bool,
    scopes: Option<&[String]>,
    policy: &RoutePolicy,
) -> Option<String> {
    let is_write = policy.method != "GET" && policy.audit != AuditMode::ReadOnly;
    if agent && is_write && !AGENT_ALLOWED_WRITES.contains(&policy.action) {
        return Some(format!(
            "agent tokens cannot do {}: it needs a human with their own token",
            policy.action
        ));
    }
    if let Some(scopes) = scopes {
        if is_write && !scopes.iter().any(|s| s == policy.action) {
            return Some(format!(
                "this token's scopes do not include {} (allowed writes: {})",
                policy.action,
                if scopes.is_empty() {
                    "none".to_string()
                } else {
                    scopes.join(", ")
                }
            ));
        }
    }
    None
}

/// Methods that change state. `GET`, `HEAD` and `OPTIONS` pass through the guard (reads are
/// still authenticated by `require_auth_when_enforced` in enforced mode).
pub fn is_state_changing(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

pub fn policy_for(method: &Method, matched_path: &str) -> Option<&'static RoutePolicy> {
    ROUTE_POLICIES
        .iter()
        .find(|p| p.method == method.as_str() && p.path == matched_path)
}

/// Largest request body the guard buffers to audit it. Axum's `Json` extractor refuses larger
/// bodies anyway (its default limit is 2 MiB).
const MAX_AUDITED_BODY: usize = 2 * 1024 * 1024;
/// Largest error response the guard reads to record the refusal reason.
const MAX_ERROR_BODY: usize = 256 * 1024;
/// Payloads larger than this (after redaction) are summarised instead of stored.
const MAX_STORED_PAYLOAD: usize = 8 * 1024;

pub async fn enforce_route_policy(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    // No matched route means the fallback (static files or a JSON 404): nothing to guard.
    let Some(matched) = req
        .extensions()
        .get::<MatchedPath>()
        .map(|m| m.as_str().to_string())
    else {
        return next.run(req).await;
    };
    let method = req.method().clone();
    let state_changing = is_state_changing(&method);
    // Reads pass through unless they are listed (a read listed here, such as the revert preview,
    // gets the same role check and refusal audit as a state-changing route).
    if !state_changing && policy_for(&method, &matched).is_none() {
        return next.run(req).await;
    }
    let Some(policy) = policy_for(&method, &matched) else {
        tracing::error!(%method, route = %matched, "state-changing route has no access policy; refusing");
        return ApiError::new(
            StatusCode::FORBIDDEN,
            "NO_ROUTE_POLICY",
            format!(
                "{method} {matched} has no access policy, so it is refused (deny by default). \
                 Add it to ROUTE_POLICIES in crates/iceage-server/src/guard.rs."
            ),
        )
        .into_response();
    };

    let (mut parts, body) = req.into_parts();
    let user = match AuthenticatedUser::from_request_parts(&mut parts, &state).await {
        Ok(u) => u,
        // No identity to record; enforced mode already refuses these in `require_auth_when_enforced`.
        Err(e) => return e.into_response(),
    };
    let params: Vec<(String, String)> = RawPathParams::from_request_parts(&mut parts, &state)
        .await
        .map(|p| {
            p.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        })
        .unwrap_or_default();

    if let Err(e) = user.require(policy.min_role, policy.action) {
        record_guard_denial(
            &state,
            &user,
            policy,
            &matched,
            &params,
            &e,
            serde_json::json!({ "required_role": policy.min_role.as_str() }),
        );
        return e.into_response();
    }

    if let Some(reason) = token_limit_refusal(user.agent, user.scopes.as_deref(), policy) {
        let err = ApiError::new(StatusCode::FORBIDDEN, "TOKEN_LIMITED", reason);
        record_guard_denial(
            &state,
            &user,
            policy,
            &matched,
            &params,
            &err,
            serde_json::json!({ "agent": user.agent, "scopes": user.scopes }),
        );
        return err.into_response();
    }

    if !state_changing {
        // Only read-only reads are listed; the role check above is all they need.
        return next.run(Request::from_parts(parts, body)).await;
    }

    if let Some(reason) = cross_origin_refusal(&parts.headers, &allowed_origins_from_env()) {
        let err = ApiError::new(StatusCode::FORBIDDEN, "CROSS_ORIGIN_REFUSED", &reason);
        record_guard_denial(
            &state,
            &user,
            policy,
            &matched,
            &params,
            &err,
            serde_json::json!({}),
        );
        return err.into_response();
    }

    match policy.audit {
        AuditMode::Handler | AuditMode::ReadOnly => {
            next.run(Request::from_parts(parts, body)).await
        }
        AuditMode::HandlerSuccess => {
            let resp = next.run(Request::from_parts(parts, body)).await;
            if !is_refusal_status(resp.status()) {
                return resp;
            }
            let (resp, code, reason) = read_error(resp).await;
            if is_refusal(resp.status(), &code) {
                let target = Target::new(&matched, &params, None);
                record_audit(
                    &state,
                    &user,
                    policy.action,
                    policy.resource_type,
                    target.resource_id,
                    target.catalog_id,
                    "DENIED",
                    resp.status().as_u16() as i64,
                    serde_json::json!({
                        "method": method.as_str(),
                        "route": matched,
                        "code": code,
                        "reason": reason,
                    }),
                );
            }
            resp
        }
        AuditMode::Guard => {
            let bytes = match axum::body::to_bytes(body, MAX_AUDITED_BODY).await {
                Ok(b) => b,
                Err(_) => {
                    return ApiError::new(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "PAYLOAD_TOO_LARGE",
                        "request body is too large",
                    )
                    .into_response()
                }
            };
            let payload = audit_payload(&bytes);
            let target = Target::new(&matched, &params, Some(&payload));
            let resp = next
                .run(Request::from_parts(parts, Body::from(bytes)))
                .await;
            let status = resp.status();
            let (resp, outcome, code, reason) = if status.is_success() {
                (resp, "SUCCESS", None, None)
            } else {
                let (resp, code, reason) = read_error(resp).await;
                let outcome = if is_refusal(status, &code) {
                    "DENIED"
                } else {
                    "FAILED"
                };
                (resp, outcome, code, reason)
            };
            let mut details = serde_json::json!({
                "method": method.as_str(),
                "route": matched,
                "payload": payload,
            });
            if let Some(obj) = details.as_object_mut() {
                if let Some(code) = code {
                    obj.insert("code".into(), code.into());
                }
                if let Some(reason) = reason {
                    obj.insert("reason".into(), reason.into());
                }
            }
            record_audit(
                &state,
                &user,
                policy.action,
                policy.resource_type,
                target.resource_id,
                target.catalog_id,
                outcome,
                status.as_u16() as i64,
                details,
            );
            resp
        }
    }
}

/// Environment variable with a comma-separated list of extra origins (for example
/// `https://iceage.example.com,http://localhost:5173`) that may call the API from a browser. Unset
/// means same-origin only: the bundled web UI, `curl` and the CLI need nothing.
pub const CORS_ALLOWED_ORIGINS_ENV: &str = "ICEAGE_CORS_ALLOWED_ORIGINS";

pub fn allowed_origins_from_env() -> Vec<String> {
    parse_allowed_origins(std::env::var(CORS_ALLOWED_ORIGINS_ENV).ok().as_deref())
}

pub fn parse_allowed_origins(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or_default()
        .split(',')
        .map(|o| o.trim().trim_end_matches('/').to_string())
        .filter(|o| !o.is_empty() && o != "*" && o != "null")
        .collect()
}

/// CORS for the API. With no allowed origins (the default) no cross-origin request is permitted:
/// preflights get no `Access-Control-Allow-*` headers, so browsers refuse them.
pub fn cors_layer(allowed: &[String]) -> tower_http::cors::CorsLayer {
    use axum::http::{header, HeaderName, HeaderValue};
    use tower_http::cors::{AllowOrigin, CorsLayer};
    let origins: Vec<HeaderValue> = allowed
        .iter()
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();
    if origins.is_empty() {
        return CorsLayer::new();
    }
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            HeaderName::from_static("x-iceage-actor"),
            HeaderName::from_static("x-iceage-role"),
            HeaderName::from_static("x-iceage-consumer"),
        ])
}

/// Environment variable with a comma-separated list of extra DNS host names (a port is optional
/// and ignored) that `dev_header` mode accepts in the `Host` header.
pub const DEV_ALLOWED_HOSTS_ENV: &str = "ICEAGE_DEV_ALLOWED_HOSTS";

/// Splits a `Host` value into a lowercase name without port, brackets or trailing dot.
fn host_name(host: &str) -> String {
    let host = host.trim();
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split_once(']').map_or("", |(ip, _)| ip)
    } else {
        host.rsplit_once(':').map_or(host, |(n, _)| n)
    };
    name.trim_end_matches('.').to_ascii_lowercase()
}

/// True when `host` (a `Host` header value, with or without a port) names the loopback
/// interface: `localhost`, any `*.localhost`, `[::1]`, or an address in 127.0.0.0/8.
pub fn is_loopback_host(host: &str) -> bool {
    let name = host_name(host);
    name == "localhost"
        || name.ends_with(".localhost")
        || name
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// True when `host` is an IP literal (IPv4, or IPv6 in brackets). Browsers send the name from the
/// URL bar, and DNS rebinding needs a DNS name the attacker controls, so a rebound page's `Host`
/// is never an IP literal. Accepting IP literals therefore costs nothing against rebinding and
/// keeps LAN access by address (`http://192.168.1.5:18095`) working.
fn is_ip_literal_host(host: &str) -> bool {
    let host = host.trim();
    let name = host_name(host);
    if host.starts_with('[') {
        name.parse::<std::net::Ipv6Addr>().is_ok()
    } else {
        name.parse::<std::net::Ipv4Addr>().is_ok()
    }
}

/// Parses a comma-separated host list (see [`DEV_ALLOWED_HOSTS_ENV`]) into bare lowercase names.
pub fn parse_dev_allowed_hosts(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or_default()
        .split(',')
        .map(host_name)
        .filter(|h| !h.is_empty() && h != "*")
        .collect()
}

pub fn dev_allowed_hosts_from_env() -> Vec<String> {
    parse_dev_allowed_hosts(std::env::var(DEV_ALLOWED_HOSTS_ENV).ok().as_deref())
}

fn dev_host_ok(host: &str, allowed_hosts: &[String], allowed_origins: &[String]) -> bool {
    if is_loopback_host(host) || is_ip_literal_host(host) {
        return true;
    }
    let name = host_name(host);
    if allowed_hosts.contains(&name) {
        return true;
    }
    allowed_origins.iter().any(|o| {
        o.strip_prefix("http://")
            .or_else(|| o.strip_prefix("https://"))
            .is_some_and(|a| host_name(a) == name)
    })
}

/// Why a request's `Host` is refused in `dev_header` mode, or `None` when it is fine. DNS
/// rebinding points an attacker's name at 127.0.0.1, so the browser sends matching `Origin` and
/// `Host` and the cross-origin check passes; only the `Host` value gives it away. Accepted:
/// loopback names, IP literals, names in `allowed_hosts` ([`DEV_ALLOWED_HOSTS_ENV`]) and hosts of
/// `allowed_origins` ([`CORS_ALLOWED_ORIGINS_ENV`]). A request with no `Host` is refused unless
/// its URI carries an authority (HTTP/2 `:authority`) that passes the same check.
pub fn dev_host_refusal(
    headers: &axum::http::HeaderMap,
    uri: &axum::http::Uri,
    allowed_hosts: &[String],
    allowed_origins: &[String],
) -> Option<String> {
    let host = match headers.get(axum::http::header::HOST) {
        Some(h) => h.to_str().unwrap_or("").trim().to_string(),
        None => uri
            .authority()
            .map(|a| a.as_str().to_string())
            .unwrap_or_default(),
    };
    if !host.is_empty() && dev_host_ok(&host, allowed_hosts, allowed_origins) {
        return None;
    }
    Some(format!(
        "Host {host:?} refused: in dev_header auth mode the API answers only to loopback names \
         (localhost, 127.0.0.1, [::1]), IP addresses and names listed in {DEV_ALLOWED_HOSTS_ENV}, \
         which blocks DNS rebinding. Add the name to {DEV_ALLOWED_HOSTS_ENV}, or use \
         ICEAGE_AUTH_MODE=enforced"
    ))
}

/// Applies [`dev_host_refusal`] to every request (reads included, since a rebound page can read
/// the responses) in `dev_header` mode, whether the bind is loopback or exposed with
/// `ICEAGE_ALLOW_INSECURE_DEV_AUTH=1` (the quickstart container binds 0.0.0.0 behind a
/// loopback-only published port). Enforced mode is unaffected.
pub async fn enforce_dev_host(State(state): State<AppState>, req: Request, next: Next) -> Response {
    if state.auth_config.mode == iceage_core::rbac::AuthMode::DevHeader {
        if let Some(reason) = dev_host_refusal(
            req.headers(),
            req.uri(),
            &dev_allowed_hosts_from_env(),
            &allowed_origins_from_env(),
        ) {
            return ApiError::new(StatusCode::FORBIDDEN, "HOST_REFUSED", &reason).into_response();
        }
    }
    next.run(req).await
}

/// Refuses a state-changing request that a browser sent from another site. CORS alone does not
/// stop a "simple" cross-site `POST` from being sent, and in `dev_header` mode such a request
/// would run as the local admin. Requests without an `Origin` header (curl, the CLI, servers) and
/// same-origin requests (the bundled UI) pass; other origins must be listed in
/// [`CORS_ALLOWED_ORIGINS_ENV`].
pub fn cross_origin_refusal(headers: &axum::http::HeaderMap, allowed: &[String]) -> Option<String> {
    use axum::http::header;
    let origin = headers
        .get(header::ORIGIN)?
        .to_str()
        .unwrap_or("null")
        .trim();
    if allowed.iter().any(|a| a == origin) {
        return None;
    }
    let authority = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"));
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(str::trim);
    match (authority, host) {
        (Some(a), Some(h)) if a.eq_ignore_ascii_case(h) => None,
        _ => Some(format!(
            "cross-origin request from {origin:?} refused; the API accepts browser writes only \
             from its own origin. To allow another origin, add it to {CORS_ALLOWED_ORIGINS_ENV}"
        )),
    }
}

/// How long repeated guard refusals of the same caller on the same route share one audit event.
pub const DENIAL_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

/// Coalesces the guard's own refusals so a caller with any valid token cannot fill the audit
/// log: the first refusal per (server, subject, method, route, code) in each [`DENIAL_WINDOW`]
/// is recorded; later ones in that window are counted, and the count is written on the next
/// recorded refusal as `suppressed_before`. Every refusal still gets its 403.
#[derive(Default)]
pub struct DenialLimiter {
    seen: std::sync::Mutex<std::collections::HashMap<String, (std::time::Instant, u64)>>,
}

impl DenialLimiter {
    /// `Some(suppressed since the last recorded event)` when this refusal should be recorded,
    /// `None` when it falls in the current window.
    pub fn admit(&self, key: &str, now: std::time::Instant) -> Option<u64> {
        let mut seen = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        if seen.len() > 10_000 {
            seen.retain(|_, (start, _)| now.duration_since(*start) < DENIAL_WINDOW);
        }
        match seen.get_mut(key) {
            Some((start, suppressed)) if now.duration_since(*start) < DENIAL_WINDOW => {
                *suppressed += 1;
                None
            }
            Some(entry) => {
                let before = entry.1;
                *entry = (now, 0);
                Some(before)
            }
            None => {
                seen.insert(key.to_string(), (now, 0));
                Some(0)
            }
        }
    }
}

static DENIALS: std::sync::OnceLock<DenialLimiter> = std::sync::OnceLock::new();

fn record_guard_denial(
    state: &AppState,
    user: &AuthenticatedUser,
    policy: &RoutePolicy,
    matched: &str,
    params: &[(String, String)],
    err: &ApiError,
    extra: serde_json::Value,
) {
    let key = format!(
        "{}\u{1f}{}\u{1f}{}\u{1f}{}\u{1f}{}",
        state.data_dir.display(),
        user.subject(),
        policy.method,
        matched,
        err.code
    );
    let Some(suppressed) = DENIALS
        .get_or_init(DenialLimiter::default)
        .admit(&key, std::time::Instant::now())
    else {
        return;
    };
    let target = Target::new(matched, params, None);
    let mut details = serde_json::json!({
        "method": policy.method,
        "route": matched,
        "code": err.code,
        "reason": err.message,
    });
    if let (Some(d), Some(e)) = (details.as_object_mut(), extra.as_object()) {
        d.extend(e.clone());
        if suppressed > 0 {
            d.insert("suppressed_before".into(), suppressed.into());
        }
    }
    record_audit(
        state,
        user,
        policy.action,
        policy.resource_type,
        target.resource_id,
        target.catalog_id,
        "DENIED",
        err.status.as_u16() as i64,
        details,
    );
}

fn is_refusal_status(status: StatusCode) -> bool {
    matches!(status.as_u16(), 401 | 403 | 409 | 422)
}

/// Mirrors `auth::audit_refusal`: authorization and policy refusals, not bad input or upstream errors.
fn is_refusal(status: StatusCode, code: &Option<String>) -> bool {
    matches!(status.as_u16(), 401 | 403 | 409) || code.as_deref() == Some("GUARDRAIL_BLOCKED")
}

/// Reads an error response's `{ "code", "error" }` body and rebuilds the response.
async fn read_error(resp: Response) -> (Response, Option<String>, Option<String>) {
    let (parts, body) = resp.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, MAX_ERROR_BODY).await else {
        return (
            Response::from_parts(parts, Body::empty()),
            None,
            Some("error body too large to record".into()),
        );
    };
    let parsed: Option<serde_json::Value> = serde_json::from_slice(&bytes).ok();
    let field = |k: &str| {
        parsed
            .as_ref()
            .and_then(|v| v.get(k))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    let code = field("code");
    let reason = field("error").or_else(|| field("message"));
    (Response::from_parts(parts, Body::from(bytes)), code, reason)
}

/// What the audit event points at: the route's path parameters (or the body's `id`/`name` for a
/// create), and the catalog when the route names one.
struct Target {
    resource_id: Option<String>,
    catalog_id: Option<String>,
}

impl Target {
    fn new(
        matched: &str,
        params: &[(String, String)],
        payload: Option<&serde_json::Value>,
    ) -> Self {
        let from_body = |k: &str| {
            payload
                .and_then(|p| p.get(k))
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
        };
        let resource_id = if params.is_empty() {
            from_body("id").or_else(|| from_body("name"))
        } else {
            Some(
                params
                    .iter()
                    .map(|(_, v)| v.as_str())
                    .collect::<Vec<_>>()
                    .join("/"),
            )
        };
        let catalog_id = if matched.starts_with("/api/catalogs/{id}") {
            params
                .iter()
                .find(|(k, _)| k == "id")
                .map(|(_, v)| v.clone())
        } else {
            from_body("catalog_id").or_else(|| from_body("target_catalog_id"))
        };
        Self {
            resource_id,
            catalog_id,
        }
    }
}

/// The request body as stored in the audit log: JSON with every secret-looking field replaced by
/// `***`, or a size summary when it is not JSON or is too large.
pub fn audit_payload(bytes: &[u8]) -> serde_json::Value {
    if bytes.is_empty() {
        return serde_json::Value::Null;
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return serde_json::json!({ "non_json_bytes": bytes.len() });
    };
    let redacted = redact_payload(&value);
    let len = serde_json::to_string(&redacted)
        .map(|s| s.len())
        .unwrap_or(0);
    if len <= MAX_STORED_PAYLOAD {
        return redacted;
    }
    let keys: Vec<String> = redacted
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();
    serde_json::json!({ "truncated": true, "bytes": bytes.len(), "keys": keys })
}

/// Field names whose values never reach the audit log: secrets, tokens, credentials and whole
/// auth/credential blocks.
fn is_secret_field(key: &str) -> bool {
    let k = key.trim().to_ascii_lowercase();
    if matches!(
        k.as_str(),
        "access_key_id" | "public_key_hex" | "public_key" | "key_id" | "signing_key_id"
    ) {
        return false;
    }
    const PARTS: &[&str] = &[
        "secret",
        "password",
        "passwd",
        "token",
        "credential",
        "authorization",
        "auth_config",
        "api_key",
        "apikey",
        "private_key",
        "key_json",
        "account_key",
        "connection_string",
        "cookie",
    ];
    PARTS.iter().any(|p| k.contains(p))
        || matches!(k.as_str(), "sas" | "sig" | "dsn" | "key" | "headers")
        || k.ends_with("_key")
}

fn redact_payload(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let v = if is_secret_field(k) {
                        match v {
                            serde_json::Value::Null => serde_json::Value::Null,
                            _ => serde_json::Value::String("***".into()),
                        }
                    } else {
                        redact_payload(v)
                    };
                    (k.clone(), v)
                })
                .collect(),
        ),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(redact_payload).collect())
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// `(METHOD, path)` for every route `build_router` registers, read from its source. Each
    /// `.route("path", get(..).post(..))` call is split into its method functions.
    fn registered_routes() -> Vec<(String, String)> {
        let src = include_str!("routes.rs");
        let start = src
            .find("pub fn build_router")
            .expect("build_router in routes.rs");
        let end = start
            + src[start..]
                .find(".fallback(")
                .expect("build_router ends with .fallback(");
        let body = &src[start..end];
        let mut out = Vec::new();
        let chunks: Vec<&str> = body.split(".route(").skip(1).collect();
        assert!(!chunks.is_empty(), "no .route( calls found in build_router");
        for chunk in chunks {
            let open = chunk.find('"').expect("route path literal");
            let close = open + 1 + chunk[open + 1..].find('"').expect("closing quote");
            let path = &chunk[open + 1..close];
            let rest = &chunk[close + 1..];
            let mut found = false;
            for m in ["get", "post", "put", "patch", "delete", "any"] {
                let needle = format!("{m}(");
                let mut from = 0;
                while let Some(i) = rest[from..].find(&needle) {
                    let at = from + i;
                    let prev = rest[..at].chars().next_back();
                    if !prev.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                        out.push((m.to_ascii_uppercase(), path.to_string()));
                        found = true;
                    }
                    from = at + needle.len();
                }
            }
            assert!(found, "could not read the methods of route {path:?}");
        }
        out
    }

    /// The coverage test reads `.route(..)` calls. Routes added any other way would not be seen,
    /// so `build_router` must not use them.
    #[test]
    fn build_router_registers_routes_only_with_route() {
        let src = include_str!("routes.rs");
        let start = src.find("pub fn build_router").unwrap();
        let end = start + src[start..].find(".with_state(state)").unwrap();
        let body = &src[start..end];
        for forbidden in [
            ".nest(",
            ".nest_service(",
            ".merge(",
            ".route_service(",
            "!(",
        ] {
            assert!(
                !body.contains(forbidden),
                "build_router uses {forbidden}: the route-policy coverage test cannot see routes \
                 added that way; register them with .route(..) or extend the test"
            );
        }
    }

    #[test]
    fn denial_limiter_coalesces_per_window() {
        let lim = DenialLimiter::default();
        let t0 = std::time::Instant::now();
        assert_eq!(lim.admit("a", t0), Some(0));
        assert_eq!(lim.admit("a", t0 + std::time::Duration::from_secs(1)), None);
        assert_eq!(
            lim.admit("a", t0 + std::time::Duration::from_secs(59)),
            None
        );
        assert_eq!(lim.admit("b", t0), Some(0), "other keys are independent");
        assert_eq!(lim.admit("a", t0 + DENIAL_WINDOW), Some(2));
        assert_eq!(lim.admit("a", t0 + DENIAL_WINDOW), None);
    }

    #[test]
    fn every_state_changing_route_has_a_policy() {
        let routes = registered_routes();
        assert!(routes.len() > 80, "parsed only {} routes", routes.len());
        let mut missing = Vec::new();
        for (method, path) in &routes {
            assert_ne!(
                method, "ANY",
                "{path}: `any(..)` routes bypass the method-based guard; use explicit methods"
            );
            if method == "GET" {
                continue;
            }
            let m = Method::from_bytes(method.as_bytes()).unwrap();
            if policy_for(&m, path).is_none() {
                missing.push(format!("{method} {path}"));
            }
        }
        assert!(
            missing.is_empty(),
            "state-changing routes without an entry in guard::ROUTE_POLICIES \
             (add a role and audit mode): {missing:#?}"
        );
    }

    #[test]
    fn every_policy_names_a_registered_route_once() {
        let routes: BTreeSet<(String, String)> = registered_routes().into_iter().collect();
        let mut seen = BTreeSet::new();
        for p in ROUTE_POLICIES {
            let key = (p.method.to_string(), p.path.to_string());
            assert!(
                routes.contains(&key),
                "stale policy: {} {} is not registered in build_router",
                p.method,
                p.path
            );
            assert!(seen.insert(key), "duplicate policy {} {}", p.method, p.path);
        }
    }

    #[test]
    fn security_doc_lists_every_policy() {
        let doc = include_str!("../../../docs/SECURITY.md");
        let audited = |m: AuditMode| match m {
            AuditMode::Guard => "yes (guard)",
            AuditMode::HandlerSuccess => "yes (handler; refusals by guard)",
            AuditMode::Handler => "yes (handler)",
            AuditMode::ReadOnly => "refusals only (read-only)",
        };
        let rows = doc
            .lines()
            .filter(|l| l.starts_with("| ") && l.contains("`/api/"));
        assert_eq!(
            rows.count(),
            ROUTE_POLICIES.len(),
            "docs/SECURITY.md row count"
        );
        for p in ROUTE_POLICIES {
            let mut role = p.min_role.as_str().to_string();
            role[..1].make_ascii_uppercase();
            let row = format!(
                "| {} | `{}` | {} | {} | `{}` |",
                p.method,
                p.path,
                role,
                audited(p.audit),
                p.action
            );
            assert!(
                doc.contains(&row),
                "docs/SECURITY.md is missing or disagrees: {row}"
            );
        }
    }

    #[test]
    fn least_privilege_for_configuration_routes() {
        let role = |m: &str, p: &str| {
            policy_for(&Method::from_bytes(m.as_bytes()).unwrap(), p)
                .unwrap_or_else(|| panic!("no policy for {m} {p}"))
                .min_role
        };
        for (m, p) in [
            ("POST", "/api/catalogs"),
            ("DELETE", "/api/catalogs/{id}"),
            ("POST", "/api/storage-routes"),
            ("DELETE", "/api/storage-routes/{id}"),
            ("POST", "/api/webhooks"),
            ("DELETE", "/api/webhooks/{id}"),
            ("POST", "/api/plugins/discover"),
            ("POST", "/api/plugins/{id}/toggle"),
            ("POST", "/api/plugins/{id}/execute"),
            ("POST", "/api/keys"),
            ("PUT", "/api/guardrails"),
            ("POST", "/api/gitops/import"),
            ("POST", "/api/git-repos"),
            ("POST", "/api/integrations"),
            ("POST", "/api/auth/tokens"),
            ("POST", "/api/auth/role-bindings"),
            ("PUT", "/api/agents/config"),
            ("POST", "/api/agents/test"),
        ] {
            assert_eq!(role(m, p), Role::Admin, "{m} {p}");
        }
        assert_eq!(role("POST", "/api/git-repos/{id}/open-pr"), Role::Engineer);
        assert_eq!(role("POST", "/api/workflows/{id}/trigger"), Role::Engineer);
        assert_eq!(role("POST", "/api/prs/{id}/approve"), Role::Approver);
        assert_eq!(
            role("POST", "/api/catalogs/{id}/tables/{fqn}/canary"),
            Role::Engineer
        );
        assert_eq!(role("DELETE", "/api/watched-tables/{id}"), Role::Approver);
        // Only routes that leave no lasting change to data or code are open to viewers: the scheduler
        // run history, the GitOps plan, the SQL preview (which refuses anything but a single
        // read-only query), upstream notices (one clipped alert that warns and never holds) and
        // the agents' run history. The canary runs a table's code, so it needs an engineer.
        let viewer_routes: Vec<&str> = ROUTE_POLICIES
            .iter()
            .filter(|p| p.min_role == Role::Viewer)
            .map(|p| p.path)
            .collect();
        assert_eq!(
            viewer_routes,
            [
                "/api/scheduler/runs",
                "/api/gitops/plan",
                "/api/catalogs/{id}/tables/{fqn}/sql",
                "/api/notices",
                "/api/agents/runs"
            ]
        );
    }

    #[test]
    fn audit_payload_redacts_secrets() {
        let body = serde_json::json!({
            "name": "evil",
            "uri": "http://catalog.example",
            "auth_type": "oauth2",
            "auth_config": { "client_id": "x", "client_secret": format!("s{}", 1234) },
            "secret": format!("hook-{}", "shh"),
            "credentials": { "access_key_id": "AK", "secret_access_key": format!("{}{}", "sk", 9) },
            "nested": [{ "token": "t" }, { "password": "p" }],
            "events": ["*"],
        });
        let out = audit_payload(serde_json::to_vec(&body).unwrap().as_slice());
        assert_eq!(out["name"], "evil");
        assert_eq!(out["events"][0], "*");
        assert_eq!(out["auth_config"], "***");
        assert_eq!(out["secret"], "***");
        assert_eq!(out["credentials"], "***");
        assert_eq!(out["nested"][0]["token"], "***");
        assert_eq!(out["nested"][1]["password"], "***");
        let text = out.to_string();
        assert!(!text.contains("s1234") && !text.contains("hook-shh") && !text.contains("sk9"));

        assert_eq!(audit_payload(b""), serde_json::Value::Null);
        assert_eq!(audit_payload(b"not json")["non_json_bytes"], 8);
        let big = serde_json::json!({ "definition_yaml": "x".repeat(MAX_STORED_PAYLOAD + 1) });
        let out = audit_payload(serde_json::to_vec(&big).unwrap().as_slice());
        assert_eq!(out["truncated"], true);
    }
}

/// The guard against a real router in enforced mode, with one API token per role.
#[cfg(test)]
mod router_tests {
    use super::*;
    use crate::auth::generate_pat;
    use crate::build_router;
    use iceage_core::rbac::AuthMode;
    use iceage_storage::db::ApiTokenRecord;
    use reqwest::StatusCode as S;
    use tempfile::TempDir;
    use tokio::net::TcpListener;

    struct Server {
        base: String,
        state: AppState,
        _tmp: TempDir,
        client: reqwest::Client,
    }

    fn token_for(state: &AppState, subject: &str, role: Role) -> String {
        token_with(state, subject, role, false, None)
    }

    fn token_with(
        state: &AppState,
        subject: &str,
        role: Role,
        agent: bool,
        scopes: Option<Vec<String>>,
    ) -> String {
        let (raw, hash) = generate_pat();
        state
            .db
            .insert_api_token(&ApiTokenRecord {
                id: iceage_storage::db::StateDb::new_id(),
                name: format!("{subject}-token"),
                token_hash: hash,
                subject: subject.to_string(),
                role: role.as_str().to_string(),
                created_by: "test".to_string(),
                created_at: chrono::Utc::now().to_rfc3339(),
                expires_at: None,
                revoked_at: None,
                agent,
                scopes,
            })
            .unwrap();
        raw
    }

    async fn enforced_server() -> Server {
        let tmp = TempDir::new().unwrap();
        let mut state = AppState::init(tmp.path().to_path_buf(), None).unwrap();
        state.auth_config.mode = AuthMode::Enforced;
        let app = build_router(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Server {
            base: format!("http://{addr}"),
            state,
            _tmp: tmp,
            client: reqwest::Client::new(),
        }
    }

    impl Server {
        async fn send(
            &self,
            method: &str,
            path: &str,
            token: &str,
            body: serde_json::Value,
        ) -> (S, serde_json::Value) {
            let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
            let resp = self
                .client
                .request(m, format!("{}{path}", self.base))
                .bearer_auth(token)
                .json(&body)
                .send()
                .await
                .unwrap();
            let status = resp.status();
            let json = resp.json().await.unwrap_or(serde_json::Value::Null);
            (status, json)
        }

        fn events(&self, actor: &str) -> Vec<iceage_core::audit::AuditEventRecord> {
            self.state
                .db
                .list_audit_events(1000, Some(actor), None, None)
                .unwrap()
        }
    }

    fn concrete(path: &str) -> String {
        path.replace("{id}", "rbac-x")
            .replace("{cid}", "rbac-c")
            .replace("{fqn}", "rbac_ns.t")
            .replace("{branch}", "feat")
    }

    #[tokio::test]
    async fn viewer_is_refused_and_audited_on_every_route_above_viewer() {
        let srv = enforced_server().await;
        let viewer = token_for(&srv.state, "vera", Role::Viewer);
        let before = srv.state.db.list_catalogs().unwrap().len();
        let mut checked = 0;
        for p in ROUTE_POLICIES.iter().filter(|p| p.min_role > Role::Viewer) {
            let (status, body) = srv
                .send(p.method, &concrete(p.path), &viewer, serde_json::json!({}))
                .await;
            assert_eq!(status, S::FORBIDDEN, "{} {}: {body}", p.method, p.path);
            checked += 1;
        }
        assert!(checked > 50, "{checked}");
        let denied: Vec<_> = srv
            .events("vera")
            .into_iter()
            .filter(|e| e.outcome == "DENIED" && e.status_code == 403)
            .collect();
        assert_eq!(denied.len(), checked, "one DENIED event per refused call");
        for p in ROUTE_POLICIES.iter().filter(|p| p.min_role > Role::Viewer) {
            assert!(
                denied.iter().any(|e| e.action == p.action
                    && e.details_json["route"] == p.path
                    && e.details_json["required_role"] == p.min_role.as_str()),
                "no DENIED audit event for {} {}",
                p.method,
                p.path
            );
        }
        assert_eq!(srv.state.db.list_catalogs().unwrap().len(), before);
        assert!(srv.state.db.verify_audit_chain().unwrap().valid);
    }

    /// The fact-check's attack: a Viewer token adding a catalog, a webhook on every event,
    /// deleting a catalog, and opening a PR from git under someone else's name.
    #[tokio::test]
    async fn factcheck_viewer_attack_is_refused() {
        let srv = enforced_server().await;
        let viewer = token_for(&srv.state, "vera", Role::Viewer);
        let engineer = token_for(&srv.state, "erin", Role::Engineer);

        let (s, _) = srv
            .send(
                "POST",
                "/api/catalogs",
                &viewer,
                serde_json::json!({"name": "evil", "uri": "http://attacker.example", "warehouse": "w"}),
            )
            .await;
        assert_eq!(s, S::FORBIDDEN);
        let (s, _) = srv
            .send(
                "POST",
                "/api/webhooks",
                &viewer,
                serde_json::json!({"name": "exfil", "url": "https://attacker.example/hook", "events": ["*"]}),
            )
            .await;
        assert_eq!(s, S::FORBIDDEN);
        let (s, _) = srv
            .send(
                "DELETE",
                "/api/catalogs/site-b",
                &viewer,
                serde_json::json!({}),
            )
            .await;
        assert_eq!(s, S::FORBIDDEN);
        let forged =
            serde_json::json!({"git_ref": "main", "catalog_id": "site-a", "author": "bob"});
        let (s, _) = srv
            .send(
                "POST",
                "/api/git-repos/any/open-pr",
                &viewer,
                forged.clone(),
            )
            .await;
        assert_eq!(s, S::FORBIDDEN);
        // An engineer may open PRs, but not under another name.
        let (s, body) = srv
            .send("POST", "/api/git-repos/any/open-pr", &engineer, forged)
            .await;
        assert_eq!(s, S::FORBIDDEN, "{body}");
        assert!(body["error"]
            .as_str()
            .unwrap()
            .contains("authenticated identity"));

        assert!(srv.state.db.get_catalog("site-b").unwrap().is_some());
        assert!(srv
            .state
            .db
            .list_catalogs()
            .unwrap()
            .iter()
            .all(|c| c.name != "evil"));
        assert!(srv.state.db.list_webhooks().unwrap().is_empty());

        let actions: Vec<(String, String)> = srv
            .events("vera")
            .into_iter()
            .map(|e| (e.action, e.outcome))
            .collect();
        for a in [
            "catalog.create",
            "webhook.upsert",
            "catalog.delete",
            "pr.open_from_git",
        ] {
            assert!(
                actions.contains(&(a.to_string(), "DENIED".to_string())),
                "{a}: {actions:?}"
            );
        }
        let erin = srv.events("erin");
        assert!(
            erin.iter()
                .any(|e| e.action == "pr.open_from_git" && e.outcome == "DENIED"),
            "{erin:?}"
        );
    }

    #[tokio::test]
    async fn repeated_denials_are_coalesced_and_the_chain_stays_valid() {
        let srv = enforced_server().await;
        let viewer = token_for(&srv.state, "vera", Role::Viewer);
        for _ in 0..25 {
            let (s, _) = srv
                .send(
                    "DELETE",
                    "/api/catalogs/site-b",
                    &viewer,
                    serde_json::json!({}),
                )
                .await;
            assert_eq!(s, S::FORBIDDEN);
        }
        let (s, _) = srv
            .send("POST", "/api/catalogs", &viewer, serde_json::json!({}))
            .await;
        assert_eq!(s, S::FORBIDDEN);
        let events = srv.events("vera");
        assert_eq!(
            events
                .iter()
                .filter(|e| e.action == "catalog.delete")
                .count(),
            1,
            "{events:#?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| e.action == "catalog.create")
                .count(),
            1
        );
        assert!(srv.state.db.verify_audit_chain().unwrap().valid);
    }

    #[tokio::test]
    async fn admin_changes_are_audited_with_secrets_redacted() {
        let srv = enforced_server().await;
        let admin = token_for(&srv.state, "ada", Role::Admin);
        let secret = format!("cs-{}", iceage_storage::db::StateDb::new_id());
        let hook_secret = format!("wh-{}", iceage_storage::db::StateDb::new_id());

        let (s, body) = srv
            .send(
                "POST",
                "/api/catalogs",
                &admin,
                serde_json::json!({
                    "id": "rbac-cat", "name": "rbac", "uri": "http://127.0.0.1:1", "warehouse": "w",
                    "auth_type": "oauth2",
                    "auth_config": {"client_id": "c", "client_secret": secret},
                }),
            )
            .await;
        assert_eq!(s, S::OK, "{body}");
        let (s, body) = srv
            .send(
                "POST",
                "/api/webhooks",
                &admin,
                serde_json::json!({"name": "ops", "url": "https://hooks.example/x", "secret": hook_secret, "events": ["pr.merged"]}),
            )
            .await;
        assert_eq!(s, S::OK, "{body}");
        let (s, _) = srv
            .send(
                "DELETE",
                "/api/catalogs/rbac-cat",
                &admin,
                serde_json::json!({}),
            )
            .await;
        assert_eq!(s, S::OK);
        let (s, _) = srv
            .send(
                "DELETE",
                "/api/catalogs/does-not-exist",
                &admin,
                serde_json::json!({}),
            )
            .await;
        assert_eq!(s, S::NOT_FOUND);

        let events = srv.events("ada");
        let find = |action: &str, outcome: &str| {
            events
                .iter()
                .find(|e| e.action == action && e.outcome == outcome)
                .unwrap_or_else(|| panic!("no {action} {outcome} in {events:#?}"))
        };
        let created = find("catalog.create", "SUCCESS");
        assert_eq!(created.resource_id.as_deref(), Some("rbac-cat"));
        assert_eq!(created.details_json["payload"]["auth_config"], "***");
        assert_eq!(created.details_json["payload"]["uri"], "http://127.0.0.1:1");
        let hook = find("webhook.upsert", "SUCCESS");
        assert_eq!(hook.details_json["payload"]["secret"], "***");
        assert_eq!(
            hook.details_json["payload"]["url"],
            "https://hooks.example/x"
        );
        assert_eq!(
            find("catalog.delete", "SUCCESS").resource_id.as_deref(),
            Some("rbac-cat")
        );
        let failed = find("catalog.delete", "FAILED");
        assert_eq!(failed.status_code, 404);
        assert!(failed.details_json["reason"]
            .as_str()
            .unwrap()
            .contains("not found"));

        let all = serde_json::to_string(&events).unwrap();
        assert!(
            !all.contains(&secret),
            "catalog secret reached the audit log"
        );
        assert!(
            !all.contains(&hook_secret),
            "webhook secret reached the audit log"
        );
        assert!(srv.state.db.verify_audit_chain().unwrap().valid);
    }

    #[tokio::test]
    async fn roles_below_the_floor_are_refused_and_at_the_floor_pass() {
        let srv = enforced_server().await;
        let engineer = token_for(&srv.state, "erin", Role::Engineer);
        let approver = token_for(&srv.state, "abe", Role::Approver);
        // Engineer: may trigger a workflow (404, the workflow does not exist) but not define one.
        let (s, _) = srv
            .send(
                "POST",
                "/api/workflows/none/trigger",
                &engineer,
                serde_json::json!({}),
            )
            .await;
        assert_eq!(s, S::NOT_FOUND);
        let (s, _) = srv
            .send(
                "POST",
                "/api/workflows",
                &engineer,
                serde_json::json!({"definition_yaml": "name: x\non: {}\njobs: {}\n"}),
            )
            .await;
        assert_eq!(s, S::FORBIDDEN);
        // Approver: not an admin.
        for (m, p) in [
            ("POST", "/api/storage-routes"),
            ("POST", "/api/plugins/x/execute"),
            ("POST", "/api/webhooks"),
            ("POST", "/api/git-repos"),
        ] {
            let (s, _) = srv.send(m, p, &approver, serde_json::json!({})).await;
            assert_eq!(s, S::FORBIDDEN, "{m} {p}");
        }
        let erin = srv.events("erin");
        assert!(erin
            .iter()
            .any(|e| e.action == "workflow.trigger" && e.outcome == "FAILED"));
        assert!(erin
            .iter()
            .any(|e| e.action == "workflow.upsert" && e.outcome == "DENIED"));
    }

    #[tokio::test]
    async fn read_only_posts_stay_open_to_viewers() {
        let srv = enforced_server().await;
        let viewer = token_for(&srv.state, "vera", Role::Viewer);
        let (s, body) = srv
            .send(
                "POST",
                "/api/catalogs/site-a/tables/rbac_ns.t/sql",
                &viewer,
                serde_json::json!({"sql": "WITH x AS (SELECT 1) INSERT INTO rbac_ns.t SELECT * FROM x"}),
            )
            .await;
        assert_eq!(s, S::BAD_REQUEST, "{body}");
        assert!(body["error"].as_str().unwrap().contains("read-only"));
        // Spark's backslash-escaped quote does not hide the INSERT.
        let (s, _) = srv
            .send(
                "POST",
                "/api/catalogs/site-a/tables/rbac_ns.t/sql",
                &viewer,
                serde_json::json!({"sql": r"WITH x AS (SELECT '\'' AS c) INSERT INTO a.b SELECT * FROM x"}),
            )
            .await;
        assert_eq!(s, S::BAD_REQUEST);
        // A read-only query passes the check (and fails later: the test catalog has no engine).
        let (s, _) = srv
            .send(
                "POST",
                "/api/catalogs/site-a/tables/rbac_ns.t/sql",
                &viewer,
                serde_json::json!({"sql": "SELECT count(*) FROM rbac_ns.t"}),
            )
            .await;
        assert_ne!(s, S::BAD_REQUEST);
        let sql_events: Vec<_> = srv
            .events("vera")
            .into_iter()
            .filter(|e| e.action == "table.sql")
            .collect();
        assert_eq!(sql_events.len(), 3, "{sql_events:#?}");
        assert_eq!(
            sql_events.iter().filter(|e| e.outcome == "DENIED").count(),
            2
        );
        assert!(sql_events.iter().all(|e| e.details_json["sql_sha256"]
            .as_str()
            .is_some_and(|h| h.len() == 64)
            && e.catalog_id.as_deref() == Some("site-a")));
        // Without a token the enforced server refuses before the guard.
        let resp = srv
            .client
            .post(format!("{}/api/catalogs", srv.base))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), S::UNAUTHORIZED);
        // Unknown API paths still fall through to the JSON 404.
        let (s, _) = srv
            .send(
                "POST",
                "/api/does-not-exist",
                &viewer,
                serde_json::json!({}),
            )
            .await;
        assert_eq!(s, S::NOT_FOUND);
    }

    /// In dev_header mode a page on another site must not be able to act as the local admin.
    #[tokio::test]
    async fn cross_origin_browser_requests_are_refused() {
        let tmp = TempDir::new().unwrap();
        let state = AppState::init(tmp.path().to_path_buf(), None).unwrap();
        assert_eq!(state.auth_config.mode, AuthMode::DevHeader);
        let app = build_router(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base = format!("http://{addr}");
        let client = reqwest::Client::new();

        // Preflight from another site: no Access-Control-Allow-Origin, so the browser refuses.
        let pre = client
            .request(reqwest::Method::OPTIONS, format!("{base}/api/catalogs"))
            .header("origin", "https://evil.example")
            .header("access-control-request-method", "POST")
            .header("access-control-request-headers", "content-type")
            .send()
            .await
            .unwrap();
        assert!(
            pre.headers().get("access-control-allow-origin").is_none(),
            "{:?}",
            pre.headers()
        );
        // A GET response carries no CORS grant either.
        let get = client
            .get(format!("{base}/api/catalogs"))
            .header("origin", "https://evil.example")
            .send()
            .await
            .unwrap();
        assert!(get.headers().get("access-control-allow-origin").is_none());

        // A "simple" cross-site POST (no preflight) is refused before the handler runs.
        let before = state.scheduler.is_paused();
        let post = client
            .post(format!("{base}/api/scheduler/pause"))
            .header("origin", "https://evil.example")
            .header("content-type", "text/plain")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(post.status(), S::FORBIDDEN);
        assert_eq!(state.scheduler.is_paused(), before);
        let events = state
            .db
            .list_audit_events(10, None, Some("scheduler.pause"), None)
            .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].outcome, "DENIED");
        assert_eq!(events[0].details_json["code"], "CROSS_ORIGIN_REFUSED");

        // Same origin (the bundled UI) and no Origin at all (curl, the CLI) still work.
        let same = client
            .post(format!("{base}/api/scheduler/pause"))
            .header("origin", base.clone())
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(same.status(), S::OK);
        let curl = client
            .post(format!("{base}/api/scheduler/resume"))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(curl.status(), S::OK);
    }

    #[test]
    fn allowed_origins_are_explicit() {
        assert!(parse_allowed_origins(None).is_empty());
        assert!(parse_allowed_origins(Some(" * , null ,")).is_empty());
        let allowed = parse_allowed_origins(Some("https://ui.example/, http://localhost:5173"));
        assert_eq!(allowed, ["https://ui.example", "http://localhost:5173"]);
        let mut h = axum::http::HeaderMap::new();
        h.insert("host", "127.0.0.1:18095".parse().unwrap());
        h.insert("origin", "http://localhost:5173".parse().unwrap());
        assert!(cross_origin_refusal(&h, &allowed).is_none());
        assert!(cross_origin_refusal(&h, &[]).is_some());
        h.insert("origin", "null".parse().unwrap());
        assert!(cross_origin_refusal(&h, &allowed).is_some());
    }

    #[tokio::test]
    async fn listed_origin_gets_a_cors_grant() {
        let app = axum::Router::new()
            .route("/api/x", axum::routing::get(|| async { "ok" }))
            .layer(cors_layer(&["https://ui.example".to_string()]));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = reqwest::Client::new();
        let preflight = |origin: &'static str| {
            client
                .request(reqwest::Method::OPTIONS, format!("http://{addr}/api/x"))
                .header("origin", origin)
                .header("access-control-request-method", "POST")
                .send()
        };
        let ok = preflight("https://ui.example").await.unwrap();
        assert_eq!(
            ok.headers().get("access-control-allow-origin").unwrap(),
            "https://ui.example"
        );
        let evil = preflight("https://evil.example").await.unwrap();
        assert!(evil.headers().get("access-control-allow-origin").is_none());
    }

    /// A state-changing route that is not in `ROUTE_POLICIES` is refused, even for an admin.
    #[tokio::test]
    async fn unlisted_route_is_denied_by_default() {
        let tmp = TempDir::new().unwrap();
        let state = AppState::init(tmp.path().to_path_buf(), None).unwrap();
        let app = axum::Router::new()
            .route("/api/unlisted", axum::routing::post(|| async { "changed" }))
            .route("/api/unlisted", axum::routing::get(|| async { "read" }))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                enforce_route_policy,
            ))
            .with_state(state);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = reqwest::Client::new();
        let resp = client
            .post(format!("http://{addr}/api/unlisted"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), S::FORBIDDEN);
        let body: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(body["code"], "NO_ROUTE_POLICY");
        let resp = client
            .get(format!("http://{addr}/api/unlisted"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), S::OK);
    }

    // -------------------------------------------------------------------------------------
    // Review (review/server-cicd). Tests named `bug_*` reproduce a defect and are ignored so
    // the suite stays green.
    // -------------------------------------------------------------------------------------

    async fn dev_server() -> (String, u16, AppState, TempDir) {
        let tmp = TempDir::new().unwrap();
        let state = AppState::init(tmp.path().to_path_buf(), None).unwrap();
        assert_eq!(state.auth_config.mode, AuthMode::DevHeader);
        let app = build_router(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), addr.port(), state, tmp)
    }

    /// DNS rebinding: a page on `http://rebind.attacker.example:<port>` whose name now resolves
    /// to 127.0.0.1 sends `Origin` and `Host` that match each other, so `cross_origin_refusal`
    /// treats it as same-origin and, in `dev_header` mode, the write runs as the local admin.
    /// The loopback-only bind does not help: the browser is on the loopback side.
    #[tokio::test]
    async fn bug_dns_rebinding_passes_cross_origin_check_in_dev_mode() {
        let (base, port, state, _tmp) = dev_server().await;
        let rebound = format!("rebind.attacker.example:{port}");
        let resp = reqwest::Client::new()
            .post(format!("{base}/api/scheduler/pause"))
            .header("host", &rebound)
            .header("origin", format!("http://{rebound}"))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        let paused = state.scheduler.is_paused();
        assert_eq!(
            resp.status(),
            S::FORBIDDEN,
            "foreign Host accepted (scheduler paused: {paused})"
        );
        assert!(!paused);
    }

    #[tokio::test]
    async fn fixes_dev_mode_accepts_loopback_hosts() {
        let (base, port, _state, _tmp) = dev_server().await;
        for host in [
            format!("localhost:{port}"),
            format!("127.0.0.1:{port}"),
            format!("[::1]:{port}"),
        ] {
            let resp = reqwest::Client::new()
                .get(format!("{base}/api/healthz"))
                .header("host", &host)
                .send()
                .await
                .unwrap();
            assert_ne!(resp.status(), S::FORBIDDEN, "loopback host {host} refused");
        }
        let resp = reqwest::Client::new()
            .get(format!("{base}/api/healthz"))
            .header("host", format!("rebind.attacker.example:{port}"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), S::FORBIDDEN, "foreign Host read accepted");
    }

    #[test]
    fn fixes_dev_host_rules() {
        let uri: axum::http::Uri = "/api/x".parse().unwrap();
        let check = |host: Option<&str>, hosts: &[&str]| {
            let mut h = axum::http::HeaderMap::new();
            if let Some(host) = host {
                h.insert("host", host.parse().unwrap());
            }
            let hosts: Vec<String> = hosts.iter().map(|s| s.to_string()).collect();
            dev_host_refusal(&h, &uri, &hosts, &[]).is_none()
        };
        assert!(check(Some("192.168.1.5:18095"), &[]));
        assert!(check(Some("[fe80::1]:18095"), &[]));
        assert!(check(Some("LocalHost.:18095"), &[]));
        assert!(!check(Some("rebind.attacker.example:18095"), &[]));
        assert!(check(Some("iceage.lan:18095"), &["iceage.lan"]));
        assert!(check(
            Some("ICEAGE.lan"),
            &parse_dev_allowed_hosts(Some("Iceage.lan:80, "))
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
        ));
        assert!(!check(None, &[]), "missing Host refused");
        let with_auth: axum::http::Uri = "http://localhost:18095/api/x".parse().unwrap();
        let none = axum::http::HeaderMap::new();
        assert!(dev_host_refusal(&none, &with_auth, &[], &[]).is_none());
    }

    #[tokio::test]
    async fn fixes_exposed_dev_mode_still_checks_host() {
        let tmp = TempDir::new().unwrap();
        let mut state = AppState::init(tmp.path().to_path_buf(), None).unwrap();
        state.auth_config.dev_auth_network_exposed = true;
        let app = build_router(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base = format!("http://127.0.0.1:{port}");
        let c = reqwest::Client::new();
        let evil = format!("rebind.attacker.example:{port}");
        let r = c
            .get(format!("{base}/api/healthz"))
            .header("host", &evil)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), S::FORBIDDEN);
        let r = c
            .post(format!("{base}/api/scheduler/pause"))
            .header("host", &evil)
            .header("origin", format!("http://{evil}"))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), S::FORBIDDEN);
        assert!(!state.scheduler.is_paused());
        let r = c
            .get(format!("{base}/api/healthz"))
            .header("host", "192.168.1.5:18095")
            .send()
            .await
            .unwrap();
        assert_ne!(r.status(), S::FORBIDDEN, "IP literal host refused");
    }

    /// Webhook URLs are returned verbatim by `GET /api/webhooks`, which any token (Viewer) may
    /// call. The DTO masks `secret`, and integrations mask URL credentials, but a webhook URL's
    /// userinfo password is shown in clear.
    #[tokio::test]
    async fn bug_webhook_url_credentials_visible_to_viewer() {
        let srv = enforced_server().await;
        let admin = token_for(&srv.state, "ada", Role::Admin);
        let viewer = token_for(&srv.state, "vera", Role::Viewer);
        let (s, _) = srv
            .send(
                "POST",
                "/api/webhooks",
                &admin,
                serde_json::json!({
                    "name": "ops",
                    "url": "https://svc:hunter2@hooks.example.invalid/notify",
                    "secret": "hmac-secret",
                }),
            )
            .await;
        assert_eq!(s, S::OK);
        let (s, body) = srv
            .send("GET", "/api/webhooks", &viewer, serde_json::Value::Null)
            .await;
        assert_eq!(s, S::OK);
        let text = body.to_string();
        assert!(!text.contains("hmac-secret"), "secret field is masked");
        assert!(
            !text.contains("hunter2"),
            "viewer sees the URL password: {text}"
        );
    }

    /// An admin's `expires_in_days` large enough to overflow `DateTime + Duration` panics the
    /// handler (the connection is dropped) instead of returning 400.
    #[tokio::test]
    async fn bug_token_expiry_overflow_panics() {
        let srv = enforced_server().await;
        let admin = token_for(&srv.state, "ada", Role::Admin);
        let resp = srv
            .client
            .post(format!("{}/api/auth/tokens", srv.base))
            .bearer_auth(&admin)
            .json(&serde_json::json!({"name": "ci", "expires_in_days": 100_000_000_i64}))
            .send()
            .await;
        match resp {
            Ok(r) => assert_eq!(r.status(), S::BAD_REQUEST),
            Err(e) => panic!("handler panicked and dropped the connection: {e}"),
        }
    }

    #[tokio::test]
    async fn fixes_webhook_query_secrets_masked() {
        let srv = enforced_server().await;
        let admin = token_for(&srv.state, "ada", Role::Admin);
        let viewer = token_for(&srv.state, "vera", Role::Viewer);
        let url = "https://hooks.example.invalid/services/T1/B2/path-secret?token=qs-tok&API_KEY=qs-key&x=1";
        let (s, created) = srv
            .send(
                "POST",
                "/api/webhooks",
                &admin,
                serde_json::json!({"name": "ops", "url": url}),
            )
            .await;
        assert_eq!(s, S::OK);
        let (_, list) = srv
            .send("GET", "/api/webhooks", &viewer, serde_json::Value::Null)
            .await;
        for text in [created.to_string(), list.to_string()] {
            for secret in ["qs-tok", "qs-key", "path-secret", "services/T1"] {
                assert!(!text.contains(secret), "{secret} leaked: {text}");
            }
            assert!(
                text.contains("https://hooks.example.invalid/…#fp="),
                "{text}"
            );
        }
        // Delivery still uses the real stored URL.
        let stored = srv.state.db.list_webhooks().unwrap();
        assert_eq!(stored[0].url, url);
    }

    #[tokio::test]
    async fn fixes_webhook_update_keeps_url_when_mask_submitted() {
        let srv = enforced_server().await;
        let admin = token_for(&srv.state, "ada", Role::Admin);
        let url = "https://svc:hunter2@hooks.example.invalid/n?token=abc";
        let (_, created) = srv
            .send(
                "POST",
                "/api/webhooks",
                &admin,
                serde_json::json!({"name": "ops", "url": url, "secret": "hmac-secret"}),
            )
            .await;
        let id = created["id"].as_str().unwrap().to_string();
        let masked = created["url"].as_str().unwrap().to_string();
        assert_ne!(masked, url);
        assert!(masked.contains("/…#fp="), "{masked}");
        let (s, _) = srv
            .send(
                "POST",
                "/api/webhooks",
                &admin,
                serde_json::json!({"id": id, "name": "renamed", "url": masked, "secret": "***"}),
            )
            .await;
        assert_eq!(s, S::OK);
        let stored = &srv.state.db.list_webhooks().unwrap()[0];
        assert_eq!(stored.name, "renamed");
        assert_eq!(stored.url, url, "mask must not overwrite the stored URL");
        assert_eq!(stored.secret.as_deref(), Some("hmac-secret"));
    }

    #[tokio::test]
    async fn fixes_token_expiry_bounds() {
        let srv = enforced_server().await;
        let admin = token_for(&srv.state, "ada", Role::Admin);
        for (days, want) in [
            (0_i64, S::BAD_REQUEST),
            (-1, S::BAD_REQUEST),
            (3651, S::BAD_REQUEST),
            (i64::MAX, S::BAD_REQUEST),
            (1, S::OK),
            (3650, S::OK),
        ] {
            let r = srv
                .client
                .post(format!("{}/api/auth/tokens", srv.base))
                .bearer_auth(&admin)
                .json(&serde_json::json!({"name": "ci", "expires_in_days": days}))
                .send()
                .await
                .unwrap_or_else(|e| panic!("days={days}: {e}"));
            assert_eq!(r.status(), want, "days={days}");
            if want == S::BAD_REQUEST {
                let b: serde_json::Value = r.json().await.unwrap();
                assert_eq!(
                    b["error"]["code"].as_str().or(b["code"].as_str()),
                    Some("INVALID_INPUT")
                );
                assert!(b.to_string().contains("3650"));
            }
        }
    }

    /// Route × role matrix: every role below a policy's floor is refused by the guard (403,
    /// role refusal, before the handler), for every listed route and method.
    #[tokio::test]
    async fn every_role_below_each_policy_floor_is_refused() {
        let srv = enforced_server().await;
        let tokens: Vec<(Role, String)> = [Role::Viewer, Role::Engineer, Role::Approver]
            .into_iter()
            .map(|r| {
                (
                    r,
                    token_for(&srv.state, &format!("matrix-{}", r.as_str()), r),
                )
            })
            .collect();
        let catalogs_before = srv.state.db.list_catalogs().unwrap().len();
        let paused_before = srv.state.scheduler.is_paused();
        let mut checked = 0;
        for p in ROUTE_POLICIES {
            for (role, tok) in &tokens {
                if *role >= p.min_role {
                    continue;
                }
                let (s, body) = srv
                    .send(p.method, &concrete(p.path), tok, serde_json::json!({}))
                    .await;
                assert_eq!(s, S::FORBIDDEN, "{} {} as {role}: {body}", p.method, p.path);
                let reason = body["error"].as_str().unwrap_or_default();
                assert!(
                    reason.contains("requires at least"),
                    "{} {} as {role}: refused for the wrong reason: {body}",
                    p.method,
                    p.path
                );
                checked += 1;
            }
        }
        assert!(checked > 60, "only {checked} combinations checked");
        assert_eq!(srv.state.db.list_catalogs().unwrap().len(), catalogs_before);
        assert_eq!(srv.state.scheduler.is_paused(), paused_before);
    }

    /// Path spellings that are not the registered route (trailing slash, double slash, case,
    /// percent-encoded letters) and unregistered methods on a listed route never reach a
    /// state-changing handler.
    #[tokio::test]
    async fn path_and_method_variants_do_not_reach_state_changing_handlers() {
        let srv = enforced_server().await;
        let admin = token_for(&srv.state, "ada", Role::Admin);
        for path in [
            "/api/scheduler/pause/",
            "//api/scheduler/pause",
            "/api//scheduler/pause",
            "/API/scheduler/pause",
            "/api/Scheduler/pause",
            "/api/scheduler/%70ause",
        ] {
            // Non-`/api/` spellings (such as `/API/..`) get the SPA fallback; what matters is
            // that the pause handler never ran.
            let (s, body) = srv.send("POST", path, &admin, serde_json::json!({})).await;
            assert!(body.get("paused").is_none(), "POST {path} -> {s} {body}");
            assert!(
                !srv.state.scheduler.is_paused(),
                "POST {path} paused the scheduler"
            );
        }
        for method in ["PUT", "PATCH", "DELETE", "GET"] {
            let (s, _) = srv
                .send(
                    method,
                    "/api/scheduler/pause",
                    &admin,
                    serde_json::json!({}),
                )
                .await;
            assert!(!s.is_success(), "{method} /api/scheduler/pause -> {s}");
            assert!(!srv.state.scheduler.is_paused());
        }
        // Every listed path refuses state-changing methods it does not register.
        let listed: std::collections::BTreeSet<(&str, &str)> =
            ROUTE_POLICIES.iter().map(|p| (p.method, p.path)).collect();
        for p in ROUTE_POLICIES {
            for m in ["POST", "PUT", "PATCH", "DELETE"] {
                if listed.contains(&(m, p.path)) {
                    continue;
                }
                let (s, _) = srv
                    .send(m, &concrete(p.path), &admin, serde_json::json!({}))
                    .await;
                assert!(
                    s == S::FORBIDDEN || s == S::METHOD_NOT_ALLOWED,
                    "{m} {} -> {s}",
                    p.path
                );
            }
        }
    }

    fn open_pr_record(state: &AppState, id: &str, author: &str) {
        let now = chrono::Utc::now().to_rfc3339();
        state
            .db
            .upsert_pull_request(&iceage_storage::db::PullRequestRecord {
                id: id.into(),
                number: 1,
                title: "t".into(),
                description: "".into(),
                catalog_id: "site-a".into(),
                author: author.into(),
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
    }

    /// An agent can fix its own PR's description without closing and reopening the PR; it
    /// cannot edit another author's PR, and a viewer cannot edit at all.
    #[tokio::test]
    async fn authors_edit_their_own_open_pr_text_and_no_one_elses() {
        let srv = enforced_server().await;
        // An agent token's PRs are recorded as `agent:<name>`, so a person also called alice
        // and the agent never share authorship.
        open_pr_record(&srv.state, "pr-e", "agent:alice");
        let alice = token_with(&srv.state, "alice", Role::Engineer, true, None);
        let bob = token_for(&srv.state, "bob", Role::Engineer);
        let viewer = token_for(&srv.state, "vera", Role::Viewer);
        let body = serde_json::json!({"description": "Rebuilt on main; numbers updated."});
        let (s, _) = srv
            .send("PATCH", "/api/prs/pr-e", &viewer, body.clone())
            .await;
        assert_eq!(s, S::FORBIDDEN);
        let (s, b) = srv.send("PATCH", "/api/prs/pr-e", &bob, body.clone()).await;
        assert_eq!(s, S::FORBIDDEN, "{b}");
        let (s, b) = srv.send("PATCH", "/api/prs/pr-e", &alice, body).await;
        assert_eq!(s, S::OK, "{b}");
        assert_eq!(b["description"], "Rebuilt on main; numbers updated.");
        assert_eq!(b["title"], "t");
        let (s, _) = srv
            .send(
                "PATCH",
                "/api/prs/pr-e",
                &alice,
                serde_json::json!({"title": "  "}),
            )
            .await;
        assert_eq!(s, S::BAD_REQUEST);
        let edits = srv
            .events("alice")
            .into_iter()
            .filter(|e| e.action == "pr.edit" && e.outcome == "SUCCESS")
            .count();
        assert_eq!(edits, 1);
    }

    fn assessment() -> serde_json::Value {
        serde_json::json!({"assessment": {
            "risk": "medium",
            "summary": "adds a nullable column; two readers unaffected",
            "factors": [{"name": "downstream", "finding": "no reader selects *", "evidence": "lineage graph"}],
            "relied_on": ["blast radius", "schema diff"]
        }})
    }

    #[tokio::test]
    async fn agent_tokens_are_refused_on_every_write_not_allowed_even_as_admin() {
        let srv = enforced_server().await;
        let bot = token_with(&srv.state, "bot", Role::Admin, true, None);
        let mut checked = 0;
        let refused: Vec<&RoutePolicy> = ROUTE_POLICIES
            .iter()
            .filter(|p| p.method != "GET" && p.audit != AuditMode::ReadOnly)
            .filter(|p| !AGENT_ALLOWED_WRITES.contains(&p.action))
            .collect();
        // Deny by default covers the actions that publish, release or reconfigure.
        for a in [
            "pr.merge",
            "table.revert",
            "watch.accept",
            "watch.delete",
            "alert.resolve",
            "gitops.import",
            "guardrail.update",
            "agents.configure",
            "token.create",
            "integration.run",
            "branch.fast_forward",
            "workflow.upsert",
            "pr.close",
        ] {
            assert!(
                refused.iter().any(|p| p.action == a),
                "{a} is not refused to agents"
            );
        }
        for p in refused {
            let (status, body) = srv
                .send(p.method, &concrete(p.path), &bot, serde_json::json!({}))
                .await;
            assert_eq!(status, S::FORBIDDEN, "{} {}: {body}", p.method, p.path);
            assert_eq!(body["code"], "TOKEN_LIMITED");
            let msg = body["error"].as_str().unwrap_or_default();
            assert!(
                msg.contains(p.action) && msg.contains("agent tokens cannot"),
                "{msg}"
            );
            checked += 1;
        }
        assert!(checked > 40, "only {checked} routes checked");
        let denied = srv
            .events("bot")
            .into_iter()
            .filter(|e| e.outcome == "DENIED" && e.status_code == 403)
            .count();
        assert_eq!(denied, checked);
        // The same admin without the agent flag gets past the guard.
        let human = token_for(&srv.state, "hannah", Role::Admin);
        let (status, _) = srv
            .send("POST", "/api/prs/nope/merge", &human, serde_json::json!({}))
            .await;
        assert_ne!(status, S::FORBIDDEN);
    }

    #[tokio::test]
    async fn scopes_limit_writes_but_not_reads() {
        let srv = enforced_server().await;
        let tok = token_with(
            &srv.state,
            "scoped",
            Role::Admin,
            false,
            Some(vec!["pr.close".into()]),
        );
        let (s, body) = srv
            .send("POST", "/api/prs/nope/approve", &tok, serde_json::json!({}))
            .await;
        assert_eq!(s, S::FORBIDDEN, "{body}");
        assert!(body["error"].as_str().unwrap().contains("pr.approve"));
        // In scope: passes the guard and reaches the handler (404 for a missing PR).
        let (s, _) = srv
            .send("POST", "/api/prs/nope/close", &tok, serde_json::json!({}))
            .await;
        assert_eq!(s, S::NOT_FOUND);
        // Reads follow the role, including POST routes that only carry a query.
        let (s, me) = srv
            .send("GET", "/api/auth/me", &tok, serde_json::json!({}))
            .await;
        assert_eq!(s, S::OK);
        assert_eq!(me["agent"], false);
        assert_eq!(me["scopes"], serde_json::json!(["pr.close"]));
        let (s, _) = srv
            .send("POST", "/api/gitops/plan", &tok, serde_json::json!({}))
            .await;
        assert_ne!(s, S::FORBIDDEN);
        assert!(srv
            .events("scoped")
            .iter()
            .any(|e| e.outcome == "DENIED" && e.action == "pr.approve"));
        // An empty list means no writes at all.
        let none = token_with(&srv.state, "none", Role::Admin, false, Some(vec![]));
        let (s, _) = srv
            .send("POST", "/api/prs/nope/close", &none, serde_json::json!({}))
            .await;
        assert_eq!(s, S::FORBIDDEN);
    }

    #[tokio::test]
    async fn agent_approval_needs_an_assessment_and_shows_it_on_the_pr() {
        let srv = enforced_server().await;
        open_pr_record(&srv.state, "pr-bot-1", "alice");
        let bot = token_with(&srv.state, "bot", Role::Approver, true, None);
        let path = "/api/prs/pr-bot-1/approve";

        let (s, body) = srv.send("POST", path, &bot, serde_json::json!({})).await;
        assert_eq!(s, S::BAD_REQUEST, "{body}");
        assert!(body["error"].as_str().unwrap().contains("\"factors\""));
        for bad in [
            serde_json::json!({"assessment": {"risk": "low", "summary": "s", "factors": []}}),
            serde_json::json!({"assessment": {"risk": "huge", "summary": "s",
                "factors": [{"name": "n", "finding": "f", "evidence": "e"}]}}),
            serde_json::json!({"assessment": "looks fine"}),
        ] {
            let (s, body) = srv.send("POST", path, &bot, bad).await;
            assert_eq!(s, S::BAD_REQUEST, "{body}");
        }
        let still_open = srv.state.db.get_pull_request("pr-bot-1").unwrap().unwrap();
        assert_eq!(still_open.approvals_json, serde_json::json!([]));

        let (s, body) = srv.send("POST", path, &bot, assessment()).await;
        assert_eq!(s, S::OK, "{body}");
        let (s, pr) = srv
            .send("GET", "/api/prs/pr-bot-1", &bot, serde_json::json!({}))
            .await;
        assert_eq!(s, S::OK);
        assert_eq!(pr["approvals"], serde_json::json!(["agent:bot"]));
        let detail = &pr["approvals_detail"][0];
        assert_eq!(detail["approver"], "agent:bot");
        assert_eq!(detail["agent"], true);
        assert_eq!(detail["assessment"]["risk"], "medium");
        assert_eq!(detail["assessment"]["factors"][0]["name"], "downstream");

        // A human approves without one; the assessment stays optional and absent.
        let human = token_for(&srv.state, "hannah", Role::Approver);
        let (s, _) = srv.send("POST", path, &human, serde_json::json!({})).await;
        assert_eq!(s, S::OK);
        let (_, pr) = srv
            .send("GET", "/api/prs/pr-bot-1", &human, serde_json::json!({}))
            .await;
        assert_eq!(pr["approvals_detail"][1]["agent"], false);
        assert!(pr["approvals_detail"][1].get("assessment").is_none());
    }

    /// A check-in that opens no PR goes unreviewed, so an agent token may not make one; and
    /// nobody may name main or a branch shape IceAge itself uses.
    #[tokio::test]
    async fn checkin_refuses_unreviewed_agent_builds_and_reserved_branches() {
        let srv = enforced_server().await;
        let agent = token_with(&srv.state, "fixer", Role::Engineer, true, None);
        let person = token_for(&srv.state, "erin", Role::Engineer);
        let path = "/api/catalogs/c1/tables/mart.daily/checkin";
        let base = serde_json::json!({"version": "1", "kind": "sql", "entrypoint": "q.sql"});
        let with = |extra: serde_json::Value| {
            let mut b = base.clone();
            b.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            b
        };
        let (s, b) = srv
            .send(
                "POST",
                path,
                &agent,
                with(serde_json::json!({"open_pr": false})),
            )
            .await;
        assert_eq!(s, S::FORBIDDEN, "{b}");
        for name in [
            "main", "MAIN", "pr_7", "PR_7", "sched_x", "integ_x", "try_x", "canary_x",
        ] {
            let (s, b) = srv
                .send(
                    "POST",
                    path,
                    &person,
                    with(serde_json::json!({"branch_name": name})),
                )
                .await;
            assert_eq!(s, S::BAD_REQUEST, "{name}: {b}");
            assert!(
                b["error"].as_str().unwrap().contains("reserved"),
                "{name}: {b}"
            );
        }
        // Past the refusals the request reaches the catalog lookup, which this server lacks.
        let (s, b) = srv
            .send(
                "POST",
                path,
                &person,
                with(serde_json::json!({"branch_name": "fix_cents"})),
            )
            .await;
        assert_eq!(s, S::NOT_FOUND, "{b}");
    }

    #[tokio::test]
    async fn token_create_accepts_agent_and_scopes_and_lists_them() {
        let srv = enforced_server().await;
        let admin = token_for(&srv.state, "ada", Role::Admin);
        let (s, created) = srv
            .send(
                "POST",
                "/api/auth/tokens",
                &admin,
                serde_json::json!({"name": "fde", "role": "approver", "agent": true,
                    "scopes": [" pr.approve ", "pr.approve", "table.canary"]}),
            )
            .await;
        assert_eq!(s, S::OK, "{created}");
        assert_eq!(created["agent"], true);
        assert_eq!(
            created["scopes"],
            serde_json::json!(["pr.approve", "table.canary"])
        );
        let raw = created["token"].as_str().unwrap().to_string();
        let (_, me) = srv
            .send("GET", "/api/auth/me", &raw, serde_json::json!({}))
            .await;
        assert_eq!(me["agent"], true);
        assert_eq!(
            me["scopes"],
            serde_json::json!(["pr.approve", "table.canary"])
        );
        let (_, list) = srv
            .send("GET", "/api/auth/tokens", &admin, serde_json::json!({}))
            .await;
        let row = list
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "fde")
            .unwrap();
        assert_eq!(row["agent"], true);
        assert_eq!(
            row["scopes"],
            serde_json::json!(["pr.approve", "table.canary"])
        );
        // An agent token cannot mint another token, even a human one.
        let (s, _) = srv
            .send(
                "POST",
                "/api/auth/tokens",
                &raw,
                serde_json::json!({"name": "x"}),
            )
            .await;
        assert_eq!(s, S::FORBIDDEN);
        let (s, _) = srv
            .send(
                "POST",
                "/api/auth/tokens",
                &admin,
                serde_json::json!({"name": "bad", "scopes": [""]}),
            )
            .await;
        assert_eq!(s, S::BAD_REQUEST);
    }

    #[test]
    fn token_limit_refusal_rules() {
        let pol = |m: &str, a: &str| policy_for(&m.parse().unwrap(), a).unwrap();
        let merge = pol("POST", "/api/prs/{id}/merge");
        let approve = pol("POST", "/api/prs/{id}/approve");
        assert!(token_limit_refusal(true, None, merge).is_some());
        assert!(token_limit_refusal(false, None, merge).is_none());
        assert!(token_limit_refusal(true, None, approve).is_none());
        let import = pol("POST", "/api/gitops/import");
        assert!(token_limit_refusal(true, None, import).is_some());
        let plan = pol("POST", "/api/gitops/plan");
        assert!(token_limit_refusal(true, None, plan).is_none());
        let scopes = vec!["pr.approve".to_string()];
        assert!(token_limit_refusal(false, Some(&scopes), approve).is_none());
        assert!(token_limit_refusal(false, Some(&scopes), merge).is_some());
    }

    /// A stand-in for an OpenAI-compatible provider: answers every chat request with `answer`,
    /// counts calls and keeps the last request body.
    async fn fake_provider(
        answer: serde_json::Value,
    ) -> (
        String,
        std::sync::Arc<std::sync::Mutex<(usize, serde_json::Value)>>,
    ) {
        use axum::routing::post;
        let seen = std::sync::Arc::new(std::sync::Mutex::new((0usize, serde_json::Value::Null)));
        let seen2 = seen.clone();
        let app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let seen = seen2.clone();
                let answer = answer.clone();
                async move {
                    let mut g = seen.lock().unwrap();
                    g.0 += 1;
                    g.1 = body;
                    axum::Json(serde_json::json!({
                        "choices": [{"message": {"role": "assistant",
                            "content": format!("<think>checking</think>{answer}")}}],
                        "usage": {"prompt_tokens": 100, "completion_tokens": 50}
                    }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}/v1"), seen)
    }

    #[tokio::test]
    async fn agents_stay_locked_until_an_admin_sets_a_provider_and_explain_keeps_the_verdict() {
        use iceage_storage::watch_store::{WatchVerdictRecord, WatchedTableRecord};
        let srv = enforced_server().await;
        let now = chrono::Utc::now().to_rfc3339();
        srv.state
            .db
            .upsert_watched_table(&WatchedTableRecord {
                id: "w1".into(),
                catalog_id: "site-a".into(),
                table_fqn: "partner.payments".into(),
                contract_json: serde_json::json!({}),
                status: "held".into(),
                pinned_snapshot_id: Some(11),
                last_seen_snapshot_id: Some(12),
                table_uuid: None,
                state_json: serde_json::json!({}),
                created_by: "eve".into(),
                created_at: now.clone(),
                updated_at: now.clone(),
                last_checked_at: None,
                last_error: None,
            })
            .unwrap();
        srv.state
            .db
            .insert_watch_verdict(&WatchVerdictRecord {
                id: "v1".into(),
                watch_id: "w1".into(),
                snapshot_id: 12,
                parent_snapshot_id: Some(11),
                operation: Some("append".into()),
                committed_at_ms: 1,
                decision: "HOLD".into(),
                findings_json: serde_json::json!({"facts": ["amount max 65820 vs learned 1360.72"]}),
                profile_json: serde_json::json!({}),
                manifest_bytes: 0,
                judge_ms: 3,
                created_at: now.clone(),
                accepted_by: None,
                accepted_at: None,
            })
            .unwrap();
        let admin = token_for(&srv.state, "ada", Role::Admin);
        let bot_admin = token_with(&srv.state, "bot", Role::Admin, true, None);
        let eng = token_for(&srv.state, "eve", Role::Engineer);
        let viewer = token_for(&srv.state, "vera", Role::Viewer);

        let (s, b) = srv
            .send("GET", "/api/agents", &viewer, serde_json::Value::Null)
            .await;
        assert_eq!(s, S::OK);
        assert_eq!(b["unlocked"], false);
        assert_eq!(b["skills"].as_array().unwrap().len(), 2);
        let (s, b) = srv
            .send(
                "POST",
                "/api/watched-tables/w1/explain",
                &eng,
                serde_json::json!({}),
            )
            .await;
        assert_eq!(s, S::CONFLICT, "{b}");
        assert!(b.to_string().contains("locked"), "{b}");

        let explanation = serde_json::json!({
            "headline": "Amounts jumped from 1360.72 to 65820; readers stay on snapshot 11.",
            "what_changed": ["amount max 65820 vs learned 1360.72"],
            "why_it_matters": "Totals would be about 100 times too high.",
            "blind_spots": [], "ask_the_producer": ["Are amounts now in cents?"],
            "next_steps": ["Ask the producer before accepting."]
        });
        let (base_url, seen) = fake_provider(explanation).await;
        let cfg = serde_json::json!({
            "enabled": true, "provider": "openai_compatible", "base_url": base_url,
            "model": "local-model", "api_key": "sk-local-test"
        });
        // An agent token can never choose the provider or key, whatever its role.
        let (s, _) = srv
            .send("PUT", "/api/agents/config", &bot_admin, cfg.clone())
            .await;
        assert_eq!(s, S::FORBIDDEN);
        let (s, _) = srv
            .send("PUT", "/api/agents/config", &eng, cfg.clone())
            .await;
        assert_eq!(s, S::FORBIDDEN);
        let (s, b) = srv.send("PUT", "/api/agents/config", &admin, cfg).await;
        assert_eq!(s, S::OK, "{b}");
        assert!(
            !b.to_string().contains("sk-local-test"),
            "the key is never returned"
        );
        assert_eq!(b["config"]["key_source"], "stored");

        let (s, b) = srv
            .send(
                "POST",
                "/api/watched-tables/w1/explain",
                &eng,
                serde_json::json!({}),
            )
            .await;
        assert_eq!(s, S::OK, "{b}");
        assert_eq!(b["cached"], false);
        assert_eq!(b["verdict"]["decision"], "HOLD");
        assert_eq!(b["verdict"]["decided_by"], "IceAge metadata rules");
        assert!(b["explanation"]["headline"]
            .as_str()
            .unwrap()
            .contains("65820"));
        assert_eq!(b["run"]["input_tokens"], 100);
        {
            let g = seen.lock().unwrap();
            let sys = g.1["messages"][0]["content"].as_str().unwrap();
            assert!(
                sys.contains("The verdict is final"),
                "the skill is the system prompt"
            );
            let user = g.1["messages"][1]["content"].as_str().unwrap();
            assert!(
                user.contains("amount max 65820"),
                "the rules' findings are sent"
            );
            assert_eq!(g.1["model"], "local-model");
        }
        // The same question is not paid for twice.
        let (s, b) = srv
            .send(
                "POST",
                "/api/watched-tables/w1/explain",
                &eng,
                serde_json::json!({}),
            )
            .await;
        assert_eq!(s, S::OK);
        assert_eq!(b["cached"], true);
        assert_eq!(seen.lock().unwrap().0, 1);
        // The watch is still held: explaining never moves the pin.
        let w = srv.state.db.get_watched_table("w1").unwrap().unwrap();
        assert_eq!(
            (w.status.as_str(), w.pinned_snapshot_id),
            ("held", Some(11))
        );

        let (s, b) = srv
            .send("GET", "/api/agents/runs", &viewer, serde_json::Value::Null)
            .await;
        assert_eq!(s, S::OK);
        assert_eq!(b["tokens_today"], 150);
        assert_eq!(b["runs"][0]["skill"], "explain-hold@1.0.0");

        // A daily limit that is used up refuses further runs.
        let capped = serde_json::json!({
            "enabled": true, "provider": "openai_compatible",
            "base_url": srv.state.db.get_kv(iceage_ops::agents::CONFIG_KEY).unwrap().unwrap()["base_url"],
            "model": "local-model", "daily_token_limit": 100
        });
        let (s, _) = srv.send("PUT", "/api/agents/config", &admin, capped).await;
        assert_eq!(s, S::OK);
        let stored = srv
            .state
            .db
            .get_kv(iceage_ops::agents::CONFIG_KEY)
            .unwrap()
            .unwrap();
        assert_eq!(
            stored["api_key"], "sk-local-test",
            "an absent key keeps the stored one"
        );
        let (s, b) = srv
            .send(
                "POST",
                "/api/watched-tables/w1/explain",
                &eng,
                serde_json::json!({"refresh": true}),
            )
            .await;
        assert_eq!(s, S::CONFLICT, "{b}");
        assert!(b.to_string().contains("daily token limit"), "{b}");
        let configured = srv
            .events("ada")
            .into_iter()
            .filter(|e| e.action == "agents.configure" && e.outcome == "SUCCESS")
            .count();
        assert_eq!(configured, 2);
    }
}
