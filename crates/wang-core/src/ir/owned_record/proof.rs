//! Prove the complete source, not just the executable prefix. Records remain
//! values: this is a closed placement check, not class move analysis.
use super::*;
use crate::ast::StrSeg;
use crate::ir::{executable_body, Body, FieldPlan, Place, ResultSuccess, Statement, Update};
use crate::source::{Diagnostic, Span};
use std::collections::{BTreeSet, HashSet};

type Error = (Span, &'static str);
type Check = Result<(), Error>;

pub(crate) fn check_owned_records(p: &CheckedProject) -> Result<OwnedRecords, Vec<Diagnostic>> {
    let mut scan = Scan::default();
    if p.value_layouts.values().all(|l| l.is_pod()) {
        return Ok(scan.plans);
    }
    let reject = |module: usize, (span, why): Error| {
        vec![Diagnostic::error_code(
            Some(p.modules[module].source.clone()), span, "E_OWNED_RECORD", why,
        )]
    };
    let mut functions: Vec<_> = p.functions.values().collect();
    functions.sort_by_key(|f| (f.module, f.span.start, &f.key));
    for f in functions {
        if owned(p, &f.ret) || f.params.iter().any(|(_, t)| owned(p, t)) {
            return Err(reject(f.module, (f.span, "owning records cannot cross function boundaries")));
        }
        if f.is_specialization_template() {
            continue;
        }
        let Some(body) = executable_body(p, f)
            .map_err(|e| reject(f.module, (e.span, "cannot prove owning record placement")))?
        else { continue };
        scan.function = f.key.clone();
        if f.is_async || f.name.contains('.') || p.may_unwind_fallible_task(&f.key) {
            scan.roots.insert(f.key.clone());
        }
        let before = scan.plans.writes.len();
        scan.block(p, body, None).map_err(|e| reject(f.module, e))?;
        if scan.plans.writes.len() != before {
            if f.is_extern || !f.type_params.is_empty() || f.generic_instance.is_some()
                || f.key != format!("m{}::{}", f.module, f.name)
            {
                return Err(reject(f.module, (f.span, "owning records require ordinary local code")));
            }
            scan.using.insert(f.key.clone());
        }
    }
    for (source, module, span) in scan.retained {
        if scan.reassigned.contains(&source) {
            return Err(reject(module, (span, "a record needs a stable lexical Arc owner")));
        }
    }
    // Includes erased, uninstantiated and global contexts. No producer can
    // escape the lexical proof by changing its contextual result type.
    for (index, res) in p.resolutions.iter().enumerate() {
        match res {
            Res::StructCtor { key } if p.value_layout(key).is_some_and(|l| !l.is_pod())
                && !scan.plans.writes.contains_key(&(index as ExprId)) =>
            {
                let d = &p.structs[key];
                return Err(reject(d.module, (d.span, "owning records require a proved local destination")));
            }
            Res::FnRef { module, name } => {
                scan.roots.insert(format!("m{module}::{name}"));
            }
            _ => {}
        }
    }
    // A free helper reached from a worker is still running in that worker.
    let mut seen = HashSet::new();
    while let Some(key) = scan.roots.pop_first() {
        if !seen.insert(key.clone()) { continue; }
        if scan.using.contains(&key) {
            let f = &p.functions[&key];
            return Err(reject(f.module, (f.span, "owning record locals cannot run in workers or callbacks")));
        }
        if let Some(calls) = scan.calls.remove(&key) {
            scan.roots.extend(calls);
        }
    }
    Ok(scan.plans)
}

#[derive(Default)]
struct Scan {
    plans: OwnedRecords,
    // One entry per lexical binding, including non-record shadowing.
    locals: Vec<(String, Option<ExprId>)>,
    function: String,
    calls: HashMap<String, Vec<String>>,
    using: HashSet<String>,
    roots: BTreeSet<String>,
    retained: Vec<(ExprId, usize, Span)>,
    reassigned: HashSet<ExprId>,
}

impl Scan {
    fn declaration(&self, p: &CheckedProject, e: &Expr) -> Result<ExprId, Error> {
        let found = local(p, e).and_then(|s| {
            self.locals.iter().rev().find(|(name, _)| name == s)?.1
        });
        found.filter(|id| p.types.get(*id as usize) == ty(p, e))
            .ok_or((e.span, "expected a live local of the exact owning type"))
    }

    fn block(&mut self, p: &CheckedProject, body: &Body, index: Option<&str>) -> Check {
        let start = self.locals.len();
        if let Some(index) = index { self.locals.push((index.into(), None)); }
        for instruction in body.instructions.iter() {
            match &instruction.op {
                Statement::Bind { name, init } => {
                    let record = ty(p, init).is_some_and(|t| owned(p, t));
                    if record {
                        self.write(p, init, None)?;
                    } else {
                        self.expression(p, init, true)?;
                    }
                    let id = (record || fresh(p, init)).then_some(init.id);
                    self.locals.push((name.clone(), id));
                }
                Statement::Assign(store) if owned(p, &store.ty) => {
                    if store.update != Update::Set || !matches!(store.destination(), Place::Local(_)) {
                        return Err((store.target.span, "expected whole owning record reassignment"));
                    }
                    self.write(p, &store.rhs, Some(&store.target))?;
                }
                Statement::Assign(store) => {
                    if arc_i64(&store.ty) {
                        if let Ok(id) = self.declaration(p, &store.target) {
                            self.reassigned.insert(id);
                        }
                    }
                    self.expression(p, &store.target, false)?;
                    self.expression(p, &store.rhs, false)?;
                }
                Statement::PropagateResult { success, operand, .. } => {
                    self.expression(p, operand, false)?;
                    if let ResultSuccess::Bind(name) = success {
                        self.locals.push((name.clone(), None));
                    }
                }
                Statement::Spawn(e) => {
                    if let Some(Res::Fn { module, name, .. }) = p.resolutions.get(e.id as usize) {
                        self.roots.insert(format!("m{module}::{name}"));
                    }
                    self.expression(p, e, false)?;
                }
                Statement::Evaluate(e) | Statement::Return(Some(e)) => self.expression(p, e, false)?,
                Statement::Branch { condition, if_true, if_false } => {
                    self.expression(p, condition, false)?;
                    self.block(p, if_true, None)?;
                    if let Some(other) = if_false { self.block(p, other, None)?; }
                }
                Statement::Scope(inner) => self.block(p, inner, None)?,
                Statement::While { condition, body, .. } => {
                    self.expression(p, condition, false)?;
                    self.block(p, body, None)?;
                }
                Statement::Range { binding, bounds, body, .. } => {
                    self.expression(p, &bounds.start, false)?;
                    self.expression(p, &bounds.end, false)?;
                    self.block(p, body, Some(binding))?;
                }
                Statement::Return(None) | Statement::Jump(_) => {}
            }
        }
        self.locals.truncate(start);
        Ok(())
    }

    fn write(&mut self, p: &CheckedProject, e: &Expr, target: Option<&Expr>) -> Check {
        let destination = if let Some(t) = target {
            if ty(p, t) != ty(p, e) { return Err((e.span, "owning record type mismatch")); }
            self.declaration(p, t)?
        } else {
            e.id
        };
        let shape = shape(p, e).ok_or((e.span, "unsupported owning record layout"))?;
        let input = if let Some(members) = fields(p, e) {
            let mut retained = [None; 2];
            for (index, member) in members.iter().copied().enumerate() {
                if (index == 0 && shape == OwnerShape::Tagged) || fresh(p, member) {
                    self.expression(p, member, false)?;
                } else {
                    let id = self.declaration(p, member)?;
                    self.retained.push((id, p.functions[&self.function].module, member.span));
                    retained[index] = Some(id);
                }
            }
            Input::New { members: members.map(|member| member.id), retained }
        } else {
            Input::Copy(self.declaration(p, e)?)
        };
        let plan = Write { destination, input, shape, target: target.map(|t| t.id) };
        if self.plans.writes.insert(e.id, plan).is_some() {
            return Err((e.span, "ambiguous owning record site"));
        }
        Ok(())
    }

    fn projection(&mut self, p: &CheckedProject, e: &Expr, borrow: bool) -> Check {
        let invalid = (e.span, "a strong member is only borrowed by Get or a local Downgrade");
        let Ok(FieldPlan::Instance(member)) = FieldPlan::lower(p, e) else { return Err(invalid) };
        let slot = member.record_slot().ok_or(invalid)?;
        let shape = shape(p, member.receiver).ok_or(invalid)?;
        let index = member.slot().ok_or(invalid)?.index;
        match (shape, index, borrow, slot.kind) {
            (OwnerShape::Tagged, 0, false, ValueFieldKind::UInt32)
            | (OwnerShape::Pair, 0, true, ValueFieldKind::OwnedArcI64)
            | (_, 1, true, ValueFieldKind::OwnedArcI64) => {}
            _ => return Err(invalid),
        }
        let declaration = self.declaration(p, member.receiver)?;
        let grant = Read { field: e.id, declaration, index, shape };
        self.plans.reads.insert(member.receiver.id, grant);
        Ok(())
    }

    fn expression(&mut self, p: &CheckedProject, e: &Expr, binding: bool) -> Check {
        if ty(p, e).is_some_and(|t| owned(p, t)) {
            return Err((e.span, "owning records require a direct local copy or member read"));
        }
        let projection = |e: &Expr| matches!(&e.kind, ExprKind::Field { base, .. }
            if ty(p, base).is_some_and(|t| owned(p, t)));
        match &e.kind {
            ExprKind::Call { callee, args } => {
                if let Some(call) = resolved(p, e) {
                    let target = match call.target {
                        CallTarget::BuiltinMethod { name, receiver } if projection(receiver) => {
                            if !args.is_empty() || !(name == "Get" || (binding && name == "Downgrade"
                                && matches!(ty(p, e), Some(Type::Weak(t)) if **t == Type::Int(IntTy::I64))))
                            {
                                return Err((e.span, "unsupported strong member observer"));
                            }
                            return self.projection(p, receiver, true);
                        }
                        CallTarget::Function { module, name, .. } | CallTarget::Extension { module, name, .. }
                        | CallTarget::ReadWindow { module, reader: name }
                        | CallTarget::WriteWindow { module, writer: name } => Some(format!("m{module}::{name}")),
                        CallTarget::UserMethod { key, .. } => Some(key.to_string()),
                        CallTarget::ResultCombinator { callback_module, callback_name, .. }
                        | CallTarget::OptionCombinator { callback_module, callback_name, .. } =>
                            Some(format!("m{callback_module}::{callback_name}")),
                        CallTarget::Builtin(_) | CallTarget::BuiltinMethod { .. }
                        | CallTarget::IntegerShift(_) | CallTarget::Fma32 | CallTarget::Simd(_) | CallTarget::InlineSum { .. }
                        | CallTarget::PayloadCase(_) | CallTarget::InterfaceMethod { .. } => None,
                    };
                    if let Some(key) = target {
                        self.calls.entry(self.function.clone()).or_default().push(key);
                    }
                }
                self.expression(p, callee, false)?;
                for arg in args { self.expression(p, arg, false)?; }
            }
            ExprKind::Field { .. } if projection(e) => self.projection(p, e, false)?,
            ExprKind::Field { base: expr, .. } | ExprKind::Cast { expr, .. }
            | ExprKind::Await(expr) | ExprKind::Unary { expr, .. } => self.expression(p, expr, false)?,
            ExprKind::Binary { left, right, .. } | ExprKind::Index { base: left, index: right }
            | ExprKind::Range { start: left, end: right } => {
                self.expression(p, left, false)?;
                self.expression(p, right, false)?;
            }
            ExprKind::Str(items) => {
                for item in items {
                    if let StrSeg::Expr(x) = item { self.expression(p, x, false)?; }
                }
            }
            ExprKind::Match { subject, arms } => {
                self.expression(p, subject, false)?;
                for arm in arms {
                    let mut result = Ok(());
                    arm.pattern.visit(&mut |e| {
                        if result.is_ok() { result = self.expression(p, e, false); }
                    });
                    result?;
                    if let Some(g) = &arm.guard { self.expression(p, g, false)?; }
                    self.expression(p, &arm.result, false)?;
                }
            }
            ExprKind::StructLit { fields, .. } => {
                for (_, x) in fields { self.expression(p, x, false)?; }
            }
            ExprKind::Array(items) => {
                for x in items { self.expression(p, x, false)?; }
            }
            ExprKind::Int(_) | ExprKind::WideInt(_) | ExprKind::Bool(_) | ExprKind::Float(_)
            | ExprKind::Ident(_) | ExprKind::BytesLit(_) | ExprKind::EnumVariant { .. } => {}
        }
        Ok(())
    }
}
