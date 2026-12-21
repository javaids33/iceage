use std::path::{Path, PathBuf};
use std::sync::Arc;

use ed25519_dalek::SigningKey;

use iceage_cicd::alerts::AlertEngine;
use iceage_cicd::hooks::HookEngine;
use iceage_cicd::migrations::MigrationEngine;
use iceage_cicd::workflows::WorkflowEngine;
use iceage_core::keyring::{public_id, signing_key_from_hex, KeyStatus, Keyring, TrustedKey};
use iceage_core::plugin::PluginInfo;
use iceage_core::{IceAgeError, Result};
use iceage_exec::polyglot::PolyglotConfig;
use iceage_exec::sail::SailClient;
use iceage_ops::plugins::PluginRegistry;
use iceage_storage::db::{CatalogRecord, StateDb};
use iceage_storage::iceberg::IcebergRestClient;
use iceage_storage::routes::StorageRouter;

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

#[derive(Clone)]
pub struct AppState {
    pub db: Arc<StateDb>,
    pub plugins: Arc<PluginRegistry>,
    pub alerts: AlertEngine,
    pub hooks: HookEngine,
    pub workflows: WorkflowEngine,
    pub migrations: MigrationEngine,
    pub data_dir: PathBuf,
    pub keys_dir: PathBuf,
    pub polyglot: PolyglotConfig,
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
        let plugins = Arc::new(PluginRegistry::new(db.clone()));
        let polyglot = PolyglotConfig::from_env(true);

        let state = Self {
            db,
            plugins,
            alerts,
            hooks,
            workflows,
            migrations,
            data_dir,
            keys_dir,
            polyglot,
        };

        state.ensure_default_workflow()?;
        if let Err(e) = state.discover_plugins() {
            tracing::warn!("initial plugin discovery warning: {e}");
        }
        Ok(state)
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
        IcebergRestClient::new(&cat.uri, &cat.auth_type, cat.auth_config_json.clone())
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

    pub fn load_signing_key(&self, key_id_or_pub: Option<&str>) -> Result<(TrustedKey, SigningKey)> {
        let keys = self.db.list_trusted_keys()?;
        if let Some(requested) = key_id_or_pub.map(str::trim).filter(|s| !s.is_empty()) {
            let entry = keys
                .into_iter()
                .find(|k| k.key_id == requested || k.public_key_hex.eq_ignore_ascii_case(requested))
                .ok_or_else(|| IceAgeError::NotFound(format!("signing key {requested:?} not found")))?;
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

        // Auto-select first ACTIVE key that has an available local private key
        for entry in keys.into_iter().filter(|k| k.status == KeyStatus::Active) {
            if let Ok(sk) = self.read_private_key_for(&entry) {
                return Ok((entry, sk));
            }
        }

        Err(IceAgeError::InvalidInput(
            "No ACTIVE Ed25519 signing key with a local private key is available. Generate one in Settings -> Ed25519 Keys or run 'iceage keys generate'.".into(),
        ))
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
