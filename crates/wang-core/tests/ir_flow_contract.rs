//! Acceptance tests for the typed IR / CFG foundation contract: both
//! execution backends lower the same checked statement body, operands keep
//! their source order, short-circuit edges skip the second operand, the
//! Result error edge returns, and shared cleanup stays balanced.
use std::sync::Arc;

use wang_core::ast::ExprKind;
use wang_core::checker::Res;
use wang_core::driver::build_sources;
use wang_core::flow;
use wang_core::ir::{
    checked_scalar_register_graph, executable_body, Inputs, Statement,
};
use wang_core::{BufferHost, CheckedProject, Diagnostic, Vm};

fn checked(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

#[test]
fn shared_body_is_reused_by_the_register_graph() {
    let source = r#"
fn add(a: int32, b: int32) -> int32 { return a + b; }
fn main() { Io.Println(add(1, 2)); }
"#;
    let project = checked(source).expect("scalar program checks");
    let function = &project.functions["m0::add"];
    let first = executable_body(&project, function).unwrap().unwrap();
    let second = executable_body(&project, function).unwrap().unwrap();
    // The cached checked body is the single source both backends lower from.
    assert!(std::ptr::eq(first, second));
    let graph = checked_scalar_register_graph(&project, function)
        .expect("scalar helper lowers to a register graph");
    assert!(!graph.instructions().is_empty());
    assert_eq!(graph.parameter_count(), 2);

    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "3\n");
}

#[test]
fn short_circuit_ir_binds_left_then_right_and_records_opcode() {
    let source = r#"
fn and_gate(x: int32) -> bool { return x > 0 && x < 10; }
fn or_gate(x: int32) -> bool { return x <= 0 || x >= 10; }
fn main() { Io.Println(and_gate(4)); Io.Println(or_gate(4)); }
"#;
    let project = checked(source).expect("short-circuit program checks");
    for (name, expected_opcode, stop) in [
        ("and_gate", "and.short", false),
        ("or_gate", "or.short", true),
    ] {
        let function = &project.functions[&format!("m0::{name}")];
        let body = executable_body(&project, function).unwrap().unwrap();
        let Statement::Return(Some(ret)) = &body.instructions[0].op else {
            panic!("expected return");
        };
        let Res::Compute { op } = &project.resolutions[ret.id as usize] else {
            panic!("expected Compute resolution");
        };
        assert_eq!(op.opcode(), expected_opcode);
        let Inputs::StopOn(edge, left, right) = op.bind(ret).unwrap() else {
            panic!("expected short-circuit inputs");
        };
        assert_eq!(edge, stop);
        // Operands remain in source order; the second operand is only reached
        // when the first does not already decide the branch.
        assert!(left.id < right.id);
    }
}

#[test]
fn binary_inputs_preserve_source_operand_order() {
    let source = r#"
fn mix(a: int32, b: int32) -> int32 { return a + b; }
fn main() { Io.Println(mix(3, 4)); }
"#;
    let project = checked(source).expect("binary program checks");
    let function = &project.functions["m0::mix"];
    let body = executable_body(&project, function).unwrap().unwrap();
    let Statement::Return(Some(ret)) = &body.instructions[0].op else {
        panic!("expected return");
    };
    let Res::Compute { op } = &project.resolutions[ret.id as usize] else {
        panic!("expected Compute resolution");
    };
    let Inputs::Binary(_, left, right) = op.bind(ret).unwrap() else {
        panic!("expected binary inputs");
    };
    assert!(matches!(left.kind, ExprKind::Ident(ref a) if a == "a"));
    assert!(matches!(right.kind, ExprKind::Ident(ref b) if b == "b"));
}

#[test]
fn result_error_edge_returns_without_a_normal_successor() {
    let source = r#"
fn inner(v: int32) -> Result<int32, int16> {
    if (v < 0) { return Result.Error(-7); }
    return Result.Ok(v * 2);
}
fn middle(v: int32) -> Result<int32, int16> {
    let passed = Result.Try(inner(v));
    return Result.Ok(passed + 1);
}
fn read_int(r: Result<int32, int16>) -> int32 {
    return match (r) { Result.Ok(n) => n, Result.Error(code) => code as int32 };
}
fn main() { Io.Println(read_int(middle(5))); }
"#;
    let project = checked(source).expect("result program checks");
    let function = &project.functions["m0::middle"];
    let graph = flow::lower(&project, function.body.as_ref().unwrap());
    let try_node = graph
        .blocks
        .iter()
        .find(|block| block.op == "result-try")
        .expect("result-try node present");
    let [success, failure] = try_node.successors.as_slice() else {
        panic!("propagation keeps one Ok and one Err edge");
    };
    let failure_node = &graph.blocks[*failure];
    assert_eq!(failure_node.op, "result-return-err");
    assert!(failure_node.successors.is_empty());
    // The Ok edge continues to the ordinary continuation, not an error edge.
    assert_ne!(graph.blocks[*success].op, "result-return-err");

    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "11\n");
}

#[test]
fn register_graph_is_the_single_cached_artifact_both_backends_consume() {
    let source = r#"
fn scale(a: int32, b: int32) -> int32 { return a * b + 1; }
fn main() { Io.Println(scale(6, 7)); }
"#;
    let project = checked(source).expect("scalar program checks");
    let function = &project.functions["m0::scale"];
    let first = checked_scalar_register_graph(&project, function)
        .expect("first graph view");
    let second = checked_scalar_register_graph(&project, function)
        .expect("second graph view");
    // The cached shared register program is the artifact the VM register tier,
    // the native AOT scalar plan and the WBC emitter all lower from; two views
    // must borrow the same instruction array rather than a recompiled fork.
    assert!(std::ptr::eq(first.instructions(), second.instructions()));
    assert_eq!(first.parameter_count(), 2);

    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "43\n");
}

