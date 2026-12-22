//! Acme Corp's six weeks of simulated history before "today".
//!
//! Five people work on the same catalog: two data engineers on different teams (alice, Revenue;
//! ken, Growth), an analytics engineer (mei), the analytics lead who reviews and owns the KPI and
//! revenue tables (bob, Approver), and the platform engineer on call (dave, Admin). Every step
//! below is an API call made as that person through [`Playground::handle`], so the playground's
//! RBAC, guardrails and audit log decide what happens, exactly as they would for a visitor.
//!
//! Only things IceAge does are shown: scheduled builds of signed code, PRs that build on a
//! branch, independent approval, fast-forward merges, OUT_OF_DATE detection and update-branch,
//! gate failures that block a merge, refused self-approval, one-commit revert with a reason and a
//! hold, LTS lines backed by an Iceberg branch with a backport, and a write from another engine
//! that IceAge records as UNMANAGED_WRITE without blocking it.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use iceage_core::Result;

use crate::engine::*;
use crate::history::TableTouch;
use crate::model::*;

/// First day of the history, in days relative to the start of the scenario's last week (`k = 0`
/// is seven days ago, `k = 6` is yesterday). `-36` starts it six weeks before the last load.
pub const FIRST_DAY: i64 = -36;

pub const KPI: &str = "exec.kpi_daily";
pub const ROAS_T: &str = "marketing.roas";
pub const LTV_T: &str = "marts.customer_ltv";
pub const DEDUP_T: &str = "staging.customers_dedup";
pub const KPI_LTS: &str = "kpi_lts_v1";

/// marketing.roas v1.0.0, as it went live: ROAS on *gross* revenue, so refunded orders count.
pub const ROAS_GROSS: &str = "SELECT s.day AS day, CAST(SUM(s.spend) AS DOUBLE) AS spend, r.net_revenue AS net_revenue, CAST(ROUND(r.gross_revenue / SUM(s.spend), 2) AS DOUBLE) AS roas FROM {{spend}} s JOIN {{revenue}} r ON r.day = s.day GROUP BY s.day, r.net_revenue, r.gross_revenue ORDER BY day";
/// ken's first fix: ROAS on net revenue, but the join compares the day to the channel.
const ROAS_TYPO: &str = "SELECT s.day AS day, CAST(SUM(s.spend) AS DOUBLE) AS spend, r.net_revenue AS net_revenue, CAST(ROUND(r.net_revenue / SUM(s.spend), 2) AS DOUBLE) AS roas FROM {{spend}} s JOIN {{revenue}} r ON r.day = s.channel GROUP BY s.day, r.net_revenue ORDER BY day";
/// mei's v2: adds aov.
pub const KPI_V2: &str = "SELECT r.day AS day, r.orders AS orders, r.net_revenue AS net_revenue, m.spend AS spend, m.roas AS roas, CAST(ROUND(r.net_revenue / r.orders, 2) AS DOUBLE) AS aov FROM {{revenue}} r JOIN {{roas}} m ON m.day = r.day ORDER BY day";
/// ken's change, written against v1: adds cost_per_order but not aov.
const KPI_CPO_ON_V1: &str = "SELECT r.day AS day, r.orders AS orders, r.net_revenue AS net_revenue, m.spend AS spend, m.roas AS roas, CAST(ROUND(m.spend / r.orders, 2) AS DOUBLE) AS cost_per_order FROM {{revenue}} r JOIN {{roas}} m ON m.day = r.day ORDER BY day";
/// ken's rewrite on top of v2: keeps aov and adds cost_per_order.
pub const KPI_V21: &str = "SELECT r.day AS day, r.orders AS orders, r.net_revenue AS net_revenue, m.spend AS spend, m.roas AS roas, CAST(ROUND(r.net_revenue / r.orders, 2) AS DOUBLE) AS aov, CAST(ROUND(m.spend / r.orders, 2) AS DOUBLE) AS cost_per_order FROM {{revenue}} r JOIN {{roas}} m ON m.day = r.day ORDER BY day";
/// bob's chore: the same output, but rows without a customer_id are skipped.
const DEDUP_V11: &str = "SELECT customer_id, name, email, region, signup_day FROM {{customers}} WHERE customer_id IS NOT NULL GROUP BY customer_id, name, email, region, signup_day ORDER BY customer_id";
/// mei's "perf" change: joins customers on region, so each customer gets their region's orders.
const LTV_BY_REGION: &str = "SELECT c.customer_id AS customer_id, c.name AS name, c.region AS region, COUNT(*) AS orders, CAST(SUM(o.amount) AS DOUBLE) AS lifetime_value FROM {{orders}} o JOIN {{customers}} c ON c.region = o.region GROUP BY c.customer_id, c.name, c.region ORDER BY customer_id";

fn not_null(c: &str) -> Value {
    json!({"check": "not_null", "column": c})
}
fn min_rows(n: i64) -> Value {
    json!({"check": "min_rows", "value": n})
}

const KPI_INPUTS: [(&str, &str); 2] = [("revenue", "marts.orders_revenue"), ("roas", ROAS_T)];
const ROAS_INPUTS: [(&str, &str); 2] = [
    ("spend", "raw.marketing_spend"),
    ("revenue", "marts.orders_revenue"),
];

impl Playground {
    /// A table's ref (e.g. an LTS branch) as an event shows it.
    pub(crate) fn ref_touch(&self, fqn: &str, r: &str) -> TableTouch {
        let mut t = TableTouch {
            fqn: format!("{fqn}@{r}"),
            ..Default::default()
        };
        if let Some(tb) = self.state.tables.get(fqn) {
            if let Some(s) = tb.ref_snapshot_id(r).and_then(|id| tb.snapshot(id)) {
                t.rows = Some(s.rows.len() as i64);
                t.snapshot_id = Some(s.snapshot_id.to_string());
                t.version = s.summary.get(SUMMARY_VERSION).cloned().or_else(|| {
                    self.find_code(fqn, s.snapshot_id).and_then(|(_, c)| {
                        bundle_from_files(&c.files)
                            .ok()?
                            .manifest()
                            .ok()
                            .map(|m| m.version)
                    })
                });
                // A backport commit carries data only; say so instead of calling IceAge's own
                // write "unmanaged".
                t.code_status = if s.summary.contains_key("iceage.backport-source-snapshot") {
                    Some("BACKPORT (data only)".to_string())
                } else {
                    Some(self.snapshot_code_status(fqn, s).to_string())
                };
            }
        }
        t
    }

    /// The story's events on day `k` (after that morning's loads and scheduled build). `day` is
    /// the day's midnight, in ms.
    pub(crate) fn acme_story(&mut self, k: i64, day: i64) -> Result<()> {
        let at = |h: i64, m: i64| day + h * 3_600_000 + m * 60_000;
        let cat = self.state.catalog.id.clone();
        match k {
            // ---- Week 2: two PRs on the same table at the same time -------------------------
            -35 => {
                self.clock_ms = Some(at(10, 0));
                let v2 = self.story_open_pr(
                    "mei", "feat_kpi_v2", KPI, "2.0.0", KPI_V2, &KPI_INPUTS, vec![min_rows(1)],
                    "feat(exec.kpi_daily)!: v2 adds aov (average order value)",
                    "v2 adds aov. The board pack's export reads a fixed v1 column list, so it stays on a v1 LTS line.",
                    "mei, the analytics engineer, starts KPI v2.",
                )?;

                self.clock_ms = Some(at(10, 30));
                self.act(
                    "mei",
                    "POST",
                    "/api/channels",
                    json!({
                        "catalog_id": cat, "logical_asset": KPI, "channel_name": "kpi-v1",
                        "channel_tier": "LTS", "backing_mode": "iceberg_branch", "target_fqn": KPI,
                        "iceberg_ref": KPI_LTS, "schema_version": "1.0.0", "auto_backport": false,
                        "sunset_policy": "WARN_ONLY",
                    }),
                    200,
                )?;
                self.act("mei", "POST", "/api/channels/kpi-v1/consumers", json!({
                    "consumer_name": "bi:board_pack_kpis", "consumer_kind": "bi_dashboard",
                    "owner": "carol", "contact_channel": "#finance", "migration_status": "ON_LTS",
                    "initial_reads": 40, "metadata_json": {"seeded": true},
                }), 200)?;
                let mut ev = self.event(
                    "lts_cut", KPI_LTS, "mei",
                    "LTS line kpi_lts_v1 cut for the board pack",
                    "mei created the LTS channel kpi-v1, backed by an Iceberg branch. Creating it cut branch kpi_lts_v1 at main's current snapshot (KPI v1.0.0). The board pack reads that branch, so main is free to move to v2.",
                );
                ev.from_lane = Some("main".into());
                ev.tables = vec![self.ref_touch(KPI, KPI_LTS)];
                self.record(ev);

                self.clock_ms = Some(at(11, 0));
                self.story_open_pr(
                    "ken",
                    "feat_kpi_cpo",
                    KPI,
                    "1.1.0",
                    KPI_CPO_ON_V1,
                    &KPI_INPUTS,
                    vec![min_rows(1)],
                    "feat(exec.kpi_daily): add cost_per_order for growth reporting",
                    "Adds cost_per_order = marketing spend / orders.",
                    "The same morning, ken (Growth team) opens a second PR on the same table.",
                )?;

                self.clock_ms = Some(at(14, 0));
                self.story_approve("bob", v2, "bob, who reviews the KPI table, approves mei's v2. He is not the author, so his approval counts.")?;
                self.clock_ms = Some(at(14, 10));
                self.story_merge("bob", v2, "main is now KPI v2.0.0 while kpi_lts_v1 still holds v1. ken's PR was built on the old main, so IceAge marks it OUT_OF_DATE.")?;

                self.clock_ms = Some(at(14, 30));
                self.act("mei", "POST", "/api/channels", json!({
                    "catalog_id": cat, "logical_asset": KPI, "channel_name": "kpi-current",
                    "channel_tier": "CURRENT", "backing_mode": "iceberg_branch", "target_fqn": KPI,
                    "iceberg_ref": "main", "schema_version": "2.0.0", "auto_backport": false,
                    "sunset_policy": "WARN_ONLY",
                }), 200)?;
            }
            -34 => {
                let cpo = self.pr_number_for_branch("feat_kpi_cpo");
                self.clock_ms = Some(at(9, 30));
                self.act(
                    "ken",
                    "POST",
                    &format!("/api/prs/{cpo}/update-branch"),
                    Value::Null,
                    200,
                )?;
                let status = self.pr_status_of(cpo);
                let ev = self.pr_event(
                    "pr_update", cpo, "ken",
                    format!("ken updated PR #{cpo} onto the new main"),
                    format!("IceAge rebuilt the branch on top of KPI v2. ken's bundle still has the v1 SELECT list, so the rebuilt diff drops aov: a breaking schema change, held for review. Status: {status}."),
                )?;
                self.record(ev);

                self.clock_ms = Some(at(10, 0));
                self.story_close(
                    "bob", cpo,
                    "Rebuilt on v2, this PR drops aov: the bundle still has the v1 SELECT list. Please rebase the SQL on v2.0.0 and reopen.",
                    "A PR ships its whole bundle; IceAge does not merge SQL. bob spotted the lost column in the rebuilt diff and sent the PR back with a note.",
                )?;

                self.clock_ms = Some(at(11, 0));
                let v21 = self.story_open_pr(
                    "ken", "feat_kpi_cpo_v2", KPI, "2.1.0", KPI_V21, &KPI_INPUTS, vec![min_rows(1)],
                    "feat(exec.kpi_daily): add cost_per_order on top of v2",
                    "Adds cost_per_order = marketing spend / orders. Rebased on v2.0.0, so aov stays.",
                    "ken reopens the change, rewritten on top of v2.",
                )?;
                self.clock_ms = Some(at(14, 0));
                self.story_approve(
                    "bob",
                    v21,
                    "bob checks that the diff is additive this time.",
                )?;
                self.clock_ms = Some(at(14, 10));
                self.story_merge(
                    "bob",
                    v21,
                    "Both changes are on main: aov from mei and cost_per_order from ken.",
                )?;
            }

            // ---- Week 3: a gate blocks a fix, a write from another engine, then an LTS backport
            -27 => {
                self.clock_ms = Some(at(10, 0));
                let typo = self.story_open_pr(
                    "ken",
                    "fix_roas_net",
                    ROAS_T,
                    "1.0.1",
                    ROAS_TYPO,
                    &ROAS_INPUTS,
                    vec![not_null("roas"), min_rows(1)],
                    "fix(marketing.roas): ROAS on net revenue, not gross",
                    "roas divided gross revenue by spend, so refunded orders counted as revenue.",
                    "ken fixes how ROAS is computed.",
                )?;
                self.clock_ms = Some(at(10, 20));
                let refused = self.act(
                    "bob",
                    "POST",
                    &format!("/api/prs/{typo}/merge"),
                    Value::Null,
                    422,
                )?;
                let mut ev = self.pr_event(
                    "merge_refused", typo, "bob",
                    format!("Merge of PR #{typo} refused: a gate failed"),
                    "The branch build has 0 rows, so min_rows(1) fails and the guardrails refuse the merge. The refusal is in the audit log.",
                )?;
                ev.reason = refused["error"].as_str().map(str::to_string);
                self.record(ev);
                self.clock_ms = Some(at(10, 30));
                self.story_close(
                    "bob", typo,
                    "The build has 0 rows: the join compares r.day to s.channel. Join on day and reopen.",
                    "bob sends it back with a note. main never saw the broken build.",
                )?;
                self.clock_ms = Some(at(13, 0));
                self.story_open_pr(
                    "ken", "fix_roas_net_v2", ROAS_T, "1.0.1", crate::scenarios::ROAS, &ROAS_INPUTS,
                    vec![not_null("roas"), min_rows(1)],
                    "fix(marketing.roas): ROAS on net revenue, not gross (join fixed)",
                    "roas divided gross revenue by spend, so refunded orders counted as revenue. Joins on day this time.",
                    "ken fixes the join after bob's note.",
                )?;

                // A Spark job outside IceAge writes straight to main.
                self.clock_ms = Some(at(16, 0));
                let (fields, rows) = self.relation_data(ROAS_T)?;
                let ri = fields.iter().position(|f| f.name == "roas");
                let rows: Vec<Row> = rows
                    .into_iter()
                    .map(|mut r| {
                        if let Some(i) = ri {
                            if let Cell::Float(x) = r[i] {
                                r[i] = Cell::Float((x * 10.0).round() / 10.0);
                            }
                        }
                        r
                    })
                    .collect();
                let cols = fields
                    .iter()
                    .map(|f| (f.name.clone(), f.field_type.clone(), f.required))
                    .collect();
                let mut summary = BTreeMap::new();
                summary.insert("engine-name".to_string(), "spark".to_string());
                summary.insert(
                    "app-id".to_string(),
                    "growth-attribution-backfill".to_string(),
                );
                self.write_snapshot(ROAS_T, "main", cols, rows, "overwrite", summary, None)?;
                self.refresh_all();
                let mut ev = self.event(
                    "external_write", "main", "spark",
                    "External write: a Spark job wrote marketing.roas on main",
                    "The Growth team's attribution backfill wrote straight to main from Spark, outside IceAge. IceAge does not block writes from other engines. It records the snapshot as UNMANAGED_WRITE: no signed code is attached. ken's open PR was built on the old main, so it is now OUT_OF_DATE, and the scheduler skips marketing.roas until signed code is back on main.",
                );
                ev.tables = vec![self.main_touch(ROAS_T)];
                ev.notes = vec![
                    "Snapshot summary: engine-name=spark, app-id=growth-attribution-backfill."
                        .into(),
                ];
                self.record(ev);
            }
            -26 => {
                let fix = self.pr_number_for_branch("fix_roas_net_v2");
                self.clock_ms = Some(at(9, 30));
                self.act(
                    "ken",
                    "POST",
                    &format!("/api/prs/{fix}/update-branch"),
                    Value::Null,
                    200,
                )?;
                let status = self.pr_status_of(fix);
                let ev = self.pr_event(
                    "pr_update", fix, "ken",
                    format!("ken updated PR #{fix} on top of the Spark write"),
                    format!("IceAge rebuilt the branch against main as it is now, Spark write included. Status: {status}."),
                )?;
                self.record(ev);
                self.clock_ms = Some(at(10, 30));
                self.story_approve("bob", fix, "bob approves the corrected fix.")?;
                self.clock_ms = Some(at(10, 40));
                self.story_merge("bob", fix, "Signed code is back on marketing.roas main, so the scheduler builds it again from tomorrow. exec.kpi_daily picks up the corrected ROAS then.")?;
            }
            -25 => {
                self.clock_ms = Some(at(11, 0));
                self.act(
                    "alice",
                    "POST",
                    "/api/channels/kpi-v1/backport",
                    json!({}),
                    200,
                )?;
                let mut ev = self.event(
                    "backport", KPI_LTS, "alice",
                    "ROAS fix backported to kpi_lts_v1",
                    "ken's ROAS fix reached KPI main in this morning's build. alice, who did not write the fix, backported it to the LTS line: IceAge copied main's rows, projected to the v1 columns, onto kpi_lts_v1. main stays on v2.1.0, and the board pack keeps its v1 columns, now with the corrected ROAS.",
                );
                ev.from_lane = Some("main".into());
                ev.tables = vec![self.ref_touch(KPI, KPI_LTS), self.main_touch(KPI)];
                self.record(ev);
            }

            // ---- Week 4: the reviewer tries to approve his own PR -----------------------------
            -20 => {
                self.clock_ms = Some(at(10, 0));
                let chore = self.story_open_pr(
                    "bob",
                    "chore_dedup_null_ids",
                    DEDUP_T,
                    "1.1.0",
                    DEDUP_V11,
                    &[("customers", "raw.customers")],
                    vec![not_null("customer_id"), min_rows(1)],
                    "chore(staging.customers_dedup): skip rows with no customer_id",
                    "Defensive filter. Same output today.",
                    "bob, the reviewer, opens a PR of his own.",
                )?;
                self.clock_ms = Some(at(10, 5));
                let refused = self.act(
                    "bob",
                    "POST",
                    &format!("/api/prs/{chore}/approve"),
                    json!({}),
                    403,
                )?;
                let mut ev = self.pr_event(
                    "self_approval_refused", chore, "bob",
                    format!("bob tried to approve his own PR #{chore}: refused"),
                    "require_independent_approver is on, so an author never counts as their own reviewer. IceAge answered 403 and wrote the refusal to the audit log.",
                )?;
                ev.reason = refused["error"].as_str().map(str::to_string);
                self.record(ev);
                self.clock_ms = Some(at(11, 0));
                self.story_approve("dave", chore, "dave gives the independent approval.")?;
                self.clock_ms = Some(at(11, 10));
                self.story_merge("bob", chore, "bob merges once someone else has approved.")?;
            }

            // ---- Week 5: a bad merge, reverted by the on-call engineer ------------------------
            -12 => {
                self.clock_ms = Some(at(10, 0));
                let bad = self.story_open_pr(
                    "mei",
                    "perf_ltv_join",
                    LTV_T,
                    "1.1.0",
                    LTV_BY_REGION,
                    &[("orders", "staging.orders_clean"), ("customers", DEDUP_T)],
                    vec![not_null("customer_id"), min_rows(1)],
                    "perf(marts.customer_ltv): join customers by region",
                    "Joins on region, the column both tables are partitioned by.",
                    "mei tries to speed up the LTV join.",
                )?;
                self.clock_ms = Some(at(13, 0));
                self.story_approve("bob", bad, "Every gate passes, and bob approves.")?;
                self.clock_ms = Some(at(13, 10));
                self.story_merge(
                    "bob",
                    bad,
                    "The numbers are wrong but plausible: gates check shape, not meaning.",
                )?;

                self.clock_ms = Some(at(18, 40));
                let reason = "v1.1.0 joins customers on region instead of customer_id, so each customer's lifetime_value includes their whole region's orders. Back to v1.0.0.";
                self.act(
                    "dave",
                    "POST",
                    &format!("/api/catalogs/{cat}/tables/{LTV_T}/revert"),
                    json!({"reason": reason}),
                    200,
                )?;
                let mut ev = self.event(
                    "revert", "main", "dave",
                    "marts.customer_ltv reverted by the on-call engineer",
                    "dave, on call, reverted the table in one commit: main points at this morning's v1.0.0 snapshot again, its rows and its signed code together. The revert also put the table on hold, so the scheduler does not rebuild over it.",
                );
                ev.reason = Some(reason.into());
                ev.pr_number = Some(bad);
                ev.author = Some("mei".into());
                ev.approvers = vec!["bob".into()];
                ev.tables = vec![self.main_touch(LTV_T)];
                self.record(ev);
            }
            -11 => {
                self.clock_ms = Some(at(10, 0));
                self.act(
                    "bob",
                    "POST",
                    &format!("/api/catalogs/{cat}/tables/{LTV_T}/hold"),
                    json!({"hold": false}),
                    200,
                )?;
                let mut ev = self.event(
                    "hold_released", "main", "bob",
                    "Hold on marts.customer_ltv released",
                    "bob checked the reverted numbers and released the hold. Scheduled builds of v1.0.0 resume tomorrow.",
                );
                ev.tables = vec![self.main_touch(LTV_T)];
                self.record(ev);
            }
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn pr_number_for_branch(&self, branch: &str) -> i64 {
        self.state
            .prs
            .iter()
            .rev()
            .find(|p| p.branch_name == branch)
            .map(|p| p.number)
            .unwrap_or(0)
    }

    fn pr_status_of(&self, n: i64) -> String {
        self.state
            .prs
            .iter()
            .find(|p| p.number == n)
            .map(|p| p.status.clone())
            .unwrap_or_default()
    }
}
