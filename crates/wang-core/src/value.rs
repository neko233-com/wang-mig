use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value as JsonValue;

use crate::types::{FloatTy, InlineFamily, InlineSum, InlineVariant, SumCarrier, SumPayload};

/// Fixed layout of the vector payload, independent of the VM's tagged Value.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Int32x4(pub [i32; 4]);

const _: () = {
    assert!(std::mem::size_of::<Int32x4>() == 16);
    assert!(std::mem::align_of::<Int32x4>() == 16);
};

/// Packed binary32 lanes, not the VM's scalar f64 carrier or an integer vector.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug)]
pub struct Float32x4(pub [f32; 4]);

const _: () = {
    assert!(std::mem::size_of::<Float32x4>() == 16);
    assert!(std::mem::align_of::<Float32x4>() == 16);
};

#[derive(Clone, Debug)]
pub struct Obj {
    pub key: String,
    pub name: String,
    pub fields: Vec<(String, Value)>,
}

impl Obj {
    // Only the runtime constructors mint these exact, unqualified keys.
    // Checked classes have module-qualified keys; host-built objects have
    // an empty one. A display name and ordinary field names are not tags.
    pub(crate) const CHANNEL_KEY: &'static str = "Channel";
    pub(crate) const TASK_KEY: &'static str = "Task";
    pub(crate) const TOKEN_KEY: &'static str = "CancellationToken";

    pub fn is_runtime_resource(&self) -> bool {
        matches!(self.key.as_str(), Self::CHANNEL_KEY | Self::TASK_KEY | Self::TOKEN_KEY)
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.fields.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut Value> {
        self.fields
            .iter_mut()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v)
    }
}

/// A non-capturing reference to a module-level function.
#[derive(Clone, Debug)]
pub struct FnValue {
    pub module: usize,
    pub name: String,
}

/// Zero-copy window over a [`Value::Bytes`] buffer. Holds a strong `Rc` to the
/// backing buffer so it is not reclaimed while the view lives; `offset`/`len`
/// describe the exposed window. Writes go straight through to the buffer.
#[derive(Clone, Debug)]
pub struct MemView {
    pub data: Rc<RefCell<Vec<u8>>>,
    pub offset: usize,
    pub len: usize,
    /// Backing generation captured at view creation; Clear/TryGrow bump it.
    pub generation: u64,
}

thread_local! {
    static BYTE_GENERATIONS: RefCell<HashMap<usize, (Weak<RefCell<Vec<u8>>>, u64)>> =
        RefCell::new(HashMap::new());
}

fn prune_byte_generations(map: &mut HashMap<usize, (Weak<RefCell<Vec<u8>>>, u64)>) {
    map.retain(|_, (weak, _)| weak.strong_count() > 0);
}

/// Current generation of a byte owner backing storage. Views capture this
/// value; Clear and length-changing TryGrow bump it so same-length regrowth
/// cannot resurrect an old window.
pub fn bytes_generation(data: &Rc<RefCell<Vec<u8>>>) -> u64 {
    BYTE_GENERATIONS.with(|cell| {
        let mut map = cell.borrow_mut();
        let key = Rc::as_ptr(data) as usize;
        if let Some((weak, generation)) = map.get(&key) {
            if weak.strong_count() > 0 {
                return *generation;
            }
        }
        if map.len() >= 64 {
            prune_byte_generations(&mut map);
        }
        map.insert(key, (Rc::downgrade(data), 1));
        1
    })
}

/// Advance the owner's generation after invalidating its storage layout.
pub fn bump_bytes_generation(data: &Rc<RefCell<Vec<u8>>>) {
    BYTE_GENERATIONS.with(|cell| {
        let mut map = cell.borrow_mut();
        let key = Rc::as_ptr(data) as usize;
        if let Some((weak, generation)) = map.get_mut(&key) {
            if weak.strong_count() > 0 {
                *generation = generation.wrapping_add(1).max(1);
                return;
            }
        }
        if map.len() >= 64 {
            prune_byte_generations(&mut map);
        }
        map.insert(key, (Rc::downgrade(data), 2));
    });
}

/// Send-safe payload carried across threads inside an `arc<T>`. Mirrors the
/// scalar/array subset the scheduler already allows between worker VMs; mutable
/// containers and object handles are not shareable across threads in S1.
///
/// A checked `@ThreadSafe` record/class snapshots into [`Shared::Object`]:
/// fields are send-safe by checker policy and the record is frozen, so the
/// snapshot races by construction. Runtime resource objects (channel, task,
/// cancellation token) stay opaque handles and are not serialized here.
#[derive(Clone, Debug)]
pub enum Shared {
    Void,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Array(Vec<Shared>),
    /// Frozen `@ThreadSafe` record/class snapshot: qualified key plus
    /// send-safe field values.
    Object { key: String, fields: Vec<(String, Shared)> },
    /// Nested cross-thread handle sharing the same control block as the outer
    /// `arc<T>`.
    Arc(Arc<Mutex<Shared>>),
}

impl Shared {
    pub fn from_value(value: &Value) -> Result<Shared, String> {
        Ok(match value {
            Value::Void => Shared::Void,
            Value::Bool(v) => Shared::Bool(*v),
            Value::Int(v) => Shared::Int(*v),
            Value::UInt(v) => Shared::Int(*v as i64),
            Value::Float(v) => Shared::Float(*v),
            Value::Str(s) => Shared::Str(s.to_string()),
            Value::Array(items) | Value::List(items) => Shared::Array(
                items
                    .borrow()
                    .iter()
                    .map(Shared::from_value)
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            Value::Arc(owner) => Shared::Arc(Arc::clone(owner)),
            Value::Obj(object) => {
                let object = object
                    .try_borrow()
                    .map_err(|_| "`arc` payload object is already mutably borrowed")?;
                if object.is_runtime_resource() || object.key.is_empty() {
                    return Err(format!(
                        "`arc` can only carry copyable scalars, arrays or a frozen `@ThreadSafe` \
                         record, found `{}`",
                        object.name
                    ));
                }
                let mut fields = Vec::with_capacity(object.fields.len());
                for (name, field) in &object.fields {
                    fields.push((name.clone(), Shared::from_value(field)?));
                }
                Shared::Object { key: object.key.clone(), fields }
            }
            other => {
                return Err(format!(
                    "`arc` can only carry copyable scalars, arrays or a frozen `@ThreadSafe` \
                     record, found `{}`",
                    other.type_name()
                ))
            }
        })
    }

    pub fn into_value(self) -> Value {
        match self {
            Shared::Void => Value::Void,
            Shared::Bool(v) => Value::Bool(v),
            Shared::Int(v) => Value::Int(v),
            Shared::Float(v) => Value::Float(v),
            Shared::Str(s) => Value::str(s),
            Shared::Array(items) => {
                Value::array(items.into_iter().map(Shared::into_value).collect())
            }
            Shared::Arc(owner) => Value::Arc(owner),
            Shared::Object { key, fields } => Value::obj(Obj {
                name: key.rsplit("::").next().unwrap_or(&key).to_string(),
                key,
                fields: fields
                    .into_iter()
                    .map(|(name, field)| (name, field.into_value()))
                    .collect(),
            }),
        }
    }
}

/// Frame arena slot batch. `end()` marks the arena dead and clears every slot;
/// handles into a dead arena report an error instead of reading freed memory.
#[derive(Debug)]
pub struct ArenaBox {
    pub slots: RefCell<Vec<Value>>,
    pub alive: Cell<bool>,
}

impl ArenaBox {
    pub(crate) fn end(frame: &RefCell<Self>) {
        let slots = {
            let frame = frame.borrow();
            frame.alive.set(false);
            frame.slots.take()
        };
        // Release payloads and capacity outside both borrows, even with live frame aliases.
        drop(slots);
    }
}

#[derive(Debug)]
pub struct ArenaRefInner {
    pub arena: Weak<RefCell<ArenaBox>>,
    pub index: usize,
}

/// A checked scalar sum carries its shape, payload and (for a split carrier)
/// independent tag inline. Narrow sums still keep their original word.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InlineSumValue {
    layout: InlineSum,
    word: u64,
    split_tag: bool,
}

impl InlineSumValue {
    pub fn new(layout: InlineSum, variant: InlineVariant, payload: Option<&Value>) -> Option<Self> {
        if variant.family() != layout.family() { return None; }
        if layout.has_owned_payload() { return None; }
        let bits = match (layout.payload(variant), payload) {
            (None, None) => 0,
            (Some(SumPayload::Bool), Some(Value::Bool(value))) => u64::from(*value),
            (Some(codec @ SumPayload::Signed(_)), Some(Value::Int(value))) => *value as u64 & codec.mask(),
            (Some(codec), Some(Value::UInt(value))) if codec.is_unsigned() => *value & codec.mask(),
            (Some(SumPayload::Float(FloatTy::F32)), Some(Value::Float(value))) => {
                u64::from((*value as f32).to_bits())
            }
            (Some(SumPayload::Float(FloatTy::F64)), Some(Value::Float(value))) => value.to_bits(),
            _ => return None,
        };
        let (word, split_tag) = match layout.carrier() {
            SumCarrier::Packed { .. } => (layout.tag(variant) | bits, false),
            SumCarrier::SplitU64 => (bits, variant.is_high_tag()),
            SumCarrier::RcNiche | SumCarrier::OwnedResult => return None,
        };
        Some(Self { layout, word, split_tag })
    }

    pub fn layout(self) -> InlineSum { self.layout }

    /// The packed word, or the full low payload word of a split carrier.
    pub fn bits(self) -> u64 { self.word }

    /// A split carrier has an independent logical tag word.
    pub fn split_words(self) -> Option<(u64, u64)> {
        matches!(self.layout.carrier(), SumCarrier::SplitU64)
            .then_some((self.word, u64::from(self.split_tag)))
    }

    pub fn variant(self) -> InlineVariant {
        match self.layout.carrier() {
            SumCarrier::Packed { .. } => self.layout.variant(self.word),
            SumCarrier::SplitU64 => self.layout.family().variants()[usize::from(self.split_tag)],
            SumCarrier::RcNiche => unreachable!("owned references are not scalar bits"),
            SumCarrier::OwnedResult => unreachable!("owned results are not scalar bits"),
        }
    }

    pub fn payload(self) -> Option<Value> {
        let codec = self.layout.payload(self.variant())?;
        let bits = self.word & codec.mask();
        Some(match codec {
            SumPayload::Bool => Value::Bool(bits != 0),
            SumPayload::Unsigned(_) => Value::UInt(bits),
            SumPayload::Signed(_) => {
                let shift = 64 - codec.bits();
                Value::Int(((bits << shift) as i64) >> shift)
            }
            SumPayload::Float(FloatTy::F32) => Value::Float(f64::from(f32::from_bits(bits as u32))),
            SumPayload::Float(FloatTy::F64) => Value::Float(f64::from_bits(bits)),
            SumPayload::OwnedStr | SumPayload::OwnedBytes => return None,
        })
    }

    fn value_eq(self, other: Self) -> bool {
        if self.layout != other.layout { return false; }
        if self.layout.is_float32_result() {
            return match (self.variant(), other.variant()) {
                (InlineVariant::Ok, InlineVariant::Ok) => match (self.payload(), other.payload()) {
                    (Some(Value::Float(left)), Some(Value::Float(right))) => left == right,
                    _ => false,
                },
                (InlineVariant::Err, InlineVariant::Err) => self == other,
                _ => false,
            };
        }
        if self.layout.float_option().is_none() { return self == other; }
        // The tag precedes payload equality; absence does not contain bits
        // that may be compared as an ordinary float.
        match (self.payload(), other.payload()) {
            (None, None) => true,
            (Some(Value::Float(left)), Some(Value::Float(right))) => left == right,
            _ => false,
        }
    }
}

/// Boxed Result carrier used only when one arm owns a string or byte[] payload.
/// The payload stays shared through the ordinary VM value representation.
#[derive(Clone, Debug)]
pub struct OwnedResultValue {
    layout: InlineSum,
    variant: InlineVariant,
    payload: Option<Value>,
}

impl OwnedResultValue {
    pub fn layout(&self) -> InlineSum { self.layout }
    pub fn variant(&self) -> InlineVariant { self.variant }
    pub fn payload(&self) -> Option<Value> { self.payload.clone() }
}

/// Inline owning payload for the exact checked Option<rc<int64>>.
/// The Arc-backed alternative exposes only local Rc authority.
#[derive(Clone, Debug)]
#[doc(hidden)]
pub enum LocalRcOption {
    None,
    Local(Rc<RefCell<Value>>),
    Shared(Arc<Mutex<Shared>>),
}

const _: () = assert!(std::mem::size_of::<LocalRcOption>() <= std::mem::size_of::<InlineSumValue>());

/// Local-only strong-member carrier. Outside code cannot assemble it.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct OwnedRecord {
    pub(crate) binding: crate::ast::ExprId,
    // Rust drops struct fields in declaration order: retire the upper
    // member before the optional lower one, even for identical handles.
    pub(crate) tag: u32,
    pub(crate) owner: Arc<Mutex<Shared>>,
    pub(crate) first: Option<Arc<Mutex<Shared>>>,
}

/// In-process cancellation token. The numeric label is only for its
/// existing display; all live copies own the same cancellation flag.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct CancellationToken {
    id: i64,
    flag: Arc<AtomicBool>,
}

impl CancellationToken {
    pub(crate) fn new(id: i64) -> Self {
        Self { id, flag: Arc::new(AtomicBool::new(false)) }
    }

    pub(crate) fn flag(&self) -> &Arc<AtomicBool> {
        &self.flag
    }
}

#[derive(Clone, Debug)]
pub enum Value {
    Void,
    Bool(bool),
    InlineSum(InlineSumValue),
    /// Boxed Result when an arm owns a string or byte[] payload.
    OwnedResult(Rc<OwnedResultValue>),
    #[doc(hidden)]
    PayloadEnum(Arc<str>, u64),
    #[doc(hidden)]
    LocalRcOption(LocalRcOption),
    Int(i64),
    Int32x4(Int32x4),
    Float32x4(Float32x4),
    /// Inline field bits in declaration order. The checked expression carries
    /// the nominal type; these values never escape to erased or object slots.
    Record([u32; 4]),
    #[doc(hidden)]
    OwnedRecord(OwnedRecord),
    UInt(u64),
    Float(f64),
    Str(Rc<str>),
    Json(Rc<RefCell<JsonValue>>),
    Array(Rc<RefCell<Vec<Value>>>),
    List(Rc<RefCell<Vec<Value>>>),
    Map(Rc<RefCell<Vec<(Value, Value)>>>),
    Set(Rc<RefCell<Vec<Value>>>),
    Queue(Rc<RefCell<std::collections::VecDeque<Value>>>),
    Obj(Rc<RefCell<Obj>>),
    #[doc(hidden)]
    CancellationToken(CancellationToken),
    #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[doc(hidden)]
    ManagedTask(crate::builtins::managed_task::Observer),
    Fn(Rc<FnValue>),
    /// Owned mutable byte buffer (`byte[]`).
    Bytes(Rc<RefCell<Vec<u8>>>),
    /// Zero-copy view over a [`Value::Bytes`] buffer.
    MemView(Rc<MemView>),
    /// Raw FFI pointer. Holds the machine address as a `u64`; null is `0`.
    Ptr(u64),
    /// Single-threaded explicit strong reference (`rc<T>`).
    Rc(Rc<RefCell<Value>>),
    /// The local `Rc<T>` capability returned by upgrading an Arc-backed
    /// `Weak<T>`. It retains the same control block; it is not a sendable Arc.
    #[doc(hidden)]
    RcFromArc(Arc<Mutex<Shared>>),
    /// Single-threaded weak reference (`weak<T>`).
    WeakRc(Weak<RefCell<Value>>),
    /// Cross-threaded explicit strong reference (`arc<T>`); inner payload is
    /// [`Shared`], which is `Send + Sync`.
    Arc(Arc<Mutex<Shared>>),
    /// Cross-threaded weak reference (`weak<T>` over an `arc<T>`).
    WeakArc(std::sync::Weak<Mutex<Shared>>),
    /// Frame arena handle.
    Arena(Rc<RefCell<ArenaBox>>),
    /// Reference into an arena slot.
    ArenaRef(Rc<ArenaRefInner>),
}

impl Value {
    /// Construct a checked sum value, choosing the boxed carrier for owned Result payloads.
    pub fn sum_value(
        layout: InlineSum,
        variant: InlineVariant,
        payload: Option<&Value>,
    ) -> Option<Self> {
        if variant.family() != layout.family() { return None; }
        if layout.has_owned_payload() {
            let codec = layout.payload(variant);
            if codec.is_none() != payload.is_none() { return None; }
            if let (Some(codec), Some(value)) = (codec, payload) {
                let matches = match codec {
                    SumPayload::OwnedStr => matches!(value, Value::Str(_)),
                    SumPayload::OwnedBytes => matches!(value, Value::Bytes(_)),
                    _ => true,
                };
                if !matches { return None; }
            }
            return Some(Value::OwnedResult(Rc::new(OwnedResultValue {
                layout,
                variant,
                payload: payload.cloned(),
            })));
        }
        InlineSumValue::new(layout, variant, payload).map(Value::InlineSum)
    }

    pub(crate) fn inline_layout(&self) -> Option<InlineSum> {
        match self {
            Self::InlineSum(value) => Some(value.layout()),
            Self::OwnedResult(value) => Some(value.layout()),
            Self::LocalRcOption(_) => Some(InlineSum::RcOptionI64),
            _ => None,
        }
    }

    pub fn inline_variant(&self) -> Option<crate::types::InlineVariant> {
        match self {
            Value::InlineSum(value) => Some(value.variant()),
            Value::OwnedResult(value) => Some(value.variant()),
            Value::LocalRcOption(LocalRcOption::None) => Some(InlineVariant::None),
            Value::LocalRcOption(_) => Some(InlineVariant::Some),
            _ => None,
        }
    }

    pub fn inline_payload(&self) -> Option<Self> {
        match self {
            Value::InlineSum(value) => value.payload(),
            Value::OwnedResult(value) => value.payload(),
            Value::LocalRcOption(LocalRcOption::Local(owner)) => Some(Value::Rc(Rc::clone(owner))),
            Value::LocalRcOption(LocalRcOption::Shared(owner)) => Some(Value::RcFromArc(Arc::clone(owner))),
            _ => None,
        }
    }

    pub fn str(value: impl Into<String>) -> Value {
        Value::Str(Rc::from(value.into()))
    }

    pub fn array(values: Vec<Value>) -> Value {
        let handle = Rc::new(RefCell::new(values));
        track(HeapSlot::Array(Rc::downgrade(&handle)));
        Value::Array(handle)
    }

    pub fn list(values: Vec<Value>) -> Value {
        let handle = Rc::new(RefCell::new(values));
        track(HeapSlot::List(Rc::downgrade(&handle)));
        Value::List(handle)
    }

    pub fn map(values: Vec<(Value, Value)>) -> Value {
        let handle = Rc::new(RefCell::new(values));
        track(HeapSlot::Map(Rc::downgrade(&handle)));
        Value::Map(handle)
    }

    pub fn set(values: Vec<Value>) -> Value {
        let handle = Rc::new(RefCell::new(values));
        track(HeapSlot::Set(Rc::downgrade(&handle)));
        Value::Set(handle)
    }

    pub fn queue(values: VecDeque<Value>) -> Value {
        let handle = Rc::new(RefCell::new(values));
        track(HeapSlot::Queue(Rc::downgrade(&handle)));
        Value::Queue(handle)
    }

    pub fn obj(object: Obj) -> Value {
        let handle = Rc::new(RefCell::new(object));
        track(HeapSlot::Obj(Rc::downgrade(&handle)));
        Value::Obj(handle)
    }

    pub fn fn_ref(module: usize, name: impl Into<String>) -> Value {
        Value::Fn(Rc::new(FnValue {
            module,
            name: name.into(),
        }))
    }

    pub fn json(value: JsonValue) -> Value {
        Value::Json(Rc::new(RefCell::new(value)))
    }

    pub fn bytes(data: Vec<u8>) -> Value {
        let handle = Rc::new(RefCell::new(data));
        track(HeapSlot::Bytes(Rc::downgrade(&handle)));
        Value::Bytes(handle)
    }

    pub fn memview(data: Rc<RefCell<Vec<u8>>>, offset: usize, len: usize) -> Value {
        let generation = bytes_generation(&data);
        Value::MemView(Rc::new(MemView { data, offset, len, generation }))
    }

    pub fn ptr(addr: u64) -> Value {
        Value::Ptr(addr)
    }

    pub fn rc(value: Value) -> Value {
        Value::Rc(Rc::new(RefCell::new(value)))
    }

    pub fn arc(shared: Shared) -> Value {
        Value::Arc(Arc::new(Mutex::new(shared)))
    }

    pub fn arena() -> Value {
        Value::Arena(Rc::new(RefCell::new(ArenaBox {
            slots: RefCell::new(Vec::new()),
            alive: Cell::new(true),
        })))
    }

    pub(crate) fn is_local_rc(&self) -> bool {
        matches!(self, Value::Rc(_) | Value::RcFromArc(_))
    }

    pub fn type_name(&self) -> String {
        match self {
            Value::Void => "void".to_string(),
            Value::Bool(_) => "bool".to_string(),
            Value::InlineSum(value) => value.layout().to_string(),
            Value::OwnedResult(value) => value.layout().to_string(),
            Value::PayloadEnum(key, _) => format!("enum {}", key.rsplit("::").next().unwrap_or(key)),
            Value::LocalRcOption(_) => InlineSum::RcOptionI64.to_string(),
            Value::Int(_) => "int".to_string(),
            Value::Int32x4(_) => "int32x4".to_string(),
            Value::Float32x4(_) => "float32x4".to_string(),
            Value::Record(_) | Value::OwnedRecord(_) => "value struct".to_string(),
            Value::UInt(_) => "uint".to_string(),
            Value::Float(_) => "float64".to_string(),
            Value::Str(_) => "string".to_string(),
            Value::Json(_) => "json".to_string(),
            Value::Array(_) => crate::ir::SequenceKind::Array.concrete_name().unwrap().to_string(),
            Value::List(_) => crate::ir::SequenceKind::List.concrete_name().unwrap().to_string(),
            Value::Map(_) => "map".to_string(),
            Value::Set(_) => "set".to_string(),
            Value::Queue(_) => "queue".to_string(),
            Value::Obj(obj) => obj.borrow().name.clone(),
            Value::CancellationToken(_) => Obj::TOKEN_KEY.to_string(),
            #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Value::ManagedTask(_) => "Task".to_string(),
            Value::Fn(_) => "fn".to_string(),
            Value::Bytes(_) => "byte[]".to_string(),
            Value::MemView(_) => "memview".to_string(),
            Value::Ptr(_) => "ptr".to_string(),
            Value::Rc(_) | Value::RcFromArc(_) => "rc".to_string(),
            Value::WeakRc(_) => "weak".to_string(),
            Value::Arc(_) => "arc".to_string(),
            Value::WeakArc(_) => "weak".to_string(),
            Value::Arena(_) => "arena".to_string(),
            Value::ArenaRef(_) => "arenaref".to_string(),
        }
    }

    pub fn display(&self) -> String {
        match self {
            Value::Void => String::new(),
            Value::Bool(v) => v.to_string(),
            Value::PayloadEnum(key, _) => format!("enum {}", key.rsplit("::").next().unwrap_or(key)),
            Value::InlineSum(value) => {
                let family = match value.layout().family() { InlineFamily::Option => "Option", InlineFamily::Result => "Result" };
                let variant = value.variant();
                let payload = value.payload().map_or_else(String::new, |value| value.display());
                format!("{family}.{variant:?}({payload})")
            },
            Value::OwnedResult(value) => {
                let family = match value.layout().family() { InlineFamily::Option => "Option", InlineFamily::Result => "Result" };
                let variant = value.variant();
                let payload = value.payload().map_or_else(String::new, |value| value.display());
                format!("{family}.{variant:?}({payload})")
            },
            Value::LocalRcOption(LocalRcOption::None) => "Option.None()".into(),
            Value::LocalRcOption(_) => "Option.Some(<local rc>)".into(),
            Value::Int(v) => v.to_string(),
            Value::Int32x4(Int32x4([a, b, c, d])) => format!("int32x4({a}, {b}, {c}, {d})"),
            Value::Float32x4(Float32x4(lanes)) => format!("float32x4({lanes:?})"),
            Value::Record(_) | Value::OwnedRecord(_) => "<value struct>".to_string(),
            Value::UInt(v) => v.to_string(),
            Value::Float(v) => format_float(*v),
            Value::Str(s) => s.to_string(),
            Value::Json(v) => serde_json::to_string(&*v.borrow()).unwrap_or_default(),
            Value::Array(items) => {
                let items = items.borrow();
                let inner: Vec<String> = items.iter().map(|v| v.display()).collect();
                format!("[{}]", inner.join(", "))
            }
            Value::List(items) => {
                let items = items.borrow();
                let inner: Vec<String> = items.iter().map(|v| v.display()).collect();
                format!("[{}]", inner.join(", "))
            }
            Value::Map(map) => {
                let map = map.borrow();
                let inner: Vec<String> = map
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k.display(), v.display()))
                    .collect();
                format!("{{{}}}", inner.join(", "))
            }
            Value::Set(set) => {
                let set = set.borrow();
                let inner: Vec<String> = set.iter().map(|v| v.display()).collect();
                format!("{{{}}}", inner.join(", "))
            }
            Value::Queue(queue) => {
                let queue = queue.borrow();
                let inner: Vec<String> = queue.iter().map(|v| v.display()).collect();
                format!("<{}>", inner.join(", "))
            }
            Value::Obj(obj) => {
                let obj = obj.borrow();
                let inner: Vec<String> = obj
                    .fields
                    .iter()
                    .map(|(n, v)| format!("{}: {}", n, v.display()))
                    .collect();
                format!("{} {{ {} }}", obj.name, inner.join(", "))
            }
            Value::CancellationToken(token) => format!("{} {{ id: {} }}", Obj::TOKEN_KEY, token.id),
            #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            Value::ManagedTask(_) => "<Task>".to_string(),
            Value::Fn(f) => format!("<fn {}>", f.name),
            Value::Bytes(b) => crate::ir::BufferText::Bytes.render(&b.borrow()),
            Value::MemView(v) => {
                let data = v.data.borrow();
                crate::ir::BufferText::View.render(&data[v.offset..v.offset + v.len])
            }
            Value::Ptr(p) => format!("ptr(0x{:x})", p),
            Value::Rc(inner) => format!("rc({})", inner.borrow().display()),
            Value::WeakRc(inner) => match inner.upgrade() {
                Some(strong) => format!("weak({})", strong.borrow().display()),
                None => "weak(<dead>)".to_string(),
            },
            Value::Arc(inner) | Value::RcFromArc(inner) => {
                let guard = inner.lock().unwrap();
                let label = if self.is_local_rc() { "rc" } else { "arc" };
                format!("{label}({})", guard.clone().into_value().display())
            }
            Value::WeakArc(inner) => match inner.upgrade() {
                Some(strong) => {
                    let guard = strong.lock().unwrap();
                    format!("weak({})", guard.clone().into_value().display())
                }
                None => "weak(<dead>)".to_string(),
            },
            Value::Arena(arena) => {
                let boxed = arena.borrow();
                let slots = boxed.slots.borrow();
                format!("arena(len={})", slots.len())
            }
            Value::ArenaRef(reference) => format!("arenaref(#{})", reference.index),
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(v) => Some(*v),
            Value::UInt(v) => Some(*v as i64),
            Value::Float(v) => Some(*v as i64),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Value::UInt(v) => Some(*v),
            Value::Int(v) => Some(*v as u64),
            Value::Float(v) => Some(*v as u64),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(v) => Some(*v as f64),
            Value::UInt(v) => Some(*v as f64),
            Value::Float(v) => Some(*v),
            _ => None,
        }
    }

    /// True only for the opaque source-only observer, never a legacy object.
    /// No external ABI may convert this value to an object or a scalar handle.
    #[doc(hidden)]
    pub fn is_managed_task(&self) -> bool {
        #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if matches!(self, Value::ManagedTask(_)) {
            return true;
        }
        false
    }

    pub fn is_truthy_number(&self) -> Option<f64> {
        self.as_f64()
    }
}

/// Passive weak registry of tracked heap containers, used only by
/// `wang analysis` to report a live-slot diagnostic. Dead weak entries are pruned on demand or in batches. There is no mark-sweep,
/// no trial-deletion cycle collection, and no allocation-threshold sweep:
/// acyclic garbage is reclaimed immediately by `Rc`; reference cycles are a
/// documented leak until the ownership/arena model lands (S1/S2).
enum HeapSlot {
    Array(Weak<RefCell<Vec<Value>>>),
    List(Weak<RefCell<Vec<Value>>>),
    Map(Weak<RefCell<Vec<(Value, Value)>>>),
    Set(Weak<RefCell<Vec<Value>>>),
    Queue(Weak<RefCell<VecDeque<Value>>>),
    Obj(Weak<RefCell<Obj>>),
    Bytes(Weak<RefCell<Vec<u8>>>),
}

const MIN_HEAP_REGISTRY_SLACK: usize = 256;

struct HeapRegistry {
    slots: Vec<HeapSlot>,
    sweep_at: usize,
}

impl HeapRegistry {
    const fn new() -> Self {
        Self { slots: Vec::new(), sweep_at: MIN_HEAP_REGISTRY_SLACK }
    }

    fn track(&mut self, slot: HeapSlot) {
        self.slots.push(slot);
        if self.slots.len() >= self.sweep_at {
            self.prune();
        }
    }

    fn prune(&mut self) -> usize {
        self.slots.retain(HeapSlot::is_alive);
        let live = self.slots.len();
        // Between passive maintenance steps, allow at least one small batch
        // or proportional growth. This bounds stale entries without doing a
        // whole-registry scan for every allocation in a long-lived workload.
        self.sweep_at = live.saturating_add((live / 2).max(MIN_HEAP_REGISTRY_SLACK));
        if self.slots.capacity() > self.sweep_at.saturating_mul(4) {
            self.slots.shrink_to(self.sweep_at);
        }
        live
    }
}

thread_local! {
    static HEAP: RefCell<HeapRegistry> = const { RefCell::new(HeapRegistry::new()) };
    /// Total tracked Wang heap slots ever allocated on this thread. Unlike
    /// [`heap_live_count`] this never decreases: it is the runtime evidence
    /// for a zero-allocation contract (no allocation is charged back when a
    /// slot dies).
    static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
}

fn track(slot: HeapSlot) {
    ALLOC_COUNT.with(|count| count.fetch_add(1, Ordering::Relaxed));
    HEAP.with(|heap| heap.borrow_mut().track(slot));
}

/// Total tracked Wang heap allocations on the current thread since process
/// start. Runtime evidence for the `@NoAlloc` contract: an annotated body must
/// not raise this counter between entry and exit.
pub fn heap_alloc_count() -> u64 {
    ALLOC_COUNT.with(|count| count.load(Ordering::Relaxed))
}

impl HeapSlot {
    fn is_alive(&self) -> bool {
        match self {
            HeapSlot::Array(weak) | HeapSlot::List(weak) | HeapSlot::Set(weak) => {
                weak.strong_count() > 0
            }
            HeapSlot::Map(weak) => weak.strong_count() > 0,
            HeapSlot::Queue(weak) => weak.strong_count() > 0,
            HeapSlot::Obj(weak) => weak.strong_count() > 0,
            HeapSlot::Bytes(weak) => weak.strong_count() > 0,
        }
    }
}

/// Number of live tracked heap slots, without running any collection.
///
/// This is an O(registry) diagnostic read used by `wang analysis`; it
/// consults strong counts and evicts dead weak entries, never clears containers.
pub fn heap_live_count() -> usize {
    HEAP.with(|heap| heap.borrow_mut().prune())
}

#[cfg(test)]
mod heap_registry_tests {
    use super::*;

    #[test]
    fn short_lived_values_do_not_accumulate_weak_slots_without_analysis_reads() {
        std::thread::spawn(|| {
            let held = Value::bytes(vec![9]);
            for _ in 0..100_000 {
                let transient = Value::bytes(vec![1, 2, 3]);
                drop(transient);
            }
            HEAP.with(|heap| {
                let registry = heap.borrow();
                assert!(registry.slots.len() <= MIN_HEAP_REGISTRY_SLACK + 1);
                assert_eq!(registry.slots.iter().filter(|slot| slot.is_alive()).count(), 1);
            });
            assert_eq!(heap_live_count(), 1);
            drop(held);
            assert_eq!(heap_live_count(), 0);
        }).join().unwrap();
    }

    #[test]
    fn explicit_snapshot_preserves_live_slots_and_recovers_after_large_burst() {
        std::thread::spawn(|| {
            let mut held = Vec::new();
            for _ in 0..4_096 {
                held.push(Value::bytes(vec![7]));
            }
            assert_eq!(heap_live_count(), 4_096);
            held.truncate(3);
            assert_eq!(heap_live_count(), 3);
            HEAP.with(|heap| {
                let registry = heap.borrow();
                assert_eq!(registry.slots.len(), 3);
                assert!(registry.slots.capacity() <= 4 * (MIN_HEAP_REGISTRY_SLACK + 3));
            });
            drop(held);
            assert_eq!(heap_live_count(), 0);
        }).join().unwrap();
    }
}


pub fn format_float(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v.is_sign_negative() { "-Inf".to_string() } else { "Inf".to_string() };
    }
    if v.fract() == 0.0 && v.abs() < 1e16 {
        format!("{:.1}", v)
    } else {
        let s = format!("{}", v);
        s
    }
}

pub(crate) const MAX_STRUCTURAL_EQUALITY_DEPTH: usize = 32;

/// Structural equality, with a depth limit to keep cyclic structures safe.
pub fn values_equal(a: &Value, b: &Value) -> bool {
    equal_depth(a, b, 0)
}

fn equal_depth(a: &Value, b: &Value, depth: usize) -> bool {
    if depth > MAX_STRUCTURAL_EQUALITY_DEPTH {
        return false;
    }
    match (a, b) {
        (Value::Void, Value::Void) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::InlineSum(a), Value::InlineSum(b)) => a.value_eq(*b),
        (Value::OwnedResult(a), Value::OwnedResult(b)) => {
            a.layout == b.layout
                && a.variant == b.variant
                && match (&a.payload, &b.payload) {
                    (None, None) => true,
                    (Some(a), Some(b)) => equal_depth(a, b, depth + 1),
                    _ => false,
                }
        }
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Int32x4(a), Value::Int32x4(b)) => a == b,
        (Value::UInt(a), Value::UInt(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => a == b,
        (Value::Int(a), Value::UInt(b)) => *a >= 0 && *a as u64 == *b,
        (Value::UInt(a), Value::Int(b)) => *b >= 0 && *a == *b as u64,
        (Value::Int(a), Value::Float(b)) => *a as f64 == *b,
        (Value::Float(a), Value::Int(b)) => *a == *b as f64,
        (Value::Float(a), Value::UInt(b)) => *a == *b as f64,
        (Value::UInt(a), Value::Float(b)) => *a as f64 == *b,
        (Value::Str(a), Value::Str(b)) => a == b,
        (Value::Json(a), Value::Json(b)) => *a.borrow() == *b.borrow(),
        (Value::Array(a), Value::Array(b)) => {
            if Rc::ptr_eq(a, b) {
                return true;
            }
            let a = a.borrow();
            let b = b.borrow();
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(x, y)| equal_depth(x, y, depth + 1))
        }
        (Value::List(a), Value::List(b)) => {
            if Rc::ptr_eq(a, b) {
                return true;
            }
            let a = a.borrow();
            let b = b.borrow();
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(x, y)| equal_depth(x, y, depth + 1))
        }
        (Value::Map(a), Value::Map(b)) => {
            if Rc::ptr_eq(a, b) {
                return true;
            }
            let a = a.borrow();
            let b = b.borrow();
            a.len() == b.len()
                && a.iter().all(|(ak, av)| {
                    b.iter()
                        .find(|(bk, _)| equal_depth(ak, bk, depth + 1))
                        .map(|(_, bv)| equal_depth(av, bv, depth + 1))
                        .unwrap_or(false)
                })
        }
        (Value::Set(a), Value::Set(b)) => {
            if Rc::ptr_eq(a, b) {
                return true;
            }
            let a = a.borrow();
            let b = b.borrow();
            a.len() == b.len()
                && a.iter()
                    .all(|x| b.iter().any(|y| equal_depth(x, y, depth + 1)))
        }
        (Value::Queue(a), Value::Queue(b)) => {
            if Rc::ptr_eq(a, b) {
                return true;
            }
            let a = a.borrow();
            let b = b.borrow();
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(x, y)| equal_depth(x, y, depth + 1))
        }
        #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        (Value::ManagedTask(a), Value::ManagedTask(b)) => a.same(b),
        (Value::Obj(a), Value::Obj(b)) => {
            if Rc::ptr_eq(a, b) {
                return true;
            }
            let a = a.borrow();
            let b = b.borrow();
            a.key == b.key
                && a.fields.len() == b.fields.len()
                && a.fields.iter().all(|(name, av)| {
                    b.get(name)
                        .map(|bv| equal_depth(av, bv, depth + 1))
                        .unwrap_or(false)
                })
        }
        (Value::CancellationToken(a), Value::CancellationToken(b)) => Arc::ptr_eq(a.flag(), b.flag()),
        (Value::Fn(a), Value::Fn(b)) => a.module == b.module && a.name == b.name,
        (Value::Bytes(a), Value::Bytes(b)) => {
            if Rc::ptr_eq(a, b) {
                return true;
            }
            a.borrow().as_slice() == b.borrow().as_slice()
        }
        (Value::MemView(a), Value::MemView(b)) => {
            let da = a.data.borrow();
            let db = b.data.borrow();
            &da[a.offset..a.offset + a.len] == &db[b.offset..b.offset + b.len]
        }
        (Value::Bytes(a), Value::MemView(b)) => {
            let da = a.borrow();
            let db = b.data.borrow();
            da.as_slice() == &db[b.offset..b.offset + b.len]
        }
        (Value::MemView(a), Value::Bytes(b)) => {
            let da = a.data.borrow();
            let db = b.borrow();
            &da[a.offset..a.offset + a.len] == db.as_slice()
        }
        (Value::Ptr(a), Value::Ptr(b)) => a == b,
        (Value::Rc(a), Value::Rc(b)) => Rc::ptr_eq(a, b),
        (Value::Arc(a), Value::Arc(b)) | (Value::RcFromArc(a), Value::RcFromArc(b)) => {
            Arc::ptr_eq(a, b)
        }
        (Value::Arena(a), Value::Arena(b)) => Rc::ptr_eq(a, b),
        (Value::ArenaRef(a), Value::ArenaRef(b)) => Rc::ptr_eq(a, b),
        _ => false,
    }
}

#[cfg(test)]
mod ownership_tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    #[test]
    fn int32x4_clones_copy_all_lanes_and_reject_erasure() {
        let original = Value::Int32x4(Int32x4([i32::MIN, -1, 0, i32::MAX]));
        assert!(Shared::from_value(&original).is_err());
        let mut copy = original.clone();
        assert!(values_equal(&original, &copy));
        let Value::Int32x4(v) = &mut copy else { panic!("expected vector") };
        v.0[0] = 42;
        assert!(!values_equal(&original, &copy));
        assert_eq!(original.display(), "int32x4(-2147483648, -1, 0, 2147483647)");
        assert!(original.as_i64().is_none());
    }

    #[test]
    fn rc_count_clone_weak_then_drop_releases_once() {
        let weak;
        {
            let x = Value::rc(Value::Int(7));
            let Value::Rc(inner) = &x else {
                panic!("expected Value::Rc");
            };
            assert_eq!(Rc::strong_count(inner), 1);

            let y = x.clone();
            let Value::Rc(inner_y) = &y else {
                panic!("expected Value::Rc");
            };
            assert!(Rc::ptr_eq(inner, inner_y));
            assert_eq!(Rc::strong_count(inner), 2);

            weak = Rc::downgrade(inner);
            assert!(weak.upgrade().is_some());

            drop(y);
            assert_eq!(Rc::strong_count(inner), 1);
            // `x` drops at the end of this block: the inner value is released
            // exactly once.
        }
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn arc_multi_thread_clone_drop_returns_to_zero() {
        let a = Value::arc(Shared::Int(42));
        let Value::Arc(inner) = a else {
            panic!("expected Value::Arc");
        };
        assert_eq!(Arc::strong_count(&inner), 1);

        const WORKERS: usize = 8;
        const ROUNDS: usize = 1_000;
        let started = Instant::now();
        let mut handles = Vec::with_capacity(WORKERS);
        for _ in 0..WORKERS {
            let arc: Arc<Mutex<Shared>> = Arc::clone(&inner);
            handles.push(std::thread::spawn(move || {
                for _ in 0..ROUNDS {
                    let held = arc.clone();
                    // clone and drop in the same iteration
                    drop(held);
                }
            }));
        }
        for h in handles {
            h.join().expect("worker panicked");
        }
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;

        // Every worker clone dropped; only the main handle remains.
        assert_eq!(Arc::strong_count(&inner), 1);
        {
            let guard = inner.lock().expect("arc poisoned");
            match &*guard {
                Shared::Int(n) => assert_eq!(*n, 42),
                other => panic!("unexpected shared payload: {other:?}"),
            }
        }

        // Count reached zero: the payload is released exactly once (Arc drops
        // the inner allocation a single time), not zero or two times.
        let weak = Arc::downgrade(&inner);
        drop(inner);
        assert_eq!(weak.strong_count(), 0);
        eprintln!(
            "arc bench: workers={WORKERS} rounds={ROUNDS} final_count=0 release=once elapsed_ms={elapsed_ms:.2}"
        );
    }

    #[test]
    fn live_arc_weak_returns_a_local_view_of_the_same_backing() {
        use crate::{builtins::call_method, interp::SendValue, source::Span, BufferHost, Vm};

        let mut vm = Vm::new(BufferHost::new());
        let owner = Value::arc(Shared::Int(42));
        let Value::Arc(backing) = &owner else {
            panic!("expected original Arc");
        };
        let weak = Arc::downgrade(backing);
        let mut call = |name, value| {
            call_method(&mut vm, name, value, Vec::new(), 0, Span::default()).unwrap()
        };
        let optional = call("Upgrade", Value::WeakArc(weak.clone()));
        let Value::LocalRcOption(LocalRcOption::Shared(held)) = &optional else {
            panic!("expected a present local optional reference, got {optional:?}");
        };
        assert!(Arc::ptr_eq(backing, held));
        assert!(SendValue::from_value(&owner).is_ok());
        assert!(SendValue::from_value(&optional).is_err());
        assert_eq!(weak.strong_count(), 2);
        let local = optional.inline_payload().expect("binding live payload");
        assert!(SendValue::from_value(&local).is_err());
        assert_eq!(local.display(), "rc(42)");
        assert_eq!(weak.strong_count(), 3);
        drop(optional);
        assert_eq!(weak.strong_count(), 2);
        let cloned = call("Clone", local.clone());
        assert!(values_equal(&local, &cloned));
        let Value::WeakArc(derived) = call("Downgrade", cloned) else {
            panic!("expected the original weak backing");
        };
        assert!(std::sync::Weak::ptr_eq(&weak, &derived));
        drop(owner);
        assert_eq!(derived.strong_count(), 1);
        assert_eq!(call("Get", local).as_i64(), Some(42));
        assert_eq!(derived.strong_count(), 0);
        assert!(matches!(call("Upgrade", Value::WeakArc(derived)),
            Value::LocalRcOption(LocalRcOption::None)));
    }

    #[test]
    fn arc_weak_upgrade_none_after_release() {
        let a = Value::arc(Shared::Str("hello".to_string()));
        let Value::Arc(inner) = a else {
            panic!("expected Value::Arc");
        };
        let weak = Arc::downgrade(&inner);
        assert!(weak.upgrade().is_some());
        drop(inner);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn arena_one_hundred_thousand_allocations_bulk_release() {
        use crate::{builtins::call_method, BufferHost, Span, Vm};

        let mut vm = Vm::new(BufferHost::new());
        let mut call = |name: &str, receiver: &Value, args| {
            call_method(&mut vm, name, receiver.clone(), args, 0, Span::default()).unwrap()
        };
        let frame = Value::arena();
        let alias = frame.clone();
        let Value::Arena(held) = &alias else {
            panic!("expected Value::Arena");
        };

        const N: usize = 100_000;
        let first = call("Alloc", &frame, vec![Value::Int(42)]);
        for i in 1..N - 2 {
            call("Alloc", &frame, vec![Value::Int(i as i64)]);
        }
        let only = Value::rc(Value::Int(21));
        let shared = Value::rc(Value::Int(22));
        let weak_only = call("Downgrade", &only, vec![]);
        let weak_shared = call("Downgrade", &shared, vec![]);
        call("Alloc", &frame, vec![only]);
        call("Alloc", &frame, vec![shared.clone()]);

        let capacity = held.borrow().slots.borrow().capacity();
        assert!(capacity >= N);
        assert_eq!(call("Len", &alias, vec![]).as_i64(), Some(N as i64));
        assert_eq!(call("Get", &first, vec![]).as_i64(), Some(42));
        assert_eq!(call("StrongCount", &weak_only, vec![]).as_i64(), Some(1));
        assert_eq!(call("StrongCount", &weak_shared, vec![]).as_i64(), Some(2));

        call("End", &alias, vec![]);
        assert!(!held.borrow().alive.get());
        let released = held.borrow().slots.borrow().capacity();
        assert_eq!(released, 0);
        assert_eq!(call("Len", &frame, vec![]).as_i64(), Some(0));
        assert_eq!(call("StrongCount", &weak_only, vec![]).as_i64(), Some(0));
        assert_eq!(call("StrongCount", &weak_shared, vec![]).as_i64(), Some(1));
        call("End", &frame, vec![]);
        assert!(!held.borrow().alive.get());
        assert_eq!(held.borrow().slots.borrow().capacity(), 0);
        assert_eq!(call("Get", &shared, vec![]).as_i64(), Some(22));
        drop(shared);
        assert_eq!(call("StrongCount", &weak_shared, vec![]).as_i64(), Some(0));
        eprintln!("arena slots={N} capacity_before_end={capacity} capacity_after_end={released}");
    }
}

