//! Conservative Wang-level contracts over the type-checked call graph.
//! Never trust a callee's annotation. A new AST form must be audited here
//! before an annotated body containing it can pass.
use std::{collections::HashMap, sync::Arc};

use crate::ast::{Annotation, AssignOp, BinOp, Block, Expr, ExprKind, Stmt, StrSeg, StructDecl};
use crate::checker::{CheckedProject, FnDef, Res, StructDef};
use crate::ir::{Code, Float32Arithmetic, Integer, SimdEffect};
use crate::source::{Diagnostic, SourceFile};
use crate::types::{IntTy, Type};

/// Record/class-level annotation owned by the task capture-safety pass.
const THREAD_SAFE_ANNOTATION: &str = "ThreadSafe";

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Effect {
    NoAlloc,
    NoBlock,
    Pure,
    Deterministic,
    NoPanic,
}

impl Effect {
    // A by-value result is not a license for a record parameter, a reference
    // or an allocation proof. Use the checked key, never the display name.
    fn integer_record<'a>(self, project: &'a CheckedProject, ty: &Type) -> Option<&'a StructDef> {
        let Type::Struct(key) = ty else { return None };
        if self != Self::Deterministic {
            return None;
        }
        let def = project.structs.get(key)?;
        (&def.key == key
            && def.is_value
            && def.type_params.is_empty()
            && def.generic_instance.is_none()
            && def.implements.is_empty()
            && (1..=4).contains(&def.fields.len())
            && def.fields.iter().all(|(_, t, _)| *t == Type::Int(IntTy::I32)))
            .then_some(def)
    }

    fn result(self, project: &CheckedProject, ty: &Type) -> Result<(), String> {
        if self.integer_record(project, ty).is_some() {
            return Ok(());
        }
        self.value(ty)
    }

    fn value(self, ty: &Type) -> Result<(), String> {
        match ty {
            Type::Void
            | Type::Bool
            | Type::Int(_)
            | Type::UInt(_)
            | Type::LitInt(_)
            | Type::Enum(_)
            | Type::Int32x4 => Ok(()),
            // By-value SIMD math is already covered by SimdEffect::Value.
            // This does not admit byte loads/stores or widen other effects.
            Type::Float32x4 if self == Self::NoAlloc => Ok(()),
            Type::Float(_) | Type::LitFloat(_) if self != Self::Deterministic => Ok(()),
            Type::Str if self != Self::NoAlloc => Ok(()),
            _ => Err(format!("type `{ty}` is outside the verified subset")),
        }
    }
}

#[derive(Clone, Copy)]
enum Contract {
    Requires(Effect),
    Unimplemented,
}

impl Contract {
    fn named(name: &str) -> Option<Self> {
        Some(Self::Requires(match name {
            "NoAlloc" => Effect::NoAlloc,
            "NoBlock" => Effect::NoBlock,
            "Pure" => Effect::Pure,
            "Deterministic" => Effect::Deterministic,
            "NoPanic" => Effect::NoPanic,
            "MainThread" | "ThreadSafe" | "HotReloadable" => return Some(Self::Unimplemented),
            _ => return None,
        }))
    }

    fn target_problem(self, source: &Arc<SourceFile>, annotation: &Annotation) -> Diagnostic {
        let (code, reason) = match self {
            Self::Unimplemented => ("E_EFFECT_UNSUPPORTED", "this guarantee is not implemented"),
            Self::Requires(_) => ("E_EFFECT_TARGET", "requires an ordinary synchronous non-generic function"),
        };
        Diagnostic::error_code(Some(source.clone()), annotation.span, code,
            format!("@{}: {reason}", annotation.name))
    }
}

/// Metadata-only generic templates do not add methods or unproved fields to
/// CheckedProject. Validate the source promises before discarding those members.
pub(crate) fn unexecutable_class_member_contracts(
    source: &Arc<SourceFile>,
    decl: &StructDecl,
) -> Vec<Diagnostic> {
    decl.annotations.iter()
        .filter(|a| a.name != THREAD_SAFE_ANNOTATION)
        .chain(decl.fields.iter().flat_map(|field| &field.annotations)
            .filter(|a| a.name != THREAD_SAFE_ANNOTATION))
        .chain(decl.methods.iter().flat_map(|method| &method.annotations)
            .filter(|a| a.name != THREAD_SAFE_ANNOTATION))
        .filter_map(|annotation| Contract::named(&annotation.name)
            .map(|contract| contract.target_problem(source, annotation)))
        .collect()
}

/// Validate every contract, including unused functions and imported modules.
/// Type errors must have been rejected before this pass.
pub fn check(project: &CheckedProject) -> Vec<Diagnostic> {
    let mut pass = Pass {
        project,
        proven: HashMap::new(),
        diagnostics: Vec::new(),
    };
    for global in project.globals.values() {
        pass.annotations(global.module, &global.annotations, None);
    }
    for def in project.structs.values() {
        // `@ThreadSafe` on a record/class declaration is owned by the task
        // capture-safety pass (frozen send-safe record), not the effect
        // contract checker. A member-level `@ThreadSafe` is only a marker
        // inside such a declaration; on an ordinary declaration it cannot
        // widen the allowlist or certify cross-thread sharing.
        let owner_thread_safe = def.annotations.iter().any(|a| a.name == THREAD_SAFE_ANNOTATION);
        let decl: Vec<Annotation> = def
            .annotations
            .iter()
            .filter(|a| a.name != THREAD_SAFE_ANNOTATION)
            .cloned()
            .collect();
        pass.annotations(def.module, &decl, None);
        for (_, _, annotations) in &def.fields {
            let member: Vec<Annotation> = annotations
                .iter()
                .filter(|a| a.name != THREAD_SAFE_ANNOTATION)
                .cloned()
                .collect();
            if !owner_thread_safe {
                for annotation in annotations.iter().filter(|a| a.name == THREAD_SAFE_ANNOTATION) {
                    pass.diagnostics.push(Diagnostic::error_code(
                        Some(project.modules[def.module].source.clone()),
                        annotation.span,
                        "E_EFFECT_UNSUPPORTED",
                        "@ThreadSafe on a field only applies inside a @ThreadSafe declaration; \
                         it cannot make an ordinary field or container shareable",
                    ));
                }
            }
            pass.annotations(def.module, &member, None);
        }
    }
    for f in project.functions.values() {
        let owner_key = f.key.rsplit_once("::").map(|(namespace, _)| namespace);
        let owner_def = owner_key.and_then(|key| project.structs.get(key));
        let owner_safe = owner_def.is_some_and(|def| {
            def.annotations.iter().any(|a| a.name == THREAD_SAFE_ANNOTATION)
        });
        let member: Vec<Annotation> = f
            .annotations
            .iter()
            .filter(|a| a.name != THREAD_SAFE_ANNOTATION)
            .cloned()
            .collect();
        if !owner_safe {
            for annotation in f.annotations.iter().filter(|a| a.name == THREAD_SAFE_ANNOTATION) {
                let reason = if owner_def.is_some() {
                    "@ThreadSafe on a method only applies inside a @ThreadSafe declaration; \
                     it cannot certify an unannotated class for cross-thread sharing"
                } else {
                    "@ThreadSafe on a free function has no class snapshot to freeze; declare a \
                     @ThreadSafe record/class and share an Arc over it"
                };
                pass.diagnostics.push(Diagnostic::error_code(
                    Some(project.modules[f.module].source.clone()),
                    annotation.span,
                    "E_EFFECT_UNSUPPORTED",
                    reason,
                ));
            }
        }
        if member.is_empty() {
            continue;
        }
        let direct = !f.is_async
            && !f.is_extern
            && f.body.is_some()
            && f.type_params.is_empty()
            && f.key == format!("m{}::{}", f.module, f.name);
        pass.annotations(f.module, &member, direct.then_some(f));
    }
    for def in project.enums.values() {
        pass.annotations(def.module, &def.annotations, None);
    }
    for def in project.interfaces.values() {
        pass.annotations(def.module, &def.annotations, None);
        for method in &def.methods {
            pass.annotations(def.module, &method.annotations, None);
        }
    }
    pass.diagnostics.sort_by(|a, b| {
        a.file
            .as_ref()
            .map(|f| &f.path)
            .cmp(&b.file.as_ref().map(|f| &f.path))
            .then_with(|| a.span.map(|s| s.start).cmp(&b.span.map(|s| s.start)))
    });
    pass.diagnostics
}

struct Pass<'a> {
    project: &'a CheckedProject,
    // Cache successes only. Store depth so a previously verified subtree
    // cannot bypass the bound when reached from a longer call chain.
    proven: HashMap<(Effect, &'a str), usize>,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Pass<'a> {
    fn annotations(
        &mut self,
        module: usize,
        annotations: &[Annotation],
        target: Option<&'a FnDef>,
    ) {
        for annotation in annotations {
            let name = annotation.name.as_str();
            let Some(contract) = Contract::named(name) else { continue };
            let source = &self.project.modules[module].source;
            let (Contract::Requires(effect), Some(function)) = (contract, target) else {
                self.diagnostics.push(contract.target_problem(source, annotation));
                continue;
            };
            let (code, reason) = if !annotation.args.is_empty() {
                ("E_EFFECT_ARGUMENTS", "takes no arguments".into())
            } else {
                let mut path = Vec::new();
                match self.prove(effect, function, &mut path) {
                    Ok(_) => continue,
                    Err(why) => ("E_EFFECT_UNPROVEN", format!("{}: {why}", path.join(" -> "))),
                }
            };
            self.diagnostics.push(Diagnostic::error_code(
                Some(self.project.modules[module].source.clone()),
                annotation.span,
                code,
                format!("@{name}: {reason}"),
            ));
        }
    }

    fn prove(
        &mut self,
        effect: Effect,
        f: &'a FnDef,
        path: &mut Vec<&'a str>,
    ) -> Result<usize, String> {
        const MAX_DEPTH: usize = 64;
        let key = f.key.as_str();
        let cycle = path.contains(&key);
        path.push(key);
        // Preserve the failing path for the diagnostic. Each root has its own path.
        if cycle {
            return Err("recursive call cannot be proven".into());
        }
        let cached = self.proven.get(&(effect, key)).copied();
        if path.len() - 1 + cached.unwrap_or(1) > MAX_DEPTH {
            return Err("call chain exceeds 64 functions".into());
        }
        if let Some(depth) = cached {
            path.pop();
            return Ok(depth);
        }
        if f.is_extern || f.is_async || !f.type_params.is_empty() {
            return Err("extern, async or generic call".into());
        }
        let body = f.body.as_ref().ok_or("missing function body")?;
        for (_, ty) in &f.params {
            effect.value(ty)?;
        }
        effect.result(self.project, &f.ret)?;
        // Finish the AST walk before descending into callees. Stack usage is
        // bounded by the deepest body plus the call depth, not their product.
        let mut scan = Scan {
            project: self.project,
            effect,
            calls: Vec::new(),
        };
        scan.block(body)?;
        let mut depth = 1;
        for callee in scan.calls {
            depth = depth.max(1 + self.prove(effect, callee, path)?);
        }
        path.pop();
        self.proven.insert((effect, key), depth);
        Ok(depth)
    }
}

struct Scan<'a> {
    project: &'a CheckedProject,
    effect: Effect,
    calls: Vec<&'a FnDef>,
}

impl Scan<'_> {
    // The final expression type may already have been widened by context.
    // Require the checked cast width itself to match, before walking its input.
    fn signed_cast(&self, res: &Res, input: &Expr, ty: &Type) -> bool {
        let Res::Compute { op } = res else { return false };
        self.effect == Effect::Deterministic
            && op.code == Code::Cast
            && op.integer == Integer::of(ty)
            && matches!(
                (self.project.types.get(input.id as usize), ty),
                (Some(Type::Int(IntTy::I32)), Type::Int(IntTy::I64))
                    | (Some(Type::Int(IntTy::I64)), Type::Int(IntTy::I32))
            )
    }

    fn floating_operand(&self, expr: &Expr) -> bool {
        self.project.types.get(expr.id as usize).is_some_and(Type::is_float)
    }

    // Reuse the checked width and the same folded constants as both execution
    // paths. Do not interpret syntax casts or evaluate a divisor separately.
    fn safe_divisor(&self, value: &Expr, width: Option<Integer>) -> bool {
        let Some(width) = width else { return false };
        let bits = match (&value.kind, self.project.resolutions.get(value.id as usize)) {
            (ExprKind::Int(bits), _) => *bits,
            (_, Some(Res::Compute { op })) => match (op.code, op.integer) {
                (Code::Constant(bits), Some(_)) => bits,
                _ => return false,
            },
            _ => return false,
        };
        let divisor = width.wrap(bits);
        divisor != 0 && !(matches!(width, Integer::Signed(_)) && divisor == -1)
    }

    fn block(&mut self, block: &Block) -> Result<(), String> {
        for stmt in &block.stmts {
            match stmt {
                Stmt::Let { init, .. } | Stmt::Expr(init) => self.expr(init)?,
                Stmt::Assign {
                    target, op, value, ..
                } => {
                    if self.effect == Effect::NoPanic && matches!(op, AssignOp::Div | AssignOp::Mod)
                    {
                        let ty = self.project.types.get(target.id as usize);
                        let floating = matches!(ty, Some(Type::Float(_)))
                            && self.floating_operand(value);
                        if !floating && !self.safe_divisor(value, ty.and_then(Integer::of)) {
                            return Err("division or remainder can fail".into());
                        }
                    }
                    if !matches!(target.kind, ExprKind::Ident(_)) {
                        return Err("non-local assignment".into());
                    }
                    self.expr(target)?;
                    self.expr(value)?;
                }
                Stmt::If {
                    cond,
                    then_block,
                    else_block,
                    ..
                } => {
                    self.expr(cond)?;
                    self.block(then_block)?;
                    if let Some(other) = else_block {
                        self.block(other)?;
                    }
                }
                Stmt::While { .. } | Stmt::For { .. } if self.effect == Effect::NoBlock => {
                    return Err("loop progress is not proven".into());
                }
                Stmt::While { cond, body, .. } => {
                    self.expr(cond)?;
                    self.block(body)?;
                }
                Stmt::For {
                    start, end, body, ..
                } => {
                    self.expr(start)?;
                    self.expr(end)?;
                    self.block(body)?;
                }
                Stmt::Return {
                    value: Some(expr), ..
                } => self.expr(expr)?,
                Stmt::Block(inner) => self.block(inner)?,
                Stmt::Break(_) | Stmt::Continue(_) | Stmt::Return { value: None, .. } => {}
                Stmt::Spawn { .. } => return Err("task creation".into()),
            }
        }
        Ok(())
    }

    fn expr(&mut self, expr: &Expr) -> Result<(), String> {
        let i = expr.id as usize;
        let project = self.project;
        let resolution = project
            .resolutions
            .get(i)
            .ok_or("missing name resolution")?;
        if let Res::Global { name, .. } = resolution {
            return Err(format!("global access `{name}`"));
        }
        let ty = project.types.get(i).ok_or("missing expression type")?;
        match &expr.kind {
            ExprKind::Int(_)
            | ExprKind::WideInt(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::EnumVariant { .. } => {}
            ExprKind::Ident(_) if matches!(resolution, Res::None) => {}
            ExprKind::Field { .. } if matches!(resolution, Res::EnumVariant { .. }) => {}
            ExprKind::Field { base, name }
                if self.effect == Effect::Deterministic && matches!(resolution, Res::None) =>
            {
                let base_ty = project.types.get(base.id as usize).ok_or("missing field owner")?;
                let def = self.effect.integer_record(project, base_ty)
                    .ok_or("unverified record field owner")?;
                if def.field_type(name) != Some(ty) {
                    return Err("unverified record field type".into());
                }
                self.expr(base)?;
            }
            ExprKind::StructLit { fields, .. } if self.effect == Effect::Deterministic => {
                let def = self.effect.integer_record(project, ty)
                    .ok_or("unverified record construction")?;
                if !matches!(resolution, Res::StructCtor { key } if key == &def.key)
                    || fields.len() != def.fields.len()
                {
                    return Err("unverified record constructor".into());
                }
                // The checker rejects duplicate and missing fields. Scan every
                // initializer, including fields the caller never projects.
                for (name, value) in fields {
                    let declared = def.field_type(name).ok_or("unknown record field")?;
                    if project.types.get(value.id as usize) != Some(declared) {
                        return Err("unverified record initializer type".into());
                    }
                    self.expr(value)?;
                }
            }
            ExprKind::Cast { expr: input, .. } if self.signed_cast(resolution, input, ty) => {
                self.expr(input)?;
            }
            ExprKind::Str(parts) => {
                for part in parts {
                    if let StrSeg::Expr(inner) = part {
                        self.expr(inner)?;
                    }
                }
            }
            ExprKind::Unary { expr, .. } => self.expr(expr)?,
            ExprKind::Binary { op, left, right } => {
                if self.effect == Effect::NoPanic {
                    if matches!(op, BinOp::Div | BinOp::Mod) {
                        let (width, floating) = match resolution {
                            Res::Compute { op } => {
                                // The existing checked floating paths yield
                                // IEEE values rather than a Wang failure edge.
                                let floating = op.integer.is_none()
                                    && matches!(op.code,
                                        Code::Binary(BinOp::Div | BinOp::Mod)
                                        | Code::Float32Arithmetic(Float32Arithmetic::Div))
                                    && matches!(project.types.get(i), Some(Type::Float(_)))
                                    && self.floating_operand(left)
                                    && self.floating_operand(right);
                                (op.integer, floating)
                            }
                            _ => (None, false),
                        };
                        if !floating && !self.safe_divisor(right, width) {
                            return Err("division or remainder can fail".into());
                        }
                    }
                    if matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge)
                        && [left.as_ref(), right.as_ref()].iter().any(|operand| {
                            matches!(
                                project.types.get(operand.id as usize),
                                Some(Type::Float(_) | Type::LitFloat(_))
                            )
                        })
                    {
                        return Err("ordered floating comparison may fail on NaN".into());
                    }
                }
                self.expr(left)?;
                self.expr(right)?;
            }
            ExprKind::Call { args, .. } => {
                for arg in args {
                    self.expr(arg)?;
                }
                // A direct call's qualifier is a static module, not a receiver.
                // Never skip a runtime receiver: reject every method/dynamic call.
                match resolution {
                    Res::Fn { module, name, .. } => {
                        let key = format!("m{module}::{name}");
                        let target = project
                            .functions
                            .get(&key)
                            .ok_or_else(|| format!("unresolved function `{key}`"))?;
                        self.calls.push(target);
                    }
                    Res::Simd { op } if self.effect == Effect::NoPanic && op.ordered_relation().is_some() => {
                        return Err("ordered floating comparison may fail on NaN".into());
                    }
                    Res::Simd { op } if op.effect() == SimdEffect::Value && !op.ordinary_value_only() => {}
                    Res::Simd { op } => return Err(format!("unverified builtin `{}`", op.name())),
                    Res::Builtin { name } => return Err(format!("unverified builtin `{name}`")),
                    _ => return Err("unverified call or dynamic dispatch".into()),
                }
            }
            ExprKind::Ident(_) | ExprKind::Field { .. } => return Err("non-local reference".into()),
            ExprKind::Await(_) => return Err("await".into()),
            ExprKind::Array(_) | ExprKind::BytesLit(_) | ExprKind::StructLit { .. } => {
                return Err("aggregate construction".into());
            }
            ExprKind::Index { .. }
            | ExprKind::Range { .. }
            | ExprKind::Match { .. }
            | ExprKind::Cast { .. } => return Err("unverified index, range, match or cast".into()),
        }
        self.effect.result(project, ty)
    }
}
