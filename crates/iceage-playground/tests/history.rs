//! The Acme scenario's simulated history (`GET /api/playground/history`): what it shows, and
//! that each step it shows really ran through the playground's rules.

use std::collections::BTreeSet;

use serde_json::{json, Value};

use iceage_playground::Playground;

/// 2025-12-21T07:33:20Z: a fixed clock so runs are reproducible.
const T0: i64 = 1_766_302_400_000;
const DAY: i64 = 86_400_000;

fn call(pg: &mut Playground, who: &str, method: &str, path: &str) -> (u16, Value) {
    let r = pg.handle(method, path, "", &json!({ "subject": who }).to_string());
    (r.status, r.body)
}

fn history(pg: &mut Playground) -> Value {
    let (s, body) = call(pg, "visitor", "GET", "/api/playground/history");
    assert_eq!(s, 200, "{body}");
    body
}

fn events(h: &Value) -> &Vec<Value> {
    h["events"].as_array().unwrap()
}

fn kinds<'a>(h: &'a Value, kind: &str) -> Vec<&'a Value> {
    events(h).iter().filter(|e| e["kind"] == kind).collect()
}

#[test]
fn acme_history_spans_weeks_and_shows_the_team() {
    let mut pg = Playground::new_at("acme", T0).unwrap();
    let h = history(&mut pg);
    assert_eq!(h["simulated"], true);
    assert!(h["caption"].as_str().unwrap().contains("simulated"));

    let evs = events(&h);
    let ts: Vec<i64> = evs.iter().map(|e| e["ts_ms"].as_i64().unwrap()).collect();
    assert!(
        ts.windows(2).all(|w| w[0] <= w[1]),
        "events are in time order"
    );
    let span_days = (ts[ts.len() - 1] - ts[0]) / DAY;
    assert!(span_days >= 41, "history spans {span_days} days");

    // A daily scheduled build on main, most days.
    assert!(
        kinds(&h, "scheduled_build").len() >= 40,
        "a build every day"
    );
    assert_eq!(kinds(&h, "bootstrap").len(), 1);

    // Everyone who acts, plus the scheduler and the outside engine.
    let actors: BTreeSet<&str> = evs.iter().map(|e| e["actor"].as_str().unwrap()).collect();
    for who in ["alice", "ken", "mei", "bob", "dave", "scheduler", "spark"] {
        assert!(
            actors.contains(who),
            "{who} acts in the history: {actors:?}"
        );
    }

    // Reviews come from someone other than the author.
    for m in kinds(&h, "pr_merge") {
        let author = m["author"].as_str().unwrap();
        let approvers: Vec<&str> = m["approvers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap())
            .collect();
        assert!(!approvers.is_empty(), "{m}");
        assert!(!approvers.contains(&author), "{m}");
    }
    assert!(kinds(&h, "pr_merge").len() >= 6);

    // The collaboration beats.
    let refused = kinds(&h, "self_approval_refused");
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0]["actor"], "bob");
    let blocked = kinds(&h, "merge_refused");
    assert!(blocked.iter().any(|e| e["checks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["ok"] == false && c["name"].as_str().unwrap().contains("min_rows"))));
    assert!(kinds(&h, "pr_closed")
        .iter()
        .all(|e| e["reason"].as_str().is_some_and(|r| !r.is_empty())));
    let updates = kinds(&h, "pr_update");
    assert!(updates.len() >= 2, "a PR rebuilt because main moved");

    let revert = kinds(&h, "revert");
    assert_eq!(revert.len(), 1);
    assert_eq!(revert[0]["actor"], "dave");
    assert!(revert[0]["reason"].as_str().is_some_and(|r| !r.is_empty()));

    let ext = kinds(&h, "external_write");
    assert_eq!(ext.len(), 1);
    assert_eq!(ext[0]["actor"], "spark");
    assert_eq!(ext[0]["lane"], "main");
    // The scheduler then left that table alone rather than overwrite it.
    assert!(kinds(&h, "scheduled_build").iter().any(|e| e["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n.as_str().unwrap().contains("UNMANAGED_WRITE"))));

    // LTS: cut, then backported by someone other than the fix's author.
    assert_eq!(kinds(&h, "lts_cut").len(), 2);
    let backport = kinds(&h, "backport");
    assert_eq!(backport.len(), 1);
    let fix_author = kinds(&h, "pr_merge")
        .into_iter()
        .find(|e| e["lane"] == "main" && e["from_lane"] == "fix_roas_net_v2")
        .map(|e| e["author"].as_str().unwrap().to_string())
        .expect("the ROAS fix merged");
    assert_ne!(backport[0]["actor"].as_str().unwrap(), fix_author);
    assert_eq!(kinds(&h, "tag").len(), 1);

    // Nothing in the seeded history counts as the visitor's own work.
    assert!(evs.iter().all(|e| e.get("live").is_none_or(|l| l == false)));
    let (_, ch) = call(&mut pg, "visitor", "GET", "/api/playground/challenges");
    assert_eq!(ch["completed"], 0, "{ch:#}");
}

#[test]
fn acme_history_tables_match_the_catalog() {
    let mut pg = Playground::new_at("acme", T0).unwrap();
    // The LTS ref kept the v1 contract while main moved on to v2.1 (aov and cost_per_order).
    let main_cols: Vec<String> = pg
        .relation_data("exec.kpi_daily")
        .unwrap()
        .0
        .into_iter()
        .map(|f| f.name)
        .collect();
    assert!(main_cols.contains(&"aov".to_string()), "{main_cols:?}");
    assert!(
        main_cols.contains(&"cost_per_order".to_string()),
        "{main_cols:?}"
    );
    let t = &pg.state.tables["exec.kpi_daily"];
    let lts = t
        .snapshot(t.ref_snapshot_id("kpi_lts_v1").expect("kpi_lts_v1 ref"))
        .unwrap();
    let lts_cols: Vec<String> = t
        .schema(lts.schema_id)
        .unwrap()
        .fields
        .iter()
        .map(|f| f.name.clone())
        .collect();
    assert!(!lts_cols.contains(&"aov".to_string()), "{lts_cols:?}");
    assert!(
        !lts_cols.contains(&"cost_per_order".to_string()),
        "{lts_cols:?}"
    );
    assert!(lts.summary.contains_key("iceage.backport-source-snapshot"));
    let h = history(&mut pg);
    let cut = kinds(&h, "lts_cut")
        .into_iter()
        .find(|e| e["lane"] == "kpi_lts_v1")
        .expect("kpi LTS cut");
    assert!(cut["ts_ms"].as_i64().unwrap() < T0 - 30 * DAY);
}

#[test]
fn visitor_actions_join_the_history() {
    let mut pg = Playground::new_at("acme", T0).unwrap();
    let before = events(&history(&mut pg)).len();
    let (s, body) = call(
        &mut pg,
        "visitor",
        "POST",
        "/api/playground/challenges/rollback/show-me",
    );
    assert_eq!(s, 200, "{body}");
    let h = history(&mut pg);
    let evs = events(&h);
    assert!(evs.len() > before);
    let live: Vec<&Value> = evs.iter().filter(|e| e["live"] == true).collect();
    assert!(live.iter().any(|e| e["kind"] == "revert"), "{live:#?}");
}

#[test]
fn starter_has_no_history() {
    let mut pg = Playground::new_at("starter", T0).unwrap();
    let h = history(&mut pg);
    assert!(events(&h).is_empty(), "{h:#}");
}
