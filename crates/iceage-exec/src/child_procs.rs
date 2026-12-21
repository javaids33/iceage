//! Keep transform child processes and their staging folders from outliving the server (B13).
//!
//! - A run that is dropped or times out kills its child (`kill_on_drop`, in `polyglot.rs`).
//! - A hard kill of the server (SIGKILL, `Stop-Process`, a crash) runs no destructor. On Windows
//!   the server puts itself in a job object that kills every process in it when the server's last
//!   handle closes; children inherit the job. On Linux and macOS a hard kill can still leave the
//!   child running until it finishes or hits the transform timeout; in the container image the
//!   server is PID 1, so stopping the container stops the child too.
//! - Staging folders (`iceage_exec_*`, which hold copies of input rows) left by a hard kill are
//!   removed at the next start-up once they are older than any run can last.

use std::path::Path;
use std::time::{Duration, SystemTime};

use crate::polyglot::PolyglotConfig;

/// Prefix of the per-run staging folders.
pub const EXEC_DIR_PREFIX: &str = "iceage_exec_";

/// Make child processes this server starts die with it, even on a hard kill. Returns whether
/// that is in force (always `false` off Windows).
pub fn bind_children_to_this_process() -> bool {
    #[cfg(windows)]
    {
        match windows_job::kill_children_on_exit() {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(
                    "could not tie transform processes to the server's lifetime (job object): {e}"
                );
                false
            }
        }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Remove `iceage_exec_*` folders directly under `dir` whose last change is older than
/// `older_than`. Returns how many were removed.
pub fn remove_stale_exec_dirs(dir: &Path, older_than: Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with(EXEC_DIR_PREFIX) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let age = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .unwrap_or_default();
        if age < older_than {
            continue;
        }
        match std::fs::remove_dir_all(entry.path()) {
            Ok(()) => removed += 1,
            Err(e) => tracing::debug!("could not remove {}: {e}", entry.path().display()),
        }
    }
    removed
}

/// Folders older than this cannot belong to a run still in progress (twice the transform
/// timeout, at least 10 minutes), even one started by another IceAge on the same host.
pub fn stale_after(config: &PolyglotConfig) -> Duration {
    Duration::from_secs((config.timeout_secs.saturating_mul(2)).max(600))
}

/// Call once at server start-up: bind children to this process and remove staging folders left
/// by an earlier hard kill. Returns (children bound, folders removed).
pub fn prepare_host(config: &PolyglotConfig) -> (bool, usize) {
    let bound = bind_children_to_this_process();
    let age = stale_after(config);
    let mut removed = remove_stale_exec_dirs(&std::env::temp_dir(), age);
    if let Some(shared) = &config.shared_tmp_dir {
        removed += remove_stale_exec_dirs(shared, age);
    }
    (bound, removed)
}

#[cfg(windows)]
mod windows_job {
    use std::ffi::c_void;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    pub fn kill_children_on_exit() -> std::io::Result<()> {
        // SAFETY: plain Win32 calls with valid arguments; `info` is a zeroed POD struct of the
        // size passed. The job handle is intentionally never closed: the OS closes it when this
        // process exits, which is what kills the processes in the job.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                return Err(std::io::Error::last_os_error());
            }
            if AssignProcessToJobObject(job, GetCurrentProcess()) == 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_exec_dirs_are_removed_and_others_kept() {
        let root = tempfile::tempdir().unwrap();
        let stale = root.path().join("iceage_exec_abc123");
        std::fs::create_dir_all(stale.join("in")).unwrap();
        std::fs::write(stale.join("in").join("src.jsonl"), b"{\"id\":1}\n").unwrap();
        let other = root.path().join("someone_elses_dir");
        std::fs::create_dir_all(&other).unwrap();
        let file = root.path().join("iceage_exec_file.txt");
        std::fs::write(&file, b"x").unwrap();

        // Fresh folders are kept (a run may still be using them).
        assert_eq!(
            remove_stale_exec_dirs(root.path(), Duration::from_secs(600)),
            0
        );
        assert!(stale.exists());
        // Old enough: removed; other folders and plain files untouched.
        assert_eq!(remove_stale_exec_dirs(root.path(), Duration::ZERO), 1);
        assert!(!stale.exists());
        assert!(other.exists());
        assert!(file.exists());
        assert_eq!(
            stale_after(&PolyglotConfig::from_env(true)),
            Duration::from_secs(600)
        );
    }

    /// Helper for the test below: runs only in a child copy of the test binary.
    #[cfg(windows)]
    #[test]
    fn job_helper_process() {
        let Ok(pid_file) = std::env::var("ICEAGE_TEST_JOB_HELPER") else {
            return;
        };
        assert!(bind_children_to_this_process());
        let mut child = std::process::Command::new("ping")
            .args(["-n", "120", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::fs::write(&pid_file, child.id().to_string()).unwrap();
        // Block until the test kills this helper; the job object must then end `ping`.
        let _ = child.wait();
    }

    /// B13 on Windows: hard-killing the server process also kills the transform it started.
    #[cfg(windows)]
    #[test]
    fn hard_kill_of_the_server_kills_its_child_process() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let exe = std::env::current_exe().unwrap();
        let mut helper = std::process::Command::new(exe)
            .args([
                "--exact",
                "child_procs::tests::job_helper_process",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("ICEAGE_TEST_JOB_HELPER", &pid_file)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let pid: u32 = loop {
            if let Ok(p) = std::fs::read_to_string(&pid_file) {
                if let Ok(p) = p.trim().parse() {
                    break p;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "helper never started its child"
            );
            std::thread::sleep(Duration::from_millis(100));
        };
        let alive = |pid: u32| {
            let out = std::process::Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/NH"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
        };
        assert!(alive(pid), "the child is running before the kill");
        helper.kill().unwrap(); // TerminateProcess: no destructors run
        let _ = helper.wait();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while alive(pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(200));
        }
        assert!(!alive(pid), "child {pid} outlived the killed server");
    }
}
