//! Failure streaks of background jobs (scheduled builds, downstream rebuilds, connector syncs).
//!
//! A streak is stored in SQLite (`kv_state`, key `jobfail:<job>`), so it survives a restart. It
//! drives two things:
//!
//! - **Backoff.** After the n-th failure in a row the job is not retried before
//!   `min(60 s × 2^(n-1), 1 h)` has passed (1, 2, 4, 8, 16, 32, 60, 60 … minutes). A forced
//!   run ignores it. A job whose cron is due waits for the backoff; it is never run more often
//!   than before.
//! - **Alerts.** One alert when a streak starts, none while it continues, and one recovery alert
//!   (and the streak's alert resolved) on the next success.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use iceage_storage::db::StateDb;

use crate::alerts::{AlertEngine, NewAlert};

pub const BACKOFF_BASE_SECS: i64 = 60;
pub const BACKOFF_CAP_SECS: i64 = 3600;

/// Job key of a table build (scheduled or downstream of a connector sync): both paths share one
/// streak, so the scheduler and a sync do not both rebuild a failing table every tick.
pub fn build_job(catalog_id: &str, fqn: &str) -> String {
    format!("build:{catalog_id}:{fqn}")
}

/// Job key of "a scheduled result was discarded because `main` moved" (no backoff).
pub fn main_moved_job(catalog_id: &str, fqn: &str) -> String {
    format!("main_moved:{catalog_id}:{fqn}")
}

/// Job key of a connector sync's ingest.
pub fn integration_job(integration_id: &str) -> String {
    format!("integration:{integration_id}")
}

fn kv_key(job: &str) -> String {
    format!("jobfail:{job}")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FailureStreak {
    pub job: String,
    pub failures: u32,
    pub first_failed_at: String,
    pub last_failed_at: String,
    pub next_attempt_at: String,
    pub next_attempt_at_ms: i64,
    pub last_error: String,
    /// The alert raised when the streak started; resolved on recovery.
    pub alert_id: Option<String>,
}

/// Wait after the `failures`-th failure in a row.
pub fn backoff_secs(failures: u32) -> i64 {
    let exp = failures.saturating_sub(1).min(20);
    (BACKOFF_BASE_SECS.saturating_mul(1i64 << exp)).min(BACKOFF_CAP_SECS)
}

pub fn load_streak(db: &StateDb, job: &str) -> Option<FailureStreak> {
    let v = db.get_kv(&kv_key(job)).ok()??;
    serde_json::from_value(v).ok()
}

/// The current streak if the job must still wait at `now`. A next attempt more than
/// [`BACKOFF_CAP_SECS`] away can only come from a clock that jumped back; it is treated as
/// expired, so a job is never parked for longer than the cap.
pub fn in_backoff(db: &StateDb, job: &str, now: DateTime<Utc>) -> Option<FailureStreak> {
    let now_ms = now.timestamp_millis();
    load_streak(db, job).filter(|s| {
        now_ms < s.next_attempt_at_ms && s.next_attempt_at_ms - now_ms <= BACKOFF_CAP_SECS * 1000
    })
}

/// Record a failure. `alert` is raised only when this failure starts a streak. With
/// `backoff = false` the job stays eligible on the next tick (used when nothing is wrong with
/// the job itself, such as `main` moving under it).
pub fn record_failure(
    db: &StateDb,
    alerts: &AlertEngine,
    job: &str,
    now: DateTime<Utc>,
    error: &str,
    backoff: bool,
    alert: impl FnOnce(u32) -> NewAlert,
) -> FailureStreak {
    let prev = load_streak(db, job);
    let failures = prev.as_ref().map(|p| p.failures).unwrap_or(0) + 1;
    let wait = if backoff { backoff_secs(failures) } else { 0 };
    let next = now + Duration::seconds(wait);
    let mut alert_id = prev.as_ref().and_then(|p| p.alert_id.clone());
    if prev.is_none() {
        match alerts.emit(alert(failures)) {
            Ok(rec) => alert_id = Some(rec.id),
            Err(e) => tracing::warn!(job, "failed to raise alert: {e}"),
        }
    }
    let streak = FailureStreak {
        job: job.to_string(),
        failures,
        first_failed_at: prev
            .as_ref()
            .map(|p| p.first_failed_at.clone())
            .unwrap_or_else(|| now.to_rfc3339()),
        last_failed_at: now.to_rfc3339(),
        next_attempt_at: next.to_rfc3339(),
        next_attempt_at_ms: next.timestamp_millis(),
        last_error: error.chars().take(2000).collect(),
        alert_id,
    };
    if let Ok(v) = serde_json::to_value(&streak) {
        if let Err(e) = db.put_kv(&kv_key(job), &v) {
            tracing::warn!(job, "failed to persist failure streak: {e}");
        }
    }
    streak
}

/// Record a success. If a streak was open, resolve its alert, raise `recovery` once, and clear
/// the streak. Returns the streak that ended.
pub fn record_success(
    db: &StateDb,
    alerts: &AlertEngine,
    job: &str,
    recovery: impl FnOnce(&FailureStreak) -> NewAlert,
) -> Option<FailureStreak> {
    let prev = load_streak(db, job)?;
    if let Some(id) = &prev.alert_id {
        let _ = alerts.resolve_alert(id);
    }
    if let Err(e) = alerts.emit(recovery(&prev)) {
        tracing::warn!(job, "failed to raise recovery alert: {e}");
    }
    let _ = db.delete_kv(&kv_key(job));
    Some(prev)
}

/// End a streak without a recovery alert (its alert is resolved).
pub fn clear_streak(db: &StateDb, alerts: &AlertEngine, job: &str) -> Option<FailureStreak> {
    let prev = load_streak(db, job)?;
    if let Some(id) = &prev.alert_id {
        let _ = alerts.resolve_alert(id);
    }
    let _ = db.delete_kv(&kv_key(job));
    Some(prev)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alerts::{AlertCategory, AlertSeverity};
    use std::sync::Arc;

    fn alert(title: &str) -> NewAlert {
        NewAlert {
            severity: AlertSeverity::Warning,
            category: AlertCategory::Freshness,
            catalog_id: Some("c".into()),
            asset_fqn: Some("ns.t".into()),
            title: title.into(),
            message: String::new(),
            details_json: serde_json::json!({}),
        }
    }

    /// A clock that jumped back must not park a job for longer than the cap.
    #[test]
    fn backoff_further_away_than_the_cap_counts_as_expired() {
        let db = StateDb::open_in_memory().unwrap();
        let alerts = AlertEngine::new(Arc::new(StateDb::open_in_memory().unwrap()));
        let now = Utc::now();
        record_failure(&db, &alerts, "j", now, "boom", true, |_| alert("t"));
        assert!(in_backoff(&db, "j", now).is_some());
        // The clock moves back two hours: next attempt is now 2 h + 1 min away.
        assert!(in_backoff(&db, "j", now - Duration::hours(2)).is_none());
    }

    #[test]
    fn backoff_doubles_from_one_minute_and_caps_at_an_hour() {
        let mins: Vec<i64> = (1..=9).map(|n| backoff_secs(n) / 60).collect();
        assert_eq!(mins, vec![1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(backoff_secs(1000), BACKOFF_CAP_SECS);
    }

    #[tokio::test]
    async fn one_alert_per_streak_backoff_survives_reopen_and_recovery_alerts_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let t0 = DateTime::parse_from_rfc3339("2026-12-21T20:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        {
            let db = Arc::new(StateDb::open(&path).unwrap());
            let alerts = AlertEngine::new(db.clone());
            for i in 0..3 {
                let s = record_failure(&db, &alerts, "build:c:ns.t", t0, "boom", true, |_| {
                    alert("Scheduled refresh failed on ns.t")
                });
                assert_eq!(s.failures, i + 1);
            }
            assert_eq!(alerts.list_alerts(Some("OPEN")).unwrap().len(), 1);
        }
        // A restart (new connection to the same file) keeps the streak and its backoff.
        let db = Arc::new(StateDb::open(&path).unwrap());
        let alerts = AlertEngine::new(db.clone());
        let s = in_backoff(&db, "build:c:ns.t", t0 + Duration::seconds(30)).unwrap();
        assert_eq!(s.failures, 3);
        assert!(in_backoff(&db, "build:c:ns.t", t0 + Duration::seconds(4 * 60)).is_none());
        let streak_alert = s.alert_id.clone().unwrap();

        let ended = record_success(&db, &alerts, "build:c:ns.t", |_| alert("recovered")).unwrap();
        assert_eq!(ended.failures, 3);
        let all = alerts.list_alerts(None).unwrap();
        assert_eq!(all.len(), 2);
        assert!(all
            .iter()
            .any(|a| a.id == streak_alert && a.status == "RESOLVED"));
        assert!(all.iter().any(|a| a.title == "recovered"));
        // No streak, no second recovery alert.
        assert!(record_success(&db, &alerts, "build:c:ns.t", |_| alert("again")).is_none());
        assert_eq!(alerts.list_alerts(None).unwrap().len(), 2);
    }
}
