//! Only the correctly initialized query is loaded. Rejections are checker-only.
use std::sync::Arc;
use wang_core::driver::build_sources;
use wang_core::{BufferHost, CheckedProject, Diagnostic, Value, Vm};

fn check(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

#[test]
fn earlier_function_slot_supplies_the_queried_predicate() {
    let project = check(
        r#"
let predicate = positive;
let observed = inspect();
fn inspect() -> int32 {
    let rows = [0, 1, 2];
    return rows.Count(predicate);
}
fn positive(value: int32) -> bool { return value > 0; }
fn main() {}
"#,
    )
    .unwrap();
    let entry = project.entry;
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert!(matches!(
        vm.globals().get(&format!("m{entry}::predicate")),
        Some(Value::Fn(target)) if target.module == entry && target.name == "positive"
    ));
    assert!(matches!(
        vm.globals().get(&format!("m{entry}::observed")),
        Some(Value::Int(2))
    ));
}

fn early_read(source: &str, reader: &str) {
    let issues = check(source).unwrap_err();
    assert_eq!(issues.len(), 1, "{issues:?}");
    let issue = &issues[0];
    assert_eq!(issue.code.as_deref(), Some("E_GLOBAL_INIT_ORDER"), "{issue:?}");
    let span = issue.span.unwrap();
    assert_eq!(span.start as usize, source.find("inspect()").unwrap());
    assert_eq!(&source[span.start as usize..span.end as usize], "inspect()");
    let file = issue.file.as_ref().unwrap();
    let (line, column) = file.line_col(source.rfind("predicate").unwrap() as u32);
    assert!(issue.notes[0].starts_with(&format!("read in `{reader}` at ")));
    assert!(issue.notes[0].ends_with(&format!(":{line}:{column}")));
    assert!(issue.notes[1].starts_with("`predicate` has no valid default;"));
    assert!(issue.notes[1].ends_with(":2:1"));
}

#[test]
fn copying_a_later_slot_already_requires_a_value() {
    early_read(
        "let observed = inspect();
let predicate = positive;
fn inspect() -> int32 { return read_slot(); }
fn read_slot() -> int32 { let saved = predicate; return 7; }
fn positive(value: int32) -> bool { return value > 0; }
fn main() {}",
        "read_slot",
    );
}

#[test]
fn even_an_empty_query_evaluates_its_argument() {
    early_read(
        "let observed = inspect();
var predicate = accepts;
fn inspect() -> int32 { return List.New().Count(predicate); }
fn accepts(value: any) -> bool { return true; }
fn main() {}",
        "inspect",
    );
}

#[test]
fn skipped_and_shadowed_reads_or_holding_a_function_are_not_calls() {
    check(
        r#"
let saved = reads;
let observed = inspect();
let predicate = positive;
let later_src = b"ok";
let later: memview = later_src.View();
fn inspect() -> int32 {
    let unused = saved;
    let rows = [0, 1, 2];
    if (false && rows.Any(predicate)) { return 0; }
    let predicate = positive;
    return rows.Count(predicate);
}
fn positive(value: int32) -> bool { return value > 0; }
fn reads(value: int32) -> bool { return value == later.Len(); }
fn main() {}
"#,
    )
    .unwrap();
}

#[test]
fn direct_forward_reference_still_requires_a_known_type() {
    let source = "let copy = predicate;
let predicate = positive;
fn positive(value: int32) -> bool { return value > 0; }
fn main() {}";
    let issues = check(source).unwrap_err();
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert_eq!(issues[0].code.as_deref(), Some("E_GLOBAL_INFERENCE"));
    let span = issues[0].span.unwrap();
    assert_eq!(span.start as usize, source.find("predicate").unwrap());
    assert_eq!(&source[span.start as usize..span.end as usize], "predicate");
}
