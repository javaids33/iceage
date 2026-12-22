use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::error::{IceAgeError, Result};

static IDENT_PART_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").expect("valid ident regex"));
static ALIAS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_-]*$").expect("valid alias regex"));

static URI_CRED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)([a-z][a-z0-9+.-]*://[^:/@\s]+:)([^@\s]+)(@)").expect("valid uri cred regex")
});
static KV_SECRET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\b(token|access_token|sas_token|sas|sig|api_key|private_key|password|passwd|secret|sa_key_json|[A-Za-z0-9_]*_(?:secret|token|key|password|passwd))\s*([=:])\s*("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\s,;&]+)"#,
    )
    .expect("valid kv secret regex")
});
static JSON_SECRET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)"(token|access_token|sas_token|sas|sig|api_key|private_key|password|passwd|secret|sa_key_json|dsn|connection_string|[A-Za-z0-9_]*_(?:secret|token|key|password|passwd))"\s*:\s*"([^"]*)""#,
    )
    .expect("valid json secret regex")
});
// Horizontal whitespace only: a YAML value `auth_type: bearer` followed by a newline is a
// catalog auth type, not a token, and must not trip the GitOps leak guard.
static BEARER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bBearer[ \t]+[^\s"']+"#).expect("valid bearer regex"));
static BASIC_AUTH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(Authorization\s*[:=]\s*Basic\s+)[^\s"']+"#)
        .expect("valid basic auth regex")
});
static PEM_PRIVATE_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|$)",
    )
    .expect("valid pem private key regex")
});
static PAT_RAW_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\biceage_pat_[A-Za-z0-9_-]{8,}\b").expect("valid pat regex"));
static WHSEC_RAW_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bwhsec_[A-Za-z0-9_-]{8,}\b").expect("valid whsec regex"));

/// Reject SQL/branch/column names containing quotes, semicolons, spaces, or traversal.
pub fn validate_identifier(name: &str, allow_dotted: bool) -> Result<&str> {
    if name.is_empty() {
        return Err(IceAgeError::Security("empty identifier".into()));
    }
    let parts: Vec<&str> = if allow_dotted {
        name.split('.').collect()
    } else {
        vec![name]
    };
    if parts.is_empty() || parts.iter().any(|p| !IDENT_PART_RE.is_match(p)) {
        return Err(IceAgeError::Security(format!(
            "invalid identifier: {name:?}"
        )));
    }
    Ok(name)
}

/// Reject input aliases that could escape the sandbox input directory.
pub fn validate_alias(alias: &str) -> Result<&str> {
    if !ALIAS_RE.is_match(alias) {
        return Err(IceAgeError::Security(format!(
            "invalid input alias: {alias:?}"
        )));
    }
    Ok(alias)
}

/// Safely join `rel_path` inside `root`, rejecting traversal, absolute paths,
/// NUL bytes, Windows drive prefixes, and symlinks escaping `root`.
pub fn safe_join_within(root: &Path, rel_path: &str) -> Result<PathBuf> {
    if rel_path.is_empty() {
        return Err(IceAgeError::Security("empty relative path".into()));
    }
    if rel_path.contains('\0') || rel_path.contains('\\') {
        return Err(IceAgeError::Security(format!(
            "illegal character in relative path: {rel_path:?}"
        )));
    }
    let rel = Path::new(rel_path);
    if rel.is_absolute() {
        return Err(IceAgeError::Security(format!(
            "absolute path not allowed: {rel_path:?}"
        )));
    }
    let mut clean = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(IceAgeError::Security(format!(
                    "path traversal rejected: {rel_path:?}"
                )));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(IceAgeError::Security(
            "empty normalized relative path".into(),
        ));
    }

    let joined = root.join(&clean);
    if root.exists() {
        let canon_root = root.canonicalize()?;
        // Walk up to the deepest existing ancestor to catch symlink escapes even for new targets.
        let mut probe = joined.as_path();
        while !probe.exists() {
            match probe.parent() {
                Some(p) => probe = p,
                None => break,
            }
        }
        if probe.exists() {
            let canon_probe = probe.canonicalize()?;
            if !canon_probe.starts_with(&canon_root) {
                return Err(IceAgeError::Security(format!(
                    "symlink escape rejected for {rel_path:?}"
                )));
            }
        }
    }
    Ok(joined)
}

/// Scrub credentials, tokens, passwords, and connection-string secrets from logs/APIs.
pub fn redact_secrets(text: &str) -> String {
    let s = URI_CRED_RE.replace_all(text, "${1}***${3}");
    let s = BASIC_AUTH_RE.replace_all(&s, "${1}***");
    let s = BEARER_RE.replace_all(&s, "Bearer ***");
    let s = JSON_SECRET_RE.replace_all(&s, "\"$1\":\"***\"");
    let s = PEM_PRIVATE_KEY_RE.replace_all(&s, "***");
    let s = KV_SECRET_RE.replace_all(&s, "$1$2***");
    s.into_owned()
}

/// Mask the secrets in a webhook-style URL for API responses: the userinfo password and the
/// values of query parameters whose key looks like a secret (`token`, `key`, `sig`, `signature`,
/// `secret`, `password`, `apikey`/`api_key`, `access_token`; case-insensitive). The scheme, host,
/// path and other parameters stay visible. The stored URL is never changed by this.
pub fn mask_url_secrets(url: &str) -> String {
    let masked = URI_CRED_RE.replace_all(url, "${1}***${3}").into_owned();
    let (before_frag, frag) = match masked.find('#') {
        Some(i) => (&masked[..i], &masked[i..]),
        None => (masked.as_str(), ""),
    };
    let Some((base, query)) = before_frag.split_once('?') else {
        return masked;
    };
    let query = query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((k, _)) if is_secret_query_key(k) => format!("{k}=***"),
            _ => pair.to_string(),
        })
        .collect::<Vec<_>>()
        .join("&");
    format!("{base}?{query}{frag}")
}

/// First 8 hex chars of the SHA-256 of a webhook URL, used to tell masked webhooks apart.
pub fn webhook_url_fingerprint(url: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(url.as_bytes()))[..8].to_string()
}

/// Mask a webhook URL for API responses. Chat webhooks (Slack, Teams) carry the secret in the
/// path, so only scheme, host and port stay visible, followed by `/…#fp=<fingerprint>`.
pub fn mask_webhook_url(url: &str) -> String {
    let fp = webhook_url_fingerprint(url);
    let origin = url.split_once("://").map(|(scheme, rest)| {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..end];
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        format!("{scheme}://{host}")
    });
    format!("{}/…#fp={fp}", origin.unwrap_or_else(|| "***".to_string()))
}

/// True when `submitted` is the masked form of `stored` (exact, or the same fingerprint behind
/// a `/…#fp=` suffix), so an edit that echoes the masked URL keeps the stored one.
pub fn is_masked_webhook_form_of(submitted: &str, stored: &str) -> bool {
    let submitted = submitted.trim();
    if submitted == mask_webhook_url(stored) {
        return true;
    }
    submitted
        .rsplit_once("/…#fp=")
        .is_some_and(|(_, fp)| fp == webhook_url_fingerprint(stored))
}

fn is_secret_query_key(key: &str) -> bool {
    let norm: String = key
        .to_ascii_lowercase()
        .chars()
        .filter(|c| *c != '_' && *c != '-')
        .collect();
    matches!(
        norm.as_str(),
        "token" | "key" | "sig" | "signature" | "secret" | "password" | "apikey" | "accesstoken"
    )
}

pub fn is_sensitive_key_name(key: &str) -> bool {
    let k = key.trim().to_ascii_lowercase();
    if matches!(
        k.as_str(),
        "public_key_hex"
            | "key_id"
            | "access_key_id"
            | "external_key_ref"
            | "signing_key_id"
            | "provider"
            | "algorithm"
            | "auth_type"
            | "token_url"
            | "token_type"
            | "fencing_token"
    ) {
        return false;
    }
    matches!(
        k.as_str(),
        "secret"
            | "password"
            | "passwd"
            | "token"
            | "access_token"
            | "sas_token"
            | "sas"
            | "sig"
            | "api_key"
            | "private_key"
            | "private_key_hex"
            | "secret_access_key"
            | "client_secret"
            | "sa_key_json"
            | "dsn"
            | "connection_string"
            | "webhook_secret"
            | "vault_token"
            | "authorization"
    ) || k.ends_with("_secret")
        || k.ends_with("_token")
        || k.ends_with("_password")
        || k.ends_with("_passwd")
        || k.ends_with("_private_key")
        || k.ends_with("_api_key")
}

pub fn sanitize_env_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_us = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
            prev_us = false;
        } else if !prev_us && !out.is_empty() {
            out.push('_');
            prev_us = true;
        }
    }
    out.trim_matches('_').to_string()
}

fn is_placeholder_or_masked(val: &str) -> bool {
    let t = val.trim();
    t.is_empty()
        || t == "***"
        || t == "null"
        || t == "~"
        || t == "{}"
        || t == "[]"
        || t.eq_ignore_ascii_case("true")
        || t.eq_ignore_ascii_case("false")
        || (t.starts_with("${ICEAGE_SECRET_") && t.ends_with('}'))
}

/// Recursively scrub all secret fields, URI passwords, Bearer tokens, and PEM keys from a JSON
/// value into `${ICEAGE_SECRET_<VAR>}` placeholders suitable for GitOps export.
/// Populates `collected_vars` with `<VAR_NAME> -> description` (never storing the raw secret!).
pub fn scrub_for_gitops(
    value: &serde_json::Value,
    env_prefix: &str,
    collected_vars: &mut BTreeMap<String, String>,
) -> serde_json::Value {
    let prefix = sanitize_env_segment(env_prefix);
    match value {
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                let seg = sanitize_env_segment(k);
                let next_prefix = if prefix.is_empty() {
                    seg.clone()
                } else if seg.is_empty() {
                    prefix.clone()
                } else {
                    format!("{prefix}_{seg}")
                };

                if is_sensitive_key_name(k) {
                    match v {
                        serde_json::Value::Null => {
                            out.insert(k.clone(), serde_json::Value::Null);
                        }
                        serde_json::Value::String(s) if s.trim().is_empty() => {
                            out.insert(k.clone(), serde_json::Value::String(String::new()));
                        }
                        serde_json::Value::String(s)
                            if s.trim().starts_with("${ICEAGE_SECRET_")
                                && s.trim().ends_with('}') =>
                        {
                            let t = s.trim();
                            let var_name = t[2..t.len() - 1].to_string();
                            collected_vars
                                .entry(var_name)
                                .or_insert_with(|| format!("Secret value for {k}"));
                            out.insert(k.clone(), serde_json::Value::String(t.to_string()));
                        }
                        _ => {
                            let var_name = format!("ICEAGE_SECRET_{next_prefix}");
                            collected_vars
                                .entry(var_name.clone())
                                .or_insert_with(|| format!("Secret value for {k}"));
                            out.insert(
                                k.clone(),
                                serde_json::Value::String(format!("${{{var_name}}}")),
                            );
                        }
                    }
                } else {
                    out.insert(k.clone(), scrub_for_gitops(v, &next_prefix, collected_vars));
                }
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(arr) => serde_json::Value::Array(
            arr.iter()
                .enumerate()
                .map(|(i, item)| {
                    let next = if prefix.is_empty() {
                        format!("ITEM_{i}")
                    } else {
                        format!("{prefix}_{i}")
                    };
                    scrub_for_gitops(item, &next, collected_vars)
                })
                .collect(),
        ),
        serde_json::Value::String(s) => {
            let mut scrubbed = s.clone();
            if PEM_PRIVATE_KEY_RE.is_match(&scrubbed) {
                let var_name = if prefix.is_empty() {
                    "ICEAGE_SECRET_PRIVATE_KEY".to_string()
                } else {
                    format!("ICEAGE_SECRET_{prefix}_PRIVATE_KEY")
                };
                collected_vars
                    .entry(var_name.clone())
                    .or_insert_with(|| "PEM private key material".to_string());
                scrubbed = PEM_PRIVATE_KEY_RE
                    .replace_all(&scrubbed, regex::NoExpand(&format!("${{{var_name}}}")))
                    .into_owned();
            }
            if URI_CRED_RE.is_match(&scrubbed) {
                let var_name = if prefix.is_empty() {
                    "ICEAGE_SECRET_URI_PASSWORD".to_string()
                } else {
                    format!("ICEAGE_SECRET_{prefix}_PASSWORD")
                };
                let replaced = URI_CRED_RE
                    .replace_all(&scrubbed, |caps: &regex::Captures| {
                        let pass = caps.get(2).map(|m| m.as_str()).unwrap_or("");
                        if is_placeholder_or_masked(pass) {
                            caps.get(0).map(|m| m.as_str()).unwrap_or("").to_string()
                        } else {
                            collected_vars.entry(var_name.clone()).or_insert_with(|| {
                                "Password embedded in connection URI".to_string()
                            });
                            format!("{}${{{}}}{}", &caps[1], var_name, &caps[3])
                        }
                    })
                    .into_owned();
                scrubbed = replaced;
            }
            if PAT_RAW_RE.is_match(&scrubbed) {
                let var_name = if prefix.is_empty() {
                    "ICEAGE_SECRET_PAT".to_string()
                } else {
                    format!("ICEAGE_SECRET_{prefix}_PAT")
                };
                collected_vars
                    .entry(var_name.clone())
                    .or_insert_with(|| "IceAge Personal Access Token".to_string());
                scrubbed = PAT_RAW_RE
                    .replace_all(&scrubbed, regex::NoExpand(&format!("${{{var_name}}}")))
                    .into_owned();
            }
            if WHSEC_RAW_RE.is_match(&scrubbed) {
                let var_name = if prefix.is_empty() {
                    "ICEAGE_SECRET_WEBHOOK_SECRET".to_string()
                } else {
                    format!("ICEAGE_SECRET_{prefix}_WEBHOOK_SECRET")
                };
                collected_vars
                    .entry(var_name.clone())
                    .or_insert_with(|| "Webhook HMAC signing secret".to_string());
                scrubbed = WHSEC_RAW_RE
                    .replace_all(&scrubbed, regex::NoExpand(&format!("${{{var_name}}}")))
                    .into_owned();
            }
            if BEARER_RE.is_match(&scrubbed) {
                let var_name = if prefix.is_empty() {
                    "ICEAGE_SECRET_BEARER_TOKEN".to_string()
                } else {
                    format!("ICEAGE_SECRET_{prefix}_BEARER_TOKEN")
                };
                let replaced = BEARER_RE
                    .replace_all(&scrubbed, |caps: &regex::Captures| {
                        let full = caps.get(0).map(|m| m.as_str()).unwrap_or("");
                        let tok = full.split_whitespace().nth(1).unwrap_or("");
                        if is_placeholder_or_masked(tok) {
                            full.to_string()
                        } else {
                            collected_vars
                                .entry(var_name.clone())
                                .or_insert_with(|| "HTTP Bearer token".to_string());
                            format!("Bearer ${{{var_name}}}")
                        }
                    })
                    .into_owned();
                scrubbed = replaced;
            }
            serde_json::Value::String(scrubbed)
        }
        other => other.clone(),
    }
}

/// Whether every `${ICEAGE_SECRET_*}` placeholder in `value` is in a position where
/// `scrub_for_gitops` would have put one on export. Used by GitOps import for non-secret-keyed
/// strings, so import accepts exactly what export produces.
///
/// Each placeholder is swapped for a high-entropy dummy and the string is run through
/// `scrub_for_gitops`; the placeholder is allowed only if the dummy does not survive. A plain
/// dummy covers URI passwords (`scheme://user:<here>@host`) and `Bearer <here>`. PAT-
/// and `whsec_`-shaped dummies are tried only when the placeholder is the whole value, because
/// those patterns match anywhere and would otherwise allow a placeholder in any position.
///
/// Known limit: a URI password position is allowed even when the host is attacker-chosen
/// (`https://evil:${ICEAGE_SECRET_X}@attacker/`). Export would scrub the same position, and an
/// Admin importing a bundle can already put a placeholder in `credentials_json`, so the Admin
/// role boundary, not this check, is the protection against that.
pub fn placeholders_match_export_positions(value: &str) -> bool {
    const OPEN: &str = "${ICEAGE_SECRET_";
    const DUMMY: &str = "Zq9xK2mP7vL4nR8tW3yBd6HcF5";
    let mut from = 0;
    while let Some(rel) = value[from..].find(OPEN) {
        let start = from + rel;
        let Some(end_rel) = value[start..].find('}') else {
            return false;
        };
        let end = start + end_rel + 1;
        let whole = start == 0 && end == value.len();
        let mut shapes = vec![DUMMY.to_string()];
        if whole {
            shapes.push(format!("iceage_pat_{DUMMY}"));
            shapes.push(format!("whsec_{DUMMY}"));
        }
        let ok = shapes.iter().any(|dummy| {
            let probe = format!("{}{}{}", &value[..start], dummy, &value[end..]);
            let mut vars = BTreeMap::new();
            let out = scrub_for_gitops(&serde_json::Value::String(probe), "probe", &mut vars);
            !out.as_str().unwrap_or_default().contains(dummy.as_str())
        });
        if !ok {
            return false;
        }
        from = end;
    }
    true
}

/// Format collected GitOps secret placeholders into a `.env.example` template.
pub fn format_secrets_env_template(vars: &BTreeMap<String, String>) -> String {
    let mut out = String::from(
        "# IceAge GitOps Secrets Template\n# Populate these environment variables before running `iceage gitops import`.\n# NEVER commit real secret values to Git.\n\n",
    );
    if vars.is_empty() {
        out.push_str("# (No external secrets referenced in this deployment snapshot)\n");
        return out;
    }
    for (var, desc) in vars {
        out.push_str(&format!("# {desc}\n{var}=\n\n"));
    }
    out
}

/// Verify that a serialized GitOps export text contains NO raw private keys, raw PATs,
/// unmasked URI passwords, or unmasked JSON/YAML secret values.
pub fn assert_no_raw_secrets(text: &str) -> Result<()> {
    if PEM_PRIVATE_KEY_RE.is_match(text) {
        return Err(IceAgeError::Security(
            "GitOps export blocked: detected raw PEM private key material".into(),
        ));
    }
    if PAT_RAW_RE.is_match(text) {
        return Err(IceAgeError::Security(
            "GitOps export blocked: detected raw iceage_pat_ token".into(),
        ));
    }
    if WHSEC_RAW_RE.is_match(text) {
        return Err(IceAgeError::Security(
            "GitOps export blocked: detected raw webhook secret (whsec_...)".into(),
        ));
    }
    for caps in URI_CRED_RE.captures_iter(text) {
        let pass = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        if !is_placeholder_or_masked(pass) {
            return Err(IceAgeError::Security(
                "GitOps export blocked: detected unmasked password in connection URI".into(),
            ));
        }
    }
    for caps in BEARER_RE.captures_iter(text) {
        let matched = caps.get(0).map(|m| m.as_str()).unwrap_or("");
        let tok = matched.split_whitespace().nth(1).unwrap_or("");
        if !is_placeholder_or_masked(tok) {
            return Err(IceAgeError::Security(
                "GitOps export blocked: detected unmasked Bearer token".into(),
            ));
        }
    }
    for caps in JSON_SECRET_RE.captures_iter(text) {
        let key = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let val = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        if !is_sensitive_key_name(key) {
            continue;
        }
        if !is_placeholder_or_masked(val) {
            return Err(IceAgeError::Security(format!(
                "GitOps export blocked: detected unmasked secret value for JSON field {key:?}"
            )));
        }
    }
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        if let Some((raw_k, raw_v)) = trimmed.split_once(':') {
            let k = raw_k.trim().trim_matches('"').trim_matches('\'');
            if !is_sensitive_key_name(k) {
                continue;
            }
            let v = raw_v
                .trim()
                .trim_end_matches(',')
                .trim()
                .trim_matches('"')
                .trim_matches('\'');
            if is_placeholder_or_masked(v) {
                continue;
            }
            return Err(IceAgeError::Security(format!(
                "GitOps export blocked: detected unmasked secret value for field {k:?}"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn identifier_and_alias_validation() {
        assert!(validate_identifier("iot.anomalies", true).is_ok());
        assert!(validate_identifier("col_1", false).is_ok());
        assert!(validate_identifier("iot.anomalies", false).is_err());
        assert!(validate_identifier("bad; DROP TABLE x", true).is_err());
        assert!(validate_identifier("bad`name", true).is_err());
        assert!(validate_identifier("a..b", true).is_err());
        assert!(validate_identifier("", true).is_err());

        assert!(validate_alias("sensor-readings_1").is_ok());
        assert!(validate_alias("../secret").is_err());
        assert!(validate_alias("a/b").is_err());
    }

    #[test]
    fn safe_join_blocks_traversal() {
        let dir = TempDir::new().unwrap();
        assert!(safe_join_within(dir.path(), "sub/file.sql").is_ok());
        assert!(safe_join_within(dir.path(), "../etc/passwd").is_err());
        assert!(safe_join_within(dir.path(), "/etc/passwd").is_err());
        assert!(safe_join_within(dir.path(), "a\\b").is_err());
        assert!(safe_join_within(dir.path(), "a\0b").is_err());
    }

    #[test]
    fn redacts_secrets_from_logs_and_urls() {
        let raw = "Connecting postgres://alice:supersecret@db:5432/app with AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI and Bearer eyJhbGciOiJIUzI1NiJ9 and {\"client_secret\":\"xyz123\"}";
        let scrubbed = redact_secrets(raw);
        assert!(!scrubbed.contains("supersecret"));
        assert!(!scrubbed.contains("wJalrXUtnFEMI"));
        assert!(!scrubbed.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(!scrubbed.contains("xyz123"));
        assert!(scrubbed.contains("postgres://alice:***@db:5432/app"));
        assert!(scrubbed.contains("Bearer ***"));
    }

    #[test]
    fn mask_url_secrets_masks_userinfo_and_secret_query_values() {
        let m = mask_url_secrets(
            "https://svc:hunter2@hooks.example.com/services/T1/B2?Token=abc&x=1&API_KEY=k&sig=s&ok=yes#f",
        );
        assert_eq!(
            m,
            "https://svc:***@hooks.example.com/services/T1/B2?Token=***&x=1&API_KEY=***&sig=***&ok=yes#f"
        );
        assert_eq!(
            mask_url_secrets("http://127.0.0.1:9009/webhook"),
            "http://127.0.0.1:9009/webhook"
        );
        assert_eq!(
            mask_url_secrets("https://h/p?key=1&flag"),
            "https://h/p?key=***&flag"
        );
    }

    #[test]
    fn mask_webhook_url_hides_path_and_credentials() {
        let url = "https://svc:pw@hooks.slack.com:443/services/T1/B2/XXXX?x=1";
        let m = mask_webhook_url(url);
        assert!(m.starts_with("https://hooks.slack.com:443/…#fp="), "{m}");
        for secret in ["XXXX", "pw", "services", "svc"] {
            assert!(!m.contains(secret), "{m}");
        }
        assert_ne!(
            m,
            mask_webhook_url("https://hooks.slack.com:443/services/other")
        );
        assert!(is_masked_webhook_form_of(&m, url));
        assert!(is_masked_webhook_form_of(
            &format!(
                "https://other.example/…#fp={}",
                webhook_url_fingerprint(url)
            ),
            url
        ));
        assert!(!is_masked_webhook_form_of(
            "https://hooks.slack.com:443/…#fp=00000000",
            url
        ));
    }

    #[test]
    fn redacts_expanded_tokens_basic_auth_sas_and_pem_blocks() {
        let raw = concat!(
            "token=tok_val access_token=acc_val sas_token=sas_tok_val sas=sas_val ",
            "api_key=ak_val private_key=pk_val custom_secret=cs_val custom_token=ct_val ",
            "custom_key=ck_val access_key_id=AKIAPUBLIC ",
            "https://acct.blob.core.windows.net/c/b?sv=2022-11-02&ss=b&sig=VerySecretSig%3D&ok=1 ",
            "Authorization: Basic dXNlcjpzZWNyZXQ= ",
            "Authorization: Bearer tok:part1:part2/+= ",
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAsecretkeymaterial\n-----END RSA PRIVATE KEY-----"
        );
        let scrubbed = redact_secrets(raw);
        for secret in [
            "tok_val",
            "acc_val",
            "sas_tok_val",
            "sas_val",
            "ak_val",
            "pk_val",
            "cs_val",
            "ct_val",
            "ck_val",
            "VerySecretSig",
            "dXNlcjpzZWNyZXQ=",
            "tok:part1:part2/+=",
            "part1",
            "part2",
            "MIIEowIBAAKCAQEAsecretkeymaterial",
        ] {
            assert!(
                !scrubbed.contains(secret),
                "leaked {secret:?} in {scrubbed:?}"
            );
        }
        assert!(scrubbed.contains("AKIAPUBLIC"));
        assert!(scrubbed.contains("Authorization: Basic ***"));
        assert!(scrubbed.contains("Authorization: Bearer ***"));
        assert!(scrubbed.contains("sig=***&ok=1"));
        assert!(!scrubbed.contains("BEGIN RSA PRIVATE KEY"));
    }

    #[test]
    fn gitops_scrubbing_and_secret_assertion() {
        let raw = serde_json::json!({
            "access_key_id": "AKIA_PUBLIC_ID",
            "secret_access_key": "super_secret_aws_key",
            "dsn": "postgres://svc:dbpass123@db.internal:5432/iceage",
            "nested": {
                "public_key_hex": "deadbeef",
                "webhook_secret": "whsec_live999999"
            }
        });
        let mut vars = BTreeMap::new();
        let scrubbed = scrub_for_gitops(&raw, "route_prod", &mut vars);
        let serialized = serde_json::to_string_pretty(&scrubbed).unwrap();
        assert!(serialized.contains("AKIA_PUBLIC_ID"));
        assert!(serialized.contains("deadbeef"));
        assert!(!serialized.contains("super_secret_aws_key"));
        assert!(!serialized.contains("dbpass123"));
        assert!(!serialized.contains("whsec_live999999"));
        assert!(serialized.contains("${ICEAGE_SECRET_ROUTE_PROD_SECRET_ACCESS_KEY}"));
        assert!(assert_no_raw_secrets(&serialized).is_ok());

        let env_tmpl = format_secrets_env_template(&vars);
        assert!(env_tmpl.contains("ICEAGE_SECRET_ROUTE_PROD_SECRET_ACCESS_KEY="));

        // Raw secret must be rejected
        assert!(assert_no_raw_secrets("secret_access_key: plain_leaked_key").is_err());
        assert!(assert_no_raw_secrets("token: iceage_pat_abcdef1234567890").is_err());
        assert!(assert_no_raw_secrets(
            "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----"
        )
        .is_err());
        assert!(assert_no_raw_secrets("postgres://user:rawpass@host:5432/db").is_err());
        assert!(
            assert_no_raw_secrets("postgres://user:${ICEAGE_SECRET_DB_PASS}@host:5432/db").is_ok()
        );
    }
}
