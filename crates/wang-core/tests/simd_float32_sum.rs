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
fn f32_sum_has_one_checked_vector_operand_and_scalar_f32_result() {
    let project = check(r#"
        fn source(v: float32x4) -> float32x4 { return v; }
        fn total(v: float32x4) -> float32 { return Simd.SumFloat32(source(v)); }
    "#).unwrap();
    let body = project.functions["m0::total"].body.as_ref().unwrap();
    let [Stmt::Return { value: Some(expr), .. }] = body.stmts.as_slice() else {
        panic!("expected one checked return");
    };
    let res = &project.resolutions[expr.id as usize];
    let op = SimdOp::SumFloat32;
    assert!(matches!(res, Res::Simd { op: actual } if *actual == op));
    let call = Call::lower(expr, res).unwrap();
    assert!(matches!(call.target, CallTarget::Simd(actual) if actual == op));
    assert_eq!(op.name(), "Simd.SumFloat32");
    assert_eq!(op.opcode(), "simd.sum_f32");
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

#[test]
fn f32_sum_refuses_wrong_type_arity_and_nonordinary_context_statically() {
    for (source, code, text) in [
        ("fn f(v: float32x4) { Simd.SumFloat32(v, v); }", None, "expects 1 argument"),
        ("fn f(v: int32x4) { Simd.SumFloat32(v); }", Some("E_SIMD_F32_SUM_TYPE"), "float32x4 operand, found int32x4"),
        ("fn f(v: int64) { Simd.SumFloat32(v); }", Some("E_SIMD_F32_SUM_TYPE"), "float32x4 operand, found int64"),
        ("fn f(v: any) { Simd.SumFloat32(v); }", Some("E_SIMD_F32_SUM_TYPE"), "float32x4 operand, found any"),
        ("fn f<T>(v: T) { Simd.SumFloat32(v); }", Some("E_SIMD_F32_SUM_TYPE"), "requires a concrete float32x4 operand"),
        ("async fn f() { Simd.SumFloat32(Simd.Float32x4(0, 0, 0, 0)); }", Some("E_SIMD_F32_SUM_SCOPE"), "ordinary synchronous"),
        ("@NoAlloc fn f(v: float32x4) -> float32 { return Simd.SumFloat32(v); } fn main() {}", Some("E_EFFECT_UNPROVEN"), "unverified builtin"),
    ] {
        let errors = check(source).expect_err("statically refused, never executed");
        assert!(errors.iter().any(|d| {
            code.is_none_or(|expected| d.code.as_deref() == Some(expected)) && d.message.contains(text)
        }), "{source}\n{errors:?}");
    }
}

#[test]
fn f32_sum_uses_existing_simd_module_authority() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut manifest = Manifest::synthetic("float32-sum-policy", "main.wang");
    manifest.modules.allow = vec!["Simd".into()];
    manifest.modules.deny = vec!["Simd".into()];
    let project = Project {
        root: root.clone(), entry: root.join("main.wang"), manifest, single_file: true,
    };
    let source = "fn f(v: float32x4) -> float32 { return Simd.SumFloat32(v); } fn main() {}";
    let errors = build_script(&project, None, source.into(), ScriptInput::None)
        .err().expect("module denial still applies");
    assert!(errors.iter().any(|d| d.code.as_deref() == Some("E_MODULE_DENIED")), "{errors:?}");
}

fn vm_total(lanes: [f32; 4]) -> Value {
    let project = check(
        "fn total(v: float32x4) -> float32 { return Simd.SumFloat32(v); } fn main() {}",
    )
    .unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    vm.run_function(0, "total", vec![Value::Float32x4(Float32x4(lanes))])
        .expect("checked reduction runs on the VM")
}

#[test]
fn vm_reduces_four_lanes_in_fixed_left_to_right_order() {
    // 1 + 2 + 3 + 4 = 10, exact in binary32.
    match vm_total([1.0, 2.0, 3.0, 4.0]) {
        Value::Float(total) => assert_eq!(total, 10.0),
        other => panic!("expected scalar f32 result, got {other:?}"),
    }
    // 1.5 + 2.5 + 3.5 + 4.5 = 12.
    match vm_total([1.5, 2.5, 3.5, 4.5]) {
        Value::Float(total) => assert_eq!(total, 12.0),
        other => panic!("expected scalar f32 result, got {other:?}"),
    }
}

#[test]
fn vm_preserves_signed_zero_and_nan_propagation() {
    // Two +0 and two -0 lanes sum to positive zero under round-to-nearest.
    match vm_total([0.0, -0.0, 0.0, -0.0]) {
        Value::Float(total) => {
            assert_eq!(total, 0.0);
            assert!(!total.is_sign_negative(), "mixed signed zero must round to +0");
        }
        other => panic!("expected scalar f32 result, got {other:?}"),
    }
    // A NaN lane propagates; the result is NaN. Payload bits are not canonicalized.
    let nan = vm_total([1.0, f32::NAN, 2.0, 3.0]);
    match nan {
        Value::Float(total) => assert!(total.is_nan(), "NaN lane must propagate to NaN"),
        other => panic!("expected scalar f32 result, got {other:?}"),
    }
}

#[test]
fn vm_matches_explicit_f32_chain_for_order_sensitive_lanes() {
    let lanes = [0.1f32, 0.2, 0.3, 0.4];
    let expected = ((lanes[0] + lanes[1]) + lanes[2]) + lanes[3];
    match vm_total(lanes) {
        Value::Float(total) => {
            let total: f32 = total as f32;
            assert_eq!(total.to_bits(), expected.to_bits());
        }
        other => panic!("expected scalar f32 result, got {other:?}"),
    }
}
