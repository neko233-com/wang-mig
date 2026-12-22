use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{call, finish, index, install_single_worker, loaded};
use crate::builtins::{probe_resume, probe_scope, TaskOutcome};
use crate::checker::CheckedProject;
use crate::driver::build_sources;
use crate::ir::{executable_body, ResumeEdge, Statement, RESUME_PRODUCED_DEADLINE};
use crate::scheduler::ordinary_ownership::{DrainStatus, Event, Ledger, Origin, Route};
use crate::value::Shared;
use crate::{Diagnostic, Span, Value};

const SOURCE: &str = include_str!("../../../tests/fixtures/deadline_start_local.wang.txt");
const WAIT: Duration = Duration::from_secs(5);

fn check(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

fn assert_plan(project: &CheckedProject) {
    let key = format!("m{}::wait_local", project.entry);
    let body = executable_body(project, &project.functions[&key]).unwrap().unwrap();
    let plan = project.continuation(&key).unwrap();
    let start = plan.deadline_start.as_ref().unwrap();
    let prefix = start.prefix(body).unwrap();
    assert!(matches!(prefix, [bind] if matches!(&bind.op,
        Statement::Bind { name, .. } if name == "delay")));
    assert!(matches!(&start.delay(body).unwrap().kind,
        crate::ast::ExprKind::Ident(name) if name == "delay"));
    assert_eq!(plan.packed_targets(), RESUME_PRODUCED_DEADLINE);
    assert_eq!(plan.packed_edges(), 0);
    assert!(plan.spills.is_empty());
    let [site] = plan.sites.as_slice() else { panic!("expected precisely one resume site") };
    assert!(matches!(site.edge, ResumeEdge::Stop));
    assert_eq!(site.incoming_mask, 0);
    assert_eq!(site.outgoing_mask, 0);

    let main = &project.functions[&project.main_key().unwrap()];
    let unrelated = executable_body(project, main).unwrap().unwrap();
    assert!(start.prefix(unrelated).is_none());
    assert!(start.delay(unrelated).is_none());
}

#[test]
fn checked_deadline_local_keeps_the_same_layout_after_recheck() {
    let source = check(SOURCE).unwrap();
    assert_plan(&source);
    let rebuilt = check(SOURCE).unwrap();
    assert!(!Arc::ptr_eq(&source, &rebuilt));
    assert_plan(&rebuilt);

    // The older inline duration is not required to use the new binding.
    let declaration = SOURCE.split_inclusive('\n')
        .find(|line| line.trim_end_matches(['\r', '\n']) == "    let delay: int32 = base + 1;")
        .expect("the fixture must contain its exact duration declaration");
    let inline = SOURCE.replacen(declaration, "", 1)
        .replacen("Task.AfterMs(delay)", "Task.AfterMs(base + 1)", 1);
    let old = check(&inline).unwrap();
    let key = format!("m{}::wait_local", old.entry);
    let body = executable_body(&old, &old.functions[&key]).unwrap().unwrap();
    let plan = old.continuation(&key).unwrap();
    assert!(plan.deadline_start.as_ref().unwrap().prefix(body).unwrap().is_empty());
    assert_eq!(plan.packed_targets(), RESUME_PRODUCED_DEADLINE);
}

#[test]
fn unproved_deadline_local_shapes_are_only_checked_never_run() {
    let initializer = "let delay: int32 = base + 1;";
    let cases = [
        (initializer, "var delay: int32 = base + 1;", "one fresh immutable checked int32"),
        (initializer, "let delay: int32 = base + 1;\n    let extra: int32 = base;", "one fresh immutable checked int32"),
        (initializer, "let delay: int32 = base / 2;", "one fresh immutable checked int32"),
        ("Task.AfterMs(delay)", "Task.AfterMs(delay + 0)", "must be the direct duration operand"),
        ("if (ready)", "if (ready && delay == base)", "start local cannot be read outside"),
    ];
    for (from, to, expected) in cases {
        assert_eq!(SOURCE.matches(from).count(), 1);
        let result = check(&SOURCE.replace(from, to));
        let errors = result.err().expect("unsupported source was accepted");
        assert!(errors.iter().any(|error| {
            error.code.as_deref() == Some("E_TASK_RESUME_UNPROVEN")
                && error.message.contains(expected) && error.span.is_some()
        }), "{expected}: {errors:?}");
    }
}

const PROBE: &str = r#"
fn new_output() -> Channel<int64> { return Channel.Create(1); }
fn read_output(out: Channel<int64>) -> int64 { return out.ReceiveOr(0); }
fn companion(out: Channel<int64>) { out.TrySend(91); }
fn start_companion(out: Channel<int64>) -> Task { return Task.Launch(companion, out); }
fn unowned_deadline() -> Task {
    let duration: int32 = 60000;
    return Task.AfterMs(duration);
}
fn is_done(t: Task) -> bool { return t.IsDone(); }
fn release(t: Task) -> bool { return t.Cancel(); }
fn first_error() { Assert(false); }
"#;

fn until(expectation: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !check() {
        assert!(Instant::now() < deadline, "{expectation}");
        std::thread::yield_now();
    }
}

#[test]
fn owned_deadline_local_releases_the_only_worker_before_scope_close() {
    let program = format!("{SOURCE}\n{PROBE}");
    let mut vm = loaded(&program);
    install_single_worker(&mut vm);
    let mut control = loaded(&program);
    let foreign = call(&mut vm, "unowned_deadline", vec![]);
    let output = call(&mut vm, "new_output", vec![]);
    let signal = call(&mut vm, "new_output", vec![]);
    let owner = Arc::new(Mutex::new(Shared::Int(37)));
    let (ledger, close, entry) = Ledger::test_scope();
    let mut close = Some(close);
    vm.ordinary_owner = Some(entry);

    let result = catch_unwind(AssertUnwindSafe(|| {
        let waiter = call(&mut vm, "launch_local", vec![
            Value::Int(59999), output.clone(), Value::Arc(owner.clone()),
        ]);
        let (mut frame, mut child) = (0, 0);
        until("the checked local timer was never registered as the only dependency", || {
            let (_, _, events) = ledger.snapshot();
            if let Some(id) = events.iter().find_map(|event| match *event {
                Event::Bound(id, Origin::Entry, None, Route::Resumed) => Some(id),
                _ => None,
            }) {
                frame = id;
            }
            if let Some(id) = events.iter().find_map(|event| match *event {
                Event::Bound(id, Origin::ResumeProducer(from), Some(parent), Route::Deadline)
                    if from == frame && parent == frame => Some(id),
                _ => None,
            }) {
                child = id;
            }
            // Bound reserves ownership before TaskSlot insertion. Queued is
            // reported only after the real timer was admitted; still require
            // this same child to have an actual pending continuation waiter.
            child != 0 && events.contains(&Event::Queued(child))
                && probe_resume(child).0 == 1 && !probe_scope(child).2
        });
        assert!(!probe_scope(frame).2);
        assert!(Arc::strong_count(&owner) > 1);

        // This is a real queued Wang worker, not an observation from the test
        // thread or the timer service. The parked frame has no ready delivery.
        call(&mut vm, "start_companion", vec![signal.clone()]);
        until("the only worker did not execute a real companion during the wait", || {
            matches!(call(&mut control, "read_output", vec![signal.clone()]), Value::Int(91))
        });
        assert_eq!(probe_resume(child).0, 1);
        assert!(!probe_scope(child).2);
        let before = ledger.snapshot().2;
        assert!(before.iter().any(|event| matches!(event, Event::Running(_))));
        let _ = index(&before, Event::FrameTurn(frame, None));
        assert!(!before.contains(&Event::FrameTurn(frame, Some(1))));

        let first = vm.call_function(0, "first_error", vec![], Span::default())
            .unwrap_err().diagnostic(vm.project().unwrap());
        assert_eq!(first.message, "runtime error: assertion failed");
        vm.ordinary_owner = None;
        let drained = close.take().unwrap().on_error(first.clone(), WAIT);
        assert_eq!(drained.status, DrainStatus::Quiet);
        let [observed] = drained.diagnostics.as_slice() else {
            panic!("owned closure changed the number of diagnostics");
        };
        assert_eq!(observed.message, first.message);
        assert_eq!(observed.code, first.code);
        assert_eq!(observed.span, first.span);
        assert_eq!(observed.notes, first.notes);
        assert!(Arc::ptr_eq(observed.file.as_ref().unwrap(), first.file.as_ref().unwrap()));
        assert!(matches!(call(&mut control, "is_done", vec![waiter]), Value::Bool(true)));
        assert!(matches!(call(&mut control, "read_output", vec![output]), Value::Int(0)));
        assert!(matches!(call(&mut control, "is_done", vec![foreign.clone()]), Value::Bool(false)));
        assert_eq!(probe_resume(child), (0, true, false));
        assert_eq!(Arc::strong_count(&owner), 1);
        let (offered, live, after) = ledger.snapshot();
        assert_eq!((offered, live), (0, 0));
        assert!(after.contains(&Event::DeadlineClaimed(child)));
        for id in [frame, child] {
            let terminal = index(&after, Event::Terminal(id, TaskOutcome::Cancelled));
            let retired = index(&after, Event::Retired(id));
            assert!(terminal < retired);
            assert!(index(&after, Event::BodyRetired(id)) < retired);
        }
        assert!(!after.contains(&Event::FrameTurn(frame, Some(1))));
    }));
    // A failed assertion can only clean the domains this fixture created.
    vm.ordinary_owner = None;
    if let Some(close) = close {
        let _ = close.on_error(Diagnostic::error_plain("test cleanup"), WAIT);
    }
    let released_foreign = call(&mut control, "release", vec![foreign]);
    finish(vm); // checks one real reaped worker, not a configured thread count
    result.unwrap_or_else(|error| resume_unwind(error));
    assert!(matches!(released_foreign, Value::Bool(true)));
}
