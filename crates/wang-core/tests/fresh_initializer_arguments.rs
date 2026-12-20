//! Only checked source, including all refusals. This test never runs a program.
use std::sync::Arc;
use wang_core::{
    ast::ExprKind, checker::Res, driver::build_sources, CheckedProject, Diagnostic, Type,
};

const BASE: &str = include_str!("../../../tests/fixtures/FreshColdInitializerArguments.wang");
const BEFORE: &str = "let before: int32 = inspect(new Eager { bias: 10 }, 2);";
const VIEW: &str = "let later_src = b\"ab\";\nlet later: memview = later_src.View();";

fn check(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".to_owned(), source.to_owned())])
}

fn prepend(source: &str) -> String {
    assert_eq!(BASE.matches(BEFORE).count(), 1);
    BASE.replacen(BEFORE, &format!("{source}\n{BEFORE}"), 1)
}

fn refused(source: &str, span: &str, name: &str) -> Diagnostic {
    let mut issues = check(source).expect_err("premature read must fail in the checker");
    assert_eq!(issues.len(), 1, "{issues:?}");
    let issue = issues.pop().unwrap();
    assert_eq!(issue.code.as_deref(), Some("E_GLOBAL_INIT_ORDER"), "{issue:?}");
    let at = issue.span.expect("precise initializer span");
    assert_eq!(&source[at.start as usize..at.end as usize], span);
    assert!(issue.notes.last().is_some_and(|note| {
        note.starts_with(&format!("`{name}` has no valid default;"))
    }), "{issue:?}");
    issue
}

#[test]
fn fresh_argument_recovers_only_the_resolved_class_after_interface_coercion() {
    let project = check(BASE).expect("healthy fixture");
    assert!(!project.globals.values().any(|slot| matches!(&slot.ty, Type::Struct(_))),
        "no preexisting immutable global can supply the receiver");
    for (slot, class) in [("before", "Eager"), ("after", "Deferred")] {
        let global = &project.globals[&format!("m0::{slot}")];
        let call = global.init.as_ref().unwrap();
        let ExprKind::Call { args, .. } = &call.kind else {
            panic!("expected the real initializer call");
        };
        assert!(matches!(&project.resolutions[call.id as usize],
            Res::Fn { module: 0, name, is_extern: false, .. } if name == "inspect"));
        assert_eq!(project.types[args[0].id as usize], Type::Struct("m0::Reader".into()));
        assert!(matches!(&project.resolutions[args[0].id as usize],
            Res::StructCtor { key } if key == &format!("m0::{class}")));
    }
}

#[test]
fn fresh_argument_premature_receiver_has_the_actual_reader_and_declaration() {
    let call = "inspect(new Deferred { bias: 20 }, 2)";
    let source = prepend(&format!("let premature: int32 = {call};"));
    let issue = refused(&source, call, "later");
    assert!(issue.notes[0].starts_with("read in `Deferred.sample` at "), "{issue:?}");
    assert!(issue.message.contains("`premature`") && issue.message.contains("`later`"));
    assert_eq!(source.matches(VIEW).count(), 1);
    let earlier = source.replacen(VIEW, "", 1)
        .replacen("let audit_label", &format!("{VIEW}\nlet audit_label"), 1);
    assert!(check(&earlier).is_ok(), "initializing the dependency first is valid");
}

#[test]
fn fresh_argument_does_not_hide_prior_operand_reads() {
    let source = prepend(
        "let order: int32 = inspect(new Deferred { bias: 20 }, operand.Len());\n\
         let operand_backing = b\"x\"; let operand: memview = operand_backing.View();",
    );
    let issue = refused(&source, "operand", "operand");
    assert_eq!(issue.notes.len(), 1, "the direct operand precedes the reader");
}

#[test]
fn fresh_arguments_keep_same_helper_and_parameter_context_separate() {
    let declaration = "fn second(a: Reader, b: Reader) -> int32 { return b.sample(2); }";
    let allowed = "second(new Deferred { bias: 20 }, new Eager { bias: 10 })";
    let denied = "second(new Eager { bias: 10 }, new Deferred { bias: 20 })";
    assert!(check(&prepend(&format!("{declaration}\nlet only = {allowed};"))).is_ok());
    for result in [format!("{allowed} + {denied}"), format!("{denied} + {allowed}")] {
        let source = prepend(&format!("{declaration}\nlet combined: int32 = {result};"));
        let issue = refused(&source, denied, "later");
        assert!(issue.notes[0].starts_with("read in `Deferred.sample` at "));
    }
}

#[test]
fn fresh_argument_skips_unreachable_calls_and_respects_shadowed_formals() {
    let source = prepend(
        "fn shadow(reader: Reader, offset: int32) -> int32 {
             let reader: Reader = new Eager { bias: 10 };
             return reader.sample(offset);
         }
         let skipped = false && inspect(new Deferred { bias: 20 }, 2) > 0;
         let shadowed = shadow(new Deferred { bias: 20 }, 2);",
    );
    check(&source).expect("neither unselected implementation is read");
}
