use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use hmac::{Hmac, Mac};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use iceage_core::security::redact_secrets;
use iceage_core::{IceAgeError, Result};
use iceage_storage::db::{AlertRecord, StateDb, WebhookDeliveryRecord, WebhookRecord};

type HmacSha256 = Hmac<Sha256>;

pub const DEFAULT_RETRY_BACKOFF_MS: [u64; 3] = [200, 1000, 3000];
pub const MAX_WEBHOOK_ATTEMPTS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertSeverity {
    Info,
    Warning,
    Critical,
}

impl AlertSeverity {
    fn rank(self) -> u8 {
        match self {
            Self::Info => 0,
            Self::Warning => 1,
            Self::Critical => 2,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "info" => Ok(Self::Info),
            "warning" => Ok(Self::Warning),
            "critical" => Ok(Self::Critical),
            other => Err(IceAgeError::InvalidInput(format!(
                "unknown alert severity {other:?}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertCategory {
    Freshness,
    Quality,
    Drift,
    UnsignedWrite,
    HookFailure,
    BranchAge,
    Integration,
    Migration,
    UpstreamChange,
    /// A watched upstream table changed in a way its consumer's contract does not accept.
    UpstreamDrift,
}

impl AlertCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Freshness => "freshness",
            Self::Quality => "quality",
            Self::Drift => "drift",
            Self::UnsignedWrite => "unsigned_write",
            Self::HookFailure => "hook_failure",
            Self::BranchAge => "branch_age",
            Self::Integration => "integration",
            Self::Migration => "migration",
            Self::UpstreamChange => "upstream_change",
            Self::UpstreamDrift => "upstream_drift",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "freshness" => Ok(Self::Freshness),
            "quality" => Ok(Self::Quality),
            "drift" => Ok(Self::Drift),
            "unsigned_write" => Ok(Self::UnsignedWrite),
            "hook_failure" => Ok(Self::HookFailure),
            "branch_age" => Ok(Self::BranchAge),
            "integration" => Ok(Self::Integration),
            "migration" => Ok(Self::Migration),
            "upstream_change" => Ok(Self::UpstreamChange),
            "upstream_drift" => Ok(Self::UpstreamDrift),
            other => Err(IceAgeError::InvalidInput(format!(
                "unknown alert category {other:?}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewAlert {
    pub severity: AlertSeverity,
    pub category: AlertCategory,
    #[serde(default)]
    pub catalog_id: Option<String>,
    #[serde(default)]
    pub asset_fqn: Option<String>,
    pub title: String,
    pub message: String,
    #[serde(default)]
    pub details_json: serde_json::Value,
}

/// Key in `details_json` that holds an optional stable dedup identity.
const DEDUP_KEY_FIELD: &str = "dedup_key";

impl NewAlert {
    /// Give this alert a stable dedup identity, so `emit_and_deliver_dedup` matches open alerts
    /// by `(catalog_id, asset_fqn, dedup_key)` instead of by title. Keep volatile values such as
    /// scores out of the key.
    pub fn with_dedup_key(mut self, key: impl Into<String>) -> Self {
        if !self.details_json.is_object() {
            self.details_json = serde_json::json!({});
        }
        if let Some(obj) = self.details_json.as_object_mut() {
            obj.insert(
                DEDUP_KEY_FIELD.into(),
                serde_json::Value::String(key.into()),
            );
        }
        self
    }

    fn dedup_key(&self) -> Option<&str> {
        self.details_json.get(DEDUP_KEY_FIELD)?.as_str()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertWebhookRequest {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub secret: Option<String>,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone)]
pub struct AlertEngine {
    db: Arc<StateDb>,
    http: Client,
    backoff_ms: [u64; 3],
}

impl AlertEngine {
    pub fn new(db: Arc<StateDb>) -> Self {
        Self {
            db,
            http: Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .expect("reqwest client"),
            backoff_ms: DEFAULT_RETRY_BACKOFF_MS,
        }
    }

    pub fn with_backoff_ms(mut self, backoff_ms: [u64; 3]) -> Self {
        self.backoff_ms = backoff_ms;
        self
    }

    pub fn db(&self) -> &Arc<StateDb> {
        &self.db
    }

    /// Persist a structured alert to SQLite and asynchronously fan out to matching webhooks.
    pub fn emit(&self, new_alert: NewAlert) -> Result<AlertRecord> {
        let record = self.persist_alert(new_alert)?;
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let engine = self.clone();
            let alert_clone = record.clone();
            handle.spawn(async move {
                if let Err(e) = engine.deliver_matching_webhooks(&alert_clone).await {
                    tracing::warn!("async webhook fan-out failed: {e}");
                }
            });
        }
        Ok(record)
    }

    /// Persist a structured alert and await delivery to all matching enabled webhooks.
    pub async fn emit_and_deliver(
        &self,
        new_alert: NewAlert,
    ) -> Result<(AlertRecord, Vec<WebhookDeliveryRecord>)> {
        let record = self.persist_alert(new_alert)?;
        let deliveries = self.deliver_matching_webhooks(&record).await?;
        Ok((record, deliveries))
    }

    /// Persist and deliver a structured alert only if no `OPEN` alert with the same identity
    /// already exists. The identity is `(catalog_id, asset_fqn, dedup_key)` when the alert has a
    /// dedup key (see [`NewAlert::with_dedup_key`]), else `(catalog_id, asset_fqn, category, title)`.
    ///
    /// With a dedup key, a recurrence refreshes the open alert's severity, message and details.
    /// It notifies again (and returns `Some`) only when the severity rose.
    pub async fn emit_and_deliver_dedup(
        &self,
        new_alert: NewAlert,
    ) -> Result<Option<(AlertRecord, Vec<WebhookDeliveryRecord>)>> {
        let category_str = new_alert.category.as_str();
        let open_alerts = self.db.list_open_alerts_about(
            new_alert.catalog_id.as_deref(),
            new_alert.asset_fqn.as_deref(),
        )?;
        if let Some(key) = new_alert.dedup_key() {
            let existing = open_alerts.iter().find(|a| {
                a.catalog_id == new_alert.catalog_id
                    && a.asset_fqn == new_alert.asset_fqn
                    && a.details_json.get(DEDUP_KEY_FIELD).and_then(|v| v.as_str()) == Some(key)
            });
            let Some(existing) = existing else {
                return Ok(Some(self.emit_and_deliver(new_alert).await?));
            };
            let escalated = AlertSeverity::parse(&existing.severity)
                .map(|old| new_alert.severity.rank() > old.rank())
                .unwrap_or(false);
            let mut record = existing.clone();
            record.severity = new_alert.severity.as_str().to_string();
            record.category = category_str.to_string();
            record.title = redact_secrets(&new_alert.title);
            record.message = redact_secrets(&new_alert.message);
            record.details_json = new_alert.details_json;
            self.db.update_alert_content(
                &record.id,
                &record.severity,
                &record.category,
                &record.title,
                &record.message,
                &record.details_json,
            )?;
            if !escalated {
                return Ok(None);
            }
            let deliveries = self.deliver_matching_webhooks(&record).await?;
            return Ok(Some((record, deliveries)));
        }
        let scrubbed_title = redact_secrets(&new_alert.title);
        let duplicate = open_alerts.iter().any(|a| {
            a.catalog_id == new_alert.catalog_id
                && a.asset_fqn == new_alert.asset_fqn
                && a.category == category_str
                && a.title == scrubbed_title
        });
        if duplicate {
            return Ok(None);
        }
        Ok(Some(self.emit_and_deliver(new_alert).await?))
    }

    fn persist_alert(&self, new_alert: NewAlert) -> Result<AlertRecord> {
        let details = if new_alert.details_json.is_null() {
            serde_json::json!({})
        } else {
            new_alert.details_json
        };
        let record = AlertRecord {
            id: StateDb::new_id(),
            severity: new_alert.severity.as_str().to_string(),
            category: new_alert.category.as_str().to_string(),
            catalog_id: new_alert.catalog_id,
            asset_fqn: new_alert.asset_fqn,
            title: redact_secrets(&new_alert.title),
            message: redact_secrets(&new_alert.message),
            details_json: details,
            status: "OPEN".to_string(),
            created_at: Utc::now().to_rfc3339(),
            resolved_at: None,
        };
        self.db.insert_alert(&record)?;
        Ok(record)
    }

    pub fn list_alerts(&self, status: Option<&str>) -> Result<Vec<AlertRecord>> {
        self.db.list_alerts(status)
    }

    pub fn ack_alert(&self, id: &str) -> Result<bool> {
        self.db.update_alert_status(id, "ACKED")
    }

    pub fn resolve_alert(&self, id: &str) -> Result<bool> {
        self.db.update_alert_status(id, "RESOLVED")
    }

    /// Resolve the open or acknowledged alerts raised with `dedup_key` for this catalog and asset,
    /// once the condition behind them has cleared. Returns how many were resolved.
    pub fn resolve_dedup(
        &self,
        catalog_id: Option<&str>,
        asset_fqn: Option<&str>,
        dedup_key: &str,
    ) -> Result<usize> {
        let mut resolved = 0;
        for status in ["OPEN", "ACKED"] {
            for a in self.db.list_all_alerts_in(status)? {
                if a.catalog_id.as_deref() == catalog_id
                    && a.asset_fqn.as_deref() == asset_fqn
                    && a.details_json.get(DEDUP_KEY_FIELD).and_then(|v| v.as_str())
                        == Some(dedup_key)
                    && self.resolve_alert(&a.id)?
                {
                    resolved += 1;
                }
            }
        }
        Ok(resolved)
    }

    pub fn list_webhooks(&self) -> Result<Vec<WebhookRecord>> {
        self.db.list_webhooks()
    }

    pub fn upsert_webhook(&self, req: UpsertWebhookRequest) -> Result<WebhookRecord> {
        validate_webhook_url(&req.url)?;
        if req.name.trim().is_empty() {
            return Err(IceAgeError::InvalidInput(
                "webhook name cannot be empty".into(),
            ));
        }
        let id = req.id.unwrap_or_else(StateDb::new_id);
        let existing = self.db.list_webhooks()?.into_iter().find(|w| w.id == id);
        let record = WebhookRecord {
            id,
            name: req.name.trim().to_string(),
            url: req.url.trim().to_string(),
            secret: req.secret.filter(|s| !s.is_empty()),
            events_json: serde_json::Value::Array(
                req.events
                    .into_iter()
                    .map(serde_json::Value::String)
                    .collect(),
            ),
            enabled: req.enabled,
            last_status: existing.as_ref().and_then(|w| w.last_status),
            last_error: existing.as_ref().and_then(|w| w.last_error.clone()),
            last_delivered_at: existing.as_ref().and_then(|w| w.last_delivered_at.clone()),
            created_at: existing
                .map(|w| w.created_at)
                .unwrap_or_else(|| Utc::now().to_rfc3339()),
        };
        self.db.upsert_webhook(&record)?;
        Ok(record)
    }

    pub fn delete_webhook(&self, id: &str) -> Result<bool> {
        self.db.delete_webhook(id)
    }

    pub fn list_deliveries(&self, webhook_id: Option<&str>) -> Result<Vec<WebhookDeliveryRecord>> {
        self.db.list_webhook_deliveries(webhook_id)
    }

    pub async fn test_webhook(&self, id: &str) -> Result<Vec<WebhookDeliveryRecord>> {
        let wh = self
            .db
            .list_webhooks()?
            .into_iter()
            .find(|w| w.id == id)
            .ok_or_else(|| IceAgeError::NotFound(format!("webhook {id} not found")))?;

        let test_alert = self.persist_alert(NewAlert {
            severity: AlertSeverity::Info,
            category: AlertCategory::Integration,
            catalog_id: None,
            asset_fqn: None,
            title: "IceAge Webhook Test".to_string(),
            message: format!("Test delivery for webhook '{}'", wh.name),
            details_json: serde_json::json!({ "test": true, "webhook_id": wh.id }),
        })?;

        self.deliver_to_webhook(&wh, &test_alert).await
    }

    pub async fn deliver_matching_webhooks(
        &self,
        alert: &AlertRecord,
    ) -> Result<Vec<WebhookDeliveryRecord>> {
        let webhooks = self.db.list_webhooks()?;
        let mut all_deliveries = Vec::new();
        for wh in webhooks {
            if !wh.enabled || !webhook_matches_alert(&wh, alert) {
                continue;
            }
            let mut records = self.deliver_to_webhook(&wh, alert).await?;
            all_deliveries.append(&mut records);
        }
        Ok(all_deliveries)
    }

    async fn deliver_to_webhook(
        &self,
        wh: &WebhookRecord,
        alert: &AlertRecord,
    ) -> Result<Vec<WebhookDeliveryRecord>> {
        let payload_obj = serde_json::json!({
            "event": "iceage.alert",
            "delivery_time": Utc::now().to_rfc3339(),
            "alert": alert,
        });
        let payload_bytes = serde_json::to_vec(&payload_obj)?;
        let sig_header = wh
            .secret
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| sign_payload_hmac_sha256(s, &payload_bytes));

        let mut records = Vec::new();
        for attempt in 1..=MAX_WEBHOOK_ATTEMPTS {
            let delivery_id = StateDb::new_id();
            let mut req = self
                .http
                .post(&wh.url)
                .header("Content-Type", "application/json")
                .header("X-IceAge-Event", &alert.category)
                .header("X-IceAge-Severity", &alert.severity)
                .header("X-IceAge-Delivery", &delivery_id)
                .body(payload_bytes.clone());

            if let Some(ref sig) = sig_header {
                req = req.header("X-IceAge-Signature-256", sig);
            }

            let mut http_status: Option<i64> = None;
            let mut response_body: Option<String> = None;
            let mut err_msg: Option<String> = None;
            let mut succeeded = false;

            match req.send().await {
                Ok(resp) => {
                    let status_code = resp.status().as_u16() as i64;
                    http_status = Some(status_code);
                    let body_text = resp.text().await.unwrap_or_default();
                    let clipped: String = redact_secrets(&body_text).chars().take(1024).collect();
                    response_body = Some(clipped);
                    if (200..300).contains(&status_code) {
                        succeeded = true;
                    } else {
                        err_msg = Some(format!("HTTP {status_code}"));
                    }
                }
                Err(e) => {
                    err_msg = Some(redact_secrets(&e.to_string()));
                }
            }

            let rec = WebhookDeliveryRecord {
                id: delivery_id,
                webhook_id: wh.id.clone(),
                alert_id: alert.id.clone(),
                attempt: attempt as i64,
                http_status,
                response_body,
                error: err_msg,
                delivered_at: Utc::now().to_rfc3339(),
            };
            self.db.record_webhook_delivery(&rec)?;
            records.push(rec);

            if succeeded {
                break;
            }
            if attempt < MAX_WEBHOOK_ATTEMPTS {
                let delay = self.backoff_ms[(attempt - 1).min(self.backoff_ms.len() - 1)];
                if delay > 0 {
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                }
            }
        }
        Ok(records)
    }
}

pub fn sign_payload_hmac_sha256(secret: &str, payload: &[u8]) -> String {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(payload);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

pub fn verify_hmac_sha256(secret: &str, payload: &[u8], header_value: &str) -> bool {
    let expected = sign_payload_hmac_sha256(secret, payload);
    expected.eq_ignore_ascii_case(header_value.trim())
}

pub fn webhook_matches_alert(wh: &WebhookRecord, alert: &AlertRecord) -> bool {
    let Some(arr) = wh.events_json.as_array() else {
        return true;
    };
    if arr.is_empty() {
        return true;
    }
    let sev_cat = format!("{}:{}", alert.severity, alert.category);
    arr.iter().filter_map(|v| v.as_str()).any(|ev| {
        ev == "*"
            || ev.eq_ignore_ascii_case(&alert.category)
            || ev.eq_ignore_ascii_case(&alert.severity)
            || ev.eq_ignore_ascii_case(&sev_cat)
    })
}

fn validate_webhook_url(raw: &str) -> Result<()> {
    let trimmed = raw.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(IceAgeError::InvalidInput(format!(
            "webhook URL must use http:// or https://, got {raw:?}"
        )));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| IceAgeError::InvalidInput(format!("invalid webhook URL {raw:?}: {e}")))?;
    if parsed.host_str().unwrap_or("").is_empty() {
        return Err(IceAgeError::InvalidInput(format!(
            "webhook URL missing host: {raw:?}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use axum::Router;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use tokio::net::TcpListener;

    #[derive(Clone, Default)]
    struct MockReceiverState {
        attempts: Arc<AtomicUsize>,
        fail_first: usize,
        received: Arc<Mutex<Vec<(Option<String>, Bytes)>>>,
    }

    async fn mock_webhook_handler(
        State(st): State<MockReceiverState>,
        headers: HeaderMap,
        body: Bytes,
    ) -> (StatusCode, &'static str) {
        let n = st.attempts.fetch_add(1, Ordering::SeqCst) + 1;
        let sig = headers
            .get("X-IceAge-Signature-256")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        st.received.lock().unwrap().push((sig, body));
        if n <= st.fail_first {
            (StatusCode::INTERNAL_SERVER_ERROR, "transient error")
        } else {
            (StatusCode::OK, "ok")
        }
    }

    #[tokio::test]
    async fn alert_inbox_lifecycle_and_webhook_hmac_retries() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let engine = AlertEngine::new(db.clone()).with_backoff_ms([10, 20, 30]);

        let state = MockReceiverState {
            attempts: Arc::new(AtomicUsize::new(0)),
            fail_first: 2, // Fail attempts 1 & 2, succeed on attempt 3
            received: Arc::new(Mutex::new(Vec::new())),
        };
        let app = Router::new()
            .route("/hook", post(mock_webhook_handler))
            .with_state(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let secret = "whsec_test_12345";
        let wh = engine
            .upsert_webhook(UpsertWebhookRequest {
                id: None,
                name: "oncall".into(),
                url: format!("http://{addr}/hook"),
                secret: Some(secret.into()),
                events: vec!["hook_failure".into()],
                enabled: true,
            })
            .unwrap();

        // Non-matching alert should not trigger webhook
        let info_alert = engine
            .emit_and_deliver(NewAlert {
                severity: AlertSeverity::Info,
                category: AlertCategory::Freshness,
                catalog_id: Some("site-a".into()),
                asset_fqn: Some("story.anomalies".into()),
                title: "Freshness ok".into(),
                message: "All good".into(),
                details_json: serde_json::json!({}),
            })
            .await
            .unwrap();
        assert!(info_alert.1.is_empty());

        // Matching alert retries 3 times and verifies HMAC-SHA256
        let (crit_alert, deliveries) = engine
            .emit_and_deliver(NewAlert {
                severity: AlertSeverity::Critical,
                category: AlertCategory::HookFailure,
                catalog_id: Some("site-a".into()),
                asset_fqn: Some("mart.daily_revenue".into()),
                title: "Post-merge hook failed".into(),
                message: "Auto-rolled back".into(),
                details_json: serde_json::json!({"snapshot": 123}),
            })
            .await
            .unwrap();

        assert_eq!(deliveries.len(), 3);
        assert_eq!(deliveries[0].attempt, 1);
        assert_eq!(deliveries[0].http_status, Some(500));
        assert_eq!(deliveries[1].attempt, 2);
        assert_eq!(deliveries[1].http_status, Some(500));
        assert_eq!(deliveries[2].attempt, 3);
        assert_eq!(deliveries[2].http_status, Some(200));

        {
            let recv = state.received.lock().unwrap();
            assert_eq!(recv.len(), 3);
            for (sig_opt, body) in recv.iter() {
                let sig = sig_opt.as_ref().expect("HMAC header must be present");
                assert!(verify_hmac_sha256(secret, body, sig));
            }
        }

        // Ack and resolve alert inbox items
        assert!(engine.ack_alert(&crit_alert.id).unwrap());
        assert_eq!(engine.list_alerts(Some("ACKED")).unwrap().len(), 1);
        assert!(engine.resolve_alert(&crit_alert.id).unwrap());
        assert_eq!(engine.list_alerts(Some("RESOLVED")).unwrap().len(), 1);

        // Verify test_webhook helper works
        let test_deliveries = engine.test_webhook(&wh.id).await.unwrap();
        assert_eq!(test_deliveries.len(), 1);
        assert_eq!(test_deliveries[0].http_status, Some(200));
    }

    async fn spawn_counting_webhook(engine: &AlertEngine) -> Arc<AtomicUsize> {
        let state = MockReceiverState::default();
        let attempts = state.attempts.clone();
        let app = Router::new()
            .route("/hook", post(mock_webhook_handler))
            .with_state(state);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        engine
            .upsert_webhook(UpsertWebhookRequest {
                id: None,
                name: "all".into(),
                url: format!("http://{addr}/hook"),
                secret: None,
                events: vec!["*".into()],
                enabled: true,
            })
            .unwrap();
        attempts
    }

    fn health_alert(severity: AlertSeverity, score: i64) -> NewAlert {
        NewAlert {
            severity,
            category: AlertCategory::Freshness,
            catalog_id: Some("site-a".into()),
            asset_fqn: Some("mart.decaying".into()),
            title: "Asset health degraded on mart.decaying".into(),
            message: format!("score {score}"),
            details_json: serde_json::json!({ "score": score }),
        }
        .with_dedup_key("health_degraded:mart.decaying")
    }

    #[tokio::test]
    async fn fixes_health_alert_escalates_once_on_severity_increase() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let engine = AlertEngine::new(db).with_backoff_ms([5, 5, 5]);
        let hits = spawn_counting_webhook(&engine).await;

        // First occurrence notifies.
        assert!(engine
            .emit_and_deliver_dedup(health_alert(AlertSeverity::Warning, 55))
            .await
            .unwrap()
            .is_some());
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Same severity, lower score: detail refreshed, no notification.
        assert!(engine
            .emit_and_deliver_dedup(health_alert(AlertSeverity::Warning, 45))
            .await
            .unwrap()
            .is_none());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let open = engine.list_alerts(Some("OPEN")).unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].details_json["score"], 45);

        // Severity rises: same alert is updated and re-notified exactly once.
        assert!(engine
            .emit_and_deliver_dedup(health_alert(AlertSeverity::Critical, 30))
            .await
            .unwrap()
            .is_some());
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        let open = engine.list_alerts(Some("OPEN")).unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].severity, "critical");
        assert_eq!(open[0].details_json["score"], 30);

        // Staying critical is quiet.
        assert!(engine
            .emit_and_deliver_dedup(health_alert(AlertSeverity::Critical, 20))
            .await
            .unwrap()
            .is_none());
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(engine.list_alerts(Some("OPEN")).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn fixes_other_alert_sources_still_dedup_by_title() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let engine = AlertEngine::new(db).with_backoff_ms([5, 5, 5]);
        let hits = spawn_counting_webhook(&engine).await;
        let plain = |title: &str, severity| NewAlert {
            severity,
            category: AlertCategory::Freshness,
            catalog_id: Some("site-a".into()),
            asset_fqn: Some("mart.x".into()),
            title: title.into(),
            message: "m".into(),
            details_json: serde_json::json!({}),
        };
        let a = |t, sev| engine.emit_and_deliver_dedup(plain(t, sev));
        assert!(a("Freshness SLA breach on mart.x", AlertSeverity::Warning)
            .await
            .unwrap()
            .is_some());
        // Same title, even at higher severity: still suppressed.
        assert!(a("Freshness SLA breach on mart.x", AlertSeverity::Critical)
            .await
            .unwrap()
            .is_none());
        // Different title: a new alert.
        assert!(a("Volume anomaly drop on mart.x", AlertSeverity::Warning)
            .await
            .unwrap()
            .is_some());
        assert_eq!(engine.list_alerts(Some("OPEN")).unwrap().len(), 2);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }
}
