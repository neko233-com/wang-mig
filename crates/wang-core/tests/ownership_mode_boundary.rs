//! Boundary between the default relaxed safety net and the strict single-owner
//! ownership analysis.
//!
//! The default check runs the ownership pass but treats reference-counted
//! handles (classes, containers, JSON) as aliasable shared references, matching
//! the runtime reference semantics. The strict `--ownership` mode keeps the
//! conservative exclusive-owner model and flags borrowed writes, move-after-
//! alias and borrow escapes.
//!
//! Rules that fire by default (independent of the ownership mode):
//!   * arena lifetime diagnostics: `E_ARENA_ENDED` (use after `End`) and
//!     `E_ARENA_ESCAPE` (weak slot returned outliving a local frame);
//!   * explicit `take`/`var` parameter and read/write window owner rules;
//!   * cross-thread non-Send-safe task captures (`E_TASK_CAPTURE_UNSAFE`);
//!   * unsynchronized shared writes in a task (`E_UNSYNCED_SHARED_WRITE`).
//!
//! Rules that are strict-only (on RC/class handles): `E_BORROW_WRITE` (write
//! through a read-only borrowed reference), `E_MOVE_USE` (handle used after an
//! alias/move) and `E_BORROW_ESCAPE` (borrowed reference stored or returned).
//! These stay off in relaxed mode because class handles are aliasable shared
//! references in the runtime model; returning or storing such a handle is the
//! ordinary reference idiom, and rejecting it would break that semantics.

use std::sync::Arc;
use wang_core::driver::build_sources;
use wang_core::ownership::{
    self, E_ARENA_ENDED, E_ARENA_ESCAPE, E_BORROW_ESCAPE, E_BORROW_WRITE, E_MOVE_USE,
};
use wang_core::CheckedProject;

fn checked(source: &str) -> Arc<CheckedProject> {
    build_sources("main.wang", &[("main.wang".into(), source.into())]).expect("lawful fixture")
}

fn codes(project: &CheckedProject, strict: bool) -> Vec<String> {
    let diagnostics = if strict {
        ownership::check(project)
    } else {
        ownership::check_relaxed(project)
    };
    diagnostics
        .iter()
        .filter_map(|d| d.code.as_deref().map(str::to_owned))
        .collect()
}

#[test]
fn class_handle_field_write_is_strict_only() {
    let project = checked(
        "class Cell { value:int32; }\n\
         fn field(x:Cell) { x.value += 5; }\n\
         fn main() { let c = new Cell {value:1}; field(c); Io.Println(c.value); }",
    );
    assert_eq!(codes(&project, true), vec![E_BORROW_WRITE.to_owned()]);
    assert!(codes(&project, false).is_empty(), "relaxed admits reference writes");
}

#[test]
fn reference_alias_move_use_is_strict_only() {
    let project = checked(
        "class Cell { n:int; }\n\
         fn touch(c:Cell)->int { return c.n; }\n\
         fn main() { var a = new Cell{n:0}; var b = a; Io.Println(\"{touch(a)}\"); }",
    );
    assert_eq!(codes(&project, true), vec![E_MOVE_USE.to_owned()]);
    assert!(codes(&project, false).is_empty(), "relaxed admits reference aliasing");
}

#[test]
fn borrowed_reference_escape_is_strict_only() {
    let project = checked(
        "class Cell { n:int; }\n\
         fn escape(input:Cell)->Cell { return input; }\n\
         fn main() {}",
    );
    assert_eq!(codes(&project, true), vec![E_BORROW_ESCAPE.to_owned()]);
    assert!(codes(&project, false).is_empty(), "relaxed admits reference return");
}

const ARENA_BEGIN: &str =
    "let frame = Arena.Begin(); let slot: arenaref<int64> = frame.Alloc(42);";

#[test]
fn arena_use_after_end_is_rejected_in_the_default_pipeline() {
    let source = format!("fn main() {{ {ARENA_BEGIN} frame.End(); Io.Println(slot.Get()); }}");
    let errors = build_sources("main.wang", &[("main.wang".into(), source.into())])
        .expect_err("arena use after End must be rejected by the default check");
    assert!(
        errors.iter().any(|d| d.code.as_deref() == Some(E_ARENA_ENDED)),
        "{errors:?}"
    );
}

#[test]
fn arena_weak_slot_escape_is_rejected_in_the_default_pipeline() {
    let source = format!("fn leak() -> arenaref<int64> {{ {ARENA_BEGIN} return slot; }} fn main() {{}}");
    let errors = build_sources("main.wang", &[("main.wang".into(), source.into())])
        .expect_err("arena weak escape must be rejected by the default check");
    assert!(
        errors.iter().any(|d| d.code.as_deref() == Some(E_ARENA_ESCAPE)),
        "{errors:?}"
    );
}
