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

use super::*;

/// Stable diagnostic code for a non-Send-safe task capture.
pub const E_TASK_CAPTURE_UNSAFE: &str = "E_TASK_CAPTURE_UNSAFE";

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
            if !is_send_safe(&ty) {
                self.error_code(
                    module,
                    capture.span,
                    E_TASK_CAPTURE_UNSAFE,
                    format!(
                        "task capture `{ty}` is not movable or safely shareable across threads; \
                         pass a scalar, text, array/list, channel, task, cancellation token or Arc"
                    ),
                );
            }
        }
    }
}

fn is_send_safe(ty: &Type) -> bool {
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
        | Type::Enum(_) => true,
        // `Arc` shares the inner handle across threads; only a pure-data inner
        // (scalar, enum, or send-safe array/list) is safe. A class carries
        // unsynchronized internal state and has no sync policy yet, so it
        // must stay refused at the capture site rather than ride the Arc
        // wrapper.
        Type::Arc(inner) => is_send_safe(inner),
        Type::Array(elem) | Type::List(elem) => is_send_safe(elem),
        // Scalars reported as their literal widths still carry a concrete value.
        Type::LitInt(_) | Type::LitFloat(_) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_allowlist_and_checker_allowlist_agree_on_carriers() {
        // Positive carriers used by existing handoff fixtures.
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
            assert!(is_send_safe(&safe), "expected safe: {safe}");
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
            assert!(!is_send_safe(&unsafe_ty), "expected unsafe: {unsafe_ty}");
        }
    }
}
