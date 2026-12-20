//! Conservative async boundary for raw byte views.
//! Exact same-module return proofs complement the visible-type check.

mod erased;

use super::{CheckedProject, Checker, FnDecl, FnDef, Res, Span, StructDef, Type};
use crate::ast::{Expr, ExprId, ExprKind};
use crate::source::Diagnostic;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Boundary {
    signatures: Vec<Signature>,
    classes: HashSet<String>,
    opaque_constructor_classes: HashSet<String>,
    check_erasure: bool,
    pre_erasure: erased::PreErasure,
    async_erased_calls: Vec<(usize, Span, ExprId)>,
    async_operands: Vec<(usize, Span, ExprId)>,
}

// Keep declaration order and annotation locations, not duplicate type trees.
struct Signature {
    key: String,
    params: Vec<Span>,
    result: Option<Span>,
}

impl Boundary {
    pub(super) fn note(&mut self, key: &str, decl: &FnDecl) {
        if decl.is_async {
            self.signatures.push(Signature {
                key: key.to_owned(),
                params: decl.params.iter().map(|p| p.ty.span).collect(),
                result: decl.ret.as_ref().map(|t| t.span),
            });
        }
    }

    pub(super) fn observe(
        &mut self, module: usize, expr: &Expr, actual: &Type, is_async: bool, alias: Option<ExprId>,
    ) {
        if !self.check_erasure {
            return;
        }
        if is_async {
            if matches!(expr.kind, ExprKind::Call { .. }) &&
                (erased::erases(actual) || erased::erased_array(actual) ||
                    matches!(actual, Type::Struct(key) if self.opaque_constructor_classes.contains(key)))
            {
                self.async_erased_calls.push((module, expr.span, expr.id));
            }
        } else {
            let opaque_class =
                matches!(actual, Type::Struct(key) if self.opaque_constructor_classes.contains(key));
            self.pre_erasure.observe(expr, actual, opaque_class, alias);
        }
    }

    pub(super) fn observe_constructor(
        &mut self, expr: &Expr, definition: &StructDef, types: &[Type], resolutions: &[Res],
    ) {
        if self.opaque_constructor_classes.contains(&definition.key) {
            self.pre_erasure.observe_constructor(expr, definition, types, resolutions);
        }
    }

    pub(super) fn has_operand_origin(&self, id: ExprId) -> bool {
        self.pre_erasure.has_operand_origin(id)
    }

    pub(super) fn check_erased(&self, project: &CheckedProject) -> Vec<Diagnostic> {
        let mut sites = self.async_erased_calls.clone();
        sites.sort_unstable_by_key(|&(module, span, id)| (module, span.start, span.end, id));
        sites.dedup_by_key(|site| site.2);
        let mut diagnostics: Vec<_> = sites.into_iter().filter_map(|(module, span, site)| {
            let carrier = self.pre_erasure.known_view_return(project, module, site)?;
            Some(Diagnostic::error_code(
                Some(project.modules[module].source.clone()), span, "E_VIEW_ASYNC",
                carrier.diagnostic(),
            ))
        }).collect();
        let mut operands = self.async_operands.clone();
        operands.sort_unstable_by_key(|&(module, span, id)| (module, span.start, span.end, id));
        operands.dedup_by_key(|site| site.2);
        diagnostics.extend(operands.into_iter().filter_map(|(module, span, operand)| {
            self.pre_erasure.proven_async_operand(project, module, operand).then(|| {
                Diagnostic::error_code(Some(project.modules[module].source.clone()), span,
                    "E_VIEW_ASYNC", "this async operand can carry a raw memview; pass a byte copy or scalar")
            })
        }));
        diagnostics
    }

    pub(super) fn carries(&self, ty: &Type) -> bool {
        visible(ty, &mut |key| self.classes.contains(key))
    }
}

// Recurse only through the finite structural type, never through a class.
// A function reference's signature is not a stored argument or result.
fn visible<'a>(ty: &'a Type, class: &mut impl FnMut(&'a str) -> bool) -> bool {
    use Type::*;
    match ty {
        MemView | PackedFloat32List | PackedFloat32Read | PackedFloat32Write
        | PackedInt32List | PackedInt32Read | PackedInt32Write
        | PackedUInt32List | PackedUInt32Read | PackedUInt32Write => true,
        Struct(key) => class(key),
        Array(t) | List(t) | Set(t) | Queue(t) | ReadOnlyList(t) | ReadOnlySet(t)
        | Channel(t) | Rc(t) | Arc(t) | Weak(t) | RcOption(t) | ArenaRef(t) => visible(t, class),
        Map(k, v) | ReadOnlyMap(k, v) => visible(k, class) || visible(v, class),
        Fn(_, _) | Any | TypeParam | GenericSlot { .. } | Ptr | Void | Bool | Int(_)
        | UInt(_) | Float(_) | Int32x4 | Float32x4 | LitInt(_) | LitFloat(_) | Str
        | Json | Bytes | InlineSum(_) | FixedFieldArray(_) | Arena | Task | TaskResult(_) | Cancellation
        | Enum(_) | PayloadEnum(_) | Error => false,
    }
}

// A class depends on the concrete field types it stores. Reverse these
// edges once: every seed and every predecessor joins the worklist at most
// once. A cycle without a raw seed stays unmarked, regardless of source order.
fn class_closure(definitions: &HashMap<String, StructDef>) -> HashSet<String> {
    let mut owners: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut marked = HashSet::new();
    let mut work = Vec::new();
    for def in definitions.values() {
        if def.is_value || !def.type_params.is_empty() {
            continue;
        }
        let owner = def.key.as_str();
        for (_, ty, _) in &def.fields {
            if visible(ty, &mut |field| {
                owners.entry(field).or_default().push(owner);
                false
            }) {
                if marked.insert(owner) {
                    work.push(owner);
                }
                break;
            }
        }
    }
    while let Some(field) = work.pop() {
        for owner in owners.remove(field).into_iter().flatten() {
            if marked.insert(owner) {
                work.push(owner);
            }
        }
    }
    marked.into_iter().map(str::to_owned).collect()
}

impl Checker {
    /// Called only for resolved direct call syntax; this also covers that
    /// syntax when nested under a task/spawn form. Function values, extension
    /// resolution, interface dispatch and task-specific captures are unchanged.
    pub(super) fn note_async_view_operands(
        &mut self, target: &FnDef, receiver: Option<&Expr>, args: &[Expr],
    ) {
        if !target.is_async || target.is_extern || self.async_depth != 0
            || target.params.len() != args.len()
        {
            return;
        }
        for operand in receiver.into_iter().chain(args) {
            if self.async_views.has_operand_origin(operand.id) {
                self.async_views.async_operands.push((self.current_module, operand.span, operand.id));
            }
        }
    }

    // Run after every module's skeleton has been filled, before any body.
    pub(super) fn check_async_views(&mut self) {
        if self.async_views.signatures.is_empty() {
            return;
        }
        self.async_views.check_erasure = true;
        self.async_views.classes = class_closure(&self.structs);
        self.async_views.opaque_constructor_classes = self.structs.values()
            .filter(|definition| erased::opaque_constructor_class(definition).is_some())
            .map(|definition| definition.key.clone())
            .collect();
        for signature in std::mem::take(&mut self.async_views.signatures) {
            // Registration records a key only for the definition it inserts.
            let f = &self.functions[&signature.key];
            let module = f.module;
            let mut errors = Vec::new();
            // Same full owner key as the implicit self in check_function_body.
            if let Some((owner, _)) = f.key.rsplit_once("::") {
                if self.async_views.classes.contains(owner) {
                    errors.push((f.span, "async method receiver can carry a raw memview"));
                }
            }
            // Invalid or duplicate parameters already have diagnostics; do
            // not associate resolved slots with the wrong source locations.
            if f.params.len() == signature.params.len() {
                for ((_, ty), span) in f.params.iter().zip(signature.params) {
                    if self.async_views.carries(ty) {
                        errors.push((span, "async functions cannot borrow a memview or its carrier"));
                    }
                }
            }
            if let Some(span) = signature.result {
                if self.async_views.carries(&f.ret) {
                    errors.push((span, "async functions cannot return a memview or its carrier"));
                }
            }
            for (span, message) in errors {
                self.error_code(module, span, "E_VIEW_ASYNC", message);
            }
        }
    }
}
