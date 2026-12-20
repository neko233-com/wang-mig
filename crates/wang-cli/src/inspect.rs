//! Read-only project queries. Never run entry points, lifecycle hooks or plugins.
use super::{build_project, validate_profile, Project};
use serde_json::{json, Value};
use std::path::PathBuf;
use wang_core::checker::CheckedProject;
use wang_core::layout::ValueLayout;
use wang_core::types::Type;
use wang_core::Diagnostic;

pub(crate) mod check_session;

const CHECK_FORMAT: &str = "wang-check/1";

#[derive(clap::Args)]
pub struct Input {
    #[arg(default_value = ".")]
    pub path: PathBuf,
    #[arg(long)]
    pub profile: Option<String>,
    /// Compact machine-readable output. The default is pretty JSON.
    #[arg(long)]
    pub json: bool,
}

/// Ownership/borrow analysis mode.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code)]
pub(crate) enum OwnershipMode {
    /// Skip the ownership pass entirely.
    Off,
    /// Default safety net: run the pass but treat reference-counted handles as
    /// aliasable shared references; the direct read-only write gate is off.
    Relaxed,
    /// Conservative single-owner model: move/escape/write/arena rules all fire.
    Strict,
}

impl OwnershipMode {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Relaxed => "relaxed",
            Self::Strict => "strict",
        }
    }
}

pub enum View {
    Check(OwnershipMode),
    Layout(Option<String>),
    Symbols,
    StableSymbols(Option<PathBuf>),
    Ir,
}

fn output(value: Value, compact: bool) {
    if compact {
        println!("{value}");
    } else {
        println!("{value:#}");
    }
}

pub fn capabilities(compact: bool) {
    output(
        json!({
            "format":"wang-capabilities/1", "version":env!("CARGO_PKG_VERSION"),
            "reference":"vm", "native":"cranelift", "native_fallback":false,
            "scope":"compiler-contracts-not-host-probes",
            "contracts":wang_core::foundation::CONTRACTS,
        }),
        compact,
    );
}

fn layouts(p: &CheckedProject, selector: Option<&str>) -> Result<Value, String> {
    let mut rows = vec![];
    let mut defs: Vec<_> = p
        .structs
        .values()
        .filter(|d| selector.map_or(d.is_value, |s| d.key == s || d.name == s))
        .collect();
    defs.sort_by_key(|d| &d.key);
    // Describe the actual aligned payload types, not a CLI-side estimate
    // of a VM Value slot or a promise about an external calling convention.
    use wang_core::value::{Float32x4, Int32x4};
    let vectors = [
        ("int32x4", Type::Int32x4, Type::Int(wang_core::types::IntTy::I32),
            std::mem::size_of::<Int32x4>(), std::mem::align_of::<Int32x4>()),
        ("float32x4", Type::Float32x4, Type::Float(wang_core::types::FloatTy::F32),
            std::mem::size_of::<Float32x4>(), std::mem::align_of::<Float32x4>()),
    ];
    for (name, vector, element, size, align) in vectors {
        if selector.is_some_and(|s| s != name) {
            continue;
        }
        let layout = ValueLayout { size: size as u32, align: align as u32, fields: vec![] };
        rows.push(json!({
            "name": name, "type_id": vector.key(), "size": layout.size,
            "align": layout.align, "layout_hash": layout.fingerprint(),
            "fields": [], "lanes": 4, "element": element.key(),
            "lane_byte_offsets": [0, size / 4, size / 2, 3 * size / 4],
        }));
    }
    if let Some(s) = selector {
        if defs.len() + rows.len() > 1 {
            return Err(format!(
                "ambiguous type {s}; qualify with a key from wang symbols"
            ));
        }
        if defs.is_empty() && rows.is_empty() {
            return Err(format!("unknown or opaque type {s}"));
        }
    }
    for d in defs {
        let layout = p.value_layout(&d.key).ok_or_else(|| {
            format!("{} is a class; object layout is opaque", d.name)
        })?;
        rows.push(json!({"name":d.name,"qualified_name":d.key,"type_id":Type::Struct(d.key.clone()).key(),
            "size":layout.size,"align":layout.align,"layout_hash":layout.fingerprint(),"fields":layout.fields}));
    }
    Ok(json!({"scope":"logical-value-data","types":rows}))
}

fn symbols(p: &CheckedProject) -> Value {
    let mut rows = Vec::new();
    let mut add = |kind: &str, key: &str, name: &str, ty: Option<String>, span: wang_core::Span| {
        rows.push(json!({"kind":kind, "symbol_id":format!("{kind}:{key}"),
            "qualified_name":key, "name":name, "type_id":ty, "start":span.start, "end":span.end}));
    };
    for d in p.structs.values().filter(|d| d.generic_instance.is_none()) {
        add(
            if d.is_value { "struct" } else { "class" },
            &d.key,
            &d.name,
            Some(Type::Struct(d.key.clone()).key()),
            d.span,
        );
    }
    for d in p.interfaces.values() {
        add(
            "interface",
            &d.key,
            &d.name,
            Some(Type::Struct(d.key.clone()).key()),
            d.span,
        );
    }
    for e in p.enums.values() {
        add(
            "enum",
            &e.key,
            &e.name,
            Some(e.declared_type().key()),
            e.span,
        );
    }
    for f in p.functions.values().filter(|f| f.generic_instance.is_none()) {
        let ty = Type::Fn(
            f.params.iter().map(|(_, t)| t.clone()).collect(),
            Box::new(f.ret.clone()),
        );
        add("fn", &f.key, &f.name, Some(ty.key()), f.span);
    }
    for g in p.globals.values() {
        add("global", &g.key, &g.name, Some(g.ty.key()), g.span);
    }
    for row in &mut rows {
        if row["kind"] == "fn" {
            if let Some(f) = row["qualified_name"].as_str().and_then(|key| p.functions.get(key)) {
                if !f.take_params.is_empty() {
                    row["take_parameter_indices"] = json!(f.take_params.as_ref());
                }
                if !f.mutable_params.is_empty() {
                    row["mutable_parameter_indices"] = json!(f.mutable_params.as_ref());
                }
            }
        }
    }
    rows.sort_by(|a, b| a["symbol_id"].as_str().cmp(&b["symbol_id"].as_str()));
    let modules: Vec<_> = p
        .modules
        .iter()
        .map(|m| {
            json!({
                "id":format!("m{}",m.id), "file":m.source.display_path()
            })
        })
        .collect();
    json!({"scope":"checked-project","modules":modules,"symbols":rows})
}

fn check_result(p: &CheckedProject, ownership: OwnershipMode) -> Result<Value, Vec<Diagnostic>> {
    let diags = match ownership {
        OwnershipMode::Off => Vec::new(),
        OwnershipMode::Relaxed => wang_core::ownership::check_relaxed(p),
        OwnershipMode::Strict => wang_core::ownership::check(p),
    };
    if !diags.is_empty() {
        return Err(diags);
    }
    Ok(json!({"modules":p.modules.len(),"functions":p.functions.len(),"ownership":ownership.label()}))
}

fn inspect(input: &Input, view: View) -> Result<Value, Vec<Diagnostic>> {
    let plain = |e: String| vec![Diagnostic::error_plain(e)];
    if let View::StableSymbols(reference) = &view {
        let archive = input.path.extension().and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wanglib"));
        let error = |message| vec![Diagnostic::error_code(None, wang_core::Span::default(),
            "E_STABLE_SYMBOL_ARCHIVE", message)];
        if let Some(reference) = reference {
            if !archive || input.profile.is_some() {
                return Err(error("--verify-source requires a .wanglib and the default source profile".to_string()));
            }
            let source = Project::discover(reference).map_err(error)?;
            let verified = wang_core::wanglib::provenance::verify(&input.path, &source)?;
            let mut data = json!(verified);
            data["scope"] = json!("archive-matched-to-checked-local-source");
            return Ok(data);
        }
        if archive {
            return Err(error("archive identity needs checked package lock provenance; pass --verify-source with its local source project".to_string()));
        }
    }
    let project = Project::discover(&input.path).map_err(plain)?;
    validate_profile(&project, input.profile.as_deref()).map_err(plain)?;
    if matches!(&view, View::StableSymbols(_)) {
        let rows = wang_core::stable_symbols::query(&project, input.profile.as_deref())?;
        return Ok(json!({"scope":"checked-source-with-provenance","symbols":rows}));
    }
    let build = build_project(&project, input.profile.as_deref())?;
    let p = &build.program;
    Ok(match view {
        View::Check(ownership) => check_result(p, ownership)?,
        View::Layout(selector) => layouts(p, selector.as_deref()).map_err(plain)?,
        View::Symbols => symbols(p),
        View::StableSymbols(_) => unreachable!("stable queries use strict source resolution"),
        View::Ir => {
            let graphs: std::collections::BTreeMap<_, _> = p
                .functions
                .values()
                .filter(|f| f.generic_instance.is_none())
                .filter_map(|f| {
                    f.body
                        .as_ref()
                        .map(|body| (&f.key, wang_core::flow::lower(p, body)))
                })
                .collect();
            json!({"stage":"checked-statement-cfg","executable":false,"functions":graphs})
        }
    })
}

/// Read-only layout document for one project, without running an entry point.
/// Shared by `wang layout` and the layout diff agent tool.
pub(crate) fn layout_document(
    input: &Input,
    selector: Option<&str>,
) -> Result<Value, Vec<Diagnostic>> {
    inspect(input, View::Layout(selector.map(str::to_string)))
}

/// Read-only checked-symbol document for one project, without running an entry
/// point. Shared by `wang symbols` and the schema diff agent tool.
pub(crate) fn symbols_document(input: &Input) -> Result<Value, Vec<Diagnostic>> {
    inspect(input, View::Symbols)
}

pub fn query(input: Input, view: View) {
    let format = match view {
        View::Check(_) => CHECK_FORMAT,
        View::Layout(_) => "wang-layout/1",
        View::Symbols => "wang-symbols/1",
        View::StableSymbols(_) => "wang-stable-symbols/1",
        View::Ir => "wang-ir/1",
    };
    let result = inspect(&input, view);
    let failed = result.is_err();
    output(document(format, result), input.json);
    if failed {
        std::process::exit(1);
    }
}

pub(super) fn query_member_check(result: Result<wang_core::driver::Build, Vec<Diagnostic>>, ownership: OwnershipMode) {
    let result = result.and_then(|build| check_result(&build.program, ownership));
    let failed = result.is_err();
    output(document(CHECK_FORMAT, result), true);
    if failed { std::process::exit(1); }
}

fn document(format: &str, result: Result<Value, Vec<Diagnostic>>) -> Value {
    match result {
        Ok(mut value) => {
            value["format"] = json!(format);
            value["ok"] = json!(true);
            value["diagnostics"] = json!([]);
            value
        }
        Err(errors) => json!({
            "format":format,"ok":false,"diagnostics":query_diagnostics(&errors)
        }),
    }
}

/// Single-document query diagnostics use positions that can address the
/// original UTF-8 source, independent of presentation columns.
pub(crate) fn query_diagnostics(errors: &[Diagnostic]) -> Vec<Value> {
    let mut rows: Vec<_> = errors
        .iter()
        .map(|d| {
            let path = d.file.as_ref().map(|file| file.display_path());
            let span = path.as_ref().and(d.span).map(|span| (span.start, span.end));
            (path, span, d, d.json_line())
        })
        .collect();
    let warning = |d: &Diagnostic| matches!(d.severity, wang_core::source::Severity::Warning);
    rows.sort_by(|(path_a, span_a, a, json_a), (path_b, span_b, b, json_b)| {
        path_a
            .cmp(path_b)
            .then_with(|| span_a.cmp(span_b))
            .then_with(|| warning(a).cmp(&warning(b)))
            .then_with(|| a.code.cmp(&b.code))
            .then_with(|| a.message.cmp(&b.message))
            .then_with(|| a.notes.cmp(&b.notes))
            .then_with(|| json_a.cmp(json_b))
    });
    rows.into_iter()
        .map(|(_, span, _, json)| {
            let mut value: Value =
                serde_json::from_str(&json).expect("diagnostics must encode valid JSON");
            value["span"] = span.map_or(Value::Null, |(start, end)| {
                json!({ "start": start, "end": end })
            });
            value
        })
        .collect()
}

#[cfg(test)]
mod diagnostic_tests {
    use super::*;
    use wang_core::{source::SourceFile, Span};

    #[test]
    fn equal_locations_use_stable_severity_code_message_and_note_ties() {
        let file = SourceFile::new("same.wang", "é🌱");
        let span = Span::new(2, 6);
        let tagged = |code, message| Diagnostic::error_code(Some(file.clone()), span, code, message);
        let mut file_only = Diagnostic::error(Some(file.clone()), span, "file only");
        file_only.span = None;
        let input = vec![
            tagged("E_B", "a"),
            tagged("E_A", "b"),
            Diagnostic::warning(Some(file.clone()), span, "first warning"),
            tagged("E_A", "a").with_note("z note"),
            tagged("E_A", "a").with_note("a note"),
            file_only,
            Diagnostic::error(None, span, "span without source"),
        ];
        let expected = query_diagnostics(&input);
        let reversed: Vec<_> = input.into_iter().rev().collect();
        assert_eq!(expected, query_diagnostics(&reversed));
        assert_eq!(expected[0]["file"], Value::Null);
        assert_eq!(expected[0]["span"], Value::Null);
        assert_eq!(expected[1]["file"], "same.wang");
        assert_eq!(expected[1]["span"], Value::Null);
        assert_eq!(expected[2]["notes"][0], "a note");
        assert_eq!(expected[3]["notes"][0], "z note");
        assert_eq!(expected[4]["message"], "b");
        assert_eq!(expected[5]["code"], "E_B");
        assert_eq!(expected[6]["severity"], "warning");
        assert_eq!(expected[2]["span"], json!({"start": 2, "end": 6}));
    }

    #[test]
    fn identical_sort_fields_with_distinct_display_positions_are_totally_ordered() {
        let plain = SourceFile::new("same.wang", "foobar");
        let multiline = SourceFile::new("same.wang", "foo\nxx");
        let span = Span::new(4, 5);
        let a = Diagnostic::error(Some(plain), span, "same message");
        let b = Diagnostic::error(Some(multiline), span, "same message");
        let first = query_diagnostics(&[a.clone(), b.clone()]);
        assert_eq!(first, query_diagnostics(&[b, a]));
        assert_ne!(first[0]["line"], first[1]["line"]);
    }
}

#[cfg(test)]
mod enum_symbol_tests {
    use super::*;
    use wang_core::driver::build_sources;

    fn row<'a>(doc: &'a Value, key: &str) -> &'a Value {
        doc["symbols"].as_array().unwrap().iter()
            .find(|row| row["qualified_name"] == key)
            .unwrap_or_else(|| panic!("no symbol for {key}: {doc}"))
    }

    #[test]
    fn declaration_type_matches_payload_parameter_and_return() {
        let source = "enum Motion { Idle(), Move(int32) } \
            fn pass(s: Motion) -> Motion { return s; } fn main() {}";
        let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
        let doc = symbols(&project);
        let motion = row(&doc, "m0::Motion");
        assert_eq!(motion["kind"], "enum");
        assert_eq!(motion["symbol_id"], "enum:m0::Motion");
        assert_eq!(motion["type_id"], "payload-enum:10:m0::Motion");
        let id = motion["type_id"].as_str().unwrap();
        assert_eq!(row(&doc, "m0::pass")["type_id"], format!("fn({id})->{id}"));
    }

    #[test]
    fn equal_names_keep_their_own_module_and_enum_kind() {
        let project = build_sources("main.wang", &[
            ("main.wang".into(), r#"import "left.wang" as a; import "right.wang" as b;
                enum Motion { Idle = 0, Move = 1 }
                fn main() {}"#.into()),
            ("left.wang".into(), "pub enum Motion { Idle(), Move(bool) }".into()),
            ("right.wang".into(), "pub enum Motion { Idle(), Move(uint32) }".into()),
        ]).unwrap();
        let doc = symbols(&project);
        assert_eq!(row(&doc, "m0::Motion")["type_id"], "enum:10:m0::Motion");
        for alias in ["a", "b"] {
            let owner = project.modules[project.entry].aliases[alias];
            let key = format!("m{owner}::Motion");
            let declaration = row(&doc, &key);
            assert_eq!(declaration["symbol_id"], format!("enum:{key}"));
            assert_eq!(declaration["type_id"], format!("payload-enum:{}:{key}", key.len()));
        }
    }

    #[test]
    fn malformed_payload_declaration_remains_a_query_error() {
        let errors = build_sources("main.wang", &[("main.wang".into(),
            "enum Motion { Idle(), Move(int64) } fn main() {}".into())]).unwrap_err();
        let diagnostics = query_diagnostics(&errors);
        assert!(diagnostics.iter().any(|row| row["code"] == "E_PAYLOAD_ENUM_DECL"
            && row["file"] == "main.wang" && row["span"].is_object()), "{diagnostics:?}");
    }
}
