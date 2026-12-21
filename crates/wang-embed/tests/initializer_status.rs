//! Checked C entry points, one live engine per case. No DLL, worker or panic.
use std::{cell::Cell, ffi::c_void, ptr, slice};
use wang_core::{driver::build_sources, wanglib, Build};
use wang_embed::*;

const OLD: &str = r#"
var counter: int64 = 41;
fn next() -> int64 { counter += 1; return counter; }
fn snapshot() -> [int64] { return [counter]; }
"#;

const CANDIDATE: &str = r#"
extern fn config_value() -> int32;
let startup: int32 = config_value();
var suffix: int32 = 0;

fn validate(value: int32) -> Result<int32, int32> {
    if (value == 0) { return Result.Error(0); }
    return Result.Ok(value);
}

fn consume(owner: Rc<int32>) -> Result<int32, int32> {
    let held = owner.Clone();
    let value = Result.Try(validate(held.Get()));
    suffix += 1;
    return Result.Ok(value);
}

fn read_config() -> int32 {
    let owner: Rc<int32> = Rc.New(startup);
    let watch = owner.Downgrade();
    let before = watch.StrongCount();
    let result = consume(owner);
    let absent: Result<int32, int32> = Result.Error(0);
    if (watch.StrongCount() != before) { return -1; }
    if (suffix != 0) { return -2; }
    if (result == absent) { return 17; }
    return -3;
}
"#;

#[derive(Default)]
struct Callbacks {
    accept: Cell<bool>,
    calls: Cell<usize>,
    reports: Cell<usize>,
    diagnostic: Cell<Option<(i32, Vec<u8>, Vec<u8>)>>,
}

fn signed(i: i64) -> WangValue {
    WangValue { kind: WangValueKind::Int as i32, i, ..Default::default() }
}

extern "C" fn config_value(
    user: *mut c_void,
    _args: *const WangValue,
    _argc: usize,
    out: *mut WangValue,
) -> i32 {
    // SAFETY: the test owns the callback state through shutdown. The host
    // supplies a separate writable result for the duration of this call.
    let state = unsafe { &*user.cast::<Callbacks>() };
    state.calls.set(state.calls.get().saturating_add(1));
    unsafe { *out = signed(0) };
    if state.accept.get() {
        WangStatus::Ok.as_i32()
    } else {
        WangStatus::Invalid.as_i32()
    }
}

extern "C" fn report(user: *mut c_void, error: *const WangError) {
    // SAFETY: same synchronous lifetime; copy both diagnostic slices now.
    unsafe {
        let state = &*user.cast::<Callbacks>();
        let error = &*error;
        let path = slice::from_raw_parts(error.path.cast::<u8>(), error.path_len);
        let text = slice::from_raw_parts(error.message.cast::<u8>(), error.message_len);
        state.reports.set(state.reports.get().saturating_add(1));
        state.diagnostic.set(Some((error.code, path.to_vec(), text.to_vec())));
    }
}

struct Engine(*mut WangEngine);

impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

fn call(engine: &Engine, name: &str) -> WangValue {
    let mut out = WangValue::default();
    assert_eq!(
        wang_embed_call(
            engine.0, ptr::null(), 0, name.as_ptr().cast(), name.len(), ptr::null(), 0, &mut out,
        ),
        0,
        "{name}"
    );
    out
}

fn exercise(image: Option<&[u8]>) {
    let state = Callbacks::default();
    let user = ptr::from_ref(&state).cast_mut().cast();
    let config = WangConfig { error_cb: Some(report), error_user: user, ..Default::default() };
    let mut raw = ptr::null_mut();
    // SAFETY: native v1 layouts, separate live output slot. The state outlives
    // the Engine guard and is accessed only by this owner thread.
    let status = unsafe {
        wang_embed_init(&config, &mut raw)
    };
    assert_eq!(status, 0);
    assert!(!raw.is_null());
    let engine = Engine(raw);
    let name = b"config_value";
    assert_eq!(
        wang_embed_register_host_fn(raw, name.as_ptr().cast(), name.len(), Some(config_value), user),
        0
    );
    assert_eq!(wang_embed_eval(raw, OLD.as_ptr().cast(), OLD.len(), ptr::null_mut()), 0);
    assert_eq!(call(&engine, "next").i, 42);
    assert_eq!(call(&engine, "snapshot").kind, WangValueKind::Array as i32);
    let token = wang_embed_result_handle(raw);
    assert_ne!(token, 0);
    assert_eq!(state.reports.get(), 0);

    let load = |out: &mut WangValue| match image {
        None => wang_embed_eval(raw, CANDIDATE.as_ptr().cast(), CANDIDATE.len(), out),
        Some(bytes) => wang_embed_load_bytecode(raw, bytes.as_ptr(), bytes.len()),
    };
    let mut out = signed(71);
    let status = load(&mut out);
    assert_eq!(status, WangStatus::Runtime.as_i32());
    assert_eq!(state.calls.get(), 1);
    assert_eq!(state.reports.get(), 1);
    let (code, path, text) = state.diagnostic.take().unwrap();
    assert_eq!(code, status);
    assert!(path.ends_with(b"main.wang"), "{path:?}");
    let message = String::from_utf8(text).unwrap();
    assert!(message.contains("startup"), "{message}");
    assert!(message.contains("config_value") && message.contains("returned status 2"), "{message}");
    if image.is_none() {
        assert_eq!((out.kind, out.i), (WangValueKind::Int as i32, 71));
    }
    assert_eq!(wang_embed_result_handle(raw), token);
    assert_eq!(call(&engine, "next").i, 43);
    assert_eq!(wang_embed_value_get_index(raw, token, 0, &mut out), 0);
    assert_eq!((out.kind, out.i), (WangValueKind::Int as i32, 42));
    assert_eq!(wang_embed_value_release(raw, token), 0);

    state.accept.set(true);
    assert_eq!(load(&mut out), 0);
    let handled = call(&engine, "read_config");
    assert_eq!((handled.kind, handled.i), (WangValueKind::Int as i32, 17));
    assert_eq!(state.calls.get(), 2);
    assert_eq!(state.reports.get(), 1);
}

#[test]
fn source_initializer_reports_runtime_and_preserves_prior_state() {
    exercise(None);
}

#[test]
fn archive_initializer_reports_runtime_and_preserves_prior_state() {
    let project = build_sources("main.wang", &[("main.wang".into(), CANDIDATE.into())]).unwrap();
    let build = Build::from_checked(project, ".".into(), "config", "1");
    let bytes = wanglib::encode_for(&build, "server").unwrap();
    assert_eq!(wanglib::ABI_VERSION, 2);
    exercise(Some(&bytes));
}

#[test]
fn empty_archive_buffers_report_compile_and_keep_the_live_generation() {
    let raw = wang_embed_engine(&WangConfig::default());
    assert!(!raw.is_null());
    let engine = Engine(raw);
    let project = build_sources("main.wang", &[("main.wang".into(), OLD.into())]).unwrap();
    let build = Build::from_checked(project, ".".into(), "empty-archive-control", "1");
    let valid = wanglib::encode_for(&build, "server").unwrap();
    assert_eq!(wang_embed_load_bytecode(raw, valid.as_ptr(), valid.len()), 0);
    assert_eq!(call(&engine, "next").i, 42);
    assert_eq!(call(&engine, "snapshot").kind, WangValueKind::Array as i32);
    let original = wang_embed_result_handle(raw);
    assert_ne!(original, 0);

    let unused = [0u8];
    let operations: [extern "C" fn(*mut WangEngine, *const u8, usize) -> i32; 2] =
        [wang_embed_load_bytecode, wang_embed_hot_reload];
    for apply in operations {
        assert_eq!(apply(raw, unused.as_ptr(), 0), WangStatus::Compile.as_i32());
        assert_eq!(apply(raw, ptr::null(), 0), WangStatus::Compile.as_i32());
        assert_eq!(apply(raw, ptr::null(), 1), WangStatus::Null.as_i32());
        assert_eq!(wang_embed_result_handle(raw), original);
    }
    let mut saved = WangValue::default();
    assert_eq!(wang_embed_value_get_index(raw, original, 0, &mut saved), 0);
    assert_eq!((saved.kind, saved.i), (WangValueKind::Int as i32, 42));
    assert_eq!(call(&engine, "next").i, 43);
    assert_eq!(wang_embed_value_release(raw, original), 0);
}
