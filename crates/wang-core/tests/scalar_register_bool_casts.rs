use wang_core::{
    driver::build_sources,
    ir::{checked_scalar_register_graph, Integer, ScalarRegisterKind as Kind, ScalarRegisterOp as Op},
    types::{IntTy, UIntTy},
    AnalysisSink, BufferHost, Type, Value, Vm,
};

const SOURCE: &str = include_str!("../../../tests/fixtures/SharedRegisterBoolCasts.wang");

#[test]
fn shared_bool_integer_graph_has_exact_widths_and_no_erased_or_global_inputs() {
    let project = build_sources("main.wang", &[("main.wang".into(), SOURCE.into())]).unwrap();
    let graph = |key: &str| {
        checked_scalar_register_graph(&project, &project.functions[key])
            .unwrap_or_else(|| panic!("unexpected structured fallback for {key}"))
    };
    for (key, width, expected_calls) in [
        ("m0::signed_nonzero", Integer::Signed(IntTy::I8), 0),
        ("m0::word_nonzero", Integer::Unsigned(UIntTy::U64), 1),
    ] {
        let g = graph(key);
        assert_eq!(g.result(), Kind::Bool);
        let ops = g.instructions();
        let comparisons: Vec<_> = ops.iter().filter_map(|op| match op {
            Op::Binary { dst, operator: wang_core::ast::BinOp::Ne, left, right, width: None, .. } => {
                Some((*dst, *left, *right))
            }
            _ => None,
        }).collect();
        let [(dst, left, right)] = comparisons.as_slice() else { panic!("{ops:?}"); };
        assert_eq!(g.register_kinds()[left.index()], Kind::Integer(width));
        assert_eq!(g.register_kinds()[right.index()], Kind::Integer(width));
        assert!(ops.iter().any(|op| matches!(op, Op::Const(r, 0) if r == right)));
        assert!(ops.iter().any(|op| matches!(op, Op::Return(r) if r == dst)));
        assert_eq!(ops.iter().filter(|op| matches!(op, Op::Call { .. })).count(), expected_calls);
    }
    for (key, width, expected_calls) in [
        ("m0::bool_lane", Integer::Signed(IntTy::I8), 1),
        ("m0::bool_unsigned", Integer::Unsigned(UIntTy::U16), 0),
    ] {
        let g = graph(key);
        assert_eq!(g.result(), Kind::Integer(width));
        let ops = g.instructions();
        let dst = match ops.last().unwrap() { Op::Return(dst) => *dst, other => panic!("{other:?}") };
        let definitions: Vec<_> = ops.iter().enumerate().filter_map(|(pc, op)| match op {
            Op::Const(register, bits) if *register == dst => Some((pc, *bits)),
            _ => None,
        }).collect();
        let [(zero, 0), (one, 1)] = definitions.as_slice() else { panic!("{ops:?}"); };
        assert_eq!(g.register_kinds()[dst.index()], Kind::Integer(width));
        assert_eq!(*one, *zero + 2);
        assert!(matches!(&ops[*zero + 1], Op::If { input, equals: false, target }
            if *target == *one + 1 && g.register_kinds()[input.index()] == Kind::Bool));
        assert_eq!(ops.iter().filter(|op| matches!(op, Op::Call { .. })).count(), expected_calls);
    }
    assert_eq!(project.functions["m0::erased"].ret, Type::Any);
    assert!(checked_scalar_register_graph(&project, &project.functions["m0::erased"]).is_none(),
        "erased any result must keep the structured fallback");
    let global = checked_scalar_register_graph(&project, &project.functions["m0::global_nonzero"])
        .expect("global read can be represented in a verified scalar graph");
    assert!(global.instructions().iter().any(|op| matches!(op, Op::GlobalGet { .. })));
    assert!(!global.instructions().iter().any(|op| matches!(op, Op::Call { .. })));
}

#[test]
fn shared_bool_integer_vm_dispatch_has_exact_bits_and_evaluates_once() {
    let project = build_sources("main.wang", &[("main.wang".into(), SOURCE.into())]).unwrap();
    let sink = AnalysisSink::new();
    let mut vm = Vm::new(BufferHost::new());
    vm.attach_analysis(sink.clone());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out, "shared bool/int: exact width, once\n");
    let state = sink.snapshot();
    // Actual dispatch, not a graph-discovery count: main and the six
    // side-effecting callees remain structured. Each conversion helper is
    // register-dispatched with the runtime's ordinary scalar argument checks.
    assert_eq!((state.register_calls, state.calls), (10, 17));
    assert!(state.stack.is_empty());
    assert!(matches!(vm.run_function(0, "erased", vec![Value::UInt(1u64 << 63)]).unwrap(),
        Value::Bool(true)));
    assert!(matches!(vm.run_function(0, "global_nonzero", vec![]).unwrap(), Value::Bool(true)));
    assert_eq!(sink.snapshot().register_calls, 10, "unsupported inputs retain their existing tier");
}
