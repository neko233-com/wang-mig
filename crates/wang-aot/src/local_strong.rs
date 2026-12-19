//! Default Win64: rebind only closed, frame-local signed 64-bit Rc/Arc owners.
//! The VM already obtains the complete RHS before replacing the local. A
//! fixed cleanup Value cannot implement this across an SSA join or backedge.
use super::*;
use wang_core::ast::{AssignOp, Block as SourceBlock, ExprId, Stmt};
use wang_core::types::{InlineSum, IntTy};

mod nested_signed;
mod result;
mod unsigned_range;
use self::nested_signed::NestedSigned;
use self::unsigned_range::UnsignedRange;
#[cfg(test)]
mod range_result_tests;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RangeContext {
    Outside,
    Single,
    While(LoopId),
    NestedOuter(LoopId),
    NestedInner(LoopId),
    Unsigned(LoopId),
    Unsupported,
}

impl RangeContext {
    fn enter(self, integer: Integer) -> Self {
        if self == Self::Outside && matches!(integer, Integer::Signed(IntTy::I32 | IntTy::I64)) {
            Self::Single
        } else {
            Self::Unsupported
        }
    }
}

#[derive(Default)]
pub(super) struct Plan {
    bindings: HashSet<ExprId>,
    writes: HashMap<ExprId, Replacement>,
}

#[derive(Clone, Copy)]
struct Replacement {
    destination: ExprId,
    rhs: ExprId,
    clone_from: Option<ExprId>,
}

fn strong(t: &Type) -> bool {
    matches!(t, Type::Arc(inner) | Type::Rc(inner) if **inner == Type::Int(IntTy::I64))
}

fn weak(t: &Type) -> bool {
    matches!(t, Type::Weak(inner) if **inner == Type::Int(IntTy::I64))
}

fn scalar(t: &Type) -> bool {
    matches!(t, Type::Bool | Type::Int(_) | Type::LitInt(_))
}

pub(super) fn spawns(source: &SourceBlock) -> bool {
    source.stmts.iter().any(|s| match s {
        Stmt::Spawn { .. } => true,
        Stmt::If { then_block, else_block, .. } => {
            spawns(then_block) || else_block.as_ref().is_some_and(spawns)
        }
        Stmt::While { body, .. } | Stmt::For { body, .. } | Stmt::Block(body) => spawns(body),
        _ => false,
    })
}

impl Plan {
    pub(super) fn checked(p: &CheckedProject, f: &FnDef, body: &Body) -> Option<Box<Self>> {
        let output = result::layout(&f.ret);
        if f.is_async || f.is_extern || f.is_pub || f.dll.is_some() || is_method_key(&f.key)
            || !f.annotations.is_empty() || !f.type_params.is_empty() || f.generic_instance.is_some()
            || !f.take_params.is_empty() || !f.mutable_params.is_empty()
            || !(f.ret == Type::Void || scalar(&f.ret) || weak(&f.ret) || output.is_some())
            || p.may_unwind_fallible_task(&f.key) || p.continuation(&f.key).is_some()
        {
            return None;
        }
        let source = f.body.as_ref()?;
        let unsigned = if f.params.iter().all(|(_, ty)| scalar(ty)) {
            None
        } else {
            // No new ABI or scalar rule: only a private Result frame with an
            // identified unsigned site can account for non-scalar formals.
            output?;
            Some(UnsignedRange::checked(p, f, source, body)?)
        };
        let nested = if unsigned.is_none() && output.is_some() {
            NestedSigned::checked(p, source, body)
        } else {
            None
        };
        let pair_eligible = output.is_some() && unsigned.is_none() && nested.is_none();
        let linear_pair = if pair_eligible { result::linear_pair(body) } else { None };
        let fork = if pair_eligible && linear_pair.is_none() { result::fork_pair(body) } else { None };
        let result_pair = linear_pair.or_else(|| fork.map(result::ForkPair::operands));
        let required_result_binds = if result_pair.is_some() { 2 } else { 1 };
        let mut scan = Scan {
            p, module: f.module, output, result_binds: 0, result_pair,
            fork_condition: fork.map(|plan| plan.condition),
            locals: vec![], lexical_bindings: vec![], result_while_step: None, plan: Plan::default(),
            unsigned, unsigned_checked: false, nested, nested_checked: false,
        };
        scan.block(source, body, RangeContext::Outside)?;
        // Not a worker reachability certificate. Exclude images with possible
        // task/callback dispatch rather than inferring provenance from a name.
        if scan.plan.writes.is_empty()
            || (output.is_some() && scan.result_binds != required_result_binds)
            || fork.is_some_and(|plan| !plan.owns_selected_slots(&scan.plan))
            || (unsigned.is_some() && !scan.unsigned_checked)
            || (nested.is_some() && !scan.nested_checked)
            || p.resolutions.iter().any(|r| matches!(r, Res::FnRef { .. })
                || matches!(r, Res::Builtin { name } if name.starts_with("Task.Launch")))
            || p.functions.values().any(|other| other.is_async || other.body.as_ref().is_some_and(spawns))
        {
            return None;
        }
        Some(Box::new(scan.plan))
    }

    pub(super) fn owns(&self, id: ExprId) -> bool {
        self.bindings.contains(&id)
    }
}

struct ResultWhileStep {
    declaration: ExprId,
    target: ExprId,
    checked: bool,
}

struct Scan<'a> {
    p: &'a CheckedProject,
    module: usize,
    output: Option<InlineSum>,
    result_binds: usize,
    result_pair: Option<[ExprId; 2]>,
    fork_condition: Option<ExprId>,
    locals: Vec<(&'a str, ExprId, bool)>,
    // Every checked binding is a barrier, including an inferred literal
    // whose initializer type is not the settled type of the local.
    lexical_bindings: Vec<(&'a str, Option<ExprId>, bool)>,
    result_while_step: Option<ResultWhileStep>,
    plan: Plan,
    unsigned: Option<UnsignedRange>,
    unsigned_checked: bool,
    nested: Option<NestedSigned>,
    nested_checked: bool,
}

impl<'a> Scan<'a> {
    fn ty(&self, e: &Expr) -> Option<&'a Type> {
        self.p.types.get(e.id as usize)
    }

    fn call<'b>(&'b self, e: &'b Expr) -> Option<Call<'b>> {
        Call::lower(e, self.p.resolutions.get(e.id as usize)?)
    }

    fn local(&self, e: &Expr) -> bool {
        matches!(e.kind, ExprKind::Ident(_))
            && matches!(self.p.resolutions.get(e.id as usize), Some(Res::None))
    }

    fn owner(&self, e: &Expr) -> Option<(ExprId, bool)> {
        let ExprKind::Ident(name) = &e.kind else { return None };
        let &(_, id, mutable) = self.locals.iter().rev().find(|(n, _, _)| *n == name.as_str())?;
        (self.local(e) && self.ty(e)? == self.p.types.get(id as usize)?).then_some((id, mutable))
    }

    fn method<'b>(&'b self, e: &'b Expr, expected: &str) -> Option<&'b Expr> {
        let c = self.call(e)?;
        match (c.target, c.arguments()) {
            (CallTarget::BuiltinMethod { name, receiver }, []) if name == expected => Some(receiver),
            _ => None,
        }
    }

    // No raw owner reads, erased arguments, calls into user code, or stores
    // through a different place. Even a discarded expression is checked.
    fn copied(&self, e: &Expr) -> bool {
        if !self.ty(e).is_some_and(scalar) {
            return false;
        }
        match &e.kind {
            ExprKind::Bool(_) | ExprKind::Int(_) => true,
            ExprKind::Ident(_) => self.local(e),
            ExprKind::Unary { expr, .. } => self.copied(expr),
            ExprKind::Binary { left, right, .. } => self.copied(left) && self.copied(right),
            ExprKind::Call { .. } => {
                self.method(e, "Get").is_some_and(|r| self.owner(r).is_some())
                    || self.method(e, "StrongCount").is_some_and(|r| {
                        self.local(r) && self.ty(r).is_some_and(weak)
                    })
            }
            _ => false,
        }
    }

    // Unlike the established copied proof, the loop guard and its counter
    // updates have no owner reads, user calls, or trapping arithmetic. Do
    // not infer purity from a value's scalar result alone.
    fn while_integer(&self, e: &Expr) -> bool {
        if !matches!(self.ty(e), Some(Type::Int(IntTy::I32 | IntTy::I64) | Type::LitInt(_))) {
            return false;
        }
        match &e.kind {
            ExprKind::Int(_) => true,
            ExprKind::Ident(_) => self.local(e),
            ExprKind::Binary { op: BinOp::Add | BinOp::Sub | BinOp::Mul, left, right } =>
                self.while_integer(left) && self.while_integer(right),
            _ => false,
        }
    }

    fn while_condition(&self, e: &Expr) -> bool {
        if self.ty(e) != Some(&Type::Bool) {
            return false;
        }
        match &e.kind {
            ExprKind::Bool(_) => true,
            ExprKind::Ident(_) => self.local(e),
            ExprKind::Unary { op: UnOp::Not, expr } => self.while_condition(expr),
            ExprKind::Binary { op: BinOp::And | BinOp::Or, left, right } =>
                self.while_condition(left) && self.while_condition(right),
            ExprKind::Binary { op: BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, left, right } =>
                self.while_integer(left) && self.while_integer(right),
            _ => false,
        }
    }

    fn while_scalar_slot(&self, e: &Expr) -> Option<ExprId> {
        let ExprKind::Ident(name) = &e.kind else { return None; };
        let &(_, Some(declaration), true) = self.lexical_bindings.iter().rev()
            .find(|(local, _, _)| *local == name.as_str())? else { return None; };
        let ty = self.ty(e)?;
        (matches!(ty, Type::Int(IntTy::I32 | IntTy::I64))
            && self.local(e) && self.p.types.get(declaration as usize) == Some(ty))
            .then_some(declaration)
    }

    fn while_scalar_update(&self, store: &Store) -> Option<ExprId> {
        let declaration = self.while_scalar_slot(&store.target)?;
        (matches!(store.destination(), Place::Local(_))
            && matches!(store.value_plan(), StoreValue::Set(_))
            && self.ty(&store.target) == Some(&store.ty)
            && self.ty(&store.rhs) == Some(&store.ty)
            && self.while_integer(&store.rhs))
            .then_some(declaration)
    }

    // Admit a closed scalar counter loop for the Result composition, not
    // arbitrary interleavings of return sites or a dynamic loop plan. The
    // final checked Set must rebind the same lexical counter after the one
    // direct propagation. Revalidate that association with the body scopes
    // active so a same-name local cannot satisfy the outer counter proof.
    fn checked_result_while_step(&self, condition: &Expr, body: &Body) -> Option<ResultWhileStep> {
        if self.result_pair.is_some() || self.result_binds != 0 || self.result_while_step.is_some()
            || body.instructions.iter().filter(|inst|
                matches!(&inst.op, Statement::PropagateResult { .. })).count() != 1
        {
            return None;
        }
        let ExprKind::Binary { op: BinOp::Lt, left, .. } = &condition.kind else { return None; };
        let declaration = self.while_scalar_slot(left)?;
        let Statement::Assign(step) = &body.instructions.last()?.op else { return None; };
        (self.while_scalar_update(step) == Some(declaration)).then_some(ResultWhileStep {
            declaration, target: step.target.id, checked: false,
        })
    }

    fn downgrade(&self, e: &Expr) -> bool {
        self.ty(e).is_some_and(weak)
            && self.method(e, "Downgrade").is_some_and(|r| self.owner(r).is_some())
    }

    fn fresh(&self, e: &Expr) -> bool {
        let Some(c) = self.call(e) else { return false };
        let [arg] = c.arguments() else { return false };
        // check_slot_expr can leave a literal unspecialized. Do not take
        // outer Arc<int64> coercion as evidence of the payload's own width.
        let signed64 = match self.ty(arg) {
            Some(Type::Int(IntTy::I64)) => true,
            Some(Type::LitInt(value)) => i32::try_from(*value).is_err(),
            _ => false,
        };
        signed64 && self.copied(arg) && matches!((self.ty(e), c.target),
            (Some(Type::Arc(_)), CallTarget::Builtin("Arc.New"))
            | (Some(Type::Rc(_)), CallTarget::Builtin("Rc.New")))
    }

    fn replace(&mut self, s: &Store) -> Option<()> {
        let (destination, mutable) = self.owner(&s.target)?;
        if !mutable || !strong(&s.ty) || !matches!(s.destination(), Place::Local(_))
            || !matches!(s.value_plan(), StoreValue::Set(_))
            || self.ty(&s.target)? != &s.ty || self.ty(&s.rhs)? != &s.ty
        {
            return None;
        }
        let clone_from = if self.fresh(&s.rhs) {
            None
        } else {
            let receiver = self.method(&s.rhs, "Clone")?;
            if self.ty(receiver)? != &s.ty { return None; }
            Some(self.owner(receiver)?.0)
        };
        let site = Replacement { destination, rhs: s.rhs.id, clone_from };
        self.plan.writes.insert(s.target.id, site).is_none().then_some(())
    }

    // The source retains mutability. Pair it with the executable lexical
    // region, including the checked suffix after any early transfer.
    fn block(&mut self, source: &'a SourceBlock, body: &'a Body, range: RangeContext) -> Option<()> {
        if source.stmts.len() != body.instructions.len() { return None; }
        let mark = self.locals.len();
        let lexical_mark = self.lexical_bindings.len();
        for (stmt, inst) in source.stmts.iter().zip(body.instructions.iter()) {
            match (stmt, &inst.op) {
                (Stmt::Let { name: n, mutable, init: e, .. }, Statement::Bind { name, init })
                    if n == name && e.id == init.id && !self.locals.iter().any(|(s, _, _)| *s == name.as_str()) =>
                {
                    if strong(self.ty(init)?) {
                        if !self.fresh(init) || !self.plan.bindings.insert(init.id) { return None; }
                        self.locals.push((name, init.id, *mutable));
                    } else if !(self.copied(init) || (!*mutable && self.downgrade(init))) {
                        return None;
                    }
                    self.lexical_bindings.push((name, Some(init.id), *mutable));
                }
                (Stmt::Let { name, mutable: false, init, .. },
                 Statement::PropagateResult { success, operand, plan }) if range != RangeContext::Unsupported =>
                {
                    let nested_site = match range {
                        RangeContext::NestedOuter(_) => return None,
                        RangeContext::NestedInner(id) => {
                            if !self.nested.is_some_and(|proof| proof.propagates(id, init, operand)) {
                                return None;
                            }
                            true
                        }
                        _ => false,
                    };
                    self.live_result_bind(init, name, success, operand, *plan, range)?;
                    self.lexical_bindings.push((name, Some(init.id), false));
                    self.nested_checked |= nested_site;
                }
                (Stmt::Assign { op: AssignOp::Set, target, value, .. }, Statement::Assign(s))
                    if target.id == s.target.id && value.id == s.rhs.id =>
                {
                    let local_scalar = if matches!(range, RangeContext::While(_)) {
                        self.while_scalar_update(s)
                    } else {
                        None
                    };
                    if let Some(declaration) = local_scalar {
                        if let Some(step) = self.result_while_step.as_mut() {
                            if step.target == s.target.id {
                                if step.declaration != declaration || self.result_binds != 1 || step.checked {
                                    return None;
                                }
                                step.checked = true;
                            }
                        }
                    } else {
                        self.replace(s)?;
                    }
                }
                (Stmt::Expr(ast), Statement::Evaluate(e)) if ast.id == e.id => {
                    let assertion = self.call(e)?.assertion().ok()??;
                    if !assertion.operands().all(|arg| self.copied(arg)) { return None; }
                }
                (Stmt::If { cond, then_block, else_block, .. }, Statement::Branch { condition, if_true, if_false })
                    if self.copied(condition) && else_block.is_some() == if_false.is_some()
                        && self.fork_condition.is_none_or(|site| site == condition.id && site == cond.id) =>
                {
                    self.block(then_block, if_true, range)?;
                    if let Some(other) = if_false { self.block(else_block.as_ref()?, other, range)?; }
                }
                (Stmt::While { cond, body: inner, .. }, Statement::While { id, condition, body })
                    if range == RangeContext::Outside
                        && cond.id == condition.id && self.while_condition(condition) =>
                {
                    if self.output.is_some() {
                        self.result_while_step = Some(self.checked_result_while_step(condition, body)?);
                    }
                    self.block(inner, body, RangeContext::While(*id))?;
                    if self.result_while_step.take().is_some_and(|step| !step.checked || self.result_binds != 1) {
                        return None;
                    }
                }
                (Stmt::For { var, start, end, body: inner, .. },
                 Statement::Range { id, binding, bounds, body })
                    if !matches!(range, RangeContext::While(_))
                        && var == binding && !self.locals.iter().any(|(s, _, _)| *s == binding.as_str()) =>
                {
                    // Use the paired checked operands, never an inferred width
                    // from the range variable name or its body consumers.
                    let integer = bounds.integer;
                    if start.id != bounds.start.id || end.id != bounds.end.id
                        || self.ty(start) != Some(&integer.ty())
                        || self.ty(end) != Some(&integer.ty())
                    {
                        return None;
                    }
                    let next = if range == RangeContext::Outside
                        && self.unsigned.is_some_and(|proof| proof.bounds(*id, bounds))
                    {
                        RangeContext::Unsigned(*id)
                    } else if self.copied(&bounds.start) && self.copied(&bounds.end) {
                        self.nested.and_then(|proof| proof.enter(range, *id, bounds))
                            .unwrap_or_else(|| range.enter(integer))
                    } else {
                        return None;
                    };
                    // This proof owns a distinct live row in the outer iteration.
                    // Do not broaden the single-loop proof by wrapping it in
                    // an otherwise ownerless outer range.
                    if matches!(next, RangeContext::NestedInner(_)) && self.locals.len() == mark {
                        return None;
                    }
                    let induction = self.lexical_bindings.len();
                    self.lexical_bindings.push((binding, None, false));
                    self.block(inner, body, next)?;
                    self.lexical_bindings.truncate(induction);
                }
                (Stmt::Block(inner), Statement::Scope(child)) => self.block(inner, child, range)?,
                (Stmt::Return { value: Some(ast), .. }, Statement::Return(Some(e)))
                    if ast.id == e.id && self.return_value(e) => {}
                (Stmt::Return { value: None, .. }, Statement::Return(None)) => {}
                (Stmt::Break(_), Statement::Jump(jump @ Jump::Break(_)))
                | (Stmt::Continue(_), Statement::Jump(jump @ Jump::Continue(_))) => {
                    if let RangeContext::NestedOuter(id) | RangeContext::NestedInner(id)
                        | RangeContext::While(id) = range
                    {
                        if jump.loop_id() != id { return None; }
                    }
                }
                _ => return None,
            }
        }
        self.locals.truncate(mark);
        self.lexical_bindings.truncate(lexical_mark);
        Some(())
    }
}

const BAD: &str = "AOT does not support ownership reassignment";

impl FnState {
    fn active_strong(&self, e: &Expr, ty: &Type, id: ExprId) -> Result<Variable, String> {
        let ExprKind::Ident(name) = &e.kind else { return Err(BAD.into()) };
        let var = self.lookup(name).ok_or(BAD)?;
        if self.lookup_type(name).as_ref() != Some(ty) || !self.drops.iter().any(|d| {
            matches!(d, Cleanup::LocalStrong { declaration, variable }
                if *declaration == id && *variable == var)
        }) {
            return Err(BAD.into());
        }
        Ok(var)
    }
}

impl AotCompiler<'_> {
    pub(super) fn bind_local_strong(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        name: &str,
        init: &Expr,
    ) -> Result<(), String> {
        let ty = self.expr_type(init.id)?;
        if !strong(&ty) { return Err(BAD.into()); }
        let value = self.expr(builder, state, init)?;
        if builder.func.dfg.value_type(value) != types::I64 { return Err(BAD.into()); }
        let variable = state.bind_typed(builder, name, ClTy::I64, ty);
        builder.def_var(variable, value);
        state.drops.push(Cleanup::LocalStrong { declaration: init.id, variable });
        Ok(())
    }

    pub(super) fn replace_local_strong(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        s: &Store,
    ) -> Result<(), String> {
        let site = *state.local_strong.as_ref()
            .and_then(|plan| plan.writes.get(&s.target.id)).ok_or(BAD)?;
        if s.rhs.id != site.rhs || !matches!(s.destination(), Place::Local(_))
            || !matches!(s.value_plan(), StoreValue::Set(_))
            || !strong(&s.ty) || self.expr_type(s.rhs.id)? != s.ty
        {
            return Err(BAD.into());
        }
        let slot = state.active_strong(&s.target, &s.ty, site.destination)?;
        let call = self.call_plan(&s.rhs)?;
        match (site.clone_from, &s.ty, call.target, call.arguments()) {
            (Some(id), _, CallTarget::BuiltinMethod { name: "Clone", receiver }, []) => {
                state.active_strong(receiver, &s.ty, id)?;
            }
            (None, Type::Arc(_), CallTarget::Builtin("Arc.New"), [_])
            | (None, Type::Rc(_), CallTarget::Builtin("Rc.New"), [_]) => {}
            _ => return Err(BAD.into()),
        }
        // Both builtin calls return an owned word. A Clone may even point
        // at the same allocation; acquire it before dropping the old owner.
        let next = self.expr(builder, state, &s.rhs)?;
        if builder.func.dfg.value_type(next) != types::I64 { return Err(BAD.into()); }
        let previous = builder.use_var(slot);
        builder.def_var(slot, next);
        self.own(builder, 222, previous, None);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::in_memory_build;

    fn plan(build: &Build, key: &str) -> Option<Box<Plan>> {
        let p = build.program.as_ref();
        let f = &p.functions[key];
        Plan::checked(p, f, executable_body(p, f).unwrap().unwrap())
    }

    #[test]
    fn declared_places_stay_distinct_across_branches_and_range() {
        let build = in_memory_build(include_str!(
            "../../../tests/F2LocalStrongReplacement.test.wang"
        ));
        let branch = plan(&build, "m0::branch").unwrap();
        assert_eq!(branch.bindings.len(), 2);
        assert_eq!(branch.writes.len(), 5);
        let targets: HashSet<_> = branch.writes.values().map(|s| s.destination).collect();
        assert_eq!(targets.len(), 1);
        assert!(branch.writes.values().any(|s| s.clone_from == Some(s.destination)));
        let rotate = plan(&build, "m0::rotate").unwrap();
        assert_eq!(rotate.bindings.len(), 4);
        let destinations: HashSet<_> = rotate.writes.values().map(|s| s.destination).collect();
        let sources: HashSet<_> = rotate.writes.values().filter_map(|s| s.clone_from).collect();
        assert_eq!((rotate.writes.len(), destinations.len(), sources.len()), (3, 3, 1));
        assert!(sources.is_disjoint(&destinations));
    }

    #[test]
    fn unowned_or_indirect_sites_do_not_earn_a_plan() {
        // All are checked sources; none is executed or emitted.
        for source in [
            "fn f() { var x = Arc.New(4000000000); x = x; }",
            "fn f() { let a = Rc.New(4000000000); var x = Rc.New(5000000000); x = a; }",
            "fn f() { var x = Rc.New(4000000000); let y = x; x = Rc.New(5000000000); }",
            "fn f(a: Arc<int64>) { var x = Arc.New(4000000000); x = a.Clone(); }",
            "fn f() { var x = Arc.New(1); x = Arc.New(2); }",
            "fn make() -> Rc<int64> { return Rc.New(5000000000); }
             fn f() { var x = Rc.New(4000000000); x = make(); }",
            "fn f() -> Arc<int64> { var x = Arc.New(4000000000); x = Arc.New(5000000000); return x; }",
        ] {
            let build = in_memory_build(&format!("{source} fn main() {{}}"));
            assert!(plan(&build, "m0::f").is_none(), "{source}");
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn checked_while_owner_replacement_releases_each_live_lexical_slot() {
        let source = r#"
            fn rotate(limit: int64, mode: int64) -> Weak<int64> {
                let seed = Rc.New(4000000000);
                let watched = seed.Downgrade();
                var current = Arc.New(5000000000);
                let zero: int64 = 0;
                let one: int64 = 1;
                let two: int64 = 2;
                var turn: int64 = zero;
                while (turn < limit) {
                    let replaced = current.Downgrade();
                    current = Arc.New(current.Get() + one);
                    AssertEq(replaced.StrongCount(), 0);
                    var scratch = Rc.New(6000000000);
                    let retired = scratch.Downgrade();
                    AssertEq(watched.StrongCount(), 1);
                    scratch = seed.Clone();
                    AssertEq(retired.StrongCount(), 0);
                    AssertEq(watched.StrongCount(), 2);
                    turn = turn + one;
                    if (turn == one) { continue; }
                    if (mode == one) { break; }
                    if (mode == two) { return scratch.Downgrade(); }
                }
                AssertEq(watched.StrongCount(), 1);
                return current.Downgrade();
            }
            fn expired(observer: Weak<int64>) {
                AssertEq(observer.StrongCount(), 0);
            }
            fn main() {
                expired(rotate(0, 0));
                expired(rotate(2, 0));
                expired(rotate(3, 1));
                expired(rotate(3, 2));
                Io.Println("while-owner cleanup");
            }
        "#;
        let build = in_memory_build(source);
        let proved = plan(&build, "m0::rotate").expect("exact checked owner loop");
        assert_eq!(proved.bindings.len(), 3);
        assert_eq!(proved.writes.len(), 2, "scalar counter is not an owner slot");
        assert_eq!(proved.writes.values().filter(|write| write.clone_from.is_some()).count(), 1);
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let (object, thunks, _, _) = compiler.compile().unwrap();
        assert!(!object.is_empty());
        assert!(thunks.is_empty());

        let mut vm = wang_core::Vm::new(wang_core::BufferHost::new());
        vm.load(build.program.clone(), false).unwrap();
        assert_eq!(vm.run().unwrap(), 0);
        assert_eq!(vm.host().out, "while-owner cleanup\n");

        // These are checked, but neither a call-shaped guard nor a nested
        // owner loop can use this proof. Do not execute the negative cases.
        for source in [
            "fn gate(n: int64) -> bool { return n > 0; }
             fn f(n: int64) {
                 var live = Rc.New(4000000000);
                 while (gate(n)) { live = Rc.New(5000000000); break; }
             }",
            "fn f(enabled: bool) {
                 var live = Rc.New(4000000000);
                 while (enabled) {
                     while (enabled) { live = Rc.New(5000000000); break; }
                     break;
                 }
             }",
        ] {
            let build = in_memory_build(&format!("{source} fn main() {{}}"));
            assert!(plan(&build, "m0::f").is_none(), "{source}");
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn clone_is_acquired_before_old_drop_and_exit_uses_the_live_slot() {
        use cranelift_codegen::ir::{ExternalName, InstructionData, Opcode, ValueDef};

        let build = in_memory_build(r#"
            fn main() {
                let peer = Arc.New(4000000000);
                var live = Arc.New(5000000000);
                live = peer.Clone();
            }
        "#);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let f = compiler.program.functions["m0::main"].clone();
        let (id, sig) = compiler.funcs["m0::main"].clone();
        let mut body = cranelift_codegen::ir::Function::with_name_signature(
            UserFuncName::user(0, id.as_u32()), sig,
        );
        let mut context = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut body, &mut context);
        compiler.compile_function_body(&mut builder, &mut FnState::new(), &f, None).unwrap();
        builder.seal_all_blocks();
        builder.finalize(compiler.module.target_config());

        let own = match compiler.runtime.own_call {
            RuntimeId::Slot(slot) => compiler.runtime.imports[slot].bound.unwrap(),
            RuntimeId::Bound(id) => id,
        };
        let mut calls = Vec::new();
        for inst in body.layout.blocks().flat_map(|b| body.layout.block_insts(b)) {
            let InstructionData::Call { func_ref, .. } = &body.dfg.insts[inst] else { continue };
            let ExternalName::User(name) = &body.dfg.ext_funcs[*func_ref].name else { continue };
            if body.params.user_named_funcs()[*name].index != own.as_u32() { continue; }
            let args = body.dfg.inst_args(inst);
            let ValueDef::Result(def, _) = body.dfg.value_def(args[0]) else { panic!("missing op") };
            let InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } = body.dfg.insts[def]
                else { panic!("nonconstant ownership op") };
            calls.push((imm.bits(), args[1], body.dfg.inst_results(inst)[0]));
        }
        let operations: Vec<_> = calls.iter().map(|call| call.0).collect();
        assert_eq!(operations, [220, 220, 221, 222, 222, 222]);
        assert_eq!(calls[2].1, calls[0].2); // retain peer
        assert_eq!(calls[3].1, calls[1].2); // replace old live
        assert_eq!(calls[4].1, calls[2].2); // exit: new live
        assert_eq!(calls[5].1, calls[0].2); // exit: peer
    }
}
