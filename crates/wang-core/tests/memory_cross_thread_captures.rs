//! Memory contract: task-boundary captures.
//!
//! The transport only moves copyable scalars, text, fixed arrays, lists,
//! channels, task handles, cancellation tokens and `Arc<Shared>` across a
//! worker. Other handle kinds (a bare class reference, `Rc`, `Weak`, an arena
//! reference) cannot prove ownership or safety across threads and must not be
//! published. Today the checker does not yet reject these at compile time; the
//! runtime payload transport rejects them before the worker is admitted. These
//! tests pin that existing boundary and the positive handoff matrix from
//! `tests/F2MemoryCrossThreadHandoff.test.wang`.

use wang_core::{driver::build_sources, BufferHost, Vm};

const POSITIVE: &str = include_str!("../../../tests/F2MemoryCrossThreadHandoff.test.wang");

#[test]
fn positive_movable_and_safe_handoffs_admit_at_check_time() {
    // The runtime handoff matrix is executed through the `wang test` VM
    // harness; this admission check keeps the positive fixture in the checked
    // source set alongside the negative transport regressions.
    build_sources("main.wang", &[("main.wang".into(), POSITIVE.into())]).unwrap();
}

/// Captures the runtime copyable-payload rejection message for a non-Send-safe
/// handle kind. The checker currently admits the program; the trap occurs when
/// the ordinary task payload is prepared.
fn rejected_across_threads(source: &str, expected_kind: &str) {
    let project = build_sources("main.wang", &[("main.wang".into(), source.into())])
        .unwrap_or_else(|errors| panic!("ordinary check rejected {source}: {errors:?}"));
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    let errors = vm.run().expect_err("non-copyable capture must fail the worker launch");
    let messages: Vec<String> = errors.iter().map(|d| d.message.clone()).collect();
    assert!(
        messages.iter().any(|m| m.contains("coroutine arguments must be copyable")),
        "{source}: {messages:?}"
    );
    assert!(
        messages.iter().any(|m| m.contains(expected_kind)),
        "{source}: {messages:?}"
    );
}

#[test]
fn bare_class_handle_is_not_a_cross_thread_capture() {
    rejected_across_threads(
        "class Cell { n: int; }
         fn worker(c: Cell) {}
         fn main() {
             let c = new Cell { n: 1 };
             let t = Task.Launch(worker, c);
             t.Join();
         }",
        "Cell",
    );
}

#[test]
fn single_threaded_rc_handle_does_not_cross_threads() {
    rejected_across_threads(
        "fn worker(r: Rc<int64>) {}
         fn main() {
             let r = Rc.New(3);
             let t = Task.Launch(worker, r);
             t.Join();
         }",
        "rc",
    );
}

#[test]
fn weak_handle_does_not_cross_threads() {
    rejected_across_threads(
        "fn worker(w: Weak<int64>) {}
         fn main() {
             let r = Rc.New(3);
             let k = r.Downgrade();
             let t = Task.Launch(worker, k);
             t.Join();
         }",
        "weak",
    );
}

#[test]
fn arena_slot_reference_does_not_cross_threads() {
    rejected_across_threads(
        "fn worker(s: arenaref<int64>) {}
         fn main() {
             let f = Arena.Begin();
             let s: arenaref<int64> = f.Alloc(1);
             let t = Task.Launch(worker, s);
             t.Join();
             f.End();
         }",
        "arenaref",
    );
}
