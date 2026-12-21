//! Pre-install admission: the host `Ffi` / `NativePointer` switches deny an
//! archive or source candidate at check/load time, before any initializer,
//! global expression or host callback runs. A denied candidate leaves the
//! previous program serving.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;
use std::{ptr, slice};

use wang_core::driver::{build_sources, Build};
use wang_embed::*;

const FFI_SOURCE: &str = r#"
extern fn echo_count(value: int64) -> int64;
fn main() -> int64 { return echo_count(5); }
"#;

const NATIVE_POINTER_SOURCE: &str = r#"
fn main() { let _ = Ptr.Null(); }
"#;

const PLAIN_SOURCE: &str = r#"
hot var stored: int64 = 11;
fn inspect() -> int64 { return stored; }
"#;

#[derive(Default)]
struct Observation {
    calls: Cell<usize>,
    diagnostics: RefCell<Vec<(i32, String)>>,
}

extern "C" fn error(user: *mut c_void, diagnostic: *const WangError) {
    unsafe {
        let state = &*user.cast::<Observation>();
        let diag = &*diagnostic;
        let msg = slice::from_raw_parts(diag.message.cast::<u8>(), diag.message_len);
        state.diagnostics.borrow_mut().push((diag.code, String::from_utf8_lossy(msg).into()));
    }
}

extern "C" fn echo_count(
    _user: *mut c_void, args: *const WangValue, argc: usize, out: *mut WangValue,
) -> i32 {
    // Reached only when FFI is admitted. The admission tests must keep this 0.
    unsafe {
        let state = &*_user.cast::<Observation>();
        state.calls.set(state.calls.get() + 1);
        if argc == 1 { *out = *args; }
    }
    0
}

struct Engine(*mut WangEngine, Box<Observation>);

impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

impl Engine {
    fn open(allow_ffi: i32, allow_native_pointer: i32) -> Self {
        let state = Box::<Observation>::default();
        let user = ptr::from_ref(&*state).cast_mut().cast();
        let config = WangConfig {
            allow_ffi,
            allow_native_pointer,
            error_cb: Some(error),
            error_user: user,
            ..WangConfig::default()
        };
        let mut raw = ptr::null_mut();
        let status = unsafe {
            wang_embed_init(&config, &mut raw)
        };
        assert_eq!(status, WangStatus::Ok.as_i32());
        assert!(!raw.is_null());
        Self(raw, state)
    }

    fn register_echo(&self) {
        let name = "echo_count";
        let user = ptr::from_ref(&*self.1).cast_mut().cast();
        assert_eq!(
            wang_embed_register_host_fn(
                self.0, name.as_ptr().cast(), name.len(), Some(echo_count), user,
            ),
            WangStatus::Ok.as_i32(),
        );
    }

    fn load(&self, image: &[u8], hot: bool) -> i32 {
        if hot {
            wang_embed_hot_reload(self.0, image.as_ptr(), image.len())
        } else {
            wang_embed_load_bytecode(self.0, image.as_ptr(), image.len())
        }
    }

    fn eval(&self, source: &str) -> i32 {
        let mut out = WangValue::default();
        wang_embed_eval(self.0, source.as_ptr().cast(), source.len(), &mut out)
    }

    fn last_diagnostic_contains(&self, status: WangStatus, marker: &str) {
        let records = self.1.diagnostics.borrow();
        let last = records.last().expect("expected a diagnostic");
        assert_eq!(last.0, status.as_i32(), "{records:?}");
        assert!(last.1.contains(marker), "{records:?}");
    }

    fn inspect(&self) -> i64 {
        let mut out = WangValue::default();
        assert_eq!(
            wang_embed_call(
                self.0, ptr::null(), 0, "inspect".as_ptr().cast(), "inspect".len(),
                ptr::null(), 0, &mut out,
            ),
            WangStatus::Ok.as_i32(),
            "{:?}", self.1.diagnostics.borrow(),
        );
        out.i
    }
}

fn archive(source: &str) -> Vec<u8> {
    let program = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let build = Build::from_checked(program, PathBuf::from("."), "embed-admission", "1.0.0");
    wang_core::wanglib::encode_for(&build, "server").unwrap()
}

#[test]
fn archive_with_extern_is_rejected_before_install_when_ffi_disabled() {
    let engine = Engine::open(0, 1);

    // A plain program installs first, so a denied candidate rolls back to it.
    let plain = archive(PLAIN_SOURCE);
    assert_eq!(engine.load(&plain, false), WangStatus::Ok.as_i32());
    assert_eq!(engine.inspect(), 11);

    let denied = archive(FFI_SOURCE);
    for hot in [false, true] {
        assert_eq!(
            engine.load(&denied, hot),
            WangStatus::Compile.as_i32(),
            "hot={hot} must deny the Ffi archive before install"
        );
        engine.last_diagnostic_contains(WangStatus::Compile, "Ffi");
    }
    // No host callback ran during either denied candidate.
    assert_eq!(engine.1.calls.get(), 0);
    assert_eq!(engine.inspect(), 11);
}

#[test]
fn archive_with_pointer_is_rejected_before_install_when_native_pointer_disabled() {
    let engine = Engine::open(1, 0);
    let plain = archive(PLAIN_SOURCE);
    assert_eq!(engine.load(&plain, false), WangStatus::Ok.as_i32());

    let denied = archive(NATIVE_POINTER_SOURCE);
    for hot in [false, true] {
        assert_eq!(
            engine.load(&denied, hot),
            WangStatus::Compile.as_i32(),
            "hot={hot} must deny the NativePointer archive before install"
        );
        engine.last_diagnostic_contains(WangStatus::Compile, "NativePointer");
    }
    assert_eq!(engine.inspect(), 11);
}

#[test]
fn source_with_extern_is_rejected_before_load_when_ffi_disabled() {
    let engine = Engine::open(0, 1);
    assert_eq!(engine.eval(FFI_SOURCE), WangStatus::Compile.as_i32());
    engine.last_diagnostic_contains(WangStatus::Compile, "Ffi");
    assert_eq!(engine.1.calls.get(), 0);
}

#[test]
fn source_with_pointer_is_rejected_before_load_when_native_pointer_disabled() {
    let engine = Engine::open(1, 0);
    assert_eq!(engine.eval(NATIVE_POINTER_SOURCE), WangStatus::Compile.as_i32());
    engine.last_diagnostic_contains(WangStatus::Compile, "NativePointer");
}

#[test]
fn admitted_switches_load_the_same_candidates() {
    let engine = Engine::open(1, 1);
    engine.register_echo();
    assert_eq!(engine.load(&archive(FFI_SOURCE), false), WangStatus::Ok.as_i32());
    assert_eq!(engine.load(&archive(NATIVE_POINTER_SOURCE), false), WangStatus::Ok.as_i32());
}
