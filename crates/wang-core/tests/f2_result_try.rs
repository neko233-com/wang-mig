use std::sync::Arc;
use wang_core::{
    driver::build_sources,
    ir::{executable_body, ResultSuccess, Statement},
    types::{InlineVariant, SumPayload, SumWidth},
    BufferHost, CheckedProject, Diagnostic, Vm,
};

fn checked(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

fn rejects(source: &str, code: &str, marker: &str) {
    let errors = checked(source).expect_err(source);
    let diagnostic = errors
        .iter()
        .find(|diagnostic| diagnostic.code.as_deref() == Some(code))
        .unwrap_or_else(|| panic!("{source}: {errors:?}"));
    let span = diagnostic.span.expect("source span");
    let spelling = &source[span.start as usize..span.end as usize];
    assert_eq!(spelling, marker, "{diagnostic:?}");
}

#[test]
fn checked_propagation_retains_distinct_source_and_return_layouts() {
    let source = include_str!("../../../tests/F2ResultTry.test.wang");
    let program = checked(source).unwrap();
    let body = executable_body(&program, &program.functions["m0::pair"])
        .unwrap()
        .unwrap();
    let Statement::PropagateResult {
        success: ResultSuccess::Bind(name),
        plan,
        ..
    } = &body.instructions[0].op
    else {
        panic!("expected the checked propagation instruction");
    };
    assert_eq!(name, "first");
    assert_eq!(plan.success(), SumPayload::Signed(SumWidth::W8));
    assert_eq!(plan.error(), SumPayload::Unsigned(SumWidth::W16));
    assert_eq!(plan.input().tag(InlineVariant::Err), 1 << 16);
    assert_eq!(plan.output().tag(InlineVariant::Err), 1 << 32);
    let pair = &program.functions["m0::pair"];
    let graph = wang_core::flow::lower(&program, pair.body.as_ref().unwrap());
    let branch = &graph.blocks[graph.entry];
    assert_eq!(branch.op, "result-try");
    assert_eq!(branch.inputs.len(), 1);
    let [success, failure] = branch.successors.as_slice() else {
        panic!("propagation has exactly two checked edges");
    };
    assert_eq!(graph.blocks[*success].op, "result-try");
    assert_eq!(graph.blocks[*failure].op, "result-return-err");
    assert!(graph.blocks[*failure].successors.is_empty());

    let mut vm = Vm::new(BufferHost::new());
    vm.load(program, false).unwrap();
    vm.run().unwrap();
    assert_eq!(vm.host().take_out(), "checked Result propagation passed\n");
}

#[test]
fn propagation_is_not_an_arbitrary_expression_or_conversion() {
    for source in [
        "fn f(x: Result<int8,uint16>) -> Result<int8,uint16> { return Result.Error(Result.Try(x)); }",
        "fn f(x: Result<int8,uint16>) -> Result<int8,uint16> { return Result.Ok(Result.Try(x) + 1); }",
        "fn f(x: Result<int8,uint16>) { let y = Result.Try(x); }",
        "async fn f() { let y = Result.Try(x); }",
        "fn f<T>(x: Result<int8,uint16>) -> Result<int8,uint16> { let a = Result.Try(x); return Result.Ok(a); }",
        "let item = Result.Try(x);",
    ] {
        rejects(source, "E_RESULT_PROPAGATION_CONTEXT", "Result.Try(x)");
    }
    rejects(
        "fn f(x: Result<int8,uint16>) -> Result<int8,int32> { let y = Result.Try(x); return Result.Ok(y); }",
        "E_RESULT_PROPAGATION_ERROR_TYPE",
        "x",
    );
    rejects(
        "fn f(x: Result<int8,uint16>) -> Result<int8,uint16> { let y: int32 = Result.Try(x); return Result.Ok(1); }",
        "E_RESULT_PROPAGATION_BINDING",
        "Result.Try(x)",
    );
    rejects(
        "fn f(x: Option<int8>) -> Result<int8,uint16> { let y = Result.Try(x); return Result.Ok(1); }",
        "E_RESULT_PROPAGATION_OPERAND",
        "x",
    );
    rejects(
        "fn f() -> Result<int8,uint16> { let y = Result.Try(); return Result.Ok(1); }",
        "E_RESULT_PROPAGATION_OPERAND",
        "Result.Try()",
    );
}

#[test]
fn directly_returned_try_uses_the_same_plan_and_terminates_on_both_arms() {
    let source = include_str!("../../../tests/F2ResultTryReturn.test.wang");
    let program = checked(source).unwrap();
    let function = &program.functions["m0::forward_signed"];
    let body = executable_body(&program, function).unwrap().unwrap();
    let [instruction] = body.executable_prefix() else {
        panic!("both edges terminate")
    };
    let Statement::PropagateResult {
        success: ResultSuccess::ReturnOk,
        plan,
        ..
    } = instruction.op
    else {
        panic!("expected shared propagation plan with return success");
    };
    assert_eq!(plan.success(), SumPayload::Signed(SumWidth::W8));
    assert_eq!(plan.returned_success(), SumPayload::Signed(SumWidth::W32));
    assert_eq!(plan.input().tag(InlineVariant::Err), 1 << 16);
    assert_eq!(plan.output().tag(InlineVariant::Err), 1 << 32);

    let graph = wang_core::flow::lower(&program, function.body.as_ref().unwrap());
    let node = &graph.blocks[graph.entry];
    assert_eq!(node.op, "result-try");
    assert_eq!(node.inputs.len(), 1);
    let edges: Vec<_> = node.successors.iter().map(|&i| &graph.blocks[i]).collect();
    assert_eq!(
        edges.iter().map(|n| n.op).collect::<Vec<_>>(),
        ["result-return-ok", "result-return-err"]
    );
    assert!(edges.iter().all(|node| node.successors.is_empty()));

    let mut vm = Vm::new(BufferHost::new());
    vm.load(program, false).unwrap();
    vm.run().unwrap();
    assert_eq!(vm.host().take_out(), "checked Result return passed\n");
}

#[test]
fn directly_returned_try_rejects_narrowing_signedness_and_error_changes() {
    for source in [
        "fn f(x: Result<int32,uint16>) -> Result<int8,uint16> { return Result.Ok(Result.Try(x)); }",
        "fn f(x: Result<int8,uint16>) -> Result<uint32,uint16> { return Result.Ok(Result.Try(x)); }",
        "fn f(x: Result<bool,uint16>) -> Result<uint8,uint16> { return Result.Ok(Result.Try(x)); }",
    ] {
        rejects(source, "E_RESULT_PROPAGATION_SUCCESS_TYPE", "Result.Try(x)");
    }
    rejects(
        "fn f(x: Result<int8,uint16>) -> Result<int32,uint32> { return Result.Ok(Result.Try(x)); }",
        "E_RESULT_PROPAGATION_ERROR_TYPE",
        "x",
    );
}

#[test]
fn a_scoped_task_cannot_use_an_ordinary_result_propagation_edge() {
    let source = r#"
fn relay(input: Result<int32, int32>) -> Result<int32, int32> {
    let parsed = Result.Try(input);
    return input;
}
fn initial() -> Result<int32, int32> { return Result.Ok(1); }
fn worker() {
    let result = initial();
    let relayed = relay(result);
}
fn main() {
    let task = Task.LaunchFallible(worker);
}
"#;
    let errors = checked(source).unwrap_err();
    assert!(
        errors.iter().any(|d| {
            d.code.as_deref() == Some("E_TASK_FAILURE_UNPROVEN")
                && d.message
                    .contains("Result.Try is not a checked scoped task return edge")
        }),
        "{errors:?}"
    );
}

#[test]
fn a_real_result_namespace_alias_is_not_a_propagation_marker() {
    let source = r#"
import "provider.wang" as Result;
fn main() {
    let value = Result.Try(7);
    Io.Println(value);
}
"#;
    let program = build_sources(
        "main.wang",
        &[
            ("main.wang".into(), source.into()),
            (
                "provider.wang".into(),
                "pub fn Try(x: int32) -> int32 { return x + 1; }".into(),
            ),
        ],
    )
    .unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(program, false).unwrap();
    vm.run().unwrap();
    assert_eq!(vm.host().take_out(), "8\n");
}

#[test]
fn postfix_question_is_result_try_sugar() {
    let source = r#"
fn digit(code: uint8, zero: uint8) -> Result<int8, uint16> {
    let difference = (code as int32) - (zero as int32);
    if (difference < 0 || difference > 9) {
        return Result.Error(65535);
    }
    return Result.Ok(difference as int8);
}

fn pair(a: uint8, b: uint8) -> Result<uint32, uint16> {
    let first = digit(a, 48)?;
    let second: int8 = digit(b, 48)?;
    return Result.Ok((first as uint32) * 10 + (second as uint32));
}

fn forward(x: Result<int32, uint16>) -> Result<int32, uint16> {
    return Result.Ok(x?);
}

fn main() {
    let ok = match (pair(49, 55)) {
        Result.Ok(value) => value,
        Result.Error(_) => 0,
    };
    Io.Println(ok);
    let failed = match (pair(49, 123)) {
        Result.Ok(value) => value,
        Result.Error(_) => 99,
    };
    Io.Println(failed);
    let forwarded = match (forward(Result.Ok(7))) {
        Result.Ok(value) => value,
        Result.Error(_) => 0,
    };
    Io.Println(forwarded);
}
"#;
    let program = checked(source).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(program, false).unwrap();
    vm.run().unwrap();
    assert_eq!(vm.host().take_out(), "17\n99\n7\n");
}

#[test]
fn postfix_question_rejects_non_initializer_context() {
    let source = "fn f(x: Result<int8,uint16>) -> Result<int8,uint16> { let y = x? + 1; return Result.Ok(y); }";
    let errors = checked(source).expect_err(source);
    assert!(
        errors
            .iter()
            .any(|d| d.code.as_deref() == Some("E_RESULT_PROPAGATION_CONTEXT")),
        "{errors:?}"
    );
}
