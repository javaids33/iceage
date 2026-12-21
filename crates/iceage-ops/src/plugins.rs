use std::collections::{BTreeMap, BTreeSet};

use crate::plugin_template;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use uuid::Uuid;
use wasmtime::{Config, Engine, Linker, Module, ResourceLimiter, Store, Trap};
use wasmtime_wasi::pipe::{MemoryInputPipe, MemoryOutputPipe};
use wasmtime_wasi::preview1::{add_to_linker_sync, WasiP1Ctx};
use wasmtime_wasi::{DirPerms, FilePerms, I32Exit, WasiCtxBuilder};

use iceage_core::plugin::{
    FilesystemPermission, PluginActionDef, PluginActionRequest, PluginActionResponse,
    PluginCapability, PluginCheckResult, PluginDataInput, PluginExecutor, PluginInfo, PluginKind,
    PluginPermissions, PluginPin, PluginPublisher, PLUGIN_API_VERSION,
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
    /// Plugin contract version. `1` is current; absent means legacy (local discovery only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_version: Option<u32>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<PluginPermissions>,
    /// Queries IceAge runs for the plugin and passes as `inputs.data.<name>` (hook calls only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub data: Vec<PluginDataInput>,
    /// HTTP-kind options: `protocol` (`jsonrpc` | `webhook`), method, headers, body templates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<HttpSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<PluginPublisher>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HttpProtocol {
    /// POST the JSON-RPC envelope; the service answers with a JSON-RPC response (default).
    #[default]
    Jsonrpc,
    /// Render `body` (or `action_bodies[action]`) and send it; any 2xx counts as passed.
    Webhook,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HttpSpec {
    #[serde(default)]
    pub protocol: HttpProtocol,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub action_bodies: BTreeMap<String, serde_json::Value>,
}

/// Lifecycle points a plugin may declare under `permissions.hooks`.
pub fn known_hook_points() -> &'static [&'static str] {
    iceage_cicd::hooks::HOOK_POINTS
}

fn is_valid_plugin_id(id: &str) -> bool {
    let b = id.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_' | b'.')
        })
}

fn is_valid_secret_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_uppercase()
        && b.iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_')
}

fn is_valid_data_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

fn is_valid_network_entry(entry: &str) -> bool {
    let e = entry.trim();
    // `secret:NAME`: the host of the URL the operator stores in that secret.
    if let Some(name) = e.strip_prefix("secret:") {
        return is_valid_secret_name(name);
    }
    if e.is_empty() || e.contains("://") || e.contains('/') || e.contains('@') {
        return false;
    }
    let host = match e.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => h,
        _ => e,
    };
    let host = host.strip_prefix("*.").unwrap_or(host);
    !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '[' | ']' | ':'))
}

/// Read-only guard for host-run `data` queries: one statement, starting with SELECT or WITH.
pub fn validate_data_sql(sql: &str) -> Result<()> {
    let t = sql.trim().trim_end_matches(';').trim();
    let upper = t.to_ascii_uppercase();
    if !(upper.starts_with("SELECT ") || upper.starts_with("WITH ")) {
        return Err(IceAgeError::Plugin(format!(
            "data query must start with SELECT or WITH: {sql:?}"
        )));
    }
    if t.contains(';') {
        return Err(IceAgeError::Plugin(
            "data query must be a single statement".into(),
        ));
    }
    for banned in [
        " INSERT ",
        " UPDATE ",
        " DELETE ",
        " MERGE ",
        " DROP ",
        " ALTER ",
        " CREATE ",
        " TRUNCATE ",
        " CALL ",
    ] {
        if format!(" {upper} ").contains(banned) {
            return Err(IceAgeError::Plugin(format!(
                "data query may only read (found{banned}keyword)"
            )));
        }
    }
    Ok(())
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
        if let Some(v) = m.api_version {
            if v > PLUGIN_API_VERSION {
                return Err(IceAgeError::Plugin(format!(
                    "plugin {:?} needs plugin api_version {v}; this IceAge supports up to {PLUGIN_API_VERSION}",
                    m.id
                )));
            }
        }
        Ok(m)
    }

    pub fn load_dir(dir: &Path) -> Result<(Self, PathBuf)> {
        let (path, is_json) = find_manifest_file(dir).ok_or_else(|| {
            IceAgeError::Plugin(format!(
                "no iceage-plugin.yaml / .yml / .json in {}",
                dir.display()
            ))
        })?;
        let raw = std::fs::read_to_string(&path)?;
        Ok((Self::parse_str(&raw, is_json)?, path))
    }

    pub fn api_version(&self) -> u32 {
        self.api_version.unwrap_or(0)
    }

    pub fn effective_permissions(&self) -> PluginPermissions {
        self.permissions.clone().unwrap_or_default()
    }

    /// Strict checks for `api_version: 1` manifests. Installation and `iceage plugins test`
    /// require these to pass; legacy local discovery does not.
    pub fn validate_v1(&self) -> Result<()> {
        let mut problems = Vec::new();
        if self.api_version != Some(PLUGIN_API_VERSION) {
            problems.push(format!(
                "api_version must be {PLUGIN_API_VERSION} (got {:?})",
                self.api_version
            ));
        }
        if !is_valid_plugin_id(&self.id) {
            problems.push(format!(
                "id {:?} must be 1-64 chars of a-z, 0-9, '-', '_' or '.'",
                self.id
            ));
        }
        if !is_semver_like(&self.version) {
            problems.push(format!(
                "version {:?} must look like MAJOR.MINOR.PATCH",
                self.version
            ));
        }
        if self.actions.is_empty() {
            problems.push("declare at least one action".into());
        }
        if !self.actions.iter().any(|a| a.name == "health_check") {
            problems.push("declare a 'health_check' action".into());
        }
        let mut seen = BTreeSet::new();
        for a in &self.actions {
            if !seen.insert(a.name.clone()) {
                problems.push(format!("action {:?} declared twice", a.name));
            }
            if !a.inputs_schema.is_null() && !a.inputs_schema.is_object() {
                problems.push(format!(
                    "action {:?} inputs_schema must be a mapping of field -> type",
                    a.name
                ));
            }
        }
        let perms = self.effective_permissions();
        for h in &perms.hooks {
            if !known_hook_points().contains(&h.as_str()) {
                problems.push(format!(
                    "permissions.hooks entry {h:?} is not a hook point ({:?})",
                    known_hook_points()
                ));
            }
        }
        for s in &perms.secrets {
            if !is_valid_secret_name(s) {
                problems.push(format!(
                    "permissions.secrets entry {s:?} must be UPPER_SNAKE_CASE"
                ));
            }
        }
        for n in &perms.network {
            if !is_valid_network_entry(n) {
                problems.push(format!(
                    "permissions.network entry {n:?} must be host, host:port, *.domain or secret:NAME (no scheme or path)"
                ));
            }
            if let Some(name) = n.strip_prefix("secret:") {
                if !perms.secrets.iter().any(|s| s == name) {
                    problems.push(format!(
                        "permissions.network entry {n:?} names a secret not listed under permissions.secrets"
                    ));
                }
            }
        }
        for d in &self.data {
            if !is_valid_data_name(&d.name) {
                problems.push(format!("data input name {:?} must be snake_case", d.name));
            }
            if let Err(e) = validate_data_sql(&d.sql) {
                problems.push(format!("data input {:?}: {e}", d.name));
            }
        }
        if let Some(p) = &self.publisher {
            if let Some(k) = &p.key {
                if iceage_core::keyring::validate_pubkey_hex(k).is_err() {
                    problems.push("publisher.key must be a 64-hex-char Ed25519 public key".into());
                }
            }
        }
        match self.parsed_kind() {
            Ok(PluginKind::Wasi) => {
                if !perms.network.is_empty() {
                    problems.push(
                        "wasi plugins cannot request network access (the WASI runtime has none)"
                            .into(),
                    );
                }
                if !self.entrypoint.ends_with(".wasm") {
                    problems.push("wasi entrypoint must be a .wasm file".into());
                }
            }
            Ok(PluginKind::Http) => {
                if perms.network.is_empty() {
                    problems.push(
                        "http plugins must list the hosts they call under permissions.network"
                            .into(),
                    );
                }
                if !self.entrypoint.contains("${secret:") {
                    match url::Url::parse(self.entrypoint.trim()) {
                        Ok(u) => {
                            let host = u.host_str().unwrap_or("");
                            if !perms.allows_host(host, u.port_or_known_default()) {
                                problems.push(format!(
                                    "entrypoint host {host:?} is not listed in permissions.network"
                                ));
                            }
                        }
                        Err(e) => problems.push(format!("entrypoint is not a URL: {e}")),
                    }
                }
                let mut used = Vec::new();
                plugin_template::referenced_secrets(
                    &serde_json::Value::String(self.entrypoint.clone()),
                    &mut used,
                );
                if let Some(h) = &self.http {
                    plugin_template::referenced_secrets(&serde_json::to_value(h)?, &mut used);
                    if h.protocol == HttpProtocol::Webhook
                        && h.body.is_none()
                        && h.action_bodies.is_empty()
                    {
                        problems
                            .push("webhook plugins need http.body or http.action_bodies".into());
                    }
                }
                for name in used {
                    if !perms.secrets.contains(&name) {
                        problems.push(format!(
                            "template uses ${{secret:{name}}} but permissions.secrets does not declare it"
                        ));
                    }
                }
            }
            Ok(PluginKind::CliJsonRpc) => {}
            Err(e) => problems.push(e.to_string()),
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(IceAgeError::Plugin(format!(
                "manifest {:?} is not valid for api_version 1:\n  - {}",
                self.id,
                problems.join("\n  - ")
            )))
        }
    }

    pub fn parsed_kind(&self) -> Result<PluginKind> {
        parse_plugin_kind(&self.kind)
    }

    pub fn canonical_kind_str(&self) -> Result<&'static str> {
        Ok(kind_to_db_str(&self.parsed_kind()?))
    }
}

pub fn is_semver_like(v: &str) -> bool {
    let core = v.trim().trim_start_matches('v');
    let core = core.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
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

/// Config key under `plugins.config_json` holding the [`PluginPin`] of an installed plugin.
pub const PIN_CONFIG_KEY: &str = "install";

/// Env var prefix the IceAge host reads plugin secrets from: secret `SLACK_WEBHOOK_URL` is
/// `ICEAGE_SECRET_SLACK_WEBHOOK_URL`.
pub const SECRET_ENV_PREFIX: &str = "ICEAGE_SECRET_";

/// `ICEAGE_PLUGIN_SANDBOX=docker` runs `cli_jsonrpc` plugins with `.py`/`.sh` entrypoints in the
/// same locked-down container the polyglot runner uses.
pub const PLUGIN_SANDBOX_ENV: &str = "ICEAGE_PLUGIN_SANDBOX";

pub fn pin_from_config(config: &serde_json::Value) -> Option<PluginPin> {
    config
        .get(PIN_CONFIG_KEY)
        .and_then(|v| serde_json::from_value(v.clone()).ok())
}

/// Raw result of one plugin call, before it is parsed into a [`PluginActionResponse`].
#[derive(Debug, Clone)]
pub struct RawPluginOutcome {
    /// A JSON-RPC 2.0 response line. Webhook calls are wrapped into one by the host.
    pub jsonrpc_line: String,
    /// For webhook calls: the rendered request body that was sent (secrets redacted).
    pub sent_body: Option<serde_json::Value>,
}

#[derive(Clone)]
pub struct PluginRegistry {
    db: Arc<StateDb>,
    search_dirs: Vec<PathBuf>,
    http: Client,
    timeout_secs: u64,
    secret_overrides: Arc<BTreeMap<String, String>>,
    extra_allowed_hosts: Vec<String>,
}

fn build_plugin_http_client(timeout_secs: u64) -> Client {
    // No redirects: a 3xx must not carry a request to a host the plugin did not declare.
    Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("reqwest client")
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
            http: build_plugin_http_client(DEFAULT_PLUGIN_TIMEOUT_SECS),
            timeout_secs: DEFAULT_PLUGIN_TIMEOUT_SECS,
            secret_overrides: Arc::new(BTreeMap::new()),
            extra_allowed_hosts: Vec::new(),
        }
    }

    pub fn with_search_dirs(mut self, dirs: Vec<PathBuf>) -> Self {
        self.search_dirs = dirs;
        self
    }

    pub fn with_timeout_secs(mut self, secs: u64) -> Self {
        self.timeout_secs = secs.max(1);
        self.http = build_plugin_http_client(self.timeout_secs);
        self
    }

    /// Secret values used instead of `ICEAGE_SECRET_*` env vars (conformance runs and tests).
    pub fn with_secret_overrides(mut self, secrets: BTreeMap<String, String>) -> Self {
        self.secret_overrides = Arc::new(secrets);
        self
    }

    /// Hosts allowed in addition to the plugin's declared network list (conformance capture
    /// servers only; never set on a serving instance).
    pub fn with_extra_allowed_hosts(mut self, hosts: Vec<String>) -> Self {
        self.extra_allowed_hosts = hosts;
        self
    }

    pub fn db(&self) -> &Arc<StateDb> {
        &self.db
    }

    /// Scan `dirs`, configured `search_dirs`, `./plugins`, and `ICEAGE_PLUGINS_DIR` for
    /// `*/iceage-plugin.{yaml,yml,json}` manifests and upsert them into SQLite `plugins`.
    /// Installed (pinned) plugins are never replaced by a discovered directory with the same id.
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
                        validate_http_entrypoint(&manifest.entrypoint)?;
                    }
                }

                let prev = existing.get(&manifest.id);
                if prev.map(|p| p.config_json.get(PIN_CONFIG_KEY).is_some()) == Some(true) {
                    tracing::warn!(
                        plugin = %manifest.id,
                        dir = %plugin_dir.display(),
                        "skipping discovered plugin: an installed (pinned) plugin has the same id"
                    );
                    continue;
                }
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
        let mut rec = self.get_record(id)?;
        rec.enabled = enabled;
        self.db.upsert_plugin(&rec)?;
        self.record_to_info(&rec)
    }

    pub fn get_record(&self, id: &str) -> Result<PluginRecord> {
        self.db
            .list_plugins()?
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| IceAgeError::NotFound(format!("plugin {id:?} not found")))
    }

    pub fn get_plugin(&self, id: &str) -> Result<PluginInfo> {
        let rec = self.get_record(id)?;
        self.record_to_info(&rec)
    }

    pub fn list_plugins_sync(&self) -> Result<Vec<PluginInfo>> {
        let recs = self.db.list_plugins()?;
        recs.iter().map(|r| self.record_to_info(r)).collect()
    }

    fn load_manifest(rec: &PluginRecord) -> Option<PluginManifest> {
        let mpath = Path::new(&rec.manifest_path);
        if rec.manifest_path.is_empty() || !mpath.is_file() {
            return None;
        }
        let raw = std::fs::read_to_string(mpath).ok()?;
        let is_json = mpath
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("json"))
            .unwrap_or(false);
        PluginManifest::parse_str(&raw, is_json).ok()
    }

    fn record_to_info(&self, rec: &PluginRecord) -> Result<PluginInfo> {
        let kind = parse_plugin_kind(&rec.kind)?;
        let pin = pin_from_config(&rec.config_json);
        if let Some(manifest) = Self::load_manifest(rec) {
            // An installed plugin runs with the permissions the operator approved, not whatever
            // the manifest on disk says now.
            let permissions = pin
                .as_ref()
                .map(|p| p.permissions.clone())
                .unwrap_or_else(|| manifest.effective_permissions());
            return Ok(PluginInfo {
                id: rec.id.clone(),
                name: manifest.name.clone(),
                version: manifest.version.clone(),
                kind,
                description: manifest.description.clone(),
                entrypoint: manifest.entrypoint.clone(),
                capabilities: manifest.capabilities.clone(),
                actions: manifest.actions.clone(),
                enabled: rec.enabled,
                api_version: manifest.api_version(),
                permissions,
                data_inputs: manifest.data.clone(),
                pin,
            });
        }

        let capabilities: Vec<PluginCapability> =
            serde_json::from_value(rec.capabilities_json.clone()).unwrap_or_default();
        let get_str = |k: &str| {
            rec.config_json
                .get(k)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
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
            description: get_str("description"),
            entrypoint: get_str("entrypoint"),
            capabilities,
            actions,
            enabled: rec.enabled,
            api_version: 0,
            permissions: pin
                .as_ref()
                .map(|p| p.permissions.clone())
                .unwrap_or_default(),
            data_inputs: Vec::new(),
            pin,
        })
    }

    /// Values of the secrets `info` may use: declared-and-approved names only, read from the
    /// overrides map or `ICEAGE_SECRET_<NAME>`. Unset secrets are simply absent.
    pub fn resolve_secrets(&self, info: &PluginInfo) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for name in &info.permissions.secrets {
            if let Some(v) = self.secret_overrides.get(name) {
                out.insert(name.clone(), v.clone());
            } else if let Ok(v) = std::env::var(format!("{SECRET_ENV_PREFIX}{name}")) {
                if !v.is_empty() {
                    out.insert(name.clone(), v);
                }
            }
        }
        out
    }

    /// Network entries with `secret:NAME` replaced by the host[:port] of the URL in that secret,
    /// plus any extra hosts this registry was built with.
    fn effective_network(
        &self,
        info: &PluginInfo,
        secrets: &BTreeMap<String, String>,
    ) -> Vec<String> {
        let mut out = Vec::new();
        for entry in &info.permissions.network {
            if let Some(name) = entry.strip_prefix("secret:") {
                if let Some(u) = secrets.get(name).and_then(|v| url::Url::parse(v).ok()) {
                    if let Some(h) = u.host_str() {
                        out.push(match u.port_or_known_default() {
                            Some(p) => format!("{h}:{p}"),
                            None => h.to_string(),
                        });
                    }
                }
            } else {
                out.push(entry.clone());
            }
        }
        out.extend(self.extra_allowed_hosts.iter().cloned());
        out
    }

    fn host_allowed(
        &self,
        info: &PluginInfo,
        url: &url::Url,
        secrets: &BTreeMap<String, String>,
    ) -> bool {
        let perms = PluginPermissions {
            network: self.effective_network(info, secrets),
            ..Default::default()
        };
        perms.allows_host(url.host_str().unwrap_or(""), url.port_or_known_default())
    }

    fn plugin_dir(rec: &PluginRecord, info: &PluginInfo) -> Result<PathBuf> {
        Path::new(&rec.manifest_path)
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| {
                IceAgeError::Plugin(format!(
                    "plugin {:?} has invalid manifest_path {:?}",
                    info.id, rec.manifest_path
                ))
            })
    }

    async fn execute_cli_jsonrpc(
        &self,
        rec: &PluginRecord,
        info: &PluginInfo,
        rpc_line: &str,
        secrets: &BTreeMap<String, String>,
    ) -> Result<String> {
        let plugin_dir = Self::plugin_dir(rec, info)?;
        let entry_path = safe_join_within(&plugin_dir, &info.entrypoint)?;
        if !entry_path.is_file() {
            return Err(IceAgeError::Plugin(format!(
                "plugin {:?} entrypoint not found: {}",
                info.id,
                entry_path.display()
            )));
        }

        let sandbox = std::env::var(PLUGIN_SANDBOX_ENV)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let mut cmd = if sandbox == "docker" {
            let args = docker_plugin_args(&plugin_dir, &info.entrypoint, info, secrets)?;
            let mut c = Command::new("docker");
            c.args(&args);
            c.env_clear();
            for key in ["PATH", "SYSTEMROOT", "USERPROFILE", "HOME", "DOCKER_HOST"] {
                if let Ok(val) = std::env::var(key) {
                    c.env(key, val);
                }
            }
            // `docker run -e NAME` (no value) copies NAME from this process's environment, so
            // secret values reach the container without appearing in the argument list.
            for (k, v) in secrets {
                c.env(k, v);
            }
            c
        } else {
            let (program, args) = resolve_cli_invocation(&entry_path)?;
            let mut c = Command::new(&program);
            c.args(&args)
                .arg("--iceage-plugin")
                .current_dir(&plugin_dir)
                .env_clear();

            // Strictly non-secret OS runtime vars; nothing else from the IceAge process leaks in.
            for key in ["PATH", "LANG", "LC_ALL", "HOME", "TMPDIR", "TEMP", "TMP"] {
                if let Ok(val) = std::env::var(key) {
                    c.env(key, val);
                }
            }
            #[cfg(windows)]
            for key in ["SYSTEMROOT", "COMSPEC", "USERPROFILE", "PATHEXT"] {
                if let Ok(val) = std::env::var(key) {
                    c.env(key, val);
                }
            }
            c.env("PYTHONUTF8", "1");
            c.env("PYTHONIOENCODING", "utf-8");
            c.env("PYTHONNOUSERSITE", "1");
            c.env("ICEAGE_PLUGIN_ID", &info.id);
            // Declared-and-approved secrets only.
            for (k, v) in secrets {
                c.env(k, v);
            }
            // Operator-set plugin config env (`config_json.env`), as before.
            if let Some(env_map) = rec.config_json.get("env").and_then(|v| v.as_object()) {
                for (k, v) in env_map {
                    if let Some(val) = v.as_str() {
                        c.env(k, val);
                    }
                }
            }
            c
        };
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|e| {
            IceAgeError::Plugin(format!("failed to spawn plugin '{}': {e}", info.id))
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
        let stderr_tail = redact_values(
            &tail_redacted(&String::from_utf8_lossy(&output.stderr), 800),
            secrets,
        );

        if let Some(line) = stdout_str.lines().map(str::trim).find(|l| !l.is_empty()) {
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

    /// Resolve the request URL (rendering `${secret:..}`) and enforce the network allowlist.
    fn resolve_http_url(
        &self,
        info: &PluginInfo,
        secrets: &BTreeMap<String, String>,
    ) -> Result<url::Url> {
        let scope = plugin_template::SecretScope { values: secrets };
        let rendered =
            plugin_template::render_text(info.entrypoint.trim(), &serde_json::json!({}), &scope)?;
        validate_http_url(&rendered).map_err(|_| {
            IceAgeError::Plugin(format!(
                "HTTP plugin '{}' URL must start with http:// or https:// (after secrets are applied)",
                info.id
            ))
        })?;
        let url = url::Url::parse(&rendered).map_err(|e| {
            IceAgeError::Plugin(format!("HTTP plugin '{}' has an invalid URL: {e}", info.id))
        })?;
        if info.api_version >= 1 && !self.host_allowed(info, &url, secrets) {
            return Err(IceAgeError::Security(format!(
                "HTTP plugin '{}' may not call host {:?}: it is not in permissions.network ({})",
                info.id,
                url.host_str().unwrap_or(""),
                info.permissions.network.join(", ")
            )));
        }
        Ok(url)
    }

    async fn execute_http_jsonrpc(
        &self,
        rec: &PluginRecord,
        info: &PluginInfo,
        spec: Option<&HttpSpec>,
        rpc_line: &str,
        secrets: &BTreeMap<String, String>,
    ) -> Result<String> {
        let url = self.resolve_http_url(info, secrets)?;
        let scope = plugin_template::SecretScope { values: secrets };
        let mut builder = self
            .http
            .post(url.clone())
            .header("Content-Type", "application/json")
            .body(rpc_line.to_string());
        if let Some(spec) = spec {
            for (k, v) in &spec.headers {
                let val = plugin_template::render_text(v, &serde_json::json!({}), &scope)?;
                builder = builder.header(k, val);
            }
        }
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
            IceAgeError::Plugin(redact_values(
                &redact_secrets(&format!("HTTP plugin '{}' request failed: {e}", info.id)),
                secrets,
            ))
        })?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(IceAgeError::Plugin(redact_values(
                &redact_secrets(&format!(
                    "HTTP plugin '{}' returned HTTP {}: {}",
                    info.id,
                    status.as_u16(),
                    body.chars().take(400).collect::<String>()
                )),
                secrets,
            )));
        }
        Ok(body)
    }

    async fn execute_http_webhook(
        &self,
        info: &PluginInfo,
        spec: &HttpSpec,
        req: &PluginActionRequest,
        rpc_id: &str,
        secrets: &BTreeMap<String, String>,
    ) -> Result<RawPluginOutcome> {
        let url = self.resolve_http_url(info, secrets)?;
        let host = url.host_str().unwrap_or("").to_string();
        let body_tpl = spec
            .action_bodies
            .get(&req.action)
            .or(if req.action == "health_check" {
                None
            } else {
                spec.body.as_ref()
            });

        let Some(body_tpl) = body_tpl else {
            // health_check without its own body: check configuration locally, send nothing.
            let line = serde_json::json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": {
                    "status": "passed",
                    "logs": [format!("webhook target {host} is allowed and all secrets resolved; nothing sent")],
                    "artifacts": {"host": host},
                    "checks": [{"name": "webhook_config", "ok": true, "detail": format!("host {host}")}],
                }
            });
            return Ok(RawPluginOutcome {
                jsonrpc_line: line.to_string(),
                sent_body: None,
            });
        };

        let vars = webhook_template_vars(info, req);
        let scope = plugin_template::SecretScope { values: secrets };
        let body = plugin_template::render(body_tpl, &vars, &scope)?;
        let method = spec
            .method
            .as_deref()
            .unwrap_or("POST")
            .to_ascii_uppercase();
        let method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|_| IceAgeError::Plugin(format!("invalid HTTP method {method:?}")))?;
        let mut builder = self
            .http
            .request(method.clone(), url.clone())
            .header("Content-Type", "application/json")
            .json(&body);
        for (k, v) in &spec.headers {
            builder = builder.header(k, plugin_template::render_text(v, &vars, &scope)?);
        }
        let resp = builder.send().await.map_err(|e| {
            IceAgeError::Plugin(redact_values(
                &format!("webhook plugin '{}' request to {host} failed: {e}", info.id),
                secrets,
            ))
        })?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let excerpt = redact_values(
            &redact_secrets(&text.chars().take(400).collect::<String>()),
            secrets,
        );
        let ok = status.is_success();
        let sent_body: serde_json::Value =
            serde_json::from_str(&redact_values(&body.to_string(), secrets))
                .unwrap_or(serde_json::Value::Null);
        let line = serde_json::json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "result": {
                "status": if ok { "passed" } else { "failed" },
                "logs": [format!("{method} {host} -> HTTP {}", status.as_u16())],
                "artifacts": {"host": host, "http_status": status.as_u16(), "response_excerpt": excerpt},
                "checks": [{"name": "webhook_delivery", "ok": ok, "detail": format!("HTTP {}", status.as_u16())}],
            }
        });
        Ok(RawPluginOutcome {
            jsonrpc_line: line.to_string(),
            sent_body: Some(sent_body),
        })
    }

    async fn execute_wasi(
        &self,
        rec: &PluginRecord,
        info: &PluginInfo,
        rpc_line: &str,
        secrets: &BTreeMap<String, String>,
        inputs_dir: Option<PathBuf>,
    ) -> Result<String> {
        let plugin_dir = Self::plugin_dir(rec, info)?;
        let entry_path = safe_join_within(&plugin_dir, &info.entrypoint)?;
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
        let env: Vec<(String, String)> = secrets
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .chain(std::iter::once((
                "ICEAGE_PLUGIN_ID".to_string(),
                info.id.clone(),
            )))
            .collect();

        let handle = std::thread::spawn(move || {
            run_wasi_plugin(
                &plugin_id,
                &wasm_bytes,
                &input_line,
                &env,
                inputs_dir.as_deref(),
            )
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

        Ok(redact_values(&res, secrets))
    }

    /// Run one action and return the raw JSON-RPC response line (used by `execute_action` and
    /// by the conformance runner, which checks the raw shape strictly).
    pub async fn execute_raw(&self, req: &PluginActionRequest) -> Result<RawPluginOutcome> {
        let rec = self.get_record(&req.plugin_id)?;
        let info = self.record_to_info(&rec)?;
        let manifest = Self::load_manifest(&rec);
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
        // Lifecycle permission: a v1 plugin runs at a hook point only if it declared that point.
        if info.api_version >= 1 {
            if let Some(point) = req.context.get("hook_point").filter(|p| !p.is_empty()) {
                if !info.permissions.hooks.iter().any(|h| h == point) {
                    return Err(IceAgeError::Security(format!(
                        "plugin '{}' is not permitted to run at hook point {point:?} (declared hooks: {})",
                        info.id,
                        if info.permissions.hooks.is_empty() {
                            "none".to_string()
                        } else {
                            info.permissions.hooks.join(", ")
                        }
                    )));
                }
            }
        }
        // Installed plugins: the stored tree must still match the pinned digest.
        if let Some(pin) = &info.pin {
            let dir = Self::plugin_dir(&rec, &info)?;
            let actual = compute_tree_digest(&dir)?;
            if actual != pin.digest {
                return Err(IceAgeError::Security(format!(
                    "plugin '{}' files changed since install (pinned {}, found {}); reinstall it",
                    info.id, pin.digest, actual
                )));
            }
        }

        let secrets = self.resolve_secrets(&info);
        let mut inputs = req.inputs.clone();
        let mut inputs_tmp: Option<tempfile::TempDir> = None;
        if info.kind == PluginKind::Wasi
            && info.permissions.filesystem == FilesystemPermission::ReadOnlyInputs
        {
            let tmp = tempfile::TempDir::new()?;
            materialize_data_inputs(&mut inputs, tmp.path())?;
            inputs_tmp = Some(tmp);
        }

        let rpc_id = Uuid::new_v4().to_string();
        let rpc_req = JsonRpcRequest {
            jsonrpc: "2.0",
            id: &rpc_id,
            method: "execute_action",
            params: JsonRpcExecuteParams {
                action: &req.action,
                inputs: &inputs,
                context: &req.context,
            },
        };
        let rpc_line = serde_json::to_string(&rpc_req)?;

        let http_spec = manifest.as_ref().and_then(|m| m.http.clone());
        let outcome = match info.kind {
            PluginKind::CliJsonRpc => RawPluginOutcome {
                jsonrpc_line: self
                    .execute_cli_jsonrpc(&rec, &info, &rpc_line, &secrets)
                    .await?,
                sent_body: None,
            },
            PluginKind::Http => match http_spec.as_ref().map(|s| &s.protocol) {
                Some(HttpProtocol::Webhook) => {
                    let spec = http_spec.as_ref().expect("webhook spec");
                    self.execute_http_webhook(&info, spec, req, &rpc_id, &secrets)
                        .await?
                }
                _ => RawPluginOutcome {
                    jsonrpc_line: self
                        .execute_http_jsonrpc(&rec, &info, http_spec.as_ref(), &rpc_line, &secrets)
                        .await?,
                    sent_body: None,
                },
            },
            PluginKind::Wasi => RawPluginOutcome {
                jsonrpc_line: self
                    .execute_wasi(
                        &rec,
                        &info,
                        &rpc_line,
                        &secrets,
                        inputs_tmp.as_ref().map(|t| t.path().to_path_buf()),
                    )
                    .await?,
                sent_body: None,
            },
        };
        drop(inputs_tmp);
        Ok(RawPluginOutcome {
            jsonrpc_line: redact_values(&outcome.jsonrpc_line, &secrets),
            sent_body: outcome.sent_body,
        })
    }
}

#[async_trait]
impl PluginExecutor for PluginRegistry {
    async fn list_plugins(&self) -> Result<Vec<PluginInfo>> {
        self.list_plugins_sync()
    }

    async fn execute_action(&self, req: PluginActionRequest) -> Result<PluginActionResponse> {
        let raw = self.execute_raw(&req).await?;
        parse_jsonrpc_action_response(&req.plugin_id, &raw.jsonrpc_line)
    }
}

/// Refuse to attach a v1 plugin at a lifecycle point it did not declare under
/// `permissions.hooks`. Unknown plugins pass (they may be restored later); execution re-checks.
pub fn check_plugin_hook_permission(
    registry: &PluginRegistry,
    point: &str,
    command_or_ref: &str,
) -> Result<()> {
    let (id, action, _) = iceage_cicd::hooks::parse_plugin_hook_ref(command_or_ref)?;
    let Ok(info) = registry.get_plugin(&id) else {
        return Ok(());
    };
    if !info.actions.is_empty() && !info.actions.iter().any(|a| a.name == action) {
        return Err(IceAgeError::InvalidInput(format!(
            "plugin {id:?} has no action {action:?}"
        )));
    }
    if info.api_version >= 1 && !info.permissions.hooks.iter().any(|h| h == point) {
        return Err(IceAgeError::Security(format!(
            "plugin {id:?} did not request the {point:?} hook (it may run at: {})",
            if info.permissions.hooks.is_empty() {
                "no hook points".to_string()
            } else {
                info.permissions.hooks.join(", ")
            }
        )));
    }
    Ok(())
}

/// Variables available to webhook templates.
pub fn webhook_template_vars(info: &PluginInfo, req: &PluginActionRequest) -> serde_json::Value {
    let targets: Vec<String> = req
        .context
        .get("targets")
        .map(|t| {
            t.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    serde_json::json!({
        "action": req.action,
        "inputs": req.inputs,
        "context": req.context,
        "targets": targets,
        "event": req.context.get("event").cloned().unwrap_or_default(),
        "now": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "run_id": Uuid::new_v4().to_string(),
        "plugin": {"id": info.id, "version": info.version},
        "iceage": {"version": env!("CARGO_PKG_VERSION")},
    })
}

/// Replace every secret value in `text` with `***`.
pub fn redact_values(text: &str, secrets: &BTreeMap<String, String>) -> String {
    let mut out = text.to_string();
    for v in secrets.values() {
        if v.len() >= 4 {
            out = out.replace(v.as_str(), "***");
        }
    }
    out
}

/// Move `inputs.data.<name>` row arrays into `<dir>/<name>.jsonl` (preopened read-only as
/// `/inputs` for WASI) and leave `{"path", "rows", "format"}` in their place.
pub fn materialize_data_inputs(inputs: &mut serde_json::Value, dir: &Path) -> Result<()> {
    let Some(data) = inputs.get_mut("data").and_then(|d| d.as_object_mut()) else {
        return Ok(());
    };
    for (name, val) in data.iter_mut() {
        if !is_valid_data_name(name) {
            return Err(IceAgeError::Plugin(format!(
                "invalid data input name {name:?}"
            )));
        }
        let Some(rows) = val.as_array() else { continue };
        let mut buf = String::new();
        for r in rows {
            buf.push_str(&serde_json::to_string(r)?);
            buf.push('\n');
        }
        std::fs::write(dir.join(format!("{name}.jsonl")), buf)?;
        *val = serde_json::json!({
            "path": format!("/inputs/{name}.jsonl"),
            "rows": rows.len(),
            "format": "jsonl",
        });
    }
    Ok(())
}

/// `docker run` arguments for a sandboxed `cli_jsonrpc` plugin: read-only plugin mount, no
/// capabilities, no network unless the plugin declared hosts (Docker cannot restrict by host,
/// so a declared host means the default bridge network).
pub fn docker_plugin_args(
    plugin_dir: &Path,
    entrypoint: &str,
    info: &PluginInfo,
    secrets: &BTreeMap<String, String>,
) -> Result<Vec<String>> {
    let entry = entrypoint.trim_start_matches("./").replace('\\', "/");
    let (image, bin): (String, Vec<&str>) = if entry.ends_with(".py") {
        (
            std::env::var("ICEAGE_PYTHON_IMAGE").unwrap_or_else(|_| "python:3.12-slim".into()),
            vec!["python", "-I"],
        )
    } else if entry.ends_with(".sh") {
        (
            std::env::var("ICEAGE_BASH_IMAGE").unwrap_or_else(|_| "debian:bookworm-slim".into()),
            vec!["bash"],
        )
    } else {
        return Err(IceAgeError::SandboxUnavailable(format!(
            "plugin '{}': the docker sandbox runs .py and .sh entrypoints only (got {entrypoint:?})",
            info.id
        )));
    };
    let network = if info.permissions.network.is_empty() {
        "--network=none"
    } else {
        "--network=bridge"
    };
    let mut args: Vec<String> = [
        "run",
        "--rm",
        "-i",
        network,
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--memory=512m",
        "--cpus=1",
        "--pids-limit=64",
        "--tmpfs",
        "/tmp:rw,noexec,nosuid,size=64m",
        "-w",
        "/plugin",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.push("-v".into());
    args.push(format!("{}:/plugin:ro", plugin_dir.display()));
    args.push("-e".into());
    args.push(format!("ICEAGE_PLUGIN_ID={}", info.id));
    for k in secrets.keys() {
        // `-e NAME` copies the value from the docker CLI's environment, so it never appears in argv.
        args.push("-e".into());
        args.push(k.clone());
    }
    args.push(image);
    args.extend(bin.iter().map(|s| s.to_string()));
    args.push(format!("/plugin/{entry}"));
    args.push("--iceage-plugin".into());
    Ok(args)
}

/// File name of the detached package signature. It is excluded from the digest it signs.
pub const SIGNATURE_FILE: &str = "iceage-plugin.sig";

/// Deterministic digest of a plugin package tree: SHA-256 over lines of
/// `<sha256 of file>  <relative/path>\n`, sorted by path, skipping `.git/` and the signature file.
/// Symlinks are refused. Returns `sha256:<hex>`.
pub fn compute_tree_digest(root: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut files = Vec::new();
    collect_files(root, root, &mut files)?;
    files.sort();
    let mut outer = Sha256::new();
    for rel in files {
        let bytes = std::fs::read(root.join(&rel))?;
        let h = hex::encode(Sha256::digest(&bytes));
        outer.update(format!("{h}  {rel}\n").as_bytes());
    }
    Ok(format!("sha256:{}", hex::encode(outer.finalize())))
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if ft.is_symlink() {
            return Err(IceAgeError::Security(format!(
                "plugin package contains a symlink: {}",
                path.display()
            )));
        }
        if ft.is_dir() {
            if name == ".git" {
                continue;
            }
            collect_files(root, &path, out)?;
        } else if ft.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| IceAgeError::Plugin(format!("path outside package: {e}")))?
                .to_string_lossy()
                .replace('\\', "/");
            if rel == SIGNATURE_FILE {
                continue;
            }
            out.push(rel);
        }
    }
    Ok(())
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

    let status = result_val
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("passed")
        .to_string();
    let logs: Vec<String> = result_val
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
    let checks: Vec<PluginCheckResult> = result_val
        .get("checks")
        .and_then(|v| serde_json::from_value::<Vec<PluginCheckResult>>(v.clone()).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|mut c| {
            c.detail = redact_secrets(&c.detail);
            c
        })
        .collect();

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

/// Path of the manifest file in `plugin_dir`, if any.
pub fn find_manifest_path(plugin_dir: &Path) -> Option<PathBuf> {
    find_manifest_file(plugin_dir).map(|(p, _)| p)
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

/// Discovery-time check: a literal URL, or a URL that comes entirely from a secret.
fn validate_http_entrypoint(raw: &str) -> Result<()> {
    if raw.trim().starts_with("${secret:") {
        return Ok(());
    }
    validate_http_url(raw).map(|_| ())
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

struct WasiPluginLimiter;

impl ResourceLimiter for WasiPluginLimiter {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= WASI_MEMORY_LIMIT)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= WASI_TABLE_LIMIT)
    }
}

struct WasiPluginState {
    wasi: WasiP1Ctx,
    limiter: WasiPluginLimiter,
}

fn run_wasi_plugin(
    plugin_id: &str,
    wasm_bytes: &[u8],
    stdin_line: &str,
    env: &[(String, String)],
    inputs_dir: Option<&Path>,
) -> Result<String> {
    let mut config = Config::new();
    config.consume_fuel(true);
    let engine = Engine::new(&config)
        .map_err(|e| IceAgeError::Plugin(format!("WASI plugin engine init failed: {e}")))?;
    let module = Module::new(&engine, wasm_bytes)
        .map_err(|e| IceAgeError::Plugin(format!("WASI plugin compile failed: {e}")))?;

    let stdin_pipe = MemoryInputPipe::new(stdin_line.as_bytes().to_vec());
    let stdout_pipe = MemoryOutputPipe::new(WASI_MAX_STDOUT);
    let stderr_pipe = MemoryOutputPipe::new(WASI_MAX_STDERR);

    // No sockets, no name lookup, no preopens except the read-only `/inputs` directory when the
    // plugin was approved for `filesystem: read_only_inputs`.
    let mut builder = WasiCtxBuilder::new();
    builder
        .stdin(stdin_pipe)
        .stdout(stdout_pipe.clone())
        .stderr(stderr_pipe.clone())
        .allow_ip_name_lookup(false)
        .allow_tcp(false)
        .allow_udp(false)
        .socket_addr_check(|_, _| Box::pin(async { false }));
    for (k, v) in env {
        builder.env(k, v);
    }
    if let Some(dir) = inputs_dir {
        builder
            .preopened_dir(dir, "/inputs", DirPerms::READ, FilePerms::READ)
            .map_err(|e| IceAgeError::Plugin(format!("WASI preopen failed: {e}")))?;
    }
    let wasi = builder.build_p1();

    let mut store = Store::new(
        &engine,
        WasiPluginState {
            wasi,
            limiter: WasiPluginLimiter,
        },
    );
    store
        .set_fuel(WASI_FUEL_LIMIT)
        .map_err(|e| IceAgeError::Plugin(format!("WASI set_fuel failed: {e}")))?;
    store.limiter(|s| &mut s.limiter);

    let mut linker: Linker<WasiPluginState> = Linker::new(&engine);
    add_to_linker_sync(&mut linker, |s: &mut WasiPluginState| &mut s.wasi)
        .map_err(|e| IceAgeError::Plugin(format!("WASI linker failed: {e}")))?;

    let instance = linker
        .instantiate(&mut store, &module)
        .map_err(|e| IceAgeError::Plugin(format!("WASI instantiate failed: {e}")))?;
    let start = instance
        .get_typed_func::<(), ()>(&mut store, "_start")
        .map_err(|e| IceAgeError::Plugin(format!("WASI missing _start: {e}")))?;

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
            return Err(IceAgeError::Plugin(format!(
                "WASI plugin '{plugin_id}' trapped ({trap:?}): {stderr_tail}"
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
}
