use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use iceage_core::bundle::{Bundle, GitProvenance, Manifest};
use iceage_core::keyring::{manifest_targets_table, verify_signature_raw, KeyStatus, Keyring};
use iceage_core::puffin::RUSTLAKE_TABLE_CODE_V1;
use iceage_core::Result;

use crate::iceberg::{read_blobs_for_snapshot, TableMetadata, SUMMARY_SHA, SUMMARY_VERSION};
use crate::routes::StorageRouter;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CodeStatus {
    SignedVerified,
    /// The signature is valid, but the bundle's manifest does not target this table.
    TargetMismatch,
    HistoricalVerified,
    UnregisteredSigner,
    RevokedSigner,
    TamperedOrInvalid,
    CompactionInherited,
    UnmanagedWrite,
    StrippedStats,
    NoSnapshots,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitNode {
    pub snapshot_id: i64,
    pub parent_snapshot_id: Option<i64>,
    pub sequence_number: i64,
    pub timestamp_ms: i64,
    pub operation: Option<String>,
    pub summary: BTreeMap<String, String>,
    pub refs: Vec<String>,
    #[serde(default)]
    pub ref_types: BTreeMap<String, String>,
    #[serde(default)]
    pub schema_id: Option<i32>,
    pub on_main_path: bool,
    pub has_puffin_stats: bool,
    pub code_status: CodeStatus,
    pub signer: Option<String>,
    pub code_sha256: Option<String>,
    pub code_version: Option<String>,
    pub manifest: Option<Manifest>,
    pub git_provenance: Option<GitProvenance>,
    pub entrypoint_preview: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchSummary {
    pub name: String,
    pub ref_type: String, // "branch" | "tag"
    pub snapshot_id: i64,
    pub schema_id: Option<i32>,
    pub max_ref_age_ms: Option<i64>,
    pub code_version: Option<String>,
    pub code_status: CodeStatus,
    pub row_count: Option<i64>,
    #[serde(default)]
    pub channel_tier: Option<String>,
    pub role: String, // "production" | "lts" | "release_tag" | "candidate" | "quarantined" | "branch"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitEdge {
    pub from_snapshot_id: i64,
    pub to_snapshot_id: i64,
    pub kind: String, // "parent" | "compaction"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableDag {
    pub fqn: String,
    pub location: String,
    pub held: bool,
    pub main_snapshot_id: Option<i64>,
    pub branches: BTreeMap<String, i64>,
    #[serde(default)]
    pub branch_summaries: Vec<BranchSummary>,
    #[serde(default)]
    pub raw_refs: serde_json::Value,
    pub nodes: Vec<CommitNode>,
    pub edges: Vec<CommitEdge>,
}

pub async fn reconstruct_table_dag(
    router: &StorageRouter,
    fqn: &str,
    metadata: &TableMetadata,
    keyring: &Keyring,
) -> Result<TableDag> {
    let mut refs_by_snap: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    let mut ref_types_by_snap: BTreeMap<i64, BTreeMap<String, String>> = BTreeMap::new();
    let mut branches: BTreeMap<String, i64> = BTreeMap::new();
    for (name, r) in &metadata.refs {
        refs_by_snap
            .entry(r.snapshot_id)
            .or_default()
            .push(name.clone());
        ref_types_by_snap
            .entry(r.snapshot_id)
            .or_default()
            .insert(name.clone(), r.ref_type.clone());
        branches.insert(name.clone(), r.snapshot_id);
    }
    let main_snapshot_id = metadata
        .refs
        .get("main")
        .map(|r| r.snapshot_id)
        .or(metadata.current_snapshot_id)
        .filter(|id| *id > 0);

    // Compute main-line ancestor set
    let mut main_path = HashSet::new();
    let mut walk = main_snapshot_id;
    while let Some(sid) = walk {
        if !main_path.insert(sid) {
            break;
        }
        walk = metadata
            .snapshot_by_id(sid)
            .and_then(|s| s.parent_snapshot_id);
    }

    let mut nodes = Vec::with_capacity(metadata.snapshots.len());
    let mut edges = Vec::new();

    for snap in &metadata.snapshots {
        if let Some(pid) = snap.parent_snapshot_id {
            let kind = if snap.summary.operation.as_deref() == Some("replace") {
                "compaction".to_string()
            } else {
                "parent".to_string()
            };
            edges.push(CommitEdge {
                from_snapshot_id: pid,
                to_snapshot_id: snap.snapshot_id,
                kind,
            });
        }

        let has_puffin_stats = metadata.statistics_for(snap.snapshot_id).is_some();
        let blobs = match read_blobs_for_snapshot(router, metadata, snap.snapshot_id).await {
            Ok(b) => b,
            Err(_) => Vec::new(),
        };

        let mut code_status;
        let mut signer: Option<String> = None;
        let mut code_sha256 = snap.summary.additional_properties.get(SUMMARY_SHA).cloned();
        let mut code_version = snap
            .summary
            .additional_properties
            .get(SUMMARY_VERSION)
            .cloned();
        let mut manifest: Option<Manifest> = None;
        let mut git_provenance: Option<GitProvenance> = None;
        let mut entrypoint_preview: Option<String> = None;

        if let Some(code_blob) = blobs
            .into_iter()
            .find(|b| b.blob_type == RUSTLAKE_TABLE_CODE_V1)
        {
            code_sha256 = code_blob.properties.get("sha256").cloned().or(code_sha256);
            code_version = code_blob
                .properties
                .get("version")
                .cloned()
                .or(code_version);
            signer = code_blob.properties.get("signer").cloned();

            match verify_signature_raw(&code_blob.payload, &code_blob.properties) {
                Ok(verified_signer) => {
                    signer = Some(verified_signer.clone());
                    code_status = match keyring.get_by_pubkey(&verified_signer) {
                        Some(k) => match k.status {
                            KeyStatus::Active => CodeStatus::SignedVerified,
                            KeyStatus::HistoricalVerifyOnly => CodeStatus::HistoricalVerified,
                            KeyStatus::Revoked => CodeStatus::RevokedSigner,
                        },
                        None => CodeStatus::UnregisteredSigner,
                    };
                }
                Err(_) => {
                    code_status = CodeStatus::TamperedOrInvalid;
                }
            }

            let mut targets_table = false;
            if let Ok(bundle) = Bundle::unpack(&code_blob.payload) {
                if let Ok(m) = bundle.manifest() {
                    git_provenance = m.git.clone();
                    targets_table = manifest_targets_table(&m, fqn);
                    if let Ok(outs) = m.resolved_outputs() {
                        if let Some(out_spec) = outs.iter().find(|o| o.target == fqn) {
                            if let Some(ep_bytes) = bundle.files.get(&out_spec.entrypoint) {
                                entrypoint_preview = Some(preview_entrypoint(&m.kind, ep_bytes));
                            }
                        }
                    }
                    manifest = Some(m);
                }
            }
            // A valid signature only proves who signed the bundle, not which table it is for.
            if matches!(
                code_status,
                CodeStatus::SignedVerified | CodeStatus::HistoricalVerified
            ) && !targets_table
            {
                code_status = CodeStatus::TargetMismatch;
            }
        } else if snap.summary.additional_properties.contains_key(SUMMARY_SHA) {
            code_status = CodeStatus::StrippedStats;
        } else if snap.summary.operation.as_deref() == Some("replace") {
            code_status = CodeStatus::CompactionInherited;
        } else {
            code_status = CodeStatus::UnmanagedWrite;
        }

        let mut summary = snap.summary.additional_properties.clone();
        if let Some(op) = &snap.summary.operation {
            summary.insert("operation".to_string(), op.clone());
        }

        nodes.push(CommitNode {
            snapshot_id: snap.snapshot_id,
            parent_snapshot_id: snap.parent_snapshot_id,
            sequence_number: snap.sequence_number,
            timestamp_ms: snap.timestamp_ms,
            operation: snap.summary.operation.clone(),
            summary,
            refs: refs_by_snap
                .get(&snap.snapshot_id)
                .cloned()
                .unwrap_or_default(),
            ref_types: ref_types_by_snap
                .get(&snap.snapshot_id)
                .cloned()
                .unwrap_or_default(),
            schema_id: snap.schema_id,
            on_main_path: main_path.contains(&snap.snapshot_id),
            has_puffin_stats,
            code_status,
            signer,
            code_sha256,
            code_version,
            manifest,
            git_provenance,
            entrypoint_preview,
        });
    }

    nodes.sort_by_key(|n| (n.sequence_number, n.timestamp_ms));

    let node_by_id: BTreeMap<i64, &CommitNode> = nodes.iter().map(|n| (n.snapshot_id, n)).collect();
    let mut branch_summaries = Vec::with_capacity(metadata.refs.len());
    for (name, r) in &metadata.refs {
        let node_opt = node_by_id.get(&r.snapshot_id).copied();
        // Live rows: delete files are subtracted, and the count is unknown (None) when the
        // summary cannot say how many rows equality deletes removed.
        let row_count = node_opt.and_then(|n| crate::iceberg::live_record_count(&n.summary));
        let role = classify_ref_role(name, &r.ref_type);
        let channel_tier = if name == "main" {
            Some("CURRENT".to_string())
        } else if name.to_ascii_lowercase().contains("lts") {
            Some("LTS".to_string())
        } else if name.to_ascii_lowercase().contains("canary") {
            Some("CANARY".to_string())
        } else {
            None
        };
        branch_summaries.push(BranchSummary {
            name: name.clone(),
            ref_type: r.ref_type.clone(),
            snapshot_id: r.snapshot_id,
            schema_id: node_opt.and_then(|n| n.schema_id),
            max_ref_age_ms: r.max_ref_age_ms,
            code_version: node_opt.and_then(|n| n.code_version.clone()),
            code_status: node_opt
                .map(|n| n.code_status.clone())
                .unwrap_or(CodeStatus::NoSnapshots),
            row_count,
            channel_tier,
            role,
        });
    }
    branch_summaries.sort_by(|a, b| {
        let rank = |s: &BranchSummary| match s.role.as_str() {
            "production" => 0,
            "lts" => 1,
            "release_tag" => 2,
            "candidate" => 3,
            "quarantined" => 4,
            _ => 5,
        };
        (rank(a), &a.name).cmp(&(rank(b), &b.name))
    });

    let raw_refs = serde_json::to_value(&metadata.refs).unwrap_or_else(|_| serde_json::json!({}));

    Ok(TableDag {
        fqn: fqn.to_string(),
        location: metadata.location.clone(),
        held: metadata.is_held(),
        main_snapshot_id,
        branches,
        branch_summaries,
        raw_refs,
        nodes,
        edges,
    })
}

fn classify_ref_role(name: &str, ref_type: &str) -> String {
    if name == "main" {
        return "production".to_string();
    }
    if ref_type.eq_ignore_ascii_case("tag") {
        return "release_tag".to_string();
    }
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("lts") || lower.contains("_lts") || lower.contains("-lts") {
        return "lts".to_string();
    }
    if lower.starts_with("bad_")
        || lower.starts_with("hotfix_bad")
        || lower.contains("quarantine")
        || lower.contains("broken")
    {
        return "quarantined".to_string();
    }
    if lower.starts_with("pr_")
        || lower.starts_with("try_")
        || lower.starts_with("feat_")
        || lower.starts_with("canary")
    {
        return "candidate".to_string();
    }
    "branch".to_string()
}

fn preview_entrypoint(kind: &str, bytes: &[u8]) -> String {
    if kind == "wasm" {
        return format!("<WASM binary: {} bytes>", bytes.len());
    }
    let text = String::from_utf8_lossy(bytes);
    const MAX_PREVIEW: usize = 4096;
    if text.len() > MAX_PREVIEW {
        let mut cut = MAX_PREVIEW;
        while cut > 0 && !text.is_char_boundary(cut) {
            cut -= 1;
        }
        format!("{}...\n/* truncated */", &text[..cut])
    } else {
        text.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iceberg::{Snapshot, SnapshotRef, SnapshotSummary};
    use iceage_core::bundle::Bundle;
    use iceage_core::keyring::{sign_bundle, signing_key_from_hex};
    use iceage_core::puffin::{self, build_statistics_file_metadata, Blob};
    use object_store::memory::InMemory;
    use std::sync::Arc;

    #[tokio::test]
    async fn reconstructs_dag_with_unregistered_and_verified_signers() {
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://warehouse/", mem);

        let mut kr = Keyring::default();
        let (_k_known, priv_known) = kr.generate_key("ci", "eng").unwrap();
        let sk_known = signing_key_from_hex(&priv_known).unwrap();

        let mut tmp_kr = Keyring::default();
        let (_k_unknown, priv_unknown) = tmp_kr.generate_key("ephemeral", "demo").unwrap();
        let sk_unknown = signing_key_from_hex(&priv_unknown).unwrap();

        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            br#"{"name":"anom","version":"1.0.0","kind":"sql","target":"story.anomalies","entrypoint":"q.sql","inputs":{"r":"iot.readings"}}"#.to_vec(),
        );
        files.insert("q.sql".into(), b"SELECT * FROM {{r}}".to_vec());
        let bundle = Bundle::new(files).unwrap();
        let packed = bundle.pack().unwrap();

        let props1 = sign_bundle(&bundle, &sk_unknown).unwrap();
        let blob1 = Blob::new_table_code(10, 1, packed.clone(), props1);
        let (p1, f1) = puffin::write(&[blob1.clone()], "exectable 0.1").unwrap();
        let sp1 = "s3://warehouse/story/anomalies/metadata/10.stats";
        router.put_bytes(sp1, p1.clone()).await.unwrap();

        let props2 = sign_bundle(&bundle, &sk_known).unwrap();
        let blob2 = Blob::new_table_code(20, 2, packed, props2);
        let (p2, f2) = puffin::write(&[blob2.clone()], "iceage 0.1").unwrap();
        let sp2 = "s3://warehouse/story/anomalies/metadata/20.stats";
        router.put_bytes(sp2, p2.clone()).await.unwrap();

        let meta = TableMetadata {
            format_version: 2,
            table_uuid: "u1".into(),
            location: "s3://warehouse/story/anomalies".into(),
            last_sequence_number: 2,
            last_updated_ms: 0,
            last_column_id: 1,
            current_schema_id: 0,
            schemas: vec![],
            current_snapshot_id: Some(20),
            snapshots: vec![
                Snapshot {
                    snapshot_id: 10,
                    parent_snapshot_id: None,
                    sequence_number: 1,
                    timestamp_ms: 1000,
                    manifest_list: "".into(),
                    summary: SnapshotSummary {
                        operation: Some("overwrite".into()),
                        additional_properties: BTreeMap::new(),
                    },
                    schema_id: None,
                },
                Snapshot {
                    snapshot_id: 20,
                    parent_snapshot_id: Some(10),
                    sequence_number: 2,
                    timestamp_ms: 2000,
                    manifest_list: "".into(),
                    summary: SnapshotSummary {
                        operation: Some("overwrite".into()),
                        additional_properties: BTreeMap::new(),
                    },
                    schema_id: None,
                },
            ],
            properties: BTreeMap::new(),
            refs: BTreeMap::from([(
                "main".into(),
                SnapshotRef {
                    snapshot_id: 20,
                    ref_type: "branch".into(),
                    max_ref_age_ms: None,
                },
            )]),
            partitioning: Default::default(),
            statistics: vec![
                build_statistics_file_metadata(10, sp1, p1.len(), f1, &[blob1]),
                build_statistics_file_metadata(20, sp2, p2.len(), f2, &[blob2]),
            ],
        };

        let dag = reconstruct_table_dag(&router, "story.anomalies", &meta, &kr)
            .await
            .unwrap();
        assert_eq!(dag.nodes.len(), 2);
        assert_eq!(dag.nodes[0].code_status, CodeStatus::UnregisteredSigner);
        assert_eq!(dag.nodes[1].code_status, CodeStatus::SignedVerified);
        assert_eq!(
            dag.nodes[1].entrypoint_preview.as_deref(),
            Some("SELECT * FROM {{r}}")
        );
        assert_eq!(dag.edges.len(), 1);
    }

    #[test]
    fn preview_entrypoint_handles_multibyte_utf8_at_limit() {
        let mut s = "a".repeat(4095);
        s.push('🦀'); // 4-byte UTF-8 char spanning byte indices 4095..4099
        s.push_str("SELECT 1;");
        let preview = preview_entrypoint("sql", s.as_bytes());
        assert!(preview.ends_with("...\n/* truncated */"));
        assert_eq!(preview, format!("{}...\n/* truncated */", "a".repeat(4095)));
    }
}
