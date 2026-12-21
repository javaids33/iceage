use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read};
use std::path::Path;

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{IceAgeError, Result};
use crate::security::validate_alias;

pub const MANIFEST_FILE: &str = "manifest.json";
pub const KINDS: &[&str] = &["sql", "wasm", "exec"];
pub const MAX_UNPACKED_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GateSpec {
    pub check: String,
    #[serde(default)]
    pub column: Option<String>,
    #[serde(default)]
    pub value: Option<serde_json::Value>,
    #[serde(default)]
    pub max_percent: Option<f64>,
    #[serde(default)]
    pub sql: Option<String>,
    #[serde(default)]
    pub plugin: Option<String>,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub params: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AfterRule {
    pub check: String,
    #[serde(default)]
    pub column: Option<String>,
    #[serde(default)]
    pub percent: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputSpec {
    pub name: String,
    pub target: String,
    pub entrypoint: String,
    #[serde(default)]
    pub gates: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitProvenance {
    pub repo_id: String,
    #[serde(default)]
    pub remote_url: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    pub commit_sha: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub dirty: bool,
    #[serde(default)]
    pub subpath: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaContractColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub data_type: String,
    #[serde(default = "default_true")]
    pub nullable: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaContract {
    #[serde(default = "default_compat")]
    pub compatibility: String, // "strict" | "additive" | "breaking_allowed"
    #[serde(default)]
    pub columns: Vec<SchemaContractColumn>,
}

fn default_compat() -> String {
    "additive".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerConfig {
    #[serde(default)]
    pub on_input_change: bool,
    #[serde(default)]
    pub on_cron: bool,
    #[serde(default)]
    pub workflows: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationSpec {
    pub version_tag: String,
    #[serde(default)]
    pub replaces: Option<String>,
    #[serde(default)]
    pub compat_view: Option<String>,
    #[serde(default)]
    pub sunset_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub kind: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub entrypoint: Option<String>,
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
    #[serde(default)]
    pub outputs: Vec<OutputSpec>,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default = "default_protocol")]
    pub protocol: String,
    #[serde(default)]
    pub output_schema: BTreeMap<String, String>,
    #[serde(default)]
    pub schedule: Option<String>,
    #[serde(default)]
    pub gates: Vec<serde_json::Value>,
    #[serde(default)]
    pub after: Vec<AfterRule>,
    #[serde(default)]
    pub schema_contract: Option<SchemaContract>,
    #[serde(default)]
    pub git: Option<GitProvenance>,
    #[serde(default)]
    pub triggers: Option<TriggerConfig>,
    #[serde(default)]
    pub migration: Option<MigrationSpec>,
}

fn default_protocol() -> String {
    "arrow".to_string()
}

impl Manifest {
    pub fn validate(&self) -> Result<()> {
        if !KINDS.contains(&self.kind.as_str()) {
            return Err(IceAgeError::Bundle(format!(
                "unknown bundle kind {:?}",
                self.kind
            )));
        }
        if self.outputs.is_empty() {
            if self.target.as_deref().unwrap_or("").is_empty() {
                return Err(IceAgeError::Bundle(
                    "manifest must specify `target` or non-empty `outputs`".into(),
                ));
            }
            if self.entrypoint.as_deref().unwrap_or("").is_empty() {
                return Err(IceAgeError::Bundle(
                    "manifest must specify `entrypoint`".into(),
                ));
            }
        }
        for alias in self.inputs.keys() {
            validate_alias(alias)?;
        }
        if let Some((alias, table)) = self.self_inputs().into_iter().next() {
            return Err(IceAgeError::Bundle(format!(
                "input {alias:?} reads {table}, which this bundle writes: a bundle cannot read its own target (every run would change its own input and the scheduler would rebuild it on every tick). Read the upstream table instead"
            )));
        }
        if self.kind == "exec" {
            match self.runtime.as_deref() {
                Some("python" | "node" | "bash") => {}
                other => {
                    return Err(IceAgeError::Bundle(format!(
                        "exec bundle requires runtime python|node|bash, got {other:?}"
                    )));
                }
            }
            match self.protocol.as_str() {
                "arrow" | "jsonl" | "tsv" => {}
                other => {
                    return Err(IceAgeError::Bundle(format!(
                        "unsupported exec protocol {other:?}"
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn resolved_outputs(&self) -> Result<Vec<OutputSpec>> {
        if !self.outputs.is_empty() {
            return Ok(self.outputs.clone());
        }
        let target = self
            .target
            .clone()
            .ok_or_else(|| IceAgeError::Bundle("missing target in manifest".into()))?;
        let entrypoint = self
            .entrypoint
            .clone()
            .ok_or_else(|| IceAgeError::Bundle("missing entrypoint in manifest".into()))?;
        Ok(vec![OutputSpec {
            name: self.name.clone(),
            target,
            entrypoint,
            gates: self.gates.clone(),
        }])
    }

    /// Inputs that name one of this bundle's own targets (alias, table). Names are compared
    /// exactly: Iceberg REST catalogs may treat `ns.Orders` and `ns.orders` as two tables.
    pub fn self_inputs(&self) -> Vec<(String, String)> {
        let targets = self.targets();
        self.inputs
            .iter()
            .filter(|(_, table)| targets.iter().any(|t| t.trim() == table.trim()))
            .map(|(a, t)| (a.clone(), t.clone()))
            .collect()
    }

    pub fn targets(&self) -> Vec<String> {
        if !self.outputs.is_empty() {
            self.outputs.iter().map(|o| o.target.clone()).collect()
        } else {
            self.target.iter().cloned().collect()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    pub files: BTreeMap<String, Vec<u8>>,
}

impl Bundle {
    pub fn new(files: BTreeMap<String, Vec<u8>>) -> Result<Self> {
        let b = Self { files };
        let manifest = b.manifest()?;
        manifest.validate()?;
        for out in manifest.resolved_outputs()? {
            if !b.files.contains_key(&out.entrypoint) {
                return Err(IceAgeError::Bundle(format!(
                    "missing entrypoint {:?}",
                    out.entrypoint
                )));
            }
        }
        Ok(b)
    }

    pub fn from_files_unchecked(files: BTreeMap<String, Vec<u8>>) -> Self {
        Self { files }
    }

    pub fn manifest(&self) -> Result<Manifest> {
        let raw = self
            .files
            .get(MANIFEST_FILE)
            .ok_or_else(|| IceAgeError::Bundle("missing manifest.json".into()))?;
        let m: Manifest = serde_json::from_slice(raw)
            .map_err(|e| IceAgeError::Bundle(format!("invalid manifest.json: {e}")))?;
        Ok(m)
    }

    pub fn manifest_value(&self) -> Result<serde_json::Value> {
        let raw = self
            .files
            .get(MANIFEST_FILE)
            .ok_or_else(|| IceAgeError::Bundle("missing manifest.json".into()))?;
        let v: serde_json::Value = serde_json::from_slice(raw)
            .map_err(|e| IceAgeError::Bundle(format!("invalid manifest.json: {e}")))?;
        Ok(v)
    }

    pub fn from_dir(root: &Path) -> Result<Self> {
        let mut files = BTreeMap::new();
        collect_dir_files(root, root, &mut files)?;
        Self::new(files)
    }

    /// Deterministically pack into a USTAR tar archive matching `exectable/bundle.py` byte-for-byte.
    pub fn pack(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        for (name, bytes) in &self.files {
            validate_tar_path(name)?;
            let mut hdr = [0u8; 512];
            let (prefix, short_name) = split_ustar_path(name)?;
            hdr[..short_name.len()].copy_from_slice(short_name.as_bytes());
            hdr[100..108].copy_from_slice(b"0000644\0");
            hdr[108..116].copy_from_slice(b"0000000\0");
            hdr[116..124].copy_from_slice(b"0000000\0");
            let size_str = format!("{:011o}\0", bytes.len());
            if size_str.len() != 12 {
                return Err(IceAgeError::Bundle(format!(
                    "file {name:?} exceeds USTAR 8 GiB size limit"
                )));
            }
            hdr[124..136].copy_from_slice(size_str.as_bytes());
            hdr[136..148].copy_from_slice(b"00000000000\0");
            hdr[148..156].copy_from_slice(b"        ");
            hdr[156] = b'0';
            hdr[257..263].copy_from_slice(b"ustar\0");
            hdr[263..265].copy_from_slice(b"00");
            if !prefix.is_empty() {
                hdr[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
            }
            let cksum: u32 = hdr.iter().map(|&b| b as u32).sum();
            let cksum_str = format!("{cksum:06o}\0 ");
            hdr[148..156].copy_from_slice(cksum_str.as_bytes());

            out.extend_from_slice(&hdr);
            out.extend_from_slice(bytes);
            let data_rem = bytes.len() % 512;
            if data_rem != 0 {
                out.resize(out.len() + (512 - data_rem), 0);
            }
        }
        // Two 512-byte NUL EOF blocks, then pad to 10240-byte RECORDSIZE matching Python tarfile
        out.resize(out.len() + 1024, 0);
        const RECORD_SIZE: usize = 10240;
        let rem = out.len() % RECORD_SIZE;
        if rem != 0 {
            out.resize(out.len() + (RECORD_SIZE - rem), 0);
        }
        Ok(out)
    }

    pub fn sha256(&self) -> Result<String> {
        let packed = self.pack()?;
        let mut hasher = Sha256::new();
        hasher.update(&packed);
        Ok(hex::encode(hasher.finalize()))
    }

    /// Unpack a tar archive strictly in memory, enforcing path traversal, symlink,
    /// entry count, and unpacked byte caps.
    pub fn unpack(data: &[u8]) -> Result<Self> {
        let mut archive = tar::Archive::new(Cursor::new(data));
        let mut files = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut total_bytes: usize = 0;
        let mut entry_count: usize = 0;

        let entries = archive
            .entries()
            .map_err(|e| IceAgeError::Bundle(format!("invalid tar archive: {e}")))?;
        for entry_res in entries {
            entry_count += 1;
            if entry_count > MAX_ENTRIES {
                return Err(IceAgeError::Bundle(format!(
                    "tar archive exceeds max entry count ({MAX_ENTRIES})"
                )));
            }
            let mut entry =
                entry_res.map_err(|e| IceAgeError::Bundle(format!("corrupt tar entry: {e}")))?;
            let entry_type = entry.header().entry_type();
            if entry_type.is_symlink() || entry_type.is_hard_link() {
                return Err(IceAgeError::Security(
                    "symlinks and hardlinks are forbidden in code bundles".into(),
                ));
            }
            let path = entry
                .path()
                .map_err(|e| IceAgeError::Bundle(format!("invalid tar entry path: {e}")))?;
            let raw_name = path.to_string_lossy().replace('\\', "/");
            // Check raw path bytes too for backslashes or traversal before normalization
            if let Ok(raw_bytes_str) = std::str::from_utf8(entry.path_bytes().as_ref()) {
                if raw_bytes_str.contains('\\') {
                    return Err(IceAgeError::Security(format!(
                        "backslash rejected in tar entry: {raw_bytes_str:?}"
                    )));
                }
            }
            let norm = validate_tar_path(&raw_name)?;
            if entry_type.is_dir() {
                continue;
            }
            if !entry_type.is_file() {
                return Err(IceAgeError::Security(format!(
                    "non-regular tar entry rejected: {norm:?}"
                )));
            }
            if !seen.insert(norm.clone()) {
                return Err(IceAgeError::Bundle(format!(
                    "duplicate tar entry: {norm:?}"
                )));
            }

            let declared_size = entry.header().size().unwrap_or(0) as usize;
            if total_bytes.saturating_add(declared_size) > MAX_UNPACKED_BYTES {
                return Err(IceAgeError::Bundle(format!(
                    "tar archive exceeds {MAX_UNPACKED_BYTES} byte limit"
                )));
            }

            let mut buf = Vec::new();
            let remaining = (MAX_UNPACKED_BYTES - total_bytes + 1) as u64;
            entry
                .by_ref()
                .take(remaining)
                .read_to_end(&mut buf)
                .map_err(|e| {
                    IceAgeError::Bundle(format!("failed reading tar entry {norm}: {e}"))
                })?;
            total_bytes += buf.len();
            if total_bytes > MAX_UNPACKED_BYTES {
                return Err(IceAgeError::Bundle(format!(
                    "tar archive exceeds {MAX_UNPACKED_BYTES} byte limit"
                )));
            }
            files.insert(norm, buf);
        }

        Self::new(files)
    }

    pub fn inject_git_provenance(&mut self, git: GitProvenance) -> Result<()> {
        let mut value = self.manifest_value()?;
        let obj = value
            .as_object_mut()
            .ok_or_else(|| IceAgeError::Bundle("manifest.json must be a JSON object".into()))?;
        obj.insert("git".to_string(), serde_json::to_value(git)?);
        let serialized = serde_json::to_vec_pretty(&value)?;
        self.files.insert(MANIFEST_FILE.to_string(), serialized);
        Ok(())
    }
}

fn split_ustar_path(path: &str) -> Result<(&str, &str)> {
    if path.len() <= 100 {
        return Ok(("", path));
    }
    for (idx, ch) in path.char_indices() {
        if ch == '/' && idx <= 155 && (path.len() - idx - 1) <= 100 {
            return Ok((&path[..idx], &path[idx + 1..]));
        }
    }
    Err(IceAgeError::Bundle(format!(
        "path too long for USTAR format: {path:?}"
    )))
}

fn validate_tar_path(raw: &str) -> Result<String> {
    if raw.is_empty() || raw.contains('\0') || raw.contains('\\') {
        return Err(IceAgeError::Security(format!(
            "illegal tar entry path: {raw:?}"
        )));
    }
    if raw.starts_with('/') {
        return Err(IceAgeError::Security(format!(
            "absolute tar path rejected: {raw:?}"
        )));
    }
    // Reject Windows drive prefix like C:...
    if raw.as_bytes().get(1) == Some(&b':') {
        return Err(IceAgeError::Security(format!(
            "drive-prefixed tar path rejected: {raw:?}"
        )));
    }
    let mut parts = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                return Err(IceAgeError::Security(format!(
                    "tar path traversal rejected: {raw:?}"
                )));
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return Err(IceAgeError::Security(format!(
            "empty normalized tar path: {raw:?}"
        )));
    }
    Ok(parts.join("/"))
}

fn collect_dir_files(root: &Path, dir: &Path, files: &mut BTreeMap<String, Vec<u8>>) -> Result<()> {
    let mut entries: Vec<_> =
        std::fs::read_dir(dir)?.collect::<std::result::Result<Vec<_>, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let file_type = std::fs::symlink_metadata(&path)?.file_type();
        if file_type.is_symlink() {
            return Err(IceAgeError::Security(format!(
                "symlink rejected in bundle dir: {}",
                path.display()
            )));
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|e| IceAgeError::Bundle(format!("strip_prefix error: {e}")))?;
        if rel
            .components()
            .any(|c| matches!(c, std::path::Component::Normal(s) if s == "target" || s == ".git"))
        {
            continue;
        }
        if file_type.is_dir() {
            collect_dir_files(root, &path, files)?;
        } else if file_type.is_file() {
            let posix = rel
                .iter()
                .map(|c| c.to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            files.insert(posix, std::fs::read(&path)?);
        }
    }
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
struct JobEnvelope {
    properties: BTreeMap<String, String>,
    payload: String,
}

/// Serialize a `.job` JSON envelope compatible with `exectable/bundle.py::to_job`.
pub fn to_job(bundle: &Bundle, signed: &BTreeMap<String, String>) -> Result<Vec<u8>> {
    let packed = bundle.pack()?;
    let env = JobEnvelope {
        properties: signed.clone(),
        payload: B64.encode(&packed),
    };
    Ok(serde_json::to_vec(&env)?)
}

/// Parse a `.job` JSON envelope compatible with `exectable/bundle.py::from_job`.
pub fn from_job(data: &[u8]) -> Result<(Vec<u8>, BTreeMap<String, String>)> {
    let env: JobEnvelope = serde_json::from_slice(data)
        .map_err(|_| IceAgeError::untrusted("INVALID_JOB", "not a job file"))?;
    let payload = B64
        .decode(env.payload.as_bytes())
        .map_err(|_| IceAgeError::untrusted("INVALID_JOB", "not a job file"))?;
    Ok((payload, env.properties))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn manifest_reading_its_own_target_is_rejected() {
        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".to_string(),
            br#"{"name":"t","version":"1.0.0","kind":"sql","target":"ns.t","entrypoint":"transform.sql","inputs":{"a":"ns.src","me":"ns.t"}}"#.to_vec(),
        );
        files.insert("transform.sql".to_string(), b"SELECT * FROM {{a}}".to_vec());
        let err = Bundle::new(files.clone()).unwrap_err().to_string();
        assert!(err.contains("cannot read its own target"), "{err}");
        assert!(err.contains("\"me\""), "{err}");

        // Names compare exactly: `NS.T` may be a different table in the catalog.
        files.insert(
            "manifest.json".to_string(),
            br#"{"name":"t","version":"1.0.0","kind":"sql","target":"ns.t","entrypoint":"transform.sql","inputs":{"a":"ns.src","other":"NS.T"}}"#.to_vec(),
        );
        assert!(Bundle::new(files).is_ok());

        // Multi-output bundles: any output counts.
        let m: Manifest = serde_json::from_str(
            r#"{"name":"t","version":"1.0.0","kind":"sql","inputs":{"x":"ns.b"},
                "outputs":[{"name":"a","target":"ns.a","entrypoint":"a.sql"},{"name":"b","target":"ns.b","entrypoint":"b.sql"}]}"#,
        )
        .unwrap();
        assert_eq!(m.self_inputs(), vec![("x".to_string(), "ns.b".to_string())]);
        assert!(m.validate().is_err());
    }

    #[test]
    fn pack_unpack_and_job_round_trip() {
        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".to_string(),
            br#"{"name":"t","version":"1.0.0","kind":"sql","target":"ns.t","entrypoint":"transform.sql","inputs":{"a":"ns.src"}}"#.to_vec(),
        );
        files.insert("transform.sql".to_string(), b"SELECT * FROM {{a}}".to_vec());
        let bundle = Bundle::new(files).unwrap();
        let sha1 = bundle.sha256().unwrap();
        let packed = bundle.pack().unwrap();
        let unpacked = Bundle::unpack(&packed).unwrap();
        assert_eq!(unpacked.sha256().unwrap(), sha1);

        let mut props = BTreeMap::new();
        props.insert("sha256".into(), sha1);
        let job_bytes = to_job(&bundle, &props).unwrap();
        let (decoded_tar, decoded_props) = from_job(&job_bytes).unwrap();
        assert_eq!(decoded_tar, packed);
        assert_eq!(decoded_props, props);
    }

    #[test]
    fn rejects_tar_path_traversal_and_symlinks() {
        let mut raw = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut raw);
            let mut header = tar::Header::new_gnu();
            header.set_size(4);
            header.set_mode(0o644);
            header.set_cksum();
            // Write directly into header path bytes so tar::Builder doesn't reject ".."
            let name_bytes = b"../evil.txt";
            let raw_hdr = header.as_mut_bytes();
            raw_hdr[..name_bytes.len()].copy_from_slice(name_bytes);
            raw_hdr[name_bytes.len()] = 0;
            header.set_cksum();
            builder.append(&header, &b"evil"[..]).unwrap();
            builder.finish().unwrap();
        }
        let err = Bundle::unpack(&raw).unwrap_err().to_string();
        assert!(
            err.contains("traversal") || err.contains("Security"),
            "err={err}"
        );
    }

    #[test]
    fn parses_real_repo_manifests() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let anomaly_dir = repo_root.join("transforms/anomaly_detector");
        if anomaly_dir.exists() {
            let b = Bundle::from_dir(&anomaly_dir).unwrap();
            let m = b.manifest().unwrap();
            assert_eq!(m.kind, "wasm");
            assert_eq!(m.targets(), vec!["iot.anomalies".to_string()]);
            assert_eq!(
                b.sha256().unwrap(),
                "a5cc38a2c5009509cda78ac2669abb797b25addd64497750317ff5cb755e21c9"
            );
        }
        let daily_rev_dir = repo_root.join("transforms/daily_revenue/v1.0.0");
        if daily_rev_dir.exists() {
            let b = Bundle::from_dir(&daily_rev_dir).unwrap();
            assert_eq!(
                b.sha256().unwrap(),
                "e71617df53feb40f053d81d84aea89e1a4239d51c5ef3aab6ecfcd6ec484b71b"
            );
        }
        let shop_mart_dir = repo_root.join("transforms/shop_mart/v1.0.0");
        if shop_mart_dir.exists() {
            let b = Bundle::from_dir(&shop_mart_dir).unwrap();
            let m = b.manifest().unwrap();
            assert_eq!(m.kind, "sql");
            assert_eq!(m.targets().len(), 3);
            assert_eq!(
                b.sha256().unwrap(),
                "d5b4e6188c1dd46b44ba326bb0f5233982469be6166ec63bb1239515e0215bfe"
            );
        }
    }
}
