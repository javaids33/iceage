//! End-to-end flows through `handle()`, the same entry point the browser uses.

use serde_json::{json, Value};

use iceage_playground::model::Cell;
use iceage_playground::{import_state_json, Playground, NOT_AVAILABLE};

/// 2025-12-21T07:33:20Z: a fixed clock so runs are reproducible.
const T0: i64 = 1_766_302_400_000;

fn call(pg: &mut Playground, who: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let r = pg.handle(method, path, &body, &json!({ "subject": who }).to_string());
    (r.status, r.body)
}

fn get(pg: &mut Playground, who: &str, path: &str) -> Value {
    let (status, body) = call(pg, who, "GET", path, Value::Null);
    assert_eq!(status, 200, "GET {path}: {body}");
    body
}

fn pr_status(pg: &mut Playground, n: i64) -> String {
    get(pg, "visitor", &format!("/api/prs/{n}"))["status"]
        .as_str()
        .unwrap()
        .to_string()
}

/// The number of the latest PR on `branch` (Acme's PR numbers include its seeded history).
fn pr_no(pg: &Playground, branch: &str) -> i64 {
    pg.state
        .prs
        .iter()
        .rev()
        .find(|p| p.branch_name == branch)
        .unwrap_or_else(|| panic!("no PR on {branch}"))
        .number
}

fn denied(pg: &Playground, action: &str) -> Vec<Value> {
    pg.state
        .audit
        .iter()
        .filter(|e| e.outcome == "DENIED" && e.action == action)
        .map(|e| e.details_json.clone())
        .collect()
}

fn columns(pg: &Playground, fqn: &str) -> Vec<String> {
    pg.relation_data(fqn)
        .unwrap()
        .0
        .into_iter()
        .map(|f| f.name)
        .collect()
}

fn num(c: &Cell) -> f64 {
    match c {
        Cell::Float(x) => *x,
        Cell::Int(x) => *x as f64,
        other => panic!("not a number: {other:?}"),
    }
}

fn column_sum(pg: &Playground, fqn: &str, col: &str) -> f64 {
    let (fields, rows) = pg.relation_data(fqn).unwrap();
    let i = fields.iter().position(|f| f.name == col).unwrap();
    rows.iter().map(|r| num(&r[i])).sum()
}

fn challenge(pg: &mut Playground, id: &str) -> Value {
    let all = get(pg, "visitor", "/api/playground/challenges");
    all["challenges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .cloned()
        .unwrap()
}

fn assert_done(pg: &mut Playground, id: &str) {
    let c = challenge(pg, id);
    assert_eq!(c["done"], true, "challenge {id} not done: {c:#}");
}

// ---------------------------------------------------------------------------
// Starter: the product's seed-multibranch demo
// ---------------------------------------------------------------------------

#[test]
fn starter_seed_matches_the_product_demo() {
    let mut pg = Playground::new_at("starter", T0).unwrap();
    let prs = get(&mut pg, "visitor", "/api/prs");
    let prs = prs.as_array().unwrap();
    assert_eq!(prs.len(), 2);
    // Newest first.
    assert_eq!(prs[1]["number"], 1);
    assert_eq!(prs[1]["status"], "READY");
    assert_eq!(prs[0]["number"], 2);
    assert_eq!(prs[0]["status"], "CHECKS_FAILING");
    let t = &pg.state.tables["mart.orders_revenue"];
    for r in [
        "main",
        "lts_v1",
        "release_v1_0",
        "feat_v2_enrichment",
        "hotfix_bad_nulls",
    ] {
        assert!(t.refs.contains_key(r), "missing ref {r}");
    }
    assert_eq!(t.refs["release_v1_0"].ref_type, "tag");
    assert_eq!(
        columns(&pg, "mart.orders_revenue_v1_lts"),
        ["day", "orders", "revenue"]
    );
    // The seed route reseeds and is audited.
    let (s, body) = call(
        &mut pg,
        "data-engineer",
        "POST",
        "/api/demo/seed-multibranch",
        json!({}),
    );
    assert_eq!(s, 200, "{body}");
    assert_eq!(body["sail_used"], false);
    assert_eq!(body["prs"].as_array().unwrap().len(), 2);
    assert!(pg
        .state
        .audit
        .iter()
        .any(|e| e.action == "demo.seed_multibranch"));
}

#[test]
fn engineer_closes_only_their_own_pr_and_a_closed_pr_stays_closed() {
    let mut pg = Playground::new_at("starter", T0).unwrap();
    // Make PR 1 the engineer's own; PR 2 keeps its other author.
    let i = pg.state.pr_index("1").unwrap();
    pg.state.prs[i].author = "data-engineer".to_string();
    assert_ne!(
        pg.state.prs[pg.state.pr_index("2").unwrap()].author,
        "data-engineer"
    );

    let (s, body) = call(
        &mut pg,
        "data-engineer",
        "POST",
        "/api/prs/2/close",
        json!({}),
    );
    assert_eq!(s, 403, "{body}");
    assert_eq!(body["code"], "FORBIDDEN");
    assert!(body["error"]
        .as_str()
        .unwrap()
        .contains("only pull requests it opened"));
    assert_eq!(denied(&pg, "pr.close").len(), 1);
    let (s, _) = call(
        &mut pg,
        "data-engineer",
        "POST",
        "/api/prs/2/close",
        json!({"reject": true}),
    );
    assert_eq!(s, 403);
    assert_eq!(denied(&pg, "pr.reject").len(), 1);
    assert_ne!(pr_status(&mut pg, 2), "CLOSED");

    let (s, body) = call(
        &mut pg,
        "data-engineer",
        "POST",
        "/api/prs/1/close",
        json!({}),
    );
    assert_eq!(s, 200, "{body}");
    assert_eq!(pr_status(&mut pg, 1), "CLOSED");

    // Closing a PR that is already closed is refused.
    let (s, body) = call(
        &mut pg,
        "data-engineer",
        "POST",
        "/api/prs/1/close",
        json!({}),
    );
    assert_eq!(s, 409, "{body}");

    // An approver may close someone else's PR.
    let (s, body) = call(
        &mut pg,
        "release-reviewer",
        "POST",
        "/api/prs/2/close",
        json!({}),
    );
    assert_eq!(s, 200, "{body}");
    assert_eq!(pr_status(&mut pg, 2), "CLOSED");
}

#[test]
fn starter_full_flow() {
    let mut pg = Playground::new_at("starter", T0).unwrap();

    // The quarantined hotfix cannot merge: 422 GUARDRAIL_BLOCKED, and the refusal is audited.
    let (s, body) = call(
        &mut pg,
        "release-reviewer",
        "POST",
        "/api/prs/2/merge",
        Value::Null,
    );
    assert_eq!(s, 422, "{body}");
    assert_eq!(body["code"], "GUARDRAIL_BLOCKED");
    assert!(body["error"]
        .as_str()
        .unwrap()
        .starts_with("Blocked by guardrails: "));
    let d = denied(&pg, "pr.merge");
    assert_eq!(d.len(), 1);
    assert_eq!(d[0]["code"], "GUARDRAIL_BLOCKED");

    // An engineer may not approve at all.
    let (s, _) = call(
        &mut pg,
        "data-engineer",
        "POST",
        "/api/prs/1/approve",
        json!({}),
    );
    assert_eq!(s, 403);

    // The author may not approve their own PR.
    let (s, body) = call(
        &mut pg,
        "iceage-release-bot",
        "POST",
        "/api/prs/1/approve",
        json!({}),
    );
    assert_eq!(s, 403, "{body}");
    assert!(body["error"].as_str().unwrap().contains(
        "self-approval forbidden: PR #1 author 'iceage-release-bot' cannot approve their own PR"
    ));

    // Naming somebody else as approver is refused too: approvals are recorded under the caller.
    let (s, body) = call(
        &mut pg,
        "release-reviewer",
        "POST",
        "/api/prs/1/approve",
        json!({"approver": "someone-else"}),
    );
    assert_eq!(s, 403, "{body}");
    assert!(body["error"]
        .as_str()
        .unwrap()
        .contains("does not match the authenticated identity"));

    // The reviewer merges the feature PR.
    let (s, body) = call(
        &mut pg,
        "release-reviewer",
        "POST",
        "/api/prs/1/merge",
        Value::Null,
    );
    assert_eq!(s, 200, "{body}");
    assert_eq!(body["status"], "MERGED");
    assert!(columns(&pg, "mart.orders_revenue").contains(&"avg_order_value".to_string()));
    assert!(!pg.state.tables["mart.orders_revenue"]
        .refs
        .contains_key("feat_v2_enrichment"));

    // Backport v2 to the LTS line: the compat view keeps the v1 contract.
    let (s, body) = call(
        &mut pg,
        "data-engineer",
        "POST",
        "/api/channels/v1-lts/backport",
        json!({}),
    );
    assert_eq!(s, 200, "{body}");
    assert_eq!(
        columns(&pg, "mart.orders_revenue_v1_lts"),
        ["day", "orders", "revenue"]
    );

    // Revert needs a reason in the playground, and the Approver role.
    let path = "/api/catalogs/site-a/tables/mart.orders_revenue/revert";
    let (s, _) = call(
        &mut pg,
        "data-engineer",
        "POST",
        path,
        json!({"reason": "x"}),
    );
    assert_eq!(s, 403);
    let (s, body) = call(&mut pg, "release-reviewer", "POST", path, json!({}));
    assert_eq!(s, 400, "{body}");
    let (s, body) = call(
        &mut pg,
        "release-reviewer",
        "POST",
        path,
        json!({"reason": "roll v2 back while finance checks avg_order_value"}),
    );
    assert_eq!(s, 200, "{body}");
    assert_eq!(
        columns(&pg, "mart.orders_revenue"),
        ["day", "orders", "revenue"]
    );
    assert_eq!(
        pg.main_manifest("mart.orders_revenue").unwrap().version,
        "1.0.0"
    );

    // The audit chain verifies, and tampering is detected.
    let v = get(&mut pg, "visitor", "/api/audit-events/verify");
    assert_eq!(v["valid"], true, "{v}");
    assert!(v["total_events"].as_u64().unwrap() >= 6);
    let mut tampered = Playground::from_state(pg.state.clone());
    tampered.state.audit[1].details_json = json!({"edited": true});
    let v = tampered.verify_audit();
    assert!(!v.valid);
    assert_eq!(
        v.broken_event_id.as_deref(),
        Some(pg.state.audit[1].id.as_str())
    );
}

#[test]
fn pr_goes_out_of_date_and_update_branch_rebuilds_it() {
    let mut pg = Playground::new_at("starter", T0).unwrap();
    // Another change lands on main first.
    let (s, body) = call(
        &mut pg,
        "data-engineer",
        "POST",
        "/api/prs",
        json!({
            "title": "chore: order by day descending",
            "target": "mart.orders_revenue",
            "version": "1.0.1",
            "inputs": {"orders": "raw.orders"},
            "code": "SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day DESC",
            "gates": [{"check": "not_null", "column": "revenue"}, {"check": "min_rows", "value": 1}],
        }),
    );
    assert_eq!(s, 200, "{body}");
    let n = body["number"].as_i64().unwrap();
    assert_eq!(n, 3);
    let (s, body) = call(
        &mut pg,
        "release-reviewer",
        "POST",
        &format!("/api/prs/{n}/approve"),
        json!({}),
    );
    assert_eq!(s, 200, "{body}");
    let (s, body) = call(
        &mut pg,
        "release-reviewer",
        "POST",
        &format!("/api/prs/{n}/merge"),
        Value::Null,
    );
    assert_eq!(s, 200, "{body}");

    // PR #1 was built against the old main.
    assert_eq!(pr_status(&mut pg, 1), "OUT_OF_DATE");
    let (s, body) = call(
        &mut pg,
        "release-reviewer",
        "POST",
        "/api/prs/1/merge",
        Value::Null,
    );
    assert_eq!(s, 409, "{body}");
    assert_eq!(denied(&pg, "pr.merge").len(), 1);

    let (s, body) = call(
        &mut pg,
        "data-engineer",
        "POST",
        "/api/prs/1/update-branch",
        Value::Null,
    );
    assert_eq!(s, 200, "{body}");
    let st = pr_status(&mut pg, 1);
    assert_ne!(st, "OUT_OF_DATE");
    if st != "READY" {
        let (s, body) = call(
            &mut pg,
            "release-reviewer",
            "POST",
            "/api/prs/1/approve",
            json!({}),
        );
        assert_eq!(s, 200, "{body}");
    }
    let (s, body) = call(
        &mut pg,
        "release-reviewer",
        "POST",
        "/api/prs/1/merge",
        Value::Null,
    );
    assert_eq!(s, 200, "{body}");
}

#[test]
fn admin_fast_forward_is_refused_while_the_branch_has_an_open_pr() {
    let mut pg = Playground::new_at("starter", T0).unwrap();
    let path =
        "/api/catalogs/site-a/tables/mart.orders_revenue/branches/hotfix_bad_nulls/fast-forward";
    let (s, _) = call(&mut pg, "release-reviewer", "POST", path, json!({}));
    assert_eq!(s, 403);
    let (s, body) = call(&mut pg, "platform-admin", "POST", path, json!({}));
    assert_eq!(s, 409, "{body}");
    assert!(body["error"]
        .as_str()
        .unwrap()
        .contains("belongs to open PR #2"));
    assert_eq!(denied(&pg, "branch.fast_forward").len(), 2);
}

#[test]
fn server_only_routes_answer_501_and_unknown_routes_404() {
    let mut pg = Playground::new_at("starter", T0).unwrap();
    let (s, body) = call(
        &mut pg,
        "platform-admin",
        "POST",
        "/api/git-repos",
        json!({}),
    );
    assert_eq!(s, 501);
    assert_eq!(body, json!({ "error": NOT_AVAILABLE }));
    let (s, _) = call(
        &mut pg,
        "platform-admin",
        "GET",
        "/api/no-such-thing",
        Value::Null,
    );
    assert_eq!(s, 404);
    // Viewers cannot write.
    let (s, _) = call(&mut pg, "visitor", "POST", "/api/prs/1/merge", Value::Null);
    assert_eq!(s, 403);
    let about = get(&mut pg, "visitor", "/api/playground/about");
    assert!(about["notice"]
        .as_str()
        .unwrap()
        .contains("not the real storage stack"));
}

#[test]
fn exported_state_forks_instead_of_sharing() {
    let mut a = Playground::new_at("acme", T0).unwrap();
    let exported = get(&mut a, "visitor", "/api/playground/state").to_string();
    let mut b = Playground::from_state(import_state_json(&exported).unwrap());
    b.clock_ms = Some(T0);
    assert_eq!(
        get(&mut a, "visitor", "/api/prs"),
        get(&mut b, "visitor", "/api/prs")
    );

    // A change in the fork does not touch the original.
    let ltv = pr_no(&a, "feat_ltv_v2");
    let (s, body) = call(
        &mut b,
        "bob",
        "POST",
        &format!("/api/prs/{ltv}/merge"),
        Value::Null,
    );
    assert_eq!(s, 200, "{body}");
    assert_eq!(pr_status(&mut b, ltv), "MERGED");
    assert_eq!(pr_status(&mut a, ltv), "READY");

    // Import through the route replaces only this instance's state.
    let (s, _) = call(
        &mut a,
        "visitor",
        "POST",
        "/api/playground/state",
        json!({"format": "nope"}),
    );
    assert_eq!(s, 400);
    assert!(import_state_json("{\"format\":\"other\"}").is_err());
}

#[test]
fn reset_and_switch_scenario() {
    let mut pg = Playground::new_at("acme", T0).unwrap();
    assert_eq!(
        get(&mut pg, "visitor", "/api/playground/scenarios")["current"],
        "acme"
    );
    let ltv = pr_no(&pg, "feat_ltv_v2");
    let (s, _) = call(
        &mut pg,
        "bob",
        "POST",
        &format!("/api/prs/{ltv}/merge"),
        Value::Null,
    );
    assert_eq!(s, 200);
    let (s, body) = call(
        &mut pg,
        "visitor",
        "POST",
        "/api/playground/reset",
        json!({"scenario": "starter"}),
    );
    assert_eq!(s, 200, "{body}");
    assert_eq!(pg.state.scenario, "starter");
    assert_eq!(
        get(&mut pg, "visitor", "/api/playground/challenges")["challenges"],
        json!([])
    );
    let (s, _) = call(
        &mut pg,
        "visitor",
        "POST",
        "/api/playground/reset",
        json!({"scenario": "acme"}),
    );
    assert_eq!(s, 200);
    assert_eq!(pr_status(&mut pg, ltv), "READY");
    let (s, _) = call(
        &mut pg,
        "visitor",
        "POST",
        "/api/playground/reset",
        json!({"scenario": "nope"}),
    );
    assert_eq!(s, 400);
}

// ---------------------------------------------------------------------------
// Acme Corp
// ---------------------------------------------------------------------------

#[test]
fn acme_seed_is_consistent() {
    let mut pg = Playground::new_at("acme", T0).unwrap();
    assert_eq!(pg.state.tables.len(), 13);
    assert!(pg
        .state
        .views
        .contains_key("finance.monthly_revenue_v1_lts"));
    let ids = get(&mut pg, "visitor", "/api/playground/identities");
    let subjects: Vec<&str> = ids["identities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["subject"].as_str().unwrap())
        .collect();
    assert_eq!(
        subjects,
        ["alice", "ken", "mei", "bob", "dave", "carol", "watchbot"]
    );

    let statuses: Vec<(String, String)> = pg
        .state
        .prs
        .iter()
        .map(|p| (p.branch_name.clone(), p.status.clone()))
        .collect();
    assert_eq!(
        statuses,
        [
            // Seven weeks of history...
            ("feat_kpi_v2".to_string(), "MERGED".to_string()),
            ("feat_kpi_cpo".into(), "REJECTED".into()),
            ("feat_kpi_cpo_v2".into(), "MERGED".into()),
            ("fix_roas_net".into(), "REJECTED".into()),
            ("fix_roas_net_v2".into(), "MERGED".into()),
            ("chore_dedup_null_ids".into(), "MERGED".into()),
            ("perf_ltv_join".into(), "MERGED".into()),
            // ...then yesterday and today.
            ("fix_margin_join".into(), "MERGED".into()),
            ("feat_ltv_v2".into(), "READY".into()),
            ("feat_finance_v2".into(), "AWAITING_REVIEW".into()),
            ("fix_refunds_by_day".into(), "CHECKS_FAILING".into()),
            ("chore_roas_gate".into(), "AWAITING_REVIEW".into()),
        ]
    );
    let p3 = &pg.state.prs[pr_no(&pg, "feat_finance_v2") as usize - 1];
    let msgs: Vec<&str> = p3
        .diff_summary
        .guardrails
        .as_ref()
        .unwrap()
        .violations
        .iter()
        .map(|v| v.message.as_str())
        .collect();
    assert!(
        msgs.iter().any(|m| m.contains("schema change (breaking)")),
        "{msgs:?}"
    );
    assert!(!pg.state.prs[pr_no(&pg, "chore_roas_gate") as usize - 1]
        .diff_summary
        .weakened_checks
        .is_empty());

    // Sums reconcile: finance revenue = daily net revenue = paid orders - refunds.
    let finance = column_sum(&pg, "finance.monthly_revenue", "revenue");
    let net = column_sum(&pg, "marts.orders_revenue", "net_revenue");
    let gross = column_sum(&pg, "marts.orders_revenue", "gross_revenue");
    let refunds = column_sum(&pg, "raw.refunds", "amount");
    let paid = column_sum(&pg, "staging.orders_clean", "amount");
    assert!((finance - net).abs() < 1e-9, "{finance} vs {net}");
    assert!((gross - paid).abs() < 1e-9);
    assert!((gross - refunds - net).abs() < 1e-9);
    assert_eq!(
        column_sum(&pg, "finance.monthly_revenue", "orders"),
        column_sum(&pg, "marts.orders_revenue", "orders")
    );
    // Test orders are filtered and the duplicate customer is deduped.
    assert_eq!(pg.relation_data("raw.orders").unwrap().1.len(), 30);
    assert_eq!(
        pg.relation_data("staging.orders_clean").unwrap().1.len(),
        28
    );
    assert_eq!(pg.relation_data("raw.customers").unwrap().1.len(), 11);
    assert_eq!(
        pg.relation_data("staging.customers_dedup").unwrap().1.len(),
        10
    );
    // ROAS ties out to spend and revenue.
    let kpi_net = column_sum(&pg, "exec.kpi_daily", "net_revenue");
    assert!((kpi_net - net).abs() < 1e-9);

    // History, tag and LTS line.
    let fin = &pg.state.tables["finance.monthly_revenue"];
    assert_eq!(fin.refs["fy2026_close"].ref_type, "tag");
    assert!(fin.refs.contains_key("lts_v1"));
    for t in pg.state.tables.values() {
        assert!(t.snapshots.len() >= 2, "{} has no history", t.fqn);
    }
    let ch = get(&mut pg, "visitor", "/api/channels/finance-v1");
    assert_eq!(ch["consumers"].as_array().unwrap().len(), 3);

    // Lineage: everything downstream of raw.refunds.
    let br = get(
        &mut pg,
        "carol",
        "/api/catalogs/acme/lineage/blast-radius/raw.refunds",
    );
    let text = br.to_string();
    for t in [
        "marts.orders_revenue",
        "finance.monthly_revenue",
        "finance.monthly_revenue_v1_lts",
        "marketing.roas",
        "exec.kpi_daily",
    ] {
        assert!(
            text.contains(t),
            "blast radius of raw.refunds misses {t}: {br}"
        );
    }
    assert!(!text.contains("marts.product_margin"));

    let v = get(&mut pg, "visitor", "/api/audit-events/verify");
    assert_eq!(v["valid"], true, "{v}");
}

#[test]
fn acme_challenges_by_hand() {
    let mut pg = Playground::new_at("acme", T0).unwrap();
    let all = get(&mut pg, "visitor", "/api/playground/challenges");
    assert_eq!(all["total"], 5);
    assert_eq!(all["completed"], 0);

    let (ltv, nulls, roas) = (
        pr_no(&pg, "feat_ltv_v2"),
        pr_no(&pg, "fix_refunds_by_day"),
        pr_no(&pg, "chore_roas_gate"),
    );
    // 1. Ship LTV v2 without breaking finance.
    let merge = format!("/api/prs/{ltv}/merge");
    let (s, _) = call(&mut pg, "alice", "POST", &merge, Value::Null);
    assert_eq!(s, 403, "engineers cannot merge");
    let (s, body) = call(&mut pg, "bob", "POST", &merge, Value::Null);
    assert_eq!(s, 200, "{body}");
    assert_done(&mut pg, "ltv");

    // 2. Nulls: find the PR, see the refusal, reject it.
    get(&mut pg, "bob", &format!("/api/prs/{nulls}"));
    let (s, body) = call(
        &mut pg,
        "bob",
        "POST",
        &format!("/api/prs/{nulls}/merge"),
        Value::Null,
    );
    assert_eq!(s, 422, "{body}");
    assert_eq!(body["code"], "GUARDRAIL_BLOCKED");
    assert!(body["error"]
        .as_str()
        .unwrap()
        .contains("not_null(net_revenue)"));
    let (s, body) = call(
        &mut pg,
        "alice",
        "POST",
        &format!("/api/prs/{nulls}/close"),
        json!({"reason": "nulls"}),
    );
    assert_eq!(s, 200, "{body}");
    assert_done(&mut pg, "nulls");

    // 3. Self-approval.
    get(&mut pg, "bob", &format!("/api/prs/{roas}"));
    let approve = format!("/api/prs/{roas}/approve");
    let (s, body) = call(&mut pg, "bob", "POST", &approve, json!({}));
    assert_eq!(s, 403, "{body}");
    assert!(body["error"]
        .as_str()
        .unwrap()
        .contains("self-approval forbidden"));
    assert!(!challenge(&mut pg, "self-approve")["done"]
        .as_bool()
        .unwrap());
    let (s, body) = call(&mut pg, "dave", "POST", &approve, json!({}));
    assert_eq!(s, 200, "{body}");
    assert_eq!(body["status"], "READY");
    assert_done(&mut pg, "self-approve");

    // 4. Roll back the margin bug: rows and code together.
    get(
        &mut pg,
        "bob",
        "/api/catalogs/acme/tables/marts.product_margin",
    );
    assert_eq!(
        pg.main_manifest("marts.product_margin").unwrap().version,
        "1.1.0"
    );
    let path = "/api/catalogs/acme/tables/marts.product_margin/revert";
    let (s, _) = call(&mut pg, "bob", "POST", path, json!({}));
    assert_eq!(s, 400, "a reason is required");
    let (s, body) = call(
        &mut pg,
        "bob",
        "POST",
        path,
        json!({"reason": "cost is under-counted"}),
    );
    assert_eq!(s, 200, "{body}");
    assert_done(&mut pg, "rollback");

    // 5. Blast radius.
    get(&mut pg, "carol", "/api/catalogs/acme/lineage");
    get(
        &mut pg,
        "carol",
        "/api/catalogs/acme/lineage/blast-radius/raw.refunds",
    );
    get(
        &mut pg,
        "carol",
        "/api/catalogs/acme/tables/finance.monthly_revenue_v1_lts",
    );
    assert_done(&mut pg, "blast");

    let all = get(&mut pg, "visitor", "/api/playground/challenges");
    assert_eq!(all["completed"], 5);
    let v = get(&mut pg, "visitor", "/api/audit-events/verify");
    assert_eq!(v["valid"], true);
}

#[test]
fn acme_show_me_completes_every_challenge() {
    let mut pg = Playground::new_at("acme", T0).unwrap();
    for id in ["ltv", "nulls", "self-approve", "rollback", "blast"] {
        let (s, body) = call(
            &mut pg,
            "visitor",
            "POST",
            &format!("/api/playground/challenges/{id}/show-me"),
            Value::Null,
        );
        assert_eq!(s, 200, "{id}: {body}");
        assert_eq!(body["challenge"]["done"], true, "{id}: {body:#}");
    }
    // The expected refusals happened along the way, and were audited.
    assert!(denied(&pg, "pr.merge")
        .iter()
        .any(|d| d["code"] == "GUARDRAIL_BLOCKED"));
    assert!(denied(&pg, "pr.approve").iter().any(|d| d["reason"]
        .as_str()
        .unwrap()
        .contains("self-approval forbidden")));
    assert_eq!(
        get(&mut pg, "visitor", "/api/playground/challenges")["completed"],
        5
    );
    let (s, _) = call(
        &mut pg,
        "visitor",
        "POST",
        "/api/playground/challenges/nope/show-me",
        Value::Null,
    );
    assert_eq!(s, 404);
    assert_eq!(
        get(&mut pg, "visitor", "/api/audit-events/verify")["valid"],
        true
    );
}

#[test]
fn acme_breaking_finance_pr_needs_explicit_approval_and_then_breaks_the_compat_view() {
    let mut pg = Playground::new_at("acme", T0).unwrap();
    // alice's breaking v2 is held until someone other than alice approves it.
    let fin = pr_no(&pg, "feat_finance_v2");
    let (merge, approve) = (
        format!("/api/prs/{fin}/merge"),
        format!("/api/prs/{fin}/approve"),
    );
    let (s, body) = call(&mut pg, "bob", "POST", &merge, Value::Null);
    assert_eq!(s, 422, "{body}");
    assert!(body["error"]
        .as_str()
        .unwrap()
        .contains("schema change (breaking)"));
    let (s, body) = call(&mut pg, "bob", "POST", &approve, json!({}));
    assert_eq!(s, 200, "{body}");
    assert_eq!(body["status"], "READY");
    let (s, body) = call(&mut pg, "bob", "POST", &merge, Value::Null);
    assert_eq!(s, 200, "{body}");
    assert!(columns(&pg, "finance.monthly_revenue").contains(&"net_revenue".to_string()));
    // As in the product, the compat view selects its v1 columns from main, so dropping
    // `revenue` breaks it. That is what the explicit approval was protecting; the lts_v1
    // branch itself still holds the v1 data.
    let (s, body) = call(
        &mut pg,
        "carol",
        "GET",
        "/api/catalogs/acme/tables/finance.monthly_revenue_v1_lts",
        Value::Null,
    );
    // The view's metadata still loads, but it has nothing to show.
    assert_eq!(s, 200, "{body}");
    assert!(body["preview"].is_null());
    let err = pg
        .relation_data("finance.monthly_revenue_v1_lts")
        .unwrap_err();
    assert!(
        err.to_string().contains("\"revenue\" no longer exists"),
        "{err}"
    );
    assert!(!challenge(&mut pg, "ltv")["checklist"][2]["done"]
        .as_bool()
        .unwrap());
    let fin = &pg.state.tables["finance.monthly_revenue"];
    let lts = fin.refs["lts_v1"].snapshot_id;
    let cols: Vec<String> = pg
        .snapshot_data("finance.monthly_revenue", lts)
        .unwrap()
        .0
        .into_iter()
        .map(|f| f.name)
        .collect();
    assert_eq!(cols, ["month", "region", "orders", "revenue"]);
}

#[test]
fn other_routes_respond_with_product_shapes() {
    let mut pg = Playground::new_at("acme", T0).unwrap();
    let tree = get(&mut pg, "carol", "/api/catalogs/acme/tree");
    assert!(tree.to_string().contains("monthly_revenue"));
    let detail = get(
        &mut pg,
        "carol",
        "/api/catalogs/acme/tables/marts.orders_revenue",
    );
    assert_eq!(detail["fqn"], "marts.orders_revenue");
    assert!(detail["snapshots"].as_array().unwrap().len() >= 3);
    assert_eq!(detail["active_code_status"], "SIGNED_VERIFIED");
    let lineage = get(&mut pg, "carol", "/api/catalogs/acme/lineage");
    assert!(lineage.to_string().contains("exec.kpi_daily"));

    // Ad-hoc SQL over every table and view, read-only.
    let (s, body) = call(
        &mut pg,
        "carol",
        "POST",
        "/api/catalogs/acme/tables/finance.monthly_revenue/sql",
        json!({"sql": "SELECT region, SUM(revenue) AS revenue FROM finance.monthly_revenue_v1_lts GROUP BY region ORDER BY region"}),
    );
    assert_eq!(s, 200, "{body}");
    let (s, _) = call(
        &mut pg,
        "carol",
        "POST",
        "/api/catalogs/acme/tables/raw.orders/sql",
        json!({"sql": "DELETE FROM raw.orders"}),
    );
    assert_eq!(s, 400);

    // Reproduce rebuilds main's snapshot from its pinned inputs.
    let (s, body) = call(
        &mut pg,
        "carol",
        "POST",
        "/api/catalogs/acme/tables/finance.monthly_revenue/reproduce",
        json!({}),
    );
    assert_eq!(s, 200, "{body}");

    // Check-in builds signed, gated code.
    let (s, _) = call(
        &mut pg,
        "carol",
        "POST",
        "/api/catalogs/acme/tables/marts.daily_orders/checkin",
        json!({"version": "1.0.0", "kind": "sql", "entrypoint": "query.sql", "code": "SELECT 1 AS x"}),
    );
    assert_eq!(s, 403);
    let (s, body) = call(
        &mut pg,
        "alice",
        "POST",
        "/api/catalogs/acme/tables/marts.daily_orders/checkin",
        json!({
            "version": "1.0.0", "kind": "sql", "entrypoint": "query.sql",
            "inputs": {"orders": "staging.orders_clean"},
            "code": "SELECT order_day AS day, COUNT(*) AS orders FROM {{orders}} GROUP BY order_day ORDER BY day",
            "gates": [{"check": "min_rows", "value": 1}],
        }),
    );
    assert_eq!(s, 200, "{body}");
    // Like the product, check-in opens a PR by default; its branch holds the build.
    assert_eq!(body["pr_number"], pg.state.prs.len() as i64);
    let head: i64 = body["snapshot_id"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        pg.snapshot_data("marts.daily_orders", head)
            .unwrap()
            .1
            .len(),
        7
    );

    for path in [
        "/api/guardrails",
        "/api/keys",
        "/api/audit-events",
        "/api/channels",
        "/api/healthz",
        "/api/auth/me",
        "/api/scheduler/status",
        "/api/workflows",
    ] {
        get(&mut pg, "dave", path);
    }
    // Guardrail edits are admin-only and audited.
    let (s, _) = call(
        &mut pg,
        "bob",
        "PUT",
        "/api/guardrails",
        json!({"scope": "ns:marts"}),
    );
    assert_eq!(s, 403);
    let (s, body) = call(
        &mut pg,
        "dave",
        "PUT",
        "/api/guardrails",
        json!({"scope": "ns:marts", "require_approvals": 2, "require_independent_approver": true}),
    );
    assert_eq!(s, 200, "{body}");
}

#[test]
fn a_bundle_signed_for_another_table_is_a_target_mismatch() {
    let pg = Playground::new_at("acme", T0).unwrap();
    let fqn = "marts.orders_revenue";
    let main = pg.state.tables[fqn].main_snapshot().unwrap().snapshot_id;
    let (_, code) = pg.find_code(fqn, main).unwrap();
    assert_eq!(pg.code_status(fqn, code), "SIGNED_VERIFIED");
    // The same validly signed bundle, copied onto a snapshot of a table it does not target.
    assert_eq!(pg.code_status("exec.kpi_daily", code), "TARGET_MISMATCH");
}

#[test]
fn an_agent_with_the_approver_role_cannot_merge() {
    let mut pg = Playground::new_at("acme", T0).unwrap();
    let ltv = pr_no(&pg, "feat_ltv_v2");
    let path = format!("/api/prs/{ltv}/merge");
    let (s, body) = call(&mut pg, "watchbot", "POST", &path, Value::Null);
    assert_eq!(s, 403, "{body}");
    assert_eq!(body["code"], "TOKEN_LIMITED");
    assert_eq!(pr_status(&mut pg, ltv), "READY");
    let (s, body) = call(&mut pg, "bob", "POST", &path, Value::Null);
    assert_eq!(s, 200, "{body}");
}
