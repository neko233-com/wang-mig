//! Public C Embed archive policy. All rejected candidates are inert scalars or
//! the same ordinary assertion control used to test transaction rollback.
use std::{cell::RefCell, ffi::c_void, path::PathBuf, ptr, slice};
use wang_core::{driver::build_sources, wanglib, Build};
use wang_embed::*;

type Diagnostics = RefCell<Vec<(i32, String)>>;

extern "C" fn report(user: *mut c_void, raw: *const WangError) {
    // The fixture owns this storage until shutdown. Copy during the callback.
    unsafe {
        let records = &*user.cast::<Diagnostics>();
        let error = &*raw;
        let bytes = if error.message_len == 0 { &[] } else {
            slice::from_raw_parts(error.message.cast::<u8>(), error.message_len)
        };
        records.borrow_mut().push((error.code, String::from_utf8_lossy(bytes).into_owned()));
    }
}

struct Engine {
    raw: *mut WangEngine,
    diagnostics: Box<Diagnostics>,
}

impl Drop for Engine {
    fn drop(&mut self) { wang_embed_shutdown(self.raw); }
}

impl Engine {
    fn new(checked: bool, restrict: bool) -> Self {
        let diagnostics = Box::<Diagnostics>::default();
        let names = [b"minstd\0".as_ptr().cast()];
        let config = WangConfig {
            allowed_modules: if restrict { names.as_ptr() } else { ptr::null() },
            allowed_count: if restrict { names.len() } else { 0 },
            error_cb: Some(report),
            error_user: ptr::from_ref(&*diagnostics).cast_mut().cast(),
            ..WangConfig::default()
        };
        let mut raw = ptr::null_mut();
        if checked {
            // ABI sizes, config, and output all come from this fixture.
            let status = unsafe {
                wang_embed_init(&config, &mut raw)
            };
            assert_eq!(status, WangStatus::Ok.as_i32());
        } else {
            raw = wang_embed_engine(&config);
        }
        assert!(!raw.is_null());
        Self { raw, diagnostics }
    }

    fn load(&self, image: &[u8], hot: bool, expected: WangStatus) {
        let got = if hot {
            wang_embed_hot_reload(self.raw, image.as_ptr(), image.len())
        } else {
            wang_embed_load_bytecode(self.raw, image.as_ptr(), image.len())
        };
        assert_eq!(got, expected.as_i32(), "{:?}", self.diagnostics.borrow());
    }

    fn diagnostic(&self, status: WangStatus, marker: &str) {
        let records = self.diagnostics.borrow();
        let last = records.last().expect("expected diagnostic");
        assert_eq!(last.0, status.as_i32(), "{records:?}");
        assert!(last.1.contains(marker), "{records:?}");
    }

    fn call(&self, function: &str, expected: i64) {
        let mut out = WangValue::default();
        assert_eq!(wang_embed_call(
            self.raw, ptr::null(), 0, function.as_ptr().cast(), function.len(),
            ptr::null(), 0, &mut out,
        ), WangStatus::Ok.as_i32(), "{:?}", self.diagnostics.borrow());
        assert_eq!((out.kind, out.i), (WangValueKind::Int as i32, expected));
    }
}

fn archive(allowed: Option<&[&str]>, offset: i64, fail: bool) -> Vec<u8> {
    let initializer = if fail {
        "fn cannot_initialize() -> int64 { Assert(false); return 0; }\n         let unpublished: int64 = cannot_initialize();"
    } else {
        ""
    };
    let source = format!(
        "hot var stored: int64 = 11;\n         fn bump() -> int64 {{ stored += 1; return stored; }}\n         fn inspect() -> int64 {{ return stored + {offset}; }}\n{initializer}"
    );
    let program = build_sources("main.wang", &[("main.wang".into(), source)]).unwrap();
    let mut build = Build::from_checked(program, PathBuf::from("."), "embed-archive-policy", "1.0.0");
    build.allowed_modules = allowed.map(|names| names.iter().map(|name| (*name).to_owned()).collect());
    wanglib::encode_for(&build, "server").unwrap()
}

#[test]
fn checked_embed_archive_policy_is_monotone_and_rolls_back_with_live_state() {
    let engine = Engine::new(true, true);
    let initial = archive(Some(&["Assert", "Math"]), 0, false);
    engine.load(&initial, false, WangStatus::Ok);
    engine.call("bump", 12);
    engine.call("inspect", 12);

    // Io is only in metadata. There is no unauthorized call in this image.
    let widened = archive(Some(&["Assert", "Math", "Io"]), 1000, false);
    engine.load(&widened, true, WangStatus::Compile);
    engine.diagnostic(WangStatus::Compile, "E_HOT_RELOAD_POLICY_WIDEN");
    engine.call("inspect", 12);

    let failed_narrowing = archive(Some(&["Assert"]), 1000, true);
    engine.load(&failed_narrowing, true, WangStatus::Runtime);
    engine.diagnostic(WangStatus::Runtime, "assertion failed");
    engine.call("inspect", 12);

    // This requires the pre-failure ceiling still to be live, not the
    // failed candidate's narrower ceiling.
    let same = archive(Some(&["Assert", "Math"]), 100, false);
    engine.load(&same, true, WangStatus::Ok);
    engine.call("inspect", 112);
    let narrowed = archive(Some(&["Assert"]), 200, false);
    engine.load(&narrowed, true, WangStatus::Ok);
    engine.call("inspect", 212);

    let open = archive(None, 1000, false);
    engine.load(&open, true, WangStatus::Compile);
    engine.diagnostic(WangStatus::Compile, "E_HOT_RELOAD_POLICY_WIDEN");
    engine.call("inspect", 212);

    // A legitimate source evaluation is not permission to reset the engine's
    // installed/archive ceiling. Neither is explicit bytecode replacement.
    let plain = b"fn main() -> int64 { return 91; } fn inspect() -> int64 { return 92; }";
    let mut out = WangValue::default();
    assert_eq!(wang_embed_eval(engine.raw, plain.as_ptr().cast(), plain.len(), &mut out),
        WangStatus::Ok.as_i32());
    assert_eq!((out.kind, out.i), (WangValueKind::Int as i32, 91));
    engine.load(&same, false, WangStatus::Compile);
    engine.diagnostic(WangStatus::Compile, "E_HOT_RELOAD_POLICY_WIDEN");
    engine.call("inspect", 92);
}

#[test]
fn ordinary_embed_archive_replacements_keep_legacy_and_checked_zero_count_behavior() {
    let first = archive(Some(&["Assert"]), 0, false);
    let second = archive(None, 100, false);
    for checked in [false, true] {
        let engine = Engine::new(checked, false);
        engine.load(&first, false, WangStatus::Ok);
        engine.call("bump", 12);
        engine.load(&second, true, WangStatus::Ok);
        engine.call("inspect", 112);
        assert!(engine.diagnostics.borrow().is_empty());
    }
}
