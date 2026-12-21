//! Ordinary calls through the public C ABI. Values stay owned by the test or
//! by the issuing engine; no VM objects or unchecked engine pointers.
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;
use wang_embed::*;

struct Engine(*mut WangEngine);

impl Engine {
    fn load(source: &str) -> Self {
        let engine = Self(wang_embed_engine(&WangConfig::default()));
        assert!(!engine.0.is_null());
        assert_eq!(
            wang_embed_eval(
                engine.0,
                source.as_ptr().cast(),
                source.len(),
                ptr::null_mut()
            ),
            WangStatus::Ok.as_i32()
        );
        engine
    }

    fn call(&self, name: &str, args: &[WangValue], expected: WangStatus) -> WangValue {
        let mut out = signed(-777);
        let status = wang_embed_call(
            self.0,
            ptr::null(),
            0,
            name.as_ptr().cast(),
            name.len(),
            if args.is_empty() {
                ptr::null()
            } else {
                args.as_ptr()
            },
            args.len(),
            &mut out,
        );
        assert_eq!(status, expected.as_i32(), "{name}");
        if expected != WangStatus::Ok {
            assert_eq!(out.kind, WangValueKind::Int as i32);
            assert_eq!(out.i, -777);
        }
        out
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

fn signed(i: i64) -> WangValue {
    WangValue {
        kind: WangValueKind::Int as i32,
        i,
        ..Default::default()
    }
}
fn unsigned(u: u64) -> WangValue {
    WangValue {
        kind: WangValueKind::UInt as i32,
        u,
        ..Default::default()
    }
}
fn float(f: f64) -> WangValue {
    WangValue {
        kind: WangValueKind::Float as i32,
        f,
        ..Default::default()
    }
}

#[test]
fn arity_and_scalar_kinds_are_checked_before_effects_without_retiring_results() {
    let engine = Engine::load(
        r#"
        var calls: int64 = 0;
        fn mark(n:int8, enabled:bool, label:string) -> int64 { calls += 1; return calls; }
        fn seen() -> int64 { return calls; }
        fn make() -> [int64] { return [73]; }
        fn first(items:[int64]) -> int64 { return items[0]; }
        fn dynamic(item:any) -> int64 { return 17; }
        fn truth(enabled:bool) -> bool { return enabled; }
    "#,
    );
    let result = engine.call("make", &[], WangStatus::Ok);
    assert_eq!(result.kind, WangValueKind::Array as i32);
    let token = wang_embed_result_handle(engine.0);
    assert_ne!(token, 0);
    let handle = WangValue {
        kind: WangValueKind::Handle as i32,
        u: token,
        ..Default::default()
    };
    let yes = WangValue {
        kind: WangValueKind::Bool as i32,
        i: -1,
        ..Default::default()
    };
    let label = WangValue {
        kind: WangValueKind::Str as i32,
        s: b"A\0B".as_ptr().cast(),
        s_len: 3,
        ..Default::default()
    };
    let valid = [signed(-128), yes, label];
    for args in [
        vec![],
        vec![signed(1), yes],
        vec![signed(1), yes, label, signed(5)],
        vec![unsigned(1), yes, label],
        vec![signed(1), signed(1), label],
        vec![signed(1), yes, WangValue::default()],
        vec![signed(1), yes, handle],
        vec![signed(128), yes, label],
    ] {
        engine.call("mark", &args, WangStatus::Invalid);
        assert_eq!(wang_embed_result_handle(engine.0), token);
    }
    assert_eq!(engine.call("seen", &[], WangStatus::Ok).i, 0);
    assert_eq!(engine.call("first", &[handle], WangStatus::Ok).i, 73);
    for item in [signed(8), unsigned(3), yes, label, handle] {
        assert_eq!(engine.call("dynamic", &[item], WangStatus::Ok).i, 17);
    }
    assert_eq!(engine.call("truth", &[yes], WangStatus::Ok).i, 1);
    assert_eq!(engine.call("mark", &valid, WangStatus::Ok).i, 1);
    assert_eq!(
        wang_embed_value_release(engine.0, token),
        WangStatus::Ok.as_i32()
    );
    engine.call("first", &[handle], WangStatus::StaleHandle);
}

#[test]
fn concrete_class_arguments_require_current_nominal_identity_before_effects() {
    let engine = Engine::load(r#"
        class Actor { hp: int64; }
        class DisplayModel { hp: int64; }
        var writes: int64 = 0;
        fn actor() -> Actor { return new Actor { hp: 42 }; }
        fn display() -> DisplayModel { return new DisplayModel { hp: 9 }; }
        fn step(input: Actor) -> int64 { writes += 1; return input.hp; }
        fn seen() -> int64 { return writes; }
    "#);
    assert_eq!(engine.call("actor", &[], WangStatus::Ok).kind, WangValueKind::Obj as i32);
    let actor = wang_embed_result_handle(engine.0);
    assert_eq!(engine.call("display", &[], WangStatus::Ok).kind, WangValueKind::Obj as i32);
    let display = wang_embed_result_handle(engine.0);
    assert!(actor != 0 && display != 0 && actor != display);
    let handle = |u| WangValue { kind: WangValueKind::Handle as i32, u, ..Default::default() };
    for wrong in [handle(display), signed(42)] {
        // Engine::call checks that the failure leaves the output sentinel intact.
        engine.call("step", &[wrong], WangStatus::Invalid);
        assert_eq!(wang_embed_result_handle(engine.0), display);
    }
    assert_eq!(engine.call("seen", &[], WangStatus::Ok).i, 0);
    assert_eq!(engine.call("step", &[handle(actor)], WangStatus::Ok).i, 42);
    assert_eq!(engine.call("seen", &[], WangStatus::Ok).i, 1);
    for owned in [actor, display] {
        assert_eq!(wang_embed_value_release(engine.0, owned), WangStatus::Ok.as_i32());
    }
}

#[test]
fn integer_channels_accept_declared_boundaries_and_refuse_overflow() {
    let mut source = String::new();
    for ty in [
        "int8", "int16", "int32", "int64", "int", "rune", "uint8", "uint16", "uint32", "uint64",
        "uint", "byte",
    ] {
        source.push_str(&format!("fn keep_{ty}(v:{ty}) -> {ty} {{ return v; }}\n"));
    }
    let engine = Engine::load(&source);
    for (ty, low, high) in [
        ("int8", i8::MIN as i64, i8::MAX as i64),
        ("int16", i16::MIN as i64, i16::MAX as i64),
        ("int32", i32::MIN as i64, i32::MAX as i64),
        ("rune", i32::MIN as i64, i32::MAX as i64),
        ("int64", i64::MIN, i64::MAX),
        ("int", i64::MIN, i64::MAX),
    ] {
        let name = format!("keep_{ty}");
        for n in [low, high] {
            let result = engine.call(&name, &[signed(n)], WangStatus::Ok);
            assert_eq!(result.kind, WangValueKind::Int as i32);
            assert_eq!(result.i, n);
        }
        for n in [low.checked_sub(1), high.checked_add(1)]
            .into_iter()
            .flatten()
        {
            engine.call(&name, &[signed(n)], WangStatus::Invalid);
        }
        engine.call(&name, &[unsigned(1)], WangStatus::Invalid);
    }
    for (ty, high) in [
        ("uint8", u8::MAX as u64),
        ("byte", u8::MAX as u64),
        ("uint16", u16::MAX as u64),
        ("uint32", u32::MAX as u64),
        ("uint64", u64::MAX),
        ("uint", u64::MAX),
    ] {
        let name = format!("keep_{ty}");
        for n in [0, high] {
            let result = engine.call(&name, &[unsigned(n)], WangStatus::Ok);
            assert_eq!(result.kind, WangValueKind::UInt as i32);
            assert_eq!(result.u, n);
        }
        if let Some(n) = high.checked_add(1) {
            engine.call(&name, &[unsigned(n)], WangStatus::Invalid);
        }
        engine.call(&name, &[signed(1)], WangStatus::Invalid);
    }
}

#[test]
fn float32_rounds_once_and_rejects_only_finite_overflow() {
    let engine = Engine::load(
        r#"
        fn narrow(v:float32) -> float32 { return v; }
        fn wide(v:float64) -> float64 { return v; }
    "#,
    );
    for n in [
        0.0,
        -0.0,
        0.1,
        16_777_217.0,
        f32::MAX as f64,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ] {
        let result = engine.call("narrow", &[float(n)], WangStatus::Ok);
        assert_eq!(result.kind, WangValueKind::Float as i32);
        if n.is_nan() {
            assert!(result.f.is_nan());
        } else {
            assert_eq!(result.f.to_bits(), f64::from(n as f32).to_bits());
        }
    }
    for n in [f64::MAX, f64::MIN] {
        engine.call("narrow", &[float(n)], WangStatus::Invalid);
        assert_eq!(engine.call("wide", &[float(n)], WangStatus::Ok).f, n);
    }
    engine.call("narrow", &[signed(1)], WangStatus::Invalid);
}

extern "C" fn observe(
    user: *mut c_void,
    _args: *const WangValue,
    _count: usize,
    out: *mut WangValue,
) -> i32 {
    if user.is_null() || out.is_null() {
        return WangStatus::Invalid.as_i32();
    }
    // SAFETY: the test keeps this Cell live until engine shutdown. The
    // synchronous host supplies a writable output and never invokes us in parallel.
    unsafe {
        let visits = &*user.cast::<Cell<usize>>();
        visits.set(visits.get() + 1);
        *out = signed(42);
    }
    WangStatus::Ok.as_i32()
}

#[test]
fn invalid_extern_arguments_fail_before_the_callback() {
    let visits = Cell::new(0usize);
    let engine = Engine::load("extern fn observe(v:int16) -> int64; fn main() {}");
    let user = ptr::from_ref(&visits).cast_mut().cast();
    assert_eq!(
        wang_embed_register_host_fn(engine.0, b"observe".as_ptr().cast(), 7, Some(observe), user),
        WangStatus::Ok.as_i32()
    );
    engine.call("observe", &[], WangStatus::Invalid);
    engine.call("observe", &[float(1.0)], WangStatus::Invalid);
    engine.call("observe", &[signed(32768)], WangStatus::Invalid);
    assert_eq!(visits.get(), 0);
    assert_eq!(
        engine.call("observe", &[signed(32767)], WangStatus::Ok).i,
        42
    );
    assert_eq!(visits.get(), 1);
}

#[test]
fn missing_call_result_slot_does_not_dispatch_or_replace_the_last_handle() {
    let visits = Cell::new(0usize);
    let engine = Engine::load(r#"
        var calls: int64 = 0;
        extern fn observe(v:int16) -> int64;
        fn saved() -> [int64] { return [73]; }
        fn seen() -> int64 { return calls; }
        fn publish() -> [int64] {
            calls += 1;
            let mark = observe(3);
            return [mark];
        }
    "#);
    let raw = engine.0;
    let user = ptr::from_ref(&visits).cast_mut().cast();
    assert_eq!(
        wang_embed_register_host_fn(raw, b"observe".as_ptr().cast(), 7, Some(observe), user),
        WangStatus::Ok.as_i32()
    );
    assert_eq!(engine.call("saved", &[], WangStatus::Ok).kind, WangValueKind::Array as i32);
    let saved = wang_embed_result_handle(raw);
    assert_ne!(saved, 0);
    let publish = b"publish";
    assert_eq!(
        wang_embed_call(
            raw, ptr::null(), 0, publish.as_ptr().cast(), publish.len(),
            ptr::null(), 0, ptr::null_mut(),
        ),
        WangStatus::Null.as_i32()
    );
    let wrong_arg = signed(7);
    assert_eq!(
        wang_embed_call(
            raw, ptr::null(), 0, publish.as_ptr().cast(), publish.len(),
            &wrong_arg, 1, ptr::null_mut(),
        ),
        WangStatus::Invalid.as_i32()
    );
    assert_eq!(visits.get(), 0);
    assert_eq!(wang_embed_result_handle(raw), saved);
    assert_eq!(engine.call("seen", &[], WangStatus::Ok).i, 0);

    assert_eq!(engine.call("publish", &[], WangStatus::Ok).kind, WangValueKind::Array as i32);
    let fresh = wang_embed_result_handle(raw);
    assert_ne!(fresh, 0);
    assert_ne!(fresh, saved);
    assert_eq!(visits.get(), 1);
    assert_eq!(engine.call("seen", &[], WangStatus::Ok).i, 1);
    for (handle, expected) in [(saved, 73), (fresh, 42)] {
        let mut value = WangValue::default();
        assert_eq!(wang_embed_value_get_index(raw, handle, 0, &mut value), 0);
        assert_eq!((value.kind, value.i), (WangValueKind::Int as i32, expected));
        assert_eq!(wang_embed_value_release(raw, handle), 0);
    }
}
