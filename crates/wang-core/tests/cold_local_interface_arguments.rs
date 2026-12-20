//! Checker-only: never load or execute a rejected initializer.
use wang_core::driver::build_sources;

const PRELUDE: &str = r#"
interface Reader { fn sample() -> int32; }
class Early implements Reader {
    bias: int32;
    fn sample() -> int32 { return self.bias; }
}
class Alternate implements Reader {
    bias: int32;
    fn sample() -> int32 { return self.bias + 4; }
}
class Late implements Reader {
    bias: int32;
    fn sample() -> int32 { return self.bias + later.Len(); }
}
fn read_via(item: Reader) -> int32 { return item.sample(); }
fn unknown_but_ready() -> Reader { return new Early { bias: 5 }; }
fn forward(item: Reader) -> int32 { return read_via(item); }
"#;

const TRIGGER: &str = "inspect(ready.Len() > 0)";
const READY: &str = r#"let ready_src = b"x"; let ready: memview = ready_src.View();"#;
const LATER: &str = r#"let later_src = b"four"; let later: memview = later_src.View();"#;
const SAFE_BRANCH: &str = r#"
    var reader: Reader = new Early { bias: 1 };
    if (pick) { reader = new Alternate { bias: 2 }; }
    return read_via(reader);
"#;

fn source(body: &str, both_ready: bool) -> String {
    let initializer = format!("let result = {TRIGGER};");
    let order = if both_ready { format!("{LATER}\n{initializer}") } else {
        format!("{initializer}\n{LATER}")
    };
    // The already-initialized memview makes the branch an ordinary runtime Bool,
    // rather than a constant folded by the independent cold-root evaluator.
    format!("{PRELUDE}\nfn inspect(pick: bool) -> int32 {{ {body} }}\n{READY}\n{order}\nfn main() {{}}")
}

fn accepts(text: &str) {
    build_sources("main.wang", &[("main.wang".into(), text.into())])
        .expect("the checked initializer has no proven premature dependency");
}

fn rejects(text: &str) {
    let mut issues = build_sources("main.wang", &[("main.wang".into(), text.into())]).unwrap_err();
    assert_eq!(issues.len(), 1, "{issues:?}");
    let issue = issues.pop().unwrap();
    assert_eq!(issue.code.as_deref(), Some("E_GLOBAL_INIT_ORDER"), "{issue:?}");
    let span = issue.span.unwrap();
    assert_eq!(span.start as usize, text.find(TRIGGER).unwrap());
    assert_eq!(&text[span.start as usize..span.end as usize], TRIGGER);
    assert_eq!(issue.notes.len(), 2, "{issue:?}");
    assert!(issue.notes[0].contains("read in `Late.sample` at "), "{issue:?}");
    assert!(issue.notes[1].contains("`later` has no valid default"), "{issue:?}");
}

#[test]
fn checks_only_the_proven_reaching_actuals_when_their_globals_are_ready() {
    // Declaring Late does not on its own make it a candidate.
    accepts(&source(SAFE_BRANCH, false));
    // The actual Late implementation is also allowed once its dependency is ready.
    accepts(&source(&SAFE_BRANCH.replace("Alternate", "Late"), true));
}

#[test]
fn checks_each_reaching_alternative_through_the_one_direct_helper() {
    for candidate in ["Early", "Alternate"] {
        rejects(&source(&SAFE_BRANCH.replace(candidate, "Late"), false));
    }
}

#[test]
fn zero_iterations_and_returning_edges_do_not_supply_actuals() {
    accepts(&source(r#"
        var reader: Reader = new Early { bias: 1 };
        for i in 0..0 { reader = new Late { bias: 3 }; }
        if (pick) { reader = new Late { bias: 2 }; return 7; }
        return read_via(reader);
    "#, false));
}

#[test]
fn same_name_is_resolved_at_the_exact_invocation_and_after_scope_exit() {
    accepts(&source(r#"
        let reader: Reader = new Early { bias: 1 };
        { let reader: Reader = new Late { bias: 2 }; }
        return read_via(reader);
    "#, false));
    rejects(&source(r#"
        let reader: Reader = new Early { bias: 1 };
        { let reader: Reader = new Late { bias: 2 }; return read_via(reader); }
    "#, false));
    // The RHS of a new binding still sees the outer declaration with this name.
    accepts(&source(r#"
        let reader: Reader = new Early { bias: 1 };
        { let reader = read_via(reader); return reader; }
    "#, false));
}

#[test]
fn opaque_actuals_and_forwarded_formals_keep_the_legacy_boundary() {
    // Under the strict cold-global policy an opaque actual must wait for
    // `later` to be initialized; its dispatch boundary stays unchanged.
    accepts(&source(r#"
        var reader: Reader = new Early { bias: 1 };
        if (pick) { reader = unknown_but_ready(); }
        return read_via(reader);
    "#, true));
    accepts(&source(r#"
        let reader: Reader = new Early { bias: 1 };
        return forward(reader);
    "#, true));
}
