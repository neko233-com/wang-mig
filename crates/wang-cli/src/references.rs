//! Read-only symbol reference query.
//!
//! Two lanes:
//!
//! * Single-file mode (default, `wang references <file> --symbol <name>`):
//!   parses one `.wang` document and reports in-file declaration(s) and every
//!   spelling match. The checker, project loader, entry point, lifecycle
//!   hooks and plugins are never executed: no project load, no VM, no native
//!   build, no filesystem side effect beyond reading the requested file.
//!
//! * Project mode (`wang references <path> --project --symbol <name>`): builds
//!   the ordinary checked project graph through the driver, then lists checked
//!   declarations and references across the imported file graph. Qualified
//!   `alias.Name` calls, constructors and types bind through the checked
//!   import alias map; unqualified spellings are name-based and marked
//!   unresolved when they cannot be proven in the declaring module. The
//!   entry point, hooks and plugins are still not executed.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{json, Value};
use wang_core::ast::*;
use wang_core::lexer::TokenKind;
use wang_core::parser;
use wang_core::source::Severity;
use wang_core::{Diagnostic, SourceFile, Span};

const FORMAT: &str = "wang-references/1";

#[derive(Clone, Debug)]
pub struct Options {
    pub path: PathBuf,
    /// Exact spelling of the symbol to look up.
    pub symbol: String,
    /// Compact machine-readable output. The default is pretty JSON.
    pub json: bool,
    /// Checked-project cross-file lane instead of the single-file AST lane.
    pub project: bool,
    /// Optional module profile passed through to the checked project build.
    pub profile: Option<String>,
}

struct SourceMeta {
    text: String,
    bytes: usize,
    display_path: String,
}

#[derive(Clone, Debug)]
struct Site {
    role: String,
    name: String,
    span: Span,
}

pub fn run(options: Options) {
    let outcome = if options.project {
        project_query(&options)
    } else {
        single_query(&options)
    };
    let exit = match outcome {
        Ok((doc, code)) => {
            print(doc, options.json);
            code
        }
        Err(diagnostics) => {
            print(document(FORMAT, Err(diagnostics)), options.json);
            1
        }
    };
    std::process::exit(exit);
}

// ---------------------------------------------------------------------------
// Single-file AST lane (unchanged contract: spelling-only, one source file).
// ---------------------------------------------------------------------------

fn single_query(options: &Options) -> Result<(Value, i32), Vec<Diagnostic>> {
    let meta = read_source(&options.path)?;
    let file = SourceFile::new(meta.display_path.clone(), meta.text);
    let (ast, diagnostics) = parser::parse_file(Arc::clone(&file));
    let has_error = diagnostics.iter().any(|d| matches!(d.severity, Severity::Error));
    if has_error {
        return Err(diagnostics);
    }

    let mut declarations: Vec<Site> = Vec::new();
    let mut references: Vec<Site> = Vec::new();
    collect(&ast, &file, &options.symbol, &mut declarations, &mut references);

    // Drop the declaration token from the reference list: a declaration is not
    // a use of itself.
    let decl_spans: Vec<(u32, u32)> = declarations
        .iter()
        .map(|site| (site.span.start, site.span.end))
        .collect();
    references.retain(|site| !decl_spans.contains(&(site.span.start, site.span.end)));

    declarations.sort_by_key(|site| (site.span.start, site.span.end));
    references.sort_by_key(|site| (site.span.start, site.span.end, site.role.clone()));
    references.dedup_by(|a, b| a.span == b.span && a.role == b.role && a.name == b.name);

    let ambiguous = declarations.len() > 1;
    let status = if declarations.is_empty() && references.is_empty() {
        "unknown-symbol"
    } else if declarations.is_empty() {
        "no-local-declaration"
    } else {
        "ok"
    };

    let doc = json!({
        "format": FORMAT,
        "ok": status != "unknown-symbol",
        "status": status,
        "scope": "single-source-file-ast",
        "resolution": "spelling-only; no checker, no cross-file, alias, generic or shadowing resolution",
        "execution": "none; entry point, lifecycle hooks and plugins are not run",
        "symbol": options.symbol,
        "source": {
            "path": meta.display_path,
            "bytes": meta.bytes,
            "utf8": true,
        },
        "ambiguous": ambiguous,
        "declarations": declarations.iter().map(serialize_site).collect::<Vec<_>>(),
        "references": references.iter().map(serialize_site).collect::<Vec<_>>(),
        "diagnostics": [],
    });

    let code = if status == "unknown-symbol" { 2 } else { 0 };
    Ok((doc, code))
}

fn read_source(path: &PathBuf) -> Result<SourceMeta, Vec<Diagnostic>> {
    let plain = |e: String| vec![Diagnostic::error_plain(e)];
    if !path.exists() {
        return Err(vec![Diagnostic::error_code(
            None,
            Span::default(),
            "E_REF_SCOPE",
            format!("references query requires an existing source file: {}", path.display()),
        )]);
    }
    if path.is_dir() {
        return Err(vec![Diagnostic::error_code(
            None,
            Span::default(),
            "E_REF_SCOPE",
            format!("references query parses one source file, not a directory: {}", path.display()),
        )]);
    }
    let bytes = std::fs::read(path).map_err(|e| {
        plain(format!("cannot read {}: {e}", path.display()))
    })?;
    let text = String::from_utf8(bytes).map_err(|_| {
        vec![Diagnostic::error_code(
            None,
            Span::default(),
            "E_REF_ENCODING",
            format!("source is not valid UTF-8: {}", path.display()),
        )]
    })?;
    Ok(SourceMeta {
        bytes: text.as_bytes().len(),
        display_path: path.display().to_string(),
        text,
    })
}

fn serialize_site(site: &Site) -> Value {
    json!({
        "role": site.role,
        "name": site.name,
        "span": { "start": site.span.start, "end": site.span.end },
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

/// Locate the identifier token for a declaration header. The stored
/// declaration span covers modifiers and keywords; the name token is recovered
/// by lexing the bounded header range.
fn decl_name_span(
    source: &Arc<SourceFile>,
    span: Span,
    body_start: Option<u32>,
    name: &str,
) -> Span {
    let end = body_start.unwrap_or(span.end) as usize;
    let start = span.start as usize;
    let Ok((tokens, _)) = lex(source, start, end) else { return span };
    let modifiers = |kind: &TokenKind| {
        matches!(
            kind,
            TokenKind::Pub | TokenKind::Async | TokenKind::Extern | TokenKind::Readonly
                | TokenKind::Hot | TokenKind::Fn | TokenKind::Struct | TokenKind::Class
                | TokenKind::Enum | TokenKind::Interface | TokenKind::Var
        )
    };
    tokens
        .iter()
        .skip_while(|token| modifiers(&token.kind))
        .find(|token| matches!(&token.kind, TokenKind::Ident(value) if value == name))
        .map(|token| token.span)
        .unwrap_or(span)
}

/// Locate the identifier token inside an expression span. For a plain ident
/// the expression span already is the token; for a field/constructor suffix the
/// matching identifier is the last one in the bounded range.
fn ref_name_span(source: &Arc<SourceFile>, span: Span, name: &str) -> Span {
    let start = span.start as usize;
    let end = span.end as usize;
    let Ok((tokens, _)) = lex(source, start, end) else { return span };
    tokens
        .iter()
        .rev()
        .find(|token| matches!(&token.kind, TokenKind::Ident(value) if value == name))
        .map(|token| token.span)
        .unwrap_or(span)
}

fn lex(
    source: &Arc<SourceFile>,
    start: usize,
    end: usize,
) -> Result<(Vec<wang_core::lexer::Token>, Vec<Diagnostic>), ()> {
    if end < start {
        return Err(());
    }
    Ok(wang_core::lexer::lex_range(source.clone(), start, end))
}

fn collect(
    ast: &ModuleAst,
    source: &Arc<SourceFile>,
    symbol: &str,
    declarations: &mut Vec<Site>,
    references: &mut Vec<Site>,
) {
    for item in &ast.items {
        match item {
            Item::Fn(f) => {
                if f.name == symbol {
                    declarations.push(Site {
                        role: "fn".into(),
                        name: f.name.clone(),
                        span: decl_name_span(source, f.span, f.body.as_ref().map(|b| b.span.start), &f.name),
                    });
                }
                walk_params(&f.params, source, symbol, declarations, references);
                if let Some(body) = &f.body {
                    walk_block(body, source, symbol, declarations, references);
                }
            }
            Item::Struct(s) => {
                if s.name == symbol {
                    declarations.push(Site {
                        role: if s.is_value { "struct".into() } else { "class".into() },
                        name: s.name.clone(),
                        span: decl_name_span(source, s.span, None, &s.name),
                    });
                }
                for field in &s.fields {
                    if field.name == symbol {
                        declarations.push(Site {
                            role: "field".into(),
                            name: field.name.clone(),
                            span: decl_name_span(source, field.span, None, &field.name),
                        });
                    }
                    walk_type(&field.ty, source, symbol, references);
                }
                for method in s.methods.iter().chain(s.associated.iter()) {
                    if method.name == symbol {
                        declarations.push(Site {
                            role: "method".into(),
                            name: method.name.clone(),
                            span: decl_name_span(source, method.span, method.body.as_ref().map(|b| b.span.start), &method.name),
                        });
                    }
                    walk_params(&method.params, source, symbol, declarations, references);
                    if let Some(body) = &method.body {
                        walk_block(body, source, symbol, declarations, references);
                    }
                }
            }
            Item::Enum(e) => {
                if e.name == symbol {
                    declarations.push(Site {
                        role: "enum".into(),
                        name: e.name.clone(),
                        span: decl_name_span(source, e.span, None, &e.name),
                    });
                }
                for variant in &e.variants {
                    if variant.name == symbol {
                        declarations.push(Site {
                            role: "variant".into(),
                            name: variant.name.clone(),
                            span: decl_name_span(source, variant.span, None, &variant.name),
                        });
                    }
                }
            }
            Item::Interface(i) => {
                if i.name == symbol {
                    declarations.push(Site {
                        role: "interface".into(),
                        name: i.name.clone(),
                        span: decl_name_span(source, i.span, None, &i.name),
                    });
                }
                for method in &i.methods {
                    if method.name == symbol {
                        declarations.push(Site {
                            role: "method".into(),
                            name: method.name.clone(),
                            span: decl_name_span(source, method.span, method.body.as_ref().map(|b| b.span.start), &method.name),
                        });
                    }
                    walk_params(&method.params, source, symbol, declarations, references);
                    if let Some(body) = &method.body {
                        walk_block(body, source, symbol, declarations, references);
                    }
                }
            }
            Item::Global(g) => {
                if g.name == symbol {
                    declarations.push(Site {
                        role: "global".into(),
                        name: g.name.clone(),
                        span: decl_name_span(source, g.span, None, &g.name),
                    });
                }
                if let Some(ty) = &g.ty {
                    walk_type(ty, source, symbol, references);
                }
                if let Some(init) = &g.init {
                    walk_expr(init, source, symbol, declarations, references);
                }
            }
            Item::Import(_) => {}
        }
    }
}

fn walk_params(
    params: &[Param],
    source: &Arc<SourceFile>,
    symbol: &str,
    declarations: &mut Vec<Site>,
    references: &mut Vec<Site>,
) {
    for param in params {
        if param.name == symbol {
            declarations.push(Site {
                role: "param".into(),
                name: param.name.clone(),
                span: decl_name_span(source, param.span, None, &param.name),
            });
        }
        walk_type(&param.ty, source, symbol, references);
    }
}

fn walk_block(
    block: &Block,
    source: &Arc<SourceFile>,
    symbol: &str,
    declarations: &mut Vec<Site>,
    references: &mut Vec<Site>,
) {
    for stmt in &block.stmts {
        walk_stmt(stmt, source, symbol, declarations, references);
    }
}

fn walk_stmt(
    stmt: &Stmt,
    source: &Arc<SourceFile>,
    symbol: &str,
    declarations: &mut Vec<Site>,
    references: &mut Vec<Site>,
) {
    match stmt {
        Stmt::Let { name, ty, init, .. } => {
            if name == symbol {
                declarations.push(Site {
                    role: "local".into(),
                    name: name.clone(),
                    span: decl_name_span(source, stmt_span(stmt), None, name),
                });
            }
            if let Some(ty) = ty {
                walk_type(ty, source, symbol, references);
            }
            walk_expr(init, source, symbol, declarations, references);
        }
        Stmt::Assign { target, value, .. } => {
            walk_expr(target, source, symbol, declarations, references);
            walk_expr(value, source, symbol, declarations, references);
        }
        Stmt::Expr(expr) => walk_expr(expr, source, symbol, declarations, references),
        Stmt::If { cond, then_block, else_block, .. } => {
            walk_expr(cond, source, symbol, declarations, references);
            walk_block(then_block, source, symbol, declarations, references);
            if let Some(other) = else_block {
                walk_block(other, source, symbol, declarations, references);
            }
        }
        Stmt::While { cond, body, .. } => {
            walk_expr(cond, source, symbol, declarations, references);
            walk_block(body, source, symbol, declarations, references);
        }
        Stmt::For { var, start, end, body, .. } => {
            if var == symbol {
                declarations.push(Site {
                    role: "loop-var".into(),
                    name: var.clone(),
                    span: decl_name_span(source, stmt_span(stmt), None, var),
                });
            }
            walk_expr(start, source, symbol, declarations, references);
            walk_expr(end, source, symbol, declarations, references);
            walk_block(body, source, symbol, declarations, references);
        }
        Stmt::Return { value, .. } => {
            if let Some(value) = value {
                walk_expr(value, source, symbol, declarations, references);
            }
        }
        Stmt::Spawn { call, .. } => walk_expr(call, source, symbol, declarations, references),
        Stmt::Block(block) => walk_block(block, source, symbol, declarations, references),
        Stmt::Break(_) | Stmt::Continue(_) => {}
    }
}

fn stmt_span(stmt: &Stmt) -> Span {
    match stmt {
        Stmt::Let { span, .. }
        | Stmt::Assign { span, .. }
        | Stmt::If { span, .. }
        | Stmt::While { span, .. }
        | Stmt::For { span, .. }
        | Stmt::Return { span, .. }
        | Stmt::Spawn { span, .. } => *span,
        Stmt::Expr(expr) => expr.span,
        Stmt::Block(block) => block.span,
        Stmt::Break(span) | Stmt::Continue(span) => *span,
    }
}

fn walk_expr(
    expr: &Expr,
    source: &Arc<SourceFile>,
    symbol: &str,
    declarations: &mut Vec<Site>,
    references: &mut Vec<Site>,
) {
    match &expr.kind {
        ExprKind::Ident(name) => {
            if name == symbol {
                references.push(Site {
                    role: "ident".into(),
                    name: name.clone(),
                    span: expr.span,
                });
            }
        }
        ExprKind::Field { base, name } => {
            if name == symbol {
                references.push(Site {
                    role: "field".into(),
                    name: name.clone(),
                    span: ref_name_span(source, expr.span, name),
                });
            }
            walk_expr(base, source, symbol, declarations, references);
        }
        ExprKind::Call { callee, args } => {
            walk_expr(callee, source, symbol, declarations, references);
            for arg in args {
                walk_expr(arg, source, symbol, declarations, references);
            }
        }
        ExprKind::StructLit { name, fields, .. } => {
            if name == symbol {
                references.push(Site {
                    role: "constructor".into(),
                    name: name.clone(),
                    span: ref_name_span(source, expr.span, name),
                });
            }
            for (_, value) in fields {
                walk_expr(value, source, symbol, declarations, references);
            }
        }
        ExprKind::EnumVariant { variant, .. } => {
            if variant == symbol {
                references.push(Site {
                    role: "variant".into(),
                    name: variant.clone(),
                    span: expr.span,
                });
            }
        }
        ExprKind::Unary { expr, .. } => walk_expr(expr, source, symbol, declarations, references),
        ExprKind::Await(expr) => walk_expr(expr, source, symbol, declarations, references),
        ExprKind::Match { subject, arms } => {
            walk_expr(subject, source, symbol, declarations, references);
            for arm in arms {
                if let Some(binding) = pattern_binding(&arm.pattern) {
                    if binding.0 == symbol {
                        declarations.push(Site {
                            role: "binding".into(),
                            name: binding.0.clone(),
                            span: binding.1,
                        });
                    }
                }
                if let Some(guard) = &arm.guard {
                    walk_expr(guard, source, symbol, declarations, references);
                }
                walk_expr(&arm.result, source, symbol, declarations, references);
            }
        }
        ExprKind::Binary { left, right, .. } => {
            walk_expr(left, source, symbol, declarations, references);
            walk_expr(right, source, symbol, declarations, references);
        }
        ExprKind::Range { start, end } => {
            walk_expr(start, source, symbol, declarations, references);
            walk_expr(end, source, symbol, declarations, references);
        }
        ExprKind::Index { base, index } => {
            walk_expr(base, source, symbol, declarations, references);
            walk_expr(index, source, symbol, declarations, references);
        }
        ExprKind::Array(items) => {
            for item in items {
                walk_expr(item, source, symbol, declarations, references);
            }
        }
        ExprKind::Cast { expr, ty } => {
            walk_expr(expr, source, symbol, declarations, references);
            walk_type(ty, source, symbol, references);
        }
        ExprKind::Str(segments) => {
            for segment in segments {
                if let StrSeg::Expr(inner) = segment {
                    walk_expr(inner, source, symbol, declarations, references);
                }
            }
        }
        ExprKind::Int(_) | ExprKind::WideInt(_) | ExprKind::Float(_) | ExprKind::Bool(_)
        | ExprKind::BytesLit(_) => {}
    }
}

fn pattern_binding(pattern: &MatchPattern) -> Option<(&String, Span)> {
    match pattern {
        MatchPattern::InlineSum { binding, .. } => binding.as_ref().map(|(name, span)| (name, *span)),
        _ => None,
    }
}

fn walk_type(
    ty: &TypeRef,
    source: &Arc<SourceFile>,
    symbol: &str,
    references: &mut Vec<Site>,
) {
    match &ty.kind {
        TypeRefKind::Named { name, args, .. } => {
            if name == symbol {
                references.push(Site {
                    role: "type".into(),
                    name: name.clone(),
                    span: ref_name_span(source, ty.span, name),
                });
            }
            for arg in args {
                walk_type(arg, source, symbol, references);
            }
        }
        TypeRefKind::Array(inner) | TypeRefKind::FixedArray { element: inner, .. } => {
            walk_type(inner, source, symbol, references);
        }
    }
}

// ---------------------------------------------------------------------------
// Checked-project cross-file lane.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ProjectDecl {
    role: String,
    name: String,
    key: String,
    module: usize,
    file: String,
    is_pub: bool,
    span: Span,
}

#[derive(Clone, Debug)]
struct ProjectRef {
    role: String,
    name: String,
    file: String,
    span: Span,
    via: Option<String>,
    target_key: Option<String>,
    cross_module: bool,
    resolved: bool,
    ambiguous: bool,
}

#[derive(Clone, Debug)]
struct DefTarget {
    module: usize,
    key: String,
}

fn project_query(options: &Options) -> Result<(Value, i32), Vec<Diagnostic>> {
    let plain = |e: String| vec![Diagnostic::error_plain(e)];
    let project = wang_core::manifest::Project::discover(&options.path).map_err(plain)?;
    project
        .validate_profile(options.profile.as_deref())
        .map_err(plain)?;
    let build = wang_core::driver::build_project(&project, options.profile.as_deref())?;
    let p = &build.program;

    let mut by_name: BTreeMap<String, Vec<DefTarget>> = BTreeMap::new();
    let mut def_keys: BTreeSet<String> = BTreeSet::new();
    let mut declarations: Vec<ProjectDecl> = Vec::new();

    let mut add_decl = |role: &str, name: &str, key: &str, module: usize, file: &str, is_pub: bool, span: Span| {
        by_name
            .entry(name.to_string())
            .or_default()
            .push(DefTarget { module, key: key.to_string() });
        def_keys.insert(key.to_string());
        if name == options.symbol {
            declarations.push(ProjectDecl {
                role: role.to_string(),
                name: name.to_string(),
                key: key.to_string(),
                module,
                file: file.to_string(),
                is_pub,
                span,
            });
        }
    };

    for f in p.functions.values().filter(|f| f.generic_instance.is_none()) {
        add_decl("fn", &f.name, &f.key, f.module, &p.modules[f.module].source.display_path(), f.is_pub, f.span);
    }
    for s in p.structs.values().filter(|s| s.generic_instance.is_none()) {
        let role = if s.is_value { "struct" } else { "class" };
        add_decl(role, &s.name, &s.key, s.module, &p.modules[s.module].source.display_path(), s.is_pub, s.span);
    }
    for i in p.interfaces.values() {
        add_decl("interface", &i.name, &i.key, i.module, &p.modules[i.module].source.display_path(), i.is_pub, i.span);
    }
    for e in p.enums.values() {
        add_decl("enum", &e.name, &e.key, e.module, &p.modules[e.module].source.display_path(), e.is_pub, e.span);
    }
    for g in p.globals.values() {
        add_decl("global", &g.name, &g.key, g.module, &p.modules[g.module].source.display_path(), g.is_pub, g.span);
    }

    let mut references: Vec<ProjectRef> = Vec::new();
    for (mid, module) in p.modules.iter().enumerate() {
        let (ast, diagnostics) = parser::parse_file(module.source.clone());
        if diagnostics.iter().any(|d| matches!(d.severity, Severity::Error)) {
            continue;
        }
        walk_project_ast(
            &ast,
            module.source.display_path(),
            mid,
            &module.aliases,
            &def_keys,
            &by_name,
            &options.symbol,
            &mut references,
        );
    }

    declarations.sort_by_key(|d| (d.module, d.key.clone(), d.span.start, d.span.end));
    references.sort_by_key(|r| (r.file.clone(), r.span.start, r.span.end, r.role.clone()));
    references.dedup_by(|a, b| {
        a.file == b.file && a.span == b.span && a.role == b.role && a.name == b.name
    });

    let ambiguous_decl = declarations.len() > 1;
    let ambiguous_ref = references.iter().any(|r| r.ambiguous);
    let ambiguous = ambiguous_decl || ambiguous_ref;
    let status = if declarations.is_empty() && references.is_empty() {
        "unknown-symbol"
    } else if ambiguous {
        "ambiguous"
    } else {
        "ok"
    };

    let doc = json!({
        "format": FORMAT,
        "ok": status != "unknown-symbol",
        "status": status,
        "scope": "checked-project-file-import-graph",
        "resolution": "checked declarations and checked import aliases; qualified alias.Name binds through the alias map, unqualified spellings are name-based and unresolved outside their declaring module",
        "execution": "none; entry point, lifecycle hooks and plugins are not run",
        "symbol": options.symbol,
        "project": {
            "path": project.root.display().to_string(),
            "modules": p.modules.len(),
        },
        "ambiguous": ambiguous,
        "declarations": declarations.iter().map(serialize_project_decl).collect::<Vec<_>>(),
        "references": references.iter().map(serialize_project_ref).collect::<Vec<_>>(),
        "diagnostics": [],
    });

    let code = match status {
        "unknown-symbol" => 2,
        "ambiguous" => 3,
        _ => 0,
    };
    Ok((doc, code))
}

fn walk_project_ast(
    ast: &ModuleAst,
    file: String,
    module: usize,
    aliases: &HashMap<String, usize>,
    def_keys: &BTreeSet<String>,
    by_name: &BTreeMap<String, Vec<DefTarget>>,
    symbol: &str,
    references: &mut Vec<ProjectRef>,
) {
    for item in &ast.items {
        match item {
            Item::Fn(f) => {
                walk_project_params(&f.params, file.clone(), module, aliases, def_keys, by_name, symbol, references);
                if let Some(body) = &f.body {
                    walk_project_block(body, file.clone(), module, aliases, def_keys, by_name, symbol, references);
                }
            }
            Item::Struct(s) => {
                for field in &s.fields {
                    walk_project_type(&field.ty, file.clone(), module, aliases, def_keys, by_name, symbol, references);
                }
                for method in s.methods.iter().chain(s.associated.iter()) {
                    walk_project_params(&method.params, file.clone(), module, aliases, def_keys, by_name, symbol, references);
                    if let Some(body) = &method.body {
                        walk_project_block(body, file.clone(), module, aliases, def_keys, by_name, symbol, references);
                    }
                }
            }
            Item::Interface(i) => {
                for method in &i.methods {
                    walk_project_params(&method.params, file.clone(), module, aliases, def_keys, by_name, symbol, references);
                    if let Some(body) = &method.body {
                        walk_project_block(body, file.clone(), module, aliases, def_keys, by_name, symbol, references);
                    }
                }
            }
            Item::Global(g) => {
                if let Some(ty) = &g.ty {
                    walk_project_type(ty, file.clone(), module, aliases, def_keys, by_name, symbol, references);
                }
                if let Some(init) = &g.init {
                    walk_project_expr(init, file.clone(), module, aliases, def_keys, by_name, symbol, references);
                }
            }
            Item::Enum(_) | Item::Import(_) => {}
        }
    }
}

fn walk_project_params(
    params: &[Param],
    file: String,
    module: usize,
    aliases: &HashMap<String, usize>,
    def_keys: &BTreeSet<String>,
    by_name: &BTreeMap<String, Vec<DefTarget>>,
    symbol: &str,
    references: &mut Vec<ProjectRef>,
) {
    for param in params {
        walk_project_type(&param.ty, file.clone(), module, aliases, def_keys, by_name, symbol, references);
    }
}

fn walk_project_block(
    block: &Block,
    file: String,
    module: usize,
    aliases: &HashMap<String, usize>,
    def_keys: &BTreeSet<String>,
    by_name: &BTreeMap<String, Vec<DefTarget>>,
    symbol: &str,
    references: &mut Vec<ProjectRef>,
) {
    for stmt in &block.stmts {
        walk_project_stmt(stmt, file.clone(), module, aliases, def_keys, by_name, symbol, references);
    }
}

fn walk_project_stmt(
    stmt: &Stmt,
    file: String,
    module: usize,
    aliases: &HashMap<String, usize>,
    def_keys: &BTreeSet<String>,
    by_name: &BTreeMap<String, Vec<DefTarget>>,
    symbol: &str,
    references: &mut Vec<ProjectRef>,
) {
    match stmt {
        Stmt::Let { ty, init, .. } => {
            if let Some(ty) = ty {
                walk_project_type(ty, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            }
            walk_project_expr(init, file.clone(), module, aliases, def_keys, by_name, symbol, references);
        }
        Stmt::Assign { target, value, .. } => {
            walk_project_expr(target, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            walk_project_expr(value, file.clone(), module, aliases, def_keys, by_name, symbol, references);
        }
        Stmt::Expr(expr) => walk_project_expr(expr, file, module, aliases, def_keys, by_name, symbol, references),
        Stmt::If { cond, then_block, else_block, .. } => {
            walk_project_expr(cond, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            walk_project_block(then_block, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            if let Some(other) = else_block {
                walk_project_block(other, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            }
        }
        Stmt::While { cond, body, .. } => {
            walk_project_expr(cond, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            walk_project_block(body, file.clone(), module, aliases, def_keys, by_name, symbol, references);
        }
        Stmt::For { start, end, body, .. } => {
            walk_project_expr(start, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            walk_project_expr(end, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            walk_project_block(body, file.clone(), module, aliases, def_keys, by_name, symbol, references);
        }
        Stmt::Return { value, .. } => {
            if let Some(value) = value {
                walk_project_expr(value, file, module, aliases, def_keys, by_name, symbol, references);
            }
        }
        Stmt::Spawn { call, .. } => walk_project_expr(call, file, module, aliases, def_keys, by_name, symbol, references),
        Stmt::Block(block) => walk_project_block(block, file, module, aliases, def_keys, by_name, symbol, references),
        Stmt::Break(_) | Stmt::Continue(_) => {}
    }
}

fn plain_binding(
    by_name: &BTreeMap<String, Vec<DefTarget>>,
    symbol: &str,
    module: usize,
) -> (bool, bool, bool, Option<String>) {
    let Some(targets) = by_name.get(symbol) else {
        return (false, false, false, None);
    };
    let local = targets.iter().any(|t| t.module == module);
    let cross = !local && targets.iter().any(|t| t.module != module);
    let ambiguous = targets.len() > 1;
    let key = targets.iter().find(|t| t.module == module).or_else(|| targets.first())
        .map(|t| t.key.clone());
    (local, cross, ambiguous, key)
}

fn walk_project_expr(
    expr: &Expr,
    file: String,
    module: usize,
    aliases: &HashMap<String, usize>,
    def_keys: &BTreeSet<String>,
    by_name: &BTreeMap<String, Vec<DefTarget>>,
    symbol: &str,
    references: &mut Vec<ProjectRef>,
) {
    match &expr.kind {
        ExprKind::Call { callee, args } => {
            match &callee.kind {
                ExprKind::Field { base, name } if name == symbol => {
                    let alias = match &base.kind {
                        ExprKind::Ident(alias) => Some(alias.clone()),
                        _ => None,
                    };
                    push_qualified(
                        references, "qualified-call", symbol, file.clone(), expr.span,
                        alias, module, aliases, def_keys,
                    );
                }
                ExprKind::Ident(name) if name == symbol => {
                    let (local, cross, ambiguous, key) = plain_binding(by_name, symbol, module);
                    references.push(ProjectRef {
                        role: "call".into(),
                        name: symbol.into(),
                        file: file.clone(),
                        span: expr.span,
                        via: None,
                        target_key: key,
                        cross_module: cross,
                        resolved: local,
                        ambiguous,
                    });
                }
                _ => {}
            }
            for arg in args {
                walk_project_expr(arg, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            }
        }
        ExprKind::StructLit { module: alias, name, fields, type_args } => {
            if name == symbol {
                match alias {
                    Some(alias) => push_qualified(
                        references, "qualified-constructor", symbol, file.clone(), expr.span,
                        Some(alias.clone()), module, aliases, def_keys,
                    ),
                    None => {
                        let (local, cross, ambiguous, key) = plain_binding(by_name, symbol, module);
                        references.push(ProjectRef {
                            role: "constructor".into(),
                            name: symbol.into(),
                            file: file.clone(),
                            span: expr.span,
                            via: None,
                            target_key: key,
                            cross_module: cross,
                            resolved: local,
                            ambiguous,
                        });
                    }
                }
            }
            for (_, value) in fields {
                walk_project_expr(value, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            }
            for ty in type_args {
                walk_project_type(ty, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            }
        }
        ExprKind::EnumVariant { variant, .. } => {
            if variant == symbol {
                references.push(ProjectRef {
                    role: "variant".into(),
                    name: symbol.into(),
                    file: file.clone(),
                    span: expr.span,
                    via: None,
                    target_key: None,
                    cross_module: false,
                    resolved: false,
                    ambiguous: false,
                });
            }
        }
        ExprKind::Field { base, name } => {
            let qualified_alias = matches!(&base.kind, ExprKind::Ident(alias) if aliases.contains_key(alias));
            if name == symbol && !qualified_alias {
                references.push(ProjectRef {
                    role: "field".into(),
                    name: symbol.into(),
                    file: file.clone(),
                    span: expr.span,
                    via: None,
                    target_key: None,
                    cross_module: false,
                    resolved: false,
                    ambiguous: false,
                });
            }
            walk_project_expr(base, file.clone(), module, aliases, def_keys, by_name, symbol, references);
        }
        ExprKind::Ident(name) => {
            if name == symbol {
                let (local, cross, ambiguous, key) = plain_binding(by_name, symbol, module);
                references.push(ProjectRef {
                    role: "ident".into(),
                    name: symbol.into(),
                    file: file.clone(),
                    span: expr.span,
                    via: None,
                    target_key: key,
                    cross_module: cross,
                    resolved: local,
                    ambiguous,
                });
            }
        }
        ExprKind::Unary { expr, .. } => walk_project_expr(expr, file, module, aliases, def_keys, by_name, symbol, references),
        ExprKind::Await(expr) => walk_project_expr(expr, file, module, aliases, def_keys, by_name, symbol, references),
        ExprKind::Match { subject, arms } => {
            walk_project_expr(subject, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    walk_project_expr(guard, file.clone(), module, aliases, def_keys, by_name, symbol, references);
                }
                walk_project_expr(&arm.result, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            }
        }
        ExprKind::Binary { left, right, .. } => {
            walk_project_expr(left, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            walk_project_expr(right, file.clone(), module, aliases, def_keys, by_name, symbol, references);
        }
        ExprKind::Range { start, end } => {
            walk_project_expr(start, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            walk_project_expr(end, file.clone(), module, aliases, def_keys, by_name, symbol, references);
        }
        ExprKind::Index { base, index } => {
            walk_project_expr(base, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            walk_project_expr(index, file.clone(), module, aliases, def_keys, by_name, symbol, references);
        }
        ExprKind::Array(items) => {
            for item in items {
                walk_project_expr(item, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            }
        }
        ExprKind::Cast { expr, ty } => {
            walk_project_expr(expr, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            walk_project_type(ty, file, module, aliases, def_keys, by_name, symbol, references);
        }
        ExprKind::Str(segments) => {
            for segment in segments {
                if let StrSeg::Expr(inner) = segment {
                    walk_project_expr(inner, file.clone(), module, aliases, def_keys, by_name, symbol, references);
                }
            }
        }
        ExprKind::Int(_) | ExprKind::WideInt(_) | ExprKind::Float(_) | ExprKind::Bool(_)
        | ExprKind::BytesLit(_) => {}
    }
}

fn push_qualified(
    references: &mut Vec<ProjectRef>,
    role: &str,
    symbol: &str,
    file: String,
    span: Span,
    alias: Option<String>,
    module: usize,
    aliases: &HashMap<String, usize>,
    def_keys: &BTreeSet<String>,
) {
    let mut target_key: Option<String> = None;
    let mut cross_module = false;
    let mut resolved = false;
    if let Some(alias) = &alias {
        if let Some(target) = aliases.get(alias).copied() {
            let key = format!("m{target}::{symbol}");
            resolved = def_keys.contains(&key);
            cross_module = target != module;
            target_key = Some(key);
        }
    }
    references.push(ProjectRef {
        role: role.into(),
        name: symbol.into(),
        file,
        span,
        via: alias,
        target_key,
        cross_module,
        resolved,
        ambiguous: false,
    });
}

fn walk_project_type(
    ty: &TypeRef,
    file: String,
    module: usize,
    aliases: &HashMap<String, usize>,
    def_keys: &BTreeSet<String>,
    by_name: &BTreeMap<String, Vec<DefTarget>>,
    symbol: &str,
    references: &mut Vec<ProjectRef>,
) {
    match &ty.kind {
        TypeRefKind::Named { module: alias, name, args } => {
            if name == symbol {
                match alias {
                    Some(alias) => push_qualified(
                        references, "qualified-type", symbol, file.clone(), ty.span,
                        Some(alias.clone()), module, aliases, def_keys,
                    ),
                    None => {
                        let (local, cross, ambiguous, key) = plain_binding(by_name, symbol, module);
                        references.push(ProjectRef {
                            role: "type".into(),
                            name: symbol.into(),
                            file: file.clone(),
                            span: ty.span,
                            via: None,
                            target_key: key,
                            cross_module: cross,
                            resolved: local,
                            ambiguous,
                        });
                    }
                }
            }
            for arg in args {
                walk_project_type(arg, file.clone(), module, aliases, def_keys, by_name, symbol, references);
            }
        }
        TypeRefKind::Array(inner) | TypeRefKind::FixedArray { element: inner, .. } => {
            walk_project_type(inner, file, module, aliases, def_keys, by_name, symbol, references);
        }
    }
}

fn serialize_project_decl(decl: &ProjectDecl) -> Value {
    json!({
        "role": decl.role,
        "name": decl.name,
        "key": decl.key,
        "module": decl.module,
        "file": decl.file,
        "is_pub": decl.is_pub,
        "span": { "start": decl.span.start, "end": decl.span.end },
    })
}

fn serialize_project_ref(reference: &ProjectRef) -> Value {
    json!({
        "role": reference.role,
        "name": reference.name,
        "file": reference.file,
        "span": { "start": reference.span.start, "end": reference.span.end },
        "via": reference.via,
        "target_key": reference.target_key,
        "cross_module": reference.cross_module,
        "resolved": reference.resolved,
        "ambiguous": reference.ambiguous,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> (Arc<SourceFile>, ModuleAst) {
        let file = SourceFile::new("main.wang", source);
        let (ast, diagnostics) = parser::parse_file(Arc::clone(&file));
        assert!(
            diagnostics.iter().all(|d| matches!(d.severity, Severity::Warning)),
            "unexpected parse diagnostics: {diagnostics:?}"
        );
        (file, ast)
    }

    fn collect_for<'a>(source: &'a str, symbol: &str) -> (Vec<Site>, Vec<Site>) {
        let (file, ast) = parse(source);
        let mut declarations = Vec::new();
        let mut references = Vec::new();
        collect(&ast, &file, symbol, &mut declarations, &mut references);
        declarations.sort_by_key(|site| (site.span.start, site.span.end));
        references.sort_by_key(|site| (site.span.start, site.span.end, site.role.clone()));
        (declarations, references)
    }

    #[test]
    fn finds_function_declaration_and_call_references() {
        let source = "fn Add(a: int32, take b: int32) -> int32 { return a + b; }\nfn main() { let c = Add(1, 2); return c; }\n";
        let (decls, refs) = collect_for(source, "Add");
        assert_eq!(decls.len(), 1);
        assert_eq!(decls[0].role, "fn");
        assert!(refs.iter().any(|r| r.role == "ident" && r.name == "Add"));
        // The declaration token is not counted as a reference.
        assert!(!refs.iter().any(|r| r.span == decls[0].span));
    }

    #[test]
    fn finds_field_local_param_and_type_references() {
        let source = "struct Point { x: int32; }\nfn shift(p: Point, x: int32) -> int32 { let x = p.x; return x; }\n";
        let (decls, refs) = collect_for(source, "x");
        let roles: Vec<&str> = decls.iter().map(|d| d.role.as_str()).collect();
        assert!(roles.contains(&"field"));
        assert!(roles.contains(&"param"));
        assert!(roles.contains(&"local"));
        assert!(refs.iter().any(|r| r.role == "field" && r.name == "x"));
        assert!(refs.iter().any(|r| r.role == "ident" && r.name == "x"));
    }

    #[test]
    fn unknown_symbol_reports_empty_sites() {
        let source = "fn Add(a: int32) -> int32 { return a; }\n";
        let (decls, refs) = collect_for(source, "Missing");
        assert!(decls.is_empty());
        assert!(refs.is_empty());
    }

    #[test]
    fn declaration_token_spans_address_utf8_bytes() {
        let source = "fn Add(é: int32) -> int32 { return 1; }\n";
        let (decls, _) = collect_for(source, "Add");
        let start = decls[0].span.start as usize;
        let end = decls[0].span.end as usize;
        assert_eq!(&source[start..end], "Add");
    }
}
