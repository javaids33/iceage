//! Storage for the experimental agents: every call to the model provider the admin chose is
//! recorded here, with its tokens, so spend can be shown and capped per day.

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use iceage_core::Result;

use crate::db::{map_sql, StateDb};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRunRecord {
    pub id: String,
    /// The job: `explain_hold` or `coordinate_downstream`.
    pub job: String,
    pub skill_id: String,
    pub skill_version: String,
    /// What the run was about: `watched_table` or `pull_request`.
    pub subject_kind: String,
    pub subject_id: String,
    pub provider: String,
    pub model: String,
    /// `ok`, `error`, or `skipped` (nothing needed the model).
    pub status: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub duration_ms: i64,
    /// Hash of what was sent, so the same question is not paid for twice.
    pub input_sha256: String,
    pub output_json: serde_json::Value,
    pub error: Option<String>,
    pub created_by: String,
    pub created_at: String,
}

pub(crate) fn migrate(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS agent_runs (
            id TEXT PRIMARY KEY,
            job TEXT NOT NULL,
            skill_id TEXT NOT NULL,
            skill_version TEXT NOT NULL,
            subject_kind TEXT NOT NULL,
            subject_id TEXT NOT NULL,
            provider TEXT NOT NULL,
            model TEXT NOT NULL,
            status TEXT NOT NULL,
            input_tokens INTEGER NOT NULL DEFAULT 0,
            output_tokens INTEGER NOT NULL DEFAULT 0,
            duration_ms INTEGER NOT NULL DEFAULT 0,
            input_sha256 TEXT NOT NULL,
            output_json TEXT NOT NULL,
            error TEXT,
            created_by TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS agent_runs_by_subject
            ON agent_runs (subject_kind, subject_id, created_at);
        CREATE INDEX IF NOT EXISTS agent_runs_by_time ON agent_runs (created_at);
        ",
    )
    .map_err(map_sql)?;
    Ok(())
}

const RUN_COLS: &str = "id, job, skill_id, skill_version, subject_kind, subject_id, provider, \
    model, status, input_tokens, output_tokens, duration_ms, input_sha256, output_json, error, \
    created_by, created_at";

fn run_from_row(r: &rusqlite::Row) -> rusqlite::Result<AgentRunRecord> {
    Ok(AgentRunRecord {
        id: r.get(0)?,
        job: r.get(1)?,
        skill_id: r.get(2)?,
        skill_version: r.get(3)?,
        subject_kind: r.get(4)?,
        subject_id: r.get(5)?,
        provider: r.get(6)?,
        model: r.get(7)?,
        status: r.get(8)?,
        input_tokens: r.get(9)?,
        output_tokens: r.get(10)?,
        duration_ms: r.get(11)?,
        input_sha256: r.get(12)?,
        output_json: serde_json::from_str(&r.get::<_, String>(13)?).unwrap_or_default(),
        error: r.get(14)?,
        created_by: r.get(15)?,
        created_at: r.get(16)?,
    })
}

impl StateDb {
    pub fn insert_agent_run(&self, run: &AgentRunRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            &format!(
                "INSERT INTO agent_runs ({RUN_COLS}) VALUES \
                 (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)"
            ),
            params![
                run.id,
                run.job,
                run.skill_id,
                run.skill_version,
                run.subject_kind,
                run.subject_id,
                run.provider,
                run.model,
                run.status,
                run.input_tokens,
                run.output_tokens,
                run.duration_ms,
                run.input_sha256,
                run.output_json.to_string(),
                run.error,
                run.created_by,
                run.created_at,
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    /// Write a run's final status, duration, output and error. Its tokens were counted when it
    /// was inserted and are not changed.
    pub fn finish_agent_run(&self, run: &AgentRunRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE agent_runs SET status = ?2, duration_ms = ?3, output_json = ?4, error = ?5 \
             WHERE id = ?1",
            params![
                run.id,
                run.status,
                run.duration_ms,
                run.output_json.to_string(),
                run.error
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    /// Most recent runs first.
    pub fn list_agent_runs(&self, limit: usize) -> Result<Vec<AgentRunRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {RUN_COLS} FROM agent_runs ORDER BY created_at DESC LIMIT ?1"
            ))
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![limit.clamp(1, 500) as i64], run_from_row)
            .map_err(map_sql)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_sql)?;
        Ok(rows)
    }

    /// The last successful run of `job` on this subject that was sent exactly `input_sha256`.
    pub fn find_agent_run(
        &self,
        job: &str,
        subject_kind: &str,
        subject_id: &str,
        input_sha256: &str,
    ) -> Result<Option<AgentRunRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            &format!(
                "SELECT {RUN_COLS} FROM agent_runs WHERE job = ?1 AND subject_kind = ?2 \
                 AND subject_id = ?3 AND input_sha256 = ?4 AND status = 'ok' \
                 ORDER BY created_at DESC LIMIT 1"
            ),
            params![job, subject_kind, subject_id, input_sha256],
            run_from_row,
        )
        .optional()
        .map_err(map_sql)
    }

    /// The latest run of any status on this subject.
    pub fn latest_agent_run(
        &self,
        job: &str,
        subject_kind: &str,
        subject_id: &str,
    ) -> Result<Option<AgentRunRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            &format!(
                "SELECT {RUN_COLS} FROM agent_runs WHERE job = ?1 AND subject_kind = ?2 \
                 AND subject_id = ?3 ORDER BY created_at DESC LIMIT 1"
            ),
            params![job, subject_kind, subject_id],
            run_from_row,
        )
        .optional()
        .map_err(map_sql)
    }

    /// Input plus output tokens spent since midnight UTC.
    pub fn agent_tokens_today(&self) -> Result<i64> {
        let since = Utc::now()
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .map(|d| d.and_utc().to_rfc3339())
            .unwrap_or_default();
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT COALESCE(SUM(input_tokens + output_tokens), 0) FROM agent_runs \
             WHERE created_at >= ?1",
            params![since],
            |r| r.get(0),
        )
        .map_err(map_sql)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(id: &str, sha: &str, status: &str, tokens: i64) -> AgentRunRecord {
        AgentRunRecord {
            id: id.into(),
            job: "explain_hold".into(),
            skill_id: "explain-hold".into(),
            skill_version: "1.0.0".into(),
            subject_kind: "watched_table".into(),
            subject_id: "w1".into(),
            provider: "openai_compatible".into(),
            model: "m".into(),
            status: status.into(),
            input_tokens: tokens,
            output_tokens: 1,
            duration_ms: 5,
            input_sha256: sha.into(),
            output_json: serde_json::json!({"ok": true}),
            error: None,
            created_by: "alice".into(),
            created_at: Utc::now().to_rfc3339(),
        }
    }

    #[test]
    fn runs_are_found_by_input_and_counted_for_today() {
        let db = StateDb::open_in_memory().unwrap();
        db.insert_agent_run(&run("a", "h1", "ok", 100)).unwrap();
        db.insert_agent_run(&run("b", "h2", "error", 10)).unwrap();
        assert_eq!(
            db.find_agent_run("explain_hold", "watched_table", "w1", "h1")
                .unwrap()
                .map(|r| r.id),
            Some("a".to_string())
        );
        // A failed run is never served as an answer.
        assert!(db
            .find_agent_run("explain_hold", "watched_table", "w1", "h2")
            .unwrap()
            .is_none());
        assert_eq!(db.agent_tokens_today().unwrap(), 112);
        assert_eq!(db.list_agent_runs(10).unwrap().len(), 2);
    }
}
