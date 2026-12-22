use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use iceage_exec::wasm_sandbox::{deny_poll_oneoff, spawn_epoch_ticker, WasmResourceLimiter};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use uuid::Uuid;
use wasmtime::{Config, Engine, Linker, Module, Store, Trap};
use wasmtime_wasi::pipe::{MemoryInputPipe, MemoryOutputPipe};
use wasmtime_wasi::preview1::{add_to_linker_sync, WasiP1Ctx};
use wasmtime_wasi::{I32Exit, WasiCtxBuilder};

use iceage_core::plugin::{
    PluginActionDef, PluginActionRequest, PluginActionResponse, PluginCapability,
    PluginCheckResult, PluginExecutor, PluginInfo, PluginKind,
};
use iceage_core::security::{redact_secrets, safe_join_within};
use iceage_core::{IceAgeError, Result};
use iceage_storage::db::{PluginRecord, StateDb};

pub const DEFAULT_PLUGIN_TIMEOUT_SECS: u64 = 60;
const WASI_FUEL_LIMIT: u64 = 5_000_000_000;
const WASI_MEMORY_LIMIT: usize = 512 * 1024 * 1024;
const WASI_TABLE_LIMIT: usize = 100_000;
const WASI_MAX_STDOUT: usize = 16 * 1024 * 1024;
const WASI_MAX_STDERR: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    pub kind: String,
    pub entrypoint: String,
    #[serde(default)]
    pub capabilities: Vec<PluginCapability>,
    #[serde(default)]
    pub actions: Vec<PluginActionDef>,
}

impl PluginManifest {
    pub fn parse_str(raw: &str, is_json: bool) -> Result<Self> {
        let m: Self = if is_json {
            serde_json::from_str(raw)
                .map_err(|e| IceAgeError::Plugin(format!("invalid plugin JSON manifest: {e}")))?
        } else {
            serde_yaml::from_str(raw)
                .map_err(|e| IceAgeError::Plugin(format!("invalid plugin YAML manifest: {e}")))?
        };
        if m.id.trim().is_empty() {
            return Err(IceAgeError::Plugin("plugin manifest missing 'id'".into()));
        }
        if m.name.trim().is_empty() {
            return Err(IceAgeError::Plugin("plugin manifest missing 'name'".into()));
        }
        if m.entrypoint.trim().is_empty() {
            return Err(IceAgeError::Plugin(
                "plugin manifest missing 'entrypoint'".into(),
            ));
        }
        parse_plugin_kind(&m.kind)?;
        Ok(m)
    }

    pub fn parsed_kind(&self) -> Result<PluginKind> {
        parse_plugin_kind(&self.kind)
    }

    pub fn canonical_kind_str(&self) -> Result<&'static str> {
        Ok(kind_to_db_str(&self.parsed_kind()?))
    }
}

pub fn parse_plugin_kind(raw: &str) -> Result<PluginKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cli_jsonrpc" | "cli_json_rpc" => Ok(PluginKind::CliJsonRpc),
        "wasi" | "wasm" => Ok(PluginKind::Wasi),
        "http" => Ok(PluginKind::Http),
        other => Err(IceAgeError::Plugin(format!(
            "unsupported plugin kind {other:?} (expected cli_jsonrpc|wasi|http)"
        ))),
    }
}

pub fn kind_to_db_str(kind: &PluginKind) -> &'static str {
    match kind {
        PluginKind::CliJsonRpc => "cli_jsonrpc",
        PluginKind::Wasi => "wasi",
        PluginKind::Http => "http",
    }
}

#[derive(Debug, Clone, Serialize)]
struct JsonRpcRequest<'a> {
    jsonrpc: &'static str,
    id: &'a str,
    method: &'static str,
    params: JsonRpcExecuteParams<'a>,
}

#[derive(Debug, Clone, Serialize)]
struct JsonRpcExecuteParams<'a> {
    action: &'a str,
    inputs: &'a serde_json::Value,
    context: &'a std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
struct JsonRpcErrorObj {
    #[serde(default)]
    code: i64,
    message: String,
}

#[derive(Debug, Clone, Deserialize)]
struct JsonRpcResponse {
    #[serde(default)]
    jsonrpc: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    id: Option<serde_json::Value>,
    #[serde(default)]
    result: Option<serde_json::Value>,
    #[serde(default)]
    error: Option<JsonRpcErrorObj>,
}

#[derive(Clone)]
pub struct PluginRegistry {
    db: Arc<StateDb>,
    search_dirs: Vec<PathBuf>,
    http: Client,
    timeout_secs: u64,
}

impl PluginRegistry {
    pub fn new(db: Arc<StateDb>) -> Self {
        let mut search_dirs = Vec::new();
        search_dirs.push(PathBuf::from("plugins"));
        if let Ok(env_dirs) = std::env::var("ICEAGE_PLUGINS_DIR") {
            for p in std::env::split_paths(&env_dirs) {
                if !p.as_os_str().is_empty() {
                    search_dirs.push(p);
                }
            }
        }
        Self {
            db,
            search_dirs,
            http: Client::builder()
                .timeout(Duration::from_secs(DEFAULT_PLUGIN_TIMEOUT_SECS))
                .build()
                .expect("reqwest client"),
            timeout_secs: DEFAULT_PLUGIN_TIMEOUT_SECS,
        }
    }

    pub fn with_search_dirs(mut self, dirs: Vec<PathBuf>) -> Self {
        self.search_dirs = dirs;
        self
    }

    pub fn with_timeout_secs(mut self, secs: u64) -> Self {
        self.timeout_secs = secs.max(1);
        self.http = Client::builder()
            .timeout(Duration::from_secs(self.timeout_secs))
            .build()
            .expect("reqwest client");
        self
    }

    pub fn db(&self) -> &Arc<StateDb> {
        &self.db
    }

    /// Scan `dirs`, configured `search_dirs`, `./plugins`, and `ICEAGE_PLUGINS_DIR` for
    /// `*/iceage-plugin.{yaml,yml,json}` manifests and upsert them into SQLite `plugins`.
    pub fn discover_plugins(&self, extra_dirs: &[PathBuf]) -> Result<Vec<PluginInfo>> {
        let mut dirs_to_scan = Vec::new();
        let mut seen_dirs = BTreeSet::new();

        for d in extra_dirs.iter().chain(self.search_dirs.iter()) {
            if seen_dirs.insert(d.clone()) {
                dirs_to_scan.push(d.clone());
            }
        }
        if let Ok(env_dirs) = std::env::var("ICEAGE_PLUGINS_DIR") {
            for p in std::env::split_paths(&env_dirs) {
                if !p.as_os_str().is_empty() && seen_dirs.insert(p.clone()) {
                    dirs_to_scan.push(p);
                }
            }
        }

        let existing: std::collections::HashMap<String, PluginRecord> = self
            .db
            .list_plugins()?
            .into_iter()
            .map(|p| (p.id.clone(), p))
            .collect();

        for base_dir in dirs_to_scan {
            if !base_dir.is_dir() {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&base_dir) else {
                continue;
            };
            let mut subdirs: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|ent| ent.path()))
                .filter(|p| p.is_dir())
                .collect();
            subdirs.sort();

            for plugin_dir in subdirs {
                let manifest_file = find_manifest_file(&plugin_dir);
                let Some((manifest_path, is_json)) = manifest_file else {
                    continue;
                };
                let raw = std::fs::read_to_string(&manifest_path)?;
                let manifest = PluginManifest::parse_str(&raw, is_json)?;
                let kind = manifest.parsed_kind()?;
                match kind {
                    PluginKind::CliJsonRpc | PluginKind::Wasi => {
                        let _ = safe_join_within(&plugin_dir, &manifest.entrypoint)?;
                    }
                    PluginKind::Http => {
                        validate_http_url(&manifest.entrypoint)?;
                    }
                }

                let prev = existing.get(&manifest.id);
                let abs_manifest = manifest_path.canonicalize().unwrap_or(manifest_path);
                let rec = PluginRecord {
                    id: manifest.id.clone(),
                    name: manifest.name.clone(),
                    version: manifest.version.clone(),
                    kind: kind_to_db_str(&kind).to_string(),
                    manifest_path: abs_manifest.to_string_lossy().to_string(),
                    capabilities_json: serde_json::to_value(&manifest.capabilities)?,
                    config_json: prev.map(|p| p.config_json.clone()).unwrap_or_else(|| {
                        serde_json::json!({
                            "entrypoint": manifest.entrypoint,
                            "description": manifest.description,
                            "actions": manifest.actions,
                        })
                    }),
                    enabled: prev.map(|p| p.enabled).unwrap_or(true),
                    installed_at: prev
                        .map(|p| p.installed_at.clone())
                        .unwrap_or_else(|| Utc::now().to_rfc3339()),
                };
                self.db.upsert_plugin(&rec)?;
            }
        }

        self.list_plugins_sync()
    }

    pub fn register_plugin(&self, rec: PluginRecord) -> Result<PluginInfo> {
        let _ = parse_plugin_kind(&rec.kind)?;
        self.db.upsert_plugin(&rec)?;
        self.get_plugin(&rec.id)
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<PluginInfo> {
        let mut rec = self
            .db
            .list_plugins()?
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| IceAgeError::NotFound(format!("plugin {id:?} not found")))?;
        rec.enabled = enabled;
        self.db.upsert_plugin(&rec)?;
        self.record_to_info(&rec)
    }

    pub fn get_plugin(&self, id: &str) -> Result<PluginInfo> {
        let rec = self
            .db
            .list_plugins()?
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| IceAgeError::NotFound(format!("plugin {id:?} not found")))?;
        self.record_to_info(&rec)
    }

    pub fn list_plugins_sync(&self) -> Result<Vec<PluginInfo>> {
        let recs = self.db.list_plugins()?;
        recs.iter().map(|r| self.record_to_info(r)).collect()
    }

    fn record_and_info(&self, id: &str) -> Result<(PluginRecord, PluginInfo)> {
        let rec = self
            .db
            .list_plugins()?
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| IceAgeError::NotFound(format!("plugin {id:?} not found")))?;
        let info = self.record_to_info(&rec)?;
        Ok((rec, info))
    }

    fn record_to_info(&self, rec: &PluginRecord) -> Result<PluginInfo> {
        let kind = parse_plugin_kind(&rec.kind)?;
        let mpath = Path::new(&rec.manifest_path);
        if !rec.manifest_path.is_empty() && mpath.is_file() {
            if let Ok(raw) = std::fs::read_to_string(mpath) {
                let is_json = mpath
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("json"))
                    .unwrap_or(false);
                if let Ok(manifest) = PluginManifest::parse_str(&raw, is_json) {
                    return Ok(PluginInfo {
                        id: rec.id.clone(),
                        name: manifest.name,
                        version: manifest.version,
                        kind,
                        description: manifest.description,
                        entrypoint: manifest.entrypoint,
                        capabilities: manifest.capabilities,
                        actions: manifest.actions,
                        enabled: rec.enabled,
                    });
                }
            }
        }

        let capabilities: Vec<PluginCapability> =
            serde_json::from_value(rec.capabilities_json.clone()).unwrap_or_default();
        let entrypoint = rec
            .config_json
            .get("entrypoint")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let description = rec
            .config_json
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let actions: Vec<PluginActionDef> = rec
            .config_json
            .get("actions")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();

        Ok(PluginInfo {
            id: rec.id.clone(),
            name: rec.name.clone(),
            version: rec.version.clone(),
            kind,
            description,
            entrypoint,
            capabilities,
            actions,
            enabled: rec.enabled,
        })
    }

    async fn execute_cli_jsonrpc(
        &self,
        rec: &PluginRecord,
        info: &PluginInfo,
        rpc_line: &str,
    ) -> Result<String> {
        let manifest_path = Path::new(&rec.manifest_path);
        let plugin_dir = manifest_path.parent().ok_or_else(|| {
            IceAgeError::Plugin(format!(
                "plugin {:?} has invalid manifest_path {:?}",
                info.id, rec.manifest_path
            ))
        })?;
        let entry_path = safe_join_within(plugin_dir, &info.entrypoint)?;
        if !entry_path.is_file() {
            return Err(IceAgeError::Plugin(format!(
                "plugin {:?} entrypoint not found: {}",
                info.id,
                entry_path.display()
            )));
        }

        let (program, args) = resolve_cli_invocation(&entry_path)?;
        let mut cmd = Command::new(&program);
        cmd.args(&args)
            .arg("--iceage-plugin")
            .current_dir(plugin_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_clear();

        // Pass strictly non-secret minimal OS runtime vars
        for key in ["PATH", "LANG", "LC_ALL", "HOME", "TMPDIR", "TEMP", "TMP"] {
            if let Ok(val) = std::env::var(key) {
                cmd.env(key, val);
            }
        }
        #[cfg(windows)]
        for key in ["SYSTEMROOT", "COMSPEC", "USERPROFILE", "PATHEXT"] {
            if let Ok(val) = std::env::var(key) {
                cmd.env(key, val);
            }
        }
        cmd.env("PYTHONUTF8", "1");
        cmd.env("PYTHONIOENCODING", "utf-8");
        cmd.env("PYTHONNOUSERSITE", "1");

        // Pass explicit plugin config env vars only if explicitly declared in `config_json.env`
        if let Some(env_map) = rec.config_json.get("env").and_then(|v| v.as_object()) {
            for (k, v) in env_map {
                if let Some(val) = v.as_str() {
                    cmd.env(k, val);
                }
            }
        }

        cmd.kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|e| {
            IceAgeError::Plugin(format!(
                "failed to spawn plugin '{}' ({}): {e}",
                info.id, program
            ))
        })?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(rpc_line.as_bytes())
                .await
                .map_err(|e| IceAgeError::Plugin(format!("stdin write failed: {e}")))?;
            stdin
                .write_all(b"\n")
                .await
                .map_err(|e| IceAgeError::Plugin(format!("stdin newline failed: {e}")))?;
            stdin
                .shutdown()
                .await
                .map_err(|e| IceAgeError::Plugin(format!("stdin close failed: {e}")))?;
        }

        let timeout = Duration::from_secs(self.timeout_secs);
        let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
            Ok(res) => res.map_err(|e| {
                IceAgeError::Plugin(format!("plugin '{}' process error: {e}", info.id))
            })?,
            Err(_) => {
                return Err(IceAgeError::Plugin(format!(
                    "plugin '{}' timed out after {}s",
                    info.id, self.timeout_secs
                )));
            }
        };

        let stdout_str = String::from_utf8_lossy(&output.stdout);
        let stderr_tail = tail_redacted(&String::from_utf8_lossy(&output.stderr), 800);

        let first_json_line = stdout_str.lines().map(str::trim).find(|l| !l.is_empty());

        if let Some(line) = first_json_line {
            return Ok(line.to_string());
        }

        Err(IceAgeError::Plugin(format!(
            "plugin '{}' exited ({:?}) with empty stdout{}",
            info.id,
            output.status.code(),
            if stderr_tail.is_empty() {
                String::new()
            } else {
                format!("; stderr: {stderr_tail}")
            }
        )))
    }

    async fn execute_http(
        &self,
        rec: &PluginRecord,
        info: &PluginInfo,
        rpc_line: &str,
    ) -> Result<String> {
        let url = validate_http_url(&info.entrypoint)?;
        let mut builder = self
            .http
            .post(url)
            .header("Content-Type", "application/json")
            .body(rpc_line.to_string());

        if let Some(headers) = rec.config_json.get("headers").and_then(|v| v.as_object()) {
            for (k, v) in headers {
                if let Some(s) = v.as_str() {
                    builder = builder.header(k, s);
                }
            }
        }
        if let Some(bearer) = rec
            .config_json
            .get("bearer_token")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            builder = builder.bearer_auth(bearer);
        }

        let resp = builder.send().await.map_err(|e| {
            IceAgeError::Plugin(redact_secrets(&format!(
                "HTTP plugin '{}' request failed: {e}",
                info.id
            )))
        })?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(IceAgeError::Plugin(redact_secrets(&format!(
                "HTTP plugin '{}' returned HTTP {}: {}",
                info.id,
                status.as_u16(),
                body
            ))));
        }
        Ok(body)
    }

    async fn execute_wasi(
        &self,
        rec: &PluginRecord,
        info: &PluginInfo,
        rpc_line: &str,
    ) -> Result<String> {
        let manifest_path = Path::new(&rec.manifest_path);
        let plugin_dir = manifest_path.parent().ok_or_else(|| {
            IceAgeError::Plugin(format!(
                "WASI plugin {:?} has invalid manifest_path {:?}",
                info.id, rec.manifest_path
            ))
        })?;
        let entry_path = safe_join_within(plugin_dir, &info.entrypoint)?;
        if !entry_path.is_file() {
            return Err(IceAgeError::Plugin(format!(
                "WASI plugin {:?} module not found: {}",
                info.id,
                entry_path.display()
            )));
        }
        let wasm_bytes = std::fs::read(&entry_path)?;
        let input_line = format!("{rpc_line}\n");
        let plugin_id = info.id.clone();

        let timeout = Duration::from_secs(self.timeout_secs);
        let handle = std::thread::spawn(move || {
            run_wasi_plugin(&plugin_id, &wasm_bytes, &input_line, timeout)
        });
        let res = tokio::time::timeout(
            Duration::from_secs(self.timeout_secs),
            tokio::task::spawn_blocking(move || {
                handle
                    .join()
                    .map_err(|_| IceAgeError::Plugin("WASI plugin thread panicked".into()))?
            }),
        )
        .await
        .map_err(|_| {
            IceAgeError::Plugin(format!(
                "WASI plugin '{}' timed out after {}s",
                info.id, self.timeout_secs
            ))
        })?
        .map_err(|e| IceAgeError::Plugin(format!("WASI task join failed: {e}")))??;

        Ok(res)
    }
}

#[async_trait]
impl PluginExecutor for PluginRegistry {
    async fn list_plugins(&self) -> Result<Vec<PluginInfo>> {
        self.list_plugins_sync()
    }

    async fn execute_action(&self, req: PluginActionRequest) -> Result<PluginActionResponse> {
        let (rec, info) = self.record_and_info(&req.plugin_id)?;
        if !info.enabled {
            return Err(IceAgeError::Plugin(format!(
                "plugin '{}' is disabled",
                info.id
            )));
        }
        if req.action.trim().is_empty() {
            return Err(IceAgeError::InvalidInput(
                "plugin action name cannot be empty".into(),
            ));
        }
        if !info.actions.is_empty() && !info.actions.iter().any(|a| a.name == req.action) {
            return Err(IceAgeError::Plugin(format!(
                "plugin '{}' does not declare action '{}'",
                info.id, req.action
            )));
        }

        let rpc_id = Uuid::new_v4().to_string();
        let rpc_req = JsonRpcRequest {
            jsonrpc: "2.0",
            id: &rpc_id,
            method: "execute_action",
            params: JsonRpcExecuteParams {
                action: &req.action,
                inputs: &req.inputs,
                context: &req.context,
            },
        };
        let rpc_line = serde_json::to_string(&rpc_req)?;

        let raw_resp = match info.kind {
            PluginKind::CliJsonRpc => self.execute_cli_jsonrpc(&rec, &info, &rpc_line).await?,
            PluginKind::Http => self.execute_http(&rec, &info, &rpc_line).await?,
            PluginKind::Wasi => self.execute_wasi(&rec, &info, &rpc_line).await?,
        };

        parse_jsonrpc_action_response(&info.id, &raw_resp)
    }
}

fn parse_jsonrpc_action_response(plugin_id: &str, raw: &str) -> Result<PluginActionResponse> {
    let resp: JsonRpcResponse = serde_json::from_str(raw.trim()).map_err(|e| {
        IceAgeError::Plugin(redact_secrets(&format!(
            "plugin '{plugin_id}' returned invalid JSON-RPC response ({e}): {}",
            raw.chars().take(400).collect::<String>()
        )))
    })?;
    if let Some(ref ver) = resp.jsonrpc {
        if ver != "2.0" {
            return Err(IceAgeError::Plugin(format!(
                "plugin '{plugin_id}' returned unsupported jsonrpc version {ver:?}"
            )));
        }
    }
    if let Some(err) = resp.error {
        return Err(IceAgeError::Plugin(redact_secrets(&format!(
            "plugin '{plugin_id}' JSON-RPC error {}: {}",
            err.code, err.message
        ))));
    }
    let result_val = resp.result.ok_or_else(|| {
        IceAgeError::Plugin(format!(
            "plugin '{plugin_id}' JSON-RPC response missing 'result'"
        ))
    })?;

    // Gates fail closed: only an explicit `"passed"` passes. The contract is `"passed"` or
    // `"failed"` (plugins/dbt-iceage/README.md: "set `status: \"failed\"` whenever any critical
    // check has `ok: false`"). Anything else is reported as `"failed"` with a reason in `logs`.
    let mut problems: Vec<String> = Vec::new();
    let mut status = match result_val.get("status") {
        Some(serde_json::Value::String(s)) if s == "passed" || s == "failed" => s.clone(),
        Some(serde_json::Value::String(s)) => {
            problems.push(format!(
                "plugin '{plugin_id}' returned unknown result.status {s:?} (expected \"passed\" or \"failed\")"
            ));
            "failed".to_string()
        }
        Some(_) => {
            problems.push(format!(
                "plugin '{plugin_id}' returned a non-string result.status"
            ));
            "failed".to_string()
        }
        None => {
            problems.push(format!("plugin '{plugin_id}' result is missing 'status'"));
            "failed".to_string()
        }
    };
    let mut logs: Vec<String> = result_val
        .get("logs")
        .and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|l| redact_secrets(&l))
        .collect();
    let artifacts = redact_json_strings(
        result_val
            .get("artifacts")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({})),
    );
    let checks: Vec<PluginCheckResult> = match result_val.get("checks") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(v) => match serde_json::from_value::<Vec<PluginCheckResult>>(v.clone()) {
            Ok(c) => c,
            Err(e) => {
                problems.push(format!(
                    "plugin '{plugin_id}' returned malformed checks ({e})"
                ));
                Vec::new()
            }
        },
    }
    .into_iter()
    .map(|mut c| {
        c.detail = redact_secrets(&c.detail);
        c
    })
    .collect();
    if checks.iter().any(|c| !c.ok) && status != "failed" {
        problems.push(format!(
            "plugin '{plugin_id}' reported status \"passed\" but has failed checks"
        ));
    }
    if !problems.is_empty() {
        status = "failed".to_string();
        logs.extend(problems.iter().map(|p| redact_secrets(p)));
    }

    Ok(PluginActionResponse {
        status,
        logs,
        artifacts,
        checks,
    })
}

fn redact_json_strings(val: serde_json::Value) -> serde_json::Value {
    match val {
        serde_json::Value::String(s) => serde_json::Value::String(redact_secrets(&s)),
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(arr.into_iter().map(redact_json_strings).collect())
        }
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                let lower = k.to_ascii_lowercase();
                if lower.contains("secret")
                    || lower.contains("password")
                    || lower.contains("api_key")
                    || lower == "token"
                {
                    out.insert(k, serde_json::Value::String("***".into()));
                } else {
                    out.insert(k, redact_json_strings(v));
                }
            }
            serde_json::Value::Object(out)
        }
        other => other,
    }
}

fn find_manifest_file(plugin_dir: &Path) -> Option<(PathBuf, bool)> {
    for (name, is_json) in [
        ("iceage-plugin.yaml", false),
        ("iceage-plugin.yml", false),
        ("iceage-plugin.json", true),
    ] {
        let p = plugin_dir.join(name);
        if p.is_file() {
            return Some((p, is_json));
        }
    }
    None
}

fn validate_http_url(raw: &str) -> Result<&str> {
    let trimmed = raw.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(IceAgeError::Plugin(format!(
            "HTTP plugin entrypoint must start with http:// or https://, got {raw:?}"
        )));
    }
    Ok(trimmed)
}

fn resolve_cli_invocation(entry_path: &Path) -> Result<(String, Vec<String>)> {
    let ext = entry_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let entry_str = entry_path.to_string_lossy().to_string();

    if ext == "py" {
        let py = find_host_python().ok_or_else(|| {
            IceAgeError::Plugin("python/python3 not found in PATH for .py plugin".into())
        })?;
        return Ok((py, vec![entry_str]));
    }
    if ext == "sh" {
        return Ok(("bash".to_string(), vec![entry_str]));
    }
    // Check shebang for extensionless scripts
    if let Ok(head) = std::fs::read(entry_path) {
        let line = head
            .split(|&b| b == b'\n')
            .next()
            .map(|s| String::from_utf8_lossy(s).to_string())
            .unwrap_or_default();
        if line.starts_with("#!") && line.contains("python") {
            let py = find_host_python().ok_or_else(|| {
                IceAgeError::Plugin(
                    "python/python3 not found in PATH for python shebang plugin".into(),
                )
            })?;
            return Ok((py, vec![entry_str]));
        }
    }
    Ok((entry_str, Vec::new()))
}

fn find_host_python() -> Option<String> {
    #[cfg(windows)]
    let candidates = ["python", "python3"];
    #[cfg(not(windows))]
    let candidates = ["python3", "python"];

    for bin in candidates {
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let p = dir.join(bin);
                if p.is_file() {
                    return Some(bin.to_string());
                }
                #[cfg(windows)]
                {
                    let pe = dir.join(format!("{bin}.exe"));
                    if pe.is_file() {
                        return Some(bin.to_string());
                    }
                }
            }
        }
    }
    None
}

fn tail_redacted(text: &str, max_chars: usize) -> String {
    let scrubbed = redact_secrets(text.trim());
    let total = scrubbed.chars().count();
    if total <= max_chars {
        scrubbed
    } else {
        scrubbed.chars().skip(total - max_chars).collect()
    }
}

struct WasiPluginState {
    wasi: WasiP1Ctx,
    limiter: WasmResourceLimiter,
}

fn run_wasi_plugin(
    plugin_id: &str,
    wasm_bytes: &[u8],
    stdin_line: &str,
    timeout: Duration,
) -> Result<String> {
    let mut config = Config::new();
    config.consume_fuel(true);
    config.epoch_interruption(true);
    config.wasm_multi_memory(false);
    let engine = Engine::new(&config)
        .map_err(|e| IceAgeError::Plugin(format!("WASI plugin engine init failed: {e}")))?;
    let module = Module::new(&engine, wasm_bytes)
        .map_err(|e| IceAgeError::Plugin(format!("WASI plugin compile failed: {e}")))?;

    let stdin_pipe = MemoryInputPipe::new(stdin_line.as_bytes().to_vec());
    let stdout_pipe = MemoryOutputPipe::new(WASI_MAX_STDOUT);
    let stderr_pipe = MemoryOutputPipe::new(WASI_MAX_STDERR);

    let wasi = WasiCtxBuilder::new()
        .stdin(stdin_pipe)
        .stdout(stdout_pipe.clone())
        .stderr(stderr_pipe.clone())
        .build_p1();

    let mut store = Store::new(
        &engine,
        WasiPluginState {
            wasi,
            limiter: WasmResourceLimiter::new(WASI_MEMORY_LIMIT, WASI_TABLE_LIMIT),
        },
    );
    store
        .set_fuel(WASI_FUEL_LIMIT)
        .map_err(|e| IceAgeError::Plugin(format!("WASI set_fuel failed: {e}")))?;
    store.limiter(|s| &mut s.limiter);
    // Trap once the ticker below advances the epoch past the deadline.
    store.set_epoch_deadline(1);

    let mut linker: Linker<WasiPluginState> = Linker::new(&engine);
    add_to_linker_sync(&mut linker, |s: &mut WasiPluginState| &mut s.wasi)
        .map_err(|e| IceAgeError::Plugin(format!("WASI linker failed: {e}")))?;
    deny_poll_oneoff(&mut linker)
        .map_err(|e| IceAgeError::Plugin(format!("WASI poll_oneoff override failed: {e}")))?;

    let instance = linker
        .instantiate(&mut store, &module)
        .map_err(|e| IceAgeError::Plugin(format!("WASI instantiate failed: {e}")))?;
    let start = instance
        .get_typed_func::<(), ()>(&mut store, "_start")
        .map_err(|e| IceAgeError::Plugin(format!("WASI missing _start: {e}")))?;

    let _stop = spawn_epoch_ticker(&engine, timeout);
    let call_res = start.call(&mut store, ());
    drop(store);

    let stderr_tail = tail_redacted(&String::from_utf8_lossy(&stderr_pipe.contents()), 500);
    if let Err(err) = call_res {
        if let Some(exit) = err.downcast_ref::<I32Exit>() {
            if exit.0 != 0 {
                return Err(IceAgeError::Plugin(format!(
                    "WASI plugin '{plugin_id}' exited with code {}: {stderr_tail}",
                    exit.0
                )));
            }
        } else if let Some(trap) = err.downcast_ref::<Trap>() {
            let reason = match trap {
                Trap::OutOfFuel => "ran out of fuel".to_string(),
                Trap::Interrupt => format!("exceeded the {}s wall-clock limit", timeout.as_secs()),
                other => format!("trapped ({other:?})"),
            };
            return Err(IceAgeError::Plugin(format!(
                "WASI plugin '{plugin_id}' {reason}: {stderr_tail}"
            )));
        } else {
            return Err(IceAgeError::Plugin(format!(
                "WASI plugin '{plugin_id}' failed: {err} {stderr_tail}"
            )));
        }
    }

    let stdout_raw = stdout_pipe.contents();
    let stdout_str = String::from_utf8_lossy(&stdout_raw);
    stdout_str
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            IceAgeError::Plugin(format!(
                "WASI plugin '{plugin_id}' produced empty stdout ({stderr_tail})"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::routing::post;
    use axum::{Json, Router};
    use std::collections::BTreeMap;
    use tempfile::TempDir;
    use tokio::net::TcpListener;

    #[test]
    fn fixes_wasi_plugin_wall_clock_epoch_stops_compute_loop() {
        let wat =
            br#"(module (memory (export "memory") 1) (func (export "_start") (loop $l br $l)))"#;
        let start = std::time::Instant::now();
        let err = run_wasi_plugin("spin", wat, "{}\n", Duration::from_secs(1))
            .unwrap_err()
            .to_string();
        assert!(err.contains("wall-clock"), "got: {err}");
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn fixes_wasi_plugin_poll_oneoff_is_denied() {
        let wat = br#"(module
            (import "wasi_snapshot_preview1" "poll_oneoff"
                (func $poll (param i32 i32 i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "proc_exit" (func $proc_exit (param i32)))
            (memory (export "memory") 1)
            (func (export "_start")
                (i64.store (i32.const 8) (i64.const 0))
                (i32.store8 (i32.const 8) (i32.const 0))
                (i32.store (i32.const 16) (i32.const 1))
                (i64.store (i32.const 24) (i64.const 3000000000))
                (call $proc_exit (call $poll (i32.const 0) (i32.const 64) (i32.const 1) (i32.const 128)))))"#;
        let start = std::time::Instant::now();
        let err = run_wasi_plugin("sleep", wat, "{}\n", Duration::from_secs(30))
            .unwrap_err()
            .to_string();
        assert!(err.contains("exited with code 52"), "got: {err}");
        assert!(start.elapsed() < Duration::from_millis(1500));
    }

    fn repo_plugins_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
    }

    #[tokio::test]
    async fn discovers_and_executes_dbt_iceage_plugin_and_redacts_secrets() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let reg = PluginRegistry::new(db.clone()).with_search_dirs(vec![repo_plugins_dir()]);

        let plugins = reg.discover_plugins(&[]).unwrap();
        let dbt = plugins
            .iter()
            .find(|p| p.id == "dbt-iceage")
            .expect("dbt-iceage plugin should be discovered");
        assert_eq!(dbt.kind, PluginKind::CliJsonRpc);
        assert!(dbt.enabled);
        assert!(dbt.capabilities.contains(&PluginCapability::WorkflowAction));
        assert!(dbt.capabilities.contains(&PluginCapability::QualityCheck));
        assert!(dbt.capabilities.contains(&PluginCapability::TableTransform));
        assert_eq!(dbt.actions.len(), 3);

        // Execute compile_and_test against sample_project
        let mut ctx = BTreeMap::new();
        ctx.insert("catalog_uri".into(), "http://127.0.0.1:18181".into());
        ctx.insert("table".into(), "mart.orders_summary".into());

        let compile_resp = reg
            .execute_action(PluginActionRequest {
                plugin_id: "dbt-iceage".into(),
                action: "compile_and_test".into(),
                inputs: serde_json::json!({
                    "project_dir": "sample_project",
                    "target_profile": "iceage_lakesail",
                    "use_dbt_cli": false,
                }),
                context: ctx.clone(),
            })
            .await
            .unwrap();

        assert_eq!(compile_resp.status, "passed");
        assert!(!compile_resp.checks.is_empty());
        assert!(compile_resp.checks.iter().all(|c| c.ok));
        assert!(compile_resp
            .artifacts
            .get("compiled_sql")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .contains("mart.stg_orders"));

        // Execute run_model_pr against sample_project
        let pr_resp = reg
            .execute_action(PluginActionRequest {
                plugin_id: "dbt-iceage".into(),
                action: "run_model_pr".into(),
                inputs: serde_json::json!({
                    "project_dir": "sample_project",
                    "select": "mart_orders_summary",
                    "target_table": "mart.orders_summary",
                    "schedule": "*/15 * * * *",
                }),
                context: ctx.clone(),
            })
            .await
            .unwrap();

        assert_eq!(pr_resp.status, "passed");
        assert_eq!(
            pr_resp.artifacts["manifest_patch"]["target"].as_str(),
            Some("mart.orders_summary")
        );
        assert_eq!(
            pr_resp.artifacts["manifest_patch"]["schedule"].as_str(),
            Some("*/15 * * * *")
        );
        assert!(pr_resp.artifacts["bundle_files"]["manifest.json"].is_string());

        // Toggle disable -> execution must fail
        let disabled = reg.set_enabled("dbt-iceage", false).unwrap();
        assert!(!disabled.enabled);
        let err = reg
            .execute_action(PluginActionRequest {
                plugin_id: "dbt-iceage".into(),
                action: "health_check".into(),
                inputs: serde_json::json!({}),
                context: BTreeMap::new(),
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("disabled"));

        // Re-enable and verify PluginExecutor trait via Arc<dyn PluginExecutor>
        reg.set_enabled("dbt-iceage", true).unwrap();
        let exec: Arc<dyn PluginExecutor> = Arc::new(reg);
        assert_eq!(exec.list_plugins().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn redacts_secrets_from_cli_plugin_logs_and_checks() {
        let tmp = TempDir::new().unwrap();
        let pdir = tmp.path().join("leaky-plugin");
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(
            pdir.join("iceage-plugin.json"),
            r#"{
              "id": "leaky-plugin",
              "name": "Leaky",
              "version": "0.1.0",
              "kind": "cli_jsonrpc",
              "entrypoint": "./plugin.py",
              "capabilities": ["quality_check"],
              "actions": [{"name": "check"}]
            }"#,
        )
        .unwrap();
        std::fs::write(
            pdir.join("plugin.py"),
            r#"import json, sys
req = json.loads(sys.stdin.readline())
resp = {
  "jsonrpc": "2.0",
  "id": req["id"],
  "result": {
    "status": "passed",
    "logs": ["connecting postgres://user:topsecret99@db:5432/prod Bearer tok_abc123"],
    "artifacts": {"secret": "raw_secret_val", "info": "password=my_pw"},
    "checks": [{"name": "c1", "ok": True, "detail": "aws_secret_access_key=AKIASECRET"}]
  }
}
print(json.dumps(resp))
"#,
        )
        .unwrap();

        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let reg = PluginRegistry::new(db).with_search_dirs(vec![tmp.path().to_path_buf()]);
        reg.discover_plugins(&[]).unwrap();

        let resp = reg
            .execute_action(PluginActionRequest {
                plugin_id: "leaky-plugin".into(),
                action: "check".into(),
                inputs: serde_json::json!({}),
                context: BTreeMap::new(),
            })
            .await
            .unwrap();

        let joined_logs = resp.logs.join("\n");
        assert!(!joined_logs.contains("topsecret99"));
        assert!(!joined_logs.contains("tok_abc123"));
        assert_eq!(resp.artifacts["secret"], "***");
        assert!(!resp.artifacts["info"].as_str().unwrap().contains("my_pw"));
        assert!(!resp.checks[0].detail.contains("AKIASECRET"));
    }

    #[tokio::test]
    async fn http_plugin_executes_jsonrpc_and_wasi_plugin_runs_sandboxed() {
        async fn http_rpc_handler(
            State(_): State<()>,
            Json(req): Json<serde_json::Value>,
        ) -> Json<serde_json::Value> {
            Json(serde_json::json!({
                "jsonrpc": "2.0",
                "id": req["id"],
                "result": {
                    "status": "passed",
                    "logs": [format!("executed {}", req["params"]["action"].as_str().unwrap_or(""))],
                    "artifacts": {"ok": true},
                    "checks": [{"name": "http_ok", "ok": true, "detail": "200"}]
                }
            }))
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/rpc", post(http_rpc_handler))
            .with_state(());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let tmp = TempDir::new().unwrap();
        let hdir = tmp.path().join("http-ext");
        std::fs::create_dir_all(&hdir).unwrap();
        std::fs::write(
            hdir.join("iceage-plugin.yaml"),
            format!(
                "id: http-ext\nname: HTTP Ext\nversion: 1.0.0\nkind: http\nentrypoint: http://{addr}/rpc\ncapabilities:\n  - workflow_action\nactions:\n  - name: ping\n"
            ),
        )
        .unwrap();

        // WASI plugin writing JSON-RPC response to stdout via fd_write
        let wdir = tmp.path().join("wasi-ext");
        std::fs::create_dir_all(&wdir).unwrap();
        let wat = br#"(module
            (import "wasi_snapshot_preview1" "fd_write"
                (func $fd_write (param i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 100) "{\"jsonrpc\":\"2.0\",\"id\":\"1\",\"result\":{\"status\":\"passed\",\"logs\":[\"wasi ok\"],\"artifacts\":{},\"checks\":[]}}\n")
            (func (export "_start")
                (i32.store (i32.const 0) (i32.const 100))
                (i32.store (i32.const 4) (i32.const 101))
                (drop (call $fd_write (i32.const 1) (i32.const 0) (i32.const 1) (i32.const 8)))
            )
        )"#;
        std::fs::write(wdir.join("plugin.wasm"), wat).unwrap();
        std::fs::write(
            wdir.join("iceage-plugin.yaml"),
            "id: wasi-ext\nname: WASI Ext\nversion: 1.0.0\nkind: wasi\nentrypoint: ./plugin.wasm\ncapabilities:\n  - quality_check\nactions:\n  - name: check\n",
        )
        .unwrap();

        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let reg = PluginRegistry::new(db).with_search_dirs(vec![tmp.path().to_path_buf()]);
        reg.discover_plugins(&[]).unwrap();

        let http_resp = reg
            .execute_action(PluginActionRequest {
                plugin_id: "http-ext".into(),
                action: "ping".into(),
                inputs: serde_json::json!({}),
                context: BTreeMap::new(),
            })
            .await
            .unwrap();
        assert_eq!(http_resp.status, "passed");
        assert_eq!(http_resp.logs[0], "executed ping");

        let wasi_resp = reg
            .execute_action(PluginActionRequest {
                plugin_id: "wasi-ext".into(),
                action: "check".into(),
                inputs: serde_json::json!({}),
                context: BTreeMap::new(),
            })
            .await
            .unwrap();
        assert_eq!(wasi_resp.status, "passed");
        assert_eq!(wasi_resp.logs[0], "wasi ok");
    }

    #[tokio::test]
    async fn dbt_iceage_run_model_pr_emits_valid_gatespec_and_sql_assert() {
        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let reg = PluginRegistry::new(db).with_search_dirs(vec![repo_plugins_dir()]);
        reg.discover_plugins(&[]).unwrap();

        let pr_resp = reg
            .execute_action(PluginActionRequest {
                plugin_id: "dbt-iceage".into(),
                action: "run_model_pr".into(),
                inputs: serde_json::json!({
                    "project_dir": "sample_project",
                }),
                context: BTreeMap::new(),
            })
            .await
            .unwrap();
        assert_eq!(pr_resp.status, "passed");

        let outputs = pr_resp.artifacts["manifest_patch"]["outputs"]
            .as_array()
            .expect("multi-model DAG should emit outputs");
        assert_eq!(outputs.len(), 2);

        let mut saw_sql_assert = false;
        for out in outputs {
            let gates = out["gates"].as_array().unwrap();
            assert!(!gates.is_empty());
            for gate in gates {
                assert!(
                    gate.get("type").is_none(),
                    "gate must not use 'type': {gate}"
                );
                let spec: iceage_core::bundle::GateSpec =
                    serde_json::from_value(gate.clone()).expect("gate must match GateSpec");
                if spec.check == "sql_assert" {
                    saw_sql_assert = true;
                    let sql = spec.sql.unwrap();
                    assert!(
                        sql.contains("SELECT COUNT(*) = 0 AS ok FROM {{table}}"),
                        "sql={sql}"
                    );
                    assert!(sql.contains("NOT IN"), "sql={sql}");
                }
            }
        }
        assert!(saw_sql_assert, "expected accepted_values sql_assert gate");
    }

    #[tokio::test]
    async fn cli_jsonrpc_plugin_timeout_terminates_child_process() {
        let tmp = TempDir::new().unwrap();
        let pdir = tmp.path().join("slow-plugin");
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(
            pdir.join("iceage-plugin.json"),
            r#"{
              "id": "slow-plugin",
              "name": "Slow",
              "version": "0.1.0",
              "kind": "cli_jsonrpc",
              "entrypoint": "./plugin.py",
              "capabilities": ["quality_check"],
              "actions": [{"name": "check"}]
            }"#,
        )
        .unwrap();
        std::fs::write(
            pdir.join("plugin.py"),
            "import sys, time\n_ = sys.stdin.readline()\ntime.sleep(30)\n",
        )
        .unwrap();

        let db = Arc::new(StateDb::open_in_memory().unwrap());
        let reg = PluginRegistry::new(db)
            .with_search_dirs(vec![tmp.path().to_path_buf()])
            .with_timeout_secs(1);
        reg.discover_plugins(&[]).unwrap();

        let start = std::time::Instant::now();
        let err = reg
            .execute_action(PluginActionRequest {
                plugin_id: "slow-plugin".into(),
                action: "check".into(),
                inputs: serde_json::json!({}),
                context: BTreeMap::new(),
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("timed out"), "err={err}");
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    /// A gate plugin that reports failing checks but omits `status` must not pass the gate:
    /// `evaluate_all_gates` only fails a plugin gate when `status != "passed"`.
    #[test]
    fn bug_plugin_failed_checks_without_status_pass_gate() {
        let raw = r#"{"jsonrpc":"2.0","id":"1","result":{"checks":[{"name":"row_count","ok":false,"detail":"0 rows"}]}}"#;
        let resp = parse_jsonrpc_action_response("p", raw).unwrap();
        assert!(resp.checks.iter().any(|c| !c.ok));
        assert_ne!(
            resp.status, "passed",
            "failed checks reported as a passing gate"
        );
    }

    #[test]
    fn fixes_plugin_gate_unknown_status_fails() {
        let cases = [
            r#"{"jsonrpc":"2.0","id":"1","result":{"status":"ok","checks":[]}}"#,
            r#"{"jsonrpc":"2.0","id":"1","result":{"status":"PASSED"}}"#,
            r#"{"jsonrpc":"2.0","id":"1","result":{"status":true}}"#,
            r#"{"jsonrpc":"2.0","id":"1","result":{}}"#,
            r#"{"jsonrpc":"2.0","id":"1","result":"passed"}"#,
            r#"{"jsonrpc":"2.0","id":"1","result":{"status":"passed","checks":"nope"}}"#,
            r#"{"jsonrpc":"2.0","id":"1","result":{"status":"passed","checks":[{"name":"a","ok":false,"detail":"x"}]}}"#,
        ];
        for raw in cases {
            let resp = parse_jsonrpc_action_response("p", raw).unwrap();
            assert_eq!(resp.status, "failed", "raw={raw}");
            assert!(!resp.logs.is_empty(), "reason missing for raw={raw}");
        }
        let ok = parse_jsonrpc_action_response(
            "p",
            r#"{"jsonrpc":"2.0","id":"1","result":{"status":"passed","checks":[{"name":"a","ok":true,"detail":""}]}}"#,
        )
        .unwrap();
        assert_eq!(ok.status, "passed");
    }
}
