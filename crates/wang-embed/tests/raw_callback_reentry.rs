//! Same-thread defensive ABI guards. No worker, file, archive, or raw invalid pointer.
use std::{cell::Cell, ffi::c_void, ptr};
use wang_embed::*;

const SCHEMA: &str = "game.frame";
const SOURCE: &str = r#"
    @WangRecord(id = "game.frame", version = 1)
    class Data { @WangField(id = 1) score: int32; }
    extern fn probe(n: int) -> int;
    hot var ticks: int = 10;
    fn invoke() -> int { ticks += 1; return probe(ticks); }
    fn current() -> int { return ticks; }
"#;

fn scalar(i: i64) -> WangValue {
    WangValue {
        kind: WangValueKind::Int as i32,
        i,
        ..Default::default()
    }
}

struct Probe {
    own: Cell<*mut WangEngine>,
    peer: *mut WangEngine,
    token: Cell<u64>,
    called: Cell<usize>,
    reported: Cell<usize>,
    denied: Cell<bool>,
}

extern "C" fn diagnose(user: *mut c_void, _: *const WangError) {
    let state = unsafe { &*user.cast::<Probe>() };
    state.reported.set(state.reported.get() + 1);
}

extern "C" fn probe(
    user: *mut c_void,
    args: *const WangValue,
    argc: usize,
    out: *mut WangValue,
) -> i32 {
    let state = unsafe { &*user.cast::<Probe>() };
    if argc != 1 || args.is_null() || out.is_null() {
        return WangStatus::Invalid.as_i32();
    }
    state.called.set(state.called.get() + 1);
    let own = state.own.get();
    let mut output = scalar(-71);
    let mut len = 99usize;
    let blocked = WangStatus::Blocking.as_i32();
    let nested = wang_embed_call(
        own,
        ptr::null(),
        0,
        b"current".as_ptr().cast(),
        7,
        ptr::null(),
        0,
        &mut output,
    );
    let read = wang_embed_value_len(own, state.token.get(), &mut len);
    let consume = wang_embed_value_release(own, state.token.get());
    let unbind = wang_embed_register_host_fn(own, b"probe".as_ptr().cast(), 5, None, user);
    let writer_active =
        wang_embed_record_preflight(own, state.peer, SCHEMA.as_ptr().cast(), SCHEMA.len());
    let reader_active =
        wang_embed_record_preflight(state.peer, own, SCHEMA.as_ptr().cast(), SCHEMA.len());
    wang_embed_shutdown(own); // void guard must keep the current frame alive.
    state.denied.set(
        [nested, read, consume, unbind, writer_active, reader_active]
            .into_iter()
            .all(|s| s == blocked)
            && output.kind == WangValueKind::Int as i32
            && output.i == -71
            && len == 99,
    );
    unsafe { *out = scalar((*args).i + 20) };
    WangStatus::Ok.as_i32()
}

struct Engine(*mut WangEngine);
impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

fn call(engine: &Engine, name: &str) -> i64 {
    let mut out = scalar(-71);
    assert_eq!(
        wang_embed_call(
            engine.0,
            ptr::null(),
            0,
            name.as_ptr().cast(),
            name.len(),
            ptr::null(),
            0,
            &mut out,
        ),
        WangStatus::Ok.as_i32()
    );
    assert_eq!(out.kind, WangValueKind::Int as i32);
    out.i
}

#[test]
fn public_c_callback_cannot_reborrow_or_shutdown_its_live_engine() {
    let peer_config = WangConfig::default();
    let peer = Engine(wang_embed_engine(&peer_config));
    assert!(!peer.0.is_null());

    let state = Box::new(Probe {
        own: Cell::new(ptr::null_mut()),
        peer: peer.0,
        token: Cell::new(0),
        called: Cell::new(0),
        reported: Cell::new(0),
        denied: Cell::new(false),
    });
    let user = ptr::from_ref(&*state).cast_mut().cast();
    let config = WangConfig {
        error_cb: Some(diagnose),
        error_user: user,
        ..Default::default()
    };
    let engine = Engine(wang_embed_engine(&config));
    assert!(!engine.0.is_null());
    state.own.set(engine.0);
    for raw in [engine.0, peer.0] {
        assert_eq!(
            wang_embed_eval(raw, SOURCE.as_ptr().cast(), SOURCE.len(), ptr::null_mut()),
            0
        );
    }
    // A single idle identity is valid for record preflight. It isn't a
    // second mutable borrow, and must not be treated as reentry.
    assert_eq!(
        wang_embed_record_preflight(engine.0, engine.0, SCHEMA.as_ptr().cast(), SCHEMA.len()),
        0
    );
    assert_eq!(
        wang_embed_register_host_fn(engine.0, b"probe".as_ptr().cast(), 5, Some(probe), user),
        0
    );
    let mut token = 0;
    assert_eq!(wang_embed_value_new_list(engine.0, &mut token), 0);
    assert_ne!(token, 0);
    assert_eq!(wang_embed_value_push(engine.0, token, &scalar(43)), 0);
    state.token.set(token);

    assert_eq!(call(&engine, "invoke"), 31);
    assert!(state.denied.get());
    assert_eq!(state.called.get(), 1);
    assert_eq!(state.reported.get(), 0);
    assert_eq!(call(&engine, "current"), 11);
    assert_eq!(call(&peer, "current"), 10); // the pair refusal did not reserve the peer permanently.
    assert_eq!(
        wang_embed_record_preflight(engine.0, peer.0, SCHEMA.as_ptr().cast(), SCHEMA.len()),
        0
    );
    let mut value = scalar(-71);
    assert_eq!(
        wang_embed_value_get_index(engine.0, token, 0, &mut value),
        0
    );
    assert_eq!(value.i, 43);
    assert_eq!(wang_embed_value_release(engine.0, token), 0);
}
