use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio::sync::watch;

use iceage_cicd::pr::CicdContext;
use iceage_cicd::scheduler::tick_schedules;
use iceage_core::cron;
use iceage_ops::health::{evaluate_catalog_health, HealthEvalContext};
use iceage_ops::integrations::{run_integration, IntegrationExecContext};

use crate::state::AppState;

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

pub fn spawn_background_loop(state: AppState, interval: Duration) -> BackgroundHandle {
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume initial immediate tick so server startup is never delayed.
        ticker.tick().await;

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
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
    let Ok(catalogs) = state.db.list_catalogs() else {
        return;
    };
    let Ok(keyring) = state.keyring() else {
        return;
    };
    let Ok(router) = state.router() else {
        return;
    };

    for cat in &catalogs {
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

        if let Err(e) = tick_schedules(&cicd_ctx, None, false, None).await {
            tracing::debug!(catalog = %cat.id, "background scheduler tick skipped: {e}");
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
        };
        if let Err(e) = evaluate_catalog_health(&health_ctx).await {
            tracing::debug!(catalog = %cat.id, "background health eval skipped: {e}");
        }
    }

    // Check due scheduled integrations
    if let Ok(integrations) = state.db.list_integrations() {
        let now = Utc::now();
        for integ in integrations {
            if !integ.enabled {
                continue;
            }
            let Some(ref sched_expr) = integ.schedule else {
                continue;
            };
            let last_run_ms = integ
                .last_run_at
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp_millis());
            if !cron::is_due(sched_expr, last_run_ms, Some(now)).unwrap_or(false) {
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

    if let Err(e) = state.migrations.check_sunsets(&state.alerts, None, 14).await {
        tracing::debug!("background migration sunset check error: {e}");
    }
}
