use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IntTy {
    I8,
    I16,
    I32,
    I64,
}

impl IntTy {
    pub fn name(self) -> &'static str {
        match self {
            IntTy::I8 => "int8",
            IntTy::I16 => "int16",
            IntTy::I32 => "int32",
            IntTy::I64 => "int64",
        }
    }

    pub fn bits(self) -> u32 {
        match self {
            IntTy::I8 => 8,
            IntTy::I16 => 16,
            IntTy::I32 => 32,
            IntTy::I64 => 64,
        }
    }

    pub fn min(self) -> i64 {
        match self {
            IntTy::I8 => i8::MIN as i64,
            IntTy::I16 => i16::MIN as i64,
            IntTy::I32 => i32::MIN as i64,
            IntTy::I64 => i64::MIN,
        }
    }

    pub fn max(self) -> i64 {
        match self {
            IntTy::I8 => i8::MAX as i64,
            IntTy::I16 => i16::MAX as i64,
            IntTy::I32 => i32::MAX as i64,
            IntTy::I64 => i64::MAX,
        }
    }

    pub fn wrap(self, value: i64) -> i64 {
        match self {
            IntTy::I8 => value as i8 as i64,
            IntTy::I16 => value as i16 as i64,
            IntTy::I32 => value as i32 as i64,
            IntTy::I64 => value,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UIntTy {
    U8,
    U16,
    U32,
    U64,
}

impl UIntTy {
    pub fn name(self) -> &'static str {
        match self {
            UIntTy::U8 => "uint8",
            UIntTy::U16 => "uint16",
            UIntTy::U32 => "uint32",
            UIntTy::U64 => "uint64",
        }
    }

    pub fn bits(self) -> u32 {
        match self {
            UIntTy::U8 => 8,
            UIntTy::U16 => 16,
            UIntTy::U32 => 32,
            UIntTy::U64 => 64,
        }
    }

    pub fn max(self) -> u64 {
        match self {
            UIntTy::U8 => u8::MAX as u64,
            UIntTy::U16 => u16::MAX as u64,
            UIntTy::U32 => u32::MAX as u64,
            UIntTy::U64 => u64::MAX,
        }
    }

    pub fn wrap(self, value: u64) -> u64 {
        match self {
            UIntTy::U8 => value as u8 as u64,
            UIntTy::U16 => value as u16 as u64,
            UIntTy::U32 => value as u32 as u64,
            UIntTy::U64 => value,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FloatTy {
    F32,
    F64,
}

impl FloatTy {
    pub fn name(self) -> &'static str {
        match self {
            FloatTy::F32 => "float32",
            FloatTy::F64 => "float64",
        }
    }
}

/// Fixed signed/unsigned payload widths shared by every inline sum arm.
/// A full-width lane selects the separate-tag carrier.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u8)]
pub enum SumWidth {
    W8 = 8,
    W16 = 16,
    W32 = 32,
    W64 = 64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SumPayload {
    Bool,
    Signed(SumWidth),
    Unsigned(SumWidth),
    /// An ordinary checked Option float; Result remains integer/bool only.
    Float(FloatTy),
    /// Owned handle payloads admitted only by Result (string / byte[]).
    OwnedStr,
    OwnedBytes,
}

impl SumPayload {
    // Keep the existing Result and integer-only ownership proof classifier.
    pub fn from_type(ty: &Type) -> Option<Self> {
        use SumWidth::*;
        Some(match ty {
            Type::Bool => Self::Bool,
            Type::Int(IntTy::I8) => Self::Signed(W8),
            Type::Int(IntTy::I16) => Self::Signed(W16),
            Type::Int(IntTy::I32) => Self::Signed(W32),
            Type::Int(IntTy::I64) => Self::Signed(W64),
            Type::UInt(UIntTy::U8) => Self::Unsigned(W8),
            Type::UInt(UIntTy::U16) => Self::Unsigned(W16),
            Type::UInt(UIntTy::U32) => Self::Unsigned(W32),
            Type::UInt(UIntTy::U64) => Self::Unsigned(W64),
            _ => return None,
        })
    }

    pub fn from_option_scalar(ty: &Type) -> Option<Self> {
        match ty {
            Type::Float(width) => Some(Self::Float(*width)),
            _ => Self::from_type(ty),
        }
    }

    pub fn from_result_payload(ty: &Type) -> Option<Self> {
        match ty {
            Type::Str => Some(Self::OwnedStr),
            Type::Bytes => Some(Self::OwnedBytes),
            _ => Self::from_type(ty),
        }
    }

    pub const fn is_owned(self) -> bool {
        matches!(self, Self::OwnedStr | Self::OwnedBytes)
    }

    pub const fn is_unsigned(self) -> bool {
        matches!(self, Self::Unsigned(_))
    }

    pub const fn ty(self) -> Type {
        use SumWidth::*;
        match self {
            Self::Bool => Type::Bool,
            Self::Signed(W8) => Type::Int(IntTy::I8),
            Self::Signed(W16) => Type::Int(IntTy::I16),
            Self::Signed(W32) => Type::Int(IntTy::I32),
            Self::Signed(W64) => Type::Int(IntTy::I64),
            Self::Unsigned(W8) => Type::UInt(UIntTy::U8),
            Self::Unsigned(W16) => Type::UInt(UIntTy::U16),
            Self::Unsigned(W32) => Type::UInt(UIntTy::U32),
            Self::Unsigned(W64) => Type::UInt(UIntTy::U64),
            Self::Float(width) => Type::Float(width),
            Self::OwnedStr => Type::Str,
            Self::OwnedBytes => Type::Bytes,
        }
    }

    pub const fn bits(self) -> u8 {
        match self {
            Self::Bool => 1,
            Self::Signed(width) | Self::Unsigned(width) => width as u8,
            Self::Float(FloatTy::F32) => 32,
            Self::Float(FloatTy::F64) => 64,
            Self::OwnedStr | Self::OwnedBytes => 64,
        }
    }

    pub const fn mask(self) -> u64 { u64::MAX >> (64 - self.bits()) }

    /// Stable wire codec for inline-sum layout descriptors in WBC immediates.
    pub const fn code(self) -> u32 {
        match self {
            Self::Bool => 0,
            Self::Signed(SumWidth::W8) => 1,
            Self::Signed(SumWidth::W16) => 2,
            Self::Signed(SumWidth::W32) => 3,
            Self::Signed(SumWidth::W64) => 4,
            Self::Unsigned(SumWidth::W8) => 5,
            Self::Unsigned(SumWidth::W16) => 6,
            Self::Unsigned(SumWidth::W32) => 7,
            Self::Unsigned(SumWidth::W64) => 8,
            Self::Float(FloatTy::F32) => 9,
            Self::Float(FloatTy::F64) => 10,
            Self::OwnedStr => 11,
            Self::OwnedBytes => 12,
        }
    }

    pub const fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            0 => Self::Bool,
            1 => Self::Signed(SumWidth::W8),
            2 => Self::Signed(SumWidth::W16),
            3 => Self::Signed(SumWidth::W32),
            4 => Self::Signed(SumWidth::W64),
            5 => Self::Unsigned(SumWidth::W8),
            6 => Self::Unsigned(SumWidth::W16),
            7 => Self::Unsigned(SumWidth::W32),
            8 => Self::Unsigned(SumWidth::W64),
            9 => Self::Float(FloatTy::F32),
            10 => Self::Float(FloatTy::F64),
            11 => Self::OwnedStr,
            12 => Self::OwnedBytes,
            _ => return None,
        })
    }
}

/// Shape is independent of storage: both backends consume the checked carrier,
/// never decide whether a raw scalar bit is a tag from the spelling of a call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SumCarrier {
    Packed { tag_mask: u64 },
    SplitU64,
    /// A retained local Rc handle, or zero for the empty variant (native only).
    RcNiche,
    /// A refcounted boxed Result cell with explicit tag and one payload slot.
    OwnedResult,
}

/// Checked, unboxed inline sum. Existing narrow layouts keep their one word.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum InlineSum {
    Option(SumPayload),
    RcOptionI64,
    Result(SumPayload, SumPayload),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InlineFamily {
    Option,
    Result,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InlineVariant {
    None,
    Some,
    Ok,
    Err,
}

impl InlineFamily {
    pub fn from_namespace(name: &str) -> Option<Self> {
        match name { "Option" => Some(Self::Option), "Result" => Some(Self::Result), _ => None }
    }

    pub const fn default_layout(self) -> InlineSum {
        match self {
            Self::Option => InlineSum::Option(SumPayload::Bool),
            Self::Result => InlineSum::Result(SumPayload::Signed(SumWidth::W32), SumPayload::Signed(SumWidth::W32)),
        }
    }

    pub const fn variants(self) -> [InlineVariant; 2] {
        match self {
            Self::Option => [InlineVariant::None, InlineVariant::Some],
            Self::Result => [InlineVariant::Ok, InlineVariant::Err],
        }
    }
}

impl InlineSum {
    pub fn from_option_type(payload: &Type) -> Option<Self> {
        match payload {
            Type::Rc(inner) if **inner == Type::Int(IntTy::I64) => Some(Self::RcOptionI64),
            _ => SumPayload::from_option_scalar(payload).map(Self::Option),
        }
    }

    /// Explicit ordinary class storage admits only these non-owning
    /// one-word Option layouts. Split, reference and Result carriers
    /// require a separate storage and lifetime contract.
    #[doc(hidden)]
    pub const fn is_explicit_class_field(self) -> bool {
        matches!(self, Self::Option(
            SumPayload::Bool | SumPayload::Signed(SumWidth::W32) | SumPayload::Unsigned(SumWidth::W32)
        ))
    }

    pub const fn owns_rc(self) -> bool { matches!(self, Self::RcOptionI64) }

    pub const fn float_option(self) -> Option<FloatTy> {
        match self {
            Self::Option(SumPayload::Float(width)) => Some(width),
            _ => None,
        }
    }

    /// Pattern bindings use the semantic payload; scalar bit packing still
    /// uses the separate scalar codec.
    pub fn payload_type(self, variant: InlineVariant) -> Option<Type> {
        match (self, variant) {
            (Self::RcOptionI64, InlineVariant::Some) => Some(Type::Rc(Box::new(Type::Int(IntTy::I64)))),
            _ => self.payload(variant).map(SumPayload::ty),
        }
    }

    /// Binary32 scoring uses the existing packed scalar carrier. Other float
    /// Result layouts stay outside the checked ordinary sum contract.
    pub fn from_result_types(ok: &Type, err: &Type) -> Option<Self> {
        if matches!((ok, err), (Type::Float(FloatTy::F32), Type::Int(IntTy::I32))) {
            return Some(Self::Result(SumPayload::Float(FloatTy::F32), SumPayload::Signed(SumWidth::W32)));
        }
        if let (Some(ok), Some(err)) = (
            SumPayload::from_result_payload(ok),
            SumPayload::from_result_payload(err),
        ) {
            // Owned handles are admitted only in the boxed Result carrier;
            // exactly one owned arm keeps payload ownership unambiguous.
            if ok.is_owned() && err.is_owned() {
                return None;
            }
            return Some(Self::Result(ok, err));
        }
        None
    }

    pub const fn has_owned_payload(self) -> bool {
        matches!(self, Self::Result(ok, err) if ok.is_owned() || err.is_owned())
    }

    pub const fn is_owned_result(self) -> bool {
        self.has_owned_payload()
    }

    pub const fn is_float32_result(self) -> bool {
        matches!(self, Self::Result(SumPayload::Float(FloatTy::F32), SumPayload::Signed(SumWidth::W32)))
    }

    /// Old ownership proofs admit only the original bool/integer lanes.
    pub const fn is_bool_int_result(self) -> bool {
        matches!(self, Self::Result(
            SumPayload::Bool | SumPayload::Signed(_) | SumPayload::Unsigned(_),
            SumPayload::Bool | SumPayload::Signed(_) | SumPayload::Unsigned(_),
        ))
    }

    /// Which Result tag owns a heap payload (0 = Ok, 1 = Err), if any.
    pub const fn owned_payload_tag(self) -> Option<i64> {
        match self {
            Self::Result(ok, _) if ok.is_owned() => Some(0),
            Self::Result(_, err) if err.is_owned() => Some(1),
            _ => None,
        }
    }

    pub const fn owned_result_kind(self) -> Option<u8> {
        match self {
            Self::Result(SumPayload::OwnedStr, _) => Some(1),
            Self::Result(SumPayload::OwnedBytes, _) => Some(2),
            Self::Result(_, SumPayload::OwnedStr) => Some(1),
            Self::Result(_, SumPayload::OwnedBytes) => Some(2),
            _ => None,
        }
    }

    pub const fn ty(self) -> Type { Type::InlineSum(self) }

    pub const fn family(self) -> InlineFamily {
        match self {
            Self::Option(_) | Self::RcOptionI64 => InlineFamily::Option,
            Self::Result(..) => InlineFamily::Result,
        }
    }

    pub fn carrier(self) -> SumCarrier {
        let width = match self {
            Self::Option(payload) => payload.bits(),
            Self::RcOptionI64 => return SumCarrier::RcNiche,
            Self::Result(ok, err) if ok.is_owned() || err.is_owned() => return SumCarrier::OwnedResult,
            Self::Result(ok, err) => ok.bits().max(err.bits()),
        };
        if width == 64 {
            SumCarrier::SplitU64
        } else {
            SumCarrier::Packed { tag_mask: 1u64 << width }
        }
    }

    /// The tag of an existing one-word specialization. A split carrier has
    /// no tag bit in its payload word.
    pub fn tag_mask(self) -> u64 {
        let SumCarrier::Packed { tag_mask } = self.carrier() else {
            panic!("this inline sum does not carry a tag bit in the payload word");
        };
        tag_mask
    }

    pub fn tag(self, variant: InlineVariant) -> u64 {
        debug_assert_eq!(self.family(), variant.family());
        if variant.is_high_tag() { self.tag_mask() } else { 0 }
    }

    pub fn variant(self, word: u64) -> InlineVariant {
        self.family().variants()[usize::from(word & self.tag_mask() != 0)]
    }

    pub const fn payload(self, variant: InlineVariant) -> Option<SumPayload> {
        match (self, variant) {
            (Self::Option(p), InlineVariant::Some) | (Self::Result(p, _), InlineVariant::Ok)
                | (Self::Result(_, p), InlineVariant::Err) => Some(p),
            _ => None,
        }
    }

    /// Stable wire codec used by WBC sum opcodes. The layout is always
    /// decoded and revalidated before a host value is constructed.
    pub const fn code(self) -> u32 {
        match self {
            Self::Option(payload) => 1 + payload.code(),
            Self::RcOptionI64 => 14,
            Self::Result(ok, err) => 15 + ok.code() * 13 + err.code(),
        }
    }

    pub const fn from_code(code: u32) -> Option<Self> {
        if code >= 1 && code <= 13 {
            let Some(payload) = SumPayload::from_code(code - 1) else {
                return None;
            };
            if payload.is_owned() {
                return None;
            }
            return Some(Self::Option(payload));
        }
        if code == 14 {
            return Some(Self::RcOptionI64);
        }
        if code < 15 || code > 15 + 12 * 13 + 12 {
            return None;
        }
        let packed = code - 15;
        let Some(ok) = SumPayload::from_code(packed / 13) else {
            return None;
        };
        let Some(err) = SumPayload::from_code(packed % 13) else {
            return None;
        };
        if ok.is_owned() && err.is_owned() {
            return None;
        }
        let has_float = matches!(ok, SumPayload::Float(_)) || matches!(err, SumPayload::Float(_));
        if has_float
            && !matches!(
                (ok, err),
                (SumPayload::Float(FloatTy::F32), SumPayload::Signed(SumWidth::W32))
            )
        {
            return None;
        }
        Some(Self::Result(ok, err))
    }
}

impl fmt::Display for InlineSum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Option(payload) => write!(f, "Option<{}>", payload.ty()),
            Self::RcOptionI64 => f.write_str("Option<rc<int64>>"),
            Self::Result(ok, err) => write!(f, "Result<{}, {}>", ok.ty(), err.ty()),
        }
    }
}

impl InlineVariant {
    pub fn from_member(namespace: &str, name: &str) -> Option<Self> {
        match (namespace, name) {
            ("Option", "None") => Some(Self::None),
            ("Option", "Some") => Some(Self::Some),
            ("Result", "Ok") => Some(Self::Ok),
            ("Result", "Error") => Some(Self::Err),
            _ => None,
        }
    }
    pub const fn family(self) -> InlineFamily {
        match self {
            Self::None | Self::Some => InlineFamily::Option,
            Self::Ok | Self::Err => InlineFamily::Result,
        }
    }
    pub const fn is_high_tag(self) -> bool { matches!(self, Self::Some | Self::Err) }
    pub const fn has_payload(self) -> bool { !matches!(self, Self::None) }
    pub fn pattern_name(self) -> &'static str {
        match self {
            Self::None => "Option.None()",
            Self::Some => "Option.Some(_)",
            Self::Ok => "Result.Ok(_)",
            Self::Err => "Result.Error(_)",
        }
    }
}

/// A field declaration keeps the resolved nominal key. A register descriptor
/// needs only the physical tag after the declaration has been verified.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FixedArrayElement<Key = String> {
    Int32,
    Int64,
    Float32,
    UInt32,
    UInt64,
    Record(Key),
}

impl FixedArrayElement {
    pub fn ty(&self) -> Type {
        match self {
            Self::Int32 => Type::Int(IntTy::I32),
            Self::Int64 => Type::Int(IntTy::I64),
            Self::UInt32 => Type::UInt(UIntTy::U32),
            Self::UInt64 => Type::UInt(UIntTy::U64),
            Self::Float32 => Type::Float(FloatTy::F32),
            Self::Record(key) => Type::Struct(key.clone()),
        }
    }

    pub(crate) fn storage(&self) -> FixedArrayElement<()> {
        match self {
            Self::Int32 => FixedArrayElement::Int32,
            Self::Int64 => FixedArrayElement::Int64,
            Self::UInt32 => FixedArrayElement::UInt32,
            Self::UInt64 => FixedArrayElement::UInt64,
            Self::Float32 => FixedArrayElement::Float32,
            Self::Record(_) => FixedArrayElement::Record(()),
        }
    }
}

/// Field-only value-array shape; never a heap Array or first-class ABI slot.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FixedFieldArray {
    pub element: FixedArrayElement,
    count: u8,
}

impl FixedFieldArray {
    pub(crate) fn new(element: FixedArrayElement, count: i64) -> Option<Self> {
        (1..=4).contains(&count).then_some(Self { element, count: count as u8 })
    }

    pub fn count(&self) -> usize {
        usize::from(self.count)
    }
}

/// Closed scalar kinds accepted by the private checked packed sequence family.
/// All use four-byte lanes, but their checked types and scalar codecs differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PackedElement {
    F32,
    I32,
    U32,
}

impl PackedElement {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            "float32" => Some(Self::F32),
            "int32" => Some(Self::I32),
            "uint32" => Some(Self::U32),
            _ => None,
        }
    }

    pub const fn scalar(self) -> Type {
        match self {
            Self::F32 => Type::Float(FloatTy::F32),
            Self::I32 => Type::Int(IntTy::I32),
            Self::U32 => Type::UInt(UIntTy::U32),
        }
    }

    pub(crate) const fn list(self) -> Type {
        match self {
            Self::F32 => Type::PackedFloat32List,
            Self::I32 => Type::PackedInt32List,
            Self::U32 => Type::PackedUInt32List,
        }
    }

    pub(crate) const fn read(self) -> Type {
        match self {
            Self::F32 => Type::PackedFloat32Read,
            Self::I32 => Type::PackedInt32Read,
            Self::U32 => Type::PackedUInt32Read,
        }
    }

    pub(crate) const fn write(self) -> Type {
        match self {
            Self::F32 => Type::PackedFloat32Write,
            Self::I32 => Type::PackedInt32Write,
            Self::U32 => Type::PackedUInt32Write,
        }
    }
}

/// Semantic type. Literal types are resolved before code generation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Void,
    Bool,
    /// Checked inline specialization; no general optional storage is implied.
    InlineSum(InlineSum),
    Int(IntTy),
    /// Packed four-lane signed integer, not a scalar numeric type.
    Int32x4,
    /// Packed four-lane binary32 value, not a scalar or private carrier.
    Float32x4,
    UInt(UIntTy),
    Float(FloatTy),
    Str,
    Json,
    /// Owned mutable byte buffer (`byte[]`).
    Bytes,
    /// Zero-copy view over a bytes buffer.
    MemView,
    Array(Box<Type>),
    FixedFieldArray(FixedFieldArray),
    /// Identity for one private, scoped packed place, not a generic List.
    PackedFloat32List,
    /// A protected local range of one packed owner; has no value carrier.
    PackedFloat32Read,
    /// An exclusive local range of one packed owner; has no value carrier.
    PackedFloat32Write,
    /// Checked integer packed places have the same lifetime restrictions.
    PackedInt32List,
    PackedInt32Read,
    PackedInt32Write,
    PackedUInt32List,
    PackedUInt32Read,
    PackedUInt32Write,
    List(Box<Type>),
    Map(Box<Type>, Box<Type>),
    Set(Box<Type>),
    Queue(Box<Type>),
    /// Read-only view of a list or array. Values are still backed by the same
    /// runtime container, but the checker rejects mutating methods.
    ReadOnlyList(Box<Type>),
    ReadOnlyMap(Box<Type>, Box<Type>),
    ReadOnlySet(Box<Type>),
    /// Multi-producer / multi-consumer channel.
    Channel(Box<Type>),
    /// Single-threaded explicit strong reference handle (`rc<T>`).
    Rc(Box<Type>),
    /// Cross-threaded explicit strong reference handle (`arc<T>`).
    Arc(Box<Type>),
    /// Weak handle (`weak<T>`), upgradeable back to the strong handle.
    Weak(Box<Type>),
    /// Optional owning strong handle: `Option<Rc<T>>` (local Rc lane).
    /// Carries the same generic `LocalRcOption` runtime value as the int64
    /// rc-option lane; the payload type is the strong handle itself.
    RcOption(Box<Type>),
    /// Frame arena handle: a batch of slots released together on `end()`.
    Arena,
    /// Reference into a slot owned by an arena.
    ArenaRef(Box<Type>),
    /// Kotlin-style structured concurrency handle.
    Task,
    /// Nominal checked task with a result, never the legacy status handle.
    TaskResult(Box<Type>),
    /// Cooperative cancellation token.
    Cancellation,
    /// Raw FFI pointer (`ptr`). Only valid inside an `extern` DLL binding;
    /// the caller owns the pointed-to lifetime.
    Ptr,
    /// Fully qualified struct key, e.g. `m0::Vec2`.
    Struct(String),
    /// Fully qualified enum key, e.g. `m0::Color`. Values are carried as
    /// plain integers; the checker enforces the closed set at the boundary.
    Enum(String),
    /// Private nominal tagged value, never an integer or built-in sum.
    PayloadEnum(String),
    /// Function reference: parameter types and return type.
    Fn(Vec<Type>, Box<Type>),
    /// Explicit top type: every value is assignable to `any`, but `any` only
    /// flows back to a concrete type through a checked `as` cast.
    Any,
    /// Internal generic erasure boundary. Usually compatible in both
    /// directions, except where a checked type cannot be restored from erasure.
    TypeParam,
    /// A non-erasing parameter of a checked generic declaration. Qualified
    /// identity is project-local and exists only during template checking.
    GenericSlot { declaration: String, ordinal: usize },
    LitInt(i64),
    LitFloat(u64),
    Error,
}

impl Type {
    pub fn from_name(name: &str) -> Option<Type> {
        Some(match name {
            "void" => Type::Void,
            "bool" => Type::Bool,
            // Canonical Go-style names only. Short forms such as `i32` are
            // rejected so the language has one spelling per type.
            "int" => Type::Int(IntTy::I64),
            "int8" => Type::Int(IntTy::I8),
            "int16" => Type::Int(IntTy::I16),
            "int32" => Type::Int(IntTy::I32),
            "int32x4" => Type::Int32x4,
            "float32x4" => Type::Float32x4,
            "int64" => Type::Int(IntTy::I64),
            "uint" => Type::UInt(UIntTy::U64),
            "uint8" => Type::UInt(UIntTy::U8),
            "uint16" => Type::UInt(UIntTy::U16),
            "uint32" => Type::UInt(UIntTy::U32),
            "uint64" => Type::UInt(UIntTy::U64),
            "byte" => Type::UInt(UIntTy::U8),
            "rune" => Type::Int(IntTy::I32),
            "float" => Type::Float(FloatTy::F64),
            "float32" => Type::Float(FloatTy::F32),
            "float64" => Type::Float(FloatTy::F64),
            "string" => Type::Str,
            "json" => Type::Json,
            "byte[]" | "bytes" => Type::Bytes,
            "memview" => Type::MemView,
            "ptr" => Type::Ptr,
            "any" => Type::Any,
            "Task" => Type::Task,
            "Cancellation" | "CancellationToken" => Type::Cancellation,
            _ => return None,
        })
    }

    pub fn is_int(&self) -> bool {
        matches!(self, Type::Int(_) | Type::UInt(_) | Type::LitInt(_))
    }

    pub fn is_float(&self) -> bool {
        matches!(self, Type::Float(_) | Type::LitFloat(_))
    }

    pub fn is_numeric(&self) -> bool {
        self.is_int() || self.is_float()
    }

    pub const fn is_simd128(&self) -> bool {
        matches!(self, Self::Int32x4 | Self::Float32x4)
    }

    pub fn contains_int32x4(&self) -> bool {
        self.contains_vector(|ty| *ty == Self::Int32x4)
    }

    pub fn contains_payload_enum(&self) -> bool {
        match self {
            Self::PayloadEnum(_) => true,
            Self::Array(t) | Self::List(t) | Self::Set(t) | Self::Queue(t)
            | Self::ReadOnlyList(t) | Self::ReadOnlySet(t) | Self::Channel(t)
            | Self::Rc(t) | Self::Arc(t) | Self::Weak(t) | Self::RcOption(t) | Self::ArenaRef(t) => t.contains_payload_enum(),
            Self::Map(k, v) | Self::ReadOnlyMap(k, v) => {
                k.contains_payload_enum() || v.contains_payload_enum()
            }
            Self::Fn(params, ret) => ret.contains_payload_enum() || params.iter().any(Self::contains_payload_enum),
            _ => false,
        }
    }

    pub fn contains_simd128(&self) -> bool {
        self.contains_vector(Self::is_simd128)
    }

    /// Inspect structural types; nominal class fields need their project definitions.
    fn contains_vector(&self, predicate: fn(&Type) -> bool) -> bool {
        match self {
            Type::Int32x4 | Type::Float32x4 => predicate(self),
            Type::Array(t) | Type::List(t) | Type::Set(t) | Type::Queue(t)
            | Type::ReadOnlyList(t) | Type::ReadOnlySet(t) | Type::Channel(t)
            | Type::Rc(t) | Type::Arc(t) | Type::Weak(t) | Type::RcOption(t) | Type::ArenaRef(t) => t.contains_vector(predicate),
            Type::Map(k, v) | Type::ReadOnlyMap(k, v) => {
                k.contains_vector(predicate) || v.contains_vector(predicate)
            }
            Type::Fn(params, ret) => {
                ret.contains_vector(predicate) || params.iter().any(|ty| ty.contains_vector(predicate))
            }
            _ => false,
        }
    }

    /// A channel's opaque runtime handle cannot witness its payload type.
    /// Inspect structural wrappers, not nominal types with independent identities.
    fn contains_channel(&self) -> bool {
        match self {
            Self::Channel(_) => true,
            Self::Array(t) | Self::List(t) | Self::Set(t) | Self::Queue(t)
            | Self::ReadOnlyList(t) | Self::ReadOnlySet(t)
            | Self::Rc(t) | Self::Arc(t) | Self::Weak(t) | Self::RcOption(t) | Self::ArenaRef(t) => t.contains_channel(),
            Self::Map(k, v) | Self::ReadOnlyMap(k, v) => k.contains_channel() || v.contains_channel(),
            Self::Fn(params, ret) => ret.contains_channel() || params.iter().any(Self::contains_channel),
            _ => false,
        }
    }

    /// Catch both direct erasure and the inner erasure admitted by legacy
    /// compatible ownership and read-only conversions.
    pub(crate) fn restores_erased_channel(&self, target: &Self) -> bool {
        match (self, target) {
            (Self::Any | Self::TypeParam, wanted) => wanted.contains_channel(),
            (Self::Array(from) | Self::List(from) | Self::ReadOnlyList(from), Self::ReadOnlyList(to))
            | (Self::Rc(from), Self::Rc(to))
            | (Self::Arc(from), Self::Arc(to))
            | (Self::Weak(from), Self::Weak(to))
            | (Self::RcOption(from), Self::RcOption(to))
            | (Self::ArenaRef(from), Self::ArenaRef(to)) => from.restores_erased_channel(to),
            _ => false,
        }
    }

    // Scalar-only compatibility is separate. These values require a
    // qualified declaration, function signature, or custody-bearing type
    // that a surrounding aggregate's runtime tag does not authenticate.
    fn carries_checked_identity(&self) -> bool {
        use Type::*;
        match self {
            Struct(_) | Enum(_) | PayloadEnum(_) | Fn(_, _) | Rc(_) | Arc(_)
            | Weak(_) | RcOption(_) | ArenaRef(_) | Channel(_) | TaskResult(_) | Arena | Task
            | Cancellation | Ptr | MemView => true,
            Array(t) | List(t) | ReadOnlyList(t) | Set(t) | ReadOnlySet(t) | Queue(t) => {
                t.carries_checked_identity()
            }
            Map(k, v) | ReadOnlyMap(k, v) => k.carries_checked_identity() || v.carries_checked_identity(),
            _ => false,
        }
    }

    /// A direct Any-to-class cast checks the concrete declaration (or
    /// implemented interface) in the runtime. An outer collection/owner
    /// tag cannot prove a contained identity, or a function's signature.
    /// Legacy erased generic slots do not perform the direct Any check.
    pub(crate) fn restores_erased_checked_identity(&self, target: &Self) -> bool {
        self.restores_erased_checked_identity_in(target, false)
    }

    fn restores_erased_checked_identity_in(&self, target: &Self, inside_carrier: bool) -> bool {
        use Type::*;
        match (self, target) {
            (Any | TypeParam, wanted) => {
                if inside_carrier || matches!(self, TypeParam) {
                    return wanted.carries_checked_identity();
                }
                match wanted {
                    Fn(_, _) => true,
                    Array(t) | List(t) | ReadOnlyList(t) | Set(t) | ReadOnlySet(t) | Queue(t)
                    | Rc(t) | Arc(t) | Weak(t) | RcOption(t) | ArenaRef(t) | Channel(t) | TaskResult(t) => {
                        t.carries_checked_identity()
                    }
                    Map(k, v) | ReadOnlyMap(k, v) => {
                        k.carries_checked_identity() || v.carries_checked_identity()
                    }
                    _ => false,
                }
            }
            (Array(a), Array(b)) | (List(a), List(b)) | (Set(a), Set(b)) | (Queue(a), Queue(b))
            | (Array(a) | List(a) | ReadOnlyList(a), ReadOnlyList(b))
            | (Set(a) | ReadOnlySet(a), ReadOnlySet(b))
            | (Rc(a), Rc(b)) | (Arc(a), Arc(b)) | (Weak(a), Weak(b)) | (RcOption(a), RcOption(b)) | (ArenaRef(a), ArenaRef(b)) => {
                a.restores_erased_checked_identity_in(b, true)
            }
            (Map(ak, av), Map(bk, bv))
            | (Map(ak, av) | ReadOnlyMap(ak, av), ReadOnlyMap(bk, bv)) => {
                ak.restores_erased_checked_identity_in(bk, true)
                    || av.restores_erased_checked_identity_in(bv, true)
            }
            _ => false,
        }
    }

    pub fn direct_inline_sum(&self) -> Option<InlineSum> {
        match self {
            Type::InlineSum(layout) => Some(*layout),
            _ => None,
        }
    }

    /// The strong handle carried by an `Option<Rc<T>>` class-lane carrier.
    pub fn rc_option_handle(&self) -> Option<&Type> {
        match self {
            Type::RcOption(handle) => Some(handle),
            _ => None,
        }
    }

    /// True for any optional owning strong handle, inline or class-lane.
    pub fn owns_rc_handle(&self) -> bool {
        matches!(self, Type::RcOption(_))
            || self.direct_inline_sum().is_some_and(InlineSum::owns_rc)
    }

    /// The one-word pointer-niche carrier used by every optional owning
    /// strong reference (`Option<rc<int64>>` and class-lane `Option<Rc<Class>>`).
    pub fn option_reference_layout(&self) -> Option<InlineSum> {
        match self {
            Type::RcOption(_) => Some(InlineSum::RcOptionI64),
            _ => self.direct_inline_sum().filter(|layout| layout.owns_rc()),
        }
    }

    /// Payload type bound by an `Option.Some(...)` pattern for an optional
    /// owning strong reference. Class-lane handles carry their concrete
    /// `Rc<Class>` type, not the fixed int64 control block.
    pub fn option_reference_payload_type(&self) -> Option<Type> {
        match self {
            Type::RcOption(handle) => Some((**handle).clone()),
            _ => self.option_reference_layout()?.payload_type(InlineVariant::Some),
        }
    }

    pub fn inline_sum(&self) -> Option<InlineSum> {
        match self {
            Type::Array(t) | Type::List(t) | Type::Set(t) | Type::Queue(t)
            | Type::ReadOnlyList(t) | Type::ReadOnlySet(t) | Type::Channel(t)
            | Type::Rc(t) | Type::Arc(t) | Type::Weak(t) | Type::RcOption(t) | Type::ArenaRef(t) => t.inline_sum(),
            Type::Map(k, v) | Type::ReadOnlyMap(k, v) => k.inline_sum().or_else(|| v.inline_sum()),
            Type::Fn(params, ret) => ret.inline_sum().or_else(|| params.iter().find_map(Type::inline_sum)),
            _ => self.direct_inline_sum(),
        }
    }

    pub fn contains_inline_sum(&self) -> bool {
        self.inline_sum().is_some()
    }

    pub fn is_literal(&self) -> bool {
        matches!(self, Type::LitInt(_) | Type::LitFloat(_))
    }

    pub fn is_error(&self) -> bool {
        matches!(self, Type::Error)
    }

    /// Canonical within one checked project, never a persistent schema ID.
    /// Display deliberately strips module qualifiers; identity must not.
    pub fn key(&self) -> String {
        use Type::*;
        let unary = |tag: &str, t: &Type| format!("{tag}<{}>", t.key());
        match self {
            Struct(k) => format!("nominal:{}:{k}", k.len()),
            Enum(k) => format!("enum:{}:{k}", k.len()),
            PayloadEnum(k) => format!("payload-enum:{}:{k}", k.len()),
            Fn(args, ret) => format!("fn({})->{}", args.iter().map(Type::key).collect::<Vec<_>>().join(","), ret.key()),
            Map(k, v) => format!("map<{},{}>", k.key(), v.key()),
            ReadOnlyMap(k, v) => format!("readonly-map<{},{}>", k.key(), v.key()),
            Array(t) => unary("array", t),
            FixedFieldArray(shape) => format!(
                "fixed-array<{},{}>", shape.element.ty().key(), shape.count()
            ),
            PackedFloat32List => "packed-list<float32>".into(),
            PackedFloat32Read => "packed-read<float32>".into(),
            PackedFloat32Write => "packed-write<float32>".into(),
            PackedInt32List => "packed-list<int32>".into(),
            PackedInt32Read => "packed-read<int32>".into(),
            PackedInt32Write => "packed-write<int32>".into(),
            PackedUInt32List => "packed-list<uint32>".into(),
            PackedUInt32Read => "packed-read<uint32>".into(),
            PackedUInt32Write => "packed-write<uint32>".into(),
            List(t) => unary("list", t),
            Set(t) => unary("set", t),
            Queue(t) => unary("queue", t),
            ReadOnlyList(t) => unary("readonly-list", t),
            ReadOnlySet(t) => unary("readonly-set", t),
            Channel(t) => unary("channel", t),
            Rc(t) => unary("rc", t),
            Arc(t) => unary("arc", t),
            Weak(t) => unary("weak", t),
            RcOption(t) => unary("option", t),
            ArenaRef(t) => unary("arena-ref", t),
            LitInt(n) => format!("lit-int:{n}"),
            LitFloat(bits) => format!("lit-float:{bits:016x}"),
            Int(t) => t.name().into(),
            UInt(t) => t.name().into(),
            Float(t) => t.name().into(),
            Void => "void".into(),
            Bool => "bool".into(),
            InlineSum(layout) => match *layout {
                crate::types::InlineSum::Option(p) => unary("option", &p.ty()),
                crate::types::InlineSum::RcOptionI64 => unary("option", &Rc(Box::new(Int(IntTy::I64)))),
                crate::types::InlineSum::Result(ok, err) => format!("result<{},{}>", ok.ty().key(), err.ty().key()),
            },
            Int32x4 => "int32x4".into(),
            Float32x4 => "float32x4".into(),
            Str => "string".into(),
            Json => "json".into(),
            Bytes => "bytes".into(),
            MemView => "memview".into(),
            Arena => "arena".into(),
            Task => "task".into(),
            TaskResult(t) => unary("task-result", t),
            Cancellation => "cancellation".into(),
            Ptr => "ptr".into(),
            Any => "any".into(),
            TypeParam => "erased-param".into(),
            GenericSlot { declaration, ordinal } => {
                format!("generic-slot:{}:{declaration}:{ordinal}", declaration.len())
            }
            Error => "error".into(),
        }
    }

    pub fn display_name(&self) -> String {
        match self {
            Type::Struct(key) => key.rsplit("::").next().unwrap_or(key).to_string(),
            other => other.to_string(),
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Void => write!(f, "void"),
            Type::Bool => write!(f, "bool"),
            Type::InlineSum(layout) => write!(f, "{layout}"),
            Type::Int(t) => write!(f, "{}", t.name()),
            Type::Int32x4 => write!(f, "int32x4"),
            Type::Float32x4 => write!(f, "float32x4"),
            Type::UInt(t) => write!(f, "{}", t.name()),
            Type::Float(t) => write!(f, "{}", t.name()),
            Type::Str => write!(f, "string"),
            Type::Json => write!(f, "json"),
            Type::Bytes => write!(f, "byte[]"),
            Type::MemView => write!(f, "memview"),
            Type::Ptr => write!(f, "ptr"),
            Type::Array(inner) => write!(f, "[{}]", inner),
            Type::FixedFieldArray(shape) => write!(f, "[{}; {}]", shape.element.ty(), shape.count()),
            Type::PackedFloat32List => write!(f, "PackedList<float32>"),
            Type::PackedFloat32Read => write!(f, "PackedRead<float32>"),
            Type::PackedFloat32Write => write!(f, "PackedWrite<float32>"),
            Type::PackedInt32List => write!(f, "PackedList<int32>"),
            Type::PackedInt32Read => write!(f, "PackedRead<int32>"),
            Type::PackedInt32Write => write!(f, "PackedWrite<int32>"),
            Type::PackedUInt32List => write!(f, "PackedList<uint32>"),
            Type::PackedUInt32Read => write!(f, "PackedRead<uint32>"),
            Type::PackedUInt32Write => write!(f, "PackedWrite<uint32>"),
            Type::List(inner) => write!(f, "List<{}>", inner),
            Type::Map(key, value) => write!(f, "Map<{}, {}>", key, value),
            Type::Set(inner) => write!(f, "Set<{}>", inner),
            Type::Queue(inner) => write!(f, "Queue<{}>", inner),
            Type::ReadOnlyList(inner) => write!(f, "ReadOnlyList<{}>", inner),
            Type::ReadOnlyMap(key, value) => write!(f, "ReadOnlyMap<{}, {}>", key, value),
            Type::ReadOnlySet(inner) => write!(f, "ReadOnlySet<{}>", inner),
            Type::Channel(inner) => write!(f, "Channel<{}>", inner),
            Type::Rc(inner) => write!(f, "rc<{}>", inner),
            Type::Arc(inner) => write!(f, "arc<{}>", inner),
            Type::Weak(inner) => write!(f, "weak<{}>", inner),
            Type::RcOption(inner) => write!(f, "Option<{}>", inner),
            Type::Arena => write!(f, "arena"),
            Type::ArenaRef(inner) => write!(f, "arenaref<{}>", inner),
            Type::Task => write!(f, "Task"),
            Type::TaskResult(result) => write!(f, "Task<{result}>"),
            Type::Cancellation => write!(f, "Cancellation"),
            Type::Struct(key) => write!(f, "{}", key.rsplit("::").next().unwrap_or(key)),
            Type::Enum(key) | Type::PayloadEnum(key) => write!(f, "enum {}", key.rsplit("::").next().unwrap_or(key)),
            Type::Fn(params, ret) => {
                write!(f, "fn(")?;
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", p)?;
                }
                write!(f, ") -> {}", ret)
            }
            Type::Any => write!(f, "any"),
            Type::TypeParam => write!(f, "<generic>"),
            Type::GenericSlot { declaration, ordinal } => {
                write!(f, "<{declaration} parameter #{}>", ordinal + 1)
            }
            Type::LitInt(v) => write!(f, "{}", v),
            Type::LitFloat(bits) => write!(f, "{}", f64::from_bits(*bits)),
            Type::Error => write!(f, "<error>"),
        }
    }
}

/// Truncate an integer to the given signed type (two's complement wrap).
pub fn wrap_signed(ty: IntTy, value: i64) -> i64 {
    ty.wrap(value)
}

pub fn wrap_unsigned(ty: UIntTy, value: u64) -> u64 {
    ty.wrap(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_survives_nested_short_name_collisions() {
        let a = Type::Struct("m1::Player".into());
        let b = Type::Struct("m2::Player".into());
        assert_eq!(a.display_name(), b.display_name());
        let nested = |ty| Type::Fn(vec![Type::List(Box::new(ty))], Box::new(Type::Void));
        assert_ne!(nested(a).key(), nested(b).key());
        assert_ne!(Type::LitInt(1).key(), Type::LitFloat(1.0f64.to_bits()).key());
    }

    #[test]
    fn checked_identity_is_distinct_from_an_outer_erased_tag() {
        let nominal = Type::Struct("m2::Packet".into());
        let signature = Type::Fn(vec![nominal.clone()], Box::new(Type::Void));
        let arc = |inner| Type::Arc(Box::new(inner));
        let map = |k, v| Type::Map(Box::new(k), Box::new(v));
        let scalar = Type::Int(IntTy::I32);
        assert!(!Type::Any.restores_erased_checked_identity(&nominal));
        assert!(Type::TypeParam.restores_erased_checked_identity(&nominal));
        assert!(Type::Any.restores_erased_checked_identity(&signature));
        assert!(Type::Any.restores_erased_checked_identity(&map(nominal.clone(), scalar.clone())));
        assert!(Type::Any.restores_erased_checked_identity(&map(scalar.clone(), nominal.clone())));
        assert!(arc(Type::Any).restores_erased_checked_identity(&arc(nominal.clone())));
        assert!(!arc(nominal.clone()).restores_erased_checked_identity(&arc(nominal)));
        assert!(!Type::Any.restores_erased_checked_identity(&Type::Bytes));
        assert!(!Type::Any.restores_erased_checked_identity(&arc(scalar)));
    }

    #[test]
    fn go_style_type_aliases_resolve() {
        assert_eq!(Type::from_name("int"), Some(Type::Int(IntTy::I64)));
        assert_eq!(Type::from_name("int32"), Some(Type::Int(IntTy::I32)));
        assert_eq!(Type::from_name("int64"), Some(Type::Int(IntTy::I64)));
        assert_eq!(Type::from_name("uint"), Some(Type::UInt(UIntTy::U64)));
        assert_eq!(Type::from_name("byte"), Some(Type::UInt(UIntTy::U8)));
        assert_eq!(Type::from_name("rune"), Some(Type::Int(IntTy::I32)));
        assert_eq!(Type::from_name("float"), Some(Type::Float(FloatTy::F64)));
        assert_eq!(Type::from_name("float64"), Some(Type::Float(FloatTy::F64)));
    }

    #[test]
    fn vector_type_is_not_a_scalar_and_is_visible_in_composites() {
        let vector = Type::from_name("int32x4").unwrap();
        assert_eq!(vector.to_string(), "int32x4");
        assert!(!vector.is_numeric());
        let f = Type::Fn(vec![Type::List(Box::new(vector))], Box::new(Type::Void));
        assert!(f.contains_int32x4());
        assert!(!Type::Int(IntTy::I32).contains_int32x4());
    }

    #[test]
    fn short_names_are_rejected() {
        assert_eq!(Type::from_name("i32"), None);
        assert_eq!(Type::from_name("i64"), None);
        assert_eq!(Type::from_name("f64"), None);
        assert_eq!(Type::from_name("u32"), None);
    }
}
