mod async_view;
mod typed_tasks;

// A stock serial proof owns a bounded list of sites, never a pool per site.
pub(crate) const MAX_STOCK_TYPED_PAIRS: usize = 8;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) const MAX_STOCK_HELPER_CALLS: usize = 8;
pub(crate) const MAX_STOCK_TYPED_GROUP: usize = 4;
mod task_capture_literals;
mod task_capture_safety;
pub use task_capture_safety::{E_TASK_CAPTURE_UNSAFE, E_THREAD_SAFE_MUTATION};
mod shared_write;
pub use shared_write::E_UNSYNCED_SHARED_WRITE;
mod definite_return;
mod extensions;
mod initialization;
mod initialization_order;
mod inline_array;
mod packed_local;
mod packed_list;
mod packed_read;
mod payload_enum;
mod patterns;
mod generic_class;
mod specialization;
mod derive;
pub(crate) mod derive_selector;
mod nominal_bound;
mod sum;

pub use generic_class::is_generic_class_instance_key;
pub use specialization::{is_scalar_instance_name, GenericInstance, SCALAR_INSTANCE_LIMIT};
mod window;
mod watch_body;
pub(crate) use watch_body::{BodyProofs, WatchBodyCheck};
pub use watch_body::WatchBodyStats;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use crate::ast::*;
use crate::ir::{AsyncResult, Fma32, Integer, IntegerShift, SimdImmediateError, SimdOp};
use crate::source::{Diagnostic, SourceFile, Span};
use crate::types::{FloatTy, InlineFamily, InlineSum, InlineVariant, IntTy, SumPayload, SumWidth, Type, UIntTy};

/// Suggest the canonical Go-style full spelling for a rejected short type
/// name, e.g. `i64` -> `int64`. Returns `None` for unknown names.
fn full_type_spelling(name: &str) -> Option<&'static str> {
    Some(match name {
        "i8" => "int8",
        "i16" => "int16",
        "i32" => "int32",
        "i64" => "int64",
        "u8" => "uint8",
        "u16" => "uint16",
        "u32" => "uint32",
        "u64" => "uint64",
        "f32" => "float32",
        "f64" => "float64",
        _ => return None,
    })
}

pub fn is_builtin_namespace(name: &str) -> bool {
    matches!(
        name,
        "Io" | "Math"
            | SimdOp::MODULE
            | "Time"
            | "Thread"
            | "Random"
            | "Fs"
            | "Os"
            | "Net"
            | "Json"
            | "Yaml"
            | "Reflect"
            | "List"
            | "Map"
            | "Set"
            | "Queue"
            | "Channel"
            | "Task"
            | "Cancel"
            | "Cancellation"
            | "Log"
            | "Uuid"
            | "Crypto"
            | "Bytes"
            | "Compress"
            | "Http"
            | "Mock"
            | "Sys"
            | "Ptr"
            | "Lib"
            | "Rc"
            | "Arc"
            | "Weak"
            | "Arena"
            | "Runtime"
            | "Result"
            | "Option"
    )
}

/// Walk an `a.b.c` field chain, returning (root alias, full dotted name, span).
/// Returns `None` when the callee is not an Ident-rooted Field chain.
fn dotted_builtin_chain(expr: &Expr) -> Option<(String, String, Span)> {
    let mut parts: Vec<String> = Vec::new();
    let mut cur = expr;
    loop {
        match &cur.kind {
            ExprKind::Field { base, name } => {
                parts.push(name.clone());
                cur = base;
            }
            ExprKind::Ident(alias) if !parts.is_empty() => {
                parts.push(alias.clone());
                break;
            }
            _ => return None,
        }
    }
    parts.reverse();
    let alias = parts[0].clone();
    let full = parts.join(".");
    Some((alias, full, expr.span))
}

#[derive(Clone, Debug)]
pub struct ModuleUnit {
    pub id: usize,
    pub path: String,
    pub source: Arc<SourceFile>,
    pub ast: ModuleAst,
    pub aliases: HashMap<String, usize>,
    /// Loader-proven direct file aliases, not package links or implicit fallbacks.
    pub(crate) source_file_aliases: HashSet<String>,
    pub package_root: PathBuf,
    pub is_dep: bool,
}

#[derive(Clone, Debug)]
pub struct CheckedModule {
    pub id: usize,
    pub path: String,
    pub source: Arc<SourceFile>,
    pub aliases: HashMap<String, usize>,
    pub(crate) source_file_aliases: HashSet<String>,
    /// A virtual link collided with another import on the same local alias.
    /// Preserve the lossy resolution for ordinary loads, not as a hot owner proof.
    pub(crate) ambiguous_link_target: bool,
    /// Declared package name and resolved module ID, in source order.
    /// File imports are not package capabilities, even if the stems coincide.
    pub package_imports: Vec<(String, usize)>,
    pub package_root: PathBuf,
    pub is_dep: bool,
}

#[derive(Clone, Debug)]
pub struct FnDef {
    pub key: String,
    pub module: usize,
    pub name: String,
    pub type_params: Vec<String>,
    pub params: Vec<(String, Type)>,
    pub take_params: std::sync::Arc<[usize]>,
    pub mutable_params: std::sync::Arc<[usize]>,
    pub generic_instance: Option<GenericInstance>,
    pub ret: Type,
    pub body: Option<Block>,
    pub(crate) statements: crate::ir::FunctionBody,
    pub annotations: Vec<Annotation>,
    pub span: Span,
    pub is_pub: bool,
    pub is_extern: bool,
    pub is_async: bool,
    /// DLL name for an `extern "dll" { ... }` binding; `None` otherwise.
    pub dll: Option<String>,
}

impl FnDef {
    pub fn is_specialization_template(&self) -> bool {
        self.has_qualified_generic_slots()
            || self.annotations.iter().any(|a| a.name == specialization::MARKER)
    }

    pub(crate) fn has_qualified_generic_slots(&self) -> bool {
        matches!(self.ret, Type::GenericSlot { .. })
            || self.params.iter().any(|(_, ty)| {
                matches!(ty, Type::GenericSlot { declaration, .. } if declaration == &self.key)
            })
    }
}

#[derive(Clone, Debug)]
pub struct StructDef {
    pub key: String,
    pub module: usize,
    pub name: String,
    pub is_value: bool,
    pub type_params: Vec<String>,
    pub generic_instance: Option<GenericInstance>,
    pub implements: Vec<String>,
    pub fields: Vec<(String, Type, Vec<Annotation>)>,
    pub readonly_fields: Vec<String>,
    pub annotations: Vec<Annotation>,
    pub span: Span,
    pub is_pub: bool,
}

#[derive(Clone, Debug)]
pub struct EnumDef {
    pub key: String,
    pub module: usize,
    pub name: String,
    pub variants: Vec<EnumVariant>,
    pub annotations: Vec<Annotation>,
    pub span: Span,
    pub is_pub: bool,
}

impl EnumDef {
    pub fn variant(&self, name: &str) -> Option<&EnumVariant> {
        self.variants.iter().find(|v| v.name == name)
    }
}

impl StructDef {
    pub fn field_type(&self, name: &str) -> Option<&Type> {
        self.fields
            .iter()
            .find(|(n, _, _)| n == name)
            .map(|(_, t, _)| t)
    }
}

#[derive(Clone, Debug)]
pub struct InterfaceDef {
    pub key: String,
    pub module: usize,
    pub name: String,
    pub methods: Vec<FnDef>,
    pub annotations: Vec<Annotation>,
    pub span: Span,
    pub is_pub: bool,
}

impl InterfaceDef {
    pub fn method(&self, name: &str) -> Option<&FnDef> {
        self.methods.iter().find(|method| method.name == name)
    }
}

fn types_compatible(left: &Type, right: &Type) -> bool {
    if matches!(left, Type::Int32x4) || matches!(right, Type::Int32x4) {
        return left == right;
    }
    left == right
        || matches!(left, Type::Any | Type::TypeParam | Type::Error)
        || matches!(right, Type::Any | Type::TypeParam | Type::Error)
        // FFI zero-copy: a `byte[]`/`memview` binds to a `ptr` parameter.
        || (matches!(left, Type::Ptr) && matches!(right, Type::Bytes | Type::MemView))
        || (matches!(right, Type::Ptr) && matches!(left, Type::Bytes | Type::MemView))
}

#[derive(Clone, Debug)]
pub struct GlobalDef {
    pub key: String,
    pub module: usize,
    pub name: String,
    pub ty: Type,
    pub mutable: bool,
    pub hot: bool,
    pub annotations: Vec<Annotation>,
    pub init: Option<Expr>,
    pub span: Span,
    pub is_pub: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Res {
    None,
    PayloadConstructor(crate::ir::PayloadCase),
    PayloadPattern { case: crate::ir::PayloadCase, binding: Option<(String, Span)> },
    /// A type-qualified constant. Its qualifier is not a runtime expression.
    EnumVariant { module: usize, value: i64 },
    Fn {
        module: usize,
        name: String,
        is_extern: bool,
        dll: Option<String>,
        take_params: std::sync::Arc<[usize]>,
        mutable_params: std::sync::Arc<[usize]>,
    },
    /// Reference to a module-level function used as a value.
    FnRef {
        module: usize,
        name: String,
    },
    Extension {
        module: usize,
        name: String,
    },
    Builtin {
        name: String,
    },
    ResultCombinator {
        name: String,
        input: crate::types::InlineSum,
        output: crate::types::InlineSum,
        callback_module: usize,
        callback_name: String,
    },
    OptionCombinator {
        name: String,
        input: crate::types::InlineSum,
        output: crate::types::InlineSum,
        callback_module: usize,
        callback_name: String,
    },
    Compute { op: crate::ir::Compute },
    IntegerShift { op: IntegerShift },
    Fma32 { op: Fma32 },
    InlineSum { variant: InlineVariant, layout: InlineSum },
    ResultPropagation { plan: crate::ir::ResultPropagation },
    ReadWindow { module: usize, reader: String },
    WriteWindow { module: usize, writer: String },
    FixedFieldIndex { lane: u8 },
    DynamicFixedFieldIndex { field: ExprId, receiver: ExprId, index: ExprId, owner: String, slot: usize },
    /// Shared executable operation; no backend repeats source-name resolution.
    Simd {
        op: SimdOp,
    },
    Method {
        name: String,
    },
    UserMethod {
        key: String,
        owner: String,
    },
    InterfaceMethod {
        interface: String,
        method: String,
    },
    Global {
        module: usize,
        name: String,
    },
    StructCtor {
        key: String,
    },
}

#[derive(Clone, Debug)]
pub struct MetaField {
    pub name: String,
    pub ty: Type,
    pub annotations: Vec<Annotation>,
}

#[derive(Clone, Debug)]
pub struct MetaType {
    pub name: String,
    pub key: String,
    pub annotations: Vec<Annotation>,
    pub fields: Vec<MetaField>,
}

#[derive(Clone, Debug)]
pub struct MetaFn {
    pub name: String,
    pub key: String,
    pub module: usize,
    pub kind: String,
    pub owner: Option<String>,
    pub annotations: Vec<Annotation>,
}

#[derive(Clone, Debug)]
pub struct MetaGlobal {
    pub name: String,
    pub key: String,
    pub annotations: Vec<Annotation>,
}

#[derive(Clone, Debug, Default)]
pub struct Reflection {
    pub types: Vec<MetaType>,
    pub functions: Vec<MetaFn>,
    pub globals: Vec<MetaGlobal>,
}

impl Reflection {
    // Legacy readers cannot report ambiguity. Leave it unresolved instead
    // of returning an arbitrary class or a lower-priority declaration.
    pub fn find_type(&self, name: &str) -> Option<&MetaType> {
        self.checked_class(name).ok().flatten()
    }

    pub fn find_fn(&self, name: &str) -> Option<&MetaFn> {
        let name = name.strip_prefix("fn:").unwrap_or(name);
        self.functions
            .iter()
            .find(|f| f.name == name || f.key == name)
    }

    pub fn find_global(&self, name: &str) -> Option<&MetaGlobal> {
        let name = name.strip_prefix("global:").unwrap_or(name);
        self.globals
            .iter()
            .find(|g| g.name == name || g.key == name)
    }

    pub fn target_annotations(&self, target: &str) -> Option<&Vec<Annotation>> {
        self.declaration(target).ok()?.annotations
    }

    pub fn has(&self, target: &str, annotation: &str) -> bool {
        self.declaration(target).unwrap_or_default().has(annotation)
    }

    pub fn get(&self, target: &str, annotation: &str, key: &str) -> String {
        self.declaration(target).unwrap_or_default().get(annotation, key)
    }

    pub fn annotation_names(&self, target: &str) -> Vec<String> {
        self.declaration(target).unwrap_or_default().names()
    }

    // Compatibility readers have no diagnostic channel; a non-unique
    // target supplies no fields. The builtins propagate field_target errors.
    pub fn fields_of(&self, target: &str) -> Vec<String> {
        self.field_target(target).unwrap_or_default().names()
    }

    pub fn field_type_of(&self, target: &str, field: &str) -> String {
        self.field_target(target).unwrap_or_default().type_name(field)
    }

    pub fn field_annotations(&self, target: &str, field: &str) -> Vec<String> {
        self.field_target(target).unwrap_or_default().annotations(field)
    }

    pub fn field_get(&self, target: &str, field: &str, annotation: &str, key: &str) -> String {
        self.field_target(target).unwrap_or_default().get(field, annotation, key)
    }

    pub fn kind_of(&self, target: &str) -> &'static str {
        self.declaration(target).unwrap_or_default().kind
    }
}

/// Linkage is part of a checked launch-site certificate, not a property of the worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckedTaskLeafLink {
    Unlinked,
    Linked,
}

impl CheckedTaskLeafLink {
    pub fn builtin(self) -> &'static str {
        match self {
            Self::Unlinked => "Task.Launch",
            Self::Linked => "Task.LaunchScoped",
        }
    }
}

#[derive(Clone, Debug)]
struct CheckedTaskLeafSite {
    worker: String,
    link: CheckedTaskLeafLink,
    target: ExprId,
    boolean: Option<ExprId>,
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[derive(Clone, Debug)]
struct ArcTaskHandoffSite {
    worker: String,
    target: ExprId,
    owner: ExprId,
    second_owner: Option<ExprId>,
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
impl ArcTaskHandoffSite {
    fn arity(&self) -> usize { 1 + usize::from(self.second_owner.is_some()) }
}

#[derive(Clone, Debug)]
pub struct CheckedProject {
    derive_requests: std::collections::BTreeMap<String, derive::Origin>,
    associated_backings: std::collections::HashSet<String>,
    // The profile travels with every Arc or cloned checked snapshot.
    hosted_source_only: bool,
    typed_task_sources: Option<(crate::ir::CheckedTypedLaunch, crate::ir::CheckedTypedAwait)>,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) linked_i32_parent: Option<(crate::ir::CheckedTypedLaunch, crate::ir::CheckedTypedAwait)>,
    pub(crate) typed_task_group: bool,
    pub(crate) typed_task_join_all: Option<crate::ir::CheckedTaskJoinAll>,
    typed_task_alternatives: Vec<(crate::ir::CheckedTypedLaunch, crate::ir::CheckedTypedAwait)>,
    typed_task_prior: Vec<(crate::ir::CheckedTypedLaunch, crate::ir::CheckedTypedAwait)>,
    typed_helper_rows: std::collections::BTreeMap<String, Vec<typed_tasks::Pair>>,
    typed_task_join: Option<(ExprId, crate::ir::CheckedTypedAwait)>,
    typed_record_worker: Option<String>,
    pub(crate) fallible_task_functions: std::collections::BTreeSet<String>,
    checked_task_leaf_sites: std::collections::BTreeMap<ExprId, CheckedTaskLeafSite>,
    checked_task_leaf_frames: std::collections::BTreeSet<String>,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    arc_task_handoffs: HashMap<ExprId, ArcTaskHandoffSite>,
    byte_growth: HashMap<ExprId, crate::ownership::ByteGrowth>,
    tcp_send_windows: HashMap<ExprId, crate::ownership::TcpSendWindow>,
    direct_tcp_receives: HashSet<ExprId>,
    /// Exact immutable local read ID to its checked constructor ID.
    pub(crate) class_equality_origins: HashMap<ExprId, ExprId>,
    pub(crate) class_equality_unchecked_write: bool,
    pub(crate) resumable_tasks: HashMap<String, crate::ir::ContinuationPlan>,
    const_eval_returns: HashMap<ExprId, crate::ir::ConstantScalar>,
    pub modules: Vec<CheckedModule>,
    pub entry: usize,
    /// 构建期可静态判定的 `Fs` 路径清单（排序去重，来自已检查源码）。
    pub static_paths: Vec<String>,
    pub types: Vec<Type>,
    pub resolutions: Vec<Res>,
    pub functions: HashMap<String, FnDef>,
    pub structs: HashMap<String, StructDef>,
    pub(crate) value_layouts: HashMap<String, crate::layout::ValueLayout>,
    pub(crate) packed_records: crate::ir::PackedRecords,
    pub(crate) packed_lists: crate::ir::PackedLists,
    pub(crate) dense_lists: crate::ir::DenseLists,
    pub(crate) owned_records: crate::ir::OwnedRecords,
    pub interfaces: HashMap<String, InterfaceDef>,
    pub enums: HashMap<String, EnumDef>,
    pub globals: HashMap<String, GlobalDef>,
    global_initialization_keys: Vec<String>,
    pub reflection: Reflection,
}

impl CheckedProject {
    #[doc(hidden)]
    pub fn is_associated_backing(&self, key: &str) -> bool { self.associated_backings.contains(key) }

    #[doc(hidden)]
    pub fn uses_source_derives(&self) -> bool { !self.derive_requests.is_empty() }

    pub(crate) fn derive_request_site(&self) -> Option<(usize, Span)> {
        self.derive_requests.values().find(|origin| origin.generated)
            .or_else(|| self.derive_requests.values().next())
            .map(|origin| (origin.module, origin.annotation))
    }

    /// Whether this check is authorized solely for the Rust hosted-source VM.
    pub fn is_hosted_source_only(&self) -> bool {
        self.hosted_source_only
    }

    /// A compatibility guard for public checked DTOs, not an authority or
    /// a claim that arbitrary modifications to a checked project are valid.
    #[doc(hidden)]
    pub fn has_direct_value_struct_globals(&self) -> bool {
        self.globals.values().any(|global| {
            matches!(&global.ty, Type::Struct(key)
                if self.value_layout(key).is_some()
                    || self.structs.get(key).is_some_and(|def| def.is_value))
        })
    }

    pub fn uses_typed_tasks(&self) -> bool {
        self.typed_task_sources.is_some() || self.typed_task_join_all.is_some()
            || !self.typed_task_alternatives.is_empty() || !self.typed_helper_rows.is_empty()
    }

    pub(crate) fn has_stock_typed_observation(&self) -> bool {
        self.typed_task_join_all.is_some() || self.typed_task_pairs().any(|(_, wait)| wait.mode.requires_stock())
    }

    pub(crate) fn uses_serial_typed_pair(&self) -> bool { !self.typed_task_prior.is_empty() }

    pub(crate) fn typed_task_pairs(&self)
        -> impl Iterator<Item = &(crate::ir::CheckedTypedLaunch, crate::ir::CheckedTypedAwait)>
    {
        self.typed_task_prior.iter().chain(&self.typed_task_sources).chain(&self.typed_task_alternatives)
            .chain(self.typed_helper_rows.values().flatten())
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn has_typed_helpers(&self) -> bool { !self.typed_helper_rows.is_empty() }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn typed_helper_keys(&self) -> impl Iterator<Item = &str> {
        self.typed_helper_rows.keys().map(String::as_str)
    }

    pub fn typed_task_launch(&self, expr: &Expr) -> Option<&crate::ir::CheckedTypedLaunch> {
        self.typed_task_pairs().map(|(launch, _)| launch)
            .chain(self.typed_task_join_all.iter().flat_map(|group| group.launches.iter()))
            .find(|launch| launch.binds(self, expr))
    }

    pub(crate) fn typed_record_worker(&self) -> Option<&str> { self.typed_record_worker.as_deref() }

    pub(crate) fn typed_task_join(&self) -> Option<&(ExprId, crate::ir::CheckedTypedAwait)> {
        self.typed_task_join.as_ref()
    }

    pub fn typed_task_await(&self, expr: &Expr) -> Option<&crate::ir::CheckedTypedAwait> {
        let bind = |launch: &crate::ir::CheckedTypedLaunch, wait: &crate::ir::CheckedTypedAwait| {
            wait.launch == launch.site && wait.result == launch.result && wait.record_key == launch.record_key
                && wait.owner_entry == launch.owner_entry && wait.binds(self, expr)
        };
        self.typed_task_pairs()
            .find_map(|(launch, wait)| bind(launch, wait).then_some(wait))
            .or_else(|| {
                let (launch, _) = self.typed_task_sources.as_ref()?;
                let (_, wait) = self.typed_task_join()?;
                bind(launch, wait).then_some(wait)
            })
    }
    /// Required compile-time result for the identified checked return expression.
    pub fn const_eval_return(&self, id: ExprId) -> Option<crate::ir::ConstantScalar> {
        self.const_eval_returns.get(&id).copied()
    }

    /// Layout verified for the current checked project.
    pub fn value_layout(&self, key: &str) -> Option<&crate::layout::ValueLayout> {
        self.value_layouts.get(key)
    }

    pub fn continuation(&self, key: &str) -> Option<&crate::ir::ContinuationPlan> {
        self.resumable_tasks.get(key)
    }

    pub fn uses_resumable_tasks(&self) -> bool {
        !self.resumable_tasks.is_empty()
    }

    pub fn uses_channel_pair_select(&self) -> bool {
        self.resolutions.iter().any(|res| {
            matches!(res, Res::Builtin { name } if name == "Channel.Select")
        })
    }

    pub fn uses_deadline_tasks(&self) -> bool {
        self.resolutions.iter().any(|res| {
            matches!(res, Res::Builtin { name }
                if matches!(name.as_str(), "Task.AfterMs" | "Task.DeadlineFailureCode"))
        })
    }
    /// Checked free-function frames that can receive a scoped Panic return.
    pub fn may_unwind_fallible_task(&self, key: &str) -> bool {
        self.fallible_task_functions.contains(key)
    }

    /// A growth site is meaningful only within the exact checked function body
    /// that earned it. No cache or source archive supplies this permission.
    pub fn is_checked_byte_grow(&self, module: usize, call: &Expr) -> bool {
        self.byte_growth.get(&call.id).is_some_and(|proof| proof.matches(self, module, call))
    }

    /// Only the exact checked cached body and owner site can produce a TCP window.
    pub fn is_checked_tcp_send_window(&self, module: usize, call: &Expr) -> bool {
        self.tcp_send_windows.get(&call.id).is_some_and(|proof| proof.matches(self, module, call))
    }

    pub(crate) fn is_direct_tcp_receive(&self, call: ExprId) -> bool {
        self.direct_tcp_receives.contains(&call)
    }

    /// Exact resolved launch site, with its checked worker and linkage.
    pub fn checked_task_leaf(&self, site: ExprId) -> Option<(&str, CheckedTaskLeafLink)> {
        self.checked_task_leaf_sites.get(&site).map(|proof| (proof.worker.as_str(), proof.link))
    }

    /// Names used for checked return edges, not authority for any particular launch.
    pub fn checked_task_leaf_workers(&self) -> impl Iterator<Item = (&str, CheckedTaskLeafLink)> {
        self.checked_task_leaf_sites.values().map(|proof| (proof.worker.as_str(), proof.link))
    }

    /// All frames, including helpers, of the proven ordinary task graph.
    /// Frame membership is not a launch-site or worker-ABI certificate.
    #[doc(hidden)]
    pub fn checked_task_leaf_frames(&self) -> impl Iterator<Item = &str> {
        self.checked_task_leaf_frames.iter().map(String::as_str)
    }

    /// Keep the pre-existing hosted refusal limited to the original nullary cohort.
    #[doc(hidden)]
    pub fn has_nullary_checked_task_leaf(&self, link: CheckedTaskLeafLink) -> bool {
        self.checked_task_leaf_sites.values().any(|proof| proof.link == link && proof.boolean.is_none())
    }

    /// Bind the existing executor inputs to one frontend certificate, including
    /// the captured operand. The caller still provides its original arguments.
    #[doc(hidden)]
    pub fn checked_task_leaf_call(
        &self, site: ExprId, builtin: &str, args: &[Expr],
    ) -> Option<(&str, CheckedTaskLeafLink)> {
        let proof = self.checked_task_leaf_sites.get(&site)?;
        let (target, captured) = args.split_first()?;
        if builtin != proof.link.builtin() || target.id != proof.target {
            return None;
        }
        let Res::FnRef { module, name } = self.resolutions.get(target.id as usize)? else {
            return None;
        };
        let worker = self.functions.get(&proof.worker)?;
        if worker.module != *module || worker.name != *name || worker.key != proof.worker {
            return None;
        }
        match (proof.boolean, captured, worker.params.as_slice()) {
            (None, [], []) => {}
            (Some(id), [capture], [(_, Type::Bool)]) if capture.id == id
                && self.types.get(id as usize) == Some(&Type::Bool) => {}
            _ => return None,
        }
        Some((&proof.worker, proof.link))
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn binds_arc_task_handoff(
        &self, site: ExprId, args: &[Expr], actual_module: usize, actual_name: &str,
    ) -> bool {
        let Some(proof) = self.arc_task_handoffs.get(&site) else { return false };
        let Some((target, owners)) = args.split_first() else { return false };
        let positions = match (proof.second_owner, owners) {
            (None, [owner]) => owner.id == proof.owner,
            (Some(second), [left, right]) => left.id == proof.owner && right.id == second,
            _ => false,
        };
        let Some(Res::FnRef { module, name }) = self.resolutions.get(target.id as usize) else { return false };
        matches!(self.resolutions.get(site as usize), Some(Res::Builtin { name }) if name == "Task.Launch")
            && target.id == proof.target && positions
            && actual_module == *module && actual_name == name.as_str()
            && owners.iter().all(|owner| {
                matches!(self.resolutions.get(owner.id as usize), Some(Res::None))
                    && self.types.get(owner.id as usize).is_some_and(crate::arc_task_handoff::i64_arc)
            })
            && self.functions.get(&proof.worker).is_some_and(|worker| {
                worker.key == proof.worker && worker.module == *module && worker.name == *name
                    && crate::arc_task_handoff::signature(worker, proof.arity())
            })
    }

    /// The full checked order, before optional native pruning or VM hot-slot preservation.
    pub fn globals_in_initialization_order(&self) -> impl Iterator<Item = &GlobalDef> {
        self.global_initialization_keys.iter().map(|key| &self.globals[key])
    }

    /// Capabilities carried in an archive and enforced again at VM load.
    /// A typed intrinsic does not necessarily have a package import edge.
    pub(crate) fn required_capabilities(&self) -> impl Iterator<Item = &str> {
        let simd = self.resolutions.iter().any(|r| matches!(r, Res::Simd { .. }))
            || self.packed_lists.span_calls.values().any(crate::ir::PackedSpanSite::uses_simd);
        let windows = self.resolutions.iter()
            .any(|r| matches!(r, Res::ReadWindow { .. } | Res::WriteWindow { .. }));
        let packed = !self.packed_lists.owners.is_empty();
        let tcp_window = self.resolutions.iter().any(|r|
            matches!(r, Res::Builtin { name } if name == "Net.TcpSendWindow"));
        let native_ptr = self.resolutions.iter().any(|r|
            matches!(r, Res::Builtin { name } if name.starts_with("Ptr.") || name.starts_with("Lib.")));
        self.imported_packages().chain(simd.then_some(SimdOp::MODULE))
            .chain((windows || packed || tcp_window).then_some("Bytes"))
            .chain(packed.then_some("List")).chain(tcp_window.then_some("Net"))
            .chain(self.uses_typed_tasks().then_some("Task"))
            .chain(self.functions.values().any(|f| f.is_extern)
                .then_some(crate::ffi::FFI_CAPABILITY))
            .chain(native_ptr.then_some(crate::ffi::NATIVE_POINTER_CAPABILITY))
    }

    /// Admission checks also cover resolved builtins, not just wire metadata.
    /// A free builtin is its own module; a dotted one uses its root namespace.
    pub(crate) fn referenced_capabilities(&self) -> impl Iterator<Item = &str> {
        self.required_capabilities().chain(self.resolutions.iter().filter_map(|res| match res {
            Res::Builtin { name } => name.split('.').next().map(crate::ffi::root_capability),
            Res::IntegerShift { .. } => Some(IntegerShift::MODULE),
            Res::Fma32 { .. } => Some(Fma32::MODULE),
            _ => None,
        }))
    }

    pub fn imported_packages(&self) -> impl Iterator<Item = &str> {
        self.modules.iter().flat_map(|m| {
            m.package_imports.iter().map(|(name, _)| name.as_str())
        })
    }

    pub fn main_key(&self) -> Option<String> {
        let key = format!("m{}::main", self.entry);
        self.functions.get(&key).map(|f| f.key.clone())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewOrigin {
    /// A function parameter or `self`: a borrowed input the caller owns.
    Param,
    /// A module-level global the owner outlives the view.
    Global,
    /// A local binding or byte literal temporary: dropped on scope exit.
    Local,
    /// Provenance not traced by the narrow conservative analysis.
    Unknown,
}

#[derive(Clone)]
struct VarInfo {
    ty: Type,
    mutable: bool,
    packed: Option<ExprId>,
    class_constructor: Option<ExprId>,
    // Only immutable Any bindings can relay a proven raw view to a call.
    async_view_origin: Option<ExprId>,
    // Provenance of a memview held by this binding, for escape rejection.
    view_origin: Option<ViewOrigin>,
    // Immutable binding holding a direct module function reference.
    fn_ref: Option<(usize, String)>,
}

pub fn check(
    modules: Vec<ModuleUnit>,
    entry: usize,
    allowed: Option<&std::collections::BTreeSet<String>>,
) -> Result<CheckedProject, Vec<Diagnostic>> {
    check_with_watch_bodies(modules, entry, allowed, None)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExecutorProfile {
    Ordinary,
    HostedHotPod,
    FreshSourceTyped,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    FreshSourceTypedDeadline,
    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    FreshSourceTypedDeadlineFixture,
    #[cfg(all(feature = "private-win64-deadline-fixture", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    FreestandingWin64DeadlineFixture,
    FreestandingWin64Typed,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    FreestandingWin64StockDeadline,
    ColdTypedRoot,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    ColdTypedDeadline,
}

impl ExecutorProfile {
    fn admits_typed_tasks(self) -> bool {
        if self.admits_checked_deadline() {
            return true;
        }
        matches!(self, Self::FreshSourceTyped | Self::FreestandingWin64Typed | Self::ColdTypedRoot)
    }

    fn admits_checked_deadline(self) -> bool {
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if matches!(self, Self::FreshSourceTypedDeadline | Self::ColdTypedDeadline | Self::FreestandingWin64StockDeadline) {
            return true;
        }
        #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if self == Self::FreshSourceTypedDeadlineFixture {
            return true;
        }
        #[cfg(all(feature = "private-win64-deadline-fixture", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if self == Self::FreestandingWin64DeadlineFixture {
            return true;
        }
        false
    }
}

pub(crate) fn check_with_watch_bodies(
    modules: Vec<ModuleUnit>,
    entry: usize,
    allowed: Option<&std::collections::BTreeSet<String>>,
    watch: Option<&mut WatchBodyCheck<'_>>,
) -> Result<CheckedProject, Vec<Diagnostic>> {
    check_with_executor_profile(modules, entry, allowed, watch, ExecutorProfile::Ordinary)
}

pub(crate) fn check_with_executor_profile(
    modules: Vec<ModuleUnit>,
    entry: usize,
    allowed: Option<&std::collections::BTreeSet<String>>,
    watch: Option<&mut WatchBodyCheck<'_>>,
    profile: ExecutorProfile,
) -> Result<CheckedProject, Vec<Diagnostic>> {
    check_profile(modules, entry, allowed, watch, profile, false, false, None)
}

/// Exactly the stock filesystem run/build preflights that can later choose
/// an ordinary output may parse ordinary bounded declarations alongside their
/// normal proofs. This grants nothing and does not change the executor.
pub(crate) fn check_with_stock_ordinary_branch(
    modules: Vec<ModuleUnit>, entry: usize,
    allowed: Option<&std::collections::BTreeSet<String>>, profile: ExecutorProfile,
) -> Result<CheckedProject, Vec<Diagnostic>> {
    check_profile(modules, entry, allowed, None, profile, true, false, None)
}

pub(crate) fn has_builtin_derive_request(modules: &[ModuleUnit]) -> bool {
    derive::present(modules)
}

pub(crate) fn check_ordinary_with_derives(
    modules: Vec<ModuleUnit>, entry: usize, allowed: Option<&std::collections::BTreeSet<String>>,
) -> Result<CheckedProject, Vec<Diagnostic>> {
    check_profile(modules, entry, allowed, None, ExecutorProfile::Ordinary, false, true, None)
}

pub(crate) fn check_ordinary_with_pinned_derive(
    modules: Vec<ModuleUnit>, entry: usize, allowed: Option<&std::collections::BTreeSet<String>>,
    selector: &derive_selector::DeriveSelector,
) -> Result<CheckedProject, Vec<Diagnostic>> {
    check_profile(modules, entry, allowed, None, ExecutorProfile::Ordinary, false, true, Some(selector))
}

fn check_profile(
    mut modules: Vec<ModuleUnit>,
    entry: usize,
    allowed: Option<&std::collections::BTreeSet<String>>,
    mut watch: Option<&mut WatchBodyCheck<'_>>,
    profile: ExecutorProfile,
    stock_ordinary_branch: bool,
    filesystem_derives: bool,
    selector: Option<&derive_selector::DeriveSelector>,
) -> Result<CheckedProject, Vec<Diagnostic>> {
    debug_assert!(watch.is_none() || profile == ExecutorProfile::Ordinary);
    let requests = derive::expand(&mut modules, entry, filesystem_derives, selector)?;
    debug_assert!(requests.is_empty() || watch.is_none());
    let mut next_id: ExprId = 0;
    for m in &mut modules {
        if let Some(session) = watch.as_deref_mut() {
            session.renumber(m, &mut next_id);
        } else {
            m.ast.renumber(&mut next_id);
        }
    }
    let total = next_id as usize;
    let payload_non_file_modules = payload_enum::non_file_modules(&modules);
    let mut checker = Checker {
        profile,
        ordinary_nominal_bounds: profile == ExecutorProfile::Ordinary || stock_ordinary_branch,
        typed_tasks: Default::default(),
        allow_result_fn_ref: 0,
        modules,
        entry,
        types: vec![Type::Void; total],
        resolutions: vec![Res::None; total],
        functions: HashMap::new(),
        extensions: HashMap::new(),
        default_factories: HashMap::new(),
        structs: HashMap::new(),
        interfaces: HashMap::new(),
        enums: HashMap::new(),
        globals: HashMap::new(),
        diagnostics: Vec::new(),
        current_module: entry,
        scopes: Vec::new(),
        packed_records: Default::default(),
        packed_lists: Default::default(),
        packed_function: None,
        packed_region: None,
        packed_borrows: [None; crate::ir::PackedPlace::LIMIT],
        payload_function: false,
        readonly_generic_locals: false,
        payload_non_file_modules,
        packed_declarations: 0,
        current_ret: Type::Void,
        loop_depth: 0,
        in_global_init: false,
        failure_roots: Vec::new(),
        resume_roots: Vec::new(),
        resume_target_operands: std::collections::BTreeSet::new(),
        deferred_async_deadlines: Vec::new(),
        checked_task_leaf_candidates: Vec::new(),
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        arc_task_handoffs: HashMap::new(),
        byte_growth_requests: Vec::new(),
        tcp_send_window_requests: Vec::new(),
        direct_tcp_receives: HashSet::new(),
        class_equality_origins: HashMap::new(),
        class_equality_unchecked_write: false,
        async_depth: 0,
        async_views: Default::default(),
        generic_params: std::collections::HashSet::new(),
        scalar_specialization: Default::default(),
        nominal_bounds: Default::default(),
        class_specialization: Default::default(),
        checking_channel_payload: false,
        allowed: allowed.cloned(),
    };
    checker.run(watch);
    checker.check_payload_signatures();
    if checker
        .diagnostics
        .iter()
        .any(|d| d.severity == crate::source::Severity::Error)
    {
        return Err(checker.diagnostics);
    }
    let mut failure_roots = std::mem::take(&mut checker.failure_roots);
    let resume_roots = std::mem::take(&mut checker.resume_roots);
    let resume_target_operands = std::mem::take(&mut checker.resume_target_operands);
    let deferred_async_deadlines = std::mem::take(&mut checker.deferred_async_deadlines);
    let checked_task_leaf_candidates = std::mem::take(&mut checker.checked_task_leaf_candidates);
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    let arc_task_handoffs = std::mem::take(&mut checker.arc_task_handoffs);
    let byte_growth_requests = std::mem::take(&mut checker.byte_growth_requests);
    let tcp_send_window_requests = std::mem::take(&mut checker.tcp_send_window_requests);
    let mut project = checker.finish();
    project.derive_requests = requests;
    let mut diagnostics = checker.async_views.check_erased(&project);
    if diagnostics.is_empty() {
        diagnostics = checker.prove_typed_task_sites(&project);
    }
    if diagnostics.is_empty() {
        diagnostics = crate::layout::check(&mut project);
    }
    if diagnostics.is_empty() {
        diagnostics = crate::stable_symbols::annotation_shape_diagnostics(&project);
    }
    if diagnostics.is_empty() {
        diagnostics = checker.prove_stock_record_worker(&project);
    }
    if diagnostics.is_empty() {
        diagnostics = shared_write::check(&project);
    }
    if diagnostics.is_empty() && profile == ExecutorProfile::HostedHotPod {
        diagnostics = crate::hot_schema::pod_state::check_hosted_globals(&project);
    }
    if diagnostics.is_empty() {
        diagnostics.extend(project.packed_records.finish(&project.value_layouts, &project.modules));
    }
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    {
        project.arc_task_handoffs = arc_task_handoffs.into_iter().filter(|(_, site)| {
            project.functions.get(&site.worker)
                .is_some_and(|worker| crate::arc_task_handoff::leaf(&project, worker, site.arity()))
        }).collect();
    }
    let mut resume_errors = Vec::new();
    for mut root in resume_roots {
        let worker = &project.functions[&root.target];
        match crate::ir::ContinuationPlan::check(&project, worker) {
            Ok(plan) => {
                root.resume_sites = plan.sites.iter().map(|site| site.await_id).collect();
                project.resumable_tasks.insert(root.target.clone(), plan);
                failure_roots.push(root);
            }
            Err(reason) => resume_errors.push(Diagnostic::error_code(
                Some(project.modules[root.module].source.clone()), root.span,
                "E_TASK_RESUME_UNPROVEN", format!("Task.LaunchResumable cannot prove a continuation through `{}`: {reason}", root.target),
            )),
        }
    }
    if !resume_errors.is_empty() {
        return Err(resume_errors);
    }
    if !deferred_async_deadlines.is_empty() {
        let producers: std::collections::BTreeSet<_> = project.resumable_tasks.values()
            .filter_map(|plan| plan.deadline_start.as_ref().map(|start| start.producer)).collect();
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        let producers = {
            let mut producers = producers;
            producers.extend(checker.checked_deadline_producer(&project));
            producers
        };
        for (operand, module, span) in deferred_async_deadlines {
            if !producers.contains(&operand) {
                resume_errors.push(Diagnostic::error_code(
                    Some(project.modules[module].source.clone()), span, "E_TASK_DEADLINE",
                    "Task.AfterMs is only allowed directly inside ordinary non-initializer functions or a proven local deadline continuation",
                ));
            }
        }
        for (index, resolution) in project.resolutions.iter().enumerate() {
            let (module, name) = match resolution {
                Res::FnRef { module, name } if !resume_target_operands.contains(&(index as ExprId)) => (module, name),
                Res::Fn { module, name, .. } | Res::Extension { module, name } => (module, name),
                _ => continue,
            };
            let key = format!("m{module}::{name}");
            if project.continuation(&key).is_some_and(|plan| plan.deadline_start.is_some()) {
                let f = &project.functions[&key];
                resume_errors.push(Diagnostic::error_code(
                    Some(project.modules[f.module].source.clone()), f.span, "E_TASK_RESUME_ENTRY",
                    format!("`{name}` is continuation-only and cannot be called or aliased outside Task.LaunchResumable"),
                ));
            }
        }
    }
    if !resume_errors.is_empty() {
        return Err(resume_errors);
    }
    match crate::scoped_failure::check(&project, failure_roots) {
        Ok(functions) => project.fallible_task_functions = functions,
        Err(diagnostics) => return Err(diagnostics),
    }
    let mut checked_leaves = HashMap::new();
    for (site, proof) in checked_task_leaf_candidates {
        let Some(worker) = project.functions.get(&proof.worker) else { continue };
        if worker.params.len() != usize::from(proof.boolean.is_some()) {
            continue;
        }
        let frames = checked_leaves.entry(proof.worker.clone()).or_insert_with(|| {
            crate::checked_task_leaf::check(&project, worker)
        });
        if let Some(frames) = frames {
            project.checked_task_leaf_frames.extend(frames.iter().cloned());
            project.checked_task_leaf_sites.insert(site, proof);
        }
    }
    for decl in project.packed_records.declarations.values() {
        if project.fallible_task_functions.contains(&decl.function) {
            diagnostics.push(Diagnostic::error_code(
                Some(project.modules[decl.module].source.clone()), decl.span,
                "E_PACKED_LOCAL_CONTEXT", "packed local arrays are not supported in scoped failure or resume bodies",
            ));
        }
    }
    for owner in project.packed_lists.owners.values() {
        if project.fallible_task_functions.contains(&owner.function)
            || project.resumable_tasks.contains_key(&owner.function)
        {
            diagnostics.push(Diagnostic::error_code(
                Some(project.modules[owner.module].source.clone()), owner.span,
                "E_PACKED_LIST_CONTEXT", "packed lists cannot cross scoped task or resume boundaries",
            ));
        }
    }
    project.owned_records = crate::ir::check_owned_records(&project)?;
    diagnostics.extend(crate::hot_schema::check(&project));
    diagnostics.extend(crate::effects::check(&project));
    match crate::ir::check_required_const_eval(&project) {
        Ok(values) => project.const_eval_returns = values,
        Err(errors) => diagnostics.extend(errors),
    }
    let mut byte_growth = HashMap::new();
    let mut tcp_send_windows = HashMap::new();
    diagnostics.extend(crate::ownership::check_explicit_parameters(
        &project, &mut byte_growth, &mut tcp_send_windows));
    // Neither dead code nor an unvisited initializer earns permission by default.
    if diagnostics.is_empty() {
        for (id, module, span) in byte_growth_requests {
            if !byte_growth.contains_key(&id) {
                diagnostics.push(Diagnostic::error_code(Some(project.modules[module].source.clone()),
                    span, "E_BYTES_GROW_SITE", "growth must be a reachable top-level let initializer"));
            }
        }
    }
    project.byte_growth = byte_growth;
    if diagnostics.is_empty() {
        for (id, module, span) in tcp_send_window_requests {
            if !tcp_send_windows.contains_key(&id) {
                diagnostics.push(Diagnostic::error_code(Some(project.modules[module].source.clone()),
                    span, "E_TCP_SEND_WINDOW_SITE", "bind a reachable synchronous TCP send window with let"));
            }
        }
    }
    project.tcp_send_windows = tcp_send_windows;
    diagnostics.extend(window::check_consumers(&project));
    diagnostics.extend(initialization::check(&project));
    if diagnostics.is_empty() {
        if let Some(error) = checker.nominal_bound_typed_mix(&project) {
            return Err(vec![error]);
        }
        project.dense_lists = crate::ir::collect_dense_lists(&project);
        Ok(project)
    } else {
        Err(diagnostics)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExprContext {
    Value,
    // Let LaunchResumable issue its own unit-only target diagnostic.
    ResumableTarget,
    FixedFieldReceiver,
    Float64OperandHint,
    IntegerOperandHint,
    SimdFullWindowOffset,
    // The enclosing bare unsigned sign chain has already checked its sign.
    UnsignedLiteralTail,
}

struct Checker {
    profile: ExecutorProfile,
    ordinary_nominal_bounds: bool,
    typed_tasks: typed_tasks::Sites,
    modules: Vec<ModuleUnit>,
    entry: usize,
    types: Vec<Type>,
    resolutions: Vec<Res>,
    functions: HashMap<String, FnDef>,
    extensions: HashMap<String, Vec<extensions::Candidate>>,
    default_factories: HashMap<String, String>,
    structs: HashMap<String, StructDef>,
    interfaces: HashMap<String, InterfaceDef>,
    enums: HashMap<String, EnumDef>,
    globals: HashMap<String, GlobalDef>,
    diagnostics: Vec<Diagnostic>,
    allowed: Option<std::collections::BTreeSet<String>>,
    current_module: usize,
    scopes: Vec<HashMap<String, VarInfo>>,
    packed_records: crate::ir::PackedRecords,
    packed_lists: crate::ir::PackedLists,
    packed_function: Option<String>,
    packed_region: Option<Span>,
    packed_borrows: [Option<crate::ir::PackedLoan>; crate::ir::PackedPlace::LIMIT],
    payload_function: bool,
    readonly_generic_locals: bool,
    payload_non_file_modules: HashSet<usize>,
    packed_declarations: usize,
    current_ret: Type,
    loop_depth: usize,
    in_global_init: bool,
    failure_roots: Vec<crate::scoped_failure::Root>,
    resume_roots: Vec<crate::scoped_failure::Root>,
    resume_target_operands: std::collections::BTreeSet<ExprId>,
    deferred_async_deadlines: Vec<(ExprId, usize, Span)>,
    checked_task_leaf_candidates: Vec<(ExprId, CheckedTaskLeafSite)>,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    arc_task_handoffs: HashMap<ExprId, ArcTaskHandoffSite>,
    byte_growth_requests: Vec<(ExprId, usize, Span)>,
    tcp_send_window_requests: Vec<(ExprId, usize, Span)>,
    direct_tcp_receives: HashSet<ExprId>,
    class_equality_origins: HashMap<ExprId, ExprId>,
    class_equality_unchecked_write: bool,
    async_depth: usize,
    async_views: async_view::Boundary,
    generic_params: std::collections::HashSet<String>,
    scalar_specialization: specialization::ScalarSpecialization,
    nominal_bounds: nominal_bound::NominalBounds,
    class_specialization: generic_class::ClassSpecialization,
    checking_channel_payload: bool,
    allow_result_fn_ref: usize,
}

impl Checker {
    fn run(&mut self, watch: Option<&mut WatchBodyCheck<'_>>) {
        self.collect_signatures();
        self.check_async_views();
        self.check_specialization_declarations();
        self.check_globals();
        self.check_function_bodies(watch);
        self.check_thread_safe_declarations();
    }

    fn file(&self, module: usize) -> Arc<SourceFile> {
        self.modules[module].source.clone()
    }

    fn error(&mut self, module: usize, span: Span, message: impl Into<String>) {
        self.diagnostics
            .push(Diagnostic::error(Some(self.file(module)), span, message));
    }

    fn error_code(
        &mut self,
        module: usize,
        span: Span,
        code: &str,
        message: impl Into<String>,
    ) {
        self.diagnostics.push(Diagnostic::error_code(
            Some(self.file(module)),
            span,
            code,
            message,
        ));
    }

    fn set_type(&mut self, id: ExprId, ty: Type) {
        if let Some(slot) = self.types.get_mut(id as usize) {
            *slot = ty;
        }
    }

    fn set_res(&mut self, id: ExprId, res: Res) {
        if let Some(slot) = self.resolutions.get_mut(id as usize) {
            *slot = res;
        }
    }

    fn collect_signatures(&mut self) {
        let items: Vec<(usize, Item)> = self
            .modules
            .iter()
            .flat_map(|m| m.ast.items.iter().cloned().map(move |i| (m.id, i)))
            .collect();

        // Enum types must be available to every signature, including
        // interfaces and declarations in modules loaded before the owner.
        for (mid, item) in &items {
            if let Item::Enum(decl) = item {
                self.register_enum(*mid, decl.clone());
            }
        }
        // Prefill empty struct skeletons across every module before resolving
        // field types, so a struct in module B can reference a struct imported
        // from module A regardless of load order.
        for (mid, item) in &items {
            if let Item::Struct(decl) = item {
                self.prefill_struct_skeleton(*mid, decl);
            }
        }
        for (mid, item) in &items {
            self.index_extensions(*mid, item);
            if let Item::Interface(decl) = item {
                self.register_interface(*mid, decl.clone());
            }
        }
        for (mid, item) in items {
            match item {
                Item::Struct(decl) => self.register_struct(mid, decl),
                Item::Enum(_) => {}
                Item::Fn(decl) => self.register_fn(mid, decl),
                Item::Interface(_) => {}
                Item::Global(decl) => self.register_global(mid, decl),
                Item::Import(_) => {}
            }
        }
    }

    fn register_enum(&mut self, module: usize, decl: EnumDecl) {
        let key = format!("m{}::{}", module, decl.name);
        if self.structs.contains_key(&key)
            || self.interfaces.contains_key(&key)
            || self.enums.contains_key(&key)
        {
            self.error(
                module,
                decl.span,
                format!("duplicate type `{}` in this module", decl.name),
            );
            return;
        }
        if decl.variants.is_empty() {
            self.error(module, decl.span, "an enum must declare at least one variant");
        }
        let mut seen_names = std::collections::HashSet::new();
        let mut seen_values = std::collections::HashSet::new();
        self.check_payload_enum_declaration(module, &decl);
        for variant in &decl.variants {
            if !seen_names.insert(variant.name.clone()) {
                self.error(
                    module,
                    variant.span,
                    format!("duplicate enum variant `{}` in `{}`", variant.name, decl.name),
                );
            }
            if variant.case_signature.is_none() && !seen_values.insert(variant.value) {
                self.error(
                    module,
                    variant.span,
                    format!(
                        "duplicate enum value `{}` for variant `{}` in `{}`; values must be unique",
                        variant.value, variant.name, decl.name
                    ),
                );
            }
        }
        self.enums.insert(
            key.clone(),
            EnumDef {
                key,
                module,
                name: decl.name.clone(),
                variants: decl.variants,
                annotations: decl.annotations,
                span: decl.span,
                is_pub: decl.is_pub,
            },
        );
    }

    /// Built-in `Result.Err` was renamed to `Result.Error`. Reject the old
    /// spelling explicitly unless a user declaration named `Result` shadows
    /// the built-in namespace in this module.
    fn reject_removed_result_err(&mut self, namespace: &str, member: &str, span: Span) -> bool {
        if namespace != "Result" || member != "Err" {
            return false;
        }
        let module = self.current_module;
        if self.is_local(namespace)
            || self.modules[module].aliases.contains_key(namespace)
            || self.globals.contains_key(&format!("m{module}::{namespace}"))
            || self.enums.contains_key(&format!("m{module}::Result"))
            || self.structs.contains_key(&format!("m{module}::Result"))
            || self.interfaces.contains_key(&format!("m{module}::Result"))
        {
            return false;
        }
        self.error_code(module, span, "E_RESULT_ERR_REMOVED",
            "built-in `Result.Err` was renamed to `Result.Error`");
        true
    }

    fn resolve_enum_variant(&mut self, expr: &Expr, base: &Expr, member: &str) -> Option<Type> {
        let module = self.current_module;
        let (owner, name, _) = self.enum_qualifier(base)?;
        let key = format!("m{owner}::{name}");
        let def = self.enums.get(&key)?;
        if def.is_payload() {
            return Some(self.reject_payload_context(expr.span, "use a direct case constructor with parentheses"));
        }
        if owner != module && !def.is_pub {
            self.error(module, expr.span, format!("enum `{name}` is private"));
            return Some(Type::Error);
        }
        let Some(value) = def.variant(member).map(|v| v.value) else {
            self.error(module, expr.span, format!("enum `{name}` has no variant `{member}`"));
            return Some(Type::Error);
        };
        self.set_res(expr.id, Res::EnumVariant { module: owner, value });
        Some(Type::Enum(key))
    }

    fn register_interface(&mut self, module: usize, decl: InterfaceDecl) {
        let key = format!("m{}::{}", module, decl.name);
        if self.enums.contains_key(&key) || self.interfaces.contains_key(&key) || self.structs.contains_key(&key) {
            self.error(
                module,
                decl.span,
                format!("duplicate type `{}` in this module", decl.name),
            );
            return;
        }
        self.interfaces.insert(
            key.clone(),
            InterfaceDef {
                key: key.clone(),
                module,
                name: decl.name.clone(),
                methods: Vec::new(),
                annotations: decl.annotations.clone(),
                span: decl.span,
                is_pub: decl.is_pub,
            },
        );

        let mut methods = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for method in decl.methods {
            if !seen.insert(method.name.clone()) {
                self.error(
                    module,
                    method.span,
                    format!("duplicate interface method `{}`", method.name),
                );
                continue;
            }
            self.reject_explicit_params(module, &method.params, "interface signatures");
            if !method.type_bounds.is_empty() {
                self.error_code(module, method.span, "E_GENERIC_BOUND_DECL",
                    "interface methods cannot declare generic bounds");
                continue;
            }
            if !method.type_params.is_empty() {
                self.error_code(
                    module, method.span, "E_INTERFACE_GENERIC_UNSUPPORTED",
                    "interface methods cannot declare type parameters",
                );
                continue;
            }
            let params: Vec<_> = method
                .params
                .iter()
                .map(|param| (param.name.clone(), self.resolve_slot_type(&param.ty, module)))
                .collect();
            let ret = method
                .ret
                .as_ref()
                .map(|ty| self.resolve_type(ty, module))
                .unwrap_or(Type::Void);
            if self.is_record(&ret) || params.iter().any(|(_, ty)| self.is_record(ty)) {
                self.error(module, method.span, "interface signatures cannot use a value struct");
            }
            if let Some(family) = Self::signature_sum(&ret, &params) {
                self.reject_sum(module, method.span, family, "interface signatures");
            }
            if ret.contains_simd128() || params.iter().any(|(_, ty)| ty.contains_simd128()) {
                self.error(module, method.span, "SIMD vectors (`int32x4` or `float32x4`) are not supported in interface signatures");
            }
            methods.push(FnDef {
                key: format!("{}::{}", key, method.name),
                module,
                name: method.name,
                type_params: Vec::new(),
                params,
                take_params: Default::default(),
                mutable_params: Default::default(),
                generic_instance: None,
                ret,
                body: None,
                statements: Default::default(),
                annotations: method.annotations,
                span: method.span,
                is_pub: true,
                is_extern: true,
                is_async: method.is_async,
                dll: None,
            });
        }
        if let Some(interface) = self.interfaces.get_mut(&key) {
            interface.methods = methods;
        }
    }

    fn split_qualified(name: &str) -> Option<(&str, &str)> {
        name.split_once("::").or_else(|| name.split_once('.'))
    }

    fn named_type_key(&self, module: usize, name: &str) -> Option<String> {
        if let Some((alias, bare)) = Self::split_qualified(name) {
            self.modules[module]
                .aliases
                .get(alias)
                .map(|target| format!("m{}::{}", target, bare))
        } else {
            Some(format!("m{}::{}", module, name))
        }
    }

    fn is_record(&self, ty: &Type) -> bool {
        matches!(ty, Type::Struct(key) if self.structs.get(key).is_some_and(|s| s.is_value))
    }

    /// A local `Rc<Class>` strong handle: the only optional-reference payload
    /// the class weak lane admits. `Arc<Class>` cannot carry a class object
    /// across the plain-data `Shared` boundary.
    fn is_class_rc_handle(&self, ty: &Type) -> bool {
        matches!(ty, Type::Rc(inner) if matches!(&**inner, Type::Struct(key)
            if self.structs.get(key).is_some_and(|s| !s.is_value)))
    }

    // Explicit nested types are checked in resolve_type. These wrappers can
    // also be inferred from expressions with no annotation.
    fn wraps_record(&self, ty: &Type) -> bool {
        match ty {
            Type::Array(t) | Type::List(t) | Type::ReadOnlyList(t) | Type::Rc(t) | Type::Arc(t) => {
                self.is_record(t)
            }
            Type::Fn(params, ret) => self.is_record(ret) || params.iter().any(|t| self.is_record(t)),
            _ => false,
        }
    }

    fn assignable_to(&self, from: &Type, to: &Type) -> bool {
        if generic_class::carries_instance_type(from) || generic_class::carries_instance_type(to) {
            return from == to;
        }
        if self.is_record(from) || self.is_record(to) {
            return from == to;
        }
        if assignable(from, to) {
            return true;
        }
        match (from, to) {
            (Type::Struct(class), Type::Struct(interface)) => self
                .structs
                .get(class)
                .map(|def| {
                    def.implements
                        .iter()
                        .any(|implemented| implemented == interface)
                })
                .unwrap_or(false),
            _ => false,
        }
    }

    fn prefill_struct_skeleton(&mut self, module: usize, decl: &StructDecl) {
        let key = format!("m{}::{}", module, decl.name);
        if self.enums.contains_key(&key) || self.structs.contains_key(&key) {
            self.error(module, decl.span, format!("duplicate type `{}` in this module", decl.name));
            return;
        }
        self.structs.insert(
            key.clone(),
            StructDef {
                key: key.clone(),
                module,
                name: decl.name.clone(),
                is_value: decl.is_value,
                type_params: decl.type_params.clone(),
                generic_instance: None,
                implements: Vec::new(),
                fields: Vec::new(),
                readonly_fields: Vec::new(),
                annotations: decl.annotations.clone(),
                span: decl.span,
                is_pub: decl.is_pub,
            },
        );
    }

    fn register_struct(&mut self, module: usize, decl: StructDecl) {
        // Reject the new syntax before the generic-class declaration can
        // remain an unmaterialized template and skip method registration.
        if let Some(method) = decl.methods.iter().find(|method| !method.type_bounds.is_empty()) {
            self.error_code(module, method.span, "E_GENERIC_BOUND_DECL",
                "generic bounds are supported only on ordinary free functions");
            return;
        }
        let key = format!("m{}::{}", module, decl.name);
        if decl.is_value {
            if !(1..=4).contains(&decl.fields.len()) {
                self.error(module, decl.span, "value struct requires 1 to 4 fields");
            }
            if !decl.type_params.is_empty() || !decl.methods.is_empty() || !decl.implements.is_empty() {
                self.error(module, decl.span, "value struct cannot have generics, methods or interfaces");
            }
        }
        if self.enums.contains_key(&key) || self.interfaces.contains_key(&key) {
            self.error(
                module,
                decl.span,
                format!("duplicate type `{}` in this module", decl.name),
            );
            return;
        }
        if !decl.is_value && !decl.type_params.is_empty() {
            self.register_generic_class(&key, &decl);
            return;
        }
        // Register the name before resolving field types so self-referential
        // classes such as `class Node { children: List<Node> }` resolve.
        self.structs.insert(
            key.clone(),
            StructDef {
                key: key.clone(),
                module,
                name: decl.name.clone(),
                is_value: decl.is_value,
                type_params: decl.type_params.clone(),
                generic_instance: None,
                implements: Vec::new(),
                fields: Vec::new(),
                readonly_fields: Vec::new(),
                annotations: decl.annotations.clone(),
                span: decl.span,
                is_pub: decl.is_pub,
            },
        );
        self.generic_params = decl.type_params.iter().cloned().collect();
        let mut fields = Vec::new();
        let mut readonly_fields = Vec::new();
        for field in &decl.fields {
            if fields.iter().any(|(n, _, _)| n == &field.name) {
                self.error(
                    module,
                    field.span,
                    format!("duplicate field `{}` in struct `{}`", field.name, decl.name),
                );
                continue;
            }
            if decl.is_value || field.readonly {
                readonly_fields.push(field.name.clone());
            }
            let ty = if decl.is_value {
                self.fixed_array_field(&field.ty, module)
            } else {
                self.resolve_type(&field.ty, module)
            };
            if decl.is_value
                && !ty.is_error()
                && !matches!(&ty, Type::Int(IntTy::I32 | IntTy::I64) | Type::UInt(UIntTy::U32 | UIntTy::U64)
                    | Type::Float(FloatTy::F32) | Type::FixedFieldArray(_))
                && !self.is_record(&ty)
                && !crate::layout::arc_i64(&ty)
            {
                self.error_code(module, field.span, "E_VALUE_LAYOUT",
                    "value struct fields require int32, int64, uint32, float32, uint64, a POD struct or an inline array of those, except for a checked local Arc member");
            } else if !decl.is_value && self.is_record(&ty) {
                self.error(module, field.span, "class fields cannot contain a value struct");
            }
            if let Some(layout) = ty.inline_sum() {
                let explicit_class_slot = !decl.is_value && decl.type_params.is_empty()
                    && ty.direct_inline_sum().is_some_and(InlineSum::is_explicit_class_field);
                if !explicit_class_slot {
                    self.reject_sum(module, field.span, layout, "class fields");
                }
            }
            // Inline `Option<rc<int64>>` strong options cannot sit in a class
            // field; the class-lane `Option<Rc<Class>>` carries a one-word
            // handle that the field slot retains/releases on overwrite.
            if ty.owns_rc_handle() && ty.rc_option_handle().is_none() {
                self.error_code(module, field.span, "E_OPTION_CONTEXT",
                    "an inline optional strong reference cannot be stored in a class field; keep it in a local or parameter");
            }
            if ty.contains_payload_enum() {
                self.error_code(module, field.span, "E_PAYLOAD_ENUM_CONTEXT",
                    "named payload enums cannot be stored in fields");
            }
            if ty.contains_simd128() {
                self.error(module, field.span, "class fields cannot contain SIMD vectors (`int32x4` or `float32x4`)");
            }
            if ty == Type::Void {
                self.error(module, field.span, "struct fields cannot have type `void`");
            }
            fields.push((field.name.clone(), ty, field.annotations.clone()));
        }
        let implements = self.resolve_implemented_interfaces(module, &decl);
        self.structs.insert(
            key.clone(),
            StructDef {
                key: key.clone(),
                module,
                name: decl.name.clone(),
                is_value: decl.is_value,
                type_params: decl.type_params.clone(),
                generic_instance: None,
                implements: implements.clone(),
                fields,
                readonly_fields,
                annotations: decl.annotations.clone(),
                span: decl.span,
                is_pub: decl.is_pub,
            },
        );
        for method in &decl.methods {
            self.register_method(module, &decl.name, method);
        }
        if let [method] = decl.associated.as_slice() {
            let mut backing = method.clone();
            backing.name = derive::factory_name(&decl.name);
            backing.is_pub = false;
            let backing_key = format!("m{module}::{}", backing.name);
            self.register_fn(module, backing);
            self.default_factories.insert(key.clone(), backing_key);
        }
        self.generic_params.clear();
        for interface in &implements {
            self.verify_implements(module, &decl, interface);
        }
    }

    fn resolve_implemented_interfaces(&mut self, module: usize, decl: &StructDecl) -> Vec<String> {
        let mut keys = Vec::with_capacity(decl.implements.len());
        for name in &decl.implements {
            let Some(key) = self.named_type_key(module, name) else {
                let (alias, _) = Self::split_qualified(name).expect("only missing aliases fail to resolve");
                self.error(module, decl.span, format!("unknown module alias `{alias}`"));
                continue;
            };
            let Some(interface) = self.interfaces.get(&key) else {
                self.error(module, decl.span,
                    format!("class `{}` implements unknown interface `{name}`", decl.name));
                continue;
            };
            if interface.module != module && !interface.is_pub {
                self.error_code(module, decl.span, "E_INTERFACE_IMPL_PRIVATE",
                    format!("interface `{name}` is private"));
                continue;
            }
            if keys.contains(&key) {
                self.error_code(module, decl.span, "E_INTERFACE_IMPL_DUPLICATE",
                    format!("class `{}` implements interface `{name}` more than once", decl.name));
                continue;
            }
            keys.push(key);
        }
        keys
    }

    fn verify_implements(&mut self, module: usize, decl: &StructDecl, key: &str) {
        let class = &decl.name;
        let span = decl.span;
        let interface = self.interfaces[key].clone();
        for required in &interface.methods {
            let key = format!("m{}::{}::{}", module, class, required.name);
            let actual = match self.functions.get(&key) {
                Some(actual) => actual,
                None => {
                    self.error(
                        module,
                        span,
                        format!(
                            "class `{}` does not implement interface method `{}`",
                            class, required.name
                        ),
                    );
                    continue;
                }
            };
            // Interface calls select the concrete key directly. There is
            // no thunk for async, foreign, missing, or generic method bodies.
            // Inspect method-local syntactic parameters, not the combined
            // FnDef list that can also include enclosing class parameters.
            let method_has_type_params = decl.methods.iter().any(|method| {
                method.name == required.name && !method.type_params.is_empty()
            });
            if actual.is_async || actual.is_extern || actual.dll.is_some() || actual.body.is_none()
                || actual.is_specialization_template() || method_has_type_params
            {
                self.error_code(module, actual.span, "E_INTERFACE_IMPL_CALLABLE", format!(
                    "method `{}` implementing interface `{}` needs a concrete synchronous Wang body",
                    required.name, interface.name,
                ));
                continue;
            }
            let params_match = actual.params.iter().map(|(_, ty)| ty)
                .eq(required.params.iter().map(|(_, ty)| ty));
            // General call-site compatibility includes erased types and FFI
            // adapters. Neither is a representation conversion at dispatch.
            if !params_match || actual.ret != required.ret
                || actual.take_params != required.take_params
                || actual.mutable_params != required.mutable_params
            {
                self.error_code(module, actual.span, "E_INTERFACE_IMPL_SIGNATURE", format!(
                    "method `{}` signature does not match interface `{}`: expected exact parameter types, modes and result",
                    required.name, interface.name,
                ));
            }
        }
    }

    fn register_method(&mut self, module: usize, class: &str, decl: &FnDecl) {
        let key = format!("m{}::{}::{}", module, class, decl.name);
        if self.functions.contains_key(&key) {
            self.error(
                module,
                decl.span,
                format!("duplicate method `{}` in class `{}`", decl.name, class),
            );
            return;
        }
        let outer = self.generic_params.clone();
        let owner_key = format!("m{module}::{class}");
        let mut method_type_params = self.structs[&owner_key].type_params.clone();
        for param in &decl.type_params {
            if !method_type_params.contains(param) {
                method_type_params.push(param.clone());
            }
        }
        self.reject_explicit_params(module, &decl.params, "methods");
        // As for ordinary free functions, certify the written bare slots
        // before any call can request a concrete instance. An owner with
        // its own generic slots is not this concrete-receiver contract.
        let slot_scope = if outer.is_empty() {
            specialization::plain_template_slots(decl).map(|params| (key.as_str(), params))
        } else {
            None
        };
        self.generic_params = method_type_params.iter().cloned().collect();
        let mut params = Vec::new();
        for p in &decl.params {
            if p.name == "self" {
                self.error(
                    module,
                    p.span,
                    "`self` is implicit in methods and cannot be a parameter",
                );
                continue;
            }
            if params.iter().any(|(n, _)| n == &p.name) {
                self.error(
                    module,
                    p.span,
                    format!("duplicate parameter `{}` in method `{}`", p.name, decl.name),
                );
                continue;
            }
            let ty = self.resolve_free_signature_type(&p.ty, module, slot_scope);
            if ty == Type::Void {
                self.error(module, p.span, "parameters cannot have type `void`");
            }
            params.push((p.name.clone(), ty));
        }
        let ret = decl
            .ret
            .as_ref()
            .map(|t| self.resolve_free_signature_type(t, module, slot_scope))
            .unwrap_or(Type::Void);
        self.generic_params = outer;
        self.async_views.note(&key, decl);
        if (decl.body.is_none() || !method_type_params.is_empty() || decl.is_async)
            && (self.is_record(&ret) || params.iter().any(|(_, ty)| self.is_record(ty)))
        {
            self.error(module, decl.span, "value struct requires a concrete synchronous method");
        }
        if let Some(family) = Self::signature_sum(&ret, &params) {
            self.reject_sum(module, decl.span, family, "method signatures");
        }
        if ret == Type::Float32x4 || params.iter().any(|(_, ty)| *ty == Type::Float32x4) {
            self.error(module, decl.span, "`float32x4` signatures require a direct synchronous Wang free function");
        }
        if decl.body.is_none()
            && (ret.contains_simd128() || params.iter().any(|(_, ty)| ty.contains_simd128()))
        {
            self.error(module, decl.span, "SIMD vectors (`int32x4` or `float32x4`) are not supported in extern signatures");
        }
        self.functions.insert(
            key.clone(),
            FnDef {
                key,
                module,
                name: format!("{}.{}", class, decl.name),
                type_params: method_type_params,
                params,
                take_params: Default::default(),
                mutable_params: Default::default(),
                generic_instance: None,
                ret,
                body: decl.body.clone(),
                statements: Default::default(),
                annotations: decl.annotations.clone(),
                span: decl.span,
                is_pub: decl.is_pub,
                is_extern: decl.body.is_none(),
                is_async: decl.is_async,
                dll: decl.dll.clone(),
            },
        );
    }

    fn reject_explicit_params(&mut self, module: usize, params: &[Param], reason: &str) {
        for param in params {
            let (code, name) = match param.mode {
                ParamMode::Borrow => continue,
                ParamMode::BorrowMut => ("E_VAR_SIGNATURE", "var"),
                ParamMode::Take => ("E_TAKE_SIGNATURE", "take"),
            };
            self.error_code(module, param.span, code,
                format!("{name} parameters are not supported in {reason}"));
        }
    }

    fn register_fn(&mut self, module: usize, decl: FnDecl) {
        let key = format!("m{}::{}", module, decl.name);
        if self.functions.contains_key(&key) {
            self.error(
                module,
                decl.span,
                format!("duplicate function `{}` in this module", decl.name),
            );
            return;
        }
        let before_signature = self.diagnostics.len();
        let slot_scope = specialization::plain_template_slots(&decl)
            .map(|params| (key.as_str(), params));
        self.generic_params = decl.type_params.iter().cloned().collect();
        let mut params = Vec::new();
        for p in &decl.params {
            if params.iter().any(|(n, _)| n == &p.name) {
                self.error(
                    module,
                    p.span,
                    format!(
                        "duplicate parameter `{}` in function `{}`",
                        p.name, decl.name
                    ),
                );
                continue;
            }
            let ty = self.resolve_free_signature_type(&p.ty, module, slot_scope);
            if ty == Type::Void {
                self.error(module, p.span, "parameters cannot have type `void`");
            }
            params.push((p.name.clone(), ty));
        }
        let ret = decl
            .ret
            .as_ref()
            .map(|t| self.resolve_free_signature_type(t, module, slot_scope))
            .unwrap_or(Type::Void);
        self.generic_params.clear();
        if !decl.type_bounds.is_empty() && !self.declare_nominal_bound(module, &key, &decl, &params, &ret) {
            return;
        }
        self.async_views.note(&key, &decl);
        let is_extern = decl.body.is_none();
        let take_params: std::sync::Arc<[usize]> = decl.params.iter().enumerate()
            .filter_map(|(i, p)| (p.mode == ParamMode::Take).then_some(i))
            .collect::<Vec<_>>().into();
        let mutable_params: std::sync::Arc<[usize]> = decl.params.iter().enumerate()
            .filter_map(|(i, p)| (p.mode == ParamMode::BorrowMut).then_some(i))
            .collect::<Vec<_>>().into();
        if is_extern || decl.name == "main" || decl.is_async
            || !decl.type_params.is_empty() || !decl.annotations.is_empty()
        {
            self.reject_explicit_params(module, &decl.params,
                "extern, entry, async, generic or annotated functions");
        }
        let stock_record = self.is_record(&ret) && self.nominate_stock_record_worker(module, &decl, &params, &ret);
        if (is_extern || (module == self.entry && decl.name == "main")
            || !decl.type_params.is_empty() || decl.is_async)
            && ((!stock_record && self.is_record(&ret)) || params.iter().any(|(_, ty)| self.is_record(ty)))
        {
            self.error(module, decl.span, "value struct cannot cross extern, entry, generic or async signatures");
        }
        if is_extern || decl.name == "main" || !decl.type_params.is_empty()
            || !decl.annotations.is_empty() || decl.is_async
        {
            if let Some(family) = Self::signature_sum(&ret, &params) {
                self.reject_sum(module, decl.span, family, "extern, entry, generic, annotated or async signatures");
            }
            if ret.owns_rc_handle() || params.iter().any(|(_, ty)| ty.owns_rc_handle()) {
                let crosses_host_boundary = is_extern || (module == self.entry && decl.name == "main");
                if crosses_host_boundary {
                    self.error_code(module, decl.span, "E_OPTION_CONTEXT",
                        "an optional class reference cannot cross an extern or entry signature: \
                         the C/host ABI carries no retain/release or ownership rules, so a strong \
                         handle crossing would leak or dangle; keep the optional owner inside Wang \
                         frames, class fields, globals or lists");
                }
                // Generic, annotated and async functions keep the ordinary free-function
                // ownership rules: the optional strong reference moves into the frame
                // parameter scope, and a returned optional moves out.
            }
        }
        if (decl.is_async || !decl.type_params.is_empty())
            && (ret == Type::Float32x4 || params.iter().any(|(_, ty)| *ty == Type::Float32x4))
        {
            self.error(module, decl.span, "`float32x4` signatures require a direct synchronous Wang free function");
        }
        if (is_extern || (module == self.entry && decl.name == "main"))
            && (ret.contains_simd128() || params.iter().any(|(_, ty)| ty.contains_simd128()))
        {
            self.error(module, decl.span, "SIMD vectors (`int32x4` or `float32x4`) are not supported in extern or entry signatures");
        }
        // Keep any more specific type, ownership, record or sum diagnostic.
        // A DLL declaration must be admissible even if no caller reaches it.
        if self.diagnostics.len() == before_signature {
            if let Some(reason) = decl.dll.as_deref().and_then(crate::ffi::library_name_error) {
                self.error_code(module, decl.span, crate::ffi::LIBRARY_NAME_CODE, reason);
            } else if let Some((span, reason)) = crate::ffi::declaration_error(&decl, &params, &ret) {
                self.error_code(module, span, "E_FFI_SIGNATURE", reason);
            }
        }
        // Host boundary is a capability: a restricted policy must list `Ffi`
        // before an extern host callback or bound DLL import may be declared.
        if is_extern
            && self.allowed.as_ref().is_some_and(|allowed| !allowed.contains(crate::ffi::FFI_CAPABILITY))
        {
            let what = if decl.dll.is_some() { "foreign library import" } else { "extern host callback" };
            self.error_code(
                module,
                decl.span,
                "E_MODULE_DENIED",
                format!("{what} `{}` is disabled by the project module policy", decl.name),
            );
        }
        if let Some(body) = &decl.body {
            if let Some(last) = decl.params.last() {
                let _ = last;
            }
            let _ = body;
        }
        self.functions.insert(
            key.clone(),
            FnDef {
                key,
                module,
                name: decl.name,
                type_params: decl.type_params,
                params,
                take_params,
                mutable_params,
                generic_instance: None,
                ret,
                body: decl.body,
                statements: Default::default(),
                annotations: decl.annotations,
                span: decl.span,
                is_pub: decl.is_pub,
                is_extern,
                is_async: decl.is_async,
                dll: decl.dll.clone(),
            },
        );
    }

    fn register_global(&mut self, module: usize, decl: GlobalDecl) {
        let key = format!("m{}::{}", module, decl.name);
        if self.globals.contains_key(&key) {
            self.error(
                module,
                decl.span,
                format!("duplicate global `{}` in this module", decl.name),
            );
            return;
        }
        let declared = decl.ty.as_ref().map(|t| self.resolve_type(t, module));
        if declared.as_ref().is_some_and(Type::contains_payload_enum) {
            self.error_code(module, decl.span, "E_PAYLOAD_ENUM_CONTEXT",
                "named payload enums cannot be stored in globals");
        }
        if declared.as_ref() == Some(&Type::Void) {
            self.error(module, decl.span, "globals cannot have type `void`");
        }
        if decl.hot && !decl.mutable {
            self.error(module, decl.span, "`hot` globals must be mutable");
        }
        if declared.is_none() && decl.init.is_none() {
            self.error(
                module,
                decl.span,
                format!(
                    "global `{}` needs a type annotation or an initializer",
                    decl.name
                ),
            );
        }
        self.globals.insert(
            key.clone(),
            GlobalDef {
                key,
                module,
                name: decl.name,
                ty: declared.unwrap_or(Type::Error),
                mutable: decl.mutable,
                hot: decl.hot,
                annotations: decl.annotations,
                init: decl.init,
                span: decl.span,
                is_pub: decl.is_pub,
            },
        );
    }

    fn check_globals(&mut self) {
        // Use the executable order: dependencies first, then source order in
        // each module. Declared types are already available from signatures.
        let keys = initialization_order::global_keys(&self.modules, self.entry, &self.globals);
        for key in keys {
            let g = self.globals[&key].clone();
            self.current_module = g.module;
            self.scopes.clear();
            self.in_global_init = true;
            let has_declared = g.ty != Type::Error;
            let expected = if has_declared {
                Some(g.ty.clone())
            } else {
                None
            };
            let ty = if let Some(init) = &g.init {
                let before = self.diagnostics.len();
                let ty = self.check_expr(init, expected.as_ref());
                self.reject_local_view_escape(init, &ty, "stored in a module-level global");
                if ty == Type::Error && self.diagnostics.len() == before {
                    self.error_code(g.module, init.span, "E_GLOBAL_INFERENCE",
                        "global initializer type could not be determined");
                }
                ty
            } else if has_declared {
                self.defaultable(&g.ty, g.module, g.span);
                g.ty.clone()
            } else {
                Type::Error
            };
            if ty == Type::Void {
                self.error(g.module, g.span, "global initializer cannot produce `void`");
            }
            if (self.is_record(&ty) || self.is_record(&g.ty))
                && !(self.profile == ExecutorProfile::HostedHotPod
                    && crate::hot_schema::pod_state::declared_hosted_global(
                        &self.structs, self.entry, &g, &ty,
                    ))
            {
                self.error(g.module, g.span, "globals cannot contain a value struct");
            }
            if let Some(family) = ty.inline_sum().or_else(|| g.ty.inline_sum()) {
                self.reject_sum(g.module, g.span, family, "global storage");
            }
            if ty.contains_simd128() || g.ty.contains_simd128() {
                self.error(g.module, g.span, "globals cannot contain SIMD vectors (`int32x4` or `float32x4`)");
            }
            if let Some(global) = self.globals.get_mut(&g.key) {
                global.ty = if matches!(ty, Type::Error | Type::Void) {
                    g.ty.clone()
                } else {
                    settle_literal(ty)
                };
            }
            self.in_global_init = false;
        }
    }

    fn check_global_read_type(&mut self, ty: Type, span: Span, name: &str) -> Type {
        if self.in_global_init && ty == Type::Error {
            self.error_code(self.current_module, span, "E_GLOBAL_INFERENCE",
                format!("global `{name}` has no known type here; annotate its type or initialize it earlier"));
        }
        ty
    }

    fn defaultable(&mut self, ty: &Type, module: usize, span: Span) {
        match ty {
            Type::Void | Type::Error => {}
            Type::Enum(_) => self.error(module, span, "an enum global needs an initializer"),
            Type::PayloadEnum(_) => self.error_code(module, span, "E_PAYLOAD_ENUM_CONTEXT",
                "named payload enums cannot be stored in globals"),
            Type::Struct(_) => {
                self.error(
                    module,
                    span,
                    "a struct global needs an initializer (structs have no default value)",
                );
            }
            _ if initialization::requires_initializer(ty) => self.error_code(
                module,
                span,
                "E_GLOBAL_INIT_REQUIRED",
                format!("a `{ty}` global needs an initializer (no valid default value)"),
            ),
            _ => {}
        }
    }

    fn check_function_bodies(&mut self, mut watch: Option<&mut WatchBodyCheck<'_>>) {
        self.nominate_stock_typed_helper();
        let start = watch.as_ref().map(|_| std::time::Instant::now());
        let mut entries: Vec<_> = self.functions.values()
            .filter(|f| f.generic_instance.is_none()).cloned().collect();
        // Prove bounded declarations symbolically before any direct caller
        // can request an instance, even if those declarations are never called.
        entries.sort_by(|a, b| {
            let ordinary = |f: &FnDef| self.nominal_bounds.interface(&f.key).is_none();
            (ordinary(a), &a.key).cmp(&(ordinary(b), &b.key))
        });
        for f in &entries {
            self.check_function_body(f, watch.as_deref_mut());
        }
        // Each concrete identity is queued only once. Rechecking may discover
        // its proven downstream clone, while the shared budget bounds the queue.
        while let Some(key) = self.scalar_specialization.pending.pop_front() {
            let instance = self.functions[&key].clone();
            self.check_function_body(&instance, watch.as_deref_mut());
        }
        if let (Some(session), Some(start)) = (watch, start) {
            session.stats.elapsed_us = start.elapsed().as_micros().min(u64::MAX as u128) as u64;
        }
    }

    fn check_function_body(&mut self, f: &FnDef, mut watch: Option<&mut WatchBodyCheck<'_>>) {
        let is_template = f.is_specialization_template();
        let nominal_bound = self.nominal_bounds.interface(&f.key).map(str::to_owned);
        if f.body.is_none() || (is_template && nominal_bound.is_none()
            && !self.scalar_specialization.is_verified(&f.key)) {
            return;
        }
        if is_template && nominal_bound.is_none() {
            self.scalar_specialization.enter_template_body(&f.key);
        }
        let prior_errors = self.diagnostics.len();
        self.current_module = f.module;
        self.current_ret = f.ret.clone();
        self.generic_params = f.type_params.iter().cloned().collect();
        self.loop_depth = 0;
        self.in_global_init = false;
        self.async_depth = usize::from(f.is_async);
        let plain_free = !f.is_async && !f.is_extern && f.type_params.is_empty()
            && f.generic_instance.is_none() && f.annotations.is_empty()
            && f.key == format!("m{}::{}", f.module, f.name);
        let linked_outer = self.enter_linked_i32_body(f);
        let linked = linked_outer.is_some();
        let typed_outer = linked_outer.or_else(|| self.enter_typed_helper_body(f));
        self.typed_tasks.in_entry = linked || (plain_free && f.module == self.entry && self.globals.is_empty()
            && (f.name == "main" || self.typed_tasks.helper));
        self.typed_tasks.owner = self.typed_tasks.in_entry.then(|| f.key.clone());
        self.packed_function = plain_free.then(|| f.key.clone());
        self.payload_function = plain_free;
        self.readonly_generic_locals = plain_free;
        self.packed_declarations = 0;
        self.scopes.clear();
        self.scopes.push(HashMap::new());
        if let Some((owner, _)) = f.key.rsplit_once("::") {
            if owner.contains("::") && self.structs.contains_key(owner) {
                self.declare("self", Type::Struct(owner.to_string()), false, f.span);
            }
        }
        for (name, ty) in &f.params {
            let body_ty = match (&nominal_bound, ty) {
                (Some(interface), Type::GenericSlot { declaration, ordinal: 0 }) if *declaration == f.key =>
                    Type::Struct(interface.clone()),
                _ => ty.clone(),
            };
            self.declare(name, body_ty, false, f.span);
            if let Some(local) = self.scopes.last_mut().and_then(|s| s.get_mut(name)) {
                local.view_origin = Some(ViewOrigin::Param);
            }
        }
        let body = f.body.as_ref().unwrap();
        // A watch body replay does not carry the private helper's affine
        // checker rows. Reconstruct them from that original source body.
        let replayed = typed_outer.is_none() && self.diagnostics.is_empty() && watch.as_deref_mut()
            .is_some_and(|session| session.replay(f, &mut self.types, &mut self.resolutions));
        if !replayed {
            self.check_block(body, true);
            if f.ret != Type::Void
                && !block_returns(body)
                && !(plain_free && definite_return::proven(body, &self.types, &self.resolutions))
                && !self.specialized_literal_returns(f, body)
            {
                self.error(
                    f.module,
                    f.span,
                    format!(
                        "function `{}` may reach the end without returning `{}`",
                        f.name, f.ret
                    ),
                );
            }
            if let Some(session) = watch {
                session.stats.checked += 1;
                if self.diagnostics.is_empty() {
                    session.record(f, &self.types, &self.resolutions);
                }
            }
        }
        if let Some(outer) = typed_outer {
            if linked { self.finish_linked_i32_body(f, outer); }
            else { self.finish_typed_helper_body(f, outer); }
        }
        if nominal_bound.is_some() {
            self.prove_nominal_bound(f, prior_errors);
        }
        self.scopes.clear();
        self.scalar_specialization.leave_template_body();
    }

    fn finish(&mut self) -> CheckedProject {
        let mut reflection = Reflection::default();
        // Dynamic object construction and field setters only apply to classes.
        let mut structs: Vec<StructDef> = self.structs.values()
            .filter(|s| crate::reflection::field_target::visible(s)).cloned().collect();
        structs.sort_by(|a, b| a.key.cmp(&b.key));
        for s in &structs {
            reflection.types.push(MetaType {
                name: s.name.clone(),
                key: s.key.clone(),
                annotations: s.annotations.clone(),
                fields: s
                    .fields
                    .iter()
                    .map(|(n, t, a)| MetaField {
                        name: n.clone(),
                        ty: t.clone(),
                        annotations: a.clone(),
                    })
                    .collect(),
            });
        }
        let mut fns: Vec<FnDef> = self.functions.values()
            .filter(|f| f.generic_instance.is_none()).cloned().collect();
        fns.sort_by(|a, b| a.key.cmp(&b.key));
        for f in &fns {
            if self.default_factories.values().any(|key| key == &f.key) { continue; }
            let (kind, owner) = match f.key.rsplit_once("::") {
                Some((prefix, _)) if prefix.contains("::") => (
                    "method".to_string(),
                    self.structs
                        .get(prefix)
                        .map(|s| s.name.clone())
                        .or_else(|| prefix.rsplit("::").next().map(str::to_string)),
                ),
                _ => ("fn".to_string(), None),
            };
            reflection.functions.push(MetaFn {
                name: f.name.clone(),
                key: f.key.clone(),
                module: f.module,
                kind,
                owner,
                annotations: f.annotations.clone(),
            });
        }
        let mut globals: Vec<GlobalDef> = self.globals.values().cloned().collect();
        globals.sort_by(|a, b| a.key.cmp(&b.key));
        for g in &globals {
            reflection.globals.push(MetaGlobal {
                name: g.name.clone(),
                key: g.key.clone(),
                annotations: g.annotations.clone(),
            });
        }
        let static_paths = crate::hybrid::collect_static_paths(&self.modules);
        let modules = self
            .modules
            .iter()
            .map(|m| CheckedModule {
                id: m.id,
                path: m.path.clone(),
                source: m.source.clone(),
                aliases: m.aliases.clone(),
                source_file_aliases: m.source_file_aliases.clone(),
                ambiguous_link_target: false,
                package_imports: m.ast.items.iter().filter_map(|item| {
                    let Item::Import(import) = item else { return None };
                    let ImportPath::Package(name) = &import.path else { return None };
                    let alias = import.alias.as_ref().unwrap_or(name);
                    m.aliases.get(alias).map(|&target| (name.clone(), target))
                }).collect(),
                package_root: m.package_root.clone(),
                is_dep: m.is_dep,
            })
            .collect();
        CheckedProject {
            derive_requests: Default::default(),
            associated_backings: self.default_factories.values().cloned().collect(),
            hosted_source_only: self.profile == ExecutorProfile::HostedHotPod,
            typed_task_sources: self.typed_tasks.launch.clone().zip(self.typed_tasks.wait.clone()),
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            linked_i32_parent: self.typed_tasks.linked_i32_parent.clone(),
            typed_task_group: self.typed_tasks.grouped,
            typed_task_join_all: self.typed_tasks.join_all.clone(),
            typed_task_alternatives: self.typed_tasks.alternatives.clone(),
            typed_task_prior: self.typed_tasks.prior.clone(),
            typed_helper_rows: self.typed_tasks.closed_helpers.clone(),
            typed_task_join: self.typed_tasks.join.clone(),
            typed_record_worker: self.typed_tasks.record_worker.clone(),
            fallible_task_functions: std::collections::BTreeSet::new(),
            checked_task_leaf_sites: std::collections::BTreeMap::new(),
            checked_task_leaf_frames: std::collections::BTreeSet::new(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            arc_task_handoffs: HashMap::new(),
            byte_growth: HashMap::new(),
            tcp_send_windows: HashMap::new(),
            direct_tcp_receives: self.direct_tcp_receives.clone(),
            class_equality_origins: std::mem::take(&mut self.class_equality_origins),
            class_equality_unchecked_write: self.class_equality_unchecked_write,
            resumable_tasks: HashMap::new(),
            const_eval_returns: HashMap::new(),
            modules,
            entry: self.entry,
            static_paths,
            types: self.types.clone(),
            resolutions: self.resolutions.clone(),
            functions: self.functions.clone(),
            structs: self.structs.clone(),
            value_layouts: HashMap::new(),
            packed_records: self.packed_records.clone(),
            packed_lists: self.packed_lists.clone(),
            dense_lists: Default::default(),
            owned_records: Default::default(),
            interfaces: self.interfaces.clone(),
            enums: self.enums.clone(),
            globals: self.globals.clone(),
            global_initialization_keys: initialization_order::global_keys(
                &self.modules, self.entry, &self.globals,
            ),
            reflection,
        }
    }

    // ------------------------------------------------------------------
    // Types and symbols
    // ------------------------------------------------------------------

    fn resolve_type(&mut self, tr: &TypeRef, module: usize) -> Type {
        let ty = self.resolve_type_inner(tr, module);
        if ty.contains_payload_enum() && !matches!(ty, Type::PayloadEnum(_)) {
            self.error_code(module, tr.span, "E_PAYLOAD_ENUM_CONTEXT",
                "named payload enums cannot appear in containers, references or function values");
            Type::Error
        } else {
            ty
        }
    }

    // Error is a recovery type, not a diagnostic. Reject absence at the
    // original type/producer before inference or erasure can hide it.
    fn reject_void_value(&mut self, module: usize, span: Span) -> Type {
        self.error_code(module, span, "E_VOID_VALUE",
            "`void` produces no value; use a value or an explicit supported Option instead");
        Type::Error
    }

    fn resolve_slot_type(&mut self, tr: &TypeRef, module: usize) -> Type {
        match self.resolve_type(tr, module) {
            Type::Void => self.reject_void_value(module, tr.span),
            ty => ty,
        }
    }

    fn resolve_type_inner(&mut self, tr: &TypeRef, module: usize) -> Type {
        match &tr.kind {
            TypeRefKind::FixedArray { .. } => {
                self.error_code(module, tr.span, "E_FIXED_ARRAY_CONTEXT",
                    "inline array types are only supported as value struct fields");
                Type::Error
            }
            TypeRefKind::Array(inner) => {
                let inner_ty = self.resolve_slot_type(inner, module);
                if inner_ty.owns_rc_handle() {
                    self.error_code(module, tr.span, "E_OPTION_CONTEXT",
                        "a fixed array stores inline scalar slots without retain/release on overwrite; \
                         keep an optional strong reference in a List, class field or global instead");
                    return Type::Error;
                }
                if let Some(family) = inner_ty.inline_sum() {
                    return self.reject_sum(module, tr.span, family, "arrays");
                }
                if self.is_record(&inner_ty) {
                    self.error(module, tr.span, "arrays cannot contain a value struct");
                    return Type::Error;
                }
                if inner_ty.contains_simd128() {
                    self.error(module, tr.span, "arrays cannot contain SIMD vectors (`int32x4` or `float32x4`)");
                    return Type::Error;
                }
                if inner_ty.is_error() {
                    Type::Error
                } else {
                    Type::Array(Box::new(inner_ty))
                }
            }
            TypeRefKind::Named {
                module: qualifier,
                name,
                args,
            } => {
                if qualifier.is_none() && self.generic_params.contains(name) {
                    if !args.is_empty() {
                        self.error_code(module, tr.span, "E_GENERIC_SLOT_APPLICATION",
                            format!("type parameter {name} must be bare; it does not accept type arguments"));
                        return Type::Error;
                    }
                    return Type::TypeParam;
                }
                if qualifier.is_none() && name == "Task" && !args.is_empty() {
                    self.error_code(module, tr.span, "E_TYPED_TASK_CONTEXT",
                        "typed task types are restricted to an explicitly annotated direct main launch");
                    return Type::Error;
                }
                if let Some(problem) = self.generic_class_type_reference(module, qualifier.as_deref(), name, tr.span) {
                    return problem;
                }
                if let Some(family) = qualifier.is_none().then(|| InlineFamily::from_namespace(name)).flatten() {
                    let key = format!("m{module}::{name}");
                    if !self.structs.contains_key(&key) && !self.enums.contains_key(&key)
                        && !self.interfaces.contains_key(&key)
                    {
                        return self.resolve_sum(module, tr.span, family, args);
                    }
                }
                if !args.is_empty() {
                    if qualifier.is_some() {
                        self.error(
                            module,
                            tr.span,
                            "generic arguments are not supported on imported types",
                        );
                        return Type::Error;
                    }
                    let resolved: Vec<Type> =
                        args.iter().map(|a| self.resolve_slot_type(a, module)).collect();
                    if let Some(family) = resolved.iter().find_map(Type::inline_sum) {
                        return self.reject_sum(module, tr.span, family, "generic containers or nested sums");
                    }
                    if resolved.iter().any(|ty| self.is_record(ty)) {
                        self.error(module, tr.span, "value struct cannot be a generic type argument");
                        return Type::Error;
                    }
                    if resolved.iter().any(Type::contains_simd128) {
                        self.error(module, tr.span, "SIMD vectors (`int32x4` or `float32x4`) cannot be a generic type argument");
                        return Type::Error;
                    }
                    if resolved.iter().any(Type::is_error) {
                        return Type::Error;
                    }
                    return match (name.as_str(), resolved.as_slice()) {
                        ("List", [inner]) => Type::List(Box::new(inner.clone())),
                        ("ReadOnlyList", [inner]) => Type::ReadOnlyList(Box::new(inner.clone())),
                        ("Set", [inner]) => Type::Set(Box::new(inner.clone())),
                        ("ReadOnlySet", [inner]) => Type::ReadOnlySet(Box::new(inner.clone())),
                        ("Queue", [inner]) => Type::Queue(Box::new(inner.clone())),
                        ("Channel", [inner]) => Type::Channel(Box::new(inner.clone())),
                        ("Rc" | "rc", [inner]) => Type::Rc(Box::new(inner.clone())),
                        ("Arc" | "arc", [inner]) => Type::Arc(Box::new(inner.clone())),
                        ("Weak" | "weak", [inner]) => Type::Weak(Box::new(inner.clone())),
                        ("ArenaRef" | "arenaref", [inner]) => Type::ArenaRef(Box::new(inner.clone())),
                        ("Map", [key, value]) => {
                            Type::Map(Box::new(key.clone()), Box::new(value.clone()))
                        }
                        ("ReadOnlyMap", [key, value]) => {
                            Type::ReadOnlyMap(Box::new(key.clone()), Box::new(value.clone()))
                        }
                        ("List", _) => {
                            self.error(module, tr.span, "`List` takes exactly one type argument");
                            Type::Error
                        }
                        ("ReadOnlyList", _) => {
                            self.error(
                                module,
                                tr.span,
                                "`ReadOnlyList` takes exactly one type argument",
                            );
                            Type::Error
                        }
                        ("Set", _) => {
                            self.error(module, tr.span, "`Set` takes exactly one type argument");
                            Type::Error
                        }
                        ("ReadOnlySet", _) => {
                            self.error(
                                module,
                                tr.span,
                                "`ReadOnlySet` takes exactly one type argument",
                            );
                            Type::Error
                        }
                        ("Queue", _) => {
                            self.error(module, tr.span, "`Queue` takes exactly one type argument");
                            Type::Error
                        }
                        ("Channel", _) => {
                            self.error(module, tr.span, "`Channel` takes exactly one type argument");
                            Type::Error
                        }
                        ("Map", _) => {
                            self.error(module, tr.span, "`Map` takes exactly two type arguments");
                            Type::Error
                        }
                        _ => {
                            if qualifier.is_none() {
                                let key = format!("m{}::{}", module, name);
                                if let Some(def) = self.structs.get(&key) {
                                    if def.type_params.len() == resolved.len() {
                                        return Type::Struct(key);
                                    }
                                    self.error(
                                        module,
                                        tr.span,
                                        format!(
                                            "struct `{}` expects {} type argument(s), found {}",
                                            name,
                                            def.type_params.len(),
                                            resolved.len()
                                        ),
                                    );
                                    return Type::Error;
                                }
                            }
                            self.error(
                                module,
                                tr.span,
                                format!("type `{}` does not accept generic arguments", name),
                            );
                            Type::Error
                        }
                    };
                }
                if let Some(q) = qualifier {
                    let Some(&target) = self.modules[module].aliases.get(q) else {
                        self.error(
                            module,
                            tr.span,
                            format!("unknown module alias `{}` in type `{}.{}`", q, q, name),
                        );
                        return Type::Error;
                    };
                    let key = format!("m{}::{}", target, name);
                    if let Some(e) = self.enums.get(&key) {
                        if e.is_payload() {
                            return if self.check_payload_import(module, target, q, e.is_pub, tr.span) {
                                Type::PayloadEnum(key)
                            } else {
                                Type::Error
                            };
                        }
                        return if e.is_pub {
                            Type::Enum(key)
                        } else {
                            self.error(
                                module,
                                tr.span,
                                format!("enum `{}.{}` is private", q, name),
                            );
                            Type::Error
                        };
                    }
                    match self.structs.get(&key) {
                        Some(s) if s.is_pub => Type::Struct(key),
                        Some(_) => {
                            self.error(
                                module,
                                tr.span,
                                format!("struct `{}.{}` is private", q, name),
                            );
                            Type::Error
                        }
                        None => match self.interfaces.get(&key) {
                            Some(interface) if interface.is_pub => Type::Struct(key),
                            Some(_) => {
                                self.error(
                                    module,
                                    tr.span,
                                    format!("interface `{}.{}` is private", q, name),
                                );
                                Type::Error
                            }
                            None => {
                                self.error(
                                    module,
                                    tr.span,
                                    format!("module `{}` has no struct or interface `{}`", q, name),
                                );
                                Type::Error
                            }
                        },
                    }
                } else if let Some(builtin) = Type::from_name(name) {
                    builtin
                } else {
                    let key = format!("m{}::{}", module, name);
                    if let Some(def) = self.enums.get(&key) {
                        return if def.is_payload() { Type::PayloadEnum(key) } else { Type::Enum(key) };
                    }
                    if self.structs.contains_key(&key) || self.interfaces.contains_key(&key) {
                        Type::Struct(key)
                    } else {
                        let message = match full_type_spelling(name) {
                            Some(full) => {
                                format!("unknown type `{}`; use the full name `{}`", name, full)
                            }
                            None => format!("unknown type `{}`", name),
                        };
                        self.error(module, tr.span, message);
                        Type::Error
                    }
                }
            }
        }
    }

    fn declare(&mut self, name: &str, ty: Type, mutable: bool, span: Span) {
        let module = self.current_module;
        if let Some(scope) = self.scopes.last_mut() {
            if scope.contains_key(name) {
                self.error(
                    module,
                    span,
                    format!("variable `{}` is already declared in this scope", name),
                );
                return;
            }
            scope.insert(name.to_string(), VarInfo {
                ty, mutable, packed: None, class_constructor: None, async_view_origin: None,
                view_origin: None, fn_ref: None,
            });
        }
    }

    fn lookup_local(&self, name: &str) -> Option<&VarInfo> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    fn is_local(&self, name: &str) -> bool {
        self.lookup_local(name).is_some()
    }

    fn lookup_global(&self, module: usize, name: &str) -> Option<&GlobalDef> {
        self.globals.get(&format!("m{}::{}", module, name))
    }

    /// Narrow provenance for a raw memview: does its backing owner come from
    /// a caller parameter, a global, a local temporary/buffer, or something
    /// the analysis does not trace? Only `Local` is rejected on escape.
    fn classify_view_origin(&self, e: &Expr) -> ViewOrigin {
        match &e.kind {
            ExprKind::BytesLit(_) => ViewOrigin::Local,
            ExprKind::Ident(name) => {
                if let Some(local) = self.lookup_local(name) {
                    return local.view_origin.unwrap_or(ViewOrigin::Unknown);
                }
                if self.lookup_global(self.current_module, name).is_some() {
                    ViewOrigin::Global
                } else {
                    ViewOrigin::Unknown
                }
            }
            ExprKind::Call { callee, .. } => match &callee.kind {
                ExprKind::Field { base, .. } => self.classify_view_origin(base),
                _ => ViewOrigin::Unknown,
            },
            ExprKind::Field { base, .. } => self.classify_view_origin(base),
            ExprKind::Index { base, .. } => self.classify_view_origin(base),
            ExprKind::Cast { expr, .. } => self.classify_view_origin(expr),
            _ => ViewOrigin::Unknown,
        }
    }

    fn reject_local_view_escape(&mut self, e: &Expr, actual: &Type, context: &str) {
        if self.async_depth != 0 || *actual != Type::MemView {
            return;
        }
        if self.classify_view_origin(e) == ViewOrigin::Local {
            self.error_code(
                self.current_module,
                e.span,
                "E_VIEW_ESCAPE",
                format!("a memview derived from a local temporary or local buffer cannot be {context}; return an owned byte copy (`Slice`) or a scalar"),
            );
        }
    }

    fn lookup_struct(&self, key: &str) -> Option<&StructDef> {
        self.structs.get(key)
    }

    // ------------------------------------------------------------------
    // Statements
    // ------------------------------------------------------------------

    fn check_block(&mut self, block: &Block, new_scope: bool) {
        let prior_region = self.packed_region.replace(block.span);
        let prior_borrows = self.packed_borrows;
        if new_scope {
            self.scopes.push(HashMap::new());
        }
        for stmt in &block.stmts {
            self.check_stmt(stmt);
        }
        self.packed_region = prior_region;
        self.packed_borrows = prior_borrows;
        if new_scope {
            self.scopes.pop();
        }
    }

    // parser/script.rs emits a single synthetic return at the end of
    // the synthetic entry. Its span is the expression itself, without
    // a return token. Explicit main and explicit returns never match.
    fn is_script_echo(&self, expr: &Expr, span: Span) -> bool {
        if self.current_module != self.entry || span != expr.span {
            return false;
        }
        let Some(Item::Fn(entry)) = self.modules[self.entry].ast.items.last() else {
            return false;
        };
        let Some(body) = &entry.body else { return false };
        entry.name == "main" && body.span == entry.span
            && matches!(body.stmts.last(), Some(Stmt::Return { value: Some(tail), span })
                if tail.id == expr.id && *span == tail.span)
    }

    fn check_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Let {
                name,
                mutable,
                ty,
                init,
                span,
            } => {
                if self.check_typed_task_binding(name, *mutable, ty.as_ref(), init, *span) {
                    return;
                }
                if self.check_packed_span_place(name, *mutable, ty.as_ref(), init, *span) {
                    return;
                }
                if self.check_list_place(name, *mutable, ty.as_ref(), init, *span) {
                    return;
                }
                if let Some(annotation) = ty.as_ref().filter(|ty| matches!(ty.kind, TypeRefKind::FixedArray { .. })) {
                    self.check_packed_local(name, *mutable, annotation, init, *span);
                    return;
                }
                let readonly_nominal = ty.as_ref().filter(|annotation| {
                    !*mutable && self.readonly_generic_locals && !self.in_global_init
                        && self.async_depth == 0 && self.result_try_args(init).is_none()
                        && self.is_readonly_generic_local_annotation(annotation)
                });
                let final_ty = if let Some(annotation) = readonly_nominal {
                    self.check_readonly_generic_local(annotation, init)
                } else {
                    let declared = ty
                        .as_ref()
                        .map(|t| self.resolve_type(t, self.current_module));
                    if declared.as_ref() == Some(&Type::Void) {
                        self.error(
                            self.current_module,
                            *span,
                            "variables cannot have type `void`",
                        );
                    }
                    let inferred = if let Some(args) = self.result_try_args(init) {
                        self.check_result_try(init, args, declared.as_ref())
                    } else {
                        self.check_expr(init, declared.as_ref())
                    };
                    settle_literal(declared.unwrap_or(inferred))
                };
                if *mutable && final_ty.owns_rc_handle() {
                    self.error_code(self.current_module, *span, "E_OPTION_RC_MUTABLE",
                        "use let for Option<rc<int64>>; mutable optional references are not supported");
                }
                if final_ty == Type::Void {
                    self.error(
                        self.current_module,
                        *span,
                        "variable initializer cannot produce `void`",
                    );
                } else if type_has_infer_error(&final_ty) {
                    self.error(
                        self.current_module,
                        *span,
                        "cannot infer generic type arguments; add a type annotation such as `List<int>`",
                    );
                }
                // Certify only an immutable binding of an exact complete
                // constructor (or another already-proved immutable binding).
                // Ordinary globals, parameters and rebinding are not evidence.
                let class_constructor = match &final_ty {
                    Type::Struct(key) if !*mutable && self.types.get(init.id as usize) == Some(&final_ty) => {
                        if self.structs.get(key).is_some_and(|def| {
                            crate::ir::checked_class_constructor(def, init, &self.types, &self.resolutions)
                        }) {
                            Some(init.id)
                        } else {
                            self.class_equality_origins.get(&init.id).copied()
                        }
                    }
                    _ => None,
                };
                let async_view_origin = (!*mutable && final_ty == Type::Any
                    && self.async_views.has_operand_origin(init.id)).then_some(init.id);
                let view_origin = (final_ty == Type::MemView || final_ty == Type::Bytes)
                    .then(|| self.classify_view_origin(init));
                let fn_ref = (!*mutable && matches!(final_ty, Type::Fn(..)))
                    .then(|| match self.resolutions.get(init.id as usize) {
                        Some(Res::FnRef { module, name }) => Some((*module, name.clone())),
                        _ => None,
                    })
                    .flatten();
                self.declare(name, final_ty, *mutable, *span);
                if let Some(local) = self.scopes.last_mut().and_then(|scope| scope.get_mut(name)) {
                    local.class_constructor = class_constructor;
                    local.async_view_origin = async_view_origin;
                    local.view_origin = view_origin;
                    local.fn_ref = fn_ref;
                }
            }
            Stmt::Assign {
                target,
                op,
                value,
                span,
            } => {
                if self.check_packed_store(target, *op, value) {
                    return;
                }
                let target_ty = self.check_lvalue(target);
                if let Some(operator) = crate::ir::compound(*op) {
                    self.check_compound_rhs(&target_ty, operator, value, *span);
                    if !target_ty.is_numeric() && target_ty != Type::Str {
                        self.error(
                            self.current_module,
                            *span,
                            format!("operator `{:?}` cannot be applied to `{}`", op, target_ty),
                        );
                    }
                    self.set_type(target.id, target_ty);
                } else {
                    self.check_expr(value, Some(&target_ty));
                }
            }
            Stmt::Expr(e) => {
                self.check_expr(e, None);
            }
            Stmt::If {
                cond,
                then_block,
                else_block,
                ..
            } => {
                self.check_bool(cond, "if condition");
                if self.check_typed_join_branch(cond, then_block, else_block.as_ref())
                    || self.check_typed_owner_arms(then_block, else_block.as_ref())
                {
                    return;
                }
                self.check_block(then_block, true);
                if let Some(else_block) = else_block {
                    self.check_block(else_block, true);
                }
            }
            Stmt::While { cond, body, .. } => {
                self.check_bool(cond, "while condition");
                self.loop_depth += 1;
                self.check_block(body, true);
                self.loop_depth -= 1;
            }
            Stmt::For {
                var,
                start,
                end,
                body,
                span,
            } => {
                let (st, et) = self.check_numeric_operands(start, end, None);
                let var_ty = match self.numeric_result(start, st, end, et, *span) {
                    Ok(t) if t.is_int() => t,
                    Ok(_) => {
                        self.error(self.current_module, *span, "range bounds must be integers");
                        Type::Int(IntTy::I32)
                    }
                    Err(()) => Type::Int(IntTy::I32),
                };
                self.scopes.push(HashMap::new());
                self.declare(var, var_ty.clone(), false, *span);
                self.loop_depth += 1;
                if !self.check_typed_owner_range(body, &var_ty) {
                    self.check_block(body, true);
                }
                self.loop_depth -= 1;
                self.scopes.pop();
            }
            Stmt::Break(span) => {
                if self.loop_depth == 0 {
                    self.error(self.current_module, *span, "`break` outside of a loop");
                }
            }
            Stmt::Continue(span) => {
                if self.loop_depth == 0 {
                    self.error(self.current_module, *span, "`continue` outside of a loop");
                }
            }
            Stmt::Return { value, span } => {
                if self.in_global_init {
                    self.error(
                        self.current_module,
                        *span,
                        "`return` cannot be used in a global initializer",
                    );
                    return;
                }
                if value.as_ref().is_some_and(|value| self.check_propagating_result_return(value)) {
                    return;
                }
                if self.current_ret == Type::Void {
                    if let Some(v) = value {
                        self.check_expr(v, None);
                        self.error(
                            self.current_module,
                            *span,
                            "this function returns `void` and cannot return a value",
                        );
                    }
                } else if let Some(v) = value {
                    // An any return accepts the computed value, not an untyped
                    // arithmetic operation. Keep the concrete result type for
                    // evaluation (including script tail expressions).
                    let expected = (self.current_ret != Type::Any).then(|| self.current_ret.clone());
                    let actual = self.check_expr(v, expected.as_ref());
                    self.reject_local_view_escape(v, &actual, "returned from a function");
                    if self.current_ret == Type::Any && self.is_record(&actual) {
                        self.error(self.current_module, v.span, "cannot return a value struct as `any`");
                    }
                    if self.current_ret == Type::Any {
                        if actual == Type::Void && !self.is_script_echo(v, *span) {
                            self.reject_void_value(self.current_module, v.span);
                        }
                        if let Some(family) = actual.inline_sum() {
                            self.reject_sum(self.current_module, v.span, family, "erased returns");
                        }
                    }
                    if self.current_ret == Type::Any && actual.contains_simd128() {
                        self.error(self.current_module, v.span, "cannot return SIMD vectors (`int32x4` or `float32x4`) as `any`");
                    }
                } else {
                    self.error(
                        self.current_module,
                        *span,
                        format!("expected a return value of type `{}`", self.current_ret),
                    );
                }
            }
            Stmt::Spawn { call, span } => {
                if self.profile == ExecutorProfile::HostedHotPod {
                    self.error_code(self.current_module, *span, "E_HOSTED_SOURCE_TASK",
                        "hosted POD source does not admit detached workers");
                    return;
                }
                if !matches!(call.kind, ExprKind::Call { .. }) {
                    self.error(
                        self.current_module,
                        *span,
                        "`wang func` expects a function call, e.g. `wang func worker(1);`",
                    );
                }
                let result = self.check_expr(call, None);
                if let ExprKind::Call { callee, args } = &call.kind {
                    if !result.is_error() {
                        let target_error = self.resolutions
                            .get(call.id as usize)
                            .and_then(|res| crate::ir::Call::lower(call, res))
                            .map_or(Some(crate::ir::SpawnTargetError::NotFreeFunction), |plan| {
                                plan.detached_target().err()
                            });
                        if let Some(error) = target_error {
                            self.error(self.current_module, *span, error.message());
                        } else {
                            self.reject_erased_async_call(call);
                        }
                    }
                    if result.contains_payload_enum() || self.has_payload_arguments(args) {
                        self.reject_payload_context(*span, "named payload enums cannot cross task slots");
                    }
                    let record_receiver = matches!(&callee.kind, ExprKind::Field { base, .. }
                        if self.types.get(base.id as usize).is_some_and(|t| self.is_record(t)));
                    if record_receiver || self.is_record(&result) || self.has_record_arg(args) {
                        self.error(self.current_module, *span, "cannot pass a value struct through task slots");
                    }
                    let vector_receiver = matches!(&callee.kind, ExprKind::Field { base, .. }
                        if self.types.get(base.id as usize).is_some_and(Type::contains_simd128));
                    if let Some(family) = result.inline_sum().or_else(|| self.sum_argument(args)) {
                        self.reject_sum(self.current_module, *span, family, "tasks");
                    }
                    if vector_receiver || result.contains_simd128() || self.has_vector_arg(args) {
                        self.error(self.current_module, *span, "cannot pass SIMD vectors (`int32x4` or `float32x4`) through task slots");
                    }
                }
            }
            Stmt::Block(b) => self.check_typed_owner_block(b),
        }
    }

    fn check_bool(&mut self, e: &Expr, what: &str) {
        let ty = self.check_expr(e, Some(&Type::Bool));
        if ty != Type::Bool && !ty.is_error() {
            self.error(
                self.current_module,
                e.span,
                format!("{} must be `bool`, found `{}`", what, ty),
            );
        }
    }

    fn check_lvalue(&mut self, e: &Expr) -> Type {
        if self.packed_binding(e).is_some() || matches!(&e.kind,
            ExprKind::Index { base, .. } if self.packed_binding(base).is_some())
        {
            return self.reject_packed_use(e);
        }
        let module = self.current_module;
        match &e.kind {
            ExprKind::Ident(name) => {
                if let Some(local) = self.lookup_local(name) {
                    let ty = local.ty.clone();
                    if !local.mutable {
                        self.error(
                            module,
                            e.span,
                            format!("cannot assign to immutable variable `{}`; use `var`", name),
                        );
                    }
                    self.set_type(e.id, ty.clone());
                    return ty;
                }
                if let Some(g) = self.lookup_global(module, name) {
                    let ty = g.ty.clone();
                    let mutable = g.mutable;
                    if !mutable {
                        self.error(
                            module,
                            e.span,
                            format!("cannot assign to immutable global `{}`", name),
                        );
                    }
                    self.set_res(
                        e.id,
                        Res::Global {
                            module,
                            name: name.clone(),
                        },
                    );
                    self.set_type(e.id, ty.clone());
                    return ty;
                }
                self.error(module, e.span, format!("unknown variable `{}`", name));
                Type::Error
            }
            ExprKind::Field { base, name } => {
                if let ExprKind::Ident(alias) = &base.kind {
                    if !self.is_local(alias) {
                        if let Some(&target) = self.modules[module].aliases.get(alias) {
                            let key = format!("m{}::{}", target, name);
                            if let Some(g) = self.globals.get(&key).cloned() {
                                if !g.is_pub {
                                    self.error(
                                        module,
                                        e.span,
                                        format!("global `{}.{}` is private", alias, name),
                                    );
                                }
                                if !g.mutable {
                                    self.error(
                                        module,
                                        e.span,
                                        format!(
                                            "cannot assign to immutable global `{}.{}`",
                                            alias, name
                                        ),
                                    );
                                }
                                self.set_res(
                                    e.id,
                                    Res::Global {
                                        module: target,
                                        name: name.clone(),
                                    },
                                );
                                self.set_type(e.id, g.ty.clone());
                                return g.ty;
                            }
                        }
                    }
                }
                let base_ty = self.check_expr(base, None);
                if let Type::Struct(key) = &base_ty {
                    if let Some(field) = self
                        .lookup_struct(key)
                        .and_then(|s| s.field_type(name))
                        .cloned()
                    {
                        if self
                            .lookup_struct(key)
                            .map(|s| s.readonly_fields.iter().any(|f| f == name))
                            .unwrap_or(false)
                        {
                            self.error(module, e.span, format!("field `{}` is readonly", name));
                        }
                        self.set_type(e.id, field.clone());
                        return field;
                    }
                    self.error(
                        module,
                        e.span,
                        format!(
                            "struct `{}` has no field `{}`",
                            base_ty.display_name(),
                            name
                        ),
                    );
                } else if !base_ty.is_error() {
                    self.error(module, e.span, "only struct fields can be assigned");
                }
                Type::Error
            }
            ExprKind::Index { base, index } => {
                let base_ty = self.check_expr(base, None);
                self.check_index(index);
                if let Type::Array(inner) | Type::List(inner) = base_ty {
                    let ty = *inner;
                    self.set_type(e.id, ty.clone());
                    ty
                } else if matches!(base_ty, Type::Bytes | Type::MemView) {
                    let ty = Type::Int(IntTy::I32);
                    self.set_type(e.id, ty.clone());
                    ty
                } else {
                    if !base_ty.is_error() {
                        self.error(module, e.span, "only arrays and lists can be indexed");
                    }
                    Type::Error
                }
            }
            _ => {
                self.error(module, e.span, "expression is not assignable");
                Type::Error
            }
        }
    }

    fn check_index(&mut self, index: &Expr) {
        let ty = self.check_expr(index, None);
        if !ty.is_int() && !ty.is_error() {
            self.error(
                self.current_module,
                index.span,
                format!("array index must be an integer, found `{}`", ty),
            );
        }
    }

    // ------------------------------------------------------------------
    // Expressions
    // ------------------------------------------------------------------

    fn check_expr(&mut self, e: &Expr, expected: Option<&Type>) -> Type {
        self.check_expr_context(e, expected, ExprContext::Value)
    }

    // Uncoerced payloads keep their concrete type, including any existing
    // dynamic value. A function returning void is a value; a call to it isn't.
    fn check_slot_expr(&mut self, e: &Expr, expected: Option<&Type>) -> Type {
        match self.check_expr(e, expected) {
            Type::Void => self.reject_void_value(self.current_module, e.span),
            ty => ty,
        }
    }

    fn check_expr_context(&mut self, e: &Expr, expected: Option<&Type>, context: ExprContext) -> Type {
        let actual = self.check_expr_inner(e, expected, context);
        let local_view_origin = match &e.kind {
            ExprKind::Ident(name) if actual == Type::Any =>
                self.lookup_local(name).and_then(|local| local.async_view_origin),
            _ => None,
        };
        self.async_views.observe(self.current_module, e, &actual, self.async_depth > 0, local_view_origin);
        // Do this before contextual conversion (including erasure to any).
        // A typed wrapper does not shorten the lifetime of its contents.
        if self.async_depth > 0 && !actual.is_error()
            && (self.async_views.carries(&actual)
                || expected.is_some_and(|ty| self.async_views.carries(ty)))
        {
            self.error_code(self.current_module, e.span, "E_VIEW_ASYNC",
                "keep memview and its carriers in synchronous helpers; return a byte copy or scalar");
            self.set_type(e.id, Type::Error);
            return Type::Error;
        }
        if actual.contains_payload_enum()
            && (self.in_global_init || !self.payload_function || !matches!(actual, Type::PayloadEnum(_)))
        {
            self.set_type(e.id, Type::Error);
            return self.reject_payload_context(e.span,
                "named payload enums require a direct local value in an ordinary synchronous free function");
        }
        if let ExprKind::Call { args, .. } = &e.kind {
            if self.has_payload_arguments(args) && !self.is_payload_direct_call(e.id) {
                self.set_type(e.id, Type::Error);
                return self.reject_payload_context(e.span,
                    "named payload arguments require a checked direct Wang source call");
            }
        }
        if generic_class::carries_instance_type(&actual)
            && (!matches!(actual, Type::Struct(_)) || self.in_global_init || self.async_depth > 0)
        {
            self.set_type(e.id, Type::Error);
            return self.reject_generic_class_use(e.span,
                "inferred generic classes cannot escape into aggregates, globals or async code");
        }
        if matches!(&actual, Type::FixedFieldArray(_)) && context != ExprContext::FixedFieldReceiver {
            self.error_code(self.current_module, e.span, "E_FIXED_ARRAY_CONTEXT",
                "inline array fields must be read through a checked index");
            self.set_type(e.id, Type::Error);
            return Type::Error;
        }
        if let Some(family) = actual.inline_sum() {
            let context = if self.in_global_init { Some("global initializers") }
                else if self.async_depth > 0 { Some("async functions") }
                else if actual.direct_inline_sum().is_none() && self.allow_result_fn_ref == 0 { Some("inferred containers or function values") }
                else if !self.generic_params.is_empty()
                    && (family.owns_rc() || matches!(family.carrier(), crate::types::SumCarrier::SplitU64))
                {
                    // Legacy erased type parameters can be coerced to a scalar
                    // in a generic body. Keep the wider private carrier out
                    // of that boundary until its scalar provenance is proven.
                    Some("unresolved generic function bodies")
                }
                else { None };
            if let Some(context) = context {
                self.set_type(e.id, Type::Error);
                return self.reject_sum(self.current_module, e.span, family, context);
            }
        }
        if let Some(op) = crate::ir::Compute::lower(e, &actual, &self.types, &self.resolutions) {
            self.set_res(e.id, Res::Compute { op });
        }
        if self.async_depth > 0 && matches!(&actual, Type::Struct(key)
            if self.structs.get(key).is_some_and(|d| d.is_value
                && d.fields.iter().any(|(_, ty, _)| self.is_record(ty))))
        {
            self.error_code(self.current_module, e.span, "E_VALUE_LAYOUT",
                "nested value structs are not supported in async bodies");
            self.set_type(e.id, Type::Error);
            return Type::Error;
        }
        if self.async_depth > 0 && matches!(&actual, Type::Struct(key)
            if self.structs.get(key).is_some_and(|d| d.is_value
                && d.fields.iter().any(|(_, ty, _)| matches!(ty, Type::FixedFieldArray(_)))))
        {
            self.error_code(self.current_module, e.span, "E_FIXED_ARRAY_CONTEXT",
                "inline array records are not supported in async bodies");
            self.set_type(e.id, Type::Error);
            return Type::Error;
        }
        if self.async_depth > 0 && matches!(&actual, Type::Struct(key)
            if self.structs.get(key).is_some_and(|d| d.is_value
                && d.fields.iter().any(|(_, ty, _)| matches!(ty, Type::UInt(_)))))
        {
            self.error_code(self.current_module, e.span, "E_VALUE_LAYOUT",
                "unsigned value records are not supported in async bodies");
            self.set_type(e.id, Type::Error);
            return Type::Error;
        }
        if self.wraps_record(&actual) {
            self.error(self.current_module, e.span, format!("cannot store a value struct in `{actual}`"));
            self.set_type(e.id, Type::Error);
            return Type::Error;
        }
        if actual == Type::Float32x4 && self.async_depth > 0 {
            self.error(self.current_module, e.span, "`float32x4` is not supported in async bodies");
            self.set_type(e.id, Type::Error);
            return Type::Error;
        }
        // Inference can create arrays, references or function values without
        // passing through resolve_type. Only direct 128-bit slots are supported.
        if !actual.is_simd128() && actual.contains_simd128() {
            self.error(self.current_module, e.span, format!("cannot store SIMD vectors (`int32x4` or `float32x4`) in `{actual}`"));
            self.set_type(e.id, Type::Error);
            return Type::Error;
        }
        if context == ExprContext::SimdFullWindowOffset
            && matches!(actual, Type::Any | Type::TypeParam | Type::GenericSlot { .. })
        {
            self.error_code(self.current_module, e.span, "E_SIMD_OFFSET", format!(
                "SIMD byte window requires a concrete int32 offset, found `{actual}`"
            ));
            self.set_type(e.id, Type::Error);
            return Type::Error;
        }
        // The hint still types literals. Delay same-family integer widening
        // until numeric_result selects the width from both operands, but
        // leave all narrowing and cross-family checks to coerce.
        let expected = expected.filter(|ty| {
            if context == ExprContext::IntegerOperandHint {
                return match (&actual, *ty) {
                    (Type::Int(from), Type::Int(to)) => from.bits() >= to.bits(),
                    (Type::UInt(from), Type::UInt(to)) => from.bits() >= to.bits(),
                    _ => true,
                };
            }
            !(context == ExprContext::Float64OperandHint
                && actual == Type::Float(FloatTy::F32)
                && **ty == Type::Float(FloatTy::F64))
        });
        if let Some(exp) = expected {
            self.coerce(e, actual, exp)
        } else {
            self.set_type(e.id, actual.clone());
            actual
        }
    }

    fn check_expr_inner(&mut self, e: &Expr, expected: Option<&Type>, context: ExprContext) -> Type {
        let module = self.current_module;
        match &e.kind {
            ExprKind::Int(v) => Type::LitInt(*v),
            ExprKind::WideInt(_) if matches!(expected, Some(Type::UInt(UIntTy::U64))) => {
                Type::UInt(UIntTy::U64)
            }
            ExprKind::WideInt(_) => {
                self.error_code(
                    module, e.span, "E_INT_LITERAL_RANGE",
                    "integer literal is too large without a uint64 context",
                );
                Type::Error
            }
            ExprKind::Float(literal) => Type::LitFloat(literal.binary64().to_bits()),
            ExprKind::Bool(_) => Type::Bool,
            ExprKind::Str(segs) => {
                for seg in segs {
                    if let StrSeg::Expr(inner) = seg {
                        let ty = self.check_expr(inner, None);
                        if ty == Type::Float32x4 {
                            self.error(module, inner.span, "extract `float32x4` lanes before interpolation");
                        }
                        if self.is_record(&ty) {
                            self.error(module, inner.span, "cannot interpolate a value struct; use its fields");
                        }
                        if ty.contains_payload_enum() {
                            self.reject_payload_context(inner.span, "named payload enums cannot be interpolated");
                        }
                        if let Some(family) = ty.inline_sum() {
                            self.reject_sum(module, inner.span, family, "string interpolation");
                        }
                        if ty == Type::Void {
                            self.error(
                                module,
                                inner.span,
                                "cannot interpolate a `void` expression",
                            );
                        }
                    }
                }
                Type::Str
            }
            ExprKind::BytesLit(_) => Type::Bytes,
            ExprKind::Ident(name) => {
                if let Some(local) = self.lookup_local(name) {
                    if local.packed.is_some() {
                        return self.reject_packed_use(e);
                    }
                    if matches!(&local.ty, Type::TaskResult(_)) {
                        self.error_code(module, e.span, "E_TYPED_TASK_CONTEXT",
                            "typed task handles may be used only by their checked direct await binding");
                        return Type::Error;
                    }
                    let ty = local.ty.clone();
                    let fn_ref = local.fn_ref.clone();
                    if let Some(origin) = local.class_constructor {
                        self.class_equality_origins.insert(e.id, origin);
                    }
                    if let Some((target_module, target_name)) = fn_ref {
                        self.set_res(
                            e.id,
                            Res::FnRef {
                                module: target_module,
                                name: target_name,
                            },
                        );
                    }
                    return ty;
                }
                if let Some(ty) = self.lookup_global(module, name).map(|g| g.ty.clone()) {
                    self.set_res(
                        e.id,
                        Res::Global {
                            module,
                            name: name.clone(),
                        },
                    );
                    return self.check_global_read_type(ty, e.span, name);
                }
                let fn_key = format!("m{}::{}", module, name);
                if let Some(f) = self.functions.get(&fn_key).cloned() {
                    if self.reject_stock_record_call(&f, e.span) { return Type::Error; }
                    if !f.take_params.is_empty() {
                        self.error_code(module, e.span, "E_TAKE_TARGET",
                            "a function with take parameters must be invoked by a direct call");
                        return Type::Error;
                    }
                    if !f.mutable_params.is_empty() {
                        self.error_code(module, e.span, "E_VAR_TARGET",
                            "a function with var parameters must be invoked by a direct call");
                        return Type::Error;
                    }
                    if f.is_specialization_template() {
                        self.error_code(module, e.span, "E_GENERIC_TARGET",
                            "specialized generic functions require a direct checked call");
                        return Type::Error;
                    }
                    if f.has_payload_signature() {
                        return self.reject_payload_context(e.span,
                            "named payload enum functions cannot be used as callable values");
                    }
                    if context != ExprContext::ResumableTarget {
                        if let Some(AsyncResult::Value(result)) = AsyncResult::of(&f) {
                            self.error_code(module, e.span, "E_ASYNC_RESULT_ERASURE",
                                format!("async function `{name}` returning `{result}` requires a direct call, not a function value"));
                            return Type::Error;
                        }
                    }
                    self.set_res(
                        e.id,
                        Res::FnRef {
                            module,
                            name: name.clone(),
                        },
                    );
                    return Type::Fn(
                        f.params.iter().map(|(_, ty)| ty.clone()).collect(),
                        Box::new(f.ret),
                    );
                }
                if self.modules[module].aliases.contains_key(name) {
                    self.error(
                        module,
                        e.span,
                        format!(
                            "module `{}` cannot be used as a value; call one of its functions or use `{}.Type`",
                            name, name
                        ),
                    );
                } else {
                    self.error(module, e.span, format!("unknown variable `{}`", name));
                }
                Type::Error
            }
            ExprKind::Match { subject, arms } => self.check_match(subject, arms, expected, e.span),
            ExprKind::Await(inner) => {
                if self.async_depth == 0 {
                    self.error(
                        module,
                        e.span,
                        "`await` is only allowed inside an `async fn`",
                    );
                }
                let ty = self.check_expr(inner, expected);
                if ty == Type::Void {
                    self.error(module, inner.span, "cannot await a `void` expression");
                }
                ty
            }
            ExprKind::Unary { op, expr } => {
                // A bare sign chain is a literal, not a sequence of
                // operations already committed to the destination width.
                // Calculate the final signed magnitude before typing the
                // outer node; e.g. -(-128) is positive and not an int8.
                if *op == UnOp::Neg && matches!(expected, None | Some(Type::Int(_))) {
                    if let Some((value, negate)) = Self::bare_signed_integer(e) {
                        let literal = if negate { value.checked_neg() } else { Some(value) };
                        let Some(literal) = literal else {
                            self.error_code(module, e.span, "E_INT_LITERAL_RANGE",
                                "positive signed integer literal is too large for int64");
                            return Type::Error;
                        };
                        // Preserve exact source nodes and intermediate bits.
                        // Only the outer expression is later contextualized;
                        // its pure integral chain has an i64 carrier until then.
                        let carrier = Type::Int(IntTy::I64);
                        let mut current = expr.as_ref();
                        loop {
                            self.set_type(current.id, carrier.clone());
                            let ExprKind::Unary { op: UnOp::Neg, expr } = &current.kind else { break };
                            let op = crate::ir::Compute::lower(current, &carrier, &self.types, &self.resolutions)
                                .expect("bare negation has a checked operation");
                            self.set_res(current.id, Res::Compute { op });
                            current = expr;
                        }
                        return Type::LitInt(literal);
                    }
                }
                let mut operand_context = ExprContext::Value;
                if *op == UnOp::Neg {
                    if matches!(context, ExprContext::Float64OperandHint | ExprContext::UnsignedLiteralTail) {
                        operand_context = context;
                    } else if let Some(Type::UInt(width)) = expected {
                        // Apply contextual unsigned range to the whole bare
                        // signed magnitude, not the first unsigned operand.
                        // Never look through a cast or a general expression.
                        let mut leaf = expr.as_ref();
                        let mut negative = true;
                        while let ExprKind::Unary { op: UnOp::Neg, expr } = &leaf.kind {
                            negative = !negative;
                            leaf = expr;
                        }
                        let signed = match &leaf.kind {
                            ExprKind::Int(value) => Some((negative ^ (*value < 0), value.unsigned_abs())),
                            ExprKind::WideInt(value) => Some((negative, *value)),
                            _ => None,
                        };
                        if let Some((negative, magnitude)) = signed {
                            if negative && magnitude != 0 {
                                self.error_code(module, e.span, "E_INT_LITERAL_RANGE",
                                    format!("integer literal `-{magnitude}` does not fit in `{}`", width.name()));
                                return Type::Error;
                            }
                            // Even sign chains are checked as a unit. Their
                            // internal negative parts may still use typed
                            // modulo operations to represent the final value.
                            operand_context = ExprContext::UnsignedLiteralTail;
                        }
                    }
                }
                let ty = self.check_expr_context(expr, expected, operand_context);
                match op {
                    UnOp::Neg => {
                        if !ty.is_numeric() {
                            if !ty.is_error() {
                                self.error(
                                    module,
                                    e.span,
                                    format!("unary `-` requires a number, found `{}`", ty),
                                );
                            }
                            Type::Error
                        } else {
                            ty
                        }
                    }
                    UnOp::Not => {
                        if ty != Type::Bool && !ty.is_error() {
                            self.error(
                                module,
                                e.span,
                                format!("unary `!` requires `bool`, found `{}`", ty),
                            );
                            Type::Error
                        } else {
                            Type::Bool
                        }
                    }
                }
            }
            ExprKind::Binary { op, left, right } => {
                self.check_binary(e, *op, left, right, expected)
            }
            ExprKind::Range { start, end } => {
                self.check_expr(start, None);
                self.check_expr(end, None);
                self.error(
                    module,
                    e.span,
                    "ranges are only allowed in `for` loops, e.g. `for i in 0..10`",
                );
                Type::Error
            }
            ExprKind::Call { callee, args } => {
                let result = self.check_call(e, callee, args, expected);
                let direct_wang = matches!(self.resolutions.get(e.id as usize),
                    Some(Res::Fn { is_extern: false, .. }));
                let result_combinator = matches!(self.resolutions.get(e.id as usize),
                        Some(Res::Builtin { name }) if matches!(name.as_str(),
                            "Result.IsOk" | "Result.IsErr" | "Result.UnwrapOr" | "Result.ErrorOr"
                            | "Option.IsSome" | "Option.IsNone" | "Option.UnwrapOr"))
                    || matches!(self.resolutions.get(e.id as usize), Some(Res::ResultCombinator { .. } | Res::OptionCombinator { .. }));
                if !direct_wang && !result_combinator {
                    if let Some(family) = self.sum_argument(args) {
                        return self.reject_sum(module, e.span, family, "erased, indirect, builtin or method arguments");
                    }
                }
                result
            },
            ExprKind::Field { base, name } => {
                if let Some(ty) = self.resolve_enum_variant(e, base, name) {
                    return ty;
                }
                if let ExprKind::Ident(namespace) = &base.kind {
                    if self.reject_removed_result_err(namespace, name, e.span) {
                        return Type::Error;
                    }
                }
                if let ExprKind::Ident(alias) = &base.kind {
                    if !self.is_local(alias) {
                        if let Some(&target) = self.modules[module].aliases.get(alias) {
                            let key = format!("m{}::{}", target, name);
                            if let Some(g) = self.globals.get(&key).cloned() {
                                if !g.is_pub {
                                    self.error(
                                        module,
                                        e.span,
                                        format!("global `{}.{}` is private", alias, name),
                                    );
                                }
                                self.set_res(
                                    e.id,
                                    Res::Global {
                                        module: target,
                                        name: name.clone(),
                                    },
                                );
                                return self.check_global_read_type(g.ty, e.span, &format!("{alias}.{name}"));
                            }
                            self.error(
                                module,
                                e.span,
                                format!("module `{}` has no global `{}`", alias, name),
                            );
                            return Type::Error;
                        }
                    }
                }
                let base_ty = self.check_expr(base, None);
                if let Type::Struct(key) = &base_ty {
                    if let Some(field) = self
                        .lookup_struct(key)
                        .and_then(|s| s.field_type(name))
                        .cloned()
                    {
                        return field;
                    }
                    self.error(
                        module,
                        e.span,
                        format!(
                            "struct `{}` has no field `{}`",
                            base_ty.display_name(),
                            name
                        ),
                    );
                } else if !base_ty.is_error() {
                    self.error(
                        module,
                        e.span,
                        format!("type `{}` has no field `{}`", base_ty, name),
                    );
                }
                Type::Error
            }
            ExprKind::EnumVariant { enum_key, variant, value } => {
                if self.enums.get(enum_key).filter(|def| !def.is_payload()).and_then(|def| def.variant(variant))
                    .is_some_and(|v| v.value == *value)
                {
                    Type::Enum(enum_key.clone())
                } else {
                    self.error(module, e.span, "invalid enum constant");
                    Type::Error
                }
            }
            ExprKind::Index { base, index } => {
                if let Some(row) = self.check_packed_index(e, base, index) {
                    return row;
                }
                let context = if matches!(base.kind, ExprKind::Field { .. }) {
                    ExprContext::FixedFieldReceiver
                } else {
                    ExprContext::Value
                };
                let base_ty = self.check_expr_context(base, None, context);
                if let Type::FixedFieldArray(shape) = base_ty {
                    return self.check_fixed_field_index(e, index, shape);
                }
                self.check_index(index);
                if let Type::Array(inner) | Type::List(inner) | Type::ReadOnlyList(inner) = base_ty
                {
                    *inner
                } else if matches!(base_ty, Type::Bytes | Type::MemView) {
                    Type::Int(IntTy::I32)
                } else {
                    if !base_ty.is_error() {
                        self.error(
                            module,
                            e.span,
                            format!("cannot index a value of type `{}`", base_ty),
                        );
                    }
                    Type::Error
                }
            }
            ExprKind::Array(items) => {
                let is_list = matches!(expected, Some(Type::List(_)));
                let elem_ty = if let Some(Type::Array(inner) | Type::List(inner)) = expected {
                    for item in items {
                        self.check_expr(item, Some(inner));
                    }
                    (**inner).clone()
                } else {
                    self.infer_array_element(items)
                };
                if items.is_empty() && elem_ty.is_error() {
                    self.error(
                        module,
                        e.span,
                        "cannot infer the type of an empty array; add a type annotation",
                    );
                    Type::Error
                } else if elem_ty.is_error() {
                    Type::Error
                } else if is_list {
                    Type::List(Box::new(elem_ty))
                } else {
                    Type::Array(Box::new(elem_ty))
                }
            }
            ExprKind::StructLit {
                module: qualifier,
                name,
                type_args,
                fields,
            } => {
                let key = if let Some(q) = qualifier {
                    if let Some(&target) = self.modules[module].aliases.get(q) {
                        let key = format!("m{}::{}", target, name);
                        match self.structs.get(&key) {
                            Some(s) if s.is_pub => key,
                            Some(_) => {
                                self.error(
                                    module,
                                    e.span,
                                    format!("struct `{}.{}` is private", q, name),
                                );
                                return Type::Error;
                            }
                            None => {
                                self.error(
                                    module,
                                    e.span,
                                    format!("module `{}` has no struct `{}`", q, name),
                                );
                                return Type::Error;
                            }
                        }
                    } else {
                        self.error(module, e.span, format!("unknown module alias `{}`", q));
                        return Type::Error;
                    }
                } else {
                    let key = format!("m{}::{}", module, name);
                    if self.structs.contains_key(&key) {
                        key
                    } else {
                        self.error(module, e.span, format!("unknown struct `{}`", name));
                        return Type::Error;
                    }
                };
                if !self.structs[&key].type_params.is_empty() {
                    return self.check_generic_class_constructor(&key, e, type_args, fields);
                }
                if !type_args.is_empty() {
                    return self.reject_generic_class_use(e.span,
                        "explicit constructor type arguments require a supported readonly generic class");
                }
                let def = self.structs.get(&key).cloned().unwrap();
                let mut seen = Vec::new();
                for (fname, value) in fields {
                    if seen.contains(fname) {
                        self.error(
                            module,
                            value.span,
                            format!("field `{}` is initialized more than once", fname),
                        );
                        continue;
                    }
                    seen.push(fname.clone());
                    match def.fields.iter().find(|(n, _, _)| n == fname) {
                        Some((_, ty, _)) => {
                            if let Type::FixedFieldArray(shape) = ty {
                                self.initialize_fixed_field(value, shape.clone());
                            } else if let (true, Type::UInt(width)) = (def.is_value, ty) {
                                self.initialize_unsigned_field(value, *width);
                            } else {
                                let ty = ty.clone();
                                self.check_expr(value, Some(&ty));
                            }
                        }
                        None => {
                            self.error(
                                module,
                                value.span,
                                format!("struct `{}` has no field `{}`", name, fname),
                            );
                        }
                    }
                }
                for (fname, _, _) in &def.fields {
                    if !seen.contains(fname) {
                        self.error(
                            module,
                            e.span,
                            format!("missing field `{}` in `{}` literal", fname, name),
                        );
                    }
                }
                self.set_res(e.id, Res::StructCtor { key: key.clone() });
                if self.async_depth == 0 {
                    self.async_views.observe_constructor(e, &def, &self.types, &self.resolutions);
                }
                Type::Struct(key)
            }
            ExprKind::Cast { expr, ty } => {
                let target = self.resolve_type(ty, module);
                let literal_context = (matches!(expr.kind, ExprKind::WideInt(_))
                    && target == Type::UInt(UIntTy::U64))
                    .then_some(&target);
                let source = if matches!(target, Type::Any | Type::TypeParam) {
                    self.check_slot_expr(expr, literal_context)
                } else {
                    self.check_expr(expr, literal_context)
                };
                if generic_class::carries_instance_type(&source) || generic_class::carries_instance_type(&target) {
                    return self.reject_generic_class_use(e.span, "inferred generic class casts are not supported");
                }
                if source.restores_erased_channel(&target) {
                    return self.reject_channel_erasure(expr.span, &source, &target);
                }
                if source.restores_erased_checked_identity(&target)
                    // check_expr_context reports the dedicated async-view
                    // boundary on the whole cast before any conversion.
                    && !(self.async_depth > 0 && self.async_views.carries(&target))
                {
                    return self.reject_checked_identity_erasure(expr.span, &source, &target);
                }
                if self.is_record(&source) || self.is_record(&target) {
                    self.error(module, e.span, "value struct casts are not supported");
                    return Type::Error;
                }
                if !source.is_error() && !target.is_error() && !castable(&source, &target) {
                    self.error(
                        module,
                        e.span,
                        format!("cannot cast `{}` to `{}`", source, target),
                    );
                }
                target
            }
        }
    }

    fn infer_array_element(&mut self, items: &[Expr]) -> Type {
        let mut concrete = None;
        let mut literal_default = Type::Error;
        for item in items {
            // Keep the raw signed value until it is range-checked. In
            // particular, applying an unsigned context to -1 first would
            // lower a wrapping negation instead of checking the literal.
            let numeric_literal = match &item.kind {
                ExprKind::Int(_) | ExprKind::Float(_) => true,
                ExprKind::Unary {
                    op: UnOp::Neg,
                    expr,
                } => matches!(&expr.kind, ExprKind::Int(_) | ExprKind::Float(_)),
                _ => false,
            };
            let expected = if numeric_literal {
                None
            } else {
                concrete.as_ref()
            };
            let ty = self.check_slot_expr(item, expected);
            if ty.is_literal() {
                let fallback = settle_literal(ty);
                if literal_default.is_error()
                    || matches!(&fallback, Type::Float(_))
                    || (matches!(&fallback, Type::Int(IntTy::I64))
                        && !matches!(&literal_default, Type::Float(_)))
                {
                    literal_default = fallback;
                }
            } else if concrete.is_none() && !ty.is_error() {
                concrete = Some(ty);
            }
        }
        let element = concrete.unwrap_or(literal_default);
        if !element.is_error() {
            for item in items {
                if let Some(literal) = self
                    .types
                    .get(item.id as usize)
                    .filter(|ty| ty.is_literal())
                    .cloned()
                {
                    // Check the provisional value against the final storage
                    // type, then lower with that context as if it were
                    // annotated originally. This also types unary operands.
                    if !self.coerce(item, literal, &element).is_error() {
                        self.check_expr(item, Some(&element));
                    }
                }
            }
        }
        element
    }

    fn reject_channel_erasure(&mut self, span: Span, source: &Type, target: &Type) -> Type {
        self.error_code(
            self.current_module,
            span,
            "E_CHANNEL_ERASURE",
            format!("cannot restore a typed channel from `{source}` as `{target}`; keep its original typed handle"),
        );
        Type::Error
    }

    fn reject_checked_identity_erasure(&mut self, span: Span, source: &Type, target: &Type) -> Type {
        self.error_code(
            self.current_module,
            span,
            "E_ERASED_TYPE_IDENTITY",
            format!("cannot recover checked identity from erased {source} as {target}; keep the original concrete type"),
        );
        Type::Error
    }

    fn coerce(&mut self, e: &Expr, actual: Type, expected: &Type) -> Type {
        let module = self.current_module;
        if actual.is_error() || expected.is_error() {
            self.set_type(e.id, expected.clone());
            return expected.clone();
        }
        if actual != *expected && (generic_class::carries_instance_type(&actual)
            || generic_class::carries_instance_type(expected))
        {
            self.set_type(e.id, Type::Error);
            return self.reject_generic_class_use(e.span,
                "an inferred generic class cannot change its concrete instance or cross a dynamic boundary");
        }
        if actual != *expected
            && matches!((&actual, expected), (Type::PayloadEnum(_), Type::PayloadEnum(_)))
        {
            self.set_type(e.id, Type::Error);
            return self.reject_payload_context(e.span,
                "type mismatch: named payload enum declarations are different, even if their names and cases agree");
        }
        if actual == Type::Void && matches!(expected, Type::Any | Type::TypeParam) {
            self.set_type(e.id, Type::Error);
            return self.reject_void_value(module, e.span);
        }
        if actual.restores_erased_channel(expected) {
            self.set_type(e.id, Type::Error);
            return self.reject_channel_erasure(e.span, &actual, expected);
        }
        if actual.restores_erased_checked_identity(expected) {
            self.set_type(e.id, Type::Error);
            return self.reject_checked_identity_erasure(e.span, &actual, expected);
        }
        if actual != *expected {
            // Contextual matching, arrays and nested call arguments may
            // coerce before the send sees their result. Do not discard an
            // unresolved source type anywhere in that payload computation.
            if self.checking_channel_payload
                && !matches!(expected, Type::Any)
                && type_has_erased_param(&actual)
                && !type_has_erased_param(expected)
            {
                self.error_code(
                    module,
                    e.span,
                    "E_CHANNEL_PAYLOAD_TYPE",
                    format!("cannot prove channel send payload is `{expected}` from an unresolved generic type; use a concrete payload type"),
                );
                self.set_type(e.id, Type::Error);
                return Type::Error;
            }
            if let Some(family) = actual.inline_sum().or_else(|| expected.inline_sum()) {
                self.set_type(e.id, Type::Error);
                return self.reject_sum(module, e.span, family, "implicit conversion or type erasure");
            }
        }
        match (&actual, expected) {
            (Type::LitInt(v), Type::Int(t)) => {
                if *v < t.min() || *v > t.max() {
                    self.error(
                        module,
                        e.span,
                        format!("integer literal `{}` does not fit in `{}`", v, t.name()),
                    );
                    self.set_type(e.id, expected.clone());
                    return Type::Error;
                }
            }
            (Type::LitInt(v), Type::UInt(t)) => {
                if *v < 0 || *v as u64 > t.max() {
                    let message = format!("integer literal `{}` does not fit in `{}`", v, t.name());
                    if *v < 0 {
                        // The parser stores exactly i64::MIN as a negative leaf.
                        self.error_code(module, e.span, "E_INT_LITERAL_RANGE", message);
                    } else {
                        self.error(module, e.span, message);
                    }
                    self.set_type(e.id, expected.clone());
                    return Type::Error;
                }
            }
            (Type::LitInt(_), Type::Float(t)) => {
                let _ = t;
            }
            (Type::LitFloat(_), Type::Float(_)) => {}
            (Type::List(inner), Type::List(_)) if inner.is_error() => {}
            (Type::Set(inner), Type::Set(_)) if inner.is_error() => {}
            (Type::Queue(inner), Type::Queue(_)) if inner.is_error() => {}
            (Type::Channel(inner), Type::Channel(_)) if inner.is_error() => {}
            (Type::Rc(inner), Type::Rc(_)) | (Type::Arc(inner), Type::Arc(_))
            | (Type::Weak(inner), Type::Weak(_)) | (Type::RcOption(inner), Type::RcOption(_))
                if inner.is_error() => {}
            (Type::Map(k, v), Type::Map(_, _)) if k.is_error() || v.is_error() => {}
            (a, b) if a == b => {}
            (a, b) if self.assignable_to(a, b) => {}
            _ => {
                self.error(
                    module,
                    e.span,
                    format!("type mismatch: expected `{}`, found `{}`", expected, actual),
                );
                self.set_type(e.id, expected.clone());
                return Type::Error;
            }
        }
        self.set_type(e.id, expected.clone());
        expected.clone()
    }

    fn bare_signed_integer(mut expr: &Expr) -> Option<(i64, bool)> {
        let mut negate = false;
        while let ExprKind::Unary { op: UnOp::Neg, expr: inner } = &expr.kind {
            negate = !negate;
            expr = inner;
        }
        match expr.kind {
            ExprKind::Int(value) => Some((value, negate)),
            _ => None,
        }
    }

    fn check_numeric_operands(
        &mut self, left: &Expr, right: &Expr, expected: Option<&Type>,
    ) -> (Type, Type) {
        self.check_numeric_operands_context(left, right, expected, ExprContext::Value)
    }

    fn check_numeric_operands_context(
        &mut self,
        left: &Expr,
        right: &Expr,
        expected: Option<&Type>,
        mode: ExprContext,
    ) -> (Type, Type) {
        let positive_signed_overflow = |expr| expected.is_none()
            && matches!(Self::bare_signed_integer(expr), Some((i64::MIN, true)));
        // The leaf spelling alone cannot pick a signed integer carrier.
        // A concrete floating peer can still contextualize the exact pure
        // sign chain. A literal, integer, or erased peer cannot grant it.
        let left_overflow = positive_signed_overflow(left);
        let right_overflow = positive_signed_overflow(right);
        if left_overflow && !right_overflow {
            let rt = self.check_expr_context(right, expected, mode);
            let context = matches!(rt, Type::Float(_)).then_some(&rt).or(expected);
            return (self.check_expr_context(left, context, mode), rt);
        }
        let wide = |expr: &Expr| matches!(expr.kind, ExprKind::WideInt(_));
        // Only a pure, otherwise untyped leaf can defer its check. This
        // does not change executable operand order or the defaults of
        // ordinary literals.
        if wide(left) && !wide(right) {
            let rt = self.check_expr_context(right, expected, mode);
            let context = if rt == Type::UInt(UIntTy::U64) { Some(&rt) } else { expected };
            return (self.check_expr_context(left, context, mode), rt);
        }
        let lt = self.check_expr_context(left, expected, mode);
        let context = if (wide(right) && lt == Type::UInt(UIntTy::U64))
            || (right_overflow && matches!(lt, Type::Float(_)))
        {
            Some(&lt)
        } else {
            expected
        };
        let rt = self.check_expr_context(right, context, mode);
        (lt, rt)
    }

    fn check_binary(
        &mut self,
        e: &Expr,
        op: BinOp,
        left: &Expr,
        right: &Expr,
        expected: Option<&Type>,
    ) -> Type {
        match op {
            BinOp::And | BinOp::Or => {
                self.check_expr(left, Some(&Type::Bool));
                self.check_expr(right, Some(&Type::Bool));
                return Type::Bool;
            }
            BinOp::Eq | BinOp::Ne => {
                let (lt, rt) = self.check_numeric_operands(left, right, None);
                self.check_equality(e.span, &lt, &rt, left, right);
                return Type::Bool;
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let (lt, rt) = self.check_numeric_operands(left, right, None);
                if lt == Type::Str && rt == Type::Str {
                    return Type::Bool;
                }
                if lt == Type::Json || rt == Type::Json {
                    self.error(
                        self.current_module,
                        e.span,
                        "json values must be compared with `==` or `json.as_*`",
                    );
                    return Type::Bool;
                }
                if let Err(()) = self.numeric_result(left, lt, right, rt, e.span) {
                    return Type::Bool;
                }
                return Type::Bool;
            }
            _ => {}
        }
        if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod)
            && self.scalar_specialization.checking_symbolic_integer_arithmetic()
        {
            // Only the closed, non-executable template passed declaration proof.
            // Its concrete instances always use the ordinary checked operator below.
            let slot = self.check_expr(left, None);
            self.check_expr(right, Some(&slot));
            return slot;
        }
        // Arithmetic. Propagate the expected type to help literals.
        let operand_expected = expected.filter(|t| t.is_numeric() || **t == Type::Str);
        let mode = if operand_expected == Some(&Type::Float(FloatTy::F64))
            && crate::ir::Float32Arithmetic::for_operator(op).is_some()
        {
            ExprContext::Float64OperandHint
        } else if matches!(operand_expected, Some(Type::Int(_) | Type::UInt(_)))
            && matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod)
        {
            ExprContext::IntegerOperandHint
        } else {
            ExprContext::Value
        };
        let (lt, rt) = self.check_numeric_operands_context(left, right, operand_expected, mode);
        if op == BinOp::Add && (lt == Type::Str || rt == Type::Str) {
            if lt == Type::Str && rt == Type::Str {
                return Type::Str;
            }
            self.error(
                self.current_module,
                e.span,
                "`+` between strings requires both operands to be strings",
            );
            return Type::Error;
        }
        match self.numeric_result(left, lt, right, rt, e.span) {
            Ok(t) => t,
            Err(()) => Type::Error,
        }
    }

    fn check_compound_rhs(&mut self, left: &Type, op: BinOp, rhs: &Expr, span: Span) {
        // As for binary operands, only an otherwise untypable high word needs
        // context up front. In particular, keep -1 signed until the range check.
        let wide = matches!(rhs.kind, ExprKind::WideInt(_)) && *left == Type::UInt(UIntTy::U64);
        let before = self.diagnostics.len();
        let right = self.check_expr(rhs, wide.then_some(left));
        if op == BinOp::Add && *left == Type::Str {
            if right != Type::Str {
                self.error(
                    self.current_module,
                    span,
                    format!("cannot add `{}` to a string; use interpolation", right),
                );
            }
            return;
        }
        if !left.is_numeric() || !right.is_numeric() {
            if !left.is_error() && !right.is_error() {
                self.error(
                    self.current_module,
                    span,
                    format!(
                        "operator requires numbers, found `{}` and `{}`",
                        left, right
                    ),
                );
            }
            return;
        }
        if right.is_literal() {
            // As in array inference, also contextualize an inner literal after
            // checking its signed value (e.g. multiply a float by -0).
            if self.diagnostics.len() == before
                && !self.coerce(rhs, right, left).is_error()
                && !matches!(rhs.kind, ExprKind::Int(_) | ExprKind::Float(_))
            {
                self.check_expr(rhs, Some(left));
            }
        } else {
            // Do not retag the place or narrow a wider RHS before division.
            let _ = self.check_numeric_families(left, &right, rhs.span);
        }
    }

    fn check_numeric_families(&mut self, left: &Type, right: &Type, span: Span) -> Result<(), ()> {
        use Type::*;
        let message = match (left, right) {
            (Int(_) | UInt(_), Float(_)) | (Float(_), Int(_) | UInt(_)) => {
                "cannot mix integer and float operands; add an explicit `as float64`"
            }
            (Int(_), UInt(_)) | (UInt(_), Int(_)) => {
                "cannot mix signed and unsigned operands; add an explicit cast"
            }
            _ => return Ok(()),
        };
        self.error(self.current_module, span, message);
        Err(())
    }

    fn check_equality(&mut self, span: Span, lt: &Type, rt: &Type, left: &Expr, right: &Expr) {
        if lt.contains_payload_enum() || rt.contains_payload_enum() {
            self.reject_payload_context(span, "match named payload enum cases instead of comparing complete values");
            return;
        }
        if [lt, rt].into_iter().any(|ty| ty.owns_rc_handle()) {
            self.reject_sum(self.current_module, span, InlineSum::RcOptionI64, "equality; match the optional reference instead");
            return;
        }
        if lt == &Type::Float32x4 || rt == &Type::Float32x4 {
            self.error(self.current_module, span, "compare `float32x4` lanes individually");
            return;
        }
        if self.is_record(lt) || self.is_record(rt) {
            self.error(self.current_module, span, "compare value struct fields individually");
            return;
        }
        if lt.is_error() || rt.is_error() {
            return;
        }
        if lt.is_numeric() && rt.is_numeric() {
            let _ = self.numeric_result(left, lt.clone(), right, rt.clone(), span);
            return;
        }
        if lt == rt {
            match lt {
                Type::Void | Type::Error => {
                    self.error(self.current_module, span, "cannot compare void values");
                }
                _ => {}
            }
            return;
        }
        self.error(
            self.current_module,
            span,
            format!("cannot compare `{}` with `{}`", lt, rt),
        );
    }

    // Only the *other* operand established a floating context. An untyped
    // signed integer literal still has a temporary integral leaf. Resolve its
    // pure sign chain just as for an explicit float context, so negating zero
    // observes the floating sign. Never revisit a call, cast or typed value.
    fn resolve_float_integer_literal(&mut self, operand: &Expr, target: &Type) -> Type {
        let mut leaf = operand;
        while let ExprKind::Unary { op: UnOp::Neg, expr } = &leaf.kind {
            leaf = expr;
        }
        if leaf.id != operand.id && matches!(leaf.kind, ExprKind::Int(_)) {
            return self.check_expr(operand, Some(target));
        }
        self.set_type(operand.id, target.clone());
        target.clone()
    }

    fn numeric_result(
        &mut self,
        left: &Expr,
        lt: Type,
        right: &Expr,
        rt: Type,
        span: Span,
    ) -> Result<Type, ()> {
        use Type::*;
        let module = self.current_module;
        self.check_numeric_families(&lt, &rt, span)?;
        let result = match (&lt, &rt) {
            (LitInt(a), LitInt(b)) => {
                let ty = if *a >= i32::MIN as i64
                    && *a <= i32::MAX as i64
                    && *b >= i32::MIN as i64
                    && *b <= i32::MAX as i64
                {
                    Type::Int(IntTy::I32)
                } else {
                    Type::Int(IntTy::I64)
                };
                self.set_type(left.id, ty.clone());
                self.set_type(right.id, ty.clone());
                ty
            }
            (LitInt(v), Int(t)) => {
                if *v < t.min() || *v > t.max() {
                    self.error(
                        module,
                        left.span,
                        format!("literal `{}` does not fit in `{}`", v, t.name()),
                    );
                    return Err(());
                }
                self.set_type(left.id, rt.clone());
                rt.clone()
            }
            (Int(t), LitInt(v)) => {
                if *v < t.min() || *v > t.max() {
                    self.error(
                        module,
                        right.span,
                        format!("literal `{}` does not fit in `{}`", v, t.name()),
                    );
                    return Err(());
                }
                self.set_type(right.id, lt.clone());
                lt.clone()
            }
            (LitInt(v), UInt(t)) => {
                if *v < 0 || *v as u64 > t.max() {
                    self.error(
                        module,
                        left.span,
                        format!("literal `{}` does not fit in `{}`", v, t.name()),
                    );
                    return Err(());
                }
                self.set_type(left.id, rt.clone());
                rt.clone()
            }
            (UInt(t), LitInt(v)) => {
                if *v < 0 || *v as u64 > t.max() {
                    self.error(
                        module,
                        right.span,
                        format!("literal `{}` does not fit in `{}`", v, t.name()),
                    );
                    return Err(());
                }
                self.set_type(right.id, lt.clone());
                lt.clone()
            }
            (LitFloat(_), LitFloat(_)) => Type::Float(FloatTy::F64),
            (LitFloat(_), Float(_)) => {
                self.set_type(left.id, rt.clone());
                rt.clone()
            }
            (Float(_), LitFloat(_)) => {
                self.set_type(right.id, lt.clone());
                lt.clone()
            }
            (LitInt(_), Float(_)) => self.resolve_float_integer_literal(left, &rt),
            (Float(_), LitInt(_)) => self.resolve_float_integer_literal(right, &lt),
            (Int(a), Int(b)) => {
                if a.bits() >= b.bits() {
                    self.set_type(right.id, lt.clone());
                    lt.clone()
                } else {
                    self.set_type(left.id, rt.clone());
                    rt.clone()
                }
            }
            (UInt(a), UInt(b)) => {
                if a.bits() >= b.bits() {
                    self.set_type(right.id, lt.clone());
                    lt.clone()
                } else {
                    self.set_type(left.id, rt.clone());
                    rt.clone()
                }
            }
            (Float(a), Float(b)) => {
                if *a == FloatTy::F64 || *b == FloatTy::F64 {
                    let ty = Type::Float(FloatTy::F64);
                    self.set_type(left.id, ty.clone());
                    self.set_type(right.id, ty.clone());
                    ty
                } else {
                    Type::Float(FloatTy::F32)
                }
            }
            (Float(_), _)
            | (_, Float(_))
            | (Int(_), _)
            | (_, Int(_))
            | (UInt(_), _)
            | (_, UInt(_)) => {
                self.error(
                    module,
                    span,
                    format!("invalid numeric operands `{}` and `{}`", lt, rt),
                );
                return Err(());
            }
            _ => {
                self.error(
                    module,
                    span,
                    format!("operator requires numbers, found `{}` and `{}`", lt, rt),
                );
                return Err(());
            }
        };
        Ok(result)
    }

    // ------------------------------------------------------------------
    // Calls
    // ------------------------------------------------------------------

    fn check_call(&mut self, call: &Expr, callee: &Expr, args: &[Expr], expected: Option<&Type>) -> Type {
        if let Some(result) = self.check_packed_span_call(call, callee, args) {
            return result;
        }
        if let Some(result) = self.check_list_operation(call, callee, args) {
            return result;
        }
        if self.packed_binding(callee).is_some() {
            return self.reject_packed_use(callee);
        }
        let module = self.current_module;
        if let ExprKind::Ident(name) = &callee.kind {
            if let Some((target_module, target_name)) = self
                .lookup_local(name)
                .and_then(|local| local.fn_ref.clone())
            {
                let key = format!("m{target_module}::{target_name}");
                if let Some(f) = self.functions.get(&key).cloned() {
                    if self.reject_stock_record_call(&f, callee.span) {
                        return Type::Error;
                    }
                    if !self.check_payload_direct_call(&f, None, callee.span) {
                        return Type::Error;
                    }
                    self.check_call_args(&f, args, callee.span);
                    self.note_async_view_operands(&f, None, args);
                    self.set_res(
                        call.id,
                        Res::Fn {
                            module: target_module,
                            name: target_name,
                            is_extern: f.is_extern,
                            dll: f.dll.clone(),
                            take_params: f.take_params.clone(),
                            mutable_params: f.mutable_params.clone(),
                        },
                    );
                    return f.ret;
                }
            }
        }
        if let Some(result) = self.check_payload_constructor(call, callee, args) {
            return result;
        }
        if self.result_try_args(call).is_some() {
            self.error_code(module, call.span, "E_RESULT_PROPAGATION_CONTEXT",
                "Result.Try must be a whole local initializer or the direct payload of a returned Result.Ok");
            return Type::Error;
        }
        if let ExprKind::Field { base, name } = &callee.kind {
            if let ExprKind::Ident(namespace) = &base.kind {
                if let Some(variant) = InlineVariant::from_member(namespace, name) {
                    if !self.is_local(namespace)
                        && !self.modules[module].aliases.contains_key(namespace)
                        && !self.globals.contains_key(&format!("m{module}::{namespace}"))
                    {
                        return self.check_sum_constructor(call, variant, args, expected);
                    }
                }
                if self.reject_removed_result_err(namespace, name, callee.span) {
                    return Type::Error;
                }
            }
        }
        if let Some((alias, full, span)) = dotted_builtin_chain(callee) {
            if !self.is_local(&alias)
                && is_builtin_namespace(&alias)
                && !self.modules[module].aliases.contains_key(&alias)
            {
                if !self.check_builtin_module(&alias, span) {
                    return Type::Error;
                }
                if let Some(ret) = self.check_builtin(call.id, &full, args, span) {
                    return ret;
                }
            }
        }
        if let ExprKind::Field { base, name } = &callee.kind {
            if let ExprKind::Ident(alias) = &base.kind {
                if !self.is_local(alias) {
                    if is_builtin_namespace(alias)
                        && !self.modules[module].aliases.contains_key(alias)
                    {
                        if !self.check_builtin_module(alias, callee.span) {
                            return Type::Error;
                        }
                        let full = format!("{}.{}", alias, name);
                        if let Some(ret) = self.check_builtin(call.id, &full, args, callee.span) {
                            return ret;
                        }
                        self.error(
                            module,
                            callee.span,
                            format!("builtin namespace `{}` has no function `{}`", alias, name),
                        );
                        return Type::Error;
                    }
                    if let Some(&target) = self.modules[module].aliases.get(alias) {
                        let key = format!("m{}::{}", target, name);
                        if let Some(f) = self.functions.get(&key).cloned() {
                            if self.reject_stock_record_call(&f, callee.span) { return Type::Error; }
                            if !self.check_payload_direct_call(&f, Some(alias), callee.span) {
                                return Type::Error;
                            }
                            if !f.is_pub && target != module {
                                self.error(
                                    module,
                                    callee.span,
                                    format!("function `{}.{}` is private", alias, name),
                                );
                            }
                            if f.is_specialization_template() {
                                return self.specialize_call(&f, call.id, args, callee.span);
                            }
                            self.check_call_args(&f, args, callee.span);
                            self.note_async_view_operands(&f, None, args);
                            self.set_res(
                                call.id,
                                Res::Fn {
                                    module: target,
                                    name: name.clone(),
                                    is_extern: f.is_extern,
                                    dll: f.dll.clone(),
                                    take_params: f.take_params.clone(),
                                    mutable_params: f.mutable_params.clone(),
                                },
                            );
                            return f.ret;
                        }
                        self.error(
                            module,
                            callee.span,
                            format!("module `{}` has no function `{}`", alias, name),
                        );
                        return Type::Error;
                    }
                }
            }
            if name == "Default" {
                if let ExprKind::Ident(owner) = &base.kind {
                    let nominal = format!("m{module}::{owner}");
                    if !self.is_local(owner) && !is_builtin_namespace(owner)
                        && !self.modules[module].aliases.contains_key(owner)
                        && !self.globals.contains_key(&nominal) && !self.functions.contains_key(&nominal)
                    {
                        if let Some(factory) = self.default_factories.get(&nominal)
                            .and_then(|key| self.functions.get(key)).cloned()
                        {
                            if !args.is_empty() {
                                self.error_code(module, call.span, "E_DERIVE_ARGUMENT", "Default takes no arguments");
                                return Type::Error;
                            }
                            self.set_res(call.id, Res::Fn { module, name: factory.name, is_extern: false,
                                dll: None, take_params: Default::default(), mutable_params: Default::default() });
                            return factory.ret;
                        }
                    }
                }
            }
            let base_ty = self.check_expr(base, None);
            if base_ty.is_error() {
                return Type::Error;
            }
            if let Some(result) = self.check_nominal_bound_call(call, &base_ty, name, args, callee.span) {
                return result;
            }
            if let Type::Struct(key) = &base_ty {
                let method_key = format!("{}::{}", key, name);
                if let Some(f) = self.functions.get(&method_key).cloned() {
                    if f.module != module && !f.is_pub {
                        self.error(module, callee.span, format!("method `{}` is private", name));
                    }
                    if f.is_specialization_template() {
                        return self.specialize_call(&f, call.id, args, callee.span);
                    }
                    self.check_call_args(&f, args, callee.span);
                    self.note_async_view_operands(&f, Some(base.as_ref()), args);
                    self.set_res(
                        call.id,
                        Res::UserMethod {
                            key: method_key,
                            owner: key.clone(),
                        },
                    );
                    return f.ret;
                }
                if let Some(interface) = self.interfaces.get(key).cloned() {
                    if let Some(method) = interface.method(name).cloned() {
                        self.check_call_args(&method, args, callee.span);
                        self.set_res(
                            call.id,
                            Res::InterfaceMethod {
                                interface: key.clone(),
                                method: name.clone(),
                            },
                        );
                        return method.ret;
                    }
                }
            }
            if base_ty == Type::Arena && name == "Alloc" {
                return self.check_arena_alloc(call, args, callee.span, expected);
            }
            if let Some(ret) = self.check_method(base_ty.clone(), name, args, callee.span, call) {
                return ret;
            }
            if let Some(ret) = self.check_extension(&base_ty, name, args, callee.span, call) {
                return ret;
            }
            self.error(
                module,
                callee.span,
                format!("type `{}` has no method `{}`", base_ty, name),
            );
            return Type::Error;
        }

        if let ExprKind::Ident(name) = &callee.kind {
            let key = format!("m{}::{}", module, name);
            if let Some(f) = self.functions.get(&key).cloned() {
                if self.reject_stock_record_call(&f, callee.span) { return Type::Error; }
                if !self.check_payload_direct_call(&f, None, callee.span) {
                    return Type::Error;
                }
                if f.is_specialization_template() {
                    return self.specialize_call(&f, call.id, args, callee.span);
                }
                self.check_call_args(&f, args, callee.span);
                self.note_async_view_operands(&f, None, args);
                self.set_res(
                    call.id,
                    Res::Fn {
                        module,
                        name: name.clone(),
                        is_extern: f.is_extern,
                        dll: f.dll.clone(),
                        take_params: f.take_params.clone(),
                        mutable_params: f.mutable_params.clone(),
                    },
                );
                return f.ret;
            }
            if let Some(ret) = self.check_builtin(call.id, name, args, call.span) {
                // Only a resolved free builtin counts, never a user function or typo.
                if !self.check_builtin_module(name, callee.span) {
                    return Type::Error;
                }
                return ret;
            }
            self.error(module, callee.span, format!("unknown function `{}`", name));
            return Type::Error;
        }

        let ty = self.check_expr(callee, None);
        self.error(
            module,
            callee.span,
            format!("expression of type `{}` is not callable", ty),
        );
        Type::Error
    }

    fn reject_erased_async_call(&mut self, target: &Expr) {
        let Some(AsyncResult::Value(result)) = self.resolutions.get(target.id as usize)
            .and_then(|res| crate::ir::Call::lower(target, res))
            .and_then(|call| call.async_result(&self.functions))
        else { return };
        self.error_code(self.current_module, target.span, "E_ASYNC_RESULT_ERASURE",
            format!("this task launch cannot carry an async result of type `{result}`; call the function directly"));
    }

    fn reject_explicit_task_target(&mut self, target: Option<&Expr>) {
        if let Some(target) = target {
            self.reject_erased_async_call(target);
            let mode = match self.resolutions.get(target.id as usize) {
                Some(Res::Fn { take_params, .. }) if !take_params.is_empty() => {
                    Some(("E_TAKE_TARGET", "a take call cannot be used as a task target"))
                }
                Some(Res::Fn { mutable_params, .. }) if !mutable_params.is_empty() => {
                    Some(("E_VAR_TARGET", "a var call cannot be used as a task target"))
                }
                Some(Res::Fn { name, .. }) if is_scalar_instance_name(name) => {
                    Some(("E_GENERIC_TARGET", "a specialized generic call cannot be used as a task target"))
                }
                Some(Res::UserMethod { key, .. }) if key.rsplit_once("::")
                    .is_some_and(|(_, name)| is_scalar_instance_name(name)) =>
                {
                    Some(("E_GENERIC_TARGET", "a specialized generic method cannot be used as a task target"))
                }
                _ => None,
            };
            if let Some((code, message)) = mode {
                self.error_code(self.current_module, target.span, code, message);
            }
        }
    }

    fn check_call_args(&mut self, f: &FnDef, args: &[Expr], span: Span) {
        if f.is_window_writer() {
            self.error_code(self.current_module, span, "E_WRITE_WINDOW_TARGET",
                "a var memview writer requires Bytes.WithWriteWindow, not an ordinary call");
        }
        if self.in_global_init && !f.take_params.is_empty() {
            self.error_code(self.current_module, span, "E_TAKE_TARGET",
                "a function with take parameters cannot be called from a global initializer");
        }
        if self.in_global_init && !f.mutable_params.is_empty() {
            self.error_code(self.current_module, span, "E_VAR_TARGET",
                "a function with var parameters cannot be called from a global initializer");
        }
        if f.params.len() != args.len() {
            self.error(
                self.current_module,
                span,
                format!(
                    "function `{}` expects {} argument(s), found {}",
                    f.name,
                    f.params.len(),
                    args.len()
                ),
            );
        }
        for (i, arg) in args.iter().enumerate() {
            if let Some((_, ty)) = f.params.get(i) {
                if f.mutable_params.binary_search(&i).is_ok() {
                    // Expected-type coercion would erase an Any/interface actual.
                    let actual = self.check_expr(arg, None);
                    if actual != *ty && !actual.is_error() {
                        self.error_code(self.current_module, arg.span, "E_VAR_OWNER",
                            format!("var requires a concrete {ty} local, found {actual}"));
                    }
                } else {
                    self.check_expr(arg, Some(ty));
                }
            } else {
                self.check_expr(arg, None);
            }
        }
    }

    /// Resolve `value.method(args)` to a module-level free function whose
    /// first parameter accepts `recv`. This is the language's extension
    /// mechanism; there is no separate `extend` declaration.
    fn check_extension(
        &mut self,
        recv: &Type,
        name: &str,
        args: &[Expr],
        span: Span,
        call: &Expr,
    ) -> Option<Type> {
        let module = self.current_module;
        let f = match self.extension_target(recv, name) {
            Ok(target) => target?,
            Err(message) => {
                self.error_code(module, span, "E_EXTENSION_AMBIGUOUS", message);
                return Some(Type::Error);
            }
        };
        let receiver = &f.params[0].1;
        // An extension presents its receiver as argument zero, but it does
        // not pass through the ordinary explicit-argument coercion check.
        if recv != receiver
            && (generic_class::carries_instance_type(recv)
                || generic_class::carries_instance_type(receiver))
        {
            return Some(self.reject_generic_class_use(
                span,
                "an inferred generic class cannot change its concrete instance or cross a dynamic boundary as an extension receiver",
            ));
        }
        if self.is_record(recv) || self.is_record(receiver) {
            self.error(module, span, "value struct cannot be an extension receiver");
            return Some(Type::Error);
        }
        if f.params.len() - 1 != args.len() {
            self.error(
                module,
                span,
                format!(
                    "extension `{}` expects {} argument(s), found {}",
                    name,
                    f.params.len() - 1,
                    args.len()
                ),
            );
        }
        for (i, arg) in args.iter().enumerate() {
            if let Some((_, ty)) = f.params.get(i + 1) {
                let ty = ty.clone();
                self.check_expr(arg, Some(&ty));
            } else {
                self.check_expr(arg, None);
            }
        }
        self.set_res(
            call.id,
            Res::Extension {
                module: f.module,
                name: f.name.clone(),
            },
        );
        Some(f.ret)
    }

    fn check_arena_alloc(
        &mut self,
        call: &Expr,
        args: &[Expr],
        span: Span,
        expected: Option<&Type>,
    ) -> Type {
        let [arg] = args else {
            self.error(self.current_module, span,
                format!("method `Alloc` expects 1 argument(s), found {}", args.len()));
            if let Some((first, rest)) = args.split_first() {
                self.check_slot_expr(first, None);
                for extra in rest {
                    self.check_expr(extra, None);
                }
            }
            return Type::Error;
        };

        let numeric_slot = match expected {
            Some(Type::ArenaRef(inner))
                if matches!(inner.as_ref(), Type::Int(_) | Type::UInt(_) | Type::Float(_)) =>
            {
                Some(inner.as_ref())
            }
            _ => None,
        };
        // Keep the argument's independent checked type. Only the bare wide
        // literal needs a type hint to become a checked value at all.
        let wide_context = numeric_slot.filter(|target| {
            **target == Type::UInt(UIntTy::U64) && matches!(arg.kind, ExprKind::WideInt(_))
        });
        let actual = self.check_slot_expr(arg, wide_context);
        if actual.is_error() {
            return Type::Error;
        }

        // Convert the value before it goes in the arena. An outer reference
        // annotation is never evidence about an erased value or an existing slot.
        let payload = match (actual, numeric_slot) {
            (actual @ (Type::Int(_) | Type::UInt(_) | Type::Float(_) | Type::LitFloat(_)), Some(target)) => {
                self.coerce(arg, actual, target)
            }
            (actual @ Type::LitInt(_), Some(target))
                if !matches!(target, Type::Float(_)) || matches!(arg.kind, ExprKind::Int(_)) =>
            {
                self.coerce(arg, actual, target)
            }
            (actual @ (Type::LitInt(_) | Type::LitFloat(_)), _) => {
                let concrete = settle_literal(actual.clone());
                self.coerce(arg, actual, &concrete)
            }
            (actual @ (Type::Int(_) | Type::UInt(_) | Type::Float(_) | Type::Bool
                | Type::Str | Type::Bytes | Type::Json), _) => actual,
            _ => Type::Any,
        };
        if payload.is_error() {
            return Type::Error;
        }
        self.set_res(call.id, Res::Method { name: "Alloc".to_owned() });
        Type::ArenaRef(Box::new(payload))
    }

    fn check_method(
        &mut self,
        recv: Type,
        name: &str,
        args: &[Expr],
        span: Span,
        call: &Expr,
    ) -> Option<Type> {
        let module = self.current_module;
        if matches!(name, "Where" | "Map" | "Any" | "All" | "Count" | "First") {
            if let Type::Array(inner) | Type::List(inner) | Type::ReadOnlyList(inner) = &recv {
                return Some(self.check_linq_method(&recv, inner, name, args, span, call));
            }
        }
        let (param_tys, ret): (Vec<Type>, Type) = match &recv {
            Type::ReadOnlyList(inner) => match name {
                "Len" => (vec![], Type::Int(IntTy::I32)),
                "Get" => (vec![Type::Int(IntTy::I32)], (**inner).clone()),
                "Contains" => (vec![(**inner).clone()], Type::Bool),
                "Join" if **inner == Type::Str => (vec![Type::Str], Type::Str),
                "Push" | "Pop" | "Set" | "Insert" | "Remove" | "Clear" => {
                    self.error(
                        module,
                        span,
                        format!(
                            "method `{}` mutates a `ReadOnlyList`; pass a mutable `List` instead",
                            name
                        ),
                    );
                    (vec![], Type::Error)
                }
                _ => return None,
            },
            Type::ReadOnlyMap(key_ty, value_ty) => match name {
                "Len" => (vec![], Type::Int(IntTy::I32)),
                "Get" => (vec![(**key_ty).clone()], (**value_ty).clone()),
                "GetOr" => (
                    vec![(**key_ty).clone(), (**value_ty).clone()],
                    (**value_ty).clone(),
                ),
                "Has" => (vec![(**key_ty).clone()], Type::Bool),
                "Keys" => (vec![], Type::Array(key_ty.clone())),
                "Values" => (vec![], Type::Array(value_ty.clone())),
                "Set" | "Remove" | "Clear" => {
                    self.error(
                        module,
                        span,
                        format!(
                            "method `{}` mutates a `ReadOnlyMap`; pass a mutable `Map` instead",
                            name
                        ),
                    );
                    (vec![], Type::Error)
                }
                _ => return None,
            },
            Type::ReadOnlySet(inner) => match name {
                "Len" => (vec![], Type::Int(IntTy::I32)),
                "Has" => (vec![(**inner).clone()], Type::Bool),
                "Values" => (vec![], Type::Array(inner.clone())),
                "Add" | "Remove" | "Clear" => {
                    self.error(
                        module,
                        span,
                        format!(
                            "method `{}` mutates a `ReadOnlySet`; pass a mutable `Set` instead",
                            name
                        ),
                    );
                    (vec![], Type::Error)
                }
                _ => return None,
            },
            Type::Channel(inner) => {
                if let Some(op) = crate::ir::ChannelTransferOp::from_method(name) {
                    if !op.supports_element(inner) {
                        self.error_code(
                            module, span, "E_CHANNEL_PAYLOAD_TYPE",
                            "Channel.TryReceiveOption requires an exact Channel<int64> or Channel<uint64> receiver",
                        );
                        (vec![], Type::Error)
                    } else {
                        op.signature(inner)
                    }
                } else {
                    match name {
                        "Send" | "SendBlocking" => (vec![(**inner).clone()], Type::Void),
                        "Receive" | "Recv" => (vec![], (**inner).clone()),
                        "TryReceive" | "TryRecv" => (vec![], Type::Any),
                        "Capacity" => (vec![], Type::Int(IntTy::I32)),
                        _ => return None,
                    }
                }
            }
            Type::Task if self.profile == ExecutorProfile::HostedHotPod => {
                self.error_code(
                    module, span, "E_HOSTED_SOURCE_TASK",
                    "hosted POD source does not admit Task receiver methods",
                );
                (vec![], Type::Error)
            }
            Type::Task => match name {
                "Cancel" => (vec![], Type::Bool),
                "Join" | "Await" => (vec![], Type::Bool),
                "IsDone" | "IsCompleted" => (vec![], Type::Bool),
                "IsCancelled" | "IsFailed" => (vec![], Type::Bool),
                _ => return None,
            },
            Type::Cancellation => match name {
                "Cancel" => (vec![], Type::Void),
                "IsCancelled" => (vec![], Type::Bool),
                "ThrowIfCancelled" => (vec![], Type::Void),
                _ => return None,
            },
            Type::Rc(inner) => match name {
                "Clone" => (vec![], Type::Rc(inner.clone())),
                "Get" => (vec![], (**inner).clone()),
                "StrongCount" => (vec![], Type::Int(IntTy::I64)),
                "Downgrade" => (vec![], Type::Weak(inner.clone())),
                _ => return None,
            },
            Type::Arc(inner) => match name {
                "Clone" => (vec![], Type::Arc(inner.clone())),
                "Get" => (vec![], (**inner).clone()),
                "StrongCount" => (vec![], Type::Int(IntTy::I64)),
                "Downgrade" => (vec![], Type::Weak(inner.clone())),
                _ => return None,
            },
            Type::Weak(inner) => match name {
                "Upgrade" if **inner == Type::Int(IntTy::I64) => (vec![], InlineSum::RcOptionI64.ty()),
                "Upgrade" if matches!(&**inner, Type::Struct(key)
                    if self.structs.get(key).is_some_and(|s| !s.is_value)) =>
                {
                    (vec![], Type::RcOption(Box::new(Type::Rc(inner.clone()))))
                }
                "Upgrade" => {
                    self.error_code(module, span, "E_WEAK_UPGRADE_PAYLOAD",
                        "Weak.Upgrade supports Weak<int64> and Weak<class> only; use a concrete int64 owner or a local Rc<Class>");
                    (vec![], Type::Error)
                }
                "StrongCount" => (vec![], Type::Int(IntTy::I64)),
                _ => return None,
            },
            Type::Arena => match name {
                "End" => (vec![], Type::Void),
                "Len" => (vec![], Type::Int(IntTy::I64)),
                _ => return None,
            },
            Type::ArenaRef(inner) => match name {
                "Get" => (vec![], (**inner).clone()),
                _ => return None,
            },
            Type::Array(inner) | Type::List(inner) => match name {
                "Len" => (vec![], Type::Int(IntTy::I32)),
                "Push" | "Add" => (vec![(**inner).clone()], Type::Void),
                "Pop" => (vec![], (**inner).clone()),
                "Get" => (vec![Type::Int(IntTy::I32)], (**inner).clone()),
                "Set" => (vec![Type::Int(IntTy::I32), (**inner).clone()], Type::Void),
                "Insert" => (vec![Type::Int(IntTy::I32), (**inner).clone()], Type::Void),
                "Remove" | "RemoveAt" => (vec![Type::Int(IntTy::I32)], (**inner).clone()),
                "RemoveValue" => (vec![(**inner).clone()], Type::Bool),
                "Clear" => (vec![], Type::Void),
                "Contains" => (vec![(**inner).clone()], Type::Bool),
                "IsEmpty" => (vec![], Type::Bool),
                "Last" => (vec![], (**inner).clone()),
                "IndexOf" | "CountOf" => (vec![(**inner).clone()], Type::Int(IntTy::I32)),
                "AddRange" => (vec![Type::List(inner.clone())], Type::Void),
                "Swap" => (
                    vec![Type::Int(IntTy::I32), Type::Int(IntTy::I32)],
                    Type::Void,
                ),
                "Reverse" => (vec![], Type::Void),
                "Fill" => (vec![(**inner).clone()], Type::Void),
                "Truncate" => (vec![Type::Int(IntTy::I32)], Type::Void),
                "Join" if **inner == Type::Str => (vec![Type::Str], Type::Str),
                _ => return None,
            },
            Type::Map(key_ty, value_ty) => match name {
                "Len" => (vec![], Type::Int(IntTy::I32)),
                "Set" => (vec![(**key_ty).clone(), (**value_ty).clone()], Type::Void),
                "Get" => (vec![(**key_ty).clone()], (**value_ty).clone()),
                "GetOr" => (
                    vec![(**key_ty).clone(), (**value_ty).clone()],
                    (**value_ty).clone(),
                ),
                "Has" => (vec![(**key_ty).clone()], Type::Bool),
                "Remove" => (vec![(**key_ty).clone()], (**value_ty).clone()),
                "Clear" => (vec![], Type::Void),
                "Keys" => (vec![], Type::Array(key_ty.clone())),
                "Values" => (vec![], Type::Array(value_ty.clone())),
                _ => return None,
            },
            Type::Set(inner) => match name {
                "Len" => (vec![], Type::Int(IntTy::I32)),
                "Add" => (vec![(**inner).clone()], Type::Bool),
                "Has" => (vec![(**inner).clone()], Type::Bool),
                "Remove" => (vec![(**inner).clone()], Type::Bool),
                "Clear" => (vec![], Type::Void),
                "Values" => (vec![], Type::Array(inner.clone())),
                _ => return None,
            },
            Type::Queue(inner) => match name {
                "Len" => (vec![], Type::Int(IntTy::I32)),
                "Push" | "Enqueue" => (vec![(**inner).clone()], Type::Void),
                method if crate::ir::QueueReadOp::from_method(method).is_some() => {
                    (vec![], (**inner).clone())
                }
                "Clear" => (vec![], Type::Void),
                _ => return None,
            },
            Type::Str => match name {
                "Len" => (vec![], Type::Int(IntTy::I32)),
                "Contains" => (vec![Type::Str], Type::Bool),
                "StartsWith" | "EndsWith" => (vec![Type::Str], Type::Bool),
                "Substr" => (
                    vec![Type::Int(IntTy::I32), Type::Int(IntTy::I32)],
                    Type::Str,
                ),
                "Split" => (vec![Type::Str], Type::Array(Box::new(Type::Str))),
                "Trim" | "ToUpper" | "ToLower" => (vec![], Type::Str),
                "ToInt" => (vec![], Type::Int(IntTy::I32)),
                "ToI64" => (vec![], Type::Int(IntTy::I64)),
                "ToF64" => (vec![], Type::Float(FloatTy::F64)),
                "Replace" => (vec![Type::Str, Type::Str], Type::Str),
                "IndexOf" => (vec![Type::Str], Type::Int(IntTy::I32)),
                "AsBytes" => (vec![], Type::Bytes),
                _ => return None,
            },
            Type::Bytes => match name {
                "Len" => (vec![], Type::Int(IntTy::I32)),
                "Get" => (vec![Type::Int(IntTy::I32)], Type::Int(IntTy::I32)),
                "Set" => (vec![Type::Int(IntTy::I32), Type::Int(IntTy::I32)], Type::Void),
                "Slice" => (
                    vec![Type::Int(IntTy::I32), Type::Int(IntTy::I32)],
                    Type::Bytes,
                ),
                "View" => (vec![], Type::MemView),
                "AsString" => (vec![], Type::Str),
                "Clear" => (vec![], Type::Void),
                _ => return None,
            },
            Type::MemView => match name {
                "Len" => (vec![], Type::Int(IntTy::I32)),
                "Get" => (vec![Type::Int(IntTy::I32)], Type::Int(IntTy::I32)),
                "Set" => (vec![Type::Int(IntTy::I32), Type::Int(IntTy::I32)], Type::Void),
                "Sub" => (
                    vec![Type::Int(IntTy::I32), Type::Int(IntTy::I32)],
                    Type::MemView,
                ),
                "AsString" => (vec![], Type::Str),
                _ => return None,
            },
            Type::Json => match name {
                "Get" => (vec![Type::Str], Type::Json),
                "Stringify" | "Pretty" | "AsString" | "TypeName" => (vec![], Type::Str),
                "AsI64" => (vec![], Type::Int(IntTy::I64)),
                "AsF64" => (vec![], Type::Float(FloatTy::F64)),
                "AsBool" => (vec![], Type::Bool),
                "Len" => (vec![], Type::Int(IntTy::I32)),
                "Keys" => (vec![], Type::Array(Box::new(Type::Str))),
                "Has" => (vec![Type::Str], Type::Bool),
                "Set" => (vec![Type::Str, Type::Json], Type::Void),
                "Push" => (vec![Type::Json], Type::Void),
                "Put" => (vec![Type::Str, Type::Json], Type::Void),
                "Remove" => (vec![Type::Str], Type::Void),
                _ => return None,
            },
            _ => return None,
        };
        if param_tys.len() != args.len() {
            self.error(
                module,
                span,
                format!(
                    "method `{}` expects {} argument(s), found {}",
                    name,
                    param_tys.len(),
                    args.len()
                ),
            );
        }
        for (i, arg) in args.iter().enumerate() {
            if let Some(ty) = param_tys.get(i) {
                if matches!(recv, Type::Channel(_))
                    && matches!(name, "Send" | "SendBlocking" | "TrySend")
                {
                    if type_has_erased_param(ty) {
                        self.error_code(
                            module,
                            arg.span,
                            "E_CHANNEL_PAYLOAD_TYPE",
                            "channel send cannot prove the receiver's unresolved generic payload; use a channel with a concrete payload type",
                        );
                        self.check_expr(arg, None);
                    } else {
                        let outer = self.checking_channel_payload;
                        self.checking_channel_payload |= *ty != Type::Any;
                        self.check_expr(arg, Some(ty));
                        self.checking_channel_payload = outer;
                    }
                } else {
                    self.check_expr(arg, Some(ty));
                }
            } else {
                self.check_expr(arg, None);
            }
        }
        self.set_res(
            call.id,
            Res::Method {
                name: name.to_string(),
            },
        );
        Some(ret)
    }

    fn check_linq_method(
        &mut self,
        recv: &Type,
        inner: &Type,
        name: &str,
        args: &[Expr],
        span: Span,
        call: &Expr,
    ) -> Type {
        let module = self.current_module;
        let make_container = |item: Type| match recv {
            Type::Array(_) => Type::Array(Box::new(item)),
            Type::ReadOnlyList(_) => Type::ReadOnlyList(Box::new(item)),
            _ => Type::List(Box::new(item)),
        };
        let set_method = |checker: &mut Checker| {
            checker.set_res(
                call.id,
                Res::Method {
                    name: name.to_string(),
                },
            );
        };
        match name {
            "Where" | "Any" | "All" => {
                if args.len() != 1 {
                    self.error(
                        module,
                        span,
                        format!("method `{}` expects 1 argument, found {}", name, args.len()),
                    );
                    set_method(self);
                    return Type::Bool;
                }
                let actual = self.check_expr(&args[0], None);
                if !actual.is_error() {
                    let ok = match &actual {
                        Type::Fn(params, ret) => {
                            params.len() == 1
                                && assignable(inner, &params[0])
                                && **ret == Type::Bool
                        }
                        _ => false,
                    };
                    if !ok {
                        self.error(
                            module,
                            args[0].span,
                            format!(
                                "`{}` expects a predicate `fn({}) -> bool`, found `{}`",
                                name, inner, actual
                            ),
                        );
                    }
                }
                set_method(self);
                if name == "Where" {
                    make_container(inner.clone())
                } else {
                    Type::Bool
                }
            }
            "Map" => {
                if args.len() != 1 {
                    self.error(
                        module,
                        span,
                        format!("method `map` expects 1 argument, found {}", args.len()),
                    );
                    set_method(self);
                    return make_container(Type::Error);
                }
                let actual = self.check_expr(&args[0], None);
                set_method(self);
                match actual {
                    Type::Fn(params, ret) if params.len() == 1 && assignable(inner, &params[0]) => {
                        if *ret == Type::Void {
                            return self.reject_void_value(module, args[0].span);
                        }
                        make_container(*ret)
                    }
                    Type::Error => make_container(Type::Error),
                    other => {
                        self.error(
                            module,
                            args[0].span,
                            format!(
                                "`map` expects a function `fn({}) -> R`, found `{}`",
                                inner, other
                            ),
                        );
                        make_container(Type::Error)
                    }
                }
            }
            "Count" => {
                if args.len() > 1 {
                    self.error(module, span, "method `count` expects 0 or 1 argument");
                }
                if let Some(arg) = args.first() {
                    let actual = self.check_expr(arg, None);
                    if !actual.is_error() {
                        let ok = match &actual {
                            Type::Fn(params, ret) => {
                                params.len() == 1
                                    && assignable(inner, &params[0])
                                    && **ret == Type::Bool
                            }
                            _ => false,
                        };
                        if !ok {
                            self.error(
                                module,
                                arg.span,
                                format!(
                                    "`count` expects a predicate `fn({}) -> bool`, found `{}`",
                                    inner, actual
                                ),
                            );
                        }
                    }
                }
                set_method(self);
                Type::Int(IntTy::I32)
            }
            "First" => {
                if args.len() > 1 {
                    self.error(module, span, "method `first` expects 0 or 1 argument");
                }
                if let Some(arg) = args.first() {
                    let actual = self.check_expr(arg, None);
                    if !actual.is_error() {
                        let ok = match &actual {
                            Type::Fn(params, ret) => {
                                params.len() == 1
                                    && assignable(inner, &params[0])
                                    && **ret == Type::Bool
                            }
                            _ => false,
                        };
                        if !ok {
                            self.error(
                                module,
                                arg.span,
                                format!(
                                    "`first` expects a predicate `fn({}) -> bool`, found `{}`",
                                    inner, actual
                                ),
                            );
                        }
                    }
                }
                set_method(self);
                inner.clone()
            }
            _ => Type::Error,
        }
    }

    fn has_record_arg(&self, args: &[Expr]) -> bool {
        args.iter().any(|arg| self.types.get(arg.id as usize).is_some_and(|t| self.is_record(t)))
    }

    fn has_vector_arg(&self, args: &[Expr]) -> bool {
        args.iter().any(|arg| self.types.get(arg.id as usize).is_some_and(Type::contains_simd128))
    }

    fn note_task_leaf(&mut self, id: ExprId, args: &[Expr], link: CheckedTaskLeafLink) {
        if self.in_global_init || self.async_depth != 0 {
            return;
        }
        let (target, boolean) = match args {
            [target] => (target, None),
            [target, capture] if matches!(&target.kind, ExprKind::Ident(_))
                && self.types.get(capture.id as usize) == Some(&Type::Bool) => {
                let supported = match &capture.kind {
                    ExprKind::Bool(_) => true,
                    ExprKind::Ident(name) => matches!(self.resolutions.get(capture.id as usize), Some(Res::None))
                        && self.lookup_local(name).is_some_and(|local| !local.mutable && local.ty == Type::Bool),
                    _ => false,
                };
                if !supported { return }
                (target, Some(capture.id))
            }
            _ => return,
        };
        if let Some(Res::FnRef { module, name }) = self.resolutions.get(target.id as usize) {
            self.checked_task_leaf_candidates.push((id, CheckedTaskLeafSite {
                worker: format!("m{module}::{name}"), link, target: target.id, boolean,
            }));
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    fn note_arc_task_handoff(&mut self, id: ExprId, args: &[Expr]) {
        if self.in_global_init || self.async_depth != 0 {
            return;
        }
        let (target, first, second) = match args {
            [target, owner] => (target, owner, None),
            [target, left, right] => (target, left, Some(right)),
            _ => return,
        };
        if !matches!(&target.kind, ExprKind::Ident(_)) {
            return;
        }
        let immutable_arc = |owner: &Expr| {
            let ExprKind::Ident(local) = &owner.kind else { return false };
            matches!(self.resolutions.get(owner.id as usize), Some(Res::None))
                && self.types.get(owner.id as usize).is_some_and(crate::arc_task_handoff::i64_arc)
                && self.lookup_local(local).is_some_and(|binding| {
                    !binding.mutable && crate::arc_task_handoff::i64_arc(&binding.ty)
                })
        };
        if !immutable_arc(first) || second.is_some_and(|owner| !immutable_arc(owner)) {
            return;
        }
        let Some(Res::FnRef { module, name }) = self.resolutions.get(target.id as usize) else { return };
        self.arc_task_handoffs.insert(id, ArcTaskHandoffSite {
            worker: format!("m{module}::{name}"), target: target.id,
            owner: first.id, second_owner: second.map(|owner| owner.id),
        });
    }

    fn check_builtin_module(&mut self, name: &str, span: Span) -> bool {
        let root = name.split('.').next().unwrap_or(name);
        let token = crate::ffi::root_capability(root);
        if self.allowed.as_ref().is_some_and(|allowed| !allowed.contains(token)) {
            self.error_code(
                self.current_module,
                span,
                "E_MODULE_DENIED",
                format!("builtin module `{root}` is disabled by the project module policy"),
            );
            return false;
        }
        true
    }

    fn check_integer_shift(&mut self, id: ExprId, name: &str, args: &[Expr], span: Span) -> Type {
        let module = self.current_module;
        let [value, count] = args else {
            self.error(module, span, format!("`{name}` expects two arguments"));
            for arg in args {
                self.check_expr(arg, None);
            }
            return Type::Error;
        };
        // The surrounding result type must not widen the shifted word.
        let ty = self.check_expr(value, None);
        let count_ty = self.check_expr(count, None);
        if ty.is_error() || count_ty.is_error() {
            return Type::Error;
        }
        let Some(integer) = Integer::of(&ty) else {
            self.error_code(
                module, value.span, "E_SHIFT_TYPE",
                format!("`{name}` requires an already typed integer, found `{ty}`"),
            );
            return Type::Error;
        };
        let Some(op) = IntegerShift::lower(id, integer, name == "Math.ShiftLeft", value, count) else {
            self.error_code(
                module, count.span, "E_SHIFT_COUNT",
                format!("`{name}` requires an integer literal count from 0 through {}", integer.bits() - 1),
            );
            return Type::Error;
        };
        self.set_type(count.id, Type::Int(IntTy::I32));
        self.set_res(id, Res::IntegerShift { op });
        ty
    }

    fn check_builtin(&mut self, id: ExprId, name: &str, args: &[Expr], span: Span) -> Option<Type> {
        if self.profile == ExecutorProfile::HostedHotPod && name.starts_with("Task.") {
            self.error_code(self.current_module, span, "E_HOSTED_SOURCE_TASK",
                "hosted POD source does not admit Task operations");
            return Some(Type::Error);
        }
        let module = self.current_module;
        let simple = |checker: &mut Checker, args: &[Expr], params: &[Type], ret: Type| -> Type {
            if params.len() != args.len() {
                checker.error(
                    module,
                    span,
                    format!(
                        "`{}` expects {} argument(s), found {}",
                        name,
                        params.len(),
                        args.len()
                    ),
                );
            }
            for (i, arg) in args.iter().enumerate() {
                if let Some(ty) = params.get(i) {
                    // Retain the concrete payload for native boxing and lifetime checks.
                    if name == "Json.Order.Set" && i == 2 {
                        checker.check_slot_expr(arg, None);
                    } else if name.starts_with("Json.Order.") && *ty == Type::Any {
                        checker.check_expr(arg, None);
                    } else {
                        checker.check_expr(arg, Some(ty));
                    }
                } else {
                    checker.check_expr(arg, None);
                }
            }
            ret
        };
        match SimdOp::resolve(name, args) {
            Ok(Some(op)) => {
                let (params, ret) = op.signature();
                if op.is_tail() {
                    let before = self.diagnostics.len();
                    if args.len() != params.len() {
                        return Some(simple(self, args, params, Type::Error));
                    }
                    let ordinary = self.async_depth == 0 && !self.in_global_init;
                    if !ordinary {
                        self.error_code(module, span, "E_SIMD_TAIL_SCOPE",
                            format!("{name} requires an ordinary synchronous function"));
                    }
                    let mut exact = ordinary;
                    for (index, (arg, expected)) in args.iter().zip(params).enumerate() {
                        let mut actual = self.check_expr(arg, None);
                        if let Type::LitInt(value) = &actual {
                            if index == 2 && !(0..=i64::from(SimdOp::TAIL_MAX)).contains(value) {
                                self.error_code(module, arg.span, "E_SIMD_TAIL_COUNT",
                                    format!("{name} requires a lane count in 0..=4"));
                                exact = false;
                                continue;
                            }
                            if index == 1 || index == 2 {
                                // Ordinary integer literal typing, not restoration
                                // from any, a pointer or an erased parameter.
                                actual = self.coerce(arg, actual, expected);
                            }
                        }
                        if &actual != expected {
                            exact = false;
                            if !actual.is_error() {
                                self.error_code(module, arg.span, "E_SIMD_TAIL_TYPE",
                                    format!("{name} requires a concrete {expected} operand, found {actual}"));
                            }
                        }
                    }
                    if !exact || self.diagnostics.len() != before {
                        return Some(Type::Error);
                    }
                    self.set_res(id, Res::Simd { op });
                    return Some(ret);
                }
                if op.canonical_float32_arithmetic() {
                    if args.len() != params.len() {
                        return Some(simple(self, args, params, Type::Error));
                    }
                    let before = self.diagnostics.len();
                    let mut exact = self.async_depth == 0 && !self.in_global_init;
                    if !exact {
                        self.error_code(module, span, "E_SIMD_CANONICAL_SCOPE",
                            format!("{name} requires an ordinary synchronous function"));
                    }
                    for (arg, expected) in args.iter().zip(params) {
                        let actual = self.check_expr(arg, None);
                        if &actual != expected {
                            exact = false;
                            if !actual.is_error() {
                                self.error_code(module, arg.span, "E_SIMD_CANONICAL_TYPE",
                                    format!("{name} requires a concrete {expected} operand, found {actual}"));
                            }
                        }
                    }
                    if !exact || self.diagnostics.len() != before {
                        return Some(Type::Error);
                    }
                    self.set_res(id, Res::Simd { op });
                    return Some(ret);
                }
                if op.float32x4_raw_transport() {
                    let [arg] = args else {
                        return Some(simple(self, args, params, Type::Error));
                    };
                    let before = self.diagnostics.len();
                    let ordinary = self.async_depth == 0 && !self.in_global_init;
                    if !ordinary {
                        self.error_code(module, span, "E_SIMD_RAW_BITS_SCOPE",
                            format!("{name} requires an ordinary synchronous function"));
                    }
                    let actual = self.check_expr(arg, None);
                    let expected = &params[0];
                    if &actual != expected && !actual.is_error() {
                        self.error_code(module, arg.span, "E_SIMD_RAW_BITS_TYPE",
                            format!("{name} requires a concrete {expected} operand, found {actual}"));
                    }
                    if &actual != expected || !ordinary || self.diagnostics.len() != before {
                        return Some(Type::Error);
                    }
                    self.set_res(id, Res::Simd { op });
                    return Some(ret);
                }
                if op.lane_permutation().is_some() {
                    let [source, a, b, c, d] = args else {
                        return Some(simple(self, args, params, Type::Error));
                    };
                    let before = self.diagnostics.len();
                    let ordinary = self.async_depth == 0 && !self.in_global_init;
                    if !ordinary {
                        self.error_code(module, span, "E_SIMD_PERMUTE_SCOPE",
                            format!("{name} requires an ordinary synchronous function"));
                    }
                    let actual = self.check_expr(source, None);
                    let expected = &params[0];
                    if &actual != expected && !actual.is_error() {
                        self.error_code(module, source.span, "E_SIMD_PERMUTE_TYPE",
                            format!("{name} requires a concrete {expected} operand, found {actual}"));
                    }
                    // Resolution has proved all four literals before dropping them
                    // from the executable operands. Keep their checked source types.
                    for immediate in [a, b, c, d] {
                        self.check_expr(immediate, Some(&Type::Int(IntTy::I32)));
                    }
                    if &actual != expected || !ordinary || self.diagnostics.len() != before {
                        return Some(Type::Error);
                    }
                    self.set_res(id, Res::Simd { op });
                    return Some(ret);
                }
                if op.int32_word_op() {
                    if args.len() != params.len() {
                        return Some(simple(self, args, params, Type::Error));
                    }
                    let before = self.diagnostics.len();
                    let mut exact = self.async_depth == 0 && !self.in_global_init;
                    if !exact {
                        self.error_code(module, span, "E_SIMD_WORD_SCOPE",
                            format!("{name} requires an ordinary synchronous function"));
                    }
                    for arg in op.operands(args) {
                        let actual = self.check_expr(arg, None);
                        if actual != Type::Int32x4 {
                            exact = false;
                            if !actual.is_error() {
                                self.error_code(module, arg.span, "E_SIMD_WORD_TYPE",
                                    format!("{name} requires a concrete int32x4 operand, found {actual}"));
                            }
                        }
                    }
                    if let (SimdOp::Int32WordShift(_), [_, count]) = (op, args) {
                        // The resolver checked 0..=31; keep the ordinary
                        // source type but do not make an executable operand.
                        let ty = self.check_expr(count, Some(&Type::Int(IntTy::I32)));
                        exact &= ty == Type::Int(IntTy::I32);
                    }
                    if !exact || self.diagnostics.len() != before {
                        return Some(Type::Error);
                    }
                    self.set_res(id, Res::Simd { op });
                    return Some(ret);
                }
                if op == SimdOp::SumWideInt32 {
                    let [arg] = args else {
                        return Some(simple(self, args, params, Type::Error));
                    };
                    let before = self.diagnostics.len();
                    let ordinary = self.async_depth == 0 && !self.in_global_init;
                    if !ordinary {
                        self.error_code(module, span, "E_SIMD_WIDE_SUM_SCOPE",
                            format!("{name} requires an ordinary synchronous function"));
                    }
                    let actual = self.check_expr(arg, None);
                    if actual != Type::Int32x4 && !actual.is_error() {
                        self.error_code(module, arg.span, "E_SIMD_WIDE_SUM_TYPE",
                            format!("{name} requires a concrete int32x4 operand, found {actual}"));
                    }
                    if actual != Type::Int32x4 || !ordinary || self.diagnostics.len() != before {
                        return Some(Type::Error);
                    }
                    self.set_res(id, Res::Simd { op });
                    return Some(ret);
                }
                if op == SimdOp::SumFloat32 {
                    let [arg] = args else {
                        return Some(simple(self, args, params, Type::Error));
                    };
                    let before = self.diagnostics.len();
                    let ordinary = self.async_depth == 0 && !self.in_global_init;
                    if !ordinary {
                        self.error_code(module, span, "E_SIMD_F32_SUM_SCOPE",
                            format!("{name} requires an ordinary synchronous function"));
                    }
                    let actual = self.check_expr(arg, None);
                    if actual != Type::Float32x4 && !actual.is_error() {
                        self.error_code(module, arg.span, "E_SIMD_F32_SUM_TYPE",
                            format!("{name} requires a concrete float32x4 operand, found {actual}"));
                    }
                    if actual != Type::Float32x4 || !ordinary || self.diagnostics.len() != before {
                        return Some(Type::Error);
                    }
                    self.set_res(id, Res::Simd { op });
                    return Some(ret);
                }
                if op == SimdOp::MinFloat32 || op == SimdOp::MaxFloat32 {
                    let [arg] = args else {
                        return Some(simple(self, args, params, Type::Error));
                    };
                    let before = self.diagnostics.len();
                    let ordinary = self.async_depth == 0 && !self.in_global_init;
                    if !ordinary {
                        self.error_code(module, span, "E_SIMD_F32_MINMAX_SCOPE",
                            format!("{name} requires an ordinary synchronous function"));
                    }
                    let actual = self.check_expr(arg, None);
                    if actual != Type::Float32x4 && !actual.is_error() {
                        self.error_code(module, arg.span, "E_SIMD_F32_MINMAX_TYPE",
                            format!("{name} requires a concrete float32x4 operand, found {actual}"));
                    }
                    if actual != Type::Float32x4 || !ordinary || self.diagnostics.len() != before {
                        return Some(Type::Error);
                    }
                    self.set_res(id, Res::Simd { op });
                    return Some(ret);
                }
                if op.integer_mask_pipeline() {
                    if args.len() != params.len() {
                        return Some(simple(self, args, params, Type::Error));
                    }
                    let mut exact = self.async_depth == 0;
                    if !exact {
                        self.error_code(module, span, "E_SIMD_MASK_SCOPE",
                            format!("{name} requires ordinary synchronous execution"));
                    }
                    for (arg, expected) in args.iter().zip(params) {
                        let actual = self.check_expr(arg, None);
                        if &actual != expected {
                            exact = false;
                            if !actual.is_error() {
                                self.error_code(module, arg.span, "E_SIMD_MASK_TYPE",
                                    format!("{name} requires a concrete {expected} operand, found {actual}"));
                            }
                        }
                    }
                    if !exact {
                        return Some(Type::Error);
                    }
                    self.set_res(id, Res::Simd { op });
                    return Some(ret);
                }
                let ret = if op.memory().is_some() && args.len() == params.len() {
                    // The prefix forms returned above. Check the full-window
                    // buffer before contextual coercion for both lane classes.
                    let actual = self.check_expr(&args[0], None);
                    if actual != Type::Bytes && !actual.is_error() {
                        self.error_code(module, args[0].span, "E_SIMD_BUFFER", format!(
                            "type mismatch: `{name}` requires a concrete `bytes` buffer, found `{actual}`"
                        ));
                    }
                    // Keep ordinary contextual typing and lossless widening
                    // for signed scalars, not restoration from an erased slot.
                    self.check_expr_context(&args[1], Some(&params[1]), ExprContext::SimdFullWindowOffset);
                    if let Some(vector) = args.get(2) {
                        self.check_expr(vector, Some(&params[2]));
                    }
                    ret
                } else {
                    simple(self, args, params, ret)
                };
                self.set_res(id, Res::Simd { op });
                return Some(ret);
            }
            Err(SimdImmediateError::Lane(index)) => {
                self.error_code(module, index, "E_SIMD_LANE", format!("`{name}` requires an integer literal index in 0..3"));
                return Some(Type::Error);
            }
            Err(SimdImmediateError::ShiftCount(at)) => {
                self.error_code(module, at, "E_SIMD_SHIFT_COUNT",
                    format!("`{name}` requires an integer literal count in 0..=31"));
                return Some(Type::Error);
            }
            Ok(None) => {}
        }
        let mut result_combinator: Option<Res> = None;
        let mut option_combinator: Option<Res> = None;
        let ret = match name {
            "Io.Print" | "Io.Println" | "Io.Eprintln" => {
                if args.len() != 1 {
                    self.error(module, span, format!("`{}` expects one argument", name));
                }
                for arg in args {
                    let ty = self.check_expr(arg, None);
                    if ty == Type::Void {
                        self.error(module, arg.span, "cannot print a `void` value");
                    }
                }
                Type::Void
            }
            "Io.ReadLine" => simple(self, args, &[], Type::Str),
            "Io.ReadAllStdin" => simple(self, args, &[], Type::Str),
            "Io.ReadChunk" => simple(self, args, &[Type::Int(IntTy::I64)], Type::Bytes),
            "Io.Flush" => simple(self, args, &[], Type::Void),
            "Io.ReadBytes" => simple(
                self,
                args,
                &[Type::Any, Type::Int(IntTy::I64)],
                Type::Bytes,
            ),
            "Io.WriteBytes" => simple(
                self,
                args,
                &[Type::Any, Type::Bytes],
                Type::Int(IntTy::I64),
            ),
            "Bytes.New" => simple(self, args, &[Type::Int(IntTy::I64)], Type::Bytes),
            "Bytes.TryGrow" => {
                let [owner, length] = args else {
                    self.error_code(module, span, "E_BYTES_GROW_SITE", "expected Bytes.TryGrow(owner, length)");
                    return Some(Type::Error);
                };
                if self.in_global_init || self.async_depth != 0 {
                    self.error_code(module, span, "E_BYTES_GROW_SITE",
                        "byte growth requires a synchronous local binding");
                    return Some(Type::Error);
                }
                // A contextual conversion from any is not evidence of a byte owner.
                let ty = self.check_expr(owner, None);
                if ty != Type::Bytes || !matches!(&owner.kind, ExprKind::Ident(local)
                    if self.lookup_local(local).is_some_and(|v| !v.mutable))
                {
                    self.error_code(module, owner.span, "E_BYTES_GROW_OWNER",
                        "growth requires an immutable local owner from Bytes.New");
                    return Some(Type::Error);
                }
                let ty = self.check_expr(length, None);
                if !matches!(ty, Type::Int(IntTy::I32) | Type::LitInt(_))
                    || !(matches!(length.kind, ExprKind::Int(_))
                        || matches!(&length.kind, ExprKind::Ident(local) if self.is_local(local)))
                {
                    self.error_code(module, length.span, "E_BYTES_GROW_LENGTH",
                        "use an int32 local or integer literal for the new length");
                    return Some(Type::Error);
                }
                self.coerce(length, ty, &Type::Int(IntTy::I32));
                self.byte_growth_requests.push((id, module, span));
                Type::Bool
            }
            "Bytes.WithReadWindow" => return Some(self.check_window(id, args, span, window::Access::Read)),
            "Bytes.WithWriteWindow" => return Some(self.check_window(id, args, span, window::Access::Write)),
            "Bytes.IsValidUtf8" => {
                let [owner] = args else {
                    self.error_code(module, span, "E_UTF8_STATUS_OPERAND",
                        "expected Bytes.IsValidUtf8(owner)");
                    return Some(Type::Error);
                };
                let actual = self.check_expr(owner, None);
                if actual != Type::Bytes {
                    if !actual.is_error() {
                        self.error_code(module, owner.span, "E_UTF8_STATUS_OPERAND",
                            "UTF-8 status requires concrete owned bytes");
                    }
                    return Some(Type::Error);
                }
                Type::Bool
            }
            "Bytes.SnapshotUtf8Window" => {
                let [owner, start, end] = args else {
                    self.error_code(module, span, "E_UTF8_SNAPSHOT_OPERAND",
                        "expected Bytes.SnapshotUtf8Window(owner, start, end)");
                    return Some(Type::Error);
                };
                // Check without a contextual hint: a view or erased slot is
                // not proof of the concrete owner accepted by this operation.
                let actual = self.check_expr(owner, None);
                let mut valid = actual == Type::Bytes;
                if !valid && !actual.is_error() {
                    self.error_code(module, owner.span, "E_UTF8_SNAPSHOT_OPERAND",
                        "a UTF-8 snapshot window requires a concrete byte[] owner");
                }
                let signed = Type::Int(IntTy::I64);
                for bound in [start, end] {
                    let actual = self.check_expr(bound, None);
                    if matches!(actual, Type::Int(_) | Type::LitInt(_)) {
                        valid &= !self.coerce(bound, actual, &signed).is_error();
                    } else {
                        valid = false;
                        if !actual.is_error() {
                            self.error_code(module, bound.span, "E_UTF8_SNAPSHOT_OPERAND",
                                "a UTF-8 snapshot window requires signed integer bounds");
                        }
                    }
                }
                if valid { Type::Str } else { Type::Error }
            }
            "Bytes.FromString" => simple(self, args, &[Type::Str], Type::Bytes),
            "Bytes.TryGetOption" => simple(
                self,
                args,
                &[Type::Bytes, Type::Int(IntTy::I64)],
                InlineSum::Option(SumPayload::Unsigned(SumWidth::W8)).ty(),
            ),
            "Crypto.HexDecodeBytes" => simple(self, args, &[Type::Str], Type::Bytes),
            "Crypto.HexEncode" => {
                if args.len() != 1 {
                    self.error(module, span, "`Crypto.HexEncode` expects one argument");
                }
                for arg in args {
                    let ty = self.check_expr(arg, None);
                    if !matches!(ty, Type::Str | Type::Bytes | Type::MemView | Type::Error) {
                        self.error(module, arg.span, format!(
                            "`Crypto.HexEncode` expects string, byte[] or memview, found `{ty}`"
                        ));
                    }
                }
                Type::Str
            }
            Fma32::NAME => {
                let before = self.diagnostics.len();
                let Ok(args) = <&[Expr; 3]>::try_from(args) else {
                    simple(self, args, &[Fma32::ty(), Fma32::ty(), Fma32::ty()], Type::Error);
                    return Some(Type::Error);
                };
                let ty = Fma32::ty();
                // Legacy erased parameters can coerce to any ordinary scalar.
                // This intrinsic needs three concrete binary32 carriers. Only
                // a numeric literal (possibly negated) receives a width hint.
                if !self.generic_params.is_empty() {
                    self.error_code(module, span, "E_FMA32_OPERAND",
                        "Math.Fma32 requires a concrete binary32 body, not an unresolved generic body");
                }
                for arg in args {
                    let literal = {
                        let mut leaf = arg;
                        while let ExprKind::Unary { op: UnOp::Neg, expr } = &leaf.kind {
                            leaf = expr;
                        }
                        matches!(&leaf.kind, ExprKind::Int(_) | ExprKind::Float(_))
                    };
                    let actual = self.check_expr(arg, literal.then_some(&ty));
                    if actual != ty && !actual.is_error() {
                        self.error_code(module, arg.span, "E_FMA32_OPERAND",
                            format!("Math.Fma32 expected a concrete float32 operand, found {actual}"));
                    }
                }
                if self.diagnostics.len() != before {
                    return Some(Type::Error);
                }
                self.set_res(id, Res::Fma32 { op: Fma32::new(id, args) });
                return Some(ty);
            }
            "Math.ShiftLeft" | "Math.ShiftRight" => {
                return Some(self.check_integer_shift(id, name, args, span));
            }
            "Math.Float64ToBits" => simple(
                self,
                args,
                &[Type::Float(FloatTy::F64)],
                Type::UInt(crate::types::UIntTy::U64),
            ),
            "Math.Float64FromBits" => simple(
                self,
                args,
                &[Type::UInt(crate::types::UIntTy::U64)],
                Type::Float(FloatTy::F64),
            ),
            "Math.Float32ToBits" => simple(
                self,
                args,
                &[Type::Float(FloatTy::F32)],
                Type::UInt(crate::types::UIntTy::U32),
            ),
            "Math.Float32FromBits" => simple(
                self,
                args,
                &[Type::UInt(crate::types::UIntTy::U32)],
                Type::Float(FloatTy::F32),
            ),
            "Math.Abs" | "Math.Sqrt" | "Math.Floor" | "Math.Ceil" | "Math.Round" | "Math.Sin"
            | "Math.Cos" | "Math.Tan" | "Math.Log" | "Math.Exp" => simple(
                self,
                args,
                &[Type::Float(FloatTy::F64)],
                Type::Float(FloatTy::F64),
            ),
            "Math.Atan2" | "Math.Pow" | "Math.Min" | "Math.Max" => simple(
                self,
                args,
                &[Type::Float(FloatTy::F64), Type::Float(FloatTy::F64)],
                Type::Float(FloatTy::F64),
            ),
            "Math.Iabs" | "Math.Imin" | "Math.Imax" => {
                let params = if name == "Math.Iabs" {
                    vec![Type::Int(IntTy::I64)]
                } else {
                    vec![Type::Int(IntTy::I64), Type::Int(IntTy::I64)]
                };
                simple(self, args, &params, Type::Int(IntTy::I64))
            }
            "Math.Pi" | "Math.Random" => simple(self, args, &[], Type::Float(FloatTy::F64)),
            "Time.NowMs" => simple(self, args, &[], Type::Int(IntTy::I64)),
            "Time.NowUs" => simple(self, args, &[], Type::Int(IntTy::I64)),
            "Time.SleepMs" => simple(self, args, &[Type::Int(IntTy::I32)], Type::Void),
            "Thread.Id" | "Thread.AvailableParallelism" => {
                simple(self, args, &[], Type::Int(IntTy::I64))
            }
            "Thread.YieldNow" => simple(self, args, &[], Type::Void),
            "Channel.Create" | "Channel.Buffered" | "Channel.Rendezvous" => simple(
                self,
                args,
                &[Type::Int(IntTy::I32)],
                Type::Channel(Box::new(Type::Error)),
            ),
            "Channel.Unlimited" => simple(
                self,
                args,
                &[],
                Type::Channel(Box::new(Type::Error)),
            ),
            "Channel.Select" => {
                if self.in_global_init {
                    self.error_code(module, span, "E_CHANNEL_SELECT_PAIR",
                        "Channel.Select cannot wait in a global initializer");
                }
                match crate::ir::ChannelSelectPair::operands(args) {
                    Ok(pair) => {
                        // This syntactic pair is not a general array value;
                        // retain both payload proofs without contextual erasure.
                        let left = self.check_expr(pair.left, None);
                        self.check_expr(pair.right, None);
                        self.set_type(args[0].id, Type::Array(Box::new(left)));
                        if let Err(reason) = crate::ir::ChannelSelectPair::bind(args, &self.types) {
                            self.error_code(module, span, "E_CHANNEL_SELECT_PAIR", reason);
                        }
                    }
                    Err(reason) => {
                        for arg in args {
                            self.check_expr(arg, None);
                        }
                        self.error_code(module, span, "E_CHANNEL_SELECT_PAIR", reason);
                    }
                }
                Type::Int(IntTy::I32)
            }
            "Task.Launch" => {
                if args.is_empty() {
                    self.error(module, span, "`task.launch` expects a function and optional args");
                }
                self.check_ordinary_task_capture_literals(args, 0);
                self.check_task_capture_safety(module, &args[1..]);
                self.reject_explicit_task_target(args.first());
                self.note_task_leaf(id, args, CheckedTaskLeafLink::Unlinked);
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                self.note_arc_task_handoff(id, args);
                Type::Task
            }
            "Task.AfterMs" => {
                let issue = "E_TASK_DEADLINE";
                if self.in_global_init {
                    self.error_code(module, span, issue,
                        "Task.AfterMs is only allowed directly inside ordinary non-initializer functions");
                } else if self.async_depth > 0 {
                    self.deferred_async_deadlines.push((id, module, span));
                }
                if let [arg] = args {
                    // Check without a coercion target: erased/wider values must
                    // not acquire an int32 type from the builtin signature.
                    let actual = self.check_expr(arg, None);
                    let want = Type::Int(IntTy::I32);
                    if settle_literal(actual.clone()) == want {
                        let known = match (&actual, &self.resolutions[arg.id as usize]) {
                            (Type::LitInt(ms), _) => Some(*ms),
                            (_, Res::Compute { op })
                                if op.integer == Some(crate::ir::Integer::Signed(IntTy::I32)) =>
                            {
                                if let crate::ir::Code::Constant(bits) = op.code {
                                    Some(IntTy::I32.wrap(bits))
                                } else {
                                    None
                                }
                            }
                            _ => None,
                        };
                        if known.is_some_and(|ms| crate::ir::task_delay_ms(ms).is_none()) {
                            self.error_code(module, arg.span, "E_TASK_DEADLINE_RANGE",
                                "Task.AfterMs constant delay must be between 0 and 60000 milliseconds");
                        }
                        self.set_type(arg.id, want);
                    } else if !actual.is_error() {
                        self.error_code(module, arg.span, issue,
                            format!("Task.AfterMs requires a concrete int32 duration, found {actual}"));
                    }
                } else {
                    for arg in args {
                        self.check_expr(arg, None);
                    }
                    self.error_code(module, span, issue, "Task.AfterMs expects one int32 duration");
                }
                Type::Task
            }
            "Task.DeadlineFailureCode" => {
                if args.len() != 1 {
                    self.error_code(module, span, "E_TASK_DEADLINE",
                        "Task.DeadlineFailureCode expects one Task");
                }
                for arg in args {
                    let ty = self.check_expr(arg, None);
                    if ty != Type::Task && !ty.is_error() {
                        self.error_code(module, arg.span, "E_TASK_DEADLINE",
                            "Task.DeadlineFailureCode requires a concrete Task handle");
                    }
                }
                Type::Int(IntTy::I32)
            }
            "Task.LaunchResumable" => {
                let issue = "E_TASK_RESUME_UNPROVEN";
                if self.in_global_init {
                    self.error_code(module, span, issue, "Task.LaunchResumable cannot run in a global initializer");
                }
                if let Some((target, captures)) = args.split_first() {
                    self.check_expr_context(target, None, ExprContext::ResumableTarget);
                    let named = match self.resolutions.get(target.id as usize) {
                        Some(Res::FnRef { module, name }) =>
                            self.functions.get(&format!("m{module}::{name}")).cloned(),
                        _ => None,
                    };
                    if let Some(worker) = named.filter(|f| !f.is_extern
                        && AsyncResult::of(f) == Some(AsyncResult::Unit)
                        && f.type_params.is_empty() && f.take_params.is_empty()
                        && f.mutable_params.is_empty())
                    {
                        self.check_call_args(&worker, captures, span);
                        for (capture, (_, ty)) in captures.iter().zip(&worker.params) {
                            if crate::ir::ContinuationPlan::slot(ty).is_none()
                                || !crate::ir::ContinuationPlan::pure_capture(
                                    capture, &self.resolutions[capture.id as usize])
                            {
                                self.error_code(module, capture.span, issue,
                                    format!("unsupported resumable capture: expected a local or scalar literal compatible with {ty}"));
                            }
                        }
                        self.resume_target_operands.insert(target.id);
                        self.resume_roots.push(crate::scoped_failure::Root {
                            module, span, target: worker.key, resume_sites: Vec::new(),
                        });
                    } else {
                        self.error_code(module, target.span, issue,
                            "Task.LaunchResumable requires a named non-generic async Wang worker returning void without take parameters");
                        for capture in captures { self.check_expr(capture, None); }
                    }
                } else {
                    self.error_code(module, span, issue, "Task.LaunchResumable expects a named worker and captures");
                }
                Type::Task
            }
            "Task.LaunchScoped" | "Task.LaunchFallible" => {
                if let Some((target, workers)) = args.split_first() {
                    self.check_expr(target, None);
                    let function = match self.resolutions.get(target.id as usize) {
                        Some(Res::FnRef { module, name }) => {
                            self.functions.get(&format!("m{module}::{name}")).cloned()
                        }
                        _ => None,
                    };
                    if let Some(function) = function.filter(|f| {
                        !f.is_extern && !f.is_async && f.type_params.is_empty() && f.ret == Type::Void
                    }) {
                        self.check_call_args(&function, workers, span);
                        if name == "Task.LaunchFallible" {
                            self.failure_roots.push(crate::scoped_failure::Root {
                                module, span, target: function.key, resume_sites: Vec::new(),
                            });
                        } else {
                            self.note_task_leaf(id, args, CheckedTaskLeafLink::Linked);
                        }
                    } else {
                        self.error(module, target.span, format!("`{name}` requires a named synchronous non-generic Wang function returning void"));
                        for argument in workers {
                            self.check_expr(argument, None);
                        }
                    }
                    self.check_task_capture_safety(module, workers);
                    if workers.len() > 4 {
                        self.error(module, span, format!("`{name}` supports at most four arguments"));
                    }
                } else {
                    self.error(module, span, format!("`{name}` expects a function and optional args"));
                }
                Type::Task
            }
            "Task.LaunchWith" => {
                if args.len() < 2 {
                    self.error(
                        module,
                        span,
                        "`task.launch_with` expects a cancellation token, a function and optional args",
                    );
                }
                self.check_ordinary_task_capture_literals(args, 1);
                self.check_task_capture_safety(module, &args[2..]);
                self.reject_explicit_task_target(args.get(1));
                Type::Task
            }
            "Task.Cancel" => simple(self, args, &[Type::Task], Type::Bool),
            "Task.Join" => simple(self, args, &[Type::Task], Type::Bool),
            "Task.IsDone" => simple(self, args, &[Type::Task], Type::Bool),
            "Task.IsCancelled" => simple(self, args, &[Type::Task], Type::Bool),
            "Cancel.Token" | "Cancellation.Token" => simple(self, args, &[], Type::Cancellation),
            "Cancel.Cancel" | "Cancellation.Cancel" => {
                simple(self, args, &[Type::Cancellation], Type::Void)
            }
            "Cancel.IsCancelled" | "Cancellation.IsCancelled" => {
                simple(self, args, &[Type::Cancellation], Type::Bool)
            }
            "Random.Int" => simple(
                self,
                args,
                &[Type::Int(IntTy::I32), Type::Int(IntTy::I32)],
                Type::Int(IntTy::I32),
            ),
            "Random.Float" => simple(self, args, &[], Type::Float(FloatTy::F64)),
            "Len" => {
                if args.len() != 1 {
                    self.error(module, span, "`len` expects one argument");
                }
                if let Some(arg) = args.first() {
                    let ty = self.check_expr(arg, None);
                    match ty {
                        Type::Str | Type::Array(_) | Type::List(_) | Type::Map(_, _) => {}
                        Type::Set(_) | Type::Queue(_) | Type::Json => {}
                        other if !other.is_error() => self.error(
                            module,
                            arg.span,
                            format!("`len` expects a string, array or json, found `{}`", other),
                        ),
                        _ => {}
                    }
                }
                Type::Int(IntTy::I32)
            }
            "ToString" => {
                if args.len() != 1 {
                    self.error(module, span, "`to_string` expects one argument");
                }
                for arg in args {
                    self.check_expr(arg, None);
                }
                Type::Str
            }
            "ParseI32" => simple(self, args, &[Type::Str], Type::Int(IntTy::I32)),
            "ParseI64" => simple(self, args, &[Type::Str], Type::Int(IntTy::I64)),
            "ParseF64" => simple(self, args, &[Type::Str], Type::Float(FloatTy::F64)),
            "Panic" => simple(self, args, &[Type::Str], Type::Void),
            "Assert" => simple(self, args, &[Type::Bool], Type::Void),
            "AssertEq" | "AssertNe" => {
                if args.len() != 2 {
                    self.error(module, span, "`assert_eq` expects two arguments");
                }
                if let [left, right, ..] = args {
                    let (lt, rt) = self.check_numeric_operands(left, right, None);
                    if !lt.is_error()
                        && !rt.is_error()
                        && lt != rt
                        && !(lt.is_numeric() && rt.is_numeric())
                    {
                        self.error(
                            module,
                            span,
                            format!("cannot compare `{}` with `{}`", lt, rt),
                        );
                    }
                } else if let Some(arg) = args.first() {
                    self.check_expr(arg, None);
                }
                Type::Void
            }
            "Reflect.TypeOf" => {
                if args.len() != 1 {
                    self.error(module, span, "`reflect.type_of` expects one argument");
                }
                for arg in args {
                    self.check_expr(arg, None);
                }
                Type::Str
            }
            "Reflect.IsType" => {
                let result = simple(self, args, &[Type::Any, Type::Str], Type::Bool);
                if let [_, target] = args {
                    if let Some(name) = crate::reflection::literal(target) {
                        if let Err(message) = crate::reflection::type_probe::resolve(
                            &name, &self.structs, &self.interfaces,
                        ) {
                            self.error_code(module, target.span, "E_REFLECT_AMBIGUOUS_TYPE", message);
                        }
                    }
                }
                result
            }
            "Reflect.Kind" | "Reflect.Annotations" | "Reflect.Has" | "Reflect.Get"
            | "Reflect.Fields" | "Reflect.FieldType" | "Reflect.FieldAnnotations" | "Reflect.FieldGet" => {
                let (arity, ret) = match name {
                    "Reflect.Kind" => (1, Type::Str),
                    "Reflect.Has" => (2, Type::Bool),
                    "Reflect.Get" => (3, Type::Str),
                    "Reflect.Annotations" | "Reflect.Fields" => (1, Type::Array(Box::new(Type::Str))),
                    "Reflect.FieldAnnotations" => (2, Type::Array(Box::new(Type::Str))),
                    "Reflect.FieldType" => (2, Type::Str),
                    _ => (4, Type::Str),
                };
                let result = simple(self, args, &[Type::Str, Type::Str, Type::Str, Type::Str][..arity], ret);
                if args.len() == arity {
                    if let Some(target) = crate::reflection::literal(&args[0]) {
                        if !crate::reflection::field_target::unambiguous(&target, self.structs.values()) {
                            self.error_code(module, args[0].span, "E_REFLECT_AMBIGUOUS_TYPE",
                                format!("ambiguous class name `{target}` in {name}"));
                        }
                    }
                }
                result
            }
            "Reflect.New" => {
                use crate::reflection::{literal, ConstructorError, DefaultConstructor};
                if let Some(arg) = args.first() {
                    if let Some(target) = literal(arg) {
                        match DefaultConstructor::resolve(&target, self.structs.values()) {
                            Ok(_) => {}
                            Err(err @ ConstructorError::UnknownClass(_)) => self.error_code(
                                module, arg.span, "E_REFLECT_UNKNOWN_TYPE", err.to_string(),
                            ),
                            Err(err @ ConstructorError::AmbiguousClass(_)) => self.error_code(
                                module, arg.span, "E_REFLECT_AMBIGUOUS_TYPE", err.to_string(),
                            ),
                            Err(err @ ConstructorError::ValueStruct) => {
                                self.error(module, arg.span, err.to_string());
                            }
                            Err(err) => self.error_code(
                                module, arg.span, "E_REFLECT_INIT_REQUIRED", err.to_string(),
                            ),
                        }
                    }
                }
                simple(self, args, &[Type::Str], Type::Any)
            }
            "Reflect.FieldSet" => {
                use crate::reflection::{literal, FieldWrite, FieldWriteSlot};
                if let [receiver, field, value] = args {
                    let receiver_ty = self.check_expr(receiver, None);
                    self.check_expr(field, Some(&Type::Str));
                    let slot = match &receiver_ty {
                        Type::Struct(key) => self.lookup_struct(key)
                            .and_then(|definition| FieldWrite::resolve(definition, &literal(field)?))
                            .map(|plan| plan.slot),
                        _ => None,
                    };
                    match slot {
                        Some(FieldWriteSlot::Writable { ty, .. }) => {
                            let ty = ty.clone();
                            if ty == Type::Ptr || (!self.generic_params.is_empty() && ty != Type::Any) {
                                self.error_code(module, value.span, "E_REFLECT_FIELD_WRITE",
                                    "this reflected write requires a concrete Wang field value; use a typed field assignment");
                            }
                            self.check_expr(value, Some(&ty));
                        }
                        Some(FieldWriteSlot::ExplicitOnly(name)) => {
                            let message = FieldWrite::explicit_only_error(name);
                            self.error_code(module, field.span, "E_REFLECT_FIELD_WRITE", message);
                            // Check nested source without asking it to erase its value.
                            self.check_expr(value, None);
                        }
                        Some(FieldWriteSlot::Readonly(name)) => {
                            let message = format!("field `{name}` is readonly");
                            self.error(module, field.span, message);
                            self.check_expr(value, Some(&Type::Any));
                        }
                        Some(FieldWriteSlot::Missing) => {
                            self.check_expr(value, Some(&Type::Any));
                        }
                        None => {
                            // Keep legacy erased/dynamic dispatch unchanged. Only a proved
                            // concrete class and literal field gets the typed write plan.
                            // An unchecked reflective write cannot certify that
                            // a native scalar slot still has its declared type.
                            self.class_equality_unchecked_write = true;
                            self.coerce(receiver, receiver_ty, &Type::Any);
                            self.check_expr(value, Some(&Type::Any));
                        }
                    }
                    Type::Bool
                } else {
                    simple(self, args, &[Type::Any, Type::Str, Type::Any], Type::Bool)
                }
            }
            "Fs.ReadToString" => simple(self, args, &[Type::Str], Type::Str),
            "Fs.WriteString" => simple(self, args, &[Type::Str, Type::Str], Type::Void),
            "Fs.Exists" => simple(self, args, &[Type::Str], Type::Bool),
            "Fs.Remove" => simple(self, args, &[Type::Str], Type::Void),
            "Fs.CreateDirAll" => simple(self, args, &[Type::Str], Type::Void),
            "Fs.ListDir" => simple(self, args, &[Type::Str], Type::Array(Box::new(Type::Str))),
            "Fs.Cwd" => simple(self, args, &[], Type::Str),
            "Fs.Canonicalize" => simple(self, args, &[Type::Str], Type::Str),
            "Os.Getenv" => simple(self, args, &[Type::Str], Type::Str),
            "Os.Args" => simple(self, args, &[], Type::Array(Box::new(Type::Str))),
            "Os.Platform" => simple(self, args, &[], Type::Str),
            "Net.TcpListen" | "Net.TcpConnect" | "Net.UdpBind" => {
                simple(self, args, &[Type::Str], Type::Int(IntTy::I64))
            }
            "Net.TryTcpConnect" => simple(
                self,
                args,
                &[Type::Str],
                Type::InlineSum(InlineSum::Result(
                    SumPayload::Bool,
                    SumPayload::Signed(SumWidth::W32),
                )),
            ),
            "Net.TryTcpExchange" => simple(
                self,
                args,
                &[Type::Str, Type::Str],
                Type::InlineSum(InlineSum::Result(
                    SumPayload::OwnedStr,
                    SumPayload::Signed(SumWidth::W32),
                )),
            ),
            "Net.TryTcpSend" => simple(
                self,
                args,
                &[Type::Int(IntTy::I64), Type::Str],
                Type::InlineSum(InlineSum::Result(
                    SumPayload::Signed(SumWidth::W32),
                    SumPayload::Signed(SumWidth::W32),
                )),
            ),
            "Net.TryTcpRecv" => simple(
                self,
                args,
                &[Type::Int(IntTy::I64), Type::Int(IntTy::I32)],
                Type::InlineSum(InlineSum::Result(
                    SumPayload::OwnedStr,
                    SumPayload::Signed(SumWidth::W32),
                )),
            ),
            "Net.TcpAccept" => simple(self, args, &[Type::Int(IntTy::I64)], Type::Int(IntTy::I64)),
            "Net.TcpSend" | "Net.TcpSendHex" | "Net.UdpSend" => {
                let params = if name == "Net.UdpSend" {
                    vec![Type::Int(IntTy::I64), Type::Str, Type::Str]
                } else {
                    vec![Type::Int(IntTy::I64), Type::Str]
                };
                simple(self, args, &params, Type::Int(IntTy::I32))
            }
            "Net.TcpRecv" | "Net.TcpRecvHex" | "Net.UdpRecv" => simple(
                self,
                args,
                &[Type::Int(IntTy::I64), Type::Int(IntTy::I32)],
                Type::Str,
            ),
            "Net.Close" | "WebsocketDisconnect" => simple(self, args, &[Type::Int(IntTy::I64)], Type::Void),
            "Net.TcpSendBytes" => simple(
                self,
                args,
                &[Type::Int(IntTy::I64), Type::Any],
                Type::Int(IntTy::I32),
            ),
            "Net.TcpSendWindow" => {
                let [socket, owner, start, end] = args else {
                    self.error_code(module, span, "E_TCP_SEND_WINDOW_SITE",
                        "expected Net.TcpSendWindow(socket, owner, start, end)");
                    return Some(Type::Error);
                };
                if self.in_global_init || self.async_depth != 0 {
                    self.error_code(module, span, "E_TCP_SEND_WINDOW_SITE",
                        "a TCP send window requires a synchronous local binding");
                    return Some(Type::Error);
                }
                if !self.check_builtin_module("Net", span) || !self.check_builtin_module("Bytes", span) {
                    return Some(Type::Error);
                }
                let signed = Type::Int(IntTy::I64);
                let socket_type = self.check_expr(socket, None);
                if !matches!(socket_type, Type::Int(_) | Type::LitInt(_)) {
                    self.error_code(module, socket.span, "E_TCP_SEND_WINDOW_SITE", "use a signed TCP handle");
                    return Some(Type::Error);
                }
                self.coerce(socket, socket_type, &signed);
                if self.check_expr(owner, None) != Type::Bytes
                    || !matches!(&owner.kind, ExprKind::Ident(local)
                        if self.lookup_local(local).is_some_and(|v| !v.mutable && v.ty == Type::Bytes))
                {
                    self.error_code(module, owner.span, "E_TCP_SEND_WINDOW_OWNER",
                        "use the immutable local byte[] binding directly");
                    return Some(Type::Error);
                }
                for bound in [start, end] {
                    let ty = self.check_expr(bound, None);
                    if !matches!(ty, Type::Int(_) | Type::LitInt(_)) {
                        self.error_code(module, bound.span, "E_TCP_SEND_WINDOW_SITE",
                            "use signed integer bounds for a TCP send window");
                        return Some(Type::Error);
                    }
                    self.coerce(bound, ty, &signed);
                }
                self.tcp_send_window_requests.push((id, module, span));
                Type::Int(IntTy::I32)
            }
            "Net.TcpRecvInto" => {
                // Remember whether the direct receiver was concrete before the
                // legacy Any signature erases the expression's checked type.
                if let [_, owner, _, _] = args {
                    if matches!(&owner.kind, ExprKind::Ident(local)
                        if self.lookup_local(local).is_some_and(|v| !v.mutable && v.ty == Type::Bytes))
                    {
                        self.direct_tcp_receives.insert(id);
                    }
                }
                simple(self, args,
                    &[Type::Int(IntTy::I64), Type::Any, Type::Int(IntTy::I64), Type::Int(IntTy::I64)],
                    Type::Int(IntTy::I32))
            }
            "Net.UdpSendBytes" => simple(
                self,
                args,
                &[Type::Int(IntTy::I64), Type::Str, Type::Any],
                Type::Int(IntTy::I32),
            ),
            "Net.UdpRecvInto" => simple(
                self,
                args,
                &[Type::Int(IntTy::I64), Type::Any, Type::Int(IntTy::I64), Type::Int(IntTy::I64)],
                Type::Int(IntTy::I32),
            ),
            "Net.SetTimeout" => simple(
                self,
                args,
                &[Type::Int(IntTy::I64), Type::Int(IntTy::I32)],
                Type::Void,
            ),
            "Net.LocalAddr" | "Net.PeerAddr" => {
                simple(self, args, &[Type::Int(IntTy::I64)], Type::Str)
            }
            "WebsocketConnect" => simple(self, args, &[Type::Str], Type::Int(IntTy::I64)),
            "WebsocketListen" => simple(self, args, &[Type::Str], Type::Int(IntTy::I64)),
            "WebsocketAccept" => simple(self, args, &[Type::Int(IntTy::I64)], Type::Int(IntTy::I64)),
            "WebsocketSend" => simple(self, args, &[Type::Int(IntTy::I64), Type::Str], Type::Void),
            "WebsocketRecv" => simple(self, args, &[Type::Int(IntTy::I64)], Type::Str),
            "Sys.ServerBind" => simple(self, args, &[Type::Str], Type::Int(IntTy::I64)),
            "Sys.ServerStart" => simple(
                self,
                args,
                &[Type::Int(IntTy::I64), Type::Str],
                Type::Void,
            ),
            "Sys.ServerShutdown" => simple(
                self,
                args,
                &[Type::Int(IntTy::I64), Type::Int(IntTy::I64)],
                Type::Int(IntTy::I64),
            ),
            "Sys.ServerCount" => simple(
                self,
                args,
                &[Type::Int(IntTy::I64)],
                Type::Int(IntTy::I64),
            ),
            "Sys.ServerAddr" => simple(
                self,
                args,
                &[Type::Int(IntTy::I64)],
                Type::Str,
            ),
            "Sys.ServerFailures" => simple(
                self,
                args,
                &[Type::Int(IntTy::I64)],
                Type::Int(IntTy::I64),
            ),
            "Sys.ServerFrame" => simple(self, args, &[Type::Bytes], Type::Bytes),
            "Sys.ServerFrameLen" => simple(self, args, &[Type::Bytes], Type::Int(IntTy::I64)),
            "Sys.ServerPackI64" => simple(
                self,
                args,
                &[Type::Int(IntTy::I64), Type::Int(IntTy::I64)],
                Type::Bytes,
            ),
            "Sys.ServerUnpackI64" => simple(self, args, &[Type::Bytes], Type::Int(IntTy::I64)),
            "Sys.ClusterDiscover" | "Sys.ClusterHeartbeat" | "Sys.ClusterMembership" => {
                simple(self, args, &[], Type::Void)
            }
            "Log.Configure" => simple(
                self,
                args,
                &[
                    Type::Str,
                    Type::Str,
                    Type::Int(IntTy::I64),
                    Type::Int(IntTy::I64),
                ],
                Type::Void,
            ),
            "Log.SetLevel" => simple(self, args, &[Type::Str], Type::Void),
            "Log.SetFormat" => simple(self, args, &[Type::Str], Type::Void),
            "Log.SetAppender" => simple(self, args, &[Type::Str], Type::Void),
            "Log.SetLogger" => simple(self, args, &[Type::Str], Type::Void),
            "Log.SetMaxLines" => simple(
                self,
                args,
                &[Type::Int(IntTy::I64)],
                Type::Void,
            ),
            "Log.SetClock" => simple(self, args, &[Type::Int(IntTy::I64)], Type::Void),
            "Log.Level" => simple(self, args, &[], Type::Str),
            "Log.Flush" => simple(self, args, &[], Type::Void),
            "Log.Trace" | "Log.Debug" | "Log.Info" | "Log.Warn" | "Log.Error" => {
                // First argument is the `{}` template; the rest are placeholder
                // values of any type. Placeholder/argument count is validated
                // at runtime by the logger.
                if args.is_empty() {
                    self.error(module, span, "`log` level call requires a template string");
                } else {
                    self.check_expr(&args[0], Some(&Type::Str));
                    for arg in args.iter().skip(1) {
                        self.check_expr(arg, None);
                    }
                }
                Type::Void
            }
            "Log.InfoFields" => simple(self, args, &[Type::Str, Type::Json], Type::Void),
            "Log.Event" => simple(self, args, &[Type::Str, Type::Str, Type::Json], Type::Void),
            "Json.Order.New" => simple(
                self,
                args,
                &[],
                Type::Map(Box::new(Type::Str), Box::new(Type::Any)),
            ),
            "Json.Order.Parse" => simple(
                self,
                args,
                &[Type::Str],
                Type::Map(Box::new(Type::Str), Box::new(Type::Any)),
            ),
            "Json.Order.Set" => simple(self, args, &[Type::Any, Type::Str, Type::Any], Type::Void),
            "Json.Order.Get" => simple(self, args, &[Type::Any, Type::Str], Type::Any),
            "Json.Order.Has" => simple(self, args, &[Type::Any, Type::Str], Type::Bool),
            "Json.Order.Keys" => simple(self, args, &[Type::Any], Type::Array(Box::new(Type::Str))),
            "Json.Order.Remove" => simple(self, args, &[Type::Any, Type::Str], Type::Void),
            "Json.Order.Stringify" => simple(self, args, &[Type::Any], Type::Str),
            "Json.Order.AsI64" => simple(self, args, &[Type::Any], Type::Int(IntTy::I64)),
            "Json.Order.AsF64" => simple(self, args, &[Type::Any], Type::Float(FloatTy::F64)),
            "Json.Order.AsBool" => simple(self, args, &[Type::Any], Type::Bool),
            "Json.Order.AsString" => simple(self, args, &[Type::Any], Type::Str),
            "Json.Parse" => simple(self, args, &[Type::Str], Type::Json),
            "Json.Stringify" | "Json.Pretty" => simple(self, args, &[Type::Json], Type::Str),
            "Json.Get" => simple(self, args, &[Type::Json, Type::Str], Type::Json),
            "Json.AsString" => simple(self, args, &[Type::Json], Type::Str),
            "Json.AsI64" => simple(self, args, &[Type::Json], Type::Int(IntTy::I64)),
            "Json.AsF64" => simple(self, args, &[Type::Json], Type::Float(FloatTy::F64)),
            "Json.AsBool" => simple(self, args, &[Type::Json], Type::Bool),
            "Json.Type" => simple(self, args, &[Type::Json], Type::Str),
            "Json.Len" => simple(self, args, &[Type::Json], Type::Int(IntTy::I32)),
            "Json.Keys" => simple(self, args, &[Type::Json], Type::Array(Box::new(Type::Str))),
            "Json.Has" => simple(self, args, &[Type::Json, Type::Str], Type::Bool),
            "Json.Set" => simple(self, args, &[Type::Json, Type::Str, Type::Json], Type::Void),
            "Json.Remove" => simple(self, args, &[Type::Json, Type::Str], Type::Void),
            "Json.Push" => simple(self, args, &[Type::Json, Type::Json], Type::Void),
            "Json.Put" => simple(self, args, &[Type::Json, Type::Str, Type::Json], Type::Void),
            "Json.Array" | "Json.Object" | "Json.Null" => simple(self, args, &[], Type::Json),
            "Json.FromString" => simple(self, args, &[Type::Str], Type::Json),
            "Json.FromI64" => simple(self, args, &[Type::Int(IntTy::I64)], Type::Json),
            "Json.FromF64" => simple(self, args, &[Type::Float(FloatTy::F64)], Type::Json),
            "Json.FromBool" => simple(self, args, &[Type::Bool], Type::Json),
            "Yaml.Parse" => simple(self, args, &[Type::Str], Type::Json),
            "Yaml.Stringify" => simple(self, args, &[Type::Json], Type::Str),
            "List.New" => simple(self, args, &[], Type::List(Box::new(Type::Error))),
            "Map.New" => simple(
                self,
                args,
                &[],
                Type::Map(Box::new(Type::Error), Box::new(Type::Error)),
            ),
            "Set.New" => simple(self, args, &[], Type::Set(Box::new(Type::Error))),
            "Queue.New" => simple(self, args, &[], Type::Queue(Box::new(Type::Error))),
            "Rc.New" | "Arc.New" => {
                let payload = match args {
                    [arg] => settle_literal(self.check_slot_expr(arg, None)),
                    _ => simple(self, args, &[Type::Any], Type::Error),
                };
                if name == "Rc.New" {
                    Type::Rc(Box::new(payload))
                } else {
                    Type::Arc(Box::new(payload))
                }
            }
            "Arena.Begin" => simple(self, args, &[], Type::Arena),
            "Weak.New" => simple(self, args, &[], Type::Weak(Box::new(Type::Error))),
            "Uuid.New" | "Uuid.V7" => simple(self, args, &[], Type::Str),
            "Mock.Set" => simple(self, args, &[Type::Str, Type::Any], Type::Void),
            "Mock.Get" => simple(self, args, &[Type::Str], Type::Str),
            "Mock.GetI64" => simple(self, args, &[Type::Str], Type::Int(IntTy::I64)),
            "Mock.GetBool" => simple(self, args, &[Type::Str], Type::Bool),
            "Mock.Has" => simple(self, args, &[Type::Str], Type::Bool),
            "Mock.Clear" => simple(self, args, &[], Type::Void),
            "Crypto.Sha256"
            | "Crypto.Sha512"
            | "Crypto.Sha1"
            | "Crypto.Sha1Hex"
            | "Crypto.Sha256Hex"
            | "Crypto.Base64Encode"
            | "Crypto.Base64Decode"
            | "Crypto.HexDecode"
            | "Compress.GzipBase64"
            | "Compress.GunzipBase64"
            | "Compress.ZlibBase64"
            | "Compress.UnzlibBase64" => simple(self, args, &[Type::Str], Type::Str),
            "Crypto.HmacSha256" | "Crypto.HmacSha256Hex" => {
                simple(self, args, &[Type::Str, Type::Str], Type::Str)
            }
            "Crypto.Pbkdf2Sha256" | "Crypto.Pbkdf2Sha256Hex" => simple(
                self,
                args,
                &[Type::Str, Type::Str, Type::Int(IntTy::I64)],
                Type::Str,
            ),
            "Http.Method" | "Http.Path" | "Http.Query" => {
                simple(self, args, &[Type::Str], Type::Str)
            }
            "Http.Header" => simple(self, args, &[Type::Str, Type::Str], Type::Str),
            "Http.Response" => simple(
                self,
                args,
                &[Type::Int(IntTy::I64), Type::Str, Type::Str],
                Type::Str,
            ),
            "Net.HttpFetch" => {
                simple(self, args, &[Type::Str, Type::Any], Type::Json)
            }
            "Http.Get" => simple(self, args, &[Type::Str], Type::Json),
            "Http.Post" => simple(self, args, &[Type::Str, Type::Str], Type::Json),
            "Http.Serve" => simple(self, args, &[Type::Int(IntTy::I32), Type::Str], Type::Void),
            "Sys.FsReadByteBuf" => simple(self, args, &[Type::Str], Type::Bytes),
            "Sys.FsReadHexLimited" => {
                let expected = [Type::Str, Type::Int(IntTy::I64)];
                if args.len() != expected.len() {
                    simple(self, args, &expected, Type::Error)
                } else {
                    let mut valid = true;
                    for (index, (arg, ty)) in args.iter().zip(expected).enumerate() {
                        let actual = self.check_expr(arg, None);
                        if index == 1 && matches!(&actual, Type::LitInt(_)) {
                            valid &= !self.coerce(arg, actual, &ty).is_error();
                        } else if actual != ty {
                            if !actual.is_error() {
                                self.error_code(module, arg.span, "E_FS_READ_LIMIT_TYPE",
                                    "bounded file reads require a string path and signed int64 limit");
                            }
                            valid = false;
                        }
                    }
                    if valid { Type::Json } else { Type::Error }
                }
            }
            "Sys.FsWriteByteBufAtomic" => {
                let expected = [Type::Str, Type::Bytes];
                if args.len() != expected.len() {
                    simple(self, args, &expected, Type::Error)
                } else {
                    let mut valid = true;
                    for (arg, ty) in args.iter().zip(expected) {
                        let actual = self.check_expr(arg, None);
                        if actual != ty {
                            if !actual.is_error() {
                                self.error_code(module, arg.span, "E_FS_ATOMIC_BYTES_TYPE",
                                    "atomic byte writes require a string path and owned bytes");
                            }
                            valid = false;
                        }
                    }
                    if valid { Type::Json } else { Type::Error }
                }
            }
            "Sys.FsWriteByteBuf" => simple(
                self,
                args,
                &[Type::Str, Type::Bytes],
                Type::Json,
            ),
            "Ptr.Null" => simple(self, args, &[], Type::Ptr),
            "Ptr.Alloc" => simple(self, args, &[Type::Int(IntTy::I64)], Type::Ptr),
            "Ptr.Free" => simple(self, args, &[Type::Ptr], Type::Void),
            "Ptr.Add" => simple(self, args, &[Type::Ptr, Type::Int(IntTy::I64)], Type::Ptr),
            "Ptr.Cast" => simple(self, args, &[Type::Ptr], Type::Ptr),
            "Ptr.IsNull" => simple(self, args, &[Type::Ptr], Type::Bool),
            "Ptr.LoadI32" | "Ptr.LoadI64" | "Ptr.LoadU8" => simple(self, args, &[Type::Ptr], Type::Int(IntTy::I64)),
            "Ptr.LoadPtr" => simple(self, args, &[Type::Ptr], Type::Ptr),
            "Ptr.LoadF64" => simple(self, args, &[Type::Ptr], Type::Float(FloatTy::F64)),
            "Ptr.StoreI32" | "Ptr.StoreI64" | "Ptr.StorePtr" | "Ptr.StoreF64" => {
                // Keep the operand type for both signed-literal checking and
                // native ABI selection. Coercing to Any erased pointer vs integer.
                if args.len() != 2 {
                    self.error(module, span, format!("`{}` expects 2 argument(s), found {}", name, args.len()));
                }
                if let Some(address) = args.first() {
                    self.check_expr(address, Some(&Type::Ptr));
                }
                for value in args.iter().skip(1) {
                    self.check_expr(value, None);
                }
                Type::Void
            }
            "Ptr.Resolve" => simple(self, args, &[Type::Str, Type::Str], Type::Ptr),
            "Lib.Open" => simple(self, args, &[Type::Str], Type::Ptr),
            "Lib.Sym" => simple(self, args, &[Type::Ptr, Type::Str], Type::Ptr),
            "Lib.Close" => simple(self, args, &[Type::Ptr], Type::Void),
            "Ptr.ReadWide" => simple(self, args, &[Type::Ptr], Type::Str),
            "Ptr.ReadCstr" => simple(self, args, &[Type::Ptr], Type::Str),
            "Ptr.ToCstr" => simple(self, args, &[Type::Str], Type::Ptr),
            "Ptr.CallI32" | "Ptr.CallI64" | "Ptr.CallF64" | "Ptr.CallVoid" | "Ptr.CallPtr" => {
                if args.len() < 1 || args.len() > crate::ffi::MAX_ARGS + 1 {
                    self.error(
                        module,
                        span,
                        format!(
                            "`{}` expects 1 to {} arguments (fn ptr + up to {}), found {}",
                            name,
                            crate::ffi::MAX_ARGS + 1,
                            crate::ffi::MAX_ARGS,
                            args.len()
                        ),
                    );
                }
                if let Some(first) = args.first() {
                    self.check_expr(first, Some(&Type::Ptr));
                }
                for arg in args.iter().skip(1) {
                    self.check_expr(arg, None);
                }
                match name {
                    "Ptr.CallI32" | "Ptr.CallI64" => Type::Int(IntTy::I64),
                    "Ptr.CallF64" => Type::Float(FloatTy::F64),
                    "Ptr.CallPtr" => Type::Ptr,
                    _ => Type::Void,
                }
            }
            name if name == "Sys.SyncAtomI64New" || name == "Sys.SyncAtomBoolNew"
                || crate::ir::OrderedAtomicOp::from_builtin(name).is_some() =>
            {
                let ordered = crate::ir::OrderedAtomicOp::from_builtin(name);
                let expected: &[Type] = match name {
                    "Sys.SyncAtomI64New" => &[Type::Int(IntTy::I64)],
                    "Sys.SyncAtomBoolNew" => &[Type::Bool],
                    _ => ordered
                        .expect("resolved ordered atomic signature").signature(),
                };
                // The trailing memory order may be omitted; the backend then
                // defaults to sequentially consistent.
                let omitted_order = ordered.is_some() && args.len() == expected.len() - 1;
                if args.len() != expected.len() && !omitted_order {
                    self.error(module, span, format!(
                        "`{name}` expects {} arguments", expected.len()
                    ));
                }
                for (index, arg) in args.iter().enumerate() {
                    // Prove the raw carrier, without coercing erased types to
                    // the order string or the signed/bool atomic operands.
                    let actual = self.check_expr(arg, None);
                    if omitted_order && index == expected.len() - 1 {
                        continue;
                    }
                    let Some(ty) = expected.get(index) else { continue };
                    let valid = crate::ir::OrderedAtomicOp::accepts(ty, &actual);
                    if !valid && !actual.is_error() {
                        let message = if *ty == Type::Str {
                            format!("`{name}` requires a concrete `string` memory order, found `{actual}`")
                        } else {
                            format!("`{name}` expects `{ty}` for argument {}, found `{actual}`", index + 1)
                        };
                        self.error(module, arg.span, message);
                    }
                }
                Type::Json
            }
            name if name.starts_with("Runtime.") => {
                let known = matches!(name,
                    "Runtime.Version" | "Runtime.Platform" | "Runtime.Cpu" | "Runtime.Memory"
                    | "Runtime.Disks" | "Runtime.Gpus" | "Runtime.Info");
                if !known {
                    self.error(module, span, format!("builtin namespace `Runtime` has no function `{}`", &name[8..]));
                } else if !args.is_empty() {
                    self.error(module, span, format!("`{name}` expects no arguments, found {}", args.len()));
                }
                for arg in args { self.check_expr(arg, None); }
                if name == "Runtime.Version" { Type::Str } else { Type::Json }
            }
            name if name.starts_with("Sys.") => {
                for arg in args {
                    self.check_expr(arg, None);
                }
                Type::Json
            }
            name if name.starts_with("Result.") => {
                match name {
                    "Result.IsOk" | "Result.IsErr" => {
                        let [r] = args else {
                            self.error(module, span, format!("`{name}` expects one argument"));
                            for arg in args { self.check_expr(arg, None); }
                            return Some(Type::Error);
                        };
                        let actual = self.check_expr(r, None);
                        match actual {
                            Type::InlineSum(InlineSum::Result(..)) => Type::Bool,
                            _ if actual.is_error() => Type::Error,
                            _ => {
                                self.error(module, r.span, format!(
                                    "`{name}` expects a Result operand, found `{actual}`"
                                ));
                                Type::Error
                            }
                        }
                    }
                    "Result.UnwrapOr" => {
                        let [r, fallback] = args else {
                            self.error(module, span, format!("`{name}` expects two arguments"));
                            for arg in args { self.check_expr(arg, None); }
                            return Some(Type::Error);
                        };
                        let rt = self.check_expr(r, None);
                        let Type::InlineSum(InlineSum::Result(okp, _)) = rt else {
                            if !rt.is_error() {
                                self.error(module, r.span, format!(
                                    "`{name}` expects a Result operand, found `{rt}`"
                                ));
                            }
                            return Some(Type::Error);
                        };
                        let ft = self.check_expr(fallback, Some(&okp.ty()));
                        if ft.is_error() { Type::Error } else { okp.ty() }
                    }
                    "Result.ErrorOr" => {
                        let [r, fallback] = args else {
                            self.error(module, span, format!("`{name}` expects two arguments"));
                            for arg in args { self.check_expr(arg, None); }
                            return Some(Type::Error);
                        };
                        let rt = self.check_expr(r, None);
                        let Type::InlineSum(InlineSum::Result(_, errp)) = rt else {
                            if !rt.is_error() {
                                self.error(module, r.span, format!(
                                    "`{name}` expects a Result operand, found `{rt}`"
                                ));
                            }
                            return Some(Type::Error);
                        };
                        let ft = self.check_expr(fallback, Some(&errp.ty()));
                        if ft.is_error() { Type::Error } else { errp.ty() }
                    }
                    "Result.Map" | "Result.MapErr" | "Result.AndThen" | "Result.OrElse" => {
                        let [r, callback] = args else {
                            self.error(module, span, format!("`{name}` expects two arguments"));
                            for arg in args { self.check_expr(arg, None); }
                            return Some(Type::Error);
                        };
                        let rt = self.check_expr(r, None);
                        let Type::InlineSum(input @ InlineSum::Result(okp, errp)) = rt else {
                            if !rt.is_error() {
                                self.error(module, r.span, format!(
                                    "`{name}` expects a Result operand, found `{rt}`"
                                ));
                            }
                            return Some(Type::Error);
                        };
                        if input.has_owned_payload() {
                            self.error_code(module, span, "E_RESULT_COMBINATOR_OWNED",
                                format!("`{name}` currently requires scalar Result payloads; unwrap string/bytes payloads explicitly"));
                            return Some(Type::Error);
                        }
                        self.allow_result_fn_ref += 1;
                        let ct = self.check_expr(callback, None);
                        self.allow_result_fn_ref -= 1;
                        let Type::Fn(cparams, cret) = ct.clone() else {
                            self.error(module, callback.span, format!(
                                "`{name}` expects a named function reference, found `{ct}`"
                            ));
                            return Some(Type::Error);
                        };
                        let (arg_ty, want_ok) = match name {
                            "Result.Map" | "Result.AndThen" => (okp.ty(), okp.ty()),
                            _ => (errp.ty(), errp.ty()),
                        };
                        if cparams.len() != 1 || !assignable(&cparams[0], &arg_ty) {
                            self.error(module, callback.span, format!(
                                "`{name}` callback must take one `{arg_ty}` value"
                            ));
                            return Some(Type::Error);
                        }
                        let Some(Res::FnRef { module: cm, name: cn }) = self.resolutions.get(callback.id as usize).cloned() else {
                            self.error(module, callback.span, format!(
                                "`{name}` requires a named function reference callback"
                            ));
                            return Some(Type::Error);
                        };
                        let want_same = match name {
                            "Result.Map" | "Result.MapErr" => None,
                            "Result.AndThen" => Some((false, errp)),
                            _ => Some((true, okp)),
                        };
                        let layout = if let Some((same_ok, keep)) = want_same {
                            let Type::InlineSum(outer @ InlineSum::Result(o2, e2)) = *cret.clone() else {
                                self.error(module, callback.span, format!(
                                    "`{name}` callback must return a Result, found `{cret}`"
                                ));
                                return Some(Type::Error);
                            };
                            let same = if same_ok { o2 == keep } else { e2 == keep };
                            if !same {
                                let label = if same_ok { "Ok" } else { "Error" };
                                self.error(module, callback.span, format!(
                                    "`{name}` callback must preserve the input {label} payload type"
                                ));
                                return Some(Type::Error);
                            }
                            outer
                        } else {
                            let built = if name == "Result.Map" {
                                InlineSum::from_result_types(&cret, &errp.ty())
                            } else {
                                InlineSum::from_result_types(&okp.ty(), &cret)
                            };
                            let Some(layout) = built else {
                                self.error(module, callback.span, format!(
                                    "`{name}` callback returns unsupported Result payload `{cret}`"
                                ));
                                return Some(Type::Error);
                            };
                            layout
                        };
                        let _ = want_ok;
                        if layout.has_owned_payload() {
                            self.error_code(module, span, "E_RESULT_COMBINATOR_OWNED",
                                format!("`{name}` currently requires scalar Result payloads; unwrap string/bytes payloads explicitly"));
                            return Some(Type::Error);
                        }
                        result_combinator = Some(Res::ResultCombinator {
                            name: name.to_owned(), input, output: layout,
                            callback_module: cm, callback_name: cn,
                        });
                        Type::InlineSum(layout)
                    }
                    _ => {
                        self.error(module, span, format!("builtin namespace `Result` has no function `{}`", &name[7..]));
                        Type::Error
                    }
                }
            }
            name if name.starts_with("Option.") => {
                match name {
                    "Option.IsSome" | "Option.IsNone" => {
                        let [o] = args else {
                            self.error(module, span, format!("`{name}` expects one argument"));
                            for arg in args { self.check_expr(arg, None); }
                            return Some(Type::Error);
                        };
                        let actual = self.check_expr(o, None);
                        match actual {
                            Type::InlineSum(InlineSum::Option(_)) => Type::Bool,
                            _ if actual.is_error() => Type::Error,
                            _ => {
                                self.error(module, o.span, format!(
                                    "`{name}` expects a scalar Option operand, found `{actual}`"
                                ));
                                Type::Error
                            }
                        }
                    }
                    "Option.UnwrapOr" => {
                        let [o, fallback] = args else {
                            self.error(module, span, format!("`{name}` expects two arguments"));
                            for arg in args { self.check_expr(arg, None); }
                            return Some(Type::Error);
                        };
                        let ot = self.check_expr(o, None);
                        let Type::InlineSum(InlineSum::Option(payload)) = ot else {
                            if !ot.is_error() {
                                self.error(module, o.span, format!(
                                    "`{name}` expects a scalar Option operand, found `{ot}`"
                                ));
                            }
                            return Some(Type::Error);
                        };
                        let ft = self.check_expr(fallback, Some(&payload.ty()));
                        if ft.is_error() { Type::Error } else { payload.ty() }
                    }
                    "Option.Map" | "Option.AndThen" | "Option.OrElse" | "Option.Filter" => {
                        let [o, callback] = args else {
                            self.error(module, span, format!("`{name}` expects two arguments"));
                            for arg in args { self.check_expr(arg, None); }
                            return Some(Type::Error);
                        };
                        let ot = self.check_expr(o, None);
                        let Type::InlineSum(input @ InlineSum::Option(payload)) = ot else {
                            if !ot.is_error() {
                                self.error(module, o.span, format!(
                                    "`{name}` expects a scalar Option operand, found `{ot}`"
                                ));
                            }
                            return Some(Type::Error);
                        };
                        self.allow_result_fn_ref += 1;
                        let ct = self.check_expr(callback, None);
                        self.allow_result_fn_ref -= 1;
                        let Type::Fn(cparams, cret) = ct.clone() else {
                            self.error(module, callback.span, format!(
                                "`{name}` expects a named function reference, found `{ct}`"
                            ));
                            return Some(Type::Error);
                        };
                        let (params_ok, param_label) = match name {
                            "Option.OrElse" => (cparams.is_empty(), "no arguments"),
                            _ => (
                                cparams.len() == 1 && assignable(&cparams[0], &payload.ty()),
                                "one payload value",
                            ),
                        };
                        if !params_ok {
                            self.error(module, callback.span, format!(
                                "`{name}` callback must take {param_label}"
                            ));
                            return Some(Type::Error);
                        }
                        let Some(Res::FnRef { module: cm, name: cn }) = self.resolutions.get(callback.id as usize).cloned() else {
                            self.error(module, callback.span, format!(
                                "`{name}` requires a named function reference callback"
                            ));
                            return Some(Type::Error);
                        };
                        let output = match name {
                            "Option.Map" => {
                                let Some(mapped) = SumPayload::from_option_scalar(&cret) else {
                                    self.error(module, callback.span, format!(
                                        "`{name}` callback returns unsupported Option payload `{cret}`"
                                    ));
                                    return Some(Type::Error);
                                };
                                InlineSum::Option(mapped)
                            }
                            "Option.AndThen" => {
                                let Type::InlineSum(output @ InlineSum::Option(_)) = *cret.clone() else {
                                    self.error(module, callback.span, format!(
                                        "`{name}` callback must return a scalar Option, found `{cret}`"
                                    ));
                                    return Some(Type::Error);
                                };
                                output
                            }
                            "Option.Filter" => {
                                if *cret != Type::Bool {
                                    self.error(module, callback.span, format!(
                                        "`{name}` callback must return bool, found `{cret}`"
                                    ));
                                    return Some(Type::Error);
                                }
                                input
                            }
                            _ => {
                                if *cret != Type::InlineSum(input) {
                                    self.error(module, callback.span, format!(
                                        "`{name}` callback must return the input Option layout"
                                    ));
                                    return Some(Type::Error);
                                }
                                input
                            }
                        };
                        option_combinator = Some(Res::OptionCombinator {
                            name: name.to_owned(), input, output,
                            callback_module: cm, callback_name: cn,
                        });
                        Type::InlineSum(output)
                    }
                    _ => {
                        self.error(module, span, format!("builtin namespace `Option` has no function `{}`", &name[7..]));
                        Type::Error
                    }
                }
            }
            _ => return None,
        };
        if args.iter().filter_map(|arg| self.types.get(arg.id as usize))
            .any(generic_class::carries_instance_type)
        {
            return Some(self.reject_generic_class_use(span,
                "builtins cannot accept inferred generic class handles; use their concrete fields"));
        }
        if self.has_record_arg(args) {
            self.error(module, span, format!("`{name}` cannot accept a value struct; use its fields"));
        }
        if args.iter().filter_map(|arg| self.types.get(arg.id as usize))
            .any(|ty| ty.owns_rc_handle())
        {
            return Some(self.reject_sum(module, span, InlineSum::RcOptionI64, "builtin arguments; match the optional reference first"));
        }
        if args.iter().any(|arg| self.types.get(arg.id as usize) == Some(&Type::Float32x4)) {
            self.error(module, span, format!("`{name}` cannot accept `float32x4`; extract individual lanes"));
        } else if !matches!(name, "Io.Print" | "Io.Println" | "AssertEq" | "AssertNe")
            && self.has_vector_arg(args)
        {
            self.error(module, span, format!("`{name}` cannot accept SIMD vector arguments (`int32x4` or `float32x4`)"));
        }
        if let Some(res) = result_combinator.or(option_combinator) {
            self.set_res(id, res);
        } else {
            self.set_res(id, Res::Builtin { name: name.to_owned() });
        }
        Some(ret)
    }
}

#[cfg(test)]
#[test]
fn limited_file_read_requires_exact_arguments_without_io() {
    let check = |source: &str| {
        crate::driver::build_sources("main.wang", &[("main.wang".into(), source.into())])
    };
    let valid = check(r#"fn load(path: string, limit: int64) -> json {
        return Sys.FsReadHexLimited(path, limit); }
        fn main() { Sys.FsReadHexLimited("tiles", 44); }"#).unwrap();
    assert!(valid.referenced_capabilities().any(|name| name == "Sys"));
    for (path, limit) in [("any", "int64"), ("bytes", "int64"), ("string", "any"),
                          ("string", "int32"), ("string", "uint64")] {
        let source = format!("fn load(path: {path}, limit: {limit}) -> json {{
            return Sys.FsReadHexLimited(path, limit); }} fn main() {{}}");
        let errors = check(&source).err().unwrap();
        assert!(errors.iter().any(|error| error.code.as_deref() == Some("E_FS_READ_LIMIT_TYPE")), "{errors:?}");
    }
}

#[cfg(test)]
#[test]
fn atomic_bytes_requires_exact_arguments_without_io() {
    let check = |source: &str| {
        crate::driver::build_sources("main.wang", &[("main.wang".into(), source.into())])
    };
    let valid = check("fn write(path: string, payload: bytes) -> json {
        return Sys.FsWriteByteBufAtomic(path, payload); } fn main() {}").unwrap();
    assert!(valid.referenced_capabilities().any(|name| name == "Sys"));
    for payload in ["any", "memview", "string"] {
        let source = format!("fn write(path: string, payload: {payload}) -> json {{
            return Sys.FsWriteByteBufAtomic(path, payload); }} fn main() {{}}");
        let errors = check(&source).err().unwrap();
        assert!(errors.iter().any(|error| error.code.as_deref() == Some("E_FS_ATOMIC_BYTES_TYPE")), "{errors:?}");
    }
}

#[cfg(test)]
#[test]
fn packed_views_and_containers_reject_alias_write_escape_and_async_crossing() {
    let check = |source: &str| {
        crate::driver::build_sources("main.wang", &[("main.wang".into(), source.into())])
    };
    let reject = |source: &str, code: &str| {
        let errors = check(source).unwrap_err();
        assert!(errors.iter().any(|error| error.code.as_deref() == Some(code)),
            "{source}: {errors:?}");
    };
    // Owner cannot be erased, generic-boxed, passed, returned, rebound or doubled.
    reject("fn main() { let xs: PackedList<float32> = List.NewPackedFloat32(1); let y: any = xs; }",
        "E_PACKED_LIST_TYPE");
    reject("fn main() { let xs: PackedList<float32> = List.NewPackedFloat32(1); let y: List<float32> = xs; }",
        "E_PACKED_LIST_TYPE");
    reject("fn consume(v: any) {} fn main() { let xs: PackedList<float32> = List.NewPackedFloat32(1); consume(xs); }",
        "E_PACKED_LIST_USE");
    reject("fn f() -> any { let xs: PackedList<float32> = List.NewPackedFloat32(1); return xs; } fn main() {}",
        "E_PACKED_LIST_USE");
    reject("fn main() { let a: PackedList<float32> = List.NewPackedFloat32(1); let b: PackedList<float32> = List.NewPackedFloat32(1); let c: PackedList<float32> = List.NewPackedFloat32(1); }",
        "E_PACKED_LIST_CONTEXT");
    reject("fn main() { let xs: PackedList<float32> = List.NewPackedFloat32(1); var y = xs; }",
        "E_PACKED_LIST_CONTEXT");
    reject("async fn bad() { let xs: PackedList<float32> = List.NewPackedFloat32(1); } fn main() {}",
        "E_PACKED_LIST_CONTEXT");
    reject("fn main() { let xs: PackedList<float32> = List.NewPackedFloat32(1); let y: PackedList<int32> = xs; }",
        "E_PACKED_LIST_TYPE");
    // Read-only window rejects alias writes through itself or the owner alias.
    reject("fn main() { let xs: PackedList<float32> = List.NewPackedFloat32(1); { let r: PackedRead<float32> = xs.ReadSpan(0, 0); r.Set(0, 1.0); } }",
        "E_PACKED_READ_USE");
    reject("fn main() { let xs: PackedList<float32> = List.NewPackedFloat32(1); { let r: PackedRead<float32> = xs.ReadSpan(0, 0); let y: any = r; } }",
        "E_PACKED_READ_USE");
    reject("fn main() { let xs: PackedList<float32> = List.NewPackedFloat32(1); let a = xs; { let r: PackedRead<float32> = xs.ReadSpan(0, 0); a.Set(0, 1.0); } }",
        "E_PACKED_READ_LOAN");
    // Exclusive write window reserves the owner; the window itself stays a place.
    reject("fn main() { let xs: PackedList<float32> = List.NewPackedFloat32(1); { let w: PackedWrite<float32> = xs.WriteSpan(0, 0); let n = xs.Len(); } }",
        "E_PACKED_WRITE_LOAN");
    reject("fn main() { let xs: PackedList<float32> = List.NewPackedFloat32(1); { let w: PackedWrite<float32> = xs.WriteSpan(0, 0); let n = w.Capacity(); } }",
        "E_PACKED_WRITE_USE");
    // A lawful paired read/write check remains clean.
    check("fn main() {
        let left: PackedList<float32> = List.NewPackedFloat32(1);
        let right: PackedList<float32> = List.NewPackedFloat32(1);
        { let r: PackedRead<float32> = left.ReadSpan(0, 0);
          let w: PackedWrite<float32> = right.WriteSpan(0, 0);
          let both = r.Len() + w.Len(); }
    }").unwrap();
}

#[cfg(test)]
#[test]
fn general_memview_async_crossing_is_rejected_and_sync_copy_returns() {
    let check = |source: &str| {
        crate::driver::build_sources("main.wang", &[("main.wang".into(), source.into())])
    };
    let reject = |source: &str, code: &str| {
        let errors = check(source).unwrap_err();
        assert!(errors.iter().any(|error| error.code.as_deref() == Some(code)),
            "{source}: {errors:?}");
    };
    // An async function cannot borrow a memview parameter or return one.
    reject("async fn take(v: memview) -> int32 { return v.Get(0); } fn main() {}",
        "E_VIEW_ASYNC");
    reject("async fn make() -> memview { return b\"ab\".View(); } fn main() {}",
        "E_VIEW_ASYNC");
    // Healthy controls: a sync helper may return a copied bytes snapshot or a
    // memview over a borrowed parameter; an async scalar function stays clean.
    check("fn snapshot(b: bytes) -> bytes { return b.Slice(0, 1); }
           async fn step(n: int32) -> int32 { return n + 1; } fn main() {}").unwrap();
    check("fn read(v: memview) -> int32 { return v.Get(0); } fn main() {}").unwrap();
}

#[cfg(test)]
#[test]
fn local_derived_memview_escape_is_rejected() {
    let check = |source: &str| {
        crate::driver::build_sources("main.wang", &[("main.wang".into(), source.into())])
    };
    let reject = |source: &str| {
        let errors = check(source).unwrap_err();
        assert!(errors.iter().any(|error| error.code.as_deref() == Some("E_VIEW_ESCAPE")),
            "{source}: {errors:?}");
    };
    // A view over a literal temporary cannot leave the function body.
    reject("fn make() -> memview { return b\"ab\".View(); } fn main() {}");
    reject("fn make_sub() -> memview { return b\"abcd\".View().Sub(0, 2); } fn main() {}");
    // A view over a local bytes buffer is dropped with the local on return.
    reject("fn local() -> memview { let t = b\"abc\"; return t.View(); } fn main() {}");
    reject("fn local_sub() -> memview { let t = b\"abcd\"; return t.View().Sub(0, 2); } fn main() {}");
    // A raw view cannot be stored in a module-level global.
    reject("let g: memview = b\"abc\".View(); fn main() {}");

    // Allowed: identity return of a borrowed parameter view.
    check("fn read(v: memview) -> memview { return v; } fn main() {}").unwrap();
    // Allowed: a view over a function-owned bytes parameter.
    check("fn over_param(b: bytes) -> memview { return b.View(); } fn main() {}").unwrap();
    // Allowed: a global view over another global owner.
    check("let owner = b\"abc\"; let g: memview = owner.View(); fn main() {}").unwrap();
    // Allowed: an owned byte copy escapes freely.
    check("fn snapshot(b: bytes) -> bytes { return b.Slice(0, 2); } fn main() {}").unwrap();
}

fn type_has_erased_param(ty: &Type) -> bool {
    use Type::*;
    match ty {
        TypeParam => true,
        Array(inner) | List(inner) | Set(inner) | Queue(inner) | ReadOnlyList(inner)
        | ReadOnlySet(inner) | Channel(inner) | Rc(inner) | Arc(inner) | Weak(inner)
        | ArenaRef(inner) => type_has_erased_param(inner),
        Map(key, value) | ReadOnlyMap(key, value) => {
            type_has_erased_param(key) || type_has_erased_param(value)
        }
        Fn(params, ret) => type_has_erased_param(ret) || params.iter().any(type_has_erased_param),
        _ => false,
    }
}

fn type_has_infer_error(ty: &Type) -> bool {
    match ty {
        Type::List(inner) | Type::Set(inner) | Type::Queue(inner) | Type::Channel(inner) => {
            inner.is_error()
        }
        Type::Map(key, value) => key.is_error() || value.is_error(),
        Type::Array(inner) => type_has_infer_error(inner),
        _ => false,
    }
}

fn assignable(from: &Type, to: &Type) -> bool {
    use Type::*;
    match (from, to) {
        (a, b) if a == b => true,
        (a, b) if a.contains_payload_enum() || b.contains_payload_enum() => false,
        (GenericSlot { .. }, _) | (_, GenericSlot { .. }) => false,
        (a, b) if a.restores_erased_channel(b) || a.restores_erased_checked_identity(b) => false,
        (Int32x4 | Float32x4 | InlineSum(_), _) | (_, Int32x4 | Float32x4 | InlineSum(_)) => false,
        // `any` is a top type: values flow into it implicitly, but a downcast
        // needs an explicit checked `as`. Generic erasure is bidirectional
        // only outside the typed boundaries checked above.
        (Void, Any | TypeParam) => false,
        (_, Any) => true,
        (TypeParam, _) | (_, TypeParam) => true,
        (List(inner), ReadOnlyList(view)) | (Array(inner), ReadOnlyList(view)) => {
            assignable(inner, view)
        }
        (ReadOnlyList(inner), ReadOnlyList(view)) => assignable(inner, view),
        // Views share the original storage. Key lookup and GetOr must keep
        // the same representation; never widen a key or expose a mutable view.
        (Map(k, v), ReadOnlyMap(vk, vv)) => k == vk && v == vv,
        (Set(t), ReadOnlySet(view)) => t == view,
        (Rc(a), Rc(b)) | (Arc(a), Arc(b)) | (Weak(a), Weak(b)) => {
            assignable(a, b) || matches!(&**a, Type::Any)
        }
        // The referent is already stored; unlike a value, it cannot be
        // converted at an assignment site. Only erasure changes its type.
        (ArenaRef(_), ArenaRef(b)) => matches!(b.as_ref(), Any),
        (Int(a), Int(b)) => a.bits() <= b.bits(),
        (UInt(a), UInt(b)) => a.bits() <= b.bits(),
        (Float(FloatTy::F32), Float(FloatTy::F64)) => true,
        (LitInt(v), Int(t)) => *v >= t.min() && *v <= t.max(),
        (LitInt(v), UInt(t)) => *v >= 0 && *v as u64 <= t.max(),
        (LitInt(_), Float(_)) => true,
        (LitFloat(_), Float(_)) => true,
        // FFI zero-copy: `byte[]`/`memview` binds to a `ptr` parameter.
        (Bytes, Ptr) | (MemView, Ptr) => true,
        _ => false,
    }
}

fn castable(from: &Type, to: &Type) -> bool {
    if from.contains_payload_enum() || to.contains_payload_enum() {
        return false;
    }
    if from == to {
        return true;
    }
    if matches!(from, Type::GenericSlot { .. }) || matches!(to, Type::GenericSlot { .. }) {
        return false;
    }
    if from.contains_simd128() || to.contains_simd128() || from.contains_inline_sum() || to.contains_inline_sum() {
        return false;
    }
    // The runtime can check an erased arena handle, not its payload type.
    // Read from an erased reference and explicitly check the value instead.
    if matches!((from, to), (Type::Any | Type::TypeParam, Type::ArenaRef(inner))
        if !matches!(inner.as_ref(), Type::Any))
    {
        return false;
    }
    // Dynamic values do not carry an enum identity. Do not let an
    // arbitrary integer become a nominal variant via `any`.
    if matches!(to, Type::Enum(_)) {
        return false;
    }
    // An explicit cast is the only way out of `any`; it is checked at runtime.
    if matches!(from, Type::Any | Type::TypeParam) || matches!(to, Type::Any | Type::TypeParam) {
        return true;
    }
    if from.is_numeric() && to.is_numeric() {
        return true;
    }
    matches!(
        (from, to),
        (Type::Bool, Type::Int(_))
            | (Type::Bool, Type::UInt(_))
            | (Type::Int(_), Type::Bool)
            | (Type::UInt(_), Type::Bool)
    )
}

pub(crate) fn settle_literal(ty: Type) -> Type {
    match ty {
        Type::LitInt(v) => {
            if v >= i32::MIN as i64 && v <= i32::MAX as i64 {
                Type::Int(IntTy::I32)
            } else {
                Type::Int(IntTy::I64)
            }
        }
        Type::LitFloat(_) => Type::Float(FloatTy::F64),
        other => other,
    }
}

fn block_returns(block: &Block) -> bool {
    for stmt in &block.stmts {
        if stmt_returns(stmt) {
            return true;
        }
    }
    false
}

fn stmt_returns(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Return { .. } => true,
        Stmt::If {
            then_block,
            else_block: Some(else_block),
            ..
        } => block_returns(then_block) && block_returns(else_block),
        Stmt::Block(b) => block_returns(b),
        _ => false,
    }
}
