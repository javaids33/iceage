//! `POST /api/prs/{id}/check-downstream`: before an upstream PR merges, build every downstream
//! table's own code on the PR's snapshot (a canary), rate the difference, and warn each affected
//! table with an upstream-change notice. No model is involved.
//!
//! A notice whose canary found the table affected holds the table once the upstream change lands:
//! scheduled and integration rebuilds keep its last good data until a fix that names the notice
//! merges, or a person resolves it. If the upstream PR closes without merging, the notice is
//! released with an alert. Fixes are ordinary check-ins with `input_pins` and `fixes_notices`.

use std::collections::BTreeMap;

use axum::extract::{Path, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use iceage_cicd::alerts::{AlertCategory, AlertSeverity, NewAlert};
use iceage_cicd::pr::CicdContext;
use iceage_core::bundle::Bundle;
use iceage_core::rbac::Role;
use iceage_core::security::redact_secrets;
use iceage_core::IceAgeError;
use iceage_ops::downstream::{
    aliases_reading, canary_reason, direct_dependents, impact_of, Impact,
};
use iceage_storage::iceberg::find_code;

use crate::auth::AuthenticatedUser;
use crate::error::ApiResult;
use crate::state::AppState;

/// Who a notice from this check is reported by. Not a token: it can do nothing else.
pub const CHECK_REPORTER: &str = "iceage:check-downstream";
/// Tables checked in one request unless the caller asks for more, and the most it may ask for.
/// Each check builds a table twice. Tables past the limit are listed as not checked.
const DEFAULT_MAX_TABLES: usize = 50;
const MAX_TABLES_LIMIT: usize = 500;

#[derive(Debug, Default, Deserialize)]
pub struct CheckInput {
    #[serde(default)]
    pub max_tables: Option<usize>,
}

fn snapshot_of(v: &Value, fqn: &str) -> Option<i64> {
    v.get(fqn).and_then(|s| {
        s.as_i64()
            .or_else(|| s.as_str().and_then(|x| x.parse().ok()))
    })
}

fn notice_view(a: &iceage_storage::db::AlertRecord) -> Value {
    json!({
        "notice_id": a.id,
        "fqn": a.asset_fqn,
        "status": a.status,
        "impact": a.details_json["impact"],
        "holds": a.details_json["holds"],
        "reason": a.details_json["summary"],
        "created_at": a.created_at,
    })
}

pub async fn check_downstream_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    body: Option<Json<CheckInput>>,
) -> ApiResult<Json<Value>> {
    user.require(Role::Engineer, "pr.check_downstream")?;
    let input = body.map(|b| b.0).unwrap_or_default();
    let max_tables = input.max_tables.unwrap_or(DEFAULT_MAX_TABLES);
    if max_tables == 0 || max_tables > MAX_TABLES_LIMIT {
        return Err(IceAgeError::InvalidInput(format!(
            "max_tables must be 1 to {MAX_TABLES_LIMIT}"
        ))
        .into());
    }
    let pr = state
        .db
        .get_pull_request(&id)?
        .ok_or_else(|| IceAgeError::NotFound(format!("PR {id}")))?;
    if !iceage_core::pr_rules::is_open_status(&pr.status) {
        return Err(IceAgeError::Conflict(format!(
            "PR #{} is {}: only an open PR is checked before merge",
            pr.number, pr.status
        ))
        .into());
    }
    let targets: Vec<String> = pr
        .targets_json
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let all_deps = direct_dependents(&pr.blast_radius_json, &targets);
    if all_deps.is_empty() {
        return Ok(Json(json!({
            "pr_number": pr.number,
            "dependents": [],
            "notices": [],
            "not_checked": [],
            "summary": "No table in this catalog reads the PR's targets.",
        })));
    }
    let (deps, rest_deps) = all_deps.split_at(all_deps.len().min(max_tables));
    let not_checked: Vec<Value> = rest_deps
        .iter()
        .map(|(_, d)| json!({"fqn": d, "why": format!("past max_tables ({max_tables})")}))
        .collect();

    let cat = state.catalog_record(&pr.catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let keyring = state.keyring()?;
    let ctx = CicdContext {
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

    let mut dependents = Vec::new();
    let mut notices = Vec::new();
    for (target, dep) in deps {
        let Some(head) = snapshot_of(&pr.head_snapshots_json, target) else {
            dependents.push(
                json!({"fqn": dep, "upstream_table": target, "impact": Impact::Unclear,
                "reason": "The PR has no snapshot of this upstream table.", "notice_id": null}),
            );
            continue;
        };
        // Every alias of the dependent that reads one of the PR's targets is pinned to the PR.
        let (canary, canary_error) = match rest.load_table_fqn(dep).await {
            Err(e) => (None, Some(format!("cannot load the table: {e}"))),
            Ok(loaded) => {
                let main = loaded.metadata.current_snapshot().map(|s| s.snapshot_id);
                match find_code(&router, &loaded.metadata, main).await {
                    Ok(Ok(code)) => {
                        let manifest = Bundle::unpack(&code.payload).and_then(|b| b.manifest());
                        match manifest {
                            Err(e) => (None, Some(format!("cannot read its code: {e}"))),
                            Ok(m) => {
                                let mut pins = BTreeMap::new();
                                for t in &targets {
                                    if let Some(h) = snapshot_of(&pr.head_snapshots_json, t) {
                                        for a in aliases_reading(&m.inputs, t) {
                                            pins.insert(a, h);
                                        }
                                    }
                                }
                                match iceage_cicd::canary::run_canary(
                                    &ctx,
                                    dep,
                                    &pins,
                                    &BTreeMap::new(),
                                )
                                .await
                                {
                                    Ok(mut c) => {
                                        c.build_error = c.build_error.map(|e| redact_secrets(&e));
                                        c.control_error =
                                            c.control_error.map(|e| redact_secrets(&e));
                                        (Some(c), None)
                                    }
                                    Err(e) => (None, Some(e.to_string())),
                                }
                            }
                        }
                    }
                    Ok(Err(r)) => (None, Some(r.message())),
                    Err(e) => (None, Some(e.to_string())),
                }
            }
        };
        let canary_error = canary_error.map(|e| redact_secrets(&e));
        // A table that could not be checked is unclear, and unclear holds: stale rather than wrong.
        let impact = canary.as_ref().map_or(Impact::Unclear, impact_of);
        let reason = canary_reason(canary.as_ref(), canary_error.as_deref());
        if impact == Impact::None {
            dependents.push(
                json!({"fqn": dep, "upstream_table": target, "impact": impact,
                "reason": reason, "notice_id": null}),
            );
            continue;
        }
        let canary_summary = canary.as_ref().map(|c| {
            json!({
                "ok": c.ok(),
                "build_error": c.build_error,
                "row_diff": c.row_diff.as_ref().map(|r| json!({
                    "base_rows": r.base_rows, "head_rows": r.head_rows,
                    "rows_differ": r.diff.symmetric_diff_count,
                })),
                "columns_used": c.columns_used,
            })
        });
        let alert = state.alerts.emit(NewAlert {
            severity: if impact == Impact::Breaks {
                AlertSeverity::Critical
            } else {
                AlertSeverity::Warning
            },
            category: AlertCategory::UpstreamChange,
            catalog_id: Some(cat.id.clone()),
            asset_fqn: Some(dep.clone()),
            title: format!("Upstream PR #{} will affect {}", pr.number, dep),
            message: reason.clone(),
            details_json: json!({
                "upstream": {
                    "instance": "this",
                    "table": target,
                    "pr": pr.number,
                    "pr_id": pr.id,
                    "snapshot_id": head.to_string(),
                },
                "holds": true,
                "summary": reason,
                "impact": impact,
                "canary": canary_summary,
                "canary_error": canary_error,
                "reported_by": CHECK_REPORTER,
                "requested_by": user.subject(),
            }),
        })?;
        // Checking the same PR again replaces the older notice about this table: otherwise the old
        // one would keep holding the table after this one's fix merged.
        let mut superseded = Vec::new();
        for old in state
            .db
            .list_unresolved_alerts_for(AlertCategory::UpstreamChange.as_str(), dep)?
        {
            if old.id != alert.id
                && old.catalog_id.as_deref() == Some(cat.id.as_str())
                && old.details_json["upstream"]["pr_id"].as_str() == Some(pr.id.as_str())
                && state.alerts.resolve_alert(&old.id).unwrap_or(false)
            {
                superseded.push(old.id);
            }
        }
        notices.push(json!({"fqn": dep, "notice_id": alert.id, "impact": impact,
            "superseded": superseded}));
        dependents.push(
            json!({"fqn": dep, "upstream_table": target, "impact": impact,
            "reason": reason, "notice_id": alert.id}),
        );
    }

    let affected = notices.len();
    Ok(Json(json!({
        "pr_number": pr.number,
        "dependents": dependents,
        "notices": notices,
        "not_checked": not_checked,
        "summary": format!(
            "{} of {} downstream tables checked; {} affected{}.",
            deps.len(),
            all_deps.len(),
            affected,
            if not_checked.is_empty() { "" } else { "; the rest were not checked" }
        ),
    })))
}

/// The unresolved notices an earlier check of this PR raised.
pub async fn get_downstream_notices_handler(
    State(state): State<AppState>,
    _user: AuthenticatedUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let pr = state
        .db
        .get_pull_request(&id)?
        .ok_or_else(|| IceAgeError::NotFound(format!("PR {id}")))?;
    let notices: Vec<Value> = state
        .db
        .list_unresolved_alerts_in(AlertCategory::UpstreamChange.as_str(), &pr.catalog_id)?
        .iter()
        .filter(|a| a.details_json["upstream"]["pr_id"].as_str() == Some(pr.id.as_str()))
        .map(notice_view)
        .collect();
    Ok(Json(json!({"pr_number": pr.number, "notices": notices})))
}
