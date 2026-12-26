//! Stable, explicitly versioned field identity for opt-in VM hot classes.
//! This is an in-process compatibility contract, not a persistence format.

use std::collections::{BTreeMap, BTreeSet};

use crate::ast::{AnnoArg, AnnoValue, Annotation};
use crate::checker::{CheckedProject, StructDef};
use crate::record::RecordWire;
use crate::source::{Diagnostic, Span};
use crate::types::Type;

pub(crate) mod class_handle;
mod function;
mod handle;
mod identity;
mod interface_state;
pub(crate) mod pod_state;
pub(crate) use interface_state::InterfaceState;

const SCHEMA: &str = "WangSchema";
const RECORD: &str = "WangRecord";
const RECORD_INVALID: &str = "E_RECORD_SCHEMA_INVALID";
const FIELD: &str = "WangField";
const RESERVED: &str = "WangReservedField";
const INVALID: &str = "E_HOT_SCHEMA_INVALID";
const INCOMPATIBLE: &str = "E_HOT_SCHEMA_INCOMPATIBLE";

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Field<'a> {
    pub(crate) name: &'a str,
    pub(crate) ty: &'a Type,
}

pub(crate) struct Schema<'a> {
    pub(crate) id: &'a str,
    pub(crate) version: u32,
    pub(crate) fields: BTreeMap<u32, Field<'a>>,
    pub(crate) reserved: BTreeSet<u32>,
    /// Portable record constraints only; live migration uses just the ID.
    pub(crate) pinned_retired: BTreeMap<u32, RecordWire>,
    span: Span,
}

type DeclarationError = (Span, String);

fn has_schema_name(anno: &Annotation) -> bool {
    matches!(anno.name.as_str(), SCHEMA | RECORD | FIELD | RESERVED)
}

fn declaration_error(anno: &Annotation, message: impl Into<String>) -> DeclarationError {
    (anno.span, message.into())
}

fn named<'a>(anno: &'a Annotation, names: &[&str]) -> Option<Vec<&'a AnnoValue>> {
    if anno.args.len() != names.len() {
        return None;
    }
    names
        .iter()
        .map(|name| {
            let mut values = anno.args.iter().filter_map(|arg| match arg {
                AnnoArg::Named(n, value) if n == name => Some(value),
                _ => None,
            });
            values.next().filter(|_| values.next().is_none())
        })
        .collect()
}

fn positive_u32(value: &AnnoValue) -> Option<u32> {
    let AnnoValue::Int(n) = value else {
        return None;
    };
    u32::try_from(*n).ok().filter(|n| *n != 0)
}

fn numeric_id(anno: &Annotation) -> Result<u32, DeclarationError> {
    named(anno, &["id"])
        .and_then(|args| positive_u32(args[0]))
        .ok_or_else(|| {
            declaration_error(
                anno,
                format!("@{} requires only a positive uint32 id", anno.name),
            )
        })
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(crate) fn read(def: &StructDef) -> Result<Option<Schema<'_>>, DeclarationError> {
    read_schema(def, SCHEMA)
}

pub(crate) fn read_record(def: &StructDef) -> Result<Option<Schema<'_>>, DeclarationError> {
    read_schema(def, RECORD)
}

fn read_schema<'a>(
    def: &'a StructDef,
    marker: &str,
) -> Result<Option<Schema<'a>>, DeclarationError> {
    let mut schema_annos = def.annotations.iter().filter(|a| a.name == marker);
    let schema_anno = schema_annos.next();
    // The other opt-in owns these annotations; a record-only class does not
    // acquire a hot schema, and a hot-only class does not become a record.
    if schema_anno.is_none()
        && def
            .annotations
            .iter()
            .any(|a| matches!(a.name.as_str(), SCHEMA | RECORD))
    {
        return Ok(None);
    }
    for anno in &def.annotations {
        if anno.name == FIELD {
            return Err(declaration_error(
                anno,
                "@WangField belongs on a class field",
            ));
        }
        if anno.name == RESERVED && schema_anno.is_none() {
            return Err(declaration_error(
                anno,
                "@WangReservedField requires @WangSchema or @WangRecord",
            ));
        }
    }

    let Some(anno) = schema_anno else {
        for (_, _, annotations) in &def.fields {
            if let Some(anno) = annotations.iter().find(|a| has_schema_name(a)) {
                return Err(declaration_error(
                    anno,
                    format!(
                        "@{} is not allowed on a field of an unmarked type",
                        anno.name
                    ),
                ));
            }
        }
        return Ok(None);
    };
    if let Some(duplicate) = schema_annos.next() {
        return Err(declaration_error(duplicate, format!("duplicate @{marker}")));
    }
    if def.is_value || !def.type_params.is_empty() {
        return Err(declaration_error(
            anno,
            format!("@{marker} is only supported on nongeneric classes"),
        ));
    }

    let invalid_schema_args = || {
        declaration_error(
        anno,
        format!("@{marker} requires an id string of 1–128 ASCII letters, digits, '.', '_' or '-', and a positive uint32 version"),
    )
    };
    let args = named(anno, &["id", "version"]).ok_or_else(invalid_schema_args)?;
    let AnnoValue::Str(id) = args[0] else {
        return Err(invalid_schema_args());
    };
    if !valid_id(id) {
        return Err(invalid_schema_args());
    }
    let kind = if marker == RECORD {
        "record"
    } else {
        "hot schema"
    };
    if marker == RECORD && def.fields.len() > crate::record::MAX_FIELDS {
        return Err(declaration_error(
            anno,
            "record class exceeds the field count limit",
        ));
    }
    let mut schema = Schema {
        id,
        version: positive_u32(args[1]).ok_or_else(invalid_schema_args)?,
        fields: BTreeMap::new(),
        reserved: BTreeSet::new(),
        pinned_retired: BTreeMap::new(),
        span: anno.span,
    };

    let has_record = def.annotations.iter().any(|a| a.name == RECORD);
    for anno in def.annotations.iter().filter(|a| a.name == RESERVED) {
        let id = if let Some(args) = named(anno, &["id", "wire"]) {
            if !has_record {
                return Err(declaration_error(
                    anno,
                    "@WangReservedField wire type requires @WangRecord",
                ));
            }
            let id = positive_u32(args[0]).ok_or_else(|| {
                declaration_error(anno, "@WangReservedField requires a positive uint32 id")
            })?;
            if marker == RECORD {
                let wire = match args[1] {
                    AnnoValue::Str(wire) => RecordWire::from_name(wire),
                    _ => None,
                }
                .ok_or_else(|| {
                    declaration_error(
                        anno,
                        "@WangReservedField wire must be a canonical V1 scalar name string",
                    )
                })?;
                schema.pinned_retired.insert(id, wire);
            }
            id
        } else {
            numeric_id(anno)?
        };
        if !schema.reserved.insert(id) {
            return Err(declaration_error(
                anno,
                format!("duplicate reserved field id {id}"),
            ));
        }
    }
    for (name, ty, annotations) in &def.fields {
        if let Some(anno) = annotations
            .iter()
            .find(|a| matches!(a.name.as_str(), SCHEMA | RECORD | RESERVED))
        {
            return Err(declaration_error(
                anno,
                format!("@{} belongs on the class, not a field", anno.name),
            ));
        }
        let mut ids = annotations.iter().filter(|a| a.name == FIELD);
        let anno = ids.next().ok_or_else(|| {
            (
                def.span,
                format!("{}.{} requires @WangField(id = ...)", def.name, name),
            )
        })?;
        if let Some(duplicate) = ids.next() {
            return Err(declaration_error(duplicate, "duplicate @WangField"));
        }
        let id = numeric_id(anno)?;
        if schema.reserved.contains(&id) {
            return Err(declaration_error(
                anno,
                format!("field id {id} is reserved"),
            ));
        }
        if schema.fields.insert(id, Field { name, ty }).is_some() {
            return Err(declaration_error(anno, format!("duplicate field id {id}")));
        }
        let scalar = RecordWire::from_type(ty).is_some();
        if !(scalar || marker == SCHEMA && matches!(ty, Type::Bytes | Type::Json)) {
            return Err(declaration_error(
                anno,
                format!(
                    "{}.{} has unsupported {kind} field type {ty}",
                    def.name, name
                ),
            ));
        }
    }
    Ok(Some(schema))
}

fn diag(
    project: &CheckedProject,
    module: usize,
    span: Span,
    code: &str,
    message: impl Into<String>,
) -> Diagnostic {
    Diagnostic::error_code(
        Some(project.modules[module].source.clone()),
        span,
        code,
        message,
    )
}

pub(crate) fn check(project: &CheckedProject) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut types: Vec<_> = project.structs.values().collect();
    types.sort_by_key(|def| (def.module, def.span.start));
    let mut ids = BTreeMap::new();
    for def in types {
        match read(def) {
            Ok(Some(schema)) => {
                if let Some(first) = ids.insert(schema.id, def) {
                    diagnostics.push(diag(
                        project,
                        def.module,
                        schema.span,
                        INVALID,
                        format!(
                            "duplicate hot schema id `{}` on class `{}` (also on `{}`)",
                            schema.id, def.name, first.name
                        ),
                    ));
                }
            }
            Ok(None) => {}
            Err((span, message)) => {
                diagnostics.push(diag(project, def.module, span, INVALID, message))
            }
        }
    }
    let mut record_ids = BTreeMap::new();
    let mut records: Vec<_> = project
        .structs
        .values()
        .filter(|def| def.annotations.iter().any(|a| a.name == RECORD))
        .collect();
    records.sort_by_key(|def| (def.module, def.span.start));
    for def in records {
        match read_record(def) {
            Ok(Some(schema)) => {
                if let Some(first) = record_ids.insert(schema.id, def) {
                    diagnostics.push(diag(
                        project,
                        def.module,
                        schema.span,
                        RECORD_INVALID,
                        format!(
                            "duplicate record schema id `{}` on class `{}` (also on `{}`)",
                            schema.id, def.name, first.name
                        ),
                    ));
                }
            }
            Ok(None) => {}
            Err((span, message)) => {
                diagnostics.push(diag(project, def.module, span, RECORD_INVALID, message))
            }
        }
    }
    // These names opt into behavior, not inert metadata on other items.
    let mut misplaced = |module, annotations: &[Annotation]| {
        diagnostics.extend(
            annotations
                .iter()
                .filter(|a| has_schema_name(a))
                .map(|anno| {
                    diag(
                        project,
                        module,
                        anno.span,
                        if anno.name == RECORD {
                            RECORD_INVALID
                        } else {
                            INVALID
                        },
                        if anno.name == RECORD {
                            "@WangRecord is only supported in a class record declaration"
                                .to_string()
                        } else {
                            format!(
                                "@{} is only supported in a class hot schema declaration",
                                anno.name
                            )
                        },
                    )
                }),
        );
    };
    for def in project.functions.values() {
        misplaced(def.module, &def.annotations);
    }
    for def in project.enums.values() {
        misplaced(def.module, &def.annotations);
    }
    for def in project.interfaces.values() {
        misplaced(def.module, &def.annotations);
        for method in &def.methods {
            misplaced(method.module, &method.annotations);
        }
    }
    for def in project.globals.values() {
        misplaced(def.module, &def.annotations);
    }
    diagnostics.sort_by(|a, b| {
        let a_file = a.file.as_ref().map(|f| &f.path);
        let b_file = b.file.as_ref().map(|f| &f.path);
        (a_file, a.span.map(|s| s.start)).cmp(&(b_file, b.span.map(|s| s.start)))
    });
    diagnostics
}

#[derive(Default)]
pub(crate) struct Reload<'a> {
    pub(crate) modules: identity::Identity<'a>,
    /// Presence means this is not a legacy name-matched class.
    pub(crate) by_class: BTreeMap<&'a str, FieldMapping<'a>>,
}

#[derive(Default)]
pub(crate) struct FieldMapping<'a> {
    pub(crate) sources: BTreeMap<&'a str, &'a str>,
    pub(crate) retained: BTreeSet<&'a str>,
}

fn transition<'a>(from: &Schema<'a>, to: &Schema<'a>) -> Result<FieldMapping<'a>, String> {
    if to.id != from.id {
        return Err(format!(
            "schema id changed from `{}` to `{}`",
            from.id, to.id
        ));
    }
    if to.version < from.version {
        return Err(format!(
            "schema version downgraded from {} to {}",
            from.version, to.version
        ));
    }
    for id in &from.reserved {
        if to.fields.contains_key(id) {
            return Err(format!("reserved field id {id} was reused"));
        }
        if !to.reserved.contains(id) {
            return Err(format!("reserved field id {id} was removed"));
        }
    }
    let mut mapping = FieldMapping::default();
    for (id, prior) in &from.fields {
        match to.fields.get(id) {
            Some(next) => {
                if next.ty != prior.ty {
                    return Err(format!(
                        "field id {id} (`{}`) changed type from {} to {}",
                        next.name, prior.ty, next.ty
                    ));
                }
                mapping.sources.insert(next.name, prior.name);
                mapping.retained.insert(prior.name);
            }
            None if !to.reserved.contains(id) => {
                return Err(format!("removed field id {id} must be reserved"))
            }
            None => {}
        }
    }
    if to.version == from.version && (to.fields != from.fields || to.reserved != from.reserved) {
        return Err(format!(
            "field schema changed without increasing version {}",
            from.version
        ));
    }
    Ok(mapping)
}

pub(crate) fn preflight<'a>(
    previous: &'a CheckedProject,
    next: &'a CheckedProject,
) -> Result<Reload<'a>, Diagnostic> {
    for program in [previous, next] {
        if let Some((module, span)) = program.derive_request_site() {
            return Err(diag(program, module, span, INCOMPATIBLE,
                "source derives are not yet admitted for hot replacement"));
        }
    }
    let mut reload = Reload {
        modules: identity::Identity::pair(previous, next),
        ..Reload::default()
    };
    let entries: BTreeMap<_, _> = next
        .structs
        .values()
        .map(|def| ((reload.modules.new[def.module], def.name.as_str()), def))
        .collect();
    let old_entries: BTreeMap<_, _> = previous
        .structs
        .values()
        .map(|def| ((reload.modules.old[def.module], def.name.as_str()), def))
        .collect();
    for (identity, from) in old_entries {
        let from_schema = read(from)
            .map_err(|(span, message)| diag(previous, from.module, span, INCOMPATIBLE, message))?;
        let Some(to) = entries.get(&identity) else {
            if let Some(schema) = from_schema {
                return Err(diag(
                    previous,
                    from.module,
                    schema.span,
                    INCOMPATIBLE,
                    format!(
                        "hot schema `{}` class `{}` was removed or renamed",
                        schema.id, from.name
                    ),
                ));
            }
            continue;
        };
        let to_schema = read(to)
            .map_err(|(span, message)| diag(next, to.module, span, INCOMPATIBLE, message))?;
        let mapping = match (from_schema, to_schema) {
            (None, None) => continue,
            (Some(from_schema), Some(to_schema)) => {
                transition(&from_schema, &to_schema).map_err(|message| {
                    diag(
                        next,
                        to.module,
                        to_schema.span,
                        INCOMPATIBLE,
                        format!(
                            "hot schema `{}` for class `{}`: {message}",
                            from_schema.id, to.name
                        ),
                    )
                })?
            }
            _ => {
                return Err(diag(
                    next,
                    to.module,
                    to.span,
                    INCOMPATIBLE,
                    format!(
                        "class `{}` cannot switch between marked and unmarked hot schema",
                        to.name
                    ),
                ))
            }
        };
        reload.by_class.insert(to.key.as_str(), mapping);
    }
    reload.modules.check_retained(previous)?;
    Ok(reload)
}
