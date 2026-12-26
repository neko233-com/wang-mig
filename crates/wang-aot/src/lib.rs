//! Cranelift AOT backend for Wang.
//!
//! This is the first vertical slice of the Go-style `build-bin` path:
//! control flow, scalar values, strings, user functions and `io.print*`
//! are compiled to native code and linked with a small C runtime. Unsupported
//! language features fail at build time instead of silently falling back to
//! the interpreter.

use std::collections::{hash_map::DefaultHasher, BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::error::Error;
use std::fmt;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    types, AbiParam, Block, BlockArg, InstBuilder, MemFlagsData, Signature, Type as ClType, UserFuncName,
    Value,
};
use cranelift_codegen::isa::CallConv;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::Context;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{default_libcall_names, DataDescription, FuncId, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};
use target_lexicon::{BinaryFormat, Environment, OperatingSystem, Triple};
use targets::{is_clang_family, is_win64_msvc, parse_target, target_cc, target_label};
pub mod targets;
use wang_core::ast::{BinOp, Expr, ExprKind, StrSeg, UnOp};
use wang_core::source::Span;
use wang_core::checker::{CheckedProject, CheckedTaskLeafLink, FnDef, Res};
use wang_core::driver::Build;
use wang_core::ir::{CheckedMember, DynamicFixedFieldIndex, FieldPlan, FixedFieldIndex, ValueFieldKind};
use wang_core::ir::{
    executable_body, Assertion, AssertionInput, Body, BufferText, Call, CallTarget,
    ClassEqualityField, ClassEqualityPlan, ConstructorPlan, CLASS_EQUALITY_ERROR,
    Division, DivisionResult,
    FloatRelation, IndexPlan, IndexStorage, Inputs, Integer, Jump, LoopId, MatchPlan, NumericTrap,
    Place, SequenceEqualityItem, SequenceEqualityPlan, SequenceKind, SequenceLiteralPlan, Statement,
    SignedDecimal, Store, StoreValue, TextOperand, TextPlan,
};
use wang_core::types::Type;

mod any_integer;
pub mod wbc_backend;
mod linker;
mod runtime_cache;
mod zig_cc;
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "musl"))]
mod musl_test_runtime;
#[cfg(test)]
mod class_equality_tests;
#[cfg(test)]
mod native_case_tests;
#[cfg(test)]
mod integer_bool_tests;
#[cfg(test)]
mod float64_cast_tests;
#[cfg(test)]
mod contract_reject_tests;
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod fallible_inline_result_tests;
mod logging;
mod ordinary_task;
mod ordinary_control;
mod thread_yield;
mod ordered;
mod checked_root;
mod typed_root;
// The future exact freestanding owner will consume this codegen dependency.
// No current dispatcher enables native typed continuation.
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[allow(dead_code)]
mod native_typed_frame;
#[cfg(all(any(all(test, feature = "private-win64-deadline-fixture"), feature = "win64-stock-deadline-native"), target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod typed_deadline_fixture_emit;
#[cfg(all(test, feature = "private-win64-deadline-fixture", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod typed_deadline_fixture_tests;
#[cfg(all(any(all(test, feature = "private-win64-deadline-production-stage"), feature = "win64-stock-deadline-native"), target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod typed_deadline_production_stage;
#[cfg(all(feature = "win64-stock-deadline-native", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[doc(hidden)]
pub use typed_deadline_production_stage::{stage_win64_stock_deadline, StagedWin64StockDeadline};
mod native_cache;
mod diagnostic_label;
pub use native_cache::NativeObjectCache;
mod patterns;
mod set_equality;
mod queue_read;
mod map_access;
mod package_pruning;
mod packed_local;
mod packed_list;
mod dense_list;
mod local_arena;
mod local_strong;
mod numeric_pow;
mod fma32;
mod owned_record;
use owned_record::{Cleanup, ContainerKind};
mod pointer;
mod reflection;
mod register_cfg;
mod simd;
mod value_struct;
mod inline_sum;
mod float_literal;
mod linq;
mod aot_entry;
mod aot_stackmap;
mod aot_hybrid;
mod hybrid_emit;
#[cfg(test)]
mod hybrid_product_tests;
pub use aot_entry::{
    AotEntryTable, ENTRY_MAGIC, EntryDecodeError, MethodAotEntry, TrampolineKind,
};
pub use aot_stackmap::{
    AotStackMapTable, MethodStackMap, STACKMAP_MAGIC, StackMapTableError,
};
pub use aot_hybrid::{AotHybridMeta, HYBRID_META_MAGIC, HybridMetaDecodeError};

const RUNTIME_C: &str = include_str!("runtime.c");
const RUNTIME_TYPES_C: &str = include_str!("runtime_types.c");
const ANY_BOOL_ERROR: &str = "E_NATIVE_ANY_BOOL: Boolean erasure requires a tagged value; keep a concrete bool or use the VM";
const ANY_FLOAT64_ERROR: &str = "E_NATIVE_ANY_F64: Float64 casts across any require a tagged value; keep a concrete float64 or use the VM";
const ANY_STRING_ERROR: &str = "E_NATIVE_ANY_STRING: cannot cast `any` to `string` without literal provenance; keep a concrete string or use the VM";
const ANY_CLASS_ERROR: &str = "E_NATIVE_ANY_CLASS: cannot cast `any` to a class or interface without matching constructor provenance; keep a typed reference or use the VM";

/// Why a native `build-bin` build failed.
///
/// Classification is structural; callers must not guess it from error text.
/// Native builds never fall back to an interpreter bundle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AotErrorKind {
    /// The source uses a language feature the native backend cannot compile.
    UnsupportedFeature,
    /// No C compiler / linker / MSVC environment could be located.
    ToolchainMissing,
    /// The toolchain was found, but the compile/link command failed.
    ToolchainFailure,
    /// Failure inside wang's own in-tree linker / artifact writer.
    LinkerInternal,
    /// Invalid target, bad configuration, or unrelated I/O failure.
    Config,
}

/// Structured native-build failure with an optional actionable suggestion.
#[derive(Clone, Debug)]
pub struct AotError {
    kind: AotErrorKind,
    message: String,
    suggestion: Option<String>,
}

impl AotError {
    pub fn new(kind: AotErrorKind, message: impl Into<String>, suggestion: Option<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            suggestion,
        }
    }

    /// A language feature the native backend cannot compile.
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(AotErrorKind::UnsupportedFeature, message, None)
    }

    /// A missing compiler / linker / SDK, with remediation steps.
    pub fn toolchain_missing(message: impl Into<String>, suggestion: impl Into<String>) -> Self {
        Self::new(
            AotErrorKind::ToolchainMissing,
            message,
            Some(suggestion.into()),
        )
    }

    /// The located toolchain failed during compile/link.
    pub fn toolchain_failure(message: impl Into<String>) -> Self {
        Self::new(AotErrorKind::ToolchainFailure, message, None)
    }

    /// Failure of wang's own in-tree linker / native artifact writer.
    pub fn linker_internal(message: impl Into<String>) -> Self {
        Self::new(AotErrorKind::LinkerInternal, message, None)
    }

    /// Invalid target / configuration / I/O failure.
    pub fn config(message: impl Into<String>) -> Self {
        Self::new(AotErrorKind::Config, message, None)
    }

    pub fn kind(&self) -> AotErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn suggestion(&self) -> Option<&str> {
        self.suggestion.as_deref()
    }

}

impl fmt::Display for AotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)?;
        if let Some(suggestion) = &self.suggestion {
            write!(f, "\n\n{}", suggestion)?;
        }
        Ok(())
    }
}

impl Error for AotError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClTy {
    I8,
    I64,
    F64,
    I32x4,
    F32x4,
}

impl ClTy {
    fn ir(self) -> ClType {
        match self {
            ClTy::I8 => types::I8,
            ClTy::I64 => types::I64,
            ClTy::F64 => types::F64,
            ClTy::I32x4 => types::I32X4,
            ClTy::F32x4 => types::F32X4,
        }
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod ordered_atomic_tests;
#[cfg(all(test, not(windows)))]
mod runtime_c_tests;
#[cfg(all(test, not(windows)))]
mod abi_no_unwind_tests;
#[cfg(test)]
mod windows_cross_tests;

/// Maps a `sys.*` builtin to the runtime dispatch opcode and argument count.
/// The opcodes mirror the `T_SYS_*` enum in `runtime_types.c`.
fn sys_op(name: &str) -> Option<(i64, usize)> {
    if let Some(atomic) = wang_core::ir::OrderedAtomicOp::from_builtin(name) {
        return Some((atomic.opcode(), atomic.signature().len()));
    }
    Some(match name {
        "Sys.FsNormalize" => (1, 1),
        "Sys.FsJoin" => (2, 2),
        "Sys.FsIsAbsolute" => (3, 1),
        "Sys.FsRoot" => (4, 0),
        "Sys.FsSetRoot" => (5, 1),
        "Sys.FsReadText" => (6, 1),
        "Sys.FsReadBytes" => (7, 1),
        "Sys.FsWriteText" | "Sys.FsWriteByteBuf" => (8, 2),
        "Sys.FsWriteBytes" => (9, 2),
        "Sys.FsAppendText" => (10, 2),
        "Sys.FsWriteTextAtomic" | "Sys.FsWriteByteBufAtomic" => (11, 2),
        "Sys.FsOpenReader" => (12, 1),
        "Sys.FsOpenWriter" => (13, 1),
        "Sys.FsOpenAppend" => (14, 1),
        "Sys.FsReadChunk" => (15, 2),
        "Sys.FsWriteChunk" => (16, 2),
        "Sys.FsClose" => (17, 1),
        "Sys.FsStat" => (18, 2),
        "Sys.FsExists" => (19, 1),
        "Sys.FsMkdir" => (20, 1),
        "Sys.FsMkdirAll" => (21, 1),
        "Sys.FsRemove" => (22, 1),
        "Sys.FsRemoveAll" => (23, 1),
        "Sys.FsRename" => (24, 2),
        "Sys.FsCopy" => (25, 2),
        "Sys.FsWalk" => (26, 1),
        "Sys.FsTempDir" => (27, 1),
        "Sys.FsCreateTemp" => (28, 1),
        "Sys.FsSymlink" => (29, 2),
        "Sys.FsLockExclusive" => (30, 1),
        "Sys.FsUnlock" => (31, 1),
        "Sys.FsGrant" => (32, 1),
        "Sys.FsRevoke" => (33, 1),
        "Sys.FsCaps" => (34, 0),
        "Sys.OsEnv" => (35, 1),
        "Sys.OsEnvAll" => (36, 0),
        "Sys.OsArgs" => (37, 0),
        "Sys.OsCwd" => (38, 0),
        "Sys.OsSetCwd" => (39, 1),
        "Sys.OsNowMs" => (40, 0),
        "Sys.OsMonotonicMs" => (41, 0),
        "Sys.OsPlatform" => (42, 0),
        "Sys.OsLocale" => (43, 0),
        "Sys.OsStdioWrite" => (44, 2),
        "Sys.OsExit" => (45, 1),
        // Sockets: the dispatcher mirrors the interpreter's `net.*` surface so
        // the same program runs natively instead of failing to compile.
        "Net.TcpConnect" => (46, 1),
        "Net.TryTcpConnect" => (65, 1),
        "Net.TryTcpExchange" => (66, 2),
        "Net.TryTcpSend" => (67, 2),
        "Net.TryTcpRecv" => (68, 2),
        "Net.TcpListen" => (47, 1),
        "Net.TcpAccept" => (48, 1),
        "Net.TcpSend" | "Net.TcpSendBytes" => (49, 2),
        "Net.TcpSendHex" => (50, 2),
        "Net.TcpRecv" => (51, 2),
        "Net.TcpRecvHex" => (52, 2),
        "Net.Close" => (53, 1),
        "Net.SetTimeout" => (54, 2),
        "Net.LocalAddr" => (55, 1),
        "Net.PeerAddr" => (56, 1),
        "Net.UdpBind" => (57, 1),
        "Net.UdpSend" | "Net.UdpSendBytes" => (58, 3),
        "Net.UdpRecv" => (59, 2),
        "Sys.FsSeek" => (60, 3),
        "Sys.Exec" => (61, 3),
        "Fs.Exists" => (62, 1),
        "Sys.FsReadHexLimited" => (64, 2),
        // wang_win_sync in runtime_types.c
        "Sys.SyncMutexNew" => (100, 0),
        "Sys.SyncMutexLock" => (101, 2),
        "Sys.SyncMutexUnlock" => (102, 1),
        "Sys.SyncRwlockNew" => (103, 0),
        "Sys.SyncRlock" => (104, 2),
        "Sys.SyncWlock" => (105, 2),
        "Sys.SyncRunlock" => (106, 1),
        "Sys.SyncWunlock" => (107, 1),
        "Sys.SyncSemNew" => (108, 1),
        "Sys.SyncSemAcquire" => (109, 2),
        "Sys.SyncSemRelease" => (110, 2),
        "Sys.SyncCondNew" => (111, 0),
        "Sys.SyncCondWait" => (112, 3),
        "Sys.SyncCondSignal" => (113, 1),
        "Sys.SyncCondBroadcast" => (114, 1),
        "Sys.SyncOnceNew" => (115, 0),
        "Sys.SyncOnceEnter" => (116, 1),
        "Sys.SyncOnceDone" => (117, 1),
        "Sys.SyncWgNew" => (118, 0),
        "Sys.SyncWgAdd" => (119, 2),
        "Sys.SyncWgDone" => (120, 1),
        "Sys.SyncWgWait" => (121, 2),
        "Sys.SyncBarrierNew" => (122, 1),
        "Sys.SyncBarrierWait" => (123, 2),
        "Sys.SyncAtomI64New" => (124, 1),
        "Sys.SyncAtomBoolNew" => (130, 1),
        "Sys.ServerBind" => (200, 1),
        "Sys.ServerStart" => (201, 2),
        "Sys.ServerShutdown" => (202, 2),
        "Sys.ServerCount" => (203, 1),
        "Sys.ServerAddr" => (204, 1),
        "Sys.ServerFailures" => (205, 1),
        "Sys.ServerFrame" => (206, 1),
        "Sys.ServerFrameLen" => (207, 1),
        "Sys.ServerPackI64" => (208, 2),
        "Sys.ServerUnpackI64" => (209, 1),
        // Host runtime introspection (plain JSON / string, no Sys envelope).
        "Runtime.Version" => (210, 0),
        "Runtime.Platform" => (211, 0),
        "Runtime.Cpu" => (212, 0),
        "Runtime.Memory" => (213, 0),
        "Runtime.Disks" => (214, 0),
        "Runtime.Gpus" => (215, 0),
        "Runtime.Info" => (216, 0),
        _ => return None,
    })
}

/// Maps a direct (legacy `PascalCase`) Fs/Os builtin to the hosted runtime
/// dispatch opcode and argument count. Unlike `Sys.*`, these ops return the
/// raw Wang value and trap directly on failure; the opcodes mirror
/// `T_DIRECT_*` in `runtime_types.c`.
fn direct_builtin_op(name: &str) -> Option<(i64, usize)> {
    Some(match name {
        "Os.Platform" => (217, 0),
        "Os.Getenv" => (218, 1),
        "Fs.ReadToString" => (219, 1),
        "Fs.WriteString" => (220, 2),
        "Fs.Remove" => (221, 1),
        "Fs.CreateDirAll" => (222, 1),
        "Fs.ListDir" => (223, 1),
        "Fs.Cwd" => (224, 0),
        "Fs.Canonicalize" => (225, 1),
        _ => return None,
    })
}

/// Types that AOT passes around as a 64-bit handle (pointer to a runtime
/// object). Scalars stay unboxed inside the generated code.
fn is_handle_type(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Struct(_)
            | Type::List(_)
            | Type::Map(_, _)
            | Type::Set(_)
            | Type::Queue(_)
            | Type::Array(_)
            | Type::ReadOnlyList(_)
            | Type::ReadOnlyMap(_, _)
            | Type::ReadOnlySet(_)
            | Type::Json
            | Type::Bytes
            | Type::MemView
            | Type::Any
            | Type::TypeParam
            | Type::Fn(_, _)
    )
}

// Ownership operations, shared with ownership_runtime.inc.
fn drop_op(ty: &Type) -> Option<i64> {
    match ty {
        Type::Rc(_) | Type::Arc(_) | Type::RcOption(_) => Some(222),
        Type::InlineSum(layout) if layout.owns_rc() => Some(222),
        Type::InlineSum(layout) if layout.has_owned_payload() => layout.owned_payload_tag().map(|tag| if tag == 0 { 241 } else { 242 }),
        Type::Weak(_) => Some(224),
        Type::ArenaRef(_) => Some(233),
        Type::Arena => Some(local_arena::RELEASE),
        _ => None,
    }
}

fn cl_type(ty: &Type) -> Result<Option<ClTy>, String> {
    simd::check_type(ty)?;
    Ok(Some(match ty {
        Type::Void => return Ok(None),
        Type::Bool => ClTy::I8,
        Type::InlineSum(layout) => inline_sum::register(*layout),
        Type::RcOption(_) => ClTy::I64,
        Type::Int32x4 => ClTy::I32x4,
        Type::Float32x4 => ClTy::F32x4,
        Type::FixedFieldArray(_) => return Err("inline arrays have no standalone ABI slot".into()),
        Type::PackedFloat32List | Type::PackedFloat32Read | Type::PackedFloat32Write
        | Type::PackedInt32List | Type::PackedInt32Read | Type::PackedInt32Write
        | Type::PackedUInt32List | Type::PackedUInt32Read | Type::PackedUInt32Write =>
            return Err("packed lists and spans have no standalone ABI slot".into()),
        Type::Int(_) | Type::UInt(_) | Type::LitInt(_) | Type::Enum(_) | Type::PayloadEnum(_) => ClTy::I64,
        Type::Float(_) | Type::LitFloat(_) => ClTy::F64,
        Type::Str | Type::Ptr => ClTy::I64,
        t if drop_op(t).is_some() => ClTy::I64,
        Type::Channel(_) | Type::Task | Type::Cancellation => ClTy::I64,
        other if is_handle_type(other) => ClTy::I64,
        other => {
            return Err(format!(
            "AOT does not support type `{}` yet (supported: void, bool, integers, floats, string, objects, containers)",
            other
        ))
        }
    }))
}

fn zero_value(builder: &mut FunctionBuilder, ty: ClType) -> Value {
    match ty {
        types::F64 => builder.ins().f64const(0.0),
        types::I32X4 => {
            let zero = builder.ins().iconst(types::I32, 0);
            builder.ins().splat(types::I32X4, zero)
        }
        types::F32X4 => {
            let zero = builder.ins().f32const(0.0);
            builder.ins().splat(types::F32X4, zero)
        }
        _ => builder.ins().iconst(ty, 0),
    }
}

mod private_symbols;

fn symbol_for(key: &str) -> String {
    fn encode(prefix: &str, key: &str) -> String {
        use std::fmt::Write as _;
        let mut out = String::from(prefix);
        for byte in key.bytes() {
            write!(out, "{byte:02x}").expect("write to String");
        }
        out
    }

    if let Some((_, name)) = key.rsplit_once("::") {
        if wang_core::checker::is_scalar_instance_name(name)
            || wang_core::checker::is_generic_class_instance_key(key)
        {
            // Keep the already disjoint encodings for specialized keys.
            return encode("wang_specialized_", key);
        }
    }

    // Preserve the existing labels for plain, ASCII module-level functions.
    // Their module/name boundary is unambiguous, and their decimal module
    // prefix is disjoint from the reserved encodings below/above.
    if let Some((module, name)) = key.split_once("::") {
        if module.strip_prefix('m').is_some_and(|id| {
            !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
        }) && !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return format!("wang_{module}__{name}");
        }
    }

    // A method separator is not an underscore in an authored identifier.
    // Encode the original UTF-8, including all namespace separators, rather
    // than letting both qualified names and Unicode collapse to underscores.
    encode("wang_authored_", key)
}

fn authored_function_linkage(f: &FnDef) -> Linkage {
    let internal_sum = f.ret.contains_inline_sum()
        || f.params.iter().any(|(_, ty)| ty.contains_inline_sum());
    let internal_payload = f.has_payload_signature();
    let internal_float_vector = f.ret == Type::Float32x4
        || f.params.iter().any(|(_, ty)| *ty == Type::Float32x4);
    if f.take_params.is_empty() && f.mutable_params.is_empty()
        && !internal_sum && !internal_payload && !internal_float_vector && f.generic_instance.is_none()
    {
        Linkage::Export
    } else {
        Linkage::Local
    }
}

fn is_method_key(key: &str) -> bool {
    key.split("::").count() == 3
}

fn signature_for(f: &FnDef, compiler: &AotCompiler<'_>) -> Result<Signature, String> {
    if f.is_extern && (compiler.is_value_type(&f.ret) || f.params.iter().any(|(_, t)| compiler.is_value_type(t))) {
        return Err(format!("AOT does not support value structs in extern function `{}`", f.key));
    }
    if f.is_extern && (f.ret.contains_simd128() || f.params.iter().any(|(_, t)| t.contains_simd128())) {
        return Err(format!("AOT does not support int32x4 or float32x4 in extern function `{}`", f.key));
    }
    if f.is_extern && f.has_payload_signature() {
        return Err(format!("AOT does not expose named payload enums in extern function `{}`", f.key));
    }
    let mut sig = Signature::new(compiler.call_conv);
    if is_method_key(&f.key) {
        // The receiver (`self`) is an implicit first parameter.
        sig.params.push(AbiParam::new(types::I64));
    }
    for (name, ty) in &f.params {
        let ct = compiler.register_type(ty)?
            .ok_or_else(|| format!("AOT function `{}` has a void parameter `{}`", f.name, name))?;
        sig.params.push(AbiParam::new(ct.ir()));
    }
    if let Some(ct) = compiler.register_type(&f.ret)? {
        sig.returns.push(AbiParam::new(ct.ir()));
    }
    Ok(sig)
}

/// Registry indices are NOT module FuncIds. A catalog entry does not
/// create a COFF/ELF/Mach-O undefined symbol until the first call site.
#[derive(Clone, Copy)]
enum RuntimeId {
    Slot(usize),
    Bound(FuncId),
}

struct Import {
    name: String,
    signature: Signature,
    bound: Option<FuncId>,
}

struct Runtime {
    imports: Vec<Import>,
    ffi_resolve: RuntimeId,
    ffi_resolve_typed_utf8: Option<RuntimeId>,
    ptr_alloc: RuntimeId,
    ptr_free: RuntimeId,
    ptr_check: RuntimeId,
    ptr_resolve: RuntimeId,
    ptr_to_cstr: RuntimeId,
    ptr_read_cstr: RuntimeId,
    ptr_read_wide: RuntimeId,
    str_new: RuntimeId,
    str_concat: RuntimeId,
    str_concat_imm: RuntimeId,
    rt_free: RuntimeId,
    rt_free_task_context: RuntimeId,
    str_from_int: RuntimeId,
    str_from_float: RuntimeId,
    float_rem: RuntimeId,
    str_from_bool: RuntimeId,
    str_eq: RuntimeId,
    meta_find: RuntimeId,
    meta_names: RuntimeId,
    string_list_display: RuntimeId,
    meta_text: RuntimeId,
    str_cmp: RuntimeId,
    print_str: RuntimeId,
    println_str: RuntimeId,
    print_int: RuntimeId,
    println_int: RuntimeId,
    print_float: RuntimeId,
    println_float: RuntimeId,
    print_bool: RuntimeId,
    println_bool: RuntimeId,
    channel_create: RuntimeId,
    channel_send: RuntimeId,
    channel_try_send: RuntimeId,
    channel_receive: RuntimeId,
    channel_try_receive: RuntimeId,
    channel_try_receive_i64: Option<RuntimeId>,
    channel_receive_or: RuntimeId,
    channel_close: RuntimeId,
    channel_closed: RuntimeId,
    channel_len: RuntimeId,
    channel_capacity: RuntimeId,
    task_ctx_new: RuntimeId,
    task_spawn: RuntimeId,
    task_spawn_owned_ctx: Option<RuntimeId>,
    task_spawn_scoped: RuntimeId,
    task_spawn_fallible: RuntimeId,
    task_spawn_checked_leaf: RuntimeId,
    task_spawn_resumable: RuntimeId,
    channel_select_pair: RuntimeId,
    task_after_ms: RuntimeId,
    task_deadline_failure_code: RuntimeId,
    task_spawn_detached: RuntimeId,
    task_drain: RuntimeId,
    task_cancel: RuntimeId,
    task_join: RuntimeId,
    typed_enter: RuntimeId,
    typed_submit: RuntimeId,
    typed_observe: RuntimeId,
    typed_fail: RuntimeId,
    task_done: RuntimeId,
    task_completed: RuntimeId,
    task_cancelled: RuntimeId,
    task_failed: RuntimeId,
    task_failure_pending: RuntimeId,
    task_record_panic: RuntimeId,
    token_new: RuntimeId,
    token_cancel: RuntimeId,
    token_cancelled: RuntimeId,
    token_check: RuntimeId,
    cancel_check: RuntimeId,
    sleep_ms: RuntimeId,
    now_ms: RuntimeId,
    now_us: RuntimeId,
    thread_id: RuntimeId,
    available_parallelism: RuntimeId,
    fail: RuntimeId,
    test_begin: RuntimeId,
    test_failure_pending: RuntimeId,
    test_run: RuntimeId,
    hex_encode: RuntimeId,
    hex_decode: RuntimeId,
    random_f64: RuntimeId,
    random_int: RuntimeId,
    math: HashMap<&'static str, RuntimeId>,
    list_join: RuntimeId,
    sha256_text: RuntimeId,
    sha1_text: RuntimeId,
    sha512_text: RuntimeId,
    sha256_bytes: RuntimeId,
    sha1_bytes: RuntimeId,
    hmac_sha256: RuntimeId,
    hmac_sha256_hex: RuntimeId,
    pbkdf2_sha256: RuntimeId,
    pbkdf2_sha256_hex: RuntimeId,
    fs_mkdir: RuntimeId,
    bytes_op: RuntimeId,
    own_call: RuntimeId,
    os_cwd: RuntimeId,
    http_response: RuntimeId,
    os_args: RuntimeId,
    read_line: RuntimeId,
    read_all_stdin: RuntimeId,
    read_stdin_chunk: RuntimeId,
    b64_encode: RuntimeId,
    b64_decode: RuntimeId,
    compress: RuntimeId,
    uuid_new: RuntimeId,
    uuid_v7: RuntimeId,
    plugin: Option<RuntimeId>,
    result_new: RuntimeId,
    result_retain: RuntimeId,
    result_release: RuntimeId,
    result_tag: RuntimeId,
    result_payload: RuntimeId,
    result_clone_payload: RuntimeId,
    obj_new: RuntimeId,
    obj_get: RuntimeId,
    obj_set: RuntimeId,
    obj_set_type: RuntimeId,
    obj_type: RuntimeId,
    dense_i32: Option<dense_list::DenseListRuntime>,
    list_new: RuntimeId,
    list_push: RuntimeId,
    list_pop: RuntimeId,
    list_get: RuntimeId,
    list_set: RuntimeId,
    fail_loc: RuntimeId,
    list_len: RuntimeId,
    list_insert: RuntimeId,
    list_remove: RuntimeId,
    list_contains: RuntimeId,
    list_clear: RuntimeId,
    list_index_of: RuntimeId,
    list_count: RuntimeId,
    list_remove_value: RuntimeId,
    list_is_empty: RuntimeId,
    list_first: RuntimeId,
    list_last: RuntimeId,
    list_swap: RuntimeId,
    list_reverse: RuntimeId,
    list_fill: RuntimeId,
    list_truncate: RuntimeId,
    list_add_range: RuntimeId,
    list_free: RuntimeId,
    map_new: RuntimeId,
    map_set: RuntimeId,
    map_set_copy: RuntimeId,
    map_get: RuntimeId,
    map_has: RuntimeId,
    map_remove: RuntimeId,
    map_len: RuntimeId,
    map_keys: RuntimeId,
    map_values: RuntimeId,
    map_clear: RuntimeId,
    map_get_or: RuntimeId,
    map_free: RuntimeId,
    set_values: RuntimeId,
    set_new: RuntimeId,
    set_add: RuntimeId,
    set_has: RuntimeId,
    set_remove: RuntimeId,
    set_len: RuntimeId,
    queue_new: RuntimeId,
    queue_push: RuntimeId,
    queue_pop: RuntimeId,
    queue_peek: RuntimeId,
    queue_len: RuntimeId,
    queue_equal: RuntimeId,
    mock_set: RuntimeId,
    mock_get: RuntimeId,
    mock_has: RuntimeId,
    mock_clear: RuntimeId,
    f64_bits: RuntimeId,
    bits_f64: RuntimeId,
    json_parse: RuntimeId,
    json_order: RuntimeId,
    json_root: RuntimeId,
    json_raw: RuntimeId,
    json_equal: RuntimeId,
    json_write: RuntimeId,
    json_sorted: RuntimeId,
    json_keys: RuntimeId,
    json_len: RuntimeId,
    json_as_string: RuntimeId,
    json_type: RuntimeId,
    json_stringify: RuntimeId,
    json_pretty: RuntimeId,
    json_get_path: RuntimeId,
    json_has_path: RuntimeId,
    json_remove: RuntimeId,
    json_from_i64: RuntimeId,
    json_as_i64: RuntimeId,
    json_checked_i64: RuntimeId,
    json_from_bool: RuntimeId,
    json_as_bool: RuntimeId,
    json_checked_bool: RuntimeId,
    json_from_f64: RuntimeId,
    json_as_f64: RuntimeId,
    json_checked_f64: RuntimeId,
    yaml_parse: RuntimeId,
    yaml_stringify: RuntimeId,
    str_len: RuntimeId,
    str_contains: RuntimeId,
    str_starts: RuntimeId,
    str_ends: RuntimeId,
    str_index_of: RuntimeId,
    str_substr: RuntimeId,
    str_replace: RuntimeId,
    str_unicode_case: RuntimeId,
    str_trim: RuntimeId,
    str_split: RuntimeId,
    str_to_i32: RuntimeId,
    str_to_i64: RuntimeId,
    str_to_f64: RuntimeId,
    panic_str: RuntimeId,
    task_panic_str: RuntimeId,
}

impl Runtime {
    fn catalog(
        ptr: ClType, call_conv: CallConv, plugins: bool, default_win64: bool,
    ) -> Result<Self, String> {
        let mut imports = Vec::new();
        let mut names = HashSet::new();
        let mut declare = |name: &str, params: &[ClType], returns: &[ClType]| -> Result<RuntimeId, String> {
            if !names.insert(name.to_owned()) {
                return Err(format!("duplicate AOT runtime symbol `{name}`"));
            }
            let mut signature = Signature::new(call_conv);
            signature.params.extend(params.iter().copied().map(AbiParam::new));
            signature.returns.extend(returns.iter().copied().map(AbiParam::new));
            let index = imports.len();
            imports.push(Import { name: name.into(), signature, bound: None });
            Ok(RuntimeId::Slot(index))
        };
        Ok(Self {
            ffi_resolve: declare("wang_ffi_resolve", &[ptr, ptr], &[ptr])?,
            ffi_resolve_typed_utf8: if call_conv == CallConv::WindowsFastcall && ptr == types::I64 {
                Some(declare("wang_ffi_resolve_typed_utf8", &[ptr, types::I64, ptr, types::I64], &[ptr])?)
            } else {
                None
            },
            ptr_alloc: declare("wang_ptr_alloc", &[types::I64], &[ptr])?,
            ptr_free: declare("wang_ptr_free", &[ptr], &[])?,
            ptr_check: declare("wang_ptr_check", &[ptr, types::I64], &[])?,
            ptr_resolve: declare("wang_ptr_resolve", &[ptr, ptr], &[ptr])?,
            ptr_to_cstr: declare("wang_ptr_to_cstr", &[ptr], &[ptr])?,
            ptr_read_cstr: declare("wang_ptr_read_cstr", &[ptr], &[ptr])?,
            ptr_read_wide: declare("wang_ptr_read_wide", &[ptr], &[ptr])?,
            str_new: declare("wang_str_new", &[ptr, ptr], &[ptr])?,
            str_concat: declare("wang_str_concat", &[ptr, ptr], &[ptr])?,
            str_concat_imm: declare("wang_str_concat_imm", &[ptr, ptr], &[ptr])?,
            rt_free: declare("wang_rt_free_str", &[ptr], &[])?,
            // Private raw block, not the separate string header/data ABI.
            rt_free_task_context: declare("wang_rt_free", &[ptr], &[])?,
            str_from_int: declare("wang_str_from_int", &[types::I64], &[ptr])?,
            str_from_float: declare("wang_str_from_float", &[types::F64], &[ptr])?,
            float_rem: declare(
                "wang_numeric_float_rem",
                &[types::F64, types::F64],
                &[types::F64],
            )?,
            str_from_bool: declare("wang_str_from_bool", &[types::I64], &[ptr])?,
            str_eq: declare("wang_str_eq", &[ptr, ptr], &[types::I64])?,
            meta_find: declare("wang_meta_find", &[ptr, types::I64, ptr, ptr, ptr, ptr], &[ptr])?,
            meta_names: declare("wang_meta_names", &[ptr], &[ptr])?,
            string_list_display: declare("wang_string_list_display", &[ptr], &[ptr])?,
            meta_text: declare("wang_meta_text", &[ptr], &[ptr])?,
            str_cmp: declare("wang_str_cmp", &[ptr, ptr], &[types::I64])?,
            print_str: declare("wang_print_str", &[ptr], &[])?,
            println_str: declare("wang_println_str", &[ptr], &[])?,
            print_int: declare("wang_print_int", &[types::I64], &[])?,
            println_int: declare("wang_println_int", &[types::I64], &[])?,
            print_float: declare("wang_print_float", &[types::F64], &[])?,
            println_float: declare("wang_println_float", &[types::F64], &[])?,
            print_bool: declare("wang_print_bool", &[types::I64], &[])?,
            println_bool: declare("wang_println_bool", &[types::I64], &[])?,
            channel_create: declare("wang_channel_create", &[types::I64], &[types::I64])?,
            channel_send: declare(
                "wang_channel_send",
                &[types::I64, types::I64],
                &[types::I64],
            )?,
            channel_try_send: declare(
                "wang_channel_try_send",
                &[types::I64, types::I64],
                &[types::I64],
            )?,
            channel_receive: declare("wang_channel_receive", &[types::I64], &[types::I64])?,
            channel_try_receive: declare("wang_channel_try_receive", &[types::I64], &[types::I64])?,
            channel_try_receive_i64: if default_win64 && !plugins {
                Some(declare("wang_channel_try_receive_i64_v1", &[types::I64, ptr], &[types::I64])?)
            } else {
                None
            },
            channel_receive_or: declare(
                "wang_channel_receive_or",
                &[types::I64, types::I64],
                &[types::I64],
            )?,
            channel_close: declare("wang_channel_close", &[types::I64], &[types::I64])?,
            channel_closed: declare("wang_channel_closed", &[types::I64], &[types::I64])?,
            channel_len: declare("wang_channel_len", &[types::I64], &[types::I64])?,
            channel_capacity: declare("wang_channel_capacity", &[types::I64], &[types::I64])?,
            task_ctx_new: declare(
                "wang_task_ctx_new",
                &[types::I64, types::I64, types::I64, types::I64, types::I64],
                &[types::I64],
            )?,
            task_spawn: declare(
                "wang_task_spawn",
                &[types::I64, types::I64, types::I64],
                &[types::I64],
            )?,
            task_spawn_owned_ctx: if default_win64 && !plugins {
                Some(declare("wang_task_spawn_owned_ctx", &[types::I64, types::I64], &[types::I64])?)
            } else {
                None
            },
            task_spawn_scoped: declare(
                "wang_task_spawn_scoped",
                &[types::I64, types::I64, types::I64],
                &[types::I64],
            )?,
            task_spawn_fallible: declare(
                "wang_task_spawn_fallible",
                &[types::I64, types::I64, types::I64],
                &[types::I64],
            )?,
            task_spawn_checked_leaf: declare(
                "wang_task_spawn_checked_leaf", &[types::I64, types::I64], &[types::I64],
            )?,
            task_spawn_resumable: declare(
                "wang_task_spawn_resumable",
                &[ptr, types::I64, types::I64, types::I64, types::I64, types::I64, types::I64, types::I64],
                &[types::I64],
            )?,
            channel_select_pair: declare(
                "wang_channel_select_pair", &[types::I64, types::I64], &[types::I64],
            )?,
            task_after_ms: declare("wang_task_after_ms", &[types::I64], &[types::I64])?,
            task_deadline_failure_code: declare("wang_task_deadline_failure_code", &[types::I64], &[types::I64])?,
            task_spawn_detached: declare(
                "wang_task_spawn_detached",
                &[types::I64, types::I64],
                &[types::I64],
            )?,
            task_cancel: declare("wang_task_cancel", &[types::I64], &[types::I64])?,
            task_join: declare("wang_task_join", &[types::I64], &[types::I64])?,
            typed_enter: declare("wang_task_i32_root_enter", &[], &[types::I64])?,
            typed_submit: declare("wang_task_i32_submit", &[types::I64, types::I32], &[types::I64])?,
            typed_observe: declare("wang_task_i32_observe", &[types::I64], &[types::I64])?,
            typed_fail: declare("wang_task_i32_fail", &[types::I64], &[])?,
            task_drain: declare("wang_task_drain", &[], &[])?,
            task_done: declare("wang_task_done", &[types::I64], &[types::I64])?,
            task_completed: declare("wang_task_completed", &[types::I64], &[types::I64])?,
            task_cancelled: declare("wang_task_cancelled", &[types::I64], &[types::I64])?,
            task_failed: declare("wang_task_failed", &[types::I64], &[types::I64])?,
            task_failure_pending: declare("wang_task_failure_pending", &[], &[types::I64])?,
            task_record_panic: declare("wang_task_record_panic", &[ptr, types::I64], &[types::I64])?,
            token_new: declare("wang_token_new", &[], &[types::I64])?,
            token_cancel: declare("wang_token_cancel", &[types::I64], &[types::I64])?,
            token_cancelled: declare("wang_token_cancelled", &[types::I64], &[types::I64])?,
            token_check: declare("wang_token_check", &[types::I64], &[types::I64])?,
            cancel_check: declare("wang_cancel_check", &[], &[types::I64])?,
            sleep_ms: declare("wang_sleep_ms", &[types::I64], &[])?,
            now_ms: declare("wang_now_ms", &[], &[types::I64])?,
            now_us: declare("wang_now_us", &[], &[types::I64])?,
            thread_id: declare("wang_thread_id", &[], &[types::I64])?,
            available_parallelism: declare("wang_available_parallelism", &[], &[types::I64])?,
            fail: declare("wang_fail", &[ptr, types::I64], &[])?,
            test_begin: declare("wang_test_begin", &[], &[])?,
            test_failure_pending: declare("wang_test_failure_pending", &[], &[types::I32])?,
            test_run: declare("wang_test_run", &[ptr, ptr], &[types::I32])?,
            hex_encode: declare("wang_hex_encode", &[ptr], &[ptr])?,
            hex_decode: declare("wang_hex_decode", &[ptr], &[ptr])?,
            random_f64: declare("wang_math_random", &[], &[types::F64])?,
            random_int: declare("wang_random_int", &[types::I64, types::I64], &[types::I64])?,
            math: {
                let mut functions = HashMap::new();
                for (method, arity) in [
                    ("Abs", 1), ("Sqrt", 1), ("Floor", 1), ("Ceil", 1), ("Round", 1),
                    ("Sin", 1), ("Cos", 1), ("Tan", 1), ("Exp", 1), ("Log", 1),
                    ("Atan2", 2), ("Pow", 2),
                ] {
                    let symbol = format!("wang_math_{}", method.to_ascii_lowercase());
                    let id = declare(&symbol, &[types::F64; 2][..arity], &[types::F64])?;
                    functions.insert(method, id);
                }
                functions
            },
            list_join: declare("wang_list_join", &[ptr, ptr], &[ptr])?,
            sha256_text: declare("wang_sha256_hex", &[ptr], &[ptr])?,
            sha1_text: declare("wang_sha1_hex", &[ptr], &[ptr])?,
            sha512_text: declare("wang_sha512_hex", &[ptr], &[ptr])?,
            sha256_bytes: declare("wang_sha256_hex_bytes", &[ptr], &[ptr])?,
            sha1_bytes: declare("wang_sha1_hex_bytes", &[ptr], &[ptr])?,
            hmac_sha256: declare("wang_hmac_sha256_hex", &[ptr, ptr], &[ptr])?,
            hmac_sha256_hex: declare("wang_hmac_sha256_hex_bytes", &[ptr, ptr], &[ptr])?,
            pbkdf2_sha256: declare("wang_pbkdf2_sha256_hex", &[ptr, ptr, types::I64], &[ptr])?,
            pbkdf2_sha256_hex: declare(
                "wang_pbkdf2_sha256_hex_bytes",
                &[ptr, ptr, types::I64],
                &[ptr],
            )?,
            fs_mkdir: declare("wang_fs_mkdir", &[ptr], &[types::I64])?,
            bytes_op: declare("wang_bytes_op", &[types::I64; 5], &[types::I64])?,
            own_call: declare("wang_ownership", &[types::I64; 3], &[types::I64])?,

            os_cwd: declare("wang_os_cwd", &[], &[types::I64])?,
            http_response: declare(
                "wang_http_response",
                &[types::I64, ptr, ptr],
                &[ptr],
            )?,
            os_args: declare("wang_os_args", &[], &[ptr])?,
            read_line: declare("wang_read_line", &[], &[ptr])?,
            read_all_stdin: declare("wang_read_all_stdin", &[], &[ptr])?,
            read_stdin_chunk: declare("wang_read_stdin_chunk", &[types::I64], &[types::I64])?,            b64_encode: declare("wang_b64_encode", &[ptr], &[ptr])?,
            b64_decode: declare("wang_b64_decode", &[ptr], &[ptr])?,
            compress: declare("wang_compress", &[types::I64, ptr], &[ptr])?,
            uuid_new: declare("wang_uuid_new", &[], &[ptr])?,
            uuid_v7: declare("wang_uuid_v7", &[], &[ptr])?,
            plugin: if plugins {
                Some(declare("wang_plugin_bootstrap", &[], &[types::I32])?)
            } else {
                None
            },
            result_new: declare("wang_result_new", &[types::I64, types::I64], &[types::I64])?,
            result_retain: declare("wang_result_retain", &[types::I64], &[types::I64])?,
            result_release: declare("wang_result_release", &[types::I64, types::I64], &[types::I64])?,
            result_tag: declare("wang_result_tag", &[types::I64], &[types::I64])?,
            result_payload: declare("wang_result_payload", &[types::I64], &[types::I64])?,
            result_clone_payload: declare("wang_result_clone_payload", &[types::I64], &[types::I64])?,
            obj_new: declare("wang_obj_new", &[types::I64], &[ptr])?,
            obj_get: declare("wang_obj_get", &[ptr, types::I64], &[types::I64])?,
            obj_set: declare("wang_obj_set", &[ptr, types::I64, types::I64], &[])?,
            obj_set_type: declare("wang_obj_set_type", &[ptr, types::I64], &[ptr])?,
            obj_type: declare("wang_obj_type", &[ptr], &[types::I64])?,
            dense_i32: if default_win64 && !plugins {
                Some(dense_list::DenseListRuntime::declare(&mut declare)?)
            } else {
                None
            },
            list_new: declare("wang_list_new", &[], &[ptr])?,
            list_push: declare("wang_list_push", &[ptr, types::I64], &[])?,
            list_pop: declare("wang_list_pop", &[ptr], &[types::I64])?,
            list_get: declare("wang_list_get", &[ptr, types::I64], &[types::I64])?,
            list_set: declare("wang_list_set", &[ptr, types::I64, types::I64], &[types::I64])?,
            fail_loc: declare("wang_set_loc", &[ptr, types::I64], &[])?,
            list_len: declare("wang_list_len", &[ptr], &[types::I64])?,
            list_insert: declare("wang_list_insert", &[ptr, types::I64, types::I64], &[])?,
            list_remove: declare("wang_list_remove", &[ptr, types::I64], &[types::I64])?,
            list_contains: declare("wang_list_contains", &[ptr, types::I64, types::I64], &[types::I64])?,
            list_clear: declare("wang_list_clear", &[ptr], &[])?,
            list_index_of: declare("wang_list_index_of", &[ptr, types::I64, types::I64], &[types::I64])?,
            list_count: declare("wang_list_count", &[ptr, types::I64, types::I64], &[types::I64])?,
            list_remove_value: declare("wang_list_remove_value", &[ptr, types::I64, types::I64], &[types::I64])?,
            list_is_empty: declare("wang_list_is_empty", &[ptr], &[types::I64])?,
            list_first: declare("wang_list_first", &[ptr], &[types::I64])?,
            list_last: declare("wang_list_last", &[ptr], &[types::I64])?,
            list_swap: declare("wang_list_swap", &[ptr, types::I64, types::I64], &[])?,
            list_reverse: declare("wang_list_reverse", &[ptr], &[])?,
            list_fill: declare("wang_list_fill", &[ptr, types::I64], &[])?,
            list_truncate: declare("wang_list_truncate", &[ptr, types::I64], &[])?,
            list_add_range: declare("wang_list_add_range", &[ptr, ptr], &[])?,
            list_free: declare("wang_list_free", &[ptr], &[])?,
            map_new: declare("wang_map_new", &[], &[ptr])?,
            map_set: declare("wang_map_set", &[ptr, types::I64, types::I64, types::I64], &[])?,
            map_set_copy: declare("wang_map_set_copy", &[ptr, types::I64, types::I64, types::I64], &[])?,
            map_get: declare("wang_map_get", &[ptr, types::I64, types::I64], &[types::I64])?,
            map_has: declare("wang_map_has", &[ptr, types::I64, types::I64], &[types::I64])?,
            map_remove: declare("wang_map_remove", &[ptr, types::I64, types::I64], &[types::I64])?,
            map_len: declare("wang_map_len", &[ptr], &[types::I64])?,
            map_keys: declare("wang_map_keys", &[ptr], &[types::I64])?,
            map_values: declare("wang_map_values", &[ptr], &[ptr])?,
            map_clear: declare("wang_map_clear", &[ptr], &[])?,
            map_get_or: declare("wang_map_get_or", &[ptr, types::I64, types::I64, types::I64], &[types::I64])?,
            map_free: declare("wang_map_free", &[ptr], &[])?,
            set_values: declare("wang_set_values", &[ptr], &[ptr])?,
            set_new: declare("wang_set_new", &[], &[ptr])?,
            set_add: declare("wang_set_add", &[ptr, types::I64, types::I64], &[types::I64])?,
            set_has: declare("wang_set_has", &[ptr, types::I64, types::I64], &[types::I64])?,
            set_remove: declare("wang_set_remove", &[ptr, types::I64, types::I64], &[types::I64])?,
            set_len: declare("wang_set_len", &[ptr], &[types::I64])?,
            queue_new: declare("wang_queue_new", &[], &[ptr])?,
            queue_push: declare("wang_queue_push", &[ptr, types::I64], &[])?,
            queue_pop: declare("wang_queue_pop", &[ptr], &[types::I64])?,
            queue_peek: declare("wang_queue_peek", &[ptr], &[types::I64])?,
            queue_len: declare("wang_queue_len", &[ptr], &[types::I64])?,
            queue_equal: declare("wang_queue_equal", &[ptr, ptr, types::I64], &[types::I64])?,
            mock_set: declare("wang_mock_set", &[ptr, types::I64], &[])?,
            mock_get: declare("wang_mock_get", &[ptr], &[types::I64])?,
            mock_has: declare("wang_mock_has", &[ptr], &[types::I64])?,
            mock_clear: declare("wang_mock_clear", &[], &[])?,
            f64_bits: declare("wang_f64_bits", &[types::F64], &[types::I64])?,
            bits_f64: declare("wang_bits_f64", &[types::I64], &[types::F64])?,
            json_parse: declare("wang_json_parse", &[ptr], &[ptr])?,
            json_order: declare("wang_json_order", &[types::I64; 4], &[types::I64])?,
            json_root: declare("wang_json_root", &[types::I64], &[types::I64])?,
            json_raw: declare("wang_json_raw", &[types::I64], &[types::I64])?,
            json_equal: declare("wang_json_equal", &[types::I64; 2], &[types::I64])?,
            json_write: declare("wang_json_write", &[types::I64; 4], &[])?,
            json_sorted: declare("wang_json_sorted", &[types::I64], &[types::I64])?,
            json_keys: declare("wang_json_keys", &[types::I64], &[types::I64])?,
            json_len: declare("wang_json_len", &[types::I64], &[types::I64])?,
            json_as_string: declare("wang_json_as_string", &[types::I64], &[types::I64])?,
            json_type: declare("wang_json_type", &[types::I64], &[ptr])?,
            json_stringify: declare("wang_json_stringify", &[types::I64], &[ptr])?,
            json_pretty: declare("wang_json_pretty", &[types::I64], &[ptr])?,
            json_get_path: declare("wang_json_get_path", &[ptr, ptr], &[types::I64])?,
            json_has_path: declare("wang_json_has_path", &[ptr, ptr], &[types::I64])?,
            json_remove: declare("wang_json_remove", &[ptr, ptr], &[types::I64])?,
            json_from_i64: declare("wang_json_from_i64", &[types::I64], &[types::I64])?,
            json_as_i64: declare("wang_json_as_i64", &[types::I64], &[types::I64])?,
            json_checked_i64: declare("wang_json_checked_i64", &[types::I64], &[types::I64])?,
            json_from_bool: declare("wang_json_from_bool", &[types::I64], &[types::I64])?,
            json_as_bool: declare("wang_json_as_bool", &[types::I64], &[types::I64])?,
            json_checked_bool: declare("wang_json_checked_bool", &[types::I64], &[types::I64])?,
            json_from_f64: declare("wang_json_from_f64", &[types::F64], &[types::I64])?,
            json_as_f64: declare("wang_json_as_f64", &[types::I64], &[types::F64])?,
            json_checked_f64: declare("wang_json_checked_f64", &[types::I64], &[types::F64])?,
            yaml_parse: declare("wang_yaml_parse", &[ptr], &[ptr])?,
            yaml_stringify: declare("wang_yaml_stringify", &[ptr], &[ptr])?,
            str_len: declare("wang_str_len", &[ptr], &[types::I64])?,
            str_contains: declare("wang_str_contains", &[ptr, ptr], &[types::I64])?,
            str_starts: declare("wang_str_starts", &[ptr, ptr], &[types::I64])?,
            str_ends: declare("wang_str_ends", &[ptr, ptr], &[types::I64])?,
            str_index_of: declare("wang_str_index_of", &[ptr, ptr], &[types::I64])?,
            str_substr: declare("wang_str_substr", &[ptr, types::I64, types::I64], &[ptr])?,
            str_replace: declare("wang_str_replace", &[ptr, ptr, ptr], &[ptr])?,
            str_unicode_case: declare(
                "wang_str_case_unicode17", &[ptr, ptr, types::I64, types::I64], &[ptr],
            )?,
            str_trim: declare("wang_str_trim", &[ptr], &[ptr])?,
            str_split: declare("wang_str_split", &[ptr, ptr], &[types::I64])?,
            str_to_i32: declare("wang_str_to_i32", &[ptr], &[types::I64])?,
            str_to_i64: declare("wang_str_to_i64", &[ptr], &[types::I64])?,
            str_to_f64: declare("wang_str_to_f64", &[ptr], &[types::F64])?,
            panic_str: declare("wang_panic_str", &[ptr], &[])?,
            task_panic_str: declare("wang_task_panic_str", &[ptr], &[])?,
            imports,
        })
    }
}

/// Stable 63-bit type id for a struct/class key. The low bit is cleared so the
/// value never collides with a tagged json slot, and it is recorded both when
/// the object is constructed and when interface dispatch compares receivers.
fn type_id_of(key: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash & 0x7FFF_FFFF_FFFF_FFFE
}

#[derive(Clone, Copy)]
struct LoopTargets {
    cleanup_from: usize,
    break_block: Block,
    continue_block: Block,
}

enum TaskLaunch<'a> {
    Detached,
    Ordinary(Option<&'a Expr>),
    CheckedLeaf,
    Scoped,
    Fallible,
}

// The checked result can be an interface even for an explicit class cast
// (contextual class-to-interface coercion). Require both the written target
// and the effective result to agree with the same concrete allocation.
fn prove_any_class(
    project: &CheckedProject,
    origin: Option<&str>,
    written: &str,
    result: &str,
) -> Result<(), &'static str> {
    let def = origin.and_then(|key| project.structs.get(key)).ok_or(ANY_CLASS_ERROR)?;
    if def.is_value || def.generic_instance.is_some() || !def.type_params.is_empty()
        || (written != def.key && written != result)
    {
        return Err(ANY_CLASS_ERROR);
    }
    if result == def.key || (project.interfaces.contains_key(result)
        && def.implements.iter().any(|interface| interface == result))
    {
        return Ok(());
    }
    Err(ANY_CLASS_ERROR)
}

struct FnState {
    scopes: Vec<HashMap<String, (Variable, Type)>>,
    // SSA flag per string local. Unlike a codegen-time set it follows the
    // actual path across branch joins and loop backedges.
    unique_strings: HashMap<u32, Variable>,
    drops: Vec<Cleanup>,
    /// Fresh List/Map locals that may be released at lexical scope exit.
    tracked_containers: HashMap<u32, ContainerKind>,
    /// Fresh string locals that may be released at lexical scope exit.
    tracked_strings: HashSet<u32>,
    /// Tracked locals observed in an escaping position; never released.
    escaped_containers: HashSet<u32>,
    local_strong: Option<Box<local_strong::Plan>>,
    local_arena: Option<Box<local_arena::Plan>>,
    loops: Vec<(LoopId, LoopTargets)>,
    cancel_block: Option<Block>,
    test_init_exit: Option<Block>,
    fallible_task_frame: bool,
    terminal_scalar_numeric: bool,
    typed_phase: typed_root::Phase,
    typed_i32_leaf: bool,
    ordinary_invocation_rollback: bool,
    ready_await: Option<(u32, Value)>,
    packed_local: [Option<packed_local::PackedLocalSlot>; wang_core::ir::PackedRecordLayout::PLACES_PER_FRAME],
    packed_loans: [Option<packed_list::Loan>; wang_core::ir::PackedPlace::LIMIT],
    dense_i32: bool,
    /// Fresh string results (text expressions and non-destructive addition)
    /// created during this statement. A consuming copy or a proven final
    /// scalar read can claim a matching value once.
    temps: HashSet<Value>,
    /// Proof about this function's exact SSA definition, not ownership or
    /// the initial type of a mutable local. Do not infer across block params.
    literal_strings: HashSet<Value>,
    /// Same-function (local slot, exact SSA definition) and its literal family.
    integer_literals: HashMap<u32, (Value, wang_core::ir::IntegerPayload)>,
    /// Exact SSA definitions returned by concrete constructors only. This
    /// never associates provenance with a variable name, type hint or slot.
    class_origins: HashMap<Value, String>,
    /// Constructor IDs for actual eligible native object definitions (not Reflect.New).
    class_equality_origins: HashMap<Value, u32>,
    /// A particular emitted local definition, not a name or a transient SSA
    /// block parameter. This never replaces the checker's per-read proof.
    class_equality_bindings: HashMap<u32, u32>,
    source_module: Option<usize>,
    /// Span of the expression currently being lowered, captured at compile
    /// time so native trap diagnostics can carry `file:line` without a native
    /// debug table.
    current_span: Option<Span>,
    order_calls: ordered::Calls,
    #[cfg(test)]
    scalar_register_op_count: usize,
}

impl FnState {
    fn new() -> Self {
        Self {
            scopes: vec![HashMap::new()],
            unique_strings: HashMap::new(),
            drops: Vec::new(),
            tracked_containers: HashMap::new(),
            tracked_strings: HashSet::new(),
            escaped_containers: HashSet::new(),
            local_strong: None,
            local_arena: None,
            loops: Vec::new(),
            cancel_block: None,
            test_init_exit: None,
            fallible_task_frame: false,
            terminal_scalar_numeric: false,
            typed_phase: typed_root::Phase::Outside,
            typed_i32_leaf: false,
            ordinary_invocation_rollback: false,
            ready_await: None,
            packed_local: [None; wang_core::ir::PackedRecordLayout::PLACES_PER_FRAME],
            packed_loans: [None; wang_core::ir::PackedPlace::LIMIT],
            dense_i32: false,
            temps: HashSet::new(),
            literal_strings: HashSet::new(),
            integer_literals: HashMap::new(),
            class_origins: HashMap::new(),
            class_equality_origins: HashMap::new(),
            class_equality_bindings: HashMap::new(),
            source_module: None,
            current_span: None,
            order_calls: ordered::Calls::default(),
            #[cfg(test)]
            scalar_register_op_count: 0,
        }
    }

    fn mark_unique(&self, builder: &mut FunctionBuilder, local: Variable, unique: bool) {
        if let Some(&flag) = self.unique_strings.get(&local.as_u32()) {
            let value = builder.ins().iconst(types::I8, i64::from(unique));
            builder.def_var(flag, value);
        }
    }

    fn lookup(&self, name: &str) -> Option<Variable> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).map(|(var, _)| *var))
    }

    fn mark_escaped_variable(&mut self, variable: Variable) {
        let id = variable.as_u32();
        if self.tracked_containers.contains_key(&id) || self.tracked_strings.contains(&id) {
            self.escaped_containers.insert(id);
        }
    }

    fn emitted_class_constructor(
        &self,
        builder: &FunctionBuilder,
        expr: &Expr,
        value: Value,
    ) -> Option<u32> {
        if builder.func.dfg.value_type(value) != types::I64 {
            return None;
        }
        match &expr.kind {
            ExprKind::StructLit { .. } => {
                let actual = builder.func.dfg.resolve_aliases(value);
                self.class_equality_origins.get(&actual).copied()
            }
            // lower_expr reads exactly this Variable. Before sealing,
            // Cranelift may expose a block parameter for that same local.
            ExprKind::Ident(name) => {
                let var = self.lookup(name)?;
                self.class_equality_bindings.get(&var.as_u32()).copied()
            }
            _ => None,
        }
    }

    /// Declared Wang type of a local, used where the checker left a node untyped
    /// (for example the receiver passed straight to `reflect.field_set`).
    fn lookup_type(&self, name: &str) -> Option<Type> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).map(|(_, ty)| ty.clone()))
    }

    fn bind(&mut self, builder: &mut FunctionBuilder, name: &str, ty: ClTy) -> Variable {
        self.bind_typed(builder, name, ty, Type::Void)
    }

    fn bind_typed(
        &mut self,
        builder: &mut FunctionBuilder,
        name: &str,
        ty: ClTy,
        wang_ty: Type,
    ) -> Variable {
        let var = builder.declare_var(ty.ir());
        self.scopes
            .last_mut()
            .expect("function scope")
            .insert(name.to_string(), (var, wang_ty));
        var
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }
}

/// One deterministic predecessor per emitted Wang function. The keys are
/// checked function/global keys, not linker symbols or absolute source paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetainedBy {
    Entry,
    Initializer(String),
    Caller(String),
}

/// Counts of mapped runtime input contributions, excluding the user object.
/// These are not final image sizes: they exclude padding, BSS and imports.
#[derive(Debug, Default)]
pub struct PeRuntimeSections {
    pub kept_chunks: usize,
    pub omitted_chunks: usize,
    pub kept_raw_bytes: u64,
    pub omitted_raw_bytes: u64,
    pub kept_entries: BTreeSet<String>,
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetadataEvidence {
    pub folded_calls: usize,
    pub dynamic_calls: usize,
    pub rows: usize,
    pub table_bytes: usize,
    pub targets: BTreeSet<String>,
}

/// Link-time subsystem for native Windows x64 MSVC executables.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowsSubsystem {
    #[default]
    Console,
    Gui,
}

pub struct NativeBuild {
    pub metadata: MetadataEvidence,
    pub executable: PathBuf,
    pub object: PathBuf,
    pub target: String,
    pub retained_by: BTreeMap<String, RetainedBy>,
    pub excluded_modules: BTreeMap<usize, String>,
    pub requested_pruning: BTreeSet<String>,
    pub linked_bytes: u64,
    pub pe_runtime: Option<PeRuntimeSections>,
}

impl NativeBuild {
    pub fn function_symbol(&self, key: &str) -> String {
        symbol_for(key)
    }
}

struct AotCompiler<'a> {
    retained_by: BTreeMap<String, RetainedBy>,
    program: &'a CheckedProject,
    trap_labels: Vec<String>,
    checked_leaf_workers: HashSet<&'a str>,
    checked_leaf_frames: HashSet<&'a str>,
    root_plan: Option<checked_root::RootPlan>,
    typed_plan: Option<typed_root::Plan>,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    typed_frame: Option<(native_typed_frame::NativeScalarFrame<'a>, linker::QualifiedTypedFrameRuntime)>,
    hosted_win64_leaf: bool,
    self_link_win64: bool,
    pruned_names: HashSet<String>,
    prune_implicit_json_defaults: bool,
    pruned_packages: BTreeSet<String>,
    pruned_modules: HashMap<usize, String>,
    metadata: MetadataEvidence,
    meta_tables: HashMap<Vec<u8>, cranelift_module::DataId>,
    unicode_case_data: Option<cranelift_module::DataId>,
    module: ObjectModule,
    call_conv: CallConv,
    funcs: HashMap<String, (FuncId, Signature)>,
    global_slots: HashMap<String, cranelift_module::DataId>,
    runtime: Runtime,
    reachable: Vec<FnDef>,
    private_symbols: private_symbols::Labels, // Sorted by the same keys as retained_by.
    order_proofs: HashMap<String, ordered::Calls>,
    strings: u32,
    thunk_count: u32,
    thunk_ids: HashMap<String, FuncId>,
    resume_thunk_ids: HashMap<String, FuncId>,
    fma32_id: Option<FuncId>,
    test_mode: bool,
    test_entries: Vec<(String, String)>,
    hybrid: AotHybridMeta,
}

impl<'a> AotCompiler<'a> {
    fn new(
        build: &'a Build,
        plugins: bool,
        target: Option<&str>,
        test_entries: Vec<(String, String)>,
        fast_compile: bool,
    ) -> Result<Self, String> {
        Self::with_packages(build, plugins, target, test_entries, fast_compile, &BTreeSet::new())
    }

    fn with_packages(
        build: &'a Build,
        plugins: bool,
        target: Option<&str>,
        test_entries: Vec<(String, String)>,
        fast_compile: bool,
        packages: &BTreeSet<String>,
    ) -> Result<Self, String> {
        Self::with_source(build, plugins, target, test_entries, fast_compile, packages, None)
    }

    fn with_source(
        build: &'a Build,
        plugins: bool,
        target: Option<&str>,
        test_entries: Vec<(String, String)>,
        fast_compile: bool,
        packages: &BTreeSet<String>,
        origin: Option<&wang_core::driver::FreestandingWin64Source>,
    ) -> Result<Self, String> {
        Self::with_source_symbols(build, plugins, target, test_entries, fast_compile, packages, origin,
            private_symbols::Policy::Preserve)
    }

    fn with_source_symbols(
        build: &'a Build,
        plugins: bool,
        target: Option<&str>,
        test_entries: Vec<(String, String)>,
        fast_compile: bool,
        packages: &BTreeSet<String>,
        origin: Option<&wang_core::driver::FreestandingWin64Source>,
        symbols: private_symbols::Policy,
    ) -> Result<Self, String> {
        let mut compiler = Self::with_undeclared_source_symbols(
            build, plugins, target, test_entries, fast_compile, packages, origin, symbols,
        )?;
        compiler.declare_functions()?;
        Ok(compiler)
    }

    fn with_undeclared_source_symbols(
        build: &'a Build,
        plugins: bool,
        target: Option<&str>,
        test_entries: Vec<(String, String)>,
        fast_compile: bool,
        packages: &BTreeSet<String>,
        origin: Option<&wang_core::driver::FreestandingWin64Source>,
        symbols: private_symbols::Policy,
    ) -> Result<Self, String> {
        if symbols.enabled() && (plugins || target.is_some() || !test_entries.is_empty()
            || fast_compile || !packages.is_empty() || origin.is_some()
            || !build.pruned_modules.is_empty() || build.program.uses_typed_tasks()
            || !is_win64_msvc(&Triple::host()) || std::env::var_os("WANG_AOT_CC").is_some())
        {
            return Err(private_symbols::UNSUPPORTED.into());
        }
        let program = build.program.as_ref();
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        let mut typed_frame = None;
        let typed_plan = if let Some(source) = origin {
            if !std::ptr::eq(build, source.build()) || !program.uses_typed_tasks()
                || !is_win64_msvc(&Triple::host()) || std::env::var_os("WANG_AOT_CC").is_some()
                || plugins || target.is_some() || !test_entries.is_empty() || fast_compile
                || !packages.is_empty() || !build.pruned_modules.is_empty()
            {
                return Err(typed_root::EXECUTOR.into());
            }
            let adjacent = typed_root::Plan::checked(program);
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            if adjacent.is_err() {
                if let Some(frame) = native_typed_frame::NativeScalarFrame::from_source(build, source) {
                    // Once the exact frame is recognized, a missing pin
                    // refuses. Never fall back to another native backend.
                    let runtime = linker::qualified_typed_frame_runtime()?;
                    typed_frame = Some((frame, runtime));
                }
            }
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            let use_frame = typed_frame.is_some();
            #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
            let use_frame = false;
            if use_frame {
                None
            } else {
                let plan = adjacent?;
                linker::verify_typed_runtime()?;
                Some(plan)
            }
        } else {
            if program.uses_typed_tasks() { return Err(typed_root::EXECUTOR.into()); }
            None
        };
        let pruned_names: HashSet<_> = build.pruned_modules.iter()
            .map(|name| name.to_ascii_lowercase()).collect();
        let prune_implicit_json_defaults = pruned_names.contains("json")
            && build.explicitly_prunes_module("json");
        let mut pruned_modules = program.modules.iter().filter_map(|module| {
            let name = module.source.path.file_stem()?.to_str()?.to_ascii_lowercase();
            pruned_names.contains(&name).then_some((module.id, name))
        }).collect();
        package_pruning::extend(build, packages, &mut pruned_modules)?;
        let test_mode = !test_entries.is_empty();
        let host = Triple::host();
        let target = match target {
            Some(raw) => parse_target(raw)?,
            None => host.clone(),
        };
        if program.uses_resumable_tasks()
            && (target.operating_system != OperatingSystem::Windows
                || target.architecture != target_lexicon::Architecture::X86_64
                || target.environment != target_lexicon::Environment::Msvc)
        {
            return Err("Task.LaunchResumable native execution is only supported on Windows x64 MSVC".into());
        }
        let cross = target != host;
        let local_win64 = !cross && is_win64_msvc(&target);
        // The in-tree Win64 COFF -> PE linker is pure Rust and uses only the
        // embedded freestanding runtime objects, so it also serves cross builds
        // from macOS/Linux hosts targeting Windows x86-64 MSVC.
        let in_tree_win64 = is_win64_msvc(&target) && (cross || std::env::var_os("WANG_AOT_CC").is_none());
        let hosted_win64_leaf = local_win64 && std::env::var_os("WANG_AOT_CC").is_some();
        if hosted_win64_leaf && program.has_nullary_checked_task_leaf(CheckedTaskLeafLink::Unlinked)
        {
            return Err("checked ordinary task leaves require the default Windows x64 MSVC self-linker".into());
        }
        let (checked_leaf_workers, checked_leaf_frames) = if in_tree_win64 {
            (
                program.checked_task_leaf_workers().map(|(key, _)| key).collect(),
                program.checked_task_leaf_frames().collect(),
            )
        } else {
            (HashSet::new(), HashSet::new())
        };
        if program.uses_channel_pair_select()
            && (cross
                || target.operating_system != OperatingSystem::Windows
                || target.architecture != target_lexicon::Architecture::X86_64
                || target.environment != target_lexicon::Environment::Msvc
                || std::env::var_os("WANG_AOT_CC").is_some()
                || plugins)
        {
            return Err("Channel.Select requires default self-linked Windows x64 MSVC with --no-plugins; hosted and other targets are unsupported".into());
        }
        if program.uses_deadline_tasks() {
            if cross
                || target.operating_system != OperatingSystem::Windows
                || target.architecture != target_lexicon::Architecture::X86_64
                || target.environment != target_lexicon::Environment::Msvc
                || std::env::var_os("WANG_AOT_CC").is_some()
            {
                return Err("Task.AfterMs requires the default self-linked Windows x64 MSVC backend; hosted and other targets are not supported".into());
            }
            if plugins {
                return Err("Task.AfterMs does not support plugin/hot execution; pass --no-plugins".into());
            }
        }
        let mut flag_builder = settings::builder();
        if fast_compile {
            flag_builder
                .set("opt_level", "none")
                .map_err(|e| e.to_string())?;
            let _ = flag_builder.set("enable_verifier", "false");
        }
        flag_builder
            .set("use_colocated_libcalls", "false")
            .map_err(|e| e.to_string())?;
        let pic = target.binary_format != BinaryFormat::Coff;
        flag_builder
            .set("is_pic", if pic { "true" } else { "false" })
            .map_err(|e| e.to_string())?;
        let isa_builder = if cross {
            cranelift_codegen::isa::lookup(target.clone())
                .map_err(|e| format!("unsupported AOT target `{}`: {:?}", target, e))?
        } else {
            cranelift_native::builder().map_err(|e| format!("cannot detect target ISA: {}", e))?
        };
        let isa = isa_builder
            .finish(settings::Flags::new(flag_builder))
            .map_err(|e| format!("cannot build target ISA: {}", e))?;
        let call_conv = isa.default_call_conv();
        let module = ObjectModule::new(
            ObjectBuilder::new(isa, "wang_aot", default_libcall_names())
                .map_err(|e| format!("cannot create object module: {}", e))?,
        );
        let runtime = Runtime::catalog(
            module.target_config().pointer_type(), call_conv, plugins, in_tree_win64,
        )?;
        let mut compiler = Self {
            program,
            trap_labels: program.modules.iter().map(|module| {
                diagnostic_label::native_source_label(
                    &module.source.path, &module.package_root, module.id, module.is_dep,
                )
            }).collect(),
            checked_leaf_workers,
            checked_leaf_frames,
            hosted_win64_leaf,
            self_link_win64: in_tree_win64,
            root_plan: None,
            typed_plan,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            typed_frame,
            pruned_names,
            prune_implicit_json_defaults,
            pruned_packages: packages.clone(),
            pruned_modules,
            module,
            metadata: MetadataEvidence::default(),
            meta_tables: HashMap::new(),
            unicode_case_data: None,
            call_conv,
            funcs: HashMap::new(),
            global_slots: HashMap::new(),
            runtime,
            retained_by: BTreeMap::new(),
            reachable: Vec::new(),
            private_symbols: private_symbols::Labels::default(),
            order_proofs: HashMap::new(),
            strings: 0,
            thunk_count: 0,
            thunk_ids: HashMap::new(),
            resume_thunk_ids: HashMap::new(),
            fma32_id: None,
            test_mode,
            test_entries,
            hybrid: AotHybridMeta::new(),
        };
        compiler.retained_by = compiler.collect_reachable()?;
        compiler.reachable = compiler.retained_by.keys()
            .map(|key| program.functions[key].clone()).collect();
        if compiler.has_typed_owner() && (!compiler.self_link_win64 || compiler.reachable.len() != 2
            || compiler.runtime.plugin.is_some() || !compiler.pruned_modules.is_empty())
        {
            return Err(typed_root::EXECUTOR.into());
        }
        // The same proof gates cached objects, tests and ordinary native builds.
        compiler.order_proofs = ordered::prove(&compiler)?;
        // Prove the complete reachable image before declarations or cache lookup.
        compiler.root_plan = checked_root::RootPlan::checked(&compiler)?;
        if symbols.enabled() {
            if !compiler.self_link_win64 {
                return Err(private_symbols::UNSUPPORTED.into());
            }
            compiler.private_symbols = private_symbols::Labels::plan(program, &compiler.reachable)?;
        }
        Ok(compiler)
    }

    fn frame_launch(&self) -> Option<&wang_core::ir::CheckedTypedLaunch> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        { self.typed_frame.as_ref().map(|(frame, _)| frame.proof().handoff().launch()) }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
        { None }
    }

    fn frame_runtime(&self) -> Option<linker::QualifiedTypedFrameRuntime> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        { self.typed_frame.as_ref().map(|(_, runtime)| *runtime) }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
        { None }
    }

    fn has_typed_owner(&self) -> bool {
        self.typed_plan.is_some() || self.frame_launch().is_some()
    }

    fn frame_replaces_main(&self, key: &str) -> bool {
        self.frame_launch().is_some_and(|launch| launch.owner_entry == key)
    }

    fn collect_reachable(&self) -> Result<BTreeMap<String, RetainedBy>, String> {
        let mut queue = VecDeque::new();
        let mut retained = BTreeMap::new();
        let mut enqueue = |queue: &mut VecDeque<String>, key: String, reason: RetainedBy| {
            if !retained.contains_key(&key) {
                retained.insert(key.clone(), reason);
                queue.push_back(key);
            }
        };
        if self.test_mode {
            for (key, _) in &self.test_entries {
                enqueue(&mut queue, key.clone(), RetainedBy::Entry);
            }
        } else {
            let key = self.program.main_key()
                .ok_or_else(|| "AOT requires a `main` function".to_string())?;
            enqueue(&mut queue, key, RetainedBy::Entry);
        }
        // Typed launches intentionally have Res::None rather than a status call.
        if let Some(launch) = self.typed_plan.as_ref().map(|plan| &plan.launch).or_else(|| self.frame_launch()) {
            enqueue(&mut queue, launch.worker.clone(), RetainedBy::Caller(launch.owner_entry.clone()));
        }
        // Initialization is observable even when no one reads the slot.
        // Sorting here only determines explanations, never evaluation order.
        let mut globals: Vec<_> = self.program.globals.values()
            .filter(|g| !self.pruned_modules.contains_key(&g.module)).collect();
        globals.sort_by(|a, b| a.key.cmp(&b.key));
        for global in globals {
            if let Some(expr) = &global.init {
                let mut calls = BTreeSet::new();
                collect_calls_expr(expr, self.program, &mut calls);
                for call in calls {
                    enqueue(&mut queue, call, RetainedBy::Initializer(global.key.clone()));
                }
            }
        }
        while let Some(key) = queue.pop_front() {
            let Some(f) = self.program.functions.get(&key) else {
                return Err(format!("AOT cannot find function `{key}`"));
            };
            if let Some(name) = self.pruned_modules.get(&f.module) {
                return Err(format!("AOT: module `{name}` is pruned from the product; reachable function `{key}` cannot be linked"));
            }
            if let Some(body) = executable_body(self.program, f).map_err(|e| e.to_string())? {
                let mut calls = BTreeSet::new();
                collect_calls_block(body, self.program, &mut calls);
                for call in calls {
                    enqueue(&mut queue, call, RetainedBy::Caller(key.clone()));
                }
            }
        }
        Ok(retained)
    }

    fn declare_functions(&mut self) -> Result<(), String> {
        for f in self.reachable.clone() {
            if self.frame_replaces_main(&f.key) { continue; }
            let sig = signature_for(&f, self)?;
            let linkage = if self.program.is_associated_backing(&f.key) { Linkage::Local } else { authored_function_linkage(&f) };
            let label = self.private_symbols.label(&f.key)
                .map(str::to_owned).unwrap_or_else(|| symbol_for(&f.key));
            let id = self
                .module
                .declare_function(&label, linkage, &sig)
                .map_err(|e| format!("cannot declare AOT function `{}`: {}", f.key, e))?;
            self.funcs.insert(f.key.clone(), (id, sig));
        }
        Ok(())
    }

    fn require_payload_module(&self, case: &wang_core::ir::PayloadCase) -> Result<(), String> {
        if let Some(name) = self.pruned_modules.get(&case.owner_module()) {
            return Err(format!("AOT: module `{name}` is pruned from the product; named payload enum case cannot be compiled"));
        }
        Ok(())
    }

    fn global_address(&mut self, builder: &mut FunctionBuilder, key: &str) -> Result<Value, String> {
        if let Some(name) = self.program.globals.get(key).and_then(|g| self.pruned_modules.get(&g.module)) {
            return Err(format!("AOT: module `{name}` is pruned from the product; reference to global `{key}` cannot be compiled"));
        }
        let slot = self.global_slots.get(key).ok_or_else(|| format!("missing global slot {key}"))?;
        let symbol = self.module.declare_data_in_func(*slot, builder.func);
        Ok(builder.ins().symbol_value(self.module.target_config().pointer_type(), symbol))
    }

    fn init_globals(&mut self, builder: &mut FunctionBuilder) -> Result<(), String> {
        if self.global_slots.is_empty() { return Ok(()); }
        // Pruning removes slots from the full checked order; it cannot reorder kept modules.
        let defs: Vec<_> = self.program.globals_in_initialization_order()
            .filter(|g| self.global_slots.contains_key(&g.key)).collect();
        let mut state = FnState::new();
        // A failed test initializer skips the rest of initialization and
        // reaches the same case reporter. It is not a cancellable task frame.
        state.test_init_exit = self.test_mode.then(|| builder.create_block());
        // Reset before evaluating initializers: an earlier initializer can read
        // the default of a later declaration, including in subsequent tests.
        for g in &defs {
            let default = match &g.ty {
                // A default byte buffer uses the same fresh handle as b"".
                // Earlier initializers can retain it across a later store.
                Type::Str | Type::Bytes => self.make_string(builder, b"")?,
                Type::Json => self.json_default_root(builder, "JSON global default initialization")?,
                Type::List(_) | Type::ReadOnlyList(_) | Type::Array(_) =>
                    self.call_runtime(builder, self.runtime.list_new, &[]).unwrap(),
                Type::Map(_, _) | Type::ReadOnlyMap(_, _) =>
                    self.call_runtime(builder, self.runtime.map_new, &[]).unwrap(),
                Type::Set(_) | Type::ReadOnlySet(_) =>
                    self.call_runtime(builder, self.runtime.set_new, &[]).unwrap(),
                Type::Queue(_) => self.call_runtime(builder, self.runtime.queue_new, &[]).unwrap(),
                _ => builder.ins().iconst(types::I64, 0),
            };
            let address = self.global_address(builder, &g.key)?;
            builder.ins().store(MemFlagsData::trusted(), default, address, 0);
        }
        for g in defs {
            let Some(expr) = &g.init else { continue };
            let ct = cl_type(&g.ty)?.ok_or("void global")?;
            state.source_module = Some(g.module);
            let raw = self.expr(builder, &mut state, expr)?;
            let value = match drop_op(&g.ty) {
                Some(op) => self.own_result(builder, expr, raw, op)?,
                None => self.coerce(builder, raw, ct),
            };
            let address = self.global_address(builder, &g.key)?;
            builder.ins().store(MemFlagsData::trusted(), value, address, 0);
        }
        if let Some(done) = state.test_init_exit {
            builder.ins().jump(done, &[]);
            builder.switch_to_block(done);
        }
        Ok(())
    }

    /// Release the strong reference held by each ownership global, so a global
    /// handle does not outlive the entry frame or the current test case.
    fn release_globals(&mut self, builder: &mut FunctionBuilder) -> Result<(), String> {
        for g in self.program.globals.values() {
            let Some(op) = drop_op(&g.ty) else { continue };
            if !self.global_slots.contains_key(&g.key) { continue }
            let address = self.global_address(builder, &g.key)?;
            let handle = builder.ins().load(types::I64, MemFlagsData::trusted(), address, 0);
            self.own(builder, op, handle, None);
        }
        Ok(())
    }

    fn compile(self) -> Result<(Vec<u8>, MetadataEvidence, Vec<u8>), String> {
        self.compile_with_leaf_cache(None)
    }

    fn compile_with_leaf_cache(
        mut self, mut leaves: Option<&mut native_cache::fragments::Bank<'_>>,
    ) -> Result<(Vec<u8>, MetadataEvidence, Vec<u8>), String> {
        if let Some(plan) = &self.root_plan {
            plan.verify(&self)?;
        }
        self.check_register_storage()?;
        let mut keys: Vec<_> = self.program.globals.values()
            .filter(|g| !self.pruned_modules.contains_key(&g.module))
            .map(|g| &g.key).collect();
        keys.sort();
        for (index, key) in keys.into_iter().enumerate() {
            let slot = self.module.declare_data(&format!("wang_global_{index}"), Linkage::Local, true, false)
                .map_err(|e| e.to_string())?;
            let mut data = DataDescription::new();
            data.set_align(8);
            data.define(vec![0; 8].into_boxed_slice());
            self.module.define_data(slot, &data).map_err(|e| e.to_string())?;
            self.global_slots.insert(key.clone(), slot);
        }
        let reachable = self.reachable.clone();
        for f in reachable {
            if self.frame_replaces_main(&f.key) { continue; }
            let (func_id, sig) = self
                .funcs
                .get(&f.key)
                .cloned()
                .ok_or_else(|| format!("AOT function `{}` was not declared", f.key))?;
            self.declare_hybrid_method(&f);
            let mut ctx = Context::new();
            ctx.func = cranelift_codegen::ir::Function::with_name_signature(
                UserFuncName::user(0, func_id.as_u32()),
                sig.clone(),
            );
            let mut func_ctx = FunctionBuilderContext::new();
            {
                let mut builder = FunctionBuilder::new(&mut ctx.func, &mut func_ctx);
                let mut state = FnState::new();
                self.compile_function_body(&mut builder, &mut state, &f, None)?;
                builder.seal_all_blocks();
                builder.finalize(self.module.target_config());
            }
            let proved = leaves.as_deref_mut().and_then(|bank| {
                let module = self.program.modules.get(f.module)?;
                bank.prove(&ctx.func, &f, module)
            });
            let cached = proved.and_then(|key| leaves.as_deref()?.previous(&key).cloned())
                .filter(|_| cranelift_codegen::verify_function(&ctx.func, self.module.isa()).is_ok());
            if let (Some(key), Some(fragment), Some(bank)) = (proved, cached, leaves.as_deref_mut()) {
                self.module.define_function_bytes(func_id, u64::from(fragment.alignment), &fragment.code, &[])
                    .map_err(|e| format!("cannot define cached scalar AOT function {}: {:?}", f.key, e))?;
                bank.record(key, fragment, true);
                continue;
            }
            self.module
                .define_function(func_id, &mut ctx)
                .map_err(|e| format!("cannot define AOT function `{}`: {:?}", f.key, e))?;
            if let (Some(key), Some(bank)) = (proved, leaves.as_deref_mut()) {
                if let Some(fragment) = native_cache::fragments::Fragment::from_backend(&ctx) {
                    bank.record(key, fragment, false);
                }
            }
        }
        if self.test_mode {
            self.emit_test_main()?;
        } else {
            self.emit_main()?;
        }
        // 把入口表 + 栈图打包的 WHM1 段作为数据符号嵌入目标文件；同时随产物返回字节，
        // 供构建路径写 `.whm` 旁车与本 crate 产物级测试解码复验。
        let whm = self.hybrid.encode();
        let whm_slot = self
            .module
            .declare_data(hybrid_emit::HYBRID_META_SYMBOL, Linkage::Local, true, false)
            .map_err(|e| format!("cannot declare hybrid meta symbol: {e}"))?;
        let mut whm_desc = DataDescription::new();
        whm_desc.set_align(8);
        whm_desc.define(whm.clone().into_boxed_slice());
        self.module
            .define_data(whm_slot, &whm_desc)
            .map_err(|e| format!("cannot define hybrid meta data: {e}"))?;
        let product = self.module.finish();
        let bytes = product
            .emit()
            .map_err(|e| format!("cannot emit AOT object: {}", e))?;
        Ok((bytes, self.metadata, whm))
    }

    fn compile_function_body(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        f: &FnDef,
        resume: Option<(Option<wang_core::ir::ResumePc>, &wang_core::ir::ContinuationPlan)>,
    ) -> Result<(), String> {
        let scalar = if self.has_typed_owner() { None } else {
            self.scalar_register_plan(f, &builder.func.signature, resume.is_some())
        };
        state.source_module = Some(f.module);
        if let Some(plan) = scalar {
            return self.emit_scalar_register_graph(builder, state, plan);
        }
        state.order_calls = self.order_proofs.get(&f.key).cloned().unwrap_or_default();
        let entry = builder.create_block();
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);
        if f.is_extern {
            return self.compile_extern(builder, entry, f);
        }
        let cancel_bb = builder.create_block();
        state.cancel_block = Some(cancel_bb);
        state.fallible_task_frame = self.program.may_unwind_fallible_task(&f.key)
            || self.checked_leaf_frames.contains(f.key.as_str());
        if let Some(plan) = &self.typed_plan {
            if f.key == plan.launch.worker {
                // Assert(false) records TLS failure and locally unwinds this worker.
                state.fallible_task_frame = true;
                state.typed_i32_leaf = true;
            } else if f.key == plan.launch.owner_entry {
                state.typed_phase = plan.entry_phase();
            } else {
                return Err(typed_root::EXECUTOR.into());
            }
        }
        if let Some(launch) = self.frame_launch() {
            if f.key != launch.worker { return Err(typed_root::EXECUTOR.into()); }
            state.fallible_task_frame = true;
            state.typed_i32_leaf = true;
        }
        state.ordinary_invocation_rollback = self.self_link_win64
            && self.runtime.plugin.is_none()
            && !self.has_typed_owner()
            && resume.is_none()
            && self.program.continuation(&f.key).is_none();
        state.dense_i32 = self.self_link_win64 && self.runtime.dense_i32.is_some()
            && !self.test_mode && !state.fallible_task_frame && resume.is_none()
            && self.program.continuation(&f.key).is_none();
        let method = is_method_key(&f.key);
        let mut index = 0usize;
        if method {
            let self_var = state.bind(builder, "self", ClTy::I64);
            builder.def_var(self_var, builder.block_params(entry)[0]);
            index = 1;
        }
        for (name, ty) in &f.params {
            let Some(ct) = self.register_type(ty)? else {
                continue;
            };
            let param = builder.block_params(entry)[index];
            index += 1;
            let var = state.bind(builder, name, ct);
            builder.def_var(var, param);
        }
        if let Some((None, plan)) = resume {
            let raw = builder.block_params(entry)[index + 1];
            let start = plan.deadline_start.as_ref().ok_or("missing checked deadline start")?;
            let body = executable_body(self.program, f).map_err(|e| e.to_string())?.ok_or("missing deadline start body")?;
            for instruction in start.prefix(body).ok_or("invalid checked deadline prefix")? {
                state.temps.clear();
                self.emit_cancel_check(builder, state)?;
                self.compile_stmt(builder, state, &instruction.op)?;
            }
            self.emit_cancel_check(builder, state)?;
            let delay = self.expr(builder, state, start.delay(body).ok_or("missing checked duration")?)?;
            if builder.func.dfg.value_type(delay) != types::I64 { return Err("invalid checked int32 deadline value".into()); }
            // PC zero returns one tagged int32 value, never an arbitrary Task
            // identity. The existing runtime creates its scoped deadline.
            let bits = builder.ins().band_imm_u(delay, 0xffff_ffff);
            let encoded = builder.ins().iadd_imm_s(bits, 1);
            builder.ins().store(MemFlagsData::trusted(), encoded, raw, Self::RESUME_ACTION);
            self.cleanup(builder, state, 0);
        } else if let Some((Some(pc), plan)) = resume {
            let raw = builder.block_params(entry)[index + 1];
            let site = plan.site(pc).ok_or("missing checked resume PC")?;
            state.ready_await = Some((site.await_id, builder.block_params(entry)[index]));
            let body = executable_body(self.program, f).map_err(|e| e.to_string())?.ok_or("missing resume body")?;
            use wang_core::ir::{ResumeEdge, RESUME_SLOTS};
            let iteration = if matches!(site.edge, ResumeEdge::Repeat { .. }) {
                let control = plan.counted_loop.as_ref().ok_or("missing checked loop")?;
                let index = Self::read_resume_slot(builder, raw, control.slot + RESUME_SLOTS, ClTy::I64)?;
                let valid = builder.ins().icmp_imm_u(IntCC::UnsignedLessThan, index, control.trips);
                let checked = builder.create_block();
                let invalid = builder.create_block();
                builder.ins().brif(valid, checked, &[], invalid, &[]);
                builder.switch_to_block(invalid);
                let fail = builder.ins().iconst(types::I64, -1);
                builder.ins().store(MemFlagsData::trusted(), fail, raw, Self::RESUME_ACTION);
                builder.ins().jump(cancel_bb, &[]);
                builder.switch_to_block(checked);
                Some((control, index))
            } else { None };
            let depth = site.region.depth();
            for level in 0..=depth {
                if level != 0 { state.push_scope(); }
                for (i, spill) in plan.spills.iter().enumerate() {
                    if spill.region.depth() == level && site.incoming_mask & (1 << i) != 0 {
                        let ty = cl_type(&spill.ty)?.ok_or("void spill")?;
                        let saved = Self::read_resume_slot(builder, raw, i + RESUME_SLOTS, ty)?;
                        let var = state.bind_typed(builder, &spill.binding, ty, spill.ty.clone());
                        builder.def_var(var, saved);
                    }
                }
            }
            let guarded_break = match (iteration.and_then(|(loop_, _)| loop_.break_at), site.edge) {
                (Some(ordinal), ResumeEdge::Repeat { exit, .. }) => {
                    let target = site.loop_break_target(body, ordinal).ok_or("invalid guarded loop break")?;
                    let leave = builder.create_block();
                    let unproved = builder.create_block();
                    state.loops.push((target, LoopTargets { cleanup_from: 0, break_block: leave, continue_block: unproved }));
                    Some((leave, unproved, exit))
                }
                _ => None,
            };
            for instruction in site.instructions(body).ok_or("invalid checked resume region")? {
                if is_terminated(builder) { break; }
                state.temps.clear();
                self.compile_stmt(builder, state, &instruction.op)?;
            }
            if !is_terminated(builder) {
                let mut mask = builder.ins().iconst(types::I64, site.outgoing_mask);
                let next = match site.edge {
                    ResumeEdge::Stop => None,
                    ResumeEdge::Jump(next) => Some(builder.ins().iconst(types::I64, next.number() as i64)),
                    ResumeEdge::Repeat { again, exit } => {
                        let (control, index) = iteration.ok_or("missing signed loop index")?;
                        let updated = builder.ins().iadd_imm_s(index, 1);
                        let repeats = builder.ins().icmp_imm_u(IntCC::UnsignedLessThan, updated, control.trips);
                        let kept = builder.ins().iconst(types::I64, site.incoming_mask);
                        mask = builder.ins().select(repeats, kept, mask);
                        builder.ins().store(MemFlagsData::trusted(), updated, raw, ((control.slot + RESUME_SLOTS) * 8) as i32);
                        let yes = builder.ins().iconst(types::I64, again.number() as i64);
                        let no = builder.ins().iconst(types::I64, exit.number() as i64);
                        Some(builder.ins().select(repeats, yes, no))
                    }
                    ResumeEdge::Select { branch, on_true, on_false } => {
                        let condition = site.condition(body, branch).ok_or("missing checked resume condition")?;
                        state.temps.clear();
                        let v = self.expr(builder, state, condition)?;
                        let v = self.as_bool(builder, v);
                        let on_true = builder.ins().iconst(types::I64, on_true.number() as i64);
                        let on_false = builder.ins().iconst(types::I64, on_false.number() as i64);
                        Some(builder.ins().select(v, on_true, on_false))
                    }
                };
                if let Some(action) = next {
                    // Do not transfer ownership until the condition completes.
                    // The checked outgoing mask retires out-of-scope scalar slots;
                    // imported owned slots remain under existing frame cleanup.
                    self.save_resume_slots(builder, state, plan, site, raw)?;
                    builder.ins().store(MemFlagsData::trusted(), mask, raw, Self::RESUME_MASK);
                    builder.ins().store(MemFlagsData::trusted(), action, raw, Self::RESUME_ACTION);
                }
                self.cleanup(builder, state, 0);
            }
            if let Some((leave, unproved, exit)) = guarded_break {
                state.loops.pop();
                if !is_terminated(builder) { self.emit_default_return(builder, &f.ret)?; }
                builder.switch_to_block(unproved);
                let error = builder.ins().iconst(types::I64, -1);
                builder.ins().store(MemFlagsData::trusted(), error, raw, Self::RESUME_ACTION);
                self.emit_default_return(builder, &f.ret)?;
                // The ordinary checked break edge already cleaned lexical
                // locals. Publish only the checked convergence, not a rearm.
                builder.switch_to_block(leave);
                self.save_resume_slots(builder, state, plan, site, raw)?;
                let mask = builder.ins().iconst(types::I64, site.outgoing_mask);
                let action = builder.ins().iconst(types::I64, exit.number() as i64);
                builder.ins().store(MemFlagsData::trusted(), mask, raw, Self::RESUME_MASK);
                builder.ins().store(MemFlagsData::trusted(), action, raw, Self::RESUME_ACTION);
                self.emit_default_return(builder, &f.ret)?;
            }
            for _ in 0..depth { state.pop_scope(); }
        } else if self.program.continuation(&f.key).is_some_and(|plan| plan.deadline_start.is_some()) {
            // A direct checked caller is prohibited by the compiler. Defend
            // against accidental ordinary entry without emitting a blocking body.
            self.emit_fail(builder, "locally produced deadline worker is continuation-only")?;
            self.emit_test_failure_check(builder, state)?;
            builder.ins().trap(cranelift_codegen::ir::TrapCode::user(1).expect("valid trap code"));
        } else if let Some(body) = executable_body(self.program, f).map_err(|e| e.to_string())? {
            if self.self_link_win64 && self.runtime.plugin.is_none()
                && !self.test_mode && !state.fallible_task_frame
            {
                state.local_strong = local_strong::Plan::checked(self.program, f, body);
            }
            if state.ordinary_invocation_rollback && !self.test_mode && !state.fallible_task_frame {
                state.local_arena = local_arena::Plan::checked(self.program, f);
            }
            self.compile_block(builder, state, body)?;
            if matches!(state.typed_phase,
                typed_root::Phase::InitCapture | typed_root::Phase::Ready | typed_root::Phase::Pending(_))
            {
                return Err("E_TYPED_TASK_STATE: incomplete native typed task".into());
            }
        }
        let block = builder.current_block().expect("function block");
        let terminated = builder
            .func
            .layout
            .last_inst(block)
            .map(|inst| builder.func.dfg.insts[inst].opcode().is_terminator())
            .unwrap_or(false);
        if !terminated {
            self.emit_default_return(builder, &f.ret)?;
        }
        builder.switch_to_block(cancel_bb);
        self.emit_default_return(builder, &f.ret)?;
        Ok(())
    }

    fn save_resume_slots(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
        plan: &wang_core::ir::ContinuationPlan,
        site: &wang_core::ir::ResumeSite,
        raw: Value,
    ) -> Result<(), String> {
        for (i, spill) in plan.spills.iter().enumerate() {
            let bit = 1 << i;
            let update = site.writeback_mask & bit != 0;
            if !update && site.new_spill_mask & bit == 0 { continue; }
            let mut value = if update {
                let (var, ty) = state.scopes[0].get(&spill.binding).ok_or("missing checked accumulator local")?;
                if !spill.mutable || *ty != spill.ty {
                    return Err("invalid checked mutable spill".into());
                }
                builder.use_var(*var)
            } else if plan.counted_loop.as_ref().is_some_and(|loop_| loop_.initializer == site.pc && loop_.slot == i) {
                builder.ins().iconst(types::I64, 0)
            } else {
                let var = state.lookup(&spill.binding).ok_or("missing checked spill local")?;
                builder.use_var(var)
            };
            if !update && matches!(spill.ty, Type::Arc(_)) {
                value = self.own(builder, 221, value, None);
            }
            let bits = Self::resume_bits(builder, value)?;
            let offset = ((i + wang_core::ir::RESUME_SLOTS) * 8) as i32;
            builder.ins().store(MemFlagsData::trusted(), bits, raw, offset);
        }
        Ok(())
    }

    fn emit_default_return(
        &mut self,
        builder: &mut FunctionBuilder,
        ty: &Type,
    ) -> Result<(), String> {
        if let Some(ct) = self.register_type(ty)? {
            let zero = zero_value(builder, ct.ir());
            builder.ins().return_(&[zero]);
        } else {
            builder.ins().return_(&[]);
        }
        Ok(())
    }

    fn hosted_import(&mut self, symbol: &str, params: &[ClType], returns: &[ClType]) -> Result<RuntimeId, String> {
        let mut sig = Signature::new(self.call_conv);
        sig.params.extend(params.iter().copied().map(AbiParam::new));
        sig.returns.extend(returns.iter().copied().map(AbiParam::new));
        self.module.declare_function(symbol, Linkage::Import, &sig).map(RuntimeId::Bound).map_err(|e| e.to_string())
    }

    fn capture_host_args(&mut self, builder: &mut FunctionBuilder, entry: cranelift_codegen::ir::Block) -> Result<(), String> {
        if self.module.isa().triple().operating_system != OperatingSystem::Windows {
            let ptr = self.module.target_config().pointer_type();
            let capture = self.hosted_import("wang_capture_args", &[types::I32, ptr], &[])?;
            let args = builder.block_params(entry).to_vec();
            self.call_runtime(builder, capture, &args);
        }
        Ok(())
    }

    fn emit_main(&mut self) -> Result<(), String> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if let Some((frame, runtime)) = self.typed_frame.take() {
            let result = frame.emit_owned_main(self, runtime);
            self.typed_frame = Some((frame, runtime));
            return result;
        }
        let main_key = self
            .program
            .main_key()
            .ok_or_else(|| "AOT requires a `main` function".to_string())?;
        let (user_id, user_sig) = self
            .funcs
            .get(&main_key)
            .cloned()
            .ok_or_else(|| "AOT main was not declared".to_string())?;
        if !user_sig.params.is_empty() {
            return Err("AOT `main` must not take parameters".to_string());
        }
        let mut sig = Signature::new(self.call_conv);
        sig.params.push(AbiParam::new(types::I32));
        sig.params
            .push(AbiParam::new(self.module.target_config().pointer_type()));
        sig.returns.push(AbiParam::new(types::I32));
        let main_id = self
            .module
            .declare_function("main", Linkage::Export, &sig)
            .map_err(|e| format!("cannot declare native main: {}", e))?;
        let mut ctx = Context::new();
        ctx.func = cranelift_codegen::ir::Function::with_name_signature(
            UserFuncName::user(0, main_id.as_u32()),
            sig.clone(),
        );
        let mut func_ctx = FunctionBuilderContext::new();
        {
            let mut builder = FunctionBuilder::new(&mut ctx.func, &mut func_ctx);
            let entry = builder.create_block();
            builder.append_block_params_for_function_params(entry);
            builder.switch_to_block(entry);

            let run_block = builder.create_block();
            if let Some(plugin) = self.runtime.plugin {
                let exit_block = builder.create_block();
                let call = {
                    let callee = self.runtime_ref(plugin, builder.func);
                    builder.ins().call(callee, &[])
                };
                let code = builder.inst_results(call)[0];
                let handled = builder
                    .ins()
                    .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, code, 0);
                builder.ins().brif(handled, exit_block, &[], run_block, &[]);
                builder.switch_to_block(exit_block);
                builder.ins().return_(&[code]);
            } else {
                builder.ins().jump(run_block, &[]);
            }

            builder.switch_to_block(run_block);
            if self.typed_plan.is_some() { self.typed_enter(&mut builder)?; }
            self.capture_host_args(&mut builder, entry)?;
            self.init_globals(&mut builder)?;
            let call = {
                let callee = self.module.declare_func_in_func(user_id, builder.func);
                builder.ins().call(callee, &[])
            };
            let code = match user_sig.returns.first().map(|p| p.value_type) {
                None => builder.ins().iconst(types::I32, 0),
                Some(types::I8) => {
                    let value = builder.inst_results(call)[0];
                    builder.ins().uextend(types::I32, value)
                }
                Some(types::I64) => {
                    let value = builder.inst_results(call)[0];
                    builder.ins().ireduce(types::I32, value)
                }
                Some(other) => {
                    return Err(format!(
                        "AOT `main` cannot return {} (use void, bool or integer)",
                        other
                    ))
                }
            };
            // Typed observe already retired the only permitted physical worker.
            if self.typed_plan.is_none() { self.drain_workers(&mut builder); }
            self.release_globals(&mut builder)?;
            builder.ins().return_(&[code]);
            builder.seal_all_blocks();
            builder.finalize(self.module.target_config());
        }
        self.module
            .define_function(main_id, &mut ctx)
            .map_err(|e| format!("cannot define native main: {}", e))?;
        Ok(())
    }

    /// Emit the test-harness `main`: call every selected `@Test` function
    /// through the C runtime's per-case isolation wrapper, OR-ing the
    /// per-case status into the process exit code.
    fn emit_test_main(&mut self) -> Result<(), String> {
        let ptr = self.module.target_config().pointer_type();
        let mut sig = Signature::new(self.call_conv);
        sig.params.push(AbiParam::new(types::I32));
        sig.params.push(AbiParam::new(ptr));
        sig.returns.push(AbiParam::new(types::I32));
        let main_id = self
            .module
            .declare_function("main", Linkage::Export, &sig)
            .map_err(|e| format!("cannot declare native test main: {}", e))?;
        let mut ctx = Context::new();
        ctx.func = cranelift_codegen::ir::Function::with_name_signature(
            UserFuncName::user(0, main_id.as_u32()),
            sig.clone(),
        );
        let mut func_ctx = FunctionBuilderContext::new();
        {
            let mut builder = FunctionBuilder::new(&mut ctx.func, &mut func_ctx);
            let entry = builder.create_block();
            builder.append_block_params_for_function_params(entry);
            builder.switch_to_block(entry);

            self.capture_host_args(&mut builder, entry)?;
            let mut acc = builder.ins().iconst(types::I32, 0);
            let test_run_id = self.runtime.test_run;
            let entries = self.test_entries.clone();
            for (key, name) in &entries {
                // The process is shared, unlike the VM. Reset before globals
                // even if the last assertion aborted its case. A global may
                // itself bind Mock.Set during the first initialization.
                if matches!(self.runtime.mock_set, RuntimeId::Slot(i) if self.runtime.imports[i].bound.is_some()) {
                    self.call_runtime(&mut builder, self.runtime.mock_clear, &[]);
                }
                self.call_runtime(&mut builder, self.runtime.test_begin, &[]);
                self.release_globals(&mut builder)?;
                self.init_globals(&mut builder)?;
                let (func_id, _) = self
                    .funcs
                    .get(key)
                    .cloned()
                    .ok_or_else(|| format!("AOT test function `{}` was not declared", key))?;
                let callee_ref = self.module.declare_func_in_func(func_id, builder.func);
                let fn_addr = builder.ins().func_addr(ptr, callee_ref);
                let name_ptr = self.make_c_str(&mut builder, name.as_bytes())?;
                let run = self.runtime_ref(test_run_id, builder.func);
                let call = builder.ins().call(run, &[name_ptr, fn_addr]);
                let status = builder.inst_results(call)[0];
                self.drain_workers(&mut builder);
                acc = builder.ins().bor(acc, status);
            }
            builder.ins().return_(&[acc]);
            builder.seal_all_blocks();
            builder.finalize(self.module.target_config());
        }
        self.module
            .define_function(main_id, &mut ctx)
            .map_err(|e| format!("cannot define native test main: {}", e))?;
        Ok(())
    }

    fn own(&mut self, builder: &mut FunctionBuilder, op: i64, handle: Value, arg: Option<Value>) -> Value {
        let zero = builder.ins().iconst(types::I64, 0);
        if op == 240 {
            return self.call_runtime(builder, self.runtime.result_retain, &[handle])
                .expect("result_retain returns a handle");
        }
        if op == 241 || op == 242 {
            let free_tag = builder.ins().iconst(types::I64, i64::from(op == 242));
            self.call_runtime(builder, self.runtime.result_release, &[handle, free_tag]);
            return zero;
        }
        let op = builder.ins().iconst(types::I64, op);
        self.call_runtime(builder, self.runtime.own_call, &[op, handle, arg.unwrap_or(zero)])
            .expect("wang_ownership returns a slot")
    }

    /// Detect only checked identity casts of the private, pointer-niche
    /// optional-reference carrier. Everything else keeps its prior path.
    fn option_reference_cast_origin(
        &self, expression: &Expr, ty: &Type,
    ) -> Result<Option<wang_core::ir::OptionReferenceOrigin>, String> {
        if matches!(expression.kind, ExprKind::Cast { .. })
            && ty.owns_rc_handle()
        {
            return wang_core::ir::checked_option_reference_cast_origin(self.program, expression)
                .map(Some).ok_or_else(|| "AOT unproved optional reference identity cast".into());
        }
        Ok(None)
    }

    // Calls produce owned results; reading an existing local borrows it.
    fn own_result(&mut self, builder: &mut FunctionBuilder, expr: &Expr, value: Value, op: i64) -> Result<Value, String> {
        use wang_core::ir::OptionReferenceOrigin;
        if op == 222 && matches!(expr.kind, ExprKind::Cast { .. }) {
            if let Some(origin) = self.option_reference_cast_origin(expr, &self.expr_type(expr.id)?)? {
                return Ok(match origin {
                    OptionReferenceOrigin::Owned => value,
                    OptionReferenceOrigin::Borrowed => self.own(builder, 221, value, None),
                });
            }
        }
        if op == 241 || op == 242 {
            return match &expr.kind {
                ExprKind::Call { .. } | ExprKind::Match { .. } => Ok(value),
                _ => Ok(self.own(builder, 240, value, None)),
            };
        }
        match (&expr.kind, op) {
            (ExprKind::Call { .. } | ExprKind::Match { .. }, _) => Ok(value),
            (ExprKind::Ident(_) | ExprKind::Field { .. } | ExprKind::Index { .. }, 222) => {
                Ok(self.own(builder, 221, value, None))
            }
            (ExprKind::Ident(_), 224) => Ok(self.own(builder, 223, value, None)),
            _ => Err("AOT does not support aliasing this ownership handle".into()),
        }
    }

    fn compile_block(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        block: &Body,
    ) -> Result<(), String> {
        let start = state.drops.len();
        let prior_loans = state.packed_loans;
        for instruction in block.executable_prefix() {
            if is_terminated(builder) {
                break;
            }
            state.temps.clear();
            self.compile_stmt(builder, state, &instruction.op)?;
        }
        if !is_terminated(builder) { self.cleanup(builder, state, start); }
        state.drops.truncate(start);
        state.packed_loans = prior_loans;
        Ok(())
    }

    fn fn_key_of(&self, expr: &Expr) -> Option<String> {
        match self.program.resolutions.get(expr.id as usize) {
            Some(Res::Fn { module, name, take_params, mutable_params, .. })
                if take_params.is_empty() && mutable_params.is_empty()
                    && !wang_core::checker::is_scalar_instance_name(name) =>
            {
                Some(format!("m{}::{}", module, name))
            }
            Some(Res::FnRef { module, name }) => {
                let key = format!("m{module}::{name}");
                self.program.functions.get(&key).filter(|f| {
                    !f.is_specialization_template() && f.generic_instance.is_none()
                }).map(|_| key)
            }
            _ => None,
        }
    }

    fn runtime_ref(
        &mut self,
        id: RuntimeId,
        func: &mut cranelift_codegen::ir::Function,
    ) -> cranelift_codegen::ir::FuncRef {
        let id = match id {
            RuntimeId::Bound(id) => id,
            RuntimeId::Slot(index) => {
                let import = &mut self.runtime.imports[index];
                match import.bound {
                    Some(id) => id,
                    None => {
                        // Catalog names and ABIs are compiler constants in a
                        // namespace disjoint from wang_m<id>__* user symbols.
                        let id = self.module.declare_function(
                            &import.name, Linkage::Import, &import.signature,
                        ).expect("internal runtime ABI declaration conflict");
                        import.bound = Some(id);
                        id
                    }
                }
            }
        };
        self.module.declare_func_in_func(id, func)
    }

    fn call_runtime(
        &mut self,
        builder: &mut FunctionBuilder,
        id: RuntimeId,
        args: &[Value],
    ) -> Option<Value> {
        let callee = self.runtime_ref(id, builder.func);
        let sigref = builder.func.dfg.ext_funcs[callee].signature;
        let sig = &builder.func.dfg.signatures[sigref];
        let want: Vec<types::Type> = sig.params.iter().map(|p| p.value_type).collect();
        let mut widened = Vec::with_capacity(args.len());
        for (i, &arg) in args.iter().enumerate() {
            let want_ty = want.get(i).copied().unwrap_or(types::I64);
            let got = builder.func.dfg.value_type(arg);
            let v = if got == types::I8 && want_ty == types::I64 {
                builder.ins().uextend(types::I64, arg)
            } else if got == types::I64 && want_ty == types::I8 {
                builder.ins().ireduce(types::I8, arg)
            } else {
                arg
            };
            widened.push(v);
        }
        let call = builder.ins().call(callee, &widened);
        builder.inst_results(call).first().copied()
    }

    fn task_thunk(&mut self, key: &str) -> Result<FuncId, String> {
        if let Some(id) = self.thunk_ids.get(key) {
            return Ok(*id);
        }
        let f = self
            .program
            .functions
            .get(key)
            .cloned()
            .ok_or_else(|| format!("AOT cannot find task entry `{}`", key))?;
        let (target, _) = self
            .funcs
            .get(key)
            .cloned()
            .ok_or_else(|| format!("AOT task entry `{}` was not declared", key))?;
        let n = self.thunk_count;
        self.thunk_count += 1;
        let name = format!("wang_task_thunk_{}", n);
        let ptr = self.module.target_config().pointer_type();
        let mut sig = Signature::new(self.call_conv);
        sig.params.push(AbiParam::new(ptr));
        // Defined in this object: the in-tree linker has no C compilation step,
        // so emitting the trampoline as C text (the old `thunks` string) left
        // `wang_task_thunk_N` as an unresolved import and the image refused to
        // load with 0xC0000139.
        let id = self
            .module
            .declare_function(&name, Linkage::Local, &sig)
            .map_err(|e| format!("cannot declare AOT task thunk `{}`: {}", name, e))?;
        let mut ctx = Context::new();
        ctx.func = cranelift_codegen::ir::Function::with_name_signature(
            UserFuncName::user(0, id.as_u32()),
            sig,
        );
        let mut func_ctx = FunctionBuilderContext::new();
        {
            let mut builder = FunctionBuilder::new(&mut ctx.func, &mut func_ctx);
            let block = builder.create_block();
            builder.append_block_params_for_function_params(block);
            builder.switch_to_block(block);
            builder.seal_block(block);
            let raw = builder.block_params(block)[0];
            let mut args = Vec::new();
            for (i, (_, ty)) in f.params.iter().enumerate() {
                let ct = cl_type(ty)?
                    .ok_or_else(|| format!("AOT task entry `{}` has a void parameter", key))?
                    .ir();
                let bits = builder.ins().load(
                    types::I64,
                    MemFlagsData::trusted(),
                    raw,
                    ((i as i32) + 1) * 8,
                );
                let value = match ct {
                    types::I64 => bits,
                    types::I8 => builder.ins().ireduce(types::I8, bits),
                    types::F64 => builder.ins().bitcast(types::F64, MemFlagsData::new(), bits),
                    other => {
                        return Err(format!(
                            "AOT task entry `{}` cannot marshal parameter type {:?}",
                            key, other
                        ))
                    }
                };
                args.push(value);
            }
            // A task cancelled before it starts still owns its Arc arguments.
            let flag = self.call_runtime(&mut builder, self.runtime.cancel_check, &[])
                .expect("cancel check returns a flag");
            let cancelled = builder.ins().icmp_imm_s(IntCC::NotEqual, flag, 0);
            let invoke = builder.create_block();
            let release = builder.create_block();
            builder.ins().brif(cancelled, release, &[], invoke, &[]);
            builder.switch_to_block(invoke);
            let tref = self.module.declare_func_in_func(target, builder.func);
            builder.ins().call(tref, &args);
            builder.ins().jump(release, &[]);
            builder.switch_to_block(release);
            for ((_, ty), &arg) in f.params.iter().zip(&args) {
                if matches!(ty, Type::Arc(_)) {
                    self.own(&mut builder, 222, arg, None);
                }
            }
            builder.ins().return_(&[]);
            builder.seal_all_blocks();
            builder.finalize(self.module.target_config());
        }
        self.module
            .define_function(id, &mut ctx)
            .map_err(|e| format!("cannot define AOT task thunk `{}`: {:?}", name, e))?;
        self.thunk_ids.insert(key.to_string(), id);
        Ok(id)
    }

    // Internal C frame layout: four capture slots, twelve spill slots, initialized
    // spill mask, and a step result. This is not Wang's public data layout/ABI.
    const RESUME_MASK: i32 = ((wang_core::ir::RESUME_SLOTS + wang_core::ir::RESUME_SPILLS) * 8) as i32;
    const RESUME_ACTION: i32 = Self::RESUME_MASK + 8;

    fn read_resume_slot(builder: &mut FunctionBuilder, raw: Value, index: usize, ty: ClTy) -> Result<Value, String> {
        let bits = builder.ins().load(types::I64, MemFlagsData::trusted(), raw, (index * 8) as i32);
        Ok(match ty.ir() {
            types::I64 => bits,
            types::I8 => builder.ins().ireduce(types::I8, bits),
            types::F64 => builder.ins().bitcast(types::F64, MemFlagsData::new(), bits),
            _ => return Err("unsupported resume slot register".into()),
        })
    }

    fn resume_bits(builder: &mut FunctionBuilder, value: Value) -> Result<Value, String> {
        Ok(match builder.func.dfg.value_type(value) {
            types::I64 => value,
            types::I8 => builder.ins().uextend(types::I64, value),
            types::F64 => builder.ins().bitcast(types::I64, MemFlagsData::new(), value),
            _ => return Err("unsupported resume slot register".into()),
        })
    }

    fn resume_thunk(&mut self, key: &str) -> Result<FuncId, String> {
        use wang_core::ir::{ResumeSlot, RESUME_SLOTS};
        if let Some(id) = self.resume_thunk_ids.get(key) { return Ok(*id); }
        let plan = self.program.continuation(key).cloned().ok_or("AOT missing checked continuation")?;
        let f = self.program.functions.get(key).cloned().ok_or("AOT missing async worker")?;
        let ptr = self.module.target_config().pointer_type();
        let mut body_sig = self.funcs.get(key).ok_or("AOT missing emitted async worker")?.1.clone();
        body_sig.params.extend([AbiParam::new(types::I8), AbiParam::new(ptr)]);
        let n = self.thunk_count;
        self.thunk_count += 1;
        let mut parts = Vec::new();
        let start = std::iter::once((None, 0, 0)).take(usize::from(plan.deadline_start.is_some()));
        let resumed = plan.sites.iter().map(|site| (Some(site.pc), site.pc.number(), site.incoming_mask));
        for (pc, ordinal, mask) in start.chain(resumed) {
            let body = self.module.declare_function(&format!("wang_resume_body_{n}_{ordinal}"), Linkage::Local, &body_sig)
                .map_err(|e| format!("cannot declare resume body: {e}"))?;
            let mut ctx = Context::new();
            ctx.func = cranelift_codegen::ir::Function::with_name_signature(
                UserFuncName::user(0, body.as_u32()), body_sig.clone(),
            );
            let mut func_ctx = FunctionBuilderContext::new();
            {
                let mut builder = FunctionBuilder::new(&mut ctx.func, &mut func_ctx);
                self.compile_function_body(&mut builder, &mut FnState::new(), &f, Some((pc, &plan)))?;
                builder.seal_all_blocks();
                builder.finalize(self.module.target_config());
            }
            self.module.define_function(body, &mut ctx)
                .map_err(|e| format!("cannot define resume body: {e:?}"))?;
            parts.push((ordinal, mask, body));
        }

        let mut sig = Signature::new(self.call_conv);
        sig.params.extend([AbiParam::new(ptr), AbiParam::new(types::I64), AbiParam::new(types::I64)]);
        sig.returns.push(AbiParam::new(types::I64));
        let id = self.module.declare_function(&format!("wang_resume_thunk_{n}"), Linkage::Local, &sig)
            .map_err(|e| format!("cannot declare resume thunk: {e}"))?;
        let mut ctx = Context::new();
        ctx.func = cranelift_codegen::ir::Function::with_name_signature(
            UserFuncName::user(0, id.as_u32()), sig,
        );
        let mut func_ctx = FunctionBuilderContext::new();
        {
            let mut builder = FunctionBuilder::new(&mut ctx.func, &mut func_ctx);
            let entry = builder.create_block();
            builder.append_block_params_for_function_params(entry);
            builder.switch_to_block(entry);
            let raw = builder.block_params(entry)[0];
            let pc = builder.block_params(entry)[1];
            let result = builder.block_params(entry)[2];
            let discard = builder.ins().icmp_imm_s(IntCC::Equal, result, 2);
            let zero = builder.ins().iconst(types::I64, 0);
            let check = builder.create_block();
            let validity = builder.create_block();
            let invoke = builder.create_block();
            let release = builder.create_block();
            let finish = builder.create_block();
            let invalid = builder.create_block();
            builder.ins().brif(discard, release, &[], validity, &[]);
            builder.switch_to_block(validity);
            let boolean = builder.ins().icmp_imm_u(IntCC::UnsignedLessThanOrEqual, result, 1);
            builder.ins().brif(boolean, check, &[], invalid, &[]);
            builder.switch_to_block(check);
            builder.ins().store(MemFlagsData::trusted(), zero, raw, Self::RESUME_ACTION);
            let flag = self.call_runtime(&mut builder, self.runtime.cancel_check, &[])
                .expect("cancel check returns a flag");
            let cancelled = builder.ins().icmp_imm_s(IntCC::NotEqual, flag, 0);
            builder.ins().brif(cancelled, finish, &[], invoke, &[]);
            builder.switch_to_block(invoke);
            let mut args = Vec::with_capacity(RESUME_SLOTS + 2);
            for (i, (_, ty)) in f.params.iter().enumerate() {
                args.push(Self::read_resume_slot(&mut builder, raw, i, cl_type(ty)?.ok_or("void resumable slot")?)?);
            }
            args.push(builder.ins().ireduce(types::I8, result));
            args.push(raw);
            let saved = builder.ins().load(types::I64, MemFlagsData::trusted(), raw, Self::RESUME_MASK);
            for (ordinal, mask, part) in parts {
                let address = builder.create_block();
                let next = builder.create_block();
                let matched = builder.ins().icmp_imm_s(IntCC::Equal, pc, ordinal as i64);
                builder.ins().brif(matched, address, &[], next, &[]);
                builder.switch_to_block(address);
                let dispatch = builder.create_block();
                let mut initialized = builder.ins().icmp_imm_s(IntCC::Equal, saved, mask);
                if ordinal == 0 {
                    let initial = builder.ins().icmp_imm_s(IntCC::Equal, result, 0);
                    initialized = builder.ins().band(initialized, initial);
                }
                builder.ins().brif(initialized, dispatch, &[], invalid, &[]);
                builder.switch_to_block(dispatch);
                let target = self.module.declare_func_in_func(part, builder.func);
                builder.ins().call(target, &args);
                builder.ins().jump(finish, &[]);
                builder.switch_to_block(next);
            }
            builder.ins().jump(invalid, &[]);
            builder.switch_to_block(invalid);
            let failed = builder.ins().iconst(types::I64, -1);
            builder.ins().return_(&[failed]);
            builder.switch_to_block(finish);
            let action = builder.ins().load(types::I64, MemFlagsData::trusted(), raw, Self::RESUME_ACTION);
            builder.ins().return_(&[action]);

            builder.switch_to_block(release);
            for (i, slot) in plan.slots.iter().enumerate() {
                if *slot == ResumeSlot::RetainedArc {
                    let arg = Self::read_resume_slot(&mut builder, raw, i, ClTy::I64)?;
                    self.own(&mut builder, 222, arg, None);
                }
            }
            let mask = builder.ins().load(types::I64, MemFlagsData::trusted(), raw, Self::RESUME_MASK);
            for (i, spill) in plan.spills.iter().enumerate() {
                if matches!(spill.ty, Type::Arc(_)) {
                    let bit = builder.ins().band_imm_s(mask, 1 << i);
                    let initialized = builder.ins().icmp_imm_s(IntCC::NotEqual, bit, 0);
                    let drop = builder.create_block();
                    let next = builder.create_block();
                    builder.ins().brif(initialized, drop, &[], next, &[]);
                    builder.switch_to_block(drop);
                    let value = Self::read_resume_slot(&mut builder, raw, RESUME_SLOTS + i, ClTy::I64)?;
                    self.own(&mut builder, 222, value, None);
                    builder.ins().jump(next, &[]);
                    builder.switch_to_block(next);
                }
            }
            builder.ins().return_(&[zero]);
            builder.seal_all_blocks();
            builder.finalize(self.module.target_config());
        }
        self.module.define_function(id, &mut ctx)
            .map_err(|e| format!("cannot define resume thunk: {e:?}"))?;
        self.resume_thunk_ids.insert(key.to_owned(), id);
        Ok(id)
    }

    fn emit_resume_launch(
        &mut self, builder: &mut FunctionBuilder, state: &mut FnState, args: &[Expr],
    ) -> Result<Value, String> {
        use wang_core::ir::{ResumeSlot, RESUME_SLOTS};
        let (worker, captures) = args.split_first().ok_or("missing checked async worker")?;
        let key = self.fn_key_of(worker).ok_or("unresolved resumable worker")?;
        let plan = self.program.continuation(&key).cloned().ok_or("missing checked resume plan")?;
        let params = self.program.functions[&key].params.clone();
        if captures.len() != plan.slots.len() { return Err("resumable capture count mismatch".into()); }
        let zero = builder.ins().iconst(types::I64, 0);
        let mut values = [zero; RESUME_SLOTS];
        for (i, (expr, (_, ty))) in captures.iter().zip(&params).enumerate() {
            let raw = self.expr(builder, state, expr)?;
            let value = self.coerce(builder, raw, cl_type(ty)?.ok_or("void resumable slot")?);
            values[i] = match builder.func.dfg.value_type(value) {
                types::I64 => value,
                types::I8 => self.bool_widen(builder, value),
                types::F64 => builder.ins().bitcast(types::I64, MemFlagsData::new(), value),
                _ => return Err(format!("unsupported resumable capture {ty}")),
            };
        }
        // Expired weak upgrades or uninitialized handles must not enter an
        // owned frame. Check all slots before retaining even the first Arc.
        let mut invalid = None;
        for (i, slot) in plan.slots.iter().enumerate() {
            if *slot != ResumeSlot::Scalar {
                let empty = builder.ins().icmp_imm_s(IntCC::Equal, values[i], 0);
                invalid = Some(invalid.map_or(empty, |old| builder.ins().bor(old, empty)));
            }
        }
        if let Some(invalid) = invalid {
            let reject = builder.create_block();
            let valid = builder.create_block();
            builder.ins().brif(invalid, reject, &[], valid, &[]);
            builder.switch_to_block(reject);
            self.emit_fail(builder, "invalid resumable capture")?;
            self.emit_test_failure_check(builder, state)?;
            builder.ins().trap(cranelift_codegen::ir::TrapCode::user(1).expect("valid trap code"));
            builder.switch_to_block(valid);
        }
        // Capture evaluation is proven pure. Retain only initialized slots after
        // the final raw read; ownership transfers iff registration returns nonzero.
        for (i, slot) in plan.slots.iter().enumerate() {
            if *slot == ResumeSlot::RetainedArc {
                values[i] = self.own(builder, 221, values[i], None);
            }
        }
        let thunk = self.resume_thunk(&key)?;
        let thunk = self.module.declare_func_in_func(thunk, builder.func);
        let entry = builder.ins().func_addr(self.module.target_config().pointer_type(), thunk);
        let count = builder.ins().iconst(types::I64, plan.sites.len() as i64);
        let targets = builder.ins().iconst(types::I64, plan.packed_targets());
        let edges = builder.ins().iconst(types::I64, plan.packed_edges());
        let task = self.call_runtime(builder, self.runtime.task_spawn_resumable,
            &[entry, count, targets, edges, values[0], values[1], values[2], values[3]])
            .ok_or("resumable registration returned no handle")?;
        let failed = builder.ins().icmp_imm_s(IntCC::Equal, task, 0);
        let reject = builder.create_block();
        let done = builder.create_block();
        builder.ins().brif(failed, reject, &[], done, &[]);
        builder.switch_to_block(reject);
        for (i, slot) in plan.slots.iter().enumerate() {
            if *slot == ResumeSlot::RetainedArc {
                self.own(builder, 222, values[i], None);
            }
        }
        self.emit_fail(builder, "cannot register resumable Task")?;
        // The hook returns inside the harness. Unwind through the ownership
        // edge, never allowing the rejected handle to reach a caller.
        self.emit_test_failure_check(builder, state)?;
        builder.ins().trap(cranelift_codegen::ir::TrapCode::user(1).expect("valid trap code"));
        builder.switch_to_block(done);
        Ok(task)
    }

    fn drain_workers(&mut self, builder: &mut FunctionBuilder) {
        // A dropped handle does not detach its task from the process lifetime.
        // Deadlines own scheduler tickets even when no Wang worker was spawned.
        if self.runtime.task_spawn_owned_ctx.into_iter().chain([
            self.runtime.task_spawn_detached, self.runtime.task_spawn,
            self.runtime.task_spawn_scoped, self.runtime.task_spawn_fallible,
            self.runtime.task_spawn_checked_leaf, self.runtime.task_spawn_resumable, self.runtime.task_after_ms,
        ]).any(|id| matches!(id, RuntimeId::Slot(i) if self.runtime.imports[i].bound.is_some())) {
            self.call_runtime(builder, self.runtime.task_drain, &[]);
        }
    }

    fn emit_task_spawn(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        key: &str,
        args: &[Expr],
        token: Option<Value>,
        launch: TaskLaunch<'_>,
    ) -> Result<Value, String> {
        use ordinary_task::CaptureOwner;

        let project = self.program;
        let plan = ordinary_task::InvocationPlan::checked(
            project, key, args, launch, targets::is_win64_msvc(self.module.isa().triple()),
        )?;
        let rollback = state.ordinary_invocation_rollback
            && token.is_none()
            && plan.has_exact_ordinary_captures();
        let staged_from = state.drops.len();
        let mut values = Vec::with_capacity(args.len());
        for (arg, ty, owner) in plan.slots() {
            if ty.contains_simd128() || self.expr_type(arg.id)?.contains_simd128() {
                return Err("AOT cannot pass int32x4 through task slots".into());
            }
            let value = self.expr(builder, state, arg)?;
            let strong = match owner {
                Some(CaptureOwner::RetainArc) => Some(self.own(builder, 221, value, None)),
                Some(CaptureOwner::MoveArcResult) => Some(value),
                None if matches!(ty, Type::Arc(_)) => {
                    Some(self.own_result(builder, arg, value, 222)?)
                }
                None if drop_op(ty).is_some() => {
                    return Err("AOT does not support non-Arc handles in a worker".into());
                }
                Some(CaptureOwner::Scalar) | None => None,
            };
            if let Some(strong) = strong {
                if rollback {
                    // A later operand exit sees only claims acquired so far.
                    state.drops.push(Cleanup::Fixed(strong, 222));
                }
                values.push(strong);
                continue;
            }
            // The context allocator takes i64 slots; the trampoline
            // reconstructs the checked ABI type before calling the worker.
            let slot = match builder.func.dfg.value_type(value) {
                types::I64 => value,
                types::I8 => self.bool_widen(builder, value),
                types::F64 => builder.ins().bitcast(types::I64, MemFlagsData::new(), value),
                _ => return Err(format!("AOT task slot does not support {ty}")),
            };
            values.push(slot);
        }
        let zero = builder.ins().iconst(types::I64, 0);
        let mut ctx_args = vec![builder.ins().iconst(types::I64, values.len() as i64)];
        for i in 0..4 {
            ctx_args.push(*values.get(i).unwrap_or(&zero));
        }
        let ctx = self
            .call_runtime(builder, self.runtime.task_ctx_new, &ctx_args)
            .ok_or_else(|| "AOT task context allocation returned no value".to_string())?;
        let handoff = if rollback {
            let allocated = builder.create_block();
            let missing = builder.create_block();
            let done = builder.create_block();
            builder.append_block_param(done, types::I64);
            let present = builder.ins().icmp_imm_s(IntCC::NotEqual, ctx, 0);
            builder.ins().brif(present, allocated, &[], missing, &[]);
            builder.switch_to_block(missing);
            self.cleanup(builder, state, staged_from);
            // Preserve the original missing-handle sentinel, but never
            // enter the ordinary runtime with an unallocated argument block.
            builder.ins().jump(done, &[BlockArg::Value(zero)]);
            builder.switch_to_block(allocated);
            Some(done)
        } else {
            None
        };
        let thunk = self.task_thunk(key)?;
        let thunk_ref = self.module.declare_func_in_func(thunk, builder.func);
        let ptr = self.module.target_config().pointer_type();
        let entry = builder.ins().func_addr(ptr, thunk_ref);
        let token = token.unwrap_or(zero);
        let (id, spawn_args) = match plan.launch {
            TaskLaunch::Detached => (self.runtime.task_spawn_detached, vec![entry, ctx]),
            TaskLaunch::Ordinary(_) if rollback => (
                self.runtime.task_spawn_owned_ctx.ok_or("missing owned task context import")?,
                vec![entry, ctx],
            ),
            TaskLaunch::Ordinary(_) => (self.runtime.task_spawn, vec![entry, ctx, token]),
            TaskLaunch::CheckedLeaf => (self.runtime.task_spawn_checked_leaf, vec![entry, ctx]),
            TaskLaunch::Scoped => (self.runtime.task_spawn_scoped, vec![entry, ctx, token]),
            TaskLaunch::Fallible => (self.runtime.task_spawn_fallible, vec![entry, ctx, token]),
        };
        let task = self.call_runtime(builder, id, &spawn_args)
            .ok_or_else(|| "AOT task spawn returned no handle".to_string())?;
        if let Some(done) = handoff {
            let refused = builder.create_block();
            // The embedded FS runtime returns zero only before it transfers
            // a real worker. An accepted worker may already have run, so
            // this path cannot read/free the context or owned arguments.
            let accepted = builder.ins().icmp_imm_s(IntCC::NotEqual, task, 0);
            builder.ins().brif(accepted, done, &[BlockArg::Value(task)], refused, &[]);
            builder.switch_to_block(refused);
            self.cleanup(builder, state, staged_from);
            self.call_runtime(builder, self.runtime.rt_free_task_context, &[ctx]);
            builder.ins().jump(done, &[BlockArg::Value(zero)]);
            builder.switch_to_block(done);
            state.drops.truncate(staged_from);
            return Ok(builder.block_params(done)[0]);
        }
        Ok(task)
    }

    fn emit_cancel_check(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
    ) -> Result<(), String> {
        let Some(cancel_bb) = state.cancel_block else {
            return Ok(());
        };
        let flag = self
            .call_runtime(builder, self.runtime.cancel_check, &[])
            .ok_or_else(|| "AOT cancel check returned no value".to_string())?;
        self.emit_task_exit_edge(builder, state, cancel_bb, flag);
        Ok(())
    }

    // Case failure is separate from cancellation and checked worker failure.
    // On the failed edge only, release the owners actually initialized at
    // this program point. Never let an enclosing expression observe a failed
    // callee's typed placeholder, or evaluate another argument after it.
    fn emit_test_failure_check(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
    ) -> Result<(), String> {
        if !self.test_mode {
            return Ok(());
        }
        let exit = state.cancel_block.or(state.test_init_exit)
            .ok_or("missing native test exit")?;
        let flag = self.call_runtime(builder, self.runtime.test_failure_pending, &[])
            .ok_or("missing native test failure status")?;
        self.emit_task_exit_edge(builder, state, exit, flag);
        Ok(())
    }

    fn emit_task_failure_check(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
    ) -> Result<(), String> {
        if !state.fallible_task_frame {
            return Ok(());
        }
        let exit = state.cancel_block.expect("fallible task frame must have an exit block");
        let flag = self
            .call_runtime(builder, self.runtime.task_failure_pending, &[])
            .ok_or_else(|| "AOT task failure status returned no value".to_string())?;
        self.emit_task_exit_edge(builder, state, exit, flag);
        Ok(())
    }

    fn emit_task_exit_edge(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
        exit: Block,
        flag: Value,
    ) {
        let stop = builder.ins().icmp_imm_s(IntCC::NotEqual, flag, 0);
        let cont = builder.create_block();
        if state.drops.is_empty() {
            builder.ins().brif(stop, exit, &[], cont, &[]);
        } else {
            let release = builder.create_block();
            builder.ins().brif(stop, release, &[], cont, &[]);
            builder.switch_to_block(release);
            self.cleanup(builder, state, 0);
            builder.ins().jump(exit, &[]);
        }
        builder.switch_to_block(cont);
    }

    fn assignment_value(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        store: &Store,
    ) -> Result<Value, String> {
        match store.value_plan() {
            StoreValue::Set(rhs) => self.expr(builder, state, rhs),
            StoreValue::Compound { read, operator, rhs } => {
                let left = self.expr(builder, state, read)?;
                let right = self.expr(builder, state, rhs)?;
                let result = self.binary(
                    builder, state, left, &store.ty, operator, right, &self.expr_type(rhs.id)?, false,
                )?;
                if state.temps.remove(&right) {
                    self.free_rt(builder, right);
                }
                Ok(Self::normalize_number(builder, result, &store.ty))
            }
        }
    }

    fn compile_store(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        store: &Store,
    ) -> Result<(), String> {
        self.mark_escape_expr(state, &store.rhs);
        if let Place::Local(name) = store.destination() {
            if let Some(var) = state.lookup(name) {
                state.mark_escaped_variable(var);
            }
        }
        let program = self.program;
        if let Some(plan) = wang_core::ir::owned_transfer(program, &store.rhs, Some(store))? {
            return self.replace_owned_record(builder, state, store, plan);
        }
        if matches!(store.destination(), Place::Local(_))
            && drop_op(&store.ty).is_some()
            && state.local_strong.as_ref().is_some_and(|plan| plan.owns(store.target.id))
        {
            return self.replace_local_strong(builder, state, store);
        }
        let owned_store = drop_op(&store.ty);
        match store.destination() {
            Place::Local(name) => {
                let var = state
                    .lookup(name)
                    .ok_or_else(|| format!("AOT cannot assign unknown local `{name}`"))?;
                let target_ct = self.register_type(&store.ty)?.ok_or("AOT void local")?;
                if let Some(drop) = owned_store {
                    let raw = self.assignment_value(builder, state, store)?;
                    let value = self.own_result(builder, &store.rhs, raw, drop)?;
                    let previous = builder.use_var(var);
                    builder.def_var(var, value);
                    self.own(builder, drop, previous, None);
                    state.integer_literals.remove(&var.as_u32());
                    state.class_equality_bindings.remove(&var.as_u32());
                    state.mark_unique(builder, var, false);
                    return Ok(());
                }
                // Optimise a checked string append to the very same local,
                // not general numeric expression instructions or field writes.
                let append = if store.ty == Type::Str {
                    match store.value_plan() {
                        StoreValue::Set(rhs) => match &rhs.kind {
                            ExprKind::Binary { op: BinOp::Add, left, right }
                                if matches!(&left.kind, ExprKind::Ident(n) if n == name) =>
                            {
                                Some(right.as_ref())
                            }
                            _ => None,
                        },
                        StoreValue::Compound { operator: BinOp::Add, rhs, .. } => Some(rhs),
                        _ => None,
                    }
                } else {
                    None
                };
                let (value, fresh) = if let Some(operand) = append {
                    let lhs = builder.use_var(var);
                    let rhs = self.expr(builder, state, operand)?;
                    // Evaluating the RHS may publish an alias to the old buffer.
                    let flag = state.unique_strings.get(&var.as_u32()).copied();
                    let value = self.append_string(builder, lhs, rhs, flag)?;
                    if state.temps.remove(&rhs) {
                        self.free_rt(builder, rhs);
                    }
                    (value, true)
                } else {
                    let value = self.assignment_value(builder, state, store)?;
                    (value, state.temps.contains(&value))
                };
                let value = Self::normalize_number(builder, value, &store.ty);
                let value = self.coerce(builder, value, target_ct);
                builder.def_var(var, value);
                state.integer_literals.remove(&var.as_u32());
                state.class_equality_bindings.remove(&var.as_u32());
                state.mark_unique(builder, var, fresh);
            }
            Place::Global { module, name } => {
                let address = self.global_address(builder, &format!("m{module}::{name}"))?;
                let target_ct = self.register_type(&store.ty)?.ok_or("AOT void global")?;
                if let Some(drop) = drop_op(&store.ty) {
                    let previous = builder.ins().load(types::I64, MemFlagsData::trusted(), address, 0);
                    self.own(builder, drop, previous, None);
                    let raw = self.assignment_value(builder, state, store)?;
                    let value = self.own_result(builder, &store.rhs, raw, drop)?;
                    let value = self.coerce(builder, value, target_ct);
                    builder.ins().store(MemFlagsData::trusted(), value, address, 0);
                } else {
                    let value = self.assignment_value(builder, state, store)?;
                    let value = Self::normalize_number(builder, value, &store.ty);
                    let value = self.coerce(builder, value, target_ct);
                    builder.ins().store(MemFlagsData::trusted(), value, address, 0);
                }
            }
            Place::Field { base, name } => {
                let raw = self.assignment_value(builder, state, store)?;
                let value = match owned_store {
                    Some(drop) => self.own_result(builder, &store.rhs, raw, drop)?,
                    None => raw,
                };
                let object = self.expr(builder, state, base)?;
                let Type::Struct(key) = self.expr_type(base.id)? else {
                    return Err("AOT field write requires a class".into());
                };
                if self.is_value_key(&key) {
                    return Err(format!("AOT cannot assign to immutable value field `{key}.{name}`"));
                }
                let field = self.struct_field_index(&key, name)?;
                Self::check_class_slot(&store.ty, Some(builder.func.dfg.value_type(value)))?;
                let offset = builder.ins().iconst(types::I64, field as i64);
                if let Some(drop) = owned_store {
                    let previous = self.call_runtime(builder, self.runtime.obj_get, &[object, offset])
                        .ok_or("AOT obj_get returned no slot")?;
                    self.own(builder, drop, previous, None);
                }
                let slot = self.slot_from_value(builder, value, &store.ty);
                self.call_runtime(builder, self.runtime.obj_set, &[object, offset, slot]);
                self.emit_test_failure_check(builder, state)?;
            }
            Place::PackedRecord { declaration, layout, index } => {
                let value = self.assignment_value(builder, state, store)?;
                self.write_packed_local(builder, state, declaration, layout, index, value)?;
            }
            Place::Index { base, index } => {
                let value = self.assignment_value(builder, state, store)?;
                let base_value = self.expr(builder, state, base)?;
                let index_value = self.expr(builder, state, index)?;
                let base_ty = self.expr_type(base.id)?;
                if matches!(base_ty, Type::Bytes | Type::MemView) {
                    self.bytes_call(builder, state, 3, &[base_value, index_value, value])?;
                } else if let Type::Array(element) | Type::List(element) = &base_ty {
                    let slot = self.slot_from_value(builder, value, &store.ty);
                    self.emit_fail_loc(builder, state)?;
                    let previous =
                        self.call_runtime(builder, self.runtime.list_set, &[base_value, index_value, slot]);
                    if let Some(drop) = drop_op(element) {
                        let previous = previous
                            .ok_or_else(|| "AOT list_set returned no previous slot".to_string())?;
                        self.own(builder, drop, previous, None);
                    }
                } else {
                    return Err(format!("AOT index write on non-list/array `{base_ty}`"));
                }
                self.emit_test_failure_check(builder, state)?;
            }
        }
        Ok(())
    }

    /// Mark tracked locals that appear in an escaping value position.
    /// Map.Set copies string keys and Get/GetOr/Has/Remove borrow keys, so
    /// those positions do not escape the caller's local string.
    fn mark_escape_expr(&self, state: &mut FnState, expr: &Expr) {
        match &expr.kind {
            ExprKind::Ident(name) => {
                if let Some(variable) = state.lookup(name) {
                    state.mark_escaped_variable(variable);
                }
            }
            ExprKind::Call { callee, args } => {
                if let ExprKind::Field { base, name } = &callee.kind {
                    if let Ok(Type::Map(key_ty, _)) = self.expr_type(base.id) {
                        match name.as_str() {
                            "Set" => {
                                if let Some(key) = args.first() {
                                    if !matches!(key_ty.as_ref(), Type::Str) {
                                        self.mark_escape_expr(state, key);
                                    }
                                }
                                if let Some(value) = args.get(1) {
                                    self.mark_escape_expr(state, value);
                                }
                                return;
                            }
                            "Get" | "Has" | "Remove" => return,
                            "GetOr" => {
                                if let Some(fallback) = args.get(1) {
                                    self.mark_escape_expr(state, fallback);
                                }
                                return;
                            }
                            _ => {}
                        }
                    }
                }
                for arg in args {
                    self.mark_escape_expr(state, arg);
                }
            }
            ExprKind::Binary { left, right, .. } => {
                self.mark_escape_expr(state, left);
                self.mark_escape_expr(state, right);
            }
            ExprKind::Range { start, end } => {
                self.mark_escape_expr(state, start);
                self.mark_escape_expr(state, end);
            }
            ExprKind::Unary { expr, .. }
            | ExprKind::Await(expr)
            | ExprKind::Cast { expr, .. } => self.mark_escape_expr(state, expr),
            ExprKind::Match { subject, arms } => {
                self.mark_escape_expr(state, subject);
                for arm in arms {
                    if let Some(guard) = &arm.guard {
                        self.mark_escape_expr(state, guard);
                    }
                    self.mark_escape_expr(state, &arm.result);
                }
            }
            ExprKind::Array(items) => {
                for item in items {
                    self.mark_escape_expr(state, item);
                }
            }
            ExprKind::StructLit { fields, .. } => {
                for (_, value) in fields {
                    self.mark_escape_expr(state, value);
                }
            }
            ExprKind::Index { index, .. } => self.mark_escape_expr(state, index),
            ExprKind::Str(segments) => {
                for segment in segments {
                    if let StrSeg::Expr(inner) = segment {
                        self.mark_escape_expr(state, inner);
                    }
                }
            }
            ExprKind::Field { .. }
            | ExprKind::Int(_)
            | ExprKind::WideInt(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::BytesLit(_)
            | ExprKind::EnumVariant { .. } => {}
        }
    }

    fn fresh_container_kind(&self, init: &Expr, ty: &Type) -> Option<ContainerKind> {
        let Res::Builtin { name } = self.program.resolutions.get(init.id as usize)? else {
            return None;
        };
        match (ty, name.as_str()) {
            (Type::List(_), "List.New") => Some(ContainerKind::List),
            (Type::Map(_, _), "Map.New") => Some(ContainerKind::Map),
            _ => None,
        }
    }

    fn compile_stmt(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        stmt: &Statement,
    ) -> Result<(), String> {
        match stmt {
            Statement::Bind { name, init } => {
                if !matches!(state.typed_phase, typed_root::Phase::Outside) {
                    return self.typed_bind(builder, state, name, init);
                }
                if state.local_strong.as_ref().is_some_and(|plan| plan.owns(init.id)) {
                    return self.bind_local_strong(builder, state, name, init);
                }
                if self.bind_local_arena(builder, state, name, init)? {
                    return Ok(());
                }
                if let Some(module) = state.source_module {
                    if state.dense_i32 {
                        if let Some(plan) = wang_core::ir::dense_list_binding(self.program, module, init)? {
                            return self.bind_dense_list(builder, state, plan);
                        }
                    }
                    if let Some(plan) = wang_core::ir::packed_span_binding(self.program, module, init)? {
                        return self.bind_packed_span(builder, state, plan);
                    }
                    if let Some(plan) = wang_core::ir::packed_binding(self.program, module, init)? {
                        return self.bind_packed_list(builder, state, plan);
                    }
                }
                if let Some(plan) = wang_core::ir::packed_record_init(self.program, init)? {
                    return self.init_packed_local(builder, state, init.id, plan);
                }
                let program = self.program;
                if let Some(plan) = wang_core::ir::owned_transfer(program, init, None)? {
                    return self.bind_owned_record(builder, state, name, init, plan);
                }
                let ty = self.expr_type(init.id)?;
                let container_kind = self.fresh_container_kind(init, &ty);
                let fresh_string = matches!(ty, Type::Str)
                    && matches!(init.kind, ExprKind::Str(_));
                if container_kind.is_none() && !fresh_string {
                    self.mark_escape_expr(state, init);
                }
                let Some(ct) = self.register_type(&ty)? else {
                    return Err("AOT cannot bind a void value".to_string());
                };
                let value = self.expr(builder, state, init)?;
                let value = if let Some(op) = drop_op(&ty) {
                    let owned = self.own_result(builder, init, value, op)?;
                    state.drops.push(Cleanup::Fixed(owned, op));
                    owned
                } else { value };
                // Resolve an alias before installing the new lexical binding.
                let origin = state.integer_binding(self.program, init, &ty, value);
                let class_origin = if matches!(&ty, Type::Struct(_))
                    && is_win64_msvc(self.module.isa().triple())
                {
                    state.emitted_class_constructor(builder, init, value)
                } else {
                    None
                };
                let var = state.bind_typed(builder, name, ct, ty.clone());
                let stored = self.coerce(builder, value, ct);
                builder.def_var(var, stored);
                if let Some(kind) = container_kind {
                    state.tracked_containers.insert(var.as_u32(), kind);
                    state.drops.push(Cleanup::OwnedContainer { variable: var, kind });
                } else if fresh_string {
                    state.tracked_strings.insert(var.as_u32());
                    state.drops.push(Cleanup::OwnedString { variable: var });
                }
                if stored == value {
                    if let Some(constructor) = class_origin {
                        state.class_equality_bindings.insert(var.as_u32(), constructor);
                    }
                }
                if stored == value && builder.func.dfg.value_type(stored) == types::I64 {
                    if let Some(n) = origin {
                        state.integer_literals.insert(var.as_u32(), (stored, n));
                    }
                }
                if matches!(ty, Type::Str) {
                    state.unique_strings.insert(var.as_u32(), builder.declare_var(types::I8));
                    state.mark_unique(builder, var, state.temps.contains(&value));
                }
            }
            Statement::PropagateResult { success, operand, plan } => {
                self.mark_escape_expr(state, operand);
                use wang_core::ir::ResultSuccess;
                use wang_core::types::InlineVariant;

                let program = self.program;
                let raw = if let Some(checked) =
                    wang_core::ir::checked_result_temporary_call(program, operand)
                        .map_err(|_| "AOT Result.Try requires a checked temporary borrow")?
                {
                    let value = self.emit_direct_call(
                        builder, state, checked.call, checked.module, checked.name, &checked.owned,
                    )?;
                    self.emit_test_failure_check(builder, state)?;
                    value
                } else {
                    self.expr(builder, state, operand)?
                };
                let returned = &builder.func.signature.returns;
                if builder.func.dfg.value_type(raw) != inline_sum::register(plan.input()).ir()
                    || !matches!(returned.as_slice(), [ret] if ret.value_type == inline_sum::register(plan.output()).ir())
                {
                    return Err("AOT Result.Try requires the checked inline Result ABI".into());
                }
                let owned = plan.input().has_owned_payload();
                let ok = builder.create_block();
                let err = builder.create_block();
                let failed = if owned {
                    self.result_matches(builder, raw, InlineVariant::Err)?
                } else {
                    inline_sum::is_variant(builder, plan.input(), raw, InlineVariant::Err)
                };
                builder.ins().brif(failed, err, &[], ok, &[]);

                builder.switch_to_block(err);
                let (error, _) = if owned {
                    self.result_payload_typed(builder, plan.input(), raw, InlineVariant::Err)?
                } else {
                    inline_sum::payload(builder, plan.input(), raw, InlineVariant::Err)?
                };
                self.emit_propagated_return(builder, state, plan.output(), InlineVariant::Err, error)?;

                builder.switch_to_block(ok);
                let (payload, codec) = if owned {
                    self.result_payload_typed(builder, plan.input(), raw, InlineVariant::Ok)?
                } else {
                    inline_sum::payload(builder, plan.input(), raw, InlineVariant::Ok)?
                };
                let payload = if codec.is_owned() {
                    self.call_runtime(builder, self.runtime.result_clone_payload, &[payload])
                        .ok_or("AOT Result.Try payload clone failed")?
                } else { payload };
                let ty = codec.ty();
                match success {
                    ResultSuccess::Bind(name) => {
                        let register = self.register_type(&ty)?.ok_or("AOT Result.Try has no success register")?;
                        let var = state.bind_typed(builder, name, register, ty);
                        let stored = self.coerce(builder, payload, register);
                        builder.def_var(var, stored);
                    }
                    ResultSuccess::ReturnOk => {
                        self.emit_propagated_return(builder, state, plan.output(), InlineVariant::Ok, payload)?;
                    }
                }
            }
            Statement::Assign(store) => self.compile_store(builder, state, store)?,
            Statement::Evaluate(expr) => {
                self.mark_escape_expr(state, expr);
                let value = self.expr(builder, state, expr)?;
                self.release_scalar_text_input(builder, state, expr, value)?;
                let ty = self.expr_type(expr.id)?;
                if let Some(op) = drop_op(&ty) {
                    let fresh = match self.option_reference_cast_origin(expr, &ty)? {
                        Some(origin) => origin == wang_core::ir::OptionReferenceOrigin::Owned,
                        None => matches!(expr.kind, ExprKind::Call { .. } | ExprKind::Match { .. }),
                    };
                    if fresh {
                        self.own(builder, op, value, None);
                    }
                }
            }
            Statement::Branch { condition, if_true, if_false } => {
                self.mark_escape_expr(state, condition);
                let raw = self.expr(builder, state, condition)?;
                let condition = self.as_bool(builder, raw);
                let then_bb = builder.create_block();
                let else_bb = builder.create_block();
                let merge_bb = builder.create_block();
                builder.ins().brif(condition, then_bb, &[], else_bb, &[]);
                builder.switch_to_block(then_bb);
                state.push_scope();
                self.compile_block(builder, state, if_true)?;
                state.pop_scope();
                jump_if_open(builder, merge_bb);
                builder.switch_to_block(else_bb);
                if let Some(if_false) = if_false {
                    state.push_scope();
                    self.compile_block(builder, state, if_false)?;
                    state.pop_scope();
                }
                jump_if_open(builder, merge_bb);
                builder.switch_to_block(merge_bb);
            }
            Statement::While { id, condition, body } => {
                self.mark_escape_expr(state, condition);
                let header = builder.create_block();
                let body_bb = builder.create_block();
                let exit = builder.create_block();
                builder.ins().jump(header, &[]);
                builder.switch_to_block(header);
                let raw = self.expr(builder, state, condition)?;
                let condition = self.as_bool(builder, raw);
                builder.ins().brif(condition, body_bb, &[], exit, &[]);
                builder.switch_to_block(body_bb);
                self.emit_cancel_check(builder, state)?;
                state.loops.push((
                    *id,
                    LoopTargets {
                        cleanup_from: state.drops.len(),
                        break_block: exit,
                        continue_block: header,
                    },
                ));
                state.push_scope();
                self.compile_block(builder, state, body)?;
                state.pop_scope();
                state.loops.pop();
                jump_if_open(builder, header);
                builder.switch_to_block(exit);
            }
            Statement::Range { id, binding, bounds, body } => {
                self.mark_escape_expr(state, &bounds.start);
                self.mark_escape_expr(state, &bounds.end);
                let start = self.expr(builder, state, &bounds.start)?;
                let end = self.expr(builder, state, &bounds.end)?;
                // The limit dominates the entire loop. The induction variable
                // is not in the source namespace outside the loop body.
                let index_var = builder.declare_var(types::I64);
                builder.def_var(index_var, start);
                let header = builder.create_block();
                let body_bb = builder.create_block();
                let step_bb = builder.create_block();
                let exit = builder.create_block();
                builder.ins().jump(header, &[]);
                builder.switch_to_block(header);
                let current = builder.use_var(index_var);
                let comparison = match bounds.integer {
                    Integer::Signed(_) => IntCC::SignedLessThan,
                    Integer::Unsigned(_) => IntCC::UnsignedLessThan,
                };
                let condition = builder.ins().icmp(comparison, current, end);
                builder.ins().brif(condition, body_bb, &[], exit, &[]);
                builder.switch_to_block(body_bb);
                self.emit_cancel_check(builder, state)?;
                state.loops.push((
                    *id,
                    LoopTargets {
                        cleanup_from: state.drops.len(),
                        break_block: exit,
                        continue_block: step_bb,
                    },
                ));
                state.push_scope();
                state
                    .scopes
                    .last_mut()
                    .expect("range binding scope")
                    .insert(binding.clone(), (index_var, bounds.integer.ty()));
                state.push_scope();
                self.compile_block(builder, state, body)?;
                state.pop_scope();
                state.pop_scope();
                state.loops.pop();
                jump_if_open(builder, step_bb);
                builder.switch_to_block(step_bb);
                let current = builder.use_var(index_var);
                let next = builder.ins().iadd_imm_s(current, 1);
                builder.def_var(index_var, next);
                builder.ins().jump(header, &[]);
                builder.switch_to_block(exit);
            }
            Statement::Jump(jump) => {
                let (_, targets) = state
                    .loops
                    .iter()
                    .rev()
                    .find(|(id, _)| *id == jump.loop_id())
                    .ok_or_else(|| "AOT loop transfer has no active IR target".to_string())?;
                let target = match jump {
                    Jump::Break(_) => targets.break_block,
                    Jump::Continue(_) => targets.continue_block,
                };
                self.cleanup(builder, state, targets.cleanup_from);
                builder.ins().jump(target, &[]);
            }
            Statement::Return(value) => {
                if let Some(value) = value {
                    self.mark_escape_expr(state, value);
                }
                if !matches!(state.typed_phase, typed_root::Phase::Outside)
                    && (!matches!(state.typed_phase, typed_root::Phase::Consumed)
                        || !self.typed_plan.as_ref().is_some_and(|plan| plan.permits_return(value.as_ref())))
                {
                    return Err("E_TYPED_TASK_STATE: unproved native typed result return".into());
                }
                if let Some(value) = value {
                    let value_ty = self.expr_type(value.id)?;
                    let ret = builder.func.signature.returns.first().map(|p| p.value_type);
                    // The checker intentionally keeps the producer concrete
                    // on an `any` return. Do not infer support from that Bool
                    // node: the native enclosing return has an erased I64
                    // ABI, not a tagged Boolean carrier.
                    if value_ty == Type::Bool && ret == Some(types::I64) {
                        return Err(ANY_BOOL_ERROR.into());
                    }
                    if value_ty == Type::Float(wang_core::types::FloatTy::F64)
                        && ret == Some(types::I64)
                    {
                        return Err(ANY_FLOAT64_ERROR.into());
                    }
                    let raw = match self.program.const_eval_return(value.id) {
                        Some(folded) => Self::lower_const_scalar(builder, folded),
                        None => self.expr(builder, state, value)?,
                    };
                    simd::check_abi(builder, raw, ret)?;
                    let out = match value_ty {
                        Type::Bool => self.as_bool(builder, raw),
                        _ => raw,
                    };
                    let out = if let Some(op) = drop_op(&value_ty) {
                        if op == 233 || op == 234 { return Err("AOT does not support escaping arena handles".into()); }
                        self.own_result(builder, value, out, op)?
                    } else { out };
                    self.cleanup(builder, state, 0);
                    builder.ins().return_(&[out]);
                } else {
                    self.cleanup(builder, state, 0);
                    builder.ins().return_(&[]);
                }
            }
            Statement::Spawn(source) => {
                self.mark_escape_expr(state, source);
                let plan = self.call_plan(source)?;
                let (module, name) = plan.detached_target().map_err(|e| e.message().to_string())?;
                let key = format!("m{module}::{name}");
                self.emit_task_spawn(builder, state, &key, plan.arguments(), None, TaskLaunch::Detached)?;
            }
            Statement::Scope(block) => {
                state.push_scope();
                self.compile_block(builder, state, block)?;
                state.pop_scope();
            }
        }
        Ok(())
    }

    fn result_scalar_slot(
        &mut self,
        builder: &mut FunctionBuilder,
        codec: wang_core::types::SumPayload,
        value: Value,
    ) -> Result<Value, String> {
        use wang_core::types::{FloatTy, SumPayload};
        let ty = builder.func.dfg.value_type(value);
        let wide = match (codec, ty) {
            (SumPayload::Float(FloatTy::F32), types::F64) => {
                let single = builder.ins().fdemote(types::F32, value);
                let bits = builder.ins().bitcast(types::I32, MemFlagsData::new(), single);
                builder.ins().uextend(types::I64, bits)
            }
            (SumPayload::Float(FloatTy::F64), types::F64) => {
                builder.ins().bitcast(types::I64, MemFlagsData::new(), value)
            }
            (SumPayload::Bool, types::I8) => builder.ins().uextend(types::I64, value),
            (SumPayload::Bool | SumPayload::Signed(_) | SumPayload::Unsigned(_), types::I64) => value,
            (SumPayload::Bool | SumPayload::Signed(_) | SumPayload::Unsigned(_), types::I32) => {
                builder.ins().sextend(types::I64, value)
            }
            _ => return Err("AOT invalid owned-result payload register".into()),
        };
        Ok(wide)
    }

    fn result_pack(
        &mut self,
        builder: &mut FunctionBuilder,
        layout: wang_core::types::InlineSum,
        variant: wang_core::types::InlineVariant,
        payload: Option<Value>,
    ) -> Result<Value, String> {
        use wang_core::types::InlineVariant;
        let codec = layout.payload(variant);
        let slot = match (codec, payload) {
            (None, None) => builder.ins().iconst(types::I64, 0),
            (Some(codec), Some(value)) => {
                if codec.is_owned() {
                    self.call_runtime(builder, self.runtime.result_clone_payload, &[value])
                        .ok_or("AOT result clone returned no payload")?
                } else {
                    self.result_scalar_slot(builder, codec, value)?
                }
            }
            _ => return Err("AOT invalid owned-result payload".into()),
        };
        let tag = builder.ins().iconst(types::I64, i64::from(variant == InlineVariant::Err));
        self.call_runtime(builder, self.runtime.result_new, &[tag, slot])
            .ok_or_else(|| "AOT result_new returned no handle".into())
    }

    fn result_matches(
        &mut self,
        builder: &mut FunctionBuilder,
        value: Value,
        variant: wang_core::types::InlineVariant,
    ) -> Result<Value, String> {
        use wang_core::types::InlineVariant;
        let tag = self.call_runtime(builder, self.runtime.result_tag, &[value])
            .ok_or("AOT result_tag returned no tag")?;
        let expected = i64::from(variant == InlineVariant::Err);
        Ok(builder.ins().icmp_imm_s(IntCC::Equal, tag, expected))
    }

    fn result_payload_typed(
        &mut self,
        builder: &mut FunctionBuilder,
        layout: wang_core::types::InlineSum,
        value: Value,
        variant: wang_core::types::InlineVariant,
    ) -> Result<(Value, wang_core::types::SumPayload), String> {
        use wang_core::types::{FloatTy, SumPayload};
        let codec = layout.payload(variant).ok_or("AOT owned Result variant has no payload")?;
        let raw = self.call_runtime(builder, self.runtime.result_payload, &[value])
            .ok_or("AOT result_payload returned no payload")?;
        if codec.is_owned() {
            return Ok((raw, codec));
        }
        let typed = match codec {
            SumPayload::Bool => {
                let bit = builder.ins().band_imm_u(raw, 1);
                builder.ins().ireduce(types::I8, bit)
            }
            SumPayload::Float(FloatTy::F32) => {
                let bits = builder.ins().ireduce(types::I32, raw);
                let single = builder.ins().bitcast(types::F32, MemFlagsData::new(), bits);
                builder.ins().fpromote(types::F64, single)
            }
            SumPayload::Float(FloatTy::F64) => builder.ins().bitcast(types::F64, MemFlagsData::new(), raw),
            _ => Self::normalize_number(builder, raw, &codec.ty()),
        };
        Ok((typed, codec))
    }

    fn emit_propagated_return(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
        layout: wang_core::types::InlineSum,
        variant: wang_core::types::InlineVariant,
        payload: Value,
    ) -> Result<(), String> {
        let returned = if layout.has_owned_payload() {
            self.result_pack(builder, layout, variant, Some(payload))?
        } else {
            inline_sum::pack(builder, layout, variant, Some(payload))?
        };
        self.cleanup(builder, state, 0);
        builder.ins().return_(&[returned]);
        Ok(())
    }

    // The internal call carrier is f64. Round at the checked expression
    // boundary, not just when the final result is packed into a value struct.
    fn wrap_integer(builder: &mut FunctionBuilder, value: Value, integer: Option<Integer>) -> Value {
        let Some(integer) = integer else { return value };
        let narrow = match integer.bits() {
            8 => types::I8,
            16 => types::I16,
            32 => types::I32,
            _ => return value,
        };
        let bits = builder.ins().ireduce(narrow, value);
        match integer {
            Integer::Signed(_) => builder.ins().sextend(types::I64, bits),
            Integer::Unsigned(_) => builder.ins().uextend(types::I64, bits),
        }
    }

    fn normalize_number(builder: &mut FunctionBuilder, value: Value, ty: &Type) -> Value {
        let value = Self::wrap_integer(builder, value, Integer::of(ty));
        Self::round_scalar(builder, value, matches!(ty, Type::Float(wang_core::types::FloatTy::F32)))
    }

    fn lower_const_scalar(builder: &mut FunctionBuilder, scalar: wang_core::ir::ConstantScalar) -> Value {
        use wang_core::ir::ConstantScalar;
        match scalar {
            ConstantScalar::Bool(value) => builder.ins().iconst(types::I8, i64::from(value)),
            ConstantScalar::Integer { bits, .. } => builder.ins().iconst(types::I64, bits),
        }
    }

    fn round_scalar(builder: &mut FunctionBuilder, value: Value, single: bool) -> Value {
        if single && builder.func.dfg.value_type(value) == types::F64 {
            let rounded = builder.ins().fdemote(types::F32, value);
            builder.ins().fpromote(types::F64, rounded)
        } else {
            value
        }
    }

    fn expr(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        expr: &Expr,
    ) -> Result<Value, String> {
        let ty = self.expr_type(expr.id)?;
        simd::check_type(&ty)?;
        let vector = match &ty {
            Type::Float32x4 => Some(types::F32X4),
            Type::Int32x4 => Some(types::I32X4),
            _ if self.is_value_type(&ty) || inline_sum::uses_split_carrier(&ty) => Some(types::I32X4),
            _ => None,
        };
        let single = matches!(ty, Type::Float(wang_core::types::FloatTy::F32));
        let wrap_typed_i32 = state.typed_i32_leaf
            && ty == Type::Int(wang_core::types::IntTy::I32)
            && matches!(&expr.kind,
                ExprKind::Unary { op: UnOp::Neg, .. } |
                ExprKind::Binary { op: BinOp::Add | BinOp::Sub | BinOp::Mul, .. });
        let previous_span = state.current_span.replace(expr.span);
        let value = self.lower_expr(builder, state, expr, ty)?;
        state.current_span = previous_span;
        // This frame is the exact worker already admitted by the shared
        // expression proof. Mirror VM Int32 arithmetic before forwarding the
        // value to a parent operation or returning through the I64 carrier.
        // Ordinary codegen and typed main/capture retain their own policy.
        let value = if wrap_typed_i32 {
            if builder.func.dfg.value_type(value) != types::I64 {
                return Err("E_TYPED_TASK_STATE: invalid Int32 worker arithmetic carrier".into());
            }
            let low = builder.ins().ireduce(types::I32, value);
            builder.ins().sextend(types::I64, low)
        } else { value };
        if matches!(expr.kind, ExprKind::Call { .. } | ExprKind::Index { .. }) {
            self.emit_test_failure_check(builder, state)?;
        }
        // Coercion to any or an erased generic can change the checked type
        // without changing the produced register. Never pass it to an i64 slot.
        simd::check_abi(builder, value, vector)?;
        Ok(Self::round_scalar(builder, value, single))
    }

    fn lower_expr(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        expr: &Expr,
        ty: Type,
    ) -> Result<Value, String> {
        match &expr.kind {
            ExprKind::Int(value) => Ok(match ty {
                Type::Float(width) => {
                    let literal = wang_core::ir::integer_literal_as_float(*value, width);
                    builder.ins().f64const(literal)
                }
                _ => builder.ins().iconst(types::I64, *value),
            }),
            ExprKind::EnumVariant { value, .. } => {
                Ok(builder.ins().iconst(types::I64, *value))
            }
            ExprKind::Float(literal) => {
                let value = match ty {
                    Type::Float(wang_core::types::FloatTy::F32) => literal.widened_binary32(),
                    _ => literal.binary64(),
                };
                Ok(builder.ins().f64const(value))
            }
            ExprKind::Bool(value) => Ok(builder.ins().iconst(types::I8, i64::from(*value))),
            ExprKind::Str(parts) => {
                let plan = TextPlan::lower(expr).expect("checked text expression");
                let value = self.string_value(builder, state, plan)?;
                if parts.iter().all(|part| matches!(part, StrSeg::Text(_))) {
                    state.literal_strings.insert(value);
                }
                state.temps.insert(value);
                Ok(value)
            }
            ExprKind::Ident(name) => {
                if matches!(&ty, Type::Struct(k) if self.program.value_layout(k).is_some_and(|l| !l.is_pod())) {
                    return Err("unproved owning record read".into());
                }
                if let Some(var) = state.lookup(name) {
                    // A read may escape through a copy, object, collection or
                    // call. The special append LHS bypasses this read.
                    if state.is_local_arena_alias(var) {
                        return Err(local_arena::ESCAPING_ALIAS.into());
                    }
                    state.mark_unique(builder, var, false);
                    return Ok(builder.use_var(var));
                }
                match self.program.resolutions.get(expr.id as usize) {
                    Some(Res::Global { module, name }) => {
                        let key = format!("m{module}::{name}");
                        let address = self.global_address(builder, &key)?;
                        let ct = cl_type(&ty)?.ok_or("void global")?;
                        Ok(builder.ins().load(ct.ir(), MemFlagsData::trusted(), address, 0))
                    }
                    // Named function references are compile-time provenance:
                    // direct calls and query callbacks resolve by name, so an
                    // immutable alias binding carries a non-dereferenced handle.
                    Some(Res::FnRef { .. }) => Ok(builder.ins().iconst(types::I64, 0)),
                    _ => Err(format!("AOT cannot resolve variable `{}`", name)),
                }
            }
            ExprKind::WideInt(_) | ExprKind::Unary { .. } | ExprKind::Binary { .. }
            | ExprKind::Cast { .. } | ExprKind::Await(_) => {
                let Some(Res::Compute { op }) = self.program.resolutions.get(expr.id as usize) else {
                    return Err("AOT missing checked operation".into());
                };
                let op = *op;
                let value = match op.bind(expr)? {
                    Inputs::Constant(bits) => builder.ins().iconst(types::I64, bits),
                    Inputs::AwaitSync(inner) => self.expr(builder, state, inner)?,
                    Inputs::AwaitTaskJoin(join) => {
                        if let Some((_, result)) = state.ready_await.filter(|(id, _)| *id == expr.id) {
                            // A resumed Bool is still a cancellation delivery boundary.
                            self.emit_cancel_check(builder, state)?;
                            result
                        } else {
                            let task = self.expr(builder, state, join.task)?;
                            self.task_method(builder, state, "Join", task, &[])?
                        }
                    }
                    Inputs::StopOn(stop, left, right) => self.logical(builder, state, left, right, stop)?,
                    Inputs::Unary(operator, inner) => {
                        let value = self.expr(builder, state, inner)?;
                        match operator {
                            UnOp::Neg if matches!(ty, Type::Float(_) | Type::LitFloat(_)) => {
                                let value = if builder.func.dfg.value_type(value) == types::I64 {
                                    builder.ins().fcvt_from_sint(types::F64, value)
                                } else { value };
                                builder.ins().fneg(value)
                            }
                            UnOp::Neg => builder.ins().ineg(value),
                            UnOp::Not => builder.ins().icmp_imm(IntCC::Equal, value, 0),
                        }
                    }
                    Inputs::Binary(bin, left, right) => {
                        if matches!(bin, BinOp::Eq | BinOp::Ne) {
                            if let Some(value) = self.checked_class_equality(builder, state, expr)? {
                                return Ok(value);
                            }
                        }
                        let lhs = self.expr(builder, state, left)?;
                        let lhs_ty = self.expr_type(left.id)?;
                        let rhs_ty = self.expr_type(right.id)?;
                        let text_pair = lhs_ty == Type::Str && rhs_ty == Type::Str;
                        let comparison = matches!(bin, BinOp::Eq | BinOp::Ne | BinOp::Lt
                            | BinOp::Le | BinOp::Gt | BinOp::Ge);
                        let protected = text_pair && (bin == BinOp::Add || comparison)
                            && self.take_materialized_text(state, left, lhs);
                        let rhs = self.eval_after_text(builder, state, right, protected.then_some(lhs))?;
                        if protected {
                            // The unwind receipt was consumed by codegen;
                            // restore the ordinary success path's ownership.
                            state.temps.insert(lhs);
                        }
                        let result = self.binary(builder, state, lhs, &lhs_ty, bin, rhs, &rhs_ty, false)?;
                        if matches!(lhs_ty, Type::Str) && bin == BinOp::Add {
                            // Concatenation copies both inputs. Never free borrowed operands.
                            for operand in [lhs, rhs] {
                                if state.temps.remove(&operand) {
                                    self.free_rt(builder, operand);
                                }
                            }
                            state.temps.insert(result);
                        } else if text_pair && comparison {
                            self.release_scalar_text_input(builder, state, left, lhs)?;
                            self.release_scalar_text_input(builder, state, right, rhs)?;
                        }
                        result
                    }
                    Inputs::Float32Arithmetic(op, left, right) => {
                        use wang_core::ir::Float32Arithmetic;
                        let lhs = self.expr(builder, state, left)?;
                        let rhs = self.expr(builder, state, right)?;
                        if [lhs, rhs].into_iter().any(|v| builder.func.dfg.value_type(v) != types::F64) {
                            return Err("AOT invalid checked binary32 operands".into());
                        }
                        let a = builder.ins().fdemote(types::F32, lhs);
                        let b = builder.ins().fdemote(types::F32, rhs);
                        let rounded = match op {
                            Float32Arithmetic::Add => builder.ins().fadd(a, b),
                            Float32Arithmetic::Sub => builder.ins().fsub(a, b),
                            Float32Arithmetic::Mul => builder.ins().fmul(a, b),
                            Float32Arithmetic::Div => builder.ins().fdiv(a, b),
                        };
                        builder.ins().fpromote(types::F64, rounded)
                    }
                    Inputs::BooleanToInteger(inner) => {
                        let raw = self.expr(builder, state, inner)?;
                        if !matches!(builder.func.dfg.value_type(raw), types::I8 | types::I64) {
                            return Err("AOT expected a boolean for the checked integer cast".into());
                        }
                        // Runtime predicates can already return I64, but an
                        // integer cast always has the same canonical 0/1 bits.
                        let flag = builder.ins().icmp_imm_s(IntCC::NotEqual, raw, 0);
                        let zero = builder.ins().iconst(types::I64, wang_core::ir::boolean_integer_bits(false));
                        let one = builder.ins().iconst(types::I64, wang_core::ir::boolean_integer_bits(true));
                        builder.ins().select(flag, one, zero)
                    }
                    Inputs::IntegerToBoolean(source, inner) => {
                        if ty != Type::Bool {
                            return Err(ANY_BOOL_ERROR.into());
                        }
                        let raw = self.expr(builder, state, inner)?;
                        if self.expr_type(inner.id)? != source.ty()
                            || builder.func.dfg.value_type(raw) != types::I64
                        {
                            return Err("AOT invalid checked integer-to-bool operand".into());
                        }
                        let bits = Self::wrap_integer(builder, raw, Some(source));
                        builder.ins().icmp_imm_s(IntCC::NotEqual, bits, 0)
                    }
                    Inputs::ToFloat32(cast, inner) => {
                        use wang_core::ir::Float32Cast;
                        let value = self.expr(builder, state, inner)?;
                        let carrier = builder.func.dfg.value_type(value);
                        let rounded = match (cast, carrier) {
                            (Float32Cast::Signed, types::I64) => {
                                builder.ins().fcvt_from_sint(types::F32, value)
                            }
                            (Float32Cast::Unsigned, types::I64) => {
                                builder.ins().fcvt_from_uint(types::F32, value)
                            }
                            (Float32Cast::Floating, types::F64) => {
                                builder.ins().fdemote(types::F32, value)
                            }
                            _ => return Err("AOT invalid checked binary32 cast operand".into()),
                        };
                        builder.ins().fpromote(types::F64, rounded)
                    }
                    Inputs::Cast(inner) => {
                        let from = self.expr_type(inner.id)?;
                        let target = op.result_type(ty.clone());
                        if op.is_float64_cast() && (ty != target || matches!(from, Type::Any)) {
                            // Native erased words cannot perform the VM's
                            // Float64 assertion or carry a dynamically tagged result.
                            return Err(ANY_FLOAT64_ERROR.into());
                        }
                        let value = self.expr(builder, state, inner)?;
                        self.cast(builder, state, expr, value, &from, &target)?
                    }
                };
                Ok(Self::wrap_integer(builder, value, op.integer))
            }
            ExprKind::Call { .. } => {
                // Keep task delivery, global initialization and module-pruning
                // decisions in their original lowering paths.
                if state.cancel_block.is_some()
                    && !state.fallible_task_frame
                    && self.pruned_modules.is_empty()
                {
                    if let Ok(folded) = wang_core::ir::constant_call(self.program, None, expr) {
                        return Ok(Self::lower_const_scalar(builder, folded));
                    }
                }
                self.call(builder, state, expr)
            }
            ExprKind::Match { .. } => {
                let plan = MatchPlan::checked(expr, &self.program.resolutions).expect("checked match expression");
                self.match_value(builder, state, plan, &ty)
            }
            ExprKind::Range { .. } => Err("AOT ranges are only supported in `for`".to_string()),
            ExprKind::Field { .. } => {
                let plan = FieldPlan::lower(self.program, expr)
                    .map_err(|error| format!("AOT {error}"))?;
                match plan {
                    FieldPlan::EnumConstant { module, value } => {
                        if let Some(name) = self.pruned_modules.get(&module) {
                            return Err(format!("AOT: module `{name}` is pruned from the product; enum constant cannot be compiled"));
                        }
                        Ok(builder.ins().iconst(types::I64, value))
                    }
                    FieldPlan::Global { module, name } => {
                        let address = self.global_address(builder, &format!("m{module}::{name}"))?;
                        let ct = cl_type(&ty)?.ok_or("void global")?;
                        Ok(builder.ins().load(ct.ir(), MemFlagsData::trusted(), address, 0))
                    }
                    FieldPlan::Instance(member) => {
                        if let Some(plan) = wang_core::ir::owned_projection(self.program, expr.id, member)? {
                            return self.read_owned_record(builder, state, member.receiver, plan);
                        }
                        self.field_access(builder, state, member)
                    }
                }
            }
            ExprKind::Index { .. } => {
                if let Some(plan) = wang_core::ir::packed_record_read(self.program, expr)? {
                    return self.read_packed_local(builder, state, plan);
                }
                if let Some(fixed) = DynamicFixedFieldIndex::lower(self.program, expr)? {
                    return self.read_dynamic_fixed_field(builder, state, fixed);
                }
                if let Some(fixed) = FixedFieldIndex::lower(self.program, expr)? {
                    let packed = self.expr(builder, state, fixed.receiver)?;
                    return self.value_part(builder, packed, fixed.slot);
                }
                let plan = IndexPlan::lower(expr, &self.program.types)
                    .ok_or("AOT missing checked indexing plan")?;
                self.index_access(builder, state, plan)
            }
            ExprKind::Array(_) => {
                let plan = SequenceLiteralPlan::lower(expr, &ty)
                    .ok_or("AOT missing checked sequence literal plan")?;
                self.array_literal(builder, state, plan)
            }
            ExprKind::StructLit { .. } => {
                let program = self.program;
                let plan = ConstructorPlan::lower(program, expr)?;
                let value = self.struct_lit(builder, state, plan)?;
                if is_win64_msvc(self.module.isa().triple())
                    && ClassEqualityPlan::certifies_constructor(program, expr)
                {
                    state.class_equality_origins.insert(value, expr.id);
                }
                Ok(value)
            }
            ExprKind::BytesLit(bytes) => self.make_string(builder, bytes),
        }
    }

    fn struct_field_index(&self, key: &str, name: &str) -> Result<usize, String> {
        let def = self
            .program
            .structs
            .get(key)
            .ok_or_else(|| format!("AOT cannot find struct `{}`", key))?;
        def.fields
            .iter()
            .position(|(n, _, _)| n == name)
            .ok_or_else(|| format!("AOT struct `{}` has no field `{}`", def.name, name))
    }

    fn check_class_slot(ty: &Type, register: Option<ClType>) -> Result<(), String> {
        if let Some(layout) = ty.direct_inline_sum() {
            if !layout.is_explicit_class_field() || register.is_some_and(|actual| actual != types::I64) {
                return Err(format!("AOT class storage has no one-word slot for {ty}"));
            }
        }
        Ok(())
    }

    fn slot_from_value(
        &mut self,
        builder: &mut FunctionBuilder,
        value: Value,
        ty: &Type,
    ) -> Value {
        match ty {
            Type::Float(_) | Type::LitFloat(_) => {
                // A literal may be typed float by the checker while codegen still
                // produced an integer constant (e.g. `3` inside `[1, 2.5, 3]`).
                let actual = builder.func.dfg.value_type(value);
                let value = if actual == types::I64 || actual == types::I32 {
                    builder.ins().fcvt_from_sint(types::F64, value)
                } else {
                    value
                };
                self.call_runtime(builder, self.runtime.f64_bits, &[value])
                    .unwrap_or_else(|| builder.ins().iconst(types::I64, 0))
            }
            _ => value,
        }
    }

    fn value_from_slot(
        &mut self,
        builder: &mut FunctionBuilder,
        slot: Value,
        ty: &Type,
    ) -> Value {
        match ty {
            Type::Float(_) | Type::LitFloat(_) => self
                .call_runtime(builder, self.runtime.bits_f64, &[slot])
                .unwrap_or_else(|| builder.ins().f64const(0.0)),
            Type::Bool => builder.ins().ireduce(types::I8, slot),
            _ => slot,
        }
    }

    fn struct_lit(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        plan: ConstructorPlan<'_>,
    ) -> Result<Value, String> {
        // The definition remains in the shared checked graph after a native
        // cut. Its presence is not permission to materialize that nominal
        // identity (even through a constructor with no method call).
        if let Some(name) = self.pruned_modules.get(&plan.definition.module) {
            return Err(format!(
                "AOT: module `{name}` is pruned from the product; constructor `{}` cannot be compiled",
                plan.definition.key
            ));
        }
        if plan.definition.is_value {
            if self.program.value_layout(&plan.definition.key).is_some_and(|l| !l.is_pod()) {
                return Err("unproved owning record construction".into());
            }
            return self.value_literal(builder, state, plan);
        }
        let count = builder.ins().iconst(types::I64, plan.definition.fields.len() as i64);
        let obj = self
            .call_runtime(builder, self.runtime.obj_new, &[count])
            .ok_or_else(|| "AOT obj_new returned no handle".to_string())?;
        // Stamp the concrete type so interface dispatch can recognise it.
        let type_id = builder.ins().iconst(types::I64, type_id_of(&plan.definition.key) as i64);
        let obj = self
            .call_runtime(builder, self.runtime.obj_set_type, &[obj, type_id])
            .unwrap_or(obj);
        for field in plan.initializers() {
            let field = field?;
            let value = self.expr(builder, state, field.expression)?;
            let ty = self.expr_type(field.expression.id)?;
            Self::check_class_slot(field.ty, Some(builder.func.dfg.value_type(value)))?;
            if field.ty.direct_inline_sum().is_some() && &ty != field.ty {
                return Err("AOT explicit class field initializer has a different Option layout".into());
            }
            let slot = self.slot_from_value(builder, value, &ty);
            let index = builder.ins().iconst(types::I64, field.index as i64);
            self.call_runtime(builder, self.runtime.obj_set, &[obj, index, slot]);
        }
        state.class_origins.insert(obj, plan.definition.key.clone());
        Ok(obj)
    }

    fn default_struct(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        plan: wang_core::reflection::DefaultConstructor<'_>,
    ) -> Result<Value, String> {
        use wang_core::reflection::FieldDefault::*;
        let def = plan.definition();
        let count = builder.ins().iconst(types::I64, def.fields.len() as i64);
        let obj = self
            .call_runtime(builder, self.runtime.obj_new, &[count])
            .ok_or("AOT obj_new returned no handle")?;
        let type_id = builder.ins().iconst(types::I64, type_id_of(&def.key) as i64);
        let obj = self
            .call_runtime(builder, self.runtime.obj_set_type, &[obj, type_id])
            .unwrap_or(obj);
        for (idx, (name, ty, default)) in plan.fields().enumerate() {
            let zero = match default {
                JsonNull => self.json_default_root(builder, "Reflect.New JSON field default")?,
                EmptyString => {
                    let empty = self.make_string(builder, b"")?;
                    self.slot_from_value(builder, empty, ty)
                }
                Array | List | Map | Set | Queue => {
                    let new = match default {
                        Array | List => self.runtime.list_new,
                        Map => self.runtime.map_new,
                        Set => self.runtime.set_new,
                        Queue => self.runtime.queue_new,
                        _ => unreachable!(),
                    };
                    self.call_runtime(builder, new, &[])
                        .ok_or_else(|| format!("AOT did not construct default for `{}.{name}`", def.name))?
                }
                FloatZero => {
                    let zero = builder.ins().f64const(0.0);
                    self.slot_from_value(builder, zero, ty)
                }
                Bool | SignedZero | UnsignedZero | NullPtr | DynamicNil => {
                    builder.ins().iconst(types::I64, 0)
                }
            };
            let idx_v = builder.ins().iconst(types::I64, idx as i64);
            self.call_runtime(builder, self.runtime.obj_set, &[obj, idx_v, zero]);
        }
        state.class_origins.insert(obj, def.key.clone());
        Ok(obj)
    }

    fn field_access(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        member: CheckedMember<'_, '_>,
    ) -> Result<Value, String> {
        let obj = self.expr(builder, state, member.receiver)?;
        if member.definition.is_value {
            return self.value_field(builder, obj, member);
        }
        let field = member.slot().ok_or_else(|| {
            format!("AOT struct `{}` has no field `{}`", member.definition.name, member.name)
        })?;
        Self::check_class_slot(field.ty, None)?;
        let idx = builder.ins().iconst(types::I64, field.index as i64);
        let slot = self
            .call_runtime(builder, self.runtime.obj_get, &[obj, idx])
            .ok_or_else(|| "AOT obj_get returned no slot".to_string())?;
        Ok(self.value_from_slot(builder, slot, field.ty))
    }

    // See bytes_runtime.inc. Buffers and views use the binary-safe (data,len)
    // layout; string conversions copy to prevent aliasing mutable storage.
    fn bytes_call(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
        op: i64,
        values: &[Value],
    ) -> Result<Value, String> {
        let zero = builder.ins().iconst(types::I64, 0);
        let mut args = [zero; 5];
        args[0] = builder.ins().iconst(types::I64, op);
        if values.len() > 4 { return Err("too many byte operands".into()); }
        for (slot, &value) in args[1..].iter_mut().zip(values) {
            *slot = self.coerce_sig_arg(builder, value, types::I64);
        }
        // Routing socket windows through bytes_op would retain the socket
        // runtime even in a program that only indexes a byte array.
        let entry = if matches!(op, 10 | 11) {
            let name = if self.module.isa().triple().operating_system == OperatingSystem::Windows {
                "wang_win_recv_into"
            } else {
                "wang_posix_recv_into"
            };
            self.hosted_import(name, &[types::I64; 5], &[types::I64])?
        } else {
            self.runtime.bytes_op
        };
        self.emit_fail_loc(builder, state)?;
        self.call_runtime(builder, entry, &args)
            .ok_or_else(|| "invalid byte operation".into())
    }

    fn index_access(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        plan: IndexPlan<'_, '_>,
    ) -> Result<Value, String> {
        let base = self.expr(builder, state, plan.base)?;
        let index = self.expr(builder, state, plan.index)?;
        if state.fallible_task_frame {
            let check = builder.create_block();
            let failure = builder.create_block();
            let load = builder.create_block();
            // The plan already fixes the storage kind. Leave nil handling
            // to the original runtime getter, not the length probe.
            let has_storage = builder.ins().icmp_imm_s(IntCC::NotEqual, base, 0);
            builder.ins().brif(has_storage, check, &[], load, &[]);
            builder.switch_to_block(check);
            let length = match plan.storage {
                IndexStorage::Sequence { .. } => self
                    .call_runtime(builder, self.runtime.list_len, &[base])
                    .ok_or("AOT list_len returned no length")?,
                IndexStorage::Bytes | IndexStorage::View => self.bytes_call(builder, state, 1, &[base])?,
            };
            // Negative signed indices also fail an unsigned comparison against
            // the extent of a valid concrete storage/window.
            let outside = builder.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, index, length);
            builder.ins().brif(outside, failure, &[], load, &[]);
            builder.switch_to_block(failure);
            let bounds_message = plan.storage.kind().task_bounds_message();
            // Task panics keep the plain VM-compatible message; top-level
            // diagnostics are emitted by the checked getter below.
            self.emit_checked_task_failure(builder, state, bounds_message)?;
            // A given helper may also execute outside an opt-in worker;
            // keep its usual error/placeholder in the original getter.
            builder.ins().jump(load, &[]);
            builder.switch_to_block(load);
        }
        match plan.storage {
            IndexStorage::Bytes | IndexStorage::View => self.bytes_call(builder, state, 2, &[base, index]),
            IndexStorage::Sequence { element } => {
                self.emit_fail_loc(builder, state)?;
                let slot = self.call_runtime(builder, self.runtime.list_get, &[base, index])
                    .ok_or("AOT list_get returned no slot")?;
                Ok(self.value_from_slot(builder, slot, element))
            }
        }
    }

    fn array_literal(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        plan: SequenceLiteralPlan<'_, '_>,
    ) -> Result<Value, String> {
        let h = self
            .call_runtime(builder, self.runtime.list_new, &[])
            .ok_or_else(|| "AOT list_new returned no handle".to_string())?;
        // A mixed literal like `[1, 2.5, 3]` has a float element type while
        // individual items are integer literals; the interpreter stores them as
        // floats, so widen before boxing.
        let mut element_ty = plan.element.cloned();
        let any_float = plan.items.iter().any(|item| {
            matches!(
                self.expr_type(item.id),
                Ok(Type::Float(_)) | Ok(Type::LitFloat(_))
            )
        });
        if any_float
            && !matches!(
                element_ty,
                Some(Type::Float(_)) | Some(Type::LitFloat(_))
            )
        {
            element_ty = Some(Type::Float(wang_core::types::FloatTy::F64));
        }
        for item in plan.items {
            let mut v = self.expr(builder, state, item)?;
            simd::check_abi(builder, v, None)?;
            let ty = self.expr_type(item.id)?;
            let target = element_ty.clone().unwrap_or_else(|| ty.clone());
            if matches!(target, Type::Float(_) | Type::LitFloat(_))
                && matches!(ty, Type::Int(_) | Type::UInt(_) | Type::LitInt(_))
            {
                v = builder.ins().fcvt_from_sint(types::F64, v);
            }
            let slot = self.slot_from_value(builder, v, &target);
            self.call_runtime(builder, self.runtime.list_push, &[h, slot]);
        }
        Ok(h)
    }

    fn call_plan<'b>(&self, source: &'b Expr) -> Result<Call<'b>, String>
    where
        'a: 'b,
    {
        self.program
            .resolutions
            .get(source.id as usize)
            .and_then(|resolution| Call::lower(source, resolution))
            .ok_or_else(|| "AOT cannot resolve this call target".to_string())
    }

    fn emit_call_operand(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        operand: &Expr,
        expected: ClType,
    ) -> Result<Value, String> {
        let value = self.expr(builder, state, operand)?;
        self.adapt_typed_operand(builder, operand, value, expected)
    }

    fn adapt_typed_operand(
        &mut self,
        builder: &mut FunctionBuilder,
        operand: &Expr,
        value: Value,
        expected: ClType,
    ) -> Result<Value, String> {
        simd::check_abi(builder, value, Some(expected))?;
        if expected == types::F64 && builder.func.dfg.value_type(value) == types::I64 {
            // Numeric conversion is distinct from unpacking an erased i64 ABI slot.
            return Ok(match self.expr_type(operand.id)? {
                Type::UInt(_) => builder.ins().fcvt_from_uint(types::F64, value),
                Type::Int(_) | Type::LitInt(_) => builder.ins().fcvt_from_sint(types::F64, value),
                _ => self.coerce_sig_arg(builder, value, expected),
            });
        }
        Ok(self.coerce_sig_arg(builder, value, expected))
    }

    /// The ordinary checker has already rechecked this method instance in
    /// our original project. Verify semantic types before relying on common
    /// CLIF carriers (e.g. I64 can carry both a class and an integer).
    fn checked_ordered_scalar_method(
        &self,
        site: &Expr,
        key: &str,
        receiver: &Expr,
        args: &[Expr],
        sig: &Signature,
    ) -> Result<bool, String> {
        const INCONSISTENT: &str = "AOT inconsistent checked scalar method transport";
        let Some(instance) = self.program.functions.get(key) else { return Ok(false) };
        let Some(origin) = &instance.generic_instance else { return Ok(false) };
        if !wang_core::checker::is_scalar_instance_name(&instance.name) {
            return Ok(false); // Inferred readonly generic-class getter.
        }
        let template = self.program.functions.get(&origin.template).ok_or(INCONSISTENT)?;
        if !template.annotations.is_empty() {
            return Ok(false); // Established annotated specialization route.
        }
        let Some(Res::UserMethod { key: actual, owner }) =
            self.program.resolutions.get(site.id as usize)
        else { return Err(INCONSISTENT.into()); };
        let nominal = self.program.structs.get(owner).ok_or(INCONSISTENT)?;
        let scalar = |ty: &Type| matches!(ty,
            Type::Bool | Type::Int(_) | Type::UInt(_) | Type::Float(_) | Type::Str);
        let template_owned = template.key.rsplit_once("::").is_some_and(|(owner_key, short)| {
            owner_key == owner && template.name.rsplit('.').next() == Some(short)
        });
        if actual != key || nominal.key != *owner || nominal.is_value
            || !nominal.type_params.is_empty() || !nominal.implements.is_empty()
            || self.expr_type(receiver.id)? != Type::Struct(owner.clone())
            || instance.key != key || instance.key.rsplit_once("::") != Some((owner.as_str(), instance.name.as_str()))
            || template.key != origin.template || !template_owned
            || template.module != instance.module || !template.is_specialization_template()
            || instance.is_pub || instance.is_async || instance.is_extern || instance.body.is_none()
            || !instance.type_params.is_empty() || !instance.annotations.is_empty()
            || !instance.take_params.is_empty() || !instance.mutable_params.is_empty()
            || !(1..=2).contains(&origin.concrete_types.len())
            || origin.concrete_types.len() != template.type_params.len()
            || !origin.concrete_types.iter().all(scalar)
            || instance.params.len() != args.len() || template.params.len() != args.len()
        {
            return Err(INCONSISTENT.into());
        }
        let matches_slot = |written: &Type, concrete: &Type| {
            scalar(concrete) && match written {
                Type::GenericSlot { declaration, ordinal } => declaration == &template.key
                    && origin.concrete_types.get(usize::from(*ordinal)) == Some(concrete),
                Type::TypeParam => {
                    template.type_params.iter().any(|name| name.as_str() == "T")
                        && concrete == &origin.concrete_types[0]
                }
                _ => false,
            }
        };
        // The destination context may erase the expression type. The exact
        // result ABI comes from the originating template and concrete callee.
        if !matches_slot(&template.ret, &instance.ret)
            || *sig != signature_for(instance, self)?
        {
            return Err(INCONSISTENT.into());
        }
        for (((written_name, written), (bound_name, concrete)), arg) in
            template.params.iter().zip(&instance.params).zip(args)
        {
            if written_name != bound_name || !matches_slot(written, concrete)
                || self.expr_type(arg.id)? != *concrete
            {
                return Err(INCONSISTENT.into());
            }
        }
        Ok(true)
    }

    fn emit_direct_call(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        plan: Call<'_>,
        module: usize,
        name: &str,
        owned_temporaries: &[usize],
    ) -> Result<Value, String> {
        let arity = plan.arguments().len()
            + usize::from(matches!(plan.target, CallTarget::Extension { .. }));
        let key = format!("m{module}::{name}");
        let (func_id, sig) = self.funcs.get(&key).cloned()
            .ok_or_else(|| format!("AOT function `{key}` was not compiled"))?;
        if sig.params.len() != arity {
            return Err(format!("AOT call arity mismatch for `{key}`"));
        }
        let cleanup_from = state.drops.len();
        let mut values = Vec::with_capacity(arity);
        for (i, (operand, param)) in plan.operands().zip(&sig.params).enumerate() {
            let mut value = self.emit_call_operand(builder, state, operand, param.value_type)?;
            if self.expr_type(operand.id)?.owns_rc_handle() {
                // As in the VM argument vector, the caller keeps this retained
                // optional owner alive before evaluating later operands and until return.
                value = self.own_result(builder, operand, value, 222)?;
                state.drops.push(Cleanup::Fixed(value, 222));
            }
            if plan.takes_argument(i) {
                if let ExprKind::Ident(name) = &operand.kind {
                    let variable = state.lookup(name)
                        .ok_or_else(|| format!("invalid checked take local {name}"))?;
                    // Only checked class handles reach take slots.
                    let moved = builder.ins().iconst(types::I64, 0);
                    builder.def_var(variable, moved);
                    state.class_equality_bindings.remove(&variable.as_u32());
                }
            }
            if owned_temporaries.binary_search(&i).is_ok() {
                // The checked observer cannot retain this integer Rc/Arc.
                // Stage its actual value before evaluating the next operand.
                state.drops.push(Cleanup::Fixed(value, 222));
            }
            values.push(value);
        }
        let callee = self.module.declare_func_in_func(func_id, builder.func);
        let call = builder.ins().call(callee, &values);
        let result = builder.inst_results(call).first().copied();
        self.cleanup(builder, state, cleanup_from);
        state.drops.truncate(cleanup_from);
        // The callee may report its own failure before returning a placeholder.
        self.emit_task_failure_check(builder, state)?;
        if state.fallible_task_frame {
            self.emit_cancel_check(builder, state)?;
        }
        Ok(result.unwrap_or_else(|| builder.ins().iconst(types::I64, 0)))
    }

    fn call(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        call_expr: &Expr,
    ) -> Result<Value, String> {
        if let Some(module) = state.source_module {
            if state.dense_i32 {
                if let Some(plan) = wang_core::ir::dense_list_call(self.program, module, call_expr)? {
                    return self.dense_list_call(builder, state, plan);
                }
            }
            if let Some(plan) = wang_core::ir::packed_span_call(self.program, module, call_expr)? {
                return self.packed_span_call(builder, state, plan);
            }
            if let Some(plan) = wang_core::ir::packed_call(self.program, module, call_expr)? {
                return self.packed_list_call(builder, state, plan);
            }
        }
        let plan = self.call_plan(call_expr)?;
        let args = plan.arguments();
        match plan.target {
            CallTarget::OptionCombinator { name, input, output, .. } => {
                use wang_core::types::InlineVariant;
                let [receiver, callback] = args else {
                    return Err("AOT Option combinator expects two operands".into());
                };
                let key = self.fn_key_of(callback)
                    .ok_or_else(|| format!("AOT `{name}` requires a named function callback"))?;
                let (callee_id, sig) = self.funcs.get(&key).cloned()
                    .ok_or_else(|| format!("AOT callback `{key}` was not compiled"))?;
                let zero_args = name == "Option.OrElse";
                let expected_params = if zero_args { 0 } else { 1 };
                if sig.params.len() != expected_params || sig.returns.len() != 1 {
                    return Err(format!(
                        "AOT callback `{key}` must take {expected_params} and return one value"
                    ));
                }
                let callee = self.module.declare_func_in_func(callee_id, builder.func);
                let rty = self.expr_type(receiver.id)?;
                let raw = self.expr(builder, state, receiver)?;
                let release_raw = state.temps.contains(&raw);
                let is_some = inline_sum::is_variant(builder, input, raw, InlineVariant::Some);
                let some_block = builder.create_block();
                let none_block = builder.create_block();
                let done = builder.create_block();
                let out_ty = self.register_type(&Type::InlineSum(output))?
                    .ok_or("AOT Option combinator output has no register")?;
                builder.append_block_param(done, out_ty.ir());
                builder.ins().brif(is_some, some_block, &[], none_block, &[]);

                builder.switch_to_block(some_block);
                if name == "Option.Filter" {
                    let (payload, _) =
                        inline_sum::payload(builder, input, raw, InlineVariant::Some)?;
                    let arg = self.coerce_sig_arg(builder, payload, sig.params[0].value_type);
                    let call = builder.ins().call(callee, &[arg]);
                    let keep = self.as_bool(builder, builder.inst_results(call)[0]);
                    let keep_block = builder.create_block();
                    builder.ins().brif(keep, keep_block, &[], none_block, &[]);
                    builder.switch_to_block(keep_block);
                    let kept = inline_sum::pack(
                        builder,
                        output,
                        InlineVariant::Some,
                        Some(payload),
                    )?;
                    let kept = self.coerce_sig_arg(builder, kept, out_ty.ir());
                    builder.ins().jump(done, &[BlockArg::Value(kept)]);
                    builder.switch_to_block(none_block);
                    let dropped = inline_sum::pack(builder, output, InlineVariant::None, None)?;
                    let dropped = self.coerce_sig_arg(builder, dropped, out_ty.ir());
                    builder.ins().jump(done, &[BlockArg::Value(dropped)]);
                } else {
                    let some_result = match name {
                        "Option.Map" => {
                            let (payload, _) =
                                inline_sum::payload(builder, input, raw, InlineVariant::Some)?;
                            let arg = self.coerce_sig_arg(builder, payload, sig.params[0].value_type);
                            let call = builder.ins().call(callee, &[arg]);
                            let mapped = builder.inst_results(call)[0];
                            inline_sum::pack(builder, output, InlineVariant::Some, Some(mapped))?
                        }
                        "Option.AndThen" => {
                            let (payload, _) =
                                inline_sum::payload(builder, input, raw, InlineVariant::Some)?;
                            let arg = self.coerce_sig_arg(builder, payload, sig.params[0].value_type);
                            let call = builder.ins().call(callee, &[arg]);
                            let mapped = builder.inst_results(call)[0];
                            self.coerce_sig_arg(builder, mapped, out_ty.ir())
                        }
                        "Option.OrElse" => self.coerce_sig_arg(builder, raw, out_ty.ir()),
                        _ => return Err("AOT unknown Option combinator".into()),
                    };
                    builder.ins().jump(done, &[BlockArg::Value(some_result)]);

                    builder.switch_to_block(none_block);
                    let none_result = match name {
                        "Option.Map" | "Option.AndThen" => {
                            inline_sum::pack(builder, output, InlineVariant::None, None)?
                        }
                        "Option.OrElse" => {
                            let call = builder.ins().call(callee, &[]);
                            let mapped = builder.inst_results(call)[0];
                            self.coerce_sig_arg(builder, mapped, out_ty.ir())
                        }
                        _ => return Err("AOT unknown Option combinator".into()),
                    };
                    builder.ins().jump(done, &[BlockArg::Value(none_result)]);
                }
                builder.switch_to_block(done);
                let result = builder.block_params(done)[0];
                if release_raw {
                    self.own(builder, drop_op(&rty).unwrap_or(0), raw, None);
                }
                Ok(result)
            }
            CallTarget::ResultCombinator { name, input, output, .. } => {
                use wang_core::types::{InlineSum, InlineVariant};
                let [receiver, callback] = args else {
                    return Err("AOT Result combinator expects two operands".into());
                };
                if input.has_owned_payload() || output.has_owned_payload() {
                    return Err("AOT Result combinator requires scalar Result payloads".into());
                }
                let key = self.fn_key_of(callback)
                    .ok_or_else(|| format!("AOT `{name}` requires a named function callback"))?;
                let (callee_id, sig) = self.funcs.get(&key).cloned()
                    .ok_or_else(|| format!("AOT callback `{key}` was not compiled"))?;
                if sig.params.len() != 1 || sig.returns.len() != 1 {
                    return Err(format!("AOT callback `{key}` must take and return one value"));
                }
                let callee = self.module.declare_func_in_func(callee_id, builder.func);
                let rty = self.expr_type(receiver.id)?;
                let raw = self.expr(builder, state, receiver)?;
                let release_raw = state.temps.contains(&raw);
                let want = match name {
                    "Result.Map" | "Result.AndThen" => InlineVariant::Ok,
                    _ => InlineVariant::Err,
                };
                let matched = inline_sum::is_variant(builder, input, raw, want);
                let call_block = builder.create_block();
                let pass_block = builder.create_block();
                let done = builder.create_block();
                builder.append_block_param(done, types::I64);
                builder.ins().brif(matched, call_block, &[], pass_block, &[]);
                builder.switch_to_block(call_block);
                let (payload, _codec) = inline_sum::payload(builder, input, raw, want)?;
                let arg = self.coerce_sig_arg(builder, payload, sig.params[0].value_type);
                let call = builder.ins().call(callee, &[arg]);
                let mapped_raw = builder.inst_results(call)[0];
                let mapped = self.coerce_sig_arg(builder, mapped_raw, types::I64);
                let called = match name {
                    "Result.Map" => inline_sum::pack(builder, output, InlineVariant::Ok, Some(mapped))?,
                    "Result.MapErr" => inline_sum::pack(builder, output, InlineVariant::Err, Some(mapped))?,
                    "Result.AndThen" | "Result.OrElse" => mapped,
                    _ => return Err("AOT unknown Result combinator".into()),
                };
                builder.ins().jump(done, &[BlockArg::Value(called)]);
                builder.switch_to_block(pass_block);
                let variant = match name {
                    "Result.Map" => InlineVariant::Err,
                    "Result.MapErr" => InlineVariant::Ok,
                    "Result.AndThen" => InlineVariant::Err,
                    _ => InlineVariant::Ok,
                };
                let (payload, _codec) = inline_sum::payload(builder, input, raw, variant)?;
                let passed = inline_sum::pack(builder, output, variant, Some(payload))?;
                builder.ins().jump(done, &[BlockArg::Value(passed)]);
                builder.switch_to_block(done);
                let result = builder.block_params(done)[0];
                if release_raw {
                    self.own(builder, drop_op(&rty).unwrap_or(0), raw, None);
                }
                Ok(result)
            }
            CallTarget::Function { module, name, .. }
            | CallTarget::Extension { module, name, .. } => {
                if let Some(proof) = wang_core::ir::checked_direct_temporary_call(self.program, call_expr) {
                    return self.emit_direct_call(
                        builder, state, proof.call, proof.module, proof.name, &proof.owned,
                    );
                }
                self.emit_direct_call(builder, state, plan, module, name, &[])
            }
            CallTarget::ReadWindow { module, reader }
            | CallTarget::WriteWindow { module, writer: reader } => {
                use cranelift_codegen::ir::{StackSlotData, StackSlotKind};
                let write = matches!(plan.target, CallTarget::WriteWindow { .. });
                let key = format!("m{module}::{reader}");
                if write && !self.program.functions.get(&key).is_some_and(|f| f.is_window_writer()) {
                    return Err("AOT invalid checked window writer".into());
                }
                let builtin = if write { "Bytes.WithWriteWindow" } else { "Bytes.WithReadWindow" };
                self.require_builtin_module("Bytes", builtin)?;
                let operands = plan.operands().map(|e| self.expr(builder, state, e)).collect::<Result<Vec<_>, _>>()?;
                let [owner, start, end] = operands.as_slice() else {
                    return Err("AOT invalid checked byte window operands".into());
                };
                // TWangStr ABI: data, len, cap, owner_len, owner. The C
                // build asserts the descriptor size; no bytes are copied.
                let storage = builder.create_sized_stack_slot(
                    StackSlotData::new(StackSlotKind::ExplicitSlot, 40, 3),
                );
                let address = builder.ins().stack_addr(self.module.target_config().pointer_type(), storage, 0);
                let view = self.bytes_call(builder, state, 12, &[*owner, *start, *end, address])?;
                self.emit_task_failure_check(builder, state)?;
                self.emit_test_failure_check(builder, state)?;
                let (reader, _) = self.funcs.get(&key).ok_or_else(|| format!("AOT missing checked window target {key}"))?;
                let callee = self.module.declare_func_in_func(*reader, builder.func);
                let call = builder.ins().call(callee, &[view]);
                let result = builder.inst_results(call)[0];
                self.emit_task_failure_check(builder, state)?;
                Ok(result)
            }
            CallTarget::PayloadCase(case) => {
                self.require_payload_module(case)?;
                let tag = builder.ins().iconst(types::I64, case.tag_word() as i64);
                match (case.lane().ty(), plan.arguments()) {
                    (None, []) => Ok(tag),
                    (Some(ty), [arg]) => {
                        if self.expr_type(arg.id)? != ty {
                            return Err("invalid checked named enum payload type".into());
                        }
                        let value = self.expr(builder, state, arg)?;
                        let wide = match (ty == Type::Bool, builder.func.dfg.value_type(value)) {
                            (true, types::I8) => builder.ins().uextend(types::I64, value),
                            (true, types::I64) => {
                                // An already checked Bool may be returned by the runtime in a word.
                                // Normalize before applying the case mask; do not use its low bit
                                // as a predicate or extend the set of admitted payload types.
                                let flag = builder.ins().icmp_imm_s(IntCC::NotEqual, value, 0);
                                builder.ins().uextend(types::I64, flag)
                            }
                            (false, types::I64) => value,
                            _ => return Err("invalid checked named enum payload register".into()),
                        };
                        let lane = builder.ins().band_imm_u(wide, case.lane().mask() as i64);
                        Ok(builder.ins().bor(tag, lane))
                    }
                    _ => Err("invalid checked named enum constructor".into()),
                }
            }
            CallTarget::InlineSum { variant, layout } => {
                let payload = match args {
                    [] => None,
                    [arg] => Some(self.expr(builder, state, arg)?),
                    _ => return Err("AOT invalid checked inline-sum constructor".into()),
                };
                if layout.has_owned_payload() {
                    self.result_pack(builder, layout, variant, payload)
                } else {
                    inline_sum::pack(builder, layout, variant, payload)
                }
            }
            CallTarget::Fma32 => self.emit_fma32(builder, state, args),
            CallTarget::IntegerShift(op) => {
                use wang_core::ir::{IntegerShift, IntegerShiftOp};
                self.require_builtin_module(IntegerShift::MODULE, op.name())?;
                let integer = op.integer();
                let operand = plan.operands().next().ok_or("AOT missing checked shift operand")?;
                if self.expr_type(operand.id)? != integer.ty() || u32::from(op.count()) >= integer.bits() {
                    return Err("AOT invalid checked integer shift".into());
                }
                let value = self.expr(builder, state, operand)?;
                if builder.func.dfg.value_type(value) != types::I64 {
                    return Err("AOT invalid checked shift register".into());
                }
                let value = Self::wrap_integer(builder, value, Some(integer));
                let count = builder.ins().iconst(types::I64, i64::from(op.count()));
                let shifted = match op.operation() {
                    IntegerShiftOp::Left => builder.ins().ishl(value, count),
                    IntegerShiftOp::ArithmeticRight => builder.ins().sshr(value, count),
                    IntegerShiftOp::LogicalRight => builder.ins().ushr(value, count),
                };
                Ok(Self::wrap_integer(builder, shifted, Some(integer)))
            }
            CallTarget::Simd(op) => self.simd_call(builder, state, op, args),
            CallTarget::Builtin("Net.TcpSendWindow") => {
                self.require_builtin_module("Net", "Net.TcpSendWindow")?;
                self.require_builtin_module("Bytes", "Net.TcpSendWindow")?;
                if !state.source_module.is_some_and(|module|
                    self.program.is_checked_tcp_send_window(module, call_expr))
                {
                    return Err("AOT missing checked TCP send window site".into());
                }
                let target = self.module.isa().triple();
                if target.operating_system != OperatingSystem::Windows
                    || target.architecture != target_lexicon::Architecture::X86_64
                {
                    return Err("AOT Net.TcpSendWindow currently supports Windows x64 only".into());
                }
                let values = self.eval_args(builder, state, args)?;
                let [socket, owner, start, end] = values.as_slice() else {
                    return Err("AOT invalid checked TCP send window operands".into());
                };
                use cranelift_codegen::ir::{StackSlotData, StackSlotKind};
                // The existing op12 ABI checks both signed bounds before
                // mutating its single aligned stack descriptor or deriving a
                // data pointer. It never publishes that descriptor.
                let slot = builder.create_sized_stack_slot(
                    StackSlotData::new(StackSlotKind::ExplicitSlot, 40, 3),
                );
                let address = builder.ins().stack_addr(self.module.target_config().pointer_type(), slot, 0);
                let view = self.bytes_call(builder, state, 12, &[*owner, *start, *end, address])?;
                self.emit_task_failure_check(builder, state)?;
                self.emit_test_failure_check(builder, state)?;

                let send = builder.create_block();
                let done = builder.create_block();
                builder.append_block_param(done, types::I64);
                let zero = builder.ins().iconst(types::I64, 0);
                let valid = builder.ins().icmp_imm(IntCC::NotEqual, view, 0);
                // A failure handler that returns must never send, even though
                // the ordinary PE failure path has already terminated.
                builder.ins().brif(valid, send, &[], done, &[BlockArg::Value(zero)]);
                builder.switch_to_block(send);
                builder.seal_block(send);
                let code = sys_op("Net.TcpSendBytes").filter(|&(_, arity)| arity == 2)
                    .ok_or("missing existing TCP send opcode")?.0;
                let opcode = builder.ins().iconst(types::I64, code);
                let dispatch = self.hosted_import("wang_win_net", &[types::I64; 4], &[types::I64])?;
                let sent = self.call_runtime(builder, dispatch, &[opcode, *socket, view, zero])
                    .ok_or("AOT TCP send returned no value")?;
                self.emit_task_failure_check(builder, state)?;
                self.emit_test_failure_check(builder, state)?;
                builder.ins().jump(done, &[BlockArg::Value(sent)]);
                builder.switch_to_block(done);
                builder.seal_block(done);
                Ok(builder.block_params(done)[0])
            }
            CallTarget::Builtin("Bytes.TryGrow") => {
                self.require_builtin_module("Bytes", "Bytes.TryGrow")?;
                if !state.source_module.is_some_and(|module|
                    self.program.is_checked_byte_grow(module, call_expr))
                {
                    return Err("AOT missing checked byte growth site".into());
                }
                let values = self.eval_args(builder, state, args)?;
                let ok = self.bytes_call(builder, state, 14, &values)?;
                Ok(builder.ins().ireduce(types::I8, ok))
            }
            CallTarget::Builtin("Bytes.IsValidUtf8") => {
                self.require_builtin_module("Bytes", "Bytes.IsValidUtf8")?;
                let [owner] = args else {
                    return Err("AOT invalid UTF-8 validation operands".into());
                };
                if self.expr_type(owner.id)? != Type::Bytes || self.expr_type(call_expr.id)? != Type::Bool {
                    return Err("AOT missing checked UTF-8 validation types".into());
                }
                let owner = self.expr(builder, state, owner)?;
                let valid = self.bytes_call(builder, state, 15, &[owner])?;
                Ok(builder.ins().ireduce(types::I8, valid))
            }
            CallTarget::Builtin("Bytes.SnapshotUtf8Window") => {
                self.require_builtin_module("Bytes", "Bytes.SnapshotUtf8Window")?;
                let [owner, start, end] = args else {
                    return Err("AOT invalid checked UTF-8 snapshot operands".into());
                };
                let signed = Type::Int(wang_core::types::IntTy::I64);
                if self.expr_type(owner.id)? != Type::Bytes
                    || self.expr_type(start.id)? != signed
                    || self.expr_type(end.id)? != signed
                {
                    return Err("AOT missing checked UTF-8 snapshot operand types".into());
                }
                let owner = self.expr(builder, state, owner)?;
                let start = self.expr(builder, state, start)?;
                let end = self.expr(builder, state, end)?;

                use cranelift_codegen::ir::{StackSlotData, StackSlotKind};
                // op12 sets a private, aligned (data, len, cap, owner_len,
                // owner) stack descriptor only on success. No source operation or
                // callback runs with that descriptor live. op6 validates its
                // exact range before producing the separately owned string.
                let slot = builder.create_sized_stack_slot(
                    StackSlotData::new(StackSlotKind::ExplicitSlot, 40, 3),
                );
                let address = builder.ins().stack_addr(self.module.target_config().pointer_type(), slot, 0);
                let window = self.bytes_call(builder, state, 12, &[owner, start, end, address])?;
                self.emit_task_failure_check(builder, state)?;
                self.emit_test_failure_check(builder, state)?;

                let snapshot = builder.create_block();
                let done = builder.create_block();
                builder.append_block_param(done, types::I64);
                let zero = builder.ins().iconst(types::I64, 0);
                let valid = builder.ins().icmp_imm(IntCC::NotEqual, window, 0);
                // Even if the failure hook returns, op6 must not consume an
                // invalid descriptor. The placeholder follows the active error.
                builder.ins().brif(valid, snapshot, &[], done, &[BlockArg::Value(zero)]);
                builder.switch_to_block(snapshot);
                builder.seal_block(snapshot);
                let text = self.bytes_call(builder, state, 6, &[window])?;
                self.emit_task_failure_check(builder, state)?;
                self.emit_test_failure_check(builder, state)?;
                builder.ins().jump(done, &[BlockArg::Value(text)]);
                builder.switch_to_block(done);
                builder.seal_block(done);
                Ok(builder.block_params(done)[0])
            }
            CallTarget::Builtin("Bytes.TryGetOption") => {
                self.require_builtin_module("Bytes", "Bytes.TryGetOption")?;
                let layout = self.expr_type(call_expr.id)?.direct_inline_sum()
                    .ok_or("AOT missing checked optional byte layout")?;
                let values = self.eval_args(builder, state, args)?;
                let [buffer, index] = values.as_slice() else {
                    return Err("AOT invalid checked optional byte operands".into());
                };
                let some = builder.ins().iconst(
                    types::I64, layout.tag(wang_core::types::InlineVariant::Some) as i64,
                );
                self.bytes_call(builder, state, 13, &[*buffer, *index, some])
            }
            CallTarget::Builtin("Task.LaunchScoped") if self.hosted_win64_leaf && args.len() == 1
                && self.program.checked_task_leaf(call_expr.id).is_some_and(|(_, link)| link == CheckedTaskLeafLink::Linked) =>
            {
                Err("checked scoped task leaves require the default Windows x64 MSVC self-linker".into())
            }
            CallTarget::Builtin(name @ ("Task.Launch" | "Task.LaunchScoped")) if self.program.checked_task_leaf(call_expr.id)
                .is_some_and(|(key, _)| self.checked_leaf_workers.contains(key)) =>
            {
                let Some((target, captured)) = args.split_first() else {
                    return Err("invalid checked task leaf".into());
                };
                let key = self.fn_key_of(target).ok_or("missing checked task leaf worker")?;
                let Some((worker, link)) = self.program.checked_task_leaf_call(call_expr.id, name, args) else {
                    return Err("missing checked task leaf".into());
                };
                if worker != key {
                    return Err("checked task leaf worker mismatch".into());
                }
                if !captured.is_empty() {
                    self.require_builtin_module("Task", name)?;
                }
                let launch = match link {
                    CheckedTaskLeafLink::Unlinked => TaskLaunch::CheckedLeaf,
                    CheckedTaskLeafLink::Linked => TaskLaunch::Fallible,
                };
                self.emit_task_spawn(builder, state, &key, captured, None, launch)
            }
            CallTarget::Builtin(name) => {
                let result = self.builtin_call(builder, state, call_expr, name, args, plan.assertion()?)?;
                if self.expr_type(call_expr.id)? == Type::Json {
                    self.json_root(builder, result)
                } else {
                    Ok(result)
                }
            }
            CallTarget::BuiltinMethod { name, receiver: base } => {
                self.reject_vector_args(name, args)?;
                let recv_ty = self.expr_type(base.id)?;
                if self.self_link_win64 && name == "ToF64" && recv_ty == Type::Str && args.is_empty() {
                    if let Some(bits) = float_literal::checked_finite_bits(base) {
                        return Ok(builder.ins().f64const(bits));
                    }
                }
                if matches!(&recv_ty, Type::Channel(_))
                    && (self.self_link_win64 || name == "TryReceiveOption")
                {
                    let checked = wang_core::ir::ChannelTransferCall::checked(
                        plan, &self.program.types, self.program.types.get(call_expr.id as usize),
                    )?;
                    if let Some(transfer) = checked {
                        if transfer.op == wang_core::ir::ChannelTransferOp::TryReceiveOption {
                            let bridge = self.runtime.channel_try_receive_i64.ok_or(
                                "Channel.TryReceiveOption requires default self-linked Windows x64 MSVC with --no-plugins",
                            )?;
                            return self.lower_channel_receive_option(builder, state, transfer, bridge);
                        }
                        if self.self_link_win64 && transfer.is_native_word() {
                            return self.lower_channel_transfer(builder, state, transfer);
                        }
                    }
                }
                if let Some(read) = wang_core::ir::CheckedQueueRead::checked(
                    plan, &self.program.types, self.program.types.get(call_expr.id as usize),
                )? {
                    let Type::Queue(element) = recv_ty else {
                        return Err("invalid checked Queue read receiver".into());
                    };
                    let receiver = self.expr(builder, state, read.receiver)?;
                    return self.checked_queue_read(builder, state, receiver, read.op, &element);
                }
                if let Some(access) = wang_core::ir::CheckedMapAccess::checked(
                    plan, &self.program.types, self.program.types.get(call_expr.id as usize),
                )? {
                    if !access.native_key_is_proven() {
                        return Err(wang_core::ir::NATIVE_MAP_ACCESS_ERROR.into());
                    }
                    let (key_ty, value_ty) = match recv_ty {
                        Type::Map(key, value) | Type::ReadOnlyMap(key, value) => (key, value),
                        _ => return Err("invalid checked Map access receiver".into()),
                    };
                    let receiver = self.expr(builder, state, access.receiver)?;
                    let key = self.expr(builder, state, access.key)?;
                    let key_temporary = self.take_materialized_text(state, access.key, key);
                    return self.checked_map_access(
                        builder, state, receiver, key, &key_ty, &value_ty, access.op, key_temporary,
                    );
                }
                let receiver = if recv_ty == Type::Arena && matches!(name, "Alloc" | "Len" | "End") {
                    if let Some(alias) = self.local_arena_variable(state, base)
                        .filter(|&variable| state.is_local_arena_alias(variable))
                    {
                        builder.use_var(alias)
                    } else {
                        self.expr(builder, state, base)?
                    }
                } else {
                    self.expr(builder, state, base)?
                };
                match recv_ty {
                    ref ty if drop_op(ty).is_some() => {
                        let op = match (ty, name) {
                            (Type::Rc(_) | Type::Arc(_), "Clone") => 221,
                            (Type::Rc(_) | Type::Arc(_), "Downgrade") => 223,
                            (Type::Weak(_), "Upgrade") => 225,
                            (_, "StrongCount") => 226,
                            (Type::Rc(_) | Type::Arc(_), "Get") => 227,
                            (Type::Arena, "Alloc") => 229,
                            (Type::Arena, "Len") => 230,
                            (Type::Arena, "End") => 231,
                            (Type::ArenaRef(_), "Get") => 232,
                            _ => return Err(format!("AOT does not support ownership method {name}")),
                        };
                        let payload = if let Some(arg) = args.first() {
                            Some(self.ownership_payload(builder, state, arg)?)
                        } else { None };
                        let result = self.own(builder, op, receiver, payload);
                        if matches!(base.kind, ExprKind::Call { .. } | ExprKind::Match { .. }) {
                            self.own(builder, drop_op(&recv_ty).unwrap(), receiver, None);
                        }
                        Ok(result)
                    }
                    Type::Json => {
                        let result = self.json_method(builder, state, name, receiver, args)?;
                        if name == "Get" { self.json_root(builder, result) } else { Ok(result) }
                    }
                    Type::Channel(_) => self.channel_method(builder, state, name, receiver, args),
                    Type::Task => self.task_method(builder, state, name, receiver, args),
                    Type::Cancellation => self.token_method(builder, state, name, receiver, args),
                    Type::List(_) | Type::Array(_) | Type::ReadOnlyList(_) => {
                        self.list_method(builder, state, name, receiver, &recv_ty, args)
                    }
                    Type::Map(_, _) | Type::ReadOnlyMap(_, _) => {
                        self.map_method(builder, state, name, receiver, &recv_ty, args)
                    }
                    Type::Set(_) | Type::ReadOnlySet(_) => self.set_method(builder, state, name, receiver, &recv_ty, args),
                    Type::Queue(_) => {
                        self.queue_method(builder, state, name, receiver, &recv_ty, args)
                    }
                    Type::Bytes | Type::MemView => {
                        let op = match name {
                            "Len" => 1, "Get" => 2, "Set" => 3, "Slice" => 4,
                            "Sub" => 5, "AsString" => 6, "View" => 9, "Clear" => 16,
                            _ => return Err(format!("unsupported byte method {name}")),
                        };
                        let mut values = vec![receiver];
                        values.extend(self.eval_args(builder, state, args)?);
                        self.bytes_call(builder, state, op, &values)
                    }
                    Type::Str if name == "AsBytes" => self.bytes_call(builder, state, 7, &[receiver]),
                    Type::Str => self.string_method(builder, state, name, base, receiver, args),
                    other => Err(format!("AOT does not support methods on `{}` yet", other)),
                }
            }
            CallTarget::UserMethod { key, receiver: base } => {
                let (func_id, sig) = self
                    .funcs
                    .get(key)
                    .cloned()
                    .ok_or_else(|| format!("AOT method `{}` was not compiled", key))?;
                let exact = self.checked_ordered_scalar_method(call_expr, key, base, args, &sig)?;
                let receiver = self.expr(builder, state, base)?;
                if exact && builder.func.dfg.value_type(receiver) != sig.params[0].value_type {
                    return Err("AOT invalid concrete scalar method receiver register".into());
                }
                let mut values = Vec::with_capacity(args.len() + 1);
                values.push(receiver);
                for (i, arg) in args.iter().enumerate() {
                    let expected = sig.params.get(i + 1).map(|p| p.value_type).unwrap_or(types::I64);
                    if exact {
                        let value = self.expr(builder, state, arg)?;
                        if builder.func.dfg.value_type(value) != expected {
                            return Err("AOT invalid concrete scalar method operand register".into());
                        }
                        values.push(value);
                    } else {
                        values.push(self.emit_call_operand(builder, state, arg, expected)?);
                    }
                }
                if sig.params.len() != values.len() {
                    return Err(format!("AOT method arity mismatch for `{}`", key));
                }
                let callee = self.module.declare_func_in_func(func_id, builder.func);
                let call = builder.ins().call(callee, &values);
                Ok(builder
                    .inst_results(call)
                    .first()
                    .copied()
                    .unwrap_or_else(|| builder.ins().iconst(types::I64, 0)))
            }
            CallTarget::InterfaceMethod { interface, method, receiver: base } => {
                let receiver = self.expr(builder, state, base)?;
                let tag = self
                    .call_runtime(builder, self.runtime.obj_type, &[receiver])
                    .ok_or_else(|| "AOT obj_type returned no value".to_string())?;
                // Every class that implements the interface, paired with the
                // concrete method that satisfies it.
                let mut candidates: Vec<(u64, String, FuncId, Signature)> = Vec::new();
                for (key, def) in &self.program.structs {
                    if !def.implements.iter().any(|i| i == interface) {
                        continue;
                    }
                    let method_key = format!("{}::{}", key, method);
                    if let Some((id, sig)) = self.funcs.get(&method_key) {
                        candidates.push((type_id_of(key), method_key, *id, sig.clone()));
                    }
                }
                if candidates.is_empty() {
                    // No linked class implements this interface. A live value of
                    // this type cannot exist, so compile the dead path into an
                    // explicit runtime failure instead of rejecting the whole
                    // translation unit (e.g. optional services compiled without
                    // their hardware provider module).
                    self.emit_fail(
                        builder,
                        &format!(
                            "no linked implementation of interface method `{interface}::{method}`"
                        ),
                    )?;
                    return Ok(builder.ins().iconst(types::I64, 0));
                }
                // Keep dispatch order stable across hash seeds and independent builds.
                candidates.sort_unstable_by(|left, right| left.1.cmp(&right.1));
                let ret_ty = candidates[0]
                    .3
                    .returns
                    .first()
                    .map(|p| p.value_type)
                    .unwrap_or(types::I64);
                let mut values = vec![receiver];
                for (i, arg) in args.iter().enumerate() {
                    let expected = candidates[0]
                        .3
                        .params
                        .get(i + 1)
                        .map(|p| p.value_type)
                        .unwrap_or(types::I64);
                    values.push(self.emit_call_operand(builder, state, arg, expected)?);
                }
                let zero = zero_value(builder, ret_ty);
                let merge = builder.create_block();
                builder.append_block_param(merge, ret_ty);
                let last = candidates.len() - 1;
                for (i, (type_id, method_key, func_id, sig)) in candidates.iter().enumerate() {
                    let then_block = builder.create_block();
                    let next_block = builder.create_block();
                    let id = builder.ins().iconst(types::I64, *type_id as i64);
                    let eq = builder.ins().icmp(IntCC::Equal, tag, id);
                    builder
                        .ins()
                        .brif(eq, then_block, &[], next_block, &[]);
                    builder.switch_to_block(then_block);
                    let callee = self.module.declare_func_in_func(*func_id, builder.func);
                    if sig.params.len() != values.len() {
                        return Err(format!(
                            "AOT interface method `{}` arity mismatch",
                            method_key
                        ));
                    }
                    let call = builder.ins().call(callee, &values);
                    let result = builder
                        .inst_results(call)
                        .first()
                        .copied()
                        .unwrap_or(zero);
                    builder.ins().jump(merge, &[BlockArg::Value(result)]);
                    builder.switch_to_block(next_block);
                    if i == last {
                        builder.ins().jump(merge, &[BlockArg::Value(zero)]);
                    }
                }
                builder.switch_to_block(merge);
                Ok(builder.block_params(merge)[0])
            }
        }
    }

    fn as_bool(&self, builder: &mut FunctionBuilder, value: Value) -> Value {
        if builder.func.dfg.value_type(value) == types::I64 {
            builder.ins().ireduce(types::I8, value)
        } else {
            value
        }
    }

    /// Widen a boolean value to an i64 ABI slot. Slot reads already return an
    /// i64; literal/comparison booleans are I8 and must be zero-extended.
    fn bool_widen(&self, builder: &mut FunctionBuilder, value: Value) -> Value {
        if builder.func.dfg.value_type(value) == types::I64 {
            value
        } else {
            builder.ins().uextend(types::I64, value)
        }
    }

    /// Store a value into an I64 local slot: zero-extend any I8 source.
    fn store_slot(&self, builder: &mut FunctionBuilder, value: Value) -> Value {
        if builder.func.dfg.value_type(value) == types::I8 {
            builder.ins().uextend(types::I64, value)
        } else {
            value
        }
    }

    /// Convert an argument to the cranelift type the callee signature expects,
    /// reinterpreting f64 <-> i64 slot bits across the ABI boundary.
    fn coerce_sig_arg(
        &mut self,
        builder: &mut FunctionBuilder,
        value: Value,
        expected: types::Type,
    ) -> Value {
        let vt = builder.func.dfg.value_type(value);
        if vt == expected {
            return value;
        }
        match (vt, expected) {
            // Collection predicates use full-width runtime slots, while
            // Wang functions take bool as I8. Match the declared ABI even
            // when the caller forwards a predicate without a local binding.
            (types::I64, types::I8) => self.as_bool(builder, value),
            (types::I8, types::I64) => self.bool_widen(builder, value),
            (types::F64, types::I64) => self
                .call_runtime(builder, self.runtime.f64_bits, &[value])
                .unwrap_or_else(|| builder.ins().iconst(types::I64, 0)),
            (types::I64, types::F64) => self
                .call_runtime(builder, self.runtime.bits_f64, &[value])
                .unwrap_or_else(|| builder.ins().f64const(0.0)),
            _ => value,
        }
    }

    /// Coerce a freshly computed value to the local variable's declared type.
    fn coerce(&mut self, builder: &mut FunctionBuilder, value: Value, ct: ClTy) -> Value {
        match ct {
            ClTy::I8 => self.as_bool(builder, value),
            ClTy::F64 => {
                if builder.func.dfg.value_type(value) == types::F64 {
                    value
                } else {
                    self.call_runtime(builder, self.runtime.bits_f64, &[value])
                        .unwrap_or_else(|| builder.ins().f64const(0.0))
                }
            }
            ClTy::I64 => self.store_slot(builder, value),
            ClTy::I32x4 | ClTy::F32x4 => value,
        }
    }

    fn lower_channel_transfer(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        plan: wang_core::ir::ChannelTransferCall<'_>,
    ) -> Result<Value, String> {
        use wang_core::ir::{ChannelTransferOp as Op, ChannelTransferResult};
        let receiver = self.expr(builder, state, plan.receiver)?;
        if builder.func.dfg.value_type(receiver) != types::I64 {
            return Err("AOT invalid checked Channel identity carrier".into());
        }
        let symbol = match plan.op {
            Op::TrySend => self.runtime.channel_try_send,
            Op::ReceiveOr => self.runtime.channel_receive_or,
            Op::TryReceiveOption => return Err("AOT tagged receive requires the checked Channel bridge".into()),
            Op::Close => self.runtime.channel_close,
            Op::Closed => self.runtime.channel_closed,
            Op::Length => self.runtime.channel_len,
        };
        let result = match plan.args {
            [] => self.call_runtime(builder, symbol, &[receiver]),
            [payload] => {
                let value = self.expr(builder, state, payload)?;
                if builder.func.dfg.value_type(value) != types::I64 {
                    return Err("AOT invalid checked Channel word payload carrier".into());
                }
                self.call_runtime(builder, symbol, &[receiver, value])
            }
            _ => return Err("AOT invalid checked buffered Channel arity".into()),
        }.ok_or("AOT checked Channel call returned no value")?;
        if plan.op == Op::ReceiveOr {
            self.emit_cancel_check(builder, state)?;
        }
        Ok(match plan.op.result() {
            ChannelTransferResult::Flag => self.as_bool(builder, result),
            _ => result,
        })
    }

    fn lower_channel_receive_option(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        plan: wang_core::ir::ChannelTransferCall<'_>,
        bridge: RuntimeId,
    ) -> Result<Value, String> {
        use cranelift_codegen::ir::{StackSlotData, StackSlotKind};
        use wang_core::{ir::ChannelTransferOp, types::InlineVariant};
        if plan.op != ChannelTransferOp::TryReceiveOption || !plan.args.is_empty() {
            return Err("AOT invalid checked Channel.TryReceiveOption operands".into());
        }
        let layout = plan.word().ok_or("AOT missing checked Channel word layout")?.option_layout();
        let receiver = self.expr(builder, state, plan.receiver)?;
        if builder.func.dfg.value_type(receiver) != types::I64 {
            return Err("AOT invalid checked Channel identity carrier".into());
        }
        let storage = builder.create_sized_stack_slot(
            StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3),
        );
        let ptr = self.module.target_config().pointer_type();
        let address = builder.ins().stack_addr(ptr, storage, 0);
        let status = self.call_runtime(builder, bridge, &[receiver, address])
            .ok_or("AOT checked Channel bridge returned no presence status")?;
        let present = builder.ins().icmp_imm_s(IntCC::Equal, status, 1);
        let some = builder.create_block();
        let none = builder.create_block();
        let done = builder.create_block();
        let result = builder.append_block_param(done, inline_sum::register(layout).ir());
        builder.ins().brif(present, some, &[], none, &[]);

        builder.switch_to_block(some);
        let payload = builder.ins().stack_load(ptr, types::I64, storage, 0);
        let value = inline_sum::pack(builder, layout, InlineVariant::Some, Some(payload))?;
        builder.ins().jump(done, &[BlockArg::Value(value)]);

        builder.switch_to_block(none);
        let value = inline_sum::pack(builder, layout, InlineVariant::None, None)?;
        builder.ins().jump(done, &[BlockArg::Value(value)]);

        builder.switch_to_block(done);
        Ok(result)
    }

    fn channel_method(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        name: &str,
        receiver: Value,
        args: &[Expr],
    ) -> Result<Value, String> {
        let mut values = Vec::new();
        for arg in args {
            values.push(self.expr(builder, state, arg)?);
        }
        let zero = builder.ins().iconst(types::I64, 0);
        let id = match name {
            "Send" | "SendBlocking" => self.runtime.channel_send,
            "TrySend" => self.runtime.channel_try_send,
            "Receive" | "Recv" => self.runtime.channel_receive,
            "TryReceive" | "TryRecv" => self.runtime.channel_try_receive,
            "ReceiveOr" => self.runtime.channel_receive_or,
            "Close" => self.runtime.channel_close,
            "IsClosed" | "IsClosedForSend" | "IsClosedForReceive" => self.runtime.channel_closed,
            "Len" | "Size" => self.runtime.channel_len,
            "Capacity" => self.runtime.channel_capacity,
            _ => return Err(format!("AOT does not support `Channel.{}` yet", name)),
        };
        let mut call_args = vec![receiver];
        call_args.push(*values.first().unwrap_or(&zero));
        if name == "Capacity"
            || name == "IsClosed"
            || name == "Len"
            || name == "Size"
            || name == "Close"
            || name == "Receive"
            || name == "Recv"
            || name == "TryReceive"
            || name == "TryRecv"
        {
            call_args.truncate(1);
        }
        let out = self
            .call_runtime(builder, id, &call_args)
            .ok_or_else(|| format!("AOT `Channel.{}` returned no value", name))?;
        if matches!(name, "Send" | "SendBlocking" | "Receive" | "Recv" | "ReceiveOr") {
            self.emit_cancel_check(builder, state)?;
        }
        if matches!(
            name,
            "TrySend" | "IsClosed" | "IsClosedForSend" | "IsClosedForReceive"
        ) {
            Ok(self.as_bool(builder, out))
        } else {
            Ok(out)
        }
    }

    fn task_method(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
        name: &str,
        receiver: Value,
        _args: &[Expr],
    ) -> Result<Value, String> {
        let id = match name {
            "Cancel" => self.runtime.task_cancel,
            "Join" | "Await" => self.runtime.task_join,
            "IsDone" => self.runtime.task_done,
            "IsCompleted" => self.runtime.task_completed,
            "IsCancelled" => self.runtime.task_cancelled,
            "IsFailed" => self.runtime.task_failed,
            _ => return Err(format!("AOT does not support `Task.{}` yet", name)),
        };
        let out = self
            .call_runtime(builder, id, &[receiver])
            .ok_or_else(|| format!("AOT `Task.{}` returned no value", name))?;
        if matches!(name, "Join" | "Await") {
            // A false flag can mean target failure/cancellation or a cancelled
            // waiter. Only the latter exits this frame through its cleanup.
            self.emit_cancel_check(builder, state)?;
        }
        Ok(self.as_bool(builder, out))
    }

    fn token_method(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
        name: &str,
        receiver: Value,
        _args: &[Expr],
    ) -> Result<Value, String> {
        let id = match name {
            "Cancel" => self.runtime.token_cancel,
            "IsCancelled" => self.runtime.token_cancelled,
            "check" | "ThrowIfCancelled" => self.runtime.token_check,
            _ => return Err(format!("AOT does not support `Cancellation.{}` yet", name)),
        };
        let out = self
            .call_runtime(builder, id, &[receiver])
            .ok_or_else(|| format!("AOT `Cancellation.{}` returned no value", name))?;
        if matches!(name, "check" | "ThrowIfCancelled") {
            self.emit_cancel_check(builder, state)?;
        }
        if matches!(name, "Cancel" | "IsCancelled") {
            Ok(self.as_bool(builder, out))
        } else {
            Ok(out)
        }
    }

    fn eval_args(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        args: &[Expr],
    ) -> Result<Vec<Value>, String> {
        let mut out = Vec::with_capacity(args.len());
        for arg in args {
            out.push(self.expr(builder, state, arg)?);
        }
        Ok(out)
    }

    fn slot_tag(ty: &Type) -> i64 {
        match ty {
            // Collection equality tag 1 compares data[0..len], not text. A view
            // already points at the start of its window (bytes_runtime.inc).
            Type::Str | Type::Bytes | Type::MemView => 1,
            Type::Float(_) | Type::LitFloat(_) => 3,
            t if is_handle_type(t) => 2,
            _ => 0,
        }
    }

    /// Equality tag for the collection's key/element type, not the receiver
    /// handle itself.
    fn coll_key_tag(ty: &Type) -> i64 {
        let inner = match ty {
            Type::Map(k, _) | Type::ReadOnlyMap(k, _) => Some(k.as_ref()),
            Type::List(t)
            | Type::Array(t)
            | Type::Set(t)
            | Type::Queue(t)
            | Type::ReadOnlyList(t)
            | Type::ReadOnlySet(t) => Some(t.as_ref()),
            _ => None,
        };
        inner.map_or(0, Self::slot_tag)
    }

    fn list_method(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        name: &str,
        receiver: Value,
        recv_ty: &Type,
        args: &[Expr],
    ) -> Result<Value, String> {
        if matches!(name, "Where" | "Map" | "Any" | "All" | "First" | "Count") {
            return self.linq_method(builder, name, receiver, recv_ty, args);
        }
        let vals = self.eval_args(builder, state, args)?;
        self.emit_fail_loc(builder, state)?;
        let zero = builder.ins().iconst(types::I64, 0);
        match name {
            "Join" if matches!(recv_ty, Type::Array(t) | Type::List(t) | Type::ReadOnlyList(t) if **t == Type::Str) => self
                .call_runtime(builder, self.runtime.list_join, &[receiver, vals[0]])
                .ok_or_else(|| "AOT list_join returned no value".to_string()),
            "Len" => self
                .call_runtime(builder, self.runtime.list_len, &[receiver])
                .ok_or_else(|| "AOT list_len returned no value".to_string()),
            "Push" | "Add" => {
                let ty = self.expr_type(args[0].id)?;
                let slot = self.slot_from_value(builder, vals[0], &ty);
                self.call_runtime(builder, self.runtime.list_push, &[receiver, slot]);
                Ok(zero)
            }
            "AddRange" => {
                self.call_runtime(builder, self.runtime.list_add_range, &[receiver, vals[0]]);
                Ok(zero)
            }
            "Swap" => {
                self.call_runtime(builder, self.runtime.list_swap, &[receiver, vals[0], vals[1]]);
                Ok(zero)
            }
            "Reverse" => {
                self.call_runtime(builder, self.runtime.list_reverse, &[receiver]);
                Ok(zero)
            }
            "Fill" => {
                let ty = match recv_ty {
                    Type::Array(t) | Type::List(t) | Type::ReadOnlyList(t) => (**t).clone(),
                    other => return Err(format!("AOT invalid sequence receiver `{other}`")),
                };
                let slot = self.slot_from_value(builder, vals[0], &ty);
                self.call_runtime(builder, self.runtime.list_fill, &[receiver, slot]);
                Ok(zero)
            }
            "Truncate" => {
                self.call_runtime(builder, self.runtime.list_truncate, &[receiver, vals[0]]);
                Ok(zero)
            }
            "IsEmpty" => self
                .call_runtime(builder, self.runtime.list_is_empty, &[receiver])
                .ok_or_else(|| "AOT list_is_empty returned no value".to_string()),
            "Last" => {
                let inner = match recv_ty {
                    Type::Array(t) | Type::List(t) | Type::ReadOnlyList(t) => (**t).clone(),
                    other => return Err(format!("AOT invalid sequence receiver `{other}`")),
                };
                let slot = match name {
                    "First" => self.call_runtime(builder, self.runtime.list_first, &[receiver]),
                    _ => self.call_runtime(builder, self.runtime.list_last, &[receiver]),
                }
                .ok_or_else(|| format!("AOT List.{name} returned no value"))?;
                Ok(self.value_from_slot(builder, slot, &inner))
            }
            "IndexOf" | "CountOf" | "RemoveValue" => {
                let ty = match recv_ty {
                    Type::Array(t) | Type::List(t) | Type::ReadOnlyList(t) => (**t).clone(),
                    other => return Err(format!("AOT invalid sequence receiver `{other}`")),
                };
                // The runtime compares slots: numbers by value, strings by bytes,
                // everything else by identity. Classes and records would need field
                // comparison that the VM has and this backend does not, so refuse
                // instead of answering with a different result than the VM.
                if matches!(ty, Type::Struct(_)) {
                    return Err(format!(
                        "AOT `List.{name}` needs element equality for `{ty}`; this backend compares \
                         class instances by identity, so the result would differ from the VM. \
                         Compare fields explicitly or search a scalar/string key instead"
                    ));
                }
                let tag = builder.ins().iconst(types::I64, Self::coll_key_tag(recv_ty));
                let slot = self.slot_from_value(builder, vals[0], &ty);
                let rt = match name {
                    "IndexOf" => self.runtime.list_index_of,
                    "CountOf" => self.runtime.list_count,
                    _ => self.runtime.list_remove_value,
                };
                self.call_runtime(builder, rt, &[receiver, slot, tag])
                    .ok_or_else(|| format!("AOT List.{name} returned no value"))
            }
            "Get" | "Pop" | "Remove" | "RemoveAt" => {
                let inner = match recv_ty {
                    Type::Array(t) | Type::List(t) | Type::ReadOnlyList(t) => (**t).clone(),
                    other => return Err(format!("AOT invalid sequence receiver `{other}`")),
                };
                let slot = match name {
                    "Pop" => self.call_runtime(builder, self.runtime.list_pop, &[receiver]),
                    "Remove" | "RemoveAt" => self.call_runtime(builder, self.runtime.list_remove, &[receiver, vals[0]]),
                    _ => self.call_runtime(builder, self.runtime.list_get, &[receiver, vals[0]]),
                }.ok_or_else(|| format!("AOT List.{name} returned no value"))?;
                Ok(self.value_from_slot(builder, slot, &inner))
            }
            "Set" => {
                let ty = self.expr_type(args[1].id)?;
                let slot = self.slot_from_value(builder, vals[1], &ty);
                let previous = self.call_runtime(builder, self.runtime.list_set, &[receiver, vals[0], slot]);
                if let Type::Array(element) | Type::List(element) = recv_ty {
                    if let Some(drop) = drop_op(element) {
                        let previous = previous
                            .ok_or_else(|| "AOT list_set returned no previous slot".to_string())?;
                        self.own(builder, drop, previous, None);
                    }
                }
                Ok(zero)
            }
            "Insert" => {
                let ty = self.expr_type(args[1].id)?;
                let slot = self.slot_from_value(builder, vals[1], &ty);
                self.call_runtime(builder, self.runtime.list_insert, &[receiver, vals[0], slot]);
                Ok(zero)
            }
            "Contains" => {
                let ty = self.expr_type(args[0].id)?;
                if is_win64_msvc(self.module.isa().triple()) {
                    let element = match recv_ty {
                        Type::Array(t) | Type::List(t) | Type::ReadOnlyList(t) => Some(t.as_ref()),
                        _ => None,
                    };
                    if let Some(element) = element.filter(|element| *element == &ty) {
                        // Each candidate is compared at depth zero, as in VM Contains.
                        // Only the existing exact concrete sequence plan can replace the
                        // old slot comparator; leaves outside it keep their old route.
                        if let Ok(Some(plan)) = SequenceEqualityPlan::lower(BinOp::Eq, element, &ty) {
                            return self.sequence_contains(builder, state, receiver, vals[0], plan);
                        }
                    }
                }
                let tag = builder.ins().iconst(types::I64, Self::coll_key_tag(recv_ty));
                let slot = self.slot_from_value(builder, vals[0], &ty);
                self.call_runtime(builder, self.runtime.list_contains, &[receiver, slot, tag])
                    .ok_or_else(|| "AOT list_contains returned no value".to_string())
            }
            "Clear" => {
                self.call_runtime(builder, self.runtime.list_clear, &[receiver]);
                Ok(zero)
            }
            other => Err(format!("AOT does not support `List.{}` yet", other)),
        }
    }

    fn sequence_contains(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
        receiver: Value,
        needle: Value,
        plan: SequenceEqualityPlan<'_>,
    ) -> Result<Value, String> {
        // The receiver and needle have already executed, in source order.
        let length = self.call_runtime(builder, self.runtime.list_len, &[receiver])
            .ok_or("AOT list_len returned no length")?;
        let scan = builder.create_block();
        let compare = builder.create_block();
        let done = builder.create_block();
        builder.append_block_param(scan, types::I64);
        builder.append_block_param(done, types::I8);
        let first = builder.ins().iconst(types::I64, 0);
        let present = builder.ins().iconst(types::I8, 1);
        let absent = builder.ins().iconst(types::I8, 0);
        builder.ins().jump(scan, &[BlockArg::Value(first)]);

        builder.switch_to_block(scan);
        let index = builder.block_params(scan)[0];
        let end = builder.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, index, length);
        builder.ins().brif(end, done, &[BlockArg::Value(absent)], compare, &[]);

        builder.switch_to_block(compare);
        let candidate = self.call_runtime(builder, self.runtime.list_get, &[receiver, index])
            .ok_or("AOT list_get returned no slot")?;
        let equal = self.sequence_equality(builder, state, candidate, needle, plan)?;
        let next = builder.ins().iadd_imm_s(index, 1);
        builder.ins().brif(equal, done, &[BlockArg::Value(present)], scan, &[BlockArg::Value(next)]);

        builder.switch_to_block(done);
        Ok(builder.block_params(done)[0])
    }

fn map_method(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        name: &str,
        receiver: Value,
        recv_ty: &Type,
        args: &[Expr],
    ) -> Result<Value, String> {
        let vals = self.eval_args(builder, state, args)?;
        let zero = builder.ins().iconst(types::I64, 0);
        let tag = builder.ins().iconst(types::I64, Self::coll_key_tag(recv_ty));
        let (key_ty, value_ty) = match recv_ty {
            Type::Map(k, v) | Type::ReadOnlyMap(k, v) => (k.as_ref(), v.as_ref()),
            _ => return Err("AOT expected a map receiver".into()),
        };
        let key = match vals.first() {
            Some(v) => self.slot_from_value(builder, *v, key_ty),
            None => zero,
        };
        match name {
            "Len" => self
                .call_runtime(builder, self.runtime.map_len, &[receiver])
                .ok_or_else(|| "AOT map_len returned no value".to_string()),
            "Keys" => self
                .call_runtime(builder, self.runtime.map_keys, &[receiver])
                .ok_or_else(|| "AOT map_keys returned no value".to_string()),
            "Values" => self
                .call_runtime(builder, self.runtime.map_values, &[receiver])
                .ok_or_else(|| "AOT map_values returned no value".to_string()),
            "Clear" => {
                self.call_runtime(builder, self.runtime.map_clear, &[receiver]);
                Ok(zero)
            }
            "Set" => {
                let slot = self.slot_from_value(builder, vals[1], value_ty);
                self.call_runtime(builder, self.runtime.map_set_copy, &[receiver, key, slot, tag]);
                Ok(zero)
            }
            "GetOr" => {
                let fallback = self.slot_from_value(builder, vals[1], value_ty);
                let slot = self.call_runtime(builder, self.runtime.map_get_or, &[receiver, key, tag, fallback])
                    .ok_or("AOT Map.GetOr returned no value")?;
                Ok(self.value_from_slot(builder, slot, value_ty))
            }
            "Has" => self
                .call_runtime(builder, self.runtime.map_has, &[receiver, key, tag])
                .ok_or_else(|| "AOT map_has returned no value".to_string()),
            other => Err(format!("AOT does not support `Map.{}` yet", other)),
        }
    }

    fn set_method(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        name: &str,
        receiver: Value,
        recv_ty: &Type,
        args: &[Expr],
    ) -> Result<Value, String> {
        let mut vals = self.eval_args(builder, state, args)?;
        if let (Some(v), Type::Set(t) | Type::ReadOnlySet(t)) = (vals.first_mut(), recv_ty) {
            *v = self.slot_from_value(builder, *v, t);
        }
        let tag = builder.ins().iconst(types::I64, Self::coll_key_tag(recv_ty));
        match name {
            "Len" => self
                .call_runtime(builder, self.runtime.set_len, &[receiver])
                .ok_or_else(|| "AOT set_len returned no value".to_string()),
            "Values" => self
                .call_runtime(builder, self.runtime.set_values, &[receiver])
                .ok_or_else(|| "AOT set_values returned no value".to_string()),
            "Clear" => {
                self.call_runtime(builder, self.runtime.list_clear, &[receiver]);
                Ok(builder.ins().iconst(types::I64, 0))
            }
            "Add" => self
                .call_runtime(builder, self.runtime.set_add, &[receiver, vals[0], tag])
                .ok_or_else(|| "AOT set_add returned no value".to_string()),
            "Has" => self
                .call_runtime(builder, self.runtime.set_has, &[receiver, vals[0], tag])
                .ok_or_else(|| "AOT set_has returned no value".to_string()),
            "Remove" => self
                .call_runtime(builder, self.runtime.set_remove, &[receiver, vals[0], tag])
                .ok_or_else(|| "AOT set_remove returned no value".to_string()),
            other => Err(format!("AOT does not support `Set.{}` yet", other)),
        }
    }

    fn queue_method(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        name: &str,
        receiver: Value,
        recv_ty: &Type,
        args: &[Expr],
    ) -> Result<Value, String> {
        let vals = self.eval_args(builder, state, args)?;
        let zero = builder.ins().iconst(types::I64, 0);
        let Type::Queue(inner) = recv_ty else { return Err("AOT expected a queue receiver".into()) };
        match name {
            "Len" => self
                .call_runtime(builder, self.runtime.queue_len, &[receiver])
                .ok_or_else(|| "AOT queue_len returned no value".to_string()),
            "Push" | "Enqueue" => {
                let slot = self.slot_from_value(builder, vals[0], inner);
                self.call_runtime(builder, self.runtime.queue_push, &[receiver, slot]);
                Ok(zero)
            }
            "Clear" => {
                self.call_runtime(builder, self.runtime.list_clear, &[receiver]);
                Ok(zero)
            }
            other => Err(format!("AOT does not support `Queue.{}` yet", other)),
        }
    }

    fn string_case_table(&mut self, builder: &mut FunctionBuilder) -> Result<Value, String> {
        let id = if let Some(id) = self.unicode_case_data {
            id
        } else {
            let id = self.module.declare_data(".wang.unicode.case17", Linkage::Local, false, false)
                .map_err(|e| format!("cannot declare Unicode casing data: {e}"))?;
            let mut data = DataDescription::new();
            data.define(wang_core::unicode_case::TABLE.to_vec().into_boxed_slice());
            self.module.define_data(id, &data)
                .map_err(|e| format!("cannot define Unicode casing data: {e}"))?;
            self.unicode_case_data = Some(id);
            id
        };
        let global = self.module.declare_data_in_func(id, builder.func);
        Ok(builder.ins().symbol_value(self.module.target_config().pointer_type(), global))
    }

    fn signed_decimal(
        &mut self, builder: &mut FunctionBuilder, width: SignedDecimal, text: Value,
    ) -> Result<Value, String> {
        let runtime = match width {
            SignedDecimal::I32 => self.runtime.str_to_i32,
            SignedDecimal::I64 => self.runtime.str_to_i64,
        };
        self.call_runtime(builder, runtime, &[text])
            .ok_or_else(|| "AOT signed decimal parser returned no value".into())
    }

    /// A checked failure while evaluating the next operand must discharge
    /// the earlier text. Normal continuation keeps its sole owner and can
    /// still consume it through the ordinary expression lowering.
    fn eval_after_text(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        next: &Expr,
        earlier: Option<Value>,
    ) -> Result<Value, String> {
        let start = state.drops.len();
        if let Some(earlier) = earlier {
            state.drops.push(Cleanup::TemporaryText(earlier));
        }
        let value = self.expr(builder, state, next)?;
        if let Some(earlier) = earlier {
            if state.drops.len() != start + 1
                || !matches!(state.drops.pop(), Some(Cleanup::TemporaryText(saved)) if saved == earlier)
            {
                return Err("invalid native text cleanup stack".into());
            }
        }
        Ok(value)
    }

    fn take_materialized_text(&self, state: &mut FnState, expr: &Expr, value: Value) -> bool {
        TextPlan::materializes_temporary(self.program, expr) && state.temps.remove(&value)
    }

    /// Only after a discard or non-retaining scalar read. Never chase aliases
    /// through a variable, conversion, field or call, even if it reused SSA.
    fn release_scalar_text_input(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        expr: &Expr,
        value: Value,
    ) -> Result<(), String> {
        if self.take_materialized_text(state, expr, value) {
            self.free_rt(builder, value);
        }
        Ok(())
    }

    fn string_method(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        name: &str,
        base: &Expr,
        receiver: Value,
        args: &[Expr],
    ) -> Result<Value, String> {
        // These scalar queries do not retain either operand. Until their
        // argument finishes evaluating, the fresh receiver is still ours
        // to release on the checked exit; the success path releases it
        // after the runtime query, not before.
        let borrows_text_argument = matches!(name, "Contains" | "StartsWith" | "EndsWith" | "IndexOf");
        let vals = if borrows_text_argument {
            let [arg] = args else { return Err(format!("AOT string.{name} requires one argument")); };
            let receiver_cleanup = (TextPlan::materializes_temporary(self.program, base)
                && state.temps.contains(&receiver)).then_some(receiver);
            vec![self.eval_after_text(builder, state, arg, receiver_cleanup)?]
        } else {
            self.eval_args(builder, state, args)?
        };
        let result = match name {
            "Len" => self
                .call_runtime(builder, self.runtime.str_len, &[receiver])
                .ok_or_else(|| "AOT str_len returned no value".to_string()),
            "Contains" => self
                .call_runtime(builder, self.runtime.str_contains, &[receiver, vals[0]])
                .ok_or_else(|| "AOT str_contains returned no value".to_string()),
            "StartsWith" => self
                .call_runtime(builder, self.runtime.str_starts, &[receiver, vals[0]])
                .ok_or_else(|| "AOT str_starts returned no value".to_string()),
            "EndsWith" => self
                .call_runtime(builder, self.runtime.str_ends, &[receiver, vals[0]])
                .ok_or_else(|| "AOT str_ends returned no value".to_string()),
            "IndexOf" => self
                .call_runtime(builder, self.runtime.str_index_of, &[receiver, vals[0]])
                .ok_or_else(|| "AOT str_index_of returned no value".to_string()),
            "Substr" => {
                self.emit_fail_loc(builder, state)?;
                self.call_runtime(builder, self.runtime.str_substr, &[receiver, vals[0], vals[1]])
                    .ok_or_else(|| "AOT str_substr returned no value".to_string())
            }
            "Replace" => self
                .call_runtime(builder, self.runtime.str_replace, &[receiver, vals[0], vals[1]])
                .ok_or_else(|| "AOT str_replace returned no value".to_string()),
            "ToUpper" | "ToLower" => {
                let table = self.string_case_table(builder)?;
                let size = builder.ins().iconst(types::I64, wang_core::unicode_case::TABLE.len() as i64);
                let upper = builder.ins().iconst(types::I64, i64::from(name == "ToUpper"));
                self.call_runtime(builder, self.runtime.str_unicode_case, &[receiver, table, size, upper])
                    .ok_or_else(|| "AOT Unicode casing returned no value".to_string())
            }
            "Trim" => self
                .call_runtime(builder, self.runtime.str_trim, &[receiver])
                .ok_or_else(|| "AOT str_trim returned no value".to_string()),
            "Split" => self
                .call_runtime(builder, self.runtime.str_split, &[receiver, vals[0]])
                .ok_or_else(|| "AOT str_split returned no value".to_string()),
            "ToInt" | "ToI64" => {
                let width = SignedDecimal::method(name).expect("resolved signed decimal method");
                self.signed_decimal(builder, width, receiver)
            }
            "ToF64" => self
                .call_runtime(builder, self.runtime.str_to_f64, &[receiver])
                .ok_or_else(|| "AOT str_to_f64 returned no value".to_string()),
            other => Err(format!("AOT does not support `string.{}` yet", other)),
        }?;
        if name == "Len" || borrows_text_argument {
            self.release_scalar_text_input(builder, state, base, receiver)?;
            for (arg, value) in args.iter().zip(vals) {
                self.release_scalar_text_input(builder, state, arg, value)?;
            }
        }
        Ok(result)
    }

    fn ownership_payload(&mut self, builder: &mut FunctionBuilder, state: &mut FnState, arg: &Expr) -> Result<Value, String> {
        let ty = self.expr_type(arg.id)?;
        let class_handle = match &ty {
            Type::Struct(key) => self.program.structs.get(key).is_some_and(|def| !def.is_value),
            _ => false,
        };
        if !class_handle && !matches!(ty, Type::Int(_) | Type::LitInt(_) | Type::UInt(_)) {
            return Err(format!("AOT does not support this ownership payload `{ty}` (integers and class handles only)"));
        }
        self.expr(builder, state, arg)
    }

    fn json_default_root(&mut self, builder: &mut FunctionBuilder, use_site: &str) -> Result<Value, String> {
        // Implicit retained defaults have no Json.* call to guard. A type
        // mention alone does not prune, and host-result carriers are separate.
        if self.prune_implicit_json_defaults {
            self.require_builtin_module("Json", use_site)?;
        }
        let null = builder.ins().iconst(types::I64, 0);
        self.json_root(builder, null)
    }

    fn json_root(&mut self, builder: &mut FunctionBuilder, value: Value) -> Result<Value, String> {
        self.call_runtime(builder, self.runtime.json_root, &[value])
            .ok_or_else(|| "AOT missing JSON root".into())
    }

    // Native host calls return a raw tree. Only a Wang json value owns a
    // shared, replaceable root. Json.Order uses a different, literal-key ABI.
    fn json_method(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        name: &str,
        receiver: Value,
        args: &[Expr],
    ) -> Result<Value, String> {
        if self.pruned_names.contains("json") {
            return Err(format!("AOT: builtin module `json` is pruned from the product; reference to `Json.{name}` cannot be compiled"));
        }
        // Evaluate arguments before reading the root: a call in the path or
        // value expression may itself replace the receiver's contents.
        let values = self.eval_args(builder, state, args)?;
        self.emit_fail_loc(builder, state)?;
        let zero = builder.ins().iconst(types::I64, 0);
        if matches!(name, "Set" | "Push" | "Put") {
            let (opcode, key, value) = match name {
                "Set" => (0, values[0], values[1]),
                "Put" => (1, values[0], values[1]),
                _ => (2, zero, values[0]),
            };
            let op = builder.ins().iconst(types::I64, opcode);
            let raw = self.call_runtime(builder, self.runtime.json_raw, &[value])
                .ok_or_else(|| "AOT missing JSON value".to_string())?;
            self.call_runtime(builder, self.runtime.json_write, &[op, receiver, key, raw]);
            return Ok(zero);
        }
        let doc = self.call_runtime(builder, self.runtime.json_raw, &[receiver])
            .ok_or_else(|| "AOT missing JSON receiver".to_string())?;
        let id = match name {
            "Get" => self.runtime.json_get_path,
            "Has" => self.runtime.json_has_path,
            "Remove" => self.runtime.json_remove,
            "Type" | "TypeName" => self.runtime.json_type,
            "Stringify" => self.runtime.json_sorted,
            "Pretty" => self.runtime.json_pretty,
            "AsString" => self.runtime.json_as_string,
            "AsI64" => self.runtime.json_checked_i64,
            "AsF64" => self.runtime.json_checked_f64,
            "AsBool" => self.runtime.json_checked_bool,
            "Keys" => self.runtime.json_keys,
            "Len" => self.runtime.json_len,
            _ => return Err(format!("AOT unknown JSON method {name}")),
        };
        let mut raw_args = vec![doc];
        raw_args.extend(values);
        let result = self.call_runtime(builder, id, &raw_args)
            .ok_or_else(|| format!("AOT Json.{name} returned no result"))?;
        Ok(match name {
            "Has" | "AsBool" => self.as_bool(builder, result),
            "Remove" => zero,
            _ => result,
        })
    }

    fn require_builtin_module(&self, module: &str, name: &str) -> Result<(), String> {
        if !self.pruned_names.is_empty() {
            let namespace = module.to_ascii_lowercase();
            if self.pruned_names.contains(&namespace) {
                return Err(format!("AOT: builtin module `{namespace}` is pruned from the product; reference to `{name}` cannot be compiled"));
            }
        }
        Ok(())
    }

    fn builtin_call(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        call_site: &Expr,
        name: &str,
        args: &[Expr],
        assertion: Option<Assertion<'_>>,
    ) -> Result<Value, String> {
        let call_id = call_site.id;
        self.require_builtin_module(name.split('.').next().unwrap_or(name), name)?;
        if args.iter().any(|a| self.program.types.get(a.id as usize).is_some_and(|ty| self.is_value_type(ty))) {
            return Err(format!("AOT builtin `{name}` cannot accept value structs"));
        }
        if !matches!(name, "Io.Println" | "Io.Print")
            && !assertion.is_some_and(|plan| matches!(plan.input, AssertionInput::Equality(..)))
        {
            self.reject_vector_args(name, args)?;
        }
        if let Some(assertion) = assertion {
            return self.assertion_value(builder, state, assertion, call_site);
        }
        if matches!(name, "Math.Float64ToBits" | "Math.Float64FromBits") {
            use wang_core::ir::{F64_INFINITY_BITS, F64_MAGNITUDE_BITS, F64_QUIET_NAN_BITS};

            let [arg] = args else {
                return Err(format!("AOT `{name}` expects one argument"));
            };
            let to_bits = name == "Math.Float64ToBits";
            let raw = self.expr(builder, state, arg)?;
            let carrier = if to_bits { types::F64 } else { types::I64 };
            if builder.func.dfg.value_type(raw) != carrier {
                return Err(format!("AOT `{name}` received an incompatible scalar carrier"));
            }
            let bits = if to_bits {
                builder.ins().bitcast(types::I64, MemFlagsData::new(), raw)
            } else {
                raw
            };
            let magnitude = builder.ins().band_imm_s(bits, F64_MAGNITUDE_BITS as i64);
            let is_nan = builder.ins().icmp_imm_u(
                IntCC::UnsignedGreaterThan,
                magnitude,
                F64_INFINITY_BITS as i64,
            );
            let quiet_nan = builder.ins().iconst(types::I64, F64_QUIET_NAN_BITS as i64);
            let bits = builder.ins().select(is_nan, quiet_nan, bits);
            return Ok(if to_bits {
                bits
            } else {
                builder.ins().bitcast(types::F64, MemFlagsData::new(), bits)
            });
        }
        if matches!(name, "Math.Float32ToBits" | "Math.Float32FromBits") {
            let [arg] = args else {
                return Err(format!("AOT `{name}` expects one argument"));
            };
            let to_bits = name == "Math.Float32ToBits";
            let raw = self.expr(builder, state, arg)?;
            let carrier = if to_bits { types::F64 } else { types::I64 };
            if builder.func.dfg.value_type(raw) != carrier {
                return Err(format!("AOT `{name}` received an incompatible scalar carrier"));
            }
            return Ok(if to_bits {
                let bits = packed_list::pack_f32(builder, raw);
                builder.ins().uextend(types::I64, bits)
            } else {
                let bits = builder.ins().ireduce(types::I32, raw);
                packed_list::unpack_f32(builder, bits)
            });
        }
        if matches!(name, "Rc.New" | "Arc.New") {
            let payload = self.ownership_payload(builder, state, &args[0])?;
            return Ok(self.own(builder, 220, payload, None));
        }
        if name == "Weak.New" {
            return Ok(builder.ins().iconst(types::I64, 0));
        }
        if name == "Arena.Begin" {
            let zero = builder.ins().iconst(types::I64, 0);
            return Ok(self.own(builder, 228, zero, None));
        }
        if matches!(
            name,
            "Result.IsOk" | "Result.IsErr" | "Result.UnwrapOr" | "Result.ErrorOr"
            | "Option.IsSome" | "Option.IsNone" | "Option.UnwrapOr"
        ) {
            use wang_core::types::{InlineSum, InlineVariant};
            let option = name.starts_with("Option.");
            let [r, rest @ ..] = args else {
                return Err(format!("AOT `{name}` expects its operand"));
            };
            let rty = self.expr_type(r.id)?;
            let Type::InlineSum(layout) = rty else {
                return Err(format!("AOT `{name}` expects a scalar Option/Result operand, found `{rty}`"));
            };
            let family_ok = if option {
                matches!(layout, InlineSum::Option(_))
            } else {
                matches!(layout, InlineSum::Result(..))
            };
            if !family_ok {
                return Err(format!("AOT `{name}` expects a scalar Option/Result operand, found `{rty}`"));
            }
            let rv = self.expr(builder, state, r)?;
            let owned = !option && layout.has_owned_payload();
            let fallback = match name {
                "Result.IsOk" | "Result.IsErr" | "Option.IsSome" | "Option.IsNone" => None,
                _ => Some(rest.first().ok_or_else(|| {
                    format!("AOT `{name}` expects a fallback operand")
                })?),
            };
            let release_rv = state.temps.contains(&rv);
            let out = match name {
                "Result.IsOk" | "Result.IsErr" | "Option.IsSome" | "Option.IsNone" => {
                    let want = match name {
                        "Result.IsOk" | "Option.IsSome" => InlineVariant::Some,
                        "Result.IsErr" => InlineVariant::Err,
                        _ => InlineVariant::None,
                    };
                    let want = if name == "Result.IsOk" { InlineVariant::Ok } else { want };
                    if owned { self.result_matches(builder, rv, want)? }
                    else { inline_sum::is_variant(builder, layout, rv, want) }
                }
                "Result.UnwrapOr" | "Result.ErrorOr" | "Option.UnwrapOr" => {
                    let want = match name {
                        "Result.UnwrapOr" | "Option.UnwrapOr" => {
                            if option { InlineVariant::Some } else { InlineVariant::Ok }
                        }
                        _ => InlineVariant::Err,
                    };
                    let fb_expr = fallback.unwrap();
                    let fb_raw = self.expr(builder, state, fb_expr)?;
                    let fb_temp = state.temps.contains(&fb_raw);
                    let (payload, codec) = if owned {
                        self.result_payload_typed(builder, layout, rv, want)?
                    } else {
                        inline_sum::payload(builder, layout, rv, want)?
                    };
                    let want_match = if owned {
                        self.result_matches(builder, rv, want)?
                    } else {
                        inline_sum::is_variant(builder, layout, rv, want)
                    };
                    let payload = if codec.is_owned() {
                        let zero = builder.ins().iconst(types::I64, 0);
                        let live = builder.ins().select(want_match, payload, zero);
                        self.call_runtime(builder, self.runtime.result_clone_payload, &[live])
                            .ok_or("AOT Result fallback payload clone failed")?
                    } else { payload };
                    let fv = if codec.is_owned() {
                        self.call_runtime(builder, self.runtime.result_clone_payload, &[fb_raw])
                            .ok_or("AOT Result fallback clone failed")?
                    } else { fb_raw };
                    if fb_temp && codec.is_owned() {
                        self.free_rt(builder, fb_raw);
                    }
                    builder.ins().select(want_match, payload, fv)
                }
                _ => unreachable!(),
            };
            if release_rv {
                self.own(builder, drop_op(&rty).unwrap_or(0), rv, None);
            }
            return Ok(out);
        }
        let byte_op = match name {
            "Bytes.New" => Some(0), "Bytes.FromString" => Some(7),
            "Crypto.HexDecodeBytes" => Some(8),
            "Net.TcpRecvInto" => Some(10), "Net.UdpRecvInto" => Some(11),
            _ => None,
        };
        if let Some(op) = byte_op {
            let args = self.eval_args(builder, state, args)?;
            return self.bytes_call(builder, state, op, &args);
        }
        if name.starts_with("Ptr.") {
            return self.pointer_call(builder, state, name, args);
        }
        if name.starts_with("Log.") {
            return self.log_call(builder, state, name, args);
        }
        if name == "List.New" || name == "Map.New" || name == "Set.New" || name == "Queue.New" {
            let id = match name {
                "List.New" => self.runtime.list_new,
                "Map.New" => self.runtime.map_new,
                "Set.New" => self.runtime.set_new,
                _ => self.runtime.queue_new,
            };
            return self
                .call_runtime(builder, id, &[])
                .ok_or_else(|| format!("AOT `{}` returned no handle", name));
        }
        if name == "gc.collect" {
            return Err(
                "AOT `gc.collect` is removed: no automatic collector".to_string(),
            );
        }
        if name == "Reflect.IsType" {
            return self.nominal_probe(builder, state, args);
        }
        if let Some(plan) = wang_core::reflection::project(self.program, name, args) {
            return self.metadata_call(builder, state, name, args, plan);
        }
        if name == "Reflect.New" {
            use wang_core::reflection::{literal, ConstructorError, DefaultConstructor};
            let Some(struct_name) = args.first().and_then(literal) else {
                return Err(
                    "AOT `reflect.new` requires a compile-time string literal name".to_string()
                );
            };
            let plan = DefaultConstructor::resolve(&struct_name, self.program.structs.values())
                .map_err(|e| match e {
                    ConstructorError::UnknownClass(_) => format!(
                        "AOT does not support `reflect.new` for struct `{struct_name}` (not compiled into this program)"
                    ),
                    other => other.to_string(),
                })?;
            let def = plan.definition();
            self.require_metadata(def.module, &def.key, name, &args[0])?;
            return self.default_struct(builder, state, plan);
        }
        if name == "Reflect.FieldSet" {
            use wang_core::reflection::{literal, FieldWrite, FieldWriteSlot};
            let [_, field_name, _] = args else {
                return Err("AOT `reflect.field_set` expects 3 arguments".to_string());
            };
            let target = self.module.isa().triple();
            if target.operating_system == OperatingSystem::Windows
                && target.architecture == target_lexicon::Architecture::X86_64
                && literal(field_name).is_none()
            {
                // A nonliteral name can have effects and select a valid field.
                // The native literal path cannot replace either with false.
                return Err("E_NATIVE_REFLECT_FIELD_NAME: Win64 Reflect.FieldSet requires a literal field name".into());
            }
            if let Some(write) = FieldWrite::bind(self.program, args) {
                let object = self.expr(builder, state, &args[0])?;
                // The checked field name is a pure compile-time string literal.
                let value = self.expr(builder, state, &args[2])?;
                match write.slot {
                    FieldWriteSlot::Missing => return Ok(builder.ins().iconst(types::I8, 0)),
                    FieldWriteSlot::Readonly(field) => {
                        return Err(format!("field `{field}` is readonly"));
                    }
                    FieldWriteSlot::ExplicitOnly(field) => {
                        return Err(FieldWrite::explicit_only_error(field));
                    }
                    FieldWriteSlot::Writable { index, ty, .. } => {
                        if matches!(ty, Type::Struct(_)) && &self.expr_type(args[2].id)? != ty {
                            return Err(format!("AOT Reflect.FieldSet of `{ty}` needs the checked field type"));
                        }
                        let slot = self.slot_from_value(builder, value, ty);
                        let index = builder.ins().iconst(types::I64, index as i64);
                        self.call_runtime(builder, self.runtime.obj_set, &[object, index, slot]);
                        return Ok(builder.ins().iconst(types::I8, 1));
                    }
                }
            }
            let mut obj_ty = self.expr_type(args[0].id)?;
            // The checker leaves a bare identifier argument untyped, so fall
            // back to the declared type of the local it names.
            if !matches!(obj_ty, Type::Struct(_)) {
                if let ExprKind::Ident(name) = &args[0].kind {
                    if let Some(declared) = state.lookup_type(name) {
                        obj_ty = declared;
                    }
                }
            }
            let field = literal_string(&args[1]);
            let obj = self.expr(builder, state, &args[0])?;
            let value = self.expr(builder, state, &args[2])?;
            let value_ty = self.expr_type(args[2].id)?;
            let slot = self.slot_from_value(builder, value, &value_ty);
            if let (Type::Struct(key), Some(field)) = (&obj_ty, field.as_ref()) {
                if wang_core::checker::is_generic_class_instance_key(key) {
                    return Err("inferred generic classes cannot be mutated through reflection".into());
                }
                if let Ok(idx) = self.struct_field_index(key, field) {
                    // A recovered local spelling is not a checked write
                    // plan for an explicit-only slot or a nominal reference.
                    if let Some((_, ty, _)) = self.program.structs.get(key).and_then(|def| def.fields.get(idx)) {
                        if ty.direct_inline_sum().is_some() {
                            return Err(FieldWrite::explicit_only_error(field));
                        }
                        if matches!(ty, Type::Struct(_)) {
                            return Err(format!("AOT Reflect.FieldSet of reference field `{field}` requires a checked typed field write"));
                        }
                    }
                    let idx_v = builder.ins().iconst(types::I64, idx as i64);
                    self.call_runtime(builder, self.runtime.obj_set, &[obj, idx_v, slot]);
                    return Ok(builder.ins().iconst(types::I8, 1));
                }
            }
            return Ok(builder.ins().iconst(types::I8, 0));
        }
        if name == "Reflect.TypeOf" {
            let ty = args
                .first()
                .map(|arg| self.expr_type(arg.id))
                .transpose()?
                .unwrap_or(Type::Void);
            if let Some(arg) = args.first() {
                let value = self.expr(builder, state, arg)?;
                if let Some(op) = drop_op(&ty) {
                    let live = builder.ins().icmp_imm_s(IntCC::NotEqual, value, 0);
                    let label = match ty {
                        Type::Rc(_) => "rc", Type::Arc(_) => "arc", Type::Weak(_) => "weak",
                        Type::Arena => "arena", _ => "arenaref",
                    };
                    if matches!(arg.kind, ExprKind::Call { .. } | ExprKind::Match { .. }) { self.own(builder, op, value, None); }
                    let tag = self.make_string(builder, label.as_bytes())?;
                    let empty = self.make_string(builder, b"void")?;
                    return Ok(builder.ins().select(live, tag, empty));
                }
            }
            let concrete_sequence = SequenceKind::of(&ty)
                .and_then(|(kind, _)| kind.concrete_name());
            let simple = match ty {
                Type::Struct(key) => key.rsplit("::").next().unwrap_or("").to_string(),
                Type::Bytes => "byte[]".into(),
                Type::MemView => "memview".into(),
                _ => concrete_sequence.unwrap_or("").to_string(),
            };
            return self.make_string(builder, simple.as_bytes());
        }
        if let Some((op, arity)) = direct_builtin_op(name) {
            if args.len() != arity {
                return Err(format!("AOT {name} expects {arity} arguments"));
            }
            for (i, arg) in args.iter().enumerate() {
                if self.expr_type(arg.id)? != Type::Str {
                    return Err(format!("AOT {name} expects a string argument at position {i}"));
                }
            }
            let platform = self.module.isa().triple().operating_system;
            let windows = platform == OperatingSystem::Windows;
            let zero = builder.ins().iconst(types::I64, 0);
            let mut slots = [zero; 3];
            for (i, arg) in args.iter().enumerate() {
                slots[i] = self.expr(builder, state, arg)?;
            }
            self.emit_fail_loc(builder, state)?;
            let symbol = if matches!(op, 217 | 218 | 224) {
                if windows { "wang_win_os" } else { "wang_posix_os" }
            } else {
                if windows { "wang_win_fs" } else { "wang_posix_fs" }
            };
            let dispatch = self.hosted_import(symbol, &[types::I64; 4], &[types::I64])?;
            let op_value = builder.ins().iconst(types::I64, op);
            return self
                .call_runtime(builder, dispatch, &[op_value, slots[0], slots[1], slots[2]])
                .ok_or_else(|| format!("AOT `{name}` returned no value"));
        }
        let syscall = if name == "Sys.FsReadByteBuf" { Some((63, 1)) } else { sys_op(name) };
        if let Some((op, arity)) = syscall {
            let ordered_atomic = wang_core::ir::OrderedAtomicOp::from_builtin(name).is_some();
            let omitted_default_order = ordered_atomic && args.len() + 1 == arity;
            if args.len() != arity && !omitted_default_order {
                return Err(format!("AOT {name} expects {arity} arguments"));
            }
            if name == "Sys.FsWriteByteBufAtomic" {
                if !targets::is_win64_msvc(self.module.isa().triple()) {
                    return Err("AOT atomic byte writes require Win64 MSVC".into());
                }
                if self.expr_type(args[0].id)? != Type::Str || self.expr_type(args[1].id)? != Type::Bytes {
                    return Err("AOT atomic byte writes require a string path and owned bytes".into());
                }
            }
            if name == "Sys.FsReadHexLimited" {
                let target = self.module.isa().triple();
                let posix_desktop = matches!(target.operating_system,
                    OperatingSystem::Darwin(_) | OperatingSystem::MacOSX(_))
                    || (target.operating_system == OperatingSystem::Linux
                        && matches!(target.environment,
                            target_lexicon::Environment::Musl | target_lexicon::Environment::Gnu));
                if !targets::is_win64_msvc(target) && !posix_desktop {
                    return Err("AOT bounded file reads require a supported Windows, macOS or Linux desktop target".into());
                }
                if self.expr_type(args[0].id)? != Type::Str
                    || self.expr_type(args[1].id)? != Type::Int(wang_core::types::IntTy::I64)
                {
                    return Err("AOT bounded file reads require a string path and signed int64 limit".into());
                }
            }
            if name == "Sys.Exec" {
                let argv = self.expr_type(args[1].id)?;
                if self.expr_type(args[0].id)? != Type::Str
                    || !matches!(argv, Type::List(t) | Type::Array(t) if *t == Type::Str)
                    || self.expr_type(args[2].id)? != Type::Str
                {
                    return Err("AOT Sys.Exec expects (string, List<string>, string)".into());
                }
            }
            if name == "Fs.Exists" && self.expr_type(args[0].id)? != Type::Str {
                return Err("AOT Fs.Exists expects a string path".into());
            }
            let platform = self.module.isa().triple().operating_system;
            let windows = platform == OperatingSystem::Windows;
            let zero = builder.ins().iconst(types::I64, 0);
            if wang_core::ir::OrderedAtomicOp::from_builtin(name).is_some() {
                let program = self.program;
                let resolved = program.resolutions.get(call_site.id as usize)
                    .and_then(|res| Call::lower(call_site, res))
                    .ok_or("AOT missing resolved ordered atomic call")?;
                let atomic = wang_core::ir::OrderedAtomicCall::checked(resolved, &program.types)?
                    .ok_or("AOT missing checked ordered atomic call")?;
                let op = atomic.op();
                if op.builtin() != name {
                    return Err("AOT checked ordered atomic builtin mismatch".into());
                }
                let mut values = [zero; 3];
                // Omitted trailing memory order defaults to sequentially
                // consistent, matching the checker/interpreter contract.
                let mut order = self.make_string(builder, b"seq_cst")?;
                for (i, operand) in atomic.operands().iter().enumerate() {
                    let value = self.expr(builder, state, operand)?;
                    let carried = self.coerce_sig_arg(builder, value, types::I64);
                    if i == op.order_index() {
                        order = carried;
                    } else {
                        values[i] = carried;
                    }
                }
                let atomic_symbol = if windows { "wang_win_atomic" } else { "wang_posix_atomic" };
                let dispatch = self.hosted_import(atomic_symbol, &[types::I64; 5], &[types::I64])?;
                let opcode = builder.ins().iconst(types::I64, op.opcode());
                return self
                    .call_runtime(builder, dispatch, &[opcode, values[0], values[1], values[2], order])
                    .ok_or_else(|| format!("AOT `{name}` returned no value"));
            }
            let mut slots = [zero; 3];
            for (i, arg) in args.iter().enumerate() {
                let v = self.expr(builder, state, arg)?;
                if i < slots.len() {
                    slots[i] = self.coerce_sig_arg(builder, v, types::I64);
                }
            }
            // A single switch references every platform feature, so even a
            // clock read used to require file, network and sync imports.
            self.emit_fail_loc(builder, state)?;
            let symbol = match op {
                206..=209 => "wang_frame_codec",
                200..=205 => if windows { "wang_win_server" } else { "wang_posix_server" },
                100..=133 => if windows { "wang_win_sync" } else { "wang_posix_sync" },
                46..=59 | 65 | 66 | 67 | 68 => if windows { "wang_win_net" } else { "wang_posix_net" },
                61 if windows => "wang_win_exec",
                61 if platform == OperatingSystem::Linux => "wang_linux_exec",
                61 if matches!(platform, OperatingSystem::Darwin(_) | OperatingSystem::MacOSX(_)) => "wang_darwin_exec",
                63 if windows => "wang_win_read_buffer",
                64 => if windows { "wang_win_fs" } else { "wang_posix_fs" },
                35..=38 | 40..=45 | 210..=216 => if windows { "wang_win_os" } else { "wang_posix_os" },
                1..=34 | 39 | 60 | 62 | 63 => if windows { "wang_win_fs" } else { "wang_posix_fs" },
                _ => return Err(format!("AOT {name} has no hosted POSIX implementation yet")),
            };
            let dispatch = self.hosted_import(symbol, &[types::I64; 4], &[types::I64])?;
            let op_value = builder.ins().iconst(types::I64, op);
            let result = self
                .call_runtime(builder, dispatch, &[
                    op_value,
                    slots[0],
                    slots[1],
                    slots[2],
                ])
                .ok_or_else(|| format!("AOT `{name}` returned no value"))?;
            return Ok(if name == "Fs.Exists" { self.as_bool(builder, result) } else { result });
        }
        if name == "Sys.OsArgs" || name == "Os.Args" {
            return self
                .call_runtime(builder, self.runtime.os_args, &[])
                .ok_or_else(|| "AOT `sys.os_args` returned no value".to_string());
        }
        if name == "Sys.OsCwd" {
            return self
                .call_runtime(builder, self.runtime.os_cwd, &[])
                .ok_or_else(|| "AOT `sys.os_cwd` returned no value".to_string());
        }
        if name == "Io.ReadLine" {
            return self
                .call_runtime(builder, self.runtime.read_line, &[])
                .ok_or_else(|| "AOT `io.read_line` returned no value".to_string());
        }
        if name == "Io.ReadAllStdin" {
            return self
                .call_runtime(builder, self.runtime.read_all_stdin, &[])
                .ok_or_else(|| "AOT `io.read_all_stdin` returned no value".to_string());
        }
        if name == "Io.ReadChunk" {
            let m = self.expr(builder, state, &args[0])?;
            return self
                .call_runtime(builder, self.runtime.read_stdin_chunk, &[m])
                .ok_or_else(|| "AOT `io.read_chunk` returned no value".to_string());
        }
        if name == "Http.Response" {
            let status = self.expr(builder, state, &args[0])?;
            let content_type = self.expr(builder, state, &args[1])?;
            let body = self.expr(builder, state, &args[2])?;
            return self
                .call_runtime(
                    builder,
                    self.runtime.http_response,
                    &[status, content_type, body],
                )
                .ok_or_else(|| "AOT `http.response` returned no value".to_string());
        }
        if name == "Sys.FsMkdir" {
            let path = self.expr(builder, state, &args[0])?;
            return self
                .call_runtime(builder, self.runtime.fs_mkdir, &[path])
                .ok_or_else(|| "AOT `sys.fs_mkdir` returned no value".to_string());
        }
        if name == "Mock.Set" {
            let key = self.expr(builder, state, &args[0])?;
            let value = self.expr(builder, state, &args[1])?;
            self.call_runtime(builder, self.runtime.mock_set, &[key, value]);
            return Ok(builder.ins().iconst(types::I64, 0));
        }
        if name == "Mock.Get" || name == "Mock.GetI64" || name == "Mock.GetBool" {
            let key = self.expr(builder, state, &args[0])?;
            let out = self
                .call_runtime(builder, self.runtime.mock_get, &[key])
                .ok_or_else(|| "AOT `mock.get` returned no value".to_string())?;
            if name == "Mock.GetBool" {
                return Ok(self.as_bool(builder, out));
            }
            return Ok(out);
        }
        if name == "Mock.Has" {
            let key = self.expr(builder, state, &args[0])?;
            return self
                .call_runtime(builder, self.runtime.mock_has, &[key])
                .ok_or_else(|| "AOT `mock.has` returned no value".to_string());
        }
        if name == "Mock.Clear" {
            self.call_runtime(builder, self.runtime.mock_clear, &[]);
            return Ok(builder.ins().iconst(types::I64, 0));
        }
        if let Some(method) = name.strip_prefix("Json.Order.") {
            use ordered::Input;
            let inputs = state.order_calls.require(call_id, method, args)?;
            if method == "New" {
                return self.call_runtime(builder, self.runtime.map_new, &[])
                    .ok_or_else(|| "AOT Json.Order.New returned no map".into());
            }
            let mut slot = |this: &mut Self, b: &mut FunctionBuilder, i: usize| -> Result<Value, String> {
                let raw = this.expr(b, state, &args[i])?;
                let (encoder, v) = match inputs[i] {
                    Input::Slot | Input::Text => return Ok(raw),
                    Input::Bool => (this.runtime.json_from_bool, this.bool_widen(b, raw)),
                    Input::Integer => (this.runtime.json_from_i64, raw),
                    Input::Float => (this.runtime.json_from_f64, raw),
                };
                this.call_runtime(b, encoder, &[v]).ok_or_else(|| "AOT JSON boxing failed".into())
            };
            let doc = slot(self, builder, 0)?;
            let scalar = match method {
                "Parse" => Some(self.runtime.json_parse),
                "Stringify" => Some(self.runtime.json_stringify),
                "AsI64" => Some(self.runtime.json_as_i64),
                "AsF64" => Some(self.runtime.json_as_f64),
                "AsBool" => Some(self.runtime.json_as_bool),
                _ => None,
            };
            if let Some(func) = scalar {
                let result = self.call_runtime(builder, func, &[doc])
                    .ok_or_else(|| format!("AOT {name} returned no value"))?;
                return Ok(if method == "AsBool" { self.as_bool(builder, result) } else { result });
            }
            let op = match method {
                "Get" => 0, "Has" => 1, "Remove" => 2, "Set" => 3, "Keys" => 4, "AsString" => 5,
                _ => return Err(format!("AOT does not support builtin `{name}` yet")),
            };
            let zero = builder.ins().iconst(types::I64, 0);
            let key = if args.len() > 1 { slot(self, builder, 1)? } else { zero };
            let val = if args.len() > 2 { slot(self, builder, 2)? } else { zero };
            let code = builder.ins().iconst(types::I64, op);
            let result = self.call_runtime(builder, self.runtime.json_order, &[code, doc, key, val])
                .ok_or_else(|| format!("AOT {name} returned no value"))?;
            return Ok(if method == "Has" { self.as_bool(builder, result) } else { result });
        }
        if name == "Json.Parse" {
            let s = self.expr(builder, state, &args[0])?;
            return self
                .call_runtime(builder, self.runtime.json_parse, &[s])
                .ok_or_else(|| "AOT `json.parse` returned no handle".to_string());
        }
        if let Some(method) = name.strip_prefix("Json.") {
            if !matches!(method, "FromString" | "FromI64" | "FromF64" | "FromBool" | "Array" | "Object" | "Null") {
                let receiver = self.expr(builder, state, &args[0])?;
                return self.json_method(builder, state, method, receiver, &args[1..]);
            }
        }
        if name == "Json.FromString" {
            return self.expr(builder, state, &args[0]);
        }
        if name == "Json.FromI64" {
            let v = self.expr(builder, state, &args[0])?;
            return self
                .call_runtime(builder, self.runtime.json_from_i64, &[v])
                .ok_or_else(|| "AOT `json.from_i64` returned no value".to_string());
        }
        if name == "Json.FromBool" {
            let v = self.expr(builder, state, &args[0])?;
            let v = self.bool_widen(builder, v);
            return self
                .call_runtime(builder, self.runtime.json_from_bool, &[v])
                .ok_or_else(|| "AOT `json.from_bool` returned no value".to_string());
        }
        if name == "Json.FromF64" {
            let v = self.expr(builder, state, &args[0])?;
            return self
                .call_runtime(builder, self.runtime.json_from_f64, &[v])
                .ok_or_else(|| "AOT `json.from_f64` returned no value".to_string());
        }
        if matches!(name, "Math.Random" | "Random.Float") {
            if !args.is_empty() {
                return Err(format!("AOT {name} expects no arguments"));
            }
            return self
                .call_runtime(builder, self.runtime.random_f64, &[])
                .ok_or_else(|| format!("AOT {name} returned no value"));
        }
        if name == "Random.Int" {
            let [min_arg, max_arg] = args else {
                return Err("AOT Random.Int expects two arguments".into());
            };
            let min = self.expr(builder, state, min_arg)?;
            let max = self.expr(builder, state, max_arg)?;
            return self
                .call_runtime(builder, self.runtime.random_int, &[min, max])
                .ok_or_else(|| "AOT Random.Int returned no value".to_string());
        }
        if name == "Math.Pi" {
            return Ok(builder.ins().f64const(std::f64::consts::PI));
        }
        if name == "Math.Iabs" {
            let a = self.expr(builder, state, &args[0])?;
            return Ok(builder.ins().iabs(a));
        }
        if matches!(name, "Math.Imin" | "Math.IminI64" | "Math.Imax") {
            let a = self.expr(builder, state, &args[0])?;
            let b = self.expr(builder, state, &args[1])?;
            let cmp = if name == "Math.Imax" { IntCC::SignedGreaterThan } else { IntCC::SignedLessThan };
            let pick_a = builder.ins().icmp(cmp, a, b);
            return Ok(builder.ins().select(pick_a, a, b));
        }
        if name == "Panic" {
            let v = self.expr(builder, state, &args[0])?;
            let hook = if state.fallible_task_frame {
                self.runtime.task_panic_str
            } else {
                self.runtime.panic_str
            };
            self.call_runtime(builder, hook, &[v]);
            self.emit_task_failure_check(builder, state)?;
            return Ok(builder.ins().iconst(types::I64, 0));
        }
        if name == "Len" {
            let [arg] = args else { return Err("AOT Len requires one argument".into()); };
            let value = self.expr(builder, state, arg)?;
            let id = match self.expr_type(arg.id)? {
                Type::Str => self.runtime.str_len,
                Type::List(_) | Type::Array(_) => self.runtime.list_len,
                Type::Map(_, _) => self.runtime.map_len,
                Type::Set(_) => self.runtime.set_len,
                Type::Queue(_) => self.runtime.queue_len,
                Type::Json => return self.json_method(builder, state, "Len", value, &[]),
                other => return Err(format!("AOT Len does not support `{other}`")),
            };
            return self.call_runtime(builder, id, &[value])
                .ok_or_else(|| "AOT Len returned no value".into());
        }
        if name == "ToString" {
            let [arg] = args else {
                return Err("AOT `ToString` requires one argument".into());
            };
            let value = self.expr(builder, state, arg)?;
            let ty = self.expr_type(arg.id)?;
            return self
                .to_string(builder, value, &ty)
                .map_err(|error| format!("`ToString`: {error}"));
        }
        if name == "Json.Array" {
            return self
                .call_runtime(builder, self.runtime.list_new, &[])
                .ok_or_else(|| "AOT json.array returned no handle".to_string());
        }
        if name == "Json.Object" {
            return self
                .call_runtime(builder, self.runtime.map_new, &[])
                .ok_or_else(|| "AOT json.object returned no handle".to_string());
        }
        if let Some(width) = SignedDecimal::builtin(name) {
            let text = self.expr(builder, state, &args[0])?;
            return self.signed_decimal(builder, width, text);
        }
        if name == "ParseF64" {
            if self.self_link_win64 {
                if let [text] = args {
                    if self.expr_type(text.id)? == Type::Str {
                        if let Some(bits) = float_literal::checked_finite_bits(text) {
                            return Ok(builder.ins().f64const(bits));
                        }
                    }
                }
            }
            let s = self.expr(builder, state, &args[0])?;
            return self
                .call_runtime(builder, self.runtime.str_to_f64, &[s])
                .ok_or_else(|| "AOT parse_f64 returned no value".to_string());
        }
        if name == "Yaml.Parse" {
            let s = self.expr(builder, state, &args[0])?;
            return self
                .call_runtime(builder, self.runtime.yaml_parse, &[s])
                .ok_or_else(|| "AOT `yaml.parse` returned no handle".to_string());
        }
        if name == "Yaml.Stringify" {
            let [arg] = args else {
                return Err("AOT Yaml.Stringify expects one argument".into());
            };
            if self.expr_type(arg.id)? != Type::Json {
                return Err("AOT Yaml.Stringify expects a json argument".into());
            }
            let doc = self.expr(builder, state, arg)?;
            self.emit_fail_loc(builder, state)?;
            return self
                .call_runtime(builder, self.runtime.yaml_stringify, &[doc])
                .ok_or_else(|| "AOT `yaml.stringify` returned no value".to_string());
        }
        if name == "Channel.Select" {
            let pair = wang_core::ir::ChannelSelectPair::bind(args, &self.program.types)?;
            let left = self.expr(builder, state, pair.left)?;
            let right = self.expr(builder, state, pair.right)?;
            let result = self.call_runtime(builder, self.runtime.channel_select_pair, &[left, right])
                .ok_or("Channel.Select returned no result")?;
            let refused = builder.ins().icmp_imm_s(IntCC::Equal, result, -1);
            let supported = builder.create_block();
            let merge = builder.create_block();
            builder.ins().brif(refused, merge, &[], supported, &[]);
            builder.switch_to_block(supported);
            // Refused unproven callers never entered the wait or its exit.
            self.emit_cancel_check(builder, state)?;
            builder.ins().jump(merge, &[]);
            builder.switch_to_block(merge);
            let failed = builder.ins().icmp_imm_s(IntCC::SignedLessThan, result, -1);
            let reject = builder.create_block();
            let done = builder.create_block();
            builder.ins().brif(failed, reject, &[], done, &[]);
            builder.switch_to_block(reject);
            self.emit_fail(builder, "cannot observe the checked channel pair")?;
            self.emit_test_failure_check(builder, state)?;
            builder.ins().trap(cranelift_codegen::ir::TrapCode::user(1).expect("valid trap code"));
            builder.switch_to_block(done);
            return Ok(result);
        }
        if name.starts_with("Channel.") {
            let cap = match name {
                "Channel.Create" | "Channel.Buffered" => {
                    let value = args
                        .first()
                        .ok_or_else(|| "AOT `channel.create` requires a capacity".to_string())?;
                    self.expr(builder, state, value)?
                }
                "Channel.Unlimited" => builder.ins().iconst(types::I64, 1_000_000),
                "Channel.Rendezvous" => builder.ins().iconst(types::I64, 1),
                other => return Err(format!("AOT does not support `{}` yet", other)),
            };
            return self
                .call_runtime(builder, self.runtime.channel_create, &[cap])
                .ok_or_else(|| "AOT `channel.create` returned no handle".to_string());
        }
        if name == "Cancel.Token" {
            return self
                .call_runtime(builder, self.runtime.token_new, &[])
                .ok_or_else(|| "AOT `cancel.token` returned no handle".to_string());
        }
        if name == "Time.SleepMs" {
            let value = args
                .first()
                .ok_or_else(|| "AOT `time.sleep_ms` requires a duration".to_string())?;
            let ms = self.expr(builder, state, value)?;
            self.call_runtime(builder, self.runtime.sleep_ms, &[ms]);
            self.emit_cancel_check(builder, state)?;
            return Ok(builder.ins().iconst(types::I64, 0));
        }
        if name == "Thread.YieldNow" {
            return self.lower_thread_yield(builder, args);
        }
        if name == "Thread.Id" {
            return self
                .call_runtime(builder, self.runtime.thread_id, &[])
                .ok_or_else(|| "AOT Thread.Id returned no value".to_string());
        }
        if name == "Thread.AvailableParallelism" {
            return self
                .call_runtime(builder, self.runtime.available_parallelism, &[])
                .ok_or_else(|| "AOT Thread.AvailableParallelism returned no value".to_string());
        }
        if name == "Time.NowMs" {
            return self
                .call_runtime(builder, self.runtime.now_ms, &[])
                .ok_or_else(|| "AOT `time.now_ms` returned no value".to_string());
        }
        if name == "Time.NowUs" {
            return self
                .call_runtime(builder, self.runtime.now_us, &[])
                .ok_or_else(|| "AOT Time.NowUs returned no value".to_string());
        }
        if let Some(value) = self.lower_ordinary_control(builder, state, name, args)? {
            return Ok(value);
        }
        if name == "Task.Join" {
            let [task] = args else { return Err("AOT Task.Join requires one argument".into()); };
            let receiver = self.expr(builder, state, task)?;
            return self.task_method(builder, state, "Join", receiver, &[]);
        }
        if name == "Task.DeadlineFailureCode" {
            let [operand] = args else { return Err("AOT Task.DeadlineFailureCode requires one Task".into()); };
            let task = self.expr(builder, state, operand)?;
            return self.call_runtime(builder, self.runtime.task_deadline_failure_code, &[task])
                .ok_or("Task.DeadlineFailureCode returned no code".into());
        }
        if name == "Task.AfterMs" {
            let [duration] = args else { return Err("AOT Task.AfterMs requires one argument".into()); };
            let ms = self.expr(builder, state, duration)?;
            let task = self.call_runtime(builder, self.runtime.task_after_ms, &[ms])
                .ok_or("Task.AfterMs returned no handle")?;
            let failed = builder.ins().icmp_imm_s(IntCC::Equal, task, 0);
            let reject = builder.create_block();
            let done = builder.create_block();
            builder.ins().brif(failed, reject, &[], done, &[]);
            builder.switch_to_block(reject);
            self.emit_fail(builder, "cannot register deadline Task")?;
            self.emit_test_failure_check(builder, state)?;
            builder.ins().trap(cranelift_codegen::ir::TrapCode::user(1).expect("valid trap code"));
            builder.switch_to_block(done);
            return Ok(task);
        }
        if name == "Task.LaunchResumable" {
            return self.emit_resume_launch(builder, state, args);
        }
        if matches!(name, "Task.Launch" | "Task.LaunchWith" | "Task.LaunchScoped" | "Task.LaunchFallible") {
            let fn_pos = if name == "Task.LaunchWith" { 1 } else { 0 };
            let fn_arg = args
                .get(fn_pos)
                .ok_or_else(|| format!("AOT `{}` requires a named function", name))?;
            let key = self
                .fn_key_of(fn_arg)
                .ok_or_else(|| format!("AOT `{}` requires a named function", name))?;
            let token = if name == "Task.LaunchWith" {
                let token_expr = args
                    .first()
                    .ok_or_else(|| "AOT `task.launch_with` requires a token".to_string())?;
                Some(self.expr(builder, state, token_expr)?)
            } else {
                None
            };
            let launch = match name {
                "Task.LaunchScoped" => TaskLaunch::Scoped,
                "Task.LaunchFallible" => TaskLaunch::Fallible,
                "Task.Launch" => TaskLaunch::Ordinary(Some(fn_arg)),
                _ => TaskLaunch::Ordinary(None),
            };
            return self.emit_task_spawn(builder, state, &key, &args[fn_pos + 1..], token, launch);
        }
        if name.starts_with("Compress.") {
            let op = match name {
                "Compress.GzipBase64" => 0,
                "Compress.GunzipBase64" => 1,
                "Compress.ZlibBase64" => 2,
                "Compress.UnzlibBase64" => 3,
                _ => return Err(format!("AOT does not support `{name}`")),
            };
            let [arg] = args else { return Err(format!("AOT `{name}` requires one argument")); };
            let value = self.expr(builder, state, arg)?;
            let op = builder.ins().iconst(types::I64, op);
            return self.call_runtime(builder, self.runtime.compress, &[op, value])
                .ok_or_else(|| format!("AOT `{name}` returned no value"));
        }
        if name == "Crypto.HexEncode" || name == "Crypto.HexDecode" {
            let Some(arg) = args.first() else {
                return Err(format!("AOT `{}` requires one string argument", name));
            };
            let value = self.expr(builder, state, arg)?;
            let ty = self.expr_type(arg.id)?;
            // Hex encoding consumes the pointer + length ABI shared by strings,
            // byte buffers and views. Decoding still requires text.
            if !matches!(ty, Type::Str)
                && !(name == "Crypto.HexEncode" && matches!(ty, Type::Bytes | Type::MemView)) {
                return Err(format!(
                    "AOT `{}` expects a string argument, got `{}`",
                    name, ty
                ));
            }
            let id = if name == "Crypto.HexEncode" {
                self.runtime.hex_encode
            } else {
                self.runtime.hex_decode
            };
            return self
                .call_runtime(builder, id, &[value])
                .ok_or_else(|| format!("AOT `{}` returned no value", name));
        }
        let fp_extreme = match name {
            "Math.Min" => Some(false),
            "Math.Max" => Some(true),
            _ => None,
        };
        let math_runtime = name.strip_prefix("Math.").and_then(|m| self.runtime.math.get(m)).copied();
        if fp_extreme.is_some() || math_runtime.is_some() {
            let mut operands = Vec::with_capacity(args.len());
            for arg in args {
                let value = self.expr(builder, state, arg)?;
                // Checked literals can already be annotated float while the IR
                // value is still an integer constant. Convert the emitted value.
                let number = if builder.func.dfg.value_type(value) == types::F64 {
                    value
                } else if matches!(self.expr_type(arg.id)?, Type::UInt(_)) {
                    builder.ins().fcvt_from_uint(types::F64, value)
                } else {
                    builder.ins().fcvt_from_sint(types::F64, value)
                };
                operands.push(number);
            }
            if let Some(maximum) = fp_extreme {
                let [left, right] = operands.as_slice() else {
                    return Err(format!("AOT {name} expects two arguments"));
                };
                return Ok(Self::float64_extreme(builder, *left, *right, maximum));
            }
            let id = math_runtime.ok_or("AOT missing scalar math runtime")?;
            if name == "Math.Pow" {
                let [base, power] = operands.as_slice() else {
                    return Err("AOT Math.Pow expects two arguments".into());
                };
                return self.dyadic_float64_pow(builder, id, *base, *power);
            }
            return self.call_runtime(builder, id, &operands)
                .ok_or_else(|| format!("AOT {name} returned no value"));
        }
        if matches!(
            name,
            "Crypto.Sha256"
                | "Crypto.Sha512"
                | "Crypto.Sha1"
                | "Crypto.Sha256Hex"
                | "Crypto.Sha1Hex"
                | "Crypto.Base64Encode"
                | "Crypto.Base64Decode"
        ) {
            let Some(arg) = args.first() else {
                return Err(format!("AOT `{}` requires one argument", name));
            };
            let value = self.expr(builder, state, arg)?;
            let id = match name {
                "Crypto.Sha256" => self.runtime.sha256_text,
                "Crypto.Sha512" => self.runtime.sha512_text,
                "Crypto.Sha1" => self.runtime.sha1_text,
                "Crypto.Sha256Hex" => self.runtime.sha256_bytes,
                "Crypto.Sha1Hex" => self.runtime.sha1_bytes,
                "Crypto.Base64Encode" => self.runtime.b64_encode,
                _ => self.runtime.b64_decode,
            };
            return self
                .call_runtime(builder, id, &[value])
                .ok_or_else(|| format!("AOT `{}` returned no value", name));
        }
        if name == "Crypto.HmacSha256" || name == "Crypto.HmacSha256Hex" {
            let key = self.expr(builder, state, &args[0])?;
            let msg = self.expr(builder, state, &args[1])?;
            let id = if name == "Crypto.HmacSha256Hex" {
                self.runtime.hmac_sha256_hex
            } else {
                self.runtime.hmac_sha256
            };
            return self
                .call_runtime(builder, id, &[key, msg])
                .ok_or_else(|| "AOT `crypto.hmac_sha256` returned no value".to_string());
        }
        if name == "Crypto.Pbkdf2Sha256" || name == "Crypto.Pbkdf2Sha256Hex" {
            let pw = self.expr(builder, state, &args[0])?;
            let salt = self.expr(builder, state, &args[1])?;
            let iters = self.expr(builder, state, &args[2])?;
            let id = if name == "Crypto.Pbkdf2Sha256Hex" {
                self.runtime.pbkdf2_sha256_hex
            } else {
                self.runtime.pbkdf2_sha256
            };
            return self
                .call_runtime(builder, id, &[pw, salt, iters])
                .ok_or_else(|| "AOT `crypto.pbkdf2_sha256_hex` returned no value".to_string());
        }
        if name == "Json.Null" {
            return Ok(builder.ins().iconst(types::I64, 0));
        }
        if name == "Uuid.New" || name == "Uuid.V7" {
            let id = if name == "Uuid.V7" {
                self.runtime.uuid_v7
            } else {
                self.runtime.uuid_new
            };
            return self
                .call_runtime(builder, id, &[])
                .ok_or_else(|| "AOT `uuid.new` returned no value".to_string());
        }
        if name == "Io.Eprintln" && is_win64_msvc(self.module.isa().triple()) {
            let [arg] = args else {
                return Err("AOT `Io.Eprintln` needs one argument".into());
            };
            let ty = self.expr_type(arg.id)?;
            let text_input = ty == Type::Str;
            let scalar = matches!(ty, Type::Bool | Type::Int(_) | Type::UInt(_) | Type::LitInt(_));
            if !text_input && !(self.self_link_win64 && scalar) {
                return Err("AOT `Io.Eprintln` requires text or a checked standalone Win64 integer or bool".into());
            }
            let value = self.expr(builder, state, arg)?;
            let text = if text_input { value } else { self.to_string(builder, value, &ty)? };
            let ptr = self.module.target_config().pointer_type();
            let emit = self.hosted_import("wang_eprintln_str", &[ptr], &[])?;
            self.call_runtime(builder, emit, &[text]);
            if text_input {
                self.release_scalar_text_input(builder, state, arg, text)?;
            } else {
                // The sink borrows the exact formatted bytes for this call.
                // Scalar formatting owns its result; release it after writing.
                self.free_rt(builder, text);
            }
            return Ok(builder.ins().iconst(types::I64, 0));
        }
        let (println, supported) = match name {
            "Io.Println" => (true, true),
            "Io.Print" => (false, true),
            _ => (false, false),
        };
        if !supported {
            return Err(format!("AOT does not support builtin `{}` yet", name));
        }
        if args.is_empty() {
            return Err(format!("AOT `{}` needs one argument", name));
        }
        if args.len() != 1 {
            return Err(format!("AOT `{}` takes one argument", name));
        }
        let value = self.expr(builder, state, &args[0])?;
        let ty = self.expr_type(args[0].id)?;
        let sequence = matches!(&ty, Type::Array(_) | Type::List(_) | Type::ReadOnlyList(_));
        let unsigned_text = matches!(ty, Type::UInt(wang_core::types::UIntTy::U64));
        let owned_text = sequence || unsigned_text || BufferText::for_type(&ty).is_some();
        let func = match (&ty, println) {
            (_, true) if owned_text => self.runtime.println_str,
            (_, false) if owned_text => self.runtime.print_str,
            (Type::Str | Type::Json | Type::Int32x4, true) => self.runtime.println_str,
            (Type::Str | Type::Json | Type::Int32x4, false) => self.runtime.print_str,
            (Type::Float(_) | Type::LitFloat(_), true) => self.runtime.println_float,
            (Type::Float(_) | Type::LitFloat(_), false) => self.runtime.print_float,
            (Type::Bool, true) => self.runtime.println_bool,
            (Type::Bool, false) => self.runtime.print_bool,
            (Type::Int(_) | Type::UInt(_) | Type::LitInt(_) | Type::Enum(_), true) => self.runtime.println_int,
            (Type::Int(_) | Type::UInt(_) | Type::LitInt(_) | Type::Enum(_), false) => self.runtime.print_int,
            _ => {
                return Err(format!(
                    "AOT `{}` does not support argument type `{}`",
                    name, ty
                ))
            }
        };
        let value = if matches!(ty, Type::Bool) {
            self.bool_widen(builder, value)
        } else if owned_text || matches!(ty, Type::Json | Type::Int32x4) {
            self.to_string(builder, value, &ty)?
        } else {
            value
        };
        let callee = self.runtime_ref(func, builder.func);
        builder.ins().call(callee, &[value]);
        if ty == Type::Int32x4 || owned_text {
            self.free_rt(builder, value);
        }
        Ok(builder.ins().iconst(types::I64, 0))
    }

    fn checked_class_equality(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        site: &Expr,
    ) -> Result<Option<Value>, String> {
        if !is_win64_msvc(self.module.isa().triple()) {
            return Ok(None);
        }
        let program = self.program;
        let Some(plan) = ClassEqualityPlan::lower(program, site)? else {
            return Ok(None);
        };
        // Evaluate both operands exactly once, in source order. Do not
        // read slots until both checked constructor identities agree with
        // actual SSA definitions in this function.
        let [(left, left_origin), (right, right_origin)] = plan.operands();
        let lhs = self.expr(builder, state, left)?;
        let rhs = self.expr(builder, state, right)?;
        for (expr, value, origin) in [(left, lhs, left_origin), (right, rhs, right_origin)] {
            if state.emitted_class_constructor(builder, expr, value) != Some(origin) {
                return Err(CLASS_EQUALITY_ERROR.into());
            }
        }

        let distinct = builder.create_block();
        let done = builder.create_block();
        builder.append_block_param(done, types::I8);
        let alias_equal = builder.ins().iconst(types::I8, i64::from(plan.result(true)));
        let same = builder.ins().icmp(IntCC::Equal, lhs, rhs);
        builder.ins().brif(same, done, &[BlockArg::Value(alias_equal)], distinct, &[]);

        builder.switch_to_block(distinct);
        let mut equal = builder.ins().iconst(types::I8, 1);
        for (index, _, kind) in plan.fields() {
            let slot = builder.ins().iconst(types::I64, index as i64);
            let left = self.call_runtime(builder, self.runtime.obj_get, &[lhs, slot])
                .ok_or("AOT class equality missing left slot")?;
            let right = self.call_runtime(builder, self.runtime.obj_get, &[rhs, slot])
                .ok_or("AOT class equality missing right slot")?;
            let (left, right) = match kind {
                ClassEqualityField::Int32 => (
                    builder.ins().ireduce(types::I32, left),
                    builder.ins().ireduce(types::I32, right),
                ),
                ClassEqualityField::Bool => (
                    self.value_from_slot(builder, left, &Type::Bool),
                    self.value_from_slot(builder, right, &Type::Bool),
                ),
                // The shared plan has proved a regular enum from this class's
                // exact nominal declaration. Discriminants occupy the whole
                // signed I64 slot, including values whose low 32 bits agree.
                ClassEqualityField::EnumI64 => (left, right),
            };
            let same = builder.ins().icmp(IntCC::Equal, left, right);
            equal = builder.ins().band(equal, same);
        }
        let result = if plan.result(true) { equal } else {
            builder.ins().icmp_imm_s(IntCC::Equal, equal, 0)
        };
        builder.ins().jump(done, &[BlockArg::Value(result)]);
        builder.switch_to_block(done);
        Ok(Some(builder.block_params(done)[0]))
    }

    fn binary(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
        lhs: Value,
        lhs_ty: &Type,
        op: BinOp,
        rhs: Value,
        rhs_ty: &Type,
        inplace: bool,
    ) -> Result<Value, String> {
        if matches!(op, BinOp::Eq | BinOp::Ne) && is_win64_msvc(self.module.isa().triple())
            && [lhs_ty, rhs_ty].into_iter().any(|ty| {
                matches!(ty, Type::Struct(key)
                    if self.program.structs.get(key).is_some_and(|def| !def.is_value))
            })
        {
            return Err(CLASS_EQUALITY_ERROR.into());
        }
        if let Some(plan) = SequenceEqualityPlan::lower(op, lhs_ty, rhs_ty)
            .map_err(|err| format!("AOT {err}"))?
        {
            return self.sequence_equality(builder, state, lhs, rhs, plan);
        }
        if let Some(plan) = wang_core::ir::set_equality::SetEqualityPlan::lower(op, lhs_ty, rhs_ty)? {
            return self.set_equality(builder, lhs, rhs, plan);
        }
        if let Some(plan) = wang_core::ir::QueueEqualityPlan::lower(op, lhs_ty, rhs_ty)? {
            let tag = builder.ins().iconst(types::I64, Self::slot_tag(plan.element()));
            let equal = self.call_runtime(builder, self.runtime.queue_equal, &[lhs, rhs, tag])
                .ok_or("AOT queue equality returned no flag")?;
            let cc = if plan.result(true) { IntCC::NotEqual } else { IntCC::Equal };
            return Ok(builder.ins().icmp_imm_s(cc, equal, 0));
        }
        if self.is_value_type(lhs_ty) || self.is_value_type(rhs_ty) {
            return Err("AOT does not support binary operators on value structs".into());
        }
        if let Some(layout) = lhs_ty.direct_inline_sum().filter(|layout| layout.float_option().is_some())
            .or_else(|| rhs_ty.direct_inline_sum().filter(|layout| layout.float_option().is_some()))
        {
            if lhs_ty != rhs_ty || !matches!(op, BinOp::Eq | BinOp::Ne) {
                return Err("AOT floating Option only supports same-width equality".into());
            }
            return inline_sum::compare_float_option(builder, layout, lhs, rhs, op == BinOp::Eq);
        }
        if let Some(layout) = lhs_ty.direct_inline_sum().filter(|layout| layout.is_float32_result())
            .or_else(|| rhs_ty.direct_inline_sum().filter(|layout| layout.is_float32_result()))
        {
            if lhs_ty != rhs_ty || !matches!(op, BinOp::Eq | BinOp::Ne) {
                return Err("AOT binary32 Result only supports same-layout equality".into());
            }
            return inline_sum::compare_float32_result(builder, layout, lhs, rhs, op == BinOp::Eq);
        }
        if inline_sum::uses_split_carrier(lhs_ty) || inline_sum::uses_split_carrier(rhs_ty) {
            if lhs_ty != rhs_ty || !matches!(op, BinOp::Eq | BinOp::Ne) {
                return Err("AOT split inline sums only support same-shape equality".into());
            }
            return Ok(inline_sum::compare_split(builder, lhs, rhs, op == BinOp::Eq));
        }
        if *lhs_ty == Type::Float32x4 || *rhs_ty == Type::Float32x4 {
            return Err("AOT float32x4 arithmetic requires a checked SIMD operation; compare individual lanes".into());
        }
        if *lhs_ty == Type::Int32x4 || *rhs_ty == Type::Int32x4 {
            if lhs_ty != rhs_ty || !matches!(op, BinOp::Eq | BinOp::Ne) {
                return Err("AOT int32x4 only supports == and !=; use Simd for arithmetic".into());
            }
            let mask = builder.ins().icmp(IntCC::Equal, lhs, rhs);
            let equal = builder.ins().vall_true(mask);
            return Ok(if op == BinOp::Eq { equal } else { builder.ins().icmp_imm_s(IntCC::Equal, equal, 0) });
        }
        if matches!(lhs_ty, Type::Json) && matches!(rhs_ty, Type::Json) && matches!(op, BinOp::Eq | BinOp::Ne) {
            let eq = self.call_runtime(builder, self.runtime.json_equal, &[lhs, rhs])
                .ok_or_else(|| "AOT JSON comparison returned no value".to_string())?;
            let cc = if op == BinOp::Eq { IntCC::NotEqual } else { IntCC::Equal };
            return Ok(builder.ins().icmp_imm_s(cc, eq, 0));
        }
        if matches!(lhs_ty, Type::Bytes | Type::MemView) && matches!(rhs_ty, Type::Bytes | Type::MemView)
            && matches!(op, BinOp::Eq | BinOp::Ne) {
            return self.string_binary(builder, lhs, op, rhs, false);
        }
        // Stored booleans occupy an ABI slot; boolean literals are I8.
        let (lhs, rhs) = if matches!(lhs_ty, Type::Bool) && matches!(rhs_ty, Type::Bool) {
            (self.as_bool(builder, lhs), self.as_bool(builder, rhs))
        } else {
            (lhs, rhs)
        };
        if matches!(lhs_ty, Type::Str) {
            return self.string_binary(builder, lhs, op, rhs, inplace);
        }
        if matches!(lhs_ty, Type::Float(_) | Type::LitFloat(_)) {
            if let Some(relation) = FloatRelation::lower(op) {
                let condition = match relation {
                    FloatRelation::Equal => FloatCC::Equal,
                    FloatRelation::NotEqual => FloatCC::NotEqual,
                    FloatRelation::Less => FloatCC::LessThan,
                    FloatRelation::LessEqual => FloatCC::LessThanOrEqual,
                    FloatRelation::Greater => FloatCC::GreaterThan,
                    FloatRelation::GreaterEqual => FloatCC::GreaterThanOrEqual,
                };
                if let Some(trap) = relation.unordered_trap() {
                    let unordered = builder.ins().fcmp(FloatCC::Unordered, lhs, rhs);
                    return self.numeric_guard(builder, state, unordered, trap, types::I8, |builder| {
                        builder.ins().fcmp(condition, lhs, rhs)
                    });
                }
                return Ok(builder.ins().fcmp(condition, lhs, rhs));
            }
            return Ok(match op {
                BinOp::Add => builder.ins().fadd(lhs, rhs),
                BinOp::Sub => builder.ins().fsub(lhs, rhs),
                BinOp::Mul => builder.ins().fmul(lhs, rhs),
                BinOp::Div => builder.ins().fdiv(lhs, rhs),
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    unreachable!("float relation already lowered")
                }
                BinOp::Mod => self
                    .call_runtime(builder, self.runtime.float_rem, &[lhs, rhs])
                    .ok_or("AOT float remainder returned no value")?,
                BinOp::And | BinOp::Or => {
                    return Err("AOT boolean operators need bool operands".to_string())
                }
            });
        }
        let unsigned = matches!(lhs_ty, Type::UInt(_));
        if let Some(division) = Division::lower(op, unsigned) {
            return self.integer_divrem(builder, state, lhs, rhs, division);
        }
        Ok(match op {
            BinOp::Add => builder.ins().iadd(lhs, rhs),
            BinOp::Sub => builder.ins().isub(lhs, rhs),
            BinOp::Mul => builder.ins().imul(lhs, rhs),
            BinOp::Div | BinOp::Mod => unreachable!("integer division already lowered"),
            BinOp::Eq => builder.ins().icmp(IntCC::Equal, lhs, rhs),
            BinOp::Ne => builder.ins().icmp(IntCC::NotEqual, lhs, rhs),
            BinOp::Lt if unsigned => builder.ins().icmp(IntCC::UnsignedLessThan, lhs, rhs),
            BinOp::Le if unsigned => builder.ins().icmp(IntCC::UnsignedLessThanOrEqual, lhs, rhs),
            BinOp::Gt if unsigned => builder.ins().icmp(IntCC::UnsignedGreaterThan, lhs, rhs),
            BinOp::Ge if unsigned => builder.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, lhs, rhs),
            BinOp::Lt => builder.ins().icmp(IntCC::SignedLessThan, lhs, rhs),
            BinOp::Le => builder.ins().icmp(IntCC::SignedLessThanOrEqual, lhs, rhs),
            BinOp::Gt => builder.ins().icmp(IntCC::SignedGreaterThan, lhs, rhs),
            BinOp::Ge => builder
                .ins()
                .icmp(IntCC::SignedGreaterThanOrEqual, lhs, rhs),
            BinOp::And => builder.ins().band(lhs, rhs),
            BinOp::Or => builder.ins().bor(lhs, rhs),
        })
    }

    // Both native lanes need the checked VM rule, independent of a C math
    // wrapper: ignore a single NaN, preserve signed zero by min/max order.
    // When both are NaN the old freestanding helper selects rhs. Wang's
    // Math.Float64ToBits canonicalizes either NaN, not its input payload.
    fn float64_extreme(
        builder: &mut FunctionBuilder, lhs: Value, rhs: Value, maximum: bool,
    ) -> Value {
        let relation = if maximum { FloatCC::GreaterThan } else { FloatCC::LessThan };
        let choose_lhs = builder.ins().fcmp(relation, lhs, rhs);
        let ordered = builder.ins().select(choose_lhs, lhs, rhs);

        let zero = builder.ins().f64const(0.0);
        let lhs_zero = builder.ins().fcmp(FloatCC::Equal, lhs, zero);
        let rhs_zero = builder.ins().fcmp(FloatCC::Equal, rhs, zero);
        let both_zero = builder.ins().band(lhs_zero, rhs_zero);
        let a = builder.ins().bitcast(types::I64, MemFlagsData::new(), lhs);
        let b = builder.ins().bitcast(types::I64, MemFlagsData::new(), rhs);
        let sign = if maximum { builder.ins().band(a, b) } else { builder.ins().bor(a, b) };
        let merged_zero = builder.ins().bitcast(types::F64, MemFlagsData::new(), sign);
        let numbers = builder.ins().select(both_zero, merged_zero, ordered);

        let rhs_nan = builder.ins().fcmp(FloatCC::Unordered, rhs, rhs);
        let lhs_nan = builder.ins().fcmp(FloatCC::Unordered, lhs, lhs);
        let with_rhs_nan = builder.ins().select(rhs_nan, lhs, numbers);
        builder.ins().select(lhs_nan, rhs, with_rhs_nan)
    }

    fn sequence_equality(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
        lhs: Value,
        rhs: Value,
        plan: SequenceEqualityPlan<'_>,
    ) -> Result<Value, String> {
        let distinct = builder.create_block();
        let lengths = builder.create_block();
        let header = builder.create_block();
        let slot = builder.create_block();
        let done = builder.create_block();
        builder.append_block_param(header, types::I64);
        builder.append_block_param(done, types::I8);
        let equal = builder.ins().iconst(types::I8, i64::from(plan.result(true)));
        let different = builder.ins().iconst(types::I8, i64::from(plan.result(false)));

        // Both operands already ran. Identity equality applies even when an
        // aliased sequence contains NaN, as in the VM's Rc shortcut.
        let same = builder.ins().icmp(IntCC::Equal, lhs, rhs);
        builder.ins().brif(same, done, &[BlockArg::Value(equal)], distinct, &[]);

        builder.switch_to_block(distinct);
        let lhs_valid = builder.ins().icmp_imm_s(IntCC::NotEqual, lhs, 0);
        let rhs_valid = builder.ins().icmp_imm_s(IntCC::NotEqual, rhs, 0);
        let both_valid = builder.ins().band(lhs_valid, rhs_valid);
        builder.ins().brif(both_valid, lengths, &[], done, &[BlockArg::Value(different)]);

        builder.switch_to_block(lengths);
        let len = self.call_runtime(builder, self.runtime.list_len, &[lhs])
            .ok_or("AOT list_len returned no length")?;
        let other_len = self.call_runtime(builder, self.runtime.list_len, &[rhs])
            .ok_or("AOT list_len returned no length")?;
        let same_len = builder.ins().icmp(IntCC::Equal, len, other_len);
        let zero = builder.ins().iconst(types::I64, 0);
        builder.ins().brif(same_len, header, &[BlockArg::Value(zero)], done, &[BlockArg::Value(different)]);

        builder.switch_to_block(header);
        let index = builder.block_params(header)[0];
        let end = builder.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, index, len);
        builder.ins().brif(end, done, &[BlockArg::Value(equal)], slot, &[]);

        builder.switch_to_block(slot);
        let item = plan.item();
        let same_item = if matches!(item, SequenceEqualityItem::BeyondDepthLimit) {
            // VM equality stops before reading the next node.
            builder.ins().iconst(types::I8, 0)
        } else {
            let a = self.call_runtime(builder, self.runtime.list_get, &[lhs, index])
                .ok_or("AOT list_get returned no slot")?;
            let b = self.call_runtime(builder, self.runtime.list_get, &[rhs, index])
                .ok_or("AOT list_get returned no slot")?;
            match item {
                SequenceEqualityItem::Nested(child) => {
                    self.sequence_equality(builder, state, a, b, child)?
                }
                SequenceEqualityItem::Scalar(ty) => {
                    let (a, b) = if matches!(ty, Type::Float(_)) {
                        // Float slots hold the bits of the binary64 carrier,
                        // even for float32. Decode before scalar IEEE equality.
                        (
                            builder.ins().bitcast(types::F64, MemFlagsData::new(), a),
                            builder.ins().bitcast(types::F64, MemFlagsData::new(), b),
                        )
                    } else {
                        (
                            self.value_from_slot(builder, a, ty),
                            self.value_from_slot(builder, b, ty),
                        )
                    };
                    self.binary(builder, state, a, ty, BinOp::Eq, b, ty, false)?
                }
                SequenceEqualityItem::BeyondDepthLimit => unreachable!("handled before slot reads"),
            }
        };
        let next = builder.ins().iadd_imm_s(index, 1);
        builder.ins().brif(same_item, header, &[BlockArg::Value(next)], done, &[BlockArg::Value(different)]);

        builder.switch_to_block(done);
        Ok(builder.block_params(done)[0])
    }

    fn append_string(
        &mut self,
        builder: &mut FunctionBuilder,
        lhs: Value,
        rhs: Value,
        flag: Option<Variable>,
    ) -> Result<Value, String> {
        let Some(flag) = flag else {
            return self.string_binary(builder, lhs, BinOp::Add, rhs, false);
        };
        let unique = builder.use_var(flag);
        let owned = builder.create_block();
        let shared = builder.create_block();
        let end = builder.create_block();
        builder.append_block_param(end, builder.func.dfg.value_type(lhs));
        builder.ins().brif(unique, owned, &[], shared, &[]);
        for (block, inplace) in [(owned, true), (shared, false)] {
            builder.switch_to_block(block);
            let result = self.string_binary(builder, lhs, BinOp::Add, rhs, inplace)?;
            builder.ins().jump(end, &[BlockArg::Value(result)]);
        }
        builder.switch_to_block(end);
        Ok(builder.block_params(end)[0])
    }

    fn string_binary(
        &mut self,
        builder: &mut FunctionBuilder,
        lhs: Value,
        op: BinOp,
        rhs: Value,
        inplace: bool,
    ) -> Result<Value, String> {
        match op {
            BinOp::Add => {
                let callee = self.runtime_ref(
                    if inplace { self.runtime.str_concat } else { self.runtime.str_concat_imm },
                    builder.func,
                );
                let call = builder.ins().call(callee, &[lhs, rhs]);
                Ok(builder.inst_results(call)[0])
            }
            BinOp::Eq | BinOp::Ne => {
                let callee = self.runtime_ref(self.runtime.str_eq, builder.func);
                let call = builder.ins().call(callee, &[lhs, rhs]);
                let eq = builder.inst_results(call)[0];
                if op == BinOp::Ne {
                    Ok(builder.ins().icmp_imm_s(IntCC::Equal, eq, 0))
                } else {
                    Ok(builder.ins().icmp_imm_s(IntCC::NotEqual, eq, 0))
                }
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let callee = self.runtime_ref(self.runtime.str_cmp, builder.func);
                let call = builder.ins().call(callee, &[lhs, rhs]);
                let cmp = builder.inst_results(call)[0];
                Ok(match op {
                    BinOp::Lt => builder.ins().icmp_imm_s(IntCC::SignedLessThan, cmp, 0),
                    BinOp::Le => builder
                        .ins()
                        .icmp_imm_s(IntCC::SignedLessThanOrEqual, cmp, 0),
                    BinOp::Gt => builder.ins().icmp_imm_s(IntCC::SignedGreaterThan, cmp, 0),
                    BinOp::Ge => builder
                        .ins()
                        .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, cmp, 0),
                    _ => unreachable!(),
                })
            }
            _ => Err("AOT strings only support + and comparisons".to_string()),
        }
    }

    fn integer_divrem(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
        lhs: Value,
        rhs: Value,
        plan: Division,
    ) -> Result<Value, String> {
        let zero = builder.ins().icmp_imm_s(IntCC::Equal, rhs, 0);
        self.numeric_guard(builder, state, zero, plan.zero_trap(), types::I64, |builder| {
            let rhs = if let Some(repair) = plan.repair() {
                let min = builder.ins().icmp_imm_s(IntCC::Equal, lhs, repair.dividend);
                let neg_one = builder.ins().icmp_imm_s(IntCC::Equal, rhs, repair.divisor);
                let overflow = builder.ins().band(min, neg_one);
                let replacement = builder.ins().iconst(types::I64, repair.replacement);
                builder.ins().select(overflow, replacement, rhs)
            } else {
                rhs
            };
            match (plan.result, plan.unsigned) {
                (DivisionResult::Quotient, true) => builder.ins().udiv(lhs, rhs),
                (DivisionResult::Remainder, true) => builder.ins().urem(lhs, rhs),
                (DivisionResult::Quotient, false) => builder.ins().sdiv(lhs, rhs),
                (DivisionResult::Remainder, false) => builder.ins().srem(lhs, rhs),
            }
        })
    }

    /// Compile-time source location for the currently lowering expression.
    /// The native label is portable. Line numbers still come from the checked source.
    fn trap_source_location(&self, state: &FnState) -> Option<(&str, usize)> {
        let module = state.source_module?;
        let span = state.current_span?;
        let module = self.program.modules.get(module)?;
        let (line, _col) = module.source.line_col(span.start);
        Some((self.trap_labels.get(module.id)?.as_str(), line))
    }

    /// Render a native trap diagnostic with the stable code and, when the
    /// compile-time module/span are available, a `file:line` prefix.
    fn trap_message(&self, state: &FnState, code: &str, message: &str) -> String {
        match self.trap_source_location(state) {
            Some((path, line)) => format!("[{code}] {path}:{line}: {message}"),
            None => format!("[{code}] {message}"),
        }
    }

    /// Record the compile-time `file:line` in the runtime fail-location slot
    /// just before a trapping-capable C helper call. The C helper forwards to
    /// `wang_fail`, which interpolates this location into the diagnostic.
    fn emit_fail_loc(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
    ) -> Result<(), String> {
        let Some((path, line)) = self.trap_source_location(state) else {
            return Ok(());
        };
        let loc = format!("{path}:{line}");
        let ptr = self.make_c_str(builder, loc.as_bytes())?;
        let len = builder
            .ins()
            .iconst(self.module.target_config().pointer_type(), loc.len() as i64);
        self.call_runtime(builder, self.runtime.fail_loc, &[ptr, len]);
        Ok(())
    }

    fn numeric_guard(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
        invalid: Value,
        trap: NumericTrap,
        result_type: ClType,
        valid_value: impl FnOnce(&mut FunctionBuilder) -> Value,
    ) -> Result<Value, String> {
        let error = builder.create_block();
        let valid = builder.create_block();
        let end = builder.create_block();
        builder.append_block_param(end, result_type);
        builder.ins().brif(invalid, error, &[], valid, &[]);

        builder.switch_to_block(error);
        // Mirror the VM CLI diagnostic: `[E_TRAP_*] file:line: <message>`.
        // The stable code is shared with wang-core so native and VM traps
        // agree on the label; the location is resolved at compile time.
        let message = self.trap_message(state, trap.diagnostic_code(), trap.message());
        // Task panics keep the host-visible plain message contract; top-level
        // traps carry the stable code and compile-time location.
        self.emit_checked_task_failure(builder, state, trap.message())?;
        // The numeric message already owns its source label, including when
        // the native test harness records it verbatim. Do not let a previous
        // successful helper prepend its stale location to this failure.
        let no_path = builder.ins().iconst(self.module.target_config().pointer_type(), 0);
        let no_length = builder.ins().iconst(types::I64, 0);
        self.call_runtime(builder, self.runtime.fail_loc, &[no_path, no_length]);
        self.emit_fail(builder, &message)?;
        if state.terminal_scalar_numeric {
            // Only the closed, standalone scalar-loop plan sets this bit.
            // Its runtime fail hook exits the process. Defend that boundary
            // even if the hook unexpectedly returns: no typed placeholder,
            // later operand, successful return, or loop latch may run.
            debug_assert!(!self.test_mode && !state.fallible_task_frame && state.drops.is_empty());
            builder.ins().trap(cranelift_codegen::ir::TrapCode::user(1).expect("valid trap code"));
        } else {
            self.emit_test_failure_check(builder, state)?;
            // A runtime hook must never fall through to the trapping operation.
            let fallback = zero_value(builder, result_type);
            builder.ins().jump(end, &[BlockArg::Value(fallback)]);
        }

        builder.switch_to_block(valid);
        let result = valid_value(builder);
        builder.ins().jump(end, &[BlockArg::Value(result)]);
        builder.switch_to_block(end);
        Ok(builder.block_params(end)[0])
    }

    fn emit_checked_task_failure(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
        message: &str,
    ) -> Result<(), String> {
        if state.fallible_task_frame {
            // A helper can also be called from main or an ordinary worker.
            // Only the currently running opt-in task may take the cleanup edge.
            let ptr = self.make_c_str(builder, message.as_bytes())?;
            let len = builder.ins().iconst(types::I64, message.len() as i64);
            let recorded = self.call_runtime(builder, self.runtime.task_record_panic, &[ptr, len])
                .ok_or("AOT task panic status returned no value")?;
            let exit = state.cancel_block.expect("fallible task frame must have an exit block");
            self.emit_task_exit_edge(builder, state, exit, recorded);
        }
        Ok(())
    }

    fn logical(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        left: &Expr,
        right: &Expr,
        stop_on: bool,
    ) -> Result<Value, String> {
        let lhs = self.expr(builder, state, left)?;
        let lhs = self.as_bool(builder, lhs);
        let rhs_block = builder.create_block();
        let end_block = builder.create_block();
        builder.append_block_param(end_block, types::I8);
        if !stop_on {
            builder
                .ins()
                .brif(lhs, rhs_block, &[], end_block, &[BlockArg::Value(lhs)]);
        } else {
            builder
                .ins()
                .brif(lhs, end_block, &[BlockArg::Value(lhs)], rhs_block, &[]);
        }
        builder.switch_to_block(rhs_block);
        let rhs = self.expr(builder, state, right)?;
        let rhs = self.as_bool(builder, rhs);
        builder.ins().jump(end_block, &[BlockArg::Value(rhs)]);
        builder.switch_to_block(end_block);
        Ok(builder.block_params(end_block)[0])
    }

    fn cast(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &FnState,
        cast: &Expr,
        value: Value,
        from: &Type,
        to: &Type,
    ) -> Result<Value, String> {
        match (from, to) {
            (Type::Float32x4, Type::Float32x4) => Ok(value),
            // A typed channel is still the same handle after identity or
            // one-way erasure. An erased input never reaches a typed slot.
            (Type::Channel(_), _) if from == to || matches!(to, Type::Any) => Ok(value),
            (Type::InlineSum(_), _) if from == to => Ok(value),
            (Type::Enum(a), Type::Enum(b)) if a == b => Ok(value),
            (_, Type::Float(_) | Type::LitFloat(_)) => match from {
                Type::Float(_) | Type::LitFloat(_) => Ok(value),
                Type::UInt(_) => Ok(builder.ins().fcvt_from_uint(types::F64, value)),
                Type::Int(_) | Type::LitInt(_) => {
                    Ok(builder.ins().fcvt_from_sint(types::F64, value))
                }
                Type::Bool => {
                    let wide = self.bool_widen(builder, value);
                    Ok(builder.ins().fcvt_from_sint(types::F64, wide))
                }
                _ => Err("AOT cannot cast this value to float".to_string()),
            },
            (Type::Any, Type::Int(_) | Type::UInt(_)) => {
                state.recover_integer_literal(self.program, cast, value, to)
            }
            (_, Type::Int(_) | Type::UInt(_) | Type::LitInt(_)) => match from {
                Type::Float(_) | Type::LitFloat(_) => {
                    // Saturating, never trapping. The interpreter's
                    // `float as int` follows IEEE "convert with saturation":
                    // NaN -> 0, +/-inf and out-of-range -> i64::MIN /
                    // i64::MAX. The trapping `fcvt_to_sint` instead raised
                    // a fault the moment a cast saw a NaN (bloom's
                    // `m as int64` divides 0/0 when math.log is stubbed),
                    // taking the whole process down with 0xC00000FD before a
                    // single test line reached stdout.
                    Ok(if matches!(to, Type::UInt(_)) {
                        builder.ins().fcvt_to_uint_sat(types::I64, value)
                    } else {
                        builder.ins().fcvt_to_sint_sat(types::I64, value)
                    })
                }
                Type::Bool => Err("AOT missing checked boolean-to-integer conversion".into()),
                Type::Int(_) | Type::UInt(_) | Type::LitInt(_) => Ok(value),
                _ => Err("AOT cannot cast this value to int".to_string()),
            },
            (_, Type::Bool) => match from {
                Type::Bool => Ok(value),
                Type::Int(_)
                | Type::UInt(_)
                | Type::LitInt(_)
                | Type::Float(_)
                | Type::LitFloat(_) => Ok(builder.ins().icmp_imm_s(IntCC::NotEqual, value, 0)),
                _ => Err("AOT cannot cast this value to bool".to_string()),
            },
            (Type::Any, Type::Str) if state.literal_strings.contains(&value) => Ok(value),
            (Type::Any, Type::Str) => Err(ANY_STRING_ERROR.into()),
            (Type::Any, Type::Struct(target)) => {
                // Resolve the written name in its own checked module, never by
                // scanning display names or inspecting the erased runtime word.
                let ExprKind::Cast { ty, .. } = &cast.kind else {
                    return Err(ANY_CLASS_ERROR.into());
                };
                let wang_core::ast::TypeRefKind::Named { module, name, args } = &ty.kind else {
                    return Err(ANY_CLASS_ERROR.into());
                };
                if !args.is_empty() { return Err(ANY_CLASS_ERROR.into()); }
                let owner = state.source_module.ok_or(ANY_CLASS_ERROR)?;
                let module_id = match module {
                    Some(alias) => *self.program.modules.get(owner)
                        .and_then(|m| m.aliases.get(alias)).ok_or(ANY_CLASS_ERROR)?,
                    None => owner,
                };
                let written = format!("m{module_id}::{name}");
                prove_any_class(self.program, state.class_origins.get(&value).map(String::as_str),
                    &written, target)?;
                Ok(value)
            }
            (Type::Any, Type::Float(_) | Type::LitFloat(_)) => Ok(value),
            (Type::Any, Type::Bool) => Ok(self.as_bool(builder, value)),
            _ => Err("AOT does not support this cast".to_string()),
        }
    }

    fn string_value(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        plan: TextPlan<'_>,
    ) -> Result<Value, String> {
        let mut acc: Option<Value> = None;
        for operand in plan.operands() {
            let (part, part_temp) = match operand {
                TextOperand::Literal(text) => (self.make_string(builder, text.as_bytes())?, true),
                TextOperand::Display(expr) => {
                    let value = self.eval_after_text(builder, state, expr, acc)?;
                    let ty = self.expr_type(expr.id)?;
                    if matches!(ty, Type::Str) {
                        // Existing variables/parameters stay borrowed. A
                        // checked fresh operand transfers its native receipt
                        // to this interpolation, including a one-part template.
                        (value, self.take_materialized_text(state, expr, value))
                    } else {
                        (self.to_string(builder, value, &ty)?, true)
                    }
                }
            };
            // A leading string interpolation may be a borrowed reference.
            // Copy it before treating the accumulator as a fresh temporary,
            // even for a one-segment expression such as "{name}".
            if acc.is_none() && !part_temp {
                acc = Some(self.make_string(builder, b"")?);
            }
            acc = Some(match acc {
                None => part,
                Some(previous) => {
                    let callee = self.runtime_ref(self.runtime.str_concat_imm, builder.func);
                    let call = builder.ins().call(callee, &[previous, part]);
                    let result = builder.inst_results(call)[0];
                    // Release only this lowering's own temporaries. The result
                    // and any passthrough source string stay live.
                    self.free_rt(builder, previous);
                    if part_temp {
                        self.free_rt(builder, part);
                    }
                    result
                }
            });
        }
        acc.map_or_else(|| self.make_string(builder, b""), Ok)
    }

    /// Release a heap string/handle produced on the shared runtime heap.
    fn free_rt(&mut self, builder: &mut FunctionBuilder, value: Value) {
        let callee = self.runtime_ref(self.runtime.rt_free, builder.func);
        builder.ins().call(callee, &[value]);
    }

    // Reuse the signed decimal formatter. For numbers with the top bit set
    // both the unsigned quotient by ten and its last digit fit in int64.
    fn unsigned_decimal(&mut self, builder: &mut FunctionBuilder, value: Value) -> Result<Value, String> {
        let small = builder.create_block();
        let large = builder.create_block();
        let done = builder.create_block();
        builder.append_block_param(done, self.module.target_config().pointer_type());
        let high = builder.ins().icmp_imm(IntCC::SignedLessThan, value, 0);
        builder.ins().brif(high, large, &[], small, &[]);
        builder.switch_to_block(small);
        let text = self.call_runtime(builder, self.runtime.str_from_int, &[value]).ok_or("missing integer text")?;
        builder.ins().jump(done, &[BlockArg::Value(text)]);
        builder.switch_to_block(large);
        let ten = builder.ins().iconst(types::I64, 10);
        let q = builder.ins().udiv(value, ten);
        let r = builder.ins().urem(value, ten);
        let digits = self.call_runtime(builder, self.runtime.str_from_int, &[q]).ok_or("missing integer text")?;
        let last = self.call_runtime(builder, self.runtime.str_from_int, &[r]).ok_or("missing last digit")?;
        let text = self.string_binary(builder, digits, BinOp::Add, last, false)?;
        self.free_rt(builder, digits);
        self.free_rt(builder, last);
        builder.ins().jump(done, &[BlockArg::Value(text)]);
        builder.switch_to_block(done);
        Ok(builder.block_params(done)[0])
    }

    fn concat_owned_text(
        &mut self,
        builder: &mut FunctionBuilder,
        lhs: Value,
        rhs: Value,
    ) -> Result<Value, String> {
        // Both operands here were newly created text, not source aliases.
        // The append consumes lhs, either reusing or replacing its allocation.
        let joined = self.string_binary(builder, lhs, BinOp::Add, rhs, true)?;
        self.free_rt(builder, rhs);
        Ok(joined)
    }

    fn buffer_text(
        &mut self,
        builder: &mut FunctionBuilder,
        value: Value,
        plan: BufferText,
    ) -> Result<Value, String> {
        // Hex encodes the bytes/view pointer-and-length window directly, not
        // its handle and not a UTF-8 conversion. Only new text is freed below.
        let payload = self.call_runtime(builder, self.runtime.hex_encode, &[value])
            .ok_or("AOT buffer hex formatter returned no text")?;
        let start = self.make_string(builder, plan.before_payload().as_bytes())?;
        let prefix = if let Some(before_length) = plan.before_length() {
            let label = self.make_string(builder, before_length.as_bytes())?;
            let one = builder.ins().iconst(types::I64, 1);
            let zero_len = builder.ins().iconst(types::I64, 0);
            let length = self
                .call_runtime(builder, self.runtime.bytes_op, &[one, value, zero_len, zero_len, zero_len])
                .ok_or("AOT buffer length formatter returned no length")?;
            let number = self.call_runtime(builder, self.runtime.str_from_int, &[length])
                .ok_or("AOT buffer length formatter returned no text")?;
            let length_prefix = self.concat_owned_text(builder, label, number)?;
            self.concat_owned_text(builder, length_prefix, start)?
        } else {
            start
        };
        let body = self.concat_owned_text(builder, prefix, payload)?;
        let end = self.make_string(builder, plan.after_payload().as_bytes())?;
        self.concat_owned_text(builder, body, end)
    }

    fn to_string(
        &mut self,
        builder: &mut FunctionBuilder,
        value: Value,
        ty: &Type,
    ) -> Result<Value, String> {
        if let Some(plan) = BufferText::for_type(ty) {
            return self.buffer_text(builder, value, plan);
        }
        let func = match ty {
            Type::Str => return Ok(value),
            Type::Int32x4 => return self.vector_string(builder, value),
            Type::Array(t) | Type::List(t) | Type::ReadOnlyList(t) if **t == Type::Str => {
                return self.call_runtime(builder, self.runtime.string_list_display, &[value])
                    .ok_or_else(|| "AOT string list display returned no value".into());
            }
            Type::Array(t) | Type::List(t) | Type::ReadOnlyList(t) => {
                return self.sequence_string(builder, value, t);
            }
            Type::Json => {
                let raw = self.call_runtime(builder, self.runtime.json_raw, &[value])
                    .ok_or_else(|| "AOT missing JSON value".to_string())?;
                return self.call_runtime(builder, self.runtime.json_sorted, &[raw])
                    .ok_or_else(|| "AOT JSON display returned no text".into());
            }
            Type::Bool => self.runtime.str_from_bool,
            Type::Float(_) | Type::LitFloat(_) => self.runtime.str_from_float,
            Type::UInt(wang_core::types::UIntTy::U64) => return self.unsigned_decimal(builder, value),
            Type::Int(_) | Type::UInt(_) | Type::LitInt(_) | Type::Enum(_) => self.runtime.str_from_int,
            _ => return Err(format!("AOT cannot render value of type `{ty}` as text")),
        };
        let value = if matches!(ty, Type::Bool) {
            self.bool_widen(builder, value)
        } else {
            value
        };
        let callee = self.runtime_ref(func, builder.func);
        let call = builder.ins().call(callee, &[value]);
        Ok(builder.inst_results(call)[0])
    }

    fn make_string(
        &mut self,
        builder: &mut FunctionBuilder,
        bytes: &[u8],
    ) -> Result<Value, String> {
        let name = format!(".wang.str.{}", self.strings);
        self.strings += 1;
        let data_id = self
            .module
            .declare_data(&name, Linkage::Local, false, false)
            .map_err(|e| format!("cannot declare AOT string data: {}", e))?;
        let mut desc = DataDescription::new();
        desc.define(bytes.to_vec().into_boxed_slice());
        self.module
            .define_data(data_id, &desc)
            .map_err(|e| format!("cannot define AOT string data: {}", e))?;
        let ptr_ty = self.module.target_config().pointer_type();
        let global = self.module.declare_data_in_func(data_id, builder.func);
        let ptr = builder.ins().symbol_value(ptr_ty, global);
        let len = builder.ins().iconst(ptr_ty, bytes.len() as i64);
        let callee = self.runtime_ref(self.runtime.str_new, builder.func);
        let call = builder.ins().call(callee, &[ptr, len]);
        Ok(builder.inst_results(call)[0])
    }

    /// Declare a null-terminated C string in the object and return its raw
    /// pointer (no `WangStr` wrapper). Used for test names and diagnostics.
    fn make_c_str(&mut self, builder: &mut FunctionBuilder, bytes: &[u8]) -> Result<Value, String> {
        let name = format!(".wang.test.name.{}", self.strings);
        self.strings += 1;
        let data_id = self
            .module
            .declare_data(&name, Linkage::Local, false, false)
            .map_err(|e| format!("cannot declare AOT string data: {}", e))?;
        let mut desc = DataDescription::new();
        let mut data = bytes.to_vec();
        data.push(0);
        desc.define(data.into_boxed_slice());
        self.module
            .define_data(data_id, &desc)
            .map_err(|e| format!("cannot define AOT string data: {}", e))?;
        let global = self.module.declare_data_in_func(data_id, builder.func);
        let ptr_ty = self.module.target_config().pointer_type();
        Ok(builder.ins().symbol_value(ptr_ty, global))
    }

    // AssertEq/AssertNe accept mixed numeric families, unlike ==/!=.
    // Match the VM's numeric equality on the already-evaluated checked operands.
    fn mixed_numeric_assertion_eq(
        builder: &mut FunctionBuilder,
        lhs: Value,
        lhs_ty: &Type,
        rhs: Value,
        rhs_ty: &Type,
    ) -> Result<Option<Value>, String> {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Number { Signed, Unsigned, Float }

        let family = |ty: &Type| match ty {
            Type::Int(_) | Type::LitInt(_) => Some(Number::Signed),
            Type::UInt(_) => Some(Number::Unsigned),
            Type::Float(_) | Type::LitFloat(_) => Some(Number::Float),
            _ => None,
        };
        let (Some(left), Some(right)) = (family(lhs_ty), family(rhs_ty)) else {
            return Ok(None);
        };
        if left == right {
            return Ok(None);
        }
        let carrier = |kind| if kind == Number::Float { types::F64 } else { types::I64 };
        if builder.func.dfg.value_type(lhs) != carrier(left)
            || builder.func.dfg.value_type(rhs) != carrier(right)
        {
            return Err("AOT invalid checked mixed numeric assertion operand".into());
        }

        if left == Number::Float || right == Number::Float {
            let to_f64 = |builder: &mut FunctionBuilder, kind, value| match kind {
                Number::Signed => builder.ins().fcvt_from_sint(types::F64, value),
                Number::Unsigned => builder.ins().fcvt_from_uint(types::F64, value),
                Number::Float => value,
            };
            let lhs = to_f64(builder, left, lhs);
            let rhs = to_f64(builder, right, rhs);
            return Ok(Some(builder.ins().fcmp(FloatCC::Equal, lhs, rhs)));
        }

        let signed = if left == Number::Signed { lhs } else { rhs };
        let nonnegative = builder.ins().icmp_imm_s(IntCC::SignedGreaterThanOrEqual, signed, 0);
        let same_bits = builder.ins().icmp(IntCC::Equal, lhs, rhs);
        Ok(Some(builder.ins().band(nonnegative, same_bits)))
    }

    /// Record an assertion/panic diagnostic and unwind the current test case
    /// back to the harness wrapper. Outside a test binary the runtime aborts.
    fn assertion_value(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        assertion: Assertion<'_>,
        site: &Expr,
    ) -> Result<Value, String> {
        let predicate = match assertion.input {
            AssertionInput::Condition(condition) => self.expr(builder, state, condition)?,
            AssertionInput::Equality(left, right) => {
                if let Some(value) = self.checked_class_equality(builder, state, site)? {
                    value
                } else {
                    let lhs = self.expr(builder, state, left)?;
                    let rhs = self.expr(builder, state, right)?;
                    let lhs_ty = self.expr_type(left.id)?;
                    let rhs_ty = self.expr_type(right.id)?;
                    match Self::mixed_numeric_assertion_eq(builder, lhs, &lhs_ty, rhs, &rhs_ty)? {
                        Some(equal) => equal,
                        None => self.binary(builder, state, lhs, &lhs_ty, BinOp::Eq, rhs, &rhs_ty, false)?,
                    }
                }
            }
        };
        let predicate = self.as_bool(builder, predicate);
        let passed = if assertion.failure.expected() {
            predicate
        } else {
            builder.ins().icmp_imm_s(IntCC::Equal, predicate, 0)
        };
        let fail = builder.create_block();
        let next = builder.create_block();
        builder.ins().brif(passed, next, &[], fail, &[]);
        builder.switch_to_block(fail);
        let message = assertion.failure.message();
        self.emit_checked_task_failure(builder, state, message)?;
        // If the running task did not opt in, keep the ordinary failure
        // behavior (including reporting through the native test harness).
        self.emit_fail(builder, message)?;
        builder.ins().jump(next, &[]);
        builder.switch_to_block(next);
        Ok(builder.ins().iconst(types::I64, 0))
    }

    fn emit_fail(&mut self, builder: &mut FunctionBuilder, message: &str) -> Result<(), String> {
        let ptr = self.make_c_str(builder, message.as_bytes())?;
        let len = builder
            .ins()
            .iconst(self.module.target_config().pointer_type(), message.len() as i64);
        let callee = self.runtime_ref(self.runtime.fail, builder.func);
        builder.ins().call(callee, &[ptr, len]);
        Ok(())
    }

    fn expr_type(&self, id: u32) -> Result<Type, String> {
        self.program
            .types
            .get(id as usize)
            .cloned()
            .ok_or_else(|| format!("AOT missing type for expression {}", id))
    }
}

/// Extract a compile-time string literal; interpolation makes it `None`.
fn literal_string(expr: &Expr) -> Option<String> {
    if let ExprKind::Str(segments) = &expr.kind {
        if let [StrSeg::Text(text)] = segments.as_slice() {
            return Some(text.clone());
        }
    }
    None
}

fn collect_calls_block(block: &Body, program: &CheckedProject, calls: &mut BTreeSet<String>) {
    for instruction in block.executable_prefix() {
        match &instruction.op {
            Statement::Bind { init, .. } | Statement::PropagateResult { operand: init, .. } => {
                collect_calls_expr(init, program, calls)
            }
            Statement::Assign(store) => {
                for operand in store.operands() {
                    collect_calls_expr(operand, program, calls);
                }
            }
            Statement::Evaluate(expr) => collect_calls_expr(expr, program, calls),
            Statement::Branch { condition, if_true, if_false } => {
                collect_calls_expr(condition, program, calls);
                collect_calls_block(if_true, program, calls);
                if let Some(block) = if_false {
                    collect_calls_block(block, program, calls);
                }
            }
            Statement::While { condition, body, .. } => {
                collect_calls_expr(condition, program, calls);
                collect_calls_block(body, program, calls);
            }
            Statement::Range { bounds, body, .. } => {
                collect_calls_expr(&bounds.start, program, calls);
                collect_calls_expr(&bounds.end, program, calls);
                collect_calls_block(body, program, calls);
            }
            Statement::Return(Some(value)) => collect_calls_expr(value, program, calls),
            // Match emit_task_spawn: the checked call, not an arbitrary
            // identically named function from another module, owns the edge.
            Statement::Spawn(call) => collect_calls_expr(call, program, calls),
            Statement::Scope(block) => collect_calls_block(block, program, calls),
            Statement::Jump(_) | Statement::Return(None) => {}
        }
    }
}

fn collect_calls_expr(expr: &Expr, program: &CheckedProject, calls: &mut BTreeSet<String>) {
    // A named query callback is an identifier, not a Call expression.
    if let Some(Res::FnRef { module, name }) = program.resolutions.get(expr.id as usize) {
        calls.insert(format!("m{}::{}", module, name));
    }
    match &expr.kind {
        ExprKind::Call { .. } => {
            let Some(plan) = program
                .resolutions
                .get(expr.id as usize)
                .and_then(|resolution| Call::lower(expr, resolution))
            else {
                // Codegen rejects an unresolved call; do not guess retention.
                return;
            };
            match plan.target {
                CallTarget::Function { module, name, .. }
                | CallTarget::Extension { module, name, .. }
                | CallTarget::ReadWindow { module, reader: name }
                | CallTarget::WriteWindow { module, writer: name } => {
                    calls.insert(format!("m{module}::{name}"));
                }
                CallTarget::UserMethod { key, .. } => {
                    calls.insert(key.to_string());
                }
                CallTarget::InterfaceMethod { interface, method, .. } => {
                    // Interface dispatch can reach any checked implementer.
                    for (key, def) in &program.structs {
                        if def.implements.iter().any(|i| i == interface) {
                            calls.insert(format!("{key}::{method}"));
                        }
                    }
                }
                CallTarget::Builtin(_) | CallTarget::ResultCombinator { .. }
                | CallTarget::OptionCombinator { .. } | CallTarget::BuiltinMethod { .. }
                | CallTarget::IntegerShift(_) | CallTarget::Fma32
                | CallTarget::Simd(_) | CallTarget::InlineSum { .. } | CallTarget::PayloadCase(_) => {}
            }
            // A direct FnRef operand (e.g. Task.Launch or a query predicate)
            // is retained by the recursive visit, not by guessing its name.
            for operand in plan.operands() {
                collect_calls_expr(operand, program, calls);
            }
        }
        ExprKind::Unary { expr, .. } => collect_calls_expr(expr, program, calls),
        ExprKind::Await(expr) => collect_calls_expr(expr, program, calls),
        ExprKind::Match { .. } => {
            let plan = MatchPlan::checked(expr, &program.resolutions).expect("checked match expression");
            collect_calls_expr(plan.subject, program, calls);
            for arm in plan.arms() {
                arm.pattern.visit_constants(&mut |e| collect_calls_expr(e, program, calls));
                if let Some(guard) = arm.guard {
                    collect_calls_expr(guard, program, calls);
                }
                collect_calls_expr(arm.result, program, calls);
            }
        }
        ExprKind::Binary { left, right, .. } => {
            collect_calls_expr(left, program, calls);
            collect_calls_expr(right, program, calls);
        }
        ExprKind::Range { start, end } => {
            collect_calls_expr(start, program, calls);
            collect_calls_expr(end, program, calls);
        }
        ExprKind::Field { base, .. } => collect_calls_expr(base, program, calls),
        ExprKind::Index { base, index } => {
            collect_calls_expr(base, program, calls);
            collect_calls_expr(index, program, calls);
        }
        ExprKind::Array(items) => {
            for item in items {
                collect_calls_expr(item, program, calls);
            }
        }
        ExprKind::StructLit { .. } => {
            if let Ok(plan) = ConstructorPlan::lower(program, expr) {
                for field in plan.initializers().flatten() {
                    collect_calls_expr(field.expression, program, calls);
                }
            }
        }
        ExprKind::Cast { expr, .. } => collect_calls_expr(expr, program, calls),
        ExprKind::Str(_) => {
            let plan = TextPlan::lower(expr).expect("checked text expression");
            for operand in plan.operands() {
                if let TextOperand::Display(expr) = operand {
                    collect_calls_expr(expr, program, calls);
                }
            }
        }
        ExprKind::Int(_)
        | ExprKind::WideInt(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Ident(_)
        | ExprKind::EnumVariant { .. }
        | ExprKind::BytesLit(_) => {}
    }
}
pub fn build_bin(
    build: &Build,
    out: Option<&Path>,
    plugins: bool,
    target: Option<&str>,
) -> Result<PathBuf, AotError> {
    build_bin_fast(build, out, plugins, target, false)
}

pub fn build_bin_fast(
    build: &Build,
    out: Option<&Path>,
    plugins: bool,
    target: Option<&str>,
    fast_compile: bool,
) -> Result<PathBuf, AotError> {
    build_bin_with_plan(build, out, plugins, target, fast_compile).map(|product| product.executable)
}

/// Build once and return the actual code generation plan to packagers.
pub fn build_bin_with_plan(
    build: &Build,
    out: Option<&Path>,
    plugins: bool,
    target: Option<&str>,
    fast_compile: bool,
) -> Result<NativeBuild, AotError> {
    build_bin_with_subsystem(build, out, plugins, target, fast_compile, WindowsSubsystem::Console)
}

/// Opt in to deterministic labels for eligible private COFF functions.
/// Builds only the ordinary standalone Win64 console target, without
/// plugins, a cache, a public symbol map or a detailed retention report.
pub fn build_bin_with_private_symbols(build: &Build, out: Option<&Path>) -> Result<PathBuf, AotError> {
    build_bin_with_private_symbols_and_subsystem(build, out, WindowsSubsystem::Console)
}

/// Standalone private labels with an explicit Win64 PE subsystem. The
/// ordinary self-linker, startup and all other private-label guards stay fixed.
pub fn build_bin_with_private_symbols_and_subsystem(
    build: &Build, out: Option<&Path>, subsystem: WindowsSubsystem,
) -> Result<PathBuf, AotError> {
    build_bin_impl_symbols(build, out, false, None, false, None, subsystem,
        &BTreeSet::new(), None, private_symbols::Policy::PrivateLabels, LinkRequirement::Configured)
        .map(|product| product.executable)
}

/// Like `build_bin_with_plan`, with an explicit Windows subsystem.
pub fn build_bin_with_subsystem(
    build: &Build,
    out: Option<&Path>,
    plugins: bool,
    target: Option<&str>,
    fast_compile: bool,
    subsystem: WindowsSubsystem,
) -> Result<NativeBuild, AotError> {
    build_bin_selected(
        NativeInput::Ordinary { build, plugins }, out, target, fast_compile, subsystem, &BTreeSet::new(),
    )
}

pub fn native_object_cache_supported(plugins: bool, target: Option<&str>) -> bool {
    cfg!(all(windows, target_arch = "x86_64", target_env = "msvc"))
        && !plugins
        && std::env::var_os("WANG_AOT_CC").is_none()
        && target.is_none_or(|raw| parse_target(raw).is_ok_and(|triple| triple == Triple::host()))
}

/// A cached compilation always gets the program and the fingerprint from
/// the same checked origin. Caller-constructed builds cannot enter the cache.
pub enum NativeInput<'a> {
    FreestandingWin64(&'a wang_core::driver::FreestandingWin64Source),
    DerivedWin64(&'a wang_core::driver::DerivedWin64BackendSource),
    Ordinary { build: &'a Build, plugins: bool },
    Incremental(&'a wang_core::driver::CheckedNativeSource, &'a NativeObjectCache),
}



/// Additional exclusions are exact directly imported package keys. They
/// are never folded into the checker's policy or the legacy stem namespace.
pub fn build_bin_selected(
    input: NativeInput<'_>,
    out: Option<&Path>,
    target: Option<&str>,
    fast_compile: bool,
    subsystem: WindowsSubsystem,
    packages: &BTreeSet<String>,
) -> Result<NativeBuild, AotError> {
    let (build, plugins, cache) = match input {
        NativeInput::FreestandingWin64(source) => {
            return build_bin_impl(source.build(), out, false, target, fast_compile, None,
                subsystem, packages, Some(source));
        }
        NativeInput::DerivedWin64(source) => {
            if !source.build().program.uses_source_derives() || source.build().program.uses_typed_tasks()
                || target.is_some() || fast_compile || subsystem != WindowsSubsystem::Console || !packages.is_empty()
            {
                return Err(AotError::unsupported("E_DERIVE_NATIVE: source derives require ordinary freestanding Win64 AOT"));
            }
            return build_bin_impl_symbols(source.build(), out, false, None, false, None, subsystem,
                packages, None, private_symbols::Policy::Preserve, LinkRequirement::DerivedWin64);
        }
        NativeInput::Ordinary { build, plugins } => (build, plugins, None),
        NativeInput::Incremental(origin, cache) => {
            let entry = native_object_cache_supported(false, target)
                .then_some((origin, native_cache::store(cache)));
            (origin.build(), false, entry)
        }
    };
    build_bin_impl(build, out, plugins, target, fast_compile, cache, subsystem, packages, None)
}

fn build_bin_impl(
    build: &Build,
    out: Option<&Path>,
    plugins: bool,
    target: Option<&str>,
    fast_compile: bool,
    cache: Option<(&wang_core::driver::CheckedNativeSource, &dyn native_cache::Store)>,
    subsystem: WindowsSubsystem,
    packages: &BTreeSet<String>,
    origin: Option<&wang_core::driver::FreestandingWin64Source>,
) -> Result<NativeBuild, AotError> {
    build_bin_impl_symbols(build, out, plugins, target, fast_compile, cache, subsystem, packages, origin,
        private_symbols::Policy::Preserve, LinkRequirement::Configured)
}

/// Ordinary staged publication must never fall back to hosted output. The
/// caller owns the stage and still verifies the product before publication.
pub fn build_staged_win64_console(build: &Build, stage: &Path) -> Result<NativeBuild, AotError> {
    build_bin_impl_symbols(build, Some(stage), false, None, false, None, WindowsSubsystem::Console,
        &BTreeSet::new(), None, private_symbols::Policy::Preserve, LinkRequirement::StagedWin64)
}

/// Same ordinary staged Win64 self-link contract as Console, with a GUI PE.
pub fn build_staged_win64_app(build: &Build, stage: &Path) -> Result<NativeBuild, AotError> {
    build_bin_impl_symbols(build, Some(stage), false, None, false, None, WindowsSubsystem::Gui,
        &BTreeSet::new(), None, private_symbols::Policy::Preserve, LinkRequirement::StagedWin64)
}

enum LinkRequirement {
    Configured,
    StagedWin64,
    DerivedWin64,
}

impl LinkRequirement {
    fn check(self, self_link_win64: bool) -> Result<(), AotError> {
        if matches!(self, Self::DerivedWin64) && !self_link_win64 {
            return Err(AotError::unsupported("E_DERIVE_NATIVE: source derives require the actual Win64 self-linker"));
        }
        if matches!(self, Self::StagedWin64) && !self_link_win64 {
            return Err(AotError::unsupported("staged publication requires Windows x64 MSVC self-link"));
        }
        Ok(())
    }
}

fn build_bin_impl_symbols(
    build: &Build,
    out: Option<&Path>,
    plugins: bool,
    target: Option<&str>,
    fast_compile: bool,
    cache: Option<(&wang_core::driver::CheckedNativeSource, &dyn native_cache::Store)>,
    subsystem: WindowsSubsystem,
    packages: &BTreeSet<String>,
    origin: Option<&wang_core::driver::FreestandingWin64Source>,
    symbols: private_symbols::Policy,
    requirement: LinkRequirement,
) -> Result<NativeBuild, AotError> {
    if build.program.uses_source_derives() && !matches!(&requirement, LinkRequirement::DerivedWin64) {
        return Err(AotError::unsupported("E_DERIVE_NATIVE: source derives require a checked backend source token"));
    }
    if build.program.is_hosted_source_only() {
        return Err(AotError::unsupported("hosted VM source programs cannot be built natively"));
    }
    if build.program.has_direct_value_struct_globals() {
        return Err(AotError::unsupported("AOT cannot store value structs in globals"));
    }
    if symbols.enabled() && (cache.is_some() || origin.is_some()) {
        return Err(AotError::unsupported(private_symbols::UNSUPPORTED));
    }
    if build.program.uses_typed_tasks() != origin.is_some()
        || (origin.is_some() && (cache.is_some() || subsystem != WindowsSubsystem::Console))
    {
        return Err(AotError::unsupported(typed_root::EXECUTOR));
    }
    let host = Triple::host();
    let triple = match target {
        Some(raw) => {
            parse_target(raw).map_err(|e| AotError::config(e))?
        }
        None => host.clone(),
    };
    let cross = triple != host;
    if cross && plugins {
        return Err(AotError::config(
            "cross builds cannot embed host plugins; omit `--plugins` (pure AOT without plugin host is the default)",
        ));
    }
    let dir = out
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| build.root.join("build"));
    let stem = sanitize_file(&build.name);
    let timing = std::env::var("WANG_AOT_TIMING").is_ok();
    let ta = std::time::Instant::now();
    let create_output = || fs::create_dir_all(&dir)
        .map_err(|e| AotError::config(format!("cannot create {}: {}", dir.display(), e)));
    let mut compiler = AotCompiler::with_source_symbols(
        build, plugins, target, Vec::new(), fast_compile, packages, origin, symbols,
    ).map_err(AotError::unsupported)?;
    // Carry forward the in-tree lane chosen by the compiler. Do not consult
    // the hosted override again after codegen or change linkers on failure.
    let self_link_win64 = compiler.self_link_win64;
    // The CLI's earlier environment check is not the final backend decision.
    requirement.check(self_link_win64)?;
    if symbols.enabled() && !self_link_win64 {
        return Err(AotError::unsupported(private_symbols::UNSUPPORTED));
    }
    if origin.is_some() && !self_link_win64 {
        return Err(AotError::unsupported(typed_root::EXECUTOR));
    }
    let typed_frame = compiler.frame_runtime();
    if !self_link_win64 { create_output()?; }
    let retained_by = std::mem::take(&mut compiler.retained_by);
    let excluded_modules = compiler.pruned_modules.iter().map(|(&k, v)| (k, v.clone())).collect();
    let requested_pruning = compiler.pruned_names.iter().cloned()
        .chain(packages.iter().map(|key| format!("pkg:{key}"))).collect();
    if timing { eprintln!("[timing] aot-new={:?}", ta.elapsed()); }
    let tb = std::time::Instant::now();
    let entry = cache
        .filter(|(source, _)| native_cache::admitted(source, build, &compiler, plugins))
        .map(|(source, store)| (store, native_cache::key(store, source, &compiler)));
    let lookup = entry.as_ref().map(|(store, key)| (*store, key));
    let leaf_plan = cache.filter(|(source, _)| {
        // Require the same actual backend/checked root as the complete
        // object cache. Do not change stock frame/unwind/probe settings.
        let flags = compiler.module.isa().flags();
        native_cache::admitted(source, build, &compiler, plugins)
            && !symbols.enabled() && origin.is_none() && compiler.program.globals.is_empty()
            && flags.unwind_info() && !flags.preserve_frame_pointers() && !flags.enable_probestack()
    }).map(|(source, store)| (store, native_cache::leaf_key(store, source, &compiler)));
    let mut leaf_bank = None;
    let private_labels = symbols.enabled().then(|| std::mem::take(&mut compiler.private_symbols));
    // Names are fixed at declaration. Keep the audit witness only in this
    // invocation, not in the returned product or a cache sidecar.
    let cached = lookup.and_then(|(store, key)| store.load(key));
    let ((object, metadata, whm), hit) = match cached {
        Some((object, metadata)) => ((object, metadata, Vec::new()), true),
        None => {
            leaf_bank = leaf_plan.map(|(store, key)| native_cache::fragments::Bank::open(store, key));
            let product = compiler
                .compile_with_leaf_cache(leaf_bank.as_mut())
                .map_err(AotError::unsupported)?;
            (product, false)
        }
    };
    if let Some(labels) = private_labels {
        if hit {
            return Err(AotError::unsupported(private_symbols::UNSUPPORTED));
        }
        labels.verify(&object).map_err(AotError::unsupported)?;
    }
    if timing {
        if hit { eprintln!("[timing] codegen=skipped (native object cache hit)"); }
        else { eprintln!("[timing] codegen={:?}", tb.elapsed()); }
        if let Some(bank) = &leaf_bank {
            eprintln!("[timing] scalar-leaf-backend: reused={} compiled={}", bank.reused, bank.compiled);
        }
    }
    let host = if plugins { host_runtime_path() } else { None };
    let obj_name = if triple.binary_format == BinaryFormat::Coff {
        format!("{}.obj", stem)
    } else {
        format!("{}.o", stem)
    };
    let obj_path = dir.join(obj_name);
    let prepared = if self_link_win64 {
        let start = std::time::Instant::now();
        let prepared = if origin.is_some() {
            linker::prepare_typed_pe(&object, &obj_path, typed_frame)?
        } else {
            linker::prepare_ordinary_pe(&object, &obj_path, subsystem)?
        };
        if timing { eprintln!("[timing] prepare-pe={:?}", start.elapsed()); }
        // The selected PE is complete before either destination is touched.
        // File I/O failures during direct output are separate; the stock CLI
        // retains its existing staged publication and rollback policy.
        create_output()?;
        Some(prepared)
    } else {
        None
    };
    let tc = std::time::Instant::now();
    fs::write(&obj_path, &object)
        .map_err(|e| AotError::config(format!("cannot write {}: {}", obj_path.display(), e)))?;
    if !whm.is_empty() {
        let whm_path = dir.join(format!("{stem}.whm"));
        fs::write(&whm_path, &whm)
            .map_err(|e| AotError::config(format!("cannot write {}: {}", whm_path.display(), e)))?;
    }
    let suffix = if triple.operating_system == OperatingSystem::Windows {
        ".exe"
    } else {
        ""
    };
    if timing { eprintln!("[timing] write-obj={:?}", tc.elapsed()); }
    let exe_path = dir.join(format!("{}{}", stem, suffix));
    let td = std::time::Instant::now();
    // A prepared typed or ordinary self-link cannot fall back to hosted.
    let pe_runtime = if let Some(prepared) = prepared {
        linker::write_prepared_pe(prepared, &exe_path)?
    } else {
        link_hosted(
            &obj_path, &exe_path, &dir, plugins, &triple, cross, host.is_some(),
            None, subsystem,
        )?
    };
    if timing { eprintln!("[timing] link={:?}", td.elapsed()); }
    if !hit {
        if let Some((store, key)) = entry.as_ref() {
            store.save(key, &object, &metadata);
        }
        if let Some(bank) = &leaf_bank { bank.save(); }
    }
    let linked_bytes = fs::metadata(&exe_path)
        .map_err(|e| AotError::config(format!("cannot size linked image: {e}")))?.len();
    match host {
        Some(host) => append_host(&exe_path, &host)
            .map_err(|e| AotError::config(format!("cannot append plugin host: {}", e)))?,
        None if plugins => {
            eprintln!(
                "wang-aot: warning: plugin host not found next to the CLI; \
                 the AOT binary will look for it beside the executable"
            );
            copy_host_runtime(&dir);
        }
        None => {}
    }
    Ok(NativeBuild {
        executable: exe_path, object: obj_path, target: triple.to_string(),
        retained_by, excluded_modules, requested_pruning, linked_bytes, pe_runtime, metadata,
    })
}

fn annotation_is_test(name: &str) -> bool {
    name == wang_core::ast::test_annotation::TEST
}

fn annotation_is_skip(name: &str) -> bool {
    matches!(name, wang_core::ast::test_annotation::SKIP | wang_core::ast::test_annotation::IGNORE)
}

/// Mirror `wang_core::testing`'s selection rules: `@Test` annotated,
/// no parameters, non-extern, with a body; `@Skip`/`@Ignore` excluded.
pub fn select_tests(program: &CheckedProject, filter: Option<&str>) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for meta in &program.reflection.functions {
        if filter.is_some_and(|part| !meta.name.contains(part)) { continue; }
        if !meta.annotations.iter().any(|a| annotation_is_test(&a.name)) {
            continue;
        }
        if !wang_core::testing::test_platform_matches(&meta.name, &meta.annotations)?
            || meta.annotations.iter().any(|a| annotation_is_skip(&a.name))
        {
            continue;
        }
        let Some(f) = program.functions.get(&meta.key) else {
            continue;
        };
        if !f.params.is_empty() || f.is_extern || f.body.is_none() {
            continue;
        }
        out.push((meta.key.clone(), meta.name.clone()));
    }
    out.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(out)
}

/// Compile every eligible `@Test` function of `build` into one native
/// executable. Its `main` runs the cases sequentially and prints
/// `test <name> ... ok` / `test <name> ... FAILED`; exit code 0 when all
/// pass, 1 otherwise.
///
/// Unsupported language features surface as
/// [`AotErrorKind::UnsupportedFeature`]; there is no silent interpreter
/// fallback.
pub fn build_test_bin(build: &Build, out_dir: &Path) -> Result<PathBuf, AotError> {
    build_selected_tests(build, out_dir, None)
}

/// Only selected roots and their transitive callees enter the test binary.
pub fn build_selected_tests(build: &Build, out_dir: &Path, filter: Option<&str>) -> Result<PathBuf, AotError> {
    build_selected_tests_impl(build, out_dir, filter, None)
}

/// One process-owned runtime scope for a parallel native test command.
/// Only the x64 musl hosted lane can prepare shared C objects.
#[derive(Default)]
pub struct NativeTestRuntime {
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "musl"))]
    musl: musl_test_runtime::Session,
}

pub fn build_selected_tests_with_runtime(
    build: &Build, out_dir: &Path, filter: Option<&str>, runtime: &NativeTestRuntime,
) -> Result<PathBuf, AotError> {
    build_selected_tests_impl(build, out_dir, filter, Some(runtime))
}

fn build_selected_tests_impl(
    build: &Build, out_dir: &Path, filter: Option<&str>, runtime: Option<&NativeTestRuntime>,
) -> Result<PathBuf, AotError> {
    if build.program.is_hosted_source_only() {
        return Err(AotError::unsupported("hosted VM source programs cannot be built natively"));
    }
    if build.program.has_direct_value_struct_globals() {
        return Err(AotError::unsupported("AOT cannot store value structs in globals"));
    }
    if build.program.uses_typed_tasks() { return Err(AotError::unsupported(typed_root::EXECUTOR)); }
    let entries = select_tests(&build.program, filter).map_err(AotError::config)?;
    if entries.is_empty() {
        return Err(AotError::config("no eligible `@Test` functions found"));
    }
    let stem = sanitize_file(&build.name);
    let compiler = AotCompiler::new(build, false, None, entries, false)
        .map_err(AotError::unsupported)?;
    let self_link_win64 = compiler.self_link_win64;
    let (object, _, whm) = compiler.compile().map_err(AotError::unsupported)?;
    let triple = Triple::host();
    let obj_name = if triple.binary_format == BinaryFormat::Coff {
        format!("{stem}.obj")
    } else {
        format!("{stem}.o")
    };
    let obj_path = out_dir.join(obj_name);
    let prepared = self_link_win64.then(|| {
        linker::prepare_ordinary_pe(&object, &obj_path, WindowsSubsystem::Console)
    }).transpose()?;
    fs::create_dir_all(out_dir)
        .map_err(|e| AotError::config(format!("cannot create {}: {}", out_dir.display(), e)))?;
    if !whm.is_empty() {
        let whm_path = out_dir.join(format!("{stem}.whm"));
        fs::write(&whm_path, &whm)
            .map_err(|e| AotError::config(format!("cannot write {}: {}", whm_path.display(), e)))?;
    }
    fs::write(&obj_path, object)
        .map_err(|e| AotError::config(format!("cannot write {}: {}", obj_path.display(), e)))?;
    let suffix = if triple.operating_system == OperatingSystem::Windows {
        ".exe"
    } else {
        ""
    };
    let exe_path = out_dir.join(format!("{stem}{suffix}"));
    if let Some(prepared) = prepared {
        linker::write_prepared_pe(prepared, &exe_path)?;
    } else {
        link_hosted(
            &obj_path, &exe_path, out_dir, false, &triple, false, false, runtime,
            WindowsSubsystem::Console,
        )?;
    }
    Ok(exe_path)
}

fn sanitize_file(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "wang-app".to_string()
    } else {
        out
    }
}

fn link_hosted(
    obj: &Path,
    exe: &Path,
    dir: &Path,
    plugins: bool,
    target: &Triple,
    cross: bool,
    appended_host: bool,
    _test_runtime: Option<&NativeTestRuntime>,
    _subsystem: WindowsSubsystem,
) -> Result<Option<PeRuntimeSections>, AotError> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "musl"))]
    if !cross && !plugins && !appended_host {
        if let Some((runtime, types)) = _test_runtime.and_then(|session| session.musl.objects(target)) {
            link_hosted_posix(obj, exe, runtime, types, target, false)?;
            return check_linked_executable(exe);
        }
    }
    let cache = dir.join(".wang-aot");
    fs::create_dir_all(&cache)
        .map_err(|e| AotError::config(format!("cannot create AOT cache {}: {}", cache.display(), e)))?;
    let source = hosted_runtime_source(target);
    let mut hasher = DefaultHasher::new();
    runtime_c_flags(target).hash(&mut hasher);
    target.to_string().hash(&mut hasher);
    source.hash(&mut hasher);
    let runtime_hash = hasher.finish();

    let obj_ext = if target.binary_format == BinaryFormat::Coff {
        "obj"
    } else {
        "o"
    };
    let runtime_obj = cache.join(format!(
        "runtime_{}_{}{}_{:016x}.{}",
        target_label(target),
        if plugins { "plugins" } else { "noplugins" },
        if appended_host { "_appended" } else { "" },
        runtime_hash,
        obj_ext
    ));
    let mut defines = Vec::new();
    if plugins {
        defines.push("WANG_PLUGINS");
    }
    if appended_host {
        defines.push("WANG_HOST_APPENDED");
    }
    runtime_cache::materialize(&runtime_obj, &source, |from, to| {
        compile_c(from, to, &defines, target, cross, "")
    })?;
    /* Lane-owned type/runtime helpers: separate obj until the in-tree
     * self-linker merges multiple objects. */
    // Installed CLIs have no source tree: inline the runtime fragments and
    // invalidate old object files when any fragment or target changes.
    let source = hosted_runtime_types();
    let mut hash = DefaultHasher::new();
    source.hash(&mut hash);
    runtime_c_flags(target).hash(&mut hash);
    target.to_string().hash(&mut hash);
    let stem = format!("runtime_types_{:016x}", hash.finish());
    let rt_types_obj = cache.join(format!("{stem}.{obj_ext}"));
    runtime_cache::materialize(&rt_types_obj, &source, |from, to| {
        compile_c(from, to, &[], target, cross, "")
    })?;

    let cross_sync_obj = if cross && target.operating_system == OperatingSystem::Windows {
        let source = include_str!("sync_runtime.c");
        let mut hash = DefaultHasher::new();
        source.hash(&mut hash);
        target.to_string().hash(&mut hash);
        runtime_c_flags(target).hash(&mut hash);
        let object = cache.join(format!("runtime_sync_{:016x}.{obj_ext}", hash.finish()));
        runtime_cache::materialize(&object, source, |from, to| {
            compile_c(from, to, &[], target, cross, "")
        })?;
        Some(object)
    } else {
        None
    };
    let linux_dynamic = target.operating_system == OperatingSystem::Linux
        && target.environment != Environment::Musl
        && program_needs_dynamic_linux(obj, plugins, appended_host);
    if cross {
        cross_link(obj, exe, &runtime_obj, &rt_types_obj, cross_sync_obj.as_deref(), target, linux_dynamic)?;
    } else {
        #[cfg(windows)]
        {
            // Only the explicit Win64 diagnostic route gets these hosted
            // dependencies. Non-Win64 and cross link contracts stay unchanged.
            let local_pe = !cross && is_win64_msvc(target);
            let subsystem = if local_pe { _subsystem } else { WindowsSubsystem::Console };
            let mut link_options = Vec::new();
            let sync_arg = if local_pe {
                let sync = windows_sync_object(&cache, target)?;
                link_options.push("Ws2_32.lib");
                format!(" \"{}\"", plain(&sync))
            } else {
                String::new()
            };
            if subsystem == WindowsSubsystem::Gui {
                // Wang still supplies main, not WinMain. Use the regular
                // CRT startup so the hosted runtime is initialized normally.
                link_options.extend(["/SUBSYSTEM:WINDOWS", "/ENTRY:mainCRTStartup"]);
            }
            let link_args = if link_options.is_empty() {
                String::new()
            } else {
                format!(" /link {}", link_options.join(" "))
            };
            let vcvars = find_vcvars()?;
            let bat = cache.join("link.bat");
            let script = format!(
                "@echo off\r\ncall \"{}\" >nul\r\ncl /nologo /O2 /DNDEBUG \"{}\" \"{}\" \"{}\"{} /Fe:\"{}\"{}\r\n",
                plain(&vcvars),
                plain(obj),
                plain(&runtime_obj),
                plain(&rt_types_obj),
                sync_arg,
                plain(exe),
                link_args,
            );
            fs::write(&bat, script)
                .map_err(|e| AotError::config(format!("cannot write {}: {}", bat.display(), e)))?;
            let output = Command::new("cmd")
                .arg("/C")
                .arg(plain(&bat))
                .output()
                .map_err(|e| AotError::toolchain_failure(format!("cannot run MSVC linker: {}", e)))?;
            if !output.status.success() {
                return Err(AotError::toolchain_failure(format!(
                    "AOT link failed:\n{}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                )));
            }
        }

        #[cfg(not(windows))]
        link_hosted_posix(obj, exe, &runtime_obj, &rt_types_obj, target, linux_dynamic)?;
    }
    check_linked_executable(exe)
}

fn check_linked_executable(exe: &Path) -> Result<Option<PeRuntimeSections>, AotError> {
    if !exe.is_file() {
        return Err(AotError::toolchain_failure(format!(
            "AOT link produced no executable at {}",
            exe.display()
        )));
    }
    Ok(None)
}

fn hosted_runtime_source(target: &Triple) -> String {
    let mut source = RUNTIME_C.to_owned();
    if target.operating_system != OperatingSystem::Windows {
        source.push('\n');
        source.push_str(include_str!("log_runtime.c"));
    }
    source
}

fn hosted_runtime_types() -> String {
    RUNTIME_TYPES_C
        .replace("#include \"posix_sync.inc\"", include_str!("posix_sync.inc"))
        .replace("#include \"posix_os.inc\"", include_str!("posix_os.inc"))
        .replace("#include \"posix_fs.inc\"", include_str!("posix_fs.inc"))
        .replace("#include \"posix_exec.inc\"", include_str!("posix_exec.inc"))
        .replace("#include \"posix_net.inc\"", include_str!("posix_net.inc"))
        .replace("#include \"posix_server.inc\"", include_str!("posix_server.inc"))
        .replace("#include \"json_parse.inc\"", include_str!("json_parse.inc"))
        .replace("#include \"bytes_runtime.inc\"", include_str!("bytes_runtime.inc"))
        .replace("#include \"compress_runtime.inc\"", include_str!("compress_runtime.inc"))
        .replace("#include \"ownership_runtime.inc\"", include_str!("ownership_runtime.inc"))
        .replace("#include \"server_runtime.inc\"", include_str!("server_runtime.inc"))
}

const HOSTED_C_OPTIONS: &[&str] = &["-O2", "-DNDEBUG"];

/// A statically linked glibc/musl binary that calls `dlopen` at runtime pulls
/// a second copy of glibc (and its TLS/stdio/malloc state) into the process
/// when opening shared libraries such as X11/GLX, which crashes on startup.
/// Detect dynamic-loading usage in the generated object (or plugin host
/// linkage) and link such Linux binaries dynamically against libc instead.
fn program_needs_dynamic_linux(obj: &Path, plugins: bool, appended_host: bool) -> bool {
    if plugins || appended_host {
        return true;
    }
    let Ok(bytes) = fs::read(obj) else {
        return false;
    };
    const NEEDLES: [&[u8]; 2] = [b"wang_ptr_resolve", b"wang_ffi_resolve"];
    NEEDLES.iter().any(|needle| {
        bytes.windows(needle.len()).any(|window| window == *needle)
    })
}

fn link_hosted_posix(
    obj: &Path, exe: &Path, runtime: &Path, types: &Path, target: &Triple, dynamic_linux: bool,
) -> Result<(), AotError> {
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".to_string());
    let mut command = Command::new(&cc);
    command.args(HOSTED_C_OPTIONS).arg(obj).arg(runtime).arg(types).arg("-o").arg(exe);
    if cfg!(target_os = "linux") {
        linux_link_flags(&mut command, target, dynamic_linux);
    }
    let output = command.output()
        .map_err(|e| spawn_error(&cc, &e, "C linker", Some(host_cc_suggestion(&cc))))?;
    if !output.status.success() {
        return Err(AotError::toolchain_failure(format!(
            "AOT link failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(())
}

// Keep platform-specific helpers out of unrelated hosted programs. The flags
// also participate in both C object cache keys, including old incremental builds.
fn runtime_c_flags(target: &Triple) -> &'static [&'static str] {
    if target.operating_system == OperatingSystem::Linux {
        &["-ffunction-sections", "-fdata-sections"]
    } else {
        &[]
    }
}

fn linux_link_flags(command: &mut Command, _target: &Triple, dynamic_linux: bool) {
    // Self-contained static by default; only dynamic-loading programs link
    // against the host/target dynamic loader so `dlopen` shares one libc.
    if !dynamic_linux {
        command.arg("-static");
    }
    command.args(["-no-pie", "-Wl,--gc-sections", "-lm", "-ldl", "-lpthread"]);
}

#[test]
fn linux_link_flags_default_static_unless_dlopen() {
    for raw in [
        "linux",
        "linux-arm64",
        "x86_64-unknown-linux-gnu",
        "x86_64-unknown-linux-musl",
    ] {
        let target = parse_target(raw).unwrap();
        let mut command = Command::new("cc");
        linux_link_flags(&mut command, &target, false);
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(args.iter().any(|arg| arg == "-static"), "{raw}: {args:?}");
        assert!(args.iter().any(|arg| arg == "-lm"), "{raw}: {args:?}");

        let mut dynamic = Command::new("cc");
        linux_link_flags(&mut dynamic, &target, true);
        let dyn_args: Vec<String> = dynamic
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(!dyn_args.iter().any(|arg| arg == "-static"), "{raw}: {dyn_args:?}");
        assert!(dyn_args.iter().any(|arg| arg == "-ldl"), "{raw}: {dyn_args:?}");
    }

    // Musl targets stay self-contained static even when dlopen symbols exist.
    let musl = parse_target("x86_64-unknown-linux-musl").unwrap();
    assert_eq!(musl.environment, Environment::Musl);
    let gnu = parse_target("x86_64-unknown-linux-gnu").unwrap();
    assert_ne!(gnu.environment, Environment::Musl);
}

#[test]
fn zig_glibc_cross_disables_relro_only_for_zig_gnu() {
    let gnu = parse_target("x86_64-unknown-linux-gnu").unwrap();
    let musl = parse_target("x86_64-unknown-linux-musl").unwrap();
    assert!(zig_glibc_cross("/tmp/tools/zig/zig cc -target x86_64-linux-gnu.2.39", &gnu));
    assert!(!zig_glibc_cross("/usr/bin/gcc", &gnu));
    assert!(!zig_glibc_cross("/usr/bin/zig cc -target x86_64-linux-musl", &musl));
}

#[test]
fn program_needs_dynamic_linux_detects_loader_symbols() {
    let path = std::env::temp_dir().join(format!("wang-dyn-link-test-{}.o", std::process::id()));
    fs::write(&path, b"plain-object-symbols-without-resolver").unwrap();
    assert!(!program_needs_dynamic_linux(&path, false, false));
    assert!(program_needs_dynamic_linux(&path, true, false));
    assert!(program_needs_dynamic_linux(&path, false, true));

    fs::write(&path, b"prefix\0wang_ffi_resolve\0suffix").unwrap();
    assert!(program_needs_dynamic_linux(&path, false, false));

    fs::write(&path, b"prefix\0wang_ptr_resolve\0suffix").unwrap();
    assert!(program_needs_dynamic_linux(&path, false, false));

    fs::write(&path, b"wang_runtime_entry_point_only").unwrap();
    assert!(!program_needs_dynamic_linux(&path, false, false));
    let _ = fs::remove_file(&path);
}

fn cross_cc_command(target: &Triple) -> Result<(Command, String), AotError> {
    // 1. Explicit user override: TARGET_CC or CC_<canonical_triple>.
    if targets::compiler_from(target, |k| std::env::var(k).ok()).is_some() {
        let cc = target_cc(target);
        let mut command = Command::new(&cc);
        if is_clang_family(&cc) {
            command.arg(format!("--target={}", target));
        }
        return Ok((command, cc));
    }
    // 2. Linux cross targets: zero-preinstalled-toolchain `zig cc` bootstrap.
    if target.operating_system == OperatingSystem::Linux && zig_cc::zig_target_string(target).is_some() {
        let (zig, ztarget) = zig_cc::resolve(target)?;
        let mut command = Command::new(&zig);
        command.arg("cc").arg("-target").arg(&ztarget);
        let label = format!("{} cc -target {}", zig.display(), ztarget);
        return Ok((command, label));
    }
    // 3. Fallback to default `cc` discovery.
    let cc = target_cc(target);
    let mut command = Command::new(&cc);
    if is_clang_family(&cc) {
        command.arg(format!("--target={}", target));
    }
    Ok((command, cc))
}

fn zig_glibc_cross(cc: &str, target: &Triple) -> bool {
    target.operating_system == OperatingSystem::Linux
        && target.environment == Environment::Gnu
        && cc.to_ascii_lowercase().contains("zig")
}

fn cross_link(
    obj: &Path,
    exe: &Path,
    runtime_obj: &Path,
    rt_types_obj: &Path,
    sync_obj: Option<&Path>,
    target: &Triple,
    dynamic_linux: bool,
) -> Result<(), AotError> {
    let (mut command, cc) = cross_cc_command(target)?;
    command
        .arg("-O2")
        .arg("-DNDEBUG")
        .arg(obj)
        .arg(runtime_obj)
        .arg(rt_types_obj);
    if let Some(sync) = sync_obj {
        command.arg(sync);
    }
    command.arg("-o").arg(exe);
    match target.operating_system {
        OperatingSystem::Linux => {
            linux_link_flags(&mut command, target, dynamic_linux);
            // Zig's COFF/ELF linker can put .bss after RELRO in a separate
            // zero-filesz PT_LOAD; Rosetta rejects that with
            // `bss_size overflow`. Keep the RW segment contiguous instead.
            if zig_glibc_cross(&cc, target) {
                command.arg("-Wl,-z,norelro");
            }
        }
        OperatingSystem::Windows => {
            // The hosted Windows runtime imports Winsock for networking and
            // sync_runtime.c for std.sync primitives. Keep the produced PE
            // self-contained instead of requiring MinGW runtime DLLs.
            command.args(["-static", "-lkernel32", "-lws2_32"]);
        }
        _ => {}
    }
    let output = command.output().map_err(|e| {
        spawn_error(
            &cc,
            &e,
            "cross linker",
            Some(format!(
                "set TARGET_CC (or CC_{}) to a {} C linker",
                target_label(target),
                target
            )),
        )
    })?;
    if !output.status.success() {
        return Err(AotError::toolchain_failure(format!(
            "AOT cross link for {} failed:\n{}",
            target,
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(())
}

#[cfg(windows)]
const WINDOWS_SYNC_C11: &str = " /std:c11 /experimental:c11atomics";

#[cfg(windows)]
fn windows_sync_object(cache: &Path, target: &Triple) -> Result<PathBuf, AotError> {
    let source = include_str!("sync_runtime.c");
    let mut hash = DefaultHasher::new();
    source.hash(&mut hash);
    target.to_string().hash(&mut hash);
    runtime_c_flags(target).hash(&mut hash);
    WINDOWS_SYNC_C11.hash(&mut hash);
    let stem = format!("runtime_sync_{:016x}", hash.finish());
    let object = cache.join(format!("{stem}.obj"));
    runtime_cache::materialize(&object, source, |from, to| {
        compile_c(from, to, &[], target, false, WINDOWS_SYNC_C11)
    })?;
    Ok(object)
}

fn compile_c(
    source: &Path,
    object: &Path,
    defines: &[&str],
    target: &Triple,
    cross: bool,
    _windows_flags: &str,
) -> Result<(), AotError> {
    if cross {
        let (mut command, cc) = cross_cc_command(target)?;
        command.arg("-O2").arg("-DNDEBUG").args(runtime_c_flags(target));
        for define in defines {
            command.arg(format!("-D{}", define));
        }
        command.arg("-c").arg(source).arg("-o").arg(object);
        let output = command.output().map_err(|e| {
            spawn_error(
                &cc,
                &e,
                "cross C compiler",
                Some(format!(
                    "set TARGET_CC (or CC_{}) to a {} C compiler",
                    target_label(target),
                    target
                )),
            )
        })?;
        if !output.status.success() {
            return Err(AotError::toolchain_failure(format!(
                "AOT cross runtime build for {} failed:\n{}",
                target,
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        return Ok(());
    }

    #[cfg(windows)]
    {
        let vcvars = find_vcvars()?;
        let bat = object.with_extension("build.bat");
        let define = defines
            .iter()
            .map(|define| format!(" /D{}", define))
            .collect::<String>();
        let script = format!(
            "@echo off\r\ncall \"{}\" >nul\r\ncl /nologo /O2 /TC{_windows_flags}{} /c \"{}\" /Fo:\"{}\"\r\n",
            plain(&vcvars),
            define,
            plain(source),
            plain(object)
        );
        fs::write(&bat, script)
            .map_err(|e| AotError::config(format!("cannot write {}: {}", bat.display(), e)))?;
        let output = Command::new("cmd")
            .arg("/C")
            .arg(plain(&bat))
            .output()
            .map_err(|e| AotError::toolchain_failure(format!("cannot run MSVC runtime build: {}", e)))?;
        if !output.status.success() {
            return Err(AotError::toolchain_failure(format!(
                "AOT runtime build failed:\n{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )));
        }
    }

    #[cfg(not(windows))]
    {
        let cc = std::env::var("CC").unwrap_or_else(|_| "cc".to_string());
        let mut command = Command::new(&cc);
        command.args(HOSTED_C_OPTIONS).args(runtime_c_flags(target));
        for define in defines {
            command.arg(format!("-D{}", define));
        }
        command.arg("-c").arg(source).arg("-o").arg(object);
        let output = command
            .output()
            .map_err(|e| spawn_error(&cc, &e, "C compiler", Some(host_cc_suggestion(&cc))))?;
        if !output.status.success() {
            return Err(AotError::toolchain_failure(format!(
                "AOT runtime build failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }
    }
    Ok(())
}

fn is_terminated(builder: &FunctionBuilder) -> bool {
    let Some(block) = builder.current_block() else {
        return false;
    };
    builder
        .func
        .layout
        .last_inst(block)
        .map(|inst| builder.func.dfg.insts[inst].opcode().is_terminator())
        .unwrap_or(false)
}

fn jump_if_open(builder: &mut FunctionBuilder, target: Block) {
    if !is_terminated(builder) {
        builder.ins().jump(target, &[]);
    }
}

fn plain(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.strip_prefix("\\\\?\\").unwrap_or(&text).to_string()
}

fn spawn_error(
    cc: &str,
    e: &std::io::Error,
    role: &str,
    suggestion: Option<String>,
) -> AotError {
    use std::io::ErrorKind;
    match e.kind() {
        ErrorKind::NotFound => AotError::toolchain_missing(
            format!("cannot find {role} `{cc}`: {e}"),
            suggestion.unwrap_or_else(|| host_cc_suggestion(cc)),
        ),
        _ => AotError::toolchain_failure(format!("cannot run {role} `{cc}`: {e}")),
    }
}

fn host_cc_suggestion(cc: &str) -> String {
    #[cfg(windows)]
    {
        let _ = cc;
        windows_msvc_suggestion()
    }
    #[cfg(not(windows))]
    {
        format!(
            "Install a C compiler providing `{cc}`, or set the `CC` environment variable to one.\n\
             Zero-toolchain alternative: build the interpreter bundle explicitly with `wang build-bin <file> --vm`."
        )
    }
}

#[cfg(windows)]
fn windows_msvc_suggestion() -> String {
    "native backend needs an MSVC C/C++ toolchain. Probes checked, in order:\n\
     1. `WANG_MSVC` environment variable (a vcvars64.bat path, or a Visual Studio root)\n\
     2. vswhere.exe -> latest installed Visual Studio\n\
     3. default VS 2022/2019 install roots under `C:\\Program Files\\Microsoft Visual Studio`\n\
     Fix either:\n\
       - Install Visual Studio 2022 Build Tools with the \"Desktop development with C++\" workload; or\n\
       - Set `WANG_MSVC` to your vcvars64.bat, e.g.\n\
           $env:WANG_MSVC = \"C:\\Program Files\\Microsoft Visual Studio\\2022\\Community\\VC\\Auxiliary\\Build\\vcvars64.bat\"\n\
     Zero-toolchain alternative: build the interpreter bundle explicitly with `wang build-bin <file> --vm` (no compiler required)."
        .to_string()
}

/// Locate `vcvars64.bat` for the host MSVC toolchain.
///
/// Resolution order: explicit `WANG_MSVC` override → vswhere → default VS
/// install roots. Failure carries an actionable remediation suggestion.
#[cfg(windows)]
fn find_vcvars() -> Result<PathBuf, AotError> {
    if let Ok(raw) = std::env::var("WANG_MSVC") {
        let raw = raw.trim();
        if !raw.is_empty() {
            let candidate = PathBuf::from(raw);
            let resolved = if candidate.is_file() {
                Some(candidate)
            } else {
                let joined = candidate.join("VC/Auxiliary/Build/vcvars64.bat");
                joined.is_file().then_some(joined)
            };
            return match resolved {
                Some(path) => Ok(path),
                None => Err(AotError::toolchain_missing(
                    format!("WANG_MSVC points to `{raw}` but no vcvars64.bat was found there"),
                    windows_msvc_suggestion(),
                )),
            };
        }
    }

    let program_files = std::env::var("ProgramFiles(x86)")
        .or_else(|_| std::env::var("ProgramFiles"))
        .unwrap_or_default();
    let vswhere = PathBuf::from(program_files)
        .join("Microsoft Visual Studio")
        .join("Installer")
        .join("vswhere.exe");
    if vswhere.is_file() {
        if let Ok(output) = Command::new(vswhere)
            .args(["-latest", "-property", "installationPath"])
            .output()
        {
            let root = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !root.is_empty() {
                let path = PathBuf::from(root).join("VC/Auxiliary/Build/vcvars64.bat");
                if path.is_file() {
                    return Ok(path);
                }
            }
        }
    }

    for year in ["2022", "2019"] {
        for edition in ["Community", "Professional", "Enterprise", "BuildTools"] {
            let path = PathBuf::from("C:/Program Files/Microsoft Visual Studio")
                .join(year)
                .join(edition)
                .join("VC/Auxiliary/Build/vcvars64.bat");
            if path.is_file() {
                return Ok(path);
            }
        }
    }

    Err(AotError::toolchain_missing(
        "cannot locate an MSVC vcvars64.bat (vswhere found no installation, and no default VS 2022/2019 root exists)",
        windows_msvc_suggestion(),
    ))
}

fn host_runtime_file() -> &'static str {
    if cfg!(windows) {
        "wang_host.dll"
    } else if cfg!(target_os = "macos") {
        "libwang_host.dylib"
    } else {
        "libwang_host.so"
    }
}

fn host_runtime_path() -> Option<PathBuf> {
    let file = host_runtime_file();
    std::env::var("WANG_HOST_RUNTIME")
        .ok()
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|parent| parent.join(file)))
        })
        .filter(|path| path.is_file())
}

fn append_host(exe: &Path, host: &Path) -> Result<(), String> {
    use std::io::Write;

    let bytes =
        fs::read(host).map_err(|e| format!("cannot read plugin host {}: {}", host.display(), e))?;
    if bytes.is_empty() {
        return Err(format!("plugin host {} is empty", host.display()));
    }
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(exe)
        .map_err(|e| format!("cannot append plugin host to {}: {}", exe.display(), e))?;
    file.write_all(&bytes)
        .and_then(|_| file.write_all(&(bytes.len() as u64).to_le_bytes()))
        .and_then(|_| file.write_all(b"WANGHOST"))
        .map_err(|e| format!("cannot append plugin host to {}: {}", exe.display(), e))?;
    Ok(())
}

fn copy_host_runtime(dir: &Path) {
    let file = host_runtime_file();
    if let Some(source) = host_runtime_path() {
        let target = dir.join(file);
        if source != target {
            if let Err(error) = fs::copy(&source, &target) {
                eprintln!(
                    "wang-aot: warning: cannot copy plugin host {}: {}",
                    source.display(),
                    error
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn in_memory_build(source: &str) -> Build {
        let program = wang_core::driver::build_sources(
            "main.wang",
            &[("main.wang".into(), source.into())],
        ).unwrap();
        Build::from_checked(program, PathBuf::new(), "registers", "0.1.0")
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn native_explicit_json_prune_refuses_only_emitted_implicit_defaults() {
        let compile = |build: &Build| {
            AotCompiler::new(build, false, None, Vec::new(), false).unwrap().compile()
        };
        for (source, use_site) in [
            ("var document: json; fn main() {}", "JSON global default initialization"),
            (r#"class Card { data: json; } fn main() { Reflect.New("Card"); }"#, "Reflect.New JSON field default"),
        ] {
            let mut build = in_memory_build(source);
            assert!(compile(&build).is_ok(), "{use_site}: unpruned");
            // Only the explicit native selection adds this implicit edge
            // check; merely carrying a manifest/profile deny is not that act.
            build.pruned_modules.insert("json".into());
            assert!(compile(&build).is_ok(), "{use_site}: policy-only");
            build.prune_modules(&HashSet::from(["JsOn".into()]));
            let error = compile(&build).unwrap_err();
            assert!(error.contains("builtin module `json` is pruned") && error.contains(use_site), "{error}");
        }

        let mut unconstructed = in_memory_build("class Card { data: json; } fn main() {}");
        unconstructed.prune_modules(&HashSet::from(["json".into()]));
        assert!(compile(&unconstructed).is_ok());
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn native_atomic_bytes_reuses_existing_windows_fs_commit_op() {
        use cranelift_object::object::{self, Object, ObjectSection, ObjectSymbol, RelocationTarget};
        assert_eq!(sys_op("Sys.FsWriteByteBufAtomic"), Some((11, 2)));
        assert_eq!(sys_op("Sys.FsWriteTextAtomic"), Some((11, 2)));
        let build = in_memory_build("fn main() {
            let data: bytes = b\"atlas\"; Sys.FsWriteByteBufAtomic(\"preview.png\", data); }");
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        let (bytes, _, _) = compiler.compile().unwrap();
        let coff = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(coff.format(), object::BinaryFormat::Coff);
        assert_eq!(coff.architecture(), object::Architecture::X86_64);
        let mut calls = 0;
        for section in coff.sections() {
            for (_, relocation) in section.relocations() {
                let RelocationTarget::Symbol(index) = relocation.target() else { continue };
                let target = coff.symbol_by_index(index).unwrap();
                if target.is_undefined() && target.name().ok() == Some("wang_win_fs") { calls += 1; }
            }
        }
        assert_eq!(calls, 1);
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn native_buffered_channel_uses_exact_closed_and_transfer_symbols() {
        use cranelift_object::object::{self, Object, ObjectSection, ObjectSymbol, RelocationTarget};

        let build = in_memory_build(include_str!("../../../tests/fixtures/CheckedBufferedChannelDrain.wang"));
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        assert!(compiler.self_link_win64);
        let (bytes, _, _) = compiler.compile().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(file.format(), object::BinaryFormat::Coff);
        assert_eq!(file.architecture(), object::Architecture::X86_64);

        let names = ["wang_channel_closed", "wang_channel_try_send", "wang_channel_receive_or",
                     "wang_channel_close", "wang_channel_len"];
        let mut relocations = [0; 5];
        for section in file.sections() {
            for (_, reloc) in section.relocations() {
                if let RelocationTarget::Symbol(index) = reloc.target() {
                    let symbol = file.symbol_by_index(index).unwrap();
                    if symbol.is_undefined() {
                        for (i, name) in names.iter().enumerate() {
                            if symbol.name().ok() == Some(*name) { relocations[i] += 1; }
                        }
                    }
                }
            }
        }
        assert_eq!(relocations, [4, 2, 3, 1, 2]);
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn native_channel_option_uses_one_typed_bridge_per_receive() {
        use cranelift_object::object::{self, Object, ObjectSection, ObjectSymbol, RelocationTarget};

        let build = in_memory_build(include_str!("../../../tests/fixtures/CheckedChannelOptionDrain.wang"));
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        let bridge = compiler.runtime.channel_try_receive_i64.unwrap();
        let RuntimeId::Slot(slot) = bridge else { panic!("expected unbound runtime catalog slot") };
        let signature = &compiler.runtime.imports[slot].signature;
        assert_eq!(signature.params.iter().map(|p| p.value_type).collect::<Vec<_>>(),
                   vec![types::I64, types::I64]);
        assert_eq!(signature.returns.iter().map(|r| r.value_type).collect::<Vec<_>>(),
                   vec![types::I64]);
        let (bytes, _, _) = compiler.compile().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(file.format(), object::BinaryFormat::Coff);
        assert_eq!(file.architecture(), object::Architecture::X86_64);

        let mut bridge_calls = 0;
        for section in file.sections() {
            for (_, reloc) in section.relocations() {
                let RelocationTarget::Symbol(i) = reloc.target() else { continue; };
                let symbol = file.symbol_by_index(i).unwrap();
                if symbol.is_undefined() {
                    match symbol.name().unwrap() {
                        "wang_channel_try_receive_i64_v1" => bridge_calls += 1,
                        "wang_channel_try_receive" | "wang_channel_receive_or" =>
                            panic!("untagged Channel fallback in checked optional receive"),
                        _ => {}
                    }
                }
            }
        }
        assert_eq!(bridge_calls, 5);
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn native_unsigned_channel_reuses_full_width_word_bridges() {
        use cranelift_object::object::{self, Object, ObjectSection, ObjectSymbol, RelocationTarget};

        let build = in_memory_build(include_str!("../../../tests/fixtures/CheckedUnsignedChannelBackpressure.wang"));
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        let (bytes, _, _) = compiler.compile().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(file.format(), object::BinaryFormat::Coff);
        assert_eq!(file.architecture(), object::Architecture::X86_64);

        let mut counts = [0, 0, 0];
        for section in file.sections() {
            for (_, reloc) in section.relocations() {
                let RelocationTarget::Symbol(i) = reloc.target() else { continue; };
                let symbol = file.symbol_by_index(i).unwrap();
                if symbol.is_undefined() {
                    match symbol.name().unwrap() {
                        "wang_channel_try_send" => counts[0] += 1,
                        "wang_channel_try_receive_i64_v1" => counts[1] += 1,
                        "wang_channel_receive_or" => counts[2] += 1,
                        "wang_channel_try_receive" | "wang_channel_receive" =>
                            panic!("untagged or blocking receive in checked unsigned transfer"),
                        _ => {}
                    }
                }
            }
        }
        assert_eq!(counts, [4, 3, 2]);
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn win64_eprintln_requires_reachable_checked_text() {
        use cranelift_object::object::{self, Object, ObjectSymbol};

        fn imports_stderr(source: &str, prune_io: bool) -> Result<bool, String> {
            let mut build = in_memory_build(source);
            if prune_io {
                build.prune_modules(&HashSet::from(["io".to_owned()]));
            }
            let compiler = AotCompiler::new(&build, false, None, Vec::new(), false)?;
            let (bytes, _, _) = compiler.compile()?;
            let code = object::File::parse(bytes.as_slice()).unwrap();
            let imported = code.symbols().any(|s| {
                s.is_undefined() && s.name().ok() == Some("wang_eprintln_str")
            });
            Ok(imported)
        }

        let line = r#"fn main() { Io.Eprintln("text"); }"#;
        assert!(imports_stderr(line, false).unwrap());
        let unused = r#"fn unused() { Io.Eprintln("text"); } fn main() { Io.Println("ok"); }"#;
        assert!(!imports_stderr(unused, false).unwrap());
        let denied = imports_stderr(line, true).unwrap_err();
        assert!(denied.contains("module `io` is pruned"), "{denied}");
        let source = include_str!("../tests/fixtures/OrdinaryScalarStderr.wang");
        assert!(imports_stderr(source, false).unwrap());
        let rejected = imports_stderr("fn main() { Io.Eprintln(0.5); }", false).unwrap_err();
        assert!(rejected.contains("requires text or a checked standalone Win64 integer or bool"), "{rejected}");
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn checked_ordinary_leaf_ir_releases_exact_initialized_owner_before_return() {
        use cranelift_codegen::ir::{ExternalName, Inst, InstructionData, Opcode, ValueDef};

        let build = in_memory_build(r#"
            fn worker() {
                let value: int64 = 11;
                let before: Arc<int64> = Arc.New(value);
                Assert(false);
                let after: Arc<int64> = Arc.New(value);
            }
            fn main() { let task = Task.Launch(worker); task.Join(); }
        "#);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        assert!(compiler.checked_leaf_workers.contains("m0::worker"));
        let f = compiler.program.functions["m0::worker"].clone();
        let (id, sig) = compiler.funcs["m0::worker"].clone();
        let mut body = cranelift_codegen::ir::Function::with_name_signature(
            UserFuncName::user(0, id.as_u32()), sig,
        );
        let mut context = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut body, &mut context);
        compiler.compile_function_body(&mut builder, &mut FnState::new(), &f, None).unwrap();
        builder.seal_all_blocks();
        builder.finalize(compiler.module.target_config());

        let bound = |id| match id {
            RuntimeId::Slot(slot) => compiler.runtime.imports[slot].bound.unwrap(),
            RuntimeId::Bound(id) => id,
        };
        let own = bound(compiler.runtime.own_call);
        let record = bound(compiler.runtime.task_record_panic);
        let calls = |inst: Inst, id: FuncId| match &body.dfg.insts[inst] {
            InstructionData::Call { func_ref, .. } => match &body.dfg.ext_funcs[*func_ref].name {
                ExternalName::User(name) => body.params.user_named_funcs()[*name].index == id.as_u32(),
                _ => false,
            },
            _ => false,
        };
        let own_op = |inst: Inst| {
            if !calls(inst, own) { return None; }
            let ValueDef::Result(value, _) = body.dfg.value_def(body.dfg.inst_args(inst)[0]) else {
                return None;
            };
            match body.dfg.insts[value] {
                InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } => Some(imm.bits()),
                _ => None,
            }
        };

        let mut allocations = body.layout.blocks().flat_map(|b| body.layout.block_insts(b))
            .filter(|&inst| own_op(inst) == Some(220));
        let first = allocations.next().unwrap();
        let later = allocations.next().unwrap();
        assert!(allocations.next().is_none());
        let failure = body.layout.blocks().find(|&b| {
            body.layout.block_insts(b).any(|inst| calls(inst, record))
        }).unwrap();
        let terminator = body.layout.last_inst(failure).unwrap();
        assert_eq!(body.dfg.insts[terminator].opcode(), Opcode::Brif);
        let destinations = |inst: Inst| body.dfg.insts[inst]
            .branch_destination(&body.dfg.jump_tables, &body.dfg.exception_tables);
        let cleanup = destinations(terminator)[0].block(&body.dfg.value_lists);
        let releases: Vec<_> = body.layout.block_insts(cleanup).filter(|&inst| calls(inst, own)).collect();
        assert_eq!(releases.len(), 1);
        let drop = releases[0];
        assert_eq!(own_op(drop), Some(222));
        let handle = body.dfg.resolve_aliases(body.dfg.inst_args(drop)[1]);
        assert_eq!(handle, body.dfg.inst_results(first)[0]);
        assert_ne!(handle, body.dfg.inst_results(later)[0]);
        let jump = body.layout.last_inst(cleanup).unwrap();
        assert_eq!(body.dfg.insts[jump].opcode(), Opcode::Jump);
        let exit = destinations(jump)[0].block(&body.dfg.value_lists);
        assert_eq!(body.dfg.insts[body.layout.last_inst(exit).unwrap()].opcode(), Opcode::Return);
    }

    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn checked_ordinary_helper_failure_checks_before_later_operand_and_releases_owner() {
        use cranelift_codegen::ir::{ExternalName, Inst, InstructionData, Opcode, ValueDef};

        let build = in_memory_build(include_str!(
            "../../../tests/fixtures/CheckedTaskHelperFailure.wang"
        ));
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        assert!(compiler.checked_leaf_workers.contains("m0::worker"));
        assert!(!compiler.checked_leaf_workers.contains("m0::gate"));
        assert!(compiler.checked_leaf_frames.contains("m0::gate"));
        let f = compiler.program.functions["m0::worker"].clone();
        let (id, sig) = compiler.funcs["m0::worker"].clone();
        let mut body = cranelift_codegen::ir::Function::with_name_signature(
            UserFuncName::user(0, id.as_u32()), sig,
        );
        let mut context = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut body, &mut context);
        compiler.compile_function_body(&mut builder, &mut FnState::new(), &f, None).unwrap();
        builder.seal_all_blocks();
        builder.finalize(compiler.module.target_config());

        let bound = |id| match id {
            RuntimeId::Slot(slot) => compiler.runtime.imports[slot].bound.unwrap(),
            RuntimeId::Bound(id) => id,
        };
        let own = bound(compiler.runtime.own_call);
        let pending = bound(compiler.runtime.task_failure_pending);
        let helper = compiler.funcs["m0::gate"].0;
        let late = compiler.funcs["m0::late_operand"].0;
        let calls = |inst: Inst, id: FuncId| match &body.dfg.insts[inst] {
            InstructionData::Call { func_ref, .. } => match &body.dfg.ext_funcs[*func_ref].name {
                ExternalName::User(name) => body.params.user_named_funcs()[*name].index == id.as_u32(),
                _ => false,
            },
            _ => false,
        };
        let own_op = |inst: Inst| {
            if !calls(inst, own) { return None; }
            let ValueDef::Result(value, _) = body.dfg.value_def(body.dfg.inst_args(inst)[0]) else {
                return None;
            };
            match body.dfg.insts[value] {
                InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } => Some(imm.bits()),
                _ => None,
            }
        };
        let mut allocations = body.layout.blocks().flat_map(|b| body.layout.block_insts(b))
            .filter(|&inst| own_op(inst) == Some(220));
        let first = allocations.next().unwrap();
        let later = allocations.next().unwrap();
        assert!(allocations.next().is_none());
        let probe = body.layout.blocks().find(|&b| {
            body.layout.block_insts(b).any(|inst| calls(inst, helper))
        }).expect("first argument invokes the resolved helper");
        let calls_in_probe: Vec<_> = body.layout.block_insts(probe)
            .filter(|&i| calls(i, helper) || calls(i, pending) || calls(i, late)).collect();
        assert_eq!(calls_in_probe.len(), 2);
        assert!(calls(calls_in_probe[0], helper));
        assert!(calls(calls_in_probe[1], pending));
        let destinations = |inst: Inst| body.dfg.insts[inst]
            .branch_destination(&body.dfg.jump_tables, &body.dfg.exception_tables);
        let term = body.layout.last_inst(probe).unwrap();
        assert_eq!(body.dfg.insts[term].opcode(), Opcode::Brif);
        let cleanup = destinations(term)[0].block(&body.dfg.value_lists);
        let cleanup_calls: Vec<_> = body.layout.block_insts(cleanup).filter(|&i| calls(i, own)).collect();
        assert_eq!(cleanup_calls.len(), 1);
        let release = cleanup_calls[0];
        assert_eq!(own_op(release), Some(222));
        assert_eq!(body.dfg.resolve_aliases(body.dfg.inst_args(release)[1]), body.dfg.inst_results(first)[0]);
        assert_ne!(body.dfg.resolve_aliases(body.dfg.inst_args(release)[1]), body.dfg.inst_results(later)[0]);
        assert!(!body.layout.block_insts(cleanup).any(|i| calls(i, late)));
        assert!(body.layout.blocks().any(|b| body.layout.block_insts(b).any(|i| calls(i, late))));
        let exit = destinations(body.layout.last_inst(cleanup).unwrap())[0].block(&body.dfg.value_lists);
        assert_eq!(body.dfg.insts[body.layout.last_inst(exit).unwrap()].opcode(), Opcode::Return);
    }


    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn native_checked_task_scalar_assertions_record_exact_binary_failure_before_cleanup() {
        use cranelift_codegen::ir::{ExternalName, Inst, InstructionData, Opcode, ValueDef};

        let build = in_memory_build(include_str!(
            "../../../tests/fixtures/CheckedTaskScalarAssertions.wang"
        ));
        let mut compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        assert!(!compiler.checked_leaf_workers.contains("m0::aggregate"));

        for (worker, left, right, width) in [
            ("m0::assert_eq_worker", "m0::bool_left", "m0::bool_right", types::I8),
            ("m0::assert_ne_worker", "m0::word_left", "m0::word_right", types::I64),
        ] {
            assert!(compiler.checked_leaf_workers.contains(worker));
            assert!(compiler.checked_leaf_frames.contains(left));
            assert!(compiler.checked_leaf_frames.contains(right));
            let (id, sig) = compiler.funcs[worker].clone();
            let checked = compiler.program.functions[worker].clone();
            let mut body = cranelift_codegen::ir::Function::with_name_signature(
                UserFuncName::user(0, id.as_u32()), sig,
            );
            let mut context = FunctionBuilderContext::new();
            let mut builder = FunctionBuilder::new(&mut body, &mut context);
            compiler.compile_function_body(&mut builder, &mut FnState::new(), &checked, None).unwrap();
            builder.seal_all_blocks();
            builder.finalize(compiler.module.target_config());

            let bound = |id| match id {
                RuntimeId::Slot(slot) => compiler.runtime.imports[slot].bound.unwrap(),
                RuntimeId::Bound(id) => id,
            };
            let own = bound(compiler.runtime.own_call);
            let record = bound(compiler.runtime.task_record_panic);
            let legacy_fail = bound(compiler.runtime.fail);
            let calls = |inst: Inst, id: FuncId| match &body.dfg.insts[inst] {
                InstructionData::Call { func_ref, .. } => match &body.dfg.ext_funcs[*func_ref].name {
                    ExternalName::User(name) => body.params.user_named_funcs()[*name].index == id.as_u32(),
                    _ => false,
                },
                _ => false,
            };
            let all: Vec<_> = body.layout.blocks().flat_map(|b| body.layout.block_insts(b)).collect();
            let find_call = |key: &str| {
                let matches: Vec<_> = all.iter().copied()
                    .filter(|&i| calls(i, compiler.funcs[key].0)).collect();
                let [only] = matches.as_slice() else { panic!("expected one call to {key}: {body}"); };
                *only
            };
            let l_call = find_call(left);
            let r_call = find_call(right);
            assert!(all.iter().position(|&i| i == l_call).unwrap()
                < all.iter().position(|&i| i == r_call).unwrap(), "{body}");
            let l = body.dfg.inst_results(l_call)[0];
            let r = body.dfg.inst_results(r_call)[0];
            assert_eq!(body.dfg.value_type(l), width);
            assert_eq!(body.dfg.value_type(r), width);

            let compare = all.iter().copied().find(|&inst| {
                if !matches!(&body.dfg.insts[inst], InstructionData::IntCompare {
                    opcode: Opcode::Icmp, cond: IntCC::Equal, ..
                }) {
                    return false;
                }
                let args = body.dfg.inst_args(inst);
                body.dfg.resolve_aliases(args[0]) == l && body.dfg.resolve_aliases(args[1]) == r
            }).expect("actual comparison must consume the two ordered checked results");
            let branch = |block| {
                let term = body.layout.last_inst(block).unwrap();
                assert_eq!(body.dfg.insts[term].opcode(), Opcode::Brif, "{body}");
                let targets = body.dfg.insts[term]
                    .branch_destination(&body.dfg.jump_tables, &body.dfg.exception_tables);
                [targets[0].block(&body.dfg.value_lists), targets[1].block(&body.dfg.value_lists)]
            };
            let [_, failure] = branch(body.layout.inst_block(compare).unwrap());
            let calls_in = |block, id| body.layout.block_insts(block).filter(|&i| calls(i, id)).count();
            assert_eq!(calls_in(failure, record), 1, "{body}");
            let [recover, fallback] = branch(failure);
            assert_eq!(calls_in(recover, legacy_fail), 0, "{body}");
            assert_eq!(calls_in(fallback, legacy_fail), 1, "{body}");

            let own_kind = |inst| {
                if !calls(inst, own) { return None; }
                let kind = body.dfg.resolve_aliases(body.dfg.inst_args(inst)[0]);
                let ValueDef::Result(value, _) = body.dfg.value_def(kind) else { return None };
                match body.dfg.insts[value] {
                    InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } => Some(imm.bits()),
                    _ => None,
                }
            };
            let allocated = all.iter().copied().filter(|&i| own_kind(i) == Some(220)).collect::<Vec<_>>();
            let released = body.layout.block_insts(recover).filter(|&i| own_kind(i) == Some(222))
                .collect::<Vec<_>>();
            let [allocated] = allocated.as_slice() else { panic!("{body}"); };
            let [released] = released.as_slice() else { panic!("{body}"); };
            assert_eq!(body.dfg.resolve_aliases(body.dfg.inst_args(*released)[1]),
                body.dfg.inst_results(*allocated)[0], "{body}");

            let jump = body.layout.last_inst(recover).unwrap();
            assert_eq!(body.dfg.insts[jump].opcode(), Opcode::Jump, "{body}");
            let exit = body.dfg.insts[jump].branch_destination(&body.dfg.jump_tables, &body.dfg.exception_tables)
                [0].block(&body.dfg.value_lists);
            assert_eq!(body.dfg.insts[body.layout.last_inst(exit).unwrap()].opcode(), Opcode::Return, "{body}");
        }
    }

    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn native_checked_task_minimum_arithmetic_repairs_only_the_signed_overflow_pair() {
        use cranelift_codegen::ir::{ExternalName, InstructionData, Inst, Opcode, ValueDef};

        let build = in_memory_build(include_str!(
            "../../../tests/fixtures/CheckedTaskSignedMinWrap.wang"
        ));
        assert_eq!(build.program.checked_task_leaf_workers().collect::<Vec<_>>(),
            [("m0::wrap_worker", CheckedTaskLeafLink::Unlinked)]);
        let mut compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        assert!(compiler.checked_leaf_workers.contains("m0::wrap_worker"));
        assert!(compiler.checked_leaf_frames.contains("m0::derive_minus_one"));

        let key = "m0::wrap_worker";
        let (id, sig) = compiler.funcs[key].clone();
        let checked = compiler.program.functions[key].clone();
        let mut body = cranelift_codegen::ir::Function::with_name_signature(
            UserFuncName::user(0, id.as_u32()), sig,
        );
        let mut context = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut body, &mut context);
        compiler.compile_function_body(&mut builder, &mut FnState::new(), &checked, None).unwrap();
        builder.seal_all_blocks();
        builder.finalize(compiler.module.target_config());

        let first = compiler.funcs["m0::wrap_left"].0;
        let second = compiler.funcs["m0::wrap_right"].0;
        let calls = |inst: Inst, id: FuncId| {
            let InstructionData::Call { func_ref, .. } = &body.dfg.insts[inst] else { return false };
            let ExternalName::User(name) = &body.dfg.ext_funcs[*func_ref].name else { return false };
            body.params.user_named_funcs()[*name].index == id.as_u32()
        };
        let defining = |value: Value| {
            let ValueDef::Result(inst, _) = body.dfg.value_def(body.dfg.resolve_aliases(value))
                else { panic!("expected an actual instruction for {value}: {body}"); };
            inst
        };
        let args = |inst| body.dfg.inst_args(inst).iter().copied()
            .map(|arg| body.dfg.resolve_aliases(arg)).collect::<Vec<_>>();
        let constant = |value| match &body.dfg.insts[defining(value)] {
            InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } => Some(imm.bits()),
            _ => None,
        };
        let all: Vec<_> = body.layout.blocks().flat_map(|b| body.layout.block_insts(b)).collect();
        let operand_calls: Vec<_> = all.iter().copied()
            .filter(|&op| calls(op, first) || calls(op, second)).collect();
        let arithmetic: Vec<_> = all.iter().copied()
            .filter(|&i| matches!(body.dfg.insts[i].opcode(), Opcode::Sdiv | Opcode::Srem)).collect();
        assert_eq!(operand_calls.len(), 4, "{body}");
        assert_eq!(arithmetic.iter().map(|&i| body.dfg.insts[i].opcode()).collect::<Vec<_>>(),
            [Opcode::Sdiv, Opcode::Srem], "{body}");

        for (i, op) in arithmetic.into_iter().enumerate() {
            let op_args = args(op);
            let select = defining(op_args[1]);
            assert_eq!(body.dfg.insts[select].opcode(), Opcode::Select, "{body}");
            let select_args = args(select);
            let original_lhs = op_args[0];
            let original_rhs = select_args[2];
            assert_eq!(body.dfg.value_type(original_lhs), types::I64, "{body}");
            assert_eq!(body.dfg.value_type(original_rhs), types::I64, "{body}");
            assert_eq!(defining(original_lhs), operand_calls[2*i], "{body}");
            assert_eq!(defining(original_rhs), operand_calls[2*i+1], "{body}");
            assert!(calls(operand_calls[2*i], first) && calls(operand_calls[2*i+1], second), "{body}");
            assert_eq!(constant(select_args[1]), Some(1), "{body}");

            let pair = defining(select_args[0]);
            assert_eq!(body.dfg.insts[pair].opcode(), Opcode::Band, "{body}");
            for (guard, input, expected) in [
                (args(pair)[0], original_lhs, i64::MIN),
                (args(pair)[1], original_rhs, -1),
            ] {
                let comparison = defining(guard);
                assert!(matches!(&body.dfg.insts[comparison], InstructionData::IntCompare {
                    opcode: Opcode::Icmp, cond: IntCC::Equal, ..
                }), "{body}");
                assert_eq!(args(comparison)[0], input, "{body}");
                assert_eq!(constant(args(comparison)[1]), Some(expected), "{body}");
            }
        }
    }

    #[test]
    fn native_checked_sequence_membership_emits_structural_reads() {
        use cranelift_object::object::{self, Object, ObjectSymbol};

        let build = in_memory_build(include_str!(
            "../../../tests/fixtures/CheckedSequenceMembership.wang"
        ));
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        let (bytes, _, _) = compiler.compile().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(file.format(), object::BinaryFormat::Coff);
        assert_eq!(file.architecture(), object::Architecture::X86_64);
        // Checked nested membership scans and compares slots. The separate
        // scalar control still imports the original membership primitive.
        for symbol in ["wang_list_len", "wang_list_get", "wang_list_contains"] {
            assert!(file.symbols().any(|entry| {
                entry.is_undefined() && entry.name().ok() == Some(symbol)
            }), "{symbol}");
        }
    }

    #[test]
    fn native_named_enum_runtime_bool_emits_coff() {
        use cranelift_object::object::{self, Object, ObjectSymbol};

        let build = in_memory_build(include_str!(
            "../../../tests/fixtures/NamedEnumRuntimeBool.wang"
        ));
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        let (bytes, _, _) = compiler.compile().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(file.format(), object::BinaryFormat::Coff);
        assert_eq!(file.architecture(), object::Architecture::X86_64);
        assert!(file.symbols().any(|symbol| {
            symbol.is_undefined() && symbol.name().ok() == Some("wang_str_starts")
        }));
    }

    #[test]
    fn native_checked_mixed_numeric_assertions_emit_coff() {
        use cranelift_object::object::{self, Object};

        let build = in_memory_build(include_str!(
            "../../../tests/fixtures/CheckedMixedNumericAssertions.wang"
        ));
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        let (bytes, _, _) = compiler.compile().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(file.format(), object::BinaryFormat::Coff);
        assert_eq!(file.architecture(), object::Architecture::X86_64);
    }

    #[test]
    fn native_interface_without_linked_impl_compiles_to_runtime_failure() {
        use cranelift_object::object::{self, Object};

        // An optional service interface can be compiled without any linked
        // implementation (e.g. a hardware provider module not imported). The
        // dead dispatch path must compile and fail at runtime, not reject the
        // whole translation unit as unsupported.
        let build = in_memory_build(r#"
            interface Service { fn Close(); }
            class Holder { services: List<Service>; }
            fn close_all(h: Holder) {
                if (h.services.Len() > 0) { h.services.Get(0).Close(); }
            }
            fn main() {}
        "#);
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        let (bytes, _, _) = compiler.compile().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(file.format(), object::BinaryFormat::Coff);
        assert_eq!(file.architecture(), object::Architecture::X86_64);
    }

    #[test]
    fn native_any_class_requires_exact_constructor_keys() {
        // Only legal declarations. Rejections below classify keys in memory;
        // no mismatched cast expression is constructed or executed.
        let build = in_memory_build(r#"
            interface Caption { fn label() -> string; }
            interface Other { fn label() -> string; }
            class Badge implements Caption {
                title: string;
                fn label() -> string { return self.title; }
            }
            class Tile { title: string; }
            fn main() {}
        "#);
        let p = build.program.as_ref();
        let owner = p.entry;
        let badge = format!("m{owner}::Badge");
        let tile = format!("m{owner}::Tile");
        let caption = format!("m{owner}::Caption");
        let other = format!("m{owner}::Other");
        let foreign = format!("m{}::Badge", p.modules.len());
        assert!(p.structs.contains_key(&tile) && p.interfaces.contains_key(&other));
        let source = Some(badge.as_str());
        assert_eq!(prove_any_class(p, source, &badge, &badge), Ok(()));
        assert_eq!(prove_any_class(p, source, &caption, &caption), Ok(()));
        assert_eq!(prove_any_class(p, source, &badge, &caption), Ok(()));
        for (origin, written, result) in [
            (None, &badge, &badge),
            (Some(caption.as_str()), &caption, &caption),
            (Some(foreign.as_str()), &badge, &badge),
            (source, &foreign, &foreign),
            (source, &tile, &tile),
            (source, &other, &other),
            (source, &tile, &caption),
            (source, &foreign, &caption),
            (Some(tile.as_str()), &caption, &caption),
        ] {
            assert_eq!(prove_any_class(p, origin, written, result), Err(ANY_CLASS_ERROR));
        }
    }

    #[test]
    fn native_any_string_requires_literal_value_provenance() {
        fn lower(source: &str) -> Result<(), String> {
            let build = in_memory_build(source);
            AotCompiler::new(&build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false)
                .and_then(|compiler| compiler.compile())
                .map(|_| ())
        }

        lower(r#"
            fn main() {
                let text = "猫\0A";
                let first: any = text;
                let second: any = first;
                let copy = second as string;
                Io.Println(copy);
                var same: any = "old";
                same = "";
                let empty = same as string;
                Io.Println(empty.Len());
            }
        "#).unwrap();

        // These are compile-only inputs. A frontend error, a different
        // unsupported feature or an emitted object is not this refusal.
        for (case, source) in [
            ("number", r#"fn main() { let x: any = 42; let y = x as string; }"#),
            ("replaced", r#"fn main() { var x: any = "a"; x = 1; let y = x as string; }"#),
            ("dynamic parameter", r#"
                fn read(x: any) -> string { return x as string; }
                fn main() { Io.Println(read("a")); }
            "#),
            ("typed parameter", r#"
                fn read(x: string) -> string { let a: any = x; return a as string; }
                fn main() { Io.Println(read("a")); }
            "#),
            ("join", r#"
                fn read(b: bool) -> string {
                    var x: any = "a";
                    if (b) { x = 1; }
                    return x as string;
                }
                fn main() { Io.Println(read(false)); }
            "#),
            ("loop", r#"
                fn read(b: bool) -> string {
                    var x: any = "a";
                    var more = b;
                    while (more) { x = 1; more = false; }
                    return x as string;
                }
                fn main() { Io.Println(read(false)); }
            "#),
            ("opaque field", r#"
                class Boxed { text: any; }
                fn main() {
                    let holder = new Boxed { text: "a" };
                    let y = holder.text as string;
                }
            "#),
            ("ordered slot", r#"
                fn main() {
                    let doc = Json.Order.New();
                    Json.Order.Set(doc, "k", "a");
                    let y = Json.Order.Get(doc, "k") as string;
                }
            "#),
        ] {
            let message = lower(source).expect_err(case);
            assert!(message.contains("E_NATIVE_ANY_STRING: cannot cast"), "{case}: {message}");
        }
    }

    #[test]
    fn explicit_parameter_functions_are_not_native_linkage_exports() {
        let build = in_memory_build(r#"
            class Cell { v: int32; }
            pub fn Own(take x: Cell) -> int32 { return x.v; }
            pub fn Mutate(var x: Cell) { x.v += 1; }
            pub fn Read(v: int32) -> int32 { return v; }
            fn main() { let x = new Cell {v: 1}; Mutate(x); Io.Println(Read(Own(x))); }
        "#);
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let declarations = compiler.module.declarations();
        assert_eq!(declarations.get_function_decl(compiler.funcs["m0::Own"].0).linkage, Linkage::Local);
        assert_eq!(declarations.get_function_decl(compiler.funcs["m0::Mutate"].0).linkage, Linkage::Local);
        assert_eq!(declarations.get_function_decl(compiler.funcs["m0::Read"].0).linkage, Linkage::Export);
        assert!(compiler.compile().is_ok());
    }

    #[test]
    fn native_eliminates_only_successfully_evaluated_pure_calls() {
        fn main_has_call(source: &str) -> bool {
            use cranelift_codegen::ir::Opcode;
            let build = in_memory_build(source);
            let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
            let f = compiler.program.functions["m0::main"].clone();
            let (id, sig) = compiler.funcs["m0::main"].clone();
            let mut body = cranelift_codegen::ir::Function::with_name_signature(
                UserFuncName::user(0, id.as_u32()), sig,
            );
            let mut context = FunctionBuilderContext::new();
            let mut builder = FunctionBuilder::new(&mut body, &mut context);
            compiler.compile_function_body(&mut builder, &mut FnState::new(), &f, None).unwrap();
            builder.seal_all_blocks();
            builder.finalize(compiler.module.target_config());
            body.layout.blocks().flat_map(|b| body.layout.block_insts(b))
                .any(|i| body.dfg.insts[i].opcode() == Opcode::Call)
        }

        assert!(!main_has_call(
            "@Pure fn add(x:int32) -> int32 { return x+1; } fn main() -> int32 { return add(41); }",
        ));
        assert!(main_has_call(
            "fn add(x:int32) -> int32 { return x+1; } fn main() -> int32 { return add(41); }",
        ));
        assert!(!main_has_call(
            "fn add(x:int32) -> int32 { return x+1; } @ConstEval fn main() -> int32 { return add(41); }",
        ));
        assert!(main_has_call(
            "@Pure fn div(x:int32) -> int32 { return x/(x-x); } fn main() -> int32 { return div(41); }",
        ));
        assert!(main_has_call(
            "@Pure fn add(x:int64) -> int64 { return x+1; } fn main() -> int64 { return add(Time.NowMs()); }",
        ));
    }

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    #[test]
    fn hosted_targets_emit_real_relocatable_objects() {
        use cranelift_object::object::{
            self, Architecture, BinaryFormat, Object, ObjectKind, ObjectSection, ObjectSymbol,
        };

        // Cranelift is built for the host ISA, not every cross architecture.
        // Exercise both hosted object formats without opting into a new ISA.
        let architecture = if cfg!(target_arch = "aarch64") {
            Architecture::Aarch64
        } else {
            Architecture::X86_64
        };
        let build = in_memory_build("fn main() -> int32 { return 7; }");
        for (system, format, text) in [
            ("unknown-linux-musl", BinaryFormat::Elf, ".text"),
            ("apple-darwin", BinaryFormat::MachO, "__text"),
        ] {
            let target = format!("{}-{system}", std::env::consts::ARCH);
            let (bytes, _, _) = AotCompiler::new(&build, false, Some(&target), Vec::new(), false)
                .unwrap()
                .compile()
                .unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            assert_eq!(file.format(), format, "{target}");
            assert_eq!(file.architecture(), architecture, "{target}");
            assert_eq!(file.kind(), ObjectKind::Relocatable, "{target}");
            let code = file.section_by_name(text).expect("compiled Wang code section");
            assert!(!code.data().unwrap().is_empty(), "{target}");
            assert!(code.relocations().next().is_some(), "{target}");
            assert!(file.symbols().any(|s| {
                s.is_undefined()
                    && s.name().is_ok_and(|name| name.trim_start_matches('_') == "wang_capture_args")
            }), "{target}: expected a relocation dependency on the hosted runtime");
        }
    }

    #[test]
    fn concrete_scalar_generic_instances_use_private_real_register_signatures() {
        use cranelift_object::object::{self, Object, ObjectSymbol, SymbolScope};
        let build = in_memory_build(r#"
            @Specialize fn pass<T>(value:T)->T { return value; }
            fn main() { Io.Println(pass(1.25)); Io.Println(pass(true)); }
        "#);
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        assert!(!compiler.funcs.contains_key("m0::pass"));
        let instances: Vec<_> = compiler.program.functions.values()
            .filter(|f| f.generic_instance.is_some()).collect();
        assert_eq!(instances.len(), 2);
        let declarations = compiler.module.declarations();
        for function in instances {
            let (id, sig) = &compiler.funcs[&function.key];
            let expected = if function.ret == Type::Bool { types::I8 } else { types::F64 };
            assert_eq!(sig.params[0].value_type, expected);
            assert_eq!(sig.returns[0].value_type, expected);
            assert_eq!(declarations.get_function_decl(*id).linkage, Linkage::Local);
        }
        let (bytes, _, _) = compiler.compile().unwrap();
        let object = object::File::parse(bytes.as_slice()).unwrap();
        let emitted: Vec<_> = object.symbols().filter(|s| {
            s.name().is_ok_and(|n| n.trim_start_matches('_').starts_with("wang_specialized_"))
        }).collect();
        assert_eq!(emitted.len(), 2);
        assert!(emitted.iter().all(|s| s.is_definition() && s.scope() == SymbolScope::Compilation));
        assert!(!object.symbols().any(|s| {
            s.name().is_ok_and(|n| n.trim_start_matches('_') == "wang_bits_f64")
        }), "direct scalar instances do not use the erased float adapter");
    }

    #[test]
    fn concrete_nominal_bound_uses_private_class_handle_signatures() {
        use cranelift_object::object::{self, Object, ObjectSymbol, SymbolScope};
        let program = wang_core::driver::build_sources("main.wang", &[
            ("main.wang".into(), include_str!("../../../tests/fixtures/nominal-bounded-generics/main.wang").into()),
            ("rules.wang".into(), include_str!("../../../tests/fixtures/nominal-bounded-generics/rules.wang").into()),
            ("other.wang".into(), include_str!("../../../tests/fixtures/nominal-bounded-generics/other.wang").into()),
        ]).unwrap();
        let build = Build::from_checked(program, std::path::PathBuf::from("."), "bounded", "0.1.0");
        let compiler = AotCompiler::new(&build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false).unwrap();
        let functions: Vec<_> = compiler.program.functions.values()
            .filter(|f| f.generic_instance.is_some()).collect();
        assert_eq!(functions.len(), 2);
        let mut symbols = Vec::new();
        for f in functions {
            assert!(matches!(f.params[0].1, Type::Struct(_)));
            let origin = f.generic_instance.as_ref().unwrap();
            assert!(!compiler.funcs.contains_key(&origin.template));
            let (id, sig) = &compiler.funcs[&f.key];
            assert_eq!(sig.params.iter().map(|p| p.value_type).collect::<Vec<_>>(),
                [types::I64, types::I64, types::I8]);
            assert_eq!(sig.returns[0].value_type, types::I64);
            assert_eq!(compiler.module.declarations().get_function_decl(*id).linkage, Linkage::Local);
            symbols.push(symbol_for(&f.key));
        }
        let (bytes, _, _) = compiler.compile().unwrap();
        let object = object::File::parse(bytes.as_slice()).unwrap();
        for symbol in symbols {
            let emitted = object.symbols().find(|entry| entry.name().ok() == Some(symbol.as_str())).unwrap();
            assert!(emitted.is_definition() && emitted.scope() == SymbolScope::Compilation);
        }
    }

    #[test]
    fn concrete_scalar_generic_instances_for_methods_use_checked_receiver_abi() {
        let build = in_memory_build(r#"
            class Choice {
                prefer:bool;
                @Specialize fn Pick<T>(a:T,b:T)->T { if (self.prefer) { return a; } return b; }
            }
            fn main() {
                let owner = new Choice {prefer:true};
                Io.Println(owner.Pick(1.25,2.5));
                Io.Println(owner.Pick(false,true));
            }
        "#);
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        assert!(!compiler.funcs.contains_key("m0::Choice::Pick"));
        let methods: Vec<_> = compiler.program.functions.values()
            .filter(|f| f.generic_instance.is_some()).collect();
        assert_eq!(methods.len(), 2);
        let declarations = compiler.module.declarations();
        for method in methods {
            assert!(method.key.starts_with("m0::Choice::"));
            let (id, sig) = &compiler.funcs[&method.key];
            let scalar = if method.ret == Type::Bool { types::I8 } else { types::F64 };
            let args: Vec<_> = sig.params.iter().map(|p| p.value_type).collect();
            assert_eq!(args, [types::I64, scalar, scalar]);
            assert_eq!(sig.returns[0].value_type, scalar);
            let decl = declarations.get_function_decl(*id);
            assert_eq!(decl.linkage, Linkage::Local);
            assert!(symbol_for(&method.key).starts_with("wang_specialized_"));
        }
        assert!(compiler.compile().is_ok());
    }

    #[test]
    fn ordinary_ordered_scalar_methods_emit_nominal_receivers_and_exact_slot_carriers() {
        use cranelift_object::object::{self, Object, ObjectSymbol, SymbolScope};

        let build = in_memory_build(r#"
            class First {
                choose: bool;
                fn Pick<T,U>(fallback:U, value:T) -> T {
                    if (self.choose) { return value; }
                    return value;
                }
            }
            class Second {
                choose: bool;
                fn Pick<T,U>(fallback:U, value:T) -> T { return value; }
            }
            fn make_first() -> First { return new First { choose:true }; }
            fn main() {
                let next:float32 = 1.25;
                let first = make_first();
                let second = new Second { choose:false };
                let score:float32 = first.Pick(false,next);
                let reversed:bool = first.Pick(next,true);
                let label:string = second.Pick(7,"ready");
                Io.Println(score);
                Io.Println(reversed);
                Io.Println(label);
            }
        "#);
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let mut expected = std::collections::BTreeSet::new();
        let mut signatures = 0;
        for method in compiler.program.functions.values().filter(|f| f.generic_instance.is_some()) {
            let origin = method.generic_instance.as_ref().unwrap();
            let (params, ret) = if origin.template.ends_with("::First::Pick") {
                if method.ret == Type::Bool {
                    ([types::I64, types::F64, types::I8], types::I8)
                } else {
                    assert_eq!(method.ret, Type::Float(wang_core::types::FloatTy::F32));
                    ([types::I64, types::I8, types::F64], types::F64)
                }
            } else {
                assert!(origin.template.ends_with("::Second::Pick"));
                assert_eq!(method.ret, Type::Str);
                ([types::I64, types::I64, types::I64], types::I64)
            };
            let (id, sig) = &compiler.funcs[&method.key];
            assert_eq!(sig.params.iter().map(|p| p.value_type).collect::<Vec<_>>(), params);
            assert_eq!(sig.returns.len(), 1);
            assert_eq!(sig.returns[0].value_type, ret);
            assert_eq!(compiler.module.declarations().get_function_decl(*id).linkage, Linkage::Local);
            assert!(expected.insert(symbol_for(&method.key)));
            signatures += 1;
        }
        assert_eq!(signatures, 3);
        let (bytes, _, _) = compiler.compile().unwrap();
        let obj = object::File::parse(bytes.as_slice()).unwrap();
        let found: std::collections::BTreeSet<_> = obj.symbols().filter_map(|sym| {
            let symbol = sym.name().ok()?.trim_start_matches('_');
            if !symbol.starts_with("wang_specialized_") { return None; }
            assert!(sym.is_definition() && sym.scope() == SymbolScope::Compilation);
            Some(symbol.to_owned())
        }).collect();
        assert_eq!(found, expected);
    }

    #[test]
    fn ordered_scalar_pairs_emit_concrete_private_register_signatures() {
        use cranelift_object::object::{self, Object, ObjectSymbol, SymbolScope};
        use wang_core::types::IntTy;

        let build = in_memory_build(r#"
            @Specialize fn pass<T,U>(other:U,value:T)->T { return value; }
            fn main() {
                let n:int16 = -7;
                Io.Println(pass(1.25,n));
                Io.Println(pass(n,1.25));
                Io.Println(pass(1.25,false));
            }
        "#);
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        assert!(!compiler.funcs.contains_key("m0::pass"));
        let instances: Vec<_> = compiler.program.functions.values()
            .filter(|f| f.generic_instance.is_some()).collect();
        assert_eq!(instances.len(), 3);
        let declarations = compiler.module.declarations();
        let carrier = |ty: &Type| match ty {
            Type::Int(IntTy::I16) => types::I64, // existing narrow scalar carrier
            Type::Float(_) => types::F64,
            Type::Bool => types::I8,
            _ => panic!("unexpected concrete scalar {ty}"),
        };
        for instance in instances {
            let tuple = &instance.generic_instance.as_ref().unwrap().concrete_types;
            let (id, sig) = &compiler.funcs[&instance.key];
            assert_eq!(tuple.len(), 2);
            assert_eq!(instance.params[0].1, tuple[1]);
            assert_eq!(instance.params[1].1, tuple[0]);
            assert_eq!(instance.ret, tuple[0]);
            assert_eq!(sig.params[0].value_type, carrier(&tuple[1]));
            assert_eq!(sig.params[1].value_type, carrier(&tuple[0]));
            assert_eq!(sig.returns[0].value_type, carrier(&tuple[0]));
            assert_eq!(declarations.get_function_decl(*id).linkage, Linkage::Local);
        }
        let (bytes, _, _) = compiler.compile().unwrap();
        let object = object::File::parse(bytes.as_slice()).unwrap();
        let symbols: Vec<_> = object.symbols().filter(|s| {
            s.name().is_ok_and(|n| n.trim_start_matches('_').starts_with("wang_specialized_"))
        }).collect();
        assert_eq!(symbols.len(), 3);
        assert!(symbols.iter().all(|s| s.is_definition() && s.scope() == SymbolScope::Compilation));
        assert!(!object.symbols().any(|s| {
            s.name().is_ok_and(|n| n.trim_start_matches('_') == "wang_bits_f64")
        }));
    }

    #[test]
    fn integer_add_instances_emit_private_concrete_windows_definitions() {
        use cranelift_object::object::{self, Object, ObjectSymbol, SymbolScope};
        use wang_core::types::{IntTy, UIntTy};

        let build = in_memory_build(r#"
            @Specialize fn merge<T>(a:T,b:T)->T { return a+b; }
            fn main() {
                let i:int8 = 127;
                let u:uint8 = 255;
                Io.Println(merge(i,i));
                Io.Println(merge(u,u));
            }
        "#);
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        assert!(!compiler.funcs.contains_key("m0::merge"));
        for ty in [Type::Int(IntTy::I8), Type::UInt(UIntTy::U8)] {
            let instance = compiler.program.functions.values().find(|f| {
                f.generic_instance.as_ref().is_some_and(|g| g.concrete_types == [ty.clone()])
            }).unwrap();
            assert_eq!(instance.ret, ty);
            assert!(instance.params.iter().all(|(_, param)| *param == ty));
            let (id, sig) = &compiler.funcs[&instance.key];
            // Width and sign are checked in Compute; both use the existing i64 ABI carrier.
            assert_eq!(sig.params.iter().map(|p| p.value_type).collect::<Vec<_>>(), [types::I64; 2]);
            assert_eq!(sig.returns.iter().map(|p| p.value_type).collect::<Vec<_>>(), [types::I64]);
            assert_eq!(compiler.module.declarations().get_function_decl(*id).linkage, Linkage::Local);
        }
        let (bytes, _, _) = compiler.compile().unwrap();
        let object = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(object.format(), object::BinaryFormat::Coff);
        assert_eq!(object.architecture(), object::Architecture::X86_64);
        let symbols: Vec<_> = object.symbols().filter(|s| {
            s.name().is_ok_and(|n| n.trim_start_matches('_').starts_with("wang_specialized_"))
        }).collect();
        assert_eq!(symbols.len(), 2);
        assert!(symbols.iter().all(|s| s.is_definition() && s.scope() == SymbolScope::Compilation));
    }

    #[test]
    fn plain_generic_free_functions_erase_no_reachable_call_abi() {
        use cranelift_object::object::{self, Object, ObjectSymbol, SymbolScope};

        let build = in_memory_build(r#"
            fn identity<T>(x:T)->T { return x; }
            fn keep<T,U>(other:U,value:T)->T { return value; }
            fn main() {
                Io.Println(identity(1.25));
                Io.Println(identity(true));
                Io.Println(keep(false,"Wang"));
            }
        "#);
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        assert!(!compiler.funcs.contains_key("m0::identity"));
        assert!(!compiler.funcs.contains_key("m0::keep"));
        let instances: Vec<_> = compiler.program.functions.values()
            .filter(|f| f.generic_instance.is_some()).collect();
        assert_eq!(instances.len(), 3);
        for f in instances {
            let carrier = |ty: &Type| match ty {
                Type::Bool => types::I8,
                Type::Float(_) => types::F64,
                Type::Str => types::I64,
                other => panic!("expected concrete signature, found {other}"),
            };
            let (id, sig) = &compiler.funcs[&f.key];
            for ((_, checked), actual) in f.params.iter().zip(&sig.params) {
                assert_eq!(carrier(checked), actual.value_type);
            }
            assert_eq!(carrier(&f.ret), sig.returns[0].value_type);
            assert_eq!(compiler.module.declarations().get_function_decl(*id).linkage, Linkage::Local);
        }
        let (bytes, _, _) = compiler.compile().unwrap();
        let object = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(object.format(), object::BinaryFormat::Coff);
        let symbols: Vec<_> = object.symbols().filter(|s| {
            s.name().is_ok_and(|n| n.trim_start_matches('_').starts_with("wang_specialized_"))
        }).collect();
        assert_eq!(symbols.len(), 3);
        assert!(symbols.iter().all(|s| s.is_definition() && s.scope() == SymbolScope::Compilation));
        assert!(!object.symbols().any(|s| {
            s.name().is_ok_and(|n| n.trim_start_matches('_') == "wang_bits_f64")
        }));
    }

    #[test]
    fn generic_class_getters_use_private_concrete_receiver_signatures() {
        use cranelift_object::object::{self, Object, ObjectSymbol, SymbolScope};

        let build = in_memory_build(r#"
            class Holder<T> {
                readonly field:T;
                fn get()->T { return self.field; }
            }
            fn main() {
                let a = new Holder { field:1.25 };
                let b = new Holder { field:true };
                let c = new Holder { field:"neko" };
                Io.Println(a.get());
                Io.Println(b.get());
                Io.Println(c.get());
            }
        "#);
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        assert!(!compiler.funcs.contains_key("m0::Holder::get"));
        let instances: Vec<_> = compiler.program.structs.values()
            .filter(|s| s.generic_instance.is_some()).collect();
        assert_eq!(instances.len(), 3);
        for def in instances {
            let key = format!("{}::get", def.key);
            let getter = &compiler.program.functions[&key];
            assert_eq!(getter.ret, def.fields[0].1);
            let carrier = match getter.ret {
                Type::Bool => types::I8,
                Type::Float(_) => types::F64,
                Type::Str => types::I64,
                ref other => panic!("nonconcrete getter {other}"),
            };
            let (id, sig) = &compiler.funcs[&key];
            assert_eq!(sig.params.len(), 1);
            assert_eq!(sig.params[0].value_type, types::I64);
            assert_eq!(sig.returns[0].value_type, carrier);
            assert_eq!(compiler.module.declarations().get_function_decl(*id).linkage, Linkage::Local);
        }
        let (bytes, _, _) = compiler.compile().unwrap();
        let object = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(object.format(), object::BinaryFormat::Coff);
        let symbols: Vec<_> = object.symbols().filter(|s| {
            s.name().is_ok_and(|n| n.trim_start_matches('_').starts_with("wang_specialized_"))
        }).collect();
        assert_eq!(symbols.len(), 3);
        assert!(symbols.iter().all(|s| s.is_definition() && s.scope() == SymbolScope::Compilation));
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn win64_distinct_checked_functions_keep_distinct_coff_symbols() {
        use cranelift_object::object::{self, Object, ObjectSymbol};

        let build = in_memory_build(r#"
            class Score {
                n: int32;
                fn value() -> int32 { return self.n + 1; }
            }
            fn Score__value() -> int32 { return 12; }
            fn 猫() -> int32 { return 9; }
            fn 狗() -> int32 { return 2; }
            fn main() {
                let s = new Score { n: 7 };
                Io.Println(s.value() + Score__value() + 猫() + 狗());
            }
        "#);
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        let module = build.program.entry;
        let keys = ["Score::value", "Score__value", "猫", "狗"]
            .map(|name| format!("m{module}::{name}"));
        let mut ids = std::collections::BTreeSet::new();
        let mut labels = std::collections::BTreeSet::new();
        for key in &keys {
            assert!(ids.insert(compiler.funcs[key].0.as_u32()), "{key}");
            assert!(labels.insert(symbol_for(key)), "{key}");
        }
        assert_eq!(symbol_for(&keys[1]), format!("wang_m{module}__Score__value"));

        let (bytes, _, _) = compiler.compile().unwrap();
        let object = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(object.format(), object::BinaryFormat::Coff);
        for label in labels {
            assert_eq!(object.symbols().filter(|symbol| {
                symbol.is_definition() && symbol.name().ok() == Some(label.as_str())
            }).count(), 1, "{label}");
        }
    }

    #[test]
    fn value_struct_calls_do_not_import_object_storage() {
        let build = in_memory_build(r#"
            struct Sample { x: float32; id: int32; y: float32; }
            fn swap(v: Sample) -> Sample {
                return new Sample { y: v.x, id: v.id, x: v.y };
            }
            fn main() {
                var p = new Sample { id: -3, x: 1.5, y: 2.5 };
                let original = p;
                p = swap(p);
                Io.Println(p.x);
                Io.Println(original.y);
                Io.Println(p.id);
            }
        "#);
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let key = format!("m{}::swap", build.program.entry);
        let sig = &compiler.funcs[&key].1;
        assert_eq!(sig.params[0].value_type, types::I32X4);
        assert_eq!(sig.returns[0].value_type, types::I32X4);
        let (object, _, _) = compiler.compile().unwrap();
        for symbol in ["wang_obj_new", "wang_obj_get", "wang_obj_set"] {
            assert!(!object.windows(symbol.len()).any(|s| s == symbol.as_bytes()), "{symbol}");
        }
    }

    #[test]
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn interface_dispatch_objects_are_reproducible() {
        let source = r#"
            interface Score { fn score() -> int; }
            class Alpha implements Score {
                n: int;
                fn score() -> int { return self.n + 1; }
            }
            class Beta implements Score {
                n: int;
                fn score() -> int { return self.n + 2; }
            }
            fn evaluate(s: Score) -> int { return s.score(); }
            fn main() {
                Io.Println(evaluate(new Alpha { n: 10 }));
                Io.Println(evaluate(new Beta { n: 20 }));
            }
        "#;
        // Emit only: stay on the compiled-in architecture and require no C toolchains.
        let arch = Triple::host().architecture;
        for suffix in ["pc-windows-msvc", "unknown-linux-musl", "apple-darwin"] {
            let target = format!("{arch}-{suffix}");
            let emit = || {
                // Every check independently seeds the maps used by AOT.
                let build = in_memory_build(source);
                AotCompiler::new(&build, false, Some(&target), Vec::new(), false)
                    .unwrap()
                    .compile()
                    .unwrap()
                    .0
            };
            let expected = emit();
            for attempt in 1..=12 {
                assert!(emit() == expected, "{target} object changed on build {attempt}");
            }
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn float64_extrema_lower_without_hosted_runtime_wrappers() {
        use cranelift_object::object::{self, Object, ObjectSymbol};
        let source = include_str!("../tests/fixtures/OrdinaryFloat64Extrema.wang");
        let build = in_memory_build(source);
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        let (bytes, _, _) = compiler.compile().unwrap();
        let object = object::File::parse(bytes.as_slice()).unwrap();
        assert!(!object.symbols().any(|symbol| {
            symbol.is_undefined() && matches!(symbol.name().ok(), Some("wang_math_min" | "wang_math_max"))
        }));
    }

    #[test]
    fn staged_publication_requires_final_self_link_selection() {
        assert!(LinkRequirement::StagedWin64.check(false).is_err());
        assert!(LinkRequirement::StagedWin64.check(true).is_ok());
        assert!(LinkRequirement::Configured.check(false).is_ok());
        assert!(LinkRequirement::Configured.check(true).is_ok());
    }

    #[test]
    fn test_annotation_recognizes_exact_pascal_case() {
        assert!(!annotation_is_test("test"));
        assert!(annotation_is_test("Test"));
        assert!(!annotation_is_test("skip"));
        assert!(annotation_is_skip("Skip"));
        assert!(annotation_is_skip("Ignore"));
        assert!(!annotation_is_skip("test"));
    }
}
