//! `iceage plugins test <dir>`: the conformance runner plugin authors run locally and in CI.
//!
//! It checks the manifest against the v1 contract, calls `health_check`, runs every declared
//! action against the fixtures in `<dir>/fixtures/*.json`, and checks each raw response against
//! the response schema in docs/PLUGINS.md. Webhook plugins can be pointed at a built-in capture
//! server so the payload they would send is checked without reaching the real service.
//!
//! Fixture file format:
//! ```json
//! {
//!   "action": "check",
//!   "name": "negative revenue fails",
//!   "inputs": {"data": {"rows": [{"order_id": 1, "revenue": -5}]}},
//!   "context": {"hook_point": "pre-merge", "targets": "plugins_demo.orders"},
//!   "secrets": {"SLACK_WEBHOOK_URL": "{{capture_url}}/services/T000/B000/XXXX"},
//!   "expect": {"status": "failed", "body_has": ["text"]}
//! }
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use iceage_core::plugin::{PluginActionRequest, PluginKind};
use iceage_core::{IceAgeError, Result};
use iceage_storage::db::{PluginRecord, StateDb};

use crate::plugins::{
    compute_tree_digest, kind_to_db_str, PluginManifest, PluginRegistry, SIGNATURE_FILE,
};

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Fixture {
    pub action: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub inputs: Value,
    #[serde(default)]
    pub context: BTreeMap<String, String>,
    #[serde(default)]
    pub secrets: BTreeMap<String, String>,
    #[serde(default)]
    pub expect: FixtureExpect,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct FixtureExpect {
    /// `passed` (default) or `failed`.
    #[serde(default)]
    pub status: Option<String>,
    /// The call must fail with an error whose text contains this.
    #[serde(default)]
    pub error_contains: Option<String>,
    /// Webhook plugins: top-level keys the captured request body must have.
    #[serde(default)]
    pub body_has: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConformanceStep {
    pub name: String,
    /// `pass` | `fail` | `skip`
    pub result: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConformanceReport {
    pub plugin_id: String,
    pub dir: String,
    pub digest: String,
    pub passed: bool,
    pub steps: Vec<ConformanceStep>,
    /// Requests webhook plugins sent to the capture server.
    pub captured: Vec<Value>,
}

#[derive(Debug, Clone, Default)]
pub struct ConformanceOptions {
    /// Treat actions without fixtures as failures.
    pub strict: bool,
    /// Directory of fixtures (default `<dir>/fixtures`).
    pub fixtures_dir: Option<PathBuf>,
}

struct Steps(Vec<ConformanceStep>);

impl Steps {
    fn push(&mut self, name: impl Into<String>, result: &str, detail: impl Into<String>) {
        self.0.push(ConformanceStep {
            name: name.into(),
            result: result.into(),
            detail: detail.into(),
        });
    }
    fn failed(&self) -> bool {
        self.0.iter().any(|s| s.result == "fail")
    }
}

/// Check the raw JSON-RPC response line against the v1 response schema.
pub fn check_response_schema(line: &str) -> std::result::Result<Value, String> {
    let v: Value = serde_json::from_str(line.trim()).map_err(|e| format!("not JSON: {e}"))?;
    if v.get("jsonrpc").and_then(|x| x.as_str()) != Some("2.0") {
        return Err("\"jsonrpc\" must be \"2.0\"".into());
    }
    if v.get("id").is_none() {
        return Err("missing \"id\" (echo the request id)".into());
    }
    if let Some(err) = v.get("error") {
        if !err.get("code").map(|c| c.is_i64()).unwrap_or(false)
            || !err.get("message").map(|m| m.is_string()).unwrap_or(false)
        {
            return Err("\"error\" must have integer code and string message".into());
        }
        return Ok(v);
    }
    let r = v.get("result").ok_or("missing \"result\" (or \"error\")")?;
    let status = r
        .get("status")
        .and_then(|s| s.as_str())
        .ok_or("result.status must be a string")?;
    if status != "passed" && status != "failed" {
        return Err(format!(
            "result.status must be passed or failed, got {status:?}"
        ));
    }
    if let Some(logs) = r.get("logs") {
        if !logs
            .as_array()
            .map(|a| a.iter().all(|l| l.is_string()))
            .unwrap_or(false)
        {
            return Err("result.logs must be an array of strings".into());
        }
    }
    if let Some(a) = r.get("artifacts") {
        if !a.is_object() {
            return Err("result.artifacts must be an object".into());
        }
    }
    if let Some(checks) = r.get("checks") {
        let arr = checks.as_array().ok_or("result.checks must be an array")?;
        for c in arr {
            if !c.get("name").map(|n| n.is_string()).unwrap_or(false)
                || !c.get("ok").map(|o| o.is_boolean()).unwrap_or(false)
            {
                return Err("each check needs string \"name\" and boolean \"ok\"".into());
            }
            if let Some(d) = c.get("detail") {
                if !d.is_string() {
                    return Err("check.detail must be a string".into());
                }
            }
        }
    }
    Ok(v)
}

/// Check fixture inputs against an action's `inputs_schema` (`field: type` mapping).
pub fn check_inputs_against_schema(
    schema: &Value,
    inputs: &Value,
) -> std::result::Result<(), String> {
    let Some(schema) = schema.as_object() else {
        return Ok(());
    };
    let Some(inputs) = inputs.as_object() else {
        return Ok(());
    };
    for (field, val) in inputs {
        if field == "data" {
            continue;
        }
        let Some(ty) = schema.get(field).and_then(|t| t.as_str()) else {
            return Err(format!("input {field:?} is not declared in inputs_schema"));
        };
        let ty = ty.trim_end_matches('?');
        let ok = match ty {
            "string" => val.is_string(),
            "boolean" | "bool" => val.is_boolean(),
            "integer" | "int" => val.is_i64() || val.is_u64(),
            "number" | "float" => val.is_number(),
            "object" => val.is_object(),
            "array" => val.is_array(),
            _ => true,
        };
        if !ok {
            return Err(format!("input {field:?} should be {ty}, got {val}"));
        }
    }
    Ok(())
}

type Captured = Arc<Mutex<Vec<Value>>>;

async fn start_capture_server() -> Result<(String, Captured)> {
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::Method;
    let captured: Captured = Arc::new(Mutex::new(Vec::new()));
    async fn handler(State(store): State<Captured>, method: Method, body: Bytes) -> &'static str {
        let parsed: Value = serde_json::from_slice(&body)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&body).to_string()));
        store.lock().unwrap().push(serde_json::json!({
            "method": method.as_str(),
            "body": parsed,
        }));
        "ok"
    }
    let app = axum::Router::new()
        .fallback(handler)
        .with_state(captured.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), captured))
}

fn load_fixtures(dir: &Path) -> Result<Vec<(String, Fixture)>> {
    let mut out = Vec::new();
    if !dir.is_dir() {
        return Ok(out);
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect();
    files.sort();
    for f in files {
        let raw = std::fs::read_to_string(&f)?;
        let fx: Fixture = serde_json::from_str(&raw).map_err(|e| {
            IceAgeError::InvalidInput(format!("fixture {} is invalid: {e}", f.display()))
        })?;
        out.push((f.file_name().unwrap().to_string_lossy().to_string(), fx));
    }
    Ok(out)
}

fn report(
    id: &str,
    dir: &Path,
    digest: String,
    steps: Steps,
    captured: Vec<Value>,
) -> ConformanceReport {
    ConformanceReport {
        plugin_id: id.to_string(),
        dir: dir.display().to_string(),
        digest,
        passed: !steps.failed(),
        steps: steps.0,
        captured,
    }
}

pub async fn run_conformance(dir: &Path, opts: &ConformanceOptions) -> Result<ConformanceReport> {
    let mut steps = Steps(Vec::new());
    let dir = dir
        .canonicalize()
        .map_err(|e| IceAgeError::InvalidInput(format!("{}: {e}", dir.display())))?;
    // Drop the Windows verbatim prefix so paths in the report read normally.
    let dir = PathBuf::from(
        dir.to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_string(),
    );

    // 1. Manifest
    let (manifest, manifest_path) = match PluginManifest::load_dir(&dir) {
        Ok(m) => m,
        Err(e) => {
            steps.push("manifest parses", "fail", e.to_string());
            return Ok(report("", &dir, String::new(), steps, vec![]));
        }
    };
    steps.push(
        "manifest parses",
        "pass",
        manifest_path.display().to_string(),
    );
    match manifest.validate_v1() {
        Ok(()) => steps.push("manifest meets api_version 1", "pass", ""),
        Err(e) => steps.push("manifest meets api_version 1", "fail", e.to_string()),
    }
    let kind = manifest.parsed_kind()?;
    if kind != PluginKind::Http {
        let entry = dir.join(manifest.entrypoint.trim_start_matches("./"));
        if entry.is_file() {
            steps.push("entrypoint exists", "pass", manifest.entrypoint.clone());
        } else {
            steps.push(
                "entrypoint exists",
                "fail",
                format!("{} not found (build it first)", entry.display()),
            );
        }
    }

    // 2. Digest and signature
    let digest = compute_tree_digest(&dir).unwrap_or_else(|e| format!("error: {e}"));
    steps.push("package digest", "pass", digest.clone());
    let key = manifest.publisher.as_ref().and_then(|p| p.key.clone());
    match (key, dir.join(SIGNATURE_FILE).is_file()) {
        (Some(_), false) => steps.push(
            "signature",
            "skip",
            "source tree is unsigned; `iceage plugins pack --signing-key-file` signs the release",
        ),
        (Some(k), true) => {
            let sig = std::fs::read_to_string(dir.join(SIGNATURE_FILE)).unwrap_or_default();
            let ok = verify_sig(&digest, &k, sig.trim());
            steps.push(
                "signature",
                if ok { "pass" } else { "fail" },
                if ok {
                    "verifies against publisher.key"
                } else {
                    "does not verify against publisher.key"
                },
            );
        }
        (None, _) => steps.push("signature", "skip", "no publisher.key (unsigned plugin)"),
    }
    if steps.failed() {
        return Ok(report(&manifest.id, &dir, digest, steps, vec![]));
    }

    // 3. Fixtures, capture server, registry
    let fixtures_dir = opts
        .fixtures_dir
        .clone()
        .unwrap_or_else(|| dir.join("fixtures"));
    let fixtures = load_fixtures(&fixtures_dir)?;
    let (capture_url, captured) = start_capture_server().await?;
    let capture_host = capture_url.trim_start_matches("http://").to_string();

    let db = Arc::new(StateDb::open_in_memory()?);
    db.upsert_plugin(&PluginRecord {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        kind: kind_to_db_str(&kind).to_string(),
        manifest_path: manifest_path.to_string_lossy().to_string(),
        capabilities_json: serde_json::to_value(&manifest.capabilities)?,
        config_json: serde_json::json!({}),
        enabled: true,
        installed_at: chrono::Utc::now().to_rfc3339(),
    })?;

    let mut calls: Vec<(String, Fixture)> = Vec::new();
    let hc: Vec<_> = fixtures
        .iter()
        .filter(|(_, f)| f.action == "health_check")
        .cloned()
        .collect();
    if hc.is_empty() {
        calls.push((
            "default".into(),
            Fixture {
                action: "health_check".into(),
                inputs: serde_json::json!({}),
                ..Default::default()
            },
        ));
    } else {
        calls.extend(hc);
    }
    for a in &manifest.actions {
        if a.name == "health_check" {
            continue;
        }
        let mine: Vec<_> = fixtures
            .iter()
            .filter(|(_, f)| f.action == a.name)
            .cloned()
            .collect();
        if mine.is_empty() {
            steps.push(
                format!("action {}", a.name),
                if opts.strict { "fail" } else { "skip" },
                format!("no fixture in {}", fixtures_dir.display()),
            );
        }
        calls.extend(mine);
    }
    for (file, f) in &fixtures {
        if !manifest.actions.iter().any(|a| a.name == f.action) {
            steps.push(
                format!("fixture {file}"),
                "fail",
                format!("action {:?} is not declared in the manifest", f.action),
            );
        }
    }

    for (file, fx) in calls {
        let Some(def) = manifest.actions.iter().find(|a| a.name == fx.action) else {
            continue;
        };
        let label = format!(
            "{} [{}]",
            fx.action,
            fx.name.clone().unwrap_or_else(|| file.clone())
        );
        if let Err(e) = check_inputs_against_schema(&def.inputs_schema, &fx.inputs) {
            steps.push(format!("{label} inputs"), "fail", e);
            continue;
        }
        let secrets: BTreeMap<String, String> = fx
            .secrets
            .iter()
            .map(|(k, v)| (k.clone(), v.replace("{{capture_url}}", &capture_url)))
            .collect();
        let reg = PluginRegistry::new(db.clone())
            .with_search_dirs(vec![])
            .with_secret_overrides(secrets)
            .with_extra_allowed_hosts(vec![capture_host.clone()]);
        let before = captured.lock().unwrap().len();
        let inputs = if fx.inputs.is_null() {
            serde_json::json!({})
        } else {
            fx.inputs.clone()
        };
        let res = reg
            .execute_raw(&PluginActionRequest {
                plugin_id: manifest.id.clone(),
                action: fx.action.clone(),
                inputs,
                context: fx.context.clone(),
            })
            .await;
        let raw = match res {
            Err(e) => {
                let msg = e.to_string();
                match &fx.expect.error_contains {
                    Some(needle) if msg.contains(needle) => {
                        steps.push(label, "pass", format!("refused as expected: {msg}"))
                    }
                    _ => steps.push(label, "fail", msg),
                }
                continue;
            }
            Ok(raw) => raw,
        };
        if fx.expect.error_contains.is_some() {
            steps.push(label, "fail", "expected an error, the call succeeded");
            continue;
        }
        let v = match check_response_schema(&raw.jsonrpc_line) {
            Ok(v) => v,
            Err(e) => {
                steps.push(label, "fail", format!("response schema: {e}"));
                continue;
            }
        };
        if let Some(err) = v.get("error") {
            steps.push(label, "fail", format!("JSON-RPC error: {err}"));
            continue;
        }
        let status = v["result"]["status"].as_str().unwrap_or("").to_string();
        let want = fx.expect.status.clone().unwrap_or_else(|| "passed".into());
        let mut problems = Vec::new();
        if status != want {
            problems.push(format!("status {status}, expected {want}"));
        }
        if !fx.expect.body_has.is_empty() {
            let caps = captured.lock().unwrap();
            match caps.get(before) {
                None => problems.push("no request reached the capture server".into()),
                Some(c) => {
                    for k in &fx.expect.body_has {
                        if c["body"].get(k).is_none() {
                            problems.push(format!("sent body has no {k:?}"));
                        }
                    }
                }
            }
        }
        let checks = v["result"]["checks"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|c| {
                        format!(
                            "{}={}",
                            c["name"].as_str().unwrap_or(""),
                            if c["ok"].as_bool().unwrap_or(false) {
                                "ok"
                            } else {
                                "FAIL"
                            }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let first_log: String = v["result"]["logs"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|l| l.as_str())
            .unwrap_or("")
            .chars()
            .take(240)
            .collect();
        if problems.is_empty() {
            let mut detail = format!("status {status}");
            if !checks.is_empty() {
                detail.push_str(&format!("; checks: {checks}"));
            }
            if !first_log.is_empty() {
                detail.push_str(&format!("; log: {first_log}"));
            }
            steps.push(label, "pass", detail);
        } else {
            steps.push(label, "fail", problems.join("; "));
        }
    }

    let captured_list = captured.lock().unwrap().clone();
    Ok(report(&manifest.id, &dir, digest, steps, captured_list))
}

fn verify_sig(digest: &str, key_hex: &str, sig_hex: &str) -> bool {
    use ed25519_dalek::{Signature, Verifier};
    let Ok(vk) = iceage_core::keyring::validate_pubkey_hex(key_hex) else {
        return false;
    };
    let Ok(raw) = hex::decode(sig_hex) else {
        return false;
    };
    let Ok(bytes) = <[u8; 64]>::try_from(raw) else {
        return false;
    };
    let Ok(d) = hex::decode(digest.trim_start_matches("sha256:")) else {
        return false;
    };
    vk.verify(&d, &Signature::from_bytes(&bytes)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_schema_checks() {
        assert!(check_response_schema(
            r#"{"jsonrpc":"2.0","id":"1","result":{"status":"passed","logs":["a"],"checks":[{"name":"x","ok":true}]}}"#
        )
        .is_ok());
        assert!(
            check_response_schema(r#"{"jsonrpc":"2.0","id":"1","result":{"status":"ok"}}"#)
                .is_err()
        );
        assert!(check_response_schema(
            r#"{"jsonrpc":"2.0","id":"1","result":{"status":"passed","logs":[1]}}"#
        )
        .is_err());
        assert!(
            check_response_schema(r#"{"jsonrpc":"2.0","result":{"status":"passed"}}"#).is_err()
        );
        assert!(check_response_schema(
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"no"}}"#
        )
        .is_ok());
    }

    #[test]
    fn inputs_schema_checks() {
        let schema = serde_json::json!({"column": "string", "max_change_pct": "number"});
        assert!(
            check_inputs_against_schema(&schema, &serde_json::json!({"column": "revenue"})).is_ok()
        );
        assert!(check_inputs_against_schema(&schema, &serde_json::json!({"column": 3})).is_err());
        assert!(check_inputs_against_schema(&schema, &serde_json::json!({"other": 3})).is_err());
        assert!(check_inputs_against_schema(&schema, &serde_json::json!({"data": {}})).is_ok());
    }
}
