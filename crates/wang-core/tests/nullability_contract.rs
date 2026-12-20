//! Acceptance tests for the `nullability` foundation contract:
//! defaults are non-null, `Option<T>` models absence, and a required
//! binding must be determinately initialized on every incoming edge before it
//! is read. Negatives pin branch fall-through, zero-iteration loops and
//! unfinished construction; positives pin legal unwrap and optional return.
use std::sync::Arc;

use wang_core::{
    driver::build_sources, BufferHost, CheckedProject, Diagnostic, Vm,
};

fn checked(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

fn reject_code(source: &str, code: &str) -> Diagnostic {
    let errors = checked(source).expect_err("{source} must reject");
    errors
        .iter()
        .find(|d| d.code.as_deref() == Some(code))
        .cloned()
        .unwrap_or_else(|| panic!("{source}: expected {code}, got {errors:?}"))
}

fn reject_message(source: &str, message: &str) -> Diagnostic {
    let errors = checked(source).expect_err("{source} must reject");
    errors
        .iter()
        .find(|d| d.message.contains(message))
        .cloned()
        .unwrap_or_else(|| panic!("{source}: expected `{message}`, got {errors:?}"))
}

#[test]
fn branch_fallthrough_read_of_required_global_is_rejected() {
    let source = r#"
class Data { n: int32; }
var flag: bool = true;
var a: Data = boot();
fn boot() -> Data {
    if (flag) { return new Data { n: 1 }; }
    return a;
}
fn main() { Io.Println(a.n); }
"#;
    let diagnostic = reject_code(source, "E_GLOBAL_INIT_ORDER");
    assert!(
        diagnostic.notes.iter().any(|note| note.contains("a")),
        "{diagnostic:?}"
    );
}

#[test]
fn zero_iteration_loop_read_of_required_global_is_rejected() {
    for body in [
        "for i in 0..0 { return new Data { n: 1 }; } return a;",
        "while (false) { return new Data { n: 1 }; } return a;",
    ] {
        let source = format!(
            "class Data {{ n: int32; }} var a: Data = boot(); fn boot() -> Data {{ {body} }} fn main() {{ Io.Println(a.n); }}"
        );
        let diagnostic = reject_code(&source, "E_GLOBAL_INIT_ORDER");
        assert!(
            diagnostic.notes.iter().any(|note| note.contains("a")),
            "{diagnostic:?}"
        );
    }
}

#[test]
fn unfinished_construction_is_rejected_before_execution() {
    for (source, message) in [
        (
            "class Data { first: int32; second: int32; } fn main() { let d = new Data { first: 1 }; }",
            "missing field `second`",
        ),
        (
            "class Data { first: int32; second: int32; } fn main() { let d = new Data { first: 1, first: 2, second: 3 }; }",
            "field `first` is initialized more than once",
        ),
        (
            "class Data { first: int32; second: int32; } fn main() { let d = new Data { first: 1, absent: 3 }; }",
            "has no field `absent`",
        ),
        (
            "class Data { first: int32; second: int32; } fn main() { let d = new Data { first: 1, second: false }; }",
            "type mismatch",
        ),
    ] {
        reject_message(source, message);
    }
}

#[test]
fn optional_payload_and_match_shape_mismatches_are_rejected() {
    // A Some payload cannot carry the wrong concrete type.
    reject_message("fn f() -> Option<int32> { return Option.Some(true); }", "type mismatch");
    // A non-Option value cannot be implicitly converted into an Option return.
    reject_code("fn f() -> Option<int32> { return 7; }", "E_OPTION_CONTEXT");
    // An Option match must cover the None variant.
    reject_code(
        "fn f(v: Option<int32>) -> int32 { return match (v) { Option.Some(x) => x }; }",
        "E_MATCH_MISSING",
    );
}

#[test]
fn legal_unwrap_and_optional_return_execute_on_the_vm() {
    let source = r#"
fn pick(present: bool) -> Option<int32> {
    if (present) { return Option.Some(7); }
    return Option.None();
}
fn main() {
    let a = pick(true);
    let none: Option<int32> = Option.None();
    let b = pick(false);
    let n = match (a) { Option.Some(x) => x, Option.None() => 0 };
    AssertEq(n, 7);
    Assert(b == none);
    Assert(a == Option.Some(7));
    Io.Println("unwrap and optional return ok");
}
"#;
    let program = checked(source).expect("positive optional program checks");
    let mut vm = Vm::new(BufferHost::new());
    vm.load(program, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "unwrap and optional return ok\n");
}

#[test]
fn optional_return_both_variants_round_trip_equality() {
    let source = r#"
fn pick(present: bool) -> Option<int32> {
    if (present) { return Option.Some(7); }
    return Option.None();
}
fn classify(value: Option<int32>) -> int32 {
    return match (value) {
        Option.Some(x) => x,
        Option.None() => -1,
    };
}
fn main() {
    AssertEq(classify(pick(true)), 7);
    AssertEq(classify(pick(false)), -1);
    let none: Option<int32> = Option.None();
    Assert(pick(false) == none);
    Assert(pick(true) != none);
    Io.Println("optional variants round trip");
}
"#;
    let program = checked(source).expect("optional variants check");
    let mut vm = Vm::new(BufferHost::new());
    vm.load(program, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "optional variants round trip\n");
}
