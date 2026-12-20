//! Cross-platform embed-layer reload identity and rollback evidence.
//!
//! The VM-level pairing and transaction tests live in `wang-core`. These
//! cases drive the same preserving load through the Rust wrapper of the
//! embedding ABI, so the Linux host exercises archive decode, preflight
//! and commit through the embedded runtime rather than a raw `Vm`.

use std::path::PathBuf;

use wang_embed::abi::{WangStatus, WangValue, WangValueKind};
use wang_embed::host::EmbedHost;
use wang_embed::WangEngine;

fn engine() -> Box<WangEngine> {
    WangEngine::new(EmbedHost::new(false), None, std::ptr::null_mut())
}

const A: &str = r#"
hot var n: int64 = 1;
pub fn Tick() -> int64 { n += 1; return n; }
"#;

const B: &str = r#"
hot var n: int64 = 100;
pub fn Tick() -> int64 { n += 5; return n; }
"#;

fn entry(order: &str) -> String {
    format!(
        "{order}\nfn a_tick() -> int64 {{ return a.Tick(); }}\n\
         fn b_tick() -> int64 {{ return b.Tick(); }}\nfn main() {{}}\n"
    )
}

fn archive(order: &str, a: &str, b: &str) -> Vec<u8> {
    let program = wang_core::driver::build_sources(
        "main.wang",
        &[
            ("main.wang".to_string(), entry(order)),
            ("a.wang".to_string(), a.to_string()),
            ("b.wang".to_string(), b.to_string()),
        ],
    )
    .expect("fixture must compile");
    let build =
        wang_core::driver::Build::from_checked(program, PathBuf::from("."), "identity", "0.1.0");
    wang_core::wanglib::encode_for(&build, "server").expect("encode fixture archive")
}

fn tick(e: &mut WangEngine, func: &str) -> i64 {
    let mut out = WangValue::default();
    assert_eq!(e.call(None, func, &[], &mut out), WangStatus::Ok, "{func}");
    assert_eq!(out.kind, WangValueKind::Int as i32, "{func}");
    out.i
}

#[test]
fn swapped_import_order_keeps_hot_state_with_its_original_owner() {
    let v1 = archive(r#"import "a.wang" as a; import "b.wang" as b;"#, A, B);
    let v2 = archive(r#"import "b.wang" as b; import "a.wang" as a;"#, A, B);

    let mut e = engine();
    assert_eq!(e.load_archive(&v1), WangStatus::Ok);
    assert_eq!((tick(&mut e, "a_tick"), tick(&mut e, "b_tick")), (2, 105));

    // Module numbers may swap between generations. The retained hot slot
    // follows its original package-relative file, not the new module index
    // or the import alias order.
    assert_eq!(e.hot_reload(&v2), WangStatus::Ok);
    assert_eq!((tick(&mut e, "a_tick"), tick(&mut e, "b_tick")), (3, 110));
}

#[test]
fn incompatible_reload_rejects_and_leaves_old_module_serving() {
    let v1 = archive(r#"import "a.wang" as a; import "b.wang" as b;"#, A, B);
    let bad_a = "hot var n: string = \"x\";\npub fn Tick() -> int64 { return 0; }\n";
    let bad = archive(r#"import "a.wang" as a; import "b.wang" as b;"#, bad_a, B);

    let mut e = engine();
    assert_eq!(e.load_archive(&v1), WangStatus::Ok);
    assert_eq!((tick(&mut e, "a_tick"), tick(&mut e, "b_tick")), (2, 105));

    // The type-conflict candidate is rejected before initialization. The
    // installed generation and its retained hot values keep serving; the
    // rejected generation publishes neither globals nor functions.
    assert_eq!(e.hot_reload(&bad), WangStatus::Runtime);
    assert_eq!((tick(&mut e, "a_tick"), tick(&mut e, "b_tick")), (3, 110));
}
