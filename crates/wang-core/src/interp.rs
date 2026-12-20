use std::collections::{BTreeSet, HashMap};
#[cfg(target_arch = "wasm32")]
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub mod deterministic_replay;
mod register;
mod packed_local;
mod hot_arenas;
mod hot_arena_refs;
mod hot_console;
mod source_watch_feedback;
#[doc(hidden)]
pub use source_watch_feedback::SourceWatchAttempt;
#[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod protected_activation;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod await_frame_views;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod await_bridge;
mod packed_list;
mod dense_list;
mod owned_record;
mod owned_sleep;
#[cfg(test)]
mod payload_copy_tests;
#[cfg(test)]
mod errors_location_tests;
#[cfg(test)]
mod bounds_location_tests;
#[cfg(test)]
mod hybrid;
mod root_cli_bridge;
#[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod managed_task;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod typed_task;
mod archive_policy;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub use archive_policy::{HostedArchiveSession, HostedArchiveUpdate};
#[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub use archive_policy::publisher::{
    trusted_activation, ProtectedArchiveError, ProtectedArchiveOffers, ProtectedOffer, ProtectedOwnedArchive,
};
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) mod ordinary_join;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) mod ordinary_receive;
pub use root_cli_bridge::FreshCliFailure;
pub mod verified;

use crate::analysis::AnalysisSink;
use crate::builtins::TaskCancellation;
use crate::ast::*;
use crate::checker::{CheckedProject, FnDef, Res};
use crate::host::Host;
use crate::ir::{
    executable_body, Body, Call, CallTarget, ClassEqualityPlan, ConstructorPlan, FieldPlan, FloatRelation, IndexKind,
    IndexOutOfBounds, IndexPlan, Instruction, IntegerArithmeticError, Jump, MatchPlan, NumericTrap,
    PatternPlan, Place, SequenceEqualityPlan, SequenceKind, SequenceLiteralPlan, Statement, StoreValue, TextOperand,
    DynamicFixedFieldIndex, FixedFieldIndex, TextPlan, ValueFieldKind,
};
use crate::profiler::Profiler;
use crate::source::{Diagnostic, Span};
use crate::types::{FloatTy, Type};
use crate::value::{values_equal, CancellationToken, Int32x4, Obj, Value};

#[cfg(not(target_arch = "wasm32"))]
use crate::net::NetRegistry;

#[derive(Clone, Debug)]
pub struct TraceFrame {
    pub function: String,
    pub module: usize,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct RuntimeError {
    pub message: String,
    pub module: usize,
    pub span: Span,
    pub trace: Vec<TraceFrame>,
    pub reload: bool,
    stopped_by_archive_owner: bool,
    pub(crate) captured_task_panic: bool,
    diagnostic_code: Option<&'static str>,
}

impl RuntimeError {
    pub fn new(module: usize, span: Span, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            module,
            span,
            trace: Vec::new(),
            reload: false,
            stopped_by_archive_owner: false,
            captured_task_panic: false,
            diagnostic_code: None,
        }
    }

    pub(crate) fn with_code(mut self, code: &'static str) -> Self {
        self.diagnostic_code = Some(code);
        self
    }

    fn hot_reload() -> Self {
        Self {
            message: "hot reload requested".to_string(),
            module: 0,
            span: Span::default(),
            trace: Vec::new(),
            reload: true,
            stopped_by_archive_owner: false,
            captured_task_panic: false,
            diagnostic_code: None,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn archive_owner_stop() -> Self {
        let mut signal = Self::new(0, Span::default(), "owned archive root stopped");
        signal.stopped_by_archive_owner = true;
        signal
    }

    pub fn diagnostic(&self, project: &CheckedProject) -> Diagnostic {
        let file = project.modules.get(self.module).map(|m| m.source.clone());
        let message = format!("runtime error: {}", self.message);
        let code = if self.captured_task_panic {
            Some("E_TASK_PANIC")
        } else {
            self.diagnostic_code
        };
        let mut diag = match code {
            Some(code) => Diagnostic::error_code(file, self.span, code, message),
            None => Diagnostic::error(file, self.span, message),
        };
        for frame in &self.trace {
            if let Some(m) = project.modules.get(frame.module) {
                let (line, col) = m.source.line_col(frame.span.start);
                diag = diag.with_note(format!(
                    "in `{}` at {}:{}:{}",
                    frame.function,
                    m.source.display_path(),
                    line,
                    col
                ));
            }
        }
        diag
    }
}

const MAX_CALL_DEPTH: usize = 512;

/// Resolves a memview-relative offset against the current backing length.
/// A window whose recorded range no longer fits the backing (owner cleared or
/// reallocated shorter) is rejected with a clean runtime trap instead of
/// reaching a raw `Vec` index out of bounds.
pub(crate) fn memview_backing_position(
    view: &crate::value::MemView,
    offset: usize,
    backing_len: usize,
) -> Result<usize, String> {
    let at = view.offset + offset;
    if at >= backing_len {
        Err(format!(
            "memview window {}..{} no longer covers backing length {}",
            view.offset,
            view.offset + view.len,
            backing_len
        ))
    } else {
        Ok(at)
    }
}

#[derive(Clone, Copy)]
enum InvocationTier {
    Structured,
    Register,
    DirectRegisterLeaf,
}

enum Flow {
    Normal,
    Jump(Jump),
    Return(Value),
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum TaskTransport {
    Legacy,
    ProducerOnly,
    MoveArc,
    MoveArcPair,
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) enum OrdinaryParkPlan {
    Join(ordinary_join::OrdinaryJoinPlan),
    Receive(ordinary_receive::OrdinaryReceivePlan),
}

#[derive(Clone, Debug)]
pub(crate) enum SendValue {
    Void,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    Str(String),
    Array(Vec<SendValue>),
    List(Vec<SendValue>),
    /// Opaque registry-backed channel or task.
    Handle { name: String, id: i64 },
    /// A queue or worker capture owns the same cancellation flag as the sender.
    CancellationToken(CancellationToken),
    #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    ManagedTask(crate::builtins::managed_task::Observer),
    /// Cross-thread strong reference (`arc<T>`). The `Arc` itself is
    /// `Send + Sync`; the inner payload is the Send-safe [`Shared`] subset.
    Arc(std::sync::Arc<std::sync::Mutex<crate::value::Shared>>),
}

impl SendValue {
    pub(crate) fn from_value(value: &Value) -> Result<Self, String> {
        PayloadCopy::new().copy(value)
    }
}

const MAX_PAYLOAD_DEPTH: usize = 32;
const MAX_PAYLOAD_VALUES: usize = 1 << 20;
const MAX_PAYLOAD_TEXT_BYTES: usize = 64 * 1024 * 1024;

/// Bound the private copy before any task or queue publication. Charge every
/// copied occurrence, not just distinct objects: a shared acyclic subtree is
/// still copied independently at each use, as it was before.
struct PayloadCopy {
    ancestors: Vec<*const std::cell::RefCell<Vec<Value>>>,
    remaining_values: usize,
    remaining_text_bytes: usize,
}

impl PayloadCopy {
    fn new() -> Self {
        Self {
            ancestors: Vec::new(),
            remaining_values: MAX_PAYLOAD_VALUES,
            remaining_text_bytes: MAX_PAYLOAD_TEXT_BYTES,
        }
    }

    fn copy_text(&mut self, text: &str) -> Result<String, String> {
        self.remaining_text_bytes = self.remaining_text_bytes.checked_sub(text.len())
            .ok_or("worker or channel payload exceeds the copied text byte limit")?;
        Ok(text.to_owned())
    }

    fn charge_value(&mut self) -> Result<(), String> {
        self.remaining_values = self.remaining_values.checked_sub(1)
            .ok_or("worker or channel payload exceeds the copied value limit")?;
        Ok(())
    }

    fn copy(&mut self, value: &Value) -> Result<SendValue, String> {
        self.charge_value()?;
        self.copy_charged(value)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn take_worker_input(&mut self, value: Value) -> Result<SendValue, String> {
        self.charge_value()?;
        match value {
            // The evaluated argument already owns one strong reference.
            // Donate exactly that claim, not a cloned reference plus a
            // parallel cleanup obligation. Nested values remain snapshots.
            Value::Arc(owner) => Ok(SendValue::Arc(owner)),
            Value::CancellationToken(token) => Ok(SendValue::CancellationToken(token)),
            other => self.copy_charged(&other),
        }
    }

    fn copy_charged(&mut self, value: &Value) -> Result<SendValue, String> {
        Ok(match value {
            Value::Void => SendValue::Void,
            Value::Bool(v) => SendValue::Bool(*v),
            Value::Int(v) => SendValue::Int(*v),
            Value::UInt(v) => SendValue::UInt(*v),
            Value::Float(v) => SendValue::Float(*v),
            Value::Str(v) => SendValue::Str(self.copy_text(v)?),
            Value::Array(items) | Value::List(items) => {
                let identity = Rc::as_ptr(items);
                if self.ancestors.contains(&identity) {
                    return Err("worker or channel payload contains a cyclic sequence".into());
                }
                if self.ancestors.len() >= MAX_PAYLOAD_DEPTH {
                    return Err("worker or channel payload exceeds the sequence nesting limit".into());
                }
                let contents = items.try_borrow()
                    .map_err(|_| "worker or channel payload sequence is already mutably borrowed")?;
                if contents.len() > self.remaining_values {
                    return Err("worker or channel payload exceeds the copied value limit".into());
                }
                self.ancestors.push(identity);
                let copied = contents.iter().map(|item| self.copy(item)).collect::<Result<_, _>>();
                self.ancestors.pop();
                let copied = copied?;
                if matches!(value, Value::List(_)) {
                    SendValue::List(copied)
                } else {
                    SendValue::Array(copied)
                }
            }
            Value::Obj(object) => {
                let object = object.try_borrow()
                    .map_err(|_| "worker or channel payload object is already mutably borrowed")?;
                if matches!(object.key.as_str(), Obj::CHANNEL_KEY | Obj::TASK_KEY) {
                    if let Some((_, Value::Int(id))) =
                        object.fields.iter().find(|(name, _)| name == "id")
                    {
                        return Ok(SendValue::Handle {
                            name: self.copy_text(&object.key)?,
                            id: *id,
                        });
                    }
                }
                return Err(format!(
                    "coroutine arguments must be copyable scalars or arrays, found `{}`",
                    object.name
                ));
            }
            #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Value::ManagedTask(_) => return Err("managed Task requires a checked ordinary worker argument".into()),
            Value::CancellationToken(token) => SendValue::CancellationToken(token.clone()),
            Value::Arc(inner) => SendValue::Arc(inner.clone()),
            other => {
                return Err(format!(
                    "coroutine arguments must be copyable scalars or arrays, found `{}`",
                    other.type_name()
                ))
            }
        })
    }
}

impl SendValue {
    pub(crate) fn into_value(self) -> Value {
        match self {
            SendValue::Void => Value::Void,
            SendValue::Bool(v) => Value::Bool(v),
            SendValue::Int(v) => Value::Int(v),
            SendValue::UInt(v) => Value::UInt(v),
            SendValue::Float(v) => Value::Float(v),
            SendValue::Str(v) => Value::str(v),
            SendValue::Array(items) => {
                Value::array(items.into_iter().map(SendValue::into_value).collect())
            }
            SendValue::List(items) => {
                Value::list(items.into_iter().map(SendValue::into_value).collect())
            }
            SendValue::Handle { name, id } => Value::obj(crate::value::Obj {
                key: name.clone(),
                name,
                fields: vec![("id".to_string(), Value::Int(id))],
            }),
            #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            SendValue::ManagedTask(observer) => Value::ManagedTask(observer),
            SendValue::CancellationToken(token) => Value::CancellationToken(token),
            SendValue::Arc(inner) => Value::Arc(inner),
        }
    }
}

/// A deferred `go` task for the single-threaded WebAssembly runtime.
#[cfg(target_arch = "wasm32")]
struct WebCoroutine {
    module: usize,
    name: String,
    args: Vec<Value>,
    task_id: Option<i64>,
    cancel: Option<Arc<TaskCancellation>>,
    fallible: bool,
}

/// Package imports and builtin namespaces of the checked program, deduplicated and
/// sorted. Used by the runtime capability assertion.
fn referenced_modules(project: &CheckedProject) -> Vec<String> {
    let mut modules: Vec<String> = project.referenced_capabilities().map(str::to_owned).collect();
    modules.sort();
    modules.dedup();
    modules
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PublicationPhase {
    Idle,
    RestartableMain,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    OneShotMain,
    ColdInitialization,
    OwnedArchiveInitialization,
    HotInitialization,
}

enum PublicationEffect<'a> {
    Worker,
    HostCallback(&'a str),
    ForeignImport(&'a str),
    Builtin(&'a str),
}

// Atom storage belongs to the shared registry, not the provisional VM globals.
#[cfg(not(target_arch = "wasm32"))]
fn publishes_atomic_state(name: &str) -> bool {
    use crate::ir::{AtomicAccess, OrderedAtomicOp};

    matches!(name, "Sys.SyncAtomI64New" | "Sys.SyncAtomBoolNew")
        || OrderedAtomicOp::from_builtin(name).is_some_and(|op| op.access() != AtomicAccess::Load)
}

// Called on canonical builtin names, never on package aliases or source text.
// Even read-like Sys file/OS calls enter the shared lazy registry. The five
// raw Fs observations do not publish a handle or mutate persistent VM state.
fn requires_io_commit(name: &str) -> bool {
    match name {
        "Fs.ReadToString" | "Fs.Exists" | "Fs.ListDir" | "Fs.Cwd" | "Fs.Canonicalize" => false,
        // The checked VM's flush is a no-op; level only reads the current policy.
        "Log.Level" | "Log.Flush" => false,
        "Sys.Exec" | "Io.ReadLine" | "Io.ReadBytes" | "Io.WriteBytes" | "Net.TcpSendWindow" => true,
        _ => name.starts_with("Fs.") || name.starts_with("Sys.Fs")
            || name.starts_with("Sys.Os") || name.starts_with("Log."),
    }
}

#[cfg(test)]
#[test]
fn hot_io_gate_classifies_operations_without_invoking_them() {
    for name in [
        "Fs.WriteString", "Fs.CreateDirAll", "Fs.Remove", "Fs.Future",
        "Sys.FsSetRoot", "Sys.FsRoot", "Sys.FsCaps", "Sys.FsGrant", "Sys.FsRevoke",
        "Sys.FsOpenReader", "Sys.FsReadChunk", "Sys.FsSeek", "Sys.FsClose",
        "Sys.FsWriteTextAtomic", "Sys.FsWriteByteBufAtomic", "Sys.FsLockExclusive", "Sys.FsUnlock", "Sys.FsFuture",
        "Sys.OsSetCwd", "Sys.OsMonotonicMs", "Sys.OsExit", "Sys.OsFuture",
        "Io.ReadLine", "Io.ReadBytes", "Io.WriteBytes", "Sys.Exec",
        "Log.Configure", "Log.SetLevel", "Log.SetFormat", "Log.SetAppender", "Log.SetLogger",
        "Log.SetMaxLines", "Log.SetClock", "Log.Trace", "Log.Debug", "Log.Info", "Log.Warn",
        "Log.Error", "Log.InfoFields", "Log.Event",
    ] {
        assert!(requires_io_commit(name), "{name}");
    }
    for name in [
        "Fs.ReadToString", "Fs.Exists", "Fs.ListDir", "Fs.Cwd", "Fs.Canonicalize",
        "Io.Print", "Io.Println", "Io.Eprintln", "Os.Platform", "Sys.SyncAtomI64Load", "Sys.Execution",
        "Log.Level", "Log.Flush",
    ] {
        assert!(!requires_io_commit(name), "{name}");
    }
}

/// A source-watch candidate carries the effective policy of its checked
/// project. Archive and other host publications retain the installed policy.
pub struct PendingReload {
    program: Arc<CheckedProject>,
    policy: ReloadPolicy,
    commit_notice: Option<String>,
    archive_image: Option<[u8; 32]>,
}

impl PendingReload {
    pub fn program(&self) -> &Arc<CheckedProject> {
        &self.program
    }

    pub(crate) fn offer_archive(
        slot: &ReloadSlot,
        archive: crate::wanglib::ObservedArchive,
        notice: Option<String>,
    ) -> bool {
        Self::offer_archive_with_policy(slot, archive, notice, ReloadPolicy::Keep)
    }

    fn offer_archive_with_policy(
        slot: &ReloadSlot,
        archive: crate::wanglib::ObservedArchive,
        notice: Option<String>,
        policy: ReloadPolicy,
    ) -> bool {
        let (program, image) = archive.into_program();
        let candidate = Self {
            program,
            policy,
            commit_notice: notice,
            archive_image: Some(image),
        };
        let displaced = {
            let Ok(mut pending) = slot.lock() else { return false };
            pending.replace(candidate)
        };
        drop(displaced);
        true
    }

    pub(crate) fn withdraw_archive_offer(slot: &ReloadSlot, rejected_image: [u8; 32]) {
        let obsolete = slot.lock().ok().and_then(|mut pending| {
            let image = pending.as_ref()?.archive_image?;
            if image != rejected_image { pending.take() } else { None }
        });
        // The restartable VM owns any offer it already took. Destroy only
        // the unconsumed offer, after releasing the mailbox mutex.
        drop(obsolete);
    }
}

pub type ReloadSlot = Arc<Mutex<Option<PendingReload>>>;

/// Monotonic cooperative stop request for one explicitly controlled Rust archive owner.
/// This value cannot interrupt host code, a nested frame, or an accepted worker.
#[derive(Clone, Debug, Default)]
pub struct OwnedArchiveStop(Arc<AtomicBool>);

impl OwnedArchiveStop {
    pub fn new() -> Self { Self::default() }

    /// True only for the first request on this signal.
    pub fn request_stop(&self) -> bool { !self.0.swap(true, Ordering::AcqRel) }

    pub fn is_requested(&self) -> bool { self.0.load(Ordering::Acquire) }
}

/// An ordinary exit code is not an acknowledgment of an owner stop.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OwnedArchiveRunOutcome {
    Exited(i32),
    StoppedByOwner,
}

/// Rust-only distinction for cold embedding. Ordinary VM clients receive the
/// same diagnostics as before, without interpreting their rendered text.
#[doc(hidden)]
#[derive(Debug)]
pub enum LoadFailure {
    Preflight(Vec<Diagnostic>),
    Initialization(Vec<Diagnostic>),
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn check_source_watch_entry_mode(program: &CheckedProject) -> Result<(), Vec<Diagnostic>> {
    let feature = if program.uses_channel_pair_select() {
        "Channel.Select"
    } else if program.uses_deadline_tasks() {
        "Task.AfterMs"
    } else if program.uses_resumable_tasks() {
        "Task.LaunchResumable"
    } else {
        return Ok(());
    };
    Err(vec![Diagnostic::error_code(None, Span::default(), "E_SOURCE_WATCH_BATCH_MODE",
        format!("{feature} does not support ordinary source hot reload"))])
}

struct PreparedGlobals {
    globals: HashMap<String, Value>,
    preserved_keys: BTreeSet<String>,
    dropped: Vec<String>,
}

enum ReloadPolicy {
    Keep,
    HostedSource,
    Source(Option<BTreeSet<String>>),
    // An explicit offer at the ordinary VM's source-watch safe point,
    // distinct from the verified host's synchronous Source load.
    SourceWatch {
        allowed: Option<BTreeSet<String>>,
        feedback: Option<SourceWatchAttempt>,
        #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
        batch: Option<(crate::manifest::portable_release::offline_input::QueuedWatchBatchMarker, u64)>,
    },
    Archive(Option<BTreeSet<String>>),
    EmbedArchive(Option<BTreeSet<String>>),
    HostedArchive(Option<BTreeSet<String>>),
}

impl ReloadPolicy {
    fn preflight<'a>(
        &'a self,
        installed: &'a Option<BTreeSet<String>>,
    ) -> Result<Option<&'a BTreeSet<String>>, Vec<Diagnostic>> {
        let (checked, origin) = match self {
            Self::Keep | Self::HostedSource => return Ok(installed.as_ref()),
            Self::Source(next) | Self::SourceWatch { allowed: next, .. } => (next, "source watch"),
            Self::Archive(next) => (next, "archive watch"),
            Self::EmbedArchive(next) => (next, "checked Embed archive"),
            Self::HostedArchive(next) => (next, "native host archive"),
        };
        if let Some(previous) = installed {
            let escalation = match checked {
                None => Some("the candidate is unrestricted".to_string()),
                Some(next) if !next.is_subset(previous) => Some(format!(
                    "additional module(s): {}",
                    next.difference(previous).map(String::as_str).collect::<Vec<_>>().join(", "),
                )),
                Some(_) => None,
            };
            if let Some(detail) = escalation {
                return Err(vec![Diagnostic::error_code(
                    None,
                    Span::default(),
                    "E_HOT_RELOAD_POLICY_WIDEN",
                    format!("{origin} cannot widen module policy ({detail}); restart to apply it"),
                )]);
            }
        }
        Ok(checked.as_ref())
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
type AwaitCallFrame = crate::ir::OrdinaryAwaitCall;
#[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
type AwaitCallFrame = ();

#[cfg_attr(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")), allow(dead_code))]
#[derive(Clone, Copy)]
struct CallerAwaitRoots<'a> {
    scopes: &'a [HashMap<String, Value>],
    evaluated: &'a [Value],
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    previous: Option<&'a CallerAwaitRoots<'a>>,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    cursor: await_bridge::BridgeCursor<'a>,
}

/// A resumed VM must never mistake a spent or missing delivery for an
/// ordinary await. Each worker step owns a fresh, non-cloneable slot.
#[cfg(not(target_arch = "wasm32"))]
enum AwaitDelivery {
    Ordinary,
    Armed(ExprId, crate::builtins::ResumeJoin),
    Closed,
}

/// Terminal accounting for this VM's own OS worker pool, not authority to
/// unload a containing library or proof about external host services.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OwnedWorkerShutdown {
    pub joined: usize,
    pub panicked: usize,
}

pub struct Vm<H: Host> {
    project: Option<Arc<CheckedProject>>,
    host: H,
    globals: HashMap<String, Value>,
    mocks: HashMap<String, Value>,
    call_depth: usize,
    register_words: Vec<i64>,
    packed_local_words: packed_local::PackedLocalWords,
    packed_lists: packed_list::Frame,
    dense_list: dense_list::Frame,
    #[cfg(test)]
    dense_list_audit: Option<dense_list::Audit>,
    profiler: Option<Profiler>,
    profiler_tag: String,
    analysis: Option<AnalysisSink>,
    analysis_stmts: u64,
    pub reload_count: u64,
    reload_slot: ReloadSlot,
    // A live archive stamp, separate from every watcher's observation.
    installed_archive_image: Option<[u8; 32]>,
    #[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    protected_release_order: Option<Arc<Mutex<archive_policy::publisher::OrderedMailbox>>>,
    #[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    activation_gate: std::cell::Cell<protected_activation::Gate>,
    #[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    protected_sequence: Option<std::num::NonZeroU64>,
    #[cfg(not(target_arch = "wasm32"))]
    owned_archive_cold_installed: bool,
    #[cfg(not(target_arch = "wasm32"))]
    owned_archive_stop: Option<OwnedArchiveStop>,
    publication_phase: PublicationPhase,
    candidate_arenas: Option<hot_arenas::CandidateArenas>,
    candidate_console: Option<hot_console::CandidateConsoleRef>,
    cancel_flag: Option<Arc<TaskCancellation>>,
    current_task: Option<i64>,
    fallible_task: bool,
    #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    managed_task_scope: Option<Arc<crate::builtins::managed_task::Scope>>,
    #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    managed_task_plan: Option<managed_task::Plan>,
    #[cfg(all(test, feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    managed_task_witness: Option<Vec<std::sync::Weak<crate::builtins::TaskSlot>>>,    #[cfg(not(target_arch = "wasm32"))]
    await_delivery: AwaitDelivery,
    rng_state: u64,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fs_grants: Arc<crate::builtins::FsGrants>,
    #[cfg(not(target_arch = "wasm32"))]
    scheduler: Option<crate::scheduler::SchedulerBinding>,
    #[cfg(not(target_arch = "wasm32"))]
    ordinary_owner: Option<crate::scheduler::ordinary_ownership::Authority>,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    typed_task: Option<typed_task::Grant>,
    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    producer_only_witness: Option<Vec<(i64, std::sync::Weak<crate::builtins::TaskSlot>)>>,
    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    task_arc_offer_witness: Option<Vec<(usize, std::sync::Weak<Mutex<crate::value::Shared>>)>>,
    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    legacy_task_arc_offer_witness: Option<Vec<(usize, std::sync::Weak<Mutex<crate::value::Shared>>)>>,
    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    receive_capture_witness: Option<Vec<(Value, Value)>>,
    #[cfg(not(target_arch = "wasm32"))]
    in_worker: bool,
    #[cfg(target_arch = "wasm32")]
    coroutines: VecDeque<WebCoroutine>,
    #[cfg(target_arch = "wasm32")]
    coroutine_running: bool,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) net: NetRegistry,
    /// Modules permitted by the project policy. `None` = unrestricted.
    allowed_modules: Option<BTreeSet<String>>,
    /// 已加载的 wanglib/2 hybrid 模块注册表（含方法槽表与热更改绑）。
    hybrid: crate::hybrid::vm::HybridRegistry,
}

impl<H: Host> Vm<H> {
    pub fn new(host: H) -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e3779b97f4a7c15);
        #[cfg(target_arch = "wasm32")]
        let seed = 0x9e3779b97f4a7c15u64;
        Self::with_random_seed(host, std::num::NonZeroU64::new(seed | 1).expect("odd VM seed"))
    }

    /// Start this VM's shared Random.Int, Random.Float and Math.Random
    /// xorshift64 stream at an exact nonzero seed.
    ///
    /// This does not seed worker VMs or control clocks, I/O, scheduling, or
    /// native programs. It is not a cryptographic random generator.
    pub fn with_random_seed(host: H, seed: std::num::NonZeroU64) -> Self {
        Self {
            project: None,
            host,
            globals: HashMap::new(),
            mocks: HashMap::new(),
            call_depth: 0,
            register_words: Vec::new(),
            packed_local_words: Default::default(),
            packed_lists: Default::default(),
            dense_list: Default::default(),
            #[cfg(test)]
            dense_list_audit: None,
            profiler: None,
            profiler_tag: "main".to_string(),
            analysis: None,
            analysis_stmts: 0,
            reload_count: 0,
            reload_slot: Arc::new(Mutex::new(None)),
            installed_archive_image: None,
            #[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            protected_release_order: None,
            #[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            activation_gate: std::cell::Cell::new(protected_activation::Gate::Idle),
            #[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            protected_sequence: None,
            #[cfg(not(target_arch = "wasm32"))]
            owned_archive_cold_installed: false,
            #[cfg(not(target_arch = "wasm32"))]
            owned_archive_stop: None,
            publication_phase: PublicationPhase::Idle,
            candidate_arenas: None,
            candidate_console: None,
            cancel_flag: None,
            current_task: None,
            fallible_task: false,
            #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            managed_task_scope: None,
            #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            managed_task_plan: None,
            #[cfg(all(test, feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            managed_task_witness: None,
            #[cfg(not(target_arch = "wasm32"))]
            await_delivery: AwaitDelivery::Ordinary,
            rng_state: seed.get(),
            #[cfg(not(target_arch = "wasm32"))]
            fs_grants: Arc::default(),
            #[cfg(not(target_arch = "wasm32"))]
            scheduler: None,
            #[cfg(not(target_arch = "wasm32"))]
            ordinary_owner: None,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            typed_task: None,
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            producer_only_witness: None,
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            task_arc_offer_witness: None,
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            legacy_task_arc_offer_witness: None,
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            receive_capture_witness: None,
            #[cfg(not(target_arch = "wasm32"))]
            in_worker: false,
            #[cfg(target_arch = "wasm32")]
            coroutines: VecDeque::new(),
            #[cfg(target_arch = "wasm32")]
            coroutine_running: false,
            #[cfg(not(target_arch = "wasm32"))]
            net: NetRegistry::new(),
            allowed_modules: None,
            hybrid: crate::hybrid::vm::HybridRegistry::new(),
        }
    }

    /// Inject the project's permitted module set. `None` leaves the VM
    /// unrestricted (open default policy).
    pub fn set_allowed_modules(&mut self, allowed: Option<&BTreeSet<String>>) {
        self.allowed_modules = allowed.cloned();
    }

    pub fn host(&mut self) -> &mut H {
        &mut self.host
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn attach_scheduler(&mut self, scheduler: Arc<crate::scheduler::Scheduler>) {
        use crate::scheduler::SchedulerBinding;
        assert!(!matches!(&self.scheduler, Some(SchedulerBinding::Owned(_))), "cannot replace an owned VM scheduler");
        self.fs_grants = scheduler.fs_grants.clone();
        self.scheduler = Some(SchedulerBinding::Attached(scheduler));
    }

    /// Bind a fresh owned executor with an explicit worker count before any
    /// work is admitted. `1` is a serial single-worker executor; the pool
    /// built by [`Vm::new`] follows available parallelism.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_executor(host: H, parallelism: usize) -> Self {
        use crate::scheduler::{OwnedScheduler, SchedulerBinding};
        let seed = std::num::NonZeroU64::new(0x9e3779b97f4a7c15)
            .expect("fixed executor seed is nonzero");
        let mut vm = Self::with_random_seed(host, seed);
        vm.scheduler = Some(SchedulerBinding::Owned(OwnedScheduler::new(
            parallelism,
            vm.fs_grants.clone(),
        )));
        vm
    }

    /// Observe the bound executor: `(identity, configured parallelism, active
    /// workers, admitted-but-not-yet-finished work)`. `None` when no scheduler
    /// has been attached yet.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn executor_descriptor(&self) -> Option<(u64, usize, usize, usize)> {
        match &self.scheduler {
            Some(binding) => {
                let queue = binding.queue();
                Some((
                    queue.identity(),
                    queue.parallelism(),
                    queue.active_workers(),
                    queue.pending(),
                ))
            }
            None => None,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn mark_worker(&mut self) {
        self.in_worker = true;
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn grow_scheduler(&self) {
        if self.in_worker {
            if let Some(scheduler) = &self.scheduler {
                scheduler.queue().grow();
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn enter_task(&mut self, task_id: Option<i64>, flag: Arc<TaskCancellation>) {
        self.current_task = task_id;
        self.cancel_flag = Some(flag);
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn load_resume_project(&mut self, project: Arc<CheckedProject>) {
        // Known transitive callees cannot access globals. Do not replay
        // unrelated initializers on wake; the native resume entry never does.
        debug_assert!(self.in_worker && self.project.is_none() && project.uses_resumable_tasks());
        self.await_delivery = AwaitDelivery::Closed; // a deadline start has no Join delivery
        self.project = Some(project);
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn run_deadline_start(
        &mut self, module: usize, name: &str, captures: &[Option<SendValue>; crate::ir::RESUME_SLOTS],
    ) -> Result<i64, Vec<Diagnostic>> {
        let project = self.project.clone().expect("resumed project");
        let result = (|| -> Result<i64, RuntimeError> {
            let key = format!("m{module}::{name}");
            let worker = &project.functions[&key];
            let fail = || RuntimeError::new(module, worker.span, "invalid checked deadline start");
            let start = project.continuation(&key).and_then(|plan| plan.deadline_start.as_ref()).ok_or_else(fail)?;
            let body = executable_body(&project, worker)
                .map_err(|error| RuntimeError::new(module, error.span, error.to_string()))?
                .ok_or_else(fail)?;
            let local = worker.params.iter().zip(captures).map(|((name, _), capture)|
                capture.clone().map(|v| (name.clone(), v.into_value())).ok_or_else(fail))
                .collect::<Result<HashMap<_, _>, _>>()?;
            let mut scopes = vec![local];
            for instruction in start.prefix(body).ok_or_else(fail)? {
                self.check_cancelled(module, instruction.span)?;
                if !matches!(self.exec_stmt(module, &mut scopes, instruction)?, Flow::Normal) {
                    return Err(fail());
                }
            }
            let delay = start.delay(body).ok_or_else(fail)?;
            self.check_cancelled(module, delay.span)?;
            let Value::Int(delay) = self.eval(module, &mut scopes, delay)? else { return Err(fail()); };
            i32::try_from(delay).map(i64::from).map_err(|_| fail())
        })();
        result.map_err(|error| vec![error.diagnostic(&project)])
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn run_resume_step(
        &mut self, module: usize, name: &str, pc: crate::ir::ResumePc, result: crate::builtins::ResumeJoin,
        captures: &[Option<SendValue>; crate::ir::RESUME_SLOTS],
        spills: &mut [Option<SendValue>; crate::ir::RESUME_SPILLS],
    ) -> Result<Option<crate::ir::ResumePc>, Vec<Diagnostic>> {
        let project = self.project.clone().expect("resumed project");
        let result = (|| -> Result<_, RuntimeError> {
            let key = format!("m{module}::{name}");
            let worker = project.functions.get(&key).ok_or_else(|| RuntimeError::new(module, Span::default(), "missing resumable worker"))?;
            let plan = project.continuation(&key).expect("checked continuation");
            let site = plan.site(pc).ok_or_else(|| RuntimeError::new(module, worker.span, "invalid checked resume PC"))?;
            let body = executable_body(&project, worker)
                .map_err(|e| RuntimeError::new(module, e.span, e.to_string()))?
                .ok_or_else(|| RuntimeError::new(module, worker.span, "missing resumable worker body"))?;
            let mut scopes = vec![HashMap::new()];
            let local = &mut scopes[0];
            for ((name, _), value) in worker.params.iter().zip(captures) {
                local.insert(name.clone(), value.clone().expect("initialized capture").into_value());
            }
            let present = spills.iter().enumerate().fold(0, |bits, (i, slot)| {
                bits | (i64::from(slot.is_some()) << i)
            });
            if present != site.incoming_mask {
                return Err(RuntimeError::new(module, worker.span, "invalid initialized resume slots"));
            }
            let iteration = if matches!(site.edge, crate::ir::ResumeEdge::Repeat { .. }) {
                let control = plan.counted_loop.as_ref().ok_or_else(|| RuntimeError::new(module, worker.span, "missing checked loop"))?;
                match &spills[control.slot] {
                    Some(SendValue::Int(index)) if (0..control.trips).contains(index) => Some((control, *index)),
                    _ => return Err(RuntimeError::new(module, worker.span, "invalid checked loop index")),
                }
            } else { None };
            scopes.resize_with(site.region.depth() + 1, HashMap::new);
            for (i, (spill, value)) in plan.spills.iter().zip(spills.iter()).enumerate() {
                if present & (1 << i) != 0 {
                    let scope = &mut scopes[spill.region.depth()];
                    scope.insert(spill.binding.clone(), value.clone().expect("checked spill mask").into_value());
                }
            }
            let instructions = site.instructions(body)
                .ok_or_else(|| RuntimeError::new(module, worker.span, "invalid checked resume region"))?;
            if site.pc != pc || !matches!(
                instructions.first(),
                Some(Instruction { op: Statement::Bind { init, .. }, .. })
                    if init.id == site.await_id && matches!(init.kind, ExprKind::Await(_))
            ) {
                return Err(RuntimeError::new(module, worker.span, "invalid checked resume binding"));
            }
            self.await_delivery = AwaitDelivery::Armed(site.await_id, result);
            let guard = iteration.and_then(|(loop_, _)| loop_.break_at);
            let break_target = guard.map(|ordinal| {
                site.loop_break_target(body, ordinal)
                    .ok_or_else(|| RuntimeError::new(module, worker.span, "invalid guarded loop break"))
            }).transpose()?;
            let mut broke = false;
            for (ordinal, instruction) in instructions.iter().enumerate() {
                self.check_cancelled(module, instruction.span)?;
                let flow = self.exec_stmt(module, &mut scopes, instruction)?;
                if ordinal == 0 && !matches!(self.await_delivery, AwaitDelivery::Closed) {
                    return Err(RuntimeError::new(module, instruction.span, "unclaimed resume delivery"));
                }
                match flow {
                    Flow::Normal => {}
                    Flow::Jump(crate::ir::Jump::Break(target))
                        if guard == Some(ordinal) && break_target == Some(target) =>
                    {
                        broke = true;
                        break;
                    }
                    Flow::Jump(_) => return Err(RuntimeError::new(module, instruction.span, "unproven resumed loop transfer")),
                    _ => return Ok(None),
                }
            }
            let mut outgoing = site.outgoing_mask;
            let next = match site.edge {
                crate::ir::ResumeEdge::Stop => return Ok(None),
                crate::ir::ResumeEdge::Jump(next) => next,
                crate::ir::ResumeEdge::Repeat { again, exit } => {
                    let (control, index) = iteration.expect("checked loop stage");
                    let next = index + 1;
                    if !broke && next < control.trips {
                        spills[control.slot] = Some(SendValue::Int(next));
                        outgoing = site.incoming_mask;
                        again
                    } else {
                        exit
                    }
                }
                crate::ir::ResumeEdge::Select { branch, on_true, on_false } => {
                    let condition = site.condition(body, branch)
                        .ok_or_else(|| RuntimeError::new(module, worker.span, "missing checked resume condition"))?;
                    self.check_cancelled(module, condition.span)?;
                    let value = self.eval(module, &mut scopes, condition)?;
                    if cond_truthy(&value, module, condition.span)? { on_true } else { on_false }
                }
            };
            for (i, (slot, spill)) in spills.iter_mut().zip(&plan.spills).enumerate() {
                if (site.new_spill_mask | site.writeback_mask) & (1 << i) != 0 {
                    *slot = Some(if plan.counted_loop.as_ref().is_some_and(|loop_| loop_.initializer == pc && loop_.slot == i) {
                        SendValue::Int(0)
                    } else {
                        SendValue::from_value(&scopes[spill.region.depth()][&spill.binding])
                            .map_err(|reason| RuntimeError::new(module, worker.span, reason))?
                    });
                } else if outgoing & (1 << i) == 0 {
                    // The plan can retire only scalar slots here; owned slots
                    // still belong to its existing terminal cleanup.
                    *slot = None;
                }
            }
            Ok(Some(next))
        })();
        self.await_delivery = AwaitDelivery::Closed;
        result.map_err(|mut e| {
            e.trace.push(TraceFrame { function: name.to_owned(), module, span: Span::default() });
            vec![e.diagnostic(&project)]
        })
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    fn ordinary_channel_worker(&self) -> Option<(
        &crate::scheduler::ordinary_ownership::Authority, i64, &TaskCancellation,
    )> {
        if !self.in_worker {
            return None;
        }
        Some((self.ordinary_owner.as_ref()?, self.current_task?, self.cancel_flag.as_deref()?))
    }

    // A cheap observation before reserving backing is not an admission.
    // The ready transfer must still acquire the same ledger gate.
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn owned_channel_growth_closed(&self) -> Option<bool> {
        let (owner, id, signal) = self.ordinary_channel_worker()?;
        owner.owns_worker_scope_signal(id, signal).then(|| signal.scope_is_closed())
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn channel_delivery_guard(
        &self,
    ) -> Result<Option<crate::scheduler::ordinary_ownership::ChannelDeliveryGuard<'_>>, ()> {
        match self.ordinary_channel_worker() {
            Some((owner, id, signal)) => owner.channel_delivery(id, signal),
            None => Ok(None),
        }
    }

    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn take_channel_wait_fence(
        &self, channel: i64, operation: crate::scheduler::ordinary_ownership::BlockingChannelWait,
    ) -> Option<(i64, crate::scheduler::ordinary_ownership::ChannelWaitFence)> {
        let (owner, id, signal) = self.ordinary_channel_worker()?;
        Some((id, owner.take_channel_wait_fence(id, signal, channel, operation)?))
    }

    pub(crate) fn can_wait_on_channel_pair(&self) -> bool {
        !self.in_worker || (self.fallible_task && self.current_task.is_some())
    }

    pub(crate) fn poll_owned_channel_pair(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        { self.cancel_flag.as_ref().is_some_and(|flag| flag.has_scope_close()) }
        #[cfg(target_arch = "wasm32")]
        { false }
    }

    pub(crate) fn set_fallible_task(&mut self, enabled: bool) {
        self.fallible_task = enabled;
    }

    pub(crate) fn capture_task_panic(&mut self, message: &str) -> bool {
        if let (true, Some(id)) = (self.fallible_task, self.current_task) {
            crate::builtins::task_mark_failed(id);
            self.host.eprint(&format!("wang: task panic: {message}\n"));
            true
        } else {
            false
        }
    }

    pub(crate) fn join_would_cycle(&self, target: &TaskCancellation) -> bool {
        self.cancel_flag.as_ref().is_some_and(|flag| flag.includes(target))
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel_flag
            .as_ref()
            .is_some_and(|flag| flag.is_cancelled())
    }

    pub(crate) fn check_cancelled(&self, module: usize, span: Span) -> Result<(), RuntimeError> {
        if self.is_cancelled() {
            let error = RuntimeError::new(module, span, "coroutine cancelled");
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            if self.in_worker && self.typed_task.as_ref().is_some_and(typed_task::Grant::is_leaf) {
                return Err(error.with_code(typed_task::TYPED_LEAF_CANCELLED));
            }
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn available_parallelism(&self) -> usize {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Some(scheduler) = &self.scheduler {
                return scheduler.queue().parallelism();
            }
            return std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1);
        }
        #[cfg(target_arch = "wasm32")]
        {
            1
        }
    }

    /// Mock registry used by tests: replace a named dependency without
    /// requiring closures or function values.
    pub fn mock_set(&mut self, name: &str, value: Value) {
        self.mocks.insert(name.to_string(), value);
    }

    pub fn mock_get(&self, name: &str) -> Option<Value> {
        self.mocks.get(name).cloned()
    }

    pub fn mock_clear(&mut self) {
        self.mocks.clear();
    }

    /// Tag this VM's profiler samples (e.g. `worker-0`). Called by the
    /// scheduler before a worker job runs.
    pub fn set_profiler_tag(&mut self, tag: impl Into<String>) {
        self.profiler_tag = tag.into();
    }

    /// Start a fresh instrumented profile for subsequent calls and admissions.
    /// Already admitted worker jobs keep the profile they were given.
    pub fn enable_profiler(&mut self) {
        let profiler = Profiler::with_tag(self.profiler_tag.clone());
        if let Some(sink) = &self.analysis {
            sink.observe_profiler(&profiler);
        }
        self.profiler = Some(profiler);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn profile_for_worker(&self) -> Option<crate::profiler::SharedProfiler> {
        self.profiler.as_ref().map(Profiler::shared)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn attach_worker_profile(
        &mut self,
        index: usize,
        shared: Option<crate::profiler::SharedProfiler>,
    ) {
        self.profiler = shared.map(|shared| Profiler::attach(shared, format!("worker-{index}")));
    }

    pub fn profiler(&self) -> Option<&Profiler> {
        self.profiler.as_ref()
    }

    /// Attach a thread-safe analysis sink. Enables function profiling and
    /// publishes stack/heap snapshots while the program runs.
    pub fn attach_analysis(&mut self, sink: AnalysisSink) {
        self.analysis = Some(sink);
        self.enable_profiler();
    }

    /// A handle shared with a file watcher. The watcher publishes a newly
    /// checked program; only the restartable `Vm::run` entry may consume it at
    /// its own statement boundary. Nested and named host calls finish on their
    /// installed project. A successful swap restarts `main`.
    pub fn reload_slot(&self) -> ReloadSlot {
        self.reload_slot.clone()
    }

    pub fn publish_reload(slot: &ReloadSlot, program: Arc<CheckedProject>) {
        Self::publish_candidate(slot, PendingReload {
            program, policy: ReloadPolicy::Keep, commit_notice: None, archive_image: None,
        });
    }

    /// Offer a checked archive generation together with a line of CLI output
    /// to emit only if this exact generation commits at a safe point.
    pub fn publish_reload_with_notice(
        slot: &ReloadSlot,
        program: Arc<CheckedProject>,
        notice: String,
    ) {
        Self::publish_candidate(slot, PendingReload {
            program, policy: ReloadPolicy::Keep, commit_notice: Some(notice), archive_image: None,
        });
    }

    /// Offer a checked filesystem generation and its resolved module policy
    /// as one candidate. Policy expansion is rejected at installation.
    pub fn publish_source_reload(
        slot: &ReloadSlot,
        program: Arc<CheckedProject>,
        allowed: Option<BTreeSet<String>>,
    ) {
        Self::publish_source_reload_result(slot, program, allowed, None);
    }

    /// Opt into ordinary source-watch feedback, carried by this exact offer.
    /// Enqueue never reports an applied result.
    #[doc(hidden)]
    pub fn publish_source_reload_result(
        slot: &ReloadSlot,
        program: Arc<CheckedProject>,
        allowed: Option<BTreeSet<String>>,
        feedback: Option<SourceWatchAttempt>,
    ) {
        Self::publish_candidate(slot, PendingReload {
            program,
            policy: ReloadPolicy::SourceWatch {
                allowed, feedback,
                #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
                batch: None,
            },
            commit_notice: None, archive_image: None,
        });
    }

    /// Only a checked candidate from the explicit manual source watcher.
    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    #[doc(hidden)]
    pub fn publish_manual_source_reload(
        slot: &ReloadSlot,
        offer: crate::driver::ManualSourceOffer,
        feedback: Option<SourceWatchAttempt>,
    ) -> bool {
        let ticket = offer.ticket();
        let (marker, _queue_guard, build) = offer.into_parts();
        let displaced = {
            let Ok(mut pending) = slot.lock() else { return false; };
            pending.replace(PendingReload {
                program: build.program,
                policy: ReloadPolicy::SourceWatch {
                    allowed: build.allowed_modules, feedback, batch: Some((marker, ticket)),
                },
                commit_notice: None, archive_image: None,
            })
        };
        drop(displaced);
        true
    }

    /// Enqueue the actual observed archive even when it could already be
    /// installed. The offer must still supersede any older unconsumed slot.
    #[doc(hidden)]
    pub fn publish_observed_archive(
        slot: &ReloadSlot,
        archive: crate::wanglib::ObservedArchive,
        notice: String,
    ) {
        PendingReload::offer_archive(slot, archive, Some(notice));
    }

    /// Offer an exact NativePlugin observation for the explicit Rust owner.
    /// The owner VM, not the watcher, decides whether these bytes are live.
    #[doc(hidden)]
    pub fn publish_owned_observed_archive(
        slot: &ReloadSlot,
        archive: crate::wanglib::ObservedArchive,
    ) -> bool {
        PendingReload::offer_owned_archive(slot, archive)
    }

    fn publish_candidate(slot: &ReloadSlot, candidate: PendingReload) {
        if let Ok(mut pending) = slot.lock() {
            *pending = Some(candidate);
        }
    }

    fn take_pending_reload(&mut self) -> Option<PendingReload> {
        // The restart sentinel belongs only to `run_inner`. Replacing the
        // project from a nested or hosted call would abort an in-flight
        // request and could feed its checked operands to another generation.
        if self.publication_phase != PublicationPhase::RestartableMain || self.call_depth != 1 {
            return None;
        }
        self.reload_slot
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    #[inline]
    pub(crate) fn admit_builtin(
        &self,
        name: &str,
        module: usize,
        span: Span,
    ) -> Result<(), RuntimeError> {
        self.require_committed_effect(PublicationEffect::Builtin(name), module, span)?;
        // Execution-time backstop: the checked program's referenced module set
        // was already re-checked at load, but a narrowed policy installed after
        // load (or a future lazy/plugin admission) must still deny a disabled
        // namespace at call time. The open default (`None`) stays unrestricted.
        if let Some(allowed) = &self.allowed_modules {
            let root = name.split('.').next().unwrap_or(name);
            let token = crate::ffi::root_capability(root);
            if !allowed.contains(token) {
                return Err(RuntimeError::new(
                    module,
                    span,
                    format!("builtin module `{root}` is disabled by the project module policy"),
                )
                .with_code("E_MODULE_DENIED"));
            }
        }
        Ok(())
    }

    #[inline]
    fn activation_quarantined(&self) -> bool {
        #[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        { self.activation_gate.get() == protected_activation::Gate::Quarantined }
        #[cfg(not(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
        { false }
    }

    fn activation_requires_idle_guard(&self) -> bool {
        #[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        { self.activation_gate.get() != protected_activation::Gate::Idle }
        #[cfg(not(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
        { false }
    }

    fn quarantine_activation(&self) {
        #[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        self.activation_gate.set(protected_activation::Gate::Quarantined);
    }

    fn activation_unknown() -> Diagnostic {
        Diagnostic::error_code(None, Span::default(), "E_PROTECTED_ACTIVATION_UNKNOWN",
            "protected activation state is unresolved; the VM is quarantined")
    }

    fn require_committed_effect(
        &self,
        effect: PublicationEffect<'_>,
        module: usize,
        span: Span,
    ) -> Result<(), RuntimeError> {
        #[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if matches!(self.activation_gate.get(), protected_activation::Gate::Evaluating | protected_activation::Gate::Denied) {
            // Fail closed, rather than borrowing the normal hot blacklist.
            // These exact console calls are buffered by HotInitialization.
            if self.activation_gate.get() == protected_activation::Gate::Evaluating
                && self.publication_phase == PublicationPhase::HotInitialization
                && matches!(&effect, PublicationEffect::Builtin("Io.Print" | "Io.Println" | "Io.Eprintln"))
            {
                return Ok(());
            }
            self.activation_gate.set(protected_activation::Gate::Denied);
            return Err(RuntimeError::new(module, span, "effect is not allowed before protected activation")
                .with_code("E_PROTECTED_ACTIVATION_EFFECT"));
        }
        if self.publication_phase == PublicationPhase::OwnedArchiveInitialization
            && matches!(&effect, PublicationEffect::Worker)
        {
            let mut error = RuntimeError::new(module, span,
                "cannot start Wang work during owned archive initialization; launch it from main");
            error.diagnostic_code = Some("E_OWNED_ARCHIVE_INIT_WORKER");
            return Err(error);
        }
        if self.publication_phase != PublicationPhase::HotInitialization {
            return Ok(());
        }
        let (code, message) = match effect {
            #[cfg(not(target_arch = "wasm32"))]
            PublicationEffect::Builtin(name) if publishes_atomic_state(name) => (
                "E_HOT_RELOAD_UNCOMMITTED_SYNC",
                format!("cannot call `{name}` in an uncommitted hot initializer; call it after the replacement is installed"),
            ),
            PublicationEffect::Builtin(name) if requires_io_commit(name) => (
                "E_HOT_RELOAD_UNCOMMITTED_IO",
                format!("cannot call `{name}` in an uncommitted hot initializer; call it after the replacement is installed"),
            ),
            PublicationEffect::Builtin(_) => return Ok(()),
            PublicationEffect::Worker => (
                "E_HOT_RELOAD_UNCOMMITTED_TASK",
                "cannot start Wang work in an uncommitted hot initializer; launch it after the replacement is installed".into(),
            ),
            PublicationEffect::HostCallback(name) => (
                "E_HOT_RELOAD_UNCOMMITTED_HOST_CALL",
                format!("cannot call host function `{name}` in an uncommitted hot initializer; call it after the replacement is installed"),
            ),
            PublicationEffect::ForeignImport(name) => (
                "E_HOT_RELOAD_UNCOMMITTED_FOREIGN_CALL",
                format!("cannot call foreign function `{name}` in an uncommitted hot initializer; call it after the replacement is installed"),
            ),
        };
        let mut error = RuntimeError::new(module, span, message);
        error.diagnostic_code = Some(code);
        Err(error)
    }

    pub fn project(&self) -> Option<&Arc<CheckedProject>> {
        self.project.as_ref()
    }

    pub fn globals(&self) -> &HashMap<String, Value> {
        &self.globals
    }

    pub(crate) fn random_u64(&mut self) -> u64 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        x
    }

    pub(crate) fn random_f64(&mut self) -> f64 {
        (self.random_u64() >> 11) as f64 / ((1u64 << 53) as f64)
    }

    /// Load a checked project. Hot globals keep their previous values when the
    /// type still matches, which is what makes `wang run --watch` useful.
    pub fn load(
        &mut self,
        project: Arc<CheckedProject>,
        preserve_hot: bool,
    ) -> Result<(), Vec<Diagnostic>> {
        self.load_with_policy(project, preserve_hot, ReloadPolicy::Keep)
    }

    /// Install or replace an explicitly checked Rust hosted-source generation.
    /// Its authority is separate from ordinary, Embed and archive loading.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_hosted_sources(
        &mut self,
        source: crate::driver::HostedSources,
        preserve_hot: bool,
    ) -> Result<(), Vec<Diagnostic>> {
        self.load_with_policy(source.into_program(), preserve_hot, ReloadPolicy::HostedSource)
    }

    /// Install the first observed archive, pinning the image only after
    /// the ordinary cold installation succeeds.
    #[doc(hidden)]
    pub fn load_observed_archive(
        &mut self,
        archive: crate::wanglib::ObservedArchive,
    ) -> Result<(), Vec<Diagnostic>> {
        let (program, image) = archive.into_program();
        self.load_with_image(program, false, ReloadPolicy::Keep, Some(image))
    }

    /// Install the exact first observed image using owned cold admission.
    #[cfg(not(target_arch = "wasm32"))]
    #[doc(hidden)]
    pub fn load_owned_observed_archive(
        &mut self,
        archive: crate::wanglib::ObservedArchive,
    ) -> Result<(), LoadFailure> {
        self.load_owned_observed_archive_with_host(archive, None, None)
    }

    /// Observed owned archive admitted against the host project's module
    /// policy. The installed policy is the host/ceiling intersection; a
    /// denied module fails preflight with `E_MODULE_DENIED`.
    #[cfg(not(target_arch = "wasm32"))]
    #[doc(hidden)]
    pub fn load_owned_observed_archive_with_host(
        &mut self,
        archive: crate::wanglib::ObservedArchive,
        host_policy: Option<&crate::manifest::ModulePolicy>,
        profile: Option<&str>,
    ) -> Result<(), LoadFailure> {
        let package = archive.package().clone();
        package
            .check_host_admission(host_policy, profile)
            .map_err(|message| {
                LoadFailure::Preflight(vec![Diagnostic::error_code(
                    None, Span::default(), "E_MODULE_DENIED", message,
                )])
            })?;
        let policy = ReloadPolicy::Archive(package.host_admission_allowed(host_policy, profile));
        let (program, image) = archive.into_program();
        self.load_for_owned_archive_with_image(program, policy, Some(image))
    }

    #[doc(hidden)]
    pub fn load_for_embedding(&mut self, project: Arc<CheckedProject>) -> Result<(), LoadFailure> {
        self.load_staged(project, false, ReloadPolicy::Keep, PublicationPhase::ColdInitialization, None)
    }

    /// First install for the explicitly owned Rust archive runner; legacy
    /// host loading is deliberately not routed through this phase.
    #[cfg(not(target_arch = "wasm32"))]
    #[doc(hidden)]
    pub fn load_for_owned_archive(&mut self, project: Arc<CheckedProject>) -> Result<(), LoadFailure> {
        self.load_for_owned_archive_with_image(project, ReloadPolicy::Keep, None)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn load_for_owned_archive_with_image(
        &mut self,
        project: Arc<CheckedProject>,
        policy: ReloadPolicy,
        archive_image: Option<[u8; 32]>,
    ) -> Result<(), LoadFailure> {
        if self.project.is_some() || self.scheduler.is_some() || self.in_worker
            || self.call_depth != 0 || self.publication_phase != PublicationPhase::Idle
        {
            return Err(LoadFailure::Preflight(vec![Diagnostic::error_code(
                None, Span::default(), "E_OWNED_ARCHIVE_INIT_OWNER", "owned archive setup requires a fresh idle VM",
            )]));
        }
        self.load_staged(
            project, false, policy, PublicationPhase::OwnedArchiveInitialization, archive_image,
        )?;
        self.owned_archive_cold_installed = true;
        Ok(())
    }

    fn load_with_policy(
        &mut self,
        project: Arc<CheckedProject>,
        preserve_hot: bool,
        policy: ReloadPolicy,
    ) -> Result<(), Vec<Diagnostic>> {
        self.load_with_image(project, preserve_hot, policy, None)
    }

    fn load_with_image(
        &mut self,
        project: Arc<CheckedProject>,
        preserve_hot: bool,
        policy: ReloadPolicy,
        archive_image: Option<[u8; 32]>,
    ) -> Result<(), Vec<Diagnostic>> {
        self.load_with_image_committing(project, preserve_hot, policy, archive_image, || {})
    }

    fn load_with_image_committing(
        &mut self,
        project: Arc<CheckedProject>,
        preserve_hot: bool,
        policy: ReloadPolicy,
        archive_image: Option<[u8; 32]>,
        commit: impl FnOnce(),
    ) -> Result<(), Vec<Diagnostic>> {
        self.load_staged_committing(
            project, preserve_hot, policy, PublicationPhase::ColdInitialization, archive_image, commit,
        ).map_err(|failure| match failure {
            LoadFailure::Preflight(diags) | LoadFailure::Initialization(diags) => diags,
        })
    }

    fn prepare_globals(
        &self,
        project: &CheckedProject,
        preserve_hot: bool,
        policy: &ReloadPolicy,
    ) -> Result<PreparedGlobals, Vec<Diagnostic>> {
        self.prepare_globals_speculative(project, preserve_hot, policy, false)
    }

    fn prepare_globals_speculative(
        &self,
        project: &CheckedProject,
        preserve_hot: bool,
        policy: &ReloadPolicy,
        protected: bool,
    ) -> Result<PreparedGlobals, Vec<Diagnostic>> {
        if !project.is_hosted_source_only() && project.has_direct_value_struct_globals() {
            return Err(vec![Diagnostic::error_code(
                None, Span::default(), "E_HOSTED_SOURCE_ADMISSION",
                "global value structs require checked hosted-source authority",
            )]);
        }
        #[cfg(target_arch = "wasm32")]
        if project.uses_resumable_tasks() {
            return Err(vec![Diagnostic::error_code(
                None, Span::default(), "E_TASK_RESUME_TARGET",
                "Task.LaunchResumable is not supported by the single-threaded WebAssembly runtime",
            )]);
        }
        if preserve_hot && (project.uses_resumable_tasks()
            || self.project.as_deref().is_some_and(CheckedProject::uses_resumable_tasks))
        {
            return Err(vec![Diagnostic::error_code(
                None, Span::default(), "E_TASK_RESUME_TARGET",
                "Task.LaunchResumable does not support hot reload",
            )]);
        }
        if project.uses_deadline_tasks()
            && !cfg!(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))
        {
            return Err(vec![Diagnostic::error_code(
                None, Span::default(), "E_TASK_DEADLINE_TARGET",
                "Task.AfterMs requires the Windows x64 MSVC VM",
            )]);
        }
        if preserve_hot && (project.uses_deadline_tasks()
            || self.project.as_deref().is_some_and(CheckedProject::uses_deadline_tasks))
        {
            return Err(vec![Diagnostic::error_code(
                None, Span::default(), "E_TASK_DEADLINE_TARGET",
                "Task.AfterMs does not support hot reload",
            )]);
        }
        if project.uses_channel_pair_select()
            && !cfg!(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))
        {
            return Err(vec![Diagnostic::error_code(
                None, Span::default(), "E_CHANNEL_SELECT_TARGET",
                "Channel.Select requires the Windows x64 MSVC VM",
            )]);
        }
        if preserve_hot && (project.uses_channel_pair_select()
            || self.project.as_deref().is_some_and(CheckedProject::uses_channel_pair_select))
        {
            return Err(vec![Diagnostic::error_code(
                None, Span::default(), "E_CHANNEL_SELECT_TARGET",
                "Channel.Select does not support hot reload",
            )]);
        }
        // Check before migrating state or evaluating any initializer.
        if let Some(allowed) = policy.preflight(&self.allowed_modules)? {
            let denied: Vec<_> = referenced_modules(project)
                .into_iter()
                .filter(|module| !allowed.contains(module))
                .collect();
            if !denied.is_empty() {
                return Err(vec![Diagnostic::error_code(
                    None,
                    Span::default(),
                    "E_MODULE_DENIED",
                    format!(
                        "runtime module capability violation: module(s) {} are not allowed",
                        denied.join(", ")
                    ),
                )]);
            }
        }
        // Stage the complete schema before installing any part of it. Module
        // indices can change when an import is added or reordered.
        let mut globals = HashMap::new();
        let mut preserved_keys = BTreeSet::new();
        let mut dropped = Vec::new();
        if let Some(previous) = self.project.as_deref().filter(|_| preserve_hot) {
            let schemas = crate::hot_schema::preflight(previous, project)
                .map_err(|diagnostic| vec![diagnostic])?;
            let source_watch_lists = matches!(policy, ReloadPolicy::SourceWatch { .. })
                && self.installed_archive_image.is_none();
            let mut migration = HotMigration::new(previous, project, schemas, source_watch_lists);
            let mut sources = HashMap::new();
            for global in previous.globals_in_initialization_order().filter(|g| g.hot) {
                let owner = migration.schemas.modules.old[global.module];
                sources.insert((owner, global.name.as_str()), global);
            }
            if protected {
                // Match the exact old/new common hot slots and the live value
                // used below, before even registering aliases for migration.
                // A cloned handle/opaque envelope is not detached backing.
                for global in project.globals_in_initialization_order().filter(|g| g.hot) {
                    let owner = migration.schemas.modules.new[global.module];
                    let Some(prior) = sources.get(&(owner, global.name.as_str())) else { continue };
                    let Some(value) = self.globals.get(&prior.key) else { continue };
                    let immutable = prior.ty == global.ty && matches!((&global.ty, value),
                        (Type::Bool, Value::Bool(_)) | (Type::Str, Value::Str(_))
                        | (Type::Int(_), Value::Int(_)) | (Type::UInt(_), Value::UInt(_))
                        | (Type::Float(_), Value::Float(_)));
                    if !immutable {
                        return Err(vec![Diagnostic::error_code(
                            Some(project.modules[global.module].source.clone()), global.span,
                            "E_PROTECTED_ACTIVATION_HOT_VALUE",
                            "protected activation preserves only exact immutable scalar or string hot values",
                        )]);
                    }
                }
            }
            // Record only direct owners selected by the same hot slot pairing.
            // Do not depend on whether an observer or owner is declared first.
            for global in project.globals_in_initialization_order().filter(|g| g.hot) {
                let arena = global.ty == Type::Arena;
                if !arena && !matches!(&global.ty, Type::Rc(t) if matches!(t.as_ref(), Type::Struct(_))) {
                    continue;
                }
                let owner = migration.schemas.modules.new[global.module];
                let Some(prior) = sources.get(&(owner, global.name.as_str())) else { continue };
                if prior.ty == global.ty {
                    if let Some(value) = self.globals.get(&prior.key) {
                        if arena {
                            migration.arena_owners.note(value);
                        } else {
                            migration.class_owners.note(&global.ty, value);
                        }
                    }
                }
            }
            // Migration stops at the first conflict. Use the same candidate
            // order as cold initialization, not the globals lookup table.
            for global in project.globals_in_initialization_order().filter(|g| g.hot) {
                let owner = migration.schemas.modules.new[global.module];
                let identity = (owner, global.name.as_str());
                let Some(prior) = sources.get(&identity) else { continue };
                let Some(value) = self.globals.get(&prior.key) else { continue };
                let staged = match (&prior.ty, &global.ty, value) {
                    (Type::Fn(..), Type::Fn(..), Value::Fn(target)) => migration.schemas
                        .rebind_local_function(previous, project, prior, global, target)
                        .ok_or_else(|| format!(
                            "`{}`: cannot rebind hot function to the same checked local declaration; load cold",
                            global.name,
                        )),
                    (Type::Struct(from), Type::Struct(to), Value::Record(bits)) => {
                        if matches!(policy, ReloadPolicy::HostedSource)
                            && previous.is_hosted_source_only()
                            && project.is_hosted_source_only()
                            && migration.schemas.keeps_direct_pod(previous, project, from, to, bits)
                        {
                            Ok(Value::Record(*bits))
                        } else {
                            Err(format!(
                                "`{}`: hot value record has no unchanged local flat POD or one-level nested POD layout; load cold",
                                global.name,
                            ))
                        }
                    }
                    _ => migration.migrate_hot_value(&prior.ty, &global.ty, value, &global.name, 0),
                };
                let migrated = staged.map_err(|message| {
                    vec![Diagnostic::error_code(
                        Some(project.modules[global.module].source.clone()),
                        global.span,
                        "E_HOT_SCHEMA_INCOMPATIBLE",
                        message,
                    )]
                })?;
                globals.insert(global.key.clone(), migrated);
                preserved_keys.insert(global.key.clone());
            }
            dropped = migration.dropped;
        }
        for global in project.globals_in_initialization_order() {
            globals.entry(global.key.clone()).or_insert_with(|| default_value(&global.ty));
        }

        Ok(PreparedGlobals { globals, preserved_keys, dropped })
    }

    fn load_staged(
        &mut self,
        project: Arc<CheckedProject>,
        preserve_hot: bool,
        policy: ReloadPolicy,
        cold_phase: PublicationPhase,
        archive_image: Option<[u8; 32]>,
    ) -> Result<(), LoadFailure> {
        self.load_staged_committing(project, preserve_hot, policy, cold_phase, archive_image, || {})
    }

    fn load_staged_committing(
        &mut self,
        project: Arc<CheckedProject>,
        preserve_hot: bool,
        policy: ReloadPolicy,
        cold_phase: PublicationPhase,
        archive_image: Option<[u8; 32]>,
        commit: impl FnOnce(),
    ) -> Result<(), LoadFailure> {
        self.load_staged_before_publish(
            project, preserve_hot, policy, cold_phase, archive_image, None, || Ok(()), commit,
        )
    }

    // The ordinary route supplies an infallible no-op before publication, and
    // keeps its old post-publication commit hook (the session-only mailbox).
    fn load_staged_before_publish(
        &mut self,
        project: Arc<CheckedProject>,
        preserve_hot: bool,
        policy: ReloadPolicy,
        cold_phase: PublicationPhase,
        archive_image: Option<[u8; 32]>,
        protected_sequence: Option<std::num::NonZeroU64>,
        before_publish: impl FnOnce() -> Result<(), (Diagnostic, bool)>,
        commit: impl FnOnce(),
    ) -> Result<(), LoadFailure> {
        if self.activation_quarantined() || (protected_sequence.is_none() && self.activation_requires_idle_guard()) {
            return Err(LoadFailure::Preflight(vec![Self::activation_unknown()]));
        }
        let protective_init = protected_sequence.is_some();
        let hosted = matches!(&policy, ReloadPolicy::HostedSource);
        if hosted != project.is_hosted_source_only()
            || self.project.as_ref().is_some_and(|old| old.is_hosted_source_only() != hosted)
            || (hosted && (archive_image.is_some() || protective_init || self.call_depth != 0
                || self.publication_phase != PublicationPhase::Idle))
        {
            return Err(LoadFailure::Preflight(vec![Diagnostic::error_code(
                None, Span::default(), "E_HOSTED_SOURCE_ADMISSION",
                "hosted-source VM programs require an idle hosted-source owner and cannot be installed through ordinary or archive loading",
            )]));
        }
        #[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if !protective_init && self.protected_sequence.is_some() {
            return Err(LoadFailure::Preflight(vec![Diagnostic::error_code(
                None, Span::default(), "E_PROTECTED_ACTIVATION_OWNER",
                "ordinary loads cannot replace a VM with a pinned protected release sequence",
            )]));
        }
        if project.uses_typed_tasks() {
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            let admitted = !preserve_hot && self.project.is_none()
                && self.typed_task.as_ref().is_some_and(|grant| grant.matches(&project));
            #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
            let admitted = false;
            if !admitted {
                return Err(LoadFailure::Preflight(vec![Diagnostic::error_code(
                    None, Span::default(), "E_TYPED_TASK_EXECUTOR",
                    "typed task requires a sealed fresh source root",
                )]));
            }
        }
        let prepared = if protective_init {
            self.prepare_globals_speculative(&project, preserve_hot, &policy, true)
        } else {
            self.prepare_globals(&project, preserve_hot, &policy)
        };
        let PreparedGlobals { globals, preserved_keys, dropped } =
            prepared.map_err(LoadFailure::Preflight)?;

        let old_policy = match policy {
            ReloadPolicy::Keep | ReloadPolicy::HostedSource => None,
            ReloadPolicy::Source(next) | ReloadPolicy::SourceWatch { allowed: next, .. }
            | ReloadPolicy::Archive(next) | ReloadPolicy::EmbedArchive(next)
            | ReloadPolicy::HostedArchive(next)
                => Some(std::mem::replace(&mut self.allowed_modules, next)),
        };
        let old_project = self.project.replace(project.clone());
        let old_globals = std::mem::replace(&mut self.globals, globals);
        let old_rng = self.rng_state;
        #[cfg(target_arch = "wasm32")]
        let old_coroutines = std::mem::take(&mut self.coroutines);
        let previous_phase = self.publication_phase;
        self.publication_phase = if preserve_hot && old_project.is_some() {
            PublicationPhase::HotInitialization
        } else {
            cold_phase
        };
        let candidate_arenas = (self.publication_phase == PublicationPhase::HotInitialization)
            .then(hot_arenas::CandidateArenas::default);
        let previous_candidate_arenas = std::mem::replace(&mut self.candidate_arenas, candidate_arenas);
        // Only this stack frame owns provisional bytes. If a Rust host
        // unwinds through a candidate, its output cannot outlive that frame.
        let candidate_console = (self.publication_phase == PublicationPhase::HotInitialization)
            .then(hot_console::CandidateConsole::begin);
        let previous_console = std::mem::replace(
            &mut self.candidate_console,
            candidate_console.as_ref().map(Rc::downgrade),
        );

        // At an idle Rust-owner boundary, an ordinary host builtin may
        // unwind out of an initializer (including through a checked helper).
        // Keep the owner's scratch apart until the speculative work returns.
        // An active main or analysis sink has an outer stack not owned here.
        let unwindable_hot = cfg!(panic = "unwind") && !protective_init && !hosted
            && self.publication_phase == PublicationPhase::HotInitialization
            && previous_phase == PublicationPhase::Idle
            && self.call_depth == 0 && self.analysis.is_none();
        let prior_scratch = unwindable_hot.then(|| (
            std::mem::take(&mut self.register_words),
            std::mem::take(&mut self.packed_local_words),
            std::mem::take(&mut self.packed_lists),
            std::mem::take(&mut self.dense_list),
        ));

        let mut initialize = || {
            for global in project.globals_in_initialization_order() {
                if preserved_keys.contains(&global.key) {
                    continue;
                }
                let Some(init) = &global.init else {
                    continue;
                };
                let mut scopes = Vec::new();
                match self.eval(global.module, &mut scopes, init) {
                    Ok(value) => { self.globals.insert(global.key.clone(), value); }
                    Err(mut err) => {
                        if self.globals.get(&global.key).is_some() {
                            err.message = format!(
                                "failed to initialize global `{}`: {}", global.name, err.message,
                            );
                        }
                        return Err((err.diagnostic(project.as_ref()), false));
                    }
                }
            }
            Ok(())
        };
        let initialized = if protective_init {
            // A panic is not a Wang catchable initializer error. Keep custody
            // of the old state on this frame and quarantine conservatively.
            Ok(std::panic::catch_unwind(std::panic::AssertUnwindSafe(initialize))
                .unwrap_or_else(|_| Err((Self::activation_unknown(), true))))
        } else if unwindable_hot {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(initialize))
        } else {
            Ok(initialize())
        };
        if let Some((register_words, packed_local_words, packed_lists, dense_list)) = prior_scratch {
            self.register_words = register_words;
            self.packed_local_words = packed_local_words;
            self.packed_lists = packed_lists;
            self.dense_list = dense_list;
            if initialized.is_err() {
                // Unwound candidate calls may not have decremented their depth.
                self.call_depth = 0;
            }
        }
        enum PrepublishFailure {
            Rejected(Diagnostic, bool),
            HostUnwind(Box<dyn std::any::Any + Send>),
        }
        let failure = match initialized {
            Ok(checked) => checked.and_then(|()| {
                #[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                if self.activation_gate.get() == protected_activation::Gate::Denied {
                    return Err((Diagnostic::error_code(None, Span::default(), "E_PROTECTED_ACTIVATION_EFFECT",
                        "protected initializer attempted a prohibited effect"), false));
                }
                before_publish()
            }).err().map(|(diagnostic, uncertain)| PrepublishFailure::Rejected(diagnostic, uncertain)),
            Err(payload) => Some(PrepublishFailure::HostUnwind(payload)),
        };
        if let Some(failure) = failure {
            self.candidate_console = previous_console;
            drop(candidate_console);
            self.project = old_project;
            self.globals = old_globals;
            if let Some(previous) = old_policy {
                self.allowed_modules = previous;
            }
            self.rng_state = old_rng;
            self.candidate_arenas = previous_candidate_arenas;
            self.publication_phase = previous_phase;
            #[cfg(target_arch = "wasm32")]
            { self.coroutines = old_coroutines; }
            let (diagnostic, uncertain) = match failure {
                PrepublishFailure::Rejected(diagnostic, uncertain) => (diagnostic, uncertain),
                // Restore VM state without pretending to undo effects outside
                // it or swallowing the host's original panic.
                PrepublishFailure::HostUnwind(payload) => std::panic::resume_unwind(payload),
            };
            if uncertain {
                self.quarantine_activation();
            }
            return Err(LoadFailure::Initialization(vec![diagnostic]));
        }
        self.candidate_arenas = previous_candidate_arenas;
        self.candidate_console = previous_console;
        let committed_console = candidate_console.map(|console| console.take());
        self.publication_phase = previous_phase;
        // Publish the exact archive identity with the new state, before any
        // post-commit host callback. Earlier failures leave the old stamp alone.
        self.installed_archive_image = archive_image;
        #[cfg(not(target_arch = "wasm32"))]
        if !preserve_hot {
            self.owned_archive_cold_installed = false;
        }
        self.reload_count += u64::from(old_project.is_some());
        #[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if let Some(sequence) = protected_sequence {
            self.protected_sequence = Some(sequence);
            self.activation_gate.set(protected_activation::Gate::Idle);
        }
        commit();
        // The committed VM no longer needs either old owner. A running
        // frame or worker can still retain its own generation independently.
        drop(old_globals);
        drop(old_project);
        if let Some(console) = committed_console {
            console.publish(&mut self.host);
        }
        for name in dropped {
            eprintln!("[wang] hot-swap: dropped field {}", name);
        }
        Ok(())
    }

    /// Load for a one-shot analysis report. A checked initializer failure is
    /// already a runtime outcome; a preflight rejection is not.
    #[doc(hidden)]
    pub fn load_for_analysis(&mut self, project: Arc<CheckedProject>) -> Result<(), LoadFailure> {
        let loaded = self.load_staged(
            project, false, ReloadPolicy::Keep, PublicationPhase::ColdInitialization, None,
        );
        if let Err(LoadFailure::Initialization(diags)) = &loaded {
            self.finish_analysis(Err(diags));
        }
        loaded
    }

    pub fn run(&mut self) -> Result<i32, Vec<Diagnostic>> {
        if self.activation_requires_idle_guard() {
            return Err(vec![Self::activation_unknown()]);
        }
        #[cfg(not(target_arch = "wasm32"))]
        { self.owned_archive_cold_installed = false; }
        if let Some(sink) = &self.analysis {
            sink.set_heap(crate::value::heap_live_count());
        }
        let result = self.run_inner().and_then(|outcome| match outcome {
            OwnedArchiveRunOutcome::Exited(code) => Ok(code),
            OwnedArchiveRunOutcome::StoppedByOwner => Err(vec![Diagnostic::error_plain(
                "owner stop was observed outside the controlled archive entry",
            )]),
        });
        self.finish_analysis(result.as_ref().copied().map_err(Vec::as_slice));
        result
    }

    fn finish_analysis(&self, result: Result<i32, &[Diagnostic]>) {
        let Some(sink) = &self.analysis else { return; };
        let elapsed_ms = self.profiler.as_ref()
            .map(|profiler| profiler.elapsed().as_secs_f64() * 1000.0)
            .unwrap_or_default();
        let profile = self.profiler.as_ref()
            .map(|profiler| profiler.report())
            .unwrap_or_default();
        let (status, exit_code, message, detail) = match result {
            Ok(code) => ("exited", Some(i64::from(code)), None, None),
            Err(diags) => (
                "error", None, diags.first().map(|diag| diag.message.clone()),
                Some(crate::source::render_diagnostics(diags)),
            ),
        };
        sink.finish(status, exit_code, message, detail, elapsed_ms, profile);
    }

    /// Run the explicitly installed owned root, observing stop only at its restart boundary.
    /// A stopped root still drains its accepted finite work before returning.
    #[cfg(not(target_arch = "wasm32"))]
    #[doc(hidden)]
    pub fn run_owned_archive_until(
        &mut self, stop: &OwnedArchiveStop,
    ) -> Result<OwnedArchiveRunOutcome, Vec<Diagnostic>> {
        if self.activation_requires_idle_guard() {
            return Err(vec![Self::activation_unknown()]);
        }
        if !self.owned_archive_cold_installed || self.in_worker || self.call_depth != 0
            || self.publication_phase != PublicationPhase::Idle || self.scheduler.is_some()
            || self.owned_archive_stop.is_some()
        {
            return Err(vec![Diagnostic::error_code(None, Span::default(),
                "E_OWNED_ARCHIVE_RUN_OWNER", "controlled archive run requires the fresh owned installation")]);
        }
        self.owned_archive_cold_installed = false;
        self.owned_archive_stop = Some(stop.clone());
        let result = self.run_inner();
        self.owned_archive_stop = None;
        result
    }

    // A checked library is a valid hosted project, not necessarily a runnable
    // application. Resolve without touching the host or installing a generation.
    fn run_entry(project: &CheckedProject) -> Result<&FnDef, Diagnostic> {
        let file = || project.modules.get(project.entry).map(|m| m.source.clone());
        let key = project.main_key().ok_or_else(|| {
            Diagnostic::error(file(), Span::default(), "no `fn main()` found in the entry module")
        })?;
        let entry = project.functions.get(&key).ok_or_else(|| {
            Diagnostic::error_plain("internal error: main function is missing")
        })?;
        match entry.params.as_slice() {
            [] => Ok(entry),
            [(_, Type::Array(element))] if **element == Type::Str => Ok(entry),
            _ => Err(Diagnostic::error(
                file(),
                entry.span,
                "`main` must take zero parameters or one `[string]` parameter",
            )),
        }
    }

    fn invoke_main(&mut self, entry: &FnDef, phase: PublicationPhase) -> Result<Value, RuntimeError> {
        let args = if entry.params.is_empty() {
            Vec::new()
        } else {
            vec![Value::array(
                self.host.args().into_iter().map(Value::str).collect::<Vec<_>>(),
            )]
        };
        let previous_phase = std::mem::replace(&mut self.publication_phase, phase);
        let outcome = self.call_function(entry.module, &entry.name, args, Span::default());
        self.publication_phase = previous_phase;
        outcome
    }

    fn finish_main_success(&mut self, value: Value) -> i32 {
        // Preserve the successful wait before projecting the entry status.
        self.join_coroutines();
        match value {
            Value::Int(code) => code as i32,
            Value::UInt(code) => code as i32,
            // Match the native Bool status only for a checked Bool entry,
            // not a Bool value returned by an erased or specialized entry.
            Value::Bool(flag) if self.project.as_ref().is_some_and(|project| {
                !project.is_hosted_source_only()
                    && !project.uses_typed_tasks()
                    && project.main_key()
                        .and_then(|key| project.functions.get(&key))
                        .is_some_and(|entry| entry.ret == Type::Bool)
            }) => i32::from(flag),
            _ => 0,
        }
    }

    fn run_inner(&mut self) -> Result<OwnedArchiveRunOutcome, Vec<Diagnostic>> {
        if self.activation_requires_idle_guard() {
            return Err(vec![Self::activation_unknown()]);
        }
        loop {
            let Some(project) = self.project.clone() else {
                return Err(vec![Diagnostic::error_plain("no program loaded")]);
            };
            let entry = Self::run_entry(&project).map_err(|error| vec![error])?;
            match self.invoke_main(entry, PublicationPhase::RestartableMain) {
                Ok(value) => return Ok(OwnedArchiveRunOutcome::Exited(self.finish_main_success(value))),
                Err(err) if err.stopped_by_archive_owner => {
                    self.join_coroutines();
                    return Ok(OwnedArchiveRunOutcome::StoppedByOwner);
                }
                Err(err) if err.reload => {
                    // A watcher published a new program at a safe point.
                    // `main` restarts below against the swapped-in project.
                    continue;
                }
                Err(err) => {
                    self.join_coroutines();
                    return Err(vec![err.diagnostic(&project)]);
                }
            }
        }
    }

    pub fn run_function(
        &mut self,
        module: usize,
        name: &str,
        args: Vec<Value>,
    ) -> Result<Value, Vec<Diagnostic>> {
        if self.activation_requires_idle_guard() {
            return Err(vec![Self::activation_unknown()]);
        }
        #[cfg(not(target_arch = "wasm32"))]
        { self.owned_archive_cold_installed = false; }
        let Some(project) = self.project.clone() else {
            return Err(vec![Diagnostic::error_plain("no program loaded")]);
        };
        if args.iter().any(|value| matches!(value, Value::PayloadEnum(..)))
            || project.functions.get(&format!("m{module}::{name}")).is_some_and(FnDef::has_payload_signature)
        {
            return Err(vec![Diagnostic::error_plain("named payload enum signatures require a checked Wang source call")]);
        }
        match self.call_function(module, name, args, Span::default()) {
            Ok(value) => {
                self.join_coroutines();
                Ok(value)
            }
            Err(err) => {
                self.join_coroutines();
                Err(vec![err.diagnostic(&project)])
            }
        }
    }

    /// 加载一个 `wanglib/2` 模块（字节流）。重复加载同一镜像会按代际改绑方法槽。
    pub fn load_hybrid_module(
        &mut self,
        bytes: &[u8],
    ) -> Result<crate::hybrid::vm::LoadSummary, RuntimeError> {
        self.hybrid.load(bytes).map_err(hybrid_err)
    }

    /// 热更：重新加载 `wanglib/2` 模块，方法槽表改绑到新代代码；旧代库归档保留。
    pub fn reload_hybrid_module(
        &mut self,
        bytes: &[u8],
    ) -> Result<crate::hybrid::vm::LoadSummary, RuntimeError> {
        self.hybrid.load(bytes).map_err(hybrid_err)
    }

    /// 按导出名调用已加载 hybrid 模块的导出方法。
    pub fn call_hybrid_export(
        &mut self,
        name: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeError> {
        let bc_args = self
            .to_bc_values(args)?;
        let result = self.hybrid.call_export(name, &bc_args).map_err(hybrid_err)?;
        Ok(self.from_bc_value(result))
    }

    /// 按方法槽句柄调用已加载 hybrid 模块的方法（当前代库优先，归档旧代库兜底）。
    pub fn call_hybrid_method(
        &mut self,
        handle: crate::hybrid::abi::MethodHandle,
        args: &[Value],
    ) -> Result<Value, RuntimeError> {
        let bc_args = self.to_bc_values(args)?;
        let result = self
            .hybrid
            .call_method_global(handle, &bc_args)
            .map_err(hybrid_err)?;
        Ok(self.from_bc_value(result))
    }

    /// 当前已注册的 hybrid 导出名。
    pub fn hybrid_exports(&self) -> Vec<String> {
        self.hybrid.export_names()
    }

    /// 当前跨边界句柄表存活句柄数（诊断 / 测试用）。
    pub fn hybrid_handle_count(&self) -> usize {
        self.hybrid.handle_count()
    }

    fn join_coroutines(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.in_worker {
                return;
            }
            if let Some(scheduler) = &self.scheduler {
                scheduler.queue().wait();
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.drain_coroutines();
        }
    }

    /// Consume an idle top-level VM and join its own native scheduler workers.
    ///
    /// Previously accepted work, including descendants, must finish normally;
    /// this method neither cancels it nor imposes a call deadline. `None`
    /// means this VM did not own a terminal worker boundary. This does not
    /// attest external service, callback, foreign library or caller TLS exit.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn finish_owned_workers(mut self) -> Option<OwnedWorkerShutdown> {
        use crate::scheduler::SchedulerBinding;
        if self.in_worker || self.call_depth != 0 || self.publication_phase != PublicationPhase::Idle {
            return None;
        }
        match self.scheduler.take() {
            None => Some(OwnedWorkerShutdown::default()),
            Some(SchedulerBinding::Attached(_)) => None,
            Some(SchedulerBinding::Owned(owner)) => {
                owner.finish().map(|(joined, panicked)| OwnedWorkerShutdown { joined, panicked })
            }
        }
    }

    /// Run deferred WebAssembly `go` tasks on the only available thread.
    /// `time.sleep_ms` and `thread.yield_now()` call this at cooperative
    /// yield points; `run`/`run_function` also drain at exit.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn drain_coroutines(&mut self) {
        if self.coroutine_running {
            return;
        }
        self.coroutine_running = true;
        while let Some(task) = self.coroutines.pop_front() {
            let previous_task = self.current_task;
            self.current_task = task.task_id;
            let previous_fallible = self.fallible_task;
            self.fallible_task = task.fallible;
            let previous_cancel = self.cancel_flag.clone();
            self.cancel_flag = task.cancel.clone();
            if let Err(diagnostics) = self.run_function(task.module, &task.name, task.args) {
                let cancelled = task
                    .cancel
                    .as_ref()
                    .is_some_and(|flag| flag.is_cancelled());
                if !cancelled {
                    for diagnostic in diagnostics {
                        if diagnostic.code.as_deref() == Some("E_TASK_PANIC") { continue; }
                        let line = format!(
                            "[wang] coroutine `{}` failed: {}\n",
                            task.name, diagnostic.message
                        );
                        self.host().eprint(&line);
                    }
                }
            }
            self.cancel_flag = previous_cancel;
            self.current_task = previous_task;
            self.fallible_task = previous_fallible;
            if let Some(id) = task.task_id {
                crate::builtins::task_finish(id);
            }
        }
        self.coroutine_running = false;
    }

    pub(crate) fn call_function(
        &mut self,
        module: usize,
        name: &str,
        args: Vec<Value>,
        call_span: Span,
    ) -> Result<Value, RuntimeError> {
        self.invoke_function(module, name, args, call_span, false)
    }

    fn invoke_function(
        &mut self,
        module: usize,
        name: &str,
        args: Vec<Value>,
        call_span: Span,
        checked_direct_call: bool,
    ) -> Result<Value, RuntimeError> {
        let key = format!("m{}::{}", module, name);
        let project = self.project.clone();
        let f = project.as_ref().and_then(|p| p.functions.get(&key)).ok_or_else(|| {
            RuntimeError::new(module, call_span, format!("unknown function `{}`", name))
        })?;
        self.invoke_resolved_function(f, module, args, call_span, checked_direct_call)
    }

    fn invoke_resolved_function(
        &mut self,
        f: &FnDef,
        module: usize,
        args: Vec<Value>,
        call_span: Span,
        checked_direct_call: bool,
    ) -> Result<Value, RuntimeError> {
        self.invoke_resolved_with_caller(f, module, args, call_span, checked_direct_call, None)
    }

    fn invoke_resolved_with_caller(
        &mut self,
        f: &FnDef,
        module: usize,
        args: Vec<Value>,
        call_span: Span,
        checked_direct_call: bool,
        caller: Option<CallerAwaitRoots<'_>>,
    ) -> Result<Value, RuntimeError> {
        if self.project.as_ref().and_then(|p| p.continuation(&f.key))
            .is_some_and(|plan| plan.deadline_start.is_some())
        {
            return Err(RuntimeError::new(module, call_span, "locally produced deadline worker is continuation-only"));
        }
        if f.is_specialization_template() || (f.generic_instance.is_some() && !checked_direct_call) {
            return Err(RuntimeError::new(module, call_span,
                "specialized generic functions require a direct checked call"));
        }
        if !checked_direct_call && f.has_payload_signature() {
            return Err(RuntimeError::new(module, call_span,
                "named payload enum signatures require a checked Wang source call"));
        }
        if !f.take_params.is_empty() && !checked_direct_call {
            return Err(RuntimeError::new(module, call_span,
                "host or indirect calls cannot invoke a function with take parameters"));
        }
        if !f.mutable_params.is_empty() && !checked_direct_call {
            return Err(RuntimeError::new(module, call_span,
                "host or indirect calls cannot invoke a function with var parameters"));
        }
        if !checked_direct_call && std::iter::once(&f.ret).chain(f.params.iter().map(|(_, ty)| ty))
            .any(|ty| ty.owns_rc_handle())
        {
            return Err(RuntimeError::new(module, call_span,
                "Option<rc<int64>> requires a direct checked Wang call"));
        }
        if f.is_extern {
            // Execution-time backstop for the host boundary: a narrowed policy
            // that omitted `Ffi` must deny the extern even if it reached this
            // call site (the open default `None` stays unrestricted).
            if self.allowed_modules.as_ref().is_some_and(|allowed| {
                !allowed.contains(crate::ffi::FFI_CAPABILITY)
            }) {
                let what = if f.dll.is_some() { "foreign library import" } else { "extern host callback" };
                return Err(RuntimeError::new(
                    f.module,
                    call_span,
                    format!("{what} `{}` is disabled by the project module policy", f.name),
                )
                .with_code("E_MODULE_DENIED"));
            }
            if f.dll.is_some() {
                // Even binding the export may run dynamic-library code.
                self.require_committed_effect(
                    PublicationEffect::ForeignImport(&f.name), f.module, f.span,
                )?;
                return crate::ffi::call_dll(f, &args, call_span);
            }
            // The declaration span is in the target module even for an imported call.
            self.require_committed_effect(PublicationEffect::HostCallback(&f.name), module, f.span)?;
            return self
                .host
                .call_extern_checked(&f.name, &args, &f.ret)
                .map_err(|e| RuntimeError::new(module, call_span, e));
        }
        if f.body.is_none() {
            return Err(RuntimeError::new(
                module,
                call_span,
                format!("function `{}` has no body", f.name),
            ));
        }
        self.with_named_call(f, module, call_span, |vm| vm.invoke(f, args, None, caller))
    }

    fn with_named_call<T>(
        &mut self,
        f: &FnDef,
        module: usize,
        call_span: Span,
        invoke: impl FnOnce(&mut Self) -> Result<T, RuntimeError>,
    ) -> Result<T, RuntimeError> {
        if self.call_depth >= MAX_CALL_DEPTH {
            return Err(RuntimeError::new(
                module,
                call_span,
                "maximum call depth exceeded (possible infinite recursion)",
            ));
        }
        self.call_depth += 1;
        let result = invoke(self);
        self.call_depth -= 1;
        match result {
            Ok(value) => Ok(value),
            Err(mut err) => {
                err.trace.push(TraceFrame {
                    function: f.name.clone(),
                    module,
                    span: call_span,
                });
                Err(err)
            }
        }
    }

    fn call_method(
        &mut self,
        key: &str,
        receiver: Value,
        args: Vec<Value>,
        call_span: Span,
    ) -> Result<Value, RuntimeError> {
        let project = self.project.clone();
        let f = project.as_ref().and_then(|p| p.functions.get(key)).ok_or_else(|| {
                RuntimeError::new(0, call_span, format!("unknown method `{}`", key))
            })?;
        if f.is_specialization_template() {
            return Err(RuntimeError::new(f.module, call_span,
                "specialized generic methods require a direct checked call"));
        }
        self.with_named_call(f, f.module, call_span, |vm| vm.invoke(f, args, Some(receiver), None))
    }

    fn invoke(
        &mut self,
        f: &FnDef,
        args: Vec<Value>,
        receiver: Option<Value>,
        caller: Option<CallerAwaitRoots<'_>>,
    ) -> Result<Value, RuntimeError> {
        let program = if receiver.is_none() && caller.is_none() {
            self.eligible_register_program(f, &args)
        } else {
            None
        };
        let body = executable_body(self.project.as_deref().expect("loaded project"), f)
            .map_err(|e| RuntimeError::new(f.module, e.span, e.to_string()))?
            .ok_or_else(|| RuntimeError::new(f.module, f.span, "function has no body"))?;
        let tier = if program.is_some() {
            InvocationTier::Register
        } else {
            InvocationTier::Structured
        };
        let flow = self.observe_invocation(f, tier, |vm| match program {
            Some(program) => vm.invoke_register(f.module, program, &args, f.span).map(Flow::Return),
            None => vm.invoke_structured(f, args, receiver, body, caller),
        })?;
        Ok(match flow {
            Flow::Return(v) => v,
            Flow::Normal => Value::Void,
            Flow::Jump(_) => {
                return Err(RuntimeError::new(
                    f.module,
                    f.span,
                    "`break`/`continue` escaped a function body",
                ))
            }
        })
    }

    fn observe_invocation<T>(
        &mut self,
        f: &FnDef,
        tier: InvocationTier,
        run: impl FnOnce(&mut Self) -> Result<T, RuntimeError>,
    ) -> Result<T, RuntimeError> {
        let analysis = self.analysis.clone();
        if let Some(sink) = &analysis {
            sink.enter(&f.key);
        }
        // Keep the exact recorder and tag selected at entry through completion.
        // The unprofiled path takes no clock sample, lock or allocation here.
        let profile = self.profiler.as_ref().map(Profiler::begin_invocation);
        if crate::profiler::otel_enabled() {
            let otel = crate::profiler::otel_global();
            otel.counter_inc("wang.invocations", 1, Vec::new());
        }
        if let Some(sink) = &analysis {
            match tier {
                InvocationTier::Structured => {}
                InvocationTier::Register => sink.register_call(),
                InvocationTier::DirectRegisterLeaf => {
                    sink.register_call();
                    sink.direct_register_leaf_call();
                }
            }
        }
        let result = run(self);
        if let Some((shared, tag, started)) = profile {
            Profiler::record_shared(
                &shared, &tag, &f.key, started.elapsed(),
                f.module, f.span.start, f.span.end,
            );
        }
        if let Some(sink) = &analysis {
            sink.exit();
            if sink.calls() % 128 == 0 {
                sink.set_heap(crate::value::heap_live_count());
            }
        }
        result
    }

    fn invoke_structured(
        &mut self,
        f: &FnDef,
        mut args: Vec<Value>,
        receiver: Option<Value>,
        body: &Body,
        caller: Option<CallerAwaitRoots<'_>>,
    ) -> Result<Flow, RuntimeError> {
        let mut scopes = vec![HashMap::new()];
        if let Some(receiver) = receiver {
            scopes[0].insert("self".to_string(), receiver);
        }
        for (index, (name, ty)) in f.params.iter().enumerate() {
            let value = match args.get_mut(index) {
                // The evaluated optional already owns its reference. Move that
                // owner into the parameter scope instead of keeping a redundant
                // strong reference in the caller's argument vector.
                Some(slot) if f.take_params.binary_search(&index).is_ok()
                    || ty.owns_rc_handle() =>
                    std::mem::replace(slot, Value::Void),
                Some(slot) => slot.clone(),
                None => Value::Void,
            };
            scopes[0].insert(name.clone(), value);
        }
        let parent = self.packed_local_words.enter();
        let parent_lists = std::mem::take(&mut self.packed_lists);
        let parent_dense = std::mem::take(&mut self.dense_list);
        let outcome = self.exec_block_with_caller(f.module, &mut scopes, body, false, caller);
        let finished_dense = std::mem::replace(&mut self.dense_list, parent_dense);
        #[cfg(test)]
        if let Some(audit) = self.dense_list_audit.as_mut() {
            audit.record(&finished_dense);
        }
        drop(finished_dense);
        drop(std::mem::replace(&mut self.packed_lists, parent_lists));
        self.packed_local_words.leave(parent);
        outcome
    }

    fn observe_statement(&mut self) {
        if let Some(sink) = &self.analysis {
            self.analysis_stmts = self.analysis_stmts.wrapping_add(1);
            if self.analysis_stmts % 16 == 0 {
                sink.set_heap(crate::value::heap_live_count());
            }
        }
    }

    fn exec_block(
        &mut self,
        module: usize,
        scopes: &mut Vec<HashMap<String, Value>>,
        block: &Body,
        push_scope: bool,
    ) -> Result<Flow, RuntimeError> {
        self.exec_block_with_caller(module, scopes, block, push_scope, None)
    }

    fn exec_block_with_caller(
        &mut self,
        module: usize,
        scopes: &mut Vec<HashMap<String, Value>>,
        block: &Body,
        push_scope: bool,
        caller: Option<CallerAwaitRoots<'_>>,
    ) -> Result<Flow, RuntimeError> {
        if push_scope {
            scopes.push(HashMap::new());
        }
        let prior_loans = self.packed_loan_state();
        let result = (|| {
            for instruction in block.executable_prefix() {
                self.check_cancelled(module, block.span)?;
                match self.exec_stmt_with_caller(module, scopes, instruction, caller)? {
                    Flow::Normal => {}
                    flow => return Ok(flow),
                }
                self.observe_statement();
            }
            Ok(Flow::Normal)
        })();
        self.restore_packed_loans(prior_loans);
        if push_scope {
            scopes.pop();
        }
        result
    }

    fn poll_reload_boundary(&mut self) -> Result<(), RuntimeError> {
        #[cfg(not(target_arch = "wasm32"))]
        if self.publication_phase == PublicationPhase::RestartableMain && self.call_depth == 1
            && self.owned_archive_stop.as_ref().is_some_and(OwnedArchiveStop::is_requested)
        {
            return Err(RuntimeError::archive_owner_stop());
        }
        if let Some(candidate) = self.take_pending_reload() {
            #[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            let ordered = if let Some(mailbox) = &self.protected_release_order {
                use crate::wanglib::publisher::session_order::ApplyMode;
                let guard = match archive_policy::publisher::ApplyingOffer::begin(mailbox, candidate.archive_image) {
                    Ok(guard) => guard,
                    Err(message) => {
                        self.host.eprint(&format!("[wang] hot-swap rejected: {message}\n"));
                        return Ok(());
                    }
                };
                let same_image = candidate.archive_image == self.installed_archive_image;
                if (guard.mode == ApplyMode::MetadataOnly) != same_image {
                    drop(guard);
                    self.host.eprint("[wang] hot-swap rejected: ordered archive identity disagreement\n");
                    return Ok(());
                }
                if same_image {
                    guard.commit();
                    return Ok(());
                }
                Some(guard)
            } else {
                None
            };
            if candidate.archive_image.is_some() && candidate.archive_image == self.installed_archive_image {
                // The publisher already superseded the pending slot. Only
                // this VM knows which image is actually still live.
                return Ok(());
            }
            let source_watch = matches!(&candidate.policy, ReloadPolicy::Source(_) | ReloadPolicy::SourceWatch { .. });
            let source_feedback = match &candidate.policy {
                ReloadPolicy::SourceWatch { feedback, .. } => *feedback,
                _ => None,
            };
            #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
            let (batch_guard, batch_ticket) = match &candidate.policy {
                ReloadPolicy::SourceWatch { batch: Some((marker, ticket)), .. } => {
                    // Independent of the watcher's polling schedule. The
                    // short held marker fences new Begin at this safe point.
                    let Ok(held) = marker.hold_for_activate() else { return Ok(()); };
                    (Some(held), Some(*ticket))
                }
                _ => (None, None),
            };
            let archive_watch = matches!(&candidate.policy, ReloadPolicy::Archive(_) | ReloadPolicy::HostedArchive(_));
            let commit = move || {
                #[cfg(all(feature = "publisher-archives", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                if let Some(guard) = ordered {
                    guard.commit();
                }
            };
            let installation = match Self::run_entry(&candidate.program) {
                Ok(_) => self.load_with_image_committing(
                    candidate.program, true, candidate.policy, candidate.archive_image, commit,
                ),
                Err(mut diagnostic) => {
                    let _aborted = commit;
                    diagnostic.code = Some("E_HOT_RELOAD_ENTRY".into());
                    Err(vec![diagnostic])
                }
            };
            #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
            drop(batch_guard);
            match installation {
                Ok(()) => {
                    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
                    if source_feedback.is_none() {
                        if let Some(ticket) = batch_ticket {
                            self.host.eprint(&format!("[wang] batch {ticket} applied (generation {})\n", self.reload_count));
                        }
                    }
                    if let Some(feedback) = source_feedback {
                        self.host.eprint(&feedback.applied(self.reload_count));
                    } else if let Some(notice) = candidate.commit_notice {
                        self.host.eprint(&format!("{notice}\n"));
                    }
                    return Err(RuntimeError::hot_reload());
                }
                Err(diagnostics) => {
                    if let Some(feedback) = source_feedback {
                        self.host.eprint(&feedback.rejected_activation(&diagnostics, self.reload_count));
                        return Ok(());
                    }
                    let message = diagnostics
                        .first()
                        .map(|diag| {
                            let mut summary = match (diag.code.as_deref(), source_watch) {
                                (Some(code), true) => format!("{code}: {}", diag.message),
                                (Some("E_HOT_RELOAD_POLICY_WIDEN"), false) if archive_watch =>
                                    format!("E_HOT_RELOAD_POLICY_WIDEN: {}", diag.message),
                                _ => diag.message.clone(),
                            };
                            if let (Some("E_HOT_SCHEMA_INCOMPATIBLE"), Some(file), Some(span)) =
                                (diag.code.as_deref(), diag.file.as_ref(), diag.span)
                            {
                                let (line, column) = file.line_col(span.start);
                                let path = file.display_path().replace(char::is_control, "?");
                                summary.push_str(&format!(" ({path}:{line}:{column})"));
                            }
                            summary
                        })
                        .unwrap_or_else(|| "hot reload failed".to_string());
                    self.host.eprint(&format!(
                        "[wang] hot-swap rejected: {}; old module kept serving\n",
                        message
                    ));
                    // A rejected candidate does not change the installed
                    // program, policy, or live hot state.
                }
            }
        }
        Ok(())
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    fn wait_checked_frame(
        &mut self,
        module: usize,
        scopes: &mut Vec<HashMap<String, Value>>,
        expr: &Expr,
        frame: crate::ir::OrdinaryAwaitFrame,
        evaluated: &[Value],
        caller: Option<CallerAwaitRoots<'_>>,
        prefix: Option<&await_frame_views::PendingAwaitValue<'_>>,
    ) -> Result<Value, RuntimeError> {
        let join = frame.bind(expr).ok_or_else(|| {
            RuntimeError::new(module, expr.span, "invalid checked ordinary await frame")
                .with_code("E_VIEW_ASYNC_UNPROVEN")
        })?;
        // The receiver/argument has exactly the previous evaluation order.
        // In particular, a synchronous operand may have modified an alias.
        let task = self.eval(module, scopes, join.task)?;
        await_frame_views::admit(scopes, &task, evaluated, caller, prefix)
            .map_err(|failure| failure.diagnostic(module, expr.span))?;
        crate::builtins::call_task_method(self, "Join", &task, module, join.join_span)
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    fn checked_await_call(
        &mut self,
        module: usize,
        scopes: &mut Vec<HashMap<String, Value>>,
        expr: &Expr,
        frame: AwaitCallFrame,
    ) -> Result<Value, RuntimeError> {
        let concrete_list = matches!(self.expr_type(expr.id), Type::List(_));
        let value = self.eval_call(module, scopes, expr, Some(frame))?;
        Ok(Self::retag_checked_list(concrete_list, value))
    }

    fn eval_control_condition(
        &mut self,
        module: usize,
        scopes: &mut Vec<HashMap<String, Value>>,
        condition: &Expr,
        instruction: &Instruction,
        caller: Option<CallerAwaitRoots<'_>>,
    ) -> Result<bool, RuntimeError> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if let Some(checked) = instruction.ordinary_await_condition.as_ref()
            .filter(|_| matches!(self.await_delivery, AwaitDelivery::Ordinary))
        {
            let value = self.eval_checked_await_condition(module, scopes, condition, Some(checked), caller, None)?;
            return cond_truthy(&value, module, condition.span);
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
        let _ = (instruction, caller);
        let value = self.eval(module, scopes, condition)?;
        cond_truthy(&value, module, condition.span)
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    fn eval_checked_await_condition(
        &mut self,
        module: usize,
        scopes: &mut Vec<HashMap<String, Value>>,
        condition: &Expr,
        checked: Option<&crate::ir::OrdinaryAwaitCondition>,
        caller: Option<CallerAwaitRoots<'_>>,
        prefix: Option<&await_frame_views::PendingAwaitValue<'_>>,
    ) -> Result<Value, RuntimeError> {
        use crate::ir::{BoundAwaitCondition, Inputs};

        let Some(checked) = checked else { return self.eval(module, scopes, condition) };
        let invalid = || RuntimeError::new(module, condition.span, "invalid checked ordinary await condition")
            .with_code("E_VIEW_ASYNC_UNPROVEN");
        match checked.bind(condition).ok_or_else(|| invalid())? {
            BoundAwaitCondition::Join(frame) =>
                self.wait_checked_frame(module, scopes, condition, frame, &[], caller, prefix),
            BoundAwaitCondition::Compute { inputs, awaited } => match inputs {
                Inputs::StopOn(stop, left, right) => {
                    let lhs = self.eval_checked_await_condition(module, scopes, left, awaited[0], caller, prefix)?;
                    if cond_truthy(&lhs, module, left.span)? == stop {
                        return Ok(Value::Bool(stop));
                    }
                    // Short circuit consumes the earlier operand as a Bool
                    // decision; the unused RHS has no evaluation or admission.
                    let rhs = self.eval_checked_await_condition(module, scopes, right, awaited[1], caller, prefix)?;
                    Ok(Value::Bool(cond_truthy(&rhs, module, right.span)?))
                }
                Inputs::Unary(UnOp::Not, inner) => {
                    let value = self.eval_checked_await_condition(module, scopes, inner, awaited[0], caller, prefix)?;
                    Ok(Value::Bool(!cond_truthy(&value, module, condition.span)?))
                }
                Inputs::Binary(op @ (BinOp::Eq | BinOp::Ne), left, right) => {
                    let lhs = self.eval_checked_await_condition(module, scopes, left, awaited[0], caller, prefix)?;
                    let retained = await_frame_views::PendingAwaitValue { value: &lhs, parent: prefix };
                    // Only an actual Bool is trivially safe. A legacy Rust
                    // host may return a different Value for a Bool signature.
                    // Still evaluate the genuine RHS operand before admission.
                    let rhs_prefix = if matches!(&lhs, Value::Bool(_)) { prefix } else { Some(&retained) };
                    let rhs = self.eval_checked_await_condition(module, scopes, right, awaited[1], caller, rhs_prefix)?;
                    // The sealed operand types are both Bool, so no aggregate
                    // equality plan applies; retain the normal dynamic finish.
                    self.binary_values(module, condition.span, op, lhs, rhs, &Type::Bool)
                }
                _ => Err(invalid()),
            },
        }
    }

    fn exec_stmt(
        &mut self,
        module: usize,
        scopes: &mut Vec<HashMap<String, Value>>,
        instruction: &Instruction,
    ) -> Result<Flow, RuntimeError> {
        self.exec_stmt_with_caller(module, scopes, instruction, None)
    }

    fn exec_stmt_with_caller(
        &mut self,
        module: usize,
        scopes: &mut Vec<HashMap<String, Value>>,
        instruction: &Instruction,
        caller: Option<CallerAwaitRoots<'_>>,
    ) -> Result<Flow, RuntimeError> {
        self.poll_reload_boundary()?;
        let span = instruction.span;
        match &instruction.op {
            Statement::Bind { name, init } => {
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                if self.typed_task.is_some() && self.bind_typed_task(module, scopes, name, init)? {
                    return Ok(Flow::Normal);
                }
                let project = self.project.as_deref()
                    .ok_or_else(|| RuntimeError::new(module, init.span, "missing checked binding project"))?;
                if let Some(plan) = crate::ir::dense_list_binding(project, module, init)
                    .map_err(|e| RuntimeError::new(module, init.span, e))?
                {
                    self.bind_dense_list(module, plan, init.span)?;
                    return Ok(Flow::Normal);
                }
                if let Some(plan) = crate::ir::packed_span_binding(project, module, init)
                    .map_err(|e| RuntimeError::new(module, init.span, e))?
                {
                    self.bind_packed_span(module, scopes, plan, init.span)?;
                    return Ok(Flow::Normal);
                }
                if let Some(plan) = crate::ir::packed_binding(project, module, init)
                    .map_err(|e| RuntimeError::new(module, init.span, e))?
                {
                    self.packed_bind(module, scopes, plan, init.span)?;
                    return Ok(Flow::Normal);
                }
                if let Some(plan) = crate::ir::packed_record_init(project, init)
                    .map_err(|e| RuntimeError::new(module, init.span, e))?
                {
                    self.packed_local_words.reserve(init.id, plan.layout)
                        .ok_or_else(|| RuntimeError::new(module, init.span, "invalid packed local frame"))?;
                    for (index, item) in plan.items.iter().enumerate() {
                        let Value::Record(value) = self.eval(module, scopes, item)? else {
                            return Err(RuntimeError::new(module, item.span, "invalid packed local record"));
                        };
                        self.packed_local_words.write(init.id, plan.layout, index as i64, value)
                            .ok_or_else(|| RuntimeError::new(module, item.span, "invalid packed local initializer row"))?;
                    }
                    return Ok(Flow::Normal);
                }
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                let value = if let Some(caller) = caller {
                    self.eval_inherited_await(module, scopes, init, caller)?
                } else if let Some(frame) = instruction.ordinary_await
                    .filter(|_| matches!(self.await_delivery, AwaitDelivery::Ordinary))
                {
                    self.wait_checked_frame(module, scopes, init, frame, &[], None, None)?
                } else if let Some(frame) = instruction.ordinary_await_call
                    .filter(|_| matches!(self.await_delivery, AwaitDelivery::Ordinary))
                {
                    self.checked_await_call(module, scopes, init, frame)?
                } else {
                    self.local_value(module, scopes, init, None)?
                };
                #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
                let value = self.local_value(module, scopes, init, None)?;
                scopes
                    .last_mut()
                    .expect("scope stack is never empty")
                    .insert(name.clone(), value);
                Ok(Flow::Normal)
            }
            Statement::PropagateResult { success, operand, plan } => {
                use crate::ir::ResultSuccess;
                use crate::types::InlineVariant;

                let raw = self.eval(module, scopes, operand)?;
                if raw.inline_layout() != Some(plan.input()) {
                    return Err(RuntimeError::new(module, operand.span, "missing or mismatched checked Result payload"));
                }
                let payload = raw.inline_payload().expect("checked Result arms carry a payload");
                let variant = raw.inline_variant().expect("checked Result has a variant");
                if let (InlineVariant::Ok, ResultSuccess::Bind(name)) = (variant, success) {
                    scopes.last_mut().expect("scope stack is never empty")
                        .insert(name.clone(), payload);
                    return Ok(Flow::Normal);
                }
                let returned = Value::sum_value(plan.output(), variant, Some(&payload))
                    .ok_or_else(|| RuntimeError::new(module, operand.span, "incompatible checked Result return payload"))?;
                Ok(Flow::Return(returned))
            }
            Statement::Assign(store) => {
                let value = match store.value_plan() {
                    StoreValue::Set(rhs) => self.local_value(module, scopes, rhs, Some(store))?,
                    StoreValue::Compound { read, operator, rhs } => {
                        let left = self.eval(module, scopes, read)?;
                        let right = self.eval(module, scopes, rhs)?;
                        self.binary_values(module, span, operator, left, right, &store.ty)?
                    }
                };
                self.write_place(module, scopes, store.destination(), store.target.span, value)?;
                Ok(Flow::Normal)
            }
            Statement::Evaluate(e) => {
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                if self.publication_phase == PublicationPhase::OneShotMain && self.call_depth == 1
                    && !self.in_worker && self.current_task.is_none() && self.mocks.is_empty()
                {
                    let target = self.project.as_deref().and_then(|project| {
                        root_eligibility::discarded_task_target(project, e)
                    });
                    if let Some(target) = target {
                        let ExprKind::Ident(name) = &target.kind else { unreachable!("checked named Task leaf") };
                        if !scopes.iter().any(|scope| scope.contains_key(name))
                            && self.ordinary_owner.as_ref().is_some_and(|owner| owner.is_fresh_global_free_entry())
                        {
                            // Same target evaluation and builtin/worker guards
                            // as plain Task.Launch, without admitting an observer.
                            let function = self.eval(module, scopes, target)?;
                            self.admit_builtin("Task.Launch", module, e.span)?;
                            self.launch_task_impl(
                                module, function, Vec::new(), None, false, false, e.span,
                                None, TaskTransport::ProducerOnly,
                            )?;
                            return Ok(Flow::Normal);
                        }
                    }
                }
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                if let Some(frame) = instruction.ordinary_await
                    .filter(|_| matches!(self.await_delivery, AwaitDelivery::Ordinary))
                {
                    self.wait_checked_frame(module, scopes, e, frame, &[], caller, None)?;
                    return Ok(Flow::Normal);
                }
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                if let Some(frame) = instruction.ordinary_await_call
                    .filter(|_| matches!(self.await_delivery, AwaitDelivery::Ordinary))
                {
                    self.checked_await_call(module, scopes, e, frame)?;
                    return Ok(Flow::Normal);
                }
                self.eval(module, scopes, e)?;
                Ok(Flow::Normal)
            }
            Statement::Spawn(call) => {
                self.spawn_coroutine(module, scopes, call, span)?;
                Ok(Flow::Normal)
            }
            Statement::Branch { condition, if_true, if_false } => {
                let selected = self.eval_control_condition(module, scopes, condition, instruction, caller)?;
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                self.select_typed_owner_arm(module, condition, selected)?;
                if selected {
                    self.exec_block(module, scopes, if_true, true)
                } else if let Some(if_false) = if_false {
                    self.exec_block(module, scopes, if_false, true)
                } else {
                    Ok(Flow::Normal)
                }
            }
            Statement::While { id, condition, body } => {
                // Statement entry already polled. An empty body offers no
                // further statement between two complete condition calls.
                let mut empty_backedge = false;
                loop {
                    self.check_cancelled(module, condition.span)?;
                    if empty_backedge {
                        self.poll_reload_boundary()?;
                    }
                    if !self.eval_control_condition(module, scopes, condition, instruction, caller)? {
                        break;
                    }
                    match self.exec_block(module, scopes, body, true)? {
                        Flow::Normal => {}
                        Flow::Jump(Jump::Continue(target)) if target == *id => {}
                        Flow::Jump(Jump::Break(target)) if target == *id => break,
                        flow => return Ok(flow),
                    }
                    empty_backedge = body.executable_prefix().is_empty();
                }
                Ok(Flow::Normal)
            }
            Statement::Range { id, binding, bounds, body } => {
                let start = self.eval(module, scopes, &bounds.start)?;
                let end = self.eval(module, scopes, &bounds.end)?;
                let mut index = start.as_i64().ok_or_else(|| {
                    RuntimeError::new(module, bounds.start.span, "range start is not an integer")
                })?;
                let end = end.as_i64().ok_or_else(|| {
                    RuntimeError::new(module, bounds.end.span, "range end is not an integer")
                })?;
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                let typed_owner = self.begin_typed_owner_range(module, *id, bounds, index, end)?;
                while bounds.less_than(index, end) {
                    self.check_cancelled(module, span)?;
                    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                    if typed_owner { self.typed_owner_range_edge(module, *id, bounds, false)?; }
                    scopes.push(HashMap::from([(
                        binding.clone(),
                        int_value(index, &bounds.integer.ty()),
                    )]));
                    let flow = self.exec_block(module, scopes, body, true);
                    scopes.pop();
                    let flow = flow?;
                    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                    if typed_owner && !matches!(flow, Flow::Normal) {
                        return Err(RuntimeError::new(module, span, "invalid transfer in typed owner range")
                            .with_code("E_TYPED_TASK_STATE"));
                    }
                    match flow {
                        Flow::Normal => {}
                        Flow::Jump(Jump::Continue(target)) if target == *id => {}
                        Flow::Jump(Jump::Break(target)) if target == *id => break,
                        flow => return Ok(flow),
                    }
                    index = index.wrapping_add(1);
                }
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                if typed_owner { self.typed_owner_range_edge(module, *id, bounds, true)?; }
                Ok(Flow::Normal)
            }
            Statement::Jump(jump) => Ok(Flow::Jump(*jump)),
            Statement::Return(value) => {
                let value = match value {
                    Some(e) => {
                        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                        if let Some(frame) = instruction.ordinary_await_call
                            .filter(|_| matches!(self.await_delivery, AwaitDelivery::Ordinary))
                        {
                            return self.checked_await_call(module, scopes, e, frame).map(Flow::Return);
                        }
                        use crate::ir::ConstantScalar;
                        let checked = self.project.as_ref().and_then(|p| p.const_eval_return(e.id));
                        match checked {
                            Some(ConstantScalar::Bool(v)) => Value::Bool(v),
                            Some(ConstantScalar::Integer { width, bits }) => int_value(bits, &width.ty()),
                            None => self.eval(module, scopes, e)?,
                        }
                    }
                    None => Value::Void,
                };
                Ok(Flow::Return(value))
            }
            Statement::Scope(block) => self.exec_block(module, scopes, block, true),
        }
    }

    fn spawn_coroutine(
        &mut self,
        module: usize,
        scopes: &mut Vec<HashMap<String, Value>>,
        call: &Expr,
        span: Span,
    ) -> Result<(), RuntimeError> {
        self.require_committed_effect(PublicationEffect::Worker, module, span)?;
        let resolution = self.resolution(call.id);
        let plan = Call::lower(call, &resolution).ok_or_else(|| {
            RuntimeError::new(module, span, "`wang func` expects a checked function call")
        })?;
        let (target_module, name) = plan
            .detached_target()
            .map_err(|e| RuntimeError::new(module, span, e.message()))?;
        let name = name.to_string();
        let mut values = Vec::with_capacity(plan.arguments().len());
        let mut payload = PayloadCopy::new();
        for arg in plan.operands() {
            let value = self.eval(module, scopes, arg)?;
            let value = payload.copy(&value)
                .map_err(|e| RuntimeError::new(module, arg.span, e))?;
            values.push(value);
        }
        #[cfg(target_arch = "wasm32")]
        {
            let args = values.into_iter().map(SendValue::into_value).collect();
            self.coroutines.push_back(WebCoroutine {
                module: target_module,
                name,
                args,
                task_id: None,
                cancel: None,
                fallible: false,
            });
            Ok(())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(program) = self.project.clone() else {
                return Err(RuntimeError::new(module, span, "no program loaded"));
            };
            let scheduler = self.ensure_scheduler();
            scheduler.submit(program, target_module, name, values, self.profile_for_worker());
            Ok(())
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn ensure_scheduler(&mut self) -> Arc<crate::scheduler::Scheduler> {
        use crate::scheduler::{OwnedScheduler, SchedulerBinding};
        self.scheduler.get_or_insert_with(|| {
            let parallelism = std::thread::available_parallelism().map_or(1, |n| n.get());
            SchedulerBinding::Owned(OwnedScheduler::new(parallelism, self.fs_grants.clone()))
        }).queue().clone()
    }

    pub(crate) fn launch_deadline(
        &mut self,
        module: usize,
        delay: i64,
        span: Span,
    ) -> Result<Value, RuntimeError> {
        self.require_committed_effect(PublicationEffect::Worker, module, span)?;
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        {
            let scheduler = self.ensure_scheduler();
            let reserved = match &self.ordinary_owner {
                Some(owner) => Some(owner.reserve().ok_or_else(|| {
                    RuntimeError::new(module, span, "ordinary task ownership is no longer active")
                })?),
                None => None,
            };
            let task = scheduler.produce_deadline(self.current_task, delay, reserved);
            Ok(crate::builtins::task_object(task))
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
        {
            let _ = delay;
            Err(RuntimeError::new(module, span, "Task.AfterMs requires the Windows x64 MSVC VM"))
        }
    }

    pub(crate) fn launch_resumable(
        &mut self,
        module: usize,
        function: Value,
        args: impl ExactSizeIterator<Item = Value>,
        span: Span,
    ) -> Result<Value, RuntimeError> {
        self.require_committed_effect(PublicationEffect::Worker, module, span)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (function, args);
            Err(RuntimeError::new(module, span, "Task.LaunchResumable is not supported by the single-threaded WebAssembly runtime"))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Value::Fn(target) = function else {
                return Err(RuntimeError::new(module, span, "expected a named resumable worker"));
            };
            let program = self.project.clone().ok_or_else(|| RuntimeError::new(module, span, "no program loaded"))?;
            let key = format!("m{}::{}", target.module, target.name);
            let plan = program.continuation(&key).ok_or_else(|| RuntimeError::new(module, span, "missing checked continuation"))?;
            if plan.slots.len() != args.len() || args.len() > crate::ir::RESUME_SLOTS {
                return Err(RuntimeError::new(module, span, "invalid resumable capture count"));
            }
            let starts = plan.deadline_start.is_some();
            // Captured awaits cannot select another scheduler. A checked start
            // instead owns the producer and may initialize its first scheduler.
            let scheduler = if starts { self.ensure_scheduler() } else {
                self.scheduler.as_ref().map(|binding| binding.queue().clone())
                    .ok_or_else(|| RuntimeError::new(module, span, "no scheduler for awaited Task"))?
            };
            let mut targets = std::array::from_fn(|_| None);
            let mut slots = std::array::from_fn(|_| None);
            for (index, arg) in args.enumerate() {
                if plan.slots[index] == crate::ir::ResumeSlot::Task {
                    targets[index] = Some(crate::builtins::resume_target(&arg, scheduler.identity(), module, span)?);
                }
                let captured = SendValue::from_value(&arg)
                    .map_err(|message| RuntimeError::new(module, span, message))?;
                use crate::ir::ResumeSlot;
                let valid = match (&captured, plan.slots[index]) {
                    (SendValue::Int(_) | SendValue::UInt(_) | SendValue::Float(_) | SendValue::Bool(_), ResumeSlot::Scalar)
                    | (SendValue::Arc(_), ResumeSlot::RetainedArc) => true,
                    (SendValue::Handle { name, .. }, ResumeSlot::Task) => name == "Task",
                    (SendValue::Handle { name, id }, ResumeSlot::Channel) => name == "Channel" && *id > 0,
                    _ => false,
                };
                if !valid {
                    return Err(RuntimeError::new(module, span, "invalid resumable capture"));
                }
                slots[index] = Some(captured);
            }
            if let Some((primary, alternate)) = plan.sites.iter().find_map(|site| {
                site.alternate_task.map(|alternate| (site.task_slot, alternate.slot))
            }) {
                match (&targets[primary], &targets[alternate]) {
                    (Some(a), Some(b)) if !Arc::ptr_eq(a, b) => {}
                    _ => return Err(RuntimeError::new(module, span, "alternating waits require distinct captured Task handles")),
                }
            }
            let awaited = if starts { None } else {
                Some(targets[plan.sites[0].task_slot].clone().ok_or_else(|| RuntimeError::new(module, span, "missing captured Task"))?)
            };
            let reserved = match &self.ordinary_owner {
                Some(owner) => Some(owner.reserve().ok_or_else(|| {
                    RuntimeError::new(module, span, "ordinary task ownership is no longer active")
                })?),
                None => None,
            };
            let (id, cancel, mut ownership) = crate::builtins::create_owned_task_state(
                None, self.current_task, scheduler.identity(), reserved,
                crate::scheduler::ordinary_ownership::Route::Resumed,
            );
            if let Some(frame) = scheduler.prepare_owned_resume(
                program, target.module, target.name.clone(), slots, targets, id, cancel, &mut ownership,
                self.profile_for_worker(),
            ) {
                if let Some(awaited) = awaited {
                    crate::builtins::register_resume(awaited, id, frame);
                } else {
                    frame.begin();
                }
            } else {
                if let Some(body) = &ownership {
                    body.reject_offer();
                }
                crate::builtins::task_mark_failed(id);
                crate::builtins::task_finish(id);
                drop(ownership);
            }
            Ok(crate::builtins::task_object(id))
        }
    }

    pub(crate) fn launch_task(
        &mut self,
        module: usize,
        function: Value,
        args: Vec<Value>,
        token: Option<Value>,
        scoped: bool,
        fallible: bool,
        span: Span,
    ) -> Result<Value, RuntimeError> {
        self.launch_task_impl(
            module, function, args, token, scoped, fallible, span,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            None,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            TaskTransport::Legacy,
        )
    }

    fn launch_task_impl(
        &mut self,
        module: usize,
        function: Value,
        args: Vec<Value>,
        token: Option<Value>,
        scoped: bool,
        fallible: bool,
        span: Span,
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        park: Option<OrdinaryParkPlan>,
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        transport: TaskTransport,
    ) -> Result<Value, RuntimeError> {
        self.require_committed_effect(PublicationEffect::Worker, module, span)?;
        let Value::Fn(target) = function else {
            return Err(RuntimeError::new(
                module,
                span,
                "`task.launch` expects a function reference",
            ));
        };
        let mut values = Vec::with_capacity(args.len());
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        let args = match transport {
            TaskTransport::MoveArc => {
                let Ok([Value::Arc(owner)]) = <[Value; 1]>::try_from(args) else {
                    return Err(RuntimeError::new(module, span, "invalid checked Task Arc capture"));
                };
                // The evaluated lexical read already owns one strong reference.
                values.push(SendValue::Arc(owner));
                Vec::new()
            }
            TaskTransport::MoveArcPair => {
                let Ok([Value::Arc(left), Value::Arc(right)]) = <[Value; 2]>::try_from(args) else {
                    return Err(RuntimeError::new(module, span, "invalid checked Task Arc pair capture"));
                };
                debug_assert!(!Arc::ptr_eq(&left, &right), "unproved Task Arc pair");
                // These owners were evaluated once in source order. Transfer
                // both before reserving; neither source Value is retained.
                values.push(SendValue::Arc(left));
                values.push(SendValue::Arc(right));
                Vec::new()
            }
            _ => args,
        };
        let mut payload = PayloadCopy::new();
        #[cfg(target_arch = "wasm32")]
        for value in &args {
            values.push(payload.copy(value)
                .map_err(|message| RuntimeError::new(module, span, message))?);
        }
        #[cfg(not(target_arch = "wasm32"))]
        for value in args {
            // Dropping this staging vector on a later refused operand
            // releases precisely its initialized captures; no worker
            // reservation or observer exists until the loop commits.
            values.push(payload.take_worker_input(value)
                .map_err(|message| RuntimeError::new(module, span, message))?);
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        let has_explicit_token = token.is_some();
        let cancel = token.as_ref().and_then(crate::builtins::token_flag_value);
        // The ordinary submission needs only the independently pinned flag,
        // not the evaluated LaunchWith value as a second caller-side owner.
        #[cfg(not(target_arch = "wasm32"))]
        drop(token);
        let parent = if scoped { self.current_task } else { None };
        #[cfg(target_arch = "wasm32")]
        {
            let (task_id, flag) = crate::builtins::create_task_state(cancel, parent);
            let _ = &values;
            self.coroutines.push_back(WebCoroutine {
                module: target.module,
                name: target.name.clone(),
                args,
                task_id: Some(task_id),
                cancel: Some(flag),
                fallible,
            });
            Ok(crate::builtins::task_object(task_id))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            // Only the initialized owned capture snapshot crosses admission.
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            if transport == TaskTransport::Legacy {
                if let Some(witness) = &mut self.legacy_task_arc_offer_witness {
                    for value in &values {
                        if let SendValue::Arc(offer) = value {
                            witness.push((Arc::strong_count(offer), Arc::downgrade(offer)));
                        }
                    }
                }
            }
            let Some(program) = self.project.clone() else {
                return Err(RuntimeError::new(module, span, "no program loaded"));
            };
            let scheduler = self.ensure_scheduler();
            let reserved = match &self.ordinary_owner {
                Some(owner) => Some(owner.reserve().ok_or_else(|| {
                    RuntimeError::new(module, span, "ordinary task ownership is no longer active")
                })?),
                None => None,
            };
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            if transport == TaskTransport::ProducerOnly {
                let reservation = reserved.filter(|_| {
                    !scoped && !fallible && !has_explicit_token && park.is_none() && values.is_empty()
                }).ok_or_else(|| RuntimeError::new(module, span, "missing owned Task producer reservation"))?;
                let (task_id, flag, ordinary) =
                    crate::builtins::create_producer_only_task_state(scheduler.identity(), reservation);
                #[cfg(test)]
                if let Some(witness) = &mut self.producer_only_witness {
                    let weak = crate::builtins::probe_task_slot_weak(task_id).expect("producer just inserted");
                    witness.push((task_id, weak));
                }
                scheduler.submit_task(
                    program, target.module, target.name.clone(), values,
                    task_id, flag, false, ordinary, self.profile_for_worker(),
                );
                return Ok(Value::Void);
            }
            let (task_id, flag, ordinary) = crate::builtins::create_owned_task_state(
                cancel, parent, scheduler.identity(), reserved,
                crate::scheduler::ordinary_ownership::Route::Ordinary,
            );
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            if let Some(park) = park {
                debug_assert!(!scoped && !fallible && !has_explicit_token && ordinary.is_some());
                scheduler.submit_park_task(
                    program, target.module, target.name.clone(), values,
                    task_id, flag, ordinary, self.profile_for_worker(), park,
                );
                return Ok(crate::builtins::task_object(task_id));
            }
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            if matches!(transport, TaskTransport::MoveArc | TaskTransport::MoveArcPair) {
                if let Some(witness) = &mut self.task_arc_offer_witness {
                    for value in &values {
                        let SendValue::Arc(offer) = value else { unreachable!("checked Arc offer") };
                        witness.push((Arc::strong_count(offer), Arc::downgrade(offer)));
                    }
                }
            }
            scheduler.submit_task(
                program,
                target.module,
                target.name.clone(),
                values,
                task_id,
                flag,
                fallible,
                ordinary,
                self.profile_for_worker(),
            );
            Ok(crate::builtins::task_object(task_id))
        }
    }

    fn expr_type(&self, id: ExprId) -> Type {
        self.project
            .as_ref()
            .and_then(|p| p.types.get(id as usize))
            .cloned()
            .unwrap_or(Type::Void)
    }

    fn resolution(&self, id: ExprId) -> Res {
        self.project
            .as_ref()
            .and_then(|p| p.resolutions.get(id as usize))
            .cloned()
            .unwrap_or(Res::None)
    }

    fn eval(
        &mut self,
        module: usize,
        scopes: &mut Vec<HashMap<String, Value>>,
        expr: &Expr,
    ) -> Result<Value, RuntimeError> {
        let ty = self.expr_type(expr.id);
        // Typed handles have no generic runtime representation. A stale
        // descriptor or a leaked local must not reach Boolean Await/Join.
        if matches!(ty, Type::TaskResult(_))
            || matches!(&expr.kind, ExprKind::Await(task)
                if matches!(self.expr_type(task.id), Type::TaskResult(_)))
        {
            return Err(RuntimeError::new(module, expr.span, "unbound typed task site")
                .with_code("E_TYPED_TASK_STATE"));
        }
        let concrete_list = matches!(ty, Type::List(_));
        let value = self.eval_checked(module, scopes, expr, ty)?;
        Ok(Self::retag_checked_list(concrete_list, value))
    }

    fn retag_checked_list(concrete_list: bool, value: Value) -> Value {
        // Existing aliases and legal erased conversions can supply an Array
        // wrapper for a checked List. Retag the same storage, not its items.
        match (concrete_list, value) {
            (true, Value::Array(items)) => Value::List(items),
            (_, value) => value,
        }
    }

    fn eval_checked(
        &mut self,
        module: usize,
        scopes: &mut Vec<HashMap<String, Value>>,
        expr: &Expr,
        ty: Type,
    ) -> Result<Value, RuntimeError> {
        match &expr.kind {
            ExprKind::Int(v) => Ok(match ty {
                Type::Float(width) => Value::Float(crate::ir::integer_literal_as_float(*v, width)),
                _ => int_value(*v, &ty),
            }),
            ExprKind::Float(literal) => Ok(Value::Float(match ty {
                Type::Float(FloatTy::F32) => literal.widened_binary32(),
                _ => literal.binary64(),
            })),
            ExprKind::Bool(v) => Ok(Value::Bool(*v)),
            ExprKind::Str(_) => {
                let plan = TextPlan::lower(expr).expect("checked text expression");
                let mut out = String::new();
                for operand in plan.operands() {
                    match operand {
                        TextOperand::Literal(text) => out.push_str(text),
                        TextOperand::Display(inner) => {
                            let value = self.eval(module, scopes, inner)?;
                            out.push_str(&value.display());
                        }
                    }
                }
                Ok(Value::str(out))
            }
            ExprKind::BytesLit(data) => Ok(Value::bytes(data.clone())),
            ExprKind::Ident(name) => {
                for scope in scopes.iter().rev() {
                    if let Some(value) = scope.get(name) {
                        if matches!(value, Value::OwnedRecord(_)) {
                            return Err(RuntimeError::new(module, expr.span, "unproved owning record read"));
                        }
                        return Ok(value.clone());
                    }
                }
                let key = format!("m{}::{}", module, name);
                if let Some(value) = self.globals.get(&key) {
                    return Ok(value.clone());
                }
                if let Res::FnRef { module, name } = self.resolution(expr.id) {
                    return Ok(Value::fn_ref(module, name));
                }
                Err(RuntimeError::new(
                    module,
                    expr.span,
                    format!("unknown variable `{}`", name),
                ))
            }
            ExprKind::EnumVariant { value, .. } => Ok(Value::Int(*value)),
            ExprKind::Match { subject: source, .. } => {
                let subject_type = self.expr_type(source.id);
                let project = matches!(subject_type, Type::PayloadEnum(_))
                    .then(|| self.project.as_ref().expect("loaded project").clone());
                let plan = match project.as_ref() {
                    Some(project) => MatchPlan::checked(expr, &project.resolutions),
                    None => MatchPlan::lower(expr),
                }.expect("checked match expression");
                let subject = self.eval(module, scopes, plan.subject)?;
                if let Some(layout) = subject_type.direct_inline_sum() {
                    if subject.inline_layout() != Some(layout) {
                        return Err(RuntimeError::new(module, expr.span, "invalid checked inline-sum layout"));
                    }
                } else if subject_type.owns_rc_handle() && subject.inline_layout() != Some(crate::types::InlineSum::RcOptionI64) {
                    return Err(RuntimeError::new(module, expr.span, "invalid checked optional-reference layout"));
                }
                if let Type::PayloadEnum(key) = subject_type {
                    if !matches!(&subject, Value::PayloadEnum(actual, _) if actual.as_ref() == key) {
                        return Err(RuntimeError::new(module, expr.span, "invalid checked named enum identity"));
                    }
                }
                for arm in plan.arms() {
                    if !self.match_pattern(module, scopes, &subject, arm.pattern)? {
                        continue;
                    }
                    let binding = match arm.pattern {
                        PatternPlan::InlineSum(_, Some(name)) => Some((
                            name,
                            subject.inline_payload().expect("checked payload pattern"),
                        )),
                        PatternPlan::PayloadCase(case, Some(name)) => Some((
                            name,
                            case.payload(&subject).ok_or_else(|| RuntimeError::new(
                                module, arm.result.span, "invalid checked named enum payload",
                            ))?,
                        )),
                        _ => None,
                    };
                    let bound = if let Some((name, payload)) = binding {
                        scopes.push(HashMap::from([(name.to_owned(), payload)]));
                        true
                    } else { false };
                    let result = (|| {
                        if let Some(guard) = arm.guard {
                            let pass = self.eval(module, scopes, guard)?;
                            if !cond_truthy(&pass, module, guard.span)? {
                                return Ok(None);
                            }
                        }
                        self.eval(module, scopes, arm.result).map(Some)
                    })();
                    if bound { scopes.pop(); }
                    if let Some(value) = result? { return Ok(value); }
                }
                Err(RuntimeError::new(module, expr.span, "unmatched value in exhaustive match"))
            }
            ExprKind::WideInt(_) | ExprKind::Unary { .. } | ExprKind::Binary { .. }
            | ExprKind::Await(_) | ExprKind::Cast { .. } => {
                use crate::ir::Inputs;
                let Res::Compute { op } = self.resolution(expr.id) else {
                    return Err(RuntimeError::new(module, expr.span, "missing checked operation"));
                };
                let ty = op.result_type(ty);
                let inputs = op.bind(expr).map_err(|e| RuntimeError::new(module, expr.span, e))?;
                #[cfg(not(target_arch = "wasm32"))]
                if matches!(expr.kind, ExprKind::Await(_))
                    && !matches!(self.await_delivery, AwaitDelivery::Ordinary)
                {
                    let invalid = || RuntimeError::new(module, expr.span, "invalid checked resume delivery");
                    let Inputs::AwaitTaskJoin(join) = inputs else { return Err(invalid()); };
                    self.check_cancelled(module, join.join_span)?;
                    let AwaitDelivery::Armed(id, delivery) =
                        std::mem::replace(&mut self.await_delivery, AwaitDelivery::Closed)
                    else { return Err(invalid()); };
                    if id != expr.id || ty != Type::Bool {
                        return Err(invalid());
                    }
                    // The checked Join alone projects the frozen outcome to bool.
                    return Ok(Value::Bool(matches!(
                        delivery,
                        crate::builtins::ResumeJoin::Terminal(crate::builtins::TaskOutcome::Completed)
                    )));
                }
                match inputs {
                    Inputs::Constant(bits) => Ok(int_value(bits, &ty)),
                    Inputs::AwaitSync(inner) => self.eval(module, scopes, inner),
                    Inputs::AwaitTaskJoin(join) => {
                        let task = self.eval(module, scopes, join.task)?;
                        crate::builtins::call_task_method(self, "Join", &task, module, join.join_span)
                    }
                    Inputs::StopOn(stop, left, right) => {
                        let lhs = self.eval(module, scopes, left)?;
                        if cond_truthy(&lhs, module, left.span)? == stop {
                            return Ok(Value::Bool(stop));
                        }
                        let rhs = self.eval(module, scopes, right)?;
                        Ok(Value::Bool(cond_truthy(&rhs, module, right.span)?))
                    }
                    Inputs::Binary(bin, left, right) => {
                        let lhs = self.eval(module, scopes, left)?;
                        let rhs = self.eval(module, scopes, right)?;
                        if matches!(bin, BinOp::Eq | BinOp::Ne) {
                            if let Some(plan) = self.project.as_deref().and_then(|project| {
                                ClassEqualityPlan::lower(project, expr).ok().flatten()
                            }) {
                                return Ok(Value::Bool(plan.evaluate(&lhs, &rhs)));
                            }
                            if let Some(plan) = self.project.as_deref().and_then(|project| {
                                crate::ir::set_equality::SetEqualityPlan::lower(
                                    bin,
                                    project.types.get(left.id as usize)?,
                                    project.types.get(right.id as usize)?,
                                ).ok().flatten()
                            }) {
                                return Ok(Value::Bool(plan.evaluate(&lhs, &rhs)));
                            }
                            if let Some(plan) = self.project.as_deref().and_then(|project| {
                                crate::ir::QueueEqualityPlan::lower(
                                    bin, project.types.get(left.id as usize)?,
                                    project.types.get(right.id as usize)?,
                                ).ok().flatten()
                            }) {
                                return Ok(Value::Bool(plan.evaluate(&lhs, &rhs)));
                            }
                            let plan = self.project.as_deref().and_then(|project| {
                                // Other shapes still use VM dynamic equality; only native
                                // lowering must reject an unsupported concrete shape.
                                SequenceEqualityPlan::lower(
                                    bin,
                                    project.types.get(left.id as usize)?,
                                    project.types.get(right.id as usize)?,
                                )
                                .ok()
                                .flatten()
                            });
                            if let Some(plan) = plan {
                                return Ok(Value::Bool(plan.evaluate(&lhs, &rhs)));
                            }
                        }
                        self.binary_values(module, expr.span, bin, lhs, rhs, &ty)
                    }
                    Inputs::Float32Arithmetic(op, left, right) => {
                        let lhs = self.eval(module, scopes, left)?;
                        let rhs = self.eval(module, scopes, right)?;
                        let (Value::Float(a), Value::Float(b)) = (lhs, rhs) else {
                            return Err(RuntimeError::new(module, expr.span, "invalid checked binary32 operands"));
                        };
                        Ok(Value::Float(op.evaluate(a, b)))
                    }
                    Inputs::Unary(op, inner) => {
                        let value = self.eval(module, scopes, inner)?;
                        match op {
                            UnOp::Neg => match value {
                                Value::Int(v) => Ok(int_value(v.wrapping_neg(), &ty)),
                                Value::UInt(v) => Ok(Value::UInt(uint_wrap(v.wrapping_neg(), &ty))),
                                Value::Float(v) => Ok(float_value(-v, &ty)),
                                other => Err(RuntimeError::new(
                                    module,
                                    expr.span,
                                    format!("cannot negate `{}`", other.type_name()),
                                )),
                            },
                            UnOp::Not => Ok(Value::Bool(!cond_truthy(&value, module, expr.span)?)),
                        }
                    }
                    Inputs::BooleanToInteger(inner) => {
                        let Value::Bool(flag) = self.eval(module, scopes, inner)? else {
                            return Err(RuntimeError::new(module, inner.span, "expected a boolean for the checked integer cast"));
                        };
                        Ok(int_value(crate::ir::boolean_integer_bits(flag), &ty))
                    }
                    Inputs::IntegerToBoolean(source, inner) => {
                        use crate::ir::Integer;
                        let value = self.eval(module, scopes, inner)?;
                        let bits = match (source, value) {
                            (Integer::Signed(_), Value::Int(bits)) => bits,
                            (Integer::Unsigned(_), Value::UInt(bits)) => bits as i64,
                            _ => return Err(RuntimeError::new(
                                module, inner.span, "invalid checked integer-to-bool operand",
                            )),
                        };
                        Ok(Value::Bool(source.wrap(bits) != 0))
                    }
                    Inputs::ToFloat32(cast, inner) => {
                        let value = self.eval(module, scopes, inner)?;
                        cast.evaluate(&value).map(Value::Float).ok_or_else(|| {
                            RuntimeError::new(module, inner.span, "invalid checked binary32 cast operand")
                        })
                    }
                    Inputs::Cast(inner) => {
                        let source_ty = self
                            .project
                            .as_ref()
                            .and_then(|project| project.types.get(inner.id as usize))
                            .cloned();
                        let value = self.eval(module, scopes, inner)?;
                        cast_value(
                            value,
                            &ty,
                            source_ty.as_ref(),
                            self.project.as_deref(),
                            module,
                            expr.span,
                        )
                    }
                }
            }
            ExprKind::Range { .. } => Err(RuntimeError::new(
                module,
                expr.span,
                "range expressions are only valid in `for` loops",
            )),
            ExprKind::Call { .. } => self.eval_call(module, scopes, expr, None),
            ExprKind::Field { .. } => {
                let project = self.project.as_deref()
                    .ok_or_else(|| RuntimeError::new(module, expr.span, "no program loaded"))?;
                let plan = FieldPlan::lower(project, expr)
                    .map_err(|message| RuntimeError::new(module, expr.span, message))?;
                match plan {
                    FieldPlan::EnumConstant { value, .. } => Ok(Value::Int(value)),
                    FieldPlan::Global { module, name } => {
                        let key = format!("m{module}::{name}");
                        self.globals.get(&key).cloned().ok_or_else(|| {
                            RuntimeError::new(module, expr.span, format!("unknown global `{name}`"))
                        })
                    }
                    FieldPlan::Instance(member) => {
                        if let Some(read) = crate::ir::owned_projection(project, expr.id, member)
                            .map_err(|e| RuntimeError::new(module, expr.span, e))?
                        {
                            return owned_record::project(scopes, member.receiver, read).ok_or_else(||
                                RuntimeError::new(module, expr.span, "invalid owning record receiver"));
                        }
                        // Keep only the operand and checked lane range across
                        // evaluation, never a stale project definition.
                        let (base, name, slot) = (member.receiver, member.name, member.record_slot());
                        match self.eval(module, scopes, base)? {
                            Value::Record(bits) => {
                                let slot = slot.ok_or_else(|| RuntimeError::new(
                                    module, expr.span, format!("invalid value struct field `{name}`"),
                                ))?;
                                unpack_record_part(slot, &bits).ok_or_else(|| {
                                    RuntimeError::new(module, expr.span, "inline array requires a checked index")
                                })
                            },
                            Value::Obj(obj) => obj.borrow().get(name).cloned().ok_or_else(|| {
                                RuntimeError::new(
                                    module, expr.span, format!("object has no field `{name}`"),
                                )
                            }),
                            other => Err(RuntimeError::new(
                                module,
                                expr.span,
                                format!("cannot read field `{name}` from `{}`", other.type_name()),
                            )),
                        }
                    }
                }
            }
            ExprKind::Index { .. } => {
                let project = self.project.as_deref()
                    .ok_or_else(|| RuntimeError::new(module, expr.span, "no project for checked indexing"))?;
                if let Some(plan) = crate::ir::packed_record_read(project, expr)
                    .map_err(|e| RuntimeError::new(module, expr.span, e))?
                {
                    let Value::Int(index) = self.eval(module, scopes, plan.index)? else {
                        return Err(RuntimeError::new(module, plan.index.span, "expected signed packed record index"));
                    };
                    return self.packed_local_words.read(plan.declaration, plan.layout, index)
                        .map(Value::Record)
                        .ok_or_else(|| RuntimeError::new(module, expr.span, crate::ir::PACKED_INDEX_ERROR));
                }
                if let Some(fixed) = DynamicFixedFieldIndex::lower(project, expr)
                    .map_err(|e| RuntimeError::new(module, expr.span, e))?
                {
                    let Value::Record(bits) = self.eval(module, scopes, fixed.receiver)? else {
                        return Err(RuntimeError::new(module, expr.span, "inline array requires a value record"));
                    };
                    let Value::Int(index) = self.eval(module, scopes, fixed.index)? else {
                        return Err(RuntimeError::new(module, expr.span, "inline array requires an int32 index"));
                    };
                    let Some(slot) = fixed.checked_slot(index) else {
                        let message = crate::ir::PACKED_INDEX_ERROR;
                        let mut error = RuntimeError::new(module, expr.span, message);
                        error.captured_task_panic = self.capture_task_panic(message);
                        return Err(error);
                    };
                    return unpack_record_part(slot, &bits)
                        .ok_or_else(|| RuntimeError::new(module, expr.span, "invalid checked inline element"));
                }
                if let Some(fixed) = FixedFieldIndex::lower(project, expr)
                    .map_err(|e| RuntimeError::new(module, expr.span, e))?
                {
                    let Value::Record(bits) = self.eval(module, scopes, fixed.receiver)? else {
                        return Err(RuntimeError::new(module, expr.span, "inline array requires a value record"));
                    };
                    return unpack_record_part(fixed.slot, &bits)
                        .ok_or_else(|| RuntimeError::new(module, expr.span, "invalid checked inline element"));
                }
                let plan = IndexPlan::lower(expr, &project.types)
                    .ok_or_else(|| RuntimeError::new(module, expr.span, "missing checked indexing plan"))?;
                let (base, index, kind) = (plan.base, plan.index, plan.storage.kind());
                let target = self.eval(module, scopes, base)?;
                let idx = self.eval(module, scopes, index)?;
                let i = idx.as_i64().unwrap_or(-1);
                let loaded = match (kind, target) {
                    (IndexKind::Sequence, Value::Array(items) | Value::List(items)) => {
                        let items = items.borrow();
                        kind.checked_offset(i, items.len()).map(|offset| items[offset].clone())
                    }
                    (IndexKind::Bytes, Value::Bytes(data)) => {
                        let data = data.borrow();
                        kind.checked_offset(i, data.len()).map(|offset| Value::Int(data[offset] as i64))
                    }
                    (IndexKind::View, Value::MemView(view)) => {
                        let data = view.data.borrow();
                        let offset = kind
                            .checked_offset(i, view.len)
                            .map_err(|bounds| self.index_bounds_failure(module, expr.span, bounds))?;
                        let at = memview_backing_position(&view, offset, data.len())
                            .map_err(|message| RuntimeError::new(module, expr.span, message)
                                .with_code(crate::trap::VIEW_EXPIRED))?;
                        Ok(Value::Int(data[at] as i64))
                    }
                    (_, other) => return Err(RuntimeError::new(
                        module,
                        expr.span,
                        format!("cannot index `{}`", other.type_name()),
                    )),
                };
                loaded.map_err(|bounds| self.index_bounds_failure(module, expr.span, bounds))
            }
            ExprKind::Array(_) => {
                let plan = SequenceLiteralPlan::lower(expr, &ty).ok_or_else(|| {
                    RuntimeError::new(module, expr.span, "missing checked sequence literal plan")
                })?;
                let mut values = Vec::with_capacity(plan.items.len());
                for item in plan.items {
                    values.push(self.eval(module, scopes, item)?);
                }
                Ok(match plan.kind {
                    SequenceKind::List => Value::list(values),
                    SequenceKind::Array | SequenceKind::ReadOnlyList => Value::array(values),
                })
            }
            ExprKind::StructLit { .. } => {
                let project = self.project.clone().ok_or_else(|| {
                    RuntimeError::new(module, expr.span, "no program loaded")
                })?;
                let plan = ConstructorPlan::lower(&project, expr)
                    .map_err(|e| RuntimeError::new(module, expr.span, e))?;
                let definition = plan.definition;
                if project.value_layout(&definition.key).is_some_and(|l| !l.is_pod()) {
                    return Err(RuntimeError::new(module, expr.span, "unproved owning record construction"));
                }
                let mut values = if definition.is_value {
                    Vec::new()
                } else {
                    Vec::with_capacity(definition.fields.len())
                };
                let mut bits = [0u32; 4];
                for field in plan.initializers() {
                    let field = field.map_err(|e| RuntimeError::new(module, expr.span, e))?;
                    let invalid_field = || RuntimeError::new(
                        module, expr.span, format!("invalid value for field `{}`", field.name)
                    );
                    if let Some(elements) = field.fixed_elements()
                        .map_err(|e| RuntimeError::new(module, expr.span, e))?
                    {
                        for (slot, item) in elements {
                            let value = self.eval(module, scopes, item)?;
                            pack_record_part(slot, &mut bits, value).ok_or_else(invalid_field)?;
                        }
                        continue;
                    }
                    let value = self.eval(module, scopes, field.expression)?;
                    if let Some(slot) = field.register {
                        pack_record_part(slot, &mut bits, value).ok_or_else(invalid_field)?;
                    } else {
                        values.push((field.name.to_string(), value));
                    }
                }
                if definition.is_value {
                    return Ok(Value::Record(bits));
                }
                Ok(Value::obj(Obj {
                    key: definition.key.clone(),
                    name: definition.name.clone(),
                    fields: values,
                }))
            }
        }
    }

    fn match_pattern(
        &mut self,
        module: usize,
        scopes: &mut Vec<HashMap<String, Value>>,
        subject: &Value,
        pattern: PatternPlan<'_>,
    ) -> Result<bool, RuntimeError> {
        match pattern {
            PatternPlan::Any => Ok(true),
            PatternPlan::InlineSum(variant, _) => Ok(subject.inline_variant() == Some(variant)),
            PatternPlan::PayloadCase(case, _) => Ok(case.matches(subject)),
            PatternPlan::Constant(e) => Ok(values_equal(subject, &self.eval(module, scopes, e)?)),
            PatternPlan::Sequence(sequence) => {
                let (Value::Array(values) | Value::List(values)) = subject else {
                    return Ok(false);
                };
                let values = values.borrow();
                if !sequence.length().accepts(values.len()) {
                    return Ok(false);
                }
                for (index, part) in sequence.parts() {
                    let at = index.resolve(values.len()).expect("guarded match pattern index");
                    if !self.match_pattern(module, scopes, &values[at], part)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
        }
    }

    fn eval_call(
        &mut self,
        module: usize,
        scopes: &mut Vec<HashMap<String, Value>>,
        expr: &Expr,
        await_call: Option<AwaitCallFrame>,
    ) -> Result<Value, RuntimeError> {
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
        let _ = await_call;
        if let Some(project) = self.project.as_deref() {
            if let Some(plan) = crate::ir::dense_list_call(project, module, expr)
                .map_err(|e| RuntimeError::new(module, expr.span, e))?
            {
                return self.eval_dense_list(module, scopes, plan, expr.span);
            }
            if let Some(plan) = crate::ir::packed_span_call(project, module, expr)
                .map_err(|e| RuntimeError::new(module, expr.span, e))?
            {
                return self.eval_packed_span(module, scopes, plan, expr.span);
            }
            if let Some(plan) = crate::ir::packed_call(project, module, expr)
                .map_err(|e| RuntimeError::new(module, expr.span, e))?
            {
                return self.packed_method(module, scopes, plan, expr.span);
            }
        }
        let resolution = self.resolution(expr.id);
        let plan = Call::lower(expr, &resolution)
            .ok_or_else(|| RuntimeError::new(module, expr.span, "unresolved function call"))?;
        let span = expr.span;
        #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if self.managed_task_scope.is_some()
            && matches!(plan.target, CallTarget::Builtin("Task.Launch"))
        {
            return self.launch_managed_task(module, scopes, expr.id, plan, span);
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        let checked_join = await_call.map(|frame| frame.bind(expr, plan).ok_or_else(|| {
            RuntimeError::new(module, span, "invalid checked ordinary await call")
                .with_code("E_VIEW_ASYNC_UNPROVEN")
        })).transpose()?;
        if let Some(assertion) = plan.assertion().map_err(|why| RuntimeError::new(module, span, why))? {
            let values = self.eval_args(module, scopes, assertion.operands())?;
            let class_equal = self.project.as_deref().and_then(|project| {
                let [left, right] = values.as_slice() else { return None };
                ClassEqualityPlan::lower(project, expr).ok().flatten()
                    .map(|plan| plan.evaluate(left, right))
            });
            return crate::builtins::apply_assertion(self, assertion.failure, &values, class_equal, module, span);
        }
        match plan.target {
            CallTarget::Function { module: target, name, .. }
            | CallTarget::Extension { module: target, name, .. } => {
                let operands = plan.operands();
                let mut values = Vec::with_capacity(operands.size_hint().0);
                for (i, operand) in operands.enumerate() {
                    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                    if let Some((slot, awaited)) = checked_join.filter(|(slot, _)| *slot == i) {
                        use crate::ir::OrdinaryAwaitOperand;
                        debug_assert_eq!(values.len(), slot);
                        let result = match awaited {
                            OrdinaryAwaitOperand::Join(frame) =>
                                self.wait_checked_frame(module, scopes, operand, frame, &values, None, None),
                            OrdinaryAwaitOperand::Bridge(bridge) =>
                                self.eval_await_bridge(module, scopes, operand, bridge, &values),
                        }?;
                        values.push(result);
                        continue;
                    }
                    if plan.takes_argument(i) {
                        if let ExprKind::Ident(name) = &operand.kind {
                            let slot = scopes.iter_mut().rev()
                                .find_map(|scope| scope.get_mut(name))
                                .ok_or_else(|| RuntimeError::new(module, operand.span, "invalid checked take local"))?;
                            values.push(std::mem::replace(slot, Value::Void));
                            continue;
                        }
                    }
                    values.push(self.eval(module, scopes, operand)?);
                }
                let owns_rc = |operand: &Expr| self.expr_type(operand.id).owns_rc_handle();
                let checked = plan.requires_checked_direct_call() || owns_rc(expr) || plan.operands().any(owns_rc)
                    || self.project.as_ref().is_some_and(|project| {
                        plan.carries_direct_payload(expr.id, &project.types)
                    });
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                if self.enter_stock_typed_helper(expr, target, name, &values)? {
                    let result = self.invoke_function(target, name, values, span, checked);
                    let closed = self.leave_stock_typed_helper(result.as_ref().ok());
                    return result.and_then(|value| {
                        if closed { Ok(value) } else {
                            Err(RuntimeError::new(target, span, "typed task helper returned with incomplete custody")
                                .with_code("E_TYPED_TASK_STATE"))
                        }
                    });
                }
                self.invoke_function(target, name, values, span, checked)
            }
            CallTarget::Builtin("Channel.Select") => {
                let pair = crate::ir::ChannelSelectPair::bind(
                    plan.arguments(),
                    &self.project.as_ref().expect("checked project").types,
                ).map_err(|err| RuntimeError::new(module, span, err))?;
                let left = self.eval(module, scopes, pair.left)?;
                let right = self.eval(module, scopes, pair.right)?;
                crate::builtins::channel_select_pair(self, &left, &right, module, span)
            }
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            CallTarget::Builtin(name @ ("Task.Launch" | "Task.LaunchScoped"))
                if (plan.arguments().len() == 1 || self.ordinary_owner.is_some())
                    && self.project.as_ref().and_then(|project| project.checked_task_leaf(expr.id)).is_some() =>
            {
                let Some((target, captured)) = plan.arguments().split_first() else {
                    return Err(RuntimeError::new(module, span, "invalid checked task leaf"));
                };
                // The pure named target is evaluated first as on the ordinary
                // path. Bind the exact site before evaluating any capture.
                let function = self.eval(module, scopes, target)?;
                let Some((worker, link)) = self.project.as_ref().and_then(|project| {
                    project.checked_task_leaf_call(expr.id, name, plan.arguments())
                }) else {
                    return Err(RuntimeError::new(module, span, "missing checked task leaf"));
                };
                if !matches!(&function, Value::Fn(f) if worker == format!("m{}::{}", f.module, f.name)) {
                    return Err(RuntimeError::new(module, span, "invalid checked task leaf worker"));
                }
                let scoped = link == crate::checker::CheckedTaskLeafLink::Linked;
                let values = self.eval_args(module, scopes, captured)?;
                if !captured.is_empty() {
                    if !matches!(values.as_slice(), [Value::Bool(_)]) {
                        return Err(RuntimeError::new(module, span, "invalid checked Task Bool capture"));
                    }
                    self.admit_builtin(name, module, span)?;
                }
                self.launch_task(module, function, values, None, scoped, true, span)
            }
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            CallTarget::Builtin("Task.Launch") => {
                let direct_main = self.publication_phase == PublicationPhase::OneShotMain
                    && self.call_depth == 1 && !self.in_worker;
                let join = self.ordinary_owner.as_ref().and_then(|owner| owner.join_offer(direct_main))
                    .and_then(|admission| self.project.as_ref().and_then(|project| {
                        ordinary_join::OrdinaryJoinPlan::prove(project, expr, admission)
                    }));
                let park = join.map(OrdinaryParkPlan::Join).or_else(|| {
                    if !direct_main || !self.mocks.is_empty()
                        || !self.ordinary_owner.as_ref().is_some_and(|owner| owner.is_fresh_global_free_entry())
                    {
                        return None;
                    }
                    ordinary_receive::OrdinaryReceivePlan::prove(self.project.as_deref()?, expr)
                        .map(OrdinaryParkPlan::Receive)
                });
                let values = self.eval_args(module, scopes, plan.operands())?;
                #[cfg(test)]
                if direct_main {
                    if let (Some(witness), [Value::Fn(_), a @ Value::Obj(_), b @ Value::Obj(_)]) =
                        (&mut self.receive_capture_witness, values.as_slice())
                    {
                        // Test-only cleanup escrow: observe even if the real
                        // path falls back. Adds no plan, authority or handles.
                        witness.push((a.clone(), b.clone()));
                    }
                }
                if let Some(park) = park {
                    let mut values = values.into_iter();
                    self.admit_builtin("Task.Launch", module, span)?;
                    // Same argument effects/order as the ordinary builtin.
                    // Proof includes this exact checked direct FnRef and arity.
                    let function = values.next().expect("checked ordinary park function argument");
                    return self.launch_task_impl(
                        module, function, values.collect(), None, false, false, span,
                        Some(park), TaskTransport::Legacy,
                    );
                }
                let arc_capture = match values.as_slice() {
                    [Value::Fn(target), Value::Arc(_)] => Some((target, TaskTransport::MoveArc)),
                    [Value::Fn(target), Value::Arc(left), Value::Arc(right)]
                        if !Arc::ptr_eq(left, right) => Some((target, TaskTransport::MoveArcPair)),
                    _ => None,
                };
                if let Some((target, transport)) = arc_capture {
                    if direct_main && self.mocks.is_empty()
                        && self.project.as_deref().is_some_and(|project| {
                            project.binds_arc_task_handoff(expr.id, plan.arguments(), target.module, &target.name)
                        })
                        && self.ordinary_owner.as_ref().is_some_and(|owner| owner.is_fresh_global_free_entry())
                    {
                        // The captures are already evaluated. In particular,
                        // true aliases use the unchanged ordinary path with
                        // those values; do not reread either caller binding.
                        self.admit_builtin("Task.Launch", module, span)?;
                        let mut values = values.into_iter();
                        let function = values.next().expect("checked direct Task target");
                        return self.launch_task_impl(
                            module, function, values.collect(), None, false, false, span,
                            None, transport,
                        );
                    }
                }
                crate::builtins::call_builtin(self, "Task.Launch", values, module, span)
            }
            CallTarget::Builtin("Net.TcpSendWindow") => {
                if !self.project.as_ref().is_some_and(|p| p.is_checked_tcp_send_window(module, expr)) {
                    return Err(RuntimeError::new(module, span, "missing checked TCP send window site"));
                }
                if self.allowed_modules.as_ref().is_some_and(|allowed|
                    !allowed.contains("Net") || !allowed.contains("Bytes"))
                {
                    return Err(RuntimeError::new(module, span, "TCP send windows require Net and Bytes capabilities"));
                }
                let [socket, owner, start, end] = plan.arguments() else {
                    return Err(RuntimeError::new(module, span, "invalid checked TCP send window operands"));
                };
                // The dedicated operation never creates a Wang MemView or
                // allocates a Vec for its operands.
                let values = [
                    self.eval(module, scopes, socket)?,
                    self.eval(module, scopes, owner)?,
                    self.eval(module, scopes, start)?,
                    self.eval(module, scopes, end)?,
                ];
                crate::builtins::send_checked_tcp_window(self, &values, module, span)
            }
            CallTarget::Builtin("Bytes.TryGrow") => {
                if !self.project.as_ref().is_some_and(|p| p.is_checked_byte_grow(module, expr)) {
                    return Err(RuntimeError::new(module, span, "missing checked byte growth site"));
                }
                let values = self.eval_args(module, scopes, plan.operands())?;
                let [Value::Bytes(owner), Value::Int(length)] = values.as_slice() else {
                    return Err(RuntimeError::new(module, span, "invalid checked byte growth operands"));
                };
                let mut data = owner.try_borrow_mut()
                    .map_err(|_| RuntimeError::new(module, span, "byte owner is still borrowed"))?;
                Ok(Value::Bool(try_grow_bytes(&mut data, *length)))
            }
            #[cfg(not(target_arch = "wasm32"))]
            CallTarget::Builtin(name) if crate::ir::OrderedAtomicOp::from_builtin(name).is_some() => {
                let project = self.project.as_ref()
                    .ok_or_else(|| RuntimeError::new(module, span, "missing checked atomic project"))?;
                let atomic = crate::ir::OrderedAtomicCall::checked(plan, &project.types)
                    .map_err(|why| RuntimeError::new(module, span, why))?
                    .ok_or_else(|| RuntimeError::new(module, span, "missing checked atomic call"))?;
                let values = self.eval_args(module, scopes, atomic.operands())?;
                crate::builtins::call_checked_ordered_atomic(self, atomic.op(), &values, module, span)
            }
            CallTarget::ResultCombinator { name, input, output, callback_module, callback_name } => {
                let name = name;
                let input = input;
                let output = output;
                let callback_module = callback_module;
                let callback_name = callback_name;
                let [receiver, callback] = plan.arguments() else {
                    return Err(RuntimeError::new(module, span, "invalid Result combinator operands"));
                };
                let value = self.eval(module, scopes, receiver)?;
                if value.inline_layout() != Some(input) {
                    return Err(RuntimeError::new(module, span, "Result combinator input layout mismatch"));
                }
                let variant = value.inline_variant()
                    .ok_or_else(|| RuntimeError::new(module, span, "Result combinator expects a Result"))?;
                let payload = value.inline_payload();
                let call_callback = match name {
                    "Result.Map" | "Result.AndThen" => variant == crate::types::InlineVariant::Ok,
                    "Result.MapErr" | "Result.OrElse" => variant == crate::types::InlineVariant::Err,
                    _ => false,
                };
                if !call_callback {
                    return Value::sum_value(output, variant, payload.as_ref())
                        .ok_or_else(|| RuntimeError::new(module, span, "Result combinator output layout mismatch"));
                }
                let callback_value = self.eval(module, scopes, callback)?;
                if !matches!(&callback_value, Value::Fn(f) if f.module == callback_module && f.name == callback_name) {
                    return Err(RuntimeError::new(module, span, "Result combinator callback must be the checked named function"));
                }
                let Some(payload) = payload else {
                    return Err(RuntimeError::new(module, span, "Result combinator payload missing"));
                };
                let mapped = self.call_function(callback_module, callback_name, vec![payload.clone()], span)?;
                match name {
                    "Result.Map" => Value::sum_value(output, crate::types::InlineVariant::Ok, Some(&mapped))
                        .ok_or_else(|| RuntimeError::new(module, span, "Result.Map output layout mismatch")),
                    "Result.MapErr" => Value::sum_value(output, crate::types::InlineVariant::Err, Some(&mapped))
                        .ok_or_else(|| RuntimeError::new(module, span, "Result.MapErr output layout mismatch")),
                    "Result.AndThen" | "Result.OrElse" => {
                        if mapped.inline_layout() != Some(output) {
                            return Err(RuntimeError::new(module, span, "Result combinator callback returned the wrong Result layout"));
                        }
                        Ok(mapped)
                    }
                    _ => Err(RuntimeError::new(module, span, "unknown Result combinator")),
                }
            }
            CallTarget::Builtin(name) => {
                let values = self.eval_args(module, scopes, plan.operands())?;
                if name == "Reflect.FieldSet" {
                    let project = self.project.as_ref().expect("checked project");
                    if let Some(write) = crate::reflection::FieldWrite::bind(project, plan.arguments()) {
                        return write.apply(project, values).map_err(|error| RuntimeError::new(module, span, error));
                    }
                }
                crate::builtins::call_builtin(self, name, values, module, span)
            }
            CallTarget::ReadWindow { module: target, reader }
            | CallTarget::WriteWindow { module: target, writer: reader } => {
                let write = matches!(plan.target, CallTarget::WriteWindow { .. });
                let operands = self.eval_args(module, scopes, plan.operands())?;
                let [Value::Bytes(owner), Value::Int(start), Value::Int(end)] = operands.as_slice() else {
                    return Err(RuntimeError::new(module, span, "invalid checked byte window operands"));
                };
                let view = read_window_view(owner, *start, *end)
                    .ok_or_else(|| RuntimeError::new(module, span, "read window range out of bounds"))?;
                if write {
                    let key = format!("m{target}::{reader}");
                    let project = self.project.clone();
                    let writer = project.as_ref()
                        .and_then(|p| p.functions.get(&key))
                        .filter(|f| f.is_window_writer())
                        .ok_or_else(|| RuntimeError::new(module, span, "invalid checked window writer"))?;
                    self.invoke_resolved_function(writer, target, vec![view], span, true)
                } else {
                    self.invoke_function(target, reader, vec![view], span, false)
                }
            }
            CallTarget::PayloadCase(case) => {
                let payload = match plan.arguments() {
                    [] => None,
                    [arg] => Some(self.eval(module, scopes, arg)?),
                    _ => return Err(RuntimeError::new(module, span, "invalid checked named enum arity")),
                };
                case.encode(payload).ok_or_else(|| RuntimeError::new(module, span, "invalid checked named enum payload"))
            }
            CallTarget::InlineSum { variant, layout } => {
                if layout.owns_rc() {
                    return match (variant, plan.arguments()) {
                        (crate::types::InlineVariant::None, []) => Ok(Value::LocalRcOption(crate::value::LocalRcOption::None)),
                        _ => Err(RuntimeError::new(module, span, "an owned Some requires Weak.Upgrade")),
                    };
                }
                let payload = match plan.arguments() {
                    [] => None,
                    [arg] => Some(self.eval(module, scopes, arg)?),
                    _ => return Err(RuntimeError::new(module, span, "invalid checked inline-sum arity")),
                };
                Value::sum_value(layout, variant, payload.as_ref())
                    .ok_or_else(|| RuntimeError::new(module, span, "invalid checked inline-sum payload"))
            }
            CallTarget::Fma32 => {
                use crate::ir::{Fma32, NumericTrap};
                let invalid = || RuntimeError::new(module, span, NumericTrap::InvalidFma32Carrier.message())
                    .with_code(crate::trap::FMA32_CARRIER);
                let [a, b, c] = plan.arguments() else { return Err(invalid()) };
                for arg in [a, b, c] {
                    if self.expr_type(arg.id) != Fma32::ty() {
                        return Err(invalid());
                    }
                }
                let mut values = [0.0; 3];
                for (slot, arg) in values.iter_mut().zip([a, b, c]) {
                    let Value::Float(value) = self.eval(module, scopes, arg)? else {
                        return Err(invalid());
                    };
                    *slot = value;
                }
                Fma32::evaluate(values).map(Value::Float).ok_or_else(invalid)
            }
            CallTarget::IntegerShift(op) => {
                let input = plan.operands().next()
                    .filter(|input| self.expr_type(input.id) == op.integer().ty())
                    .ok_or_else(|| RuntimeError::new(module, span, "invalid checked shift operand"))?;
                let value = self.eval(module, scopes, input)?;
                op.evaluate(value)
                    .ok_or_else(|| RuntimeError::new(module, span, "invalid checked shift value"))
            }
            CallTarget::Simd(op) => {
                let values = self.eval_args(module, scopes, plan.operands())?;
                crate::builtins::call_simd(op, &values, module, span)
            }
            CallTarget::BuiltinMethod { name, receiver } => {
                if let Some(project) = self.project.as_ref() {
                    if let Some(read) = crate::ir::CheckedQueueRead::checked(
                        plan, &project.types, project.types.get(expr.id as usize),
                    ).map_err(|why| RuntimeError::new(module, span, why))? {
                        let queue = self.eval(module, scopes, read.receiver)?;
                        return crate::builtins::call_checked_queue_read(read.op, queue, module, span);
                    }
                    if let Some(access) = crate::ir::CheckedMapAccess::checked(
                        plan, &project.types, project.types.get(expr.id as usize),
                    ).map_err(|why| RuntimeError::new(module, span, why))? {
                        let map = self.eval(module, scopes, access.receiver)?;
                        let key = self.eval(module, scopes, access.key)?;
                        return crate::builtins::call_checked_map_access(access.op, map, key, module, span);
                    }
                    let transfer = crate::ir::ChannelTransferCall::checked(
                        plan, &project.types, project.types.get(expr.id as usize),
                    ).map_err(|why| RuntimeError::new(module, span, why))?;
                    if let Some(transfer) = transfer {
                        let channel = self.eval(module, scopes, transfer.receiver)?;
                        let args = self.eval_args(module, scopes, transfer.args)?;
                        return crate::builtins::call_checked_channel_transfer(
                            self, transfer.op, transfer.word(), channel, args, module, span,
                        );
                    }
                }
                let receiver = self.eval(module, scopes, receiver)?;
                let values = self.eval_args(module, scopes, plan.arguments())?;
                crate::builtins::call_method(self, name, receiver, values, module, span)
            }
            CallTarget::UserMethod { key, receiver } => {
                let receiver = self.eval(module, scopes, receiver)?;
                let values = self.eval_args(module, scopes, plan.arguments())?;
                self.call_method(key, receiver, values, span)
            }
            CallTarget::InterfaceMethod { method, receiver, .. } => {
                let receiver = self.eval(module, scopes, receiver)?;
                let runtime_key = match &receiver {
                    Value::Obj(obj) => format!("{}::{}", obj.borrow().key, method),
                    _ => {
                        return Err(RuntimeError::new(
                            module,
                            span,
                            "interface method receiver is not a class instance",
                        ))
                    }
                };
                let values = self.eval_args(module, scopes, plan.arguments())?;
                self.call_method(&runtime_key, receiver, values, span)
            }
        }
    }

    fn eval_args<'a>(
        &mut self,
        module: usize,
        scopes: &mut Vec<HashMap<String, Value>>,
        args: impl IntoIterator<Item = &'a Expr>,
    ) -> Result<Vec<Value>, RuntimeError> {
        args.into_iter()
            .map(|arg| self.eval(module, scopes, arg))
            .collect()
    }

    fn write_place(
        &mut self,
        module: usize,
        scopes: &mut Vec<HashMap<String, Value>>,
        place: Place<'_>,
        span: Span,
        value: Value,
    ) -> Result<(), RuntimeError> {
        match place {
            Place::Local(name) => {
                let slot = scopes
                    .iter_mut()
                    .rev()
                    .find_map(|scope| scope.get_mut(name))
                    .ok_or_else(|| RuntimeError::new(module, span, format!("unknown local `{name}`")))?;
                // Acquire first, publish, then release the outgoing owner.
                drop(std::mem::replace(slot, value));
                Ok(())
            }
            Place::Global { module: target_module, name } => {
                let key = format!("m{target_module}::{name}");
                let slot = self.globals.get_mut(&key)
                    .ok_or_else(|| RuntimeError::new(module, span, format!("unknown global `{name}`")))?;
                *slot = value;
                Ok(())
            }
            Place::Field { base, name } => {
                let object = self.eval(module, scopes, base)?;
                match object {
                    Value::Obj(obj) => {
                        let mut obj = obj.borrow_mut();
                        if let Some(slot) = obj.get_mut(name) {
                            *slot = value;
                            Ok(())
                        } else {
                            Err(RuntimeError::new(
                                module,
                                span,
                                format!("object has no field `{}`", name),
                            ))
                        }
                    }
                    other => Err(RuntimeError::new(
                        module,
                        span,
                        format!("cannot assign a field of `{}`", other.type_name()),
                    )),
                }
            }
            Place::PackedRecord { declaration, layout, index } => {
                let Value::Record(words) = value else {
                    return Err(RuntimeError::new(module, span, "invalid packed row value"));
                };
                let index = self.eval(module, scopes, index)?;
                let Value::Int(index) = index else {
                    return Err(RuntimeError::new(module, span, "invalid packed row index"));
                };
                // Do not borrow a range across RHS or index evaluation: either
                // can enter another function and move the reusable arena.
                self.packed_local_words
                    .write(declaration, layout, index, words)
                    .ok_or_else(|| RuntimeError::new(module, span, crate::ir::PACKED_INDEX_ERROR))
            }
            Place::Index { base, index } => {
                let array = self.eval(module, scopes, base)?;
                let idx = self.eval(module, scopes, index)?;
                let i = idx.as_i64().unwrap_or(-1);
                match array {
                    Value::Array(items) | Value::List(items) => {
                        let mut items = items.borrow_mut();
                        if i < 0 || i as usize >= items.len() {
                            return Err(RuntimeError::new(
                                module,
                                span,
                                format!("array index {} out of bounds (length {})", i, items.len()),
                            ).with_code(crate::trap::BOUNDS));
                        }
                        items[i as usize] = value;
                        Ok(())
                    }
                    Value::Bytes(data) => {
                        let mut d = data.borrow_mut();
                        if i < 0 || i as usize >= d.len() {
                            return Err(RuntimeError::new(
                                module,
                                span,
                                format!("byte[] index {} out of bounds (length {})", i, d.len()),
                            ).with_code(crate::trap::BOUNDS));
                        }
                        let byte = value.as_u64().unwrap_or(0) as u8;
                        d[i as usize] = byte;
                        Ok(())
                    }
                    Value::MemView(view) => {
                        let mut d = view.data.borrow_mut();
                        if i < 0 || i as usize >= view.len {
                            return Err(RuntimeError::new(
                                module,
                                span,
                                format!(
                                    "memview index {} out of bounds (view length {})",
                                    i, view.len
                                ),
                            ).with_code(crate::trap::BOUNDS));
                        }
                        let at = memview_backing_position(&view, i as usize, d.len())
                            .map_err(|message| RuntimeError::new(module, span, message)
                                .with_code(crate::trap::VIEW_EXPIRED))?;
                        let byte = value.as_u64().unwrap_or(0) as u8;
                        d[at] = byte;
                        Ok(())
                    }
                    other => Err(RuntimeError::new(
                        module,
                        span,
                        format!("cannot assign an index of `{}`", other.type_name()),
                    )),
                }
            }
        }
    }

    fn index_bounds_failure(
        &mut self, module: usize, span: Span, bounds: IndexOutOfBounds,
    ) -> RuntimeError {
        let mut error = RuntimeError::new(module, span, bounds.to_string())
            .with_code(crate::trap::BOUNDS);
        error.captured_task_panic = self.capture_task_panic(bounds.kind.task_bounds_message());
        error
    }

    fn numeric_failure(&mut self, module: usize, span: Span, trap: NumericTrap) -> RuntimeError {
        let message = trap.message();
        let mut error = RuntimeError::new(module, span, message).with_code(trap.diagnostic_code());
        error.captured_task_panic = self.capture_task_panic(message);
        error
    }

    fn binary_values(
        &mut self,
        module: usize,
        span: Span,
        op: BinOp,
        left: Value,
        right: Value,
        ty: &Type,
    ) -> Result<Value, RuntimeError> {
        use BinOp::*;
        if let (Value::Float(left), Value::Float(right), Some(relation)) =
            (&left, &right, FloatRelation::lower(op))
        {
            return relation
                .evaluate(*left, *right)
                .map(Value::Bool)
                .map_err(|trap| self.numeric_failure(module, span, trap));
        }
        match op {
            Add if matches!(left, Value::Str(_)) || matches!(right, Value::Str(_)) => {
                Ok(Value::str(format!("{}{}", left.display(), right.display())))
            }
            Eq => Ok(Value::Bool(values_equal(&left, &right))),
            Ne => Ok(Value::Bool(!values_equal(&left, &right))),
            Lt | Le | Gt | Ge => {
                let ordering = match (&left, &right) {
                    (Value::Str(a), Value::Str(b)) => a.cmp(b),
                    (Value::Int(a), Value::Int(b)) => a.cmp(b),
                    (Value::UInt(a), Value::UInt(b)) => a.cmp(b),
                    _ => {
                        return Err(RuntimeError::new(
                            module,
                            span,
                            format!(
                                "cannot compare `{}` and `{}`",
                                left.type_name(),
                                right.type_name()
                            ),
                        ))
                    }
                };
                use std::cmp::Ordering::*;
                let result = match op {
                    Lt => ordering == Less,
                    Le => ordering != Greater,
                    Gt => ordering == Greater,
                    Ge => ordering != Less,
                    _ => unreachable!(),
                };
                Ok(Value::Bool(result))
            }
            Add | Sub | Mul | Div | Mod => match ty {
                Type::Int(_) | Type::UInt(_) => {
                    let integer = crate::ir::Integer::of(ty).unwrap();
                    let a = left.as_i64().ok_or_else(|| RuntimeError::new(module, span, "expected integer"))?;
                    let b = right.as_i64().ok_or_else(|| RuntimeError::new(module, span, "expected integer"))?;
                    let bits = integer.checked_arithmetic(op, a, b).map_err(|error| match error {
                        IntegerArithmeticError::Trap(trap) => self.numeric_failure(module, span, trap),
                        IntegerArithmeticError::InvalidOperator => {
                            RuntimeError::new(module, span, "invalid integer operation")
                        }
                    })?;
                    Ok(int_value(bits, ty))
                }
                Type::Float(float_ty) => {
                    let a = left.as_f64().unwrap_or(0.0);
                    let b = right.as_f64().unwrap_or(0.0);
                    let raw = match op {
                        Add => a + b,
                        Sub => a - b,
                        Mul => a * b,
                        Div => a / b,
                        Mod => crate::ir::float_remainder(a, b),
                        _ => unreachable!(),
                    };
                    Ok(float_value(raw, &Type::Float(*float_ty)))
                }
                _ => Err(RuntimeError::new(
                    module,
                    span,
                    format!("invalid arithmetic result type `{}`", ty),
                )),
            },
            And | Or => unreachable!(),
        }
    }
}

fn cond_truthy(value: &Value, module: usize, span: Span) -> Result<bool, RuntimeError> {
    match value {
        Value::Bool(v) => Ok(*v),
        other => Err(RuntimeError::new(
            module,
            span,
            format!("expected `bool`, found `{}`", other.type_name()),
        )),
    }
}

fn int_value(v: i64, ty: &Type) -> Value {
    match ty {
        Type::UInt(u) => Value::UInt(u.wrap(v as u64)),
        Type::Int(i) => Value::Int(i.wrap(v)),
        Type::Float(_) => float_value(v as f64, ty),
        _ => Value::Int(v),
    }
}

fn uint_wrap(v: u64, ty: &Type) -> u64 {
    match ty {
        Type::UInt(u) => u.wrap(v),
        _ => v,
    }
}

fn float_value(v: f64, ty: &Type) -> Value {
    match ty {
        Type::Float(FloatTy::F32) => Value::Float((v as f32) as f64),
        _ => Value::Float(v),
    }
}

fn cast_value(
    value: Value,
    ty: &Type,
    source: Option<&Type>,
    project: Option<&CheckedProject>,
    module: usize,
    span: Span,
) -> Result<Value, RuntimeError> {
    if source.is_some_and(|from| from.restores_erased_channel(ty)) {
        return Err(RuntimeError::new(
            module,
            span,
            "cannot restore a typed channel from an erased value",
        ));
    }
    if matches!(source, Some(Type::Any)) {
        return checked_any_cast(value, ty, project, module, span);
    }
    match ty {
        Type::Int(int_ty) => Ok(Value::Int(int_ty.wrap(value.as_i64().unwrap_or(0)))),
        Type::UInt(uint_ty) => Ok(Value::UInt(uint_ty.wrap(value.as_u64().unwrap_or(0)))),
        Type::Float(f) => Ok(float_value(value.as_f64().unwrap_or(0.0), &Type::Float(*f))),
        Type::Bool => match value {
            Value::Bool(v) => Ok(Value::Bool(v)),
            Value::Int(v) => Ok(Value::Bool(v != 0)),
            Value::UInt(v) => Ok(Value::Bool(v != 0)),
            other => Err(RuntimeError::new(
                module,
                span,
                format!("cannot cast `{}` to `bool`", other.type_name()),
            )),
        },
        _ => Ok(value),
    }
}

#[test]
fn any_integer_recovery_restores_the_written_vm_tag() {
    use crate::types::{IntTy, UIntTy};
    let cast = |v, to| checked_any_cast(v, &to, None, 0, Span::default());
    assert!(matches!(
        cast(Value::UInt(255), Type::Int(IntTy::I16)),
        Ok(Value::Int(255))
    ));
    assert!(matches!(
        cast(Value::Int(127), Type::UInt(UIntTy::U8)),
        Ok(Value::UInt(127))
    ));
    assert!(matches!(
        cast(Value::UInt(u64::MAX), Type::UInt(UIntTy::U64)),
        Ok(Value::UInt(u64::MAX))
    ));
}

/// A cast out of `any` is a real runtime type assertion. Never silently turn a
/// mismatched dynamic value into a zero value or an unrelated object.
fn checked_any_cast(
    value: Value,
    ty: &Type,
    project: Option<&CheckedProject>,
    module: usize,
    span: Span,
) -> Result<Value, RuntimeError> {
    let ok = match ty {
        Type::Any | Type::TypeParam => true,
        Type::GenericSlot { .. } => false,
        Type::Void => matches!(value, Value::Void),
        Type::InlineSum(_) | Type::RcOption(_) => false, // unavailable through the checked Any boundary
        Type::Bool => matches!(value, Value::Bool(_)),
        Type::Int32x4 => matches!(value, Value::Int32x4(_)),
        Type::Float32x4 => false, // a register vector cannot cross the Any boundary
        Type::Int(_) | Type::UInt(_) => {
            use crate::ir::{Integer, IntegerPayload};
            let payload = match &value {
                Value::Int(v) => Some(IntegerPayload::Signed(*v)),
                Value::UInt(v) => Some(IntegerPayload::Unsigned(*v)),
                _ => None,
            };
            // Ordered comparisons require the destination tag, not just equal bits.
            match payload.zip(Integer::of(ty)).and_then(|(n, to)| n.recover(to)) {
                Some(IntegerPayload::Signed(v)) => return Ok(Value::Int(v)),
                Some(IntegerPayload::Unsigned(v)) => return Ok(Value::UInt(v)),
                None => false,
            }
        }
        Type::Float(target) => match &value {
            Value::Float(v) => *target == FloatTy::F64 || *v == (*v as f32) as f64,
            _ => false,
        },
        Type::Str => matches!(value, Value::Str(_)),
        Type::Json => matches!(value, Value::Json(_)),
        Type::Bytes => matches!(value, Value::Bytes(_)),
        Type::MemView => matches!(value, Value::MemView(_)),
        Type::Ptr => matches!(value, Value::Ptr(_)),
        Type::Array(_) => matches!(value, Value::Array(_)),
        Type::FixedFieldArray(_) | Type::PackedFloat32List | Type::PackedFloat32Read | Type::PackedFloat32Write
        | Type::PackedInt32List | Type::PackedInt32Read | Type::PackedInt32Write
        | Type::PackedUInt32List | Type::PackedUInt32Read | Type::PackedUInt32Write => false, // no standalone runtime value
        Type::List(_) | Type::ReadOnlyList(_) => {
            matches!(value, Value::List(_) | Value::Array(_))
        }
        Type::Map(_, _) | Type::ReadOnlyMap(_, _) => matches!(value, Value::Map(_)),
        Type::Set(_) | Type::ReadOnlySet(_) => matches!(value, Value::Set(_)),
        Type::Queue(_) => matches!(value, Value::Queue(_)),
        Type::Channel(_) => false, // the opaque handle cannot prove a payload type
        Type::Rc(_) => value.is_local_rc(),
        Type::Arc(_) => matches!(value, Value::Arc(_)),
        Type::Weak(_) => matches!(value, Value::WeakRc(_) | Value::WeakArc(_)),
        Type::Arena => matches!(value, Value::Arena(_)),
        Type::ArenaRef(_) => matches!(value, Value::ArenaRef(_)),
        Type::TaskResult(_) => false,
        Type::Task => match &value {
            Value::Obj(obj) => obj.borrow().name == "Task",
            _ => false,
        },
        Type::Cancellation => matches!(value, Value::CancellationToken(_)),
        Type::Fn(_, _) => matches!(value, Value::Fn(_)),
        Type::Enum(_) | Type::PayloadEnum(_) => false, // nominal enum identity cannot be restored from erasure
        Type::Struct(key) => match &value {
            Value::Obj(obj) => {
                let obj = obj.borrow();
                match project {
                    Some(project) if project.structs.contains_key(key) => obj.key == *key,
                    Some(project) if project.interfaces.contains_key(key) => project
                        .structs
                        .get(&obj.key)
                        .map(|def| def.implements.iter().any(|implemented| implemented == key))
                        .unwrap_or(false),
                    _ => false,
                }
            }
            _ => false,
        },
        Type::LitInt(_) | Type::LitFloat(_) | Type::Error => true,
    };
    if ok {
        Ok(value)
    } else {
        Err(RuntimeError::new(
            module,
            span,
            format!(
                "cannot cast `any` holding `{}` to `{}`",
                value.type_name(),
                ty
            ),
        ))
    }
}

// Keep the owner handle. Never publish partial storage or change the original
// allocation on rejection. Capacity for prefix and tail is reserved once.
fn try_grow_bytes(data: &mut Vec<u8>, length: i64) -> bool {
    if !(0..=i64::from(i32::MAX)).contains(&length) {
        return false;
    }
    let end = length as usize;
    if end <= data.len() {
        return end == data.len();
    }
    let mut next = Vec::new();
    if next.try_reserve_exact(end).is_err() {
        return false;
    }
    next.extend_from_slice(data);
    next.resize(end, 0);
    *data = next;
    true
}

fn read_window_view(owner: &Rc<std::cell::RefCell<Vec<u8>>>, start: i64, end: i64) -> Option<Value> {
    if start < 0 || end < start || end as u64 > owner.borrow().len() as u64
        || end - start > i64::from(i32::MAX)
    {
        return None;
    }
    Some(Value::memview(Rc::clone(owner), start as usize, (end - start) as usize))
}

#[cfg(test)]
mod read_window_tests {
    use super::*;

    #[test]
    fn checked_window_points_to_the_existing_owner() {
        let data = Rc::new(std::cell::RefCell::new(vec![1, 2, 3, 4]));
        let Value::MemView(view) = read_window_view(&data, 1, 3).unwrap() else {
            panic!("expected the existing MemView representation");
        };
        assert!(Rc::ptr_eq(&view.data, &data));
        assert_eq!((view.offset, view.len), (1, 2));
        data.borrow_mut()[1] = 101;
        assert_eq!(view.data.borrow()[view.offset], 101);
        assert!(read_window_view(&data, 4, 4).is_some());
        assert!(read_window_view(&data, -1, 4).is_none());
        assert!(read_window_view(&data, 1, i64::MAX).is_none());
    }
}

// Ordinary fields and fixed elements consume exactly the same checked
// interval. Neither implementation can index beyond it or touch a neighbor.
fn pack_record_part(slot: crate::layout::ValueSlot, bits: &mut [u32; 4], value: Value) -> Option<()> {
    let dest = bits.get_mut(slot.words())?;
    match (slot.kind, value, dest) {
        (ValueFieldKind::Record, Value::Record(child), out) => {
            out.copy_from_slice(&child[..out.len()]);
        }
        (ValueFieldKind::Int64, Value::Int(n), [lo, hi]) => {
            let raw = n as u64;
            *lo = raw as u32;
            *hi = (raw >> 32) as u32;
        }
        (ValueFieldKind::UInt64, Value::UInt(n), [lo, hi]) => {
            *lo = n as u32;
            *hi = (n >> 32) as u32;
        }
        (ValueFieldKind::Int32, Value::Int(n), [word]) => *word = n as u32,
        (ValueFieldKind::UInt32, Value::UInt(n), [word]) => *word = u32::try_from(n).ok()?,
        (ValueFieldKind::Float32, Value::Float(n), [word]) => *word = (n as f32).to_bits(),
        _ => return None,
    }
    Some(())
}

fn unpack_record_part(slot: crate::layout::ValueSlot, bits: &[u32; 4]) -> Option<Value> {
    match (slot.kind, bits.get(slot.words())?) {
        (ValueFieldKind::Record, child) => {
            let mut copy = [0; 4];
            copy[..child.len()].copy_from_slice(child);
            Some(Value::Record(copy))
        }
        (ValueFieldKind::Int64, [lo, hi]) => {
            Some(Value::Int((u64::from(*lo) | (u64::from(*hi) << 32)) as i64))
        }
        (ValueFieldKind::UInt64, [lo, hi]) => Some(Value::UInt(u64::from(*lo) | (u64::from(*hi) << 32))),
        (ValueFieldKind::Int32, [word]) => Some(Value::Int(i64::from(*word as i32))),
        (ValueFieldKind::UInt32, [word]) => Some(Value::UInt(u64::from(*word))),
        (ValueFieldKind::Float32, [word]) => Some(Value::Float(f64::from(f32::from_bits(*word)))),
        _ => None,
    }
}

fn default_value(ty: &Type) -> Value {
    match ty {
        Type::Void | Type::InlineSum(_) | Type::FixedFieldArray(_)
        | Type::PackedFloat32List | Type::PackedFloat32Read | Type::PackedFloat32Write
        | Type::PackedInt32List | Type::PackedInt32Read | Type::PackedInt32Write
        | Type::PackedUInt32List | Type::PackedUInt32Read | Type::PackedUInt32Write => Value::Void, // no first-class default
        Type::Bool => Value::Bool(false),
        Type::Int(t) => Value::Int(t.wrap(0)),
        Type::Int32x4 => Value::Int32x4(Int32x4::default()),
        Type::Float32x4 => Value::Void, // concrete vectors require an initializer
        Type::UInt(t) => Value::UInt(t.wrap(0)),
        Type::Float(_) => Value::Float(0.0),
        Type::Str => Value::str(""),
        Type::Json => Value::json(serde_json::Value::Null),
        Type::Bytes => Value::bytes(Vec::new()),
        Type::MemView => Value::Void,
        Type::Ptr => Value::Void,
        Type::Array(_) => Value::array(Vec::new()),
        Type::List(_) => Value::list(Vec::new()),
        Type::Map(_, _) => Value::map(Vec::new()),
        Type::Set(_) => Value::set(Vec::new()),
        Type::Queue(_) => Value::queue(std::collections::VecDeque::new()),
        Type::Channel(_) | Type::Task | Type::TaskResult(_) | Type::Cancellation => Value::Void,
        Type::Rc(_) | Type::Arc(_) | Type::Weak(_) | Type::RcOption(_) | Type::Arena | Type::ArenaRef(_) => {
            Value::Void
        }
        Type::ReadOnlyList(_) => Value::list(Vec::new()),
        Type::ReadOnlyMap(_, _) => Value::map(Vec::new()),
        Type::ReadOnlySet(_) => Value::set(Vec::new()),
        Type::Struct(_) | Type::Enum(_) | Type::PayloadEnum(_) => Value::Void,
        Type::Fn(_, _) => Value::Void,
        Type::Any | Type::TypeParam => Value::Void,
        Type::LitInt(v) => Value::Int(*v),
        Type::LitFloat(bits) => Value::Float(f64::from_bits(*bits)),
        Type::GenericSlot { .. } | Type::Error => Value::Void,
    }
}

mod hot_key_collisions;
mod hot_snapshot;
// Entry eligibility for fresh non-watch source or rechecked archive runs.
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod root_eligibility;
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod owned_workers;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod profiling_tests;
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod ordinary_ownership_tests;

const MAX_HOT_DEPTH: usize = 32;
const MAX_HOT_DEFAULTS: usize = 65_536;

struct HotMigration<'a> {
    previous: &'a CheckedProject,
    next: &'a CheckedProject,
    schemas: crate::hot_schema::Reload<'a>,
    source_watch_lists: bool,
    class_owners: crate::hot_schema::class_handle::Owners<'a>,
    arena_owners: hot_arena_refs::Owners,
    // An address is only an identity within the live source graph. Neither
    // these keys nor the checked type IDs are written into archives.
    copies: HashMap<(usize, Type, Type), Value>,
    dropped: Vec<String>,
    defaults: usize,
}

impl<'a> HotMigration<'a> {
    fn new(
        previous: &'a CheckedProject,
        next: &'a CheckedProject,
        schemas: crate::hot_schema::Reload<'a>,
        source_watch_lists: bool,
    ) -> Self {
        Self {
            previous,
            next,
            schemas,
            source_watch_lists,
            class_owners: Default::default(),
            arena_owners: Default::default(),
            copies: HashMap::new(),
            dropped: Vec::new(),
            defaults: 0,
        }
    }

    fn migrate_hot_value(
        &mut self,
        prior: &Type,
        ty: &Type,
        old: &Value,
        path: &str,
        depth: usize,
    ) -> Result<Value, String> {
        if depth > MAX_HOT_DEPTH {
            return Err(format!("`{path}`: cyclic or too deeply nested hot state"));
        }
        // Enum slots carry an integer, not their nominal type. Check the
        // variant in both schemas even inside objects and collections.
        if matches!(prior, Type::Enum(_)) || matches!(ty, Type::Enum(_)) {
            if let (Type::Enum(a), Type::Enum(b), Value::Int(code)) = (prior, ty, old) {
                if let (Some(from), Some(to)) = (self.previous.enums.get(a), self.next.enums.get(b))
                {
                    if from.name == to.name
                        && self.schemas.modules.old[from.module] == self.schemas.modules.new[to.module]
                        && from
                            .variants
                            .iter()
                            .find(|v| v.value == *code)
                            .and_then(|v| to.variant(&v.name))
                            .is_some_and(|v| v.value == *code)
                    {
                        return Ok(old.clone());
                    }
                }
            }
            return Err(format!("`{path}`: incompatible hot enum type or variant"));
        }
        // Interfaces themselves have no object layout. Normalize the live
        // direct slot before forming the copy key so concrete aliases share
        // the very same candidate snapshot, independently of slot order.
        if depth == 0 {
            if let (Type::Struct(from), Type::Struct(to)) = (prior, ty) {
                if self.next.interfaces.contains_key(to) {
                    let (from, to) = self.schemas.concrete_interface_state(
                        self.previous, self.next, from, to, old, path,
                    )?;
                    return self.migrate_hot_value(&from, &to, old, path, depth);
                }
            }
        }
        // The declared storage and its depth authorize this proof, not a
        // normalized read-only view and not a previously copied alias.
        // An unsupported nonempty array must refuse before the copy cache.
        let interface_elements = match (ty, old) {
            (Type::Array(elem) | Type::List(elem) | Type::ReadOnlyList(elem),
                Value::Array(items) | Value::List(items)) => {
                match elem.as_ref() {
                    Type::Struct(to) if self.next.interfaces.contains_key(to)
                        && !hot_snapshot::read(items, path)?.is_empty() =>
                    {
                        let first_path = format!("{path}[0]");
                        let unsupported = || match old {
                            Value::Array(_) => hot_interface_array_scope(&first_path),
                            _ => hot_interface_list_scope(&first_path),
                        };
                        let from = match (prior, ty, old) {
                            (Type::Array(from), Type::Array(_), Value::Array(_)) => from.as_ref(),
                            (Type::List(from), Type::List(_), Value::List(_))
                                if self.source_watch_lists => from.as_ref(),
                            _ => return Err(unsupported()),
                        };
                        let Type::Struct(from) = from else { return Err(unsupported()); };
                        if depth != 0 || !self.previous.interfaces.contains_key(from) {
                            return Err(unsupported());
                        }
                        Some(self.schemas.interface_state(
                            self.previous, self.next, from, to, &first_path,
                        )?)
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        let address = match old {
            Value::Obj(v) => Rc::as_ptr(v) as usize,
            Value::Array(v) | Value::List(v) | Value::Set(v) => Rc::as_ptr(v) as usize,
            Value::Map(v) => Rc::as_ptr(v) as usize,
            Value::Queue(v) => Rc::as_ptr(v) as usize,
            Value::Json(v) => Rc::as_ptr(v) as usize,
            Value::Bytes(v) => Rc::as_ptr(v) as usize,
            _ => return self.convert(prior, ty, old, path, depth, None),
        };
        // Runtime bytes and JSON tags define self-contained snapshot layouts.
        // A typed slot and an erased alias must resolve to the same candidate
        // copy, regardless of which slot is migrated first.
        let (source, target) = match (ty, old) {
            (Type::Bytes | Type::Any | Type::TypeParam, Value::Bytes(_)) => {
                (&Type::Bytes, &Type::Bytes)
            }
            (Type::Json | Type::Any | Type::TypeParam, Value::Json(_)) => (&Type::Json, &Type::Json),
            _ => (prior, ty),
        };
        // A read-only contract restricts access, not ownership. Resolve only
        // the outer view against the actual backing tag, keeping both sets
        // of type arguments so a changed element still has to migrate.
        let storage = |contract: &Type| match (contract, old) {
            (Type::ReadOnlyList(t), Value::Array(_)) => Type::Array(t.clone()),
            (Type::ReadOnlyList(t), Value::List(_)) => Type::List(t.clone()),
            (Type::ReadOnlyMap(k, v), Value::Map(_)) => Type::Map(k.clone(), v.clone()),
            (Type::ReadOnlySet(t), Value::Set(_)) => Type::Set(t.clone()),
            _ => contract.clone(),
        };
        let id = (address, storage(source), storage(target));
        if let Some(copy) = self.copies.get(&id) {
            return Ok(copy.clone());
        }
        // Only completed objects enter the cache. A back-edge fails at the
        // depth bound without leaking a provisional Rc cycle on rejection.
        // Convert the same layout we cache. A view encountered first
        // must not turn an array into a list for its mutable owner.
        let value = self.convert(&id.1, &id.2, old, path, depth, interface_elements)?;
        self.copies.insert(id, value.clone());
        Ok(value)
    }

    fn convert(
        &mut self,
        prior: &Type,
        ty: &Type,
        old: &Value,
        path: &str,
        depth: usize,
        mut interface_elements: Option<crate::hot_schema::InterfaceState<'_>>,
    ) -> Result<Value, String> {
        let mismatch = || format!("`{path}`: expected {}, found {}", ty, hot_snapshot::name(old));
        match (ty, old) {
            (Type::Bool, Value::Bool(_)) | (Type::Str, Value::Str(_)) => Ok(old.clone()),
            (Type::Int(t), Value::Int(v)) if *v == t.wrap(*v) => Ok(old.clone()),
            (Type::UInt(t), Value::UInt(v)) if *v == t.wrap(*v) => Ok(old.clone()),
            (Type::Float(FloatTy::F32), Value::Float(v))
                // Equality excludes NaN. The old checked slot, not the shared
                // f64 carrier, proves an existing f32 NaN needs no conversion.
                if *v == (*v as f32) as f64
                    || (v.is_nan() && matches!(prior, Type::Float(FloatTy::F32))) =>
            {
                Ok(old.clone())
            }
            (Type::Float(FloatTy::F64), Value::Float(_)) => Ok(old.clone()),
            (Type::Json, Value::Json(v)) => Ok(Value::json(hot_snapshot::read(v, path)?.clone())),
            (Type::Bytes, Value::Bytes(v)) => Ok(Value::bytes(hot_snapshot::read(v, path)?.clone())),
            (
                Type::Any | Type::TypeParam,
                Value::Void
                | Value::Bool(_)
                | Value::Int(_)
                | Value::UInt(_)
                | Value::Float(_)
                | Value::Str(_),
            ) => Ok(old.clone()),
            (Type::Any | Type::TypeParam, _) => Err(format!(
                "`{path}`: cannot isolate erased hot `{}` state; use a supported declared hot type or reinitialize it",
                hot_snapshot::name(old)
            )),
            (Type::Array(elem), Value::Array(items))
            | (
                Type::List(elem) | Type::ReadOnlyList(elem),
                Value::List(items) | Value::Array(items),
            )
            | (Type::Set(elem) | Type::ReadOnlySet(elem), Value::Set(items)) => {
                let from = match prior {
                    Type::Array(t)
                    | Type::List(t)
                    | Type::ReadOnlyList(t)
                    | Type::Set(t)
                    | Type::ReadOnlySet(t) => t,
                    _ => return Err(mismatch()),
                };
                let borrowed = hot_snapshot::read(items, path)?;

                let mut collapse = matches!(old, Value::Set(_)).then(||
                    hot_key_collisions::Collapse::for_removal(self.previous, self.next, from, elem)
                ).flatten();
                let mut out = Vec::with_capacity(borrowed.len());
                for (index, item) in borrowed.iter().enumerate() {
                    let item_path = format!("{path}[{index}]");
                    let migrated = if let Some(interface) = &mut interface_elements {
                        let (old_layout, new_layout) = interface.concrete(item, &item_path)?;
                        self.migrate_hot_value(&old_layout, &new_layout, item, &item_path, depth + 1)?
                    } else {
                        self.migrate_hot_value(from, elem, item, &item_path, depth + 1)?
                    };
                    if let Some(first) = collapse.as_mut().and_then(|probe| probe.observe(item, &migrated, index)) {
                        return Err(format!(
                            "`{item_path}`: hot set element became equal to previously distinct `{path}[{first}]` after class field removal"
                        ));
                    }
                    out.push(migrated);
                }
                Ok(match ty {
                    Type::Array(_) => Value::array(out),
                    Type::Set(_) | Type::ReadOnlySet(_) => Value::set(out),
                    _ => Value::list(out),
                })
            }
            (Type::Queue(elem), Value::Queue(items)) => {
                let Type::Queue(from) = prior else {
                    return Err(mismatch());
                };
                let items = hot_snapshot::read(items, path)?;
                let mut out = std::collections::VecDeque::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    out.push_back(self.migrate_hot_value(
                        from,
                        elem,
                        item,
                        &format!("{path}[{index}]"),
                        depth + 1,
                    )?);
                }
                Ok(Value::queue(out))
            }
            (Type::Map(k, v) | Type::ReadOnlyMap(k, v), Value::Map(entries)) => {
                let (Type::Map(pk, pv) | Type::ReadOnlyMap(pk, pv)) = prior else {
                    return Err(mismatch());
                };
                let borrowed = hot_snapshot::read(entries, path)?;
                let mut collapse =
                    hot_key_collisions::Collapse::for_removal(self.previous, self.next, pk, k);
                let mut out = Vec::with_capacity(borrowed.len());
                for (index, (old_key, value)) in borrowed.iter().enumerate() {
                    let key_path = format!("{path}[{index}].<key>");
                    let key = self.migrate_hot_value(pk, k, old_key, &key_path, depth + 1)?;
                    if let Some(first) = collapse.as_mut().and_then(|probe| probe.observe(old_key, &key, index)) {
                        return Err(format!(
                            "`{key_path}`: hot map key became equal to previously distinct `{path}[{first}].<key>` after class field removal"
                        ));
                    }
                    let value = self.migrate_hot_value(
                        pv,
                        v,
                        value,
                        &format!("{path}[{index}]"),
                        depth + 1,
                    )?;
                    out.push((key, value));
                }
                Ok(Value::map(out))
            }
            (Type::Rc(_), Value::Rc(_))
            | (Type::Arc(_), Value::Arc(_))
            | (Type::Weak(_), Value::WeakRc(_) | Value::WeakArc(_)) => {
                // Cloning shares the old allocation; the tag alone cannot
                // justify a new payload type, even for numeric widening.
                let same = self.schemas.same_handle_type(self.previous, self.next, prior, ty);
                if let Some(class) = crate::hot_schema::class_handle::key(prior)
                    .or_else(|| crate::hot_schema::class_handle::key(ty))
                {
                    if !same || !self.class_owners.accepts(self.previous, class, old) {
                        return Err(format!(
                            "`{path}`: incompatible hot class handle {prior} -> {ty}; load cold"
                        ));
                    }
                } else if !same {
                    return Err(format!(
                        "`{path}`: incompatible hot handle type: {prior} -> {ty}"
                    ));
                }
                Ok(old.clone())
            }
            (Type::Arena, Value::Arena(_)) => Ok(old.clone()),
            (Type::ArenaRef(_), Value::ArenaRef(slot)) => {
                self.arena_owners.validate_slot(prior, ty, slot, path)?;
                Ok(old.clone())
            }
            (Type::Struct(key), Value::Obj(object)) => {
                let object = hot_snapshot::read(object, path)?;
                self.migrate_object(key, &object, path, depth)
            }
            _ => Err(mismatch()),
        }
    }

    fn migrate_object(
        &mut self,
        key: &str,
        old: &Obj,
        path: &str,
        depth: usize,
    ) -> Result<Value, String> {
        let incompatible = || {
            format!(
                "`{path}`: class `{}` was removed or renamed between versions",
                old.name
            )
        };
        let from = self
            .previous
            .structs
            .get(&old.key)
            .ok_or_else(incompatible)?;
        let def = self.next.structs.get(key).ok_or_else(incompatible)?;
        if def.is_value
            || from.name != def.name
            || self.schemas.modules.old[from.module] != self.schemas.modules.new[def.module]
        {
            return Err(incompatible());
        }
        let mut fields = Vec::with_capacity(def.fields.len());
        for (name, fty, annos) in &def.fields {
            let field_path = format!("{path}.{name}");
            let source = match self.schemas.by_class.get(key) {
                Some(mapping) => mapping.sources.get(name.as_str()).copied(),
                None => old.get(name).map(|_| name.as_str()),
            };
            let value = match source {
                Some(prior_name) => {
                    let prior = from.field_type(prior_name).ok_or_else(incompatible)?;
                    let old = old.get(prior_name).ok_or_else(|| {
                        format!("`{field_path}`: missing retained hot field `{prior_name}`")
                    })?;
                    self.migrate_hot_value(prior, fty, old, &field_path, depth + 1)?
                }
                None => self.field_default(fty, annos, &field_path, depth + 1)?,
            };
            fields.push((name.clone(), value));
        }
        for (name, _) in &old.fields {
            let removed = match self.schemas.by_class.get(key) {
                Some(mapping) => !mapping.retained.contains(name.as_str()),
                None => def.field_type(name).is_none(),
            };
            if removed {
                self.dropped.push(name.clone());
            }
        }
        Ok(Value::obj(Obj {
            key: key.to_string(),
            name: def.name.clone(),
            fields,
        }))
    }

    // Implicit construction never invokes a Wang initializer or constructor.
    // The shared budget also bounds a branching graph of newly added types.
    fn field_default(
        &mut self,
        ty: &Type,
        annos: &[Annotation],
        path: &str,
        depth: usize,
    ) -> Result<Value, String> {
        self.defaults += 1;
        if self.defaults > MAX_HOT_DEFAULTS || depth > MAX_HOT_DEPTH {
            return Err(format!(
                "`{path}`: cyclic or excessive hot default expansion"
            ));
        }
        let mut defaults = annos.iter().filter(|a| a.name == crate::ast::HOT_FIELD_DEFAULT_ANNOTATION);
        if let Some(anno) = defaults.next() {
            let literal = match anno.args.as_slice() {
                [AnnoArg::Pos(v)] if defaults.next().is_none() => v,
                [AnnoArg::Named(n, v)] if n == "value" && defaults.next().is_none() => v,
                [AnnoArg::Named(n, AnnoValue::Str(member))]
                    if n == "member" && defaults.next().is_none() =>
                {
                    let Type::Enum(key) = ty else {
                        return Err(format!(
                            "`{path}`: @Default(member = ...) requires a regular enum field"
                        ));
                    };
                    // Only a newly constructed field reaches this point. The
                    // checker enforces unique names/codes within this exact
                    // declaration; never search by a display name or number.
                    let variant = self.next.enums.get(key)
                        .filter(|def| def.declared_type() == *ty)
                        .and_then(|def| def.variant(member))
                        .ok_or_else(|| format!(
                            "`{path}`: unknown @Default member `{member}` for {ty}"
                        ))?;
                    return Ok(Value::Int(variant.value));
                }
                _ => return Err(format!("`{path}`: expected one @Default literal")),
            };
            return value_from_annotation(ty, literal, path);
        }
        match ty {
            Type::Struct(key) => {
                let def = self
                    .next
                    .structs
                    .get(key)
                    .filter(|def| !def.is_value)
                    .ok_or_else(|| format!("`{path}`: no class default for {ty}"))?;
                let mut fields = Vec::with_capacity(def.fields.len());
                for (name, fty, annotations) in &def.fields {
                    let value =
                        self.field_default(fty, annotations, &format!("{path}.{name}"), depth + 1)?;
                    fields.push((name.clone(), value));
                }
                Ok(Value::obj(Obj {
                    key: key.clone(),
                    name: def.name.clone(),
                    fields,
                }))
            }
            Type::Enum(_) => Err(format!(
                "`{path}`: a new enum field has no implicit default"
            )),
            _ => match default_value(ty) {
                Value::Void => Err(format!("`{path}`: no implicit default for {ty}")),
                value => Ok(value),
            },
        }
    }
}

fn hot_interface_array_scope(path: &str) -> String {
    format!("`{path}`: nonempty hot interface array requires a directly declared hot array of a paired local interface; load cold")
}

fn hot_interface_list_scope(path: &str) -> String {
    format!("`{path}`: nonempty hot interface list requires a directly declared hot list of a paired local interface in source watch; load cold")
}

fn value_from_annotation(ty: &Type, literal: &AnnoValue, path: &str) -> Result<Value, String> {
    match (ty, literal) {
        (Type::Bool, AnnoValue::Bool(b)) => Ok(Value::Bool(*b)),
        (Type::Int(t), AnnoValue::Int(i)) if t.wrap(*i) == *i => Ok(Value::Int(*i)),
        (Type::UInt(t), AnnoValue::Int(i)) if *i >= 0 && (*i as u64) <= t.max() => {
            Ok(Value::UInt(*i as u64))
        }
        (Type::Float(t), AnnoValue::Float(_) | AnnoValue::Int(_)) => {
            let value = match literal {
                AnnoValue::Float(v) => *v,
                AnnoValue::Int(i) => *i as f64,
                _ => unreachable!(),
            };
            let value = if *t == FloatTy::F32 {
                (value as f32) as f64
            } else {
                value
            };
            if value.is_finite() {
                Ok(Value::Float(value))
            } else {
                Err(format!("`{path}`: @Default literal exceeds {ty}"))
            }
        }
        (Type::Str, AnnoValue::Str(s)) => Ok(Value::str(s.clone())),
        _ => Err(format!(
            "`{path}`: @Default literal `{}` does not match field type {}",
            literal.as_string(),
            ty
        )),
    }
}

// ------------------------- hybrid 模块值适配 -------------------------

type BcValue = crate::hybrid::bytecode::Value;

impl<H: Host> Vm<H> {
    fn to_bc_values(&mut self, values: &[Value]) -> Result<Vec<BcValue>, RuntimeError> {
        values
            .iter()
            .map(|v| Ok(crate::hybrid::vm::host_to_bc(v, self.hybrid.handles_mut())))
            .collect()
    }

    fn from_bc_value(&self, value: BcValue) -> Value {
        crate::hybrid::vm::bc_to_host(value, self.hybrid.handles())
    }
}

fn hybrid_err(e: crate::hybrid::vm::VmModuleError) -> RuntimeError {
    RuntimeError::new(0, Span::default(), format!("hybrid 模块错误: {e}"))
}
