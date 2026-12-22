use std::collections::{BTreeMap, HashSet};

#[cfg(feature = "native")]
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chrono::Utc;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::bundle::{from_job, Bundle};
use crate::error::{IceAgeError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum KeyStatus {
    Active,
    HistoricalVerifyOnly,
    Revoked,
}

impl KeyStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::HistoricalVerifyOnly => "HISTORICAL_VERIFY_ONLY",
            Self::Revoked => "REVOKED",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "ACTIVE" => Ok(Self::Active),
            "HISTORICAL_VERIFY_ONLY" => Ok(Self::HistoricalVerifyOnly),
            "REVOKED" => Ok(Self::Revoked),
            other => Err(IceAgeError::Keyring(format!(
                "unknown key status {other:?}"
            ))),
        }
    }
}

pub const KEY_PROVIDERS: &[&str] = &["local_ed25519", "aws_kms", "gcp_kms", "hashicorp_vault"];

pub const KEY_ALGORITHMS: &[&str] = &["ed25519", "ecdsa_p256_sha256"];

fn default_key_provider() -> String {
    "local_ed25519".to_string()
}

fn default_key_algorithm() -> String {
    "ed25519".to_string()
}

fn default_provider_config() -> serde_json::Value {
    serde_json::json!({})
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedKey {
    pub key_id: String,
    pub public_key_hex: String,
    pub label: String,
    pub owner: String,
    pub status: KeyStatus,
    pub created_at: String,
    #[serde(default)]
    pub rotated_at: Option<String>,
    #[serde(default)]
    pub revoked_at: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default = "default_key_provider")]
    pub provider: String,
    #[serde(default = "default_key_algorithm")]
    pub algorithm: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_key_ref: Option<String>,
    #[serde(default = "default_provider_config")]
    pub provider_config: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyringDoc {
    pub version: u32,
    pub updated_at: String,
    pub keys: Vec<TrustedKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Keyring {
    keys_by_pubkey: BTreeMap<String, TrustedKey>,
}

impl Keyring {
    pub fn new(keys: Vec<TrustedKey>) -> Result<Self> {
        let mut keys_by_pubkey = BTreeMap::new();
        for k in keys {
            if k.algorithm == "ed25519" || k.algorithm.is_empty() {
                validate_pubkey_hex(&k.public_key_hex)?;
            } else if k.public_key_hex.trim().is_empty() {
                return Err(IceAgeError::Keyring("public key cannot be empty".into()));
            }
            keys_by_pubkey.insert(k.public_key_hex.to_lowercase(), k);
        }
        Ok(Self { keys_by_pubkey })
    }

    pub fn keys(&self) -> Vec<TrustedKey> {
        self.keys_by_pubkey.values().cloned().collect()
    }

    pub fn get_by_pubkey(&self, pubkey_hex: &str) -> Option<&TrustedKey> {
        self.keys_by_pubkey.get(&pubkey_hex.to_lowercase())
    }

    pub fn get_by_id(&self, key_id: &str) -> Option<&TrustedKey> {
        self.keys_by_pubkey.values().find(|k| k.key_id == key_id)
    }

    pub fn upsert(&mut self, mut key: TrustedKey) -> Result<()> {
        key.public_key_hex = key.public_key_hex.to_lowercase();
        if key.algorithm == "ed25519" || key.algorithm.is_empty() {
            validate_pubkey_hex(&key.public_key_hex)?;
        }
        self.keys_by_pubkey.insert(key.public_key_hex.clone(), key);
        Ok(())
    }

    pub fn import_public_key(
        &mut self,
        public_key_hex: &str,
        label: impl Into<String>,
        owner: impl Into<String>,
        status: KeyStatus,
    ) -> Result<TrustedKey> {
        self.register_key_with_provider(
            public_key_hex,
            label,
            owner,
            status,
            "local_ed25519",
            "ed25519",
            None,
            serde_json::json!({}),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn register_key_with_provider(
        &mut self,
        public_key_hex: &str,
        label: impl Into<String>,
        owner: impl Into<String>,
        status: KeyStatus,
        provider: &str,
        algorithm: &str,
        external_key_ref: Option<String>,
        provider_config: serde_json::Value,
    ) -> Result<TrustedKey> {
        if !KEY_PROVIDERS.contains(&provider) {
            return Err(IceAgeError::Keyring(format!(
                "unsupported key provider {provider:?} (expected one of {KEY_PROVIDERS:?})"
            )));
        }
        if !KEY_ALGORITHMS.contains(&algorithm) {
            return Err(IceAgeError::Keyring(format!(
                "unsupported key algorithm {algorithm:?} (expected one of {KEY_ALGORITHMS:?})"
            )));
        }
        let pk_norm = public_key_hex.trim().to_lowercase();
        if algorithm == "ed25519" {
            validate_pubkey_hex(&pk_norm)?;
        } else if pk_norm.len() < 16 {
            return Err(IceAgeError::Keyring(
                "external public key hex/material must be at least 16 chars".into(),
            ));
        }
        let key_id: String = pk_norm.chars().take(16).collect();
        let key = TrustedKey {
            key_id,
            public_key_hex: pk_norm.clone(),
            label: label.into(),
            owner: owner.into(),
            status,
            created_at: Utc::now().to_rfc3339(),
            rotated_at: None,
            revoked_at: if status == KeyStatus::Revoked {
                Some(Utc::now().to_rfc3339())
            } else {
                None
            },
            reason: None,
            provider: provider.to_string(),
            algorithm: algorithm.to_string(),
            external_key_ref,
            provider_config,
        };
        self.keys_by_pubkey.insert(pk_norm, key.clone());
        Ok(key)
    }

    /// Generate a new Ed25519 keypair, register it as ACTIVE in the keyring,
    /// and return `(TrustedKey, private_key_hex)`.
    pub fn generate_key(
        &mut self,
        label: impl Into<String>,
        owner: impl Into<String>,
    ) -> Result<(TrustedKey, String)> {
        let signing = SigningKey::generate(&mut OsRng);
        let pub_hex = hex::encode(signing.verifying_key().to_bytes());
        let priv_hex = hex::encode(signing.to_bytes());
        let key = self.import_public_key(&pub_hex, label, owner, KeyStatus::Active)?;
        Ok((key, priv_hex))
    }

    /// Demote an existing key to HISTORICAL_VERIFY_ONLY and generate a fresh ACTIVE replacement.
    pub fn rotate_key(
        &mut self,
        key_id: &str,
        new_label: impl Into<String>,
        owner: impl Into<String>,
    ) -> Result<(TrustedKey, TrustedKey, String)> {
        let pub_hex = self
            .get_by_id(key_id)
            .ok_or_else(|| IceAgeError::NotFound(format!("key {key_id} not found")))?
            .public_key_hex
            .clone();
        let now = Utc::now().to_rfc3339();
        let old = self
            .keys_by_pubkey
            .get_mut(&pub_hex)
            .ok_or_else(|| IceAgeError::NotFound(format!("key {key_id} not found")))?;
        if old.status == KeyStatus::Revoked {
            return Err(IceAgeError::Keyring(format!(
                "cannot rotate revoked key {key_id}"
            )));
        }
        old.status = KeyStatus::HistoricalVerifyOnly;
        old.rotated_at = Some(now);
        let old_cloned = old.clone();
        let (new_key, priv_hex) = self.generate_key(new_label, owner)?;
        Ok((old_cloned, new_key, priv_hex))
    }

    pub fn revoke_key(&mut self, key_id: &str, reason: impl Into<String>) -> Result<TrustedKey> {
        let pub_hex = self
            .get_by_id(key_id)
            .ok_or_else(|| IceAgeError::NotFound(format!("key {key_id} not found")))?
            .public_key_hex
            .clone();
        let entry = self
            .keys_by_pubkey
            .get_mut(&pub_hex)
            .ok_or_else(|| IceAgeError::NotFound(format!("key {key_id} not found")))?;
        entry.status = KeyStatus::Revoked;
        entry.revoked_at = Some(Utc::now().to_rfc3339());
        entry.reason = Some(reason.into());
        Ok(entry.clone())
    }

    pub fn to_doc(&self) -> KeyringDoc {
        KeyringDoc {
            version: 1,
            updated_at: Utc::now().to_rfc3339(),
            keys: self.keys(),
            signature: None,
            signer: None,
        }
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        let doc: KeyringDoc = serde_json::from_slice(bytes)?;
        Self::new(doc.keys)
    }

    pub fn to_json_pretty(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec_pretty(&self.to_doc())?)
    }
}

pub fn validate_pubkey_hex(pubkey_hex: &str) -> Result<VerifyingKey> {
    let raw = hex::decode(pubkey_hex.trim())
        .map_err(|_| IceAgeError::Keyring("invalid hex public key".into()))?;
    let bytes: [u8; 32] = raw
        .try_into()
        .map_err(|_| IceAgeError::Keyring("Ed25519 public key must be 32 bytes".into()))?;
    VerifyingKey::from_bytes(&bytes)
        .map_err(|e| IceAgeError::Keyring(format!("invalid Ed25519 public key: {e}")))
}

pub fn signing_key_from_hex(priv_hex: &str) -> Result<SigningKey> {
    let raw = hex::decode(priv_hex.trim())
        .map_err(|_| IceAgeError::Keyring("invalid hex private key".into()))?;
    let bytes: [u8; 32] = raw
        .try_into()
        .map_err(|_| IceAgeError::Keyring("Ed25519 private key must be 32 bytes".into()))?;
    Ok(SigningKey::from_bytes(&bytes))
}

pub fn public_id(signing_key: &SigningKey) -> String {
    hex::encode(signing_key.verifying_key().to_bytes())
}

/// Sign a bundle matching `exectable/bundle.py::sign`: signs the raw 32-byte SHA-256 digest.
pub fn sign_bundle(bundle: &Bundle, key: &SigningKey) -> Result<BTreeMap<String, String>> {
    let sha_hex = bundle.sha256()?;
    let digest = hex::decode(&sha_hex)
        .map_err(|e| IceAgeError::Keyring(format!("hex decode sha256 failed: {e}")))?;
    let sig = key.sign(&digest);
    let manifest = bundle.manifest()?;

    let mut props = BTreeMap::new();
    props.insert("sha256".to_string(), sha_hex);
    props.insert("version".to_string(), manifest.version);
    props.insert("kind".to_string(), manifest.kind);
    props.insert("signer".to_string(), public_id(key));
    props.insert("signature".to_string(), hex::encode(sig.to_bytes()));
    Ok(props)
}

#[derive(Debug, Clone)]
pub struct VerifiedBundle {
    pub bundle: Bundle,
    pub signer: String,
    pub key_status: KeyStatus,
}

/// Whether the manifest declares `target` (exact match, as `verify_bundle` requires). Shared by
/// the DAG and the server so a signed bundle is only shown as verified for the tables it targets.
pub fn manifest_targets_table(manifest: &crate::bundle::Manifest, target: &str) -> bool {
    manifest.targets().iter().any(|t| t == target)
}

/// Verify bundle bytes + Puffin properties against the keyring, enforcing:
/// 1. SHA-256 matches payload bytes
/// 2. Key status check (`REVOKED` always rejected; `HISTORICAL_VERIFY_ONLY` rejected when `require_active` is true; unknown -> `UNREGISTERED_SIGNER`)
/// 3. Ed25519 signature over raw 32-byte digest
/// 4. Unpack tar in memory
/// 5. Anti-downgrade cross-check of `kind`, `version`, and optional `target_table` against manifest
pub fn verify_bundle(
    payload: &[u8],
    properties: &BTreeMap<String, String>,
    keyring: &Keyring,
    target_table: Option<&str>,
    require_active: bool,
) -> Result<VerifiedBundle> {
    let mut hasher = Sha256::new();
    hasher.update(payload);
    let actual_digest = hasher.finalize();
    let actual_hex = hex::encode(actual_digest);

    let prop_sha = properties.get("sha256").map(String::as_str).unwrap_or("");
    if actual_hex != prop_sha {
        return Err(IceAgeError::untrusted(
            "SHA_MISMATCH",
            "bundle bytes do not match the recorded SHA-256",
        ));
    }

    let signer = properties
        .get("signer")
        .map(String::as_str)
        .unwrap_or("")
        .to_lowercase();
    let key_entry = keyring.get_by_pubkey(&signer).ok_or_else(|| {
        let short = if signer.len() >= 12 {
            &signer[..12]
        } else if signer.is_empty() {
            "none"
        } else {
            &signer
        };
        IceAgeError::untrusted(
            "UNREGISTERED_SIGNER",
            format!("signer {short} is not registered in keyring"),
        )
    })?;

    match key_entry.status {
        KeyStatus::Revoked => {
            return Err(IceAgeError::untrusted(
                "REVOKED_SIGNER",
                format!("signer {} is REVOKED", key_entry.key_id),
            ));
        }
        KeyStatus::HistoricalVerifyOnly if require_active => {
            return Err(IceAgeError::untrusted(
                "HISTORICAL_KEY_FOR_NEW_WRITE",
                format!(
                    "signer {} is HISTORICAL_VERIFY_ONLY and cannot sign new merges",
                    key_entry.key_id
                ),
            ));
        }
        _ => {}
    }

    let vk = validate_pubkey_hex(&signer)
        .map_err(|_| IceAgeError::untrusted("BAD_SIGNATURE", "invalid signer public key"))?;
    let sig_hex = properties
        .get("signature")
        .map(String::as_str)
        .unwrap_or("");
    let sig_raw = hex::decode(sig_hex)
        .map_err(|_| IceAgeError::untrusted("BAD_SIGNATURE", "bad signature hex"))?;
    let sig_bytes: [u8; 64] = sig_raw
        .try_into()
        .map_err(|_| IceAgeError::untrusted("BAD_SIGNATURE", "bad signature length"))?;
    let sig = Signature::from_bytes(&sig_bytes);

    vk.verify(&actual_digest, &sig).map_err(|_| {
        IceAgeError::untrusted("BAD_SIGNATURE", "Ed25519 signature verification failed")
    })?;

    let bundle = Bundle::unpack(payload)?;
    let manifest = bundle.manifest()?;

    if let Some(kind) = properties.get("kind") {
        if kind != &manifest.kind {
            return Err(IceAgeError::untrusted(
                "PROPERTY_MISMATCH",
                format!(
                    "property kind {kind:?} does not match manifest {:?}",
                    manifest.kind
                ),
            ));
        }
    }
    if let Some(version) = properties.get("version") {
        if version != &manifest.version {
            return Err(IceAgeError::untrusted(
                "PROPERTY_MISMATCH",
                format!(
                    "property version {version:?} does not match manifest {:?}",
                    manifest.version
                ),
            ));
        }
    }
    if let Some(target) = target_table {
        if !manifest_targets_table(&manifest, target) {
            return Err(IceAgeError::untrusted(
                "TARGET_MISMATCH",
                format!("target table {target:?} is not declared in bundle manifest"),
            ));
        }
    }

    Ok(VerifiedBundle {
        bundle,
        signer,
        key_status: key_entry.status,
    })
}

/// Cryptographic signature check without keyring lookup (used by DAG inspector to distinguish
/// valid cryptographic signatures from unregistered vs tampered bundles).
pub fn verify_signature_raw(
    payload: &[u8],
    properties: &BTreeMap<String, String>,
) -> Result<String> {
    let mut hasher = Sha256::new();
    hasher.update(payload);
    let actual_digest = hasher.finalize();
    let actual_hex = hex::encode(actual_digest);
    if actual_hex != properties.get("sha256").map(String::as_str).unwrap_or("") {
        return Err(IceAgeError::untrusted("SHA_MISMATCH", "SHA-256 mismatch"));
    }
    let signer = properties
        .get("signer")
        .map(String::as_str)
        .unwrap_or("")
        .to_lowercase();
    let vk = validate_pubkey_hex(&signer)
        .map_err(|_| IceAgeError::untrusted("BAD_SIGNATURE", "invalid signer public key"))?;
    let sig_raw = hex::decode(
        properties
            .get("signature")
            .map(String::as_str)
            .unwrap_or(""),
    )
    .map_err(|_| IceAgeError::untrusted("BAD_SIGNATURE", "bad signature hex"))?;
    let sig_bytes: [u8; 64] = sig_raw
        .try_into()
        .map_err(|_| IceAgeError::untrusted("BAD_SIGNATURE", "bad signature length"))?;
    let sig = Signature::from_bytes(&sig_bytes);
    vk.verify(&actual_digest, &sig)
        .map_err(|_| IceAgeError::untrusted("BAD_SIGNATURE", "bad signature"))?;
    Ok(signer)
}

/// Convenience wrapper matching `exectable/bundle.py::verify` over a raw set of trusted hex pubkeys.
pub fn verify_with_trusted_set(
    payload: &[u8],
    properties: &BTreeMap<String, String>,
    trusted: &HashSet<String>,
) -> Result<Bundle> {
    let keys = trusted
        .iter()
        .map(|pk| TrustedKey {
            key_id: pk.chars().take(16).collect(),
            public_key_hex: pk.to_lowercase(),
            label: "trusted".into(),
            owner: "local".into(),
            status: KeyStatus::Active,
            created_at: String::new(),
            rotated_at: None,
            revoked_at: None,
            reason: None,
            provider: default_key_provider(),
            algorithm: default_key_algorithm(),
            external_key_ref: None,
            provider_config: default_provider_config(),
        })
        .collect();
    let kr = Keyring::new(keys)?;
    Ok(verify_bundle(payload, properties, &kr, None, false)?.bundle)
}

pub fn verify_job(
    job_bytes: &[u8],
    keyring: &Keyring,
    target_table: Option<&str>,
    require_active: bool,
) -> Result<(VerifiedBundle, BTreeMap<String, String>)> {
    let (payload, props) = from_job(job_bytes)?;
    let verified = verify_bundle(&payload, &props, keyring, target_table, require_active)?;
    Ok((verified, props))
}

/// Canonical JSON serialization (sorted keys, compact separators `,` / `:`, UTF-8).
pub fn canonical_json_bytes(value: &serde_json::Value) -> Vec<u8> {
    let sorted = sort_json_value(value);
    serde_json::to_vec(&sorted).unwrap_or_default()
}

fn sort_json_value(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut ordered = serde_json::Map::new();
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            for k in keys {
                ordered.insert(k.clone(), sort_json_value(&map[k]));
            }
            serde_json::Value::Object(ordered)
        }
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(arr.iter().map(sort_json_value).collect())
        }
        other => other.clone(),
    }
}

pub fn sign_keyring_doc(doc: &mut KeyringDoc, key: &SigningKey) -> Result<()> {
    doc.signature = None;
    doc.signer = None;
    let bytes = canonical_json_bytes(&serde_json::to_value(&*doc)?);
    let sig = key.sign(&bytes);
    doc.signer = Some(public_id(key));
    doc.signature = Some(hex::encode(sig.to_bytes()));
    Ok(())
}

pub fn verify_keyring_doc(doc: &KeyringDoc) -> Result<bool> {
    let Some(signer) = &doc.signer else {
        return Ok(false);
    };
    let Some(sig_hex) = &doc.signature else {
        return Ok(false);
    };
    let mut unsigned = doc.clone();
    unsigned.signature = None;
    unsigned.signer = None;
    let bytes = canonical_json_bytes(&serde_json::to_value(&unsigned)?);
    let vk = validate_pubkey_hex(signer)?;
    let sig_raw = hex::decode(sig_hex)
        .map_err(|_| IceAgeError::Keyring("bad keyring signature hex".into()))?;
    let sig_bytes: [u8; 64] = sig_raw
        .try_into()
        .map_err(|_| IceAgeError::Keyring("bad keyring signature length".into()))?;
    let sig = Signature::from_bytes(&sig_bytes);
    Ok(vk.verify(&bytes, &sig).is_ok())
}

/// Real HTTP HashiCorp Vault Transit signing helper using `VAULT_TOKEN` (never persisted to DB).
#[cfg(feature = "native")]
#[derive(Debug, Clone)]
pub struct VaultTransitSigner {
    pub addr: String,
    pub mount: String,
    pub key_name: String,
    pub namespace: Option<String>,
    token: Option<String>,
    http: reqwest::Client,
}

#[cfg(feature = "native")]
impl VaultTransitSigner {
    pub fn new(
        addr: impl Into<String>,
        mount: impl Into<String>,
        key_name: impl Into<String>,
        namespace: Option<String>,
        token: Option<String>,
    ) -> Self {
        Self {
            addr: addr.into().trim_end_matches('/').to_string(),
            mount: mount.into().trim_matches('/').to_string(),
            key_name: key_name.into(),
            namespace,
            token,
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(15))
                .build()
                .expect("reqwest client"),
        }
    }

    pub fn from_trusted_key(key: &TrustedKey) -> Result<Self> {
        if key.provider != "hashicorp_vault" {
            return Err(IceAgeError::Keyring(format!(
                "key '{}' uses provider '{}', expected 'hashicorp_vault'",
                key.key_id, key.provider
            )));
        }
        let addr = key
            .provider_config
            .get("addr")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| std::env::var("VAULT_ADDR").ok())
            .ok_or_else(|| {
                IceAgeError::Keyring(
                    "HashiCorp Vault addr missing (set provider_config.addr or VAULT_ADDR)".into(),
                )
            })?;
        let mount = key
            .provider_config
            .get("mount")
            .and_then(|v| v.as_str())
            .unwrap_or("transit")
            .to_string();
        let key_name = key
            .external_key_ref
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                IceAgeError::Keyring("Vault Transit key missing external_key_ref".into())
            })?
            .to_string();
        let namespace = key
            .provider_config
            .get("namespace")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| std::env::var("VAULT_NAMESPACE").ok());
        let token = std::env::var("VAULT_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty());
        Ok(Self::new(addr, mount, key_name, namespace, token))
    }

    /// Sign a 32-byte SHA-256 digest via HashiCorp Vault Transit `/v1/{mount}/sign/{key_name}`
    /// and return lowercase hex signature bytes.
    pub async fn sign_digest(&self, digest_bytes: &[u8]) -> Result<String> {
        let token = self.token.as_deref().ok_or_else(|| {
            IceAgeError::Keyring(
                "VAULT_TOKEN environment variable is required for Vault Transit signing".into(),
            )
        })?;
        let url = format!("{}/v1/{}/sign/{}", self.addr, self.mount, self.key_name);
        let mut req =
            self.http
                .post(&url)
                .header("X-Vault-Token", token)
                .json(&serde_json::json!({
                    "input": B64.encode(digest_bytes),
                    "prehashed": true,
                }));
        if let Some(ref ns) = self.namespace {
            req = req.header("X-Vault-Namespace", ns);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| IceAgeError::Keyring(format!("Vault Transit request failed: {e}")))?;
        let status = resp.status();
        let body_text = resp
            .text()
            .await
            .map_err(|e| IceAgeError::Keyring(format!("Vault Transit read failed: {e}")))?;
        if !status.is_success() {
            return Err(IceAgeError::Keyring(format!(
                "Vault Transit HTTP {}: {}",
                status.as_u16(),
                crate::security::redact_secrets(&body_text)
            )));
        }
        let val: serde_json::Value = serde_json::from_str(&body_text)?;
        let raw_sig = val
            .pointer("/data/signature")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                IceAgeError::Keyring("Vault Transit response missing data.signature".into())
            })?;
        let b64_part = raw_sig.rsplit(':').next().unwrap_or(raw_sig);
        let sig_bytes = B64.decode(b64_part.trim().as_bytes()).map_err(|e| {
            IceAgeError::Keyring(format!("invalid base64 signature from Vault: {e}"))
        })?;
        Ok(hex::encode(sig_bytes))
    }

    /// Sign an IceAge bundle via Vault Transit and produce Puffin blob properties.
    pub async fn sign_bundle(
        &self,
        bundle: &Bundle,
        key: &TrustedKey,
    ) -> Result<BTreeMap<String, String>> {
        let sha_hex = bundle.sha256()?;
        let digest = hex::decode(&sha_hex)
            .map_err(|e| IceAgeError::Keyring(format!("hex decode sha256 failed: {e}")))?;
        let sig_hex = self.sign_digest(&digest).await?;
        let manifest = bundle.manifest()?;

        let mut props = BTreeMap::new();
        props.insert("sha256".to_string(), sha_hex);
        props.insert("version".to_string(), manifest.version);
        props.insert("kind".to_string(), manifest.kind);
        props.insert("signer".to_string(), key.public_key_hex.to_lowercase());
        props.insert("signature".to_string(), sig_hex);
        props.insert("signer_provider".to_string(), key.provider.clone());
        if let Some(ref ext) = key.external_key_ref {
            props.insert("external_key_ref".to_string(), ext.clone());
        }
        Ok(props)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::to_job;

    fn sample_bundle() -> Bundle {
        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".to_string(),
            br#"{"name":"demo","version":"1.0.0","kind":"sql","target":"iot.out","entrypoint":"q.sql"}"#.to_vec(),
        );
        files.insert("q.sql".to_string(), b"SELECT 1".to_vec());
        Bundle::new(files).unwrap()
    }

    #[test]
    fn keyring_states_and_anti_downgrade() {
        let mut kr = Keyring::default();
        let (k1, priv1) = kr.generate_key("ci-1", "team@iceage").unwrap();
        let sk1 = signing_key_from_hex(&priv1).unwrap();
        let bundle = sample_bundle();
        let props = sign_bundle(&bundle, &sk1).unwrap();
        let packed = bundle.pack().unwrap();

        // Active key passes both historical and active-required verification
        let v = verify_bundle(&packed, &props, &kr, Some("iot.out"), true).unwrap();
        assert_eq!(v.key_status, KeyStatus::Active);

        // Wrong target rejected
        assert!(verify_bundle(&packed, &props, &kr, Some("iot.other"), true).is_err());

        // Tampered kind property rejected (anti-downgrade)
        let mut downgraded = props.clone();
        downgraded.insert("kind".into(), "wasm".into());
        assert!(verify_bundle(&packed, &downgraded, &kr, Some("iot.out"), true).is_err());

        // Rotate: k1 becomes HISTORICAL_VERIFY_ONLY
        let (old, _k2, _priv2) = kr.rotate_key(&k1.key_id, "ci-2", "team@iceage").unwrap();
        assert_eq!(old.status, KeyStatus::HistoricalVerifyOnly);
        assert!(verify_bundle(&packed, &props, &kr, Some("iot.out"), false).is_ok());
        assert!(verify_bundle(&packed, &props, &kr, Some("iot.out"), true).is_err());

        // Revoke: k1 rejected everywhere
        kr.revoke_key(&k1.key_id, "compromised").unwrap();
        assert!(verify_bundle(&packed, &props, &kr, Some("iot.out"), false).is_err());
    }

    #[test]
    fn canonical_keyring_signing_and_job_verify() {
        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("root", "ops").unwrap();
        let sk = signing_key_from_hex(&priv_hex).unwrap();
        let mut doc = kr.to_doc();
        sign_keyring_doc(&mut doc, &sk).unwrap();
        assert!(verify_keyring_doc(&doc).unwrap());

        doc.keys[0].label = "tampered".into();
        assert!(!verify_keyring_doc(&doc).unwrap());

        let bundle = sample_bundle();
        let signed = sign_bundle(&bundle, &sk).unwrap();
        let job = to_job(&bundle, &signed).unwrap();
        let (vb, _) = verify_job(&job, &kr, Some("iot.out"), true).unwrap();
        assert_eq!(vb.bundle.manifest().unwrap().name, "demo");
    }

    #[cfg(feature = "native")]
    #[test]
    fn registers_kms_and_vault_provider_metadata() {
        let mut kr = Keyring::default();
        let signing = SigningKey::generate(&mut OsRng);
        let pub_hex = hex::encode(signing.verifying_key().to_bytes());

        let vault_key = kr
            .register_key_with_provider(
                &pub_hex,
                "vault-transit-prod",
                "secops",
                KeyStatus::Active,
                "hashicorp_vault",
                "ed25519",
                Some("iceage-prod-ed25519".into()),
                serde_json::json!({ "addr": "https://vault.internal:8200", "mount": "transit" }),
            )
            .unwrap();
        assert_eq!(vault_key.provider, "hashicorp_vault");
        assert_eq!(vault_key.algorithm, "ed25519");
        assert_eq!(
            vault_key.external_key_ref.as_deref(),
            Some("iceage-prod-ed25519")
        );

        let signer = VaultTransitSigner::from_trusted_key(&vault_key).unwrap();
        assert_eq!(signer.addr, "https://vault.internal:8200");
        assert_eq!(signer.key_name, "iceage-prod-ed25519");

        // Backward-compatible deserialization when provider fields omitted
        let legacy_json = serde_json::json!({
            "key_id": vault_key.key_id,
            "public_key_hex": vault_key.public_key_hex,
            "label": "legacy",
            "owner": "ops",
            "status": "ACTIVE",
            "created_at": "2026-01-01T00:00:00Z"
        });
        let parsed: TrustedKey = serde_json::from_value(legacy_json).unwrap();
        assert_eq!(parsed.provider, "local_ed25519");
        assert_eq!(parsed.algorithm, "ed25519");
    }
}
