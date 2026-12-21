//! Real ABI2 archive bytes through the checked C Embed interface.
use std::ptr;

use wang_core::{driver::build_sources, wanglib, Build};
use wang_embed::*;

const LIVE: &str = r#"
    var count: int64 = 41;
    fn next() -> int64 { count += 1; return count; }
    fn snapshot() -> [int64] { return [count]; }
"#;

struct Engine(*mut WangEngine);

impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

impl Engine {
    fn checked() -> Self {
        let mut out = ptr::null_mut();
        assert_eq!(
            unsafe {
                wang_embed_init(&WangConfig::default(), &mut out)
            },
            WangStatus::Ok.as_i32(),
        );
        assert!(!out.is_null());
        Self(out)
    }

    fn call(&self, name: &str) -> WangValue {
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
            "{name}: {}",
            self.message(),
        );
        out
    }

    fn message(&self) -> &str {
        // This engine is exclusively held and no call is active.
        unsafe { (&*self.0).last_message() }
    }
}

fn header(target: &str, entry: &str, files: &str, links: &str) -> Vec<u8> {
    let mut archive = b"WANGLIB\x01".to_vec();
    // All strings passed as raw JSON below are fixed literals in this fixture.
    archive.extend(
        format!(
            r#"{{"format":"wanglib/1","abi":2,"target":"{target}","entry":"{entry}","name":"entry-admission","version":"1","files":{files},"links":{links}}}"#,
        )
        .as_bytes(),
    );
    archive
}

#[test]
fn abi2_embed_never_substitutes_an_embedded_package_for_a_missing_entry() {
    assert_eq!(wanglib::ABI_VERSION, 2);
    let project = build_sources("main.wang", &[("main.wang".into(), LIVE.into())]).unwrap();
    let build = Build::from_checked(project, ".".into(), "live", "1");
    let live = wanglib::encode_for(&build, "server").unwrap();

    let engine = Engine::checked();
    assert_eq!(
        wang_embed_load_bytecode(engine.0, live.as_ptr(), live.len()),
        WangStatus::Ok.as_i32(),
        "{}",
        engine.message(),
    );
    assert_eq!(engine.call("next").i, 42);
    assert_eq!(engine.call("snapshot").kind, WangValueKind::Array as i32);
    let held = wang_embed_result_handle(engine.0);
    assert_ne!(held, 0);

    // minstd remains a legal embedded import, but is not this archive's
    // supplied entry. Use the existing normalization at entry admission.
    let other = r#"[{"name":"other.wang","source":"fn next() -> int64 { return 999; }"}]"#;
    let missing = header("server", "./minstd", other, "[]");
    let unknown_target = header("not-a-target", "./minstd", other, "[]");
    let routes: [extern "C" fn(*mut WangEngine, *const u8, usize) -> i32; 2] =
        [wang_embed_load_bytecode, wang_embed_hot_reload];
    for apply in routes {
        assert_eq!(
            apply(engine.0, missing.as_ptr(), missing.len()),
            WangStatus::Compile.as_i32()
        );
        assert!(
            engine
                .message()
                .contains("bundle is missing entry `minstd`"),
            "{}",
            engine.message()
        );
        assert_eq!(wang_embed_result_handle(engine.0), held);

        assert_eq!(
            apply(engine.0, unknown_target.as_ptr(), unknown_target.len()),
            WangStatus::Compile.as_i32()
        );
        assert!(
            engine
                .message()
                .contains("unsupported `.wanglib` target `not-a-target`"),
            "{}",
            engine.message()
        );
        assert!(
            !engine.message().contains("missing entry"),
            "{}",
            engine.message()
        );
        assert_eq!(wang_embed_result_handle(engine.0), held);
    }

    let mut saved = WangValue::default();
    assert_eq!(
        wang_embed_value_get_index(engine.0, held, 0, &mut saved),
        WangStatus::Ok.as_i32()
    );
    assert_eq!((saved.kind, saved.i), (WangValueKind::Int as i32, 42));
    assert_eq!(engine.call("next").i, 43);
    assert_eq!(
        wang_embed_value_release(engine.0, held),
        WangStatus::Ok.as_i32()
    );

    // Ordinary bare embedded imports still work without a linked file.
    // A normalized entry name still selects the supplied module.
    let fallback = header(
        "server",
        "./consumer.wang",
        r#"[{"name":"consumer.wang","source":"import minstd as rng; fn next() -> int64 { return rng.step(1); }"}]"#,
        "[]",
    );
    assert_eq!(
        wang_embed_load_bytecode(engine.0, fallback.as_ptr(), fallback.len()),
        WangStatus::Ok.as_i32(),
        "{}",
        engine.message(),
    );
    assert_eq!(engine.call("next").i, 48271);

    let linked = header(
        "server",
        "consumer.wang",
        r#"[{"name":"consumer.wang","source":"import demo_dep as collaborator; fn next() -> int64 { return collaborator.answer(); }"},{"name":"dep.wang","source":"pub fn answer() -> int64 { return 77; }"}]"#,
        r#"[{"from":"consumer.wang","package":"demo_dep","to":"dep.wang"}]"#,
    );
    assert_eq!(
        wang_embed_hot_reload(engine.0, linked.as_ptr(), linked.len()),
        WangStatus::Ok.as_i32(),
        "{}",
        engine.message(),
    );
    assert_eq!(engine.call("next").i, 77);
}
