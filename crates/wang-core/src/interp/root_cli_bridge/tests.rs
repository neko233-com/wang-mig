use super::*;
use crate::driver::build_sources;

#[cfg(feature = "private-win64-managed-task-vm")]
#[path = "managed_task_tests.rs"]
mod managed_task;

fn authored_deadline_source(n: i32) -> crate::driver::FreshCliDeadlineFixture {
    authored_deadline_source_with_suffix(n, " -> int32", "return result;")
}

fn authored_deadline_print_source(n: i32) -> crate::driver::FreshCliDeadlineFixture {
    authored_deadline_source_with_suffix(n, "", "Io.Println(result);")
}

fn authored_deadline_source_with_suffix(
    n: i32, ret: &str, suffix: &str,
) -> crate::driver::FreshCliDeadlineFixture {
    use std::io::Write;
    use std::sync::atomic::{AtomicU32, Ordering};

    static NEXT: AtomicU32 = AtomicU32::new(0);
    let path = std::env::temp_dir().join(format!(
        "wang-authored-deadline-{}-{}.wang",
        std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed),
    ));
    let mut source = std::fs::File::create_new(&path).unwrap();
    write!(source, r#"
        async fn echo(n: int32) -> int32 {{
            let deadline: Task = Task.AfterMs(n);
            let ready: bool = await deadline.Join();
            Assert(ready);
            return n;
        }}
        fn main(){ret} {{
            let pending: Task<int32> = Task.Launch(echo, {n});
            let result: int32 = await pending;
            {suffix}
        }}
    "#).unwrap();
    drop(source);
    let project = crate::manifest::Project::discover(&path).unwrap();
    let ordinary = crate::driver::build_fresh_cli_source(&project, None);
    let staged = crate::driver::build_fresh_cli_deadline_fixture(&project);
    std::fs::remove_file(&path).unwrap();
    let Err(errors) = ordinary else { panic!("the ordinary CLI source unexpectedly gained authority") };
    assert_eq!(errors[0].code.as_deref(), Some("E_TYPED_TASK_LEAF"));
    staged.expect("checked real source and private loader eventually prove the selected worker")
}

fn settle_authored_fixture(
    mut run: super::checked_deadline::DeadlineRun,
) -> super::checked_deadline::Progress {
    use super::checked_deadline::Progress;
    let progress = run.finish_until(std::time::Instant::now() + Duration::from_secs(5));
    if let Progress::Retained(debt) = progress {
        // A failing in-process oracle must not detach an unverified live
        // original on unwind. The bounded outer test process owns failure.
        std::mem::forget(run);
        panic!("authored fixture could not retire exact root custody: {debt:?}");
    }
    progress
}

#[test]
fn authored_typed_deadline_returns_i32_or_reports_real_failure_and_timeout() {
    use super::checked_deadline::Progress;
    use super::super::typed_task::DeadlineFixtureConfig;
    use crate::timer_queue::owned::ReactorRetirement;

    for (n, error) in [(7, None), (-1, Some("E_TYPED_TASK_FAILED")), (60000, Some("E_TYPED_TASK_TIMEOUT"))] {
        let pending_case = n == 60000;
        let run = Vm::<StdHost>::invoke_authored_deadline_fixture(
            authored_deadline_source(n),
            DeadlineFixtureConfig {
                observe_budget: if pending_case { Duration::ZERO } else { Duration::from_secs(5) },
                pre_bind_budget: None,
                prove_armed: pending_case,
                pin_retirement: false,
            },
        ).unwrap();
        let Progress::Finished { result, reactor, worker: Some(worker) } = settle_authored_fixture(run)
            else { panic!("exact original worker was not joined") };
        match error {
            None => assert_eq!(result.unwrap(), 7),
            Some(code) => {
                let Err(FreshCliFailure::Run(diagnostics)) = result
                    else { panic!("expected real worker/observer diagnostic") };
                assert_eq!(diagnostics.len(), 1);
                assert_eq!(diagnostics[0].code.as_deref(), Some(code));
            }
        }
        if n == -1 {
            assert_eq!(reactor, ReactorRetirement::NeverStarted);
        } else {
            let ReactorRetirement::Joined(timer) = reactor else { panic!("no exact original reactor") };
            assert_ne!(timer, worker);
        }
    }
}


#[derive(Clone, Default)]
struct CapturedDeadlineStdout(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for CapturedDeadlineStdout {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
}

#[test]
fn authored_typed_deadline_prints_only_after_original_pre_bind_retirement() {
    use super::checked_deadline::Progress;
    use super::super::typed_task::DeadlineFixtureConfig;
    use crate::timer_queue::owned::ReactorRetirement;

    let output = CapturedDeadlineStdout::default();
    let run = Vm::<StdHost>::invoke_authored_deadline_with_stdout_fixture(
        authored_deadline_print_source(7),
        DeadlineFixtureConfig {
            observe_budget: Duration::from_secs(5), pre_bind_budget: None,
            prove_armed: false, pin_retirement: false,
        },
        output.clone(),
    ).unwrap();
    let finished_before_post_main_close = run.pre_bind_physical();
    let bound = run.bound_int32();
    let printed = output.0.lock().unwrap().clone();
    let final_result = settle_authored_fixture(run);
    let Progress::Finished {
        result: Ok(0), reactor: ReactorRetirement::Joined(reactor), worker: Some(worker),
    } = final_result else { panic!("authored print failed after exact retirement") };
    assert_eq!(finished_before_post_main_close, Some((ReactorRetirement::Joined(reactor), Some(worker))));
    assert_ne!(reactor, worker);
    assert_eq!(bound, Some(7));
    assert_eq!(printed.as_slice(), b"7\n");
    assert_eq!(output.0.lock().unwrap().as_slice(), b"7\n");
}

#[test]
fn authored_typed_deadline_retains_original_owners_and_never_promotes_timed_close() {
    use super::checked_deadline::{CloseDebt, Progress};
    use super::super::typed_task::DeadlineFixtureConfig;
    use crate::timer_queue::owned::ReactorRetirement;

    let output = CapturedDeadlineStdout::default();
    let mut run = Vm::<StdHost>::invoke_authored_deadline_with_stdout_fixture(
        authored_deadline_print_source(0),
        DeadlineFixtureConfig {
            observe_budget: Duration::from_secs(5), pre_bind_budget: Some(Duration::ZERO),
            prove_armed: false, pin_retirement: true,
        },
        output.clone(),
    ).unwrap();
    let active = run.pre_bind_active();
    let bound = run.bound_int32();
    let natural = run.pre_bind_physical();
    let printed_before_release = output.0.lock().unwrap().clone();
    let probe = run.take_probe();
    let first = run.finish_until(std::time::Instant::now());
    let origins = run.retained_origins();
    let released = probe.as_ref().is_some_and(|probe| probe.release.send(()).is_ok());
    let inactive = probe.as_ref().and_then(|probe| probe.retired.recv_timeout(Duration::from_secs(5)).ok());
    let final_result = settle_authored_fixture(run);

    assert_eq!(active, Some(1));
    assert!(bound.is_none());
    assert!(natural.is_none());
    assert!(printed_before_release.is_empty());
    assert!(output.0.lock().unwrap().is_empty(), "retry must never resume authored print");
    assert!(released);
    assert_eq!(inactive, Some(0));
    assert!(matches!(first, Progress::Retained(CloseDebt::Timeout)), "{first:?}");
    let Progress::Finished {
        result: Err(FreshCliFailure::Run(diagnostics)),
        reactor: ReactorRetirement::Joined(timer),
        worker: Some(worker),
    } = final_result else { panic!("the same exact owner did not finish with closed resources") };
    assert_eq!(origins, Some((timer, worker)));
    assert_ne!(timer, worker);
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code.as_deref(), Some("E_ROOT_DRAIN_TIMEOUT"));
}


const ERROR: &str = r#"
fn stop() { Assert(false); }
fn main() {
    let delay: int32 = 5000;
    let timer = Task.AfterMs(delay);
    Assert(!timer.IsDone());
    stop();
}
"#;

const HEALTHY: &str = r#"
fn main(args: [string]) -> int32 {
    let immediately: int32 = 0;
    let done = Task.AfterMs(immediately);
    Assert(done.Join());
    Task.AfterMs(immediately);
    if (args[0] == "zero") { return 0; }
    AssertEq(args[0], "nonzero");
    return 37;
}
"#;

const FALLBACK: &str = r#"
var loads: int64 = 0;
fn start() -> Task {
    loads += 1;
    let immediately: int32 = 0;
    return Task.AfterMs(immediately);
}
let early: Task = start();
fn main(args: [string]) -> int32 {
    Assert(early.Join());
    AssertEq(loads, 1);
    AssertEq(args[0], "unchanged");
    return 23;
}
"#;

fn source(text: &str) -> Arc<CheckedProject> {
    build_sources("main.wang", &[("main.wang".into(), text.into())]).unwrap()
}

fn policy(program: &CheckedProject) -> BTreeSet<String> {
    program.referenced_capabilities().map(str::to_owned).collect()
}

fn cold(program: &Arc<CheckedProject>) -> Arc<CheckedProject> {
    let rebuilt = Arc::new((**program).clone());
    assert!(!Arc::ptr_eq(program, &rebuilt));
    rebuilt
}

fn armed<'p>(project: &'p Arc<CheckedProject>, allowed: Option<&BTreeSet<String>>) -> Root<'p, &'p FnDef> {
    let vm = load_fresh(project, allowed, vec![]).unwrap();
    match (FreshCli { vm, project }).arm() {
        Ok(armed) => armed,
        Err(_) => panic!("expected this independently checked entry to arm"),
    }
}

fn checked_error(outcome: &Result<Value, RuntimeError>, project: &CheckedProject) -> Diagnostic {
    let first = outcome.as_ref().unwrap_err().diagnostic(project);
    let file = first.file.as_ref().unwrap();
    let span = first.span.unwrap();
    assert_eq!(first.message, "runtime error: assertion failed");
    assert_eq!(&file.text[span.start as usize..span.end as usize], "Assert(false);");
    assert_eq!(first.notes.len(), 2);
    assert!(first.notes[0].starts_with("in `stop`"));
    assert!(first.notes[1].starts_with("in `main`"));
    first
}

fn assert_first(found: &Diagnostic, original: &Diagnostic) {
    assert_eq!(found.severity, original.severity);
    assert_eq!(found.message, original.message);
    assert_eq!(found.code, original.code);
    assert_eq!(found.span, original.span);
    assert_eq!(found.notes, original.notes);
    assert!(Arc::ptr_eq(found.file.as_ref().unwrap(), original.file.as_ref().unwrap()));
}

#[test]
fn checked_source_and_rebuilt_abi2_preserve_the_first_error_on_scoped_close() {
    let live = source(ERROR);
    let rebuilt = cold(&live);
    let live_proof = Eligibility::prove(&live).unwrap();
    let cold_entry = Vm::<StdHost>::run_entry(&rebuilt).unwrap();
    assert!(!live_proof.matches(&rebuilt, cold_entry));
    assert!(Eligibility::prove(&rebuilt).unwrap().matches(&rebuilt, cold_entry));

    let root = armed(&live, Some(&policy(&live))).invoke();
    let original = checked_error(&root.state, &live);
    let Err(FreshCliFailure::Run(diagnostics)) = root.finish(ROOT_ERROR_GRACE) else {
        panic!("an owned source error must remain an error");
    };
    assert_eq!(diagnostics.len(), 1);
    assert_first(&diagnostics[0], &original);

    // The independent rebuilt checked project keeps the same error contract.
    let root = armed(&rebuilt, None).invoke();
    let original = checked_error(&root.state, &rebuilt);
    // Capture only the real timer's retirement tail. The fence is registered
    // after main, so it cannot create work or alter eligibility.
    let probe = root.vm.scheduler.as_ref().unwrap().queue().probe_deadline_retirement();
    let Err(FreshCliFailure::Run(diagnostics)) = root.finish(Duration::ZERO) else {
        panic!("timeout must not make this invocation successful");
    };
    assert_eq!(diagnostics.len(), 2);
    assert_first(&diagnostics[0], &original);
    assert_eq!(diagnostics[1].code.as_deref(), Some("E_ROOT_DRAIN_TIMEOUT"));
    let wait = Duration::from_secs(5);
    assert_eq!(probe.terminal.recv_timeout(wait).unwrap(), 1);
    probe.release.send(()).unwrap();
    assert_eq!(probe.retired.recv_timeout(wait).unwrap(), 0);
}

#[test]
fn fresh_success_and_pre_authority_fallback_keep_old_load_and_exit_semantics() {
    let good = source(HEALTHY);
    assert!(Eligibility::prove(&good).is_ok());
    assert_eq!(Vm::run_fresh_cli(good.clone(), Some(&policy(&good)), vec!["nonzero".into()]).unwrap(), 37);
    assert_eq!(Vm::run_fresh_cli(cold(&good), None, vec!["zero".into()]).unwrap(), 0);

    // Valid cold initialization may itself start a timer. This is not
    // adopted into an ownership domain, and main sees the original loaded
    // globals and arguments. The fallback must not load another generation.
    let ordinary = cold(&source(FALLBACK));
    assert_eq!(
        Eligibility::prove(&ordinary).err(),
        Some(super::super::root_eligibility::Declined::UnownedProducer),
    );
    assert_eq!(Vm::run_fresh_cli(ordinary, None, vec!["unchanged".into()]).unwrap(), 23);

    // Legacy load/capability diagnostics win before reaching a missing main.
    // Only load preflight occurs; the initializer must not run.
    let library = source(r#"
        fn initialize() -> int64 {
            Io.Println("must not run");
            return 0;
        }
        let init = initialize();
    "#);
    let Err(FreshCliFailure::Load(diagnostics)) =
        Vm::run_fresh_cli(library, Some(&BTreeSet::new()), vec![])
    else {
        panic!("the old capability preflight must win over entry inspection");
    };
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code.as_deref(), Some("E_MODULE_DENIED"));
}

const JOIN_WITNESS: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/OrdinaryJoinEntryWitness.wang",
));

fn join_witness_events(
    project: Arc<CheckedProject>, allowed: Option<&BTreeSet<String>>,
) -> Vec<crate::scheduler::ordinary_ownership::Event> {
    use std::time::Instant;

    assert!(Eligibility::prove(&project).is_ok());
    let mut receipt = None;
    assert_eq!(Vm::<StdHost>::run_fresh_cli_inner(project, allowed, vec![], None, Some(&mut receipt)).unwrap(), 0);
    let ledger = receipt.expect("the ordinary fresh CLI entry did not arm");
    // Task.Join can return just before its same worker drops BodyReceipt.
    let stop = Instant::now() + Duration::from_secs(4);
    loop {
        let (reserved, live, events) = ledger.snapshot();
        if (reserved, live) == (0, 0) {
            break events;
        }
        assert!(Instant::now() < stop, "ordinary Join owner did not retire");
        std::thread::yield_now();
    }
}

fn assert_join_witness(
    project: Arc<CheckedProject>, allowed: Option<&BTreeSet<String>>, peer_outcome: crate::builtins::TaskOutcome,
) {
    use crate::builtins::TaskOutcome;
    use crate::scheduler::ordinary_ownership::{Event, Origin, Route};
    let events = join_witness_events(project, allowed);
    let ids = events.iter().filter_map(|event| match *event {
        Event::Bound(id, Origin::Entry, None, Route::Ordinary) => Some(id),
        _ => None,
    }).collect::<Vec<_>>();
    let [peer, observer, independent] = ids.as_slice() else {
        panic!("expected exactly three ordinary Task identities: {events:?}");
    };
    let [peer, observer, independent] = [*peer, *observer, *independent];
    let index = |wanted: Event| {
        let mut occurrences = events.iter().enumerate().filter(|(_, event)| **event == wanted);
        let first = occurrences.next().unwrap_or_else(|| panic!("missing {wanted:?}: {events:?}")).0;
        assert!(occurrences.next().is_none(), "duplicate {wanted:?}: {events:?}");
        first
    };
    let parked = index(Event::JoinParked(observer));
    let unrelated = index(Event::Running(independent));
    let ready = index(Event::JoinReady(observer));
    let suffix = index(Event::JoinSuffix(observer));
    assert!(index(Event::Running(peer)) < parked);
    assert!(index(Event::Running(observer)) < parked);
    assert!(parked < unrelated && unrelated < ready && ready < suffix);
    assert!(unrelated < index(Event::Terminal(peer, peer_outcome)));
    assert!(suffix < index(Event::Terminal(observer, TaskOutcome::Completed)));
    for id in ids {
        let bound = index(Event::Bound(id, Origin::Entry, None, Route::Ordinary));
        let running = index(Event::Running(id));
        let expected = if id == peer { peer_outcome } else { TaskOutcome::Completed };
        let terminal = index(Event::Terminal(id, expected));
        let body = index(Event::BodyRetired(id));
        assert!(bound < running && running < body.min(terminal));
        assert!(body.max(terminal) < index(Event::Retired(id)));
    }
}

#[test]
fn fresh_cli_source_ordinary_join_parks_while_unrelated_worker_runs() {
    let live = source(JOIN_WITNESS);
    let scope = policy(&live);
    assert_join_witness(live, Some(&scope), crate::builtins::TaskOutcome::Completed);
}

#[test]
fn fresh_main_ordinary_join_carries_one_bool_into_two_suffix_instructions() {
    use super::super::ordinary_join::OrdinaryJoinPlan;
    use crate::ir::{executable_body, Statement};
    use crate::scheduler::ordinary_ownership::JoinAdmission;

    let source_text = JOIN_WITNESS
        .replace("fn join_and_report(task: Task, output: Channel<bool>) {\n    let joined = task.Join();\n    output.Send(joined);\n}",
            "fn join_and_report(task: Task, output: Channel<bool>, seed: bool) {\n    let saved = seed;\n    let joined = task.Join();\n    let merged = saved == joined;\n    output.Send(merged);\n}")
        .replace("Task.Launch(join_and_report, target, report)", "Task.Launch(join_and_report, target, report, false)")
        .replace("Assert(report.Receive());", "Assert(!report.Receive());");
    let live = source(&source_text);
    let allowed = policy(&live);
    // The original witness requires the independent worker to start after
    // Parked but before the target settles and the observer's suffix runs.
    // The target completed true; the retained false changes the sent Bool.
    assert_join_witness(live, Some(&allowed), crate::builtins::TaskOutcome::Completed);

    let mutable = source(&source_text.replace("let saved = seed;", "var saved: bool = seed;"));
    assert!(Eligibility::prove(&mutable).is_ok(), "still a valid ordinary fresh program");
    let main = &mutable.functions[&mutable.main_key().unwrap()];
    let launch = executable_body(&mutable, main).unwrap().unwrap().executable_prefix().iter()
        .find_map(|instruction| match &instruction.op {
            Statement::Bind { name, init } if name == "observer" => Some(init),
            _ => None,
        }).expect("authored observer site");
    assert!(OrdinaryJoinPlan::prove(&mutable, launch, JoinAdmission::FreshMainOnly).is_none());
}

#[test]
fn fresh_cli_ordinary_join_parks_while_unrelated_worker_runs() {
    let live = source(JOIN_WITNESS);
    assert_join_witness(live, None, crate::builtins::TaskOutcome::Completed);
}

#[test]
fn production_fresh_main_join_failed_peer_delivers_false_and_retires_same_observer() {
    let fixture = JOIN_WITNESS
        .replace("Assert(release.Receive());", "Assert(release.Receive()); Panic(\"peer failure\");")
        .replace("Task.Launch(peer, started, release)", "Task.LaunchFallible(peer, started, release)")
        .replace("Assert(report.Receive());", "Assert(!report.Receive());")
        .replace("Assert(target.Join());", "Assert(!target.Join()); Assert(target.IsFailed());")
        .replace("17 true", "17 false");
    let project = source(&fixture);
    let allowed = policy(&project);
    assert_join_witness(project, Some(&allowed), crate::builtins::TaskOutcome::Failed);
}

#[test]
fn production_fresh_main_join_helper_and_already_terminal_target_keep_legacy_delivery() {
    use crate::scheduler::ordinary_ownership::Event;
    let via_helper = JOIN_WITNESS
        .replace("fn main() {", r#"
fn launch_observer(task: Task, output: Channel<bool>) -> Task {
    return Task.Launch(join_and_report, task, output);
}
fn main() {"#)
        .replace("Task.Launch(join_and_report, target, report)", "launch_observer(target, report)");
    let already_done = JOIN_WITNESS
        .replace("    let observer = Task.Launch(join_and_report, target, report);\n", "")
        .replace("    AssertEq(marker.Receive(), 17);", r#"    AssertEq(marker.Receive(), 17);
    Assert(target.Join());
    let observer = Task.Launch(join_and_report, target, report);"#);
    for fixture in [via_helper, already_done] {
        let live = source(&fixture);
        let allowed = policy(&live);
        let events = join_witness_events(live, Some(&allowed));
        assert_eq!(events.iter().filter(|event| matches!(event, Event::Bound(..))).count(), 3);
        assert_eq!(events.iter().filter(|event| matches!(event, Event::Retired(..))).count(), 3);
        assert!(!events.iter().any(|event| matches!(event,
            Event::JoinParked(_) | Event::JoinReady(_) | Event::JoinSuffix(_))), "{events:?}");
    }
}

#[test]
fn fresh_main_cancel_linked_join_observer_retires_without_touching_peer() {
    use crate::builtins::{cancel_resume_probe, probe_resume, TaskOutcome};
    use crate::scheduler::ordinary_ownership::{Event, Origin, Route};
    use std::time::Instant;

    let live = source(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/OrdinaryJoinCancelObserver.wang",
    )));
    let allowed = policy(&live);
    assert!(Eligibility::prove(&live).is_ok());
    let mut receipt = None;
    let root = armed(&live, Some(&allowed)).with_join_witness(&mut receipt);
    let ledger = receipt.expect("armed fresh main owns this ledger");

    let (result, cancelled) = std::thread::scope(|threads| {
        let watched = ledger.clone();
        let controller = threads.spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                let ids: Vec<_> = watched.snapshot().2.into_iter().filter_map(|event| match event {
                    Event::Bound(id, Origin::Entry, None, Route::Ordinary) => Some(id),
                    _ => None,
                }).collect();
                if let [peer, observer] = ids.as_slice() {
                    // JoinParked by itself is recorded before the actual insertion.
                    // The target's one linked waiter, in this two-task fixture, is
                    // the observer. The probe calls the existing Task.Cancel path.
                    if probe_resume(*peer).0 == 1 {
                        return Some((*peer, *observer, cancel_resume_probe(*observer)));
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            None
        });
        // Main sends the release even when its finite observer poll expires;
        // the peer has a second finite fall-through if main exits unexpectedly.
        // The scoped controller also has its own deadline and is always joined.
        let result = root.invoke().finish(ROOT_ERROR_GRACE);
        (result, controller.join().expect("owned cancellation controller"))
    });
    let (peer, observer, accepted) = cancelled.expect("no actual linked fresh-main waiter");
    assert!(accepted, "the linked observer did not accept cancellation");
    assert_eq!(result.expect("fresh main fixture did not finish cleanly"), 0);

    let deadline = Instant::now() + Duration::from_secs(4);
    let events = loop {
        let (reserved, live, events) = ledger.snapshot();
        if (reserved, live) == (0, 0) {
            break events;
        }
        assert!(Instant::now() < deadline, "fresh main actors did not retire");
        std::thread::yield_now();
    };
    let once = |event: Event| {
        let indexes = events.iter().enumerate()
            .filter_map(|(i, observed)| (*observed == event).then_some(i)).collect::<Vec<_>>();
        let [index] = indexes.as_slice() else {
            panic!("expected exactly one {event:?}: {events:?}");
        };
        *index
    };
    assert_eq!(events.iter().filter(|event| matches!(event, Event::Bound(..))).count(), 2);
    assert_eq!(events.iter().filter(|event| matches!(event, Event::Terminal(..))).count(), 2);
    assert!(!events.iter().any(|event| matches!(event,
        Event::JoinReady(id) | Event::JoinSuffix(id) if *id == observer
    )), "cancelled observer received a turn: {events:?}");
    let cancelled_terminal = once(Event::Terminal(observer, TaskOutcome::Cancelled));
    let peer_terminal = once(Event::Terminal(peer, TaskOutcome::Completed));
    assert!(once(Event::JoinParked(observer)) < cancelled_terminal);
    assert!(cancelled_terminal < peer_terminal);
    for (id, terminal) in [(observer, cancelled_terminal), (peer, peer_terminal)] {
        let body = once(Event::BodyRetired(id));
        let retired = once(Event::Retired(id));
        assert!(once(Event::Running(id)) < terminal.min(body));
        assert!(terminal.max(body) < retired);
    }
    assert_eq!(probe_resume(peer), (0, false, false));
    assert_eq!(probe_resume(observer), (0, true, false));
}

#[test]
fn fresh_main_alias_waiters_release_exact_pins_after_one_cancel_and_one_delivery() {
    use crate::builtins::{cancel_resume_probe, probe_fresh_join_links, probe_resume, TaskOutcome};
    use crate::scheduler::ordinary_ownership::{Event, Origin, Route};
    use std::time::Instant;

    let fixture = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/OrdinaryJoinAliasWaitPins.wang",
    ));
    let live = source(fixture);
    let rebuilt = cold(&live);
    let allowed = policy(&live);
    for (project, policy) in [(live, Some(&allowed)), (rebuilt, None)] {
        assert!(Eligibility::prove(&project).is_ok());
        let mut receipt = None;
        let root = armed(&project, policy).with_join_witness(&mut receipt);
        let ledger = receipt.expect("ordinary fresh root must arm");

        let (result, observation) = std::thread::scope(|threads| {
            let watched = ledger.clone();
            let controller = threads.spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < deadline {
                    let ids: Vec<_> = watched.snapshot().2.into_iter().filter_map(|event| {
                        match event {
                            Event::Bound(id, Origin::Entry, None, Route::Ordinary) => Some(id),
                            _ => None,
                        }
                    }).collect();
                    if let [peer, first, second] = ids.as_slice() {
                        // Require actual weak backlinks and their matching
                        // owning index entries, not merely dispatch.
                        if let Some(links) = probe_fresh_join_links(*peer, *first, *second) {
                            return Some((*peer, *first, *second, links, cancel_resume_probe(*first)));
                        }
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                None
            });
            // Main releases the peer before assertions; the peer and the
            // controller also have independent finite deadlines.
            let result = root.invoke().finish(ROOT_ERROR_GRACE);
            (result, controller.join().expect("owned controller"))
        });
        let (peer, first, second, links, accepted) =
            observation.expect("both live ordinary aliases must park on the exact peer");
        assert!(accepted);
        assert_eq!(result.expect("lawful joined outcomes"), 0);

        let deadline = Instant::now() + Duration::from_secs(4);
        let events = loop {
            let (reserved, live, events) = ledger.snapshot();
            if (reserved, live) == (0, 0) && links.iter().all(|link| link.strong_count() == 0) {
                break events;
            }
            assert!(Instant::now() < deadline, "parked registration or obligations remain");
            std::thread::yield_now();
        };
        assert!(links.iter().all(|link| link.upgrade().is_none()));
        let once = |wanted| {
            let hits: Vec<_> = events.iter().enumerate()
                .filter_map(|(at, event)| (*event == wanted).then_some(at)).collect();
            let [at] = hits.as_slice() else { panic!("expected one {wanted:?}: {events:?}") };
            *at
        };
        let a = once(Event::Terminal(first, TaskOutcome::Cancelled));
        let p = once(Event::Terminal(peer, TaskOutcome::Completed));
        let b = once(Event::Terminal(second, TaskOutcome::Completed));
        assert!(once(Event::JoinParked(first)) < once(Event::JoinPinReleased(first)));
        assert!(once(Event::JoinPinReleased(first)) < a && a < p);
        assert!(once(Event::JoinParked(second)) < once(Event::JoinPinReleased(second)));
        assert!(once(Event::JoinPinReleased(second)) < once(Event::JoinReady(second)));
        assert!(once(Event::JoinReady(second)) < once(Event::JoinSuffix(second)));
        assert!(once(Event::JoinSuffix(second)) < b);
        assert!(!events.iter().any(|event| matches!(event,
            Event::JoinReady(id) | Event::JoinSuffix(id) if *id == first
        )), "a cancelled alias was delivered: {events:?}");
        for (task, terminal) in [(peer, p), (first, a), (second, b)] {
            assert!(terminal.max(once(Event::BodyRetired(task))) < once(Event::Retired(task)));
        }
        assert_eq!(probe_resume(peer), (0, false, false));
        assert_eq!(probe_resume(first), (0, true, false));
        assert_eq!(probe_resume(second), (0, false, false));
    }
}

#[test]
fn timerless_stock_error_uses_the_original_worker_bound() {
    use std::os::windows::io::{AsRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};

    fn wait(handle: &OwnedHandle, millis: u32) -> u32 {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn WaitForSingleObject(handle: usize, millis: u32) -> u32;
        }
        // SAFETY: this observation handle duplicates the actual worker handle
        // before teardown. The wait never consumes either handle.
        unsafe { WaitForSingleObject(handle.as_raw_handle() as usize, millis) }
    }

    let project = source(r#"
        fn worker(ready: Channel<bool>) { ready.Send(true); }
        fn stop() { Assert(false); }
        fn main() {
            let ready: Channel<bool> = Channel.Create(1);
            let task: Task = Task.Launch(worker, ready);
            Assert(ready.Receive());
            Assert(task.Join());
            stop();
        }
    "#);
    let allowed = policy(&project);
    let mut witness = None;
    let root = armed(&project, Some(&allowed)).with_join_witness(&mut witness).invoke();
    let original = checked_error(&root.state, &project);
    let mut must_not_terminate = |_: &[Diagnostic]| -> std::convert::Infallible {
        std::process::exit(97);
    };
    let (result, physical) = root.finish_with_terminal(ROOT_ERROR_GRACE, Some(&mut must_not_terminate));
    let Err(FreshCliFailure::Run(diagnostics)) = result else { panic!("expected original error") };
    assert_eq!(diagnostics.len(), 1);
    assert_first(&diagnostics[0], &original);
    assert_eq!(physical, Some((2, 0)));

    let root = armed(&project, Some(&allowed)).with_join_witness(&mut witness).invoke();
    let original = checked_error(&root.state, &project);
    let ledger = witness.take().expect("exact ordinary root");
    let Some(SchedulerBinding::Owned(pool)) = root.vm.scheduler.as_ref() else { panic!("owned pool") };
    let (entered, release, workers) = pool.fence_ordinary_worker_exit();
    assert_eq!(workers.len(), 2);

    struct ObservedTerminal;
    let mut observation = None;
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut release = Some(release);
        let mut terminal = |diagnostics: &[Diagnostic]| -> std::convert::Infallible {
            let (reserved, live, _) = ledger.snapshot();
            let held = entered.recv_timeout(ROOT_ERROR_GRACE).ok().and_then(|origin| {
                workers.iter().find(|(id, _)| *id == origin).map(|(_, handle)| wait(handle, 0))
            });
            let released = release.take().expect("linear terminal").send(()).is_ok();
            let until = Instant::now() + ROOT_ERROR_GRACE;
            if workers.iter().any(|(_, handle)| {
                let budget = until.saturating_duration_since(Instant::now()).as_millis() as u32;
                wait(handle, budget) != WAIT_OBJECT_0
            }) {
                std::process::exit(98);
            }
            // Test-only escape: never unwind until both original OS worker
            // objects are signaled. Production's CLI callback exits instead.
            observation = Some((diagnostics.to_vec(), held, released, reserved, live));
            std::panic::panic_any(ObservedTerminal);
        };
        root.finish_with_terminal(Duration::from_millis(500), Some(&mut terminal))
    }));
    assert!(matches!(caught, Err(payload) if payload.is::<ObservedTerminal>()),
        "timerless root must invoke its terminal rather than block on or drop the worker");
    let (diagnostics, held, released, reserved, live) = observation.unwrap();
    assert_eq!(held, Some(WAIT_TIMEOUT), "fenced original worker was physically live on terminal entry");
    assert!(released);
    assert_eq!((reserved, live), (0, 0), "logical ledger was already quiet");
    let [first, debt] = diagnostics.as_slice() else { panic!("original error then one debt") };
    assert_first(first, &original);
    assert_eq!(debt.code.as_deref(), Some("E_ROOT_DRAIN_TIMEOUT"));
}

#[test]
fn ordinary_error_retains_and_reaps_the_original_timer_and_worker_pool() {
    use crate::scheduler::ordinary_error::Debt;
    use crate::timer_queue::owned::ReactorRetirement;

    let project = source(r#"
        fn stop() { Assert(false); }
        fn main() {
            let waiting: Task = Task.AfterMs(60000);
            stop();
        }
    "#);
    let allowed = policy(&project);

    // A natural control travels through the actual stock terminal path. The
    // bounded caller must never re-open or drop an unproved original pool.
    let mut witness = None;
    let root = armed(&project, Some(&allowed)).with_join_witness(&mut witness).invoke();
    let first = checked_error(&root.state, &project);
    let mut unretired = |_: &[Diagnostic]| -> std::convert::Infallible {
        // Same nonreturning terminal rule as the actual executable: no
        // unwinding across still-owned retirement handles on fixture failure.
        std::process::exit(99)
    };
    let (result, physical) = root.finish_with_terminal(ROOT_ERROR_GRACE, Some(&mut unretired));
    let Err(FreshCliFailure::Run(diagnostics)) = result else { panic!("lost original error") };
    let [diagnostic] = diagnostics.as_slice() else { panic!("unexpected extra error") };
    assert_first(diagnostic, &first);
    assert_eq!(physical, Some((2, 0)));

    let mut witness = None;
    let mut root = armed(&project, Some(&allowed)).with_join_witness(&mut witness).invoke();
    let first = checked_error(&root.state, &project);
    let original_pool = match root.vm.scheduler.as_mut() {
        Some(SchedulerBinding::Owned(pool)) => pool,
        _ => panic!("checked ordinary root should own the real original pool"),
    };
    let (entered, release) = original_pool.fence_ordinary_error_timer();
    let bound = Instant::now() + ROOT_ERROR_GRACE;
    let mut drained = root.close.on_error_until(first.clone(), bound);
    if drained.status != DrainStatus::Quiet {
        let _ = release.send(());
        std::process::exit(97);
    }
    let original_timer = entered.recv_timeout(ROOT_ERROR_GRACE);
    let mut owner = original_pool.ordinary_error_owner();
    let before_physical_exit = owner.retire_until(Instant::now() + Duration::from_millis(10));
    let released = release.send(());
    let proof = owner.retire_until(Instant::now() + ROOT_ERROR_GRACE);
    if proof.is_err() {
        // Keep the original borrow/frame alive on the abnormal test edge.
        std::process::exit(98);
    }
    let proof = proof.unwrap();
    assert_eq!(drained.status, DrainStatus::Quiet);
    assert_eq!(before_physical_exit.unwrap_err(), Debt::Timeout);
    assert!(released.is_ok());
    assert_eq!(proof.timer, ReactorRetirement::Joined(original_timer.unwrap()));
    assert_eq!((proof.joined, proof.panicked), (2, 0));
    append_ordinary_error_debt(&mut drained.diagnostics, &Debt::Timeout);
    let [original, timeout] = drained.diagnostics.as_slice() else { panic!("wrong diagnostics") };
    assert_first(original, &first);
    assert_eq!(timeout.code.as_deref(), Some("E_ROOT_DRAIN_TIMEOUT"));
}

#[test]
fn quiet_fresh_root_error_joins_its_ordinary_worker_pool() {
    use crate::builtins::{probe_resume, TaskOutcome};
    use crate::scheduler::ordinary_ownership::{Event, Origin, Route};

    let checked = source(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/FreshRootCloseWorker.wang",
    )));
    let allowed = policy(&checked);
    assert!(Eligibility::prove(&checked).is_ok());
    let mut receipt = None;
    let root = armed(&checked, Some(&allowed)).with_join_witness(&mut receipt).invoke();
    let first = checked_error(&root.state, &checked);
    let ledger = receipt.expect("the real fresh root must have armed");
    let (reserved, live, pending) = ledger.snapshot();
    assert_eq!((reserved, live), (0, 1), "worker must still owe its retirement");
    let worker = pending.iter().filter_map(|event| match *event {
        Event::Bound(id, Origin::Entry, None, Route::Ordinary) => Some(id),
        _ => None,
    }).collect::<Vec<_>>();
    let [worker] = worker.as_slice() else { panic!("expected one owned ordinary worker") };
    assert!(pending.contains(&Event::Running(*worker)));

    // Keep a non-owner reference: dropping the last Arc cannot masquerade
    // as closing the sender and joining actual OS worker handles.
    let handle = root.vm.scheduler.as_ref().unwrap().queue().clone();
    let (result, joined) = root.finish_with_worker_joins(ROOT_ERROR_GRACE);
    let Err(FreshCliFailure::Run(diagnostics)) = result else {
        panic!("quiet cleanup must not turn the root error into success");
    };
    let [diagnostic] = diagnostics.as_slice() else { panic!("expected the original diagnostic") };
    assert_first(diagnostic, &first);
    assert_eq!(joined, Some((2, 0)));
    assert_eq!(Arc::strong_count(&handle), 1);
    drop(handle);

    let (reserved, live, completed) = ledger.snapshot();
    assert_eq!((reserved, live), (0, 0));
    let once = |event: Event| {
        let mut found = completed.iter().enumerate().filter(|(_, seen)| **seen == event);
        let at = found.next().expect("expected real retirement event").0;
        assert!(found.next().is_none(), "duplicated retirement event");
        at
    };
    let terminal = once(Event::Terminal(*worker, TaskOutcome::Cancelled));
    let body = once(Event::BodyRetired(*worker));
    assert!(terminal < body && body < once(Event::Retired(*worker)));
    assert_eq!(probe_resume(*worker), (0, true, false));
}

#[test]
fn fresh_ordinary_receive_rearms_without_a_worker_and_cancels_without_dequeue() {
    use crate::builtins::{cancel_resume_probe, ordinary_receive, TaskOutcome};
    use crate::scheduler::ordinary_ownership::{receive::Claim, Event, Origin, Route};
    use crate::Span;
    use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
    use std::time::Instant;

    let fixture = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/OrdinaryReceiveRelay.wang",
    ));
    let live = source(fixture);
    let archive = cold(&live);
    let permissions = policy(&live);
    let wait = Duration::from_secs(4);
    for (project, allowed) in [(&live, Some(&permissions)), (&archive, None)] {
        for mode in 0..3 {
            let mut entry = armed(project, allowed);
            let ledger = entry.vm.ordinary_owner.as_ref().unwrap().observe_fresh_join_fixture();
            let pool = crate::scheduler::OwnedScheduler::new(1, entry.vm.fs_grants.clone());
            entry.vm.scheduler = Some(crate::scheduler::SchedulerBinding::Owned(pool));
            entry.vm.receive_capture_witness = Some(Vec::new());
            let Root { mut vm, state, close, .. } = entry.invoke();
            let mut close = Some(close);
            let captures = vm.receive_capture_witness.take().unwrap();
            let [(input, output)] = captures.as_slice() else { panic!("actual relay captures") };
            let mut peer = load_fresh(project, allowed, vec![]).unwrap();
            let send = |peer: &mut Vm<StdHost>, n| {
                assert!(matches!(peer.call_function(0, "offer", vec![input.clone(), Value::Int(n)],
                    Span::default()).unwrap(), Value::Bool(true)));
            };
            let take = |peer: &mut Vm<StdHost>, channel: &Value| {
                let Value::Int(n) = peer.call_function(0, "next", vec![channel.clone()],
                    Span::default()).unwrap() else { panic!("expected checked int64 FIFO") };
                n
            };
            let until = |ready: &mut dyn FnMut() -> bool| {
                let deadline = Instant::now() + wait;
                while !ready() {
                    assert!(Instant::now() < deadline, "ordinary receive witness timed out");
                    std::thread::yield_now();
                }
            };

            let result = catch_unwind(AssertUnwindSafe(|| {
                assert!(matches!(&state, Ok(Value::Int(0))));
                let ids: Vec<_> = ledger.snapshot().2.into_iter().filter_map(|e| match e {
                    Event::Bound(id, Origin::Entry, None, Route::Ordinary) => Some(id),
                    _ => None,
                }).collect();
                let [relay, marker] = ids.as_slice() else { panic!("two actual ordinary workers") };
                let (relay, marker) = (*relay, *marker);
                until(&mut || {
                    let events = ledger.snapshot().2;
                    events.contains(&Event::ReceiveArmed(relay, 0))
                        && events.contains(&Event::Terminal(marker, TaskOutcome::Completed))
                });
                // The independent job ran before any input existed, on the
                // sole owned scheduler worker. Hold no strong frame reference.
                let registration = ordinary_receive::probe(relay).expect("actually parked relay");
                if mode == 2 {
                    let original = Diagnostic::error_code(None, Span::default(),
                        "E_TEST_ROOT_CLOSE", "ordinary relay root requested close");
                    let drained = close.take().unwrap().on_error(original, wait);
                    assert_eq!(drained.status, DrainStatus::Quiet);
                    let [first] = drained.diagnostics.as_slice() else { panic!("first root diagnostic") };
                    assert_eq!(first.code.as_deref(), Some("E_TEST_ROOT_CLOSE"));
                    send(&mut peer, 41);
                    assert_eq!(take(&mut peer, input), 41);
                } else {
                    let fence = ledger.probe_next_handoff();
                    let value = if mode == 0 { 0 } else { 41 };
                    send(&mut peer, value);
                    assert_eq!(fence.waiting.recv_timeout(wait).expect("actual queued receive check"), relay);
                    if mode == 0 {
                        // A real second receiver gets the original wake value.
                        assert_eq!(take(&mut peer, input), 0);
                        fence.release.send(()).unwrap();
                        until(&mut || ledger.snapshot().2.contains(&Event::ReceiveArmed(relay, 1)));
                        assert_eq!(take(&mut peer, output), -7);
                        send(&mut peer, 9001);
                    } else {
                        assert!(cancel_resume_probe(relay));
                        let (reserved, active, events) = ledger.snapshot();
                        assert_eq!((reserved, active), (0, 1), "queued hint must still hold a tail");
                        assert!(events.contains(&Event::Terminal(relay, TaskOutcome::Cancelled)));
                        assert_eq!(take(&mut peer, input), 41);
                        fence.release.send(()).unwrap();
                    }
                }

                until(&mut || {
                    let (reserved, active, _) = ledger.snapshot();
                    (reserved, active) == (0, 0)
                });
                assert!(registration.upgrade().is_none());
                assert!(ordinary_receive::probe(relay).is_none());
                let (_, _, events) = ledger.snapshot();
                let once = |wanted| {
                    let positions: Vec<_> = events.iter().enumerate()
                        .filter_map(|(at, note)| (*note == wanted).then_some(at)).collect();
                    let [at] = positions.as_slice() else { panic!("expected one {wanted:?}: {events:?}") };
                    *at
                };
                assert!(once(Event::ReceiveArmed(relay, 0)) < once(Event::Running(marker)));
                let (epoch, why, terminal) = if mode == 0 {
                    assert_eq!(take(&mut peer, output), 9001);
                    assert!(once(Event::ReceiveQueued(relay, 0)) < once(Event::ReceiveArmed(relay, 1)));
                    assert!(once(Event::ReceiveArmed(relay, 1)) < once(Event::ReceiveQueued(relay, 1)));
                    (1, Claim::Value, TaskOutcome::Completed)
                } else {
                    (0, Claim::Cancelled, TaskOutcome::Cancelled)
                };
                assert_eq!(take(&mut peer, output), -7);
                let claimed = once(Event::ReceiveClaimed(relay, epoch, why));
                let done = once(Event::Terminal(relay, terminal));
                assert!(claimed < done && done.max(once(Event::BodyRetired(relay))) < once(Event::Retired(relay)));
            }));
            // A failed assertion first drops any fence sender, then closes the
            // actual input so even a declined legacy receive can return.
            peer.call_function(0, "seal", vec![input.clone()], Span::default()).unwrap();
            until(&mut || {
                let (reserved, active, _) = ledger.snapshot();
                (reserved, active) == (0, 0)
            });
            assert_eq!(vm.finish_owned_workers(), Some(crate::interp::OwnedWorkerShutdown { joined: 1, panicked: 0 }));
            result.unwrap_or_else(|failure| resume_unwind(failure));
        }
    }
}

#[test]
fn fresh_ordinary_empty_channel_close_wakes_the_armed_relay_once() {
    use crate::builtins::{ordinary_receive, probe_channel_backing, TaskOutcome};
    use crate::scheduler::ordinary_ownership::{receive::Claim, Event, Origin, Route};
    use crate::Span;
    use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
    use std::time::Instant;

    let program = source(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/OrdinaryReceiveEmptyClose.wang",
    )));
    let permissions = policy(&program);
    let mut entry = armed(&program, Some(&permissions));
    let ledger = entry.vm.ordinary_owner.as_ref().unwrap().observe_fresh_join_fixture();
    let pool = crate::scheduler::OwnedScheduler::new(1, entry.vm.fs_grants.clone());
    entry.vm.scheduler = Some(crate::scheduler::SchedulerBinding::Owned(pool));
    entry.vm.receive_capture_witness = Some(Vec::new());

    let Root { mut vm, state, .. } = entry.invoke();
    let captures = vm.receive_capture_witness.take().expect("actual fresh main captures");
    let [(input, output)] = captures.as_slice() else { panic!("expected exactly one relay offer") };
    let mut peer = load_fresh(&program, Some(&permissions), vec![]).unwrap();
    let mut closed = false;
    let until = |ready: &mut dyn FnMut() -> bool, message: &str| {
        let deadline = Instant::now() + Duration::from_secs(4);
        while !ready() {
            assert!(Instant::now() < deadline, "{message}");
            std::thread::yield_now();
        }
    };
    let quiet = || {
        let (reserved, active, _) = ledger.snapshot();
        (reserved, active) == (0, 0)
    };

    let result = catch_unwind(AssertUnwindSafe(|| {
        assert!(matches!(state, Ok(Value::Int(23))));
        let ids: Vec<_> = ledger.snapshot().2.into_iter().filter_map(|event| match event {
            Event::Bound(id, Origin::Entry, None, Route::Ordinary) => Some(id),
            _ => None,
        }).collect();
        let [relay, marker] = ids.as_slice() else { panic!("two actual ordinary jobs") };
        let (relay, marker) = (*relay, *marker);
        until(&mut || {
            let events = ledger.snapshot().2;
            events.contains(&Event::ReceiveArmed(relay, 0))
                && events.contains(&Event::Retired(marker))
        }, "actual empty relay did not arm and release its worker");

        let registration = ordinary_receive::probe(relay).expect("owned receive registration");
        assert_eq!(
            ordinary_receive::probe_links(input, relay, &registration),
            Some((Some(true), Some(true))),
            "both real slots must link to the same armed registration",
        );
        let (input_id, input_len, input_backing, input_limit, input_closed) =
            probe_channel_backing(input).expect("real input slot");
        let (output_id, output_len, output_backing, output_limit, output_closed) =
            probe_channel_backing(output).expect("real output slot");
        assert_ne!(input_id, output_id);
        assert_eq!((input_len, input_backing, input_limit, input_closed), (0, 0, 2, false));
        assert_eq!((output_len, output_backing, output_limit, output_closed), (0, 0, 2, false));

        // This VM owns no relay admission. Normal checked Close alone wakes it;
        // the fixture never enqueues a payload or cancels an outstanding job.
        assert!(matches!(peer.call_function(0, "close_peer", vec![input.clone()],
            Span::default()).unwrap(), Value::Void));
        closed = true;
        until(&mut || quiet(), "closed receive frame did not retire");

        assert_eq!(probe_channel_backing(input), Some((input_id, 0, 0, 2, true)));
        assert_eq!(probe_channel_backing(output), Some((output_id, 0, 0, 2, false)));
        assert_eq!(ordinary_receive::probe_links(input, relay, &registration), Some((None, None)));
        assert!(ordinary_receive::probe(relay).is_none());
        assert!(registration.upgrade().is_none(), "registration was still retained");

        let (_, _, events) = ledger.snapshot();
        let once = |want| {
            let at: Vec<_> = events.iter().enumerate()
                .filter_map(|(index, event)| (*event == want).then_some(index)).collect();
            let [at] = at.as_slice() else { panic!("expected exactly one {want:?}: {events:?}") };
            *at
        };
        let armed = once(Event::ReceiveArmed(relay, 0));
        let queued = once(Event::ReceiveQueued(relay, 0));
        let claim = once(Event::ReceiveClaimed(relay, 0, Claim::Closed));
        // The checked suffix diagnostic becomes Failed only after the suffix
        // leaves. Independent main's result is unchanged.
        let done = once(Event::Terminal(relay, TaskOutcome::Failed));
        assert_eq!(crate::builtins::probe_resume(relay), (0, false, true));
        assert!(armed < once(Event::Running(marker)) && once(Event::Retired(marker)) < queued);
        assert!(queued < claim && claim < done);
        assert!(done.max(once(Event::BodyRetired(relay))) < once(Event::Retired(relay)));
        assert_eq!(events.iter().filter(|e| matches!(e, Event::ReceiveArmed(id, _) if *id == relay)).count(), 1);
        assert_eq!(events.iter().filter(|e| matches!(e, Event::ReceiveQueued(id, _) if *id == relay)).count(), 1);
        assert_eq!(events.iter().filter(|e| matches!(e, Event::ReceiveClaimed(id, _, _) if *id == relay)).count(), 1);
    }));

    if !closed {
        // Only on a failed witness, release even a declined legacy receive.
        peer.call_function(0, "close_peer", vec![input.clone()], Span::default()).unwrap();
    }
    until(&mut || quiet(), "finite ordinary close fixture did not drain");
    assert_eq!(vm.finish_owned_workers(), Some(crate::interp::OwnedWorkerShutdown { joined: 1, panicked: 0 }));
    result.unwrap_or_else(|failure| resume_unwind(failure));
}

// Use the same benign accepted program for source and ABI2. The per-VM
// witness never upgrades during execution and cannot extend the slot's life.
#[test]
fn discarded_fresh_task_releases_only_producer_record_after_terminal() {
    const FIXTURE: &str = include_str!("../../../../../tests/fixtures/ObserverlessFreshTask.wang");
    let original = source(FIXTURE);
    let archive = cold(&original);
    let allowed = policy(&original);
    for (program, permissions) in [(&original, Some(&allowed)), (&archive, None)] {
        let mut entry = armed(program, permissions);
        let ledger = entry.vm.ordinary_owner.as_ref().unwrap().observe_fresh_join_fixture();
        entry.vm.producer_only_witness = Some(Vec::new());
        let root = entry.invoke();
        assert!(matches!(&root.state, Ok(Value::Int(0))));
        let seen = root.vm.producer_only_witness.as_ref().unwrap();
        let [(discarded, weak)] = seen.as_slice() else { panic!("exactly one producer-only Task") };
        let queue = root.vm.scheduler.as_ref().unwrap().queue().identity();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let events = loop {
            let (reserved, active, events) = ledger.snapshot();
            if reserved == 0 && active == 0 { break events; }
            assert!(std::time::Instant::now() < deadline, "finite leaf retirement did not finish");
            std::thread::yield_now();
        };
        use crate::builtins::{probe_task_registry, probe_task_slot_weak, TaskOutcome};
        use crate::scheduler::ordinary_ownership::{Event, Origin, Route};

        assert_eq!(weak.strong_count(), 0, "exact private slot remained owned");
        assert!(probe_task_slot_weak(*discarded).is_none(), "private registry entry remained");
        assert_eq!(probe_task_registry(queue), (0, 1, 0, 0), "keep only the real observed Task");
        let ids: Vec<_> = events.iter().filter_map(|event| match event {
            Event::Bound(id, Origin::Entry, None, Route::Ordinary) => Some(*id),
            _ => None,
        }).collect();
        let [first, control] = ids.as_slice() else { panic!("two ordinary Task records") };
        assert_eq!(first, discarded);
        let control_slot = probe_task_slot_weak(*control).expect("observed slot is still in registry");
        assert!(control_slot.strong_count() > 0);
        for id in ids {
            let index = |event| {
                let hits: Vec<_> = events.iter().enumerate()
                    .filter_map(|(i, e)| (*e == event).then_some(i)).collect();
                let [hit] = hits.as_slice() else { panic!("missing or repeated {event:?}") };
                *hit
            };
            let running = index(Event::Running(id));
            let terminal = index(Event::Terminal(id, TaskOutcome::Completed));
            let body = index(Event::BodyRetired(id));
            let retired = index(Event::Retired(id));
            assert!(running < terminal && running < body && terminal.max(body) < retired);
        }
        assert_eq!(root.finish(ROOT_ERROR_GRACE).unwrap(), 0);
    }
}

const LEGACY_ARC_OFFER: &str = r#"
fn read_capture(capture: Arc<int64>, expected: int64) {
    AssertEq(capture.Get(), expected);
}
fn main() -> int32 {
    var original: Arc<int64> = Arc.New(42);
    let stored = Task.Launch(read_capture, original, 42);
    let temporary = Task.Launch(read_capture, Arc.New(43), 43);
    Assert(stored.Join());
    Assert(temporary.Join());
    Assert(stored.IsCompleted());
    Assert(temporary.IsCompleted());
    AssertEq(original.Get(), 42);
    return 0;
}
"#;

#[test]
fn legacy_task_arc_offer_retires_evaluated_copies_before_reserving() {
    use crate::builtins::TaskOutcome;
    use crate::scheduler::ordinary_ownership::{Event, Origin, Route};

    let program = source(LEGACY_ARC_OFFER);
    let permissions = policy(&program);
    let mut receipt = None;
    let mut entry = armed(&program, Some(&permissions)).with_join_witness(&mut receipt);
    entry.vm.legacy_task_arc_offer_witness = Some(Vec::new());
    entry.vm.task_arc_offer_witness = Some(Vec::new());
    let mut root = entry.invoke();
    assert!(matches!(&root.state, Ok(Value::Int(0))));
    assert!(root.vm.task_arc_offer_witness.as_ref().unwrap().is_empty());
    let witnesses = root.vm.legacy_task_arc_offer_witness.take().unwrap();
    let [(stored, stored_weak), (temporary, temporary_weak)] = witnesses.as_slice() else {
        panic!("one real legacy offer per checked call");
    };
    assert_eq!([*stored, *temporary], [2, 1], "stored lexical owner or no source owner, plus one send owner");
    assert!(!stored_weak.ptr_eq(temporary_weak));

    let (status, joined) = root.finish_with_worker_joins(ROOT_ERROR_GRACE);
    assert_eq!(status.unwrap(), 0);
    let (spawned, panicked) = joined.expect("this fixture owns its actual worker pool");
    assert!(spawned >= 2);
    assert_eq!(panicked, 0);
    assert_eq!([stored_weak.strong_count(), temporary_weak.strong_count()], [0, 0]);
    let (reserved, live, events) = receipt.unwrap().snapshot();
    assert_eq!((reserved, live), (0, 0));
    let ids: Vec<_> = events.iter().filter_map(|event| match event {
        Event::Bound(id, Origin::Entry, None, Route::Ordinary) => Some(*id),
        _ => None,
    }).collect();
    assert_eq!(ids.len(), 2, "{events:?}");
    for id in ids {
        for event in [Event::Running(id), Event::Terminal(id, TaskOutcome::Completed),
            Event::BodyRetired(id), Event::Retired(id)] {
            assert_eq!(events.iter().filter(|actual| **actual == event).count(), 1, "{events:?}");
        }
    }
}

#[test]
fn legacy_arc_offer_releases_on_closed_root_and_denied_worker_service() {
    use crate::builtins::{call_builtin, probe_task_registry, TaskOutcome};
    use crate::scheduler::{ordinary_ownership::{Event, Origin, Route}, OwnedScheduler};
    use crate::value::Shared;
    use crate::Span;

    let program = source(LEGACY_ARC_OFFER);
    let permissions = policy(&program);
    let capture = || vec![
        Value::fn_ref(0, "read_capture"), Value::arc(Shared::Int(42)), Value::Int(42),
    ];
    let release = |vm: &mut Vm<StdHost>| {
        let witnesses = vm.legacy_task_arc_offer_witness.take().unwrap();
        let [(strong, weak)] = witnesses.as_slice() else { panic!("one real legacy offer"); };
        assert_eq!(*strong, 1, "only the send snapshot owns the temporary before reservation");
        assert_eq!(weak.strong_count(), 0, "a rejected snapshot must not strand the backing");
    };

    // Close the real admission authority while there are no reservations.
    let Root { mut vm, close, .. } = armed(&program, Some(&permissions));
    let ledger = vm.ordinary_owner.as_ref().unwrap().observe_fresh_join_fixture();
    let binding = SchedulerBinding::Owned(OwnedScheduler::new(1, vm.fs_grants.clone()));
    let identity = binding.queue().identity();
    vm.scheduler = Some(binding);
    vm.legacy_task_arc_offer_witness = Some(Vec::new());
    let drained = close.on_error(Diagnostic::error_plain("fixture close"), Duration::ZERO);
    assert_eq!(drained.status, DrainStatus::Quiet);
    let error = call_builtin(&mut vm, "Task.Launch", capture(), 0, Span::default()).unwrap_err();
    assert_eq!(error.diagnostic(&program).message, "runtime error: ordinary task ownership is no longer active");
    release(&mut vm);
    assert_eq!(probe_task_registry(identity), (0, 0, 0, 0));
    let (reserved, live, events) = ledger.snapshot();
    assert_eq!((reserved, live), (0, 0));
    assert!(events.is_empty(), "{events:?}");
    let Some(SchedulerBinding::Owned(owner)) = vm.scheduler.take() else { panic!("fixture-owned scheduler") };
    assert_eq!(owner.finish(), Some((1, 0)));

    // A closed worker service is not a closed root. The root can reserve and
    // bind, but the existing rejection path retires the offer as Failed.
    let Root { mut vm, close, .. } = armed(&program, Some(&permissions));
    let ledger = vm.ordinary_owner.as_ref().unwrap().observe_fresh_join_fixture();
    let binding = SchedulerBinding::Owned(OwnedScheduler::new(1, vm.fs_grants.clone()));
    let service = binding.queue().clone();
    let SchedulerBinding::Owned(owner) = binding else { unreachable!() };
    assert_eq!(owner.finish(), Some((1, 0)));
    vm.scheduler = Some(SchedulerBinding::Attached(service));
    vm.legacy_task_arc_offer_witness = Some(Vec::new());
    let _task = call_builtin(&mut vm, "Task.Launch", capture(), 0, Span::default()).unwrap();
    release(&mut vm);
    let (reserved, live, events) = ledger.snapshot();
    assert_eq!((reserved, live), (0, 0));
    let ids: Vec<_> = events.iter().filter_map(|event| match event {
        Event::Bound(id, Origin::Entry, None, Route::Ordinary) => Some(*id),
        _ => None,
    }).collect();
    let [id] = ids.as_slice() else { panic!("{events:?}") };
    for event in [Event::Rejected(*id), Event::Terminal(*id, TaskOutcome::Failed),
        Event::BodyRetired(*id), Event::Retired(*id)] {
        assert_eq!(events.iter().filter(|actual| **actual == event).count(), 1, "{events:?}");
    }
    assert!(!events.contains(&Event::Queued(*id)) && !events.contains(&Event::Running(*id)));
    let drained = close.on_error(Diagnostic::error_plain("fixture close"), Duration::ZERO);
    assert_eq!(drained.status, DrainStatus::Quiet);
}

// The queue probe reads the real Arc's strong count before enqueue: the
// original lexical binding and exactly one offered owner. The weak witness
// does not retain the backing allocation while main and the child run.
#[test]
fn owned_task_arc_offer_has_one_transport_owner_and_releases_on_return() {
    const FIXTURE: &str = include_str!("../../../../../tests/fixtures/OrdinaryTaskArcHandoff.wang");
    let original = source(FIXTURE);
    let archive = cold(&original);
    let allowed = policy(&original);
    for (program, permissions) in [(&original, Some(&allowed)), (&archive, None)] {
        let mut entry = armed(program, permissions);
        let ledger = entry.vm.ordinary_owner.as_ref().unwrap().observe_fresh_join_fixture();
        entry.vm.task_arc_offer_witness = Some(Vec::new());
        let mut root = entry.invoke();
        assert!(matches!(&root.state, Ok(Value::Int(0))));
        let witnesses = root.vm.task_arc_offer_witness.take().unwrap();
        let [(strong, weak)] = witnesses.as_slice() else { panic!("exactly one checked Arc offer") };
        assert_eq!(*strong, 2, "lexical owner plus one send owner before enqueue");
        assert_eq!(root.finish(ROOT_ERROR_GRACE).unwrap(), 0);
        assert_eq!(weak.strong_count(), 0, "no producer or worker owns the payload after return");
        use crate::builtins::TaskOutcome;
        use crate::scheduler::ordinary_ownership::{Event, Origin, Route};
        // Worker pending reaches zero before its ordinary body receipt is
        // dropped; wait independently for that finite ledger tail.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let events = loop {
            let (reserved, live, events) = ledger.snapshot();
            if reserved == 0 && live == 0 {
                break events;
            }
            assert!(std::time::Instant::now() < deadline, "finite Arc worker did not retire");
            std::thread::yield_now();
        };
        let received: Vec<_> = events.iter().filter_map(|event| match event {
            Event::Bound(id, Origin::Entry, None, Route::Ordinary) => Some(*id),
            _ => None,
        }).collect();
        let [id] = received.as_slice() else { panic!("one actual ordinary worker") };
        assert!(events.contains(&Event::Running(*id)));
        assert!(events.contains(&Event::Terminal(*id, TaskOutcome::Completed)));
        assert!(events.contains(&Event::BodyRetired(*id)));
        assert!(events.contains(&Event::Retired(*id)));
    }

    // Typecheck ordinary supported alternatives, without starting any of them.
    let control = source(r#"
        fn read(capture: Arc<int64>) { Io.Println(capture.Get()); }
        fn main() {
            let stable: Arc<int64> = Arc.New(42);
            var mutable: Arc<int64> = Arc.New(42);
            let move_arc = Task.Launch(read, stable);
            let keep_mutable = Task.Launch(read, mutable);
            let keep_constructor = Task.Launch(read, Arc.New(42));
            let keep_scoped = Task.LaunchScoped(read, stable);
        }
    "#);
    let main = control.functions.get(&control.main_key().unwrap()).unwrap();
    let body = crate::ir::executable_body(&control, main).unwrap().unwrap();
    use crate::ir::{Call, Statement};
    let mut acts = Vec::new();
    for instruction in &body.instructions {
        let Statement::Bind { name, init } = &instruction.op else { continue };
        if !matches!(name.as_str(), "move_arc" | "keep_mutable" | "keep_constructor" | "keep_scoped") {
            continue;
        }
        let plan = Call::lower(init, &control.resolutions[init.id as usize]).unwrap();
        acts.push(control.binds_arc_task_handoff(init.id, plan.arguments(), 0, "read"));
    }
    assert_eq!(acts.as_slice(), &[true, false, false, false]);
}

#[test]
fn checked_task_two_distinct_arcs_keep_one_offer_each_and_aliases_fall_back() {
    const FIXTURE: &str = include_str!("../../../../../tests/fixtures/OrdinaryTaskPairedArcHandoff.wang");
    let original = source(FIXTURE);
    let archive = cold(&original);
    let allowed = policy(&original);

    use crate::builtins::TaskOutcome;
    use crate::scheduler::ordinary_ownership::{Event, Origin, Route};
    let completed = |ledger: &Ledger| {
        // Pending reaches zero before the last ordinary body receipt drops.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let events = loop {
            let (reserved, live, events) = ledger.snapshot();
            if reserved == 0 && live == 0 {
                break events;
            }
            assert!(std::time::Instant::now() < deadline, "finite Arc pair worker did not retire");
            std::thread::yield_now();
        };
        let workers: Vec<_> = events.iter().filter_map(|event| match event {
            Event::Bound(id, Origin::Entry, None, Route::Ordinary) => Some(*id),
            _ => None,
        }).collect();
        let [id] = workers.as_slice() else { panic!("expected exactly one ordinary worker") };
        for event in [
            Event::Running(*id), Event::Terminal(*id, TaskOutcome::Completed),
            Event::BodyRetired(*id), Event::Retired(*id),
        ] {
            assert_eq!(events.iter().filter(|actual| **actual == event).count(), 1);
        }
    };

    for (program, permissions) in [(&original, Some(&allowed)), (&archive, None)] {
        let mut entry = armed(program, permissions);
        let ledger = entry.vm.ordinary_owner.as_ref().unwrap().observe_fresh_join_fixture();
        entry.vm.task_arc_offer_witness = Some(Vec::new());
        let mut root = entry.invoke();
        assert!(matches!(&root.state, Ok(Value::Int(0))));
        let witnesses = root.vm.task_arc_offer_witness.take().unwrap();
        let [(left, left_weak), (right, right_weak)] = witnesses.as_slice()
            else { panic!("expected two checked Arc offers in capture order") };
        assert_eq!([*left, *right], [2, 2], "one caller and one real queue offer per owner");
        assert!(!left_weak.ptr_eq(right_weak), "distinct backing allocations");
        assert_eq!(root.finish(ROOT_ERROR_GRACE).unwrap(), 0);
        completed(&ledger);
        assert_eq!([left_weak.strong_count(), right_weak.strong_count()], [0, 0]);
    }

    // Different checked local names can hold the same legitimate Arc. The
    // source seal must admit the operand shape; only the runtime identity
    // check declines the specialized transport while the worker still runs.
    let alias = source(r#"
        fn read_pair(first: Arc<int64>, second: Arc<int64>) {
            AssertEq(first.Get(), 42);
            AssertEq(second.Get(), 42);
        }
        fn main() -> int32 {
            let left: Arc<int64> = Arc.New(42);
            let right = left;
            let task = Task.Launch(read_pair, left, right);
            Assert(task.Join());
            Assert(task.IsCompleted());
            AssertEq(left.Get(), 42);
            AssertEq(right.Get(), 42);
            return 0;
        }
    "#);
    let main = alias.functions.get(&alias.main_key().unwrap()).unwrap();
    let body = crate::ir::executable_body(&alias, main).unwrap().unwrap();
    let call = body.instructions.iter().find_map(|instruction| match &instruction.op {
        crate::ir::Statement::Bind { name, init } if name == "task" => Some(init),
        _ => None,
    }).unwrap();
    let plan = crate::ir::Call::lower(call, &alias.resolutions[call.id as usize]).unwrap();
    assert!(alias.binds_arc_task_handoff(call.id, plan.arguments(), 0, "read_pair"));
    let [target, left, right] = plan.arguments() else { panic!("checked paired call") };
    assert!(!alias.binds_arc_task_handoff(call.id, &[(*target).clone(), (*right).clone(), (*left).clone()], 0, "read_pair"));

    let allowed_alias = policy(&alias);
    let mut entry = armed(&alias, Some(&allowed_alias));
    let ledger = entry.vm.ordinary_owner.as_ref().unwrap().observe_fresh_join_fixture();
    entry.vm.task_arc_offer_witness = Some(Vec::new());
    let root = entry.invoke();
    assert!(matches!(&root.state, Ok(Value::Int(0))));
    assert!(root.vm.task_arc_offer_witness.as_ref().unwrap().is_empty(), "real aliases must keep the ordinary transport");
    assert_eq!(root.finish(ROOT_ERROR_GRACE).unwrap(), 0);
    completed(&ledger);
}

// A non-owner queue reference survives return, so closing the sender by
// dropping the final scheduler Arc cannot masquerade as a worker join.
#[test]
fn successful_fresh_root_joins_owned_pool_after_join_delivery() {
    use crate::builtins::{probe_task_registry, TaskOutcome};
    use crate::scheduler::ordinary_ownership::{Event, Origin, Route};

    let live = source(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/FreshSuccessOwnedJoin.wang",
    )));
    let archive = cold(&live);
    let allowed = policy(&live);
    let mut previous = None;
    for (program, policy) in [(&live, Some(&allowed)), (&archive, None)] {
        let mut witness = None;
        let root = armed(program, policy).with_join_witness(&mut witness).invoke();
        let ledger = witness.expect("fresh root admission");
        let queue = root.vm.scheduler.as_ref().unwrap().queue().clone();
        let identity = queue.identity();
        assert_ne!(previous, Some(identity));
        previous = Some(identity);
        // Exercise the existing growth gate only after the two-worker
        // witness has forced a real park and delivered its suffix.
        queue.grow();
        let (result, joins) = root.finish_with_worker_joins(ROOT_ERROR_GRACE);
        assert_eq!(result.unwrap(), 37);
        assert_eq!(joins, Some((3, 0)));
        assert_eq!(Arc::strong_count(&queue), 1);
        let (reserved, live, events) = ledger.snapshot();
        assert_eq!((reserved, live), (0, 0), "no grace polling after return");
        let ids: Vec<_> = events.iter().filter_map(|event| match *event {
            Event::Bound(id, Origin::Entry, None, Route::Ordinary) => Some(id),
            _ => None,
        }).collect();
        let [_, observer, _] = ids.as_slice() else { panic!("three ordinary tasks") };
        let exactly_once = |wanted: Event| {
            assert_eq!(events.iter().filter(|seen| **seen == wanted).count(), 1);
        };
        exactly_once(Event::JoinParked(*observer));
        exactly_once(Event::JoinSuffix(*observer));
        for id in ids {
            exactly_once(Event::Terminal(id, TaskOutcome::Completed));
            exactly_once(Event::BodyRetired(id));
            exactly_once(Event::Retired(id));
        }
        // Worker ownership is not the lifetime of observed task handles.
        assert_eq!(probe_task_registry(identity), (0, 3, 0, 0));
    }
}

#[test]
fn successful_fresh_root_without_work_does_not_create_a_pool() {
    let program = source("fn main() -> int32 { return 17; }");
    let root = armed(&program, None).invoke();
    assert!(root.vm.scheduler.is_none());
    let (result, joins) = root.finish_with_worker_joins(ROOT_ERROR_GRACE);
    assert_eq!(result.unwrap(), 17);
    assert_eq!(joins, None);
}
