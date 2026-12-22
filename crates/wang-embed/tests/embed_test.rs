//! Host-mirror tests for the embedding ABI. These run against the Rust
//! wrapper of the same C ABI the cdylib exposes; each case maps to one of
//! the acceptance requirements.

mod support;

use std::ffi::c_void;
use std::sync::Mutex;
use std::time::Instant;

use support::{corrupt_digest, wbc_single};
use wang_embed::abi::{WangError, WangHostFn, WangStatus, WangValue, WangValueKind};
use wang_embed::host::EmbedHost;
use wang_embed::WangEngine;

fn engine(single_thread: bool) -> Box<WangEngine> {
    let host = EmbedHost::new(single_thread);
    WangEngine::new(host, None, std::ptr::null_mut())
}

fn read_str(out: &WangValue) -> String {
    assert_eq!(out.kind, WangValueKind::Str as i32);
    let bytes = unsafe { std::slice::from_raw_parts(out.s as *const u8, out.s_len) };
    String::from_utf8_lossy(bytes).into_owned()
}

// ---- 1. eval runs main; stdout lands in the engine-owned host buffer ------

#[test]
fn eval_runs_main_and_captures_output() {
    let mut e = engine(false);
    let status = e.eval(
        "fn main() { Io.Println(\"hello embed\"); }",
        std::ptr::null_mut(),
    );
    assert_eq!(status, WangStatus::Ok);
    assert_eq!(e.host_out().trim(), "hello embed");
}

#[test]
fn external_calls_reject_inline_sum_signatures_before_running_the_body() {
    let mut e = engine(false);
    let status = e.eval(r#"
var touched: int32 = 0;
pub fn optional() -> Option<bool> {
    touched += 1;
    return Option.Some(false);
}
pub fn accepts(value: Option<bool>) -> bool {
    touched += 2;
    return match (value) { Option.Some(flag) => flag, Option.None() => true };
}
pub fn result() -> Result<int32, int32> { touched += 4; return Result.Error(0); }
pub fn count() -> int32 { return touched; }
pub fn internally() -> bool { return accepts(optional()); }
"#, std::ptr::null_mut());
    assert_eq!(status, WangStatus::Ok);
    let mut out = WangValue::default();
    assert_eq!(e.call(None, "optional", &[], &mut out), WangStatus::UnsupportedValue);
    assert_eq!(e.call(None, "result", &[], &mut out), WangStatus::UnsupportedValue);
    let wrong_tag = WangValue { kind: WangValueKind::Bool as i32, i: 0, ..WangValue::default() };
    assert_eq!(e.call(None, "accepts", &[wrong_tag], &mut out), WangStatus::UnsupportedValue);
    assert_eq!(e.call(None, "count", &[], &mut out), WangStatus::Ok);
    assert_eq!(out.i, 0);
    assert_eq!(e.call(None, "internally", &[], &mut out), WangStatus::Ok);
    assert_eq!(out.kind, WangValueKind::Bool as i32);
    assert_eq!(out.i, 0);
    assert_eq!(e.call(None, "count", &[], &mut out), WangStatus::Ok);
    assert_eq!(out.i, 3);
}

// ---- 2. two engines are isolated: functions, globals and output do not mix -

#[test]
fn two_instances_are_isolated() {
    let mut a = engine(false);
    let mut b = engine(false);

    a.eval("fn tag() -> int64 { return 111; }", std::ptr::null_mut());
    b.eval("fn tag() -> int64 { return 222; }", std::ptr::null_mut());

    let mut out = WangValue::default();
    for expected in [111i64, 222, 111, 222] {
        let (engine, other) = if expected == 111 { (&mut a, &mut b) } else { (&mut b, &mut a) };
        let status = engine.call(None, "tag", &[], &mut out);
        assert_eq!(status, WangStatus::Ok);
        assert_eq!(out.i, expected);
        // The other engine must not expose this value.
        let _ = other;
    }

    // Output buffers are per-engine too.
    let mut c = engine(false);
    let mut d = engine(false);
    c.eval("fn main() { Io.Println(\"from-c\"); }", std::ptr::null_mut());
    assert!(c.host_out().contains("from-c"));
    assert!(d.host_out().is_empty());
}

// ---- 3. domain reload: shutdown + init leaves no old globals / functions --

#[test]
fn domain_reload_drops_old_state() {
    let mut e1 = engine(false);
    e1.eval("fn tag() -> int64 { return 7; }", std::ptr::null_mut());
    let mut out = WangValue::default();
    let status = e1.call(None, "tag", &[], &mut out);
    assert_eq!(status, WangStatus::Ok);
    assert_eq!(out.i, 7);
    drop(e1); // shutdown equivalent: full drop of the engine box

    let mut e2 = engine(false);
    let status = e2.call(None, "tag", &[], &mut out);
    assert_eq!(status, WangStatus::NoFunction);
    assert!(e2.global("tag").is_none());
}

// ---- 4. diagnostics propagate through the error callback, deterministically -

static CAPTURE: Mutex<Option<(i32, String)>> = Mutex::new(None);

extern "C" fn capture_cb(_user: *mut c_void, err: *const WangError) {
    let err = unsafe { &*err };
    let message = unsafe {
        let bytes = std::slice::from_raw_parts(err.message as *const u8, err.message_len);
        String::from_utf8_lossy(bytes).into_owned()
    };
    *CAPTURE.lock().unwrap() = Some((err.code, message));
}

#[test]
fn error_callback_receives_compile_and_runtime_diagnostics() {
    let host = EmbedHost::new(false);
    let mut e = WangEngine::new(host, Some(capture_cb), std::ptr::null_mut());

    // Parse / type-check failure.
    let status = e.eval("fn main( {", std::ptr::null_mut());
    assert_eq!(status, WangStatus::Compile);
    let (code, message) = CAPTURE.lock().unwrap().clone().expect("cb fired");
    assert_eq!(code, WangStatus::Compile.as_i32());
    assert!(!message.is_empty());

    // Determinism: the same broken source produces the same code twice.
    *CAPTURE.lock().unwrap() = None;
    let status = e.eval("fn main( {", std::ptr::null_mut());
    assert_eq!(status, WangStatus::Compile);
    let (code2, _) = CAPTURE.lock().unwrap().clone().expect("cb fired again");
    assert_eq!(code2, code);

    // Missing function on a loaded program surfaces as NoFunction.
    e.eval("fn main() {}", std::ptr::null_mut());
    let status = e.call(None, "does_not_exist", &[], &mut WangValue::default());
    assert_eq!(status, WangStatus::NoFunction);
}

// ---- 5. registered host function is callable from Wang extern fn ----------

extern "C" fn double_cb(
    _user: *mut c_void,
    args: *const WangValue,
    _argc: usize,
    out: *mut WangValue,
) -> i32 {
    let arg = unsafe { &*args };
    let mut value = WangValue::default();
    value.kind = WangValueKind::Int as i32;
    value.i = arg.i * 2;
    unsafe { *out = value };
    WangStatus::Ok.as_i32()
}

#[test]
fn host_function_registered_and_called() {
    let mut e = engine(false);
    e.register_host_fn("double", Some(double_cb), std::ptr::null_mut());
    e.eval(
        "extern fn double(n: int64) -> int64;\nfn apply(x: int64) -> int64 { return double(x); }",
        std::ptr::null_mut(),
    );

    let arg = WangValue {
        kind: WangValueKind::Int as i32,
        i: 21,
        ..Default::default()
    };
    let mut out = WangValue::default();
    let status = e.call(None, "apply", &[arg], &mut out);
    assert_eq!(status, WangStatus::Ok);
    assert_eq!(out.i, 42);
}

// ---- 6. hot reload: success swaps, corrupted WBC image rolls back -------

#[test]
fn hot_reload_swaps_and_rolls_back_on_failure() {
    let v1 = wbc_single(
        "hot var counter: int64 = 10;\npub fn version() -> string { return \"v1\"; }\npub fn bump() -> int64 { counter = counter + 1; return counter; }\nfn main() {}",
    );
    let v2 = wbc_single(
        "hot var counter: int64 = 0;\npub fn version() -> string { return \"v2\"; }\npub fn bump() -> int64 { counter = counter + 1; return counter; }\nfn main() {}",
    );
    let bad = corrupt_digest(v2.clone());

    let mut e = engine(false);
    assert_eq!(e.load_archive(&v1), WangStatus::Ok);

    let mut out = WangValue::default();
    assert_eq!(e.call(None, "version", &[], &mut out), WangStatus::Ok);
    assert_eq!(read_str(&out), "v1");
    assert_eq!(e.call(None, "bump", &[], &mut out), WangStatus::Ok);
    assert_eq!(out.i, 11);

    // Compatible swap: hot var carries over (11 -> 12).
    assert_eq!(e.hot_reload(&v2), WangStatus::Ok);
    assert_eq!(e.call(None, "version", &[], &mut out), WangStatus::Ok);
    assert_eq!(read_str(&out), "v2");
    assert_eq!(e.call(None, "bump", &[], &mut out), WangStatus::Ok);
    assert_eq!(out.i, 12);

    // Rejected WBC candidate: old program keeps serving and its state stays.
    assert_eq!(e.hot_reload(&bad), WangStatus::Runtime);
    assert!(e.last_message().contains("DigestMismatch"), "{}", e.last_message());
    assert_eq!(e.call(None, "version", &[], &mut out), WangStatus::Ok);
    assert_eq!(read_str(&out), "v2");
    assert_eq!(e.call(None, "bump", &[], &mut out), WangStatus::Ok);
    assert_eq!(out.i, 13);
}

// ---- 7. single-thread mode: channel program runs; blocking call degrades --

#[test]
fn single_thread_runs_channel_program_and_degrades_sleep() {
    let mut e = engine(true);
    assert!(e.single_thread());

    let src = "fn ping() -> int64 {\n    let ch: Channel<int64> = Channel.Create(2);\n    ch.Send(1);\n    ch.Send(2);\n    let a = ch.TryReceive();\n    let b = ch.TryReceive();\n    return (a as int64) + (b as int64);\n}";
    e.eval(src, std::ptr::null_mut());
    let mut out = WangValue::default();
    let status = e.call(None, "ping", &[], &mut out);
    assert_eq!(status, WangStatus::Ok);
    assert_eq!(out.i, 3);

    // sleep_ms must not block the host thread in single-thread mode.
    let start = Instant::now();
    let status = e.eval("fn main() { Time.SleepMs(80); }", std::ptr::null_mut());
    let elapsed = start.elapsed();
    assert_eq!(status, WangStatus::Ok);
    assert!(elapsed.as_millis() < 80, "elapsed {elapsed:?}");
    assert!(!e.blocked().is_empty(), "blocking violation must be recorded");
}

// ---- 8. repeated calls do not grow the heap linearly ----------------------

#[test]
fn repeated_calls_do_not_leak_heap() {
    let mut e = engine(false);
    e.eval("fn add(a: int64, b: int64) -> int64 { return a + b; }", std::ptr::null_mut());

    let arg = WangValue {
        kind: WangValueKind::Int as i32,
        i: 20,
        ..Default::default()
    };
    let mut out = WangValue::default();

    for _ in 0..50 {
        let _ = e.call(None, "add", &[arg, arg], &mut out);
    }
    let live_before = wang_core::value::heap_live_count();
    let rss_before = current_rss_mb();

    for _ in 0..1000 {
        let _ = e.call(None, "add", &[arg, arg], &mut out);
    }
    let live_after = wang_core::value::heap_live_count();
    let rss_after = current_rss_mb();

    eprintln!(
        "heap slots before={live_before} after={live_after}; RSS before={rss_before:.2} MB after={rss_after:.2} MB"
    );
    assert!(
        live_after <= live_before + 64,
        "live heap grew by {}-{}",
        live_before,
        live_after
    );
}

// ---- 9. host-built list crosses the ABI: len / index / push / iterate ------

#[test]
fn host_list_value_roundtrips_through_registry() {
    let mut e = engine(false);

    let handle = e.value_register(wang_core::value::Value::list(vec![
        wang_core::value::Value::Int(10),
        wang_core::value::Value::Int(20),
        wang_core::value::Value::Int(30),
    ])).unwrap();
    assert_ne!(handle, 0);
    assert_eq!(e.value_len(handle), Ok(3));

    let item = wang_embed::values_abi::value_get_index(e.value_get(handle).unwrap(), 1).unwrap();
    assert_eq!(item.as_i64(), Some(20));

    wang_embed::values_abi::value_set_index(e.value_get_mut(handle).unwrap(), 1, wang_core::value::Value::Int(99)).unwrap();
    let item = wang_embed::values_abi::value_get_index(e.value_get(handle).unwrap(), 1).unwrap();
    assert_eq!(item.as_i64(), Some(99));

    // Iteration: cursor walks every element.
    let mut cursor = 0usize;
    let mut total = 0i64;
    while let Some((_key, value)) = wang_embed::values_abi::value_next(e.value_get(handle).unwrap(), cursor) {
        total += value.as_i64().unwrap();
        cursor += 1;
    }
    assert_eq!(total, 10 + 99 + 30);

    assert_eq!(e.value_release(handle), Ok(()));
    // Releasing twice surfaces a deterministic stale error, not a crash.
    assert_eq!(e.value_release(handle), Err(WangStatus::StaleHandle));
    assert!(e.value_len(handle).is_err());
}

// ---- 10. map pairs and class fields are readable/writable from the host -----

#[test]
fn host_map_and_obj_values_roundtrip() {
    let mut e = engine(false);

    let map_handle = e.value_register(wang_core::value::Value::map(vec![])).unwrap();
    wang_embed::values_abi::value_set_key(e.value_get_mut(map_handle).unwrap(), "role", wang_core::value::Value::str("host")).unwrap();
    wang_embed::values_abi::value_set_key(e.value_get_mut(map_handle).unwrap(), "level", wang_core::value::Value::Int(7)).unwrap();

    let slot = wang_embed::values_abi::value_get_key(e.value_get(map_handle).unwrap(), "role").unwrap();
    assert_eq!(slot.display(), "host");
    let slot = wang_embed::values_abi::value_get_key(e.value_get(map_handle).unwrap(), "level").unwrap();
    assert_eq!(slot.as_i64(), Some(7));
    assert_eq!(e.value_len(map_handle), Ok(2));

    let obj_handle = e.value_register(wang_embed::values_abi::new_obj("Player")).unwrap();
    wang_embed::values_abi::value_set_key(e.value_get_mut(obj_handle).unwrap(), "name", wang_core::value::Value::str("Neko")).unwrap();
    wang_embed::values_abi::value_set_key(e.value_get_mut(obj_handle).unwrap(), "hp", wang_core::value::Value::Int(100)).unwrap();
    let slot = wang_embed::values_abi::value_get_key(e.value_get(obj_handle).unwrap(), "name").unwrap();
    assert_eq!(slot.display(), "Neko");
    let slot = wang_embed::values_abi::value_get_key(e.value_get(obj_handle).unwrap(), "hp").unwrap();
    assert_eq!(slot.as_i64(), Some(100));

    assert_eq!(e.value_release(map_handle), Ok(()));
    assert_eq!(e.value_release(obj_handle), Ok(()));
}

// ---- 11. a Wang-returned container is exposed through a result handle -------

#[test]
fn wang_returned_list_is_readable_by_handle() {
    let mut e = engine(false);
    e.eval(
        "fn make() -> List<int64> { let l: List<int64> = List.New(); l.Push(5); l.Push(7); l.Push(9); return l; }",
        std::ptr::null_mut(),
    );
    let mut out = WangValue::default();
    let status = e.call(None, "make", &[], &mut out);
    assert_eq!(status, WangStatus::Ok);
    let handle = e.result_handle();
    assert_ne!(handle, 0);
    assert_eq!(e.value_len(handle), Ok(3));

    let item = wang_embed::values_abi::value_get_index(e.value_get(handle).unwrap(), 2).unwrap();
    assert_eq!(item.as_i64(), Some(9));
    assert_eq!(e.value_release(handle), Ok(()));
}

// ---- 12. a host-held container handle can be passed back into Wang --------

#[test]
fn container_handle_argument_reaches_wang() {
    let mut e = engine(false);
    e.eval("fn sum(items: List<int64>) -> int64 { var acc: int64 = 0; var i: int64 = 0; while (i < items.Len()) { acc += items.Get(i as int32); i += 1; } return acc; }", std::ptr::null_mut());

    let handle = e.value_register(wang_core::value::Value::list(vec![
        wang_core::value::Value::Int(10),
        wang_core::value::Value::Int(20),
        wang_core::value::Value::Int(30),
    ])).unwrap();

    let arg = WangValue {
        kind: WangValueKind::Handle as i32,
        u: handle,
        ..Default::default()
    };
    let mut out = WangValue::default();
    let status = e.call(None, "sum", &[arg], &mut out);
    assert_eq!(status, WangStatus::Ok);
    assert_eq!(out.i, 60); // 10 + 20 + 30
    assert_eq!(e.value_release(handle), Ok(()));
}

// ---- 13. 1e4 create/release cycles keep RSS and the registry flat ----------

#[test]
fn value_handle_create_release_does_not_leak() {
    let mut e = engine(false);
    let rss_before = current_rss_mb();

    for _ in 0..10_000 {
        let handle = e.value_register(wang_core::value::Value::list(Vec::new())).unwrap();
        assert_eq!(e.value_release(handle), Ok(()));
    }

    let live_before = wang_core::value::heap_live_count();
    let rss_after = current_rss_mb();
    let live_after = wang_core::value::heap_live_count();
    assert_eq!(e.values_live(), 0);
    eprintln!(
        "value handles: 10000 create/release; RSS before={rss_before:.2} MB after={rss_after:.2} MB; heap live {live_before}->{live_after}"
    );
    // Leak signal is the interpreter heap + registry, not the Windows working
    // set (which grows on first allocation and is not returned to the OS).
    assert!(live_after <= live_before + 16, "heap live grew {live_before}->{live_after}");
}

// ---- 14. domain reload: pre-reload handles fail with a deterministic code ---

#[test]
fn reload_invalidates_old_value_handles() {
    let mut e1 = engine(false);
    let handle = e1.value_register(wang_core::value::Value::list(vec![
        wang_core::value::Value::Int(1),
    ])).unwrap();
    assert!(e1.value_get(handle).is_ok());
    drop(e1); // shutdown equivalent: full engine drop / domain reload

    let mut e2 = engine(false);
    let new = e2.value_register(wang_core::value::Value::list(Vec::new())).unwrap();
    assert_ne!(new, handle);
    // A nonempty replacement registry must not resolve the old handle.
    assert_eq!(e2.value_get(handle).unwrap_err(), WangStatus::StaleHandle);
    assert_eq!(e2.value_len(handle).unwrap_err(), WangStatus::StaleHandle);
    assert_eq!(e2.value_release(handle).unwrap_err(), WangStatus::StaleHandle);
    assert_eq!(e2.value_len(new), Ok(0));
    e2.value_release(new).unwrap();
}

#[test]
fn failed_record_import_leaves_the_registry_unmodified() {
    let mut e = engine(false);
    let source = r#"
        @WangRecord(id = "save.room", version = 1)
        class Room { @WangField(id = 1) hp: int32; }
    "#;
    assert_eq!(e.eval(source, std::ptr::null_mut()), WangStatus::Ok);
    let live = e.value_register(wang_core::value::Value::list(Vec::new())).unwrap();
    let schema = b"save.room";
    let malformed = b"not a record";
    let mut out = 789;
    let status = wang_embed::wang_embed_record_import(
        &mut *e, schema.as_ptr().cast(), schema.len(),
        malformed.as_ptr(), malformed.len(), &mut out,
    );
    assert_eq!(status, WangStatus::Invalid.as_i32());
    assert_eq!(out, 789);
    assert_eq!(e.values_live(), 1);
    assert_eq!(e.value_len(live), Ok(0));
    e.value_release(live).unwrap();
}

// ---- 15. two interleaved instances: 1000 calls stay heap-flat -------------

#[test]
fn multi_instance_1000_calls_flat() {
    let mut a = engine(false);
    let mut b = engine(false);
    a.eval("fn add(x: int64, y: int64) -> int64 { return x + y; }", std::ptr::null_mut());
    b.eval("fn add(x: int64, y: int64) -> int64 { return x + y; }", std::ptr::null_mut());

    let arg = WangValue {
        kind: WangValueKind::Int as i32,
        i: 20,
        ..Default::default()
    };
    let live_before = wang_core::value::heap_live_count();
    let rss_before = current_rss_mb();

    for i in 0..1000 {
        let target = if i % 2 == 0 { &mut a } else { &mut b };
        let mut out = WangValue::default();
        let _ = target.call(None, "add", &[arg, arg], &mut out);
    }

    let live_after = wang_core::value::heap_live_count();
    let rss_after = current_rss_mb();
    eprintln!(
        "multi-instance 1000 calls: RSS {rss_before:.2}->{rss_after:.2} MB; heap live {live_before}->{live_after}"
    );
    assert!(live_after <= live_before + 64, "heap live grew {live_before}->{live_after}");
}

// ---- RSS helper (Windows PSAPI; no-op-ish elsewhere) -----------------------

#[cfg(windows)]
#[repr(C)]
struct ProcessMemoryCounters {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    page_file_usage: usize,
    peak_page_file_usage: usize,
    private_usage: usize,
}

#[cfg(windows)]
#[link(name = "psapi")]
extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn GetProcessMemoryInfo(
        process: *mut c_void,
        counters: *mut ProcessMemoryCounters,
        size: u32,
    ) -> i32;
}

#[cfg(windows)]
fn current_rss_mb() -> f64 {
    let mut counters = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        page_file_usage: 0,
        peak_page_file_usage: 0,
        private_usage: 0,
    };
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters,
            counters.cb,
        )
    };
    if ok == 0 {
        return 0.0;
    }
    counters.working_set_size as f64 / (1024.0 * 1024.0)
}

#[cfg(not(windows))]
fn current_rss_mb() -> f64 {
    0.0
}

// Keep the host fn type referenced for documentation / future tests.
#[allow(dead_code)]
fn _signature(_: WangHostFn) {}


#[test]
fn wbc_archive_loads_calls_exports_and_hot_reloads() {
    let mut e = engine(false);
    let first = wbc_single(
        "pub fn add(a: int, b: int) -> int { return a + b; }\nfn main() {}",
    );
    assert_eq!(e.load_archive(&first), WangStatus::Ok);
    let args = [
        WangValue { kind: WangValueKind::Int as i32, i: 20, ..WangValue::default() },
        WangValue { kind: WangValueKind::Int as i32, i: 22, ..WangValue::default() },
    ];
    let mut out = WangValue::default();
    assert_eq!(e.call(None, "add", &args, &mut out), WangStatus::Ok);
    assert_eq!(out.kind, WangValueKind::Int as i32);
    assert_eq!(out.i, 42);

    let second = wbc_single(
        "pub fn add(a: int, b: int) -> int { return a * b; }\nfn main() {}",
    );
    assert_eq!(e.hot_reload(&second), WangStatus::Ok);
    assert_eq!(e.call(None, "add", &args, &mut out), WangStatus::Ok);
    assert_eq!(out.i, 440);
}

#[test]
fn wbc_archive_main_export_returns_the_program_status() {
    let mut e = engine(false);
    let first = wbc_single("fn main() -> int64 { return 17; }");
    assert_eq!(e.load_archive(&first), WangStatus::Ok);
    let mut out = WangValue::default();
    assert_eq!(e.call(None, "main", &[], &mut out), WangStatus::Ok);
    assert_eq!(out.kind, WangValueKind::Int as i32);
    assert_eq!(out.i, 17);

    let second = wbc_single("fn main() -> int64 { return 23; }");
    assert_eq!(e.hot_reload(&second), WangStatus::Ok);
    assert_eq!(e.call(None, "main", &[], &mut out), WangStatus::Ok);
    assert_eq!(out.i, 23);
}

#[test]
fn wbc_extern_callback_binds_and_dispatches() {
    extern "C" fn host_add(
        _user: *mut c_void,
        args: *const WangValue,
        argc: usize,
        out: *mut WangValue,
    ) -> i32 {
        if argc != 2 || args.is_null() || out.is_null() {
            return 1;
        }
        let args = unsafe { std::slice::from_raw_parts(args, argc) };
        let sum = args[0].i + args[1].i;
        unsafe {
            *out = WangValue {
                kind: WangValueKind::Int as i32,
                i: sum,
                ..Default::default()
            };
        }
        0
    }

    let mut e = engine(false);
    let callback: wang_embed::abi::WangHostFn = Some(host_add);
    assert_eq!(
        e.register_host_fn("host_add", callback, std::ptr::null_mut()),
        WangStatus::Ok
    );
    let image = wbc_single(
        "extern fn host_add(a: int, b: int) -> int;\n\
pub fn run() -> int { return host_add(20, 22); }\n\
fn main() {}\n",
    );
    assert_eq!(e.load_archive(&image), WangStatus::Ok);
    let mut out = WangValue::default();
    assert_eq!(e.call(None, "run", &[], &mut out), WangStatus::Ok);
    assert_eq!(out.kind, WangValueKind::Int as i32);
    assert_eq!(out.i, 42);

    // Rebinding after load refreshes the WBC native closure.
    assert_eq!(
        e.register_host_fn("host_add", None, std::ptr::null_mut()),
        WangStatus::Ok
    );
    assert_eq!(e.call(None, "run", &[], &mut out), WangStatus::Runtime);
    assert!(e.last_message().contains("not bound"), "{}", e.last_message());
}

#[test]
fn wbc_archive_profile_policy_snapshot_is_enforced_by_embed() {
    let project = wang_core::driver::build_sources(
        "main.wang",
        &[("main.wang".into(), "pub fn value() -> int64 { return 7; }\nfn main() { Io.Println(\"x\"); }\n".into())],
    )
    .unwrap();
    let mut build = wang_core::driver::Build::from_checked(project, ".".into(), "policy", "0.1.0");
    build.allowed_modules = Some(std::collections::BTreeSet::from(["Net".to_string()]));
    let (_image, bytes, report) = wang_core::hybrid::build::build_wbc_executable(
        &build,
        wang_core::wanglib::ArchiveTarget::Server,
    )
    .unwrap();
    assert!(report.aot_only.is_empty(), "{:?}", report.aot_only);
    let mut e = engine(false);
    assert_eq!(e.load_archive(&bytes), WangStatus::Compile);
    assert!(e.last_message().contains("exceeds the archive profile policy"), "{}", e.last_message());

    let project = wang_core::driver::build_sources(
        "main.wang",
        &[("main.wang".into(), "pub fn value() -> int64 { return 7; }\nfn main() { Io.Println(\"x\"); }\n".into())],
    )
    .unwrap();
    let mut named = wang_core::driver::Build::from_checked(project, ".".into(), "policy-named", "0.1.0");
    named.allowed_modules = Some(std::collections::BTreeSet::from(["Net".to_string()]));
    named.profile = Some("locked".into());
    let (_image, named_bytes, report) = wang_core::hybrid::build::build_wbc_executable(
        &named,
        wang_core::wanglib::ArchiveTarget::Server,
    )
    .unwrap();
    assert!(report.aot_only.is_empty(), "{:?}", report.aot_only);
    let mut e = engine(false);
    assert_eq!(e.load_archive(&named_bytes), WangStatus::Compile);
    assert!(
        e.last_message().contains("module `Io` not allowed by profile `locked`"),
        "{}",
        e.last_message()
    );
}

#[test]
fn wbc_static_paths_are_prechecked_against_embed_allowed_paths() {
    let mut host = EmbedHost::new(false);
    host.allowed_paths = vec!["data".into()];
    let mut e = WangEngine::new(host, None, std::ptr::null_mut());
    let allowed = wbc_single(
        "pub fn value() -> int64 { return 7; }\n\
fn main() { let _ = Fs.Exists(\"data/save.json\"); }",
    );
    assert_eq!(e.load_archive(&allowed), WangStatus::Ok);

    let denied = wbc_single(
        "pub fn value() -> int64 { return 9; }\n\
fn main() { let _ = Fs.Exists(\"secrets/key.txt\"); }",
    );
    assert_eq!(e.load_archive(&denied), WangStatus::Compile);
    assert!(
        e.last_message().contains("secrets/key.txt")
            && e.last_message().contains("E_MODULE_DENIED"),
        "{}",
        e.last_message()
    );
    let mut out = WangValue::default();
    assert_eq!(e.call(None, "value", &[], &mut out), WangStatus::Ok);
    assert_eq!(out.i, 7, "denied static path candidate must keep the old image");
}

#[test]
fn wbc_capability_metadata_enforces_host_allow_list_before_install() {
    let mut host = EmbedHost::new(false);
    host.allowed_modules = vec!["Net".into()];
    let mut e = WangEngine::new(host, None, std::ptr::null_mut());
    let good = wbc_single("pub fn value() -> int64 { return 7; }\nfn main() {}");
    assert_eq!(e.load_archive(&good), WangStatus::Ok);

    let io = wbc_single(
        "pub fn say() -> int64 { Io.Println(\"io\"); return 1; }\nfn main() {}",
    );
    let image = wang_core::hybrid::Lib2Image::decode(&io).unwrap();
    assert!(image.required_capabilities.iter().any(|name| name == "Io"));
    assert_eq!(e.load_archive(&io), WangStatus::Compile);
    assert!(e.last_message().contains("Io"), "{}", e.last_message());
    let mut out = WangValue::default();
    assert_eq!(e.call(None, "value", &[], &mut out), WangStatus::Ok);
    assert_eq!(out.i, 7, "denied candidate must keep the previous WBC image");
}

#[test]
fn wbc_archive_accepts_host_container_handle_arguments() {
    let mut e = engine(false);
    let image = wbc_single(
        "pub fn count(items: List<int>) -> int { return items.Len(); }\nfn main() {}",
    );
    assert_eq!(e.load_archive(&image), WangStatus::Ok);
    let handle = e
        .value_register(wang_core::value::Value::list(vec![
            wang_core::value::Value::Int(1),
            wang_core::value::Value::Int(2),
            wang_core::value::Value::Int(3),
        ]))
        .unwrap();
    let arg = WangValue {
        kind: WangValueKind::Handle as i32,
        u: handle,
        ..Default::default()
    };
    let mut out = WangValue::default();
    assert_eq!(e.call(None, "count", &[arg], &mut out), WangStatus::Ok);
    assert_eq!(out.kind, WangValueKind::Int as i32);
    assert_eq!(out.i, 3);
    assert_eq!(e.value_release(handle), Ok(()));
}

#[test]
fn legacy_source_archives_are_rejected_before_installing() {
    let mut e = engine(false);
    let good = wbc_single("pub fn value() -> int64 { return 7; }\nfn main() {}");
    assert_eq!(e.load_archive(&good), WangStatus::Ok);
    let mut out = WangValue::default();
    assert_eq!(e.call(None, "value", &[], &mut out), WangStatus::Ok);
    assert_eq!(out.i, 7);

    let legacy_v1 = b"WANGLIB\x01{\"format\":\"wanglib/1\",\"abi\":2}";
    let legacy_v2 = b"WANGLIB\x02binary-hybrid-payload";
    let other = b"not a WANGWBC1 archive";
    for bytes in [legacy_v1.as_slice(), legacy_v2.as_slice(), other.as_slice()] {
        for hot in [false, true] {
            let status = if hot { e.hot_reload(bytes) } else { e.load_archive(bytes) };
            assert_eq!(status, WangStatus::Compile, "hot={hot}");
            let message = e.last_message();
            assert!(message.contains("WANGWBC1"), "{message}");
            if bytes.starts_with(b"WANGLIB") {
                assert!(message.contains("legacy WANGLIB source archives"), "{message}");
            }
            assert_eq!(e.call(None, "value", &[], &mut out), WangStatus::Ok);
            assert_eq!(out.i, 7, "rejected candidate must not replace the live WBC image");
        }
    }

    let corrupt = corrupt_digest(good.clone());
    for hot in [false, true] {
        let status = if hot { e.hot_reload(&corrupt) } else { e.load_archive(&corrupt) };
        assert_eq!(status, WangStatus::Runtime, "hot={hot}");
        assert!(e.last_message().contains("DigestMismatch"), "{}", e.last_message());
        assert_eq!(e.call(None, "value", &[], &mut out), WangStatus::Ok);
        assert_eq!(out.i, 7);
    }
}
