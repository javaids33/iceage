//! A partner's table the visitor watches: the playground model of `iceage_ops::watch`.
//!
//! The judging is the product's own code ([`iceage_core::watch_rules::judge`] and
//! [`iceage_core::watch_rules::build_card`]). What is modelled: the partner's Iceberg table is a
//! list of snapshots that carry the per-file statistics a manifest would hold (record counts, null
//! counts, lower and upper bounds), made up by a seeded generator. In the product those statistics
//! are read from the partner's manifests with a credential limited to `metadata/`.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use iceage_core::rbac::Role;
use iceage_core::watch_rules::{
    build_card, finding, judge, BoundValue, CardSubject, CardVerdict, ColumnProfile, FileProfile,
    Findings, SnapshotInput, SnapshotProfile, WatchContract, WatchField, WatchState,
    DECISION_ADVANCE, DECISION_HOLD,
};
use iceage_core::{IceAgeError, Result};

use crate::engine::{Actor, Playground};

pub const WATCH_ID: &str = "watch-partner-payments";
pub const PARTNER_CATALOG: &str = "partner-co";
pub const PARTNER_TABLE: &str = "sales.payments";
/// The pinned view Alice published for Acme's dashboards, and the partner table as Acme's
/// engine names it.
pub const VIEW_ID: &str = "view-partner-payments-pinned";
pub const PINNED_VIEW: &str = "partner.payments_pinned";
pub const VIEW_SOURCE_REF: &str = "partner_co.sales.payments";
/// Field id of `amount` (it keeps the id when the partner renames it).
const AMOUNT_FIELD: i32 = 4;
/// Baseline days committed (and judged) before the visitor arrives.
const SEED_DAYS: i64 = 6;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimSnapshot {
    pub id: i64,
    pub parent: Option<i64>,
    pub seq: i64,
    pub operation: String,
    pub committed_at_ms: i64,
    pub fields: Vec<WatchField>,
    pub added: Vec<FileProfile>,
    pub deleted_files: usize,
    pub deleted_rows: i64,
    pub total_records: i64,
    /// What the partner did, in their words. The watcher never reads this.
    pub what: String,
    #[serde(default)]
    pub expired: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimVerdict {
    pub id: String,
    pub snapshot_id: i64,
    pub parent_snapshot_id: Option<i64>,
    pub operation: String,
    pub committed_at_ms: i64,
    pub decision: String,
    pub findings: Findings,
    pub profile: SnapshotProfile,
    pub created_at: String,
    pub accepted_by: Option<String>,
    pub accepted_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimWatch {
    pub status: String,
    pub pinned: Option<i64>,
    pub last_seen: Option<i64>,
    pub contract: WatchContract,
    pub state: WatchState,
    pub verdicts: Vec<SimVerdict>,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub last_checked_at: Option<String>,
}

/// One version of the pinned view: the pin it reads and when IceAge moved it there.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimViewVersion {
    pub pin: i64,
    pub at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpstreamSim {
    pub snapshots: Vec<SimSnapshot>,
    pub current: Option<i64>,
    pub fields: Vec<WatchField>,
    pub next_key: i64,
    pub day: i64,
    pub rng: u64,
    pub next_snapshot: u64,
    pub watch: SimWatch,
    /// Versions of the pinned view, oldest first. Older saved playgrounds have none yet.
    #[serde(default)]
    pub view_versions: Vec<SimViewVersion>,
}

fn field(id: i32, name: &str, t: &str) -> WatchField {
    WatchField {
        id,
        name: name.into(),
        field_type: json!(t),
    }
}

fn col(lo: BoundValue, hi: BoundValue, nulls: i64, n: i64) -> ColumnProfile {
    ColumnProfile {
        lower: Some(lo),
        upper: Some(hi),
        nulls: Some(nulls),
        values: Some(n),
    }
}

impl UpstreamSim {
    fn rand(&mut self) -> f64 {
        // xorshift64*: deterministic per playground, so a share link replays the same partner.
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }

    /// What a query sees at `snapshot_id`: its row count and the largest `amount`, from the
    /// statistics of the files its history added.
    fn reads_at(&self, snapshot_id: i64) -> Value {
        let mut max_amount: Option<f64> = None;
        let mut next = Some(snapshot_id);
        let mut rows = None;
        while let Some(id) = next {
            let Some(s) = self.snapshots.iter().find(|s| s.id == id) else {
                break;
            };
            rows.get_or_insert(s.total_records);
            for f in &s.added {
                if let Some(v) = f
                    .cols
                    .get(&AMOUNT_FIELD)
                    .and_then(|c| c.upper.as_ref())
                    .and_then(|b| b.as_f64())
                {
                    max_amount = Some(max_amount.map_or(v, |m: f64| m.max(v)));
                }
            }
            next = s.parent;
        }
        json!({ "snapshot_id": snapshot_id.to_string(), "rows": rows, "max_amount": max_amount })
    }

    fn snapshot(&self, id: i64) -> Option<&SimSnapshot> {
        self.snapshots.iter().find(|s| s.id == id && !s.expired)
    }

    fn next_id(&mut self) -> i64 {
        self.next_snapshot += 1;
        // 16 digits, below 2^53 so JavaScript reads them exactly.
        let h =
            (self.next_snapshot.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 11) % 8_000_000_000_000_000;
        (h + 1_000_000_000_000_000) as i64
    }

    /// One day's file: about `n` rows, keys from `next_key`, dollar amounts, USD and EUR.
    fn day_file(
        &mut self,
        n: i64,
        amount_scale: f64,
        currency_hi: &str,
        key_width: i64,
    ) -> FileProfile {
        let fields = self.fields.clone();
        let mut cols = std::collections::BTreeMap::new();
        let k = self.next_key;
        let amax = (4200.0 + 800.0 * self.rand()).round() * amount_scale;
        let fmax = (amax * 0.029 * 100.0).round() / 100.0;
        for f in &fields {
            let c = match f.name.as_str() {
                "payment_id" => col(BoundValue::Int(k), BoundValue::Int(k + key_width - 1), 0, n),
                "day" => col(
                    BoundValue::Int(20_788 + self.day),
                    BoundValue::Int(20_788 + self.day),
                    0,
                    n,
                ),
                "customer_id" => col(BoundValue::Int(1), BoundValue::Int(5000), 0, n),
                "amount" | "amount_usd" => col(
                    BoundValue::Float(1.0 * amount_scale),
                    BoundValue::Float(amax),
                    0,
                    n,
                ),
                "fee" => col(
                    BoundValue::Float(0.03 * amount_scale),
                    BoundValue::Float(fmax),
                    0,
                    n,
                ),
                "currency" => col(
                    BoundValue::Str("EUR".into()),
                    BoundValue::Str(currency_hi.into()),
                    0,
                    n,
                ),
                "status" => col(
                    BoundValue::Str("failed".into()),
                    BoundValue::Str("settled".into()),
                    0,
                    n,
                ),
                // A new column the partner added: mostly null.
                _ => col(
                    BoundValue::Str("app".into()),
                    BoundValue::Str("web".into()),
                    n / 3,
                    n,
                ),
            };
            cols.insert(f.id, c);
        }
        self.next_key += key_width;
        FileProfile { records: n, cols }
    }

    fn commit(&mut self, op: &str, added: Vec<FileProfile>, what: &str, now_ms: i64) -> i64 {
        let parent = self.current;
        let prev_total = parent
            .and_then(|p| self.snapshot(p))
            .map(|s| s.total_records)
            .unwrap_or(0);
        let id = self.next_id();
        let seq = self.snapshots.iter().map(|s| s.seq).max().unwrap_or(0) + 1;
        let rows: i64 = added.iter().map(|f| f.records).sum();
        self.snapshots.push(SimSnapshot {
            id,
            parent,
            seq,
            operation: op.into(),
            committed_at_ms: now_ms,
            fields: self.fields.clone(),
            added,
            deleted_files: 0,
            deleted_rows: 0,
            total_records: prev_total + rows,
            what: what.into(),
            expired: false,
        });
        self.current = Some(id);
        self.day += 1;
        id
    }

    fn normal_rows(&mut self) -> i64 {
        (1000.0 * (0.9 + 0.2 * self.rand())).round() as i64
    }
}

impl Playground {
    fn now_ms(&self) -> i64 {
        self.now().timestamp_millis()
    }

    /// Seed the partner table and the watch over it: six ordinary days, all judged.
    pub fn seed_upstream(&mut self) {
        let now_ms = self.now_ms();
        let day_ms = 86_400_000;
        let fields = vec![
            field(1, "payment_id", "long"),
            field(2, "day", "date"),
            field(3, "customer_id", "int"),
            field(4, "amount", "double"),
            field(5, "fee", "double"),
            field(6, "currency", "string"),
            field(7, "status", "string"),
        ];
        let contract = WatchContract {
            used_columns: ["payment_id", "day", "amount", "fee", "currency", "status"]
                .map(String::from)
                .to_vec(),
            key: Some("payment_id".into()),
            warmup_appends: 3,
            ..Default::default()
        };
        let state = WatchState::init(&contract, &fields).unwrap_or_default();
        // Alice registered the watch when the partner's first day landed, six days ago.
        let created =
            chrono::DateTime::<chrono::Utc>::from_timestamp_millis(now_ms - SEED_DAYS * day_ms)
                .map(|t| t.to_rfc3339())
                .unwrap_or_else(|| self.now_str());
        let mut sim = UpstreamSim {
            snapshots: Vec::new(),
            current: None,
            fields,
            next_key: 1,
            day: 0,
            rng: 0x5eed_7c0d_e5ee_d001,
            next_snapshot: 0,
            watch: SimWatch {
                status: "watching".into(),
                pinned: None,
                last_seen: None,
                contract,
                state,
                verdicts: Vec::new(),
                created_by: "alice".into(),
                created_at: created.clone(),
                updated_at: created,
                last_checked_at: None,
            },
            view_versions: Vec::new(),
        };
        for d in 0..SEED_DAYS {
            let n = sim.normal_rows();
            let f = sim.day_file(n, 1.0, "USD", n);
            let ts = now_ms - (SEED_DAYS - d) * day_ms;
            sim.commit("append", vec![f], "an ordinary day of payments", ts);
        }
        self.state.upstream = Some(sim);
        // Alice registered the watch at day 0: the first day is the bootstrap pin, the rest are
        // judged by the rules exactly as new commits are.
        if let Some(u) = self.state.upstream.as_mut() {
            let first = u.snapshots[0].clone();
            let p = profile_of(&first);
            u.watch.state.absorb(&first.fields, &p);
            u.watch.state.last_current = Some(first.id);
            u.watch.state.last_current_seq = Some(first.seq);
            u.watch.pinned = Some(first.id);
        }
        let _ = self.watch_check();
    }

    fn upstream(&mut self) -> Result<&mut UpstreamSim> {
        if self.state.upstream.is_none() {
            self.seed_upstream();
        }
        self.state
            .upstream
            .as_mut()
            .ok_or_else(|| IceAgeError::InvalidInput("no partner table".into()))
    }

    /// The partner commits (simulated): one of the changes from experiment E2.
    pub fn partner_commit(&mut self, kind: &str) -> Result<Value> {
        let now_ms = self.now_ms();
        let u = self.upstream()?;
        let what = match kind {
            "normal" => {
                let n = u.normal_rows();
                let f = u.day_file(n, 1.0, "USD", n);
                u.commit("append", vec![f], "an ordinary day of payments", now_ms);
                "An ordinary day: about 1,000 payments."
            }
            "rename" => {
                for f in u.fields.iter_mut() {
                    if f.id == 4 {
                        f.name = "amount_usd".into();
                    }
                }
                let n = u.normal_rows();
                let f = u.day_file(n, 1.0, "USD", n);
                u.commit("append", vec![f], "renamed amount to amount_usd", now_ms);
                "Renamed amount to amount_usd (same field id 4, same values)."
            }
            "cents" => {
                let n = u.normal_rows();
                let f = u.day_file(n, 100.0, "USD", n);
                u.commit("append", vec![f], "amount and fee now in cents", now_ms);
                "Started writing amount and fee in cents. Same column names, same type."
            }
            "new_currency" => {
                let n = u.normal_rows();
                let f = u.day_file(n, 1.0, "ZAR", n);
                u.commit("append", vec![f], "added ZAR payments", now_ms);
                "Started taking payments in South African rand (ZAR)."
            }
            "duplicates" => {
                let n = u.normal_rows();
                // One row per payment event: the same payments, two or three times each.
                let f = u.day_file(n * 2, 1.0, "USD", n);
                u.commit("append", vec![f], "one row per payment event", now_ms);
                "Changed the grain to one row per payment event: payments repeat."
            }
            "add_column" => {
                if !u.fields.iter().any(|f| f.id == 8) {
                    u.fields.push(field(8, "channel", "string"));
                }
                let n = u.normal_rows();
                let f = u.day_file(n, 1.0, "USD", n);
                u.commit("append", vec![f], "added a nullable column channel", now_ms);
                "Added a nullable column, channel. Nothing you read changed."
            }
            "rewind" => {
                let cur = u
                    .current
                    .ok_or_else(|| IceAgeError::InvalidInput("no snapshot yet".into()))?;
                let parent = u
                    .snapshot(cur)
                    .and_then(|s| s.parent)
                    .ok_or_else(|| IceAgeError::InvalidInput("nothing to roll back to".into()))?;
                u.current = Some(parent);
                "Rolled the table back one snapshot (rollback_to_snapshot)."
            }
            "expire" => {
                let cur = u.current;
                for s in u.snapshots.iter_mut() {
                    if Some(s.id) != cur {
                        s.expired = true;
                    }
                }
                "Expired every snapshot but the current one (expire_snapshots, retain_last 1)."
            }
            other => {
                return Err(IceAgeError::InvalidInput(format!(
                    "unknown partner commit {other:?}"
                )))
            }
        };
        let current = u.current;
        let report = self.watch_check()?;
        Ok(json!({
            "what": what,
            "current_snapshot_id": current.map(|c| c.to_string()),
            "check": report,
        }))
    }

    /// The watcher's check: the same steps as `iceage_ops::watch::check_watch`.
    /// Judge new partner snapshots, then move the pinned view to the pin if it moved.
    pub fn watch_check(&mut self) -> Result<Value> {
        let r = self.watch_check_inner();
        self.sync_pinned_view();
        r
    }

    /// The view follows the pin, as `sync_watch_views` does on the server: one new view version
    /// per pin move, none while the watch holds.
    fn sync_pinned_view(&mut self) {
        let now = self.now_str();
        if let Some(u) = self.state.upstream.as_mut() {
            if let Some(pin) = u.watch.pinned {
                if u.view_versions.last().map(|v| v.pin) != Some(pin) {
                    u.view_versions.push(SimViewVersion { pin, at: now });
                }
            }
        }
    }

    fn watch_check_inner(&mut self) -> Result<Value> {
        let now = self.now_str();
        self.upstream()?;
        let n = self
            .state
            .upstream
            .as_ref()
            .map(|u| u.snapshots.len())
            .unwrap_or(0)
            + 3;
        let ids: Vec<String> = (0..n).map(|_| self.new_id()).collect();
        let u = self.upstream()?;
        let mut ids = ids.into_iter();
        let mut judged = Vec::new();
        let Some(cur_id) = u.current else {
            return Ok(json!({ "judged": [] }));
        };
        let cur = u
            .snapshot(cur_id)
            .cloned()
            .ok_or_else(|| IceAgeError::InvalidInput("current snapshot missing".into()))?;
        // Ancestry, oldest first, and whether it reaches a root.
        let mut chain = vec![cur.clone()];
        let mut complete = true;
        while let Some(p) = chain.last().and_then(|s| s.parent) {
            match u.snapshot(p) {
                Some(s) => chain.push(s.clone()),
                None => {
                    complete = false;
                    break;
                }
            }
        }
        chain.reverse();
        let alive: std::collections::BTreeSet<i64> = u
            .snapshots
            .iter()
            .filter(|s| !s.expired)
            .map(|s| s.id)
            .collect();
        let w = &mut u.watch;
        let pos = w
            .state
            .last_current
            .and_then(|lc| chain.iter().position(|s| s.id == lc));
        let mut push = |w: &mut SimWatch,
                        s_id: i64,
                        parent: Option<i64>,
                        op: &str,
                        ts: i64,
                        f: Findings,
                        p: SnapshotProfile,
                        id: String| {
            let decision = if f.holds() {
                DECISION_HOLD
            } else {
                DECISION_ADVANCE
            };
            if f.holds() {
                w.status = "held".into();
            }
            judged.push(json!({ "snapshot_id": s_id.to_string(), "operation": op, "decision": decision, "findings": f }));
            w.verdicts.push(SimVerdict {
                id,
                snapshot_id: s_id,
                parent_snapshot_id: parent,
                operation: op.into(),
                committed_at_ms: ts,
                decision: decision.into(),
                findings: f,
                profile: p,
                created_at: now.clone(),
                accepted_by: None,
                accepted_at: None,
            });
        };
        if let (Some(lc), None) = (w.state.last_current, pos) {
            let rewound = complete || w.state.last_current_seq.is_some_and(|q| cur.seq <= q);
            let f = if rewound {
                Findings {
                    facts: vec![finding(
                        "F3",
                        format!("current snapshot {} is not a descendant of the last current {lc}: history was rewound", cur.id),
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
                            cur.id
                        ),
                        None,
                    )],
                    ..Default::default()
                }
            };
            let op = if rewound { "ref-moved" } else { "history-gap" };
            push(
                w,
                cur.id,
                cur.parent,
                op,
                cur.committed_at_ms,
                f,
                SnapshotProfile::default(),
                ids.next().unwrap_or_default(),
            );
        }
        let start = pos.map(|p| p + 1).unwrap_or(0);
        // After a rewind, only snapshots newer than anything seen are new.
        let seen_seq = w.state.last_current_seq.filter(|q| *q > 0 && pos.is_none());
        for s in &chain[start..] {
            if seen_seq.is_some_and(|q| s.seq <= q) {
                continue;
            }
            if w.verdicts.iter().any(|v| v.snapshot_id == s.id) {
                continue;
            }
            let parent_total = s
                .parent
                .and_then(|p| chain.iter().find(|x| x.id == p))
                .map(|x| x.total_records);
            let input = SnapshotInput {
                operation: Some(&s.operation),
                total_records: Some(s.total_records),
                parent_total_records: parent_total,
                schema: &s.fields,
                added: s.added.clone(),
                deleted_files: s.deleted_files,
                deleted_rows: s.deleted_rows,
                removed: Vec::new(),
                added_delete_files: 0,
                unattributed_entries: 0,
            };
            let f = judge(&w.state, &w.contract, &input);
            let p = profile_of(s);
            if !f.holds() {
                w.state.absorb(&s.fields, &p);
                if w.status == "watching" {
                    w.pinned = Some(s.id);
                }
            }
            push(
                w,
                s.id,
                s.parent,
                &s.operation,
                s.committed_at_ms,
                f,
                p,
                ids.next().unwrap_or_default(),
            );
            w.state.last_current = Some(s.id);
            w.state.last_current_seq = w.state.last_current_seq.max(Some(s.seq));
        }
        w.state.last_current = Some(cur.id);
        w.state.last_current_seq = w.state.last_current_seq.max(Some(cur.seq));
        // F8: the pin expired from the partner's metadata.
        if let Some(pin) = w.pinned {
            let gone = !alive.contains(&pin)
                && !w
                    .verdicts
                    .iter()
                    .any(|v| v.operation == "pin-expired" && v.snapshot_id == pin);
            if gone {
                let f = Findings {
                    facts: vec![finding(
                        "F8",
                        format!("the pinned snapshot {pin} expired from the producer's table: reads at the pin now fail. Accept a newer snapshot, or ask the producer to keep snapshots longer"),
                        None,
                    )],
                    ..Default::default()
                };
                push(
                    w,
                    pin,
                    None,
                    "pin-expired",
                    cur.committed_at_ms,
                    f,
                    SnapshotProfile::default(),
                    ids.next().unwrap_or_default(),
                );
            }
        }
        w.last_seen = Some(cur.id);
        w.last_checked_at = Some(now.clone());
        w.updated_at = now;
        Ok(
            json!({ "judged": judged, "status": w.status, "pinned_snapshot_id": w.pinned.map(|p| p.to_string()) }),
        )
    }

    /// A human accepts the current snapshot. Agents are refused, and the refusal is audited.
    pub fn watch_accept(&mut self, actor: &Actor) -> Result<Value> {
        let r = self.watch_accept_inner(actor);
        self.sync_pinned_view();
        r
    }

    fn watch_accept_inner(&mut self, actor: &Actor) -> Result<Value> {
        let is_agent = self
            .state
            .identities
            .iter()
            .any(|i| i.subject == actor.subject && i.agent);
        if is_agent || actor.role < Role::Approver {
            let why = if is_agent {
                "agent tokens cannot accept a watched snapshot: it needs a human with their own token".to_string()
            } else {
                format!(
                    "{} cannot accept a watched snapshot: it needs the approver role",
                    actor.subject
                )
            };
            self.audit(
                actor,
                "watch.accept",
                "watched_table",
                Some(WATCH_ID.into()),
                Some(PARTNER_CATALOG.into()),
                "DENIED",
                403,
                json!({ "reason": why }),
            );
            return Err(IceAgeError::Forbidden(why));
        }
        let now = self.now_str();
        let subject = actor.subject.clone();
        let u = self.upstream()?;
        let cur = u
            .current
            .ok_or_else(|| IceAgeError::InvalidInput("nothing to accept".into()))?;
        let fields = u
            .snapshot(cur)
            .map(|s| s.fields.clone())
            .unwrap_or_default();
        let w = &mut u.watch;
        let mut accepted = 0;
        let mut absorbed = 0;
        for v in w.verdicts.iter_mut() {
            if v.decision == DECISION_HOLD && v.accepted_by.is_none() {
                v.accepted_by = Some(subject.clone());
                v.accepted_at = Some(now.clone());
                accepted += 1;
                if v.profile.appended {
                    w.state.absorb(&fields, &v.profile);
                    w.state.rebase(&v.profile, &v.findings);
                    absorbed += 1;
                }
            }
        }
        w.state.absorb(&fields, &SnapshotProfile::default());
        w.pinned = Some(cur);
        if w.status != "paused" {
            w.status = "watching".into();
        }
        w.updated_at = now;
        let out = json!({
            "watch_id": WATCH_ID,
            "pinned_snapshot_id": cur.to_string(),
            "accepted_verdicts": accepted,
            "absorbed_snapshots": absorbed,
            "status": w.status,
        });
        self.audit(
            actor,
            "watch.accept",
            "watched_table",
            Some(WATCH_ID.into()),
            Some(PARTNER_CATALOG.into()),
            "SUCCESS",
            200,
            out.clone(),
        );
        Ok(out)
    }

    pub fn watch_set_status(&mut self, status: &str) -> Result<Value> {
        let u = self.upstream()?;
        let w = &mut u.watch;
        w.status = match (w.status.as_str(), status) {
            (_, "paused") => "paused".into(),
            ("paused", "watching") => {
                if w.verdicts.iter().any(|v| v.decision == DECISION_HOLD && v.accepted_by.is_none()) {
                    "held".into()
                } else {
                    "watching".into()
                }
            }
            (cur, want) if cur == want => w.status.clone(),
            (cur, want) => {
                return Err(IceAgeError::InvalidInput(format!(
                    "cannot move a watched table from {cur} to {want}: pause, resume, or accept a snapshot (human only)"
                )))
            }
        };
        Ok(self.watch_dto())
    }

    pub fn watch_dto(&self) -> Value {
        let Some(u) = self.state.upstream.as_ref() else {
            return Value::Null;
        };
        let w = &u.watch;
        json!({
            "id": WATCH_ID,
            "catalog_id": PARTNER_CATALOG,
            "table_fqn": PARTNER_TABLE,
            "contract_json": w.contract,
            "status": w.status,
            "pinned_snapshot_id": w.pinned.map(|p| p.to_string()),
            "last_seen_snapshot_id": w.last_seen.map(|p| p.to_string()),
            "table_uuid": "7d1c2a9e-partner-co-payments",
            "created_by": w.created_by,
            "created_at": w.created_at,
            "updated_at": w.updated_at,
            "last_checked_at": w.last_checked_at,
            "last_error": Value::Null,
        })
    }

    /// The pinned view, shaped like the server's `WatchViewRecord`, plus what the playground can
    /// show and the server cannot: the version log and what a reader of the view sees.
    fn views_dto(&self) -> Value {
        let Some(u) = self.state.upstream.as_ref() else {
            return json!([]);
        };
        let Some(latest) = u.view_versions.last() else {
            return json!([]);
        };
        let first = u.view_versions.first().unwrap_or(latest);
        json!([{
            "id": VIEW_ID,
            "watch_id": WATCH_ID,
            "catalog_id": "acme",
            "view_fqn": PINNED_VIEW,
            "source_ref": VIEW_SOURCE_REF,
            "published_snapshot_id": latest.pin.to_string(),
            "published_at": latest.at,
            "last_error": Value::Null,
            "created_by": u.watch.created_by,
            "created_at": first.at,
            "versions": u.view_versions.iter().rev().take(8).enumerate().map(|(i, v)| json!({
                "version": u.view_versions.len() - i,
                "pin": v.pin.to_string(),
                "at": v.at,
            })).collect::<Vec<_>>(),
            "reads": u.reads_at(latest.pin),
            "table_now": u.current.map(|c| u.reads_at(c)),
        }])
    }

    pub fn watch_list_dto(&mut self) -> Result<Value> {
        self.upstream()?;
        Ok(json!({ "watched_tables": [self.watch_dto()] }))
    }

    fn verdicts_newest_first(&self) -> Vec<&SimVerdict> {
        self.state
            .upstream
            .as_ref()
            .map(|u| u.watch.verdicts.iter().rev().collect())
            .unwrap_or_default()
    }

    pub fn watch_detail_dto(&mut self, id: &str) -> Result<Value> {
        check_id(id)?;
        self.upstream()?;
        let verdicts: Vec<Value> = self
            .verdicts_newest_first()
            .into_iter()
            .map(|v| {
                json!({
                    "id": v.id,
                    "watch_id": WATCH_ID,
                    "snapshot_id": v.snapshot_id.to_string(),
                    "parent_snapshot_id": v.parent_snapshot_id.map(|p| p.to_string()),
                    "operation": v.operation,
                    "committed_at_ms": v.committed_at_ms,
                    "decision": v.decision,
                    "findings_json": v.findings,
                    // The playground holds no manifests, so it reports no bytes read.
                    "manifest_bytes": 0,
                    "judge_ms": 0,
                    "created_at": v.created_at,
                    "accepted_by": v.accepted_by,
                    "accepted_at": v.accepted_at,
                })
            })
            .collect();
        Ok(
            json!({ "watched_table": self.watch_dto(), "verdicts": verdicts, "views": self.views_dto() }),
        )
    }

    pub fn watch_card_dto(&mut self, id: &str) -> Result<Value> {
        check_id(id)?;
        self.upstream()?;
        let u = self.state.upstream.as_ref().expect("seeded above");
        let w = &u.watch;
        let contract_json = serde_json::to_value(&w.contract).unwrap_or_default();
        let state_json = serde_json::to_value(&w.state).unwrap_or_default();
        let findings: Vec<Value> = self
            .verdicts_newest_first()
            .iter()
            .map(|v| serde_json::to_value(&v.findings).unwrap_or_default())
            .collect();
        let vs: Vec<CardVerdict> = self
            .verdicts_newest_first()
            .iter()
            .zip(findings.iter())
            .map(|(v, f)| CardVerdict {
                snapshot_id: v.snapshot_id,
                operation: Some(&v.operation),
                committed_at_ms: v.committed_at_ms,
                decision: &v.decision,
                findings_json: f,
                accepted_by: v.accepted_by.as_deref(),
            })
            .collect();
        let subject = CardSubject {
            table_fqn: PARTNER_TABLE,
            catalog_id: PARTNER_CATALOG,
            table_uuid: Some("7d1c2a9e-partner-co-payments"),
            status: &w.status,
            pinned_snapshot_id: w.pinned,
            last_seen_snapshot_id: w.last_seen,
            contract_json: &contract_json,
            state_json: &state_json,
            last_checked_at: w.last_checked_at.as_deref(),
            last_error: None,
        };
        Ok(build_card(&subject, &vs))
    }
}

fn check_id(id: &str) -> Result<()> {
    if id == WATCH_ID {
        Ok(())
    } else {
        Err(IceAgeError::NotFound(format!("watched table {id}")))
    }
}

fn profile_of(s: &SimSnapshot) -> SnapshotProfile {
    SnapshotProfile {
        operation: Some(s.operation.clone()),
        appended: matches!(s.operation.as_str(), "append" | "overwrite") && !s.added.is_empty(),
        files: s.added.clone(),
        deleted_files: s.deleted_files,
        deleted_rows: s.deleted_rows,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenarios::ACME;

    fn pg() -> Playground {
        let mut p = Playground::new_at(ACME, 1_766_000_000_000).unwrap();
        p.seed_upstream();
        p
    }

    fn status(p: &Playground) -> String {
        p.state.upstream.as_ref().unwrap().watch.status.clone()
    }

    #[test]
    fn seeded_days_all_pass_and_the_pin_follows_them() {
        let p = pg();
        let u = p.state.upstream.as_ref().unwrap();
        assert_eq!(u.watch.verdicts.len(), (SEED_DAYS - 1) as usize);
        assert!(
            u.watch.verdicts.iter().all(|v| v.decision == "ADVANCE"),
            "{:?}",
            u.watch
                .verdicts
                .iter()
                .map(|v| &v.findings)
                .collect::<Vec<_>>()
        );
        assert_eq!(u.watch.pinned, u.current);
    }

    #[test]
    fn each_partner_change_gets_the_e2_verdict() {
        for (kind, expect_hold, rule) in [
            ("normal", false, ""),
            ("add_column", false, ""),
            ("rename", true, "F1"),
            ("cents", true, "S2"),
            ("new_currency", true, "F5"),
            ("duplicates", true, "F4"),
            ("rewind", true, "F3"),
        ] {
            let mut p = pg();
            let out = p.partner_commit(kind).unwrap();
            let judged = out["check"]["judged"].as_array().unwrap();
            let held = judged.iter().any(|v| v["decision"] == "HOLD");
            assert_eq!(held, expect_hold, "{kind}: {out}");
            if expect_hold {
                let text = out["check"].to_string();
                assert!(
                    text.contains(&format!("\"rule\":\"{rule}\"")),
                    "{kind} should fire {rule}: {text}"
                );
                assert_eq!(status(&p), "held");
            }
        }
    }

    #[test]
    fn a_rewind_is_one_fact_and_old_snapshots_are_not_judged_again() {
        let mut p = pg();
        p.partner_commit("cents").unwrap();
        let bob = Actor {
            subject: "bob".into(),
            role: Role::Approver,
        };
        p.watch_accept(&bob).unwrap();
        let before = p.state.upstream.as_ref().unwrap().watch.verdicts.len();
        let out = p.partner_commit("rewind").unwrap();
        let judged = out["check"]["judged"].as_array().unwrap();
        assert_eq!(judged.len(), 1, "{out}");
        assert_eq!(judged[0]["operation"], "ref-moved");
        assert_eq!(
            p.state.upstream.as_ref().unwrap().watch.verdicts.len(),
            before + 1
        );
        // The partner carries on from the rolled-back snapshot: a normal day is judged.
        let out = p.partner_commit("normal").unwrap();
        assert_eq!(out["check"]["judged"].as_array().unwrap().len(), 1, "{out}");
    }

    #[test]
    fn only_a_human_approver_accepts_and_an_expired_pin_is_a_fact() {
        let mut p = pg();
        p.partner_commit("cents").unwrap();
        let pin_before = p.state.upstream.as_ref().unwrap().watch.pinned;
        p.state.identities.push(crate::model::Identity {
            subject: "watchbot".into(),
            role: "approver".into(),
            display_name: "bot".into(),
            title: String::new(),
            description: String::new(),
            agent: true,
        });
        let bot = Actor {
            subject: "watchbot".into(),
            role: Role::Approver,
        };
        assert!(p.watch_accept(&bot).is_err());
        let alice = Actor {
            subject: "alice".into(),
            role: Role::Engineer,
        };
        assert!(p.watch_accept(&alice).is_err());
        assert!(
            p.state
                .audit
                .iter()
                .filter(|e| e.action == "watch.accept" && e.outcome == "DENIED")
                .count()
                >= 2
        );

        // While held, the partner expires old snapshots: the held pin is gone.
        p.partner_commit("expire").unwrap();
        let w = &p.state.upstream.as_ref().unwrap().watch;
        assert_eq!(w.pinned, pin_before);
        assert!(w.verdicts.iter().any(|v| v.operation == "pin-expired"));

        let bob = Actor {
            subject: "bob".into(),
            role: Role::Approver,
        };
        let out = p.watch_accept(&bob).unwrap();
        assert_eq!(out["status"], "watching");
        let u = p.state.upstream.as_ref().unwrap();
        assert_eq!(u.watch.pinned, u.current);
        // The accepted cents scale is now the baseline: another cents day passes.
        p.partner_commit("cents").unwrap();
        assert_eq!(status(&p), "watching");
    }

    #[test]
    fn the_pinned_view_follows_the_pin_and_not_a_held_snapshot() {
        let mut p = pg();
        p.partner_commit("normal").unwrap();
        let d = p.watch_detail_dto(WATCH_ID).unwrap();
        let v = &d["views"][0];
        let pin = d["watched_table"]["pinned_snapshot_id"].clone();
        assert_eq!(v["published_snapshot_id"], pin);
        let dollars = v["reads"]["max_amount"].as_f64().unwrap();

        p.partner_commit("cents").unwrap();
        assert_eq!(status(&p), "held");
        let d = p.watch_detail_dto(WATCH_ID).unwrap();
        let v = &d["views"][0];
        assert_eq!(
            v["published_snapshot_id"], pin,
            "a held snapshot never reaches the view"
        );
        assert_eq!(v["reads"]["max_amount"].as_f64().unwrap(), dollars);
        assert!(v["table_now"]["max_amount"].as_f64().unwrap() > dollars * 50.0);

        let bob = Actor {
            subject: "bob".into(),
            role: Role::Approver,
        };
        p.watch_accept(&bob).unwrap();
        let d = p.watch_detail_dto(WATCH_ID).unwrap();
        let v = &d["views"][0];
        assert_eq!(
            v["published_snapshot_id"],
            d["watched_table"]["pinned_snapshot_id"]
        );
        assert!(v["reads"]["max_amount"].as_f64().unwrap() > dollars * 50.0);
        assert_eq!(v["versions"][0]["pin"], v["published_snapshot_id"]);
    }
}
