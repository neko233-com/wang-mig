use std::cell::RefCell;

use serde::Deserialize;
use wang_core::driver::build_sources;
use wang_core::host::Host;
use wang_core::source::render_diagnostics;
use wang_core::Vm;

#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "env")]
extern "C" {
    fn wang_host_print(ptr: *const u8, len: usize, is_err: u32);
    fn wang_host_now_ms() -> f64;
}

struct WasmHost;

impl WasmHost {
    fn new() -> Self {
        Self
    }

    fn output(text: &str, is_err: bool) {
        #[cfg(target_arch = "wasm32")]
        unsafe {
            wang_host_print(text.as_ptr(), text.len(), u32::from(is_err));
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if is_err {
                eprint!("{}", text);
            } else {
                print!("{}", text);
            }
        }
    }
}

impl Host for WasmHost {
    fn print(&mut self, text: &str) {
        Self::output(text, false);
    }

    fn eprint(&mut self, text: &str) {
        Self::output(text, true);
    }

    fn now_ms(&mut self) -> i64 {
        #[cfg(target_arch = "wasm32")]
        unsafe {
            wang_host_now_ms() as i64
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0)
        }
    }

    fn read_line(&mut self) -> Option<String> {
        None
    }

    fn sleep_ms(&mut self, _ms: u64) {
        // The browser runtime is single-threaded; blocking would freeze the
        // page. A future host import can back this with Atomics.wait.
    }

    fn args(&self) -> Vec<String> {
        Vec::new()
    }

    fn env(&self, _key: &str) -> Option<String> {
        None
    }
}

thread_local! {
    static VM: RefCell<Option<Vm<WasmHost>>> = const { RefCell::new(None) };
}

#[derive(Deserialize)]
struct Bundle {
    entry: String,
    files: Vec<BundleFile>,
}

#[derive(Deserialize)]
struct BundleFile {
    name: String,
    source: String,
}

fn report(text: &str) {
    WasmHost::output(text, true);
    if !text.ends_with('\n') {
        WasmHost::output("\n", true);
    }
}

fn load_program(program: std::sync::Arc<wang_core::checker::CheckedProject>) -> i32 {
    VM.with(|slot| {
        let mut slot = slot.borrow_mut();
        let vm = slot.get_or_insert_with(|| Vm::new(WasmHost::new()));
        if let Err(diagnostics) = vm.load(program, false) {
            report(&render_diagnostics(&diagnostics));
            return 65;
        }
        0
    })
}

fn run_loaded() -> i32 {
    VM.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(vm) = slot.as_mut() else {
            report("no Wang bundle is loaded");
            return 1;
        };
        match vm.run() {
            Ok(code) => code,
            Err(diagnostics) => {
                report(&render_diagnostics(&diagnostics));
                1
            }
        }
    })
}

fn execute(program: std::sync::Arc<wang_core::checker::CheckedProject>) -> i32 {
    let status = load_program(program);
    if status != 0 {
        return status;
    }
    run_loaded()
}

fn run_source(source: &str) -> i32 {
    let sources = vec![("main.wang".to_string(), source.to_string())];
    match build_sources("main.wang", &sources) {
        Ok(program) => execute(program),
        Err(diagnostics) => {
            report(&render_diagnostics(&diagnostics));
            65
        }
    }
}

fn build_bundle(json: &str) -> Result<std::sync::Arc<wang_core::checker::CheckedProject>, i32> {
    let bundle: Bundle = match serde_json::from_str(json) {
        Ok(bundle) => bundle,
        Err(error) => {
            report(&format!("invalid Wang wasm bundle: {}", error));
            return Err(65);
        }
    };
    let files: Vec<(String, String)> = bundle
        .files
        .into_iter()
        .map(|file| (file.name, file.source))
        .collect();
    match build_sources(&bundle.entry, &files) {
        Ok(program) => Ok(program),
        Err(diagnostics) => {
            report(&render_diagnostics(&diagnostics));
            Err(65)
        }
    }
}

fn run_bundle(json: &str) -> i32 {
    match build_bundle(json) {
        Ok(program) => execute(program),
        Err(status) => status,
    }
}

fn load_bundle(json: &str) -> i32 {
    match build_bundle(json) {
        Ok(program) => load_program(program),
        Err(status) => status,
    }
}

#[no_mangle]
pub extern "C" fn wang_alloc(len: usize) -> *mut u8 {
    let mut buffer = Vec::<u8>::with_capacity(len.max(1));
    let pointer = buffer.as_mut_ptr();
    std::mem::forget(buffer);
    pointer
}

#[no_mangle]
pub extern "C" fn wang_free(pointer: *mut u8, len: usize) {
    if pointer.is_null() {
        return;
    }
    unsafe {
        let _ = Vec::from_raw_parts(pointer, 0, len.max(1));
    }
}

#[no_mangle]
pub extern "C" fn wang_run(pointer: *const u8, len: usize) -> i32 {
    if pointer.is_null() {
        report("wang_run received a null pointer");
        return 70;
    }
    let bytes = unsafe { std::slice::from_raw_parts(pointer, len) };
    let source = match std::str::from_utf8(bytes) {
        Ok(source) => source,
        Err(error) => {
            report(&format!("source is not UTF-8: {}", error));
            return 65;
        }
    };
    run_source(source)
}

#[no_mangle]
pub extern "C" fn wang_run_bundle(pointer: *const u8, len: usize) -> i32 {
    if pointer.is_null() {
        report("wang_run_bundle received a null pointer");
        return 70;
    }
    let bytes = unsafe { std::slice::from_raw_parts(pointer, len) };
    let json = match std::str::from_utf8(bytes) {
        Ok(json) => json,
        Err(error) => {
            report(&format!("bundle is not UTF-8: {}", error));
            return 65;
        }
    };
    run_bundle(json)
}

/// Check and install one bundle in the instance VM without running its entry.
/// Follow with `wang_run_loaded` for each host-driven frame.
#[no_mangle]
pub extern "C" fn wang_load_bundle(pointer: *const u8, len: usize) -> i32 {
    if pointer.is_null() {
        report("wang_load_bundle received a null pointer");
        return 70;
    }
    let bytes = unsafe { std::slice::from_raw_parts(pointer, len) };
    let json = match std::str::from_utf8(bytes) {
        Ok(json) => json,
        Err(error) => {
            report(&format!("bundle is not UTF-8: {}", error));
            return 65;
        }
    };
    load_bundle(json)
}

/// Run the already installed bundle entry while retaining its VM globals.
#[no_mangle]
pub extern "C" fn wang_run_loaded() -> i32 {
    run_loaded()
}

/// Release the loaded VM and all Wang-owned state for the current Wasm instance.
#[no_mangle]
pub extern "C" fn wang_unload() {
    VM.with(|slot| *slot.borrow_mut() = None);
}

#[no_mangle]
pub extern "C" fn wang_abi_version() -> u32 {
    2
}

/// Size in bytes of a file produced by Wang code in the in-memory wasm FS.
/// Returns 0 when the path is invalid or the file does not exist.
#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn wang_fs_len(path_ptr: *const u8, path_len: usize) -> usize {
    if path_ptr.is_null() {
        return 0;
    }
    let bytes = unsafe { std::slice::from_raw_parts(path_ptr, path_len) };
    match std::str::from_utf8(bytes) {
        Ok(path) => wang_core::builtins::wasm_fs_len(path),
        Err(_) => 0,
    }
}

/// Copy a produced file out of the wasm FS into a caller-owned buffer.
/// Returns the number of bytes actually written.
#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn wang_fs_take(
    path_ptr: *const u8,
    path_len: usize,
    dst: *mut u8,
    dst_len: usize,
) -> usize {
    if path_ptr.is_null() || dst.is_null() {
        return 0;
    }
    let bytes = unsafe { std::slice::from_raw_parts(path_ptr, path_len) };
    let path = match std::str::from_utf8(bytes) {
        Ok(path) => path,
        Err(_) => return 0,
    };
    match wang_core::builtins::wasm_fs_take(path) {
        Some(data) => {
            let n = data.len().min(dst_len);
            unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), dst, n) }
            n
        }
        None => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_a_single_file() {
        let code = run_source("fn main() { Io.Println(\"wasm\"); }");
        assert_eq!(code, 0);
    }

    #[test]
    fn runs_a_bundle_with_imports() {
        let bundle = r#"{
            "entry": "main.wang",
            "files": [
                {"name": "main.wang", "source": "import \"math.wang\" as m; fn main() { Io.Println(m.double(21)); }"},
                {"name": "math.wang", "source": "pub fn double(v: int32) -> int32 { return v * 2; }"}
            ]
        }"#;
        assert_eq!(run_bundle(bundle), 0);
    }

    #[test]
    fn loaded_bundle_keeps_vm_state_between_frame_calls() {
        let bundle = r#"{
            "entry": "main.wang",
            "files": [{"name": "main.wang", "source": "var frames: int64 = 0; fn main() { frames += 1; }"}]
        }"#;
        wang_unload();
        assert_eq!(wang_abi_version(), 2);
        assert_eq!(wang_load_bundle(std::ptr::null(), 0), 70);
        assert_eq!(wang_run_loaded(), 1);
        assert_eq!(wang_load_bundle(bundle.as_ptr(), bundle.len()), 0);
        assert_eq!(run_loaded(), 0);
        assert!(VM.with(|slot| matches!(
            slot.borrow()
                .as_ref()
                .and_then(|vm| vm.globals().get("m0::frames")),
            Some(wang_core::Value::Int(1))
        )));
        assert_eq!(run_loaded(), 0);
        assert!(VM.with(|slot| matches!(
            slot.borrow()
                .as_ref()
                .and_then(|vm| vm.globals().get("m0::frames")),
            Some(wang_core::Value::Int(2))
        )));
        let invalid = b"not a bundle";
        assert_eq!(wang_load_bundle(invalid.as_ptr(), invalid.len()), 65);
        assert_eq!(wang_load_bundle(std::ptr::null(), 0), 70);
        assert_eq!(wang_run_loaded(), 0);
        assert!(VM.with(|slot| matches!(
            slot.borrow()
                .as_ref()
                .and_then(|vm| vm.globals().get("m0::frames")),
            Some(wang_core::Value::Int(3))
        )));
        assert_eq!(wang_load_bundle(bundle.as_ptr(), bundle.len()), 0);
        assert_eq!(wang_run_loaded(), 0);
        assert!(VM.with(|slot| matches!(
            slot.borrow()
                .as_ref()
                .and_then(|vm| vm.globals().get("m0::frames")),
            Some(wang_core::Value::Int(1))
        )));
        assert_eq!(run_bundle(bundle), 0);
        assert!(VM.with(|slot| matches!(
            slot.borrow()
                .as_ref()
                .and_then(|vm| vm.globals().get("m0::frames")),
            Some(wang_core::Value::Int(1))
        )));
        wang_unload();
        assert_eq!(wang_run_loaded(), 1);
    }
}
