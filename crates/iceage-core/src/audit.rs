//! Tamper-evident audit log: each event's SHA-256 hash covers its fields and the previous event's
//! hash, starting from `GENESIS`. The state database stores the chain; this module holds the
//! hashing and verification so every store (SQLite, Postgres, the browser playground) uses the
//! same rules.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Hash of the first event's predecessor.
pub const GENESIS: &str = "GENESIS";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEventRecord {
    pub id: String,
    pub ts: String,
    pub actor: String,
    pub actor_role: String,
    pub auth_method: String,
    pub action: String,
    pub resource_type: String,
    pub resource_id: Option<String>,
    pub catalog_id: Option<String>,
    pub outcome: String,
    pub status_code: i64,
    pub details_json: serde_json::Value,
    pub prev_hash: String,
    pub event_hash: String,
}

#[derive(Debug, Clone)]
pub struct NewAuditEvent {
    pub actor: String,
    pub actor_role: String,
    pub auth_method: String,
    pub action: String,
    pub resource_type: String,
    pub resource_id: Option<String>,
    pub catalog_id: Option<String>,
    pub outcome: String,
    pub status_code: i64,
    pub details_json: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditChainVerification {
    pub valid: bool,
    pub total_events: usize,
    pub checked_events: usize,
    pub broken_event_id: Option<String>,
    pub error: Option<String>,
    pub head_hash: Option<String>,
}

/// One stored event as the verifier reads it. `details_str` is the serialized details exactly as
/// stored (the hash covers those bytes).
#[derive(Debug, Clone)]
pub struct AuditChainRow {
    pub id: String,
    pub ts: String,
    pub actor: String,
    pub actor_role: String,
    pub auth_method: String,
    pub action: String,
    pub resource_type: String,
    pub resource_id: Option<String>,
    pub catalog_id: Option<String>,
    pub outcome: String,
    pub status_code: i64,
    pub details_str: String,
    pub prev_hash: String,
    pub event_hash: String,
}

#[allow(clippy::too_many_arguments)]
pub fn compute_event_hash(
    id: &str,
    ts: &str,
    actor: &str,
    actor_role: &str,
    auth_method: &str,
    action: &str,
    resource_type: &str,
    resource_id: Option<&str>,
    catalog_id: Option<&str>,
    outcome: &str,
    status_code: i64,
    details_str: &str,
    prev_hash: &str,
) -> String {
    let mut hasher = Sha256::new();
    for part in [
        id,
        ts,
        actor,
        actor_role,
        auth_method,
        action,
        resource_type,
        resource_id.unwrap_or(""),
        catalog_id.unwrap_or(""),
        outcome,
        &status_code.to_string(),
        details_str,
        prev_hash,
    ] {
        hasher.update(part.as_bytes());
        hasher.update(b"\x1f");
    }
    hex::encode(hasher.finalize())
}

/// Build the stored record for `ev`, chained onto `prev_hash`.
pub fn seal_event(
    ev: NewAuditEvent,
    id: String,
    ts: String,
    details_str: &str,
    prev_hash: String,
) -> AuditEventRecord {
    let event_hash = compute_event_hash(
        &id,
        &ts,
        &ev.actor,
        &ev.actor_role,
        &ev.auth_method,
        &ev.action,
        &ev.resource_type,
        ev.resource_id.as_deref(),
        ev.catalog_id.as_deref(),
        &ev.outcome,
        ev.status_code,
        details_str,
        &prev_hash,
    );
    AuditEventRecord {
        id,
        ts,
        actor: ev.actor,
        actor_role: ev.actor_role,
        auth_method: ev.auth_method,
        action: ev.action,
        resource_type: ev.resource_type,
        resource_id: ev.resource_id,
        catalog_id: ev.catalog_id,
        outcome: ev.outcome,
        status_code: ev.status_code,
        details_json: ev.details_json,
        prev_hash,
        event_hash,
    }
}

/// Walk the chain oldest first and report the first event whose link or hash does not match.
pub fn verify_chain(rows: Vec<AuditChainRow>) -> AuditChainVerification {
    let total = rows.len();
    let mut expected_prev = GENESIS.to_string();
    let mut checked = 0usize;
    let mut head_hash = None;

    for r in rows {
        if r.prev_hash != expected_prev {
            return AuditChainVerification {
                valid: false,
                total_events: total,
                checked_events: checked,
                broken_event_id: Some(r.id),
                error: Some(format!(
                    "prev_hash mismatch: expected '{expected_prev}', found '{}'",
                    r.prev_hash
                )),
                head_hash,
            };
        }
        let recomputed = compute_event_hash(
            &r.id,
            &r.ts,
            &r.actor,
            &r.actor_role,
            &r.auth_method,
            &r.action,
            &r.resource_type,
            r.resource_id.as_deref(),
            r.catalog_id.as_deref(),
            &r.outcome,
            r.status_code,
            &r.details_str,
            &r.prev_hash,
        );
        if recomputed != r.event_hash {
            return AuditChainVerification {
                valid: false,
                total_events: total,
                checked_events: checked,
                broken_event_id: Some(r.id),
                error: Some("event_hash mismatch: audit row payload was tampered with".into()),
                head_hash,
            };
        }
        expected_prev = r.event_hash.clone();
        head_hash = Some(r.event_hash);
        checked += 1;
    }

    AuditChainVerification {
        valid: true,
        total_events: total,
        checked_events: checked,
        broken_event_id: None,
        error: None,
        head_hash,
    }
}
