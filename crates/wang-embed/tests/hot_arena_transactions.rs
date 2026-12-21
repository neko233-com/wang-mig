#![cfg(target_os = "windows")]

use std::path::PathBuf;
use std::ptr;

use wang_core::{driver, wanglib};
use wang_embed::{
    wang_embed_call, wang_embed_hot_reload, wang_embed_init, wang_embed_load_bytecode,
    wang_embed_shutdown, WangConfig, WangEngine, WangStatus, WangValue, WangValueKind,
};

struct Engine(*mut WangEngine);

impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

impl Engine {
    fn int(&self, name: &str) -> i64 {
        let mut out = WangValue::default();
        assert_eq!(
            wang_embed_call(
                self.0,
                ptr::null(),
                0,
                name.as_ptr().cast(),
                name.len(),
                ptr::null(),
                0,
                &mut out,
            ),
            WangStatus::Ok.as_i32(),
            "{name}",
        );
        assert_eq!(out.kind, WangValueKind::Int as i32, "{name}");
        out.i
    }
}

const COMMON: &str = r#"
hot var frame = Arena.Begin();
hot var saved: arenaref<int64> = frame.Alloc(41);

fn count() -> int64 { return frame.Len(); }
fn saved_value() -> int64 { return saved.Get(); }
fn push() -> int64 {
    let slot: arenaref<int64> = frame.Alloc(42);
    return slot.Get();
}
"#;

fn archive(extra: &str) -> Vec<u8> {
    let source = format!("{COMMON}\n{extra}");
    let checked = driver::build_sources("main.wang", &[("main.wang".into(), source)]).unwrap();
    let build = driver::Build::from_checked(checked, PathBuf::from("."), "main", "0.1.0");
    assert_eq!(wanglib::ABI_VERSION, 2);
    wanglib::encode_for(&build, "app").unwrap()
}

#[test]
fn embedded_abi2_hot_init_uses_fresh_arena_and_preserves_live_frame() {
    let engine = Engine(wang_embed_engine(&WangConfig::default()));
    assert!(!engine.0.is_null());

    let initial = archive("fn version() -> int64 { return 1; }");
    assert_eq!(
        wang_embed_load_bytecode(engine.0, initial.as_ptr(), initial.len()),
        WangStatus::Ok.as_i32()
    );
    assert_eq!((engine.int("version"), engine.int("count"), engine.int("saved_value")), (1, 1, 41));
    assert_eq!(engine.int("push"), 42);
    assert_eq!(engine.int("count"), 2);

    let offer = archive(r#"
fn fresh() -> int64 {
    let local = Arena.Begin();
    let slot: arenaref<int64> = local.Alloc(50);
    let value = slot.Get();
    local.End();
    return value + 1;
}
let staging_count: int64 = frame.Len();
let fresh_result: int64 = fresh();
fn version() -> int64 { return 2; }
fn observed() -> int64 { return staging_count; }
fn prepared() -> int64 { return fresh_result; }
"#);
    assert_eq!(
        wang_embed_hot_reload(engine.0, offer.as_ptr(), offer.len()),
        WangStatus::Ok.as_i32()
    );
    assert_eq!((engine.int("version"), engine.int("observed"), engine.int("prepared")), (2, 2, 51));
    assert_eq!((engine.int("count"), engine.int("saved_value")), (2, 41));
    assert_eq!(engine.int("push"), 42);
    assert_eq!((engine.int("count"), engine.int("saved_value")), (3, 41));
}
