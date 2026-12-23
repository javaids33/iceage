//! The in-memory stand-in for an Iceberg catalog plus IceAge's state database.
//!
//! A [`Table`] keeps what Iceberg table metadata keeps (snapshots with parents, refs, a schema per
//! snapshot, properties), but the rows live in memory instead of Parquet files, and a snapshot's
//! code bundle lives on the snapshot instead of in a Puffin statistics file.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use iceage_core::audit::AuditEventRecord;
use iceage_core::guardrails::{GuardrailRecord, GuardrailReport, SchemaDiff};
use iceage_core::keyring::TrustedKey;
use iceage_core::lineage::BlastRadiusReport;
use iceage_core::pr_rules::Approval;

/// Table property that puts scheduled runs on hold (same key as the native product).
pub const HOLD_PROPERTY: &str = "table-code.hold";
/// Snapshot summary keys written by the native runner.
pub const SUMMARY_SHA: &str = "table-code.sha256";
pub const SUMMARY_VERSION: &str = "table-code.version";
pub const SUMMARY_INPUTS: &str = "table-code.inputs";
/// Marks every snapshot the playground writes, so nobody mistakes it for a real Iceberg commit.
pub const SUMMARY_ENGINE: &str = "playground.engine";
pub const ENGINE_NAME: &str = "iceage-playground (in-memory, GlueSQL)";

/// One value in a row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Cell {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

impl Cell {
    pub fn is_null(&self) -> bool {
        matches!(self, Cell::Null)
    }

    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Cell::Null => serde_json::Value::Null,
            Cell::Bool(b) => serde_json::Value::Bool(*b),
            Cell::Int(i) => serde_json::Value::from(*i),
            Cell::Float(f) => serde_json::Number::from_f64(*f)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null),
            Cell::Str(s) => serde_json::Value::String(s.clone()),
        }
    }

    /// The Iceberg primitive type this value would be written as.
    pub fn iceberg_type(&self) -> Option<&'static str> {
        match self {
            Cell::Null => None,
            Cell::Bool(_) => Some("boolean"),
            Cell::Int(_) => Some("long"),
            Cell::Float(_) => Some("double"),
            Cell::Str(_) => Some("string"),
        }
    }

    /// Key used for multiset (EXCEPT ALL) comparison. `-0.0` and `0.0` compare equal; every NaN
    /// is one value.
    pub fn key(&self) -> String {
        match self {
            Cell::Null => "N".into(),
            Cell::Bool(b) => format!("B{b}"),
            Cell::Int(i) => format!("I{i}"),
            Cell::Float(f) if f.is_nan() => "FNaN".into(),
            Cell::Float(f) => format!("F{}", if *f == 0.0 { 0.0 } else { *f }),
            Cell::Str(s) => format!("S{s}"),
        }
    }
}

pub type Row = Vec<Cell>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Field {
    pub id: i32,
    pub name: String,
    /// Iceberg primitive type: `long`, `double`, `string`, `boolean`.
    #[serde(rename = "type")]
    pub field_type: String,
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Schema {
    #[serde(rename = "schema-id")]
    pub schema_id: i32,
    pub fields: Vec<Field>,
}

impl Schema {
    pub fn column_names(&self) -> Vec<String> {
        self.fields.iter().map(|f| f.name.clone()).collect()
    }

    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name == name)
    }

    /// Same columns, types and nullability (ids ignored).
    pub fn same_shape(&self, other: &[Field]) -> bool {
        self.fields.len() == other.len()
            && self.fields.iter().zip(other).all(|(a, b)| {
                a.name == b.name && a.field_type == b.field_type && a.required == b.required
            })
    }
}

/// A signed code bundle attached to a snapshot. In the native product this is a
/// `rustlake-table-code-v1` blob in a Puffin statistics file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeAttachment {
    /// Bundle files (`manifest.json`, `query.sql`), as text.
    pub files: BTreeMap<String, String>,
    /// Signed blob properties (`sha256`, `version`, `kind`, `signer`, `signature`) plus the
    /// input snapshot pins.
    pub properties: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub snapshot_id: i64,
    pub parent_snapshot_id: Option<i64>,
    pub sequence_number: i64,
    pub timestamp_ms: i64,
    pub operation: String,
    pub summary: BTreeMap<String, String>,
    pub schema_id: i32,
    pub rows: Vec<Row>,
    #[serde(default)]
    pub code: Option<CodeAttachment>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotRef {
    /// `branch` or `tag`.
    #[serde(rename = "type")]
    pub ref_type: String,
    pub snapshot_id: i64,
    #[serde(default)]
    pub max_ref_age_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Table {
    pub fqn: String,
    pub location: String,
    #[serde(default)]
    pub properties: BTreeMap<String, String>,
    pub schemas: Vec<Schema>,
    pub current_schema_id: i32,
    pub snapshots: Vec<Snapshot>,
    pub refs: BTreeMap<String, SnapshotRef>,
}

impl Table {
    pub fn new(fqn: &str) -> Self {
        Self {
            fqn: fqn.to_string(),
            location: format!("memory://playground/{}", fqn.replace('.', "/")),
            properties: BTreeMap::new(),
            schemas: Vec::new(),
            current_schema_id: 0,
            snapshots: Vec::new(),
            refs: BTreeMap::new(),
        }
    }

    pub fn snapshot(&self, id: i64) -> Option<&Snapshot> {
        self.snapshots.iter().find(|s| s.snapshot_id == id)
    }

    pub fn ref_snapshot_id(&self, name: &str) -> Option<i64> {
        self.refs.get(name).map(|r| r.snapshot_id)
    }

    pub fn main_snapshot(&self) -> Option<&Snapshot> {
        self.ref_snapshot_id("main")
            .and_then(|id| self.snapshot(id))
    }

    pub fn schema(&self, id: i32) -> Option<&Schema> {
        self.schemas.iter().find(|s| s.schema_id == id)
    }

    pub fn current_schema(&self) -> Option<&Schema> {
        self.schema(self.current_schema_id)
    }

    pub fn snapshot_schema(&self, snapshot_id: i64) -> Option<&Schema> {
        self.snapshot(snapshot_id)
            .and_then(|s| self.schema(s.schema_id))
    }

    pub fn is_held(&self) -> bool {
        self.properties
            .get(HOLD_PROPERTY)
            .map(|v| v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
    }

    pub fn namespace(&self) -> &str {
        self.fqn.rsplit_once('.').map(|(ns, _)| ns).unwrap_or("")
    }

    pub fn name(&self) -> &str {
        self.fqn
            .rsplit_once('.')
            .map(|(_, n)| n)
            .unwrap_or(&self.fqn)
    }

    /// Register `fields` as a schema, reusing an existing schema with the same shape.
    pub fn intern_schema(&mut self, fields: Vec<Field>) -> i32 {
        if let Some(s) = self.schemas.iter().find(|s| s.same_shape(&fields)) {
            return s.schema_id;
        }
        let id = self
            .schemas
            .iter()
            .map(|s| s.schema_id + 1)
            .max()
            .unwrap_or(0);
        self.schemas.push(Schema {
            schema_id: id,
            fields,
        });
        id
    }

    /// Field ids for `cols`: reuse the id of a same-named column, else allocate a new one.
    pub fn assign_field_ids(&self, cols: Vec<(String, String, bool)>) -> Vec<Field> {
        let mut next = self
            .schemas
            .iter()
            .flat_map(|s| s.fields.iter().map(|f| f.id))
            .max()
            .unwrap_or(0)
            + 1;
        cols.into_iter()
            .map(|(name, field_type, required)| {
                let existing = self
                    .schemas
                    .iter()
                    .rev()
                    .flat_map(|s| s.fields.iter())
                    .find(|f| f.name == name)
                    .map(|f| f.id);
                let id = existing.unwrap_or_else(|| {
                    next += 1;
                    next - 1
                });
                Field {
                    id,
                    name,
                    field_type,
                    required,
                }
            })
            .collect()
    }
}

/// A view (the LTS compat view): a projection of another table's `main`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct View {
    pub fqn: String,
    pub source_table: String,
    pub columns: Vec<String>,
    pub sql: String,
    pub schema: Vec<Field>,
    pub version_id: i64,
    pub updated_ms: i64,
}

/// One target's row diff (same shape as the native `DiffPreview`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiffPreview {
    pub symmetric_diff_count: i64,
    pub left_only_count: i64,
    pub right_only_count: i64,
    pub added_sample: Vec<serde_json::Map<String, serde_json::Value>>,
    pub removed_sample: Vec<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeDiffEntry {
    pub file: String,
    pub unified_diff: String,
}

/// How a PR's row diff was computed for one target (same as the native `ComparisonInfo`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComparisonInfo {
    pub mode: String,
    pub note: String,
    pub candidate_inputs: BTreeMap<String, i64>,
    #[serde(default)]
    pub main_inputs: Option<BTreeMap<String, i64>>,
    #[serde(default)]
    pub control_snapshot_id: Option<i64>,
}

/// Same fields as the native `PrDiffSummary`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrDiffSummary {
    pub code_diffs: Vec<CodeDiffEntry>,
    pub schema_diffs: BTreeMap<String, SchemaDiff>,
    pub row_diffs: BTreeMap<String, DiffPreview>,
    pub gate_failures: Vec<String>,
    pub guardrails: Option<GuardrailReport>,
    pub base_rows: BTreeMap<String, i64>,
    pub head_rows: BTreeMap<String, i64>,
    #[serde(default)]
    pub weakened_checks: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub comparison: BTreeMap<String, ComparisonInfo>,
}

/// Same fields as the native `PullRequestRecord`, typed instead of JSON columns.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PullRequest {
    pub id: String,
    pub number: i64,
    pub title: String,
    pub description: String,
    pub catalog_id: String,
    pub author: String,
    pub status: String,
    pub branch_name: String,
    pub targets: Vec<String>,
    pub base_snapshots: BTreeMap<String, Option<i64>>,
    pub head_snapshots: BTreeMap<String, i64>,
    pub bundle_sha256: String,
    pub diff_summary: PrDiffSummary,
    pub blast_radius: BTreeMap<String, BlastRadiusReport>,
    pub approvals: Vec<Approval>,
    pub expires_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub merged_at: Option<String>,
}

/// Snapshot ids as strings in JSON, like the native records (`snapshot_id_str`).
pub mod snapshot_id_str {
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
            Some(Raw::Str(t)) if t.trim().is_empty() => Ok(None),
            Some(Raw::Str(t)) => t.trim().parse().map(Some).map_err(serde::de::Error::custom),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseChannelRecord {
    pub id: String,
    pub catalog_id: String,
    pub logical_asset: String,
    pub channel_name: String,
    pub channel_tier: String,
    pub backing_mode: String,
    pub target_fqn: String,
    pub iceberg_ref: Option<String>,
    pub schema_version: String,
    pub pinned_bundle_sha256: Option<String>,
    pub migration_id: Option<String>,
    pub auto_backport: bool,
    pub sunset_at: Option<String>,
    pub sunset_policy: String,
    #[serde(default, with = "snapshot_id_str")]
    pub last_published_snapshot_id: Option<i64>,
    pub last_published_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseChannelConsumerRecord {
    pub id: String,
    pub channel_id: String,
    pub consumer_name: String,
    pub consumer_kind: String,
    pub owner: String,
    pub contact_channel: Option<String>,
    pub migration_status: String,
    pub read_count_total: i64,
    pub read_count_24h: i64,
    pub first_seen_at: String,
    pub last_seen_at: String,
    pub migrated_at: Option<String>,
    pub metadata_json: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelBackportRecord {
    pub id: String,
    pub source_channel_id: String,
    pub target_channel_id: String,
    pub trigger_kind: String,
    #[serde(default, with = "snapshot_id_str")]
    pub source_snapshot_id: Option<i64>,
    #[serde(default, with = "snapshot_id_str")]
    pub target_snapshot_id: Option<i64>,
    pub status: String,
    pub error: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogInfo {
    pub id: String,
    pub name: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Counters {
    pub next_id: u64,
    pub next_pr_number: i64,
    pub next_sequence: i64,
    pub next_snapshot: u64,
}

/// A person in the scenario. The identity switcher lists these; picking one sets the caller of
/// every request. There are no passwords: this is a playground, not an auth system.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Identity {
    pub subject: String,
    pub role: String,
    pub display_name: String,
    pub title: String,
    pub description: String,
    /// An agent's identity: refused the actions only a human may take (accepting a held
    /// snapshot of a watched table).
    #[serde(default)]
    pub agent: bool,
}

/// Everything one visitor's playground knows. It lives in that visitor's browser tab only
/// (WebAssembly memory, optionally that tab's `sessionStorage`). Exported state is a snapshot: a
/// share link built from it gives the person who opens it their own copy (a fork), never a shared
/// session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct State {
    /// Format marker, checked on import.
    pub format: String,
    /// Scenario this state was seeded from (`starter`, `acme`), empty when unseeded.
    #[serde(default)]
    pub scenario: String,
    #[serde(default)]
    pub identities: Vec<Identity>,
    /// Things the visitor has looked at that a challenge asks for (for example
    /// `blast_radius:raw.refunds`). Reads change nothing else.
    #[serde(default)]
    pub progress: BTreeSet<String>,
    pub catalog: CatalogInfo,
    pub tables: BTreeMap<String, Table>,
    pub views: BTreeMap<String, View>,
    pub guardrails: Vec<GuardrailRecord>,
    pub prs: Vec<PullRequest>,
    pub channels: Vec<ReleaseChannelRecord>,
    pub consumers: Vec<ReleaseChannelConsumerRecord>,
    pub backports: Vec<ChannelBackportRecord>,
    pub keys: Vec<TrustedKey>,
    /// Private keys of the playground's demo signers, by key id. These keys exist only inside
    /// the playground and are trusted nowhere else.
    pub demo_private_keys: BTreeMap<String, String>,
    pub audit: Vec<AuditEventRecord>,
    pub counters: Counters,
    /// The scenario's seeded history, for the timeline view (`GET /api/playground/history`).
    #[serde(default)]
    pub history: Vec<crate::history::HistoryEvent>,
    /// Audit events from this index on happened after seeding; the timeline reads them back.
    #[serde(default)]
    pub history_audit_mark: usize,
    /// The partner's table the visitor watches (`upstream.rs`), seeded on first use.
    #[serde(default)]
    pub upstream: Option<crate::upstream::UpstreamSim>,
}

pub const STATE_FORMAT: &str = "iceage-playground/1";

impl State {
    pub fn empty(catalog_id: &str, now: &str) -> Self {
        Self {
            format: STATE_FORMAT.to_string(),
            scenario: String::new(),
            identities: Vec::new(),
            progress: BTreeSet::new(),
            catalog: CatalogInfo {
                id: catalog_id.to_string(),
                name: format!("{catalog_id} (in-memory playground)"),
                created_at: now.to_string(),
            },
            tables: BTreeMap::new(),
            views: BTreeMap::new(),
            guardrails: Vec::new(),
            prs: Vec::new(),
            channels: Vec::new(),
            consumers: Vec::new(),
            backports: Vec::new(),
            keys: Vec::new(),
            demo_private_keys: BTreeMap::new(),
            audit: Vec::new(),
            counters: Counters {
                next_id: 1,
                next_pr_number: 1,
                next_sequence: 1,
                next_snapshot: 1,
            },
            history: Vec::new(),
            history_audit_mark: 0,
            upstream: None,
        }
    }

    pub fn table(&self, fqn: &str) -> Option<&Table> {
        self.tables.get(fqn)
    }

    pub fn pr_index(&self, id_or_num: &str) -> Option<usize> {
        let trimmed = id_or_num.trim().trim_start_matches('#');
        self.prs
            .iter()
            .position(|p| p.id == id_or_num || p.number.to_string() == trimmed)
    }

    pub fn channel_index(&self, id_or_name: &str) -> Option<usize> {
        self.channels
            .iter()
            .position(|c| c.id == id_or_name || c.channel_name == id_or_name)
    }
}
