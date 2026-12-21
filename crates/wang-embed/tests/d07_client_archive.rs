//! Tiny baseline for subsequent protected client-bundle integration.
//! These are ordinary unsigned app archives, not protection or trust evidence.
//! The independent C consumer's grouped opt-in is documented in
//! fixtures/ordinary_app_rollback.md; this Cargo test does not run it.

use std::{path::PathBuf, ptr};

use wang_core::{driver::build_sources, wanglib, Build};
use wang_embed::{
    wang_embed_call, wang_embed_hot_reload, wang_embed_init, wang_embed_load_bytecode,
    wang_embed_eval, wang_embed_result_handle, wang_embed_shutdown, wang_embed_value_get_index,
    wang_embed_value_release, WangConfig, WangEngine, WangStatus, WangValue, WangValueKind,
};

const CLIENT: &str = include_str!("../../../tests/fixtures/d07-client/Main.wang");
const LOGIC_A: &str = include_str!("../../../tests/fixtures/d07-client/LogicA.wang");
const LOGIC_B: &str = include_str!("../../../tests/fixtures/d07-client/LogicB.wang");
const SOURCE_LIMIT: usize = 4 * 1024;
const ARCHIVE_LIMIT: usize = 64 * 1024;
const TOTAL_ARTIFACT_LIMIT: usize = 8 * 1024 * 1024;

fn app_archive(logic: &str) -> Vec<u8> {
    let program = build_sources(
        "main.wang",
        &[
            ("main.wang".into(), CLIENT.into()),
            ("logic.wang".into(), logic.into()),
        ],
    )
    .expect("the authored client and exact relative import must check");
    let build = Build::from_checked(program, PathBuf::from("."), "d07-client", "1.0.0");
    let archive = wanglib::encode_for(&build, "app").expect("ordinary app archive");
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
    // Only an unsupported target tag changes: this is a structural refusal,
    // not an authentication, package-signature or anti-tamper test.
    let b_text = std::str::from_utf8(&b).expect("ordinary app envelope is UTF-8");
    assert_eq!(b_text.matches(r#""target":"app""#).count(), 1);
    let wrong_target = b_text.replacen(r#""target":"app""#, r#""target":"bad""#, 1);
    assert!(source_bytes + a.len() + b.len() + wrong_target.len() <= TOTAL_ARTIFACT_LIMIT);

    let client = Client::new();
    assert_eq!(wang_embed_load_bytecode(client.0, a.as_ptr(), a.len()), WangStatus::Ok.as_i32());
    assert_eq!(client.read("logic.wang", "inspect"), 40);
    assert_eq!(client.read("", "main"), 42, "cold A enters the shared client root");

    assert_eq!(wang_embed_hot_reload(client.0, b.as_ptr(), b.len()), WangStatus::Ok.as_i32());
    assert_eq!(client.read("logic.wang", "inspect"), 42, "B does not reseed from 900");
    assert_eq!(client.read("", "frame"), 47, "root now runs B's increment against A's state");

    let mut sentinel = WangValue { kind: WangValueKind::Int as i32, i: 919, ..WangValue::default() };
    assert_eq!(client.call("wrong/logic.wang", "advance", &mut sentinel), WangStatus::NoFunction.as_i32());
    assert_eq!((sentinel.kind, sentinel.i), (WangValueKind::Int as i32, 919));
    assert_eq!(client.read("logic.wang", "inspect"), 47);

    assert_eq!(
        wang_embed_hot_reload(client.0, wrong_target.as_ptr(), wrong_target.len()),
        WangStatus::Compile.as_i32(),
    );
    assert_eq!(client.read("logic.wang", "inspect"), 47);
    assert_eq!(client.read("", "frame"), 52, "refusal retains both B's code and state");
}

#[test]
fn ordinary_app_hot_replay_keeps_incumbent_state_and_handle_generation() {
    fn app(source: &str, name: &str) -> Vec<u8> {
        let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
        let build = Build::from_checked(project, PathBuf::from("."), name, "1");
        let bytes = wanglib::encode_for(&build, "app").unwrap();
        assert!(bytes.len() <= ARCHIVE_LIMIT);
        bytes
    }

    let first = app(r#"
        var cold: int32 = 10;
        hot var saved: int32 = 40;
        fn next() -> int32 { cold += 1; saved += 1; return cold * 100 + saved; }
        fn snapshot() -> [int32] { return [saved]; }
        fn read_snapshot(items: [int32]) -> int32 { return items[0]; }
    "#, "ordinary-replay");
    let rejected = app(
        "fn bad() -> int32 { Assert(false); return 0; } let candidate: int32 = bad();",
        "ordinary-reject",
    );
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
        assert_eq!(hot(&first), WangStatus::Ok.as_i32());
        assert_eq!(wang_embed_result_handle(client.0), token);
    }
    let arg = WangValue { kind: WangValueKind::Handle as i32, u: token, ..WangValue::default() };
    let read_snapshot = b"read_snapshot";
    assert_eq!(wang_embed_call(
        client.0, ptr::null(), 0, read_snapshot.as_ptr().cast(), read_snapshot.len(), &arg, 1, &mut out,
    ), WangStatus::Ok.as_i32());
    assert_eq!(out.i, 41);
    assert_eq!(client.read("", "next"), 1242);

    // Explicit cold load still resets the same archive. The old token
    // remains caller-owned and readable until released.
    assert_eq!(load(&first), WangStatus::Ok.as_i32());
    assert_eq!(client.read("", "next"), 1141);
    assert_eq!(wang_embed_value_get_index(client.0, token, 0, &mut out), WangStatus::Ok.as_i32());
    assert_eq!(out.i, 41);
    assert_eq!(wang_embed_value_release(client.0, token), WangStatus::Ok.as_i32());

    // A source install is a different incumbent. A replay of previously
    // accepted archive bytes must actually replace it, not hit a stale stamp.
    let source = "fn next() -> int32 { return 999; }";
    assert_eq!(wang_embed_eval(client.0, source.as_ptr().cast(), source.len(), ptr::null_mut()),
        WangStatus::Ok.as_i32());
    assert_eq!(client.read("", "next"), 999);
    assert_eq!(hot(&first), WangStatus::Ok.as_i32());
    assert_eq!(client.read("", "next"), 1141);
}
