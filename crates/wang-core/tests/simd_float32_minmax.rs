use std::{path::PathBuf, sync::Arc};

use wang_core::{
    ast::Stmt,
    checker::Res,
    driver::{build_script, build_sources},
    ir::{Call, CallTarget, SimdEffect, SimdOp},
    manifest::{Manifest, Project},
    parser::ScriptInput,
    types::{FloatTy, Type},
    value::Float32x4,
    BufferHost, CheckedProject, Diagnostic, Value, Vm,
};

fn check(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

#[test]
fn f32_extreme_has_one_checked_vector_operand_and_scalar_f32_result() {
    for (op, name, opcode) in [
        (SimdOp::MinFloat32, "Simd.MinFloat32", "simd.min_f32"),
        (SimdOp::MaxFloat32, "Simd.MaxFloat32", "simd.max_f32"),
    ] {
        let project = check(&format!(
            r#"
        fn source(v: float32x4) -> float32x4 {{ return v; }}
        fn extreme(v: float32x4) -> float32 {{ return {name}(source(v)); }}
        "#
        ))
        .unwrap();
        let body = project.functions["m0::extreme"].body.as_ref().unwrap();
        let [Stmt::Return { value: Some(expr), .. }] = body.stmts.as_slice() else {
            panic!("expected one checked return");
        };
        let res = &project.resolutions[expr.id as usize];
        assert!(matches!(res, Res::Simd { op: actual } if *actual == op));
        let call = Call::lower(expr, res).unwrap();
        assert!(matches!(call.target, CallTarget::Simd(actual) if actual == op));
        assert_eq!(op.name(), name);
        assert_eq!(op.opcode(), opcode);
        assert_eq!(
            op.signature(),
            (&[Type::Float32x4][..], Type::Float(FloatTy::F32))
        );
        assert_eq!(op.effect(), SimdEffect::Value);
        assert!(op.memory().is_none());
        assert_eq!(project.types[expr.id as usize], Type::Float(FloatTy::F32));
        let [operand] = call.arguments() else { panic!("one eager source operand"); };
        assert_eq!(project.types[operand.id as usize], Type::Float32x4);
        assert!(matches!(project.resolutions[operand.id as usize], Res::Fn { .. }));
        assert_eq!(call.operands().map(|value| value.id).collect::<Vec<_>>(), [operand.id]);
    }
}

#[test]
fn f32_extreme_refuses_wrong_type_arity_and_nonordinary_context_statically() {
    for op in ["Simd.MinFloat32", "Simd.MaxFloat32"] {
        for (source, code, text) in [
            (format!("fn f(v: float32x4) {{ {op}(v, v); }}"), None, "expects 1 argument"),
            (format!("fn f(v: int32x4) {{ {op}(v); }}"), Some("E_SIMD_F32_MINMAX_TYPE"), "float32x4 operand, found int32x4"),
            (format!("fn f(v: int64) {{ {op}(v); }}"), Some("E_SIMD_F32_MINMAX_TYPE"), "float32x4 operand, found int64"),
            (format!("fn f(v: any) {{ {op}(v); }}"), Some("E_SIMD_F32_MINMAX_TYPE"), "float32x4 operand, found any"),
            (format!("fn f<T>(v: T) {{ {op}(v); }}"), Some("E_SIMD_F32_MINMAX_TYPE"), "requires a concrete float32x4 operand"),
            (format!("async fn f() {{ {op}(Simd.Float32x4(0, 0, 0, 0)); }}"), Some("E_SIMD_F32_MINMAX_SCOPE"), "ordinary synchronous"),
            (format!("@NoAlloc fn f(v: float32x4) -> float32 {{ return {op}(v); }} fn main() {{}}"), Some("E_EFFECT_UNPROVEN"), "unverified builtin"),
        ] {
            let errors = check(&source).expect_err("statically refused, never executed");
            assert!(errors.iter().any(|d| {
                code.is_none_or(|expected| d.code.as_deref() == Some(expected)) && d.message.contains(text)
            }), "{source}\n{errors:?}");
        }
    }
}

#[test]
fn f32_extreme_uses_existing_simd_module_authority() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut manifest = Manifest::synthetic("float32-extreme-policy", "main.wang");
    manifest.modules.allow = vec!["Simd".into()];
    manifest.modules.deny = vec!["Simd".into()];
    let project = Project {
        root: root.clone(), entry: root.join("main.wang"), manifest, single_file: true,
    };
    for op in ["Simd.MinFloat32", "Simd.MaxFloat32"] {
        let source = format!("fn f(v: float32x4) -> float32 {{ return {op}(v); }} fn main() {{}}");
        let errors = build_script(&project, None, source.into(), ScriptInput::None)
            .err()
            .expect("module denial still applies");
        assert!(errors.iter().any(|d| d.code.as_deref() == Some("E_MODULE_DENIED")), "{errors:?}");
    }
}

fn vm_extreme(lanes: [f32; 4], op: &str) -> Value {
    let project = check(&format!(
        "fn extreme(v: float32x4) -> float32 {{ return {op}(v); }} fn main() {{}}"
    ))
    .unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    vm.run_function(0, "extreme", vec![Value::Float32x4(Float32x4(lanes))])
        .expect("checked reduction runs on the VM")
}

#[test]
fn vm_selects_minimum_and_maximum_in_fixed_lane_order() {
    let lanes = [3.0f32, -1.5, 2.25, -4.0];
    match vm_extreme(lanes, "Simd.MinFloat32") {
        Value::Float(total) => assert_eq!(total, -4.0),
        other => panic!("expected scalar f32 result, got {other:?}"),
    }
    match vm_extreme(lanes, "Simd.MaxFloat32") {
        Value::Float(total) => assert_eq!(total, 3.0),
        other => panic!("expected scalar f32 result, got {other:?}"),
    }
}

#[test]
fn vm_respects_signed_zero_and_nan_propagation() {
    // Mixed +0/-0 lanes: min keeps -0, max keeps +0.
    let zeros = [0.0, -0.0, 0.0, -0.0];
    match vm_extreme(zeros, "Simd.MinFloat32") {
        Value::Float(total) => {
            assert_eq!(total, 0.0);
            assert!(total.is_sign_negative(), "min over mixed signed zeros must keep -0");
        }
        other => panic!("expected scalar f32 result, got {other:?}"),
    }
    match vm_extreme(zeros, "Simd.MaxFloat32") {
        Value::Float(total) => {
            assert_eq!(total, 0.0);
            assert!(!total.is_sign_negative(), "max over mixed signed zeros must keep +0");
        }
        other => panic!("expected scalar f32 result, got {other:?}"),
    }
    // A NaN lane propagates; the result is NaN. Payload bits are not preserved.
    let nan = vm_extreme([1.0, f32::NAN, 2.0, 3.0], "Simd.MinFloat32");
    match nan {
        Value::Float(total) => assert!(total.is_nan(), "NaN lane must propagate to NaN"),
        other => panic!("expected scalar f32 result, got {other:?}"),
    }
    let nan = vm_extreme([1.0, f32::NAN, 2.0, 3.0], "Simd.MaxFloat32");
    match nan {
        Value::Float(total) => assert!(total.is_nan(), "NaN lane must propagate to NaN"),
        other => panic!("expected scalar f32 result, got {other:?}"),
    }
}

#[test]
fn vm_matches_explicit_f32_chain_for_order_sensitive_lanes() {
    for op in ["Simd.MinFloat32", "Simd.MaxFloat32"] {
        let lanes = [0.1f32, -0.25, 0.3, -0.125];
        let expected = if op == "Simd.MinFloat32" {
            lanes[0].min(lanes[1]).min(lanes[2]).min(lanes[3])
        } else {
            lanes[0].max(lanes[1]).max(lanes[2]).max(lanes[3])
        };
        match vm_extreme(lanes, op) {
            Value::Float(total) => {
                let total: f32 = total as f32;
                assert_eq!(total.to_bits(), expected.to_bits());
            }
            other => panic!("expected scalar f32 result, got {other:?}"),
        }
    }
}
