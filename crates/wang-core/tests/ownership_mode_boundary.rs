//! Boundary for the default ownership/borrow analysis.
//!
//! The default check runs the conservative single-owner model: class/container
//! handles are exclusive owners, so borrowed writes, move-after-alias and
//! borrow escapes are rejected by default (no flag). `--no-ownership` disables
//! the pass entirely; `--ownership` keeps the strict single-owner model as an
//! explicit compatibility marker. The legacy `check_relaxed` entry point is
//! retained for internal callers but is no longer the default pipeline.
//!
//! Rules that fire by default (independent of any ownership flag):
//!   * arena lifetime diagnostics: `E_ARENA_ENDED` (use after `End`) and
//!     `E_ARENA_ESCAPE` (weak slot returned outliving a local frame);
//!   * explicit `take`/`var` parameter and read/write window owner rules;
//!   * cross-thread non-Send-safe task captures (`E_TASK_CAPTURE_UNSAFE`);
//!   * unsynchronized shared writes in a task (`E_UNSYNCED_SHARED_WRITE`);
//!   * `E_BORROW_WRITE` (write through a read-only borrowed reference),
//!     `E_MOVE_USE` (handle used after an alias/move) and
//!     `E_BORROW_ESCAPE` (borrowed reference stored or returned).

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
fn class_handle_field_write_is_rejected_by_default() {
    let project = checked(
        "class Cell { value:int32; }\n\
         fn field(x:Cell) { x.value += 5; }\n\
         fn main() { let c = new Cell {value:1}; field(c); Io.Println(c.value); }",
    );
    assert_eq!(codes(&project, true), vec![E_BORROW_WRITE.to_owned()]);
}

#[test]
fn reference_alias_move_use_is_rejected_by_default() {
    let project = checked(
        "class Cell { n:int; }\n\
         fn touch(c:Cell)->int { return c.n; }\n\
         fn main() { var a = new Cell{n:0}; var b = a; Io.Println(\"{touch(a)}\"); }",
    );
    assert_eq!(codes(&project, true), vec![E_MOVE_USE.to_owned()]);
}

#[test]
fn borrowed_reference_escape_is_rejected_by_default() {
    let project = checked(
        "class Cell { n:int; }\n\
         fn escape(input:Cell)->Cell { return input; }\n\
         fn main() {}",
    );
    assert_eq!(codes(&project, true), vec![E_BORROW_ESCAPE.to_owned()]);
}

#[test]
fn legacy_relaxed_entry_still_admits_reference_alias() {
    // Guard for the retained internal `check_relaxed` path; it is not the
    // default CLI pipeline.
    let project = checked(
        "class Cell { n:int; }\n\
         fn escape(input:Cell)->Cell { return input; }\n\
         fn main() {}",
    );
    assert!(codes(&project, false).is_empty(), "legacy relaxed admits reference return");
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
