//! The playground engine: IceAge's PR, merge, revert, channel and audit flow over the in-memory
//! catalog in [`crate::model`].
//!
//! The rules come from `iceage-core` (guardrails, PR status, self-approval, weakened checks,
//! lineage, bundle hashing and Ed25519 signing, audit hash chain). The orchestration below is a
//! port of `iceage-cicd::pr` and `iceage-cicd::channels`, with Iceberg REST, object storage and
//! LakeSail replaced by the in-memory model and GlueSQL.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Duration, TimeZone, Utc};
use ed25519_dalek::SigningKey;
use sha2::{Digest, Sha256};

use iceage_core::audit::{seal_event, AuditChainRow, AuditChainVerification, NewAuditEvent};
use iceage_core::bundle::{Bundle, Manifest};
use iceage_core::guardrails::{
    self as rules, compute_field_diff, detect_weakened_checks, infer_signer_state_from_report,
    is_review_pending, GuardrailEvalInput, GuardrailRecord, SchemaDiff, SchemaFieldRef,
    TargetGuardrailInput,
};
use iceage_core::keyring::{
    manifest_targets_table, verify_bundle, verify_signature_raw, KeyStatus, Keyring, TrustedKey,
};
use iceage_core::lineage::{
    BlastRadiusReport, LineageGraph, LineageMigrationInput, LineageTableInput,
};
use iceage_core::pr_rules::{
    check_self_approval, derive_status, is_open_status, unified_diff, Approval, PR_CLOSED,
    PR_MERGED, PR_OUT_OF_DATE, PR_REJECTED,
};
use iceage_core::rbac::Role;
use iceage_core::security::validate_identifier;
use iceage_core::{IceAgeError, Result};

use crate::model::*;
use crate::sql::{bind_placeholders, run_select, InputTable};

/// Rows kept in a PR's added/removed samples.
pub const SAMPLE_LIMIT: usize = 10;
pub const CHANNEL_TIERS: &[&str] = &["LTS", "CURRENT", "CANARY", "DEPRECATED", "RETIRED"];
pub const BACKING_MODES: &[&str] = &["compat_view", "dual_table", "iceberg_branch"];
pub const SUNSET_POLICIES: &[&str] = &["WARN_ONLY", "BLOCK_NEW_CONSUMERS", "HARD_BLOCK"];
pub const CONSUMER_STATUSES: &[&str] = &["ON_LTS", "DUAL_READING", "MIGRATED", "WAIVED"];

const SIGNED_PROPS: [&str; 5] = ["sha256", "version", "kind", "signer", "signature"];

/// The caller of a request. The playground's identity switcher picks one; every identity counts
/// as authenticated, so approvals are always recorded under the caller (as with API tokens in the
/// native product).
#[derive(Debug, Clone)]
pub struct Actor {
    pub subject: String,
    pub role: Role,
}

pub const AUTH_METHOD: &str = "playground_identity";

pub struct Playground {
    pub state: State,
    /// Fixed clock for tests; `None` uses the system (browser) clock.
    pub clock_ms: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct BuildOutput {
    pub target: String,
    pub snapshot_id: i64,
    pub rows: usize,
    pub gate_failures: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BuildResult {
    pub branch: String,
    pub outputs: Vec<BuildOutput>,
    pub pins: BTreeMap<String, i64>,
}

/// A request to open a PR from bundle files (`manifest.json` + SQL).
#[derive(Debug, Clone)]
pub struct OpenPrRequest {
    pub title: String,
    pub description: String,
    pub author: String,
    pub files: BTreeMap<String, String>,
    pub branch_name: Option<String>,
}

struct CandidateSpec<'a> {
    pr_number: i64,
    branch_name: &'a str,
    files: &'a BTreeMap<String, String>,
    signed_props: &'a BTreeMap<String, String>,
    author: &'a str,
    approvals: Vec<String>,
    branch_created_at: DateTime<Utc>,
}

struct CandidateOutcome {
    targets: Vec<String>,
    bundle_sha: String,
    base_snapshots: BTreeMap<String, Option<i64>>,
    head_snapshots: BTreeMap<String, i64>,
    diff_summary: PrDiffSummary,
    blast_radius: BTreeMap<String, BlastRadiusReport>,
    status: &'static str,
}

#[derive(Default)]
struct BaseState {
    snapshot: Option<i64>,
    rows: Option<i64>,
    bundle: Option<Bundle>,
    files: Option<BTreeMap<String, String>>,
    signed_props: Option<BTreeMap<String, String>>,
    pins: Option<BTreeMap<String, i64>>,
}

pub fn bundle_from_files(files: &BTreeMap<String, String>) -> Result<Bundle> {
    Bundle::new(
        files
            .iter()
            .map(|(k, v)| (k.clone(), v.as_bytes().to_vec()))
            .collect(),
    )
}

pub fn signed_only(props: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    SIGNED_PROPS
        .iter()
        .filter_map(|k| props.get(*k).map(|v| (k.to_string(), v.clone())))
        .collect()
}

fn read_pins(props: &BTreeMap<String, String>) -> Option<BTreeMap<String, i64>> {
    props
        .get(SUMMARY_INPUTS)
        .and_then(|s| serde_json::from_str(s).ok())
}

fn describe_snapshot(id: Option<i64>) -> String {
    id.map(|v| v.to_string())
        .unwrap_or_else(|| "no snapshot".into())
}

/// Same rules as the native `dag::classify_ref_role`.
pub fn classify_ref_role(name: &str, ref_type: &str) -> &'static str {
    if name == "main" {
        return "production";
    }
    if ref_type.eq_ignore_ascii_case("tag") {
        return "release_tag";
    }
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("lts") || lower.contains("_lts") || lower.contains("-lts") {
        return "lts";
    }
    if lower.starts_with("bad_")
        || lower.starts_with("hotfix_bad")
        || lower.contains("quarantine")
        || lower.contains("broken")
    {
        return "quarantined";
    }
    if lower.starts_with("pr_")
        || lower.starts_with("try_")
        || lower.starts_with("feat_")
        || lower.starts_with("canary")
    {
        return "candidate";
    }
    "branch"
}

/// Quality gates on in-memory rows. Same checks and failure strings as the native
/// `check_gates_arrow`; gates that need LakeSail or a plugin are refused.
pub fn check_gates(
    columns: &[String],
    rows: &[Row],
    gates: &[serde_json::Value],
) -> Result<Vec<String>> {
    let total_rows = rows.len();
    let mut failures = Vec::new();
    for gate in gates {
        let check = gate
            .get("check")
            .and_then(|v| v.as_str())
            .ok_or_else(|| IceAgeError::InvalidInput("gate missing 'check'".into()))?;
        let col_name = gate.get("column").and_then(|v| v.as_str());
        match check {
            "min_rows" => {
                let min_val = gate.get("value").and_then(|v| v.as_u64()).ok_or_else(|| {
                    IceAgeError::InvalidInput("min_rows missing integer 'value'".into())
                })?;
                if (total_rows as u64) < min_val {
                    failures.push(format!("min_rows({min_val})"));
                }
            }
            "not_null" | "unique" | "max_null_percent" => {
                let c = col_name.ok_or_else(|| {
                    IceAgeError::InvalidInput(format!("{check} missing 'column'"))
                })?;
                validate_identifier(c, false)?;
                let Some(idx) = columns.iter().position(|n| n == c) else {
                    if total_rows > 0 {
                        return Err(IceAgeError::InvalidInput(format!(
                            "column {c:?} not found in output"
                        )));
                    }
                    continue;
                };
                let nulls = rows.iter().filter(|r| r[idx].is_null()).count();
                match check {
                    "not_null" => {
                        if nulls > 0 {
                            failures.push(format!("not_null({c})"));
                        }
                    }
                    "unique" => {
                        let mut seen = BTreeSet::new();
                        let dup = rows
                            .iter()
                            .filter(|r| !r[idx].is_null())
                            .any(|r| !seen.insert(r[idx].key()));
                        if dup {
                            failures.push(format!("unique({c})"));
                        }
                    }
                    _ => {
                        let max_pct = gate
                            .get("max_percent")
                            .or_else(|| gate.get("value"))
                            .and_then(|v| v.as_f64())
                            .ok_or_else(|| {
                                IceAgeError::InvalidInput(
                                    "max_null_percent missing 'max_percent'".into(),
                                )
                            })?;
                        let pct = if total_rows == 0 {
                            0.0
                        } else {
                            (nulls as f64 / total_rows as f64) * 100.0
                        };
                        if pct > max_pct {
                            failures.push(format!("max_null_percent({c}<={max_pct}%)"));
                        }
                    }
                }
            }
            "sql_assert" | "plugin" => {
                return Err(IceAgeError::InvalidInput(format!(
                    "the {check:?} gate needs LakeSail or a plugin and is not available in the playground"
                )));
            }
            other => {
                return Err(IceAgeError::InvalidInput(format!("unknown gate {other:?}")));
            }
        }
    }
    Ok(failures)
}

/// Multiset (`EXCEPT ALL`) diff of `left` (the branch) against `right` (main or the control),
/// aligned on the union of column names with missing columns read as NULL, like the native
/// `arrow_diff_rows`. Samples keep each row's own columns, in row order.
pub fn except_all_diff(
    left_cols: &[String],
    left: &[Row],
    right_cols: &[String],
    right: &[Row],
    limit: usize,
) -> DiffPreview {
    let union: BTreeSet<&String> = left_cols.iter().chain(right_cols).collect();
    let key = |cols: &[String], row: &Row| -> Vec<String> {
        union
            .iter()
            .map(|u| match cols.iter().position(|c| c == *u) {
                Some(i) => row[i].key(),
                None => Cell::Null.key(),
            })
            .collect()
    };
    let to_json = |cols: &[String], row: &Row| -> serde_json::Map<String, serde_json::Value> {
        cols.iter()
            .zip(row)
            .map(|(c, v)| (c.clone(), v.to_json()))
            .collect()
    };
    let mut lcount: BTreeMap<Vec<String>, i64> = BTreeMap::new();
    let mut rcount: BTreeMap<Vec<String>, i64> = BTreeMap::new();
    for r in left {
        *lcount.entry(key(left_cols, r)).or_default() += 1;
    }
    for r in right {
        *rcount.entry(key(right_cols, r)).or_default() += 1;
    }
    let mut out = DiffPreview::default();
    for (k, l) in &lcount {
        out.left_only_count += (l - rcount.get(k).copied().unwrap_or(0)).max(0);
    }
    for (k, r) in &rcount {
        out.right_only_count += (r - lcount.get(k).copied().unwrap_or(0)).max(0);
    }
    out.symmetric_diff_count = out.left_only_count + out.right_only_count;

    let mut budget: BTreeMap<Vec<String>, i64> = lcount
        .iter()
        .map(|(k, l)| (k.clone(), l - rcount.get(k).copied().unwrap_or(0)))
        .collect();
    for r in left {
        if out.added_sample.len() >= limit {
            break;
        }
        if let Some(b) = budget.get_mut(&key(left_cols, r)) {
            if *b > 0 {
                *b -= 1;
                out.added_sample.push(to_json(left_cols, r));
            }
        }
    }
    let mut budget: BTreeMap<Vec<String>, i64> = rcount
        .iter()
        .map(|(k, r)| (k.clone(), r - lcount.get(k).copied().unwrap_or(0)))
        .collect();
    for r in right {
        if out.removed_sample.len() >= limit {
            break;
        }
        if let Some(b) = budget.get_mut(&key(right_cols, r)) {
            if *b > 0 {
                *b -= 1;
                out.removed_sample.push(to_json(right_cols, r));
            }
        }
    }
    out
}

/// Schema diff through the shared `compute_field_diff`.
pub fn schema_diff(base: Option<&Schema>, head: Option<&Schema>) -> SchemaDiff {
    let types = |s: &Schema| -> Vec<serde_json::Value> {
        s.fields
            .iter()
            .map(|f| serde_json::Value::String(f.field_type.clone()))
            .collect()
    };
    let bt = base.map(types);
    let ht = head.map(types);
    fn refs<'a>(s: &'a Schema, t: &'a [serde_json::Value]) -> Vec<SchemaFieldRef<'a>> {
        s.fields
            .iter()
            .zip(t)
            .map(|(f, ty)| SchemaFieldRef {
                name: &f.name,
                field_type: ty,
                required: f.required,
            })
            .collect()
    }
    let br = base.zip(bt.as_deref()).map(|(s, t)| refs(s, t));
    let hr = head.zip(ht.as_deref()).map(|(s, t)| refs(s, t));
    compute_field_diff(br.as_deref(), hr.as_deref())
}

/// Port of the native `compute_code_diffs`.
fn compute_code_diffs(
    manifest: &Manifest,
    new_files: &BTreeMap<String, String>,
    base_files: Option<&BTreeMap<String, String>>,
) -> Vec<CodeDiffEntry> {
    let Some(base) = base_files else {
        return new_files
            .iter()
            .map(|(file, txt)| CodeDiffEntry {
                file: file.clone(),
                unified_diff: unified_diff("/dev/null", "", file, txt),
            })
            .collect();
    };
    let mut files: BTreeSet<String> = BTreeSet::new();
    files.insert("manifest.json".into());
    if let Ok(outs) = manifest.resolved_outputs() {
        files.extend(outs.into_iter().map(|o| o.entrypoint));
    }
    for f in base.keys().chain(new_files.keys()) {
        if [".sql", ".py", ".js", ".sh", ".rs"]
            .iter()
            .any(|ext| f.ends_with(ext))
        {
            files.insert(f.clone());
        }
    }
    let empty = String::new();
    files
        .into_iter()
        .filter_map(|file| {
            let a = base.get(&file).unwrap_or(&empty);
            let b = new_files.get(&file).unwrap_or(&empty);
            (a != b).then(|| CodeDiffEntry {
                unified_diff: unified_diff(&format!("a/{file}"), a, &format!("b/{file}"), b),
                file,
            })
        })
        .collect()
}

fn target_inputs(
    targets: &[String],
    schema_diffs: &BTreeMap<String, SchemaDiff>,
    base_rows: &BTreeMap<String, i64>,
    head_rows: &BTreeMap<String, i64>,
    weakened: &BTreeMap<String, Vec<String>>,
) -> Vec<TargetGuardrailInput> {
    targets
        .iter()
        .map(|t| TargetGuardrailInput {
            target: t.clone(),
            schema_diff: schema_diffs
                .get(t)
                .cloned()
                .unwrap_or_else(SchemaDiff::none),
            base_rows: base_rows.get(t).copied(),
            head_rows: head_rows.get(t).copied(),
            weakened_checks: weakened.get(t).cloned().unwrap_or_default(),
        })
        .collect()
}

/// Bundle files for inline code, as the native `build_inline_bundle` lays them out: one output
/// per target (a `target` + `entrypoint` manifest for one target, `outputs` for several).
#[allow(clippy::too_many_arguments)]
pub fn inline_bundle_files(
    targets: &[String],
    name: Option<&str>,
    version: &str,
    kind: &str,
    runtime: Option<&str>,
    entrypoint: &str,
    code: &str,
    extra_files: &BTreeMap<String, String>,
    inputs: &BTreeMap<String, String>,
    schedule: Option<&str>,
    gates: &[serde_json::Value],
) -> Result<BTreeMap<String, String>> {
    let primary = targets
        .first()
        .ok_or_else(|| IceAgeError::InvalidInput("At least one target table is required".into()))?;
    for t in targets {
        validate_identifier(t, true)?;
    }
    let short_name = name
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| primary.rsplit('.').next().unwrap_or(primary).to_string());
    let mut manifest = if targets.len() == 1 {
        serde_json::json!({
            "name": short_name,
            "version": version,
            "kind": kind,
            "target": primary,
            "entrypoint": entrypoint,
            "inputs": inputs,
            "gates": gates,
        })
    } else {
        let outputs: Vec<serde_json::Value> = targets
            .iter()
            .enumerate()
            .map(|(idx, t)| {
                serde_json::json!({
                    "name": format!("{}_{idx}", t.rsplit('.').next().unwrap_or("out")),
                    "target": t,
                    "entrypoint": entrypoint,
                    "gates": gates,
                })
            })
            .collect();
        serde_json::json!({
            "name": short_name,
            "version": version,
            "kind": kind,
            "inputs": inputs,
            "outputs": outputs,
            "gates": gates,
        })
    };
    if let Some(rt) = runtime.filter(|s| !s.trim().is_empty()) {
        manifest["runtime"] = serde_json::json!(rt);
    }
    if let Some(s) = schedule.filter(|s| !s.trim().is_empty()) {
        manifest["schedule"] = serde_json::json!(s);
    }
    let mut files = BTreeMap::new();
    files.insert(entrypoint.to_string(), code.to_string());
    for (k, v) in extra_files {
        files.insert(k.clone(), v.clone());
    }
    files.insert(
        "manifest.json".to_string(),
        serde_json::to_string_pretty(&manifest)?,
    );
    bundle_from_files(&files)?.manifest()?.validate()?;
    Ok(files)
}

/// Input for [`Playground::create_channel`] (same fields as the native `CreateChannelRequest`).
#[derive(Debug, Clone, serde::Deserialize)]
pub struct CreateChannel {
    pub catalog_id: String,
    pub logical_asset: String,
    pub channel_name: String,
    #[serde(default = "default_tier")]
    pub channel_tier: String,
    #[serde(default = "default_backing")]
    pub backing_mode: String,
    pub target_fqn: String,
    #[serde(default)]
    pub source_table: Option<String>,
    #[serde(default)]
    pub iceberg_ref: Option<String>,
    #[serde(default = "default_schema_version")]
    pub schema_version: String,
    #[serde(default)]
    pub pinned_bundle_sha256: Option<String>,
    #[serde(default = "default_true")]
    pub auto_backport: bool,
    #[serde(default)]
    pub sunset_at: Option<String>,
    #[serde(default = "default_sunset_policy")]
    pub sunset_policy: String,
    #[serde(default)]
    pub compat_columns: Vec<String>,
    #[serde(default)]
    pub create_compat_view: bool,
}

fn default_tier() -> String {
    "LTS".into()
}
fn default_backing() -> String {
    "compat_view".into()
}
fn default_schema_version() -> String {
    "1.0.0".into()
}
fn default_sunset_policy() -> String {
    "WARN_ONLY".into()
}
fn default_true() -> bool {
    true
}

/// Input for [`Playground::add_consumer`] (same fields and defaults as the native
/// `AddConsumerRequest`).
#[derive(Debug, Clone, serde::Deserialize)]
pub struct AddConsumer {
    pub consumer_name: String,
    #[serde(default = "default_consumer_kind")]
    pub consumer_kind: String,
    #[serde(default = "default_owner")]
    pub owner: String,
    #[serde(default)]
    pub contact_channel: Option<String>,
    #[serde(default = "default_consumer_status")]
    pub migration_status: String,
    #[serde(default)]
    pub initial_reads: Option<i64>,
    #[serde(default)]
    pub metadata_json: Option<serde_json::Value>,
}

fn default_consumer_kind() -> String {
    "bi_dashboard".into()
}
fn default_owner() -> String {
    "analytics".into()
}
fn default_consumer_status() -> String {
    "ON_LTS".into()
}

impl Playground {
    pub fn from_state(state: State) -> Self {
        Self {
            state,
            clock_ms: None,
        }
    }

    // ------------------------------------------------------------------
    // Clock, ids, keys
    // ------------------------------------------------------------------

    pub fn now(&self) -> DateTime<Utc> {
        match self.clock_ms {
            Some(ms) => Utc
                .timestamp_millis_opt(ms)
                .single()
                .unwrap_or_else(Utc::now),
            None => Utc::now(),
        }
    }

    pub fn now_str(&self) -> String {
        self.now().to_rfc3339()
    }

    /// Advance the fixed test clock (no effect on the system clock).
    pub fn advance_clock(&mut self, ms: i64) {
        if let Some(c) = self.clock_ms.as_mut() {
            *c += ms;
        }
    }

    fn hash_counter(&self, kind: &str, n: u64) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(kind.as_bytes());
        h.update(self.state.catalog.id.as_bytes());
        h.update(self.state.catalog.created_at.as_bytes());
        h.update(n.to_be_bytes());
        h.finalize().into()
    }

    pub fn new_id(&mut self) -> String {
        let n = self.state.counters.next_id;
        self.state.counters.next_id += 1;
        hex::encode(&self.hash_counter("id", n)[..16])
    }

    /// 16-digit snapshot ids: realistic, and below 2^53 so JavaScript reads them exactly.
    fn next_snapshot_id(&mut self) -> i64 {
        loop {
            let n = self.state.counters.next_snapshot;
            self.state.counters.next_snapshot += 1;
            let h = self.hash_counter("snapshot", n);
            let v = u64::from_be_bytes(h[..8].try_into().expect("8 bytes"));
            let id = (v % 8_000_000_000_000_000 + 1_000_000_000_000_000) as i64;
            let taken = self.state.tables.values().any(|t| t.snapshot(id).is_some());
            if !taken {
                return id;
            }
        }
    }

    pub fn keyring(&self) -> Keyring {
        Keyring::new(self.state.keys.clone()).unwrap_or_default()
    }

    /// The demo signer: the first ACTIVE key whose private half the playground holds.
    pub fn signing_key(&self) -> Result<(TrustedKey, SigningKey)> {
        for k in &self.state.keys {
            if k.status == KeyStatus::Active {
                if let Some(priv_hex) = self.state.demo_private_keys.get(&k.key_id) {
                    let sk = iceage_core::keyring::signing_key_from_hex(priv_hex)?;
                    return Ok((k.clone(), sk));
                }
            }
        }
        Err(IceAgeError::Keyring(
            "no ACTIVE playground signing key; reset the playground".into(),
        ))
    }

    /// Register a deterministic demo key derived from `label`. Its private key is effectively
    /// public, which is fine: it signs nothing outside this playground.
    pub fn register_demo_key(&mut self, label: &str, owner: &str) -> Result<TrustedKey> {
        let seed: [u8; 32] =
            Sha256::digest(format!("iceage-playground demo signing key: {label}").as_bytes())
                .into();
        let sk = SigningKey::from_bytes(&seed);
        let mut kr = self.keyring();
        let mut key = kr.import_public_key(
            &hex::encode(sk.verifying_key().to_bytes()),
            label,
            owner,
            KeyStatus::Active,
        )?;
        key.created_at = self.now_str();
        self.state.keys.retain(|k| k.key_id != key.key_id);
        self.state.keys.push(key.clone());
        self.state
            .demo_private_keys
            .insert(key.key_id.clone(), hex::encode(sk.to_bytes()));
        Ok(key)
    }

    /// Sign `files` as a bundle with the demo key: `(bundle, signed properties)`.
    pub fn sign_files(
        &self,
        files: &BTreeMap<String, String>,
    ) -> Result<(Bundle, BTreeMap<String, String>)> {
        let bundle = bundle_from_files(files)?;
        let (_, sk) = self.signing_key()?;
        let props = iceage_core::keyring::sign_bundle(&bundle, &sk)?;
        Ok((bundle, props))
    }

    // ------------------------------------------------------------------
    // Audit log
    // ------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn audit(
        &mut self,
        actor: &Actor,
        action: &str,
        resource_type: &str,
        resource_id: Option<String>,
        catalog_id: Option<String>,
        outcome: &str,
        status_code: i64,
        details: serde_json::Value,
    ) {
        let prev = self
            .state
            .audit
            .last()
            .map(|e| e.event_hash.clone())
            .unwrap_or_else(|| iceage_core::audit::GENESIS.to_string());
        let details_str = serde_json::to_string(&details).unwrap_or_else(|_| "{}".into());
        let id = self.new_id();
        let ts = self.now_str();
        let ev = NewAuditEvent {
            actor: actor.subject.clone(),
            actor_role: actor.role.as_str().to_string(),
            auth_method: AUTH_METHOD.to_string(),
            action: action.to_string(),
            resource_type: resource_type.to_string(),
            resource_id,
            catalog_id,
            outcome: outcome.to_string(),
            status_code,
            details_json: details,
        };
        let rec = seal_event(ev, id, ts, &details_str, prev);
        self.state.audit.push(rec);
    }

    /// Verify the chain with the shared verifier. Details are re-serialized from the stored JSON
    /// value, which round-trips byte for byte through `serde_json`.
    pub fn verify_audit(&self) -> AuditChainVerification {
        let rows = self
            .state
            .audit
            .iter()
            .map(|e| AuditChainRow {
                id: e.id.clone(),
                ts: e.ts.clone(),
                actor: e.actor.clone(),
                actor_role: e.actor_role.clone(),
                auth_method: e.auth_method.clone(),
                action: e.action.clone(),
                resource_type: e.resource_type.clone(),
                resource_id: e.resource_id.clone(),
                catalog_id: e.catalog_id.clone(),
                outcome: e.outcome.clone(),
                status_code: e.status_code,
                details_str: serde_json::to_string(&e.details_json).unwrap_or_default(),
                prev_hash: e.prev_hash.clone(),
                event_hash: e.event_hash.clone(),
            })
            .collect();
        iceage_core::audit::verify_chain(rows)
    }

    // ------------------------------------------------------------------
    // Tables, refs and snapshots
    // ------------------------------------------------------------------

    fn table_mut(&mut self, fqn: &str) -> Result<&mut Table> {
        self.state
            .tables
            .get_mut(fqn)
            .ok_or_else(|| IceAgeError::NotFound(format!("table {fqn} not found")))
    }

    pub fn table(&self, fqn: &str) -> Result<&Table> {
        self.state
            .tables
            .get(fqn)
            .ok_or_else(|| IceAgeError::NotFound(format!("table {fqn} not found")))
    }

    /// Commit `rows` as a new snapshot on `branch` (branching from `main` if the branch is new).
    /// Only a write to `main` (or the table's first write) changes the current schema.
    #[allow(clippy::too_many_arguments)]
    pub fn write_snapshot(
        &mut self,
        fqn: &str,
        branch: &str,
        cols: Vec<(String, String, bool)>,
        rows: Vec<Row>,
        operation: &str,
        mut summary: BTreeMap<String, String>,
        code: Option<CodeAttachment>,
    ) -> Result<i64> {
        validate_identifier(fqn, true)?;
        validate_identifier(branch, false)?;
        if let Some(r) = self.state.tables.get(fqn).and_then(|t| t.refs.get(branch)) {
            if r.ref_type == "tag" {
                return Err(IceAgeError::Conflict(format!(
                    "{branch} is a tag on {fqn}; tags never move"
                )));
            }
        }
        let snapshot_id = self.next_snapshot_id();
        let seq = self.state.counters.next_sequence;
        self.state.counters.next_sequence += 1;
        let ts = self.now().timestamp_millis();
        let table = self
            .state
            .tables
            .entry(fqn.to_string())
            .or_insert_with(|| Table::new(fqn));
        let parent = table
            .ref_snapshot_id(branch)
            .or_else(|| table.ref_snapshot_id("main"));
        let prev_rows = parent
            .and_then(|p| table.snapshot(p))
            .map(|s| s.rows.len())
            .unwrap_or(0);
        let fields = table.assign_field_ids(cols);
        let had_schema = !table.schemas.is_empty();
        let schema_id = table.intern_schema(fields);
        if branch == "main" || !had_schema {
            table.current_schema_id = schema_id;
        }
        summary.insert("total-records".into(), rows.len().to_string());
        if operation == "append" {
            summary.insert(
                "added-records".into(),
                rows.len().saturating_sub(prev_rows).to_string(),
            );
        } else {
            summary.insert("added-records".into(), rows.len().to_string());
            summary.insert("deleted-records".into(), prev_rows.to_string());
        }
        summary.insert(SUMMARY_ENGINE.into(), ENGINE_NAME.into());
        table.snapshots.push(Snapshot {
            snapshot_id,
            parent_snapshot_id: parent,
            sequence_number: seq,
            timestamp_ms: ts,
            operation: operation.to_string(),
            summary,
            schema_id,
            rows,
            code,
        });
        table.refs.insert(
            branch.to_string(),
            SnapshotRef {
                ref_type: "branch".into(),
                snapshot_id,
                max_ref_age_ms: None,
            },
        );
        Ok(snapshot_id)
    }

    pub fn create_ref(&mut self, fqn: &str, name: &str, ref_type: &str, snap: i64) -> Result<()> {
        validate_identifier(name, false)?;
        let table = self.table_mut(fqn)?;
        if table.snapshot(snap).is_none() {
            return Err(IceAgeError::NotFound(format!(
                "snapshot {snap} not found on {fqn}"
            )));
        }
        if table.refs.contains_key(name) {
            return Err(IceAgeError::Conflict(format!(
                "ref {name} already exists on {fqn}"
            )));
        }
        table.refs.insert(
            name.to_string(),
            SnapshotRef {
                ref_type: ref_type.to_string(),
                snapshot_id: snap,
                max_ref_age_ms: None,
            },
        );
        Ok(())
    }

    pub fn drop_branch(&mut self, fqn: &str, branch: &str) -> Result<()> {
        let table = self.table_mut(fqn)?;
        if branch == "main" {
            return Err(IceAgeError::InvalidInput("cannot drop main".into()));
        }
        match table.refs.get(branch) {
            None => Err(IceAgeError::NotFound(format!(
                "branch {branch} not found on {fqn}"
            ))),
            Some(r) if r.ref_type == "tag" => Err(IceAgeError::Conflict(format!(
                "{branch} is a tag on {fqn}; tags are immutable"
            ))),
            Some(_) => {
                table.refs.remove(branch);
                Ok(())
            }
        }
    }

    /// Move `main` to `branch`'s head, refusing if `main` is not at `expected_main` (when given).
    /// The table's current schema becomes the head snapshot's schema in the same step.
    pub fn fast_forward(
        &mut self,
        fqn: &str,
        branch: &str,
        expected_main: Option<Option<i64>>,
    ) -> Result<i64> {
        let table = self.table_mut(fqn)?;
        let head = table
            .ref_snapshot_id(branch)
            .ok_or_else(|| IceAgeError::NotFound(format!("branch {branch} not found on {fqn}")))?;
        let main = table.ref_snapshot_id("main");
        if let Some(expected) = expected_main {
            if main != expected {
                return Err(IceAgeError::Conflict(format!(
                    "main on {fqn} is at {}, expected {}",
                    describe_snapshot(main),
                    describe_snapshot(expected)
                )));
            }
        }
        let schema_id = table.snapshot(head).map(|s| s.schema_id);
        table.refs.insert(
            "main".into(),
            SnapshotRef {
                ref_type: "branch".into(),
                snapshot_id: head,
                max_ref_age_ms: None,
            },
        );
        if let Some(sid) = schema_id {
            table.current_schema_id = sid;
        }
        Ok(head)
    }

    /// Fields and rows of a snapshot, read with that snapshot's own schema.
    pub fn snapshot_data(&self, fqn: &str, snapshot_id: i64) -> Result<(Vec<Field>, Vec<Row>)> {
        let t = self.table(fqn)?;
        let s = t.snapshot(snapshot_id).ok_or_else(|| {
            IceAgeError::NotFound(format!("snapshot {snapshot_id} not found on {fqn}"))
        })?;
        let fields = t
            .schema(s.schema_id)
            .map(|sc| sc.fields.clone())
            .unwrap_or_default();
        Ok((fields, s.rows.clone()))
    }

    /// Fields and rows of a table's `main`, or of a view (a projection of its source's `main`).
    pub fn relation_data(&self, fqn: &str) -> Result<(Vec<Field>, Vec<Row>)> {
        if let Some(v) = self.state.views.get(fqn) {
            let (fields, rows) = self.relation_data(&v.source_table)?;
            let idx: Vec<usize> = v
                .columns
                .iter()
                .map(|c| {
                    fields.iter().position(|f| &f.name == c).ok_or_else(|| {
                        IceAgeError::InvalidInput(format!(
                            "view {fqn}: column {c:?} no longer exists in {}",
                            v.source_table
                        ))
                    })
                })
                .collect::<Result<_>>()?;
            let out_fields = idx.iter().map(|i| fields[*i].clone()).collect();
            let out_rows = rows
                .iter()
                .map(|r| idx.iter().map(|i| r[*i].clone()).collect())
                .collect();
            return Ok((out_fields, out_rows));
        }
        let t = self.table(fqn)?;
        match t.main_snapshot() {
            Some(s) => self.snapshot_data(fqn, s.snapshot_id),
            None => Ok((
                t.current_schema()
                    .map(|s| s.fields.clone())
                    .unwrap_or_default(),
                Vec::new(),
            )),
        }
    }

    pub fn diff_snapshots(&self, fqn: &str, head: i64, base: i64, limit: usize) -> DiffPreview {
        let (Ok((hf, hr)), Ok((bf, br))) =
            (self.snapshot_data(fqn, head), self.snapshot_data(fqn, base))
        else {
            return DiffPreview::default();
        };
        let names = |f: &[Field]| f.iter().map(|x| x.name.clone()).collect::<Vec<_>>();
        except_all_diff(&names(&hf), &hr, &names(&bf), &br, limit)
    }

    /// Code attached to the nearest snapshot at or before `snapshot_id` that has code.
    pub fn find_code(&self, fqn: &str, snapshot_id: i64) -> Option<(i64, &CodeAttachment)> {
        let t = self.state.tables.get(fqn)?;
        let mut cur = Some(snapshot_id);
        while let Some(id) = cur {
            let s = t.snapshot(id)?;
            if let Some(c) = &s.code {
                return Some((id, c));
            }
            cur = s.parent_snapshot_id;
        }
        None
    }

    /// `SIGNED_VERIFIED` etc. for a code attachment, using the shared signature check and the
    /// same mapping as the native table detail route.
    /// A valid signature by a trusted key is `SIGNED_VERIFIED` only when the bundle's manifest
    /// targets `fqn`; otherwise it is `TARGET_MISMATCH` (same rule as the native DAG).
    pub fn code_status(&self, fqn: &str, code: &CodeAttachment) -> &'static str {
        let bundle = match bundle_from_files(&code.files) {
            Ok(b) => b,
            Err(_) => return "REVOKED_SIGNER",
        };
        let targets_table = bundle
            .manifest()
            .map(|m| manifest_targets_table(&m, fqn))
            .unwrap_or(false);
        let packed = match bundle.pack() {
            Ok(p) => p,
            Err(_) => return "REVOKED_SIGNER",
        };
        match verify_signature_raw(&packed, &code.properties) {
            Ok(signer) => match self.keyring().get_by_pubkey(&signer) {
                Some(k) if k.status == KeyStatus::Revoked => "REVOKED_SIGNER",
                Some(_) if !targets_table => "TARGET_MISMATCH",
                Some(_) => "SIGNED_VERIFIED",
                None => "UNREGISTERED_SIGNER",
            },
            Err(_) => "REVOKED_SIGNER",
        }
    }

    pub fn main_manifest(&self, fqn: &str) -> Option<Manifest> {
        let t = self.state.tables.get(fqn)?;
        let main = t.ref_snapshot_id("main")?;
        let (_, code) = self.find_code(fqn, main)?;
        bundle_from_files(&code.files).ok()?.manifest().ok()
    }

    /// Lineage from the code on each table's `main` (what the native PR path builds), plus the
    /// compat views of live `compat_view` release channels, through the shared `LineageGraph`.
    pub fn lineage(&self) -> LineageGraph {
        let cat = self.state.catalog.id.clone();
        let mut inputs: Vec<LineageTableInput> = self
            .state
            .tables
            .values()
            .map(|t| LineageTableInput {
                catalog_id: cat.clone(),
                fqn: t.fqn.clone(),
                location: t.location.clone(),
                held: t.is_held(),
                is_view: false,
                manifest: self.main_manifest(&t.fqn),
            })
            .collect();
        inputs.extend(self.state.views.values().map(|v| LineageTableInput {
            catalog_id: cat.clone(),
            fqn: v.fqn.clone(),
            location: String::new(),
            held: false,
            is_view: true,
            manifest: None,
        }));
        let compat: Vec<LineageMigrationInput> = self
            .state
            .views
            .values()
            .map(|v| LineageMigrationInput {
                catalog_id: cat.clone(),
                v1_table: v.source_table.clone(),
                v2_table: v.source_table.clone(),
                compat_view: Some(v.fqn.clone()),
            })
            .collect();
        LineageGraph::build(&inputs, &[], &compat)
    }

    // ------------------------------------------------------------------
    // Running code
    // ------------------------------------------------------------------

    /// Run a bundle's SQL on its pinned inputs and commit each output onto `branch` (port of the
    /// native `execute_bundle_on_branch` with `fail_on_gate: false`).
    pub fn build_on_branch(
        &mut self,
        files: &BTreeMap<String, String>,
        signed_props: &BTreeMap<String, String>,
        branch: &str,
        pins_override: Option<&BTreeMap<String, i64>>,
    ) -> Result<BuildResult> {
        validate_identifier(branch, false)?;
        let bundle = bundle_from_files(files)?;
        let manifest = bundle.manifest()?;
        if manifest.kind != "sql" {
            return Err(IceAgeError::InvalidInput(format!(
                "the playground runs SQL bundles only (got kind {:?}); Python and other runtimes need the real product",
                manifest.kind
            )));
        }
        let mut pins = BTreeMap::new();
        for (alias, fqn) in &manifest.inputs {
            let pin = match pins_override.and_then(|p| p.get(alias)) {
                Some(p) => *p,
                None => self.table(fqn)?.ref_snapshot_id("main").ok_or_else(|| {
                    IceAgeError::InvalidInput(format!("input {fqn} has no snapshot on main"))
                })?,
            };
            pins.insert(alias.clone(), pin);
        }
        let mut inputs_data: BTreeMap<String, (Vec<Field>, Vec<Row>)> = BTreeMap::new();
        for (alias, fqn) in &manifest.inputs {
            inputs_data.insert(fqn.clone(), self.snapshot_data(fqn, pins[alias])?);
        }

        let sha = bundle.sha256()?;
        let pins_json = serde_json::to_string(&pins)?;
        let mut outputs = Vec::new();
        for out in manifest.resolved_outputs()? {
            validate_identifier(&out.target, true)?;
            let sql = files.get(&out.entrypoint).ok_or_else(|| {
                IceAgeError::Bundle(format!("missing entrypoint {:?}", out.entrypoint))
            })?;
            let bound = bind_placeholders(sql, &manifest.inputs)?;
            let tables: BTreeMap<String, InputTable<'_>> = inputs_data
                .iter()
                .map(|(k, (f, r))| {
                    (
                        k.clone(),
                        InputTable {
                            fields: f.as_slice(),
                            rows: r.as_slice(),
                        },
                    )
                })
                .collect();
            let result = run_select(&bound, &tables)?;
            let existing = self
                .state
                .tables
                .get(&out.target)
                .and_then(|t| t.current_schema().cloned());
            let cols: Vec<(String, String, bool)> = result
                .columns
                .iter()
                .zip(&result.types)
                .map(|(c, t)| {
                    let ty = t
                        .map(str::to_string)
                        .or_else(|| {
                            existing.as_ref().and_then(|s| {
                                s.fields
                                    .iter()
                                    .find(|f| &f.name == c)
                                    .map(|f| f.field_type.clone())
                            })
                        })
                        .unwrap_or_else(|| "string".into());
                    (c.clone(), ty, false)
                })
                .collect();
            let gate_failures = check_gates(&result.columns, &result.rows, &out.gates)?;
            let mut summary = BTreeMap::new();
            summary.insert(SUMMARY_SHA.into(), sha.clone());
            summary.insert(SUMMARY_VERSION.into(), manifest.version.clone());
            summary.insert(SUMMARY_INPUTS.into(), pins_json.clone());
            let mut props = signed_only(signed_props);
            props.insert(SUMMARY_INPUTS.into(), pins_json.clone());
            let rows = result.rows.len();
            let snapshot_id = self.write_snapshot(
                &out.target,
                branch,
                cols,
                result.rows,
                "overwrite",
                summary,
                Some(CodeAttachment {
                    files: files.clone(),
                    properties: props,
                }),
            )?;
            outputs.push(BuildOutput {
                target: out.target,
                snapshot_id,
                rows,
                gate_failures,
            });
        }
        Ok(BuildResult {
            branch: branch.to_string(),
            outputs,
            pins,
        })
    }

    fn load_base_state(&self, target: &str) -> BaseState {
        let mut st = BaseState::default();
        let Some(snap) = self
            .state
            .tables
            .get(target)
            .and_then(|t| t.main_snapshot())
        else {
            return st;
        };
        st.snapshot = Some(snap.snapshot_id);
        st.rows = Some(snap.rows.len() as i64);
        if let Some((_, code)) = self.find_code(target, snap.snapshot_id) {
            st.pins = read_pins(&code.properties);
            st.bundle = bundle_from_files(&code.files).ok();
            st.signed_props = Some(signed_only(&code.properties));
            st.files = Some(code.files.clone());
        }
        st
    }

    /// Port of the native `build_and_evaluate`.
    fn build_and_evaluate(&mut self, spec: CandidateSpec<'_>) -> Result<CandidateOutcome> {
        let bundle = bundle_from_files(spec.files)?;
        let verified = verify_bundle(
            &bundle.pack()?,
            spec.signed_props,
            &self.keyring(),
            None,
            false,
        )?;
        let manifest = verified.bundle.manifest()?;
        let bundle_sha = bundle.sha256()?;
        let targets = manifest.targets();
        for t in &targets {
            validate_identifier(t, true)?;
        }

        // 1. main's state per target.
        let bases: BTreeMap<String, BaseState> = targets
            .iter()
            .map(|t| (t.clone(), self.load_base_state(t)))
            .collect();
        let base_snapshots: BTreeMap<String, Option<i64>> =
            bases.iter().map(|(t, b)| (t.clone(), b.snapshot)).collect();
        let mut base_rows: BTreeMap<String, i64> = bases
            .iter()
            .filter_map(|(t, b)| b.rows.map(|r| (t.clone(), r)))
            .collect();

        // 2. Build the candidate. Gate failures are recorded, not fatal.
        let build_res =
            self.build_on_branch(spec.files, spec.signed_props, spec.branch_name, None)?;
        let mut head_snapshots = BTreeMap::new();
        let mut head_rows = BTreeMap::new();
        let mut gate_failures = Vec::new();
        for o in &build_res.outputs {
            head_snapshots.insert(o.target.clone(), o.snapshot_id);
            head_rows.insert(o.target.clone(), o.rows as i64);
            for f in &o.gate_failures {
                gate_failures.push(format!("{}: {f}", o.target));
            }
        }
        let candidate_inputs: BTreeMap<String, i64> = manifest
            .inputs
            .keys()
            .filter_map(|a| build_res.pins.get(a).map(|id| (a.clone(), *id)))
            .collect();

        // 3. Fair comparison: re-run main's code on the candidate's inputs when they differ.
        let main_info = |note: &str, main_inputs: Option<BTreeMap<String, i64>>| ComparisonInfo {
            mode: "main_snapshot".into(),
            note: note.to_string(),
            candidate_inputs: candidate_inputs.clone(),
            main_inputs,
            control_snapshot_id: None,
        };
        let mut comparison: BTreeMap<String, ComparisonInfo> = BTreeMap::new();
        let mut diff_against: BTreeMap<String, i64> = BTreeMap::new();
        let mut control_branches: Vec<(String, String)> = Vec::new();
        let mut controls_by_sha: BTreeMap<String, std::result::Result<BuildResult, String>> =
            BTreeMap::new();
        for t in &targets {
            let base = &bases[t];
            if base.snapshot.is_none() {
                comparison.insert(
                    t.clone(),
                    ComparisonInfo {
                        mode: "new_table".into(),
                        note: "New table: every row is new.".into(),
                        candidate_inputs: candidate_inputs.clone(),
                        main_inputs: None,
                        control_snapshot_id: None,
                    },
                );
                continue;
            }
            let (Some(base_bundle), Some(base_files), Some(props)) =
                (&base.bundle, &base.files, &base.signed_props)
            else {
                comparison.insert(
                    t.clone(),
                    main_info(
                        "main has no code attached, so the branch is compared with main's rows as they are.",
                        None,
                    ),
                );
                continue;
            };
            let Ok(base_manifest) = base_bundle.manifest() else {
                continue;
            };
            let main_pins: BTreeMap<String, i64> = base_manifest
                .inputs
                .keys()
                .filter_map(|a| {
                    base.pins
                        .as_ref()
                        .and_then(|p| p.get(a))
                        .map(|id| (a.clone(), *id))
                })
                .collect();
            let mut control_pins = BTreeMap::new();
            let mut pinnable = true;
            for (alias, fqn) in &base_manifest.inputs {
                let same = manifest.inputs.get(alias) == Some(fqn);
                match (same, build_res.pins.get(alias)) {
                    (true, Some(id)) => {
                        control_pins.insert(alias.clone(), *id);
                    }
                    _ => pinnable = false,
                }
            }
            if !pinnable || control_pins == main_pins {
                let note = if pinnable {
                    "main was built from the same input snapshots, so the row diff shows only the effect of the code change."
                } else {
                    "This change reads different inputs than main, so the row diff also includes input differences."
                };
                comparison.insert(t.clone(), main_info(note, Some(main_pins)));
                continue;
            }
            let base_sha = base_bundle.sha256().unwrap_or_default();
            if !controls_by_sha.contains_key(&base_sha) {
                let id = self.new_id();
                let ctl_branch = format!("ctl_{}_{}", spec.pr_number, &id[..6]);
                let res = self.build_on_branch(base_files, props, &ctl_branch, Some(&control_pins));
                if let Ok(r) = &res {
                    for o in &r.outputs {
                        control_branches.push((o.target.clone(), r.branch.clone()));
                    }
                }
                controls_by_sha.insert(base_sha.clone(), res.map_err(|e| e.to_string()));
            }
            match &controls_by_sha[&base_sha] {
                Ok(r) => match r.outputs.iter().find(|o| &o.target == t) {
                    Some(o) => {
                        diff_against.insert(t.clone(), o.snapshot_id);
                        base_rows.insert(t.clone(), o.rows as i64);
                        let note = if main_pins.is_empty() {
                            "main does not record which input snapshots it was built from, so IceAge re-ran main's code on the same input snapshots as this change. The row diff shows only the effect of the code change."
                        } else {
                            "Inputs changed since main was built, so IceAge re-ran main's code on the same input snapshots as this change. The row diff shows only the effect of the code change."
                        };
                        comparison.insert(
                            t.clone(),
                            ComparisonInfo {
                                mode: "control_rebuild".into(),
                                note: note.into(),
                                candidate_inputs: candidate_inputs.clone(),
                                main_inputs: Some(main_pins),
                                control_snapshot_id: Some(o.snapshot_id),
                            },
                        );
                    }
                    None => {
                        comparison.insert(
                            t.clone(),
                            main_info(
                                "main's code does not write this table, so the branch is compared with main as it is.",
                                Some(main_pins),
                            ),
                        );
                    }
                },
                Err(e) => {
                    comparison.insert(
                        t.clone(),
                        main_info(
                            &format!("Could not re-run main's code on the new inputs ({e}); the row diff against main includes input changes."),
                            Some(main_pins),
                        ),
                    );
                }
            }
        }

        // 4. Checks this change weakens compared with main's code.
        let mut weakened_checks: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for t in &targets {
            if let Some(bm) = bases[t].bundle.as_ref().and_then(|b| b.manifest().ok()) {
                for (tgt, items) in detect_weakened_checks(&bm, &manifest) {
                    let entry = weakened_checks.entry(tgt).or_default();
                    for i in items {
                        if !entry.contains(&i) {
                            entry.push(i);
                        }
                    }
                }
            }
        }

        // 5. Blast radius, schema diffs and row diffs.
        let lineage = self.lineage();
        let mut schema_diffs = BTreeMap::new();
        let mut row_diffs = BTreeMap::new();
        let mut blast_radius = BTreeMap::new();
        for target in &targets {
            let table = self.table(target)?;
            let head_snap = head_snapshots.get(target).copied();
            let base_schema = bases[target]
                .snapshot
                .and_then(|sid| table.snapshot_schema(sid));
            let head_schema = head_snap.and_then(|sid| table.snapshot_schema(sid));
            schema_diffs.insert(target.clone(), schema_diff(base_schema, head_schema));
            let rdiff = match (head_snap, diff_against.get(target), bases[target].snapshot) {
                (Some(h), Some(c), _) => self.diff_snapshots(target, h, *c, SAMPLE_LIMIT),
                (Some(h), None, Some(b)) => self.diff_snapshots(target, h, b, SAMPLE_LIMIT),
                (Some(h), None, None) => {
                    let (f, r) = self.snapshot_data(target, h)?;
                    let names: Vec<String> = f.iter().map(|x| x.name.clone()).collect();
                    except_all_diff(&names, &r, &names, &[], SAMPLE_LIMIT)
                }
                _ => DiffPreview::default(),
            };
            row_diffs.insert(target.clone(), rdiff);
            blast_radius.insert(target.clone(), lineage.blast_radius(target));
        }
        for (t, b) in &control_branches {
            let _ = self.drop_branch(t, b);
        }

        // 6. Guardrails, through the shared evaluator.
        let report = rules::evaluate(
            &self.state.guardrails,
            &GuardrailEvalInput {
                agent_approvers: Vec::new(),
                catalog_id: self.state.catalog.id.clone(),
                targets: target_inputs(
                    &targets,
                    &schema_diffs,
                    &base_rows,
                    &head_rows,
                    &weakened_checks,
                ),
                bundle_signed: true,
                signer_status: Some(verified.key_status),
                signature_error: None,
                gates_passed: gate_failures.is_empty(),
                gate_failures: gate_failures.clone(),
                git_provenance: manifest.git.clone(),
                branch_created_at: spec.branch_created_at,
                now: self.now(),
                schema_change_approved: !spec.approvals.is_empty(),
                approvals: spec.approvals.clone(),
                author: Some(spec.author.to_string()),
                requested_by: None,
            },
        );

        let base_files = bases.values().find_map(|b| b.files.as_ref());
        let code_diffs = compute_code_diffs(&manifest, spec.files, base_files);
        let status = derive_status(Some(&report), &gate_failures, true);
        Ok(CandidateOutcome {
            targets,
            bundle_sha,
            base_snapshots,
            head_snapshots,
            diff_summary: PrDiffSummary {
                code_diffs,
                schema_diffs,
                row_diffs,
                gate_failures,
                guardrails: Some(report),
                base_rows,
                head_rows,
                weakened_checks,
                comparison,
            },
            blast_radius,
            status,
        })
    }

    // ------------------------------------------------------------------
    // Pull requests
    // ------------------------------------------------------------------

    pub fn pr_idx(&self, id_or_num: &str) -> Result<usize> {
        self.state
            .pr_index(id_or_num)
            .ok_or_else(|| IceAgeError::NotFound(format!("pull request {id_or_num} not found")))
    }

    pub fn policy_for(&self, targets: &[String]) -> GuardrailRecord {
        rules::resolve(&self.state.guardrails, &self.state.catalog.id, targets)
    }

    /// The open PR that owns `branch` on `fqn`, if any.
    pub fn open_pr_for_branch(&self, fqn: &str, branch: &str) -> Option<&PullRequest> {
        self.state.prs.iter().find(|p| {
            is_open_status(&p.status)
                && p.branch_name == branch
                && p.targets.iter().any(|t| t == fqn)
        })
    }

    pub fn open_pr(&mut self, req: OpenPrRequest) -> Result<PullRequest> {
        let (bundle, signed_props) = self.sign_files(&req.files)?;
        bundle.manifest()?.validate()?;
        let number = self.state.counters.next_pr_number;
        let branch_name = match req.branch_name.filter(|b| !b.trim().is_empty()) {
            Some(b) => {
                validate_identifier(b.trim(), false)?;
                b.trim().to_string()
            }
            None => format!("pr_{number}"),
        };
        for t in bundle.manifest()?.targets() {
            if let Some(tbl) = self.state.tables.get(&t) {
                if tbl.refs.contains_key(&branch_name) {
                    return Err(IceAgeError::Conflict(format!(
                        "branch {branch_name} already exists on {t}"
                    )));
                }
            }
        }
        self.state.counters.next_pr_number += 1;
        let now = self.now();
        let out = self.build_and_evaluate(CandidateSpec {
            pr_number: number,
            branch_name: &branch_name,
            files: &req.files,
            signed_props: &signed_props,
            author: &req.author,
            approvals: vec![],
            branch_created_at: now,
        })?;
        let policy = self.policy_for(&out.targets);
        let pr = PullRequest {
            id: self.new_id(),
            number,
            title: req.title,
            description: req.description,
            catalog_id: self.state.catalog.id.clone(),
            author: req.author,
            status: out.status.to_string(),
            branch_name,
            targets: out.targets,
            base_snapshots: out.base_snapshots,
            head_snapshots: out.head_snapshots,
            bundle_sha256: out.bundle_sha,
            diff_summary: out.diff_summary,
            blast_radius: out.blast_radius,
            approvals: vec![],
            expires_at: Some(
                (now + Duration::hours(policy.max_branch_age_hours.max(1))).to_rfc3339(),
            ),
            created_at: now.to_rfc3339(),
            updated_at: now.to_rfc3339(),
            merged_at: None,
        };
        self.state.prs.push(pr.clone());
        Ok(pr)
    }

    /// Port of the native `approve_pr`.
    pub fn approve_pr(&mut self, id_or_num: &str, approver: &str) -> Result<PullRequest> {
        let approver_clean = approver.trim();
        if approver_clean.is_empty() {
            return Err(IceAgeError::InvalidInput("approver cannot be empty".into()));
        }
        let idx = self.pr_idx(id_or_num)?;
        let mut pr = self.state.prs[idx].clone();
        if !is_open_status(&pr.status) {
            return Err(IceAgeError::Conflict(format!(
                "cannot approve PR #{} because it is {}",
                pr.number,
                pr.status.to_ascii_lowercase()
            )));
        }
        let policy = self.policy_for(&pr.targets);
        check_self_approval(&policy, pr.number, &pr.author, approver_clean)?;

        let now = self.now();
        if !pr.approvals.iter().any(|a| a.approver == approver_clean) {
            pr.approvals.push(Approval {
                approver: approver_clean.to_string(),
                approved_at: Some(now.to_rfc3339()),
                agent: false,
                assessment: None,
            });
        }
        pr.updated_at = now.to_rfc3339();
        let names: Vec<String> = pr.approvals.iter().map(|a| a.approver.clone()).collect();

        let ds = &pr.diff_summary;
        let created_at = DateTime::parse_from_rfc3339(&pr.created_at)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or(now);
        let prev_violations = ds
            .guardrails
            .as_ref()
            .map(|g| g.violations.clone())
            .unwrap_or_default();
        let (bundle_signed, signer_status, signature_error) =
            infer_signer_state_from_report(ds.guardrails.as_ref());
        let prev_had_gate_violation = prev_violations
            .iter()
            .any(|v| v.rule == "require_gates_pass");
        let gates_passed = ds.gate_failures.is_empty() && !prev_had_gate_violation;
        let mut report = rules::evaluate(
            &self.state.guardrails,
            &GuardrailEvalInput {
                agent_approvers: Vec::new(),
                catalog_id: pr.catalog_id.clone(),
                targets: target_inputs(
                    &pr.targets,
                    &ds.schema_diffs,
                    &ds.base_rows,
                    &ds.head_rows,
                    &ds.weakened_checks,
                ),
                bundle_signed,
                signer_status,
                signature_error,
                gates_passed,
                gate_failures: ds.gate_failures.clone(),
                git_provenance: None,
                branch_created_at: created_at,
                now,
                schema_change_approved: !names.is_empty(),
                approvals: names,
                author: Some(pr.author.clone()),
                requested_by: None,
            },
        );
        for prev_v in &prev_violations {
            if !is_review_pending(prev_v)
                && !report
                    .violations
                    .iter()
                    .any(|v| v.rule == prev_v.rule && v.target == prev_v.target)
            {
                report.violations.push(prev_v.clone());
            }
        }
        report.passed = report.violations.is_empty();
        if pr.status != PR_OUT_OF_DATE {
            pr.status = derive_status(Some(&report), &pr.diff_summary.gate_failures, true).into();
        }
        pr.diff_summary.guardrails = Some(report);
        self.state.prs[idx] = pr.clone();
        Ok(pr)
    }

    /// Targets whose `main` moved since the PR branch was built: `(target, built_on, main_now)`.
    pub fn stale_targets(&self, pr: &PullRequest) -> Vec<(String, Option<i64>, Option<i64>)> {
        pr.targets
            .iter()
            .filter_map(|t| {
                let current = self
                    .state
                    .tables
                    .get(t)
                    .and_then(|tb| tb.ref_snapshot_id("main"));
                let expected = pr.base_snapshots.get(t).copied().flatten();
                (current != expected).then(|| (t.clone(), expected, current))
            })
            .collect()
    }

    /// Port of the native `refresh_out_of_date`.
    pub fn refresh_out_of_date(&mut self, idx: usize) {
        let pr = &self.state.prs[idx];
        if !is_open_status(&pr.status) {
            return;
        }
        let stale = !self.stale_targets(pr).is_empty();
        let new_status = if stale {
            PR_OUT_OF_DATE.to_string()
        } else if pr.status == PR_OUT_OF_DATE {
            derive_status(
                pr.diff_summary.guardrails.as_ref(),
                &pr.diff_summary.gate_failures,
                true,
            )
            .to_string()
        } else {
            pr.status.clone()
        };
        if new_status != pr.status {
            let now = self.now_str();
            let pr = &mut self.state.prs[idx];
            pr.status = new_status;
            pr.updated_at = now;
        }
    }

    pub fn refresh_all(&mut self) {
        for i in 0..self.state.prs.len() {
            self.refresh_out_of_date(i);
        }
    }

    fn pr_head_code(&self, pr: &PullRequest) -> Result<CodeAttachment> {
        let primary = pr
            .targets
            .first()
            .ok_or_else(|| IceAgeError::InvalidInput("PR has no targets".into()))?;
        let head = pr
            .head_snapshots
            .get(primary)
            .copied()
            .ok_or_else(|| IceAgeError::NotFound("PR has no built branch snapshot".into()))?;
        self.find_code(primary, head)
            .map(|(_, c)| c.clone())
            .ok_or_else(|| IceAgeError::NotFound("no code on the PR branch snapshot".into()))
    }

    /// Port of the native `update_pr_branch`: rebuild on current `main`, keep approvals.
    pub fn update_pr_branch(&mut self, id_or_num: &str) -> Result<PullRequest> {
        let idx = self.pr_idx(id_or_num)?;
        let pr = self.state.prs[idx].clone();
        if !is_open_status(&pr.status) {
            return Err(IceAgeError::Conflict(format!(
                "PR #{} is {}; only open PRs can be updated",
                pr.number,
                pr.status.to_ascii_lowercase()
            )));
        }
        let code = self.pr_head_code(&pr)?;
        let signed = signed_only(&code.properties);
        for t in &pr.targets {
            let _ = self.drop_branch(t, &pr.branch_name);
        }
        let now = self.now();
        let approvals: Vec<String> = pr.approvals.iter().map(|a| a.approver.clone()).collect();
        let out = self.build_and_evaluate(CandidateSpec {
            pr_number: pr.number,
            branch_name: &pr.branch_name,
            files: &code.files,
            signed_props: &signed,
            author: &pr.author,
            approvals,
            branch_created_at: now,
        })?;
        let policy = self.policy_for(&out.targets);
        let p = &mut self.state.prs[idx];
        p.status = out.status.to_string();
        p.base_snapshots = out.base_snapshots;
        p.head_snapshots = out.head_snapshots;
        p.diff_summary = out.diff_summary;
        p.blast_radius = out.blast_radius;
        p.expires_at =
            Some((now + Duration::hours(policy.max_branch_age_hours.max(1))).to_rfc3339());
        p.updated_at = now.to_rfc3339();
        Ok(p.clone())
    }

    pub fn close_pr(&mut self, id_or_num: &str, reject: bool) -> Result<PullRequest> {
        let idx = self.pr_idx(id_or_num)?;
        let pr = self.state.prs[idx].clone();
        if pr.status == PR_MERGED {
            return Err(IceAgeError::Conflict(format!(
                "PR #{} is already merged; revert the table instead",
                pr.number
            )));
        }
        if !is_open_status(&pr.status) {
            return Err(IceAgeError::Conflict(format!(
                "PR #{} is already {}",
                pr.number,
                pr.status.to_ascii_lowercase()
            )));
        }
        for t in &pr.targets {
            let _ = self.drop_branch(t, &pr.branch_name);
        }
        let now = self.now_str();
        let p = &mut self.state.prs[idx];
        p.status = if reject { PR_REJECTED } else { PR_CLOSED }.to_string();
        p.expires_at = None;
        p.updated_at = now;
        Ok(p.clone())
    }

    /// Port of the native `merge_pr` (no lifecycle hooks, workflows or post-merge `after` rules).
    pub fn merge_pr(&mut self, id_or_num: &str) -> Result<PullRequest> {
        let idx = self.pr_idx(id_or_num)?;
        let pr = self.state.prs[idx].clone();
        if !is_open_status(&pr.status) {
            return Err(IceAgeError::Conflict(format!(
                "PR #{} cannot be merged because it is {}",
                pr.number,
                pr.status.to_ascii_lowercase()
            )));
        }

        // 1. main must not have moved since the branch was built.
        if let Some((target, expected, current)) = self.stale_targets(&pr).first().cloned() {
            let now = self.now_str();
            let p = &mut self.state.prs[idx];
            p.status = PR_OUT_OF_DATE.to_string();
            p.updated_at = now;
            return Err(IceAgeError::Conflict(format!(
                "main on {target} has moved since PR #{} was built (built on snapshot {}, main is now {}). Update the branch, then merge.",
                pr.number,
                describe_snapshot(expected),
                describe_snapshot(current)
            )));
        }

        // 2. Verify the code on the branch head against the keyring, as it stands now.
        let code = self.pr_head_code(&pr)?;
        let verified = bundle_from_files(&code.files)
            .and_then(|b| b.pack())
            .and_then(|packed| {
                verify_bundle(&packed, &code.properties, &self.keyring(), None, false)
            });
        let (bundle_signed, signer_status, signature_error) = match &verified {
            Ok(vb) => (true, Some(vb.key_status), None),
            Err(e) => (false, None, Some(e.to_string())),
        };

        // 3. Evaluate every guardrail again at merge time.
        let ds = &pr.diff_summary;
        let approvals: Vec<String> = pr.approvals.iter().map(|a| a.approver.clone()).collect();
        let now = self.now();
        let created_at = DateTime::parse_from_rfc3339(&pr.created_at)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or(now);
        let report = rules::evaluate(
            &self.state.guardrails,
            &GuardrailEvalInput {
                agent_approvers: Vec::new(),
                catalog_id: self.state.catalog.id.clone(),
                targets: target_inputs(
                    &pr.targets,
                    &ds.schema_diffs,
                    &ds.base_rows,
                    &ds.head_rows,
                    &ds.weakened_checks,
                ),
                bundle_signed,
                signer_status,
                signature_error,
                gates_passed: ds.gate_failures.is_empty(),
                gate_failures: ds.gate_failures.clone(),
                git_provenance: None,
                branch_created_at: created_at,
                now,
                schema_change_approved: !approvals.is_empty(),
                approvals,
                author: Some(pr.author.clone()),
                requested_by: None,
            },
        );
        if !report.passed {
            return Err(IceAgeError::GuardrailBlocked(
                report.violations.into_iter().map(|v| v.message).collect(),
            ));
        }

        // 4. Fast-forward main on every target, then drop the PR branch.
        for t in &pr.targets {
            let expected = pr.base_snapshots.get(t).copied().flatten();
            self.fast_forward(t, &pr.branch_name, Some(expected))?;
        }
        for t in &pr.targets {
            let _ = self.drop_branch(t, &pr.branch_name);
        }
        let now = self.now_str();
        let p = &mut self.state.prs[idx];
        p.status = PR_MERGED.to_string();
        p.expires_at = None;
        p.updated_at = now.clone();
        p.merged_at = Some(now);
        let merged = p.clone();
        // Other open PRs on these targets are now out of date.
        self.refresh_all();
        Ok(merged)
    }

    /// Port of the native `find_prior_code_snapshot`.
    fn find_prior_code_snapshot(&self, fqn: &str, from: i64) -> Result<i64> {
        let t = self.table(fqn)?;
        let cur = t
            .snapshot(from)
            .ok_or_else(|| IceAgeError::NotFound(format!("snapshot {from} not found")))?;
        let mut walk = cur.parent_snapshot_id;
        let fallback = walk;
        while let Some(sid) = walk {
            let Some(snap) = t.snapshot(sid) else {
                break;
            };
            if snap.summary.contains_key(SUMMARY_SHA) || snap.code.is_some() {
                return Ok(sid);
            }
            walk = snap.parent_snapshot_id;
        }
        fallback.ok_or_else(|| {
            IceAgeError::NotFound("no earlier snapshot available to revert to".into())
        })
    }

    /// One-commit revert: point `main` back at `snapshot_id` (default: the previous snapshot with
    /// code), restoring its rows, code bundle and schema together. Returns `(from, to)`.
    pub fn revert_table(
        &mut self,
        fqn: &str,
        snapshot_id: Option<i64>,
        hold: bool,
    ) -> Result<(i64, i64)> {
        validate_identifier(fqn, true)?;
        let t = self.table(fqn)?;
        let cur = t
            .ref_snapshot_id("main")
            .ok_or_else(|| IceAgeError::NotFound(format!("table {fqn} has no current snapshot")))?;
        let target = match snapshot_id {
            Some(id) => {
                if t.snapshot(id).is_none() {
                    return Err(IceAgeError::NotFound(format!(
                        "snapshot {id} not found on {fqn}"
                    )));
                }
                id
            }
            None => self.find_prior_code_snapshot(fqn, cur)?,
        };
        let table = self.table_mut(fqn)?;
        let schema_id = table.snapshot(target).map(|s| s.schema_id);
        table.refs.insert(
            "main".into(),
            SnapshotRef {
                ref_type: "branch".into(),
                snapshot_id: target,
                max_ref_age_ms: None,
            },
        );
        if let Some(sid) = schema_id {
            table.current_schema_id = sid;
        }
        if hold {
            table
                .properties
                .insert(HOLD_PROPERTY.to_string(), "true".to_string());
        }
        self.refresh_all();
        Ok((cur, target))
    }

    // ------------------------------------------------------------------
    // Release channels (port of `iceage-cicd::channels`)
    // ------------------------------------------------------------------

    pub fn channel_idx(&self, id_or_name: &str) -> Result<usize> {
        self.state
            .channel_index(id_or_name)
            .ok_or_else(|| IceAgeError::NotFound(format!("release channel {id_or_name} not found")))
    }

    pub fn channel_view(&self, ch: &ReleaseChannelRecord) -> serde_json::Value {
        let consumers: Vec<&ReleaseChannelConsumerRecord> = self
            .state
            .consumers
            .iter()
            .filter(|c| c.channel_id == ch.id)
            .collect();
        let count = |s: &str| consumers.iter().filter(|c| c.migration_status == s).count();
        let total = consumers.len();
        let (on_lts, dual, migrated, waived) = (
            count("ON_LTS"),
            count("DUAL_READING"),
            count("MIGRATED"),
            count("WAIVED"),
        );
        let consumer_progress_pct = if total == 0 {
            100.0
        } else {
            (((migrated + waived) as f64 / total as f64) * 1000.0).round() / 10.0
        };
        let reads_24h: i64 = consumers.iter().map(|c| c.read_count_24h).sum();
        let reads_total: i64 = consumers.iter().map(|c| c.read_count_total).sum();
        let migrated_reads: i64 = consumers
            .iter()
            .filter(|c| matches!(c.migration_status.as_str(), "MIGRATED" | "WAIVED"))
            .map(|c| c.read_count_total)
            .sum();
        let traffic_progress_pct = if reads_total <= 0 {
            consumer_progress_pct
        } else {
            ((migrated_reads as f64 / reads_total as f64) * 1000.0).round() / 10.0
        };
        let now = self.now();
        let (days_to_sunset, overdue) = match ch
            .sunset_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        {
            Some(dt) => {
                let target = dt.with_timezone(&Utc);
                (Some((target - now).num_days()), now > target)
            }
            None => (None, false),
        };
        let latest_backport = self
            .state
            .backports
            .iter()
            .rev()
            .find(|b| b.target_channel_id == ch.id);
        let mut v = serde_json::to_value(ch).unwrap_or_default();
        if let Some(obj) = v.as_object_mut() {
            obj.insert("consumers_total".into(), total.into());
            obj.insert("consumers_on_lts".into(), on_lts.into());
            obj.insert("consumers_dual_reading".into(), dual.into());
            obj.insert("consumers_migrated".into(), migrated.into());
            obj.insert("consumers_waived".into(), waived.into());
            obj.insert("consumer_progress_pct".into(), consumer_progress_pct.into());
            obj.insert("traffic_progress_pct".into(), traffic_progress_pct.into());
            obj.insert("reads_24h".into(), reads_24h.into());
            obj.insert("reads_total".into(), reads_total.into());
            obj.insert("days_to_sunset".into(), days_to_sunset.into());
            obj.insert("overdue".into(), overdue.into());
            if let Some(bp) = latest_backport {
                obj.insert(
                    "latest_backport".into(),
                    serde_json::to_value(bp).unwrap_or_default(),
                );
            }
        }
        v
    }

    pub fn channel_detail(&self, id_or_name: &str) -> Result<serde_json::Value> {
        let ch = &self.state.channels[self.channel_idx(id_or_name)?];
        let consumers: Vec<&ReleaseChannelConsumerRecord> = self
            .state
            .consumers
            .iter()
            .filter(|c| c.channel_id == ch.id)
            .collect();
        let backports: Vec<&ChannelBackportRecord> = self
            .state
            .backports
            .iter()
            .rev()
            .filter(|b| b.target_channel_id == ch.id || b.source_channel_id == ch.id)
            .collect();
        Ok(serde_json::json!({
            "channel": self.channel_view(ch),
            "consumers": consumers,
            "backports": backports,
        }))
    }

    /// Create (or replace) the compat view `view_fqn` projecting `cols` of `source`'s `main`.
    /// Refuses if a contract column is missing, as the native backport does through LakeSail.
    pub fn refresh_compat_view(
        &mut self,
        view_fqn: &str,
        source: &str,
        cols: &[String],
    ) -> Result<()> {
        validate_identifier(view_fqn, true)?;
        let t = self.table(source)?;
        let schema = t
            .current_schema()
            .ok_or_else(|| IceAgeError::Iceberg(format!("table {source} has no schema")))?;
        let cols: Vec<String> = if cols.is_empty() {
            schema.column_names()
        } else {
            cols.to_vec()
        };
        let mut fields = Vec::new();
        for (i, c) in cols.iter().enumerate() {
            validate_identifier(c, false)?;
            let f = schema.fields.iter().find(|f| &f.name == c).ok_or_else(|| {
                IceAgeError::InvalidInput(format!(
                    "LTS contract column {c:?} no longer exists in {source}; backport refused"
                ))
            })?;
            fields.push(Field {
                id: i as i32 + 1,
                name: c.clone(),
                field_type: f.field_type.clone(),
                required: false,
            });
        }
        let col_list = cols
            .iter()
            .map(|c| format!("`{c}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let version_id = self
            .state
            .views
            .get(view_fqn)
            .map(|v| v.version_id + 1)
            .unwrap_or(1);
        let updated_ms = self.now().timestamp_millis();
        self.state.views.insert(
            view_fqn.to_string(),
            View {
                fqn: view_fqn.to_string(),
                source_table: source.to_string(),
                columns: cols,
                sql: format!("SELECT {col_list} FROM {source}"),
                schema: fields,
                version_id,
                updated_ms,
            },
        );
        Ok(())
    }

    /// The columns an LTS channel promised: the schema of the snapshot its pinned ref points at
    /// on `table`, else of its last published snapshot.
    fn lts_contract_columns(&self, table: &str, ch: &ReleaseChannelRecord) -> Option<Vec<String>> {
        let t = self.state.tables.get(table)?;
        let pinned = ch
            .iceberg_ref
            .as_deref()
            .and_then(|r| t.ref_snapshot_id(r))
            .or(ch.last_published_snapshot_id)?;
        Some(t.snapshot_schema(pinned)?.column_names())
    }

    /// Port of the native `backport_to_lts`.
    pub fn backport_to_lts(
        &mut self,
        target_channel: &str,
        source_channel: Option<&str>,
        trigger_kind: &str,
    ) -> Result<ChannelBackportRecord> {
        let tidx = self.channel_idx(target_channel)?;
        let target = self.state.channels[tidx].clone();
        let source = match source_channel.filter(|s| !s.trim().is_empty()) {
            Some(sid) => {
                let i = self.state.channel_index(sid).ok_or_else(|| {
                    IceAgeError::NotFound(format!("source release channel {sid} not found"))
                })?;
                self.state.channels[i].clone()
            }
            None => self
                .state
                .channels
                .iter()
                .find(|c| {
                    c.catalog_id == target.catalog_id
                        && c.logical_asset == target.logical_asset
                        && c.channel_tier == "CURRENT"
                        && c.id != target.id
                })
                .cloned()
                .ok_or_else(|| {
                    IceAgeError::InvalidInput(format!(
                        "no CURRENT channel for {} to backport from; pass source_channel_id",
                        target.logical_asset
                    ))
                })?,
        };
        if source.id == target.id {
            return Err(IceAgeError::InvalidInput(
                "a channel cannot be backported onto itself".into(),
            ));
        }
        let mut bp = ChannelBackportRecord {
            id: self.new_id(),
            source_channel_id: source.id.clone(),
            target_channel_id: target.id.clone(),
            trigger_kind: trigger_kind.to_string(),
            source_snapshot_id: source.last_published_snapshot_id,
            target_snapshot_id: target.last_published_snapshot_id,
            status: "RUNNING".into(),
            error: None,
            started_at: self.now_str(),
            finished_at: None,
        };

        let src_snap = self
            .state
            .tables
            .get(&source.target_fqn)
            .and_then(|t| {
                source
                    .iceberg_ref
                    .as_deref()
                    .and_then(|r| t.ref_snapshot_id(r))
                    .or_else(|| t.ref_snapshot_id("main"))
            })
            .or(source.last_published_snapshot_id);
        let result = self.run_backport(&source, &target, src_snap);

        let finished = self.now_str();
        bp.finished_at = Some(finished.clone());
        match result {
            Ok((s, t)) => {
                bp.source_snapshot_id = s;
                bp.target_snapshot_id = t;
                bp.status = "SUCCEEDED".into();
                self.state.backports.push(bp.clone());
                let ch = &mut self.state.channels[tidx];
                ch.last_published_snapshot_id = t.or(ch.last_published_snapshot_id);
                ch.last_published_at = Some(finished.clone());
                ch.updated_at = finished;
                Ok(bp)
            }
            Err(e) => {
                bp.status = "FAILED".into();
                bp.error = Some(e.to_string());
                self.state.backports.push(bp);
                Err(e)
            }
        }
    }

    fn run_backport(
        &mut self,
        source: &ReleaseChannelRecord,
        target: &ReleaseChannelRecord,
        src_snap: Option<i64>,
    ) -> Result<(Option<i64>, Option<i64>)> {
        match target.backing_mode.as_str() {
            "compat_view" => {
                let cols = self
                    .lts_contract_columns(&source.target_fqn, target)
                    .ok_or_else(|| {
                        IceAgeError::InvalidInput(format!(
                            "cannot determine the LTS column contract for {}: no snapshot schema at ref {:?} or last published snapshot",
                            target.target_fqn, target.iceberg_ref
                        ))
                    })?;
                self.refresh_compat_view(&target.target_fqn, &source.target_fqn, &cols)?;
                Ok((src_snap, src_snap))
            }
            "iceberg_branch" => {
                let ref_name = target
                    .iceberg_ref
                    .clone()
                    .unwrap_or_else(|| "lts_v1".into());
                let Some(sid) = src_snap else {
                    return Ok((None, target.last_published_snapshot_id));
                };
                let cols = self
                    .lts_contract_columns(&target.target_fqn, target)
                    .ok_or_else(|| {
                        IceAgeError::InvalidInput(format!(
                            "cannot determine the LTS column contract for {}: ref {ref_name:?} has no snapshot schema",
                            target.target_fqn
                        ))
                    })?;
                let (fields, rows) = self.snapshot_data(&source.target_fqn, sid)?;
                let idx: Vec<usize> = cols
                    .iter()
                    .map(|c| {
                        fields.iter().position(|f| &f.name == c).ok_or_else(|| {
                            IceAgeError::InvalidInput(format!(
                                "LTS contract column {c:?} no longer exists in {}; backport refused",
                                source.target_fqn
                            ))
                        })
                    })
                    .collect::<Result<_>>()?;
                let out_cols = idx
                    .iter()
                    .map(|i| {
                        (
                            fields[*i].name.clone(),
                            fields[*i].field_type.clone(),
                            fields[*i].required,
                        )
                    })
                    .collect();
                let out_rows = rows
                    .iter()
                    .map(|r| idx.iter().map(|i| r[*i].clone()).collect())
                    .collect();
                let mut summary = BTreeMap::new();
                summary.insert("iceage.backport-source-snapshot".into(), sid.to_string());
                summary.insert("iceage.channel".into(), target.channel_name.clone());
                let new_snap = self.write_snapshot(
                    &target.target_fqn,
                    &ref_name,
                    out_cols,
                    out_rows,
                    "overwrite",
                    summary,
                    None,
                )?;
                Ok((src_snap, Some(new_snap)))
            }
            "dual_table" => {
                let (fields, rows) = self.relation_data(&source.target_fqn)?;
                let cols = fields
                    .iter()
                    .map(|f| (f.name.clone(), f.field_type.clone(), f.required))
                    .collect();
                let new_snap = self.write_snapshot(
                    &target.target_fqn,
                    "main",
                    cols,
                    rows,
                    "overwrite",
                    BTreeMap::new(),
                    None,
                )?;
                Ok((src_snap, Some(new_snap)))
            }
            _ => Ok((src_snap, target.last_published_snapshot_id)),
        }
    }

    pub fn promote_channel(
        &mut self,
        id_or_name: &str,
        tier: Option<&str>,
        schema_version: Option<&str>,
    ) -> Result<ReleaseChannelRecord> {
        let idx = self.channel_idx(id_or_name)?;
        let ch = self.state.channels[idx].clone();
        let target_tier = match tier.filter(|t| !t.trim().is_empty()) {
            Some(t) => {
                let up = t.trim().to_ascii_uppercase();
                if !CHANNEL_TIERS.contains(&up.as_str()) {
                    return Err(IceAgeError::InvalidInput(format!(
                        "invalid channel_tier {t:?}"
                    )));
                }
                up
            }
            None => match ch.channel_tier.as_str() {
                "CANARY" => "CURRENT".into(),
                "CURRENT" => "LTS".into(),
                "LTS" => "DEPRECATED".into(),
                other => other.into(),
            },
        };
        let now = self.now_str();
        if target_tier == "CURRENT" {
            for sib in self.state.channels.iter_mut() {
                if sib.id != ch.id
                    && sib.catalog_id == ch.catalog_id
                    && sib.logical_asset == ch.logical_asset
                    && sib.channel_tier == "CURRENT"
                {
                    sib.channel_tier = "LTS".into();
                    sib.updated_at = now.clone();
                }
            }
        }
        let c = &mut self.state.channels[idx];
        c.channel_tier = target_tier;
        if let Some(sv) = schema_version.filter(|s| !s.trim().is_empty()) {
            c.schema_version = sv.trim().to_string();
        }
        c.updated_at = now;
        Ok(c.clone())
    }

    pub fn retire_channel(
        &mut self,
        id_or_name: &str,
        force: bool,
    ) -> Result<ReleaseChannelRecord> {
        let idx = self.channel_idx(id_or_name)?;
        let ch = self.state.channels[idx].clone();
        let active: Vec<&str> = self
            .state
            .consumers
            .iter()
            .filter(|c| {
                c.channel_id == ch.id
                    && matches!(c.migration_status.as_str(), "ON_LTS" | "DUAL_READING")
            })
            .map(|c| c.consumer_name.as_str())
            .collect();
        if !active.is_empty() && !force {
            return Err(IceAgeError::Conflict(format!(
                "cannot retire channel '{}' while {} active reader(s) remain ON_LTS/DUAL_READING ({}); migrate them or pass force=true",
                ch.channel_name,
                active.len(),
                active.join(", ")
            )));
        }
        if ch.backing_mode == "compat_view" {
            self.state.views.remove(&ch.target_fqn);
        }
        let now = self.now_str();
        let c = &mut self.state.channels[idx];
        c.channel_tier = "RETIRED".into();
        c.auto_backport = false;
        c.updated_at = now;
        Ok(c.clone())
    }

    pub fn add_consumer(
        &mut self,
        channel: &str,
        req: AddConsumer,
    ) -> Result<ReleaseChannelConsumerRecord> {
        let ch = self.state.channels[self.channel_idx(channel)?].clone();
        let status = req.migration_status.trim().to_ascii_uppercase();
        if !CONSUMER_STATUSES.contains(&status.as_str()) {
            return Err(IceAgeError::InvalidInput(format!(
                "invalid migration_status {status:?} (expected one of {CONSUMER_STATUSES:?})"
            )));
        }
        let name = req.consumer_name.trim().to_string();
        if name.is_empty() {
            return Err(IceAgeError::InvalidInput(
                "consumer_name cannot be empty".into(),
            ));
        }
        let existing = self
            .state
            .consumers
            .iter()
            .position(|c| c.channel_id == ch.id && c.consumer_name == name);
        if existing.is_none()
            && matches!(
                ch.sunset_policy.as_str(),
                "BLOCK_NEW_CONSUMERS" | "HARD_BLOCK"
            )
            && status == "ON_LTS"
        {
            return Err(IceAgeError::Forbidden(format!(
                "channel '{}' has sunset_policy={}, blocking new ON_LTS consumer '{name}'",
                ch.channel_name, ch.sunset_policy
            )));
        }
        let now = self.now_str();
        let prev = existing.map(|i| self.state.consumers[i].clone());
        let id = match &prev {
            Some(e) => e.id.clone(),
            None => self.new_id(),
        };
        let rec = ReleaseChannelConsumerRecord {
            id,
            channel_id: ch.id.clone(),
            consumer_name: name,
            consumer_kind: req.consumer_kind,
            owner: req.owner,
            contact_channel: req.contact_channel,
            migration_status: status.clone(),
            read_count_total: req
                .initial_reads
                .unwrap_or_else(|| prev.as_ref().map(|e| e.read_count_total).unwrap_or(0)),
            read_count_24h: req
                .initial_reads
                .unwrap_or_else(|| prev.as_ref().map(|e| e.read_count_24h).unwrap_or(0)),
            first_seen_at: prev
                .as_ref()
                .map(|e| e.first_seen_at.clone())
                .unwrap_or_else(|| now.clone()),
            last_seen_at: now.clone(),
            migrated_at: if status == "MIGRATED" {
                Some(now)
            } else {
                prev.and_then(|e| e.migrated_at)
            },
            metadata_json: req.metadata_json.unwrap_or_else(|| serde_json::json!({})),
        };
        match existing {
            Some(i) => self.state.consumers[i] = rec.clone(),
            None => self.state.consumers.push(rec.clone()),
        }
        Ok(rec)
    }

    pub fn update_consumer_status(
        &mut self,
        channel: &str,
        consumer: &str,
        status: &str,
    ) -> Result<ReleaseChannelConsumerRecord> {
        let ch = self.state.channels[self.channel_idx(channel)?].clone();
        let status_up = status.trim().to_ascii_uppercase();
        if !CONSUMER_STATUSES.contains(&status_up.as_str()) {
            return Err(IceAgeError::InvalidInput(format!(
                "invalid migration_status {status:?} (expected one of {CONSUMER_STATUSES:?})"
            )));
        }
        let now = self.now_str();
        let c = self
            .state
            .consumers
            .iter_mut()
            .find(|c| c.channel_id == ch.id && (c.id == consumer || c.consumer_name == consumer))
            .ok_or_else(|| {
                IceAgeError::NotFound(format!(
                    "consumer {consumer:?} not found on channel '{}'",
                    ch.channel_name
                ))
            })?;
        c.migration_status = status_up.clone();
        c.last_seen_at = now.clone();
        if status_up == "MIGRATED" {
            c.migrated_at = Some(now);
        }
        Ok(c.clone())
    }

    pub fn heartbeat(
        &mut self,
        channel: &str,
        name: &str,
        kind: &str,
        owner: &str,
        read_count: i64,
    ) -> Result<ReleaseChannelConsumerRecord> {
        let ch = self.state.channels[self.channel_idx(channel)?].clone();
        if ch.channel_tier == "RETIRED" {
            return Err(IceAgeError::Conflict(format!(
                "channel '{}' is RETIRED and no longer accepts heartbeats",
                ch.channel_name
            )));
        }
        let name = name.trim();
        if name.is_empty() {
            return Err(IceAgeError::InvalidInput(
                "consumer_name cannot be empty".into(),
            ));
        }
        let existing = self
            .state
            .consumers
            .iter()
            .position(|c| c.channel_id == ch.id && c.consumer_name == name);
        if existing.is_none()
            && matches!(
                ch.sunset_policy.as_str(),
                "BLOCK_NEW_CONSUMERS" | "HARD_BLOCK"
            )
        {
            return Err(IceAgeError::Forbidden(format!(
                "channel '{}' has sunset_policy={}, blocking new consumer '{name}'",
                ch.channel_name, ch.sunset_policy
            )));
        }
        if ch.sunset_policy == "HARD_BLOCK" {
            if let Some(dt) = ch
                .sunset_at
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            {
                if self.now() > dt.with_timezone(&Utc) {
                    return Err(IceAgeError::Forbidden(format!(
                        "channel '{}' passed sunset ({}) under HARD_BLOCK policy",
                        ch.channel_name,
                        ch.sunset_at.as_deref().unwrap_or("")
                    )));
                }
            }
        }
        let inc = read_count.max(1);
        let now = self.now_str();
        let rec = match existing {
            Some(i) => {
                let c = &mut self.state.consumers[i];
                c.read_count_total += inc;
                c.read_count_24h += inc;
                c.last_seen_at = now;
                c.clone()
            }
            None => {
                let current = ch.channel_tier == "CURRENT";
                let rec = ReleaseChannelConsumerRecord {
                    id: self.new_id(),
                    channel_id: ch.id.clone(),
                    consumer_name: name.to_string(),
                    consumer_kind: kind.to_string(),
                    owner: owner.to_string(),
                    contact_channel: None,
                    migration_status: if current { "MIGRATED" } else { "ON_LTS" }.into(),
                    read_count_total: inc,
                    read_count_24h: inc,
                    first_seen_at: now.clone(),
                    last_seen_at: now.clone(),
                    migrated_at: current.then(|| now.clone()),
                    metadata_json: serde_json::json!({}),
                };
                self.state.consumers.push(rec.clone());
                rec
            }
        };
        Ok(rec)
    }

    /// Simplified port of the native `create_channel`; the compat view is created in memory
    /// instead of through LakeSail.
    pub fn create_channel(&mut self, req: CreateChannel) -> Result<ReleaseChannelRecord> {
        let tier = req.channel_tier.trim().to_ascii_uppercase();
        if !CHANNEL_TIERS.contains(&tier.as_str()) {
            return Err(IceAgeError::InvalidInput(format!(
                "invalid channel_tier {:?} (expected one of {CHANNEL_TIERS:?})",
                req.channel_tier
            )));
        }
        let backing = req.backing_mode.trim().to_ascii_lowercase();
        if !BACKING_MODES.contains(&backing.as_str()) {
            return Err(IceAgeError::InvalidInput(format!(
                "invalid backing_mode {:?} (expected one of {BACKING_MODES:?})",
                req.backing_mode
            )));
        }
        let sunset_policy = req.sunset_policy.trim().to_ascii_uppercase();
        if !SUNSET_POLICIES.contains(&sunset_policy.as_str()) {
            return Err(IceAgeError::InvalidInput(format!(
                "invalid sunset_policy {:?} (expected one of {SUNSET_POLICIES:?})",
                req.sunset_policy
            )));
        }
        if req.channel_name.trim().is_empty() {
            return Err(IceAgeError::InvalidInput(
                "channel_name cannot be empty".into(),
            ));
        }
        validate_identifier(&req.logical_asset, true)?;
        validate_identifier(&req.target_fqn, true)?;
        if let Some(sa) = req.sunset_at.as_deref().filter(|s| !s.trim().is_empty()) {
            DateTime::parse_from_rfc3339(sa).map_err(|e| {
                IceAgeError::InvalidInput(format!(
                    "invalid sunset_at RFC3339 timestamp {sa:?}: {e}"
                ))
            })?;
        }
        let mut last_snap: Option<i64> = None;
        if backing == "compat_view" && (req.create_compat_view || req.source_table.is_some()) {
            let source = req
                .source_table
                .clone()
                .unwrap_or_else(|| req.logical_asset.clone());
            validate_identifier(&source, true)?;
            if let Some(t) = self.state.tables.get(&source) {
                last_snap = t.ref_snapshot_id("main");
                self.refresh_compat_view(&req.target_fqn, &source, &req.compat_columns)?;
            }
        } else if backing == "iceberg_branch" {
            let ref_name = req.iceberg_ref.clone().unwrap_or_else(|| "main".into());
            if let Some(t) = self.state.tables.get(&req.target_fqn) {
                last_snap = t
                    .ref_snapshot_id(&ref_name)
                    .or_else(|| t.ref_snapshot_id("main"));
                let missing = ref_name != "main" && !t.refs.contains_key(&ref_name);
                if let (true, Some(m)) = (missing, t.ref_snapshot_id("main")) {
                    self.create_ref(&req.target_fqn, &ref_name, "branch", m)?;
                }
            }
        } else if let Some(t) = self.state.tables.get(&req.target_fqn) {
            last_snap = t.ref_snapshot_id("main");
        }
        let now = self.now_str();
        let existing = self.state.channels.iter().position(|c| {
            c.catalog_id == req.catalog_id
                && c.logical_asset == req.logical_asset
                && c.channel_name == req.channel_name.trim()
        });
        let prev = existing.map(|i| self.state.channels[i].clone());
        let id = match &prev {
            Some(c) => c.id.clone(),
            None => self.new_id(),
        };
        let rec = ReleaseChannelRecord {
            id,
            catalog_id: req.catalog_id,
            logical_asset: req.logical_asset,
            channel_name: req.channel_name.trim().to_string(),
            channel_tier: tier,
            backing_mode: backing,
            target_fqn: req.target_fqn,
            iceberg_ref: req.iceberg_ref.filter(|s| !s.trim().is_empty()),
            schema_version: req.schema_version,
            pinned_bundle_sha256: req.pinned_bundle_sha256.filter(|s| !s.trim().is_empty()),
            migration_id: None,
            auto_backport: req.auto_backport,
            sunset_at: req.sunset_at.filter(|s| !s.trim().is_empty()),
            sunset_policy,
            last_published_snapshot_id: last_snap
                .or_else(|| prev.as_ref().and_then(|e| e.last_published_snapshot_id)),
            last_published_at: last_snap.map(|_| now.clone()),
            created_at: prev
                .as_ref()
                .map(|e| e.created_at.clone())
                .unwrap_or_else(|| now.clone()),
            updated_at: now,
        };
        match existing {
            Some(i) => self.state.channels[i] = rec.clone(),
            None => self.state.channels.push(rec.clone()),
        }
        Ok(rec)
    }
}
