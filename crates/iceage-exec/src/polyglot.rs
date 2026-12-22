use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use arrow::array::{
    ArrayBuilder, BinaryBuilder, BooleanBuilder, Date32Builder, Float32Builder, Float64Builder,
    Int32Builder, Int64Builder, LargeStringBuilder, StringBuilder, TimestampMicrosecondBuilder,
};
use arrow::datatypes::{DataType, Field, Schema, TimeUnit};
use arrow::record_batch::RecordBatch;
use chrono::{DateTime, NaiveDate};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use iceage_core::bundle::Bundle;
use iceage_core::security::{redact_secrets, safe_join_within, validate_alias};
use iceage_core::{IceAgeError, Result};

use crate::sail::{batches_to_json_rows, decode_arrow_ipc_stream, encode_arrow_ipc_stream};
use crate::wasm_sandbox::normalize_large_strings;

pub const DEFAULT_TIMEOUT_SECS: u64 = 30;
pub const MAX_OUTPUT_BYTES: usize = 64 * 1024 * 1024;
/// Stderr kept for logs; anything beyond this is read and discarded.
const MAX_STDERR_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxMode {
    ContainerIsolated,
    DevFallback,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeAvailability {
    pub sql: bool,
    pub wasm: bool,
    pub python: bool,
    pub node: bool,
    pub bash: bool,
    pub docker_sandbox: bool,
}

#[derive(Debug, Clone)]
pub struct PolyglotConfig {
    pub docker_command: String,
    pub python_image: String,
    pub node_image: String,
    pub bash_image: String,
    pub shared_tmp_dir: Option<PathBuf>,
    pub allow_dev_fallback: bool,
    pub force_dev_fallback: bool,
    pub timeout_secs: u64,
    /// `uid:gid` the container runs as. Defaults to 65534:65534 (nobody:nogroup), never root.
    pub container_user: String,
}

/// Unprivileged default for `--user`.
pub const DEFAULT_CONTAINER_USER: &str = "65534:65534";

impl Default for PolyglotConfig {
    fn default() -> Self {
        Self::from_env(false)
    }
}

impl PolyglotConfig {
    pub fn from_env(allow_dev_fallback_arg: bool) -> Self {
        let sandbox_env = std::env::var("ICEAGE_POLYGLOT_SANDBOX")
            .or_else(|_| std::env::var("ICEAGE_POLYGLOT_FALLBACK"))
            .unwrap_or_default()
            .to_lowercase();
        let force_dev = sandbox_env == "dev_fallback" || sandbox_env == "dev";
        let shared_tmp_dir = std::env::var("ICEAGE_SHARED_TMP_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        Self {
            docker_command: "docker".to_string(),
            python_image: std::env::var("ICEAGE_PYTHON_IMAGE")
                .unwrap_or_else(|_| "python:3.12-slim".to_string()),
            node_image: std::env::var("ICEAGE_NODE_IMAGE")
                .unwrap_or_else(|_| "node:20-slim".to_string()),
            bash_image: std::env::var("ICEAGE_BASH_IMAGE")
                .unwrap_or_else(|_| "debian:bookworm-slim".to_string()),
            shared_tmp_dir,
            allow_dev_fallback: allow_dev_fallback_arg || force_dev,
            force_dev_fallback: force_dev,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            container_user: std::env::var("ICEAGE_CONTAINER_USER")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_CONTAINER_USER.to_string()),
        }
    }
}

/// Create the per-run staging wrapper, readable only by the IceAge user (0700 on unix).
/// `tempfile` creates directories with the process umask (usually 0755), so the mode is set
/// explicitly: the wrapper holds the staged inputs and code, and other local users must not be
/// able to list or read them.
fn private_staging_dir(shared: Option<&Path>) -> std::io::Result<tempfile::TempDir> {
    let dir = match shared {
        Some(shared) => {
            std::fs::create_dir_all(shared)?;
            tempfile::Builder::new()
                .prefix("iceage_exec_")
                .tempdir_in(shared)?
        }
        None => tempfile::Builder::new().prefix("iceage_exec_").tempdir()?,
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

/// Makes a mounted dir and its files readable by a container user that is not the host owner.
/// Call it on the mounted dirs only, never on the 0700 wrapper from `tempdir`: the Docker daemon
/// (root) resolves the bind-mount source path, so parents need no access for the container uid and
/// other local users cannot reach the staged data. Mounts are read-only, so world-read is enough. No-op off unix: Docker
/// Desktop bind mounts on Windows/macOS are permissive.
#[cfg(unix)]
fn make_world_readable(root: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::metadata(root)?;
    if meta.is_dir() {
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o755))?;
        for entry in std::fs::read_dir(root)? {
            make_world_readable(&entry?.path())?;
        }
    } else {
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o644))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn make_world_readable(_root: &Path) -> std::io::Result<()> {
    Ok(())
}

#[derive(Debug, Clone)]
pub struct PolyglotResult {
    pub batches: Vec<RecordBatch>,
    pub sandbox_mode: SandboxMode,
    pub warning: Option<String>,
    pub stderr_tail: String,
}

pub async fn docker_available_with(docker_cmd: &str) -> bool {
    let mut cmd = Command::new(docker_cmd);
    cmd.arg("info").stdout(Stdio::null()).stderr(Stdio::null());
    matches!(
        tokio::time::timeout(Duration::from_secs(5), cmd.status()).await,
        Ok(Ok(status)) if status.success()
    )
}

pub async fn docker_available() -> bool {
    docker_available_with("docker").await
}

pub async fn available_runtimes() -> RuntimeAvailability {
    RuntimeAvailability {
        sql: true,
        wasm: true,
        python: find_host_binary(&["python", "python3"]).is_some(),
        node: find_host_binary(&["node"]).is_some(),
        bash: find_host_binary(&["bash"]).is_some(),
        docker_sandbox: docker_available().await,
    }
}

fn find_host_binary(candidates: &[&str]) -> Option<String> {
    for c in candidates {
        if which_exists(c) {
            return Some((*c).to_string());
        }
    }
    None
}

fn which_exists(bin: &str) -> bool {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let p = dir.join(bin);
            if p.is_file() {
                return true;
            }
            #[cfg(windows)]
            {
                for ext in [".exe", ".cmd", ".bat"] {
                    let pe = dir.join(format!("{bin}{ext}"));
                    if pe.is_file() {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Execute a `kind == "exec"` polyglot bundle (`python`, `node`, or `bash`)
/// using either container isolation (`docker run --network=none --read-only --cap-drop=ALL ...`)
/// or an explicitly enabled/flagged `DevFallback` host subprocess.
pub async fn execute_polyglot(
    bundle: &Bundle,
    entrypoint_override: Option<&str>,
    inputs: &BTreeMap<String, Vec<RecordBatch>>,
    config: &PolyglotConfig,
) -> Result<PolyglotResult> {
    let manifest = bundle.manifest()?;
    if manifest.kind != "exec" {
        return Err(IceAgeError::InvalidInput(format!(
            "polyglot runner only handles kind=='exec', got {:?}",
            manifest.kind
        )));
    }
    let runtime = manifest.runtime.as_deref().ok_or_else(|| {
        IceAgeError::Bundle("exec manifest missing 'runtime' (python|node|bash)".into())
    })?;
    if !matches!(runtime, "python" | "node" | "bash") {
        return Err(IceAgeError::Bundle(format!(
            "unsupported exec runtime {runtime:?}"
        )));
    }
    let protocol = manifest.protocol.as_str();
    if !matches!(protocol, "arrow" | "jsonl" | "tsv") {
        return Err(IceAgeError::Bundle(format!(
            "unsupported exec protocol {protocol:?}"
        )));
    }
    let entry_name = entrypoint_override
        .or(manifest.entrypoint.as_deref())
        .ok_or_else(|| IceAgeError::Bundle("exec manifest missing 'entrypoint'".into()))?;

    let temp_root = private_staging_dir(config.shared_tmp_dir.as_deref())?;

    let in_dir = temp_root.path().join("in");
    let code_dir = temp_root.path().join("code");
    std::fs::create_dir_all(&in_dir)?;
    std::fs::create_dir_all(&code_dir)?;

    for (name, bytes) in &bundle.files {
        let dest = safe_join_within(&code_dir, name)?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, bytes)?;
    }
    let entry_path = safe_join_within(&code_dir, entry_name)?;
    if !entry_path.is_file() {
        return Err(IceAgeError::Bundle(format!(
            "entrypoint {entry_name:?} not found in bundle"
        )));
    }

    for (alias, batches) in inputs {
        validate_alias(alias)?;
        write_input(&in_dir, alias, batches, protocol)?;
    }

    let use_container = if config.force_dev_fallback {
        false
    } else {
        docker_available_with(&config.docker_command).await
    };

    let (sandbox_mode, warning, stdout, stderr) = if use_container {
        // Only the mounted dirs are opened up; `temp_root` stays private (0700).
        make_world_readable(&in_dir)?;
        make_world_readable(&code_dir)?;
        let (out, err) = run_in_container(runtime, entry_name, &in_dir, &code_dir, config).await?;
        (SandboxMode::ContainerIsolated, None, out, err)
    } else {
        if !config.allow_dev_fallback {
            return Err(IceAgeError::SandboxUnavailable(
                "Docker sandbox is unavailable and allow_dev_fallback is false (set ICEAGE_POLYGLOT_SANDBOX=dev_fallback or enable dev fallback explicitly)".into(),
            ));
        }
        let warn = "Unisolated dev fallback — enable Docker socket for --network=none --read-only --user <uid:gid> --cap-drop=ALL --security-opt=no-new-privileges".to_string();
        tracing::warn!(runtime = runtime, "{warn}");
        let (out, err) = run_dev_fallback(
            runtime,
            &entry_path,
            &in_dir,
            &code_dir,
            config.timeout_secs,
        )
        .await?;
        (SandboxMode::DevFallback, Some(warn), out, err)
    };

    let stderr_tail = tail_redacted(&stderr, 500);
    let schema = parse_output_schema(&manifest.output_schema)?;
    let batches = parse_output(&stdout, protocol, schema.as_ref())?;

    Ok(PolyglotResult {
        batches,
        sandbox_mode,
        warning,
        stderr_tail,
    })
}

async fn run_in_container(
    runtime: &str,
    entry_name: &str,
    in_dir: &Path,
    code_dir: &Path,
    config: &PolyglotConfig,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let (image, bin_args): (&str, Vec<&str>) = match runtime {
        "python" => (&config.python_image, vec!["python", "-I"]),
        "node" => (&config.node_image, vec!["node"]),
        "bash" => (&config.bash_image, vec!["bash"]),
        other => {
            return Err(IceAgeError::Bundle(format!(
                "unsupported exec runtime {other:?}"
            )))
        }
    };

    let in_mount = format!("{}:/in:ro", in_dir.display());
    let code_mount = format!("{}:/code:ro", code_dir.display());
    let entry_in_container = format!("/code/{}", entry_name.trim_start_matches('/'));

    // A name, so a timed-out run's container can be removed: killing the `docker run` client
    // does not stop the container.
    let container_name = format!(
        "{}{}",
        crate::child_procs::EXEC_DIR_PREFIX,
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    );
    // Orphans left by a crash are removed by the label sweep once past this deadline.
    let deadline_label = format!(
        "iceage.deadline={}",
        unix_now().saturating_add(
            config
                .timeout_secs
                .saturating_add(ORPHAN_DEADLINE_MARGIN_SECS)
        )
    );
    sweep_orphan_containers_if_due(&config.docker_command).await;
    // Removes the container if this future is dropped before the run finishes.
    let mut guard = ContainerGuard::new(&config.docker_command, &container_name);
    let mut cmd = Command::new(&config.docker_command);
    cmd.args([
        "run",
        "--rm",
        "--name",
        &container_name,
        "--label",
        "iceage.exec=1",
        "--label",
        "iceage.managed=1",
        "--label",
        &deadline_label,
        "--network=none",
        "--read-only",
        "--user",
        &config.container_user,
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--memory=512m",
        "--cpus=1",
        "--pids-limit=64",
        "--tmpfs",
        "/tmp:rw,noexec,nosuid,size=64m",
        "-v",
        &in_mount,
        "-v",
        &code_mount,
        "-e",
        "IN_DIR=/in",
        "-e",
        "HOME=/tmp",
        "-e",
        "PYTHONDONTWRITEBYTECODE=1",
        "-w",
        "/code",
        image,
    ]);
    cmd.args(bin_args);
    cmd.arg(&entry_in_container);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let res = run_child_with_timeout(cmd, config.timeout_secs, runtime).await;
    if let Err(IceAgeError::TransformFailed(msg)) = &res {
        if msg.contains("timed out") || msg.contains("output limit") {
            guard.remove_now().await;
        }
    }
    // `--rm` removed the container on a normal exit; nothing is left to clean up.
    guard.disarm();
    res
}

/// Seconds added to the run timeout before the sweep may treat a container as orphaned.
const ORPHAN_DEADLINE_MARGIN_SECS: u64 = 120;
/// The sweep runs at most this often when triggered by container runs.
const SWEEP_MIN_INTERVAL_SECS: u64 = 60;
static LAST_SWEEP_SECS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Owns a container name and force-removes the container on drop unless disarmed, so a cancelled
/// run (client disconnect, aborted task, shutdown) does not leave it running.
struct ContainerGuard {
    docker_command: String,
    name: String,
    armed: bool,
}

impl ContainerGuard {
    fn new(docker_command: &str, name: &str) -> Self {
        Self {
            docker_command: docker_command.to_string(),
            name: name.to_string(),
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }

    /// Removes the container now (timeout and output-limit paths) and disarms the guard.
    async fn remove_now(&mut self) {
        self.armed = false;
        let _ = Command::new(&self.docker_command)
            .args(["rm", "-f", &self.name])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
}

impl Drop for ContainerGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // Never block the async runtime: a plain thread runs and reaps the removal.
        let docker = self.docker_command.clone();
        let name = self.name.clone();
        let _ = std::thread::Builder::new()
            .name("iceage-container-rm".into())
            .spawn(move || {
                let _ = std::process::Command::new(docker)
                    .args(["rm", "-f", &name])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            });
    }
}

/// Parses `docker ps -a --format '{{.ID}} {{.Labels}}'` output and returns the ids of containers
/// whose `iceage.deadline` label is before `now`. Lines without a parseable deadline are kept.
fn expired_container_ids(ps_output: &str, now: u64) -> Vec<String> {
    ps_output
        .lines()
        .filter_map(|line| {
            let mut parts = line.trim().splitn(2, char::is_whitespace);
            let id = parts.next().filter(|i| !i.is_empty())?;
            let labels = parts.next()?;
            let deadline = labels
                .split(',')
                .find_map(|kv| kv.trim().strip_prefix("iceage.deadline="))?
                .parse::<u64>()
                .ok()?;
            (deadline < now).then(|| id.to_string())
        })
        .collect()
}

/// Force-removes IceAge containers (label `iceage.managed=1`) that are past their deadline.
/// Returns how many were removed. Failures, including a missing Docker, are logged and ignored.
pub async fn sweep_orphan_containers(docker_command: &str) -> usize {
    LAST_SWEEP_SECS.store(unix_now(), std::sync::atomic::Ordering::Relaxed);
    let listed = Command::new(docker_command)
        .args([
            "ps",
            "-a",
            "--filter",
            "label=iceage.managed=1",
            "--format",
            "{{.ID}} {{.Labels}}",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await;
    let out = match listed {
        Ok(o) if o.status.success() => o,
        Ok(o) => {
            tracing::debug!(status = ?o.status, "orphan container sweep: docker ps failed");
            return 0;
        }
        Err(e) => {
            tracing::debug!(error = %e, "orphan container sweep skipped");
            return 0;
        }
    };
    let ids = expired_container_ids(&String::from_utf8_lossy(&out.stdout), unix_now());
    let mut removed = 0;
    for id in ids {
        let ok = Command::new(docker_command)
            .args(["rm", "-f", &id])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            removed += 1;
        } else {
            tracing::warn!(container = %id, "orphan container sweep: removal failed");
        }
    }
    if removed > 0 {
        tracing::info!(removed, "removed orphaned exec containers");
    }
    removed
}

async fn sweep_orphan_containers_if_due(docker_command: &str) {
    let last = LAST_SWEEP_SECS.load(std::sync::atomic::Ordering::Relaxed);
    if unix_now().saturating_sub(last) >= SWEEP_MIN_INTERVAL_SECS {
        sweep_orphan_containers(docker_command).await;
    }
}

async fn run_dev_fallback(
    runtime: &str,
    entry_path: &Path,
    in_dir: &Path,
    code_dir: &Path,
    timeout_secs: u64,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let (program, args): (String, Vec<&str>) = match runtime {
        "python" => {
            let py = find_host_binary(&["python", "python3"]).ok_or_else(|| {
                IceAgeError::SandboxUnavailable("python runtime is not installed on host".into())
            })?;
            (py, vec!["-I"])
        }
        "node" => {
            let node = find_host_binary(&["node"]).ok_or_else(|| {
                IceAgeError::SandboxUnavailable("node runtime is not installed on host".into())
            })?;
            (node, vec![])
        }
        "bash" => {
            let bash = find_host_binary(&["bash"]).ok_or_else(|| {
                IceAgeError::SandboxUnavailable("bash runtime is not installed on host".into())
            })?;
            (bash, vec![])
        }
        other => {
            return Err(IceAgeError::Bundle(format!(
                "unsupported exec runtime {other:?}"
            )))
        }
    };

    let mut cmd = Command::new(&program);
    cmd.args(args);
    cmd.arg(entry_path);
    cmd.current_dir(code_dir);
    cmd.env_clear();
    cmd.env("IN_DIR", in_dir);
    cmd.env(
        "PATH",
        std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".to_string()),
    );
    cmd.env("LANG", "C.UTF-8");
    cmd.env("LC_ALL", "C.UTF-8");
    cmd.env("PYTHONNOUSERSITE", "1");
    #[cfg(windows)]
    if let Ok(sysroot) = std::env::var("SYSTEMROOT") {
        cmd.env("SYSTEMROOT", sysroot);
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    run_child_with_timeout(cmd, timeout_secs, runtime).await
}

/// Reads stdout into memory, failing as soon as more than `MAX_OUTPUT_BYTES` have arrived.
async fn read_stdout_capped<R: AsyncRead + Unpin>(mut r: R, runtime: &str) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = r
            .read(&mut chunk)
            .await
            .map_err(|e| IceAgeError::Execution(format!("{runtime} stdout read failed: {e}")))?;
        if n == 0 {
            return Ok(buf);
        }
        if buf.len() + n > MAX_OUTPUT_BYTES {
            return Err(IceAgeError::TransformFailed(format!(
                "{runtime} stdout exceeds the output limit of {MAX_OUTPUT_BYTES} bytes"
            )));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// Keeps the first `MAX_STDERR_BYTES` of stderr and discards the rest, still draining the pipe
/// so the child never blocks on it.
async fn read_stderr_capped<R: AsyncRead + Unpin>(mut r: R, runtime: &str) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = r
            .read(&mut chunk)
            .await
            .map_err(|e| IceAgeError::Execution(format!("{runtime} stderr read failed: {e}")))?;
        if n == 0 {
            return Ok(buf);
        }
        let room = MAX_STDERR_BYTES.saturating_sub(buf.len());
        buf.extend_from_slice(&chunk[..n.min(room)]);
    }
}

async fn run_child_with_timeout(
    mut cmd: Command,
    timeout_secs: u64,
    runtime: &str,
) -> Result<(Vec<u8>, Vec<u8>)> {
    cmd.kill_on_drop(true);
    let mut child = cmd
        .spawn()
        .map_err(|e| IceAgeError::Execution(format!("failed to spawn {runtime} process: {e}")))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| IceAgeError::Execution(format!("{runtime} stdout was not piped")))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| IceAgeError::Execution(format!("{runtime} stderr was not piped")))?;

    // Both pipes drain concurrently; exceeding the stdout cap short-circuits the join.
    let run = async {
        let (out, err) = tokio::try_join!(
            read_stdout_capped(stdout, runtime),
            read_stderr_capped(stderr, runtime)
        )?;
        let status = child
            .wait()
            .await
            .map_err(|e| IceAgeError::Execution(format!("{runtime} wait failed: {e}")))?;
        Ok::<_, IceAgeError>((out, err, status))
    };
    let res = match tokio::time::timeout(Duration::from_secs(timeout_secs), run).await {
        Ok(r) => r,
        Err(_) => {
            let _ = child.kill().await;
            return Err(IceAgeError::TransformFailed(format!(
                "{runtime} timed out after {timeout_secs}s"
            )));
        }
    };
    let (stdout, stderr, status) = match res {
        Ok(v) => v,
        Err(e) => {
            // Output cap exceeded (or a read failed): stop the child now.
            let _ = child.kill().await;
            return Err(e);
        }
    };

    if !status.success() {
        let code = status.code().unwrap_or(-1);
        let tail = tail_redacted(&stderr, 500);
        return Err(IceAgeError::TransformFailed(format!(
            "{runtime} exit code {code}: {tail}"
        )));
    }
    Ok((stdout, stderr))
}

fn tail_redacted(bytes: &[u8], max_chars: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let tail: String = text
        .chars()
        .rev()
        .take(max_chars)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    redact_secrets(tail.trim())
}

fn write_input(in_dir: &Path, alias: &str, batches: &[RecordBatch], protocol: &str) -> Result<()> {
    let path = match protocol {
        "arrow" => {
            let p = in_dir.join(format!("{alias}.arrow"));
            let normalized: Vec<RecordBatch> = batches
                .iter()
                .map(normalize_large_strings)
                .collect::<Result<Vec<_>>>()?;
            if normalized.is_empty() {
                return Err(IceAgeError::Execution(format!(
                    "input {alias:?} has no schema for Arrow IPC output"
                )));
            }
            let bytes = encode_arrow_ipc_stream(&normalized)?;
            std::fs::write(&p, bytes)?;
            p
        }
        "jsonl" => {
            let p = in_dir.join(format!("{alias}.jsonl"));
            let mut out = String::new();
            for b in batches {
                let rows = batches_to_json_rows(std::slice::from_ref(b), b.num_rows());
                for row in rows {
                    out.push_str(&serde_json::to_string(&row)?);
                    out.push('\n');
                }
            }
            std::fs::write(&p, out.as_bytes())?;
            p
        }
        "tsv" => {
            let p = in_dir.join(format!("{alias}.tsv"));
            let mut out = String::new();
            if let Some(first) = batches.first() {
                let first_schema = first.schema();
                let cols: Vec<&str> = first_schema
                    .fields()
                    .iter()
                    .map(|f| f.name().as_str())
                    .collect();
                out.push_str(&cols.join("\t"));
                out.push('\n');
                for b in batches {
                    let rows = batches_to_json_rows(std::slice::from_ref(b), b.num_rows());
                    for row in rows {
                        let line: Vec<String> = cols
                            .iter()
                            .map(|c| match row.get(*c) {
                                None | Some(serde_json::Value::Null) => String::new(),
                                Some(serde_json::Value::String(s)) => {
                                    s.replace(['\t', '\n', '\r'], " ")
                                }
                                Some(v) => v.to_string(),
                            })
                            .collect();
                        out.push_str(&line.join("\t"));
                        out.push('\n');
                    }
                }
            }
            std::fs::write(&p, out.as_bytes())?;
            p
        }
        other => {
            return Err(IceAgeError::TransformFailed(format!(
                "unknown io protocol {other:?}"
            )))
        }
    };

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }

    Ok(())
}

pub fn parse_output_schema(spec: &BTreeMap<String, String>) -> Result<Option<Schema>> {
    if spec.is_empty() {
        return Ok(None);
    }
    let mut fields = Vec::with_capacity(spec.len());
    for (name, dtype) in spec {
        let dt = match dtype.to_lowercase().as_str() {
            "string" => DataType::Utf8,
            "large_string" => DataType::LargeUtf8,
            "int64" | "long" => DataType::Int64,
            "int32" | "int" => DataType::Int32,
            "float64" | "double" => DataType::Float64,
            "float32" | "float" => DataType::Float32,
            "bool" | "boolean" => DataType::Boolean,
            "date32" | "date" => DataType::Date32,
            "timestamp" => DataType::Timestamp(TimeUnit::Microsecond, None),
            "binary" => DataType::Binary,
            other => {
                return Err(IceAgeError::Bundle(format!(
                    "unsupported output_schema type {other:?} for column {name:?}"
                )))
            }
        };
        fields.push(Field::new(name, dt, true));
    }
    Ok(Some(Schema::new(fields)))
}

fn parse_output(
    stdout: &[u8],
    protocol: &str,
    schema_opt: Option<&Schema>,
) -> Result<Vec<RecordBatch>> {
    match protocol {
        "arrow" => {
            let batches = decode_arrow_ipc_stream(stdout)?;
            if let Some(schema) = schema_opt {
                let target = Arc::new(schema.clone());
                iceage_storage::iceberg::align_batches_to_schema(&batches, target)
            } else {
                Ok(batches)
            }
        }
        "jsonl" => {
            let text = std::str::from_utf8(stdout)
                .map_err(|e| IceAgeError::TransformFailed(format!("non-UTF8 JSONL output: {e}")))?;
            let mut rows: Vec<serde_json::Map<String, serde_json::Value>> = Vec::new();
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let val: serde_json::Value = serde_json::from_str(trimmed)
                    .map_err(|e| IceAgeError::TransformFailed(format!("invalid JSONL row: {e}")))?;
                let obj = val.as_object().ok_or_else(|| {
                    IceAgeError::TransformFailed("JSONL row must be a JSON object".into())
                })?;
                rows.push(obj.clone());
            }
            let schema = match schema_opt {
                Some(s) => s.clone(),
                None => infer_schema_from_json_rows(&rows)?,
            };
            let batch = build_batch_from_json_rows(&rows, &schema)?;
            Ok(vec![batch])
        }
        "tsv" => {
            let text = std::str::from_utf8(stdout)
                .map_err(|e| IceAgeError::TransformFailed(format!("non-UTF8 TSV output: {e}")))?;
            let mut lines = text.lines().filter(|l| !l.trim().is_empty());
            let Some(header_line) = lines.next() else {
                if let Some(schema) = schema_opt {
                    return Ok(vec![RecordBatch::new_empty(Arc::new(schema.clone()))]);
                }
                return Err(IceAgeError::TransformFailed(
                    "empty TSV output with no output_schema".into(),
                ));
            };
            let headers: Vec<String> = header_line.split('\t').map(|s| s.to_string()).collect();
            let mut rows: Vec<serde_json::Map<String, serde_json::Value>> = Vec::new();
            for line in lines {
                let parts: Vec<&str> = line.split('\t').collect();
                let mut map = serde_json::Map::new();
                for (idx, h) in headers.iter().enumerate() {
                    let raw = parts.get(idx).copied().unwrap_or("");
                    if raw.is_empty() {
                        map.insert(h.clone(), serde_json::Value::Null);
                    } else {
                        map.insert(h.clone(), serde_json::Value::String(raw.to_string()));
                    }
                }
                rows.push(map);
            }
            let schema = match schema_opt {
                Some(s) => s.clone(),
                None => Schema::new(
                    headers
                        .iter()
                        .map(|h| Field::new(h, DataType::Utf8, true))
                        .collect::<Vec<_>>(),
                ),
            };
            let batch = build_batch_from_json_rows(&rows, &schema)?;
            Ok(vec![batch])
        }
        other => Err(IceAgeError::TransformFailed(format!(
            "unknown io protocol {other:?}"
        ))),
    }
}

fn infer_schema_from_json_rows(
    rows: &[serde_json::Map<String, serde_json::Value>],
) -> Result<Schema> {
    let first = rows.first().ok_or_else(|| {
        IceAgeError::TransformFailed("empty JSONL output with no output_schema".into())
    })?;
    let mut fields = Vec::with_capacity(first.len());
    for (k, v) in first {
        let dt = match v {
            serde_json::Value::Bool(_) => DataType::Boolean,
            serde_json::Value::Number(n) if n.is_i64() => DataType::Int64,
            serde_json::Value::Number(_) => DataType::Float64,
            _ => DataType::Utf8,
        };
        fields.push(Field::new(k, dt, true));
    }
    Ok(Schema::new(fields))
}

fn build_batch_from_json_rows(
    rows: &[serde_json::Map<String, serde_json::Value>],
    schema: &Schema,
) -> Result<RecordBatch> {
    if rows.is_empty() {
        return Ok(RecordBatch::new_empty(Arc::new(schema.clone())));
    }
    let mut cols = Vec::with_capacity(schema.fields().len());
    for field in schema.fields() {
        let name = field.name();
        let arr = match field.data_type() {
            DataType::Utf8 => {
                let mut b = StringBuilder::new();
                for r in rows {
                    match r.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::String(s)) => b.append_value(s),
                        Some(other) => b.append_value(other.to_string()),
                    }
                }
                Arc::new(b.finish()) as arrow::array::ArrayRef
            }
            DataType::LargeUtf8 => {
                let mut b = LargeStringBuilder::new();
                for r in rows {
                    match r.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::String(s)) => b.append_value(s),
                        Some(other) => b.append_value(other.to_string()),
                    }
                }
                Arc::new(b.finish()) as arrow::array::ArrayRef
            }
            DataType::Int64 => {
                let mut b = Int64Builder::new();
                for (ri, r) in rows.iter().enumerate() {
                    match r.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(v) => b.append_value(with_ctx(parse_i64_val_raw(v), name, ri, v)?),
                    }
                }
                Arc::new(b.finish()) as arrow::array::ArrayRef
            }
            DataType::Int32 => {
                let mut b = Int32Builder::new();
                for (ri, r) in rows.iter().enumerate() {
                    match r.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(v) => b.append_value(with_ctx(parse_i32_val(v), name, ri, v)?),
                    }
                }
                Arc::new(b.finish()) as arrow::array::ArrayRef
            }
            DataType::Float64 => {
                let mut b = Float64Builder::new();
                for (ri, r) in rows.iter().enumerate() {
                    match r.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(v) => b.append_value(with_ctx(parse_f64_val_raw(v), name, ri, v)?),
                    }
                }
                Arc::new(b.finish()) as arrow::array::ArrayRef
            }
            DataType::Float32 => {
                let mut b = Float32Builder::new();
                for (ri, r) in rows.iter().enumerate() {
                    match r.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(v) => b.append_value(with_ctx(parse_f32_val(v), name, ri, v)?),
                    }
                }
                Arc::new(b.finish()) as arrow::array::ArrayRef
            }
            DataType::Boolean => {
                let mut b = BooleanBuilder::new();
                for (ri, r) in rows.iter().enumerate() {
                    match r.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(v) => b.append_value(with_ctx(parse_bool_val(v), name, ri, v)?),
                    }
                }
                Arc::new(b.finish()) as arrow::array::ArrayRef
            }
            DataType::Date32 => {
                let mut b = Date32Builder::new();
                for (ri, r) in rows.iter().enumerate() {
                    match r.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(v) => b.append_value(with_ctx(parse_date_val(v), name, ri, v)?),
                    }
                }
                Arc::new(b.finish()) as arrow::array::ArrayRef
            }
            DataType::Timestamp(_, _) => {
                let mut b = TimestampMicrosecondBuilder::new();
                for (ri, r) in rows.iter().enumerate() {
                    match r.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(v) => b.append_value(with_ctx(parse_timestamp_val(v), name, ri, v)?),
                    }
                }
                Arc::new(b.finish()) as arrow::array::ArrayRef
            }
            DataType::Binary => {
                let mut b = BinaryBuilder::new();
                for r in rows {
                    match r.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::String(s)) => {
                            let bytes = hex::decode(s).unwrap_or_else(|_| s.as_bytes().to_vec());
                            b.append_value(bytes);
                        }
                        Some(other) => b.append_value(other.to_string().as_bytes()),
                    }
                }
                Arc::new(b.finish()) as arrow::array::ArrayRef
            }
            other => {
                return Err(IceAgeError::TransformFailed(format!(
                    "unsupported Arrow output column type {other:?}"
                )))
            }
        };
        let _ = <StringBuilder as ArrayBuilder>::len; // keep ArrayBuilder imported cleanly if needed
        cols.push(arr);
    }
    RecordBatch::try_new(Arc::new(schema.clone()), cols)
        .map_err(|e| IceAgeError::TransformFailed(format!("output batch build failed: {e}")))
}

/// Attach column, 1-based row number and the (truncated) offending value to a conversion error.
fn with_ctx<T>(
    r: std::result::Result<T, String>,
    col: &str,
    row: usize,
    v: &serde_json::Value,
) -> Result<T> {
    r.map_err(|msg| {
        let mut shown = v.to_string();
        if shown.chars().count() > 64 {
            shown = shown.chars().take(64).collect::<String>() + "...";
        }
        IceAgeError::TransformFailed(format!(
            "column {col:?} row {}: {msg} (value {shown})",
            row + 1
        ))
    })
}

fn parse_i32_val(v: &serde_json::Value) -> std::result::Result<i32, String> {
    let n = parse_i64_val_raw(v)?;
    i32::try_from(n).map_err(|_| format!("{n} is out of range for int32"))
}

fn parse_f32_val(v: &serde_json::Value) -> std::result::Result<f32, String> {
    let n = parse_f64_val_raw(v)?;
    let f = n as f32;
    if n.is_finite() && f.is_infinite() {
        return Err(format!("{n} is out of range for float32"));
    }
    Ok(f)
}

fn parse_bool_val(v: &serde_json::Value) -> std::result::Result<bool, String> {
    match v {
        serde_json::Value::Bool(b) => Ok(*b),
        serde_json::Value::String(s) => match s.to_lowercase().as_str() {
            "true" | "1" | "yes" => Ok(true),
            "false" | "0" | "no" => Ok(false),
            _ => Err("cannot parse boolean from string".to_string()),
        },
        serde_json::Value::Number(n) => n
            .as_i64()
            .map(|i| i != 0)
            .ok_or_else(|| "cannot parse boolean from non-integer number".to_string()),
        _ => Err("cannot parse boolean".to_string()),
    }
}

fn parse_date_val(v: &serde_json::Value) -> std::result::Result<i32, String> {
    match v {
        serde_json::Value::Number(n) => {
            let d = n
                .as_i64()
                .ok_or_else(|| "date day count must be an integer".to_string())?;
            i32::try_from(d).map_err(|_| format!("{d} is out of range for date"))
        }
        serde_json::Value::String(s) => {
            let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
            let d = NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .map_err(|e| format!("invalid date: {e}"))?;
            i32::try_from((d - epoch).num_days()).map_err(|_| "date out of range".to_string())
        }
        _ => Err("invalid date value".to_string()),
    }
}

fn parse_timestamp_val(v: &serde_json::Value) -> std::result::Result<i64, String> {
    match v {
        serde_json::Value::Number(n) => n
            .as_i64()
            .ok_or_else(|| "timestamp micros must be an integer".to_string()),
        serde_json::Value::String(s) => DateTime::parse_from_rfc3339(s)
            .map(|dt| dt.timestamp_micros())
            .map_err(|e| format!("invalid timestamp: {e}")),
        _ => Err("invalid timestamp value".to_string()),
    }
}

fn parse_i64_val_raw(v: &serde_json::Value) -> std::result::Result<i64, String> {
    match v {
        serde_json::Value::Number(n) => n.as_i64().ok_or_else(|| format!("invalid int64 {n}")),
        serde_json::Value::String(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|e| format!("invalid int64: {e}")),
        _ => Err("expected integer".to_string()),
    }
}

fn parse_f64_val_raw(v: &serde_json::Value) -> std::result::Result<f64, String> {
    match v {
        serde_json::Value::Number(n) => n.as_f64().ok_or_else(|| format!("invalid float64 {n}")),
        serde_json::Value::String(s) => s
            .trim()
            .parse::<f64>()
            .map_err(|e| format!("invalid float64: {e}")),
        _ => Err("expected number".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::array::{Float64Array, StringArray};

    fn sample_readings_batch() -> RecordBatch {
        let schema = Arc::new(Schema::new(vec![
            Field::new("reading_id", DataType::Utf8, false),
            Field::new("sensor", DataType::Utf8, false),
            Field::new("value", DataType::Float64, false),
        ]));
        let mut ids = Vec::new();
        let mut sensors = Vec::new();
        let mut vals = Vec::new();
        for i in 0..9 {
            ids.push(format!("r{i}"));
            sensors.push("s1".to_string());
            vals.push(10.0 + (i as f64) * 0.01);
        }
        ids.push("r_anom".to_string());
        sensors.push("s1".to_string());
        vals.push(100.0);
        RecordBatch::try_new(
            schema,
            vec![
                Arc::new(StringArray::from(ids)),
                Arc::new(StringArray::from(sensors)),
                Arc::new(Float64Array::from(vals)),
            ],
        )
        .unwrap()
    }

    #[tokio::test]
    async fn polyglot_jsonl_and_tsv_parse_and_dev_fallback_flag() {
        // Test JSONL & TSV output parsing directly (independent of host python/node/bash binaries)
        let mut spec = BTreeMap::new();
        spec.insert("reading_id".into(), "string".into());
        spec.insert("sensor".into(), "string".into());
        spec.insert("value".into(), "float64".into());
        spec.insert("z_score".into(), "float64".into());
        let schema = parse_output_schema(&spec).unwrap().unwrap();

        let jsonl = br#"{"reading_id":"r_anom","sensor":"s1","value":100.0,"z_score":3.0}
"#;
        let j_batches = parse_output(jsonl, "jsonl", Some(&schema)).unwrap();
        assert_eq!(j_batches[0].num_rows(), 1);
        assert_eq!(
            j_batches[0]
                .column_by_name("z_score")
                .unwrap()
                .as_any()
                .downcast_ref::<Float64Array>()
                .unwrap()
                .value(0),
            3.0
        );

        let tsv = b"reading_id\tsensor\tvalue\tz_score\nr_anom\ts1\t100.0\t3.00\n";
        let t_batches = parse_output(tsv, "tsv", Some(&schema)).unwrap();
        assert_eq!(t_batches[0].num_rows(), 1);

        // Test DevFallback execution if python is present on host (stripping host env secrets)
        if find_host_binary(&["python", "python3"]).is_some() {
            let mut files = BTreeMap::new();
            files.insert(
                "manifest.json".into(),
                br#"{
                  "name": "py_jsonl_test",
                  "version": "1.0.0",
                  "kind": "exec",
                  "runtime": "python",
                  "protocol": "jsonl",
                  "entrypoint": "run.py",
                  "target": "iot.anomalies",
                  "inputs": {"readings": "iot.sensor_readings"},
                  "output_schema": {
                    "reading_id": "string",
                    "sensor": "string",
                    "value": "float64",
                    "z_score": "float64"
                  }
                }"#
                .to_vec(),
            );
            files.insert(
                "run.py".into(),
                br#"import json, os, sys
assert "AWS_SECRET_ACCESS_KEY" not in os.environ
with open(os.path.join(os.environ["IN_DIR"], "readings.jsonl")) as f:
    for line in f:
        r = json.loads(line)
        if r["value"] > 50:
            print(json.dumps({"reading_id": r["reading_id"], "sensor": r["sensor"], "value": r["value"], "z_score": 3.0}))
"#
                .to_vec(),
            );
            let bundle = Bundle::new(files).unwrap();
            let mut inputs = BTreeMap::new();
            inputs.insert("readings".into(), vec![sample_readings_batch()]);

            // Fail-closed when allow_dev_fallback = false and force_dev_fallback = false if no docker
            let cfg_fallback = PolyglotConfig {
                allow_dev_fallback: true,
                force_dev_fallback: true,
                ..PolyglotConfig::default()
            };
            let res = execute_polyglot(&bundle, None, &inputs, &cfg_fallback)
                .await
                .unwrap();
            assert_eq!(res.sandbox_mode, SandboxMode::DevFallback);
            assert!(res
                .warning
                .as_deref()
                .unwrap_or("")
                .contains("dev fallback"));
            assert_eq!(res.batches[0].num_rows(), 1);
        }
    }

    #[tokio::test]
    async fn polyglot_fails_closed_when_sandbox_disabled_and_unavailable() {
        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            br#"{"name":"t","version":"1.0.0","kind":"exec","runtime":"python","protocol":"jsonl","entrypoint":"run.py","target":"iot.out","inputs":{}}"#.to_vec(),
        );
        files.insert("run.py".into(), b"print('{}')".to_vec());
        let bundle = Bundle::new(files).unwrap();

        let cfg = PolyglotConfig {
            docker_command: "iceage-nonexistent-docker-binary".to_string(),
            allow_dev_fallback: false,
            force_dev_fallback: false,
            ..PolyglotConfig::default()
        };
        let err = execute_polyglot(&bundle, None, &BTreeMap::new(), &cfg)
            .await
            .unwrap_err();
        assert!(matches!(err, IceAgeError::SandboxUnavailable(_)));
    }

    fn exec_bundle(runtime: &str, entry: &str, code: &[u8], schema: &str) -> Bundle {
        let mut files = BTreeMap::new();
        files.insert(
            "manifest.json".into(),
            format!(
                r#"{{"name":"t","version":"1.0.0","kind":"exec","runtime":"{runtime}","protocol":"jsonl","entrypoint":"{entry}","target":"iot.out","inputs":{{}},"output_schema":{schema}}}"#
            )
            .into_bytes(),
        );
        files.insert(entry.into(), code.to_vec());
        Bundle::new(files).unwrap()
    }

    /// Writes a fake `docker` that answers `info`/`rm`, records the `run` argv, and prints one
    /// JSONL row. Returns (program path, argv log path).
    fn fake_docker(dir: &Path) -> (PathBuf, PathBuf) {
        let log = dir.join("docker_argv.log");
        #[cfg(windows)]
        let prog = {
            let p = dir.join("fake_docker.cmd");
            std::fs::write(
                &p,
                format!(
                    "@echo off\r\nif \"%1\"==\"info\" exit /b 0\r\nif \"%1\"==\"rm\" exit /b 0\r\nif \"%1\"==\"ps\" exit /b 0\r\necho %*>>\"{}\"\r\necho {{\"a\":1}}\r\n",
                    log.display()
                ),
            )
            .unwrap();
            p
        };
        #[cfg(not(windows))]
        let prog = {
            use std::os::unix::fs::PermissionsExt;
            let p = dir.join("fake_docker.sh");
            std::fs::write(
                &p,
                format!(
                    "#!/bin/sh\n[ \"$1\" = info ] && exit 0\n[ \"$1\" = rm ] && exit 0\n[ \"$1\" = ps ] && exit 0\necho \"$@\" >> '{}'\necho '{{\"a\":1}}'\n",
                    log.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        (prog, log)
    }

    async fn container_argv() -> String {
        let tmp = tempfile::tempdir().unwrap();
        let (prog, log) = fake_docker(tmp.path());
        let bundle = exec_bundle("python", "run.py", b"print(1)", r#"{"a":"int64"}"#);
        let cfg = PolyglotConfig {
            docker_command: prog.to_string_lossy().into_owned(),
            allow_dev_fallback: false,
            force_dev_fallback: false,
            ..PolyglotConfig::default()
        };
        let res = execute_polyglot(&bundle, None, &BTreeMap::new(), &cfg)
            .await
            .unwrap();
        assert_eq!(res.sandbox_mode, SandboxMode::ContainerIsolated);
        assert_eq!(res.batches[0].num_rows(), 1);
        // cmd.exe quotes some arguments; compare without quotes.
        std::fs::read_to_string(&log).unwrap().replace('"', "")
    }

    /// Every hardening flag reaches `docker run`, the only env var is IN_DIR, both mounts are
    /// read-only, and the command is the fixed interpreter + /code/<entrypoint>.
    #[tokio::test]
    async fn container_run_passes_every_hardening_flag() {
        let argv = container_argv().await;
        for flag in [
            "run",
            "--rm",
            "--label iceage.exec=1",
            "--network=none",
            "--read-only",
            "--user 65534:65534",
            "-e HOME=/tmp",
            "-e PYTHONDONTWRITEBYTECODE=1",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--memory=512m",
            "--cpus=1",
            "--pids-limit=64",
            "--tmpfs /tmp:rw,noexec,nosuid,size=64m",
            ":/in:ro",
            ":/code:ro",
            "-e IN_DIR=/in",
            "-w /code",
            "python:3.12-slim python -I /code/run.py",
        ] {
            assert!(
                argv.contains(flag),
                "missing {flag:?} in docker argv: {argv}"
            );
        }
        assert_eq!(
            argv.matches(" -e ").count(),
            3,
            "only IN_DIR, HOME and PYTHONDONTWRITEBYTECODE may be passed: {argv}"
        );
        assert!(!argv.contains("--privileged") && !argv.contains("docker.sock"));
    }

    /// Without `--user`, the bundle runs as the image's default user: root (uid 0) for the
    /// default python/node/debian images.
    #[tokio::test]
    async fn bug_container_runs_as_root_without_user_flag() {
        let argv = container_argv().await;
        assert!(
            argv.contains("--user") || argv.contains(" -u "),
            "no --user in docker argv: {argv}"
        );
    }

    /// The private wrapper stays 0700; only the mounted dirs and their files are opened up.
    #[cfg(unix)]
    #[test]
    fn fixes_container_staging_wrapper_stays_private() {
        use std::os::unix::fs::PermissionsExt;
        let shared = tempfile::tempdir().unwrap();
        let wrapper = private_staging_dir(Some(shared.path())).unwrap();
        let mounted = wrapper.path().join("in");
        std::fs::create_dir_all(&mounted).unwrap();
        std::fs::write(mounted.join("t.jsonl"), b"{}").unwrap();
        make_world_readable(&mounted).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(wrapper.path()), 0o700);
        assert_eq!(mode(&mounted), 0o755);
        assert_eq!(mode(&mounted.join("t.jsonl")), 0o644);
    }

    /// `container_user` reaches `--user`, and the default is never root.
    #[tokio::test]
    async fn fixes_container_user_is_configurable() {
        assert_eq!(DEFAULT_CONTAINER_USER, "65534:65534");
        let tmp = tempfile::tempdir().unwrap();
        let (prog, log) = fake_docker(tmp.path());
        let bundle = exec_bundle("python", "run.py", b"print(1)", r#"{"a":"int64"}"#);
        let cfg = PolyglotConfig {
            docker_command: prog.to_string_lossy().into_owned(),
            container_user: "1234:5678".into(),
            ..PolyglotConfig::default()
        };
        execute_polyglot(&bundle, None, &BTreeMap::new(), &cfg)
            .await
            .unwrap();
        let argv = std::fs::read_to_string(&log).unwrap().replace('"', "");
        assert!(argv.contains("--user 1234:5678"), "argv: {argv}");
    }

    /// Real Docker: the bundle runs as a non-root uid and its normal output still arrives.
    #[tokio::test]
    async fn fixes_container_bundle_runs_as_non_root_and_can_write_output() {
        let cfg = PolyglotConfig::default();
        if !docker_available_with(&cfg.docker_command).await {
            return;
        }
        let code = b"import os, json\nprint(json.dumps({'uid': os.getuid()}))\n";
        let bundle = exec_bundle("python", "run.py", code, r#"{"uid":"int64"}"#);
        let cfg = PolyglotConfig {
            allow_dev_fallback: false,
            force_dev_fallback: false,
            ..cfg
        };
        let res = execute_polyglot(&bundle, None, &BTreeMap::new(), &cfg)
            .await
            .unwrap();
        assert_eq!(res.sandbox_mode, SandboxMode::ContainerIsolated);
        let col = res.batches[0]
            .column(0)
            .as_any()
            .downcast_ref::<arrow::array::Int64Array>()
            .expect("int64 column");
        assert_ne!(col.value(0), 0, "bundle ran as root");
    }

    /// The 64 MiB cap is checked only after the child exits and all output is in memory, so a
    /// child can stream unbounded stdout (and stderr, which has no cap) into the host process
    /// until the timeout fires.
    #[tokio::test]
    async fn bug_output_cap_not_enforced_while_child_runs() {
        if find_host_binary(&["python", "python3"]).is_none() {
            return;
        }
        let code = b"import sys, time\nsys.stdout.write('x' * (65 * 1024 * 1024))\nsys.stdout.flush()\ntime.sleep(60)\n";
        let bundle = exec_bundle("python", "run.py", code, r#"{"a":"string"}"#);
        let cfg = PolyglotConfig {
            allow_dev_fallback: true,
            force_dev_fallback: true,
            timeout_secs: 10,
            ..PolyglotConfig::default()
        };
        let start = std::time::Instant::now();
        let err = execute_polyglot(&bundle, None, &BTreeMap::new(), &cfg)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("exceeds") && start.elapsed() < Duration::from_secs(8),
            "cap should stop the run as soon as it is exceeded; got {err:?} after {:?}",
            start.elapsed()
        );
    }

    /// Stderr beyond the cap is dropped, and a chatty stderr does not fail a successful run.
    #[tokio::test]
    async fn fixes_stderr_is_capped_without_failing_the_run() {
        if find_host_binary(&["python", "python3"]).is_none() {
            return;
        }
        let code =
            b"import sys\nsys.stderr.write('e' * (3 * 1024 * 1024))\nprint('{\"a\": \"ok\"}')\n";
        let bundle = exec_bundle("python", "run.py", code, r#"{"a":"string"}"#);
        let cfg = PolyglotConfig {
            allow_dev_fallback: true,
            force_dev_fallback: true,
            timeout_secs: 30,
            ..PolyglotConfig::default()
        };
        let res = execute_polyglot(&bundle, None, &BTreeMap::new(), &cfg)
            .await
            .unwrap();
        assert_eq!(res.batches[0].num_rows(), 1);
        assert!(res.stderr_tail.len() <= MAX_STDERR_BYTES);

        // The helper keeps only the first MAX_STDERR_BYTES and still drains the whole pipe.
        let data = vec![b'e'; 3 * 1024 * 1024];
        let kept = read_stderr_capped(&data[..], "python").await.unwrap();
        assert_eq!(kept.len(), MAX_STDERR_BYTES);
    }

    /// Dropping an in-flight container run runs `docker rm -f <name>` for its container.
    #[tokio::test]
    async fn fixes_container_guard_removes_on_drop() {
        let tmp = tempfile::tempdir().unwrap();
        let log = tmp.path().join("rm.log");
        #[cfg(windows)]
        let prog = {
            let p = tmp.path().join("rec_docker.cmd");
            std::fs::write(
                &p,
                format!("@echo off\r\necho %*>>\"{}\"\r\n", log.display()),
            )
            .unwrap();
            p
        };
        #[cfg(not(windows))]
        let prog = {
            use std::os::unix::fs::PermissionsExt;
            let p = tmp.path().join("rec_docker.sh");
            std::fs::write(
                &p,
                format!("#!/bin/sh\necho \"$@\" >> '{}'\n", log.display()),
            )
            .unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let docker = prog.to_string_lossy().into_owned();
        let fut = async {
            let _guard = ContainerGuard::new(&docker, "iceage-exec-test123");
            std::future::pending::<()>().await;
        };
        let _ = tokio::time::timeout(Duration::from_millis(50), fut).await;
        let mut seen = String::new();
        for _ in 0..50 {
            seen = std::fs::read_to_string(&log).unwrap_or_default();
            if seen.contains("rm") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            seen.replace('"', "").contains("rm -f iceage-exec-test123"),
            "expected rm -f after drop, got {seen:?}"
        );

        // A disarmed guard removes nothing.
        let log2 = std::fs::read_to_string(&log).unwrap();
        let mut g = ContainerGuard::new(&docker, "iceage-exec-other");
        g.disarm();
        drop(g);
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(std::fs::read_to_string(&log).unwrap(), log2);
    }

    #[test]
    fn fixes_sweep_parses_and_filters_by_deadline() {
        let out = "aaa111 iceage.exec=1,iceage.managed=1,iceage.deadline=1000\n\
                   bbb222 iceage.managed=1,iceage.deadline=5000,iceage.exec=1\n\
                   ccc333 iceage.managed=1\n\
                   ddd444 iceage.managed=1,iceage.deadline=notanumber\n\
                   eee555 iceage.deadline=999\n\
                   \n";
        assert_eq!(expired_container_ids(out, 2000), vec!["aaa111", "eee555"]);
        assert!(expired_container_ids(out, 500).is_empty());
        assert!(expired_container_ids("", 2000).is_empty());
    }

    /// A run whose future is dropped (client disconnect, cancelled task) kills only the
    /// `docker run` client; the container has no timeout of its own and keeps running.
    /// Needs Docker and the python:3.12-slim image. Cleans up the containers it finds.
    #[tokio::test]
    async fn bug_cancelled_container_run_leaves_container_running() {
        if !docker_available().await {
            return;
        }
        let tag = "iceage-review-exec-py:orphan-test";
        let ok = std::process::Command::new("docker")
            .args(["tag", "python:3.12-slim", tag])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            return;
        }
        let bundle = exec_bundle(
            "python",
            "run.py",
            b"import time\nwhile True: time.sleep(1)\n",
            r#"{"a":"string"}"#,
        );
        let cfg = PolyglotConfig {
            python_image: tag.into(),
            timeout_secs: 300,
            ..PolyglotConfig::from_env(false)
        };
        let _ = tokio::time::timeout(
            Duration::from_secs(8),
            execute_polyglot(&bundle, None, &BTreeMap::new(), &cfg),
        )
        .await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        let ps = std::process::Command::new("docker")
            .args(["ps", "-q", "--filter", &format!("ancestor={tag}")])
            .output()
            .unwrap();
        let ids: Vec<String> = String::from_utf8_lossy(&ps.stdout)
            .lines()
            .map(str::to_string)
            .collect();
        for id in &ids {
            let _ = std::process::Command::new("docker")
                .args(["rm", "-f", id])
                .output();
        }
        let _ = std::process::Command::new("docker")
            .args(["rmi", tag])
            .output();
        assert!(ids.is_empty(), "orphaned containers still running: {ids:?}");
    }

    /// int32 columns take `i64 as i32`: 3_000_000_000 is written as -1_294_967_296.
    #[test]
    fn bug_jsonl_int32_overflow_wraps_silently() {
        let mut spec = BTreeMap::new();
        spec.insert("n".to_string(), "int32".to_string());
        let schema = parse_output_schema(&spec).unwrap().unwrap();
        let res = parse_output(b"{\"n\":3000000000}\n", "jsonl", Some(&schema));
        match res {
            Err(_) => {}
            Ok(b) => {
                let v = b[0]
                    .column(0)
                    .as_any()
                    .downcast_ref::<arrow::array::Int32Array>()
                    .unwrap()
                    .value(0);
                panic!("3000000000 accepted into int32 as {v}");
            }
        }
    }

    /// Values that do not fit the declared type become plausible-looking data instead of an
    /// error: a float epoch becomes 1970-01-01, "maybe"/0.5 become false.
    #[test]
    fn bug_jsonl_lossy_coercions_are_silent() {
        let cases: [(&str, &str, &[u8]); 4] = [
            ("ts", "timestamp", b"{\"ts\":1.7e15}\n"),
            ("d", "date", b"{\"d\":19000.5}\n"),
            ("b", "bool", b"{\"b\":\"maybe\"}\n"),
            ("b", "bool", b"{\"b\":0.5}\n"),
        ];
        let mut accepted = Vec::new();
        for (col, ty, line) in cases {
            let spec = BTreeMap::from([(col.to_string(), ty.to_string())]);
            let schema = parse_output_schema(&spec).unwrap().unwrap();
            if parse_output(line, "jsonl", Some(&schema)).is_ok() {
                accepted.push(format!("{ty}: {}", String::from_utf8_lossy(line).trim()));
            }
        }
        assert!(accepted.is_empty(), "silently coerced: {accepted:?}");
    }

    #[test]
    fn jsonl_protocol_rejects_malformed_output_and_keeps_declared_types() {
        let spec = BTreeMap::from([
            ("id".to_string(), "int64".to_string()),
            ("name".to_string(), "string".to_string()),
        ]);
        let schema = parse_output_schema(&spec).unwrap().unwrap();
        // Not JSON, not an object, non-UTF-8, wrong type: all errors, never partial output.
        assert!(parse_output(b"{\"id\":1}\nnot json\n", "jsonl", Some(&schema)).is_err());
        assert!(parse_output(b"[1,2]\n", "jsonl", Some(&schema)).is_err());
        assert!(parse_output(b"\xff\xfe\n", "jsonl", Some(&schema)).is_err());
        assert!(parse_output(b"{\"id\":\"x\"}\n", "jsonl", Some(&schema)).is_err());
        assert!(parse_output(b"{\"id\":1.5}\n", "jsonl", Some(&schema)).is_err());
        // Huge single line parses; extra keys are dropped; missing keys are null.
        let big = format!(
            "{{\"id\":7,\"name\":\"{}\",\"extra\":1}}\n{{}}\n",
            "y".repeat(4 << 20)
        );
        let b = parse_output(big.as_bytes(), "jsonl", Some(&schema)).unwrap();
        assert_eq!(b[0].num_rows(), 2);
        assert_eq!(b[0].num_columns(), 2);
        assert_eq!(b[0].column_by_name("id").unwrap().null_count(), 1);
        // Unknown output_schema types are refused up front.
        let bad = BTreeMap::from([("x".to_string(), "decimal".to_string())]);
        assert!(parse_output_schema(&bad).is_err());
        // Empty output without a schema is an error, with a schema an empty batch.
        assert!(parse_output(b"", "jsonl", None).is_err());
        assert_eq!(
            parse_output(b"\n", "jsonl", Some(&schema)).unwrap()[0].num_rows(),
            0
        );
    }
}
