use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::Arc;

use arrow::array::RecordBatch;
use arrow::compute::cast;
use arrow::datatypes::{DataType, Field, Schema};
use arrow_ipc::reader::StreamReader;
use arrow_ipc::writer::StreamWriter;
use tempfile::TempDir;
use wasmtime::{Config, Engine, Linker, Module, ResourceLimiter, Store, Trap};
use wasmtime_wasi::pipe::MemoryOutputPipe;
use wasmtime_wasi::preview1::{add_to_linker_sync, WasiP1Ctx};
use wasmtime_wasi::{DirPerms, FilePerms, I32Exit, WasiCtxBuilder};

use iceage_core::security::{redact_secrets, validate_alias};
use iceage_core::{IceAgeError, Result};

pub const DEFAULT_FUEL: u64 = 5_000_000_000;
pub const MEMORY_LIMIT_BYTES: usize = 512 * 1024 * 1024;
pub const TABLE_ELEMENTS_LIMIT: usize = 100_000;
pub const MAX_STDOUT_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_STDERR_BYTES: usize = 64 * 1024;

struct WasmResourceLimiter {
    max_memory_bytes: usize,
    max_table_elements: usize,
}

impl ResourceLimiter for WasmResourceLimiter {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= self.max_memory_bytes)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= self.max_table_elements)
    }
}

struct WasmStoreState {
    wasi: WasiP1Ctx,
    limiter: WasmResourceLimiter,
}

/// Normalize Arrow `Utf8` / `Utf8View` columns to `LargeUtf8` so WASM transforms
/// using `as_string::<i64>()` (like `transforms/anomaly_detector`) always receive one layout.
pub fn normalize_large_strings(batch: &RecordBatch) -> Result<RecordBatch> {
    let mut new_fields = Vec::with_capacity(batch.num_columns());
    let mut new_cols = Vec::with_capacity(batch.num_columns());
    let mut changed = false;

    for (idx, field) in batch.schema().fields().iter().enumerate() {
        let col = batch.column(idx);
        match field.data_type() {
            DataType::Utf8 | DataType::Utf8View => {
                changed = true;
                new_fields.push(Field::new(
                    field.name(),
                    DataType::LargeUtf8,
                    field.is_nullable(),
                ));
                let casted = cast(col.as_ref(), &DataType::LargeUtf8).map_err(|e| {
                    IceAgeError::Execution(format!(
                        "failed casting column {:?} to LargeUtf8: {e}",
                        field.name()
                    ))
                })?;
                new_cols.push(casted);
            }
            _ => {
                new_fields.push(field.as_ref().clone());
                new_cols.push(col.clone());
            }
        }
    }

    if !changed {
        return Ok(batch.clone());
    }
    let schema = Arc::new(Schema::new(new_fields));
    RecordBatch::try_new(schema, new_cols)
        .map_err(|e| IceAgeError::Execution(format!("RecordBatch LargeUtf8 normalize failed: {e}")))
}

/// Execute a WASI WebAssembly transform in a strict zero-trust sandbox:
/// - No network, no host env vars, no CLI args
/// - `/in` preopened strictly read-only (`DirPerms::READ` & `FilePerms::READ`)
/// - Fuel limit (`5_000_000_000` default)
/// - `ResourceLimiter` (`512 MiB` memory cap, `100_000` table elements)
/// - Captured stdout (`64 MiB` cap) decoded as Arrow IPC stream, stderr (`64 KiB` cap)
pub fn execute_wasm(
    wasm_bytes: &[u8],
    inputs: &BTreeMap<String, Vec<RecordBatch>>,
    fuel: Option<u64>,
) -> Result<Vec<RecordBatch>> {
    // `wasmtime-wasi` 29 internally drives WASI futures with Tokio (`block_on`), which panics
    // if invoked directly on a Tokio runtime thread. Offload to a fresh OS thread whenever an
    // ambient Tokio runtime is active so both sync and async callers work safely.
    if tokio::runtime::Handle::try_current().is_ok() {
        let wasm_owned = wasm_bytes.to_vec();
        let inputs_owned = inputs.clone();
        let handle =
            std::thread::spawn(move || execute_wasm_inner(&wasm_owned, &inputs_owned, fuel));
        return handle
            .join()
            .map_err(|_| IceAgeError::Execution("WASM sandbox thread panicked".into()))?;
    }
    execute_wasm_inner(wasm_bytes, inputs, fuel)
}

fn execute_wasm_inner(
    wasm_bytes: &[u8],
    inputs: &BTreeMap<String, Vec<RecordBatch>>,
    fuel: Option<u64>,
) -> Result<Vec<RecordBatch>> {
    let mut config = Config::new();
    config.consume_fuel(true);
    let engine = Engine::new(&config)
        .map_err(|e| IceAgeError::Execution(format!("wasmtime engine init failed: {e}")))?;

    let module = Module::new(&engine, wasm_bytes)
        .map_err(|e| IceAgeError::Execution(format!("WASM module compile failed: {e}")))?;

    let in_dir = TempDir::new()?;
    for (alias, raw_batches) in inputs {
        validate_alias(alias)?;
        let normalized: Vec<RecordBatch> = raw_batches
            .iter()
            .map(normalize_large_strings)
            .collect::<Result<Vec<_>>>()?;
        let Some(first) = normalized.first() else {
            continue;
        };
        let path = in_dir.path().join(format!("{alias}.arrow"));
        let file = std::fs::File::create(&path)?;
        let mut writer = StreamWriter::try_new(file, &first.schema()).map_err(|e| {
            IceAgeError::Execution(format!("Arrow IPC input writer init failed: {e}"))
        })?;
        for b in &normalized {
            writer.write(b).map_err(|e| {
                IceAgeError::Execution(format!("Arrow IPC input write failed: {e}"))
            })?;
        }
        writer
            .finish()
            .map_err(|e| IceAgeError::Execution(format!("Arrow IPC input finish failed: {e}")))?;
    }

    let stdout_pipe = MemoryOutputPipe::new(MAX_STDOUT_BYTES);
    let stderr_pipe = MemoryOutputPipe::new(MAX_STDERR_BYTES);

    let mut wasi_builder = WasiCtxBuilder::new();
    wasi_builder
        .stdout(stdout_pipe.clone())
        .stderr(stderr_pipe.clone())
        .preopened_dir(in_dir.path(), "/in", DirPerms::READ, FilePerms::READ)
        .map_err(|e| IceAgeError::Execution(format!("WASI preopened_dir /in failed: {e}")))?;
    let wasi = wasi_builder.build_p1();

    let state = WasmStoreState {
        wasi,
        limiter: WasmResourceLimiter {
            max_memory_bytes: MEMORY_LIMIT_BYTES,
            max_table_elements: TABLE_ELEMENTS_LIMIT,
        },
    };
    let mut store = Store::new(&engine, state);
    store
        .set_fuel(fuel.unwrap_or(DEFAULT_FUEL))
        .map_err(|e| IceAgeError::Execution(format!("set_fuel failed: {e}")))?;
    store.limiter(|s| &mut s.limiter);

    let mut linker: Linker<WasmStoreState> = Linker::new(&engine);
    add_to_linker_sync(&mut linker, |s: &mut WasmStoreState| &mut s.wasi)
        .map_err(|e| IceAgeError::Execution(format!("WASI linker setup failed: {e}")))?;

    let instance = linker
        .instantiate(&mut store, &module)
        .map_err(|e| IceAgeError::Execution(format!("WASM instantiation failed: {e}")))?;

    let start = instance
        .get_typed_func::<(), ()>(&mut store, "_start")
        .map_err(|e| IceAgeError::Execution(format!("WASM missing _start export: {e}")))?;

    let call_res = start.call(&mut store, ());
    drop(store);

    let stderr_raw = stderr_pipe.contents();
    let stderr_text = String::from_utf8_lossy(&stderr_raw);
    let stderr_tail = redact_secrets(
        stderr_text
            .chars()
            .rev()
            .take(500)
            .collect::<String>()
            .chars()
            .rev()
            .collect::<String>()
            .trim(),
    );

    if let Err(err) = call_res {
        if let Some(exit) = err.downcast_ref::<I32Exit>() {
            if exit.0 != 0 {
                return Err(IceAgeError::Execution(format!(
                    "WASM exited with code {}: {}",
                    exit.0, stderr_tail
                )));
            }
        } else if let Some(trap) = err.downcast_ref::<Trap>() {
            let reason = match trap {
                Trap::OutOfFuel => "fuel exhausted (runaway computation stopped)".to_string(),
                other => format!("WASM trap ({other:?})"),
            };
            return Err(IceAgeError::Execution(if stderr_tail.is_empty() {
                reason
            } else {
                format!("{reason}: {stderr_tail}")
            }));
        } else {
            return Err(IceAgeError::Execution(format!(
                "WASM execution error: {err} {stderr_tail}"
            )));
        }
    }

    let stdout_raw = stdout_pipe.contents();
    if stdout_raw.is_empty() {
        return Err(IceAgeError::Execution(
            "WASM produced empty stdout (expected Arrow IPC stream)".into(),
        ));
    }

    let reader = StreamReader::try_new(Cursor::new(stdout_raw.as_ref()), None).map_err(|e| {
        IceAgeError::Execution(format!("WASM stdout is not valid Arrow IPC stream: {e}"))
    })?;
    let mut batches = Vec::new();
    for batch_res in reader {
        let batch = batch_res.map_err(|e| {
            IceAgeError::Execution(format!("WASM stdout Arrow batch decode error: {e}"))
        })?;
        batches.push(batch);
    }
    Ok(batches)
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::array::{Float64Array, StringArray};
    use std::path::PathBuf;

    #[test]
    fn executes_real_anomaly_detector_wasm_with_utf8_normalization() {
        let wasm_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../transforms/anomaly_detector/transform.wasm");
        if !wasm_path.exists() {
            return;
        }
        let wasm = std::fs::read(&wasm_path).unwrap();

        let schema = Arc::new(Schema::new(vec![
            Field::new("reading_id", DataType::Utf8, false),
            Field::new("sensor", DataType::Utf8, false),
            Field::new("value", DataType::Float64, false),
        ]));
        // 9 normal readings near 10.0 and 1 obvious anomaly at 100.0 (z_score > 2.0)
        let mut ids = Vec::new();
        let mut sensors = Vec::new();
        let mut vals = Vec::new();
        for i in 0..9 {
            ids.push(format!("r{i}"));
            sensors.push("temp-1".to_string());
            vals.push(10.0 + (i as f64) * 0.01);
        }
        ids.push("r_anom".to_string());
        sensors.push("temp-1".to_string());
        vals.push(100.0);

        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(StringArray::from(ids)),
                Arc::new(StringArray::from(sensors)),
                Arc::new(Float64Array::from(vals)),
            ],
        )
        .unwrap();

        let mut inputs = BTreeMap::new();
        inputs.insert("readings".to_string(), vec![batch]);

        let out = execute_wasm(&wasm, &inputs, None).unwrap();
        let total_rows: usize = out.iter().map(|b| b.num_rows()).sum();
        assert_eq!(total_rows, 1);
        let id_col = out[0]
            .column_by_name("reading_id")
            .unwrap()
            .as_any()
            .downcast_ref::<arrow::array::LargeStringArray>()
            .or_else(|| None);
        if let Some(arr) = id_col {
            assert_eq!(arr.value(0), "r_anom");
        } else {
            let arr = out[0]
                .column_by_name("reading_id")
                .unwrap()
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap();
            assert_eq!(arr.value(0), "r_anom");
        }
    }

    #[test]
    fn enforces_fuel_exhaustion_memory_cap_and_readonly_in_dir() {
        // 1) Infinite loop exhausts fuel
        let wat_loop = br#"(module
            (func (export "_start")
                (loop $l
                    br $l
                )
            )
        )"#;
        let err = execute_wasm(wat_loop, &BTreeMap::new(), Some(50_000))
            .unwrap_err()
            .to_string();
        assert!(err.contains("fuel"), "expected fuel error, got: {err}");

        // 2) Excessive memory growth (> 512 MiB = 8192 pages) is rejected by ResourceLimiter
        let wat_oom = br#"(module
            (import "wasi_snapshot_preview1" "proc_exit"
                (func $proc_exit (param i32)))
            (memory (export "memory") 1)
            (func (export "_start")
                ;; Verify memory.grow(9000) returns -1 because WasmResourceLimiter caps at 512 MiB
                (if (i32.ge_s (memory.grow (i32.const 9000)) (i32.const 0))
                    (then unreachable)
                )
                ;; Exit with code 42 so we prove memory.grow returned -1 cleanly
                (call $proc_exit (i32.const 42))
            )
        )"#;
        let err_oom = execute_wasm(wat_oom, &BTreeMap::new(), Some(1_000_000))
            .unwrap_err()
            .to_string();
        assert!(
            err_oom.contains("42"),
            "expected proc_exit(42) proving memory.grow denied, got: {err_oom}"
        );

        // 3) Attempting to write inside /in (preopened read-only) via WASI path_open fails
        // WASI path_open signature:
        // (fd: i32, dirflags: i32, path_ptr: i32, path_len: i32, oflags: i32,
        //  fs_rights_base: i64, fs_rights_inheriting: i64, fdflags: i32, fd_out_ptr: i32) -> errno: i32
        // fd=3 is the first preopened dir (/in). oflags=1 (O_CREAT), rights_base=64 (FD_WRITE).
        let wat_ro = br#"(module
            (import "wasi_snapshot_preview1" "path_open"
                (func $path_open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "proc_exit"
                (func $proc_exit (param i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "evil.txt")
            (func (export "_start")
                (local $errno i32)
                (local.set $errno
                    (call $path_open
                        (i32.const 3)      ;; preopened /in fd
                        (i32.const 0)      ;; dirflags
                        (i32.const 0)      ;; path "evil.txt"
                        (i32.const 8)      ;; path_len
                        (i32.const 1)      ;; oflags = O_CREAT
                        (i64.const 64)     ;; rights_base = RIGHT_FD_WRITE
                        (i64.const 64)     ;; rights_inheriting
                        (i32.const 0)      ;; fdflags
                        (i32.const 64)     ;; opened_fd out ptr
                    )
                )
                ;; Must return non-zero errno (e.g., EROFS / EACCES / ENOTCAPABLE)
                (if (i32.eq (local.get $errno) (i32.const 0))
                    (then (call $proc_exit (i32.const 0)))
                )
                (call $proc_exit (local.get $errno))
            )
        )"#;
        let ro_err = execute_wasm(wat_ro, &BTreeMap::new(), Some(1_000_000))
            .unwrap_err()
            .to_string();
        assert!(
            ro_err.contains("exited with code"),
            "expected non-zero errno exit on /in write attempt, got: {ro_err}"
        );
    }

    /// The limiter checks each memory against 512 MiB on its own; with multi-memory a module
    /// declares several and commits more than the cap in total (3 x 256 MiB here).
    #[test]
    #[ignore = "bug: WASM memory cap is per linear memory; multi-memory modules exceed 512 MiB total"]
    fn bug_wasm_multi_memory_exceeds_total_memory_cap() {
        let wat = br#"(module
            (import "wasi_snapshot_preview1" "proc_exit" (func $proc_exit (param i32)))
            (memory $m0 (export "memory") 4096)
            (memory $m1 4096)
            (memory $m2 4096)
            (func (export "_start")
                (memory.fill $m0 (i32.const 0) (i32.const 1) (i32.const 0x0FFFFFFF))
                (memory.fill $m1 (i32.const 0) (i32.const 1) (i32.const 0x0FFFFFFF))
                (memory.fill $m2 (i32.const 0) (i32.const 1) (i32.const 0x0FFFFFFF))
                (call $proc_exit (i32.const 42))))"#;
        let err = execute_wasm(wat, &BTreeMap::new(), Some(1_000_000))
            .unwrap_err()
            .to_string();
        assert!(
            !err.contains("exited with code 42"),
            "module committed 768 MiB under a 512 MiB cap: {err}"
        );
    }

    /// Fuel counts instructions, not time: a WASI `poll_oneoff` clock sleep uses no fuel, so a
    /// module can hold the sandbox thread for as long as it likes (here 3 s on 10k fuel; with
    /// u64::MAX ns it never returns). There is no wall-clock limit around execute_wasm.
    #[test]
    #[ignore = "bug: no wall-clock limit on WASM; poll_oneoff sleeps bypass the fuel limit"]
    fn bug_wasm_poll_oneoff_sleep_escapes_fuel_limit() {
        let wat = br#"(module
            (import "wasi_snapshot_preview1" "poll_oneoff"
                (func $poll (param i32 i32 i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "proc_exit" (func $proc_exit (param i32)))
            (memory (export "memory") 1)
            (func (export "_start")
                (i64.store (i32.const 0) (i64.const 0))
                (i32.store8 (i32.const 8) (i32.const 0))
                (i32.store (i32.const 16) (i32.const 1))
                (i64.store (i32.const 24) (i64.const 3000000000))
                (i64.store (i32.const 32) (i64.const 0))
                (i32.store16 (i32.const 40) (i32.const 0))
                (drop (call $poll (i32.const 0) (i32.const 64) (i32.const 1) (i32.const 128)))
                (call $proc_exit (i32.const 7))))"#;
        let start = std::time::Instant::now();
        let _ = execute_wasm(wat, &BTreeMap::new(), Some(10_000));
        let took = start.elapsed();
        assert!(
            took < std::time::Duration::from_millis(1500),
            "10k fuel bought {took:?} of wall-clock time"
        );
    }
}
