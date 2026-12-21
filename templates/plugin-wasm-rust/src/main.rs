//! Minimal IceAge QualityCheck plugin for wasm32-wasip1.
//! Reads one JSON-RPC request line from stdin, writes one response line to stdout.
use std::io::{BufRead, Write};

use serde_json::{json, Value};

fn main() {
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    let req: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let params = req.get("params").cloned().unwrap_or(json!({}));
    let inputs = params.get("inputs").cloned().unwrap_or(json!({}));
    let response = match params.get("action").and_then(|a| a.as_str()) {
        Some("health_check") => json!({"jsonrpc": "2.0", "id": id, "result": {
            "status": "passed", "logs": ["ready"], "checks": []}}),
        Some("check") => json!({"jsonrpc": "2.0", "id": id, "result": check(&inputs)}),
        other => json!({"jsonrpc": "2.0", "id": id, "error": {
            "code": -32601, "message": format!("unknown action {other:?}")}}),
    };
    let _ = writeln!(std::io::stdout().lock(), "{response}");
}

/// `inputs.data.rows` is either an inline array or `{"path": "/inputs/rows.jsonl"}`.
fn rows(inputs: &Value) -> Vec<Value> {
    match inputs.pointer("/data/rows") {
        Some(Value::Array(a)) => a.clone(),
        Some(v) => v
            .get("path")
            .and_then(|p| p.as_str())
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
            .unwrap_or_default(),
        None => Vec::new(),
    }
}

fn check(inputs: &Value) -> Value {
    let column = inputs.get("column").and_then(|c| c.as_str()).unwrap_or("id");
    let rows = rows(inputs);
    let nulls = rows.iter().filter(|r| r.get(column).map_or(true, Value::is_null)).count();
    json!({
        "status": if nulls == 0 { "passed" } else { "failed" },
        "logs": [format!("{} rows, {nulls} with NULL {column}", rows.len())],
        "artifacts": {"rows": rows.len(), "nulls": nulls},
        "checks": [{"name": format!("not_null_{column}"), "ok": nulls == 0,
                    "detail": format!("{nulls} NULLs")}],
    })
}
