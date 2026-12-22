//! The catalog's history over time, for the playground's timeline ("tree") view.
//!
//! The Acme scenario seeds six weeks of simulated history. Every step of it runs through the
//! same engine a visitor uses: scheduled builds run the signed code on each table's `main`, and
//! the people in the story act through [`Playground::handle`], so RBAC, guardrails, refusals and
//! the audit chain all apply. Each step is also written to [`State::history`] as a
//! [`HistoryEvent`], which is what `GET /api/playground/history` returns.
//!
//! Events a visitor causes later (merging, reverting, a refused approval, ...) are read back from
//! the audit log, so the tree keeps growing as they play.

use std::collections::BTreeMap;

use chrono::DateTime;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use iceage_core::guardrails::is_review_pending;
use iceage_core::{IceAgeError, Result};

use crate::engine::*;
use crate::model::*;

/// Scheduled cron recorded in every Acme bundle (daily at 06:00 UTC).
pub const ACME_CRON: &str = "cron(0 6 * * ? *)";

/// Derived Acme tables in build order (inputs before the tables that read them).
pub const ACME_BUILD_ORDER: [&str; 8] = [
    "staging.orders_clean",
    "staging.customers_dedup",
    "marts.orders_revenue",
    "marts.customer_ltv",
    "marts.product_margin",
    "finance.monthly_revenue",
    "marketing.roas",
    "exec.kpi_daily",
];

/// One table touched by an event.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TableTouch {
    pub fqn: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_status: Option<String>,
}

/// One check and whether it passed. `pending` marks a guardrail that a review resolves (an
/// approval still to come), as opposed to a failure no review can fix.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CheckResult {
    pub name: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
}

/// One point on the timeline.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HistoryEvent {
    pub ts_ms: i64,
    /// `bootstrap`, `scheduled_build`, `pr_open`, `pr_update`, `approve`,
    /// `self_approval_refused`, `merge_refused`, `pr_merge`, `pr_closed`, `revert`,
    /// `hold_released`, `lts_cut`, `backport`, `tag`, `external_write`.
    pub kind: String,
    /// The branch (lane) the event happens on.
    pub lane: String,
    /// For edges: the lane the change came from (a PR branch for a merge, `main` for a branch
    /// cut or a backport).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_lane: Option<String>,
    /// Who did it: an identity's subject, or `scheduler` / `ingestion` / an external engine.
    pub actor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvers: Vec<String>,
    pub title: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<TableTouch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckResult>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// True for events read back from the audit log after the scenario was seeded (things the
    /// visitor did).
    #[serde(default)]
    pub live: bool,
}

/// Gate labels as `check_gates` names its failures, e.g. `not_null(net_revenue)`.
fn gate_labels(gates: &[Value]) -> Vec<String> {
    gates
        .iter()
        .filter_map(|g| {
            let check = g.get("check")?.as_str()?;
            Some(match check {
                "min_rows" => format!("min_rows({})", g.get("value")?.as_u64()?),
                _ => format!("{check}({})", g.get("column")?.as_str()?),
            })
        })
        .collect()
}

fn ts_ms(rfc3339: &str) -> i64 {
    DateTime::parse_from_rfc3339(rfc3339)
        .map(|d| d.timestamp_millis())
        .unwrap_or(0)
}

impl Playground {
    /// Append an event at the current clock.
    pub(crate) fn record(&mut self, mut ev: HistoryEvent) {
        if ev.ts_ms == 0 {
            ev.ts_ms = self.now().timestamp_millis();
        }
        self.state.history.push(ev);
    }

    /// A new event at the current clock.
    pub(crate) fn event(
        &self,
        kind: &str,
        lane: &str,
        actor: &str,
        title: impl Into<String>,
        detail: impl Into<String>,
    ) -> HistoryEvent {
        HistoryEvent {
            ts_ms: self.now().timestamp_millis(),
            kind: kind.into(),
            lane: lane.into(),
            actor: actor.into(),
            title: title.into(),
            detail: detail.into(),
            ..Default::default()
        }
    }

    /// Run one API call as `who`, the way the UI does, and require `expect` back.
    pub(crate) fn act(
        &mut self,
        who: &str,
        method: &str,
        path: &str,
        body: Value,
        expect: u16,
    ) -> Result<Value> {
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let res = self.handle(method, path, &body, &json!({ "subject": who }).to_string());
        if res.status != expect {
            return Err(IceAgeError::InvalidInput(format!(
                "scenario step {method} {path} as {who}: expected {expect}, got {} {}",
                res.status, res.body
            )));
        }
        Ok(res.body)
    }

    /// A table on `main` as an event shows it: code version, rows, snapshot and code status.
    pub(crate) fn main_touch(&self, fqn: &str) -> TableTouch {
        let mut t = TableTouch {
            fqn: fqn.to_string(),
            ..Default::default()
        };
        if let Some(snap) = self.state.tables.get(fqn).and_then(|t| t.main_snapshot()) {
            t.rows = Some(snap.rows.len() as i64);
            t.snapshot_id = Some(snap.snapshot_id.to_string());
            t.version = snap.summary.get(SUMMARY_VERSION).cloned();
            t.code_status = Some(self.snapshot_code_status(fqn, snap).to_string());
        }
        t
    }

    /// The tables, versions, rows and checks of a PR's branch build.
    fn pr_touch(&self, pr: &PullRequest) -> (Vec<TableTouch>, Vec<CheckResult>) {
        let mut tables = Vec::new();
        let mut checks = Vec::new();
        for t in &pr.targets {
            let head = pr.head_snapshots.get(t).copied();
            let snap = head.and_then(|h| self.state.tables.get(t).and_then(|tb| tb.snapshot(h)));
            tables.push(TableTouch {
                fqn: t.clone(),
                version: snap.and_then(|s| s.summary.get(SUMMARY_VERSION).cloned()),
                rows: pr.diff_summary.head_rows.get(t).copied(),
                snapshot_id: head.map(|h| h.to_string()),
                code_status: None,
            });
            let gates = snap
                .and_then(|s| s.code.as_ref())
                .and_then(|c| bundle_from_files(&c.files).ok())
                .and_then(|b| b.manifest().ok())
                .and_then(|m| m.resolved_outputs().ok())
                .map(|outs| {
                    outs.into_iter()
                        .filter(|o| &o.target == t)
                        .flat_map(|o| gate_labels(&o.gates))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            for g in gates {
                let failed = pr
                    .diff_summary
                    .gate_failures
                    .iter()
                    .any(|f| f == &format!("{t}: {g}"));
                checks.push(CheckResult {
                    name: g,
                    ok: !failed,
                    pending: false,
                });
            }
        }
        if let Some(report) = &pr.diff_summary.guardrails {
            for v in &report.violations {
                if v.rule == "require_gates_pass" {
                    continue;
                }
                checks.push(CheckResult {
                    name: format!("guardrail: {}", v.message),
                    ok: false,
                    pending: is_review_pending(v),
                });
            }
        }
        (tables, checks)
    }

    fn pr_by_number(&self, n: i64) -> Result<PullRequest> {
        self.state
            .prs
            .iter()
            .find(|p| p.number == n)
            .cloned()
            .ok_or_else(|| IceAgeError::NotFound(format!("PR #{n}")))
    }

    /// An event about PR `n`, filled from the PR as it stands now.
    pub(crate) fn pr_event(
        &self,
        kind: &str,
        n: i64,
        actor: &str,
        title: impl Into<String>,
        detail: impl Into<String>,
    ) -> Result<HistoryEvent> {
        let pr = self.pr_by_number(n)?;
        let (tables, checks) = self.pr_touch(&pr);
        let (lane, from_lane) = match kind {
            "pr_merge" => ("main".to_string(), Some(pr.branch_name.clone())),
            "pr_open" => (pr.branch_name.clone(), Some("main".to_string())),
            _ => (pr.branch_name.clone(), None),
        };
        let mut ev = self.event(kind, &lane, actor, title, detail);
        ev.from_lane = from_lane;
        ev.pr_number = Some(pr.number);
        ev.author = Some(pr.author.clone());
        ev.approvers = pr.approvals.iter().map(|a| a.approver.clone()).collect();
        ev.tables = tables;
        ev.checks = checks;
        if kind == "pr_merge" {
            ev.tables = pr.targets.iter().map(|t| self.main_touch(t)).collect();
        }
        Ok(ev)
    }

    /// Open a PR through `POST /api/prs` as `who` and record it. Returns the PR number.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn story_open_pr(
        &mut self,
        who: &str,
        branch: &str,
        target: &str,
        version: &str,
        sql: &str,
        inputs: &[(&str, &str)],
        gates: Vec<Value>,
        title: &str,
        description: &str,
        detail: &str,
    ) -> Result<i64> {
        let ins: BTreeMap<&str, &str> = inputs.iter().copied().collect();
        let body = self.act(
            who,
            "POST",
            "/api/prs",
            json!({
                "catalog_id": self.state.catalog.id,
                "title": title,
                "description": description,
                "targets": [target],
                "code": sql,
                "version": version,
                "kind": "sql",
                "inputs": ins,
                "gates": gates,
                "schedule": ACME_CRON,
                "branch_name": branch,
            }),
            200,
        )?;
        let n = body["number"].as_i64().unwrap_or(0);
        let pr = self.pr_by_number(n)?;
        let ev = self.pr_event(
            "pr_open",
            n,
            who,
            format!("PR #{n} opened: {title}"),
            format!(
                "{detail} IceAge built it on branch {branch}: {}.",
                pr.status
            ),
        )?;
        self.record(ev);
        Ok(n)
    }

    /// Approve PR `n` as `who` and record it.
    pub(crate) fn story_approve(&mut self, who: &str, n: i64, detail: &str) -> Result<()> {
        self.act(
            who,
            "POST",
            &format!("/api/prs/{n}/approve"),
            json!({}),
            200,
        )?;
        let pr = self.pr_by_number(n)?;
        let ev = self.pr_event(
            "approve",
            n,
            who,
            format!("{who} approved PR #{n}"),
            format!("{detail} Status: {}.", pr.status),
        )?;
        self.record(ev);
        Ok(())
    }

    /// Merge PR `n` as `who` and record it.
    pub(crate) fn story_merge(&mut self, who: &str, n: i64, detail: &str) -> Result<()> {
        self.act(
            who,
            "POST",
            &format!("/api/prs/{n}/merge"),
            Value::Null,
            200,
        )?;
        let pr = self.pr_by_number(n)?;
        let ev = self.pr_event(
            "pr_merge",
            n,
            who,
            format!("PR #{n} merged: {}", pr.title),
            format!(
                "Guardrails passed again at merge time, then main fast-forwarded to the PR's snapshot (rows and signed code together) and branch {} was dropped. {detail}",
                pr.branch_name
            ),
        )?;
        self.record(ev);
        Ok(())
    }

    /// Close (or reject) PR `n` as `who` with a reviewer's reason, and record it.
    pub(crate) fn story_close(
        &mut self,
        who: &str,
        n: i64,
        reason: &str,
        detail: &str,
    ) -> Result<()> {
        // Capture the branch build before closing drops the branch.
        let mut ev = self.pr_event("pr_closed", n, who, format!("{who} closed PR #{n}"), detail)?;
        self.act(
            who,
            "POST",
            &format!("/api/prs/{n}/close"),
            json!({"reject": true, "reason": reason}),
            200,
        )?;
        ev.ts_ms = self.now().timestamp_millis();
        ev.reason = Some(reason.to_string());
        self.record(ev);
        Ok(())
    }

    /// The scheduler's view of a table, with the product's rules: held tables are skipped, and
    /// the code is the signed bundle on `main`'s latest snapshot (walking back only through
    /// compaction `replace` snapshots). A snapshot written outside IceAge stops the walk: the
    /// product's `find_code` reports `UnmanagedWrite` and the scheduler skips the table.
    fn scheduler_code(&self, fqn: &str) -> std::result::Result<CodeAttachment, String> {
        let t = self
            .state
            .tables
            .get(fqn)
            .ok_or_else(|| format!("{fqn} does not exist"))?;
        if t.is_held() {
            return Err(format!("{fqn} skipped: on hold"));
        }
        let mut cur = t.ref_snapshot_id("main");
        while let Some(id) = cur {
            let s = t
                .snapshot(id)
                .ok_or_else(|| format!("{fqn}: snapshot {id} missing"))?;
            if let Some(c) = &s.code {
                if self.code_status(fqn, c) != "SIGNED_VERIFIED" {
                    return Err(format!(
                        "{fqn} skipped: code is not signed by a trusted key"
                    ));
                }
                return Ok(c.clone());
            }
            if s.summary.contains_key(SUMMARY_SHA) {
                return Err(format!("{fqn} skipped: code blob missing (STRIPPED_STATS)"));
            }
            if s.operation != "replace" {
                return Err(format!(
                    "{fqn} skipped: the latest snapshot on main was written outside IceAge (UNMANAGED_WRITE), so there is no signed code to run"
                ));
            }
            cur = s.parent_snapshot_id;
        }
        Err(format!("{fqn} skipped: no snapshots"))
    }

    /// One scheduler tick over `order`: rebuild each table on `main` from its own signed code,
    /// and record one `scheduled_build` event for the run.
    pub(crate) fn scheduled_run(&mut self, order: &[&str], raw_loaded: &[&str]) -> Result<()> {
        let start = self.now().timestamp_millis();
        let mut tables = Vec::new();
        let mut checks = Vec::new();
        let mut notes = Vec::new();
        if !raw_loaded.is_empty() {
            notes.push(format!(
                "Ingestion loaded {} before the run. Loaders write outside IceAge, so those snapshots have no code (UNMANAGED_WRITE), as raw tables always do.",
                raw_loaded.join(", ")
            ));
        }
        for (n, fqn) in order.iter().enumerate() {
            self.clock_ms = Some(start + n as i64 * 60_000);
            let code = match self.scheduler_code(fqn) {
                Ok(c) => c,
                Err(why) => {
                    notes.push(why);
                    continue;
                }
            };
            let signed = signed_only(&code.properties);
            let res = self.build_on_branch(&code.files, &signed, "main", None)?;
            let gates = bundle_from_files(&code.files)
                .and_then(|b| b.manifest())
                .and_then(|m| m.resolved_outputs())
                .map(|outs| {
                    outs.into_iter()
                        .flat_map(|o| gate_labels(&o.gates))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            for o in &res.outputs {
                tables.push(self.main_touch(&o.target));
                let ok = o.gate_failures.is_empty();
                checks.push(CheckResult {
                    name: format!("{}: {}", o.target, gates.join(", ")),
                    ok,
                    pending: false,
                });
            }
        }
        let built = tables.len();
        let passed = checks.iter().filter(|c| c.ok).count();
        let mut ev = HistoryEvent {
            ts_ms: start,
            kind: "scheduled_build".into(),
            lane: "main".into(),
            actor: "scheduler".into(),
            title: format!("Scheduled build: {built} tables rebuilt on main"),
            detail: format!(
                "The daily schedule ({ACME_CRON}) ran each table's own signed code on main, against the inputs' latest snapshots. {passed} of {built} builds passed every gate."
            ),
            ..Default::default()
        };
        ev.tables = tables;
        ev.checks = checks;
        ev.notes = notes;
        self.record(ev);
        Ok(())
    }

    // ------------------------------------------------------------------
    // GET /api/playground/history
    // ------------------------------------------------------------------

    /// Events read back from the audit log after the scenario was seeded.
    fn live_events(&self) -> Vec<HistoryEvent> {
        let mark = self.state.history_audit_mark.min(self.state.audit.len());
        let mut out = Vec::new();
        for e in &self.state.audit[mark..] {
            let ts = ts_ms(&e.ts);
            let pr = e
                .resource_id
                .as_deref()
                .and_then(|id| self.state.prs.iter().find(|p| p.id == id));
            let base = |kind: &str, lane: &str, title: String, detail: String| HistoryEvent {
                ts_ms: ts,
                kind: kind.into(),
                lane: lane.into(),
                actor: e.actor.clone(),
                title,
                detail,
                live: true,
                ..Default::default()
            };
            let reason = e.details_json["reason"].as_str().map(str::to_string);
            let ev = match (e.action.as_str(), e.outcome.as_str(), pr) {
                ("pr.open", "SUCCESS", Some(p)) => {
                    let mut ev = base(
                        "pr_open",
                        &p.branch_name,
                        format!("PR #{} opened: {}", p.number, p.title),
                        format!("You opened this PR on branch {}.", p.branch_name),
                    );
                    ev.from_lane = Some("main".into());
                    Some((ev, Some(p)))
                }
                ("pr.approve", "SUCCESS", Some(p)) => Some((
                    base(
                        "approve",
                        &p.branch_name,
                        format!("{} approved PR #{}", e.actor, p.number),
                        "An independent approval, recorded in the audit log.".into(),
                    ),
                    Some(p),
                )),
                ("pr.approve", "DENIED", Some(p)) => {
                    let self_approval = reason
                        .as_deref()
                        .is_some_and(|r| r.contains("self-approval forbidden"));
                    let mut ev = base(
                        if self_approval {
                            "self_approval_refused"
                        } else {
                            "merge_refused"
                        },
                        &p.branch_name,
                        if self_approval {
                            format!(
                                "{} tried to approve their own PR #{}: refused",
                                e.actor, p.number
                            )
                        } else {
                            format!("Approval of PR #{} refused", p.number)
                        },
                        "IceAge refused the approval and wrote the refusal to the audit log."
                            .into(),
                    );
                    ev.reason = reason.clone();
                    Some((ev, Some(p)))
                }
                ("pr.merge", "SUCCESS", Some(p)) => {
                    let mut ev = base(
                        "pr_merge",
                        "main",
                        format!("PR #{} merged: {}", p.number, p.title),
                        format!(
                            "main fast-forwarded to the PR's snapshot (rows and signed code together); branch {} was dropped.",
                            p.branch_name
                        ),
                    );
                    ev.from_lane = Some(p.branch_name.clone());
                    ev.tables = p.targets.iter().map(|t| self.main_touch(t)).collect();
                    Some((ev, Some(p)))
                }
                ("pr.merge", "DENIED", Some(p)) => {
                    let mut ev = base(
                        "merge_refused",
                        &p.branch_name,
                        format!("Merge of PR #{} refused", p.number),
                        "The merge was refused and the refusal was written to the audit log."
                            .into(),
                    );
                    ev.reason = reason.clone();
                    Some((ev, Some(p)))
                }
                ("pr.reject" | "pr.close", "SUCCESS", Some(p)) => Some((
                    base(
                        "pr_closed",
                        &p.branch_name,
                        format!("PR #{} closed", p.number),
                        "Closed without merging; its branch was dropped and main never saw it."
                            .into(),
                    ),
                    Some(p),
                )),
                ("pr.update_branch" | "pr.recheck", "SUCCESS", Some(p)) => Some((
                    base(
                        "pr_update",
                        &p.branch_name,
                        format!("PR #{} rebuilt on the current main", p.number),
                        format!(
                            "Status after the rebuild: {}.",
                            e.details_json["status"].as_str().unwrap_or("?")
                        ),
                    ),
                    Some(p),
                )),
                ("table.revert", "SUCCESS", _) => {
                    let fqn = e.resource_id.clone().unwrap_or_default();
                    let mut ev = base(
                        "revert",
                        "main",
                        format!("{fqn} reverted"),
                        "One commit moved main back to an earlier snapshot: its rows, signed code and schema together.".into(),
                    );
                    ev.reason = reason.clone();
                    ev.tables = vec![self.main_touch(&fqn)];
                    Some((ev, None))
                }
                ("channel.backport", "SUCCESS", _) => {
                    let ch = e
                        .resource_id
                        .as_deref()
                        .and_then(|id| self.state.channel_index(id))
                        .map(|i| &self.state.channels[i]);
                    ch.map(|c| {
                        let lane = c.iceberg_ref.clone().unwrap_or_else(|| "main".into());
                        let mut ev = base(
                            "backport",
                            &lane,
                            format!("Backport onto {} ({})", c.channel_name, c.target_fqn),
                            "Rows from the CURRENT channel, projected to the LTS column contract."
                                .into(),
                        );
                        ev.from_lane = Some("main".into());
                        (ev, None)
                    })
                }
                _ => None,
            };
            if let Some((mut ev, p)) = ev {
                if let Some(p) = p {
                    ev.pr_number = Some(p.number);
                    ev.author = Some(p.author.clone());
                    ev.approvers = p.approvals.iter().map(|a| a.approver.clone()).collect();
                    if ev.tables.is_empty() {
                        let (tables, checks) = self.pr_touch(p);
                        ev.tables = tables;
                        ev.checks = checks;
                    }
                }
                out.push(ev);
            }
        }
        out
    }

    /// `GET /api/playground/history`.
    pub fn history_dto(&self) -> Value {
        // Only a scenario with a seeded history (Acme) has a tree; the visitor's own steps join it.
        let mut events = self.state.history.clone();
        if !events.is_empty() {
            events.extend(self.live_events());
        }
        events.sort_by_key(|e| e.ts_ms);
        let start = events.first().map(|e| e.ts_ms);
        let end = events
            .last()
            .map(|e| e.ts_ms)
            .max(Some(self.now().timestamp_millis()));
        json!({
            "scenario": self.state.scenario,
            "simulated": true,
            "caption": "A simulated history: fictional people and data, but every step ran through the same IceAge rules this playground runs.",
            "start_ms": start,
            "end_ms": end,
            "people": self.state.identities,
            "lanes_note": "One lane per branch. PR branches start at main and end when the PR is merged or closed.",
            "events": events,
        })
    }
}
