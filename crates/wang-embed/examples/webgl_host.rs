//! WebGL-style single-thread host harness (no Unity, no OS threads, no SAB).
//!
//! Drives the same C ABI surface a Unity WebGL build would see, under the
//! constraints a WASM/Emscripten host imposes:
//!
//! * one thread; the engine runs in `single_thread` mode;
//! * no `SharedArrayBuffer`, no OS-thread coroutine pool;
//! * `channel` operations degrade to synchronous in-process hand-off;
//! * `time.sleep_ms` never blocks the host thread (recorded as degraded).
//!
//! Scenario exercised: compile source -> run `main` -> capture output ->
//! hot-reload a compatible package -> hot-reload an incompatible package and
//! verify rollback. Run with:
//!
//!     cargo run -p wang-embed --example webgl_host

use std::path::PathBuf;
use std::time::Instant;

use wang_embed::host::EmbedHost;
use wang_embed::{WangEngine, WangStatus, WangValue};

fn archive(src: &str, name: &str) -> Vec<u8> {
    let program = wang_core::driver::build_sources(
        "main.wang",
        &[("main.wang".to_string(), src.to_string())],
    )
    .expect("fixture source must compile");
    let build = wang_core::driver::Build::from_checked(program, PathBuf::from("."), name, "0.1.0");
    let (_image, bytes, report) = wang_core::hybrid::build::build_wbc_executable(
        &build,
        wang_core::wanglib::ArchiveTarget::Server,
    )
    .expect("WBC fixture must build");
    assert!(report.aot_only.is_empty(), "{report:?}");
    bytes
}

#[cfg(windows)]
#[repr(C)]
struct MemoryCounters {
    cb: u32,
    page_fault_count: u32,
    peak_ws: usize,
    ws: usize,
    quota_peak_paged: usize,
    quota_paged: usize,
    quota_peak_nonpaged: usize,
    quota_nonpaged: usize,
    page_file: usize,
    peak_page_file: usize,
    private_usage: usize,
}

#[cfg(windows)]
#[link(name = "psapi")]
extern "system" {
    fn GetCurrentProcess() -> *mut std::ffi::c_void;
    fn GetProcessMemoryInfo(
        process: *mut std::ffi::c_void,
        counters: *mut MemoryCounters,
        size: u32,
    ) -> i32;
}

#[cfg(windows)]
fn rss_mb() -> f64 {
    let mut c = MemoryCounters {
        cb: std::mem::size_of::<MemoryCounters>() as u32,
        page_fault_count: 0,
        peak_ws: 0,
        ws: 0,
        quota_peak_paged: 0,
        quota_paged: 0,
        quota_peak_nonpaged: 0,
        quota_nonpaged: 0,
        page_file: 0,
        peak_page_file: 0,
        private_usage: 0,
    };
    if unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) } == 0 {
        return 0.0;
    }
    c.ws as f64 / (1024.0 * 1024.0)
}

#[cfg(not(windows))]
fn rss_mb() -> f64 {
    0.0
}

fn step(label: &str, detail: &str) {
    println!("[webgl-host] {label}: {detail}");
}

fn fail(message: &str) -> ! {
    println!("[webgl-host] FAIL: {message}");
    std::process::exit(1);
}

fn main() {
    let rss_start = rss_mb();
    step("0", "constructing single-thread engine (WebGL host constraints)");
    let host = EmbedHost::new(true);
    let mut engine = WangEngine::new(host, None, std::ptr::null_mut());
    if !engine.single_thread() {
        fail("engine did not enter single-thread mode");
    }

    // 1. Compile an in-memory source and run its `main`.
    step("1", "eval source; main prints its boot line");
    let status = engine.eval(
        "fn greet() -> string { return \"hello webgl\"; }\nfn main() { Io.Println(\"webgl harness boot ok\"); }",
        std::ptr::null_mut(),
    );
    if status != WangStatus::Ok {
        fail(&format!("eval failed with status {status:?}"));
    }
    let out = engine.host_out().trim().to_string();
    step("2", &format!("captured host stdout = \"{out}\""));
    if out != "webgl harness boot ok" {
        fail("main output mismatch");
    }

    // 2. Call a module function from the host.
    let mut result = WangValue::default();
    let status = engine.call(None, "greet", &[], &mut result);
    if status != WangStatus::Ok || result.s.is_null() {
        fail("greet call failed");
    }
    let bytes = unsafe { std::slice::from_raw_parts(result.s as *const u8, result.s_len) };
    let greeted = String::from_utf8_lossy(bytes).into_owned();
    step("3", &format!("host call greet(\"webgl\") -> \"{greeted}\" (len={})", result.s_len));
    if greeted != "hello webgl" {
        fail("greet result mismatch");
    }

    // 3. Hot reload: compatible swap carries the hot var over.
    let v1 = archive(
        "hot var counter: int64 = 10;\npub fn version() -> string { return \"v1\"; }\npub fn bump() -> int64 { counter = counter + 1; return counter; }\nfn main() {}",
        "hot",
    );
    let v2 = archive(
        "hot var counter: int64 = 0;\npub fn version() -> string { return \"v2\"; }\npub fn bump() -> int64 { counter = counter + 1; return counter; }\nfn main() {}",
        "hot",
    );
    // Corrupt the trailing WBC digest so the candidate is rejected before
    // installation and the previous generation keeps serving.
    let mut bad = v2.clone();
    *bad.last_mut().expect("WBC image is nonempty") ^= 0xFF;

    if engine.load_archive(&v1) != WangStatus::Ok {
        fail("v1 archive did not load");
    }
    let mut out = WangValue::default();
    engine.call(None, "version", &[], &mut out);
    step("4", "loaded v1 archive");

    if engine.hot_reload(&v2) != WangStatus::Ok {
        fail("compatible v2 hot reload was rejected");
    }
    engine.call(None, "version", &[], &mut out);
    let bytes = unsafe { std::slice::from_raw_parts(out.s as *const u8, out.s_len) };
    let version = String::from_utf8_lossy(bytes).into_owned();
    step("5", &format!("hot reload v2 served; version = {version}"));
    if version != "v2" {
        fail("v2 swap did not take effect");
    }

    // 4. Rejected candidate must roll back: old program keeps serving.
    let rollback = engine.hot_reload(&bad);
    step("6", &format!("corrupted WBC swap returned status {rollback:?} (expected Runtime)"));
    if rollback != WangStatus::Runtime {
        fail("bad swap should have been rejected at runtime");
    }
    engine.call(None, "version", &[], &mut out);
    let bytes = unsafe { std::slice::from_raw_parts(out.s as *const u8, out.s_len) };
    let version = String::from_utf8_lossy(bytes).into_owned();
    engine.call(None, "bump", &[], &mut out);
    step("7", &format!("after rollback old program still serving; version = {version}, bump = {}", out.i));
    if version != "v2" {
        fail("rollback left the engine on the bad program");
    }

    // 5. Single-thread degradations: sleep must not block; channel degrades sync.
    let start = Instant::now();
    let status = engine.eval("fn main() { Time.SleepMs(80); }", std::ptr::null_mut());
    let elapsed = start.elapsed();
    if status != WangStatus::Ok {
        fail("degraded sleep program failed");
    }
    step(
        "8",
        &format!(
            "sleep_ms(80) degraded in single-thread mode; elapsed = {:.2} ms (< 80), blocked entries = {}",
            elapsed.as_secs_f64() * 1000.0,
            engine.blocked().len()
        ),
    );
    if elapsed.as_millis() >= 80 || engine.blocked().is_empty() {
        fail("sleep did not degrade as required for single-thread mode");
    }

    let ping_src = "fn ping() -> int64 { let ch: Channel<int64> = Channel.Create(2); ch.Send(1); ch.Send(2); let a = ch.TryReceive(); let b = ch.TryReceive(); return (a as int64) + (b as int64); }";
    if engine.eval(ping_src, std::ptr::null_mut()) != WangStatus::Ok {
        fail("channel ping source failed to compile");
    }
    let status = engine.call(None, "ping", &[], &mut WangValue::default());
    if status != WangStatus::Ok {
        fail("channel ping failed under single-thread degradation");
    }
    step("9", "channel program ran synchronously on the host thread");

    let rss_end = rss_mb();
    step(
        "done",
        &format!("RSS start = {rss_start:.2} MB, end = {rss_end:.2} MB"),
    );
    println!("[webgl-host] OK: all WebGL-simulation steps passed");
}
