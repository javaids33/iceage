use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use iceage_core::security::validate_identifier;
use iceage_core::{IceAgeError, Result};
use iceage_exec::sail::SailClient;
use iceage_storage::db::{
    ChannelBackportRecord, ChannelReadEventRecord, ReleaseChannelConsumerRecord,
    ReleaseChannelRecord, StateDb,
};
use iceage_storage::iceberg::{
    scan_table, write_arrow_snapshot_with, IcebergField, IcebergRestClient, IcebergSchema,
    RefExpectation, TableIdent, HOLD_PROPERTY,
};
use iceage_storage::routes::StorageRouter;

use crate::alerts::{AlertCategory, AlertEngine, AlertSeverity, NewAlert};

pub const CHANNEL_TIERS: &[&str] = &["LTS", "CURRENT", "CANARY", "DEPRECATED", "RETIRED"];
pub const BACKING_MODES: &[&str] = &["compat_view", "dual_table", "iceberg_branch"];
pub const SUNSET_POLICIES: &[&str] = &["WARN_ONLY", "BLOCK_NEW_CONSUMERS", "HARD_BLOCK"];
pub const CONSUMER_STATUSES: &[&str] = &["ON_LTS", "DUAL_READING", "MIGRATED", "WAIVED"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelView {
    #[serde(flatten)]
    pub channel: ReleaseChannelRecord,
    pub consumers_total: usize,
    pub consumers_on_lts: usize,
    pub consumers_dual_reading: usize,
    pub consumers_migrated: usize,
    pub consumers_waived: usize,
    pub consumer_progress_pct: f64,
    pub traffic_progress_pct: f64,
    pub reads_24h: i64,
    pub reads_total: i64,
    pub days_to_sunset: Option<i64>,
    pub overdue: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_backport: Option<ChannelBackportRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelDetailView {
    pub channel: ChannelView,
    pub consumers: Vec<ReleaseChannelConsumerRecord>,
    pub backports: Vec<ChannelBackportRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateChannelRequest {
    pub catalog_id: String,
    pub logical_asset: String,
    pub channel_name: String,
    #[serde(default = "default_tier")]
    pub channel_tier: String,
    #[serde(default = "default_backing_mode")]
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
    #[serde(default)]
    pub migration_id: Option<String>,
    /// Only acted on when the server runs with `ICEAGE_AUTO_BACKPORT=1` (experimental).
    #[serde(default)]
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
    "LTS".to_string()
}
fn default_backing_mode() -> String {
    "compat_view".to_string()
}
fn default_schema_version() -> String {
    "1.0.0".to_string()
}
fn default_sunset_policy() -> String {
    "WARN_ONLY".to_string()
}
/// Whether this process acts on `auto_backport` at all: `ICEAGE_AUTO_BACKPORT=1`. Off by
/// default (experimental), so upgrading never starts rewriting LTS tables on its own.
pub fn auto_backport_enabled() -> bool {
    auto_backport_enabled_from(std::env::var("ICEAGE_AUTO_BACKPORT").ok().as_deref())
}

/// [`auto_backport_enabled`] for a given value of `ICEAGE_AUTO_BACKPORT`.
pub fn auto_backport_enabled_from(value: Option<&str>) -> bool {
    value.map(str::trim) == Some("1")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddConsumerRequest {
    pub consumer_name: String,
    #[serde(default = "default_consumer_kind")]
    pub consumer_kind: String,
    #[serde(default = "default_owner")]
    pub owner: String,
    #[serde(default)]
    pub contact_channel: Option<String>,
    #[serde(default = "default_migration_status")]
    pub migration_status: String,
    #[serde(default)]
    pub initial_reads: Option<i64>,
    #[serde(default)]
    pub metadata_json: Option<serde_json::Value>,
}

fn default_consumer_kind() -> String {
    "bi_dashboard".to_string()
}
fn default_owner() -> String {
    "analytics".to_string()
}
fn default_migration_status() -> String {
    "ON_LTS".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeartbeatRequest {
    pub consumer_name: String,
    #[serde(default = "default_consumer_kind")]
    pub consumer_kind: String,
    #[serde(default = "default_owner")]
    pub owner: String,
    #[serde(default = "default_query_engine")]
    pub query_engine: String,
    #[serde(default, with = "iceage_storage::db::snapshot_id_str")]
    pub snapshot_id: Option<i64>,
    #[serde(default = "default_rows_scanned")]
    pub rows_scanned: i64,
    #[serde(default = "default_read_increment")]
    pub read_count: i64,
}

fn default_query_engine() -> String {
    "sail".to_string()
}
fn default_rows_scanned() -> i64 {
    0
}
fn default_read_increment() -> i64 {
    1
}

#[derive(Clone)]
pub struct ChannelEngine {
    db: Arc<StateDb>,
}

impl ChannelEngine {
    pub fn new(db: Arc<StateDb>) -> Self {
        Self { db }
    }

    pub fn list_channels(
        &self,
        catalog_id: Option<&str>,
        logical_asset: Option<&str>,
    ) -> Result<Vec<ChannelView>> {
        let rows = self.db.list_release_channels(catalog_id, logical_asset)?;
        let mut out = Vec::with_capacity(rows.len());
        for ch in rows {
            out.push(self.build_channel_view(ch)?);
        }
        Ok(out)
    }

    pub fn get_channel_detail(&self, id_or_name: &str) -> Result<ChannelDetailView> {
        let ch = self.db.get_release_channel(id_or_name)?.ok_or_else(|| {
            IceAgeError::NotFound(format!("release channel {id_or_name} not found"))
        })?;
        let consumers = self.db.list_channel_consumers(&ch.id)?;
        let backports = self.db.list_channel_backports(Some(&ch.id))?;
        let view = self.build_channel_view_with(ch, &consumers, backports.first().cloned());
        Ok(ChannelDetailView {
            channel: view,
            consumers,
            backports,
        })
    }

    fn build_channel_view(&self, ch: ReleaseChannelRecord) -> Result<ChannelView> {
        let consumers = self.db.list_channel_consumers(&ch.id)?;
        let latest_backport = self
            .db
            .list_channel_backports(Some(&ch.id))?
            .into_iter()
            .next();
        Ok(self.build_channel_view_with(ch, &consumers, latest_backport))
    }

    fn build_channel_view_with(
        &self,
        ch: ReleaseChannelRecord,
        consumers: &[ReleaseChannelConsumerRecord],
        latest_backport: Option<ChannelBackportRecord>,
    ) -> ChannelView {
        let consumers_total = consumers.len();
        let consumers_on_lts = consumers
            .iter()
            .filter(|c| c.migration_status == "ON_LTS")
            .count();
        let consumers_dual_reading = consumers
            .iter()
            .filter(|c| c.migration_status == "DUAL_READING")
            .count();
        let consumers_migrated = consumers
            .iter()
            .filter(|c| c.migration_status == "MIGRATED")
            .count();
        let consumers_waived = consumers
            .iter()
            .filter(|c| c.migration_status == "WAIVED")
            .count();

        let consumer_progress_pct = if consumers_total == 0 {
            100.0
        } else {
            let done = (consumers_migrated + consumers_waived) as f64;
            ((done / consumers_total as f64) * 1000.0).round() / 10.0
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

        let now = Utc::now();
        let (days_to_sunset, overdue) = match ch
            .sunset_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        {
            Some(dt) => {
                let target = dt.with_timezone(&Utc);
                let delta = target - now;
                (Some(delta.num_days()), now > target)
            }
            None => (None, false),
        };

        ChannelView {
            channel: ch,
            consumers_total,
            consumers_on_lts,
            consumers_dual_reading,
            consumers_migrated,
            consumers_waived,
            consumer_progress_pct,
            traffic_progress_pct,
            reads_24h,
            reads_total,
            days_to_sunset,
            overdue,
            latest_backport,
        }
    }

    pub async fn create_channel(
        &self,
        rest: &IcebergRestClient,
        sail: Option<&SailClient>,
        req: CreateChannelRequest,
    ) -> Result<ChannelView> {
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
        if let Some(ref sa) = req.sunset_at {
            if !sa.trim().is_empty() {
                DateTime::parse_from_rfc3339(sa).map_err(|e| {
                    IceAgeError::InvalidInput(format!(
                        "invalid sunset_at RFC3339 timestamp {sa:?}: {e}"
                    ))
                })?;
            }
        }

        let mut last_snap_id: Option<i64> = None;

        if backing == "compat_view" && (req.create_compat_view || req.source_table.is_some()) {
            let source_fqn = req.source_table.as_deref().unwrap_or(&req.logical_asset);
            validate_identifier(source_fqn, true)?;
            if let Ok(loaded) = rest.load_table_fqn(source_fqn).await {
                last_snap_id = loaded.metadata.current_snapshot().map(|s| s.snapshot_id);
                let _ = create_or_refresh_compat_view(
                    rest,
                    sail,
                    &req.target_fqn,
                    source_fqn,
                    &req.compat_columns,
                    &req.channel_name,
                )
                .await;
            }
        } else if backing == "iceberg_branch" {
            if let Ok(loaded) = rest.load_table_fqn(&req.target_fqn).await {
                let ref_name = req.iceberg_ref.as_deref().unwrap_or("main");
                if let Some(r) = loaded.metadata.refs.get(ref_name) {
                    last_snap_id = Some(r.snapshot_id);
                } else if ref_name != "main" {
                    if let Ok(committed) = rest.create_branch(&req.target_fqn, ref_name, None).await
                    {
                        last_snap_id = committed.metadata.refs.get(ref_name).map(|r| r.snapshot_id);
                    }
                } else {
                    last_snap_id = loaded.metadata.current_snapshot().map(|s| s.snapshot_id);
                }
            }
        } else if let Ok(loaded) = rest.load_table_fqn(&req.target_fqn).await {
            last_snap_id = loaded.metadata.current_snapshot().map(|s| s.snapshot_id);
        }

        let now = Utc::now().to_rfc3339();
        let existing = self
            .db
            .list_release_channels(Some(&req.catalog_id), Some(&req.logical_asset))?
            .into_iter()
            .find(|c| c.channel_name == req.channel_name.trim());

        let rec = ReleaseChannelRecord {
            id: existing
                .as_ref()
                .map(|c| c.id.clone())
                .unwrap_or_else(StateDb::new_id),
            catalog_id: req.catalog_id,
            logical_asset: req.logical_asset,
            channel_name: req.channel_name.trim().to_string(),
            channel_tier: tier,
            backing_mode: backing,
            target_fqn: req.target_fqn,
            iceberg_ref: req.iceberg_ref.filter(|s| !s.trim().is_empty()),
            schema_version: req.schema_version,
            pinned_bundle_sha256: req.pinned_bundle_sha256.filter(|s| !s.trim().is_empty()),
            migration_id: req.migration_id.filter(|s| !s.trim().is_empty()),
            auto_backport: req.auto_backport,
            sunset_at: req.sunset_at.filter(|s| !s.trim().is_empty()),
            sunset_policy,
            last_published_snapshot_id: last_snap_id
                .or_else(|| existing.as_ref().and_then(|e| e.last_published_snapshot_id)),
            last_published_at: last_snap_id
                .map(|_| now.clone())
                .or_else(|| existing.as_ref().and_then(|e| e.last_published_at.clone())),
            created_at: existing
                .as_ref()
                .map(|e| e.created_at.clone())
                .unwrap_or_else(|| now.clone()),
            updated_at: now,
        };
        self.db.upsert_release_channel(&rec)?;
        self.build_channel_view(rec)
    }

    pub fn add_consumer(
        &self,
        channel_id_or_name: &str,
        req: AddConsumerRequest,
    ) -> Result<ReleaseChannelConsumerRecord> {
        let ch = self
            .db
            .get_release_channel(channel_id_or_name)?
            .ok_or_else(|| {
                IceAgeError::NotFound(format!("release channel {channel_id_or_name} not found"))
            })?;
        let status = req.migration_status.trim().to_ascii_uppercase();
        if !CONSUMER_STATUSES.contains(&status.as_str()) {
            return Err(IceAgeError::InvalidInput(format!(
                "invalid migration_status {:?} (expected one of {CONSUMER_STATUSES:?})",
                req.migration_status
            )));
        }
        if req.consumer_name.trim().is_empty() {
            return Err(IceAgeError::InvalidInput(
                "consumer_name cannot be empty".into(),
            ));
        }

        let existing = self
            .db
            .get_channel_consumer(&ch.id, req.consumer_name.trim())?;
        if existing.is_none()
            && matches!(
                ch.sunset_policy.as_str(),
                "BLOCK_NEW_CONSUMERS" | "HARD_BLOCK"
            )
            && status == "ON_LTS"
        {
            return Err(IceAgeError::Forbidden(format!(
                "channel '{}' has sunset_policy={}, blocking new ON_LTS consumer '{}'",
                ch.channel_name, ch.sunset_policy, req.consumer_name
            )));
        }

        let now = Utc::now().to_rfc3339();
        let reads = req
            .initial_reads
            .unwrap_or_else(|| existing.as_ref().map(|e| e.read_count_total).unwrap_or(0));
        let rec = ReleaseChannelConsumerRecord {
            id: existing
                .as_ref()
                .map(|e| e.id.clone())
                .unwrap_or_else(StateDb::new_id),
            channel_id: ch.id.clone(),
            consumer_name: req.consumer_name.trim().to_string(),
            consumer_kind: req.consumer_kind,
            owner: req.owner,
            contact_channel: req.contact_channel,
            migration_status: status.clone(),
            read_count_total: reads,
            // Ignored by the store: the 24h count comes from server-recorded read buckets.
            read_count_24h: existing.as_ref().map(|e| e.read_count_24h).unwrap_or(0),
            first_seen_at: existing
                .as_ref()
                .map(|e| e.first_seen_at.clone())
                .unwrap_or_else(|| now.clone()),
            last_seen_at: now.clone(),
            migrated_at: if status == "MIGRATED" {
                Some(now)
            } else {
                existing.and_then(|e| e.migrated_at)
            },
            metadata_json: req.metadata_json.unwrap_or_else(|| serde_json::json!({})),
        };
        self.db.upsert_channel_consumer(&rec)?;
        self.sync_linked_migration_reads(&ch)?;
        Ok(rec)
    }

    pub fn record_heartbeat(
        &self,
        channel_id_or_name: &str,
        req: HeartbeatRequest,
    ) -> Result<ReleaseChannelConsumerRecord> {
        let ch = self
            .db
            .get_release_channel(channel_id_or_name)?
            .ok_or_else(|| {
                IceAgeError::NotFound(format!("release channel {channel_id_or_name} not found"))
            })?;
        if ch.channel_tier == "RETIRED" {
            return Err(IceAgeError::Conflict(format!(
                "channel '{}' is RETIRED and no longer accepts heartbeats",
                ch.channel_name
            )));
        }
        let cname = req.consumer_name.trim();
        if cname.is_empty() {
            return Err(IceAgeError::InvalidInput(
                "consumer_name cannot be empty".into(),
            ));
        }

        let existing = self.db.get_channel_consumer(&ch.id, cname)?;

        // Enforce sunset_policy
        if existing.is_none()
            && matches!(
                ch.sunset_policy.as_str(),
                "BLOCK_NEW_CONSUMERS" | "HARD_BLOCK"
            )
        {
            return Err(IceAgeError::Forbidden(format!(
                "channel '{}' has sunset_policy={}, blocking new consumer '{}'",
                ch.channel_name, ch.sunset_policy, cname
            )));
        }
        if ch.sunset_policy == "HARD_BLOCK" {
            if let Some(ref sa) = ch.sunset_at {
                if let Ok(dt) = DateTime::parse_from_rfc3339(sa) {
                    if Utc::now() > dt.with_timezone(&Utc) {
                        return Err(IceAgeError::Forbidden(format!(
                            "channel '{}' passed sunset ({sa}) under HARD_BLOCK policy",
                            ch.channel_name
                        )));
                    }
                }
            }
        }

        let inc = req.read_count.max(1);
        let now = Utc::now().to_rfc3339();
        let rec = match existing {
            Some(mut cur) => {
                cur.read_count_total += inc;
                cur.read_count_24h += inc;
                cur.last_seen_at = now.clone();
                cur
            }
            None => ReleaseChannelConsumerRecord {
                id: StateDb::new_id(),
                channel_id: ch.id.clone(),
                consumer_name: cname.to_string(),
                consumer_kind: req.consumer_kind,
                owner: req.owner,
                contact_channel: None,
                migration_status: if ch.channel_tier == "CURRENT" {
                    "MIGRATED".to_string()
                } else {
                    "ON_LTS".to_string()
                },
                read_count_total: inc,
                read_count_24h: inc,
                first_seen_at: now.clone(),
                last_seen_at: now.clone(),
                migrated_at: if ch.channel_tier == "CURRENT" {
                    Some(now.clone())
                } else {
                    None
                },
                metadata_json: serde_json::json!({}),
            },
        };
        self.db.upsert_channel_consumer(&rec)?;
        self.db
            .record_consumer_reads(&ch.id, &rec.consumer_name, inc)?;
        let mut rec = rec;
        rec.read_count_24h = self
            .db
            .get_channel_consumer(&ch.id, &rec.consumer_name)?
            .map(|c| c.read_count_24h)
            .unwrap_or(inc);

        let ev = ChannelReadEventRecord {
            id: StateDb::new_id(),
            channel_id: ch.id.clone(),
            consumer_id: rec.id.clone(),
            query_engine: req.query_engine,
            snapshot_id: req.snapshot_id.or(ch.last_published_snapshot_id),
            rows_scanned: req.rows_scanned.max(0),
            observed_at: now,
        };
        self.db.insert_channel_read_event(&ev)?;
        self.sync_linked_migration_reads(&ch)?;
        Ok(rec)
    }

    /// Passively observe SQL queries executed via `/sql` and record heartbeats for any
    /// release channel whose `target_fqn` appears in the SQL text.
    pub fn record_passive_sql_read(
        &self,
        catalog_id: &str,
        sql: &str,
        consumer_name: Option<&str>,
        query_engine: &str,
        rows_scanned: i64,
    ) -> usize {
        let Ok(channels) = self.db.list_release_channels(Some(catalog_id), None) else {
            return 0;
        };
        // Only a caller that names itself (X-IceAge-Consumer) is a consumer. Ad-hoc studio
        // queries are not, and must not hold a channel open or lower its migration progress.
        let Some(reader) = consumer_name
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with("studio:"))
        else {
            return 0;
        };
        let lower_sql = sql.to_ascii_lowercase();
        let mut recorded = 0usize;
        for ch in channels {
            if ch.channel_tier == "RETIRED" {
                continue;
            }
            let target_lower = ch.target_fqn.to_ascii_lowercase();
            if lower_sql.contains(&target_lower) {
                let res = self.record_heartbeat(
                    &ch.id,
                    HeartbeatRequest {
                        consumer_name: reader.to_string(),
                        consumer_kind: "sql_client".to_string(),
                        owner: "self-service".to_string(),
                        query_engine: query_engine.to_string(),
                        snapshot_id: ch.last_published_snapshot_id,
                        rows_scanned,
                        read_count: 1,
                    },
                );
                if res.is_ok() {
                    recorded += 1;
                }
            }
        }
        recorded
    }

    pub fn update_consumer_status(
        &self,
        channel_id_or_name: &str,
        consumer_id_or_name: &str,
        new_status: &str,
    ) -> Result<ReleaseChannelConsumerRecord> {
        let ch = self
            .db
            .get_release_channel(channel_id_or_name)?
            .ok_or_else(|| {
                IceAgeError::NotFound(format!("release channel {channel_id_or_name} not found"))
            })?;
        let status = new_status.trim().to_ascii_uppercase();
        if !CONSUMER_STATUSES.contains(&status.as_str()) {
            return Err(IceAgeError::InvalidInput(format!(
                "invalid migration_status {new_status:?} (expected one of {CONSUMER_STATUSES:?})"
            )));
        }
        let mut consumer = self
            .db
            .get_channel_consumer(&ch.id, consumer_id_or_name)?
            .ok_or_else(|| {
                IceAgeError::NotFound(format!(
                    "consumer {consumer_id_or_name:?} not found on channel '{}'",
                    ch.channel_name
                ))
            })?;
        let now = Utc::now().to_rfc3339();
        consumer.migration_status = status.clone();
        consumer.last_seen_at = now.clone();
        if status == "MIGRATED" {
            consumer.migrated_at = Some(now);
        }
        self.db.upsert_channel_consumer(&consumer)?;
        self.sync_linked_migration_reads(&ch)?;
        Ok(consumer)
    }

    fn sync_linked_migration_reads(&self, ch: &ReleaseChannelRecord) -> Result<()> {
        let Some(ref mig_id) = ch.migration_id else {
            return Ok(());
        };
        if let Some(mut mig) = self
            .db
            .list_migrations()?
            .into_iter()
            .find(|m| &m.id == mig_id || &m.name == mig_id)
        {
            let consumers = self.db.list_channel_consumers(&ch.id)?;
            let active_lts_reads: i64 = consumers
                .iter()
                .filter(|c| matches!(c.migration_status.as_str(), "ON_LTS" | "DUAL_READING"))
                .map(|c| c.read_count_total)
                .sum();
            mig.v1_reads_estimate = active_lts_reads;
            mig.updated_at = Utc::now().to_rfc3339();
            self.db.upsert_migration(&mig)?;
        }
        Ok(())
    }

    /// Backport / refresh an LTS channel from its CURRENT channel (or explicit source channel)
    /// and record an auditable `channel_backports` execution entry.
    pub async fn backport_to_lts(
        &self,
        rest: &IcebergRestClient,
        router: &StorageRouter,
        sail: Option<&SailClient>,
        target_channel_id: &str,
        source_channel_id: Option<&str>,
        trigger_kind: &str,
    ) -> Result<ChannelBackportRecord> {
        let mut target = self
            .db
            .get_release_channel(target_channel_id)?
            .ok_or_else(|| {
                IceAgeError::NotFound(format!("release channel {target_channel_id} not found"))
            })?;
        let source = match source_channel_id {
            Some(sid) => self.db.get_release_channel(sid)?.ok_or_else(|| {
                IceAgeError::NotFound(format!("source release channel {sid} not found"))
            })?,
            None => self
                .db
                .list_release_channels(Some(&target.catalog_id), Some(&target.logical_asset))?
                .into_iter()
                .find(|c| c.channel_tier == "CURRENT" && c.id != target.id)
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

        let started_at = Utc::now().to_rfc3339();
        let mut bp = ChannelBackportRecord {
            id: StateDb::new_id(),
            source_channel_id: source.id.clone(),
            target_channel_id: target.id.clone(),
            trigger_kind: trigger_kind.to_string(),
            source_snapshot_id: source.last_published_snapshot_id,
            target_snapshot_id: target.last_published_snapshot_id,
            status: "RUNNING".to_string(),
            error: None,
            started_at: started_at.clone(),
            finished_at: None,
        };
        self.db.upsert_channel_backport(&bp)?;

        let result: Result<(Option<i64>, Option<i64>)> = async {
            let src_loaded = rest.load_table_fqn(&source.target_fqn).await;
            let src_snap = src_loaded
                .as_ref()
                .ok()
                .and_then(|l| {
                    source
                        .iceberg_ref
                        .as_deref()
                        .and_then(|r| l.metadata.refs.get(r).map(|sr| sr.snapshot_id))
                        .or_else(|| l.metadata.current_snapshot().map(|s| s.snapshot_id))
                })
                .or(source.last_published_snapshot_id);

            match target.backing_mode.as_str() {
                "compat_view" => {
                    // Fresh rows from the source, but only the LTS contract's columns: a
                    // dashboard pinned to v1 must not see v2 columns appear in its view.
                    let loaded = src_loaded.as_ref().map_err(|e| {
                        IceAgeError::Iceberg(format!(
                            "cannot load source {} for backport: {e}",
                            source.target_fqn
                        ))
                    })?;
                    let cols = lts_contract_columns(&loaded.metadata, &target).ok_or_else(|| {
                        IceAgeError::InvalidInput(format!(
                            "cannot determine the LTS column contract for {}: no snapshot schema at ref {:?} or last published snapshot",
                            target.target_fqn, target.iceberg_ref
                        ))
                    })?;
                    create_or_refresh_compat_view(
                        rest,
                        sail,
                        &target.target_fqn,
                        &source.target_fqn,
                        &cols,
                        &target.channel_name,
                    )
                    .await?;
                    Ok((src_snap, src_snap))
                }
                "iceberg_branch" => {
                    // Never move the LTS ref onto a snapshot with columns outside the LTS
                    // contract: write a new snapshot on the LTS branch holding the source rows
                    // projected to the contract columns.
                    let ref_name = target.iceberg_ref.as_deref().unwrap_or("lts_v1");
                    let Some(sid) = src_snap else {
                        return Ok((None, target.last_published_snapshot_id));
                    };
                    let src = src_loaded.as_ref().map_err(|e| {
                        IceAgeError::Iceberg(format!(
                            "cannot load source {} for backport: {e}",
                            source.target_fqn
                        ))
                    })?;
                    let tgt_loaded = rest.load_table_fqn(&target.target_fqn).await?;
                    let cols = lts_contract_columns(&tgt_loaded.metadata, &target).ok_or_else(|| {
                        IceAgeError::InvalidInput(format!(
                            "cannot determine the LTS column contract for {}: ref {ref_name:?} has no snapshot schema",
                            target.target_fqn
                        ))
                    })?;
                    let batches =
                        scan_table(router, &src.metadata, Some(&sid.to_string()), None).await?;
                    let projected = project_columns(&batches, &cols, &source.target_fqn)?;
                    let bridge = iceage_exec::sail::CatalogBridge {
                        catalog_id: &target.catalog_id,
                        rest,
                        router,
                        sail,
                    };
                    let mut props = BTreeMap::new();
                    props.insert("iceage.backport-source-snapshot".to_string(), sid.to_string());
                    props.insert("iceage.channel".to_string(), target.channel_name.clone());
                    let new_snap = bridge
                        .write_arrow_to_branch(&target.target_fqn, Some(ref_name), &projected, props)
                        .await?;
                    Ok((src_snap, Some(new_snap)))
                }
                "dual_table" => {
                    if let Ok(ref loaded) = src_loaded {
                        // The v1 table's own schema is the LTS contract: write only its columns,
                        // so v2 columns are never added to the v1 table.
                        let tgt = rest.load_table_fqn(&target.target_fqn).await?;
                        let cols: Vec<String> = tgt
                            .metadata
                            .current_schema()
                            .map(|s| s.fields.iter().map(|f| f.name.clone()).collect())
                            .filter(|c: &Vec<String>| !c.is_empty())
                            .ok_or_else(|| {
                                IceAgeError::InvalidInput(format!(
                                    "LTS table {} has no columns to backport into; backport refused",
                                    target.target_fqn
                                ))
                            })?;
                        let batches = scan_table(router, &loaded.metadata, None, None).await?;
                        if !batches.is_empty() {
                            let projected = project_columns(&batches, &cols, &source.target_fqn)?;
                            let mut props = BTreeMap::new();
                            if let Some(sid) = src_snap {
                                props.insert(
                                    "iceage.backport-source-snapshot".to_string(),
                                    sid.to_string(),
                                );
                            }
                            props.insert("iceage.channel".to_string(), target.channel_name.clone());
                            let new_snap = write_arrow_snapshot_with(
                                rest,
                                router,
                                &target.target_fqn,
                                Some("main"),
                                &projected,
                                props,
                                RefExpectation::Exactly(
                                    tgt.metadata.refs.get("main").map(|r| r.snapshot_id),
                                ),
                            )
                            .await?;
                            return Ok((src_snap, Some(new_snap)));
                        }
                    }
                    Ok((src_snap, target.last_published_snapshot_id))
                }
                _ => Ok((src_snap, target.last_published_snapshot_id)),
            }
        }
        .await;

        let finished_at = Utc::now().to_rfc3339();
        match result {
            Ok((src_snap, tgt_snap)) => {
                bp.source_snapshot_id = src_snap;
                bp.target_snapshot_id = tgt_snap;
                bp.status = "SUCCEEDED".to_string();
                bp.finished_at = Some(finished_at.clone());
                self.db.upsert_channel_backport(&bp)?;

                target.last_published_snapshot_id = tgt_snap.or(target.last_published_snapshot_id);
                target.last_published_at = Some(finished_at.clone());
                target.updated_at = finished_at;
                self.db.upsert_release_channel(&target)?;
                Ok(bp)
            }
            Err(e) => {
                bp.status = "FAILED".to_string();
                bp.error = Some(e.to_string());
                bp.finished_at = Some(finished_at);
                self.db.upsert_channel_backport(&bp)?;
                Err(e)
            }
        }
    }

    /// Experimental: run `backport_to_lts` for every LTS channel with `auto_backport` whose
    /// CURRENT channel (same catalog and logical asset) publishes one of `merged_targets`.
    /// Callers invoke it after a merge to `main` (PR, scheduled build, downstream rebuild) only
    /// when [`auto_backport_enabled`] is true.
    ///
    /// A channel is skipped while its LTS or source table has `table-code.hold=true`, and while
    /// its job (`backport:<channel id>`) is in backoff after failures. Each attempt, skip
    /// included, appends a `channel.auto_backport` audit event by `actor`; each backport is a
    /// `channel_backports` row with trigger `auto:<trigger>`. A failure raises one alert per
    /// failure streak and starts backoff; the next success raises one recovery alert.
    #[allow(clippy::too_many_arguments)]
    pub async fn auto_backport_after_merge(
        &self,
        rest: &IcebergRestClient,
        router: &StorageRouter,
        sail: Option<&SailClient>,
        alerts: &AlertEngine,
        catalog_id: &str,
        merged_targets: &[String],
        trigger: &str,
        actor: &str,
    ) -> Vec<std::result::Result<ChannelBackportRecord, String>> {
        let Ok(channels) = self.db.list_release_channels(Some(catalog_id), None) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for lts in channels
            .iter()
            .filter(|c| c.channel_tier == "LTS" && c.auto_backport)
        {
            let Some(current) = channels.iter().find(|c| {
                c.channel_tier == "CURRENT"
                    && c.logical_asset == lts.logical_asset
                    && c.id != lts.id
            }) else {
                continue;
            };
            if !merged_targets.contains(&current.target_fqn) {
                continue;
            }
            let job = format!("backport:{}", lts.id);
            let kind = format!("auto:{trigger}");
            let audit = |outcome: &str, status: i64, details: serde_json::Value| {
                if let Err(e) = self
                    .db
                    .append_audit_event(iceage_core::audit::NewAuditEvent {
                        actor: actor.to_string(),
                        actor_role: "system".to_string(),
                        auth_method: "internal".to_string(),
                        action: "channel.auto_backport".to_string(),
                        resource_type: "release_channel".to_string(),
                        resource_id: Some(lts.id.clone()),
                        catalog_id: Some(catalog_id.to_string()),
                        outcome: outcome.to_string(),
                        status_code: status,
                        details_json: details,
                    })
                {
                    tracing::warn!("failed appending audit event: {e}");
                }
            };
            let base_details = serde_json::json!({
                "channel": lts.channel_name,
                "lts_table": lts.target_fqn,
                "source_table": current.target_fqn,
                "trigger": kind,
            });
            if let Some(streak) = crate::job_state::in_backoff(&self.db, &job, Utc::now()) {
                let msg = format!(
                    "{}: skipped, waiting out backoff after {} failures (next attempt {})",
                    lts.channel_name, streak.failures, streak.next_attempt_at
                );
                audit("SKIPPED", 429, {
                    let mut d = base_details.clone();
                    d["reason"] = serde_json::json!(msg);
                    d
                });
                out.push(Err(msg));
                continue;
            }
            let mut held = None;
            for t in [&lts.target_fqn, &current.target_fqn] {
                // A compat_view LTS target is a view, not a table: no hold to read.
                if let Ok(l) = rest.load_table_fqn(t).await {
                    if l.metadata.properties.get(HOLD_PROPERTY).map(String::as_str) == Some("true")
                    {
                        held = Some(t.clone());
                        break;
                    }
                }
            }
            if let Some(t) = held {
                let msg = format!(
                    "{}: skipped, {t} has {HOLD_PROPERTY}=true",
                    lts.channel_name
                );
                audit("SKIPPED", 423, {
                    let mut d = base_details.clone();
                    d["reason"] = serde_json::json!(msg);
                    d
                });
                out.push(Err(msg));
                continue;
            }
            match self
                .backport_to_lts(rest, router, sail, &lts.id, Some(&current.id), &kind)
                .await
            {
                Ok(bp) => {
                    audit("SUCCESS", 200, {
                        let mut d = base_details.clone();
                        d["backport_id"] = serde_json::json!(bp.id);
                        d["target_snapshot_id"] =
                            serde_json::json!(bp.target_snapshot_id.map(|s| s.to_string()));
                        d
                    });
                    crate::job_state::record_success(&self.db, alerts, &job, |streak| NewAlert {
                        severity: AlertSeverity::Info,
                        category: AlertCategory::Migration,
                        catalog_id: Some(catalog_id.to_string()),
                        asset_fqn: Some(lts.target_fqn.clone()),
                        title: format!(
                            "Auto-backport to LTS channel '{}' recovered",
                            lts.channel_name
                        ),
                        message: format!(
                            "Backport succeeded after {} failed attempt(s)",
                            streak.failures
                        ),
                        details_json: serde_json::json!({ "channel_id": lts.id, "backport_id": bp.id }),
                    });
                    out.push(Ok(bp));
                }
                Err(e) => {
                    let msg = iceage_core::security::redact_secrets(&e.to_string());
                    audit("FAILED", 500, {
                        let mut d = base_details.clone();
                        d["error"] = serde_json::json!(msg);
                        d
                    });
                    crate::job_state::record_failure(
                        &self.db,
                        alerts,
                        &job,
                        Utc::now(),
                        &msg,
                        true,
                        |_| NewAlert {
                            severity: AlertSeverity::Warning,
                            category: AlertCategory::Migration,
                            catalog_id: Some(catalog_id.to_string()),
                            asset_fqn: Some(lts.target_fqn.clone()),
                            title: format!(
                                "Auto-backport to LTS channel '{}' failed",
                                lts.channel_name
                            ),
                            message: msg.clone(),
                            details_json: serde_json::json!({
                                "channel_id": lts.id,
                                "source_channel_id": current.id,
                                "trigger": kind,
                            }),
                        },
                    );
                    tracing::warn!(channel = %lts.channel_name, "auto-backport failed: {msg}");
                    out.push(Err(format!("{}: {msg}", lts.channel_name)));
                }
            }
        }
        out
    }

    pub fn promote_channel(
        &self,
        channel_id_or_name: &str,
        new_tier: Option<&str>,
        new_schema_version: Option<&str>,
    ) -> Result<ChannelView> {
        let mut ch = self
            .db
            .get_release_channel(channel_id_or_name)?
            .ok_or_else(|| {
                IceAgeError::NotFound(format!("release channel {channel_id_or_name} not found"))
            })?;
        let target_tier = match new_tier {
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
                "CANARY" => "CURRENT".to_string(),
                "CURRENT" => "LTS".to_string(),
                "LTS" => "DEPRECATED".to_string(),
                other => other.to_string(),
            },
        };

        let now = Utc::now().to_rfc3339();
        if target_tier == "CURRENT" {
            // Demote any existing CURRENT channel for the same logical_asset to LTS
            for mut sibling in self
                .db
                .list_release_channels(Some(&ch.catalog_id), Some(&ch.logical_asset))?
            {
                if sibling.id != ch.id && sibling.channel_tier == "CURRENT" {
                    sibling.channel_tier = "LTS".to_string();
                    sibling.updated_at = now.clone();
                    self.db.upsert_release_channel(&sibling)?;
                }
            }
        }

        ch.channel_tier = target_tier;
        if let Some(sv) = new_schema_version.filter(|s| !s.trim().is_empty()) {
            ch.schema_version = sv.trim().to_string();
        }
        ch.updated_at = now;
        self.db.upsert_release_channel(&ch)?;
        self.build_channel_view(ch)
    }

    pub async fn retire_channel(
        &self,
        rest: &IcebergRestClient,
        sail: Option<&SailClient>,
        alerts: &AlertEngine,
        channel_id_or_name: &str,
        force: bool,
    ) -> Result<ChannelView> {
        let mut ch = self
            .db
            .get_release_channel(channel_id_or_name)?
            .ok_or_else(|| {
                IceAgeError::NotFound(format!("release channel {channel_id_or_name} not found"))
            })?;
        let consumers = self.db.list_channel_consumers(&ch.id)?;
        let active_lts: Vec<&ReleaseChannelConsumerRecord> = consumers
            .iter()
            .filter(|c| matches!(c.migration_status.as_str(), "ON_LTS" | "DUAL_READING"))
            .collect();
        if !active_lts.is_empty() && !force {
            let names: Vec<&str> = active_lts
                .iter()
                .map(|c| c.consumer_name.as_str())
                .collect();
            return Err(IceAgeError::Conflict(format!(
                "cannot retire channel '{}' while {} active reader(s) remain ON_LTS/DUAL_READING ({}); migrate them or pass force=true",
                ch.channel_name,
                active_lts.len(),
                names.join(", ")
            )));
        }

        if ch.backing_mode == "compat_view" {
            if let Some(s) = sail {
                let _ = s
                    .sql_exec(&format!("DROP VIEW IF EXISTS {}", ch.target_fqn))
                    .await;
            }
            if let Ok((ns, vname)) = TableIdent::parse(&ch.target_fqn) {
                let _ = rest.drop_view(&ns, &vname).await;
            }
        }

        ch.channel_tier = "RETIRED".to_string();
        ch.auto_backport = false;
        ch.updated_at = Utc::now().to_rfc3339();
        self.db.upsert_release_channel(&ch)?;

        let _ = alerts.emit(NewAlert {
            severity: AlertSeverity::Info,
            category: AlertCategory::Migration,
            catalog_id: Some(ch.catalog_id.clone()),
            asset_fqn: Some(ch.logical_asset.clone()),
            title: format!("Release channel '{}' retired", ch.channel_name),
            message: format!(
                "Channel '{}' ({}) on {} retired (force={force})",
                ch.channel_name, ch.target_fqn, ch.logical_asset
            ),
            details_json: serde_json::json!({
                "channel_id": ch.id,
                "target_fqn": ch.target_fqn,
                "force": force,
            }),
        });

        self.build_channel_view(ch)
    }
}

/// Keep only `cols` (in that order). Fails if a contract column is missing from the source.
fn project_columns(
    batches: &[arrow::record_batch::RecordBatch],
    cols: &[String],
    source: &str,
) -> Result<Vec<arrow::record_batch::RecordBatch>> {
    let mut out = Vec::with_capacity(batches.len());
    for b in batches {
        let mut fields = Vec::with_capacity(cols.len());
        let mut arrays = Vec::with_capacity(cols.len());
        for c in cols {
            let idx = b.schema().index_of(c).map_err(|_| {
                IceAgeError::InvalidInput(format!(
                    "LTS contract column {c:?} no longer exists in {source}; backport refused"
                ))
            })?;
            fields.push(b.schema().field(idx).clone());
            arrays.push(b.column(idx).clone());
        }
        let schema = std::sync::Arc::new(arrow::datatypes::Schema::new(fields));
        out.push(
            arrow::record_batch::RecordBatch::try_new(schema, arrays)
                .map_err(|e| IceAgeError::Execution(format!("projecting LTS columns: {e}")))?,
        );
    }
    Ok(out)
}

/// The columns an LTS channel promised its consumers: the schema of the snapshot its pinned
/// Iceberg ref (e.g. `lts_v1`) points at on the source table, else of its last published
/// snapshot. `None` if neither carries a schema id, so callers fail instead of guessing.
fn lts_contract_columns(
    metadata: &iceage_storage::iceberg::TableMetadata,
    channel: &ReleaseChannelRecord,
) -> Option<Vec<String>> {
    let pinned = channel
        .iceberg_ref
        .as_deref()
        .and_then(|r| metadata.refs.get(r))
        .map(|r| r.snapshot_id)
        .or(channel.last_published_snapshot_id)?;
    let schema_id = metadata.snapshot_by_id(pinned)?.schema_id?;
    let schema = metadata.schemas.iter().find(|s| s.schema_id == schema_id)?;
    Some(schema.fields.iter().map(|f| f.name.clone()).collect())
}

async fn create_or_refresh_compat_view(
    rest: &IcebergRestClient,
    sail: Option<&SailClient>,
    view_fqn: &str,
    source_table: &str,
    explicit_cols: &[String],
    channel_name: &str,
) -> Result<()> {
    let loaded = rest.load_table_fqn(source_table).await?;
    let schema = loaded
        .metadata
        .current_schema()
        .ok_or_else(|| IceAgeError::Iceberg(format!("table {source_table} has no schema")))?;
    let col_map: BTreeMap<&str, &IcebergField> =
        schema.fields.iter().map(|f| (f.name.as_str(), f)).collect();

    let (proj_cols, view_schema) = if !explicit_cols.is_empty() {
        let mut fields = Vec::with_capacity(explicit_cols.len());
        for (i, c) in explicit_cols.iter().enumerate() {
            validate_identifier(c, false)?;
            let ftype = col_map
                .get(c.as_str())
                .map(|f| f.field_type.clone())
                .unwrap_or_else(|| serde_json::json!("string"));
            fields.push(IcebergField {
                id: (i + 1) as i32,
                name: c.clone(),
                required: false,
                field_type: ftype,
                doc: None,
            });
        }
        (
            explicit_cols.to_vec(),
            IcebergSchema {
                schema_type: "struct".into(),
                schema_id: 0,
                fields,
            },
        )
    } else {
        let cols: Vec<String> = schema.fields.iter().map(|f| f.name.clone()).collect();
        (cols, schema.clone())
    };

    let col_list = proj_cols
        .iter()
        .map(|c| format!("`{c}`"))
        .collect::<Vec<_>>()
        .join(", ");
    let view_sql = format!("SELECT {col_list} FROM {source_table}");

    let mut sail_ok = false;
    if let Some(s) = sail {
        if s.sql_exec(&format!("CREATE OR REPLACE VIEW {view_fqn} AS {view_sql}"))
            .await
            .is_ok()
        {
            sail_ok = true;
        }
    }

    let (view_ns, view_name) = TableIdent::parse(view_fqn)?;
    let view_body = serde_json::json!({
        "name": view_name,
        "schema": view_schema,
        "view-version": {
            "version-id": 1,
            "timestamp-ms": Utc::now().timestamp_millis(),
            "schema-id": view_schema.schema_id,
            "summary": { "engine-name": "iceage" },
            "representations": [{
                "type": "sql",
                "sql": view_sql,
                "dialect": "spark"
            }],
            "default-namespace": view_ns.split('.').collect::<Vec<_>>(),
        },
        "properties": {
            "iceage.channel": channel_name,
            "iceage.source_table": source_table,
        }
    });
    if let Err(e) = rest.create_view(&view_ns, &view_body).await {
        if !sail_ok {
            return Err(e);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::array::{Float64Array, Int64Array, StringArray};
    use arrow::datatypes::{DataType, Field, Schema as ArrowSchema};
    use arrow::record_batch::RecordBatch;
    use iceage_storage::db::MigrationRecord;
    use iceage_storage::iceberg::write_arrow_snapshot;
    use object_store::memory::InMemory;

    #[tokio::test]
    async fn lts_channel_lifecycle_progress_sunset_policy_and_backport() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone());
        let engine = ChannelEngine::new(db.clone());
        let (rest_url, _st) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        // Seed mart.orders_revenue table
        let schema = Arc::new(ArrowSchema::new(vec![
            Field::new("day", DataType::Utf8, false),
            Field::new("orders", DataType::Int64, false),
            Field::new("revenue", DataType::Float64, false),
        ]));
        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(StringArray::from(vec!["2026-12-20"])),
                Arc::new(Int64Array::from(vec![100])),
                Arc::new(Float64Array::from(vec![12500.0])),
            ],
        )
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "mart.orders_revenue",
            Some("main"),
            &[batch],
            BTreeMap::new(),
        )
        .await
        .unwrap();

        // Seed linked migration
        let now = Utc::now().to_rfc3339();
        let mig = MigrationRecord {
            id: "mig-1".into(),
            name: "orders-v1-v2".into(),
            catalog_id: "site-b".into(),
            v1_table: "mart.orders_revenue_v1_lts".into(),
            v2_table: "mart.orders_revenue".into(),
            compat_view: Some("mart.orders_revenue_v1_lts".into()),
            mode: "compat_view".into(),
            status: "ACTIVE".into(),
            sunset_at: Some("2027-06-01T00:00:00Z".into()),
            v1_reads_estimate: 0,
            notes: None,
            created_at: now.clone(),
            updated_at: now,
        };
        db.upsert_migration(&mig).unwrap();

        let lts = engine
            .create_channel(
                &rest,
                None,
                CreateChannelRequest {
                    catalog_id: "site-b".into(),
                    logical_asset: "mart.orders_revenue".into(),
                    channel_name: "v1-lts".into(),
                    channel_tier: "LTS".into(),
                    backing_mode: "compat_view".into(),
                    target_fqn: "mart.orders_revenue_v1_lts".into(),
                    source_table: Some("mart.orders_revenue".into()),
                    iceberg_ref: Some("lts_v1".into()),
                    schema_version: "1.0.0".into(),
                    pinned_bundle_sha256: None,
                    migration_id: Some("mig-1".into()),
                    auto_backport: true,
                    sunset_at: Some("2027-06-01T00:00:00Z".into()),
                    sunset_policy: "WARN_ONLY".into(),
                    compat_columns: vec!["day".into(), "orders".into(), "revenue".into()],
                    create_compat_view: true,
                },
            )
            .await
            .unwrap();
        assert_eq!(lts.channel.channel_tier, "LTS");

        // Add 2 consumers and record heartbeats
        let c1 = engine
            .add_consumer(
                &lts.channel.id,
                AddConsumerRequest {
                    consumer_name: "looker:cfo_daily".into(),
                    consumer_kind: "bi_dashboard".into(),
                    owner: "finance".into(),
                    contact_channel: Some("#fin-bi".into()),
                    migration_status: "ON_LTS".into(),
                    initial_reads: Some(100),
                    metadata_json: None,
                },
            )
            .unwrap();
        let c2 = engine
            .add_consumer(
                &lts.channel.id,
                AddConsumerRequest {
                    consumer_name: "dbt:close_mart".into(),
                    consumer_kind: "dbt_model".into(),
                    owner: "analytics".into(),
                    contact_channel: None,
                    migration_status: "MIGRATED".into(),
                    initial_reads: Some(100),
                    metadata_json: None,
                },
            )
            .unwrap();
        assert_eq!(c2.migration_status, "MIGRATED");

        // Heartbeat increments reads & updates linked migration.v1_reads_estimate
        let hb = engine
            .record_heartbeat(
                &lts.channel.id,
                HeartbeatRequest {
                    consumer_name: "looker:cfo_daily".into(),
                    consumer_kind: "bi_dashboard".into(),
                    owner: "finance".into(),
                    query_engine: "sail".into(),
                    snapshot_id: None,
                    rows_scanned: 500,
                    read_count: 25,
                },
            )
            .unwrap();
        assert_eq!(hb.read_count_total, 125);
        let updated_mig = db
            .list_migrations()
            .unwrap()
            .into_iter()
            .find(|m| m.id == "mig-1")
            .unwrap();
        assert_eq!(updated_mig.v1_reads_estimate, 125);

        let detail = engine.get_channel_detail(&lts.channel.id).unwrap();
        assert_eq!(detail.channel.consumers_total, 2);
        assert_eq!(detail.channel.consumers_on_lts, 1);
        assert_eq!(detail.channel.consumers_migrated, 1);
        assert!((detail.channel.consumer_progress_pct - 50.0).abs() < 0.1);

        // Retiring with active ON_LTS consumer is blocked unless force=true
        assert!(engine
            .retire_channel(&rest, None, &alerts, &lts.channel.id, false)
            .await
            .is_err());

        // Switch sunset_policy to BLOCK_NEW_CONSUMERS -> new consumer rejected!
        let mut ch_rec = db.get_release_channel(&lts.channel.id).unwrap().unwrap();
        ch_rec.sunset_policy = "BLOCK_NEW_CONSUMERS".into();
        db.upsert_release_channel(&ch_rec).unwrap();
        assert!(engine
            .record_heartbeat(
                &lts.channel.id,
                HeartbeatRequest {
                    consumer_name: "new_rogue_dashboard".into(),
                    consumer_kind: "bi_dashboard".into(),
                    owner: "unknown".into(),
                    query_engine: "sail".into(),
                    snapshot_id: None,
                    rows_scanned: 10,
                    read_count: 1,
                },
            )
            .is_err());

        // No CURRENT channel exists for this asset, so there is nothing to backport from:
        // this must be an error, not a silent SUCCEEDED.
        assert!(engine
            .backport_to_lts(&rest, &router, None, &lts.channel.id, None, "manual")
            .await
            .is_err());

        // Mark remaining consumer migrated -> retire succeeds without force!
        engine
            .update_consumer_status(&lts.channel.id, &c1.id, "MIGRATED")
            .unwrap();
        let retired = engine
            .retire_channel(&rest, None, &alerts, &lts.channel.id, false)
            .await
            .unwrap();
        assert_eq!(retired.channel.channel_tier, "RETIRED");
    }

    fn revenue_batch(days: &[&str], with_avg: bool) -> RecordBatch {
        let mut fields = vec![
            Field::new("day", DataType::Utf8, false),
            Field::new("orders", DataType::Int64, false),
            Field::new("revenue", DataType::Float64, false),
        ];
        let n = days.len();
        let mut cols: Vec<arrow::array::ArrayRef> = vec![
            Arc::new(StringArray::from(days.to_vec())),
            Arc::new(Int64Array::from(vec![10; n])),
            Arc::new(Float64Array::from(vec![100.0; n])),
        ];
        if with_avg {
            fields.push(Field::new("avg_order_value", DataType::Float64, true));
            cols.push(Arc::new(Float64Array::from(vec![10.0; n])));
        }
        RecordBatch::try_new(Arc::new(ArrowSchema::new(fields)), cols).unwrap()
    }

    /// Backporting onto an `iceberg_branch` LTS channel must keep the LTS ref on the v1 column
    /// contract: it writes a new snapshot with the source rows projected to the v1 columns,
    /// instead of moving the ref onto the v2 snapshot.
    #[tokio::test]
    async fn iceberg_branch_backport_keeps_lts_ref_on_v1_columns() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let engine = ChannelEngine::new(db.clone());
        let (rest_url, _st) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);
        let fqn = "mart.rev";

        let v1 = write_arrow_snapshot(
            &rest,
            &router,
            fqn,
            Some("main"),
            &[revenue_batch(&["d1"], false)],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let channel = |name: &str, tier: &str, r: &str| CreateChannelRequest {
            catalog_id: "site-b".into(),
            logical_asset: fqn.into(),
            channel_name: name.into(),
            channel_tier: tier.into(),
            backing_mode: "iceberg_branch".into(),
            target_fqn: fqn.into(),
            source_table: Some(fqn.into()),
            iceberg_ref: Some(r.into()),
            schema_version: "1.0.0".into(),
            pinned_bundle_sha256: None,
            migration_id: None,
            auto_backport: false,
            sunset_at: None,
            sunset_policy: "WARN_ONLY".into(),
            compat_columns: vec![],
            create_compat_view: false,
        };
        let lts = engine
            .create_channel(&rest, None, channel("v1-lts", "LTS", "lts_v1"))
            .await
            .unwrap();
        assert_eq!(lts.channel.last_published_snapshot_id, Some(v1));

        // main moves to v2: one more day and a new column.
        let v2 = write_arrow_snapshot(
            &rest,
            &router,
            fqn,
            Some("main"),
            &[revenue_batch(&["d1", "d2"], true)],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let current = engine
            .create_channel(&rest, None, channel("v2", "CURRENT", "main"))
            .await
            .unwrap();

        let bp = engine
            .backport_to_lts(
                &rest,
                &router,
                None,
                &lts.channel.id,
                Some(&current.channel.id),
                "manual",
            )
            .await
            .unwrap();
        assert_eq!(bp.status, "SUCCEEDED");
        assert_eq!(bp.source_snapshot_id, Some(v2));

        let t = rest.load_table_fqn(fqn).await.unwrap().metadata;
        let lts_snap = t.refs["lts_v1"].snapshot_id;
        assert_ne!(
            lts_snap, v2,
            "the LTS ref must not move onto the v2 snapshot"
        );
        assert_eq!(bp.target_snapshot_id, Some(lts_snap));
        let cols: Vec<String> = t
            .snapshot_schema(lts_snap)
            .unwrap()
            .fields
            .iter()
            .map(|f| f.name.clone())
            .collect();
        assert_eq!(cols, vec!["day", "orders", "revenue"]);
        let snap = t.snapshot_by_id(lts_snap).unwrap();
        assert_eq!(
            snap.summary
                .additional_properties
                .get("iceage.backport-source-snapshot"),
            Some(&v2.to_string())
        );
        let rows: usize = scan_table(&router, &t, Some(&lts_snap.to_string()), None)
            .await
            .unwrap()
            .iter()
            .map(|b| b.num_rows())
            .sum();
        assert_eq!(rows, 2, "LTS gets the fresh rows");
        // main and the table's current schema are still v2.
        assert_eq!(t.current_snapshot().unwrap().snapshot_id, v2);
        assert_eq!(t.current_schema().unwrap().fields.len(), 4);
    }

    #[tokio::test]
    async fn ad_hoc_sql_reads_do_not_register_lts_consumers() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let engine = ChannelEngine::new(db.clone());
        let (rest_url, _st) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);
        write_arrow_snapshot(
            &rest,
            &router,
            "mart.rev",
            Some("main"),
            &[revenue_batch(&["d1"], false)],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let lts = engine
            .create_channel(
                &rest,
                None,
                CreateChannelRequest {
                    catalog_id: "site-b".into(),
                    logical_asset: "mart.rev".into(),
                    channel_name: "v1-lts".into(),
                    channel_tier: "LTS".into(),
                    backing_mode: "iceberg_branch".into(),
                    target_fqn: "mart.rev".into(),
                    source_table: None,
                    iceberg_ref: Some("lts_v1".into()),
                    schema_version: "1.0.0".into(),
                    pinned_bundle_sha256: None,
                    migration_id: None,
                    auto_backport: false,
                    sunset_at: None,
                    sunset_policy: "WARN_ONLY".into(),
                    compat_columns: vec![],
                    create_compat_view: false,
                },
            )
            .await
            .unwrap();
        let sql = "SELECT * FROM mart.rev";
        assert_eq!(
            engine.record_passive_sql_read("site-b", sql, None, "sail", 1),
            0
        );
        assert_eq!(
            engine.record_passive_sql_read("site-b", sql, Some("studio:sql-preview"), "sail", 1),
            0
        );
        let detail = engine.get_channel_detail(&lts.channel.id).unwrap();
        assert_eq!(
            detail.channel.consumers_total, 0,
            "ad-hoc reads are not consumers"
        );

        assert_eq!(
            engine.record_passive_sql_read("site-b", sql, Some("looker:cfo_daily"), "sail", 1),
            1
        );
        let detail = engine.get_channel_detail(&lts.channel.id).unwrap();
        assert_eq!(
            detail.channel.consumers_total, 1,
            "a named reader is recorded"
        );
    }

    /// auto_backport: after a merge to main, LTS channels with `auto_backport` are refreshed;
    /// channels without it, or on other tables, are not.
    #[tokio::test]
    async fn auto_backport_runs_after_a_merge_for_flagged_channels_only() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let engine = ChannelEngine::new(db.clone());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let (rest_url, _st) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let fqn = "mart.rev";
        write_arrow_snapshot(
            &rest,
            &router,
            fqn,
            Some("main"),
            &[revenue_batch(&["d1"], false)],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let channel = |name: &str, tier: &str, r: &str, auto: bool| CreateChannelRequest {
            catalog_id: "site-b".into(),
            logical_asset: fqn.into(),
            channel_name: name.into(),
            channel_tier: tier.into(),
            backing_mode: "iceberg_branch".into(),
            target_fqn: fqn.into(),
            source_table: Some(fqn.into()),
            iceberg_ref: Some(r.into()),
            schema_version: "1.0.0".into(),
            pinned_bundle_sha256: None,
            migration_id: None,
            auto_backport: auto,
            sunset_at: None,
            sunset_policy: "WARN_ONLY".into(),
            compat_columns: vec![],
            create_compat_view: false,
        };
        let auto = engine
            .create_channel(&rest, None, channel("v1-lts", "LTS", "lts_v1", true))
            .await
            .unwrap();
        let manual = engine
            .create_channel(&rest, None, channel("v0-lts", "LTS", "lts_v0", false))
            .await
            .unwrap();
        engine
            .create_channel(&rest, None, channel("v1", "CURRENT", "main", false))
            .await
            .unwrap();
        let lts_before =
            rest.load_table_fqn(fqn).await.unwrap().metadata.refs["lts_v1"].snapshot_id;

        // A merge moves main.
        let merged = write_arrow_snapshot(
            &rest,
            &router,
            fqn,
            Some("main"),
            &[revenue_batch(&["d1", "d2"], false)],
            BTreeMap::new(),
        )
        .await
        .unwrap();

        // A merge on another table does nothing.
        let none = engine
            .auto_backport_after_merge(
                &rest,
                &router,
                None,
                &alerts,
                "site-b",
                &["mart.other".into()],
                "pr",
                "pr-merge:#1",
            )
            .await;
        assert!(none.is_empty());

        let res = engine
            .auto_backport_after_merge(
                &rest,
                &router,
                None,
                &alerts,
                "site-b",
                &[fqn.into()],
                "scheduled",
                "scheduler",
            )
            .await;
        assert_eq!(res.len(), 1, "{res:?}");
        let bp = res[0].as_ref().unwrap();
        assert_eq!(bp.status, "SUCCEEDED");
        assert_eq!(bp.trigger_kind, "auto:scheduled");
        assert_eq!(bp.target_channel_id, auto.channel.id);
        assert_eq!(bp.source_snapshot_id, Some(merged));
        let t = rest.load_table_fqn(fqn).await.unwrap().metadata;
        assert_ne!(
            t.refs["lts_v1"].snapshot_id, lts_before,
            "LTS ref refreshed"
        );
        assert!(db
            .list_channel_backports(Some(&manual.channel.id))
            .unwrap()
            .is_empty());
        let audited = db
            .list_audit_events(10, None, Some("channel.auto_backport"), None)
            .unwrap();
        assert_eq!(audited.len(), 1);
        assert_eq!(audited[0].actor, "scheduler");
        assert_eq!(audited[0].outcome, "SUCCESS");

        // A held source (or LTS) table is skipped, and the skip is audited.
        let mut hold = BTreeMap::new();
        hold.insert(HOLD_PROPERTY.to_string(), "true".to_string());
        rest.set_properties(fqn, hold).await.unwrap();
        let lts_now = rest.load_table_fqn(fqn).await.unwrap().metadata.refs["lts_v1"].snapshot_id;
        let res = engine
            .auto_backport_after_merge(
                &rest,
                &router,
                None,
                &alerts,
                "site-b",
                &[fqn.into()],
                "scheduled",
                "scheduler",
            )
            .await;
        assert!(
            res[0]
                .as_ref()
                .unwrap_err()
                .contains("table-code.hold=true"),
            "{res:?}"
        );
        let t = rest.load_table_fqn(fqn).await.unwrap().metadata;
        assert_eq!(t.refs["lts_v1"].snapshot_id, lts_now, "held: LTS untouched");
        let audited = db
            .list_audit_events(10, None, Some("channel.auto_backport"), None)
            .unwrap();
        assert!(audited.iter().any(|e| e.outcome == "SKIPPED"));
    }

    /// H1: a dual_table backport writes only the v1 table's own columns into it.
    #[tokio::test]
    async fn dual_table_backport_projects_rows_to_the_v1_table_columns() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let engine = ChannelEngine::new(db.clone());
        let (rest_url, _st) = crate::hooks::test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let (v1, v2) = ("mart.rev_v1", "mart.rev_v2");
        let v1_snap = write_arrow_snapshot(
            &rest,
            &router,
            v1,
            Some("main"),
            &[revenue_batch(&["d1"], false)],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            v2,
            Some("main"),
            &[revenue_batch(&["d1", "d2"], true)],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let channel = |name: &str, tier: &str, target: &str, mode: &str| CreateChannelRequest {
            catalog_id: "site-b".into(),
            logical_asset: "mart.rev".into(),
            channel_name: name.into(),
            channel_tier: tier.into(),
            backing_mode: mode.into(),
            target_fqn: target.into(),
            source_table: Some(target.into()),
            iceberg_ref: None,
            schema_version: "1.0.0".into(),
            pinned_bundle_sha256: None,
            migration_id: None,
            auto_backport: false,
            sunset_at: None,
            sunset_policy: "WARN_ONLY".into(),
            compat_columns: vec![],
            create_compat_view: false,
        };
        let lts = engine
            .create_channel(&rest, None, channel("v1-lts", "LTS", v1, "dual_table"))
            .await
            .unwrap();
        engine
            .create_channel(&rest, None, channel("v2", "CURRENT", v2, "dual_table"))
            .await
            .unwrap();
        let bp = engine
            .backport_to_lts(&rest, &router, None, &lts.channel.id, None, "manual")
            .await
            .unwrap();
        assert_eq!(bp.status, "SUCCEEDED");
        let meta = rest.load_table_fqn(v1).await.unwrap().metadata;
        let cols: Vec<&str> = meta
            .current_schema()
            .unwrap()
            .fields
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        assert_eq!(
            cols,
            ["day", "orders", "revenue"],
            "no v2 column added to v1"
        );
        assert_ne!(meta.refs["main"].snapshot_id, v1_snap);
        let rows: usize = scan_table(&router, &meta, None, None)
            .await
            .unwrap()
            .iter()
            .map(|b| b.num_rows())
            .sum();
        assert_eq!(rows, 2);
    }

    /// H1: auto-backport is opt-in per process.
    #[test]
    fn auto_backport_is_off_unless_the_env_switch_is_1() {
        assert!(!auto_backport_enabled_from(None));
        assert!(!auto_backport_enabled_from(Some("")));
        assert!(!auto_backport_enabled_from(Some("true")));
        assert!(!auto_backport_enabled_from(Some("0")));
        assert!(auto_backport_enabled_from(Some("1")));
        // The API default for new channels is off too.
        let req: CreateChannelRequest = serde_json::from_value(serde_json::json!({
            "catalog_id": "c", "logical_asset": "a.b", "channel_name": "n",
            "channel_tier": "LTS", "backing_mode": "iceberg_branch", "target_fqn": "a.b"
        }))
        .unwrap();
        assert!(!req.auto_backport);
    }
}
