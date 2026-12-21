#![cfg(target_os = "windows")]

use std::path::PathBuf;
use std::ptr;

use wang_core::{driver, wanglib};
use wang_embed::{
    wang_embed_call, wang_embed_hot_reload, wang_embed_init, wang_embed_load_bytecode,
    wang_embed_shutdown, wang_embed_value_len, wang_embed_value_new_list, wang_embed_value_release,
    WangConfig, WangEngine, WangStatus, WangValue, WangValueKind,
};

struct Engine(*mut WangEngine);

impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

impl Engine {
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
            WangStatus::Ok.as_i32()
        );
        out
    }

    fn next(&self) -> i64 {
        let out = self.call("next");
        assert_eq!(out.kind, WangValueKind::Int as i32);
        out.i
    }

    fn grants(&self) -> Vec<u8> {
        let out = self.call("grants");
        assert_eq!(out.kind, WangValueKind::Str as i32);
        assert!(!out.s.is_null() && out.s_len > 0);
        // Copy the sized, engine-owned string before the next call.
        unsafe { std::slice::from_raw_parts(out.s.cast::<u8>(), out.s_len).to_vec() }
    }
}

fn archive(source: &str) -> Vec<u8> {
    let checked =
        driver::build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let build = driver::Build::from_checked(checked, PathBuf::from("."), "main", "0.1.0");
    wanglib::encode_for(&build, "app").unwrap()
}

#[test]
fn embedded_candidate_cannot_touch_shared_file_state_until_commit() {
    let engine = Engine(wang_embed_engine(&WangConfig::default()));
    assert!(!engine.0.is_null());
    let source = r#"
hot var counter: int = 10;
fn next() -> int { counter += 1; return counter; }
fn grants() -> string { return Json.Stringify(Json.Get(Sys.FsCaps(), "value")); }
"#;
    let first = archive(source);
    assert_eq!(
        wang_embed_load_bytecode(engine.0, first.as_ptr(), first.len()),
        WangStatus::Ok.as_i32()
    );
    assert_eq!(engine.next(), 11);
    let mut handle = 0;
    assert_eq!(wang_embed_value_new_list(engine.0, &mut handle), WangStatus::Ok.as_i32());

    // A query still enters the lazy shared registry. Rejection must not
    // depend on whether the committed application has already used it.
    let staged = archive(
        r#"
hot var counter: int = 900;
let startup = Sys.FsCaps();
fn next() -> int { return -1; }
"#,
    );
    let mut permissions = Vec::new();
    for expected in [12, 13] {
        assert_eq!(
            wang_embed_hot_reload(engine.0, staged.as_ptr(), staged.len()),
            WangStatus::Runtime.as_i32()
        );
        // The owning engine is still live, idle and confined to this thread.
        let message = unsafe { &*engine.0 }.last_message();
        assert!(message.contains("E_HOT_RELOAD_UNCOMMITTED_IO"), "{message}");
        assert!(message.contains("Sys.FsCaps") && message.contains("startup"));
        let mut len = usize::MAX;
        assert_eq!(wang_embed_value_len(engine.0, handle, &mut len), WangStatus::Ok.as_i32());
        assert_eq!(len, 0);
        assert_eq!(engine.next(), expected);
        let current = engine.grants();
        if permissions.is_empty() {
            permissions = current;
        } else {
            assert_eq!(current, permissions);
        }
    }

    let updated = archive(&source.replace("counter += 1", "counter += 2"));
    assert_eq!(
        wang_embed_hot_reload(engine.0, updated.as_ptr(), updated.len()),
        WangStatus::Ok.as_i32()
    );
    assert_eq!(engine.next(), 15);
    assert_eq!(engine.grants(), permissions);
    assert_eq!(wang_embed_value_release(engine.0, handle), WangStatus::Ok.as_i32());
}
