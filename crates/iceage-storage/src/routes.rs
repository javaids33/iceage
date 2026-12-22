use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

use bytes::Bytes;
use futures::TryStreamExt;
use object_store::aws::AmazonS3Builder;
use object_store::azure::MicrosoftAzureBuilder;
use object_store::gcp::GoogleCloudStorageBuilder;
use object_store::local::LocalFileSystem;
use object_store::memory::InMemory;
use object_store::path::Path as ObjectPath;
use object_store::ObjectStore;
use serde::{Deserialize, Serialize};
use url::Url;

use iceage_core::{IceAgeError, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageProvider {
    Minio,
    AwsS3,
    AzureBlob,
    GcpGcs,
    Local,
    Memory,
}

impl StorageProvider {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Minio => "minio",
            Self::AwsS3 => "aws_s3",
            Self::AzureBlob => "azure_blob",
            Self::GcpGcs => "gcp_gcs",
            Self::Local => "local",
            Self::Memory => "memory",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "minio" | "s3_minio" => Ok(Self::Minio),
            "aws_s3" | "s3" => Ok(Self::AwsS3),
            "azure_blob" | "azure" => Ok(Self::AzureBlob),
            "gcp_gcs" | "gcp" | "gcs" => Ok(Self::GcpGcs),
            "local" | "file" => Ok(Self::Local),
            "memory" => Ok(Self::Memory),
            other => Err(IceAgeError::Storage(format!(
                "unknown storage provider {other:?}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageRouteConfig {
    pub id: String,
    pub name: String,
    pub scheme: String,
    pub prefix: String,
    pub provider: StorageProvider,
    #[serde(default)]
    pub config_json: serde_json::Value,
    #[serde(default)]
    pub credentials_json: serde_json::Value,
    pub created_at: String,
}

impl StorageRouteConfig {
    pub fn masked(&self) -> Self {
        let mut copy = self.clone();
        copy.credentials_json = mask_json_secrets(&self.credentials_json);
        copy
    }
}

pub fn mask_json_secrets(val: &serde_json::Value) -> serde_json::Value {
    match val {
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                let lower = k.to_lowercase();
                let is_secret_key = (lower.contains("secret")
                    || lower.contains("password")
                    || lower.contains("passwd")
                    || lower.contains("token")
                    || lower.contains("key_json")
                    || lower.contains("account_key")
                    || lower.contains("api_key")
                    || lower.contains("private_key")
                    || lower == "sas"
                    || lower == "sig"
                    || lower == "dsn"
                    || lower.contains("connection_string")
                    || lower == "key"
                    || lower.ends_with("_key"))
                    && lower != "access_key_id"
                    && lower != "public_key";
                if is_secret_key {
                    let masked = match v {
                        serde_json::Value::Null => serde_json::Value::String(String::new()),
                        serde_json::Value::String(s) if s.is_empty() => {
                            serde_json::Value::String(String::new())
                        }
                        _ => serde_json::Value::String("***".to_string()),
                    };
                    out.insert(k.clone(), masked);
                } else {
                    out.insert(k.clone(), mask_json_secrets(v));
                }
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(arr.iter().map(mask_json_secrets).collect())
        }
        serde_json::Value::String(s) => {
            serde_json::Value::String(iceage_core::security::redact_secrets(s))
        }
        other => other.clone(),
    }
}

#[derive(Clone, Default)]
pub struct StorageRouter {
    routes: Vec<StorageRouteConfig>,
    memory_stores: HashMap<String, Arc<InMemory>>,
}

impl StorageRouter {
    pub fn new(routes: Vec<StorageRouteConfig>) -> Self {
        Self {
            routes,
            memory_stores: HashMap::new(),
        }
    }

    pub fn with_memory_store(mut self, prefix: impl Into<String>, store: Arc<InMemory>) -> Self {
        self.memory_stores.insert(prefix.into(), store);
        self
    }

    pub fn routes(&self) -> &[StorageRouteConfig] {
        &self.routes
    }

    /// Find longest matching route prefix for a URI. A prefix matches only on a path boundary,
    /// so `s3://bucket` does not match `s3://bucket-other/...`.
    pub fn match_route(&self, uri: &str) -> Option<&StorageRouteConfig> {
        self.routes
            .iter()
            .filter(|r| prefix_matches(uri, &r.prefix))
            .max_by_key(|r| r.prefix.len())
    }

    /// Resolve a URI (`s3://bucket/key`, `gs://bucket/key`, `az://container/key`, `abfs://...`,
    /// `file:///path`, `memory://ns/key`) to `(ObjectStore, ObjectPath)`.
    pub fn resolve(&self, uri: &str) -> Result<(Arc<dyn ObjectStore>, ObjectPath)> {
        // Check explicit in-memory test overrides first by longest prefix
        if let Some((_, store)) = self
            .memory_stores
            .iter()
            .filter(|(prefix, _)| prefix_matches(uri, prefix.as_str()))
            .max_by_key(|(prefix, _)| prefix.len())
        {
            let obj_path = uri_to_object_path(uri)?;
            return Ok((store.clone() as Arc<dyn ObjectStore>, obj_path));
        }

        if let Some(route) = self.match_route(uri) {
            let store = build_store_from_route(route, uri)?;
            let obj_path = if matches!(route.provider, StorageProvider::Local) {
                local_rel_path(route, uri)?
            } else {
                uri_to_object_path(uri)?
            };
            return Ok((store, obj_path));
        }

        // `file://` is never resolved implicitly: table locations come from catalog metadata that
        // any catalog writer controls. Local files need a `local` route whose prefix is a
        // `file://` path; access is confined to that route's root.
        if uri.starts_with("file://") {
            return Err(IceAgeError::Storage(format!(
                "no storage route matches {uri:?}: local files are not served by default. \
                 To allow them, add a storage route with provider \"local\" and a \
                 file:// prefix covering this path (for example prefix \"file:///data/warehouse\", \
                 config {{\"root_path\": \"/data/warehouse\"}})"
            )));
        }
        Err(IceAgeError::Storage(format!(
            "no storage route matches {uri:?}: configure one whose prefix covers this URI"
        )))
    }

    pub async fn get_bytes(&self, uri: &str) -> Result<Bytes> {
        let (store, path) = self.resolve(uri)?;
        let res = store
            .get(&path)
            .await
            .map_err(|e| IceAgeError::Storage(format!("object_store GET {uri} failed: {e}")))?;
        res.bytes()
            .await
            .map_err(|e| IceAgeError::Storage(format!("object_store read {uri} failed: {e}")))
    }

    pub async fn put_bytes(&self, uri: &str, data: impl Into<Bytes>) -> Result<()> {
        let (store, path) = self.resolve(uri)?;
        store
            .put(&path, data.into().into())
            .await
            .map_err(|e| IceAgeError::Storage(format!("object_store PUT {uri} failed: {e}")))?;
        Ok(())
    }

    pub async fn exists(&self, uri: &str) -> Result<bool> {
        let (store, path) = self.resolve(uri)?;
        match store.head(&path).await {
            Ok(_) => Ok(true),
            Err(object_store::Error::NotFound { .. }) => Ok(false),
            Err(e) => Err(IceAgeError::Storage(format!(
                "object_store HEAD {uri} failed: {e}"
            ))),
        }
    }

    pub async fn list_prefix(&self, prefix_uri: &str) -> Result<Vec<String>> {
        let (store, path) = self.resolve(prefix_uri)?;
        let base_prefix = if !self
            .memory_stores
            .iter()
            .any(|(prefix, _)| prefix_matches(prefix_uri, prefix.as_str()))
        {
            if let Some(route) = self.match_route(prefix_uri) {
                if matches!(route.provider, StorageProvider::Local) {
                    route.prefix.trim_end_matches('/').to_string()
                } else {
                    uri_scheme_and_authority(prefix_uri)?
                }
            } else {
                uri_scheme_and_authority(prefix_uri)?
            }
        } else {
            uri_scheme_and_authority(prefix_uri)?
        };
        let metas: Vec<_> = store.list(Some(&path)).try_collect().await.map_err(|e| {
            IceAgeError::Storage(format!("object_store LIST {prefix_uri} failed: {e}"))
        })?;
        Ok(metas
            .into_iter()
            .map(|m| {
                let loc = m.location.as_ref();
                if loc.is_empty() {
                    base_prefix.clone()
                } else {
                    format!("{base_prefix}/{loc}")
                }
            })
            .collect())
    }
}

fn uri_scheme_and_authority(uri: &str) -> Result<String> {
    let url =
        Url::parse(uri).map_err(|e| IceAgeError::Storage(format!("invalid URI {uri:?}: {e}")))?;
    let host = url.host_str().unwrap_or("");
    if host.is_empty() {
        Ok(format!("{}://", url.scheme()))
    } else {
        Ok(format!("{}://{host}", url.scheme()))
    }
}

fn uri_to_object_path(uri: &str) -> Result<ObjectPath> {
    let url =
        Url::parse(uri).map_err(|e| IceAgeError::Storage(format!("invalid URI {uri:?}: {e}")))?;
    let trimmed = url.path().trim_start_matches('/');
    ObjectPath::parse(trimmed)
        .map_err(|e| IceAgeError::Storage(format!("invalid object path in {uri:?}: {e}")))
}

/// True when `uri` is under `prefix` on a path boundary: equal to it, or the prefix ends with `/`,
/// or the next character is `/`.
fn prefix_matches(uri: &str, prefix: &str) -> bool {
    uri.starts_with(prefix)
        && (uri.len() == prefix.len()
            || prefix.ends_with('/')
            || uri[prefix.len()..].starts_with('/'))
}

/// Root directory of a local route: `config_json.root_path`, else the path in its `file://` prefix.
fn local_root(route: &StorageRouteConfig) -> Result<PathBuf> {
    if let Some(root) = cfg_str(&route.config_json, "root_path") {
        return Ok(PathBuf::from(root));
    }
    if route.prefix.starts_with("file://") {
        if let Ok(path) = Url::parse(&route.prefix).and_then(|u| {
            u.to_file_path()
                .map_err(|_| url::ParseError::InvalidDomainCharacter)
        }) {
            return Ok(path);
        }
    }
    Err(IceAgeError::Storage(format!(
        "local storage route {:?} needs config_json.root_path or a file:// prefix",
        route.name
    )))
}

fn local_rel_path(route: &StorageRouteConfig, uri: &str) -> Result<ObjectPath> {
    let stripped = uri
        .strip_prefix(&route.prefix)
        .unwrap_or(uri)
        .trim_start_matches('/');
    // `ObjectPath::parse` rejects `.`, `..` and empty segments, so the path cannot climb out.
    let rel = ObjectPath::parse(stripped)
        .map_err(|e| IceAgeError::Storage(format!("invalid local object path in {uri:?}: {e}")))?;
    ensure_within_root(&local_root(route)?, &rel, uri)?;
    Ok(rel)
}

/// Refuse a path whose nearest existing ancestor resolves (through symlinks) outside `root`.
fn ensure_within_root(root: &FsPath, rel: &ObjectPath, uri: &str) -> Result<()> {
    let root = std::fs::canonicalize(root).map_err(|e| {
        IceAgeError::Storage(format!("local root {} unusable: {e}", root.display()))
    })?;
    let mut probe = root.clone();
    for part in rel.parts() {
        probe.push(part.as_ref());
    }
    loop {
        match std::fs::symlink_metadata(&probe) {
            Ok(_) => break,
            Err(_) => {
                if !probe.pop() {
                    break;
                }
            }
        }
    }
    let real = std::fs::canonicalize(&probe).unwrap_or(probe);
    if real.starts_with(&root) {
        Ok(())
    } else {
        Err(IceAgeError::Storage(format!(
            "{uri:?} resolves outside the local route root"
        )))
    }
}

fn cfg_str<'a>(val: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    val.get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
}

fn cfg_bool(val: &serde_json::Value, key: &str, default: bool) -> bool {
    val.get(key).and_then(|v| v.as_bool()).unwrap_or(default)
}

pub fn build_store_from_route(
    route: &StorageRouteConfig,
    uri: &str,
) -> Result<Arc<dyn ObjectStore>> {
    let url =
        Url::parse(uri).map_err(|e| IceAgeError::Storage(format!("invalid URI {uri:?}: {e}")))?;
    let bucket_or_container = url
        .username()
        .is_empty()
        .then(|| url.host_str().unwrap_or(""))
        .unwrap_or_else(|| url.username());

    match route.provider {
        StorageProvider::Minio | StorageProvider::AwsS3 => {
            let bucket = cfg_str(&route.config_json, "bucket_name").unwrap_or(bucket_or_container);
            let mut builder = AmazonS3Builder::new().with_bucket_name(bucket);
            if let Some(region) = cfg_str(&route.config_json, "region") {
                builder = builder.with_region(region);
            } else {
                builder = builder.with_region("us-east-1");
            }
            if let Some(endpoint) = cfg_str(&route.config_json, "endpoint") {
                builder = builder.with_endpoint(endpoint.to_string());
            }
            let allow_http = cfg_bool(
                &route.config_json,
                "allow_http",
                matches!(route.provider, StorageProvider::Minio),
            );
            builder = builder.with_allow_http(allow_http);

            let path_style = cfg_bool(
                &route.config_json,
                "path_style",
                matches!(route.provider, StorageProvider::Minio),
            );
            builder = builder.with_virtual_hosted_style_request(!path_style);

            if let Some(ak) = cfg_str(&route.credentials_json, "access_key_id") {
                builder = builder.with_access_key_id(ak);
            }
            if let Some(sk) = cfg_str(&route.credentials_json, "secret_access_key") {
                builder = builder.with_secret_access_key(sk);
            }
            if let Some(st) = cfg_str(&route.credentials_json, "session_token") {
                builder = builder.with_token(st);
            }
            if let Some(role_arn) = cfg_str(&route.config_json, "assume_role_arn") {
                return Err(IceAgeError::Storage(format!(
                    "AWS S3 assume_role_arn ({role_arn}) is not supported; configure STS temporary credentials or IAM instance profile"
                )));
            }
            if cfg_bool(&route.config_json, "allow_imdsv1_fallback", false) {
                builder = builder.with_imdsv1_fallback();
            }
            let store = builder
                .build()
                .map_err(|e| IceAgeError::Storage(format!("S3 store build failed: {e}")))?;
            Ok(Arc::new(store))
        }
        StorageProvider::AzureBlob => {
            let container =
                cfg_str(&route.config_json, "container_name").unwrap_or(bucket_or_container);
            let mut builder = MicrosoftAzureBuilder::new().with_container_name(container);
            if let Some(acct) = cfg_str(&route.config_json, "account_name") {
                builder = builder.with_account(acct);
            }
            if let Some(endpoint) = cfg_str(&route.config_json, "endpoint") {
                builder = builder.with_endpoint(endpoint.to_string());
            }
            if let Some(tid) = cfg_str(&route.config_json, "tenant_id") {
                builder = builder.with_tenant_id(tid);
            }
            if let Some(cid) = cfg_str(&route.config_json, "client_id") {
                builder = builder.with_client_id(cid);
            }
            if let Some(cs) = cfg_str(&route.credentials_json, "client_secret") {
                builder = builder.with_client_secret(cs);
            }
            if let Some(ak) = cfg_str(&route.credentials_json, "account_key") {
                builder = builder.with_access_key(ak);
            }
            if let Some(sas) = cfg_str(&route.credentials_json, "sas_token") {
                let pairs: Vec<(String, String)> = sas
                    .trim_start_matches('?')
                    .split('&')
                    .filter_map(|kv| kv.split_once('='))
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect();
                builder = builder.with_sas_authorization(pairs);
            }
            if cfg_bool(&route.config_json, "use_managed_identity", false) {
                builder = builder.with_use_fabric_endpoint(false);
            }
            let store = builder
                .build()
                .map_err(|e| IceAgeError::Storage(format!("Azure Blob build failed: {e}")))?;
            Ok(Arc::new(store))
        }
        StorageProvider::GcpGcs => {
            let bucket = cfg_str(&route.config_json, "bucket_name").unwrap_or(bucket_or_container);
            let mut builder = GoogleCloudStorageBuilder::new().with_bucket_name(bucket);
            if let Some(sa_path) = cfg_str(&route.config_json, "service_account_path") {
                builder = builder.with_service_account_path(sa_path);
            }
            if let Some(sa_json) = cfg_str(&route.credentials_json, "sa_key_json") {
                builder = builder.with_service_account_key(sa_json);
            }
            let store = builder
                .build()
                .map_err(|e| IceAgeError::Storage(format!("GCP GCS build failed: {e}")))?;
            Ok(Arc::new(store))
        }
        StorageProvider::Local => {
            let root_path = local_root(route)?;
            let store = LocalFileSystem::new_with_prefix(root_path)
                .map_err(|e| IceAgeError::Storage(format!("local store init failed: {e}")))?;
            Ok(Arc::new(store))
        }
        StorageProvider::Memory => Ok(Arc::new(InMemory::new())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn route(
        id: &str,
        prefix: &str,
        provider: StorageProvider,
        cfg: serde_json::Value,
        creds: serde_json::Value,
    ) -> StorageRouteConfig {
        StorageRouteConfig {
            id: id.into(),
            name: id.into(),
            scheme: prefix.split("://").next().unwrap().into(),
            prefix: prefix.into(),
            provider,
            config_json: cfg,
            credentials_json: creds,
            created_at: "2026-12-20T00:00:00Z".into(),
        }
    }

    #[tokio::test]
    async fn longest_prefix_routing_and_in_memory_roundtrip() {
        let store_a = Arc::new(InMemory::new());
        let store_b = Arc::new(InMemory::new());
        let router = StorageRouter::new(vec![
            route(
                "wh",
                "s3://warehouse/",
                StorageProvider::Minio,
                json!({"endpoint":"http://127.0.0.1:19000"}),
                json!({"access_key_id":"admin","secret_access_key":"password"}),
            ),
            route(
                "other",
                "s3://othersite/",
                StorageProvider::Minio,
                json!({"endpoint":"http://127.0.0.1:19000"}),
                json!({"access_key_id":"admin","secret_access_key":"password"}),
            ),
        ])
        .with_memory_store("s3://warehouse/", store_a)
        .with_memory_store("s3://othersite/", store_b);

        router
            .put_bytes(
                "s3://warehouse/story/anomalies/data.txt",
                b"site-a".to_vec(),
            )
            .await
            .unwrap();
        router
            .put_bytes("s3://othersite/iot/anomalies/data.txt", b"site-b".to_vec())
            .await
            .unwrap();

        assert_eq!(
            router
                .get_bytes("s3://warehouse/story/anomalies/data.txt")
                .await
                .unwrap(),
            Bytes::from_static(b"site-a")
        );
        assert_eq!(
            router
                .get_bytes("s3://othersite/iot/anomalies/data.txt")
                .await
                .unwrap(),
            Bytes::from_static(b"site-b")
        );
        assert!(router
            .exists("s3://warehouse/story/anomalies/data.txt")
            .await
            .unwrap());
        assert!(!router.exists("s3://warehouse/missing.txt").await.unwrap());
    }

    #[test]
    fn multicloud_route_building_and_secret_masking() {
        let aws_assume_role = route(
            "aws-sts",
            "s3://prod-lake/",
            StorageProvider::AwsS3,
            json!({"region": "us-west-2", "assume_role_arn": "arn:aws:iam::123:role/iceage"}),
            json!({"access_key_id": "AKIA123", "secret_access_key": "supersecret", "session_token": "tok"}),
        );
        let err = build_store_from_route(&aws_assume_role, "s3://prod-lake/ns/tbl/a.parquet")
            .unwrap_err();
        assert!(matches!(err, IceAgeError::Storage(_)));

        let aws = route(
            "aws",
            "s3://prod-lake/",
            StorageProvider::AwsS3,
            json!({"region": "us-west-2", "use_imdsv2": true}),
            json!({
                "access_key_id": "AKIA123",
                "secret_access_key": "supersecret",
                "session_token": "tok",
                "api_key": "ak123",
                "private_key": "pk123",
                "sas": "?sv=2022&sig=abc",
                "sas_token": "sastok",
                "access_token": "acctok",
                "dsn": "postgres://u:p@h/db",
                "connection_string": "Server=db;Password=pw",
                "connection_url": "postgres://alice:pw123@db:5432/app",
                "url": "https://acct.blob.core.windows.net/c?sv=2022-11-02&sig=MySig%3D"
            }),
        );
        let masked = aws.masked();
        assert_eq!(masked.credentials_json["secret_access_key"], "***");
        assert_eq!(masked.credentials_json["session_token"], "***");
        assert_eq!(masked.credentials_json["api_key"], "***");
        assert_eq!(masked.credentials_json["private_key"], "***");
        assert_eq!(masked.credentials_json["sas"], "***");
        assert_eq!(masked.credentials_json["sas_token"], "***");
        assert_eq!(masked.credentials_json["access_token"], "***");
        assert_eq!(masked.credentials_json["dsn"], "***");
        assert_eq!(masked.credentials_json["connection_string"], "***");
        assert_eq!(
            masked.credentials_json["connection_url"],
            "postgres://alice:***@db:5432/app"
        );
        assert_eq!(
            masked.credentials_json["url"],
            "https://acct.blob.core.windows.net/c?sv=2022-11-02&sig=***"
        );
        assert_eq!(masked.credentials_json["access_key_id"], "AKIA123");
        assert!(build_store_from_route(&aws, "s3://prod-lake/ns/tbl/a.parquet").is_ok());

        let aws_imdsv1 = route(
            "aws-v1",
            "s3://prod-lake/",
            StorageProvider::AwsS3,
            json!({"region": "us-west-2", "allow_imdsv1_fallback": true}),
            json!({}),
        );
        assert!(build_store_from_route(&aws_imdsv1, "s3://prod-lake/ns/tbl/a.parquet").is_ok());

        let az = route(
            "az",
            "az://curated/",
            StorageProvider::AzureBlob,
            json!({"account_name": "acct", "tenant_id": "t1", "client_id": "c1"}),
            json!({"client_secret": "azsecret"}),
        );
        assert_eq!(az.masked().credentials_json["client_secret"], "***");
        assert!(build_store_from_route(&az, "az://curated/ns/tbl/a.parquet").is_ok());

        let gcp = route(
            "gcp",
            "gs://analytics-bucket/",
            StorageProvider::GcpGcs,
            json!({"bucket_name": "analytics-bucket"}),
            json!({}),
        );
        assert!(build_store_from_route(&gcp, "gs://analytics-bucket/ns/tbl/a.parquet").is_ok());
    }

    #[tokio::test]
    async fn local_route_list_prefix_preserves_route_prefix() {
        let dir = tempfile::TempDir::new().unwrap();
        let root_str = dir.path().to_string_lossy().to_string();
        let prefix = "local://warehouse/subpath/";
        let router = StorageRouter::new(vec![route(
            "local-wh",
            prefix,
            StorageProvider::Local,
            json!({ "root_path": root_str }),
            json!({}),
        )]);

        let file_uri = "local://warehouse/subpath/ns/tbl/part-0.parquet";
        router
            .put_bytes(file_uri, b"pq-bytes".to_vec())
            .await
            .unwrap();
        let listed = router
            .list_prefix("local://warehouse/subpath/ns/tbl/")
            .await
            .unwrap();
        assert_eq!(listed, vec![file_uri.to_string()]);
        assert_eq!(
            router.get_bytes(&listed[0]).await.unwrap(),
            Bytes::from_static(b"pq-bytes")
        );
    }

    /// Serve one S3 GET and record (path, host, authorization) for each request.
    async fn start_s3_mock() -> (String, Arc<std::sync::Mutex<Vec<(String, String, String)>>>) {
        use axum::extract::{OriginalUri, State};
        use axum::http::HeaderMap;
        use axum::response::IntoResponse;
        type Seen = Arc<std::sync::Mutex<Vec<(String, String, String)>>>;
        async fn handler(
            State(seen): State<Seen>,
            OriginalUri(uri): OriginalUri,
            headers: HeaderMap,
        ) -> axum::response::Response {
            let h = |k: &str| {
                headers
                    .get(k)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string()
            };
            seen.lock()
                .unwrap()
                .push((uri.path().to_string(), h("host"), h("authorization")));
            (
                [
                    ("etag", "\"abc\""),
                    ("last-modified", "Mon, 21 Dec 2026 00:00:00 GMT"),
                ],
                "r2-bytes",
            )
                .into_response()
        }
        let seen: Seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = axum::Router::new()
            .fallback(handler)
            .with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), seen)
    }

    /// A Cloudflare R2 route is an S3 route with a custom endpoint, region `auto` and
    /// path-style addressing (the settings Cloudflare's Trino example for Basin Catalog uses).
    #[tokio::test]
    async fn r2_style_route_signs_for_region_auto_and_uses_path_style() {
        let (endpoint, seen) = start_s3_mock().await;
        let router = StorageRouter::new(vec![route(
            "r2",
            "s3://my-bucket/",
            StorageProvider::AwsS3,
            json!({"endpoint": endpoint, "region": "auto", "path_style": true, "allow_http": true}),
            json!({"access_key_id": "tokenid123", "secret_access_key": "sha256hex"}),
        )]);
        let uri = "s3://my-bucket/__r2_data_catalog/ns/t/data/part-0.parquet";
        assert_eq!(
            router.get_bytes(uri).await.unwrap(),
            Bytes::from_static(b"r2-bytes")
        );
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        let (path, host, auth) = &seen[0];
        assert_eq!(
            path,
            "/my-bucket/__r2_data_catalog/ns/t/data/part-0.parquet"
        );
        assert_eq!(host, endpoint.trim_start_matches("http://"));
        assert!(
            auth.starts_with("AWS4-HMAC-SHA256 Credential=tokenid123/"),
            "{auth}"
        );
        assert!(auth.contains("/auto/s3/aws4_request"), "{auth}");
    }

    /// With `path_style: false` the endpoint is used as given and the bucket is not added to the
    /// path, so a virtual-hosted R2 endpoint must already contain the bucket
    /// (`https://<bucket>.<account_id>.r2.cloudflarestorage.com`).
    #[tokio::test]
    async fn virtual_hosted_route_uses_endpoint_as_given() {
        let (endpoint, seen) = start_s3_mock().await;
        let router = StorageRouter::new(vec![route(
            "r2-vh",
            "s3://my-bucket/",
            StorageProvider::AwsS3,
            json!({"endpoint": endpoint, "region": "auto", "path_style": false, "allow_http": true}),
            json!({"access_key_id": "tokenid123", "secret_access_key": "sha256hex"}),
        )]);
        router
            .get_bytes("s3://my-bucket/ns/t/data/part-0.parquet")
            .await
            .unwrap();
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen[0].0, "/ns/t/data/part-0.parquet");
    }
}
