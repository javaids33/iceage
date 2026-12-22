use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use arrow::array::RecordBatch;
use arrow::compute::cast;
use arrow::datatypes::{DataType, Field, Schema};
use arrow_ipc::reader::StreamReader;
use arrow_ipc::writer::StreamWriter;
use tempfile::TempDir;
use wasmtime::{Caller, Config, Engine, Linker, Module, ResourceLimiter, Store, Trap};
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
/// Default wall-clock limit for one WASM run. Fuel only bounds computation; this bounds time.
pub const DEFAULT_WASM_TIMEOUT_SECS: u64 = 30;
/// WASI errno `ENOSYS`, returned for the denied `poll_oneoff` call.
const WASI_ENOSYS: i32 = 52;

/// Caps guest memory and table growth across the whole store, not per memory: a module with
/// several memories (multi-memory) would otherwise reach the cap once per memory.
pub struct WasmResourceLimiter {
    max_memory_bytes: usize,
    max_table_elements: usize,
    total_memory_bytes: usize,
    total_table_elements: usize,
}

impl WasmResourceLimiter {
    pub fn new(max_memory_bytes: usize, max_table_elements: usize) -> Self {
        Self {
            max_memory_bytes,
            max_table_elements,
            total_memory_bytes: 0,
            total_table_elements: 0,
        }
    }
}

impl Default for WasmResourceLimiter {
    fn default() -> Self {
        Self::new(MEMORY_LIMIT_BYTES, TABLE_ELEMENTS_LIMIT)
    }
}

impl ResourceLimiter for WasmResourceLimiter {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        // A single request over the cap is an ordinary failed `memory.grow` (returns -1).
        if desired > self.max_memory_bytes {
            return Ok(false);
        }
        let total = self
            .total_memory_bytes
            .saturating_add(desired.saturating_sub(current));
        if total > self.max_memory_bytes {
            return Err(wasmtime::Error::msg(format!(
                "WASM total memory across all linear memories would be {total} bytes, over the {} MiB cap",
                self.max_memory_bytes / (1024 * 1024)
            )));
        }
        self.total_memory_bytes = total;
        Ok(true)
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired > self.max_table_elements {
            return Ok(false);
        }
        let total = self
            .total_table_elements
            .saturating_add(desired.saturating_sub(current));
        if total > self.max_table_elements {
            return Err(wasmtime::Error::msg(format!(
                "WASM total table elements across all tables would be {total}, over the {} element cap",
                self.max_table_elements
            )));
        }
        self.total_table_elements = total;
        Ok(true)
    }
}

/// Replace WASI `poll_oneoff` with one that returns `ENOSYS`. A clock sleep inside it runs on the
/// host, uses no fuel and is not interrupted by epochs, so a guest could hold the thread forever.
pub fn deny_poll_oneoff<T: 'static>(linker: &mut Linker<T>) -> wasmtime::Result<()> {
    linker.allow_shadowing(true);
    linker.func_wrap(
        "wasi_snapshot_preview1",
        "poll_oneoff",
        |_caller: Caller<'_, T>, _a: i32, _b: i32, _c: i32, _d: i32| WASI_ENOSYS,
    )?;
    Ok(())
}

/// Advance the engine epoch once `timeout` passes. Dropping the returned sender cancels it.
pub fn spawn_epoch_ticker(engine: &Engine, timeout: Duration) -> std::sync::mpsc::Sender<()> {
    let (stop, stop_rx) = std::sync::mpsc::channel::<()>();
    let ticker_engine = engine.clone();
    std::thread::spawn(move || {
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = stop_rx.recv_timeout(timeout) {
            ticker_engine.increment_epoch();
        }
    });
    stop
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
/// - Wall-clock limit (`DEFAULT_WASM_TIMEOUT_SECS`): epoch interruption stops guest code, and
///   the WASI `poll_oneoff` call (clock sleeps run on the host and cannot be preempted by an
///   epoch) is denied with `ENOSYS`
/// - `ResourceLimiter` (`512 MiB` memory cap, `100_000` table elements)
/// - Captured stdout (`64 MiB` cap) decoded as Arrow IPC stream, stderr (`64 KiB` cap)
pub fn execute_wasm(
    wasm_bytes: &[u8],
    inputs: &BTreeMap<String, Vec<RecordBatch>>,
    fuel: Option<u64>,
) -> Result<Vec<RecordBatch>> {
    execute_wasm_with_timeout(wasm_bytes, inputs, fuel, DEFAULT_WASM_TIMEOUT_SECS)
}

/// Like [`execute_wasm`] with an explicit wall-clock limit in seconds.
pub fn execute_wasm_with_timeout(
    wasm_bytes: &[u8],
    inputs: &BTreeMap<String, Vec<RecordBatch>>,
    fuel: Option<u64>,
    timeout_secs: u64,
) -> Result<Vec<RecordBatch>> {
    let timeout = Duration::from_secs(timeout_secs.max(1));
    // `wasmtime-wasi` 29 internally drives WASI futures with Tokio (`block_on`), which panics
    // if invoked directly on a Tokio runtime thread. Always run on a dedicated OS thread so both
    // sync and async callers work, and so the caller can stop waiting if a host call blocks
    // past the epoch deadline (defence in depth; the thread is then abandoned).
    let wasm_owned = wasm_bytes.to_vec();
    let inputs_owned = inputs.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(execute_wasm_inner(
            &wasm_owned,
            &inputs_owned,
            fuel,
            timeout,
        ));
    });
    match rx.recv_timeout(timeout + Duration::from_secs(5)) {
        Ok(res) => res,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(IceAgeError::Execution(format!(
            "WASM exceeded the {timeout_secs}s wall-clock limit and did not stop"
        ))),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(IceAgeError::Execution(
            "WASM sandbox thread panicked".into(),
        )),
    }
}

fn execute_wasm_inner(
    wasm_bytes: &[u8],
    inputs: &BTreeMap<String, Vec<RecordBatch>>,
    fuel: Option<u64>,
    timeout: Duration,
) -> Result<Vec<RecordBatch>> {
    let mut config = Config::new();
    config.consume_fuel(true);
    config.epoch_interruption(true);
    // Transforms use one linear memory; refusing the multi-memory proposal removes the case where
    // the cap would have to hold across several. The summed limiter still applies.
    config.wasm_multi_memory(false);
    let engine = Engine::new(&config)
        .map_err(|e| IceAgeError::Execution(format!("wasmtime engine init failed: {e}")))?;

    let module = Module::new(&engine, wasm_bytes)
        .map_err(|e| IceAgeError::Execution(format!("WASM module compile failed: {e}")))?;

    let in_dir = TempDir::new()?;
    // Staged inputs are for this process only; `TempDir` uses the umask (usually 0755).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(in_dir.path(), std::fs::Permissions::from_mode(0o700))?;
    }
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
        limiter: WasmResourceLimiter::new(MEMORY_LIMIT_BYTES, TABLE_ELEMENTS_LIMIT),
    };
    let mut store = Store::new(&engine, state);
    store
        .set_fuel(fuel.unwrap_or(DEFAULT_FUEL))
        .map_err(|e| IceAgeError::Execution(format!("set_fuel failed: {e}")))?;
    store.limiter(|s| &mut s.limiter);
    // Trap once the ticker below advances the epoch past the deadline.
    store.set_epoch_deadline(1);

    let mut linker: Linker<WasmStoreState> = Linker::new(&engine);
    add_to_linker_sync(&mut linker, |s: &mut WasmStoreState| &mut s.wasi)
        .map_err(|e| IceAgeError::Execution(format!("WASI linker setup failed: {e}")))?;
    deny_poll_oneoff(&mut linker)
        .map_err(|e| IceAgeError::Execution(format!("WASI poll_oneoff override failed: {e}")))?;

    let instance = linker
        .instantiate(&mut store, &module)
        .map_err(|e| IceAgeError::Execution(format!("WASM instantiation failed: {e}")))?;

    let start = instance
        .get_typed_func::<(), ()>(&mut store, "_start")
        .map_err(|e| IceAgeError::Execution(format!("WASM missing _start export: {e}")))?;

    // Ticker: advance the epoch when the deadline passes; dropping `_stop` cancels it.
    let _stop = spawn_epoch_ticker(&engine, timeout);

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
                Trap::Interrupt => format!(
                    "exceeded the {}s wall-clock limit (stopped)",
                    timeout.as_secs()
                ),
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

    /// With multi-memory enabled on the engine, the limiter itself must refuse the second memory.
    #[test]
    fn fixes_wasm_memories_capped_in_total_by_limiter() {
        let mut config = Config::new();
        config.wasm_multi_memory(true);
        let engine = Engine::new(&config).unwrap();
        let module = Module::new(
            &engine,
            r#"(module (memory 4096) (memory 4096) (memory 4096))"#,
        )
        .unwrap();
        let mut store = Store::new(&engine, WasmResourceLimiter::default());
        store.limiter(|l| l);
        let err = Linker::new(&engine)
            .instantiate(&mut store, &module)
            .unwrap_err();
        assert!(format!("{err:?}").contains("512 MiB cap"), "got: {err:?}");
    }

    #[test]
    fn fixes_wasm_tables_capped_in_total() {
        let mut limiter = WasmResourceLimiter::default();
        assert!(limiter.table_growing(0, 60_000, None).unwrap());
        let err = limiter.table_growing(0, 60_000, None).unwrap_err();
        assert!(err.to_string().contains("100000 element cap"), "got: {err}");
        // Growing within what is already counted still works.
        assert!(limiter.table_growing(60_000, 100_000, None).unwrap());

        let mut config = Config::new();
        config.wasm_multi_memory(true);
        let engine = Engine::new(&config).unwrap();
        let module = Module::new(
            &engine,
            r#"(module (table 60000 funcref) (table 60000 funcref))"#,
        )
        .unwrap();
        let mut store = Store::new(&engine, WasmResourceLimiter::default());
        store.limiter(|l| l);
        let err = Linker::new(&engine)
            .instantiate(&mut store, &module)
            .unwrap_err();
        assert!(format!("{err:?}").contains("element cap"), "got: {err:?}");
    }

    /// Fuel counts instructions, not time: a WASI `poll_oneoff` clock sleep uses no fuel, so a
    /// module can hold the sandbox thread for as long as it likes (here 3 s on 10k fuel; with
    /// u64::MAX ns it never returns). There is no wall-clock limit around execute_wasm.
    #[test]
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

    #[test]
    fn fixes_wasm_wall_clock_epoch_stops_compute_loop() {
        let wat = br#"(module (func (export "_start") (loop $l br $l)))"#;
        let start = std::time::Instant::now();
        let err = execute_wasm_with_timeout(wat, &BTreeMap::new(), Some(u64::MAX), 1)
            .unwrap_err()
            .to_string();
        assert!(err.contains("wall-clock"), "got: {err}");
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
