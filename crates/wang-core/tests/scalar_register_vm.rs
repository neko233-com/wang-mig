use wang_core::{driver::build_sources, AnalysisSink, BufferHost, Value, Vm};

fn loaded(source: &str) -> (Vm<BufferHost>, AnalysisSink) {
    let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let sink = AnalysisSink::new();
    let mut vm = Vm::new(BufferHost::new());
    vm.attach_analysis(sink.clone());
    vm.load(project, false).unwrap();
    (vm, sink)
}

#[test]
fn actual_dispatch_preserves_calls_short_circuit_and_lexical_shadowing() {
    let (mut vm, sink) = loaded(include_str!(
        "../../../tests/CheckedScalarRegisterVm.test.wang"
    ));
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out, "123\n");
    let state = sink.snapshot();
    // Two select calls, two gate calls and one bundle. Main, the annotated
    // test driver and the three mutating mark calls stay structured.
    assert_eq!(state.register_calls, 5);
    assert_eq!(state.calls, 10);
    assert!(state.stack.is_empty());
}

#[test]
fn register_failure_does_not_retry_or_evaluate_later_operands() {
    let (mut vm, sink) = loaded(
        r#"
        fn later() -> int { Io.Println("later"); return 1; }
        fn checked(n: int) -> int { return 20 / n + later(); }
        fn signed_min(n: int) -> int { return n / -1; }
        fn main() {}
    "#,
    );
    let err = vm
        .run_function(0, "checked", vec![Value::Int(0)])
        .unwrap_err();
    assert!(
        err.iter().any(|d| d.message.contains("division by zero")),
        "{err:?}"
    );
    assert!(
        err.iter()
            .flat_map(|d| d.notes.iter())
            .any(|n| n.contains("checked")),
        "{err:?}"
    );
    assert!(vm.host().out.is_empty());
    assert_eq!(sink.snapshot().register_calls, 1);
    assert!(matches!(
        vm.run_function(0, "checked", vec![Value::Int(2)]).unwrap(),
        Value::Int(11)
    ));
    assert_eq!(vm.host().out, "later\n");
    assert!(matches!(
        vm.run_function(0, "signed_min", vec![Value::Int(i64::MIN)])
            .unwrap(),
        Value::Int(i64::MIN)
    ));
    assert_eq!(sink.snapshot().register_calls, 3);
}

#[test]
fn same_key_live_publication_respects_watcher_and_rebuilds_the_private_program() {
    let source = "fn increase(n: int) -> int { return n + 1; } @ConstEval fn fixed() -> int { return 3; } fn main() { Io.Println(increase(20)); }";
    let (mut vm, sink) = loaded(source);
    assert!(matches!(
        vm.run_function(0, "increase", vec![Value::Int(10)])
            .unwrap(),
        Value::Int(11)
    ));
    assert_eq!(sink.snapshot().register_calls, 1);
    assert!(matches!(
        vm.run_function(0, "fixed", vec![]).unwrap(),
        Value::Int(3)
    ));
    assert_eq!(sink.snapshot().register_calls, 2);
    let watch = vm.reload_slot();
    assert!(matches!(
        vm.run_function(0, "increase", vec![Value::Int(20)])
            .unwrap(),
        Value::Int(21)
    ));
    assert_eq!(sink.snapshot().register_calls, 2);
    let newer = source.replace("n + 1", "n + 2");
    let new_program = build_sources("main.wang", &[("main.wang".into(), newer)]).unwrap();
    Vm::<BufferHost>::publish_reload(&watch, new_program);
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.reload_count, 1);
    assert_eq!(vm.host().out, "22\n");
    assert_eq!(sink.snapshot().register_calls, 2);
    drop(watch);
    assert!(matches!(
        vm.run_function(0, "increase", vec![Value::Int(10)])
            .unwrap(),
        Value::Int(12)
    ));
    assert_eq!(sink.snapshot().register_calls, 3);
}

#[test]
fn a_forward_join_and_an_early_return_both_execute_register_code() {
    let (mut vm, sink) = loaded(
        r#"
        fn choose(flag: bool) -> int {
            if (flag) { let temporary = 8; } else { return 9; }
            return 7;
        }
        fn main() {}
    "#,
    );
    for (flag, expected) in [(true, 7), (false, 9)] {
        let result = vm
            .run_function(0, "choose", vec![Value::Bool(flag)])
            .unwrap();
        assert!(matches!(result, Value::Int(value) if value == expected));
    }
    assert_eq!(sink.snapshot().register_calls, 2);
}

#[test]
fn mutating_signed_ranges_dispatch_with_lexical_transfers_and_value_copies() {
    let source = include_str!("../../../tests/CheckedRegisterRanges.test.wang");
    let (mut vm, sink) = loaded(source);
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out, "123344\n");
    let state = sink.snapshot();
    // collect once, count_steps four times, early_exit twice.
    assert_eq!(state.register_calls, 7);
    assert_eq!(state.calls, 15);
    assert!(state.stack.is_empty());
}

#[test]
fn a_trap_on_a_later_iteration_truncates_the_register_frame_without_replay() {
    let (mut vm, sink) = loaded(
        r#"
        fn note(x: int) -> int { Io.Println(x); return x; }
        fn trip(n: int) -> int {
            var total: int = 0;
            let first: int = 0;
            for i in first..n {
                total += 20 / (1 - note(i)) + note(8);
            }
            return total;
        }
        fn main() {}
    "#,
    );
    let error = vm.run_function(0, "trip", vec![Value::Int(4)]).unwrap_err();
    assert!(
        error.iter().any(|d| d.message.contains("division by zero")),
        "{error:?}"
    );
    assert_eq!(vm.host().out, "0\n8\n1\n");
    assert_eq!(sink.snapshot().register_calls, 1);
    assert!(sink.snapshot().stack.is_empty());
    assert!(matches!(
        vm.run_function(0, "trip", vec![Value::Int(1)]).unwrap(),
        Value::Int(28)
    ));
    assert_eq!(vm.host().out, "0\n8\n1\n0\n8\n");
    assert_eq!(sink.snapshot().register_calls, 2);
}

#[test]
fn watch_and_unproven_loop_shapes_use_structured_execution_before_effects() {
    let (mut vm, sink) = loaded(
        r#"
        fn counted(n: int) -> int {
            var count: int = 0;
            for i in 0..n {
                count += 1;
            }
            return count;
        }
        fn open(n: int) -> int {
            var i: int = 0;
            while (i < n) {
                Io.Println(i);
                i += 1;
            }
            return i;
        }
        fn main() {}
    "#,
    );
    for name in ["counted", "open"] {
        assert!(matches!(
            vm.run_function(0, name, vec![Value::Int(4)]).unwrap(),
            Value::Int(4)
        ));
    }
    assert_eq!(sink.snapshot().register_calls, 1);
    assert_eq!(vm.host().out, "0\n1\n2\n3\n");
    let watch = vm.reload_slot();
    assert!(matches!(
        vm.run_function(0, "counted", vec![Value::Int(9)]).unwrap(),
        Value::Int(9)
    ));
    assert_eq!(sink.snapshot().register_calls, 1);
    drop(watch);
    assert!(matches!(
        vm.run_function(0, "counted", vec![Value::Int(9)]).unwrap(),
        Value::Int(9)
    ));
    assert_eq!(sink.snapshot().register_calls, 2);
}

#[test]
fn a_source_range_binding_cannot_modify_the_private_induction_slot() {
    let source = r#"
        fn change(n: int) -> int {
            for index in 0..n { index = 1; }
            return n;
        }
        fn main() {}
    "#;
    let error = build_sources("main.wang", &[("main.wang".into(), source.into())])
        .err()
        .unwrap();
    assert!(
        error
            .iter()
            .any(|item| item.message.contains("immutable variable `index`")),
        "{error:?}"
    );
}

#[test]
fn actual_while_dispatch_preserves_every_guard_effect_and_mixed_lexical_latches() {
    let source = include_str!("../../../tests/CheckedRegisterWhile.test.wang");
    let (mut vm, sink) = loaded(source);
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out, "1273112312\n");
    let state = sink.snapshot();
    // sweep, bounded x3, mixed, early x2, and nine guard helper calls.
    assert_eq!(state.register_calls, 16);
    assert_eq!(state.calls, 28);
    assert!(state.stack.is_empty());
}

#[test]
fn a_later_guard_error_does_not_run_its_suffix_replay_the_loop_or_leak_the_frame() {
    let (mut vm, sink) = loaded(
        r#"
        fn note(x: int) -> int { Io.Println(x); return x; }
        fn trip(limit: int) -> int {
            var index: int = 0;
            while (index < limit && note(index) < 20 / (1 - index) && note(8) > 0) {
                index += 1;
            }
            return index;
        }
        fn main() {}
    "#,
    );
    let error = vm.run_function(0, "trip", vec![Value::Int(4)]).unwrap_err();
    assert!(
        error.iter().any(|d| d.message.contains("division by zero")),
        "{error:?}"
    );
    assert_eq!(vm.host().out, "0\n8\n1\n");
    assert_eq!(sink.snapshot().register_calls, 1);
    assert!(sink.snapshot().stack.is_empty());
    assert!(matches!(
        vm.run_function(0, "trip", vec![Value::Int(1)]).unwrap(),
        Value::Int(1)
    ));
    assert_eq!(vm.host().out, "0\n8\n1\n0\n8\n");
    assert_eq!(sink.snapshot().register_calls, 2);
}

#[test]
fn while_requires_a_checked_bool_source_condition() {
    let source = "fn main() { while (4) {} }";
    let error = build_sources("main.wang", &[("main.wang".into(), source.into())])
        .err()
        .unwrap();
    let start = source.find('4').unwrap();
    assert!(
        error.iter().any(
            |item| item.span == Some(wang_core::Span::new(start, start + 1))
                && item.message.contains("expected `bool`")
        ),
        "{error:?}"
    );
}

#[test]
fn registers_dispatch_same_width_unsigned_source_and_return_unsigned_tags() {
    let (mut vm, sink) = loaded(include_str!(
        "../../../tests/CheckedRegisterUnsigned.test.wang"
    ));
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out, "12\n9223372036854775808\n");
    assert_eq!(sink.snapshot().register_calls, 14);
    assert!(matches!(
        vm.run_function(0, "add8", vec![Value::UInt(255), Value::UInt(2)])
            .unwrap(),
        Value::UInt(1)
    ));
    assert!(matches!(
        vm.run_function(0, "remainder64", vec![Value::UInt(u64::MAX), Value::UInt(1 << 63)]).unwrap(),
        Value::UInt(value) if value == i64::MAX as u64
    ));
    assert_eq!(sink.snapshot().register_calls, 16);
}

#[test]
fn casts_widening_and_noncanonical_host_values_do_not_enter_the_private_tier() {
    let (mut vm, sink) = loaded(
        r#"
        fn widen(a: uint8, b: uint64) -> uint64 { return a + b; }
        fn widen_cast(a: uint8) -> uint64 { return a as uint64; }
        fn keep(a: uint8) -> uint8 { return a; }
        fn main() {}
    "#,
    );
    assert!(matches!(
        vm.run_function(0, "widen", vec![Value::UInt(255), Value::UInt(2)])
            .unwrap(),
        Value::UInt(257)
    ));
    assert!(matches!(
        vm.run_function(0, "widen_cast", vec![Value::UInt(255)])
            .unwrap(),
        Value::UInt(255)
    ));
    // Keep the existing host boundary before dispatch. Merely advertising
    // uint8 in source must not silently turn these host inputs into zero/u8.
    assert!(matches!(
        vm.run_function(0, "keep", vec![Value::UInt(256)]).unwrap(),
        Value::UInt(256)
    ));
    assert!(matches!(
        vm.run_function(0, "keep", vec![Value::Int(255)]).unwrap(),
        Value::Int(255)
    ));
    assert_eq!(sink.snapshot().register_calls, 1);
    assert!(matches!(
        vm.run_function(0, "keep", vec![Value::UInt(255)]).unwrap(),
        Value::UInt(255)
    ));
    assert_eq!(sink.snapshot().register_calls, 2);
}

#[test]
fn unsigned_zero_traps_after_the_first_effect_without_replaying_or_coercing() {
    let (mut vm, sink) = loaded(
        r#"
        fn note(x: uint64) -> uint64 { Io.Println(x); return x; }
        fn quotient(n: uint64, zero: uint64) -> uint64 { return note(n) / zero + note(8); }
        fn remainder(n: uint64, zero: uint64) -> uint64 { return note(n) % zero + note(9); }
        fn main() {}
    "#,
    );
    for (name, trap) in [
        ("quotient", "division by zero"),
        ("remainder", "division by zero"),
    ] {
        let error = vm
            .run_function(0, name, vec![Value::UInt(u64::MAX), Value::UInt(0)])
            .unwrap_err();
        assert!(error.iter().any(|d| d.message.contains(trap)), "{error:?}");
    }
    assert_eq!(
        vm.host().out,
        "18446744073709551615\n18446744073709551615\n"
    );
    assert_eq!(sink.snapshot().register_calls, 2);
    assert!(sink.snapshot().stack.is_empty());
}

#[test]
fn actual_narrow_signed_dispatch_uses_exact_width_and_value_tags() {
    let (mut vm, sink) = loaded(include_str!(
        "../../../tests/CheckedRegisterNarrowSigned.test.wang"
    ));
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out, "-2147483648\n");
    assert_eq!(sink.snapshot().register_calls, 8);
    assert!(matches!(
        vm.run_function(0, "sub8", vec![Value::Int(-128), Value::Int(1)])
            .unwrap(),
        Value::Int(127)
    ));
    assert_eq!(sink.snapshot().register_calls, 9);
}

#[test]
fn narrow_signed_traps_keep_checked_expression_spans_and_prior_effects() {
    let source = r#"
        fn emit16(value: int16) -> int16 { Io.Println(value); return value; }
        fn divide16(value: int16, divisor: int16) -> int16 {
            return emit16(value) / divisor + emit16(9);
        }
        fn remain16(value: int16, divisor: int16) -> int16 {
            return emit16(value) % divisor + emit16(7);
        }
        fn main() {}
    "#;
    let (mut vm, sink) = loaded(source);
    for (name, operation) in [
        ("divide16", "emit16(value) / divisor"),
        ("remain16", "emit16(value) % divisor"),
    ] {
        let start = source.find(operation).unwrap();
        let error = vm
            .run_function(0, name, vec![Value::Int(-32768), Value::Int(0)])
            .unwrap_err();
        assert!(
            error.iter().any(|d| d.message.contains("division by zero")
                && d.span == Some(wang_core::Span::new(start, start + operation.len()))),
            "{error:?}"
        );
    }
    assert_eq!(vm.host().out, "-32768\n-32768\n");
    assert_eq!(sink.snapshot().register_calls, 2);
    assert!(sink.snapshot().stack.is_empty());
}

#[test]
fn mixed_width_narrow_signed_and_noncanonical_host_values_stay_structured() {
    let (mut vm, sink) = loaded(
        r#"
        fn widen(a: int8, b: int32) -> int32 { return a + b; }
        fn cast_widen(a: int8) -> int32 { return a as int32; }
        fn keep(a: int8) -> int8 { return a; }
        fn main() {}
    "#,
    );
    assert!(matches!(
        vm.run_function(0, "widen", vec![Value::Int(-126), Value::Int(1)])
            .unwrap(),
        Value::Int(-125)
    ));
    assert!(matches!(
        vm.run_function(0, "cast_widen", vec![Value::Int(-126)])
            .unwrap(),
        Value::Int(-126)
    ));
    assert!(matches!(
        vm.run_function(0, "keep", vec![Value::Int(128)]).unwrap(),
        Value::Int(128)
    ));
    assert!(matches!(
        vm.run_function(0, "keep", vec![Value::UInt(127)]).unwrap(),
        Value::UInt(127)
    ));
    assert_eq!(sink.snapshot().register_calls, 1);
    assert!(matches!(
        vm.run_function(0, "keep", vec![Value::Int(-128)]).unwrap(),
        Value::Int(-128)
    ));
    assert_eq!(sink.snapshot().register_calls, 2);
}

#[test]
fn direct_word_leaf_keeps_argument_effects_and_profiles_every_function() {
    let fixture = include_str!("../../../tests/CheckedRegisterLeafCalls.test.wang");
    let (mut vm, sink) = loaded(fixture);
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out, "12\n");
    let state = sink.snapshot();
    assert_eq!(state.calls, 7);
    assert_eq!(state.register_calls, 3);
    assert_eq!(state.direct_register_leaf_calls, 1);
    assert!(state.stack.is_empty());
    let entries = vm.profiler().unwrap().report();
    for (name, count) in [
        ("ordered", 1),
        ("nonleaf", 1),
        ("add_leaf", 1),
        ("marked", 2),
    ] {
        let key = format!("m0::{name}");
        assert!(
            entries
                .iter()
                .any(|entry| entry.name == key && entry.calls == count),
            "{entries:?}"
        );
    }
    let watch = vm.reload_slot();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out, "12\n12\n");
    assert_eq!(sink.snapshot().register_calls, 3);
    assert_eq!(sink.snapshot().direct_register_leaf_calls, 1);
    drop(watch);
}

#[test]
fn direct_leaf_trap_preserves_trace_and_profiler_and_never_retries() {
    let source = r#"
        fn emit(value: uint16) -> uint16 { Io.Println(value); return value; }
        fn divisor(value: uint16, denom: uint16) -> uint16 {
            return value / denom;
        }
        fn outer(value: uint16, denom: uint16) -> uint16 {
            return divisor(emit(value), denom) + emit(9);
        }
        fn main() {}
    "#;
    let (mut vm, sink) = loaded(source);
    let error = vm
        .run_function(0, "outer", vec![Value::UInt(65535), Value::UInt(0)])
        .unwrap_err();
    let trap = error
        .iter()
        .find(|d| d.message.contains("division by zero"))
        .expect("numeric trap");
    let at = source.find("value / denom").unwrap();
    assert_eq!(
        trap.span,
        Some(wang_core::Span::new(at, at + "value / denom".len()))
    );
    assert_eq!(trap.notes.len(), 2, "{trap:?}");
    assert!(
        trap.notes[0].contains("in `divisor` at main.wang:7:20"),
        "{trap:?}"
    );
    assert!(
        trap.notes[1].contains("in `outer` at main.wang:1:1"),
        "{trap:?}"
    );
    assert_eq!(vm.host().out, "65535\n");
    assert_eq!(sink.snapshot().register_calls, 2);
    assert_eq!(sink.snapshot().direct_register_leaf_calls, 1);
    assert!(sink.snapshot().stack.is_empty());
    let entries = vm.profiler().unwrap().report();
    assert!(entries
        .iter()
        .any(|entry| entry.name == "m0::divisor" && entry.calls == 1));
    assert!(matches!(
        vm.run_function(0, "outer", vec![Value::UInt(65535), Value::UInt(2)])
            .unwrap(),
        Value::UInt(32776)
    ));
    assert_eq!(vm.host().out, "65535\n65535\n9\n");
    assert_eq!(sink.snapshot().direct_register_leaf_calls, 2);
}

#[test]
fn imported_and_recursive_edges_remain_boxed_without_recursive_cache_initialization() {
    let project = build_sources(
        "main.wang",
        &[
            (
                "main.wang".into(),
                r#"
            import "foreign.wang" as foreign;
            fn imported(n: int) -> int { return foreign.Next(n); }
            fn even(n: int) -> bool {
                if (n == 0) { return true; }
                return odd(n - 1);
            }
            fn odd(n: int) -> bool {
                if (n == 0) { return false; }
                return even(n - 1);
            }
            fn main() {}
        "#
                .into(),
            ),
            (
                "foreign.wang".into(),
                "fn Next(n: int) -> int { return n + 1; }".into(),
            ),
        ],
    )
    .unwrap();
    let module = project.entry;
    let sink = AnalysisSink::new();
    let mut vm = Vm::new(BufferHost::new());
    vm.attach_analysis(sink.clone());
    vm.load(project, false).unwrap();
    assert!(matches!(
        vm.run_function(module, "imported", vec![Value::Int(19)])
            .unwrap(),
        Value::Int(20)
    ));
    assert!(matches!(
        vm.run_function(module, "even", vec![Value::Int(4)])
            .unwrap(),
        Value::Bool(true)
    ));
    assert_eq!(sink.snapshot().register_calls, 7);
    assert_eq!(sink.snapshot().direct_register_leaf_calls, 0);
    assert!(sink.snapshot().stack.is_empty());
}


#[test]
fn exact_fixed_width_negation_dispatches_with_wrapping_and_one_operand_call() {
    use wang_core::{
        ast::BinOp,
        ir::{checked_scalar_register_graph, Integer, ScalarRegisterKind, ScalarRegisterOp},
        types::{IntTy, UIntTy},
    };
    const SOURCE: &str = include_str!("../../../tests/fixtures/SharedRegisterFixedWidthNegation.wang");
    let project = build_sources("main.wang", &[("main.wang".into(), SOURCE.into())]).unwrap();
    for (name, lane) in [
        ("neg_i8", Integer::Signed(IntTy::I8)),
        ("neg_i16", Integer::Signed(IntTy::I16)),
        ("neg_i32", Integer::Signed(IntTy::I32)),
        ("neg_u8", Integer::Unsigned(UIntTy::U8)),
        ("neg_u16", Integer::Unsigned(UIntTy::U16)),
        ("neg_u32", Integer::Unsigned(UIntTy::U32)),
        ("neg_u64", Integer::Unsigned(UIntTy::U64)),
        ("neg_once", Integer::Signed(IntTy::I16)),
    ] {
        let f = &project.functions[&format!("m0::{name}")];
        let graph = checked_scalar_register_graph(&project, f).expect(name);
        assert_eq!(graph.result(), ScalarRegisterKind::Integer(lane));
        let exact: Vec<_> = graph.instructions().windows(2).filter_map(|ops| match ops {
            [ScalarRegisterOp::Const(zero, 0),
             ScalarRegisterOp::Binary { operator: BinOp::Sub, width: Some(width), left, right, .. }]
             if zero == left && *width == lane => Some((*left, *right)),
            _ => None,
        }).collect();
        let [(left, right)] = exact.as_slice() else { panic!("{name}: expected one exact subtraction"); };
        for r in [left, right] {
            assert_eq!(graph.register_kinds()[r.index()], ScalarRegisterKind::Integer(lane));
        }
        let calls = graph.instructions().iter().filter(|op| matches!(op, ScalarRegisterOp::Call { .. })).count();
        assert_eq!(calls, usize::from(name == "neg_once"));
    }
    // The bare signed literal chain now narrows through the same checked
    // fixed-width register operation as the parameter cases.
    assert!(checked_scalar_register_graph(&project, &project.functions["m0::neg_literal_i8"]).is_some());

    let sink = AnalysisSink::new();
    let mut vm = Vm::new(BufferHost::new());
    vm.attach_analysis(sink.clone());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out, concat!(
        "-128\n-32768\n-2147483648\n255\n32768\n4294967295\n",
        "0\n1\n18446744073709551615\n-32768\n-32768\n-128\n"
    ));
    assert_eq!(sink.snapshot().register_calls, 11);

    let controls = r#"
        fn wide(n: int8) -> int64 { return -n; }
        fn floating(n: float64) -> float64 { return -n; }
        fn erased(n: int8) -> any { let value: int8 = -n; return value; }
    "#;
    let project = build_sources("main.wang", &[("main.wang".into(), controls.into())]).unwrap();
    for name in ["wide", "erased"] {
        assert!(checked_scalar_register_graph(&project, &project.functions[&format!("m0::{name}")]).is_none(),
            "{name}: unsupported contextual negation must not acquire register lowering");
    }
    assert!(
        checked_scalar_register_graph(&project, &project.functions["m0::floating"]).is_some(),
        "float64 unary negation uses exact F64 register lowering"
    );
    let literal = "fn wrong() -> uint8 { return -1; }";
    let errors = build_sources("main.wang", &[("main.wang".into(), literal.into())]).unwrap_err();
    assert!(errors.iter().any(|d| d.code.as_deref() == Some("E_INT_LITERAL_RANGE")
        && d.span.is_some_and(|span| &literal[span.start as usize..span.end as usize] == "-1")), "{errors:?}");
}
