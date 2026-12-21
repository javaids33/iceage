use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use arrow::array::{
    Array, Float32Array, Float64Array, Int16Array, Int32Array, Int64Array, Int8Array, UInt16Array,
    UInt32Array, UInt64Array, UInt8Array,
};
use arrow::datatypes::DataType;
use arrow::record_batch::RecordBatch;
use chrono::Utc;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use iceage_core::bundle::AfterRule;
use iceage_core::keyring::Keyring;
use iceage_core::plugin::{PluginActionRequest, PluginExecutor};
use iceage_core::security::{redact_secrets, validate_identifier};
use iceage_core::{IceAgeError, Result};
use iceage_exec::polyglot::PolyglotConfig;
use iceage_exec::runner::{reproduce_snapshot, ExecContext};
use iceage_exec::sail::{CatalogBridge, SailClient};
use iceage_storage::db::{HookExecutionRecord, HookRecord, NewAuditEvent, StateDb};
use iceage_storage::iceberg::{scan_table, IcebergRestClient, HOLD_PROPERTY};
use iceage_storage::routes::StorageRouter;

use crate::alerts::{AlertCategory, AlertEngine, AlertSeverity, NewAlert};

pub const HOOK_POINTS: &[&str] = &[
    "pre-build",
    "pre-merge",
    "post-merge",
    "pre-rollback",
    "post-rollback",
];
pub const HOOK_KINDS: &[&str] = &["sql", "exec", "plugin", "http"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertHookRequest {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub point: String,
    #[serde(default = "default_global")]
    pub scope: String,
    pub kind: String,
    pub command_or_ref: String,
    #[serde(default = "default_true")]
    pub critical: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_timeout")]
    pub timeout_sec: i64,
}

fn default_global() -> String {
    "global".to_string()
}
fn default_true() -> bool {
    true
}
fn default_timeout() -> i64 {
    60
}

pub fn validate_hook_point(point: &str) -> Result<&str> {
    if HOOK_POINTS.contains(&point) {
        Ok(point)
    } else {
        Err(IceAgeError::InvalidInput(format!(
            "invalid hook point {point:?} (expected one of {HOOK_POINTS:?})"
        )))
    }
}

pub fn validate_hook_kind(kind: &str) -> Result<&str> {
    if HOOK_KINDS.contains(&kind) {
        Ok(kind)
    } else {
        Err(IceAgeError::InvalidInput(format!(
            "invalid hook kind {kind:?} (expected one of {HOOK_KINDS:?})"
        )))
    }
}

pub fn hook_scope_matches(scope: &str, catalog_id: &str, targets: &[String]) -> bool {
    let trimmed = scope.trim();
    if trimmed == "global" || trimmed.is_empty() {
        return true;
    }
    if let Some(cid) = trimmed.strip_prefix("catalog:") {
        return cid == catalog_id;
    }
    if let Some(ns) = trimmed.strip_prefix("ns:") {
        return targets.iter().any(|t| {
            t.rsplit_once('.')
                .map(|(tns, _)| tns == ns)
                .unwrap_or(false)
        });
    }
    if let Some(fqn) = trimmed.strip_prefix("table:") {
        return targets.iter().any(|t| t == fqn);
    }
    false
}

pub struct HookContext<'a> {
    pub context_id: &'a str,
    pub catalog_id: &'a str,
    pub targets: &'a [String],
    pub branch: Option<&'a str>,
    pub sail: Option<&'a SailClient>,
    pub plugins: Option<Arc<dyn PluginExecutor>>,
}

#[derive(Clone)]
pub struct HookEngine {
    db: Arc<StateDb>,
    http: Client,
}

impl HookEngine {
    pub fn new(db: Arc<StateDb>) -> Self {
        Self {
            db,
            http: Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .expect("reqwest client"),
        }
    }

    pub fn list_hooks(&self, point: Option<&str>) -> Result<Vec<HookRecord>> {
        self.db.list_hooks(point)
    }

    pub fn upsert_hook(&self, req: UpsertHookRequest) -> Result<HookRecord> {
        validate_hook_point(&req.point)?;
        validate_hook_kind(&req.kind)?;
        if req.name.trim().is_empty() {
            return Err(IceAgeError::InvalidInput(
                "hook name cannot be empty".into(),
            ));
        }
        if req.command_or_ref.trim().is_empty() {
            return Err(IceAgeError::InvalidInput(
                "hook command_or_ref cannot be empty".into(),
            ));
        }
        if req.timeout_sec <= 0 {
            return Err(IceAgeError::InvalidInput(
                "hook timeout_sec must be > 0".into(),
            ));
        }
        let id = req.id.unwrap_or_else(StateDb::new_id);
        let existing = self.db.list_hooks(None)?.into_iter().find(|h| h.id == id);
        let rec = HookRecord {
            id,
            name: req.name.trim().to_string(),
            point: req.point,
            scope: req.scope.trim().to_string(),
            kind: req.kind,
            command_or_ref: req.command_or_ref,
            critical: req.critical,
            enabled: req.enabled,
            timeout_sec: req.timeout_sec,
            created_at: existing
                .map(|h| h.created_at)
                .unwrap_or_else(|| Utc::now().to_rfc3339()),
        };
        self.db.upsert_hook(&rec)?;
        Ok(rec)
    }

    pub fn delete_hook(&self, id: &str) -> Result<bool> {
        self.db.delete_hook(id)
    }

    pub fn list_executions(&self) -> Result<Vec<HookExecutionRecord>> {
        self.db.list_hook_executions()
    }

    /// Run all enabled hooks for `point` matching `catalog_id`/`targets`.
    /// For `pre-build` / `pre-merge` / `pre-rollback` / `post-rollback`, returns `Err(HookFailed)`
    /// immediately if a critical hook fails (after persisting `hook_executions`).
    pub async fn run_hooks(
        &self,
        point: &str,
        ctx: &HookContext<'_>,
    ) -> Result<Vec<HookExecutionRecord>> {
        validate_hook_point(point)?;
        let hooks = self.db.list_hooks(Some(point))?;
        let mut records = Vec::new();
        for h in hooks {
            if !h.enabled || !hook_scope_matches(&h.scope, ctx.catalog_id, ctx.targets) {
                continue;
            }
            let (ok, output, duration_ms) = self.execute_single_hook(&h, ctx).await;
            let rec = HookExecutionRecord {
                id: StateDb::new_id(),
                hook_id: h.id.clone(),
                point: point.to_string(),
                context_id: ctx.context_id.to_string(),
                status: if ok { "PASSED" } else { "FAILED" }.to_string(),
                auto_rolled_back: false,
                output_text: redact_secrets(&output),
                duration_ms,
                executed_at: Utc::now().to_rfc3339(),
            };
            self.db.insert_hook_execution(&rec)?;
            records.push(rec.clone());

            if !ok && h.critical && point != "post-merge" {
                return Err(IceAgeError::HookFailed {
                    hook: h.name,
                    message: rec.output_text,
                    auto_rolled_back: false,
                });
            }
        }
        Ok(records)
    }

    /// Execute `post-merge` hooks, manifest `after` rules, and optional `reproduces` check.
    /// If any critical `post-merge` hook or `after` / `reproduces` rule fails:
    ///   1. Rolls back ALL PR targets to `base_snapshots` (`rollback_to_snapshot`)
    ///   2. Sets `table-code.hold = "true"` on EVERY target
    ///   3. Records `auto_rolled_back = 1` in `hook_executions`
    ///   4. Emits a `critical` alert + webhook
    #[allow(clippy::too_many_arguments)]
    pub async fn run_post_merge_and_enforce(
        &self,
        ctx: &HookContext<'_>,
        rest: &IcebergRestClient,
        router: &StorageRouter,
        keyring: &Keyring,
        alerts: &AlertEngine,
        base_snapshots: &BTreeMap<String, i64>,
        head_snapshots: &BTreeMap<String, i64>,
        after_rules: &[AfterRule],
        check_reproduces: bool,
        polyglot: &PolyglotConfig,
    ) -> Result<Vec<HookExecutionRecord>> {
        let hooks = self.db.list_hooks(Some("post-merge"))?;
        let mut records = Vec::new();
        let mut critical_failure: Option<(String, String, Option<HookRecord>)> = None;

        for h in hooks {
            if !h.enabled || !hook_scope_matches(&h.scope, ctx.catalog_id, ctx.targets) {
                continue;
            }
            let (ok, output, duration_ms) = self.execute_single_hook(&h, ctx).await;
            let scrubbed = redact_secrets(&output);
            if !ok && h.critical && critical_failure.is_none() {
                critical_failure = Some((h.name.clone(), scrubbed.clone(), Some(h.clone())));
                // Defer inserting this failed execution until we know auto_rolled_back status
                break;
            }
            let rec = HookExecutionRecord {
                id: StateDb::new_id(),
                hook_id: h.id.clone(),
                point: "post-merge".to_string(),
                context_id: ctx.context_id.to_string(),
                status: if ok { "PASSED" } else { "FAILED" }.to_string(),
                auto_rolled_back: false,
                output_text: scrubbed,
                duration_ms,
                executed_at: Utc::now().to_rfc3339(),
            };
            self.db.insert_hook_execution(&rec)?;
            records.push(rec);
        }

        // Check manifest `after` rules & `reproduces` if hooks passed
        if critical_failure.is_none() {
            let mut rule_problems = Vec::new();
            if check_reproduces {
                let exec_ctx = ExecContext {
                    catalog_id: ctx.catalog_id,
                    rest,
                    router,
                    sail: ctx.sail,
                    keyring,
                    plugins: ctx.plugins.clone(),
                };
                for target in ctx.targets {
                    let snap_id = head_snapshots.get(target).copied();
                    match reproduce_snapshot(&exec_ctx, target, snap_id, polyglot).await {
                        Ok((true, _)) => {}
                        Ok((false, diff)) => {
                            rule_problems.push(format!(
                                "{target}: running the code again gives different rows (sym_diff={})",
                                diff.symmetric_diff_count
                            ));
                        }
                        Err(e) => {
                            rule_problems.push(format!("{target}: reproduces check failed: {e}"));
                        }
                    }
                }
            }

            if !after_rules.is_empty() {
                for target in ctx.targets {
                    let head_snap = head_snapshots.get(target).copied();
                    let base_snap = base_snapshots.get(target).copied();
                    if let (Some(h_id), Some(b_id)) = (head_snap, base_snap) {
                        for rule in after_rules {
                            match check_after_rule(ctx.sail, rest, router, target, rule, b_id, h_id)
                                .await
                            {
                                Ok(Some(msg)) => rule_problems.push(msg),
                                Ok(None) => {}
                                Err(e) => {
                                    rule_problems.push(format!(
                                        "{target}: after rule '{}' failed: {e}",
                                        rule.check
                                    ));
                                }
                            }
                        }
                    }
                }
            }

            if !rule_problems.is_empty() {
                critical_failure = Some((
                    "post-merge-after-rules".to_string(),
                    rule_problems.join("; "),
                    None,
                ));
            }
        }

        if let Some((hook_name, reason, failed_hook)) = critical_failure {
            let bridge = CatalogBridge {
                catalog_id: ctx.catalog_id,
                rest,
                router,
                sail: ctx.sail,
            };

            let mut rolled_back_targets = Vec::new();
            let mut rollback_errors = Vec::new();

            let mut rollback_refused = Vec::new();
            for target in ctx.targets {
                if let Some(&base_snap) = base_snapshots.get(target) {
                    // Only undo our own merge: assert `main` is still the snapshot we merged, so
                    // a write that landed in between is never discarded.
                    let merged = head_snapshots.get(target).copied();
                    match bridge.rollback_to_snapshot(target, base_snap, merged).await {
                        Ok(()) => rolled_back_targets.push((target.clone(), base_snap)),
                        Err(e @ IceAgeError::Conflict(_)) => {
                            rollback_errors.push(format!("{target}: {e}"));
                            rollback_refused.push(target.clone());
                            if let Err(ae) = self.db.append_audit_event(NewAuditEvent {
                                actor: "iceage".to_string(),
                                actor_role: "system".to_string(),
                                auth_method: "internal".to_string(),
                                action: "table.auto_rollback".to_string(),
                                resource_type: "table".to_string(),
                                resource_id: Some(target.clone()),
                                catalog_id: Some(ctx.catalog_id.to_string()),
                                outcome: "REFUSED".to_string(),
                                status_code: 409,
                                details_json: serde_json::json!({
                                    "context_id": ctx.context_id,
                                    "rollback_to_snapshot_id": base_snap.to_string(),
                                    "expected_main_snapshot_id": merged.map(|m| m.to_string()),
                                    "reason": redact_secrets(&e.to_string()),
                                }),
                            }) {
                                tracing::warn!("failed appending audit event: {ae}");
                            }
                        }
                        Err(e) => {
                            rollback_errors.push(format!("{target}: rollback failed: {e}"));
                        }
                    }
                }
                let mut props = BTreeMap::new();
                props.insert(HOLD_PROPERTY.to_string(), "true".to_string());
                if let Err(e) = rest.set_properties(target, props).await {
                    rollback_errors.push(format!("{target}: hold failed: {e}"));
                }
            }

            let exec_rec = HookExecutionRecord {
                id: StateDb::new_id(),
                hook_id: failed_hook
                    .as_ref()
                    .map(|h| h.id.clone())
                    .unwrap_or_else(|| "after-rules".to_string()),
                point: "post-merge".to_string(),
                context_id: ctx.context_id.to_string(),
                status: "FAILED".to_string(),
                auto_rolled_back: rollback_refused.is_empty(),
                output_text: redact_secrets(&if rollback_errors.is_empty() {
                    reason.clone()
                } else {
                    format!("{reason} (rollback notes: {})", rollback_errors.join("; "))
                }),
                duration_ms: 0,
                executed_at: Utc::now().to_rfc3339(),
            };
            self.db.insert_hook_execution(&exec_rec)?;
            records.push(exec_rec);

            let _ = alerts
                .emit_and_deliver(NewAlert {
                    severity: AlertSeverity::Critical,
                    category: AlertCategory::HookFailure,
                    catalog_id: Some(ctx.catalog_id.to_string()),
                    asset_fqn: ctx.targets.first().cloned(),
                    title: if rollback_refused.is_empty() {
                        format!("Critical post-merge hook '{hook_name}' failed — auto-rolled back")
                    } else {
                        format!(
                            "Critical post-merge hook '{hook_name}' failed — rollback refused, main moved"
                        )
                    },
                    message: if rollback_refused.is_empty() {
                        format!(
                            "Targets [{}] were rolled back to base snapshots and placed on hold ({HOLD_PROPERTY}=true): {reason}",
                            ctx.targets.join(", ")
                        )
                    } else {
                        format!(
                            "Targets [{}] were placed on hold ({HOLD_PROPERTY}=true). Not rolled back because main moved after the merge (a newer commit is kept): [{}]. {reason}",
                            ctx.targets.join(", "),
                            rollback_refused.join(", ")
                        )
                    },
                    details_json: serde_json::json!({
                        "context_id": ctx.context_id,
                        "hook": hook_name,
                        "rolled_back": rolled_back_targets,
                        "rollback_refused": rollback_refused,
                        "hold": true,
                        "errors": rollback_errors,
                    }),
                })
                .await;

            return Err(IceAgeError::HookFailed {
                hook: hook_name,
                message: if rollback_refused.is_empty() {
                    reason
                } else {
                    format!(
                        "{reason} (rollback refused, main moved: {})",
                        rollback_refused.join(", ")
                    )
                },
                auto_rolled_back: rollback_refused.is_empty(),
            });
        }

        Ok(records)
    }

    async fn execute_single_hook(
        &self,
        hook: &HookRecord,
        ctx: &HookContext<'_>,
    ) -> (bool, String, i64) {
        let start = Instant::now();
        let timeout = Duration::from_secs(hook.timeout_sec.max(1) as u64);

        let res = match hook.kind.as_str() {
            "sql" => self.exec_sql_hook(hook, ctx).await,
            "exec" => self.exec_shell_hook(hook, ctx, timeout).await,
            "plugin" => self.exec_plugin_hook(hook, ctx).await,
            "http" => self.exec_http_hook(hook, ctx, timeout).await,
            other => Err(IceAgeError::InvalidInput(format!(
                "unknown hook kind {other:?}"
            ))),
        };

        let elapsed = start.elapsed().as_millis() as i64;
        match res {
            Ok(msg) => (true, msg, elapsed),
            Err(e) => (false, e.to_string(), elapsed),
        }
    }

    async fn exec_sql_hook(&self, hook: &HookRecord, ctx: &HookContext<'_>) -> Result<String> {
        let sail = ctx
            .sail
            .ok_or_else(|| IceAgeError::SailNotConfigured(ctx.catalog_id.to_string()))?;
        let primary_table = ctx.targets.first().map(String::as_str).unwrap_or("");
        if !primary_table.is_empty() {
            validate_identifier(primary_table, true)?;
        }
        let branch = ctx.branch.unwrap_or("main");
        validate_identifier(branch, false)?;
        validate_identifier(ctx.catalog_id, false).ok();

        let rendered = hook
            .command_or_ref
            .replace("{{table}}", primary_table)
            .replace("{{branch}}", branch);

        let batches = sail.sql_query(&rendered).await?;
        let total_rows: usize = batches.iter().map(|b| b.num_rows()).sum();
        if total_rows == 0 {
            return Ok("SQL hook passed (0 failure rows)".into());
        }
        // Check if query returned scalar boolean `ok` (or single boolean column)
        if let Some(first) = batches.first() {
            if first.num_columns() == 1 && first.num_rows() == 1 {
                let col = first.column(0);
                if let Some(ba) = col.as_any().downcast_ref::<arrow::array::BooleanArray>() {
                    if !ba.is_null(0) && ba.value(0) {
                        return Ok("SQL hook passed (ok=true)".into());
                    }
                    return Err(IceAgeError::Execution(
                        "SQL hook assertion returned false".into(),
                    ));
                }
                if let Some(ia) = col.as_any().downcast_ref::<Int64Array>() {
                    let is_ok_col = first.schema().field(0).name().eq_ignore_ascii_case("ok");
                    if is_ok_col && !ia.is_null(0) {
                        if ia.value(0) != 0 {
                            return Ok("SQL hook passed (ok!=0)".into());
                        }
                        return Err(IceAgeError::Execution(
                            "SQL hook assertion returned 0".into(),
                        ));
                    }
                }
            }
        }
        Err(IceAgeError::Execution(format!(
            "SQL hook returned {total_rows} failure row(s)"
        )))
    }

    async fn exec_shell_hook(
        &self,
        hook: &HookRecord,
        ctx: &HookContext<'_>,
        timeout: Duration,
    ) -> Result<String> {
        #[cfg(windows)]
        let mut cmd = {
            let mut c = Command::new("cmd");
            c.args(["/C", &hook.command_or_ref]);
            c
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut c = Command::new("sh");
            c.args(["-c", &hook.command_or_ref]);
            c
        };

        cmd.env_clear();
        if let Ok(path) = std::env::var("PATH") {
            cmd.env("PATH", path);
        }
        #[cfg(windows)]
        if let Ok(sysroot) = std::env::var("SYSTEMROOT") {
            cmd.env("SYSTEMROOT", sysroot);
        }
        cmd.env("ICEAGE_HOOK_POINT", &hook.point);
        cmd.env("ICEAGE_CONTEXT_ID", ctx.context_id);
        cmd.env("ICEAGE_CATALOG_ID", ctx.catalog_id);
        cmd.env("ICEAGE_TARGETS", ctx.targets.join(","));
        if let Some(b) = ctx.branch {
            cmd.env("ICEAGE_BRANCH", b);
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd.kill_on_drop(true);

        let child = cmd
            .spawn()
            .map_err(|e| IceAgeError::Execution(format!("failed to spawn hook command: {e}")))?;

        let out = tokio::time::timeout(timeout, child.wait_with_output())
            .await
            .map_err(|_| {
                IceAgeError::Execution(format!(
                    "hook '{}' timed out after {}s",
                    hook.name, hook.timeout_sec
                ))
            })?
            .map_err(|e| IceAgeError::Execution(format!("hook process error: {e}")))?;

        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let combined = format!("{stdout}{stderr}").trim().to_string();
        if out.status.success() {
            Ok(if combined.is_empty() {
                "exec hook exited 0".to_string()
            } else {
                combined
            })
        } else {
            Err(IceAgeError::Execution(format!(
                "exec hook exited {}: {}",
                out.status.code().unwrap_or(-1),
                combined
            )))
        }
    }

    async fn exec_plugin_hook(&self, hook: &HookRecord, ctx: &HookContext<'_>) -> Result<String> {
        let exec = ctx
            .plugins
            .as_deref()
            .ok_or_else(|| IceAgeError::Plugin("plugin hook requires PluginExecutor".into()))?;
        let trimmed = hook
            .command_or_ref
            .trim()
            .strip_prefix("plugin/")
            .unwrap_or(hook.command_or_ref.trim());
        let (plugin_id, action) = trimmed.split_once('/').ok_or_else(|| {
            IceAgeError::InvalidInput(format!(
                "plugin hook ref must be '<plugin_id>/<action>', got {:?}",
                hook.command_or_ref
            ))
        })?;
        let mut context = BTreeMap::new();
        context.insert("hook_point".into(), hook.point.clone());
        context.insert("context_id".into(), ctx.context_id.to_string());
        context.insert("catalog_id".into(), ctx.catalog_id.to_string());
        context.insert("targets".into(), ctx.targets.join(","));
        if let Some(b) = ctx.branch {
            context.insert("branch".into(), b.to_string());
        }

        let resp = exec
            .execute_action(PluginActionRequest {
                plugin_id: plugin_id.to_string(),
                action: action.to_string(),
                inputs: serde_json::json!({}),
                context,
            })
            .await?;

        if resp.status == "passed" {
            Ok(resp.logs.join("\n"))
        } else {
            Err(IceAgeError::Plugin(format!(
                "plugin {plugin_id}/{action} failed: {}",
                resp.logs.join("; ")
            )))
        }
    }

    async fn exec_http_hook(
        &self,
        hook: &HookRecord,
        ctx: &HookContext<'_>,
        timeout: Duration,
    ) -> Result<String> {
        let url = hook.command_or_ref.trim();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(IceAgeError::InvalidInput(format!(
                "http hook URL must be http:// or https://, got {url:?}"
            )));
        }
        let body = serde_json::json!({
            "point": hook.point,
            "hook_name": hook.name,
            "context_id": ctx.context_id,
            "catalog_id": ctx.catalog_id,
            "targets": ctx.targets,
            "branch": ctx.branch,
        });
        let resp = self
            .http
            .post(url)
            .timeout(timeout)
            .json(&body)
            .send()
            .await
            .map_err(|e| IceAgeError::Http(format!("http hook request failed: {e}")))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if status.is_success() {
            Ok(format!("HTTP {}: {}", status.as_u16(), text))
        } else {
            Err(IceAgeError::Http(format!(
                "http hook returned HTTP {}: {}",
                status.as_u16(),
                text
            )))
        }
    }
}

async fn check_after_rule(
    sail: Option<&SailClient>,
    rest: &IcebergRestClient,
    router: &StorageRouter,
    target: &str,
    rule: &AfterRule,
    base_snapshot_id: i64,
    head_snapshot_id: i64,
) -> Result<Option<String>> {
    if rule.check != "max_change" {
        return Err(IceAgeError::InvalidInput(format!(
            "unknown after rule {:?}",
            rule.check
        )));
    }
    let col = rule.column.as_deref().ok_or_else(|| {
        IceAgeError::InvalidInput("max_change after rule missing 'column'".into())
    })?;
    validate_identifier(col, false)?;
    validate_identifier(target, true)?;
    let max_pct = rule.percent.ok_or_else(|| {
        IceAgeError::InvalidInput("max_change after rule missing 'percent'".into())
    })?;

    let (before, now) = if let Some(s) = sail {
        let loaded = rest.load_table_fqn(target).await?;
        let schema_has_col = |snap_id: i64| -> bool {
            let schema = loaded
                .metadata
                .snapshot_by_id(snap_id)
                .and_then(|sn| sn.schema_id)
                .and_then(|id| loaded.metadata.schemas.iter().find(|sc| sc.schema_id == id))
                .or_else(|| loaded.metadata.current_schema());
            match schema {
                Some(sc) => sc.fields.iter().any(|f| f.name == col),
                None => true,
            }
        };
        let in_base = schema_has_col(base_snapshot_id);
        let in_head = schema_has_col(head_snapshot_id);
        if !in_base && !in_head {
            return Ok(None);
        }
        let b_val = if in_base {
            sail_column_sum(s, target, col, base_snapshot_id).await?
        } else {
            None
        };
        let h_val = if in_head {
            sail_column_sum(s, target, col, head_snapshot_id).await?
        } else {
            None
        };
        (b_val, h_val)
    } else {
        let loaded = rest.load_table_fqn(target).await?;
        let b_str = base_snapshot_id.to_string();
        let h_str = head_snapshot_id.to_string();
        let b_batches = scan_table(router, &loaded.metadata, Some(&b_str), None).await?;
        let h_batches = scan_table(router, &loaded.metadata, Some(&h_str), None).await?;
        (
            arrow_column_sum(&b_batches, col)?,
            arrow_column_sum(&h_batches, col)?,
        )
    };

    if let Some(prev) = before {
        if prev != 0.0 {
            let actual = now.unwrap_or(0.0);
            let moved = ((actual - prev).abs() / prev.abs()) * 100.0;
            if moved > max_pct {
                return Ok(Some(format!(
                    "{target}.{col} moved {moved:.1}%, exceeding max_change limit {max_pct}%"
                )));
            }
        }
    }
    Ok(None)
}

async fn sail_column_sum(
    sail: &SailClient,
    target: &str,
    col: &str,
    snapshot_id: i64,
) -> Result<Option<f64>> {
    let sql = format!(
        "SELECT CAST(SUM(`{col}`) AS DOUBLE) AS t FROM {target} VERSION AS OF {snapshot_id}"
    );
    let batches = sail.sql_query(&sql).await?;
    for b in &batches {
        if b.num_rows() > 0 && b.num_columns() > 0 {
            let arr = b.column(0);
            if arr.is_null(0) {
                return Ok(None);
            }
            if let Some(f) = arr.as_any().downcast_ref::<Float64Array>() {
                return Ok(Some(f.value(0)));
            }
        }
    }
    Ok(None)
}

fn arrow_column_sum(batches: &[RecordBatch], col: &str) -> Result<Option<f64>> {
    let mut sum = 0.0f64;
    let mut any_non_null = false;
    for b in batches {
        let Ok(idx) = b.schema().index_of(col) else {
            continue;
        };
        let arr = b.column(idx);
        for r in 0..b.num_rows() {
            if arr.is_null(r) {
                continue;
            }
            any_non_null = true;
            sum += match arr.data_type() {
                DataType::Float64 => arr
                    .as_any()
                    .downcast_ref::<Float64Array>()
                    .unwrap()
                    .value(r),
                DataType::Float32 => arr
                    .as_any()
                    .downcast_ref::<Float32Array>()
                    .unwrap()
                    .value(r) as f64,
                DataType::Int64 => {
                    arr.as_any().downcast_ref::<Int64Array>().unwrap().value(r) as f64
                }
                DataType::Int32 => {
                    arr.as_any().downcast_ref::<Int32Array>().unwrap().value(r) as f64
                }
                DataType::Int16 => {
                    arr.as_any().downcast_ref::<Int16Array>().unwrap().value(r) as f64
                }
                DataType::Int8 => arr.as_any().downcast_ref::<Int8Array>().unwrap().value(r) as f64,
                DataType::UInt64 => {
                    arr.as_any().downcast_ref::<UInt64Array>().unwrap().value(r) as f64
                }
                DataType::UInt32 => {
                    arr.as_any().downcast_ref::<UInt32Array>().unwrap().value(r) as f64
                }
                DataType::UInt16 => {
                    arr.as_any().downcast_ref::<UInt16Array>().unwrap().value(r) as f64
                }
                DataType::UInt8 => {
                    arr.as_any().downcast_ref::<UInt8Array>().unwrap().value(r) as f64
                }
                other => {
                    return Err(IceAgeError::InvalidInput(format!(
                        "column {col:?} has non-numeric type {other:?} for max_change"
                    )));
                }
            };
        }
    }
    Ok(if any_non_null { Some(sum) } else { None })
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use super::*;
    use iceage_storage::iceberg::{
        CommitTableRequest, CommitTableResponse, CreateTableRequest, IcebergSchema,
        LoadTableResponse, SnapshotRef, TableMetadata,
    };
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use uuid::Uuid;

    pub async fn spawn_mock_iceberg_rest() -> (String, Arc<Mutex<HashMap<String, TableMetadata>>>) {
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

        if method == "GET" && segs == ["v1", "namespaces"] {
            let mut nss: Vec<String> = guard
                .keys()
                .filter_map(|k| k.split('.').next().map(str::to_string))
                .collect();
            nss.sort();
            nss.dedup();
            let list: Vec<Vec<String>> = nss.into_iter().map(|n| vec![n]).collect();
            return ("200 OK", serde_json::json!({ "namespaces": list }));
        }
        if method == "POST" && segs == ["v1", "namespaces"] {
            return (
                "200 OK",
                serde_json::json!({ "namespace": ["ns"], "properties": {} }),
            );
        }
        if method == "GET"
            && segs.len() == 4
            && segs[0] == "v1"
            && segs[1] == "namespaces"
            && segs[3] == "tables"
        {
            let ns = segs[2];
            let idents: Vec<serde_json::Value> = guard
                .keys()
                .filter_map(|k| {
                    let (kns, tbl) = k.split_once('.')?;
                    if kns == ns {
                        Some(serde_json::json!({"namespace": [ns], "name": tbl}))
                    } else {
                        None
                    }
                })
                .collect();
            return ("200 OK", serde_json::json!({ "identifiers": idents }));
        }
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
            guard.insert(fqn, meta.clone());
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
                for requirement in req.requirements {
                    if requirement.get("type").and_then(|v| v.as_str())
                        == Some("assert-ref-snapshot-id")
                    {
                        let ref_name = requirement["ref"].as_str().unwrap();
                        // `null` asserts that the ref does not exist (Iceberg REST spec).
                        let expected = requirement["snapshot-id"].as_i64();
                        let actual = meta.refs.get(ref_name).map(|r| r.snapshot_id);
                        if actual != expected {
                            return ("409 Conflict", serde_json::json!({"error": "ref moved"}));
                        }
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
                            // Same check as Iceberg's TableMetadata.Builder.addSnapshot: two
                            // writers that read the same metadata pick the same number.
                            if snap.parent_snapshot_id.is_some()
                                && snap.sequence_number <= meta.last_sequence_number
                            {
                                return (
                                    "400 Bad Request",
                                    serde_json::json!({"error": {"message": format!(
                                        "Cannot add snapshot with sequence number {} older than last sequence number {}",
                                        snap.sequence_number, meta.last_sequence_number
                                    ), "type": "ValidationException", "code": 400}}),
                                );
                            }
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
                        "set-properties" => {
                            if let Some(map) = upd.get("updates").and_then(|v| v.as_object()) {
                                for (k, v) in map {
                                    if let Some(vs) = v.as_str() {
                                        meta.properties.insert(k.clone(), vs.to_string());
                                    }
                                }
                            }
                        }
                        "remove-properties" => {
                            if let Some(arr) = upd.get("removals").and_then(|v| v.as_array()) {
                                for k in arr {
                                    if let Some(ks) = k.as_str() {
                                        meta.properties.remove(ks);
                                    }
                                }
                            }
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
        // Iceberg View REST API stubs
        if segs.len() == 4
            && segs[0] == "v1"
            && segs[1] == "namespaces"
            && segs[3] == "views"
            && method == "POST"
        {
            let body_val: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            return (
                "200 OK",
                serde_json::json!({"metadata-location": "s3://othersite/view.json", "metadata": body_val}),
            );
        }
        if segs.len() == 5
            && segs[0] == "v1"
            && segs[1] == "namespaces"
            && segs[3] == "views"
            && method == "DELETE"
        {
            return ("204 No Content", serde_json::json!({}));
        }
        ("404 Not Found", serde_json::json!({"error": "unhandled"}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::array::{Float64Array, Int64Array};
    use arrow::datatypes::Field;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use iceage_storage::iceberg::write_arrow_snapshot;
    use object_store::memory::InMemory;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn critical_post_merge_hook_triggers_atomic_multi_target_rollback_hold_and_alert() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());

        // Mock failing HTTP post-merge hook
        let app = Router::new().route(
            "/fail",
            post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom") }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        hooks
            .upsert_hook(UpsertHookRequest {
                id: None,
                name: "post-merge-sla-check".into(),
                point: "post-merge".into(),
                scope: "global".into(),
                kind: "http".into(),
                command_or_ref: format!("http://{addr}/fail"),
                critical: true,
                enabled: true,
                timeout_sec: 5,
            })
            .unwrap();

        let (rest_url, _state) = test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        let schema = Arc::new(arrow::datatypes::Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("rev", DataType::Float64, false),
        ]));
        let b1 = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(Float64Array::from(vec![100.0])),
            ],
        )
        .unwrap();
        let b2 = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(Float64Array::from(vec![999.0])),
            ],
        )
        .unwrap();

        let t1 = "mart.clean_orders".to_string();
        let t2 = "mart.daily_revenue".to_string();
        let base1 = write_arrow_snapshot(
            &rest,
            &router,
            &t1,
            Some("main"),
            &[b1.clone()],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let base2 = write_arrow_snapshot(&rest, &router, &t2, Some("main"), &[b1], BTreeMap::new())
            .await
            .unwrap();
        let head1 = write_arrow_snapshot(
            &rest,
            &router,
            &t1,
            Some("main"),
            &[b2.clone()],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let head2 = write_arrow_snapshot(&rest, &router, &t2, Some("main"), &[b2], BTreeMap::new())
            .await
            .unwrap();

        let base_map = BTreeMap::from([(t1.clone(), base1), (t2.clone(), base2)]);
        let head_map = BTreeMap::from([(t1.clone(), head1), (t2.clone(), head2)]);
        let targets = vec![t1.clone(), t2.clone()];

        let kr = Keyring::default();
        let err = hooks
            .run_post_merge_and_enforce(
                &HookContext {
                    context_id: "pr-42",
                    catalog_id: "site-b",
                    targets: &targets,
                    branch: Some("main"),
                    sail: None,
                    plugins: None,
                },
                &rest,
                &router,
                &kr,
                &alerts,
                &base_map,
                &head_map,
                &[],
                false,
                &PolyglotConfig::default(),
            )
            .await
            .unwrap_err();

        assert!(matches!(
            err,
            IceAgeError::HookFailed {
                auto_rolled_back: true,
                ..
            }
        ));

        // Verify BOTH targets rolled back to base snapshots AND placed on hold
        let m1 = rest.load_table_fqn(&t1).await.unwrap().metadata;
        let m2 = rest.load_table_fqn(&t2).await.unwrap().metadata;
        assert_eq!(m1.current_snapshot().unwrap().snapshot_id, base1);
        assert_eq!(m2.current_snapshot().unwrap().snapshot_id, base2);
        assert!(m1.is_held());
        assert!(m2.is_held());

        // Verify hook_executions recorded auto_rolled_back = true
        let execs = hooks.list_executions().unwrap();
        assert_eq!(execs.len(), 1);
        assert!(execs[0].auto_rolled_back);
        assert_eq!(execs[0].status, "FAILED");

        // Verify critical alert emitted
        let open_alerts = alerts.list_alerts(Some("OPEN")).unwrap();
        assert_eq!(open_alerts.len(), 1);
        assert_eq!(open_alerts[0].severity, "critical");
        assert_eq!(open_alerts[0].category, "hook_failure");
    }

    #[tokio::test]
    async fn after_rule_max_change_failure_triggers_auto_rollback_and_hold() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let (rest_url, _state) = test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        let schema = Arc::new(arrow::datatypes::Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("revenue", DataType::Float64, false),
        ]));
        let base_batch = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(Float64Array::from(vec![100.0])),
            ],
        )
        .unwrap();
        let bad_batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(Float64Array::from(vec![10.0])), // 90% drop > 20%
            ],
        )
        .unwrap();

        let target = "mart.rev".to_string();
        let base_snap = write_arrow_snapshot(
            &rest,
            &router,
            &target,
            Some("main"),
            &[base_batch],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let head_snap = write_arrow_snapshot(
            &rest,
            &router,
            &target,
            Some("main"),
            &[bad_batch],
            BTreeMap::new(),
        )
        .await
        .unwrap();

        let err = hooks
            .run_post_merge_and_enforce(
                &HookContext {
                    context_id: "pr-99",
                    catalog_id: "site-b",
                    targets: &[target.clone()],
                    branch: Some("main"),
                    sail: None,
                    plugins: None,
                },
                &rest,
                &router,
                &Keyring::default(),
                &alerts,
                &BTreeMap::from([(target.clone(), base_snap)]),
                &BTreeMap::from([(target.clone(), head_snap)]),
                &[AfterRule {
                    check: "max_change".into(),
                    column: Some("revenue".into()),
                    percent: Some(20.0),
                }],
                false,
                &PolyglotConfig::default(),
            )
            .await
            .unwrap_err();

        assert!(matches!(
            err,
            IceAgeError::HookFailed {
                auto_rolled_back: true,
                ..
            }
        ));
        let meta = rest.load_table_fqn(&target).await.unwrap().metadata;
        assert_eq!(meta.current_snapshot().unwrap().snapshot_id, base_snap);
        assert!(meta.is_held());
    }

    #[tokio::test]
    async fn multi_target_after_rule_error_triggers_enforced_rollback_of_all_targets() {
        use arrow::array::StringArray;

        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let (rest_url, _state) = test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let mem = Arc::new(InMemory::new());
        let router = StorageRouter::default().with_memory_store("s3://othersite/", mem);

        // Target 1 has a non-numeric `revenue` column (String), causing check_after_rule to return Err.
        // Target 2 has valid numeric `revenue` within limit.
        // run_post_merge_and_enforce MUST convert the error into an enforced rollback of BOTH targets!
        let s1 = Arc::new(arrow::datatypes::Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("revenue", DataType::Utf8, false),
        ]));
        let b1_base = RecordBatch::try_new(
            s1.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(StringArray::from(vec!["one"])),
            ],
        )
        .unwrap();
        let b1_head = RecordBatch::try_new(
            s1,
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(StringArray::from(vec!["two"])),
            ],
        )
        .unwrap();

        let s2 = Arc::new(arrow::datatypes::Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("revenue", DataType::Float64, false),
        ]));
        let b2_base = RecordBatch::try_new(
            s2.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(Float64Array::from(vec![100.0])),
            ],
        )
        .unwrap();
        let b2_head = RecordBatch::try_new(
            s2,
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(Float64Array::from(vec![105.0])),
            ],
        )
        .unwrap();

        let t1 = "mart.t1".to_string();
        let t2 = "mart.t2".to_string();
        let base1 = write_arrow_snapshot(
            &rest,
            &router,
            &t1,
            Some("main"),
            &[b1_base],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let head1 = write_arrow_snapshot(
            &rest,
            &router,
            &t1,
            Some("main"),
            &[b1_head],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let base2 = write_arrow_snapshot(
            &rest,
            &router,
            &t2,
            Some("main"),
            &[b2_base],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let head2 = write_arrow_snapshot(
            &rest,
            &router,
            &t2,
            Some("main"),
            &[b2_head],
            BTreeMap::new(),
        )
        .await
        .unwrap();

        let err = hooks
            .run_post_merge_and_enforce(
                &HookContext {
                    context_id: "pr-multi-err",
                    catalog_id: "site-b",
                    targets: &[t1.clone(), t2.clone()],
                    branch: Some("main"),
                    sail: None,
                    plugins: None,
                },
                &rest,
                &router,
                &Keyring::default(),
                &alerts,
                &BTreeMap::from([(t1.clone(), base1), (t2.clone(), base2)]),
                &BTreeMap::from([(t1.clone(), head1), (t2.clone(), head2)]),
                &[AfterRule {
                    check: "max_change".into(),
                    column: Some("revenue".into()),
                    percent: Some(20.0),
                }],
                false,
                &PolyglotConfig::default(),
            )
            .await
            .unwrap_err();

        assert!(matches!(
            err,
            IceAgeError::HookFailed {
                auto_rolled_back: true,
                ..
            }
        ));
        let m1 = rest.load_table_fqn(&t1).await.unwrap().metadata;
        let m2 = rest.load_table_fqn(&t2).await.unwrap().metadata;
        assert_eq!(m1.current_snapshot().unwrap().snapshot_id, base1);
        assert_eq!(m2.current_snapshot().unwrap().snapshot_id, base2);
        assert!(m1.is_held());
        assert!(m2.is_held());
    }

    #[tokio::test]
    async fn timed_out_shell_hook_returns_timeout_error() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let hooks = HookEngine::new(db);
        #[cfg(windows)]
        let cmd = "ping -n 10 127.0.0.1 >NUL";
        #[cfg(not(windows))]
        let cmd = "sleep 10";

        let hook = hooks
            .upsert_hook(UpsertHookRequest {
                id: None,
                name: "slow-exec".into(),
                point: "pre-build".into(),
                scope: "global".into(),
                kind: "exec".into(),
                command_or_ref: cmd.into(),
                critical: true,
                enabled: true,
                timeout_sec: 1,
            })
            .unwrap();

        let err = hooks
            .run_hooks(
                "pre-build",
                &HookContext {
                    context_id: "ctx-timeout",
                    catalog_id: "site-b",
                    targets: &[],
                    branch: None,
                    sail: None,
                    plugins: None,
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, IceAgeError::HookFailed { .. }), "err={err:?}");
        let execs = hooks.list_executions().unwrap();
        assert_eq!(execs.len(), 1);
        assert_eq!(execs[0].hook_id, hook.id);
        assert_eq!(execs[0].status, "FAILED");
        assert!(execs[0].output_text.contains("timed out"));
    }

    fn rev_batch(v: f64) -> RecordBatch {
        let schema = Arc::new(arrow::datatypes::Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("revenue", DataType::Float64, false),
        ]));
        RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(Float64Array::from(vec![v])),
            ],
        )
        .unwrap()
    }

    /// B10: a post-merge rollback only undoes our own merge. If another writer moved `main`
    /// after the merge, the rollback is refused, the newer commit stays, and the refusal is
    /// audited.
    #[tokio::test]
    async fn auto_rollback_is_refused_when_main_moved_after_the_merge() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let alerts = AlertEngine::new(db.clone()).with_backoff_ms([5, 5, 5]);
        let hooks = HookEngine::new(db.clone());
        let (rest_url, _state) = test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let target = "mart.rev".to_string();
        let w = |v: f64| {
            let (rest, router, target) = (&rest, &router, target.clone());
            async move {
                write_arrow_snapshot(
                    rest,
                    router,
                    &target,
                    Some("main"),
                    &[rev_batch(v)],
                    BTreeMap::new(),
                )
                .await
                .unwrap()
            }
        };
        let base_snap = w(100.0).await;
        let merged = w(10.0).await; // fails the 20% rule
        let concurrent = w(105.0).await; // another writer lands after the merge

        let err = hooks
            .run_post_merge_and_enforce(
                &HookContext {
                    context_id: "sched-run-1",
                    catalog_id: "site-b",
                    targets: std::slice::from_ref(&target),
                    branch: Some("main"),
                    sail: None,
                    plugins: None,
                },
                &rest,
                &router,
                &Keyring::default(),
                &alerts,
                &BTreeMap::from([(target.clone(), base_snap)]),
                &BTreeMap::from([(target.clone(), merged)]),
                &[AfterRule {
                    check: "max_change".into(),
                    column: Some("revenue".into()),
                    percent: Some(20.0),
                }],
                false,
                &PolyglotConfig::default(),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                IceAgeError::HookFailed {
                    auto_rolled_back: false,
                    ..
                }
            ),
            "{err:?}"
        );
        let meta = rest.load_table_fqn(&target).await.unwrap().metadata;
        assert_eq!(
            meta.current_snapshot().unwrap().snapshot_id,
            concurrent,
            "the concurrent commit must survive"
        );
        assert!(
            meta.is_held(),
            "the failed rules still put the table on hold"
        );

        let audit = db
            .list_audit_events(50, None, Some("table.auto_rollback"), None)
            .unwrap();
        let refused = audit
            .iter()
            .find(|e| e.action == "table.auto_rollback")
            .expect("refused rollback is audited");
        assert_eq!(refused.outcome, "REFUSED");
        assert_eq!(refused.resource_id.as_deref(), Some("mart.rev"));
        let execs = hooks.list_executions().unwrap();
        assert!(!execs[0].auto_rolled_back);
        let open = alerts.list_alerts(Some("OPEN")).unwrap();
        assert!(
            open[0].title.contains("rollback refused"),
            "{}",
            open[0].title
        );
    }

    /// B10, revert path: `rollback_to_snapshot` with the `main` the caller saw refuses when
    /// `main` has moved, and changes nothing.
    #[tokio::test]
    async fn rollback_with_stale_main_is_refused() {
        let (rest_url, _state) = test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let mut snaps = Vec::new();
        for v in [1.0, 2.0, 3.0] {
            snaps.push(
                write_arrow_snapshot(
                    &rest,
                    &router,
                    "mart.t",
                    Some("main"),
                    &[rev_batch(v)],
                    BTreeMap::new(),
                )
                .await
                .unwrap(),
            );
        }
        // Planned against snaps[1], but snaps[2] landed meanwhile.
        let err = rest
            .rollback_to_snapshot("mart.t", snaps[0], Some(snaps[1]))
            .await
            .unwrap_err();
        assert!(matches!(err, IceAgeError::Conflict(_)), "{err:?}");
        assert!(
            err.to_string()
                .contains(iceage_storage::iceberg::ROLLBACK_REFUSED_MARKER),
            "{err}"
        );
        let meta = rest.load_table_fqn("mart.t").await.unwrap().metadata;
        assert_eq!(meta.current_snapshot().unwrap().snapshot_id, snaps[2]);

        // With the right expectation it goes through.
        rest.rollback_to_snapshot("mart.t", snaps[0], Some(snaps[2]))
            .await
            .unwrap();
        let meta = rest.load_table_fqn("mart.t").await.unwrap().metadata;
        assert_eq!(meta.current_snapshot().unwrap().snapshot_id, snaps[0]);
    }

    /// A merge fast-forwards exactly the reviewed snapshot: a later write to the branch, or a
    /// main that is no longer where the merge expects it (including "absent"), is refused.
    #[tokio::test]
    async fn reviewed_fast_forward_refuses_a_branch_written_after_review() {
        let (rest_url, _state) = test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let w = |b: &'static str, v: f64| {
            let (rest, router) = (rest.clone(), router.clone());
            async move {
                write_arrow_snapshot(
                    &rest,
                    &router,
                    "mart.t",
                    Some(b),
                    &[rev_batch(v)],
                    BTreeMap::new(),
                )
                .await
                .unwrap()
            }
        };
        let main = w("main", 1.0).await;
        let reviewed = w("pr_1", 2.0).await;
        let unreviewed = w("pr_1", 3.0).await;
        let err = rest
            .fast_forward_reviewed("mart.t", "pr_1", Some(main), reviewed)
            .await
            .unwrap_err();
        assert!(matches!(err, IceAgeError::Conflict(_)), "{err:?}");
        // "main must not exist yet" is asserted too.
        let err = rest
            .fast_forward_reviewed("mart.t", "pr_1", None, unreviewed)
            .await
            .unwrap_err();
        assert!(matches!(err, IceAgeError::Conflict(_)), "{err:?}");
        let meta = rest.load_table_fqn("mart.t").await.unwrap().metadata;
        assert_eq!(meta.refs["main"].snapshot_id, main);
        rest.fast_forward_reviewed("mart.t", "pr_1", Some(main), unreviewed)
            .await
            .unwrap();
        let meta = rest.load_table_fqn("mart.t").await.unwrap().metadata;
        assert_eq!(meta.refs["main"].snapshot_id, unreviewed);
    }

    /// B8: two writers that read the same metadata pick the same sequence number; the loser
    /// re-reads and re-applies instead of failing.
    #[tokio::test]
    async fn snapshot_write_retries_after_sequence_number_conflict() {
        use iceage_storage::iceberg::{commit_arrow_snapshot, RefExpectation};
        let (rest_url, _state) = test_helpers::spawn_mock_iceberg_rest().await;
        let rest = IcebergRestClient::new(&rest_url, "none", serde_json::json!({}));
        let router = StorageRouter::default()
            .with_memory_store("s3://othersite/", Arc::new(InMemory::new()));
        let base = write_arrow_snapshot(
            &rest,
            &router,
            "mart.t",
            Some("main"),
            &[rev_batch(1.0)],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        // Writer A reads the table...
        let (stale, aligned) = rest
            .align_arrow_to_table("mart.t", &[rev_batch(2.0)])
            .await
            .unwrap();
        // ...writer B (a PR build) commits on its own branch first...
        let other = write_arrow_snapshot(
            &rest,
            &router,
            "mart.t",
            Some("pr_1"),
            &[rev_batch(3.0)],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        // ...so A's first commit is refused ("older than last sequence number") and retried.
        let mine = commit_arrow_snapshot(
            &rest,
            &router,
            "mart.t",
            Some("sched_1"),
            &aligned,
            BTreeMap::new(),
            RefExpectation::Latest,
            stale.metadata,
        )
        .await
        .unwrap();
        let meta = rest.load_table_fqn("mart.t").await.unwrap().metadata;
        assert_eq!(meta.refs["sched_1"].snapshot_id, mine);
        assert_eq!(meta.refs["pr_1"].snapshot_id, other);
        assert_eq!(meta.refs["main"].snapshot_id, base);
        let seq = |id: i64| meta.snapshot_by_id(id).unwrap().sequence_number;
        assert!(
            seq(mine) > seq(other),
            "re-applied with a fresh sequence number"
        );

        // H3: a writer whose ref was moved by someone else (another engine committing to main)
        // must not re-apply its rows on top of that commit, even with `Latest`.
        let (stale, aligned) = rest
            .align_arrow_to_table("mart.t", &[rev_batch(6.0)])
            .await
            .unwrap();
        let foreign = write_arrow_snapshot(
            &rest,
            &router,
            "mart.t",
            Some("main"),
            &[rev_batch(7.0)],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let err = commit_arrow_snapshot(
            &rest,
            &router,
            "mart.t",
            Some("main"),
            &aligned,
            BTreeMap::new(),
            RefExpectation::Latest,
            stale.metadata,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, IceAgeError::Conflict(_)), "{err:?}");
        let meta = rest.load_table_fqn("mart.t").await.unwrap().metadata;
        assert_eq!(
            meta.refs["main"].snapshot_id, foreign,
            "foreign commit kept"
        );

        // A write computed from a ref position that has since moved is not re-applied blindly.
        let (stale, aligned) = rest
            .align_arrow_to_table("mart.t", &[rev_batch(4.0)])
            .await
            .unwrap();
        write_arrow_snapshot(
            &rest,
            &router,
            "mart.t",
            Some("main"),
            &[rev_batch(5.0)],
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let err = commit_arrow_snapshot(
            &rest,
            &router,
            "mart.t",
            Some("main"),
            &aligned,
            BTreeMap::new(),
            RefExpectation::Exactly(Some(base)),
            stale.metadata,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, IceAgeError::Conflict(_)), "{err:?}");
    }
}
