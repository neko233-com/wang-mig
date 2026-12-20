//! Hosted structural checks for the fixed-order scalar-lane `float32x4`
//! reduction.
//!
//! The checked IR has no dedicated horizontal reduce opcode; the AOT path
//! extracts each lane in fixed lane order and chains scalar f64 adds on the
//! promoted lanes. These tests run on any host and prove the reduction leaf
//! stays in registers: no runtime call, no heap/byte-buffer slot, no lane
//! reinsertion. They do not claim a packed x64 reduction kernel was emitted
//! off Windows.

use super::*;
use cranelift_codegen::ir::{Function, Opcode};

fn lower(compiler: &mut AotCompiler<'_>, name: &str) -> Function {
    let key = format!("m{}::{name}", compiler.program.entry);
    let f = compiler.program.functions[&key].clone();
    let (id, sig) = compiler.funcs[&key].clone();
    let mut body = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
    let mut context = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut body, &mut context);
    compiler.compile_function_body(&mut builder, &mut FnState::new(), &f, None).unwrap();
    builder.seal_all_blocks();
    builder.finalize(compiler.module.target_config());
    body
}

fn opcodes(body: &Function) -> Vec<Opcode> {
    body
        .layout
        .blocks()
        .flat_map(|block| body.layout.block_insts(block))
        .map(|inst| body.dfg.insts[inst].opcode())
        .collect()
}

#[test]
fn fixed_order_lane_reduction_extracts_each_lane_and_chains_scalar_fadd_without_calls() {
    let build = crate::tests::in_memory_build(
        r#"
fn reduce_add(v: float32x4) -> float32 {
    return Simd.LaneFloat32(v, 0) + Simd.LaneFloat32(v, 1)
        + Simd.LaneFloat32(v, 2) + Simd.LaneFloat32(v, 3);
}
fn reduce_mul(a: float32x4, b: float32x4) -> float32 {
    let product = Simd.MulFloat32(a, b);
    return Simd.LaneFloat32(product, 0) + Simd.LaneFloat32(product, 1)
        + Simd.LaneFloat32(product, 2) + Simd.LaneFloat32(product, 3);
}
fn main() {
    let a = Simd.Float32x4(1.0, 2.0, 3.0, 4.0);
    let b = Simd.Float32x4(5.0, 6.0, 7.0, 8.0);
    Io.Println(reduce_add(a));
    Io.Println(reduce_mul(a, b));
}
"#,
    );
    let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();

    for (name, packed_mul) in [("reduce_add", false), ("reduce_mul", true)] {
        let body = lower(&mut compiler, name);
        let ops = opcodes(&body);
        // One extract per lane, then a three-add fixed-order chain. The AOT
        // carrier rounds each promoted lane through f32/f64 coercion, so
        // promote/demote counts are intentionally not pinned exactly.
        assert_eq!(
            ops.iter().filter(|&&op| op == Opcode::Extractlane).count(),
            4,
            "{name}: {ops:?}"
        );
        assert!(
            ops.iter().filter(|&&op| op == Opcode::Fpromote).count() >= 4,
            "{name}: {ops:?}"
        );
        assert_eq!(
            ops.iter().filter(|&&op| op == Opcode::Fadd).count(),
            3,
            "{name}: {ops:?}"
        );
        assert_eq!(
            ops.iter().filter(|&&op| op == Opcode::Fmul).count(),
            usize::from(packed_mul),
            "{name}: {ops:?}"
        );
        for forbidden in [
            Opcode::Call,
            Opcode::CallIndirect,
            Opcode::Load,
            Opcode::Store,
            Opcode::Insertlane,
        ] {
            assert!(
                !ops.contains(&forbidden),
                "{name}: {forbidden:?} leaked into reduction leaf: {ops:?}"
            );
        }
        assert_eq!(body.signature.returns.len(), 1);
        assert_eq!(body.signature.returns[0].value_type, types::F64);
    }

    let (object, _, _, _) = compiler.compile().unwrap();
    assert!(!object.is_empty());
}
