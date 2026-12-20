//! End-to-end VM traps for `PackedList` lane access.
//!
//! Every out-of-range `Get`/`Set` must fail closed with a located diagnostic
//! (source file, span, `(index, length)` message) and the stable
//! `E_TRAP_BOUNDS` trap code. This covers the f32/i32/u32 lanes on both
//! read and write, the negative-index and `index == length` edges, and the
//! empty list. The Win64 native AOT frame is a separate target; this probe
//! runs the checked VM, which is the available non-Windows path.

use wang_core::source::Span;
use wang_core::{driver::build_sources, BufferHost, Diagnostic, Vm};

fn run_diagnostic(source: &str) -> Vec<Diagnostic> {
    let checked = build_sources("main.wang", &[("main.wang".into(), source.into())])
        .expect("sample source must check");
    let mut vm = Vm::new(BufferHost::new());
    vm.load(checked, false).unwrap();
    vm.run().expect_err("sample must fail at runtime")
}

struct Case {
    name: &'static str,
    source: &'static str,
    message: &'static str,
    index: &'static str,
    length: &'static str,
}

const CASES: &[Case] = &[
    Case {
        name: "f32 get above length",
        source: r#"
fn probe() -> float32 {
    let list: PackedList<float32> = List.NewPackedFloat32(1);
    list.TryPush(1.5);
    return list.Get(2);
}
fn main() { probe(); }
"#,
        message: "packed float32 index out of bounds",
        index: "index 2",
        length: "length 1",
    },
    Case {
        name: "f32 set above length",
        source: r#"
fn probe() {
    let list: PackedList<float32> = List.NewPackedFloat32(1);
    list.TryPush(1.5);
    list.Set(2, 2.0);
}
fn main() { probe(); }
"#,
        message: "packed float32 index out of bounds",
        index: "index 2",
        length: "length 1",
    },
    Case {
        name: "f32 negative index",
        source: r#"
fn probe() -> float32 {
    let list: PackedList<float32> = List.NewPackedFloat32(1);
    list.TryPush(1.5);
    return list.Get(-1);
}
fn main() { probe(); }
"#,
        message: "packed float32 index out of bounds",
        index: "index -1",
        length: "length 1",
    },
    Case {
        name: "f32 index equals length",
        source: r#"
fn probe() -> float32 {
    let list: PackedList<float32> = List.NewPackedFloat32(1);
    list.TryPush(1.5);
    return list.Get(1);
}
fn main() { probe(); }
"#,
        message: "packed float32 index out of bounds",
        index: "index 1",
        length: "length 1",
    },
    Case {
        name: "f32 empty list",
        source: r#"
fn probe() -> float32 {
    let list: PackedList<float32> = List.NewPackedFloat32(0);
    return list.Get(0);
}
fn main() { probe(); }
"#,
        message: "packed float32 index out of bounds",
        index: "index 0",
        length: "length 0",
    },
    Case {
        name: "i32 get above length",
        source: r#"
fn probe() -> int32 {
    let list: PackedList<int32> = List.NewPackedInt32(1);
    list.TryPush(7);
    return list.Get(2);
}
fn main() { probe(); }
"#,
        message: "packed int32 index out of bounds",
        index: "index 2",
        length: "length 1",
    },
    Case {
        name: "i32 set above length",
        source: r#"
fn probe() {
    let list: PackedList<int32> = List.NewPackedInt32(1);
    list.TryPush(7);
    list.Set(2, 9);
}
fn main() { probe(); }
"#,
        message: "packed int32 index out of bounds",
        index: "index 2",
        length: "length 1",
    },
    Case {
        name: "u32 get above length",
        source: r#"
fn probe() -> uint32 {
    let list: PackedList<uint32> = List.NewPackedUInt32(1);
    list.TryPush(4294967295);
    return list.Get(2);
}
fn main() { probe(); }
"#,
        message: "packed uint32 index out of bounds",
        index: "index 2",
        length: "length 1",
    },
    Case {
        name: "u32 set above length",
        source: r#"
fn probe() {
    let list: PackedList<uint32> = List.NewPackedUInt32(1);
    list.TryPush(4294967295);
    list.Set(2, 7);
}
fn main() { probe(); }
"#,
        message: "packed uint32 index out of bounds",
        index: "index 2",
        length: "length 1",
    },
];

#[test]
fn packed_list_lane_traps_are_located_indexed_and_coded() {
    for case in CASES {
        let diags = run_diagnostic(case.source);
        assert_eq!(diags.len(), 1, "{}: expected one diagnostic", case.name);
        let diag = &diags[0];
        assert!(diag.file.is_some(), "{}: diagnostic lost its source file", case.name);
        assert_ne!(
            diag.span,
            Some(Span::default()),
            "{}: diagnostic lost its source span",
            case.name
        );
        assert!(
            diag.message.contains(case.message),
            "{}: message `{}` missing `{}`",
            case.name,
            diag.message,
            case.message
        );
        assert!(
            diag.message.contains(case.index),
            "{}: message `{}` missing `{}`",
            case.name,
            diag.message,
            case.index
        );
        assert!(
            diag.message.contains(case.length),
            "{}: message `{}` missing `{}`",
            case.name,
            diag.message,
            case.length
        );
        assert_eq!(
            diag.code.as_deref(),
            Some("E_TRAP_BOUNDS"),
            "{}: wrong trap code",
            case.name
        );
        assert!(
            diag.notes.iter().any(|note| note.contains("probe")),
            "{}: missing probe trace note: {:?}",
            case.name,
            diag.notes
        );
    }
}
