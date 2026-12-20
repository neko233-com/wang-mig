//! Only the fully initialized Count/Map program is loaded in the VM.
use std::sync::Arc;
use wang_core::driver::build_sources;
use wang_core::{BufferHost, CheckedProject, Diagnostic, Vm};

fn check(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

fn order(source: &str, reader: &str, slot: &str) {
    let issues = check(source).unwrap_err();
    assert_eq!(issues.len(), 1, "{issues:?}");
    let issue = &issues[0];
    assert_eq!(issue.code.as_deref(), Some("E_GLOBAL_INIT_ORDER"));
    let span = issue.span.unwrap();
    assert_eq!(span.start as usize, source.find("probe()").unwrap());
    assert_eq!(&source[span.start as usize..span.end as usize], "probe()");
    assert!(issue.notes[0].starts_with(&format!("read in `{reader}` at ")), "{issue:?}");
    assert!(issue.notes[1].starts_with(&format!("`{slot}` has no valid default;")), "{issue:?}");
}

#[test]
fn ready_source_callbacks_drive_count_and_map() {
    let main = r#"
import "predicates.wang" as p;
let count_ref = p.Counter;
let map_ref = translate;
let frozen = map_ref;
let observed = count_rows();
let mapped = map_rows();

fn count_rows() -> int32 {
    let contents: List<int32> = [1, 2, 3];
    let rows: ReadOnlyList<int32> = contents;
    let copy = count_ref;
    return rows.Count(copy);
}

fn translate(value: int32) -> int32 { return value + 1; }

fn map_rows() -> int32 {
    let rows: List<int32> = [9, 40];
    let projected = rows.Map(frozen);
    return projected.Get(1);
}

fn main() {
    Io.Println(observed);
    Io.Println(mapped);
}
"#;
    let predicates = r#"
let minimum_src = b"x";
let minimum: memview = minimum_src.View();
let local = accepts;
pub let Counter = local;
fn accepts(value: int32) -> bool { return value > minimum.Len(); }
"#;
    let project = build_sources("main.wang", &[
        ("main.wang".into(), main.into()),
        ("predicates.wang".into(), predicates.into()),
    ]).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "2\n41\n");
}

#[test]
fn invoking_an_earlier_global_alias_exposes_the_actual_reader() {
    for (ret, result, query) in [
        ("bool", "later.Len() > item", "return rows.Count(copy);"),
        ("int32", "later.Len() + item", "let mapped = rows.Map(copy); return mapped.Get(0);"),
    ] {
        let source = format!(r#"
let registered = reader;
let selection = registered;
let observed = probe();
let later_src = b"ready";
let later: memview = later_src.View();
fn reader(item: int32) -> {ret} {{ return {result}; }}
fn probe() -> int32 {{
    let rows: List<int32> = [1, 2];
    let copy = selection;
    {query}
}}
fn main() {{}}
"#);
        order(&source, "reader", "later");
    }
}

#[test]
fn unready_callback_operand_wins_before_its_body() {
    let source = r#"
let observed = probe();
let registered = reader;
let later_src = b"ready";
let later: memview = later_src.View();
fn reader(item: any) -> bool { return later.Len() > 0; }
fn probe() -> int32 {
    let rows: List<int32> = [1, 2];
    return rows.Count(registered);
}
fn main() {}
"#;
    order(source, "probe", "registered");
    // No callback runs for this receiver, but its argument must still load.
    order(&source.replace("rows.Count(registered)", "List.New().Count(registered)"), "probe", "registered");
}

#[test]
fn holding_the_value_and_proven_no_invoke_do_not_add_an_edge() {
    check(r#"
let registered = reader;
let observed = probe();
let later_src = b"ready";
let later: memview = later_src.View();
fn reader(item: any) -> bool { return later.Len() > 0; }
fn probe() -> int32 {
    let copy = registered;
    let ignored = List.New().Count(copy);
    let rows: List<int32> = [1, 2];
    if (false && rows.Any(copy)) { return 0; }
    return rows.Count();
}
fn main() {}
"#).unwrap();
}

#[test]
fn an_unproven_mutable_source_is_refused_until_required_slots_are_ready() {
    let source = r#"
var selected = reader;
let observed = probe();
let later_src = b"ready";
let later: memview = later_src.View();
fn reader(item: int32) -> bool { return later.Len() > item; }
fn safe(item: int32) -> bool { return item > 0; }
fn probe() -> int32 {
    selected = safe;
    let rows: List<int32> = [1, 2];
    let copy = selected;
    return rows.Count(copy);
}
fn main() {}
"#;
    let errors = check(source).unwrap_err();
    let [issue] = errors.as_slice() else { panic!("{errors:?}") };
    assert_eq!(issue.code.as_deref(), Some("E_GLOBAL_INIT_UNPROVEN_CALL"));
    let span = issue.span.unwrap();
    assert_eq!(&source[span.start as usize..span.end as usize], "probe()");
    assert!(issue.notes[0].contains("unproven call in `probe`"));
    let ready = source.replace(
        "let observed = probe();\nlet later_src = b\"ready\";\nlet later: memview = later_src.View();",
        "let later_src = b\"ready\";\nlet later: memview = later_src.View();\nlet observed = probe();",
    );
    assert_ne!(ready, source);
    check(&ready).unwrap();
}

const MATCHED_CALLBACK: &str = r#"
let observed = probe();
let later_src = b"ready";
let later: memview = later_src.View();
fn late(value: any) -> bool { return later.Len() > 0; }
fn safe(value: any) -> bool { return true; }
fn probe() -> int32 {
    let rows: List<int32> = [1, 2];
    var pick = false;
    pick = true;
    let saved = match (pick) { true => late, false => safe };
    let alias = match (true) { true => saved, false => safe };
    rows.QUERY(alias);
    return 1;
}
fn main() {}
"#;

#[test]
fn finite_callback_alternatives_follow_the_callable_value_through_immutable_aliases() {
    for method in ["Where", "Map", "Any", "All", "Count", "First"] {
        let src = MATCHED_CALLBACK.replace("QUERY", method);
        order(&src, "late", "later");
    }
    let immediate = MATCHED_CALLBACK.replace(
        "rows.QUERY(alias)",
        "rows.Count(match (pick) { true => late, false => safe })",
    );
    order(&immediate, "late", "later");

    // The unknown mutable guard can fail; the trailing wildcard then
    // supplies a real call target even for a constant subject.
    let fallback = MATCHED_CALLBACK.replace(
        "match (pick) { true => late, false => safe }",
        "match (true) { true if (!pick) => safe, _ => late }",
    ).replace("QUERY", "Count");
    order(&fallback, "late", "later");
}

#[test]
fn finite_callback_choices_keep_unreachable_and_noninvoked_bodies_lazy() {
    let src = MATCHED_CALLBACK.replace("QUERY", "Count");
    for choice in [
        "match (false) { true => late, false => safe }",
        "match (pick) { true if (false) => late, _ => safe }",
        "match (pick) { true if (true) => safe, false => safe, _ => late }",
    ] {
        let control = src.replace("match (pick) { true => late, false => safe }", choice);
        check(&control).unwrap_or_else(|issues| panic!("{choice}: {issues:?}"));
    }
    let empty = src.replace("rows.Count(alias)", "List.New().Count(alias)");
    check(&empty).unwrap();
    let held = src.replace("rows.Count(alias);", "let unused = alias;");
    check(&held).unwrap();

    let ready = src.replace(
        "let observed = probe();\nlet later_src = b\"ready\";\nlet later: memview = later_src.View();",
        "let later_src = b\"ready\";\nlet later: memview = later_src.View();\nlet observed = probe();",
    );
    assert_ne!(ready, src);
    check(&ready).unwrap();
}
