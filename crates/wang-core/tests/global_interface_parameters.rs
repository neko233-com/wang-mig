//! Pure checking: never evaluate rejected global initializers.
use wang_core::{driver::build_sources, Diagnostic};

const BASE: &str = include_str!("../../../tests/F2GlobalInterfaceRead.test.wang");

fn project(before_view: &str) -> String {
    let anchor = "let early = ready.sample(2);";
    assert_eq!(BASE.matches(anchor).count(), 1);
    BASE.replace(anchor, &format!("{before_view}\n{anchor}"))
}

fn refusal(source: &str, site: &str, extra: &[(&str, &str)]) -> Diagnostic {
    let mut files: Vec<(String, String)> = vec![("main.wang".into(), source.into())];
    files.extend(extra.iter().map(|&(name, text)| (name.into(), text.into())));
    let mut issues = build_sources("main.wang", &files).unwrap_err();
    assert_eq!(issues.len(), 1, "{issues:?}");
    let issue = issues.pop().unwrap();
    assert_eq!(issue.code.as_deref(), Some("E_GLOBAL_INIT_ORDER"), "{issue:?}");
    let span = issue.span.unwrap();
    assert_eq!(&source[span.start as usize..span.end as usize], site);
    issue
}

fn accepts(before_view: &str) {
    build_sources("main.wang", &[("main.wang".into(), project(before_view))])
        .expect("only the selected, reachable implementation contributes a read");
}

#[test]
fn both_visited_and_memoized_facts_distinguish_the_actual_class() {
    let helper = "fn inspect(reader: Reader) -> int32 { return reader.sample(2); }";
    for calls in [
        "let total = inspect(ready) + inspect(replica);",
        "let a = inspect(ready); let b = inspect(replica);",
        "let a = inspect(replica); let b = inspect(ready);",
    ] {
        let source = project(&format!("{helper}\n{calls}"));
        let issue = refusal(&source, "inspect(replica)", &[]);
        assert!(issue.notes[0].contains("read in `Deferred.sample` at "));
        assert!(issue.notes[1].contains("`later` has no valid default"));
    }
}

#[test]
fn the_parameter_index_and_checked_selector_both_matter() {
    let helper = "fn pick(a: Reader, b: Reader) -> int32 { return b.sample(2); }";
    accepts(&format!("{helper}\nlet result = pick(replica, ready);"));
    let source = project(&format!(
        "{helper}\nlet result = pick(replica, ready) + pick(ready, concrete);"
    ));
    let issue = refusal(&source, "pick(ready, concrete)", &[]);
    assert!(issue.notes[0].contains("read in `Deferred.sample` at "));

    let source = project(
        "fn measure(r: Reader) -> int32 { return r.width(); }
         let result = measure(replica) + measure(ready);",
    );
    let issue = refusal(&source, "measure(ready)", &[]);
    assert!(issue.notes[0].contains("read in `Eager.width` at "));
}

#[test]
fn shadowing_ends_at_scope_exit_and_starts_after_the_initializer() {
    accepts(
        "fn inspect(r: Reader) -> int32 {
             { let r: Reader = ready; return r.sample(2); }
         }
         let result = inspect(replica);",
    );
    for body in [
        "{ let r: Reader = ready; let ignored = r.sample(2); } return r.sample(2);",
        "let r = r.sample(2); return r;",
    ] {
        let source = project(&format!(
            "fn inspect(r: Reader) -> int32 {{ {body} }}\nlet result = inspect(replica);"
        ));
        let issue = refusal(&source, "inspect(replica)", &[]);
        assert!(issue.notes[0].contains("read in `Deferred.sample` at "));
    }
}

#[test]
fn rebound_arguments_skipped_calls_and_operand_precedence_are_preserved() {
    accepts(
        "var current: Reader = replica;
         fn inspect(r: Reader) -> int32 { return r.sample(2); }
         fn reset() -> int32 {
             current = new Eager { bias: 10 };
             return inspect(current);
         }
         let result = reset();
         let skipped = false && inspect(replica) > 0;",
    );
    let source = project(
        r#"fn inspect(r: Reader, n: int32) -> int32 { return r.sample(n); }
           let result = inspect(replica, input.Len());
           let input_src = b"x";
           let input: memview = input_src.View();"#,
    );
    let issue = refusal(&source, "input", &[]);
    assert!(issue.notes[0].contains("`input` has no valid default"));
}

#[test]
fn imported_lookalikes_do_not_supply_the_local_implementation() {
    let peer = r#"
pub interface Reader { fn sample(offset: int32) -> int32; }
class Deferred implements Reader {
    bias: int32;
    fn sample(offset: int32) -> int32 { return self.bias + offset; }
}
pub let replica: Reader = new Deferred { bias: 1 };
pub fn inspect(r: Reader) -> int32 { return r.sample(2); }
"#;
    let source = project(
        "fn inspect(r: Reader) -> int32 { return r.sample(2); }
         let total = peer.inspect(peer.replica) + inspect(replica);",
    );
    let source = format!("import \"peer.wang\" as peer;\n{source}");
    let issue = refusal(&source, "inspect(replica)", &[("peer.wang", peer)]);
    assert!(issue.notes[0].contains("read in `Deferred.sample` at "));
}
