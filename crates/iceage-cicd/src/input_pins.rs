//! Links between a PR and another team's change, kept in the state database's key-value store.
//!
//! - **Input pins.** A PR can be built on an input snapshot that is not on the input's `main`
//!   yet (an upstream PR's head). Such a PR must not merge until the upstream change is on `main`
//!   and the PR has been rebuilt on it (`update-branch`): [`check_pinned_inputs`].
//! - **Fixed notices.** A PR can name the upstream-change notices (alerts) it answers; merging it
//!   resolves them: [`resolve_fixed_notices`].
//!
//! The PR record itself is not changed, so these links work for every merge path that calls the
//! functions here.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use iceage_core::bundle::Manifest;
use iceage_core::pr_rules::is_open_status;
use iceage_core::{IceAgeError, Result};
use iceage_exec::runner::pin_external_inputs;
use iceage_storage::db::{AlertRecord, PullRequestRecord, StateDb};
use iceage_storage::iceberg::{IcebergRestClient, TableMetadata};

use crate::alerts::{AlertCategory, AlertEngine, AlertSeverity, NewAlert};

const PINS_PREFIX: &str = "pr_input_pins:";
/// Pins written before the PR exists, keyed by the branch it will be built on, so a PR is never
/// without its pins (see [`record_input_pins_for_branch`]).
pub const BRANCH_PINS_PREFIX: &str = "branch_input_pins:";
const FIXES_PREFIX: &str = "pr_fixes_notices:";
const REQUESTER_PREFIX: &str = "pr_requested_by:";
/// Most notices one PR may name.
pub const MAX_FIXED_NOTICES: usize = 20;
/// Alert category of upstream-change notices.
pub const NOTICE_CATEGORY: &str = "upstream_change";

#[derive(Debug, Serialize, Deserialize)]
struct PinRecord {
    /// The inputs the caller pinned: alias -> snapshot.
    pins: BTreeMap<String, i64>,
    /// The bundle's inputs: alias -> table.
    inputs: BTreeMap<String, String>,
    /// The PR's head snapshots when it was built on these pins (kept for reading old records).
    #[serde(default)]
    head_snapshots: serde_json::Value,
    /// The upstream PR in this instance whose head the pins name, when known.
    #[serde(default)]
    upstream_pr_id: Option<String>,
}

/// Current `main` snapshots of the manifest's inputs, with `requested` (alias -> snapshot) laid
/// over them. Refuses an alias that is not an input of the bundle.
pub async fn with_current_pins(
    rest: &IcebergRestClient,
    manifest: &Manifest,
    requested: &BTreeMap<String, i64>,
) -> Result<BTreeMap<String, i64>> {
    if let Some(alias) = requested.keys().find(|a| !manifest.inputs.contains_key(*a)) {
        let known: Vec<&str> = manifest.inputs.keys().map(String::as_str).collect();
        return Err(IceAgeError::InvalidInput(format!(
            "input {alias:?} is not an input of this bundle (inputs: {})",
            known.join(", ")
        )));
    }
    let mut pins = pin_external_inputs(rest, manifest).await?;
    pins.extend(requested.iter().map(|(a, id)| (a.clone(), *id)));
    Ok(pins)
}

fn pin_value(
    pins: &BTreeMap<String, i64>,
    inputs: &BTreeMap<String, String>,
    upstream_pr_id: Option<&str>,
) -> Result<serde_json::Value> {
    Ok(serde_json::to_value(PinRecord {
        pins: pins.clone(),
        inputs: inputs.clone(),
        head_snapshots: serde_json::Value::Null,
        upstream_pr_id: upstream_pr_id.map(str::to_string),
    })?)
}

/// Remember the pins of a PR that is about to be opened on `branch`. Written before the PR
/// exists, so a failure between opening it and [`record_input_pins`] cannot leave a PR that was
/// built on an upstream snapshot without the rule that keeps it from merging early.
pub fn record_input_pins_for_branch(
    db: &StateDb,
    branch: &str,
    pins: &BTreeMap<String, i64>,
    inputs: &BTreeMap<String, String>,
    upstream_pr_id: Option<&str>,
) -> Result<()> {
    db.put_kv(
        &format!("{BRANCH_PINS_PREFIX}{branch}"),
        &pin_value(pins, inputs, upstream_pr_id)?,
    )
}

/// Remember which inputs `pr` was built on pinned snapshots of, and of which upstream PR.
pub fn record_input_pins(
    db: &StateDb,
    pr: &PullRequestRecord,
    pins: &BTreeMap<String, i64>,
    inputs: &BTreeMap<String, String>,
    upstream_pr_id: Option<&str>,
) -> Result<()> {
    db.put_kv(
        &format!("{PINS_PREFIX}{}", pr.id),
        &pin_value(pins, inputs, upstream_pr_id)?,
    )?;
    db.delete_kv(&format!("{BRANCH_PINS_PREFIX}{}", pr.branch_name))?;
    Ok(())
}

/// Remember who asked an agent to open `pr_id`: their approval does not count as the person's
/// approval an agent's PR needs.
pub fn record_requested_by(db: &StateDb, pr_id: &str, who: &str) -> Result<()> {
    db.put_kv(
        &format!("{REQUESTER_PREFIX}{pr_id}"),
        &serde_json::json!(who),
    )
}

/// Remember who asked an agent to open the PR that will be built on `branch`, before it exists,
/// so the PR's first evaluation already knows that person cannot be its human approver.
pub fn record_requested_by_branch(db: &StateDb, branch: &str, who: &str) -> Result<()> {
    db.put_kv(
        &format!("{REQUESTER_PREFIX}branch:{branch}"),
        &serde_json::json!(who),
    )
}

/// Who asked an agent to open the PR `pr_id` on `branch`, if anyone.
/// A read error is returned, not taken as "nobody asked": the requester's approval must never
/// count because the record could not be read.
pub fn requested_by(db: &StateDb, pr_id: &str, branch: &str) -> Result<Option<String>> {
    for k in [
        format!("{REQUESTER_PREFIX}{pr_id}"),
        format!("{REQUESTER_PREFIX}branch:{branch}"),
    ] {
        if let Some(v) = db.get_kv(&k)? {
            return Ok(v.as_str().map(str::to_string));
        }
    }
    Ok(None)
}

/// Where one pinned input snapshot stands against its input table, and what to do next.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PinState {
    pub alias: String,
    pub table: String,
    /// Snapshot ids as strings: they do not fit a JavaScript number.
    pub pinned_snapshot_id: String,
    pub main_snapshot_id: Option<String>,
    /// `on_main`, `merged` (on main, which has moved on), `waiting` (on another branch),
    /// `orphaned` (on no branch), `expired` (gone from the table) or `unknown`.
    pub state: String,
    pub next_step: String,
}

/// Snapshot ids from `start` back through its parents.
fn ancestry(md: &TableMetadata, start: i64) -> Vec<i64> {
    let mut out = Vec::new();
    let mut cur = Some(start);
    while let Some(id) = cur {
        if out.contains(&id) {
            break;
        }
        out.push(id);
        cur = md.snapshot_by_id(id).and_then(|s| s.parent_snapshot_id);
    }
    out
}

/// Classify `pinned` against the table's `main` and its other branches and tags.
pub fn classify_pin(md: &TableMetadata, pinned: i64) -> (&'static str, String) {
    let main = md.current_snapshot().map(|s| s.snapshot_id);
    if main == Some(pinned) {
        return (
            "on_main",
            "Nothing to do: the pinned snapshot is the input's main.".into(),
        );
    }
    if md.snapshot_by_id(pinned).is_none() {
        return (
            "expired",
            "The pinned snapshot is no longer in the input table. Close this PR and check in \
             again, on main or pinned to a snapshot that exists."
                .into(),
        );
    }
    if main.is_some_and(|m| ancestry(md, m).contains(&pinned)) {
        return (
            "merged",
            "The pinned snapshot is on main and main has moved on since. Run update-branch to \
             rebuild on the latest main."
                .into(),
        );
    }
    let mut on: Vec<&str> = md
        .refs
        .iter()
        .filter(|(name, r)| {
            name.as_str() != "main"
                && if r.ref_type == "tag" {
                    r.snapshot_id == pinned
                } else {
                    ancestry(md, r.snapshot_id).contains(&pinned)
                }
        })
        .map(|(name, _)| name.as_str())
        .collect();
    on.sort_unstable();
    if !on.is_empty() {
        return (
            "waiting",
            format!(
                "The pinned snapshot is on {} and not on main yet. Wait for that change to \
                 merge, then run update-branch.",
                on.join(", ")
            ),
        );
    }
    (
        "orphaned",
        "The pinned snapshot is on no branch and not on main: the upstream change was rebuilt or \
         closed. Close this PR and check in again, pinned to the upstream change's new head or \
         built on main."
            .into(),
    )
}

/// The pins of `pr`, whether or not it was rebuilt since: a rebuild does not lift them (see
/// [`check_pinned_inputs`]).
fn pin_record(db: &StateDb, pr: &PullRequestRecord) -> Result<Option<PinRecord>> {
    let raw = match db.get_kv(&format!("{PINS_PREFIX}{}", pr.id))? {
        Some(r) => r,
        None => match db.get_kv(&format!("{BRANCH_PINS_PREFIX}{}", pr.branch_name))? {
            Some(r) => r,
            None => return Ok(None),
        },
    };
    serde_json::from_value::<PinRecord>(raw)
        .map(Some)
        .map_err(|e| {
            IceAgeError::Storage(format!("PR {} has unreadable input pins: {e}", pr.number))
        })
}

/// The input snapshots the PR's current build read, alias -> snapshot, over all its targets.
fn built_inputs(pr: &PullRequestRecord) -> BTreeMap<String, i64> {
    let mut out = BTreeMap::new();
    if let Some(cmp) = pr.diff_summary_json["comparison"].as_object() {
        for t in cmp.values() {
            if let Some(ci) = t["candidate_inputs"].as_object() {
                for (alias, v) in ci {
                    let id = v
                        .as_i64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()));
                    if let Some(id) = id {
                        out.insert(alias.clone(), id);
                    }
                }
            }
        }
    }
    out
}

/// The state of each input `pr` is pinned to; empty when it has no pins.
pub async fn pin_states(
    db: &StateDb,
    rest: &IcebergRestClient,
    pr: &PullRequestRecord,
) -> Result<Vec<PinState>> {
    let Some(rec) = pin_record(db, pr)? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for (alias, pinned) in &rec.pins {
        let table = rec.inputs.get(alias).cloned().unwrap_or_default();
        let (main, state, next_step) = match rest.load_table_fqn(&table).await {
            Ok(l) => {
                let (state, next) = classify_pin(&l.metadata, *pinned);
                (
                    l.metadata
                        .current_snapshot()
                        .map(|s| s.snapshot_id.to_string()),
                    state.to_string(),
                    next,
                )
            }
            Err(e) => (
                None,
                "unknown".into(),
                format!("Could not load {table}: {e}"),
            ),
        };
        out.push(PinState {
            alias: alias.clone(),
            table,
            pinned_snapshot_id: pinned.to_string(),
            main_snapshot_id: main,
            state,
            next_step,
        });
    }
    Ok(out)
}

/// The notices `pr_id` says it answers.
pub fn fixed_notices(db: &StateDb, pr_id: &str) -> Result<Vec<String>> {
    Ok(db
        .get_kv(&format!("{FIXES_PREFIX}{pr_id}"))?
        .and_then(|raw| serde_json::from_value(raw).ok())
        .unwrap_or_default())
}

/// Refuses (`Conflict`) a PR built on an upstream snapshot whose change is not in what the PR
/// would publish. For every pinned input, the snapshot the PR's current build read must be on the
/// input's `main`, and must include the pinned snapshot. So a PR rebuilt on `main` before the
/// upstream change landed (new code, old input) is refused as firmly as one still built on the
/// upstream branch; after the change lands, `update-branch` rebuilds it on a `main` that includes
/// it. Checked inside [`crate::pr::merge_pr`], so every merge path applies it.
pub async fn check_pinned_inputs(
    db: &StateDb,
    rest: &IcebergRestClient,
    pr: &PullRequestRecord,
) -> Result<()> {
    let Some(rec) = pin_record(db, pr)? else {
        return Ok(());
    };
    let built = built_inputs(pr);
    let mut problems = Vec::new();
    for (alias, pinned) in &rec.pins {
        let Some(fqn) = rec.inputs.get(alias) else {
            problems.push(format!("{alias}={pinned} (its table is not recorded)"));
            continue;
        };
        let md = rest.load_table_fqn(fqn).await?.metadata;
        let (state, next) = classify_pin(&md, *pinned);
        let Some(built_on) = built.get(alias).copied() else {
            problems.push(format!(
                "{alias}={pinned} (the build does not say which snapshot of {fqn} it read)"
            ));
            continue;
        };
        let on_main = md
            .current_snapshot()
            .is_some_and(|m| ancestry(&md, m.snapshot_id).contains(&built_on));
        let includes_change = ancestry(&md, built_on).contains(pinned);
        if on_main && includes_change {
            continue;
        }
        let why = if !includes_change && on_main {
            format!(
                "built on {fqn} snapshot {built_on}, which does not include the upstream change; \
                 {state}: {next}"
            )
        } else {
            format!("{state}: {next}")
        };
        problems.push(format!("{alias}={pinned} ({why})"));
    }
    if problems.is_empty() {
        return Ok(());
    }
    Err(IceAgeError::Conflict(format!(
        "PR #{} cannot merge: inputs pinned to snapshots that are not on main: {}",
        pr.number,
        problems.join("; ")
    )))
}

/// Where an upstream change stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Upstream {
    /// Still on its branch: the old input is what downstream reads.
    Pending,
    /// On `main`, or cannot be shown not to be (fails closed).
    Landed,
    /// Its PR was closed without merging: the change will not land.
    Abandoned,
}

fn upstream_pr(
    db: &StateDb,
    catalog_id: &str,
    pr_id: Option<&str>,
    pr_number: Option<i64>,
) -> Result<Option<PullRequestRecord>> {
    if let Some(id) = pr_id {
        if let Some(pr) = db.get_pull_request(id)? {
            return Ok(Some(pr));
        }
    }
    let Some(n) = pr_number else {
        return Ok(None);
    };
    Ok(db
        .list_pull_requests()?
        .into_iter()
        .find(|p| p.number == n && p.catalog_id == catalog_id))
}

/// Where an upstream change stands, from where its snapshot is (`classify_pin`'s state) and, when
/// known, its PR. The snapshot decides first: once it is in `main`'s history the change has
/// landed, whatever the PR says (a merge sets the PR's status only after `main` moved, and a
/// change can reach `main` without its PR). A closed PR's change is abandoned only while its
/// snapshot is not on `main`. Anything unclear counts as landed: a table then keeps its last good
/// data rather than risk running old code on the changed input.
fn upstream_state(pin_state: &str, pr_status: Option<&str>) -> Upstream {
    if pin_state == "on_main" || pin_state == "merged" {
        return Upstream::Landed;
    }
    match pr_status {
        Some(st) if st == crate::pr::PR_MERGED => Upstream::Landed,
        Some(st) if is_open_status(st) => {
            if pin_state == "waiting" {
                Upstream::Pending
            } else {
                Upstream::Landed
            }
        }
        Some(_) => Upstream::Abandoned,
        None if pin_state == "waiting" => Upstream::Pending,
        None => Upstream::Landed,
    }
}

/// Where the upstream change on `table` stands, as a pin state. While its PR is open, a snapshot
/// that is no longer on any branch (`update-branch` rebuilt the PR, or the head expired) does not
/// mean the change landed: the PR's current head on that table decides instead.
fn upstream_pin_state(
    md: &TableMetadata,
    snap: i64,
    pr: Option<&PullRequestRecord>,
    table: &str,
) -> &'static str {
    let state = classify_pin(md, snap).0;
    if matches!(state, "on_main" | "merged" | "waiting") {
        return state;
    }
    let head = pr.filter(|p| is_open_status(&p.status)).and_then(|p| {
        serde_json::from_value::<BTreeMap<String, i64>>(p.head_snapshots_json.clone())
            .ok()?
            .get(table)
            .copied()
    });
    match head {
        Some(h) if h != snap => classify_pin(md, h).0,
        _ => state,
    }
}

/// Whether an alert is a notice that holds its table (`holds` is not `false`).
fn notice_holds(a: &AlertRecord) -> bool {
    a.category == NOTICE_CATEGORY
        && (a.status == "OPEN" || a.status == "ACKED")
        && a.details_json["holds"].as_bool() != Some(false)
}

/// The open fix PR that `table` must wait for, if any: a PR in `catalog_id` that targets `table`
/// and answers an upstream-change notice that is still unresolved, once that upstream change has
/// landed. Until that PR merges or closes, a scheduled rebuild would run the table's old code on
/// the changed input and publish values the notice warned about; waiting keeps the last good data
/// instead. While the change is pending, the old code reads the old input, so this returns `None`
/// and refreshes continue. When the upstream PR is known, its status decides; otherwise each pin
/// does, and a pin that is not waiting on a branch counts as landed: stale rather than wrong.
pub async fn fix_pr_waiting(
    db: &StateDb,
    rest: &IcebergRestClient,
    catalog_id: &str,
    table: &str,
) -> Result<Option<i64>> {
    for pr in db.list_open_pull_requests_in(catalog_id)? {
        if pr.catalog_id != catalog_id || !is_open_status(&pr.status) {
            continue;
        }
        let targets: Vec<String> =
            serde_json::from_value(pr.targets_json.clone()).unwrap_or_default();
        if !targets.iter().any(|t| t == table) {
            continue;
        }
        // Only a notice that holds makes its fix PR hold the table: a model's rating alone, or a
        // notice posted to /api/notices, warns but never freezes a table.
        let mut holding = Vec::new();
        for id in fixed_notices(db, &pr.id)? {
            if let Some(a) = db.get_alert_by_id(&id)?.filter(notice_holds) {
                holding.push(a);
            }
        }
        if holding.is_empty() {
            continue;
        }
        let Some(rec) = pin_record(db, &pr)? else {
            // Built on main, unpinned: it holds the table only once a change it answers has
            // landed. Linking a notice to a PR must not freeze a table while the change is pending.
            for a in &holding {
                if let Some((Upstream::Landed, _)) =
                    notice_upstream(db, rest, catalog_id, a).await?
                {
                    return Ok(Some(pr.number));
                }
            }
            continue;
        };
        let up = upstream_pr(db, catalog_id, rec.upstream_pr_id.as_deref(), None)?;
        for (alias, pinned) in &rec.pins {
            let Some(fqn) = rec.inputs.get(alias) else {
                return Ok(Some(pr.number));
            };
            let md = rest.load_table_fqn(fqn).await?.metadata;
            if upstream_state(
                upstream_pin_state(&md, *pinned, up.as_ref(), fqn),
                up.as_ref().map(|p| p.status.as_str()),
            ) == Upstream::Landed
            {
                return Ok(Some(pr.number));
            }
        }
    }
    Ok(None)
}

async fn notice_upstream(
    db: &StateDb,
    rest: &IcebergRestClient,
    catalog_id: &str,
    a: &AlertRecord,
) -> Result<Option<(Upstream, String)>> {
    let up = &a.details_json["upstream"];
    // A notice from another instance records no snapshot of this catalog: it warns, it does not
    // hold.
    let (Some(up_table), Some(snap)) = (
        up["table"].as_str(),
        up["snapshot_id"]
            .as_str()
            .and_then(|s| s.parse::<i64>().ok()),
    ) else {
        return Ok(None);
    };
    let pr_label = up["pr"]
        .as_i64()
        .map(|n| format!(" PR #{n}"))
        .unwrap_or_default();
    let pr = upstream_pr(db, catalog_id, up["pr_id"].as_str(), up["pr"].as_i64())?;
    let md = rest.load_table_fqn(up_table).await?.metadata;
    let pin_state = upstream_pin_state(&md, snap, pr.as_ref(), up_table);
    let state = upstream_state(pin_state, pr.as_ref().map(|p| p.status.as_str()));
    let why = match (&state, &pr) {
        (Upstream::Landed, _) if pin_state == "on_main" || pin_state == "merged" => {
            format!("upstream{pr_label} on {up_table} is on main")
        }
        (_, Some(pr)) => format!(
            "upstream{pr_label} on {up_table} is {} and its snapshot is {pin_state}",
            pr.status.to_ascii_lowercase()
        ),
        (_, None) => format!("upstream{pr_label} on {up_table}: its snapshot is {pin_state}"),
    };
    Ok(Some((state, why)))
}

/// An unresolved upstream-change notice that holds `table`'s scheduled rebuilds, if any: a notice
/// in `catalog_id` for `table` (open or acknowledged) whose upstream change has landed. The table
/// keeps its last good data until a person resolves the notice or a PR that fixes it merges.
///
/// A notice holds only when IceAge's own canary found the table affected (`holds` is not
/// `false`): a model's rating alone warns but does not stop refreshes. A notice whose upstream PR
/// was closed without merging is resolved here, with an alert saying so: that change will not
/// land, so nothing is left to wait for.
pub async fn open_notice_waiting(
    db: &StateDb,
    rest: &IcebergRestClient,
    alerts: &AlertEngine,
    catalog_id: &str,
    table: &str,
) -> Result<Option<String>> {
    for a in db.list_unresolved_alerts_for(NOTICE_CATEGORY, table)? {
        if a.catalog_id.as_deref().is_some_and(|c| c != catalog_id) {
            continue;
        }
        if !notice_holds(&a) {
            continue;
        }
        let Some((state, why)) = notice_upstream(db, rest, catalog_id, &a).await? else {
            continue;
        };
        match state {
            Upstream::Pending => {}
            Upstream::Landed => return Ok(Some(format!("notice {}: {why}", a.id))),
            Upstream::Abandoned => {
                release_abandoned_notice(alerts, catalog_id, table, &a, &why);
            }
        }
    }
    Ok(None)
}

/// After `pr` was closed without merging: release every unresolved notice in its catalog that
/// warned about it, with an alert for each. Returns the released notice ids. (The scheduler also
/// releases such notices when it next checks a table; this does it at once.)
pub async fn release_notices_of_closed_pr(
    db: &StateDb,
    rest: &IcebergRestClient,
    alerts: &AlertEngine,
    pr: &PullRequestRecord,
) -> Result<Vec<String>> {
    let mut released = Vec::new();
    for a in db.list_unresolved_alerts_in(NOTICE_CATEGORY, &pr.catalog_id)? {
        if a.category != NOTICE_CATEGORY
            || a.catalog_id.as_deref() != Some(&pr.catalog_id)
            || !a.details_json["released_notice"].is_null()
        {
            continue;
        }
        let up = &a.details_json["upstream"];
        let about_this_pr = match up["pr_id"].as_str() {
            Some(id) => id == pr.id,
            None => up["instance"].as_str() == Some("this") && up["pr"].as_i64() == Some(pr.number),
        };
        if !about_this_pr {
            continue;
        }
        // A change that reached main some other way did land: its notice stays.
        if let (Some(up_table), Some(snap)) = (
            up["table"].as_str(),
            up["snapshot_id"]
                .as_str()
                .and_then(|x| x.parse::<i64>().ok()),
        ) {
            let md = rest.load_table_fqn(up_table).await?.metadata;
            if upstream_state(classify_pin(&md, snap).0, Some(&pr.status)) != Upstream::Abandoned {
                continue;
            }
        }
        let table = a.asset_fqn.clone().unwrap_or_default();
        let why = format!(
            "upstream PR #{} on {} was {}",
            pr.number,
            up["table"].as_str().unwrap_or("its table"),
            pr.status.to_ascii_lowercase()
        );
        if release_abandoned_notice(alerts, &pr.catalog_id, &table, &a, &why) {
            released.push(a.id.clone());
        }
    }
    Ok(released)
}

/// Resolve a notice whose upstream PR closed without merging, and say so in an alert. Returns
/// whether this call resolved it.
fn release_abandoned_notice(
    alerts: &AlertEngine,
    catalog_id: &str,
    table: &str,
    a: &AlertRecord,
    why: &str,
) -> bool {
    match alerts.resolve_alert(&a.id) {
        Ok(true) => {
            let up = &a.details_json["upstream"];
            let _ = alerts.emit(
                NewAlert {
                    severity: AlertSeverity::Info,
                    category: AlertCategory::UpstreamChange,
                    catalog_id: Some(catalog_id.to_string()),
                    asset_fqn: Some(table.to_string()),
                    title: format!("Upstream change will not land: notice {} released", a.id),
                    message: format!(
                        "{why}, so {table} no longer waits for it. A fix PR proposed for it can no \
                         longer merge (its pin is not on main); close it."
                    ),
                    details_json: serde_json::json!({
                        "released_notice": a.id,
                        "upstream": up,
                        "holds": false,
                    }),
                }
                .with_dedup_key(format!("notice_released:{}", a.id)),
            );
            tracing::info!(notice = %a.id, %table, "upstream PR closed without merging: notice released");
            true
        }
        Ok(false) => false,
        Err(e) => {
            tracing::warn!(notice = %a.id, "could not release notice: {e}");
            false
        }
    }
}

/// Remember the notices that `pr` answers. Each must be an unresolved upstream-change notice in
/// the PR's catalog about one of the PR's targets: a PR cannot release, or freeze, a table it
/// does not change.
pub fn link_fixed_notices(
    db: &StateDb,
    pr: &PullRequestRecord,
    notice_ids: &[String],
) -> Result<()> {
    if notice_ids.is_empty() {
        return Ok(());
    }
    let targets: Vec<String> = serde_json::from_value(pr.targets_json.clone()).unwrap_or_default();
    validate_fixed_notices(db, &pr.catalog_id, &targets, notice_ids)?;
    db.put_kv(
        &format!("{FIXES_PREFIX}{}", pr.id),
        &serde_json::to_value(notice_ids)?,
    )
}

/// The checks of [`link_fixed_notices`], for use before the PR is opened.
pub fn validate_fixed_notices(
    db: &StateDb,
    catalog_id: &str,
    targets: &[String],
    notice_ids: &[String],
) -> Result<()> {
    if notice_ids.len() > MAX_FIXED_NOTICES {
        return Err(IceAgeError::InvalidInput(format!(
            "a PR may answer at most {MAX_FIXED_NOTICES} notices"
        )));
    }
    for id in notice_ids {
        let a = db
            .get_alert_by_id(id)?
            .ok_or_else(|| IceAgeError::InvalidInput(format!("notice {id} does not exist")))?;
        if a.category != NOTICE_CATEGORY {
            return Err(IceAgeError::InvalidInput(format!(
                "alert {id} is not an upstream-change notice"
            )));
        }
        if a.status != "OPEN" && a.status != "ACKED" {
            return Err(IceAgeError::InvalidInput(format!(
                "notice {id} is already resolved"
            )));
        }
        if a.catalog_id.as_deref().is_some_and(|c| c != catalog_id) {
            return Err(IceAgeError::InvalidInput(format!(
                "notice {id} is about another catalog"
            )));
        }
        if !a
            .asset_fqn
            .as_deref()
            .is_some_and(|t| targets.iter().any(|x| x == t))
        {
            return Err(IceAgeError::InvalidInput(format!(
                "notice {id} is about {}, which this PR does not change",
                a.asset_fqn.as_deref().unwrap_or("no table")
            )));
        }
    }
    Ok(())
}

/// After `pr_id` merged: resolve the notices it answered and drop its links. Returns the ids
/// that were resolved.
pub fn resolve_fixed_notices(
    db: &StateDb,
    alerts: &AlertEngine,
    pr_id: &str,
) -> Result<Vec<String>> {
    let mut resolved = Vec::new();
    if let Some(raw) = db.get_kv(&format!("{FIXES_PREFIX}{pr_id}"))? {
        let ids: Vec<String> = serde_json::from_value(raw).unwrap_or_default();
        for id in ids {
            if alerts.resolve_alert(&id)? {
                resolved.push(id);
            }
        }
    }
    db.delete_kv(&format!("{FIXES_PREFIX}{pr_id}"))?;
    db.delete_kv(&format!("{PINS_PREFIX}{pr_id}"))?;
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use arrow::array::Int64Array;
    use arrow::datatypes::{DataType, Field, Schema as ArrowSchema};
    use arrow::record_batch::RecordBatch;
    use iceage_core::bundle::Bundle;
    use iceage_core::keyring::{sign_bundle, signing_key_from_hex, Keyring};
    use iceage_exec::polyglot::PolyglotConfig;
    use iceage_storage::iceberg::{attach_code, write_arrow_snapshot};
    use iceage_storage::routes::StorageRouter;
    use object_store::memory::InMemory;

    use super::*;
    use crate::alerts::{AlertCategory, AlertSeverity, NewAlert};
    use crate::hooks::HookEngine;
    use crate::pr::{
        approve_pr, close_pr, merge_pr, open_pr, update_pr_branch, CicdContext, OpenPrRequest,
        PR_MERGED, PR_READY,
    };
    use crate::workflows::WorkflowEngine;

    #[test]
    fn where_the_snapshot_is_decides_before_the_pr_status() {
        let (open, merged, closed) = ("AWAITING_REVIEW", "MERGED", "CLOSED");
        use Upstream::*;
        // On main: landed, even while the PR still says open (a merge sets MERGED after main
        // moved) or closed (the change reached main without its PR).
        for st in ["on_main", "merged"] {
            assert_eq!(upstream_state(st, Some(open)), Landed);
            assert_eq!(upstream_state(st, Some(closed)), Landed);
            assert_eq!(upstream_state(st, None), Landed);
        }
        assert_eq!(upstream_state("waiting", Some(open)), Pending);
        assert_eq!(upstream_state("waiting", None), Pending);
        assert_eq!(upstream_state("waiting", Some(merged)), Landed);
        // Closed and not on main: it will not land.
        assert_eq!(upstream_state("waiting", Some(closed)), Abandoned);
        assert_eq!(upstream_state("orphaned", Some(closed)), Abandoned);
        // Anything unclear holds rather than risk the old code on the new input.
        for st in ["orphaned", "expired", "unknown"] {
            assert_eq!(upstream_state(st, Some(open)), Landed);
            assert_eq!(upstream_state(st, None), Landed);
        }
    }

    #[test]
    fn only_an_open_notice_that_holds_can_hold_a_table() {
        let alert = |status: &str, details: serde_json::Value| -> AlertRecord {
            serde_json::from_value(serde_json::json!({
                "id": "n", "severity": "warning", "category": NOTICE_CATEGORY, "status": status,
                "catalog_id": "c", "asset_fqn": "t", "title": "", "message": "",
                "details_json": details, "created_at": "", "updated_at": ""
            }))
            .unwrap_or_else(|e| panic!("AlertRecord fields changed: {e}"))
        };
        assert!(notice_holds(&alert(
            "OPEN",
            serde_json::json!({"holds": true})
        )));
        assert!(notice_holds(&alert("ACKED", serde_json::json!({}))));
        assert!(!notice_holds(&alert(
            "OPEN",
            serde_json::json!({"holds": false})
        )));
        assert!(!notice_holds(&alert(
            "RESOLVED",
            serde_json::json!({"holds": true})
        )));
    }

    #[test]
    fn a_pin_is_classified_by_where_it_sits_in_the_input_table() {
        // 1 <- 2 <- 3 (main); 2 <- 4 (branch pr_9); 5 on no branch; tag t on 1.
        let md: TableMetadata = serde_json::from_value(serde_json::json!({
            "current-snapshot-id": 3,
            "snapshots": [
                {"snapshot-id": 1, "sequence-number": 1},
                {"snapshot-id": 2, "parent-snapshot-id": 1, "sequence-number": 2},
                {"snapshot-id": 3, "parent-snapshot-id": 2, "sequence-number": 3},
                {"snapshot-id": 4, "parent-snapshot-id": 2, "sequence-number": 4},
                {"snapshot-id": 5, "parent-snapshot-id": 1, "sequence-number": 5}
            ],
            "refs": {
                "main": {"snapshot-id": 3, "type": "branch"},
                "pr_9": {"snapshot-id": 4, "type": "branch"},
                "t": {"snapshot-id": 1, "type": "tag"}
            }
        }))
        .unwrap();
        let state = |id| classify_pin(&md, id).0;
        assert_eq!(state(3), "on_main");
        assert_eq!(state(2), "merged");
        assert_eq!(state(4), "waiting");
        assert!(classify_pin(&md, 4).1.contains("pr_9"));
        assert_eq!(state(5), "orphaned");
        assert_eq!(state(99), "expired");
    }

    #[test]
    fn merging_resolves_the_notices_a_pr_answers_and_only_those() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone());
        let mk = |title: &str| {
            alerts
                .emit(NewAlert {
                    severity: AlertSeverity::Warning,
                    category: AlertCategory::UpstreamChange,
                    catalog_id: Some("cat".into()),
                    asset_fqn: Some("mart.daily".into()),
                    title: title.into(),
                    message: String::new(),
                    details_json: serde_json::json!({}),
                })
                .unwrap()
                .id
        };
        let (fixed, other) = (mk("one"), mk("two"));
        db.put_kv(&format!("{FIXES_PREFIX}pr-1"), &serde_json::json!([fixed]))
            .unwrap();

        let resolved = resolve_fixed_notices(&db, &alerts, "pr-1").unwrap();
        assert_eq!(resolved, std::slice::from_ref(&fixed));
        let status = |id: &str| {
            alerts
                .list_alerts(None)
                .unwrap()
                .into_iter()
                .find(|a| a.id == id)
                .unwrap()
                .status
        };
        assert_eq!(status(&fixed), "RESOLVED");
        assert_eq!(status(&other), "OPEN");
        // The link is gone, so a second call resolves nothing.
        assert!(resolve_fixed_notices(&db, &alerts, "pr-1")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_pr_may_answer_only_open_notices_about_its_own_tables() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone());
        let mk = |category: AlertCategory, catalog: &str, table: &str| {
            alerts
                .emit(NewAlert {
                    severity: AlertSeverity::Warning,
                    category,
                    catalog_id: Some(catalog.into()),
                    asset_fqn: Some(table.into()),
                    title: format!("{catalog} {table}"),
                    message: String::new(),
                    details_json: serde_json::json!({}),
                })
                .unwrap()
                .id
        };
        let targets = vec!["mart.daily".to_string()];
        let check = |id: &str| validate_fixed_notices(&db, "cat", &targets, &[id.to_string()]);

        let good = mk(AlertCategory::UpstreamChange, "cat", "mart.daily");
        check(&good).unwrap();
        let err = |id: &str| check(id).unwrap_err().to_string();
        assert!(err("no-such-id").contains("does not exist"));
        let drift = mk(AlertCategory::Drift, "cat", "mart.daily");
        assert!(err(&drift).contains("not an upstream-change notice"));
        let elsewhere = mk(AlertCategory::UpstreamChange, "other", "mart.daily");
        assert!(err(&elsewhere).contains("another catalog"));
        // A PR cannot release, or freeze, a table it does not change.
        let other_table = mk(AlertCategory::UpstreamChange, "cat", "mart.payroll");
        assert!(err(&other_table).contains("does not change"));
        alerts.resolve_alert(&good).unwrap();
        assert!(err(&good).contains("already resolved"));
        let many: Vec<String> = (0..=MAX_FIXED_NOTICES).map(|_| "x".to_string()).collect();
        assert!(validate_fixed_notices(&db, "cat", &targets, &many).is_err());
    }

    fn id_val_batch(ids: &[i64]) -> RecordBatch {
        let schema = Arc::new(ArrowSchema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("val", DataType::Int64, false),
        ]));
        RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(ids.to_vec())),
                Arc::new(Int64Array::from(
                    ids.iter().map(|i| i * 10).collect::<Vec<_>>(),
                )),
            ],
        )
        .unwrap()
    }

    fn passthrough_bundle(version: &str, target: &str) -> Bundle {
        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            serde_json::to_vec(&serde_json::json!({
                "name": "orders_out",
                "version": version,
                "kind": "exec",
                "runtime": "python",
                "protocol": "jsonl",
                "target": target,
                "entrypoint": "run.py",
                "inputs": {"src": "raw.orders"},
            }))
            .unwrap(),
        );
        let script = "import json, os, sys\nwith open(os.path.join(os.environ['IN_DIR'], 'src.jsonl')) as f:\n    for line in f:\n        r = json.loads(line)\n        sys.stdout.write(json.dumps({'id': r['id'], 'val': r['val']}) + '\\n')\n";
        files.insert("run.py".into(), script.as_bytes().to_vec());
        Bundle::new(files).unwrap()
    }

    /// A fix PR built on an upstream PR's snapshot cannot merge until that snapshot is on the
    /// input's `main` and the PR was rebuilt; `update-branch` (a rebuild on current `main`)
    /// lifts the restriction.
    #[tokio::test]
    async fn pr_built_on_a_pinned_input_snapshot_merges_only_after_update_branch() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();
        let t = "mart.orders_out";

        let in1 = write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("main"),
            &[id_val_batch(&[1, 2, 3])],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let b1 = passthrough_bundle("1.0.0", t);
        let p1 = sign_bundle(&b1, &sk).unwrap();
        let main1 = write_arrow_snapshot(
            &rest,
            &router,
            t,
            Some("main"),
            &[id_val_batch(&[1, 2, 3])],
            p1.clone(),
        )
        .await
        .unwrap();
        let mut blob = p1;
        blob.insert("inputs".into(), serde_json::json!({"src": in1}).to_string());
        attach_code(&rest, &router, t, main1, b1.pack().unwrap(), blob)
            .await
            .unwrap();
        let ctx = CicdContext {
            db: db.clone(),
            catalog_id: "site-b",
            rest: &rest,
            router: &router,
            sail: None,
            keyring: &kr,
            plugins: None,
            alerts: &alerts,
            hooks: &hooks,
            workflows: &workflows,
            polyglot: PolyglotConfig::from_env(true),
        };

        // The upstream team's PR head: a snapshot of raw.orders that is not on main.
        let upstream_head = write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("up_pr"),
            &[id_val_batch(&[1, 2, 3, 4])],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        assert_ne!(upstream_head, in1);

        let b2 = passthrough_bundle("2.0.0", t);
        let p2 = sign_bundle(&b2, &sk).unwrap();
        let opened = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Adapt to upstream".into(),
                description: String::new(),
                author: "alice".into(),
                payload: b2.pack().unwrap(),
                signed_props: p2,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
                pins_override: Some(BTreeMap::from([("src".to_string(), upstream_head)])),
            },
        )
        .await
        .unwrap();
        // It was built on the upstream snapshot: 4 rows, not main's 3.
        assert_eq!(opened.diff_summary.head_rows[t], 4);
        let candidate_inputs = &opened.diff_summary.comparison[t].candidate_inputs;
        assert_eq!(candidate_inputs.get("src"), Some(&upstream_head));
        assert_eq!(
            opened.pr.status, PR_READY,
            "{:?}",
            opened.diff_summary.guardrails
        );
        record_input_pins(
            &db,
            &opened.pr,
            &BTreeMap::from([("src".to_string(), upstream_head)]),
            &BTreeMap::from([("src".to_string(), "raw.orders".to_string())]),
            None,
        )
        .unwrap();

        // Refused while the pinned snapshot is not on main.
        let err = check_pinned_inputs(&db, &rest, &opened.pr)
            .await
            .unwrap_err();
        assert!(matches!(err, IceAgeError::Conflict(_)), "err={err:?}");
        let msg = err.to_string();
        assert!(
            msg.contains(&format!(
                "inputs pinned to snapshots that are not on main: src={upstream_head}"
            )),
            "{msg}"
        );
        // It says where the pin is and what to do next.
        assert!(
            msg.contains("waiting: The pinned snapshot is on up_pr and not on main yet")
                && msg.contains("then run update-branch"),
            "{msg}"
        );

        // Rebuilt on main before the upstream change lands: new code on the old input. The pins
        // survive the rebuild and it is still refused, now because the build does not include
        // the change.
        let early = update_pr_branch(&ctx, &opened.pr.id).await.unwrap();
        assert_eq!(
            early.diff_summary.comparison[t].candidate_inputs.get("src"),
            Some(&in1)
        );
        let err = check_pinned_inputs(&db, &rest, &early.pr)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("src="), "{err}");
        // merge_pr applies the same rule, whatever path calls it.
        let err = merge_pr(&ctx, &opened.pr.id).await.unwrap_err();
        assert!(matches!(err, IceAgeError::Conflict(_)), "err={err:?}");

        // The upstream change merges: raw.orders main fast-forwards to the upstream PR's head.
        rest.fast_forward_branch("raw.orders", "up_pr", Some(in1))
            .await
            .unwrap();
        // Still refused until the PR is rebuilt: it was last built on `in1`.
        let pr_now = db.get_pull_request(&opened.pr.id).unwrap().unwrap();
        assert!(check_pinned_inputs(&db, &rest, &pr_now).await.is_err());

        // update-branch rebuilds on current main, which now includes the change.
        let updated = update_pr_branch(&ctx, &opened.pr.id).await.unwrap();
        let rebuilt_inputs = &updated.diff_summary.comparison[t].candidate_inputs;
        assert_eq!(rebuilt_inputs.get("src"), Some(&upstream_head));
        check_pinned_inputs(&db, &rest, &updated.pr).await.unwrap();
        let merged = merge_pr(&ctx, &opened.pr.id).await.unwrap();
        assert_eq!(merged.status, PR_MERGED);
    }

    /// The live S4 run showed the gap this closes: when the upstream change merged, the scheduler
    /// rebuilt downstream tables with their old code for the seconds before their fixes merged.
    #[tokio::test]
    async fn a_table_waits_for_its_open_fix_once_the_upstream_change_is_on_main() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();
        let t = "mart.orders_out";

        let in1 = write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("main"),
            &[id_val_batch(&[1, 2, 3])],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let b1 = passthrough_bundle("1.0.0", t);
        let p1 = sign_bundle(&b1, &sk).unwrap();
        let main1 = write_arrow_snapshot(
            &rest,
            &router,
            t,
            Some("main"),
            &[id_val_batch(&[1, 2, 3])],
            p1.clone(),
        )
        .await
        .unwrap();
        let mut blob = p1;
        blob.insert("inputs".into(), serde_json::json!({"src": in1}).to_string());
        attach_code(&rest, &router, t, main1, b1.pack().unwrap(), blob)
            .await
            .unwrap();
        let ctx = CicdContext {
            db: db.clone(),
            catalog_id: "site-b",
            rest: &rest,
            router: &router,
            sail: None,
            keyring: &kr,
            plugins: None,
            alerts: &alerts,
            hooks: &hooks,
            workflows: &workflows,
            polyglot: PolyglotConfig::from_env(true),
        };
        let upstream_head = write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("up_pr"),
            &[id_val_batch(&[1, 2, 3, 4])],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let b2 = passthrough_bundle("2.0.0", t);
        let p2 = sign_bundle(&b2, &sk).unwrap();
        let pins = BTreeMap::from([("src".to_string(), upstream_head)]);
        let opened = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Adapt to upstream".into(),
                description: String::new(),
                author: "agent:coordinate-downstream".into(),
                payload: b2.pack().unwrap(),
                signed_props: p2,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
                pins_override: Some(pins.clone()),
            },
        )
        .await
        .unwrap();
        record_input_pins(
            &db,
            &opened.pr,
            &pins,
            &BTreeMap::from([("src".to_string(), "raw.orders".to_string())]),
            None,
        )
        .unwrap();
        let emit = |title: &str, details: serde_json::Value| {
            alerts
                .emit(NewAlert {
                    severity: AlertSeverity::Warning,
                    category: AlertCategory::UpstreamChange,
                    catalog_id: Some("site-b".into()),
                    asset_fqn: Some(t.into()),
                    title: title.into(),
                    message: "values change".into(),
                    details_json: details,
                })
                .unwrap()
        };
        let upstream = serde_json::json!({
            "instance": "this", "table": "raw.orders", "pr": 7,
            "snapshot_id": upstream_head.to_string()});
        // The coordinator's notice for the table, recording the upstream snapshot it warned about.
        let notice = emit(
            "Upstream PR #7 will affect mart.orders_out",
            serde_json::json!({"upstream": upstream, "holds": true}),
        );
        // A pinned PR that answers no notice is not a coordinated fix: nothing waits on it.
        let waiting = |table: &'static str| fix_pr_waiting(&db, &rest, "site-b", table);
        let notice_waiting =
            |catalog: &'static str| open_notice_waiting(&db, &rest, &alerts, catalog, t);
        // An unpinned PR that names the notice does not hold the table while the change is
        // still pending: linking a notice must not freeze a table.
        let b3 = passthrough_bundle("3.0.0", t);
        let p3 = sign_bundle(&b3, &sk).unwrap();
        let unpinned = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Unpinned answer".into(),
                description: String::new(),
                author: "erin".into(),
                payload: b3.pack().unwrap(),
                signed_props: p3,
                branch_name: Some("fix_unpinned".into()),
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
                pins_override: None,
            },
        )
        .await
        .unwrap();
        link_fixed_notices(&db, &unpinned.pr, std::slice::from_ref(&notice.id)).unwrap();
        assert_eq!(waiting(t).await.unwrap(), None);
        crate::pr::close_pr(&ctx, &unpinned.pr.id, false)
            .await
            .unwrap();
        rest.fast_forward_branch("raw.orders", "up_pr", Some(in1))
            .await
            .unwrap();
        assert_eq!(waiting(t).await.unwrap(), None);
        // ...but the notice holds the table on its own.
        assert!(notice_waiting("site-b").await.unwrap().is_some());
        link_fixed_notices(&db, &opened.pr, std::slice::from_ref(&notice.id)).unwrap();

        // Once the upstream change is on main, the table waits for its fix.
        assert_eq!(waiting(t).await.unwrap(), Some(opened.pr.number));
        // Another table is not held up by this fix.
        assert_eq!(waiting("mart.other").await.unwrap(), None);
        let held = notice_waiting("site-b").await.unwrap();
        assert!(
            held.as_deref()
                .is_some_and(|w| w.contains(&notice.id) && w.contains("PR #7")),
            "{held:?}"
        );
        // A notice in another catalog does not hold this one's table.
        assert_eq!(notice_waiting("other").await.unwrap(), None);

        // Rebuilt on main, still open: still waiting.
        update_pr_branch(&ctx, &opened.pr.id).await.unwrap();
        assert_eq!(waiting(t).await.unwrap(), Some(opened.pr.number));

        // The scheduler leaves the table alone while it waits, even on a forced run: its main
        // keeps the last good data.
        let main_of = || async {
            rest.load_table_fqn(t)
                .await
                .unwrap()
                .metadata
                .current_snapshot()
                .map(|s| s.snapshot_id)
        };
        let before = main_of().await;
        let mart = ["mart".to_string()];
        let tick = crate::scheduler::tick_schedules(&ctx, Some(&mart), true, None)
            .await
            .unwrap();
        assert!(
            tick.skipped_waiting_upstream
                .iter()
                .any(|w| w.starts_with(t) && w.contains(&format!("fix PR #{}", opened.pr.number))),
            "{:?} / errors {:?}",
            tick.skipped_waiting_upstream,
            tick.errors
        );
        assert_eq!(main_of().await, before);

        // An agent's PR does not merge on the default policy without a person's approval.
        let err = merge_pr(&ctx, &opened.pr.id).await.unwrap_err();
        assert!(err.to_string().to_lowercase().contains("approv"), "{err}");
        approve_pr(&db, &opened.pr.id, "dana").unwrap();
        // The fix merges: its notice is resolved and the table is free again.
        let merged = merge_pr(&ctx, &opened.pr.id).await.unwrap();
        assert_eq!(merged.status, PR_MERGED);
        assert_eq!(waiting(t).await.unwrap(), None);
        assert_eq!(notice_waiting("site-b").await.unwrap(), None);
        assert_eq!(
            db.get_alert_by_id(&notice.id).unwrap().unwrap().status,
            "RESOLVED"
        );

        // A notice no fix answers holds the table until a person resolves it...
        let unanswered = emit("another warning", serde_json::json!({"upstream": upstream}));
        assert!(notice_waiting("site-b").await.unwrap().is_some());
        alerts.resolve_alert(&unanswered.id).unwrap();
        assert_eq!(notice_waiting("site-b").await.unwrap(), None);
        // ...and one only a model rated (the canary saw no effect) warns but does not hold.
        emit(
            "model-only warning",
            serde_json::json!({"upstream": upstream, "holds": false}),
        );
        assert_eq!(notice_waiting("site-b").await.unwrap(), None);
    }

    /// A notice about an upstream PR that is closed without merging is released, with an alert:
    /// that change will not land, so a table must not wait for it forever.
    #[tokio::test]
    async fn a_notice_is_released_when_its_upstream_pr_closes_without_merging() {
        if !iceage_exec::polyglot::available_runtimes().await.python {
            return;
        }
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let (rest_url, _state) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();
        let up = "mart.orders_out";
        let down = "mart.downstream";

        let in1 = write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("main"),
            &[id_val_batch(&[1, 2, 3])],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let b1 = passthrough_bundle("1.0.0", up);
        let p1 = sign_bundle(&b1, &sk).unwrap();
        let main1 = write_arrow_snapshot(
            &rest,
            &router,
            up,
            Some("main"),
            &[id_val_batch(&[1, 2, 3])],
            p1.clone(),
        )
        .await
        .unwrap();
        let mut blob = p1;
        blob.insert("inputs".into(), serde_json::json!({"src": in1}).to_string());
        attach_code(&rest, &router, up, main1, b1.pack().unwrap(), blob)
            .await
            .unwrap();
        let ctx = CicdContext {
            db: db.clone(),
            catalog_id: "site-b",
            rest: &rest,
            router: &router,
            sail: None,
            keyring: &kr,
            plugins: None,
            alerts: &alerts,
            hooks: &hooks,
            workflows: &workflows,
            polyglot: PolyglotConfig::from_env(true),
        };
        // The upstream PR, on `up`.
        let b2 = passthrough_bundle("2.0.0", up);
        let p2 = sign_bundle(&b2, &sk).unwrap();
        let upstream = open_pr(
            &ctx,
            OpenPrRequest {
                title: "Upstream change".into(),
                description: String::new(),
                author: "alice".into(),
                payload: b2.pack().unwrap(),
                signed_props: p2,
                branch_name: None,
                git_repo_id: None,
                git_ref: None,
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
                pins_override: None,
            },
        )
        .await
        .unwrap();
        let head = upstream.pr.head_snapshots_json[up]
            .as_i64()
            .expect("the PR's head snapshot");
        let notice = alerts
            .emit(NewAlert {
                severity: AlertSeverity::Warning,
                category: AlertCategory::UpstreamChange,
                catalog_id: Some("site-b".into()),
                asset_fqn: Some(down.into()),
                title: "Upstream PR will affect mart.downstream".into(),
                message: String::new(),
                details_json: serde_json::json!({"upstream": {
                    "instance": "this", "table": up, "pr": upstream.pr.number,
                    "pr_id": upstream.pr.id, "snapshot_id": head.to_string()}, "holds": true}),
            })
            .unwrap();
        // Open upstream PR: the change is pending, nothing holds.
        assert_eq!(
            open_notice_waiting(&db, &rest, &alerts, "site-b", down)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            db.get_alert_by_id(&notice.id).unwrap().unwrap().status,
            "OPEN"
        );
        // Rebuilding the open upstream PR leaves the notice's snapshot on no branch. The change
        // is still pending (the PR's new head decides), so the table is not held.
        let rebuilt = crate::pr::update_pr_branch(&ctx, &upstream.pr.id)
            .await
            .unwrap();
        let new_head = rebuilt.pr.head_snapshots_json[up].as_i64().unwrap();
        assert_ne!(new_head, head, "the rebuild made a new head");
        let md = rest.load_table_fqn(up).await.unwrap().metadata;
        assert_eq!(classify_pin(&md, head).0, "orphaned");
        assert_eq!(
            open_notice_waiting(&db, &rest, &alerts, "site-b", down)
                .await
                .unwrap(),
            None
        );
        // Closed without merging: the notice is resolved at once and an alert says why.
        close_pr(&ctx, &upstream.pr.id, false).await.unwrap();
        assert_eq!(
            db.get_alert_by_id(&notice.id).unwrap().unwrap().status,
            "RESOLVED"
        );
        assert_eq!(
            open_notice_waiting(&db, &rest, &alerts, "site-b", down)
                .await
                .unwrap(),
            None
        );
        let released: Vec<_> = alerts
            .list_alerts(None)
            .unwrap()
            .into_iter()
            .filter(|a| a.title.contains("will not land"))
            .collect();
        assert_eq!(released.len(), 1, "{released:?}");
        assert_eq!(released[0].asset_fqn.as_deref(), Some(down));
        // A notice about the PR raised after it closed is released when the scheduler checks.
        let late = alerts
            .emit(NewAlert {
                severity: AlertSeverity::Warning,
                category: AlertCategory::UpstreamChange,
                catalog_id: Some("site-b".into()),
                asset_fqn: Some(down.into()),
                title: "late warning".into(),
                message: String::new(),
                details_json: serde_json::json!({"upstream": {
                    "instance": "this", "table": up, "pr": upstream.pr.number,
                    "pr_id": upstream.pr.id, "snapshot_id": head.to_string()}, "holds": true}),
            })
            .unwrap();
        assert_eq!(
            open_notice_waiting(&db, &rest, &alerts, "site-b", down)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            db.get_alert_by_id(&late.id).unwrap().unwrap().status,
            "RESOLVED"
        );
    }
}
