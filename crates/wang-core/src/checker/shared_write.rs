//! Conservative compile-time rejection of unsynchronized shared writes in task
//! context.
//!
//! A launched worker runs on another worker thread. A direct write to a
//! module-level mutable global, or to a mutable field/element of a captured
//! class/container handle, has no proven synchronization here and would race
//! any other task doing the same. The check is deliberately conservative: it
//! only flags direct writes whose shared provenance is obvious, and admits the
//! synchronization channels the language already provides — `Channel`, `Task`,
//! cancellation tokens, `Arc` carriers, atomic primitives and functions marked
//! `@Synchronized`. It does not attempt full alias or interference analysis.

use std::collections::{HashMap, HashSet};

use super::{CheckedProject, Diagnostic, Res, Type};
use crate::ast::{Expr, ExprKind, Stmt};
use crate::source::Span;

/// Stable diagnostic code for a shared write with no proven synchronization.
pub const E_UNSYNCED_SHARED_WRITE: &str = "E_UNSYNCED_SHARED_WRITE";

/// Annotation that marks a task-context function as internally synchronized.
const SYNCHRONIZED: &str = "Synchronized";

/// Ordinary task launch builtins whose first (or second, for `With`) argument
/// resolves to the worker function reference.
const LAUNCH_CALLS: [&str; 3] = ["Task.Launch", "Task.LaunchScoped", "Task.LaunchWith"];

/// Mutating container methods that write through a captured handle.
const MUTATING_METHODS: &[&str] = &[
    "Set", "Push", "Add", "AddRange", "Pop", "Insert", "Remove", "RemoveAt", "RemoveValue",
    "Clear", "Swap", "Reverse", "Fill", "Truncate", "Enqueue", "Dequeue", "Put",
];

pub(crate) fn check(project: &CheckedProject) -> Vec<Diagnostic> {
    let task_keys = collect_task_context(project);
    let mut out = Vec::new();
    for key in task_keys {
        let Some(def) = project.functions.get(&key) else { continue };
        if def.annotations.iter().any(|a| a.name == SYNCHRONIZED) {
            continue;
        }
        let Some(body) = &def.body else { continue };
        let param_names: HashSet<&str> = def.params.iter().map(|(n, _)| n.as_str()).collect();
        let param_types: HashMap<&str, &Type> = def
            .params
            .iter()
            .map(|(n, ty)| (n.as_str(), ty))
            .collect();
        scan_block(project, body, &param_names, &param_types, def.module, &mut out);
    }
    out
}

/// Functions that run on another thread: those referenced as workers by an
/// ordinary task launch. Cooperative `async` functions are driven on a single
/// coroutine scheduler and are out of scope for this conservative boundary.
fn collect_task_context(project: &CheckedProject) -> HashSet<String> {
    let mut keys: HashSet<String> = HashSet::new();
    for def in project.functions.values() {
        let Some(body) = &def.body else { continue };
        collect_launch_workers(project, body, &mut keys);
    }
    keys
}

fn collect_launch_workers(project: &CheckedProject, body: &crate::ast::Block, keys: &mut HashSet<String>) {
    let visit_expr = |expr: &Expr, keys: &mut HashSet<String>| {
        let ExprKind::Call { callee: _, args } = &expr.kind else { return };
        let Some(Res::Builtin { name }) = project.resolutions.get(expr.id as usize) else { return };
        if !LAUNCH_CALLS.contains(&name.as_str()) {
            return;
        }
        for arg in args {
            if let Some(Res::FnRef { module, name }) = project.resolutions.get(arg.id as usize) {
                keys.insert(format!("m{module}::{name}"));
            }
        }
    };
    walk_block(body, &mut |expr| visit_expr(expr, keys));
}

fn scan_block(
    project: &CheckedProject,
    block: &crate::ast::Block,
    params: &HashSet<&str>,
    param_types: &HashMap<&str, &Type>,
    module: usize,
    out: &mut Vec<Diagnostic>,
) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { init, .. } => walk_expr(init, &mut |_| {}),
            Stmt::Assign { target, value, .. } => {
                classify_write(project, target, params, param_types, module, out);
                walk_expr(value, &mut |_| {});
            }
            Stmt::Expr(expr) => classify_call_write(project, expr, params, param_types, module, out),
            Stmt::If { cond, then_block, else_block, .. } => {
                walk_expr(cond, &mut |_| {});
                scan_block(project, then_block, params, param_types, module, out);
                if let Some(else_block) = else_block {
                    scan_block(project, else_block, params, param_types, module, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                walk_expr(cond, &mut |_| {});
                scan_block(project, body, params, param_types, module, out);
            }
            Stmt::For { body, .. } => scan_block(project, body, params, param_types, module, out),
            Stmt::Return { value, .. } => {
                if let Some(value) = value {
                    walk_expr(value, &mut |_| {});
                }
            }
            Stmt::Spawn { call, .. } => classify_call_write(project, call, params, param_types, module, out),
            Stmt::Block(inner) => scan_block(project, inner, params, param_types, module, out),
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }
}

/// A direct assignment target that writes shared state without synchronization.
fn classify_write(
    project: &CheckedProject,
    target: &Expr,
    params: &HashSet<&str>,
    param_types: &HashMap<&str, &Type>,
    module: usize,
    out: &mut Vec<Diagnostic>,
) {
    match &target.kind {
        ExprKind::Ident(_) => {
            if let Some(Res::Global { module, name }) = project.resolutions.get(target.id as usize) {
                let key = format!("m{module}::{name}");
                if project.globals.get(&key).is_some_and(|g| g.mutable) {
                    reject(project, *module, target.span, "module-level mutable global", out);
                }
            }
        }
        ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => {
            if let ExprKind::Ident(name) = &base.kind {
                if params.contains(name.as_str())
                    && param_types
                        .get(name.as_str())
                        .is_some_and(|ty| is_shared_reference(project, ty))
                {
                    reject(project, module, target.span, "captured reference handle", out);
                }
            }
        }
        _ => {}
    }
}

/// A mutating method call on a captured handle (e.g. `xs.Push(...)`).
fn classify_call_write(
    project: &CheckedProject,
    expr: &Expr,
    params: &HashSet<&str>,
    param_types: &HashMap<&str, &Type>,
    module: usize,
    out: &mut Vec<Diagnostic>,
) {
    let ExprKind::Call { callee, args } = &expr.kind else { return };
    let ExprKind::Field { base, name } = &callee.kind else { return };
    let ExprKind::Ident(receiver) = &base.kind else { return };
    if !params.contains(receiver.as_str()) {
        return;
    }
    let is_mutator = match project.resolutions.get(expr.id as usize) {
        Some(Res::Method { name: m }) => MUTATING_METHODS.contains(&m.as_str()),
        _ => MUTATING_METHODS.contains(&name.as_str()),
    };
    if is_mutator
        && param_types
            .get(receiver.as_str())
            .is_some_and(|ty| is_shared_reference(project, ty))
    {
        reject(project, module, expr.span, "captured reference handle", out);
    }
    for arg in args {
        walk_expr(arg, &mut |_| {});
    }
}

/// Reference carriers that cross task boundaries safely and must not be treated
/// as mutable shared captures.
fn is_shared_reference(project: &CheckedProject, ty: &Type) -> bool {
    match ty {
        Type::Channel(_) | Type::Task | Type::Cancellation | Type::Arc(_) => false,
        Type::Struct(key) => {
            // Value structs copy; only class references are shared mutable handles.
            !project.structs.get(key).is_some_and(|def| def.is_value)
        }
        Type::Array(_)
        | Type::List(_)
        | Type::Map(_, _)
        | Type::Set(_)
        | Type::Queue(_)
        | Type::ReadOnlyList(_)
        | Type::ReadOnlyMap(_, _)
        | Type::ReadOnlySet(_)
        | Type::Bytes
        | Type::MemView
        | Type::Json
        | Type::Rc(_)
        | Type::Weak(_)
        | Type::ArenaRef(_) => true,
        _ => false,
    }
}

fn reject(
    project: &CheckedProject,
    module: usize,
    span: Span,
    what: &str,
    out: &mut Vec<Diagnostic>,
) {
    out.push(Diagnostic::error_code(
        Some(project.modules[module].source.clone()),
        span,
        E_UNSYNCED_SHARED_WRITE,
        format!(
            "unsynchronized write to {what} in a task: share through a Channel, atomic, \
             `@Synchronized` function, or an independently owned value"
        ),
    ));
}

fn walk_block(block: &crate::ast::Block, visit: &mut impl FnMut(&Expr)) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { init, .. } => walk_expr(init, visit),
            Stmt::Assign { target, value, .. } => {
                walk_expr(target, visit);
                walk_expr(value, visit);
            }
            Stmt::Expr(expr) => walk_expr(expr, visit),
            Stmt::If { cond, then_block, else_block, .. } => {
                walk_expr(cond, visit);
                walk_block(then_block, visit);
                if let Some(else_block) = else_block {
                    walk_block(else_block, visit);
                }
            }
            Stmt::While { cond, body, .. } => {
                walk_expr(cond, visit);
                walk_block(body, visit);
            }
            Stmt::For { body, .. } => walk_block(body, visit),
            Stmt::Return { value, .. } => {
                if let Some(value) = value {
                    walk_expr(value, visit);
                }
            }
            Stmt::Spawn { call, .. } => walk_expr(call, visit),
            Stmt::Block(inner) => walk_block(inner, visit),
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }
}

fn walk_expr(expr: &Expr, visit: &mut impl FnMut(&Expr)) {
    visit(expr);
    match &expr.kind {
        ExprKind::Unary { expr, .. } | ExprKind::Await(expr) => walk_expr(expr, visit),
        ExprKind::Binary { left, right, .. } | ExprKind::Range { start: left, end: right } => {
            walk_expr(left, visit);
            walk_expr(right, visit);
        }
        ExprKind::Match { subject, arms } => {
            walk_expr(subject, visit);
            for arm in arms {
                walk_expr(&arm.result, visit);
                if let Some(guard) = &arm.guard {
                    walk_expr(guard, visit);
                }
            }
        }
        ExprKind::Call { callee, args } => {
            walk_expr(callee, visit);
            for arg in args {
                walk_expr(arg, visit);
            }
        }
        ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => walk_expr(base, visit),
        ExprKind::Array(items) => {
            for item in items {
                walk_expr(item, visit);
            }
        }
        ExprKind::StructLit { fields, .. } => {
            for (_, value) in fields {
                walk_expr(value, visit);
            }
        }
        _ => {}
    }
}
