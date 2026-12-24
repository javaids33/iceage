//! Storage for watched upstream tables: tables in someone else's catalog that this instance
//! judges from Iceberg metadata alone, and the pin it advances for its consumers.

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use iceage_core::Result;

use crate::db::{map_sql, StateDb};

/// Snapshot ids as JSON strings (they exceed 2^53), read from a string or a number.
mod i64_str {
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &i64, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&v.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
        crate::db::snapshot_id_str::deserialize(d)?
            .ok_or_else(|| serde::de::Error::custom("missing snapshot id"))
    }
}

pub const WATCH_WATCHING: &str = "watching";
pub const WATCH_HELD: &str = "held";
pub const WATCH_PAUSED: &str = "paused";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchedTableRecord {
    pub id: String,
    pub catalog_id: String,
    pub table_fqn: String,
    /// What the consumer reads: used columns, key, declared ranges and values.
    pub contract_json: serde_json::Value,
    /// `watching`, `held` (a verdict held the pin; a human must accept) or `paused`.
    pub status: String,
    /// The snapshot consumers should read. It only moves on a passing verdict or a human accept.
    #[serde(with = "crate::db::snapshot_id_str", default)]
    pub pinned_snapshot_id: Option<i64>,
    #[serde(with = "crate::db::snapshot_id_str", default)]
    pub last_seen_snapshot_id: Option<i64>,
    pub table_uuid: Option<String>,
    /// The watcher's own memory: accepted schema, learned bounds, volume baseline.
    pub state_json: serde_json::Value,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub last_checked_at: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchVerdictRecord {
    pub id: String,
    pub watch_id: String,
    #[serde(with = "i64_str")]
    pub snapshot_id: i64,
    #[serde(with = "crate::db::snapshot_id_str", default)]
    pub parent_snapshot_id: Option<i64>,
    pub operation: Option<String>,
    pub committed_at_ms: i64,
    /// `ADVANCE` or `HOLD`.
    pub decision: String,
    /// Facts, signals, blind spots, info and notes, as the rules wrote them.
    pub findings_json: serde_json::Value,
    /// The snapshot's added-file statistics, kept so a human accept can absorb them.
    pub profile_json: serde_json::Value,
    pub manifest_bytes: i64,
    pub judge_ms: i64,
    pub created_at: String,
    pub accepted_by: Option<String>,
    pub accepted_at: Option<String>,
}

/// An Iceberg view, in a catalog this instance manages, that reads a watched table at its pin:
/// `SELECT * FROM <source_ref> VERSION AS OF <pin>`. IceAge re-points it only when the pin
/// moves, so readers of the view never see a snapshot the watch holds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchViewRecord {
    pub id: String,
    pub watch_id: String,
    /// The catalog the view is written to. Never a watch-only catalog.
    pub catalog_id: String,
    pub view_fqn: String,
    /// How the reading engine names the watched table, for example `partner.sales.payments`.
    pub source_ref: String,
    /// The pin the view reads now; `None` until it is first published.
    #[serde(with = "crate::db::snapshot_id_str", default)]
    pub published_snapshot_id: Option<i64>,
    pub published_at: Option<String>,
    pub last_error: Option<String>,
    pub created_by: String,
    pub created_at: String,
}

pub(crate) fn migrate(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS watched_tables (
            id TEXT PRIMARY KEY,
            catalog_id TEXT NOT NULL,
            table_fqn TEXT NOT NULL,
            contract_json TEXT NOT NULL,
            status TEXT NOT NULL,
            pinned_snapshot_id INTEGER,
            last_seen_snapshot_id INTEGER,
            table_uuid TEXT,
            state_json TEXT NOT NULL,
            created_by TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            last_checked_at TEXT,
            last_error TEXT,
            UNIQUE (catalog_id, table_fqn)
        );
        CREATE TABLE IF NOT EXISTS watch_verdicts (
            id TEXT PRIMARY KEY,
            watch_id TEXT NOT NULL,
            snapshot_id INTEGER NOT NULL,
            parent_snapshot_id INTEGER,
            operation TEXT,
            committed_at_ms INTEGER NOT NULL,
            decision TEXT NOT NULL,
            findings_json TEXT NOT NULL,
            profile_json TEXT NOT NULL,
            manifest_bytes INTEGER NOT NULL DEFAULT 0,
            judge_ms INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            accepted_by TEXT,
            accepted_at TEXT
        );
        CREATE INDEX IF NOT EXISTS watch_verdicts_by_watch ON watch_verdicts (watch_id, created_at);
        CREATE TABLE IF NOT EXISTS watch_views (
            id TEXT PRIMARY KEY,
            watch_id TEXT NOT NULL,
            catalog_id TEXT NOT NULL,
            view_fqn TEXT NOT NULL,
            source_ref TEXT NOT NULL,
            published_snapshot_id INTEGER,
            published_at TEXT,
            last_error TEXT,
            created_by TEXT NOT NULL,
            created_at TEXT NOT NULL,
            UNIQUE (catalog_id, view_fqn)
        );
        ",
    )
    .map_err(map_sql)?;
    Ok(())
}

const WATCH_COLS: &str = "id, catalog_id, table_fqn, contract_json, status, pinned_snapshot_id, \
    last_seen_snapshot_id, table_uuid, state_json, created_by, created_at, updated_at, \
    last_checked_at, last_error";

fn watch_from_row(r: &rusqlite::Row) -> rusqlite::Result<WatchedTableRecord> {
    Ok(WatchedTableRecord {
        id: r.get(0)?,
        catalog_id: r.get(1)?,
        table_fqn: r.get(2)?,
        contract_json: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
        status: r.get(4)?,
        pinned_snapshot_id: r.get(5)?,
        last_seen_snapshot_id: r.get(6)?,
        table_uuid: r.get(7)?,
        state_json: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
        created_by: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
        last_checked_at: r.get(12)?,
        last_error: r.get(13)?,
    })
}

const VERDICT_COLS: &str = "id, watch_id, snapshot_id, parent_snapshot_id, operation, \
    committed_at_ms, decision, findings_json, profile_json, manifest_bytes, judge_ms, created_at, \
    accepted_by, accepted_at";

fn verdict_from_row(r: &rusqlite::Row) -> rusqlite::Result<WatchVerdictRecord> {
    Ok(WatchVerdictRecord {
        id: r.get(0)?,
        watch_id: r.get(1)?,
        snapshot_id: r.get(2)?,
        parent_snapshot_id: r.get(3)?,
        operation: r.get(4)?,
        committed_at_ms: r.get(5)?,
        decision: r.get(6)?,
        findings_json: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
        profile_json: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
        manifest_bytes: r.get(9)?,
        judge_ms: r.get(10)?,
        created_at: r.get(11)?,
        accepted_by: r.get(12)?,
        accepted_at: r.get(13)?,
    })
}

const VIEW_COLS: &str = "id, watch_id, catalog_id, view_fqn, source_ref, published_snapshot_id, \
    published_at, last_error, created_by, created_at";

fn view_from_row(r: &rusqlite::Row) -> rusqlite::Result<WatchViewRecord> {
    Ok(WatchViewRecord {
        id: r.get(0)?,
        watch_id: r.get(1)?,
        catalog_id: r.get(2)?,
        view_fqn: r.get(3)?,
        source_ref: r.get(4)?,
        published_snapshot_id: r.get(5)?,
        published_at: r.get(6)?,
        last_error: r.get(7)?,
        created_by: r.get(8)?,
        created_at: r.get(9)?,
    })
}

fn watch_only_key(catalog_id: &str) -> String {
    format!("catalog_watch_only:{catalog_id}")
}

impl StateDb {
    pub fn upsert_watched_table(&self, w: &WatchedTableRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            &format!(
                "INSERT INTO watched_tables ({WATCH_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
                 ON CONFLICT(id) DO UPDATE SET contract_json = excluded.contract_json,
                   status = excluded.status, pinned_snapshot_id = excluded.pinned_snapshot_id,
                   last_seen_snapshot_id = excluded.last_seen_snapshot_id,
                   table_uuid = excluded.table_uuid, state_json = excluded.state_json,
                   updated_at = excluded.updated_at, last_checked_at = excluded.last_checked_at,
                   last_error = excluded.last_error"
            ),
            params![
                w.id,
                w.catalog_id,
                w.table_fqn,
                w.contract_json.to_string(),
                w.status,
                w.pinned_snapshot_id,
                w.last_seen_snapshot_id,
                w.table_uuid,
                w.state_json.to_string(),
                w.created_by,
                w.created_at,
                w.updated_at,
                w.last_checked_at,
                w.last_error
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn list_watched_tables(&self) -> Result<Vec<WatchedTableRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {WATCH_COLS} FROM watched_tables ORDER BY catalog_id, table_fqn"
            ))
            .map_err(map_sql)?;
        let rows = stmt.query_map([], watch_from_row).map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    pub fn get_watched_table(&self, id: &str) -> Result<Option<WatchedTableRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            &format!("SELECT {WATCH_COLS} FROM watched_tables WHERE id = ?1"),
            params![id],
            watch_from_row,
        )
        .optional()
        .map_err(map_sql)
    }

    /// Deletes the watch, its verdicts and its view records. The Iceberg views themselves are
    /// left in place, still reading the last pin.
    pub fn delete_watched_table(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM watch_verdicts WHERE watch_id = ?1",
            params![id],
        )
        .map_err(map_sql)?;
        conn.execute("DELETE FROM watch_views WHERE watch_id = ?1", params![id])
            .map_err(map_sql)?;
        let n = conn
            .execute("DELETE FROM watched_tables WHERE id = ?1", params![id])
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    pub fn insert_watch_verdict(&self, v: &WatchVerdictRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            &format!(
                "INSERT INTO watch_verdicts ({VERDICT_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)"
            ),
            params![
                v.id,
                v.watch_id,
                v.snapshot_id,
                v.parent_snapshot_id,
                v.operation,
                v.committed_at_ms,
                v.decision,
                v.findings_json.to_string(),
                v.profile_json.to_string(),
                v.manifest_bytes,
                v.judge_ms,
                v.created_at,
                v.accepted_by,
                v.accepted_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    /// Verdicts for one watched table, newest first.
    pub fn list_watch_verdicts(
        &self,
        watch_id: &str,
        limit: usize,
    ) -> Result<Vec<WatchVerdictRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {VERDICT_COLS} FROM watch_verdicts WHERE watch_id = ?1
                 ORDER BY created_at DESC, rowid DESC LIMIT ?2"
            ))
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![watch_id, limit as i64], verdict_from_row)
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    /// Every HOLD verdict nobody has accepted yet, oldest first, with no row limit: a hold must
    /// never fall off the end of a page.
    pub fn list_open_watch_holds(&self, watch_id: &str) -> Result<Vec<WatchVerdictRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {VERDICT_COLS} FROM watch_verdicts
                 WHERE watch_id = ?1 AND decision = 'HOLD' AND accepted_by IS NULL
                 ORDER BY created_at ASC, rowid ASC"
            ))
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![watch_id], verdict_from_row)
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    pub fn has_watch_verdict(&self, watch_id: &str, snapshot_id: i64) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM watch_verdicts WHERE watch_id = ?1 AND snapshot_id = ?2",
                params![watch_id, snapshot_id],
                |r| r.get(0),
            )
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    /// Whether this snapshot, as committed at `committed_at_ms`, was judged. A snapshot id that
    /// comes back with another commit time is a different snapshot (an id can be reused after the
    /// first one expired) and is judged again.
    pub fn has_watch_verdict_at(
        &self,
        watch_id: &str,
        snapshot_id: i64,
        committed_at_ms: i64,
    ) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM watch_verdicts WHERE watch_id = ?1 AND snapshot_id = ?2 \
                 AND committed_at_ms = ?3",
                params![watch_id, snapshot_id, committed_at_ms],
                |r| r.get(0),
            )
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    /// Record that a human accepted the held verdicts of a watched table, up to and including
    /// `through_snapshot_id` in commit order.
    pub fn accept_watch_verdicts(
        &self,
        watch_id: &str,
        snapshot_ids: &[i64],
        accepted_by: &str,
    ) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let now = Utc::now().to_rfc3339();
        let mut n = 0;
        for sid in snapshot_ids {
            n += conn
                .execute(
                    "UPDATE watch_verdicts SET accepted_by = ?1, accepted_at = ?2
                     WHERE watch_id = ?3 AND snapshot_id = ?4 AND decision = 'HOLD'
                       AND accepted_by IS NULL",
                    params![accepted_by, now, watch_id, sid],
                )
                .map_err(map_sql)?;
        }
        Ok(n)
    }

    /// A catalog registered only to be watched: IceAge does not schedule or score its tables.
    /// Insert or replace a pinned-view record. A view name already used by another watch in
    /// the same catalog is a conflict.
    pub fn upsert_watch_view(&self, v: &WatchViewRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let taken: Option<String> = conn
            .query_row(
                "SELECT id FROM watch_views WHERE catalog_id = ?1 AND view_fqn = ?2 AND id <> ?3",
                params![v.catalog_id, v.view_fqn, v.id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql)?;
        if taken.is_some() {
            return Err(iceage_core::IceAgeError::Conflict(format!(
                "view {} in catalog {} is already published by a watch",
                v.view_fqn, v.catalog_id
            )));
        }
        conn.execute(
            &format!(
                "INSERT OR REPLACE INTO watch_views ({VIEW_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)"
            ),
            params![
                v.id,
                v.watch_id,
                v.catalog_id,
                v.view_fqn,
                v.source_ref,
                v.published_snapshot_id,
                v.published_at,
                v.last_error,
                v.created_by,
                v.created_at
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    pub fn list_watch_views(&self, watch_id: &str) -> Result<Vec<WatchViewRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn
            .prepare(&format!(
                "SELECT {VIEW_COLS} FROM watch_views WHERE watch_id = ?1 ORDER BY created_at"
            ))
            .map_err(map_sql)?;
        let rows = st
            .query_map(params![watch_id], view_from_row)
            .map_err(map_sql)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(map_sql)
    }

    pub fn get_watch_view(&self, id: &str) -> Result<Option<WatchViewRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            &format!("SELECT {VIEW_COLS} FROM watch_views WHERE id = ?1"),
            params![id],
            view_from_row,
        )
        .optional()
        .map_err(map_sql)
    }

    pub fn delete_watch_view(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute("DELETE FROM watch_views WHERE id = ?1", params![id])
            .map_err(map_sql)?;
        Ok(n > 0)
    }

    /// `ns.table` -> pin, for the watched tables of `catalog_id` that have a pin. Builds in that
    /// catalog read these snapshots instead of `main`.
    pub fn watch_input_pins(
        &self,
        catalog_id: &str,
    ) -> Result<std::collections::BTreeMap<String, i64>> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn
            .prepare(
                "SELECT table_fqn, pinned_snapshot_id FROM watched_tables \
                 WHERE catalog_id = ?1 AND pinned_snapshot_id IS NOT NULL",
            )
            .map_err(map_sql)?;
        let rows = st
            .query_map(params![catalog_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(map_sql)?;
        rows.collect::<rusqlite::Result<_>>().map_err(map_sql)
    }

    pub fn set_catalog_watch_only(&self, catalog_id: &str, watch_only: bool) -> Result<()> {
        if watch_only {
            self.put_kv(&watch_only_key(catalog_id), &serde_json::json!(true))
        } else {
            self.delete_kv(&watch_only_key(catalog_id)).map(|_| ())
        }
    }

    pub fn is_catalog_watch_only(&self, catalog_id: &str) -> Result<bool> {
        Ok(self
            .get_kv(&watch_only_key(catalog_id))?
            .and_then(|v| v.as_bool())
            .unwrap_or(false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watch(id: &str) -> WatchedTableRecord {
        let now = Utc::now().to_rfc3339();
        WatchedTableRecord {
            id: id.into(),
            catalog_id: "theirs".into(),
            table_fqn: "sales.payments".into(),
            contract_json: serde_json::json!({"used_columns": ["amount"]}),
            status: WATCH_WATCHING.into(),
            pinned_snapshot_id: Some(7),
            last_seen_snapshot_id: Some(7),
            table_uuid: Some("u".into()),
            state_json: serde_json::json!({}),
            created_by: "alice".into(),
            created_at: now.clone(),
            updated_at: now,
            last_checked_at: None,
            last_error: None,
        }
    }

    fn verdict(watch_id: &str, sid: i64, decision: &str) -> WatchVerdictRecord {
        WatchVerdictRecord {
            id: StateDb::new_id(),
            watch_id: watch_id.into(),
            snapshot_id: sid,
            parent_snapshot_id: Some(sid - 1),
            operation: Some("append".into()),
            committed_at_ms: 0,
            decision: decision.into(),
            findings_json: serde_json::json!({}),
            profile_json: serde_json::json!({}),
            manifest_bytes: 10,
            judge_ms: 1,
            created_at: Utc::now().to_rfc3339(),
            accepted_by: None,
            accepted_at: None,
        }
    }

    #[test]
    fn watched_tables_round_trip_and_accept_marks_only_held_verdicts() {
        let db = StateDb::open_in_memory().unwrap();
        let mut w = watch("w1");
        db.upsert_watched_table(&w).unwrap();
        w.status = WATCH_HELD.into();
        w.pinned_snapshot_id = Some(9);
        db.upsert_watched_table(&w).unwrap();
        let got = db.get_watched_table("w1").unwrap().unwrap();
        assert_eq!(got.status, WATCH_HELD);
        assert_eq!(got.pinned_snapshot_id, Some(9));
        assert_eq!(db.list_watched_tables().unwrap().len(), 1);

        db.insert_watch_verdict(&verdict("w1", 10, "ADVANCE"))
            .unwrap();
        db.insert_watch_verdict(&verdict("w1", 11, "HOLD")).unwrap();
        assert!(db.has_watch_verdict("w1", 11).unwrap());
        assert!(!db.has_watch_verdict("w1", 12).unwrap());
        assert_eq!(db.accept_watch_verdicts("w1", &[10, 11], "bob").unwrap(), 1);
        let vs = db.list_watch_verdicts("w1", 10).unwrap();
        assert_eq!(vs.len(), 2);
        let held = vs.iter().find(|v| v.snapshot_id == 11).unwrap();
        assert_eq!(held.accepted_by.as_deref(), Some("bob"));

        // Open holds are found however many verdicts came after them.
        db.insert_watch_verdict(&verdict("w1", 12, "HOLD")).unwrap();
        for sid in 13..40 {
            db.insert_watch_verdict(&verdict("w1", sid, "ADVANCE"))
                .unwrap();
        }
        let open: Vec<i64> = db
            .list_open_watch_holds("w1")
            .unwrap()
            .iter()
            .map(|v| v.snapshot_id)
            .collect();
        assert_eq!(open, [12], "the accepted hold on 11 is not open; 12 is");
        assert!(db
            .list_watch_verdicts("w1", 5)
            .unwrap()
            .iter()
            .all(|v| v.snapshot_id != 12));

        assert!(!db.is_catalog_watch_only("theirs").unwrap());
        db.set_catalog_watch_only("theirs", true).unwrap();
        assert!(db.is_catalog_watch_only("theirs").unwrap());
        db.set_catalog_watch_only("theirs", false).unwrap();
        assert!(!db.is_catalog_watch_only("theirs").unwrap());

        assert!(db.delete_watched_table("w1").unwrap());
        assert!(db.list_watch_verdicts("w1", 10).unwrap().is_empty());
    }

    #[test]
    fn views_and_input_pins_follow_the_watch() {
        let db = StateDb::open_in_memory().unwrap();
        db.upsert_watched_table(&watch("w1")).unwrap();
        let v = WatchViewRecord {
            id: "v1".into(),
            watch_id: "w1".into(),
            catalog_id: "ours".into(),
            view_fqn: "partner.payments_pinned".into(),
            source_ref: "partner.sales.payments".into(),
            published_snapshot_id: None,
            published_at: None,
            last_error: None,
            created_by: "alice".into(),
            created_at: Utc::now().to_rfc3339(),
        };
        db.upsert_watch_view(&v).unwrap();
        let mut other = v.clone();
        other.id = "v2".into();
        assert!(
            db.upsert_watch_view(&other).is_err(),
            "one view name per catalog"
        );
        let mut published = v.clone();
        published.published_snapshot_id = Some(7);
        db.upsert_watch_view(&published).unwrap();
        let got = db.list_watch_views("w1").unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].published_snapshot_id, Some(7));

        let pins = db.watch_input_pins("theirs").unwrap();
        assert_eq!(pins.get("sales.payments"), Some(&7));
        assert!(db.watch_input_pins("ours").unwrap().is_empty());

        assert!(db.delete_watched_table("w1").unwrap());
        assert!(db.list_watch_views("w1").unwrap().is_empty());
    }
}
