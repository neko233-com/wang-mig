use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    ptr, slice,
};

use wang_core::{
    driver::{build_sources, Build, EmbedPackageCeiling},
    wanglib,
};
use wang_embed::*;

const OLD_SOURCE: &str = r#"
    hot var counter: int64 = 40;
    fn next() -> int64 { counter += 1; return counter; }
    fn snapshot() -> [int64] { return [counter]; }
"#;
const CANDIDATE_PATH: &str = "patch/live.wang";
const CANDIDATE_SOURCE: &str = r#"
    extern fn mark_initializer() -> int64;
    let initialized: int64 = mark_initializer();
    fn next() -> int64 { return 1234567; }
"#;

#[derive(Default)]
struct Observation {
    init_calls: Cell<usize>,
    errors: RefCell<Vec<(i32, String, String)>>,
}

extern "C" fn diagnostic(user: *mut c_void, error: *const WangError) {
    // The engine owns these exact byte slices until this synchronous callback returns.
    unsafe {
        let state = &*user.cast::<Observation>();
        let error = &*error;
        let path = slice::from_raw_parts(error.path.cast::<u8>(), error.path_len);
        let message = slice::from_raw_parts(error.message.cast::<u8>(), error.message_len);
        state.errors.borrow_mut().push((
            error.code,
            String::from_utf8_lossy(path).into_owned(),
            String::from_utf8_lossy(message).into_owned(),
        ));
    }
}

extern "C" fn mark_initializer(
    user: *mut c_void,
    _args: *const WangValue,
    argc: usize,
    out: *mut WangValue,
) -> i32 {
    if argc != 0 || out.is_null() {
        return WangStatus::Invalid.as_i32();
    }
    // The test owns a live observation and the ABI supplies a writable result.
    unsafe {
        let state = &*user.cast::<Observation>();
        state.init_calls.set(state.init_calls.get() + 1);
        *out = WangValue {
            kind: WangValueKind::Int as i32,
            i: 7,
            ..WangValue::default()
        };
    }
    WangStatus::Ok.as_i32()
}

struct Engine(*mut WangEngine);

impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

impl Engine {
    fn call(&self, name: &str) -> WangValue {
        let mut value = WangValue::default();
        assert_eq!(
            wang_embed_call(
                self.0,
                ptr::null(),
                0,
                name.as_ptr().cast(),
                name.len(),
                ptr::null(),
                0,
                &mut value,
            ),
            WangStatus::Ok.as_i32(),
            "{name}",
        );
        value
    }
}

fn encode(path: &str, source: &str) -> Vec<u8> {
    let checked = build_sources(path, &[(path.into(), source.into())]).unwrap();
    let build = Build::from_checked(checked, ".".into(), "embed-archive-diagnostic", "1");
    wanglib::encode_for(&build, "server").unwrap()
}

fn change(raw: &[u8], from: &str, to: &str) -> Vec<u8> {
    // A valid archive is the source of all headers and paths in this fixture.
    // Change exactly one simple JSON-safe literal; no new serialization dependency.
    let text = std::str::from_utf8(raw).unwrap();
    assert_eq!(text.matches(from).count(), 1);
    text.replacen(from, to, 1).into_bytes()
}

#[test]
fn embed_archive_reports_checked_member_path_before_cold_or_hot_installation() {
    assert_eq!(wanglib::ABI_VERSION, 2);
    let original = encode("previous.wang", OLD_SOURCE);
    let valid = encode(CANDIDATE_PATH, CANDIDATE_SOURCE);
    let encoded_member = wanglib::open_bytes(&valid).unwrap().entry;
    let bad_source = change(
        &valid,
        "return 1234567;",
        "return missing_candidate_member;",
    );
    let bad_target = change(&valid, "\"target\":\"server\"", "\"target\":\"bad-target\"");
    let ceiling =
        EmbedPackageCeiling::embedded_only(["minstd".to_owned()].into_iter().collect()).unwrap();

    for restricted in [false, true] {
        let state = Observation::default();
        let user: *mut c_void = ptr::from_ref(&state).cast_mut().cast();
        let names = [b"minstd\0".as_ptr().cast()];
        let config = WangConfig {
            allowed_modules: if restricted {
                names.as_ptr()
            } else {
                ptr::null()
            },
            allowed_count: if restricted { names.len() } else { 0 },
            error_cb: Some(diagnostic),
            error_user: user,
            ..WangConfig::default()
        };
        let mut ptr = ptr::null_mut();
        // Exact native v1 layouts and separately owned writable output.
        assert_eq!(
            unsafe {
                wang_embed_init(&config, &mut ptr)
            },
            WangStatus::Ok.as_i32()
        );
        assert!(!ptr.is_null());
        let engine = Engine(ptr);
        let initializer = "mark_initializer";
        assert_eq!(
            wang_embed_register_host_fn(
                engine.0,
                initializer.as_ptr().cast(),
                initializer.len(),
                Some(mark_initializer),
                user,
            ),
            WangStatus::Ok.as_i32()
        );
        assert_eq!(
            wang_embed_load_bytecode(engine.0, original.as_ptr(), original.len()),
            WangStatus::Ok.as_i32()
        );
        assert_eq!(engine.call("next").i, 41);
        assert_eq!(engine.call("snapshot").kind, WangValueKind::Array as i32);
        let retained = wang_embed_result_handle(engine.0);
        assert_ne!(retained, 0);

        let legacy_message = |bytes: &[u8]| {
            if restricted {
                wanglib::open_bytes_for_embed(bytes, &ceiling)
                    .err()
                    .unwrap()
            } else {
                wanglib::open_bytes(bytes).err().unwrap()
            }
        };
        let cold_or_hot: [extern "C" fn(*mut WangEngine, *const u8, usize) -> i32; 2] =
            [wang_embed_load_bytecode, wang_embed_hot_reload];
        for apply in cold_or_hot {
            for (bytes, localized, cause) in [
                (&bad_source, true, "missing_candidate_member"),
                (&bad_target, false, "bad-target"),
            ] {
                let status = apply(engine.0, bytes.as_ptr(), bytes.len());
                assert_eq!(status, WangStatus::Compile.as_i32());
                let mut errors = state.errors.borrow_mut();
                assert_eq!(errors.len(), 1);
                let (code, path, message) = errors.pop().unwrap();
                assert_eq!(code, status);
                if localized {
                    assert_eq!(path.replace('\\', "/"), encoded_member);
                    assert!(!path.contains("previous.wang"), "{path:?}");
                } else {
                    assert!(path.is_empty(), "{path:?}");
                }
                assert!(message.contains(cause), "{message}");
                assert_eq!(message, legacy_message(bytes));
                assert_eq!(state.init_calls.get(), 0);
                assert_eq!(wang_embed_result_handle(engine.0), retained);
            }
        }

        let mut old_value = WangValue::default();
        assert_eq!(
            wang_embed_value_get_index(engine.0, retained, 0, &mut old_value),
            WangStatus::Ok.as_i32()
        );
        assert_eq!(
            (old_value.kind, old_value.i),
            (WangValueKind::Int as i32, 41)
        );
        assert_eq!(engine.call("next").i, 42);
        assert_eq!(
            wang_embed_value_release(engine.0, retained),
            WangStatus::Ok.as_i32()
        );
        assert_eq!(
            wang_embed_load_bytecode(engine.0, valid.as_ptr(), valid.len()),
            WangStatus::Ok.as_i32()
        );
        assert_eq!(state.init_calls.get(), 1);
        assert_eq!(engine.call("next").i, 1234567);
        assert!(state.errors.borrow().is_empty());
    }
}
