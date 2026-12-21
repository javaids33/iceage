//! Tiny JSON templating for declarative (`protocol: webhook`) HTTP plugins.
//!
//! The rules are deliberately small so a plugin author can predict the output without running it:
//!
//! - A string that is exactly `"{{path}}"` becomes the JSON value at `path` (arrays and objects
//!   included). A missing path becomes `null`.
//! - `{{path}}` inside a longer string is replaced with the value as text (strings unquoted).
//!   A missing path becomes the empty string.
//! - `${secret:NAME}` is replaced with the secret value. Only secrets the plugin declared and the
//!   operator approved are available; any other name is an error.
//! - An object `{"$each": "path", "$template": <any>}` becomes an array: `<any>` rendered once per
//!   element of the array at `path`, with `{{item}}` bound to the element.
//!
//! Paths are dot-separated (`context.catalog_id`, `inputs.namespace`, `targets`).

use std::collections::BTreeMap;

use iceage_core::{IceAgeError, Result};
use serde_json::Value;

/// Secrets available to one render, and the values seen (for redaction afterwards).
pub struct SecretScope<'a> {
    pub values: &'a BTreeMap<String, String>,
}

pub fn render(template: &Value, vars: &Value, secrets: &SecretScope<'_>) -> Result<Value> {
    match template {
        Value::String(s) => render_string(s, vars, secrets),
        Value::Array(items) => Ok(Value::Array(
            items
                .iter()
                .map(|v| render(v, vars, secrets))
                .collect::<Result<Vec<_>>>()?,
        )),
        Value::Object(map) => {
            if let Some(path) = map.get("$each").and_then(|v| v.as_str()) {
                let tpl = map.get("$template").ok_or_else(|| {
                    IceAgeError::Plugin("template '$each' needs a '$template'".into())
                })?;
                let list = lookup(vars, path).cloned().unwrap_or(Value::Null);
                let items = match list {
                    Value::Array(a) => a,
                    Value::Null => Vec::new(),
                    other => vec![other],
                };
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    let mut scoped = vars.clone();
                    if let Value::Object(ref mut m) = scoped {
                        m.insert("item".into(), item);
                    }
                    out.push(render(tpl, &scoped, secrets)?);
                }
                return Ok(Value::Array(out));
            }
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                out.insert(k.clone(), render(v, vars, secrets)?);
            }
            Ok(Value::Object(out))
        }
        other => Ok(other.clone()),
    }
}

/// Render a template string to text (used for URLs and header values).
pub fn render_text(template: &str, vars: &Value, secrets: &SecretScope<'_>) -> Result<String> {
    match render_string(template, vars, secrets)? {
        Value::String(s) => Ok(s),
        Value::Null => Ok(String::new()),
        other => Ok(other.to_string()),
    }
}

fn render_string(s: &str, vars: &Value, secrets: &SecretScope<'_>) -> Result<Value> {
    let with_secrets = substitute_secrets(s, secrets)?;
    let trimmed = with_secrets.trim();
    if trimmed.starts_with("{{")
        && trimmed.ends_with("}}")
        && trimmed.matches("{{").count() == 1
    {
        let path = trimmed[2..trimmed.len() - 2].trim();
        return Ok(lookup(vars, path).cloned().unwrap_or(Value::Null));
    }
    let mut out = String::with_capacity(with_secrets.len());
    let mut rest = with_secrets.as_str();
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let path = after[..end].trim();
        match lookup(vars, path) {
            Some(Value::String(v)) => out.push_str(v),
            Some(Value::Null) | None => {}
            Some(v) => out.push_str(&v.to_string()),
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok(Value::String(out))
}

fn substitute_secrets(s: &str, secrets: &SecretScope<'_>) -> Result<String> {
    if !s.contains("${secret:") {
        return Ok(s.to_string());
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("${secret:") {
        out.push_str(&rest[..start]);
        let after = &rest[start + "${secret:".len()..];
        let end = after.find('}').ok_or_else(|| {
            IceAgeError::Plugin("unterminated ${secret:...} placeholder".into())
        })?;
        let name = after[..end].trim();
        let val = secrets.values.get(name).ok_or_else(|| {
            IceAgeError::Plugin(format!(
                "secret {name:?} is not available (declare it under permissions.secrets and set ICEAGE_SECRET_{name})"
            ))
        })?;
        out.push_str(val);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Names referenced as `${secret:NAME}` anywhere in a template value.
pub fn referenced_secrets(template: &Value, out: &mut Vec<String>) {
    match template {
        Value::String(s) => {
            let mut rest = s.as_str();
            while let Some(start) = rest.find("${secret:") {
                let after = &rest[start + "${secret:".len()..];
                let Some(end) = after.find('}') else { break };
                let name = after[..end].trim().to_string();
                if !out.contains(&name) {
                    out.push(name);
                }
                rest = &after[end + 1..];
            }
        }
        Value::Array(a) => a.iter().for_each(|v| referenced_secrets(v, out)),
        Value::Object(m) => m.values().for_each(|v| referenced_secrets(v, out)),
        _ => {}
    }
}

fn lookup<'a>(vars: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = vars;
    for part in path.split('.').filter(|p| !p.is_empty()) {
        cur = match cur {
            Value::Object(m) => m.get(part)?,
            Value::Array(a) => a.get(part.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_values_text_each_and_secrets() {
        let vars = json!({
            "context": {"event": "pr.merged", "catalog_id": "site-a"},
            "targets": ["ns.a", "ns.b"],
            "n": 3
        });
        let mut secrets = BTreeMap::new();
        secrets.insert("TOKEN".to_string(), "s3cr3t".to_string());
        let scope = SecretScope { values: &secrets };
        let tpl = json!({
            "text": "IceAge {{context.event}} on {{context.catalog_id}} ({{n}} rows)",
            "targets": "{{targets}}",
            "missing": "{{nope}}",
            "auth": "Bearer ${secret:TOKEN}",
            "outputs": {"$each": "targets", "$template": {"namespace": "iceage://{{context.catalog_id}}", "name": "{{item}}"}}
        });
        let out = render(&tpl, &vars, &scope).unwrap();
        assert_eq!(out["text"], "IceAge pr.merged on site-a (3 rows)");
        assert_eq!(out["targets"], json!(["ns.a", "ns.b"]));
        assert_eq!(out["missing"], Value::Null);
        assert_eq!(out["auth"], "Bearer s3cr3t");
        assert_eq!(out["outputs"][1]["name"], "ns.b");
        assert_eq!(out["outputs"][0]["namespace"], "iceage://site-a");

        let err = render(&json!("${secret:OTHER}"), &vars, &scope).unwrap_err();
        assert!(err.to_string().contains("OTHER"));

        let mut names = Vec::new();
        referenced_secrets(&tpl, &mut names);
        assert_eq!(names, vec!["TOKEN"]);
    }
}
