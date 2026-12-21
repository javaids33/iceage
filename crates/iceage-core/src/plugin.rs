use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::Result;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginCapability {
    WorkflowAction,
    QualityCheck,
    TableTransform,
    HealthCheck,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    #[serde(rename = "cli_jsonrpc")]
    CliJsonRpc,
    Wasi,
    Http,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginActionDef {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub inputs_schema: serde_json::Value,
}

/// Current plugin contract version. Manifests declare `api_version: 1`; manifests without it are
/// treated as legacy (version 0) and may only be discovered from local directories, never installed.
pub const PLUGIN_API_VERSION: u32 = 1;

/// Filesystem access a plugin may request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilesystemPermission {
    /// No filesystem access (the default).
    #[default]
    None,
    /// Read-only access to the inputs IceAge materialises for the call (declared `data` inputs).
    ReadOnlyInputs,
}

impl FilesystemPermission {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ReadOnlyInputs => "read_only_inputs",
        }
    }
}

/// Permissions a plugin declares in its manifest and an operator approves at install time.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginPermissions {
    /// Hosts the plugin may reach (`host`, `host:port` or `*.domain`). Never a scheme or path.
    #[serde(default)]
    pub network: Vec<String>,
    /// Named secrets IceAge injects (resolved from `ICEAGE_SECRET_<NAME>` on the IceAge host).
    #[serde(default)]
    pub secrets: Vec<String>,
    /// Lifecycle points the plugin may be attached to as a hook.
    #[serde(default)]
    pub hooks: Vec<String>,
    #[serde(default)]
    pub filesystem: FilesystemPermission,
}

impl PluginPermissions {
    /// Human-readable lines, one per permission, for install prompts and audit details.
    pub fn summary_lines(&self) -> Vec<String> {
        let list = |v: &Vec<String>| {
            if v.is_empty() {
                "none".to_string()
            } else {
                v.join(", ")
            }
        };
        vec![
            format!("network:    {}", list(&self.network)),
            format!("secrets:    {}", list(&self.secrets)),
            format!("hooks:      {}", list(&self.hooks)),
            format!("filesystem: {}", self.filesystem.as_str()),
        ]
    }

    /// Permissions present in `self` that `previous` did not grant.
    pub fn added_since(&self, previous: &PluginPermissions) -> PluginPermissions {
        let diff = |a: &Vec<String>, b: &Vec<String>| {
            a.iter()
                .filter(|x| !b.contains(x))
                .cloned()
                .collect::<Vec<_>>()
        };
        PluginPermissions {
            network: diff(&self.network, &previous.network),
            secrets: diff(&self.secrets, &previous.secrets),
            hooks: diff(&self.hooks, &previous.hooks),
            filesystem: if self.filesystem != previous.filesystem
                && self.filesystem != FilesystemPermission::None
            {
                self.filesystem
            } else {
                FilesystemPermission::None
            },
        }
    }

    pub fn is_empty(&self) -> bool {
        self.network.is_empty()
            && self.secrets.is_empty()
            && self.hooks.is_empty()
            && self.filesystem == FilesystemPermission::None
    }

    /// True when `host` (and optional `port`) matches a declared network entry.
    pub fn allows_host(&self, host: &str, port: Option<u16>) -> bool {
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        self.network.iter().any(|entry| {
            let entry = entry.trim().to_ascii_lowercase();
            let (e_host, e_port) = match entry.rsplit_once(':') {
                Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !h.is_empty() => {
                    (h.to_string(), p.parse::<u16>().ok())
                }
                _ => (entry.clone(), None),
            };
            if let Some(ep) = e_port {
                if Some(ep) != port {
                    return false;
                }
            }
            if let Some(suffix) = e_host.strip_prefix("*.") {
                host.ends_with(&format!(".{suffix}"))
            } else {
                e_host == host
            }
        })
    }
}

/// A query IceAge runs on the plugin's behalf and passes in as `inputs.data.<name>`.
/// `{{table}}` is the target on the hook's branch, `{{main_table}}` the target on `main`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDataInput {
    pub name: String,
    pub sql: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// Who publishes a plugin. When `key` (hex Ed25519 public key) is set, every release must carry a
/// valid `iceage-plugin.sig` over the package digest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginPublisher {
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// What was installed, from where, and what the operator approved. Stored with the plugin record
/// and exported by GitOps so another deployment restores byte-identical plugins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginPin {
    /// Source exactly as the operator gave it, with the resolved tag (e.g. `github:org/repo@v1.2.0`).
    pub source: String,
    /// `github` | `git` | `url` | `local`
    pub source_kind: String,
    /// Tag or ref that was installed (empty for local paths).
    #[serde(default)]
    pub version: String,
    /// Version string from the manifest.
    #[serde(default)]
    pub manifest_version: String,
    /// `sha256:<hex>` digest of the package tree (see docs/PLUGINS.md).
    pub digest: String,
    /// SHA-256 of the downloaded archive, when the source was an archive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_sha256: Option<String>,
    /// Git commit the tag resolved to, when the source was a git repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<PluginPublisher>,
    /// The package signature verified against `publisher.key`.
    #[serde(default)]
    pub signature_verified: bool,
    /// `publisher.key` is in this IceAge's trusted keyring (ACTIVE or HISTORICAL_VERIFY_ONLY).
    #[serde(default)]
    pub publisher_trusted: bool,
    /// Permissions the operator approved. The runtime enforces these, not the manifest on disk.
    #[serde(default)]
    pub permissions: PluginPermissions,
    #[serde(default)]
    pub approved_by: String,
    #[serde(default)]
    pub installed_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: PluginKind,
    #[serde(default)]
    pub description: String,
    pub entrypoint: String,
    #[serde(default)]
    pub capabilities: Vec<PluginCapability>,
    #[serde(default)]
    pub actions: Vec<PluginActionDef>,
    #[serde(default)]
    pub enabled: bool,
    /// 0 for legacy manifests without `api_version`.
    #[serde(default)]
    pub api_version: u32,
    #[serde(default)]
    pub permissions: PluginPermissions,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub data_inputs: Vec<PluginDataInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<PluginPin>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginActionRequest {
    pub plugin_id: String,
    pub action: String,
    #[serde(default)]
    pub inputs: serde_json::Value,
    #[serde(default)]
    pub context: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCheckResult {
    pub name: String,
    pub ok: bool,
    #[serde(default)]
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginActionResponse {
    pub status: String, // "passed" | "failed"
    #[serde(default)]
    pub logs: Vec<String>,
    #[serde(default)]
    pub artifacts: serde_json::Value,
    #[serde(default)]
    pub checks: Vec<PluginCheckResult>,
}

#[async_trait]
pub trait PluginExecutor: Send + Sync {
    async fn list_plugins(&self) -> Result<Vec<PluginInfo>>;
    async fn execute_action(&self, req: PluginActionRequest) -> Result<PluginActionResponse>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_host_matching_and_diff() {
        let p = PluginPermissions {
            network: vec![
                "hooks.slack.com".into(),
                "*.example.org".into(),
                "127.0.0.1:9000".into(),
            ],
            ..Default::default()
        };
        assert!(p.allows_host("hooks.slack.com", Some(443)));
        assert!(p.allows_host("HOOKS.SLACK.COM", None));
        assert!(p.allows_host("api.example.org", Some(443)));
        assert!(!p.allows_host("example.org", Some(443)));
        assert!(!p.allows_host("evil-slack.com", Some(443)));
        assert!(p.allows_host("127.0.0.1", Some(9000)));
        assert!(!p.allows_host("127.0.0.1", Some(9001)));

        let old = PluginPermissions {
            network: vec!["hooks.slack.com".into()],
            ..Default::default()
        };
        let added = p.added_since(&old);
        assert_eq!(added.network, vec!["*.example.org", "127.0.0.1:9000"]);
        assert!(old.added_since(&p).is_empty());
    }

    #[test]
    fn plugin_kind_cli_jsonrpc_serde_matches_spec() {
        assert_eq!(
            serde_json::to_string(&PluginKind::CliJsonRpc).unwrap(),
            "\"cli_jsonrpc\""
        );
        let parsed: PluginKind = serde_json::from_str("\"cli_jsonrpc\"").unwrap();
        assert_eq!(parsed, PluginKind::CliJsonRpc);
        assert_eq!(
            serde_json::to_string(&PluginKind::Wasi).unwrap(),
            "\"wasi\""
        );
        assert_eq!(
            serde_json::to_string(&PluginKind::Http).unwrap(),
            "\"http\""
        );
    }
}
