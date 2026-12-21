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
                self.0, ptr::null(), 0, name.as_ptr().cast(), name.len(), ptr::null(), 0, &mut out,
            ),
            WangStatus::Ok.as_i32(),
            "{name}",
        );
        assert_eq!(out.kind, WangValueKind::Int as i32, "{name}");
        out.i
    }
}

const LOCAL: &str = r#"
hot var predicate = baseline;
fn baseline(value: int32) -> bool { return value > 3; }
fn tuned(value: int32) -> bool { return value >= 2; }
pub fn choose() { predicate = tuned; }
pub fn count() -> int32 {
    let rows = [0, 1, 2, 3];
    return rows.Count(predicate);
}
"#;

const PEER: &str = r#"
hot var predicate = tuned;
fn tuned(value: int32) -> bool { return value >= 0; }
pub fn count() -> int32 {
    let rows = [0, 1, 2, 3];
    return rows.Count(predicate);
}
"#;

fn archive(reversed: bool) -> (Vec<u8>, [usize; 2]) {
    let imports = if reversed {
        r#"import "w79-fn-peer.wang" as peer; import "w79-fn-local.wang" as local;"#
    } else {
        r#"import "w79-fn-local.wang" as local; import "w79-fn-peer.wang" as peer;"#
    };
    let entry = format!("{imports}\n{}", r#"
fn choose() -> int32 { local.choose(); return local.count(); }
fn local_count() -> int32 { return local.count(); }
fn peer_count() -> int32 { return peer.count(); }
"#);
    let local = if reversed { LOCAL.replace("value >= 2", "value >= 1") } else { LOCAL.into() };
    let project = driver::build_sources(
        "w79-fn-main.wang",
        &[("w79-fn-main.wang".into(), entry), ("w79-fn-local.wang".into(), local), ("w79-fn-peer.wang".into(), PEER.into())],
    )
    .unwrap();
    let build = driver::Build::from_checked(project, PathBuf::from("."), "predicates", "0.1.0");
    assert_eq!(wanglib::ABI_VERSION, 2);
    let bytes = wanglib::encode_for(&build, "app").unwrap();

    // Assert actual reconstructed ABI2 ordinals, not just the writer's input order.
    let reopened = wanglib::open_bytes_for_consumer(&bytes, wanglib::ArchiveConsumer::Interpreter)
        .unwrap();
    let entry = &reopened.program.modules[reopened.program.entry];
    let ids = [entry.aliases["local"], entry.aliases["peer"]];
    let relative_to_entry = |name: &str| match reopened.entry.rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/{name}"),
        None => name.to_string(),
    };
    assert_eq!(reopened.program.modules[ids[0]].path, relative_to_entry("w79-fn-local.wang"));
    assert_eq!(reopened.program.modules[ids[1]].path, relative_to_entry("w79-fn-peer.wang"));
    (bytes, ids)
}

#[test]
fn abi2_hot_reload_preserves_selected_local_predicate_across_module_reorder() {
    let (first, old_ids) = archive(false);
    let (second, new_ids) = archive(true);
    assert_ne!(old_ids[0], old_ids[1]);
    assert_eq!(new_ids, [old_ids[1], old_ids[0]]);
    let engine = Engine(wang_embed_engine(&WangConfig::default()));
    assert!(!engine.0.is_null());
    assert_eq!(
        wang_embed_load_bytecode(engine.0, first.as_ptr(), first.len()),
        WangStatus::Ok.as_i32(),
    );
    assert_eq!((engine.int("local_count"), engine.int("peer_count")), (0, 4));
    assert_eq!(engine.int("choose"), 2);

    assert_eq!(
        wang_embed_hot_reload(engine.0, second.as_ptr(), second.len()),
        WangStatus::Ok.as_i32(),
    );
    // Do not choose again. Zero would be the new default, four the peer's
    // same-named function, and two the old body.
    assert_eq!((engine.int("local_count"), engine.int("peer_count")), (3, 4));
}
