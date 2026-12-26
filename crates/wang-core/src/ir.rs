//! Executable checked instructions shared by the VM and native lowering.
//! The JSON graph in `flow` is a read-only projection of statement IR.
use crate::ast::{AssignOp, BinOp, Expr, ExprKind, UnOp};
use crate::checker::Res;
use crate::types::{FloatTy, IntTy, Type, UIntTy};
use crate::Span;

mod any_integer;
pub use any_integer::IntegerPayload;
mod assertion;
pub use assertion::{Assertion, AssertionFailure, AssertionInput};
mod async_call;
pub(crate) use async_call::AsyncResult;
mod atomic;
pub use atomic::{OrderedAtomicCall, OrderedAtomicOp};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use atomic::AtomicAccess;
mod call;
mod class_equality;
pub use class_equality::{
    ClassEqualityField, ClassEqualityPlan, CLASS_EQUALITY_ERROR, CLASS_EQUALITY_WRITE_ERROR,
};
pub(crate) use class_equality::checked_class_constructor;
mod constant_call;
pub(crate) use constant_call::check_required as check_required_const_eval;
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
pub(crate) use constant_call::evaluate_derive_predicate;
mod constructor;
mod field;
mod matching;
mod payload_enum;
pub use payload_enum::{PayloadCase, PayloadLane};
mod numeric;
mod integer_shift;
mod fma32;
pub use fma32::{fma32_recipe, Fma32, Fma32Words};
pub use integer_shift::{IntegerShift, IntegerShiftOp};
mod owned_record;
pub use owned_record::{owned_projection, owned_transfer, OwnedInput, OwnedProjection, OwnedTransfer};
pub(crate) use owned_record::{check_owned_records, OwnedRecords};
mod packed_record;
mod packed_list;
mod packed_read;
pub use packed_read::{packed_span_binding, packed_span_call, PackedFloatPacket, PackedLoan,
    PackedLoanMode, PackedReadWindow, PackedSpanBinding, PackedSpanCall, PACKED_F32_PACKET_LANES};
pub(crate) use packed_read::{PackedSpanSite, PackedView};
pub use packed_list::{packed_binding, packed_call, PackedBinding, PackedCall, PackedF32, PackedOp, PackedPlace,
    PACKED_CAP_ERROR, PACKED_ROW_ERROR};
pub(crate) use packed_list::{PackedLists, PackedOwner, PackedUse, PACKED_NEW};
mod option_reference;
mod propagation;
mod propagation_temps;
pub use option_reference::{checked_option_reference_cast_origin, OptionReferenceOrigin};
pub use propagation::ResultPropagation;
pub use propagation_temps::{
    checked_direct_temporary_call, checked_result_temporary_call, StrongTemporaryCall,
    StrongTemporaryCall as ResultTemporaryCall,
};
mod sequence;
pub mod set_equality;
mod queue_read;
pub use queue_read::{CheckedQueueRead, QueueReadOp};
mod queue_equality;
pub use queue_equality::{QueueEqualityPlan, NATIVE_QUEUE_EQUALITY_ERROR};
mod map_access;
pub use map_access::{CheckedMapAccess, MapAccessOp, MAP_KEY_PREFIX, MAP_KEY_SUFFIX, NATIVE_MAP_ACCESS_ERROR};
mod dense_list;
pub use dense_list::{
    dense_list_binding, dense_list_call, DenseListBinding, DenseListCall, DenseListGeometry,
    DenseListOp, DenseListPlace,
};
pub(crate) use dense_list::{collect_dense_lists, DenseLists};
pub(crate) mod register;
mod statement;
mod store;
mod resumable;
pub use resumable::{AlternateTask, ContinuationPlan, DeadlineStart, RESUME_PRODUCED_DEADLINE, ResumeEdge, ResumePc, ResumeRegion, ResumeSite, ResumeSlot, MAX_RESUMABLE_TASKS, MAX_RESUME_SITES, RESUME_SLOTS, RESUME_SPILLS};
mod channel_select;
pub use channel_select::ChannelSelectPair;
mod channel_transfer;
pub use channel_transfer::{ChannelTransferCall, ChannelTransferOp, ChannelTransferResult, ChannelTransferWord};
mod task_deadline;
pub use task_deadline::{task_delay_ms, DeadlineFailure, MAX_TASK_DELAY_MS};
mod task_result;
mod typed_scalar_continuation;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) use typed_scalar_continuation::stock_wide;
pub use typed_scalar_continuation::{
    CheckedScalarContinuation, CheckedScalarShape, ScalarContinuationBinding,
    ScalarContinuationCondition, ScalarContinuationExit, ScalarContinuationExpr,
    ScalarContinuationOp, ScalarContinuationRegion,
};
pub(crate) use task_result::stock_record_fields;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) use task_result::{CheckedHelperInput, CheckedHelperPlan, CheckedTypedHelperCall};
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) use task_result::CheckedLinkedI32Root;
pub use task_result::{CheckedTypedAwait, CheckedTypedHandoff, CheckedTypedLaunch, TypedTaskCapture, TypedTaskKind, TypedTaskValueLayout};
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) use task_result::{AuthoredLeafRejection, CheckedOwnerAction, CheckedRootTasks, CheckedTypedDeadline, STOCK_TYPED_RECORD_KEY_BYTES, STOCK_TYPED_TEXT_BYTES};
#[doc(hidden)]
pub use task_result::leaf as typed_task_leaf;
pub(crate) use task_result::{
    launch_operands as typed_task_launch_operands, signature as typed_task_signature,
    typed_join_all_operands, typed_wait_operand, CheckedTaskJoinAll, TypedObservation, TypedResultShape,
};
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod await_condition;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) use await_condition::{BoundAwaitCondition, OrdinaryAwaitCondition};
mod task_await;
pub use task_await::{TaskJoinForm, TaskJoinOperand};
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) use task_await::{OrdinaryAwaitBridge, OrdinaryAwaitCall, OrdinaryAwaitFrame, OrdinaryAwaitOperand};
mod text;
pub use text::{BufferText, SignedDecimal, TextOperand, TextPlan};
pub use call::{Call, CallTarget, SpawnTargetError};
pub use constant_call::{
    constant_call, ConstantCallReason, ConstantCallRefusal, ConstantScalar,
    CONSTANT_CALL_DEPTH_LIMIT, CONSTANT_CALL_STEP_LIMIT,
};
pub use constructor::{ConstructorPlan, FieldInitializer};
pub use field::{CheckedMember, DynamicFixedFieldIndex, FieldPlan, FieldSlot, FixedFieldIndex};
pub use packed_record::{packed_record_init, packed_record_read, PackedRecordInit, PackedRecordLayout, PackedRecordRead, PACKED_INDEX_ERROR};
pub(crate) use packed_record::{PackedDecl, PackedRecords, MAX_PACKED_ROWS};
pub use crate::layout::ValueFieldKind;
pub use matching::{MatchArmPlan, MatchPlan, PatternIndex, PatternLength, PatternPlan, SequencePlan};
pub use numeric::{
    boolean_integer_bits, canonical_f32_bits, canonical_f64_bits, float_remainder, integer_literal_as_float,
    signed_integer_to_f64, unsigned_integer_to_f64, f64_to_signed_integer_carrier, f64_to_unsigned_integer_carrier,
    F32_INFINITY_BITS, F32_MAGNITUDE_BITS, F32_QUIET_NAN_BITS,
    Division, DivisionResult, DivisorRepair, DyadicFloat64Pow, Float32Arithmetic, Float32Cast, FloatRelation,
    NumericTrap, F64_INFINITY_BITS, F64_MAGNITUDE_BITS, F64_QUIET_NAN_BITS,
};
pub use sequence::{
    IndexKind, IndexPlan, IndexStorage, SequenceEqualityItem, SequenceEqualityPlan, SequenceKind,
    SequenceLiteralPlan, UnsupportedSequenceEquality,
};
pub(crate) use sequence::IndexOutOfBounds;
pub use store::{Place, Store, StoreValue, Update};
pub(crate) use statement::FunctionBody;
pub(crate) use statement::register_program;
#[doc(hidden)]
pub use register::{
    Kind as ScalarRegisterKind, Op as ScalarRegisterOp, Reg as ScalarRegister,
    ScalarRegisterGraph,
};
#[doc(hidden)]
pub use statement::checked_scalar_register_graph;
pub(crate) use statement::{checked_scalar_register_graph_entry, checked_scalar_register_graph_wbc, checked_scalar_register_graph_wbc_entry};
pub use statement::{
    executable_body, Body, Instruction, Jump, LoopId, LowerError, RangeBounds, ResultSuccess, Statement,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SimdOp {
    Int32x4,
    Float32x4,
    AddFloat32,
    MulFloat32,
    AddFloat32Canonical,
    SubFloat32Canonical,
    MulFloat32Canonical,
    DivFloat32Canonical,
    Float32x4ToRawBits,
    Float32x4FromRawBits,
    PermuteInt32(SimdLanePermutation),
    PermuteFloat32(SimdLanePermutation),
    Int32WordBits(SimdWordBits),
    Int32WordShift(SimdWordShift),
    LessFloat32,
    SelectFloat32,
    LessInt32,
    SelectInt32,
    MaskBits,
    MinInt32,
    MaxInt32,
    ClampInt32,
    SumWideInt32,
    SumFloat32,
    MinFloat32,
    MaxFloat32,
    LaneFloat32(u8),
    Add,
    Sub,
    Mul,
    /// The checker validates the literal and stores it here, not in a VM slot.
    Lane(u8),
    SizeOf,
    AlignOf,
    Load,
    Store,
    LoadFloat32,
    StoreFloat32,
    LoadFloat32Tail,
    StoreFloat32Tail,
    LoadInt32Tail,
    StoreInt32Tail,
}

/// Four checked, same-vector selectors, two bits per destination lane.
/// Duplicates are legal; all bound words have complete 32-bit source lanes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SimdLanePermutation(u8);

impl SimdLanePermutation {
    const IDENTITY: Self = Self(0xe4);

    pub(crate) const fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    pub(crate) const fn bits(self) -> u8 {
        self.0
    }

    pub const fn lanes(self) -> [u8; 4] {
        [self.0 & 3, (self.0 >> 2) & 3, (self.0 >> 4) & 3, self.0 >> 6]
    }

    pub fn little_endian_shuffle(self) -> [u8; 16] {
        let lanes = self.lanes();
        std::array::from_fn(|i| 4 * lanes[i / 4] + (i % 4) as u8)
    }
}

/// Logic operates on all 32 bits in each lane, not on lane truth values.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SimdWordBits {
    And,
    Or,
    Xor,
    Not,
    Select,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SimdWordShiftKind {
    Left,
    RightLogical,
    RightArithmetic,
}

/// One checked scalar immediate, applied to each lane of a single packed vector.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SimdWordShift {
    kind: SimdWordShiftKind,
    count: u8,
}

impl SimdWordShift {
    const fn pending(kind: SimdWordShiftKind) -> Self {
        Self { kind, count: 0 }
    }

    pub(crate) const fn from_parts(kind: SimdWordShiftKind, count: u8) -> Self {
        Self { kind, count }
    }

    pub const fn kind(self) -> SimdWordShiftKind {
        self.kind
    }

    pub const fn count(self) -> u8 {
        self.count
    }
}

pub(crate) enum SimdImmediateError {
    Lane(Span),
    ShiftCount(Span),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SimdElement {
    Int32,
    Float32,
}

/// Checked byte operations share one complete-width, little-endian window.
/// The element kind determines the vector ABI, not the byte layout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SimdMemory {
    pub element: SimdElement,
    pub writes: bool,
}

impl SimdMemory {
    pub const WIDTH: usize = 16;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SimdEffect {
    Value,
    ReadBytes,
    WriteBytes,
}

impl SimdOp {
    pub const MODULE: &'static str = "Simd";
    pub const TAIL_MAX: u8 = 4;
    pub const FLOAT32_TAIL_MAX: u8 = Self::TAIL_MAX;

    pub const fn name(self) -> &'static str {
        match self {
            Self::Int32x4 => "Simd.Int32x4",
            Self::Float32x4 => "Simd.Float32x4",
            Self::AddFloat32 => "Simd.AddFloat32",
            Self::MulFloat32 => "Simd.MulFloat32",
            Self::AddFloat32Canonical => "Simd.AddFloat32Canonical",
            Self::SubFloat32Canonical => "Simd.SubFloat32Canonical",
            Self::MulFloat32Canonical => "Simd.MulFloat32Canonical",
            Self::DivFloat32Canonical => "Simd.DivFloat32Canonical",
            Self::Float32x4ToRawBits => "Simd.Float32x4ToRawBits",
            Self::Float32x4FromRawBits => "Simd.Float32x4FromRawBits",
            Self::PermuteInt32(_) => "Simd.PermuteInt32",
            Self::PermuteFloat32(_) => "Simd.PermuteFloat32",
            Self::Int32WordBits(SimdWordBits::And) => "Simd.BitAndInt32",
            Self::Int32WordBits(SimdWordBits::Or) => "Simd.BitOrInt32",
            Self::Int32WordBits(SimdWordBits::Xor) => "Simd.BitXorInt32",
            Self::Int32WordBits(SimdWordBits::Not) => "Simd.BitNotInt32",
            Self::Int32WordBits(SimdWordBits::Select) => "Simd.BitSelectInt32",
            Self::Int32WordShift(shift) => match shift.kind() {
                SimdWordShiftKind::Left => "Simd.ShiftLeftInt32",
                SimdWordShiftKind::RightLogical => "Simd.ShiftRightLogicalInt32",
                SimdWordShiftKind::RightArithmetic => "Simd.ShiftRightArithmeticInt32",
            },
            Self::LessFloat32 => "Simd.LessFloat32",
            Self::SelectFloat32 => "Simd.SelectFloat32",
            Self::LessInt32 => "Simd.LessInt32",
            Self::SelectInt32 => "Simd.SelectInt32",
            Self::MaskBits => "Simd.MaskBits",
            Self::MinInt32 => "Simd.MinInt32",
            Self::MaxInt32 => "Simd.MaxInt32",
            Self::ClampInt32 => "Simd.ClampInt32",
            Self::SumWideInt32 => "Simd.SumWideInt32",
            Self::SumFloat32 => "Simd.SumFloat32",
            Self::MinFloat32 => "Simd.MinFloat32",
            Self::MaxFloat32 => "Simd.MaxFloat32",
            Self::LaneFloat32(_) => "Simd.LaneFloat32",
            Self::Add => "Simd.Add",
            Self::Sub => "Simd.Sub",
            Self::Mul => "Simd.Mul",
            Self::Lane(_) => "Simd.Lane",
            Self::SizeOf => "Simd.SizeOf",
            Self::AlignOf => "Simd.AlignOf",
            Self::Load => "Simd.Load",
            Self::Store => "Simd.Store",
            Self::LoadFloat32 => "Simd.LoadFloat32",
            Self::StoreFloat32 => "Simd.StoreFloat32",
            Self::LoadFloat32Tail => "Simd.LoadFloat32Tail",
            Self::StoreFloat32Tail => "Simd.StoreFloat32Tail",
            Self::LoadInt32Tail => "Simd.LoadInt32Tail",
            Self::StoreInt32Tail => "Simd.StoreInt32Tail",
        }
    }

    pub const fn opcode(self) -> &'static str {
        match self {
            Self::Int32x4 => "simd.int32x4",
            Self::Float32x4 => "simd.float32x4",
            Self::AddFloat32 => "simd.add_f32",
            Self::MulFloat32 => "simd.mul_f32",
            Self::AddFloat32Canonical => "simd.add_f32_canonical",
            Self::SubFloat32Canonical => "simd.sub_f32_canonical",
            Self::MulFloat32Canonical => "simd.mul_f32_canonical",
            Self::DivFloat32Canonical => "simd.div_f32_canonical",
            Self::Float32x4ToRawBits => "simd.f32x4_to_raw_bits",
            Self::Float32x4FromRawBits => "simd.f32x4_from_raw_bits",
            Self::PermuteInt32(_) => "simd.permute_i32",
            Self::PermuteFloat32(_) => "simd.permute_f32",
            Self::Int32WordBits(SimdWordBits::And) => "simd.and_i32",
            Self::Int32WordBits(SimdWordBits::Or) => "simd.or_i32",
            Self::Int32WordBits(SimdWordBits::Xor) => "simd.xor_i32",
            Self::Int32WordBits(SimdWordBits::Not) => "simd.not_i32",
            Self::Int32WordBits(SimdWordBits::Select) => "simd.bitselect_i32",
            Self::Int32WordShift(shift) => match shift.kind() {
                SimdWordShiftKind::Left => "simd.shl_i32",
                SimdWordShiftKind::RightLogical => "simd.shr_logical_i32",
                SimdWordShiftKind::RightArithmetic => "simd.shr_arithmetic_i32",
            },
            Self::LessFloat32 => "simd.less_f32",
            Self::SelectFloat32 => "simd.select_f32",
            Self::LessInt32 => "simd.less_i32",
            Self::SelectInt32 => "simd.select_i32",
            Self::MaskBits => "simd.mask_bits",
            Self::MinInt32 => "simd.min_i32",
            Self::MaxInt32 => "simd.max_i32",
            Self::ClampInt32 => "simd.clamp_i32",
            Self::SumWideInt32 => "simd.sum_wide_i32",
            Self::SumFloat32 => "simd.sum_f32",
            Self::MinFloat32 => "simd.min_f32",
            Self::MaxFloat32 => "simd.max_f32",
            Self::LaneFloat32(_) => "simd.lane_f32",
            Self::Add => "simd.add",
            Self::Sub => "simd.sub",
            Self::Mul => "simd.mul",
            Self::Lane(_) => "simd.lane",
            Self::SizeOf => "simd.size_of",
            Self::AlignOf => "simd.align_of",
            Self::Load => "simd.load",
            Self::Store => "simd.store",
            Self::LoadFloat32 => "simd.load_f32",
            Self::StoreFloat32 => "simd.store_f32",
            Self::LoadFloat32Tail => "simd.load_f32_tail",
            Self::StoreFloat32Tail => "simd.store_f32_tail",
            Self::LoadInt32Tail => "simd.load_i32_tail",
            Self::StoreInt32Tail => "simd.store_i32_tail",
        }
    }

    pub const fn is_float32_tail(self) -> bool {
        matches!(self, Self::LoadFloat32Tail | Self::StoreFloat32Tail)
    }

    /// An explicit prefix window has one additional, dynamic lane count.
    pub const fn is_tail(self) -> bool {
        self.is_float32_tail() || matches!(self, Self::LoadInt32Tail | Self::StoreInt32Tail)
    }

    pub const fn memory(self) -> Option<SimdMemory> {
        let element = match self {
            Self::Load | Self::Store | Self::LoadInt32Tail | Self::StoreInt32Tail => SimdElement::Int32,
            Self::LoadFloat32 | Self::StoreFloat32
            | Self::LoadFloat32Tail | Self::StoreFloat32Tail => SimdElement::Float32,
            _ => return None,
        };
        Some(SimdMemory {
            element,
            writes: matches!(self, Self::Store | Self::StoreFloat32 | Self::StoreInt32Tail | Self::StoreFloat32Tail),
        })
    }

    pub const fn effect(self) -> SimdEffect {
        match self.memory() {
            Some(SimdMemory { writes: true, .. }) => SimdEffect::WriteBytes,
            Some(_) => SimdEffect::ReadBytes,
            None => SimdEffect::Value,
        }
    }

    /// Ordered SIMD predicates use the same NaN rule as scalar operators.
    pub const fn ordered_relation(self) -> Option<FloatRelation> {
        match self {
            Self::LessFloat32 => Some(FloatRelation::Less),
            _ => None,
        }
    }

    /// Signed comparison/extrema, whole-lane selection and the scalar mask
    /// crossover share the existing concrete ordinary int32x4 admission.
    pub const fn integer_mask_pipeline(self) -> bool {
        matches!(
            self,
            Self::LessInt32 | Self::SelectInt32 | Self::MaskBits
                | Self::MinInt32 | Self::MaxInt32 | Self::ClampInt32
        )
    }

    pub const fn canonical_float32_arithmetic(self) -> bool {
        matches!(
            self,
            Self::AddFloat32Canonical | Self::SubFloat32Canonical
                | Self::MulFloat32Canonical | Self::DivFloat32Canonical
        )
    }

    pub const fn float32x4_raw_transport(self) -> bool {
        matches!(self, Self::Float32x4ToRawBits | Self::Float32x4FromRawBits)
    }

    pub const fn lane_permutation(self) -> Option<SimdLanePermutation> {
        match self {
            Self::PermuteInt32(p) | Self::PermuteFloat32(p) => Some(p),
            _ => None,
        }
    }

    pub const fn int32_word_op(self) -> bool {
        matches!(self, Self::Int32WordBits(_) | Self::Int32WordShift(_))
    }

    /// These slices do not extend annotation or scoped task proofs.
    pub(crate) const fn ordinary_value_only(self) -> bool {
        matches!(self, Self::LessFloat32 | Self::SelectFloat32 | Self::SumWideInt32 | Self::SumFloat32
            | Self::MinFloat32 | Self::MaxFloat32)
            || self.integer_mask_pipeline() || self.is_tail()
            || self.canonical_float32_arithmetic() || self.float32x4_raw_transport()
            || self.lane_permutation().is_some() || self.int32_word_op()
    }

    /// Source signature, including the compile-time lane operand.
    pub fn signature(self) -> (&'static [Type], Type) {
        const I: Type = Type::Int(IntTy::I32);
        const V: Type = Type::Int32x4;
        const F: Type = Type::Float(FloatTy::F32);
        const VF: Type = Type::Float32x4;
        const FLOAT_CONSTRUCT: &[Type] = &[F, F, F, F];
        const FLOAT_BINARY: &[Type] = &[VF, VF];
        const FLOAT_VECTOR: &[Type] = &[VF];
        const INT_VECTOR: &[Type] = &[V];
        const PERMUTE_INT: &[Type] = &[V, I, I, I, I];
        const PERMUTE_FLOAT: &[Type] = &[VF, I, I, I, I];
        const FLOAT_SELECT: &[Type] = &[V, VF, VF];
        const FLOAT_LANE: &[Type] = &[VF, I];
        const CONSTRUCT: &[Type] = &[I, I, I, I];
        const BINARY: &[Type] = &[V, V];
        const SELECT: &[Type] = &[V, V, V];
        const LANE: &[Type] = &[V, I];
        const QUERY: &[Type] = &[V];
        const LOAD: &[Type] = &[Type::Bytes, I];
        const STORE: &[Type] = &[Type::Bytes, I, V];
        const STORE_FLOAT: &[Type] = &[Type::Bytes, I, VF];
        const LOAD_TAIL: &[Type] = &[Type::Bytes, I, I];
        const STORE_FLOAT_TAIL: &[Type] = &[Type::Bytes, I, I, VF];
        const STORE_INT_TAIL: &[Type] = &[Type::Bytes, I, I, V];
        match self {
            Self::Int32x4 => (CONSTRUCT, V),
            Self::Float32x4 => (FLOAT_CONSTRUCT, VF),
            Self::AddFloat32 | Self::MulFloat32
            | Self::AddFloat32Canonical | Self::SubFloat32Canonical
            | Self::MulFloat32Canonical | Self::DivFloat32Canonical => (FLOAT_BINARY, VF),
            Self::Float32x4ToRawBits => (FLOAT_VECTOR, V),
            Self::Float32x4FromRawBits => (INT_VECTOR, VF),
            Self::PermuteInt32(_) => (PERMUTE_INT, V),
            Self::PermuteFloat32(_) => (PERMUTE_FLOAT, VF),
            Self::Int32WordBits(SimdWordBits::And | SimdWordBits::Or | SimdWordBits::Xor) => (BINARY, V),
            Self::Int32WordBits(SimdWordBits::Not) => (INT_VECTOR, V),
            Self::Int32WordBits(SimdWordBits::Select) => (SELECT, V),
            Self::Int32WordShift(_) => (LANE, V),
            Self::LessFloat32 => (FLOAT_BINARY, V),
            Self::SelectFloat32 => (FLOAT_SELECT, VF),
            Self::LaneFloat32(_) => (FLOAT_LANE, F),
            Self::Add | Self::Sub | Self::Mul | Self::LessInt32
            | Self::MinInt32 | Self::MaxInt32 => (BINARY, V),
            Self::SelectInt32 | Self::ClampInt32 => (SELECT, V),
            Self::MaskBits => (QUERY, Type::UInt(UIntTy::U32)),
            Self::SumWideInt32 => (INT_VECTOR, Type::Int(IntTy::I64)),
            Self::SumFloat32 | Self::MinFloat32 | Self::MaxFloat32 => (FLOAT_VECTOR, F),
            Self::Lane(_) => (LANE, I),
            Self::SizeOf | Self::AlignOf => (QUERY, I),
            Self::Load => (LOAD, V),
            Self::Store => (STORE, Type::Void),
            Self::LoadFloat32 => (LOAD, VF),
            Self::StoreFloat32 => (STORE_FLOAT, Type::Void),
            Self::LoadFloat32Tail => (LOAD_TAIL, VF),
            Self::StoreFloat32Tail => (STORE_FLOAT_TAIL, Type::Void),
            Self::LoadInt32Tail => (LOAD_TAIL, V),
            Self::StoreInt32Tail => (STORE_INT_TAIL, Type::Void),
        }
    }

    /// Only call after resolving local and import shadowing, and module policy.
    pub(crate) fn resolve(name: &str, args: &[Expr]) -> Result<Option<Self>, SimdImmediateError> {
        if !name.starts_with("Simd.") {
            return Ok(None);
        }
        let op = [
            Self::Int32x4,
            Self::Float32x4,
            Self::AddFloat32,
            Self::MulFloat32,
            Self::AddFloat32Canonical,
            Self::SubFloat32Canonical,
            Self::MulFloat32Canonical,
            Self::DivFloat32Canonical,
            Self::Float32x4ToRawBits,
            Self::Float32x4FromRawBits,
            Self::PermuteInt32(SimdLanePermutation::IDENTITY),
            Self::PermuteFloat32(SimdLanePermutation::IDENTITY),
            Self::Int32WordBits(SimdWordBits::And),
            Self::Int32WordBits(SimdWordBits::Or),
            Self::Int32WordBits(SimdWordBits::Xor),
            Self::Int32WordBits(SimdWordBits::Not),
            Self::Int32WordBits(SimdWordBits::Select),
            Self::Int32WordShift(SimdWordShift::pending(SimdWordShiftKind::Left)),
            Self::Int32WordShift(SimdWordShift::pending(SimdWordShiftKind::RightLogical)),
            Self::Int32WordShift(SimdWordShift::pending(SimdWordShiftKind::RightArithmetic)),
            Self::LessFloat32,
            Self::SelectFloat32,
            Self::LessInt32,
            Self::SelectInt32,
            Self::MaskBits,
            Self::MinInt32,
            Self::MaxInt32,
            Self::ClampInt32,
            Self::SumWideInt32,
            Self::SumFloat32,
            Self::MinFloat32,
            Self::MaxFloat32,
            Self::LaneFloat32(0),
            Self::Add,
            Self::Sub,
            Self::Mul,
            Self::Lane(0),
            Self::SizeOf,
            Self::AlignOf,
            Self::Load,
            Self::Store,
            Self::LoadFloat32,
            Self::StoreFloat32,
            Self::LoadFloat32Tail,
            Self::StoreFloat32Tail,
            Self::LoadInt32Tail,
            Self::StoreInt32Tail,
        ]
        .into_iter()
        .find(|op| op.name() == name);
        // Arity errors use the common signature diagnostics in the checker.
        if let (Some(Self::Int32WordShift(shift)), [_, count]) = (op, args) {
            let ExprKind::Int(value @ 0..=31) = count.kind else {
                return Err(SimdImmediateError::ShiftCount(count.span));
            };
            return Ok(Some(Self::Int32WordShift(SimdWordShift {
                kind: shift.kind,
                count: value as u8,
            })));
        }
        if let (Some(op @ (Self::PermuteInt32(_) | Self::PermuteFloat32(_))), [_, a, b, c, d]) =
            (op, args)
        {
            let mut selector = 0u8;
            for (dest, expr) in [a, b, c, d].into_iter().enumerate() {
                let ExprKind::Int(lane @ 0..=3) = expr.kind else {
                    return Err(SimdImmediateError::Lane(expr.span));
                };
                selector |= (lane as u8) << (2 * dest);
            }
            let perm = SimdLanePermutation(selector);
            return Ok(Some(if matches!(op, Self::PermuteInt32(_)) {
                Self::PermuteInt32(perm)
            } else {
                Self::PermuteFloat32(perm)
            }));
        }
        if let (Some(op @ (Self::Lane(_) | Self::LaneFloat32(_))), Some(index)) = (op, args.get(1)) {
            return match index.kind {
                ExprKind::Int(lane @ 0..=3) => {
                    let lane = lane as u8;
                    Ok(Some(if matches!(op, Self::Lane(_)) { Self::Lane(lane) } else { Self::LaneFloat32(lane) }))
                }
                _ => Err(SimdImmediateError::Lane(index.span)),
            };
        }
        Ok(op)
    }

    /// Runtime operands after the checker extracted any immediate.
    pub fn operands(self, args: &[Expr]) -> &[Expr] {
        match (self, args) {
            (Self::Lane(_) | Self::LaneFloat32(_) | Self::Int32WordShift(_), [_, _])
            | (Self::PermuteInt32(_) | Self::PermuteFloat32(_), [_, _, _, _, _]) => &args[..1],
            _ => args,
        }
    }
}

/// The computation width is captured *before* an enclosing numeric promotion.
/// Bits are carried as i64 on both paths, even when interpreted as unsigned.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Integer {
    Signed(IntTy),
    Unsigned(UIntTy),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum IntegerArithmeticError {
    Trap(NumericTrap),
    InvalidOperator,
}

impl IntegerArithmeticError {
    fn message(self) -> &'static str {
        match self {
            Self::Trap(trap) => trap.message(),
            Self::InvalidOperator => "invalid integer operation",
        }
    }
}

impl Integer {
    pub fn of(ty: &Type) -> Option<Self> {
        match ty {
            Type::Int(i) => Some(Self::Signed(*i)),
            Type::UInt(u) => Some(Self::Unsigned(*u)),
            _ => None,
        }
    }

    pub fn bits(self) -> u32 {
        match self {
            Self::Signed(i) => i.bits(),
            Self::Unsigned(u) => u.bits(),
        }
    }

    pub fn ty(self) -> Type {
        match self {
            Self::Signed(i) => Type::Int(i),
            Self::Unsigned(u) => Type::UInt(u),
        }
    }

    pub fn wrap(self, value: i64) -> i64 {
        match self {
            Self::Signed(i) => i.wrap(value),
            Self::Unsigned(u) => u.wrap(value as u64) as i64,
        }
    }

    /// The VM and constant folder deliberately share the fallible operation.
    pub fn arithmetic(self, op: BinOp, a: i64, b: i64) -> Result<i64, &'static str> {
        self.checked_arithmetic(op, a, b).map_err(IntegerArithmeticError::message)
    }

    pub(crate) fn checked_arithmetic(
        self, op: BinOp, a: i64, b: i64,
    ) -> Result<i64, IntegerArithmeticError> {
        use BinOp::*;
        let bits = if let Some(division) = Division::lower(op, matches!(self, Self::Unsigned(_))) {
            division.evaluate(a, b).map_err(IntegerArithmeticError::Trap)?
        } else {
            match op {
                Add => a.wrapping_add(b),
                Sub => a.wrapping_sub(b),
                Mul => a.wrapping_mul(b),
                _ => return Err(IntegerArithmeticError::InvalidOperator),
            }
        };
        Ok(self.wrap(bits))
    }
}

pub fn compound(op: AssignOp) -> Option<BinOp> {
    Some(match op {
        AssignOp::Set => return None,
        AssignOp::Add => BinOp::Add,
        AssignOp::Sub => BinOp::Sub,
        AssignOp::Mul => BinOp::Mul,
        AssignOp::Div => BinOp::Div,
        AssignOp::Mod => BinOp::Mod,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compute {
    pub code: Code,
    pub integer: Option<Integer>,
    // Width of floating arithmetic or a binary64 cast, before contextual coercion.
    float_result: Option<FloatTy>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    Constant(i64),
    Unary(UnOp),
    Binary(BinOp),
    Float32Arithmetic(Float32Arithmetic),
    /// If the first value equals this flag, return it and skip the second.
    StopOn(bool),
    Cast,
    BooleanToInteger,
    /// Destination is Bool even when a later contextual slot erases it.
    IntegerToBoolean(Integer),
    ToFloat32(Float32Cast),
    AwaitSync,
    AwaitTaskJoin(TaskJoinForm),
}

/// Borrow the checked operand trees, without cloning them into a second AST.
/// Only this projection interprets the source shape; the operation is fixed.
pub enum Inputs<'a> {
    Constant(i64),
    Unary(UnOp, &'a Expr),
    Binary(BinOp, &'a Expr, &'a Expr),
    Float32Arithmetic(Float32Arithmetic, &'a Expr, &'a Expr),
    StopOn(bool, &'a Expr, &'a Expr),
    Cast(&'a Expr),
    BooleanToInteger(&'a Expr),
    IntegerToBoolean(Integer, &'a Expr),
    ToFloat32(Float32Cast, &'a Expr),
    AwaitSync(&'a Expr),
    AwaitTaskJoin(TaskJoinOperand<'a>),
}

impl Compute {
    pub(crate) fn lower(
        expr: &Expr,
        ty: &Type,
        types: &[Type],
        resolutions: &[Res],
    ) -> Option<Self> {
        let integer = Integer::of(ty);
        let constant = |e: &Expr| match &e.kind {
            ExprKind::Int(n) => Some(*n),
            _ => match resolutions.get(e.id as usize) {
                Some(Res::Compute {
                    op:
                        Compute {
                            code: Code::Constant(bits),
                            ..
                        },
                }) => Some(*bits),
                _ => None,
            },
        };
        let code = match &expr.kind {
            ExprKind::WideInt(bits) if integer == Some(Integer::Unsigned(UIntTy::U64)) => {
                Code::Constant(*bits as i64)
            }
            ExprKind::Unary { op, .. } => Code::Unary(*op),
            ExprKind::Await(inner)
                if matches!(types.get(inner.id as usize), Some(Type::TaskResult(_))) => return None,
            ExprKind::Await(inner) => TaskJoinForm::classify(inner, types, resolutions)
                .map_or(Code::AwaitSync, Code::AwaitTaskJoin),
            ExprKind::Cast { expr, .. } if integer.is_some()
                && types.get(expr.id as usize) == Some(&Type::Bool) =>
            {
                Code::BooleanToInteger
            }
            ExprKind::Cast { expr, .. } if *ty == Type::Bool => types
                .get(expr.id as usize)
                .and_then(Integer::of)
                .map_or(Code::Cast, Code::IntegerToBoolean),
            ExprKind::Cast { expr, .. } => types
                .get(expr.id as usize)
                .and_then(|source| Float32Cast::lower(source, ty))
                .map_or(Code::Cast, Code::ToFloat32),
            ExprKind::Binary { op: BinOp::And, .. } => Code::StopOn(false),
            ExprKind::Binary { op: BinOp::Or, .. } => Code::StopOn(true),
            ExprKind::Binary { op, left, right } => {
                if let Some(binary32) = (*ty == Type::Float(FloatTy::F32))
                    .then(|| Float32Arithmetic::for_operator(*op))
                    .flatten()
                {
                    Code::Float32Arithmetic(binary32)
                } else {
                    let folded =
                        integer.and_then(|i| i.arithmetic(*op, constant(left)?, constant(right)?).ok());
                    folded.map_or(Code::Binary(*op), Code::Constant)
                }
            }
            _ => return None,
        };
        let float_result = match (code, ty) {
            (Code::Float32Arithmetic(_)
                | Code::Binary(BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod),
                Type::Float(width)) => Some(*width),
            (Code::Cast, Type::Float(FloatTy::F64)) => Some(FloatTy::F64),
            _ => None,
        };
        Some(Self { code, integer, float_result })
    }

    /// True only for a cast whose written destination was binary64.
    pub fn is_float64_cast(self) -> bool {
        self.code == Code::Cast && self.float_result == Some(FloatTy::F64)
    }

    /// The operation produces its checked scalar before promotion or erasure
    /// into an enclosing slot. Other operations still use the contextual type.
    pub fn result_type(self, contextual: Type) -> Type {
        self.integer.map(Integer::ty)
            .or_else(|| self.float_result.map(Type::Float))
            .unwrap_or(contextual)
    }

    pub fn bind(self, expr: &Expr) -> Result<Inputs<'_>, &'static str> {
        Ok(match (self.code, &expr.kind) {
            (Code::Constant(bits), ExprKind::Binary { .. } | ExprKind::WideInt(_)) => {
                Inputs::Constant(bits)
            }
            (Code::Unary(op), ExprKind::Unary { expr, .. }) => Inputs::Unary(op, expr),
            (Code::Binary(op), ExprKind::Binary { left, right, .. }) => {
                Inputs::Binary(op, left, right)
            }
            (Code::Float32Arithmetic(op), ExprKind::Binary { left, right, .. }) => {
                Inputs::Float32Arithmetic(op, left, right)
            }
            (Code::StopOn(stop), ExprKind::Binary { left, right, .. }) => {
                Inputs::StopOn(stop, left, right)
            }
            (Code::Cast, ExprKind::Cast { expr, .. }) => Inputs::Cast(expr),
            (Code::BooleanToInteger, ExprKind::Cast { expr, .. }) if self.integer.is_some() => {
                Inputs::BooleanToInteger(expr)
            }
            (Code::IntegerToBoolean(source), ExprKind::Cast { expr, .. }) if self.integer.is_none() => {
                Inputs::IntegerToBoolean(source, expr)
            }
            (Code::ToFloat32(cast), ExprKind::Cast { expr, .. }) => {
                Inputs::ToFloat32(cast, expr)
            }
            (Code::AwaitSync, ExprKind::Await(inner)) => Inputs::AwaitSync(inner),
            (Code::AwaitTaskJoin(form), ExprKind::Await(inner)) => {
                Inputs::AwaitTaskJoin(form.bind(inner).ok_or("invalid checked Task join operand")?)
            }
            _ => return Err("invalid checked instruction operands"),
        })
    }

    pub fn opcode(self) -> &'static str {
        use BinOp::*;
        match self.code {
            Code::Constant(_) => "const.integer",
            Code::Unary(UnOp::Not) => "not",
            Code::Unary(UnOp::Neg) => "neg",
            Code::StopOn(false) => "and.short",
            Code::StopOn(true) => "or.short",
            Code::Cast | Code::BooleanToInteger | Code::IntegerToBoolean(_) | Code::ToFloat32(_) => "cast",
            Code::AwaitSync => "await.sync",
            Code::AwaitTaskJoin(_) => "await.task.join.sync",
            Code::Float32Arithmetic(op) => op.opcode(),
            Code::Binary(op) => match op {
                Add => "add",
                Sub => "sub",
                Mul => "mul",
                Div => "div",
                Mod => "rem",
                Eq => "eq",
                Ne => "ne",
                Lt => "lt",
                Le => "le",
                Gt => "gt",
                Ge => "ge",
                And => "and",
                Or => "or",
            },
        }
    }
}
