use std::sync::Arc;

use wang_core::analysis::AnalysisSink;
use wang_core::ast::Stmt;
use wang_core::driver::build_sources;
use wang_core::ir::{ConstantScalar, Integer, CONSTANT_CALL_DEPTH_LIMIT, CONSTANT_CALL_STEP_LIMIT};
use wang_core::types::IntTy;
use wang_core::{BufferHost, CheckedProject, Diagnostic, Value, Vm};

fn check(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

fn rechecked(source: &str) -> Arc<CheckedProject> {
    check(source).unwrap()
}

fn at(diagnostic: &Diagnostic) -> &str {
    let span = diagnostic.span.unwrap();
    &diagnostic.file.as_ref().unwrap().text[span.start as usize..span.end as usize]
}

#[test]
fn rechecked_source_vm_returns_the_scalar_without_invoking_its_helper() {
    let src = r#"
fn add(n: int32) -> int32 { return n + 1; }
@ConstEval fn answer() -> int32 { return add(2147483647); }
@ConstEval fn main() -> int32 { return 7; }
"#;
    let project = rechecked(src);
    let f = &project.functions["m0::answer"];
    let [Stmt::Return {
        value: Some(root), ..
    }] = f.body.as_ref().unwrap().stmts.as_slice()
    else {
        panic!("expected original return expression");
    };
    assert_eq!(
        project.const_eval_return(root.id),
        Some(ConstantScalar::Integer {
            width: Integer::Signed(IntTy::I32),
            bits: i32::MIN.into(),
        })
    );
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    let probe = AnalysisSink::new();
    vm.attach_analysis(probe.clone());
    assert!(
        matches!(vm.run_function(0, "answer", vec![]).unwrap(), Value::Int(n) if n == i64::from(i32::MIN))
    );
    assert_eq!(
        probe.calls(),
        1,
        "only answer entered; its helper was not executed"
    );

    // A required return must still be a real restartable main statement.
    let replacement = rechecked(&src.replace("return 7;", "return 8;"));
    Vm::<BufferHost>::publish_reload(&vm.reload_slot(), replacement);
    assert_eq!(vm.run().unwrap(), 8);
    assert_eq!(vm.reload_count, 1);
}

#[test]
fn unused_unsupported_code_never_falls_back_to_runtime() {
    for (source, code, snippet) in [
        (
            "@ConstEval fn f() -> int64 { return Time.NowMs(); }",
            "E_CONSTEVAL_UNSUPPORTED",
            "Time.NowMs()",
        ),
        (
            "extern fn FfiValue() -> int; @ConstEval fn f() -> int { return FfiValue(); }",
            "E_CONSTEVAL_UNSUPPORTED",
            "FfiValue()",
        ),
        (
            "var n: int32 = 7; @ConstEval fn f() -> int32 { return n; }",
            "E_CONSTEVAL_UNSUPPORTED",
            "n",
        ),
        (
            "@ConstEval fn f() -> int32 { let a = 42; return a; }",
            "E_CONSTEVAL_UNSUPPORTED",
            "{ let a",
        ),
        (
            "@ConstEval fn f(a: int32) -> int32 { return a; }",
            "E_CONSTEVAL_TARGET",
            "@ConstEval",
        ),
        (
            "@ConstEval fn f() -> float32 { return 1.0; }",
            "E_CONSTEVAL_TARGET",
            "@ConstEval",
        ),
        (
            "@ConstEval var n: int = 3;",
            "E_CONSTEVAL_TARGET",
            "@ConstEval",
        ),
        (
            "@ConstEval(1) fn f() -> int { return 42; }",
            "E_CONSTEVAL_ANNOTATION",
            "@ConstEval",
        ),
        (
            "@ConstEval @ConstEval fn f() -> int { return 42; }",
            "E_CONSTEVAL_ANNOTATION",
            "@ConstEval",
        ),
    ] {
        let diagnostics = check(&format!("{source}\nfn main() {{}}")).unwrap_err();
        let found = diagnostics
            .iter()
            .find(|diag| diag.code.as_deref() == Some(code))
            .unwrap_or_else(|| panic!("wrong diagnostics for {source}: {diagnostics:?}"));
        assert!(
            at(found).starts_with(snippet),
            "wrong source slice {:?}",
            at(found)
        );
    }
}

#[test]
fn checked_trap_uses_the_imported_expression_and_shared_numeric_message() {
    let entry = "import \"maths.wang\" as m; @ConstEval fn Required() -> int32 { return m.Fault(9); } fn main() {}";
    let helper = "pub fn Fault(n: int32) -> int32 { return n / (n-n); }";
    let sources = [
        ("main.wang".into(), entry.into()),
        ("maths.wang".into(), helper.into()),
    ];
    let errors = build_sources("main.wang", &sources).unwrap_err();
    let error = errors
        .iter()
        .find(|error| error.code.as_deref() == Some("E_CONSTEVAL_TRAP"))
        .unwrap();
    assert!(error.file.as_ref().unwrap().path.ends_with("maths.wang"));
    assert!(at(error).starts_with("n /") && at(error).contains("n-n"));
    assert!(error
        .message
        .ends_with(wang_core::ir::NumericTrap::ZeroDivisor.message()));
}

fn sum(leaves: usize) -> String {
    if leaves == 1 {
        return "x".into();
    }
    format!("({}+{})", sum(leaves / 2), sum(leaves - leaves / 2))
}

fn chain(calls: usize) -> String {
    let mut src = String::from("@ConstEval fn required() -> int { return f0(); } fn main() {}");
    for i in 0..calls - 1 {
        src.push_str(&format!("fn f{i}() -> int {{ return f{}(); }}", i + 1));
    }
    src.push_str(&format!("fn f{}() -> int {{ return 1; }}", calls - 1));
    src
}

#[test]
fn expression_budgets_are_enforced_at_the_boundary() {
    let balanced = |leaves| {
        format!(
        "@ConstEval fn required() -> int {{ return add(1); }} fn add(x: int) -> int {{ return {}; }} fn main() {{}}",
        sum(leaves)
    )
    };
    check(&balanced(CONSTANT_CALL_STEP_LIMIT / 2 - 1)).unwrap();
    check(&chain(CONSTANT_CALL_DEPTH_LIMIT - 1)).unwrap();
    for (source, reason) in [
        (balanced(CONSTANT_CALL_STEP_LIMIT / 2), "steps"),
        (chain(CONSTANT_CALL_DEPTH_LIMIT), "depth"),
    ] {
        let errors = check(&source).unwrap_err();
        let failure = errors
            .iter()
            .find(|error| error.code.as_deref() == Some("E_CONSTEVAL_BUDGET"))
            .unwrap();
        assert!(failure.message.contains(reason));
        assert!(!at(failure).is_empty());
    }
}
