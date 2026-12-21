//! Memory contract: `@ThreadSafe` records/classes and the task boundary.
//!
//! A `@ThreadSafe` declaration is checked as a frozen send-safe record:
//! concrete, send-safe fields, no `self` field mutation in its methods. Its
//! `Arc` may then cross a task boundary; an unannotated class, an unsafe
//! field, a mutating method or a bare class handle stays rejected at the
//! capture site (or declaration site) with `E_TASK_CAPTURE_UNSAFE` /
//! `E_THREAD_SAFE_MUTATION`.
//!
//! The positive round-trip (multiple workers over the same frozen handle, VM
//! and native) lives in `tests/F2ThreadSafeClassCapture.test.wang`.

use wang_core::checker::{E_TASK_CAPTURE_UNSAFE, E_THREAD_SAFE_MUTATION};
use wang_core::driver::build_sources;

const POSITIVE: &str = include_str!("../../../tests/F2ThreadSafeClassCapture.test.wang");

#[test]
fn positive_frozen_records_admit_at_check_time() {
    build_sources("main.wang", &[("main.wang".into(), POSITIVE.into())]).unwrap();
}

fn rejected_at_check(source: &str, expected_code: &str, expected_kind: &str) {
    let errors = build_sources("main.wang", &[("main.wang".into(), source.into())])
        .expect_err("unsafe declaration/capture must be rejected at compile time");
    let matched = errors.iter().any(|d| {
        d.code.as_deref() == Some(expected_code) && d.message.contains(expected_kind)
    });
    assert!(matched, "{source}: {errors:?}");
}

#[test]
fn arc_over_unannotated_class_still_does_not_cross_threads() {
    rejected_at_check(
        "class Cell { n: int64; }
         fn worker(a: Arc<Cell>) {}
         fn main() {
             let a = Arc.New(new Cell { n: 1 });
             let t = Task.Launch(worker, a);
             t.Join();
         }",
        E_TASK_CAPTURE_UNSAFE,
        "Cell",
    );
}

#[test]
fn thread_safe_class_with_list_field_is_rejected() {
    rejected_at_check(
        "@ThreadSafe
         class Log { items: List<int64>; }
         fn main() {}",
        E_TASK_CAPTURE_UNSAFE,
        "items",
    );
}

#[test]
fn thread_safe_class_with_plain_class_field_is_rejected() {
    rejected_at_check(
        "class Inner { n: int64; }
         @ThreadSafe
         class Outer { inner: Inner; }
         fn main() {}",
        E_TASK_CAPTURE_UNSAFE,
        "inner",
    );
}

#[test]
fn thread_safe_class_mutating_a_field_is_rejected() {
    rejected_at_check(
        "@ThreadSafe
         class Counter {
             n: int64;
             fn bump() { self.n += 1; }
         }
         fn main() {}",
        E_THREAD_SAFE_MUTATION,
        "n",
    );
}

#[test]
fn generic_thread_safe_class_is_rejected() {
    rejected_at_check(
        "@ThreadSafe
         class Box<T> { value: T; }
         fn main() {}",
        E_TASK_CAPTURE_UNSAFE,
        "Box",
    );
}

#[test]
fn bare_class_handle_still_does_not_cross_threads() {
    rejected_at_check(
        "class Cell { n: int64; }
         fn worker(c: Cell) {}
         fn main() {
             let c = new Cell { n: 1 };
             let t = Task.Launch(worker, c);
             t.Join();
         }",
        E_TASK_CAPTURE_UNSAFE,
        "Cell",
    );
}
