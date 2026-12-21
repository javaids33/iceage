use std::collections::BTreeMap;

use serde_json::json;
use uuid::Uuid;

use iceage_core::Result;
use iceage_exec::sail::SailClient;
use iceage_storage::iceberg::IcebergRestClient;
use iceage_storage::routes::{StorageProvider, StorageRouteConfig, StorageRouter};

pub fn sail_remote() -> String {
    std::env::var("ICEAGE_SAIL_REMOTE")
        .or_else(|_| std::env::var("EXT_SAIL_REMOTE"))
        .unwrap_or_else(|_| "sc://127.0.0.1:15051".to_string())
}

pub async fn sail_client() -> Result<SailClient> {
    SailClient::connect(&sail_remote()).await
}

pub fn site_a_uri() -> String {
    std::env::var("ICEAGE_CATALOG_A_URI")
        .or_else(|_| std::env::var("EXT_CATALOG_URI"))
        .unwrap_or_else(|_| "http://127.0.0.1:18181".to_string())
}

pub fn site_b_uri() -> String {
    std::env::var("ICEAGE_CATALOG_B_URI")
        .or_else(|_| std::env::var("EXT_CATALOG_B_URI"))
        .unwrap_or_else(|_| "http://127.0.0.1:18182".to_string())
}

pub fn s3_endpoint() -> String {
    std::env::var("ICEAGE_S3_ENDPOINT")
        .or_else(|_| std::env::var("EXT_S3_ENDPOINT"))
        .unwrap_or_else(|_| "http://127.0.0.1:19000".to_string())
}

pub fn site_a_client() -> IcebergRestClient {
    IcebergRestClient::new(site_a_uri(), "none", json!({}))
}

pub fn site_b_client() -> IcebergRestClient {
    IcebergRestClient::new(site_b_uri(), "none", json!({}))
}

pub fn live_router() -> StorageRouter {
    let endpoint = s3_endpoint();
    let access_key = std::env::var("AWS_ACCESS_KEY_ID").unwrap_or_else(|_| "admin".to_string());
    let secret_key =
        std::env::var("AWS_SECRET_ACCESS_KEY").unwrap_or_else(|_| "password".to_string());
    let region = std::env::var("AWS_REGION").unwrap_or_else(|_| "us-east-1".to_string());
    let creds = json!({
        "access_key_id": access_key,
        "secret_access_key": secret_key,
    });

    let routes = [
        ("route-warehouse", "minio-warehouse", "s3://warehouse/", "warehouse"),
        ("route-othersite", "minio-othersite", "s3://othersite/", "othersite"),
        ("route-jobs", "minio-jobs", "s3://jobs/", "jobs"),
    ]
    .into_iter()
    .map(|(id, name, prefix, bucket)| StorageRouteConfig {
        id: id.to_string(),
        name: name.to_string(),
        scheme: "s3".to_string(),
        prefix: prefix.to_string(),
        provider: StorageProvider::Minio,
        config_json: json!({
            "endpoint": endpoint,
            "region": region,
            "bucket_name": bucket,
            "allow_http": true,
            "path_style": true,
        }),
        credentials_json: creds.clone(),
        created_at: "2026-12-20T00:00:00Z".to_string(),
    })
    .collect();

    StorageRouter::new(routes)
}

/// Prefix of the namespaces the live tests create and may drop: `iceage_test` unless
/// `ICEAGE_TEST_NAMESPACE_PREFIX` sets another (letters, digits and `_` only), so a run against a
/// shared catalog can keep to a namespace family agreed with its owners.
pub fn test_namespace_prefix() -> String {
    std::env::var("ICEAGE_TEST_NAMESPACE_PREFIX")
        .ok()
        .map(|p| p.trim().trim_end_matches('_').to_string())
        .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or_else(|| "iceage_test".to_string())
}

/// A fresh namespace name: `<prefix>_<8 hex>`.
pub fn unique_test_namespace() -> String {
    let short = Uuid::new_v4().simple().to_string();
    format!("{}_{}", test_namespace_prefix(), &short[..8])
}

/// Drops all tables and views inside `ns`, then drops `ns`. Safe to call on partially
/// populated ephemeral namespaces.
pub async fn cleanup_ephemeral_namespace(client: &IcebergRestClient, ns: &str) -> Result<()> {
    assert!(
        ns.starts_with(&format!("{}_", test_namespace_prefix())),
        "refusing to clean up non-test namespace {ns:?}"
    );
    if let Ok(tables) = client.list_tables(ns).await {
        for t in tables {
            if let Ok(loaded) = client.load_table(ns, &t.name).await {
                let branches: Vec<String> = loaded
                    .metadata
                    .refs
                    .keys()
                    .filter(|r| r.as_str() != "main")
                    .cloned()
                    .collect();
                for br in branches {
                    let _ = client.drop_branch(&t.fqn(), &br).await;
                }
            }
            let _ = client.drop_table(ns, &t.name, true).await;
        }
    }
    if let Ok(views) = client.list_views(ns).await {
        for v in views {
            let _ = client.drop_view(ns, &v.name).await;
        }
    }
    let _ = client.drop_namespace(ns).await;
    Ok(())
}

pub async fn create_ephemeral_namespace(client: &IcebergRestClient) -> Result<String> {
    let ns = unique_test_namespace();
    client.create_namespace(&ns, BTreeMap::new()).await?;
    Ok(ns)
}
