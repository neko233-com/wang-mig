//! 构建期可静态判定的 `Fs` 路径清单。
//!
//! 只收集能确定求值为字符串的路径实参（字符串字面量、纯文本插值与字面量
//! `+` 连接）；动态拼接的路径不猜测，仍由运行时 `Fs` 路径解析器逐次校验。
//! 清单用于 WBC 容器 section 12、pack sidecar 以及宿主安装前 `allowed_paths`
//! 预检，不是运行时沙箱的替代品。

use std::collections::BTreeSet;

use crate::ast::{
    BinOp, Block, Expr, ExprKind, Item, MatchPattern, Stmt, StrSeg,
};
use crate::checker::ModuleUnit;

/// 标准库 `fs` 模块的合成路径。
const FS_MODULE_PATH: &str = "<wang-stdlib>/fs.wang";

/// 标准库 `fs.wang` 中首参（或全部路径参数）为文件路径的函数。
fn stdlib_fs_path_args(name: &str) -> Option<&'static [usize]> {
    match name {
        "symlink" | "symlink_result" => Some(&[0, 1]),
        "normalize"
        | "set_root_for_test"
        | "virtual_path"
        | "read_text_result"
        | "read_text"
        | "read_bytes"
        | "read_text_try"
        | "try_read_text_result"
        | "read_text_record"
        | "try_read_text"
        | "write_text"
        | "try_write_text"
        | "write_bytes"
        | "read_byte_buf"
        | "read_byte_buf_limited"
        | "write_byte_buf"
        | "append_text"
        | "write_text_atomic"
        | "write_byte_buf_atomic"
        | "open_reader"
        | "open_writer"
        | "open_append"
        | "stat"
        | "lstat"
        | "exists"
        | "try_exists"
        | "mkdir"
        | "mkdir_all"
        | "remove"
        | "remove_all"
        | "rename"
        | "copy"
        | "walk"
        | "lock_exclusive" => Some(&[0]),
        _ => None,
    }
}

/// 内置 `Fs.*` 命名空间中首参为路径的函数。
fn builtin_fs_path_args(name: &str) -> Option<&'static [usize]> {
    match name {
        "ReadToString"
        | "WriteString"
        | "Exists"
        | "Remove"
        | "CreateDirAll"
        | "ListDir"
        | "Canonicalize" => Some(&[0]),
        _ => None,
    }
}

/// `Sys.Fs*` 原语中首参（或全部路径参数）为路径的调用。
fn sys_fs_path_args(name: &str) -> Option<&'static [usize]> {
    match name {
        "FsSymlink" => Some(&[0, 1]),
        "FsNormalize"
        | "FsIsAbsolute"
        | "FsSetRoot"
        | "FsReadText"
        | "FsReadBytes"
        | "FsReadHexLimited"
        | "FsWriteText"
        | "FsWriteBytes"
        | "FsReadByteBuf"
        | "FsWriteByteBuf"
        | "FsAppendText"
        | "FsWriteTextAtomic"
        | "FsWriteByteBufAtomic"
        | "FsOpenReader"
        | "FsOpenWriter"
        | "FsOpenAppend"
        | "FsStat"
        | "FsExists"
        | "FsMkdir"
        | "FsMkdirAll"
        | "FsRemove"
        | "FsRemoveAll"
        | "FsRename"
        | "FsCopy"
        | "FsWalk"
        | "FsLockExclusive" => Some(&[0]),
        _ => None,
    }
}

/// Normalize a `/`-separated virtual path. A `..` that would pop above the
/// root is rejected; absolute separators are refused by the caller.
pub fn normalize_virtual_path(path: &str) -> Result<Vec<String>, String> {
    let mut parts = Vec::new();
    for part in path.replace('\\', "/").split('/') {
        match part {
            "" | "." => continue,
            ".." => {
                if parts.pop().is_none() {
                    return Err(format!("path `{path}` escapes the sandbox root"));
                }
            }
            other => parts.push(other.to_owned()),
        }
    }
    Ok(parts)
}

/// 收集整个已检查工程中可静态判定的文件路径，排序去重。
pub(crate) fn collect(modules: &[ModuleUnit]) -> Vec<String> {
    let mut paths = BTreeSet::new();
    for module in modules {
        let mut fs_aliases = BTreeSet::new();
        for (alias, target) in &module.aliases {
            if modules
                .get(*target)
                .is_some_and(|target| target.path == FS_MODULE_PATH || target.path == "fs")
            {
                fs_aliases.insert(alias.clone());
            }
        }
        let mut visit_call = |callee: &Expr, args: &[Expr]| {
            let ExprKind::Field { base, name } = &callee.kind else { return };
            let ExprKind::Ident(base) = &base.kind else { return };
            let positions = if base == "Fs" {
                builtin_fs_path_args(name)
            } else if base == "Sys" {
                sys_fs_path_args(name)
            } else if fs_aliases.contains(base) {
                stdlib_fs_path_args(name)
            } else {
                None
            };
            let Some(positions) = positions else { return };
            for &index in positions {
                if let Some(arg) = args.get(index) {
                    if let Some(value) = static_string(arg) {
                        if !value.is_empty() {
                            paths.insert(value);
                        }
                    }
                }
            }
        };
        for item in &module.ast.items {
            match item {
                Item::Fn(decl) => {
                    if let Some(body) = &decl.body {
                        visit_block(body, &mut visit_call);
                    }
                }
                Item::Struct(decl) => {
                    for method in decl.methods.iter().chain(decl.associated.iter()) {
                        if let Some(body) = &method.body {
                            visit_block(body, &mut visit_call);
                        }
                    }
                }
                Item::Global(decl) => {
                    if let Some(init) = &decl.init {
                        visit_expr(init, &mut visit_call);
                    }
                }
                Item::Interface(_) | Item::Enum(_) | Item::Import(_) => {}
            }
        }
    }
    paths.into_iter().collect()
}

fn static_string(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::Str(segments) => {
            let mut out = String::new();
            for segment in segments {
                match segment {
                    StrSeg::Text(text) => out.push_str(text),
                    StrSeg::Expr(inner) => out.push_str(&static_string(inner)?),
                }
            }
            Some(out)
        }
        ExprKind::Binary { op: BinOp::Add, left, right } => {
            Some(format!("{}{}", static_string(left)?, static_string(right)?))
        }
        _ => None,
    }
}

fn visit_block(block: &Block, visit_call: &mut impl FnMut(&Expr, &[Expr])) {
    for stmt in &block.stmts {
        visit_stmt(stmt, visit_call);
    }
}

fn visit_stmt(stmt: &Stmt, visit_call: &mut impl FnMut(&Expr, &[Expr])) {
    match stmt {
        Stmt::Let { init, .. } => visit_expr(init, visit_call),
        Stmt::Assign { target, value, .. } => {
            visit_expr(target, visit_call);
            visit_expr(value, visit_call);
        }
        Stmt::Expr(expr) => visit_expr(expr, visit_call),
        Stmt::If { cond, then_block, else_block, .. } => {
            visit_expr(cond, visit_call);
            visit_block(then_block, visit_call);
            if let Some(block) = else_block {
                visit_block(block, visit_call);
            }
        }
        Stmt::While { cond, body, .. } => {
            visit_expr(cond, visit_call);
            visit_block(body, visit_call);
        }
        Stmt::For { start, end, body, .. } => {
            visit_expr(start, visit_call);
            visit_expr(end, visit_call);
            visit_block(body, visit_call);
        }
        Stmt::Break(_) | Stmt::Continue(_) => {}
        Stmt::Return { value, .. } => {
            if let Some(value) = value {
                visit_expr(value, visit_call);
            }
        }
        Stmt::Spawn { call, .. } => visit_expr(call, visit_call),
        Stmt::Block(block) => visit_block(block, visit_call),
    }
}

fn visit_expr(expr: &Expr, visit_call: &mut impl FnMut(&Expr, &[Expr])) {
    match &expr.kind {
        ExprKind::Call { callee, args } => {
            visit_call(callee, args);
            visit_expr(callee, visit_call);
            for arg in args {
                visit_expr(arg, visit_call);
            }
        }
        ExprKind::Unary { expr, .. } | ExprKind::Await(expr) | ExprKind::Cast { expr, .. } => {
            visit_expr(expr, visit_call);
        }
        ExprKind::Match { subject, arms } => {
            visit_expr(subject, visit_call);
            for arm in arms {
                visit_pattern(&arm.pattern, visit_call);
                if let Some(guard) = &arm.guard {
                    visit_expr(guard, visit_call);
                }
                visit_expr(&arm.result, visit_call);
            }
        }
        ExprKind::Binary { left, right, .. } => {
            visit_expr(left, visit_call);
            visit_expr(right, visit_call);
        }
        ExprKind::Range { start, end } => {
            visit_expr(start, visit_call);
            visit_expr(end, visit_call);
        }
        ExprKind::Field { base, .. } => visit_expr(base, visit_call),
        ExprKind::Index { base, index } => {
            visit_expr(base, visit_call);
            visit_expr(index, visit_call);
        }
        ExprKind::Array(items) => {
            for item in items {
                visit_expr(item, visit_call);
            }
        }
        ExprKind::StructLit { fields, .. } => {
            for (_, value) in fields {
                visit_expr(value, visit_call);
            }
        }
        ExprKind::Str(segments) => {
            for segment in segments {
                if let StrSeg::Expr(inner) = segment {
                    visit_expr(inner, visit_call);
                }
            }
        }
        ExprKind::Int(_)
        | ExprKind::WideInt(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::BytesLit(_)
        | ExprKind::Ident(_)
        | ExprKind::EnumVariant { .. } => {}
    }
}

fn visit_pattern(pattern: &MatchPattern, visit_call: &mut impl FnMut(&Expr, &[Expr])) {
    match pattern {
        MatchPattern::Any | MatchPattern::InlineSum { .. } => {}
        MatchPattern::Constant(expr) => visit_expr(expr, visit_call),
        MatchPattern::Sequence { items, .. } => {
            for item in items {
                visit_pattern(item, visit_call);
            }
        }
    }
}
