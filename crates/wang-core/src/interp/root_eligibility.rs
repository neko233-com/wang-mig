//! An eligibility proof, not a root owner or an effect policy. Never persisted.
//! A future caller must independently establish a fresh non-watch CLI run
//! with the real StdHost, no mocks/reentry, and the currently loaded project.

use std::collections::HashSet;

use crate::ast::{Expr, ExprId, ExprKind, StrSeg};
use crate::checker::{CheckedProject, FnDef, Res};
use crate::ir::{executable_body, Body, Call, CallTarget, ConstructorPlan, FieldPlan, Inputs, Statement};
use crate::types::IntTy;
use crate::Type;

const MAX_DEPTH: usize = 96;
const MAX_NODES: usize = 32_768;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Mode {
    // Both actual cold initialization and synchronous helpers of a frame
    // have no propagated ordinary authority. Neither may create Task work.
    NoProducer,
    Root,
    Worker,
    Frame(Option<ExprId>),
}

impl Mode {
    fn admits_ordinary(self) -> bool {
        matches!(self, Self::Root | Self::Worker)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Declined {
    Identity,
    Budget,
    Detached,
    Reentry,
    Opaque,
    UnownedProducer,
}

type Proof = Result<(), Declined>;

pub(super) struct Eligibility<'p> {
    project: &'p CheckedProject,
    entry: &'p FnDef,
}

impl<'p> Eligibility<'p> {
    pub(super) fn prove(project: &'p CheckedProject) -> Result<Self, Declined> {
        Self::prove_with(project, false, #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))] None)
    }

    pub(super) fn prove_deadline(project: &'p CheckedProject) -> Result<Self, Declined> {
        Self::prove_with(project, true, #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))] None)
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(super) fn prove_linked(project: &'p CheckedProject, proof: &crate::ir::CheckedLinkedI32Root<'p>)
        -> Result<Self, Declined>
    {
        if !proof.matches(project) { return Err(Declined::Identity); }
        Self::prove_with(project, false, Some(LinkedEdge {
            launch: proof.root.original_sites()[0], parent: proof.root.worker(),
            child: proof.child.worker(), returned: proof.returned,
        }))
    }

    fn prove_with(project: &'p CheckedProject, staged_deadline: bool,
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))] linked: Option<LinkedEdge<'p>>,
    ) -> Result<Self, Declined> {
        let key = project.main_key().ok_or(Declined::Identity)?;
        let entry = project.functions.get(&key).ok_or(Declined::Identity)?;
        if entry.module != project.entry || entry.name != "main" {
            return Err(Declined::Identity);
        }
        match entry.params.as_slice() {
            [] => {}
            [(_, Type::Array(element))] if **element == Type::Str => {}
            _ => return Err(Declined::Identity),
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        let helper_calls = if project.has_typed_helpers() {
            if staged_deadline { return Err(Declined::Identity); }
            let window = crate::ir::CheckedTypedHelperCall::checked(project).ok_or(Declined::Identity)?;
            window.calls.iter().map(|call| {
                let target = window.plans.get(call.owner).ok_or(Declined::Identity)?.0;
                Ok((call.original as *const Expr as usize, target as *const FnDef as usize))
            }).collect::<Result<HashSet<_>, Declined>>()?
        } else { HashSet::new() };
        let mut pass = Pass {
            project, remaining: MAX_NODES, seen: HashSet::new(),
            staged_deadline,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            helper_calls,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            linked,
        };
        // These are the actual cold initializer expressions, also used by
        // fresh ordinary worker VMs before they receive their authority.
        for global in project.globals_in_initialization_order() {
            if let Some(init) = &global.init {
                pass.expr(init, Mode::NoProducer, 0)?;
            }
        }
        pass.function(entry, Mode::Root, 0)?;
        Ok(Self { project, entry })
    }

    pub(super) fn matches(&self, project: &CheckedProject, entry: &FnDef) -> bool {
        std::ptr::eq(self.project, project) && std::ptr::eq(self.entry, entry)
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
struct LinkedEdge<'p> {
    launch: &'p Expr,
    parent: &'p FnDef,
    child: &'p FnDef,
    returned: &'p Expr,
}

struct Pass<'p> {
    project: &'p CheckedProject,
    remaining: usize,
    seen: HashSet<(&'p str, Mode)>,
    staged_deadline: bool,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    helper_calls: HashSet<(usize, usize)>,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    linked: Option<LinkedEdge<'p>>,
}

impl<'p> Pass<'p> {
    fn step(&mut self, depth: usize) -> Proof {
        if depth >= MAX_DEPTH {
            return Err(Declined::Budget);
        }
        self.remaining = self.remaining.checked_sub(1).ok_or(Declined::Budget)?;
        Ok(())
    }

    fn named(&self, module: usize, name: &str, argc: usize) -> Result<&'p FnDef, Declined> {
        let key = format!("m{module}::{name}");
        self.project.functions.get(&key).filter(|f| {
            f.key == key && f.module == module && f.name == name && f.params.len() == argc
        }).ok_or(Declined::Identity)
    }

    fn function(&mut self, f: &'p FnDef, mode: Mode, depth: usize) -> Proof {
        self.step(depth)?;
        if f.is_extern {
            return Err(Declined::Opaque);
        }
        if f.is_async != matches!(mode, Mode::Frame(_)) || f.is_specialization_template()
            || !f.type_params.is_empty() || f.generic_instance.is_some()
        {
            return Err(Declined::Opaque);
        }
        if self.seen.insert((&f.key, mode)) {
            let body = executable_body(self.project, f).ok().flatten().ok_or(Declined::Identity)?;
            self.body(body, mode, depth + 1)?;
        }
        Ok(())
    }

    fn body(&mut self, body: &Body, mode: Mode, depth: usize) -> Proof {
        for instruction in body.executable_prefix() {
            self.step(depth)?;
            let next = depth + 1;
            match &instruction.op {
                Statement::Bind { init, .. } | Statement::Evaluate(init)
                | Statement::PropagateResult { operand: init, .. } => self.expr(init, mode, next)?,
                Statement::Assign(store) => {
                    for operand in store.operands() {
                        self.expr(operand, mode, next)?;
                    }
                }
                Statement::Spawn(_) => return Err(Declined::Detached),
                Statement::Scope(body) => self.body(body, mode, next)?,
                Statement::Branch { condition, if_true, if_false } => {
                    self.expr(condition, mode, next)?;
                    self.body(if_true, mode, next)?;
                    if let Some(body) = if_false {
                        self.body(body, mode, next)?;
                    }
                }
                Statement::While { condition, body, .. } => {
                    self.expr(condition, mode, next)?;
                    self.body(body, mode, next)?;
                }
                Statement::Range { bounds, body, .. } => {
                    self.expr(&bounds.start, mode, next)?;
                    self.expr(&bounds.end, mode, next)?;
                    self.body(body, mode, next)?;
                }
                Statement::Return(Some(value)) => self.expr(value, mode, next)?,
                Statement::Jump(_) | Statement::Return(None) => {}
            }
        }
        Ok(())
    }

    // Walk potentially evaluated operands. Do not interpret values or predict
    // branch outcomes. Unknown effects decline only this eligibility proof.
    fn expr(&mut self, expression: &Expr, mode: Mode, depth: usize) -> Proof {
        self.step(depth)?;
        let next = depth + 1;
        if self.project.uses_typed_tasks() && mode == Mode::Root {
            if let Some(plan) = self.project.typed_task_launch(expression) {
                let ExprKind::Call { args, .. } = &expression.kind else { return Err(Declined::Identity); };
                let [_, capture] = args.as_slice() else { return Err(Declined::Identity); };
                let worker = self.project.functions.get(&plan.worker).ok_or(Declined::Identity)?;
                self.expr(capture, Mode::NoProducer, next)?;
                if self.staged_deadline {
                    return plan.deadline_proof(self.project).map(|_| ()).ok_or(Declined::Identity);
                }
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                if let Some(edge) = &self.linked {
                    if !std::ptr::eq(edge.launch, expression) || !std::ptr::eq(edge.parent, worker) {
                        return Err(Declined::Identity);
                    }
                    let (child, returned) = (edge.child, edge.returned);
                    self.function(child, Mode::Frame(None), next)?;
                    return self.expr(returned, Mode::NoProducer, next);
                }
                return self.function(worker, Mode::Frame(None), next);
            }
            if self.project.typed_task_await(expression).is_some() {
                return Ok(());
            }
            if self.project.typed_task_join_all.as_ref().is_some_and(|row| row.binds(self.project, expression)) {
                return if self.staged_deadline { Err(Declined::Identity) } else { Ok(()) };
            }
        }
        let resolution = self.project.resolutions.get(expression.id as usize).ok_or(Declined::Identity)?;
        match &expression.kind {
            ExprKind::Call { .. } => self.call(expression, mode, next),
            ExprKind::Int(_) | ExprKind::WideInt(_) | ExprKind::Float(_) | ExprKind::Bool(_)
            | ExprKind::BytesLit(_) | ExprKind::Ident(_) | ExprKind::EnumVariant { .. } => Ok(()),
            ExprKind::Str(parts) => {
                for part in parts {
                    if let StrSeg::Expr(expr) = part {
                        self.expr(expr, mode, next)?;
                    }
                }
                Ok(())
            }
            ExprKind::Unary { expr, .. } | ExprKind::Cast { expr, .. } => self.expr(expr, mode, next),
            ExprKind::Binary { left, right, .. } | ExprKind::Range { start: left, end: right }
            | ExprKind::Index { base: left, index: right } => {
                self.expr(left, mode, next)?;
                self.expr(right, mode, next)
            }
            ExprKind::Await(_) => match resolution {
                Res::Compute { op } => match op.bind(expression) {
                    Ok(Inputs::AwaitTaskJoin(operand)) => self.expr(operand.task, mode, next),
                    _ => Err(Declined::Opaque),
                },
                _ => Err(Declined::Identity),
            },
            ExprKind::Field { .. } => match FieldPlan::lower(self.project, expression) {
                Ok(FieldPlan::Instance(member)) => self.expr(member.receiver, mode, next),
                Ok(FieldPlan::EnumConstant { .. } | FieldPlan::Global { .. }) => Ok(()),
                Err(_) => Err(Declined::Identity),
            },
            ExprKind::Array(items) => {
                for item in items {
                    self.expr(item, mode, next)?;
                }
                Ok(())
            }
            ExprKind::StructLit { .. } => {
                let plan = ConstructorPlan::lower(self.project, expression).map_err(|_| Declined::Identity)?;
                for field in plan.initializers() {
                    self.expr(field.map_err(|_| Declined::Identity)?.expression, mode, next)?;
                }
                Ok(())
            }
            ExprKind::Match { subject, arms } => {
                self.expr(subject, mode, next)?;
                for arm in arms {
                    let mut patterns = Ok(());
                    arm.pattern.visit(&mut |expr| {
                        patterns = patterns.and_then(|()| self.expr(expr, mode, next));
                    });
                    patterns?;
                    if let Some(guard) = &arm.guard {
                        self.expr(guard, mode, next)?;
                    }
                    self.expr(&arm.result, mode, next)?;
                }
                Ok(())
            }
        }
    }

    fn call(&mut self, source: &Expr, mode: Mode, depth: usize) -> Proof {
        let call = self.project.resolutions.get(source.id as usize)
            .and_then(|res| Call::lower(source, res))
            .ok_or(Declined::Opaque)?;
        for operand in call.operands() {
            self.expr(operand, mode, depth)?;
        }
        let inline = if mode.admits_ordinary() { mode } else { Mode::NoProducer };
        match call.target {
            CallTarget::Function { module, name, is_extern: false }
            | CallTarget::Extension { module, name, .. } => {
                let target = self.named(module, name, call.operands().count())?;
                #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                if self.project.typed_helper_keys().any(|key| key == target.key.as_str())
                    && (mode != Mode::Root || !self.helper_calls.contains(&(
                        source as *const Expr as usize, target as *const FnDef as usize)))
                {
                    return Err(Declined::Reentry);
                }
                self.function(target, inline, depth)
            }
            CallTarget::ResultCombinator { callback_module, callback_name, .. } => {
                let target = self.named(callback_module, callback_name, 1)?;
                self.function(target, inline, depth)
            }
            CallTarget::Builtin(name) => self.builtin(name, source, call.arguments(), mode, depth),
            CallTarget::BuiltinMethod { name, receiver } => {
                let ty = self.project.types.get(receiver.id as usize).ok_or(Declined::Identity)?;
                if known_leaf_method(ty, name) { Ok(()) } else { Err(Declined::Opaque) }
            }
            CallTarget::IntegerShift(_) | CallTarget::Simd(_)
            | CallTarget::PayloadCase(_) | CallTarget::InlineSum { .. } => Ok(()),
            // Reuse no assumed dynamic targets or host-backed call summaries.
            CallTarget::Function { is_extern: true, .. } | CallTarget::UserMethod { .. }
            | CallTarget::InterfaceMethod { .. } | CallTarget::ReadWindow { .. }
            | CallTarget::WriteWindow { .. } | CallTarget::Fma32 => Err(Declined::Opaque),
        }
    }

    fn builtin(&mut self, name: &str, source: &Expr, args: &[Expr], mode: Mode, depth: usize) -> Proof {
        if self.project.uses_typed_tasks() && name.starts_with("Task.") {
            return Err(Declined::UnownedProducer);
        }
        match name {
            "Http.Serve" => Err(Declined::Reentry),
            "Time.SleepMs" => {
                let [ms] = args else { return Err(Declined::Identity); };
                if mode != Mode::Worker {
                    return Err(Declined::Opaque);
                }
                // Call::lower resolved the builtin and all actual operands
                // have already passed the same effect walk. SleepMs settles
                // its argument (including literals) to checked signed i32.
                if self.project.types.get(ms.id as usize) != Some(&Type::Int(IntTy::I32))
                    || self.project.types.get(source.id as usize) != Some(&Type::Void)
                {
                    return Err(Declined::Identity);
                }
                Ok(())
            }
            "Task.AfterMs" => match (mode, args) {
                (Mode::Root | Mode::Worker, [_]) => Ok(()),
                (Mode::Frame(Some(site)), [_]) if site == source.id => Ok(()),
                _ => Err(Declined::UnownedProducer),
            },
            "Task.Launch" | "Task.LaunchScoped" | "Task.LaunchWith"
            | "Task.LaunchFallible" | "Task.LaunchResumable" => {
                if !mode.admits_ordinary() {
                    return Err(Declined::UnownedProducer);
                }
                let target_index = usize::from(name == "Task.LaunchWith");
                let [target, captured @ ..] = args.get(target_index..).ok_or(Declined::Identity)? else {
                    return Err(Declined::Identity);
                };
                let Some(Res::FnRef { module, name: worker }) =
                    self.project.resolutions.get(target.id as usize)
                else { return Err(Declined::Opaque) };
                if !matches!(&target.kind, ExprKind::Ident(_)) {
                    return Err(Declined::Opaque);
                }
                let f = self.named(*module, worker, captured.len())?;
                if self.project.checked_task_leaf(source.id).is_some()
                    && !self.project.checked_task_leaf_call(source.id, name, args)
                        .is_some_and(|(key, _)| f.key == key)
                {
                    return Err(Declined::Identity);
                }
                if name == "Task.LaunchResumable" {
                    let plan = self.project.continuation(&f.key).filter(|plan| {
                        plan.slots.len() == captured.len() && !plan.sites.is_empty()
                    }).ok_or(Declined::Identity)?;
                    let producer = if let Some(start) = &plan.deadline_start {
                        let body = executable_body(self.project, f).ok().flatten().ok_or(Declined::Identity)?;
                        start.delay(body).ok_or(Declined::Identity)?;
                        if !matches!(self.project.resolutions.get(start.producer as usize),
                            Some(Res::Builtin { name }) if name == "Task.AfterMs")
                        {
                            return Err(Declined::Identity);
                        }
                        Some(start.producer)
                    } else {
                        None
                    };
                    self.function(f, Mode::Frame(producer), depth)
                } else {
                    self.function(f, Mode::Worker, depth)
                }
            }
            // Canonical VM operations known not to enter another Wang body or
            // admit work. This is neither a checker rule nor a no-block proof.
            "Assert" | "AssertEq" | "AssertNe" | "Panic" | "Io.Print" | "Io.Println"
            | "Time.NowMs" | "Cancel.Token" | "Arc.New" | "Channel.Create"
            | "Channel.Buffered" | "Channel.Rendezvous" | "Channel.Unlimited" | "Channel.Select"
            | "Task.Join" | "Task.IsDone" | "Task.IsCancelled" | "Task.DeadlineFailureCode" => Ok(()),
            _ => Err(Declined::Opaque),
        }
    }
}

fn known_leaf_method(receiver: &Type, name: &str) -> bool {
    match receiver {
        Type::Task => matches!(name, "Join" | "Await" | "IsDone" | "IsCompleted" | "IsFailed" | "IsCancelled"),
        Type::Channel(element) if name == "TryReceiveOption" =>
            crate::ir::ChannelTransferOp::TryReceiveOption.supports_element(element),
        Type::Channel(_) => matches!(name,
            "Send" | "SendBlocking" | "TrySend" | "Receive" | "Recv" | "TryReceive" | "TryRecv"
            | "ReceiveOr" | "Len" | "Size" | "Capacity" | "IsClosed" | "IsClosedForSend"
            | "IsClosedForReceive" | "Close"),
        Type::Arc(_) => matches!(name, "Get" | "Clone" | "StrongCount"),
        Type::Cancellation => matches!(name, "IsCancelled" | "ThrowIfCancelled"),
        _ => false,
    }
}

// Called only for the checked `Statement::Evaluate` of the active fresh
// root. A worker reloads the whole project after enter_task, so check the
// graph's global set, not just the body or its own module.
pub(super) fn discarded_task_target<'e>(project: &CheckedProject, call: &'e Expr) -> Option<&'e Expr> {
    if !project.globals.is_empty() || project.types.get(call.id as usize) != Some(&Type::Task)
        || project.checked_task_leaf(call.id).is_some()
    {
        return None;
    }
    let ExprKind::Call { args, .. } = &call.kind else { return None };
    let [target] = args.as_slice() else { return None };
    let plan = Call::lower(call, project.resolutions.get(call.id as usize)?)?;
    if !matches!(plan.target, CallTarget::Builtin("Task.Launch"))
        || !matches!(plan.arguments(), [exact] if std::ptr::eq(exact, target))
    {
        return None;
    }
    let ExprKind::Ident(ident) = &target.kind else { return None };
    let Res::FnRef { module, name } = project.resolutions.get(target.id as usize)? else { return None };
    if ident != name {
        return None;
    }
    let key = format!("m{module}::{name}");
    let function = project.functions.get(&key)?;
    if function.key != key || function.module != *module || function.name != *name
        || !function.params.is_empty() || function.ret != Type::Void || function.is_async
        || function.is_extern || function.is_specialization_template()
        || !function.type_params.is_empty() || function.generic_instance.is_some()
    {
        return None;
    }
    let body = executable_body(project, function).ok().flatten()?;
    // Deliberately accept only an empty body / bare void return, even
    // checking unreachable instructions. No host call, nested producer,
    // dynamic target, resource-bearing local or re-entry can see its ID.
    body.instructions.iter().all(|ins| matches!(&ins.op, Statement::Return(None))).then_some(target)
}

#[cfg(test)]
mod tests;
