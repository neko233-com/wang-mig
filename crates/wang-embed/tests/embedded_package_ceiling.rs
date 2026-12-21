//! Exercise the checked C exports without invoking any refused program.
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use std::{ptr, slice};
use wang_embed::*;

const ALLOWED: &str = r#"
import minstd as dice;
extern fn echo_count(value: int64) -> int64;
hot var saved: int64 = 11;
fn main() -> int64 { return echo_count(dice.step(1)); }
fn inspect() -> int64 { return saved; }
fn bump() -> int64 { saved += 1; return saved; }
"#;
const DENIED: &str = r#"
import flags as command_flags;
extern fn echo_count(value: int64) -> int64;
let not_started: int64 = echo_count(5);
fn main() -> int64 { return not_started; }
"#;

#[derive(Default)]
struct Observation {
    calls: Cell<usize>,
    diagnostics: RefCell<Vec<(i32, String)>>,
}

extern "C" fn echo_count(
    user: *mut c_void, args: *const WangValue, argc: usize, out: *mut WangValue,
) -> i32 {
    if argc != 1 {
        return 1;
    }
    // Caller supplies natural host storage for this synchronous callback.
    unsafe {
        let state = &*user.cast::<Observation>();
        state.calls.set(state.calls.get() + 1);
        *out = *args;
    }
    0
}

extern "C" fn error(user: *mut c_void, diagnostic: *const WangError) {
    // Copy only during the callback. No reentry or borrow survives return.
    unsafe {
        let state = &*user.cast::<Observation>();
        let diagnostic = &*diagnostic;
        let msg = slice::from_raw_parts(diagnostic.message.cast::<u8>(), diagnostic.message_len);
        state.diagnostics.borrow_mut().push((diagnostic.code, String::from_utf8_lossy(msg).into()));
    }
}

fn init(config: &WangConfig, out: &mut *mut WangEngine) -> i32 {
    // All slots and C strings in these fixtures are owned and initialized.
    unsafe {
        wang_embed_init_checked(
            WANG_EMBED_ABI_VERSION, size_of::<WangConfig>(), size_of::<WangValue>(),
            size_of::<WangError>(), config, out,
        )
    }
}

struct Engine(*mut WangEngine, Box<Observation>);

impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

fn signed(i: i64) -> WangValue {
    WangValue { kind: WangValueKind::Int as i32, i, ..WangValue::default() }
}

impl Engine {
    fn registered() -> Self {
        let state = Box::<Observation>::default();
        let user = ptr::from_ref(&*state).cast_mut().cast();
        let packages = [b"minstd\0".as_ptr().cast()];
        let config = WangConfig {
            allowed_modules: packages.as_ptr(),
            allowed_count: packages.len(),
            error_cb: Some(error),
            error_user: user,
            ..WangConfig::default()
        };
        let mut engine = ptr::null_mut();
        assert_eq!(init(&config, &mut engine), WangStatus::Ok.as_i32());
        assert!(!engine.is_null());
        let engine = Self(engine, state);
        let name = "echo_count";
        assert_eq!(
            wang_embed_register_host_fn(engine.0, name.as_ptr().cast(), name.len(), Some(echo_count), user),
            WangStatus::Ok.as_i32(),
        );
        engine
    }

    fn call(&self, name: &str) -> i64 {
        let mut out = signed(-123);
        let status = wang_embed_call(
            self.0, ptr::null(), 0, name.as_ptr().cast(), name.len(), ptr::null(), 0, &mut out,
        );
        assert_eq!(status, WangStatus::Ok.as_i32(), "{name}: {:?}", self.1.diagnostics.borrow());
        assert_eq!(out.kind, WangValueKind::Int as i32);
        out.i
    }

    fn denied(&self, previous_calls: usize, op: impl FnOnce() -> i32) {
        let before = self.1.diagnostics.borrow().len();
        let status = op();
        assert_eq!(status, WangStatus::Compile.as_i32());
        assert_eq!(self.1.calls.get(), previous_calls);
        let diagnostics = self.1.diagnostics.borrow();
        assert_eq!(diagnostics.len(), before + 1);
        assert_eq!(diagnostics[before].0, status);
        assert!(diagnostics[before].1.contains("checked host package ceiling does not authorize `flags`"), "{diagnostics:?}");
    }
}

fn ordinary_archive(src: &str) -> Vec<u8> {
    use wang_core::driver::{build_sources, Build};
    let program = build_sources("main.wang", &[("main.wang".into(), src.into())]).unwrap();
    let build = Build::from_checked(program, PathBuf::from("."), "embed-package-ceiling", "1.0.0");
    wang_core::wanglib::encode_for(&build, "server").unwrap()
}

#[test]
fn checked_embed_package_ceiling_covers_eval_cold_and_hot_before_callbacks() {
    let engine = Engine::registered();
    let mut out = signed(-123);
    assert_eq!(
        wang_embed_eval(engine.0, ALLOWED.as_ptr().cast(), ALLOWED.len(), &mut out),
        WangStatus::Ok.as_i32(),
    );
    assert_eq!((out.kind, out.i), (WangValueKind::Int as i32, 48271));
    assert_eq!(engine.1.calls.get(), 1);

    let mut refused = signed(-123);
    engine.denied(1, || wang_embed_eval(engine.0, DENIED.as_ptr().cast(), DENIED.len(), &mut refused));
    assert_eq!((refused.kind, refused.i), (WangValueKind::Int as i32, -123));
    assert_eq!(engine.call("inspect"), 11);

    let accepted = ordinary_archive(ALLOWED);
    assert_eq!(
        wang_embed_load_bytecode(engine.0, accepted.as_ptr(), accepted.len()),
        WangStatus::Ok.as_i32(), "{:?}", engine.1.diagnostics.borrow(),
    );
    assert_eq!(engine.call("main"), 48271);
    assert_eq!(engine.1.calls.get(), 2);
    assert_eq!(engine.call("bump"), 12);
    // A real syntactically checked donor, not an edited or foreign envelope.
    // The package checks must return before its initializer invokes the host.
    let ungranted = ordinary_archive(DENIED);
    engine.denied(2, || wang_embed_load_bytecode(engine.0, ungranted.as_ptr(), ungranted.len()));
    assert_eq!(engine.call("inspect"), 12);
    engine.denied(2, || wang_embed_hot_reload(engine.0, ungranted.as_ptr(), ungranted.len()));
    assert_eq!(engine.call("inspect"), 12);
    let updated = ordinary_archive(&ALLOWED.replace("return saved; }", "return saved + 100; }"));
    assert_eq!(
        wang_embed_hot_reload(engine.0, updated.as_ptr(), updated.len()),
        WangStatus::Ok.as_i32(), "{:?}", engine.1.diagnostics.borrow(),
    );
    assert_eq!(engine.call("inspect"), 112);
    assert_eq!(engine.1.calls.get(), 2);
}

#[test]
fn checked_config_rejects_unknown_ceiling_package_without_touching_engine() {
    let known_zero = WangConfig::default();
    let mut open = ptr::null_mut();
    assert_eq!(init(&known_zero, &mut open), WangStatus::Ok.as_i32());
    assert!(!open.is_null());
    let checked = Engine(open, Box::default());

    // Valid C string and pointer array, but not a registered package.
    let names = [b"not_a_registry_package\0".as_ptr().cast()];
    let nonempty = WangConfig {
        allowed_modules: names.as_ptr(),
        allowed_count: names.len(),
        ..WangConfig::default()
    };
    let mut untouched = checked.0;
    assert_eq!(init(&nonempty, &mut untouched), WangStatus::Invalid.as_i32());
    assert_eq!(untouched, checked.0);

    // The convenience constructor applies the same validation and fails closed.
    let raw = wang_embed_init(&nonempty);
    assert!(raw.is_null());

    let source = "fn main() -> int64 { return 17; }";
    let mut out = signed(-123);
    assert_eq!(
        wang_embed_eval(checked.0, source.as_ptr().cast(), source.len(), &mut out),
        WangStatus::Ok.as_i32(),
    );
    assert_eq!((out.kind, out.i), (WangValueKind::Int as i32, 17));
}

#[test]
fn checked_package_proof_rejects_an_ungranted_transitive_edge_without_execution() {
    use wang_core::driver::{build_embed_source, build_sources, EmbedPackageCeiling};

    const ENTRY: &str = "import uri as address;\nfn main() -> int64 { return 17; }\n";
    let ceiling = |names: &[&str]| {
        EmbedPackageCeiling::embedded_only(names.iter().map(|name| (*name).to_owned()).collect()).unwrap()
    };
    let only_uri = ceiling(&["uri"]);
    let compile_denied = build_embed_source(ENTRY, &only_uri).err().expect("missing transitive grant");
    let found = compile_denied.iter().find(|diag| diag.code.as_deref() == Some("E_MODULE_DENIED")).unwrap();
    assert!(found.message.contains("utf8"));
    assert!(found.file.is_some() && found.span.is_some());

    // The same legitimate graph was checked without the host ceiling. The
    // independent admission does not assume its earlier checker used ours.
    let graph = build_sources("main.wang", &[("main.wang".into(), ENTRY.into())]).unwrap();
    let denied = only_uri.check(&graph).err().expect("checked edge lacks host authority");
    assert_eq!(denied[0].code.as_deref(), Some("E_MODULE_DENIED"));
    assert!(denied[0].message.contains("utf8"));
    let both = ceiling(&["uri", "utf8"]);
    let allowed = build_embed_source(ENTRY, &both).unwrap();
    both.check(&allowed).unwrap();
}
