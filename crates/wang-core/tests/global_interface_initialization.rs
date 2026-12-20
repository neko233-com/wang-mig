//! Pure source checking only: rejected initializers must never be evaluated.
use wang_core::{driver::build_sources, Diagnostic};

const HEALTHY: &str = include_str!("../../../tests/F2GlobalInterfaceRead.test.wang");

fn order_error(source: &str, at: &str) -> Diagnostic {
    let mut issues =
        build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap_err();
    assert_eq!(issues.len(), 1, "{issues:?}");
    let issue = issues.pop().unwrap();
    assert_eq!(issue.code.as_deref(), Some("E_GLOBAL_INIT_ORDER"));
    let span = issue.span.unwrap();
    assert_eq!(&source[span.start as usize..span.end as usize], at);
    issue
}

#[test]
fn only_the_selected_implementation_is_reached_before_the_view() {
    build_sources("main.wang", &[("main.wang".into(), HEALTHY.into())])
        .expect("the early receiver never reads later");
    let switched = HEALTHY.replace("new Eager { bias: 10 }", "new Deferred { bias: 10 }");
    let issue = order_error(&switched, "ready.sample(2)");
    assert!(issue.notes[0].contains("read in `Deferred.sample` at "));
    assert!(issue.notes[1].contains("`later` has no valid default"));
}

#[test]
fn stable_alias_chain_reaches_the_actual_reader_through_a_helper() {
    let source = HEALTHY.replace(
        "let early = ready.sample(2);",
        "fn inspect() -> int32 { return replica.sample(2); }\nlet early = inspect();",
    );
    let issue = order_error(&source, "inspect()");
    assert!(issue.notes[0].contains("read in `Deferred.sample` at "));
    assert!(issue.notes[1].contains("`later` has no valid default"));
}

#[test]
fn operands_still_win_before_reading_inside_the_implementation() {
    let argument = HEALTHY.replace(
        "let early = ready.sample(2);",
        "let early = replica.sample(input.Len());\nlet view_backing = b\"x\"; let input: memview = view_backing.View();",
    );
    let issue = order_error(&argument, "input");
    assert!(issue.notes[0].contains("`input` has no valid default"));

    let receiver = HEALTHY.replace(
        "let early = ready.sample(2);",
        "let early = future.sample(1);\nlet future: Reader = replica;",
    );
    let issue = order_error(&receiver, "future");
    assert!(issue.notes[0].contains("`future` has no valid default"));
}

#[test]
fn qualified_globals_skipped_calls_and_rebound_receivers_are_not_other_edges() {
    let source = r#"
import "peer.wang" as peer;
interface Reader { fn sample() -> int32; }
class Deferred implements Reader {
    bias: int32;
    fn sample() -> int32 { return self.bias + later.Len(); }
}
let selected: Reader = new Deferred { bias: 0 };
let replica = peer.selected;
let early = replica.sample();
let skipped = false && selected.sample() > 0;
var current: Reader = selected;
let reset = choose();
let later_src = b"ab";
let later: memview = later_src.View();
class Eager implements Reader {
    bias: int32;
    fn sample() -> int32 { return self.bias; }
}
fn choose() -> int32 {
    current = new Eager { bias: 10 };
    return current.sample();
}
fn main() {}
"#;
    let peer = r#"
pub interface Reader { fn sample() -> int32; }
class Deferred implements Reader {
    bias: int32;
    fn sample() -> int32 { return self.bias; }
}
pub let selected: Reader = new Deferred { bias: 10 };
"#;
    build_sources(
        "main.wang",
        &[
            ("main.wang".into(), source.into()),
            ("peer.wang".into(), peer.into()),
        ],
    )
    .expect("same short names, skipped dispatch and a mutable binding do not prove the local class");
}


const READONLY_FIELD: &str = include_str!("../../../tests/fixtures/ColdReadonlyInterfaceField.wang");

#[test]
fn cold_readonly_interface_field_uses_its_checked_slot_and_actual_method() {
    use wang_core::{BufferHost, Vm};
    let project = build_sources("main.wang", &[("main.wang".into(), READONLY_FIELD.into())]).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out, "14\n15\n57\n");

    for (before, after, root) in [
        ("holder.reader.sample(1)", "holder.spare.sample(1)", "holder.spare.sample(1)"),
        ("holder.reader.sample(2)", "holder.spare.sample(2)", "through_helper()"),
    ] {
        let source = READONLY_FIELD.replacen(before, after, 1);
        let error = order_error(&source, root);
        assert!(error.notes[0].contains("read in `Deferred.sample` at "));
        assert!(error.notes[1].contains("`later` has no valid default"));
    }
}

#[test]
fn readonly_interface_field_keeps_holder_and_argument_readiness_first() {
    let regular = "let direct = holder.reader.sample(1);";
    let constructor = "let holder = new Holder { spare: new Deferred { bias: 50 }, reader: new Early { bias: 10 } };";
    let before = READONLY_FIELD.replace(regular, "").replace(constructor,
        &format!("let direct = holder.spare.sample(1);\n{}", constructor.replacen("let holder =", "let holder: Holder =", 1)));
    let error = order_error(&before, "holder");
    assert!(error.notes[0].contains("`holder` has no valid default"));

    let before_argument = READONLY_FIELD.replacen(regular,
        "let direct = holder.spare.sample(future.Len());\nlet backing_x = b\"x\"; let future: memview = backing_x.View();", 1);
    let error = order_error(&before_argument, "future");
    assert!(error.notes[0].contains("`future` has no valid default"));

    let replacement = format!("{READONLY_FIELD}\nfn overwrite() {{ holder.reader = new Deferred {{ bias: 2 }}; }}");
    let errors = build_sources("main.wang", &[("main.wang".into(), replacement)]).unwrap_err();
    assert!(errors.iter().any(|error| error.message.contains("field `reader` is readonly")), "{errors:?}");
}
