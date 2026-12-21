//! Current C ABI revision 2: version probe, checked negotiation, policy
//! switches (module ceiling, Ffi / NativePointer) and invalid-policy rejection.

use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void};
use std::mem::size_of;
use std::ptr;
use std::slice;

use wang_embed::*;

const MINSTD: *const c_char = b"minstd\0".as_ptr().cast();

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
        let diag = &*diagnostic;
        let msg = slice::from_raw_parts(diag.message.cast::<u8>(), diag.message_len);
        state.diagnostics.borrow_mut().push((diag.code, String::from_utf8_lossy(msg).into()));
    }
}

struct Engine(*mut WangEngine, Box<Observation>);

impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

impl Engine {
    fn open(config: &WangConfig) -> Self {
        let state = Box::<Observation>::default();
        let user = ptr::from_ref(&*state).cast_mut().cast();
        let mut config = *config;
        config.error_user = user;
        let mut raw = ptr::null_mut();
        let status = unsafe {
            wang_embed_init_checked(
                WANG_EMBED_ABI_VERSION,
                size_of::<WangConfig>(),
                size_of::<WangValue>(),
                size_of::<WangError>(),
                &config,
                &mut raw,
            )
        };
        assert_eq!(status, WangStatus::Ok.as_i32());
        assert!(!raw.is_null());
        Self(raw, state)
    }

    fn register(&self, name: &str, cb: WangHostFn, user: *mut c_void) -> i32 {
        wang_embed_register_host_fn(self.0, name.as_ptr().cast(), name.len(), cb, user)
    }

    fn call(&self, function: &str, expected: i64) {
        let mut out = WangValue::default();
        assert_eq!(
            wang_embed_call(
                self.0, ptr::null(), 0, function.as_ptr().cast(), function.len(),
                ptr::null(), 0, &mut out,
            ),
            WangStatus::Ok.as_i32(),
            "{:?}", self.1.diagnostics.borrow(),
        );
        assert_eq!((out.kind, out.i), (WangValueKind::Int as i32, expected));
    }
}

fn config(allow_ffi: i32, allow_native_pointer: i32, modules: &[*const c_char]) -> WangConfig {
    WangConfig {
        allowed_modules: if modules.is_empty() { ptr::null() } else { modules.as_ptr() },
        allowed_count: modules.len(),
        allow_ffi,
        allow_native_pointer,
        error_cb: Some(error),
        error_user: ptr::null_mut(),
        ..WangConfig::default()
    }
}

#[test]
fn abi_probe_reports_current_revision_two() {
    assert_eq!(wang_embed_abi_version(), WANG_EMBED_ABI_VERSION);
    assert_eq!(WANG_EMBED_ABI_VERSION, 2);
}

#[test]
fn init_rejects_version_and_size_mismatch_before_touching_config() {
    let config = config(1, 1, &[MINSTD]);
    let mut slot: *mut WangEngine = ptr::null_mut();

    let mismatches: &[(u32, usize, usize, usize)] = &[
        (1, size_of::<WangConfig>(), size_of::<WangValue>(), size_of::<WangError>()),
        (3, size_of::<WangConfig>(), size_of::<WangValue>(), size_of::<WangError>()),
        (2, size_of::<WangConfig>() - 1, size_of::<WangValue>(), size_of::<WangError>()),
        (2, size_of::<WangConfig>(), size_of::<WangValue>() + 1, size_of::<WangError>()),
        (2, size_of::<WangConfig>(), size_of::<WangValue>(), size_of::<WangError>() - 1),
    ];
    for (version, config_size, value_size, error_size) in mismatches {
        slot = ptr::null_mut();
        let status = unsafe {
            wang_embed_init_checked(
                *version, *config_size, *value_size, *error_size, &config, &mut slot,
            )
        };
        assert_eq!(status, WangStatus::AbiMismatch.as_i32());
        assert!(slot.is_null());
    }

    // Null config / output slots report Null, not mismatch.
    let status = unsafe {
        wang_embed_init_checked(
            WANG_EMBED_ABI_VERSION, size_of::<WangConfig>(), size_of::<WangValue>(),
            size_of::<WangError>(), ptr::null(), &mut slot,
        )
    };
    assert_eq!(status, WangStatus::Null.as_i32());
}

#[test]
fn open_policy_runs_registered_host_callback() {
    let engine = Engine::open(&config(1, 1, &[MINSTD]));
    let user = ptr::from_ref(&*engine.1).cast_mut().cast();

    let name = "echo_count";
    assert_eq!(engine.register(name, Some(echo_count), user), WangStatus::Ok.as_i32());

    let source = r#"
import minstd as dice;
extern fn echo_count(value: int64) -> int64;
fn main() -> int64 { return echo_count(dice.step(1)); }
"#;
    let mut out = WangValue::default();
    assert_eq!(
        wang_embed_eval(engine.0, source.as_ptr().cast(), source.len(), &mut out),
        WangStatus::Ok.as_i32(),
        "{:?}", engine.1.diagnostics.borrow(),
    );
    assert_eq!((out.kind, out.i), (WangValueKind::Int as i32, 48271));
    assert_eq!(engine.1.calls.get(), 1);
    engine.call("main", 48271);
}

#[test]
fn disabled_ffi_rejects_registration_and_dispatch() {
    let engine = Engine::open(&config(0, 0, &[]));

    let name = "echo_count";
    let user = ptr::from_ref(&*engine.1).cast_mut().cast();
    assert_eq!(engine.register(name, Some(echo_count), user), WangStatus::Invalid.as_i32());

    let source = r#"
extern fn echo_count(value: int64) -> int64;
fn main() -> int64 { return echo_count(5); }
"#;
    let mut out = WangValue::default();
    let status = wang_embed_eval(engine.0, source.as_ptr().cast(), source.len(), &mut out);
    assert_eq!(status, WangStatus::Runtime.as_i32());
    assert_eq!(engine.1.calls.get(), 0);
    let diagnostics = engine.1.diagnostics.borrow();
    // Registration refusal reports Invalid; the dispatch refusal reports Runtime last.
    assert!(diagnostics.len() >= 1);
    assert_eq!(diagnostics.last().unwrap().0, WangStatus::Runtime.as_i32());
    assert!(diagnostics.last().unwrap().1.contains("disabled by the embed host policy"), "{diagnostics:?}");
}

#[test]
fn module_ceiling_denies_unlisted_import_before_callback() {
    let engine = Engine::open(&config(1, 1, &[MINSTD]));

    let source = r#"
import flags as command_flags;
extern fn echo_count(value: int64) -> int64;
let not_started: int64 = echo_count(5);
fn main() -> int64 { return not_started; }
"#;
    let mut out = WangValue::default();
    let status = wang_embed_eval(engine.0, source.as_ptr().cast(), source.len(), &mut out);
    assert_eq!(status, WangStatus::Compile.as_i32());
    assert_eq!(engine.1.calls.get(), 0);
    let diagnostics = engine.1.diagnostics.borrow();
    assert!(diagnostics.iter().any(|(_, message)| {
        message.contains("checked host package ceiling does not authorize `flags`")
    }), "{diagnostics:?}");
}

#[test]
fn invalid_policy_entries_return_invalid_without_touching_out() {
    // A null entry in a non-null module list is an invalid policy.
    let entries = [MINSTD, ptr::null()];
    let cfg = config(1, 1, &entries);
    let mut slot: *mut WangEngine = ptr::null_mut();
    let status = unsafe {
        wang_embed_init_checked(
            WANG_EMBED_ABI_VERSION, size_of::<WangConfig>(), size_of::<WangValue>(),
            size_of::<WangError>(), &cfg, &mut slot,
        )
    };
    assert_eq!(status, WangStatus::Invalid.as_i32());
    assert!(slot.is_null());

    // An unknown ceiling package name is rejected before construction.
    let unknown = [b"not_a_registry_package\0".as_ptr().cast()];
    let unknown_cfg = config(1, 1, &unknown);
    slot = ptr::null_mut();
    let status = unsafe {
        wang_embed_init_checked(
            WANG_EMBED_ABI_VERSION, size_of::<WangConfig>(), size_of::<WangValue>(),
            size_of::<WangError>(), &unknown_cfg, &mut slot,
        )
    };
    assert_eq!(status, WangStatus::Invalid.as_i32());
    assert!(slot.is_null());
}
