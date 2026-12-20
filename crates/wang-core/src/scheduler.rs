//! Native M:N coroutine scheduler.
//!
//! `go` creates a logical task. A fixed pool of OS worker threads (sized to
//! the machine's available parallelism) pulls tasks from one FIFO queue. This
//! is deliberately not a 1:1 `std::thread::spawn` per coroutine: a program can
//! create many more coroutines than cores without creating one OS thread each.
//!
//! The current execution model is run-to-completion. A task that blocks inside
//! a host call (for example `time.sleep_ms`) occupies its worker until the call
//! returns. Wasm uses a separate single-thread FIFO queue in `interp.rs`.

#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{mpsc, Arc, Condvar, Mutex};

#[cfg(not(target_arch = "wasm32"))]
use crate::checker::CheckedProject;
#[cfg(not(target_arch = "wasm32"))]
use crate::host::StdHost;
#[cfg(not(target_arch = "wasm32"))]
use crate::interp::{SendValue, Vm};
#[cfg(not(target_arch = "wasm32"))]
use crate::profiler::SharedProfiler;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod ordinary_ownership;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) mod ordinary_join;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) mod linked_i32;
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) mod typed_child;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) mod ordinary_join_observation;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) mod ordinary_receive;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) mod ordinary_error;
#[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod managed_task;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[allow(dead_code)] // Private staging; no checker/interpreter activation.
pub(crate) mod typed_deadline;

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
type WorkerExitFence = (mpsc::Sender<std::thread::ThreadId>, mpsc::Receiver<()>);

#[cfg(not(target_arch = "wasm32"))]
struct State {
    pending: AtomicUsize,
    lock: Mutex<()>,
    done: Condvar,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    fixed_admission: Option<Mutex<bool>>,
    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    worker_exit_fence: Mutex<Option<WorkerExitFence>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl State {
    fn finish_one(&self) {
        // Use the same lock as wait so the last pending drop cannot lose
        // a notification to a waiter checking its predicate.
        let _guard = self.lock.lock().expect("scheduler lock poisoned");
        if self.pending.fetch_sub(1, Ordering::SeqCst) == 1 { self.done.notify_all(); }
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct WorkerPool {
    // The sole sender. A queue clone never grants authority to close it.
    sender: Option<mpsc::Sender<Work>>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Scheduler {
    pub(crate) fs_grants: Arc<crate::builtins::FsGrants>,
    pool: Mutex<WorkerPool>,
    rx: Option<Arc<Mutex<mpsc::Receiver<Work>>>>,
    state: Arc<State>,
    parallelism: usize,
    workers: AtomicUsize,
    resumable: AtomicUsize,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    ordinary_joins: AtomicUsize,
    identity: u64,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    timers: std::sync::OnceLock<Arc<TimerQueue>>,
    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    local_io: std::sync::OnceLock<Arc<LocalIoService>>,
}

// Only a VM that created this pool can consume this terminal authority.
// Jobs and attached VMs receive the queue Arc, never the owner token.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct OwnedScheduler(Arc<Scheduler>);

#[cfg(not(target_arch = "wasm32"))]
pub(crate) enum SchedulerBinding {
    Owned(OwnedScheduler),
    Attached(Arc<Scheduler>),
}

#[cfg(not(target_arch = "wasm32"))]
impl SchedulerBinding {
    pub(crate) fn queue(&self) -> &Arc<Scheduler> {
        match self {
            Self::Owned(owner) => &owner.0,
            Self::Attached(queue) => queue,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl OwnedScheduler {
    pub(crate) fn new(parallelism: usize, fs_grants: Arc<crate::builtins::FsGrants>) -> Self {
        Self(Scheduler::new(parallelism, fs_grants))
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn try_linked_one_worker(fs_grants: Arc<crate::builtins::FsGrants>) -> std::io::Result<Self> {
        let (sender, receiver) = mpsc::channel::<Work>();
        let state = Arc::new(State {
            pending: AtomicUsize::new(0), lock: Mutex::new(()), done: Condvar::new(),
            fixed_admission: Some(Mutex::new(true)),
            #[cfg(test)]
            worker_exit_fence: Mutex::new(None),
        });
        let worker_state = state.clone();
        let worker = std::thread::Builder::new()
            .name("wang-worker-0".into())
            .stack_size(crate::testing::TEST_WORKER_STACK_BYTES)
            .spawn(move || {
            crate::builtins::set_worker_thread_id(2);
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                worker_loop(|| {
                    let work = receiver.recv()?;
                    // The sole fixed receiver may dequeue before Sender::send
                    // returns. Do not dispatch until that accepted ledger mark
                    // is installed under the same gate. Never wait holding rx.
                    let open = worker_state.fixed_admission.as_ref()
                        .is_some_and(|gate| gate.lock().is_ok_and(|open| *open));
                    if !open { drop(work); return Err(mpsc::RecvError); }
                    Ok(work)
                }, worker_state.clone(), 0);
            }));
            if let Some(gate) = &worker_state.fixed_admission {
                let mut open = gate.lock().unwrap_or_else(|poison| poison.into_inner());
                *open = false;
            }
            // Only the fixed send path writes to this FIFO. No sender clone
            // survives closing the gate, and no receiver alias exists.
            while let Ok(work) = receiver.try_recv() { drop(work); }
            drop(receiver);
            if let Err(panic) = outcome { std::panic::resume_unwind(panic); }
        })?;
        Ok(Self(Arc::new(Scheduler {
            fs_grants, pool: Mutex::new(WorkerPool { sender: Some(sender), threads: vec![worker] }),
            rx: None, state, parallelism: 1, workers: AtomicUsize::new(1), resumable: AtomicUsize::new(0),
            ordinary_joins: AtomicUsize::new(0), identity: next_scheduler_identity(),
            timers: std::sync::OnceLock::new(),
            #[cfg(test)]
            local_io: std::sync::OnceLock::new(),
        })))
    }

    pub(crate) fn finish(self) -> Option<(usize, usize)> {
        let scheduler = self.0;
        let current = std::thread::current().id();
        if scheduler.pool.lock().expect("worker pool poisoned").threads.iter()
            .any(|worker| worker.thread().id() == current)
        {
            // Never wait for work or join its own OS thread from a worker.
            return None;
        }
        // The consumed VM cannot submit another root request. Real jobs can
        // still launch/grow descendants and deliver terminal notifications;
        // their pending tickets and the services' idle waits cover the graph.
        let (sender, threads) = loop {
            scheduler.wait();
            let mut pool = scheduler.pool.lock().expect("worker pool poisoned");
            if scheduler.state.pending.load(Ordering::SeqCst) != 0 {
                continue;
            }
            // Submit/grow use this same gate and only the owner removes the
            // sole sender. No lock is held while waking or joining workers.
            let sender = pool.sender.take().expect("VM owns one open worker pool");
            let threads = std::mem::take(&mut pool.threads);
            scheduler.workers.store(0, Ordering::SeqCst);
            break (sender, threads);
        };
        Some(Self::join_workers(sender, threads))
    }

    /// Only for the fresh owner after its admission ledger has closed and
    /// retired: no root caller, worker, or handoff may still submit work.
    /// Unlike finish(), never wait for pending tasks or an external service.
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn finish_already_quiet(self) -> Option<(usize, usize)> {
        let scheduler = self.0;
        let (sender, threads) = {
            let mut pool = scheduler.pool.lock().ok()?;
            if scheduler.state.pending.load(Ordering::SeqCst) != 0
                || scheduler.timers.get().is_some()
                || pool.threads.iter().any(|worker| worker.thread().id() == std::thread::current().id())
            {
                return None;
            }
            #[cfg(test)]
            if scheduler.local_io.get().is_some() {
                return None;
            }
            // This gate also serves actual enqueue/grow. Only this owner may
            // remove the sole sender. Wake and join after releasing the gate.
            let sender = pool.sender.take()?;
            let threads = std::mem::take(&mut pool.threads);
            scheduler.workers.store(0, Ordering::SeqCst);
            (sender, threads)
        };
        Some(Self::join_workers(sender, threads))
    }

    fn join_workers(
        sender: mpsc::Sender<Work>, threads: Vec<std::thread::JoinHandle<()>>,
    ) -> (usize, usize) {
        drop(sender);
        let count = threads.len();
        let mut panicked = 0;
        for thread in threads {
            if thread.join().is_err() {
                panicked += 1;
            }
        }
        (count, panicked)
    }
}

#[cfg(not(target_arch = "wasm32"))]
enum Work {
    Ordinary(Job),
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    LinkedStock(Box<linked_i32::Turn>),
    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    LinkedI32(Box<typed_child::Turn>),
    #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    Managed(Box<managed_task::Job>),
    Resumed(Box<ResumeJob>, ResumeDelivery),
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    OrdinaryJoin(Box<ordinary_join::OrdinaryJoinJob>, crate::builtins::ResumeJoin),
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    OrdinaryReceive(crate::builtins::ordinary_receive::Check),
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    TypedDeadline(Box<typed_deadline::Turn>),
    #[cfg(test)]
    Probe(Box<dyn FnOnce() + Send>),
}

// No Rc, erased Value, or handle can cross through the text capture.
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) struct OwnedTypedText(String);

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
impl OwnedTypedText {
    pub(crate) fn copy_checked(text: &str) -> Option<Self> {
        (text.len() <= crate::ir::STOCK_TYPED_TEXT_BYTES).then(|| Self(text.to_owned()))
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn typed_owned_text_charges_utf8_bytes_before_copy() {
    let cap = crate::ir::STOCK_TYPED_TEXT_BYTES;
    let exact = "界".repeat(cap / 3) + &"a".repeat(cap % 3);
    assert_eq!(exact.len(), cap);
    assert_eq!(OwnedTypedText::copy_checked(&exact).unwrap().0, exact);
    assert!(OwnedTypedText::copy_checked(&(exact + "a")).is_none());
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
enum TypedInput {
    Integer(crate::ir::TypedTaskCapture),
    Text(OwnedTypedText),
    Record(i32, crate::builtins::typed_result::StockRecordTag),
}

#[cfg(not(target_arch = "wasm32"))]
struct Job {
    scheduler: Arc<Scheduler>,
    program: Arc<CheckedProject>,
    module: usize,
    name: String,
    args: Vec<SendValue>,
    cancel: Option<Arc<crate::builtins::TaskCancellation>>,
    task_id: Option<i64>,
    fallible: bool,
    ordinary: Option<ordinary_ownership::BodyReceipt>,
    profiler: Option<SharedProfiler>,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    park: Option<crate::interp::OrdinaryParkPlan>,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    typed_capture: Option<(TypedInput, crate::builtins::typed_result::RetirementProducer)>,

    task_guard: TaskFinishGuard,
    ticket: FinishGuard,
}

#[cfg(not(target_arch = "wasm32"))]
enum ResumeDelivery {
    Start,
    Ready(crate::builtins::ResumeJoin),
}

#[cfg(not(target_arch = "wasm32"))]
enum ResumeStep {
    Deadline(i64),
    Await(Option<crate::ir::ResumePc>),
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct ResumeJob {
    // Drop captures before publishing terminal outcome. The ticket remains
    // owned until even the terminal delivery (and its wakeups) has finished.
    captures: [Option<SendValue>; crate::ir::RESUME_SLOTS],
    program: Arc<CheckedProject>,
    module: usize,
    name: String,
    pc: crate::ir::ResumePc,
    repeat_budget: i64,
    targets: [Option<Arc<crate::builtins::TaskSlot>>; crate::ir::RESUME_SLOTS],
    spills: [Option<SendValue>; crate::ir::RESUME_SPILLS],
    #[cfg(test)]
    after_step: Option<(usize, mpsc::Sender<()>, mpsc::Receiver<()>)>,
    id: i64,
    cancel: Arc<crate::builtins::TaskCancellation>,
    ticket: FinishGuard,
    ownership: Option<ordinary_ownership::BodyReceipt>,
    profiler: Option<SharedProfiler>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ResumeJob {
    pub(crate) fn ready(self: Box<Self>, value: crate::builtins::ResumeJoin) {
        self.enqueue(ResumeDelivery::Ready(value));
    }

    pub(crate) fn begin(self: Box<Self>) {
        self.enqueue(ResumeDelivery::Start);
    }

    fn enqueue(self: Box<Self>, delivery: ResumeDelivery) {
        let scheduler = self.ticket.0.clone();
        scheduler.enqueue(Work::Resumed(self, delivery));
    }

    pub(crate) fn handoff_tail(&self) -> Option<ordinary_ownership::FrameHandoffTail> {
        self.ownership.as_ref().map(|body| body.acquire_frame_handoff(true))
    }

    pub(crate) fn registration_tail(&self) -> Option<ordinary_ownership::FrameHandoffTail> {
        self.ownership.as_ref().map(|body| body.acquire_frame_handoff(false))
    }

    pub(crate) fn discard(self: Box<Self>, failed: bool) {
        let Self {
            captures, program, module: _, name, pc: _, repeat_budget: _, targets, spills,
            #[cfg(test)]
            after_step,
            id, cancel, mut ticket, ownership, profiler,
        } = *self;
        drop(captures);
        drop(spills);
        drop(targets);
        ticket.release_slot();
        if failed {
            crate::builtins::task_mark_failed(id);
        }
        crate::builtins::task_finish(id);
        drop(profiler);
        drop(ticket);
        drop(program);
        drop(name);
        drop(cancel);
        #[cfg(test)]
        drop(after_step);
        drop(ownership);
    }

    fn execute(mut self: Box<Self>, delivery: ResumeDelivery, index: usize) {
        if self.cancel.is_cancelled() {
            self.discard(false);
            return;
        }
        #[cfg(test)]
        let step = {
            let delivered = match &delivery {
                ResumeDelivery::Start => None,
                ResumeDelivery::Ready(_) => Some(self.pc.number()),
            };
            if let Some(ownership) = &self.ownership {
                ownership.observe_frame_turn(delivered);
            }
            delivered.unwrap_or(0)
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut vm = Vm::<StdHost>::new(StdHost::new());
            vm.attach_scheduler(self.ticket.0.clone());
            vm.mark_worker();
            // A later turn may run on a different OS worker, but in the same profile.
            vm.attach_worker_profile(index, self.profiler.clone());
            vm.enter_task(Some(self.id), self.cancel.clone());
            vm.set_fallible_task(true);
            vm.load_resume_project(self.program.clone());
            match delivery {
                ResumeDelivery::Start => vm.run_deadline_start(self.module, &self.name, &self.captures).map(ResumeStep::Deadline),
                ResumeDelivery::Ready(value) => vm.run_resume_step(
                    self.module, &self.name, self.pc, value, &self.captures, &mut self.spills,
                ).map(ResumeStep::Await),
            }
        }));
        #[cfg(test)]
        if result.as_ref().is_ok_and(|outcome| outcome.is_ok())
            && self
                .after_step
                .as_ref()
                .is_some_and(|(pc, ..)| *pc == step)
        {
            let (_, arrived, release) = self.after_step.take().unwrap();
            arrived.send(()).expect("test observer alive");
            release
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("release test probe");
        }
        match result {
            Ok(Ok(ResumeStep::Deadline(delay))) => {
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                {
                    if self.cancel.is_cancelled() { self.discard(false); return; }
                    let scheduler = self.ticket.0.clone();
                    let reserved = if let Some(frame) = &self.ownership {
                        let Some(reserved) = frame.reserve_frame_deadline() else {
                            let cancelled = self.cancel.is_cancelled();
                            self.discard(!cancelled);
                            return;
                        };
                        Some(reserved)
                    } else {
                        None
                    };
                    let produced = scheduler.produce_deadline(Some(self.id), delay, reserved);
                    let value = crate::builtins::task_object(produced);
                    match crate::builtins::resume_target(&value, scheduler.identity(), self.module, crate::Span::default()) {
                        Ok(target) => crate::builtins::register_resume(target, self.id, self),
                        Err(_) => self.discard(true),
                    }
                }
                #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
                { let _ = delay; self.discard(true); }
            }
            Ok(Ok(ResumeStep::Await(Some(next)))) => {
                let budget = self.repeat_budget - i64::from(next == self.pc);
                if budget < 0 {
                    self.discard(true);
                    return;
                }
                let key = format!("m{}::{}", self.module, self.name);
                let target = self
                    .program
                    .continuation(&key)
                    .filter(|plan| {
                        plan.site(self.pc)
                            .is_some_and(|site| site.edge.permits(next))
                    })
                    .and_then(|plan| plan.select_task_slot(next, budget))
                    .and_then(|slot| self.targets.get(slot))
                    .and_then(Clone::clone);
                let Some(target) = target else {
                    self.discard(true);
                    return;
                };
                self.repeat_budget = budget;
                self.pc = next;
                crate::builtins::register_resume(target, self.id, self);
            }
            Ok(Ok(ResumeStep::Await(None))) => self.discard(false),
            Ok(Err(diagnostics)) => {
                let failed = !self.cancel.is_cancelled();
                if failed {
                    for diagnostic in diagnostics {
                        if diagnostic.code.as_deref() == Some("E_TASK_PANIC") {
                            continue;
                        }
                        eprintln!(
                            "[wang] coroutine `{}` failed: {}",
                            self.name, diagnostic.message
                        );
                    }
                }
                self.discard(failed);
            }
            Err(_) => {
                eprintln!("[wang] a coroutine panicked");
                self.discard(true);
            }
        }
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
type TimerQueue = crate::timer_queue::TimerQueue<TimerTicket>;

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
struct TimerTicket {
    id: i64,
    cancel: Arc<crate::builtins::TaskCancellation>,
    pending: FinishGuard,
    ownership: Option<ordinary_ownership::BodyReceipt>,
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
impl TimerTicket {
    fn publish_terminal(self) -> Option<ordinary_ownership::BodyReceipt> {
        let Self { id, cancel, pending, ownership } = self;
        crate::builtins::task_finish(id);
        drop(cancel);
        drop(pending);
        ownership
    }

    fn reject(self, reason: crate::ir::DeadlineFailure) {
        if let Some(ownership) = &self.ownership {
            ownership.reject_offer();
        }
        crate::builtins::task_mark_deadline_failed(self.id, reason);
        // No queue entry or service-active increment to account for.
        drop(self.publish_terminal());
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
impl crate::timer_queue::DeadlineTicket for TimerTicket {
    type Retirement = ordinary_ownership::BodyReceipt;

    fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    fn finish(self) -> Option<Self::Retirement> {
        if let Some(ownership) = &self.ownership {
            ownership.claim_deadline();
        }
        self.publish_terminal()
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
fn timer_services() -> &'static Mutex<Vec<std::sync::Weak<TimerQueue>>> {
    static SERVICES: std::sync::OnceLock<Mutex<Vec<std::sync::Weak<TimerQueue>>>> =
        std::sync::OnceLock::new();
    SERVICES.get_or_init(|| Mutex::new(Vec::new()))
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn notify_timer_cancellation() {
    let live = {
        let mut services = timer_services().lock().expect("timer service index poisoned");
        let mut live = Vec::new();
        services.retain(|service| {
            if let Some(service) = service.upgrade() {
                live.push(service);
                true
            } else {
                false
            }
        });
        live
    };
    for service in live {
        service.cancellation_changed();
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
type LocalIoService = crate::local_io::LocalReadService<LocalIoTicket>;

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
struct LocalIoTicket {
    id: i64,
    cancel: Arc<crate::builtins::TaskCancellation>,
    evidence: mpsc::Sender<(crate::local_io::ReadCompletion, Option<u8>)>,
    _pending: FinishGuard,
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
impl crate::local_io::ReadTicket for LocalIoTicket {
    fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    fn finish(self, result: crate::local_io::ReadCompletion) {
        let published = crate::builtins::task_finish_local_io(self.id, result);
        let _ = self.evidence.send((result, published));
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
fn private_io_services() -> &'static Mutex<Vec<std::sync::Weak<LocalIoService>>> {
    static SERVICES: std::sync::OnceLock<Mutex<Vec<std::sync::Weak<LocalIoService>>>> =
        std::sync::OnceLock::new();
    SERVICES.get_or_init(|| Mutex::new(Vec::new()))
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn notify_private_local_io_cancellation() {
    let live = {
        let mut services = private_io_services().lock().expect("local I/O index poisoned");
        let mut live = Vec::new();
        services.retain(|service| {
            if let Some(service) = service.upgrade() {
                live.push(service);
                true
            } else {
                false
            }
        });
        live
    };
    for service in live {
        service.cancellation_changed();
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Scheduler {
    pub(crate) fn new(parallelism: usize, fs_grants: Arc<crate::builtins::FsGrants>) -> Arc<Self> {
        let parallelism = parallelism.max(1);
        let (tx, rx) = mpsc::channel::<Work>();
        let state = Arc::new(State {
            pending: AtomicUsize::new(0),
            lock: Mutex::new(()),
            done: Condvar::new(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            fixed_admission: None,
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            worker_exit_fence: Mutex::new(None),
        });
        let rx = Arc::new(Mutex::new(rx));
        let mut threads = Vec::new();
        for _ in 0..parallelism {
            if let Ok(worker) = spawn_worker(rx.clone(), state.clone(), threads.len()) {
                threads.push(worker);
            }
        }
        let workers = threads.len();
        Arc::new(Self {
            fs_grants,
            pool: Mutex::new(WorkerPool { sender: Some(tx), threads }),
            rx: Some(rx),
            state,
            parallelism,
            workers: AtomicUsize::new(workers),
            resumable: AtomicUsize::new(0),
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            ordinary_joins: AtomicUsize::new(0),
            identity: next_scheduler_identity(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            timers: std::sync::OnceLock::new(),
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            local_io: std::sync::OnceLock::new(),
        })
    }

    pub(crate) fn identity(&self) -> u64 {
        self.identity
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn schedule_deadline(
        self: &Arc<Self>,
        parent: Option<i64>,
        at: std::time::Instant,
        reserved: Option<ordinary_ownership::Reservation>,
    ) -> i64 {
        let service = self.timers.get_or_init(|| {
            let service = TimerQueue::new();
            let mut services = timer_services().lock().expect("timer service index poisoned");
            services.retain(|service| service.strong_count() != 0);
            services.push(Arc::downgrade(&service));
            service
        });
        let (task, cancel, ownership) = crate::builtins::create_owned_task_state(
            None, parent, self.identity(), reserved, ordinary_ownership::Route::Deadline,
        );
        self.state.pending.fetch_add(1, Ordering::SeqCst);
        let observation = ownership.as_ref().map(|body| body.observe_queue());
        let ticket = TimerTicket {
            id: task,
            cancel,
            pending: FinishGuard(self.clone(), false),
            ownership,
        };
        match service.register(at, ticket) {
            Ok(()) => {
                if let Some(observation) = observation {
                    observation.deadline_accepted(service);
                }
            }
            Err((ticket, reason)) => ticket.reject(reason),
        }
        task
    }

    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn probe_deadline_retirement(&self) -> crate::timer_queue::RetirementProbe {
        self.timers.get().expect("existing deadline service").probe_retirement()
    }

    #[cfg(test)]
    fn prepare_resume(
        self: &Arc<Self>,
        program: Arc<CheckedProject>,
        module: usize,
        name: String,
        captures: [Option<SendValue>; crate::ir::RESUME_SLOTS],
        targets: [Option<Arc<crate::builtins::TaskSlot>>; crate::ir::RESUME_SLOTS],
        id: i64,
        cancel: Arc<crate::builtins::TaskCancellation>,
    ) -> Option<Box<ResumeJob>> {
        self.prepare_owned_resume(program, module, name, captures, targets, id, cancel, &mut None, None)
    }

    pub(crate) fn prepare_owned_resume(
        self: &Arc<Self>,
        program: Arc<CheckedProject>,
        module: usize,
        name: String,
        captures: [Option<SendValue>; crate::ir::RESUME_SLOTS],
        targets: [Option<Arc<crate::builtins::TaskSlot>>; crate::ir::RESUME_SLOTS],
        id: i64,
        cancel: Arc<crate::builtins::TaskCancellation>,
        ownership: &mut Option<ordinary_ownership::BodyReceipt>,
        profiler: Option<SharedProfiler>,
    ) -> Option<Box<ResumeJob>> {
        self.resumable
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |count| {
                (count < crate::ir::MAX_RESUMABLE_TASKS).then_some(count + 1)
            })
            .ok()?;
        let repeat_budget = program
            .continuation(&format!("m{module}::{name}"))
            .and_then(|plan| plan.counted_loop.as_ref())
            .map_or(0, |loop_| loop_.trips - 1);
        self.state.pending.fetch_add(1, Ordering::SeqCst);
        let ownership = ownership.take();
        if let Some(body) = &ownership {
            body.admit_frame();
        }
        Some(Box::new(ResumeJob {
            captures,
            program,
            module,
            name,
            pc: crate::ir::ResumePc::FIRST,
            repeat_budget,
            targets,
            spills: std::array::from_fn(|_| None),
            id,
            cancel,
            ticket: FinishGuard(self.clone(), true),
            ownership,
            profiler,
            #[cfg(test)]
            after_step: None,
        }))
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn produce_deadline(
        self: &Arc<Self>,
        parent: Option<i64>,
        delay: i64,
        reserved: Option<ordinary_ownership::Reservation>,
    ) -> i64 {
        match crate::ir::task_delay_ms(delay) {
            None => self.reject_deadline(parent, crate::ir::DeadlineFailure::OutOfRange, reserved),
            Some(ms) => match std::time::Instant::now().checked_add(std::time::Duration::from_millis(ms)) {
                Some(at) => self.schedule_deadline(parent, at, reserved),
                None => self.reject_deadline(parent, crate::ir::DeadlineFailure::ServiceUnavailable, reserved),
            },
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn reject_deadline(
        &self,
        parent: Option<i64>,
        reason: crate::ir::DeadlineFailure,
        reserved: Option<ordinary_ownership::Reservation>,
    ) -> i64 {
        // An actual Failed Task still joins its structured parent. It is
        // never linked to the service and has no scheduler pending ticket.
        let (task, _, ownership) = crate::builtins::create_owned_task_state(
            None, parent, self.identity(), reserved, ordinary_ownership::Route::Deadline,
        );
        if let Some(ownership) = &ownership {
            ownership.reject_offer();
        }
        crate::builtins::task_mark_deadline_failed(task, reason);
        crate::builtins::task_finish(task);
        drop(ownership);
        task
    }

    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    fn private_local_io_service(&self) -> Arc<LocalIoService> {
        self.local_io.get_or_init(|| {
            let service = LocalIoService::new();
            let mut services = private_io_services().lock().expect("local I/O index poisoned");
            services.retain(|service| service.strong_count() != 0);
            services.push(Arc::downgrade(&service));
            service
        }).clone()
    }

    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    fn private_local_read(
        self: &Arc<Self>,
        parent: Option<i64>,
        evidence: mpsc::Sender<(crate::local_io::ReadCompletion, Option<u8>)>,
    ) -> Result<(i64, usize), u32> {
        self.private_local_read_until(parent, evidence, std::time::Duration::from_secs(30))
    }

    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    fn private_local_read_until(
        self: &Arc<Self>,
        parent: Option<i64>,
        evidence: mpsc::Sender<(crate::local_io::ReadCompletion, Option<u8>)>,
        budget: std::time::Duration,
    ) -> Result<(i64, usize), u32> {
        let service = self.private_local_io_service();
        let (request, id) = service.start(budget, || {
            let (id, cancel) = crate::builtins::create_task_state(None, parent, self.identity());
            self.state.pending.fetch_add(1, Ordering::SeqCst);
            let ticket = LocalIoTicket {
                id, cancel, evidence, _pending: FinishGuard(self.clone(), false),
            };
            (ticket, id)
        })?;
        Ok((id, request))
    }

    pub(crate) fn parallelism(&self) -> usize {
        self.parallelism
    }

    pub(crate) fn active_workers(&self) -> usize {
        self.workers.load(Ordering::SeqCst)
    }

    pub(crate) fn pending(&self) -> usize {
        self.state.pending.load(Ordering::SeqCst)
    }

    /// Grow the worker pool when a coroutine blocks in `task.join`. A fixed
    /// pool can deadlock when every worker is a parent waiting for a child
    /// that is still queued; Go grows its M set for the same reason.
    pub(crate) fn grow(&self) {
        let Some(receiver) = &self.rx else { return; };
        let mut pool = self.pool.lock().expect("worker pool poisoned");
        let index = pool.threads.len();
        if pool.sender.is_none() || index >= 1024 {
            return;
        }
        if let Ok(worker) = spawn_worker(receiver.clone(), self.state.clone(), index) {
            pool.threads.push(worker);
            self.workers.store(pool.threads.len(), Ordering::SeqCst);
        }
    }

    pub(crate) fn submit(
        self: &Arc<Self>,
        program: Arc<CheckedProject>,
        module: usize,
        name: String,
        args: Vec<SendValue>,
        profiler: Option<SharedProfiler>,
    ) {
        // Detached work inherits profile attribution, not ordinary root provenance.
        self.submit_job(
            program, module, name, args, None, None, false, None, profiler,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            None,
        );
    }

    pub(crate) fn submit_task(
        self: &Arc<Self>,
        program: Arc<CheckedProject>,
        module: usize,
        name: String,
        args: Vec<SendValue>,
        task_id: i64,
        cancel: Arc<crate::builtins::TaskCancellation>,
        fallible: bool,
        ordinary: Option<ordinary_ownership::BodyReceipt>,
        profiler: Option<SharedProfiler>,
    ) {
        self.submit_job(
            program,
            module,
            name,
            args,
            Some(cancel),
            Some(task_id),
            fallible,
            ordinary,
            profiler,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            None,
        );
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn submit_park_task(
        self: &Arc<Self>, program: Arc<CheckedProject>, module: usize, name: String,
        args: Vec<SendValue>, task_id: i64, cancel: Arc<crate::builtins::TaskCancellation>,
        ordinary: Option<ordinary_ownership::BodyReceipt>, profiler: Option<SharedProfiler>,
        park: crate::interp::OrdinaryParkPlan,
    ) {
        self.submit_job(
            program, module, name, args, Some(cancel), Some(task_id), false, ordinary,
            profiler, Some(park),
        );
    }

    fn submit_job(
        self: &Arc<Self>,
        program: Arc<CheckedProject>,
        module: usize,
        name: String,
        args: Vec<SendValue>,
        cancel: Option<Arc<crate::builtins::TaskCancellation>>,
        task_id: Option<i64>,
        fallible: bool,
        ordinary: Option<ordinary_ownership::BodyReceipt>,
        profiler: Option<SharedProfiler>,
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        park: Option<crate::interp::OrdinaryParkPlan>,
    ) {
        let task_guard = TaskFinishGuard::new(task_id, self.identity(), cancel.as_ref());
        self.state.pending.fetch_add(1, Ordering::SeqCst);
        let job = Job {
            scheduler: self.clone(),
            program,
            module,
            name,
            args,
            cancel,
            task_id,
            fallible,
            ordinary,
            profiler,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            park,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            typed_capture: None,

            task_guard,
            ticket: FinishGuard(self.clone(), false),
        };
        self.enqueue(Work::Ordinary(job));
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn submit_typed(
        self: &Arc<Self>, program: Arc<CheckedProject>, module: usize, name: String,
        capture: crate::ir::TypedTaskCapture, owner: crate::builtins::typed_result::RootThread,
        reservation: ordinary_ownership::Reservation,
    ) -> Option<crate::builtins::typed_result::Observer> {
        self.submit_typed_width(program, module, name, capture, owner,
            crate::builtins::typed_result::ResultWidth::I32, reservation)
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn submit_typed_join_all(
        self: &Arc<Self>, program: Arc<CheckedProject>, module: usize, name: String,
        capture: crate::ir::TypedTaskCapture, owner: crate::builtins::typed_result::RootThread,
        reservation: ordinary_ownership::Reservation,
        group: &Arc<crate::builtins::typed_result::join_all::Hub>, ordinal: usize,
    ) -> Option<crate::builtins::typed_result::Observer> {
        if !matches!(capture, crate::ir::TypedTaskCapture::Int32(_)) { return None; }
        // Pin this reservation's original scope before it can become a
        // runnable job. No second packet consumer or worker authority.
        let watch = group.register(ordinal, owner, self.identity(), reservation.close_signal())?;
        self.submit_typed_input(program, module, name, TypedInput::Integer(capture), owner,
            crate::builtins::typed_result::ResultWidth::I32, reservation, Some(watch))
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn submit_typed_width(
        self: &Arc<Self>, program: Arc<CheckedProject>, module: usize, name: String,
        capture: crate::ir::TypedTaskCapture, owner: crate::builtins::typed_result::RootThread,
        width: crate::builtins::typed_result::ResultWidth,
        reservation: ordinary_ownership::Reservation,
    ) -> Option<crate::builtins::typed_result::Observer> {
        self.submit_typed_input(program, module, name, TypedInput::Integer(capture), owner, width, reservation, None)
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn submit_typed_text(
        self: &Arc<Self>, program: Arc<CheckedProject>, module: usize, name: String,
        capture: OwnedTypedText, owner: crate::builtins::typed_result::RootThread,
        reservation: ordinary_ownership::Reservation,
    ) -> Option<crate::builtins::typed_result::Observer> {
        self.submit_typed_input(program, module, name, TypedInput::Text(capture), owner,
            crate::builtins::typed_result::ResultWidth::I32, reservation, None)
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn submit_typed_record(
        self: &Arc<Self>, program: Arc<CheckedProject>, launch: &crate::ir::CheckedTypedLaunch,
        capture: i32, owner: crate::builtins::typed_result::RootThread,
        reservation: ordinary_ownership::Reservation,
    ) -> Option<crate::builtins::typed_result::Observer> {
        let main = program.functions.get(&program.main_key()?)?;
        let crate::ir::CheckedRootTasks::Single(site) = crate::ir::CheckedRootTasks::ordinary(&program, main)?
            else { return None; };
        if !std::ptr::eq(launch, site.launch()) || launch.result != crate::ir::TypedTaskKind::Record {
            return None;
        }
        let module = site.worker().module;
        let name = site.worker().name.clone();
        let key = launch.record_key.as_ref()?;
        let fields = crate::ir::stock_record_fields(&program, key)?;
        let tag = crate::builtins::typed_result::StockRecordTag { key: Arc::from(key.as_str()), fields };
        self.submit_typed_input(program, module, name, TypedInput::Record(capture, tag), owner,
            crate::builtins::typed_result::ResultWidth::Record, reservation, None)
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    fn submit_typed_input(
        self: &Arc<Self>, program: Arc<CheckedProject>, module: usize, name: String,
        capture: TypedInput, owner: crate::builtins::typed_result::RootThread,
        width: crate::builtins::typed_result::ResultWidth,
        reservation: ordinary_ownership::Reservation,
        watch: Option<crate::builtins::typed_result::join_all::Watch>,
    ) -> Option<crate::builtins::typed_result::Observer> {
        if matches!(&capture, TypedInput::Text(_)) {
            let worker = program.functions.get(&format!("m{module}::{name}"))?;
            if width != crate::builtins::typed_result::ResultWidth::I32
                || worker.module != module || worker.name != name || worker.dll.is_some()
                || !crate::ir::typed_task_leaf(&program, worker, crate::ir::TypedTaskKind::TextCapture)
            { return None; }
        }
        if width == crate::builtins::typed_result::ResultWidth::I64 {
            // This producer must have the actual checked width at admission,
            // not just an I64-looking VM integer after the worker returns.
            if !matches!(&capture, TypedInput::Integer(crate::ir::TypedTaskCapture::Int64(_))) { return None; }
            let key = format!("m{module}::{name}");
            let worker = program.functions.get(&key)?;
            if worker.module != module || worker.name != name
                || !crate::ir::typed_task_leaf(&program, worker, crate::ir::TypedTaskKind::Int64)
            {
                return None;
            }
        }
        let (id, cancel, body, mut observer) = match &capture {
            TypedInput::Record(_, tag) if width == crate::builtins::typed_result::ResultWidth::Record =>
                crate::builtins::typed_result::reserve_record(owner, self.identity(), tag.clone(), reservation),
            TypedInput::Record(_, _) => None,
            _ => crate::builtins::typed_result::reserve_width(owner, self.identity(), width, reservation),
        }?;
        let retirement = observer.prepare_retirement_with_group(watch);
        self.state.pending.fetch_add(1, Ordering::SeqCst);
        self.try_enqueue(Work::Ordinary(Job {
            scheduler: self.clone(), program, module, name, args: Vec::new(),
            cancel: Some(cancel), task_id: Some(id), fallible: false,
            ordinary: Some(body), profiler: None, park: None, typed_capture: Some((capture, retirement)),
            task_guard: TaskFinishGuard::default(),
            ticket: FinishGuard(self.clone(), false),
        })).then_some(observer)
    }

    fn enqueue(&self, job: Work) {
        self.try_enqueue(job);
    }

    fn try_enqueue(&self, job: Work) -> bool {
        let observation = match &job {
            Work::Ordinary(job) => job.ordinary.as_ref().map(|body| body.observe_queue()),
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Work::LinkedI32(turn) => turn.observe_queue(),
            #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Work::Managed(job) => Some(job.observe_queue()),
            _ => None,
        };
        let rejected = {
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            let fixed = self.is_linked_fixed();
            #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
            let fixed = false;
            if fixed { Some(job) } else {
            let pool = self.pool.lock().expect("worker pool poisoned");
            match (pool.sender.as_ref(), pool.threads.is_empty()) {
                (Some(sender), false) => sender.send(job).err().map(|failure| failure.0),
                _ => Some(job),
            }
            }
        };
        // Rejection can publish task outcomes and enqueue their waiters;
        // never hold the pool gate across that path.
        let Some(rejected) = rejected else {
            if let Some(observation) = observation {
                observation.accepted();
            }
            return true;
        };
        match rejected {
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Work::LinkedStock(turn) => drop(turn),
            #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Work::Managed(job) => (*job).reject(),
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Work::LinkedI32(turn) => turn.reject(),
            Work::Resumed(frame, _) => frame.discard(true),
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Work::OrdinaryJoin(frame, _) => frame.discard(true),
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Work::OrdinaryReceive(check) => check.reject(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Work::TypedDeadline(turn) => (*turn).reject(),
            #[cfg(test)]
            Work::Probe(_) => panic!("probe needs a live scheduler"),
            Work::Ordinary(Job {
                scheduler, program, module: _, name, args, cancel, task_id,
                fallible: _, ordinary, profiler,
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                park,
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                typed_capture,
                task_guard, mut ticket,
            }) => {
                #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                let private_observer = task_id.and_then(crate::builtins::ordinary_observer::producer_slot);
                if let Some(body) = &ordinary {
                    body.reject_offer();
                }
                // No worker took this job. Release every offered payload
                // owner before task_finish can publish Failed and wake an
                // observer. Keep the real pending/body receipts across that
                // publication and any reentrant ready work.
                drop((args, cancel, profiler, program, name, scheduler));
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                drop((park, typed_capture));
                ticket.release_slot();
                if !task_guard.refuse() {
                    if let Some(id) = task_id {
                        // Typed work still has its existing distinct producer.
                        crate::builtins::task_mark_failed(id);
                        crate::builtins::task_finish(id);
                    } else {
                        eprintln!("[wang] could not admit a coroutine");
                    }
                }
                drop(ticket);
                drop(ordinary);
                #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                if let Some(slot) = private_observer {
                    crate::builtins::ordinary_observer::delivery_retired(&slot);
                }
            }
        }
        false
    }

    fn finish(&self) { self.state.finish_one(); }

    pub(crate) fn wait(&self) {
        let mut guard = self.state.lock.lock().expect("scheduler lock poisoned");
        while self.state.pending.load(Ordering::SeqCst) > 0 {
            guard = self
                .state
                .done
                .wait(guard)
                .expect("scheduler wait poisoned");
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        {
            drop(guard);
            if let Some(service) = self.timers.get() {
                service.wait_idle();
            }
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            if let Some(service) = self.local_io.get() {
                service.wait_idle();
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct FinishGuard(Arc<Scheduler>, bool);
#[cfg(not(target_arch = "wasm32"))]
impl FinishGuard {
    fn release_slot(&mut self) {
        if std::mem::take(&mut self.1) {
            self.0.resumable.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for FinishGuard {
    fn drop(&mut self) {
        self.release_slot();
        self.0.finish();
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct TaskFinishGuard {
    producer: Option<crate::builtins::ordinary_task_producer::Producer>,
    exit: crate::builtins::TaskBodyExit,
}

#[cfg(not(target_arch = "wasm32"))]
impl TaskFinishGuard {
    fn new(id: Option<i64>, scheduler: u64, cancel: Option<&Arc<crate::builtins::TaskCancellation>>) -> Self {
        let producer = id.map(|id| crate::builtins::ordinary_task_producer::Producer::pin(
            id, scheduler, cancel.expect("ordinary offer has cancellation"),
        ));
        Self { producer, exit: crate::builtins::TaskBodyExit::Completed }
    }

    fn mark_failed(&mut self) { self.exit = crate::builtins::TaskBodyExit::WorkerFailed; }

    fn mark_refused(&mut self) { self.exit = crate::builtins::TaskBodyExit::Refused; }

    fn refuse(mut self) -> bool {
        let offered = self.producer.is_some();
        self.mark_refused();
        offered
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for TaskFinishGuard {
    fn drop(&mut self) {
        if let Some(producer) = self.producer.take() {
            producer.finish(self.exit);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn next_scheduler_identity() -> u64 {
    static NEXT_SCHEDULER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT_SCHEDULER.fetch_add(1, Ordering::Relaxed)
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn_worker(
    rx: Arc<Mutex<mpsc::Receiver<Work>>>, state: Arc<State>, index: usize,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name(format!("wang-worker-{index}"))
        .stack_size(crate::testing::TEST_WORKER_STACK_BYTES)
        .spawn(move || {
            crate::builtins::set_worker_thread_id(index as i64 + 2);
            worker_loop(|| rx.lock().expect("scheduler receiver poisoned").recv(), state, index)
        })
}

#[cfg(not(target_arch = "wasm32"))]
fn worker_loop(receive: impl Fn() -> Result<Work, mpsc::RecvError>, _state: Arc<State>, index: usize) {
    loop {
        let job = {
            match receive() {
                Ok(job) => job,
                Err(_) => {
                    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                    {
                        let fence = _state.worker_exit_fence.lock().expect("worker exit fence").take();
                        if let Some((entered, release)) = fence {
                            if entered.send(std::thread::current().id()).is_ok() {
                                let _ = release.recv_timeout(std::time::Duration::from_secs(4));
                            }
                        }
                    }
                    return;
                }
            }
        };
        let job = match job {
            Work::Ordinary(job) => job,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Work::LinkedStock(turn) => {
                turn.execute();
                continue;
            }
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Work::LinkedI32(turn) => {
                turn.execute();
                continue;
            }
            #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Work::Managed(job) => {
                (*job).execute();
                continue;
            }
            Work::Resumed(frame, value) => {
                frame.execute(value, index);
                continue;
            }
            #[cfg(test)]
            Work::Probe(callback) => {
                callback();
                continue;
            }
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Work::OrdinaryJoin(frame, value) => {
                frame.execute(value);
                continue;
            }
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Work::OrdinaryReceive(check) => {
                check.execute();
                continue;
            }
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Work::TypedDeadline(turn) => {
                (*turn).execute();
                continue;
            }
        };
        let Job { scheduler, program, module, name, mut args, cancel, task_id,
            fallible, ordinary, profiler, mut task_guard, ticket: guard,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            park,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            typed_capture,
        } = job;
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if let Some((capture, retirement)) = typed_capture {
            let id = task_id.expect("typed producer");
            let flag = cancel.expect("typed cancellation");
            use crate::builtins::typed_result::WorkerExit;
            enum Completed { Integer(i64), Record([u32; 4]), Rejected(crate::ir::AuthoredLeafRejection), Cancelled }
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let owner = ordinary.as_ref()?.start();
                if !owner.owns_worker_scope_signal(id, &flag) { return None; }
                if flag.is_cancelled() { return Some(Completed::Cancelled); }
                let mut vm = Vm::<StdHost>::new(StdHost::new());
                vm.attach_scheduler(scheduler.clone());
                vm.mark_worker();
                vm.enter_task(Some(id), flag.clone());
                vm.enter_ordinary_worker(owner);
                use crate::ir::{TypedResultShape, TypedTaskCapture};
                let reject_project = match (&capture, retirement.signed_shape()) {
                    (TypedInput::Integer(TypedTaskCapture::Int32(_)), Some(shape @ TypedResultShape::I32))
                    | (TypedInput::Integer(TypedTaskCapture::Int64(_)), Some(shape @ TypedResultShape::I64)) =>
                        Some((program.clone(), shape)),
                    _ => None,
                };
                vm.load_typed_leaf(program).ok()?;
                let (capture, record) = match capture {
                    TypedInput::Integer(n) => (crate::Value::Int(n.into_bits()), false),
                    TypedInput::Text(OwnedTypedText(text)) => (crate::Value::str(text), false),
                    TypedInput::Record(n, _) => (crate::Value::Int(i64::from(n)), true),
                };
                let value = match vm.run_function(module, &name, vec![capture]) {
                    Ok(value) => value,
                    Err(diagnostics) if Vm::<StdHost>::is_typed_cancellation(&diagnostics) =>
                        return Some(Completed::Cancelled),
                    Err(diagnostics) => {
                        let (project, shape) = reject_project?;
                        return crate::ir::AuthoredLeafRejection::prove(
                            &project, module, &name, shape, &diagnostics).map(Completed::Rejected);
                    }
                };
                drop(vm);
                match (record, value) {
                    (true, crate::Value::Record(bits)) => Some(Completed::Record(bits)),
                    (false, crate::Value::Int(n)) => Some(Completed::Integer(n)),
                    _ => None,
                }
            }));
            let mut rejection = None;
            let mut exit = WorkerExit::HardFailure;
            let completed = match outcome {
                Ok(Some(Completed::Integer(n))) => retirement.complete(id, n),
                Ok(Some(Completed::Record(bits))) => retirement.complete_record(id, bits),
                Ok(Some(Completed::Cancelled)) => {
                    exit = WorkerExit::AtCancellationGate;
                    false
                }
                Ok(Some(Completed::Rejected(proof))) => {
                    rejection = Some(proof);
                    false
                }
                _ => false,
            };
            if completed {
                exit = WorkerExit::ValidReturn;
            } else {
                if !flag.is_cancelled() { crate::builtins::task_mark_failed(id); }
                if rejection.is_some() {
                    if !retirement.confirm_uncancelled_failed_publication(id) {
                        rejection = None;
                    }
                } else {
                    crate::builtins::task_finish(id);
                }
            }
            drop((flag, args, task_guard));
            drop(guard);
            drop(ordinary);
            retirement.after_worker_retired(rejection, exit);
            continue;
        }
        #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        let private_observer = task_id.and_then(crate::builtins::ordinary_observer::producer_slot);

        let body = ordinary.as_ref();
        enum Next {
            Finished,
            Failed,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            ParkJoin(ordinary_join::Prepared),
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            ParkReceive(ordinary_receive::Prepared),
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut owner = body.map(|body| body.start());
            // Preserve the real accepted/running receipt, but never build the
            // worker VM or offer a parked frame for a pre-cancelled task.
            let cancelled = || cancel.as_ref().is_some_and(|flag| flag.is_cancelled());
            if cancelled() {
                return Next::Finished;
            }
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            if park.is_some() && !fallible && profiler.is_none()
                && task_id.zip(cancel.as_ref()).is_some_and(|(id, flag)| {
                    owner.as_ref().is_some_and(|authority| authority.owns_worker_scope_signal(id, flag))
                })
            {
                // The proved prefix contains only the two captured handle reads.
                // No worker VM exists until the single checked suffix is delivered.
                match park.expect("checked park candidate") {
                    crate::interp::OrdinaryParkPlan::Join(join) => {
                        let mut join = Some(join);
                        if let Some(park) = ordinary_join::Prepared::take(
                            &scheduler, &program, module, &name, &mut args, &mut join,
                            cancel.as_ref(), &mut owner,
                        ) {
                            return Next::ParkJoin(park);
                        }
                    }
                    crate::interp::OrdinaryParkPlan::Receive(receive) => {
                        if let Some(park) = ordinary_receive::Prepared::take(
                            &scheduler, &program, module, &name, &mut args, receive,
                            task_id.expect("owned worker identity"),
                            cancel.as_ref().expect("owned worker cancellation"), &mut owner,
                        ) {
                            return Next::ParkReceive(park);
                        }
                    }
                }
            }
            let mut vm = Vm::<StdHost>::new(StdHost::new());
            vm.attach_scheduler(scheduler.clone());
            vm.mark_worker();
            vm.attach_worker_profile(index, profiler);
            if let Some(flag) = &cancel {
                vm.enter_task(task_id, flag.clone());
            }
            if let Err(diagnostics) = vm.load(program.clone(), false) {
                if !cancelled() {
                    for diagnostic in diagnostics {
                        eprintln!("[wang] coroutine load error: {}", diagnostic.message);
                    }
                }
                return Next::Failed;
            }
            // Worker globals and their legacy load paths are not covered by
            // this ledger. Only the delivered ordinary body inherits it.
            if let Some(owner) = owner {
                vm.enter_ordinary_worker(owner);
            }
            vm.set_fallible_task(fallible);

            let args = args.into_iter().map(SendValue::into_value).collect();
            if let Err(diagnostics) = vm.run_function(module, &name, args) {
                if !cancelled() {
                    for diagnostic in diagnostics {
                        if diagnostic.code.as_deref() == Some("E_TASK_PANIC") {
                            continue;
                        }
                        eprintln!(
                            "[wang] coroutine `{}` failed: {}",
                            name, diagnostic.message
                        );
                    }
                }
                if fallible {
                    return Next::Failed;
                }
            }
            Next::Finished
        }));
        match result {
            Ok(Next::Finished) => {}
            Ok(Next::Failed) => task_guard.mark_failed(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Ok(Next::ParkJoin(park)) => {
                // The checked prefix does not instantiate a VM before publishing
                // a waiter. Move (do not mint) the real ordinary guards.
                let observation = park.park(program, module, name, task_id, cancel,
                    task_guard, guard, ordinary.expect("checked owned body"));
                if let Some(observation) = observation {
                    observation.dispatch_returned();
                }
                continue;
            }
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Ok(Next::ParkReceive(park)) => {
                park.park(program, module, name, cancel.expect("owned worker cancellation"),
                    task_guard, guard, ordinary.expect("checked owned body"));
                continue;
            }
            Err(_) => {
                eprintln!("[wang] a coroutine panicked");
                task_guard.mark_failed();
            }
        }
        // The worker VM and evaluated arguments have left the caught scope.
        // Retire the producer-side metadata before waking observers; retain
        // the exact producer pin, pending ticket and body receipt through it.
        drop((program, name, cancel, scheduler));
        drop(task_guard);
        drop(guard);
        drop(ordinary);
        #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if let Some(slot) = private_observer {
            crate::builtins::ordinary_observer::delivery_retired(&slot);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod rejected_job_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod resume_tests {
    use super::*;
    use crate::{
        builtins::{
            cancel_resume_probe, create_task_state, probe_resume, probe_scope, register_resume,
            resume_target, task_finish, task_object,
        },
        driver::build_sources,
        value::Shared,
        Span,
    };
    use std::time::{Duration, Instant};

    const TIMEOUT: Duration = Duration::from_secs(10);

    #[test]
    fn p01_vm_join_delivery_cannot_fall_back_or_be_replayed() {
        use crate::{ast::Stmt, checker::Res, ir::Code, Value};

        let source = r#"
            async fn worker(first: Task, last: Task, owner: Arc<int64>, output: Channel<int64>) {
                let a = await first.Join();
                let held = owner.Clone();
                let b = await last.Join();
                let extra = true;
                if (a && b && extra) { output.TrySend(held.Get()); }
            }
            fn declare(first: Task, last: Task, owner: Arc<int64>, output: Channel<int64>) {
                Task.LaunchResumable(worker, first, last, owner, output);
            }
            async fn ordinary(target: Task) -> bool { return await target.Join(); }
            fn output() -> Channel<int64> { return Channel.Create(1); }
            fn count(output: Channel<int64>) -> int64 { return output.Len(); }
            fn main() {}
        "#;
        let base = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
        let key = "m0::worker";
        for fault in ["none", "wrong ID", "sync", "missing", "replay"] {
            // Inject a stale plan or body *after* checking. Both targets
            // finish normally, so a silent blocking retry would succeed.
            let mut project = (*base).clone();
            let sites = &mut project.resumable_tasks.get_mut(key).unwrap().sites;
            let id = sites[1].await_id;
            match fault {
                "none" => {}
                "wrong ID" => sites[1].await_id = sites[0].await_id,
                "sync" => {
                    let Res::Compute { op } = &mut project.resolutions[id as usize] else {
                        panic!("expected a checked await");
                    };
                    op.code = Code::AwaitSync;
                }
                "missing" | "replay" => {
                    let worker = project.functions.get_mut(key).unwrap();
                    let stmts = &mut worker.body.as_mut().unwrap().stmts;
                    let (src, dst) = if fault == "missing" { (3, 2) } else { (2, 3) };
                    let Stmt::Let { init: replacement, .. } = stmts[src].clone() else { unreachable!() };
                    let Stmt::Let { init, .. } = &mut stmts[dst] else { unreachable!() };
                    *init = replacement;
                    worker.statements = Default::default();
                }
                _ => unreachable!(),
            }
            let scheduler = Scheduler::new(1, Arc::default());
            let mut vm = Vm::new(crate::host::BufferHost::default());
            vm.attach_scheduler(scheduler.clone());
            vm.mark_worker(); // the harness, not run_function, drives the two target gates
            vm.load(Arc::new(project), false).unwrap();
            let output = vm.run_function(0, "output", vec![]).unwrap();
            let owner = Arc::new(Mutex::new(Shared::Int(17)));
            let new_task = |parent| create_task_state(None, parent, scheduler.identity());
            let (parent, flag) = new_task(None);
            let first = new_task(None).0;
            let last = new_task(None).0;
            let target = resume_target(&task_object(last), scheduler.identity(), 0, Span::default()).unwrap();
            vm.enter_task(Some(parent), flag);
            vm.run_function(0, "declare", vec![
                task_object(first), task_object(last), Value::Arc(owner.clone()), output.clone(),
            ]).unwrap();
            task_finish(parent);
            task_finish(first);
            let (send, recv) = mpsc::channel();
            scheduler.enqueue(Work::Probe(Box::new(move || send.send(()).unwrap())));
            recv.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(probe_resume(last).0, 1);
            assert_eq!(probe_scope(parent), (1, true, false));
            assert_eq!(Arc::strong_count(&owner), 3); // observer, capture and spill
            task_finish(last);
            scheduler.wait();
            let failed = fault != "none";
            assert_eq!(probe_resume(parent), (0, false, failed), "{fault}");
            assert_eq!(probe_scope(parent), (0, true, true));
            assert_eq!(probe_resume(last), (0, false, false));
            assert_eq!(Arc::strong_count(&target), 2); // registry and observer
            assert_eq!(Arc::strong_count(&owner), 1);
            assert_eq!(scheduler.resumable.load(Ordering::SeqCst), 0);
            assert_eq!(scheduler.workers.load(Ordering::SeqCst), 1);
            assert!(matches!(vm.run_function(0, "count", vec![output]).unwrap(),
                Value::Int(n) if n == i64::from(!failed)));
            assert!(matches!(vm.run_function(0, "ordinary", vec![task_object(last)]).unwrap(),
                Value::Bool(true)));
        }
    }

    // Inspect the actual queue while its sole worker is held, then put the
    // exact item back. No production observation hook or timing race.
    #[test]
    fn p01_resume_outcome_survives_registration_and_scope_drain() {
        use crate::builtins::{task_mark_failed, ResumeJoin, TaskOutcome};

        let source = r#"
            async fn worker(target: Task, expected: bool) {
                let ready = await target.Join();
                if (ready != expected) { Panic("wrong Join projection"); }
            }
            fn declare(target: Task, expected: bool) {
                Task.LaunchResumable(worker, target, expected);
            }
            fn main() {}
        "#;
        let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
        for result in [
            ResumeJoin::Terminal(TaskOutcome::Completed),
            ResumeJoin::Terminal(TaskOutcome::Cancelled),
            ResumeJoin::Terminal(TaskOutcome::Failed),
            ResumeJoin::Cycle,
        ] {
            for already_ready in [false, true] {
                let scheduler = Scheduler::new(1, Arc::default());
                let new_task = |parent| create_task_state(None, parent, scheduler.identity());
                let target = new_task(None).0;
                let cycle = result == ResumeJoin::Cycle;
                let (waiting, cancel) = new_task(cycle.then_some(target));
                let object = task_object(target);
                let slot = resume_target(&object, scheduler.identity(), 0, Span::default()).unwrap();
                let expected = matches!(result, ResumeJoin::Terminal(TaskOutcome::Completed));
                let captures = [
                    Some(SendValue::from_value(&object).unwrap()),
                    Some(SendValue::from_value(&crate::Value::Bool(expected)).unwrap()),
                    None,
                    None,
                ];
                let frame = scheduler.prepare_resume(
                    project.clone(), 0, "worker".into(), captures,
                    [Some(slot.clone()), None, None, None], waiting, cancel,
                ).unwrap();

                let (arrived, held) = mpsc::channel();
                let (release, resume) = mpsc::channel();
                scheduler.enqueue(Work::Probe(Box::new(move || {
                    arrived.send(()).unwrap();
                    resume.recv_timeout(TIMEOUT).unwrap();
                })));
                held.recv_timeout(TIMEOUT).unwrap();
                let publish = || {
                    if cycle {
                        // This ancestor must remain incomplete until the
                        // waiting child runs, even after its body returns.
                        task_finish(target);
                        assert_eq!(probe_scope(target), (1, true, false));
                        return;
                    }
                    let child = new_task(Some(target)).0;
                    task_finish(target);
                    assert_eq!(probe_scope(target), (1, true, false));
                    assert!(scheduler.rx.as_ref().unwrap().lock().unwrap().try_recv().is_err());
                    if !expected {
                        assert!(cancel_resume_probe(child));
                    }
                    if result == ResumeJoin::Terminal(TaskOutcome::Failed) {
                        task_mark_failed(child); // failure outranks cancellation
                    }
                    task_finish(child);
                    assert_eq!(probe_scope(target), (0, true, true));
                };
                if already_ready { publish(); }
                register_resume(slot, waiting, frame);
                if !already_ready {
                    assert_eq!(probe_resume(target).0, usize::from(!cycle));
                    publish();
                }
                let item = scheduler.rx.as_ref().unwrap().lock().unwrap().recv_timeout(TIMEOUT).unwrap();
                match &item {
                    Work::Resumed(_, ResumeDelivery::Ready(delivery)) => assert_eq!(*delivery, result),
                    _ => panic!("expected exactly one queued Join"),
                }
                assert_eq!(probe_resume(target).0, 0);
                assert_eq!(probe_scope(waiting), (0, false, false));
                assert!(scheduler.rx.as_ref().unwrap().lock().unwrap().try_recv().is_err());
                scheduler.enqueue(item);
                release.send(()).unwrap();
                scheduler.wait();
                assert_eq!(probe_resume(waiting), (0, false, false));
                assert_eq!(probe_scope(waiting), (0, true, true));
                assert_eq!(probe_scope(target), (0, true, true));
                assert_eq!(scheduler.workers.load(Ordering::SeqCst), 1);
                assert_eq!(scheduler.resumable.load(Ordering::SeqCst), 0);
            }
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    #[ignore = "ordinary Task fixture is run by the private harness with a process watchdog"]
    fn private_ordinary_task_lifecycle_vm_baseline() {
        fn snapshot(scheduler: &Scheduler) -> (usize, usize, usize) {
            let (running, terminal, _, _) = crate::builtins::probe_task_registry(scheduler.identity());
            (scheduler.state.pending.load(Ordering::SeqCst), running, terminal)
        }

        struct Observer {
            scheduler: Arc<Scheduler>,
            held: Vec<(usize, usize, usize)>,
            scope_links: Vec<(usize, usize)>,
            stdout: String,
            stderr: String,
        }

        impl crate::Host for Observer {
            fn print(&mut self, text: &str) {
                self.stdout.push_str(text);
                if text == "task-lifecycle-held\n" {
                    self.held.push(snapshot(&self.scheduler));
                } else if matches!(text, "task-scope-held\n" | "task-scope-leaf-finished\n") {
                    let (_, _, live, terminal) = crate::builtins::probe_task_registry(self.scheduler.identity());
                    self.scope_links.push((live, terminal));
                }
            }

            fn eprint(&mut self, text: &str) { self.stderr.push_str(text); }
            fn now_ms(&mut self) -> i64 { 0 } // this Wang program does not use time
        }

        let scheduler = Scheduler::new(1, Arc::default());
        let mut vm = Vm::new(Observer {
            scheduler: scheduler.clone(),
            held: Vec::new(),
            scope_links: Vec::new(),
            stdout: String::new(),
            stderr: String::new(),
        });
        vm.attach_scheduler(scheduler.clone());
        let name = "ordinary_task_lifecycle.wang";
        let source = include_str!("../tests/fixtures/OrdinaryTaskLifecycle.wang");
        let project = build_sources(name, &[(name.into(), source.into())]).unwrap();
        vm.load(project, false).unwrap();
        assert_eq!(vm.run().unwrap(), 0);
        let host = vm.host();
        assert_eq!(host.stdout, "task-lifecycle-held\ntask-lifecycle-return\n");
        assert!(host.stderr.is_empty(), "{}", host.stderr);
        assert_eq!(host.held, [(1, 1, 0)]);
        assert_eq!(snapshot(&scheduler), (0, 0, 129));

        // A live ancestor remains attached while a completed leaf alias is
        // already observable. Both samples are held by source-owned channels.
        let scoped = Scheduler::new(4, Arc::default());
        let mut vm = Vm::new(Observer {
            scheduler: scoped.clone(),
            held: Vec::new(),
            scope_links: Vec::new(),
            stdout: String::new(),
            stderr: String::new(),
        });
        vm.attach_scheduler(scoped.clone());
        let name = "ordinary_task_scope_edges.wang";
        let source = include_str!("../tests/fixtures/OrdinaryTaskScopeEdges.wang");
        let project = build_sources(name, &[(name.into(), source.into())]).unwrap();
        vm.load(project, false).unwrap();
        assert_eq!(vm.run().unwrap(), 0);
        let host = vm.host();
        assert_eq!(host.stdout, "task-scope-held\ntask-scope-leaf-finished\ntask-scope-return\n");
        assert_eq!(host.scope_links, [(2, 0), (1, 0)]);
        assert_eq!(scoped.state.pending.load(Ordering::SeqCst), 0);
        assert_eq!(crate::builtins::probe_task_registry(scoped.identity()), (0, 7, 0, 0));
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn local_deadline_single_worker_owns_start_pending_and_ready_cancellation() {
        let program = build_sources("main.wang", &[("main.wang".into(), r#"
            async fn worker(ms: int32, output: Channel<int64>, owner: Arc<int64>) {
                let d = Task.AfterMs(ms);
                let ready = await d.Join();
                if (ready) { output.TrySend(owner.Get()); }
            }
            fn declare(ms: int32, output: Channel<int64>, owner: Arc<int64>) {
                Task.LaunchResumable(worker, ms, output, owner);
            }
            fn output() -> Channel<int64> { return Channel.Create(1); }
            fn count(output: Channel<int64>) -> int64 { return output.Len(); }
            fn main() {}
        "#.into())]).unwrap();

        for phase in ["before-start", "pending", "ready"] {
            let scheduler = Scheduler::new(1, Arc::default());
            let mut vm = Vm::new(crate::host::BufferHost::default());
            vm.load(program.clone(), false).unwrap();
            let output = vm.run_function(0, "output", Vec::new()).unwrap();
            let owner = Arc::new(Mutex::new(Shared::Int(17)));
            let (parent, _) = create_task_state(None, None, scheduler.identity());
            let (waiter, cancel) = create_task_state(None, Some(parent), scheduler.identity());
            task_finish(parent);
            let delay = if phase == "ready" { 0 } else { 60000 };
            let captures = [
                Some(SendValue::Int(delay)), Some(SendValue::from_value(&output).unwrap()),
                Some(SendValue::Arc(owner.clone())), None,
            ];
            let mut frame = scheduler.prepare_resume(
                program.clone(), 0, "worker".into(), captures, std::array::from_fn(|_| None), waiter, cancel,
            ).unwrap();

            let (entered, held) = mpsc::channel();
            let (release, proceed) = mpsc::channel();
            let block_worker = move || {
                entered.send(()).unwrap();
                proceed.recv_timeout(TIMEOUT).unwrap();
            };
            match phase {
                "before-start" => {
                    scheduler.enqueue(Work::Probe(Box::new(block_worker)));
                    held.recv_timeout(TIMEOUT).unwrap();
                    frame.begin();
                    assert_eq!(probe_scope(waiter), (0, false, false));
                    assert_eq!(scheduler.state.pending.load(Ordering::SeqCst), 1);
                }
                "pending" => {
                    frame.begin();
                    scheduler.enqueue(Work::Probe(Box::new(block_worker)));
                    held.recv_timeout(TIMEOUT).unwrap();
                    assert_eq!(probe_scope(waiter), (1, false, false));
                    assert_eq!(scheduler.state.pending.load(Ordering::SeqCst), 2);
                }
                "ready" => {
                    let (prepared, start_computed) = mpsc::channel();
                    let (create_timer, start_released) = mpsc::channel();
                    frame.after_step = Some((0, prepared, start_released));
                    frame.begin();
                    start_computed.recv_timeout(TIMEOUT).unwrap();
                    assert_eq!(probe_scope(waiter), (0, false, false));
                    scheduler.enqueue(Work::Probe(Box::new(block_worker)));
                    create_timer.send(()).unwrap();
                    held.recv_timeout(TIMEOUT).unwrap();
                    // The timer publishes its handoff before releasing its
                    // ticket. The other worker gate still prevents delivery.
                    let stop = Instant::now() + TIMEOUT;
                    while scheduler.state.pending.load(Ordering::SeqCst) != 1 {
                        assert!(Instant::now() < stop, "deadline never reached ready");
                        std::thread::yield_now();
                    }
                    assert_eq!(probe_scope(waiter), (0, false, false));
                }
                _ => unreachable!(),
            }
            assert_eq!(scheduler.workers.load(Ordering::SeqCst), 1);
            assert_eq!(scheduler.resumable.load(Ordering::SeqCst), 1);
            assert!(cancel_resume_probe(parent));
            release.send(()).unwrap();
            let stop = Instant::now() + TIMEOUT;
            while scheduler.state.pending.load(Ordering::SeqCst) != 0 {
                assert!(Instant::now() < stop, "deadline/frame failed to drain");
                std::thread::yield_now();
            }
            assert_eq!(probe_resume(waiter), (0, true, false));
            assert_eq!(probe_resume(parent), (0, true, false));
            assert_eq!(scheduler.resumable.load(Ordering::SeqCst), 0);
            assert_eq!(Arc::strong_count(&owner), 1);
            let registered = if phase == "before-start" { 2 } else { 3 };
            assert_eq!(crate::builtins::probe_task_registry(scheduler.identity()), (0, registered, 0, 0));
            assert!(matches!(vm.run_function(0, "count", vec![output]).unwrap(), crate::value::Value::Int(0)));
        }
    }

    // The harness owns all three terminal events and never calls a blocking
    // Wang Join (which may grow the pool). A queued probe therefore proves that
    // the *one* existing worker got back to the queue while the frame was dormant.
    fn check_cancel_at(pc: usize, point: &str, inherited: bool) {
        let scheduler = Scheduler::new(1, Arc::default());
        let program = build_sources(
            "main.wang",
            &[(
                "main.wang".into(),
                r#"
            async fn worker(first: Task, second: Task, third: Task, owner: Arc<int>) {
                let a = await first.Join();
                let held1 = owner.Clone();
                let b = await second.Join();
                let held2 = owner.Clone();
                let c = await third.Join();
                let consumed = held1.Get() + held2.Get();
            }
            fn declare(first: Task, second: Task, third: Task, owner: Arc<int>) {
                Task.LaunchResumable(worker, first, second, third, owner);
            }
            fn main() {}
        "#
                .into(),
            )],
        )
        .unwrap();
        let ids: [i64; 3] =
            std::array::from_fn(|_| create_task_state(None, None, scheduler.identity()).0);
        let parent = inherited.then(|| create_task_state(None, None, scheduler.identity()).0);
        let (waiting, cancel) = create_task_state(None, parent, scheduler.identity());
        if let Some(parent) = parent {
            task_finish(parent);
            assert_eq!(probe_scope(parent), (1, true, false));
        }
        let cancel_handle = parent.unwrap_or(waiting);
        let owner = Arc::new(Mutex::new(Shared::Int(11)));
        let captures = std::array::from_fn(|i| {
            if i < ids.len() {
                Some(SendValue::from_value(&task_object(ids[i])).unwrap())
            } else {
                Some(SendValue::Arc(owner.clone()))
            }
        });
        let targets = std::array::from_fn(|i| {
            ids.get(i).map(|id| {
                resume_target(&task_object(*id), scheduler.identity(), 0, Span::default()).unwrap()
            })
        });
        let first = targets[0].as_ref().unwrap().clone();
        let mut frame = scheduler
            .prepare_resume(
                program,
                0,
                "worker".into(),
                captures,
                targets,
                waiting,
                cancel,
            )
            .unwrap();
        let (arrived, arrive) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let mut barrier = Some((arrived, released));
        if point == "after-delivery" {
            let (a, r) = barrier.take().unwrap();
            frame.after_step = Some((pc + 1, a, r));
        }
        register_resume(first, waiting, frame);

        let mut completed = [false; 3];
        for i in 0..pc {
            task_finish(ids[i]);
            completed[i] = true;
            let (sender, witness) = mpsc::channel();
            scheduler.enqueue(Work::Probe(Box::new(move || sender.send(()).unwrap())));
            witness.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(probe_resume(ids[i + 1]).0, 1);
        }
        assert_eq!(probe_resume(ids[pc]).0, 1);
        assert_eq!(Arc::strong_count(&owner), 2 + pc);
        assert_eq!(scheduler.state.pending.load(Ordering::SeqCst), 1);
        assert_eq!(scheduler.resumable.load(Ordering::SeqCst), 1);
        assert_eq!(scheduler.workers.load(Ordering::SeqCst), 1);

        match point {
            "dormant" => assert!(cancel_resume_probe(cancel_handle)),
            "complete" => {
                task_finish(ids[pc]);
                completed[pc] = true;
            }
            "ready" => {
                let (a, r) = barrier.take().unwrap();
                scheduler.enqueue(Work::Probe(Box::new(move || {
                    a.send(()).unwrap();
                    r.recv_timeout(TIMEOUT).unwrap();
                })));
                arrive.recv_timeout(TIMEOUT).unwrap();
                task_finish(ids[pc]);
                completed[pc] = true;
                assert_eq!(probe_resume(ids[pc]).0, 0);
                assert!(cancel_resume_probe(cancel_handle));
                release.send(()).unwrap();
            }
            "after-delivery" => {
                task_finish(ids[pc]);
                completed[pc] = true;
                arrive.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(Arc::strong_count(&owner), 2 + (pc + 1).min(2));
                if pc + 1 < ids.len() {
                    assert_eq!(probe_resume(ids[pc + 1]).0, 0);
                }
                assert!(cancel_resume_probe(cancel_handle));
                release.send(()).unwrap();
            }
            _ => panic!("unknown cancellation probe"),
        }
        let deadline = Instant::now() + TIMEOUT;
        while scheduler.state.pending.load(Ordering::SeqCst) != 0 {
            assert!(Instant::now() < deadline, "pending ticket failed to drain");
            std::thread::yield_now();
        }
        let cancelled = point != "complete";
        assert_eq!(probe_resume(waiting), (0, cancelled, false));
        if let Some(parent) = parent {
            assert_eq!(probe_scope(parent), (0, true, true));
            assert_eq!(probe_resume(parent), (0, cancelled, false));
        }
        assert_eq!(scheduler.workers.load(Ordering::SeqCst), 1);
        assert_eq!(scheduler.resumable.load(Ordering::SeqCst), 0);
        assert_eq!(Arc::strong_count(&owner), 1);
        for (i, id) in ids.into_iter().enumerate() {
            assert_eq!(probe_resume(id).0, 0);
            if !completed[i] {
                task_finish(id);
            }
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum BranchTest {
        Single,
        Sequence,
        Nested,
    }

    fn check_branch(take_true: bool, point: &str, shape: BranchTest) {
        let scheduler = Scheduler::new(1, Arc::default());
        let source = r#"
                fn must(value: bool) { if (!value) { Panic("invalid branch delivery"); } }
                async fn worker(first: Task, left: Task, right: Task, owner: Arc<int>) {
                    let a = await first.Join();
                    let held = owner.Clone();
                    if (a) {
                        let left_ready = await left.Join();
                        let local = held.Clone();
                        must(left_ready);
                        must(local.Get() == 11);
                    } else {
                        let right_ready = await right.Join();
                        let local = held.Clone();
                        must(right_ready);
                        must(local.Get() == 11);
                    }
                    let final_result = await first.Join();
                    must(final_result == a);
                    must(held.Get() == 11);
                }
                fn declare(first: Task, left: Task, right: Task, owner: Arc<int>) {
                    Task.LaunchResumable(worker, first, left, right, owner);
                }
                fn main() {}
        "#;
        let source = if shape == BranchTest::Sequence {
            source.replace(
                "let final_result =",
                r#"
                let joined = await first.Join();
                let through = owner.Clone();
                if (!joined) {
                    let chosen = await left.Join();
                    let local = through.Clone();
                    must(chosen && local.Get() == 11);
                } else {
                    let chosen = await right.Join();
                    let local = through.Clone();
                    must(chosen && local.Get() == 11);
                }
                let final_result =
            "#,
            )
        } else if shape == BranchTest::Nested {
            source.replace(
                "let left_ready = await left.Join();",
                r#"
                    let left_ready = await left.Join();
                    let across_inner = 23;
                    if (left_ready) {
                        let inner = await right.Join();
                        let nested_owned = held.Clone();
                        must(inner && across_inner == 23 && nested_owned.Get() == 11);
                    } else {
                        let inner = await first.Join();
                        Panic("wrong nested arm");
                    }
                    let nested_join = await first.Join();
                    must(nested_join && across_inner == 23);
                "#,
            )
        } else {
            source.into()
        };
        let program = build_sources("main.wang", &[("main.wang".into(), source)]).unwrap();
        let ids: [i64; 3] =
            std::array::from_fn(|_| create_task_state(None, None, scheduler.identity()).0);
        let parent = create_task_state(None, None, scheduler.identity()).0;
        let (waiting, cancel) = create_task_state(None, Some(parent), scheduler.identity());
        task_finish(parent);
        let owner = Arc::new(Mutex::new(Shared::Int(11)));
        let captures = std::array::from_fn(|i| {
            Some(if let Some(id) = ids.get(i) {
                SendValue::from_value(&task_object(*id)).unwrap()
            } else {
                SendValue::Arc(owner.clone())
            })
        });
        let targets = std::array::from_fn(|i| {
            ids.get(i).map(|id| {
                resume_target(&task_object(*id), scheduler.identity(), 0, Span::default()).unwrap()
            })
        });
        let first = targets[0].as_ref().unwrap().clone();
        let mut frame = scheduler
            .prepare_resume(
                program,
                0,
                "worker".into(),
                captures,
                targets,
                waiting,
                cancel,
            )
            .unwrap();
        let selected = if take_true { 1 } else { 2 };
        let other = if take_true { 2 } else { 1 };
        let (arrive_send, arrive) = mpsc::channel();
        let (release, released) = mpsc::channel();
        if point == "after-arm" {
            let pc = match shape {
                BranchTest::Single => selected + 1,
                BranchTest::Sequence => other + 4,
                BranchTest::Nested => 3,
            };
            frame.after_step = Some((pc, arrive_send, released));
        }
        register_resume(first, waiting, frame);
        if !take_true {
            assert!(cancel_resume_probe(ids[0]));
        }
        task_finish(ids[0]);

        let (sender, witness) = mpsc::channel();
        scheduler.enqueue(Work::Probe(Box::new(move || sender.send(()).unwrap())));
        witness.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(probe_resume(ids[selected]).0, 1);
        assert_eq!(probe_resume(ids[other]).0, 0);
        assert_eq!(probe_scope(parent), (1, true, false));
        assert_eq!(scheduler.workers.load(Ordering::SeqCst), 1);
        assert_eq!(scheduler.state.pending.load(Ordering::SeqCst), 1);
        assert_eq!(Arc::strong_count(&owner), 3);
        let (current, owned) = if shape != BranchTest::Single {
            task_finish(ids[selected]);
            // First witness follows the completed arm. The next witness also
            // follows the already-ready convergence and its new subscription.
            for _ in 0..2 {
                let (sender, witness) = mpsc::channel();
                scheduler.enqueue(Work::Probe(Box::new(move || sender.send(()).unwrap())));
                witness.recv_timeout(TIMEOUT).unwrap();
            }
            assert_eq!(probe_resume(ids[selected]).0, 0);
            assert_eq!(probe_resume(ids[other]).0, 1);
            assert_eq!(probe_scope(parent), (1, true, false));
            assert_eq!(scheduler.workers.load(Ordering::SeqCst), 1);
            assert_eq!(scheduler.state.pending.load(Ordering::SeqCst), 1);
            let owned = if shape == BranchTest::Sequence { 4 } else { 3 };
            assert_eq!(Arc::strong_count(&owner), owned);
            (other, owned)
        } else {
            (selected, 3)
        };
        match point {
            "dormant" => assert!(cancel_resume_probe(parent)),
            "complete" => task_finish(ids[current]),
            "after-arm" => {
                task_finish(ids[current]);
                arrive.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(
                    Arc::strong_count(&owner),
                    owned,
                    "arm local must drop before convergence"
                );
                assert!(cancel_resume_probe(parent));
                release.send(()).unwrap();
            }
            _ => panic!("unknown branch checkpoint"),
        }

        let deadline = Instant::now() + TIMEOUT;
        while scheduler.state.pending.load(Ordering::SeqCst) != 0 {
            assert!(Instant::now() < deadline, "branch ticket failed to drain");
            std::thread::yield_now();
        }
        let cancelled = point != "complete";
        assert_eq!(probe_resume(waiting), (0, cancelled, false));
        assert_eq!(probe_resume(parent), (0, cancelled, false));
        assert_eq!(probe_scope(parent), (0, true, true));
        assert_eq!(scheduler.workers.load(Ordering::SeqCst), 1);
        assert_eq!(scheduler.resumable.load(Ordering::SeqCst), 0);
        assert_eq!(Arc::strong_count(&owner), 1);
        assert_eq!(probe_resume(ids[selected]).0, 0);
        assert_eq!(probe_resume(ids[other]).0, 0);
        if point == "dormant" {
            task_finish(ids[current]);
        }
        if shape == BranchTest::Single {
            task_finish(ids[other]);
        }
    }

    #[test]
    fn single_worker_conditionally_rearms_without_leaking_arm_locals_or_scope() {
        for take_true in [true, false] {
            for point in ["dormant", "after-arm", "complete"] {
                check_branch(take_true, point, BranchTest::Single);
                check_branch(take_true, point, BranchTest::Sequence);
            }
        }
    }

    #[test]
    fn counted_iteration_uses_one_repeat_pc_and_cancels_without_a_worker_lease() {
        for point in ["dormant", "before-rearm", "before-guarded-exit"] {
            let scheduler = Scheduler::new(1, Arc::default());
            let before_dispatch = point != "dormant";
            let guarded = point == "before-guarded-exit";
            let source = r#"
                fn must(value: bool) { if (!value) { Panic("invalid counted delivery"); } }
                async fn worker(first: Task, step: Task, exit: Task, owner: Arc<int>) {
                    let a = await first.Join();
                    let held = owner.Clone();
                    var sum = 0;
                    for i in 0..8 {
                        let ready = await step.Join();
                        let local = held.Clone();
                        sum += local.Get();
                        must(ready && i >= 0 && local.Get() == 11 && sum >= 11);
                    }
                    let done = await exit.Join();
                    Panic("cancelled counted task reached exit");
                }
                fn declare(first: Task, step: Task, exit: Task, owner: Arc<int>) {
                    Task.LaunchResumable(worker, first, step, exit, owner);
                }
                fn main() {}
            "#;
            let source = if guarded {
                source.replace(
                    "must(ready && i >= 0 && local.Get() == 11 && sum >= 11);",
                    "must(ready && i >= 0 && local.Get() == 11 && sum >= 11); if (i == 0) { break; }",
                )
            } else {
                source.into()
            };
            let program = build_sources("main.wang", &[("main.wang".into(), source)]).unwrap();
            let plan = program.continuation("m0::worker").unwrap();
            assert_eq!(plan.sites.len(), 3, "do not unroll the continuation");
            let site = &plan.sites[1];
            let counter = plan.counted_loop.as_ref().unwrap();
            assert_eq!(counter.trips, 8);
            assert_eq!(counter.break_at.is_some(), guarded);
            assert!(
                matches!(site.edge, crate::ir::ResumeEdge::Repeat { again, exit }
                if again == site.pc && exit == plan.sites[2].pc)
            );
            assert_ne!(site.incoming_mask & (1 << counter.slot), 0);
            assert_eq!(site.outgoing_mask & (1 << counter.slot), 0);
            let accumulator = plan.spills.iter().position(|spill| spill.mutable).unwrap();
            assert_eq!(site.writeback_mask, 1 << accumulator);
            assert_ne!(
                site.incoming_mask & site.outgoing_mask & (1 << accumulator),
                0
            );

            let ids: [i64; 3] =
                std::array::from_fn(|_| create_task_state(None, None, scheduler.identity()).0);
            let parent = create_task_state(None, None, scheduler.identity()).0;
            let (waiting, cancel) = create_task_state(None, Some(parent), scheduler.identity());
            task_finish(parent);
            let owner = Arc::new(Mutex::new(Shared::Int(11)));
            let captures = std::array::from_fn(|i| {
                Some(match ids.get(i) {
                    Some(id) => SendValue::from_value(&task_object(*id)).unwrap(),
                    None => SendValue::Arc(owner.clone()),
                })
            });
            let targets = std::array::from_fn(|i| {
                ids.get(i).map(|id| {
                    resume_target(&task_object(*id), scheduler.identity(), 0, Span::default())
                        .unwrap()
                })
            });
            let first = targets[0].as_ref().unwrap().clone();
            let mut frame = scheduler
                .prepare_resume(
                    program,
                    0,
                    "worker".into(),
                    captures,
                    targets,
                    waiting,
                    cancel,
                )
                .unwrap();
            let (arrived, arrive) = mpsc::channel();
            let (release, released) = mpsc::channel();
            if before_dispatch {
                frame.after_step = Some((2, arrived, released));
            }
            register_resume(first, waiting, frame);
            task_finish(ids[0]);
            let (sender, witness) = mpsc::channel();
            scheduler.enqueue(Work::Probe(Box::new(move || sender.send(()).unwrap())));
            witness.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(probe_resume(ids[1]).0, 1);
            assert_eq!(probe_scope(parent), (1, true, false));
            assert_eq!(scheduler.state.pending.load(Ordering::SeqCst), 1);
            assert_eq!(Arc::strong_count(&owner), 3);
            if before_dispatch {
                task_finish(ids[1]);
                arrive.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(
                    Arc::strong_count(&owner),
                    3,
                    "iteration local must be clean before rearm"
                );
            }
            assert!(cancel_resume_probe(parent));
            if before_dispatch {
                release.send(()).unwrap();
            }

            let deadline = Instant::now() + TIMEOUT;
            while scheduler.state.pending.load(Ordering::SeqCst) != 0 {
                assert!(Instant::now() < deadline, "counted ticket failed to drain");
                std::thread::yield_now();
            }
            assert_eq!(probe_resume(waiting), (0, true, false));
            assert_eq!(probe_resume(parent), (0, true, false));
            assert_eq!(probe_resume(ids[1]).0, 0);
            assert_eq!(probe_resume(ids[2]).0, 0);
            assert_eq!(scheduler.resumable.load(Ordering::SeqCst), 0);
            assert_eq!(scheduler.workers.load(Ordering::SeqCst), 1);
            assert_eq!(Arc::strong_count(&owner), 1);
            if !before_dispatch {
                task_finish(ids[1]);
            }
            task_finish(ids[2]);
        }
    }


    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn private_deadlines_feed_the_vm_task_scope_and_resume_queue() {
        let scheduler = Scheduler::new(1, Arc::default());
        let project = build_sources(
            "main.wang",
            &[(
                "main.wang".into(),
                r#"
            async fn worker(due: Task) {
                let ready = await due.Join();
                if (ready) { Panic("an inherited-cancelled timer delivered success"); }
            }
            fn declare(due: Task) { Task.LaunchResumable(worker, due); }
            fn main() {}
        "#
                .into(),
            )],
        )
        .unwrap();
        let owner = create_task_state(None, None, scheduler.identity()).0;
        let long = scheduler.schedule_deadline(Some(owner), Instant::now() + Duration::from_secs(60), None);
        let (waiter, cancel) = create_task_state(None, None, scheduler.identity());
        let value = task_object(long);
        let awaited = resume_target(&value, scheduler.identity(), 0, Span::default()).unwrap();
        let captures = [Some(SendValue::from_value(&value).unwrap()), None, None, None];
        let targets = [Some(awaited.clone()), None, None, None];
        let frame = scheduler.prepare_resume(project, 0, "worker".into(), captures, targets, waiter, cancel).unwrap();
        register_resume(awaited, waiter, frame);
        task_finish(owner);
        assert_eq!(probe_scope(owner), (1, true, false));
        assert_eq!(probe_resume(long), (1, false, false));
        assert_eq!(scheduler.state.pending.load(Ordering::SeqCst), 2);

        let earlier = scheduler.schedule_deadline(None, Instant::now(), None);
        let limit = Instant::now() + TIMEOUT;
        while !probe_scope(earlier).2 {
            assert!(Instant::now() < limit, "earlier deadline did not preempt the far-future head");
            std::thread::yield_now();
        }
        assert_eq!(probe_resume(earlier), (0, false, false));
        let due = Instant::now() + Duration::from_millis(40);
        let later = scheduler.schedule_deadline(None, due, None);
        while !probe_scope(later).2 {
            assert!(Instant::now() < limit, "a short positive timer never matured");
            std::thread::yield_now();
        }
        assert!(Instant::now() >= due);
        assert_eq!(probe_resume(later), (0, false, false));
        assert!(!probe_scope(long).2, "short timer drained an unrelated deadline");
        assert!(cancel_resume_probe(owner));
        let limit = Instant::now() + TIMEOUT;
        while !probe_scope(waiter).2 {
            assert!(Instant::now() < limit, "cancelled timer did not publish and wake the VM");
            std::thread::yield_now();
        }
        scheduler.wait();
        assert_eq!(probe_resume(long), (0, true, false));
        assert_eq!(probe_resume(owner), (0, true, false));
        assert_eq!(probe_resume(waiter), (0, false, false));
        assert_eq!(scheduler.resumable.load(Ordering::SeqCst), 0);
        assert_eq!(scheduler.workers.load(Ordering::SeqCst), 1);
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn rejected_deadline_task_never_admits_timer_ticket_or_creates_reactor() {
        let scheduler = Scheduler::new(1, Arc::default());
        let parent = create_task_state(None, None, scheduler.identity()).0;
        let failed = scheduler.reject_deadline(Some(parent), crate::ir::DeadlineFailure::OutOfRange, None);
        assert!(scheduler.timers.get().is_none());
        assert_eq!(scheduler.state.pending.load(Ordering::SeqCst), 0);
        assert_eq!(probe_resume(failed), (0, false, true));
        assert_eq!(probe_scope(parent), (0, false, false));
        task_finish(parent);
        assert_eq!(probe_resume(parent), (0, false, true));
        scheduler.wait();
    }

    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn private_local_io_completes_and_cancels_real_held_tasks_without_a_worker_lease() {
        use crate::local_io::ReadCompletion;
        let scheduler = Scheduler::new(1, Arc::default());
        let owner = create_task_state(None, None, scheduler.identity()).0;
        let source = r#"
            async fn worker(target: Task, expected: bool) {
                let ready = await target.Join();
                if (ready != expected) { Panic("unexpected private I/O Task terminal"); }
            }
            fn declare(target: Task, expected: bool) {
                Task.LaunchResumable(worker, target, expected);
            }
            fn main() {}
        "#;
        // The checked slice permits plain Bool/Task captures, not an OS handle.
        let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
        let (write, read) = mpsc::channel();
        let mut parked = Vec::new();
        for _ in 0..31 {
            parked.push(scheduler.private_local_read(Some(owner), write.clone()).unwrap());
        }
        let success = scheduler.private_local_read(None, write).unwrap();
        let (refused, refusal) = mpsc::channel();
        assert_eq!(scheduler.private_local_read(Some(owner), refused), Err(56));
        assert!(matches!(refusal.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
        assert_eq!(probe_scope(owner), (31, false, false));
        let wait_for = |target: i64, expected: bool| {
            let (id, cancel) = create_task_state(None, None, scheduler.identity());
            let object = task_object(target);
            let slot = resume_target(&object, scheduler.identity(), 0, Span::default()).unwrap();
            let captures = [Some(SendValue::from_value(&object).unwrap()),
                Some(SendValue::from_value(&crate::Value::Bool(expected)).unwrap()), None, None];
            let targets = [Some(slot.clone()), None, None, None];
            let frame = scheduler.prepare_resume(project.clone(), 0, "worker".into(),
                captures, targets, id, cancel).unwrap();
            register_resume(slot, id, frame);
            id
        };
        let succeeded = wait_for(success.0, true);
        let cancelled = wait_for(parked[0].0, false);
        let service = scheduler.private_local_io_service();
        let before_submission_timeout = Instant::now() + TIMEOUT;
        while !parked.iter().chain(std::iter::once(&success))
            .all(|(_, key)| service.test_kernel_read_pending(*key))
        {
            assert!(Instant::now() < before_submission_timeout, "read never reached the kernel");
            std::thread::yield_now();
        }
        assert_eq!(scheduler.state.pending.load(Ordering::SeqCst), 34);
        assert_eq!(probe_scope(owner), (31, false, false));
        assert_eq!(probe_resume(success.0).0, 1);
        assert_eq!(probe_resume(parked[0].0).0, 1);
        let (barrier, observed) = mpsc::channel();
        scheduler.enqueue(Work::Probe(Box::new(move || barrier.send(()).unwrap())));
        observed.recv_timeout(TIMEOUT).unwrap(); // the sole Wang worker was free
        assert_eq!(scheduler.workers.load(Ordering::SeqCst), 1);

        assert!(scheduler.private_local_io_service().offer(success.1, 73));
        assert!(!scheduler.private_local_io_service().offer(success.1, 74));
        assert_eq!(read.recv_timeout(TIMEOUT).unwrap(), (ReadCompletion::Byte(73), Some(73)));
        task_finish(owner);
        assert!(cancel_resume_probe(owner));
        for _ in 0..31 {
            assert_eq!(read.recv_timeout(TIMEOUT).unwrap(), (ReadCompletion::Aborted, None));
        }
        let until = Instant::now() + TIMEOUT;
        while scheduler.state.pending.load(Ordering::SeqCst) != 0 {
            assert!(Instant::now() < until, "local I/O Task drain failed");
            std::thread::yield_now();
        }
        scheduler.wait();
        assert_eq!(probe_resume(owner), (0, true, false));
        assert_eq!(probe_resume(succeeded), (0, false, false));
        assert_eq!(probe_resume(cancelled), (0, false, false));
        for (task, _) in parked { assert_eq!(probe_resume(task), (0, true, false)); }
        assert_eq!(scheduler.resumable.load(Ordering::SeqCst), 0);

        // Restart the idle monitor and stop it after its real successful
        // packet but before Task publication. Cancellation still wins.
        let (write, read) = mpsc::channel();
        let (id, key) = scheduler.private_local_read(None, write).unwrap();
        let service = scheduler.private_local_io_service();
        let (arrived, allow) = service.test_hold_acknowledged();
        assert!(service.offer(key, 0));
        arrived.recv_timeout(TIMEOUT).unwrap();
        assert!(!probe_scope(id).2);
        assert!(cancel_resume_probe(id));
        allow.send(()).unwrap();
        assert_eq!(read.recv_timeout(TIMEOUT).unwrap(), (ReadCompletion::Byte(0), None));
        scheduler.wait();
        assert_eq!(probe_resume(id), (0, true, false));

        // An unsolicited real ERROR_OPERATION_ABORTED is I/O failure, not Task cancellation.
        let (write, read) = mpsc::channel();
        let (id, key) = scheduler.private_local_read(None, write).unwrap();
        let until = Instant::now() + TIMEOUT;
        while !service.test_kernel_read_pending(key) {
            assert!(Instant::now() < until, "unsolicited abort never reached the kernel");
            std::thread::yield_now();
        }
        assert!(service.test_abort_kernel_only(key));
        assert_eq!(read.recv_timeout(TIMEOUT).unwrap(), (ReadCompletion::Failed(995), None));
        scheduler.wait();
        assert_eq!(probe_resume(id), (0, false, true));

        // The earlier deadline must preempt another genuinely parked read.
        let (hold, held) = mpsc::channel();
        let (long, long_key) = scheduler.private_local_read(None, hold).unwrap();
        let before = service.receipts();
        let (write, read) = mpsc::channel();
        let (id, key) = scheduler.private_local_read_until(None, write, Duration::from_millis(100)).unwrap();
        assert_eq!(read.recv_timeout(TIMEOUT).unwrap(), (ReadCompletion::TimedOut, None));
        assert!(!service.offer(key, 0));
        assert_eq!(probe_resume(id), (0, false, true));
        assert_eq!(service.receipts().read, before.read + 1);
        assert_eq!(service.receipts().write, before.write);
        assert!(service.test_kernel_read_pending(long_key));
        assert!(cancel_resume_probe(long));
        assert_eq!(held.recv_timeout(TIMEOUT).unwrap(), (ReadCompletion::Aborted, None));
        scheduler.wait();

        // Lose the actual dequeue route with one kernel read and one kernel
        // write owned under the gate. Both MUST use independent event acks.
        let before = service.receipts();
        let (write, read) = mpsc::channel();
        let (id, key) = scheduler.private_local_read(None, write).unwrap();
        assert!(service.test_offer_then_lose_port(key, 91));
        assert_eq!(read.recv_timeout(TIMEOUT).unwrap(), (ReadCompletion::Unavailable, None));
        scheduler.wait();
        assert_eq!(probe_resume(id), (0, false, true));
        assert_eq!(service.receipts().read, before.read + 1);
        assert_eq!(service.receipts().write, before.write + 1);
        assert_eq!(service.receipts().recovered, before.recovered + 2);

        let (write, read) = mpsc::channel();
        let (id, key) = scheduler.private_local_read(None, write).unwrap();
        assert!(service.offer(key, 0));
        assert_eq!(read.recv_timeout(TIMEOUT).unwrap(), (ReadCompletion::Byte(0), Some(0)));
        scheduler.wait();
        assert_eq!(probe_resume(id), (0, false, false));
    }

    #[test]
    fn alternating_repeat_parks_on_only_one_target_under_inherited_cancel() {
        check_counted_selection("i % 2 == 0", [1, 2, 1, 2], 0xaa & 15, 0);
    }

    #[test]
    fn finite_repeat_schedule_authenticates_one_dormant_target_under_inherited_cancel() {
        check_counted_selection("!(i < 2) && i <= 3", [2, 2, 1, 1], 3, 3);
    }

    fn check_counted_selection(predicate: &str, selected: [usize; 4], mask: u8, descriptor: i64) {
        let scheduler = Scheduler::new(1, Arc::default());
        let project = build_sources(
            "main.wang",
            &[(
                "main.wang".into(),
                r#"
            async fn worker(first: Task, left: Task, right: Task, last: Task) {
                let start = await first.Join();
                for i in 0..4 {
                    let ready = await Task.Join(match (SCHEDULE_PREDICATE) {
                        true => left,
                        false => right,
                    });
                }
                let exit = await last.Join();
                Panic("cancelled alternating frame reached convergence");
            }
            fn declare(first: Task, left: Task, right: Task, last: Task) {
                Task.LaunchResumable(worker, first, left, right, last);
            }
            fn main() {}
        "#
                .replace("SCHEDULE_PREDICATE", predicate),
            )],
        )
        .unwrap();
        let plan = project.continuation("m0::worker").unwrap();
        assert_eq!(
            plan.sites.len(),
            3,
            "two handles must not duplicate the loop PC"
        );
        let repeat = &plan.sites[1];
        assert_eq!(repeat.alternate_task.unwrap().iterations, mask, "{plan:?}");
        assert_eq!(plan.packed_targets() >> 30, descriptor);
        assert_eq!(plan.select_task_slot(repeat.pc, -1), None);
        assert_eq!(plan.select_task_slot(repeat.pc, 4), None);
        for (i, expected) in selected.iter().enumerate() {
            assert_eq!(plan.select_task_slot(repeat.pc, 3 - i as i64), Some(*expected));
        }

        let task_ids: [i64; 4] =
            std::array::from_fn(|_| create_task_state(None, None, scheduler.identity()).0);
        let parent = create_task_state(None, None, scheduler.identity()).0;
        let (waiting, cancel) = create_task_state(None, Some(parent), scheduler.identity());
        task_finish(parent);
        let captures = task_ids.map(|id| Some(SendValue::from_value(&task_object(id)).unwrap()));
        let targets = task_ids.map(|id| {
            Some(resume_target(&task_object(id), scheduler.identity(), 0, Span::default()).unwrap())
        });
        let first = targets[0].as_ref().unwrap().clone();
        let frame = scheduler
            .prepare_resume(
                project,
                0,
                "worker".into(),
                captures,
                targets,
                waiting,
                cancel,
            )
            .unwrap();
        register_resume(first, waiting, frame);

        let snapshot = |terminal, active, inactive, ready_steps| {
            task_finish(terminal);
            // Each repeated ready epoch may queue the next Work behind the
            // barrier. Take one barrier for each such epoch, never a sleep.
            for _ in 0..ready_steps {
                let (sender, witness) = mpsc::channel();
                scheduler.enqueue(Work::Probe(Box::new(move || sender.send(()).unwrap())));
                witness.recv_timeout(TIMEOUT).unwrap();
            }
            assert_eq!(probe_resume(active).0, 1);
            assert_eq!(probe_resume(inactive).0, 0);
            assert_eq!(scheduler.workers.load(Ordering::SeqCst), 1);
            assert_eq!(scheduler.state.pending.load(Ordering::SeqCst), 1);
            assert_eq!(probe_scope(parent), (1, true, false));
        };
        let first = selected[0];
        let other = 3 - first;
        let ready_steps = selected.into_iter().take_while(|slot| *slot == first).count();
        snapshot(task_ids[0], task_ids[first], task_ids[other], 1);
        snapshot(task_ids[first], task_ids[other], task_ids[first], ready_steps);
        assert!(cancel_resume_probe(parent));
        let deadline = Instant::now() + TIMEOUT;
        while scheduler.state.pending.load(Ordering::SeqCst) != 0 {
            assert!(
                Instant::now() < deadline,
                "alternating ticket failed to drain"
            );
            std::thread::yield_now();
        }
        assert_eq!(probe_resume(waiting), (0, true, false));
        assert_eq!(probe_resume(parent), (0, true, false));
        assert_eq!(probe_resume(task_ids[other]), (0, false, false));
        assert_eq!(probe_resume(task_ids[3]), (0, false, false));
        assert_eq!(scheduler.resumable.load(Ordering::SeqCst), 0);
        task_finish(task_ids[other]);
        task_finish(task_ids[3]);
    }

    #[test]
    fn nested_inner_arm_is_cancellable_with_one_worker_and_one_ticket() {
        for point in ["dormant", "after-arm", "complete"] {
            check_branch(true, point, BranchTest::Nested);
        }
    }

    #[test]
    fn finished_parent_body_waits_for_a_resumable_child_without_occupying_worker() {
        check_cancel_at(2, "complete", true);
    }

    #[test]
    fn one_worker_can_serve_independent_work_and_cancel_around_each_epoch() {
        for pc in 0..3 {
            for point in ["dormant", "ready", "after-delivery"] {
                check_cancel_at(pc, point, false);
                check_cancel_at(pc, point, true);
            }
        }
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn typed_queue_rejection_retires_without_an_observer() {
    use ordinary_ownership::{Event, Ledger};
    let pool = OwnedScheduler::new(1, Arc::default());
    let queue = pool.0.clone();
    assert!(pool.finish().is_some());
    let program = crate::driver::build_sources("main.wang",
        &[("main.wang".into(), "fn main() {}".into())]).unwrap();
    let (ledger, owner) = Ledger::test_entry();
    let root = crate::builtins::typed_result::RootThread::capture().unwrap();
    assert!(queue.submit_typed(program, 0, "unused".into(), crate::ir::TypedTaskCapture::Int32(0), root, owner.reserve().unwrap()).is_none());
    assert_eq!(queue.state.pending.load(Ordering::SeqCst), 0);
    let (reserved, active, events) = ledger.snapshot();
    assert_eq!((reserved, active), (0, 0));
    assert_eq!(events.iter().filter(|e| matches!(e, Event::Rejected(_))).count(), 1);
    assert_eq!(events.iter().filter(|e| matches!(e, Event::Retired(_))).count(), 1);
}
