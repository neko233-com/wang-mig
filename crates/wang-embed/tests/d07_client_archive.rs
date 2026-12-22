//! Tiny baseline for subsequent protected client-bundle integration.
//! These are ordinary unsigned WBC app images, not protection or trust evidence.

mod support;

use std::ptr;

use support::{corrupt_digest, wbc_executable, wbc_single};
use wang_embed::{
    wang_embed_call, wang_embed_hot_reload, wang_embed_init, wang_embed_load_bytecode,
    wang_embed_result_handle, wang_embed_shutdown, wang_embed_value_get_index,
    wang_embed_value_release, WangConfig, WangEngine, WangStatus, WangValue, WangValueKind,
};

const CLIENT: &str = include_str!("../../../tests/fixtures/d07-client/Main.wang");
const LOGIC_A: &str = include_str!("../../../tests/fixtures/d07-client/LogicA.wang");
const LOGIC_B: &str = include_str!("../../../tests/fixtures/d07-client/LogicB.wang");
const SOURCE_LIMIT: usize = 4 * 1024;
const ARCHIVE_LIMIT: usize = 64 * 1024;
const TOTAL_ARTIFACT_LIMIT: usize = 8 * 1024 * 1024;

fn app_archive(logic: &str) -> Vec<u8> {
    let archive = wbc_executable(
        ".",
        "d07-client",
        "main.wang",
        &[("main.wang", CLIENT), ("logic.wang", logic)],
    );
    assert!(!archive.is_empty() && archive.len() <= ARCHIVE_LIMIT);
    archive
}

struct Client(*mut WangEngine);

impl Client {
    fn new() -> Self {
        let config = WangConfig::default();
        let mut raw = ptr::null_mut();
        // SAFETY: the version, struct sizes and pointers are exactly those of
        // this fixture's current public Embed C ABI.
        let status = unsafe {
            wang_embed_init(&config, &mut raw)
        };
        assert_eq!(status, WangStatus::Ok.as_i32());
        assert!(!raw.is_null());
        Self(raw)
    }

    fn call(&self, module: &str, function: &str, out: &mut WangValue) -> i32 {
        wang_embed_call(
            self.0,
            if module.is_empty() { ptr::null() } else { module.as_ptr().cast() },
            module.len(),
            function.as_ptr().cast(),
            function.len(),
            ptr::null(),
            0,
            out,
        )
    }

    fn read(&self, module: &str, function: &str) -> i64 {
        let mut result = WangValue::default();
        assert_eq!(self.call(module, function, &mut result), WangStatus::Ok.as_i32());
        assert_eq!(result.kind, WangValueKind::Int as i32);
        result.i
    }

    fn message(&self) -> &str {
        // This engine is exclusively held and no call is active.
        unsafe { (&*self.0).last_message() }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

#[test]
fn authored_app_archive_hot_replaces_one_module_without_losing_client_state() {
    let source_bytes = CLIENT.len() + LOGIC_A.len() + LOGIC_B.len();
    assert!(source_bytes <= SOURCE_LIMIT);
    let a = app_archive(LOGIC_A);
    let b = app_archive(LOGIC_B);
    assert_ne!(a, b);
    // Only the trailing digest changes: this is a structural refusal, not an
    // authentication, package-signature or anti-tamper test.
    let rejected = corrupt_digest(b.clone());
    assert!(source_bytes + a.len() + b.len() + rejected.len() <= TOTAL_ARTIFACT_LIMIT);

    let client = Client::new();
    assert_eq!(wang_embed_load_bytecode(client.0, a.as_ptr(), a.len()), WangStatus::Ok.as_i32());
    assert_eq!(client.read("logic.wang", "inspect"), 40);
    assert_eq!(client.read("", "main"), 42, "cold A enters the shared client root");

    assert_eq!(wang_embed_hot_reload(client.0, b.as_ptr(), b.len()), WangStatus::Ok.as_i32());
    assert_eq!(client.read("logic.wang", "inspect"), 42, "B does not reseed from 900");
    assert_eq!(client.read("", "frame"), 47, "root now runs B's increment against A's state");

    let mut sentinel = WangValue { kind: WangValueKind::Int as i32, i: 919, ..WangValue::default() };
    assert_eq!(client.call("logic.wang", "missing", &mut sentinel), WangStatus::NoFunction.as_i32());
    assert_eq!((sentinel.kind, sentinel.i), (WangValueKind::Int as i32, 919));
    assert_eq!(
        client.call("other.wang", "inspect", &mut sentinel),
        WangStatus::NoFunction.as_i32(),
        "a wrong module name must not fall back to another module's export"
    );
    assert_eq!((sentinel.kind, sentinel.i), (WangValueKind::Int as i32, 919));
    assert_eq!(client.call("logic", "inspect", &mut sentinel), WangStatus::Ok.as_i32());
    assert_eq!(sentinel.i, 47, "module lookup accepts the .wang extension form");
    assert_eq!(client.read("logic.wang", "inspect"), 47);

    assert_eq!(
        wang_embed_hot_reload(client.0, rejected.as_ptr(), rejected.len()),
        WangStatus::Runtime.as_i32(),
    );
    assert!(client.message().contains("DigestMismatch"), "{}", client.message());
    assert_eq!(client.read("logic.wang", "inspect"), 47);
    assert_eq!(client.read("", "frame"), 52, "refusal retains both B's code and state");
}

#[test]
fn ordinary_app_hot_replay_keeps_incumbent_state_and_handle_generation() {
    let first = wbc_single(
        r#"
        var cold: int32 = 10;
        hot var saved: int32 = 40;
        pub fn next() -> int32 { cold += 1; saved += 1; return cold * 100 + saved; }
        pub fn snapshot() -> [int32] { return [saved]; }
        fn main() {}
    "#,
    );
    let rejected = wbc_single(
        "fn bad() -> int32 { Assert(false); return 0; }\nlet candidate: int32 = bad();\nfn main() {}",
    );
    assert!(first.len() <= ARCHIVE_LIMIT);
    let client = Client::new();
    let load = |bytes: &[u8]| wang_embed_load_bytecode(client.0, bytes.as_ptr(), bytes.len());
    let hot = |bytes: &[u8]| wang_embed_hot_reload(client.0, bytes.as_ptr(), bytes.len());
    assert_eq!(load(&first), WangStatus::Ok.as_i32());
    assert_eq!(client.read("", "next"), 1141);
    let mut out = WangValue::default();
    assert_eq!(client.call("", "snapshot", &mut out), WangStatus::Ok.as_i32());
    let token = wang_embed_result_handle(client.0);
    assert_ne!(token, 0);

    for _ in 0..2 {
        assert_eq!(hot(&rejected), WangStatus::Runtime.as_i32());
        assert!(client.message().contains("assertion failed"), "{}", client.message());
        assert_eq!(hot(&first), WangStatus::Ok.as_i32());
        assert_eq!(wang_embed_result_handle(client.0), token);
    }
    assert_eq!(client.read("", "next"), 1242);

    let mut saved = WangValue::default();
    assert_eq!(wang_embed_value_get_index(client.0, token, 0, &mut saved), WangStatus::Ok.as_i32());
    assert_eq!((saved.kind, saved.i), (WangValueKind::Int as i32, 41));
    assert_eq!(wang_embed_value_release(client.0, token), WangStatus::Ok.as_i32());
}
