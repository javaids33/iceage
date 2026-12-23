//! HTTP API for watched upstream tables (see `iceage_ops::watch`).

use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use iceage_core::rbac::Role;
use iceage_core::security::validate_identifier;
use iceage_core::IceAgeError;
use iceage_ops::watch::{accept_watch, card_for, check_watch, register_watch, WatchContext};
use iceage_storage::watch_store::{WATCH_HELD, WATCH_PAUSED, WATCH_WATCHING};

use crate::auth::AuthenticatedUser;
use crate::error::ApiResult;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct RegisterWatchInput {
    pub catalog_id: String,
    pub table_fqn: String,
    #[serde(default)]
    pub contract: Value,
}

#[derive(Debug, Deserialize)]
pub struct AcceptWatchInput {
    /// Snapshot to accept; the current snapshot when absent. A string or a number.
    #[serde(default, with = "iceage_storage::db::snapshot_id_str")]
    pub snapshot_id: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct WatchStatusInput {
    pub status: String,
}

#[derive(Debug, Deserialize)]
pub struct WatchOnlyInput {
    pub watch_only: bool,
}

#[derive(Debug, Deserialize)]
pub struct VerdictQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

fn context<'a>(
    state: &AppState,
    rest: &'a iceage_storage::iceberg::IcebergRestClient,
    router: &'a iceage_storage::routes::StorageRouter,
    alerts: &'a iceage_cicd::alerts::AlertEngine,
) -> WatchContext<'a> {
    WatchContext {
        db: state.db.clone(),
        rest,
        router,
        alerts,
    }
}

pub async fn register_watch_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Json(req): Json<RegisterWatchInput>,
) -> ApiResult<Json<Value>> {
    user.require(Role::Engineer, "watch.create")?;
    validate_identifier(&req.table_fqn, true)?;
    let cat = state.catalog_record(&req.catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let ctx = context(&state, &rest, &router, &state.alerts);
    let contract = if req.contract.is_null() {
        json!({})
    } else {
        req.contract
    };
    let rec = register_watch(&ctx, &cat.id, &req.table_fqn, contract, user.subject()).await?;
    Ok(Json(serde_json::to_value(rec).unwrap_or_default()))
}

pub async fn list_watches_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
) -> ApiResult<Json<Value>> {
    user.require(Role::Viewer, "watch.list")?;
    Ok(Json(
        json!({ "watched_tables": state.db.list_watched_tables()? }),
    ))
}

pub async fn get_watch_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    Query(q): Query<VerdictQuery>,
) -> ApiResult<Json<Value>> {
    user.require(Role::Viewer, "watch.get")?;
    let w = state
        .db
        .get_watched_table(&id)?
        .ok_or_else(|| IceAgeError::NotFound(format!("watched table {id}")))?;
    let verdicts = state
        .db
        .list_watch_verdicts(&id, q.limit.unwrap_or(50).min(500))?;
    Ok(Json(json!({ "watched_table": w, "verdicts": verdicts })))
}

pub async fn check_watch_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    user.require(Role::Engineer, "watch.check")?;
    let w = state
        .db
        .get_watched_table(&id)?
        .ok_or_else(|| IceAgeError::NotFound(format!("watched table {id}")))?;
    let cat = state.catalog_record(&w.catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let ctx = context(&state, &rest, &router, &state.alerts);
    let report = check_watch(&ctx, &id).await?;
    Ok(Json(serde_json::to_value(report).unwrap_or_default()))
}

/// Human only: the guard refuses agent tokens (`watch.accept` is agent-forbidden), and this
/// handler checks again.
pub async fn accept_watch_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    body: Option<Json<AcceptWatchInput>>,
) -> ApiResult<Json<Value>> {
    user.require(Role::Approver, "watch.accept")?;
    if user.0.agent {
        return Err(IceAgeError::Forbidden(
            "agent tokens cannot accept a watched snapshot: it needs a human with their own token"
                .into(),
        )
        .into());
    }
    let snapshot_id = body.and_then(|Json(b)| b.snapshot_id);
    let w = state
        .db
        .get_watched_table(&id)?
        .ok_or_else(|| IceAgeError::NotFound(format!("watched table {id}")))?;
    let cat = state.catalog_record(&w.catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let ctx = context(&state, &rest, &router, &state.alerts);
    let report = accept_watch(&ctx, &id, snapshot_id, user.subject()).await?;
    Ok(Json(serde_json::to_value(report).unwrap_or_default()))
}

pub async fn set_watch_status_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    Json(req): Json<WatchStatusInput>,
) -> ApiResult<Json<Value>> {
    user.require(Role::Engineer, "watch.status")?;
    let mut w = state
        .db
        .get_watched_table(&id)?
        .ok_or_else(|| IceAgeError::NotFound(format!("watched table {id}")))?;
    // Pausing and resuming only. Leaving `held` needs an accept, which is human only.
    w.status = match (w.status.as_str(), req.status.as_str()) {
        (_, WATCH_PAUSED) => WATCH_PAUSED.into(),
        (WATCH_PAUSED, WATCH_WATCHING) => {
            let open_hold = state
                .db
                .list_watch_verdicts(&id, 10_000)?
                .iter()
                .any(|v| v.decision == "HOLD" && v.accepted_by.is_none());
            if open_hold {
                WATCH_HELD
            } else {
                WATCH_WATCHING
            }
            .into()
        }
        (cur, want) if cur == want => w.status.clone(),
        (cur, want) => {
            return Err(IceAgeError::InvalidInput(format!(
                "cannot move a watched table from {cur} to {want}: pause, resume, or accept a \
                 snapshot (human only)"
            ))
            .into())
        }
    };
    w.updated_at = chrono::Utc::now().to_rfc3339();
    state.db.upsert_watched_table(&w)?;
    Ok(Json(serde_json::to_value(w).unwrap_or_default()))
}

pub async fn delete_watch_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    user.require(Role::Engineer, "watch.delete")?;
    let deleted = state.db.delete_watched_table(&id)?;
    if !deleted {
        return Err(IceAgeError::NotFound(format!("watched table {id}")).into());
    }
    Ok(Json(json!({ "deleted": true })))
}

/// The table card: what an agent reads to explain a watched table. No catalog call.
pub async fn watch_card_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    user.require(Role::Viewer, "watch.card")?;
    let w = state
        .db
        .get_watched_table(&id)?
        .ok_or_else(|| IceAgeError::NotFound(format!("watched table {id}")))?;
    let verdicts = state.db.list_watch_verdicts(&id, 10)?;
    Ok(Json(card_for(&w, &verdicts)))
}

/// Mark a catalog as watch-only: IceAge watches its tables but does not schedule builds on it or
/// score its health (it is someone else's catalog).
pub async fn set_catalog_watch_only_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    Json(req): Json<WatchOnlyInput>,
) -> ApiResult<Json<Value>> {
    user.require(Role::Admin, "catalog.watch_only")?;
    let cat = state.catalog_record(&id)?;
    state.db.set_catalog_watch_only(&cat.id, req.watch_only)?;
    Ok(Json(
        json!({ "catalog_id": cat.id, "watch_only": req.watch_only }),
    ))
}
