#[test]
fn json_stdout_is_pure_json_without_tracing_pollution() {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join(".iceage").join("state.db");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_iceage"))
        .args([
            "--json",
            "--state-db",
            db_path.to_str().unwrap(),
            "keys",
            "list",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout must be pure valid JSON with no log lines");
    assert!(parsed.is_array());

    // Also verify `guardrails list --json` emits pure JSON
    let out_gr = std::process::Command::new(env!("CARGO_BIN_EXE_iceage"))
        .args([
            "--json",
            "--state-db",
            db_path.to_str().unwrap(),
            "guardrails",
            "list",
        ])
        .output()
        .unwrap();
    assert!(out_gr.status.success());
    let stdout_gr = String::from_utf8(out_gr.stdout).unwrap();
    let parsed_gr: serde_json::Value = serde_json::from_str(&stdout_gr)
        .expect("guardrails list --json stdout must be pure valid JSON");
    assert_eq!(parsed_gr.as_array().unwrap().len(), 1);
}

fn dead_url() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("http://{}", l.local_addr().unwrap())
}

/// `run_remote` returns Ok(false) for diff/run/pr ab/guardrails check/hooks test, and
/// `run_cli` then runs the command against the LOCAL state DB and catalogs without a word,
/// although the user pointed the CLI at a server.
#[test]
fn bug_api_url_silently_falls_back_to_local_execution() {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join(".iceage").join("state.db");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_iceage"))
        .args([
            "--api-url",
            &dead_url(),
            "--state-db",
            db_path.to_str().unwrap(),
            "guardrails",
            "check",
            "pr-123",
        ])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(
        !db_path.exists(),
        "a local state DB was created although --api-url was given; stderr={stderr}"
    );
}

#[test]
fn fixes_api_url_unsupported_commands_error_nonzero() {
    let cases: &[&[&str]] = &[
        &["diff", "a.b.c", "--base", "main", "--head", "dev"],
        &["run", "a.b.c"],
        &["pr", "ab", "--bundles", "d1,d2"],
        &["pr", "open", "--bundle", "somedir"],
        &["guardrails", "check", "pr-1"],
        &["hooks", "test", "hook-1"],
    ];
    for case in cases {
        let tmp = tempfile::TempDir::new().unwrap();
        let db_path = tmp.path().join(".iceage").join("state.db");
        let mut args = vec![
            "--api-url".to_string(),
            dead_url(),
            "--state-db".to_string(),
            db_path.to_str().unwrap().to_string(),
        ];
        args.extend(case.iter().map(|a| a.to_string()));
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_iceage"))
            .args(&args)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{case:?} succeeded");
        assert!(
            stderr.contains("not supported with --api-url"),
            "{case:?}: stderr={stderr}"
        );
        assert!(!db_path.exists(), "{case:?} created a local state DB");
    }
}

#[test]
fn failing_command_exits_1_with_single_error_line_and_no_stdout() {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join(".iceage").join("state.db");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_iceage"))
        .args([
            "--json",
            "--state-db",
            db_path.to_str().unwrap(),
            "guardrails",
            "check",
            "no-such-pr",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        out.stdout.is_empty(),
        "stdout must stay empty on error in --json mode"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.starts_with("error: "), "stderr={stderr}");
    assert_eq!(stderr.trim_end().lines().count(), 1, "stderr={stderr}");

    // Bad flags are clap usage errors: exit 2.
    let usage = std::process::Command::new(env!("CARGO_BIN_EXE_iceage"))
        .args(["status", "--no-such-flag"])
        .output()
        .unwrap();
    assert_eq!(usage.status.code(), Some(2));
}
