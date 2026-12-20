//! Runtime failure diagnostics: the source file, span and call trace must stay
//! attached through the checked VM path. Trap/builtin failures are still raised
//! as `RuntimeError`; this module pins that the produced `Diagnostic` does not
//! lose its position and that nested calls keep their trace notes.
use crate::driver::build_sources;
use crate::{BufferHost, Diagnostic, Span, Vm};

fn run_diagnostic(source: &str) -> Vec<Diagnostic> {
    let checked = build_sources(
        "main.wang",
        &[("main.wang".into(), source.into())],
    )
    .expect("sample source must check");
    let mut vm = Vm::new(BufferHost::new());
    vm.load(checked, false).unwrap();
    vm.run().expect_err("sample must fail at runtime")
}

fn assert_located(diag: &Diagnostic, message: &str) {
    assert!(
        diag.file.is_some(),
        "diagnostic lost its source file: {diag:?}"
    );
    assert_ne!(
        diag.span,
        Some(Span::default()),
        "diagnostic lost its source span: {diag:?}"
    );
    assert!(
        diag.message.contains(message),
        "message `{}` should contain `{message}`",
        diag.message
    );
}

#[test]
fn zero_divisor_trap_keeps_source_file_span_and_trace() {
    let source = r#"
fn inner() -> int32 {
    let a: int32 = 1;
    let b: int32 = 0;
    return a / b;
}

fn outer() -> int32 {
    return inner();
}

fn main() {
    outer();
}
"#;
    let diags = run_diagnostic(source);
    assert_eq!(diags.len(), 1);
    assert_located(&diags[0], "division by zero");
    // The two enclosing frames are recorded as positioned trace notes.
    assert!(
        diags[0].notes.iter().any(|note| note.contains("`inner`") && note.contains(" at ")),
        "missing inner trace note: {:?}",
        diags[0].notes
    );
    assert!(
        diags[0].notes.iter().any(|note| note.contains("`outer`") && note.contains(" at ")),
        "missing outer trace note: {:?}",
        diags[0].notes
    );
}

#[test]
fn unordered_nan_comparison_is_located() {
    let source = r#"
fn main() {
    let a = Math.Float32FromBits(0x7fc00000);
    let b = Math.Float32FromBits(0x7fc00000);
    let ordered = a < b;
}
"#;
    let diags = run_diagnostic(source);
    assert_eq!(diags.len(), 1);
    assert_located(&diags[0], "cannot compare NaN");
}

#[test]
fn missing_file_read_failure_is_located() {
    let source = r#"
fn main() {
    let text = Fs.ReadToString("errors-definitely-absent-7f3a9c.txt");
}
"#;
    let diags = run_diagnostic(source);
    assert_eq!(diags.len(), 1);
    assert_located(&diags[0], "fs.read_to_string");
}
