//! Scope: checked source only, including the statically rejected cases.
use std::sync::Arc;
use wang_core::{checker::Res, driver::build_sources, CheckedProject, Diagnostic};

const BASE: &str = include_str!("../../../tests/F2GlobalInterfaceRead.test.wang");
const ANCHOR: &str = "let early = ready.sample(2);";
const MARKER: &str = "let audit_label = \"ready\";";
const VIEW: &str = "let later_src = b\"ab\";\nlet later: memview = later_src.View();";

fn project(new_initializers: &str) -> String {
    assert_eq!(BASE.matches(ANCHOR).count(), 1);
    // This earlier legal string root is outside the constructive Walker.
    // The actual call context must therefore come from the default scanner.
    BASE.replacen(ANCHOR, &format!("{MARKER}\n{new_initializers}\n{ANCHOR}"), 1)
}

fn check(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".to_owned(), source.to_owned())])
}

fn accepts(source: &str) {
    check(source).unwrap_or_else(|issues| panic!("{source}\n{issues:?}"));
}

fn refuses(source: &str, expression: &str, required: &str) -> Diagnostic {
    let mut issues = check(source).unwrap_err();
    assert_eq!(issues.len(), 1, "{issues:?}");
    let issue = issues.pop().unwrap();
    assert_eq!(issue.code.as_deref(), Some("E_GLOBAL_INIT_ORDER"), "{issue:?}");
    let span = issue.span.expect("located error");
    assert_eq!(&source[span.start as usize..span.end as usize], expression);
    assert!(issue.notes.last().is_some_and(|note| {
        note.starts_with(&format!("`{required}` has no valid default;"))
    }), "{issue:?}");
    issue
}

#[test]
fn direct_and_extension_spelling_select_the_same_later_formal() {
    for site in ["seed.pick(replica, ready)", "pick(seed, replica, ready)"] {
        let source = project(&format!(
            "fn pick(seed: int32, spare: Reader, selected: Reader) -> int32 {{
                return selected.sample(seed);
             }}
             let seed: int32 = 2;
             let result = {site};"
        ));
        let checked = check(&source).unwrap_or_else(|issues| panic!("{source}\n{issues:?}"));
        let is_extension = site.starts_with("seed.");
        assert!(checked.resolutions.iter().any(|resolution| match resolution {
            Res::Extension { module, name } => is_extension && *module == checked.entry && name == "pick",
            Res::Fn { module, name, is_extern: false, .. } =>
                !is_extension && *module == checked.entry && name == "pick",
            _ => false,
        }));

        // Same declarations, operands and type shape; only the selected
        // formal's checked nominal source changes.
        let bad = site.replace("replica, ready", "ready, replica");
        let selected = source.replacen(site, &bad, 1);
        let issue = refuses(&selected, &bad, "later");
        assert!(issue.notes[0].starts_with("read in `Deferred.sample` at "));

        assert_eq!(selected.matches(VIEW).count(), 1);
        let earlier = selected.replacen(VIEW, "", 1)
            .replacen(MARKER, &format!("{VIEW}\n{MARKER}"), 1);
        accepts(&earlier);
    }
}

#[test]
fn extension_receiver_is_formal_zero_and_separate_sites_do_not_share_it() {
    let helper = "fn inspect_extension(r: Reader, ignored: Reader) -> int32 {
                      return r.sample(2);
                  }";
    let safe = "ready.inspect_extension(replica)";
    let premature = "replica.inspect_extension(ready)";
    accepts(&project(&format!("{helper}\nlet display = {safe};")));
    for calls in [
        format!("let display = {safe} + {premature};"),
        format!("let display = {premature} + {safe};"),
        format!("let first = {safe}; let second = {premature};"),
    ] {
        let source = project(&format!("{helper}\n{calls}"));
        let issue = refuses(&source, premature, "later");
        assert!(issue.notes[0].starts_with("read in `Deferred.sample` at "));
    }
}

#[test]
fn extension_receiver_and_argument_reads_precede_the_selected_body() {
    let helper = "fn with_offset(r: Reader, offset: int32) -> int32 { return r.sample(offset); }";
    for (receiver, first_read) in [("unready", "unready"), ("replica", "input")] {
        let source = project(&format!(
            "{helper}
             let result = {receiver}.with_offset(input.Len());
             let unready: Reader = ready;
             let input_backing = b\"x\"; let input: memview = input_backing.View();"
        ));
        let issue = refuses(&source, first_read, first_read);
        assert_eq!(issue.notes.len(), 1, "a selected method must not mask the operand: {issue:?}");
    }
}

#[test]
fn unsupported_sources_annotated_extensions_and_skipped_calls_keep_the_old_policy() {
    let source = project(
        "fn observe(r: Reader) -> int32 { return r.sample(2); }
         fn relay(r: Reader) -> int32 { return r.observe(); }
         var current: Reader = replica;
         let forwarded = relay(replica);
         let dynamic = current.observe();
         let skipped = false && replica.observe() > 0;
         @Extension(\"read_tagged\")
         pub fn tagged_impl(r: Reader) -> int32 { return r.sample(2); }
         let tagged = replica.read_tagged();",
    );
    // Make the cold-view prerequisite ready so the strict opaque-call
    // policy only exercises extension/annotated/skipped-call acceptance.
    let source = source.replacen(VIEW, "", 1)
        .replacen(MARKER, &format!("{VIEW}\n{MARKER}"), 1);
    accepts(&source);
}
