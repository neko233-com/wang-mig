use std::{ffi::c_char, ptr::null};

use wang_core::{driver::{build_sources, Build}, wanglib};
use wang_embed::{
    wang_embed_call, wang_embed_engine, wang_embed_load_bytecode, wang_embed_shutdown,
    WangConfig, WangEngine, WangStatus, WangValue, WangValueKind,
};

const MOTION: &str = include_str!("../../../tests/fixtures/b05-source-payload-call/motion.wang");
const PHYSICS: &str = include_str!("../../../tests/fixtures/b05-source-payload-call/physics.wang");

struct Engine(*mut WangEngine);
impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

fn call(engine: &Engine, module: &str, name: &str, args: &[WangValue], out: &mut WangValue) -> i32 {
    let (module_ptr, module_len) = if module.is_empty() {
        (null(), 0)
    } else {
        (module.as_ptr().cast::<c_char>(), module.len())
    };
    wang_embed_call(
        engine.0, module_ptr, module_len,
        name.as_ptr().cast::<c_char>(), name.len(),
        if args.is_empty() { null() } else { args.as_ptr() },
        args.len(), out,
    )
}

#[test]
fn actual_c_entrypoints_reject_source_public_named_carriers_before_effects() {
    let program = build_sources("main.wang", &[
        ("main.wang".into(), r#"
import "motion.wang" as m;
import "physics.wang" as physics;
fn Allowed() -> int32 { return physics.Score(physics.Seed(-7)); }
fn main() {}
"#.into()),
        ("motion.wang".into(), MOTION.into()),
        ("physics.wang".into(), PHYSICS.into()),
    ]).unwrap();
    let build = Build::from_checked(program, ".".into(), "source-payload-host", "0.1.0");
    let bytes = wanglib::encode_for(&build, "server").unwrap();
    let engine = Engine(wang_embed_engine(&WangConfig::default()));
    assert!(!engine.0.is_null());
    assert_eq!(wang_embed_load_bytecode(engine.0, bytes.as_ptr(), bytes.len()), WangStatus::Ok.as_i32());

    let int = |i| WangValue { kind: WangValueKind::Int as i32, i, ..Default::default() };
    let mut out = int(113);
    for (name, args) in [
        ("Seed", vec![int(-7)]),
        ("Score", vec![int(0)]),
        ("step", vec![int(0), int(7)]),
    ] {
        assert_eq!(call(&engine, "physics", name, &args, &mut out), WangStatus::UnsupportedValue.as_i32());
        assert_eq!(out.kind, WangValueKind::Int as i32);
        assert_eq!(out.i, 113);
    }
    assert_eq!(call(&engine, "physics", "Trace", &[], &mut out), WangStatus::Ok.as_i32());
    assert_eq!(out.i, 0);
    // A scalar host boundary can invoke ordinary checked Wang source, which
    // then executes the same source-public functions by their private carrier.
    assert_eq!(call(&engine, "", "Allowed", &[], &mut out), WangStatus::Ok.as_i32());
    assert_eq!(out.i, -7);
    assert_eq!(call(&engine, "physics", "Trace", &[], &mut out), WangStatus::Ok.as_i32());
    assert_eq!(out.i, 35);
}
