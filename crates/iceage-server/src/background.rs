use std::time::Duration;

use chrono::Utc;
use tokio::sync::watch;

use iceage_cicd::pr::CicdContext;
use iceage_cicd::scheduler::tick_schedules;
use iceage_ops::health::{evaluate_catalog_health, HealthEvalContext};
use iceage_ops::integrations::{integration_due, run_integration, IntegrationExecContext};

use crate::state::{AppState, SCHEDULER_LEASE_NAME, SCHEDULER_LEASE_TTL_SECS};

pub struct BackgroundHandle {
    shutdown_tx: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl BackgroundHandle {
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    pub async fn stop(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self.task.await;
    }
}

/// Renew the scheduler lease well inside its TTL, independently of how long a tick takes, so a
/// single node never shows its own lease as expired between ticks.
fn spawn_lease_heartbeat(state: AppState, mut shutdown_rx: watch::Receiver<bool>) {
    let every = Duration::from_secs((SCHEDULER_LEASE_TTL_SECS as u64 / 3).max(1));
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(every);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    if state.scheduler.is_paused() {
                        continue;
                    }
                    match state.db.try_acquire_or_renew_lease(
                        SCHEDULER_LEASE_NAME,
                        &state.scheduler.holder_id,
                        SCHEDULER_LEASE_TTL_SECS,
                    ) {
                        Ok(Some(lease)) => state.scheduler.set_leader(true, lease.fencing_token),
                        Ok(None) => state.scheduler.set_leader(false, 0),
                        Err(e) => tracing::warn!("scheduler lease heartbeat failed: {e}"),
                    }
                }
            }
        }
    });
}

/// Parse a comma-separated namespace list; empty or blank entries only means "all namespaces".
pub fn parse_namespace_scope(raw: &str) -> Option<Vec<String>> {
    let mut v: Vec<String> = raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    v.dedup();
    (!v.is_empty()).then_some(v)
}

/// `ICEAGE_SCHEDULER_NAMESPACES`: the namespaces this instance's scheduler and health loop work
/// on (`None` = all, the default).
pub fn scheduler_namespace_scope() -> Option<Vec<String>> {
    parse_namespace_scope(&std::env::var("ICEAGE_SCHEDULER_NAMESPACES").unwrap_or_default())
}

pub fn spawn_background_loop(state: AppState, interval: Duration) -> BackgroundHandle {
    match scheduler_namespace_scope() {
        Some(ns) => tracing::info!(
            namespaces = ?ns,
            "scheduler and health loop scoped by ICEAGE_SCHEDULER_NAMESPACES"
        ),
        None => tracing::info!(
            "scheduler and health loop cover all namespaces (ICEAGE_SCHEDULER_NAMESPACES unset)"
        ),
    }
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    spawn_lease_heartbeat(state.clone(), shutdown_rx.clone());
    let task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        let _ = state.db.release_lease(SCHEDULER_LEASE_NAME, &state.scheduler.holder_id);
                        state.scheduler.set_leader(false, 0);
                        break;
                    }
                }
                _ = ticker.tick() => {
                    run_background_tick(&state).await;
                }
            }
        }
    });
    BackgroundHandle { shutdown_tx, task }
}

pub async fn run_background_tick(state: &AppState) {
    if state.scheduler.is_paused() {
        tracing::debug!(
            holder_id = %state.scheduler.holder_id,
            "background scheduler is paused; skipping tick"
        );
        return;
    }

    match state.db.try_acquire_or_renew_lease(
        SCHEDULER_LEASE_NAME,
        &state.scheduler.holder_id,
        SCHEDULER_LEASE_TTL_SECS,
    ) {
        Ok(Some(lease)) => {
            state.scheduler.set_leader(true, lease.fencing_token);
        }
        Ok(None) => {
            state.scheduler.set_leader(false, 0);
            tracing::debug!(
                holder_id = %state.scheduler.holder_id,
                "another IceAge instance holds scheduler lease; skipping tick"
            );
            return;
        }
        Err(e) => {
            state.scheduler.set_leader(false, 0);
            tracing::warn!("failed acquiring scheduler lease: {e}");
            return;
        }
    }

    let Ok(catalogs) = state.db.list_catalogs() else {
        return;
    };
    let Ok(keyring) = state.keyring() else {
        return;
    };
    let Ok(router) = state.router() else {
        return;
    };

    let scope = scheduler_namespace_scope();
    for cat in &catalogs {
        // Someone else's catalog, registered only to watch tables in it: no builds, no scores.
        if state.db.is_catalog_watch_only(&cat.id).unwrap_or(false) {
            continue;
        }
        let rest = state.rest_client(cat);
        let sail = state.sail_client(cat).ok().flatten();

        let cicd_ctx = CicdContext {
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

        match tick_schedules(&cicd_ctx, scope.as_deref(), false, None).await {
            Ok(r) => {
                // Failures, refused fast-forwards and backoffs are visible, not only successes.
                if !r.errors.is_empty()
                    || !r.skipped_main_moved.is_empty()
                    || !r.skipped_backoff.is_empty()
                {
                    tracing::warn!(
                        catalog = %cat.id,
                        errors = ?r.errors,
                        main_moved = ?r.skipped_main_moved,
                        backoff = ?r.skipped_backoff,
                        busy = ?r.skipped_busy,
                        "scheduler tick problems"
                    );
                }
                if !r.skipped_waiting_upstream.is_empty() {
                    tracing::info!(
                        catalog = %cat.id,
                        waiting = ?r.skipped_waiting_upstream,
                        "scheduler tick: kept last good data while an upstream change waits for its fix"
                    );
                }
                if !r.triggered_bundles.is_empty() || !r.unchanged.is_empty() {
                    let committed: Vec<String> = r
                        .triggered_bundles
                        .iter()
                        .map(|t| format!("{} ({})", t.targets.join(","), t.reason))
                        .collect();
                    tracing::info!(
                        catalog = %cat.id,
                        committed = ?committed,
                        unchanged = ?r.unchanged,
                        "scheduler tick"
                    );
                }
            }
            Err(e) => {
                tracing::debug!(catalog = %cat.id, "background scheduler tick skipped: {e}");
            }
        }

        let health_ctx = HealthEvalContext {
            db: state.db.clone(),
            catalog_id: &cat.id,
            rest: &rest,
            router: &router,
            sail: sail.as_ref(),
            keyring: &keyring,
            alerts: &state.alerts,
            now: None,
            namespaces: scope.as_deref(),
        };
        if let Err(e) = evaluate_catalog_health(&health_ctx).await {
            tracing::debug!(catalog = %cat.id, "background health eval skipped: {e}");
        }
    }

    tick_watched_tables(state, &catalogs, &router).await;

    if let Ok(integrations) = state.db.list_integrations() {
        let now = Utc::now();
        for integ in integrations {
            // Cron due since the last successful ingest, and not backing off after failures.
            if !integration_due(&state.db, &integ, now) {
                continue;
            }
            if let Ok(cat) = state.catalog_record(&integ.target_catalog_id) {
                let rest = state.rest_client(&cat);
                let sail = state.sail_client(&cat).ok().flatten();
                let exec_ctx = IntegrationExecContext {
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
                if let Err(e) = run_integration(&exec_ctx, &integ.id).await {
                    tracing::warn!(integration = %integ.name, "scheduled integration run failed: {e}");
                }
            }
        }
    }

    if let Err(e) = state
        .migrations
        .check_sunsets(&state.alerts, None, 14)
        .await
    {
        tracing::debug!("background migration sunset check error: {e}");
    }

    state.scheduler.record_tick();
}

/// Seconds between checks of one watched table (`ICEAGE_WATCH_INTERVAL_SECS`, default 30).
fn watch_interval_secs() -> i64 {
    std::env::var("ICEAGE_WATCH_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .filter(|n: &i64| *n > 0)
        .unwrap_or(30)
}

/// Check every watched table that is due. A held table is still checked, so new snapshots get
/// verdicts, but its pin waits for a human.
async fn tick_watched_tables(
    state: &AppState,
    catalogs: &[iceage_storage::db::CatalogRecord],
    router: &iceage_storage::routes::StorageRouter,
) {
    let Ok(watches) = state.db.list_watched_tables() else {
        return;
    };
    let now = Utc::now();
    let interval = chrono::Duration::seconds(watch_interval_secs());
    for w in watches {
        if w.status == iceage_storage::watch_store::WATCH_PAUSED {
            continue;
        }
        let due = w
            .last_checked_at
            .as_deref()
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .is_none_or(|t| now - t.with_timezone(&Utc) >= interval);
        if !due {
            continue;
        }
        let Some(cat) = catalogs.iter().find(|c| c.id == w.catalog_id) else {
            continue;
        };
        let rest = state.rest_client(cat);
        let ctx = iceage_ops::watch::WatchContext {
            db: state.db.clone(),
            rest: &rest,
            router,
            alerts: &state.alerts,
        };
        let checked = iceage_ops::watch::check_watch(&ctx, &w.id).await;
        crate::watch_api::sync_watch_views(state, &w.id).await;
        match checked {
            Ok(r) if !r.judged.is_empty() => {
                let held = r.judged.iter().filter(|v| v.decision == "HOLD").count();
                tracing::info!(
                    watch = %w.id,
                    table = %w.table_fqn,
                    judged = r.judged.len(),
                    held,
                    status = %r.status,
                    "watched table checked"
                );
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(watch = %w.id, table = %w.table_fqn, "watch check failed: {e}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_namespace_scope;

    #[test]
    fn namespace_scope_parses_lists_and_treats_empty_as_all() {
        assert_eq!(parse_namespace_scope(""), None);
        assert_eq!(parse_namespace_scope(" , ,"), None);
        assert_eq!(
            parse_namespace_scope("mart, app"),
            Some(vec!["mart".to_string(), "app".to_string()])
        );
        assert_eq!(parse_namespace_scope("raw"), Some(vec!["raw".to_string()]));
    }
}
