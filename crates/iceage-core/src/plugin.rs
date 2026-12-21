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
