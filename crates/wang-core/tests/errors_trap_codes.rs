//! Stable trap diagnostic-code contract.
//!
//! Boundary traps (zero divisor, NaN ordering, out-of-bounds, expired
//! backing, unavailable IO) must surface through the checked VM path with a
//! stable machine-readable code, the source file, a non-default span and the
//! call trace. A plain successful run must exit `0` without any diagnostic.
//! These are the VM-side positive and negative vectors; the matching native
//! vectors live under `tests/ErrorsTrapContract.test.wang`.
use wang_core::driver::build_sources;
use wang_core::{BufferHost, Diagnostic, Span, Vm};

fn run_diagnostic(source: &str) -> Vec<Diagnostic> {
    let checked = build_sources("main.wang", &[("main.wang".into(), source.into())])
        .expect("sample source must check");
    let mut vm = Vm::new(BufferHost::new());
    vm.load(checked, false).unwrap();
    vm.run().expect_err("sample must fail at runtime")
}

fn assert_trapped(diag: &Diagnostic, code: &str, message: &str) {
    assert_eq!(
        diag.code.as_deref(),
        Some(code),
        "diagnostic code mismatch: {diag:?}"
    );
    assert!(diag.file.is_some(), "diagnostic lost its source file: {diag:?}");
    assert_ne!(
        diag.span,
        Some(Span::default()),
        "diagnostic lost its source span: {diag:?}"
    );
    assert!(
        diag.message.contains(message),
        "message `{}` should contain `{message}`: {diag:?}",
        diag.message
    );
}

#[test]
fn zero_divisor_carries_stable_code_and_position() {
    let source = r#"
fn probe() -> int32 {
    let a: int32 = 1;
    let b: int32 = 0;
    return a / b;
}

fn main() {
    probe();
}
"#;
    let diags = run_diagnostic(source);
    assert_eq!(diags.len(), 1);
    assert_trapped(&diags[0], "E_TRAP_DIV_ZERO", "division by zero");
    assert!(
        diags[0].notes.iter().any(|note| note.contains("`probe`")),
        "missing probe trace note: {:?}",
        diags[0].notes
    );
}

#[test]
fn unordered_nan_comparison_carries_stable_code() {
    let source = r#"
fn main() {
    let a = Math.Float32FromBits(0x7fc00000);
    let b = Math.Float32FromBits(0x7fc00000);
    let ordered = a < b;
}
"#;
    let diags = run_diagnostic(source);
    assert_eq!(diags.len(), 1);
    assert_trapped(&diags[0], "E_TRAP_NAN_ORDER", "cannot compare NaN");
}

#[test]
fn packed_list_oob_carries_bounds_code_and_index() {
    let source = r#"
fn probe() -> float32 {
    let list: PackedList<float32> = List.NewPackedFloat32(1);
    list.TryPush(1.5);
    return list.Get(2);
}

fn main() {
    probe();
}
"#;
    let diags = run_diagnostic(source);
    assert_eq!(diags.len(), 1);
    assert_trapped(&diags[0], "E_TRAP_BOUNDS", "packed float32 index out of bounds");
    assert!(
        diags[0].message.contains("index 2"),
        "message should carry the offending index: {}",
        diags[0].message
    );
}

#[test]
fn memview_oob_get_and_set_carry_bounds_code() {
    for source in [
        r#"
fn probe() -> int32 {
    let owner = b"abc";
    let view = owner.View();
    return view.Get(9);
}

fn main() {
    probe();
}
"#,
        r#"
fn probe() {
    let owner = b"abc";
    let view = owner.View();
    view[9] = 5;
}

fn main() {
    probe();
}
"#,
    ] {
        let diags = run_diagnostic(source);
        assert_eq!(diags.len(), 1);
        assert_trapped(&diags[0], "E_TRAP_BOUNDS", "memview index 9 out of bounds");
    }
}

#[test]
fn missing_file_read_carries_io_unavailable_code() {
    let source = r#"
fn main() {
    let text = Fs.ReadToString("errors-definitely-absent-7f3a9c.txt");
}
"#;
    let diags = run_diagnostic(source);
    assert_eq!(diags.len(), 1);
    assert_trapped(&diags[0], "E_TRAP_IO_UNAVAILABLE", "fs.read_to_string");
}

#[test]
fn plain_success_exits_zero_without_diagnostic() {
    let source = r#"
fn add(a: int32, b: int32) -> int32 {
    return a + b;
}

fn main() {
    let total = add(2, 3);
}
"#;
    let checked = build_sources("main.wang", &[("main.wang".into(), source.into())])
        .expect("sample source must check");
    let mut vm = Vm::new(BufferHost::new());
    vm.load(checked, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
}
