//! HTTP API for watched upstream tables (see `iceage_ops::watch`).

use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use iceage_core::rbac::Role;
use iceage_core::security::validate_identifier;
use iceage_core::IceAgeError;
use iceage_ops::watch::{
    accept_watch, card_for, check_watch, publish_view, register_watch, validate_source_ref,
    WatchContext,
};
use iceage_storage::db::StateDb;
use iceage_storage::watch_store::{WatchViewRecord, WATCH_HELD, WATCH_PAUSED, WATCH_WATCHING};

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
pub struct CreateWatchViewInput {
    /// The catalog to write the view to: one this instance manages, never a watch-only one.
    pub catalog_id: String,
    pub view_fqn: String,
    /// How the engine that reads the view names the watched table, for example
    /// `partner.sales.payments`. Defaults to the table name when the view is in the watched
    /// table's own catalog.
    #[serde(default)]
    pub source_ref: Option<String>,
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
    let views = state.db.list_watch_views(&id)?;
    Ok(Json(
        json!({ "watched_table": w, "verdicts": verdicts, "views": views }),
    ))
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
    let views = sync_watch_views(&state, &id).await;
    let mut out = serde_json::to_value(report).unwrap_or_default();
    out["views"] = serde_json::to_value(views).unwrap_or_default();
    Ok(Json(out))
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
    let views = sync_watch_views(&state, &id).await;
    let mut out = serde_json::to_value(report).unwrap_or_default();
    out["views"] = serde_json::to_value(views).unwrap_or_default();
    Ok(Json(out))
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
                .list_open_watch_holds(&id)?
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
    // Without the watch, builds read the table's current snapshot, judged or not; registering it
    // again vouches for whatever is current. Removing the protection is an approver's call, and a
    // person's: the same as accepting a snapshot.
    user.require(Role::Approver, "watch.delete")?;
    if user.0.agent {
        return Err(IceAgeError::Forbidden(
            "agent tokens cannot delete a watch: it lets unjudged snapshots through".into(),
        )
        .into());
    }
    let w = state
        .db
        .get_watched_table(&id)?
        .ok_or_else(|| IceAgeError::NotFound(format!("watched table {id}")))?;
    let cat = state.catalog_record(&w.catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let ctx = context(&state, &rest, &router, &state.alerts);
    let _guard = iceage_ops::watch::lock_watch(&ctx, &id).await;
    let open_holds = state
        .db
        .list_open_watch_holds(&id)?
        .iter()
        .filter(|v| v.decision == "HOLD" && v.accepted_by.is_none())
        .count();
    let deleted = state.db.delete_watched_table(&id)?;
    if !deleted {
        return Err(IceAgeError::NotFound(format!("watched table {id}")).into());
    }
    Ok(Json(
        json!({ "deleted": true, "open_holds_released": open_holds }),
    ))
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
    let mut card = card_for(&w, &verdicts);
    card["pinned_views"] = json!(state
        .db
        .list_watch_views(&id)?
        .iter()
        .map(|v| json!({
            "catalog_id": v.catalog_id,
            "view": v.view_fqn,
            "reads_snapshot": v.published_snapshot_id.map(|p| p.to_string()),
            "last_error": v.last_error,
        }))
        .collect::<Vec<_>>());
    Ok(Json(card))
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

/// Bring every pinned view of a watch to the watch's pin. A view already at the pin costs no
/// catalog call. Failures are recorded on the view record and logged, not returned: the pin
/// itself has already moved, and the next tick tries again.
pub async fn sync_watch_views(state: &AppState, watch_id: &str) -> Vec<WatchViewRecord> {
    let Ok(Some(w)) = state.db.get_watched_table(watch_id) else {
        return Vec::new();
    };
    let mut views = state.db.list_watch_views(watch_id).unwrap_or_default();
    let Some(pin) = w.pinned_snapshot_id else {
        return views;
    };
    if views.iter().all(|v| v.published_snapshot_id == Some(pin)) {
        return views;
    }
    let watched_md = match state.catalog_record(&w.catalog_id) {
        Ok(cat) => state
            .rest_client(&cat)
            .load_table_fqn(&w.table_fqn)
            .await
            .map(|t| t.metadata),
        Err(e) => Err(e),
    };
    for v in views.iter_mut() {
        if v.published_snapshot_id == Some(pin) {
            continue;
        }
        let res = match &watched_md {
            Ok(md) => match state.catalog_record(&v.catalog_id) {
                Ok(cat) => publish_view(&state.rest_client(&cat), md, &w, v, pin).await,
                Err(e) => Err(e),
            },
            Err(e) => Err(IceAgeError::Iceberg(format!(
                "cannot load {} to publish its pinned view: {e}",
                w.table_fqn
            ))),
        };
        match res {
            Ok(()) => {
                v.published_snapshot_id = Some(pin);
                v.published_at = Some(chrono::Utc::now().to_rfc3339());
                v.last_error = None;
                tracing::info!(view = %v.view_fqn, pin, "pinned view moved to the watch's pin");
            }
            Err(e) => {
                tracing::warn!(view = %v.view_fqn, pin, "pinned view not published: {e}");
                v.last_error = Some(e.to_string());
            }
        }
        if let Err(e) = state.db.upsert_watch_view(v) {
            tracing::warn!(view = %v.view_fqn, "pinned view record not saved: {e}");
        }
    }
    views
}

/// Publish a pinned view of a watched table: an Iceberg view in a catalog this instance
/// manages that reads the table at the watch's pin, and moves only when the pin moves.
pub async fn create_watch_view_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    Json(req): Json<CreateWatchViewInput>,
) -> ApiResult<Json<Value>> {
    user.require(Role::Engineer, "watch.view_create")?;
    validate_identifier(&req.view_fqn, true)?;
    let w = state
        .db
        .get_watched_table(&id)?
        .ok_or_else(|| IceAgeError::NotFound(format!("watched table {id}")))?;
    let cat = state.catalog_record(&req.catalog_id)?;
    if state.db.is_catalog_watch_only(&cat.id)? {
        return Err(IceAgeError::InvalidInput(format!(
            "catalog {} is watch-only (someone else's): IceAge never writes to it. Publish the \
             view to a catalog you manage",
            cat.id
        ))
        .into());
    }
    let source_ref = match req.source_ref.filter(|s| !s.trim().is_empty()) {
        Some(s) => s.trim().to_string(),
        None if cat.id == w.catalog_id => w.table_fqn.clone(),
        None => {
            return Err(IceAgeError::InvalidInput(format!(
                "the view is in catalog {} but the watched table is in {}: give source_ref, the \
                 name your query engine uses for the watched table (for example \
                 partner.{})",
                cat.id, w.catalog_id, w.table_fqn
            ))
            .into())
        }
    };
    validate_source_ref(&source_ref)?;
    if w.pinned_snapshot_id.is_none() {
        return Err(IceAgeError::InvalidInput(
            "the watched table has no pin yet (no snapshots): nothing to publish".into(),
        )
        .into());
    }
    let rec = WatchViewRecord {
        id: StateDb::new_id(),
        watch_id: w.id.clone(),
        catalog_id: cat.id.clone(),
        view_fqn: req.view_fqn.clone(),
        source_ref,
        published_snapshot_id: None,
        published_at: None,
        last_error: None,
        created_by: user.subject().to_string(),
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    state.db.upsert_watch_view(&rec)?;
    let views = sync_watch_views(&state, &id).await;
    let published = views.into_iter().find(|v| v.id == rec.id);
    match published {
        Some(v) if v.last_error.is_none() => Ok(Json(serde_json::to_value(v).unwrap_or_default())),
        other => {
            // Not published: forget the record so a retry starts clean.
            state.db.delete_watch_view(&rec.id)?;
            let why = other
                .and_then(|v| v.last_error)
                .unwrap_or_else(|| "unknown error".into());
            Err(IceAgeError::Iceberg(format!("pinned view not published: {why}")).into())
        }
    }
}

/// Stop publishing a pinned view and drop the Iceberg view (only if this watch published it).
pub async fn delete_watch_view_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path((id, view_id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    user.require(Role::Engineer, "watch.view_delete")?;
    let v = state
        .db
        .get_watch_view(&view_id)?
        .filter(|v| v.watch_id == id)
        .ok_or_else(|| IceAgeError::NotFound(format!("pinned view {view_id} of watch {id}")))?;
    let cat = state.catalog_record(&v.catalog_id)?;
    let rest = state.rest_client(&cat);
    let (ns, name) = iceage_storage::iceberg::TableIdent::parse(&v.view_fqn)?;
    let mut dropped = false;
    match rest.load_view(&ns, &name).await {
        Ok(loaded) => {
            if loaded["metadata"]["properties"]["iceage.watch_id"].as_str() == Some(id.as_str()) {
                rest.drop_view(&ns, &name).await?;
                dropped = true;
            }
        }
        Err(IceAgeError::NotFound(_)) => {}
        Err(e) => return Err(e.into()),
    }
    state.db.delete_watch_view(&view_id)?;
    Ok(Json(json!({ "deleted": true, "view_dropped": dropped })))
}
