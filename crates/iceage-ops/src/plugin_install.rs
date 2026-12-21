//! Installing plugins from their authors' own repositories.
//!
//! A plugin lives in its author's repo and ships as a tagged release. IceAge fetches the tag,
//! verifies it, stores it content-addressed under the data dir, and pins source + tag + digest +
//! publisher in the plugin record (and in GitOps exports). IceAge developers maintain only this
//! installer and the plugin contract; they do not maintain the plugins.
//!
//! Sources:
//! - `github:owner/repo@v1.2.3[#subdir]` — GitHub release asset `*.iceage-plugin.tar.gz` checked
//!   against the release's `SHA256SUMS`; falls back to a shallow git clone of the tag.
//! - `git+<url>@<tag>[#subdir]` or `<url>.git@<tag>` — shallow git clone of the tag.
//! - `https://…/name.iceage-plugin.tar.gz` — archive checked against `--sha256`, `<url>.sha256`
//!   or `SHA256SUMS` next to it.
//! - `registry:<id>` (or a bare id) — looked up in the registry index (`registry/index.json`).
//! - a local directory.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use ed25519_dalek::{Signature, Signer, Verifier};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::process::Command;

use iceage_core::keyring::{signing_key_from_hex, validate_pubkey_hex, KeyStatus};
use iceage_core::plugin::{PluginInfo, PluginPermissions, PluginPin, PluginPublisher};
use iceage_core::security::{redact_secrets, safe_join_within};
use iceage_core::{IceAgeError, Result};
use iceage_storage::db::{NewAuditEvent, PluginRecord};

use crate::plugins::{
    compute_tree_digest, find_manifest_path, is_semver_like, kind_to_db_str, pin_from_config,
    PluginManifest, PluginRegistry, PIN_CONFIG_KEY, SIGNATURE_FILE,
};

pub const DEFAULT_GITHUB_API: &str = "https://api.github.com";
pub const DEFAULT_GITHUB_WEB: &str = "https://github.com";
pub const DEFAULT_INDEX_URL: &str =
    "https://raw.githubusercontent.com/javaids33/iceage/main/registry/index.json";
pub const PACKAGE_SUFFIX: &str = ".iceage-plugin.tar.gz";

const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 20_000;
const DEFAULT_PACK_IGNORES: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist",
    "__pycache__",
    ".venv",
    ".pytest_cache",
];

// ---------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginSource {
    GitHub {
        owner: String,
        repo: String,
        tag: String,
        subdir: Option<String>,
    },
    Git {
        url: String,
        tag: String,
        subdir: Option<String>,
    },
    Url {
        url: String,
        subdir: Option<String>,
    },
    Local {
        path: PathBuf,
        subdir: Option<String>,
    },
    Registry {
        id: String,
    },
}

fn split_fragment(raw: &str) -> (&str, Option<String>) {
    match raw.split_once('#') {
        Some((a, b)) if !b.trim().is_empty() => (a, Some(b.trim().trim_matches('/').to_string())),
        Some((a, _)) => (a, None),
        None => (raw, None),
    }
}

/// Split `<url>@<tag>` where the tag is after the last `/`.
fn split_tag(s: &str) -> Option<(&str, &str)> {
    let at = s.rfind('@')?;
    let slash = s.rfind('/').unwrap_or(0);
    if at > slash && at + 1 < s.len() {
        Some((&s[..at], &s[at + 1..]))
    } else {
        None
    }
}

fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 128
        && !tag.starts_with('-')
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+' | '/'))
}

pub fn parse_source(raw: &str) -> Result<PluginSource> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(IceAgeError::InvalidInput("plugin source is empty".into()));
    }
    let (body, subdir) = split_fragment(raw);
    if let Some(sd) = &subdir {
        if sd.split('/').any(|p| p == ".." || p.is_empty()) || sd.contains('\\') {
            return Err(IceAgeError::InvalidInput(format!(
                "invalid subdirectory {sd:?}"
            )));
        }
    }

    if let Some(rest) = body.strip_prefix("github:") {
        let (repo_part, tag) = split_tag(rest).ok_or_else(|| {
            IceAgeError::InvalidInput(format!(
                "pin a version: github:{rest}@vX.Y.Z (unpinned installs are not allowed)"
            ))
        })?;
        let (owner, repo) = repo_part.split_once('/').ok_or_else(|| {
            IceAgeError::InvalidInput(format!("expected github:owner/repo@tag, got {raw:?}"))
        })?;
        let ok = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        if !ok(owner) || !ok(repo) || !valid_tag(tag) {
            return Err(IceAgeError::InvalidInput(format!(
                "invalid GitHub source {raw:?}"
            )));
        }
        return Ok(PluginSource::GitHub {
            owner: owner.into(),
            repo: repo.trim_end_matches(".git").into(),
            tag: tag.into(),
            subdir,
        });
    }
    if let Some(id) = body.strip_prefix("registry:") {
        return Ok(PluginSource::Registry {
            id: id.trim().into(),
        });
    }
    let git_like = body.starts_with("git+")
        || (body.contains("://")
            && split_tag(body).map(|(u, _)| u.ends_with(".git")) == Some(true));
    if git_like {
        let b = body.strip_prefix("git+").unwrap_or(body);
        let (url, tag) = split_tag(b)
            .ok_or_else(|| IceAgeError::InvalidInput(format!("pin a tag: {b}@vX.Y.Z")))?;
        if !valid_tag(tag) {
            return Err(IceAgeError::InvalidInput(format!("invalid tag {tag:?}")));
        }
        if !(url.starts_with("https://")
            || url.starts_with("http://")
            || url.starts_with("file://")
            || url.starts_with("ssh://"))
        {
            return Err(IceAgeError::InvalidInput(format!(
                "git source must be https://, http://, ssh:// or file:// (got {url:?})"
            )));
        }
        return Ok(PluginSource::Git {
            url: url.into(),
            tag: tag.into(),
            subdir,
        });
    }
    if body.starts_with("https://") || body.starts_with("http://") {
        if !(body.ends_with(PACKAGE_SUFFIX) || body.ends_with(".tar.gz") || body.ends_with(".tgz"))
        {
            return Err(IceAgeError::InvalidInput(format!(
                "release-asset URLs must point at a .tar.gz package built by `iceage plugins pack` (got {body:?})"
            )));
        }
        return Ok(PluginSource::Url {
            url: body.into(),
            subdir,
        });
    }
    let p = PathBuf::from(body);
    if p.is_dir() {
        return Ok(PluginSource::Local { path: p, subdir });
    }
    if body
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
    {
        return Ok(PluginSource::Registry { id: body.into() });
    }
    Err(IceAgeError::InvalidInput(format!(
        "unrecognised plugin source {raw:?} (use github:owner/repo@tag, git+URL@tag, an https .tar.gz URL, registry:<id> or a local directory)"
    )))
}

impl PluginSource {
    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::GitHub { .. } => "github",
            Self::Git { .. } => "git",
            Self::Url { .. } => "url",
            Self::Local { .. } => "local",
            Self::Registry { .. } => "registry",
        }
    }

    pub fn tag(&self) -> Option<&str> {
        match self {
            Self::GitHub { tag, .. } | Self::Git { tag, .. } => Some(tag),
            _ => None,
        }
    }

    pub fn subdir(&self) -> Option<&str> {
        match self {
            Self::GitHub { subdir, .. }
            | Self::Git { subdir, .. }
            | Self::Url { subdir, .. }
            | Self::Local { subdir, .. } => subdir.as_deref(),
            Self::Registry { .. } => None,
        }
    }

    /// The same source at a different tag (GitHub and git sources only).
    pub fn with_tag(&self, new_tag: &str) -> Result<Self> {
        match self {
            Self::GitHub {
                owner,
                repo,
                subdir,
                ..
            } => Ok(Self::GitHub {
                owner: owner.clone(),
                repo: repo.clone(),
                tag: new_tag.into(),
                subdir: subdir.clone(),
            }),
            Self::Git { url, subdir, .. } => Ok(Self::Git {
                url: url.clone(),
                tag: new_tag.into(),
                subdir: subdir.clone(),
            }),
            other => Err(IceAgeError::InvalidInput(format!(
                "{} sources have no tags; install the new version by its own source",
                other.kind_str()
            ))),
        }
    }

    pub fn display(&self) -> String {
        let frag = |s: &Option<String>| s.as_ref().map(|d| format!("#{d}")).unwrap_or_default();
        match self {
            Self::GitHub {
                owner,
                repo,
                tag,
                subdir,
            } => format!("github:{owner}/{repo}@{tag}{}", frag(subdir)),
            Self::Git { url, tag, subdir } => format!("git+{url}@{tag}{}", frag(subdir)),
            Self::Url { url, subdir } => format!("{url}{}", frag(subdir)),
            Self::Local { path, subdir } => format!("{}{}", path.display(), frag(subdir)),
            Self::Registry { id } => format!("registry:{id}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Registry index
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistryIndex {
    pub version: u32,
    #[serde(default)]
    pub plugins: Vec<RegistryEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistryEntry {
    pub id: String,
    /// Source without a tag, e.g. `github:org/repo` or `github:org/repo#plugins/x`.
    pub source: String,
    /// Tag installed by default.
    pub latest: String,
    /// `verified` (publisher key pinned here, signature required) or `community`.
    pub tier: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
}

impl RegistryEntry {
    pub fn source_at(&self, tag: &str) -> String {
        let (body, frag) = split_fragment(&self.source);
        match frag {
            Some(f) => format!("{body}@{tag}#{f}"),
            None => format!("{body}@{tag}"),
        }
    }
}

pub fn validate_index(index: &RegistryIndex) -> Result<()> {
    let mut problems = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for e in &index.plugins {
        if !seen.insert(e.id.clone()) {
            problems.push(format!("{}: duplicate id", e.id));
        }
        if e.tier != "verified" && e.tier != "community" {
            problems.push(format!("{}: tier must be verified or community", e.id));
        }
        if e.tier == "verified" && e.publisher_key.is_none() {
            problems.push(format!("{}: verified entries must pin publisher_key", e.id));
        }
        if let Some(k) = &e.publisher_key {
            if validate_pubkey_hex(k).is_err() {
                problems.push(format!("{}: publisher_key is not an Ed25519 key", e.id));
            }
        }
        if split_tag(split_fragment(&e.source).0).is_some() {
            problems.push(format!(
                "{}: source must not contain a tag (use 'latest')",
                e.id
            ));
        }
        if let Err(err) = parse_source(&e.source_at(&e.latest)) {
            problems.push(format!("{}: {err}", e.id));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(IceAgeError::InvalidInput(problems.join("; ")))
    }
}

// ---------------------------------------------------------------------------
// Options and results
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditActor {
    pub subject: String,
    pub role: String,
    pub auth_method: String,
}

impl AuditActor {
    pub fn local_cli() -> Self {
        Self {
            subject: std::env::var("USERNAME")
                .or_else(|_| std::env::var("USER"))
                .unwrap_or_else(|_| "local".into()),
            role: "admin".into(),
            auth_method: "local_cli".into(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InstallOptions {
    /// Approve the permissions shown in the plan. Without it nothing is installed.
    #[serde(default)]
    pub approve: bool,
    /// Expected SHA-256 of a downloaded archive (URL sources).
    #[serde(default)]
    pub sha256: Option<String>,
    /// Expected package digest (`sha256:<hex>`); GitOps restores set this.
    #[serde(default)]
    pub expect_digest: Option<String>,
    /// Required publisher key (hex). Registry `verified` entries set this.
    #[serde(default)]
    pub publisher_key: Option<String>,
    /// Refuse unsigned packages.
    #[serde(default)]
    pub require_signed: bool,
    /// Allow an update whose publisher key differs from the installed one.
    #[serde(default)]
    pub allow_publisher_change: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallPlan {
    pub plugin_id: String,
    pub name: String,
    pub manifest_version: String,
    pub kind: String,
    pub source: String,
    pub source_kind: String,
    pub tag: String,
    pub digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher: Option<PluginPublisher>,
    /// `verified` | `unsigned`
    pub signature: String,
    pub publisher_trusted: bool,
    pub permissions: PluginPermissions,
    pub permission_lines: Vec<String>,
    /// For updates: permissions the new version asks for that the installed one did not have.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_permissions: Option<PluginPermissions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<PluginPin>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallOutcome {
    /// `installed` | `updated` | `unchanged` | `approval_required` | `confirmation_required`
    pub status: String,
    pub message: String,
    pub plan: InstallPlan,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheck {
    pub plugin_id: String,
    pub source: String,
    pub current: String,
    pub available: Vec<String>,
    pub newer: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoveOutcome {
    pub plugin_id: String,
    pub removed: bool,
    pub store_dir_deleted: bool,
    pub disabled_hooks: Vec<String>,
}

/// A plugin pin as exported to GitOps (`plugins:` in `iceage-deployment.yaml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginPinDoc {
    pub id: String,
    pub source: String,
    pub version: String,
    pub digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher_key: Option<String>,
    #[serde(default)]
    pub permissions: PluginPermissions,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinRestoreResult {
    pub id: String,
    /// `unchanged` | `installed` | `failed`
    pub status: String,
    pub detail: String,
}

// ---------------------------------------------------------------------------
// Staging (fetch)
// ---------------------------------------------------------------------------

struct Staged {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    source: PluginSource,
    archive_sha256: Option<String>,
    commit: Option<String>,
}

pub struct PluginInstaller {
    registry: Arc<PluginRegistry>,
    store_root: PathBuf,
    http: Client,
    github_api: String,
    github_web: String,
    index_location: String,
}

impl PluginInstaller {
    pub fn new(registry: Arc<PluginRegistry>, store_root: PathBuf) -> Self {
        Self {
            registry,
            store_root,
            http: Client::builder()
                .timeout(Duration::from_secs(120))
                .user_agent(concat!(
                    "iceage-plugin-installer/",
                    env!("CARGO_PKG_VERSION")
                ))
                .build()
                .expect("reqwest client"),
            github_api: std::env::var("ICEAGE_GITHUB_API_URL")
                .unwrap_or_else(|_| DEFAULT_GITHUB_API.into())
                .trim_end_matches('/')
                .to_string(),
            github_web: std::env::var("ICEAGE_GITHUB_URL")
                .unwrap_or_else(|_| DEFAULT_GITHUB_WEB.into())
                .trim_end_matches('/')
                .to_string(),
            index_location: std::env::var("ICEAGE_PLUGIN_INDEX")
                .unwrap_or_else(|_| DEFAULT_INDEX_URL.into()),
        }
    }

    pub fn with_github(mut self, api: &str, web: &str) -> Self {
        self.github_api = api.trim_end_matches('/').into();
        self.github_web = web.trim_end_matches('/').into();
        self
    }

    pub fn with_index(mut self, location: &str) -> Self {
        self.index_location = location.into();
        self
    }

    pub fn store_root(&self) -> &Path {
        &self.store_root
    }

    pub fn registry(&self) -> &Arc<PluginRegistry> {
        &self.registry
    }

    fn audit(
        &self,
        actor: &AuditActor,
        action: &str,
        id: Option<&str>,
        outcome: &str,
        status: i64,
        details: serde_json::Value,
    ) {
        let details: serde_json::Value =
            serde_json::from_str(&redact_secrets(&details.to_string())).unwrap_or_default();
        if let Err(e) = self.registry.db().append_audit_event(NewAuditEvent {
            actor: actor.subject.clone(),
            actor_role: actor.role.clone(),
            auth_method: actor.auth_method.clone(),
            action: action.into(),
            resource_type: "plugin".into(),
            resource_id: id.map(str::to_string),
            catalog_id: None,
            outcome: outcome.into(),
            status_code: status,
            details_json: details,
        }) {
            tracing::warn!("failed to append plugin audit event: {e}");
        }
    }

    pub async fn load_index(&self) -> Result<RegistryIndex> {
        let loc = self.index_location.trim();
        let raw = if loc.starts_with("http://") || loc.starts_with("https://") {
            let resp =
                self.http.get(loc).send().await.map_err(|e| {
                    IceAgeError::Plugin(format!("fetching registry index failed: {e}"))
                })?;
            if !resp.status().is_success() {
                return Err(IceAgeError::Plugin(format!(
                    "registry index {loc} returned HTTP {}",
                    resp.status().as_u16()
                )));
            }
            resp.text()
                .await
                .map_err(|e| IceAgeError::Plugin(e.to_string()))?
        } else {
            std::fs::read_to_string(loc.strip_prefix("file://").unwrap_or(loc))?
        };
        let idx: RegistryIndex = serde_json::from_str(&raw)
            .map_err(|e| IceAgeError::Plugin(format!("invalid registry index: {e}")))?;
        Ok(idx)
    }

    /// Resolve `registry:<id>` to a concrete pinned source plus the publisher key to enforce.
    async fn resolve_registry(&self, id: &str) -> Result<(PluginSource, Option<String>, String)> {
        let idx = self.load_index().await?;
        let entry = idx.plugins.iter().find(|e| e.id == id).ok_or_else(|| {
            IceAgeError::NotFound(format!("plugin {id:?} is not in the registry index"))
        })?;
        let src = parse_source(&entry.source_at(&entry.latest))?;
        let key = if entry.tier == "verified" {
            Some(entry.publisher_key.clone().ok_or_else(|| {
                IceAgeError::Plugin(format!(
                    "verified registry entry {id:?} has no publisher_key"
                ))
            })?)
        } else {
            entry.publisher_key.clone()
        };
        Ok((src, key, entry.tier.clone()))
    }

    async fn download(&self, url: &str) -> Result<Vec<u8>> {
        let mut req = self.http.get(url);
        if url.starts_with(DEFAULT_GITHUB_API) {
            if let Ok(tok) = std::env::var("GITHUB_TOKEN") {
                req = req.bearer_auth(tok);
            }
        }
        let resp = req
            .send()
            .await
            .map_err(|e| IceAgeError::Plugin(format!("download {url} failed: {e}")))?;
        if !resp.status().is_success() {
            return Err(IceAgeError::Plugin(format!(
                "download {url} returned HTTP {}",
                resp.status().as_u16()
            )));
        }
        if let Some(len) = resp.content_length() {
            if len > MAX_ARCHIVE_BYTES {
                return Err(IceAgeError::Plugin(format!("{url} is larger than 256 MiB")));
            }
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| IceAgeError::Plugin(format!("download {url} failed: {e}")))?;
        if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
            return Err(IceAgeError::Plugin(format!("{url} is larger than 256 MiB")));
        }
        Ok(bytes.to_vec())
    }

    async fn try_download_text(&self, url: &str) -> Option<String> {
        let resp = self.http.get(url).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        resp.text().await.ok()
    }

    async fn fetch(&self, source: &PluginSource, opts: &InstallOptions) -> Result<Staged> {
        let tmp = tempfile::TempDir::new()?;
        let pkg = tmp.path().join("pkg");
        std::fs::create_dir_all(&pkg)?;
        let mut archive_sha256 = None;
        let mut commit = None;
        match source {
            PluginSource::Registry { id } => {
                return Err(IceAgeError::InvalidInput(format!(
                    "registry source {id:?} must be resolved before fetching"
                )))
            }
            PluginSource::Local { path, .. } => {
                copy_tree(path, &pkg, &[".git"])?;
            }
            PluginSource::Git { url, tag, .. } => {
                commit = Some(git_clone_tag(url, tag, &pkg).await?);
            }
            PluginSource::GitHub {
                owner,
                repo,
                tag,
                subdir,
            } => {
                let api = format!(
                    "{}/repos/{owner}/{repo}/releases/tags/{tag}",
                    self.github_api
                );
                let mut req = self
                    .http
                    .get(&api)
                    .header("Accept", "application/vnd.github+json");
                if self.github_api == DEFAULT_GITHUB_API {
                    if let Ok(tok) = std::env::var("GITHUB_TOKEN") {
                        req = req.bearer_auth(tok);
                    }
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| IceAgeError::Plugin(format!("GitHub API request failed: {e}")))?;
                let release: Option<serde_json::Value> = if resp.status().is_success() {
                    Some(resp.json().await.map_err(|e| {
                        IceAgeError::Plugin(format!("GitHub API returned invalid JSON: {e}"))
                    })?)
                } else if resp.status().as_u16() == 404 {
                    None
                } else {
                    return Err(IceAgeError::Plugin(format!(
                        "GitHub API {api} returned HTTP {}",
                        resp.status().as_u16()
                    )));
                };
                let assets: Vec<(String, String)> = release
                    .as_ref()
                    .and_then(|r| r.get("assets"))
                    .and_then(|a| a.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|a| {
                                Some((
                                    a.get("name")?.as_str()?.to_string(),
                                    a.get("browser_download_url")?.as_str()?.to_string(),
                                ))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let mut packages: Vec<&(String, String)> = assets
                    .iter()
                    .filter(|(n, _)| {
                        n.ends_with(PACKAGE_SUFFIX) || n.ends_with(".iceage-plugin.tgz")
                    })
                    .collect();
                if packages.len() > 1 {
                    if let Some(sd) = subdir {
                        let leaf = sd.rsplit('/').next().unwrap_or(sd);
                        packages.retain(|(n, _)| n.starts_with(leaf));
                    }
                }
                match packages.as_slice() {
                    [(name, url)] => {
                        let bytes = self.download(url).await?;
                        let actual = hex::encode(Sha256::digest(&bytes));
                        let expected = match &opts.sha256 {
                            Some(s) => s.trim().to_ascii_lowercase(),
                            None => {
                                let sums_url = assets
                                    .iter()
                                    .find(|(n, _)| n == "SHA256SUMS")
                                    .map(|(_, u)| u.clone());
                                let side_url = assets
                                    .iter()
                                    .find(|(n, _)| *n == format!("{name}.sha256"))
                                    .map(|(_, u)| u.clone());
                                let text = match (sums_url, side_url) {
                                    (Some(u), _) | (None, Some(u)) => {
                                        String::from_utf8_lossy(&self.download(&u).await?).to_string()
                                    }
                                    (None, None) => {
                                        return Err(IceAgeError::Security(format!(
                                            "release {tag} has {name} but no SHA256SUMS or {name}.sha256 asset; refusing an unchecked download"
                                        )))
                                    }
                                };
                                checksum_for(&text, name).ok_or_else(|| {
                                    IceAgeError::Security(format!(
                                        "SHA256SUMS in release {tag} has no line for {name}"
                                    ))
                                })?
                            }
                        };
                        if actual != expected {
                            return Err(IceAgeError::Security(format!(
                                "checksum mismatch for {name}: expected {expected}, got {actual}"
                            )));
                        }
                        extract_tar_gz(&bytes, &pkg)?;
                        archive_sha256 = Some(actual);
                    }
                    [] => {
                        // No packaged release asset: fall back to the tagged source tree.
                        let url = format!("{}/{owner}/{repo}.git", self.github_web);
                        commit = Some(git_clone_tag(&url, tag, &pkg).await?);
                    }
                    many => {
                        return Err(IceAgeError::InvalidInput(format!(
                        "release {tag} has several plugin packages ({}); add #<subdir> to pick one",
                        many.iter()
                            .map(|(n, _)| n.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )))
                    }
                }
            }
            PluginSource::Url { url, .. } => {
                let bytes = self.download(url).await?;
                let actual = hex::encode(Sha256::digest(&bytes));
                let name = url.rsplit('/').next().unwrap_or("").to_string();
                let expected = match &opts.sha256 {
                    Some(s) => s.trim().to_ascii_lowercase(),
                    None => {
                        let side = self.try_download_text(&format!("{url}.sha256")).await;
                        let base = &url[..url.len() - name.len()];
                        let sums = match side {
                            Some(s) => Some(s),
                            None => self.try_download_text(&format!("{base}SHA256SUMS")).await,
                        };
                        sums.and_then(|t| checksum_for(&t, &name)).ok_or_else(|| {
                            IceAgeError::Security(format!(
                                "no checksum for {url}: pass --sha256, or publish {name}.sha256 or SHA256SUMS next to it"
                            ))
                        })?
                    }
                };
                if actual != expected {
                    return Err(IceAgeError::Security(format!(
                        "checksum mismatch for {name}: expected {expected}, got {actual}"
                    )));
                }
                extract_tar_gz(&bytes, &pkg)?;
                archive_sha256 = Some(actual);
            }
        }

        let root = locate_plugin_root(&pkg, source.subdir())?;
        Ok(Staged {
            _tmp: tmp,
            root,
            source: source.clone(),
            archive_sha256,
            commit,
        })
    }

    /// Validate, digest and signature-check a staged package and describe what installing it
    /// would do.
    fn plan(
        &self,
        staged: &Staged,
        opts: &InstallOptions,
        previous: Option<&PluginPin>,
    ) -> Result<(InstallPlan, PluginManifest)> {
        let (manifest, _) = PluginManifest::load_dir(&staged.root)?;
        manifest.validate_v1()?;
        let digest = compute_tree_digest(&staged.root)?;
        if let Some(exp) = &opts.expect_digest {
            if exp.trim() != digest {
                return Err(IceAgeError::Security(format!(
                    "package digest {digest} does not match the pinned {exp}"
                )));
            }
        }
        let mut warnings = Vec::new();
        let publisher_key = manifest
            .publisher
            .as_ref()
            .and_then(|p| p.key.clone())
            .map(|k| k.to_ascii_lowercase());
        let signature = match &publisher_key {
            Some(key) => {
                verify_package_signature(&staged.root, &digest, key)?;
                "verified".to_string()
            }
            None => {
                if opts.require_signed {
                    return Err(IceAgeError::Security(format!(
                        "plugin {:?} is unsigned and signatures are required",
                        manifest.id
                    )));
                }
                warnings.push("package is unsigned (no publisher.key in the manifest)".into());
                "unsigned".to_string()
            }
        };
        if let Some(required) = &opts.publisher_key {
            let required = required.trim().to_ascii_lowercase();
            if publisher_key.as_deref() != Some(required.as_str()) {
                return Err(IceAgeError::Security(format!(
                    "plugin {:?} is not signed by the required publisher key {}…",
                    manifest.id,
                    &required[..required.len().min(16)]
                )));
            }
        }
        let mut publisher_trusted = false;
        if let Some(key) = &publisher_key {
            if let Some(k) = self
                .registry
                .db()
                .list_trusted_keys()?
                .into_iter()
                .find(|k| k.public_key_hex.eq_ignore_ascii_case(key))
            {
                if k.status == KeyStatus::Revoked {
                    return Err(IceAgeError::Security(format!(
                        "publisher key {} is REVOKED in this IceAge keyring",
                        k.key_id
                    )));
                }
                publisher_trusted = true;
            } else {
                warnings.push(
                    "publisher key is not in this IceAge's trusted keyring (integrity is checked; identity is not)".into(),
                );
            }
        }
        if let Some(prev) = previous {
            let prev_key = prev.publisher.as_ref().and_then(|p| p.key.clone());
            if prev_key.is_some() && prev_key != publisher_key && !opts.allow_publisher_change {
                return Err(IceAgeError::Security(format!(
                    "plugin {:?} is now signed by a different publisher key than the installed version; pass --allow-publisher-change if this is expected",
                    manifest.id
                )));
            }
        }
        if manifest.parsed_kind()? == iceage_core::plugin::PluginKind::CliJsonRpc {
            warnings.push("cli_jsonrpc runs native code on the IceAge host and is not sandboxed unless ICEAGE_PLUGIN_SANDBOX=docker".into());
        }

        let permissions = manifest.effective_permissions();
        let added = previous
            .map(|p| permissions.added_since(&p.permissions))
            .filter(|a| !a.is_empty());
        let plan = InstallPlan {
            plugin_id: manifest.id.clone(),
            name: manifest.name.clone(),
            manifest_version: manifest.version.clone(),
            kind: manifest.canonical_kind_str()?.to_string(),
            source: staged.source.display(),
            source_kind: staged.source.kind_str().to_string(),
            tag: staged.source.tag().unwrap_or("").to_string(),
            digest,
            archive_sha256: staged.archive_sha256.clone(),
            commit: staged.commit.clone(),
            publisher: manifest.publisher.clone().map(|mut p| {
                p.key = p.key.map(|k| k.to_ascii_lowercase());
                p
            }),
            signature,
            publisher_trusted,
            permission_lines: permissions.summary_lines(),
            permissions,
            added_permissions: added,
            previous: previous.cloned(),
            warnings,
        };
        Ok((plan, manifest))
    }

    /// Copy the staged tree into the content-addressed store and write the pinned record.
    fn commit(
        &self,
        staged: &Staged,
        plan: &InstallPlan,
        manifest: &PluginManifest,
        actor: &AuditActor,
        enabled: bool,
    ) -> Result<PluginInfo> {
        let hexd = plan.digest.trim_start_matches("sha256:");
        let dest = self.store_root.join(format!("sha256-{hexd}"));
        if dest.is_dir() {
            if compute_tree_digest(&dest)? != plan.digest {
                std::fs::remove_dir_all(&dest)?;
            }
        }
        if !dest.is_dir() {
            std::fs::create_dir_all(&self.store_root)?;
            let tmp_dest = self
                .store_root
                .join(format!(".incoming-{}", uuid::Uuid::new_v4()));
            copy_tree(&staged.root, &tmp_dest, &[".git"])?;
            if compute_tree_digest(&tmp_dest)? != plan.digest {
                let _ = std::fs::remove_dir_all(&tmp_dest);
                return Err(IceAgeError::Security(
                    "package changed while it was being stored".into(),
                ));
            }
            std::fs::rename(&tmp_dest, &dest)?;
        }
        let manifest_path = find_manifest_path(&dest)
            .ok_or_else(|| IceAgeError::Plugin("stored package lost its manifest".into()))?;
        let pin = PluginPin {
            source: plan.source.clone(),
            source_kind: plan.source_kind.clone(),
            version: plan.tag.clone(),
            manifest_version: plan.manifest_version.clone(),
            digest: plan.digest.clone(),
            archive_sha256: plan.archive_sha256.clone(),
            commit: plan.commit.clone(),
            publisher: plan.publisher.clone(),
            signature_verified: plan.signature == "verified",
            publisher_trusted: plan.publisher_trusted,
            permissions: plan.permissions.clone(),
            approved_by: actor.subject.clone(),
            installed_at: Utc::now().to_rfc3339(),
        };
        let kind = manifest.parsed_kind()?;
        let rec = PluginRecord {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            kind: kind_to_db_str(&kind).to_string(),
            manifest_path: manifest_path.to_string_lossy().to_string(),
            capabilities_json: serde_json::to_value(&manifest.capabilities)?,
            config_json: serde_json::json!({
                "entrypoint": manifest.entrypoint,
                "description": manifest.description,
                "actions": manifest.actions,
                PIN_CONFIG_KEY: pin,
            }),
            enabled,
            installed_at: pin.installed_at.clone(),
        };
        self.registry.register_plugin(rec)
    }

    fn installed_pin(&self, id: &str) -> Result<Option<(PluginRecord, PluginPin)>> {
        let rec = self
            .registry
            .db()
            .list_plugins()?
            .into_iter()
            .find(|p| p.id == id);
        Ok(rec.and_then(|r| pin_from_config(&r.config_json).map(|p| (r, p))))
    }

    /// Install a plugin. Without `opts.approve` this only returns the plan.
    pub async fn install(
        &self,
        source_raw: &str,
        mut opts: InstallOptions,
        actor: &AuditActor,
    ) -> Result<InstallOutcome> {
        let res = self.install_inner(source_raw, &mut opts, actor).await;
        if let Err(e) = &res {
            self.audit(
                actor,
                "plugin.install",
                None,
                "FAILED",
                400,
                serde_json::json!({"source": source_raw, "error": e.to_string()}),
            );
        }
        res
    }

    async fn install_inner(
        &self,
        source_raw: &str,
        opts: &mut InstallOptions,
        actor: &AuditActor,
    ) -> Result<InstallOutcome> {
        let mut source = parse_source(source_raw)?;
        if let PluginSource::Registry { id } = &source {
            let (src, key, tier) = self.resolve_registry(id).await?;
            if opts.publisher_key.is_none() {
                opts.publisher_key = key;
            }
            if tier == "verified" {
                opts.require_signed = true;
            }
            source = src;
        }
        let staged = self.fetch(&source, opts).await?;
        let (manifest_id, _) = {
            let (m, p) = PluginManifest::load_dir(&staged.root)?;
            (m.id, p)
        };
        let existing = self.installed_pin(&manifest_id)?;
        if let Some((_, pin)) = &existing {
            let (plan, _) = self.plan(&staged, opts, Some(pin))?;
            if pin.digest == plan.digest {
                return Ok(InstallOutcome {
                    status: "unchanged".into(),
                    message: format!("{} is already installed at {}", plan.plugin_id, plan.digest),
                    plan,
                    plugin: Some(self.registry.get_plugin(&manifest_id)?),
                });
            }
            return Err(IceAgeError::Conflict(format!(
                "plugin {manifest_id:?} is already installed from {} ({}); use `iceage plugins update {manifest_id} --to <tag>` or remove it first",
                pin.source, pin.version
            )));
        }
        let (plan, manifest) = self.plan(&staged, opts, None)?;
        if !opts.approve {
            return Ok(InstallOutcome {
                status: "approval_required".into(),
                message: format!(
                    "{} {} requests the permissions below; re-run with --approve to install",
                    plan.plugin_id, plan.manifest_version
                ),
                plan,
                plugin: None,
            });
        }
        let enabled = self
            .registry
            .db()
            .list_plugins()?
            .into_iter()
            .find(|p| p.id == plan.plugin_id)
            .map(|p| p.enabled)
            .unwrap_or(true);
        let info = self.commit(&staged, &plan, &manifest, actor, enabled)?;
        self.audit(
            actor,
            "plugin.install",
            Some(&plan.plugin_id),
            "SUCCESS",
            200,
            serde_json::json!({
                "source": plan.source, "version": plan.tag, "digest": plan.digest,
                "signature": plan.signature, "publisher_trusted": plan.publisher_trusted,
                "permissions": plan.permissions,
            }),
        );
        Ok(InstallOutcome {
            status: "installed".into(),
            message: format!(
                "installed {} {} ({})",
                plan.plugin_id, plan.manifest_version, plan.digest
            ),
            plan,
            plugin: Some(info),
        })
    }

    /// Tags the pinned source offers, and which are newer than the installed one.
    pub async fn check_updates(&self, id: &str) -> Result<UpdateCheck> {
        let (_, pin) = self.installed_pin(id)?.ok_or_else(|| {
            IceAgeError::NotFound(format!("plugin {id:?} is not an installed (pinned) plugin"))
        })?;
        let source = parse_source(&pin.source)?;
        let tags = self.list_tags(&source).await?;
        let newer = newer_tags(&tags, &pin.version);
        Ok(UpdateCheck {
            plugin_id: id.into(),
            source: pin.source.clone(),
            current: pin.version.clone(),
            available: tags,
            newer,
        })
    }

    pub async fn list_tags(&self, source: &PluginSource) -> Result<Vec<String>> {
        let mut tags = match source {
            PluginSource::GitHub { owner, repo, .. } => {
                let url = format!(
                    "{}/repos/{owner}/{repo}/releases?per_page=100",
                    self.github_api
                );
                let resp = self
                    .http
                    .get(&url)
                    .header("Accept", "application/vnd.github+json")
                    .send()
                    .await
                    .map_err(|e| IceAgeError::Plugin(format!("GitHub API request failed: {e}")))?;
                if !resp.status().is_success() {
                    return Err(IceAgeError::Plugin(format!(
                        "GitHub API {url} returned HTTP {}",
                        resp.status().as_u16()
                    )));
                }
                let arr: Vec<serde_json::Value> = resp
                    .json()
                    .await
                    .map_err(|e| IceAgeError::Plugin(format!("invalid releases JSON: {e}")))?;
                arr.iter()
                    .filter(|r| !r.get("draft").and_then(|d| d.as_bool()).unwrap_or(false))
                    .filter_map(|r| {
                        r.get("tag_name")
                            .and_then(|t| t.as_str())
                            .map(str::to_string)
                    })
                    .collect::<Vec<_>>()
            }
            PluginSource::Git { url, .. } => git_ls_remote_tags(url).await?,
            other => {
                return Err(IceAgeError::InvalidInput(format!(
                    "{} sources do not list versions",
                    other.kind_str()
                )))
            }
        };
        tags.sort_by(|a, b| semver_key(a).cmp(&semver_key(b)).then(a.cmp(b)));
        tags.dedup();
        Ok(tags)
    }

    /// Move an installed plugin to another tag of the same source. Needs `confirm`, and
    /// `opts.approve` too when the new version asks for permissions the old one did not have.
    pub async fn update(
        &self,
        id: &str,
        to_tag: &str,
        confirm: bool,
        opts: InstallOptions,
        actor: &AuditActor,
    ) -> Result<InstallOutcome> {
        let res = self.update_inner(id, to_tag, confirm, &opts, actor).await;
        if let Err(e) = &res {
            self.audit(
                actor,
                "plugin.update",
                Some(id),
                "FAILED",
                400,
                serde_json::json!({"to": to_tag, "error": e.to_string()}),
            );
        }
        res
    }

    async fn update_inner(
        &self,
        id: &str,
        to_tag: &str,
        confirm: bool,
        opts: &InstallOptions,
        actor: &AuditActor,
    ) -> Result<InstallOutcome> {
        let (rec, pin) = self.installed_pin(id)?.ok_or_else(|| {
            IceAgeError::NotFound(format!("plugin {id:?} is not an installed (pinned) plugin"))
        })?;
        let source = parse_source(&pin.source)?.with_tag(to_tag)?;
        let staged = self.fetch(&source, opts).await?;
        let (plan, manifest) = self.plan(&staged, opts, Some(&pin))?;
        if manifest.id != id {
            return Err(IceAgeError::Plugin(format!(
                "{} at {to_tag} is plugin {:?}, not {id:?}",
                pin.source, manifest.id
            )));
        }
        if plan.digest == pin.digest {
            return Ok(InstallOutcome {
                status: "unchanged".into(),
                message: format!("{id} at {to_tag} is identical to the installed package"),
                plan,
                plugin: Some(self.registry.get_plugin(id)?),
            });
        }
        let needs_approval = plan
            .added_permissions
            .as_ref()
            .map(|a| !a.is_empty())
            .unwrap_or(false);
        if needs_approval && !opts.approve {
            return Ok(InstallOutcome {
                status: "approval_required".into(),
                message: format!(
                    "{id} {to_tag} asks for new permissions; re-run with --approve --yes"
                ),
                plan,
                plugin: None,
            });
        }
        if !confirm {
            return Ok(InstallOutcome {
                status: "confirmation_required".into(),
                message: format!(
                    "update {id} {} -> {to_tag}? re-run with --yes to apply",
                    pin.version
                ),
                plan,
                plugin: None,
            });
        }
        let info = self.commit(&staged, &plan, &manifest, actor, rec.enabled)?;
        self.gc_store_dir(&pin.digest)?;
        self.audit(
            actor,
            "plugin.update",
            Some(id),
            "SUCCESS",
            200,
            serde_json::json!({
                "from": pin.version, "to": plan.tag, "from_digest": pin.digest,
                "digest": plan.digest, "added_permissions": plan.added_permissions,
            }),
        );
        Ok(InstallOutcome {
            status: "updated".into(),
            message: format!("updated {id} {} -> {}", pin.version, plan.tag),
            plan,
            plugin: Some(info),
        })
    }

    /// Uninstall. Refuses while hooks still reference the plugin unless `force`, which disables
    /// those hooks (so a missing critical pre-merge hook cannot silently block every merge).
    pub fn remove(&self, id: &str, force: bool, actor: &AuditActor) -> Result<RemoveOutcome> {
        let db = self.registry.db();
        let rec = self.registry.get_record(id)?;
        let prefix = format!("plugin/{id}/");
        let refs: Vec<_> = db
            .list_hooks(None)?
            .into_iter()
            .filter(|h| {
                h.kind == "plugin"
                    && (h.command_or_ref.trim().starts_with(&prefix)
                        || h.command_or_ref.trim().starts_with(&format!("{id}/")))
            })
            .collect();
        if !refs.is_empty() && !force {
            let names: Vec<String> = refs
                .iter()
                .map(|h| format!("{} ({})", h.name, h.point))
                .collect();
            self.audit(
                actor,
                "plugin.remove",
                Some(id),
                "DENIED",
                409,
                serde_json::json!({"reason": "referenced by hooks", "hooks": names}),
            );
            return Err(IceAgeError::Conflict(format!(
                "plugin {id:?} is used by hooks: {}; remove them or pass --force to disable them",
                names.join(", ")
            )));
        }
        let mut disabled = Vec::new();
        for mut h in refs {
            if h.enabled {
                h.enabled = false;
                db.upsert_hook(&h)?;
            }
            disabled.push(h.name.clone());
        }
        let pin = pin_from_config(&rec.config_json);
        let removed = db.delete_plugin(id)?;
        let store_dir_deleted = match &pin {
            Some(p) => self.gc_store_dir(&p.digest)?,
            None => false,
        };
        self.audit(
            actor,
            "plugin.remove",
            Some(id),
            "SUCCESS",
            200,
            serde_json::json!({
                "source": pin.as_ref().map(|p| p.source.clone()),
                "digest": pin.as_ref().map(|p| p.digest.clone()),
                "disabled_hooks": disabled,
            }),
        );
        Ok(RemoveOutcome {
            plugin_id: id.into(),
            removed,
            store_dir_deleted,
            disabled_hooks: disabled,
        })
    }

    /// Delete a store directory when no plugin record points at it any more.
    fn gc_store_dir(&self, digest: &str) -> Result<bool> {
        let still_used = self
            .registry
            .db()
            .list_plugins()?
            .iter()
            .filter_map(|p| pin_from_config(&p.config_json))
            .any(|p| p.digest == digest);
        if still_used {
            return Ok(false);
        }
        let dir = self
            .store_root
            .join(format!("sha256-{}", digest.trim_start_matches("sha256:")));
        if dir.is_dir() {
            std::fs::remove_dir_all(&dir)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Pins of every installed plugin, for GitOps export.
    pub fn export_pins(&self) -> Result<Vec<PluginPinDoc>> {
        export_pins_from_db(self.registry.db())
    }

    /// Bring installed plugins in line with GitOps pins: install anything missing or different,
    /// verifying each package against the pinned digest. Never broadens permissions beyond the pin.
    pub async fn restore_pins(
        &self,
        pins: &[PluginPinDoc],
        actor: &AuditActor,
    ) -> Vec<PinRestoreResult> {
        let mut out = Vec::new();
        for pin in pins {
            let r = self.restore_one(pin, actor).await;
            out.push(match r {
                Ok((status, detail)) => PinRestoreResult {
                    id: pin.id.clone(),
                    status,
                    detail,
                },
                Err(e) => {
                    self.audit(
                        actor,
                        "plugin.restore",
                        Some(&pin.id),
                        "FAILED",
                        400,
                        serde_json::json!({"source": pin.source, "digest": pin.digest, "error": e.to_string()}),
                    );
                    PinRestoreResult {
                        id: pin.id.clone(),
                        status: "failed".into(),
                        detail: e.to_string(),
                    }
                }
            });
        }
        out
    }

    async fn restore_one(
        &self,
        pin: &PluginPinDoc,
        actor: &AuditActor,
    ) -> Result<(String, String)> {
        if let Some((rec, cur)) = self.installed_pin(&pin.id)? {
            if cur.digest == pin.digest {
                if rec.enabled != pin.enabled {
                    self.registry.set_enabled(&pin.id, pin.enabled)?;
                }
                return Ok(("unchanged".into(), cur.digest));
            }
        }
        let opts = InstallOptions {
            approve: true,
            expect_digest: Some(pin.digest.clone()),
            publisher_key: pin.publisher_key.clone(),
            require_signed: pin.publisher_key.is_some(),
            ..Default::default()
        };
        let source = parse_source(&pin.source)?;
        let staged = self.fetch(&source, &opts).await?;
        let (plan, manifest) = self.plan(&staged, &opts, None)?;
        if manifest.id != pin.id {
            return Err(IceAgeError::Plugin(format!(
                "pinned source contains plugin {:?}, not {:?}",
                manifest.id, pin.id
            )));
        }
        if !plan.permissions.added_since(&pin.permissions).is_empty() {
            return Err(IceAgeError::Security(format!(
                "plugin {:?} requests permissions beyond its GitOps pin",
                pin.id
            )));
        }
        self.commit(&staged, &plan, &manifest, actor, pin.enabled)?;
        self.audit(
            actor,
            "plugin.restore",
            Some(&pin.id),
            "SUCCESS",
            200,
            serde_json::json!({"source": pin.source, "digest": pin.digest}),
        );
        Ok(("installed".into(), plan.digest))
    }
}

pub fn export_pins_from_db(db: &iceage_storage::db::StateDb) -> Result<Vec<PluginPinDoc>> {
    Ok(db
        .list_plugins()?
        .into_iter()
        .filter_map(|r| {
            let pin = pin_from_config(&r.config_json)?;
            Some(PluginPinDoc {
                id: r.id.clone(),
                source: pin.source.clone(),
                version: pin.version.clone(),
                digest: pin.digest.clone(),
                publisher_key: pin.publisher.as_ref().and_then(|p| p.key.clone()),
                permissions: pin.permissions.clone(),
                enabled: r.enabled,
            })
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn semver_key(tag: &str) -> (u64, u64, u64, bool) {
    let core = tag.trim_start_matches('v');
    let (main, pre) = match core.split_once('-') {
        Some((m, _)) => (m, true),
        None => (core, false),
    };
    let mut it = main.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
    (
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        !pre,
    )
}

pub fn newer_tags(tags: &[String], current: &str) -> Vec<String> {
    let cur = semver_key(current);
    tags.iter()
        .filter(|t| is_semver_like(t) && semver_key(t) > cur)
        .cloned()
        .collect()
}

fn checksum_for(sums: &str, name: &str) -> Option<String> {
    for line in sums.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        match parts.next() {
            Some(file) if file.trim_start_matches('*') == name => {
                return Some(hash.to_ascii_lowercase())
            }
            None if hash.len() == 64 => return Some(hash.to_ascii_lowercase()),
            _ => {}
        }
    }
    None
}

fn locate_plugin_root(pkg: &Path, subdir: Option<&str>) -> Result<PathBuf> {
    if let Some(sd) = subdir {
        let p = safe_join_within(pkg, sd)?;
        if find_manifest_path(&p).is_some() {
            return Ok(p);
        }
        // Archives usually wrap everything in one top-level directory.
        if let Some(only) = single_subdir(pkg) {
            let p2 = safe_join_within(&only, sd)?;
            if find_manifest_path(&p2).is_some() {
                return Ok(p2);
            }
        }
        return Err(IceAgeError::Plugin(format!(
            "no iceage-plugin manifest under {sd:?} in the package"
        )));
    }
    if find_manifest_path(pkg).is_some() {
        return Ok(pkg.to_path_buf());
    }
    if let Some(only) = single_subdir(pkg) {
        if find_manifest_path(&only).is_some() {
            return Ok(only);
        }
    }
    Err(IceAgeError::Plugin(
        "no iceage-plugin.yaml at the package root (add #<subdir> for monorepos)".into(),
    ))
}

fn single_subdir(dir: &Path) -> Option<PathBuf> {
    let entries: Vec<_> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .collect();
    match entries.as_slice() {
        [one] if one.path().is_dir() => Some(one.path()),
        _ => None,
    }
}

fn copy_tree(from: &Path, to: &Path, skip: &[&str]) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if skip.contains(&name.as_str()) {
            continue;
        }
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            return Err(IceAgeError::Security(format!(
                "plugin package contains a symlink: {}",
                entry.path().display()
            )));
        }
        let dst = to.join(&name);
        if ft.is_dir() {
            copy_tree(&entry.path(), &dst, skip)?;
        } else if ft.is_file() {
            std::fs::copy(entry.path(), &dst)?;
        }
    }
    Ok(())
}

/// Safe `.tar.gz` extraction: regular files and directories only, no absolute paths, no `..`,
/// size and entry caps.
pub fn extract_tar_gz(bytes: &[u8], dest: &Path) -> Result<()> {
    let gz = flate2::read::GzDecoder::new(bytes);
    let mut ar = tar::Archive::new(gz.take(MAX_ARCHIVE_BYTES * 4));
    let mut count = 0usize;
    for entry in ar
        .entries()
        .map_err(|e| IceAgeError::Plugin(format!("invalid plugin archive: {e}")))?
    {
        let mut entry =
            entry.map_err(|e| IceAgeError::Plugin(format!("invalid plugin archive: {e}")))?;
        count += 1;
        if count > MAX_ARCHIVE_ENTRIES {
            return Err(IceAgeError::Security(
                "plugin archive has too many entries".into(),
            ));
        }
        let path = entry
            .path()
            .map_err(|e| IceAgeError::Plugin(format!("invalid archive path: {e}")))?
            .to_string_lossy()
            .replace('\\', "/");
        let et = entry.header().entry_type();
        if path.starts_with("pax_global_header")
            || et.is_pax_global_extensions()
            || et.is_pax_local_extensions()
        {
            continue;
        }
        let rel = path.trim_start_matches("./").trim_end_matches('/');
        if rel.is_empty() {
            continue;
        }
        let target = safe_join_within(dest, rel)?;
        if et.is_dir() {
            std::fs::create_dir_all(&target)?;
        } else if et.is_file() {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut out = std::fs::File::create(&target)?;
            std::io::copy(&mut entry, &mut out)?;
        } else {
            return Err(IceAgeError::Security(format!(
                "plugin archive entry {path:?} is not a regular file or directory"
            )));
        }
    }
    Ok(())
}

fn git_command() -> Command {
    let mut c = Command::new("git");
    c.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .kill_on_drop(true);
    c
}

async fn run_git(mut cmd: Command, what: &str) -> Result<String> {
    let out = tokio::time::timeout(Duration::from_secs(180), cmd.output())
        .await
        .map_err(|_| IceAgeError::Plugin(format!("{what} timed out")))?
        .map_err(|e| IceAgeError::Plugin(format!("{what}: git not available: {e}")))?;
    if !out.status.success() {
        return Err(IceAgeError::Plugin(redact_secrets(&format!(
            "{what} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Shallow clone of one tag with line-ending conversion off, so the package digest is the same
/// on every OS. Returns the commit the tag resolved to.
async fn git_clone_tag(url: &str, tag: &str, dest: &Path) -> Result<String> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if dest.exists() {
        std::fs::remove_dir_all(dest)?;
    }
    let mut c = git_command();
    c.args([
        "-c",
        "core.autocrlf=false",
        "-c",
        "core.eol=lf",
        "-c",
        "core.symlinks=false",
        "-c",
        "advice.detachedHead=false",
        "clone",
        "--quiet",
        "--depth",
        "1",
        "--no-tags",
        "--branch",
        tag,
        "--",
        url,
    ])
    .arg(dest);
    run_git(c, &format!("git clone {url} at {tag}")).await?;
    let mut rp = git_command();
    rp.arg("-C").arg(dest).args(["rev-parse", "HEAD"]);
    let commit = run_git(rp, "git rev-parse").await?;
    let _ = std::fs::remove_dir_all(dest.join(".git"));
    Ok(commit)
}

async fn git_ls_remote_tags(url: &str) -> Result<Vec<String>> {
    let mut c = git_command();
    c.args(["ls-remote", "--tags", "--refs", "--", url]);
    let out = run_git(c, &format!("git ls-remote {url}")).await?;
    Ok(out
        .lines()
        .filter_map(|l| l.split_whitespace().nth(1))
        .filter_map(|r| r.strip_prefix("refs/tags/"))
        .map(str::to_string)
        .collect())
}

fn verify_package_signature(root: &Path, digest: &str, key_hex: &str) -> Result<()> {
    let sig_path = root.join(SIGNATURE_FILE);
    let sig_hex = std::fs::read_to_string(&sig_path).map_err(|_| {
        IceAgeError::Security(format!(
            "manifest declares publisher.key but the package has no {SIGNATURE_FILE}"
        ))
    })?;
    let vk = validate_pubkey_hex(key_hex)?;
    let raw = hex::decode(sig_hex.trim())
        .map_err(|_| IceAgeError::Security(format!("{SIGNATURE_FILE} is not hex")))?;
    let bytes: [u8; 64] = raw
        .try_into()
        .map_err(|_| IceAgeError::Security(format!("{SIGNATURE_FILE} must be 64 bytes")))?;
    let digest_bytes = hex::decode(digest.trim_start_matches("sha256:"))
        .map_err(|_| IceAgeError::Plugin("bad digest".into()))?;
    vk.verify(&digest_bytes, &Signature::from_bytes(&bytes))
        .map_err(|_| {
            IceAgeError::Security(
                "package signature does not verify against publisher.key (files were changed after signing, or the wrong key signed it)".into(),
            )
        })
}

// ---------------------------------------------------------------------------
// Author tooling: pack, sign, keygen
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackResult {
    pub plugin_id: String,
    pub version: String,
    pub archive: String,
    pub archive_sha256: String,
    pub digest: String,
    pub signed: bool,
    pub sha256sums: String,
}

fn pack_ignores(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = DEFAULT_PACK_IGNORES.iter().map(|s| s.to_string()).collect();
    if let Ok(raw) = std::fs::read_to_string(dir.join(".iceageignore")) {
        for line in raw.lines() {
            let l = line.trim().trim_matches('/');
            if !l.is_empty() && !l.starts_with('#') {
                out.push(l.to_string());
            }
        }
    }
    out
}

fn copy_filtered(root: &Path, from: &Path, to: &Path, ignores: &[String]) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let rel = entry
            .path()
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let name = entry.file_name().to_string_lossy().to_string();
        if ignores.iter().any(|i| *i == rel || *i == name) || name == SIGNATURE_FILE {
            continue;
        }
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            return Err(IceAgeError::Security(format!(
                "symlink in plugin dir: {rel}"
            )));
        }
        if ft.is_dir() {
            copy_filtered(root, &entry.path(), &to.join(&name), ignores)?;
        } else if ft.is_file() {
            std::fs::copy(entry.path(), to.join(&name))?;
        }
    }
    Ok(())
}

/// Build `<id>-<version>.iceage-plugin.tar.gz` (deterministic: sorted, mtime 0, fixed modes),
/// optionally signed, and add its line to `SHA256SUMS` in `out_dir`. Authors run this in their
/// own release CI; see templates/*/.github/workflows/release.yml.
pub fn pack_plugin(
    dir: &Path,
    out_dir: &Path,
    signing_key_hex: Option<&str>,
) -> Result<PackResult> {
    let (manifest, _) = PluginManifest::load_dir(dir)?;
    manifest.validate_v1()?;
    let tmp = tempfile::TempDir::new()?;
    let stage = tmp
        .path()
        .join(format!("{}-{}", manifest.id, manifest.version));
    copy_filtered(dir, dir, &stage, &pack_ignores(dir))?;
    if let Ok(entry) = safe_join_within(&stage, &manifest.entrypoint) {
        if manifest.parsed_kind()? != iceage_core::plugin::PluginKind::Http && !entry.is_file() {
            return Err(IceAgeError::Plugin(format!(
                "entrypoint {} is missing from the package (build it first, or check .iceageignore)",
                manifest.entrypoint
            )));
        }
    }
    let digest = compute_tree_digest(&stage)?;
    let mut signed = false;
    if let Some(k) = signing_key_hex {
        let sk = signing_key_from_hex(k)?;
        let pubhex = hex::encode(sk.verifying_key().to_bytes());
        let declared = manifest.publisher.as_ref().and_then(|p| p.key.clone());
        if declared.as_deref().map(str::to_ascii_lowercase) != Some(pubhex.clone()) {
            return Err(IceAgeError::Plugin(format!(
                "set publisher.key: {pubhex} in the manifest before signing with this key"
            )));
        }
        let d = hex::decode(digest.trim_start_matches("sha256:")).expect("hex digest");
        let sig = sk.sign(&d);
        std::fs::write(stage.join(SIGNATURE_FILE), hex::encode(sig.to_bytes()))?;
        signed = true;
    } else if manifest
        .publisher
        .as_ref()
        .and_then(|p| p.key.as_ref())
        .is_some()
    {
        return Err(IceAgeError::Plugin(
            "the manifest declares publisher.key, so the package must be signed (--signing-key-file)".into(),
        ));
    }

    std::fs::create_dir_all(out_dir)?;
    let name = format!("{}-{}{PACKAGE_SUFFIX}", manifest.id, manifest.version);
    let archive_path = out_dir.join(&name);
    {
        let file = std::fs::File::create(&archive_path)?;
        let gz = flate2::GzBuilder::new()
            .mtime(0)
            .write(file, flate2::Compression::best());
        let mut builder = tar::Builder::new(gz);
        let mut files = Vec::new();
        collect_all(&stage, &stage, &mut files)?;
        files.sort();
        let top = stage.file_name().unwrap().to_string_lossy().to_string();
        for rel in files {
            let data = std::fs::read(stage.join(&rel))?;
            let mut header = tar::Header::new_ustar();
            header.set_size(data.len() as u64);
            header.set_mode(if rel.ends_with(".sh") || rel.ends_with(".py") {
                0o755
            } else {
                0o644
            });
            header.set_mtime(0);
            header.set_uid(0);
            header.set_gid(0);
            header.set_entry_type(tar::EntryType::Regular);
            builder
                .append_data(&mut header, format!("{top}/{rel}"), data.as_slice())
                .map_err(|e| IceAgeError::Plugin(format!("tar write failed: {e}")))?;
        }
        let gz = builder
            .into_inner()
            .map_err(|e| IceAgeError::Plugin(format!("tar finish failed: {e}")))?;
        gz.finish()
            .map_err(|e| IceAgeError::Plugin(format!("gzip finish failed: {e}")))?;
    }
    let bytes = std::fs::read(&archive_path)?;
    let archive_sha256 = hex::encode(Sha256::digest(&bytes));
    let sums_path = out_dir.join("SHA256SUMS");
    let mut lines: BTreeMap<String, String> = BTreeMap::new();
    if let Ok(existing) = std::fs::read_to_string(&sums_path) {
        for l in existing.lines() {
            if let Some((h, f)) = l.split_once("  ") {
                lines.insert(f.trim().to_string(), h.trim().to_string());
            }
        }
    }
    lines.insert(name.clone(), archive_sha256.clone());
    let sums: String = lines.iter().map(|(f, h)| format!("{h}  {f}\n")).collect();
    std::fs::write(&sums_path, &sums)?;
    Ok(PackResult {
        plugin_id: manifest.id,
        version: manifest.version,
        archive: archive_path.to_string_lossy().to_string(),
        archive_sha256,
        digest,
        signed,
        sha256sums: sums_path.to_string_lossy().to_string(),
    })
}

fn collect_all(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let p = entry.path();
        if entry.file_type()?.is_dir() {
            collect_all(root, &p, out)?;
        } else {
            out.push(
                p.strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
        }
    }
    Ok(())
}

/// New Ed25519 keypair for a plugin publisher: `(private_hex, public_hex)`.
pub fn generate_publisher_key() -> (String, String) {
    let sk = ed25519_dalek::SigningKey::generate(&mut rand::rngs::OsRng);
    (
        hex::encode(sk.to_bytes()),
        hex::encode(sk.verifying_key().to_bytes()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sources() {
        assert_eq!(
            parse_source("github:acme/iceage-soda@v1.2.0").unwrap(),
            PluginSource::GitHub {
                owner: "acme".into(),
                repo: "iceage-soda".into(),
                tag: "v1.2.0".into(),
                subdir: None
            }
        );
        assert!(
            parse_source("github:acme/iceage-soda").is_err(),
            "tag required"
        );
        assert_eq!(
            parse_source("github:javaids33/iceage@v0.2.0#examples/plugins/x")
                .unwrap()
                .subdir(),
            Some("examples/plugins/x")
        );
        match parse_source("git+file:///C:/repos/p.git@v0.1.0").unwrap() {
            PluginSource::Git { url, tag, .. } => {
                assert_eq!(url, "file:///C:/repos/p.git");
                assert_eq!(tag, "v0.1.0");
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            parse_source("https://github.com/a/b.git@v1.0.0").unwrap(),
            PluginSource::Git { .. }
        ));
        assert!(matches!(
            parse_source("https://example.com/r/p-1.0.0.iceage-plugin.tar.gz").unwrap(),
            PluginSource::Url { .. }
        ));
        assert!(parse_source("https://example.com/plugin.wasm").is_err());
        assert!(matches!(
            parse_source("soda-core").unwrap(),
            PluginSource::Registry { .. }
        ));
        assert!(parse_source("github:a/b@v1#../../etc").is_err());
        let gh = parse_source("github:a/b@v1.0.0#p").unwrap();
        assert_eq!(
            gh.with_tag("v1.1.0").unwrap().display(),
            "github:a/b@v1.1.0#p"
        );
    }

    #[test]
    fn checksums_and_tags() {
        let sums = "abc123  other.tar.gz\nDEADBEEF  p-1.0.0.iceage-plugin.tar.gz\n";
        assert_eq!(
            checksum_for(sums, "p-1.0.0.iceage-plugin.tar.gz").as_deref(),
            Some("deadbeef")
        );
        assert!(checksum_for(sums, "missing").is_none());
        let tags: Vec<String> = ["v0.1.0", "v0.2.0", "v0.10.0", "v0.2.0-rc1", "junk"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(newer_tags(&tags, "v0.2.0"), vec!["v0.10.0"]);
        assert_eq!(
            newer_tags(&tags, "v0.1.0"),
            vec!["v0.2.0", "v0.10.0", "v0.2.0-rc1"]
        );
    }

    #[test]
    fn registry_index_is_valid() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/index.json");
        let idx: RegistryIndex =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(idx.version, 1);
        validate_index(&idx).unwrap();
    }

    #[test]
    fn registry_entry_source_at_keeps_subdir() {
        let e = RegistryEntry {
            id: "x".into(),
            source: "github:o/r#plugins/x".into(),
            latest: "v1.0.0".into(),
            tier: "community".into(),
            description: String::new(),
            kind: "wasi".into(),
            publisher_key: None,
            homepage: None,
            capabilities: vec![],
        };
        assert_eq!(e.source_at("v1.0.0"), "github:o/r@v1.0.0#plugins/x");
        validate_index(&RegistryIndex {
            version: 1,
            plugins: vec![e],
        })
        .unwrap();
    }
}
