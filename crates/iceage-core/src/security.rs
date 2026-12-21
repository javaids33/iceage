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
        r#"(?i)\b(token|access_token|sas_token|sas|sig|api_key|private_key|password|passwd|secret|sa_key_json|[A-Za-z0-9_]*_(?:secret|token|key|password|passwd))\s*([=:])\s*("[^"]*"|'[^']*'|[^\s,;&]+)"#,
    )
    .expect("valid kv secret regex")
});
static JSON_SECRET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)"(token|access_token|sas_token|sas|sig|api_key|private_key|password|passwd|secret|sa_key_json|dsn|connection_string|[A-Za-z0-9_]*_(?:secret|token|key|password|passwd))"\s*:\s*"([^"]*)""#,
    )
    .expect("valid json secret regex")
});
static BEARER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bBearer\s+[^\s"']+"#).expect("valid bearer regex"));
static BASIC_AUTH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(Authorization\s*[:=]\s*Basic\s+)[^\s"']+"#).expect("valid basic auth regex")
});
static PEM_PRIVATE_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|$)")
        .expect("valid pem private key regex")
});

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
        return Err(IceAgeError::Security(format!("invalid identifier: {name:?}")));
    }
    Ok(name)
}

/// Reject input aliases that could escape the sandbox input directory.
pub fn validate_alias(alias: &str) -> Result<&str> {
    if !ALIAS_RE.is_match(alias) {
        return Err(IceAgeError::Security(format!("invalid input alias: {alias:?}")));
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
        return Err(IceAgeError::Security("empty normalized relative path".into()));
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
            assert!(!scrubbed.contains(secret), "leaked {secret:?} in {scrubbed:?}");
        }
        assert!(scrubbed.contains("AKIAPUBLIC"));
        assert!(scrubbed.contains("Authorization: Basic ***"));
        assert!(scrubbed.contains("Authorization: Bearer ***"));
        assert!(scrubbed.contains("sig=***&ok=1"));
        assert!(!scrubbed.contains("BEGIN RSA PRIVATE KEY"));
    }
}
