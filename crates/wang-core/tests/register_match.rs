use wang_core::{
    ast::BinOp,
    driver::build_sources,
    ir::{checked_scalar_register_graph, ScalarRegisterOp},
    AnalysisSink, BufferHost, Span, Value, Vm,
};

const FIXTURE: &str = include_str!("../../../tests/CheckedRegisterMatch.test.wang");
const TRAPS: &str = include_str!("../../../tests/fixtures/CheckedRegisterMatchTraps.wang");

#[test]
fn exhaustive_bool_register_match_is_lazy_and_ordered_in_both_directions() {
    let source = r#"
var trace: int = 0;
fn clear() { trace = 0; }
fn subject(flag: bool) -> bool { trace = trace * 10 + 1; return flag; }
fn guard(allow: bool) -> bool { trace = trace * 10 + 2; return allow; }
fn mark(tag: int, value: int) -> int { trace = trace * 10 + tag; return value; }
fn route(flag: bool, allow: bool, divisor: int) -> int {
    return match (subject(flag)) {
        true if (guard(allow)) => mark(3, 41),
        true => mark(4, 42),
        false => 20 / mark(5, divisor),
    };
}
fn reverse(flag: bool) -> bool {
    return match (flag) { false => true, true => false };
}
fn main() {}
"#;
    let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    for (name, written_tests_before_tail) in [("route", 2), ("reverse", 1)] {
        let function = &project.functions[&format!("m{}::{name}", project.entry)];
        let graph = checked_scalar_register_graph(&project, function).expect("shared checked graph");
        assert_eq!(
            graph.instructions().iter().filter(|op| matches!(
                op, ScalarRegisterOp::Binary { operator: BinOp::Eq, .. }
            )).count(),
            written_tests_before_tail,
            "{name}: the proven tail adds no impossible miss edge",
        );
    }

    let entry = project.entry;
    let mut vm = Vm::new(BufferHost::new());
    let sink = AnalysisSink::new();
    vm.attach_analysis(sink.clone());
    vm.load(project, false).unwrap();
    for (flag, allow, divisor, expected, trace) in [
        (true, true, 0, 41, 123),
        (true, false, 0, 42, 124),
        (false, true, 2, 10, 15),
    ] {
        vm.run_function(entry, "clear", Vec::new()).unwrap();
        let value = vm.run_function(
            entry, "route", vec![Value::Bool(flag), Value::Bool(allow), Value::Int(divisor)],
        ).unwrap();
        assert!(matches!(value, Value::Int(value) if value == expected));
        assert!(matches!(vm.globals()["m0::trace"], Value::Int(value) if value == trace));
    }
    vm.run_function(entry, "clear", Vec::new()).unwrap();
    let error = vm.run_function(entry, "route", vec![Value::Bool(false), Value::Bool(true), Value::Int(0)]).unwrap_err();
    assert!(error[0].message.contains("division by zero"), "{error:?}");
    assert!(matches!(vm.globals()["m0::trace"], Value::Int(15)));
    for value in [false, true] {
        let reversed = vm.run_function(entry, "reverse", vec![Value::Bool(value)]).unwrap();
        assert!(matches!(reversed, Value::Bool(result) if result != value));
    }
    assert_eq!(sink.snapshot().register_calls, 6);
}

#[test]
fn scalar_match_dispatches_on_existing_operations_in_real_source_vm() {
    let project = build_sources("main.wang", &[("main.wang".into(), FIXTURE.into())]).unwrap();
    let sink = AnalysisSink::new();
    let mut vm = Vm::new(BufferHost::new());
    vm.attach_analysis(sink.clone());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out, "18\n");
    // Four action_score, four Bool guard helpers, one range and two
    // while functions, two Bool dispatches, and three UInt64 dispatches.
    assert_eq!(sink.snapshot().register_calls, 16);
}

#[test]
fn scalar_match_traps_keep_exact_spans_and_never_retry_or_visit_later_arms() {
    let project = build_sources("main.wang", &[("main.wang".into(), TRAPS.into())]).unwrap();
    let module = project.entry;
    for (action, trace, trap) in [
        (0, "1\n2\n", "20 / note(2, divisor)"),
        (1, "1\n3\n", "20 / note(3, divisor)"),
    ] {
        let start = TRAPS.find(trap).unwrap();
        let sink = AnalysisSink::new();
        let mut vm = Vm::new(BufferHost::new());
        vm.attach_analysis(sink.clone());
        vm.load(project.clone(), false).unwrap();
        let errors = vm
            .run_function(module, "route", vec![Value::Int(action), Value::Int(0)])
            .unwrap_err();
        assert!(
            errors.iter().any(|error| {
                error.message.contains("division by zero")
                    && error.span == Some(Span::new(start, start + trap.len()))
            }),
            "{errors:?}"
        );
        assert_eq!(vm.host().out, trace);
        let analysis = sink.snapshot();
        assert_eq!(analysis.register_calls, 1);
        assert_eq!(analysis.calls, 3);
        assert!(analysis.stack.is_empty());
        assert!(matches!(
            vm.run_function(module, "route", vec![Value::Int(7), Value::Int(1)])
                .unwrap(),
            Value::Int(9)
        ));
        assert_eq!(sink.snapshot().register_calls, 2);
    }
}

#[test]
fn scalar_match_keeps_unadmitted_forms_on_the_existing_structured_path() {
    let source = r#"
        fn text(input: int) -> int {
            return match ("go") { "go" => input, _ => 0 };
        }
        fn aggregate(input: int) -> int {
            return match ([1, 2]) { [1, 2] => input, _ => 0 };
        }
        fn unsupported_arm(input: int) -> int {
            return match (input) { 0 => Math.Iabs(input), _ => 42 };
        }
        fn main() {
            Io.Println(text(4));
            Io.Println(aggregate(5));
            Io.Println(unsupported_arm(7));
        }
    "#;
    let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let sink = AnalysisSink::new();
    let mut vm = Vm::new(BufferHost::new());
    vm.attach_analysis(sink.clone());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out, "4\n5\n42\n");
    assert_eq!(sink.snapshot().register_calls, 0);
}


const LITERAL_BOOL: &str = include_str!("../../../tests/fixtures/LiteralBoolMatchRegister.wang");

#[test]
fn literal_bool_selection_uses_shared_loop_and_keeps_possible_guard_effects() {
    let project = build_sources("main.wang", &[("main.wang".into(), LITERAL_BOOL.into())]).unwrap();
    let graph = checked_scalar_register_graph(&project, &project.functions["m0::picked"])
        .expect("literal selection must admit the real register loop");
    let ops = graph.instructions();
    assert!(ops.iter().any(|op| matches!(op, ScalarRegisterOp::RangeCheck { .. })));
    assert!(!ops.iter().any(|op| matches!(
        op,
        ScalarRegisterOp::Call { .. } | ScalarRegisterOp::If { .. }
        | ScalarRegisterOp::Binary { operator: BinOp::Div, .. }
    )));
    let dynamic = checked_scalar_register_graph(&project, &project.functions["m0::dynamic"])
        .expect("dynamic guard lowers to a verified scalar graph");
    let dynamic_ops = dynamic.instructions();
    assert!(dynamic_ops.iter().any(|op| matches!(op, ScalarRegisterOp::GlobalGet { .. })),
        "dynamic guard must keep its global-reading arm");
    assert!(dynamic_ops.iter().any(|op| matches!(op, ScalarRegisterOp::Call { .. })),
        "dynamic guard must keep its short-circuit call");
    assert!(dynamic_ops.iter().any(|op| matches!(op, ScalarRegisterOp::If { .. })),
        "dynamic guard must keep its conditional fallback");

    let mut vm = Vm::new(BufferHost::new());
    let stats = AnalysisSink::new();
    vm.attach_analysis(stats.clone());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out, "12\n0\n5\n0\n31\n1\n");
    assert_eq!(stats.snapshot().register_calls, 1);

    // Proving an arm will not execute must not hide ordinary type checking.
    let malformed = LITERAL_BOOL.replacen("tick(100)", "no_such_arm_function(100)", 1);
    let errors = build_sources("main.wang", &[("main.wang".into(), malformed)]).unwrap_err();
    assert!(errors.iter().any(|e| e.message.contains("unknown function `no_such_arm_function`")),
        "{errors:?}");
}
