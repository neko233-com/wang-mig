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
use std::sync::Arc;

const POSITIVE: &str = include_str!("../../../tests/F2ThreadSafeClassCapture.test.wang");

fn checked(source: &str) -> Arc<wang_core::CheckedProject> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
        .expect("boundary-positive source must check")
}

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
fn generic_thread_safe_template_is_inert_and_instance_keeps_concrete_field() {
    let project = checked(
        "@ThreadSafe
         class Box<T> { readonly value: T; }
         fn main() {
             let b = new Box { value: 7 };
             let _ = b;
         }",
    );
    // The bare template keeps type-parameter slots and is not shareable; the
    // materialized instance carries the substituted concrete field type.
    let instances: Vec<_> = project
        .structs
        .values()
        .filter(|def| def.generic_instance.is_some())
        .collect();
    assert_eq!(instances.len(), 1, "expected one checked generic instance");
    let instance = instances[0];
    assert_eq!(instance.fields.len(), 1);
    assert!(matches!(instance.fields[0].1, wang_core::types::Type::Int(_)));
}

#[test]
fn generic_thread_safe_template_itself_is_not_a_send_safe_record() {
    let project = checked(
        "@ThreadSafe
         class Box<T> { readonly value: T; }
         fn main() {
             let b = new Box { value: 7 };
             let _ = b;
         }",
    );
    let template = project
        .structs
        .values()
        .find(|def| !def.type_params.is_empty())
        .expect("generic template must be registered");
    assert!(template.generic_instance.is_none());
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

#[test]
fn field_level_thread_safe_on_ordinary_class_is_rejected() {
    rejected_at_check(
        "class Plain {
             @ThreadSafe
             n: int64;
         }
         fn main() {}",
        "E_EFFECT_UNSUPPORTED",
        "ThreadSafe",
    );
}

#[test]
fn method_level_thread_safe_on_ordinary_class_is_rejected() {
    rejected_at_check(
        "class Plain {
             @ThreadSafe
             fn Touch() {}
         }
         fn main() {}",
        "E_EFFECT_UNSUPPORTED",
        "ThreadSafe",
    );
}

#[test]
fn member_level_thread_safe_inside_declaration_is_admitted() {
    checked(
        "@ThreadSafe
         class Safe {
             @ThreadSafe
             n: int64;
             @ThreadSafe
             fn Read() -> int64 { return self.n; }
         }
         fn main() {}",
    );
}
