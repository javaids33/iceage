use std::ops::Deref;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use rand::RngCore;
use sha2::{Digest, Sha256};

use iceage_core::rbac::{ActorContext, AuthMode, Role};
use iceage_core::security::redact_secrets;
use iceage_storage::db::NewAuditEvent;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Axum extractor wrapper around `iceage_core::rbac::ActorContext`.
#[derive(Debug, Clone)]
pub struct AuthenticatedUser(pub ActorContext);

impl AuthenticatedUser {
    pub fn subject(&self) -> &str {
        &self.0.subject
    }

    /// The name recorded as a PR's author or approver. An agent token's is prefixed `agent:`,
    /// so the rules for agent-written PRs and for independent approval see it as an agent
    /// whatever the token is called.
    pub fn actor_name(&self) -> String {
        if self.0.agent && !iceage_core::guardrails::is_agent_author(&self.0.subject) {
            format!("agent:{}", self.0.subject)
        } else {
            self.0.subject.clone()
        }
    }

    pub fn role(&self) -> Role {
        self.0.role
    }

    pub fn require(&self, min: Role, action: &str) -> ApiResult<()> {
        self.0.require(min, action).map_err(ApiError::from)
    }
}

impl Deref for AuthenticatedUser {
    type Target = ActorContext;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl FromRequestParts<AppState> for AuthenticatedUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> std::result::Result<Self, Self::Rejection> {
        if let Some(auth_val) = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
        {
            let trimmed = auth_val.trim();
            if let Some(token) = trimmed
                .strip_prefix("Bearer ")
                .or_else(|| trimmed.strip_prefix("bearer "))
            {
                let raw_tok = token.trim();

                if let Ok(bootstrap) = std::env::var("ICEAGE_BOOTSTRAP_ADMIN_TOKEN") {
                    if !bootstrap.trim().is_empty() && raw_tok == bootstrap.trim() {
                        return Ok(AuthenticatedUser(ActorContext {
                            subject: "bootstrap-admin".to_string(),
                            role: Role::Admin,
                            auth_method: "bootstrap_token".to_string(),
                            token_id: None,
                            agent: false,
                            scopes: None,
                        }));
                    }
                }

                if !raw_tok.starts_with("iceage_pat_") {
                    return Err(ApiError::unauthorized(
                        "Unsupported Bearer token format (expected iceage_pat_<id>.<secret>)",
                    ));
                }
                let hash = hash_pat(raw_tok);
                let rec = state
                    .db
                    .find_active_token_by_hash(&hash)
                    .map_err(ApiError::from)?
                    .ok_or_else(|| {
                        ApiError::unauthorized("Invalid, expired, or revoked IceAge API token")
                    })?;
                let role = Role::parse(&rec.role).map_err(ApiError::from)?;
                return Ok(AuthenticatedUser(ActorContext {
                    subject: rec.subject,
                    role,
                    auth_method: "pat".to_string(),
                    token_id: Some(rec.id),
                    agent: rec.agent,
                    scopes: rec.scopes,
                }));
            }
        }

        if state.auth_config.mode == AuthMode::Enforced {
            return Err(ApiError::unauthorized(
                "Authentication required: provide Authorization: Bearer iceage_pat_... (ICEAGE_AUTH_MODE=enforced)",
            ));
        }

        let actor_hdr = parts
            .headers
            .get("x-iceage-actor")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let role_hdr = parts
            .headers
            .get("x-iceage-role")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        if actor_hdr.is_some() || role_hdr.is_some() {
            let subject = actor_hdr.unwrap_or_else(|| "dev-user".to_string());
            let role = if let Some(ref rs) = role_hdr {
                Role::parse(rs).map_err(ApiError::from)?
            } else if let Ok(Some(bound_role)) = state.db.find_role_for_subject(&subject) {
                Role::parse(&bound_role).unwrap_or(Role::Admin)
            } else {
                Role::Admin
            };
            return Ok(AuthenticatedUser(ActorContext {
                subject,
                role,
                auth_method: "dev_header".to_string(),
                token_id: None,
                agent: false,
                scopes: None,
            }));
        }

        Ok(AuthenticatedUser(ActorContext::local_dev()))
    }
}

/// Who an approval is recorded under. With a real credential (API token or bootstrap token)
/// it is always the authenticated subject, so nobody can approve under another name or get
/// round `require_independent_approver` by naming someone else. Only the local dev modes
/// (no auth, or `x-iceage-actor` headers) accept a named approver, for single-user demos.
pub fn resolve_approver(
    user: &AuthenticatedUser,
    requested: Option<String>,
) -> std::result::Result<String, ApiError> {
    let requested = requested
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let credentialed = matches!(user.auth_method.as_str(), "pat" | "bootstrap_token");
    match requested {
        Some(name) if credentialed && name != user.subject && name != user.actor_name() => Err(ApiError::forbidden(format!(
            "approver {name:?} does not match the authenticated identity {:?}; approvals are recorded under the caller",
            user.subject
        ))),
        Some(name) if !credentialed => Ok(name),
        _ => Ok(user.actor_name()),
    }
}

/// Appends a `DENIED` audit event when a request is refused for authorization or policy reasons
/// (401, 403, 409 or a guardrail block), so refused attempts are as visible as successful ones.
/// Other errors (bad input, not found, upstream failures) are not audited here.
pub fn audit_refusal(
    state: &AppState,
    actor: &ActorContext,
    action: &str,
    resource_type: &str,
    resource_id: Option<String>,
    err: &ApiError,
) {
    let refused = matches!(err.status.as_u16(), 401 | 403 | 409) || err.code == "GUARDRAIL_BLOCKED";
    if !refused {
        return;
    }
    record_audit(
        state,
        actor,
        action,
        resource_type,
        resource_id,
        None,
        "DENIED",
        err.status.as_u16() as i64,
        serde_json::json!({ "code": err.code, "reason": err.message }),
    );
}

/// With `ICEAGE_AUTH_MODE=enforced`, every `/api/*` request must carry a valid token, reads
/// included (table data, audit log, channels, consumer heartbeats). Handlers that take
/// `AuthenticatedUser` already enforce this for writes; this closes the read endpoints.
/// Health and the auth config stay open for load balancers and the login screen; the static UI is
/// served without a token and itself calls the API with one.
pub async fn require_auth_when_enforced(
    axum::extract::State(state): axum::extract::State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let path = req.uri().path();
    let open = !path.starts_with("/api/")
        || path == "/api/healthz"
        || path == "/api/auth/config"
        || req.method() == axum::http::Method::OPTIONS;
    if open || state.auth_config.mode != AuthMode::Enforced {
        return next.run(req).await;
    }
    let (mut parts, body) = req.into_parts();
    match AuthenticatedUser::from_request_parts(&mut parts, &state).await {
        Ok(_) => {
            next.run(axum::extract::Request::from_parts(parts, body))
                .await
        }
        Err(e) => e.into_response(),
    }
}

pub fn hash_pat(raw_token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw_token.trim().as_bytes());
    hex::encode(hasher.finalize())
}

/// Generate a new Personal Access Token (`iceage_pat_<id>.<secret>`) and return
/// `(raw_token, sha256_hex_hash)`.
pub fn generate_pat() -> (String, String) {
    let mut id_bytes = [0u8; 6];
    let mut secret_bytes = [0u8; 24];
    rand::rngs::OsRng.fill_bytes(&mut id_bytes);
    rand::rngs::OsRng.fill_bytes(&mut secret_bytes);
    let raw_token = format!(
        "iceage_pat_{}.{}",
        hex::encode(id_bytes),
        hex::encode(secret_bytes)
    );
    let hash = hash_pat(&raw_token);
    (raw_token, hash)
}

#[allow(clippy::too_many_arguments)]
pub fn record_audit(
    state: &AppState,
    actor: &ActorContext,
    action: &str,
    resource_type: &str,
    resource_id: Option<String>,
    catalog_id: Option<String>,
    outcome: &str,
    status_code: i64,
    details: serde_json::Value,
) {
    let scrubbed_details = match serde_json::to_string(&details) {
        Ok(s) => {
            serde_json::from_str(&redact_secrets(&s)).unwrap_or_else(|_| serde_json::json!({}))
        }
        Err(_) => serde_json::json!({}),
    };
    if let Err(e) = state.db.append_audit_event(NewAuditEvent {
        actor: actor.subject.clone(),
        actor_role: actor.role.as_str().to_string(),
        auth_method: actor.auth_method.clone(),
        action: action.to_string(),
        resource_type: resource_type.to_string(),
        resource_id,
        catalog_id,
        outcome: outcome.to_string(),
        status_code,
        details_json: scrubbed_details,
    }) {
        tracing::warn!(action, "failed appending audit event: {e}");
    }
}

#[cfg(test)]
mod approver_tests {
    use super::*;

    fn user(method: &str) -> AuthenticatedUser {
        AuthenticatedUser(ActorContext {
            subject: "alice".into(),
            role: Role::Approver,
            auth_method: method.into(),
            token_id: None,
            agent: false,
            scopes: None,
        })
    }

    #[test]
    fn token_callers_cannot_approve_as_someone_else() {
        assert!(resolve_approver(&user("pat"), Some("bob".into())).is_err());
        assert_eq!(
            resolve_approver(&user("pat"), Some("alice".into())).unwrap(),
            "alice"
        );
        assert_eq!(resolve_approver(&user("pat"), None).unwrap(), "alice");
        assert!(resolve_approver(&user("bootstrap_token"), Some("bob".into())).is_err());
    }

    #[test]
    fn dev_modes_may_name_an_approver() {
        assert_eq!(
            resolve_approver(&user("dev_default"), Some("bob".into())).unwrap(),
            "bob"
        );
        assert_eq!(
            resolve_approver(&user("dev_header"), Some(" ".into())).unwrap(),
            "alice"
        );
    }
}
