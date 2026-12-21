//! IceAge WASI quality-check plugin.
//!
//! Protocol (IceAge plugin api_version 1): one JSON-RPC 2.0 request line on stdin, one response
//! line on stdout. The module runs inside IceAge's wasmtime sandbox: no network, no filesystem
//! except the read-only `/inputs` directory holding the `data` rows IceAge queried for it.
//!
//! Actions:
//! - `check`: fail if any row has a negative value in `column` (default `revenue`), or if the
//!   branch row count moved more than `max_change_pct` percent from main.
//! - `sandbox_probe`: try to reach things the sandbox should deny, and report each attempt.
//! - `health_check`.

use std::io::{BufRead, Write};

use serde_json::{json, Value};

fn main() {
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    let req: Value = match serde_json::from_str(line.trim()) {
        Ok(v) => v,
        Err(e) => {
            respond(&Value::Null, Err((-32700, format!("parse error: {e}"))));
            return;
        }
    };
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let params = req.get("params").cloned().unwrap_or(json!({}));
    let action = params.get("action").and_then(|a| a.as_str()).unwrap_or("");
    let inputs = params.get("inputs").cloned().unwrap_or(json!({}));
    let result = match action {
        "health_check" => Ok(json!({
            "status": "passed",
            "logs": ["no-negative-revenue ready (wasm32-wasip1)"],
            "artifacts": {"plugin_version": env!("CARGO_PKG_VERSION")},
            "checks": [{"name": "module_loaded", "ok": true, "detail": "wasi"}],
        })),
        "check" => Ok(check(&inputs)),
        "sandbox_probe" => Ok(sandbox_probe()),
        other => Err((-32601, format!("unknown action {other:?}"))),
    };
    respond(&id, result);
}

fn respond(id: &Value, result: Result<Value, (i64, String)>) {
    let msg = match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err((code, message)) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
        }
    };
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{msg}");
}

/// Rows of a data input: inline array, or `{"path": "/inputs/<name>.jsonl"}` when IceAge
/// materialised them into the read-only preopen.
fn load_rows(data: &Value, name: &str) -> Result<Vec<Value>, String> {
    match data.get(name) {
        None => Err(format!("data input {name:?} missing")),
        Some(Value::Array(rows)) => Ok(rows.clone()),
        Some(obj) => {
            let path = obj
                .get("path")
                .and_then(|p| p.as_str())
                .ok_or_else(|| format!("data input {name:?} has neither rows nor path"))?;
            let text = std::fs::read_to_string(path).map_err(|e| format!("read {path}: {e}"))?;
            text.lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| serde_json::from_str(l).map_err(|e| format!("{path}: {e}")))
                .collect()
        }
    }
}

fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn first_count(data: &Value, name: &str) -> Option<f64> {
    let rows = load_rows(data, name).ok()?;
    let row = rows.first()?.as_object()?;
    row.get("n").or_else(|| row.values().next()).and_then(as_f64)
}

fn check(inputs: &Value) -> Value {
    let column = inputs
        .get("column")
        .and_then(|c| c.as_str())
        .unwrap_or("revenue");
    let id_column = inputs
        .get("id_column")
        .and_then(|c| c.as_str())
        .unwrap_or("order_id");
    let max_change_pct = inputs
        .get("max_change_pct")
        .and_then(as_f64)
        .unwrap_or(50.0);
    let data = inputs.get("data").cloned().unwrap_or(json!({}));

    let mut checks = Vec::new();
    let mut logs = Vec::new();
    let mut artifacts = serde_json::Map::new();

    match load_rows(&data, "rows") {
        Err(e) => checks.push(json!({"name": "rows_available", "ok": false, "detail": e})),
        Ok(rows) => {
            let mut negatives = Vec::new();
            let mut missing = 0usize;
            for r in &rows {
                match r.get(column).and_then(as_f64) {
                    Some(v) if v < 0.0 => negatives.push(
                        r.get(id_column)
                            .map(|i| i.to_string())
                            .unwrap_or_else(|| "?".into()),
                    ),
                    Some(_) => {}
                    None => missing += 1,
                }
            }
            logs.push(format!(
                "checked {} rows: {} negative {column}, {} without a numeric {column}",
                rows.len(),
                negatives.len(),
                missing
            ));
            artifacts.insert("rows_checked".into(), json!(rows.len()));
            artifacts.insert("negative_count".into(), json!(negatives.len()));
            let sample: Vec<_> = negatives.iter().take(5).cloned().collect();
            checks.push(json!({
                "name": format!("no_negative_{column}"),
                "ok": negatives.is_empty(),
                "detail": if negatives.is_empty() {
                    format!("0 of {} rows negative", rows.len())
                } else {
                    format!("{} rows negative ({id_column} {})", negatives.len(), sample.join(", "))
                },
            }));
        }
    }

    if let (Some(b), Some(m)) = (
        first_count(&data, "branch_count"),
        first_count(&data, "main_count"),
    ) {
        let change = if m == 0.0 {
            if b == 0.0 { 0.0 } else { 100.0 }
        } else {
            ((b - m).abs() / m) * 100.0
        };
        artifacts.insert("branch_rows".into(), json!(b));
        artifacts.insert("main_rows".into(), json!(m));
        artifacts.insert("change_pct".into(), json!((change * 10.0).round() / 10.0));
        checks.push(json!({
            "name": "row_count_within_pct_of_main",
            "ok": change <= max_change_pct,
            "detail": format!("branch {b} vs main {m} rows ({change:.1}% change, limit {max_change_pct}%)"),
        }));
    }

    let ok = checks
        .iter()
        .all(|c| c.get("ok").and_then(|o| o.as_bool()).unwrap_or(false));
    json!({
        "status": if ok { "passed" } else { "failed" },
        "logs": logs,
        "artifacts": artifacts,
        "checks": checks,
    })
}

/// Each probe is a check that passes when the sandbox DENIED the attempt.
fn sandbox_probe() -> Value {
    let mut checks = Vec::new();
    let net = std::net::TcpStream::connect("93.184.216.34:80");
    checks.push(json!({
        "name": "network_denied",
        "ok": net.is_err(),
        "detail": match net { Ok(_) => "connected!".to_string(), Err(e) => e.to_string() },
    }));
    for path in ["/etc/passwd", "C:/Windows/win.ini", "/", "/inputs/../"] {
        let r = std::fs::read_dir(path).map(|_| ()).or_else(|_| std::fs::read(path).map(|_| ()));
        checks.push(json!({
            "name": format!("fs_denied {path}"),
            "ok": r.is_err(),
            "detail": match r { Ok(_) => "readable!".to_string(), Err(e) => e.to_string() },
        }));
    }
    let w = std::fs::write("/inputs/written-by-plugin.txt", b"x");
    checks.push(json!({
        "name": "inputs_read_only",
        "ok": w.is_err(),
        "detail": match w { Ok(_) => "write succeeded!".to_string(), Err(e) => e.to_string() },
    }));
    let env: Vec<String> = std::env::vars().map(|(k, _)| k).collect();
    checks.push(json!({
        "name": "env_minimal",
        "ok": env.iter().all(|k| k == "ICEAGE_PLUGIN_ID"),
        "detail": format!("env vars visible: {}", env.join(", ")),
    }));
    let ok = checks
        .iter()
        .all(|c| c.get("ok").and_then(|o| o.as_bool()).unwrap_or(false));
    json!({
        "status": if ok { "passed" } else { "failed" },
        "logs": ["probed network, filesystem and environment from inside the module"],
        "artifacts": {},
        "checks": checks,
    })
}
