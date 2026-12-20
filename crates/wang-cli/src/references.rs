//! Read-only symbol reference query for one explicit source document.
//!
//! `wang references <path> --symbol <name> [--json]` parses one `.wang`
//! document and reports the in-file declaration(s) and every spelling match
//! of the requested name. The checker, project loader, entry point, lifecycle
//! hooks and plugins are never executed: no project load, no VM, no native
//! build, no filesystem side effect beyond reading the requested file.
//!
//! Scope is `single-source-file-ast`. Resolution is spelling-only: without the
//! checker this query cannot resolve imports, aliases, generics, shadowing or
//! overloading, and it does not follow cross-file references. Cross-file checked
//! direct-call usages are the separate `refactor find-usages` lane.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{json, Value};
use wang_core::ast::*;
use wang_core::lexer::TokenKind;
use wang_core::{Diagnostic, SourceFile, Span};

const FORMAT: &str = "wang-references/1";

#[derive(Clone, Debug)]
pub struct Options {
    pub path: PathBuf,
    /// Exact spelling of the symbol to look up.
    pub symbol: String,
    /// Compact machine-readable output. The default is pretty JSON.
    pub json: bool,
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
    let outcome = query(&options);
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

fn query(options: &Options) -> Result<(Value, i32), Vec<Diagnostic>> {
    let meta = read_source(&options.path)?;
    let file = SourceFile::new(meta.display_path.clone(), meta.text);
    let (ast, diagnostics) = wang_core::parser::parse_file(Arc::clone(&file));
    let has_error = diagnostics
        .iter()
        .any(|d| matches!(d.severity, wang_core::source::Severity::Error));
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
    references.retain(|site| {
        !decl_spans.contains(&(site.span.start, site.span.end))
    });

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

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> (Arc<SourceFile>, ModuleAst) {
        let file = SourceFile::new("main.wang", source);
        let (ast, diagnostics) = wang_core::parser::parse_file(Arc::clone(&file));
        assert!(
            diagnostics.iter().all(|d| matches!(d.severity, wang_core::source::Severity::Warning)),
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
