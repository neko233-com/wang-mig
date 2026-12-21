#![cfg(target_os = "windows")]

use std::ffi::c_char;
use std::path::PathBuf;
use std::ptr;

use wang_core::driver::{self, Build};
use wang_core::wanglib;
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

fn archive(target: &str, source: &str) -> Vec<u8> {
    let checked =
        driver::build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let build = Build::from_checked(checked, PathBuf::from("."), "main", "0.1.0");
    wanglib::encode_for(&build, target).unwrap()
}

fn next(engine: &Engine) -> i64 {
    let mut value = WangValue::default();
    let name = b"next";
    assert_eq!(
        wang_embed_call(
            engine.0,
            ptr::null(),
            0,
            name.as_ptr().cast::<c_char>(),
            name.len(),
            ptr::null(),
            0,
            &mut value,
        ),
        WangStatus::Ok.as_i32()
    );
    assert_eq!(value.kind, WangValueKind::Int as i32);
    value.i
}

#[test]
fn archive_target_desktop_embed_cold_and_hot_keep_the_general_vm_policy() {
    let engine = Engine(wang_embed_engine(&WangConfig::default()));
    assert!(!engine.0.is_null());
    let v1 = "hot var counter: int64 = 10; fn next() -> int64 { counter += 1; return counter; }";
    let v2 = "hot var counter: int64 = 900; fn next() -> int64 { counter += 2; return counter; }";
    for tag in ["app", "server", "android", "ios"] {
        let image = archive(tag, v1);
        assert_eq!(
            wang_embed_load_bytecode(engine.0, image.as_ptr(), image.len()),
            WangStatus::Ok.as_i32(),
            "{tag}",
        );
        assert_eq!(next(&engine), 11, "ordinary cold reset: {tag}");
    }
    let image = archive("android", v2);
    assert_eq!(
        wang_embed_hot_reload(engine.0, image.as_ptr(), image.len()),
        WangStatus::Ok.as_i32()
    );
    assert_eq!(next(&engine), 13, "checked v2 code retains v1 state");

    let bad = String::from_utf8(image.clone()).unwrap();
    assert!(bad.contains("\"target\":\"android\""));
    let bad = bad.replace("\"target\":\"android\"", "\"target\":\"windows\"");
    assert_eq!(
        wang_embed_hot_reload(engine.0, bad.as_ptr(), bad.len()),
        WangStatus::Compile.as_i32()
    );
    assert_eq!(
        wang_embed_load_bytecode(engine.0, bad.as_ptr(), bad.len()),
        WangStatus::Compile.as_i32()
    );
    assert_eq!(next(&engine), 15, "both rejections retain the live v2 VM");
}
