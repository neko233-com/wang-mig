//! Private Win64 proof of linked worker retirement and actual suspension.
//! Only compiled as a Win64 MSVC unit fixture. No CLI/archive/AOT admission.
//! Remove this finite IR fixture when a real checked worker-VM grant and
//! phase-specific unwind settlement can run the same scoped turn sequence.

use super::{
    ordinary_ownership::{BodyReceipt, CloseScope, FrameHandoffTail, Ledger, QueueObservation},
    FinishGuard, OwnedScheduler, Work,
};
use crate::ast::{BinOp, Expr, ExprId, ExprKind, Item, Stmt};
use crate::builtins::{self, ResumeRegistration, TaskCancellation};
use crate::builtins::typed_result::{
    self, CompletionSubscription, LinkedI32Exit as Exit, LinkedI32Producer,
    RetirementProducer, RootThread, WorkerExit,
};
use crate::checker::{CheckedProject, FnDef, Res};
use crate::ir::{Call, CallTarget, Code, Inputs, Integer, Statement, TypedTaskKind, executable_body};
use crate::source::SourceFile;
use crate::types::{IntTy, Type};
use std::sync::{Arc, Mutex, Weak};
use std::sync::atomic::Ordering;

const I32: Type = Type::Int(IntTy::I32);
const WORD: Integer = Integer::Signed(IntTy::I32);
const SOURCE_LIMIT: usize = 16 * 1024;
const ENTRY: &str = "main.wang";
const BAD: &str = "E_PRIVATE_LINKED_I32_SCOPE";
type ChildWeakReceipt = Arc<Mutex<Option<Weak<crate::builtins::TaskSlot>>>>;

#[derive(Debug, PartialEq, Eq)]
struct Addition {
    site: ExprId,
    operand: ExprId,
    literal: ExprId,
    addend: i32,
}

impl Addition {
    fn read(project: &CheckedProject, expr: &Expr, name: &str) -> Option<Self> {
        if ty(project, expr)? != &I32 { return None; }
        let Res::Compute { op } = resolution(project, expr)? else { return None; };
        if op.code != Code::Binary(BinOp::Add) || op.integer != Some(WORD) {
            return None;
        }
        let Inputs::Binary(BinOp::Add, lhs, rhs) = op.bind(expr).ok()? else { return None; };
        if !local(project, lhs, name) { return None; }
        Some(Self { site: expr.id, operand: lhs.id, literal: rhs.id, addend: literal(project, rhs)? })
    }

    fn checked_run(&self, input: i32) -> Exit {
        let value = WORD.arithmetic(BinOp::Add, i64::from(input), i64::from(self.addend))
            .ok().and_then(|bits| i32::try_from(bits).ok());
        value.map_or(Exit::Failed, Exit::Value)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Leaf {
    key: String,
    assert: Option<(ExprId, ExprId, ExprId, ExprId, i32)>,
    result: Addition,
}

#[derive(Debug, PartialEq, Eq)]
struct Shape {
    parent: String,
    await_site: ExprId,
    call_site: ExprId,
    argument: ExprId,
    suffix: Addition,
    child: Leaf,
}

struct Sealed {
    origin: Weak<CheckedProject>,
    shape: Shape,
}

// Private source-to-plan authority. A caller cannot introduce a public mutable
// CheckedProject, replace the generation, inject an IR row, or use a path.
pub(super) struct SourcePlan { checked: Arc<CheckedProject>, sealed: Sealed }

fn ty<'a>(project: &'a CheckedProject, e: &Expr) -> Option<&'a Type> {
    project.types.get(e.id as usize)
}
fn resolution<'a>(project: &'a CheckedProject, e: &Expr) -> Option<&'a Res> {
    project.resolutions.get(e.id as usize)
}
fn local(project: &CheckedProject, e: &Expr, name: &str) -> bool {
    ty(project, e) == Some(&I32)
        && matches!(resolution(project, e), Some(Res::None))
        && matches!(&e.kind, ExprKind::Ident(actual) if actual.as_str() == name)
}
fn literal(project: &CheckedProject, e: &Expr) -> Option<i32> {
    let ExprKind::Int(bits) = &e.kind else { return None; };
    if ty(project, e)? != &I32 || !matches!(resolution(project, e), Some(Res::None)) {
        return None;
    }
    i32::try_from(*bits).ok()
}

fn named_async<'a>(project: &'a CheckedProject, key: &str) -> Option<(&'a FnDef, &'a str)> {
    let f = project.functions.get(key)?;
    let [(argument, Type::Int(IntTy::I32))] = f.params.as_slice() else { return None; };
    if f.key != key || f.module != project.entry || f.key != format!("m{}::{}", f.module, f.name)
        || f.is_pub || f.is_extern || !f.is_async || f.dll.is_some() || !f.type_params.is_empty()
        || f.generic_instance.is_some() || f.is_specialization_template() || !f.annotations.is_empty()
        || !f.take_params.is_empty() || !f.mutable_params.is_empty() || f.ret != I32
    {
        return None;
    }
    Some((f, argument.as_str()))
}

fn inspect_leaf(project: &CheckedProject, key: &str) -> Option<Leaf> {
    let (function, arg) = named_async(project, key)?;
    if !crate::ir::typed_task_leaf(project, function, TypedTaskKind::Int32) {
        return None;
    }
    let written = function.body.as_ref()?.stmts.as_slice();
    let body = executable_body(project, function).ok()??;
    let rows = body.executable_prefix();
    if rows.len() != body.instructions.len() || rows.len() != written.len() { return None; }

    let (check, last) = match rows {
        [result] => (None, result),
        [check, result] => (Some(check), result),
        _ => return None,
    };
    let Statement::Return(Some(result)) = &last.op else { return None; };
    let Stmt::Return { value: Some(raw_result), .. } = written.last()? else { return None; };
    if result.id != raw_result.id { return None; }
    let assert = if let Some(check) = check {
        let (Stmt::Expr(raw), Statement::Evaluate(e)) = (&written[0], &check.op) else { return None; };
        if raw.id != e.id || ty(project, e)? != &Type::Void { return None; }
        let resolved = Call::lower(e, resolution(project, e)?)?;
        let (CallTarget::Builtin("Assert"), [guard]) = (resolved.target, resolved.arguments()) else { return None; };
        if ty(project, guard)? != &Type::Bool { return None; }
        let Res::Compute { op } = resolution(project, guard)? else { return None; };
        if op.code != Code::Binary(BinOp::Eq) || op.integer.is_some() { return None; }
        let Inputs::Binary(BinOp::Eq, lhs, rhs) = op.bind(guard).ok()? else { return None; };
        if !local(project, lhs, arg) { return None; }
        Some((e.id, guard.id, lhs.id, rhs.id, literal(project, rhs)?))
    } else { None };
    Some(Leaf { key: function.key.clone(), assert, result: Addition::read(project, result, arg)? })
}

fn inspect(project: &CheckedProject, parent: &str) -> Option<Shape> {
    if project.modules.len() != 1 || !project.globals.is_empty() || project.functions.len() != 3
        || project.uses_typed_tasks() || project.uses_source_derives() || project.is_hosted_source_only()
    {
        return None;
    }
    let main = project.functions.get(&project.main_key()?)?;
    if main.is_async || main.is_extern || !main.params.is_empty() || main.ret != Type::Void
        || !main.annotations.is_empty() || main.dll.is_some() || !main.body.as_ref()?.stmts.is_empty()
    {
        return None;
    }
    let (f, arg) = named_async(project, parent)?;
    let [Stmt::Let { name, mutable: false, init: source_wait, .. },
         Stmt::Return { value: Some(source_ret), .. }] = f.body.as_ref()?.stmts.as_slice()
    else { return None; };
    let body = executable_body(project, f).ok()??;
    let [binding, return_row] = body.executable_prefix() else { return None; };
    if body.instructions.len() != 2 { return None; }
    let (Statement::Bind { name: actual, init: wait }, Statement::Return(Some(ret))) =
        (&binding.op, &return_row.op) else { return None; };
    if name != actual || name.as_str() == arg || source_wait.id != wait.id || source_ret.id != ret.id
        || ty(project, wait)? != &I32
    {
        return None;
    }
    let Res::Compute { op } = resolution(project, wait)? else { return None; };
    let Inputs::AwaitSync(invoke) = op.bind(wait).ok()? else { return None; };
    let ExprKind::Call { callee, .. } = &invoke.kind else { return None; };
    let ExprKind::Ident(spelled) = &callee.kind else { return None; };
    if ty(project, invoke)? != &I32 { return None; }
    let call = Call::lower(invoke, resolution(project, invoke)?)?;
    let (CallTarget::Function { module, name: target, is_extern: false }, [argument]) =
        (call.target, call.arguments()) else { return None; };
    if module != f.module || spelled.as_str() != target || call.requires_checked_direct_call()
        || !local(project, argument, arg)
    {
        return None;
    }
    let child = inspect_leaf(project, &format!("m{module}::{target}"))?;
    if child.key == f.key || child.key == main.key { return None; }
    let suffix = Addition::read(project, ret, name)?;
    Some(Shape { parent: f.key.clone(), await_site: wait.id, call_site: invoke.id,
        argument: argument.id, suffix, child })
}

impl Sealed {
    fn rebind(&self, checked: &Arc<CheckedProject>) -> bool {
        std::ptr::eq(self.origin.as_ptr(), Arc::as_ptr(checked))
            && inspect(checked, &self.shape.parent).is_some_and(|shape| shape == self.shape)
    }
}

impl SourcePlan {
    pub(super) fn parse(source: &str, parent: &str) -> Result<Self, &'static str> {
        if source.is_empty() || source.len() > SOURCE_LIMIT || parent.is_empty() || parent.len() > 64 {
            return Err(BAD);
        }
        // Reject every import/non-function declaration before the source
        // loader. Building one explicit in-memory file cannot resolve a
        // manifest, host path, bundle, plugin or network source here.
        let (ast, diagnostics) = crate::parser::parse_file(SourceFile::new(ENTRY, source));
        if !diagnostics.is_empty() || ast.items.len() != 3
            || !ast.items.iter().all(|item| matches!(item, Item::Fn(_)))
        {
            return Err(BAD);
        }
        let checked = crate::driver::build_sources(ENTRY, &[(ENTRY.into(), source.into())])
            .map_err(|_| BAD)?;
        let shape = inspect(&checked, &format!("m{}::{parent}", checked.entry)).ok_or(BAD)?;
        let sealed = Sealed { origin: Arc::downgrade(&checked), shape };
        Ok(Self { checked, sealed })
    }

    pub(super) fn start(self, pool: &OwnedScheduler, input: i32) -> Result<Running, &'static str> {
        let queue = &pool.0;
        let root = RootThread::capture().ok_or(BAD)?;
        if queue.parallelism() != 1 || queue.workers.load(Ordering::SeqCst) != 1
            || !self.sealed.rebind(&self.checked)
        {
            return Err(BAD);
        }
        let (close, owner) = Ledger::fresh_cli_scope(false, None);
        let ledger = owner.fixture_linked_ledger();
        let reserved = owner.reserve().ok_or(BAD)?;
        let (id, cancel, body, mut observer) = typed_result::reserve(root, queue.identity(), reserved)
            .ok_or(BAD)?;
        let completion = observer.prepare_retirement_with_group(None);
        queue.state.pending.fetch_add(1, Ordering::SeqCst);
        let child_weak: ChildWeakReceipt = Arc::default();
        let job = ParentJob { source: self, input, id, cancel, body,
            ticket: FinishGuard(queue.clone(), false), completion, child_weak: child_weak.clone() };
        // Initial private root is bound to the initiating process thread.
        // The slot/ledger have not yet left this thread, so subscribe should
        // succeed; a real refusal still retires this actual offer.
        let subscription = match observer.subscribe(queue.identity()) {
            Ok(subscription) => subscription,
            Err(error) => {
                job.reject();
                return Err(error);
            }
        };
        queue.enqueue(Work::LinkedI32(Box::new(Turn::Parent(job))));
        Ok(Running { completion: subscription, close, id, ledger, child_weak })
    }
}

pub(super) struct Running {
    pub(super) completion: CompletionSubscription,
    pub(super) close: CloseScope,
    id: i64,
    ledger: Arc<Ledger>,
    child_weak: ChildWeakReceipt,
}

pub(super) enum Turn {
    Parent(ParentJob),
    Child(ChildJob),
    Resume(Box<ParentFrame>, i32),
}

impl Turn {
    pub(super) fn observe_queue(&self) -> Option<QueueObservation> {
        match self {
            Self::Parent(job) => Some(job.body.observe_queue()),
            Self::Child(job) => Some(job.body.observe_queue()),
            Self::Resume(..) => None,
        }
    }

    pub(super) fn execute(self: Box<Self>) {
        match *self {
            Self::Parent(job) => job.execute(),
            Self::Child(job) => job.execute(),
            Self::Resume(frame, word) => frame.resume(word),
        }
    }

    pub(super) fn reject(self: Box<Self>) {
        match *self {
            Self::Parent(job) => job.reject(),
            Self::Child(job) => job.reject(),
            Self::Resume(frame, _) => frame.job.finish(Exit::Refused),
        }
    }
}

pub(super) struct ParentJob {
    source: SourcePlan,
    input: i32,
    id: i64,
    cancel: Arc<TaskCancellation>,
    ticket: FinishGuard,
    body: BodyReceipt,
    completion: RetirementProducer,
    child_weak: ChildWeakReceipt,
}

impl ParentJob {
    fn reject(self) {
        self.body.reject_offer();
        self.finish(Exit::Refused);
    }

    fn finish(self, exit: Exit) {
        let Self { source, input: _, id, cancel, ticket, body, completion, child_weak } = self;
        drop(child_weak);
        drop((source, cancel));
        let actual = match exit {
            Exit::Value(word) if completion.complete(id, i64::from(word)) => WorkerExit::ValidReturn,
            Exit::Cancelled => {
                builtins::task_finish(id);
                WorkerExit::AtCancellationGate
            }
            _ => {
                builtins::task_mark_failed(id);
                builtins::task_finish(id);
                WorkerExit::HardFailure
            }
        };
        drop(ticket);
        drop(body);
        completion.after_worker_retired(None, actual);
    }

    fn execute(self) {
        let owner = self.body.start();
        if self.cancel.is_cancelled() { self.finish(Exit::Cancelled); return; }
        if !self.source.sealed.rebind(&self.source.checked) { self.finish(Exit::Failed); return; }
        let Some(reserved) = owner.reserve_linked_i32(self.id, &self.cancel) else {
            let exit = if self.cancel.is_cancelled() { Exit::Cancelled } else { Exit::Failed };
            self.finish(exit);
            return;
        };
        let queue = self.ticket.0.clone();
        let Some((child, cancel, body, producer)) =
            typed_result::reserve_linked_i32(&self.cancel, queue.identity(), reserved)
        else {
            let exit = if self.cancel.is_cancelled() { Exit::Cancelled } else { Exit::Failed };
            self.finish(exit);
            return;
        };
        // From this point the child is owed a terminal/accounted retirement.
        // Witness the original exact allocation before even rejected work can
        // retire it. Do not transfer a strong allocation pin into the test.
        *self.child_weak.lock().expect("one test-owned child witness") =
            builtins::probe_task_slot_weak(child);
        let program = self.source.checked.clone();
        let child_origin = self.source.sealed.origin.clone();
        let key = self.source.sealed.shape.child.key.clone();
        let word = self.input; // exact checked lexical parameter, once
        let registration = builtins::park_linked_i32(Box::new(ParentFrame { child, job: self }));
        queue.state.pending.fetch_add(1, Ordering::SeqCst);
        let (registration, admitted) = match registration {
            Ok(value) => (value, true),
            Err(value) => (value, false),
        };
        let child = ChildJob { id: child, program, child_origin, key, word,
            cancel, body, ticket: FinishGuard(queue.clone(), false), producer, registration };
        if admitted {
            queue.enqueue(Work::LinkedI32(Box::new(Turn::Child(child))));
        } else {
            child.reject();
        }
    }
}

pub(crate) struct ParentFrame { child: i64, job: ParentJob }

impl ParentFrame {
    pub(crate) fn child(&self) -> i64 { self.child }
    pub(crate) fn registration_identity(&self) -> (i64, Arc<TaskCancellation>) {
        (self.job.id, self.job.cancel.clone())
    }
    pub(crate) fn registration_tail(&self) -> FrameHandoffTail { self.job.body.park_join(None) }
    pub(crate) fn handoff_tail(&self) -> FrameHandoffTail { self.job.body.acquire_join_handoff() }
    pub(crate) fn retired_child_claimed(&self) { self.job.body.ready_join(); }

    pub(crate) fn deliver(self: Box<Self>, exit: Exit) {
        match exit {
            Exit::Value(word) if !self.job.cancel.is_cancelled() => {
                let queue = self.job.ticket.0.clone();
                queue.enqueue(Work::LinkedI32(Box::new(Turn::Resume(self, word))));
            }
            Exit::Value(_) | Exit::Cancelled if self.job.cancel.is_cancelled() => {
                self.job.finish(Exit::Cancelled);
            }
            _ => self.job.finish(Exit::Failed),
        }
    }

    fn resume(self: Box<Self>, word: i32) {
        if self.job.cancel.is_cancelled() { self.job.finish(Exit::Cancelled); }
        else if !self.job.source.sealed.rebind(&self.job.source.checked) { self.job.finish(Exit::Failed); }
        else {
            self.job.body.run_join_suffix();
            let exit = self.job.source.sealed.shape.suffix.checked_run(word);
            self.job.finish(exit);
        }
    }
}

pub(super) struct ChildJob {
    id: i64,
    program: Arc<CheckedProject>,
    child_origin: Weak<CheckedProject>,
    key: String,
    word: i32,
    cancel: Arc<TaskCancellation>,
    body: BodyReceipt,
    ticket: FinishGuard,
    producer: LinkedI32Producer,
    registration: Arc<ResumeRegistration>, // no reverse child ownership
}

impl ChildJob {
    fn reject(self) { self.body.reject_offer(); self.finish(Exit::Refused); }

    fn execute(self) {
        let owner = self.body.start();
        let exit = if !owner.owns_worker_scope_signal(self.id, &self.cancel)
            || !std::ptr::eq(self.child_origin.as_ptr(), Arc::as_ptr(&self.program))
        {
            Exit::Failed
        } else if self.cancel.is_cancelled() {
            Exit::Cancelled
        } else if let Some(leaf) = inspect_leaf(&self.program, &self.key) {
            // Tests do not insert a synthetic failure or replay a VM leaf:
            // execute the actual selected and statically bound equality.
            if leaf.assert.is_some_and(|(_, _, _, _, expected)| self.word != expected) {
                Exit::Failed
            } else {
                leaf.result.checked_run(self.word)
            }
        } else {
            Exit::Failed
        };
        self.finish(exit);
    }

    fn finish(self, exit: Exit) {
        let Self { program, child_origin, key, cancel, body, ticket, producer, registration, .. } = self;
        drop((program, child_origin, key, cancel));
        let published = producer.publish(exit);
        drop(ticket);
        drop(body);
        let packet = published.after_worker_retired();
        registration.deliver_linked_i32(packet);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtins::TaskOutcome;
    use crate::scheduler::Scheduler;
    use crate::scheduler::ordinary_ownership::{DrainStatus, Event, Origin, Route};
    use crate::source::Diagnostic;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::mpsc;
    use std::task::{Context, Poll, Wake, Waker};
    use std::time::Duration;

    const CAP: Duration = Duration::from_secs(4);
    const PLAIN: &str = r#"
        async fn child(n:int32) -> int32 { return n + 1; }
        async fn parent(n:int32) -> int32 {
            let observed = await child(n);
            return observed + 1;
        }
        fn main() {}
    "#;
    const HARD: &str = r#"
        async fn child(n:int32) -> int32 { Assert(n == 8); return n + 1; }
        async fn parent(n:int32) -> int32 {
            let observed = await child(n);
            return observed + 1;
        }
        fn main() {}
    "#;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Case { Ready, Cancel, Hard, Rejected }

    struct OneWake(mpsc::SyncSender<()>);
    impl Wake for OneWake {
        fn wake(self: Arc<Self>) { let _ = self.0.try_send(()); }
    }

    fn wait_result(completion: &mut CompletionSubscription) -> Result<i32, &'static str> {
        let (notified, receiver) = mpsc::sync_channel(1);
        let waker = Waker::from(Arc::new(OneWake(notified)));
        let mut cx = Context::from_waker(&waker);
        let wait = std::time::Instant::now();
        loop {
            if let Poll::Ready(result) = Pin::new(&mut *completion).poll(&mut cx) {
                return result;
            }
            receiver.recv_timeout(CAP.saturating_sub(wait.elapsed()))
                .expect("one owned retired parent notification");
        }
    }

    // Only the test-owned queue's exact existing sender is withheld while
    // its sole worker waits at the initial fixture gate. This reaches actual
    // Scheduler::try_enqueue rejection, not a mocked or unexecuted branch.
    struct WithheldSender { queue: Arc<Scheduler>, original: Option<mpsc::Sender<Work>> }
    impl Drop for WithheldSender {
        fn drop(&mut self) {
            let mut state = self.queue.pool.lock().expect("test-owned queue");
            assert!(state.sender.is_none());
            state.sender = self.original.take();
        }
    }

    #[test]
    fn linked_checked_int32_releases_one_worker_and_drains_once() {
        let a = SourcePlan::parse(PLAIN, "parent").unwrap();
        let b = SourcePlan::parse(PLAIN, "parent").unwrap();
        assert!(!a.sealed.rebind(&b.checked), "identical source is not an identical active generation");
        assert!(SourcePlan::parse(&PLAIN.replace("return observed + 1;",
            "let twice = await child(n); return twice + 1;"), "parent").is_err());

        for case in [Case::Ready, Case::Cancel, Case::Hard, Case::Rejected] {
            let pool = super::super::OwnedScheduler::new(1, Arc::default());
            let queue = pool.0.clone();
            let (starting, starts) = mpsc::sync_channel(1);
            let (start_gate, gate) = mpsc::sync_channel(1);
            let (start_receipt, start_result) = mpsc::sync_channel(1);
            queue.enqueue(Work::Probe(Box::new(move || {
                let _ = starting.try_send(());
                let opened = gate.recv_timeout(CAP);
                let _ = start_receipt.try_send(opened);
            })));
            starts.recv_timeout(CAP).expect("one worker fixture start");
            let root = RootThread::capture().unwrap();
            let mut running = SourcePlan::parse(if case == Case::Hard { HARD } else { PLAIN },
                "parent").unwrap().start(&pool, 7).unwrap();
            let parent = running.id;
            let parent_weak = builtins::probe_task_slot_weak(parent)
                .expect("witness original parent allocation before dispatch");

            let withholding = if case == Case::Rejected {
                let original = queue.pool.lock().unwrap().sender.take();
                assert!(original.is_some());
                Some(WithheldSender { queue: queue.clone(), original })
            } else { None };

            let (marked, marker) = mpsc::sync_channel(1);
            let (advance, continue_marker) = mpsc::sync_channel(1);
            let (marker_release_receipt, marker_release_result) = mpsc::sync_channel(1);
            if case != Case::Rejected {
                let ledger = running.ledger.clone();
                let queue_at_marker = queue.clone();
                queue.enqueue(Work::Probe(Box::new(move || {
                    let (reserved, live, events) = ledger.snapshot();
                    let observed = (reserved, live, events,
                        queue_at_marker.state.pending.load(Ordering::SeqCst),
                        builtins::probe_linked_dormant(parent), std::thread::current().id());
                    let _ = marked.try_send(observed);
                    let opened = continue_marker.recv_timeout(CAP);
                    let _ = marker_release_receipt.try_send(opened);
                })));
            }

            start_gate.send(()).expect("initial fixture gate still open");
            start_result.recv_timeout(CAP).expect("initial gate acknowledgement")
                .expect("initial worker fixture gate timed out");
            if case != Case::Rejected {
                let (reserved, live, events, pending, dormant, worker) = marker.recv_timeout(CAP)
                    .expect("unrelated queued work ran before the linked child");
                let child = events.iter().find_map(|event| match *event {
                    Event::Bound(child, Origin::Worker(owner), Some(actual_parent), Route::Ordinary)
                        if owner == parent && actual_parent == parent => Some(child),
                    _ => None,
                }).expect("a real original linked child");
                assert_eq!((reserved, live, pending, dormant), (0, 2, 2, true));
                assert_ne!(worker, std::thread::current().id());
                assert!(events.contains(&Event::JoinParked(parent)));
                assert!(!events.contains(&Event::Running(child)));
                assert_eq!(builtins::probe_scope(parent), (1, false, false));
                if case == Case::Cancel {
                    let cancelled = running.completion.cancel_linked_parent_fixture(root, queue.identity());
                    // Cancellation is requested on the already held exact
                    // parent's TaskSlot. Neither premature retirement nor a
                    // fabricated terminal can occur while its child is owed.
                    let still_owed = builtins::probe_scope(parent);
                    let still_dormant = builtins::probe_linked_dormant(parent);
                    assert!(cancelled);
                    assert_eq!(still_owed, (1, false, false));
                    assert!(still_dormant);
                }
                advance.send(()).expect("marker fixture gate still open");
                marker_release_result.recv_timeout(CAP).expect("marker fixture gate acknowledgement")
                    .expect("marker fixture gate timed out");
            }

            let result = wait_result(&mut running.completion);
            drop(withholding);
            assert_eq!(result, match case {
                Case::Ready => Ok(9),
                Case::Cancel => Err("E_TYPED_TASK_CANCELLED"),
                Case::Hard | Case::Rejected => Err("E_TYPED_TASK_FAILED"),
            });
            let (reserved, live, events) = running.ledger.snapshot();
            assert_eq!((reserved, live, queue.state.pending.load(Ordering::SeqCst)), (0, 0, 0));
            let once = |needle| {
                let positions: Vec<_> = events.iter().enumerate().filter_map(|(n, row)|
                    (*row == needle).then_some(n)).collect();
                assert_eq!(positions.len(), 1, "{needle:?}");
                positions[0]
            };
            let children: Vec<_> = events.iter().filter_map(|event| match *event {
                Event::Bound(child, Origin::Worker(owner), Some(actual_parent), Route::Ordinary)
                    if owner == parent && actual_parent == parent => Some(child),
                _ => None,
            }).collect();
            let [child] = children.as_slice() else { panic!("one genuine linked child") };
            let terminal = match case {
                Case::Ready => TaskOutcome::Completed,
                Case::Cancel => TaskOutcome::Cancelled,
                Case::Hard | Case::Rejected => TaskOutcome::Failed,
            };
            once(Event::Terminal(*child, terminal));
            if case == Case::Rejected {
                once(Event::Rejected(*child));
                assert!(!events.contains(&Event::Running(*child)));
            }
            let child_end = once(Event::Retired(*child));
            let parent_end = once(Event::Terminal(parent, terminal));
            assert!(child_end < parent_end);
            once(Event::Retired(parent));
            if case == Case::Ready {
                assert!(child_end < once(Event::JoinSuffix(parent)));
            } else {
                assert!(!events.contains(&Event::JoinSuffix(parent)));
            }
            assert!(!builtins::probe_linked_dormant(parent));
            // Absence from the registry is not evidence of Arc destruction.
            assert!(builtins::probe_task_slot_weak(parent).is_none());
            assert!(builtins::probe_task_slot_weak(*child).is_none());
            let child_weak = running.child_weak.lock().unwrap().take()
                .expect("witness original child allocation before dispatch/rejection");
            drop(running.completion);
            let drained = running.close.on_error(Diagnostic::error_plain("owned fixture retirement"), CAP);
            assert_eq!(drained.status, DrainStatus::Quiet);
            assert_eq!(pool.finish_already_quiet(), Some((1, 0)));
            assert!(child_weak.upgrade().is_none(), "exact child allocation retired");
            assert!(parent_weak.upgrade().is_none(), "exact parent allocation retired after dropping subscription");
        }
    }
}
