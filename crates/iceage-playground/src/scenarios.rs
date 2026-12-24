//! Scenarios a visitor can load. Each one starts from an empty state in the visitor's own tab.
//!
//! - `starter`: the same tables, branches, channels and PRs as the product's
//!   `POST /api/demo/seed-multibranch` (`crates/iceage-server/src/demo.rs`).
//! - `acme`: "Acme Corp", six people (five who make changes, one who reads), 13 tables across
//!   raw, staging, marts, finance, marketing and exec, six weeks of simulated history (see
//!   `acme_history`), and several changes in flight.

use std::collections::BTreeMap;

use chrono::{NaiveDate, TimeZone, Utc};
use serde_json::{json, Value};

use iceage_core::guardrails::{guardrail_from_request, UpsertGuardrailRequest};
use iceage_core::pr_rules::PR_READY;
use iceage_core::{IceAgeError, Result};

use crate::acme_history::{FIRST_DAY, ROAS_GROSS};
use crate::engine::*;
use crate::history::{ACME_BUILD_ORDER, ACME_CRON};
use crate::model::*;

pub const STARTER: &str = "starter";
pub const ACME: &str = "acme";

pub fn scenario_list(current: &str) -> Value {
    json!({
        "current": current,
        "scenarios": [
            {
                "id": STARTER,
                "title": "Starter: one table",
                "summary": "mart.orders_revenue with a v1 LTS line, a v2 feature PR waiting for review and a hotfix PR quarantined by a failing gate. The same data as the product's seed-multibranch demo.",
            },
            {
                "id": ACME,
                "title": "Acme Corp",
                "summary": "Six people, 13 tables from raw to exec and six weeks of history: concurrent PRs, a refused self-approval, a revert, an LTS backport and a write from another engine. Today: one PR merged with a bug, one ready, one waiting on a breaking schema change, one blocked by a failing gate and one that removes a gate.",
            }
        ]
    })
}

fn identity(subject: &str, role: &str, name: &str, title: &str, desc: &str) -> Identity {
    Identity {
        subject: subject.into(),
        role: role.into(),
        display_name: name.into(),
        title: title.into(),
        description: desc.into(),
        agent: false,
    }
}

fn s(v: &str) -> Cell {
    Cell::Str(v.into())
}
fn i(v: i64) -> Cell {
    Cell::Int(v)
}
fn f(v: f64) -> Cell {
    Cell::Float(v)
}
fn col(name: &str, ty: &str) -> (String, String, bool) {
    (name.into(), ty.into(), true)
}
fn gate_not_null(c: &str) -> Value {
    json!({"check": "not_null", "column": c})
}
fn gate_min_rows(n: i64) -> Value {
    json!({"check": "min_rows", "value": n})
}
fn inputs(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

fn guardrail(
    scope: &str,
    max_age_hours: i64,
    now: &str,
    id: String,
) -> Result<GuardrailRecordAlias> {
    let req: UpsertGuardrailRequest = serde_json::from_value(json!({
        "scope": scope,
        "require_signed_bundle": true,
        "require_active_signer": true,
        "require_gates_pass": true,
        "schema_change_policy": "require_approval",
        "require_approvals": 1,
        "require_independent_approver": true,
        "max_branch_age_hours": max_age_hours,
    }))?;
    guardrail_from_request(req, id, now.to_string())
}

type GuardrailRecordAlias = iceage_core::guardrails::GuardrailRecord;

// ---- Acme SQL --------------------------------------------------------------------------------
const ORDERS_CLEAN: &str = "SELECT order_id, order_day, SUBSTR(order_day, 1, 7) AS order_month, customer_id, product_id, region, qty, amount FROM {{orders}} WHERE status = 'paid' ORDER BY order_id";
const CUSTOMERS_DEDUP: &str = "SELECT customer_id, name, email, region, signup_day FROM {{customers}} GROUP BY customer_id, name, email, region, signup_day ORDER BY customer_id";
const ORDERS_REVENUE: &str = "SELECT o.order_day AS day, COUNT(*) AS orders, CAST(SUM(o.amount) AS DOUBLE) AS gross_revenue, CAST(SUM(COALESCE(r.amount, 0.0)) AS DOUBLE) AS refunds, CAST(SUM(o.amount - COALESCE(r.amount, 0.0)) AS DOUBLE) AS net_revenue FROM {{orders}} o LEFT JOIN {{refunds}} r ON r.order_id = o.order_id GROUP BY o.order_day ORDER BY day";
const ORDERS_REVENUE_BAD: &str = "SELECT o.order_day AS day, COUNT(*) AS orders, CAST(SUM(o.amount) AS DOUBLE) AS gross_revenue, CAST(SUM(r.amount) AS DOUBLE) AS refunds, CAST(SUM(o.amount) - SUM(r.amount) AS DOUBLE) AS net_revenue FROM {{orders}} o LEFT JOIN {{refunds}} r ON r.order_id = o.order_id GROUP BY o.order_day ORDER BY day";
const LTV_V1: &str = "SELECT c.customer_id AS customer_id, c.name AS name, c.region AS region, COUNT(*) AS orders, CAST(SUM(o.amount) AS DOUBLE) AS lifetime_value FROM {{orders}} o JOIN {{customers}} c ON c.customer_id = o.customer_id GROUP BY c.customer_id, c.name, c.region ORDER BY customer_id";
const LTV_V2: &str = "SELECT c.customer_id AS customer_id, c.name AS name, c.region AS region, COUNT(*) AS orders, CAST(SUM(o.amount) AS DOUBLE) AS lifetime_value, CAST(ROUND(SUM(o.amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} o JOIN {{customers}} c ON c.customer_id = o.customer_id GROUP BY c.customer_id, c.name, c.region ORDER BY customer_id";
const MARGIN_V1: &str = "SELECT p.product_id AS product_id, p.name AS name, p.category AS category, SUM(o.qty) AS units, CAST(SUM(o.amount) AS DOUBLE) AS revenue, CAST(SUM(o.qty * p.unit_cost) AS DOUBLE) AS cost, CAST(SUM(o.amount) - SUM(o.qty * p.unit_cost) AS DOUBLE) AS margin FROM {{orders}} o JOIN {{products}} p ON p.product_id = o.product_id GROUP BY p.product_id, p.name, p.category ORDER BY product_id";
const MARGIN_BAD: &str = "SELECT p.product_id AS product_id, p.name AS name, p.category AS category, SUM(o.qty) AS units, CAST(SUM(o.amount) AS DOUBLE) AS revenue, CAST(SUM(o.qty * p.unit_cost) AS DOUBLE) AS cost, CAST(SUM(o.amount) - SUM(p.unit_cost) AS DOUBLE) AS margin FROM {{orders}} o JOIN {{products}} p ON p.product_id = o.product_id GROUP BY p.product_id, p.name, p.category ORDER BY product_id";
const MONTHLY_V1: &str = "SELECT o.order_month AS month, o.region AS region, COUNT(*) AS orders, CAST(SUM(o.amount - COALESCE(r.amount, 0.0)) AS DOUBLE) AS revenue FROM {{orders}} o LEFT JOIN {{refunds}} r ON r.order_id = o.order_id GROUP BY o.order_month, o.region ORDER BY month, region";
const MONTHLY_V2: &str = "SELECT o.order_month AS month, o.region AS region, COUNT(*) AS orders, CAST(SUM(o.amount) AS DOUBLE) AS gross_revenue, CAST(SUM(COALESCE(r.amount, 0.0)) AS DOUBLE) AS refunds, CAST(SUM(o.amount - COALESCE(r.amount, 0.0)) AS DOUBLE) AS net_revenue FROM {{orders}} o LEFT JOIN {{refunds}} r ON r.order_id = o.order_id GROUP BY o.order_month, o.region ORDER BY month, region";
/// marketing.roas from v1.0.1 on: ROAS on net revenue (v1.0.0 used gross; see `acme_history`).
pub(crate) const ROAS: &str = "SELECT s.day AS day, CAST(SUM(s.spend) AS DOUBLE) AS spend, r.net_revenue AS net_revenue, CAST(ROUND(r.net_revenue / SUM(s.spend), 2) AS DOUBLE) AS roas FROM {{spend}} s JOIN {{revenue}} r ON r.day = s.day GROUP BY s.day, r.net_revenue ORDER BY day";
const KPI: &str = "SELECT r.day AS day, r.orders AS orders, r.net_revenue AS net_revenue, m.spend AS spend, m.roas AS roas FROM {{revenue}} r JOIN {{roas}} m ON m.day = r.day ORDER BY day";

impl Playground {
    /// A fresh playground seeded with `scenario`, using the system clock.
    pub fn new(scenario: &str) -> Result<Self> {
        let mut pg = Playground::from_state(State::empty("playground", &Utc::now().to_rfc3339()));
        pg.reset_to(scenario, None)?;
        Ok(pg)
    }

    /// A fresh playground on a fixed clock (tests and reproducible demos).
    pub fn new_at(scenario: &str, clock_ms: i64) -> Result<Self> {
        let now = Utc
            .timestamp_millis_opt(clock_ms)
            .single()
            .unwrap_or_else(Utc::now)
            .to_rfc3339();
        let mut pg = Playground::from_state(State::empty("playground", &now));
        pg.clock_ms = Some(clock_ms);
        pg.reset_to(scenario, None)?;
        Ok(pg)
    }

    /// Replace everything with a freshly seeded `scenario`. Returns the scenario's seed summary
    /// (for `starter`, the same shape as the product's `SeedMultibranchResponse`).
    pub fn reset_to(&mut self, scenario: &str, catalog_override: Option<&str>) -> Result<Value> {
        let saved_clock = self.clock_ms;
        let now_ms = self.now().timestamp_millis();
        let result = match scenario.trim() {
            STARTER | "seed-multibranch" | "starter-one-table" => {
                let cat = catalog_override
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
                    .unwrap_or("site-a");
                self.seed_starter(cat, now_ms)
            }
            ACME | "acme-corp" => self.seed_acme(now_ms),
            other => Err(IceAgeError::InvalidInput(format!(
                "unknown scenario {other:?} (expected {STARTER:?} or {ACME:?})"
            ))),
        };
        self.clock_ms = saved_clock;
        result
    }

    fn fresh_state(&mut self, catalog_id: &str, scenario: &str, now_ms: i64) {
        let now = Utc
            .timestamp_millis_opt(now_ms)
            .single()
            .unwrap_or_else(Utc::now)
            .to_rfc3339();
        self.state = State::empty(catalog_id, &now);
        self.state.scenario = scenario.to_string();
        self.clock_ms = Some(now_ms);
    }

    fn at(&mut self, ms: i64) {
        self.clock_ms = Some(ms);
    }

    fn signed_build_main(&mut self, files: &BTreeMap<String, String>) -> Result<BuildResult> {
        let (_, signed) = self.sign_files(files)?;
        let res = self.build_on_branch(files, &signed, "main", None)?;
        if let Some(o) = res.outputs.iter().find(|o| !o.gate_failures.is_empty()) {
            return Err(IceAgeError::GateFailed(o.gate_failures.clone()));
        }
        Ok(res)
    }

    // ------------------------------------------------------------------
    // Starter: the product's seed-multibranch demo
    // ------------------------------------------------------------------

    fn seed_starter(&mut self, catalog_id: &str, now_ms: i64) -> Result<Value> {
        const TARGET: &str = "mart.orders_revenue";
        const VIEW: &str = "mart.orders_revenue_v1_lts";
        self.fresh_state(catalog_id, STARTER, now_ms);
        self.state.catalog.name = format!("{catalog_id} (in-memory playground)");
        self.state.identities = vec![
            identity(
                "visitor",
                "viewer",
                "Visitor",
                "Read-only",
                "Can look at everything, change nothing.",
            ),
            identity(
                "data-engineer",
                "engineer",
                "Data engineer",
                "Engineer",
                "Opens PRs and backports. Cannot approve or merge.",
            ),
            identity(
                "iceage-release-bot",
                "approver",
                "Release bot",
                "Approver",
                "Author of PR #1. Try approving your own PR.",
            ),
            identity(
                "release-reviewer",
                "approver",
                "Release reviewer",
                "Approver",
                "Reviews, approves and merges.",
            ),
            identity(
                "hotfix-bot",
                "engineer",
                "Hotfix bot",
                "Engineer",
                "Author of the quarantined hotfix PR #2.",
            ),
            identity(
                "platform-admin",
                "admin",
                "Platform admin",
                "Admin",
                "Guardrails and break-glass fast-forward.",
            ),
        ];
        let start = now_ms - 2 * 3_600_000;
        self.at(start);

        // 1. ACTIVE demo key `iceage-release-bot`.
        let key = self.register_demo_key("iceage-release-bot", "release-eng@iceage.dev")?;

        // 2. Table guardrail, as the native seed upserts it.
        let gid = self.new_id();
        let g = guardrail(&format!("table:{TARGET}"), 24, &self.now_str(), gid)?;
        self.state.guardrails.push(g);

        // 3. raw.orders.
        let rows = vec![
            vec![i(1001), s("2026-12-18"), f(120.0), s("us-east")],
            vec![i(1002), s("2026-12-18"), f(280.0), s("eu-west")],
            vec![i(1003), s("2026-12-19"), f(450.0), s("us-east")],
            vec![i(1004), s("2026-12-19"), f(150.0), s("ap-south")],
            vec![i(1005), s("2026-12-20"), f(620.0), s("us-west")],
            vec![i(1006), s("2026-12-20"), f(380.0), s("eu-west")],
        ];
        self.write_snapshot(
            "raw.orders",
            "main",
            vec![
                col("order_id", "long"),
                col("day", "string"),
                col("amount", "double"),
                col("region", "string"),
            ],
            rows,
            "append",
            BTreeMap::new(),
            None,
        )?;

        // 4. mart.orders_revenue v1.0.0 on main.
        let gates = [gate_not_null("revenue"), gate_min_rows(1)];
        let orders_in = inputs(&[("orders", "raw.orders")]);
        let cron = Some("cron(*/10 * * * ? *)");
        let v1 = inline_bundle_files(
            &[TARGET.into()],
            Some("orders_revenue"),
            "1.0.0",
            "sql",
            None,
            "query.sql",
            "SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",
            &BTreeMap::new(),
            &orders_in,
            cron,
            &gates,
        )?;
        let v1_sha = bundle_from_files(&v1)?.sha256()?;
        self.at(start + 60_000);
        let v1_snap = self.signed_build_main(&v1)?.outputs[0].snapshot_id;

        // 5. Tag `release_v1_0` and branch `lts_v1` at v1.
        self.create_ref(TARGET, "release_v1_0", "tag", v1_snap)?;
        self.create_ref(TARGET, "lts_v1", "branch", v1_snap)?;

        // 6. Channels.
        self.at(start + 120_000);
        let lts = self.create_channel(serde_json::from_value(json!({
            "catalog_id": catalog_id,
            "logical_asset": TARGET,
            "channel_name": "v1-lts",
            "channel_tier": "LTS",
            "backing_mode": "compat_view",
            "target_fqn": VIEW,
            "source_table": TARGET,
            "iceberg_ref": "lts_v1",
            "schema_version": "1.0.0",
            "pinned_bundle_sha256": v1_sha,
            "auto_backport": true,
            "sunset_at": "2027-06-01T00:00:00Z",
            "sunset_policy": "WARN_ONLY",
            "compat_columns": ["day", "orders", "revenue"],
            "create_compat_view": true,
        }))?)?;
        let current = self.create_channel(serde_json::from_value(json!({
            "catalog_id": catalog_id,
            "logical_asset": TARGET,
            "channel_name": "v2-current",
            "channel_tier": "CURRENT",
            "backing_mode": "iceberg_branch",
            "target_fqn": TARGET,
            "iceberg_ref": "main",
            "schema_version": "2.0.0",
            "auto_backport": false,
            "sunset_policy": "WARN_ONLY",
        }))?)?;

        // 7. Consumers on v1-lts.
        for (name, kind, owner, contact, status, reads) in [
            (
                "looker:cfo_daily_revenue",
                "bi_dashboard",
                "finance-bi",
                "#finance-bi",
                "ON_LTS",
                142,
            ),
            (
                "tableau:regional_ops",
                "bi_dashboard",
                "ops-analytics",
                "#ops-data",
                "DUAL_READING",
                68,
            ),
            (
                "dbt:finance_close_mart",
                "dbt_model",
                "data-eng",
                "#data-platform",
                "MIGRATED",
                210,
            ),
        ] {
            self.add_consumer(
                &lts.id,
                serde_json::from_value(json!({
                    "consumer_name": name,
                    "consumer_kind": kind,
                    "owner": owner,
                    "contact_channel": contact,
                    "migration_status": status,
                    "initial_reads": reads,
                    "metadata_json": {"seeded": true},
                }))?,
            )?;
        }

        // 8. Feature PR #1 (v2.0.0, avg_order_value), approved by `release-reviewer`.
        self.at(start + 180_000);
        let feat = inline_bundle_files(
            &[TARGET.into()],
            Some("orders_revenue"),
            "2.0.0",
            "sql",
            None,
            "query.sql",
            "SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day",
            &BTreeMap::new(),
            &orders_in,
            cron,
            &gates,
        )?;
        let mut feat_pr = self.open_pr(OpenPrRequest {
            title: "feat(mart.orders_revenue): v2.0.0 add avg_order_value enrichment".into(),
            description: "Adds nullable avg_order_value metric on ephemeral branch feat_v2_enrichment while keeping v1-lts compat view intact.".into(),
            author: "iceage-release-bot".into(),
            files: feat,
            branch_name: Some("feat_v2_enrichment".into()),
        })?;
        if feat_pr.status != PR_READY && feat_pr.diff_summary.gate_failures.is_empty() {
            self.at(start + 240_000);
            feat_pr = self.approve_pr(&feat_pr.id, "release-reviewer")?;
        }

        // 9. Broken hotfix PR #2, quarantined by not_null(revenue).
        self.at(start + 300_000);
        let bad = inline_bundle_files(
            &[TARGET.into()],
            Some("orders_revenue"),
            "1.0.1-hotfix-bad",
            "sql",
            None,
            "query.sql",
            "SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",
            &BTreeMap::new(),
            &orders_in,
            cron,
            &gates,
        )?;
        let hotfix = self.open_pr(OpenPrRequest {
            title: "hotfix(mart.orders_revenue): broken revenue null cast [QUARANTINED]".into(),
            description: "Demonstrates IceAge branch quarantine: introduces NULL revenue rows and is automatically blocked by not_null(revenue) quality gate.".into(),
            author: "hotfix-bot".into(),
            files: bad,
            branch_name: Some("hotfix_bad_nulls".into()),
        })?;

        Ok(json!({
            "ok": true,
            "catalog_id": catalog_id,
            "target_table": TARGET,
            "compat_view": VIEW,
            "sail_used": false,
            "signing_key_id": key.key_id,
            "v1_snapshot_id": v1_snap.to_string(),
            "branches": ["main", "lts_v1", "release_v1_0", "feat_v2_enrichment", "hotfix_bad_nulls"],
            "channels": [
                format!("{}:{}", lts.logical_asset, lts.channel_name),
                format!("{}:{}", current.logical_asset, current.channel_name),
            ],
            "prs": [
                {"id": feat_pr.id, "number": feat_pr.number, "status": feat_pr.status, "branch": feat_pr.branch_name},
                {"id": hotfix.id, "number": hotfix.number, "status": hotfix.status, "branch": hotfix.branch_name},
            ],
            "gitops_repo": {"id": null, "name": null, "location": null, "note": "GitOps repositories are not available in the playground."},
            "playground": true,
            "scenario": STARTER,
        }))
    }

    // ------------------------------------------------------------------
    // Acme Corp
    // ------------------------------------------------------------------

    fn seed_acme(&mut self, now_ms: i64) -> Result<Value> {
        self.fresh_state("acme", ACME, now_ms);
        self.state.catalog.name = "Acme Corp (in-memory playground)".into();
        self.state.identities = vec![
            identity(
                "alice",
                "engineer",
                "Alice Moreno",
                "Data engineer, Revenue team",
                "Owns staging, revenue, margin and finance tables. Can open PRs and backports; cannot approve or merge.",
            ),
            identity(
                "ken",
                "engineer",
                "Ken Adebayo",
                "Data engineer, Growth team",
                "Owns marketing.roas. Can open PRs and backports; cannot approve or merge.",
            ),
            identity(
                "mei",
                "engineer",
                "Mei Lindgren",
                "Analytics engineer",
                "Owns customer LTV and the exec KPIs. Can open PRs and backports; cannot approve or merge.",
            ),
            identity(
                "bob",
                "approver",
                "Bob Okafor",
                "Analytics lead, reviewer",
                "Reviews and merges. The rules never let him approve his own PR.",
            ),
            identity(
                "dave",
                "admin",
                "Dave Lindqvist",
                "Platform engineer, on call",
                "Admin: guardrails, keys, reverts and the break-glass fast-forward.",
            ),
            identity(
                "carol",
                "viewer",
                "Carol Diaz",
                "Finance analyst",
                "Reads the CFO dashboard through the finance-v1 LTS line. Read-only.",
            ),
            Identity {
                agent: true,
                ..identity(
                    "watchbot",
                    "approver",
                    "Payments watch agent",
                    "AI agent, explains upstream holds",
                    "Reads the table card of the partner's payments table and explains holds. An agent token: it can never accept a held snapshot.",
                )
            },
        ];
        let day_ms = 86_400_000;
        let hour = 3_600_000;
        let today0 = now_ms - now_ms.rem_euclid(day_ms);
        // k = 0..6 is the last week (6 = yesterday); negative k is the history before it.
        let day_start = |k: i64| today0 - (7 - k) * day_ms;
        let date = |k: i64| -> String {
            let d = Utc
                .timestamp_millis_opt(day_start(k))
                .single()
                .map(|t| t.date_naive())
                .unwrap_or(NaiveDate::MIN);
            d.format("%Y-%m-%d").to_string()
        };

        self.at(day_start(FIRST_DAY) - day_ms + 16 * hour);
        self.register_demo_key("acme-ci", "platform@acme.example")?;
        let gid = self.new_id();
        let g = guardrail("catalog:acme", 168, &self.now_str(), gid)?;
        self.state.guardrails.push(g);

        // ---- raw data ------------------------------------------------
        let customers: [(i64, &str, &str); 10] = [
            (101, "Maya Patel", "us-east"),
            (102, "Liam Chen", "us-west"),
            (103, "Sofia Rossi", "eu-west"),
            (104, "Noah Kim", "ap-south"),
            (105, "Emma Novak", "eu-west"),
            (106, "Lucas Silva", "us-east"),
            (107, "Aisha Bello", "eu-west"),
            (108, "Oliver Brown", "us-west"),
            (109, "Zoe Martin", "us-east"),
            (110, "Ethan Park", "ap-south"),
        ];
        let customer_row = |idx: usize| -> Row {
            let (id, name, region) = customers[idx];
            let email = format!(
                "{}@example.com",
                name.to_ascii_lowercase().replace(' ', ".")
            );
            let signup = Utc
                .timestamp_millis_opt(today0 - (200 - 15 * idx as i64) * day_ms)
                .single()
                .map(|t| t.date_naive().format("%Y-%m-%d").to_string())
                .unwrap_or_default();
            vec![i(id), s(name), s(&email), s(region), s(&signup)]
        };
        let region_of = |cid: i64| {
            customers
                .iter()
                .find(|c| c.0 == cid)
                .map(|c| c.2)
                .unwrap_or("us-east")
        };
        let products: [(i64, &str, &str, f64, f64); 6] = [
            (1, "Trail Backpack", "outdoor", 38.0, 89.0),
            (2, "Camp Stove", "outdoor", 21.0, 49.0),
            (3, "Rain Jacket", "apparel", 44.0, 119.0),
            (4, "Wool Socks", "apparel", 4.5, 15.0),
            (5, "Headlamp", "gear", 9.0, 29.0),
            (6, "Water Filter", "gear", 14.0, 39.0),
        ];
        // Orders: four paid orders a day, plus two test orders in the last week that the staging
        // layer filters out. raw.orders keeps a rolling seven-day window (the landing zone's
        // retention), so the last week's tables hold the same rows as before the history existed.
        let first_order_day = FIRST_DAY - 6;
        let mut orders_by_day: BTreeMap<i64, Vec<Row>> = BTreeMap::new();
        for k in first_order_day..7i64 {
            let mut pool: Vec<i64> = (101..=108).collect();
            if k >= 5 {
                pool.push(109);
            }
            if k >= 6 {
                pool.push(110);
            }
            let mut day_rows = Vec::new();
            for j in 0..4i64 {
                let n = 4 * k + j;
                let cid = pool[(n * 3 + k).rem_euclid(pool.len() as i64) as usize];
                let nprod = if k >= 5 { 6 } else { 5 };
                let pid = 1 + (n * 5 + j).rem_euclid(nprod);
                let qty = 1 + (n * 7).rem_euclid(3);
                let price = products[(pid - 1) as usize].4;
                day_rows.push(vec![
                    i(5001 + n),
                    s(&date(k)),
                    i(cid),
                    i(pid),
                    s(region_of(cid)),
                    i(qty),
                    f(qty as f64 * price),
                    s("paid"),
                ]);
            }
            if k == 2 || k == 5 {
                day_rows.push(vec![
                    i(5900 + k),
                    s(&date(k)),
                    i(101),
                    i(4),
                    s(region_of(101)),
                    i(1),
                    f(15.0),
                    s("test"),
                ]);
            }
            orders_by_day.insert(k, day_rows);
        }
        let amount_of = |order_id: i64| -> f64 {
            orders_by_day
                .values()
                .flatten()
                .find(|r| r[0] == Cell::Int(order_id))
                .and_then(|r| match r[6] {
                    Cell::Float(x) => Some(x),
                    _ => None,
                })
                .unwrap_or(0.0)
        };
        // Refunds (full refunds): four in the last week, on days 2, 4, 4 and 6, and one every
        // five days before that (refunding an order from the day before).
        let mut refunds: Vec<(i64, i64, i64)> = (first_order_day + 1..0)
            .filter(|d| d.rem_euclid(5) == 0)
            .map(|d| (8100 + d - first_order_day, 5001 + 4 * (d - 1) + 1, d))
            .collect();
        refunds.extend([
            (9001, 5006, 2),
            (9002, 5013, 4),
            (9003, 5016, 4),
            (9004, 5026, 6),
        ]);
        let refund_row =
            |r: &(i64, i64, i64)| -> Row { vec![i(r.0), i(r.1), f(amount_of(r.1)), s(&date(r.2))] };
        let spend_rows = |k: i64| -> Vec<Row> {
            let w = k.rem_euclid(7) as f64;
            vec![
                vec![s(&date(k)), s("search"), f(120.0 + 10.0 * w)],
                vec![s(&date(k)), s("social"), f(80.0 + 5.0 * w)],
                vec![s(&date(k)), s("email"), f(15.0)],
            ]
        };

        let orders_cols = vec![
            col("order_id", "long"),
            col("order_day", "string"),
            col("customer_id", "long"),
            col("product_id", "long"),
            col("region", "string"),
            col("qty", "long"),
            col("amount", "double"),
            col("status", "string"),
        ];
        let customers_cols = vec![
            col("customer_id", "long"),
            col("name", "string"),
            col("email", "string"),
            col("region", "string"),
            col("signup_day", "string"),
        ];
        let products_cols = vec![
            col("product_id", "long"),
            col("name", "string"),
            col("category", "string"),
            col("unit_cost", "double"),
            col("list_price", "double"),
        ];
        let refunds_cols = vec![
            col("refund_id", "long"),
            col("order_id", "long"),
            col("amount", "double"),
            col("refund_day", "string"),
        ];
        let spend_cols = vec![
            col("day", "string"),
            col("channel", "string"),
            col("spend", "double"),
        ];
        let product_row = |p: &(i64, &str, &str, f64, f64)| -> Row {
            vec![i(p.0), s(p.1), s(p.2), f(p.3), f(p.4)]
        };

        // ---- code (v1.0.0 of every derived table) -------------------
        let cron = Some(ACME_CRON);
        let bundle =
            |target: &str, version: &str, sql: &str, ins: &[(&str, &str)], gates: &[Value]| {
                inline_bundle_files(
                    &[target.to_string()],
                    None,
                    version,
                    "sql",
                    None,
                    "query.sql",
                    sql,
                    &BTreeMap::new(),
                    &inputs(ins),
                    cron,
                    gates,
                )
            };

        let derived: Vec<BTreeMap<String, String>> = vec![
            bundle(
                "staging.orders_clean",
                "1.0.0",
                ORDERS_CLEAN,
                &[("orders", "raw.orders")],
                &[gate_not_null("order_id"), gate_min_rows(1)],
            )?,
            bundle(
                "staging.customers_dedup",
                "1.0.0",
                CUSTOMERS_DEDUP,
                &[("customers", "raw.customers")],
                &[gate_not_null("customer_id"), gate_min_rows(1)],
            )?,
            bundle(
                "marts.orders_revenue",
                "1.0.0",
                ORDERS_REVENUE,
                &[
                    ("orders", "staging.orders_clean"),
                    ("refunds", "raw.refunds"),
                ],
                &[gate_not_null("net_revenue"), gate_min_rows(1)],
            )?,
            bundle(
                "marts.customer_ltv",
                "1.0.0",
                LTV_V1,
                &[
                    ("orders", "staging.orders_clean"),
                    ("customers", "staging.customers_dedup"),
                ],
                &[gate_not_null("customer_id"), gate_min_rows(1)],
            )?,
            bundle(
                "marts.product_margin",
                "1.0.0",
                MARGIN_V1,
                &[
                    ("orders", "staging.orders_clean"),
                    ("products", "raw.products"),
                ],
                &[gate_not_null("margin"), gate_min_rows(1)],
            )?,
            bundle(
                "finance.monthly_revenue",
                "1.0.0",
                MONTHLY_V1,
                &[
                    ("orders", "staging.orders_clean"),
                    ("refunds", "raw.refunds"),
                ],
                &[gate_not_null("revenue"), gate_min_rows(1)],
            )?,
            bundle(
                "marketing.roas",
                "1.0.0",
                ROAS_GROSS,
                &[
                    ("spend", "raw.marketing_spend"),
                    ("revenue", "marts.orders_revenue"),
                ],
                &[gate_not_null("roas"), gate_min_rows(1)],
            )?,
            bundle(
                "exec.kpi_daily",
                "1.0.0",
                KPI,
                &[
                    ("revenue", "marts.orders_revenue"),
                    ("roas", "marketing.roas"),
                ],
                &[gate_min_rows(1)],
            )?,
        ];

        // ---- six weeks of days: loads, the scheduled build, then the day's story -----------
        let mut loaded_refunds: Vec<i64> = Vec::new();
        for k in FIRST_DAY..=6i64 {
            let t0 = day_start(k) + 6 * hour;
            let mut raw_loaded: Vec<&str> = Vec::new();
            self.at(t0);
            let orders: Vec<Row> = (k - 6..=k)
                .flat_map(|d| orders_by_day.get(&d).cloned().unwrap_or_default())
                .collect();
            self.write_snapshot(
                "raw.orders",
                "main",
                orders_cols.clone(),
                orders,
                "overwrite",
                BTreeMap::new(),
                None,
            )?;
            raw_loaded.push("raw.orders");
            if k == FIRST_DAY || k >= 5 {
                let mut cust: Vec<Row> = (0..8).map(customer_row).collect();
                cust.insert(4, customer_row(3)); // Noah Kim ingested twice; staging dedupes him.
                if k >= 5 {
                    cust.push(customer_row(8));
                }
                if k >= 6 {
                    cust.push(customer_row(9));
                }
                self.at(t0 + 60_000);
                self.write_snapshot(
                    "raw.customers",
                    "main",
                    customers_cols.clone(),
                    cust,
                    "append",
                    BTreeMap::new(),
                    None,
                )?;
                raw_loaded.push("raw.customers");
            }
            if k == FIRST_DAY || k == 5 {
                let n = if k == 5 { 6 } else { 5 };
                self.at(t0 + 120_000);
                self.write_snapshot(
                    "raw.products",
                    "main",
                    products_cols.clone(),
                    products[..n].iter().map(product_row).collect(),
                    "append",
                    BTreeMap::new(),
                    None,
                )?;
                raw_loaded.push("raw.products");
            }
            let window: Vec<&(i64, i64, i64)> =
                refunds.iter().filter(|r| r.2 > k - 7 && r.2 <= k).collect();
            let ids: Vec<i64> = window.iter().map(|r| r.0).collect();
            if ids != loaded_refunds {
                self.at(t0 + 180_000);
                self.write_snapshot(
                    "raw.refunds",
                    "main",
                    refunds_cols.clone(),
                    window.into_iter().map(refund_row).collect(),
                    "overwrite",
                    BTreeMap::new(),
                    None,
                )?;
                loaded_refunds = ids;
                raw_loaded.push("raw.refunds");
            }
            let spend: Vec<Row> = (k - 6..=k).flat_map(spend_rows).collect();
            self.at(t0 + 240_000);
            self.write_snapshot(
                "raw.marketing_spend",
                "main",
                spend_cols.clone(),
                spend,
                "overwrite",
                BTreeMap::new(),
                None,
            )?;
            raw_loaded.push("raw.marketing_spend");

            if k == FIRST_DAY {
                // Go-live: the scenario starts with every derived table built on main from its
                // signed v1.0.0 bundle.
                let go_live = day_start(k) + 9 * hour;
                for (n, files) in derived.iter().enumerate() {
                    self.at(go_live + n as i64 * 60_000);
                    self.signed_build_main(files)?;
                }
                self.at(go_live);
                let mut ev = self.event(
                    "bootstrap",
                    "main",
                    "dave",
                    "Go-live: 8 tables built on main from signed v1.0.0 bundles",
                    "Where this simulated history starts. dave registered the signing key and the catalog guardrail; every derived table was then built on main from its signed bundle. alice owns staging, revenue, margin and finance; ken owns marketing.roas; mei owns customer LTV and the exec KPIs.",
                );
                ev.tables = ACME_BUILD_ORDER
                    .iter()
                    .map(|t| self.main_touch(t))
                    .collect();
                self.record(ev);
            } else {
                self.at(t0 + 30 * 60_000);
                self.scheduled_run(&ACME_BUILD_ORDER, &raw_loaded)?;
            }
            if k < 0 {
                self.acme_story(k, day_start(k))?;
            }
            if k == 4 {
                let snap = self
                    .table("finance.monthly_revenue")?
                    .ref_snapshot_id("main")
                    .expect("built");
                self.at(t0 + 45 * 60_000);
                self.create_ref("finance.monthly_revenue", "lts_v1", "branch", snap)?;
                let mut ev = self.event(
                    "lts_cut",
                    "lts_v1",
                    "alice",
                    "Branch lts_v1 cut on finance.monthly_revenue",
                    "alice pinned finance v1 on branch lts_v1 before the v2 work starts. The finance-v1 LTS channel and carol's CFO dashboard read v1 through it.",
                );
                ev.from_lane = Some("main".into());
                ev.tables = vec![self.ref_touch("finance.monthly_revenue", "lts_v1")];
                self.record(ev);
            }
        }

        // ---- finance LTS line, tag and consumers --------------------------------------------
        let v1_monthly_sha = bundle_from_files(&derived[5])?.sha256()?;
        self.at(day_start(6) + 9 * hour);
        let close_snap = self
            .table("finance.monthly_revenue")?
            .ref_snapshot_id("main")
            .expect("built");
        // `fy2026_close`, not `fy2026-close`: IceAge validates ref names as identifiers, and the
        // product would refuse the hyphen too.
        self.create_ref("finance.monthly_revenue", "fy2026_close", "tag", close_snap)?;
        let mut ev = self.event(
            "tag",
            "main",
            "alice",
            "Tag fy2026_close on finance.monthly_revenue",
            "The year-end close used this snapshot, so alice tagged it. A tag never moves: IceAge refuses writes to it.",
        );
        ev.tables = vec![self.ref_touch("finance.monthly_revenue", "fy2026_close")];
        self.record(ev);
        let sunset = Utc
            .timestamp_millis_opt(today0 + 180 * day_ms)
            .single()
            .unwrap_or_else(Utc::now)
            .format("%Y-%m-%dT00:00:00Z")
            .to_string();
        let lts = self.create_channel(serde_json::from_value(json!({
            "catalog_id": "acme",
            "logical_asset": "finance.monthly_revenue",
            "channel_name": "finance-v1",
            "channel_tier": "LTS",
            "backing_mode": "compat_view",
            "target_fqn": "finance.monthly_revenue_v1_lts",
            "source_table": "finance.monthly_revenue",
            "iceberg_ref": "lts_v1",
            "schema_version": "1.0.0",
            "pinned_bundle_sha256": v1_monthly_sha,
            "auto_backport": true,
            "sunset_at": sunset,
            "sunset_policy": "WARN_ONLY",
            "compat_columns": ["month", "region", "orders", "revenue"],
            "create_compat_view": true,
        }))?)?;
        self.create_channel(serde_json::from_value(json!({
            "catalog_id": "acme",
            "logical_asset": "finance.monthly_revenue",
            "channel_name": "finance-current",
            "channel_tier": "CURRENT",
            "backing_mode": "iceberg_branch",
            "target_fqn": "finance.monthly_revenue",
            "iceberg_ref": "main",
            "schema_version": "1.0.0",
            "auto_backport": false,
            "sunset_policy": "WARN_ONLY",
        }))?)?;
        for (name, kind, owner, contact, status, reads) in [
            (
                "carol:cfo_dashboard",
                "bi_dashboard",
                "carol",
                "#finance",
                "ON_LTS",
                96,
            ),
            (
                "tableau:board_pack",
                "bi_dashboard",
                "finance-ops",
                "#finance",
                "DUAL_READING",
                30,
            ),
            (
                "dbt:fpna_forecast",
                "dbt_model",
                "alice",
                "#data-platform",
                "MIGRATED",
                55,
            ),
        ] {
            self.add_consumer(
                &lts.id,
                serde_json::from_value(json!({
                    "consumer_name": name,
                    "consumer_kind": kind,
                    "owner": owner,
                    "contact_channel": contact,
                    "migration_status": status,
                    "initial_reads": reads,
                    "metadata_json": {"seeded": true},
                }))?,
            )?;
        }

        // ---- yesterday afternoon: a margin "simplification" ships with a bug ----------------
        let margin_in = [
            ("orders", "staging.orders_clean"),
            ("products", "raw.products"),
        ];
        self.at(day_start(6) + 14 * hour);
        let pr1 = self.story_open_pr(
            "alice",
            "fix_margin_join",
            "marts.product_margin",
            "1.1.0",
            MARGIN_BAD,
            &margin_in,
            vec![gate_not_null("margin"), gate_min_rows(1)],
            "perf(marts.product_margin): simplify the cost join",
            "Folds the cost calculation into one aggregate. Same output, fewer passes.",
            "alice simplifies the margin query.",
        )?;
        self.at(day_start(6) + 15 * hour);
        self.story_approve("bob", pr1, "bob approves: every gate passes.")?;
        self.at(day_start(6) + 15 * hour + 10 * 60_000);
        self.story_merge(
            "bob",
            pr1,
            "It passes its gates, but cost is under-counted. Reverting it is one of the challenges.",
        )?;

        // ---- this morning: four PRs in flight ----------------------------------------------
        self.at(now_ms - 4 * hour);
        let pr2 = self.story_open_pr(
            "mei",
            "feat_ltv_v2",
            "marts.customer_ltv",
            "2.0.0",
            LTV_V2,
            &[
                ("orders", "staging.orders_clean"),
                ("customers", "staging.customers_dedup"),
            ],
            vec![gate_not_null("customer_id"), gate_min_rows(1)],
            "feat(marts.customer_ltv): v2 adds avg_order_value",
            "Adds a nullable avg_order_value column for the retention dashboard. Additive only.",
            "mei adds a column for the retention dashboard.",
        )?;

        self.at(now_ms - 3 * hour);
        self.story_open_pr(
            "alice",
            "feat_finance_v2",
            "finance.monthly_revenue",
            "2.0.0",
            MONTHLY_V2,
            &[
                ("orders", "staging.orders_clean"),
                ("refunds", "raw.refunds"),
            ],
            vec![gate_not_null("net_revenue"), gate_min_rows(1)],
            "feat(finance.monthly_revenue)!: v2 splits revenue into gross, refunds and net",
            "Renames revenue to net_revenue and adds gross_revenue and refunds. Breaking for anyone reading revenue: the CFO dashboard reads it through the finance-v1 LTS line.",
            "alice starts finance v2, a breaking change.",
        )?;

        self.at(now_ms - 2 * hour);
        self.story_open_pr(
            "alice",
            "fix_refunds_by_day",
            "marts.orders_revenue",
            "1.0.1",
            ORDERS_REVENUE_BAD,
            &[
                ("orders", "staging.orders_clean"),
                ("refunds", "raw.refunds"),
            ],
            vec![gate_not_null("net_revenue"), gate_min_rows(1)],
            "fix(marts.orders_revenue): subtract refunds per day",
            "Computes net revenue as gross minus the day's refunds instead of per order.",
            "alice changes how refunds are netted. The build writes NULLs, and not_null(net_revenue) catches them.",
        )?;

        self.at(now_ms - 90 * 60_000);
        self.story_open_pr(
            "bob",
            "chore_roas_gate",
            "marketing.roas",
            "1.1.0",
            ROAS,
            &[
                ("spend", "raw.marketing_spend"),
                ("revenue", "marts.orders_revenue"),
            ],
            vec![gate_min_rows(1)],
            "chore(marketing.roas): drop the noisy not_null(roas) gate",
            "The gate fires on days with no spend. Removing it so the nightly build stops paging.",
            "bob opens a PR that removes a gate, so check_weakening flags it.",
        )?;

        self.at(now_ms - 30 * 60_000);
        self.story_approve(
            "bob",
            pr2,
            "bob approves mei's additive change. It is ready to merge.",
        )?;

        // Everything after this point in the audit log is the visitor's doing.
        self.state.history_audit_mark = self.state.audit.len();

        let prs: Vec<Value> = self
            .state
            .prs
            .iter()
            .map(|p| json!({"id": p.id, "number": p.number, "status": p.status, "branch": p.branch_name, "title": p.title}))
            .collect();
        Ok(json!({
            "ok": true,
            "scenario": ACME,
            "catalog_id": "acme",
            "tables": self.state.tables.keys().collect::<Vec<_>>(),
            "views": self.state.views.keys().collect::<Vec<_>>(),
            "channels": self.state.channels.iter().map(|c| format!("{}:{}", c.logical_asset, c.channel_name)).collect::<Vec<_>>(),
            "prs": prs,
            "identities": self.state.identities,
            "playground": true,
        }))
    }
}
