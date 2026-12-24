use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{IceAgeError, Result};

/// Hierarchical RBAC role: `Viewer < Engineer < Approver < Admin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer = 0,
    Engineer = 1,
    Approver = 2,
    Admin = 3,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Engineer => "engineer",
            Self::Approver => "approver",
            Self::Admin => "admin",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "viewer" | "read" | "readonly" => Ok(Self::Viewer),
            "engineer" | "developer" | "dev" | "writer" => Ok(Self::Engineer),
            "approver" | "reviewer" | "maintainer" => Ok(Self::Approver),
            "admin" | "owner" | "platform_admin" => Ok(Self::Admin),
            other => Err(IceAgeError::InvalidInput(format!(
                "unknown RBAC role {other:?} (expected viewer|engineer|approver|admin)"
            ))),
        }
    }

    pub fn rank(&self) -> u8 {
        *self as u8
    }

    /// Viewer+: read catalogs, DAGs, PRs, health, lineage, channels, audit logs.
    pub fn can_read(&self) -> bool {
        *self >= Self::Viewer
    }

    /// Engineer+: open PRs, check-in bundles, run workflows/integrations, record heartbeats, backport.
    pub fn can_write_data(&self) -> bool {
        *self >= Self::Engineer
    }

    /// Approver+: approve/merge/close PRs, revert, hold, promote/retire channels, branch fast-forward/drop.
    pub fn can_approve_or_merge(&self) -> bool {
        *self >= Self::Approver
    }

    /// Admin: manage signing keys, guardrails, hooks, tokens, role bindings, scheduler pause/resume, GitOps import.
    pub fn can_admin(&self) -> bool {
        *self >= Self::Admin
    }

    /// Enforce minimum required role for an action, returning `IceAgeError::Forbidden` (HTTP 403).
    pub fn require_at_least(&self, min: Role, action: &str) -> Result<()> {
        if *self >= min {
            Ok(())
        } else {
            Err(IceAgeError::Forbidden(format!(
                "role '{}' is not permitted to perform '{}' (requires at least '{}')",
                self.as_str(),
                action,
                min.as_str()
            )))
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Server authentication mode controlled by `ICEAGE_AUTH_MODE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    /// Default local-dev mode: accepts Bearer PATs, `X-IceAge-Actor`/`X-IceAge-Role` headers,
    /// or falls back to local-dev admin when no auth headers are sent.
    DevHeader,
    /// Production enforced mode: requires valid `Authorization: Bearer iceage_pat_...` token.
    Enforced,
}

impl AuthMode {
    pub fn from_env() -> Self {
        match std::env::var("ICEAGE_AUTH_MODE")
            .unwrap_or_else(|_| "dev_header".to_string())
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "enforced" | "strict" | "prod" | "production" => Self::Enforced,
            _ => Self::DevHeader,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::DevHeader => "dev_header",
            Self::Enforced => "enforced",
        }
    }
}

/// Opt-in that lets `dev_header` auth run on a non-loopback bind address. Without it,
/// `iceage serve` refuses to start in that configuration.
pub const ALLOW_INSECURE_DEV_AUTH_ENV: &str = "ICEAGE_ALLOW_INSECURE_DEV_AUTH";

/// Reads [`ALLOW_INSECURE_DEV_AUTH_ENV`]; `1`, `true`, `yes` and `on` (any case) opt in.
pub fn insecure_dev_auth_allowed_from_env() -> bool {
    std::env::var(ALLOW_INSECURE_DEV_AUTH_ENV)
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

/// Whether the server may start with this auth mode on this address.
///
/// `dev_header` trusts whatever identity the caller claims (no headers means local-dev Admin,
/// and `X-IceAge-Actor`/`X-IceAge-Role` name anyone), so it is only safe when nothing but this
/// machine can connect. On a non-loopback address (including `0.0.0.0` and `::`) it is refused
/// unless `allow_insecure` is set.
///
/// Returns `Ok(true)` when dev auth is reachable from the network with the opt-in set (the
/// caller should warn loudly), `Ok(false)` when there is nothing to warn about, and
/// `Err(IceAgeError::Security)` when the server must not start.
pub fn check_dev_auth_bind(
    mode: AuthMode,
    addr: &std::net::SocketAddr,
    allow_insecure: bool,
) -> Result<bool> {
    if mode != AuthMode::DevHeader || addr.ip().is_loopback() {
        return Ok(false);
    }
    if allow_insecure {
        return Ok(true);
    }
    Err(IceAgeError::Security(format!(
        "refusing to start: ICEAGE_AUTH_MODE=dev_header (the default) on non-loopback address {addr}. \
         In dev_header mode anyone who can reach the port can act as any user, including an admin, \
         and can bypass the independent-approver rule. Either bind to loopback \
         (--bind 127.0.0.1:18095), set ICEAGE_AUTH_MODE=enforced and use API tokens, or, for local \
         evaluation only, set {ALLOW_INSECURE_DEV_AUTH_ENV}=1"
    )))
}

/// Authenticated caller identity extracted by `iceage-server::auth`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorContext {
    pub subject: String,
    pub role: Role,
    pub auth_method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_id: Option<String>,
    /// The credential belongs to an AI agent: it may not take the actions listed in
    /// `iceage-server::guard`, whatever its role.
    #[serde(default)]
    pub agent: bool,
    /// When set, the credential may only call write routes whose action name is listed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<Vec<String>>,
}

impl ActorContext {
    pub fn local_dev() -> Self {
        Self {
            subject: "local-dev".to_string(),
            role: Role::Admin,
            auth_method: "dev_default".to_string(),
            token_id: None,
            agent: false,
            scopes: None,
        }
    }

    pub fn require(&self, min: Role, action: &str) -> Result<()> {
        self.role.require_at_least(min, action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_hierarchy_and_permissions() {
        assert!(Role::Viewer < Role::Engineer);
        assert!(Role::Engineer < Role::Approver);
        assert!(Role::Approver < Role::Admin);

        assert!(Role::Viewer.can_read());
        assert!(!Role::Viewer.can_write_data());
        assert!(!Role::Viewer.can_approve_or_merge());
        assert!(!Role::Viewer.can_admin());

        assert!(Role::Engineer.can_write_data());
        assert!(!Role::Engineer.can_approve_or_merge());

        assert!(Role::Approver.can_approve_or_merge());
        assert!(!Role::Approver.can_admin());

        assert!(Role::Admin.can_admin());

        assert!(Role::Engineer
            .require_at_least(Role::Approver, "merge_pr")
            .is_err());
        assert!(Role::Approver
            .require_at_least(Role::Approver, "merge_pr")
            .is_ok());

        assert_eq!(Role::parse("APPROVER").unwrap(), Role::Approver);
        assert_eq!(Role::parse("viewer").unwrap(), Role::Viewer);
        assert!(Role::parse("superuser").is_err());
    }

    #[test]
    fn dev_auth_refused_on_non_loopback_bind_without_opt_in() {
        let any_v4: std::net::SocketAddr = "0.0.0.0:18095".parse().unwrap();
        let any_v6: std::net::SocketAddr = "[::]:18095".parse().unwrap();
        let lan: std::net::SocketAddr = "192.168.1.20:18095".parse().unwrap();
        let loop_v4: std::net::SocketAddr = "127.0.0.1:18095".parse().unwrap();
        let loop_v6: std::net::SocketAddr = "[::1]:18095".parse().unwrap();

        for addr in [any_v4, any_v6, lan] {
            let err = check_dev_auth_bind(AuthMode::DevHeader, &addr, false).unwrap_err();
            assert!(matches!(err, IceAgeError::Security(_)), "{addr}: {err}");
            assert!(err.to_string().contains(ALLOW_INSECURE_DEV_AUTH_ENV));
            // Opt-in starts, but flags the exposure so the server warns.
            assert!(check_dev_auth_bind(AuthMode::DevHeader, &addr, true).unwrap());
            // Enforced mode is fine anywhere.
            assert!(!check_dev_auth_bind(AuthMode::Enforced, &addr, false).unwrap());
        }
        for addr in [loop_v4, loop_v6] {
            assert!(!check_dev_auth_bind(AuthMode::DevHeader, &addr, false).unwrap());
        }
    }
}
