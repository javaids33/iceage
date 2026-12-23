use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use arrow::array::{Float64Array, Int64Array, StringArray};
use arrow::datatypes::{DataType, Field as ArrowField, Schema as ArrowSchema};
use arrow::record_batch::RecordBatch;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::process::Command;

use iceage_cicd::channels::{AddConsumerRequest, CreateChannelRequest};
use iceage_cicd::pr::{approve_pr, open_pr, CicdContext, OpenPrRequest};
use iceage_core::bundle::Bundle;
use iceage_core::keyring::{sign_bundle, KeyStatus};
use iceage_core::{IceAgeError, Result};
use iceage_exec::runner::{execute_bundle_on_branch, BuildBranchOptions, ExecContext};
use iceage_storage::db::{GitRepoRecord, PullRequestRecord, StateDb};
use iceage_storage::iceberg::{attach_code, write_arrow_snapshot, SUMMARY_SHA, SUMMARY_VERSION};

use crate::state::AppState;

const DEMO_KEY_LABEL: &str = "iceage-release-bot";
const DEMO_KEY_OWNER: &str = "release-eng@iceage.dev";
const RAW_ORDERS_FQN: &str = "raw.orders";
const MART_REVENUE_FQN: &str = "mart.orders_revenue";
const MART_REVENUE_LTS_VIEW: &str = "mart.orders_revenue_v1_lts";
const FEAT_BRANCH: &str = "feat_v2_enrichment";
const HOTFIX_BRANCH: &str = "hotfix_bad_nulls";
const GITOPS_REPO_NAME: &str = "gitops-demo-repo";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeedMultibranchResponse {
    pub ok: bool,
    pub catalog_id: String,
    pub target_table: String,
    pub compat_view: String,
    pub sail_used: bool,
    pub signing_key_id: String,
    pub v1_snapshot_id: String,
    pub branches: Vec<String>,
    pub channels: Vec<String>,
    pub prs: Vec<serde_json::Value>,
    pub gitops_repo: serde_json::Value,
}

/// Seed the multi-branch + LTS release channels + GitOps demo from a clean slate. Each run first
/// removes the previous demo's PRs, channels, view and tables (`reset_demo_state`), so running it
/// twice gives the same result: the same PR statuses, PR #1 mergeable, and tags never moved.
/// - `iceage-release-bot` ACTIVE Ed25519 key
/// - `raw.orders` seed table (created if missing)
/// - `mart.orders_revenue` v1.0.0 (`day, orders, revenue`, `cron(*/10 * * * ? *)`) on `main`
/// - Pinned Iceberg tag `release_v1_0` + branch `lts_v1`
/// - Compat view `mart.orders_revenue_v1_lts` + `v1-lts` (LTS, sunset `2027-06-01T00:00:00Z`) and
///   `v2-current` (CURRENT, `main`) release channels
/// - 3 BI/dbt consumers on `v1-lts` (`looker:cfo_daily_revenue`, `tableau:regional_ops`, `dbt:finance_close_mart`)
/// - Feature branch `feat_v2_enrichment` (signed v2.0.0 adding `avg_order_value`) as an open PR
///   that needs a review from someone other than its author
/// - Broken hotfix branch `hotfix_bad_nulls` (fails the `not_null(revenue)` gate) as an open PR
///   with failing checks
/// - Local GitOps repo `.iceage/gitops-demo-repo` initialized and registered in `git_repos`
/// - Guardrail `table:mart.orders_revenue` with `require_independent_approver` on
/// Row diff for a PR seeded without LakeSail, computed with the same `diff_snapshots` code path
/// that real PRs use (Arrow diff when there is no Sail), so the demo shows real counts and samples.
async fn seeded_row_diff(
    catalog_id: &str,
    rest: &iceage_storage::iceberg::IcebergRestClient,
    router: &iceage_storage::routes::StorageRouter,
    head_snap: i64,
    base_snap: i64,
) -> serde_json::Value {
    let bridge = iceage_exec::sail::CatalogBridge {
        catalog_id,
        rest,
        router,
        sail: None,
    };
    match bridge
        .diff_snapshots(MART_REVENUE_FQN, head_snap, Some(base_snap), 20)
        .await
        .and_then(|d| Ok(serde_json::to_value(d)?))
    {
        Ok(v) => json!({ MART_REVENUE_FQN: v }),
        Err(e) => {
            tracing::warn!("demo seed: row diff failed: {e}");
            json!({})
        }
    }
}

pub async fn seed_multibranch_demo(
    state: &AppState,
    catalog_id: &str,
) -> Result<SeedMultibranchResponse> {
    let target_cat_id = if catalog_id.trim().is_empty() {
        "site-a"
    } else {
        catalog_id.trim()
    };
    let cat = state.catalog_record(target_cat_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail_opt = state.sail_client(&cat)?;

    // 1. Ensure ACTIVE Ed25519 key `iceage-release-bot` exists with local private key
    let (key_rec, signing_key) = ensure_demo_signing_key(state)?;
    let keyring = state.keyring()?;

    // 2. Ensure local GitOps demo repository exists and is registered in `git_repos`
    let gitops_repo = ensure_gitops_demo_repo(state).await?;

    // 2b. Table guardrail for the demo target: signed bundles, passing gates, schema changes
    // need approval, and the PR author never counts as their own reviewer.
    let demo_scope = format!("table:{MART_REVENUE_FQN}");
    let req: iceage_cicd::guardrails::UpsertGuardrailRequest = serde_json::from_value(json!({
        "scope": demo_scope,
        "require_signed_bundle": true,
        "require_active_signer": true,
        "require_gates_pass": true,
        "schema_change_policy": "require_approval",
        "require_approvals": 1,
        "require_independent_approver": true,
    }))?;
    iceage_cicd::guardrails::upsert_guardrail(&state.db, req)?;

    // Check whether Sail is reachable
    let sail_live = match sail_opt.as_ref() {
        Some(s) => tokio::time::timeout(std::time::Duration::from_secs(3), s.sql_query("SELECT 1"))
            .await
            .map(|r| r.is_ok())
            .unwrap_or(false),
        None => false,
    };
    let active_sail = if sail_live { sail_opt.as_ref() } else { None };

    // 3. Start from a clean slate so every run yields the same demo: remove earlier demo PRs,
    // channels and scheduler bookkeeping, then drop and recreate the demo tables. Dropping the
    // table (rather than re-pointing refs) is what keeps the `release_v1_0` tag immutable.
    reset_demo_state(state, &cat.id, &rest, active_sail).await?;
    ensure_raw_orders_table(&rest, &router).await?;

    // 4. Build/publish `mart.orders_revenue` v1.0.0 on `main`
    let v1_bundle = build_sql_bundle(
        "orders_revenue",
        "1.0.0",
        MART_REVENUE_FQN,
        "SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",
        Some("cron(*/10 * * * ? *)"),
        &[json!({"check": "not_null", "column": "revenue"}), json!({"check": "min_rows", "value": 1})],
    )?;
    let v1_props = sign_bundle(&v1_bundle, &signing_key)?;
    let v1_payload = v1_bundle.pack()?;

    let v1_snapshot_id = if let Some(sail) = active_sail {
        let exec_ctx = ExecContext {
            catalog_id: &cat.id,
            rest: &rest,
            router: &router,
            sail: Some(sail),
            keyring: &keyring,
            plugins: Some(state.plugins.clone()),
        };
        let build = execute_bundle_on_branch(
            &exec_ctx,
            &v1_payload,
            &v1_props,
            Some(MART_REVENUE_FQN),
            &BuildBranchOptions {
                branch: "seed_v1_0".to_string(),
                run_id: None,
                require_active_signer: false,
                polyglot: state.polyglot.clone(),
                fuel: None,
                fail_on_gate: true,
                pins_override: None,
            },
        )
        .await?;
        let snap = build
            .outputs
            .first()
            .map(|o| o.snapshot_id)
            .ok_or_else(|| IceAgeError::Execution("v1 seed produced no output snapshot".into()))?;
        let _ = rest
            .fast_forward_branch(MART_REVENUE_FQN, "seed_v1_0", None)
            .await;
        let _ = rest.drop_branch(MART_REVENUE_FQN, "seed_v1_0").await;
        snap
    } else {
        let batch = sample_orders_revenue_v1_batch()?;
        let mut summary = BTreeMap::new();
        summary.insert(SUMMARY_SHA.to_string(), v1_bundle.sha256()?);
        summary.insert(SUMMARY_VERSION.to_string(), "1.0.0".to_string());
        let snap = write_arrow_snapshot(
            &rest,
            &router,
            MART_REVENUE_FQN,
            Some("main"),
            &[batch],
            summary,
        )
        .await?;
        attach_code(
            &rest,
            &router,
            MART_REVENUE_FQN,
            snap,
            v1_payload.clone(),
            v1_props.clone(),
        )
        .await?;
        snap
    };

    // 5. Pin Iceberg tag `release_v1_0` and branch `lts_v1` at v1.0.0 snapshot
    let _ = rest
        .create_tag(MART_REVENUE_FQN, "release_v1_0", v1_snapshot_id, None)
        .await;
    let _ = rest
        .create_branch(MART_REVENUE_FQN, "lts_v1", Some(v1_snapshot_id))
        .await;

    // 6. Register LTS + CURRENT release channels (and create compat view `mart.orders_revenue_v1_lts`)
    let v1_lts = state
        .channels
        .create_channel(
            &rest,
            active_sail,
            CreateChannelRequest {
                catalog_id: cat.id.clone(),
                logical_asset: MART_REVENUE_FQN.to_string(),
                channel_name: "v1-lts".to_string(),
                channel_tier: "LTS".to_string(),
                backing_mode: "compat_view".to_string(),
                target_fqn: MART_REVENUE_LTS_VIEW.to_string(),
                source_table: Some(MART_REVENUE_FQN.to_string()),
                iceberg_ref: Some("lts_v1".to_string()),
                schema_version: "1.0.0".to_string(),
                pinned_bundle_sha256: Some(v1_bundle.sha256()?),
                migration_id: None,
                auto_backport: true,
                sunset_at: Some("2027-06-01T00:00:00Z".to_string()),
                sunset_policy: "WARN_ONLY".to_string(),
                compat_columns: vec!["day".into(), "orders".into(), "revenue".into()],
                create_compat_view: true,
            },
        )
        .await?;

    let v2_current = state
        .channels
        .create_channel(
            &rest,
            active_sail,
            CreateChannelRequest {
                catalog_id: cat.id.clone(),
                logical_asset: MART_REVENUE_FQN.to_string(),
                channel_name: "v2-current".to_string(),
                channel_tier: "CURRENT".to_string(),
                backing_mode: "iceberg_branch".to_string(),
                target_fqn: MART_REVENUE_FQN.to_string(),
                source_table: None,
                iceberg_ref: Some("main".to_string()),
                schema_version: "2.0.0".to_string(),
                pinned_bundle_sha256: None,
                migration_id: None,
                auto_backport: false,
                sunset_at: None,
                sunset_policy: "WARN_ONLY".to_string(),
                compat_columns: vec![],
                create_compat_view: false,
            },
        )
        .await?;

    // 7. Register 3 realistic BI/dbt consumers on `v1-lts`
    for (cname, kind, owner, contact, status, reads) in [
        (
            "looker:cfo_daily_revenue",
            "bi_dashboard",
            "finance-bi",
            Some("#finance-bi"),
            "ON_LTS",
            142,
        ),
        (
            "tableau:regional_ops",
            "bi_dashboard",
            "ops-analytics",
            Some("#ops-data"),
            "DUAL_READING",
            68,
        ),
        (
            "dbt:finance_close_mart",
            "dbt_model",
            "data-eng",
            Some("#data-platform"),
            "MIGRATED",
            210,
        ),
    ] {
        let _ = state.channels.add_consumer(
            &v1_lts.channel.id,
            AddConsumerRequest {
                consumer_name: cname.to_string(),
                consumer_kind: kind.to_string(),
                owner: owner.to_string(),
                contact_channel: contact.map(str::to_string),
                migration_status: status.to_string(),
                initial_reads: Some(reads),
                metadata_json: Some(json!({ "seeded": true })),
            },
        );
    }

    // 8. Open feature branch `feat_v2_enrichment` as a PR
    let feat_bundle = build_sql_bundle(
        "orders_revenue",
        "2.0.0",
        MART_REVENUE_FQN,
        "SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day",
        Some("cron(*/10 * * * ? *)"),
        &[json!({"check": "not_null", "column": "revenue"}), json!({"check": "min_rows", "value": 1})],
    )?;
    let feat_props = sign_bundle(&feat_bundle, &signing_key)?;
    let feat_payload = feat_bundle.pack()?;

    let feat_pr = if let Some(sail) = active_sail {
        let cicd_ctx = CicdContext {
            db: state.db.clone(),
            catalog_id: &cat.id,
            rest: &rest,
            router: &router,
            sail: Some(sail),
            keyring: &keyring,
            plugins: Some(state.plugins.clone()),
            alerts: &state.alerts,
            hooks: &state.hooks,
            workflows: &state.workflows,
            polyglot: state.polyglot.clone(),
        };
        let details = open_pr(
            &cicd_ctx,
            OpenPrRequest {
                title: "feat(mart.orders_revenue): v2.0.0 add avg_order_value enrichment".to_string(),
                description: "Adds nullable avg_order_value metric on ephemeral branch feat_v2_enrichment while keeping v1-lts compat view intact.".to_string(),
                author: DEMO_KEY_LABEL.to_string(),
                payload: feat_payload.clone(),
                signed_props: feat_props.clone(),
                branch_name: Some(FEAT_BRANCH.to_string()),
                git_repo_id: Some(gitops_repo.id.clone()),
                git_ref: Some("main".to_string()),
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
                pins_override: None,
            },
        )
        .await?;
        if details.pr.status != iceage_cicd::pr::PR_READY
            && details.diff_summary.gate_failures.is_empty()
        {
            approve_pr(&state.db, &details.pr.id, "release-reviewer").unwrap_or(details.pr)
        } else {
            details.pr
        }
    } else {
        // REST-only fallback for non-Sail environments
        let batch = sample_orders_revenue_v2_batch()?;
        let mut summary = BTreeMap::new();
        summary.insert(SUMMARY_SHA.to_string(), feat_bundle.sha256()?);
        summary.insert(SUMMARY_VERSION.to_string(), "2.0.0".to_string());
        let head_snap = write_arrow_snapshot(
            &rest,
            &router,
            MART_REVENUE_FQN,
            Some(FEAT_BRANCH),
            &[batch],
            summary,
        )
        .await?;
        attach_code(
            &rest,
            &router,
            MART_REVENUE_FQN,
            head_snap,
            feat_payload.clone(),
            feat_props.clone(),
        )
        .await?;
        let now = Utc::now().to_rfc3339();
        let pr = PullRequestRecord {
            id: StateDb::new_id(),
            number: state.db.next_pr_number()?,
            title: "feat(mart.orders_revenue): v2.0.0 add avg_order_value enrichment".to_string(),
            description:
                "Adds nullable avg_order_value metric on ephemeral branch feat_v2_enrichment."
                    .to_string(),
            catalog_id: cat.id.clone(),
            author: DEMO_KEY_LABEL.to_string(),
            status: iceage_cicd::pr::PR_READY.to_string(),
            branch_name: FEAT_BRANCH.to_string(),
            targets_json: json!([MART_REVENUE_FQN]),
            base_snapshots_json: json!({ MART_REVENUE_FQN: v1_snapshot_id }),
            head_snapshots_json: json!({ MART_REVENUE_FQN: head_snap }),
            bundle_sha256: feat_bundle.sha256()?,
            git_repo_id: Some(gitops_repo.id.clone()),
            git_ref: Some("main".to_string()),
            git_commit_sha: None,
            diff_summary_json: json!({
                "code_diffs": [],
                "schema_diffs": {},
                "row_diffs": seeded_row_diff(&cat.id, &rest, &router, head_snap, v1_snapshot_id).await,
                "git_provenance": null,
                "gate_failures": [],
                "guardrails": null,
                "base_rows": { MART_REVENUE_FQN: 3 },
                "head_rows": { MART_REVENUE_FQN: 3 },
                "check_reproduces": false
            }),
            blast_radius_json: json!({}),
            approvals_json: json!([{"approver": "release-reviewer", "approved_at": Utc::now().to_rfc3339()}]),
            expires_at: None,
            created_at: now.clone(),
            updated_at: now,
            merged_at: None,
        };
        state.db.upsert_pull_request(&pr)?;
        pr
    };

    // 9. Open broken hotfix branch `hotfix_bad_nulls` as a PR with failing checks
    let bad_bundle = build_sql_bundle(
        "orders_revenue",
        "1.0.1-hotfix-bad",
        MART_REVENUE_FQN,
        "SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",
        Some("cron(*/10 * * * ? *)"),
        &[json!({"check": "not_null", "column": "revenue"}), json!({"check": "min_rows", "value": 1})],
    )?;
    let bad_props = sign_bundle(&bad_bundle, &signing_key)?;
    let bad_payload = bad_bundle.pack()?;

    let hotfix_pr = if let Some(sail) = active_sail {
        let cicd_ctx = CicdContext {
            db: state.db.clone(),
            catalog_id: &cat.id,
            rest: &rest,
            router: &router,
            sail: Some(sail),
            keyring: &keyring,
            plugins: Some(state.plugins.clone()),
            alerts: &state.alerts,
            hooks: &state.hooks,
            workflows: &state.workflows,
            polyglot: state.polyglot.clone(),
        };
        let details = open_pr(
            &cicd_ctx,
            OpenPrRequest {
                title: "hotfix(mart.orders_revenue): broken revenue null cast [QUARANTINED]".to_string(),
                description: "Demonstrates IceAge branch quarantine: introduces NULL revenue rows and is automatically blocked by not_null(revenue) quality gate.".to_string(),
                author: "hotfix-bot".to_string(),
                payload: bad_payload.clone(),
                signed_props: bad_props.clone(),
                branch_name: Some(HOTFIX_BRANCH.to_string()),
                git_repo_id: Some(gitops_repo.id.clone()),
                git_ref: Some("main".to_string()),
                git_commit_sha: None,
                is_ab_trial: false,
                check_reproduces: false,
                lineage_override: None,
                pins_override: None,
            },
        )
        .await?;
        details.pr
    } else {
        let batch = sample_orders_revenue_bad_nulls_batch()?;
        let mut summary = BTreeMap::new();
        summary.insert(SUMMARY_SHA.to_string(), bad_bundle.sha256()?);
        summary.insert(SUMMARY_VERSION.to_string(), "1.0.1-hotfix-bad".to_string());
        let head_snap = write_arrow_snapshot(
            &rest,
            &router,
            MART_REVENUE_FQN,
            Some(HOTFIX_BRANCH),
            &[batch],
            summary,
        )
        .await?;
        attach_code(
            &rest,
            &router,
            MART_REVENUE_FQN,
            head_snap,
            bad_payload.clone(),
            bad_props.clone(),
        )
        .await?;
        let now = Utc::now().to_rfc3339();
        let pr = PullRequestRecord {
            id: StateDb::new_id(),
            number: state.db.next_pr_number()?,
            title: "hotfix(mart.orders_revenue): broken revenue null cast [QUARANTINED]"
                .to_string(),
            description:
                "Blocked by not_null(revenue) quality gate on isolated branch hotfix_bad_nulls."
                    .to_string(),
            catalog_id: cat.id.clone(),
            author: "hotfix-bot".to_string(),
            status: iceage_cicd::pr::PR_CHECKS_FAILING.to_string(),
            branch_name: HOTFIX_BRANCH.to_string(),
            targets_json: json!([MART_REVENUE_FQN]),
            base_snapshots_json: json!({ MART_REVENUE_FQN: v1_snapshot_id }),
            head_snapshots_json: json!({ MART_REVENUE_FQN: head_snap }),
            bundle_sha256: bad_bundle.sha256()?,
            git_repo_id: Some(gitops_repo.id.clone()),
            git_ref: Some("main".to_string()),
            git_commit_sha: None,
            diff_summary_json: json!({
                "code_diffs": [],
                "schema_diffs": {},
                "row_diffs": seeded_row_diff(&cat.id, &rest, &router, head_snap, v1_snapshot_id).await,
                "git_provenance": null,
                "gate_failures": ["mart.orders_revenue: not_null(revenue) failed (3 null rows)"],
                "guardrails": null,
                "base_rows": { MART_REVENUE_FQN: 3 },
                "head_rows": { MART_REVENUE_FQN: 3 },
                "check_reproduces": false
            }),
            blast_radius_json: json!({}),
            approvals_json: json!([]),
            expires_at: None,
            created_at: now.clone(),
            updated_at: now,
            merged_at: None,
        };
        state.db.upsert_pull_request(&pr)?;
        pr
    };

    Ok(SeedMultibranchResponse {
        ok: true,
        catalog_id: cat.id,
        target_table: MART_REVENUE_FQN.to_string(),
        compat_view: MART_REVENUE_LTS_VIEW.to_string(),
        sail_used: sail_live,
        signing_key_id: key_rec.key_id,
        v1_snapshot_id: v1_snapshot_id.to_string(),
        branches: vec![
            "main".to_string(),
            "lts_v1".to_string(),
            "release_v1_0".to_string(),
            FEAT_BRANCH.to_string(),
            HOTFIX_BRANCH.to_string(),
        ],
        channels: vec![
            format!(
                "{}:{}",
                v1_lts.channel.logical_asset, v1_lts.channel.channel_name
            ),
            format!(
                "{}:{}",
                v2_current.channel.logical_asset, v2_current.channel.channel_name
            ),
        ],
        prs: vec![
            json!({
                "id": feat_pr.id,
                "number": feat_pr.number,
                "status": feat_pr.status,
                "branch": feat_pr.branch_name,
            }),
            json!({
                "id": hotfix_pr.id,
                "number": hotfix_pr.number,
                "status": hotfix_pr.status,
                "branch": hotfix_pr.branch_name,
            }),
        ],
        gitops_repo: json!({
            "id": gitops_repo.id,
            "name": gitops_repo.name,
            "location": gitops_repo.location,
        }),
    })
}

fn ensure_demo_signing_key(
    state: &AppState,
) -> Result<(iceage_core::keyring::TrustedKey, ed25519_dalek::SigningKey)> {
    let keys = state.db.list_trusted_keys()?;
    if let Some(existing) = keys
        .iter()
        .find(|k| k.label == DEMO_KEY_LABEL && k.status == KeyStatus::Active)
    {
        if let Ok(pair) = state.load_signing_key(Some(&existing.key_id)) {
            return Ok(pair);
        }
    }
    let mut keyring = state.keyring()?;
    let (key, priv_hex) = keyring.generate_key(DEMO_KEY_LABEL, DEMO_KEY_OWNER)?;
    state.save_private_key(&key.key_id, &priv_hex)?;
    state.db.upsert_trusted_key(&key)?;
    let sk = iceage_core::keyring::signing_key_from_hex(&priv_hex)?;
    Ok((key, sk))
}

async fn ensure_gitops_demo_repo(state: &AppState) -> Result<GitRepoRecord> {
    let repo_dir = state.data_dir.join(".iceage").join(GITOPS_REPO_NAME);
    std::fs::create_dir_all(&repo_dir)?;
    if !repo_dir.join(".git").exists() {
        run_git_init(&repo_dir).await?;
    }
    let loc_str = repo_dir.to_string_lossy().to_string();
    let existing = state.db.list_git_repos()?;
    if let Some(found) = existing
        .into_iter()
        .find(|r| r.name == GITOPS_REPO_NAME || r.location == loc_str)
    {
        return Ok(found);
    }
    let now = Utc::now().to_rfc3339();
    let rec = GitRepoRecord {
        id: StateDb::new_id(),
        name: GITOPS_REPO_NAME.to_string(),
        source_type: "local".to_string(),
        location: loc_str.clone(),
        local_checkout_path: Some(loc_str),
        default_branch: "main".to_string(),
        transforms_root: None,
        last_synced_at: Some(now.clone()),
        created_at: now,
    };
    state.db.upsert_git_repo(&rec)?;
    Ok(rec)
}

async fn run_git_init(repo_dir: &Path) -> Result<()> {
    let run = |args: &[&str]| {
        let dir = repo_dir.to_path_buf();
        let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        async move {
            let out = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(&owned)
                .output()
                .await
                .map_err(|e| IceAgeError::Git(format!("failed running git: {e}")))?;
            if !out.status.success() {
                return Err(IceAgeError::Git(format!(
                    "git {:?} failed: {}",
                    owned,
                    String::from_utf8_lossy(&out.stderr)
                )));
            }
            Ok(())
        }
    };
    run(&["init", "-b", "main"]).await?;
    run(&["config", "user.name", "IceAge Release Bot"]).await?;
    run(&["config", "user.email", "release-bot@iceage.dev"]).await?;
    std::fs::write(
        repo_dir.join("README.md"),
        b"# IceAge GitOps Demo Repository\n\nTarget repository for declarative IceAge control-plane GitOps exports.\n",
    )?;
    run(&["add", "."]).await?;
    run(&[
        "commit",
        "-m",
        "chore: initialize IceAge GitOps demo repository",
    ])
    .await?;
    Ok(())
}

async fn reset_demo_state(
    state: &AppState,
    catalog_id: &str,
    rest: &iceage_storage::iceberg::IcebergRestClient,
    sail: Option<&iceage_exec::sail::SailClient>,
) -> Result<()> {
    for pr in state.db.list_pull_requests()? {
        let targets: Vec<String> =
            serde_json::from_value(pr.targets_json.clone()).unwrap_or_default();
        if pr.catalog_id == catalog_id
            && targets
                .iter()
                .any(|t| t == MART_REVENUE_FQN || t == RAW_ORDERS_FQN)
        {
            state.db.delete_pull_request(&pr.id)?;
        }
    }
    for ch in state
        .db
        .list_release_channels(Some(catalog_id), Some(MART_REVENUE_FQN))?
    {
        state.db.delete_release_channel(&ch.id)?;
    }
    state
        .db
        .delete_kv_prefix(&format!("sched:{catalog_id}:{MART_REVENUE_FQN}"))?;

    if let Some(s) = sail {
        let _ = s
            .sql_exec(&format!("DROP VIEW IF EXISTS {MART_REVENUE_LTS_VIEW}"))
            .await;
    }
    for fqn in [MART_REVENUE_LTS_VIEW] {
        if let Ok((ns, name)) = iceage_storage::iceberg::TableIdent::parse(fqn) {
            let _ = rest.drop_view(&ns, &name).await;
        }
    }
    for fqn in [MART_REVENUE_FQN, RAW_ORDERS_FQN] {
        let (ns, name) = iceage_storage::iceberg::TableIdent::parse(fqn)?;
        match rest.drop_table(&ns, &name, true).await {
            Ok(()) | Err(IceAgeError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

async fn ensure_raw_orders_table(
    rest: &iceage_storage::iceberg::IcebergRestClient,
    router: &iceage_storage::routes::StorageRouter,
) -> Result<()> {
    if let Ok(loaded) = rest.load_table_fqn(RAW_ORDERS_FQN).await {
        if loaded.metadata.current_snapshot().is_some() {
            return Ok(());
        }
    }
    let schema = Arc::new(ArrowSchema::new(vec![
        ArrowField::new("order_id", DataType::Int64, false),
        ArrowField::new("day", DataType::Utf8, false),
        ArrowField::new("amount", DataType::Float64, false),
        ArrowField::new("region", DataType::Utf8, false),
    ]));
    let batch = RecordBatch::try_new(
        schema,
        vec![
            Arc::new(Int64Array::from(vec![1001, 1002, 1003, 1004, 1005, 1006])),
            Arc::new(StringArray::from(vec![
                "2026-12-18",
                "2026-12-18",
                "2026-12-19",
                "2026-12-19",
                "2026-12-20",
                "2026-12-20",
            ])),
            Arc::new(Float64Array::from(vec![
                120.0, 280.0, 450.0, 150.0, 620.0, 380.0,
            ])),
            Arc::new(StringArray::from(vec![
                "us-east", "eu-west", "us-east", "ap-south", "us-west", "eu-west",
            ])),
        ],
    )
    .map_err(|e| IceAgeError::Execution(format!("raw.orders batch error: {e}")))?;

    write_arrow_snapshot(
        rest,
        router,
        RAW_ORDERS_FQN,
        Some("main"),
        &[batch],
        BTreeMap::new(),
    )
    .await?;
    Ok(())
}

fn build_sql_bundle(
    name: &str,
    version: &str,
    target: &str,
    sql: &str,
    schedule: Option<&str>,
    gates: &[serde_json::Value],
) -> Result<Bundle> {
    let mut manifest = json!({
        "name": name,
        "version": version,
        "kind": "sql",
        "target": target,
        "entrypoint": "query.sql",
        "inputs": { "orders": RAW_ORDERS_FQN },
        "gates": gates,
    });
    if let Some(sched) = schedule {
        manifest
            .as_object_mut()
            .unwrap()
            .insert("schedule".to_string(), json!(sched));
    }
    let mut files = BTreeMap::new();
    files.insert(
        "manifest.json".to_string(),
        serde_json::to_vec_pretty(&manifest)?,
    );
    files.insert("query.sql".to_string(), sql.as_bytes().to_vec());
    Bundle::new(files)
}

fn sample_orders_revenue_v1_batch() -> Result<RecordBatch> {
    let schema = Arc::new(ArrowSchema::new(vec![
        ArrowField::new("day", DataType::Utf8, false),
        ArrowField::new("orders", DataType::Int64, false),
        ArrowField::new("revenue", DataType::Float64, true),
    ]));
    RecordBatch::try_new(
        schema,
        vec![
            Arc::new(StringArray::from(vec![
                "2026-12-18",
                "2026-12-19",
                "2026-12-20",
            ])),
            Arc::new(Int64Array::from(vec![2, 2, 2])),
            Arc::new(Float64Array::from(vec![400.0, 600.0, 1000.0])),
        ],
    )
    .map_err(|e| IceAgeError::Execution(e.to_string()))
}

fn sample_orders_revenue_v2_batch() -> Result<RecordBatch> {
    let schema = Arc::new(ArrowSchema::new(vec![
        ArrowField::new("day", DataType::Utf8, false),
        ArrowField::new("orders", DataType::Int64, false),
        ArrowField::new("revenue", DataType::Float64, true),
        ArrowField::new("avg_order_value", DataType::Float64, true),
    ]));
    RecordBatch::try_new(
        schema,
        vec![
            Arc::new(StringArray::from(vec![
                "2026-12-18",
                "2026-12-19",
                "2026-12-20",
            ])),
            Arc::new(Int64Array::from(vec![2, 2, 2])),
            Arc::new(Float64Array::from(vec![400.0, 600.0, 1000.0])),
            Arc::new(Float64Array::from(vec![200.0, 300.0, 500.0])),
        ],
    )
    .map_err(|e| IceAgeError::Execution(e.to_string()))
}

fn sample_orders_revenue_bad_nulls_batch() -> Result<RecordBatch> {
    let schema = Arc::new(ArrowSchema::new(vec![
        ArrowField::new("day", DataType::Utf8, false),
        ArrowField::new("orders", DataType::Int64, false),
        ArrowField::new("revenue", DataType::Float64, true),
    ]));
    RecordBatch::try_new(
        schema,
        vec![
            Arc::new(StringArray::from(vec![
                "2026-12-18",
                "2026-12-19",
                "2026-12-20",
            ])),
            Arc::new(Int64Array::from(vec![2, 2, 2])),
            Arc::new(Float64Array::from(vec![None, None, None])),
        ],
    )
    .map_err(|e| IceAgeError::Execution(e.to_string()))
}
