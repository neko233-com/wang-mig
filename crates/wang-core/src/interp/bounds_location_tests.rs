//! Runtime bounds traps for `PackedList` and `memview` views: the interpreter
//! must raise a clean located `RuntimeError` (source file, span, message)
//! instead of a raw `Vec` panic, and an expired window whose backing no longer
//! covers the recorded range must be rejected explicitly.
use std::cell::RefCell;
use std::rc::Rc;

use crate::driver::build_sources;
use crate::value::MemView;
use crate::{BufferHost, Diagnostic, Span, Vm};

use super::memview_backing_position;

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
    assert!(diag.file.is_some(), "diagnostic lost its source file: {diag:?}");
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
fn packed_list_oob_get_keeps_source_file_span_and_message() {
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
    assert_located(&diags[0], "packed float32 index out of bounds");
    assert!(
        diags[0].message.contains("index 2"),
        "message should carry the offending index: {}",
        diags[0].message
    );
    assert!(
        diags[0].notes.iter().any(|note| note.contains("`probe`")),
        "missing probe trace note: {:?}",
        diags[0].notes
    );
}

#[test]
fn memview_oob_get_keeps_source_file_span_and_message() {
    let source = r#"
fn probe() -> int32 {
    let owner = b"abc";
    let view = owner.View();
    return view.Get(9);
}

fn main() {
    probe();
}
"#;
    let diags = run_diagnostic(source);
    assert_eq!(diags.len(), 1);
    assert_located(&diags[0], "memview index 9 out of bounds");
}

#[test]
fn memview_oob_set_keeps_source_file_span_and_message() {
    let source = r#"
fn probe() {
    let owner = b"abc";
    let view = owner.View();
    view[9] = 5;
}

fn main() {
    probe();
}
"#;
    let diags = run_diagnostic(source);
    assert_eq!(diags.len(), 1);
    assert_located(&diags[0], "memview index 9 out of bounds");
}

#[test]
fn expired_memview_window_reports_clean_trap_instead_of_vec_panic() {
    let backing = Rc::new(RefCell::new(vec![0u8; 6]));
    let view = MemView {
        data: Rc::clone(&backing),
        offset: 1,
        len: 3,
        generation: crate::value::bytes_generation(&backing),
    };
    // A fresh backing still covers the recorded window.
    assert_eq!(memview_backing_position(&view, 2, 6).unwrap(), 3);

    // The owner was cleared / reallocated shorter: the stale window must be
    // rejected with an explicit message, not indexed into a shortened Vec.
    backing.borrow_mut().truncate(1);
    let err = memview_backing_position(&view, 2, 1).expect_err("expired window must fail");
    assert!(err.contains("1..4"), "window range missing: {err}");
    assert!(err.contains("backing length 1"), "backing length missing: {err}");
}
