use std::collections::{BTreeMap, HashSet};
use std::io::Cursor;
use std::sync::Arc;

use apache_avro::{
    Codec as AvroCodec, Reader as AvroReader, Schema as AvroSchema, Writer as AvroWriter,
};
use arrow::array::{new_null_array, ArrayRef, RecordBatch};
use arrow::compute::cast;
use arrow::datatypes::{DataType, Field as ArrowField, Schema as ArrowSchema, TimeUnit};
use chrono::Utc;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::arrow::ArrowWriter;
use parquet::file::properties::WriterProperties;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use iceage_core::puffin::{
    self, build_statistics_file_metadata, Blob, StatisticsFileMetadata, RUSTLAKE_TABLE_CODE_V1,
};
use iceage_core::security::validate_identifier;
use iceage_core::{IceAgeError, Result};

use crate::routes::StorageRouter;

pub const SUMMARY_SHA: &str = "table-code.sha256";
pub const SUMMARY_VERSION: &str = "table-code.version";
pub const SUMMARY_INPUTS: &str = "table-code.inputs";
pub const SUMMARY_RUN: &str = "table-code.run";
pub const HOLD_PROPERTY: &str = "table-code.hold";
pub const CREATED_BY: &str = "iceage 0.1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableIdent {
    pub namespace: Vec<String>,
    pub name: String,
}

impl TableIdent {
    pub fn fqn(&self) -> String {
        if self.namespace.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.namespace.join("."), self.name)
        }
    }

    pub fn parse(fqn: &str) -> Result<(String, String)> {
        validate_identifier(fqn, true)?;
        let parts: Vec<&str> = fqn.split('.').collect();
        if parts.len() < 2 {
            return Err(IceAgeError::InvalidInput(format!(
                "expected namespace.table identifier, got {fqn:?}"
            )));
        }
        let table = parts.last().unwrap().to_string();
        let ns = parts[..parts.len() - 1].join(".");
        Ok((ns, table))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IcebergField {
    pub id: i32,
    pub name: String,
    #[serde(default)]
    pub required: bool,
    #[serde(rename = "type")]
    pub field_type: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IcebergSchema {
    #[serde(rename = "type", default = "default_struct_str")]
    pub schema_type: String,
    #[serde(rename = "schema-id", default)]
    pub schema_id: i32,
    #[serde(default)]
    pub fields: Vec<IcebergField>,
}

fn default_struct_str() -> String {
    "struct".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SnapshotSummary {
    #[serde(default)]
    pub operation: Option<String>,
    #[serde(flatten)]
    pub additional_properties: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(rename = "snapshot-id")]
    pub snapshot_id: i64,
    #[serde(
        rename = "parent-snapshot-id",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub parent_snapshot_id: Option<i64>,
    #[serde(rename = "sequence-number", default)]
    pub sequence_number: i64,
    #[serde(rename = "timestamp-ms", default)]
    pub timestamp_ms: i64,
    #[serde(rename = "manifest-list", default)]
    pub manifest_list: String,
    #[serde(default)]
    pub summary: SnapshotSummary,
    #[serde(rename = "schema-id", default, skip_serializing_if = "Option::is_none")]
    pub schema_id: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotRef {
    #[serde(rename = "snapshot-id")]
    pub snapshot_id: i64,
    #[serde(rename = "type")]
    pub ref_type: String,
    #[serde(
        rename = "max-ref-age-ms",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub max_ref_age_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableMetadata {
    #[serde(rename = "format-version", default = "default_format_v2")]
    pub format_version: i32,
    #[serde(rename = "table-uuid", default)]
    pub table_uuid: String,
    #[serde(default)]
    pub location: String,
    #[serde(rename = "last-sequence-number", default)]
    pub last_sequence_number: i64,
    #[serde(rename = "last-updated-ms", default)]
    pub last_updated_ms: i64,
    #[serde(rename = "last-column-id", default)]
    pub last_column_id: i32,
    #[serde(rename = "current-schema-id", default)]
    pub current_schema_id: i32,
    #[serde(default)]
    pub schemas: Vec<IcebergSchema>,
    #[serde(rename = "current-snapshot-id", default)]
    pub current_snapshot_id: Option<i64>,
    #[serde(default)]
    pub snapshots: Vec<Snapshot>,
    #[serde(default)]
    pub properties: BTreeMap<String, String>,
    #[serde(default)]
    pub refs: BTreeMap<String, SnapshotRef>,
    #[serde(default)]
    pub statistics: Vec<StatisticsFileMetadata>,
}

fn default_format_v2() -> i32 {
    2
}

impl TableMetadata {
    pub fn snapshot_by_id(&self, snapshot_id: i64) -> Option<&Snapshot> {
        self.snapshots.iter().find(|s| s.snapshot_id == snapshot_id)
    }

    pub fn current_snapshot(&self) -> Option<&Snapshot> {
        let id = self
            .refs
            .get("main")
            .map(|r| r.snapshot_id)
            .or(self.current_snapshot_id)?;
        if id < 0 {
            return None;
        }
        self.snapshot_by_id(id)
    }

    pub fn current_schema(&self) -> Option<&IcebergSchema> {
        self.schemas
            .iter()
            .find(|s| s.schema_id == self.current_schema_id)
            .or_else(|| self.schemas.last())
    }

    /// Schema recorded by a snapshot (falls back to the current schema when absent).
    pub fn snapshot_schema(&self, snapshot_id: i64) -> Option<&IcebergSchema> {
        self.snapshot_by_id(snapshot_id)
            .and_then(|s| s.schema_id)
            .and_then(|id| self.schemas.iter().find(|s| s.schema_id == id))
            .or_else(|| self.current_schema())
    }

    pub fn statistics_for(&self, snapshot_id: i64) -> Option<&StatisticsFileMetadata> {
        self.statistics
            .iter()
            .find(|s| s.snapshot_id == snapshot_id)
    }

    pub fn is_held(&self) -> bool {
        self.properties
            .get(HOLD_PROPERTY)
            .map(|v| v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadTableResponse {
    #[serde(rename = "metadata-location", default)]
    pub metadata_location: Option<String>,
    pub metadata: TableMetadata,
    #[serde(default)]
    pub config: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateTableRequest {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    pub schema: IcebergSchema,
    #[serde(default)]
    pub properties: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitTableRequest {
    #[serde(default)]
    pub requirements: Vec<serde_json::Value>,
    pub updates: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitTableResponse {
    #[serde(rename = "metadata-location")]
    pub metadata_location: String,
    pub metadata: TableMetadata,
}

#[derive(Debug, Clone)]
pub struct AttachedCode {
    pub payload: Vec<u8>,
    pub properties: BTreeMap<String, String>,
    pub snapshot_id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoCodeReason {
    NoSnapshots,
    Expired(i64),
    StrippedStats(i64),
    UnmanagedWrite(i64),
}

impl NoCodeReason {
    pub fn message(&self) -> String {
        match self {
            Self::NoSnapshots => "table has no snapshots".into(),
            Self::Expired(id) => format!("the snapshot {id} that carried the code has been expired"),
            Self::StrippedStats(id) => format!(
                "snapshot {id} was written by attached code, but its statistics file was replaced/erased"
            ),
            Self::UnmanagedWrite(id) => format!("snapshot {id} was written without attached code"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct IcebergRestClient {
    base_url: String,
    auth_type: String,
    auth_config: serde_json::Value,
    http: Client,
}

impl IcebergRestClient {
    pub fn new(
        base_url: impl Into<String>,
        auth_type: impl Into<String>,
        auth_config: serde_json::Value,
    ) -> Self {
        let base = base_url.into().trim_end_matches('/').to_string();
        Self {
            base_url: base,
            auth_type: auth_type.into(),
            auth_config,
            http: Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .expect("reqwest client"),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    async fn auth_header(&self) -> Result<Option<String>> {
        match self.auth_type.as_str() {
            "" | "none" => Ok(None),
            "bearer" => {
                let tok = self
                    .auth_config
                    .get("token")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if tok.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(format!("Bearer {tok}")))
                }
            }
            "oauth2_client_credentials" => {
                let token_url = self
                    .auth_config
                    .get("token_url")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| IceAgeError::Iceberg("missing oauth2 token_url".into()))?;
                let client_id = self
                    .auth_config
                    .get("client_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let client_secret = self
                    .auth_config
                    .get("client_secret")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let scope = self
                    .auth_config
                    .get("scope")
                    .and_then(|v| v.as_str())
                    .unwrap_or("catalog");
                let resp = self
                    .http
                    .post(token_url)
                    .form(&[
                        ("grant_type", "client_credentials"),
                        ("client_id", client_id),
                        ("client_secret", client_secret),
                        ("scope", scope),
                    ])
                    .send()
                    .await
                    .map_err(|e| IceAgeError::Iceberg(format!("OAuth2 request failed: {e}")))?;
                let body: serde_json::Value = resp
                    .json()
                    .await
                    .map_err(|e| IceAgeError::Iceberg(format!("OAuth2 parse failed: {e}")))?;
                let access = body
                    .get("access_token")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        IceAgeError::Iceberg("OAuth2 response missing access_token".into())
                    })?;
                Ok(Some(format!("Bearer {access}")))
            }
            other => Err(IceAgeError::Iceberg(format!(
                "unsupported catalog auth_type {other:?}"
            ))),
        }
    }

    async fn send_json<T: for<'de> Deserialize<'de>>(
        &self,
        req: reqwest::RequestBuilder,
    ) -> Result<T> {
        let mut req = req;
        if let Some(auth) = self.auth_header().await? {
            req = req.header("Authorization", auth);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| IceAgeError::Iceberg(format!("REST request failed: {e}")))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| IceAgeError::Iceberg(format!("REST response read failed: {e}")))?;
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(IceAgeError::NotFound(text));
        }
        if status == reqwest::StatusCode::CONFLICT {
            return Err(IceAgeError::Conflict(text));
        }
        if !status.is_success() {
            return Err(IceAgeError::Iceberg(format!(
                "Iceberg REST HTTP {}: {}",
                status.as_u16(),
                text
            )));
        }
        serde_json::from_str(&text)
            .map_err(|e| IceAgeError::Iceberg(format!("invalid REST JSON ({e}): {text}")))
    }

    async fn send_empty(&self, req: reqwest::RequestBuilder) -> Result<()> {
        let mut req = req;
        if let Some(auth) = self.auth_header().await? {
            req = req.header("Authorization", auth);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| IceAgeError::Iceberg(format!("REST request failed: {e}")))?;
        let status = resp.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            let text = resp.text().await.unwrap_or_default();
            return Err(IceAgeError::NotFound(text));
        }
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(IceAgeError::Iceberg(format!(
                "Iceberg REST HTTP {}: {}",
                status.as_u16(),
                text
            )));
        }
        Ok(())
    }

    pub async fn get_config(&self) -> Result<serde_json::Value> {
        let url = format!("{}/v1/config", self.base_url);
        self.send_json(self.http.get(url)).await
    }

    pub async fn list_namespaces(&self) -> Result<Vec<Vec<String>>> {
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            namespaces: Vec<Vec<String>>,
        }
        let url = format!("{}/v1/namespaces", self.base_url);
        let r: Resp = self.send_json(self.http.get(url)).await?;
        Ok(r.namespaces)
    }

    pub async fn create_namespace(
        &self,
        ns: &str,
        properties: BTreeMap<String, String>,
    ) -> Result<()> {
        let url = format!("{}/v1/namespaces", self.base_url);
        let parts: Vec<&str> = ns.split('.').collect();
        let body = serde_json::json!({
            "namespace": parts,
            "properties": properties,
        });
        let _: serde_json::Value = self.send_json(self.http.post(url).json(&body)).await?;
        Ok(())
    }

    pub async fn drop_namespace(&self, ns: &str) -> Result<()> {
        let url = format!("{}/v1/namespaces/{ns}", self.base_url);
        self.send_empty(self.http.delete(url)).await
    }

    pub async fn list_tables(&self, ns: &str) -> Result<Vec<TableIdent>> {
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            identifiers: Vec<TableIdent>,
        }
        let url = format!("{}/v1/namespaces/{ns}/tables", self.base_url);
        let r: Resp = self.send_json(self.http.get(url)).await?;
        Ok(r.identifiers)
    }

    pub async fn load_table(&self, ns: &str, table: &str) -> Result<LoadTableResponse> {
        let url = format!("{}/v1/namespaces/{ns}/tables/{table}", self.base_url);
        self.send_json(self.http.get(url)).await
    }

    pub async fn load_table_fqn(&self, fqn: &str) -> Result<LoadTableResponse> {
        let (ns, table) = TableIdent::parse(fqn)?;
        self.load_table(&ns, &table).await
    }

    pub async fn create_table(
        &self,
        ns: &str,
        req: &CreateTableRequest,
    ) -> Result<LoadTableResponse> {
        let url = format!("{}/v1/namespaces/{ns}/tables", self.base_url);
        self.send_json(self.http.post(url).json(req)).await
    }

    pub async fn drop_table(&self, ns: &str, table: &str, purge: bool) -> Result<()> {
        let url = format!(
            "{}/v1/namespaces/{ns}/tables/{table}?purgeRequested={purge}",
            self.base_url
        );
        self.send_empty(self.http.delete(url)).await
    }

    pub async fn register_table(
        &self,
        ns: &str,
        name: &str,
        metadata_location: &str,
    ) -> Result<LoadTableResponse> {
        let url = format!("{}/v1/namespaces/{ns}/register", self.base_url);
        let body = serde_json::json!({
            "name": name,
            "metadata-location": metadata_location,
        });
        self.send_json(self.http.post(url).json(&body)).await
    }

    pub async fn commit_table(
        &self,
        ns: &str,
        table: &str,
        req: &CommitTableRequest,
    ) -> Result<CommitTableResponse> {
        let url = format!("{}/v1/namespaces/{ns}/tables/{table}", self.base_url);
        self.send_json(self.http.post(url).json(req)).await
    }

    pub async fn list_views(&self, ns: &str) -> Result<Vec<TableIdent>> {
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            identifiers: Vec<TableIdent>,
        }
        let url = format!("{}/v1/namespaces/{ns}/views", self.base_url);
        match self.send_json::<Resp>(self.http.get(url)).await {
            Ok(r) => Ok(r.identifiers),
            Err(IceAgeError::NotFound(_)) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    pub async fn load_view(&self, ns: &str, view: &str) -> Result<serde_json::Value> {
        let url = format!("{}/v1/namespaces/{ns}/views/{view}", self.base_url);
        self.send_json(self.http.get(url)).await
    }

    pub async fn create_view(
        &self,
        ns: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let url = format!("{}/v1/namespaces/{ns}/views", self.base_url);
        self.send_json(self.http.post(url).json(body)).await
    }

    pub async fn drop_view(&self, ns: &str, view: &str) -> Result<()> {
        let url = format!("{}/v1/namespaces/{ns}/views/{view}", self.base_url);
        self.send_empty(self.http.delete(url)).await
    }

    pub async fn create_branch(
        &self,
        fqn: &str,
        branch: &str,
        from_snapshot_id: Option<i64>,
    ) -> Result<CommitTableResponse> {
        validate_identifier(branch, false)?;
        let (ns, table) = TableIdent::parse(fqn)?;
        let loaded = self.load_table(&ns, &table).await?;
        let target_snap = from_snapshot_id
            .or_else(|| loaded.metadata.current_snapshot().map(|s| s.snapshot_id))
            .ok_or_else(|| {
                IceAgeError::Iceberg(format!(
                    "cannot create branch {branch:?} on {fqn}: table has no snapshots"
                ))
            })?;
        let req = CommitTableRequest {
            requirements: vec![],
            updates: vec![serde_json::json!({
                "action": "set-snapshot-ref",
                "ref-name": branch,
                "type": "branch",
                "snapshot-id": target_snap,
            })],
        };
        self.commit_table(&ns, &table, &req).await
    }

    pub async fn create_tag(
        &self,
        fqn: &str,
        tag: &str,
        snapshot_id: i64,
        max_ref_age_ms: Option<i64>,
    ) -> Result<CommitTableResponse> {
        validate_identifier(tag, false)?;
        let (ns, table) = TableIdent::parse(fqn)?;
        // Tags are immutable: refuse to re-point an existing tag (re-creating it on the same
        // snapshot is a no-op success).
        let loaded = self.load_table(&ns, &table).await?;
        if let Some(existing) = loaded.metadata.refs.get(tag) {
            if existing.snapshot_id == snapshot_id && existing.ref_type == "tag" {
                return Ok(CommitTableResponse {
                    metadata_location: loaded.metadata_location.unwrap_or_default(),
                    metadata: loaded.metadata,
                });
            }
            return Err(IceAgeError::Conflict(format!(
                "ref {tag:?} already exists on {fqn} at snapshot {}; tags are immutable",
                existing.snapshot_id
            )));
        }
        let mut update = serde_json::json!({
            "action": "set-snapshot-ref",
            "ref-name": tag,
            "type": "tag",
            "snapshot-id": snapshot_id,
        });
        if let Some(age) = max_ref_age_ms {
            update
                .as_object_mut()
                .unwrap()
                .insert("max-ref-age-ms".to_string(), serde_json::json!(age));
        }
        let req = CommitTableRequest {
            requirements: vec![],
            updates: vec![update],
        };
        self.commit_table(&ns, &table, &req).await
    }

    pub async fn fast_forward_branch(
        &self,
        fqn: &str,
        branch: &str,
        expected_main_snapshot: Option<i64>,
    ) -> Result<CommitTableResponse> {
        validate_identifier(branch, false)?;
        let (ns, table) = TableIdent::parse(fqn)?;
        let loaded = self.load_table(&ns, &table).await?;
        let branch_snap = loaded
            .metadata
            .refs
            .get(branch)
            .map(|r| r.snapshot_id)
            .ok_or_else(|| IceAgeError::NotFound(format!("branch {branch:?} on {fqn}")))?;
        let mut reqs = Vec::new();
        if let Some(expected) = expected_main_snapshot {
            reqs.push(serde_json::json!({
                "type": "assert-ref-snapshot-id",
                "ref": "main",
                "snapshot-id": expected,
            }));
        }
        let mut updates = vec![serde_json::json!({
            "action": "set-snapshot-ref",
            "ref-name": "main",
            "type": "branch",
            "snapshot-id": branch_snap,
        })];
        updates.extend(schema_update_for(&loaded.metadata, branch_snap));
        let req = CommitTableRequest {
            requirements: reqs,
            updates,
        };
        self.commit_table(&ns, &table, &req).await
    }

    pub async fn drop_branch(&self, fqn: &str, branch: &str) -> Result<CommitTableResponse> {
        validate_identifier(branch, false)?;
        if branch == "main" {
            return Err(IceAgeError::InvalidInput(
                "cannot drop 'main' branch".into(),
            ));
        }
        let (ns, table) = TableIdent::parse(fqn)?;
        let req = CommitTableRequest {
            requirements: vec![],
            updates: vec![serde_json::json!({
                "action": "remove-snapshot-ref",
                "ref-name": branch,
            })],
        };
        self.commit_table(&ns, &table, &req).await
    }

    pub async fn rollback_to_snapshot(
        &self,
        fqn: &str,
        snapshot_id: i64,
    ) -> Result<CommitTableResponse> {
        let (ns, table) = TableIdent::parse(fqn)?;
        let loaded = self.load_table(&ns, &table).await?;
        if loaded.metadata.snapshot_by_id(snapshot_id).is_none() {
            return Err(IceAgeError::NotFound(format!(
                "snapshot {snapshot_id} not found on {fqn}"
            )));
        }
        let mut updates = vec![serde_json::json!({
            "action": "set-snapshot-ref",
            "ref-name": "main",
            "type": "branch",
            "snapshot-id": snapshot_id,
        })];
        updates.extend(schema_update_for(&loaded.metadata, snapshot_id));
        let req = CommitTableRequest {
            requirements: vec![],
            updates,
        };
        self.commit_table(&ns, &table, &req).await
    }

    pub async fn set_properties(
        &self,
        fqn: &str,
        updates: BTreeMap<String, String>,
    ) -> Result<CommitTableResponse> {
        let (ns, table) = TableIdent::parse(fqn)?;
        let req = CommitTableRequest {
            requirements: vec![],
            updates: vec![serde_json::json!({
                "action": "set-properties",
                "updates": updates,
            })],
        };
        self.commit_table(&ns, &table, &req).await
    }

    pub async fn remove_properties(
        &self,
        fqn: &str,
        removals: Vec<String>,
    ) -> Result<CommitTableResponse> {
        let (ns, table) = TableIdent::parse(fqn)?;
        let req = CommitTableRequest {
            requirements: vec![],
            updates: vec![serde_json::json!({
                "action": "remove-properties",
                "removals": removals,
            })],
        };
        self.commit_table(&ns, &table, &req).await
    }

    pub async fn set_statistics(
        &self,
        fqn: &str,
        stats: &StatisticsFileMetadata,
    ) -> Result<CommitTableResponse> {
        let (ns, table) = TableIdent::parse(fqn)?;
        let req = CommitTableRequest {
            requirements: vec![],
            updates: vec![serde_json::json!({
                "action": "set-statistics",
                "snapshot-id": stats.snapshot_id,
                "statistics": stats,
            })],
        };
        self.commit_table(&ns, &table, &req).await
    }

    pub async fn create_table_from_arrow(
        &self,
        fqn: &str,
        arrow_schema: &ArrowSchema,
        properties: BTreeMap<String, String>,
    ) -> Result<LoadTableResponse> {
        let (ns, table) = TableIdent::parse(fqn)?;
        let _ = self.create_namespace(&ns, BTreeMap::new()).await;
        let fields = arrow_schema_to_iceberg_fields(arrow_schema, 1)?;
        let req = CreateTableRequest {
            name: table,
            location: None,
            schema: IcebergSchema {
                schema_type: "struct".into(),
                schema_id: 0,
                fields,
            },
            properties,
        };
        self.create_table(&ns, &req).await
    }

    /// Ensure the table exists and make its current schema match exactly the columns of
    /// `batches` (by name), reusing an existing schema when one matches and otherwise adding a
    /// new one (field ids are reused by name, new columns get fresh ids). Batches are then cast
    /// and ordered to that schema.
    ///
    /// Iceberg keeps one current schema per table, and writers record it as the snapshot's
    /// `schema-id`. Pointing it at the written shape means a branch snapshot records the columns
    /// it really has, instead of inheriting columns another branch added. Callers writing to a
    /// branch other than `main` must call [`Self::sync_current_schema_to_main`] afterwards so
    /// readers of `main` keep seeing `main`'s shape.
    pub async fn align_arrow_to_table(
        &self,
        fqn: &str,
        batches: &[RecordBatch],
    ) -> Result<(LoadTableResponse, Vec<RecordBatch>)> {
        let input_schema = batches
            .first()
            .map(|b| b.schema())
            .unwrap_or_else(|| Arc::new(ArrowSchema::empty()));

        let mut loaded = match self.load_table_fqn(fqn).await {
            Ok(tbl) => tbl,
            Err(IceAgeError::NotFound(_)) => {
                self.create_table_from_arrow(fqn, &input_schema, BTreeMap::new())
                    .await?
            }
            Err(e) => return Err(e),
        };

        let wanted: Vec<String> = input_schema
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .collect();
        let wanted_set: HashSet<&str> = wanted.iter().map(String::as_str).collect();
        let meta = &loaded.metadata;
        let same_names = |s: &IcebergSchema| {
            s.fields.len() == wanted_set.len()
                && s.fields
                    .iter()
                    .all(|f| wanted_set.contains(f.name.as_str()))
        };

        // Prefer the current schema, then the newest schema with the same column names.
        let existing_id = if input_schema.fields().is_empty()
            || meta.current_schema().map(same_names).unwrap_or(false)
        {
            Some(meta.current_schema_id)
        } else {
            meta.schemas
                .iter()
                .filter(|s| same_names(s))
                .map(|s| s.schema_id)
                .max()
        };

        let mut updates = Vec::new();
        let target_schema_id = match existing_id {
            Some(id) => id,
            None => {
                // Reuse field id/type/required by name, newest schema first.
                let mut by_name: BTreeMap<&str, &IcebergField> = BTreeMap::new();
                let mut ordered: Vec<&IcebergSchema> = meta.schemas.iter().collect();
                ordered.sort_by_key(|s| s.schema_id);
                for s in ordered {
                    for f in &s.fields {
                        by_name.insert(f.name.as_str(), f);
                    }
                }
                let mut next_id = meta.last_column_id.max(
                    meta.schemas
                        .iter()
                        .flat_map(|s| s.fields.iter().map(|f| f.id))
                        .max()
                        .unwrap_or(0),
                ) + 1;
                let mut fields = Vec::with_capacity(wanted.len());
                for af in input_schema.fields() {
                    match by_name.get(af.name().as_str()) {
                        Some(existing) => fields.push((*existing).clone()),
                        None => {
                            fields.push(IcebergField {
                                id: next_id,
                                name: af.name().clone(),
                                required: false,
                                field_type: arrow_type_to_iceberg_json(af.data_type())?,
                                doc: None,
                            });
                            next_id += 1;
                        }
                    }
                }
                let new_id = meta.schemas.iter().map(|s| s.schema_id).max().unwrap_or(0) + 1;
                updates.push(serde_json::json!({
                    "action": "add-schema",
                    "schema": IcebergSchema {
                        schema_type: "struct".into(),
                        schema_id: new_id,
                        fields,
                    },
                    "last-column-id": next_id - 1,
                }));
                new_id
            }
        };
        if target_schema_id != meta.current_schema_id || !updates.is_empty() {
            updates.push(serde_json::json!({
                "action": "set-current-schema",
                "schema-id": if existing_id.is_some() { target_schema_id } else { -1 },
            }));
            let (ns, table) = TableIdent::parse(fqn)?;
            let commit = self
                .commit_table(
                    &ns,
                    &table,
                    &CommitTableRequest {
                        requirements: vec![],
                        updates,
                    },
                )
                .await?;
            loaded.metadata = commit.metadata;
        }

        let target_iceberg_schema = loaded
            .metadata
            .current_schema()
            .ok_or_else(|| IceAgeError::Iceberg(format!("table {fqn} missing current schema")))?;
        let target_arrow = Arc::new(iceberg_schema_to_arrow(target_iceberg_schema)?);
        let aligned = align_batches_to_schema(batches, target_arrow)?;
        Ok((loaded, aligned))
    }

    /// Point the table's current schema at the schema of the snapshot `main` references, so
    /// readers of `main` see `main`'s columns after a branch write or a ref move. No-op when they
    /// already match or the snapshot records no schema id.
    pub async fn sync_current_schema_to_main(&self, fqn: &str) -> Result<()> {
        let loaded = self.load_table_fqn(fqn).await?;
        let Some(sid) = loaded.metadata.current_snapshot().and_then(|s| s.schema_id) else {
            return Ok(());
        };
        if sid == loaded.metadata.current_schema_id
            || !loaded.metadata.schemas.iter().any(|s| s.schema_id == sid)
        {
            return Ok(());
        }
        let (ns, table) = TableIdent::parse(fqn)?;
        self.commit_table(
            &ns,
            &table,
            &CommitTableRequest {
                requirements: vec![],
                updates: vec![serde_json::json!({
                    "action": "set-current-schema",
                    "schema-id": sid,
                })],
            },
        )
        .await?;
        Ok(())
    }
}

pub async fn read_blobs_for_snapshot(
    router: &StorageRouter,
    metadata: &TableMetadata,
    snapshot_id: i64,
) -> Result<Vec<Blob>> {
    let Some(stats) = metadata.statistics_for(snapshot_id) else {
        return Ok(Vec::new());
    };
    let bytes = router.get_bytes(&stats.statistics_path).await?;
    puffin::read(&bytes)
}

/// Find attached `rustlake-table-code-v1` code for `snapshot_id` (or `main`), walking
/// `replace` compaction snapshots and classifying stripped stats / unmanaged writes.
pub async fn find_code(
    router: &StorageRouter,
    metadata: &TableMetadata,
    snapshot_id: Option<i64>,
) -> Result<std::result::Result<AttachedCode, NoCodeReason>> {
    let mut cur_id = match snapshot_id {
        Some(id) => Some(id),
        None => metadata.current_snapshot().map(|s| s.snapshot_id),
    };
    if cur_id.is_none() {
        return Ok(Err(NoCodeReason::NoSnapshots));
    }

    while let Some(sid) = cur_id {
        let blobs = read_blobs_for_snapshot(router, metadata, sid).await?;
        if let Some(code_blob) = blobs
            .into_iter()
            .find(|b| b.blob_type == RUSTLAKE_TABLE_CODE_V1)
        {
            return Ok(Ok(AttachedCode {
                payload: code_blob.payload,
                properties: code_blob.properties,
                snapshot_id: sid,
            }));
        }
        let Some(snap) = metadata.snapshot_by_id(sid) else {
            return Ok(Err(NoCodeReason::Expired(sid)));
        };
        if snap.summary.additional_properties.contains_key(SUMMARY_SHA) {
            return Ok(Err(NoCodeReason::StrippedStats(sid)));
        }
        if snap.summary.operation.as_deref() != Some("replace") {
            return Ok(Err(NoCodeReason::UnmanagedWrite(sid)));
        }
        cur_id = snap.parent_snapshot_id;
    }

    Ok(Err(NoCodeReason::NoSnapshots))
}

pub async fn attach_code(
    rest: &IcebergRestClient,
    router: &StorageRouter,
    fqn: &str,
    snapshot_id: i64,
    payload: Vec<u8>,
    properties: BTreeMap<String, String>,
) -> Result<StatisticsFileMetadata> {
    let loaded = rest.load_table_fqn(fqn).await?;
    let snap = loaded
        .metadata
        .snapshot_by_id(snapshot_id)
        .ok_or_else(|| IceAgeError::NotFound(format!("snapshot {snapshot_id} on {fqn}")))?;

    let existing = read_blobs_for_snapshot(router, &loaded.metadata, snapshot_id)
        .await
        .unwrap_or_default();
    let mut all_blobs: Vec<Blob> = existing
        .into_iter()
        .filter(|b| b.blob_type != RUSTLAKE_TABLE_CODE_V1)
        .collect();
    all_blobs.push(Blob::new_table_code(
        snapshot_id,
        snap.sequence_number,
        payload,
        properties,
    ));

    let (file_bytes, footer_size) = puffin::write(&all_blobs, CREATED_BY)?;
    let location = loaded.metadata.location.trim_end_matches('/');
    let stats_path = format!("{location}/metadata/{snapshot_id}-{}.stats", Uuid::new_v4());
    router.put_bytes(&stats_path, file_bytes.clone()).await?;

    let stats_meta = build_statistics_file_metadata(
        snapshot_id,
        stats_path,
        file_bytes.len(),
        footer_size,
        &all_blobs,
    );
    rest.set_statistics(fqn, &stats_meta).await?;
    Ok(stats_meta)
}

pub fn arrow_type_to_iceberg_json(dt: &DataType) -> Result<serde_json::Value> {
    let s = match dt {
        DataType::Utf8 | DataType::LargeUtf8 => "string".to_string(),
        DataType::Int32 | DataType::Int16 | DataType::Int8 | DataType::UInt16 | DataType::UInt8 => {
            "int".to_string()
        }
        DataType::Int64 | DataType::UInt32 => "long".to_string(),
        DataType::Float32 => "float".to_string(),
        DataType::Float64 => "double".to_string(),
        DataType::Boolean => "boolean".to_string(),
        DataType::Date32 | DataType::Date64 => "date".to_string(),
        DataType::Timestamp(_, None) => "timestamp".to_string(),
        DataType::Timestamp(_, Some(_)) => "timestamptz".to_string(),
        DataType::Binary | DataType::LargeBinary => "binary".to_string(),
        DataType::Decimal128(p, sc) => format!("decimal({p}, {sc})"),
        other => {
            return Err(IceAgeError::Iceberg(format!(
                "unsupported Arrow DataType for Iceberg: {other:?}"
            )));
        }
    };
    Ok(serde_json::Value::String(s))
}

pub fn iceberg_type_to_arrow(val: &serde_json::Value) -> Result<DataType> {
    let Some(s) = val.as_str() else {
        // Fallback for nested struct/list/map represented as JSON string preview
        return Ok(DataType::Utf8);
    };
    let lower = s.trim().to_lowercase();
    let dt = match lower.as_str() {
        "string" => DataType::Utf8,
        "int" => DataType::Int32,
        "long" => DataType::Int64,
        "float" => DataType::Float32,
        "double" => DataType::Float64,
        "boolean" => DataType::Boolean,
        "date" => DataType::Date32,
        "timestamp" => DataType::Timestamp(TimeUnit::Microsecond, None),
        "timestamptz" => DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into())),
        "binary" => DataType::Binary,
        _ if lower.starts_with("decimal(") && lower.ends_with(')') => {
            let inner = &lower[8..lower.len() - 1];
            let (p_s, sc_s) = inner
                .split_once(',')
                .ok_or_else(|| IceAgeError::Iceberg(format!("invalid decimal type {s:?}")))?;
            let p: u8 = p_s
                .trim()
                .parse()
                .map_err(|_| IceAgeError::Iceberg(format!("invalid decimal precision {s:?}")))?;
            let sc: i8 = sc_s
                .trim()
                .parse()
                .map_err(|_| IceAgeError::Iceberg(format!("invalid decimal scale {s:?}")))?;
            DataType::Decimal128(p, sc)
        }
        other => {
            return Err(IceAgeError::Iceberg(format!(
                "unsupported Iceberg type {other:?}"
            )));
        }
    };
    Ok(dt)
}

pub fn arrow_schema_to_iceberg_fields(
    schema: &ArrowSchema,
    start_id: i32,
) -> Result<Vec<IcebergField>> {
    let mut fields = Vec::with_capacity(schema.fields().len());
    for (idx, f) in schema.fields().iter().enumerate() {
        fields.push(IcebergField {
            id: start_id + idx as i32,
            name: f.name().clone(),
            required: !f.is_nullable(),
            field_type: arrow_type_to_iceberg_json(f.data_type())?,
            doc: None,
        });
    }
    Ok(fields)
}

/// `set-current-schema` update that makes the table's current schema the one `snapshot_id`
/// was written with, when it differs (used whenever `main` moves).
fn schema_update_for(metadata: &TableMetadata, snapshot_id: i64) -> Option<serde_json::Value> {
    let sid = metadata.snapshot_by_id(snapshot_id)?.schema_id?;
    if sid == metadata.current_schema_id || !metadata.schemas.iter().any(|s| s.schema_id == sid) {
        return None;
    }
    Some(serde_json::json!({ "action": "set-current-schema", "schema-id": sid }))
}

pub fn iceberg_schema_to_arrow(schema: &IcebergSchema) -> Result<ArrowSchema> {
    let mut fields = Vec::with_capacity(schema.fields.len());
    for f in &schema.fields {
        fields.push(ArrowField::new(
            &f.name,
            iceberg_type_to_arrow(&f.field_type)?,
            !f.required,
        ));
    }
    Ok(ArrowSchema::new(fields))
}

pub fn align_batches_to_schema(
    batches: &[RecordBatch],
    target_schema: Arc<ArrowSchema>,
) -> Result<Vec<RecordBatch>> {
    let mut out = Vec::with_capacity(batches.len());
    for batch in batches {
        let mut cols: Vec<ArrayRef> = Vec::with_capacity(target_schema.fields().len());
        for tf in target_schema.fields() {
            if let Ok(idx) = batch.schema().index_of(tf.name()) {
                let col = batch.column(idx);
                if col.data_type() == tf.data_type() {
                    cols.push(col.clone());
                } else {
                    let casted = cast(col.as_ref(), tf.data_type()).map_err(|e| {
                        IceAgeError::Iceberg(format!(
                            "failed casting column {:?} from {:?} to {:?}: {e}",
                            tf.name(),
                            col.data_type(),
                            tf.data_type()
                        ))
                    })?;
                    cols.push(casted);
                }
            } else {
                cols.push(new_null_array(tf.data_type(), batch.num_rows()));
            }
        }
        out.push(
            RecordBatch::try_new(target_schema.clone(), cols)
                .map_err(|e| IceAgeError::Iceberg(format!("RecordBatch align failed: {e}")))?,
        );
    }
    Ok(out)
}

/// Read an Iceberg snapshot's data files (Avro manifest-list -> Avro manifests -> Parquet)
/// directly via `StorageRouter`. Works identically on `site-a` and non-Sail `site-b`.
pub async fn scan_table(
    router: &StorageRouter,
    metadata: &TableMetadata,
    snapshot_or_ref: Option<&str>,
    limit: Option<usize>,
) -> Result<Vec<RecordBatch>> {
    let snap = match snapshot_or_ref {
        None => metadata.current_snapshot(),
        Some(spec) => {
            if let Some(r) = metadata.refs.get(spec) {
                metadata.snapshot_by_id(r.snapshot_id)
            } else if let Ok(id) = spec.parse::<i64>() {
                metadata.snapshot_by_id(id)
            } else {
                return Err(IceAgeError::NotFound(format!(
                    "snapshot or ref {spec:?} not found"
                )));
            }
        }
    };
    let Some(snap) = snap else {
        return Ok(Vec::new());
    };
    if snap.manifest_list.is_empty() {
        return Ok(Vec::new());
    }

    let manifest_list_bytes = router.get_bytes(&snap.manifest_list).await?;
    let manifest_paths = parse_manifest_list_paths(&manifest_list_bytes)?;

    let mut batches = Vec::new();
    let mut rows_collected: usize = 0;

    for mpath in manifest_paths {
        if let Some(max) = limit {
            if rows_collected >= max {
                break;
            }
        }
        let mbytes = router.get_bytes(&mpath).await?;
        let data_files = parse_manifest_data_files(&mbytes)?;
        for df_path in data_files {
            if let Some(max) = limit {
                if rows_collected >= max {
                    break;
                }
            }
            let pq_bytes = router.get_bytes(&df_path).await?;
            let builder = ParquetRecordBatchReaderBuilder::try_new(pq_bytes).map_err(|e| {
                IceAgeError::Iceberg(format!("Parquet read error for {df_path}: {e}"))
            })?;
            let reader = builder
                .build()
                .map_err(|e| IceAgeError::Iceberg(format!("Parquet reader build failed: {e}")))?;
            for batch_res in reader {
                let batch = batch_res.map_err(|e| {
                    IceAgeError::Iceberg(format!("Parquet batch decode failed: {e}"))
                })?;
                if batch.num_rows() == 0 {
                    continue;
                }
                if let Some(max) = limit {
                    let remain = max.saturating_sub(rows_collected);
                    if remain == 0 {
                        break;
                    }
                    if batch.num_rows() > remain {
                        batches.push(batch.slice(0, remain));
                        rows_collected += remain;
                        break;
                    }
                }
                rows_collected += batch.num_rows();
                batches.push(batch);
            }
        }
    }

    Ok(batches)
}

/// Write Arrow RecordBatches directly to Parquet + Iceberg Avro manifest + manifest-list
/// via `StorageRouter` and commit an `OVERWRITE` snapshot onto `branch` (or `"main"`) via Iceberg REST.
/// Enables full branch/PR/write parity on non-Sail catalogs like `site-b`.
pub async fn write_arrow_snapshot(
    rest: &IcebergRestClient,
    router: &StorageRouter,
    fqn: &str,
    branch: Option<&str>,
    batches: &[RecordBatch],
    mut summary_props: BTreeMap<String, String>,
) -> Result<i64> {
    let (loaded, aligned) = rest.align_arrow_to_table(fqn, batches).await?;
    let meta = loaded.metadata;
    let location = meta.location.trim_end_matches('/');
    let branch_name = branch.unwrap_or("main");
    validate_identifier(branch_name, false)?;

    let parent_snapshot_id = meta
        .refs
        .get(branch_name)
        .map(|r| r.snapshot_id)
        .or(meta.current_snapshot_id)
        .filter(|id| *id > 0);

    let seq_num = meta.last_sequence_number + 1;
    let snapshot_id = generate_snapshot_id();
    let timestamp_ms = Utc::now().timestamp_millis();

    let total_rows: i64 = aligned
        .iter()
        .map(|b| b.num_rows() as i64)
        .collect::<Vec<_>>()
        .into_iter()
        .sum();

    let current_schema = meta
        .current_schema()
        .cloned()
        .ok_or_else(|| IceAgeError::Iceberg(format!("table {fqn} missing current schema")))?;
    let field_ids: std::collections::HashMap<&str, i32> = current_schema
        .fields
        .iter()
        .map(|f| (f.name.as_str(), f.id))
        .collect();

    let mut data_file_entries: Vec<(String, i64, i64)> = Vec::new();
    if total_rows > 0 {
        let base_schema = aligned[0].schema();
        let pq_fields: Vec<ArrowField> = base_schema
            .fields()
            .iter()
            .map(|f| {
                let mut field = f.as_ref().clone();
                if let Some(&fid) = field_ids.get(f.name().as_str()) {
                    let mut md = field.metadata().clone();
                    md.insert(
                        parquet::arrow::PARQUET_FIELD_ID_META_KEY.to_string(),
                        fid.to_string(),
                    );
                    field = field.with_metadata(md);
                }
                field
            })
            .collect();
        let pq_schema = Arc::new(ArrowSchema::new(pq_fields));
        let mut pq_buf = Vec::new();
        {
            let props = WriterProperties::builder().build();
            let mut writer = ArrowWriter::try_new(&mut pq_buf, pq_schema.clone(), Some(props))
                .map_err(|e| IceAgeError::Iceberg(format!("Parquet writer init failed: {e}")))?;
            for b in &aligned {
                if b.num_rows() > 0 {
                    let batch_with_ids =
                        RecordBatch::try_new(pq_schema.clone(), b.columns().to_vec()).map_err(
                            |e| IceAgeError::Iceberg(format!("Parquet batch schema error: {e}")),
                        )?;
                    writer
                        .write(&batch_with_ids)
                        .map_err(|e| IceAgeError::Iceberg(format!("Parquet write failed: {e}")))?;
                }
            }
            writer
                .close()
                .map_err(|e| IceAgeError::Iceberg(format!("Parquet close failed: {e}")))?;
        }
        let pq_len = pq_buf.len() as i64;
        let pq_path = format!("{location}/data/{snapshot_id}-{}.parquet", Uuid::new_v4());
        router.put_bytes(&pq_path, pq_buf).await?;
        data_file_entries.push((pq_path, total_rows, pq_len));
    }

    let manifest_bytes =
        encode_manifest_avro(snapshot_id, seq_num, &current_schema, &data_file_entries)?;
    let manifest_len = manifest_bytes.len() as i64;
    let manifest_path = format!(
        "{location}/metadata/{snapshot_id}-{}-m0.avro",
        Uuid::new_v4()
    );
    router.put_bytes(&manifest_path, manifest_bytes).await?;

    let added_files = data_file_entries.len() as i32;
    let ml_bytes = encode_manifest_list_avro(
        &manifest_path,
        manifest_len,
        seq_num,
        snapshot_id,
        parent_snapshot_id,
        added_files,
        total_rows,
    )?;
    let ml_path = format!(
        "{location}/metadata/snap-{snapshot_id}-1-{}.avro",
        Uuid::new_v4()
    );
    router.put_bytes(&ml_path, ml_bytes).await?;

    summary_props.insert("operation".into(), "overwrite".into());
    summary_props.insert("added-data-files".into(), added_files.to_string());
    summary_props.insert("added-records".into(), total_rows.to_string());
    summary_props.insert("total-records".into(), total_rows.to_string());
    summary_props.insert("total-data-files".into(), added_files.to_string());

    let mut snap_obj = serde_json::Map::new();
    snap_obj.insert("snapshot-id".into(), serde_json::json!(snapshot_id));
    if let Some(pid) = parent_snapshot_id {
        snap_obj.insert("parent-snapshot-id".into(), serde_json::json!(pid));
    }
    snap_obj.insert("sequence-number".into(), serde_json::json!(seq_num));
    snap_obj.insert("timestamp-ms".into(), serde_json::json!(timestamp_ms));
    snap_obj.insert("manifest-list".into(), serde_json::json!(ml_path));
    snap_obj.insert("summary".into(), serde_json::json!(summary_props));
    snap_obj.insert(
        "schema-id".into(),
        serde_json::json!(meta.current_schema_id),
    );

    let (ns, table) = TableIdent::parse(fqn)?;
    rest.commit_table(
        &ns,
        &table,
        &CommitTableRequest {
            requirements: vec![],
            updates: vec![
                serde_json::json!({
                    "action": "add-snapshot",
                    "snapshot": serde_json::Value::Object(snap_obj),
                }),
                serde_json::json!({
                    "action": "set-snapshot-ref",
                    "ref-name": branch_name,
                    "type": "branch",
                    "snapshot-id": snapshot_id,
                }),
            ],
        },
    )
    .await?;
    if branch_name != "main" {
        rest.sync_current_schema_to_main(fqn).await?;
    }

    Ok(snapshot_id)
}

fn generate_snapshot_id() -> i64 {
    let raw = (Uuid::new_v4().as_u128() & 0x7FFF_FFFF_FFFF_FFFF) as i64;
    if raw == 0 {
        1
    } else {
        raw
    }
}

fn avro_field<'a>(
    fields: &'a [(String, apache_avro::types::Value)],
    name: &str,
) -> Option<&'a apache_avro::types::Value> {
    fields.iter().find(|(k, _)| k == name).map(|(_, v)| v)
}

fn avro_as_str(v: &apache_avro::types::Value) -> Option<&str> {
    match v {
        apache_avro::types::Value::String(s) => Some(s.as_str()),
        apache_avro::types::Value::Union(_, inner) => avro_as_str(inner),
        _ => None,
    }
}

fn avro_as_i32(v: &apache_avro::types::Value) -> Option<i32> {
    match v {
        apache_avro::types::Value::Int(n) => Some(*n),
        apache_avro::types::Value::Union(_, inner) => avro_as_i32(inner),
        _ => None,
    }
}

pub fn parse_manifest_list_paths(bytes: &[u8]) -> Result<Vec<String>> {
    let reader = AvroReader::new(Cursor::new(bytes))
        .map_err(|e| IceAgeError::Iceberg(format!("manifest-list Avro open failed: {e}")))?;
    let mut paths = Vec::new();
    for item in reader {
        let val =
            item.map_err(|e| IceAgeError::Iceberg(format!("manifest-list Avro entry error: {e}")))?;
        if let apache_avro::types::Value::Record(fields) = val {
            // content: 0 = DATA, 1 = DELETES (skip delete manifests in data scan)
            let content = avro_field(&fields, "content")
                .and_then(avro_as_i32)
                .unwrap_or(0);
            if content != 0 {
                continue;
            }
            if let Some(p) = avro_field(&fields, "manifest_path").and_then(avro_as_str) {
                paths.push(p.to_string());
            }
        }
    }
    Ok(paths)
}

pub fn parse_manifest_data_files(bytes: &[u8]) -> Result<Vec<String>> {
    let reader = AvroReader::new(Cursor::new(bytes))
        .map_err(|e| IceAgeError::Iceberg(format!("manifest Avro open failed: {e}")))?;
    let mut files = Vec::new();
    for item in reader {
        let val =
            item.map_err(|e| IceAgeError::Iceberg(format!("manifest Avro entry error: {e}")))?;
        if let apache_avro::types::Value::Record(fields) = val {
            let status = avro_field(&fields, "status")
                .and_then(avro_as_i32)
                .unwrap_or(1);
            if status == 2 {
                // DELETED entry
                continue;
            }
            if let Some(apache_avro::types::Value::Record(df_fields)) =
                avro_field(&fields, "data_file")
            {
                let content = avro_field(df_fields, "content")
                    .and_then(avro_as_i32)
                    .unwrap_or(0);
                if content == 0 {
                    if let Some(p) = avro_field(df_fields, "file_path").and_then(avro_as_str) {
                        files.push(p.to_string());
                    }
                }
            }
        }
    }
    Ok(files)
}

const MANIFEST_LIST_AVRO_SCHEMA: &str = r#"{
  "type": "record",
  "name": "manifest_file",
  "fields": [
    {"name": "manifest_path", "type": "string", "field-id": 500},
    {"name": "manifest_length", "type": "long", "field-id": 501},
    {"name": "partition_spec_id", "type": "int", "field-id": 502},
    {"name": "content", "type": "int", "field-id": 517},
    {"name": "sequence_number", "type": "long", "field-id": 515},
    {"name": "min_sequence_number", "type": "long", "field-id": 516},
    {"name": "added_snapshot_id", "type": "long", "field-id": 503},
    {"name": "added_files_count", "type": "int", "field-id": 504},
    {"name": "existing_files_count", "type": "int", "field-id": 505},
    {"name": "deleted_files_count", "type": "int", "field-id": 506},
    {"name": "added_rows_count", "type": "long", "field-id": 512},
    {"name": "existing_rows_count", "type": "long", "field-id": 513},
    {"name": "deleted_rows_count", "type": "long", "field-id": 514}
  ]
}"#;

const MANIFEST_ENTRY_AVRO_SCHEMA: &str = r#"{
  "type": "record",
  "name": "manifest_entry",
  "fields": [
    {"name": "status", "type": "int", "field-id": 0},
    {"name": "snapshot_id", "type": ["null", "long"], "default": null, "field-id": 1},
    {"name": "sequence_number", "type": ["null", "long"], "default": null, "field-id": 3},
    {"name": "file_sequence_number", "type": ["null", "long"], "default": null, "field-id": 4},
    {
      "name": "data_file",
      "type": {
        "type": "record",
        "name": "r2",
        "fields": [
          {"name": "content", "type": "int", "field-id": 134},
          {"name": "file_path", "type": "string", "field-id": 100},
          {"name": "file_format", "type": "string", "field-id": 101},
          {
            "name": "partition",
            "type": {"type": "record", "name": "r102", "fields": []},
            "field-id": 102
          },
          {"name": "record_count", "type": "long", "field-id": 103},
          {"name": "file_size_in_bytes", "type": "long", "field-id": 104}
        ]
      },
      "field-id": 2
    }
  ]
}"#;

fn encode_manifest_list_avro(
    manifest_path: &str,
    manifest_length: i64,
    sequence_number: i64,
    snapshot_id: i64,
    parent_snapshot_id: Option<i64>,
    added_files_count: i32,
    added_rows_count: i64,
) -> Result<Vec<u8>> {
    let schema = AvroSchema::parse_str(MANIFEST_LIST_AVRO_SCHEMA)
        .map_err(|e| IceAgeError::Iceberg(format!("manifest-list Avro schema error: {e}")))?;
    let mut writer = AvroWriter::with_codec(&schema, Vec::new(), AvroCodec::Deflate);
    writer
        .add_user_metadata("format-version".to_string(), b"2")
        .map_err(|e| IceAgeError::Iceberg(format!("manifest-list Avro metadata error: {e}")))?;
    writer
        .add_user_metadata(
            "snapshot-id".to_string(),
            snapshot_id.to_string().as_bytes(),
        )
        .map_err(|e| IceAgeError::Iceberg(format!("manifest-list Avro metadata error: {e}")))?;
    writer
        .add_user_metadata(
            "sequence-number".to_string(),
            sequence_number.to_string().as_bytes(),
        )
        .map_err(|e| IceAgeError::Iceberg(format!("manifest-list Avro metadata error: {e}")))?;
    if let Some(pid) = parent_snapshot_id {
        writer
            .add_user_metadata("parent-snapshot-id".to_string(), pid.to_string().as_bytes())
            .map_err(|e| IceAgeError::Iceberg(format!("manifest-list Avro metadata error: {e}")))?;
    }
    let mut rec = apache_avro::types::Record::new(&schema).unwrap();
    rec.put("manifest_path", manifest_path);
    rec.put("manifest_length", manifest_length);
    rec.put("partition_spec_id", 0i32);
    rec.put("content", 0i32);
    rec.put("sequence_number", sequence_number);
    rec.put("min_sequence_number", sequence_number);
    rec.put("added_snapshot_id", snapshot_id);
    rec.put("added_files_count", added_files_count);
    rec.put("existing_files_count", 0i32);
    rec.put("deleted_files_count", 0i32);
    rec.put("added_rows_count", added_rows_count);
    rec.put("existing_rows_count", 0i64);
    rec.put("deleted_rows_count", 0i64);
    writer
        .append(rec)
        .map_err(|e| IceAgeError::Iceberg(format!("manifest-list Avro write failed: {e}")))?;
    writer
        .into_inner()
        .map_err(|e| IceAgeError::Iceberg(format!("manifest-list Avro flush failed: {e}")))
}

fn encode_manifest_avro(
    snapshot_id: i64,
    sequence_number: i64,
    table_schema: &IcebergSchema,
    files: &[(String, i64, i64)],
) -> Result<Vec<u8>> {
    let schema = AvroSchema::parse_str(MANIFEST_ENTRY_AVRO_SCHEMA)
        .map_err(|e| IceAgeError::Iceberg(format!("manifest Avro schema error: {e}")))?;
    let mut writer = AvroWriter::with_codec(&schema, Vec::new(), AvroCodec::Deflate);
    let schema_json = serde_json::to_string(table_schema)?;
    writer
        .add_user_metadata("schema".to_string(), schema_json.as_bytes())
        .map_err(|e| IceAgeError::Iceberg(format!("manifest Avro metadata error: {e}")))?;
    writer
        .add_user_metadata(
            "schema-id".to_string(),
            table_schema.schema_id.to_string().as_bytes(),
        )
        .map_err(|e| IceAgeError::Iceberg(format!("manifest Avro metadata error: {e}")))?;
    writer
        .add_user_metadata("partition-spec".to_string(), b"[]")
        .map_err(|e| IceAgeError::Iceberg(format!("manifest Avro metadata error: {e}")))?;
    writer
        .add_user_metadata("partition-spec-id".to_string(), b"0")
        .map_err(|e| IceAgeError::Iceberg(format!("manifest Avro metadata error: {e}")))?;
    writer
        .add_user_metadata("format-version".to_string(), b"2")
        .map_err(|e| IceAgeError::Iceberg(format!("manifest Avro metadata error: {e}")))?;
    writer
        .add_user_metadata("content".to_string(), b"data")
        .map_err(|e| IceAgeError::Iceberg(format!("manifest Avro metadata error: {e}")))?;
    for (file_path, record_count, file_size_in_bytes) in files {
        let val = apache_avro::types::Value::Record(vec![
            ("status".into(), apache_avro::types::Value::Int(1)),
            (
                "snapshot_id".into(),
                apache_avro::types::Value::Union(
                    1,
                    Box::new(apache_avro::types::Value::Long(snapshot_id)),
                ),
            ),
            (
                "sequence_number".into(),
                apache_avro::types::Value::Union(
                    1,
                    Box::new(apache_avro::types::Value::Long(sequence_number)),
                ),
            ),
            (
                "file_sequence_number".into(),
                apache_avro::types::Value::Union(
                    1,
                    Box::new(apache_avro::types::Value::Long(sequence_number)),
                ),
            ),
            (
                "data_file".into(),
                apache_avro::types::Value::Record(vec![
                    ("content".into(), apache_avro::types::Value::Int(0)),
                    (
                        "file_path".into(),
                        apache_avro::types::Value::String(file_path.clone()),
                    ),
                    (
                        "file_format".into(),
                        apache_avro::types::Value::String("PARQUET".into()),
                    ),
                    (
                        "partition".into(),
                        apache_avro::types::Value::Record(vec![]),
                    ),
                    (
                        "record_count".into(),
                        apache_avro::types::Value::Long(*record_count),
                    ),
                    (
                        "file_size_in_bytes".into(),
                        apache_avro::types::Value::Long(*file_size_in_bytes),
                    ),
                ]),
            ),
        ]);
        writer
            .append_value_ref(&val)
            .map_err(|e| IceAgeError::Iceberg(format!("manifest Avro write failed: {e}")))?;
    }
    writer
        .into_inner()
        .map_err(|e| IceAgeError::Iceberg(format!("manifest Avro flush failed: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::array::{Float64Array, Int64Array, StringArray};
    use object_store::memory::InMemory;

    #[tokio::test]
    async fn parquet_and_avro_manifest_roundtrip() {
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        let schema = Arc::new(ArrowSchema::new(vec![
            ArrowField::new("id", DataType::Int64, false),
            ArrowField::new("sensor", DataType::Utf8, true),
            ArrowField::new("z_score", DataType::Float64, true),
        ]));
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1, 2, 3])),
                Arc::new(StringArray::from(vec!["s1", "s2", "s3"])),
                Arc::new(Float64Array::from(vec![0.5, 3.1, 4.2])),
            ],
        )
        .unwrap();

        let pq_path = "s3://othersite/iot/anomalies/data/part-0.parquet";
        let mut pq_buf = Vec::new();
        {
            let mut w = ArrowWriter::try_new(&mut pq_buf, schema.clone(), None).unwrap();
            w.write(&batch).unwrap();
            w.close().unwrap();
        }
        router.put_bytes(pq_path, pq_buf.clone()).await.unwrap();

        let iceberg_schema = IcebergSchema {
            schema_type: "struct".into(),
            schema_id: 0,
            fields: arrow_schema_to_iceberg_fields(&schema, 1).unwrap(),
        };
        let m_bytes = encode_manifest_avro(
            100,
            1,
            &iceberg_schema,
            &[(pq_path.into(), 3, pq_buf.len() as i64)],
        )
        .unwrap();
        let m_path = "s3://othersite/iot/anomalies/metadata/m0.avro";
        router.put_bytes(m_path, m_bytes.clone()).await.unwrap();

        let ml_bytes =
            encode_manifest_list_avro(m_path, m_bytes.len() as i64, 1, 100, None, 1, 3).unwrap();
        let ml_path = "s3://othersite/iot/anomalies/metadata/snap-100.avro";
        router.put_bytes(ml_path, ml_bytes).await.unwrap();

        let mut refs = BTreeMap::new();
        refs.insert(
            "main".into(),
            SnapshotRef {
                snapshot_id: 100,
                ref_type: "branch".into(),
                max_ref_age_ms: None,
            },
        );
        let meta = TableMetadata {
            format_version: 2,
            table_uuid: "uuid-1".into(),
            location: "s3://othersite/iot/anomalies".into(),
            last_sequence_number: 1,
            last_updated_ms: 0,
            last_column_id: 3,
            current_schema_id: 0,
            schemas: vec![iceberg_schema],
            current_snapshot_id: Some(100),
            snapshots: vec![Snapshot {
                snapshot_id: 100,
                parent_snapshot_id: None,
                sequence_number: 1,
                timestamp_ms: 1000,
                manifest_list: ml_path.into(),
                summary: SnapshotSummary::default(),
                schema_id: Some(0),
            }],
            properties: BTreeMap::new(),
            refs,
            statistics: vec![],
        };

        let scanned = scan_table(&router, &meta, None, None).await.unwrap();
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].num_rows(), 3);

        let limited = scan_table(&router, &meta, Some("main"), Some(2))
            .await
            .unwrap();
        assert_eq!(limited[0].num_rows(), 2);
    }

    #[test]
    fn manifest_avro_includes_iceberg_v2_user_metadata() {
        let schema = ArrowSchema::new(vec![
            ArrowField::new("id", DataType::Int64, false),
            ArrowField::new("name", DataType::Utf8, true),
        ]);
        let iceberg_schema = IcebergSchema {
            schema_type: "struct".into(),
            schema_id: 3,
            fields: arrow_schema_to_iceberg_fields(&schema, 1).unwrap(),
        };
        let bytes = encode_manifest_avro(
            42,
            1,
            &iceberg_schema,
            &[("s3://warehouse/ns/t/data/part-0.parquet".into(), 10, 512)],
        )
        .unwrap();

        let reader = AvroReader::new(Cursor::new(bytes.as_slice())).unwrap();
        let meta = reader.user_metadata();
        assert_eq!(
            std::str::from_utf8(meta.get("schema-id").unwrap()).unwrap(),
            "3"
        );
        assert_eq!(
            std::str::from_utf8(meta.get("partition-spec").unwrap()).unwrap(),
            "[]"
        );
        assert_eq!(
            std::str::from_utf8(meta.get("partition-spec-id").unwrap()).unwrap(),
            "0"
        );
        assert_eq!(
            std::str::from_utf8(meta.get("format-version").unwrap()).unwrap(),
            "2"
        );
        assert_eq!(
            std::str::from_utf8(meta.get("content").unwrap()).unwrap(),
            "data"
        );
        let schema_str = std::str::from_utf8(meta.get("schema").unwrap()).unwrap();
        let parsed_schema: IcebergSchema = serde_json::from_str(schema_str).unwrap();
        assert_eq!(parsed_schema.schema_id, 3);
        assert_eq!(parsed_schema.fields.len(), 2);
        assert_eq!(parsed_schema.fields[0].name, "id");
        assert_eq!(parsed_schema.fields[1].name, "name");
    }

    #[tokio::test]
    async fn find_code_walks_compaction_and_detects_unmanaged_and_stripped() {
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://warehouse/", mem);

        let mut props = BTreeMap::new();
        props.insert("sha256".into(), "deadbeef".into());
        let blob = Blob::new_table_code(1, 1, b"bundle-tar".to_vec(), props);
        let (puffin_bytes, footer_sz) = puffin::write(&[blob.clone()], "iceage 0.1").unwrap();
        let stats_path = "s3://warehouse/story/anomalies/metadata/1.stats";
        router
            .put_bytes(stats_path, puffin_bytes.clone())
            .await
            .unwrap();

        let meta = TableMetadata {
            format_version: 2,
            table_uuid: "u".into(),
            location: "s3://warehouse/story/anomalies".into(),
            last_sequence_number: 3,
            last_updated_ms: 0,
            last_column_id: 1,
            current_schema_id: 0,
            schemas: vec![],
            current_snapshot_id: Some(2),
            snapshots: vec![
                Snapshot {
                    snapshot_id: 1,
                    parent_snapshot_id: None,
                    sequence_number: 1,
                    timestamp_ms: 100,
                    manifest_list: "".into(),
                    summary: SnapshotSummary {
                        operation: Some("overwrite".into()),
                        additional_properties: BTreeMap::new(),
                    },
                    schema_id: Some(0),
                },
                Snapshot {
                    snapshot_id: 2,
                    parent_snapshot_id: Some(1),
                    sequence_number: 2,
                    timestamp_ms: 200,
                    manifest_list: "".into(),
                    summary: SnapshotSummary {
                        operation: Some("replace".into()),
                        additional_properties: BTreeMap::new(),
                    },
                    schema_id: Some(0),
                },
                Snapshot {
                    snapshot_id: 3,
                    parent_snapshot_id: Some(2),
                    sequence_number: 3,
                    timestamp_ms: 300,
                    manifest_list: "".into(),
                    summary: SnapshotSummary {
                        operation: Some("append".into()),
                        additional_properties: BTreeMap::new(),
                    },
                    schema_id: Some(0),
                },
                Snapshot {
                    snapshot_id: 4,
                    parent_snapshot_id: Some(3),
                    sequence_number: 4,
                    timestamp_ms: 400,
                    manifest_list: "".into(),
                    summary: SnapshotSummary {
                        operation: Some("overwrite".into()),
                        additional_properties: BTreeMap::from([(SUMMARY_SHA.into(), "abc".into())]),
                    },
                    schema_id: Some(0),
                },
            ],
            properties: BTreeMap::new(),
            refs: BTreeMap::new(),
            statistics: vec![build_statistics_file_metadata(
                1,
                stats_path,
                puffin_bytes.len(),
                footer_sz,
                &[blob],
            )],
        };

        // Snapshot 2 (replace compaction) inherits snapshot 1's code
        let found = find_code(&router, &meta, Some(2)).await.unwrap().unwrap();
        assert_eq!(found.snapshot_id, 1);

        // Snapshot 3 (append without code) -> UnmanagedWrite
        assert_eq!(
            find_code(&router, &meta, Some(3))
                .await
                .unwrap()
                .unwrap_err(),
            NoCodeReason::UnmanagedWrite(3)
        );

        // Snapshot 4 (has table-code.sha256 in summary but no stats file) -> StrippedStats
        assert_eq!(
            find_code(&router, &meta, Some(4))
                .await
                .unwrap()
                .unwrap_err(),
            NoCodeReason::StrippedStats(4)
        );
    }

    #[test]
    fn align_batches_pads_missing_columns() {
        let target = Arc::new(ArrowSchema::new(vec![
            ArrowField::new("a", DataType::Int64, true),
            ArrowField::new("b", DataType::Utf8, true),
        ]));
        let input = RecordBatch::try_new(
            Arc::new(ArrowSchema::new(vec![ArrowField::new(
                "a",
                DataType::Int32,
                false,
            )])),
            vec![Arc::new(arrow::array::Int32Array::from(vec![10, 20]))],
        )
        .unwrap();
        let aligned = align_batches_to_schema(&[input], target).unwrap();
        assert_eq!(aligned[0].num_columns(), 2);
        assert_eq!(aligned[0].column(0).data_type(), &DataType::Int64);
        assert_eq!(aligned[0].column(1).null_count(), 2);
    }

    #[tokio::test]
    #[ignore = "requires live site-a (18181) and MinIO (19000)"]
    async fn live_sail_parquet_metadata_reads_story_anomalies() {
        use crate::routes::{StorageProvider, StorageRouteConfig};
        let rest = IcebergRestClient::new("http://127.0.0.1:18181", "none", serde_json::json!({}));
        let router = StorageRouter::new(vec![StorageRouteConfig {
            id: "wh".into(),
            name: "wh".into(),
            scheme: "s3".into(),
            prefix: "s3://warehouse/".into(),
            provider: StorageProvider::Minio,
            config_json: serde_json::json!({
                "endpoint": "http://127.0.0.1:19000",
                "region": "us-east-1",
                "bucket_name": "warehouse",
                "allow_http": true,
                "path_style": true,
            }),
            credentials_json: serde_json::json!({
                "access_key_id": "admin",
                "secret_access_key": "password",
            }),
            created_at: String::new(),
        }]);
        let loaded = rest.load_table_fqn("story.anomalies").await.unwrap();
        let batches = scan_table(&router, &loaded.metadata, Some("main"), Some(5))
            .await
            .unwrap();
        let rows: usize = batches.iter().map(|b| b.num_rows()).sum();
        assert!(rows > 0, "expected rows from story.anomalies");
    }
}
