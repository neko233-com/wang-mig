//! Memory-order contract: rejection of unsynchronized shared writes in a task.
//!
//! A launched worker runs on another worker thread. Writing a module-level
//! mutable global, or a mutable element of a captured reference handle, without
//! proven synchronization is a race the checker rejects at the write site with
//! `E_UNSYNCED_SHARED_WRITE`. The admitted paths — channel handoff, local-only
//! work, read-only capture, `@Synchronized` bodies and ordinary non-task
//! functions — are exercised by `tests/F2MemoryUnsyncedSharedWrite.test.wang`.

use wang_core::checker::E_UNSYNCED_SHARED_WRITE;
use wang_core::driver::build_sources;

const POSITIVE: &str = include_str!("../../../tests/F2MemoryUnsyncedSharedWrite.test.wang");

#[test]
fn admitted_synchronized_and_isolated_paths_check_clean() {
    build_sources("main.wang", &[("main.wang".into(), POSITIVE.into())]).unwrap();
}

/// Checker-level rejection of an unsynchronized shared write, reporting the
/// stable diagnostic code and naming the shared target kind.
fn rejected_at_check(source: &str, expected_kind: &str) {
    let errors = build_sources("main.wang", &[("main.wang".into(), source.into())])
        .expect_err("unsynchronized shared write must be rejected at compile time");
    let matched = errors.iter().any(|d| {
        d.code.as_deref() == Some(E_UNSYNCED_SHARED_WRITE) && d.message.contains(expected_kind)
    });
    assert!(matched, "{source}: {errors:?}");
}

#[test]
fn worker_writing_a_mutable_global_is_rejected() {
    rejected_at_check(
        "var counter: int64 = 0;
         fn g_worker() {
             counter += 1;
         }
         fn main() {
             let t = Task.Launch(g_worker);
             t.Join();
         }",
        "global",
    );
}

#[test]
fn worker_writing_a_captured_array_element_is_rejected() {
    rejected_at_check(
        "fn arr_worker(nums: [int64]) {
             nums[0] = 2;
         }
         fn main() {
             let t = Task.Launch(arr_worker, [1, 2]);
             t.Join();
         }",
        "handle",
    );
}

#[test]
fn shared_write_gate_applies_to_scoped_and_launched_with_workers() {
    rejected_at_check(
        "var counter: int64 = 0;
         fn g_worker() {
             counter += 1;
         }
         fn main() {
             let t = Task.LaunchScoped(g_worker);
             t.Join();
         }",
        "global",
    );
    rejected_at_check(
        "var counter: int64 = 0;
         fn g_worker() {
             counter += 1;
         }
         fn main() {
             let token = Cancel.Token();
             let t = Task.LaunchWith(token, g_worker);
             t.Join();
         }",
        "global",
    );
}

#[test]
fn ordinary_function_writing_a_global_is_not_a_task_write() {
    // A non-launched function writing a module global runs on its own thread and
    // must not be flagged by the task shared-write gate.
    build_sources(
        "main.wang",
        &[(
            "main.wang".into(),
            "var counter: int64 = 0;
             fn bump() {
                 counter += 1;
             }
             fn main() {
                 bump();
             }"
            .into(),
        )],
    )
    .unwrap();
}
