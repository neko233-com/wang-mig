//! Memory contract: task-boundary captures.
//!
//! The transport only moves copyable scalars, text, fixed arrays, lists,
//! channels, task handles, cancellation tokens and `Arc` over pure data across a
//! worker. Other handle kinds (a bare class reference, `Rc`, `Weak`, an arena
//! reference, or an `Arc<Class>`) cannot prove ownership or safety across
//! threads: the shared boundary holds pure data only, and a class carries
//! unsynchronized internal state with no sync policy. The checker
//! rejects them at the capture site with `E_TASK_CAPTURE_UNSAFE`; the runtime
//! payload transport keeps the same copyable-payload boundary as a backstop.
//! The positive handoff matrix lives in
//! `tests/F2MemoryCrossThreadHandoff.test.wang`.

use wang_core::checker::E_TASK_CAPTURE_UNSAFE;
use wang_core::driver::build_sources;

const POSITIVE: &str = include_str!("../../../tests/F2MemoryCrossThreadHandoff.test.wang");

#[test]
fn positive_movable_and_safe_handoffs_admit_at_check_time() {
    build_sources("main.wang", &[("main.wang".into(), POSITIVE.into())]).unwrap();
}

/// Checker-level rejection: a non-Send-safe capture is reported at the launch
/// site with the stable diagnostic code, naming the unsafe handle type.
fn rejected_at_check(source: &str, expected_kind: &str) {
    let errors = build_sources("main.wang", &[("main.wang".into(), source.into())])
        .expect_err("non-Send-safe capture must be rejected at compile time");
    let matched = errors.iter().any(|d| {
        d.code.as_deref() == Some(E_TASK_CAPTURE_UNSAFE)
            && d.message.contains(expected_kind)
    });
    assert!(matched, "{source}: {errors:?}");
}

#[test]
fn arc_over_class_is_not_a_cross_thread_capture() {
    // The shared boundary only carries pure data. A class keeps internal
    // references and has no synchronization policy yet, so an `Arc<Class>`
    // must be refused at the launch site; it must not be admitted by the
    // Arc wrapper alone.
    rejected_at_check(
        "class Cell { n: int; }
         fn worker(a: Arc<Cell>) {}
         fn main() {
             let a = Arc.New(new Cell { n: 1 });
             let t = Task.Launch(worker, a);
             t.Join();
         }",
        "Cell",
    );
}

#[test]
fn bare_class_handle_is_not_a_cross_thread_capture() {
    rejected_at_check(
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
    rejected_at_check(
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
    rejected_at_check(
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
    rejected_at_check(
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

#[test]
fn launch_scoped_and_launch_with_apply_the_same_boundary() {
    rejected_at_check(
        "class Cell { n: int; }
         fn worker(c: Cell) {}
         fn main() {
             let c = new Cell { n: 1 };
             let t = Task.LaunchScoped(worker, c);
             t.Join();
         }",
        "Cell",
    );
    rejected_at_check(
        "class Cell { n: int; }
         fn worker(c: Cell) {}
         fn main() {
             let c = new Cell { n: 1 };
             let token = Cancel.Token();
             let t = Task.LaunchWith(token, worker, c);
             t.Join();
         }",
        "Cell",
    );
}
