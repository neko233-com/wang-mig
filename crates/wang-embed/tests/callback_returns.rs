//! Public ABI calls on live, serially owned engines; no dynamic DLLs or workers.
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    ptr, slice,
};
use wang_core::{driver::build_sources, wanglib, Build};
use wang_embed::*;

#[derive(Default)]
struct Replies {
    value: Cell<WangValue>,
    status: Cell<i32>,
    visits: Cell<usize>,
    diagnostics: RefCell<Vec<(i32, String)>>,
}

extern "C" fn reply(
    user: *mut c_void,
    args: *const WangValue,
    argc: usize,
    out: *mut WangValue,
) -> i32 {
    // The engine supplies a writable result and holds the argument slice
    // for this synchronous call. The one-argument case echoes borrowed UTF-8.
    unsafe {
        let state = &*user.cast::<Replies>();
        state.visits.set(state.visits.get() + 1);
        *out = if argc == 1 { *args } else { state.value.get() };
        state.status.get()
    }
}

extern "C" fn diagnose(user: *mut c_void, error: *const WangError) {
    // Immediately copy the engine-owned diagnostic; no re-entry.
    unsafe {
        let state = &*user.cast::<Replies>();
        let error = &*error;
        let text = slice::from_raw_parts(error.message.cast::<u8>(), error.message_len);
        state.diagnostics.borrow_mut().push((error.code, String::from_utf8_lossy(text).into()));
    }
}

struct Engine(*mut WangEngine, Box<Replies>);

impl Drop for Engine {
    fn drop(&mut self) {
        // The user box is dropped only after the last possible callback.
        wang_embed_shutdown(self.0);
    }
}

impl Engine {
    fn new(names: &[&str]) -> Self {
        let state = Box::<Replies>::default();
        let user = ptr::from_ref(&*state).cast_mut().cast();
        let config = WangConfig {
            error_cb: Some(diagnose),
            error_user: user,
            ..WangConfig::default()
        };
        let engine = Self(wang_embed_engine(&config), state);
        assert!(!engine.0.is_null());
        for name in names {
            assert_eq!(
                wang_embed_register_host_fn(
                    engine.0, name.as_ptr().cast(), name.len(), Some(reply), user,
                ),
                0
            );
        }
        engine
    }

    fn eval(&self, source: &str) {
        assert_eq!(
            wang_embed_eval(self.0, source.as_ptr().cast(), source.len(), ptr::null_mut()),
            0, "{:?}", self.1.diagnostics.borrow()
        );
    }

    fn call(&self, name: &str, args: &[WangValue], refusal: Option<&str>) -> WangValue {
        let mut out = signed(-777);
        self.1.diagnostics.borrow_mut().clear();
        let status = wang_embed_call(
            self.0, ptr::null(), 0, name.as_ptr().cast(), name.len(),
            args.as_ptr(), args.len(), &mut out,
        );
        let diagnostics = self.1.diagnostics.borrow();
        if let Some(reason) = refusal {
            assert_eq!(status, WangStatus::Runtime.as_i32(), "{name}: {diagnostics:?}");
            assert_eq!((out.kind, out.i), (WangValueKind::Int as i32, -777));
            assert_eq!(diagnostics.len(), 1);
            assert_eq!(diagnostics[0].0, status);
            assert!(diagnostics[0].1.contains(reason), "{diagnostics:?}");
        } else {
            assert_eq!(status, 0, "{name}: {diagnostics:?}");
            assert!(diagnostics.is_empty());
        }
        out
    }
}

fn signed(i: i64) -> WangValue {
    WangValue { kind: WangValueKind::Int as i32, i, ..Default::default() }
}

fn unsigned(u: u64) -> WangValue {
    WangValue { kind: WangValueKind::UInt as i32, u, ..Default::default() }
}

fn text(s: &'static str) -> WangValue {
    WangValue {
        kind: WangValueKind::Str as i32,
        s: s.as_ptr().cast(),
        s_len: s.len(),
        ..Default::default()
    }
}

#[test]
fn refusal_preserves_result_and_stops_the_consumer_not_the_callback() {
    let engine = Engine::new(&["sample"]);
    engine.eval(r#"
        extern fn sample() -> int8;
        var entered: int64 = 0;
        var consumed: int64 = 0;
        fn consume() -> int8 {
            entered += 1;
            let value = sample();
            consumed += 1;
            return value;
        }
        fn counts() -> int64 { return entered * 100 + consumed; }
        fn make() -> [int64] { return [73]; }
    "#);
    engine.call("make", &[], None);
    let token = wang_embed_result_handle(engine.0);
    assert_ne!(token, 0);
    for (status, value, reason) in [
        (0, text("not a number"), "incompatible scalar kind"),
        (0, unsigned(12), "incompatible scalar kind"),
        (0, signed(128), "signed integer out of range"),
        (2, text("unused"), "returned status 2"),
    ] {
        engine.1.status.set(status);
        engine.1.value.set(value);
        engine.call("consume", &[], Some(reason));
        assert_eq!(wang_embed_result_handle(engine.0), token);
    }
    assert_eq!(engine.1.visits.get(), 4);
    assert_eq!(engine.call("counts", &[], None).i, 400);
    engine.1.status.set(0);
    engine.1.value.set(signed(-128));
    assert_eq!(engine.call("consume", &[], None).i, -128);
    assert_eq!(engine.call("counts", &[], None).i, 501);
    assert_eq!(engine.1.visits.get(), 5);
    let mut item = WangValue::default();
    assert_eq!(wang_embed_value_get_index(engine.0, token, 0, &mut item), 0);
    assert_eq!(item.i, 73);
    assert_eq!(wang_embed_value_release(engine.0, token), 0);
}

fn archive(left: &str, right: &str) -> Vec<u8> {
    let root = "callback-results-fixture";
    let entry = format!("{root}/main.wang");
    let module = |name: &str, ty: &str| (
        format!("{root}/{name}.wang"),
        format!("extern fn sample() -> {ty}; pub fn read() -> {ty} {{ return sample(); }}"),
    );
    let project = build_sources(
        &entry,
        &[
            (entry.clone(), format!(r#"
                import "left.wang" as left;
                import "right.wang" as right;
                fn first() -> {left} {{ return left.read(); }}
                fn second() -> {right} {{ return right.read(); }}
            "#)),
            module("left", left),
            module("right", right),
        ],
    ).unwrap();
    let build = Build::from_checked(project, root.into(), "callback-results", "1");
    wanglib::encode_for(&build, "server").unwrap()
}

#[test]
fn same_registered_name_uses_the_selected_declaration_across_reload() {
    let engine = Engine::new(&["sample"]);
    let original = archive("uint8", "int16");
    assert_eq!(wang_embed_load_bytecode(engine.0, original.as_ptr(), original.len()), 0);
    engine.1.value.set(unsigned(255));
    assert_eq!(engine.call("first", &[], None).u, 255);
    engine.call("second", &[], Some("incompatible scalar kind"));
    engine.1.value.set(unsigned(256));
    engine.call("first", &[], Some("unsigned integer out of range"));
    engine.1.value.set(signed(32767));
    assert_eq!(engine.call("second", &[], None).i, 32767);

    let next = archive("int16", "uint8");
    assert_eq!(wang_embed_hot_reload(engine.0, next.as_ptr(), next.len()), 0);
    assert_eq!(engine.call("first", &[], None).i, 32767);
    engine.call("second", &[], Some("incompatible scalar kind"));
    engine.1.value.set(unsigned(255));
    assert_eq!(engine.call("second", &[], None).u, 255);
    assert_eq!(engine.1.visits.get(), 7);
}

#[test]
fn direct_float32_result_uses_one_rounding_and_ieee_specials() {
    let engine = Engine::new(&["sample"]);
    engine.eval("extern fn sample() -> float32;");
    let float = |f| WangValue { kind: WangValueKind::Float as i32, f, ..Default::default() };
    engine.1.value.set(float(f64::MAX));
    engine.call("sample", &[], Some("finite float overflows float32"));
    for f in [16_777_217.0, -0.0, 0.0, f64::INFINITY, f64::NEG_INFINITY] {
        engine.1.value.set(float(f));
        let got = engine.call("sample", &[], None);
        assert_eq!(got.kind, WangValueKind::Float as i32);
        assert_eq!(got.f.to_bits(), f64::from(f as f32).to_bits());
    }
    engine.1.value.set(float(f64::NAN));
    assert!(engine.call("sample", &[], None).f.is_nan());
}

#[test]
fn boolean_void_and_sized_utf8_are_distinct_reply_channels() {
    let engine = Engine::new(&["truth", "notify", "echo", "label"]);
    engine.eval(r#"
        extern fn truth() -> bool;
        extern fn notify();
        extern fn echo(s: string) -> string;
        extern fn label() -> string;
    "#);
    engine.1.value.set(signed(1));
    for name in ["truth", "notify", "label"] {
        engine.call(name, &[], Some("incompatible scalar kind"));
    }
    engine.1.value.set(WangValue { kind: WangValueKind::Bool as i32, ..signed(-1) });
    let flag = engine.call("truth", &[], None);
    assert_eq!((flag.kind, flag.i), (WangValueKind::Bool as i32, 1));
    engine.1.value.set(WangValue::default());
    assert_eq!(engine.call("notify", &[], None).kind, WangValueKind::Void as i32);

    let expected = "甲\0乙";
    let result = engine.call("echo", &[text(expected)], None);
    assert_eq!(result.kind, WangValueKind::Str as i32);
    assert_eq!(result.s_len, expected.len());
    assert!(!result.s.is_null());
    // No intervening engine call. Inspect only the verified byte count.
    let copied = unsafe { slice::from_raw_parts(result.s.cast::<u8>(), result.s_len) };
    assert_eq!(copied, expected.as_bytes());
}
