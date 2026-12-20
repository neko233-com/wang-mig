use std::collections::BTreeSet;
use wang_core::{
    checker::Res,
    driver::{build_script, build_sources},
    flow,
    ir::{SimdEffect, SimdOp},
    manifest::{Manifest, ModulePolicy, Project},
    parser::ScriptInput,
    wanglib, BufferHost, Build, Diagnostic, Vm,
};

fn script(source: &str, allow: &[&str]) -> Result<Build, Vec<Diagnostic>> {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut manifest = Manifest::synthetic("ir", "main.wang");
    manifest.modules.allow = allow.iter().map(|name| name.to_string()).collect();
    let project = Project {
        entry: root.join("main.wang"),
        root,
        manifest,
        single_file: true,
    };
    build_script(&project, None, source.into(), ScriptInput::None).map(|(build, _)| build)
}

#[test]
fn all_simd_calls_have_typed_instructions_and_direct_cfg_opcodes() {
    let source = r#"
        fn main() {
            let raw = Bytes.New(17);
            let v = Simd.Int32x4(1, 2, 3, 4);
            let plus = Simd.Add(v, v);
            let minus = Simd.Sub(plus, v);
            let product = Simd.Mul(minus, v);
            Simd.Store(raw, 1, product);
            let saved = Simd.Load(raw, 1);
            let lane = Simd.Lane(saved, 3);
            let size = Simd.SizeOf(v);
            let alignment = Simd.AlignOf(v);
            AssertEq(lane, 16);
            AssertEq(size, alignment);
        }
    "#;
    let p = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let main = &p.functions[&p.main_key().unwrap()];
    let graph = flow::lower(&p, main.body.as_ref().unwrap());
    let mut ops = Vec::new();
    for input in graph.blocks.iter().flat_map(|block| &block.inputs) {
        let i = input.expression as usize;
        if let Res::Simd { op } = &p.resolutions[i] {
            assert_eq!(input.opcode, Some(op.opcode()));
            assert_eq!(p.types[i], op.signature().1);
            ops.push(*op);
        } else {
            assert!(input.opcode.is_none());
        }
    }
    assert_eq!(ops.len(), 9);
    for op in [
        SimdOp::Int32x4, SimdOp::Add, SimdOp::Sub, SimdOp::Mul, SimdOp::Lane(3),
        SimdOp::SizeOf, SimdOp::AlignOf, SimdOp::Load, SimdOp::Store,
    ] {
        assert!(ops.contains(&op), "missing {op:?}");
    }
    assert!(!p.resolutions.iter().any(|r| matches!(r, Res::Builtin { name } if name.starts_with("Simd."))));
    let mut vm = Vm::new(BufferHost::new());
    vm.load(p, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
}

#[test]
fn immediate_and_layout_queries_evaluate_dynamic_operands_once_in_order() {
    let source = r#"
        var trace: int32 = 0;
        fn mark(n: int32) -> int32x4 {
            trace = trace * 10 + n;
            return Simd.Int32x4(1, 2, 3, n);
        }
        fn main() {
            let lane = Simd.Lane(Simd.Add(mark(1), mark(2)), 3);
            let size = Simd.SizeOf(mark(3));
            let align = Simd.AlignOf(mark(4));
            AssertEq(trace, 1234);
            AssertEq(lane, 3);
            AssertEq(size, align);
        }
    "#;
    let p = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(p, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
}

#[test]
fn shadowed_namespace_does_not_grant_or_require_an_intrinsic_capability() {
    let p = build_sources("main.wang", &[
        ("main.wang".into(), r#"import "local.wang" as Simd; fn main() { Simd.Add(7, 8); }"#.into()),
        ("local.wang".into(), "pub fn Add(x: int32, y: int32) -> int32 { return x + y; }".into()),
    ]).unwrap();
    assert!(!p.resolutions.iter().any(|r| matches!(r, Res::Simd { .. })));
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&BTreeSet::new()));
    vm.load(p, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
}

#[test]
fn typed_intrinsics_preserve_check_vm_and_archive_permissions() {
    let source = "fn main() { let v = Simd.Int32x4(1, 2, 3, 4); }";
    let denied = script(source, &["Io"]).err().unwrap();
    assert_eq!(denied[0].code.as_deref(), Some("E_MODULE_DENIED"));
    let build = script(source, &["Simd"]).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&BTreeSet::new()));
    let errors = vm.load(build.program.clone(), false).unwrap_err();
    assert_eq!(errors[0].code.as_deref(), Some("E_MODULE_DENIED"));

    let bytes = wanglib::encode_for(&build, "android").unwrap();
    let pkg = wanglib::open_bytes_for(&bytes, "android").unwrap();
    assert_eq!(pkg.required, ["Simd"]);
    let policy = ModulePolicy { deny: vec!["Simd".into()], ..Default::default() };
    assert!(pkg.check_capabilities(Some(&policy), None).is_err());
    let magic = b"WANGLIB\x01";
    let mut header: wanglib::LibHeader = serde_json::from_slice(&bytes[magic.len()..]).unwrap();
    assert_eq!(header.required, ["Simd"]);
    header.required.clear();
    header.policy.deny.push("Simd".into());
    let mut edited = magic.to_vec();
    edited.extend(serde_json::to_vec(&header).unwrap());
    let error = wanglib::open_bytes(&edited).err().unwrap();
    assert!(error.contains("module Simd not allowed"), "{error}");

    let native = script(
        "fn main() { let v = Simd.Int32x4(1, 2, 3, 4); Ptr.Null(); }",
        &["Simd", "NativePointer"],
    ).unwrap();
    assert!(wanglib::encode_for(&native, "ios").unwrap_err().contains("E_MOBILE_NATIVE"));
}

#[test]
fn only_value_operations_are_eligible_for_verified_contracts() {
    assert_eq!(SimdOp::Load.effect(), SimdEffect::ReadBytes);
    assert_eq!(SimdOp::Store.effect(), SimdEffect::WriteBytes);
    assert_eq!(SimdOp::Add.effect(), SimdEffect::Value);
    let valid = r#"
        @Pure @NoAlloc @NoPanic
        fn first(v: int32x4) -> int32 { return Simd.Lane(Simd.Add(v, v), 0); }
        fn main() {}
    "#;
    build_sources("main.wang", &[("main.wang".into(), valid.into())]).unwrap();
    let invalid = "@Pure fn read(b: bytes) -> int32x4 { return Simd.Load(b, 0); } fn main() {}";
    let errors = build_sources("main.wang", &[("main.wang".into(), invalid.into())]).unwrap_err();
    assert_eq!(errors[0].code.as_deref(), Some("E_EFFECT_UNPROVEN"));
}
