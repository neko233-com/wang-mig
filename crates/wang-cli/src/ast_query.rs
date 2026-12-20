//! Read-only parsed-AST machine query.
//!
//! `wang ast` parses one explicit source file and serializes the parser AST.
//! It never runs the checker, the entry point, lifecycle hooks or plugins:
//! no project load, no VM, no native build, no filesystem side effect beyond
//! reading the requested file. The single document is written to stdout; on
//! failure the exit code is non-zero and stdout carries exactly one JSON
//! document describing the diagnostics.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{json, Value};
use wang_core::ast::*;
use wang_core::{Diagnostic, SourceFile, Span};

const FORMAT: &str = "wang-ast/1";

#[derive(Clone, Debug)]
pub struct Options {
    pub path: PathBuf,
    /// Compact machine-readable output. The default is pretty JSON.
    pub json: bool,
}

pub fn run(options: Options) {
    let result = parse_document(&options);
    let failed = result.is_err();
    match result {
        Ok(doc) => print(doc, options.json),
        Err(diagnostics) => print(document(FORMAT, Err(diagnostics)), options.json),
    }
    if failed {
        std::process::exit(1);
    }
}

fn parse_document(options: &Options) -> Result<Value, Vec<Diagnostic>> {
    let meta = read_source(&options.path)?;
    let file = SourceFile::new(meta.display_path.clone(), meta.text);
    let (ast, diagnostics) = wang_core::parser::parse_file(Arc::clone(&file));
    let has_error = diagnostics
        .iter()
        .any(|d| matches!(d.severity, wang_core::source::Severity::Error));
    if has_error {
        return Err(diagnostics);
    }
    let items = serialize_items(&ast);
    Ok(json!({
        "format": FORMAT,
        "ok": true,
        "scope": "single-source-file-ast",
        "source": {
            "path": meta.display_path,
            "bytes": meta.bytes,
            "utf8": true,
        },
        "diagnostics": crate::inspect::query_diagnostics(&diagnostics),
        "items": items,
    }))
}

struct SourceMeta {
    text: String,
    bytes: usize,
    display_path: String,
}

fn read_source(path: &PathBuf) -> Result<SourceMeta, Vec<Diagnostic>> {
    let plain = |e: String| vec![Diagnostic::error_plain(e)];
    if !path.exists() {
        return Err(vec![Diagnostic::error_code(
            None,
            Span::default(),
            "E_AST_SCOPE",
            format!("ast query requires an existing source file: {}", path.display()),
        )]);
    }
    if path.is_dir() {
        return Err(vec![Diagnostic::error_code(
            None,
            Span::default(),
            "E_AST_SCOPE",
            format!("ast query parses one source file, not a directory: {}", path.display()),
        )]);
    }
    let bytes = std::fs::read(path).map_err(|e| {
        plain(format!("cannot read {}: {e}", path.display()))
    })?;
    let text = String::from_utf8(bytes).map_err(|_| {
        vec![Diagnostic::error_code(
            None,
            Span::default(),
            "E_AST_ENCODING",
            format!("source is not valid UTF-8: {}", path.display()),
        )]
    })?;
    Ok(SourceMeta {
        bytes: text.as_bytes().len(),
        display_path: path.display().to_string(),
        text,
    })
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
            "format": format,
            "ok": false,
            "diagnostics": crate::inspect::query_diagnostics(&errors),
        }),
    }
}

fn print(value: Value, compact: bool) {
    if compact {
        println!("{value}");
    } else {
        println!("{value:#}");
    }
}

fn span_json(span: Span) -> Value {
    json!({ "start": span.start, "end": span.end })
}

/// Top-level items keep their source order; a stable span tie-break keeps the
/// list deterministic if the parser ever emits an item out of byte order.
fn serialize_items(ast: &ModuleAst) -> Vec<Value> {
    let mut items: Vec<(u32, u32, Value)> = ast
        .items
        .iter()
        .map(|item| {
            let value = serialize_item(item);
            let key = value["span"].clone();
            (
                key["start"].as_u64().unwrap_or(0) as u32,
                key["end"].as_u64().unwrap_or(0) as u32,
                value,
            )
        })
        .collect();
    items.sort_by_key(|(start, end, _)| (*start, *end));
    items.into_iter().map(|(_, _, value)| value).collect()
}

fn serialize_item(item: &Item) -> Value {
    match item {
        Item::Fn(f) => serialize_fn(f, "fn"),
        Item::Struct(s) => serialize_struct(s),
        Item::Enum(e) => serialize_enum(e),
        Item::Interface(i) => serialize_interface(i),
        Item::Global(g) => serialize_global(g),
        Item::Import(i) => serialize_import(i),
    }
}

fn serialize_annotation(annotation: &Annotation) -> Value {
    let args: Vec<Value> = annotation
        .args
        .iter()
        .map(|arg| match arg {
            AnnoArg::Pos(value) => json!({ "kind": "positional", "value": anno_value(value) }),
            AnnoArg::Named(name, value) => json!({
                "kind": "named",
                "name": name,
                "value": anno_value(value),
            }),
        })
        .collect();
    json!({
        "kind": "annotation",
        "span": span_json(annotation.span),
        "name": annotation.name,
        "args": args,
    })
}

fn anno_value(value: &AnnoValue) -> Value {
    match value {
        AnnoValue::Int(v) => json!({ "kind": "int", "text": v.to_string() }),
        AnnoValue::Float(v) => json!({ "kind": "float", "text": v.to_string() }),
        AnnoValue::Str(v) => json!({ "kind": "string", "text": v }),
        AnnoValue::Bool(v) => json!({ "kind": "bool", "value": v }),
    }
}

fn serialize_param(param: &Param) -> Value {
    let mode = match param.mode {
        ParamMode::Borrow => "borrow",
        ParamMode::BorrowMut => "borrow-mut",
        ParamMode::Take => "take",
    };
    json!({
        "kind": "param",
        "span": span_json(param.span),
        "name": param.name,
        "mode": mode,
        "type": serialize_type_ref(&param.ty),
    })
}

fn serialize_fn(f: &FnDecl, kind: &str) -> Value {
    let type_bounds: Vec<Value> = f
        .type_bounds
        .iter()
        .map(|(index, ty)| json!({ "index": index, "type": serialize_type_ref(ty) }))
        .collect();
    let mut value = json!({
        "kind": kind,
        "span": span_json(f.span),
        "name": f.name,
        "is_pub": f.is_pub,
        "is_async": f.is_async,
        "extern": f.is_extern(),
        "type_params": f.type_params,
        "type_bounds": type_bounds,
        "annotations": f.annotations.iter().map(serialize_annotation).collect::<Vec<_>>(),
        "params": f.params.iter().map(serialize_param).collect::<Vec<_>>(),
        "ret": f.ret.as_ref().map(serialize_type_ref),
        "body": f.body.as_ref().map(serialize_block),
    });
    if let Some(dll) = &f.dll {
        value["dll"] = json!(dll);
    }
    value
}

fn serialize_field(field: &FieldDecl) -> Value {
    json!({
        "kind": "field",
        "span": span_json(field.span),
        "name": field.name,
        "readonly": field.readonly,
        "annotations": field.annotations.iter().map(serialize_annotation).collect::<Vec<_>>(),
        "type": serialize_type_ref(&field.ty),
    })
}

fn serialize_struct(s: &StructDecl) -> Value {
    let kind = if s.is_value { "struct" } else { "class" };
    json!({
        "kind": kind,
        "span": span_json(s.span),
        "name": s.name,
        "is_pub": s.is_pub,
        "annotations": s.annotations.iter().map(serialize_annotation).collect::<Vec<_>>(),
        "type_params": s.type_params,
        "implements": s.implements,
        "fields": s.fields.iter().map(serialize_field).collect::<Vec<_>>(),
        "methods": s.methods.iter().map(|f| serialize_fn(f, "method")).collect::<Vec<_>>(),
        "associated": s.associated.iter().map(|f| serialize_fn(f, "associated")).collect::<Vec<_>>(),
    })
}

fn serialize_enum(e: &EnumDecl) -> Value {
    let variants: Vec<Value> = e
        .variants
        .iter()
        .map(|v| {
            let signature = match &v.case_signature {
                None => Value::Null,
                Some(EnumCaseSignature::Unit) => json!("unit"),
                Some(EnumCaseSignature::Value(ty)) => serialize_type_ref(ty),
            };
            json!({
                "kind": "variant",
                "span": span_json(v.span),
                "name": v.name,
                "value": v.value,
                "case_signature": signature,
            })
        })
        .collect();
    json!({
        "kind": "enum",
        "span": span_json(e.span),
        "name": e.name,
        "is_pub": e.is_pub,
        "annotations": e.annotations.iter().map(serialize_annotation).collect::<Vec<_>>(),
        "variants": variants,
    })
}

fn serialize_interface(i: &InterfaceDecl) -> Value {
    json!({
        "kind": "interface",
        "span": span_json(i.span),
        "name": i.name,
        "is_pub": i.is_pub,
        "annotations": i.annotations.iter().map(serialize_annotation).collect::<Vec<_>>(),
        "methods": i.methods.iter().map(|f| serialize_fn(f, "method")).collect::<Vec<_>>(),
    })
}

fn serialize_global(g: &GlobalDecl) -> Value {
    json!({
        "kind": "global",
        "span": span_json(g.span),
        "name": g.name,
        "is_pub": g.is_pub,
        "mutable": g.mutable,
        "hot": g.hot,
        "annotations": g.annotations.iter().map(serialize_annotation).collect::<Vec<_>>(),
        "type": g.ty.as_ref().map(serialize_type_ref),
        "init": g.init.as_ref().map(serialize_expr),
    })
}

fn serialize_import(i: &ImportDecl) -> Value {
    let path = match &i.path {
        ImportPath::File(value) => json!({ "kind": "file", "value": value }),
        ImportPath::Package(value) => json!({ "kind": "package", "value": value }),
    };
    json!({
        "kind": "import",
        "span": span_json(i.span),
        "path": path,
        "alias": i.alias,
    })
}

fn serialize_type_ref(ty: &TypeRef) -> Value {
    let mut base = match &ty.kind {
        TypeRefKind::Named { module, name, args } => json!({
            "kind": "named",
            "module": module,
            "name": name,
            "args": args.iter().map(serialize_type_ref).collect::<Vec<_>>(),
        }),
        TypeRefKind::Array(element) => json!({
            "kind": "array",
            "element": serialize_type_ref(element),
        }),
        TypeRefKind::FixedArray { element, length, length_span } => json!({
            "kind": "fixed_array",
            "element": serialize_type_ref(element),
            "length": length,
            "length_span": span_json(*length_span),
        }),
    };
    base["span"] = span_json(ty.span);
    base
}

fn serialize_block(block: &Block) -> Value {
    json!({
        "kind": "block",
        "span": span_json(block.span),
        "stmts": block.stmts.iter().map(serialize_stmt).collect::<Vec<_>>(),
    })
}

fn assign_op(op: AssignOp) -> &'static str {
    match op {
        AssignOp::Set => "set",
        AssignOp::Add => "add",
        AssignOp::Sub => "sub",
        AssignOp::Mul => "mul",
        AssignOp::Div => "div",
        AssignOp::Mod => "mod",
    }
}

fn serialize_stmt(stmt: &Stmt) -> Value {
    match stmt {
        Stmt::Let { name, mutable, ty, init, span } => json!({
            "kind": "let",
            "span": span_json(*span),
            "name": name,
            "mutable": mutable,
            "type": ty.as_ref().map(serialize_type_ref),
            "init": serialize_expr(init),
        }),
        Stmt::Assign { target, op, value, span } => json!({
            "kind": "assign",
            "span": span_json(*span),
            "target": serialize_expr(target),
            "op": assign_op(*op),
            "value": serialize_expr(value),
        }),
        Stmt::Expr(expr) => json!({
            "kind": "expr",
            "span": span_json(expr.span),
            "expr": serialize_expr(expr),
        }),
        Stmt::If { cond, then_block, else_block, span } => json!({
            "kind": "if",
            "span": span_json(*span),
            "cond": serialize_expr(cond),
            "then": serialize_block(then_block),
            "else": else_block.as_ref().map(serialize_block),
        }),
        Stmt::While { cond, body, span } => json!({
            "kind": "while",
            "span": span_json(*span),
            "cond": serialize_expr(cond),
            "body": serialize_block(body),
        }),
        Stmt::For { var, start, end, body, span } => json!({
            "kind": "for",
            "span": span_json(*span),
            "var": var,
            "start": serialize_expr(start),
            "end": serialize_expr(end),
            "body": serialize_block(body),
        }),
        Stmt::Break(span) => json!({ "kind": "break", "span": span_json(*span) }),
        Stmt::Continue(span) => json!({ "kind": "continue", "span": span_json(*span) }),
        Stmt::Return { value, span } => json!({
            "kind": "return",
            "span": span_json(*span),
            "value": value.as_ref().map(serialize_expr),
        }),
        Stmt::Spawn { call, span } => json!({
            "kind": "spawn",
            "span": span_json(*span),
            "call": serialize_expr(call),
        }),
        Stmt::Block(block) => serialize_block(block),
    }
}

fn unary_op(op: UnOp) -> &'static str {
    match op {
        UnOp::Neg => "neg",
        UnOp::Not => "not",
    }
}

fn binary_op(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "add",
        BinOp::Sub => "sub",
        BinOp::Mul => "mul",
        BinOp::Div => "div",
        BinOp::Mod => "mod",
        BinOp::Eq => "eq",
        BinOp::Ne => "ne",
        BinOp::Lt => "lt",
        BinOp::Le => "le",
        BinOp::Gt => "gt",
        BinOp::Ge => "ge",
        BinOp::And => "and",
        BinOp::Or => "or",
    }
}

fn serialize_expr(expr: &Expr) -> Value {
    let mut value = match &expr.kind {
        ExprKind::Int(v) => json!({ "literal": "int", "text": v.to_string() }),
        ExprKind::WideInt(v) => json!({ "literal": "wide-int", "text": v.to_string() }),
        ExprKind::Float(v) => json!({ "literal": "float", "text": v.binary64().to_string() }),
        ExprKind::Bool(v) => json!({ "literal": "bool", "value": v }),
        ExprKind::Str(segs) => {
            let segments: Vec<Value> = segs
                .iter()
                .map(|seg| match seg {
                    StrSeg::Text(text) => json!({ "kind": "text", "text": text }),
                    StrSeg::Expr(e) => json!({ "kind": "expr", "expr": serialize_expr(e) }),
                })
                .collect();
            json!({ "literal": "str", "segments": segments })
        }
        ExprKind::BytesLit(bytes) => json!({
            "literal": "bytes",
            "hex": bytes.iter().map(|b| format!("{b:02x}")).collect::<String>(),
        }),
        ExprKind::Ident(name) => json!({ "literal": "ident", "name": name }),
        ExprKind::Unary { op, expr } => json!({
            "kind": "unary",
            "op": unary_op(*op),
            "expr": serialize_expr(expr),
        }),
        ExprKind::Await(expr) => json!({ "kind": "await", "expr": serialize_expr(expr) }),
        ExprKind::Match { subject, arms } => {
            let arms: Vec<Value> = arms
                .iter()
                .map(|arm| json!({
                    "kind": "match-arm",
                    "span": span_json(arm.span),
                    "pattern": serialize_pattern(&arm.pattern),
                    "guard": arm.guard.as_ref().map(serialize_expr),
                    "result": serialize_expr(&arm.result),
                }))
                .collect();
            json!({
                "kind": "match",
                "subject": serialize_expr(subject),
                "arms": arms,
            })
        }
        ExprKind::Binary { op, left, right } => json!({
            "kind": "binary",
            "op": binary_op(*op),
            "left": serialize_expr(left),
            "right": serialize_expr(right),
        }),
        ExprKind::Range { start, end } => json!({
            "kind": "range",
            "start": serialize_expr(start),
            "end": serialize_expr(end),
        }),
        ExprKind::Call { callee, args } => json!({
            "kind": "call",
            "callee": serialize_expr(callee),
            "args": args.iter().map(serialize_expr).collect::<Vec<_>>(),
        }),
        ExprKind::Field { base, name } => json!({
            "kind": "field",
            "base": serialize_expr(base),
            "name": name,
        }),
        ExprKind::EnumVariant { enum_key, variant, value } => json!({
            "kind": "enum-variant",
            "enum_key": enum_key,
            "variant": variant,
            "value": value,
        }),
        ExprKind::Index { base, index } => json!({
            "kind": "index",
            "base": serialize_expr(base),
            "index": serialize_expr(index),
        }),
        ExprKind::Array(items) => json!({
            "kind": "array",
            "items": items.iter().map(serialize_expr).collect::<Vec<_>>(),
        }),
        ExprKind::StructLit { module, name, type_args, fields } => {
            let fields: Vec<Value> = fields
                .iter()
                .map(|(field, expr)| json!({ "name": field, "expr": serialize_expr(expr) }))
                .collect();
            json!({
                "kind": "struct-lit",
                "module": module,
                "name": name,
                "type_args": type_args.iter().map(serialize_type_ref).collect::<Vec<_>>(),
                "fields": fields,
            })
        }
        ExprKind::Cast { expr, ty } => json!({
            "kind": "cast",
            "expr": serialize_expr(expr),
            "type": serialize_type_ref(ty),
        }),
    };
    value["id"] = json!(expr.id);
    value["span"] = span_json(expr.span);
    value
}

fn serialize_pattern(pattern: &MatchPattern) -> Value {
    match pattern {
        MatchPattern::Any => json!({ "kind": "any" }),
        MatchPattern::InlineSum { variant, binding } => json!({
            "kind": "inline-sum",
            "variant": format!("{variant:?}").to_lowercase(),
            "binding": binding.as_ref().map(|(name, span)| json!({
                "name": name,
                "span": span_json(*span),
            })),
        }),
        MatchPattern::Constant(expr) => json!({ "kind": "constant", "expr": serialize_expr(expr) }),
        MatchPattern::Sequence { items, rest } => json!({
            "kind": "sequence",
            "items": items.iter().map(serialize_pattern).collect::<Vec<_>>(),
            "rest": rest,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> Value {
        let file = SourceFile::new("main.wang", source);
        let (ast, diagnostics) = wang_core::parser::parse_file(Arc::clone(&file));
        assert!(
            diagnostics.iter().all(|d| matches!(d.severity, wang_core::source::Severity::Warning)),
            "unexpected parse diagnostics: {diagnostics:?}"
        );
        let items = serialize_items(&ast);
        json!({ "items": items })
    }

    #[test]
    fn fn_declaration_keeps_params_ret_body_and_span_json() {
        let doc = parse("fn Add(a: int32, take b: int32) -> int32 { return a + b; }");
        let item = &doc["items"][0];
        assert_eq!(item["kind"], "fn");
        assert_eq!(item["name"], "Add");
        assert_eq!(item["ret"]["kind"], "named");
        assert_eq!(item["ret"]["name"], "int32");
        assert_eq!(item["params"][0]["mode"], "borrow");
        assert_eq!(item["params"][1]["mode"], "take");
        let Some(stmt) = item["body"]["stmts"].as_array() else { panic!("no body") };
        assert_eq!(stmt[0]["kind"], "return");
        assert_eq!(stmt[0]["value"]["kind"], "binary");
        assert_eq!(stmt[0]["value"]["op"], "add");
    }

    #[test]
    fn struct_enum_import_and_global_serialize() {
        let source = concat!(
            "import \"util.wang\" as u;\n",
            "struct Point { x: int32; y: int32; }\n",
            "enum Motion { Idle = 0, Move(int32) }\n",
            "var counter: int32 = 0;\n",
        );
        let doc = parse(source);
        let items = doc["items"].as_array().unwrap();
        let by_kind: Vec<&str> = items.iter().map(|i| i["kind"].as_str().unwrap()).collect();
        assert_eq!(by_kind, ["import", "struct", "enum", "global"]);
        assert_eq!(items[0]["path"]["kind"], "file");
        assert_eq!(items[0]["alias"], "u");
        assert_eq!(items[1]["fields"].as_array().unwrap().len(), 2);
        assert_eq!(items[2]["variants"][0]["value"], 0);
        assert_eq!(items[2]["variants"][1]["case_signature"]["name"], "int32");
        assert_eq!(items[3]["init"]["literal"], "int");
    }

    #[test]
    fn diagnostics_sort_and_document_shape_stable() {
        let source = "fn main() { return }";
        let file = SourceFile::new("main.wang", source);
        let (_, diagnostics) = wang_core::parser::parse_file(Arc::clone(&file));
        let sorted = crate::inspect::query_diagnostics(&diagnostics);
        let reversed = crate::inspect::query_diagnostics(&diagnostics.iter().rev().cloned().collect::<Vec<_>>());
        assert_eq!(sorted, reversed);
        assert!(!diagnostics.is_empty());
    }
}
