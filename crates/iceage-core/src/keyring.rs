use std::collections::{BTreeMap, HashSet};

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
            other => Err(IceAgeError::Keyring(format!("unknown key status {other:?}"))),
        }
    }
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
            validate_pubkey_hex(&k.public_key_hex)?;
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
        validate_pubkey_hex(&key.public_key_hex)?;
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
        let pk_norm = public_key_hex.trim().to_lowercase();
        validate_pubkey_hex(&pk_norm)?;
        let key = TrustedKey {
            key_id: pk_norm[..16].to_string(),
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

    let signer = properties.get("signer").map(String::as_str).unwrap_or("").to_lowercase();
    let key_entry = keyring.get_by_pubkey(&signer).ok_or_else(|| {
        let short = if signer.len() >= 12 { &signer[..12] } else if signer.is_empty() { "none" } else { &signer };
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
    let sig_hex = properties.get("signature").map(String::as_str).unwrap_or("");
    let sig_raw = hex::decode(sig_hex)
        .map_err(|_| IceAgeError::untrusted("BAD_SIGNATURE", "bad signature hex"))?;
    let sig_bytes: [u8; 64] = sig_raw
        .try_into()
        .map_err(|_| IceAgeError::untrusted("BAD_SIGNATURE", "bad signature length"))?;
    let sig = Signature::from_bytes(&sig_bytes);

    vk.verify(&actual_digest, &sig)
        .map_err(|_| IceAgeError::untrusted("BAD_SIGNATURE", "Ed25519 signature verification failed"))?;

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
        if !manifest.targets().iter().any(|t| t == target) {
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
pub fn verify_signature_raw(payload: &[u8], properties: &BTreeMap<String, String>) -> Result<String> {
    let mut hasher = Sha256::new();
    hasher.update(payload);
    let actual_digest = hasher.finalize();
    let actual_hex = hex::encode(actual_digest);
    if actual_hex != properties.get("sha256").map(String::as_str).unwrap_or("") {
        return Err(IceAgeError::untrusted("SHA_MISMATCH", "SHA-256 mismatch"));
    }
    let signer = properties.get("signer").map(String::as_str).unwrap_or("").to_lowercase();
    let vk = validate_pubkey_hex(&signer)
        .map_err(|_| IceAgeError::untrusted("BAD_SIGNATURE", "invalid signer public key"))?;
    let sig_raw = hex::decode(properties.get("signature").map(String::as_str).unwrap_or(""))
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
}
