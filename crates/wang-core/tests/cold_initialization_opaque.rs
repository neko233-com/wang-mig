use std::sync::Arc;

use wang_core::{
    driver::build_sources,
    BufferHost, CheckedProject, Diagnostic, Vm,
};

const READY: &str = include_str!("../../../tests/fixtures/ColdInitializationOpaqueReady.wang");
const SLOT: &str = "let later_source = b\"four\";\nlet later: memview = later_source.View();\n";
const ROOT: &str = "let observed = invoke(make_reader());\n";

fn check(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

fn too_early(root: &str) -> String {
    assert_eq!(READY.matches(SLOT).count(), 1);
    READY
        .replace(SLOT, "")
        .replace(ROOT, &format!("{root}\n{SLOT}"))
}

fn only_error(source: &str, code: &str, at: &str) -> Diagnostic {
    let mut errors = check(source).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    let issue = errors.pop().unwrap();
    assert_eq!(issue.code.as_deref(), Some(code), "{issue:?}");
    let span = issue.span.unwrap();
    assert_eq!(
        &source[span.start as usize..span.end as usize],
        at,
        "{issue:?}"
    );
    assert_eq!(
        issue.file.as_ref().unwrap().path,
        std::path::Path::new("main.wang")
    );
    issue
}

fn run(program: Arc<CheckedProject>, exact: &str) {
    let mut vm = Vm::new(BufferHost::new());
    vm.load(program, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), exact);
    assert!(vm.host().take_err().is_empty());
}

#[test]
fn opaque_cold_interface_refuses_before_ready_and_runs_afterward_in_source() {
    let source = too_early(ROOT.trim_end());
    let issue = only_error(
        &source,
        "E_GLOBAL_INIT_UNPROVEN_CALL",
        "invoke(make_reader())",
    );
    assert!(issue.notes[0].contains("unproven call in `invoke` at main.wang:"));
    assert!(issue.notes[1].contains("`later` has no valid default"));

    let callee_line = source
        .lines()
        .position(|line| line.contains("return reader.sample();"))
        .unwrap()
        + 1;
    assert!(issue.notes[0].contains(&format!(":{callee_line}:")));

    run(check(READY).unwrap(), "42\n");
}

#[test]
fn concrete_operand_and_transitive_reads_precede_the_opaque_diagnostic() {
    // The receiver must have a real value before its dynamic target matters.
    let source =
        too_early("let observed = pending.sample();\nvar pending: Reader = make_reader();");
    let issue = only_error(&source, "E_GLOBAL_INIT_ORDER", "pending");
    assert!(issue.notes[0].contains("`pending` has no valid default"));

    // The equally opaque receiver cannot eclipse an actual argument read.
    let source = too_early(
        "fn with_argument(reader: Reader, amount: int32) -> int32 { return reader.sample() + amount; }\nlet observed = with_argument(make_reader(), later.Len());",
    );
    let issue = only_error(&source, "E_GLOBAL_INIT_ORDER", "later");
    assert!(issue.notes[0].contains("`later` has no valid default"));

    // An earlier opaque operation cannot eclipse a finite concrete helper read.
    let source = too_early(
        "fn probe() -> int32 { let called = invoke(make_reader()); return called + later.Len(); }\nlet observed = probe();",
    );
    let issue = only_error(&source, "E_GLOBAL_INIT_ORDER", "probe()");
    assert!(issue.notes[0].contains("read in `probe`"));
    assert!(issue.notes[1].contains("`later` has no valid default"));
}

#[test]
fn no_wang_invocation_and_finite_scoped_windows_do_not_fabricate_unknown_effects() {
    // These window callbacks are checked and immediate. Their admitted
    // bodies only use the supplied window, even though a later required slot
    // exists. The query receiver is empty: the callback value is not invoked.
    let admitted = r#"
var default_number: int32;
let computed = inspect();
let later_source = b"ready";
let later: memview = later_source.View();
fn later_reader(item: any) -> bool { return later.Len() > 0; }
fn reader(view: memview) -> int32 { return view.Get(0); }
fn writer(var view: memview) -> int32 { view.Set(0, 41); return view.Get(0); }
fn inspect() -> int32 {
    let source = b"A";
    let destination = b"B";
    let first = Bytes.WithReadWindow(source, 0, 1, reader);
    let second = Bytes.WithWriteWindow(destination, 0, 1, writer);
    let empty = List.New().Count(later_reader);
    if (false && [1].Any(later_reader)) { return 0; }
    return first + second + empty + default_number;
}
fn main() { Io.Println(computed); }
"#;
    run(check(admitted).unwrap(), "106\n");
    let bound = admitted.replace(
        "Bytes.WithReadWindow(source, 0, 1, reader)",
        "Bytes.WithReadWindow(source, 0, later.Len() as int64, reader)",
    );
    let issue = only_error(&bound, "E_GLOBAL_INIT_ORDER", "inspect()");
    assert!(issue.notes[0].contains("read in `inspect`"));

    // The scanner does not claim anything about arbitrary external code.
    // This host declaration has no checked Wang target; the argument still
    // must be a real value in this same VM.
    let host = r#"
extern fn host_value(value: int32) -> int32;
let observed = host_value(1);
let later_source = b"x";
let later: memview = later_source.View();
fn main() {}
"#;
    check(host).unwrap();
    let premature = host.replace("host_value(1)", "host_value(later.Len())");
    only_error(&premature, "E_GLOBAL_INIT_ORDER", "later");
}
