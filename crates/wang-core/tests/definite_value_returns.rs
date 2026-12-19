use std::sync::Arc;
use wang_core::{driver::build_sources, BufferHost, CheckedProject, Diagnostic, Vm};

fn check(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

#[test]
fn complete_class_and_option_paths_return_real_values() {
    let project = check(include_str!("../../../tests/DefiniteValueReturns.test.wang")).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "7\n9\n0\n-1\n4\n3\n0\n");
}

#[test]
fn proven_paths_compose_with_outer_fallbacks_and_lexical_blocks() {
    for body in [
        "if (true) { return 1; }",
        "if (false && flag) { let n = 2; } else { return 3; }",
        "if (flag) { return 1; } { if (!false) { return 2; } }",
        "while (true) { if (false) { break; } if (flag) { return 1; } return 2; }",
        "for i in 0..2 { return 1; }",
        "while (true) { if (flag) { break; } return 1; } if (true) { return 2; }",
        "if (true) { while (false) { continue; } return 2; }",
        // Existing unconditional return remains sufficient even when a loop
        // above it would be out of scope for the supplemental proof.
        "while (flag) { break; } return 3;",
    ] {
        let source = format!("fn choose(flag: bool) -> int32 {{ {body} }}");
        check(&source).unwrap_or_else(|errors| panic!("{source}: {errors:?}"));
    }
}

// Static controls only: no execution of incomplete or potentially divergent bodies.
#[test]
fn later_returns_cannot_hide_loop_exits_or_unproved_conditions() {
    const SIGNATURE: &str = "fn choose(flag: bool) -> int32";
    for body in [
        "if (flag) { return 1; }",
        "if (flag || true) { return 1; }", // no inference from a right operand alone
        "if (false) { return 1; }",
        "while (false) { return 1; }",
        "while (flag) { return 1; }",
        "for i in 0..0 { return 1; }",
        "while (true) {}",
        "while (true) { if (flag) { return 1; } }",
        "while (true) { if (flag) { { break; } } return 2; }",
        "while (true) { if (flag) { continue; } return 2; }",
        "while (true) { while (true) { break; } if (flag) { break; } return 3; }",
        "while (true) { while (true) { continue; } return 3; }",
    ] {
        let source = format!("{SIGNATURE} {{ {body} }}");
        let errors = check(&source).expect_err(&source);
        let issue = errors.iter().find(|d| d.message.contains("may reach the end without returning"))
            .unwrap_or_else(|| panic!("{source}: {errors:?}"));
        let span = issue.span.unwrap();
        assert_eq!(&source[span.start as usize..span.end as usize], SIGNATURE);
    }
}

#[test]
fn skipped_code_still_checks_fields_returns_and_match_coverage() {
    for (source, message, offending) in [
        (
            "class Item { n: int32; s: int32; } fn read() -> Item { \
             if (false) { return new Item { n: 1 }; } if (true) { return new Item { n: 2, s: 3 }; } }",
            "missing field `s`", "new Item { n: 1 }",
        ),
        (
            "fn read() -> int32 { if (false) { return true; } if (true) { return 1; } }",
            "type mismatch", "true",
        ),
        (
            "fn read() -> int32 { while (true) { if (false) { return; } return 1; } }",
            "expected a return value", "return;",
        ),
    ] {
        let errors = check(source).expect_err(source);
        assert!(errors.iter().any(|d| d.message.contains(message) && d.span.is_some_and(|s| {
            &source[s.start as usize..s.end as usize] == offending
        })), "{source}: {errors:?}");
    }
    let source = "fn read(v: Option<int32>) -> int32 { if (false) { \
                  return match (v) { Option.Some(n) => n }; } if (true) { return 1; } }";
    let errors = check(source).expect_err(source);
    assert!(errors.iter().any(|d| d.code.as_deref() == Some("E_MATCH_MISSING")));
}

#[test]
fn method_async_and_specialization_contracts_are_not_widened() {
    for source in [
        "class Item { n: int32; fn read() -> int32 { if (true) { return self.n; } } }",
        "async fn read() -> int32 { if (true) { return 1; } }",
    ] {
        let errors = check(source).expect_err(source);
        assert!(errors.iter().any(|d| d.message.contains("may reach the end without returning")),
            "{source}: {errors:?}");
    }
    let source = "@Specialize fn keep<T>(x: T, flag: bool) -> T { if (flag) { return x; } }";
    let errors = check(source).expect_err(source);
    assert!(errors.iter().any(|d| d.code.as_deref() == Some("E_GENERIC_DECL")), "{errors:?}");
}
