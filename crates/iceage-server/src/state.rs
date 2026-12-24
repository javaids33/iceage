use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use chrono::Utc;
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};

use iceage_cicd::alerts::AlertEngine;
use iceage_cicd::channels::ChannelEngine;
use iceage_cicd::hooks::HookEngine;
use iceage_cicd::migrations::MigrationEngine;
use iceage_cicd::workflows::WorkflowEngine;
use iceage_core::bundle::Bundle;
use iceage_core::keyring::{
    public_id, sign_bundle, signing_key_from_hex, KeyStatus, Keyring, TrustedKey,
    VaultTransitSigner,
};
use iceage_core::plugin::PluginInfo;
use iceage_core::rbac::AuthMode;
use iceage_core::{IceAgeError, Result};
use iceage_exec::polyglot::PolyglotConfig;
use iceage_exec::sail::SailClient;
use iceage_ops::plugins::PluginRegistry;
use iceage_storage::db::{CatalogRecord, StateDb};
use iceage_storage::iceberg::IcebergRestClient;
use iceage_storage::postgres::{detect_backend_from_env, DbBackendInfo};
use iceage_storage::routes::StorageRouter;

pub const SCHEDULER_LEASE_NAME: &str = "background-scheduler";
pub const SCHEDULER_LEASE_TTL_SECS: i64 = 45;

const DEFAULT_WORKFLOW_YAML: &str = r#"name: iceage-data-ci
on:
  pull_request: {}
  push:
    branches: [main]
  integration: {}
  manual: {}
jobs:
  validate_and_diff:
    steps:
      - name: Verify Bundle Signature & Keyring
        uses: iceage/verify-signature@v1
      - name: Build on Ephemeral Iceberg Branch
        uses: iceage/build-branch@v1
      - name: Run Manifest Quality Gates
        uses: iceage/quality-gates@v1
      - name: Compute Schema & Row Diff (EXCEPT ALL)
        uses: iceage/diff-branch@v1
      - name: Evaluate Guardrails & Blast Radius
        uses: iceage/evaluate-guardrails@v1
"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthConfig {
    pub mode: AuthMode,
    pub oidc_configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oidc_issuer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oidc_audience: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oidc_jwks_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oidc_client_id: Option<String>,
    pub github_sso_configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_client_id: Option<String>,
    pub bootstrap_admin_token_configured: bool,
    /// Set by `serve` when `dev_header` auth runs on a non-loopback address with
    /// `ICEAGE_ALLOW_INSECURE_DEV_AUTH=1`: anyone who can reach the port can act as anyone.
    #[serde(default)]
    pub dev_auth_network_exposed: bool,
}

impl AuthConfig {
    pub fn from_env() -> Self {
        let non_empty = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        let oidc_issuer = non_empty("ICEAGE_OIDC_ISSUER");
        let oidc_audience = non_empty("ICEAGE_OIDC_AUDIENCE");
        let oidc_jwks_url = non_empty("ICEAGE_OIDC_JWKS_URL");
        let oidc_client_id = non_empty("ICEAGE_OIDC_CLIENT_ID");
        let github_client_id = non_empty("ICEAGE_GITHUB_CLIENT_ID");
        let bootstrap_admin_token_configured = non_empty("ICEAGE_BOOTSTRAP_ADMIN_TOKEN").is_some();

        Self {
            mode: AuthMode::from_env(),
            oidc_configured: oidc_issuer.is_some()
                && (oidc_jwks_url.is_some() || oidc_client_id.is_some()),
            oidc_issuer,
            oidc_audience,
            oidc_jwks_url,
            oidc_client_id,
            github_sso_configured: github_client_id.is_some(),
            github_client_id,
            bootstrap_admin_token_configured,
            dev_auth_network_exposed: false,
        }
    }
}

/// `kv_state` key holding the scheduler pause flag, so a pause survives restarts.
pub const SCHEDULER_PAUSE_KEY: &str = "scheduler:paused";

#[derive(Clone)]
pub struct SchedulerRuntimeState {
    pub holder_id: String,
    pub db_backend: DbBackendInfo,
    paused: Arc<AtomicBool>,
    leader: Arc<AtomicBool>,
    fencing_token: Arc<AtomicI64>,
    last_tick_at: Arc<RwLock<Option<String>>>,
}

impl SchedulerRuntimeState {
    pub fn new() -> Self {
        let holder_id = std::env::var("ICEAGE_INSTANCE_ID")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("iceage-{}", &uuid::Uuid::new_v4().to_string()[..8]));
        Self {
            holder_id,
            db_backend: detect_backend_from_env(),
            paused: Arc::new(AtomicBool::new(false)),
            leader: Arc::new(AtomicBool::new(false)),
            fencing_token: Arc::new(AtomicI64::new(0)),
            last_tick_at: Arc::new(RwLock::new(None)),
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn set_paused(&self, val: bool) {
        self.paused.store(val, Ordering::SeqCst);
    }

    pub fn is_leader(&self) -> bool {
        self.leader.load(Ordering::SeqCst)
    }

    pub fn set_leader(&self, val: bool, fencing_token: i64) {
        self.leader.store(val, Ordering::SeqCst);
        if val {
            self.fencing_token.store(fencing_token, Ordering::SeqCst);
        }
    }

    pub fn fencing_token(&self) -> i64 {
        self.fencing_token.load(Ordering::SeqCst)
    }

    pub fn last_tick_at(&self) -> Option<String> {
        self.last_tick_at.read().ok().and_then(|g| g.clone())
    }

    pub fn record_tick(&self) {
        if let Ok(mut guard) = self.last_tick_at.write() {
            *guard = Some(Utc::now().to_rfc3339());
        }
    }
}

impl Default for SchedulerRuntimeState {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
pub struct AppState {
    pub db: Arc<StateDb>,
    pub plugins: Arc<PluginRegistry>,
    pub alerts: AlertEngine,
    pub hooks: HookEngine,
    pub workflows: WorkflowEngine,
    pub migrations: MigrationEngine,
    pub channels: ChannelEngine,
    pub data_dir: PathBuf,
    pub keys_dir: PathBuf,
    pub polyglot: PolyglotConfig,
    pub auth_config: AuthConfig,
    pub scheduler: SchedulerRuntimeState,
    /// REST clients keyed by catalog connection settings, so the `/v1/config` handshake runs
    /// once per catalog instead of once per API request.
    rest_clients: Arc<Mutex<HashMap<String, IcebergRestClient>>>,
}

impl AppState {
    pub fn init(data_dir: PathBuf, state_db_path: Option<PathBuf>) -> Result<Self> {
        let db_path = state_db_path.unwrap_or_else(|| data_dir.join(".iceage").join("state.db"));
        let iceage_dir = db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| data_dir.join(".iceage"));
        std::fs::create_dir_all(&iceage_dir)?;
        let keys_dir = iceage_dir.join("keys");
        std::fs::create_dir_all(&keys_dir)?;

        let db = Arc::new(StateDb::open(&db_path)?);
        Self::from_db(db, data_dir, keys_dir)
    }

    pub fn from_db(db: Arc<StateDb>, data_dir: PathBuf, keys_dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&keys_dir)?;
        let alerts = AlertEngine::new(db.clone());
        let hooks = HookEngine::new(db.clone());
        let workflows = WorkflowEngine::new(db.clone());
        let migrations = MigrationEngine::new(db.clone());
        let channels = ChannelEngine::new(db.clone());
        let plugins = Arc::new(PluginRegistry::new(db.clone()));
        // Host-subprocess fallback only with an explicit ICEAGE_POLYGLOT_SANDBOX=dev_fallback:
        // a fallback script runs as IceAge itself, next to state.db and the signing keys.
        let polyglot = PolyglotConfig::from_env(false);
        let auth_config = AuthConfig::from_env();
        let scheduler = SchedulerRuntimeState::new();
        // A pause survives restarts: it is stored in `kv_state` and read back here.
        if db
            .get_kv(SCHEDULER_PAUSE_KEY)?
            .and_then(|v| v.get("paused").and_then(|p| p.as_bool()))
            .unwrap_or(false)
        {
            scheduler.set_paused(true);
            tracing::warn!(
                "scheduler is paused (set before this restart); POST /api/scheduler/resume to resume"
            );
        }

        let state = Self {
            db,
            plugins,
            alerts,
            hooks,
            workflows,
            migrations,
            channels,
            data_dir,
            keys_dir,
            polyglot,
            auth_config,
            scheduler,
            rest_clients: Arc::new(Mutex::new(HashMap::new())),
        };

        state.ensure_default_workflow()?;
        if let Err(e) = state.discover_plugins() {
            tracing::warn!("initial plugin discovery warning: {e}");
        }
        Ok(state)
    }

    /// Pause or resume the background scheduler on this process and remember it across restarts.
    pub fn set_scheduler_paused(&self, paused: bool, by: &str) -> Result<()> {
        self.db.put_kv(
            SCHEDULER_PAUSE_KEY,
            &serde_json::json!({
                "paused": paused,
                "by": by,
                "at": chrono::Utc::now().to_rfc3339(),
            }),
        )?;
        self.scheduler.set_paused(paused);
        Ok(())
    }

    pub fn ensure_default_workflow(&self) -> Result<()> {
        let existing = self.workflows.list_workflows()?;
        if existing.is_empty() || !existing.iter().any(|w| w.name == "iceage-data-ci") {
            self.workflows.upsert_workflow_yaml(
                DEFAULT_WORKFLOW_YAML,
                Some(".iceage/workflows/iceage-data-ci.yaml"),
                true,
            )?;
        }
        Ok(())
    }

    pub fn plugin_search_dirs(&self) -> Vec<PathBuf> {
        vec![
            self.data_dir.join("plugins"),
            PathBuf::from("plugins"),
            PathBuf::from("../plugins"),
            PathBuf::from("../../plugins"),
        ]
    }

    pub fn discover_plugins(&self) -> Result<Vec<PluginInfo>> {
        self.plugins.discover_plugins(&self.plugin_search_dirs())
    }

    pub fn repos_dir(&self) -> PathBuf {
        self.data_dir.join(".iceage").join("repos")
    }

    pub fn keyring(&self) -> Result<Keyring> {
        let keys = self.db.list_trusted_keys()?;
        Keyring::new(keys)
    }

    pub fn router(&self) -> Result<StorageRouter> {
        let routes = self.db.list_storage_routes()?;
        Ok(StorageRouter::new(routes))
    }

    pub fn catalog_record(&self, catalog_id: &str) -> Result<CatalogRecord> {
        self.db
            .list_catalogs()?
            .into_iter()
            .find(|c| c.id == catalog_id || c.name == catalog_id)
            .ok_or_else(|| IceAgeError::NotFound(format!("catalog {catalog_id:?} not found")))
    }

    pub fn rest_client(&self, cat: &CatalogRecord) -> IcebergRestClient {
        // Any change to the connection settings gives a new key, so an edited catalog is
        // re-resolved. Clones share the resolved config.
        let key = format!(
            "{}\u{1f}{}\u{1f}{}\u{1f}{}",
            cat.uri, cat.warehouse, cat.auth_type, cat.auth_config_json
        );
        let mut cache = self
            .rest_clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let client = cache
            .entry(key)
            .or_insert_with(|| {
                IcebergRestClient::new(&cat.uri, &cat.auth_type, cat.auth_config_json.clone())
                    .with_warehouse(&cat.warehouse)
            })
            .clone();
        drop(cache);
        // Builds in this catalog read a watched table at its pin, not at `main`.
        match self.db.watch_input_pins(&cat.id) {
            Ok(pins) if !pins.is_empty() => client.with_input_pins(pins),
            _ => client,
        }
    }

    pub fn sail_client(&self, cat: &CatalogRecord) -> Result<Option<SailClient>> {
        match cat.sail_remote.as_deref().map(str::trim) {
            Some(uri) if !uri.is_empty() => Ok(Some(SailClient::connect_lazy(uri)?)),
            _ => Ok(None),
        }
    }

    pub fn save_private_key(&self, key_id: &str, priv_hex: &str) -> Result<()> {
        std::fs::create_dir_all(&self.keys_dir)?;
        let path = self.keys_dir.join(format!("{key_id}.key"));
        std::fs::write(&path, priv_hex.trim().as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn load_signing_key(
        &self,
        key_id_or_pub: Option<&str>,
    ) -> Result<(TrustedKey, SigningKey)> {
        let keys = self.db.list_trusted_keys()?;
        if let Some(requested) = key_id_or_pub.map(str::trim).filter(|s| !s.is_empty()) {
            let entry = keys
                .into_iter()
                .find(|k| k.key_id == requested || k.public_key_hex.eq_ignore_ascii_case(requested))
                .ok_or_else(|| {
                    IceAgeError::NotFound(format!("signing key {requested:?} not found"))
                })?;
            if entry.status != KeyStatus::Active {
                return Err(IceAgeError::Keyring(format!(
                    "signing key '{}' has status {}; must be ACTIVE",
                    entry.key_id,
                    entry.status.as_str()
                )));
            }
            let sk = self.read_private_key_for(&entry)?;
            return Ok((entry, sk));
        }

        for entry in keys.into_iter().filter(|k| k.status == KeyStatus::Active) {
            if let Ok(sk) = self.read_private_key_for(&entry) {
                return Ok((entry, sk));
            }
        }

        Err(IceAgeError::InvalidInput(
            "No ACTIVE Ed25519 signing key with a local private key is available. Generate one in Settings -> Ed25519 Keys or run 'iceage keys generate'.".into(),
        ))
    }

    pub async fn sign_bundle_with_key(
        &self,
        bundle: &Bundle,
        key_id_or_pub: Option<&str>,
    ) -> Result<(TrustedKey, BTreeMap<String, String>)> {
        if let Some(requested) = key_id_or_pub.map(str::trim).filter(|s| !s.is_empty()) {
            let keys = self.db.list_trusted_keys()?;
            if let Some(entry) = keys
                .into_iter()
                .find(|k| k.key_id == requested || k.public_key_hex.eq_ignore_ascii_case(requested))
            {
                if entry.status != KeyStatus::Active {
                    return Err(IceAgeError::Keyring(format!(
                        "signing key '{}' has status {}; must be ACTIVE",
                        entry.key_id,
                        entry.status.as_str()
                    )));
                }
                if entry.provider == "hashicorp_vault" {
                    let signer = VaultTransitSigner::from_trusted_key(&entry)?;
                    let props = signer.sign_bundle(bundle, &entry).await?;
                    return Ok((entry, props));
                }
            }
        }
        let (entry, sk) = self.load_signing_key(key_id_or_pub)?;
        let props = sign_bundle(bundle, &sk)?;
        Ok((entry, props))
    }

    fn read_private_key_for(&self, entry: &TrustedKey) -> Result<SigningKey> {
        let path = self.keys_dir.join(format!("{}.key", entry.key_id));
        if path.is_file() {
            let raw = std::fs::read_to_string(&path)?;
            let sk = signing_key_from_hex(raw.trim())?;
            if public_id(&sk) != entry.public_key_hex {
                return Err(IceAgeError::Keyring(format!(
                    "private key file for '{}' does not match stored public key",
                    entry.key_id
                )));
            }
            return Ok(sk);
        }
        if let Ok(env_hex) = std::env::var("ICEAGE_SIGNING_KEY") {
            if !env_hex.trim().is_empty() {
                let sk = signing_key_from_hex(env_hex.trim())?;
                if public_id(&sk) == entry.public_key_hex {
                    return Ok(sk);
                }
            }
        }
        Err(IceAgeError::Keyring(format!(
            "private key for '{}' is not stored locally (import-only or missing key file)",
            entry.key_id
        )))
    }
}

#[cfg(test)]
mod dev_fallback_tests {
    use super::*;

    /// The server must not run exec scripts as its own subprocess unless the operator opts in
    /// with ICEAGE_POLYGLOT_SANDBOX=dev_fallback.
    #[test]
    fn server_does_not_enable_dev_fallback_by_itself() {
        if std::env::var("ICEAGE_POLYGLOT_SANDBOX").is_ok()
            || std::env::var("ICEAGE_POLYGLOT_FALLBACK").is_ok()
        {
            eprintln!("ICEAGE_POLYGLOT_SANDBOX is set in this environment; skipping");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let state = AppState::init(tmp.path().to_path_buf(), None).unwrap();
        assert!(!state.polyglot.allow_dev_fallback);
        assert!(!state.polyglot.force_dev_fallback);
    }
}
