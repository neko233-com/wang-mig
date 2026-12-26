use wang_core::{
    driver::build_sources,
    ir::{executable_body, MatchPlan, PatternPlan, Statement},
    BufferHost, Value, Vm,
};

const FIXTURE: &str = include_str!("../../../tests/B05PrivateNamedPayloadEnums.test.wang");
const MOTION: &str = "enum Motion { Idle(), Move(int32) }";

#[test]
fn named_enum_cases_are_checked_words_in_real_vm_flow() {
    let project = build_sources("main.wang", &[("main.wang".into(), FIXTURE.into())]).unwrap();
    let module = project.entry;
    let advance = &project.functions[&format!("m{module}::advance")];
    let body = executable_body(&project, advance).unwrap().unwrap();
    let Statement::Return(Some(expr)) = &body.instructions[0].op else {
        panic!("expected checked match return");
    };
    let matched = MatchPlan::checked(expr, &project.resolutions).unwrap();
    let arms = matched
        .arms()
        .map(|arm| {
            let PatternPlan::PayloadCase(case, binding) = arm.pattern else {
                panic!("expected checked nominal case instead of the source call");
            };
            assert_eq!(case.enum_key(), format!("m{module}::Motion"));
            (case.ordinal(), binding, arm.guard.is_some())
        })
        .collect::<Vec<_>>();
    assert_eq!(
        arms,
        [
            (0, None, false),
            (1, Some("ticks"), true),
            (1, None, false),
            (2, None, false),
            (3, Some("ticks"), false)
        ]
    );
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out, "-1\n0\n1\n-2\n11212\n");
    let errors = vm
        .run_function(module, "score", vec![Value::Int(0)])
        .unwrap_err();
    assert!(
        errors
            .iter()
            .any(|d| d.message.contains("checked Wang source call")),
        "{errors:?}"
    );
}

#[test]
fn named_enum_escape_and_same_shape_identity_are_rejected() {
    for (body, needle) in [
        ("let v:any = Motion.Idle();", "type mismatch"),
        ("let v = Motion.Idle() as int64;", "cast"),
        ("let v = 1 as Motion;", "cast"),
        ("let v = [Motion.Idle()];", "named payload enums"),
        ("let v: List<Motion> = [];", "named payload enums"),
        ("Io.Println(Motion.Move(7));", "named payload arguments"),
        ("let v = Motion.Move(7); let n = \"{v}\";", "cannot be interpolated"),
        ("let v = Other.Move(7); let m: Motion = v;", "type mismatch"),
        ("let v = Motion.Move(7); let w = v == v;", "instead of comparing"),
        ("let v = Option.Some(Motion.Move(7));", "requires bool"),
        ("let code:int16=7; let v = Motion.Move(code);", "exact int32"),
        ("let v = Motion.Move(2147483648);", "does not fit"),
        ("let chosen = dispatch;", "cannot be used as callable values"),
        ("wang func worker(Motion.Idle());", "task slots"),
        ("Task.Launch(worker, Motion.Idle());", "named payload"),
        ("let v = match (Motion.Idle()) { Other.Idle() => 0, _ => 1 };", "this exact enum"),
        ("let v = match (Motion.Idle()) { Motion.Idle() => 0, Motion.Move(t) if (t > 0) => 1 };", "Motion.Move"),
        ("let v = match (Motion.Idle()) { Motion.Idle() => 0, Motion.Idle() => 2, Motion.Move(_) => 1 };", "unreachable match arm"),
        ("let v = match (Motion.Idle()) { Motion.Idle() => 0, Motion.Move(1) => 1, _ => 2 };", "one payload binding"),
    ] {
        let source = format!("{MOTION} enum Other {{ Idle(), Move(int32) }} fn dispatch(v: Motion)->Motion {{ return v; }} fn worker(v:Motion) {{ }} fn main() {{ {body} }}");
        let diagnostics=build_sources("main.wang",&[("main.wang".into(),source.clone())]).unwrap_err();
        assert!(diagnostics.iter().any(|d| d.message.contains(needle)), "{source}: {diagnostics:?}");
    }
}

#[test]
fn named_enum_declarations_and_public_or_stored_exposure_are_closed() {
    for source in [
        "enum Motion { Empty(), Move(int64) }",
        "enum Motion { Empty(), Move(int32), Code=1 }",
        "enum Motion { Empty(), Rest() }",
        "enum Motion { Move(int32), Dash(int32) }",
        "enum Motion { Empty(), Empty(int32) }",
        "enum Option { Empty(), Move(int32) }",
    ] {
        let diagnostics =
            build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap_err();
        assert!(
            diagnostics
                .iter()
                .any(|d| d.severity == wang_core::source::Severity::Error),
            "{source}: {diagnostics:?}"
        );
    }
    for tail in [
        "pub fn expose(p:Motion, borrowed:string)->Motion {return p;}",
        "async fn expose(p:Motion) {}",
        "@NoAlloc fn frame() -> int32 { let v = Motion.Idle(); return 0; }",
        "let stored:Motion = Motion.Idle();",
        "class State { current:Motion; }",
        "fn generic<T>(p:Motion, t:T) {}",
    ] {
        let source = format!("{MOTION} {tail} fn main() {{}}");
        let diagnostics =
            build_sources("main.wang", &[("main.wang".into(), source.clone())]).unwrap_err();
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E_PAYLOAD_ENUM_CONTEXT")),
            "{source}: {diagnostics:?}"
        );
    }
}

#[test]
fn private_named_payload_types_do_not_cross_module_boundaries() {
    let diagnostics = build_sources("main.wang", &[
        ("main.wang".into(), r#"import "motion.wang" as game; fn main() { let mode: game.motion = game.motion.Idle(); }"#.into()),
        ("motion.wang".into(), "enum motion { Idle(), Move(int32) }".into()),
    ]).unwrap_err();
    assert!(
        diagnostics.iter().any(|d| {
            d.code.as_deref() == Some("E_PAYLOAD_ENUM_CONTEXT")
                && d.message.contains("defining module")
        }),
        "{diagnostics:?}"
    );
}

#[test]
fn narrow_payload_enum_widths_check_ranges_and_reject_other_payloads() {
    for valid in [
        "enum E { Empty(), A(int8) } fn main() { let v = E.A(-128); let _n = match (v) { E.A(x) => x as int32, E.Empty() => 0 }; }",
        "enum E { Empty(), A(int16) } fn main() { let v = E.A(32767); let _n = match (v) { E.A(x) => x as int32, E.Empty() => 0 }; }",
        "enum E { Empty(), A(uint8) } fn main() { let v = E.A(255); let _n = match (v) { E.A(x) => x as int32, E.Empty() => 0 }; }",
        "enum E { Empty(), A(uint16) } fn main() { let v = E.A(65535); let _n = match (v) { E.A(x) => x as int32, E.Empty() => 0 }; }",
    ] {
        build_sources("main.wang", &[("main.wang".into(), valid.into())])
            .unwrap_or_else(|errors| panic!("{valid}: {errors:?}"));
    }
    for invalid in [
        "enum E { Empty(), A(int8) } fn main() { let v = E.A(128); }",
        "enum E { Empty(), A(int8) } fn main() { let v = E.A(-129); }",
        "enum E { Empty(), A(int16) } fn main() { let v = E.A(32768); }",
        "enum E { Empty(), A(uint8) } fn main() { let v = E.A(256); }",
        "enum E { Empty(), A(uint16) } fn main() { let v = E.A(65536); }",
        "enum E { Empty(), A(int64) } fn main() {}",
        "enum E { Empty(), A(uint64) } fn main() {}",
        "enum E { Empty(), A(float32) } fn main() {}",
        "enum E { Empty(), A(string) } fn main() {}",
    ] {
        let diagnostics = build_sources("main.wang", &[("main.wang".into(), invalid.into())])
            .expect_err("invalid narrow payload enum must be rejected");
        assert!(diagnostics.iter().any(|d| d.code.as_deref() == Some("E_PAYLOAD_ENUM_DECL")
            || d.code.as_deref() == Some("E_PAYLOAD_ENUM_VALUE")
            || d.code.as_deref() == Some("E_PAYLOAD_ENUM_CASE")
            || d.message.contains("does not fit")), "{invalid}: {diagnostics:?}");
    }
}
