use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::host::Host;
use crate::interp::{RuntimeError, SendValue, Vm};
use crate::ir::{canonical_f32_bits, AssertionFailure, SignedDecimal, SimdElement, SimdMemory, SimdOp};
#[cfg(not(target_arch = "wasm32"))]
use crate::ir::{AtomicAccess, OrderedAtomicOp};
use crate::logging::{self, Appender, Format, Level};
use crate::source::Span;
use crate::types::InlineVariant;
use crate::value::{values_equal, ArenaRefInner, CancellationToken, Float32x4, FnValue, Int32x4, LocalRcOption, MemView, Obj, Value};
use base64::Engine as _;
use flate2::write::{GzDecoder, GzEncoder, ZlibDecoder, ZlibEncoder};
use flate2::Compression;
use hmac::{Hmac, Mac};
use serde_json::{Map as JsonMap, Value as JsonValue};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};

type R<T> = Result<T, RuntimeError>;

#[cfg(test)]
mod cancellation_token_tests;

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) mod ordinary_receive;
#[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[doc(hidden)]
pub mod managed_task;
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) mod ordinary_observer;
#[cfg(windows)]
mod windows_file_lock;
#[cfg(not(target_arch = "wasm32"))]
mod limited_file_read;

// The numeric lane contract is shared with packed binary32 storage.
// Raw byte operations remain the way to preserve an arbitrary NaN payload.
pub(crate) fn numeric_f32_bits(value: f64) -> u32 {
    if value.is_nan() { 0x7fc0_0000 } else { (value as f32).to_bits() }
}

pub(crate) fn numeric_f32_value(bits: u32) -> f64 {
    let bits = if (bits & 0x7fff_ffff) > 0x7f80_0000 { 0x7fc0_0000 } else { bits };
    f32::from_bits(bits) as f64
}

fn err(module: usize, span: Span, message: impl Into<String>) -> RuntimeError {
    RuntimeError::new(module, span, message)
}

fn declaration<'a, H: Host>(
    vm: &'a Vm<H>, target: &str, module: usize, span: Span,
) -> R<crate::reflection::class_target::Declaration<'a>> {
    let Some(p) = vm.project() else { return Ok(Default::default()) };
    p.reflection.declaration(target).map_err(|message| err(module, span, message))
}

/// Reflection may only address declarations admitted into the checked project.
/// A builtin namespace name reaches the policy boundary, not a struct lookup,
/// so it is denied with the module-policy code rather than a type error.
fn reflect_policy_guard(target: &str, module: usize, span: Span) -> R<()> {
    let root = target.split('.').next().unwrap_or(target);
    if crate::checker::is_builtin_namespace(root) {
        return Err(err(
            module,
            span,
            format!("reflection cannot address builtin module `{root}`"),
        )
        .with_code("E_MODULE_DENIED"));
    }
    Ok(())
}

fn field_target<'a, H: Host>(
    vm: &'a Vm<H>, target: &str, module: usize, span: Span,
) -> R<crate::reflection::field_target::Fields<'a>> {
    let Some(p) = vm.project() else { return Ok(Default::default()) };
    p.reflection.field_target(target).map_err(|message| err(module, span, message))
}

fn signed_decimal(width: SignedDecimal, text: &str, module: usize, span: Span) -> R<Value> {
    width.parse(text).map(Value::Int)
        .map_err(|_| err(module, span, format!("cannot parse `{text}` as {}", width.error_type())))
}

/// Shared channel state. Payloads are converted to `SendValue` so a channel can
/// carry values between scheduler workers without sharing `Rc` heaps.
struct ChannelState {
    queue: VecDeque<SendValue>,
    capacity: usize,
    closed: bool,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    receive_listener: Option<ordinary_receive::Listener>,
}

struct ChannelSlot {
    state: Mutex<ChannelState>,
    ready: Condvar,
}

fn channel_table() -> &'static Mutex<HashMap<i64, Arc<ChannelSlot>>> {
    static TABLE: OnceLock<Mutex<HashMap<i64, Arc<ChannelSlot>>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn channel_waker() -> &'static (Mutex<u64>, Condvar) {
    static WAKE: OnceLock<(Mutex<u64>, Condvar)> = OnceLock::new();
    WAKE.get_or_init(|| (Mutex::new(0), Condvar::new()))
}

fn next_channel_id() -> i64 {
    static NEXT: AtomicI64 = AtomicI64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn channel_slot(id: i64) -> Option<Arc<ChannelSlot>> {
    channel_table()
        .lock()
        .expect("channel table poisoned")
        .get(&id)
        .cloned()
}

fn handle_id(value: &Value, expected: &str) -> Option<i64> {
    let Value::Obj(object) = value else {
        return None;
    };
    let object = object.borrow();
    if object.name != expected {
        return None;
    }
    object.fields.iter().find_map(|(name, value)| {
        if name != "id" {
            return None;
        }
        match value {
            Value::Int(id) => Some(*id),
            _ => None,
        }
    })
}

fn channel_object(id: i64, capacity: i64) -> Value {
    Value::obj(Obj {
        key: Obj::CHANNEL_KEY.to_string(),
        name: Obj::CHANNEL_KEY.to_string(),
        fields: vec![
            ("id".to_string(), Value::Int(id)),
            ("capacity".to_string(), Value::Int(capacity)),
        ],
    })
}

fn wake_channel_waiters() {
    let (lock, cv) = channel_waker();
    let mut version = lock.lock().expect("channel waker poisoned");
    *version = version.wrapping_add(1);
    cv.notify_all();
}

fn channel_version() -> u64 {
    *channel_waker().0.lock().expect("channel waker poisoned")
}

#[cfg(test)]
static CHANNEL_PAIR_PARKED: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

fn wait_channel_change(observed: u64, scoped_poll: bool) {
    let (lock, cv) = channel_waker();
    let version = lock.lock().expect("channel waker poisoned");
    if *version != observed {
        return;
    }
    #[cfg(test)]
    CHANNEL_PAIR_PARKED.fetch_add(1, Ordering::SeqCst);
    let held = if scoped_poll {
        // An owned pair can recheck its private close signal without
        // advancing the shared channel version or pulsing unrelated pairs.
        cv.wait_timeout_while(version, std::time::Duration::from_millis(5),
            |version| *version == observed).expect("channel waker poisoned").0
    } else {
        cv.wait_while(version, |version| *version == observed)
            .expect("channel waker poisoned")
    };
    #[cfg(test)]
    CHANNEL_PAIR_PARKED.fetch_sub(1, Ordering::SeqCst);
    drop(held);
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn probe_pair_park() -> (usize, u64) {
    (CHANNEL_PAIR_PARKED.load(Ordering::SeqCst), channel_version())
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
fn pause_ready_try_delivery<'a, H: Host>(
    vm: &Vm<H>,
    id: i64,
    slot: &'a ChannelSlot,
    mut state: std::sync::MutexGuard<'a, ChannelState>,
    operation: crate::scheduler::ordinary_ownership::BlockingChannelWait,
) -> std::sync::MutexGuard<'a, ChannelState> {
    if let Some((worker, fence)) = vm.take_channel_wait_fence(id, operation) {
        let ready = (state.queue.len(), state.queue.capacity(), state.capacity, state.closed);
        drop(state);
        fence.pause(worker);
        state = slot.state.lock().expect("channel poisoned");
        assert_eq!(
            (state.queue.len(), state.queue.capacity(), state.capacity, state.closed),
            ready,
            "fixture changed ready channel state during a root close",
        );
    }
    state
}

fn channel_send_value<H: Host>(
    vm: &mut Vm<H>,
    module: usize,
    span: Span,
    id: i64,
    value: Value,
    blocking: bool,
) -> R<bool> {
    let slot = channel_slot(id)
        .ok_or_else(|| err(module, span, format!("unknown channel id {id}")))?;
    let payload = SendValue::from_value(&value)
        .map_err(|message| err(module, span, message))?;
    let mut state = slot.state.lock().expect("channel poisoned");
    let capacity = state.capacity.max(1);
    if !blocking && (state.closed || state.queue.len() >= capacity) {
        return Ok(false);
    }
    if blocking && state.queue.len() >= capacity && !state.closed {
        // A worker blocked on a full channel must not starve the producer
        // queued behind it on the same fixed scheduler pool.
        #[cfg(not(target_arch = "wasm32"))]
        vm.grow_scheduler();
    }
    while state.queue.len() >= capacity && !state.closed {
        if vm.is_cancelled() {
            return Err(err(module, span, "coroutine cancelled"));
        }
        let (next, _) = slot
            .ready
            .wait_timeout(state, std::time::Duration::from_millis(5))
            .expect("channel poisoned");
        state = next;
        #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if let Some((worker, fence)) = vm.take_channel_wait_fence(
            id, crate::scheduler::ordinary_ownership::BlockingChannelWait::Send,
        ) {
            drop(state);
            fence.pause(worker);
            state = slot.state.lock().expect("channel poisoned");
        }
    }
    if state.closed {
        return Err(err(module, span, "channel is closed for send"));
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    let commit = {
        let mut prepared_growth = false;
        if state.queue.len() == state.queue.capacity() {
            match vm.owned_channel_growth_closed() {
                Some(true) => {
                    drop(state);
                    return Err(err(module, span, "coroutine cancelled"));
                }
                Some(false) => {
                    // The ready push would grow the same full backing.
                    // Reserve just its one spare slot, under C but not G.
                    // Close can win during this allocation; prepared backing
                    // is not a queue transfer, and must not bypass the gate.
                    state.queue.reserve(1);
                    prepared_growth = true;
                    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                    let growth_fence = if blocking {
                        vm.take_channel_wait_fence(
                            id, crate::scheduler::ordinary_ownership::BlockingChannelWait::SendGrowth,
                        )
                    } else {
                        None
                    };
                    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                    if let Some((worker, fence)) = growth_fence {
                        let prepared = (state.queue.len(), state.queue.capacity(), state.capacity);
                        drop(state);
                        fence.pause(worker);
                        state = slot.state.lock().expect("channel poisoned");
                        assert_eq!(
                            (state.queue.len(), state.queue.capacity(), state.capacity), prepared,
                            "fixture changed the prepared backing or readiness",
                        );
                        assert!(!state.closed && state.queue.len() < capacity);
                    }
                }
                None => {} // None of the other callers pre-reserves under this rule.
            }
        }
        #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if !blocking {
            state = pause_ready_try_delivery(
                vm, id, &slot, state, crate::scheduler::ordinary_ownership::BlockingChannelWait::TrySend,
            );
        }
        // Even a nonblocking send must win against its own root's close.
        // Returning the ordinary cancellation error maps to false in TrySend.
        if state.queue.len() < state.queue.capacity() {
            match vm.channel_delivery_guard() {
                Ok(guard) if guard.is_some() || !prepared_growth => guard,
                _ => {
                    drop(state);
                    return Err(err(module, span, "coroutine cancelled"));
                }
            }
        } else {
            // VecDeque::reserve(1) guarantees a spare. A guarded push is
            // never permitted to allocate, even if this invariant changes.
            assert!(!prepared_growth, "missing prepared channel queue slot");
            None
        }
    };
    state.queue.push_back(payload);
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    let receive_ready = ordinary_receive::is_armed(&state);
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    drop(commit);
    drop(state);
    slot.ready.notify_all();
    wake_channel_waiters();
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    if receive_ready { ordinary_receive::wake(&slot); }
    Ok(true)
}

fn channel_try_recv_value<H: Host>(_vm: &Vm<H>, id: i64) -> Option<SendValue> {
    let slot = channel_slot(id)?;
    let mut state = slot.state.lock().expect("channel poisoned");
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    let commit = {
        if state.queue.is_empty() {
            return None;
        }
        #[cfg(test)]
        {
            state = pause_ready_try_delivery(
                _vm, id, &slot, state, crate::scheduler::ordinary_ownership::BlockingChannelWait::TryReceive,
            );
        }
        // Refusal is absence for the nonblocking receive family. No dequeue
        // or notification occurs when this root has already closed.
        _vm.channel_delivery_guard().ok()?
    };
    let value = state.queue.pop_front();
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    drop(commit);
    if value.is_some() {
        drop(state);
        slot.ready.notify_all();
        wake_channel_waiters();
    }
    value
}

fn channel_recv_value<H: Host>(
    vm: &mut Vm<H>,
    module: usize,
    span: Span,
    id: i64,
) -> R<Value> {
    let slot = channel_slot(id)
        .ok_or_else(|| err(module, span, format!("unknown channel id {id}")))?;
    #[cfg(not(target_arch = "wasm32"))]
    let mut grew = false;
    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    let mut waited = false;
    loop {
        vm.check_cancelled(module, span)?;
        #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if waited {
            if let Some((worker, fence)) = vm.take_channel_wait_fence(
                id, crate::scheduler::ordinary_ownership::BlockingChannelWait::Receive,
            ) {
                fence.pause(worker);
            }
        }
        {
            let mut state = slot.state.lock().expect("channel poisoned");
            if !state.queue.is_empty() {
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                let commit = match vm.channel_delivery_guard() {
                    Ok(guard) => guard,
                    Err(()) => {
                        drop(state);
                        return Err(err(module, span, "coroutine cancelled"));
                    }
                };
                let value = state.queue.pop_front().expect("ready channel under slot lock");
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                drop(commit);
                drop(state);
                slot.ready.notify_all();
                wake_channel_waiters();
                return Ok(value.into_value());
            }
            if state.closed {
                return Err(err(module, span, "channel is closed for receive"));
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            // The WebAssembly runtime is single-threaded. Let queued
            // coroutines run; if none of them can produce a value, fail
            // instead of freezing the browser tab.
            vm.drain_coroutines();
            if let Some(value) = channel_try_recv_value(vm, id) {
                return Ok(value.into_value());
            }
            {
                let state = slot.state.lock().expect("channel poisoned");
                if state.closed {
                    return Err(err(module, span, "channel is closed for receive"));
                }
            }
            return Err(err(
                module,
                span,
                "channel receive would block on the single-threaded WebAssembly runtime",
            ));
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if !grew {
                // Grow before blocking so a queued producer can run.
                vm.grow_scheduler();
                grew = true;
            }
            let state = slot.state.lock().expect("channel poisoned");
            let _ = slot
                .ready
                .wait_timeout(state, std::time::Duration::from_millis(5))
                .expect("channel poisoned");
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            { waited = true; }
        }
    }
}

fn channel_close<H: Host>(_vm: &Vm<H>, module: usize, span: Span, id: i64) -> R<()> {
    let slot = channel_slot(id)
        .ok_or_else(|| err(module, span, format!("unknown channel id {id}")))?;
    let mut state = slot.state.lock().expect("channel poisoned");
    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    {
        state = pause_ready_try_delivery(
            _vm, id, &slot, state, crate::scheduler::ordinary_ownership::BlockingChannelWait::Close,
        );
    }
    // Setting closed changes what both peers may do. Like a push or pop, an
    // owned worker's close must commit before its root revokes delivery.
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    let commit = match _vm.channel_delivery_guard() {
        Ok(guard) => guard,
        Err(()) => {
            drop(state);
            return Err(err(module, span, "coroutine cancelled"));
        }
    };
    state.closed = true;
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    let receive_ready = ordinary_receive::is_armed(&state);
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    drop(commit);
    drop(state);
    slot.ready.notify_all();
    wake_channel_waiters();
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    if receive_ready { ordinary_receive::wake(&slot); }
    Ok(())
}

fn channel_len(id: i64) -> Option<usize> {
    let slot = channel_slot(id)?;
    let state = slot.state.lock().expect("channel poisoned");
    Some(state.queue.len())
}

fn channel_is_closed(id: i64) -> Option<bool> {
    let slot = channel_slot(id)?;
    let state = slot.state.lock().expect("channel poisoned");
    Some(state.closed)
}

fn channel_state_ready(state: &ChannelState) -> bool {
    !state.queue.is_empty() || state.closed
}

// Only the hermetic growth fixture inspects the real backing capacity.
// Wang's Channel.Capacity continues to return the configured logical bound.
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn probe_channel_backing(value: &Value) -> Option<(i64, usize, usize, usize, bool)> {
    let id = handle_id(value, "Channel")?;
    let slot = channel_slot(id)?;
    let state = slot.state.lock().expect("channel poisoned");
    Some((id, state.queue.len(), state.queue.capacity(), state.capacity, state.closed))
}

fn channel_capacity(id: i64) -> Option<usize> {
    let slot = channel_slot(id)?;
    let state = slot.state.lock().expect("channel poisoned");
    Some(state.capacity)
}

/// State of one launched task. The cancellation flag is shared with the worker
/// VM so `cancel()` can interrupt at the next cooperative checkpoint.
pub(crate) struct TaskSlot {
    state: Mutex<TaskState>,
    finished: Condvar,
    // Typed source observation still authenticates this weak root signal
    // after terminal publication; it does not own cancellation ancestry.
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    scope_close: Option<std::sync::Weak<AtomicBool>>,
    #[cfg(not(target_arch = "wasm32"))]
    scheduler: u64,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    producer_only: bool,
    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    private_observer: Option<i64>,
}

impl TaskSlot {
    fn active_cancellation(&self) -> Option<Arc<TaskCancellation>> {
        self.state.lock().expect("task state poisoned").active_cancel.clone()
    }

    fn can_observe(&self) -> bool {
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        { !self.producer_only }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
        { true }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub(crate) enum TaskOutcome {
    #[default]
    Completed,
    Cancelled,
    Failed,
}

/// A rejected dependency is not a terminal result of the target. Keep that
/// distinction (and failure versus cancellation) through the ready queue.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResumeJoin {
    Terminal(TaskOutcome),
    Cycle,
}

// Private and fixed-width: no VM-local value or observer handle crosses a thread.
// Only the sealed Win64 source worker produces typed values.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TaskValue {
    I32(i32),
    I64(i64),
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    Record(typed_result::StockRecordTag, [u32; 4]),
}

#[derive(Default)]
struct TaskState {
    // None is running; a terminal result is immutable.
    terminal: Option<TaskOutcome>,
    #[cfg(all(test, not(target_arch = "wasm32")))]
    rejected_payload_probe: Option<rejected_task_probe::Probe>,
    // The historical slot owns the cancellation graph only when live.
    // Workers, children and in-flight observers keep their own explicit pins.
    active_cancel: Option<Arc<TaskCancellation>>,
    // Set only by the first body completion. Private observers cannot see it
    // before terminal publication, and failed/cancelled outcomes discard it.
    return_value: Option<TaskValue>,
    // The child owns its parent's one-shot notification until publication.
    parent: Option<Arc<TaskSlot>>,
    children: usize,
    body_finished: bool,
    outcome: TaskOutcome,
    deadline_failure: Option<crate::ir::DeadlineFailure>,
    #[cfg(not(target_arch = "wasm32"))]
    waiters: HashMap<i64, WaiterLink>,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    receive_waiter: Option<std::sync::Weak<ordinary_receive::Registration>>,
    #[cfg(not(target_arch = "wasm32"))]
    ordinary_terminal: Option<crate::scheduler::ordinary_ownership::TerminalReceipt>,
}

pub(crate) struct TaskCancellation {
    requested: AtomicBool,
    token: Option<Arc<AtomicBool>>,
    parent: Option<Arc<TaskCancellation>>,
    #[cfg(not(target_arch = "wasm32"))]
    scope_close: Option<std::sync::Weak<AtomicBool>>,
}

impl TaskCancellation {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn has_scope_close(&self) -> bool {
        self.scope_close.is_some()
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn uses_scope_signal(&self, signal: &Arc<AtomicBool>) -> bool {
        self.scope_close.as_ref().is_some_and(|own| own.as_ptr() == Arc::as_ptr(signal))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn scope_is_closed(&self) -> bool {
        self.scope_close.as_ref().and_then(std::sync::Weak::upgrade)
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        // Ownership is direct membership, not the structural parent chain.
        // Unowned descendants still inherit the old requested/user-token
        // rules, never the separate scope signal of an ancestor.
        #[cfg(not(target_arch = "wasm32"))]
        if self.scope_is_closed() {
            return true;
        }
        let mut node = Some(self);
        while let Some(task) = node {
            if task.requested.load(Ordering::SeqCst)
                || task.token.as_ref().is_some_and(|t| t.load(Ordering::SeqCst))
            {
                return true;
            }
            node = task.parent.as_deref();
        }
        false
    }

    pub(crate) fn includes(&self, member: &Self) -> bool {
        let mut node = Some(self);
        while let Some(task) = node {
            if std::ptr::eq(task, member) {
                return true;
            }
            node = task.parent.as_deref();
        }
        false
    }
}

impl Drop for TaskCancellation {
    fn drop(&mut self) {
        // A final worker/observer pin can keep an already retired chain
        // alive. Tear down a uniquely held suffix without recursive Drop.
        let mut parent = self.parent.take();
        while let Some(next) = parent {
            let Some(mut owned) = Arc::into_inner(next) else { break; };
            parent = owned.parent.take();
        }
    }
}

fn task_table() -> &'static Mutex<HashMap<i64, Arc<TaskSlot>>> {
    static TABLE: OnceLock<Mutex<HashMap<i64, Arc<TaskSlot>>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_task_id() -> i64 {
    static NEXT: AtomicI64 = AtomicI64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}


// Acquire the parent ticket and inherit cancellation under the same gate
// that publishes terminal outcomes. A completed parent cannot be relinked.
struct LinkedTaskParent {
    #[cfg(not(target_arch = "wasm32"))]
    id: i64,
    slot: Arc<TaskSlot>,
    cancel: Arc<TaskCancellation>,
}

fn link_task_parent(candidate: Option<i64>) -> Option<LinkedTaskParent> {
    let id = candidate?;
    let slot = task_record(id)?;
    let cancel = {
        let mut state = slot.state.lock().expect("task state poisoned");
        let cancel = Arc::clone(state.active_cancel.as_ref()?);
        state.children += 1;
        cancel
    };
    Some(LinkedTaskParent {
        #[cfg(not(target_arch = "wasm32"))]
        id,
        slot,
        cancel,
    })
}

pub(crate) fn create_task_state(
    token: Option<Arc<AtomicBool>>,
    parent_id: Option<i64>,
    #[cfg(not(target_arch = "wasm32"))] scheduler: u64,
) -> (i64, Arc<TaskCancellation>) {
    create_task_state_at(
        next_task_id(),
        token,
        link_task_parent(parent_id),
        #[cfg(not(target_arch = "wasm32"))]
        scheduler,
        #[cfg(not(target_arch = "wasm32"))]
        None,
        #[cfg(not(target_arch = "wasm32"))]
        None,
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        false,
    )
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn create_owned_task_state(
    token: Option<Arc<AtomicBool>>,
    parent_id: Option<i64>,
    scheduler: u64,
    reserved: Option<crate::scheduler::ordinary_ownership::Reservation>,
    route: crate::scheduler::ordinary_ownership::Route,
) -> (i64, Arc<TaskCancellation>, Option<crate::scheduler::ordinary_ownership::BodyReceipt>) {
    create_owned_task_state_inner(
        token, parent_id, scheduler, reserved, route,
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        false,
    )
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn create_producer_only_task_state(
    scheduler: u64,
    reservation: crate::scheduler::ordinary_ownership::Reservation,
) -> (i64, Arc<TaskCancellation>, Option<crate::scheduler::ordinary_ownership::BodyReceipt>) {
    create_owned_task_state_inner(
        None, None, scheduler, Some(reservation),
        crate::scheduler::ordinary_ownership::Route::Ordinary, true,
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn create_owned_task_state_inner(
    token: Option<Arc<AtomicBool>>,
    parent_id: Option<i64>,
    scheduler: u64,
    reserved: Option<crate::scheduler::ordinary_ownership::Reservation>,
    route: crate::scheduler::ordinary_ownership::Route,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))] producer_only: bool,
) -> (i64, Arc<TaskCancellation>, Option<crate::scheduler::ordinary_ownership::BodyReceipt>) {
    let id = next_task_id();
    let parent = link_task_parent(parent_id);
    let linked_parent = parent.as_ref().map(|parent| parent.id);
    let scope_close = reserved.as_ref().map(|reservation| reservation.close_signal());
    let (body, terminal) = match reserved {
        Some(reserved) => {
            let (body, terminal) = reserved.bind(id, linked_parent, route);
            (Some(body), Some(terminal))
        }
        None => (None, None),
    };
    let (_, cancel) = create_task_state_at(
        id, token, parent, scheduler, terminal, scope_close,
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        producer_only,
    );
    (id, cancel, body)
}

fn create_task_state_at(
    id: i64,
    token: Option<Arc<AtomicBool>>,
    parent: Option<LinkedTaskParent>,
    #[cfg(not(target_arch = "wasm32"))] scheduler: u64,
    #[cfg(not(target_arch = "wasm32"))]
    ordinary_terminal: Option<crate::scheduler::ordinary_ownership::TerminalReceipt>,
    #[cfg(not(target_arch = "wasm32"))] scope_close: Option<std::sync::Weak<AtomicBool>>,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))] producer_only: bool,
) -> (i64, Arc<TaskCancellation>) {
    let (slot, cancel) = task_slot_parts(
        token, parent,
        #[cfg(not(target_arch = "wasm32"))]
        scheduler,
        #[cfg(not(target_arch = "wasm32"))]
        ordinary_terminal,
        #[cfg(not(target_arch = "wasm32"))]
        scope_close,
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        producer_only,
    );
    task_table()
        .lock()
        .expect("task table poisoned")
        .insert(id, slot);
    (id, cancel)
}

fn task_slot_parts(
    token: Option<Arc<AtomicBool>>,
    parent: Option<LinkedTaskParent>,
    #[cfg(not(target_arch = "wasm32"))] scheduler: u64,
    #[cfg(not(target_arch = "wasm32"))]
    ordinary_terminal: Option<crate::scheduler::ordinary_ownership::TerminalReceipt>,
    #[cfg(not(target_arch = "wasm32"))] scope_close: Option<std::sync::Weak<AtomicBool>>,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))] producer_only: bool,
) -> (Arc<TaskSlot>, Arc<TaskCancellation>) {
    let (parent, parent_cancel) = match parent {
        Some(parent) => (Some(parent.slot), Some(parent.cancel)),
        None => (None, None),
    };
    let cancel = Arc::new(TaskCancellation {
        requested: AtomicBool::new(false),
        token,
        parent: parent_cancel,
        #[cfg(not(target_arch = "wasm32"))]
        scope_close,
    });
    let slot = Arc::new(TaskSlot {
        state: Mutex::new(TaskState {
            parent,
            active_cancel: Some(Arc::clone(&cancel)),
            #[cfg(not(target_arch = "wasm32"))]
            ordinary_terminal,
            ..TaskState::default()
        }),
        finished: Condvar::new(),
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        scope_close: producer_only.then(|| cancel.scope_close.clone()).flatten(),
        #[cfg(not(target_arch = "wasm32"))]
        scheduler,
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        producer_only,
        #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        private_observer: None,
    });
    (slot, cancel)
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) mod typed_result;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod ordinary_task_producer;

#[derive(Clone, Copy, Default)]
pub(crate) enum TaskBodyExit {
    #[default]
    Completed,
    #[cfg(not(target_arch = "wasm32"))]
    WorkerFailed,
    #[cfg(not(target_arch = "wasm32"))]
    Refused,
}

pub(crate) fn task_finish(id: i64) {
    task_finish_with(id, None, |_, _| {});
}

#[allow(dead_code)] // Not emitted by other platforms.
fn task_finish_value(id: i64, value: TaskValue) {
    task_finish_with(id, Some(value), |_, _| {});
}

#[allow(dead_code)] // Observation does not expose an in-flight candidate.
fn observed_task_value(id: i64) -> Option<TaskValue> {
    let slot = observed_task_record(id)?;
    let state = slot.state.lock().expect("task state poisoned");
    match state.terminal {
        Some(TaskOutcome::Completed) => state.return_value.clone(),
        _ => None,
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod task_value_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod task_custody_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) mod rejected_task_probe;

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn task_finish_local_io(id: i64, result: crate::local_io::ReadCompletion) -> Option<u8> {
    use crate::local_io::ReadCompletion;
    let mut value = None;
    task_finish_with(id, None, |cancelled, state| {
        if !cancelled {
            match result {
                ReadCompletion::Byte(byte) => value = Some(byte),
                _ => state.outcome = TaskOutcome::Failed,
            }
        }
    });
    value
}

fn task_finish_with(
    id: i64,
    value: Option<TaskValue>,
    before_publish: impl FnMut(bool, &mut TaskState),
) {
    task_finish_slot(Some(id), task_record(id), value, before_publish);
}

fn task_finish_slot(
    indexed: Option<i64>,
    task: Option<Arc<TaskSlot>>,
    value: Option<TaskValue>,
    before_publish: impl FnMut(bool, &mut TaskState),
) {
    task_finish_slot_with_body(indexed, task, value, TaskBodyExit::Completed, before_publish);
}

fn task_finish_slot_with_body(
    indexed: Option<i64>,
    mut task: Option<Arc<TaskSlot>>,
    mut value: Option<TaskValue>,
    body_exit: TaskBodyExit,
    mut before_publish: impl FnMut(bool, &mut TaskState),
) {
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
    let _ = indexed;
    let mut child = None;
    #[cfg(not(target_arch = "wasm32"))]
    let mut ordinary_acks = Vec::new();
    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    let mut private_observer_terminals = Vec::new();
    while let Some(slot) = task {
        let mut state = slot.state.lock().expect("task state poisoned");
        if let Some(outcome) = child {
            state.children -= 1;
            state.outcome = state.outcome.max(outcome);
        } else if !state.body_finished {
            // Stage before the descendant check. A later child cascade
            // publishes this same candidate without another body callback.
            state.return_value = value.take();
            state.body_finished = true;
            match body_exit {
                TaskBodyExit::Completed => {}
                #[cfg(not(target_arch = "wasm32"))]
                TaskBodyExit::WorkerFailed => {
                    if !state.active_cancel.as_ref().expect("live task cancellation").is_cancelled() {
                        state.outcome = TaskOutcome::Failed;
                    }
                }
                #[cfg(not(target_arch = "wasm32"))]
                TaskBodyExit::Refused => state.outcome = TaskOutcome::Failed,
            }
        }
        if !state.body_finished || state.children != 0 || state.terminal.is_some() {
            break;
        }
        let cancellation = state.active_cancel.take().expect("live task cancellation");
        let cancelled = cancellation.is_cancelled();
        if cancelled {
            state.outcome = state.outcome.max(TaskOutcome::Cancelled);
        }
        if child.is_none() {
            before_publish(cancelled, &mut state);
        }
        let outcome = state.outcome;
        if outcome != TaskOutcome::Completed {
            state.return_value = None;
        }
        // The outcome and its optional return value share this state lock.
        #[cfg(all(test, not(target_arch = "wasm32")))]
        if let Some(probe) = state.rejected_payload_probe.take() {
            probe.observe(outcome);
        }
        state.terminal = Some(outcome);
        let parent = state.parent.take();
        #[cfg(not(target_arch = "wasm32"))]
        let waiters = std::mem::take(&mut state.waiters);
        #[cfg(not(target_arch = "wasm32"))]
        let ordinary_ack = state.ordinary_terminal.take();
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        let retire_producer = slot.producer_only && child.is_none() && parent.is_none()
            && waiters.is_empty() && ordinary_ack.is_some();
        drop(state);
        // Drop the active claim and its optional token/ancestor references
        // outside the state gate. A genuine execution pin can outlive it.
        drop(cancellation);
        slot.finished.notify_all();
        #[cfg(not(target_arch = "wasm32"))]
        for waiter in waiters.into_values().filter_map(WaiterLink::into_registration) {
            waiter.resolve(Some(ResumeJoin::Terminal(outcome)));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(ack) = ordinary_ack {
            ordinary_acks.push((ack, outcome));
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if retire_producer {
            // The exactly matching private producer slot is no longer
            // needed after terminal publication and the normal waiter pass.
            // Finalize the record before acknowledging terminal ownership
            // and before the worker/queue-refusal path drops pending/body.
            if let Some(id) = indexed { retire_producer_slot(id, &slot); }
        }
        #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if slot.private_observer.is_some() {
            private_observer_terminals.push(slot);
        }
        // Only the child publishing its terminal result drops the parent's
        // ticket: no worker needs to park while its descendants execute.
        child = Some(outcome);
        task = parent;
    }
    // All waiter notifications and any structured parent cascade above
    // retain their existing order. A body receipt alone is not terminal.
    #[cfg(not(target_arch = "wasm32"))]
    for (ack, outcome) in ordinary_acks {
        ack.published(outcome);
    }
    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    for slot in private_observer_terminals {
        ordinary_observer::terminal_published(&slot);
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
fn retire_producer_slot(id: i64, slot: &Arc<TaskSlot>) {
    use std::collections::hash_map::Entry;
    let removed = {
        let mut table = task_table().lock().expect("task table poisoned");
        match table.entry(id) {
            Entry::Occupied(found) if Arc::ptr_eq(found.get(), slot) => Some(found.remove()),
            _ => None,
        }
    };
    drop(removed);
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn probe_task_slot_weak(id: i64) -> Option<std::sync::Weak<TaskSlot>> {
    task_record(id).map(|slot| Arc::downgrade(&slot))
}

#[cfg(not(target_arch = "wasm32"))]
enum ParkedJoin {
    Resumable(Box<crate::scheduler::ResumeJob>),
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    Ordinary(Box<crate::scheduler::ordinary_join::OrdinaryJoinJob>),
    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    LinkedI32(Box<crate::scheduler::typed_child::ParentFrame>),
}

#[cfg(not(target_arch = "wasm32"))]
impl ParkedJoin {
    fn registration_tail(&self) -> Option<crate::scheduler::ordinary_ownership::FrameHandoffTail> {
        match self {
            Self::Resumable(frame) => frame.registration_tail(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Self::Ordinary(frame) => Some(frame.registration_tail()),
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Self::LinkedI32(frame) => Some(frame.registration_tail()),
        }
    }

    fn handoff_tail(&self) -> Option<crate::scheduler::ordinary_ownership::FrameHandoffTail> {
        match self {
            Self::Resumable(frame) => frame.handoff_tail(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Self::Ordinary(frame) => Some(frame.handoff_tail()),
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Self::LinkedI32(frame) => Some(frame.handoff_tail()),
        }
    }

    fn ready(self, result: ResumeJoin) {
        match self {
            Self::Resumable(frame) => frame.ready(result),
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Self::Ordinary(frame) => frame.ready(result),
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Self::LinkedI32(_) => unreachable!("only the original retired child can deliver this frame"),
        }
    }

    fn discard(self, failed: bool) {
        match self {
            Self::Resumable(frame) => frame.discard(failed),
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Self::Ordinary(frame) => frame.discard(failed),
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Self::LinkedI32(_) => unreachable!("only the original retired child can deliver this frame"),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
enum WaiterLink {
    Legacy(Arc<ResumeRegistration>),
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    FreshOrdinary(std::sync::Weak<ResumeRegistration>),
}

#[cfg(not(target_arch = "wasm32"))]
impl WaiterLink {
    fn into_registration(self) -> Option<Arc<ResumeRegistration>> {
        match self {
            Self::Legacy(link) => Some(link),
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Self::FreshOrdinary(link) => link.upgrade(),
        }
    }

    fn names(&self, registration: &ResumeRegistration) -> bool {
        let ptr = match self {
            Self::Legacy(link) => Arc::as_ptr(link),
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Self::FreshOrdinary(link) => link.as_ptr(),
        };
        std::ptr::eq(ptr, registration)
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct ParkedRegistration {
    frame: ParkedJoin,
    // With this pin, the target only has a weak backlink to the registration.
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    ordinary_pin: Option<OrdinaryJoinTarget>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ParkedRegistration {
    fn pinned_target(&self) -> Option<&Arc<TaskSlot>> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        { self.ordinary_pin.as_ref().map(|pin| &pin.slot) }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
        { None }
    }

    fn release_pin(&mut self, _tail: &Option<crate::scheduler::ordinary_ownership::FrameHandoffTail>) {
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if let Some(pin) = self.ordinary_pin.take() {
            drop(pin);
            #[cfg(test)]
            _tail.as_ref().expect("ordinary Join owns its handoff").note_join_pin_released();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct ResumeRegistration {
    id: i64,
    target: std::sync::Weak<TaskSlot>,
    cancel: Arc<TaskCancellation>,
    frame: Mutex<Option<ParkedRegistration>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ResumeRegistration {
    #[cfg(not(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
    fn claim(&self) -> Option<ParkedRegistration> {
        let frame = self.frame.lock().expect("resume frame poisoned").take();
        if frame.is_some() {
            let removed = {
                let mut index = dormant_resumes().lock().expect("dormant index poisoned");
                if index.get(&self.id).is_some_and(|link| std::ptr::eq(Arc::as_ptr(link), self)) {
                    index.remove(&self.id)
                } else {
                    None
                }
            };
            drop(removed);
        }
        frame
    }

    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    fn claim(&self) -> Option<ParkedRegistration> {
        self.claim_if(|parked| match &parked.frame {
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            ParkedJoin::LinkedI32(_) => false, // Only a retired child may release this parent.
            _ => true,
        })
    }

    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    fn claim_if(&self, matches_frame: impl FnOnce(&ParkedRegistration) -> bool) -> Option<ParkedRegistration> {
        let frame = {
            let mut frame = self.frame.lock().expect("resume frame poisoned");
            if frame.as_ref().is_some_and(matches_frame) { frame.take() } else { None }
        };
        if frame.is_some() {
            let removed = {
                let mut index = dormant_resumes().lock().expect("dormant index poisoned");
                if index.get(&self.id).is_some_and(|link| std::ptr::eq(Arc::as_ptr(link), self)) {
                    index.remove(&self.id)
                } else {
                    None
                }
            };
            drop(removed);
        }
        frame
    }

    fn resolve(&self, result: Option<ResumeJoin>) {
        if let Some(mut parked) = self.claim() {
            let tail = parked.frame.handoff_tail();
            // Notification already took the links, or the result was ready at
            // registration. The suffix receives the result, not the target.
            parked.release_pin(&tail);
            if let Some(result) = result {
                parked.frame.ready(result);
            } else {
                parked.frame.discard(false);
            }
            drop(tail);
        }
    }

    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn deliver_linked_i32(&self, packet: typed_result::LinkedI32Packet) {
        let child = packet.child();
        let Some(parked) = self.claim_if(|parked| matches!(&parked.frame,
            ParkedJoin::LinkedI32(frame) if frame.child() == child))
        else { return; }; // Wrong, cancelled or replayed packet owns no frame.
        let ParkedJoin::LinkedI32(frame) = parked.frame else { unreachable!() };
        let tail = frame.handoff_tail();
        frame.retired_child_claimed();
        drop(tail);
        frame.deliver(packet.outcome());
    }

    pub(crate) fn cancel_for_scope(&self) {
        if self.cancel.scope_is_closed() {
            self.cancel();
        }
    }

    fn cancel(&self) {
        // Own the cleanup before unlinking. A registrar holding the target
        // gate either sees no frame or inserts a link we will now remove.
        // A stale callback from epoch one cannot touch epoch two's link.
        if let Some(mut parked) = self.claim() {
            let tail = parked.frame.handoff_tail();
            {
                let pinned = parked.pinned_target();
                let legacy = if pinned.is_none() { self.target.upgrade() } else { None };
                if let Some(target) = pinned.or(legacy.as_ref()) {
                    let removed = {
                        let mut state = target.state.lock().expect("task state poisoned");
                        if state.waiters.get(&self.id).is_some_and(|link| link.names(self)) {
                            state.waiters.remove(&self.id)
                        } else {
                            None
                        }
                    };
                    drop(removed);
                }
            }
            parked.release_pin(&tail);
            parked.frame.discard(false);
            drop(tail);
        }
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn probe_linked_dormant(id: i64) -> bool {
    dormant_resumes().lock().expect("dormant index poisoned").contains_key(&id)
}

#[cfg(not(target_arch = "wasm32"))]
fn dormant_resumes() -> &'static Mutex<HashMap<i64, Arc<ResumeRegistration>>> {
    static DORMANT: OnceLock<Mutex<HashMap<i64, Arc<ResumeRegistration>>>> = OnceLock::new();
    DORMANT.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Cancellation flags already follow the structured parent/token chain.
/// Notify only live dormant frames, not historical tasks or ordinary jobs.
#[cfg(not(target_arch = "wasm32"))]
fn wake_cancelled_resumes() {
    // The request flag was published before the version is advanced.
    wake_channel_waiters();
    let affected: Vec<_> = dormant_resumes().lock().expect("dormant index poisoned")
        .values().filter(|waiter| waiter.cancel.is_cancelled()).cloned().collect();
    for waiter in affected { waiter.cancel(); }
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    crate::scheduler::notify_timer_cancellation();
    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    crate::scheduler::notify_private_local_io_cancellation();
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn resume_target(
    value: &Value,
    scheduler: u64,
    module: usize,
    span: Span,
) -> R<Arc<TaskSlot>> {
    let id = handle_id(value, "Task").ok_or_else(|| err(module, span, "invalid resumable Task receiver"))?;
    let slot = task_slot(id, module, span)?;
    if slot.scheduler != scheduler {
        return Err(err(module, span, "cannot await a Task from another scheduler"));
    }
    Ok(slot)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn register_resume(target: Arc<TaskSlot>, id: i64, frame: Box<crate::scheduler::ResumeJob>) {
    let slot = task_record(id).expect("new resumed task state");
    let cancel = slot.active_cancellation().expect("new resumed task cancellation");
    register_join_wait(
        target, id, cancel, ParkedJoin::Resumable(frame),
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        None,
    );
}

// Minted only against the exact observed slot, not from an id alone.
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) struct OrdinaryJoinTarget {
    slot: Arc<TaskSlot>,
    fresh_owned: bool,
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn pending_ordinary_join_target(
    id: i64, scheduler: u64, caller: &TaskCancellation,
    required_owner: Option<&crate::scheduler::ordinary_ownership::Authority>,
) -> Option<OrdinaryJoinTarget> {
    // Ownership proof must not hold a task/dormant gate. Terminal races after
    // the read are handled by the same ordinary registration recheck.
    let slot = match required_owner {
        Some(authority) if authority.admits_fresh_join_target(id) => observed_task_record(id)?,
        Some(_) => return None,
        None => task_record(id)?, // Existing private fixture admission.
    };
    if slot.scheduler != scheduler || caller.is_cancelled() {
        return None;
    }
    {
        // Prove pending identity without exporting a cancellation owner.
        let target = slot.state.lock().expect("task state poisoned");
        if caller.includes(target.active_cancel.as_deref()?) {
            return None;
        }
    }
    Some(OrdinaryJoinTarget { slot, fresh_owned: required_owner.is_some() })
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn park_linked_i32(
    frame: Box<crate::scheduler::typed_child::ParentFrame>,
) -> Result<Arc<ResumeRegistration>, Arc<ResumeRegistration>> {
    let (id, cancel) = frame.registration_identity();
    let tail = frame.registration_tail();
    let registration = Arc::new(ResumeRegistration {
        id, cancel, target: std::sync::Weak::new(),
        frame: Mutex::new(Some(ParkedRegistration { frame: ParkedJoin::LinkedI32(frame), ordinary_pin: None })),
    });
    tail.publish_dormant(&registration);
    // Only the child's after-retirement callback claims this frame. A close
    // or Cancel flag inherited by that child suppresses the parent's suffix
    // but never lets the parent publish before the linked count retires.
    let vacant = {
        use std::collections::hash_map::Entry;
        let mut index = dormant_resumes().lock().expect("dormant index poisoned");
        match index.entry(id) {
            Entry::Vacant(entry) => { entry.insert(Arc::clone(&registration)); true }
            Entry::Occupied(_) => false,
        }
    };
    drop(tail);
    // Even an invariant failure returns ownership so the real child offer
    // can be refused/retired before its original parent is finished.
    if vacant { Ok(registration) } else { Err(registration) }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn register_ordinary_join(
    target: OrdinaryJoinTarget, frame: Box<crate::scheduler::ordinary_join::OrdinaryJoinJob>,
) {
    // Pin the existing worker's cancellation, not an id-resolved substitute,
    // before taking the target gate. The ordinary producer moves with frame.
    let (id, cancel) = frame.registration_identity();
    let (slot, pin) = if target.fresh_owned {
        (Arc::clone(&target.slot), Some(target))
    } else {
        (target.slot, None)
    };
    register_join_wait(slot, id, cancel, ParkedJoin::Ordinary(frame), pin);
}

#[cfg(not(target_arch = "wasm32"))]
fn register_join_wait(
    target: Arc<TaskSlot>, id: i64, cancel: Arc<TaskCancellation>, frame: ParkedJoin,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    ordinary_pin: Option<OrdinaryJoinTarget>,
) {
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    let observation = match &frame {
        ParkedJoin::Ordinary(frame) => frame.observation().cloned(),
        ParkedJoin::Resumable(_) => None,
        #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        ParkedJoin::LinkedI32(_) => None, // Never reaches raw owner registration.
    };
    let registering = frame.registration_tail();
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    let weak_backlink = ordinary_pin.is_some();
    let registration = Arc::new(ResumeRegistration {
        id,
        target: Arc::downgrade(&target),
        cancel,
        frame: Mutex::new(Some(ParkedRegistration {
            frame,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            ordinary_pin,
        })),
    });
    if let Some(registering) = &registering {
        registering.publish_dormant(&registration);
    }
    let mut replaced = None;
    let ready = {
        let mut state = target.state.lock().expect("task state poisoned");
        let mut dormant = dormant_resumes().lock().expect("dormant index poisoned");
        // A cancellation publishes its flag before sweeping this gate. Thus
        // it either finds the new linked frame or this recheck stops parking.
        if registration.cancel.is_cancelled() {
            None
        } else if state.active_cancel.as_ref().is_some_and(|target|
            registration.cancel.includes(target))
        {
            Some(ResumeJoin::Cycle) // no registration or mutation of the ancestor
        } else if let Some(outcome) = state.terminal {
            Some(ResumeJoin::Terminal(outcome))
        } else {
            // The dormant index alone owns a fresh ordinary frame.
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            let link = if weak_backlink {
                WaiterLink::FreshOrdinary(Arc::downgrade(&registration))
            } else {
                WaiterLink::Legacy(Arc::clone(&registration))
            };
            #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
            let link = WaiterLink::Legacy(Arc::clone(&registration));
            replaced = Some((state.waiters.insert(id, link), dormant.insert(id, registration.clone())));
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            if let Some(observation) = &observation {
                observation.linked();
            }
            None
        }
    };
    // Unique epochs normally replace nothing. Drop any displaced contents
    // only after releasing both registration gates.
    if let Some(replaced) = replaced {
        drop(replaced);
    } else {
        registration.resolve(ready);
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn probe_fresh_join_links(
    target: i64, first: i64, second: i64,
) -> Option<[std::sync::Weak<ResumeRegistration>; 2]> {
    let slot = task_record(target)?;
    let state = slot.state.lock().expect("task state poisoned");
    if state.waiters.len() != 2 || state.terminal.is_some() {
        return None;
    }
    let index = dormant_resumes().lock().expect("dormant index poisoned");
    let link = |id| {
        let WaiterLink::FreshOrdinary(weak) = state.waiters.get(&id)? else { return None };
        let owner = index.get(&id)?;
        std::ptr::eq(weak.as_ptr(), Arc::as_ptr(owner)).then(|| weak.clone())
    };
    Some([link(first)?, link(second)?])
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn probe_resume(task: i64) -> (usize, bool, bool) {
    let slot = task_record(task).expect("probe target exists");
    let state = slot.state.lock().expect("task state poisoned");
    (state.waiters.len(), state.terminal == Some(TaskOutcome::Cancelled), state.terminal == Some(TaskOutcome::Failed))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn cancel_resume_probe(task: i64) -> bool { task_cancel(task) }

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn probe_scope(task: i64) -> (usize, bool, bool) {
    let slot = task_record(task).expect("probe target exists");
    let state = slot.state.lock().expect("task state poisoned");
    (state.children, state.body_finished, state.terminal.is_some())
}

fn task_record(id: i64) -> Option<Arc<TaskSlot>> {
    let legacy = task_table().lock().expect("task table poisoned").get(&id).cloned();
    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    return legacy.or_else(|| ordinary_observer::producer_slot(id));
    #[cfg(not(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
    legacy
}

fn observed_task_record(id: i64) -> Option<Arc<TaskSlot>> {
    // Check observer permission under the index before granting a strong
    // loan. Internal completion/parent paths use the separate task_record.
    task_table().lock().expect("task table poisoned")
        .get(&id).filter(|slot| slot.can_observe()).cloned()
}

fn task_slot(id: i64, module: usize, span: Span) -> R<Arc<TaskSlot>> {
    observed_task_record(id).ok_or_else(|| err(module, span, format!("unknown task id {id}")))
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn probe_task_registry(scheduler: u64) -> (usize, usize, usize, usize) {
    // Release the table lock before inspecting individual records; the
    // fixture samples only channel-gated or fully drained states.
    let slots: Vec<_> = task_table()
        .lock()
        .expect("task table poisoned")
        .values()
        .filter(|slot| slot.scheduler == scheduler)
        .cloned()
        .collect();
    let mut terminal = 0;
    let mut live_links = 0;
    let mut terminal_links = 0;
    for slot in &slots {
        let state = slot.state.lock().expect("task state poisoned");
        if state.terminal.is_some() {
            terminal += 1;
            terminal_links += usize::from(state.parent.is_some());
        } else {
            live_links += usize::from(state.parent.is_some());
        }
    }
    (slots.len() - terminal, terminal, live_links, terminal_links)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TaskObservation {
    Missing,
    Pending { cancelled: bool },
    Terminal(TaskOutcome),
}

impl TaskObservation {
    fn is_done(self) -> bool { !matches!(self, Self::Pending { .. }) }
    fn is_completed(self) -> bool { self == Self::Terminal(TaskOutcome::Completed) }
    fn is_failed(self) -> bool { self == Self::Terminal(TaskOutcome::Failed) }
    fn is_cancelled(self) -> bool {
        matches!(self, Self::Missing | Self::Pending { cancelled: true } | Self::Terminal(TaskOutcome::Cancelled))
    }
}

impl TaskSlot {
    /// Read a checked original slot without a new cancellation or producer claim.
    fn observe(&self) -> TaskObservation {
        let state = self.state.lock().expect("task state poisoned");
        match state.terminal {
            Some(outcome) => TaskObservation::Terminal(outcome),
            None => TaskObservation::Pending {
                cancelled: state.active_cancel.as_ref().expect("live task cancellation").is_cancelled(),
            },
        }
    }
}

fn observe_task(id: i64) -> TaskObservation {
    observed_task_record(id).map_or(TaskObservation::Missing, |slot| slot.observe())
}

#[cfg(test)]
fn task_is_done(id: i64) -> bool { observe_task(id).is_done() }

#[cfg(test)]
fn task_is_cancelled(id: i64) -> bool { observe_task(id).is_cancelled() }

pub(crate) fn task_mark_failed(id: i64) {
    if let Some(slot) = task_record(id) {
        let mut state = slot.state.lock().expect("task state poisoned");
        if state.terminal.is_none() {
            state.outcome = TaskOutcome::Failed;
        }
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn task_mark_deadline_failed(id: i64, reason: crate::ir::DeadlineFailure) {
    let Some(slot) = task_record(id) else { return };
    let mut state = slot.state.lock().expect("task state poisoned");
    if state.terminal.is_none() {
        state.outcome = TaskOutcome::Failed;
        state.deadline_failure = Some(reason);
    }
}

fn task_deadline_failure(id: i64, module: usize, span: Span) -> R<i64> {
    let slot = task_slot(id, module, span)?;
    let state = slot.state.lock().expect("task state poisoned");
    Ok(if state.terminal == Some(TaskOutcome::Failed) {
        state.deadline_failure.map_or(0, |reason| reason as i64)
    } else {
        0
    })
}

#[cfg(test)]
fn task_is_failed(id: i64) -> bool { observe_task(id).is_failed() }

fn task_cancel(id: i64) -> bool {
    let Some(slot) = observed_task_record(id) else { return false };
    task_cancel_slot(&slot)
}

fn task_cancel_slot(slot: &TaskSlot) -> bool {
    let state = slot.state.lock().expect("task state poisoned");
    let accepted = state.active_cancel.as_ref().is_some_and(|cancel| {
        !cancel.is_cancelled() && !cancel.requested.swap(true, Ordering::SeqCst)
    });
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    let receive = if accepted { state.receive_waiter.clone() } else { None };
    drop(state);
    #[cfg(not(target_arch = "wasm32"))]
    if accepted { wake_cancelled_resumes(); }
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    if let Some(receive) = receive.and_then(|weak| weak.upgrade()) { receive.cancel(); }
    accepted
}

fn task_join<H: Host>(vm: &mut Vm<H>, id: i64, module: usize, span: Span) -> R<bool> {
    let slot = task_slot(id, module, span)?;
    task_join_slot(vm, &slot, module, span)
}

fn task_join_slot<H: Host>(vm: &mut Vm<H>, slot: &TaskSlot, module: usize, span: Span) -> R<bool> {
    vm.check_cancelled(module, span)?;
    if slot.active_cancellation().is_some_and(|cancel| vm.join_would_cycle(&cancel)) {
        return Ok(false);
    }
    #[cfg(target_arch = "wasm32")]
    {
        vm.drain_coroutines();
        vm.check_cancelled(module, span)?;
        let terminal = slot.state.lock().expect("task state poisoned").terminal;
        return terminal.map(|outcome| outcome == TaskOutcome::Completed).ok_or_else(|| {
            err(
                module,
                span,
                "task.join would block on the single-threaded WebAssembly runtime",
            )
        });
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut state = slot.state.lock().expect("task state poisoned");
        let mut waiting = false;
        loop {
            // A result already available is still a cooperative delivery
            // boundary; do not hand it to a cancelled waiter.
            vm.check_cancelled(module, span)?;
            if let Some(outcome) = state.terminal {
                return Ok(outcome == TaskOutcome::Completed);
            }
            if !waiting {
                vm.grow_scheduler();
                waiting = true;
            }
            state = slot
                .finished
                .wait_timeout(state, std::time::Duration::from_millis(5))
                .expect("task state poisoned")
                .0;
        }
    }
}

pub(crate) fn task_object(id: i64) -> Value {
    Value::obj(Obj {
        key: Obj::TASK_KEY.to_string(),
        name: Obj::TASK_KEY.to_string(),
        fields: vec![("id".to_string(), Value::Int(id))],
    })
}

pub(crate) fn token_flag_value(value: &Value) -> Option<Arc<AtomicBool>> {
    let Value::CancellationToken(token) = value else { return None };
    Some(Arc::clone(token.flag()))
}

pub(crate) fn call_task_method<H: Host>(
    vm: &mut Vm<H>,
    name: &str,
    receiver: &Value,
    module: usize,
    span: Span,
) -> R<Value> {
    // A host argument can reach this dispatcher through an erased receiver.
    // Refuse before observing either a managed carrier or an ordinary Task ID.
    if vm.project().is_some_and(|project| project.is_hosted_source_only()) {
        return Err(err(module, span, "hosted POD source does not admit Task receiver methods")
            .with_code("E_HOSTED_SOURCE_TASK"));
    }
    #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    if let Value::ManagedTask(observer) = receiver {
        return observer.method(vm, name, module, span);
    }
    #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    if vm.in_managed_task_scope() {
        return Err(err(module, span, "unproved Task carrier in managed source")
            .with_code("E_TASK_CARRIER_UNPROVEN"));
    }
    let id = handle_id(receiver, "Task")
        .ok_or_else(|| err(module, span, "expected a Task receiver"))?;
    match name {
        "Cancel" => Ok(Value::Bool(task_cancel(id))),
        "Join" | "Await" => Ok(Value::Bool(task_join(vm, id, module, span)?)),
        "IsDone" => Ok(Value::Bool(observe_task(id).is_done())),
        "IsCompleted" => Ok(Value::Bool(observe_task(id).is_completed())),
        "IsFailed" => Ok(Value::Bool(observe_task(id).is_failed())),
        "IsCancelled" => Ok(Value::Bool(observe_task(id).is_cancelled())),
        _ => Err(err(module, span, format!("Task has no method `{name}`"))),
    }
}

fn call_token_method(
    name: &str,
    receiver: &Value,
    module: usize,
    span: Span,
) -> R<Value> {
    let Value::CancellationToken(token) = receiver else {
        return Err(err(module, span, "expected a CancellationToken receiver"));
    };
    let flag = token.flag();
    match name {
        "Cancel" => {
            let _was_cancelled = flag.swap(true, Ordering::SeqCst);
            #[cfg(not(target_arch = "wasm32"))]
            if !_was_cancelled { wake_cancelled_resumes(); }
            Ok(Value::Void)
        }
        "IsCancelled" => Ok(Value::Bool(flag.load(Ordering::Relaxed))),
        "ThrowIfCancelled" => {
            if flag.load(Ordering::Relaxed) {
                Err(err(module, span, "cancellation token was cancelled"))
            } else {
                Ok(Value::Void)
            }
        }
        _ => Err(err(
            module,
            span,
            format!("CancellationToken has no method `{name}`"),
        )),
    }
}

fn new_token() -> Value {
    Value::CancellationToken(CancellationToken::new(next_task_id()))
}

pub(crate) fn call_checked_channel_transfer<H: Host>(
    vm: &mut Vm<H>,
    op: crate::ir::ChannelTransferOp,
    word: Option<crate::ir::ChannelTransferWord>,
    receiver: Value,
    args: Vec<Value>,
    module: usize,
    span: Span,
) -> R<Value> {
    use crate::ir::{ChannelTransferOp::*, ChannelTransferWord};
    let id = handle_id(&receiver, "Channel")
        .ok_or_else(|| err(module, span, "expected a Channel receiver"))?;
    let unknown = || err(module, span, format!("unknown channel id {id}"));
    match op {
        TrySend => {
            let value = arg(&args, 0, module, span)?.clone();
            if word == Some(ChannelTransferWord::Unsigned64) && !matches!(&value, Value::UInt(_)) {
                return Err(err(module, span, "invalid checked Channel<uint64> payload"));
            }
            Ok(Value::Bool(channel_send_value(vm, module, span, id, value, false).unwrap_or(false)))
        }
        ReceiveOr => {
            let fallback = arg(&args, 0, module, span)?.clone();
            let unsigned = word == Some(ChannelTransferWord::Unsigned64);
            if unsigned && !matches!(&fallback, Value::UInt(_)) {
                return Err(err(module, span, "invalid checked Channel<uint64> fallback"));
            }
            let value = channel_try_recv_value(vm, id)
                .map(SendValue::into_value)
                .unwrap_or(fallback);
            if unsigned && !matches!(&value, Value::UInt(_)) {
                return Err(err(module, span, "invalid checked Channel<uint64> payload"));
            }
            Ok(value)
        }
        TryReceiveOption => {
            use crate::types::InlineVariant;

            let word = word.ok_or_else(|| err(module, span, "invalid checked Channel.TryReceiveOption receiver"))?;
            let value = channel_try_recv_value(vm, id).map(SendValue::into_value);
            let (variant, payload) = match (word, &value) {
                (_, None) => (InlineVariant::None, None),
                (ChannelTransferWord::Signed64, Some(bits @ Value::Int(_)))
                | (ChannelTransferWord::Unsigned64, Some(bits @ Value::UInt(_))) =>
                    (InlineVariant::Some, Some(bits)),
                (ChannelTransferWord::Signed64, Some(_)) =>
                    return Err(err(module, span, "invalid checked Channel<int64> payload")),
                (ChannelTransferWord::Unsigned64, Some(_)) =>
                    return Err(err(module, span, "invalid checked Channel<uint64> payload")),
            };
            Value::sum_value(word.option_layout(), variant, payload)
                .ok_or_else(|| err(module, span, "invalid checked Channel.TryReceiveOption result"))
        }
        Close => {
            channel_close(vm, module, span, id)?;
            Ok(Value::Void)
        }
        Closed => Ok(Value::Bool(channel_is_closed(id).ok_or_else(unknown)?)),
        Length => Ok(Value::Int(channel_len(id).ok_or_else(unknown)? as i64)),
    }
}

fn call_channel_method<H: Host>(
    vm: &mut Vm<H>,
    name: &str,
    receiver: Value,
    args: Vec<Value>,
    module: usize,
    span: Span,
) -> R<Value> {
    // The typed result is trusted only through the checked call, not through a
    // dynamically resolved Channel receiver.
    if let Some(op) = crate::ir::ChannelTransferOp::from_method(name)
        .filter(|op| *op != crate::ir::ChannelTransferOp::TryReceiveOption)
    {
        return call_checked_channel_transfer(vm, op, None, receiver, args, module, span);
    }
    let id = handle_id(&receiver, "Channel")
        .ok_or_else(|| err(module, span, "expected a Channel receiver"))?;
    match name {
        "Send" | "SendBlocking" => {
            let value = arg(&args, 0, module, span)?.clone();
            channel_send_value(vm, module, span, id, value, true)?;
            Ok(Value::Void)
        }
        "Receive" | "Recv" => channel_recv_value(vm, module, span, id),
        "TryReceive" | "TryRecv" => {
            Ok(channel_try_recv_value(vm, id)
                .map(SendValue::into_value)
                .unwrap_or(Value::Void))
        }
        "Capacity" => Ok(Value::Int(
            channel_capacity(id)
                .ok_or_else(|| err(module, span, format!("unknown channel id {id}")))?
                as i64,
        )),
        _ => Err(err(module, span, format!("Channel has no method `{name}`"))),
    }
}

fn channel_create(capacity: i64) -> Value {
    let id = next_channel_id();
    let slot = Arc::new(ChannelSlot {
        state: Mutex::new(ChannelState {
            queue: VecDeque::new(),
            capacity: capacity.max(1) as usize,
            closed: false,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            receive_listener: None,
        }),
        ready: Condvar::new(),
    });
    channel_table()
        .lock()
        .expect("channel table poisoned")
        .insert(id, slot);
    channel_object(id, capacity.max(1))
}

pub(crate) fn channel_select_pair<H: Host>(
    vm: &Vm<H>,
    left: &Value,
    right: &Value,
    module: usize,
    span: Span,
) -> R<Value> {
    if !cfg!(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")) {
        return Err(err(module, span, "Channel.Select requires the Windows x64 MSVC VM"));
    }
    if !vm.can_wait_on_channel_pair() {
        return Ok(Value::Int(crate::ir::ChannelSelectPair::UNSUPPORTED_SCOPE));
    }
    vm.check_cancelled(module, span)?;
    let resolve = |value| {
        let id = handle_id(value, "Channel")
            .ok_or_else(|| err(module, span, "invalid Channel.Select operand"))?;
        let slot = channel_slot(id)
            .ok_or_else(|| err(module, span, "unknown Channel.Select operand"))?;
        Ok::<_, RuntimeError>((id, slot))
    };
    let (a, left) = resolve(left)?;
    let (b, right) = resolve(right)?;
    loop {
        let observed = channel_version();
        vm.check_cancelled(module, span)?;
        let ready = if a == b {
            let state = left.state.lock().expect("channel poisoned");
            channel_state_ready(&state).then_some(0)
        } else {
            // Hold both locks in stable identity order, not source order.
            // This makes an actual simultaneous-ready winner deterministic.
            let (first, second) = if a < b { (&left, &right) } else { (&right, &left) };
            let first = first.state.lock().expect("channel poisoned");
            let second = second.state.lock().expect("channel poisoned");
            let (left, right) = if a < b { (&first, &second) } else { (&second, &first) };
            if channel_state_ready(left) { Some(0) }
            else if channel_state_ready(right) { Some(1) }
            else { None }
        };
        vm.check_cancelled(module, span)?;
        if let Some(index) = ready {
            return Ok(Value::Int(index));
        }
        // Never hold a channel/task lock while sleeping. Publishers advance
        // the shared stamp, so a pulse between this scan and wait is not lost.
        wait_channel_change(observed, vm.poll_owned_channel_pair());
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod channel_pair_tests {
    use super::*;
    use crate::host::StdHost;
    use std::{sync::mpsc, time::{Duration, Instant}};

    #[test]
    fn cancelling_a_parked_channel_pair_does_not_require_a_channel_mutation() {
        let a = handle_id(&channel_create(1), "Channel").unwrap();
        let b = handle_id(&channel_create(1), "Channel").unwrap();
        let (parent, _) = create_task_state(None, None, 0);
        let (child, flag) = create_task_state(None, Some(parent), 0);
        task_finish(parent);
        let (send, done) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut vm = Vm::new(StdHost::new());
            vm.mark_worker();
            vm.enter_task(Some(child), flag);
            vm.set_fallible_task(true);
            let left = channel_object(a, 1);
            let right = channel_object(b, 1);
            let result = channel_select_pair(&vm, &left, &right, 0, Span::default());
            task_finish(child);
            send.send(result.map(|value| value.display())).unwrap();
        });
        let until = Instant::now() + Duration::from_secs(5);
        // Taking the version mutex verifies the selector gave it up inside
        // the condvar wait, after publishing the test-only parked counter.
        loop {
            let version = channel_waker().0.lock().unwrap();
            let parked = CHANNEL_PAIR_PARKED.load(Ordering::SeqCst);
            drop(version);
            if parked != 0 { break; }
            assert!(Instant::now() < until, "selector never parked");
            std::thread::yield_now();
        }
        assert!(task_cancel(parent));
        let exit = done.recv_timeout(Duration::from_secs(5)).unwrap().unwrap_err();
        assert!(exit.message.contains("cancelled"), "{exit:?}");
        worker.join().unwrap();
        assert!(task_is_cancelled(child) && task_is_cancelled(parent));
        assert_eq!(channel_len(a), Some(0));
        assert_eq!(channel_len(b), Some(0));
    }
}


/// Zero value for a declared field type, used by `reflect.new`.
fn reflected_default(kind: crate::reflection::FieldDefault) -> Value {
    use crate::reflection::FieldDefault::*;
    match kind {
        Bool => Value::Bool(false),
        SignedZero => Value::Int(0),
        UnsignedZero => Value::UInt(0),
        FloatZero => Value::Float(0.0),
        EmptyString => Value::str(""),
        JsonNull => Value::json(JsonValue::Null),
        Array => Value::array(Vec::new()),
        List => Value::list(Vec::new()),
        Map => Value::map(Vec::new()),
        Set => Value::set(Vec::new()),
        Queue => Value::queue(std::collections::VecDeque::new()),
        NullPtr => Value::Ptr(0),
        DynamicNil => Value::Void,
    }
}

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
    static WORKER_ID: std::cell::Cell<i64> = const { std::cell::Cell::new(1) };
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn set_worker_thread_id(id: i64) {
    WORKER_ID.with(|slot| slot.set(id));
}

#[cfg(not(target_arch = "wasm32"))]
fn thread_id() -> i64 {
    WORKER_ID.with(|slot| slot.get())
}

#[cfg(target_arch = "wasm32")]
fn thread_id() -> i64 {
    0
}

fn emit_log<H: Host>(vm: &mut Vm<H>, level: Level, line: &str) {
    if line.is_empty() {
        return;
    }
    if level >= Level::Warn {
        vm.host().eprint(line);
    } else {
        vm.host().print(line);
    }
}

fn uuid_string<H: Host>(vm: &mut Vm<H>, v7: bool) -> String {
    let mut bytes = [0u8; 16];
    for chunk in bytes.chunks_mut(8) {
        let value = vm.random_u64().to_le_bytes();
        chunk.copy_from_slice(&value);
    }
    if v7 {
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let stamp = millis.to_be_bytes();
        bytes[..6].copy_from_slice(&stamp[2..]);
        bytes[6] = (bytes[6] & 0x0f) | 0x70;
    } else {
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
    }
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let text = hex::encode(bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &text[..8],
        &text[8..12],
        &text[12..16],
        &text[16..20],
        &text[20..]
    )
}

fn arg(args: &[Value], index: usize, module: usize, span: Span) -> R<Value> {
    args.get(index)
        .cloned()
        .ok_or_else(|| err(module, span, format!("missing argument #{}", index + 1)))
}

fn as_str(value: &Value, module: usize, span: Span) -> R<String> {
    match value {
        Value::Str(s) => Ok(s.to_string()),
        other => Err(err(
            module,
            span,
            format!("expected `string`, found `{}`", other.type_name()),
        )),
    }
}

fn bytes_of(value: &Value, module: usize, span: Span) -> R<Vec<u8>> {
    match value {
        Value::Bytes(b) => Ok(b.borrow().to_vec()),
        Value::MemView(m) => Ok(m.data.borrow()[m.offset..m.offset + m.len].to_vec()),
        other => Err(err(
            module,
            span,
            format!("expected `byte[]`, found `{}`", other.type_name()),
        )),
    }
}

/// Borrow a zero-copy window (`Rc` handle, base offset, window length) from a
/// `byte[]` / `memview` value. Returns `None` for any other type.
fn bytes_window(value: &Value) -> Option<(Rc<RefCell<Vec<u8>>>, usize, usize)> {
    match value {
        Value::Bytes(b) => Some((b.clone(), 0, b.borrow().len())),
        Value::MemView(m) => Some((m.data.clone(), m.offset, m.len)),
        _ => None,
    }
}

fn as_i64(value: &Value, module: usize, span: Span) -> R<i64> {
    value.as_i64().ok_or_else(|| {
        err(
            module,
            span,
            format!("expected an integer, found `{}`", value.type_name()),
        )
    })
}

pub(crate) fn hmac_sha256_bytes(key: &[u8], message: &[u8]) -> Result<Vec<u8>, String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|e| e.to_string())?;
    mac.update(message);
    Ok(mac.finalize().into_bytes().to_vec())
}

pub(crate) fn pbkdf2_sha256_hex(password: &[u8], salt: &[u8], iterations: u32) -> Result<String, String> {
    if iterations == 0 {
        return Err("iterations must be greater than zero".to_string());
    }
    let mut block_salt = salt.to_vec();
    block_salt.extend_from_slice(&1u32.to_be_bytes());
    let mut u = hmac_sha256_bytes(password, &block_salt)?;
    let mut out = u.clone();
    for _ in 1..iterations {
        u = hmac_sha256_bytes(password, &u)?;
        for (slot, byte) in out.iter_mut().zip(u.iter()) {
            *slot ^= *byte;
        }
    }
    Ok(hex::encode(out))
}

fn http_request_line(request: &str) -> (&str, &str) {
    let line = request.lines().next().unwrap_or_default();
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    (method, target)
}

pub(crate) fn http_request_method(request: &str) -> String {
    http_request_line(request).0.to_string()
}

pub(crate) fn http_request_path(request: &str) -> String {
    http_request_line(request)
        .1
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .to_string()
}

pub(crate) fn http_request_query(request: &str) -> String {
    let target = http_request_line(request).1;
    target
        .split_once('?')
        .map(|(_, query)| query.split('#').next().unwrap_or_default().to_string())
        .unwrap_or_default()
}

pub(crate) fn http_request_header(request: &str, name: &str) -> String {
    let wanted = name.to_ascii_lowercase();
    for line in request.lines().skip(1) {
        if line.is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            if key.trim().eq_ignore_ascii_case(&wanted) {
                return value.trim().to_string();
            }
        }
    }
    String::new()
}

pub(crate) fn http_response_text(status: i64, content_type: &str, body: &str) -> String {
    let reason = match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "OK",
    };
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn as_f64(value: &Value, module: usize, span: Span) -> R<f64> {
    value.as_f64().ok_or_else(|| {
        err(
            module,
            span,
            format!("expected a number, found `{}`", value.type_name()),
        )
    })
}

fn as_bool(value: &Value, module: usize, span: Span) -> R<bool> {
    match value {
        Value::Bool(b) => Ok(*b),
        other => Err(err(
            module,
            span,
            format!("expected `bool`, found `{}`", other.type_name()),
        )),
    }
}

fn as_fn(value: &Value, module: usize, span: Span) -> R<Rc<FnValue>> {
    match value {
        Value::Fn(f) => Ok(f.clone()),
        other => Err(err(
            module,
            span,
            format!(
                "expected a function reference, found `{}`",
                other.type_name()
            ),
        )),
    }
}

fn call_fn_bool<H: Host>(vm: &mut Vm<H>, f: &FnValue, args: Vec<Value>, span: Span) -> R<bool> {
    let value = vm.call_function(f.module, &f.name, args, span)?;
    as_bool(&value, f.module, span)
}

fn as_json(value: &Value, module: usize, span: Span) -> R<Rc<RefCell<JsonValue>>> {
    match value {
        Value::Json(v) => Ok(v.clone()),
        other => Err(err(
            module,
            span,
            format!("expected `json`, found `{}`", other.type_name()),
        )),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn serve_http<H: Host>(
    vm: &mut Vm<H>,
    port: u16,
    handler: &str,
    module: usize,
    span: Span,
) -> R<Value> {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind(("0.0.0.0", port)).map_err(|e| {
        err(
            module,
            span,
            format!("http.serve: cannot bind port {}: {}", port, e),
        )
    })?;
    for incoming in listener.incoming() {
        let mut stream = match incoming {
            Ok(stream) => stream,
            Err(_) => continue,
        };
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let header_end = loop {
            match stream.read(&mut buf) {
                Ok(0) => break None,
                Ok(n) => {
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break Some(pos + 4);
                    }
                    if raw.len() > 1024 * 1024 {
                        break None;
                    }
                }
                Err(_) => break None,
            }
        };
        let Some(header_end) = header_end else {
            continue;
        };
        let header_text = String::from_utf8_lossy(&raw[..header_end]).to_string();
        let content_length = header_text
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                if key.eq_ignore_ascii_case("content-length") {
                    value.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        let mut body = raw[header_end..].to_vec();
        while body.len() < content_length {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => body.extend_from_slice(&buf[..n]),
                Err(_) => break,
            }
        }
        body.truncate(content_length);
        let request = format!("{}{}", header_text, String::from_utf8_lossy(&body));
        let response = match vm.run_function(module, handler, vec![Value::str(request)]) {
            Ok(value) => value.display(),
            Err(diagnostics) => {
                let message = diagnostics
                    .iter()
                    .map(|d| d.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; ");
                format!("HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{}", message)
            }
        };
        let response = if response.starts_with("HTTP/") {
            response
        } else {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}",
                response.len(),
                response
            )
        };
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
    }
    Ok(Value::Void)
}

fn simd_memory(op: SimdOp, memory: SimdMemory, args: &[Value], module: usize, span: Span) -> R<Value> {
    let bounds = || err(module, span, format!("{}: byte range out of bounds", op.name()));
    let bad_args = || err(module, span, format!("invalid operands for {}", op.name()));
    let window = |offset: i64, width: usize| -> R<std::ops::Range<usize>> {
        let start = usize::try_from(offset).map_err(|_| bounds())?;
        let end = start.checked_add(width).ok_or_else(bounds)?;
        Ok(start..end)
    };
    let offset = |value: i64| -> R<i64> {
        i32::try_from(value).map(i64::from).map_err(|_| bounds())
    };
    if op.is_tail() {
        const WORD: usize = std::mem::size_of::<u32>();
        let limit = usize::from(SimdOp::TAIL_MAX);
        let width = |count: i64| -> R<usize> {
            usize::try_from(count).ok().filter(|&count| count <= limit)
                .map(|count| count * WORD).ok_or_else(bounds)
        };
        return match (memory.writes, args) {
            (false, [Value::Bytes(data), Value::Int(offset_value), Value::Int(count)]) => {
                let data = data.borrow();
                let bytes = data.get(window(offset(*offset_value)?, width(*count)?)?).ok_or_else(bounds)?;
                let mut words = [0u32; 4];
                for (lane, raw) in words.iter_mut().zip(bytes.chunks_exact(WORD)) {
                    let mut word = [0; WORD];
                    word.copy_from_slice(raw);
                    *lane = u32::from_le_bytes(word);
                }
                Ok(match memory.element {
                    SimdElement::Int32 => Value::Int32x4(Int32x4(words.map(|word| word as i32))),
                    SimdElement::Float32 => Value::Float32x4(Float32x4(words.map(f32::from_bits))),
                })
            }
            (true, [Value::Bytes(data), Value::Int(offset_value), Value::Int(count), vector]) => {
                let words = match (memory.element, vector) {
                    (SimdElement::Int32, Value::Int32x4(v)) => v.0.map(|lane| lane as u32),
                    (SimdElement::Float32, Value::Float32x4(v)) => v.0.map(f32::to_bits),
                    _ => return Err(bad_args()),
                };
                let mut data = data.borrow_mut();
                // Validate against the logical length before any prefix write.
                let bytes = data.get_mut(window(offset(*offset_value)?, width(*count)?)?).ok_or_else(bounds)?;
                for (raw, word) in bytes.chunks_exact_mut(WORD).zip(words) {
                    raw.copy_from_slice(&word.to_le_bytes());
                }
                Ok(Value::Void)
            }
            _ => Err(bad_args()),
        };
    }
    match (memory.writes, args) {
        (false, [Value::Bytes(data), Value::Int(offset_value)]) => {
            let data = data.borrow();
            let bytes = data.get(window(offset(*offset_value)?, SimdMemory::WIDTH)?).ok_or_else(bounds)?;
            let (chunks, _) = bytes.as_chunks::<4>();
            let words: [u32; 4] = std::array::from_fn(|i| u32::from_le_bytes(chunks[i]));
            Ok(match memory.element {
                SimdElement::Int32 => Value::Int32x4(Int32x4(words.map(|word| word as i32))),
                SimdElement::Float32 => Value::Float32x4(Float32x4(words.map(f32::from_bits))),
            })
        }
        (true, [Value::Bytes(data), Value::Int(offset_value), vector]) => {
            let words = match (memory.element, vector) {
                (SimdElement::Int32, Value::Int32x4(v)) => v.0.map(|lane| lane as u32),
                (SimdElement::Float32, Value::Float32x4(v)) => v.0.map(f32::to_bits),
                _ => return Err(bad_args()),
            };
            let mut data = data.borrow_mut();
            // Validate the entire unaligned window before touching the first byte.
            let bytes = data.get_mut(window(offset(*offset_value)?, SimdMemory::WIDTH)?).ok_or_else(bounds)?;
            for (dst, word) in bytes.chunks_exact_mut(4).zip(words) {
                dst.copy_from_slice(&word.to_le_bytes());
            }
            Ok(Value::Void)
        }
        _ => Err(bad_args()),
    }
}

/// CLIF scalar `fmin` semantics over binary32: NaN propagates; equal zeros
/// OR their sign bits (min keeps `-0` unless both are `+0`); equal non-zero
/// lanes return the lane itself.
fn f32_min(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        return f32::NAN;
    }
    if a == b {
        if a == 0.0 {
            return if a.is_sign_negative() || b.is_sign_negative() { -0.0 } else { 0.0 };
        }
        return a;
    }
    if a < b { a } else { b }
}

/// CLIF scalar `fmax` semantics over binary32: NaN propagates; equal zeros
/// AND their sign bits (max keeps `+0` unless both are `-0`); equal non-zero
/// lanes return the lane itself.
fn f32_max(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        return f32::NAN;
    }
    if a == b {
        if a == 0.0 {
            return if a.is_sign_negative() && b.is_sign_negative() { -0.0 } else { 0.0 };
        }
        return a;
    }
    if a > b { a } else { b }
}

pub(crate) fn call_simd(op: SimdOp, args: &[Value], module: usize, span: Span) -> R<Value> {
    use crate::ir::{SimdWordBits, SimdWordShiftKind};
    if let Some(memory) = op.memory() {
        return simd_memory(op, memory, args, module, span);
    }
    match (op, args) {
        (SimdOp::Int32x4, [Value::Int(a), Value::Int(b), Value::Int(c), Value::Int(d)]) => {
            let lane = |n: i64| {
                i32::try_from(n).map_err(|_| err(module, span, "lane does not fit in `int32`"))
            };
            let lanes = [lane(*a)?, lane(*b)?, lane(*c)?, lane(*d)?];
            Ok(Value::Int32x4(Int32x4(lanes)))
        }
        (SimdOp::Float32x4, [Value::Float(a), Value::Float(b), Value::Float(c), Value::Float(d)]) => {
            Ok(Value::Float32x4(Float32x4([*a as f32, *b as f32, *c as f32, *d as f32])))
        }
        (SimdOp::AddFloat32 | SimdOp::MulFloat32, [Value::Float32x4(a), Value::Float32x4(b)]) => {
            let lanes = std::array::from_fn(|i| match op {
                SimdOp::AddFloat32 => a.0[i] + b.0[i],
                SimdOp::MulFloat32 => a.0[i] * b.0[i],
                _ => unreachable!(),
            });
            Ok(Value::Float32x4(Float32x4(lanes)))
        }
        (
            SimdOp::AddFloat32Canonical | SimdOp::SubFloat32Canonical
            | SimdOp::MulFloat32Canonical | SimdOp::DivFloat32Canonical,
            [Value::Float32x4(a), Value::Float32x4(b)],
        ) => {
            let lanes = std::array::from_fn(|i| {
                let result = match op {
                    SimdOp::AddFloat32Canonical => a.0[i] + b.0[i],
                    SimdOp::SubFloat32Canonical => a.0[i] - b.0[i],
                    SimdOp::MulFloat32Canonical => a.0[i] * b.0[i],
                    SimdOp::DivFloat32Canonical => a.0[i] / b.0[i],
                    _ => unreachable!(),
                };
                f32::from_bits(canonical_f32_bits(result.to_bits()))
            });
            Ok(Value::Float32x4(Float32x4(lanes)))
        }
        (SimdOp::Float32x4ToRawBits, [Value::Float32x4(v)]) => {
            Ok(Value::Int32x4(Int32x4(v.0.map(|lane| lane.to_bits() as i32))))
        }
        (SimdOp::Float32x4FromRawBits, [Value::Int32x4(v)]) => {
            Ok(Value::Float32x4(Float32x4(v.0.map(|word| f32::from_bits(word as u32)))))
        }
        (SimdOp::PermuteInt32(perm), [Value::Int32x4(v)]) => {
            Ok(Value::Int32x4(Int32x4(perm.lanes().map(|i| v.0[usize::from(i)]))))
        }
        (SimdOp::PermuteFloat32(perm), [Value::Float32x4(v)]) => {
            Ok(Value::Float32x4(Float32x4(perm.lanes().map(|i| v.0[usize::from(i)]))))
        }
        (SimdOp::LessFloat32, [Value::Float32x4(a), Value::Float32x4(b)]) => {
            let relation = op.ordered_relation().expect("checked ordered float predicate");
            let mut lanes = [0i32; 4];
            for (i, lane) in lanes.iter_mut().enumerate() {
                let ordered_less = relation.evaluate(f64::from(a.0[i]), f64::from(b.0[i]))
                    .map_err(|trap| err(module, span, trap.message()))?;
                *lane = if ordered_less { -1 } else { 0 };
            }
            Ok(Value::Int32x4(Int32x4(lanes)))
        }
        (SimdOp::SelectFloat32, [Value::Int32x4(mask), Value::Float32x4(yes), Value::Float32x4(no)]) => {
            let lanes = std::array::from_fn(|i| if mask.0[i] != 0 { yes.0[i] } else { no.0[i] });
            Ok(Value::Float32x4(Float32x4(lanes)))
        }
        (SimdOp::Int32WordBits(SimdWordBits::And), [Value::Int32x4(a), Value::Int32x4(b)]) => {
            Ok(Value::Int32x4(Int32x4(std::array::from_fn(|i| a.0[i] & b.0[i]))))
        }
        (SimdOp::Int32WordBits(SimdWordBits::Or), [Value::Int32x4(a), Value::Int32x4(b)]) => {
            Ok(Value::Int32x4(Int32x4(std::array::from_fn(|i| a.0[i] | b.0[i]))))
        }
        (SimdOp::Int32WordBits(SimdWordBits::Xor), [Value::Int32x4(a), Value::Int32x4(b)]) => {
            Ok(Value::Int32x4(Int32x4(std::array::from_fn(|i| a.0[i] ^ b.0[i]))))
        }
        (SimdOp::Int32WordBits(SimdWordBits::Not), [Value::Int32x4(a)]) => {
            Ok(Value::Int32x4(Int32x4(a.0.map(|lane| !lane))))
        }
        (SimdOp::Int32WordBits(SimdWordBits::Select),
            [Value::Int32x4(bits), Value::Int32x4(yes), Value::Int32x4(no)]) => {
            let lanes = std::array::from_fn(|i| (bits.0[i] & yes.0[i]) | (!bits.0[i] & no.0[i]));
            Ok(Value::Int32x4(Int32x4(lanes)))
        }
        (SimdOp::Int32WordShift(shift), [Value::Int32x4(a)]) => {
            let lanes = a.0.map(|lane| match shift.kind() {
                SimdWordShiftKind::Left => ((lane as u32) << shift.count()) as i32,
                SimdWordShiftKind::RightLogical => ((lane as u32) >> shift.count()) as i32,
                SimdWordShiftKind::RightArithmetic => lane >> shift.count(),
            });
            Ok(Value::Int32x4(Int32x4(lanes)))
        }
        (SimdOp::LessInt32, [Value::Int32x4(a), Value::Int32x4(b)]) => {
            let lanes = std::array::from_fn(|i| if a.0[i] < b.0[i] { -1 } else { 0 });
            Ok(Value::Int32x4(Int32x4(lanes)))
        }
        (SimdOp::SelectInt32, [Value::Int32x4(mask), Value::Int32x4(yes), Value::Int32x4(no)]) => {
            let lanes = std::array::from_fn(|i| if mask.0[i] != 0 { yes.0[i] } else { no.0[i] });
            Ok(Value::Int32x4(Int32x4(lanes)))
        }
        (SimdOp::MinInt32, [Value::Int32x4(a), Value::Int32x4(b)]) => {
            Ok(Value::Int32x4(Int32x4(std::array::from_fn(|i| a.0[i].min(b.0[i])))))
        }
        (SimdOp::MaxInt32, [Value::Int32x4(a), Value::Int32x4(b)]) => {
            Ok(Value::Int32x4(Int32x4(std::array::from_fn(|i| a.0[i].max(b.0[i])))))
        }
        (SimdOp::ClampInt32, [Value::Int32x4(value), Value::Int32x4(lo), Value::Int32x4(hi)]) => {
            // Explicit composition, not i32::clamp: inverted ranges also
            // have a defined result (the upper lane), without a panic.
            let lanes = std::array::from_fn(|i| value.0[i].max(lo.0[i]).min(hi.0[i]));
            Ok(Value::Int32x4(Int32x4(lanes)))
        }
        (SimdOp::SumWideInt32, [Value::Int32x4(words)]) => {
            // Widen each signed lane before adding; even the extremal sum
            // of four lanes is exact in i64.
            Ok(Value::Int(words.0.iter().copied().map(i64::from).sum::<i64>()))
        }
        (SimdOp::SumFloat32, [Value::Float32x4(v)]) => {
            // Fixed left-to-right order v0+v1+v2+v3; each addition rounds to
            // binary32 exactly like `Simd.AddFloat32`, no FMA, no NaN
            // payload canonicalization. NaN lanes propagate by IEEE rules.
            let total = (v.0[0] + v.0[1]) + v.0[2] + v.0[3];
            Ok(Value::Float(f64::from(total)))
        }
        (SimdOp::MinFloat32, [Value::Float32x4(v)]) => {
            // Fixed left-to-right order v0, v1, v2, v3: min(min(min(v0, v1), v2), v3).
            // CLIF scalar `fmin` rule: a NaN lane makes the whole reduction
            // NaN; the NaN payload is not preserved. Mixed signed zeros: min
            // keeps -0, matching the x64 scalar min sequence.
            let mut acc = v.0[0];
            for &lane in &v.0[1..] {
                acc = f32_min(acc, lane);
            }
            Ok(Value::Float(f64::from(acc)))
        }
        (SimdOp::MaxFloat32, [Value::Float32x4(v)]) => {
            // Fixed left-to-right order v0, v1, v2, v3: max(max(max(v0, v1), v2), v3).
            // NaN propagates like `MinFloat32`; mixed signed zeros: max keeps +0.
            let mut acc = v.0[0];
            for &lane in &v.0[1..] {
                acc = f32_max(acc, lane);
            }
            Ok(Value::Float(f64::from(acc)))
        }
        (SimdOp::MaskBits, [Value::Int32x4(mask)]) => {
            // Lane zero contributes the low bit, regardless of memory or sign.
            let bits = mask.0.iter().enumerate().fold(0, |bits, (i, lane)| {
                bits | (u64::from(*lane != 0) << i)
            });
            Ok(Value::UInt(bits))
        }
        (SimdOp::LaneFloat32(index), [Value::Float32x4(v)]) => {
            let lane = v.0.get(usize::from(index))
                .ok_or_else(|| err(module, span, "`Simd.LaneFloat32` index must be in 0..3"))?;
            Ok(Value::Float(f64::from(*lane)))
        }
        (SimdOp::Add | SimdOp::Sub | SimdOp::Mul, [Value::Int32x4(a), Value::Int32x4(b)]) => {
            let operation: fn(i32, i32) -> i32 = match op {
                SimdOp::Add => i32::wrapping_add,
                SimdOp::Sub => i32::wrapping_sub,
                SimdOp::Mul => i32::wrapping_mul,
                _ => unreachable!(),
            };
            let lanes = std::array::from_fn(|i| operation(a.0[i], b.0[i]));
            Ok(Value::Int32x4(Int32x4(lanes)))
        }
        (SimdOp::Lane(index), [Value::Int32x4(v)]) => {
            let lane = v.0.get(usize::from(index))
                .ok_or_else(|| err(module, span, "`Simd.Lane` index must be in 0..3"))?;
            Ok(Value::Int(i64::from(*lane)))
        }
        (SimdOp::SizeOf, [Value::Int32x4(_)]) => {
            Ok(Value::Int(std::mem::size_of::<Int32x4>() as i64))
        }
        (SimdOp::AlignOf, [Value::Int32x4(_)]) => {
            Ok(Value::Int(std::mem::align_of::<Int32x4>() as i64))
        }
        _ => Err(err(module, span, format!("invalid arguments to `{}`", op.name()))),
    }
}

pub(crate) fn apply_assertion<H: Host>(
    vm: &mut Vm<H>,
    failure: AssertionFailure,
    args: &[Value],
    checked_class_equal: Option<bool>,
    module: usize,
    span: Span,
) -> R<Value> {
    let left = arg(args, 0, module, span)?;
    let (predicate, comparison) = if let Some(op) = failure.comparison_operator() {
        let right = arg(args, 1, module, span)?;
        (checked_class_equal.unwrap_or_else(|| values_equal(&left, &right)), Some((op, right)))
    } else {
        (as_bool(&left, module, span)?, None)
    };
    if predicate == failure.expected() {
        return Ok(Value::Void);
    }

    let message = failure.message();
    let captured = vm.capture_task_panic(message);
    let mut error = if captured {
        err(module, span, message)
    } else if let Some((op, right)) = comparison {
        err(module, span, format!("assertion failed: `{}` {op} `{}`", left.display(), right.display()))
    } else {
        err(module, span, message)
    };
    error.captured_task_panic = captured;
    Err(error)
}

pub fn call_builtin<H: Host>(
    vm: &mut Vm<H>,
    name: &str,
    args: Vec<Value>,
    module: usize,
    span: Span,
) -> Result<Value, RuntimeError> {
    // The checked operands have already run. Do not enter a shared file
    // registry or perform the operation until the candidate is committed.
    vm.admit_builtin(name, module, span)?;
    // The embedding builtin adapter takes evaluated values, but uses the
    // same typed assertion decision as an ordinary checked call.
    if let Some(failure) = AssertionFailure::from_builtin(name) {
        return apply_assertion(vm, failure, &args, None, module, span);
    }
    match name {
        "Option.IsSome" | "Option.IsNone" => {
            let value = arg(&args, 0, module, span)?;
            let Some(variant) = value.inline_variant() else {
                return Err(err(module, span, format!("`{name}` expects an Option operand")));
            };
            let is_some = variant == InlineVariant::Some;
            Ok(Value::Bool(if name == "Option.IsSome" { is_some } else { !is_some }))
        }
        "Option.UnwrapOr" => {
            let option = arg(&args, 0, module, span)?;
            let fallback = arg(&args, 1, module, span)?;
            match option.inline_variant() {
                Some(InlineVariant::Some) => Ok(option.inline_payload().unwrap_or(fallback)),
                _ => Ok(fallback),
            }
        }
        "Result.IsOk" | "Result.IsErr" => {
            let value = arg(&args, 0, module, span)?;
            let Some(variant) = value.inline_variant() else {
                return Err(err(module, span, format!("`{name}` expects a Result operand")));
            };
            let is_ok = variant == InlineVariant::Ok;
            Ok(Value::Bool(if name == "Result.IsOk" { is_ok } else { !is_ok }))
        }
        "Result.UnwrapOr" => {
            let result = arg(&args, 0, module, span)?;
            let fallback = arg(&args, 1, module, span)?;
            match result.inline_variant() {
                Some(InlineVariant::Ok) => Ok(result.inline_payload().unwrap_or(fallback)),
                _ => Ok(fallback),
            }
        }
        "Result.ErrorOr" => {
            let result = arg(&args, 0, module, span)?;
            let fallback = arg(&args, 1, module, span)?;
            match result.inline_variant() {
                Some(InlineVariant::Err) => Ok(result.inline_payload().unwrap_or(fallback)),
                _ => Ok(fallback),
            }
        }
        "Ptr.Null" | "Ptr.Alloc" | "Ptr.Free" | "Ptr.Add" | "Ptr.Cast" | "Ptr.IsNull"
        | "Ptr.LoadI32" | "Ptr.StoreI32" | "Ptr.LoadI64" | "Ptr.StoreI64" | "Ptr.LoadU8"
        | "Ptr.LoadF64" | "Ptr.StoreF64" | "Ptr.LoadPtr" | "Ptr.StorePtr"
        | "Ptr.CallI32" | "Ptr.CallI64" | "Ptr.CallF64" | "Ptr.CallVoid" | "Ptr.Resolve"
        | "Ptr.ReadWide" | "Ptr.ReadCstr" | "Ptr.ToCstr" | "Ptr.CallPtr"
        | "Lib.Open" | "Lib.Sym" | "Lib.Close" => {
            if !vm.host().allow_native_pointer() {
                return Err(err(
                    module,
                    span,
                    "native pointer / dynamic-library capability `NativePointer` is disabled by the embed host policy",
                )
                .with_code("E_MODULE_DENIED"));
            }
            crate::ffi_ptr::ptr_call(name, &args, module, span)
        }
        "Io.Print" | "Io.Println" | "Io.Eprintln" => {
            let value = arg(&args, 0, module, span)?;
            let mut text = value.display();
            if name != "Io.Print" {
                text.push('\n');
            }
            vm.write_console(text, name == "Io.Eprintln", module, span)?;
            Ok(Value::Void)
        }
        "Io.ReadLine" => Ok(Value::str(vm.host().read_line().unwrap_or_default())),
        "Io.ReadAllStdin" => Ok(Value::str(vm.host().read_all_stdin().unwrap_or_default())),
        "Io.ReadChunk" => {
            let m = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let n = m.clamp(1, 4 * 1024 * 1024) as usize;
            Ok(Value::bytes(vm.host().read_stdin_chunk(n).unwrap_or_default()))
        }
        "Io.Flush" => Ok(Value::Void),
        "Io.ReadBytes" => io_read_bytes(vm, &args, module, span),
        "Io.WriteBytes" => io_write_bytes(vm, &args, module, span),
        "Math.Float64ToBits" => {
            let Value::Float(value) = arg(&args, 0, module, span)? else {
                return Err(err(module, span, "Math.Float64ToBits expects float64"));
            };
            Ok(Value::UInt(crate::ir::canonical_f64_bits(value.to_bits())))
        }
        "Math.Float64FromBits" => {
            let Value::UInt(bits) = arg(&args, 0, module, span)? else {
                return Err(err(module, span, "Math.Float64FromBits expects uint64"));
            };
            Ok(Value::Float(f64::from_bits(crate::ir::canonical_f64_bits(bits))))
        }
        "Math.Float32ToBits" => {
            let Value::Float(value) = arg(&args, 0, module, span)? else {
                return Err(err(module, span, "Math.Float32ToBits expects float32"));
            };
            Ok(Value::UInt(u64::from(numeric_f32_bits(value))))
        }
        "Math.Float32FromBits" => {
            let Value::UInt(bits) = arg(&args, 0, module, span)? else {
                return Err(err(module, span, "Math.Float32FromBits expects uint32"));
            };
            let bits = u32::try_from(bits)
                .map_err(|_| err(module, span, "Math.Float32FromBits expects uint32"))?;
            Ok(Value::Float(numeric_f32_value(bits)))
        }
        "Math.Abs" => Ok(Value::Float(
            as_f64(&arg(&args, 0, module, span)?, module, span)?.abs(),
        )),
        "Math.Sqrt" => Ok(Value::Float(
            as_f64(&arg(&args, 0, module, span)?, module, span)?.sqrt(),
        )),
        "Math.Floor" => Ok(Value::Float(
            as_f64(&arg(&args, 0, module, span)?, module, span)?.floor(),
        )),
        "Math.Ceil" => Ok(Value::Float(
            as_f64(&arg(&args, 0, module, span)?, module, span)?.ceil(),
        )),
        "Math.Round" => Ok(Value::Float(
            as_f64(&arg(&args, 0, module, span)?, module, span)?.round_ties_even(),
        )),
        "Math.Sin" => Ok(Value::Float(
            as_f64(&arg(&args, 0, module, span)?, module, span)?.sin(),
        )),
        "Math.Cos" => Ok(Value::Float(
            as_f64(&arg(&args, 0, module, span)?, module, span)?.cos(),
        )),
        "Math.Tan" => Ok(Value::Float(
            as_f64(&arg(&args, 0, module, span)?, module, span)?.tan(),
        )),
        "Math.Log" => Ok(Value::Float(
            as_f64(&arg(&args, 0, module, span)?, module, span)?.ln(),
        )),
        "Math.Exp" => Ok(Value::Float(
            as_f64(&arg(&args, 0, module, span)?, module, span)?.exp(),
        )),
        "Math.Atan2" => {
            let a = as_f64(&arg(&args, 0, module, span)?, module, span)?;
            let b = as_f64(&arg(&args, 1, module, span)?, module, span)?;
            Ok(Value::Float(a.atan2(b)))
        }
        "Math.Pow" => {
            let a = as_f64(&arg(&args, 0, module, span)?, module, span)?;
            let b = as_f64(&arg(&args, 1, module, span)?, module, span)?;
            let result = crate::ir::DyadicFloat64Pow::evaluate(a, b).unwrap_or_else(|| a.powf(b));
            Ok(Value::Float(result))
        }
        "Math.Min" => {
            let a = as_f64(&arg(&args, 0, module, span)?, module, span)?;
            let b = as_f64(&arg(&args, 1, module, span)?, module, span)?;
            // Rust does not fix which equal zero min/max returns. For zero
            // pairs only the sign differs: OR picks -0, AND picks +0.
            Ok(Value::Float(if a == 0.0 && b == 0.0 {
                f64::from_bits(a.to_bits() | b.to_bits())
            } else {
                a.min(b)
            }))
        }
        "Math.Max" => {
            let a = as_f64(&arg(&args, 0, module, span)?, module, span)?;
            let b = as_f64(&arg(&args, 1, module, span)?, module, span)?;
            Ok(Value::Float(if a == 0.0 && b == 0.0 {
                f64::from_bits(a.to_bits() & b.to_bits())
            } else {
                a.max(b)
            }))
        }
        "Math.Iabs" => Ok(Value::Int(
            as_i64(&arg(&args, 0, module, span)?, module, span)?.wrapping_abs(),
        )),
        "Math.Imin" => {
            let a = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let b = as_i64(&arg(&args, 1, module, span)?, module, span)?;
            Ok(Value::Int(a.min(b)))
        }
        "Math.Imax" => {
            let a = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let b = as_i64(&arg(&args, 1, module, span)?, module, span)?;
            Ok(Value::Int(a.max(b)))
        }
        "Math.Pi" => Ok(Value::Float(std::f64::consts::PI)),
        "Math.Random" => Ok(Value::Float(vm.random_f64())),
        "Time.NowMs" => Ok(Value::Int(vm.host().now_ms())),
        "Time.NowUs" => {
            #[cfg(not(target_arch = "wasm32"))]
            {
                Ok(Value::Int(vm.host().monotonic_elapsed().as_micros() as i64))
            }
            #[cfg(target_arch = "wasm32")]
            {
                Ok(Value::Int(vm.host().now_ms() * 1000))
            }
        }
        "Time.SleepMs" => {
            let ms = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            // The browser VM has no blocking sleep. Use the call as a
            // cooperative yield point for deferred `go` tasks instead.
            #[cfg(target_arch = "wasm32")]
            vm.drain_coroutines();
            vm.sleep_builtin(ms, module, span)?;
            Ok(Value::Void)
        }
        "Thread.Id" => Ok(Value::Int(thread_id())),
        "Thread.AvailableParallelism" => Ok(Value::Int(vm.available_parallelism() as i64)),
        "Thread.YieldNow" => {
            #[cfg(target_arch = "wasm32")]
            vm.drain_coroutines();
            #[cfg(not(target_arch = "wasm32"))]
            std::thread::yield_now();
            Ok(Value::Void)
        }
        "Channel.Create" | "Channel.Buffered" => {
            let capacity = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            Ok(channel_create(capacity))
        }
        "Channel.Rendezvous" => {
            let capacity = args
                .first()
                .map(|value| as_i64(value, module, span))
                .transpose()?
                .unwrap_or(0);
            Ok(channel_create(capacity))
        }
        "Channel.Unlimited" => Ok(channel_create(1_000_000)),
        "Channel.Select" => Err(err(module, span, "Channel.Select requires a checked direct pair")),
        "Task.AfterMs" => {
            let delay = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            vm.launch_deadline(module, delay, span)
        }
        "Task.DeadlineFailureCode" => {
            let value = arg(&args, 0, module, span)?;
            let id = handle_id(&value, "Task").ok_or_else(|| err(module, span, "expected a Task"))?;
            task_deadline_failure(id, module, span).map(Value::Int)
        }
        "Task.LaunchResumable" => {
            let mut args = args.into_iter();
            let function = args.next().ok_or_else(|| err(module, span, "expected an async worker"))?;
            vm.launch_resumable(module, function, args, span)
        }
        "Task.Launch" | "Task.LaunchScoped" | "Task.LaunchFallible" => {
            // Pass the evaluated operands by ownership, not a second snapshot.
            let mut args = args.into_iter();
            let function = args.next().ok_or_else(|| err(module, span, "missing argument #1"))?;
            vm.launch_task(module, function, args.collect(), None, name != "Task.Launch", name == "Task.LaunchFallible", span)
        }
        "Task.LaunchWith" => {
            let mut args = args.into_iter();
            let token = args.next().ok_or_else(|| err(module, span, "missing argument #1"))?;
            let function = args.next().ok_or_else(|| err(module, span, "missing argument #2"))?;
            vm.launch_task(module, function, args.collect(), Some(token), false, false, span)
        }
        "Task.Cancel" => call_task_method(vm, "Cancel", &arg(&args, 0, module, span)?, module, span),
        "Task.Join" => call_task_method(vm, "Join", &arg(&args, 0, module, span)?, module, span),
        "Task.IsDone" => {
            call_task_method(vm, "IsDone", &arg(&args, 0, module, span)?, module, span)
        }
        "Task.IsCancelled" => {
            call_task_method(vm, "IsCancelled", &arg(&args, 0, module, span)?, module, span)
        }
        "Cancel.Token" | "Cancellation.Token" => Ok(new_token()),
        "Cancel.Cancel" | "Cancellation.Cancel" => {
            call_token_method("Cancel", &arg(&args, 0, module, span)?, module, span)
        }
        "Cancel.IsCancelled" | "Cancellation.IsCancelled" => {
            call_token_method("IsCancelled", &arg(&args, 0, module, span)?, module, span)
        }
        "Random.Int" => {
            let min = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let max = as_i64(&arg(&args, 1, module, span)?, module, span)?;
            if max <= min {
                return Ok(Value::Int(min));
            }
            let range = (max - min) as u64;
            Ok(Value::Int(min + (vm.random_u64() % range) as i64))
        }
        "Random.Float" => Ok(Value::Float(vm.random_f64())),
        "Len" => {
            let value = arg(&args, 0, module, span)?;
            match value {
                Value::Str(s) => Ok(Value::Int(s.chars().count() as i64)),
                Value::Array(items) => Ok(Value::Int(items.borrow().len() as i64)),
                Value::List(items) => Ok(Value::Int(items.borrow().len() as i64)),
                Value::Map(map) => Ok(Value::Int(map.borrow().len() as i64)),
                Value::Set(set) => Ok(Value::Int(set.borrow().len() as i64)),
                Value::Queue(queue) => Ok(Value::Int(queue.borrow().len() as i64)),
                Value::Json(json) => {
                    let json = json.borrow();
                    Ok(Value::Int(
                        json.as_array()
                            .map(|a| a.len())
                            .or_else(|| json.as_object().map(|o| o.len()))
                            .or_else(|| json.as_str().map(|s| s.chars().count()))
                            .unwrap_or(0) as i64,
                    ))
                }
                other => Err(err(
                    module,
                    span,
                    format!("`len` does not support `{}`", other.type_name()),
                )),
            }
        }
        "ToString" => Ok(Value::str(arg(&args, 0, module, span)?.display())),
        "ParseI32" | "ParseI64" => {
            let width = SignedDecimal::builtin(name).expect("resolved signed decimal builtin");
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            signed_decimal(width, &text, module, span)
        }
        "ParseF64" => {
            let s = as_str(&arg(&args, 0, module, span)?, module, span)?;
            s.trim()
                .parse::<f64>()
                .map(Value::Float)
                .map_err(|_| err(module, span, format!("cannot parse `{}` as f64", s)))
        }
        "Panic" => {
            let message = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let mut error = err(module, span, &message);
            error.captured_task_panic = vm.capture_task_panic(&message);
            Err(error)
        }
        "Reflect.TypeOf" => {
            let value = arg(&args, 0, module, span)?;
            Ok(Value::str(value.type_name()))
        }
        "Reflect.IsType" => {
            let value = arg(&args, 0, module, span)?;
            let target = as_str(&arg(&args, 1, module, span)?, module, span)?;
            if target == "Any" {
                return Ok(Value::Bool(true));
            }
            let project = vm.project();
            let probe = match project {
                Some(p) => crate::reflection::type_probe::resolve(&target, &p.structs, &p.interfaces)
                    .map_err(|message| err(module, span, message))?,
                None => None,
            };
            let matches = match &value {
                Value::Obj(handle) => {
                    let obj = handle.borrow();
                    if obj.is_runtime_resource() {
                        probe.is_none() && obj.key == target
                    } else {
                        project
                            .and_then(|p| p.structs.get(&obj.key))
                            .zip(probe)
                            .is_some_and(|(actual, probe)| probe.matches(actual))
                    }
                }
                _ => probe.is_none() && value.type_name() == target,
            };
            Ok(Value::Bool(matches))
        }
        "Reflect.Kind" => {
            let target = as_str(&arg(&args, 0, module, span)?, module, span)?;
            reflect_policy_guard(&target, module, span)?;
            let kind = declaration(vm, &target, module, span)?.kind;
            Ok(Value::str(kind))
        }
        "Reflect.Fields" => {
            let target = as_str(&arg(&args, 0, module, span)?, module, span)?;
            reflect_policy_guard(&target, module, span)?;
            let fields = field_target(vm, &target, module, span)?.names();
            Ok(Value::array(fields.into_iter().map(Value::str).collect()))
        }
        "Reflect.Annotations" => {
            let target = as_str(&arg(&args, 0, module, span)?, module, span)?;
            reflect_policy_guard(&target, module, span)?;
            let annos = declaration(vm, &target, module, span)?.names();
            Ok(Value::array(annos.into_iter().map(Value::str).collect()))
        }
        "Reflect.Has" => {
            let target = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let anno = as_str(&arg(&args, 1, module, span)?, module, span)?;
            reflect_policy_guard(&target, module, span)?;
            let has = declaration(vm, &target, module, span)?.has(&anno);
            Ok(Value::Bool(has))
        }
        "Reflect.Get" => {
            let target = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let anno = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let key = as_str(&arg(&args, 2, module, span)?, module, span)?;
            reflect_policy_guard(&target, module, span)?;
            let value = declaration(vm, &target, module, span)?.get(&anno, &key);
            Ok(Value::str(value))
        }
        "Reflect.FieldType" => {
            let target = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let field = as_str(&arg(&args, 1, module, span)?, module, span)?;
            reflect_policy_guard(&target, module, span)?;
            let ty = field_target(vm, &target, module, span)?.type_name(&field);
            Ok(Value::str(ty))
        }
        "Reflect.FieldAnnotations" => {
            let target = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let field = as_str(&arg(&args, 1, module, span)?, module, span)?;
            reflect_policy_guard(&target, module, span)?;
            let annos = field_target(vm, &target, module, span)?.annotations(&field);
            Ok(Value::array(annos.into_iter().map(Value::str).collect()))
        }
        "Reflect.FieldGet" => {
            let target = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let field = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let anno = as_str(&arg(&args, 2, module, span)?, module, span)?;
            let key = as_str(&arg(&args, 3, module, span)?, module, span)?;
            reflect_policy_guard(&target, module, span)?;
            let value = field_target(vm, &target, module, span)?.get(&field, &anno, &key);
            Ok(Value::str(value))
        }
        // Dynamic VM names take the same initializer proof as literals.
        "Reflect.New" => {
            let target = as_str(&arg(&args, 0, module, span)?, module, span)?;
            reflect_policy_guard(&target, module, span)?;
            let Some(project) = vm.project() else {
                return Err(err(module, span, "reflect.new needs a loaded project"));
            };
            let plan = crate::reflection::DefaultConstructor::resolve(&target, project.structs.values())
                .map_err(|e| err(module, span, e.to_string()))?;
            let def = plan.definition();
            let fields = plan.fields()
                .map(|(name, _, kind)| (name.to_owned(), reflected_default(kind)))
                .collect();
            Ok(Value::obj(crate::value::Obj {
                key: def.key.clone(),
                name: def.name.clone(),
                fields,
            }))
        }
        "Reflect.FieldSet" => {
            let obj = arg(&args, 0, module, span)?;
            let field = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let Value::Obj(handle) = &obj else {
                return Err(err(module, span, "reflect.field_set expects an object"));
            };
            let borrowed = handle.borrow();
            if crate::checker::is_generic_class_instance_key(&borrowed.key) {
                return Err(err(module, span, "inferred generic classes cannot be mutated through reflection"));
            }
            // A dynamic spelling changes only which field is selected, not
            // the declaration that owns its permissions and physical slot.
            let project = vm.project()
                .ok_or_else(|| err(module, span, "Reflect.FieldSet requires a known concrete class"))?;
            let write = project.structs.get(&borrowed.key)
                .filter(|def| def.type_params.is_empty())
                .and_then(|def| crate::reflection::FieldWrite::resolve(def, &field))
                .ok_or_else(|| err(module, span, "Reflect.FieldSet requires a known concrete class"))?;
            drop(borrowed);
            write.apply(project, args).map_err(|message| err(module, span, message))
        }
        name if name.starts_with("Runtime.") => {
            if !args.is_empty() {
                return Err(err(module, span, format!("{name} expects no arguments")));
            }
            match name {
                "Runtime.Version" => Ok(Value::str(crate::runtime_info::LANGUAGE_VERSION)),
                _ => crate::runtime_info::call(name)
                    .map(Value::json)
                    .ok_or_else(|| err(module, span, format!("builtin namespace `Runtime` has no function `{}`", &name[8..]))),
            }
        }
        "Sys.Exec" => sys_exec(&args, module, span),
        name if name.starts_with("Sys.Sync") => {
            #[cfg(not(target_arch = "wasm32"))]
            {
                sys_call_sync(vm, name, &args, module, span)
            }
            #[cfg(target_arch = "wasm32")]
            {
                sys_call_wasm(vm, name, &args, module, span)
            }
        }
        name if name.starts_with("Sys.") => {
            #[cfg(not(target_arch = "wasm32"))]
            {
                sys_call_native(vm, name, &args, module, span)
            }
            #[cfg(target_arch = "wasm32")]
            {
                sys_call_wasm(vm, name, &args, module, span)
            }
        }
        "Fs.ReadToString" => fs_call(vm, "ReadToString", &args, module, span),
        "Fs.WriteString" => fs_call(vm, "WriteString", &args, module, span),
        "Fs.Exists" => fs_call(vm, "Exists", &args, module, span),
        "Fs.Remove" => fs_call(vm, "Remove", &args, module, span),
        "Fs.CreateDirAll" => fs_call(vm, "CreateDirAll", &args, module, span),
        "Fs.ListDir" => fs_call(vm, "ListDir", &args, module, span),
        "Fs.Cwd" => fs_call(vm, "Cwd", &args, module, span),
        "Fs.Canonicalize" => fs_call(vm, "Canonicalize", &args, module, span),
        "Os.Getenv" => {
            let key = as_str(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::str(vm.host().env(&key).unwrap_or_default()))
        }
        "Os.Args" => Ok(Value::array(
            vm.host().args().into_iter().map(Value::str).collect(),
        )),
        "Os.Platform" => Ok(Value::str(std::env::consts::OS)),
        "Net.TcpListen" | "Net.TcpAccept" | "Net.TcpConnect" | "Net.TryTcpConnect" | "Net.TryTcpExchange" | "Net.TryTcpSend" | "Net.TryTcpRecv" | "Net.TcpSend"
        | "Net.TcpSendHex" | "Net.TcpRecv" | "Net.TcpRecvHex" | "Net.UdpBind"
        | "Net.UdpSend" | "Net.UdpRecv" | "Net.Close" | "Net.SetTimeout" | "Net.LocalAddr"
        | "Net.PeerAddr" | "Net.TcpSendBytes" | "Net.TcpRecvInto" | "Net.UdpSendBytes"
        | "Net.UdpRecvInto" => net_call(vm, name, &args, module, span),
        "WebsocketConnect" | "WebsocketListen" | "WebsocketAccept" | "WebsocketSend" | "WebsocketRecv" | "WebsocketDisconnect" => {
            net_call(vm, name, &args, module, span)
        }
        "Log.Configure" => {
            let path = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let level_text = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let level = Level::parse(&level_text)
                .ok_or_else(|| err(module, span, format!("unknown log level `{}`", level_text)))?;
            let max_bytes = as_i64(&arg(&args, 2, module, span)?, module, span)?;
            let max_files = as_i64(&arg(&args, 3, module, span)?, module, span)?;
            #[cfg(target_arch = "wasm32")]
            if !path.is_empty() {
                return Err(err(
                    module,
                    span,
                    "log file sink is not available in the WebAssembly runtime",
                ));
            }
            let path = if path.is_empty() {
                None
            } else {
                Some(std::path::PathBuf::from(path))
            };
            logging::configure(path, level, max_bytes, max_files, false)
                .map_err(|e| err(module, span, e))?;
            Ok(Value::Void)
        }
        "Log.SetLevel" => {
            let level_text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let level = Level::parse(&level_text)
                .ok_or_else(|| err(module, span, format!("unknown log level `{}`", level_text)))?;
            logging::set_level(level).map_err(|e| err(module, span, e))?;
            Ok(Value::Void)
        }
        "Log.SetFormat" => {
            let format = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let parsed = Format::parse(&format).ok_or_else(|| {
                err(
                    module,
                    span,
                    format!("unknown log format `{}` (use pattern, text or json)", format),
                )
            })?;
            logging::set_format(parsed).map_err(|e| err(module, span, e))?;
            Ok(Value::Void)
        }
        "Log.SetAppender" => {
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let parsed = Appender::parse(&text).ok_or_else(|| {
                err(
                    module,
                    span,
                    format!("unknown log appender `{}` (use console, file or both)", text),
                )
            })?;
            logging::set_appender(parsed).map_err(|e| err(module, span, e))?;
            Ok(Value::Void)
        }
        "Log.SetLogger" => {
            let name = as_str(&arg(&args, 0, module, span)?, module, span)?;
            logging::set_logger(name).map_err(|e| err(module, span, e))?;
            Ok(Value::Void)
        }
        "Log.SetMaxLines" => {
            let lines = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            logging::set_max_lines(lines).map_err(|e| err(module, span, e))?;
            Ok(Value::Void)
        }
        "Log.SetClock" => {
            let ms = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            logging::set_clock(if ms < 0 { None } else { Some(ms) })
                .map_err(|e| err(module, span, e))?;
            Ok(Value::Void)
        }
        "Log.Level" => Ok(Value::str(logging::level_name())),
        "Log.Flush" => Ok(Value::Void),
        "Log.Trace" | "Log.Debug" | "Log.Info" | "Log.Warn" | "Log.Error" => {
            let level = match name {
                "Log.Trace" => Level::Trace,
                "Log.Debug" => Level::Debug,
                "Log.Info" => Level::Info,
                "Log.Warn" => Level::Warn,
                _ => Level::Error,
            };
            if !logging::enabled(level) {
                return Ok(Value::Void);
            }
            let template = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let message = logging::format_message(&template, &args[1..])
                .map_err(|e| err(module, span, e))?;
            let line = logging::record(level, &message, None).map_err(|e| err(module, span, e))?;
            if logging::console_enabled() {
                emit_log(vm, level, &line);
            }
            Ok(Value::Void)
        }
        "Log.InfoFields" | "Log.Event" => {
            let (level, message, fields) = if name == "Log.InfoFields" {
                (
                    Level::Info,
                    as_str(&arg(&args, 0, module, span)?, module, span)?,
                    arg(&args, 1, module, span)?,
                )
            } else {
                let level_text = as_str(&arg(&args, 0, module, span)?, module, span)?;
                let level = Level::parse(&level_text).ok_or_else(|| {
                    err(module, span, format!("unknown log level `{}`", level_text))
                })?;
                (
                    level,
                    as_str(&arg(&args, 1, module, span)?, module, span)?,
                    arg(&args, 2, module, span)?,
                )
            };
            let line = logging::record(level, &message, Some(&fields))
                .map_err(|e| err(module, span, e))?;
            if logging::console_enabled() {
                emit_log(vm, level, &line);
            }
            Ok(Value::Void)
        }
        "Json.Order.New" => Ok(Value::map(Vec::new())),
        "Json.Order.Parse" => {
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let w = crate::json_order::parse(&text)
                .map_err(|e| err(module, span, format!("invalid json: {}", e)))?;
            Ok(wj_to_value(w))
        }
        "Json.Order.Set" => {
            let object = arg(&args, 0, module, span)?;
            let key = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let value = arg(&args, 2, module, span)?;
            let map = match &object {
                Value::Map(m) => m.clone(),
                other => {
                    return Err(err(
                        module,
                        span,
                        format!("json.order object expected, found `{}`", other.type_name()),
                    ))
                }
            };
            let mut map = map.borrow_mut();
            if let Some((_, slot)) = map
                .iter_mut()
                .find(|(k, _)| json_order_key_eq(k, &key))
            {
                *slot = value;
            } else {
                map.push((Value::str(key), value));
            }
            Ok(Value::Void)
        }
        "Json.Order.Get" => {
            let object = arg(&args, 0, module, span)?;
            let key = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let map = match &object {
                Value::Map(m) => m.clone(),
                other => {
                    return Err(err(
                        module,
                        span,
                        format!("json.order object expected, found `{}`", other.type_name()),
                    ))
                }
            };
            let map = map.borrow();
            Ok(map
                .iter()
                .find(|(k, _)| json_order_key_eq(k, &key))
                .map(|(_, v)| v.clone())
                .unwrap_or(Value::Void))
        }
        "Json.Order.Has" => {
            let object = arg(&args, 0, module, span)?;
            let key = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let map = match &object {
                Value::Map(m) => m.clone(),
                other => {
                    return Err(err(
                        module,
                        span,
                        format!("json.order object expected, found `{}`", other.type_name()),
                    ))
                }
            };
            let exists = map.borrow().iter().any(|(k, _)| json_order_key_eq(k, &key));
            Ok(Value::Bool(exists))
        }
        "Json.Order.Keys" => {
            let object = arg(&args, 0, module, span)?;
            let map = match &object {
                Value::Map(m) => m.clone(),
                other => {
                    return Err(err(
                        module,
                        span,
                        format!("json.order object expected, found `{}`", other.type_name()),
                    ))
                }
            };
            let keys = map
                .borrow()
                .iter()
                .map(|(k, _)| k.clone())
                .collect::<Vec<_>>();
            Ok(Value::array(keys))
        }
        "Json.Order.Remove" => {
            let object = arg(&args, 0, module, span)?;
            let key = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let map = match &object {
                Value::Map(m) => m.clone(),
                other => {
                    return Err(err(
                        module,
                        span,
                        format!("json.order object expected, found `{}`", other.type_name()),
                    ))
                }
            };
            let mut map = map.borrow_mut();
            if let Some(pos) = map.iter().position(|(k, _)| json_order_key_eq(k, &key)) {
                map.remove(pos);
            }
            Ok(Value::Void)
        }
        "Json.Order.Stringify" => {
            let object = arg(&args, 0, module, span)?;
            let mut out = String::new();
            value_json_write(&object, &mut out, module, span)?;
            Ok(Value::str(out))
        }
        "Json.Order.AsI64" => {
            let v = arg(&args, 0, module, span)?;
            Ok(Value::Int(as_i64(&v, module, span)?))
        }
        "Json.Order.AsF64" => {
            let v = arg(&args, 0, module, span)?;
            Ok(Value::Float(as_f64(&v, module, span)?))
        }
        "Json.Order.AsBool" => {
            let v = arg(&args, 0, module, span)?;
            Ok(Value::Bool(as_bool(&v, module, span)?))
        }
        "Json.Order.AsString" => {
            let v = arg(&args, 0, module, span)?;
            let text = match &v {
                Value::Str(s) => s.as_ref().to_string(),
                other => other.display(),
            };
            Ok(Value::str(text))
        }
        "Json.Parse" => {
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let value: JsonValue = serde_json::from_str(&text)
                .map_err(|e| err(module, span, format!("invalid json: {}", e)))?;
            Ok(Value::json(value))
        }
        "Json.Stringify" => {
            let json = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let text = serde_json::to_string(&*json.borrow())
                .map_err(|e| err(module, span, format!("cannot serialize json: {}", e)))?;
            Ok(Value::str(text))
        }
        "Json.Pretty" => {
            let json = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let text = serde_json::to_string_pretty(&*json.borrow())
                .map_err(|e| err(module, span, format!("cannot serialize json: {}", e)))?;
            Ok(Value::str(text))
        }
        "Json.Get" => {
            let json = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let path = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let segments = parse_json_path(&path);
            let found = json_get(&json.borrow(), &segments)
                .cloned()
                .unwrap_or(JsonValue::Null);
            Ok(Value::json(found))
        }
        "Json.Has" => {
            let json = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let path = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let segments = parse_json_path(&path);
            let guard = json.borrow();
            Ok(Value::Bool(json_get(&guard, &segments).is_some()))
        }
        "Json.Set" => {
            let json = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let path = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let new_value = as_json(&arg(&args, 2, module, span)?, module, span)?;
            let value = new_value.borrow().clone();
            let segments = parse_json_path(&path);
            json_set(&mut json.borrow_mut(), &segments, value).map_err(|e| err(module, span, e))?;
            Ok(Value::Void)
        }
        "Json.Remove" => {
            let json = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let path = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let segments = parse_json_path(&path);
            json_remove(&mut json.borrow_mut(), &segments).map_err(|e| err(module, span, e))?;
            Ok(Value::Void)
        }
        "Json.AsString" => {
            let json = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let json = json.borrow();
            let value = match &*json {
                JsonValue::String(s) => s.clone(),
                JsonValue::Null => String::new(),
                JsonValue::Bool(b) => b.to_string(),
                JsonValue::Number(n) => n.to_string(),
                other => serde_json::to_string(other).unwrap_or_default(),
            };
            Ok(Value::str(value))
        }
        "Json.AsI64" => {
            let json = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let json = json.borrow();
            if let Some(v) = json.as_i64() {
                Ok(Value::Int(v))
            } else if let Some(v) = json.as_f64() {
                Ok(Value::Int(v as i64))
            } else if let Some(s) = json.as_str() {
                s.trim()
                    .parse::<i64>()
                    .map(Value::Int)
                    .map_err(|_| err(module, span, format!("cannot parse `{}` as i64", s)))
            } else {
                Err(err(module, span, "json value is not a number"))
            }
        }
        "Json.AsF64" => {
            let json = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let json = json.borrow();
            if let Some(v) = json.as_f64() {
                Ok(Value::Float(v))
            } else if let Some(s) = json.as_str() {
                s.trim()
                    .parse::<f64>()
                    .map(Value::Float)
                    .map_err(|_| err(module, span, format!("cannot parse `{}` as f64", s)))
            } else {
                Err(err(module, span, "json value is not a number"))
            }
        }
        "Json.AsBool" => {
            let json = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let json = json.borrow();
            if let Some(v) = json.as_bool() {
                Ok(Value::Bool(v))
            } else if let Some(v) = json.as_i64() {
                Ok(Value::Bool(v != 0))
            } else {
                Err(err(module, span, "json value is not a bool"))
            }
        }
        "Json.Type" => {
            let json = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let json = json.borrow();
            let ty = match &*json {
                JsonValue::Null => "null",
                JsonValue::Bool(_) => "bool",
                JsonValue::Number(n) if n.is_i64() || n.is_u64() => "int",
                JsonValue::Number(_) => "float",
                JsonValue::String(_) => "string",
                JsonValue::Array(_) => "array",
                JsonValue::Object(_) => "object",
            };
            Ok(Value::str(ty))
        }
        "Json.Len" => {
            let json = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let json = json.borrow();
            let len = match &*json {
                JsonValue::Array(a) => a.len(),
                JsonValue::Object(o) => o.len(),
                JsonValue::String(s) => s.chars().count(),
                _ => 0,
            };
            Ok(Value::Int(len as i64))
        }
        "Json.Keys" => {
            let json = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let json = json.borrow();
            let keys = match &*json {
                JsonValue::Object(o) => o.keys().cloned().collect::<Vec<_>>(),
                JsonValue::Array(a) => (0..a.len()).map(|i| i.to_string()).collect(),
                _ => Vec::new(),
            };
            Ok(Value::array(keys.into_iter().map(Value::str).collect()))
        }
        "Json.Array" => Ok(Value::json(JsonValue::Array(Vec::new()))),
        "Json.Object" => Ok(Value::json(JsonValue::Object(JsonMap::new()))),
        "Json.Null" => Ok(Value::json(JsonValue::Null)),
        "Json.FromString" => Ok(Value::json(JsonValue::String(as_str(
            &arg(&args, 0, module, span)?,
            module,
            span,
        )?))),
        "Json.FromI64" => Ok(Value::json(JsonValue::from(as_i64(
            &arg(&args, 0, module, span)?,
            module,
            span,
        )?))),
        "Json.FromF64" => Ok(Value::json(JsonValue::from(as_f64(
            &arg(&args, 0, module, span)?,
            module,
            span,
        )?))),
        "Json.FromBool" => Ok(Value::json(JsonValue::Bool(as_bool(
            &arg(&args, 0, module, span)?,
            module,
            span,
        )?))),
        "Json.Push" => {
            let json = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let value = as_json(&arg(&args, 1, module, span)?, module, span)?;
            let value = value.borrow().clone();
            let mut json = json.borrow_mut();
            match &mut *json {
                JsonValue::Array(items) => {
                    items.push(value);
                    Ok(Value::Void)
                }
                _ => Err(err(module, span, "json.push requires an array")),
            }
        }
        "Json.Put" => {
            let json = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let key = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let value = as_json(&arg(&args, 2, module, span)?, module, span)?;
            let value = value.borrow().clone();
            let mut json = json.borrow_mut();
            match &mut *json {
                JsonValue::Object(obj) => {
                    obj.insert(key, value);
                    Ok(Value::Void)
                }
                _ => Err(err(module, span, "json.put requires an object")),
            }
        }
        "Yaml.Parse" => {
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let yaml: serde_yaml::Value = serde_yaml::from_str(&text)
                .map_err(|e| err(module, span, format!("invalid yaml: {}", e)))?;
            let json = serde_json::to_value(yaml)
                .map_err(|e| err(module, span, format!("cannot convert yaml: {}", e)))?;
            Ok(Value::json(json))
        }
        "Yaml.Stringify" => {
            let json = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let text = serde_yaml::to_string(&*json.borrow())
                .map_err(|e| err(module, span, format!("cannot serialize yaml: {}", e)))?;
            Ok(Value::str(text))
        }
        "List.New" => Ok(Value::list(Vec::new())),
        "Map.New" => Ok(Value::map(Vec::new())),
        "Set.New" => Ok(Value::set(Vec::new())),
        "Queue.New" => Ok(Value::queue(std::collections::VecDeque::new())),
        "Rc.New" => Ok(Value::rc(arg(&args, 0, module, span)?)),
        "Weak.New" => Ok(Value::WeakRc(std::rc::Weak::new())),
        "Arc.New" => {
            let shared = crate::value::Shared::from_value(&arg(&args, 0, module, span)?)
                .map_err(|e| err(module, span, e))?;
            Ok(Value::arc(shared))
        }
        "Arena.Begin" => Ok(vm.begin_arena()),
        "Bytes.New" => {
            let n = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let n = n.max(0) as usize;
            Ok(Value::bytes(vec![0u8; n]))
        }
        "Bytes.TryGetOption" => {
            use crate::types::{InlineSum, InlineVariant, SumPayload, SumWidth};

            let Value::Bytes(data) = arg(&args, 0, module, span)? else {
                return Err(err(module, span, "Bytes.TryGetOption expects a byte[] buffer"));
            };
            let index = as_i64(&arg(&args, 1, module, span)?, module, span)?;
            let byte = usize::try_from(index)
                .ok()
                .and_then(|index| data.borrow().get(index).copied());
            let payload = byte.map(|byte| Value::UInt(u64::from(byte)));
            let variant = if byte.is_some() { InlineVariant::Some } else { InlineVariant::None };
            let layout = InlineSum::Option(SumPayload::Unsigned(SumWidth::W8));
            Ok(Value::sum_value(layout, variant, payload.as_ref())
                .expect("a checked optional byte has the uint8 layout"))
        }
        "Bytes.IsValidUtf8" => {
            let [Value::Bytes(owner)] = args.as_slice() else {
                return Err(err(module, span, "invalid checked UTF-8 status operand"));
            };
            let data = owner.try_borrow()
                .map_err(|_| err(module, span, "byte owner is still borrowed"))?;
            Ok(Value::Bool(strict_utf8_bytes(&data).is_ok()))
        }
        "Bytes.SnapshotUtf8Window" => {
            let [Value::Bytes(owner), Value::Int(start), Value::Int(end)] = args.as_slice() else {
                return Err(err(module, span, "invalid checked UTF-8 snapshot operands"));
            };
            let data = owner.try_borrow()
                .map_err(|_| err(module, span, "byte owner is still borrowed"))?;
            snapshot_utf8_window(&data, *start, *end, module, span)
        }
        "Bytes.FromString" => {
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::bytes(text.into_bytes()))
        }
        "Uuid.New" | "Uuid.V7" => Ok(Value::str(uuid_string(vm, name == "Uuid.V7"))),
        "Mock.Set" => {
            let key = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let value = arg(&args, 1, module, span)?;
            vm.mock_set(&key, value);
            Ok(Value::Void)
        }
        "Mock.Get" => {
            let key = as_str(&arg(&args, 0, module, span)?, module, span)?;
            match vm.mock_get(&key) {
                Some(Value::Str(value)) => Ok(Value::Str(value)),
                Some(_) => Err(RuntimeError::new(
                    module,
                    span,
                    format!("mock value `{}` is not a string", key),
                )),
                None => Err(RuntimeError::new(
                    module,
                    span,
                    format!("mock value `{}` is not registered", key),
                )),
            }
        }
        "Mock.GetI64" => {
            let key = as_str(&arg(&args, 0, module, span)?, module, span)?;
            match vm.mock_get(&key) {
                Some(Value::Int(value)) => Ok(Value::Int(value)),
                Some(_) => Err(RuntimeError::new(
                    module,
                    span,
                    format!("mock value `{}` is not an integer", key),
                )),
                None => Err(RuntimeError::new(
                    module,
                    span,
                    format!("mock value `{}` is not registered", key),
                )),
            }
        }
        "Mock.GetBool" => {
            let key = as_str(&arg(&args, 0, module, span)?, module, span)?;
            match vm.mock_get(&key) {
                Some(Value::Bool(value)) => Ok(Value::Bool(value)),
                Some(_) => Err(RuntimeError::new(
                    module,
                    span,
                    format!("mock value `{}` is not a bool", key),
                )),
                None => Err(RuntimeError::new(
                    module,
                    span,
                    format!("mock value `{}` is not registered", key),
                )),
            }
        }
        "Mock.Has" => {
            let key = as_str(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::Bool(vm.mock_get(&key).is_some()))
        }
        "Mock.Clear" => {
            vm.mock_clear();
            Ok(Value::Void)
        }
        "Crypto.Sha256" => {
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::str(hex::encode(Sha256::digest(text.as_bytes()))))
        }
        // SHA-1 exists for wire protocols that still mandate it (MySQL
        // mysql_native_password, some legacy signatures). It is not a safe
        // choice for new password storage; use pbkdf2_sha256 for that.
        "Crypto.Sha1" => {
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::str(hex::encode(Sha1::digest(text.as_bytes()))))
        }
        "Crypto.Sha512" => {
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::str(hex::encode(Sha512::digest(text.as_bytes()))))
        }
        "Crypto.HmacSha256" => {
            let key = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let text = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let bytes = hmac_sha256_bytes(key.as_bytes(), text.as_bytes())
                .map_err(|e| err(module, span, format!("crypto.hmac_sha256: {}", e)))?;
            Ok(Value::str(hex::encode(bytes)))
        }
        "Crypto.Pbkdf2Sha256" => {
            let password = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let salt = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let iterations = as_i64(&arg(&args, 2, module, span)?, module, span)?;
            if iterations <= 0 || iterations > u32::MAX as i64 {
                return Err(err(
                    module,
                    span,
                    "crypto.pbkdf2_sha256: iterations must be between 1 and 4294967295",
                ));
            }
            let text = pbkdf2_sha256_hex(password.as_bytes(), salt.as_bytes(), iterations as u32)
                .map_err(|e| err(module, span, format!("crypto.pbkdf2_sha256: {}", e)))?;
            Ok(Value::str(text))
        }
        // Hex-in / hex-out crypto for binary wire protocols (Postgres SCRAM,
        // MySQL native password). Inputs are raw bytes, not UTF-8 text.
        "Crypto.Sha1Hex" | "Crypto.Sha256Hex" => {
            let encoded = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let bytes = hex::decode(encoded.trim())
                .map_err(|e| err(module, span, format!("{}: {}", name, e)))?;
            if name == "Crypto.Sha1Hex" {
                Ok(Value::str(hex::encode(Sha1::digest(&bytes))))
            } else {
                Ok(Value::str(hex::encode(Sha256::digest(&bytes))))
            }
        }
        "Crypto.HmacSha256Hex" => {
            let key_hex = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let msg_hex = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let key = hex::decode(key_hex.trim())
                .map_err(|e| err(module, span, format!("crypto.hmac_sha256_hex: {}", e)))?;
            let msg = hex::decode(msg_hex.trim())
                .map_err(|e| err(module, span, format!("crypto.hmac_sha256_hex: {}", e)))?;
            let mut mac = Hmac::<Sha256>::new_from_slice(&key)
                .map_err(|e| err(module, span, format!("crypto.hmac_sha256_hex: {}", e)))?;
            mac.update(&msg);
            Ok(Value::str(hex::encode(mac.finalize().into_bytes())))
        }
        "Crypto.Pbkdf2Sha256Hex" => {
            let password_hex = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let salt_hex = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let iterations = as_i64(&arg(&args, 2, module, span)?, module, span)?;
            if iterations <= 0 || iterations > u32::MAX as i64 {
                return Err(err(
                    module,
                    span,
                    "crypto.pbkdf2_sha256_hex: iterations must be between 1 and 4294967295",
                ));
            }
            let password = hex::decode(password_hex.trim())
                .map_err(|e| err(module, span, format!("crypto.pbkdf2_sha256_hex: {}", e)))?;
            let salt = hex::decode(salt_hex.trim())
                .map_err(|e| err(module, span, format!("crypto.pbkdf2_sha256_hex: {}", e)))?;
            let text = pbkdf2_sha256_hex(&password, &salt, iterations as u32)
                .map_err(|e| err(module, span, format!("crypto.pbkdf2_sha256_hex: {}", e)))?;
            Ok(Value::str(text))
        }
        "Crypto.Base64Encode" => {
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::str(
                base64::engine::general_purpose::STANDARD.encode(text.as_bytes()),
            ))
        }
        "Crypto.Base64Decode" => {
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(text.as_bytes())
                .map_err(|e| err(module, span, format!("crypto.base64_decode: {}", e)))?;
            Ok(Value::str(String::from_utf8_lossy(&bytes).to_string()))
        }
        "Crypto.HexEncode" => {
            let v = arg(&args, 0, module, span)?;
            let raw: Vec<u8> = match &v {
                Value::Str(s) => s.as_bytes().to_vec(),
                Value::Bytes(b) => b.borrow().to_vec(),
                Value::MemView(m) => m.data.borrow()[m.offset..m.offset + m.len].to_vec(),
                other => {
                    return Err(err(
                        module,
                        span,
                        format!("crypto.hex_encode: expected `string` or `byte[]`, found `{}`", other.type_name()),
                    ))
                }
            };
            Ok(Value::str(hex::encode(raw)))
        }
        "Crypto.HexDecode" => {
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let bytes = hex::decode(text.trim())
                .map_err(|e| err(module, span, format!("crypto.hex_decode: {}", e)))?;
            Ok(Value::str(String::from_utf8_lossy(&bytes).to_string()))
        }
        "Crypto.HexDecodeBytes" => {
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let bytes = hex::decode(text.trim())
                .map_err(|e| err(module, span, format!("crypto.hex_decode_bytes: {}", e)))?;
            Ok(Value::bytes(bytes))
        }
        "Compress.GzipBase64" => {
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder
                .write_all(text.as_bytes())
                .map_err(|e| err(module, span, format!("compress.gzip_base64: {}", e)))?;
            let bytes = encoder
                .finish()
                .map_err(|e| err(module, span, format!("compress.gzip_base64: {}", e)))?;
            Ok(Value::str(
                base64::engine::general_purpose::STANDARD.encode(bytes),
            ))
        }
        "Compress.GunzipBase64" => {
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(text.as_bytes())
                .map_err(|e| err(module, span, format!("compress.gunzip_base64: {}", e)))?;
            let mut decoder = GzDecoder::new(Vec::new());
            decoder
                .write_all(&bytes)
                .map_err(|e| err(module, span, format!("compress.gunzip_base64: {}", e)))?;
            let out = decoder
                .finish()
                .map_err(|e| err(module, span, format!("compress.gunzip_base64: {}", e)))?;
            Ok(Value::str(String::from_utf8_lossy(&out).to_string()))
        }
        "Compress.ZlibBase64" => {
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
            encoder
                .write_all(text.as_bytes())
                .map_err(|e| err(module, span, format!("compress.zlib_base64: {}", e)))?;
            let bytes = encoder
                .finish()
                .map_err(|e| err(module, span, format!("compress.zlib_base64: {}", e)))?;
            Ok(Value::str(
                base64::engine::general_purpose::STANDARD.encode(bytes),
            ))
        }
        "Compress.UnzlibBase64" => {
            let text = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(text.as_bytes())
                .map_err(|e| err(module, span, format!("compress.unzlib_base64: {}", e)))?;
            let mut decoder = ZlibDecoder::new(Vec::new());
            decoder
                .write_all(&bytes)
                .map_err(|e| err(module, span, format!("compress.unzlib_base64: {}", e)))?;
            let out = decoder
                .finish()
                .map_err(|e| err(module, span, format!("compress.unzlib_base64: {}", e)))?;
            Ok(Value::str(String::from_utf8_lossy(&out).to_string()))
        }
        "Http.Serve" => {
            #[cfg(target_arch = "wasm32")]
            {
                return Err(err(
                    module,
                    span,
                    "`http.serve` is not available in the WebAssembly runtime",
                ));
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let port = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                if !(1..=65535).contains(&port) {
                    return Err(err(module, span, "http.serve: port must be in 1..=65535"));
                }
                let handler = as_str(&arg(&args, 1, module, span)?, module, span)?;
                serve_http(vm, port as u16, &handler, module, span)
            }
        }
        "Http.Method" => {
            let request = as_str(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::str(http_request_method(&request)))
        }
        "Http.Path" => {
            let request = as_str(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::str(http_request_path(&request)))
        }
        "Http.Query" => {
            let request = as_str(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::str(http_request_query(&request)))
        }
        "Http.Header" => {
            let request = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let name = as_str(&arg(&args, 1, module, span)?, module, span)?;
            Ok(Value::str(http_request_header(&request, &name)))
        }
        "Http.Response" => {
            let status = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let content_type = as_str(&arg(&args, 1, module, span)?, module, span)?;
            let body = as_str(&arg(&args, 2, module, span)?, module, span)?;
            Ok(Value::str(http_response_text(status, &content_type, &body)))
        }
        "Http.Get" | "Http.Post" => {
            #[cfg(target_arch = "wasm32")]
            {
                return Err(err(
                    module,
                    span,
                    "`http` is not available in the WebAssembly runtime",
                ));
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let url = as_str(&arg(&args, 0, module, span)?, module, span)?;
                let request = if name == "Http.Post" {
                    let body = as_str(&arg(&args, 1, module, span)?, module, span)?;
                    ureq::post(&url)
                        .set("content-type", "text/plain; charset=utf-8")
                        .send_string(&body)
                } else {
                    ureq::get(&url).call()
                };
                let response = match request {
                    Ok(response) => response,
                    Err(ureq::Error::Status(_, response)) => response,
                    Err(e) => {
                        return Err(err(module, span, format!("{} failed: {}", name, e)));
                    }
                };
                let status = response.status();
                let mut headers = JsonMap::new();
                for header in response.headers_names() {
                    let values = response.all(&header).join(", ");
                    headers.insert(header, JsonValue::String(values));
                }
                let body = response
                    .into_string()
                    .map_err(|e| err(module, span, format!("{}: cannot read body: {}", name, e)))?;
                let mut object = JsonMap::new();
                object.insert("status".to_string(), JsonValue::from(status));
                object.insert("headers".to_string(), JsonValue::Object(headers));
                object.insert("body".to_string(), JsonValue::String(body));
                Ok(Value::json(JsonValue::Object(object)))
            }
        }
        "Net.HttpFetch" => {
            #[cfg(target_arch = "wasm32")]
            {
                return Err(err(
                    module,
                    span,
                    "`Net.HttpFetch` is not available in the WebAssembly runtime",
                ));
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let url = as_str(&arg(&args, 0, module, span)?, module, span)?;
                let mut options = serde_json::json!({});
                if args.len() >= 2 {
                    let raw = arg(&args, 1, module, span)?;
                    options = match raw {
                        Value::Void => serde_json::json!({}),
                        Value::Str(text) => serde_json::from_str(text.as_ref()).map_err(|e| {
                            err(module, span, format!("Net.HttpFetch options JSON invalid: {e}"))
                        })?,
                        Value::Json(json) => json.borrow().clone(),
                        other => wang_data_to_json(&other).map_err(|e| {
                            err(module, span, format!("Net.HttpFetch options unsupported: {e}"))
                        })?,
                    };
                    if !options.is_object() {
                        return Err(err(module, span, "Net.HttpFetch options must be an object"));
                    }
                }
                let request = crate::httpc::request_from_json(url.to_string(), &options)
                    .map_err(|e| err(module, span, e.to_string()))?;
                let mut object = JsonMap::new();
                match crate::httpc::send(&request) {
                    Ok(response) => {
                        let mut headers = JsonMap::new();
                        for (k, v) in response.headers {
                            headers.insert(k.to_ascii_lowercase(), JsonValue::String(v));
                        }
                        let body = String::from_utf8_lossy(&response.body).into_owned();
                        object.insert("Ok".to_string(), JsonValue::Bool(true));
                        object.insert("Status".to_string(), JsonValue::from(response.status));
                        object.insert("Version".to_string(), JsonValue::String(response.version.to_string()));
                        object.insert("Headers".to_string(), JsonValue::Object(headers));
                        object.insert("Body".to_string(), JsonValue::String(body));
                        object.insert("Error".to_string(), JsonValue::String(String::new()));
                    }
                    Err(e) => {
                        object.insert("Ok".to_string(), JsonValue::Bool(false));
                        object.insert("Status".to_string(), JsonValue::from(0u16));
                        object.insert("Version".to_string(), JsonValue::Null);
                        object.insert("Headers".to_string(), JsonValue::Object(JsonMap::new()));
                        object.insert("Body".to_string(), JsonValue::String(String::new()));
                        object.insert("Error".to_string(), JsonValue::String(e.to_string()));
                    }
                }
                Ok(Value::json(JsonValue::Object(object)))
            }
        }
        other => Err(err(module, span, format!("unknown builtin `{}`", other))),
    }
}


#[cfg(not(target_arch = "wasm32"))]
fn wang_data_to_json(value: &Value) -> Result<JsonValue, String> {
    Ok(match value {
        Value::Void => JsonValue::Null,
        Value::Bool(b) => JsonValue::Bool(*b),
        Value::Int(i) => JsonValue::from(*i),
        Value::Float(f) => JsonValue::from(*f),
        Value::Str(s) => JsonValue::String(s.to_string()),
        Value::Json(j) => j.borrow().clone(),
        Value::Array(items) => JsonValue::Array(
            items.borrow().iter().map(wang_data_to_json).collect::<Result<_, _>>()?,
        ),
        Value::List(items) => JsonValue::Array(
            items.borrow().iter().map(wang_data_to_json).collect::<Result<_, _>>()?,
        ),
        Value::Map(map) => {
            let mut out = JsonMap::new();
            for (k, v) in map.borrow().iter() {
                let key = match k {
                    Value::Str(s) => s.to_string(),
                    other => return Err(format!("map key must be string, found {}", other.type_name())),
                };
                out.insert(key, wang_data_to_json(v)?);
            }
            JsonValue::Object(out)
        }
        other => return Err(format!("cannot convert `{}` to JSON options", other.type_name())),
    })
}

pub fn call_method<H: Host>(
    vm: &mut Vm<H>,
    name: &str,
    receiver: Value,
    args: Vec<Value>,
    module: usize,
    span: Span,
) -> Result<Value, RuntimeError> {
    match receiver {
        Value::Bytes(data) => call_bytes_method(name, data, args, module, span),
        Value::MemView(view) => call_memview_method(name, view, args, module, span),
        Value::Str(text) => call_string_method(name, text, args, module, span),
        Value::Array(items) => call_list_method(vm, name, items, args, module, span, false),
        Value::List(items) => call_list_method(vm, name, items, args, module, span, true),
        Value::Map(map) => call_map_method(name, map, args, module, span),
        Value::Set(set) => call_set_method(name, set, args, module, span),
        Value::Queue(queue) => call_queue_method(name, queue, args, module, span),
        Value::Json(json) => call_json_method(vm, name, json, args, module, span),
        #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        Value::ManagedTask(observer) => {
            if !args.is_empty() {
                return Err(err(module, span, "managed Task method expects no arguments")
                    .with_code("E_TASK_CARRIER_UNPROVEN"));
            }
            observer.method(vm, name, module, span)
        }
        Value::Obj(object) => {
            let kind = object.borrow().name.clone();
            match kind.as_str() {
                "Channel" => {
                    call_channel_method(vm, name, Value::Obj(object), args, module, span)
                }
                "Task" => call_task_method(vm, name, &Value::Obj(object), module, span),

                _ => Err(err(
                    module,
                    span,
                    format!("`{kind}` has no builtin method `{name}`"),
                )),
            }
        }
        value @ Value::CancellationToken(_) => call_token_method(name, &value, module, span),
        Value::Rc(inner) => match name {
            "Clone" => Ok(Value::Rc(Rc::clone(&inner))),
            "Get" => Ok(inner.borrow().clone()),
            "StrongCount" => Ok(Value::Int(Rc::strong_count(&inner) as i64)),
            "Downgrade" => Ok(Value::WeakRc(Rc::downgrade(&inner))),
            _ => Err(err(module, span, format!("`rc` has no method `{name}`"))),
        },
        Value::WeakRc(weak) => match name {
            "Upgrade" => Ok(Value::LocalRcOption(match weak.upgrade() {
                Some(strong) => LocalRcOption::Local(strong),
                None => LocalRcOption::None,
            })),
            "StrongCount" => Ok(Value::Int(weak.strong_count() as i64)),
            _ => Err(err(module, span, format!("`weak` has no method `{name}`"))),
        },
        owner @ (Value::Arc(_) | Value::RcFromArc(_)) => {
            let (Value::Arc(inner) | Value::RcFromArc(inner)) = &owner else {
                unreachable!("only shared backing reaches this arm");
            };
            match name {
                "Clone" => Ok(owner.clone()),
                "Get" => Ok(inner.lock().expect("arc poisoned").clone().into_value()),
                "StrongCount" => Ok(Value::Int(Arc::strong_count(inner) as i64)),
                "Downgrade" => Ok(Value::WeakArc(Arc::downgrade(inner))),
                _ => Err(err(
                    module,
                    span,
                    format!("`{}` has no method `{name}`", owner.type_name()),
                )),
            }
        }
        Value::WeakArc(weak) => match name {
            "Upgrade" => Ok(Value::LocalRcOption(match weak.upgrade() {
                Some(strong) => LocalRcOption::Shared(strong),
                None => LocalRcOption::None,
            })),
            "StrongCount" => Ok(Value::Int(weak.strong_count() as i64)),
            _ => Err(err(module, span, format!("`weak` has no method `{name}`"))),
        },
        Value::Arena(arena) => match name {
            "Alloc" => {
                vm.require_candidate_arena(Rc::as_ptr(&arena), "Arena.Alloc", module, span)?;
                let boxed = arena.borrow();
                if !boxed.alive.get() {
                    return Err(err(
                        module,
                        span,
                        "arena slot released: `end()` already ran on this arena",
                    ));
                }
                let value = arg(&args, 0, module, span)?;
                let index = {
                    let mut slots = boxed.slots.borrow_mut();
                    let index = slots.len();
                    slots.push(value.clone());
                    index
                };
                Ok(Value::ArenaRef(Rc::new(ArenaRefInner {
                    arena: Rc::downgrade(&arena),
                    index,
                })))
            }
            "End" => {
                vm.require_candidate_arena(Rc::as_ptr(&arena), "Arena.End", module, span)?;
                crate::value::ArenaBox::end(&arena);
                Ok(Value::Void)
            }
            "Len" => Ok(Value::Int(arena.borrow().slots.borrow().len() as i64)),
            _ => Err(err(module, span, format!("`arena` has no method `{name}`"))),
        },
        Value::ArenaRef(reference) => match name {
            "Get" => {
                vm.require_candidate_arena(reference.arena.as_ptr(), "ArenaRef.Get", module, span)?;
                let Some(strong) = reference.arena.upgrade() else {
                    return Err(err(module, span, "arena reference expired: arena was dropped")
                        .with_code(crate::trap::VIEW_EXPIRED));
                };
                let boxed = strong.borrow();
                if !boxed.alive.get() {
                    return Err(err(
                        module,
                        span,
                        "arena reference released: `end()` already ran on this arena",
                    ).with_code(crate::trap::VIEW_EXPIRED));
                }
                let slots = boxed.slots.borrow();
                if reference.index >= slots.len() {
                    return Err(err(module, span, "arena reference index out of bounds")
                        .with_code(crate::trap::BOUNDS));
                }
                Ok(slots[reference.index].clone())
            }
            _ => Err(err(module, span, format!("`arenaref` has no method `{name}`"))),
        },
        other => {
            let _ = vm;
            Err(err(
                module,
                span,
                format!("`{}` has no methods", other.type_name()),
            ))
        }
    }
}

fn call_string_method(
    name: &str,
    text: Rc<str>,
    args: Vec<Value>,
    module: usize,
    span: Span,
) -> R<Value> {
    match name {
        "Len" => Ok(Value::Int(crate::simd_bytes::count_utf8_chars(text.as_bytes()) as i64)),
        "Contains" => {
            let needle = as_str(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::Bool(crate::simd_bytes::find_subslice(text.as_bytes(), needle.as_bytes()).is_some()))
        }
        "StartsWith" => {
            let needle = as_str(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::Bool(text.starts_with(&needle)))
        }
        "EndsWith" => {
            let needle = as_str(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::Bool(text.ends_with(&needle)))
        }
        "Substr" => {
            let start = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let len = as_i64(&arg(&args, 1, module, span)?, module, span)?;
            if start < 0 || len < 0 {
                return Err(err(
                    module,
                    span,
                    "substr start and length must be non-negative",
                ));
            }
            let chars: Vec<char> = text.chars().collect();
            let start = start as usize;
            if start > chars.len() {
                return Err(err(module, span, "substr start is out of bounds"));
            }
            let end = (start + len as usize).min(chars.len());
            Ok(Value::str(chars[start..end].iter().collect::<String>()))
        }
        "Split" => {
            let sep = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let parts: Vec<Value> = if sep.is_empty() {
                text.chars().map(|c| Value::str(c.to_string())).collect()
            } else {
                text.split(&sep).map(Value::str).collect()
            };
            Ok(Value::array(parts))
        }
        "Trim" => Ok(Value::str(text.trim())),
        "ToUpper" => Ok(Value::str(crate::unicode_case::uppercase(&text))),
        "ToLower" => Ok(Value::str(crate::unicode_case::lowercase(&text))),
        "ToInt" | "ToI64" => {
            let width = SignedDecimal::method(name).expect("resolved signed decimal method");
            signed_decimal(width, &text, module, span)
        }
        "ToF64" => text
            .trim()
            .parse::<f64>()
            .map(Value::Float)
            .map_err(|_| err(module, span, format!("cannot parse `{}` as f64", text))),
        "Replace" => {
            let from = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let to = as_str(&arg(&args, 1, module, span)?, module, span)?;
            Ok(Value::str(text.replace(&from, &to)))
        }
        "IndexOf" => {
            let needle = as_str(&arg(&args, 0, module, span)?, module, span)?;
            match crate::simd_bytes::find_subslice(text.as_bytes(), needle.as_bytes()) {
                Some(byte_index) => Ok(Value::Int(
                    crate::simd_bytes::count_utf8_chars(&text.as_bytes()[..byte_index]) as i64,
                )),
                None => Ok(Value::Int(-1)),
            }
        }
        "AsBytes" => Ok(Value::bytes(text.as_bytes().to_vec())),
        _ => Err(err(
            module,
            span,
            format!("string has no method `{}`", name),
        )),
    }
}

fn strict_utf8_bytes(data: &[u8]) -> Result<&str, std::str::Utf8Error> {
    std::str::from_utf8(data)
}

fn utf8_from_bytes(
    data: &[u8],
    module: usize,
    span: Span,
) -> R<Value> {
    match strict_utf8_bytes(data) {
        Ok(s) => Ok(Value::str(s.to_string())),
        Err(e) => Err(err(
            module,
            span,
            format!("bytes.as_string: invalid UTF-8 at byte {}", e.valid_up_to()),
        )),
    }
}

fn snapshot_utf8_window(
    data: &[u8],
    start: i64,
    end: i64,
    module: usize,
    span: Span,
) -> R<Value> {
    // Mirror native op12: establish signed geometry and the selected length
    // cap before indexing, then validate and copy only the borrowed range.
    if start >= 0 && end >= start && end - start <= i64::from(i32::MAX) {
        if let (Ok(start), Ok(end)) = (usize::try_from(start), usize::try_from(end)) {
            if let Some(window) = data.get(start..end) {
                return utf8_from_bytes(window, module, span);
            }
        }
    }
    Err(err(module, span, "read window range out of bounds"))
}

#[cfg(test)]
#[test]
fn utf8_snapshot_preflights_geometry_before_relative_utf8_validation() {
    let span = Span::new(0, 0);
    let data = [0xff, b'A', 0xe2, 0x82, 0xac, 0xfe];
    for (start, end) in [(-1, 4), (3, 2), (5, 7), (0, i64::MAX), (i64::MAX, i64::MAX)] {
        let error = snapshot_utf8_window(&data, start, end, 0, span).unwrap_err();
        assert_eq!(error.message, "read window range out of bounds");
    }
    // In this selected range the Euro sign has only two of its three bytes.
    // Both outer malformed sentinels and the unselected continuation are ignored.
    let error = snapshot_utf8_window(&data, 1, 4, 0, span).unwrap_err();
    assert_eq!(error.message, "bytes.as_string: invalid UTF-8 at byte 1");
    assert!(matches!(snapshot_utf8_window(&data, 1, 5, 0, span),
        Ok(Value::Str(s)) if s.as_bytes() == [b'A', 0xe2, 0x82, 0xac]));
    assert!(matches!(snapshot_utf8_window(&data, 6, 6, 0, span),
        Ok(Value::Str(s)) if s.is_empty()));
}

fn call_bytes_method(
    name: &str,
    data: Rc<RefCell<Vec<u8>>>,
    args: Vec<Value>,
    module: usize,
    span: Span,
) -> R<Value> {
    match name {
        "Len" => Ok(Value::Int(data.borrow().len() as i64)),
        "Get" => {
            let i = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let d = data.borrow();
            if i < 0 || i as usize >= d.len() {
                return Err(err(
                    module,
                    span,
                    format!("byte[] index {} out of bounds (length {})", i, d.len()),
                ).with_code(crate::trap::BOUNDS));
            }
            Ok(Value::Int(d[i as usize] as i64))
        }
        "Set" => {
            let i = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let v = arg(&args, 1, module, span)?;
            let mut d = data.borrow_mut();
            if i < 0 || i as usize >= d.len() {
                return Err(err(
                    module,
                    span,
                    format!("byte[] index {} out of bounds (length {})", i, d.len()),
                ).with_code(crate::trap::BOUNDS));
            }
            d[i as usize] = v.as_u64().unwrap_or(0) as u8;
            Ok(Value::Void)
        }
        "Slice" => {
            let start = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let end = as_i64(&arg(&args, 1, module, span)?, module, span)?;
            let d = data.borrow();
            let n = d.len() as i64;
            if start < 0 || end < 0 || start > end || end > n {
                return Err(err(
                    module,
                    span,
                    format!("byte[] slice {}..{} out of bounds (length {})", start, end, n),
                ).with_code(crate::trap::BOUNDS));
            }
            Ok(Value::bytes(d[start as usize..end as usize].to_vec()))
        }
        "View" => {
            let len = data.borrow().len();
            Ok(Value::memview(data.clone(), 0, len))
        }
        "Clear" => {
            // Truncates the backing to zero length and bumps its generation;
            // any memview still held over it becomes stale and is rejected by
            // the backing guard on use, even after same-length regrowth.
            data.borrow_mut().clear();
            crate::value::bump_bytes_generation(&data);
            Ok(Value::Void)
        }
        "AsString" => {
            let d = data.borrow();
            utf8_from_bytes(&d, module, span)
        }
        _ => Err(err(
            module,
            span,
            format!("byte[] has no method `{}`", name),
        )),
    }
}

/// Rejects a recorded window whose range no longer fits the current backing
/// (owner cleared or resized shorter). Mirrors `interp::memview_backing_position`
/// so every method path fails closed instead of reaching a raw `Vec` index.
fn memview_backing_stale(view: &MemView, backing_len: usize) -> Result<(), String> {
    if crate::value::bytes_generation(&view.data) != view.generation {
        return Err("memview window no longer covers backing storage (backing changed)".to_string());
    }
    match view.offset.checked_add(view.len) {
        Some(end) if end <= backing_len => Ok(()),
        _ => Err(format!(
            "memview window {}..{} no longer covers backing length {}",
            view.offset,
            view.offset + view.len,
            backing_len
        )),
    }
}

fn call_memview_method(
    name: &str,
    view: Rc<MemView>,
    args: Vec<Value>,
    module: usize,
    span: Span,
) -> R<Value> {
    match name {
        "Len" => Ok(Value::Int(view.len as i64)),
        "Get" => {
            let i = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let d = view.data.borrow();
            memview_backing_stale(&view, d.len())
                .map_err(|message| err(module, span, message)
                    .with_code(crate::trap::VIEW_EXPIRED))?;
            if i < 0 || i as usize >= view.len {
                return Err(err(
                    module,
                    span,
                    format!(
                        "memview index {} out of bounds (view length {})",
                        i, view.len
                    ),
                ).with_code(crate::trap::BOUNDS));
            }
            Ok(Value::Int(d[view.offset + i as usize] as i64))
        }
        "Set" => {
            let i = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let v = arg(&args, 1, module, span)?;
            let mut d = view.data.borrow_mut();
            memview_backing_stale(&view, d.len())
                .map_err(|message| err(module, span, message)
                    .with_code(crate::trap::VIEW_EXPIRED))?;
            if i < 0 || i as usize >= view.len {
                return Err(err(
                    module,
                    span,
                    format!(
                        "memview index {} out of bounds (view length {})",
                        i, view.len
                    ),
                ).with_code(crate::trap::BOUNDS));
            }
            d[view.offset + i as usize] = v.as_u64().unwrap_or(0) as u8;
            Ok(Value::Void)
        }
        "Sub" => {
            let start = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let end = as_i64(&arg(&args, 1, module, span)?, module, span)?;
            let d = view.data.borrow();
            memview_backing_stale(&view, d.len())
                .map_err(|message| err(module, span, message)
                    .with_code(crate::trap::VIEW_EXPIRED))?;
            let n = view.len as i64;
            if start < 0 || end < 0 || start > end || end > n {
                return Err(err(
                    module,
                    span,
                    format!(
                        "memview sub {}..{} out of bounds (view length {})",
                        start, end, n
                    ),
                ).with_code(crate::trap::BOUNDS));
            }
            Ok(Value::memview(
                view.data.clone(),
                view.offset + start as usize,
                (end - start) as usize,
            ))
        }
        "AsString" => {
            let d = view.data.borrow();
            memview_backing_stale(&view, d.len())
                .map_err(|message| err(module, span, message)
                    .with_code(crate::trap::VIEW_EXPIRED))?;
            utf8_from_bytes(&d[view.offset..view.offset + view.len], module, span)
        }
        _ => Err(err(
            module,
            span,
            format!("memview has no method `{}`", name),
        )),
    }
}

fn call_list_method<H: Host>(
    vm: &mut Vm<H>,
    name: &str,
    items: Rc<RefCell<Vec<Value>>>,
    args: Vec<Value>,
    module: usize,
    span: Span,
    make_list: bool,
) -> R<Value> {
    let make = |values: Vec<Value>| {
        if make_list {
            Value::list(values)
        } else {
            Value::array(values)
        }
    };
    match name {
        "Where" | "Any" | "All" | "Count" | "First" | "Map" => {
            let predicate = args.first().map(|v| as_fn(v, module, span)).transpose()?;
            let snapshot = items.borrow().clone();
            match name {
                "Where" => {
                    let predicate = predicate.ok_or_else(|| {
                        err(module, span, "`where` expects one predicate function")
                    })?;
                    let mut out = Vec::new();
                    for item in snapshot {
                        if call_fn_bool(vm, &predicate, vec![item.clone()], span)? {
                            out.push(item);
                        }
                    }
                    Ok(make(out))
                }
                "Map" => {
                    let transform = predicate
                        .ok_or_else(|| err(module, span, "`map` expects one transform function"))?;
                    let mut out = Vec::new();
                    for item in snapshot {
                        out.push(vm.call_function(
                            transform.module,
                            &transform.name,
                            vec![item],
                            span,
                        )?);
                    }
                    Ok(make(out))
                }
                "Any" => {
                    let predicate = predicate
                        .ok_or_else(|| err(module, span, "`any` expects one predicate function"))?;
                    for item in snapshot {
                        if call_fn_bool(vm, &predicate, vec![item], span)? {
                            return Ok(Value::Bool(true));
                        }
                    }
                    Ok(Value::Bool(false))
                }
                "All" => {
                    let predicate = predicate
                        .ok_or_else(|| err(module, span, "`all` expects one predicate function"))?;
                    for item in snapshot {
                        if !call_fn_bool(vm, &predicate, vec![item], span)? {
                            return Ok(Value::Bool(false));
                        }
                    }
                    Ok(Value::Bool(true))
                }
                "Count" => {
                    if let Some(predicate) = predicate {
                        let mut count = 0i64;
                        for item in snapshot {
                            if call_fn_bool(vm, &predicate, vec![item], span)? {
                                count += 1;
                            }
                        }
                        Ok(Value::Int(count))
                    } else {
                        Ok(Value::Int(snapshot.len() as i64))
                    }
                }
                "First" => {
                    if let Some(predicate) = predicate {
                        for item in snapshot {
                            if call_fn_bool(vm, &predicate, vec![item.clone()], span)? {
                                return Ok(item);
                            }
                        }
                        Err(err(module, span, "`first` found no matching element"))
                    } else {
                        snapshot
                            .into_iter()
                            .next()
                            .ok_or_else(|| err(module, span, "`first` on an empty list"))
                    }
                }
                _ => unreachable!(),
            }
        }
        "Len" => Ok(Value::Int(items.borrow().len() as i64)),
        "Push" | "Add" => {
            items.borrow_mut().push(arg(&args, 0, module, span)?);
            Ok(Value::Void)
        }
        "AddRange" => {
            let other = arg(&args, 0, module, span)?;
            let Value::List(other_items) = other else {
                return Err(err(module, span, "AddRange expects a list"));
            };
            // Snapshot first: `other` may be the same list as `items`.
            let snapshot: Vec<Value> = other_items.borrow().clone();
            items.borrow_mut().extend(snapshot);
            Ok(Value::Void)
        }
        "Swap" => {
            let i = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let j = as_i64(&arg(&args, 1, module, span)?, module, span)?;
            let mut items = items.borrow_mut();
            let len = items.len() as i64;
            if i < 0 || j < 0 || i >= len || j >= len {
                return Err(err(module, span, "swap index out of bounds"));
            }
            items.swap(i as usize, j as usize);
            Ok(Value::Void)
        }
        "Reverse" => {
            items.borrow_mut().reverse();
            Ok(Value::Void)
        }
        "Fill" => {
            let value = arg(&args, 0, module, span)?;
            for slot in items.borrow_mut().iter_mut() {
                *slot = value.clone();
            }
            Ok(Value::Void)
        }
        "Truncate" => {
            let n = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let mut items = items.borrow_mut();
            if n <= 0 {
                items.clear();
            } else if (n as usize) < items.len() {
                items.truncate(n as usize);
            }
            Ok(Value::Void)
        }
        "IsEmpty" => Ok(Value::Bool(items.borrow().is_empty())),
        "Last" => {
            let items = items.borrow();
            let found = items.last();
            found
                .cloned()
                .ok_or_else(|| err(module, span, format!("{name} on an empty list")))
        }
        "IndexOf" => {
            let needle = arg(&args, 0, module, span)?;
            let items = items.borrow();
            let at = items.iter().position(|v| values_equal(v, &needle));
            Ok(Value::Int(at.map_or(-1, |i| i as i64)))
        }
        "CountOf" => {
            let needle = arg(&args, 0, module, span)?;
            let n = items.borrow().iter().filter(|v| values_equal(v, &needle)).count();
            Ok(Value::Int(n as i64))
        }
        "RemoveValue" => {
            let needle = arg(&args, 0, module, span)?;
            let mut items = items.borrow_mut();
            match items.iter().position(|v| values_equal(v, &needle)) {
                Some(at) => {
                    items.remove(at);
                    Ok(Value::Bool(true))
                }
                None => Ok(Value::Bool(false)),
            }
        }
        "Pop" => {
            let mut items = items.borrow_mut();
            items
                .pop()
                .ok_or_else(|| err(module, span, "pop from empty list"))
        }
        "Get" => {
            let index = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let items = items.borrow();
            if index < 0 || index as usize >= items.len() {
                return Err(err(module, span, "get index out of bounds")
                    .with_code(crate::trap::BOUNDS));
            }
            Ok(items[index as usize].clone())
        }
        "Set" => {
            let index = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let value = arg(&args, 1, module, span)?;
            let mut items = items.borrow_mut();
            if index < 0 || index as usize >= items.len() {
                return Err(err(module, span, "set index out of bounds")
                    .with_code(crate::trap::BOUNDS));
            }
            items[index as usize] = value;
            Ok(Value::Void)
        }
        "Insert" => {
            let index = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let value = arg(&args, 1, module, span)?;
            let mut items = items.borrow_mut();
            if index < 0 || index as usize > items.len() {
                return Err(err(module, span, "insert index out of bounds")
                    .with_code(crate::trap::BOUNDS));
            }
            items.insert(index as usize, value);
            Ok(Value::Void)
        }
        "Remove" | "RemoveAt" => {
            let index = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let mut items = items.borrow_mut();
            if index < 0 || index as usize >= items.len() {
                return Err(err(module, span, "remove index out of bounds")
                    .with_code(crate::trap::BOUNDS));
            }
            Ok(items.remove(index as usize))
        }
        "Clear" => {
            items.borrow_mut().clear();
            Ok(Value::Void)
        }
        "Contains" => {
            let needle = arg(&args, 0, module, span)?;
            let found = items.borrow().iter().any(|v| values_equal(v, &needle));
            Ok(Value::Bool(found))
        }
        "Join" => {
            let sep = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let items = items.borrow();
            let parts: Vec<String> = items.iter().map(|v| v.display()).collect();
            Ok(Value::str(parts.join(&sep)))
        }
        _ => Err(err(module, span, format!("list has no method `{}`", name))),
    }
}

pub(crate) fn call_checked_map_access(
    op: crate::ir::MapAccessOp, receiver: Value, key: Value, module: usize, span: Span,
) -> R<Value> {
    let Value::Map(map) = receiver else {
        return Err(err(module, span, "invalid checked Map receiver"));
    };
    map_access(op, &map, key, module, span)
}

fn map_access(
    op: crate::ir::MapAccessOp, map: &RefCell<Vec<(Value, Value)>>,
    key: Value, module: usize, span: Span,
) -> R<Value> {
    let value = match op {
        crate::ir::MapAccessOp::Get => map.borrow().iter()
            .find(|(k, _)| values_equal(k, &key)).map(|(_, value)| value.clone()),
        crate::ir::MapAccessOp::Remove => {
            let mut map = map.borrow_mut();
            let pos = map.iter().position(|(k, _)| values_equal(k, &key));
            pos.map(|index| map.remove(index).1)
        }
    };
    value.ok_or_else(|| err(module, span, op.missing_message(&key.display())))
}

fn call_map_method(
    name: &str,
    map: Rc<RefCell<Vec<(Value, Value)>>>,
    args: Vec<Value>,
    module: usize,
    span: Span,
) -> R<Value> {
    if let Some(op) = crate::ir::MapAccessOp::from_method(name) {
        let key = arg(&args, 0, module, span)?;
        return map_access(op, &map, key, module, span);
    }
    match name {
        "Len" => Ok(Value::Int(map.borrow().len() as i64)),
        "Set" => {
            let key = arg(&args, 0, module, span)?;
            let value = arg(&args, 1, module, span)?;
            let mut map = map.borrow_mut();
            if let Some((_, slot)) = map.iter_mut().find(|(k, _)| values_equal(k, &key)) {
                *slot = value;
            } else {
                map.push((key, value));
            }
            Ok(Value::Void)
        }
        "GetOr" => {
            let key = arg(&args, 0, module, span)?;
            let fallback = arg(&args, 1, module, span)?;
            let map = map.borrow();
            Ok(map
                .iter()
                .find(|(k, _)| values_equal(k, &key))
                .map(|(_, v)| v.clone())
                .unwrap_or(fallback))
        }
        "Has" => {
            let key = arg(&args, 0, module, span)?;
            let found = map.borrow().iter().any(|(k, _)| values_equal(k, &key));
            Ok(Value::Bool(found))
        }
        "Clear" => {
            map.borrow_mut().clear();
            Ok(Value::Void)
        }
        "Keys" => Ok(Value::array(
            map.borrow().iter().map(|(k, _)| k.clone()).collect(),
        )),
        "Values" => Ok(Value::array(
            map.borrow().iter().map(|(_, v)| v.clone()).collect(),
        )),
        _ => Err(err(module, span, format!("map has no method `{}`", name))),
    }
}

fn json_order_key_eq(key: &Value, expected: &str) -> bool {
    matches!(key, Value::Str(s) if s.as_ref() == expected)
}

pub(crate) fn wj_to_value(w: crate::json_order::WangJson) -> Value {
    match w {
        crate::json_order::WangJson::Null => Value::Void,
        crate::json_order::WangJson::Bool(b) => Value::Bool(b),
        crate::json_order::WangJson::Int(i) => Value::Int(i),
        crate::json_order::WangJson::Float(f) => Value::Float(f),
        crate::json_order::WangJson::Str(s) => Value::Str(Rc::from(s.as_ref())),
        crate::json_order::WangJson::Array(a) => Value::Array(Rc::new(RefCell::new(
            a.into_iter().map(wj_to_value).collect(),
        ))),
        crate::json_order::WangJson::Object(o) => Value::map(
            o.into_iter()
                .map(|(k, v)| (Value::str(k), wj_to_value(v)))
                .collect(),
        ),
    }
}

pub(crate) fn value_json_write(v: &Value, out: &mut String, module: usize, span: Span) -> R<()> {
    match v {
        Value::Void => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int(i) => out.push_str(&i.to_string()),
        Value::UInt(u) => out.push_str(&u.to_string()),
        Value::Float(f) => out.push_str(&format!("{}", f)),
        Value::Str(s) => crate::json_order::write_json_string(s, out),
        Value::Array(items) => {
            out.push('[');
            let items = items.borrow();
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                value_json_write(item, out, module, span)?;
            }
            out.push(']');
        }
        Value::Map(map) => {
            out.push('{');
            let map = map.borrow();
            for (i, (k, val)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let key: String = match k {
                    Value::Str(s) => s.as_ref().to_string(),
                    other => other.display(),
                };
                crate::json_order::write_json_string(&key, out);
                out.push(':');
                value_json_write(val, out, module, span)?;
            }
            out.push('}');
        }
        other => {
            return Err(err(
                module,
                span,
                format!("cannot stringify `{}`", other.type_name()),
            ));
        }
    }
    Ok(())
}

fn call_set_method(
    name: &str,
    set: Rc<RefCell<Vec<Value>>>,
    args: Vec<Value>,
    module: usize,
    span: Span,
) -> R<Value> {
    match name {
        "Len" => Ok(Value::Int(set.borrow().len() as i64)),
        "Add" => {
            let value = arg(&args, 0, module, span)?;
            let mut set = set.borrow_mut();
            if !set.iter().any(|v| values_equal(v, &value)) {
                set.push(value);
                Ok(Value::Bool(true))
            } else {
                Ok(Value::Bool(false))
            }
        }
        "Has" => {
            let value = arg(&args, 0, module, span)?;
            Ok(Value::Bool(
                set.borrow().iter().any(|v| values_equal(v, &value)),
            ))
        }
        "Remove" => {
            let value = arg(&args, 0, module, span)?;
            let mut set = set.borrow_mut();
            if let Some(pos) = set.iter().position(|v| values_equal(v, &value)) {
                set.remove(pos);
                Ok(Value::Bool(true))
            } else {
                Ok(Value::Bool(false))
            }
        }
        "Clear" => {
            set.borrow_mut().clear();
            Ok(Value::Void)
        }
        "Values" => Ok(Value::array(set.borrow().clone())),
        _ => Err(err(module, span, format!("set has no method `{}`", name))),
    }
}

pub(crate) fn call_checked_queue_read(
    op: crate::ir::QueueReadOp, receiver: Value, module: usize, span: Span,
) -> R<Value> {
    let Value::Queue(queue) = receiver else {
        return Err(err(module, span, "invalid checked Queue receiver"));
    };
    queue_read(op, &queue, module, span)
}

fn queue_read(
    op: crate::ir::QueueReadOp, queue: &RefCell<std::collections::VecDeque<Value>>,
    module: usize, span: Span,
) -> R<Value> {
    let value = match op {
        crate::ir::QueueReadOp::Pop => queue.borrow_mut().pop_front(),
        crate::ir::QueueReadOp::Peek => queue.borrow().front().cloned(),
    };
    value.ok_or_else(|| err(module, span, op.empty_message()))
}

fn call_queue_method(
    name: &str,
    queue: Rc<RefCell<std::collections::VecDeque<Value>>>,
    args: Vec<Value>,
    module: usize,
    span: Span,
) -> R<Value> {
    if let Some(op) = crate::ir::QueueReadOp::from_method(name) {
        return queue_read(op, &queue, module, span);
    }
    match name {
        "Len" => Ok(Value::Int(queue.borrow().len() as i64)),
        "Push" | "Enqueue" => {
            queue.borrow_mut().push_back(arg(&args, 0, module, span)?);
            Ok(Value::Void)
        }
        "Clear" => {
            queue.borrow_mut().clear();
            Ok(Value::Void)
        }
        _ => Err(err(module, span, format!("queue has no method `{}`", name))),
    }
}

fn call_json_method<H: Host>(
    vm: &mut Vm<H>,
    name: &str,
    json: Rc<RefCell<JsonValue>>,
    args: Vec<Value>,
    module: usize,
    span: Span,
) -> R<Value> {
    // Convenience aliases for the free `json.*` functions.
    match name {
        "Stringify" => {
            let text = serde_json::to_string(&*json.borrow())
                .map_err(|e| err(module, span, format!("cannot serialize json: {}", e)))?;
            Ok(Value::str(text))
        }
        "Pretty" => {
            let text = serde_json::to_string_pretty(&*json.borrow())
                .map_err(|e| err(module, span, format!("cannot serialize json: {}", e)))?;
            Ok(Value::str(text))
        }
        "Get" => {
            let path = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let segments = parse_json_path(&path);
            let found = json_get(&json.borrow(), &segments)
                .cloned()
                .unwrap_or(JsonValue::Null);
            Ok(Value::json(found))
        }
        "Has" => {
            let path = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let segments = parse_json_path(&path);
            Ok(Value::Bool(json_get(&json.borrow(), &segments).is_some()))
        }
        "Set" => {
            let path = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let new_value = as_json(&arg(&args, 1, module, span)?, module, span)?;
            let value = new_value.borrow().clone();
            let segments = parse_json_path(&path);
            json_set(&mut json.borrow_mut(), &segments, value).map_err(|e| err(module, span, e))?;
            Ok(Value::Void)
        }
        "Push" => {
            let value = as_json(&arg(&args, 0, module, span)?, module, span)?;
            let value = value.borrow().clone();
            let mut json = json.borrow_mut();
            match &mut *json {
                JsonValue::Array(items) => {
                    items.push(value);
                    Ok(Value::Void)
                }
                _ => Err(err(module, span, "json.push requires an array")),
            }
        }
        "Put" => {
            let key = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let value = as_json(&arg(&args, 1, module, span)?, module, span)?;
            let value = value.borrow().clone();
            let mut json = json.borrow_mut();
            match &mut *json {
                JsonValue::Object(obj) => {
                    obj.insert(key, value);
                    Ok(Value::Void)
                }
                _ => Err(err(module, span, "json.put requires an object")),
            }
        }
        "Remove" => {
            let path = as_str(&arg(&args, 0, module, span)?, module, span)?;
            let segments = parse_json_path(&path);
            json_remove(&mut json.borrow_mut(), &segments).map_err(|e| err(module, span, e))?;
            Ok(Value::Void)
        }
        "AsString" | "AsI64" | "AsF64" | "AsBool" | "TypeName" | "Len" | "Keys" => {
            let mut all = vec![Value::Json(json.clone())];
            all.extend(args);
            let builtin = match name {
                "TypeName" => "Json.Type",
                "AsString" => "Json.AsString",
                "AsI64" => "Json.AsI64",
                "AsF64" => "Json.AsF64",
                "AsBool" => "Json.AsBool",
                "Len" => "Json.Len",
                "Keys" => "Json.Keys",
                _ => unreachable!(),
            };
            call_builtin(vm, builtin, all, module, span)
        }
        _ => Err(err(module, span, format!("json has no method `{}`", name))),
    }
}

pub(crate) fn parse_json_path(path: &str) -> Vec<JsonPath> {
    let mut result = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = path.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '.' => {
                if !current.is_empty() {
                    result.push(JsonPath::Key(std::mem::take(&mut current)));
                }
                i += 1;
            }
            '[' => {
                if !current.is_empty() {
                    result.push(JsonPath::Key(std::mem::take(&mut current)));
                }
                i += 1;
                let mut number = String::new();
                while i < chars.len() && chars[i] != ']' {
                    number.push(chars[i]);
                    i += 1;
                }
                if i < chars.len() {
                    i += 1;
                }
                if let Ok(index) = number.trim().parse::<usize>() {
                    result.push(JsonPath::Index(index));
                }
            }
            c => {
                current.push(c);
                i += 1;
            }
        }
    }
    if !current.is_empty() {
        if let Ok(index) = current.parse::<usize>() {
            result.push(JsonPath::Index(index));
        } else {
            result.push(JsonPath::Key(current));
        }
    }
    result
}

pub(crate) enum JsonPath {
    Key(String),
    Index(usize),
}

pub(crate) fn json_get<'a>(value: &'a JsonValue, path: &[JsonPath]) -> Option<&'a JsonValue> {
    let mut current = value;
    for segment in path {
        current = match segment {
            JsonPath::Key(key) => current.get(key)?,
            JsonPath::Index(index) => current.get(*index)?,
        };
    }
    Some(current)
}

pub(crate) fn json_set(value: &mut JsonValue, path: &[JsonPath], new_value: JsonValue) -> Result<(), String> {
    // Preflight the entire path before replacing even the first mismatched
    // parent. Count only new slots; compare before adding one to an index.
    if path.len() > 128 {
        return Err("json set path too deep".into());
    }
    let mut budget = 1_048_576usize;
    let mut existing = Some(&*value);
    for part in path {
        existing = match part {
            JsonPath::Key(key) => existing.and_then(|v| v.get(key)),
            JsonPath::Index(index) => {
                let array = existing.and_then(JsonValue::as_array);
                let len = array.map_or(0, Vec::len);
                if *index >= len {
                    let gap = *index - len;
                    if gap >= budget {
                        return Err("json set array growth limit exceeded".into());
                    }
                    budget -= gap + 1;
                }
                array.and_then(|a| a.get(*index))
            }
        };
    }
    let mut dst = value;
    for part in path {
        dst = match part {
            JsonPath::Key(key) => {
                if !dst.is_object() {
                    *dst = JsonValue::Object(JsonMap::new());
                }
                dst.as_object_mut().unwrap().entry(key.clone()).or_insert(JsonValue::Null)
            }
            JsonPath::Index(index) => {
                if !dst.is_array() {
                    *dst = JsonValue::Array(Vec::new());
                }
                let array = dst.as_array_mut().unwrap();
                if *index >= array.len() {
                    array.resize(*index + 1, JsonValue::Null);
                }
                &mut array[*index]
            }
        };
    }
    *dst = new_value;
    Ok(())
}

#[cfg(test)]
mod json_write_tests {
    use super::{json_set, parse_json_path, JsonValue};

    #[test]
    fn failed_growth_does_not_replace_the_parent() {
        let original = serde_json::json!({"keep": 42});
        let mut doc = original.clone();
        for text in [
            "keep[524288].child[524288]".to_string(),
            format!("keep[{}]", usize::MAX),
            "keep[1048576]".to_string(),
        ] {
            let path = parse_json_path(&text);
            assert_eq!(json_set(&mut doc, &path, JsonValue::Null).unwrap_err(),
                       "json set array growth limit exceeded");
            assert_eq!(doc, original);
        }
        let path = parse_json_path(&"a.".repeat(129));
        assert_eq!(json_set(&mut doc, &path, JsonValue::Null).unwrap_err(), "json set path too deep");
        assert_eq!(doc, original);
    }
}

pub(crate) fn json_remove(value: &mut JsonValue, path: &[JsonPath]) -> Result<(), String> {
    if path.is_empty() {
        return Err("cannot remove the root json value".to_string());
    }
    if path.len() == 1 {
        match &path[0] {
            JsonPath::Key(key) => {
                if let Some(obj) = value.as_object_mut() {
                    obj.remove(key);
                    Ok(())
                } else {
                    Err("json path parent is not an object".to_string())
                }
            }
            JsonPath::Index(index) => {
                if let Some(array) = value.as_array_mut() {
                    if *index < array.len() {
                        array.remove(*index);
                        Ok(())
                    } else {
                        Err("json array index out of bounds".to_string())
                    }
                } else {
                    Err("json path parent is not an array".to_string())
                }
            }
        }
    } else {
        let child = match &path[0] {
            JsonPath::Key(key) => value.get_mut(key),
            JsonPath::Index(index) => value.get_mut(*index),
        };
        match child {
            Some(child) => json_remove(child, &path[1..]),
            None => Ok(()),
        }
    }
}

// ============================================================================
// `std.sync` primitives — mutex / rwlock / semaphore / condvar / once /
// wait group / barrier / atomics.
//
// The interpreter runs these on a process-local Rust `std::sync` backend. The
// VM itself is still cooperatively scheduled on worker VMs; these primitives
// guard shared tables/channels between tasks. The int64/bool syscall boundary
// checks the supplied ordering before applying it to the Rust atomic value.
// ============================================================================

#[derive(Default)]
struct SyncMutex {
    owner: Mutex<Option<std::thread::ThreadId>>,
    available: Condvar,
}

#[cfg(not(target_arch = "wasm32"))]
impl SyncMutex {
    fn acquire(&self, timeout: Option<Duration>) -> bool {
        let current = std::thread::current().id();
        let mut owner = self.owner.lock().unwrap();
        if *owner == Some(current) {
            return false;
        }
        if let Some(limit) = timeout {
            (owner, _) = self.available.wait_timeout_while(owner, limit, |v| v.is_some()).unwrap();
            if owner.is_some() {
                return false;
            }
        } else {
            owner = self.available.wait_while(owner, |v| v.is_some()).unwrap();
        }
        *owner = Some(current);
        true
    }

    fn release(&self) -> Result<(), SysErr> {
        let mut owner = self.owner.lock().unwrap();
        if *owner != Some(std::thread::current().id()) {
            return Err(SysErr { kind: "InvalidState", message: "mutex not owned by caller".into(), path: String::new() });
        }
        *owner = None;
        self.available.notify_one();
        Ok(())
    }
}

#[derive(Default)]
struct SyncCondition {
    queue: Mutex<VecDeque<Arc<Condvar>>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl SyncCondition {
    fn wait(&self, mutex: &SyncMutex, timeout: Duration) -> Result<bool, SysErr> {
        // Holding the queue through release closes the lost-wakeup window.
        // Only removal by a notifier counts as a signal, never a spurious wake.
        let waiter = Arc::new(Condvar::new());
        let mut queue = self.queue.lock().unwrap();
        mutex.release()?;
        queue.push_back(waiter.clone());
        let pending = |q: &mut VecDeque<Arc<Condvar>>| q.iter().any(|w| Arc::ptr_eq(w, &waiter));
        (queue, _) = waiter.wait_timeout_while(queue, timeout, pending).unwrap();
        let notified = !pending(&mut queue);
        if !notified {
            queue.retain(|w| !Arc::ptr_eq(w, &waiter));
        }
        drop(queue);
        mutex.acquire(None);
        Ok(notified)
    }

    fn signal(&self, broadcast: bool) {
        let mut queue = self.queue.lock().unwrap();
        while let Some(waiter) = queue.pop_front() {
            waiter.notify_one();
            if !broadcast { break; }
        }
    }
}
#[derive(Default)]
struct SyncRwLock {
    state: Mutex<SyncRwState>,
    changed: Condvar,
}

#[derive(Default)]
struct SyncRwState {
    readers: usize,
    writer: bool,
    waiting_writers: usize,
}

impl SyncRwLock {
    fn acquire(&self, write: bool, timeout_ms: i64) -> bool {
        let start = Instant::now();
        let timeout = Duration::from_millis(timeout_ms.max(0) as u64);
        let mut state = self.state.lock().unwrap();
        if write {
            state.waiting_writers += 1;
        }
        loop {
            let ready = !state.writer
                && if write { state.readers == 0 } else { state.waiting_writers == 0 };
            if ready {
                if write {
                    state.waiting_writers -= 1;
                    state.writer = true;
                } else {
                    state.readers += 1;
                }
                return true;
            }
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                if write {
                    state.waiting_writers -= 1;
                    if state.waiting_writers == 0 {
                        self.changed.notify_all();
                    }
                }
                return false;
            }
            state = self.changed.wait_timeout(state, remaining).unwrap().0;
        }
    }

    fn release(&self, write: bool) {
        let mut state = self.state.lock().unwrap();
        if write {
            state.writer = false;
            self.changed.notify_all();
        } else if state.readers != 0 {
            state.readers -= 1;
            if state.readers == 0 {
                self.changed.notify_all();
            }
        }
    }
}
struct SyncSem {
    count: Mutex<isize>,
    wake: Condvar,
}
struct SyncOnce {
    done: AtomicBool,
}
struct SyncWg {
    count: AtomicI64,
    mutex: Mutex<()>,
    wake: Condvar,
}
struct SyncBarrier {
    parties: i64,
    state: Mutex<BarrierRound>,
    wake: Condvar,
}

#[derive(Default)]
struct BarrierRound {
    arrived: i64,
    generation: u64,
}

impl SyncBarrier {
    fn wait(&self, timeout: Duration) -> i64 {
        let mut state = self.state.lock().unwrap();
        let generation = state.generation;
        state.arrived += 1;
        if state.arrived == self.parties {
            state.arrived = 0;
            state.generation = generation.wrapping_add(1);
            self.wake.notify_all();
            return 0;
        }
        // The last arrival and timeout withdrawal must commit under the same lock.
        if !timeout.is_zero() {
            (state, _) = self.wake.wait_timeout_while(state, timeout, |s| {
                s.generation == generation
            }).unwrap();
        }
        if state.generation != generation {
            return 0;
        }
        state.arrived -= 1;
        -1
    }
}

#[derive(Clone)]
enum SyncObj {
    Mutex(Arc<SyncMutex>),
    RwLock(Arc<SyncRwLock>),
    Sem(Arc<SyncSem>),
    Cond(Arc<SyncCondition>),
    Once(Arc<SyncOnce>),
    Wg(Arc<SyncWg>),
    Barrier(Arc<SyncBarrier>),
}

fn sync_table() -> &'static Mutex<HashMap<i64, SyncObj>> {
    static TABLE: OnceLock<Mutex<HashMap<i64, SyncObj>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn sync_atoms_i64() -> &'static Mutex<HashMap<i64, Arc<AtomicI64>>> {
    static TABLE: OnceLock<Mutex<HashMap<i64, Arc<AtomicI64>>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn sync_atoms_bool() -> &'static Mutex<HashMap<i64, Arc<AtomicBool>>> {
    static TABLE: OnceLock<Mutex<HashMap<i64, Arc<AtomicBool>>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_sync_id() -> i64 {
    static NEXT: AtomicI64 = AtomicI64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn sync_lookup(id: i64) -> Option<SyncObj> {
    sync_table().lock().unwrap().get(&id).cloned()
}



// ============================================================================
// `sys.*` — sandboxed filesystem / OS primitives backing the `fs` and `os`
// official packages. These are the low-level Rust hooks; the Wang-facing
// API lives in `stdlib/Fs.wang` and `stdlib/Os.wang`.
//
// Every call returns a JSON envelope:
//   { "ok": bool, "kind": string, "message": string, "path": string, "value": json }
// `kind` is one of: "" (success), NotFound, PermissionDenied, AlreadyExists,
// InvalidPath, SandboxViolation, IoError, Unsupported.
// ============================================================================

#[cfg(not(target_arch = "wasm32"))]
struct SysState {
    root: PathBuf,
    streams: HashMap<i64, StreamSlot>,
    locks: HashMap<i64, LockSlot>,
    next_id: i64,
}

#[cfg(not(target_arch = "wasm32"))]
enum StreamSlot {
    Reader(File),
    Writer(File),
    Append(File),
}

#[cfg(all(not(target_arch = "wasm32"), unix))]
fn try_unix_file_lock(file: &File) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    // flock is an open-file-description lock: a second open in this process
    // or another process conflicts, and closing the File releases the lease.
    if unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct LockSlot {
    #[cfg(not(windows))]
    path: String,
    _file: File,
}

#[cfg(not(target_arch = "wasm32"))]
fn sys_state() -> &'static Mutex<SysState> {
    static SYS: OnceLock<Mutex<SysState>> = OnceLock::new();
    SYS.get_or_init(|| {
        let root = std::env::var("WANG_SANDBOX")
            .ok()
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        Mutex::new(SysState {
            // In particular, Windows TEMP may use an 8.3 alias. Resolve
            // relative input from the same root used for containment checks.
            root: canonical_root(&root),
            streams: HashMap::new(),
            locks: HashMap::new(),
            next_id: 1,
        })
    })
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy)]
enum Cap {
    Read = 1,
    Write = 2,
    Delete = 4,
    Traverse = 8,
}

// Only scheduled workers inherit their parent VM's grants. Stream handles
// and advisory locks remain in the process I/O registry.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct FsGrants(std::sync::atomic::AtomicU8);

#[cfg(not(target_arch = "wasm32"))]
impl Default for FsGrants {
    fn default() -> Self {
        let initial = Cap::Read as u8 | Cap::Write as u8 | Cap::Traverse as u8;
        Self(std::sync::atomic::AtomicU8::new(initial))
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct SysErr {
    kind: &'static str,
    message: String,
    path: String,
}

#[cfg(not(target_arch = "wasm32"))]
impl From<RuntimeError> for SysErr {
    fn from(e: RuntimeError) -> Self {
        SysErr {
            kind: "InvalidPath",
            message: e.message,
            path: String::new(),
        }
    }
}

fn json_obj(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    let mut map = JsonMap::new();
    for (key, value) in pairs {
        map.insert(key.to_string(), value);
    }
    JsonValue::Object(map)
}

fn sys_ok(value: JsonValue) -> Value {
    Value::json(json_obj(vec![
        ("ok", JsonValue::Bool(true)),
        ("kind", JsonValue::String(String::new())),
        ("message", JsonValue::String(String::new())),
        ("path", JsonValue::String(String::new())),
        ("value", value),
    ]))
}

fn sys_err_value(kind: &str, message: String, path: String) -> Value {
    Value::json(json_obj(vec![
        ("ok", JsonValue::Bool(false)),
        ("kind", JsonValue::String(kind.to_string())),
        ("message", JsonValue::String(message)),
        ("path", JsonValue::String(path)),
        ("value", JsonValue::Null),
    ]))
}

/// Run a child process with the console window hidden (CREATE_NO_WINDOW on
/// Windows). Returns `{ code, stdout, stderr }`; a spawn failure yields
/// `code = -1` with the OS error in `stderr`. Wasm / AOT hosts do not spawn.
#[cfg(not(target_arch = "wasm32"))]
fn sys_exec(args: &[Value], module: usize, span: Span) -> R<Value> {
    let program = as_str(&arg(args, 0, module, span)?, module, span)?;
    let argv: Vec<String> = match args.get(1) {
        Some(Value::Array(items)) | Some(Value::List(items)) => items
            .borrow()
            .iter()
            .map(|v| as_str(v, module, span))
            .collect::<R<_>>()?,
        _ => return Err(err(module, span, "sys.exec expects an array of string arguments")),
    };
    let cwd = match args.get(2) {
        Some(Value::Str(v)) => v.to_string(),
        _ => String::new(),
    };

    let mut cmd = Command::new(program);
    cmd.args(&argv);
    if !cwd.is_empty() {
        cmd.current_dir(cwd);
    }
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW: do not pop a foreground console for the child.
        cmd.creation_flags(0x0800_0000);
    }

    let output = match cmd.output() {
        Ok(o) => o,
        Err(e) => {
            return Ok(Value::json(json_obj(vec![
                ("code", JsonValue::Number(serde_json::Number::from(-1))),
                ("stdout", JsonValue::String(String::new())),
                ("stderr", JsonValue::String(e.to_string())),
            ])));
        }
    };
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    Ok(Value::json(json_obj(vec![
        ("code", JsonValue::Number(serde_json::Number::from(code as i64))),
        ("stdout", JsonValue::String(stdout)),
        ("stderr", JsonValue::String(stderr)),
    ])))
}

#[cfg(target_arch = "wasm32")]
fn sys_exec(_args: &[Value], module: usize, span: Span) -> R<Value> {
    Err(err(module, span, "sys.exec is not available in the wasm host"))
}

#[cfg(not(target_arch = "wasm32"))]
fn map_io_err(e: &std::io::Error, path: &str) -> SysErr {
    use std::io::ErrorKind::*;
    let kind = match e.kind() {
        NotFound => "NotFound",
        PermissionDenied => "PermissionDenied",
        AlreadyExists => "AlreadyExists",
        _ => "IoError",
    };
    SysErr {
        kind,
        message: e.to_string(),
        path: path.to_string(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn clean_extended(p: &Path) -> PathBuf {
    #[cfg(windows)]
    { crate::source::plain_path(p) }
    #[cfg(not(windows))]
    { p.to_path_buf() }
}

#[cfg(not(target_arch = "wasm32"))]
fn canonical_root(root: &Path) -> PathBuf {
    clean_extended(&fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()))
}

#[cfg(windows)]
fn component_eq(a: &Component, b: &Component) -> bool {
    let a = a.as_os_str().to_string_lossy();
    let b = b.as_os_str().to_string_lossy();
    a.eq_ignore_ascii_case(&b)
}

#[cfg(not(windows))]
fn component_eq(a: &Component, b: &Component) -> bool {
    a == b
}

#[cfg(not(target_arch = "wasm32"))]
fn path_starts_with(child: &Path, root: &Path) -> bool {
    let mut child = child.components();
    let mut root = root.components();
    loop {
        match root.next() {
            None => return true,
            Some(rc) => match child.next() {
                None => return false,
                Some(cc) => {
                    if !component_eq(&cc, &rc) {
                        return false;
                    }
                }
            },
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn lexical_normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(windows)]
fn check_local_part(input: &str) -> Result<(), SysErr> {
    let path = Path::new(input);
    if !path.is_absolute()
        && (path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_))))
    {
        return Err(SysErr {
            kind: "InvalidPath",
            message: "expected a relative or fully qualified local path".to_string(),
            path: input.to_string(),
        });
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve(
    state: &SysState,
    input: &str,
    check_leaf: bool,
) -> Result<PathBuf, SysErr> {
    let raw = input.trim().to_string();
    if raw.is_empty() {
        return Err(SysErr {
            kind: "InvalidPath",
            message: "empty path".to_string(),
            path: raw.clone(),
        });
    }
    // Strip the Windows extended-length prefix before normalization; the
    // prefix alone must not be able to bypass containment checks.
    let cleaned = clean_extended(Path::new(&raw));
    #[cfg(windows)]
    check_local_part(&raw)?;
    let candidate = if cleaned.is_absolute() {
        cleaned
    } else {
        state.root.join(cleaned)
    };
    let normalized = lexical_normalize(&candidate);
    let root_canon = canonical_root(&state.root);
    if !path_starts_with(&normalized, &root_canon) {
        return Err(SysErr {
            kind: "SandboxViolation",
            message: format!("path `{raw}` escapes the sandbox root"),
            path: raw.clone(),
        });
    }
    // Check even dangling links and missing leaf paths. Canonicalizing
    // only the final path misses redirects back into the sandbox.
    let mut probe = root_canon.clone();
    let mut parts = normalized.components().skip(root_canon.components().count()).peekable();
    while let Some(part) = parts.next() {
        if !check_leaf && parts.peek().is_none() { break; }
        probe.push(part);
        match fs::symlink_metadata(&probe) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(SysErr {
                    kind: "SandboxViolation",
                    message: format!("symlink in sandbox path `{raw}`"),
                    path: raw,
                });
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(map_io_err(&e, &raw)),
        }
    }
    let checked = if check_leaf { Some(normalized.as_path()) } else { normalized.parent() };
    if let Some(ancestor) = checked.and_then(|p| p.ancestors().find(|a| a.exists())) {
        if path_starts_with(ancestor, &root_canon) {
            let real = clean_extended(&fs::canonicalize(ancestor).map_err(|e| map_io_err(&e, &raw))?);
            if !path_starts_with(&real, &root_canon) {
                return Err(SysErr {
                    kind: "SandboxViolation",
                    message: format!("ancestor of `{raw}` escapes the sandbox root"),
                    path: raw,
                });
            }
        }
    }
    Ok(normalized)
}

#[cfg(not(target_arch = "wasm32"))]
fn remove_entry(path: &Path, recursive: bool) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const DIRECTORY: u32 = 0x10;
        const REPARSE_POINT: u32 = 0x400;
        // A directory symlink is not a directory to is_dir(), but Windows
        // requires RemoveDirectoryW rather than DeleteFileW for the link.
        // Never pass a directory reparse point to recursive removal.
        if meta.file_attributes() & (DIRECTORY | REPARSE_POINT) == (DIRECTORY | REPARSE_POINT) {
            return fs::remove_dir(path);
        }
    }
    if !meta.is_dir() {
        fs::remove_file(path)
    } else if recursive {
        fs::remove_dir_all(path)
    } else {
        fs::remove_dir(path)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn require_cap(grants: u8, cap: Cap, path: &str) -> Result<(), SysErr> {
    if grants & cap as u8 != 0 {
        Ok(())
    } else {
        let name = match cap {
            Cap::Read => "read",
            Cap::Write => "write",
            Cap::Delete => "delete",
            Cap::Traverse => "traverse",
        };
        Err(SysErr {
            kind: "PermissionDenied",
            message: format!("operation requires the `{name}` capability"),
            path: path.to_string(),
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn stat_value(path: &Path, follow: bool) -> Result<JsonValue, SysErr> {
    let raw = path.to_string_lossy().to_string();
    let meta = if follow {
        fs::metadata(path)
    } else {
        fs::symlink_metadata(path)
    }
    .map_err(|e| map_io_err(&e, &raw))?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    #[cfg(windows)]
    let permissions: u32 = if meta.permissions().readonly() {
        0o444
    } else {
        0o644
    };
    #[cfg(unix)]
    let permissions: u32 = {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode()
    };
    let ft = meta.file_type();
    Ok(json_obj(vec![
        ("size", JsonValue::from(meta.len())),
        ("is_file", JsonValue::Bool(ft.is_file())),
        ("is_dir", JsonValue::Bool(ft.is_dir())),
        ("is_symlink", JsonValue::Bool(ft.is_symlink())),
        ("modified", JsonValue::from(modified)),
        ("permissions", JsonValue::from(permissions)),
    ]))
}

#[cfg(not(target_arch = "wasm32"))]
fn sys_walk(root: &Path) -> Result<Vec<JsonValue>, SysErr> {
    // Match the desktop inventory order without recursion, a second set
    // of absolute names or silently skipping a failed directory entry.
    let mut out: Vec<JsonValue> = Vec::new();
    let mut pending: Vec<usize> = Vec::new();
    let mut dir = root.to_path_buf();
    let mut bytes = 0usize;
    loop {
        let fail = |e: std::io::Error| map_io_err(&e, &dir.to_string_lossy());
        for entry in fs::read_dir(&dir).map_err(fail)? {
            let entry = entry.map_err(fail)?;
            let path = entry.path();
            let name = path
                .strip_prefix(root)
                .ok()
                .and_then(Path::to_str)
                .ok_or_else(|| SysErr {
                    kind: "InvalidPath",
                    message: "directory entry is not a UTF-8 relative path".to_string(),
                    path: dir.to_string_lossy().into_owned(),
                })?;
            if out.len() >= 1_048_576 || name.len() > 64 * 1024 * 1024 - bytes {
                return Err(SysErr {
                    kind: "IoError",
                    message: "directory inventory limit exceeded".to_string(),
                    path: root.to_string_lossy().into_owned(),
                });
            }
            bytes += name.len();
            let meta = fs::symlink_metadata(&path).map_err(|e| map_io_err(&e, name))?;
            #[cfg(windows)]
            let descend = {
                use std::os::windows::fs::MetadataExt;
                meta.is_dir() && meta.file_attributes() & 0x400 == 0
            };
            #[cfg(not(windows))]
            let descend = meta.is_dir();
            if descend {
                pending.push(out.len());
            }
            #[cfg(windows)]
            let relative = name.replace('\\', "/");
            #[cfg(not(windows))]
            let relative = name.to_owned();
            out.push(JsonValue::String(relative));
        }
        let Some(index) = pending.pop() else { break };
        dir.clear();
        dir.push(root);
        dir.push(out[index].as_str().expect("walk stores paths only"));
    }
    out.sort_unstable_by(|a, b| {
        let a = a.as_str().expect("walk stores paths only");
        let b = b.as_str().expect("walk stores paths only");
        Path::new(a).cmp(Path::new(b))
    });
    Ok(out)
}

#[cfg(not(target_arch = "wasm32"))]
fn sys_i64(value: &Value) -> Result<i64, SysErr> {
    value.as_i64().ok_or_else(|| SysErr {
        kind: "TypeError",
        message: format!("expected an integer, found `{}`", value.type_name()),
        path: String::new(),
    })
}

#[cfg(not(target_arch = "wasm32"))]
impl AtomicAccess {
    fn order(self, args: &[Value], index: usize) -> Result<Ordering, SysErr> {
        // An omitted memory order defaults to sequentially consistent, the
        // strongest ordering, matching the single-owner / default-consistent
        // model. An explicit but invalid order is still rejected.
        let Some(order_arg) = args.get(index) else {
            return Ok(Ordering::SeqCst);
        };
        let parsed = match order_arg {
            Value::Str(order) => match order.as_ref() {
                "relaxed" => Some(Ordering::Relaxed),
                "acquire" if !matches!(self, Self::Store) => Some(Ordering::Acquire),
                "release" if !matches!(self, Self::Load) => Some(Ordering::Release),
                "acq_rel" if matches!(self, Self::ReadModifyWrite) => Some(Ordering::AcqRel),
                "seq_cst" => Some(Ordering::SeqCst),
                _ => None,
            },
            _ => None,
        };
        parsed.ok_or_else(|| {
            let operation = match self {
                Self::Load => "load",
                Self::Store => "store",
                Self::ReadModifyWrite => "read-modify-write",
            };
            SysErr {
                kind: "InvalidArgument",
                message: format!("invalid memory order for atomic {operation}"),
                path: String::new(),
            }
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn atomic_cas_failure(success: Ordering) -> Ordering {
    match success {
        Ordering::Release => Ordering::Relaxed,
        Ordering::AcqRel => Ordering::Acquire,
        stronger => stronger,
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod hot_atomic_publication_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod atomic_order_tests {
    use super::{Ordering, atomic_cas_failure};

    #[test]
    fn cas_mismatch_uses_only_the_load_component() {
        assert_eq!(atomic_cas_failure(Ordering::Relaxed), Ordering::Relaxed);
        assert_eq!(atomic_cas_failure(Ordering::Acquire), Ordering::Acquire);
        assert_eq!(atomic_cas_failure(Ordering::Release), Ordering::Relaxed);
        assert_eq!(atomic_cas_failure(Ordering::AcqRel), Ordering::Acquire);
        assert_eq!(atomic_cas_failure(Ordering::SeqCst), Ordering::SeqCst);
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn call_checked_ordered_atomic<H: Host>(
    vm: &mut Vm<H>, op: OrderedAtomicOp, args: &[Value], module: usize, span: Span,
) -> R<Value> {
    // Preserve the normal builtin gate after operand evaluation and before
    // checking the order string or touching the shared atom.
    vm.admit_builtin(op.builtin(), module, span)?;
    Ok(ordered_atomic_value(op, args, module, span))
}

#[cfg(not(target_arch = "wasm32"))]
fn ordered_atomic_value(op: OrderedAtomicOp, args: &[Value], module: usize, span: Span) -> Value {
    use OrderedAtomicOp::*;
    let result = (|| -> Result<Value, SysErr> {
        let order = op.access().order(args, op.order_index())?;
        let id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
        let unknown = || SysErr {
            kind: "InvalidState", message: "unknown atomic handle".into(), path: String::new(),
        };
        match op {
            I64Load | I64Store | I64Add | I64Sub | I64Cas => {
                let value = if op == I64Load { 0 } else {
                    as_i64(&arg(args, 1, module, span)?, module, span)?
                };
                let desired = if op == I64Cas {
                    as_i64(&arg(args, 2, module, span)?, module, span)?
                } else { 0 };
                let atom = sync_atoms_i64().lock().unwrap().get(&id).cloned().ok_or_else(unknown)?;
                let reply = match op {
                    I64Load => JsonValue::from(atom.load(order)),
                    I64Store => { atom.store(value, order); JsonValue::Null }
                    I64Add => JsonValue::from(atom.fetch_add(value, order)),
                    I64Sub => JsonValue::from(atom.fetch_sub(value, order)),
                    I64Cas => JsonValue::Bool(
                        atom.compare_exchange(value, desired, order, atomic_cas_failure(order)).is_ok(),
                    ),
                    _ => unreachable!("checked int64 atomic operation"),
                };
                Ok(sys_ok(reply))
            }
            BoolLoad | BoolStore | BoolCas => {
                let value = if op == BoolLoad { false } else {
                    as_bool(&arg(args, 1, module, span)?, module, span)?
                };
                let desired = if op == BoolCas {
                    as_bool(&arg(args, 2, module, span)?, module, span)?
                } else { false };
                let atom = sync_atoms_bool().lock().unwrap().get(&id).cloned().ok_or_else(unknown)?;
                let reply = match op {
                    BoolLoad => JsonValue::Bool(atom.load(order)),
                    BoolStore => { atom.store(value, order); JsonValue::Null }
                    BoolCas => JsonValue::Bool(
                        atom.compare_exchange(value, desired, order, atomic_cas_failure(order)).is_ok(),
                    ),
                    _ => unreachable!("checked bool atomic operation"),
                };
                Ok(sys_ok(reply))
            }
        }
    })();
    match result {
        Ok(value) => value,
        Err(e) => sys_err_value(e.kind, e.message, e.path),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn sys_call_sync<H: Host>(
    vm: &mut Vm<H>,
    op: &str,
    args: &[Value],
    module: usize,
    span: Span,
) -> R<Value> {
    if matches!(
        op,
        "Sys.SyncMutexLock"
            | "Sys.SyncRlock"
            | "Sys.SyncWlock"
            | "Sys.SyncSemAcquire"
            | "Sys.SyncCondWait"
            | "Sys.SyncWgWait"
            | "Sys.SyncBarrierWait"
    ) {
        // A worker blocking on a sync primitive must not starve the party
        // queued behind it on the same fixed scheduler pool.
        vm.grow_scheduler();
    }
    sys_call_sync_values(op, args, module, span)
}

/// Host-free entry for the WBC runtime to reuse the canonical `Sys.Sync*`
/// primitive table (mutex/rwlock/semaphore/condvar/once/waitgroup/barrier and
/// ordered atomics).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sys_sync_call_values(op: &str, args: &[Value]) -> R<Value> {
    sys_call_sync_values(op, args, 0, Span::default())
}

#[cfg(not(target_arch = "wasm32"))]
fn sys_call_sync_values(op: &str, args: &[Value], module: usize, span: Span) -> R<Value> {
    // NOTE: this dispatch must NOT take `sys_state().lock()`; blocking sync arms
    // spin/await while holding it would serialize every other worker's sys call.
    if let Some(atomic) = OrderedAtomicOp::from_builtin(op) {
        return Ok(ordered_atomic_value(atomic, args, module, span));
    }
    let result: Result<Value, SysErr> = (|| -> Result<Value, SysErr> {
        match op {
            // ---- std.sync: mutex ------------------------------------------
            "Sys.SyncMutexNew" => {
                let id = next_sync_id();
                sync_table()
                    .lock()
                    .unwrap()
                    .insert(id, SyncObj::Mutex(Arc::new(SyncMutex::default())));
                Ok(sys_ok(JsonValue::from(id)))
            }
            "Sys.SyncMutexLock" => {
                let id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let timeout = as_i64(&arg(args, 1, module, span)?, module, span)?;
                let Some(SyncObj::Mutex(m)) = sync_lookup(id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown mutex handle".into(), path: String::new() });
                };
                let acquired = m.acquire(Some(Duration::from_millis(timeout.max(0) as u64)));
                Ok(sys_ok(JsonValue::Bool(acquired)))
            }
            "Sys.SyncMutexUnlock" => {
                let id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let Some(SyncObj::Mutex(m)) = sync_lookup(id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown mutex handle".into(), path: String::new() });
                };
                m.release()?;
                Ok(sys_ok(JsonValue::Null))
            }

            // ---- std.sync: rwlock ------------------------------------------
            "Sys.SyncRwlockNew" => {
                let id = next_sync_id();
                sync_table().lock().unwrap().insert(
                    id,
                    SyncObj::RwLock(Arc::new(SyncRwLock::default())),
                );
                Ok(sys_ok(JsonValue::from(id)))
            }
            "Sys.SyncRlock" => {
                let id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let timeout = as_i64(&arg(args, 1, module, span)?, module, span)?;
                let Some(SyncObj::RwLock(rw)) = sync_lookup(id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown rwlock handle".into(), path: String::new() });
                };
                let acquired = rw.acquire(false, timeout);
                Ok(sys_ok(JsonValue::Bool(acquired)))
            }
            "Sys.SyncWlock" => {
                let id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let timeout = as_i64(&arg(args, 1, module, span)?, module, span)?;
                let Some(SyncObj::RwLock(rw)) = sync_lookup(id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown rwlock handle".into(), path: String::new() });
                };
                let acquired = rw.acquire(true, timeout);
                Ok(sys_ok(JsonValue::Bool(acquired)))
            }
            "Sys.SyncRunlock" => {
                let id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let Some(SyncObj::RwLock(rw)) = sync_lookup(id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown rwlock handle".into(), path: String::new() });
                };
                rw.release(false);
                Ok(sys_ok(JsonValue::Null))
            }
            "Sys.SyncWunlock" => {
                let id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let Some(SyncObj::RwLock(rw)) = sync_lookup(id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown rwlock handle".into(), path: String::new() });
                };
                rw.release(true);
                Ok(sys_ok(JsonValue::Null))
            }

            // ---- std.sync: semaphore ---------------------------------------
            "Sys.SyncSemNew" => {
                let permits = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let id = next_sync_id();
                sync_table().lock().unwrap().insert(
                    id,
                    SyncObj::Sem(Arc::new(SyncSem { count: Mutex::new(permits as isize), wake: Condvar::new() })),
                );
                Ok(sys_ok(JsonValue::from(id)))
            }
            "Sys.SyncSemAcquire" => {
                let id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let timeout = as_i64(&arg(args, 1, module, span)?, module, span)?;
                let Some(SyncObj::Sem(sem)) = sync_lookup(id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown semaphore handle".into(), path: String::new() });
                };
                let mut count = sem.count.lock().unwrap();
                let deadline = Instant::now() + Duration::from_millis(timeout.max(0) as u64);
                loop {
                    if *count > 0 {
                        *count -= 1;
                        return Ok(sys_ok(JsonValue::Bool(true)));
                    }
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Ok(sys_ok(JsonValue::Bool(false)));
                    }
                    let (g, result) = sem.wake.wait_timeout(count, remaining).unwrap();
                    count = g;
                    if result.timed_out() {
                        return Ok(sys_ok(JsonValue::Bool(false)));
                    }
                }
            }
            "Sys.SyncSemRelease" => {
                let id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let n = as_i64(&arg(args, 1, module, span)?, module, span)?;
                let Some(SyncObj::Sem(sem)) = sync_lookup(id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown semaphore handle".into(), path: String::new() });
                };
                let mut count = sem.count.lock().unwrap();
                *count += n as isize;
                sem.wake.notify_all();
                Ok(sys_ok(JsonValue::Null))
            }

            // ---- std.sync: condvar -----------------------------------------
            "Sys.SyncCondNew" => {
                let id = next_sync_id();
                sync_table().lock().unwrap().insert(id, SyncObj::Cond(Arc::new(SyncCondition::default())));
                Ok(sys_ok(JsonValue::from(id)))
            }
            "Sys.SyncCondWait" => {
                let cond_id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let mutex_id = as_i64(&arg(args, 1, module, span)?, module, span)?;
                let timeout = as_i64(&arg(args, 2, module, span)?, module, span)?;
                let Some(SyncObj::Cond(cv)) = sync_lookup(cond_id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown condvar handle".into(), path: String::new() });
                };
                let Some(SyncObj::Mutex(m)) = sync_lookup(mutex_id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown mutex handle".into(), path: String::new() });
                };
                let notified = cv.wait(&m, Duration::from_millis(timeout.max(0) as u64))?;
                Ok(sys_ok(JsonValue::Bool(notified)))
            }
            "Sys.SyncCondSignal" | "Sys.SyncCondBroadcast" => {
                let id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let Some(SyncObj::Cond(cv)) = sync_lookup(id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown condvar handle".into(), path: String::new() });
                };
                cv.signal(op == "Sys.SyncCondBroadcast");
                Ok(sys_ok(JsonValue::Null))
            }

            // ---- std.sync: once --------------------------------------------
            "Sys.SyncOnceNew" => {
                let id = next_sync_id();
                sync_table().lock().unwrap().insert(
                    id,
                    SyncObj::Once(Arc::new(SyncOnce { done: AtomicBool::new(false) })),
                );
                Ok(sys_ok(JsonValue::from(id)))
            }
            "Sys.SyncOnceEnter" => {
                let id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let Some(SyncObj::Once(o)) = sync_lookup(id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown once handle".into(), path: String::new() });
                };
                let should_run = o.done.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok();
                Ok(sys_ok(JsonValue::Bool(should_run)))
            }
            "Sys.SyncOnceDone" => {
                let id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let Some(SyncObj::Once(o)) = sync_lookup(id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown once handle".into(), path: String::new() });
                };
                Ok(sys_ok(JsonValue::Bool(o.done.load(Ordering::SeqCst))))
            }

            // ---- std.sync: wait group --------------------------------------
            "Sys.SyncWgNew" => {
                let id = next_sync_id();
                sync_table().lock().unwrap().insert(
                    id,
                    SyncObj::Wg(Arc::new(SyncWg {
                        count: AtomicI64::new(0),
                        mutex: Mutex::new(()),
                        wake: Condvar::new(),
                    })),
                );
                Ok(sys_ok(JsonValue::from(id)))
            }
            "Sys.SyncWgAdd" => {
                let id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let delta = as_i64(&arg(args, 1, module, span)?, module, span)?;
                let Some(SyncObj::Wg(wg)) = sync_lookup(id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown wait group handle".into(), path: String::new() });
                };
                wg.count.fetch_add(delta, Ordering::SeqCst);
                Ok(sys_ok(JsonValue::Null))
            }
            "Sys.SyncWgDone" => {
                let id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let Some(SyncObj::Wg(wg)) = sync_lookup(id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown wait group handle".into(), path: String::new() });
                };
                wg.count.fetch_sub(1, Ordering::SeqCst);
                let _guard = wg.mutex.lock().unwrap();
                wg.wake.notify_all();
                Ok(sys_ok(JsonValue::Null))
            }
            "Sys.SyncWgWait" => {
                let id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let timeout = as_i64(&arg(args, 1, module, span)?, module, span)?;
                let Some(SyncObj::Wg(wg)) = sync_lookup(id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown wait group handle".into(), path: String::new() });
                };
                let deadline = Instant::now() + Duration::from_millis(timeout.max(0) as u64);
                loop {
                    if wg.count.load(Ordering::SeqCst) == 0 {
                        return Ok(sys_ok(JsonValue::Bool(true)));
                    }
                    if Instant::now() >= deadline {
                        return Ok(sys_ok(JsonValue::Bool(false)));
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }

            // ---- std.sync: barrier -----------------------------------------
            "Sys.SyncBarrierNew" => {
                let parties = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let id = next_sync_id();
                sync_table().lock().unwrap().insert(
                    id,
                    SyncObj::Barrier(Arc::new(SyncBarrier {
                        parties: parties.max(1),
                        state: Mutex::new(BarrierRound::default()),
                        wake: Condvar::new(),
                    })),
                );
                Ok(sys_ok(JsonValue::from(id)))
            }
            "Sys.SyncBarrierWait" => {
                let id = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let timeout = as_i64(&arg(args, 1, module, span)?, module, span)?;
                let Some(SyncObj::Barrier(b)) = sync_lookup(id) else {
                    return Err(SysErr { kind: "InvalidState", message: "unknown barrier handle".into(), path: String::new() });
                };
                let result = b.wait(Duration::from_millis(timeout.max(0) as u64));
                Ok(sys_ok(JsonValue::from(result)))
            }

            // ---- std.sync: atomic int64 -------------------------------------
            "Sys.SyncAtomI64New" => {
                let v = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let id = next_sync_id();
                sync_atoms_i64().lock().unwrap().insert(id, Arc::new(AtomicI64::new(v)));
                Ok(sys_ok(JsonValue::from(id)))
            }

            // ---- std.sync: atomic bool --------------------------------------
            "Sys.SyncAtomBoolNew" => {
                let v = as_bool(&arg(args, 0, module, span)?, module, span)?;
                let id = next_sync_id();
                sync_atoms_bool().lock().unwrap().insert(id, Arc::new(AtomicBool::new(v)));
                Ok(sys_ok(JsonValue::from(id)))
            }

            other => Err(SysErr {
                kind: "IoError",
                message: format!("unknown sync primitive `{other}`"),
                path: String::new(),
            }),
        }
    })();
    match result {
        Ok(value) => Ok(value),
        Err(e) => Ok(sys_err_value(e.kind, e.message, e.path)),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn commit_atomic_file(state: &mut SysState, input: &str, path: &Path, data: &[u8]) -> Result<(), SysErr> {
    let parent = path.parent().ok_or_else(|| SysErr {
        kind: "InvalidPath",
        message: "file has no parent directory".to_string(),
        path: input.to_string(),
    })?;
    fs::create_dir_all(parent).map_err(|e| map_io_err(&e, input))?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    // A valid destination can already occupy a complete filesystem
    // component. Never append a suffix to the user-supplied leaf. Use an
    // independent, bounded sibling, with create_new as the ownership test.
    let mut stage = None;
    for _ in 0..16 {
        let id = state.next_id;
        state.next_id = state.next_id.checked_add(1).ok_or_else(|| SysErr {
            kind: "IoError",
            message: "temporary name ids exhausted".to_string(),
            path: input.to_string(),
        })?;
        let name = format!(".wang-tmp-{stamp:x}-{id:x}");
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(&name))
        {
            continue;
        }
        let tmp = parent.join(name);
        match File::create_new(&tmp) {
            Ok(file) => {
                stage = Some((tmp, file));
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(map_io_err(&e, input)),
        }
    }
    let (tmp, mut file) = stage.ok_or_else(|| SysErr {
        kind: "AlreadyExists",
        message: "atomic staging names occupied".to_string(),
        path: input.to_string(),
    })?;
    if let Err(e) = file.write_all(data).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(map_io_err(&e, input));
    }
    drop(file);
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        map_io_err(&e, input)
    })?;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
trait SysOsSource {
    fn now_ms(&mut self) -> i64;
    fn monotonic_elapsed(&mut self) -> Duration;
    fn env(&mut self, key: &str) -> Option<String>;
    fn args(&mut self) -> Vec<String>;
}

#[cfg(not(target_arch = "wasm32"))]
impl<H: Host> SysOsSource for Vm<H> {
    fn now_ms(&mut self) -> i64 {
        self.host().now_ms()
    }

    fn monotonic_elapsed(&mut self) -> Duration {
        self.host().monotonic_elapsed()
    }

    fn env(&mut self, key: &str) -> Option<String> {
        self.host().env(key)
    }

    fn args(&mut self) -> Vec<String> {
        self.host().args()
    }
}

/// Host-free defaults for the OS builtins used by the WBC runtime.
#[cfg(not(target_arch = "wasm32"))]
struct DefaultSysOs {
    args: Option<Vec<String>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl SysOsSource for DefaultSysOs {
    fn now_ms(&mut self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    fn monotonic_elapsed(&mut self) -> Duration {
        static BASE: OnceLock<Instant> = OnceLock::new();
        BASE.get_or_init(Instant::now).elapsed()
    }

    fn env(&mut self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }

    fn args(&mut self) -> Vec<String> {
        self.args
            .clone()
            .unwrap_or_else(|| std::env::args().skip(1).collect())
    }
}

/// Shared, non-generic implementation of the host-free `Sys.Os*` subset.
/// Returns `None` when `op` is not part of this subset so native dispatch can
/// continue to its filesystem/server arms.
#[cfg(not(target_arch = "wasm32"))]
fn sys_os_call_dispatch<O: SysOsSource + ?Sized>(
    os: &mut O,
    op: &str,
    args: &[Value],
    module: usize,
    span: Span,
) -> Option<Result<Value, SysErr>> {
    if !matches!(
        op,
        "Sys.OsNowMs"
            | "Sys.OsMonotonicMs"
            | "Sys.OsEnv"
            | "Sys.OsEnvAll"
            | "Sys.OsArgs"
            | "Sys.OsCwd"
            | "Sys.OsLocale"
            | "Sys.OsPlatform"
    ) {
        return None;
    }
    let arg_str = |i: usize| -> R<String> {
        as_str(&arg(args, i, module, span)?, module, span)
    };
    let result: Result<Value, SysErr> = (|| -> Result<Value, SysErr> {
        match op {
            "Sys.OsNowMs" => Ok(sys_ok(JsonValue::from(os.now_ms()))),
            "Sys.OsMonotonicMs" => Ok(sys_ok(JsonValue::from(
                os.monotonic_elapsed().as_millis() as i64,
            ))),
            "Sys.OsEnv" => {
                let name = arg_str(0)?;
                Ok(sys_ok(JsonValue::String(os.env(&name).unwrap_or_default())))
            }
            "Sys.OsEnvAll" => {
                let mut pairs = Vec::new();
                for (k, v) in std::env::vars() {
                    // Windows command processors pass drive directories as
                    // =C:=... pseudo-variables. These are not user env keys.
                    if k.is_empty() || k.contains('=') {
                        continue;
                    }
                    pairs.push(JsonValue::Array(vec![
                        JsonValue::String(k),
                        JsonValue::String(v),
                    ]));
                }
                Ok(sys_ok(JsonValue::Array(pairs)))
            }
            "Sys.OsArgs" => {
                let args: Vec<JsonValue> = os
                    .args()
                    .into_iter()
                    .map(JsonValue::String)
                    .collect();
                Ok(sys_ok(JsonValue::Array(args)))
            }
            "Sys.OsCwd" => {
                let cwd = std::env::current_dir()
                    .map(|p| canonical_root(&p).to_string_lossy().to_string())
                    .unwrap_or_default();
                Ok(sys_ok(JsonValue::String(cwd)))
            }
            "Sys.OsLocale" => {
                let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
                    .iter()
                    .find_map(|k| std::env::var(k).ok())
                    .unwrap_or_else(|| "C".to_string());
                Ok(sys_ok(JsonValue::String(locale)))
            }
            "Sys.OsPlatform" => Ok(sys_ok(JsonValue::String(
                std::env::consts::OS.to_string(),
            ))),
            _ => unreachable!("checked OS op subset"),
        }
    })();
    Some(result)
}

/// Host-free entry for the WBC runtime to reuse the canonical `Sys.Os*`
/// subset (wall/monotonic clocks, cwd, platform, args, env, locale).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sys_os_call_values(op: &str, args: &[Value]) -> R<Value> {
    sys_os_call_values_with_args(op, args, None)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sys_os_call_values_with_args(
    op: &str,
    args: &[Value],
    host_args: Option<&[String]>,
) -> R<Value> {
    let mut os = DefaultSysOs {
        args: host_args.map(|values| values.to_vec()),
    };
    match sys_os_call_dispatch(&mut os, op, args, 0, Span::default()) {
        Some(Ok(value)) => Ok(value),
        Some(Err(e)) => Ok(sys_err_value(e.kind, e.message, e.path)),
        None => Ok(sys_err_value(
            "IoError",
            format!("unknown sys primitive `{op}`"),
            String::new(),
        )),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn sys_call_native<H: Host>(
    vm: &mut Vm<H>,
    op: &str,
    args: &[Value],
    module: usize,
    span: Span,
) -> R<Value> {
    // Hosts for game engines/Web may bridge sandboxed fs/io operations to an
    // engine VFS. Intercept before taking the process-wide Sys lock.
    if op.starts_with("Sys.Fs") {
        if let Some(result) = vm.host().sys_fs_bridge(op, args) {
            return match result {
                Ok(value) => Ok(value),
                Err(message) => Err(err(module, span, message)),
            };
        }
    }
    // OS queries may invoke host callbacks (clocks, args, env); dispatch them
    // before taking the process-wide Sys lock, through the same shared table
    // used by the host-free WBC entry.
    if let Some(result) = sys_os_call_dispatch(vm, op, args, module, span) {
        return Ok(match result {
            Ok(value) => value,
            Err(e) => sys_err_value(e.kind, e.message, e.path),
        });
    }
    let grants = vm.fs_grants.clone();
    let mut stdio = |err: bool, text: &str| {
        if err {
            vm.host().eprint(text);
        } else {
            vm.host().print(text);
        }
    };
    sys_call_native_values(op, args, &grants.0, &mut stdio, module, span)
}

/// Host-free entry for the WBC runtime to reuse the canonical native `Sys.*`
/// table (filesystem, capabilities, server, cluster, cwd/exit/stdio). The
/// caller owns the capability mask; OS clock/args/env queries remain on the
/// separate `sys_os_call_values` entry.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sys_native_call_values(
    op: &str,
    args: &[Value],
    grants: &std::sync::atomic::AtomicU8,
) -> R<Value> {
    if op == "Sys.Exec" {
        return sys_exec(args, 0, Span::default());
    }
    if let Some(result) = sys_os_call_dispatch(&mut DefaultSysOs { args: None }, op, args, 0, Span::default()) {
        return Ok(match result {
            Ok(value) => value,
            Err(e) => sys_err_value(e.kind, e.message, e.path),
        });
    }
    let mut stdio = |err: bool, text: &str| {
        use std::io::Write as _;
        if err {
            let _ = std::io::stderr().write_all(text.as_bytes());
            let _ = std::io::stderr().flush();
        } else {
            let _ = std::io::stdout().write_all(text.as_bytes());
            let _ = std::io::stdout().flush();
        }
    };
    sys_call_native_values(op, args, grants, &mut stdio, 0, Span::default())
}

/// Typed WBC host-call entry: same native table as [`sys_native_call_values`],
/// but OS queries receive the host process arguments explicitly.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sys_host_call_values(
    op: &str,
    args: &[Value],
    grants: &std::sync::atomic::AtomicU8,
    host_args: Option<&[String]>,
) -> R<Value> {
    if op == "Sys.Exec" {
        return sys_exec(args, 0, Span::default());
    }
    if op.starts_with("Sys.Os") {
        let mut os = DefaultSysOs {
            args: host_args.map(|values| values.to_vec()),
        };
        if let Some(result) = sys_os_call_dispatch(&mut os, op, args, 0, Span::default()) {
            return Ok(match result {
                Ok(value) => value,
                Err(e) => sys_err_value(e.kind, e.message, e.path),
            });
        }
    }
    let mut stdio = |err: bool, text: &str| {
        use std::io::Write as _;
        if err {
            let _ = std::io::stderr().write_all(text.as_bytes());
            let _ = std::io::stderr().flush();
        } else {
            let _ = std::io::stdout().write_all(text.as_bytes());
            let _ = std::io::stdout().flush();
        }
    };
    sys_call_native_values(op, args, grants, &mut stdio, 0, Span::default())
}

#[cfg(not(target_arch = "wasm32"))]
fn sys_call_native_values(
    op: &str,
    args: &[Value],
    grants_atomic: &std::sync::atomic::AtomicU8,
    stdio: &mut dyn FnMut(bool, &str),
    module: usize,
    span: Span,
) -> R<Value> {
    let mut state = sys_state().lock().unwrap();
    let grants = grants_atomic.load(Ordering::Relaxed);
    let arg_str = |i: usize| -> R<String> {
        as_str(&arg(args, i, module, span)?, module, span)
    };
    let result: Result<Value, SysErr> = (|| -> Result<Value, SysErr> {
        match op {
            // ---- path helpers -------------------------------------------------
            "Sys.FsNormalize" => {
                let input = arg_str(0)?;
                let resolved = resolve(&state, &input, true)?;
                Ok(sys_ok(JsonValue::String(resolved.to_string_lossy().to_string())))
            }
            "Sys.FsJoin" => {
                let a = arg_str(0)?;
                let b = arg_str(1)?;
                #[cfg(windows)]
                {
                    check_local_part(&a)?;
                    check_local_part(&b)?;
                }
                let joined = lexical_normalize(&Path::new(&state.root).join(a).join(b));
                Ok(sys_ok(JsonValue::String(joined.to_string_lossy().to_string())))
            }
            "Sys.FsIsAbsolute" => {
                let input = arg_str(0)?;
                Ok(sys_ok(JsonValue::Bool(Path::new(&input).is_absolute())))
            }
            "Sys.FsRoot" => Ok(sys_ok(JsonValue::String(
                state.root.to_string_lossy().to_string(),
            ))),
            "Sys.FsSetRoot" => {
                let input = arg_str(0)?;
                let p = fs::canonicalize(&input).map_err(|e| map_io_err(&e, &input))?;
                if !p.exists() {
                    return Err(SysErr {
                        kind: "NotFound",
                        message: "sandbox root does not exist".to_string(),
                        path: input,
                    });
                }
                state.root = clean_extended(&p);
                Ok(sys_ok(JsonValue::String(state.root.to_string_lossy().to_string())))
            }

            // ---- read / write -------------------------------------------------
            "Sys.FsReadText" => {
                let input = arg_str(0)?;
                require_cap(grants, Cap::Read, &input)?;
                let path = resolve(&state, &input, true)?;
                let text = fs::read_to_string(&path).map_err(|e| map_io_err(&e, &input))?;
                Ok(sys_ok(JsonValue::String(text)))
            }
            "Sys.FsReadBytes" => {
                let input = arg_str(0)?;
                require_cap(grants, Cap::Read, &input)?;
                let path = resolve(&state, &input, true)?;
                let bytes = fs::read(&path).map_err(|e| map_io_err(&e, &input))?;
                Ok(sys_ok(JsonValue::String(hex::encode(bytes))))
            }
            "Sys.FsReadHexLimited" => {
                let input = arg_str(0)?;
                require_cap(grants, Cap::Read, &input)?;
                let max = as_i64(&arg(args, 1, module, span)?, module, span)?;
                let limit = limited_file_read::Limit::checked(max, &input)?;
                if input.as_bytes().contains(&0) {
                    return Err(SysErr {
                        kind: "InvalidPath", message: "bounded file path contains NUL".into(), path: String::new(),
                    });
                }
                require_cap(grants, Cap::Traverse, &input)?;
                let path = resolve(&state, &input, true)?;
                let mut file = limited_file_read::open(&state.root, &path, &input)?;
                let hex = limited_file_read::read_hex(&mut file, limit, &input)?;
                Ok(sys_ok(JsonValue::String(hex)))
            }
            "Sys.FsWriteText" => {
                let input = arg_str(0)?;
                let text = arg_str(1)?;
                require_cap(grants, Cap::Write, &input)?;
                let path = resolve(&state, &input, true)?;
                fs::write(&path, text).map_err(|e| map_io_err(&e, &input))?;
                Ok(sys_ok(JsonValue::Null))
            }
            "Sys.FsWriteBytes" => {
                let input = arg_str(0)?;
                let hex = arg_str(1)?;
                require_cap(grants, Cap::Write, &input)?;
                let bytes = hex::decode(hex.trim()).map_err(|e| SysErr {
                    kind: "InvalidPath",
                    message: format!("invalid hex payload: {e}"),
                    path: input.clone(),
                })?;
                let path = resolve(&state, &input, true)?;
                fs::write(&path, bytes).map_err(|e| map_io_err(&e, &input))?;
                Ok(sys_ok(JsonValue::Null))
            }
            "Sys.FsReadByteBuf" => {
                let input = arg_str(0)?;
                require_cap(grants, Cap::Read, &input)?;
                let path = resolve(&state, &input, true)?;
                let bytes = fs::read(&path).map_err(|e| map_io_err(&e, &input))?;
                Ok(Value::bytes(bytes))
            }
            "Sys.FsWriteByteBuf" => {
                let input = arg_str(0)?;
                let data = match args.get(1) {
                    Some(Value::Bytes(b)) => b.borrow().to_vec(),
                    Some(Value::MemView(m)) => {
                        m.data.borrow()[m.offset..m.offset + m.len].to_vec()
                    }
                    _ => {
                        return Err(SysErr {
                            kind: "InvalidPath",
                            message: "expected a `byte[]` payload".to_string(),
                            path: input.clone(),
                        })
                    }
                };
                require_cap(grants, Cap::Write, &input)?;
                let path = resolve(&state, &input, true)?;
                fs::write(&path, &data).map_err(|e| map_io_err(&e, &input))?;
                Ok(sys_ok(JsonValue::Null))
            }
            "Sys.FsAppendText" => {
                let input = arg_str(0)?;
                let text = arg_str(1)?;
                require_cap(grants, Cap::Write, &input)?;
                let path = resolve(&state, &input, true)?;
                let mut file = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .map_err(|e| map_io_err(&e, &input))?;
                file.write_all(text.as_bytes()).map_err(|e| map_io_err(&e, &input))?;
                Ok(sys_ok(JsonValue::Null))
            }
            "Sys.FsWriteTextAtomic" => {
                let input = arg_str(0)?;
                let text = arg_str(1)?;
                require_cap(grants, Cap::Write, &input)?;
                let path = resolve(&state, &input, true)?;
                commit_atomic_file(&mut state, &input, &path, text.as_bytes())?;
                Ok(sys_ok(JsonValue::Null))
            }
            "Sys.FsWriteByteBufAtomic" => {
                let input = arg_str(0)?;
                require_cap(grants, Cap::Write, &input)?;
                if input.as_bytes().contains(&0) {
                    return Err(SysErr {
                        kind: "InvalidPath", message: "atomic destination contains NUL".into(), path: String::new(),
                    });
                }
                let path = resolve(&state, &input, true)?;
                let Some(Value::Bytes(data)) = args.get(1) else {
                    return Err(SysErr {
                        kind: "InvalidPath", message: "expected an owned byte[] payload".into(), path: input,
                    });
                };
                // The exact Bytes owner stays borrowed only for this synchronous file call.
                // No VM/host callback can mutate or retain this slice.
                let data = data.try_borrow().map_err(|_| SysErr {
                    kind: "IoError", message: "atomic byte payload is already mutably borrowed".into(), path: input.clone(),
                })?;
                commit_atomic_file(&mut state, &input, &path, data.as_slice())?;
                Ok(sys_ok(JsonValue::Null))
            }

            // ---- streaming ----------------------------------------------------
            "Sys.FsOpenReader" => {
                let input = arg_str(0)?;
                require_cap(grants, Cap::Read, &input)?;
                let path = resolve(&state, &input, true)?;
                let file = File::open(&path).map_err(|e| map_io_err(&e, &input))?;
                let id = state.next_id;
                state.next_id += 1;
                state.streams.insert(id, StreamSlot::Reader(file));
                Ok(sys_ok(JsonValue::from(id)))
            }
            "Sys.FsOpenWriter" => {
                let input = arg_str(0)?;
                require_cap(grants, Cap::Write, &input)?;
                let path = resolve(&state, &input, true)?;
                let file = File::create(&path).map_err(|e| map_io_err(&e, &input))?;
                let id = state.next_id;
                state.next_id += 1;
                state.streams.insert(id, StreamSlot::Writer(file));
                Ok(sys_ok(JsonValue::from(id)))
            }
            "Sys.FsOpenAppend" => {
                let input = arg_str(0)?;
                require_cap(grants, Cap::Write, &input)?;
                let path = resolve(&state, &input, true)?;
                let file = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .map_err(|e| map_io_err(&e, &input))?;
                let id = state.next_id;
                state.next_id += 1;
                state.streams.insert(id, StreamSlot::Append(file));
                Ok(sys_ok(JsonValue::from(id)))
            }
            "Sys.FsReadChunk" => {
                let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let max = as_i64(&arg(args, 1, module, span)?, module, span)?;
                let slot = state.streams.get_mut(&handle).ok_or_else(|| SysErr {
                    kind: "InvalidPath",
                    message: "unknown reader/writer handle".to_string(),
                    path: String::new(),
                })?;
                let StreamSlot::Reader(file) = slot else {
                    return Err(SysErr {
                        kind: "InvalidPath",
                        message: "handle is not a reader".to_string(),
                        path: String::new(),
                    });
                };
                let mut buf = vec![0u8; (max.max(1) as usize).min(1 << 20)];
                let n = file.read(&mut buf).map_err(|e| SysErr {
                    kind: "IoError",
                    message: e.to_string(),
                    path: String::new(),
                })?;
                let eof = n == 0;
                buf.truncate(n);
                Ok(sys_ok(json_obj(vec![
                    ("data", JsonValue::String(String::from_utf8_lossy(&buf).to_string())),
                    ("eof", JsonValue::Bool(eof)),
                ])))
            }
            "Sys.FsWriteChunk" => {
                let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let data = arg_str(1)?;
                let slot = state.streams.get_mut(&handle).ok_or_else(|| SysErr {
                    kind: "InvalidPath",
                    message: "unknown reader/writer handle".to_string(),
                    path: String::new(),
                })?;
                match slot {
                    StreamSlot::Writer(file) | StreamSlot::Append(file) => {
                        file.write_all(data.as_bytes()).map_err(|e| SysErr {
                            kind: "IoError",
                            message: e.to_string(),
                            path: String::new(),
                        })?;
                        Ok(sys_ok(JsonValue::from(data.len() as i64)))
                    }
                    StreamSlot::Reader(_) => Err(SysErr {
                        kind: "InvalidPath",
                        message: "handle is not a writer".to_string(),
                        path: String::new(),
                    }),
                }
            }
            "Sys.FsClose" => {
                let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                state.streams.remove(&handle);
                Ok(sys_ok(JsonValue::Null))
            }
            "Sys.FsSeek" => {
                let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                let offset = as_i64(&arg(args, 1, module, span)?, module, span)?;
                let whence = as_i64(&arg(args, 2, module, span)?, module, span)?;
                let slot = state.streams.get_mut(&handle).ok_or_else(|| SysErr {
                    kind: "InvalidPath",
                    message: "unknown reader/writer handle".to_string(),
                    path: String::new(),
                })?;
                let seek_from = match whence {
                    0 => SeekFrom::Start(offset as u64),
                    1 => SeekFrom::Current(offset),
                    2 => SeekFrom::End(offset),
                    other => {
                        return Err(SysErr {
                            kind: "InvalidPath",
                            message: format!("unknown seek whence `{other}` (0=set, 1=cur, 2=end)"),
                            path: String::new(),
                        })
                    }
                };
                let file = match slot {
                    StreamSlot::Reader(f) => f,
                    StreamSlot::Writer(f) => f,
                    StreamSlot::Append(f) => f,
                };
                let pos = file
                    .seek(seek_from)
                    .map_err(|e| SysErr {
                        kind: "IoError",
                        message: e.to_string(),
                        path: String::new(),
                    })?;
                Ok(sys_ok(JsonValue::from(pos as i64)))
            }

            // ---- metadata -----------------------------------------------------
            "Sys.FsStat" => {
                let input = arg_str(0)?;
                let follow = as_bool(&arg(args, 1, module, span)?, module, span)?;
                require_cap(grants, Cap::Read, &input)?;
                let path = resolve(&state, &input, follow)?;
                Ok(sys_ok(stat_value(&path, follow)?))
            }
            "Sys.FsExists" => {
                let input = arg_str(0)?;
                require_cap(grants, Cap::Read, &input)?;
                let path = resolve(&state, &input, true);
                Ok(sys_ok(JsonValue::Bool(path.map(|p| p.exists()).unwrap_or(false))))
            }

            // ---- directories --------------------------------------------------
            "Sys.FsMkdir" => {
                let input = arg_str(0)?;
                require_cap(grants, Cap::Write, &input)?;
                let path = resolve(&state, &input, true)?;
                fs::create_dir(&path).map_err(|e| map_io_err(&e, &input))?;
                Ok(sys_ok(JsonValue::Null))
            }
            "Sys.FsMkdirAll" => {
                let input = arg_str(0)?;
                require_cap(grants, Cap::Write, &input)?;
                let path = resolve(&state, &input, true)?;
                fs::create_dir_all(&path).map_err(|e| map_io_err(&e, &input))?;
                Ok(sys_ok(JsonValue::Null))
            }
            "Sys.FsRemove" | "Sys.FsRemoveAll" => {
                let input = arg_str(0)?;
                require_cap(grants, Cap::Delete, &input)?;
                let path = resolve(&state, &input, false)?;
                // resolve has checked containment; the reverse prefix test
                // catches the root itself, including aliases such as "a/..".
                if path_starts_with(&canonical_root(&state.root), &path) {
                    return Err(SysErr {
                        kind: "SandboxViolation",
                        message: "cannot remove the sandbox root".to_string(),
                        path: input,
                    });
                }
                remove_entry(&path, op == "Sys.FsRemoveAll").map_err(|e| map_io_err(&e, &input))?;
                Ok(sys_ok(JsonValue::Null))
            }
            "Sys.FsRename" => {
                let from = arg_str(0)?;
                let to = arg_str(1)?;
                require_cap(grants, Cap::Write, &from)?;
                require_cap(grants, Cap::Write, &to)?;
                let from_path = resolve(&state, &from, false)?;
                let to_path = resolve(&state, &to, true)?;
                fs::rename(&from_path, &to_path).map_err(|e| map_io_err(&e, &from))?;
                Ok(sys_ok(JsonValue::Null))
            }
            "Sys.FsCopy" => {
                let from = arg_str(0)?;
                let to = arg_str(1)?;
                require_cap(grants, Cap::Read, &from)?;
                require_cap(grants, Cap::Write, &to)?;
                let from_path = resolve(&state, &from, true)?;
                let to_path = resolve(&state, &to, true)?;
                fs::copy(&from_path, &to_path).map_err(|e| map_io_err(&e, &from))?;
                Ok(sys_ok(JsonValue::Null))
            }
            "Sys.FsWalk" => {
                let input = arg_str(0)?;
                require_cap(grants, Cap::Traverse, &input)?;
                let dir = resolve(&state, &input, true)?;
                Ok(sys_ok(JsonValue::Array(sys_walk(&dir)?)))
            }
            "Sys.FsTempDir" => {
                let prefix = arg_str(0)?;
                require_cap(grants, Cap::Write, "")?;
                if prefix.contains(['/', '\\', '\0']) {
                    return Err(SysErr { kind: "InvalidPath", message: "invalid temp prefix".into(), path: prefix });
                }
                let base = resolve(&state, ".wang-tmp", true)?;
                fs::create_dir_all(&base).map_err(|e| map_io_err(&e, ""))?;
                let stamp = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                let dir = base.join(format!("{prefix}-{stamp}-{}", state.next_id));
                state.next_id += 1;
                fs::create_dir(&dir).map_err(|e| map_io_err(&e, ""))?;
                Ok(sys_ok(JsonValue::String(dir.to_string_lossy().to_string())))
            }
            "Sys.FsCreateTemp" => {
                let prefix = arg_str(0)?;
                require_cap(grants, Cap::Write, "")?;
                if prefix.contains(['/', '\\', '\0']) {
                    return Err(SysErr { kind: "InvalidPath", message: "invalid temp prefix".into(), path: prefix });
                }
                let base = resolve(&state, ".wang-tmp", true)?;
                fs::create_dir_all(&base).map_err(|e| map_io_err(&e, ""))?;
                let stamp = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                let file = base.join(format!("{prefix}-{stamp}-{}", state.next_id));
                state.next_id += 1;
                File::create_new(&file).map_err(|e| map_io_err(&e, ""))?;
                Ok(sys_ok(JsonValue::String(file.to_string_lossy().to_string())))
            }
            "Sys.FsSymlink" => {
                let target = arg_str(0)?;
                let link = arg_str(1)?;
                require_cap(grants, Cap::Write, &link)?;
                let link_path = resolve(&state, &link, false)?;
                #[cfg(unix)]
                {
                    std::os::unix::fs::symlink(&target, &link_path)
                        .map_err(|e| map_io_err(&e, &link))?;
                }
                #[cfg(windows)]
                {
                    check_local_part(&target)?;
                    let relative_to = link_path.parent().unwrap_or(&state.root);
                    let actual = relative_to.join(&target);
                    let target_is_dir = resolve(&state, &actual.to_string_lossy(), true)?.is_dir();
                    if target_is_dir {
                        std::os::windows::fs::symlink_dir(&target, &link_path)
                    } else {
                        std::os::windows::fs::symlink_file(&target, &link_path)
                    }
                    .map_err(|e| map_io_err(&e, &link))?;
                }
                // Some Windows compatibility layers report success from
                // CreateSymbolicLink without creating the reparse point; never
                // claim success unless the link is observable via lstat.
                fs::symlink_metadata(&link_path).map_err(|e| map_io_err(&e, &link))?;
                Ok(sys_ok(JsonValue::Null))
            }

            // ---- locks --------------------------------------------------------
            "Sys.FsLockExclusive" => {
                let input = arg_str(0)?;
                require_cap(grants, Cap::Write, &input)?;
                let path = resolve(&state, &input, true)?;
                #[cfg(windows)]
                let file = windows_file_lock::acquire(&path, &input)?;
                #[cfg(all(not(windows), not(unix)))]
                let file = {
                    if state.locks.values().any(|slot| slot.path == input) {
                        return Err(SysErr {
                            kind: "AlreadyExists",
                            message: format!("`{input}` is already locked"),
                            path: input.clone(),
                        });
                    }
                    File::create(&path).map_err(|e| map_io_err(&e, &input))?
                };
                #[cfg(all(not(windows), unix))]
                let file = {
                    if state.locks.values().any(|slot| slot.path == input) {
                        return Err(SysErr {
                            kind: "AlreadyExists",
                            message: format!("`{input}` is already locked"),
                            path: input.clone(),
                        });
                    }
                    let file = std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .create(true)
                        .open(&path)
                        .map_err(|e| map_io_err(&e, &input))?;
                    match try_unix_file_lock(&file) {
                        Ok(()) => file,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                || matches!(error.raw_os_error(), Some(11 | 35)) =>
                        {
                            return Err(SysErr {
                                kind: "AlreadyExists",
                                message: format!("`{input}` is already locked"),
                                path: input.clone(),
                            });
                        }
                        Err(error) => return Err(map_io_err(&error, &input)),
                    }
                };
                let id = state.next_id;
                state.next_id += 1;
                state.locks.insert(
                    id,
                    LockSlot {
                        #[cfg(not(windows))]
                        path: input,
                        _file: file,
                    },
                );
                Ok(sys_ok(JsonValue::from(id)))
            }
            "Sys.FsUnlock" => {
                let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                state.locks.remove(&handle);
                Ok(sys_ok(JsonValue::Null))
            }

            // ---- capabilities -------------------------------------------------
            "Sys.FsGrant" | "Sys.FsRevoke" => {
                let mask = match arg_str(0)?.as_str() {
                    "read" => Cap::Read as u8,
                    "write" => Cap::Write as u8,
                    "delete" => Cap::Delete as u8,
                    "traverse" => Cap::Traverse as u8,
                    "all" => Cap::Read as u8 | Cap::Write as u8 | Cap::Delete as u8 | Cap::Traverse as u8,
                    other => {
                        return Err(SysErr {
                            kind: "InvalidPath",
                            message: format!("unknown capability `{other}`"),
                            path: String::new(),
                        })
                    }
                };
                if op == "Sys.FsGrant" {
                    grants_atomic.fetch_or(mask, Ordering::Relaxed);
                } else {
                    grants_atomic.fetch_and(!mask, Ordering::Relaxed);
                }
                Ok(sys_ok(JsonValue::Null))
            }
            "Sys.FsCaps" => {
                let mut caps = Vec::new();
                if grants & Cap::Read as u8 != 0 {
                    caps.push(JsonValue::String("read".to_string()));
                }
                if grants & Cap::Write as u8 != 0 {
                    caps.push(JsonValue::String("write".to_string()));
                }
                if grants & Cap::Delete as u8 != 0 {
                    caps.push(JsonValue::String("delete".to_string()));
                }
                if grants & Cap::Traverse as u8 != 0 {
                    caps.push(JsonValue::String("traverse".to_string()));
                }
                Ok(sys_ok(JsonValue::Array(caps)))
            }

            // ---- os -----------------------------------------------------------
            "Sys.OsSetCwd" => {
                let input = arg_str(0)?;
                let path = resolve(&state, &input, true)?;
                std::env::set_current_dir(&path).map_err(|e| map_io_err(&e, &input))?;
                Ok(sys_ok(JsonValue::Null))
            }
            "Sys.OsExit" => {
                let code = as_i64(&arg(&args, 0, module, span)?, module, span)?;
                std::process::exit(code as i32);
            }
            "Sys.OsStdioWrite" => {
                let stream = arg_str(0)?;
                let text = arg_str(1)?;
                stdio(stream == "stderr", &text);
                Ok(sys_ok(JsonValue::Null))
            }

            // ---- threaded server (server domain) ---------------------------
            "Sys.ServerBind" => {
                let addr = arg_str(0)?;
                let mut reg = server_registry().lock().unwrap();
                let id = reg.bind(&addr).map_err(|e| SysErr {
                    kind: "IoError",
                    message: e,
                    path: String::new(),
                })?;
                Ok(Value::Int(id))
            }
            "Sys.ServerStart" => {
                let handle = sys_i64(&arg(args, 0, module, span)?)?;
                let mode = arg_str(1)?;
                let mut reg = server_registry().lock().unwrap();
                reg.start(handle, &mode)
                    .map_err(|e| SysErr { kind: "IoError", message: e, path: String::new() })?;
                Ok(Value::Void)
            }
            "Sys.ServerShutdown" => {
                let handle = sys_i64(&arg(args, 0, module, span)?)?;
                let drain = sys_i64(&arg(args, 1, module, span)?)?;
                let mut reg = server_registry().lock().unwrap();
                let elapsed = reg.shutdown(handle, drain).map_err(|e| SysErr {
                    kind: "IoError",
                    message: e,
                    path: String::new(),
                })?;
                Ok(Value::Int(elapsed))
            }
            "Sys.ServerCount" => {
                let handle = sys_i64(&arg(args, 0, module, span)?)?;
                let reg = server_registry().lock().unwrap();
                let n = reg
                    .count(handle)
                    .map_err(|e| SysErr { kind: "IoError", message: e, path: String::new() })?;
                Ok(Value::Int(n))
            }
            "Sys.ServerAddr" => {
                let handle = sys_i64(&arg(args, 0, module, span)?)?;
                let reg = server_registry().lock().unwrap();
                let a = reg.addr(handle).map_err(|e| SysErr {
                    kind: "IoError",
                    message: e,
                    path: String::new(),
                })?;
                Ok(Value::str(a))
            }
            "Sys.ServerFailures" => {
                let handle = sys_i64(&arg(args, 0, module, span)?)?;
                let reg = server_registry().lock().unwrap();
                let n = reg.failures(handle).map_err(|e| SysErr {
                    kind: "IoError",
                    message: e,
                    path: String::new(),
                })?;
                Ok(Value::Int(n))
            }
            "Sys.ServerFrame" => {
                let buf = &arg(args, 0, module, span)?;
                let (data, off, len) = bytes_window(buf).ok_or_else(|| SysErr {
                    kind: "TypeError",
                    message: "expected a byte[]/memview payload".to_string(),
                    path: String::new(),
                })?;
                let slice = data.borrow()[off..off + len].to_vec();
                Ok(Value::bytes(crate::server::frame_encode(&slice)))
            }
            "Sys.ServerFrameLen" => {
                let buf = &arg(args, 0, module, span)?;
                let (data, off, len) = bytes_window(buf).ok_or_else(|| SysErr {
                    kind: "TypeError",
                    message: "expected a byte[]/memview header".to_string(),
                    path: String::new(),
                })?;
                let slice = data.borrow()[off..off + len].to_vec();
                Ok(Value::Int(crate::server::frame_len(&slice)))
            }
            "Sys.ServerPackI64" => {
                let a = sys_i64(&arg(args, 0, module, span)?)?;
                let b = sys_i64(&arg(args, 1, module, span)?)?;
                Ok(Value::bytes(crate::server::pack_i64_pair(a, b)))
            }
            "Sys.ServerUnpackI64" => {
                let buf = &arg(args, 0, module, span)?;
                let (data, off, len) = bytes_window(buf).ok_or_else(|| SysErr {
                    kind: "TypeError",
                    message: "expected a byte[]/memview reply".to_string(),
                    path: String::new(),
                })?;
                let slice = data.borrow()[off..off + len].to_vec();
                Ok(Value::Int(crate::server::unpack_i64(&slice)))
            }
            "Sys.ClusterDiscover" | "Sys.ClusterHeartbeat" | "Sys.ClusterMembership" => {
                Err(SysErr {
                    kind: "Planned",
                    message: format!("`{op}` is [planned]: cluster discovery/heartbeat/membership are not implemented"),
                    path: String::new(),
                })
            }

            other => Err(SysErr {
                kind: "IoError",
                message: format!("unknown sys primitive `{other}`"),
                path: String::new(),
            }),
        }
    })();
    match result {
        Ok(value) => Ok(value),
        Err(e) => Ok(sys_err_value(e.kind, e.message, e.path)),
    }
}

/// Files written by Wang code running inside WebAssembly live in this
/// in-memory store. The browser sandbox has no real filesystem; the host can
/// pull generated artifacts out through `wasm_fs_len` / `wasm_fs_take`.
#[cfg(target_arch = "wasm32")]
thread_local! {
    static WASM_FS: RefCell<HashMap<String, Vec<u8>>> = RefCell::new(HashMap::new());
}

#[cfg(target_arch = "wasm32")]
pub fn wasm_fs_len(path: &str) -> usize {
    WASM_FS.with(|fs| fs.borrow().get(path).map_or(0, Vec::len))
}

#[cfg(target_arch = "wasm32")]
pub fn wasm_fs_take(path: &str) -> Option<Vec<u8>> {
    WASM_FS.with(|fs| fs.borrow_mut().remove(path))
}

#[cfg(target_arch = "wasm32")]
fn sys_call_wasm<H: Host>(
    _vm: &mut Vm<H>,
    op: &str,
    args: &[Value],
    module: usize,
    span: Span,
) -> R<Value> {
    let arg_str = |i: usize| -> R<String> { as_str(&arg(args, i, module, span)?, module, span) };
    match op {
        "Sys.FsMkdir" | "Sys.FsMkdirAll" => Ok(sys_ok(JsonValue::Null)),
        "Sys.FsExists" => {
            let path = arg_str(0)?;
            let exists = WASM_FS.with(|fs| fs.borrow().contains_key(&path));
            Ok(sys_ok(JsonValue::Bool(exists)))
        }
        "Sys.FsWriteBytes" => {
            let path = arg_str(0)?;
            let hex = arg_str(1)?;
            let bytes = hex::decode(hex.trim())
                .map_err(|e| err(module, span, format!("invalid hex payload: {e}")))?;
            WASM_FS.with(|fs| {
                fs.borrow_mut().insert(path, bytes);
            });
            Ok(sys_ok(JsonValue::Null))
        }
        "Sys.FsReadBytes" => {
            let path = arg_str(0)?;
            match WASM_FS.with(|fs| fs.borrow().get(&path).cloned()) {
                Some(bytes) => Ok(sys_ok(JsonValue::String(hex::encode(bytes)))),
                None => Ok(sys_err_value(
                    "NotFound",
                    format!("file not found: {path}"),
                    path,
                )),
            }
        }
        "Sys.FsWriteText" => {
            let path = arg_str(0)?;
            let text = arg_str(1)?;
            WASM_FS.with(|fs| {
                fs.borrow_mut().insert(path, text.into_bytes());
            });
            Ok(sys_ok(JsonValue::Null))
        }
        "Sys.FsReadText" => {
            let path = arg_str(0)?;
            match WASM_FS.with(|fs| fs.borrow().get(&path).cloned()) {
                Some(bytes) => Ok(sys_ok(JsonValue::String(
                    String::from_utf8_lossy(&bytes).into_owned(),
                ))),
                None => Ok(sys_err_value(
                    "NotFound",
                    format!("file not found: {path}"),
                    path,
                )),
            }
        }
        other => Ok(sys_err_value(
            "Unsupported",
            format!("`{other}` is not available in the WebAssembly runtime"),
            String::new(),
        )),
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[cfg(not(target_arch = "wasm32"))]
fn io_handle_id(value: &Value, module: usize, span: Span) -> R<i64> {
    match value {
        Value::Obj(o) => {
            let b = o.borrow();
            b.fields
                .iter()
                .find(|(n, _)| *n == "handle")
                .and_then(|(_, v)| v.as_i64())
                .ok_or_else(|| err(module, span, "expected an `io.Handle`"))
        }
        other => Err(err(
            module,
            span,
            format!("expected an `io.Handle`, found `{}`", other.type_name()),
        )),
    }
}

fn io_read_bytes<H: Host>(
    _vm: &mut Vm<H>,
    args: &[Value],
    module: usize,
    span: Span,
) -> R<Value> {
    io_read_bytes_values(args, module, span)
}

/// Host-free core for `Io.ReadBytes`: used by both the interpreter builtin and
/// the WBC runtime.
pub(crate) fn io_read_bytes_values(
    args: &[Value],
    module: usize,
    span: Span,
) -> R<Value> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let handle = io_handle_id(&arg(args, 0, module, span)?, module, span)?;
        let max = as_i64(&arg(args, 1, module, span)?, module, span)?;
        let mut state = sys_state().lock().unwrap();
        let slot = state
            .streams
            .get_mut(&handle)
            .ok_or_else(|| err(module, span, "unknown reader/writer handle"))?;
        let StreamSlot::Reader(file) = slot else {
            return Err(err(module, span, "handle is not a reader"));
        };
        let mut buf = vec![0u8; (max.max(1) as usize).min(1 << 20)];
        let n = file
            .read(&mut buf)
            .map_err(|e| err(module, span, format!("io.read_bytes: {}", e)))?;
        buf.truncate(n);
        Ok(Value::bytes(buf))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (args, module, span);
        Err(err(module, span, "`io.read_bytes` is not available in the WebAssembly runtime"))
    }
}

fn io_write_bytes<H: Host>(
    _vm: &mut Vm<H>,
    args: &[Value],
    module: usize,
    span: Span,
) -> R<Value> {
    io_write_bytes_values(args, module, span)
}

/// Host-free core for `Io.WriteBytes`: used by both the interpreter builtin
/// and the WBC runtime.
pub(crate) fn io_write_bytes_values(
    args: &[Value],
    module: usize,
    span: Span,
) -> R<Value> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let handle = io_handle_id(&arg(args, 0, module, span)?, module, span)?;
        let data = bytes_of(&arg(args, 1, module, span)?, module, span)?;
        let mut state = sys_state().lock().unwrap();
        let slot = state
            .streams
            .get_mut(&handle)
            .ok_or_else(|| err(module, span, "unknown reader/writer handle"))?;
        match slot {
            StreamSlot::Writer(file) | StreamSlot::Append(file) => {
                file.write_all(&data)
                    .map_err(|e| err(module, span, format!("io.write_bytes: {}", e)))?;
                Ok(Value::Int(data.len() as i64))
            }
            StreamSlot::Reader(_) => Err(err(module, span, "handle is not a writer")),
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (args, module, span);
        Err(err(module, span, "`io.write_bytes` is not available in the WebAssembly runtime"))
    }
}

/// Default stdin line reader for the WBC runtime. Strips trailing `\r`/`\n`
/// and returns an empty string at EOF or on an I/O error, matching the default
/// `Host::read_line` behavior.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn io_read_line_default() -> String {
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => String::new(),
        Ok(_) => line.trim_end_matches(['\r', '\n']).to_string(),
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn io_read_line_default() -> String {
    String::new()
}

#[cfg(not(target_arch = "wasm32"))]
fn fs_call<H: Host>(
    vm: &mut Vm<H>,
    op: &str,
    args: &[Value],
    module: usize,
    span: Span,
) -> R<Value> {
    use std::path::Path;
    let path_arg = || -> R<String> {
        let value = args
            .first()
            .cloned()
            .ok_or_else(|| err(module, span, "missing path argument"))?;
        as_str(&value, module, span)
    };
    let mut resolve = |path: &str, module: usize, span: Span| -> R<String> {
        vm.host().resolve_fs_path(path).map_err(|message| err(module, span, message))
    };
    match op {
        "ReadToString" => {
            let raw = path_arg()?;
            let path = resolve(&raw, module, span)?;
            std::fs::read_to_string(&path)
                .map(Value::str)
                .map_err(|e| err(module, span, format!("fs.read_to_string({}): {}", raw, e))
                    .with_code(crate::trap::IO_UNAVAILABLE))
        }
        "WriteString" => {
            let raw = path_arg()?;
            let path = resolve(&raw, module, span)?;
            let text = as_str(&arg(args, 1, module, span)?, module, span)?;
            std::fs::write(&path, text)
                .map_err(|e| err(module, span, format!("fs.write_string({}): {}", raw, e)))?;
            Ok(Value::Void)
        }
        "Exists" => {
            let raw = path_arg()?;
            let path = resolve(&raw, module, span)?;
            Ok(Value::Bool(Path::new(&path).exists()))
        }
        "Remove" => {
            let raw = path_arg()?;
            let path = resolve(&raw, module, span)?;
            let p = Path::new(&path);
            let result = if p.is_dir() {
                std::fs::remove_dir_all(p)
            } else {
                std::fs::remove_file(p)
            };
            result.map_err(|e| err(module, span, format!("fs.remove({}): {}", raw, e)))?;
            Ok(Value::Void)
        }
        "CreateDirAll" => {
            let raw = path_arg()?;
            let path = resolve(&raw, module, span)?;
            std::fs::create_dir_all(&path)
                .map_err(|e| err(module, span, format!("fs.create_dir_all({}): {}", raw, e)))?;
            Ok(Value::Void)
        }
        "ListDir" => {
            let raw = path_arg()?;
            let path = resolve(&raw, module, span)?;
            let mut entries = Vec::new();
            let read = std::fs::read_dir(&path)
                .map_err(|e| err(module, span, format!("fs.list_dir({}): {}", raw, e)))?;
            for entry in read.flatten() {
                entries.push(entry.file_name().to_string_lossy().to_string());
            }
            entries.sort();
            Ok(Value::array(entries.into_iter().map(Value::str).collect()))
        }
        "Cwd" => Ok(Value::str(
            std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
        )),
        "Canonicalize" => {
            let path = path_arg()?;
            std::fs::canonicalize(&path)
                .map(|p| Value::str(p.display().to_string()))
                .map_err(|e| err(module, span, format!("fs.canonicalize({}): {}", path, e)))
        }
        _ => Err(err(module, span, format!("unknown fs function `{}`", op))),
    }
}

#[cfg(target_arch = "wasm32")]
fn fs_call<H: Host>(
    _vm: &mut Vm<H>,
    op: &str,
    _args: &[Value],
    module: usize,
    span: Span,
) -> R<Value> {
    Err(err(
        module,
        span,
        format!("`fs.{}` is not available in the WebAssembly runtime", op),
    ))
}

#[cfg(any(not(target_arch = "wasm32"), test))]
fn tcp_send_window_range(start: i64, end: i64, size: usize) -> Option<std::ops::Range<usize>> {
    let (start, end) = (usize::try_from(start).ok()?, usize::try_from(end).ok()?);
    let width = end.checked_sub(start)?;
    (end <= size && width <= i32::MAX as usize).then_some(start..end)
}

#[cfg(test)]
#[test]
fn tcp_send_window_range_checks_signed_bounds_and_result_width() {
    assert_eq!(tcp_send_window_range(2, 6, 8), Some(2..6));
    assert_eq!(tcp_send_window_range(8, 8, 8), Some(8..8));
    assert_eq!(tcp_send_window_range(0, 0, 0), Some(0..0));
    assert_eq!(tcp_send_window_range(0, i32::MAX as i64, usize::MAX),
        Some(0..i32::MAX as usize));
    assert_eq!(tcp_send_window_range(0, i32::MAX as i64 + 1, usize::MAX), None);
    assert_eq!(tcp_send_window_range(-1, 1, 8), None);
    assert_eq!(tcp_send_window_range(2, 1, 8), None);
    assert_eq!(tcp_send_window_range(2, 9, 8), None);
    assert_eq!(tcp_send_window_range(9, 9, 8), None);
}

// Only the resolved VM arm can call this adapter, not the name/value builtin API.
pub(crate) fn send_checked_tcp_window<H: Host>(
    vm: &mut Vm<H>, values: &[Value; 4], module: usize, span: Span,
) -> R<Value> {
    vm.admit_builtin("Net.TcpSendWindow", module, span)?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        let [Value::Int(socket), Value::Bytes(owner), Value::Int(start), Value::Int(end)] = values else {
            return Err(err(module, span, "invalid checked TCP send window operands"));
        };
        let data = owner.try_borrow().map_err(|_| err(module, span, "byte owner is still mutably borrowed"))?;
        let range = tcp_send_window_range(*start, *end, data.len())
            .ok_or_else(|| err(module, span, "read window range out of bounds"))?;
        // Retain the actual owner and immutable borrow through the synchronous
        // transport call. No VIEW value or caller control crosses this edge.
        vm.net.tcp_send_bytes(*socket, &data[range])
            .map(|sent| Value::Int(i64::from(sent)))
            .map_err(|message| err(module, span, message))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = values;
        Err(err(module, span, "Net.TcpSendWindow is not available in the WebAssembly runtime"))
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn net_call_registry(
    net: &mut crate::net::NetRegistry,
    name: &str,
    args: &[Value],
    module: usize,
    span: Span,
) -> R<Value> {
    let map_err = |e: String| err(module, span, e);
    match name {
        "Net.TcpListen" => {
            let addr = as_str(&arg(args, 0, module, span)?, module, span)?;
            Ok(Value::Int(net.tcp_listen(&addr).map_err(map_err)?))
        }
        "Net.TcpAccept" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::Int(net.tcp_accept(handle).map_err(map_err)?))
        }
        "Net.TcpConnect" => {
            let addr = as_str(&arg(args, 0, module, span)?, module, span)?;
            Ok(Value::Int(net.tcp_connect(&addr).map_err(map_err)?))
        }
        "Net.TryTcpConnect" => {
            use crate::types::{InlineSum, InlineVariant, SumPayload, SumWidth};
            let addr = as_str(&arg(args, 0, module, span)?, module, span)?;
            // Recoverable: a refused/unreachable endpoint returns Err instead of
            // crossing the panic/trap boundary. The Ok variant carries a bool
            // only because the checked inline Result carrier admits scalar
            // payloads; the connected socket handle is not retained here.
            let layout = InlineSum::Result(SumPayload::Bool, SumPayload::Signed(SumWidth::W32));
            match net.tcp_connect(&addr) {
                Ok(handle) => {
                    // The probe only reports reachability; drop the socket
                    // handle instead of leaking it in the handle registry.
                    let _ = net.close(handle);
                    Ok(Value::sum_value(layout, InlineVariant::Ok, Some(&Value::Bool(true)))
                        .expect("checked Result<bool,int32> Ok layout"))
                }
                Err(_) => Ok(Value::sum_value(layout, InlineVariant::Err, Some(&Value::Int(1)))
                    .expect("checked Result<bool,int32> Err layout")),
            }
        }
        "Net.TryTcpExchange" => {
            use crate::types::{InlineSum, InlineVariant, SumPayload, SumWidth};
            let addr = as_str(&arg(args, 0, module, span)?, module, span)?;
            let payload = as_str(&arg(args, 1, module, span)?, module, span)?;
            // Recoverable round trip: connect, send the payload, receive one
            // reply. Every transport stage returns Err instead of crossing the
            // panic/trap boundary; the error code distinguishes the stage that
            // failed: 1 connect, 2 send, 3 receive.
            let layout = InlineSum::Result(SumPayload::OwnedStr, SumPayload::Signed(SumWidth::W32));
            let fail = |code: i32| {
                Value::sum_value(layout, InlineVariant::Err, Some(&Value::Int(code as i64)))
                    .expect("checked Result<string,int32> Err layout")
            };
            let handle = match net.tcp_connect(&addr) {
                Ok(handle) => handle,
                Err(_) => return Ok(fail(1)),
            };
            if let Err(_) = net.tcp_send(handle, &payload) {
                let _ = net.close(handle);
                return Ok(fail(2));
            }
            let reply = match net.tcp_recv(handle, 65536) {
                Ok(reply) => reply,
                Err(_) => {
                    let _ = net.close(handle);
                    return Ok(fail(3));
                }
            };
            let _ = net.close(handle);
            Ok(Value::sum_value(layout, InlineVariant::Ok, Some(&Value::str(reply)))
                .expect("checked Result<string,int32> Ok layout"))
        }
        "Net.TryTcpSend" => {
            use crate::types::{InlineSum, InlineVariant, SumPayload, SumWidth};
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let data = as_str(&arg(args, 1, module, span)?, module, span)?;
            // Recoverable send on an already-connected stream. A transport
            // failure returns Err(2) instead of crossing the trap boundary.
            let layout = InlineSum::Result(
                SumPayload::Signed(SumWidth::W32),
                SumPayload::Signed(SumWidth::W32),
            );
            match net.tcp_send(handle, &data) {
                Ok(n) => Ok(Value::sum_value(layout, InlineVariant::Ok, Some(&Value::Int(n as i64)))
                    .expect("checked Result<int32,int32> Ok layout")),
                Err(_) => Ok(Value::sum_value(layout, InlineVariant::Err, Some(&Value::Int(2)))
                    .expect("checked Result<int32,int32> Err layout")),
            }
        }
        "Net.TryTcpRecv" => {
            use crate::types::{InlineSum, InlineVariant, SumPayload, SumWidth};
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let max = as_i64(&arg(args, 1, module, span)?, module, span)?;
            // Recoverable receive on an already-connected stream. A transport
            // failure (reset/closed peer) returns Err(3) instead of a trap.
            let layout = InlineSum::Result(SumPayload::OwnedStr, SumPayload::Signed(SumWidth::W32));
            match net.tcp_recv(handle, max as i32) {
                Ok(reply) => Ok(Value::sum_value(layout, InlineVariant::Ok, Some(&Value::str(reply)))
                    .expect("checked Result<string,int32> Ok layout")),
                Err(_) => Ok(Value::sum_value(layout, InlineVariant::Err, Some(&Value::Int(3)))
                    .expect("checked Result<string,int32> Err layout")),
            }
        }
        "Net.TcpSend" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let data = as_str(&arg(args, 1, module, span)?, module, span)?;
            Ok(Value::Int(
                net.tcp_send(handle, &data).map_err(map_err)? as i64
            ))
        }
        "Net.TcpSendHex" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let encoded = as_str(&arg(args, 1, module, span)?, module, span)?;
            let data = hex::decode(encoded.trim())
                .map_err(|e| err(module, span, format!("net.tcp_send_hex: {}", e)))?;
            Ok(Value::Int(
                net.tcp_send_bytes(handle, &data).map_err(map_err)? as i64,
            ))
        }
        "Net.TcpRecv" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let max = as_i64(&arg(args, 1, module, span)?, module, span)?;
            Ok(Value::str(
                net.tcp_recv(handle, max as i32).map_err(map_err)?,
            ))
        }
        "Net.TcpRecvHex" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let max = as_i64(&arg(args, 1, module, span)?, module, span)?;
            let bytes = net.tcp_recv_bytes(handle, max as i32).map_err(map_err)?;
            Ok(Value::str(hex::encode(bytes)))
        }
        "Net.TcpSendBytes" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let buf = &arg(args, 1, module, span)?;
            let (data, off, len) = bytes_window(buf).ok_or_else(|| {
                err(
                    module,
                    span,
                    format!("expected `byte[]` or `memview`, found `{}`", buf.type_name()),
                )
            })?;
            let guard = data.borrow();
            let slice = &guard[off..off + len];
            Ok(Value::Int(
                net.tcp_send_bytes(handle, slice).map_err(map_err)? as i64,
            ))
        }
        "Net.TcpRecvInto" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let buf = &arg(args, 1, module, span)?;
            let off = as_i64(&arg(args, 2, module, span)?, module, span)?;
            let len = as_i64(&arg(args, 3, module, span)?, module, span)?;
            let (data, base, cap) = bytes_window(buf).ok_or_else(|| {
                err(
                    module,
                    span,
                    format!("expected `byte[]` or `memview`, found `{}`", buf.type_name()),
                )
            })?;
            let end = i128::from(off) + i128::from(len);
            if off < 0 || len < 0 || end > cap as i128 {
                return Err(err(
                    module,
                    span,
                    format!(
                        "recv_into range {}..{} out of bounds (buffer length {})",
                        off,
                        end,
                        cap
                    ),
                ));
            }
            let mut guard = data.borrow_mut();
            let start = base + off as usize;
            let dst = &mut guard[start..start + len as usize];
            Ok(Value::Int(
                net.tcp_recv_into(handle, dst).map_err(map_err)? as i64,
            ))
        }
        "Net.UdpBind" => {
            let addr = as_str(&arg(args, 0, module, span)?, module, span)?;
            Ok(Value::Int(net.udp_bind(&addr).map_err(map_err)?))
        }
        "Net.UdpSend" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let addr = as_str(&arg(args, 1, module, span)?, module, span)?;
            let data = as_str(&arg(args, 2, module, span)?, module, span)?;
            Ok(Value::Int(
                net.udp_send(handle, &addr, &data).map_err(map_err)? as i64,
            ))
        }
        "Net.UdpRecv" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let max = as_i64(&arg(args, 1, module, span)?, module, span)?;
            Ok(Value::str(
                net.udp_recv(handle, max as i32).map_err(map_err)?,
            ))
        }
        "Net.UdpSendBytes" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let addr = as_str(&arg(args, 1, module, span)?, module, span)?;
            let buf = &arg(args, 2, module, span)?;
            let (data, off, len) = bytes_window(buf).ok_or_else(|| {
                err(
                    module,
                    span,
                    format!("expected `byte[]` or `memview`, found `{}`", buf.type_name()),
                )
            })?;
            let guard = data.borrow();
            let slice = &guard[off..off + len];
            Ok(Value::Int(
                net.udp_send_slice(handle, &addr, slice).map_err(map_err)? as i64,
            ))
        }
        "Net.UdpRecvInto" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let buf = &arg(args, 1, module, span)?;
            let off = as_i64(&arg(args, 2, module, span)?, module, span)?;
            let len = as_i64(&arg(args, 3, module, span)?, module, span)?;
            let (data, base, cap) = bytes_window(buf).ok_or_else(|| {
                err(
                    module,
                    span,
                    format!("expected `byte[]` or `memview`, found `{}`", buf.type_name()),
                )
            })?;
            let end = i128::from(off) + i128::from(len);
            if off < 0 || len < 0 || end > cap as i128 {
                return Err(err(
                    module,
                    span,
                    format!(
                        "recv_into range {}..{} out of bounds (buffer length {})",
                        off,
                        end,
                        cap
                    ),
                ));
            }
            let mut guard = data.borrow_mut();
            let start = base + off as usize;
            let dst = &mut guard[start..start + len as usize];
            Ok(Value::Int(
                net.udp_recv_into(handle, dst).map_err(map_err)? as i64,
            ))
        }
        "Net.Close" | "WebsocketDisconnect" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            net.close(handle).map_err(map_err)?;
            Ok(Value::Void)
        }
        "Net.SetTimeout" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let ms = as_i64(&arg(args, 1, module, span)?, module, span)?;
            net.set_timeout(handle, ms as i32).map_err(map_err)?;
            Ok(Value::Void)
        }
        "Net.LocalAddr" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::str(net.local_addr(handle).map_err(map_err)?))
        }
        "Net.PeerAddr" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::str(net.peer_addr(handle).map_err(map_err)?))
        }
        "WebsocketConnect" => {
            let url = as_str(&arg(args, 0, module, span)?, module, span)?;
            Ok(Value::Int(net.ws_connect(&url).map_err(map_err)?))
        }
        "WebsocketListen" => {
            let addr = as_str(&arg(args, 0, module, span)?, module, span)?;
            Ok(Value::Int(net.ws_listen(&addr).map_err(map_err)?))
        }
        "WebsocketAccept" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::Int(net.ws_accept(handle).map_err(map_err)?))
        }
        "WebsocketSend" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            let data = as_str(&arg(args, 1, module, span)?, module, span)?;
            net.ws_send(handle, &data).map_err(map_err)?;
            Ok(Value::Void)
        }
        "WebsocketRecv" => {
            let handle = as_i64(&arg(&args, 0, module, span)?, module, span)?;
            Ok(Value::str(net.ws_recv(handle).map_err(map_err)?))
        }
        _ => Err(err(
            module,
            span,
            format!("unknown network function `{}`", name),
        )),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn net_call<H: Host>(
    vm: &mut Vm<H>,
    name: &str,
    args: &[Value],
    module: usize,
    span: Span,
) -> R<Value> {
    net_call_registry(&mut vm.net, name, args, module, span)
}

#[cfg(target_arch = "wasm32")]
fn net_call<H: Host>(
    _vm: &mut Vm<H>,
    name: &str,
    _args: &[Value],
    module: usize,
    span: Span,
) -> R<Value> {
    Err(err(
        module,
        span,
        format!("`{name}` is not available in the WebAssembly runtime"),
    ))
}

#[cfg(not(target_arch = "wasm32"))]
fn server_registry() -> &'static Mutex<crate::server::ServerRegistry> {
    static REG: OnceLock<Mutex<crate::server::ServerRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(crate::server::ServerRegistry::new()))
}


#[cfg(test)]
mod memview_bytes_bounds_tests {
    use super::*;

    fn owner(vec: Vec<u8>) -> Rc<RefCell<Vec<u8>>> {
        Rc::new(RefCell::new(vec))
    }

    fn view(data: Rc<RefCell<Vec<u8>>>, offset: usize, len: usize) -> Rc<MemView> {
        match Value::memview(data, offset, len) {
            Value::MemView(view) => view,
            _ => unreachable!(),
        }
    }

    fn as_int(value: Value) -> i64 {
        value.as_i64().expect("expected an integer result")
    }

    #[test]
    fn memview_get_reads_window_and_set_writes_through() {
        let owner = owner(vec![b'a', b'b', b'c', b'd', b'e']);
        let span = Span::default();
        let win = view(Rc::clone(&owner), 1, 3);
        assert_eq!(as_int(call_memview_method("Get", Rc::clone(&win),
            vec![Value::Int(0)], 0, span).unwrap()), b'b' as i64);
        assert_eq!(as_int(call_memview_method("Get", Rc::clone(&win),
            vec![Value::Int(2)], 0, span).unwrap()), b'd' as i64);
        call_memview_method("Set", Rc::clone(&win),
            vec![Value::Int(1), Value::Int(120)], 0, span).unwrap();
        assert_eq!(owner.borrow()[2], 120);
        assert_eq!(as_int(call_memview_method("Get", Rc::clone(&win),
            vec![Value::Int(1)], 0, span).unwrap()), 120);
    }

    #[test]
    fn memview_index_and_sub_bounds_trap_without_zero_fallback_or_mutation() {
        let owner = owner(vec![b'a', b'b', b'c']);
        let span = Span::default();
        let win = view(Rc::clone(&owner), 0, 3);
        for bad in [-1i64, 3] {
            let error = call_memview_method("Get", Rc::clone(&win),
                vec![Value::Int(bad)], 0, span).unwrap_err();
            assert!(error.message.contains("memview index"), "{error:?}");
            let error = call_memview_method("Set", Rc::clone(&win),
                vec![Value::Int(bad), Value::Int(9)], 0, span).unwrap_err();
            assert!(error.message.contains("memview index"), "{error:?}");
        }
        assert_eq!(owner.borrow().as_slice(), [b'a', b'b', b'c']);
        let child = call_memview_method("Sub", Rc::clone(&win),
            vec![Value::Int(1), Value::Int(3)], 0, span).unwrap();
        let Value::MemView(child) = child else { panic!("expected a memview") };
        assert_eq!((child.offset, child.len), (1, 2));
        for (start, end) in [(-1, 2), (1, 4), (3, 1)] {
            let error = call_memview_method("Sub", Rc::clone(&win),
                vec![Value::Int(start), Value::Int(end)], 0, span).unwrap_err();
            assert!(error.message.contains("memview sub"), "{error:?}");
        }
        assert_eq!(owner.borrow().as_slice(), [b'a', b'b', b'c']);
    }

    #[test]
    fn bytes_slice_is_an_independent_copy_and_bounds_trap() {
        let owner = owner(vec![b'a', b'b', b'c']);
        let span = Span::default();
        let snapshot = call_bytes_method("Slice", Rc::clone(&owner),
            vec![Value::Int(1), Value::Int(3)], 0, span).unwrap();
        let Value::Bytes(snapshot) = snapshot else { panic!("expected bytes") };
        assert_eq!(snapshot.borrow().as_slice(), [b'b', b'c']);
        call_bytes_method("Set", Rc::clone(&snapshot),
            vec![Value::Int(0), Value::Int(7)], 0, span).unwrap();
        assert_eq!(owner.borrow().as_slice(), [b'a', b'b', b'c']);
        let error = call_bytes_method("Slice", Rc::clone(&owner),
            vec![Value::Int(1), Value::Int(4)], 0, span).unwrap_err();
        assert!(error.message.contains("byte[] slice"), "{error:?}");
    }

    #[test]
    fn bytes_index_bounds_trap_without_zero_fallback() {
        let owner = owner(vec![b'a', b'b']);
        let span = Span::default();
        assert_eq!(as_int(call_bytes_method("Get", Rc::clone(&owner),
            vec![Value::Int(1)], 0, span).unwrap()), b'b' as i64);
        for bad in [-1i64, 2] {
            let error = call_bytes_method("Get", Rc::clone(&owner),
                vec![Value::Int(bad)], 0, span).unwrap_err();
            assert!(error.message.contains("byte[] index"), "{error:?}");
            let error = call_bytes_method("Set", Rc::clone(&owner),
                vec![Value::Int(bad), Value::Int(9)], 0, span).unwrap_err();
            assert!(error.message.contains("byte[] index"), "{error:?}");
        }
        assert_eq!(owner.borrow().as_slice(), [b'a', b'b']);
    }

    #[test]
    fn memview_rejects_stale_window_after_backing_is_cleared() {
        let owner = owner(vec![b'a', b'b', b'c', b'd']);
        let span = Span::default();
        let win = view(Rc::clone(&owner), 1, 3);
        assert_eq!(as_int(call_memview_method("Get", Rc::clone(&win),
            vec![Value::Int(0)], 0, span).unwrap()), b'b' as i64);
        owner.borrow_mut().clear();
        let get = call_memview_method("Get", Rc::clone(&win),
            vec![Value::Int(0)], 0, span).unwrap_err();
        let set = call_memview_method("Set", Rc::clone(&win),
            vec![Value::Int(0), Value::Int(1)], 0, span).unwrap_err();
        let sub = call_memview_method("Sub", Rc::clone(&win),
            vec![Value::Int(0), Value::Int(1)], 0, span).unwrap_err();
        let text = call_memview_method("AsString", Rc::clone(&win),
            vec![], 0, span).unwrap_err();
        for error in [get, set, sub, text] {
            assert!(error.message.contains("no longer covers backing"), "{error:?}");
        }
        // The owner stays empty; no raw Vec index panic escaped the guard.
        assert!(owner.borrow().is_empty());
    }

    #[test]
    fn memview_rejects_partially_shrunk_backing() {
        let owner = owner(vec![b'a', b'b', b'c', b'd']);
        let span = Span::default();
        let win = view(Rc::clone(&owner), 1, 3);
        owner.borrow_mut().truncate(2);
        let error = call_memview_method("Get", Rc::clone(&win),
            vec![Value::Int(0)], 0, span).unwrap_err();
        assert!(error.message.contains("no longer covers backing"), "{error:?}");
        let error = call_memview_method("Set", Rc::clone(&win),
            vec![Value::Int(0), Value::Int(1)], 0, span).unwrap_err();
        assert!(error.message.contains("no longer covers backing"), "{error:?}");
    }

    #[test]
    fn bytes_clear_then_same_length_regrowth_keeps_old_view_stale() {
        let owner = owner(vec![b'a', b'b', b'c']);
        let span = Span::default();
        let held = match call_bytes_method("View", Rc::clone(&owner), vec![], 0, span).unwrap() {
            Value::MemView(view) => view,
            _ => panic!("expected memview"),
        };
        call_bytes_method("Clear", Rc::clone(&owner), vec![], 0, span).unwrap();
        owner.borrow_mut().extend_from_slice(b"xyz");
        assert_eq!(owner.borrow().len(), 3);
        let error = call_memview_method("Get", Rc::clone(&held),
            vec![Value::Int(0)], 0, span).unwrap_err();
        assert!(error.message.contains("no longer covers backing"), "{error:?}");
    }

    #[test]
    fn bytes_clear_invalidates_held_views_but_fresh_views_stay_clean() {
        let owner = owner(vec![b'a', b'b', b'c']);
        let span = Span::default();
        let held = call_bytes_method("View", Rc::clone(&owner), vec![], 0, span).unwrap();
        let Value::MemView(held) = held else { panic!("expected memview") };
        call_bytes_method("Clear", Rc::clone(&owner), vec![], 0, span).unwrap();
        assert!(owner.borrow().is_empty());
        let stale = call_memview_method("Get", Rc::clone(&held),
            vec![Value::Int(0)], 0, span).unwrap_err();
        assert!(stale.message.contains("no longer covers backing"), "{stale:?}");
        // A fresh view over the empty buffer reports an empty clean window.
        let fresh = call_bytes_method("View", Rc::clone(&owner), vec![], 0, span).unwrap();
        let Value::MemView(fresh) = fresh else { panic!("expected memview") };
        assert_eq!(fresh.len, 0);
    }
}
