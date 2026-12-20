//! Ordered atomics bind to resolved Sys builtins, not callee spelling.
use crate::ast::Expr;
use crate::types::{IntTy, Type};

use super::{Call, CallTarget};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OrderedAtomicOp {
    I64Load,
    I64Store,
    I64Add,
    I64Sub,
    I64Cas,
    BoolLoad,
    BoolStore,
    BoolCas,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum AtomicAccess {
    Load,
    Store,
    ReadModifyWrite,
}

const I64: Type = Type::Int(IntTy::I64);
const BOOL: Type = Type::Bool;
const TEXT: Type = Type::Str;

macro_rules! ordered_ops {
    ($($variant:ident => ($name:literal, $opcode:literal, $access:ident, [$($ty:ident),+]);)+) => {
        impl OrderedAtomicOp {
            pub fn from_builtin(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Self::$variant),)+
                    _ => None,
                }
            }

            pub fn builtin(self) -> &'static str {
                match self { $(Self::$variant => $name,)+ }
            }

            /// Existing sync operation number; the generic native bridge keeps
            /// the same number on the platforms outside the ordered Windows ABI.
            pub fn opcode(self) -> i64 {
                match self { $(Self::$variant => $opcode,)+ }
            }

            pub fn signature(self) -> &'static [Type] {
                match self {
                    $(Self::$variant => {
                        static SIGNATURE: &[Type] = &[$($ty),+];
                        SIGNATURE
                    },)+
                }
            }

            pub(crate) fn access(self) -> AtomicAccess {
                match self { $(Self::$variant => AtomicAccess::$access,)+ }
            }
        }
    };
}

ordered_ops! {
    I64Load => ("Sys.SyncAtomI64Load", 125, Load, [I64, TEXT]);
    I64Store => ("Sys.SyncAtomI64Store", 126, Store, [I64, I64, TEXT]);
    I64Add => ("Sys.SyncAtomI64Add", 127, ReadModifyWrite, [I64, I64, TEXT]);
    I64Sub => ("Sys.SyncAtomI64Sub", 128, ReadModifyWrite, [I64, I64, TEXT]);
    I64Cas => ("Sys.SyncAtomI64Cas", 129, ReadModifyWrite, [I64, I64, I64, TEXT]);
    BoolLoad => ("Sys.SyncAtomBoolLoad", 131, Load, [I64, TEXT]);
    BoolStore => ("Sys.SyncAtomBoolStore", 132, Store, [I64, BOOL, TEXT]);
    BoolCas => ("Sys.SyncAtomBoolCas", 133, ReadModifyWrite, [I64, BOOL, BOOL, TEXT]);
}

impl OrderedAtomicOp {
    pub fn order_index(self) -> usize {
        self.signature().len() - 1
    }

    pub(crate) fn accepts(expected: &Type, actual: &Type) -> bool {
        expected == actual
            || matches!((expected, actual), (Type::Int(_), Type::Int(_) | Type::LitInt(_)))
    }
}

/// The checked scalar handle is an identity carrier, not ownership proof.
/// Runtime lookup still has to authenticate the actual atom's kind.
#[derive(Clone, Copy, Debug)]
pub struct OrderedAtomicCall<'a> {
    op: OrderedAtomicOp,
    operands: &'a [Expr],
}

impl<'a> OrderedAtomicCall<'a> {
    pub fn checked(call: Call<'a>, types: &[Type]) -> Result<Option<Self>, &'static str> {
        let CallTarget::Builtin(name) = call.target else { return Ok(None); };
        let Some(op) = OrderedAtomicOp::from_builtin(name) else { return Ok(None); };
        let operands = call.arguments();
        let signature = op.signature();
        // The trailing order operand may be omitted; the backend then defaults
        // to SeqCst.
        let arity_ok = operands.len() == signature.len() || operands.len() == signature.len() - 1;
        if !arity_ok
            || operands
                .iter()
                .zip(signature)
                .any(|(operand, expected)| {
                    !types.get(operand.id as usize).is_some_and(|actual| OrderedAtomicOp::accepts(expected, actual))
                })
        {
            return Err("invalid checked ordered atomic operands");
        }
        Ok(Some(Self { op, operands }))
    }

    pub fn op(self) -> OrderedAtomicOp { self.op }

    pub fn operands(self) -> &'a [Expr] { self.operands }
}

#[cfg(test)]
mod tests {
    use super::{AtomicAccess, OrderedAtomicOp as Op, BOOL, I64, TEXT};
    use crate::types::{IntTy, Type};

    #[test]
    fn ordered_atomic_layout_matches_existing_sync_bridge() {
        let matrix = [
            (Op::I64Load, 125, 1, AtomicAccess::Load),
            (Op::I64Store, 126, 2, AtomicAccess::Store),
            (Op::I64Add, 127, 2, AtomicAccess::ReadModifyWrite),
            (Op::I64Sub, 128, 2, AtomicAccess::ReadModifyWrite),
            (Op::I64Cas, 129, 3, AtomicAccess::ReadModifyWrite),
            (Op::BoolLoad, 131, 1, AtomicAccess::Load),
            (Op::BoolStore, 132, 2, AtomicAccess::Store),
            (Op::BoolCas, 133, 3, AtomicAccess::ReadModifyWrite),
        ];
        for (op, code, order, access) in matrix {
            assert_eq!(Op::from_builtin(op.builtin()), Some(op));
            assert_eq!(op.opcode(), code);
            assert_eq!(op.order_index(), order);
            assert!(op.access() == access);
            assert_eq!(op.signature().first(), Some(&I64));
            assert_eq!(op.signature().get(order), Some(&TEXT));
        }
        assert_eq!(Op::BoolCas.signature(), &[I64, BOOL, BOOL, TEXT]);
        assert_eq!(Op::I64Cas.signature(), &[I64, I64, I64, TEXT]);
        assert_eq!(Op::from_builtin("Sys.SyncAtomI64New"), None);
        assert_eq!(Op::from_builtin("Sys.SyncAtomBoolNew"), None);
        assert!(Op::accepts(&I64, &Type::Int(IntTy::I32)));
        assert!(!Op::accepts(&TEXT, &Type::Any));
        assert!(!Op::accepts(&BOOL, &I64));
    }
}
