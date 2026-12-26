//! Bounded, explicit host record wire format. Never uses the VM's object
//! image, checked type keys, host handles, hot defaults, or package ABI.

use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::checker::{CheckedProject, StructDef};
use crate::hot_schema::{read_record, valid_id, Schema};
use crate::types::{FloatTy, IntTy, Type, UIntTy};
use crate::value::{Obj, Value};

const MAGIC: &[u8] = b"WNGR\x01";
pub const MAX_RECORD_BYTES: usize = 1_048_576;
pub(crate) const MAX_FIELDS: usize = 1024;

fn select<'a>(
    project: &'a CheckedProject,
    id: &str,
) -> Result<(&'a StructDef, Schema<'a>), String> {
    if !valid_id(id) {
        return Err("invalid expected record schema id".into());
    }
    let mut selected = None;
    for def in project.structs.values() {
        let Some(schema) = read_record(def).map_err(|(_, message)| message)? else {
            continue;
        };
        if schema.id == id {
            if selected.replace((def, schema)).is_some() {
                return Err(format!("ambiguous record schema id `{id}`"));
            }
        }
    }
    selected.ok_or_else(|| format!("record schema `{id}` is not installed"))
}

/// Compare published declarations before releasing a new record writer.
/// Individual record bytes cannot authenticate the producer's schema history.
pub fn verify_evolution(
    previous: &CheckedProject,
    next: &CheckedProject,
    id: &str,
) -> Result<(), String> {
    let (_, old) = select(previous, id)?;
    let (_, new) = select(next, id)?;
    verify_schema_evolution(&old, &new)
}

/// Check one installed writer -> reader pair, not the contents or provenance
/// of any particular save. Release history alone permits adding required fields;
/// V1 import cannot supply them from a writer that never emitted those IDs.
pub fn verify_read_compatibility(
    writer: &CheckedProject,
    reader: &CheckedProject,
    id: &str,
) -> Result<(), String> {
    let (_, old) = select(writer, id).map_err(|message| format!("writer: {message}"))?;
    let (_, new) = select(reader, id).map_err(|message| format!("reader: {message}"))?;
    verify_schema_evolution(&old, &new)?;
    // Existing IDs are already type-checked above. Numeric order ensures a
    // stable first error, including when class/field spellings have changed.
    for (field_id, field) in &new.fields {
        if !old.fields.contains_key(field_id) {
            return Err(format!(
                "record `{id}`: writer v{} lacks required field id {field_id} (`{}`) for reader v{}",
                old.version, field.name, new.version
            ));
        }
    }
    Ok(())
}

fn verify_schema_evolution(old: &Schema<'_>, new: &Schema<'_>) -> Result<(), String> {
    if new.version < old.version {
        return Err("record schema version downgraded".into());
    }
    for id in &old.reserved {
        if !new.reserved.contains(id) {
            return Err(format!(
                "record field id {id} was reused or not kept reserved"
            ));
        }
    }
    for (id, old_wire) in &old.pinned_retired {
        if new.pinned_retired.get(id) != Some(old_wire) {
            return Err(format!(
                "record field id {id} must keep its retired wire type {}",
                old_wire.name()
            ));
        }
    }
    for (id, field) in &old.fields {
        if let Some(next) = new.fields.get(id) {
            if field.ty != next.ty {
                return Err(format!("record field id {id} changed type"));
            }
        } else if !new.reserved.contains(id) {
            return Err(format!("removed record field id {id} must become reserved"));
        } else if let Some(wire) = new.pinned_retired.get(id) {
            if field.ty != wire.ty() {
                return Err(format!(
                    "record field id {id} retired wire type {} does not match {}",
                    wire.name(),
                    field.ty
                ));
            }
        }
    }
    if new.version == old.version
        && (new.fields.len() != old.fields.len()
            || new.reserved != old.reserved
            || new.pinned_retired != old.pinned_retired)
    {
        return Err("record shape changed without increasing its version".into());
    }
    Ok(())
}

// This order defines the immutable V1 tag numbers (starting at 1).
static WIRE_TYPES: [(&str, Type); 12] = [
    ("bool", Type::Bool),
    ("int8", Type::Int(IntTy::I8)),
    ("int16", Type::Int(IntTy::I16)),
    ("int32", Type::Int(IntTy::I32)),
    ("int64", Type::Int(IntTy::I64)),
    ("uint8", Type::UInt(UIntTy::U8)),
    ("uint16", Type::UInt(UIntTy::U16)),
    ("uint32", Type::UInt(UIntTy::U32)),
    ("uint64", Type::UInt(UIntTy::U64)),
    ("float32", Type::Float(FloatTy::F32)),
    ("float64", Type::Float(FloatTy::F64)),
    ("string", Type::Str),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RecordWire(usize);

impl RecordWire {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        WIRE_TYPES
            .iter()
            .position(|(known, _)| *known == name)
            .map(Self)
    }

    pub(crate) fn from_type(ty: &Type) -> Option<Self> {
        WIRE_TYPES
            .iter()
            .position(|(_, known)| known == ty)
            .map(Self)
    }

    fn from_tag(tag: u8) -> Option<Self> {
        let index = usize::from(tag.checked_sub(1)?);
        WIRE_TYPES.get(index).map(|_| Self(index))
    }

    fn tag(self) -> u8 {
        (self.0 + 1) as u8
    }

    fn ty(self) -> &'static Type {
        &WIRE_TYPES[self.0].1
    }

    pub(crate) fn name(self) -> &'static str {
        WIRE_TYPES[self.0].0
    }
}

fn encode_field(out: &mut Vec<u8>, id: u32, ty: &Type, value: &Value) -> Result<(), String> {
    let invalid = || format!("record field id {id}: invalid value for {ty}");
    let wire = RecordWire::from_type(ty).ok_or_else(invalid)?;
    let fixed;
    let bytes: &[u8] = match (ty, value) {
        (Type::Bool, Value::Bool(v)) => {
            fixed = u64::from(*v).to_le_bytes();
            &fixed[..1]
        }
        (Type::Int(width), Value::Int(v)) if width.wrap(*v) == *v => {
            fixed = v.to_le_bytes();
            let len = width.bits() as usize / 8;
            &fixed[..len]
        }
        (Type::UInt(width), Value::UInt(v)) if width.wrap(*v) == *v => {
            fixed = v.to_le_bytes();
            let len = width.bits() as usize / 8;
            &fixed[..len]
        }
        (Type::Float(FloatTy::F32), Value::Float(v))
            if v.is_finite() && f64::from(*v as f32) == *v =>
        {
            fixed = u64::from((*v as f32).to_bits()).to_le_bytes();
            &fixed[..4]
        }
        (Type::Float(FloatTy::F64), Value::Float(v)) if v.is_finite() => {
            fixed = v.to_bits().to_le_bytes();
            &fixed
        }
        (Type::Str, Value::Str(v)) => v.as_bytes(),
        _ => return Err(invalid()),
    };
    if bytes.len() > MAX_RECORD_BYTES.saturating_sub(out.len()).saturating_sub(9)
        || out.len() > MAX_RECORD_BYTES - 9
    {
        return Err("record exceeds the byte limit".into());
    }
    out.extend_from_slice(&id.to_le_bytes());
    out.push(wire.tag());
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

fn decode_field(id: u32, ty: &Type, payload: &[u8]) -> Result<Value, String> {
    let invalid = || format!("record field id {id}: invalid payload for {ty}");
    match ty {
        Type::Bool => match payload {
            [0] => Ok(Value::Bool(false)),
            [1] => Ok(Value::Bool(true)),
            _ => Err(invalid()),
        },
        Type::Int(width) if payload.len() == width.bits() as usize / 8 => {
            // The supported widths are all positive. Sign-extend the narrow payload.
            let mut bytes = [if payload[payload.len() - 1] & 0x80 != 0 {
                0xff
            } else {
                0
            }; 8];
            bytes[..payload.len()].copy_from_slice(payload);
            Ok(Value::Int(i64::from_le_bytes(bytes)))
        }
        Type::UInt(width) if payload.len() == width.bits() as usize / 8 => {
            let mut bytes = [0; 8];
            bytes[..payload.len()].copy_from_slice(payload);
            Ok(Value::UInt(u64::from_le_bytes(bytes)))
        }
        Type::Float(FloatTy::F32) => {
            let value = f32::from_le_bytes(payload.try_into().map_err(|_| invalid())?);
            if !value.is_finite() {
                return Err(invalid());
            }
            Ok(Value::Float(f64::from(value)))
        }
        Type::Float(FloatTy::F64) => {
            let value = f64::from_le_bytes(payload.try_into().map_err(|_| invalid())?);
            if !value.is_finite() {
                return Err(invalid());
            }
            Ok(Value::Float(value))
        }
        Type::Str => Ok(Value::str(
            std::str::from_utf8(payload).map_err(|_| invalid())?,
        )),
        _ => Err(invalid()),
    }
}

fn record_header(schema: &Schema<'_>) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.push(schema.id.len() as u8);
    out.extend_from_slice(schema.id.as_bytes());
    out.extend_from_slice(&schema.version.to_le_bytes());
    out.extend_from_slice(&(schema.fields.len() as u16).to_le_bytes());
    out
}

/// Export one initialized typed global. Empty module refers to the entry
/// module; otherwise use an exact checked module path, never a short name.
pub fn export_global(
    project: &CheckedProject,
    globals: &std::collections::HashMap<String, Value>,
    module: &str,
    name: &str,
) -> Result<Vec<u8>, String> {
    let module = if module.is_empty() {
        project.entry
    } else {
        project
            .modules
            .iter()
            .find(|m| m.path == module)
            .ok_or_else(|| format!("record module `{module}` is not installed"))?
            .id
    };
    let key = format!("m{module}::{name}");
    let global = project
        .globals
        .get(&key)
        .ok_or_else(|| format!("record global `{name}` is not installed"))?;
    let Type::Struct(class) = &global.ty else {
        return Err("record global must be a marked class".into());
    };
    let def = project
        .structs
        .get(class)
        .ok_or("record global class is not installed")?;
    let schema = read_record(def)
        .map_err(|(_, message)| message)?
        .ok_or("record global class requires @WangRecord")?;
    let Some(Value::Obj(value)) = globals.get(&key) else {
        return Err("record global has no initialized class value".into());
    };
    let value = value
        .try_borrow()
        .map_err(|_| "record global is currently being modified")?;
    if value.key != def.key || value.name != def.name || value.fields.len() != schema.fields.len() {
        return Err("record global does not match its checked class".into());
    }
    let mut out = record_header(&schema);
    for (id, field) in &schema.fields {
        let value = value
            .get(field.name)
            .ok_or_else(|| format!("record field id {id} is not initialized"))?;
        encode_field(&mut out, *id, field.ty, value)?;
    }
    Ok(out)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        let (result, remaining) = self.0.split_at_checked(len).ok_or("truncated record")?;
        self.0 = remaining;
        Ok(result)
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N], String> {
        self.take(N)?
            .try_into()
            .map_err(|_| "truncated record".into())
    }
}

/// Read a complete record into a detached instance of the current schema.
/// No globals, hooks, defaults, initializers or host handles are touched.
pub fn import(project: &CheckedProject, expected_id: &str, bytes: &[u8]) -> Result<Value, String> {
    if bytes.len() > MAX_RECORD_BYTES {
        return Err("record exceeds the byte limit".into());
    }
    let (def, schema) = select(project, expected_id)?;
    let mut fields = decode_fields(&schema, bytes, false)?;
    let mut values = Vec::with_capacity(def.fields.len());
    for (name, _, _) in &def.fields {
        let value = fields
            .remove(name.as_str())
            .ok_or_else(|| format!("missing required record field `{name}`"))?;
        values.push((name.clone(), value));
    }
    Ok(Value::obj(Obj {
        key: def.key.clone(),
        name: def.name.clone(),
        fields: values,
    }))
}

/// A checked configuration projection carries neither a VM object nor a borrow.
pub(crate) enum ConfigScalar {
    Bool(bool),
    I64(i64),
}

/// Validate the entirety of the exact record before selecting caller-bound
/// numeric IDs. Reuse the actual wire decoder; do not construct a class.
pub(crate) fn project_configuration(
    project: &CheckedProject,
    id: &str,
    bytes: &[u8],
    ids: &[u32],
) -> Result<(u32, Vec<ConfigScalar>), String> {
    if bytes.len() > MAX_RECORD_BYTES {
        return Err("record exceeds the byte limit".into());
    }
    let (_, schema) = select(project, id)?;
    let fields = decode_fields(&schema, bytes, true)?;
    let selected = ids.iter().map(|&id| {
        let field = schema.fields.get(&id).ok_or_else(|| format!("configuration field {id} is not active"))?;
        match (field.ty, fields.get(field.name)) {
            (Type::Bool, Some(Value::Bool(value))) => Ok(ConfigScalar::Bool(*value)),
            (Type::Int(IntTy::I64), Some(Value::Int(value))) => Ok(ConfigScalar::I64(*value)),
            _ => Err(format!("configuration field {id} must be bool or int64")),
        }
    }).collect::<Result<Vec<_>, _>>()?;
    Ok((schema.version, selected))
}

// Ordinary import permits compatible older records and checks missing fields
// in declaration order above. Both migration inputs require the exact version
// and every active ID, including IDs the next release will retire.
fn decode_fields<'a>(
    schema: &Schema<'a>,
    bytes: &[u8],
    exact: bool,
) -> Result<BTreeMap<&'a str, Value>, String> {
    let mut reader = Reader(bytes);
    if reader.take(MAGIC.len())? != MAGIC {
        return Err("unknown record format".into());
    }
    let [id_len] = reader.fixed::<1>()?;
    let id = reader.take(id_len.into())?;
    if id != schema.id.as_bytes() {
        return Err("unexpected record schema id".into());
    }
    let writer_version = u32::from_le_bytes(reader.fixed()?);
    if writer_version == 0 || writer_version > schema.version {
        return Err("unsupported writer schema version (future or zero)".into());
    }
    if exact && writer_version != schema.version {
        return Err("record migration requires the exact declared version".into());
    }
    let count = usize::from(u16::from_le_bytes(reader.fixed()?));
    if count > MAX_FIELDS {
        return Err("record exceeds the field count limit".into());
    }
    let mut fields = BTreeMap::new();
    let mut prior = 0;
    for _ in 0..count {
        let id = u32::from_le_bytes(reader.fixed()?);
        if id <= prior {
            return Err("record field ids must be positive, unique and sorted".into());
        }
        prior = id;
        let [tag] = reader.fixed::<1>()?;
        let wire = RecordWire::from_tag(tag)
            .ok_or_else(|| format!("record field id {id}: unknown type tag"))?;
        let ty = wire.ty();
        let len = u32::from_le_bytes(reader.fixed()?) as usize;
        let payload = reader.take(len)?;
        if let Some(field) = schema.fields.get(&id) {
            if field.ty != ty {
                return Err(format!("record field id {id} has the wrong type"));
            }
            fields.insert(field.name, decode_field(id, ty, payload)?);
        } else if writer_version < schema.version && schema.reserved.contains(&id) {
            // An older writer may still own this field. Validate even retired
            // payloads; current-version writers must never emit tombstones.
            if let Some(expected) = schema.pinned_retired.get(&id) {
                if *expected != wire {
                    return Err(format!(
                        "retired record field id {id} requires wire type {}, got {}",
                        expected.name(),
                        wire.name()
                    ));
                }
            }
            decode_field(id, ty, payload)?;
        } else {
            return Err(format!("unknown or reserved record field id {id}"));
        }
    }
    if !reader.0.is_empty() {
        return Err("trailing bytes after record".into());
    }
    if exact {
        for (id, field) in &schema.fields {
            if !fields.contains_key(field.name) {
                return Err(format!("missing required record field id {id}"));
            }
        }
    }
    Ok(fields)
}

/// Fill only newly required fields in one checked, adjacent WNGR1 step.
/// The old record and the seed must each be complete for their own exact
/// release. This neither imports objects nor runs initializers or defaults.
pub fn migrate_adjacent(
    writer: &CheckedProject,
    reader: &CheckedProject,
    id: &str,
    input: &[u8],
    seed: &[u8],
) -> Result<Vec<u8>, String> {
    if input.len() > MAX_RECORD_BYTES || seed.len() > MAX_RECORD_BYTES {
        return Err("record exceeds the byte limit".into());
    }
    let (_, old) = select(writer, id).map_err(|e| format!("writer: {e}"))?;
    let (_, new) = select(reader, id).map_err(|e| format!("reader: {e}"))?;
    check_adjacent(&old, &new)?;
    reencode_step(&old, &new, input, Some(seed))
}

fn check_adjacent(old: &Schema<'_>, new: &Schema<'_>) -> Result<(), String> {
    if old.version.checked_add(1) != Some(new.version) {
        return Err("record migration requires adjacent increasing schema versions".into());
    }
    verify_schema_evolution(old, new)
}

// Decode *all* old and seed fields, even those that will not reach the output.
fn reencode_step(
    old: &Schema<'_>,
    new: &Schema<'_>,
    input: &[u8],
    seed: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let adds_fields = new.fields.keys().any(|key| !old.fields.contains_key(key));
    match (adds_fields, seed) {
        (false, Some(_)) => return Err("no new required field; use strict record import".into()),
        (true, None) => return Err("new required fields need an explicit fill seed".into()),
        _ => {}
    }

    let saved = decode_fields(old, input, true).map_err(|e| format!("input: {e}"))?;
    let supplied = match seed {
        Some(bytes) => decode_fields(new, bytes, true).map_err(|e| format!("seed: {e}"))?,
        None => BTreeMap::new(),
    };
    let mut out = record_header(new);
    for (key, next) in &new.fields {
        // Select by numeric identity before looking up either field name.
        // There is no fallback to the seed for a retained ID.
        let value = match old.fields.get(key) {
            Some(prior) => saved.get(prior.name),
            None => supplied.get(next.name),
        }
        .ok_or_else(|| format!("missing required record field id {key}"))?;
        encode_field(&mut out, *key, next.ty, value)?;
    }
    Ok(out)
}

/// Maximum adjacent transitions in a single explicit WNGR1 route.
pub const MAX_MIGRATION_STEPS: usize = 32;

/// The caller authorizes every destination. No release discovery or live defaults.
#[derive(Clone, Copy)]
pub enum MigrationStep<'a> {
    /// Re-encode retained IDs, allowing renames and explicit retirements only.
    Reencode(&'a CheckedProject),
    /// Supply a complete destination record, used only for newly required IDs.
    Fill {
        reader: &'a CheckedProject,
        seed: &'a [u8],
    },
}

/// Execute 1..=MAX_MIGRATION_STEPS strictly adjacent transitions, returning
/// only the final bytes. A newly pinned retired ID requires an active declaration
/// in this route. Pins already present at the start are binding as usual.
///
/// This checks the supplied declarations, not the authenticity of their
/// provenance. No initializer, registry, live object or file is involved.
pub fn migrate_chain<'a>(
    writer: &'a CheckedProject,
    id: &str,
    input: &[u8],
    steps: &[MigrationStep<'a>],
) -> Result<Vec<u8>, String> {
    if !(1..=MAX_MIGRATION_STEPS).contains(&steps.len()) {
        return Err(format!(
            "expected 1..={MAX_MIGRATION_STEPS} record migration steps"
        ));
    }
    if input.len() > MAX_RECORD_BYTES {
        return Err("record exceeds the byte limit".into());
    }
    let (_, mut old) = select(writer, id).map_err(|e| format!("writer: {e}"))?;
    let mut active_wires = BTreeMap::new();
    let mut bytes = Cow::Borrowed(input);
    for (index, &step) in steps.iter().enumerate() {
        let (new, next) = advance(&old, &bytes, step, &mut active_wires)
            .map_err(|e| format!("record migration step {}: {e}", index + 1))?;
        old = new;
        bytes = Cow::Owned(next);
    }
    Ok(bytes.into_owned())
}

fn advance<'a>(
    old: &Schema<'_>,
    input: &[u8],
    step: MigrationStep<'a>,
    active_wires: &mut BTreeMap<u32, RecordWire>,
) -> Result<(Schema<'a>, Vec<u8>), String> {
    let (reader, seed) = match step {
        MigrationStep::Reencode(reader) => (reader, None),
        MigrationStep::Fill { reader, seed } => (reader, Some(seed)),
    };
    if seed.is_some_and(|bytes| bytes.len() > MAX_RECORD_BYTES) {
        return Err("record exceeds the byte limit".into());
    }
    let (_, new) = select(reader, old.id).map_err(|e| format!("reader: {e}"))?;
    check_adjacent(old, &new)?;

    // Pairwise evolution forbids reuse but an untyped tombstone does not
    // preserve its original type. Remember types at retirement, not names.
    for (&id, field) in &old.fields {
        if new.fields.contains_key(&id) {
            continue;
        }
        let wire = RecordWire::from_type(field.ty)
            .ok_or_else(|| format!("record field id {id} has no wire type"))?;
        active_wires.insert(id, wire);
    }
    for (&id, wire) in &new.pinned_retired {
        if old.pinned_retired.contains_key(&id) {
            continue; // Already checked by verify_schema_evolution.
        }
        let prior = active_wires.get(&id).ok_or_else(|| {
            format!("record field id {id} has no active declaration for a new wire pin")
        })?;
        if wire != prior {
            return Err(format!(
                "record field id {id} retired wire type {} does not match earlier {}",
                wire.name(),
                prior.name()
            ));
        }
    }
    let next = reencode_step(old, &new, input, seed)?;
    Ok((new, next))
}
