//! Logical data layout, independent of VM tags and the native calling convention.
use crate::checker::{CheckedProject, StructDef};
use crate::types::{FixedArrayElement, FixedFieldArray, FloatTy, IntTy, Type, UIntTy};
use crate::Diagnostic;
use serde::Serialize;
use sha2::{Digest, Sha256};

const MAX_WORDS: usize = 4;
const MAX_RECORD_DEPTH: usize = 16;
const WORD_BYTES: u32 = 4;

/// The checker normalizes in-range literals at the destination. Computed
/// operands keep their own arithmetic width until packing, with no narrowing.
pub(crate) fn unsigned_operand(dest: UIntTy, ty: &Type) -> bool {
    matches!(ty, Type::UInt(src) if src.bits() <= dest.bits())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueFieldKind {
    Int32,
    Int64,
    Float32,
    Record,
    FixedArray(FixedElementLayout),
    UInt32,
    UInt64,
    /// Logical member only. Never copy this lane as plain bits.
    OwnedArcI64,
}

/// The physical element descriptor is issued only while resolving a field.
/// The nominal authorization remains on FieldLayout::declared. All internal
/// ranges use 32-bit words; byte getters agree with the logical layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedElementLayout {
    element: FixedArrayElement<()>,
    count: u8,
    stride_words: u8,
    align_words: u8,
}

impl FixedElementLayout {
    pub fn count(self) -> usize {
        usize::from(self.count)
    }

    pub fn stride(self) -> u32 {
        u32::from(self.stride_words) * WORD_BYTES
    }

    pub fn align(self) -> u32 {
        u32::from(self.align_words) * WORD_BYTES
    }

    fn covers(self, slot: ValueSlot) -> bool {
        let stride = usize::from(self.stride_words);
        let align = usize::from(self.align_words);
        matches!(align, 1 | 2)
            && stride > 0
            && stride % align == 0
            && self.count() > 0
            && slot.start % align == 0
            && slot.end <= MAX_WORDS
            && slot.words().len() == self.count() * stride
    }
}

pub(crate) fn arc_i64(ty: &Type) -> bool {
    matches!(ty, Type::Arc(payload) if **payload == Type::Int(IntTy::I64))
}

/// Exactly two checked owner masks. Bit i is a strong reference at word 2*i;
/// equal-width POD data never carries either permission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OwnerShape {
    Tagged = 0b10,
    Pair = 0b11,
}

/// A proved interval within the private four-word carrier. Its range is not a
/// byte-storage API; neither backend may reinterpret a different layout here.
#[derive(Debug, Clone, Copy)]
pub struct ValueSlot {
    start: usize,
    end: usize,
    pub kind: ValueFieldKind,
}

impl ValueSlot {
    pub fn words(self) -> std::ops::Range<usize> {
        self.start..self.end
    }

    /// Equal width is not enough: signed and unsigned records use different
    /// projections even when their physical offsets are identical.
    pub(crate) fn matches_type(self, ty: &Type) -> bool {
        match (self.kind, ty) {
            (ValueFieldKind::Int32, Type::Int(IntTy::I32))
            | (ValueFieldKind::UInt32, Type::UInt(UIntTy::U32))
            | (ValueFieldKind::Float32, Type::Float(FloatTy::F32)) => self.words().len() == 1,
            (ValueFieldKind::FixedArray(shape), Type::FixedFieldArray(declared)) => {
                shape.element == declared.element.storage()
                    && shape.count() == declared.count()
                    && shape.covers(self)
            }
            (ValueFieldKind::Int64, Type::Int(IntTy::I64))
            | (ValueFieldKind::UInt64, Type::UInt(UIntTy::U64)) => {
                self.start % 2 == 0 && self.words().len() == 2
            }
            (ValueFieldKind::OwnedArcI64, _) => {
                matches!((self.start, self.end), (0, 2) | (2, 4)) && arc_i64(ty)
            }
            (ValueFieldKind::Record, Type::Struct(_)) => true,
            _ => false,
        }
    }

    pub fn fixed_element(self, index: usize) -> Option<Self> {
        let ValueFieldKind::FixedArray(shape) = self.kind else {
            return None;
        };
        if index >= shape.count() || !shape.covers(self) {
            return None;
        }
        let stride = usize::from(shape.stride_words);
        let start = self.start + index * stride;
        let kind = match shape.element {
            FixedArrayElement::Int32 => ValueFieldKind::Int32,
            FixedArrayElement::Int64 => ValueFieldKind::Int64,
            FixedArrayElement::UInt32 => ValueFieldKind::UInt32,
            FixedArrayElement::UInt64 => ValueFieldKind::UInt64,
            FixedArrayElement::Float32 => ValueFieldKind::Float32,
            FixedArrayElement::Record(()) => ValueFieldKind::Record,
        };
        Some(Self { start, end: start + stride, kind })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FieldLayout {
    pub name: String,
    pub type_id: String,
    pub offset: u32,
    pub size: u32,
    pub align: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nested_layout_hash: Option<String>,
    #[serde(skip)]
    pub(crate) register: ValueSlot,
    #[serde(skip)]
    declared: Type,
    // Derived while resolving a nominal child, never from a printed type or hash.
    #[serde(skip)]
    nested_pod: Option<bool>,
}

impl FieldLayout {
    /// A nominal child key is as significant as the shared word interval.
    pub(crate) fn checked_slot(&self, ty: &Type) -> Option<ValueSlot> {
        let slot = self.register;
        if &self.declared != ty || !slot.matches_type(ty) {
            return None;
        }
        if let ValueFieldKind::FixedArray(shape) = slot.kind {
            let child = matches!(shape.element, FixedArrayElement::Record(()));
            if shape.align() != self.align
                || shape.stride() * shape.count() as u32 != self.size
                || self.offset != slot.start as u32 * WORD_BYTES
                || self.nested_pod != child.then_some(true)
                || self.nested_layout_hash.is_some() != child
            {
                return None;
            }
        }
        Some(slot)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ValueLayout {
    pub size: u32,
    pub align: u32,
    pub fields: Vec<FieldLayout>,
}

impl ValueLayout {
    /// The source declaration is constrained when computing the layout. Recheck
    /// each interval and concrete type here before authorizing any ownership op.
    pub(crate) fn owner_shape(&self) -> Option<OwnerShape> {
        let [first, last] = self.fields.as_slice() else { return None };
        if (self.size, self.align) != (16, 8)
            || (last.offset, last.size, last.align) != (8, 8, 8)
            || last.register.words() != (2..4)
            || !matches!(last.checked_slot(&last.declared)?.kind, ValueFieldKind::OwnedArcI64)
            || first.offset != 0
        {
            return None;
        }
        let low = first.checked_slot(&first.declared)?;
        match (low.kind, first.size, first.align) {
            (ValueFieldKind::UInt32, 4, 4) if low.words() == (0..1) => Some(OwnerShape::Tagged),
            (ValueFieldKind::OwnedArcI64, 8, 8) if low.words() == (0..2) => Some(OwnerShape::Pair),
            _ => None,
        }
    }

    /// Permission to copy checked fields as plain words, not a storage or ABI
    /// guarantee. New field kinds are non-POD until explicitly proved here.
    pub fn is_pod(&self) -> bool {
        !self.fields.is_empty()
            && self.fields.iter().all(|field| {
                let slot = field.register;
                if field.checked_slot(&field.declared).is_none()
                    || slot.start >= slot.end
                    || slot.end > MAX_WORDS
                    || field.offset != slot.start as u32 * WORD_BYTES
                    || field.size != slot.words().len() as u32 * WORD_BYTES
                    || field.offset + field.size > self.size
                {
                    return false;
                }
                match (slot.kind, field.nested_pod) {
                    (
                        ValueFieldKind::Int32
                        | ValueFieldKind::Int64
                        | ValueFieldKind::UInt32
                        | ValueFieldKind::Float32
                        | ValueFieldKind::UInt64,
                        None,
                    ) => field.nested_layout_hash.is_none(),
                    // checked_slot proved child POD, layout and stride for arrays.
                    (ValueFieldKind::FixedArray(_), _) => true,
                    (ValueFieldKind::Record, Some(true)) => field.nested_layout_hash.is_some(),
                    _ => false,
                }
            })
    }

    /// Structural fingerprint, not nominal identity or serialization authority.
    pub fn fingerprint(&self) -> String {
        let mut h = Sha256::new();
        h.update(b"wang-layout/1:le\0");
        h.update(self.size.to_le_bytes());
        h.update(self.align.to_le_bytes());
        for f in &self.fields {
            // For nested records, hash the child shape instead of the
            // loader-local nominal key. Flat field hashes are unchanged.
            // [Child; 1] must remain distinct from Child even when all
            // physical dimensions coincide. No loader key enters this hash.
            let grouped;
            let type_shape = match (f.register.kind, f.nested_layout_hash.as_ref()) {
                (ValueFieldKind::FixedArray(shape), Some(hash)) => {
                    grouped = format!("fixed-array<{hash},{}>", shape.count());
                    &grouped
                }
                (_, Some(hash)) => hash,
                (_, None) => &f.type_id,
            };
            for text in [&f.name, type_shape] {
                h.update((text.len() as u64).to_le_bytes());
                h.update(text.as_bytes());
            }
            h.update(f.offset.to_le_bytes());
            h.update(f.size.to_le_bytes());
            h.update(f.align.to_le_bytes());
        }
        format!("sha256:{:x}", h.finalize())
    }
}

fn resolve_pod<'a>(
    project: &'a CheckedProject,
    key: &str,
    field: &str,
    path: &mut Vec<&'a str>,
) -> Result<ValueLayout, String> {
    let def = project.structs.get(key).ok_or("missing value record definition")?;
    let child = resolve(project, def, path)?;
    if !child.is_pod() {
        return Err(format!("field {field} cannot embed an owning record"));
    }
    Ok(child)
}

fn resolve_fixed<'a>(
    project: &'a CheckedProject,
    field: &str,
    shape: &FixedFieldArray,
    path: &mut Vec<&'a str>,
) -> Result<(FixedElementLayout, Option<String>), String> {
    let (size, align, hash) = match &shape.element {
        FixedArrayElement::Int32 | FixedArrayElement::UInt32 | FixedArrayElement::Float32 => {
            (WORD_BYTES, WORD_BYTES, None)
        }
        FixedArrayElement::Int64 | FixedArrayElement::UInt64 => (8, 8, None),
        FixedArrayElement::Record(key) => {
            let child = resolve_pod(project, key, field, path)?;
            (child.size, child.align, Some(child.fingerprint()))
        }
    };
    // Each resolved child already includes its own tail padding. No caller
    // may compress that interval or align the field to the carrier width.
    let physical = FixedElementLayout {
        element: shape.element.storage(),
        count: shape.count() as u8,
        stride_words: (size / WORD_BYTES) as u8,
        align_words: (align / WORD_BYTES) as u8,
    };
    Ok((physical, hash))
}

fn resolve<'a>(
    project: &'a CheckedProject,
    def: &'a StructDef,
    path: &mut Vec<&'a str>,
) -> Result<ValueLayout, String> {
    if !def.is_value {
        return Err(format!("{} is a class; object layout is opaque", def.name));
    }
    if path.contains(&def.key.as_str()) {
        return Err(format!("recursive value struct layout at {}", def.name));
    }
    if path.len() == MAX_RECORD_DEPTH {
        return Err(format!(
            "nested value structs exceed {MAX_RECORD_DEPTH} levels"
        ));
    }
    if !(1..=MAX_WORDS).contains(&def.fields.len()) {
        return Err("a value struct requires 1 to 4 fields".into());
    }
    path.push(&def.key);
    let mut fields = Vec::with_capacity(def.fields.len());
    let mut next_word: usize = 0;
    let mut align_words: usize = 1;
    for (name, ty, _) in &def.fields {
        let mut nested_pod = None;
        let (kind, size, align, nested_layout_hash) = match ty {
            Type::Int(IntTy::I32) => (ValueFieldKind::Int32, WORD_BYTES, WORD_BYTES, None),
            Type::Int(IntTy::I64) => (ValueFieldKind::Int64, 8, 8, None),
            Type::UInt(UIntTy::U32) => (ValueFieldKind::UInt32, WORD_BYTES, WORD_BYTES, None),
            Type::UInt(UIntTy::U64) => (ValueFieldKind::UInt64, 8, 8, None),
            ty if arc_i64(ty)
                && !def.is_pub
                && def.type_params.is_empty()
                && def.generic_instance.is_none()
                && matches!(def.fields.as_slice(), [(_, low, _), (_, high, _)]
                    if arc_i64(high) && (arc_i64(low) || *low == Type::UInt(UIntTy::U32))) =>
            {
                (ValueFieldKind::OwnedArcI64, 8, 8, None)
            }
            Type::Float(FloatTy::F32) => (ValueFieldKind::Float32, WORD_BYTES, WORD_BYTES, None),
            Type::FixedFieldArray(shape) => {
                let (element, hash) = resolve_fixed(project, name, shape, path)?;
                if matches!(element.element, FixedArrayElement::Record(())) {
                    nested_pod = Some(true);
                }
                (
                    ValueFieldKind::FixedArray(element),
                    element.stride() * element.count() as u32,
                    element.align(),
                    hash,
                )
            }
            Type::Struct(key) if project.structs.get(key).is_some_and(|d| d.is_value) => {
                let child = resolve_pod(project, key, name, path)?;
                nested_pod = Some(true);
                (
                    ValueFieldKind::Record,
                    child.size,
                    child.align,
                    Some(child.fingerprint()),
                )
            }
            _ => {
                return Err(format!(
                    "field {name} requires int32, int64, uint32, float32, uint64, a POD record or an inline array of those"
                ))
            }
        };
        // Scalar and child layouts are 1- or 2-word aligned. The child size
        // includes its own tail padding, never free space for the next field.
        let field_align = (align / WORD_BYTES) as usize;
        align_words = align_words.max(field_align);
        next_word = next_word.next_multiple_of(field_align);
        let end_word = next_word + (size / WORD_BYTES) as usize;
        if end_word > MAX_WORDS {
            if align_words > 1 {
                return Err(format!(
                    "value struct {} exceeds 16 bytes including alignment at field {name}",
                    def.name
                ));
            }
            return Err(format!(
                "value struct {} exceeds 4 scalar leaves at field {name}",
                def.name
            ));
        }
        fields.push(FieldLayout {
            name: name.clone(),
            type_id: ty.key(),
            offset: next_word as u32 * WORD_BYTES,
            size,
            align,
            declared: ty.clone(),
            nested_pod,
            nested_layout_hash,
            register: ValueSlot {
                start: next_word,
                end: end_word,
                kind,
            },
        });
        next_word = end_word;
    }
    path.pop();
    Ok(ValueLayout {
        // MAX_WORDS is a multiple of every admitted field alignment.
        size: next_word.next_multiple_of(align_words) as u32 * WORD_BYTES,
        align: align_words as u32 * WORD_BYTES,
        fields,
    })
}

pub(crate) fn check(project: &mut CheckedProject) -> Vec<Diagnostic> {
    let mut defs: Vec<_> = project.structs.values().filter(|d| d.is_value).collect();
    defs.sort_by_key(|d| &d.key);
    let mut diagnostics = Vec::new();
    for def in defs {
        match resolve(project, def, &mut Vec::new()) {
            Ok(layout) => {
                project.value_layouts.insert(def.key.clone(), layout);
            }
            Err(message) => diagnostics.push(Diagnostic::error_code(
                Some(project.modules[def.module].source.clone()),
                def.span,
                "E_VALUE_LAYOUT",
                message,
            )),
        }
    }
    diagnostics
}
