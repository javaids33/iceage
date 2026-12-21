//! Tags cannot be dropped through IceAge's branch-drop path, against the live quickstart catalog,
//! with and without the Spark Connect engine.

use std::collections::BTreeMap;
use std::sync::Arc;

use arrow::array::Int64Array;
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::RecordBatch;

use iceage_core::IceAgeError;
use iceage_exec::sail::CatalogBridge;

use iceage_integration_tests::{
    cleanup_ephemeral_namespace, create_ephemeral_namespace, live_router, sail_client,
    site_a_client,
};

#[tokio::test]
async fn live_drop_branch_refuses_tags_and_main_with_and_without_spark_connect() {
    let site_a = site_a_client();
    let router = live_router();
    let sail = sail_client().await.expect("connect to live Spark Connect engine");
    let ns = create_ephemeral_namespace(&site_a)
        .await
        .expect("create ephemeral namespace");

    let outcome: Result<(), String> = async {
        let fqn = format!("{ns}.tagged");
        let bridge = CatalogBridge {
            catalog_id: "site-a",
            rest: &site_a,
            router: &router,
            sail: Some(&sail),
        };
        let schema = Arc::new(Schema::new(vec![Field::new("id", DataType::Int64, false)]));
        let batch =
            RecordBatch::try_new(schema, vec![Arc::new(Int64Array::from(vec![1, 2, 3]))]).unwrap();
        let snap = bridge
            .write_arrow_to_branch(&fqn, None, &[batch], BTreeMap::new())
            .await
            .map_err(|e| format!("seed: {e}"))?;
        site_a
            .create_tag(&fqn, "release_v1", snap, None)
            .await
            .map_err(|e| format!("create tag: {e}"))?;
        bridge
            .create_branch(&fqn, "scratch")
            .await
            .map_err(|e| format!("create branch: {e}"))?;

        let without_sail = CatalogBridge {
            sail: None,
            ..bridge
        };
        for b in [&bridge, &without_sail] {
            let label = if b.sail.is_some() { "spark connect" } else { "rest" };
            match b.drop_branch(&fqn, "release_v1").await {
                Err(IceAgeError::Conflict(m)) if m.contains("is a tag") => {}
                other => return Err(format!("{label}: dropping a tag gave {other:?}")),
            }
            match b.drop_branch(&fqn, "main").await {
                Err(IceAgeError::InvalidInput(_)) => {}
                other => return Err(format!("{label}: dropping main gave {other:?}")),
            }
        }
        let refs = site_a.load_table_fqn(&fqn).await.unwrap().metadata.refs;
        assert_eq!(refs.get("release_v1").map(|r| r.ref_type.as_str()), Some("tag"));
        assert!(refs.contains_key("main"));

        // A real branch still drops, on the REST path.
        without_sail
            .drop_branch(&fqn, "scratch")
            .await
            .map_err(|e| format!("drop branch: {e}"))?;
        let refs = site_a.load_table_fqn(&fqn).await.unwrap().metadata.refs;
        assert!(!refs.contains_key("scratch"));
        assert!(refs.contains_key("release_v1"));
        Ok(())
    }
    .await;

    let _ = sail.release_session().await;
    let cleanup_res = cleanup_ephemeral_namespace(&site_a, &ns).await;
    outcome.unwrap_or_else(|m| panic!("{m}"));
    cleanup_res.expect("cleanup site-a ephemeral namespace");
}
