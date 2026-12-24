//! Watch an upstream Iceberg table from its metadata alone, and keep a pin consumers can read.
//!
//! The table may live in another team's catalog and bucket. The watcher reads the catalog's table
//! metadata, manifest lists and manifests: never a data file, so a storage credential limited to
//! the table's `metadata/` prefix is enough. For every new snapshot it writes one verdict:
//!
//! * **Facts** are certain from the metadata: a used column renamed, dropped or narrowed (by
//!   field id, F1); live rows removed by an overwrite or delete (F2); history rewound (F3); a
//!   duplicate key proven by pigeonhole on the key's bounds (F4); a value outside a declared range
//!   or a new string outside the known domain (F5); a compaction that changed the row count (F6);
//!   the pinned snapshot expired (F8).
//! * **Signals** are statistical: volume outside 0.5-1.5x the median append (S1), a column's
//!   scale moved more than 5x (S2), nulls up more than 20 points (S3).
//! * **Blind spots**: a used column with no bounds (F7), or history that expired unjudged.
//!
//! Any fact, signal or blind spot holds the pin. Only a human can accept a held snapshot; an
//! agent token cannot (`watch.accept` is in the guard's agent-forbidden list). The rules were
//! measured in experiment E2 (`experiments/meta/RESULTS.md`): 12 of 14 harmful changes held, the
//! 2 misses were a new currency inside the known string bounds and a rounding change. The E2
//! "new numeric extreme past 2x" rule caused all 3 false alarms there, so here a numeric extreme
//! holds only when it leaves a range the consumer declared; otherwise it is info.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use iceage_cicd::alerts::{AlertCategory, AlertEngine, AlertSeverity, NewAlert};
pub use iceage_core::watch_rules::*;
use iceage_core::{IceAgeError, Result};
use iceage_storage::db::StateDb;
use iceage_storage::iceberg::{IcebergRestClient, IcebergSchema, Snapshot, TableMetadata};
use iceage_storage::manifest_stats::{read_live_files, read_snapshot_changes, FileStats};
use iceage_storage::routes::StorageRouter;
use iceage_storage::watch_store::{
    WatchVerdictRecord, WatchViewRecord, WatchedTableRecord, WATCH_HELD, WATCH_PAUSED,
    WATCH_WATCHING,
};

/// Most snapshots judged in one check; the rest wait for the next one.
pub const MAX_JUDGED_PER_CHECK: usize = 100;
/// Append snapshots whose `added-records` seed the volume baseline at registration.
const BOOTSTRAP_APPENDS: usize = 10;

/// The rules' view of an Iceberg schema: its top-level fields.
pub fn fields_of(schema: &IcebergSchema) -> Vec<WatchField> {
    schema
        .fields
        .iter()
        .map(|f| WatchField {
            id: f.id,
            name: f.name.clone(),
            field_type: f.field_type.clone(),
        })
        .collect()
}

/// Snapshot ids as strings in JSON: they exceed 2^53 and the API is read from JavaScript.
mod opt_id {
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &Option<i64>, s: S) -> Result<S::Ok, S::Error> {
        iceage_storage::db::snapshot_id_str::serialize(v, s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
        iceage_storage::db::snapshot_id_str::deserialize(d)
    }
}

/// Decode a manifest entry's statistics with the snapshot's schema.
pub fn file_profile(f: &FileStats, schema: &IcebergSchema) -> FileProfile {
    let mut cols = BTreeMap::new();
    for field in &schema.fields {
        if primitive_type_name(&field.field_type).is_none() {
            continue;
        }
        let id = field.id;
        cols.insert(
            id,
            ColumnProfile {
                lower: f
                    .lower_bounds
                    .get(&id)
                    .and_then(|b| decode_bound(&field.field_type, b)),
                upper: f
                    .upper_bounds
                    .get(&id)
                    .and_then(|b| decode_bound(&field.field_type, b)),
                nulls: f.null_counts.get(&id).copied(),
                values: f.value_counts.get(&id).copied(),
            },
        );
    }
    FileProfile {
        records: f.record_count,
        cols,
    }
}

// ---- checking a watched table ------------------------------------------------------------------

pub struct WatchContext<'a> {
    pub db: Arc<StateDb>,
    pub rest: &'a IcebergRestClient,
    pub router: &'a StorageRouter,
    pub alerts: &'a AlertEngine,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerdictSummary {
    #[serde(with = "opt_id")]
    pub snapshot_id: Option<i64>,
    pub operation: Option<String>,
    pub decision: String,
    pub findings: Findings,
    pub manifest_bytes: i64,
    pub judge_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckReport {
    pub watch_id: String,
    pub table_fqn: String,
    pub status: String,
    #[serde(with = "opt_id")]
    pub pinned_snapshot_id: Option<i64>,
    #[serde(with = "opt_id")]
    pub current_snapshot_id: Option<i64>,
    pub judged: Vec<VerdictSummary>,
    /// Snapshots left for the next check (more than [`MAX_JUDGED_PER_CHECK`] were new).
    pub remaining: usize,
    pub bootstrapped: bool,
}

fn total_records(s: &Snapshot) -> Option<i64> {
    s.summary
        .additional_properties
        .get("total-records")
        .and_then(|v| v.parse().ok())
}

/// The ancestry of `head`, oldest first, and whether it reaches a root (false when a parent has
/// expired out of the metadata).
fn ancestry<'m>(md: &'m TableMetadata, head: &'m Snapshot) -> (Vec<&'m Snapshot>, bool) {
    let mut chain = vec![head];
    let mut complete = true;
    let mut cur = head;
    while let Some(pid) = cur.parent_snapshot_id {
        match md.snapshot_by_id(pid) {
            Some(p) => {
                chain.push(p);
                cur = p;
            }
            None => {
                complete = false;
                break;
            }
        }
    }
    chain.reverse();
    (chain, complete)
}

fn schema_for<'m>(md: &'m TableMetadata, s: &Snapshot) -> Result<&'m IcebergSchema> {
    md.snapshot_schema(s.snapshot_id)
        .ok_or_else(|| IceAgeError::Iceberg("table metadata has no schema".into()))
}

/// Register a table to watch. The registering engineer vouches for the current snapshot: it
/// becomes the pin, and the baseline is read from its live files (metadata only).
pub async fn register_watch(
    ctx: &WatchContext<'_>,
    catalog_id: &str,
    table_fqn: &str,
    contract_json: Value,
    created_by: &str,
) -> Result<WatchedTableRecord> {
    let contract = WatchContract::parse(&contract_json)?;
    let loaded = ctx.rest.load_table_fqn(table_fqn).await?;
    let md = &loaded.metadata;
    let schema = md
        .current_schema()
        .ok_or_else(|| IceAgeError::InvalidInput("the table has no schema".into()))?;
    let mut state = WatchState::init(&contract, &fields_of(schema))?;
    let current = md.current_snapshot();
    if let Some(cur) = current {
        bootstrap(ctx, md, cur, &mut state).await?;
    }
    let now = Utc::now().to_rfc3339();
    let rec = WatchedTableRecord {
        id: StateDb::new_id(),
        catalog_id: catalog_id.into(),
        table_fqn: table_fqn.into(),
        contract_json: serde_json::to_value(&contract).unwrap_or(contract_json),
        status: WATCH_WATCHING.into(),
        pinned_snapshot_id: current.map(|s| s.snapshot_id),
        last_seen_snapshot_id: current.map(|s| s.snapshot_id),
        table_uuid: Some(md.table_uuid.clone()),
        state_json: serde_json::to_value(&state).unwrap_or_default(),
        created_by: created_by.into(),
        created_at: now.clone(),
        updated_at: now,
        last_checked_at: None,
        last_error: None,
    };
    if ctx
        .db
        .list_watched_tables()?
        .iter()
        .any(|w| w.catalog_id == catalog_id && w.table_fqn == table_fqn)
    {
        return Err(IceAgeError::Conflict(format!(
            "{table_fqn} in catalog {catalog_id} is already watched"
        )));
    }
    ctx.db.upsert_watched_table(&rec)?;
    Ok(rec)
}

/// Seed the baseline from the current snapshot's live files and the recent appends' summaries.
async fn bootstrap(
    ctx: &WatchContext<'_>,
    md: &TableMetadata,
    cur: &Snapshot,
    state: &mut WatchState,
) -> Result<()> {
    let schema = schema_for(md, cur)?;
    let live = read_live_files(ctx.router, cur).await?;
    let profile = SnapshotProfile {
        operation: Some("bootstrap".into()),
        appended: true,
        files: live.iter().map(|f| file_profile(f, schema)).collect(),
        deleted_files: 0,
        deleted_rows: 0,
    };
    state.absorb(&fields_of(schema), &profile);
    let (chain, _) = ancestry(md, cur);
    let mut appends: Vec<i64> = chain
        .iter()
        .rev()
        .filter(|s| s.summary.operation.as_deref() == Some("append"))
        .filter_map(|s| {
            s.summary
                .additional_properties
                .get("added-records")
                .and_then(|v| v.parse().ok())
        })
        .take(BOOTSTRAP_APPENDS)
        .collect();
    appends.reverse();
    state.base_added_records = appends;
    state.last_current = Some(cur.snapshot_id);
    state.last_current_seq = Some(cur.sequence_number);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn verdict_record(
    watch_id: &str,
    snapshot_id: i64,
    parent: Option<i64>,
    op: Option<String>,
    committed_at_ms: i64,
    findings: &Findings,
    profile: &SnapshotProfile,
    manifest_bytes: i64,
    judge_ms: i64,
) -> WatchVerdictRecord {
    WatchVerdictRecord {
        id: StateDb::new_id(),
        watch_id: watch_id.into(),
        snapshot_id,
        parent_snapshot_id: parent,
        operation: op,
        committed_at_ms,
        decision: if findings.holds() {
            DECISION_HOLD
        } else {
            DECISION_ADVANCE
        }
        .into(),
        findings_json: serde_json::to_value(findings).unwrap_or_default(),
        profile_json: serde_json::to_value(profile).unwrap_or_default(),
        manifest_bytes,
        judge_ms,
        created_at: Utc::now().to_rfc3339(),
        accepted_by: None,
        accepted_at: None,
    }
}

async fn alert_hold(
    ctx: &WatchContext<'_>,
    w: &WatchedTableRecord,
    v: &WatchVerdictRecord,
    f: &Findings,
) {
    let severity = if f.facts.is_empty() {
        AlertSeverity::Warning
    } else {
        AlertSeverity::Critical
    };
    let headline = f
        .first()
        .map(|x| format!("{}: {}", x.rule, x.what))
        .unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    for (kind, items) in [
        ("fact", &f.facts),
        ("signal", &f.signals),
        ("blind", &f.blind),
    ] {
        for x in items {
            lines.push(format!("{kind} {}: {}", x.rule, x.what));
        }
    }
    let alert = NewAlert {
        severity,
        category: AlertCategory::UpstreamDrift,
        catalog_id: Some(w.catalog_id.clone()),
        asset_fqn: Some(w.table_fqn.clone()),
        title: format!(
            "Upstream {} held at snapshot {}: {headline}",
            w.table_fqn, v.snapshot_id
        ),
        message: format!(
            "The pin stays at {}. A human must accept a newer snapshot.\n{}",
            w.pinned_snapshot_id
                .map(|p| p.to_string())
                .unwrap_or_else(|| "none".into()),
            lines.join("\n")
        ),
        details_json: json!({
            "watch_id": w.id,
            "snapshot_id": v.snapshot_id.to_string(),
            "pinned_snapshot_id": w.pinned_snapshot_id.map(|p| p.to_string()),
            "findings": f,
        }),
    }
    .with_dedup_key(format!("watch:{}:{}", w.id, v.snapshot_id));
    if let Err(e) = ctx.alerts.emit_and_deliver_dedup(alert).await {
        tracing::warn!(watch = %w.id, "could not emit upstream drift alert: {e}");
    }
}

/// One check, accept or delete of a watch at a time in this server: each reads the record, works
/// for a while, and writes it back, so two at once would undo each other (a check could move the
/// pin past a hold an accept just recorded). The state database has one server.
pub async fn lock_watch(
    ctx: &WatchContext<'_>,
    watch_id: &str,
) -> iceage_cicd::table_lock::TableGuard {
    iceage_cicd::table_lock::lock_tables(ctx.rest.base_url(), &[format!("watch:{watch_id}")]).await
}

/// Check a watched table: judge every new snapshot, move the pin on a pass, hold it otherwise.
pub async fn check_watch(ctx: &WatchContext<'_>, watch_id: &str) -> Result<CheckReport> {
    let _guard = lock_watch(ctx, watch_id).await;
    let mut w = ctx
        .db
        .get_watched_table(watch_id)?
        .ok_or_else(|| IceAgeError::NotFound(format!("watched table {watch_id}")))?;
    let result = check_inner(ctx, &mut w).await;
    let now = Utc::now().to_rfc3339();
    w.last_checked_at = Some(now.clone());
    w.updated_at = now;
    w.last_error = result
        .as_ref()
        .err()
        .map(|e| iceage_core::security::redact_secrets(&e.to_string()));
    ctx.db.upsert_watched_table(&w)?;
    result
}

async fn check_inner(ctx: &WatchContext<'_>, w: &mut WatchedTableRecord) -> Result<CheckReport> {
    let contract = WatchContract::parse(&w.contract_json)?;
    let loaded = ctx.rest.load_table_fqn(&w.table_fqn).await?;
    let md = &loaded.metadata;
    let mut state: WatchState = serde_json::from_value(w.state_json.clone()).unwrap_or_default();
    let mut judged = Vec::new();
    let mut bootstrapped = false;

    // The table was dropped and created again under the same name: a different table.
    if w.table_uuid.as_deref().is_some_and(|u| u != md.table_uuid) {
        let schema = md
            .current_schema()
            .ok_or_else(|| IceAgeError::Iceberg("table metadata has no schema".into()))?;
        let f = Findings {
            facts: vec![finding(
                "F3",
                format!(
                    "the table was replaced: uuid {} -> {}; the old pin no longer exists",
                    w.table_uuid.clone().unwrap_or_default(),
                    md.table_uuid
                ),
                None,
            )],
            ..Default::default()
        };
        let sid = md.current_snapshot().map(|s| s.snapshot_id).unwrap_or(-1);
        let v = verdict_record(
            &w.id,
            sid,
            None,
            Some("table-replaced".into()),
            md.last_updated_ms,
            &f,
            &SnapshotProfile::default(),
            0,
            0,
        );
        ctx.db.insert_watch_verdict(&v)?;
        w.status = WATCH_HELD.into();
        alert_hold(ctx, w, &v, &f).await;
        judged.push(summary_of(&v, &f));
        state = WatchState::init(&contract, &fields_of(schema))?;
        state.last_current = md.current_snapshot().map(|s| s.snapshot_id);
        state.last_current_seq = md.current_snapshot().map(|s| s.sequence_number);
        w.table_uuid = Some(md.table_uuid.clone());
    } else if w.table_uuid.is_none() {
        w.table_uuid = Some(md.table_uuid.clone());
    }

    let Some(current) = md.current_snapshot() else {
        w.state_json = serde_json::to_value(&state).unwrap_or_default();
        return Ok(report(w, None, judged, 0, bootstrapped));
    };
    // Registered before the table had a snapshot, and the first one arrived: judge from it.
    if state.accepted.is_empty() {
        let schema = schema_for(md, current)?;
        state = WatchState::init(&contract, &fields_of(schema))?;
        bootstrapped = true;
    }

    let (chain, complete) = ancestry(md, current);
    let pos = state
        .last_current
        .and_then(|lc| chain.iter().position(|s| s.snapshot_id == lc));
    if let (Some(lc), None) = (state.last_current, pos) {
        let rewound = complete
            || state
                .last_current_seq
                .is_some_and(|q| current.sequence_number <= q);
        let f = if rewound {
            Findings {
                facts: vec![finding(
                    "F3",
                    format!(
                        "current snapshot {} is not a descendant of the last current {lc}: \
                         history was rewound",
                        current.snapshot_id
                    ),
                    None,
                )],
                ..Default::default()
            }
        } else {
            Findings {
                blind: vec![finding(
                    "F3",
                    format!(
                        "snapshots between {lc} and {} expired before they were judged",
                        current.snapshot_id
                    ),
                    None,
                )],
                ..Default::default()
            }
        };
        if !ctx.db.has_watch_verdict(&w.id, current.snapshot_id)? || rewound {
            let v = verdict_record(
                &w.id,
                current.snapshot_id,
                current.parent_snapshot_id,
                Some(if rewound { "ref-moved" } else { "history-gap" }.into()),
                current.timestamp_ms,
                &f,
                &SnapshotProfile::default(),
                0,
                0,
            );
            ctx.db.insert_watch_verdict(&v)?;
            w.status = WATCH_HELD.into();
            alert_hold(ctx, w, &v, &f).await;
            judged.push(summary_of(&v, &f));
        }
    }

    let start = pos.map(|p| p + 1).unwrap_or(0);
    // After a rewind, only snapshots newer than anything seen are new: the ancestors were seen
    // (or vouched for at registration) already.
    let seen_seq = state.last_current_seq.filter(|q| *q > 0 && pos.is_none());
    let mut todo = Vec::new();
    for s in &chain[start..] {
        if seen_seq.is_some_and(|q| s.sequence_number <= q) {
            continue;
        }
        if !ctx
            .db
            .has_watch_verdict_at(&w.id, s.snapshot_id, s.timestamp_ms)?
        {
            todo.push(*s);
        }
    }
    let remaining = todo.len().saturating_sub(MAX_JUDGED_PER_CHECK);
    todo.truncate(MAX_JUDGED_PER_CHECK);

    for s in &todo {
        let t0 = Instant::now();
        let schema = schema_for(md, s)?;
        let fields = fields_of(schema);
        let changes = read_snapshot_changes(ctx.router, s).await?;
        let added: Vec<FileProfile> = changes
            .added
            .iter()
            .map(|f| file_profile(f, schema))
            .collect();
        let deleted_rows: i64 = changes.deleted.iter().map(|f| f.record_count).sum();
        let op = s.summary.operation.clone();
        let parent_total = s
            .parent_snapshot_id
            .and_then(|p| md.snapshot_by_id(p))
            .and_then(total_records);
        let input = SnapshotInput {
            operation: op.as_deref(),
            total_records: total_records(s),
            parent_total_records: parent_total,
            schema: &fields,
            added: added.clone(),
            deleted_files: changes.deleted.len(),
            deleted_rows,
            removed: changes
                .deleted
                .iter()
                .map(|f| file_profile(f, schema))
                .collect(),
            added_delete_files: changes.added_delete_files,
            unattributed_entries: changes.unattributed_entries,
        };
        let f = judge(&state, &contract, &input);
        let profile = SnapshotProfile {
            operation: op.clone(),
            // Same reading as the judge: new data files count, whatever the label says.
            appended: op.as_deref() != Some("replace") && !added.is_empty(),
            files: added,
            deleted_files: changes.deleted.len(),
            deleted_rows,
        };
        let v = verdict_record(
            &w.id,
            s.snapshot_id,
            s.parent_snapshot_id,
            op,
            s.timestamp_ms,
            &f,
            &profile,
            changes.manifest_bytes as i64,
            t0.elapsed().as_millis() as i64,
        );
        ctx.db.insert_watch_verdict(&v)?;
        if f.holds() {
            w.status = WATCH_HELD.into();
            alert_hold(ctx, w, &v, &f).await;
        } else {
            state.absorb(&fields, &profile);
            if w.status == WATCH_WATCHING {
                w.pinned_snapshot_id = Some(s.snapshot_id);
            }
        }
        judged.push(summary_of(&v, &f));
        state.last_current = Some(s.snapshot_id);
        state.last_current_seq = state.last_current_seq.max(Some(s.sequence_number));
    }
    if remaining == 0 {
        state.last_current = Some(current.snapshot_id);
        // The highest sequence number seen; a rewind does not lower it.
        state.last_current_seq = state.last_current_seq.max(Some(current.sequence_number));
    }

    // F8: the pin the consumers read has expired out of the producer's metadata.
    if let Some(pin) = w.pinned_snapshot_id {
        if md.snapshot_by_id(pin).is_none() && state.pin_expired_reported != Some(pin) {
            let f = Findings {
                facts: vec![finding(
                    "F8",
                    format!(
                        "the pinned snapshot {pin} expired from the producer's table: reads at \
                         the pin now fail. Accept a newer snapshot, or ask the producer to keep \
                         snapshots longer"
                    ),
                    None,
                )],
                ..Default::default()
            };
            let v = verdict_record(
                &w.id,
                pin,
                None,
                Some("pin-expired".into()),
                md.last_updated_ms,
                &f,
                &SnapshotProfile::default(),
                0,
                0,
            );
            ctx.db.insert_watch_verdict(&v)?;
            w.status = WATCH_HELD.into();
            alert_hold(ctx, w, &v, &f).await;
            judged.push(summary_of(&v, &f));
            state.pin_expired_reported = Some(pin);
        }
    }

    w.last_seen_snapshot_id = Some(current.snapshot_id);
    w.state_json = serde_json::to_value(&state).unwrap_or_default();
    Ok(report(
        w,
        Some(current.snapshot_id),
        judged,
        remaining,
        bootstrapped,
    ))
}

fn summary_of(v: &WatchVerdictRecord, f: &Findings) -> VerdictSummary {
    VerdictSummary {
        snapshot_id: Some(v.snapshot_id),
        operation: v.operation.clone(),
        decision: v.decision.clone(),
        findings: f.clone(),
        manifest_bytes: v.manifest_bytes,
        judge_ms: v.judge_ms,
    }
}

fn report(
    w: &WatchedTableRecord,
    current: Option<i64>,
    judged: Vec<VerdictSummary>,
    remaining: usize,
    bootstrapped: bool,
) -> CheckReport {
    CheckReport {
        watch_id: w.id.clone(),
        table_fqn: w.table_fqn.clone(),
        status: w.status.clone(),
        pinned_snapshot_id: w.pinned_snapshot_id,
        current_snapshot_id: current,
        judged,
        remaining,
        bootstrapped,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcceptReport {
    pub watch_id: String,
    #[serde(with = "opt_id")]
    pub pinned_snapshot_id: Option<i64>,
    pub accepted_verdicts: usize,
    pub absorbed_snapshots: usize,
    pub status: String,
}

/// A human accepts a named snapshot: the pin moves to it, the held verdicts up to it are marked
/// accepted and their statistics join the baseline. The snapshot must have been judged, and so
/// must every snapshot between the pin and it: a person accepts what they were shown, never a
/// snapshot nobody judged. Holds on later snapshots stay, so the watch stays held. Agent tokens
/// are refused this route by the guard.
pub async fn accept_watch(
    ctx: &WatchContext<'_>,
    watch_id: &str,
    snapshot_id: Option<i64>,
    accepted_by: &str,
) -> Result<AcceptReport> {
    let target_id = snapshot_id.ok_or_else(|| {
        IceAgeError::InvalidInput(
            "name the snapshot to accept (snapshot_id): a person accepts a snapshot that was \
             judged, not whatever is current"
                .into(),
        )
    })?;
    let _guard = lock_watch(ctx, watch_id).await;
    let mut w = ctx
        .db
        .get_watched_table(watch_id)?
        .ok_or_else(|| IceAgeError::NotFound(format!("watched table {watch_id}")))?;
    let loaded = ctx.rest.load_table_fqn(&w.table_fqn).await?;
    let md = &loaded.metadata;
    let current = md
        .current_snapshot()
        .ok_or_else(|| IceAgeError::InvalidInput("the table has no snapshot to accept".into()))?;
    let (chain, _) = ancestry(md, current);
    let Some(tpos) = chain.iter().position(|s| s.snapshot_id == target_id) else {
        return Err(IceAgeError::InvalidInput(format!(
            "snapshot {target_id} is not in the current history of {}",
            w.table_fqn
        )));
    };
    let target = chain[tpos];
    // Everything from the pin up to the target was judged (when the pin is not in the history,
    // after a rewind, the target itself).
    let from = w
        .pinned_snapshot_id
        .and_then(|p| chain.iter().position(|s| s.snapshot_id == p))
        .map_or(tpos, |p| p + 1);
    for s in chain.iter().take(tpos + 1).skip(from) {
        if !ctx
            .db
            .has_watch_verdict_at(&w.id, s.snapshot_id, s.timestamp_ms)?
        {
            return Err(IceAgeError::Conflict(format!(
                "snapshot {} has not been judged yet: run a check, read its verdict, then accept",
                s.snapshot_id
            )));
        }
    }
    let mut state: WatchState = serde_json::from_value(w.state_json.clone()).unwrap_or_default();
    let verdicts = ctx.db.list_open_watch_holds(&w.id)?;
    let mut accept_ids = Vec::new();
    let mut absorbed = 0;
    for s in &chain[..=tpos] {
        let held: Vec<&WatchVerdictRecord> = verdicts
            .iter()
            .filter(|v| {
                v.snapshot_id == s.snapshot_id
                    && v.decision == DECISION_HOLD
                    && v.accepted_by.is_none()
            })
            .collect();
        if held.is_empty() {
            continue;
        }
        accept_ids.push(s.snapshot_id);
        if let Some(v) = held.iter().find(|v| v.profile_json.get("files").is_some()) {
            if let Ok(p) = serde_json::from_value::<SnapshotProfile>(v.profile_json.clone()) {
                if p.appended {
                    state.absorb(&fields_of(schema_for(md, s)?), &p);
                    if let Ok(f) = serde_json::from_value::<Findings>(v.findings_json.clone()) {
                        state.rebase(&p, &f);
                    }
                    absorbed += 1;
                }
            }
        }
    }
    // The pin-expired and table-replaced verdicts are keyed by snapshots outside the chain.
    for v in &verdicts {
        if v.decision == DECISION_HOLD
            && v.accepted_by.is_none()
            && matches!(
                v.operation.as_deref(),
                Some("pin-expired" | "table-replaced")
            )
        {
            accept_ids.push(v.snapshot_id);
        }
    }
    let schema = schema_for(md, target)?;
    state.absorb(&fields_of(schema), &SnapshotProfile::default());
    let n = ctx
        .db
        .accept_watch_verdicts(&w.id, &accept_ids, accepted_by)?;
    w.pinned_snapshot_id = Some(target_id);
    // A hold on a later snapshot still holds: accepting one snapshot does not accept the next.
    let later_hold = ctx
        .db
        .list_open_watch_holds(&w.id)?
        .iter()
        .any(|v| v.decision == DECISION_HOLD && v.accepted_by.is_none());
    w.status = if w.status == WATCH_PAUSED {
        WATCH_PAUSED.into()
    } else if later_hold {
        WATCH_HELD.into()
    } else {
        WATCH_WATCHING.into()
    };
    w.state_json = serde_json::to_value(&state).unwrap_or_default();
    w.updated_at = Utc::now().to_rfc3339();
    ctx.db.upsert_watched_table(&w)?;
    Ok(AcceptReport {
        watch_id: w.id,
        pinned_snapshot_id: w.pinned_snapshot_id,
        accepted_verdicts: n,
        absorbed_snapshots: absorbed,
        status: w.status,
    })
}

/// The table card for a watched table (see [`iceage_core::watch_rules::build_card`]).
pub fn card_for(w: &WatchedTableRecord, verdicts: &[WatchVerdictRecord]) -> Value {
    let subject = CardSubject {
        table_fqn: &w.table_fqn,
        catalog_id: &w.catalog_id,
        table_uuid: w.table_uuid.as_deref(),
        status: &w.status,
        pinned_snapshot_id: w.pinned_snapshot_id,
        last_seen_snapshot_id: w.last_seen_snapshot_id,
        contract_json: &w.contract_json,
        state_json: &w.state_json,
        last_checked_at: w.last_checked_at.as_deref(),
        last_error: w.last_error.as_deref(),
    };
    let vs: Vec<CardVerdict> = verdicts
        .iter()
        .map(|v| CardVerdict {
            snapshot_id: v.snapshot_id,
            operation: v.operation.as_deref(),
            committed_at_ms: v.committed_at_ms,
            decision: &v.decision,
            findings_json: &v.findings_json,
            accepted_by: v.accepted_by.as_deref(),
        })
        .collect();
    build_card(&subject, &vs)
}

// ---------------------------------------------------------------------------------------------
// Pinned views: an Iceberg view, in a catalog this instance manages, that reads the watched
// table at its pin. Readers of the view (people, BI, other views) never see a held snapshot.
// ---------------------------------------------------------------------------------------------

/// `source_ref` is spliced into view SQL, so it must be a plain dotted name: 2 to 4 parts, each
/// a letter or `_` followed by letters, digits or `_`.
pub fn validate_source_ref(source_ref: &str) -> Result<()> {
    let parts: Vec<&str> = source_ref.split('.').collect();
    let ok_part = |p: &str| {
        let mut c = p.chars();
        matches!(c.next(), Some(f) if f.is_ascii_alphabetic() || f == '_')
            && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    };
    if !(2..=4).contains(&parts.len()) || !parts.iter().all(|p| ok_part(p)) {
        return Err(IceAgeError::InvalidInput(format!(
            "source_ref {source_ref:?} must be a dotted name such as partner.sales.payments \
             (2 to 4 parts of letters, digits and _)"
        )));
    }
    Ok(())
}

/// A schema's fields as (id, name, required, type), for comparing schemas across JSON forms.
fn schema_shape(fields: &Value) -> Vec<(i64, String, bool, String)> {
    fields
        .as_array()
        .map(|fs| {
            fs.iter()
                .map(|f| {
                    (
                        f["id"].as_i64().unwrap_or(-1),
                        f["name"].as_str().unwrap_or_default().to_string(),
                        f["required"].as_bool().unwrap_or(false),
                        f["type"].to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The SQL of a pinned view. Spark and Sail both read `VERSION AS OF <snapshot id>`.
pub fn pinned_view_sql(source_ref: &str, pin: i64) -> String {
    format!("SELECT * FROM {source_ref} VERSION AS OF {pin}")
}

/// Create the view, or add a version that reads `pin`, in one atomic commit. The new schema
/// is the schema of the pinned snapshot, so a column the producer adds after the pin does not
/// appear in the view until the pin moves to it.
pub async fn publish_view(
    view_rest: &IcebergRestClient,
    watched_md: &TableMetadata,
    w: &WatchedTableRecord,
    v: &WatchViewRecord,
    pin: i64,
) -> Result<()> {
    validate_source_ref(&v.source_ref)?;
    let snap = watched_md.snapshot_by_id(pin).ok_or_else(|| {
        IceAgeError::Iceberg(format!(
            "pinned snapshot {pin} is not in {}'s metadata (expired?)",
            w.table_fqn
        ))
    })?;
    let mut schema = schema_for(watched_md, snap)?.clone();
    let (ns, name) = iceage_storage::iceberg::TableIdent::parse(&v.view_fqn)?;
    let sql = pinned_view_sql(&v.source_ref, pin);
    let now_ms = Utc::now().timestamp_millis();
    let ns_parts: Vec<&str> = ns.split('.').collect();
    let props = json!({
        "iceage.watch_id": w.id,
        "iceage.watched_catalog": w.catalog_id,
        "iceage.watched_table": w.table_fqn,
        "iceage.pinned_snapshot_id": pin.to_string(),
        "comment": format!(
            "Reads {} at snapshot {pin}, the pin of an IceAge watch. It moves only when a \
             snapshot passes the watch or a person accepts one.",
            w.table_fqn
        ),
    });
    let representation = json!([{ "type": "sql", "sql": sql, "dialect": "spark" }]);
    // The publish time makes every pin move its own view version, so the view's version log is
    // the history of the pin (an identical version would be merged into the old one).
    let summary = json!({
        "engine-name": "iceage",
        "iceage.pinned_snapshot_id": pin.to_string(),
        "iceage.published_ms": now_ms.to_string(),
    });
    match view_rest.load_view(&ns, &name).await {
        Err(IceAgeError::NotFound(_)) => {
            if let Err(e) = view_rest.create_namespace(&ns, BTreeMap::new()).await {
                if !matches!(e, IceAgeError::Conflict(_)) {
                    tracing::debug!("create namespace {ns} for a pinned view: {e}");
                }
            }
            schema.schema_id = 0;
            let body = json!({
                "name": name,
                "schema": schema,
                "view-version": {
                    "version-id": 1,
                    "timestamp-ms": now_ms,
                    "schema-id": 0,
                    "summary": summary,
                    "representations": representation,
                    "default-namespace": ns_parts,
                },
                "properties": props,
            });
            view_rest.create_view(&ns, &body).await?;
        }
        Err(e) => return Err(e),
        Ok(loaded) => {
            let md = &loaded["metadata"];
            let uuid = md["view-uuid"].as_str().unwrap_or_default().to_string();
            if md["properties"]["iceage.watch_id"].as_str() != Some(w.id.as_str()) {
                return Err(IceAgeError::Conflict(format!(
                    "view {} exists and was not published by this watch; IceAge will not \
                     replace it",
                    v.view_fqn
                )));
            }
            let next_version = md["versions"]
                .as_array()
                .map(|vs| vs.iter().filter_map(|x| x["version-id"].as_i64()).max())
                .unwrap_or_default()
                .unwrap_or(0)
                + 1;
            // A catalog keeps one copy of identical schemas, so reuse a matching one by id and
            // add the schema only when it is new.
            let existing = md["schemas"].as_array().cloned().unwrap_or_default();
            let wanted = schema_shape(&serde_json::to_value(&schema.fields)?);
            let same = existing
                .iter()
                .find(|x| schema_shape(&x["fields"]) == wanted)
                .and_then(|x| x["schema-id"].as_i64());
            let mut updates = Vec::new();
            let schema_ref = match same {
                Some(id) => id,
                None => {
                    let next = existing
                        .iter()
                        .filter_map(|x| x["schema-id"].as_i64())
                        .max()
                        .unwrap_or(-1)
                        + 1;
                    schema.schema_id = next as i32;
                    updates.push(json!({ "action": "add-schema", "schema": schema }));
                    -1
                }
            };
            updates.push(json!({ "action": "add-view-version", "view-version": {
                "version-id": next_version,
                "timestamp-ms": now_ms,
                "schema-id": schema_ref,
                "summary": summary,
                "representations": representation,
                "default-namespace": ns_parts,
            }}));
            updates.push(json!({ "action": "set-current-view-version", "view-version-id": -1 }));
            updates.push(json!({ "action": "set-properties", "updates": props }));
            let body = json!({
                "requirements": [{ "type": "assert-view-uuid", "uuid": uuid }],
                "updates": updates,
            });
            view_rest.commit_view(&ns, &name, &body).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod view_tests {
    use super::*;

    #[test]
    fn source_refs_are_plain_dotted_names() {
        assert!(validate_source_ref("partner.sales.payments").is_ok());
        assert!(validate_source_ref("sales.payments").is_ok());
        assert!(validate_source_ref("payments").is_err());
        assert!(validate_source_ref("a.b; DROP TABLE x").is_err());
        assert!(validate_source_ref("a.`b`").is_err());
        assert!(validate_source_ref("a.b.c.d.e").is_err());
        assert_eq!(
            pinned_view_sql("partner.sales.payments", 42),
            "SELECT * FROM partner.sales.payments VERSION AS OF 42"
        );
    }
}
