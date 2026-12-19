//! Only valid new Wang values are constructed. No test looks up, alters or
//! relies upon the fields or numeric identifiers of a runtime resource.
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use wang_embed::{host::EmbedHost, *};

const UNSUPPORTED: i32 = WangStatus::UnsupportedValue as i32;
const OK: i32 = WangStatus::Ok as i32;

fn sentinel() -> WangValue {
    WangValue { kind: WangValueKind::Int as i32, i: 71, ..Default::default() }
}

fn unchanged(out: &WangValue) {
    assert_eq!(out.kind, WangValueKind::Int as i32);
    assert_eq!(out.i, 71);
}

fn eval(engine: &mut WangEngine, source: &str, out: &mut WangValue) -> i32 {
    wang_embed_eval(engine, source.as_ptr().cast(), source.len(), out)
}

fn load(source: &str) -> Box<WangEngine> {
    let mut engine = WangEngine::new(EmbedHost::new(false), None, ptr::null_mut());
    assert_eq!(eval(&mut engine, source, &mut sentinel()), OK, "{}", engine.last_message());
    engine
}

fn call(engine: &mut WangEngine, name: &str, out: &mut WangValue) -> i32 {
    wang_embed_call(engine, ptr::null(), 0, name.as_ptr().cast(), name.len(),
        ptr::null(), 0, out)
}

fn retained(engine: &mut WangEngine, name: &str, kind: WangValueKind) -> u64 {
    let mut out = sentinel();
    assert_eq!(call(engine, name, &mut out), OK, "{}", engine.last_message());
    assert_eq!(out.kind, kind as i32);
    let handle = engine.result_handle();
    assert_ne!(handle, 0);
    handle
}

#[test]
fn embed_resource_guard_typed_entries_precede_user_code_and_replacement() {
    let deadline = if cfg!(all(windows, target_arch = "x86_64", target_env = "msvc")) {
        "fn completion() -> Task { Io.Println(\"entered\"); return Task.AfterMs(0); }"
    } else {
        ""
    };
    let mut engine = load(&format!(r#"
        fn health() -> int {{ return 47; }}
        fn mailbox() -> Channel<int> {{
            Io.Println("entered");
            let q: Channel<int> = Channel.Create(1);
            q.Close();
            return q;
        }}
        {deadline}
        fn token() -> CancellationToken {{ Io.Println("entered"); return Cancel.Token(); }}
    "#));
    let mut out = sentinel();
    let names: &[&str] = if deadline.is_empty() {
        &["mailbox", "token"]
    } else {
        &["mailbox", "completion", "token"]
    };
    for name in names {
        assert_eq!(call(&mut engine, name, &mut out), UNSUPPORTED);
        unchanged(&out);
    }
    // Check a parameter through entry admission. Do not manufacture a resource
    // or pass an unrelated tag in place of an argument.
    let bad_entry = r#"fn main(q: Channel<int>) { Io.Println("entered"); }"#;
    assert_eq!(eval(&mut engine, bad_entry, &mut out), UNSUPPORTED, "{}", engine.last_message());
    unchanged(&out);
    assert_eq!(engine.values_live(), 0);
    assert_eq!(engine.host_out(), "");
    assert_eq!(call(&mut engine, "health", &mut out), OK);
    assert_eq!(out.i, 47);
}

#[test]
fn embed_resource_guard_opaque_class_and_list_keep_other_items_accessible() {
    let mut engine = load(r#"
        class Mail { label: int; child: any; }
        fn hidden() -> any {
            let q: Channel<int> = Channel.Create(1);
            q.Close();
            return q;
        }
        fn mail() -> Mail { return new Mail { label: 13, child: hidden() }; }
        fn batch() -> List<any> {
            let entries: List<any> = List.New();
            entries.Push(hidden());
            entries.Push(29);
            return entries;
        }
        fn document() -> json { return Json.Array(); }
    "#);
    let class = retained(&mut engine, "mail", WangValueKind::Obj);
    let list = retained(&mut engine, "batch", WangValueKind::Array);
    let json = retained(&mut engine, "document", WangValueKind::Obj);
    assert_eq!(engine.values_live(), 3);
    let e = engine.as_mut();
    let mut out = sentinel();
    assert_eq!(call(e, "hidden", &mut out), UNSUPPORTED);
    assert_eq!(e.result_handle(), json);
    assert_eq!(wang_embed_value_get_index(e, list, 0, &mut out), UNSUPPORTED);
    assert_eq!(wang_embed_value_get_key(e, class, b"child".as_ptr().cast(), 5, &mut out), UNSUPPORTED);
    unchanged(&out);

    // The destination token is independent live storage; refusal cannot
    // change it, the last successful result, the cursor or registry count.
    let mut slot = json;
    unsafe {
        assert_eq!(wang_embed_value_retain_index(e, list, 0, &mut slot), UNSUPPORTED);
        assert_eq!(wang_embed_value_retain_key(e, class, b"child".as_ptr().cast(), 5, &mut slot), UNSUPPORTED);
    }
    let mut cursor = 0;
    let mut key = sentinel();
    assert_eq!(wang_embed_value_next(e, list, &mut cursor, &mut key, &mut out), UNSUPPORTED);
    unchanged(&key);
    unchanged(&out);
    assert_eq!(cursor, 0);
    assert_eq!(slot, json);
    assert_eq!(e.result_handle(), json);
    assert_eq!(e.values_live(), 3);
    assert_eq!(wang_embed_value_get_index(e, list, 1, &mut out), OK);
    assert_eq!(out.i, 29);
    assert_eq!(wang_embed_value_get_key(e, class, b"label".as_ptr().cast(), 5, &mut out), OK);
    assert_eq!(out.i, 13);
    for handle in [class, list, json] {
        assert_eq!(wang_embed_value_release(e, handle), OK);
    }
    assert_eq!(e.values_live(), 0);
}

static CALLBACKS: AtomicUsize = AtomicUsize::new(0);

extern "C" fn counted(_: *mut c_void, _: *const WangValue, _: usize, _: *mut WangValue) -> i32 {
    CALLBACKS.fetch_add(1, Ordering::SeqCst);
    WangStatus::Runtime as i32
}

#[test]
fn embed_resource_guard_checks_callback_inputs_and_return_before_dispatch() {
    let mut engine = load(r#"
        extern fn consume(item: any);
        extern fn issue() -> CancellationToken;
        fn notify() { consume(Cancel.Token()); }
        fn request() { let token = issue(); }
    "#);
    let mut out = sentinel();
    for name in ["consume", "issue"] {
        engine.register_host_fn(name, Some(counted), ptr::null_mut());
    }
    for name in ["notify", "request"] {
        assert_eq!(call(&mut engine, name, &mut out), WangStatus::Runtime as i32);
        unchanged(&out);
        assert_eq!(CALLBACKS.load(Ordering::SeqCst), 0);
        assert_eq!(engine.values_live(), 0);
    }
}
