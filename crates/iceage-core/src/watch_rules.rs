//! The rules that judge an upstream Iceberg table from its metadata alone. Pure: no IO, so the
//! server (`iceage_ops::watch`) and the browser playground run the same code.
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

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{IceAgeError, Result};

/// A top-level field of the snapshot's schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchField {
    pub id: i32,
    pub name: String,
    #[serde(rename = "type")]
    pub field_type: Value,
}

/// A decoded bound. Dates are days since epoch; timestamps are microseconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BoundValue {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
}

impl BoundValue {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int(n) => Some(*n as f64),
            Self::Float(f) => Some(*f),
            _ => None,
        }
    }

    /// Order two bounds of the same kind; `None` across kinds.
    pub fn partial_cmp_same(&self, other: &Self) -> Option<std::cmp::Ordering> {
        match (self, other) {
            (Self::Str(a), Self::Str(b)) => Some(a.cmp(b)),
            (Self::Bool(a), Self::Bool(b)) => Some(a.cmp(b)),
            _ => self.as_f64()?.partial_cmp(&other.as_f64()?),
        }
    }
}

/// The primitive type name of an Iceberg field type (`"long"`, `"decimal(10,2)"`, ...).
pub fn primitive_type_name(t: &serde_json::Value) -> Option<String> {
    t.as_str().map(|s| s.trim().to_ascii_lowercase())
}

/// Decode a single-value binary bound (Iceberg spec, Appendix D). Files written before a type
/// promotion keep bounds in the write type, so a 4-byte bound of a `long` column decodes as `int`
/// and a 4-byte bound of a `double` column decodes as `float`.
pub fn decode_bound(field_type: &serde_json::Value, raw: &[u8]) -> Option<BoundValue> {
    let t = primitive_type_name(field_type)?;
    let le_i32 = |b: &[u8]| Some(i32::from_le_bytes(b.try_into().ok()?) as i64);
    let le_i64 = |b: &[u8]| Some(i64::from_le_bytes(b.try_into().ok()?));
    match t.as_str() {
        "int" | "date" => le_i32(raw).map(BoundValue::Int),
        "long" | "time" | "timestamp" | "timestamptz" | "timestamp_ns" | "timestamptz_ns" => {
            match raw.len() {
                4 => le_i32(raw).map(BoundValue::Int),
                _ => le_i64(raw).map(BoundValue::Int),
            }
        }
        "float" => Some(BoundValue::Float(
            f32::from_le_bytes(raw.try_into().ok()?) as f64
        )),
        "double" => match raw.len() {
            4 => Some(BoundValue::Float(
                f32::from_le_bytes(raw.try_into().ok()?) as f64
            )),
            _ => Some(BoundValue::Float(f64::from_le_bytes(raw.try_into().ok()?))),
        },
        "string" => String::from_utf8(raw.to_vec()).ok().map(BoundValue::Str),
        "boolean" => raw.first().map(|b| BoundValue::Bool(*b != 0)),
        _ if t.starts_with("decimal") => {
            // Big-endian two's-complement unscaled value; scale from the type.
            let scale: i32 = t
                .split(',')
                .nth(1)?
                .trim_end_matches(')')
                .trim()
                .parse()
                .ok()?;
            if raw.is_empty() || raw.len() > 16 {
                return None;
            }
            let mut buf = if raw[0] & 0x80 != 0 {
                [0xffu8; 16]
            } else {
                [0u8; 16]
            };
            buf[16 - raw.len()..].copy_from_slice(raw);
            let unscaled = i128::from_be_bytes(buf);
            Some(BoundValue::Float(unscaled as f64 / 10f64.powi(scale)))
        }
        _ => None,
    }
}

/// Whether a type name is a date or time type (they advance by design).
pub fn is_temporal(field_type: &serde_json::Value) -> bool {
    primitive_type_name(field_type)
        .is_some_and(|t| t == "date" || t == "time" || t.starts_with("timestamp"))
}

/// Whether a type name is numeric.
pub fn is_numeric(field_type: &serde_json::Value) -> bool {
    primitive_type_name(field_type).is_some_and(|t| {
        matches!(t.as_str(), "int" | "long" | "float" | "double") || t.starts_with("decimal")
    })
}

const BASELINE_KEEP: usize = 100;

pub const DECISION_ADVANCE: &str = "ADVANCE";
pub const DECISION_HOLD: &str = "HOLD";
// ---- contract ----------------------------------------------------------------------------------

/// What the consumer reads from the upstream table, declared by the consumer.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WatchContract {
    /// Columns the consumer reads. Empty means every top-level column.
    #[serde(default)]
    pub used_columns: Vec<String>,
    /// A dense integer key (one value per row) enables the duplicate-key proof.
    #[serde(default)]
    pub key: Option<String>,
    /// Declared numeric ranges. A file bound outside the range is a fact.
    #[serde(default)]
    pub ranges: BTreeMap<String, DeclaredRange>,
    /// Declared string values. A bound outside [min, max] of the set is a fact. A new value that
    /// sorts inside the set's bounds cannot be seen from metadata.
    #[serde(default)]
    pub allowed_values: BTreeMap<String, Vec<String>>,
    /// Appends absorbed before learned rules (S1-S3 and learned F5) apply.
    #[serde(default = "default_warmup")]
    pub warmup_appends: usize,
    /// Hold every `replace`, even one whose totals, null counts and bounds all match. Metadata
    /// cannot show that the values inside those bounds are unchanged (a rewrite that swaps
    /// values within the old range passes), so a consumer that cannot accept that sets this.
    #[serde(default)]
    pub hold_replace: bool,
}

fn default_warmup() -> usize {
    3
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeclaredRange {
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}

impl WatchContract {
    pub fn parse(v: &Value) -> Result<Self> {
        let mut c: WatchContract = serde_json::from_value(v.clone())
            .map_err(|e| IceAgeError::InvalidInput(format!("invalid watch contract: {e}")))?;
        if c.warmup_appends == 0 && v.get("warmup_appends").is_none() {
            c.warmup_appends = default_warmup();
        }
        for (col, r) in &c.ranges {
            let bad = |x: Option<f64>| x.is_some_and(|x| !x.is_finite());
            if bad(r.min) || bad(r.max) {
                return Err(IceAgeError::InvalidInput(format!(
                    "invalid watch contract: the range of {col} must be finite numbers"
                )));
            }
            if r.min.is_none() && r.max.is_none() {
                return Err(IceAgeError::InvalidInput(format!(
                    "invalid watch contract: the range of {col} has neither min nor max"
                )));
            }
            if let (Some(lo), Some(hi)) = (r.min, r.max) {
                if lo > hi {
                    return Err(IceAgeError::InvalidInput(format!(
                        "invalid watch contract: the range of {col} has min {lo} above max {hi}"
                    )));
                }
            }
        }
        if let Some((col, _)) = c.allowed_values.iter().find(|(_, v)| v.is_empty()) {
            return Err(IceAgeError::InvalidInput(format!(
                "invalid watch contract: the declared values of {col} are empty"
            )));
        }
        // A column with declared ranges or values is read, whether or not it is listed.
        if !c.used_columns.is_empty() {
            let declared: Vec<String> = c
                .ranges
                .keys()
                .chain(c.allowed_values.keys())
                .filter(|k| !c.used_columns.contains(k))
                .cloned()
                .collect();
            for k in declared {
                if !c.used_columns.contains(&k) {
                    c.used_columns.push(k);
                }
            }
        }
        Ok(c)
    }
}

// ---- the watcher's memory ----------------------------------------------------------------------

/// Snapshot ids as strings in JSON: they exceed 2^53 and the API is read from JavaScript.
mod opt_id {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &Option<i64>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(id) => s.serialize_str(&id.to_string()),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Num(i64),
            Str(String),
        }
        match Option::<Raw>::deserialize(d)? {
            None => Ok(None),
            Some(Raw::Num(n)) => Ok(Some(n)),
            Some(Raw::Str(t)) => t.trim().parse().map(Some).map_err(serde::de::Error::custom),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AcceptedField {
    pub name: String,
    #[serde(rename = "type")]
    pub field_type: Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WatchState {
    /// Used columns, resolved to field ids once at registration; tracked by id after.
    pub used: BTreeMap<i32, String>,
    pub key_id: Option<i32>,
    /// The last accepted schema, by field id.
    pub accepted: BTreeMap<i32, AcceptedField>,
    pub seen_min: BTreeMap<i32, BoundValue>,
    pub seen_max: BTreeMap<i32, BoundValue>,
    pub base_upper: BTreeMap<i32, Vec<f64>>,
    pub base_null_frac: BTreeMap<i32, Vec<f64>>,
    pub base_added_records: Vec<i64>,
    #[serde(with = "opt_id", default)]
    pub last_current: Option<i64>,
    #[serde(default)]
    pub last_current_seq: Option<i64>,
    /// The pin whose expiry was already reported, so it is reported once.
    #[serde(with = "opt_id", default)]
    pub pin_expired_reported: Option<i64>,
}

impl WatchState {
    /// Resolve the contract's column names to field ids of `schema`.
    pub fn init(contract: &WatchContract, schema: &[WatchField]) -> Result<Self> {
        let mut st = WatchState::default();
        for f in schema {
            st.accepted.insert(
                f.id,
                AcceptedField {
                    name: f.name.clone(),
                    field_type: f.field_type.clone(),
                },
            );
            if contract.used_columns.is_empty() || contract.used_columns.contains(&f.name) {
                st.used.insert(f.id, f.name.clone());
            }
            if contract.key.as_deref() == Some(f.name.as_str()) {
                st.key_id = Some(f.id);
            }
        }
        let missing: Vec<&String> = contract
            .used_columns
            .iter()
            .chain(contract.key.iter())
            .chain(contract.ranges.keys())
            .chain(contract.allowed_values.keys())
            .filter(|c| !schema.iter().any(|f| &f.name == *c))
            .collect();
        if !missing.is_empty() {
            return Err(IceAgeError::InvalidInput(format!(
                "the contract names columns the table does not have: {missing:?}"
            )));
        }
        for f in schema {
            if contract.ranges.contains_key(&f.name) && !is_numeric(&f.field_type) {
                return Err(IceAgeError::InvalidInput(format!(
                    "the contract declares a numeric range on {}, which is not a number column",
                    f.name
                )));
            }
            if contract.allowed_values.contains_key(&f.name)
                && primitive_type_name(&f.field_type).as_deref() != Some("string")
            {
                return Err(IceAgeError::InvalidInput(format!(
                    "the contract declares values on {}, which is not a string column",
                    f.name
                )));
            }
        }
        Ok(st)
    }

    fn is_warm(&self, contract: &WatchContract) -> bool {
        self.base_added_records.len() >= contract.warmup_appends
    }

    /// After a human accepts a held snapshot: the rules that held it take that snapshot as their
    /// new baseline, so an accepted change of scale, nulls or volume is not held again on every
    /// later commit while the old baseline ages out. Call after [`WatchState::absorb`].
    pub fn rebase(&mut self, profile: &SnapshotProfile, findings: &Findings) {
        let fid_of = |name: &str| {
            self.used
                .iter()
                .find(|(_, n)| n.as_str() == name)
                .map(|(fid, _)| *fid)
        };
        for f in &findings.signals {
            match (f.rule.as_str(), f.column.as_deref().and_then(fid_of)) {
                ("S2", Some(fid)) => {
                    let ups: Vec<f64> = profile
                        .files
                        .iter()
                        .filter_map(|p| p.cols.get(&fid)?.upper.as_ref()?.as_f64())
                        .collect();
                    if !ups.is_empty() {
                        self.base_upper.insert(fid, ups);
                    }
                }
                ("S3", Some(fid)) => {
                    let fr: Vec<f64> = profile
                        .files
                        .iter()
                        .filter(|p| p.records > 0)
                        .filter_map(|p| {
                            let nulls = p.cols.get(&fid)?.nulls?;
                            Some(nulls as f64 / p.records as f64)
                        })
                        .collect();
                    if !fr.is_empty() {
                        self.base_null_frac.insert(fid, fr);
                    }
                }
                ("S1", _) => {
                    let n: i64 = profile.files.iter().map(|p| p.records).sum();
                    let len = self.base_added_records.len().max(1);
                    self.base_added_records = vec![n; len];
                }
                _ => {}
            }
        }
    }

    /// Add a passing (or human-accepted) snapshot to the baseline.
    pub fn absorb(&mut self, schema: &[WatchField], profile: &SnapshotProfile) {
        self.accepted = schema
            .iter()
            .map(|f| {
                (
                    f.id,
                    AcceptedField {
                        name: f.name.clone(),
                        field_type: f.field_type.clone(),
                    },
                )
            })
            .collect();
        for (fid, name) in self.used.iter_mut() {
            if let Some(f) = self.accepted.get(fid) {
                *name = f.name.clone();
            }
        }
        if !profile.appended {
            return;
        }
        for file in &profile.files {
            for (fid, c) in &file.cols {
                if let Some(lo) = &c.lower {
                    let replace = match self.seen_min.get(fid) {
                        Some(cur) => lo
                            .partial_cmp_same(cur)
                            .is_none_or(|o| o == std::cmp::Ordering::Less),
                        None => true,
                    };
                    if replace {
                        self.seen_min.insert(*fid, lo.clone());
                    }
                }
                if let Some(hi) = &c.upper {
                    let replace = match self.seen_max.get(fid) {
                        Some(cur) => hi
                            .partial_cmp_same(cur)
                            .is_none_or(|o| o == std::cmp::Ordering::Greater),
                        None => true,
                    };
                    if replace {
                        self.seen_max.insert(*fid, hi.clone());
                    }
                    if let Some(x) = hi.as_f64() {
                        push_capped(self.base_upper.entry(*fid).or_default(), x);
                    }
                }
                if let (true, Some(nulls)) = (file.records > 0, c.nulls) {
                    let frac = nulls as f64 / file.records as f64;
                    push_capped(self.base_null_frac.entry(*fid).or_default(), frac);
                }
            }
        }
        if profile.operation.as_deref() == Some("append") {
            let n: i64 = profile.files.iter().map(|f| f.records).sum();
            push_capped(&mut self.base_added_records, n);
        }
    }
}

fn push_capped<T>(v: &mut Vec<T>, x: T) {
    v.push(x);
    if v.len() > BASELINE_KEEP {
        v.remove(0);
    }
}

fn median(xs: &[f64]) -> Option<f64> {
    if xs.is_empty() {
        return None;
    }
    let mut v = xs.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = v.len();
    Some(if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    })
}

// ---- one snapshot's statistics ----------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ColumnProfile {
    pub lower: Option<BoundValue>,
    pub upper: Option<BoundValue>,
    pub nulls: Option<i64>,
    pub values: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileProfile {
    pub records: i64,
    pub cols: BTreeMap<i32, ColumnProfile>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SnapshotProfile {
    pub operation: Option<String>,
    /// An append or overwrite that added data files.
    pub appended: bool,
    pub files: Vec<FileProfile>,
    pub deleted_files: usize,
    pub deleted_rows: i64,
}

/// Decode a manifest entry's statistics with the snapshot's schema.
// ---- judging -----------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Finding {
    pub rule: String,
    pub what: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
}

pub fn finding(rule: &str, what: String, column: Option<&str>) -> Finding {
    Finding {
        rule: rule.into(),
        what,
        column: column.map(str::to_string),
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Findings {
    pub facts: Vec<Finding>,
    pub signals: Vec<Finding>,
    pub blind: Vec<Finding>,
    pub info: Vec<Finding>,
    pub notes: Vec<String>,
}

impl Findings {
    pub fn holds(&self) -> bool {
        !(self.facts.is_empty() && self.signals.is_empty() && self.blind.is_empty())
    }

    /// The first fact, else signal, else blind spot: the headline of a hold.
    pub fn first(&self) -> Option<&Finding> {
        self.facts
            .first()
            .or(self.signals.first())
            .or(self.blind.first())
    }
}

/// Everything the rules need about one snapshot.
pub struct SnapshotInput<'a> {
    pub operation: Option<&'a str>,
    pub total_records: Option<i64>,
    pub parent_total_records: Option<i64>,
    pub schema: &'a [WatchField],
    pub added: Vec<FileProfile>,
    pub deleted_files: usize,
    pub deleted_rows: i64,
    /// The data files the snapshot removed, with their statistics: what a `replace` must account
    /// for.
    pub removed: Vec<FileProfile>,
    /// Row-level delete files (position or equality) the snapshot added. They remove rows without
    /// removing a data file.
    pub added_delete_files: usize,
    /// Manifest entries that change the table but are not data files this snapshot added or
    /// removed: changes the judge cannot attribute.
    pub unattributed_entries: usize,
}

/// Operations the judge knows. Any other label, or none, is judged by what the manifests show and
/// reported as a blind spot.
const KNOWN_OPERATIONS: &[&str] = &["append", "overwrite", "delete", "replace"];

fn is_promotion(old: &Value, new: &Value) -> bool {
    let (Some(o), Some(n)) = (primitive_type_name(old), primitive_type_name(new)) else {
        return false;
    };
    if matches!(
        (o.as_str(), n.as_str()),
        ("int", "long") | ("float", "double")
    ) {
        return true;
    }
    let dec = |t: &str| -> Option<(u32, u32)> {
        let inner = t.strip_prefix("decimal(")?.strip_suffix(')')?;
        let mut it = inner.split(',');
        Some((
            it.next()?.trim().parse().ok()?,
            it.next()?.trim().parse().ok()?,
        ))
    };
    match (dec(&o), dec(&n)) {
        (Some((op, os)), Some((np, ns))) => os == ns && np >= op,
        _ => false,
    }
}

fn type_str(t: &Value) -> String {
    primitive_type_name(t).unwrap_or_else(|| t.to_string())
}

fn fmt_bound(b: &BoundValue) -> String {
    match b {
        BoundValue::Str(s) => format!("{s:?}"),
        BoundValue::Int(n) => n.to_string(),
        BoundValue::Float(f) => format!("{f}"),
        BoundValue::Bool(b) => b.to_string(),
    }
}

/// Judge one snapshot against the watcher's memory. Pure: the caller decides what to absorb.
pub fn judge(state: &WatchState, contract: &WatchContract, s: &SnapshotInput) -> Findings {
    let mut out = Findings::default();
    let cur: BTreeMap<i32, (&str, &Value)> = s
        .schema
        .iter()
        .map(|f| (f.id, (f.name.as_str(), &f.field_type)))
        .collect();

    // F1: schema, by field id against the last accepted schema.
    for (fid, old) in &state.accepted {
        let used = state.used.contains_key(fid);
        match cur.get(fid) {
            None => {
                let f = finding(
                    "F1",
                    format!("column {} dropped (id {fid})", old.name),
                    Some(&old.name),
                );
                if used {
                    out.facts.push(f)
                } else {
                    out.info.push(f)
                }
            }
            Some((name, ty)) => {
                if *name != old.name {
                    let f = finding(
                        "F1",
                        format!("column id {fid} renamed {} -> {name}", old.name),
                        Some(name),
                    );
                    if used {
                        out.facts.push(f)
                    } else {
                        out.info.push(f)
                    }
                }
                if type_str(ty) != type_str(&old.field_type) {
                    let f = finding(
                        "F1",
                        format!(
                            "column {name} type {} -> {}",
                            type_str(&old.field_type),
                            type_str(ty)
                        ),
                        Some(name),
                    );
                    if is_promotion(&old.field_type, ty) || !used {
                        out.info.push(f)
                    } else {
                        out.facts.push(f)
                    }
                }
            }
        }
    }
    for (fid, (name, ty)) in &cur {
        if !state.accepted.contains_key(fid) {
            out.info.push(finding(
                "F1",
                format!("column {name} ({}) added, id {fid}", type_str(ty)),
                Some(name),
            ));
        }
    }

    // F9: what the judge cannot attribute. Judged by the manifests below all the same.
    let op = s.operation.unwrap_or("");
    if !KNOWN_OPERATIONS.contains(&op) {
        out.blind.push(finding(
            "F9",
            format!(
                "unknown operation {:?}: judged by its manifests, but its intent is unknown",
                s.operation.unwrap_or("none")
            ),
            None,
        ));
    }
    if s.unattributed_entries > 0 {
        out.blind.push(finding(
            "F9",
            format!(
                "{} manifest entries change the table but are not data files this snapshot added \
                 or removed (delete files removed, or entries under another snapshot's id)",
                s.unattributed_entries
            ),
            None,
        ));
    }

    // F2 / F6: what the snapshot removed.
    let added_rows: i64 = s.added.iter().map(|f| f.records).sum();
    if s.added_delete_files > 0 {
        out.facts.push(finding(
            "F2",
            format!(
                "{} row-level delete files added: rows are removed without removing a data file",
                s.added_delete_files
            ),
            None,
        ));
    }
    if op == "replace" {
        judge_replace(state, contract.hold_replace, s, &cur, &mut out);
    } else if s.deleted_rows > 0 || op == "overwrite" || op == "delete" {
        out.facts.push(finding(
            "F2",
            format!(
                "{op}: {} files with {} live rows removed, {added_rows} rows added",
                s.deleted_files, s.deleted_rows
            ),
            None,
        ));
    }

    // New data files are judged whatever the operation says (a `replace` is judged above).
    let appended = op != "replace" && !s.added.is_empty();
    if !appended {
        return out;
    }

    // F4: duplicate key, by pigeonhole on a dense integer key.
    if let Some(kid) = state.key_id {
        if let Some((kname, _)) = cur.get(&kid) {
            for p in &s.added {
                let Some(c) = p.cols.get(&kid) else { continue };
                if let (Some(BoundValue::Int(lo)), Some(BoundValue::Int(hi))) = (&c.lower, &c.upper)
                {
                    let nonnull = p.records - c.nulls.unwrap_or(0);
                    let width = hi - lo + 1;
                    if nonnull > width {
                        out.facts.push(finding(
                            "F4",
                            format!(
                                "a file has {nonnull} {kname} values in [{lo}, {hi}], a range of \
                                 width {width}: a duplicate {kname} is certain"
                            ),
                            Some(kname),
                        ));
                    }
                }
            }
        }
    }

    // F7: a used column the writer left without bounds.
    for fid in state.used.keys() {
        let Some((name, _)) = cur.get(fid) else {
            continue;
        };
        let blind = s.added.iter().any(|p| {
            let c = p.cols.get(fid).cloned().unwrap_or_default();
            let all_null = c.values.is_some() && c.values == c.nulls;
            (c.lower.is_none() || c.upper.is_none()) && !all_null
        });
        if blind {
            out.blind.push(finding(
                "F7",
                format!("no bounds for used column {name}: its values cannot be checked"),
                Some(name),
            ));
        }
    }

    // F5 declared: ranges and values the consumer wrote down. These need no warm-up.
    for fid in state.used.keys() {
        let Some((name, _)) = cur.get(fid) else {
            continue;
        };
        let los: Vec<&BoundValue> = s
            .added
            .iter()
            .filter_map(|p| p.cols.get(fid)?.lower.as_ref())
            .collect();
        let his: Vec<&BoundValue> = s
            .added
            .iter()
            .filter_map(|p| p.cols.get(fid)?.upper.as_ref())
            .collect();
        if let Some(r) = contract.ranges.get(*name) {
            if los
                .iter()
                .chain(his.iter())
                .any(|b| !b.as_f64().is_some_and(f64::is_finite))
            {
                out.blind.push(finding(
                    "F5",
                    format!("{name}: a bound is not a finite number, so the declared range cannot be checked"),
                    Some(name),
                ));
            }
            let nmin = los
                .iter()
                .filter_map(|b| b.as_f64())
                .fold(f64::INFINITY, f64::min);
            let nmax = his
                .iter()
                .filter_map(|b| b.as_f64())
                .fold(f64::NEG_INFINITY, f64::max);
            let below = r.min.is_some_and(|m| nmin.is_finite() && nmin < m);
            let above = r.max.is_some_and(|m| nmax.is_finite() && nmax > m);
            if below || above {
                out.facts.push(finding(
                    "F5",
                    format!(
                        "{name}: bounds [{nmin}, {nmax}] leave the declared range [{}, {}]",
                        r.min
                            .map(|x| x.to_string())
                            .unwrap_or_else(|| "-inf".into()),
                        r.max.map(|x| x.to_string()).unwrap_or_else(|| "inf".into())
                    ),
                    Some(name),
                ));
            }
        }
        if let Some(allowed) = contract.allowed_values.get(*name) {
            let (Some(amin), Some(amax)) = (allowed.iter().min(), allowed.iter().max()) else {
                continue;
            };
            let outside = los.iter().chain(his.iter()).find_map(|b| match b {
                BoundValue::Str(v) if v < amin || v > amax => Some(v.clone()),
                _ => None,
            });
            if let Some(v) = outside {
                out.facts.push(finding(
                    "F5",
                    format!("{name}: value {v:?} is not one of the declared values {allowed:?}"),
                    Some(name),
                ));
            }
        }
    }

    if !state.is_warm(contract) {
        out.notes.push(format!(
            "warming up: {} of {} appends absorbed; learned rules (S1-S3, learned F5) start after",
            state.base_added_records.len(),
            contract.warmup_appends
        ));
        return out;
    }

    for fid in state.used.keys() {
        if Some(*fid) == state.key_id {
            continue;
        }
        let Some((name, ty)) = cur.get(fid) else {
            continue;
        };
        if is_temporal(ty) {
            continue;
        }
        let los: Vec<&BoundValue> = s
            .added
            .iter()
            .filter_map(|p| p.cols.get(fid)?.lower.as_ref())
            .collect();
        let his: Vec<&BoundValue> = s
            .added
            .iter()
            .filter_map(|p| p.cols.get(fid)?.upper.as_ref())
            .collect();
        let (smin, smax) = (state.seen_min.get(fid), state.seen_max.get(fid));
        if let (false, false, Some(smin), Some(smax)) = (los.is_empty(), his.is_empty(), smin, smax)
        {
            let nmin = los
                .iter()
                .copied()
                .reduce(|a, b| {
                    if b.partial_cmp_same(a) == Some(std::cmp::Ordering::Less) {
                        b
                    } else {
                        a
                    }
                })
                .unwrap();
            let nmax = his
                .iter()
                .copied()
                .reduce(|a, b| {
                    if b.partial_cmp_same(a) == Some(std::cmp::Ordering::Greater) {
                        b
                    } else {
                        a
                    }
                })
                .unwrap();
            let lt = |a: &BoundValue, b: &BoundValue| {
                a.partial_cmp_same(b) == Some(std::cmp::Ordering::Less)
            };
            let outside = lt(nmin, smin) || lt(smax, nmax);
            let declared =
                contract.ranges.contains_key(*name) || contract.allowed_values.contains_key(*name);
            if outside && !declared {
                let what = format!(
                    "{name}: bounds now [{}, {}], outside everything seen [{}, {}]",
                    fmt_bound(nmin),
                    fmt_bound(nmax),
                    fmt_bound(smin),
                    fmt_bound(smax)
                );
                if matches!(nmin, BoundValue::Str(_)) {
                    // A string outside the known domain is a value never seen before.
                    out.facts
                        .push(finding("F5", format!("new value: {what}"), Some(name)));
                } else {
                    out.info
                        .push(finding("F5", format!("new extreme: {what}"), Some(name)));
                }
            }
            // S2: scale.
            if is_numeric(ty) {
                let new_his: Vec<f64> = his.iter().filter_map(|b| b.as_f64()).collect();
                if let (Some(m_new), Some(m_base)) = (
                    median(&new_his),
                    state.base_upper.get(fid).and_then(|v| median(v)),
                ) {
                    if m_base != 0.0 {
                        let ratio = m_new / m_base;
                        if !(0.2..=5.0).contains(&ratio) {
                            let shown = fmt_ratio(ratio);
                            out.signals.push(finding(
                                "S2",
                                format!("{name}: median file upper bound x{shown} of baseline"),
                                Some(name),
                            ));
                        }
                    }
                }
            }
        }
        // S3: nulls. A file without a null count for the column cannot be checked.
        if s.added
            .iter()
            .any(|p| p.records > 0 && p.cols.get(fid).and_then(|c| c.nulls).is_none())
        {
            out.blind.push(finding(
                "F7",
                format!("no null count for used column {name}: its nulls cannot be checked"),
                Some(name),
            ));
        }
        let recs: i64 = s.added.iter().map(|p| p.records).sum();
        let nulls: i64 = s
            .added
            .iter()
            .map(|p| p.cols.get(fid).and_then(|c| c.nulls).unwrap_or(0))
            .sum();
        if let Some(base) = state.base_null_frac.get(fid).and_then(|v| median(v)) {
            if recs > 0 && nulls as f64 / recs as f64 - base > 0.2 {
                out.signals.push(finding(
                    "S3",
                    format!(
                        "{name}: null fraction {:.2} vs baseline {base:.2}",
                        nulls as f64 / recs as f64
                    ),
                    Some(name),
                ));
            }
        }
    }

    // S1: volume.
    if op == "append" && appended {
        let base: Vec<f64> = state.base_added_records.iter().map(|n| *n as f64).collect();
        if let Some(med) = median(&base) {
            let n = added_rows as f64;
            if !(0.5 * med..=1.5 * med).contains(&n) {
                out.signals.push(finding(
                    "S1",
                    format!("added {added_rows} records vs baseline median {med:.0}"),
                    None,
                ));
            }
        }
    }
    out
}

/// A `replace` (compaction) rewrites files without changing the data. From metadata that can be
/// checked, not proved: the totals and the rows added and removed must match, and for every used
/// column the null count must match and the new files' bounds must lie within the removed files'
/// bounds. A difference is a fact; statistics that are missing are a blind spot.
fn judge_replace(
    state: &WatchState,
    hold_replace: bool,
    s: &SnapshotInput,
    cur: &BTreeMap<i32, (&str, &Value)>,
    out: &mut Findings,
) {
    if let (Some(p), Some(t)) = (s.parent_total_records, s.total_records) {
        if p != t {
            out.facts.push(finding(
                "F6",
                format!("replace changed total records {p} -> {t}"),
                None,
            ));
            return;
        }
    }
    let added: i64 = s.added.iter().map(|f| f.records).sum();
    let removed: i64 = s.removed.iter().map(|f| f.records).sum();
    if added != removed {
        out.facts.push(finding(
            "F6",
            format!("replace added {added} rows and removed {removed}"),
            None,
        ));
        return;
    }
    let mut unchecked = Vec::new();
    for fid in state.used.keys() {
        let Some((name, _)) = cur.get(fid) else {
            continue;
        };
        let col = |files: &[FileProfile]| -> Option<(i64, Option<BoundValue>, Option<BoundValue>)> {
            let mut nulls = 0;
            let (mut lo, mut hi): (Option<BoundValue>, Option<BoundValue>) = (None, None);
            for f in files {
                let c = f.cols.get(fid)?;
                nulls += c.nulls?;
                let all_null = c.values.is_some() && c.values == c.nulls;
                if all_null {
                    continue;
                }
                let (l, h) = (c.lower.clone()?, c.upper.clone()?);
                if lo
                    .as_ref()
                    .is_none_or(|x| l.partial_cmp_same(x) == Some(std::cmp::Ordering::Less))
                {
                    lo = Some(l);
                }
                if hi
                    .as_ref()
                    .is_none_or(|x| h.partial_cmp_same(x) == Some(std::cmp::Ordering::Greater))
                {
                    hi = Some(h);
                }
            }
            Some((nulls, lo, hi))
        };
        let (Some((an, alo, ahi)), Some((rn, rlo, rhi))) = (col(&s.added), col(&s.removed)) else {
            unchecked.push(name.to_string());
            continue;
        };
        if an != rn {
            out.facts.push(finding(
                "F6",
                format!("replace changed the null count of {name}: {rn} -> {an}"),
                Some(name),
            ));
        }
        let below = matches!((&alo, &rlo), (Some(a), Some(r)) if a.partial_cmp_same(r) != Some(std::cmp::Ordering::Greater) && a != r);
        let above = matches!((&ahi, &rhi), (Some(a), Some(r)) if a.partial_cmp_same(r) != Some(std::cmp::Ordering::Less) && a != r);
        let appeared = alo.is_some() && rlo.is_none();
        if below || above || appeared {
            out.facts.push(finding(
                "F6",
                format!(
                    "replace wrote {name} values outside the files it removed: [{}, {}] vs [{}, {}]",
                    alo.as_ref().map(fmt_bound).unwrap_or_else(|| "none".into()),
                    ahi.as_ref().map(fmt_bound).unwrap_or_else(|| "none".into()),
                    rlo.as_ref().map(fmt_bound).unwrap_or_else(|| "none".into()),
                    rhi.as_ref().map(fmt_bound).unwrap_or_else(|| "none".into()),
                ),
                Some(name),
            ));
        }
    }
    if !unchecked.is_empty() {
        out.blind.push(finding(
            "F6",
            format!(
                "replace: no statistics to check {} against the files it removed",
                unchecked.join(", ")
            ),
            None,
        ));
    }
    if out
        .facts
        .iter()
        .chain(out.blind.iter())
        .all(|f| f.rule != "F6")
    {
        if hold_replace {
            out.blind.push(finding(
                "F6",
                format!(
                    "replace: {added} rows rewritten; totals, null counts and bounds match, but \
                     values inside the bounds cannot be checked and the contract holds every replace"
                ),
                None,
            ));
        } else {
            out.notes.push(format!(
                "replace (compaction): {added} rows rewritten; totals, null counts and bounds \
                 match (values inside the bounds are not checked)"
            ));
        }
    }
}

// ---- the table card ----------------------------------------------------------------------------

/// The watched table, as the card needs it.
pub struct CardSubject<'a> {
    pub table_fqn: &'a str,
    pub catalog_id: &'a str,
    pub table_uuid: Option<&'a str>,
    pub status: &'a str,
    pub pinned_snapshot_id: Option<i64>,
    pub last_seen_snapshot_id: Option<i64>,
    pub contract_json: &'a Value,
    pub state_json: &'a Value,
    pub last_checked_at: Option<&'a str>,
    pub last_error: Option<&'a str>,
}

/// One verdict, as the card needs it.
pub struct CardVerdict<'a> {
    pub snapshot_id: i64,
    pub operation: Option<&'a str>,
    pub committed_at_ms: i64,
    pub decision: &'a str,
    pub findings_json: &'a Value,
    pub accepted_by: Option<&'a str>,
}

/// What an agent (or a person) reads to explain a watched table. Built from IceAge's own records:
/// no catalog call, no data read. The rules decide; the card is for explaining.
pub fn build_card(w: &CardSubject, verdicts: &[CardVerdict]) -> Value {
    let state: WatchState = serde_json::from_value(w.state_json.clone()).unwrap_or_default();
    let name_of = |fid: &i32| {
        state
            .accepted
            .get(fid)
            .map(|f| f.name.clone())
            .unwrap_or_else(|| format!("id {fid}"))
    };
    let schema: Vec<Value> = state
        .accepted
        .iter()
        .map(|(fid, f)| {
            json!({
                "id": fid,
                "name": f.name,
                "type": type_str(&f.field_type),
                "used_by_consumer": state.used.contains_key(fid),
                "key": state.key_id == Some(*fid),
            })
        })
        .collect();
    let columns: serde_json::Map<String, Value> = state
        .used
        .keys()
        .map(|fid| {
            (
                name_of(fid),
                json!({
                    "seen_min": state.seen_min.get(fid).map(fmt_bound),
                    "seen_max": state.seen_max.get(fid).map(fmt_bound),
                    "median_file_upper": state.base_upper.get(fid).and_then(|v| median(v)),
                    "median_null_fraction": state.base_null_frac.get(fid).and_then(|v| median(v)),
                }),
            )
        })
        .collect();
    let base: Vec<f64> = state.base_added_records.iter().map(|n| *n as f64).collect();
    let recent: Vec<Value> = verdicts
        .iter()
        .take(10)
        .map(|v| {
            json!({
                "snapshot_id": v.snapshot_id.to_string(),
                "operation": v.operation,
                "committed_at_ms": v.committed_at_ms,
                "decision": v.decision,
                "facts": v.findings_json.get("facts"),
                "signals": v.findings_json.get("signals"),
                "blind": v.findings_json.get("blind"),
                "info": v.findings_json.get("info"),
                "notes": v.findings_json.get("notes"),
                "accepted_by": v.accepted_by,
            })
        })
        .collect();
    let open_holds = verdicts
        .iter()
        .filter(|v| v.decision == DECISION_HOLD && v.accepted_by.is_none())
        .count();
    json!({
        "card_version": 1,
        "what_this_is": "A watched upstream Iceberg table, judged from its metadata only. Facts are \
            certain from the metadata; signals are statistical; blind spots are what the metadata \
            cannot show. The rules hold the pin; only a human can accept a held snapshot. Use this \
            card to explain what changed and what it may mean for the consumer, not to decide.",
        "table": w.table_fqn,
        "catalog_id": w.catalog_id,
        "table_uuid": w.table_uuid,
        "status": w.status,
        "pinned_snapshot_id": w.pinned_snapshot_id.map(|p| p.to_string()),
        "last_seen_snapshot_id": w.last_seen_snapshot_id.map(|p| p.to_string()),
        "open_holds": open_holds,
        "contract": w.contract_json,
        "schema": schema,
        "baseline": {
            "appends_absorbed": state.base_added_records.len(),
            "median_added_records": median(&base),
            "columns": columns,
        },
        "recent_verdicts": recent,
        "rules": {
            "F1": "schema change of a used column, by field id (fact); promotions and unused columns are info",
            "F2": "overwrite or delete removed live rows, or row-level delete files were added (fact)",
            "F3": "history rewound, table replaced (fact) or expired unjudged (blind)",
            "F4": "duplicate key proven by pigeonhole on the key's bounds (fact)",
            "F5": "value outside a declared range or set, or a new string value (fact); a new numeric extreme without a declared range is info",
            "F6": "compaction changed the row count, a column's null count, or wrote values outside the files it removed (fact); no statistics to check (blind)",
            "F7": "used column without bounds (blind)",
            "F8": "pinned snapshot expired from the producer's metadata (fact)",
            "F9": "an unknown operation, or manifest entries under another snapshot's id (blind)",
            "S1": "append volume outside 0.5-1.5x the median (signal)",
            "S2": "median file upper bound moved more than 5x (signal)",
            "S3": "null fraction up more than 20 points (signal)",
        },
        "cannot_see": [
            "a new value that sorts inside the known bounds (for example a new currency between two known ones)",
            "a change of meaning inside the same range (units, rounding, time zone)",
            "statistics the writer got wrong: bounds are only as honest as the producer's writer",
        ],
        "last_checked_at": w.last_checked_at,
        "last_error": w.last_error,
    })
}

/// A ratio for a finding. A shrink (cents back to dollars) is a small number: it keeps two
/// significant digits ("x0.010"), never "x0.0".
fn fmt_ratio(ratio: f64) -> String {
    if ratio >= 1.0 || ratio <= 0.0 {
        format!("{ratio:.1}")
    } else {
        let digits = (1.0 - ratio.log10().floor()).clamp(1.0, 8.0) as usize;
        format!("{ratio:.digits$}")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn small_ratios_keep_two_significant_digits() {
        assert_eq!(super::fmt_ratio(99.2), "99.2");
        assert_eq!(super::fmt_ratio(0.0101), "0.010");
        assert_eq!(super::fmt_ratio(0.15), "0.15");
    }

    use super::*;

    fn schema(fields: &[(i32, &str, &str)]) -> Vec<WatchField> {
        fields
            .iter()
            .map(|(id, n, t)| WatchField {
                id: *id,
                name: (*n).into(),
                field_type: json!(t),
            })
            .collect()
    }

    fn base_schema() -> Vec<WatchField> {
        schema(&[
            (1, "payment_id", "long"),
            (2, "day", "date"),
            (3, "amount", "double"),
            (4, "currency", "string"),
        ])
    }

    fn contract() -> WatchContract {
        WatchContract {
            used_columns: vec![
                "payment_id".into(),
                "day".into(),
                "amount".into(),
                "currency".into(),
            ],
            key: Some("payment_id".into()),
            warmup_appends: 3,
            ..Default::default()
        }
    }

    fn col(lo: BoundValue, hi: BoundValue, nulls: i64, values: i64) -> ColumnProfile {
        ColumnProfile {
            lower: Some(lo),
            upper: Some(hi),
            nulls: Some(nulls),
            values: Some(values),
        }
    }

    /// A day's append: keys [k, k+n), amounts in [10, amax], currency USD.
    fn file(k: i64, n: i64, amax: f64, cur_hi: &str) -> FileProfile {
        let mut cols = BTreeMap::new();
        cols.insert(1, col(BoundValue::Int(k), BoundValue::Int(k + n - 1), 0, n));
        cols.insert(2, col(BoundValue::Int(20000), BoundValue::Int(20000), 0, n));
        cols.insert(
            3,
            col(BoundValue::Float(10.0), BoundValue::Float(amax), 0, n),
        );
        cols.insert(
            4,
            col(
                BoundValue::Str("USD".into()),
                BoundValue::Str(cur_hi.into()),
                0,
                n,
            ),
        );
        FileProfile { records: n, cols }
    }

    fn append(files: Vec<FileProfile>) -> SnapshotProfile {
        SnapshotProfile {
            operation: Some("append".into()),
            appended: true,
            files,
            deleted_files: 0,
            deleted_rows: 0,
        }
    }

    fn input<'a>(sch: &'a [WatchField], op: &'a str, files: Vec<FileProfile>) -> SnapshotInput<'a> {
        SnapshotInput {
            operation: Some(op),
            total_records: None,
            parent_total_records: None,
            schema: sch,
            added: files,
            deleted_files: 0,
            deleted_rows: 0,
            removed: vec![],
            added_delete_files: 0,
            unattributed_entries: 0,
        }
    }

    fn warm_state() -> WatchState {
        let sch = base_schema();
        let mut st = WatchState::init(&contract(), &sch).unwrap();
        for d in 0..3 {
            st.absorb(&sch, &append(vec![file(d * 100, 100, 500.0, "USD")]));
        }
        st
    }

    #[test]
    fn a_normal_append_advances() {
        let st = warm_state();
        let sch = base_schema();
        let f = judge(
            &st,
            &contract(),
            &input(&sch, "append", vec![file(300, 100, 480.0, "USD")]),
        );
        assert!(!f.holds(), "{f:?}");
    }

    #[test]
    fn rename_of_a_used_column_is_a_fact_and_a_promotion_is_info() {
        let st = warm_state();
        let renamed = schema(&[
            (1, "payment_id", "long"),
            (2, "day", "date"),
            (3, "amount_usd", "double"),
            (4, "currency", "string"),
        ]);
        let f = judge(
            &st,
            &contract(),
            &input(&renamed, "append", vec![file(300, 100, 480.0, "USD")]),
        );
        assert_eq!(f.facts[0].rule, "F1");
        assert!(f.facts[0].what.contains("renamed amount -> amount_usd"));

        let small = WatchContract {
            used_columns: vec!["payment_id".into()],
            ..Default::default()
        };
        let st2 = WatchState::init(&small, &schema(&[(1, "payment_id", "int")])).unwrap();
        let promoted = schema(&[(1, "payment_id", "long")]);
        let f = judge(&st2, &small, &input(&promoted, "append", vec![]));
        assert!(f.info.iter().any(|i| i.what.contains("int -> long")));
        assert!(f.facts.iter().all(|x| x.rule != "F1"));
    }

    #[test]
    fn duplicate_key_is_proven_by_pigeonhole() {
        let st = warm_state();
        let sch = base_schema();
        // 100 rows whose keys fit in a range of width 50.
        let mut f0 = file(300, 100, 480.0, "USD");
        f0.cols
            .insert(1, col(BoundValue::Int(300), BoundValue::Int(349), 0, 100));
        let f = judge(&st, &contract(), &input(&sch, "append", vec![f0]));
        assert!(f.facts.iter().any(|x| x.rule == "F4"), "{f:?}");
    }

    #[test]
    fn numeric_extreme_is_info_unless_a_declared_range_is_left() {
        let st = warm_state();
        let sch = base_schema();
        let f = judge(
            &st,
            &contract(),
            &input(&sch, "append", vec![file(300, 100, 900.0, "USD")]),
        );
        assert!(
            !f.holds(),
            "a new numeric extreme without a declared range holds nothing: {f:?}"
        );
        assert!(f.info.iter().any(|x| x.rule == "F5"));

        let mut c = contract();
        c.ranges.insert(
            "amount".into(),
            DeclaredRange {
                min: Some(0.0),
                max: Some(800.0),
            },
        );
        let f = judge(
            &st,
            &c,
            &input(&sch, "append", vec![file(300, 100, 900.0, "USD")]),
        );
        assert!(
            f.facts
                .iter()
                .any(|x| x.rule == "F5" && x.what.contains("declared range")),
            "{f:?}"
        );
    }

    #[test]
    fn a_new_string_outside_the_known_domain_is_a_fact_and_one_inside_is_unseen() {
        let st = warm_state();
        let sch = base_schema();
        let f = judge(
            &st,
            &contract(),
            &input(&sch, "append", vec![file(300, 100, 480.0, "ZAR")]),
        );
        assert!(
            f.facts
                .iter()
                .any(|x| x.rule == "F5" && x.what.contains("new value")),
            "{f:?}"
        );

        // Known domain [EUR, USD]: a GBP file sorts inside it, so metadata cannot see it (E2 C6b).
        let mut st2 = warm_state();
        let mut eur = file(300, 100, 480.0, "USD");
        eur.cols.insert(
            4,
            col(
                BoundValue::Str("EUR".into()),
                BoundValue::Str("USD".into()),
                0,
                100,
            ),
        );
        st2.absorb(&sch, &append(vec![eur]));
        let mut gbp = file(400, 100, 480.0, "USD");
        gbp.cols.insert(
            4,
            col(
                BoundValue::Str("GBP".into()),
                BoundValue::Str("USD".into()),
                0,
                100,
            ),
        );
        assert!(!judge(&st2, &contract(), &input(&sch, "append", vec![gbp])).holds());
    }

    #[test]
    fn volume_scale_and_nulls_are_signals() {
        let st = warm_state();
        let sch = base_schema();
        let f = judge(
            &st,
            &contract(),
            &input(&sch, "append", vec![file(300, 400, 480.0, "USD")]),
        );
        assert!(f.signals.iter().any(|x| x.rule == "S1"), "{f:?}");
        let f = judge(
            &st,
            &contract(),
            &input(&sch, "append", vec![file(300, 100, 48000.0, "USD")]),
        );
        assert!(f.signals.iter().any(|x| x.rule == "S2"), "{f:?}");
        let mut nully = file(300, 100, 480.0, "USD");
        nully.cols.insert(
            3,
            col(BoundValue::Float(10.0), BoundValue::Float(480.0), 40, 100),
        );
        let f = judge(&st, &contract(), &input(&sch, "append", vec![nully]));
        assert!(f.signals.iter().any(|x| x.rule == "S3"), "{f:?}");
    }

    #[test]
    fn missing_bounds_are_blind_and_compaction_is_checked_by_count() {
        let st = warm_state();
        let sch = base_schema();
        let mut nb = file(300, 100, 480.0, "USD");
        nb.cols.insert(
            3,
            ColumnProfile {
                lower: None,
                upper: None,
                nulls: Some(0),
                values: Some(100),
            },
        );
        let f = judge(&st, &contract(), &input(&sch, "append", vec![nb]));
        assert!(f.blind.iter().any(|x| x.rule == "F7"));

        let mut i = input(&sch, "replace", vec![]);
        i.parent_total_records = Some(400);
        i.total_records = Some(400);
        assert!(!judge(&st, &contract(), &i).holds());
        i.total_records = Some(399);
        assert!(judge(&st, &contract(), &i)
            .facts
            .iter()
            .any(|x| x.rule == "F6"));

        let mut d = input(&sch, "overwrite", vec![file(300, 50, 480.0, "USD")]);
        d.deleted_files = 1;
        d.deleted_rows = 100;
        assert!(judge(&st, &contract(), &d)
            .facts
            .iter()
            .any(|x| x.rule == "F2"));
    }

    /// A compaction keeps the rows: totals, rows, null counts and bounds are checked against the
    /// files it removed, and what cannot be checked holds.
    #[test]
    fn a_replace_must_account_for_the_files_it_removed() {
        let st = warm_state();
        let sch = base_schema();
        let rules = |f: &Findings, kind: &str| -> Vec<String> {
            let v = match kind {
                "fact" => &f.facts,
                _ => &f.blind,
            };
            v.iter().map(|x| x.rule.clone()).collect()
        };
        let mut i = input(&sch, "replace", vec![file(300, 100, 480.0, "USD")]);
        i.parent_total_records = Some(400);
        i.total_records = Some(400);
        i.removed = vec![file(300, 50, 480.0, "USD"), file(350, 50, 470.0, "USD")];
        assert!(
            !judge(&st, &contract(), &i).holds(),
            "a real compaction passes"
        );

        // Same totals and rows, but the amounts were rewritten (x100): bounds leave the old ones.
        i.added = vec![file(300, 100, 48_000.0, "USD")];
        let f = judge(&st, &contract(), &i);
        assert!(rules(&f, "fact").contains(&"F6".to_string()), "{f:?}");

        // Same bounds, more nulls.
        let mut nulled = file(300, 100, 480.0, "USD");
        nulled.cols.get_mut(&3).unwrap().nulls = Some(40);
        i.added = vec![nulled];
        assert!(rules(&judge(&st, &contract(), &i), "fact").contains(&"F6".to_string()));

        // No statistics on the removed files: cannot be checked, so it holds.
        let mut bare = file(300, 100, 480.0, "USD");
        bare.cols.clear();
        i.added = vec![file(300, 100, 480.0, "USD")];
        i.removed = vec![bare];
        assert!(rules(&judge(&st, &contract(), &i), "blind").contains(&"F6".to_string()));

        // Rows added and removed differ although the summary totals agree.
        i.removed = vec![file(300, 60, 480.0, "USD")];
        assert!(rules(&judge(&st, &contract(), &i), "fact").contains(&"F6".to_string()));

        // Values swapped inside the old bounds look like a compaction: it passes, and its note
        // says what was not checked, unless the contract holds every replace.
        i.added = vec![file(300, 100, 480.0, "USD")];
        i.removed = vec![file(300, 50, 480.0, "USD"), file(350, 50, 470.0, "USD")];
        let f = judge(&st, &contract(), &i);
        assert!(!f.holds());
        assert!(f.notes.iter().any(|n| n.contains("not checked")), "{f:?}");
        let strict = WatchContract {
            hold_replace: true,
            ..contract()
        };
        let f = judge(&st, &strict, &i);
        assert!(
            f.holds() && rules(&f, "blind").contains(&"F6".to_string()),
            "{f:?}"
        );
    }

    #[test]
    fn row_deletes_unknown_operations_and_unattributed_entries_hold() {
        let st = warm_state();
        let sch = base_schema();
        let mut a = input(&sch, "append", vec![file(300, 100, 480.0, "USD")]);
        a.added_delete_files = 1;
        assert!(judge(&st, &contract(), &a)
            .facts
            .iter()
            .any(|x| x.rule == "F2"));

        let mut u = input(&sch, "append", vec![file(300, 100, 480.0, "USD")]);
        u.unattributed_entries = 2;
        assert!(judge(&st, &contract(), &u)
            .blind
            .iter()
            .any(|x| x.rule == "F9"));

        // An unknown label is a blind spot, and its new files are judged all the same.
        let mut odd = file(300, 100, 480.0, "USD");
        odd.cols
            .insert(1, col(BoundValue::Int(300), BoundValue::Int(309), 0, 100));
        let f = judge(&st, &contract(), &input(&sch, "rewrite", vec![odd.clone()]));
        assert!(f.blind.iter().any(|x| x.rule == "F9"), "{f:?}");
        assert!(f.facts.iter().any(|x| x.rule == "F4"), "{f:?}");
        // A file added under a "delete" label is judged too.
        let f = judge(&st, &contract(), &input(&sch, "delete", vec![odd]));
        assert!(f.facts.iter().any(|x| x.rule == "F4"), "{f:?}");
    }

    #[test]
    fn missing_null_counts_and_non_finite_bounds_are_blind() {
        let st = warm_state();
        let sch = base_schema();
        let mut no_nulls = file(300, 100, 480.0, "USD");
        no_nulls.cols.get_mut(&3).unwrap().nulls = None;
        let f = judge(&st, &contract(), &input(&sch, "append", vec![no_nulls]));
        assert!(
            f.blind
                .iter()
                .any(|x| x.rule == "F7" && x.what.contains("null count")),
            "{f:?}"
        );

        let mut c = contract();
        c.ranges.insert(
            "amount".into(),
            DeclaredRange {
                min: Some(0.0),
                max: Some(1000.0),
            },
        );
        let mut nan = file(300, 100, 480.0, "USD");
        nan.cols.get_mut(&3).unwrap().upper = Some(BoundValue::Float(f64::NAN));
        let f = judge(&st, &c, &input(&sch, "append", vec![nan]));
        assert!(f.blind.iter().any(|x| x.rule == "F5"), "{f:?}");
    }

    #[test]
    fn contracts_with_unusable_ranges_or_values_are_refused() {
        let sch = base_schema();
        let bad = [
            serde_json::json!({"ranges": {"amount": {"min": 5, "max": 1}}}),
            serde_json::json!({"ranges": {"amount": {}}}),
            serde_json::json!({"allowed_values": {"currency": []}}),
        ];
        for b in bad {
            assert!(WatchContract::parse(&b).is_err(), "{b}");
        }
        // A range on a column that is not a number, or on a column the table lacks.
        let c =
            WatchContract::parse(&serde_json::json!({"ranges": {"currency": {"max": 1}}})).unwrap();
        assert!(WatchState::init(&c, &sch).is_err());
        let c = WatchContract::parse(&serde_json::json!({"ranges": {"nope": {"max": 1}}})).unwrap();
        assert!(WatchState::init(&c, &sch).is_err());
        // A declared column is read even when used_columns leaves it out.
        let c = WatchContract::parse(&serde_json::json!({
            "used_columns": ["payment_id"], "ranges": {"amount": {"min": 0}}
        }))
        .unwrap();
        assert!(c.used_columns.contains(&"amount".to_string()));
    }

    #[test]
    fn an_accepted_scale_change_becomes_the_baseline_of_the_rule_that_held_it() {
        let mut st = warm_state();
        let sch = base_schema();
        let cents = vec![file(300, 100, 48000.0, "USD")];
        let f = judge(&st, &contract(), &input(&sch, "append", cents.clone()));
        assert!(f.signals.iter().any(|x| x.rule == "S2"));
        let p = append(cents);
        st.absorb(&sch, &p);
        st.rebase(&p, &f);
        let next = judge(
            &st,
            &contract(),
            &input(&sch, "append", vec![file(400, 100, 47000.0, "USD")]),
        );
        assert!(!next.holds(), "{next:?}");
    }

    #[test]
    fn warm_up_suppresses_learned_rules_but_not_declared_ones() {
        let sch = base_schema();
        let mut c = contract();
        c.allowed_values
            .insert("currency".into(), vec!["USD".into()]);
        let st = WatchState::init(&c, &sch).unwrap();
        let f = judge(
            &st,
            &c,
            &input(&sch, "append", vec![file(0, 1000, 99999.0, "ZAR")]),
        );
        assert!(f.signals.is_empty());
        assert!(
            f.facts
                .iter()
                .any(|x| x.rule == "F5" && x.what.contains("declared values")),
            "{f:?}"
        );
    }

    #[test]
    fn contract_with_unknown_columns_is_refused_and_card_lists_rules() {
        let mut c = contract();
        c.used_columns.push("nope".into());
        assert!(WatchState::init(&c, &base_schema()).is_err());

        let st = warm_state();
        let contract_json = serde_json::to_value(contract()).unwrap();
        let state_json = serde_json::to_value(&st).unwrap();
        let w = CardSubject {
            table_fqn: "theirs.payments",
            catalog_id: "c",
            table_uuid: None,
            status: "held",
            pinned_snapshot_id: Some(1 << 60),
            last_seen_snapshot_id: Some(1 << 60),
            contract_json: &contract_json,
            state_json: &state_json,
            last_checked_at: None,
            last_error: None,
        };
        let card = build_card(&w, &[]);
        assert_eq!(card["pinned_snapshot_id"], json!((1i64 << 60).to_string()));
        assert_eq!(card["baseline"]["appends_absorbed"], json!(3));
        assert!(card["rules"]["F8"].is_string());
        assert_eq!(card["schema"].as_array().unwrap().len(), 4);
        // The state round-trips through JSON with ids as strings.
        let back: WatchState = serde_json::from_value(serde_json::to_value(&st).unwrap()).unwrap();
        assert_eq!(back.base_added_records, st.base_added_records);
    }
}
