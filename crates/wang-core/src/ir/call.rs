//! Resolved call instructions. Qualifiers are not runtime operands; an
//! actual method or extension receiver is always the first operand.
use crate::ast::{Expr, ExprId, ExprKind};
use crate::checker::{is_scalar_instance_name, Res};

use super::{Assertion, IntegerShift, PayloadCase, SimdOp};

use crate::types::{InlineSum, InlineVariant, Type};

#[derive(Clone, Copy, Debug)]
pub enum CallTarget<'a> {
    Function {
        module: usize,
        name: &'a str,
        is_extern: bool,
    },
    Extension {
        module: usize,
        name: &'a str,
        receiver: &'a Expr,
    },
    Builtin(&'a str),
    ResultCombinator {
        name: &'a str,
        input: InlineSum,
        output: InlineSum,
        callback_module: usize,
        callback_name: &'a str,
    },
    OptionCombinator {
        name: &'a str,
        input: InlineSum,
        output: InlineSum,
        callback_module: usize,
        callback_name: &'a str,
    },
    IntegerShift(IntegerShift),
    Fma32,
    Simd(SimdOp),
    InlineSum { variant: InlineVariant, layout: InlineSum },
    PayloadCase(&'a PayloadCase),
    ReadWindow { module: usize, reader: &'a str },
    WriteWindow { module: usize, writer: &'a str },
    BuiltinMethod {
        name: &'a str,
        receiver: &'a Expr,
    },
    UserMethod {
        key: &'a str,
        receiver: &'a Expr,
    },
    InterfaceMethod {
        interface: &'a str,
        method: &'a str,
        receiver: &'a Expr,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Call<'a> {
    pub target: CallTarget<'a>,
    args: &'a [Expr],
    take_params: &'a [usize],
    mutable_params: &'a [usize],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpawnTargetError {
    Extern,
    NotFreeFunction,
    TakesOwnership,
    BorrowsMutably,
    SpecializedGeneric,
}

impl SpawnTargetError {
    pub fn message(self) -> &'static str {
        match self {
            Self::TakesOwnership => "spawn cannot call a function with take parameters",
            Self::BorrowsMutably => "spawn cannot call a function with var parameters",
            Self::SpecializedGeneric => "spawn cannot call a specialized generic function",
            Self::Extern => "`wang func` cannot spawn an `extern fn`",
            Self::NotFreeFunction => "`wang func` currently supports free functions declared in Wang code",
        }
    }
}

impl<'a> Call<'a> {
    pub fn lower(source: &'a Expr, resolution: &'a Res) -> Option<Self> {
        let ExprKind::Call { callee, args } = &source.kind else {
            return None;
        };
        let receiver = || match &callee.kind {
            ExprKind::Field { base, .. } => Some(base.as_ref()),
            _ => None,
        };
        let target = match resolution {
            Res::Fn { module, name, is_extern, .. } => CallTarget::Function {
                module: *module,
                name,
                is_extern: *is_extern,
            },
            Res::Extension { module, name } => CallTarget::Extension {
                module: *module,
                name,
                receiver: receiver()?,
            },
            Res::Builtin { name } => CallTarget::Builtin(name),
            Res::ResultCombinator { name, input, output, callback_module, callback_name } =>
                CallTarget::ResultCombinator {
                    name, input: *input, output: *output,
                    callback_module: *callback_module, callback_name,
                },
            Res::OptionCombinator { name, input, output, callback_module, callback_name } =>
                CallTarget::OptionCombinator {
                    name, input: *input, output: *output,
                    callback_module: *callback_module, callback_name,
                },
            Res::IntegerShift { op } if op.binds(source, args) => CallTarget::IntegerShift(*op),
            Res::Fma32 { op } if op.binds(source, args) => CallTarget::Fma32,
            Res::Simd { op } => CallTarget::Simd(*op),
            Res::InlineSum { variant, layout } => CallTarget::InlineSum { variant: *variant, layout: *layout },
            Res::PayloadConstructor(case) => CallTarget::PayloadCase(case),
            Res::ReadWindow { module, reader } if args.len() == 4 => CallTarget::ReadWindow { module: *module, reader },
            Res::WriteWindow { module, writer } if args.len() == 4 => CallTarget::WriteWindow { module: *module, writer },
            Res::Method { name } => CallTarget::BuiltinMethod {
                name,
                receiver: receiver()?,
            },
            Res::UserMethod { key, .. } => CallTarget::UserMethod {
                key,
                receiver: receiver()?,
            },
            Res::InterfaceMethod { interface, method } => CallTarget::InterfaceMethod {
                interface,
                method,
                receiver: receiver()?,
            },
            _ => return None,
        };
        let (take_params, mutable_params) = match resolution {
            Res::Fn { take_params, mutable_params, .. } => {
                (take_params.as_ref(), mutable_params.as_ref())
            }
            _ => (&[][..], &[][..]),
        };
        Some(Self { target, args, take_params, mutable_params })
    }

    /// Applies only to resolved core assertions, never to a same-named user function.
    pub fn assertion(self) -> Result<Option<Assertion<'a>>, &'static str> {
        match self.target {
            CallTarget::Builtin(name) => Assertion::lower(name, self.args),
            _ => Ok(None),
        }
    }

    /// Explicit arguments, including source immediates for signature checks.
    pub fn arguments(self) -> &'a [Expr] {
        self.args
    }

    /// Ordered operands for evaluation and native reachability.
    /// This excludes an intrinsic's immediate argument.
    pub fn operands(self) -> impl Iterator<Item = &'a Expr> {
        let receiver = match self.target {
            CallTarget::Extension { receiver, .. }
            | CallTarget::BuiltinMethod { receiver, .. }
            | CallTarget::UserMethod { receiver, .. }
            | CallTarget::InterfaceMethod { receiver, .. } => Some(receiver),
            CallTarget::Function { .. } | CallTarget::Builtin(_)
            | CallTarget::ResultCombinator { .. } | CallTarget::OptionCombinator { .. }
            | CallTarget::IntegerShift(_) | CallTarget::Fma32
            | CallTarget::Simd(_) | CallTarget::InlineSum { .. } | CallTarget::PayloadCase(_)
            | CallTarget::ReadWindow { .. } | CallTarget::WriteWindow { .. } => None,
        };
        let args = match self.target {
            CallTarget::IntegerShift(_) => &self.args[..1],
            CallTarget::Simd(op) => op.operands(self.args),
            CallTarget::ReadWindow { .. } | CallTarget::WriteWindow { .. } => &self.args[..3],
            _ => self.args,
        };
        receiver.into_iter().chain(args)
    }

    /// Indices of formal arguments consumed at their evaluation turn.
    pub fn takes_argument(self, index: usize) -> bool {
        self.take_params.binary_search(&index).is_ok()
    }

    /// A mutable argument spends no ownership and exists only for this call.
    pub fn borrows_argument_mutably(self, index: usize) -> bool {
        self.mutable_params.binary_search(&index).is_ok()
    }

    pub fn requires_checked_direct_call(self) -> bool {
        self.transfers() || !self.mutable_params.is_empty() || self.is_specialized_generic()
    }

    /// A named carrier has no dynamic calling convention, even when its
    /// top-level declaration is source-visible across ordinary Wang files.
    pub(crate) fn carries_direct_payload(self, result: ExprId, types: &[Type]) -> bool {
        matches!(self.target, CallTarget::Function { is_extern: false, .. })
            && std::iter::once(result).chain(self.arguments().iter().map(|arg| arg.id))
                .any(|id| types.get(id as usize).is_some_and(Type::contains_payload_enum))
    }

    fn is_specialized_generic(self) -> bool {
        matches!(self.target, CallTarget::Function { name, .. } if is_scalar_instance_name(name))
    }

    pub fn transfers(self) -> bool {
        !self.take_params.is_empty()
    }

    pub fn detached_target(self) -> Result<(usize, &'a str), SpawnTargetError> {
        if self.transfers() {
            return Err(SpawnTargetError::TakesOwnership);
        }
        if !self.mutable_params.is_empty() {
            return Err(SpawnTargetError::BorrowsMutably);
        }
        if self.is_specialized_generic() {
            return Err(SpawnTargetError::SpecializedGeneric);
        }
        match self.target {
            CallTarget::Function { module, name, is_extern: false } => {
                Ok((module, name))
            }
            CallTarget::Function { is_extern: true, .. } => {
                Err(SpawnTargetError::Extern)
            }
            _ => Err(SpawnTargetError::NotFreeFunction),
        }
    }
}
