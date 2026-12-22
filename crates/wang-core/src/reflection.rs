//! Lower read-only metadata queries from a checked program. Do not treat
//! metadata references as calls or capture the whole project in the binary.
pub(crate) mod class_target;
mod constructor;
pub use class_target::AMBIGUOUS_CLASS_TARGET;
pub(crate) mod field_target;
mod field_write;
pub use field_target::AMBIGUOUS_FIELD_TARGET;
pub(crate) mod type_probe;
pub use constructor::{ConstructorError, DefaultConstructor, FieldDefault};
pub use field_write::{FieldWrite, FieldWriteSlot};
pub use type_probe::NominalProbe;

use std::collections::{BTreeMap, BTreeSet};

use crate::ast::{AnnoArg, Annotation, Expr, ExprKind, StrSeg};
use crate::checker::{CheckedProject, MetaField};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Text(String),
    Names(Vec<String>),
    Flag(bool),
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Source {
    pub module: usize,
    pub kind: &'static str,
    pub key: String,
}

#[derive(Debug)]
pub struct Row {
    pub selectors: Vec<String>,
    pub answer: Answer,
}

#[derive(Debug)]
pub struct Projection {
    fixed: Vec<Option<String>>,
    /// Original argument positions, in evaluation order. Even a projection
    /// with zero rows must evaluate these expressions for side effects.
    pub dynamic: Vec<usize>,
    pub normalize_last: bool,
    pub rows: Vec<Row>,
    pub fallback: Answer,
    /// Conflicting class selectors are errors, not empty or omitted rows.
    pub ambiguous_targets: BTreeSet<String>,
    /// A statically resolved target, or dynamic targets with observable data/errors.
    pub sources: BTreeSet<Source>,
}

impl Projection {
    /// Reconstruct the full tuple used by a C++ host, preserving argument
    /// positions even if some inputs were folded at the Wang call site.
    pub(crate) fn merge_into(self, table: &mut BTreeMap<Vec<String>, Answer>) {
        for row in self.rows {
            let mut dynamic = row.selectors.into_iter();
            let selectors = self.fixed.iter()
                .map(|s| s.clone().unwrap_or_else(|| dynamic.next().expect("missing selector")))
                .collect();
            table.insert(selectors, row.answer);
        }
    }

    pub fn constant(&self) -> Option<&Answer> {
        if !self.ambiguous_targets.is_empty() {
            None
        } else if self.rows.is_empty() {
            Some(&self.fallback)
        } else if self.dynamic.is_empty() {
            Some(&self.rows[0].answer)
        } else {
            None
        }
    }
}

pub fn literal(expr: &Expr) -> Option<String> {
    let ExprKind::Str(segments) = &expr.kind else { return None };
    let mut result = String::new();
    for part in segments {
        let StrSeg::Text(text) = part else { return None };
        result.push_str(text);
    }
    Some(result)
}

struct Target<'a> {
    name: &'a str,
    key: &'a str,
    module: usize,
    kind: &'static str,
    annotations: &'a [Annotation],
    fields: &'a [MetaField],
}

fn names(annotations: &[Annotation]) -> Answer {
    Answer::Names(annotations.iter().map(|a| a.name.clone()).collect())
}

/// Only the first annotation of each name participates in Get, but the
/// annotation list itself includes repetitions. Delegate key precedence,
/// spelling and numeric conversion to the same AST code as the VM.
fn values(annotations: &[Annotation], mut emit: impl FnMut(&str, &str, String)) {
    let mut seen = BTreeSet::new();
    for a in annotations {
        if !seen.insert(&a.name) { continue; }
        let mut keys = BTreeSet::from(["value".to_owned()]);
        let mut pos = 0;
        for arg in &a.args {
            match arg {
                AnnoArg::Pos(_) => {
                    keys.insert(pos.to_string());
                    pos += 1;
                }
                AnnoArg::Named(k, _) => { keys.insert(k.clone()); }
            }
        }
        for k in keys {
            if let Some(value) = a.get_arg(&k) {
                emit(&a.name, &k, value);
            }
        }
    }
}

fn project_target(target: &Target<'_>, op: &str, mut emit: impl FnMut(&[&str], Answer)) {
    match op {
        "Kind" => emit(&[], Answer::Text(target.kind.to_owned())),
        "Fields" => emit(&[], Answer::Names(target.fields.iter().map(|f| f.name.clone()).collect())),
        "Annotations" => emit(&[], names(target.annotations)),
        "Has" => {
            let mut seen = BTreeSet::new();
            for a in target.annotations {
                if seen.insert(&a.name) { emit(&[&a.name], Answer::Flag(true)); }
            }
        }
        "Get" => values(target.annotations, |a, k, v| emit(&[a, k], Answer::Text(v))),
        _ => {
            for f in target.fields {
                match op {
                    "FieldType" => emit(&[&f.name], Answer::Text(f.ty.to_string())),
                    "FieldAnnotations" => emit(&[&f.name], names(&f.annotations)),
                    "FieldGet" => values(&f.annotations, |a, k, v| {
                        emit(&[&f.name, a, k], Answer::Text(v))
                    }),
                    _ => unreachable!(),
                }
            }
        }
    }
}

/// None means that this builtin is not one of the read-only string queries.
pub fn project(program: &CheckedProject, builtin: &str, args: &[Expr]) -> Option<Projection> {
    project_args(program, builtin, Some(args))
}

/// Export mode is also queried directly by host code outside the Wang AST.
pub(crate) fn export(program: &CheckedProject, builtin: &str) -> Option<Projection> {
    project_args(program, builtin, None)
}

fn project_args(program: &CheckedProject, builtin: &str, args: Option<&[Expr]>) -> Option<Projection> {
    let op = builtin.strip_prefix("Reflect.")?;
    let (arity, fallback) = match op {
        "Kind" => (1, Answer::Text(String::new())),
        "Fields" | "Annotations" => (1, Answer::Names(Vec::new())),
        "Has" => (2, Answer::Flag(false)),
        "Get" => (3, Answer::Text(String::new())),
        "FieldType" => (2, Answer::Text(String::new())),
        "FieldAnnotations" => (2, Answer::Names(Vec::new())),
        "FieldGet" => (4, Answer::Text(String::new())),
        _ => return None,
    };
    let mut fixed: Vec<_> = match args {
        Some(exprs) if exprs.len() == arity => exprs.iter().map(literal).collect(),
        Some(_) => return None,
        None => vec![None; arity],
    };
    let with_key = matches!(op, "Get" | "FieldGet");
    if with_key {
        if let Some(key) = &mut fixed[arity - 1] {
            if let Some(index) = crate::ast::parse_reflect_index(key) { *key = index.to_string(); }
        }
    }
    let mut plan = Projection {
        fixed: fixed.clone(),
        dynamic: (0..arity).filter(|&i| fixed[i].is_none()).collect(),
        normalize_last: with_key && fixed[arity - 1].is_none(),
        rows: Vec::new(),
        fallback,
        ambiguous_targets: field_target::conflicts(&program.reflection.types, fixed[0].as_deref()),
        sources: BTreeSet::new(),
    };
    let mut seen = BTreeSet::new();
    let mut add = |target: Target<'_>, prefix: &str| {
        for alias in [target.name.to_owned(), target.key.to_owned(),
                      format!("{prefix}:{}", target.name), format!("{prefix}:{}", target.key)] {
            if plan.ambiguous_targets.contains(&alias) {
                // Only class declarations participate in this conflict. A
                // shadowed function/global may still have its own explicit alias.
                if target.kind == "type" {
                    plan.sources.insert(Source {
                        module: target.module, kind: target.kind, key: target.key.to_owned(),
                    });
                }
                continue;
            }
            if fixed[0].as_ref().is_some_and(|name| *name != alias) || !seen.insert(alias.clone()) {
                continue;
            }
            let start = plan.rows.len();
            project_target(&target, op, |tail, answer| {
                if answer == plan.fallback { return; }
                let mut selectors = Vec::with_capacity(plan.dynamic.len());
                for (i, s) in std::iter::once(alias.as_str()).chain(tail.iter().copied()).enumerate() {
                    if let Some(filter) = &fixed[i] {
                        if filter != s { return; }
                    } else {
                        selectors.push(s.to_owned());
                    }
                }
                plan.rows.push(Row { selectors, answer });
            });
            if fixed[0].is_some() || plan.rows.len() != start {
                plan.sources.insert(Source {
                    module: target.module, kind: target.kind, key: target.key.to_owned(),
                });
            }
        }
    };
    let metadata = &program.reflection;
    for t in &metadata.types {
        add(Target {
            name: &t.name, key: &t.key, module: program.structs[&t.key].module,
            kind: "type", annotations: &t.annotations, fields: &t.fields,
        }, "type");
    }
    if !op.starts_with("Field") {
        for f in &metadata.functions {
            add(Target {
                name: &f.name, key: &f.key, module: f.module,
                kind: if f.kind == "method" { "method" } else { "fn" },
                annotations: &f.annotations, fields: &[],
            }, "fn");
        }
        for g in &metadata.globals {
            add(Target {
                name: &g.name, key: &g.key, module: program.globals[&g.key].module,
                kind: "global", annotations: &g.annotations, fields: &[],
            }, "global");
        }
    }
    Some(plan)
}
