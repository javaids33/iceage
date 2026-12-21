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
    let parsed: serde_json::Value = serde_json::from_str(&stdout)
        .expect("stdout must be pure valid JSON with no log lines");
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
