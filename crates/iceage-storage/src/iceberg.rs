use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Cursor;
use std::sync::Arc;

use apache_avro::{
    Codec as AvroCodec, Reader as AvroReader, Schema as AvroSchema, Writer as AvroWriter,
};
use arrow::array::{new_null_array, Array, ArrayRef, AsArray, RecordBatch};
use arrow::compute::cast_with_options;
use arrow::datatypes::{DataType, Field as ArrowField, Schema as ArrowSchema, TimeUnit};
use chrono::Utc;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::arrow::ArrowWriter;
use parquet::file::properties::WriterProperties;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use iceage_core::puffin::{
    self, build_statistics_file_metadata_raw, Blob, RawBlob, StatisticsFileMetadata,
    RUSTLAKE_TABLE_CODE_V1,
};
use iceage_core::security::validate_identifier;
use iceage_core::{IceAgeError, Result};

use crate::partition::{self, PartitionKey, PartitionMetadata, ResolvedSpec};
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
    /// Partition specs (`partition-specs`, `default-spec-id`, v1 `partition-spec`).
    #[serde(flatten)]
    pub partitioning: PartitionMetadata,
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

/// Commit requirement the REST spec uses to assert that a ref does not exist.
fn absent_ref_requirement(ref_name: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "assert-ref-snapshot-id",
        "ref": ref_name,
        "snapshot-id": serde_json::Value::Null,
    })
}

/// Say what a 409 on a create-ref commit means; other errors pass through.
fn ref_exists_conflict(e: IceAgeError, kind: &str, name: &str, fqn: &str) -> IceAgeError {
    match e {
        IceAgeError::Conflict(msg) => IceAgeError::Conflict(format!(
            "{kind} {name:?} already exists on {fqn} (or was created concurrently); nothing was changed ({msg})"
        )),
        other => other,
    }
}

/// Percent-encode one URL path segment: everything but the RFC 3986 unreserved characters.
pub(crate) fn percent_encode_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Catalog settings resolved from the Iceberg REST config handshake (`GET /v1/config`).
///
/// The REST spec (`open-api/rest-catalog-open-api.yaml`, path `/v1/config`) says clients
/// "should first call this route", and that the final configuration is built by taking the
/// server `defaults`, then the client's own properties, then the server `overrides`. The
/// reference Java client then reads `uri` and `prefix` from that merged map
/// (`RESTSessionCatalog.initialize`, `ResourcePaths.forCatalogProperties`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedCatalogConfig {
    /// Base URI after merging (an `overrides.uri` replaces the configured one).
    pub base_url: String,
    /// Path prefix inserted after `/v1/` on every catalog route, when the server sets one.
    pub prefix: Option<String>,
    /// Merged property map: defaults < client properties < overrides.
    pub properties: BTreeMap<String, String>,
    /// `false` when the server did not answer `/v1/config` and IceAge fell back to no prefix.
    pub from_server: bool,
}

/// Merge the server's `defaults` and `overrides` around the client properties, in the order the
/// REST spec gives for `GET /v1/config`.
pub fn merge_catalog_config(
    config: &serde_json::Value,
    client_props: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    fn string_map(v: Option<&serde_json::Value>) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        if let Some(obj) = v.and_then(|v| v.as_object()) {
            for (k, v) in obj {
                match v {
                    serde_json::Value::Null => {}
                    serde_json::Value::String(s) => {
                        out.insert(k.clone(), s.clone());
                    }
                    other => {
                        out.insert(k.clone(), other.to_string());
                    }
                }
            }
        }
        out
    }
    let mut merged = string_map(config.get("defaults"));
    merged.extend(client_props.iter().map(|(k, v)| (k.clone(), v.clone())));
    merged.extend(string_map(config.get("overrides")));
    merged
}

#[derive(Debug, Clone)]
pub struct IcebergRestClient {
    base_url: String,
    warehouse: Option<String>,
    auth_type: String,
    auth_config: serde_json::Value,
    http: Client,
    /// Shared by clones, so the config handshake runs once per logical client.
    resolved: Arc<tokio::sync::OnceCell<ResolvedCatalogConfig>>,
    /// Table (`ns.table`) -> snapshot that builds must read instead of `main`: the pins of the
    /// watched tables in this catalog. Empty for most clients.
    input_pins: Arc<BTreeMap<String, i64>>,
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
            warehouse: None,
            auth_type: auth_type.into(),
            auth_config,
            http: Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .expect("reqwest client"),
            resolved: Arc::new(tokio::sync::OnceCell::new()),
            input_pins: Arc::new(BTreeMap::new()),
        }
    }

    /// Builds that read one of these tables (`ns.table` -> snapshot id) read the given snapshot
    /// instead of the current one. The server sets it from the pins of the watched tables, so
    /// a snapshot held by a watch never reaches a table IceAge builds.
    pub fn with_input_pins(mut self, pins: BTreeMap<String, i64>) -> Self {
        self.input_pins = Arc::new(pins);
        self
    }

    /// The pinned snapshot for `fqn`, if a watch pins it.
    pub fn input_pin(&self, fqn: &str) -> Option<i64> {
        self.input_pins.get(fqn).copied()
    }

    /// Set the warehouse sent to `GET /v1/config?warehouse=...`. Hosted catalogs (Cloudflare
    /// Basin Catalog, Polaris, Glue, Unity) use it to pick the catalog and answer with a prefix.
    /// An empty string means "no warehouse".
    pub fn with_warehouse(mut self, warehouse: impl Into<String>) -> Self {
        let w = warehouse.into();
        let w = w.trim();
        self.warehouse = (!w.is_empty()).then(|| w.to_string());
        self.resolved = Arc::new(tokio::sync::OnceCell::new());
        self
    }

    /// The URI IceAge was configured with (before any `overrides.uri` from the server).
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn warehouse(&self) -> Option<&str> {
        self.warehouse.as_deref()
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

    async fn send_text(
        &self,
        req: reqwest::RequestBuilder,
    ) -> Result<(reqwest::StatusCode, String)> {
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
        Ok((status, text))
    }

    async fn send_json<T: for<'de> Deserialize<'de>>(
        &self,
        req: reqwest::RequestBuilder,
    ) -> Result<T> {
        let (status, text) = self.send_text(req).await?;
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

    fn config_request(&self) -> reqwest::RequestBuilder {
        let url = format!("{}/v1/config", self.base_url);
        let mut req = self.http.get(url);
        if let Some(w) = &self.warehouse {
            req = req.query(&[("warehouse", w.as_str())]);
        }
        req
    }

    /// Raw `GET /v1/config` response (sends `warehouse` when one is set).
    pub async fn get_config(&self) -> Result<serde_json::Value> {
        self.send_json(self.config_request()).await
    }

    /// The catalog configuration from the config handshake, fetched once per client (clones
    /// share it). A failed fetch is not cached, so the next call retries.
    pub async fn resolved_config(&self) -> Result<&ResolvedCatalogConfig> {
        self.resolved
            .get_or_try_init(|| self.fetch_resolved_config())
            .await
    }

    async fn fetch_resolved_config(&self) -> Result<ResolvedCatalogConfig> {
        let mut client_props = BTreeMap::new();
        client_props.insert("uri".to_string(), self.base_url.clone());
        if let Some(w) = &self.warehouse {
            client_props.insert("warehouse".to_string(), w.clone());
        }

        let (status, text) = self.send_text(self.config_request()).await?;
        let code = status.as_u16();
        if !status.is_success() {
            // Old fixtures and some proxies do not serve /v1/config. Keep working without a
            // prefix, as IceAge did before the handshake existed. Auth failures (401/403) and
            // server errors still fail loudly.
            if matches!(code, 400 | 404 | 405 | 501) {
                // Keep the server's reason: Cloudflare Basin Catalog, for example, answers 400
                // "Warehouse name missing" when no warehouse is configured.
                let reason: String = iceage_core::security::redact_secrets(text.trim())
                    .chars()
                    .take(300)
                    .collect();
                tracing::warn!(
                    uri = %self.base_url,
                    status = code,
                    reason = %reason,
                    "Iceberg REST GET /v1/config failed; continuing without a catalog prefix"
                );
                return Ok(ResolvedCatalogConfig {
                    base_url: self.base_url.clone(),
                    prefix: None,
                    properties: client_props,
                    from_server: false,
                });
            }
            return Err(IceAgeError::Iceberg(format!(
                "Iceberg REST HTTP {code} on GET /v1/config: {text}"
            )));
        }
        let config: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| IceAgeError::Iceberg(format!("invalid /v1/config JSON ({e}): {text}")))?;

        let properties = merge_catalog_config(&config, &client_props);
        let base_url = properties
            .get("uri")
            .map(|u| u.trim().trim_end_matches('/').to_string())
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| self.base_url.clone());
        if base_url != self.base_url {
            let parsed = url::Url::parse(&base_url).map_err(|e| {
                IceAgeError::Iceberg(format!(
                    "catalog /v1/config returned an invalid uri override {base_url:?}: {e}"
                ))
            })?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(IceAgeError::Iceberg(format!(
                    "catalog /v1/config returned a non-HTTP uri override {base_url:?}"
                )));
            }
        }
        let prefix = properties
            .get("prefix")
            .map(|p| p.trim().trim_matches('/').to_string())
            .filter(|p| !p.is_empty());
        if let Some(p) = &prefix {
            if p.split('/').any(|seg| seg == ".." || seg == ".") {
                return Err(IceAgeError::Iceberg(format!(
                    "catalog /v1/config returned an invalid prefix {p:?}"
                )));
            }
        }
        Ok(ResolvedCatalogConfig {
            base_url,
            prefix,
            properties,
            from_server: true,
        })
    }

    /// Build `{uri}/v1/{prefix}/{path}` (or `{uri}/v1/{path}` when the server set no prefix),
    /// the route shape every catalog endpoint uses in the REST spec. `path` has no leading `/`.
    pub async fn route_url(&self, path: &str) -> Result<String> {
        let cfg = self.resolved_config().await?;
        let path = path.trim_start_matches('/');
        Ok(match &cfg.prefix {
            Some(prefix) => format!("{}/v1/{prefix}/{path}", cfg.base_url),
            None => format!("{}/v1/{path}", cfg.base_url),
        })
    }

    /// Build `namespaces/{encoded namespace}{rest}` as a catalog route. A multi-level namespace
    /// (`a.b`) joins its levels with the separator the REST spec defines for URL paths: the unit
    /// separator `0x1F`, sent as `%1F`. A catalog may advertise another one in `GET /v1/config`
    /// as `namespace-separator` (already percent-encoded, as the Java client treats it).
    /// Each level is percent-encoded, so a reserved character cannot change the route.
    async fn ns_route(&self, ns: &str, rest: &str) -> Result<String> {
        let sep = self
            .resolved_config()
            .await?
            .properties
            .get("namespace-separator")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("%1F")
            .to_string();
        let encoded = ns
            .split('.')
            .map(percent_encode_segment)
            .collect::<Vec<_>>()
            .join(&sep);
        self.route_url(&format!("namespaces/{encoded}{rest}")).await
    }

    pub async fn list_namespaces(&self) -> Result<Vec<Vec<String>>> {
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            namespaces: Vec<Vec<String>>,
        }
        let url = self.route_url("namespaces").await?;
        let r: Resp = self.send_json(self.http.get(url)).await?;
        Ok(r.namespaces)
    }

    pub async fn create_namespace(
        &self,
        ns: &str,
        properties: BTreeMap<String, String>,
    ) -> Result<()> {
        let url = self.route_url("namespaces").await?;
        let parts: Vec<&str> = ns.split('.').collect();
        let body = serde_json::json!({
            "namespace": parts,
            "properties": properties,
        });
        let _: serde_json::Value = self.send_json(self.http.post(url).json(&body)).await?;
        Ok(())
    }

    pub async fn drop_namespace(&self, ns: &str) -> Result<()> {
        let url = self.ns_route(ns, "").await?;
        self.send_empty(self.http.delete(url)).await
    }

    pub async fn list_tables(&self, ns: &str) -> Result<Vec<TableIdent>> {
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            identifiers: Vec<TableIdent>,
        }
        let url = self.ns_route(ns, "/tables").await?;
        let r: Resp = self.send_json(self.http.get(url)).await?;
        Ok(r.identifiers)
    }

    pub async fn load_table(&self, ns: &str, table: &str) -> Result<LoadTableResponse> {
        let url = self
            .ns_route(ns, &format!("/tables/{}", percent_encode_segment(table)))
            .await?;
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
        let url = self.ns_route(ns, "/tables").await?;
        self.send_json(self.http.post(url).json(req)).await
    }

    pub async fn drop_table(&self, ns: &str, table: &str, purge: bool) -> Result<()> {
        let url = self
            .ns_route(
                ns,
                &format!(
                    "/tables/{}?purgeRequested={purge}",
                    percent_encode_segment(table)
                ),
            )
            .await?;
        self.send_empty(self.http.delete(url)).await
    }

    pub async fn register_table(
        &self,
        ns: &str,
        name: &str,
        metadata_location: &str,
    ) -> Result<LoadTableResponse> {
        let url = self.ns_route(ns, "/register").await?;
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
        let url = self
            .ns_route(ns, &format!("/tables/{}", percent_encode_segment(table)))
            .await?;
        self.send_json(self.http.post(url).json(req)).await
    }

    pub async fn list_views(&self, ns: &str) -> Result<Vec<TableIdent>> {
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            identifiers: Vec<TableIdent>,
        }
        let url = self.ns_route(ns, "/views").await?;
        match self.send_json::<Resp>(self.http.get(url)).await {
            Ok(r) => Ok(r.identifiers),
            Err(IceAgeError::NotFound(_)) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    pub async fn load_view(&self, ns: &str, view: &str) -> Result<serde_json::Value> {
        let url = self
            .ns_route(ns, &format!("/views/{}", percent_encode_segment(view)))
            .await?;
        self.send_json(self.http.get(url)).await
    }

    pub async fn create_view(
        &self,
        ns: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let url = self.ns_route(ns, "/views").await?;
        self.send_json(self.http.post(url).json(body)).await
    }

    /// Commit updates to a view (`POST .../views/{view}`), for example a new view version.
    pub async fn commit_view(
        &self,
        ns: &str,
        view: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let url = self
            .ns_route(ns, &format!("/views/{}", percent_encode_segment(view)))
            .await?;
        self.send_json(self.http.post(url).json(body)).await
    }

    pub async fn drop_view(&self, ns: &str, view: &str) -> Result<()> {
        let url = self
            .ns_route(ns, &format!("/views/{}", percent_encode_segment(view)))
            .await?;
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
            // `snapshot-id: null` asserts the ref does not exist, so an existing branch or tag
            // of that name is never re-pointed (and a concurrent create loses with a 409).
            requirements: vec![absent_ref_requirement(branch)],
            updates: vec![serde_json::json!({
                "action": "set-snapshot-ref",
                "ref-name": branch,
                "type": "branch",
                "snapshot-id": target_snap,
            })],
        };
        self.commit_table(&ns, &table, &req)
            .await
            .map_err(|e| ref_exists_conflict(e, "branch", branch, fqn))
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
            requirements: vec![absent_ref_requirement(tag)],
            updates: vec![update],
        };
        self.commit_table(&ns, &table, &req)
            .await
            .map_err(|e| ref_exists_conflict(e, "tag", tag, fqn))
    }

    pub async fn fast_forward_branch(
        &self,
        fqn: &str,
        branch: &str,
        expected_main_snapshot: Option<i64>,
    ) -> Result<CommitTableResponse> {
        self.fast_forward_inner(fqn, branch, expected_main_snapshot.map(Some), None)
            .await
    }

    /// Fast-forward `main` to a branch that was built and checked (a PR, a scheduled or
    /// downstream build). Both refs are asserted in the same commit:
    /// - `main` must be at `expected_main` (`None`: `main` must not exist yet);
    /// - `branch` must still be at `reviewed_head`, so a write to the branch after it was
    ///   checked (by any engine) is never merged unreviewed.
    ///
    /// Either mismatch is an [`IceAgeError::Conflict`] and nothing moves.
    pub async fn fast_forward_reviewed(
        &self,
        fqn: &str,
        branch: &str,
        expected_main: Option<i64>,
        reviewed_head: i64,
    ) -> Result<CommitTableResponse> {
        self.fast_forward_inner(fqn, branch, Some(expected_main), Some(reviewed_head))
            .await
    }

    /// `expect_main`: `None` asserts nothing about `main`; `Some(None)` asserts it is absent.
    async fn fast_forward_inner(
        &self,
        fqn: &str,
        branch: &str,
        expect_main: Option<Option<i64>>,
        reviewed_head: Option<i64>,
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
        if let Some(head) = reviewed_head {
            if branch_snap != head {
                return Err(IceAgeError::Conflict(format!(
                    "branch {branch} on {fqn} moved after it was checked (checked {head}, now {branch_snap}); not merged"
                )));
            }
        }
        let mut reqs = Vec::new();
        if let Some(expected) = expect_main {
            reqs.push(serde_json::json!({
                "type": "assert-ref-snapshot-id",
                "ref": "main",
                "snapshot-id": expected,
            }));
        }
        if let Some(head) = reviewed_head {
            reqs.push(serde_json::json!({
                "type": "assert-ref-snapshot-id",
                "ref": branch,
                "snapshot-id": head,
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

    /// Loads `fqn` and checks that `branch` may be dropped: never `main`, never a tag. Returns the
    /// ref's current snapshot, or `None` when the ref does not exist. Every drop path (REST and
    /// Spark Connect) calls this first.
    pub async fn check_branch_droppable(&self, fqn: &str, branch: &str) -> Result<Option<i64>> {
        refuse_protected_ref_name(branch)?;
        let (ns, table) = TableIdent::parse(fqn)?;
        let loaded = self.load_table(&ns, &table).await?;
        droppable_branch_snapshot(&loaded.metadata, fqn, branch)
    }

    pub async fn drop_branch(&self, fqn: &str, branch: &str) -> Result<CommitTableResponse> {
        let current = self.check_branch_droppable(fqn, branch).await?;
        let (ns, table) = TableIdent::parse(fqn)?;
        // If the ref moved or was replaced since the check, the catalog rejects the commit.
        let requirements = current
            .map(|snap| {
                vec![serde_json::json!({
                    "type": "assert-ref-snapshot-id",
                    "ref": branch,
                    "snapshot-id": snap,
                })]
            })
            .unwrap_or_default();
        let req = CommitTableRequest {
            requirements,
            updates: vec![serde_json::json!({
                "action": "remove-snapshot-ref",
                "ref-name": branch,
            })],
        };
        self.commit_table(&ns, &table, &req).await
    }

    /// Drops `branch` only if it still points at `expected_snapshot_id`. The catalog refuses the
    /// commit (409) when the branch has moved, so a branch someone else wrote to in the meantime
    /// is kept.
    pub async fn drop_branch_at(
        &self,
        fqn: &str,
        branch: &str,
        expected_snapshot_id: i64,
    ) -> Result<CommitTableResponse> {
        validate_identifier(branch, false)?;
        if branch == "main" {
            return Err(IceAgeError::InvalidInput(
                "cannot drop 'main' branch".into(),
            ));
        }
        let (ns, table) = TableIdent::parse(fqn)?;
        let req = CommitTableRequest {
            requirements: vec![serde_json::json!({
                "type": "assert-ref-snapshot-id",
                "ref": branch,
                "snapshot-id": expected_snapshot_id,
            })],
            updates: vec![serde_json::json!({
                "action": "remove-snapshot-ref",
                "ref-name": branch,
            })],
        };
        self.commit_table(&ns, &table, &req).await
    }

    /// Point `main` back at `snapshot_id`.
    ///
    /// With `expected_main = Some(id)` the commit carries `assert-ref-snapshot-id` for `main`, so
    /// the catalog refuses it if another writer moved `main` after the caller decided what to roll
    /// back; the refusal comes back as [`IceAgeError::Conflict`] naming both snapshots, and the
    /// newer commit is kept.
    pub async fn rollback_to_snapshot(
        &self,
        fqn: &str,
        snapshot_id: i64,
        expected_main: Option<i64>,
    ) -> Result<CommitTableResponse> {
        let (ns, table) = TableIdent::parse(fqn)?;
        let loaded = self.load_table(&ns, &table).await?;
        if loaded.metadata.snapshot_by_id(snapshot_id).is_none() {
            return Err(IceAgeError::NotFound(format!(
                "snapshot {snapshot_id} not found on {fqn}"
            )));
        }
        let current_main = loaded.metadata.refs.get("main").map(|r| r.snapshot_id);
        if let Some(expected) = expected_main {
            if current_main != Some(expected) {
                return Err(rollback_refused(fqn, expected, current_main));
            }
        }
        let mut updates = vec![serde_json::json!({
            "action": "set-snapshot-ref",
            "ref-name": "main",
            "type": "branch",
            "snapshot-id": snapshot_id,
        })];
        updates.extend(schema_update_for(&loaded.metadata, snapshot_id));
        let requirements = expected_main
            .map(|expected| {
                vec![serde_json::json!({
                    "type": "assert-ref-snapshot-id",
                    "ref": "main",
                    "snapshot-id": expected,
                })]
            })
            .unwrap_or_default();
        let req = CommitTableRequest {
            requirements,
            updates,
        };
        match self.commit_table(&ns, &table, &req).await {
            Err(IceAgeError::Conflict(_)) if expected_main.is_some() => {
                let now = self
                    .load_table(&ns, &table)
                    .await
                    .ok()
                    .and_then(|l| l.metadata.refs.get("main").map(|r| r.snapshot_id));
                Err(rollback_refused(
                    fqn,
                    expected_main.unwrap_or_default(),
                    now,
                ))
            }
            other => other,
        }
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
    /// This is [`Self::align_arrow_to_schema`] with `make_current = true`, minus the record of
    /// what it changed: a caller that may need to undo the current-schema change (see
    /// [`Self::undo_current_schema_change`]) calls `align_arrow_to_schema` instead.
    pub async fn align_arrow_to_table(
        &self,
        fqn: &str,
        batches: &[RecordBatch],
    ) -> Result<(LoadTableResponse, Vec<RecordBatch>)> {
        let a = self.align_arrow_to_schema(fqn, batches, true).await?;
        Ok((a.loaded, a.aligned))
    }

    /// Find or add the schema matching the columns of `batches` (by name) and cast the batches
    /// to it. With `make_current`, the table's current schema is pointed at it (writers that go
    /// through an engine, and writes to `main`, need that); without, the schema is only added, so
    /// a write to another branch can record it as its snapshot's `schema-id` without touching the
    /// current schema that `main`'s readers and concurrent writers see.
    ///
    /// Field ids are reused by column name only from the current schema and from schemas with a
    /// higher `schema-id`, which are schemas added for writes on other branches that have not
    /// become current (reusing them keeps ids stable when the same branch is rebuilt). A column
    /// found only in older schemas was dropped; writing it again adds a new column with a new id
    /// and never reuses the old one, so files written before the drop do not show their old
    /// values again. Iceberg spec, "Schema Evolution": added columns get a new id, and ids are
    /// never reused.
    ///
    /// The commit asserts the last assigned field id (when it adds a schema) and the current
    /// schema id (when it changes the current schema), so a concurrent schema change makes it
    /// fail instead of being overwritten.
    pub async fn align_arrow_to_schema(
        &self,
        fqn: &str,
        batches: &[RecordBatch],
        make_current: bool,
    ) -> Result<AlignedWrite> {
        let input_schema = batches
            .first()
            .map(|b| b.schema())
            .unwrap_or_else(|| Arc::new(ArrowSchema::empty()));

        let (mut loaded, created) = match self.load_table_fqn(fqn).await {
            Ok(tbl) => (tbl, false),
            Err(IceAgeError::NotFound(_)) => (
                self.create_table_from_arrow(fqn, &input_schema, BTreeMap::new())
                    .await?,
                true,
            ),
            Err(e) => return Err(e),
        };
        let prior_current = (!created).then_some(loaded.metadata.current_schema_id);

        let wanted: Vec<String> = input_schema
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .collect();
        let wanted_set: HashSet<&str> = wanted.iter().map(String::as_str).collect();
        let meta = &loaded.metadata;
        // The Iceberg type each input column would be written as; `None` when it has no direct
        // Iceberg type (the column is then cast to the table's type, as before).
        let written: BTreeMap<&str, serde_json::Value> = input_schema
            .fields()
            .iter()
            .filter_map(|f| {
                arrow_type_to_iceberg_json(f.data_type())
                    .ok()
                    .map(|t| (f.name().as_str(), t))
            })
            .collect();
        // A schema can take the write as it is when it has exactly the input's columns, and
        // each column's type is the written type or a wider one of the same kind (so the cast
        // loses nothing).
        let same_names = |s: &IcebergSchema| {
            s.fields.len() == wanted_set.len()
                && s.fields.iter().all(|f| {
                    wanted_set.contains(f.name.as_str())
                        && written.get(f.name.as_str()).is_none_or(|w| {
                            matches!(
                                type_fit(&f.field_type, w),
                                TypeFit::Same | TypeFit::Narrower
                            )
                        })
                })
        };

        // Which schemas may lend field ids or be reused as they are: the current schema and the
        // ones added after it (see the doc comment of this function). A column that only older
        // schemas have was dropped, so it must come back with a new id.
        let current_id = meta.current_schema_id;
        let reusable = |s: &&IcebergSchema| s.schema_id >= current_id;

        // Prefer the current schema, then the newest later schema with the same column names.
        let existing_id = if input_schema.fields().is_empty()
            || meta.current_schema().map(same_names).unwrap_or(false)
        {
            Some(current_id)
        } else {
            meta.schemas
                .iter()
                .filter(reusable)
                .filter(|s| same_names(s))
                .map(|s| s.schema_id)
                .max()
        };

        let mut updates = Vec::new();
        let mut requirements = Vec::new();
        let mut added_fields: Option<Vec<IcebergField>> = None;
        let target_schema_id = match existing_id {
            Some(id) => id,
            None => {
                // Reuse field id/type/required by name from the reusable schemas, newest last.
                let mut by_name: BTreeMap<&str, &IcebergField> = BTreeMap::new();
                let mut ordered: Vec<&IcebergSchema> =
                    meta.schemas.iter().filter(reusable).collect();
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
                let mut refused = Vec::new();
                for af in input_schema.fields() {
                    match by_name.get(af.name().as_str()) {
                        Some(existing) => {
                            let mut field = (*existing).clone();
                            if let Some(w) = written.get(af.name().as_str()) {
                                match type_fit(&existing.field_type, w) {
                                    TypeFit::Same | TypeFit::Narrower => {}
                                    // Iceberg type promotion keeps the field id.
                                    TypeFit::Promote => field.field_type = w.clone(),
                                    TypeFit::Incompatible => refused.push(format!(
                                        "{:?}: the table stores {} and this write produces {}",
                                        af.name(),
                                        type_label(&existing.field_type),
                                        type_label(w)
                                    )),
                                }
                            }
                            fields.push(field);
                        }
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
                if !refused.is_empty() {
                    return Err(IceAgeError::InvalidInput(format!(
                        "table {fqn}: column type changed in a way Iceberg cannot apply in \
                         place ({}). Iceberg can only widen int to long, float to double, or a \
                         decimal's precision. Nothing was written: keep the old type in the code, \
                         or write the new type to a new column",
                        refused.join("; ")
                    )));
                }
                let new_id = meta.schemas.iter().map(|s| s.schema_id).max().unwrap_or(0) + 1;
                requirements.push(serde_json::json!({
                    "type": "assert-last-assigned-field-id",
                    "last-assigned-field-id": meta.last_column_id,
                }));
                updates.push(serde_json::json!({
                    "action": "add-schema",
                    "schema": IcebergSchema {
                        schema_type: "struct".into(),
                        schema_id: new_id,
                        fields: fields.clone(),
                    },
                    "last-column-id": next_id - 1,
                }));
                added_fields = Some(fields);
                new_id
            }
        };
        let set_current = make_current && target_schema_id != meta.current_schema_id
            || make_current && added_fields.is_some();
        if set_current {
            requirements.push(serde_json::json!({
                "type": "assert-current-schema-id",
                "current-schema-id": meta.current_schema_id,
            }));
            updates.push(serde_json::json!({
                "action": "set-current-schema",
                "schema-id": if existing_id.is_some() { target_schema_id } else { -1 },
            }));
        }
        let mut schema_id = target_schema_id;
        if !updates.is_empty() {
            let (ns, table) = TableIdent::parse(fqn)?;
            let commit = self
                .commit_table(
                    &ns,
                    &table,
                    &CommitTableRequest {
                        requirements,
                        updates,
                    },
                )
                .await?;
            loaded.metadata = commit.metadata;
            if let Some(fields) = &added_fields {
                // The catalog may give the added schema another id (or reuse an equal one).
                schema_id = if set_current {
                    loaded.metadata.current_schema_id
                } else {
                    loaded
                        .metadata
                        .schemas
                        .iter()
                        .filter(|s| {
                            s.fields.len() == fields.len()
                                && s.fields
                                    .iter()
                                    .zip(fields)
                                    .all(|(a, b)| {
                                        a.id == b.id
                                            && a.name == b.name
                                            && a.required == b.required
                                            && a.field_type == b.field_type
                                    })
                        })
                        .map(|s| s.schema_id)
                        .max()
                        .ok_or_else(|| {
                            IceAgeError::Iceberg(format!(
                                "table {fqn}: the schema just added is missing from the catalog's reply"
                            ))
                        })?
                };
            }
        }

        let target_iceberg_schema = loaded
            .metadata
            .schemas
            .iter()
            .find(|s| s.schema_id == schema_id)
            .ok_or_else(|| {
                IceAgeError::Iceberg(format!("table {fqn} missing schema {schema_id}"))
            })?;
        let target_arrow = Arc::new(iceberg_schema_to_arrow(target_iceberg_schema)?);
        let aligned = align_batches_to_schema(batches, target_arrow)?;
        let changed_current = set_current
            .then_some(())
            .and(prior_current)
            .is_some_and(|p| p != loaded.metadata.current_schema_id);
        Ok(AlignedWrite {
            loaded,
            aligned,
            schema_id,
            prior_current,
            changed_current,
        })
    }

    /// Undo the current-schema change an [`AlignedWrite`] made, if it made one: set the current
    /// schema back to `prior_current`, asserting it is still the one the alignment set. If
    /// anything changed the schema since (another writer, a user), the catalog refuses and the
    /// newer schema is kept (logged, not an error).
    pub async fn undo_current_schema_change(&self, fqn: &str, a: &AlignedWrite) {
        let (Some(prior), true) = (a.prior_current, a.changed_current) else {
            return;
        };
        let res = match TableIdent::parse(fqn) {
            Ok((ns, table)) => {
                self.commit_table(
                    &ns,
                    &table,
                    &CommitTableRequest {
                        requirements: vec![serde_json::json!({
                            "type": "assert-current-schema-id",
                            "current-schema-id": a.loaded.metadata.current_schema_id,
                        })],
                        updates: vec![serde_json::json!({
                            "action": "set-current-schema",
                            "schema-id": prior,
                        })],
                    },
                )
                .await
            }
            Err(e) => Err(e),
        };
        if let Err(e) = res {
            tracing::warn!(
                "{fqn}: the current schema was not set back to {prior} after this write (it changed since, or the commit failed); left as it is: {e}"
            );
        }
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
                requirements: vec![serde_json::json!({
                    "type": "assert-current-schema-id",
                    "current-schema-id": loaded.metadata.current_schema_id,
                })],
                updates: vec![serde_json::json!({
                    "action": "set-current-schema",
                    "schema-id": sid,
                })],
            },
        )
        .await
        .map_err(|e| match e {
            IceAgeError::Conflict(msg) => IceAgeError::Conflict(format!(
                "the schema of {fqn} changed while syncing it to main; retry ({msg})"
            )),
            other => other,
        })?;
        Ok(())
    }
}

/// Result of [`IcebergRestClient::align_arrow_to_schema`].
pub struct AlignedWrite {
    pub loaded: LoadTableResponse,
    /// The batches, cast and ordered to the schema `schema_id`.
    pub aligned: Vec<RecordBatch>,
    /// The schema the batches match: the one a snapshot of them records as its `schema-id`.
    pub schema_id: i32,
    /// The table's current schema before the alignment (`None` when it created the table).
    pub prior_current: Option<i32>,
    /// Whether the alignment changed the table's current schema.
    pub changed_current: bool,
}

/// A per-table lock that serializes IceAge's own writes to one table within this process, so two
/// builds cannot interleave their schema alignment and restore (and capture each other's
/// aligned schema as the one to restore). Writers in other processes are covered by the commit
/// requirements instead.
pub fn table_write_lock(fqn: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: std::sync::OnceLock<
        std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    > = std::sync::OnceLock::new();
    let mut locks = LOCKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    locks.entry(fqn.to_string()).or_default().clone()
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
/// Refuses ref names that may never be dropped, before any catalog call.
pub fn refuse_protected_ref_name(name: &str) -> Result<()> {
    validate_identifier(name, false)?;
    if name == "main" {
        return Err(IceAgeError::InvalidInput(
            "cannot drop 'main' branch".into(),
        ));
    }
    Ok(())
}

/// The snapshot `name` points at, if it is a branch that may be dropped. Tags are immutable
/// release markers, so dropping one through the branch endpoint is refused.
pub fn droppable_branch_snapshot(
    metadata: &TableMetadata,
    fqn: &str,
    name: &str,
) -> Result<Option<i64>> {
    refuse_protected_ref_name(name)?;
    match metadata.refs.get(name) {
        Some(r) if r.ref_type.eq_ignore_ascii_case("tag") => Err(IceAgeError::Conflict(format!(
            "{name:?} on {fqn} is a tag; IceAge does not drop or move tags"
        ))),
        Some(r) => Ok(Some(r.snapshot_id)),
        None => Ok(None),
    }
}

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

/// The snapshot's current statistics blobs in stored form, or empty when it has no statistics
/// file. Any failure to read an existing file is an error naming the path: `attach_code` must not
/// replace a file it could not read.
async fn read_existing_statistics_raw(
    router: &StorageRouter,
    metadata: &TableMetadata,
    snapshot_id: i64,
) -> Result<Vec<RawBlob>> {
    let Some(stats) = metadata.statistics_for(snapshot_id) else {
        return Ok(Vec::new());
    };
    let path = &stats.statistics_path;
    let bytes = match router.get_bytes(path).await {
        Ok(b) => b,
        Err(e) => {
            // Only a file that is really absent is skipped; any other failure (transient
            // storage error, permissions) refuses.
            if matches!(router.exists(path).await, Ok(false)) {
                // The table metadata points at a statistics file that no longer exists, so there
                // is nothing to preserve and the new file will not carry anything over.
                tracing::warn!(
                    statistics_path = %path,
                    snapshot_id,
                    "statistics file referenced by table metadata is missing; attaching code without it"
                );
                return Ok(Vec::new());
            }
            return Err(IceAgeError::Storage(format!(
                "cannot read existing statistics file {path}: {e}; nothing was replaced"
            )));
        }
    };
    puffin::read_raw(&bytes).map_err(|e| {
        IceAgeError::Puffin(format!(
            "cannot parse existing statistics file {path}: {e}; nothing was replaced"
        ))
    })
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

    // Keep the snapshot's other statistics blobs byte-for-byte (same codec, type, fields and
    // properties), so a blob IceAge cannot decode survives. A file that cannot be read is an
    // error: replacing it would silently drop another engine's statistics.
    let mut all_blobs: Vec<RawBlob> =
        read_existing_statistics_raw(router, &loaded.metadata, snapshot_id)
            .await?
            .into_iter()
            .filter(|b| b.blob_type != RUSTLAKE_TABLE_CODE_V1)
            .collect();
    all_blobs.push(RawBlob::from_blob(&Blob::new_table_code(
        snapshot_id,
        snap.sequence_number,
        payload,
        properties,
    ))?);

    let (file_bytes, footer_size) = puffin::write_raw(&all_blobs, CREATED_BY)?;
    let location = loaded.metadata.location.trim_end_matches('/');
    let stats_path = format!("{location}/metadata/{snapshot_id}-{}.stats", Uuid::new_v4());
    router.put_bytes(&stats_path, file_bytes.clone()).await?;

    let stats_meta = build_statistics_file_metadata_raw(
        snapshot_id,
        stats_path,
        file_bytes.len(),
        footer_size,
        &all_blobs,
    );
    rest.set_statistics(fqn, &stats_meta).await?;
    Ok(stats_meta)
}

/// How a column's type in a new write relates to the type the table already has for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TypeFit {
    Same,
    /// An Iceberg type promotion: int to long, float to double, a decimal's precision widened.
    Promote,
    /// The write is narrower than the table's type of the same kind; it is cast up losslessly.
    Narrower,
    /// Any other change: Iceberg cannot apply it in place.
    Incompatible,
}

fn decimal_parts(t: &str) -> Option<(u32, u32)> {
    let inner = t.strip_prefix("decimal(")?.strip_suffix(')')?;
    let (p, s) = inner.split_once(',')?;
    Some((p.trim().parse().ok()?, s.trim().parse().ok()?))
}

/// Compares primitive types only; a nested table type is left as it is (`Same`).
fn type_fit(table: &serde_json::Value, written: &serde_json::Value) -> TypeFit {
    let (Some(t), Some(w)) = (table.as_str(), written.as_str()) else {
        return TypeFit::Same;
    };
    let norm = |s: &str| s.trim().to_ascii_lowercase().replace(' ', "");
    let (t, w) = (norm(t), norm(w));
    if t == w {
        return TypeFit::Same;
    }
    match (t.as_str(), w.as_str()) {
        ("int", "long") | ("float", "double") => TypeFit::Promote,
        ("long", "int") | ("double", "float") => TypeFit::Narrower,
        _ => match (decimal_parts(&t), decimal_parts(&w)) {
            (Some((tp, ts)), Some((wp, ws))) if ts == ws && wp > tp => TypeFit::Promote,
            (Some((tp, ts)), Some((wp, ws))) if ts == ws && wp < tp => TypeFit::Narrower,
            _ => TypeFit::Incompatible,
        },
    }
}

fn type_label(t: &serde_json::Value) -> String {
    t.as_str()
        .map(str::to_string)
        .unwrap_or_else(|| t.to_string())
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
        // A struct, list or map has no flat Arrow type here; mapping it to Utf8 would write a
        // string under the nested column's field id and corrupt the table.
        return Err(IceAgeError::Iceberg(format!(
            "nested Iceberg type {val} is not supported by iceberg_type_to_arrow"
        )));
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
/// Error for a rollback that the `main` assertion refused. Callers match on the
/// `ROLLBACK_REFUSED_MARKER` text to tell it apart from other conflicts.
fn rollback_refused(fqn: &str, expected: i64, current: Option<i64>) -> IceAgeError {
    IceAgeError::Conflict(format!(
        "{ROLLBACK_REFUSED_MARKER}: main on {fqn} moved since the rollback was planned (expected snapshot {expected}, main is now {}); nothing was changed, so the newer commit is kept",
        current
            .map(|c| c.to_string())
            .unwrap_or_else(|| "absent".to_string())
    ))
}

/// Start of the message of a rollback refused because `main` moved.
pub const ROLLBACK_REFUSED_MARKER: &str = "rollback refused";

/// True when a commit was refused because another writer committed first, decided from the HTTP
/// status and the Iceberg error type:
/// - HTTP 409 (`CommitFailedException`, e.g. a failed `assert-ref-snapshot-id`), which
///   `send_json` turns into [`IceAgeError::Conflict`];
/// - HTTP 400 `ValidationException` for a stale sequence number (see
///   [`is_sequence_number_collision`]).
///
/// A 5xx (`CommitStateUnknownException`, gateway errors) is never a conflict: the commit may have
/// landed, so it must not be retried blindly. Callers still decide whether a conflict may be
/// retried: [`commit_arrow_snapshot`] retries only when its ref has not moved.
pub fn is_commit_conflict(err: &IceAgeError) -> bool {
    match err {
        IceAgeError::Conflict(_) => true,
        IceAgeError::Iceberg(msg) => is_sequence_number_collision(msg),
        _ => false,
    }
}

/// The 400 the Iceberg reference catalog returns when another commit (on any ref of the table)
/// raised the last sequence number after this writer read the table: `ValidationException`
/// "Cannot add snapshot with sequence number N older than last sequence number M". Iceberg gives
/// it no dedicated type or code, so status and type are checked first and the message only on
/// its fixed prefix.
fn is_sequence_number_collision(msg: &str) -> bool {
    let Some(body) = msg.strip_prefix("Iceberg REST HTTP 400: ") else {
        return false;
    };
    let Ok(body) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    let err = &body["error"];
    err["code"].as_u64() == Some(400)
        && err["type"].as_str() == Some("ValidationException")
        && err["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("Cannot add snapshot with sequence number"))
}

/// Retries after a commit conflict: at most this many extra attempts.
pub const COMMIT_CONFLICT_RETRIES: usize = 3;

/// Sleep before retry `attempt` (1-based): 50 ms × attempt plus up to 150 ms of jitter, so two
/// writers that collided do not collide again in lock-step.
pub async fn commit_retry_backoff(attempt: usize) {
    let jitter = (Uuid::new_v4().as_u128() % 150) as u64;
    tokio::time::sleep(std::time::Duration::from_millis(
        50 * attempt as u64 + jitter,
    ))
    .await;
}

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
                    // Not a safe cast: a value that does not fit must be an error, never NULL.
                    let strict = arrow::compute::CastOptions {
                        safe: false,
                        ..Default::default()
                    };
                    let casted =
                        cast_with_options(col.as_ref(), tf.data_type(), &strict).map_err(|e| {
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

/// What to do instead when a snapshot has delete files the native reader cannot apply.
pub const DELETE_REFUSAL_HINT: &str = "IceAge's native reader can't apply them yet, so it \
     refuses rather than return rows that were deleted. Run compaction first (for example \
     Spark's rewrite_data_files with delete-file-threshold=1, or rewrite_position_delete_files), \
     or read the table through a Spark Connect engine (a `sql` bundle on a catalog with \
     sail_remote).";

/// Highest Iceberg table format version IceAge reads and writes natively.
pub const MAX_NATIVE_FORMAT_VERSION: i32 = 2;

/// Field id of the `file_path` column of position delete files.
const POS_DELETE_FILE_PATH_ID: i32 = 2_147_483_546;

/// Arrow field metadata key under which the Parquet reader exposes Iceberg field ids.
const PARQUET_FIELD_ID_KEY: &str = parquet::arrow::PARQUET_FIELD_ID_META_KEY;

/// Refuse tables in a format version the native reader and writer do not implement.
pub fn check_native_format_version(metadata: &TableMetadata, what: &str) -> Result<()> {
    if metadata.format_version > MAX_NATIVE_FORMAT_VERSION {
        return Err(IceAgeError::UnsupportedTable(format!(
            "table at {} is Iceberg format v{}; IceAge's native {what} supports up to v{}, so it \
             refuses rather than misread or miswrite it.{} Use a Spark Connect engine (a `sql` \
             bundle on a catalog with sail_remote) for this table.",
            metadata.location,
            metadata.format_version,
            MAX_NATIVE_FORMAT_VERSION,
            if what == "writer" {
                " Nothing was written."
            } else {
                ""
            }
        )));
    }
    Ok(())
}

/// The native writer writes format v2 manifests and manifest lists, which a format v1 table
/// must not contain (catalogs reject the commit). Native reads of v1 tables are fine.
fn check_native_write_format_v2(metadata: &TableMetadata) -> Result<()> {
    if metadata.format_version < 2 {
        return Err(IceAgeError::UnsupportedTable(format!(
            "table at {} is Iceberg format v{}; IceAge's native writer writes format v2 metadata, \
             so it refuses rather than leave files the catalog will not commit. Nothing was \
             written. Upgrade the table to format v2 (for example ALTER TABLE ... SET \
             TBLPROPERTIES ('format-version' = '2')), or write it through a Spark Connect engine.",
            metadata.location, metadata.format_version
        )));
    }
    Ok(())
}

/// The native writer cannot write struct, list or map columns yet: it would store a flat value
/// under the nested column's field id and leave a table no engine can read. Refuses when the
/// table's current schema or the data to write has one at any depth.
fn check_native_write_no_nested(
    fqn: &str,
    metadata: &TableMetadata,
    batches: &[RecordBatch],
) -> Result<()> {
    let refuse = |col: &str, kind: &str| {
        IceAgeError::UnsupportedTable(format!(
            "table {fqn} column {col:?} is a {kind} column; nested types (struct, list, map) are \
             not supported for native writes yet. Nothing was written. Write this table through \
             a Spark Connect engine instead."
        ))
    };
    if let Some(schema) = metadata.current_schema() {
        for f in &schema.fields {
            if let Some(kind) = f
                .field_type
                .get("type")
                .and_then(|t| t.as_str())
                .filter(|_| f.field_type.is_object())
            {
                return Err(refuse(&f.name, kind));
            }
        }
    }
    if let Some(b) = batches.first() {
        for f in b.schema().fields() {
            let kind = match f.data_type() {
                DataType::Struct(_) => "struct",
                DataType::List(_)
                | DataType::LargeList(_)
                | DataType::FixedSizeList(_, _)
                | DataType::ListView(_)
                | DataType::LargeListView(_) => "list",
                DataType::Map(_, _) => "map",
                _ => continue,
            };
            return Err(refuse(f.name(), kind));
        }
    }
    Ok(())
}

/// One entry of a snapshot's manifest list.
#[derive(Debug, Clone)]
pub struct ManifestListEntry {
    pub manifest_path: String,
    /// 0 = data manifest, 1 = delete manifest.
    pub content: i32,
    /// Sequence number of the manifest; inherited by its ADDED entries.
    pub sequence_number: i64,
    pub partition_spec_id: i32,
    /// Snapshot that added the manifest (`added_snapshot_id`); inherited by entries whose own
    /// snapshot id is null.
    pub added_snapshot_id: Option<i64>,
}

/// A live (ADDED or EXISTING) entry of a manifest.
#[derive(Debug, Clone)]
pub struct ManifestFileEntry {
    /// 0 = data, 1 = position deletes, 2 = equality deletes.
    pub content: i32,
    pub file_path: String,
    pub file_format: String,
    /// Data sequence number, after inheritance from the manifest.
    pub data_sequence_number: i64,
    pub record_count: i64,
    /// Position delete files: the one data file they apply to, when the writer recorded it.
    pub referenced_data_file: Option<String>,
    /// Position delete files: lower and upper bound of the `file_path` column, when recorded.
    pub file_path_bounds: Option<(String, String)>,
}

impl ManifestFileEntry {
    /// Whether this position delete file may hold deletes for `data` (sequence number rule,
    /// then the referenced data file or the `file_path` bounds when the writer recorded them).
    fn may_apply_to(&self, data: &ManifestFileEntry) -> bool {
        if data.data_sequence_number > self.data_sequence_number {
            return false;
        }
        if let Some(r) = &self.referenced_data_file {
            return r == &data.file_path;
        }
        if let Some((lo, hi)) = &self.file_path_bounds {
            return lo.as_str() <= data.file_path.as_str()
                && data.file_path.as_str() <= hi.as_str();
        }
        true
    }
}

/// The live files of one snapshot, by kind.
#[derive(Debug, Clone, Default)]
pub struct SnapshotFiles {
    pub data_files: Vec<ManifestFileEntry>,
    pub position_deletes: Vec<ManifestFileEntry>,
    pub equality_deletes: Vec<ManifestFileEntry>,
    /// Format v3 deletion vectors (position deletes stored in Puffin files).
    pub deletion_vectors: Vec<ManifestFileEntry>,
}

impl SnapshotFiles {
    pub fn has_delete_files(&self) -> bool {
        !self.position_deletes.is_empty()
            || !self.equality_deletes.is_empty()
            || !self.deletion_vectors.is_empty()
    }

    fn push(&mut self, e: ManifestFileEntry) {
        match e.content {
            0 => self.data_files.push(e),
            1 if e.file_format.eq_ignore_ascii_case("puffin") => self.deletion_vectors.push(e),
            1 => self.position_deletes.push(e),
            _ => self.equality_deletes.push(e),
        }
    }

    /// Why the native reader cannot apply this snapshot's delete files, if it cannot.
    fn unsupported_delete_reason(&self) -> Option<String> {
        let mut kinds = Vec::new();
        if !self.equality_deletes.is_empty() {
            kinds.push(format!(
                "{} equality delete file(s)",
                self.equality_deletes.len()
            ));
        }
        if !self.deletion_vectors.is_empty() {
            kinds.push(format!(
                "{} deletion vector(s)",
                self.deletion_vectors.len()
            ));
        }
        if let Some(f) = self
            .position_deletes
            .iter()
            .find(|f| !f.file_format.eq_ignore_ascii_case("parquet"))
        {
            kinds.push(format!("position delete files in {} format", f.file_format));
        }
        if kinds.is_empty() {
            return None;
        }
        Some(format!(
            "it has {} (merge-on-read); {DELETE_REFUSAL_HINT}",
            kinds.join(" and ")
        ))
    }

    /// Why the native reader cannot read this snapshot correctly, if it cannot.
    pub fn unsupported_reason(&self) -> Option<String> {
        self.unsupported_delete_reason().or_else(|| {
            self.data_files
                .iter()
                .find(|f| !f.file_format.eq_ignore_ascii_case("parquet"))
                .map(non_parquet_reason)
        })
    }
}

fn non_parquet_reason(f: &ManifestFileEntry) -> String {
    format!(
        "data file {} is in {} format (IceAge's native reader reads Parquet only)",
        f.file_path, f.file_format
    )
}

/// Resolve a snapshot id or ref name (`None` = `main`/current) to a snapshot.
fn resolve_snapshot<'a>(
    metadata: &'a TableMetadata,
    snapshot_or_ref: Option<&str>,
) -> Result<Option<&'a Snapshot>> {
    Ok(match snapshot_or_ref {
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
    })
}

pub async fn read_manifest_list(
    router: &StorageRouter,
    snap: &Snapshot,
) -> Result<Vec<ManifestListEntry>> {
    if snap.manifest_list.is_empty() {
        return Ok(Vec::new());
    }
    parse_manifest_list(&router.get_bytes(&snap.manifest_list).await?)
}

/// Read only the delete manifests of a manifest list.
async fn read_delete_files(
    router: &StorageRouter,
    manifests: &[ManifestListEntry],
) -> Result<SnapshotFiles> {
    let mut out = SnapshotFiles::default();
    for m in manifests.iter().filter(|m| m.content != 0) {
        let bytes = router.get_bytes(&m.manifest_path).await?;
        for e in parse_manifest_entries(&bytes, m.sequence_number)? {
            out.push(e);
        }
    }
    Ok(out)
}

/// List every live data and delete file of a snapshot (all manifests).
pub async fn plan_snapshot_files(router: &StorageRouter, snap: &Snapshot) -> Result<SnapshotFiles> {
    let mut out = SnapshotFiles::default();
    for m in read_manifest_list(router, snap).await? {
        let mbytes = router.get_bytes(&m.manifest_path).await?;
        for e in parse_manifest_entries(&mbytes, m.sequence_number)? {
            out.push(e);
        }
    }
    Ok(out)
}

/// Whether the snapshot `snapshot_or_ref` resolves to has any live delete files. Reads only the
/// delete manifests.
pub async fn snapshot_has_delete_files(
    router: &StorageRouter,
    metadata: &TableMetadata,
    snapshot_or_ref: Option<&str>,
) -> Result<bool> {
    match resolve_snapshot(metadata, snapshot_or_ref)? {
        Some(snap) => {
            let manifests = read_manifest_list(router, snap).await?;
            Ok(read_delete_files(router, &manifests)
                .await?
                .has_delete_files())
        }
        None => Ok(false),
    }
}

/// Whether a snapshot summary proves the snapshot has no delete files: `Some(true)` when
/// `total-delete-files` is recorded as 0 (and no delete total is above 0), `Some(false)` when a
/// delete total is above 0, `None` when the summary cannot tell. Writers only carry totals forward
/// when the parent snapshot had them (Iceberg Java's `SnapshotProducer`, PyIceberg), so a
/// merge-on-read snapshot on top of one written without totals (as IceAge 0.1.1 wrote them) has
/// `total-records` but no `total-delete-files`.
pub fn summary_has_no_delete_files(summary: &BTreeMap<String, String>) -> Option<bool> {
    let get = |k: &str| summary.get(k).map(|v| v.parse::<i64>().ok());
    let keys = [
        "total-delete-files",
        "total-position-deletes",
        "total-equality-deletes",
    ];
    if keys
        .iter()
        .any(|k| matches!(get(k), Some(Some(n)) if n > 0))
    {
        return Some(false);
    }
    match get("total-delete-files") {
        Some(Some(0)) if keys.iter().all(|k| !matches!(get(k), Some(None))) => Some(true),
        _ => None,
    }
}

/// Rows of a snapshot, from its summary: `total-records`, but only when the summary proves the
/// snapshot has no delete files ([`summary_has_no_delete_files`]). `None` (unknown) otherwise:
/// `total-records` minus `total-position-deletes` is wrong when position deletes outlive the
/// rows they pointed at (after compaction), and a summary without delete totals says nothing.
/// Use [`count_live_rows`] for an exact count.
pub fn live_record_count(summary: &BTreeMap<String, String>) -> Option<i64> {
    let total = summary.get("total-records")?.parse::<i64>().ok()?;
    (summary_has_no_delete_files(summary) == Some(true)).then_some(total)
}

/// Exact number of live rows of a snapshot, from manifest record counts and position delete
/// files (data files are not read). Only deletes that apply to a live data file, at a position
/// inside it, are counted, each once. Refuses snapshots with equality deletes or deletion vectors.
pub async fn count_live_rows(
    router: &StorageRouter,
    metadata: &TableMetadata,
    snap: &Snapshot,
) -> Result<i64> {
    check_native_format_version(metadata, "reader")?;
    let files = plan_snapshot_files(router, snap).await?;
    if let Some(why) = files.unsupported_delete_reason() {
        return Err(IceAgeError::UnsupportedTable(format!(
            "cannot count the rows of the table at {} at snapshot {}: {why}",
            metadata.location, snap.snapshot_id
        )));
    }
    let mut cache = PositionDeleteCache::default();
    let mut live = 0i64;
    for df in &files.data_files {
        let deleted = cache
            .positions_for(router, &files.position_deletes, df)
            .await?;
        let gone = deleted
            .iter()
            .filter(|p| **p >= 0 && **p < df.record_count)
            .count() as i64;
        live += df.record_count - gone;
    }
    Ok(live)
}

/// Position delete files, loaded on first use: per delete file, deleted positions by data file.
#[derive(Default)]
struct PositionDeleteCache {
    loaded: BTreeMap<String, HashMap<String, Vec<i64>>>,
}

impl PositionDeleteCache {
    /// Sorted, distinct positions deleted from `data` by the delete files that apply to it.
    async fn positions_for(
        &mut self,
        router: &StorageRouter,
        deletes: &[ManifestFileEntry],
        data: &ManifestFileEntry,
    ) -> Result<Vec<i64>> {
        let mut out = Vec::new();
        for d in deletes.iter().filter(|d| d.may_apply_to(data)) {
            if !self.loaded.contains_key(&d.file_path) {
                let by_file = load_position_delete_file(router, d).await?;
                self.loaded.insert(d.file_path.clone(), by_file);
            }
            if let Some(p) = self.loaded[&d.file_path].get(data.file_path.as_str()) {
                out.extend_from_slice(p);
            }
        }
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }
}

async fn load_position_delete_file(
    router: &StorageRouter,
    f: &ManifestFileEntry,
) -> Result<HashMap<String, Vec<i64>>> {
    let mut out: HashMap<String, Vec<i64>> = HashMap::new();
    let bytes = router.get_bytes(&f.file_path).await?;
    let reader = ParquetRecordBatchReaderBuilder::try_new(bytes)
        .and_then(|b| b.build())
        .map_err(|e| {
            IceAgeError::Iceberg(format!(
                "position delete file {} could not be read: {e}",
                f.file_path
            ))
        })?;
    for batch in reader {
        let batch = batch.map_err(|e| {
            IceAgeError::Iceberg(format!(
                "position delete file {} could not be decoded: {e}",
                f.file_path
            ))
        })?;
        let col = |name: &str, dt: &DataType| -> Result<ArrayRef> {
            let idx = batch.schema().index_of(name).map_err(|_| {
                IceAgeError::Iceberg(format!(
                    "position delete file {} has no {name:?} column",
                    f.file_path
                ))
            })?;
            let strict = arrow::compute::CastOptions {
                safe: false,
                ..Default::default()
            };
            cast_with_options(batch.column(idx).as_ref(), dt, &strict).map_err(|e| {
                IceAgeError::Iceberg(format!(
                    "position delete file {} column {name:?}: {e}",
                    f.file_path
                ))
            })
        };
        let paths = col("file_path", &DataType::Utf8)?;
        let positions = col("pos", &DataType::Int64)?;
        let paths = paths.as_string::<i32>();
        let positions = positions.as_primitive::<arrow::datatypes::Int64Type>();
        for i in 0..batch.num_rows() {
            if paths.is_null(i) || positions.is_null(i) {
                return Err(IceAgeError::Iceberg(format!(
                    "position delete file {} has a NULL file_path or pos at row {i}; refusing to \
                     guess which row it deletes",
                    f.file_path
                )));
            }
            let (p, pos) = (paths.value(i), positions.value(i));
            match out.get_mut(p) {
                Some(v) => v.push(pos),
                None => {
                    out.insert(p.to_string(), vec![pos]);
                }
            }
        }
    }
    for v in out.values_mut() {
        v.sort_unstable();
        v.dedup();
    }
    Ok(out)
}

/// The schema a read of `snapshot_or_ref` projects onto. `main` (or no ref) reads with the
/// table's current schema, as Iceberg Java's `SnapshotUtil.schemaFor` does, so a rename made
/// after the last snapshot is seen. A tag, a snapshot id and any other branch read with the
/// snapshot's schema: IceAge writes a PR branch with its own shape and keeps the current schema
/// on `main`'s, so reading a PR branch with the current schema would hide the columns it adds
/// (Java uses the current schema for every branch).
fn read_schema<'a>(
    metadata: &'a TableMetadata,
    snapshot_or_ref: Option<&str>,
    snap: &Snapshot,
) -> Option<&'a IcebergSchema> {
    let current = metadata.current_schema();
    let of_snapshot = snap
        .schema_id
        .and_then(|id| metadata.schemas.iter().find(|s| s.schema_id == id));
    let reads_main = match snapshot_or_ref {
        None => true,
        Some(r) => r == "main" && metadata.refs.contains_key("main"),
    };
    if reads_main {
        current.or(of_snapshot)
    } else {
        of_snapshot.or(current)
    }
}

/// Field id Arrow carries for a Parquet column, if the file recorded one.
fn arrow_field_id(f: &ArrowField) -> Option<i32> {
    f.metadata()
        .get(PARQUET_FIELD_ID_KEY)
        .and_then(|v| v.parse().ok())
}

fn is_nested_type(ty: &serde_json::Value) -> bool {
    ty.get("type").and_then(|t| t.as_str()).is_some()
}

/// Arrow type a column of Iceberg type `ty` is read as: primitives as [`iceberg_type_to_arrow`],
/// structs, lists and maps recursively with every child nullable (map keys excepted) and no
/// field metadata, so batches read from different files share one type. `None` when the type
/// holds a primitive the reader has no Arrow mapping for.
fn iceberg_read_type(ty: &serde_json::Value) -> Option<DataType> {
    match ty.get("type").and_then(|t| t.as_str()) {
        Some("struct") => {
            let mut fields = Vec::new();
            for f in ty.get("fields")?.as_array()? {
                fields.push(ArrowField::new(
                    f.get("name")?.as_str()?,
                    iceberg_read_type(f.get("type")?)?,
                    true,
                ));
            }
            Some(DataType::Struct(fields.into()))
        }
        Some("list") => Some(DataType::List(Arc::new(ArrowField::new(
            "element",
            iceberg_read_type(ty.get("element")?)?,
            true,
        )))),
        Some("map") => {
            let entries = DataType::Struct(
                vec![
                    ArrowField::new("key", iceberg_read_type(ty.get("key")?)?, false),
                    ArrowField::new("value", iceberg_read_type(ty.get("value")?)?, true),
                ]
                .into(),
            );
            Some(DataType::Map(
                Arc::new(ArrowField::new("key_value", entries, false)),
                false,
            ))
        }
        _ => ty
            .is_string()
            .then(|| iceberg_type_to_arrow(ty).ok())
            .flatten(),
    }
}

/// Whether a primitive read from a file is the type the schema expects (time zones of
/// `timestamptz` compared only for presence).
fn same_primitive(expected: &DataType, file: &DataType) -> bool {
    use DataType::*;
    match (expected, file) {
        (Timestamp(u1, z1), Timestamp(u2, z2)) => u1 == u2 && z1.is_some() == z2.is_some(),
        // The same Iceberg type in another Arrow width: PyIceberg's files carry an Arrow schema
        // hint with large strings, binaries and lists, which the Parquet reader honours.
        (Utf8, Utf8 | LargeUtf8 | Utf8View) => true,
        (Binary, Binary | LargeBinary | BinaryView) => true,
        _ => expected == file,
    }
}

/// Whether a nested column of a data file has exactly the structure of Iceberg type `ty`: the
/// same child names in the same order, the same field ids when the file has them, and the same
/// primitive types. The native reader does not map nested fields by id, so anything else (a
/// nested field renamed, added, dropped, reordered or promoted since the file was written) is
/// refused rather than read with the file's shape.
fn nested_matches(file: &DataType, ty: &serde_json::Value, has_ids: bool) -> bool {
    let id_of = |v: Option<&serde_json::Value>| v.and_then(|x| x.as_i64()).map(|x| x as i32);
    let id_ok = |f: &ArrowField, want: Option<i32>| !has_ids || arrow_field_id(f) == want;
    match ty.get("type").and_then(|t| t.as_str()) {
        Some("struct") => {
            let (DataType::Struct(ff), Some(fields)) =
                (file, ty.get("fields").and_then(|f| f.as_array()))
            else {
                return false;
            };
            ff.len() == fields.len()
                && ff.iter().zip(fields).all(|(a, f)| {
                    Some(a.name().as_str()) == f.get("name").and_then(|n| n.as_str())
                        && id_ok(a, id_of(f.get("id")))
                        && f.get("type")
                            .is_some_and(|t| nested_matches(a.data_type(), t, has_ids))
                })
        }
        Some("list") => match file {
            DataType::List(e) | DataType::LargeList(e) => {
                id_ok(e, id_of(ty.get("element-id")))
                    && ty
                        .get("element")
                        .is_some_and(|t| nested_matches(e.data_type(), t, has_ids))
            }
            _ => false,
        },
        Some("map") => match file {
            DataType::Map(entries, _) => match entries.data_type() {
                DataType::Struct(kv) if kv.len() == 2 => {
                    id_ok(&kv[0], id_of(ty.get("key-id")))
                        && id_ok(&kv[1], id_of(ty.get("value-id")))
                        && ty
                            .get("key")
                            .is_some_and(|t| nested_matches(kv[0].data_type(), t, has_ids))
                        && ty
                            .get("value")
                            .is_some_and(|t| nested_matches(kv[1].data_type(), t, has_ids))
                }
                _ => false,
            },
            _ => false,
        },
        Some(_) => false,
        None => match iceberg_type_to_arrow(ty) {
            Ok(expected) => ty.is_string() && same_primitive(&expected, file),
            // A primitive without an Arrow mapping (uuid, fixed, time): kept as the file has it.
            Err(_) => ty.is_string(),
        },
    }
}

/// Give `data` the type `dt` (same physical layout: only child names, nullability, metadata and
/// time zone labels change), recursively. Errors when the layouts differ (for example a large
/// string or list where `dt` has a regular one); the caller casts instead.
fn retype(
    data: arrow::array::ArrayData,
    dt: &DataType,
) -> std::result::Result<arrow::array::ArrayData, arrow::error::ArrowError> {
    use DataType::*;
    let same_layout = match (data.data_type(), dt) {
        (Struct(a), Struct(b)) => a.len() == b.len(),
        (List(_), List(_)) | (Map(_, _), Map(_, _)) => true,
        (Timestamp(u1, _), Timestamp(u2, _)) => u1 == u2,
        (a, b) => a == b,
    };
    if !same_layout {
        return Err(arrow::error::ArrowError::CastError(format!(
            "{} and {dt} have different layouts",
            data.data_type()
        )));
    }
    let children = match dt {
        DataType::Struct(fs) => data
            .child_data()
            .iter()
            .zip(fs.iter())
            .map(|(c, f)| retype(c.clone(), f.data_type()))
            .collect::<std::result::Result<Vec<_>, _>>()?,
        DataType::List(f) | DataType::Map(f, _) => data
            .child_data()
            .iter()
            .map(|c| retype(c.clone(), f.data_type()))
            .collect::<std::result::Result<Vec<_>, _>>()?,
        _ => data.child_data().to_vec(),
    };
    data.into_builder()
        .data_type(dt.clone())
        .child_data(children)
        .build()
}

/// How data file columns map onto the Iceberg schema of a read.
struct ReadProjection {
    fields: Vec<IcebergField>,
    /// Arrow type per field (`None` when the reader has no Arrow mapping for it).
    types: Vec<Option<DataType>>,
    /// Per field: whether matching by name is safe for files without field ids (no column of
    /// the table's history was renamed to or from this name, or dropped and re-added under it,
    /// and a nested column's type never changed).
    name_match_safe: Vec<bool>,
}

impl ReadProjection {
    fn new(metadata: &TableMetadata, schema: &IcebergSchema) -> Self {
        let mut name_match_safe = Vec::with_capacity(schema.fields.len());
        for f in &schema.fields {
            let history = metadata.schemas.iter().flat_map(|s| s.fields.iter());
            let renamed = history
                .clone()
                .any(|o| (o.id == f.id) != (o.name == f.name));
            let nested_changed = is_nested_type(&f.field_type)
                && history
                    .filter(|o| o.id == f.id)
                    .any(|o| o.field_type != f.field_type);
            name_match_safe.push(!renamed && !nested_changed);
        }
        Self {
            types: schema
                .fields
                .iter()
                .map(|f| iceberg_read_type(&f.field_type))
                .collect(),
            fields: schema.fields.clone(),
            name_match_safe,
        }
    }

    /// Project one batch of `path` onto the schema: by Iceberg field id when the file carries
    /// field ids, else by name where that is safe; columns the file lacks are typed NULLs.
    fn apply(&self, path: &str, batch: &RecordBatch) -> Result<RecordBatch> {
        let schema = batch.schema();
        let ids: Vec<Option<i32>> = schema.fields().iter().map(|f| arrow_field_id(f)).collect();
        let has_ids = ids.iter().any(Option::is_some);
        let cast_opts = arrow::compute::CastOptions {
            safe: false,
            ..Default::default()
        };
        let mut cols = Vec::with_capacity(self.fields.len());
        let mut out_fields = Vec::with_capacity(self.fields.len());
        for (i, f) in self.fields.iter().enumerate() {
            let idx = if has_ids {
                ids.iter().position(|id| *id == Some(f.id))
            } else {
                let idx = schema.index_of(&f.name).ok();
                if !self.name_match_safe[i] {
                    return Err(IceAgeError::UnsupportedTable(format!(
                        "data file {path} has no Iceberg field ids, and column {:?} was renamed or \
                         dropped and re-added in the table's history, so matching it by name could \
                         return another column's values. Rewrite the table's data files with an \
                         Iceberg writer (for example rewrite_data_files) first.",
                        f.name
                    )));
                }
                idx
            };
            let nested = is_nested_type(&f.field_type);
            let col = match (idx, &self.types[i]) {
                (Some(c), _) if nested => {
                    let file_col = batch.column(c);
                    if !nested_matches(file_col.data_type(), &f.field_type, has_ids) {
                        return Err(IceAgeError::UnsupportedTable(format!(
                            "data file {path}: nested column {:?} does not have the structure the \
                             table schema gives it (a nested field was renamed, added, dropped, \
                             reordered or retyped since the file was written). IceAge's native \
                             reader does not map nested fields by id yet, so it refuses rather \
                             than return the file's shape. Rewrite the table's data files first, \
                             or read it through a Spark Connect engine.",
                            f.name
                        )));
                    }
                    match &self.types[i] {
                        // Same layout (names, nullability, metadata differ): relabel in place.
                        // Different widths (large strings or lists): cast, refusing lossy values.
                        Some(dt) => match retype(file_col.to_data(), dt) {
                            Ok(data) => arrow::array::make_array(data),
                            Err(_) => {
                                arrow::compute::cast_with_options(file_col.as_ref(), dt, &cast_opts)
                                    .map_err(|e| {
                                        IceAgeError::UnsupportedTable(format!(
                                            "data file {path}: nested column {:?} cannot be read \
                                             as the table's type: {e}",
                                            f.name
                                        ))
                                    })?
                            }
                        },
                        None => file_col.clone(),
                    }
                }
                (Some(c), Some(dt)) if batch.column(c).data_type() != dt => {
                    arrow::compute::cast_with_options(batch.column(c).as_ref(), dt, &cast_opts)
                        .map_err(|e| {
                            IceAgeError::UnsupportedTable(format!(
                                "data file {path}: column {:?} cannot be read as {dt:?}: {e}",
                                f.name
                            ))
                        })?
                }
                (Some(c), _) => batch.column(c).clone(),
                (None, Some(dt)) => new_null_array(dt, batch.num_rows()),
                (None, None) => {
                    return Err(IceAgeError::UnsupportedTable(format!(
                        "data file {path} has no column {:?}, and IceAge's native reader has no \
                         Arrow type for its Iceberg type {} to fill it with NULLs",
                        f.name, f.field_type
                    )));
                }
            };
            out_fields.push(ArrowField::new(&f.name, col.data_type().clone(), true));
            cols.push(col);
        }
        RecordBatch::try_new(Arc::new(ArrowSchema::new(out_fields)), cols)
            .map_err(|e| IceAgeError::Iceberg(format!("data file {path}: projection failed: {e}")))
    }
}

/// Read an Iceberg snapshot's rows (Avro manifest-list -> Avro manifests -> Parquet) directly via
/// `StorageRouter`. Works identically on `site-a` and non-Sail `site-b`.
///
/// Columns are matched to the snapshot's schema by Iceberg field id (by name only for files
/// without field ids, and only when that is unambiguous), so renamed, dropped or re-added
/// columns read correctly. Position delete files are applied (a delete applies to a data file
/// with the same path and a data sequence number no greater than its own). Snapshots with
/// equality deletes, deletion vectors, non-Parquet files or format v3+ are refused with
/// [`IceAgeError::UnsupportedTable`]: never return rows that other engines would not.
///
/// Delete manifests are read first; data manifests, data files and the position delete files
/// that may apply to them are read lazily, so a `limit` stops reading early.
pub async fn scan_table(
    router: &StorageRouter,
    metadata: &TableMetadata,
    snapshot_or_ref: Option<&str>,
    limit: Option<usize>,
) -> Result<Vec<RecordBatch>> {
    check_native_format_version(metadata, "reader")?;
    let Some(snap) = resolve_snapshot(metadata, snapshot_or_ref)? else {
        return Ok(Vec::new());
    };
    let manifests = read_manifest_list(router, snap).await?;
    let deletes = read_delete_files(router, &manifests).await?;
    if let Some(why) = deletes.unsupported_delete_reason() {
        return Err(IceAgeError::UnsupportedTable(format!(
            "table at {} cannot be read natively at snapshot {}: {why}",
            metadata.location, snap.snapshot_id
        )));
    }
    let projection =
        read_schema(metadata, snapshot_or_ref, snap).map(|s| ReadProjection::new(metadata, s));
    let mut cache = PositionDeleteCache::default();

    let mut batches = Vec::new();
    let mut rows_collected: usize = 0;
    let done = |n: usize| limit.is_some_and(|max| n >= max);

    for m in manifests.iter().filter(|m| m.content == 0) {
        if done(rows_collected) {
            break;
        }
        let mbytes = router.get_bytes(&m.manifest_path).await?;
        for df in parse_manifest_entries(&mbytes, m.sequence_number)?
            .into_iter()
            .filter(|e| e.content == 0)
        {
            if done(rows_collected) {
                break;
            }
            if !df.file_format.eq_ignore_ascii_case("parquet") {
                return Err(IceAgeError::UnsupportedTable(format!(
                    "table at {} cannot be read natively at snapshot {}: {}",
                    metadata.location,
                    snap.snapshot_id,
                    non_parquet_reason(&df)
                )));
            }
            let deleted = cache
                .positions_for(router, &deletes.position_deletes, &df)
                .await?;
            let pq_bytes = router.get_bytes(&df.file_path).await?;
            let builder = ParquetRecordBatchReaderBuilder::try_new(pq_bytes).map_err(|e| {
                IceAgeError::Iceberg(format!("Parquet read error for {}: {e}", df.file_path))
            })?;
            let reader = builder
                .build()
                .map_err(|e| IceAgeError::Iceberg(format!("Parquet reader build failed: {e}")))?;
            let mut offset: i64 = 0;
            for batch_res in reader {
                let batch = batch_res.map_err(|e| {
                    IceAgeError::Iceberg(format!("Parquet batch decode failed: {e}"))
                })?;
                let batch_start = offset;
                offset += batch.num_rows() as i64;
                let batch = if deleted.is_empty() {
                    batch
                } else {
                    let keep: arrow::array::BooleanArray = (0..batch.num_rows() as i64)
                        .map(|i| Some(deleted.binary_search(&(batch_start + i)).is_err()))
                        .collect();
                    arrow::compute::filter_record_batch(&batch, &keep).map_err(|e| {
                        IceAgeError::Iceberg(format!("applying position deletes failed: {e}"))
                    })?
                };
                if batch.num_rows() == 0 {
                    continue;
                }
                let batch = match &projection {
                    Some(p) => p.apply(&df.file_path, &batch)?,
                    None => batch,
                };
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

/// Checks a native write must pass before IceAge changes anything (schema, files or refs):
/// the format version, and the table's default partition spec against the columns of the data
/// about to be written. Returns the loaded table (`None` when it does not exist yet).
pub async fn check_native_write(
    rest: &IcebergRestClient,
    fqn: &str,
    batches: &[RecordBatch],
) -> Result<Option<LoadTableResponse>> {
    let loaded = match rest.load_table_fqn(fqn).await {
        Ok(l) => l,
        Err(IceAgeError::NotFound(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    check_native_format_version(&loaded.metadata, "writer")?;
    check_native_write_format_v2(&loaded.metadata)?;
    check_native_write_no_nested(fqn, &loaded.metadata, batches)?;
    let has_rows = batches.iter().any(|b| b.num_rows() > 0);
    let input_cols: Vec<String> = batches
        .first()
        .map(|b| {
            b.schema()
                .fields()
                .iter()
                .map(|f| f.name().clone())
                .collect()
        })
        .unwrap_or_default();
    if let Some(schema) = loaded.metadata.current_schema() {
        partition::resolve_write_spec(
            fqn,
            &loaded.metadata.partitioning,
            schema,
            has_rows.then_some(input_cols.as_slice()),
        )?;
    }
    Ok(Some(loaded))
}

/// A data or delete file to record in a manifest written by IceAge.
#[derive(Debug, Clone)]
pub struct DataFileEntry {
    /// 0 = data, 1 = position deletes.
    pub content: i32,
    pub file_path: String,
    pub record_count: i64,
    pub file_size_in_bytes: i64,
    /// Partition tuple, in the order of the spec's fields (empty when unpartitioned).
    pub partition: PartitionKey,
}

/// What a snapshot write expects of the ref it moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefExpectation {
    /// The ref as this call first reads it (when the batches are aligned to the table).
    Latest,
    /// The rows were computed from this ref position (`None`: the ref did not exist).
    Exactly(Option<i64>),
}

/// Write Arrow RecordBatches directly to Parquet + Iceberg Avro manifest + manifest-list
/// via `StorageRouter` and commit an `OVERWRITE` snapshot onto `branch` (or `"main"`) via Iceberg REST.
/// Enables full branch/PR/write parity on non-Sail catalogs like `site-b`.
///
/// The snapshot replaces every row of the branch, so delete files of the parent snapshot do not
/// carry over (the rows written are the ones that count). Files are written with the table's
/// default partition spec: one Parquet file per partition tuple, with the spec id and tuple in the
/// manifest. A spec the writer cannot fill is refused before anything is written.
///
/// The commit asserts that the ref is still where the write started (see [`RefExpectation`]):
/// - if another writer moved the ref, the write fails with [`IceAgeError::Conflict`] and nothing
///   is committed, so a newer commit (from IceAge or any other engine) is never overwritten;
/// - if the ref did not move but another ref of the table committed first (only the table's
///   sequence number changed), the snapshot is re-applied with a fresh sequence number, at most
///   [`COMMIT_CONFLICT_RETRIES`] times with jitter.
pub async fn write_arrow_snapshot(
    rest: &IcebergRestClient,
    router: &StorageRouter,
    fqn: &str,
    branch: Option<&str>,
    batches: &[RecordBatch],
    summary_props: BTreeMap<String, String>,
) -> Result<i64> {
    write_arrow_snapshot_with(
        rest,
        router,
        fqn,
        branch,
        batches,
        summary_props,
        RefExpectation::Latest,
    )
    .await
}

/// [`write_arrow_snapshot`] with an explicit expectation of where the ref is.
pub async fn write_arrow_snapshot_with(
    rest: &IcebergRestClient,
    router: &StorageRouter,
    fqn: &str,
    branch: Option<&str>,
    batches: &[RecordBatch],
    summary_props: BTreeMap<String, String>,
    expect: RefExpectation,
) -> Result<i64> {
    let branch_name = branch.unwrap_or("main");
    validate_identifier(branch_name, false)?;

    // Fail closed: check format version and partition spec before the schema update or any file
    // is written.
    check_native_write(rest, fqn, batches).await?;

    // One IceAge write to this table at a time in this process (see `table_write_lock`).
    let lock = table_write_lock(fqn);
    let _guard = lock.lock().await;
    write_arrow_snapshot_locked(
        rest,
        router,
        fqn,
        branch_name,
        batches,
        summary_props,
        expect,
    )
    .await
}

/// [`write_arrow_snapshot_with`] for a caller that already holds [`table_write_lock`] for `fqn`
/// (taking it again here would deadlock) and has run [`check_native_write`] on `batches`.
///
/// A write to `main` makes the written shape the current schema. A write to another branch only
/// adds the schema and records it as the snapshot's `schema-id`: the current schema, which
/// `main`'s readers and concurrent writers see, is left alone, so nothing needs restoring. If the
/// write fails, a current-schema change it made is undone (see
/// [`IcebergRestClient::undo_current_schema_change`]).
pub async fn write_arrow_snapshot_locked(
    rest: &IcebergRestClient,
    router: &StorageRouter,
    fqn: &str,
    branch_name: &str,
    batches: &[RecordBatch],
    summary_props: BTreeMap<String, String>,
    expect: RefExpectation,
) -> Result<i64> {
    validate_identifier(branch_name, false)?;
    let a = rest
        .align_arrow_to_schema(fqn, batches, branch_name == "main")
        .await?;
    let res = commit_aligned_snapshot(
        rest,
        router,
        fqn,
        branch_name,
        &a.aligned,
        a.schema_id,
        summary_props,
        expect,
        a.loaded.metadata.clone(),
    )
    .await;
    if res.is_err() {
        rest.undo_current_schema_change(fqn, &a).await;
    }
    res
}

/// Commit already-aligned batches with the table's current schema, starting from `meta` as the
/// caller last saw it. Public so tests can hand in stale metadata and exercise the conflict retry
/// deterministically.
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub async fn commit_arrow_snapshot(
    rest: &IcebergRestClient,
    router: &StorageRouter,
    fqn: &str,
    branch: Option<&str>,
    aligned: &[RecordBatch],
    summary_props: BTreeMap<String, String>,
    expect: RefExpectation,
    meta: TableMetadata,
) -> Result<i64> {
    let branch_name = branch.unwrap_or("main");
    validate_identifier(branch_name, false)?;
    let schema_id = meta.current_schema_id;
    commit_aligned_snapshot(
        rest,
        router,
        fqn,
        branch_name,
        aligned,
        schema_id,
        summary_props,
        expect,
        meta,
    )
    .await
}

/// Write the data files once, then write manifest + manifest list and commit, retrying only
/// that part after a sequence-number collision. `schema_id` is the schema `aligned` matches
/// (recorded as the snapshot's `schema-id`); `meta` is the table as last read.
#[allow(clippy::too_many_arguments)]
/// Refuse a write whose target ref is a tag. Iceberg commit requirements can assert where a ref
/// points but not its type, and a `set-snapshot-ref` of type `branch` on a tag's name would turn
/// the tag into a branch and move it. Tags are fixed points (for example releases), so IceAge
/// writes only to branches.
fn refuse_write_to_tag(meta: &TableMetadata, fqn: &str, branch_name: &str) -> Result<()> {
    match meta.refs.get(branch_name) {
        Some(r) if !r.ref_type.eq_ignore_ascii_case("branch") => Err(IceAgeError::Conflict(format!(
            "{branch_name} on {fqn} is a {}, not a branch; IceAge writes only to branches, so the {} \
             was left where it is and nothing was committed",
            r.ref_type, r.ref_type
        ))),
        _ => Ok(()),
    }
}

async fn commit_aligned_snapshot(
    rest: &IcebergRestClient,
    router: &StorageRouter,
    fqn: &str,
    branch_name: &str,
    aligned: &[RecordBatch],
    schema_id: i32,
    mut summary_props: BTreeMap<String, String>,
    expect: RefExpectation,
    mut meta: TableMetadata,
) -> Result<i64> {
    check_native_format_version(&meta, "writer")?;
    check_native_write_format_v2(&meta)?;
    refuse_write_to_tag(&meta, fqn, branch_name)?;
    let location = meta.location.trim_end_matches('/').to_string();
    let snapshot_id = generate_snapshot_id();

    let total_rows: i64 = aligned.iter().map(|b| b.num_rows() as i64).sum();

    // The schema the batches were aligned to (not necessarily the current one).
    let write_schema = meta
        .schemas
        .iter()
        .find(|s| s.schema_id == schema_id)
        .cloned()
        .ok_or_else(|| IceAgeError::Iceberg(format!("table {fqn} missing schema {schema_id}")))?;
    let aligned_cols: Vec<String> = aligned
        .first()
        .map(|b| {
            b.schema()
                .fields()
                .iter()
                .map(|f| f.name().clone())
                .collect()
        })
        .unwrap_or_default();
    let spec = partition::resolve_write_spec(
        fqn,
        &meta.partitioning,
        &write_schema,
        (total_rows > 0).then_some(aligned_cols.as_slice()),
    )?;
    let field_ids: std::collections::HashMap<&str, i32> = write_schema
        .fields
        .iter()
        .map(|f| (f.name.as_str(), f.id))
        .collect();

    let mut data_file_entries: Vec<DataFileEntry> = Vec::new();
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

        let groups: Vec<(PartitionKey, Vec<RecordBatch>)> = if spec.is_partitioned() {
            let merged = arrow::compute::concat_batches(&base_schema, aligned)
                .map_err(|e| IceAgeError::Iceberg(format!("batch concat failed: {e}")))?;
            partition::split_by_partition(&spec, &merged)?
                .into_iter()
                .map(|(k, b)| (k, vec![b]))
                .collect()
        } else {
            vec![(Vec::new(), aligned.to_vec())]
        };

        for (key, group) in groups {
            let rows: i64 = group.iter().map(|b| b.num_rows() as i64).sum();
            let pq_buf = encode_parquet(&pq_schema, &group)?;
            let pq_len = pq_buf.len() as i64;
            let pq_path = format!("{location}/data/{snapshot_id}-{}.parquet", Uuid::new_v4());
            router.put_bytes(&pq_path, pq_buf).await?;
            data_file_entries.push(DataFileEntry {
                content: 0,
                file_path: pq_path,
                record_count: rows,
                file_size_in_bytes: pq_len,
                partition: key,
            });
        }
    }
    let added_files = data_file_entries.len() as i32;

    summary_props.insert("operation".into(), "overwrite".into());
    summary_props.insert("added-data-files".into(), added_files.to_string());
    summary_props.insert("added-records".into(), total_rows.to_string());
    summary_props.insert("total-records".into(), total_rows.to_string());
    summary_props.insert("total-data-files".into(), added_files.to_string());
    // The snapshot replaces the branch's rows, so no delete file of the parent carries over.
    summary_props.insert("total-delete-files".into(), "0".into());
    summary_props.insert("total-position-deletes".into(), "0".into());
    summary_props.insert("total-equality-deletes".into(), "0".into());

    let (ns, table) = TableIdent::parse(fqn)?;

    // Where the ref must still be for this write to land. Retrying is only safe while it holds:
    // re-applying on top of a moved ref would replace someone else's commit with these rows.
    let base = match expect {
        RefExpectation::Exactly(expected) => expected,
        RefExpectation::Latest => meta.refs.get(branch_name).map(|r| r.snapshot_id),
    };
    let table_uuid = meta.table_uuid.clone();
    let spec_id = meta.partitioning.default_spec_id;

    let mut attempt = 0usize;
    loop {
        if attempt > 0 {
            commit_retry_backoff(attempt).await;
            meta = rest.load_table(&ns, &table).await?.metadata;
            // The data files were written for this table, schema and partition spec; anything
            // else changed since means they no longer fit, so stop instead of re-applying.
            let changed = if meta.table_uuid != table_uuid {
                Some(format!("table uuid changed to {}", meta.table_uuid))
            } else if meta.partitioning.default_spec_id != spec_id {
                Some("default partition spec changed".to_string())
            } else if branch_name == "main" && meta.current_schema_id != schema_id {
                // A write to `main` made `schema_id` current; a newer current schema wins.
                Some(format!(
                    "current schema changed from {schema_id} to {}",
                    meta.current_schema_id
                ))
            } else if !meta.schemas.iter().any(|s| s.schema_id == schema_id) {
                Some(format!("schema {schema_id} is gone"))
            } else {
                None
            };
            if let Some(why) = changed {
                return Err(IceAgeError::Conflict(format!(
                    "{fqn} changed while writing ({why}); nothing was committed, not retried"
                )));
            }
        }
        // A tag of that name may have appeared while the data files were written.
        refuse_write_to_tag(&meta, fqn, branch_name)?;
        let ref_snapshot = meta.refs.get(branch_name).map(|r| r.snapshot_id);
        if ref_snapshot != base {
            return Err(IceAgeError::Conflict(format!(
                "{branch_name} on {fqn} moved while writing (expected {}, now {}); nothing was committed",
                base.map(|e| e.to_string())
                    .unwrap_or_else(|| "absent".into()),
                ref_snapshot
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "absent".into()),
            )));
        }
        let parent_snapshot_id = ref_snapshot
            .or(meta.current_snapshot_id)
            .filter(|id| *id > 0);
        let seq_num = meta.last_sequence_number + 1;
        let timestamp_ms = Utc::now().timestamp_millis();

        // Manifest and manifest list carry the sequence number and parent, so they are rebuilt
        // on every attempt; the data files above are reused.
        let manifest_bytes = encode_manifest_avro(
            snapshot_id,
            seq_num,
            &write_schema,
            &spec,
            &data_file_entries,
        )?;
        let manifest_len = manifest_bytes.len() as i64;
        let manifest_path = format!(
            "{location}/metadata/{snapshot_id}-{}-m0.avro",
            Uuid::new_v4()
        );
        router.put_bytes(&manifest_path, manifest_bytes).await?;

        let ml_bytes = encode_manifest_list_avro(
            snapshot_id,
            seq_num,
            parent_snapshot_id,
            &[ManifestListWrite {
                manifest_path: &manifest_path,
                manifest_length: manifest_len,
                content: 0,
                partition_spec_id: spec.spec_id,
                added_files_count: added_files,
                added_rows_count: total_rows,
            }],
        )?;
        let ml_path = format!(
            "{location}/metadata/snap-{snapshot_id}-1-{}.avro",
            Uuid::new_v4()
        );
        router.put_bytes(&ml_path, ml_bytes).await?;

        let mut snap_obj = serde_json::Map::new();
        snap_obj.insert("snapshot-id".into(), serde_json::json!(snapshot_id));
        if let Some(pid) = parent_snapshot_id {
            snap_obj.insert("parent-snapshot-id".into(), serde_json::json!(pid));
        }
        snap_obj.insert("sequence-number".into(), serde_json::json!(seq_num));
        snap_obj.insert("timestamp-ms".into(), serde_json::json!(timestamp_ms));
        snap_obj.insert("manifest-list".into(), serde_json::json!(ml_path));
        snap_obj.insert("summary".into(), serde_json::json!(summary_props));
        snap_obj.insert("schema-id".into(), serde_json::json!(schema_id));

        // Refuse, instead of overwrite, if another writer moved (or created) the branch
        // meanwhile; `null` means "the ref must not exist yet".
        let mut requirements = vec![serde_json::json!({
            "type": "assert-ref-snapshot-id",
            "ref": branch_name,
            "snapshot-id": base,
        })];
        if !table_uuid.is_empty() {
            requirements.push(serde_json::json!({"type": "assert-table-uuid", "uuid": table_uuid}));
        }

        let res = rest
            .commit_table(
                &ns,
                &table,
                &CommitTableRequest {
                    requirements,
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
            .await;
        match res {
            Ok(_) => break,
            // Re-read and go round again; the checks at the top of the loop return Conflict if
            // the ref itself moved, so only sequence-number collisions are actually re-applied.
            Err(e) if is_commit_conflict(&e) && attempt < COMMIT_CONFLICT_RETRIES => {
                attempt += 1;
                tracing::warn!(
                    table = fqn,
                    branch = branch_name,
                    attempt,
                    "commit refused; re-checking the ref: if it moved, nothing is committed and \
                     this returns Conflict, otherwise the snapshot is retried: {e}"
                );
            }
            Err(e) => return Err(e),
        }
    }

    Ok(snapshot_id)
}

fn encode_parquet(pq_schema: &Arc<ArrowSchema>, batches: &[RecordBatch]) -> Result<Vec<u8>> {
    let mut pq_buf = Vec::new();
    let props = WriterProperties::builder().build();
    let mut writer = ArrowWriter::try_new(&mut pq_buf, pq_schema.clone(), Some(props))
        .map_err(|e| IceAgeError::Iceberg(format!("Parquet writer init failed: {e}")))?;
    for b in batches {
        if b.num_rows() > 0 {
            let batch_with_ids = RecordBatch::try_new(pq_schema.clone(), b.columns().to_vec())
                .map_err(|e| IceAgeError::Iceberg(format!("Parquet batch schema error: {e}")))?;
            writer
                .write(&batch_with_ids)
                .map_err(|e| IceAgeError::Iceberg(format!("Parquet write failed: {e}")))?;
        }
    }
    writer
        .close()
        .map_err(|e| IceAgeError::Iceberg(format!("Parquet close failed: {e}")))?;
    Ok(pq_buf)
}

fn generate_snapshot_id() -> i64 {
    let raw = (Uuid::new_v4().as_u128() & 0x7FFF_FFFF_FFFF_FFFF) as i64;
    if raw == 0 {
        1
    } else {
        raw
    }
}

pub(crate) fn avro_field<'a>(
    fields: &'a [(String, apache_avro::types::Value)],
    name: &str,
) -> Option<&'a apache_avro::types::Value> {
    fields.iter().find(|(k, _)| k == name).map(|(_, v)| v)
}

pub(crate) fn avro_as_str(v: &apache_avro::types::Value) -> Option<&str> {
    match v {
        apache_avro::types::Value::String(s) => Some(s.as_str()),
        apache_avro::types::Value::Enum(_, s) => Some(s.as_str()),
        apache_avro::types::Value::Union(_, inner) => avro_as_str(inner),
        _ => None,
    }
}

pub(crate) fn avro_as_i32(v: &apache_avro::types::Value) -> Option<i32> {
    match v {
        apache_avro::types::Value::Int(n) => Some(*n),
        apache_avro::types::Value::Union(_, inner) => avro_as_i32(inner),
        _ => None,
    }
}

pub(crate) fn avro_as_i64(v: &apache_avro::types::Value) -> Option<i64> {
    match v {
        apache_avro::types::Value::Long(n) => Some(*n),
        apache_avro::types::Value::Int(n) => Some(*n as i64),
        apache_avro::types::Value::Union(_, inner) => avro_as_i64(inner),
        _ => None,
    }
}

/// Parse a manifest list (format v1 or v2). v1 lists have no `content` or sequence numbers.
pub fn parse_manifest_list(bytes: &[u8]) -> Result<Vec<ManifestListEntry>> {
    let reader = AvroReader::new(Cursor::new(bytes))
        .map_err(|e| IceAgeError::Iceberg(format!("manifest-list Avro open failed: {e}")))?;
    let mut out = Vec::new();
    for item in reader {
        let val =
            item.map_err(|e| IceAgeError::Iceberg(format!("manifest-list Avro entry error: {e}")))?;
        if let apache_avro::types::Value::Record(fields) = val {
            let Some(path) = avro_field(&fields, "manifest_path").and_then(avro_as_str) else {
                continue;
            };
            out.push(ManifestListEntry {
                manifest_path: path.to_string(),
                content: avro_field(&fields, "content")
                    .and_then(avro_as_i32)
                    .unwrap_or(0),
                sequence_number: avro_field(&fields, "sequence_number")
                    .and_then(avro_as_i64)
                    .unwrap_or(0),
                partition_spec_id: avro_field(&fields, "partition_spec_id")
                    .and_then(avro_as_i32)
                    .unwrap_or(0),
                added_snapshot_id: avro_field(&fields, "added_snapshot_id").and_then(avro_as_i64),
            });
        }
    }
    Ok(out)
}

/// Paths of the data manifests in a manifest list (delete manifests are left out).
pub fn parse_manifest_list_paths(bytes: &[u8]) -> Result<Vec<String>> {
    Ok(parse_manifest_list(bytes)?
        .into_iter()
        .filter(|m| m.content == 0)
        .map(|m| m.manifest_path)
        .collect())
}

/// Parse the live (ADDED or EXISTING) entries of a manifest. `manifest_sequence_number` is the
/// manifest's sequence number from the manifest list, inherited by entries that leave theirs null.
pub fn parse_manifest_entries(
    bytes: &[u8],
    manifest_sequence_number: i64,
) -> Result<Vec<ManifestFileEntry>> {
    let reader = AvroReader::new(Cursor::new(bytes))
        .map_err(|e| IceAgeError::Iceberg(format!("manifest Avro open failed: {e}")))?;
    let mut files = Vec::new();
    for item in reader {
        let val =
            item.map_err(|e| IceAgeError::Iceberg(format!("manifest Avro entry error: {e}")))?;
        let apache_avro::types::Value::Record(fields) = val else {
            continue;
        };
        let status = avro_field(&fields, "status")
            .and_then(avro_as_i32)
            .unwrap_or(1);
        if status == 2 {
            // DELETED entry
            continue;
        }
        let Some(apache_avro::types::Value::Record(df_fields)) = avro_field(&fields, "data_file")
        else {
            continue;
        };
        let Some(path) = avro_field(df_fields, "file_path").and_then(avro_as_str) else {
            continue;
        };
        files.push(ManifestFileEntry {
            content: avro_field(df_fields, "content")
                .and_then(avro_as_i32)
                .unwrap_or(0),
            file_path: path.to_string(),
            file_format: avro_field(df_fields, "file_format")
                .and_then(avro_as_str)
                .unwrap_or("PARQUET")
                .to_string(),
            data_sequence_number: avro_field(&fields, "sequence_number")
                .and_then(avro_as_i64)
                .unwrap_or(manifest_sequence_number),
            record_count: avro_field(df_fields, "record_count")
                .and_then(avro_as_i64)
                .unwrap_or(0),
            referenced_data_file: avro_field(df_fields, "referenced_data_file")
                .and_then(avro_as_str)
                .map(str::to_string),
            file_path_bounds: bound_str(df_fields, "lower_bounds", POS_DELETE_FILE_PATH_ID).zip(
                bound_str(df_fields, "upper_bounds", POS_DELETE_FILE_PATH_ID),
            ),
        });
    }
    Ok(files)
}

/// A string bound for column `field_id` from a manifest `lower_bounds`/`upper_bounds` entry
/// (an Avro array of `{key, value}` records).
fn bound_str(
    df_fields: &[(String, apache_avro::types::Value)],
    name: &str,
    field_id: i32,
) -> Option<String> {
    use apache_avro::types::Value;
    let mut v = avro_field(df_fields, name)?;
    while let Value::Union(_, inner) = v {
        v = inner;
    }
    let Value::Array(items) = v else {
        return None;
    };
    items.iter().find_map(|item| {
        let Value::Record(kv) = item else {
            return None;
        };
        if avro_field(kv, "key").and_then(avro_as_i32) != Some(field_id) {
            return None;
        }
        match avro_field(kv, "value")? {
            Value::Bytes(b) => String::from_utf8(b.clone()).ok(),
            Value::Union(_, inner) => match inner.as_ref() {
                Value::Bytes(b) => String::from_utf8(b.clone()).ok(),
                _ => None,
            },
            _ => None,
        }
    })
}

/// Paths of the live data files of a manifest.
pub fn parse_manifest_data_files(bytes: &[u8]) -> Result<Vec<String>> {
    Ok(parse_manifest_entries(bytes, 0)?
        .into_iter()
        .filter(|f| f.content == 0)
        .map(|f| f.file_path)
        .collect())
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

/// Avro schema of a manifest entry whose `data_file.partition` record has `partition_type`.
fn manifest_entry_avro_schema(partition_type: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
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
              {"name": "partition", "type": partition_type, "field-id": 102},
              {"name": "record_count", "type": "long", "field-id": 103},
              {"name": "file_size_in_bytes", "type": "long", "field-id": 104}
            ]
          },
          "field-id": 2
        }
      ]
    })
}

/// One manifest to list in a manifest list written by IceAge.
pub struct ManifestListWrite<'a> {
    pub manifest_path: &'a str,
    pub manifest_length: i64,
    /// 0 = data manifest, 1 = delete manifest.
    pub content: i32,
    pub partition_spec_id: i32,
    pub added_files_count: i32,
    pub added_rows_count: i64,
}

/// Encode a format v2 manifest list. Every manifest is recorded as added by `snapshot_id`.
pub fn encode_manifest_list_avro(
    snapshot_id: i64,
    sequence_number: i64,
    parent_snapshot_id: Option<i64>,
    manifests: &[ManifestListWrite<'_>],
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
    for m in manifests {
        let mut rec = apache_avro::types::Record::new(&schema).ok_or_else(|| {
            IceAgeError::Iceberg("manifest-list Avro schema is not a record".into())
        })?;
        rec.put("manifest_path", m.manifest_path);
        rec.put("manifest_length", m.manifest_length);
        rec.put("partition_spec_id", m.partition_spec_id);
        rec.put("content", m.content);
        rec.put("sequence_number", sequence_number);
        rec.put("min_sequence_number", sequence_number);
        rec.put("added_snapshot_id", snapshot_id);
        rec.put("added_files_count", m.added_files_count);
        rec.put("existing_files_count", 0i32);
        rec.put("deleted_files_count", 0i32);
        rec.put("added_rows_count", m.added_rows_count);
        rec.put("existing_rows_count", 0i64);
        rec.put("deleted_rows_count", 0i64);
        writer
            .append(rec)
            .map_err(|e| IceAgeError::Iceberg(format!("manifest-list Avro write failed: {e}")))?;
    }
    writer
        .into_inner()
        .map_err(|e| IceAgeError::Iceberg(format!("manifest-list Avro flush failed: {e}")))
}

/// Encode a manifest of ADDED entries. A manifest holds one kind of file: data files
/// (`content` 0) or delete files; it is a delete manifest when its first file is a delete file.
pub fn encode_manifest_avro(
    snapshot_id: i64,
    sequence_number: i64,
    table_schema: &IcebergSchema,
    spec: &ResolvedSpec,
    files: &[DataFileEntry],
) -> Result<Vec<u8>> {
    let schema_json = manifest_entry_avro_schema(spec.avro_partition_type());
    let schema = AvroSchema::parse(&schema_json)
        .map_err(|e| IceAgeError::Iceberg(format!("manifest Avro schema error: {e}")))?;
    let mut writer = AvroWriter::with_codec(&schema, Vec::new(), AvroCodec::Deflate);
    let meta_err =
        |e: apache_avro::Error| IceAgeError::Iceberg(format!("manifest Avro metadata error: {e}"));
    writer
        .add_user_metadata(
            "schema".to_string(),
            serde_json::to_string(table_schema)?.as_bytes(),
        )
        .map_err(meta_err)?;
    writer
        .add_user_metadata(
            "schema-id".to_string(),
            table_schema.schema_id.to_string().as_bytes(),
        )
        .map_err(meta_err)?;
    writer
        .add_user_metadata(
            "partition-spec".to_string(),
            serde_json::to_string(&spec.fields_json)?.as_bytes(),
        )
        .map_err(meta_err)?;
    writer
        .add_user_metadata(
            "partition-spec-id".to_string(),
            spec.spec_id.to_string().as_bytes(),
        )
        .map_err(meta_err)?;
    writer
        .add_user_metadata("format-version".to_string(), b"2")
        .map_err(meta_err)?;
    let content = if files.first().is_some_and(|f| f.content != 0) {
        "deletes"
    } else {
        "data"
    };
    writer
        .add_user_metadata("content".to_string(), content.as_bytes())
        .map_err(meta_err)?;
    use apache_avro::types::Value;
    let some_long = |v: i64| Value::Union(1, Box::new(Value::Long(v)));
    for f in files {
        let val = Value::Record(vec![
            ("status".into(), Value::Int(1)),
            ("snapshot_id".into(), some_long(snapshot_id)),
            ("sequence_number".into(), some_long(sequence_number)),
            ("file_sequence_number".into(), some_long(sequence_number)),
            (
                "data_file".into(),
                Value::Record(vec![
                    ("content".into(), Value::Int(f.content)),
                    ("file_path".into(), Value::String(f.file_path.clone())),
                    ("file_format".into(), Value::String("PARQUET".into())),
                    ("partition".into(), spec.avro_partition_value(&f.partition)),
                    ("record_count".into(), Value::Long(f.record_count)),
                    (
                        "file_size_in_bytes".into(),
                        Value::Long(f.file_size_in_bytes),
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
    use iceage_core::puffin::build_statistics_file_metadata;
    use object_store::memory::InMemory;

    fn data_file(path: &str, rows: i64, size: i64) -> DataFileEntry {
        DataFileEntry {
            content: 0,
            file_path: path.into(),
            record_count: rows,
            file_size_in_bytes: size,
            partition: Vec::new(),
        }
    }

    fn data_manifest(path: &str, len: i64, files: i32, rows: i64) -> ManifestListWrite<'_> {
        ManifestListWrite {
            manifest_path: path,
            manifest_length: len,
            content: 0,
            partition_spec_id: 0,
            added_files_count: files,
            added_rows_count: rows,
        }
    }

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
            &ResolvedSpec::unpartitioned(0),
            &[data_file(pq_path, 3, pq_buf.len() as i64)],
        )
        .unwrap();
        let m_path = "s3://othersite/iot/anomalies/metadata/m0.avro";
        router.put_bytes(m_path, m_bytes.clone()).await.unwrap();

        let ml_bytes = encode_manifest_list_avro(
            100,
            1,
            None,
            &[data_manifest(m_path, m_bytes.len() as i64, 1, 3)],
        )
        .unwrap();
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
            partitioning: Default::default(),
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

    // ---- Delete files and partitioned manifests (table safety) ----

    fn ids_parquet(ids: &[i64]) -> Vec<u8> {
        let schema = Arc::new(ArrowSchema::new(vec![ArrowField::new(
            "id",
            DataType::Int64,
            false,
        )]));
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![Arc::new(Int64Array::from(ids.to_vec()))],
        )
        .unwrap();
        let mut buf = Vec::new();
        let mut w = ArrowWriter::try_new(&mut buf, schema, None).unwrap();
        w.write(&batch).unwrap();
        w.close().unwrap();
        buf
    }

    fn position_deletes_parquet(rows: &[(&str, i64)]) -> Vec<u8> {
        let schema = Arc::new(ArrowSchema::new(vec![
            ArrowField::new("file_path", DataType::Utf8, false),
            ArrowField::new("pos", DataType::Int64, false),
        ]));
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(StringArray::from(
                    rows.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
                )),
                Arc::new(Int64Array::from(
                    rows.iter().map(|(_, n)| *n).collect::<Vec<_>>(),
                )),
            ],
        )
        .unwrap();
        let mut buf = Vec::new();
        let mut w = ArrowWriter::try_new(&mut buf, schema, None).unwrap();
        w.write(&batch).unwrap();
        w.close().unwrap();
        buf
    }

    fn ids_schema() -> IcebergSchema {
        IcebergSchema {
            schema_type: "struct".into(),
            schema_id: 0,
            fields: vec![IcebergField {
                id: 1,
                name: "id".into(),
                required: true,
                field_type: serde_json::json!("long"),
                doc: None,
            }],
        }
    }

    /// A table whose one snapshot has one data manifest (sequence `data_seq`) and, when
    /// `deletes` is given, one delete manifest of `content` (1 position, 2 equality) at
    /// sequence `delete_seq`.
    async fn mor_table(
        router: &StorageRouter,
        data_seq: i64,
        deletes: Option<(i32, i64, Vec<u8>)>,
    ) -> (TableMetadata, String) {
        let loc = "s3://mor/ns/t";
        let data_path = format!("{loc}/data/d0.parquet");
        let data = ids_parquet(&[1, 2, 3]);
        let data_len = data.len() as i64;
        router.put_bytes(&data_path, data).await.unwrap();
        let spec = ResolvedSpec::unpartitioned(0);
        let dm = encode_manifest_avro(
            10,
            data_seq,
            &ids_schema(),
            &spec,
            &[data_file(&data_path, 3, data_len)],
        )
        .unwrap();
        let dm_path = format!("{loc}/metadata/dm.avro");
        let dm_len = dm.len() as i64;
        router.put_bytes(&dm_path, dm).await.unwrap();

        // Each manifest is listed with the sequence number it was written with.
        let mut lists = vec![(dm_path.clone(), dm_len, 0, data_seq, 1, 3)];
        if let Some((content, delete_seq, bytes)) = deletes {
            let del_path = format!("{loc}/data/del0.parquet");
            let del_len = bytes.len() as i64;
            router.put_bytes(&del_path, bytes).await.unwrap();
            let delm = encode_manifest_avro(
                11,
                delete_seq,
                &ids_schema(),
                &spec,
                &[DataFileEntry {
                    content,
                    file_path: del_path,
                    record_count: 1,
                    file_size_in_bytes: del_len,
                    partition: Vec::new(),
                }],
            )
            .unwrap();
            let delm_path = format!("{loc}/metadata/delm.avro");
            let delm_len = delm.len() as i64;
            router.put_bytes(&delm_path, delm).await.unwrap();
            lists.push((delm_path, delm_len, 1, delete_seq, 1, 1));
        }
        // The manifest list encoder stamps one sequence number on every manifest; write one
        // list per manifest and stitch the records, so each keeps its own.
        let schema = AvroSchema::parse_str(MANIFEST_LIST_AVRO_SCHEMA).unwrap();
        let mut w = AvroWriter::new(&schema, Vec::new());
        for (path, len, content, seq, files, rows) in &lists {
            let bytes = encode_manifest_list_avro(
                11,
                *seq,
                None,
                &[ManifestListWrite {
                    manifest_path: path,
                    manifest_length: *len,
                    content: *content,
                    partition_spec_id: 0,
                    added_files_count: *files,
                    added_rows_count: *rows,
                }],
            )
            .unwrap();
            for v in AvroReader::new(Cursor::new(bytes.as_slice())).unwrap() {
                w.append(v.unwrap()).unwrap();
            }
        }
        let ml_path = format!("{loc}/metadata/snap-11.avro");
        router
            .put_bytes(&ml_path, w.into_inner().unwrap())
            .await
            .unwrap();

        let mut refs = BTreeMap::new();
        refs.insert(
            "main".into(),
            SnapshotRef {
                snapshot_id: 11,
                ref_type: "branch".into(),
                max_ref_age_ms: None,
            },
        );
        let meta = TableMetadata {
            format_version: 2,
            table_uuid: "uuid-mor".into(),
            location: loc.into(),
            last_sequence_number: 2,
            last_updated_ms: 0,
            last_column_id: 1,
            current_schema_id: 0,
            schemas: vec![ids_schema()],
            current_snapshot_id: Some(11),
            snapshots: vec![Snapshot {
                snapshot_id: 11,
                parent_snapshot_id: None,
                sequence_number: 2,
                timestamp_ms: 1000,
                manifest_list: ml_path,
                summary: SnapshotSummary::default(),
                schema_id: Some(0),
            }],
            properties: BTreeMap::new(),
            refs,
            statistics: vec![],
            partitioning: Default::default(),
        };
        (meta, data_path)
    }

    fn ids_of(batches: &[RecordBatch]) -> Vec<i64> {
        batches
            .iter()
            .flat_map(|b| {
                b.column(0)
                    .as_primitive::<arrow::datatypes::Int64Type>()
                    .values()
                    .to_vec()
            })
            .collect()
    }

    #[tokio::test]
    async fn scan_applies_position_deletes() {
        let router =
            StorageRouter::default().with_memory_store("s3://mor/", Arc::new(InMemory::new()));
        let data_path = "s3://mor/ns/t/data/d0.parquet";
        let dels = position_deletes_parquet(&[(data_path, 1)]);
        let (meta, _) = mor_table(&router, 1, Some((1, 2, dels))).await;

        let rows = scan_table(&router, &meta, None, None).await.unwrap();
        assert_eq!(ids_of(&rows), vec![1, 3], "deleted row 2 must not be read");
        let limited = scan_table(&router, &meta, Some("main"), Some(1))
            .await
            .unwrap();
        assert_eq!(ids_of(&limited), vec![1]);
        let files = plan_snapshot_files(&router, &meta.snapshots[0])
            .await
            .unwrap();
        assert!(files.has_delete_files());
        assert!(files.unsupported_reason().is_none());
        assert!(snapshot_has_delete_files(&router, &meta, None)
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn position_delete_older_than_data_file_does_not_apply() {
        // Spec: a position delete applies only to data files with a data sequence number <= its own.
        let router =
            StorageRouter::default().with_memory_store("s3://mor/", Arc::new(InMemory::new()));
        let data_path = "s3://mor/ns/t/data/d0.parquet";
        let dels = position_deletes_parquet(&[(data_path, 1)]);
        let (meta, _) = mor_table(&router, 3, Some((1, 2, dels))).await;
        let rows = scan_table(&router, &meta, None, None).await.unwrap();
        assert_eq!(ids_of(&rows), vec![1, 2, 3]);
    }

    #[tokio::test]
    async fn scan_refuses_equality_deletes() {
        let router =
            StorageRouter::default().with_memory_store("s3://mor/", Arc::new(InMemory::new()));
        let eq = ids_parquet(&[2]);
        let (meta, _) = mor_table(&router, 1, Some((2, 2, eq))).await;
        let err = scan_table(&router, &meta, None, Some(50))
            .await
            .unwrap_err();
        match err {
            IceAgeError::UnsupportedTable(m) => {
                assert!(m.contains("1 equality delete file(s)"), "{m}");
                assert!(m.contains("merge-on-read"), "{m}");
                assert!(m.contains("compaction"), "{m}");
            }
            other => panic!("expected UnsupportedTable, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn scan_without_deletes_is_unchanged() {
        let router =
            StorageRouter::default().with_memory_store("s3://mor/", Arc::new(InMemory::new()));
        let (meta, _) = mor_table(&router, 1, None).await;
        let rows = scan_table(&router, &meta, None, None).await.unwrap();
        assert_eq!(ids_of(&rows), vec![1, 2, 3]);
        assert!(!snapshot_has_delete_files(&router, &meta, None)
            .await
            .unwrap());
    }

    #[test]
    fn live_record_count_is_unknown_with_delete_files() {
        let m = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        // No delete totals at all (as IceAge 0.1.1 wrote): the summary cannot tell.
        assert_eq!(live_record_count(&m(&[("total-records", "3")])), None);
        assert_eq!(
            live_record_count(&m(&[
                ("total-records", "3"),
                ("total-position-deletes", "0"),
                ("total-delete-files", "0")
            ])),
            Some(3)
        );
        assert_eq!(
            live_record_count(&m(&[
                ("total-records", "3"),
                ("total-position-deletes", "0")
            ])),
            None,
            "only a recorded total-delete-files of 0 proves there are none"
        );
        // total-records minus total-position-deletes is wrong when a delete outlives its row
        // (after compaction), so the summary alone gives no count.
        assert_eq!(
            live_record_count(&m(&[
                ("total-records", "3"),
                ("total-position-deletes", "1"),
                ("total-delete-files", "1")
            ])),
            None
        );
        assert_eq!(
            live_record_count(&m(&[
                ("total-records", "3"),
                ("total-equality-deletes", "1")
            ])),
            None
        );
        assert_eq!(
            live_record_count(&m(&[("total-records", "3"), ("total-delete-files", "2")])),
            None
        );
        assert_eq!(live_record_count(&m(&[])), None);
    }

    /// Spark and PyIceberg carry snapshot totals forward only when the parent had them: a
    /// merge-on-read delete on top of a snapshot written without totals (IceAge 0.1.1) records
    /// total-records 3 but no total-delete-files. The count must not be 3.
    #[tokio::test]
    async fn delete_on_a_parent_without_totals_is_counted_exactly() {
        let router =
            StorageRouter::default().with_memory_store("s3://mor/", Arc::new(InMemory::new()));
        let data_path = "s3://mor/ns/t/data/d0.parquet";
        let dels = position_deletes_parquet(&[(data_path, 1)]);
        let (mut meta, _) = mor_table(&router, 1, Some((1, 2, dels))).await;
        let child = &mut meta.snapshots[0];
        child.parent_snapshot_id = Some(10);
        for (k, v) in [
            ("operation", "delete"),
            ("added-delete-files", "1"),
            ("added-position-deletes", "1"),
            ("total-records", "3"),
        ] {
            child
                .summary
                .additional_properties
                .insert(k.into(), v.into());
        }
        let summary = &meta.snapshots[0].summary.additional_properties;
        assert_eq!(live_record_count(summary), None);
        assert_eq!(summary_has_no_delete_files(summary), None);
        assert_eq!(
            count_live_rows(&router, &meta, &meta.snapshots[0])
                .await
                .unwrap(),
            2
        );
    }

    #[tokio::test]
    async fn count_live_rows_counts_each_applicable_delete_once() {
        let router =
            StorageRouter::default().with_memory_store("s3://mor/", Arc::new(InMemory::new()));
        let data_path = "s3://mor/ns/t/data/d0.parquet";
        // A duplicate, a position past the end of the file (left behind by compaction) and a
        // delete for another file: only position 1 is a live delete.
        let dels = position_deletes_parquet(&[
            (data_path, 1),
            (data_path, 1),
            (data_path, 7),
            ("s3://mor/ns/t/data/gone.parquet", 0),
        ]);
        let (meta, _) = mor_table(&router, 1, Some((1, 2, dels))).await;
        let n = count_live_rows(&router, &meta, &meta.snapshots[0])
            .await
            .unwrap();
        assert_eq!(n, 2);
        let rows = scan_table(&router, &meta, None, None).await.unwrap();
        assert_eq!(ids_of(&rows), vec![1, 3]);

        let eq = ids_parquet(&[2]);
        let (meta, _) = mor_table(&router, 1, Some((2, 2, eq))).await;
        let err = count_live_rows(&router, &meta, &meta.snapshots[0])
            .await
            .unwrap_err();
        assert!(matches!(err, IceAgeError::UnsupportedTable(_)), "{err:?}");
    }

    #[tokio::test]
    async fn format_v3_tables_are_refused_by_the_native_reader() {
        let router =
            StorageRouter::default().with_memory_store("s3://mor/", Arc::new(InMemory::new()));
        let (mut meta, _) = mor_table(&router, 1, None).await;
        meta.format_version = 3;
        let err = scan_table(&router, &meta, None, Some(1)).await.unwrap_err();
        match err {
            IceAgeError::UnsupportedTable(m) => assert!(m.contains("format v3"), "{m}"),
            other => panic!("expected UnsupportedTable, got {other:?}"),
        }
        assert!(matches!(
            count_live_rows(&router, &meta, &meta.snapshots[0]).await,
            Err(IceAgeError::UnsupportedTable(_))
        ));
    }

    async fn put_delete_file(
        router: &StorageRouter,
        paths: arrow::array::ArrayRef,
        pos: arrow::array::ArrayRef,
    ) -> ManifestFileEntry {
        let schema = Arc::new(ArrowSchema::new(vec![
            ArrowField::new("file_path", paths.data_type().clone(), true),
            ArrowField::new("pos", pos.data_type().clone(), true),
        ]));
        let batch = RecordBatch::try_new(schema.clone(), vec![paths, pos]).unwrap();
        let mut buf = Vec::new();
        let mut w = parquet::arrow::ArrowWriter::try_new(&mut buf, schema, None).unwrap();
        w.write(&batch).unwrap();
        w.close().unwrap();
        let path = "s3://warehouse/t/data/del.parquet";
        router
            .put_bytes(path, bytes::Bytes::from(buf))
            .await
            .unwrap();
        ManifestFileEntry {
            content: 1,
            file_path: path.into(),
            file_format: "PARQUET".into(),
            data_sequence_number: 2,
            record_count: 1,
            referenced_data_file: None,
            file_path_bounds: None,
        }
    }

    #[tokio::test]
    async fn fixes_position_delete_reader_rejects_null_positions() {
        let router = StorageRouter::default()
            .with_memory_store("s3://warehouse/", Arc::new(InMemory::new()));
        // NULL pos
        let f = put_delete_file(
            &router,
            Arc::new(StringArray::from(vec!["a", "a"])),
            Arc::new(Int64Array::from(vec![Some(1), None])),
        )
        .await;
        assert!(load_position_delete_file(&router, &f).await.is_err());
        // NULL file_path
        let f = put_delete_file(
            &router,
            Arc::new(StringArray::from(vec![Some("a"), None])),
            Arc::new(Int64Array::from(vec![1, 2])),
        )
        .await;
        assert!(load_position_delete_file(&router, &f).await.is_err());
        // a pos that does not fit int64 is an error, not NULL
        let f = put_delete_file(
            &router,
            Arc::new(StringArray::from(vec!["a"])),
            Arc::new(arrow::array::UInt64Array::from(vec![u64::MAX])),
        )
        .await;
        assert!(load_position_delete_file(&router, &f).await.is_err());
        // valid file still reads
        let f = put_delete_file(
            &router,
            Arc::new(StringArray::from(vec!["a", "a"])),
            Arc::new(Int64Array::from(vec![3, 1])),
        )
        .await;
        assert_eq!(
            load_position_delete_file(&router, &f).await.unwrap()["a"],
            vec![1, 3]
        );
    }

    #[test]
    fn position_delete_bounds_and_referenced_file_limit_where_it_applies() {
        let entry = |content: i32, path: &str, seq: i64| ManifestFileEntry {
            content,
            file_path: path.into(),
            file_format: "PARQUET".into(),
            data_sequence_number: seq,
            record_count: 1,
            referenced_data_file: None,
            file_path_bounds: None,
        };
        let a = entry(0, "s3://b/t/data/a.parquet", 1);
        let c = entry(0, "s3://b/t/data/c.parquet", 1);
        let mut d = entry(1, "s3://b/t/data/del.parquet", 2);
        assert!(d.may_apply_to(&a) && d.may_apply_to(&c));
        d.file_path_bounds = Some((a.file_path.clone(), "s3://b/t/data/b.parquet".into()));
        assert!(d.may_apply_to(&a));
        assert!(!d.may_apply_to(&c));
        d.referenced_data_file = Some(c.file_path.clone());
        assert!(!d.may_apply_to(&a));
        assert!(d.may_apply_to(&c));
        let newer = entry(0, "s3://b/t/data/c.parquet", 3);
        assert!(!d.may_apply_to(&newer), "sequence number rule comes first");
    }

    /// One `long` column, optionally tagged with an Iceberg field id.
    fn long_parquet(name: &str, field_id: Option<i32>, vals: &[i64]) -> Vec<u8> {
        let mut field = ArrowField::new(name, DataType::Int64, false);
        if let Some(id) = field_id {
            field = field.with_metadata(std::collections::HashMap::from([(
                PARQUET_FIELD_ID_KEY.to_string(),
                id.to_string(),
            )]));
        }
        let schema = Arc::new(ArrowSchema::new(vec![field]));
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![Arc::new(Int64Array::from(vals.to_vec()))],
        )
        .unwrap();
        let mut buf = Vec::new();
        let mut w = ArrowWriter::try_new(&mut buf, schema, None).unwrap();
        w.write(&batch).unwrap();
        w.close().unwrap();
        buf
    }

    fn long_field(id: i32, name: &str) -> IcebergField {
        IcebergField {
            id,
            name: name.into(),
            required: false,
            field_type: serde_json::json!("long"),
            doc: None,
        }
    }

    /// Replace the single data file of a `mor_table` with `bytes`, and give the table the schema
    /// history `schemas` (the last one current, and the snapshot's).
    async fn with_file_and_schemas(
        router: &StorageRouter,
        mut meta: TableMetadata,
        data_path: &str,
        bytes: Vec<u8>,
        schemas: Vec<IcebergSchema>,
    ) -> TableMetadata {
        router.put_bytes(data_path, bytes).await.unwrap();
        let current = schemas.last().unwrap().schema_id;
        meta.current_schema_id = current;
        // The scan reads with the snapshot's schema.
        meta.snapshots[0].schema_id = Some(current);
        meta.schemas = schemas;
        meta
    }

    #[test]
    fn fixes_native_write_to_a_tag_name_is_refused() {
        let meta: TableMetadata = serde_json::from_value(serde_json::json!({
            "format-version": 2,
            "table-uuid": "00000000-0000-0000-0000-000000000001",
            "location": "s3://warehouse/mart/t",
            "last-sequence-number": 1,
            "last-updated-ms": 0,
            "last-column-id": 1,
            "current-schema-id": 0,
            "schemas": [{"type": "struct", "schema-id": 0, "fields": []}],
            "default-spec-id": 0,
            "partition-specs": [{"spec-id": 0, "fields": []}],
            "current-snapshot-id": 1,
            "snapshots": [],
            "refs": {
                "main": {"snapshot-id": 1, "type": "branch"},
                "release_v1_0": {"snapshot-id": 1, "type": "tag"}
            }
        }))
        .unwrap();
        let err = refuse_write_to_tag(&meta, "mart.t", "release_v1_0").unwrap_err();
        assert!(matches!(err, IceAgeError::Conflict(_)), "{err:?}");
        assert!(err.to_string().contains("is a tag, not a branch"), "{err}");
        assert!(refuse_write_to_tag(&meta, "mart.t", "main").is_ok());
        assert!(refuse_write_to_tag(&meta, "mart.t", "new_branch").is_ok());
    }

    fn schema_of(id: i32, fields: Vec<IcebergField>) -> IcebergSchema {
        IcebergSchema {
            schema_type: "struct".into(),
            schema_id: id,
            fields,
        }
    }

    #[tokio::test]
    async fn scan_maps_columns_by_field_id_across_a_rename() {
        let router =
            StorageRouter::default().with_memory_store("s3://mor/", Arc::new(InMemory::new()));
        let (meta, data_path) = mor_table(&router, 1, None).await;
        let history = vec![
            schema_of(0, vec![long_field(1, "id")]),
            schema_of(1, vec![long_field(1, "key")]),
        ];

        // Written before the rename, with field ids: read as `key`.
        let meta = with_file_and_schemas(
            &router,
            meta,
            &data_path,
            long_parquet("id", Some(1), &[1, 2, 3]),
            history.clone(),
        )
        .await;
        let rows = scan_table(&router, &meta, None, None).await.unwrap();
        assert_eq!(rows[0].schema().field(0).name(), "key");
        assert_eq!(ids_of(&rows), vec![1, 2, 3]);

        // Without field ids the name `id` cannot be trusted after a rename: refused.
        let meta = with_file_and_schemas(
            &router,
            meta,
            &data_path,
            long_parquet("id", None, &[1, 2, 3]),
            history,
        )
        .await;
        match scan_table(&router, &meta, None, None).await.unwrap_err() {
            IceAgeError::UnsupportedTable(m) => assert!(m.contains("no Iceberg field ids"), "{m}"),
            other => panic!("expected UnsupportedTable, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn scan_does_not_read_a_dropped_column_into_its_readded_namesake() {
        let router =
            StorageRouter::default().with_memory_store("s3://mor/", Arc::new(InMemory::new()));
        let (meta, data_path) = mor_table(&router, 1, None).await;
        // `v` (field 1) was dropped and a new `v` (field 2) added.
        let history = vec![
            schema_of(0, vec![long_field(1, "v")]),
            schema_of(1, vec![]),
            schema_of(2, vec![long_field(2, "v")]),
        ];

        // A file written before the drop carries field 1: the new `v` reads as NULL.
        let meta = with_file_and_schemas(
            &router,
            meta,
            &data_path,
            long_parquet("v", Some(1), &[10, 20, 30]),
            history.clone(),
        )
        .await;
        let rows = scan_table(&router, &meta, None, None).await.unwrap();
        assert_eq!(rows[0].num_rows(), 3);
        assert_eq!(rows[0].column(0).null_count(), 3);

        // The same file without field ids cannot be told apart from a new one: refused.
        let meta = with_file_and_schemas(
            &router,
            meta,
            &data_path,
            long_parquet("v", None, &[10, 20, 30]),
            history,
        )
        .await;
        assert!(matches!(
            scan_table(&router, &meta, None, None).await,
            Err(IceAgeError::UnsupportedTable(_))
        ));

        // With no rename or re-add in the history, files without ids are still matched by name.
        let (meta, _) = mor_table(&router, 1, None).await;
        let rows = scan_table(&router, &meta, None, None).await.unwrap();
        assert_eq!(ids_of(&rows), vec![1, 2, 3]);
    }

    #[tokio::test]
    async fn main_reads_with_the_current_schema_and_snapshots_with_their_own() {
        let router =
            StorageRouter::default().with_memory_store("s3://mor/", Arc::new(InMemory::new()));
        let (meta, data_path) = mor_table(&router, 1, None).await;
        // `id` renamed to `key` after the last snapshot (which keeps schema 0).
        let mut meta = with_file_and_schemas(
            &router,
            meta,
            &data_path,
            long_parquet("id", Some(1), &[1, 2, 3]),
            vec![
                schema_of(0, vec![long_field(1, "id")]),
                schema_of(1, vec![long_field(1, "key")]),
            ],
        )
        .await;
        meta.snapshots[0].schema_id = Some(0);
        for r in [None, Some("main")] {
            let rows = scan_table(&router, &meta, r, None).await.unwrap();
            assert_eq!(rows[0].schema().field(0).name(), "key", "{r:?}");
        }
        let rows = scan_table(&router, &meta, Some("11"), None).await.unwrap();
        assert_eq!(
            rows[0].schema().field(0).name(),
            "id",
            "a snapshot id reads as written"
        );
    }

    #[test]
    fn type_fit_follows_iceberg_promotion_rules() {
        use serde_json::json;
        let fit = |t: &str, w: &str| type_fit(&json!(t), &json!(w));
        assert_eq!(fit("double", "double"), TypeFit::Same);
        assert_eq!(fit("decimal(18,2)", "decimal(18, 2)"), TypeFit::Same);
        assert_eq!(fit("int", "long"), TypeFit::Promote);
        assert_eq!(fit("float", "double"), TypeFit::Promote);
        assert_eq!(fit("decimal(10, 2)", "decimal(18, 2)"), TypeFit::Promote);
        assert_eq!(fit("long", "int"), TypeFit::Narrower);
        assert_eq!(fit("decimal(18, 2)", "decimal(10, 2)"), TypeFit::Narrower);
        assert_eq!(fit("double", "decimal(18, 2)"), TypeFit::Incompatible);
        assert_eq!(
            fit("decimal(18, 2)", "decimal(18, 4)"),
            TypeFit::Incompatible
        );
        assert_eq!(fit("timestamp", "timestamptz"), TypeFit::Incompatible);
        assert_eq!(fit("string", "long"), TypeFit::Incompatible);
        // Nested table types are not compared.
        assert_eq!(
            type_fit(&json!({"type": "struct"}), &json!("long")),
            TypeFit::Same
        );
    }

    #[tokio::test]
    async fn a_value_that_does_not_fit_the_schema_type_is_an_error_not_null() {
        let router =
            StorageRouter::default().with_memory_store("s3://mor/", Arc::new(InMemory::new()));
        let (meta, data_path) = mor_table(&router, 1, None).await;
        let field = ArrowField::new("id", DataType::Utf8, false).with_metadata(
            std::collections::HashMap::from([(PARQUET_FIELD_ID_KEY.to_string(), "1".to_string())]),
        );
        let schema = Arc::new(ArrowSchema::new(vec![field]));
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![Arc::new(StringArray::from(vec!["1", "two", "3"]))],
        )
        .unwrap();
        let mut buf = Vec::new();
        let mut w = ArrowWriter::try_new(&mut buf, schema, None).unwrap();
        w.write(&batch).unwrap();
        w.close().unwrap();
        let meta = with_file_and_schemas(
            &router,
            meta,
            &data_path,
            buf,
            vec![schema_of(0, vec![long_field(1, "id")])],
        )
        .await;
        match scan_table(&router, &meta, None, None).await.unwrap_err() {
            IceAgeError::UnsupportedTable(m) => assert!(m.contains("cannot be read as"), "{m}"),
            other => panic!("expected UnsupportedTable, got {other:?}"),
        }
    }

    /// `s` is a struct `{x: long}` (ids 2, 3), written with field ids.
    fn struct_parquet(child: &str, child_id: i32) -> Vec<u8> {
        let md = |id: i32| {
            std::collections::HashMap::from([(PARQUET_FIELD_ID_KEY.to_string(), id.to_string())])
        };
        let x = ArrowField::new(child, DataType::Int64, true).with_metadata(md(child_id));
        let s_type = DataType::Struct(vec![x.clone()].into());
        let schema = Arc::new(ArrowSchema::new(vec![
            ArrowField::new("id", DataType::Int64, false).with_metadata(md(1)),
            ArrowField::new("s", s_type, true).with_metadata(md(2)),
        ]));
        let s_arr = arrow::array::StructArray::from(vec![(
            Arc::new(x),
            Arc::new(Int64Array::from(vec![10, 20, 30])) as ArrayRef,
        )]);
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![Arc::new(Int64Array::from(vec![1, 2, 3])), Arc::new(s_arr)],
        )
        .unwrap();
        let mut buf = Vec::new();
        let mut w = ArrowWriter::try_new(&mut buf, schema, None).unwrap();
        w.write(&batch).unwrap();
        w.close().unwrap();
        buf
    }

    fn struct_schema(id: i32, child: &str) -> IcebergSchema {
        schema_of(
            id,
            vec![
                long_field(1, "id"),
                IcebergField {
                    id: 2,
                    name: "s".into(),
                    required: false,
                    field_type: serde_json::json!({"type": "struct", "fields": [
                        {"id": 3, "name": child, "required": false, "type": "long"}
                    ]}),
                    doc: None,
                },
            ],
        )
    }

    #[tokio::test]
    async fn nested_columns_are_read_only_when_their_structure_matches() {
        let router =
            StorageRouter::default().with_memory_store("s3://mor/", Arc::new(InMemory::new()));
        let (meta, data_path) = mor_table(&router, 1, None).await;

        // Same structure: read, with the table's own (normalized) struct type.
        let meta = with_file_and_schemas(
            &router,
            meta,
            &data_path,
            struct_parquet("x", 3),
            vec![struct_schema(0, "x")],
        )
        .await;
        let rows = scan_table(&router, &meta, None, None).await.unwrap();
        let s_col = rows[0].column(1).as_struct();
        assert_eq!(s_col.column_names(), vec!["x"]);
        assert_eq!(
            s_col
                .column(0)
                .as_primitive::<arrow::datatypes::Int64Type>()
                .values()
                .to_vec(),
            vec![10, 20, 30]
        );
        assert!(
            rows[0].schema().field(1).data_type()
                == &iceberg_read_type(&meta.schemas[0].fields[1].field_type).unwrap()
        );

        // `s.x` renamed to `s.xx` after the file was written: refused, not read as `x`.
        let meta = with_file_and_schemas(
            &router,
            meta,
            &data_path,
            struct_parquet("x", 3),
            vec![struct_schema(0, "x"), struct_schema(1, "xx")],
        )
        .await;
        match scan_table(&router, &meta, None, None).await.unwrap_err() {
            IceAgeError::UnsupportedTable(m) => assert!(m.contains("nested column \"s\""), "{m}"),
            other => panic!("expected UnsupportedTable, got {other:?}"),
        }

        // A file without the struct column: a typed NULL struct, not a string column.
        let meta = with_file_and_schemas(
            &router,
            meta,
            &data_path,
            long_parquet("id", Some(1), &[1, 2, 3]),
            vec![struct_schema(0, "x")],
        )
        .await;
        let rows = scan_table(&router, &meta, None, None).await.unwrap();
        assert!(matches!(rows[0].column(1).data_type(), DataType::Struct(_)));
        assert_eq!(rows[0].column(1).null_count(), 3);
    }

    /// A data file PyIceberg 0.12.0 wrote (pyarrow 27, `SqlCatalog` append of
    /// `id long, s struct<x string>, l list<long>`; rows (1, {x: "a"}, [10, 11]),
    /// (2, {x: null}, []), (3, null, null)). It carries an `ARROW:schema` hint with
    /// `struct<x: large_string>` and `large_list<int64>`, which the Parquet reader honours.
    const PYICEBERG_NESTED: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/pyiceberg_nested.parquet"
    ));

    #[tokio::test]
    async fn pyiceberg_nested_columns_with_large_arrow_types_are_read() {
        let router =
            StorageRouter::default().with_memory_store("s3://mor/", Arc::new(InMemory::new()));
        let (meta, data_path) = mor_table(&router, 1, None).await;
        let schema = schema_of(
            0,
            vec![
                long_field(1, "id"),
                IcebergField {
                    id: 2,
                    name: "s".into(),
                    required: false,
                    field_type: serde_json::json!({"type": "struct", "fields": [
                        {"id": 4, "name": "x", "required": false, "type": "string"}
                    ]}),
                    doc: None,
                },
                IcebergField {
                    id: 3,
                    name: "l".into(),
                    required: false,
                    field_type: serde_json::json!({"type": "list", "element-id": 5,
                        "element": "long", "element-required": false}),
                    doc: None,
                },
            ],
        );
        let meta = with_file_and_schemas(
            &router,
            meta,
            &data_path,
            PYICEBERG_NESTED.to_vec(),
            vec![schema],
        )
        .await;
        let rows = scan_table(&router, &meta, None, None).await.unwrap();
        let b = arrow::compute::concat_batches(&rows[0].schema(), &rows).unwrap();
        assert_eq!(ids_of(std::slice::from_ref(&b)), vec![1, 2, 3]);

        let s_col = b.column(1).as_struct();
        assert_eq!(s_col.column(0).data_type(), &DataType::Utf8);
        let x = s_col.column(0).as_string::<i32>();
        assert_eq!(x.value(0), "a");
        assert!(x.is_null(1));
        assert!(s_col.is_null(2));

        let l_col = b.column(2).as_list::<i32>();
        assert_eq!(
            l_col
                .value(0)
                .as_primitive::<arrow::datatypes::Int64Type>()
                .values()
                .to_vec(),
            vec![10, 11]
        );
        assert_eq!(l_col.value(1).len(), 0);
        assert!(l_col.is_null(2));
    }

    #[tokio::test]
    async fn scan_with_a_limit_stops_before_later_manifests() {
        let router =
            StorageRouter::default().with_memory_store("s3://mor/", Arc::new(InMemory::new()));
        let (meta, _) = mor_table(&router, 1, None).await;
        // Append a second data manifest that does not exist: a scan that needs it fails, a scan
        // whose limit the first manifest already fills never opens it.
        let ml_path = meta.snapshots[0].manifest_list.clone();
        let existing = router.get_bytes(&ml_path).await.unwrap();
        let schema = AvroSchema::parse_str(MANIFEST_LIST_AVRO_SCHEMA).unwrap();
        let mut w = AvroWriter::new(&schema, Vec::new());
        for v in AvroReader::new(Cursor::new(&existing[..])).unwrap() {
            w.append(v.unwrap()).unwrap();
        }
        let extra = encode_manifest_list_avro(
            11,
            1,
            None,
            &[data_manifest(
                "s3://mor/ns/t/metadata/missing.avro",
                10,
                1,
                5,
            )],
        )
        .unwrap();
        for v in AvroReader::new(Cursor::new(extra.as_slice())).unwrap() {
            w.append(v.unwrap()).unwrap();
        }
        router
            .put_bytes(&ml_path, w.into_inner().unwrap())
            .await
            .unwrap();

        let limited = scan_table(&router, &meta, None, Some(2)).await.unwrap();
        assert_eq!(ids_of(&limited), vec![1, 2]);
        assert!(scan_table(&router, &meta, None, None).await.is_err());
    }

    #[test]
    fn partitioned_manifest_records_spec_id_and_partition_values() {
        let p: PartitionMetadata = serde_json::from_value(serde_json::json!({
            "default-spec-id": 3,
            "partition-specs": [{"spec-id": 3, "fields": [
                {"source-id": 1, "field-id": 1000, "name": "id_trunc", "transform": "truncate[10]"}
            ]}]
        }))
        .unwrap();
        let spec = partition::resolve_write_spec("ns.t", &p, &ids_schema(), None).unwrap();
        let mut f = data_file("s3://w/ns/t/data/a.parquet", 2, 100);
        f.partition = vec![Some(partition::PartitionValue::Long(10))];
        let mut g = data_file("s3://w/ns/t/data/b.parquet", 1, 100);
        g.partition = vec![None];
        let bytes = encode_manifest_avro(5, 1, &ids_schema(), &spec, &[f, g]).unwrap();
        let reader = AvroReader::new(Cursor::new(bytes.as_slice())).unwrap();
        let md = reader.user_metadata().clone();
        assert_eq!(md.get("partition-spec-id").unwrap(), b"3");
        let spec_json: serde_json::Value =
            serde_json::from_slice(md.get("partition-spec").unwrap()).unwrap();
        assert_eq!(spec_json[0]["field-id"], 1000);
        assert_eq!(spec_json[0]["transform"], "truncate[10]");
        let mut partitions = Vec::new();
        for v in reader {
            let apache_avro::types::Value::Record(fields) = v.unwrap() else {
                panic!("not a record")
            };
            let Some(apache_avro::types::Value::Record(df)) = avro_field(&fields, "data_file")
            else {
                panic!("no data_file")
            };
            let Some(apache_avro::types::Value::Record(part)) = avro_field(df, "partition") else {
                panic!("no partition")
            };
            partitions.push(avro_as_i64(&part[0].1));
        }
        assert_eq!(partitions, vec![Some(10), None]);
        let entries = parse_manifest_entries(&bytes, 1).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].data_sequence_number, 1);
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
            &ResolvedSpec::unpartitioned(0),
            &[data_file(
                "s3://warehouse/ns/t/data/part-0.parquet",
                10,
                512,
            )],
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
        let (puffin_bytes, footer_sz) =
            puffin::write(std::slice::from_ref(&blob), "iceage 0.1").unwrap();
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
            partitioning: Default::default(),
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

    /// Retry decisions come from the status and error type; a 5xx is never retried.
    #[test]
    fn commit_conflicts_are_classified_by_status_and_type() {
        let http = |code: u16, ty: &str, msg: &str| {
            IceAgeError::Iceberg(format!(
                "Iceberg REST HTTP {code}: {}",
                serde_json::json!({"error": {"message": msg, "type": ty, "code": code}})
            ))
        };
        let seq = "Cannot add snapshot with sequence number 4 older than last sequence number 4";
        assert!(is_commit_conflict(&IceAgeError::Conflict("409".into())));
        assert!(is_commit_conflict(&http(400, "ValidationException", seq)));
        // Same words in a server error or another 400: not a conflict.
        assert!(!is_commit_conflict(&http(
            500,
            "CommitStateUnknownException",
            "Requirement failed: CommitFailedException older than last sequence number"
        )));
        assert!(!is_commit_conflict(&http(503, "ServiceUnavailable", seq)));
        assert!(!is_commit_conflict(&http(
            400,
            "ValidationException",
            "Invalid schema: older than last sequence number"
        )));
        assert!(!is_commit_conflict(&IceAgeError::Iceberg(
            "REST request failed: Requirement failed".into()
        )));
    }
}

/// Config handshake tests against an in-process axum server that records every request.
#[cfg(test)]
mod rest_config_tests {
    use super::*;
    use axum::body::Bytes;
    use axum::extract::{OriginalUri, State};
    use axum::http::{HeaderMap, Method, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::Router;
    use std::sync::Mutex;

    #[derive(Debug, Clone)]
    struct Seen {
        method: String,
        path: String,
        query: Option<String>,
        auth: Option<String>,
    }

    #[derive(Clone)]
    enum ConfigReply {
        Json(serde_json::Value),
        Status(u16),
    }

    #[derive(Clone)]
    struct MockState {
        config: ConfigReply,
        seen: Arc<Mutex<Vec<Seen>>>,
    }

    async fn handler(
        State(st): State<MockState>,
        method: Method,
        OriginalUri(uri): OriginalUri,
        headers: HeaderMap,
        _body: Bytes,
    ) -> Response {
        let path = uri.path().to_string();
        st.seen.lock().unwrap().push(Seen {
            method: method.to_string(),
            path: path.clone(),
            query: uri.query().map(str::to_string),
            auth: headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string),
        });
        let json = |v: serde_json::Value| axum::Json(v).into_response();
        if path.ends_with("/v1/config") {
            return match &st.config {
                ConfigReply::Json(v) => json(v.clone()),
                ConfigReply::Status(code) => (
                    StatusCode::from_u16(*code).unwrap(),
                    r#"{"error":{"message":"no config route","code":404}}"#,
                )
                    .into_response(),
            };
        }
        let table = serde_json::json!({
            "metadata-location": "s3://bucket/ns/t/metadata/1.metadata.json",
            "metadata": {}
        });
        match (method.as_str(), path.as_str()) {
            ("DELETE", _) => StatusCode::NO_CONTENT.into_response(),
            ("GET", p) if p.ends_with("/namespaces") => {
                json(serde_json::json!({"namespaces": [["ns"]]}))
            }
            ("POST", p) if p.ends_with("/namespaces") => {
                json(serde_json::json!({"namespace": ["ns"], "properties": {}}))
            }
            ("GET", p) if p.ends_with("/tables") || p.ends_with("/views") => {
                json(serde_json::json!({"identifiers": [{"namespace": ["ns"], "name": "t"}]}))
            }
            (_, p) if p.contains("/views") => json(serde_json::json!({})),
            _ => json(table),
        }
    }

    async fn start_mock(config: ConfigReply) -> (String, Arc<Mutex<Vec<Seen>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new().fallback(handler).with_state(MockState {
            config,
            seen: seen.clone(),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), seen)
    }

    /// Call every catalog endpoint the client has.
    async fn exercise_all_routes(rest: &IcebergRestClient) {
        rest.list_namespaces().await.unwrap();
        rest.create_namespace("ns", BTreeMap::new()).await.unwrap();
        rest.list_tables("ns").await.unwrap();
        rest.load_table("ns", "t").await.unwrap();
        rest.load_table_fqn("ns.t").await.unwrap();
        let req = CreateTableRequest {
            name: "t".into(),
            location: None,
            schema: IcebergSchema {
                schema_type: "struct".into(),
                schema_id: 0,
                fields: vec![],
            },
            properties: BTreeMap::new(),
        };
        rest.create_table("ns", &req).await.unwrap();
        rest.register_table("ns", "t", "s3://bucket/m.json")
            .await
            .unwrap();
        let commit = CommitTableRequest {
            requirements: vec![],
            updates: vec![],
        };
        rest.commit_table("ns", "t", &commit).await.unwrap();
        rest.set_properties("ns.t", BTreeMap::new()).await.unwrap();
        rest.list_views("ns").await.unwrap();
        rest.load_view("ns", "v").await.unwrap();
        rest.create_view("ns", &serde_json::json!({"name": "v"}))
            .await
            .unwrap();
        rest.drop_view("ns", "v").await.unwrap();
        rest.drop_table("ns", "t", false).await.unwrap();
        rest.drop_namespace("ns").await.unwrap();
    }

    #[tokio::test]
    async fn config_prefix_is_applied_to_every_route() {
        let (url, seen) = start_mock(ConfigReply::Json(serde_json::json!({
            "defaults": {},
            "overrides": {"prefix": "acct_bucket"}
        })))
        .await;
        let rest = IcebergRestClient::new(
            format!("{url}/"),
            "bearer",
            serde_json::json!({"token": "tok"}),
        )
        .with_warehouse("acct_bucket");
        // A clone shares the resolved config, so the handshake still runs once.
        let clone = rest.clone();
        exercise_all_routes(&rest).await;
        exercise_all_routes(&clone).await;

        let seen = seen.lock().unwrap().clone();
        let config_calls: Vec<_> = seen.iter().filter(|s| s.path == "/v1/config").collect();
        assert_eq!(config_calls.len(), 1, "config fetched once: {seen:#?}");
        assert_eq!(config_calls[0].method, "GET");
        assert_eq!(config_calls[0].auth.as_deref(), Some("Bearer tok"));
        let others: Vec<_> = seen.iter().filter(|s| s.path != "/v1/config").collect();
        assert!(others.len() >= 30, "{others:#?}");
        for s in &others {
            assert!(
                s.path.starts_with("/v1/acct_bucket/namespaces"),
                "{} {} did not use the prefix",
                s.method,
                s.path
            );
            assert_eq!(s.auth.as_deref(), Some("Bearer tok"));
        }
        assert!(others
            .iter()
            .any(|s| s.path == "/v1/acct_bucket/namespaces/ns/register"));
        assert!(others.iter().any(|s| s.method == "DELETE"
            && s.path == "/v1/acct_bucket/namespaces/ns/tables/t"
            && s.query.as_deref() == Some("purgeRequested=false")));

        let cfg = rest.resolved_config().await.unwrap();
        assert!(cfg.from_server);
        assert_eq!(cfg.prefix.as_deref(), Some("acct_bucket"));
        assert_eq!(cfg.base_url, url);
    }

    #[tokio::test]
    async fn warehouse_is_sent_as_config_query_parameter() {
        let (url, seen) = start_mock(ConfigReply::Json(
            serde_json::json!({"defaults": {}, "overrides": {}}),
        ))
        .await;
        let rest = IcebergRestClient::new(&url, "none", serde_json::json!({}))
            .with_warehouse("s3://warehouse/ a&b");
        rest.list_namespaces().await.unwrap();
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen[0].path, "/v1/config");
        let query = seen[0].query.clone().expect("warehouse query parameter");
        let pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        assert_eq!(
            pairs,
            vec![("warehouse".to_string(), "s3://warehouse/ a&b".to_string())]
        );
        // No prefix from the server: routes keep the plain /v1/ shape.
        assert_eq!(seen[1].path, "/v1/namespaces");

        // Without a warehouse no query string is sent at all.
        let (url2, seen2) = start_mock(ConfigReply::Json(
            serde_json::json!({"defaults": {}, "overrides": {}}),
        ))
        .await;
        let rest2 = IcebergRestClient::new(&url2, "none", serde_json::json!({})).with_warehouse("");
        rest2.list_namespaces().await.unwrap();
        assert_eq!(seen2.lock().unwrap()[0].query, None);
    }

    #[tokio::test]
    async fn missing_config_route_falls_back_to_no_prefix() {
        for code in [404u16, 400] {
            let (url, seen) = start_mock(ConfigReply::Status(code)).await;
            let rest = IcebergRestClient::new(&url, "none", serde_json::json!({}))
                .with_warehouse("s3://warehouse/");
            exercise_all_routes(&rest).await;
            let cfg = rest.resolved_config().await.unwrap();
            assert!(!cfg.from_server);
            assert_eq!(cfg.prefix, None);
            let seen = seen.lock().unwrap().clone();
            assert_eq!(
                seen.iter().filter(|s| s.path == "/v1/config").count(),
                1,
                "fallback is cached ({code})"
            );
            for s in seen.iter().filter(|s| s.path != "/v1/config") {
                assert!(s.path.starts_with("/v1/namespaces"), "{code}: {}", s.path);
            }
        }
    }

    #[tokio::test]
    async fn auth_failure_on_config_is_an_error_not_a_fallback() {
        let (url, seen) = start_mock(ConfigReply::Status(401)).await;
        let rest = IcebergRestClient::new(&url, "bearer", serde_json::json!({"token": "bad"}));
        let err = rest.list_namespaces().await.unwrap_err();
        assert!(err.to_string().contains("401"), "{err}");
        // Errors are not cached: the next call tries the handshake again.
        let _ = rest.list_namespaces().await;
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert!(seen.iter().all(|s| s.path == "/v1/config"));
    }

    #[tokio::test]
    async fn uri_override_moves_all_routes() {
        // The server tells the client to use another base URI (here: same host, a base path).
        let (url, seen) = start_mock(ConfigReply::Status(404)).await;
        let (cfg_url, cfg_seen) = start_mock(ConfigReply::Json(serde_json::json!({
            "defaults": {"prefix": "from-defaults"},
            "overrides": {"uri": format!("{url}/api/catalog/")}
        })))
        .await;
        let rest = IcebergRestClient::new(&cfg_url, "none", serde_json::json!({}));
        rest.list_tables("ns").await.unwrap();
        assert_eq!(
            cfg_seen.lock().unwrap().len(),
            1,
            "only config on the first host"
        );
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        assert_eq!(
            seen[0].path,
            "/api/catalog/v1/from-defaults/namespaces/ns/tables"
        );
        assert_eq!(rest.base_url(), cfg_url);
    }

    #[tokio::test]
    async fn invalid_overrides_are_rejected() {
        let (url, _) = start_mock(ConfigReply::Json(serde_json::json!({
            "defaults": {}, "overrides": {"prefix": "../escape"}
        })))
        .await;
        let rest = IcebergRestClient::new(&url, "none", serde_json::json!({}));
        assert!(rest.list_namespaces().await.is_err());

        let (url, _) = start_mock(ConfigReply::Json(serde_json::json!({
            "defaults": {}, "overrides": {"uri": "file:///etc"}
        })))
        .await;
        let rest = IcebergRestClient::new(&url, "none", serde_json::json!({}));
        assert!(rest.list_namespaces().await.is_err());
    }

    #[test]
    fn merge_order_is_defaults_then_client_then_overrides() {
        let mut client = BTreeMap::new();
        client.insert("uri".to_string(), "http://client".to_string());
        client.insert("warehouse".to_string(), "client-wh".to_string());
        client.insert("clients".to_string(), "2".to_string());
        let merged = merge_catalog_config(
            &serde_json::json!({
                "defaults": {"uri": "http://default", "clients": "4", "prefix": "d", "n": 7},
                "overrides": {"warehouse": "s3://server-wh/", "ignored": null}
            }),
            &client,
        );
        assert_eq!(merged["uri"], "http://client");
        assert_eq!(merged["clients"], "2");
        assert_eq!(merged["prefix"], "d");
        assert_eq!(merged["warehouse"], "s3://server-wh/");
        assert_eq!(merged["n"], "7");
        assert!(!merged.contains_key("ignored"));
        // Missing defaults/overrides objects are tolerated.
        assert_eq!(
            merge_catalog_config(&serde_json::json!({}), &client),
            client
        );
    }
}
