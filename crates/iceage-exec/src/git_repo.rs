use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use iceage_core::bundle::{Bundle, GitProvenance, MANIFEST_FILE, MAX_ENTRIES, MAX_UNPACKED_BYTES};
use iceage_core::keyring::{public_id, sign_bundle, KeyStatus, Keyring};
use iceage_core::security::validate_identifier;
use iceage_core::{IceAgeError, Result};
use iceage_storage::db::GitRepoRecord;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitCommitInfo {
    pub sha: String,
    pub short_sha: String,
    pub author: String,
    pub email: String,
    pub timestamp: String,
    pub message: String,
    pub files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct PackagedGitBundle {
    pub bundle: Bundle,
    pub signed_props: BTreeMap<String, String>,
    pub sha256: String,
    pub provenance: GitProvenance,
}

/// Validate a Git remote URL or local repository path against option injection and `ext::`.
pub fn validate_git_location(source_type: &str, location: &str) -> Result<()> {
    let trimmed = location.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(IceAgeError::Security("empty or NUL git location".into()));
    }
    if trimmed.starts_with('-') {
        return Err(IceAgeError::Security(format!(
            "git location cannot start with '-': {location:?}"
        )));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("ext::") {
        return Err(IceAgeError::Security(format!(
            "git ext:: helper rejected: {location:?}"
        )));
    }
    match source_type {
        "local" => {
            let p = Path::new(trimmed);
            if !p.exists() {
                return Err(IceAgeError::NotFound(format!(
                    "local git path does not exist: {trimmed}"
                )));
            }
            Ok(())
        }
        "remote" => {
            if !(lower.starts_with("https://")
                || lower.starts_with("http://")
                || lower.starts_with("ssh://")
                || lower.starts_with("git://")
                || lower.starts_with("file://")
                || lower.starts_with("git@"))
            {
                return Err(IceAgeError::Security(format!(
                    "unsupported git remote URL scheme: {location:?}"
                )));
            }
            if lower.starts_with("ssh://") {
                let after_scheme = &trimmed[6..];
                let authority = after_scheme.split('/').next().unwrap_or("");
                if authority.is_empty() || authority.chars().any(char::is_whitespace) {
                    return Err(IceAgeError::Security(format!(
                        "invalid ssh git URL authority: {location:?}"
                    )));
                }
                let (user_opt, host_port) = match authority.rsplit_once('@') {
                    Some((u, h)) => (Some(u), h),
                    None => (None, authority),
                };
                if let Some(user) = user_opt {
                    if user.is_empty() || user.starts_with('-') {
                        return Err(IceAgeError::Security(format!(
                            "ssh git URL user cannot start with '-': {location:?}"
                        )));
                    }
                }
                let host = host_port.split(':').next().unwrap_or("");
                if host.is_empty() || host.starts_with('-') {
                    return Err(IceAgeError::Security(format!(
                        "ssh git URL host cannot start with '-': {location:?}"
                    )));
                }
            } else if lower.starts_with("git@") {
                let after_at = &trimmed[4..];
                let host = after_at.split(&[':', '/'][..]).next().unwrap_or("");
                if host.is_empty() || host.starts_with('-') || host.chars().any(char::is_whitespace)
                {
                    return Err(IceAgeError::Security(format!(
                        "git@ SSH host cannot start with '-': {location:?}"
                    )));
                }
            }
            Ok(())
        }
        other => Err(IceAgeError::InvalidInput(format!(
            "unknown git source_type {other:?} (expected 'local' or 'remote')"
        ))),
    }
}

pub fn validate_git_ref(git_ref: &str) -> Result<&str> {
    let trimmed = git_ref.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.contains('\0')
        || trimmed.contains("..")
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(IceAgeError::Security(format!(
            "invalid git ref: {git_ref:?}"
        )));
    }
    Ok(trimmed)
}

pub fn validate_subpath(subpath: &str) -> Result<String> {
    let norm = subpath.trim().replace('\\', "/");
    if norm.is_empty() || norm == "." {
        return Ok(String::new());
    }
    if norm.starts_with('-')
        || norm.starts_with('/')
        || norm.contains('\0')
        || norm.contains('\\')
        || norm.as_bytes().get(1) == Some(&b':')
    {
        return Err(IceAgeError::Security(format!(
            "illegal git subpath: {subpath:?}"
        )));
    }
    let mut parts = Vec::new();
    for seg in norm.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                return Err(IceAgeError::Security(format!(
                    "git subpath traversal rejected: {subpath:?}"
                )));
            }
            other => parts.push(other),
        }
    }
    Ok(parts.join("/"))
}

async fn run_git(repo_path: Option<&Path>, args: &[&str]) -> Result<Vec<u8>> {
    let mut cmd = Command::new("git");
    if let Some(p) = repo_path {
        cmd.arg("-C").arg(p);
    }
    // Disable ext:: transport protocol at CLI level as defense-in-depth
    cmd.env("GIT_ALLOW_PROTOCOL", "file:git:http:https:ssh");
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    cmd.args(args);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let out = cmd
        .output()
        .await
        .map_err(|e| IceAgeError::Git(format!("failed to invoke git: {e}")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(IceAgeError::Git(format!(
            "git {} failed: {}",
            args.first().copied().unwrap_or(""),
            stderr
        )));
    }
    Ok(out.stdout)
}

/// Resolve and sync a connected Git repository (`local` returns its path after verifying git top-level;
/// `remote` clones/fetches into `<repos_base_dir>/<repo.id>`).
pub async fn sync_repo(repo: &GitRepoRecord, repos_base_dir: &Path) -> Result<PathBuf> {
    validate_git_location(&repo.source_type, &repo.location)?;
    if repo.source_type == "local" {
        let p = PathBuf::from(repo.location.trim());
        let top = run_git(Some(&p), &["rev-parse", "--show-toplevel"]).await?;
        let top_str = String::from_utf8_lossy(&top).trim().to_string();
        if top_str.is_empty() {
            return Err(IceAgeError::Git(format!(
                "path is not a git repository: {}",
                p.display()
            )));
        }
        return Ok(p);
    }

    std::fs::create_dir_all(repos_base_dir)?;
    let checkout_dir = repos_base_dir.join(&repo.id);
    if checkout_dir.join(".git").exists() {
        run_git(Some(&checkout_dir), &["fetch", "--all", "--prune"]).await?;
    } else {
        let loc = repo.location.trim();
        let dest = checkout_dir.to_string_lossy().to_string();
        run_git(None, &["clone", "--", loc, &dest]).await?;
    }
    Ok(checkout_dir)
}

pub async fn list_commits(
    repo_path: &Path,
    subpath: Option<&str>,
    limit: usize,
) -> Result<Vec<GitCommitInfo>> {
    let lim = limit.clamp(1, 500).to_string();
    let sub_clean = subpath.map(validate_subpath).transpose()?;

    let mut args = vec![
        "log",
        "-n",
        &lim,
        "--name-only",
        "--format=%x1e%H%x1f%h%x1f%an%x1f%ae%x1f%aI%x1f%s",
        "--",
    ];
    let sub_ref;
    if let Some(ref s) = sub_clean {
        if !s.is_empty() {
            sub_ref = s.clone();
            args.push(&sub_ref);
        }
    }

    let raw = run_git(Some(repo_path), &args).await?;
    let text = String::from_utf8_lossy(&raw);
    let mut commits = Vec::new();
    for record in text.split('\x1e') {
        let trimmed = record.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut lines = trimmed.lines();
        let Some(header) = lines.next() else {
            continue;
        };
        let parts: Vec<&str> = header.split('\x1f').collect();
        if parts.len() < 6 {
            continue;
        }
        let files: Vec<String> = lines
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .map(|l| l.to_string())
            .collect();
        commits.push(GitCommitInfo {
            sha: parts[0].to_string(),
            short_sha: parts[1].to_string(),
            author: parts[2].to_string(),
            email: parts[3].to_string(),
            timestamp: parts[4].to_string(),
            message: parts[5].to_string(),
            files,
        });
    }
    Ok(commits)
}

pub async fn diff_commits(
    repo_path: &Path,
    base_ref: &str,
    head_ref: &str,
    subpath: Option<&str>,
) -> Result<String> {
    let base = validate_git_ref(base_ref)?;
    let head = validate_git_ref(head_ref)?;
    let sub_clean = subpath.map(validate_subpath).transpose()?;

    let mut args = vec!["diff", base, head, "--"];
    let sub_ref;
    if let Some(ref s) = sub_clean {
        if !s.is_empty() {
            sub_ref = s.clone();
            args.push(&sub_ref);
        }
    }
    let raw = run_git(Some(repo_path), &args).await?;
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

#[allow(clippy::too_many_arguments)]
pub async fn package_from_git(
    repo_id: &str,
    repo_path: &Path,
    remote_url: Option<&str>,
    git_ref: &str,
    subpath: Option<&str>,
    signing_key: &SigningKey,
    keyring: Option<&Keyring>,
    target_override: Option<&str>,
) -> Result<PackagedGitBundle> {
    if let Some(kr) = keyring {
        let pub_hex = public_id(signing_key);
        match kr.get_by_pubkey(&pub_hex) {
            Some(entry) if entry.status == KeyStatus::Active => {}
            Some(entry) => {
                return Err(IceAgeError::Keyring(format!(
                    "signing key {} has status {:?}; must be ACTIVE",
                    entry.key_id, entry.status
                )));
            }
            None => {
                return Err(IceAgeError::Keyring(
                    "signing key is not registered as ACTIVE in keyring".into(),
                ));
            }
        }
    }

    let valid_ref = validate_git_ref(git_ref)?;
    let sub_clean = subpath
        .map(validate_subpath)
        .transpose()?
        .unwrap_or_default();

    // Check working-tree cleanliness
    let status_bytes = run_git(Some(repo_path), &["status", "--porcelain"]).await?;
    let dirty = !String::from_utf8_lossy(&status_bytes).trim().is_empty();

    // Resolve commit SHA and commit metadata
    let rev_arg = format!("{valid_ref}^{{commit}}");
    let sha_bytes = run_git(Some(repo_path), &["rev-parse", "--verify", &rev_arg]).await?;
    let commit_sha = String::from_utf8_lossy(&sha_bytes).trim().to_string();

    let meta_bytes = run_git(
        Some(repo_path),
        &["log", "-1", "--format=%an <%ae>%x1f%s", &commit_sha],
    )
    .await?;
    let meta_str = String::from_utf8_lossy(&meta_bytes);
    let mut meta_parts = meta_str.trim().split('\x1f');
    let author = meta_parts.next().map(|s| s.to_string());
    let message = meta_parts.next().map(|s| s.to_string());

    // Resolve branch name if ref points to a branch
    let branch_bytes = run_git(Some(repo_path), &["rev-parse", "--abbrev-ref", valid_ref]).await;
    let branch_name = match branch_bytes {
        Ok(b) => {
            let s = String::from_utf8_lossy(&b).trim().to_string();
            if s.is_empty() || s == "HEAD" {
                Some(valid_ref.to_string())
            } else {
                Some(s)
            }
        }
        Err(_) => Some(valid_ref.to_string()),
    };

    // Extract tree at commit_sha in-memory using `git archive --format=tar`
    let tar_bytes = if sub_clean.is_empty() {
        run_git(Some(repo_path), &["archive", "--format=tar", &commit_sha]).await?
    } else {
        run_git(
            Some(repo_path),
            &["archive", "--format=tar", &commit_sha, "--", &sub_clean],
        )
        .await?
    };

    let mut files = extract_archive_tar_in_memory(&tar_bytes, &sub_clean)?;
    if !files.contains_key(MANIFEST_FILE) {
        return Err(IceAgeError::Bundle(format!(
            "missing {MANIFEST_FILE} at ref {valid_ref:?} subpath {sub_clean:?}"
        )));
    }

    if let Some(target) = target_override {
        validate_identifier(target, true)?;
        let raw_manifest = files
            .get(MANIFEST_FILE)
            .ok_or_else(|| IceAgeError::Bundle("missing manifest.json".into()))?;
        let mut val: serde_json::Value = serde_json::from_slice(raw_manifest)?;
        let obj = val
            .as_object_mut()
            .ok_or_else(|| IceAgeError::Bundle("manifest.json must be a JSON object".into()))?;
        obj.insert(
            "target".to_string(),
            serde_json::Value::String(target.to_string()),
        );
        files.insert(MANIFEST_FILE.to_string(), serde_json::to_vec_pretty(&val)?);
    }

    let provenance = GitProvenance {
        repo_id: repo_id.to_string(),
        remote_url: remote_url.map(|s| s.to_string()),
        branch: branch_name,
        commit_sha,
        author,
        message,
        dirty,
        subpath: if sub_clean.is_empty() {
            None
        } else {
            Some(sub_clean)
        },
    };

    let mut bundle = Bundle::new(files)?;
    bundle.inject_git_provenance(provenance.clone())?;
    let sha256 = bundle.sha256()?;
    let signed_props = sign_bundle(&bundle, signing_key)?;

    Ok(PackagedGitBundle {
        bundle,
        signed_props,
        sha256,
        provenance,
    })
}

fn extract_archive_tar_in_memory(
    tar_bytes: &[u8],
    strip_prefix: &str,
) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut archive = tar::Archive::new(Cursor::new(tar_bytes));
    let mut files = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut total_bytes: usize = 0;
    let mut entry_count: usize = 0;

    let prefix_with_slash = if strip_prefix.is_empty() {
        String::new()
    } else {
        format!("{}/", strip_prefix.trim_end_matches('/'))
    };

    let entries = archive
        .entries()
        .map_err(|e| IceAgeError::Git(format!("failed reading git archive tar: {e}")))?;

    for entry_res in entries {
        entry_count += 1;
        if entry_count > MAX_ENTRIES {
            return Err(IceAgeError::Bundle(format!(
                "git archive exceeds max entry count ({MAX_ENTRIES})"
            )));
        }
        let mut entry =
            entry_res.map_err(|e| IceAgeError::Git(format!("corrupt git archive entry: {e}")))?;
        let et = entry.header().entry_type();
        if et.is_symlink() || et.is_hard_link() {
            return Err(IceAgeError::Security(
                "symlinks/hardlinks are forbidden in packaged bundles".into(),
            ));
        }
        let raw_path = entry
            .path()
            .map_err(|e| IceAgeError::Git(format!("invalid archive path: {e}")))?
            .to_string_lossy()
            .replace('\\', "/");

        if raw_path == "pax_global_header"
            || et.is_pax_global_extensions()
            || et.is_pax_local_extensions()
        {
            continue;
        }
        if et.is_dir() {
            continue;
        }
        if !et.is_file() {
            continue;
        }

        let rel = if !prefix_with_slash.is_empty() {
            match raw_path.strip_prefix(&prefix_with_slash) {
                Some(r) => r.to_string(),
                None => continue,
            }
        } else {
            raw_path
        };

        if rel.is_empty()
            || rel.contains("..")
            || rel.starts_with('/')
            || rel.starts_with("target/")
            || rel.contains("/target/")
            || rel.starts_with(".git/")
        {
            continue;
        }
        if !seen.insert(rel.clone()) {
            return Err(IceAgeError::Bundle(format!(
                "duplicate archive entry: {rel:?}"
            )));
        }

        let declared = entry.header().size().unwrap_or(0) as usize;
        if total_bytes.saturating_add(declared) > MAX_UNPACKED_BYTES {
            return Err(IceAgeError::Bundle(format!(
                "git archive exceeds {MAX_UNPACKED_BYTES} byte limit"
            )));
        }
        let mut buf = Vec::new();
        let remaining = (MAX_UNPACKED_BYTES - total_bytes + 1) as u64;
        entry
            .by_ref()
            .take(remaining)
            .read_to_end(&mut buf)
            .map_err(|e| IceAgeError::Git(format!("failed reading archive entry {rel}: {e}")))?;
        total_bytes += buf.len();
        if total_bytes > MAX_UNPACKED_BYTES {
            return Err(IceAgeError::Bundle(format!(
                "git archive exceeds {MAX_UNPACKED_BYTES} byte limit"
            )));
        }
        files.insert(rel, buf);
    }
    Ok(files)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitToBranchResult {
    pub branch: String,
    pub commit_sha: String,
    pub files_written: usize,
    pub pushed: bool,
}

/// Safely write and commit `files` (relative path -> UTF-8 content) to `branch` inside `repo_path`
/// without disrupting the currently checked-out working tree. Handles brand-new/empty repos,
/// new branches, and existing branches cleanly via a temporary git worktree (or isolated clone).
pub async fn commit_files_to_branch(
    repo_path: &Path,
    branch: &str,
    files: &BTreeMap<String, String>,
    commit_message: &str,
    push: bool,
) -> Result<CommitToBranchResult> {
    let valid_branch = validate_git_ref(branch)?;
    if files.is_empty() {
        return Err(IceAgeError::InvalidInput(
            "commit_files_to_branch requires at least one file".into(),
        ));
    }
    let mut validated_files: Vec<(String, &str)> = Vec::with_capacity(files.len());
    for (rel, content) in files {
        let clean = validate_subpath(rel)?;
        if clean.is_empty() {
            return Err(IceAgeError::Security(format!(
                "invalid target file path in gitops commit: {rel:?}"
            )));
        }
        validated_files.push((clean, content.as_str()));
    }

    // Check if repo has any commits yet
    let has_head = run_git(Some(repo_path), &["rev-parse", "--verify", "HEAD"])
        .await
        .is_ok();
    let local_branch_ref = format!("refs/heads/{valid_branch}");
    let branch_exists = run_git(
        Some(repo_path),
        &["show-ref", "--verify", "--quiet", &local_branch_ref],
    )
    .await
    .is_ok();

    let current_branch = run_git(Some(repo_path), &["rev-parse", "--abbrev-ref", "HEAD"])
        .await
        .ok()
        .map(|b| String::from_utf8_lossy(&b).trim().to_string());

    // Use a temporary directory for an isolated git worktree so the main working tree is untouched.
    // Note: git forbids checking out the currently checked-out branch in a second worktree; in
    // that case (or an empty repo with no HEAD), create an isolated temporary clone/staging repo
    // and push the branch back into `repo_path` (or commit directly in a bare-safe way).
    let tmp = tempfile::TempDir::new()?;
    let wt_dir = tmp.path().join("wt");
    let wt_str = wt_dir.to_string_lossy().to_string();

    let use_worktree = has_head && current_branch.as_deref() != Some(valid_branch);

    let commit_sha = if use_worktree {
        if branch_exists {
            run_git(
                Some(repo_path),
                &["worktree", "add", "--", &wt_str, valid_branch],
            )
            .await?;
        } else {
            run_git(
                Some(repo_path),
                &["worktree", "add", "-b", valid_branch, "--", &wt_str, "HEAD"],
            )
            .await?;
        }

        let commit_res: Result<String> = async {
            write_files_to_dir(&wt_dir, &validated_files)?;
            run_git(Some(&wt_dir), &["add", "-A"]).await?;
            let msg = if commit_message.trim().is_empty() {
                "iceage: gitops export snapshot"
            } else {
                commit_message.trim()
            };
            run_git(
                Some(&wt_dir),
                &[
                    "-c",
                    "user.name=IceAge GitOps Bot",
                    "-c",
                    "user.email=gitops@iceage.local",
                    "commit",
                    "--allow-empty",
                    "-m",
                    msg,
                ],
            )
            .await?;
            let sha = run_git(Some(&wt_dir), &["rev-parse", "HEAD"]).await?;
            Ok(String::from_utf8_lossy(&sha).trim().to_string())
        }
        .await;

        let _ = run_git(
            Some(repo_path),
            &["worktree", "remove", "--force", "--", &wt_str],
        )
        .await;
        let _ = run_git(Some(repo_path), &["worktree", "prune"]).await;
        commit_res?
    } else {
        // Empty repo or target branch is currently checked out: build commit in an isolated temp repo
        // and fetch it cleanly into `repo_path` ref `refs/heads/<branch>` without touching working tree!
        std::fs::create_dir_all(&wt_dir)?;
        run_git(Some(&wt_dir), &["init", "-b", valid_branch]).await?;
        if branch_exists {
            let src = repo_path.to_string_lossy().to_string();
            let refspec = format!("refs/heads/{valid_branch}:refs/heads/{valid_branch}");
            run_git(Some(&wt_dir), &["fetch", "--", &src, &refspec]).await?;
            run_git(Some(&wt_dir), &["checkout", "-f", valid_branch]).await?;
        }
        write_files_to_dir(&wt_dir, &validated_files)?;
        run_git(Some(&wt_dir), &["add", "-A"]).await?;
        let msg = if commit_message.trim().is_empty() {
            "iceage: gitops export snapshot"
        } else {
            commit_message.trim()
        };
        run_git(
            Some(&wt_dir),
            &[
                "-c",
                "user.name=IceAge GitOps Bot",
                "-c",
                "user.email=gitops@iceage.local",
                "commit",
                "--allow-empty",
                "-m",
                msg,
            ],
        )
        .await?;
        let sha = run_git(Some(&wt_dir), &["rev-parse", "HEAD"]).await?;
        let sha_str = String::from_utf8_lossy(&sha).trim().to_string();

        // Fetch the new commit into `repo_path` updating `refs/heads/<valid_branch>`
        let refspec = format!("+refs/heads/{valid_branch}:refs/heads/{valid_branch}");
        run_git(Some(repo_path), &["fetch", "--", &wt_str, &refspec]).await?;
        sha_str
    };

    let mut pushed = false;
    if push {
        run_git(Some(repo_path), &["push", "origin", valid_branch]).await?;
        pushed = true;
    }

    Ok(CommitToBranchResult {
        branch: valid_branch.to_string(),
        commit_sha,
        files_written: validated_files.len(),
        pushed,
    })
}

fn write_files_to_dir(dir: &Path, files: &[(String, &str)]) -> Result<()> {
    for (rel, content) in files {
        let dest = iceage_core::security::safe_join_within(dir, rel)?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, content.as_bytes())?;
    }
    Ok(())
}

/// Read UTF-8 text files from a Git branch/ref without modifying the working tree.
pub async fn read_files_from_branch(
    repo_path: &Path,
    git_ref: &str,
    subpath: Option<&str>,
) -> Result<BTreeMap<String, String>> {
    let valid_ref = validate_git_ref(git_ref)?;
    let sub_clean = subpath
        .map(validate_subpath)
        .transpose()?
        .unwrap_or_default();
    let rev_arg = format!("{valid_ref}^{{commit}}");
    let sha_bytes = run_git(Some(repo_path), &["rev-parse", "--verify", &rev_arg]).await?;
    let commit_sha = String::from_utf8_lossy(&sha_bytes).trim().to_string();

    let tar_bytes = if sub_clean.is_empty() {
        run_git(Some(repo_path), &["archive", "--format=tar", &commit_sha]).await?
    } else {
        run_git(
            Some(repo_path),
            &["archive", "--format=tar", &commit_sha, "--", &sub_clean],
        )
        .await?
    };

    let raw_files = extract_archive_tar_in_memory(&tar_bytes, &sub_clean)?;
    let mut out = BTreeMap::new();
    for (k, v) in raw_files {
        if let Ok(s) = String::from_utf8(v) {
            out.insert(k, s);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    async fn git_cmd(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn rejects_option_injection_and_ext_protocol() {
        assert!(validate_git_location("remote", "ext::sh -c id").is_err());
        assert!(validate_git_location("remote", "--upload-pack=evil").is_err());
        assert!(validate_git_location("remote", "ssh://-oProxyCommand=id/repo.git").is_err());
        assert!(
            validate_git_location("remote", "ssh://-oProxyCommand=id@github.com/org/repo.git")
                .is_err()
        );
        assert!(validate_git_location("remote", "ssh://git@-oProxyCommand=id/repo.git").is_err());
        assert!(validate_git_location("remote", "git@-oProxyCommand=id:org/repo.git").is_err());
        assert!(validate_git_location("remote", "ssh://git@github.com/org/repo.git").is_ok());
        assert!(validate_git_location("remote", "git@github.com:org/repo.git").is_ok());
        assert!(validate_git_location("local", "-rf").is_err());
        assert!(validate_git_ref("-evil").is_err());
        assert!(validate_git_ref("main..feat").is_err());
        assert!(validate_subpath("../secret").is_err());
        assert!(validate_subpath("/etc/passwd").is_err());
    }

    #[tokio::test]
    async fn local_git_repo_log_diff_and_package_with_provenance() {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path();

        git_cmd(repo, &["init", "-b", "main"]).await;
        git_cmd(repo, &["config", "user.name", "Alice Engineer"]).await;
        git_cmd(repo, &["config", "user.email", "alice@iceage.dev"]).await;

        let tdir = repo.join("transforms/revenue");
        std::fs::create_dir_all(&tdir).unwrap();
        std::fs::write(
            tdir.join("manifest.json"),
            br#"{"name":"rev","version":"1.0.0","kind":"sql","target":"mart.rev","entrypoint":"query.sql","inputs":{"orders":"raw.orders"}}"#,
        )
        .unwrap();
        std::fs::write(tdir.join("query.sql"), b"SELECT 1 AS rev").unwrap();

        git_cmd(repo, &["add", "."]).await;
        git_cmd(repo, &["commit", "-m", "initial revenue transform"]).await;

        std::fs::write(tdir.join("query.sql"), b"SELECT 2 AS rev").unwrap();
        git_cmd(repo, &["add", "."]).await;
        git_cmd(repo, &["commit", "-m", "bump revenue query"]).await;

        let commits = list_commits(repo, Some("transforms/revenue"), 10)
            .await
            .unwrap();
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].message, "bump revenue query");
        assert_eq!(commits[1].message, "initial revenue transform");
        assert!(commits[0].files.iter().any(|f| f.ends_with("query.sql")));

        let diff = diff_commits(
            repo,
            &commits[1].sha,
            &commits[0].sha,
            Some("transforms/revenue"),
        )
        .await
        .unwrap();
        assert!(diff.contains("-SELECT 1 AS rev"));
        assert!(diff.contains("+SELECT 2 AS rev"));

        let mut kr = Keyring::default();
        let (_k, priv_hex) = kr.generate_key("ci", "alice@iceage.dev").unwrap();
        let sk = iceage_core::keyring::signing_key_from_hex(&priv_hex).unwrap();

        let packaged = package_from_git(
            "repo-1",
            repo,
            None,
            "HEAD",
            Some("transforms/revenue"),
            &sk,
            Some(&kr),
            Some("mart.rev_override"),
        )
        .await
        .unwrap();

        assert!(!packaged.provenance.dirty);
        assert_eq!(packaged.provenance.commit_sha, commits[0].sha);
        assert_eq!(
            packaged.provenance.subpath.as_deref(),
            Some("transforms/revenue")
        );
        let manifest = packaged.bundle.manifest().unwrap();
        assert_eq!(manifest.target.as_deref(), Some("mart.rev_override"));
        assert_eq!(manifest.git.as_ref().unwrap().commit_sha, commits[0].sha);

        // Verify signature passes against keyring
        let packed_bytes = packaged.bundle.pack().unwrap();
        iceage_core::keyring::verify_bundle(
            &packed_bytes,
            &packaged.signed_props,
            &kr,
            Some("mart.rev_override"),
            true,
        )
        .unwrap();

        // Untracked file marks dirty = true
        std::fs::write(repo.join("scratch.txt"), b"dirty").unwrap();
        let pkg_dirty = package_from_git(
            "repo-1",
            repo,
            None,
            "HEAD",
            Some("transforms/revenue"),
            &sk,
            Some(&kr),
            None,
        )
        .await
        .unwrap();
        assert!(pkg_dirty.provenance.dirty);
    }

    #[tokio::test]
    async fn commit_files_to_branch_does_not_disrupt_main_working_tree() {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path();

        git_cmd(repo, &["init", "-b", "main"]).await;
        git_cmd(repo, &["config", "user.name", "Alice"]).await;
        git_cmd(repo, &["config", "user.email", "alice@iceage.dev"]).await;
        std::fs::write(repo.join("README.md"), b"# main\n").unwrap();
        git_cmd(repo, &["add", "."]).await;
        git_cmd(repo, &["commit", "-m", "init"]).await;

        // Dirty local file on main must remain untouched
        std::fs::write(repo.join("local_wip.txt"), b"do not touch").unwrap();

        let mut files = BTreeMap::new();
        files.insert(
            "iceage-deployment.yaml".to_string(),
            "version: 1\ncatalogs: []\n".to_string(),
        );
        files.insert("workflows/ci.yaml".to_string(), "name: ci\n".to_string());

        let res1 = commit_files_to_branch(
            repo,
            "iceage-gitops-export",
            &files,
            "export snapshot 1",
            false,
        )
        .await
        .unwrap();
        assert_eq!(res1.branch, "iceage-gitops-export");
        assert_eq!(res1.files_written, 2);
        assert!(!res1.commit_sha.is_empty());

        // Main branch working tree still intact
        assert_eq!(
            std::fs::read_to_string(repo.join("local_wip.txt")).unwrap(),
            "do not touch"
        );
        assert!(!repo.join("iceage-deployment.yaml").exists());

        // Update existing export branch
        files.insert(
            "iceage-deployment.yaml".to_string(),
            "version: 2\ncatalogs: []\n".to_string(),
        );
        let res2 = commit_files_to_branch(
            repo,
            "iceage-gitops-export",
            &files,
            "export snapshot 2",
            false,
        )
        .await
        .unwrap();
        assert_ne!(res1.commit_sha, res2.commit_sha);

        // Read back from branch without checkout
        let read_back = read_files_from_branch(repo, "iceage-gitops-export", None)
            .await
            .unwrap();
        assert!(read_back["iceage-deployment.yaml"].contains("version: 2"));
        assert_eq!(read_back["workflows/ci.yaml"], "name: ci\n");
    }
}
