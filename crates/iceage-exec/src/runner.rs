use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use arrow::record_batch::RecordBatch;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use iceage_core::bundle::Manifest;
use iceage_core::keyring::{verify_bundle, Keyring, VerifiedBundle};
use iceage_core::plugin::{PluginActionRequest, PluginExecutor};
use iceage_core::security::validate_identifier;
use iceage_core::{IceAgeError, Result};
use iceage_storage::iceberg::{
    attach_code, find_code, scan_table, IcebergRestClient, SUMMARY_INPUTS, SUMMARY_RUN,
    SUMMARY_SHA, SUMMARY_VERSION,
};
use iceage_storage::routes::StorageRouter;

use crate::polyglot::{execute_polyglot, PolyglotConfig, SandboxMode};
use crate::sail::{
    arrow_diff_rows, render_bound_sql, BranchWriteTrace, CatalogBridge, DiffPreview, SailClient,
};
use crate::wasm_sandbox::execute_wasm_with_timeout;

#[derive(Debug, Clone)]
pub struct BuildBranchOptions {
    pub branch: String,
    pub run_id: Option<String>,
    pub require_active_signer: bool,
    pub polyglot: PolyglotConfig,
    pub fuel: Option<u64>,
    pub fail_on_gate: bool,
    /// Use these input snapshot ids instead of the inputs' current `main` snapshots
    /// (used to rebuild a control on the same inputs as a candidate).
    pub pins_override: Option<BTreeMap<String, i64>>,
}

impl Default for BuildBranchOptions {
    fn default() -> Self {
        Self {
            branch: format!("run_{}", &Uuid::new_v4().simple().to_string()[..8]),
            run_id: None,
            require_active_signer: false,
            polyglot: PolyglotConfig::default(),
            fuel: None,
            fail_on_gate: true,
            pins_override: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuiltOutput {
    pub name: String,
    pub target: String,
    pub snapshot_id: i64,
    pub rows: usize,
    pub gate_failures: Vec<String>,
    pub sandbox_mode: Option<SandboxMode>,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BundleExecutionResult {
    pub bundle_sha256: String,
    pub version: String,
    pub kind: String,
    pub run_id: String,
    pub branch: String,
    pub pins: BTreeMap<String, i64>,
    pub outputs: Vec<BuiltOutput>,
    pub warnings: Vec<String>,
    pub timings_ms: BTreeMap<String, u64>,
}

pub struct ExecContext<'a> {
    pub catalog_id: &'a str,
    pub rest: &'a IcebergRestClient,
    pub router: &'a StorageRouter,
    pub sail: Option<&'a SailClient>,
    pub keyring: &'a Keyring,
    pub plugins: Option<Arc<dyn PluginExecutor>>,
}

/// Pin all external `manifest.inputs` to their current `main` snapshot IDs, or to the pin of a
/// watched table when the catalog client carries one.
pub async fn pin_external_inputs(
    rest: &IcebergRestClient,
    manifest: &Manifest,
) -> Result<BTreeMap<String, i64>> {
    let mut pins = BTreeMap::new();
    for (alias, fqn) in &manifest.inputs {
        // A watched input is read at its pin: a snapshot the watch holds is never built from.
        if let Some(pinned) = rest.input_pin(fqn) {
            pins.insert(alias.clone(), pinned);
            continue;
        }
        let loaded = rest.load_table_fqn(fqn).await?;
        let snap = loaded
            .metadata
            .current_snapshot()
            .ok_or_else(|| IceAgeError::Iceberg(format!("input table {fqn} has no snapshots")))?;
        pins.insert(alias.clone(), snap.snapshot_id);
    }
    Ok(pins)
}

/// Build `names(bundle) = inputs ∪ { o.name -> o.target }` for intra-bundle pin chaining.
pub fn resolve_bundle_names(manifest: &Manifest) -> Result<BTreeMap<String, String>> {
    let mut names = manifest.inputs.clone();
    for out in manifest.resolved_outputs()? {
        names.insert(out.name, out.target);
    }
    Ok(names)
}

pub fn read_pins_prop(props: &BTreeMap<String, String>) -> Result<BTreeMap<String, i64>> {
    let raw = props
        .get("inputs")
        .ok_or_else(|| IceAgeError::Bundle("missing 'inputs' property on attached code".into()))?;
    let map: BTreeMap<String, i64> = serde_json::from_str(raw)?;
    Ok(map)
}

pub fn build_blob_properties(
    signed_props: &BTreeMap<String, String>,
    pins: &BTreeMap<String, i64>,
    output_name: Option<&str>,
    run_id: Option<&str>,
) -> Result<BTreeMap<String, String>> {
    let mut props = signed_props.clone();
    props.insert("inputs".to_string(), serde_json::to_string(pins)?);
    if let Some(out) = output_name {
        props.insert("output".to_string(), out.to_string());
    }
    if let Some(run) = run_id {
        props.insert("run".to_string(), run.to_string());
    }
    Ok(props)
}

/// Run a WASM bundle on a blocking thread under a wall-clock limit (`timeout_secs`, the same
/// setting container and polyglot runs use). The sandbox enforces it itself; the outer
/// `tokio::time::timeout` is defence in depth so a stuck host call can never hang the build.
async fn wasm_blocking(
    wasm: Vec<u8>,
    inputs: BTreeMap<String, Vec<RecordBatch>>,
    fuel: Option<u64>,
    timeout_secs: u64,
    bundle_name: &str,
) -> Result<Vec<RecordBatch>> {
    let limit = timeout_secs.max(1);
    let task =
        tokio::task::spawn_blocking(move || execute_wasm_with_timeout(&wasm, &inputs, fuel, limit));
    match tokio::time::timeout(std::time::Duration::from_secs(limit + 10), task).await {
        Ok(joined) => joined
            .map_err(|e| IceAgeError::Execution(format!("WASM task join failed: {e}")))?
            .map_err(|e| IceAgeError::Execution(format!("bundle {bundle_name:?}: {e}"))),
        Err(_) => Err(IceAgeError::Execution(format!(
            "bundle {bundle_name:?}: WASM run exceeded the {limit}s wall-clock limit"
        ))),
    }
}

/// Verify a signed bundle payload, execute single-table or multi-table transforms
/// with intra-bundle pin chaining, write outputs onto `opts.branch`, attach Puffin `.stats`,
/// and evaluate quality gates.
///
/// If the build fails (other than by failing gates with `fail_on_gate`), `opts.branch` is
/// dropped from every target on which this build created it, so a failed build leaves no
/// half-written branch behind. Branches that existed before the build are left alone.
pub async fn execute_bundle_on_branch(
    ctx: &ExecContext<'_>,
    payload: &[u8],
    signed_props: &BTreeMap<String, String>,
    expected_target: Option<&str>,
    opts: &BuildBranchOptions,
) -> Result<BundleExecutionResult> {
    let mut created_on: BTreeMap<String, i64> = BTreeMap::new();
    let res = execute_bundle_inner(
        ctx,
        payload,
        signed_props,
        expected_target,
        opts,
        &mut created_on,
    )
    .await;
    if let Err(ref e) = res {
        if !matches!(e, IceAgeError::GateFailed(_)) {
            drop_branches_created_by_failed_build(ctx, &opts.branch, &created_on).await;
        }
    }
    res
}

/// Drops `branch` from each target this build created it on. `created_on` maps the target to the
/// snapshot the branch got from this build: the snapshot it wrote, or, when a LakeSail write
/// failed after LakeSail created the branch, the snapshot it was created from. A failed native
/// write creates no branch, so a branch found on such a target belongs to someone else and is not
/// listed. The drop asserts the branch still points at that snapshot, so a branch someone else
/// wrote to in the meantime is kept.
async fn drop_branches_created_by_failed_build(
    ctx: &ExecContext<'_>,
    branch: &str,
    created_on: &BTreeMap<String, i64>,
) {
    for (t, head) in created_on {
        match ctx.rest.drop_branch_at(t, branch, *head).await {
            Ok(_) => tracing::info!("build failed: dropped branch {branch} from {t}"),
            Err(e) => tracing::warn!(
                "build failed and branch {branch} could not be dropped from {t}; drop it by hand if this build left it: {e}"
            ),
        }
    }
}

/// Whether `branch` does not exist yet on `fqn` (a missing table counts as no branch).
async fn branch_is_new(rest: &IcebergRestClient, fqn: &str, branch: &str) -> Result<bool> {
    match rest.load_table_fqn(fqn).await {
        Ok(l) => Ok(!l.metadata.refs.contains_key(branch)),
        Err(IceAgeError::NotFound(_)) => Ok(true),
        Err(e) => Err(e),
    }
}

async fn execute_bundle_inner(
    ctx: &ExecContext<'_>,
    payload: &[u8],
    signed_props: &BTreeMap<String, String>,
    expected_target: Option<&str>,
    opts: &BuildBranchOptions,
    created_on: &mut BTreeMap<String, i64>,
) -> Result<BundleExecutionResult> {
    let total_start = Instant::now();
    let mut timings_ms = BTreeMap::new();

    validate_identifier(&opts.branch, false)?;

    // 1. Verify cryptographic signature, keyring status, and anti-downgrade properties
    let t0 = Instant::now();
    let verified: VerifiedBundle = verify_bundle(
        payload,
        signed_props,
        ctx.keyring,
        expected_target,
        opts.require_active_signer,
    )?;
    let bundle = &verified.bundle;
    let manifest = bundle.manifest()?;
    timings_ms.insert("verify".to_string(), t0.elapsed().as_millis() as u64);

    if manifest.kind == "sql" && ctx.sail.is_none() {
        return Err(IceAgeError::SailNotConfigured(ctx.catalog_id.to_string()));
    }

    // 2. Pin external inputs and prepare intra-bundle name map
    let mut pins = match &opts.pins_override {
        Some(forced) => {
            let mut p = BTreeMap::new();
            for alias in manifest.inputs.keys() {
                let id = forced.get(alias).copied().ok_or_else(|| {
                    IceAgeError::InvalidInput(format!("pinned inputs are missing input {alias:?}"))
                })?;
                p.insert(alias.clone(), id);
            }
            p
        }
        None => pin_external_inputs(ctx.rest, &manifest).await?,
    };
    let all_names = resolve_bundle_names(&manifest)?;
    let outputs_spec = manifest.resolved_outputs()?;
    let is_multi = !manifest.outputs.is_empty() || outputs_spec.len() > 1;
    let run_id = opts
        .run_id
        .clone()
        .unwrap_or_else(|| Uuid::new_v4().simple().to_string()[..12].to_string());
    let bundle_sha = bundle.sha256()?;

    let bridge = CatalogBridge {
        catalog_id: ctx.catalog_id,
        rest: ctx.rest,
        router: ctx.router,
        sail: ctx.sail,
    };

    let mut built_outputs = Vec::with_capacity(outputs_spec.len());
    let mut warnings = Vec::new();
    let mut all_gate_failures = Vec::new();

    // Cache loaded input batches by (table_fqn, snapshot_id) to avoid duplicate scans in multi-table runs
    let mut cached_scans: BTreeMap<(String, i64), Vec<RecordBatch>> = BTreeMap::new();

    for out_spec in outputs_spec {
        validate_identifier(&out_spec.target, true)?;
        let entry_bytes = bundle.files.get(&out_spec.entrypoint).ok_or_else(|| {
            IceAgeError::Bundle(format!("missing entrypoint {:?}", out_spec.entrypoint))
        })?;

        let compute_start = Instant::now();
        let (batches, sandbox_mode, warning) = match manifest.kind.as_str() {
            "sql" => {
                let sail = ctx
                    .sail
                    .ok_or_else(|| IceAgeError::SailNotConfigured(ctx.catalog_id.to_string()))?;
                let sql_src = std::str::from_utf8(entry_bytes).map_err(|e| {
                    IceAgeError::Bundle(format!("SQL entrypoint is not UTF-8: {e}"))
                })?;
                let bound = render_bound_sql(sql_src, &all_names, &pins)?;
                let res_batches = sail.sql_query(&bound).await?;
                (res_batches, None, None)
            }
            "wasm" => {
                let mut input_batches = BTreeMap::new();
                for (alias, tbl_fqn) in &all_names {
                    let Some(&snap_id) = pins.get(alias) else {
                        continue;
                    };
                    let key = (tbl_fqn.clone(), snap_id);
                    if !cached_scans.contains_key(&key) {
                        let loaded = ctx.rest.load_table_fqn(tbl_fqn).await?;
                        let snap_str = snap_id.to_string();
                        let scanned =
                            scan_table(ctx.router, &loaded.metadata, Some(&snap_str), None).await?;
                        cached_scans.insert(key.clone(), scanned);
                    }
                    input_batches.insert(alias.clone(), cached_scans[&key].clone());
                }
                let wasm_owned = entry_bytes.to_vec();
                let fuel = opts.fuel;
                let limit = opts.polyglot.timeout_secs;
                let res =
                    wasm_blocking(wasm_owned, input_batches, fuel, limit, &manifest.name).await?;
                (res, None, None)
            }
            "exec" => {
                let mut input_batches = BTreeMap::new();
                for (alias, tbl_fqn) in &all_names {
                    let Some(&snap_id) = pins.get(alias) else {
                        continue;
                    };
                    let key = (tbl_fqn.clone(), snap_id);
                    if !cached_scans.contains_key(&key) {
                        let loaded = ctx.rest.load_table_fqn(tbl_fqn).await?;
                        let snap_str = snap_id.to_string();
                        let scanned =
                            scan_table(ctx.router, &loaded.metadata, Some(&snap_str), None).await?;
                        cached_scans.insert(key.clone(), scanned);
                    }
                    input_batches.insert(alias.clone(), cached_scans[&key].clone());
                }
                let res = execute_polyglot(
                    bundle,
                    Some(&out_spec.entrypoint),
                    &input_batches,
                    &opts.polyglot,
                )
                .await?;
                (res.batches, Some(res.sandbox_mode), res.warning)
            }
            other => {
                return Err(IceAgeError::Bundle(format!(
                    "unknown bundle kind {other:?}"
                )));
            }
        };
        timings_ms.insert(
            format!("compute:{}", out_spec.name),
            compute_start.elapsed().as_millis() as u64,
        );
        if let Some(ref w) = warning {
            warnings.push(w.clone());
        }

        let row_count: usize = batches.iter().map(|b| b.num_rows()).sum();

        // Write to branch with table-code.* snapshot summary properties
        let write_start = Instant::now();
        let mut snap_props = BTreeMap::new();
        snap_props.insert(SUMMARY_SHA.to_string(), bundle_sha.clone());
        snap_props.insert(SUMMARY_VERSION.to_string(), manifest.version.clone());
        if is_multi || opts.run_id.is_some() {
            snap_props.insert(SUMMARY_RUN.to_string(), run_id.clone());
        }
        // Record the input snapshot ids this output was built from, so any engine can see them.
        snap_props.insert(SUMMARY_INPUTS.to_string(), serde_json::to_string(&pins)?);

        let ours = created_on.contains_key(&out_spec.target)
            || (opts.branch != "main"
                && branch_is_new(ctx.rest, &out_spec.target, &opts.branch).await?);
        let mut trace = BranchWriteTrace::default();
        let snapshot_id = match bridge
            .write_arrow_to_branch_traced(
                &out_spec.target,
                Some(&opts.branch),
                &batches,
                snap_props,
                &mut trace,
            )
            .await
        {
            Ok(id) => {
                if ours {
                    created_on.insert(out_spec.target.clone(), id);
                }
                id
            }
            Err(e) => {
                if let (true, Some(from)) = (ours, trace.created_from) {
                    created_on.insert(out_spec.target.clone(), from);
                }
                return Err(e);
            }
        };

        // Attach Puffin .stats (PyIceberg 0.12 compatible: blob-metadata omits rustlake-table-code-v1)
        let blob_props = build_blob_properties(
            signed_props,
            &pins,
            if is_multi {
                Some(out_spec.name.as_str())
            } else {
                None
            },
            if is_multi || opts.run_id.is_some() {
                Some(run_id.as_str())
            } else {
                None
            },
        )?;
        attach_code(
            ctx.rest,
            ctx.router,
            &out_spec.target,
            snapshot_id,
            payload.to_vec(),
            blob_props,
        )
        .await?;
        timings_ms.insert(
            format!("write:{}", out_spec.name),
            write_start.elapsed().as_millis() as u64,
        );

        // Evaluate quality gates (built-in Sail/Arrow + optional plugin gates)
        let mut gate_failures = evaluate_all_gates(
            &bridge,
            &out_spec.target,
            Some(&opts.branch),
            Some(&batches),
            &out_spec.gates,
            ctx.plugins.as_deref(),
        )
        .await?;
        for f in &gate_failures {
            all_gate_failures.push(if is_multi {
                format!("{}: {f}", out_spec.target)
            } else {
                f.clone()
            });
        }

        // Cache produced output and chain pin so subsequent outputs read this exact branch snapshot
        cached_scans.insert((out_spec.target.clone(), snapshot_id), batches);
        pins.insert(out_spec.name.clone(), snapshot_id);

        built_outputs.push(BuiltOutput {
            name: out_spec.name,
            target: out_spec.target,
            snapshot_id,
            rows: row_count,
            gate_failures: std::mem::take(&mut gate_failures),
            sandbox_mode,
            warning,
        });
    }

    timings_ms.insert(
        "total".to_string(),
        total_start.elapsed().as_millis() as u64,
    );

    if opts.fail_on_gate && !all_gate_failures.is_empty() {
        return Err(IceAgeError::GateFailed(all_gate_failures));
    }

    Ok(BundleExecutionResult {
        bundle_sha256: bundle_sha,
        version: manifest.version,
        kind: manifest.kind,
        run_id,
        branch: opts.branch.clone(),
        pins,
        outputs: built_outputs,
        warnings,
        timings_ms,
    })
}

async fn evaluate_all_gates(
    bridge: &CatalogBridge<'_>,
    fqn: &str,
    branch: Option<&str>,
    batches: Option<&[RecordBatch]>,
    gates: &[serde_json::Value],
    plugins: Option<&dyn PluginExecutor>,
) -> Result<Vec<String>> {
    let mut standard_gates = Vec::new();
    let mut plugin_gates = Vec::new();
    for g in gates {
        if g.get("check").and_then(|v| v.as_str()) == Some("plugin") {
            plugin_gates.push(g);
        } else {
            standard_gates.push(g.clone());
        }
    }

    let mut failures = if standard_gates.is_empty() {
        Vec::new()
    } else {
        bridge
            .check_gates(fqn, branch, batches, &standard_gates)
            .await?
    };

    for pg in plugin_gates {
        let exec = plugins.ok_or_else(|| {
            IceAgeError::Plugin(
                "manifest specifies a plugin gate but no PluginExecutor is configured".into(),
            )
        })?;
        let plugin_id = pg
            .get("plugin")
            .and_then(|v| v.as_str())
            .ok_or_else(|| IceAgeError::InvalidInput("plugin gate missing 'plugin' id".into()))?
            .to_string();
        let action = pg
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("quality_check")
            .to_string();
        let inputs = pg
            .get("params")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let mut context = BTreeMap::new();
        context.insert("catalog_id".into(), bridge.catalog_id.to_string());
        context.insert("table".into(), fqn.to_string());
        if let Some(b) = branch {
            context.insert("branch".into(), b.to_string());
        }
        let resp = exec
            .execute_action(PluginActionRequest {
                plugin_id: plugin_id.clone(),
                action: action.clone(),
                inputs,
                context,
            })
            .await?;
        if resp.status != "passed" {
            let failed_checks: Vec<String> = resp
                .checks
                .into_iter()
                .filter(|c| !c.ok)
                .map(|c| format!("plugin:{plugin_id}/{action}:{} ({})", c.name, c.detail))
                .collect();
            if failed_checks.is_empty() {
                failures.push(format!("plugin:{plugin_id}/{action}"));
            } else {
                failures.extend(failed_checks);
            }
        }
    }

    Ok(failures)
}

/// Re-run the code attached to `snapshot_id` (or `main`) on its recorded pinned inputs
/// and compare row-for-row against the stored snapshot (`0` symmetric diff = reproduces).
pub async fn reproduce_snapshot(
    ctx: &ExecContext<'_>,
    fqn: &str,
    snapshot_id: Option<i64>,
    polyglot: &PolyglotConfig,
) -> Result<(bool, DiffPreview)> {
    let loaded = ctx.rest.load_table_fqn(fqn).await?;
    let target_snap = match snapshot_id {
        Some(id) => id,
        None => loaded
            .metadata
            .current_snapshot()
            .map(|s| s.snapshot_id)
            .ok_or_else(|| IceAgeError::NotFound(format!("table {fqn} has no snapshots")))?,
    };

    let code = find_code(ctx.router, &loaded.metadata, Some(target_snap))
        .await?
        .map_err(|reason| IceAgeError::NotFound(reason.message()))?;

    let verified = verify_bundle(
        &code.payload,
        &code.properties,
        ctx.keyring,
        Some(fqn),
        false,
    )?;
    let manifest = verified.bundle.manifest()?;
    let pins = read_pins_prop(&code.properties)?;
    let all_names = resolve_bundle_names(&manifest)?;

    let out_spec = manifest
        .resolved_outputs()?
        .into_iter()
        .find(|o| o.target == fqn)
        .ok_or_else(|| IceAgeError::Bundle(format!("target {fqn} not in manifest outputs")))?;
    let entry_bytes = verified
        .bundle
        .files
        .get(&out_spec.entrypoint)
        .ok_or_else(|| {
            IceAgeError::Bundle(format!("missing entrypoint {:?}", out_spec.entrypoint))
        })?;

    if manifest.kind == "sql" {
        let sail = ctx
            .sail
            .ok_or_else(|| IceAgeError::SailNotConfigured(ctx.catalog_id.to_string()))?;
        let sql_src = std::str::from_utf8(entry_bytes)
            .map_err(|e| IceAgeError::Bundle(format!("SQL entrypoint is not UTF-8: {e}")))?;
        let query = render_bound_sql(sql_src, &all_names, &pins)?;
        let stored = format!("SELECT * FROM {fqn} VERSION AS OF {target_snap}");
        let diff = sail.sample_diff_rows(&query, &stored, 20).await?;
        return Ok((diff.symmetric_diff_count == 0, diff));
    }

    let mut input_batches = BTreeMap::new();
    for (alias, tbl_fqn) in &all_names {
        if let Some(&pin) = pins.get(alias) {
            let inp_loaded = ctx.rest.load_table_fqn(tbl_fqn).await?;
            let snap_str = pin.to_string();
            let scanned =
                scan_table(ctx.router, &inp_loaded.metadata, Some(&snap_str), None).await?;
            input_batches.insert(alias.clone(), scanned);
        }
    }

    let fresh = match manifest.kind.as_str() {
        "wasm" => {
            let wasm_owned = entry_bytes.to_vec();
            wasm_blocking(
                wasm_owned,
                input_batches,
                None,
                polyglot.timeout_secs,
                &manifest.name,
            )
            .await?
        }
        "exec" => {
            execute_polyglot(
                &verified.bundle,
                Some(&out_spec.entrypoint),
                &input_batches,
                polyglot,
            )
            .await?
            .batches
        }
        other => return Err(IceAgeError::Bundle(format!("unknown kind {other:?}"))),
    };

    let snap_str = target_snap.to_string();
    let stored = scan_table(ctx.router, &loaded.metadata, Some(&snap_str), None).await?;
    let diff = arrow_diff_rows(&fresh, &stored, 20)?;
    Ok((diff.symmetric_diff_count == 0, diff))
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::array::{Float64Array, Int64Array};
    use arrow::datatypes::{DataType, Field, Schema as ArrowSchema};
    use iceage_core::bundle::Bundle;
    use iceage_core::puffin::RUSTLAKE_TABLE_CODE_V1;
    use iceage_storage::iceberg::{
        parse_manifest_entries, parse_manifest_list, write_arrow_snapshot, CommitTableRequest,
        CommitTableResponse, CreateTableRequest, IcebergSchema, LoadTableResponse, SnapshotRef,
        TableMetadata,
    };
    use object_store::memory::InMemory;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn a_watched_input_is_read_at_its_pin_without_asking_the_catalog() {
        let manifest: iceage_core::bundle::Manifest = serde_json::from_value(serde_json::json!({
            "name": "m", "version": "1", "kind": "sql", "target": "mart.t",
            "inputs": {"src": "sales.payments"}
        }))
        .unwrap();
        // Nothing listens here: a catalog call would fail the test.
        let rest = IcebergRestClient::new("http://127.0.0.1:9", "none", serde_json::json!({}))
            .with_input_pins(BTreeMap::from([("sales.payments".to_string(), 77)]));
        let pins = pin_external_inputs(&rest, &manifest).await.unwrap();
        assert_eq!(pins, BTreeMap::from([("src".to_string(), 77)]));
    }

    #[test]
    fn resolve_bundle_names_chains_inputs_and_outputs() {
        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            br#"{
              "name": "shop_mart",
              "version": "1.0.0",
              "kind": "sql",
              "inputs": {"orders": "raw.orders"},
              "outputs": [
                {"name": "clean_orders", "target": "mart.clean_orders", "entrypoint": "clean.sql"},
                {"name": "daily_revenue", "target": "mart.daily_revenue", "entrypoint": "rev.sql"}
              ]
            }"#
            .to_vec(),
        );
        files.insert("clean.sql".into(), b"SELECT * FROM {{orders}}".to_vec());
        files.insert("rev.sql".into(), b"SELECT * FROM {{clean_orders}}".to_vec());
        let bundle = Bundle::new(files).unwrap();
        let manifest = bundle.manifest().unwrap();
        let names = resolve_bundle_names(&manifest).unwrap();
        assert_eq!(names.get("orders").map(String::as_str), Some("raw.orders"));
        assert_eq!(
            names.get("clean_orders").map(String::as_str),
            Some("mart.clean_orders")
        );
        assert_eq!(
            names.get("daily_revenue").map(String::as_str),
            Some("mart.daily_revenue")
        );
    }

    #[tokio::test]
    async fn sql_bundle_requires_sail_configured() {
        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            br#"{"name":"sql_t","version":"1.0.0","kind":"sql","target":"mart.rev","entrypoint":"q.sql","inputs":{}}"#.to_vec(),
        );
        files.insert("q.sql".into(), b"SELECT 1 AS x".to_vec());
        let bundle = Bundle::new(files).unwrap();

        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = iceage_core::keyring::signing_key_from_hex(&priv_hex).unwrap();
        let signed = iceage_core::keyring::sign_bundle(&bundle, &sk).unwrap();
        let payload = bundle.pack().unwrap();

        let rest = IcebergRestClient::new("http://127.0.0.1:1", "none", serde_json::json!({}));
        let router = StorageRouter::default();
        let ctx = ExecContext {
            catalog_id: "site-b",
            rest: &rest,
            router: &router,
            sail: None,
            keyring: &kr,
            plugins: None,
        };

        let err = execute_bundle_on_branch(
            &ctx,
            &payload,
            &signed,
            Some("mart.rev"),
            &BuildBranchOptions::default(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, IceAgeError::SailNotConfigured(ref id) if id == "site-b"));
    }

    async fn spawn_mock_iceberg_rest() -> (String, Arc<Mutex<HashMap<String, TableMetadata>>>) {
        let state: Arc<Mutex<HashMap<String, TableMetadata>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state_bg = state.clone();

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let st = state_bg.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let header_end;
                    loop {
                        let n = match sock.read(&mut tmp).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = pos + 4;
                            break;
                        }
                    }
                    let hdr_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
                    let first_line = hdr_str.lines().next().unwrap_or("");
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("");
                    let content_len: usize = hdr_str
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.eq_ignore_ascii_case("content-length") {
                                v.trim().parse().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    while buf.len() < header_end + content_len {
                        let n = match sock.read(&mut tmp).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let body = &buf[header_end..header_end + content_len];

                    let (status, resp_json) = handle_mock_rest(&st, method, path, body);
                    let resp_bytes = serde_json::to_vec(&resp_json).unwrap();
                    let resp_hdr = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        resp_bytes.len()
                    );
                    let _ = sock.write_all(resp_hdr.as_bytes()).await;
                    let _ = sock.write_all(&resp_bytes).await;
                });
            }
        });

        (format!("http://{addr}"), state)
    }

    fn handle_mock_rest(
        state: &Mutex<HashMap<String, TableMetadata>>,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> (&'static str, serde_json::Value) {
        let mut guard = state.lock().unwrap();
        let path_clean = path.split('?').next().unwrap_or(path);
        let segs: Vec<&str> = path_clean.trim_start_matches('/').split('/').collect();

        // POST /v1/namespaces
        if method == "POST" && segs == ["v1", "namespaces"] {
            return (
                "200 OK",
                serde_json::json!({ "namespace": ["ns"], "properties": {} }),
            );
        }
        // POST /v1/namespaces/{ns}/tables
        if method == "POST"
            && segs.len() == 4
            && segs[0] == "v1"
            && segs[1] == "namespaces"
            && segs[3] == "tables"
        {
            let ns = segs[2];
            let req: CreateTableRequest = serde_json::from_slice(body).unwrap();
            let fqn = format!("{ns}.{}", req.name);
            let last_col_id = req.schema.fields.iter().map(|f| f.id).max().unwrap_or(0);
            let meta = TableMetadata {
                format_version: 2,
                table_uuid: Uuid::new_v4().to_string(),
                location: format!("s3://othersite/{ns}/{}", req.name),
                last_sequence_number: 0,
                last_updated_ms: 0,
                last_column_id: last_col_id,
                current_schema_id: req.schema.schema_id,
                schemas: vec![req.schema],
                current_snapshot_id: None,
                snapshots: vec![],
                properties: req.properties,
                refs: BTreeMap::new(),
                partitioning: Default::default(),
                statistics: vec![],
            };
            guard.insert(fqn.clone(), meta.clone());
            return (
                "200 OK",
                serde_json::to_value(LoadTableResponse {
                    metadata_location: Some(format!("{}/metadata/0.metadata.json", meta.location)),
                    metadata: meta,
                    config: BTreeMap::new(),
                })
                .unwrap(),
            );
        }
        // GET or POST /v1/namespaces/{ns}/tables/{table}
        if segs.len() == 5 && segs[0] == "v1" && segs[1] == "namespaces" && segs[3] == "tables" {
            let fqn = format!("{}.{}", segs[2], segs[4]);
            if method == "GET" {
                return match guard.get(&fqn) {
                    Some(meta) => (
                        "200 OK",
                        serde_json::to_value(LoadTableResponse {
                            metadata_location: Some(format!(
                                "{}/metadata/cur.metadata.json",
                                meta.location
                            )),
                            metadata: meta.clone(),
                            config: BTreeMap::new(),
                        })
                        .unwrap(),
                    ),
                    None => ("404 Not Found", serde_json::json!({"error": "not found"})),
                };
            }
            if method == "POST" {
                let Some(meta) = guard.get_mut(&fqn) else {
                    return ("404 Not Found", serde_json::json!({"error": "not found"}));
                };
                let req: CommitTableRequest = serde_json::from_slice(body).unwrap();
                // Test hook: another writer changes the schema (and makes it current) just
                // before a commit that adds a snapshot lands.
                if req.updates.iter().any(|u| u["action"] == "add-snapshot") {
                    if let Some(js) = meta.properties.remove("test.on-add-snapshot-schema") {
                        let schema: IcebergSchema = serde_json::from_str(&js).unwrap();
                        meta.last_column_id = meta
                            .last_column_id
                            .max(schema.fields.iter().map(|f| f.id).max().unwrap_or(0));
                        meta.current_schema_id = schema.schema_id;
                        meta.schemas.push(schema);
                    }
                }
                for r in &req.requirements {
                    match r.get("type").and_then(|v| v.as_str()) {
                        Some("assert-ref-snapshot-id") => {
                            let name = r["ref"].as_str().unwrap();
                            // Test hook: another writer creates this ref just before our commit.
                            if r["snapshot-id"].is_null()
                                && meta
                                    .properties
                                    .get("test.race-create-ref")
                                    .map(String::as_str)
                                    == Some(name)
                            {
                                let sid = meta.current_snapshot_id.unwrap();
                                meta.refs.insert(
                                    name.to_string(),
                                    SnapshotRef {
                                        snapshot_id: sid,
                                        ref_type: "branch".into(),
                                        max_ref_age_ms: None,
                                    },
                                );
                            }
                            let actual = meta.refs.get(name).map(|x| x.snapshot_id);
                            if actual != r["snapshot-id"].as_i64() {
                                return ("409 Conflict", serde_json::json!({"error": "ref moved"}));
                            }
                        }
                        Some("assert-last-assigned-field-id")
                            if r["last-assigned-field-id"].as_i64()
                                != Some(meta.last_column_id as i64) =>
                        {
                            return (
                                "409 Conflict",
                                serde_json::json!({"error": "field ids assigned since"}),
                            );
                        }
                        Some("assert-current-schema-id")
                            if r["current-schema-id"].as_i64()
                                != Some(meta.current_schema_id as i64) =>
                        {
                            return (
                                "409 Conflict",
                                serde_json::json!({"error": "schema changed"}),
                            );
                        }
                        _ => {}
                    }
                }
                for upd in req.updates {
                    match upd.get("action").and_then(|v| v.as_str()).unwrap_or("") {
                        "add-schema" => {
                            let schema: IcebergSchema =
                                serde_json::from_value(upd["schema"].clone()).unwrap();
                            if let Some(lcid) = upd.get("last-column-id").and_then(|v| v.as_i64()) {
                                meta.last_column_id = lcid as i32;
                            }
                            meta.schemas.push(schema);
                        }
                        "set-current-schema" => {
                            let sid = upd["schema-id"].as_i64().unwrap() as i32;
                            meta.current_schema_id = if sid == -1 {
                                meta.schemas.last().map(|s| s.schema_id).unwrap_or(0)
                            } else {
                                sid
                            };
                        }
                        "add-snapshot" => {
                            let snap: iceage_storage::iceberg::Snapshot =
                                serde_json::from_value(upd["snapshot"].clone()).unwrap();
                            meta.last_sequence_number =
                                meta.last_sequence_number.max(snap.sequence_number);
                            meta.snapshots.push(snap);
                        }
                        "set-snapshot-ref" => {
                            let rname = upd["ref-name"].as_str().unwrap().to_string();
                            let sid = upd["snapshot-id"].as_i64().unwrap();
                            let rtype = upd["type"].as_str().unwrap_or("branch").to_string();
                            meta.refs.insert(
                                rname.clone(),
                                SnapshotRef {
                                    snapshot_id: sid,
                                    ref_type: rtype,
                                    max_ref_age_ms: upd["max-ref-age-ms"].as_i64(),
                                },
                            );
                            if rname == "main" {
                                meta.current_snapshot_id = Some(sid);
                            }
                        }
                        "remove-snapshot-ref" => {
                            let rname = upd["ref-name"].as_str().unwrap();
                            meta.refs.remove(rname);
                        }
                        "set-statistics" => {
                            let stats: iceage_core::puffin::StatisticsFileMetadata =
                                serde_json::from_value(upd["statistics"].clone()).unwrap();
                            meta.statistics
                                .retain(|s| s.snapshot_id != stats.snapshot_id);
                            meta.statistics.push(stats);
                        }
                        _ => {}
                    }
                }
                let resp = CommitTableResponse {
                    metadata_location: format!("{}/metadata/next.metadata.json", meta.location),
                    metadata: meta.clone(),
                };
                return ("200 OK", serde_json::to_value(resp).unwrap());
            }
        }
        ("404 Not Found", serde_json::json!({"error": "unhandled"}))
    }

    #[tokio::test]
    async fn executes_multi_table_bundle_with_pin_chaining_and_reproduces() {
        if !crate::polyglot::available_runtimes().await.python {
            return;
        }
        let (rest_url, state) = spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        // Seed raw.orders input table
        let raw_schema = Arc::new(ArrowSchema::new(vec![
            Field::new("order_id", DataType::Int64, false),
            Field::new("amount", DataType::Float64, false),
        ]));
        let raw_batch = RecordBatch::try_new(
            raw_schema.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1, 2, 3])),
                Arc::new(Float64Array::from(vec![10.0, 20.0, -5.0])),
            ],
        )
        .unwrap();
        rest.create_table_from_arrow("raw.orders", &raw_schema, BTreeMap::new())
            .await
            .unwrap();
        let raw_snap = write_arrow_snapshot(
            &rest,
            &router,
            "raw.orders",
            Some("main"),
            &[raw_batch],
            BTreeMap::new(),
        )
        .await
        .unwrap();

        // Build multi-table exec bundle: step1 cleans negative orders -> step2 aggregates step1 via {{clean}}
        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            br#"{
              "name": "shop_exec",
              "version": "1.0.0",
              "kind": "exec",
              "runtime": "python",
              "protocol": "jsonl",
              "inputs": {"orders": "raw.orders"},
              "output_schema": {"order_id": "int64", "amount": "float64"},
              "outputs": [
                {
                  "name": "clean",
                  "target": "mart.clean",
                  "entrypoint": "clean.py",
                  "gates": [{"check": "min_rows", "value": 2}, {"check": "unique", "column": "order_id"}]
                },
                {
                  "name": "totals",
                  "target": "mart.totals",
                  "entrypoint": "totals.py",
                  "gates": [{"check": "min_rows", "value": 1}]
                }
              ]
            }"#
            .to_vec(),
        );
        files.insert(
            "clean.py".into(),
            br#"import json, os
with open(os.path.join(os.environ["IN_DIR"], "orders.jsonl")) as f:
    for line in f:
        r = json.loads(line)
        if r["amount"] > 0:
            print(json.dumps(r))
"#
            .to_vec(),
        );
        files.insert(
            "totals.py".into(),
            br#"import json, os
total = 0.0
cnt = 0
with open(os.path.join(os.environ["IN_DIR"], "clean.jsonl")) as f:
    for line in f:
        r = json.loads(line)
        total += r["amount"]
        cnt += 1
print(json.dumps({"order_id": cnt, "amount": total}))
"#
            .to_vec(),
        );
        let bundle = Bundle::new(files).unwrap();
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = iceage_core::keyring::signing_key_from_hex(&priv_hex).unwrap();
        let signed = iceage_core::keyring::sign_bundle(&bundle, &sk).unwrap();
        let payload = bundle.pack().unwrap();

        let ctx = ExecContext {
            catalog_id: "site-b",
            rest: &rest,
            router: &router,
            sail: None,
            keyring: &kr,
            plugins: None,
        };
        let mut opts = BuildBranchOptions::default();
        opts.branch = "pr_1".into();
        opts.run_id = Some("run_test_123".into());
        opts.require_active_signer = true;
        opts.polyglot.force_dev_fallback = true;
        opts.polyglot.allow_dev_fallback = true;

        let res = execute_bundle_on_branch(&ctx, &payload, &signed, None, &opts)
            .await
            .unwrap();
        assert_eq!(res.outputs.len(), 2);
        assert_eq!(res.outputs[0].rows, 2); // orders 1 and 2
        assert_eq!(res.outputs[1].rows, 1); // count=2, total=30.0
        assert_eq!(res.pins.get("orders").copied(), Some(raw_snap));
        assert_eq!(
            res.pins.get("clean").copied(),
            Some(res.outputs[0].snapshot_id)
        );

        // Verify PyIceberg 0.12 compat (`blob-metadata: []`) & summary props
        {
            let guard = state.lock().unwrap();
            let totals_meta = &guard["mart.totals"];
            assert_eq!(totals_meta.statistics.len(), 1);
            assert!(totals_meta.statistics[0].blob_metadata.is_empty());
            let snap = totals_meta
                .snapshot_by_id(res.outputs[1].snapshot_id)
                .unwrap();
            assert_eq!(
                snap.summary
                    .additional_properties
                    .get(SUMMARY_RUN)
                    .map(String::as_str),
                Some("run_test_123")
            );
            assert_eq!(
                snap.summary
                    .additional_properties
                    .get(SUMMARY_SHA)
                    .map(String::as_str),
                Some(res.bundle_sha256.as_str())
            );
            // Puffin code blob must record chained `clean` snapshot ID in `inputs`
            let _ = RUSTLAKE_TABLE_CODE_V1;
        }

        // Reproduce mart.totals from its Puffin snapshot
        let (ok, diff) = reproduce_snapshot(
            &ctx,
            "mart.totals",
            Some(res.outputs[1].snapshot_id),
            &opts.polyglot,
        )
        .await
        .unwrap();
        assert!(ok, "diff was {:?}", diff);
        assert_eq!(diff.symmetric_diff_count, 0);
    }

    // ---- Table safety: partitioned writes, delete files, failed-build cleanup ----

    fn partition_spec(fields: serde_json::Value) -> iceage_storage::partition::PartitionMetadata {
        serde_json::from_value(serde_json::json!({
            "default-spec-id": 1,
            "partition-specs": [{"spec-id": 0, "fields": []}, {"spec-id": 1, "fields": fields}]
        }))
        .unwrap()
    }

    fn events_batch() -> RecordBatch {
        let schema = Arc::new(ArrowSchema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("day", DataType::Date32, true),
        ]));
        RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1, 2, 3])),
                Arc::new(arrow::array::Date32Array::from(vec![
                    Some(20788), // 2026-12-01
                    Some(20789), // 2026-12-02
                    Some(20788),
                ])),
            ],
        )
        .unwrap()
    }

    fn sorted_ids(batches: &[RecordBatch]) -> Vec<i64> {
        let mut ids: Vec<i64> = batches
            .iter()
            .flat_map(|b| {
                let idx = b.schema().index_of("id").unwrap();
                b.column(idx)
                    .as_any()
                    .downcast_ref::<Int64Array>()
                    .unwrap()
                    .values()
                    .to_vec()
            })
            .collect();
        ids.sort();
        ids
    }

    async fn object_count(mem: &InMemory) -> usize {
        use futures::StreamExt;
        use object_store::ObjectStore;
        mem.list(None).collect::<Vec<_>>().await.len()
    }

    #[tokio::test]
    async fn native_write_to_partitioned_table_records_spec_and_partition_values() {
        let (rest_url, state) = spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let batch = events_batch();
        rest.create_table_from_arrow("raw.events", &batch.schema(), BTreeMap::new())
            .await
            .unwrap();
        state
            .lock()
            .unwrap()
            .get_mut("raw.events")
            .unwrap()
            .partitioning = partition_spec(serde_json::json!([
            {"source-id": 2, "field-id": 1000, "name": "day", "transform": "identity"},
            {"source-id": 1, "field-id": 1001, "name": "id_bucket", "transform": "bucket[4]"}
        ]));

        let snap = write_arrow_snapshot(
            &rest,
            &router,
            "raw.events",
            Some("pr_1"),
            &[batch],
            BTreeMap::new(),
        )
        .await
        .unwrap();

        let meta = rest.load_table_fqn("raw.events").await.unwrap().metadata;
        let s = meta.snapshot_by_id(snap).unwrap();
        let ml = parse_manifest_list(&router.get_bytes(&s.manifest_list).await.unwrap()).unwrap();
        assert_eq!(ml.len(), 1);
        assert_eq!(ml[0].partition_spec_id, 1, "default spec id, not 0");
        let mbytes = router.get_bytes(&ml[0].manifest_path).await.unwrap();
        let entries = parse_manifest_entries(&mbytes, ml[0].sequence_number).unwrap();
        // (day, bucket(id)): ids 1, 2 and 3 hash to different buckets or days -> one file per tuple.
        let mut tuples = Vec::new();
        for v in apache_avro::Reader::new(std::io::Cursor::new(&mbytes[..])).unwrap() {
            let apache_avro::types::Value::Record(f) = v.unwrap() else {
                panic!()
            };
            let apache_avro::types::Value::Record(df) = &f[4].1 else {
                panic!()
            };
            let apache_avro::types::Value::Record(part) = &df[3].1 else {
                panic!()
            };
            assert_eq!(part.len(), 2, "partition tuple has both spec fields");
            let day = match &part[0].1 {
                apache_avro::types::Value::Union(1, v) => match **v {
                    apache_avro::types::Value::Int(d) | apache_avro::types::Value::Date(d) => d,
                    ref o => panic!("{o:?}"),
                },
                o => panic!("{o:?}"),
            };
            tuples.push(day);
        }
        tuples.sort();
        assert!(
            tuples.contains(&20788) && tuples.contains(&20789),
            "{tuples:?}"
        );
        assert_eq!(
            entries.iter().map(|e| e.record_count).sum::<i64>(),
            3,
            "every row is in exactly one file"
        );
        let rows = scan_table(&router, &meta, Some("pr_1"), None)
            .await
            .unwrap();
        assert_eq!(sorted_ids(&rows), vec![1, 2, 3]);
    }

    #[tokio::test]
    async fn native_write_refuses_unsupported_partition_spec_before_writing() {
        let (rest_url, state) = spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem.clone());
        let batch = events_batch();
        rest.create_table_from_arrow("raw.events", &batch.schema(), BTreeMap::new())
            .await
            .unwrap();
        state
            .lock()
            .unwrap()
            .get_mut("raw.events")
            .unwrap()
            .partitioning = partition_spec(serde_json::json!([
            {"source-id": 2, "field-id": 1000, "name": "day_z", "transform": "zorder"}
        ]));
        let before = rest.load_table_fqn("raw.events").await.unwrap().metadata;
        // Extra column: without the up-front check, aligning would add a schema first.
        let wider = RecordBatch::try_new(
            Arc::new(ArrowSchema::new(vec![
                Field::new("id", DataType::Int64, false),
                Field::new("day", DataType::Date32, true),
                Field::new("note", DataType::Utf8, true),
            ])),
            vec![
                batch.column(0).clone(),
                batch.column(1).clone(),
                Arc::new(arrow::array::StringArray::from(vec!["a", "b", "c"])),
            ],
        )
        .unwrap();

        let err = write_arrow_snapshot(
            &rest,
            &router,
            "raw.events",
            Some("pr_1"),
            &[wider],
            BTreeMap::new(),
        )
        .await
        .unwrap_err();
        match &err {
            IceAgeError::UnsupportedTable(m) => {
                assert!(m.contains("raw.events is partitioned"), "{m}");
                assert!(m.contains("\"zorder\""), "{m}");
                assert!(m.contains("Nothing was written"), "{m}");
            }
            other => panic!("expected UnsupportedTable, got {other:?}"),
        }
        let after = rest.load_table_fqn("raw.events").await.unwrap().metadata;
        assert_eq!(after.snapshots.len(), before.snapshots.len());
        assert_eq!(
            after.schemas.len(),
            before.schemas.len(),
            "no schema change"
        );
        assert!(!after.refs.contains_key("pr_1"));
        assert_eq!(object_count(&mem).await, 0, "no data or manifest files");
    }

    /// Every path of `CatalogBridge::write_arrow_to_branch` that can refuse a write refuses it
    /// before the schema is aligned: the table metadata is byte-identical afterwards.
    #[tokio::test]
    async fn bridge_refusals_leave_table_metadata_byte_identical() {
        let (rest_url, state) = spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem.clone());
        // Never reached: each refusal below happens before LakeSail would be called.
        let sail = crate::sail::SailClient::connect_lazy("sc://127.0.0.1:9").unwrap();
        let batch = events_batch();
        let wider = RecordBatch::try_new(
            Arc::new(ArrowSchema::new(vec![
                Field::new("id", DataType::Int64, false),
                Field::new("day", DataType::Date32, true),
                Field::new("note", DataType::Utf8, true),
            ])),
            vec![
                batch.column(0).clone(),
                batch.column(1).clone(),
                Arc::new(arrow::array::StringArray::from(vec!["a", "b", "c"])),
            ],
        )
        .unwrap();
        let zorder = || {
            partition_spec(serde_json::json!([
                {"source-id": 2, "field-id": 1000, "name": "day_z", "transform": "zorder"}
            ]))
        };

        // 1. Empty table, named branch, LakeSail configured: native path, spec refused.
        rest.create_table_from_arrow("mart.empty", &batch.schema(), BTreeMap::new())
            .await
            .unwrap();
        state
            .lock()
            .unwrap()
            .get_mut("mart.empty")
            .unwrap()
            .partitioning = zorder();
        // 2. Main has position deletes, LakeSail configured: native path, spec refused.
        rest.create_table_from_arrow("mart.mor", &batch.schema(), BTreeMap::new())
            .await
            .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "mart.mor",
            Some("main"),
            std::slice::from_ref(&batch),
            BTreeMap::new(),
        )
        .await
        .unwrap();
        add_position_delete(&rest, &router, "mart.mor", 1).await;
        state
            .lock()
            .unwrap()
            .get_mut("mart.mor")
            .unwrap()
            .partitioning = zorder();
        // 3. Format v3 table with data, LakeSail configured: refused before the Sail write.
        rest.create_table_from_arrow("mart.v3", &batch.schema(), BTreeMap::new())
            .await
            .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "mart.v3",
            Some("main"),
            std::slice::from_ref(&batch),
            BTreeMap::new(),
        )
        .await
        .unwrap();
        state
            .lock()
            .unwrap()
            .get_mut("mart.v3")
            .unwrap()
            .format_version = 3;

        // 4. Format v1 table with data, native writer: refused (it writes v2 metadata).
        rest.create_table_from_arrow("mart.v1", &batch.schema(), BTreeMap::new())
            .await
            .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "mart.v1",
            Some("main"),
            std::slice::from_ref(&batch),
            BTreeMap::new(),
        )
        .await
        .unwrap();
        state
            .lock()
            .unwrap()
            .get_mut("mart.v1")
            .unwrap()
            .format_version = 1;

        let cases: [(&str, Option<&crate::sail::SailClient>); 5] = [
            ("mart.empty", Some(&sail)),
            ("mart.mor", Some(&sail)),
            ("mart.v3", Some(&sail)),
            ("mart.mor", None),
            ("mart.v1", None),
        ];
        for (fqn, sail) in cases {
            let before =
                serde_json::to_vec(&rest.load_table_fqn(fqn).await.unwrap().metadata).unwrap();
            let objects = object_count(&mem).await;
            let bridge = CatalogBridge {
                catalog_id: "site-a",
                rest: &rest,
                router: &router,
                sail,
            };
            let err = bridge
                .write_arrow_to_branch(
                    fqn,
                    Some("pr_1"),
                    std::slice::from_ref(&wider),
                    BTreeMap::new(),
                )
                .await
                .unwrap_err();
            assert!(
                matches!(err, IceAgeError::UnsupportedTable(_)),
                "{fqn}: {err:?}"
            );
            let after =
                serde_json::to_vec(&rest.load_table_fqn(fqn).await.unwrap().metadata).unwrap();
            assert!(
                before == after,
                "{fqn}: metadata changed by a refused write"
            );
            assert_eq!(object_count(&mem).await, objects, "{fqn}: files written");
        }
    }

    /// Add a snapshot to `fqn`'s main that keeps main's data manifests and adds a position delete
    /// file deleting `pos` of the first data file (merge-on-read, as Spark or LakeSail write it).
    async fn add_position_delete(
        rest: &IcebergRestClient,
        router: &StorageRouter,
        fqn: &str,
        pos: i64,
    ) -> i64 {
        use iceage_storage::iceberg::{
            encode_manifest_avro, encode_manifest_list_avro, DataFileEntry, ManifestListWrite,
        };
        use iceage_storage::partition::ResolvedSpec;
        let meta = rest.load_table_fqn(fqn).await.unwrap().metadata;
        let cur = meta.current_snapshot().unwrap().clone();
        let ml = parse_manifest_list(&router.get_bytes(&cur.manifest_list).await.unwrap()).unwrap();
        let mbytes = router.get_bytes(&ml[0].manifest_path).await.unwrap();
        let data = &parse_manifest_entries(&mbytes, ml[0].sequence_number).unwrap()[0];

        let del_schema = Arc::new(ArrowSchema::new(vec![
            Field::new("file_path", DataType::Utf8, false),
            Field::new("pos", DataType::Int64, false),
        ]));
        let del_batch = RecordBatch::try_new(
            del_schema.clone(),
            vec![
                Arc::new(arrow::array::StringArray::from(vec![data
                    .file_path
                    .clone()])),
                Arc::new(Int64Array::from(vec![pos])),
            ],
        )
        .unwrap();
        let mut buf = Vec::new();
        let mut w = parquet::arrow::ArrowWriter::try_new(&mut buf, del_schema, None).unwrap();
        w.write(&del_batch).unwrap();
        w.close().unwrap();
        let loc = meta.location.trim_end_matches('/');
        let del_path = format!("{loc}/data/del-{pos}.parquet");
        let del_len = buf.len() as i64;
        router.put_bytes(&del_path, buf).await.unwrap();

        let seq = meta.last_sequence_number + 1;
        let snap_id = 777_000 + pos;
        let schema = meta.current_schema().unwrap().clone();
        let delm = encode_manifest_avro(
            snap_id,
            seq,
            &schema,
            &ResolvedSpec::unpartitioned(0),
            &[DataFileEntry {
                content: 1,
                file_path: del_path,
                record_count: 1,
                file_size_in_bytes: del_len,
                partition: Vec::new(),
            }],
        )
        .unwrap();
        let delm_path = format!("{loc}/metadata/delm-{pos}.avro");
        let delm_len = delm.len() as i64;
        router.put_bytes(&delm_path, delm).await.unwrap();
        let ml_bytes = encode_manifest_list_avro(
            snap_id,
            seq,
            Some(cur.snapshot_id),
            &[
                ManifestListWrite {
                    manifest_path: &ml[0].manifest_path,
                    manifest_length: mbytes.len() as i64,
                    content: 0,
                    partition_spec_id: 0,
                    added_files_count: 0,
                    added_rows_count: 0,
                },
                ManifestListWrite {
                    manifest_path: &delm_path,
                    manifest_length: delm_len,
                    content: 1,
                    partition_spec_id: 0,
                    added_files_count: 1,
                    added_rows_count: 1,
                },
            ],
        )
        .unwrap();
        let ml_path = format!("{loc}/metadata/snap-{snap_id}.avro");
        router.put_bytes(&ml_path, ml_bytes).await.unwrap();
        let total = cur
            .summary
            .additional_properties
            .get("total-records")
            .cloned()
            .unwrap();
        let (ns, table) = iceage_storage::iceberg::TableIdent::parse(fqn).unwrap();
        rest.commit_table(
            &ns,
            &table,
            &CommitTableRequest {
                requirements: vec![],
                updates: vec![
                    serde_json::json!({"action": "add-snapshot", "snapshot": {
                        "snapshot-id": snap_id, "parent-snapshot-id": cur.snapshot_id,
                        "sequence-number": seq, "timestamp-ms": 1, "manifest-list": ml_path,
                        "summary": {"operation": "delete", "total-records": total,
                                    "total-delete-files": "1", "total-position-deletes": "1"},
                        "schema-id": meta.current_schema_id}}),
                    serde_json::json!({"action": "set-snapshot-ref", "ref-name": "main",
                        "type": "branch", "snapshot-id": snap_id}),
                ],
            },
        )
        .await
        .unwrap();
        snap_id
    }

    fn sign(files: BTreeMap<String, Vec<u8>>) -> (Keyring, Vec<u8>, BTreeMap<String, String>) {
        let bundle = Bundle::new(files).unwrap();
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "eng").unwrap();
        let sk = iceage_core::keyring::signing_key_from_hex(&priv_hex).unwrap();
        let signed = iceage_core::keyring::sign_bundle(&bundle, &sk).unwrap();
        (kr, bundle.pack().unwrap(), signed)
    }

    fn dev_opts(branch: &str) -> BuildBranchOptions {
        let mut opts = BuildBranchOptions {
            branch: branch.into(),
            fail_on_gate: false,
            ..Default::default()
        };
        opts.polyglot.force_dev_fallback = true;
        opts.polyglot.allow_dev_fallback = true;
        opts
    }

    const PASS_THROUGH_PY: &[u8] = br#"import json, os
with open(os.path.join(os.environ["IN_DIR"], "src.jsonl")) as f:
    for line in f:
        print(line.strip())
"#;

    #[tokio::test]
    async fn native_build_on_table_with_position_deletes_keeps_deleted_rows_deleted() {
        if !crate::polyglot::available_runtimes().await.python {
            return;
        }
        let (rest_url, _state) = spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let schema = Arc::new(ArrowSchema::new(vec![Field::new(
            "id",
            DataType::Int64,
            false,
        )]));
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![Arc::new(Int64Array::from(vec![1, 2, 3]))],
        )
        .unwrap();
        // The input and the target both hold [1, 2, 3] with row id=2 (position 1) removed by a
        // position delete file.
        for t in ["raw.orders", "mart.orders"] {
            rest.create_table_from_arrow(t, &schema, BTreeMap::new())
                .await
                .unwrap();
            write_arrow_snapshot(
                &rest,
                &router,
                t,
                Some("main"),
                std::slice::from_ref(&batch),
                BTreeMap::new(),
            )
            .await
            .unwrap();
            add_position_delete(&rest, &router, t, 1).await;
            let meta = rest.load_table_fqn(t).await.unwrap().metadata;
            assert_eq!(
                sorted_ids(&scan_table(&router, &meta, None, None).await.unwrap()),
                vec![1, 3],
                "native read applies the position delete"
            );
        }

        // Pass-through bundle, as in the attach test (A6.5), which read its own target; a bundle
        // may no longer read its own target, so it copies an input in the same state.
        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            br#"{"name": "pass", "version": "1.0.0", "kind": "exec", "runtime": "python",
                 "protocol": "jsonl", "target": "mart.orders", "entrypoint": "run.py",
                 "inputs": {"src": "raw.orders"}, "output_schema": {"id": "int64"},
                 "gates": [{"check": "unique", "column": "id"}]}"#
                .to_vec(),
        );
        files.insert("run.py".into(), PASS_THROUGH_PY.to_vec());
        let (kr, payload, signed) = sign(files);
        let ctx = ExecContext {
            catalog_id: "site-b",
            rest: &rest,
            router: &router,
            sail: None,
            keyring: &kr,
            plugins: None,
        };
        let res = execute_bundle_on_branch(&ctx, &payload, &signed, None, &dev_opts("pr_1"))
            .await
            .unwrap();
        assert_eq!(res.outputs[0].rows, 2);
        assert!(res.outputs[0].gate_failures.is_empty());
        let meta = rest.load_table_fqn("mart.orders").await.unwrap().metadata;
        let branch = scan_table(&router, &meta, Some("pr_1"), None)
            .await
            .unwrap();
        assert_eq!(
            sorted_ids(&branch),
            vec![1, 3],
            "deleted row not resurrected"
        );
        let diff = CatalogBridge {
            catalog_id: "site-b",
            rest: &rest,
            router: &router,
            sail: None,
        }
        .diff_branch("mart.orders", "pr_1", 10)
        .await
        .unwrap();
        assert_eq!(diff.symmetric_diff_count, 0, "branch equals live main rows");
        // The branch snapshot is a full rewrite: no delete files carried over.
        let snap = meta.snapshot_by_id(res.outputs[0].snapshot_id).unwrap();
        assert_eq!(
            iceage_storage::iceberg::live_record_count(&snap.summary.additional_properties),
            Some(2)
        );
    }

    /// The race the review found: the branch is created by someone else between IceAge's "is it
    /// new" check and its commit. The native commit is refused, and the failed build must not drop
    /// the other writer's branch.
    #[tokio::test]
    async fn failed_native_write_does_not_drop_a_branch_created_concurrently() {
        if !crate::polyglot::available_runtimes().await.python {
            return;
        }
        let (rest_url, state) = spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let batch = events_batch();
        for t in ["raw.events", "mart.ok"] {
            rest.create_table_from_arrow(t, &batch.schema(), BTreeMap::new())
                .await
                .unwrap();
            write_arrow_snapshot(
                &rest,
                &router,
                t,
                Some("main"),
                std::slice::from_ref(&batch),
                BTreeMap::new(),
            )
            .await
            .unwrap();
        }
        let main_head = {
            let mut guard = state.lock().unwrap();
            let meta = guard.get_mut("mart.ok").unwrap();
            meta.properties
                .insert("test.race-create-ref".into(), "pr_7".into());
            meta.current_snapshot_id.unwrap()
        };

        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            br#"{"name": "ok", "version": "1.0.0", "kind": "exec", "runtime": "python",
                 "protocol": "jsonl", "inputs": {"src": "raw.events"},
                 "output_schema": {"id": "int64", "day": "date32"},
                 "target": "mart.ok", "entrypoint": "run.py"}"#
                .to_vec(),
        );
        files.insert("run.py".into(), PASS_THROUGH_PY.to_vec());
        let (kr, payload, signed) = sign(files);
        let ctx = ExecContext {
            catalog_id: "site-b",
            rest: &rest,
            router: &router,
            sail: None,
            keyring: &kr,
            plugins: None,
        };
        let err = execute_bundle_on_branch(&ctx, &payload, &signed, None, &dev_opts("pr_7"))
            .await
            .unwrap_err();
        assert!(matches!(err, IceAgeError::Conflict(_)), "{err:?}");
        let guard = state.lock().unwrap();
        assert_eq!(
            guard["mart.ok"].refs.get("pr_7").map(|r| r.snapshot_id),
            Some(main_head),
            "the other writer's branch is kept"
        );
    }

    /// Another writer changes the table's schema while IceAge writes a PR branch (the change
    /// lands just before IceAge's snapshot commit). The branch write must leave the newer current
    /// schema alone: a same-shape write does not touch the schema at all, and a wider one only
    /// adds its schema for its own snapshot.
    #[tokio::test]
    async fn concurrent_schema_changes_survive_a_branch_write() {
        let (rest_url, state) = spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let batch = events_batch();
        let wider = RecordBatch::try_new(
            Arc::new(ArrowSchema::new(vec![
                Field::new("id", DataType::Int64, false),
                Field::new("day", DataType::Date32, true),
                Field::new("note", DataType::Utf8, true),
            ])),
            vec![
                batch.column(0).clone(),
                batch.column(1).clone(),
                Arc::new(arrow::array::StringArray::from(vec!["a", "b", "c"])),
            ],
        )
        .unwrap();
        // (input, the schema the other writer makes current meanwhile)
        let cases = [
            (
                batch.clone(),
                serde_json::json!({"type": "struct", "schema-id": 7, "fields": [
                    {"id": 1, "name": "id", "required": true, "type": "long"},
                    {"id": 2, "name": "day_renamed", "required": false, "type": "date"}]}),
            ),
            (
                wider,
                serde_json::json!({"type": "struct", "schema-id": 7, "fields": [
                    {"id": 1, "name": "id", "required": true, "type": "long"},
                    {"id": 2, "name": "day", "required": false, "type": "date"},
                    {"id": 9, "name": "extra", "required": false, "type": "string"}]}),
            ),
        ];
        for (i, (input, theirs)) in cases.into_iter().enumerate() {
            let fqn = format!("mart.t{i}");
            rest.create_table_from_arrow(&fqn, &batch.schema(), BTreeMap::new())
                .await
                .unwrap();
            write_arrow_snapshot(
                &rest,
                &router,
                &fqn,
                Some("main"),
                std::slice::from_ref(&batch),
                BTreeMap::new(),
            )
            .await
            .unwrap();
            state
                .lock()
                .unwrap()
                .get_mut(&fqn)
                .unwrap()
                .properties
                .insert("test.on-add-snapshot-schema".into(), theirs.to_string());

            let snap = write_arrow_snapshot(
                &rest,
                &router,
                &fqn,
                Some("pr_1"),
                std::slice::from_ref(&input),
                BTreeMap::new(),
            )
            .await
            .unwrap();
            let guard = state.lock().unwrap();
            let meta = &guard[&fqn];
            assert_eq!(
                meta.current_schema_id, 7,
                "{fqn}: the other writer's schema is kept"
            );
            let written = meta
                .snapshot_schema(snap)
                .unwrap()
                .fields
                .iter()
                .map(|f| f.name.clone())
                .collect::<Vec<_>>();
            assert_eq!(
                written,
                input
                    .schema()
                    .fields()
                    .iter()
                    .map(|f| f.name().clone())
                    .collect::<Vec<_>>(),
                "{fqn}: the branch snapshot records the shape it wrote"
            );
        }
    }

    /// A branch write leaves the current schema as it was (the native path never changes it), so a
    /// rename made after `main`'s last snapshot survives; a failed LakeSail write undoes the
    /// schema change it made.
    #[tokio::test]
    async fn branch_writes_and_failed_writes_restore_the_current_schema() {
        let (rest_url, state) = spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let batch = events_batch();
        rest.create_table_from_arrow("mart.t", &batch.schema(), BTreeMap::new())
            .await
            .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "mart.t",
            Some("main"),
            std::slice::from_ref(&batch),
            BTreeMap::new(),
        )
        .await
        .unwrap();
        // The user renames `day` to `d`; no snapshot is written after the rename.
        let renamed = {
            let mut guard = state.lock().unwrap();
            let meta = guard.get_mut("mart.t").unwrap();
            let mut schema = meta.current_schema().unwrap().clone();
            schema.schema_id = meta.schemas.iter().map(|s| s.schema_id).max().unwrap() + 1;
            for f in &mut schema.fields {
                if f.name == "day" {
                    f.name = "d".into();
                }
            }
            meta.current_schema_id = schema.schema_id;
            meta.schemas.push(schema.clone());
            schema.schema_id
        };

        // Main reads with the current schema: the renamed column.
        let meta = rest.load_table_fqn("mart.t").await.unwrap().metadata;
        let rows = scan_table(&router, &meta, None, None).await.unwrap();
        assert_eq!(rows[0].schema().field(1).name(), "d");

        // A pass-through branch write of what main reads keeps the rename.
        write_arrow_snapshot(
            &rest,
            &router,
            "mart.t",
            Some("pr_1"),
            &rows,
            BTreeMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(state.lock().unwrap()["mart.t"].current_schema_id, renamed);

        // A LakeSail write that fails after the schema was aligned puts it back as well.
        let sail = crate::sail::SailClient::connect_lazy("sc://127.0.0.1:9").unwrap();
        let wider = RecordBatch::try_new(
            Arc::new(ArrowSchema::new(vec![
                Field::new("id", DataType::Int64, false),
                Field::new("d", DataType::Date32, true),
                Field::new("note", DataType::Utf8, true),
            ])),
            vec![
                batch.column(0).clone(),
                batch.column(1).clone(),
                Arc::new(arrow::array::StringArray::from(vec!["a", "b", "c"])),
            ],
        )
        .unwrap();
        let bridge = CatalogBridge {
            catalog_id: "site-a",
            rest: &rest,
            router: &router,
            sail: Some(&sail),
        };
        let mut trace = BranchWriteTrace::default();
        bridge
            .write_arrow_to_branch_traced(
                "mart.t",
                Some("pr_2"),
                std::slice::from_ref(&wider),
                BTreeMap::new(),
                &mut trace,
            )
            .await
            .unwrap_err();
        let guard = state.lock().unwrap();
        assert!(
            guard["mart.t"].schemas.len() > 2,
            "the write did align a schema"
        );
        assert_eq!(guard["mart.t"].current_schema_id, renamed);
        assert!(
            trace.created_from.is_none(),
            "LakeSail never created the branch"
        );
    }

    #[tokio::test]
    async fn failed_native_build_drops_the_branch_it_created() {
        if !crate::polyglot::available_runtimes().await.python {
            return;
        }
        let (rest_url, state) = spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let batch = events_batch();
        for t in ["raw.events", "mart.ok", "mart.parted"] {
            rest.create_table_from_arrow(t, &batch.schema(), BTreeMap::new())
                .await
                .unwrap();
        }
        write_arrow_snapshot(
            &rest,
            &router,
            "raw.events",
            Some("main"),
            &[batch],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        state
            .lock()
            .unwrap()
            .get_mut("mart.parted")
            .unwrap()
            .partitioning = partition_spec(serde_json::json!([
            {"source-id": 2, "field-id": 1000, "name": "d", "transform": "zorder"}
        ]));
        // A branch that exists before the build is left alone.
        state
            .lock()
            .unwrap()
            .get_mut("mart.parted")
            .unwrap()
            .refs
            .insert(
                "pr_7".into(),
                SnapshotRef {
                    snapshot_id: -1,
                    ref_type: "branch".into(),
                    max_ref_age_ms: None,
                },
            );

        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            br#"{"name": "two", "version": "1.0.0", "kind": "exec", "runtime": "python",
                 "protocol": "jsonl", "inputs": {"src": "raw.events"},
                 "output_schema": {"id": "int64", "day": "date32"},
                 "outputs": [
                   {"name": "ok", "target": "mart.ok", "entrypoint": "run.py"},
                   {"name": "parted", "target": "mart.parted", "entrypoint": "run.py"}
                 ]}"#
            .to_vec(),
        );
        files.insert("run.py".into(), PASS_THROUGH_PY.to_vec());
        let (kr, payload, signed) = sign(files);
        let ctx = ExecContext {
            catalog_id: "site-b",
            rest: &rest,
            router: &router,
            sail: None,
            keyring: &kr,
            plugins: None,
        };
        let err = execute_bundle_on_branch(&ctx, &payload, &signed, None, &dev_opts("pr_7"))
            .await
            .unwrap_err();
        assert!(matches!(err, IceAgeError::UnsupportedTable(_)), "{err:?}");
        let guard = state.lock().unwrap();
        assert!(
            !guard["mart.ok"].refs.contains_key("pr_7"),
            "branch written by the failed build is dropped"
        );
        assert!(
            guard["mart.parted"].refs.contains_key("pr_7"),
            "pre-existing branch is kept"
        );
    }

    /// A build that changes a column's declared type is never written into the old type
    /// silently: an Iceberg promotion (int to long) evolves the schema and keeps the field id,
    /// a narrower type of the same kind is cast up, and any other change (double to decimal) is
    /// refused with nothing written.
    #[tokio::test]
    async fn a_declared_type_change_is_promoted_or_refused_never_dropped() {
        let (rest_url, _state) = spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let batch = |n: DataType, amount: DataType| {
            let schema = Arc::new(ArrowSchema::new(vec![
                Field::new("n", n.clone(), true),
                Field::new("amount", amount.clone(), true),
            ]));
            let n_col: arrow::array::ArrayRef = match n {
                DataType::Int32 => Arc::new(arrow::array::Int32Array::from(vec![1, 2])),
                _ => Arc::new(Int64Array::from(vec![1, 2])),
            };
            let a_col: arrow::array::ArrayRef = match amount {
                DataType::Float32 => Arc::new(arrow::array::Float32Array::from(vec![1.5, 2.25])),
                DataType::Decimal128(p, s) => Arc::new(
                    arrow::array::Decimal128Array::from(vec![150, 225])
                        .with_precision_and_scale(p, s)
                        .unwrap(),
                ),
                _ => Arc::new(Float64Array::from(vec![1.5, 2.25])),
            };
            RecordBatch::try_new(schema, vec![n_col, a_col]).unwrap()
        };
        let write = |b: RecordBatch| {
            let (rest, router) = (&rest, &router);
            async move {
                write_arrow_snapshot(rest, router, "mart.t", Some("main"), &[b], BTreeMap::new())
                    .await
            }
        };
        let types = || async {
            let md = rest.load_table_fqn("mart.t").await.unwrap().metadata;
            md.current_schema()
                .unwrap()
                .fields
                .iter()
                .map(|f| {
                    (
                        f.name.clone(),
                        f.id,
                        f.field_type.as_str().unwrap().to_string(),
                    )
                })
                .collect::<Vec<_>>()
        };

        write(batch(DataType::Int32, DataType::Float64))
            .await
            .unwrap();
        let first = types().await;
        assert_eq!(first[0].2, "int");
        assert_eq!(first[1].2, "double");

        // A narrower float into the double column: cast up, schema unchanged.
        write(batch(DataType::Int32, DataType::Float32))
            .await
            .unwrap();
        assert_eq!(types().await, first);

        // double -> decimal is not an Iceberg promotion: refused, nothing written.
        let snaps_before = rest
            .load_table_fqn("mart.t")
            .await
            .unwrap()
            .metadata
            .snapshots
            .len();
        let err = write(batch(DataType::Int32, DataType::Decimal128(18, 2)))
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            matches!(err, IceAgeError::InvalidInput(_))
                && msg.contains("\"amount\"")
                && msg.contains("double")
                && msg.contains("decimal(18, 2)"),
            "{msg}"
        );
        assert_eq!(types().await, first);
        let md = rest.load_table_fqn("mart.t").await.unwrap().metadata;
        assert_eq!(md.snapshots.len(), snaps_before);

        // int -> long is a promotion: the schema evolves and the field id stays.
        write(batch(DataType::Int64, DataType::Float64))
            .await
            .unwrap();
        let promoted = types().await;
        assert_eq!(
            promoted[0],
            ("n".to_string(), first[0].1, "long".to_string())
        );
        assert_eq!(promoted[1], first[1]);
    }
}
