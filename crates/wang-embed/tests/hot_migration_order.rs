#![cfg(target_os = "windows")]

use std::sync::Arc;

use wang_core::{driver::build_sources, BufferHost, CheckedProject, Vm};

const ZA: &str = r#"import "z.wang" as z; import "a.wang" as a;"#;
const AZ: &str = r#"import "a.wang" as a; import "z.wang" as z;"#;
const CODE: &str = "E_HOT_SCHEMA_INCOMPATIBLE";

fn program(main: String, a: String, z: String) -> Arc<CheckedProject> {
    build_sources(
        "main.wang",
        &[("main.wang".into(), main), ("a.wang".into(), a), ("z.wang".into(), z)],
    )
    .unwrap()
}

fn serving(replacement: bool) -> Arc<CheckedProject> {
    let (imports, step, a, z) = if replacement { (ZA, 10, 8, 9) } else { (AZ, 1, 4, 2) };
    let dependency = |score| format!(
        "hot var score: int = {score}; hot var bonus: int = 0; pub fn Read() -> int {{ return score; }}"
    );
    program(
        format!(r#"{imports}
hot var visits: int = 7;
fn next() -> int {{ visits += {step}; return z.Read() * 100 + a.Read() * 10 + visits; }}
fn main() {{ Io.Println(next()); }}"#),
        dependency(a),
        dependency(z),
    )
}

const SCORE: &str = r#"var score: string = "candidate-only";"#;
const BONUS: &str = "var bonus: bool = true;";

fn conflict(imports: &str, bonus_first: bool) -> Arc<CheckedProject> {
    let (first, second) = if bonus_first { (BONUS, SCORE) } else { (SCORE, BONUS) };
    let dependency = format!(r#"fn stage() -> int {{ Io.Println("must not initialize"); return 0; }}
var startup: int = stage();
  hot {first}
hot {second}"#);
    program(
        format!("{imports}\nhot var visits: bool = false; fn main() {{}}"),
        dependency.clone(),
        dependency,
    )
}

#[test]
fn first_conflict_follows_checked_dependencies_then_declarations() {
    let mut vm = Vm::new(BufferHost::new());
    let original = serving(false);
    vm.load(original.clone(), false).unwrap();

    // The checked cold plan selects the later-discovered ready sibling
    // first, not the first import. Pin the independent expected paths and
    // declaration ranges, not the order seen in the VM's lookup table.
    for (imports, reverse, path, text) in [
        (ZA, false, "a.wang", SCORE),
        (AZ, false, "z.wang", SCORE),
        (ZA, true, "a.wang", BONUS),
    ] {
        let candidate = conflict(imports, reverse);
        let source = &candidate.modules.iter().find(|m| m.path == path).unwrap().source;
        let first = candidate.globals_in_initialization_order().find(|g| g.hot).unwrap();
        assert_eq!(candidate.modules[first.module].path, path);
        assert_eq!(first.name, if reverse { "bonus" } else { "score" });
        let errors = vm.load(candidate.clone(), true).unwrap_err();
        assert_eq!(errors.len(), 1);
        let error = &errors[0];
        assert_eq!(error.code.as_deref(), Some(CODE));
        assert!(Arc::ptr_eq(error.file.as_ref().unwrap(), source));
        let span = error.span.unwrap();
        assert_eq!(source.line_col(span.start), (3, 7));
        assert_eq!(&source.text[span.start as usize..span.end as usize], text);
        assert!(error.message.contains(if reverse { "bonus" } else { "score" }));
        assert!(Arc::ptr_eq(vm.project().unwrap(), &original));
        assert_eq!(vm.reload_count, 0);
        assert_eq!(vm.host().take_out(), "");
    }
}

#[test]
fn marked_schema_still_precedes_global_conversion() {
    let build = |version: u32, declaration: &str| {
        let text = format!(r#"@WangSchema(id = "order.room", version = {version})
class Room {{ @WangField(id = 1) tick: int; }}
hot {declaration}"#);
        build_sources("main.wang", &[("main.wang".into(), text)]).unwrap()
    };
    let mut vm = Vm::new(BufferHost::new());
    vm.load(build(2, "var score: int = 0;"), false).unwrap();
    let errors = vm.load(build(1, SCORE), true).unwrap_err();
    assert_eq!(errors[0].code.as_deref(), Some(CODE));
    assert!(errors[0].message.contains("schema version downgraded"));
    assert_eq!(vm.reload_count, 0);
}

#[test]
fn safe_point_rejection_is_one_line_and_preserves_state_and_policy() {
    let mut vm = Vm::new(BufferHost::new());
    vm.load(serving(false), false).unwrap();
    let slot = vm.reload_slot();
    for (source_watch, expected) in [(true, "248\n"), (false, "249\n")] {
        let candidate = conflict(ZA, false);
        if source_watch {
            Vm::<BufferHost>::publish_source_reload(&slot, candidate, Some(["Io".to_owned()].into()));
        } else {
            Vm::<BufferHost>::publish_reload_with_notice(&slot, candidate, "not committed".into());
        }
        assert_eq!(vm.run().unwrap(), 0);
        assert_eq!(vm.host().take_out(), expected);
        let line = vm.host().take_err();
        assert_eq!(line.lines().count(), 1, "{line}");
        assert!(line.contains("score") && line.contains("a.wang:3:7"), "{line}");
        assert_eq!(line.contains(CODE), source_watch);
        assert!(!line.contains("candidate-only") && !line.contains("not committed"));
        assert_eq!(vm.reload_count, 0);
    }

    // This would widen the policy if the rejected source had restricted it.
    Vm::<BufferHost>::publish_source_reload(
        &slot,
        serving(true),
        Some(["Io".to_owned(), "Bytes".to_owned()].into()),
    );
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "259\n");
    assert_eq!(vm.host().take_err(), "");
    assert_eq!(vm.reload_count, 1);
}
