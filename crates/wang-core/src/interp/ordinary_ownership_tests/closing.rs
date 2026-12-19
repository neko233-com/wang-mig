use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{call, finish, install_single_worker, loaded};
use crate::builtins::{create_owned_task_state, create_task_state, probe_pair_park, probe_resume, task_finish, TaskOutcome};
use crate::scheduler::ordinary_ownership::{DrainStatus, Event, Ledger, Route};
use crate::{Diagnostic, Span, Value};

const WAIT: Duration = Duration::from_secs(5);

const SCOPED: &str = r#"
fn channel() -> Channel<int64> {
    let value: Channel<int64> = Channel.Create(2);
    return value;
}
fn ready_count(value: Channel<int64>) -> int64 { return value.Len(); }
fn held_timer() -> Task {
    let delay: int32 = 60000;
    return Task.AfterMs(delay);
}
fn immediate() -> Task {
    let delay: int32 = 0;
    return Task.AfterMs(delay);
}
fn done(task: Task) -> bool { return task.IsDone(); }
fn release(task: Task) -> bool { return task.Cancel(); }
fn release_pair(ch: Channel<int64>) { ch.TrySend(9); }
fn idle() {}

async fn observer(dep: Task) {
    let observed = await dep.Join();
}
fn select_owned(ready: Channel<int64>, a: Channel<int64>, b: Channel<int64>) {
    ready.TrySend(1);
    let index = Channel.Select([a, b]);
    ready.TrySend(2);
}
fn failing_entry(dep: Task, ready: Channel<int64>, a: Channel<int64>, b: Channel<int64>) {
    let delay: int32 = 60000;
    Task.AfterMs(delay);
    Task.LaunchResumable(observer, dep);
    Task.LaunchFallible(select_owned, ready, a, b);
    Assert(false);
}
"#;

fn diagnostic() -> Diagnostic {
    Diagnostic::error_code(None, Span::new(4, 9), "E_PRIVATE_CONTROL", "preserve first error")
        .with_note("original note")
}

fn assert_original(actual: &Diagnostic, expected: &Diagnostic) {
    assert_eq!(actual.message, expected.message);
    assert_eq!(actual.code, expected.code);
    assert_eq!(actual.span, expected.span);
    assert_eq!(actual.notes, expected.notes);
    assert_eq!(actual.file.as_ref().map(|src| &src.path), expected.file.as_ref().map(|src| &src.path));
}

#[test]
fn close_cancels_only_real_owned_work_and_returns_the_original_error() {
    let mut vm = loaded(SCOPED);
    install_single_worker(&mut vm);
    let foreign = call(&mut vm, "held_timer", vec![]);
    let ready = call(&mut vm, "channel", vec![]);
    let left = call(&mut vm, "channel", vec![]);
    let right = call(&mut vm, "channel", vec![]);
    let mut control = loaded(SCOPED);
    let (ledger, scope, entry) = Ledger::test_scope();
    vm.ordinary_owner = Some(entry);
    let check = catch_unwind(AssertUnwindSafe(|| {
        let err = vm.call_function(0, "failing_entry",
            vec![foreign.clone(), ready.clone(), left.clone(), right], Span::default()).unwrap_err();
        let first = err.diagnostic(vm.project().unwrap());
        assert_eq!(first.message, "runtime error: assertion failed");
        let stop = Instant::now() + WAIT;
        let observed_version = loop {
            let (parked, version) = probe_pair_park();
            if parked == 1 && matches!(call(&mut control, "ready_count", vec![ready.clone()]), Value::Int(1)) {
                break version;
            }
            assert!(Instant::now() < stop, "owned selector did not reach its actual wait");
            std::thread::yield_now();
        };
        let (_, live, before) = ledger.snapshot();
        assert_eq!(live, 3);
        let closing = scope.on_error(first.clone(), WAIT);
        assert_eq!(closing.status, DrainStatus::Quiet);
        assert_eq!(closing.diagnostics.len(), 1);
        assert_original(&closing.diagnostics[0], &first);
        let (parked, version) = probe_pair_park();
        assert_eq!(parked, 0, "scope close did not release the owned selector wait");
        // Other parallel library tests may advance the process-wide channel
        // version; this scope close must only ever leave it unchanged or newer.
        assert!(version >= observed_version, "shared channel version regressed");
        assert!(matches!(call(&mut control, "ready_count", vec![ready]), Value::Int(1)));
        assert!(matches!(call(&mut control, "done", vec![foreign.clone()]), Value::Bool(false)));
        let (reserved, live, after) = ledger.snapshot();
        assert_eq!((reserved, live), (0, 0));
        for route in [Route::Ordinary, Route::Resumed, Route::Deadline] {
            let ids = before.iter().filter_map(|event| match *event {
                Event::Bound(id, _, _, actual) if actual == route => Some(id),
                _ => None,
            }).collect::<Vec<_>>();
            let [only] = ids.as_slice() else { panic!("expected one real item for {route:?}") };
            assert!(after.contains(&Event::Terminal(*only, TaskOutcome::Cancelled)));
            assert!(after.contains(&Event::Retired(*only)));
        }
    }));
    // These controls are test-owned. If an observation fails, release their
    // waits through the old APIs; do not let that stand in for the proof.
    call(&mut control, "release_pair", vec![left]);
    let released = call(&mut control, "release", vec![foreign]);
    finish(vm);
    check.unwrap_or_else(|failure| resume_unwind(failure));
    assert!(matches!(released, Value::Bool(true)));
}

#[test]
fn accepted_reservation_binds_late_and_preserves_foreign_task_and_token() {
    let mut vm = loaded(SCOPED);
    install_single_worker(&mut vm);
    let queue = vm.scheduler.as_ref().unwrap().queue().clone();
    let (ledger, scope, entry) = Ledger::test_scope();
    let reservation = entry.reserve().unwrap();
    let first = diagnostic();
    let report = scope.on_error(first.clone(), Duration::ZERO);
    assert_eq!(report.status, DrainStatus::TimedOut);
    assert_original(&report.diagnostics[0], &first);
    assert_eq!(report.diagnostics[1].code.as_deref(), Some("E_ROOT_DRAIN_TIMEOUT"));
    assert!(entry.reserve().is_none());

    let token = Arc::new(AtomicBool::new(false));
    let (owned, cancel, body) = create_owned_task_state(
        Some(token.clone()), None, queue.identity(), Some(reservation), Route::Ordinary,
    );
    // A foreign task can share both the old structured link and the user's
    // token. It gets neither the private flag nor a ledger membership.
    let (foreign, foreign_cancel) = create_task_state(Some(token.clone()), Some(owned), queue.identity());
    assert!(cancel.is_cancelled());
    assert!(!foreign_cancel.is_cancelled());
    assert!(!token.load(Ordering::SeqCst));
    task_finish(foreign);
    queue.submit_task(vm.project().unwrap().clone(), 0, "idle".into(), vec![], owned, cancel, false, body, None);
    finish(vm);
    assert_eq!(probe_resume(foreign), (0, false, false));
    assert_eq!(probe_resume(owned), (0, true, false));
    assert!(!token.load(Ordering::SeqCst));
    let (reserved, live, events) = ledger.snapshot();
    assert_eq!((reserved, live), (0, 0));
    assert!(events.contains(&Event::Retired(owned)));
    assert!(!events.iter().any(|event| matches!(*event, Event::Bound(id, ..) if id == foreign)));
}

#[test]
fn true_terminal_with_service_tail_is_not_a_quiet_certificate_after_timeout() {
    let mut vm = loaded(SCOPED);
    install_single_worker(&mut vm);
    let foreign = call(&mut vm, "held_timer", vec![]);
    let probe = vm.scheduler.as_ref().unwrap().queue().probe_deadline_retirement();
    let mut control = loaded(SCOPED);
    let (ledger, scope, entry) = Ledger::test_scope();
    vm.ordinary_owner = Some(entry);
    let check = catch_unwind(AssertUnwindSafe(|| {
        call(&mut vm, "immediate", vec![]);
        assert_eq!(probe.terminal.recv_timeout(WAIT).unwrap(), 2);
        let first = diagnostic();
        let elapsed = Instant::now();
        let result = scope.on_error(first.clone(), Duration::from_millis(20));
        assert!(elapsed.elapsed() >= Duration::from_millis(20));
        assert_eq!(result.status, DrainStatus::TimedOut);
        assert_eq!(result.diagnostics.len(), 2);
        assert_original(&result.diagnostics[0], &first);
        assert_eq!(result.diagnostics[1].code.as_deref(), Some("E_ROOT_DRAIN_TIMEOUT"));
        let (_, live, events) = ledger.snapshot();
        assert_eq!(live, 1);
        assert!(events.iter().any(|event| matches!(*event, Event::Terminal(_, TaskOutcome::Completed))));
        assert!(!events.iter().any(|event| matches!(*event, Event::Retired(_))));
        assert!(matches!(call(&mut control, "done", vec![foreign.clone()]), Value::Bool(false)));
        probe.release.send(()).unwrap();
        assert_eq!(probe.retired.recv_timeout(WAIT).unwrap(), 1);
        assert_eq!(ledger.snapshot().1, 0);
    }));
    drop(probe);
    let released = call(&mut control, "release", vec![foreign]);
    finish(vm);
    check.unwrap_or_else(|failure| resume_unwind(failure));
    assert!(matches!(released, Value::Bool(true)));
}
