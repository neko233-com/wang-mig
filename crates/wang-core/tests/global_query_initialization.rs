//! Query invocations, not bare references, participate in global readiness.
use wang_core::{driver::build_sources, Diagnostic};

fn diagnostics(source: &str) -> Vec<Diagnostic> {
    build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap_err()
}

fn assert_order(source: &str, root: &str, reader: &str) {
    let issues = diagnostics(source);
    assert_eq!(issues.len(), 1, "{source}: {issues:?}");
    let issue = &issues[0];
    assert_eq!(issue.code.as_deref(), Some("E_GLOBAL_INIT_ORDER"));
    let span = issue.span.unwrap();
    assert_eq!(&source[span.start as usize..span.end as usize], root);
    assert!(issue.notes[0].contains(&format!("read in `{reader}` at ")));
    assert!(issue.notes[1].contains("`later` has no valid default"));
}

#[test]
fn each_named_query_callback_can_observe_a_required_global() {
    for method in ["Where", "Map", "Any", "All", "Count", "First"] {
        let query = format!("items.{method}(matches_size)");
        let source = format!(
            r#"
let items: [int32] = [1, 2];
let observed = {query};
let later_src = b"ok";
let later: memview = later_src.View();
fn matches_size(value: int32) -> bool {{ return value == later.Len(); }}
fn main() {{}}
"#
        );
        assert_order(&source, &query, "matches_size");
    }
}

#[test]
fn transitive_query_preserves_the_root_call_and_actual_reader() {
    for receiver in ["List<int32>", "ReadOnlyList<int32>"] {
        let source = format!(
            r#"
let observed = inspect();
let later_src = b"ok";
let later: memview = later_src.View();
fn inspect() -> int32 {{
    let items: List<int32> = [1, 2];
    let rows: {receiver} = items;
    return rows.Count(select_row);
}}
fn select_row(id: int32) -> bool {{ return id == width(); }}
fn width() -> int32 {{ return later.Len(); }}
fn main() {{}}
"#
        );
        assert_order(&source, "inspect()", "width");
    }
}

#[test]
fn only_reachable_resolved_invocations_count() {
    let entry = r#"
import "ready.wang" as data;
let observed = data.total();
let safe = inspect();
let later_src = b"abc";
let later: memview = later_src.View();
fn selected(value: int32) -> bool { return later.Len() == value; }
fn inspect() -> int32 {
    let items = [1, 2];
    let saved = selected;
    if (false && items.Any(selected)) { return 0; }
    return items.Count() + items.First();
}
fn main() {}
"#;
    let dependency = r#"
fn selected(value: int32) -> bool { return value > 0; }
pub fn total() -> int32 {
    let items = [1, 2];
    return items.Count(selected);
}
"#;
    build_sources(
        "main.wang",
        &[
            ("main.wang".into(), entry.into()),
            ("ready.wang".into(), dependency.into()),
        ],
    )
    .expect("same spelling in another module, an unused reference and a skipped query are safe");
}
