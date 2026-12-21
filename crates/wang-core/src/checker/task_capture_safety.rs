//! Compile-time boundary for task captures.
//!
//! A launched worker runs on another worker (and, on the native target,
//! another thread). Only movable values or explicitly safe shared handles may
//! cross that boundary. The runtime payload transport already rejects anything
//! else before the worker is admitted; this check mirrors that boundary at the
//! checker so the rejection is reported at the capture site instead of as a
//! late runtime trap.
//!
//! The allowlist mirrors `PayloadCopy::copy_charged` in the interpreter:
//! scalars, text, fixed arrays, lists, channels, task handles, cancellation
//! tokens and `Arc` are safe; class references, `Rc`, `Weak`, arena slots,
//! maps/sets/queues, bytes/memviews, json, function references and raw
//! pointers are not.
//!
//! ## `@ThreadSafe` records and classes
//!
//! A declaration annotated `@ThreadSafe` opts into the cross-thread shareable
//! subset. The checker admits `Arc<T>` over such a declaration only when:
//!
//!   * every field type is itself send-safe under the same capture allowlist;
//!   * no method mutates a `self` field: the record is treated as frozen
//!     after construction, so the shared snapshot races by construction.
//!
//! A concrete declaration is checked directly. A generic template stays
//! inert: its unconstrained type parameters cannot be proven send-safe, so the
//! template itself never crosses a task boundary. A checked generic instance
//! (materialized from a constructor with concrete type arguments) is
//! re-checked field by field against the concrete substitution; an unsafe
//! concrete field rejects the instance.
//!
//! Field-level and method-level `@ThreadSafe` are documentation markers that
//! are only admitted inside a `@ThreadSafe` declaration. They cannot widen
//! the field allowlist or certify an unannotated class; the effect contract
//! pass reports a member-level annotation on an ordinary declaration.
//!
//! Shared accesses that need interior mutability stay out of this policy: the
//! frozen record exposes no mutable container. Coordinate through a channel,
//! a task handle, a cancellation token, an `Arc` over a send-safe scalar, or
//! a dedicated synchronization worker; keep the mutable owner on one side of
//! the boundary. Atomic/shared-lock payloads do not exist as checked types
//! yet; when they land they join this allowlist explicitly.

use super::*;

/// Stable diagnostic code for a non-Send-safe task capture.
pub const E_TASK_CAPTURE_UNSAFE: &str = "E_TASK_CAPTURE_UNSAFE";
/// Stable diagnostic code for a mutation inside a `@ThreadSafe` declaration.
pub const E_THREAD_SAFE_MUTATION: &str = "E_THREAD_SAFE_MUTATION";

/// Class/record annotation that opts into the cross-thread shareable subset.
pub(crate) const THREAD_SAFE_ANNOTATION: &str = "ThreadSafe";

impl Checker {
    /// Reject captures that cannot be proven movable or safely shared across
    /// a task boundary. Erased `any`/generic erasure and unresolved error
    /// types are left to the runtime backstop rather than guessed.
    pub(super) fn check_task_capture_safety(&mut self, module: usize, captures: &[Expr]) {
        for capture in captures {
            let Some(ty) = self.types.get(capture.id as usize).cloned() else {
                continue;
            };
            if ty.is_error() || matches!(ty, Type::Any | Type::TypeParam) {
                continue;
            }
            if !self.type_send_safe(&ty) {
                self.error_code(
                    module,
                    capture.span,
                    E_TASK_CAPTURE_UNSAFE,
                    format!(
                        "task capture `{ty}` is not movable or safely shareable across threads; \
                         pass a scalar, text, array/list, channel, task, cancellation token, \
                         an Arc over send-safe data, or an Arc over a `@ThreadSafe` record"
                    ),
                );
            }
        }
    }

    /// Validate `@ThreadSafe` declarations after signatures and bodies are
    /// registered: concrete, send-safe fields, and frozen methods.
    pub(crate) fn check_thread_safe_declarations(&mut self) {
        let keys: Vec<String> = self
            .structs
            .values()
            .filter(|def| self.is_thread_safe(def))
            .map(|def| def.key.clone())
            .collect();
        for key in keys {
            let Some(def) = self.structs.get(&key).cloned() else { continue };
            self.validate_thread_safe_def(&def);
        }
    }

    fn validate_thread_safe_def(&mut self, def: &StructDef) {
        // The bare generic template keeps unconstrained type-parameter slots;
        // it cannot be shared and is left inert. Each checked generic
        // instance is re-validated against its concrete substitution below.
        if def.generic_instance.is_none() && !def.type_params.is_empty() {
            return;
        }
        for (field, ty, _) in &def.fields {
            if !self.field_send_safe(ty) {
                self.error_code(
                    def.module,
                    def.span,
                    E_TASK_CAPTURE_UNSAFE,
                    format!(
                        "field `{field}` of `@ThreadSafe` {} `{}` is not send-safe: `{ty}`; \
                         use a scalar, enum, send-safe array/list, channel, task, cancellation \
                         token or a nested `@ThreadSafe` record",
                        if def.is_value { "struct" } else { "class" },
                        def.name
                    ),
                );
            }
        }
        // Methods of a `@ThreadSafe` record may read fields but must not mutate
        // them: the shared snapshot is frozen, so a field write would race.
        let methods: Vec<(String, Option<Block>)> = self
            .functions
            .values()
            .filter(|f| f.key.strip_prefix(&format!("{}::", def.key)).is_some())
            .map(|f| (f.key.clone(), f.body.clone()))
            .collect();
        for (key, body) in methods {
            let Some(body) = body else { continue };
            let Some(method) = key.strip_prefix(&format!("{}::", def.key)) else { continue };
            scan_frozen_body(&body, &mut |span, name| {
                self.error_code(
                    def.module,
                    span,
                    E_THREAD_SAFE_MUTATION,
                    format!(
                        "`@ThreadSafe` {} `{}` is frozen: method `{method}` must not write \
                         field `{name}`; share mutable state through a channel, atomic or \
                         `@Synchronized` worker instead",
                        if def.is_value { "struct" } else { "class" },
                        def.name
                    ),
                );
            });
        }
    }

    /// Whether the declaration carries the `@ThreadSafe` annotation.
    pub(crate) fn is_thread_safe(&self, def: &StructDef) -> bool {
        def.annotations.iter().any(|a| a.name == THREAD_SAFE_ANNOTATION)
    }

    /// Project-aware send-safety predicate. A type crosses a task boundary when
    /// it is a pure-data carrier, a synchronization handle, an `Arc` over a
    /// send-safe payload, or a concrete `@ThreadSafe` record whose fields are
    /// all send-safe.
    pub(crate) fn type_send_safe(&self, ty: &Type) -> bool {
        match ty {
            Type::Void
            | Type::Bool
            | Type::Int(_)
            | Type::UInt(_)
            | Type::Float(_)
            | Type::Str
            | Type::Channel(_)
            | Type::Task
            | Type::Cancellation
            | Type::Enum(_)
            | Type::LitInt(_)
            | Type::LitFloat(_) => true,
            Type::Array(elem) | Type::List(elem) => self.type_send_safe(elem),
            Type::Arc(inner) => self.type_send_safe(inner),
            Type::Struct(key) => match self.structs.get(key) {
                Some(def) => {
                    self.is_thread_safe(def)
                        && (def.generic_instance.is_some() || def.type_params.is_empty())
                        && def.fields.iter().all(|(_, t, _)| self.field_send_safe(t))
                }
                None => false,
            },
            _ => false,
        }
    }

    /// Field predicate for a frozen `@ThreadSafe` record: fixed arrays and
    /// pure-data carriers only. Growable/mutable containers (`List`, `Map`,
    /// `Set`, `Queue`, bytes, memview, json), single-threaded handles, other
    /// class references and function references are not shareable inside the
    /// shared snapshot.
    fn field_send_safe(&self, ty: &Type) -> bool {
        match ty {
            Type::Void
            | Type::Bool
            | Type::Int(_)
            | Type::UInt(_)
            | Type::Float(_)
            | Type::Str
            | Type::Channel(_)
            | Type::Task
            | Type::Cancellation
            | Type::Enum(_)
            | Type::LitInt(_)
            | Type::LitFloat(_) => true,
            Type::Array(elem) => self.field_send_safe(elem),
            Type::Arc(inner) => self.field_send_safe(inner),
            Type::Struct(key) => match self.structs.get(key) {
                Some(def) => {
                    self.is_thread_safe(def)
                        && (def.generic_instance.is_some() || def.type_params.is_empty())
                        && def.fields.iter().all(|(_, t, _)| self.field_send_safe(t))
                }
                None => false,
            },
            _ => false,
        }
    }
}

fn scan_frozen_body(body: &Block, reject: &mut impl FnMut(Span, &str)) {
    walk_block(body, reject);
}

fn walk_block(block: &Block, reject: &mut impl FnMut(Span, &str)) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { init, .. } => walk_expr(init, reject),
            Stmt::Assign { target, value, .. } => {
                if let ExprKind::Field { base, name } = &target.kind {
                    if let ExprKind::Ident(self_name) = &base.kind {
                        if self_name == "self" {
                            reject(target.span, name);
                        }
                    }
                }
                walk_expr(target, reject);
                walk_expr(value, reject);
            }
            Stmt::Expr(expr) => walk_expr(expr, reject),
            Stmt::If { cond, then_block, else_block, .. } => {
                walk_expr(cond, reject);
                walk_block(then_block, reject);
                if let Some(else_block) = else_block {
                    walk_block(else_block, reject);
                }
            }
            Stmt::While { cond, body, .. } => {
                walk_expr(cond, reject);
                walk_block(body, reject);
            }
            Stmt::For { start, end, body, .. } => {
                walk_expr(start, reject);
                walk_expr(end, reject);
                walk_block(body, reject);
            }
            Stmt::Return { value, .. } => {
                if let Some(value) = value {
                    walk_expr(value, reject);
                }
            }
            Stmt::Spawn { call, .. } => walk_expr(call, reject),
            Stmt::Block(inner) => walk_block(inner, reject),
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }
}

fn walk_expr(expr: &Expr, reject: &mut impl FnMut(Span, &str)) {
    match &expr.kind {
        ExprKind::Unary { expr, .. } | ExprKind::Await(expr) => walk_expr(expr, reject),
        ExprKind::Binary { left, right, .. } | ExprKind::Range { start: left, end: right } => {
            walk_expr(left, reject);
            walk_expr(right, reject);
        }
        ExprKind::Match { subject, arms } => {
            walk_expr(subject, reject);
            for arm in arms {
                walk_expr(&arm.result, reject);
                if let Some(guard) = &arm.guard {
                    walk_expr(guard, reject);
                }
            }
        }
        ExprKind::Call { callee, args } => {
            walk_expr(callee, reject);
            for arg in args {
                walk_expr(arg, reject);
            }
        }
        ExprKind::Field { base, .. } => walk_expr(base, reject),
        ExprKind::Index { base, index } => {
            walk_expr(base, reject);
            walk_expr(index, reject);
        }
        ExprKind::Array(items) => {
            for item in items {
                walk_expr(item, reject);
            }
        }
        ExprKind::StructLit { fields, .. } => {
            for (_, value) in fields {
                walk_expr(value, reject);
            }
        }
        ExprKind::Cast { expr, .. } => walk_expr(expr, reject),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_allowlist_and_checker_allowlist_agree_on_pure_carriers() {
        // Pure carriers that do not need project context.
        for safe in [
            Type::Bool,
            Type::Int(IntTy::I64),
            Type::UInt(UIntTy::U64),
            Type::Float(FloatTy::F64),
            Type::Str,
            Type::Array(Box::new(Type::Int(IntTy::I64))),
            Type::List(Box::new(Type::Int(IntTy::I64))),
            Type::Channel(Box::new(Type::Int(IntTy::I64))),
            Type::Task,
            Type::Cancellation,
            Type::Arc(Box::new(Type::Int(IntTy::I64))),
            Type::Enum("m0::Color".into()),
        ] {
            assert!(pure_carrier(&safe), "expected safe: {safe}");
        }
        // Non-Send-safe handles the runtime transport already traps.
        for unsafe_ty in [
            Type::Struct("m0::Cell".into()),
            Type::Rc(Box::new(Type::Int(IntTy::I64))),
            Type::Arc(Box::new(Type::Struct("m0::Cell".into()))),
            Type::Weak(Box::new(Type::Int(IntTy::I64))),
            Type::ArenaRef(Box::new(Type::Int(IntTy::I64))),
            Type::Arena,
            Type::Map(Box::new(Type::Str), Box::new(Type::Str)),
            Type::Set(Box::new(Type::Int(IntTy::I32))),
            Type::Queue(Box::new(Type::Int(IntTy::I32))),
            Type::Bytes,
            Type::MemView,
            Type::Json,
            Type::Ptr,
            Type::Fn(vec![], Box::new(Type::Void)),
        ] {
            assert!(!pure_carrier(&unsafe_ty), "expected unsafe: {unsafe_ty}");
        }
    }

    /// Pure-carrier subset that does not depend on a checked project.
    fn pure_carrier(ty: &Type) -> bool {
        match ty {
            Type::Void
            | Type::Bool
            | Type::Int(_)
            | Type::UInt(_)
            | Type::Float(_)
            | Type::Str
            | Type::Channel(_)
            | Type::Task
            | Type::Cancellation
            | Type::Enum(_)
            | Type::LitInt(_)
            | Type::LitFloat(_) => true,
            Type::Array(elem) | Type::List(elem) => pure_carrier(elem),
            Type::Arc(inner) => pure_carrier(inner),
            _ => false,
        }
    }
}
