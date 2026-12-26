//! A cold initializer must not read a required-initializer global before its
//! own initializer has finished. Follow resolved synchronous Wang edges;
//! a reachable opaque Wang call is not a proof of readiness. Detached bodies
//! and raw host/FFI contracts are outside this scan.

use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

mod call_effects;
mod fresh_arguments;
mod local_interfaces;
mod match_paths;
mod root_proof;
use call_effects::{immutable_callbacks, CallEffect, Callback, ImmutableCallbacks, Invocation};
use local_interfaces::{Candidates, Locals, Sites};
use match_paths::{checked_bool, ArmPath, MatchPaths};
use root_proof::RootProof;

use crate::ast::{BinOp, Block, Expr, ExprId, ExprKind, MatchPattern, Stmt, StrSeg, UnOp};
use crate::ir::{
    executable_body, Body, Call, CallTarget, ConstructorPlan, Place, ResultSuccess, Statement,
    StoreValue,
};
use crate::source::{Diagnostic, Span};
use crate::types::Type;

use super::{CheckedProject, FnDef, GlobalDef, Res, StructDef};

pub(super) fn requires_initializer(ty: &Type) -> bool {
    matches!(
        ty,
        // An erased slot has no initial value of its own. This is not recursive:
        // an empty collection of dynamic elements is already a valid value.
        Type::Any
            // A function global needs a value even when it is only copied.
            | Type::Fn(..)
            | Type::Enum(_)
            | Type::Struct(_)
            | Type::MemView
            // The raw FFI pointer can be explicitly null (Ptr.Null), but
            // an untouched slot is not a typed pointer value in the VM.
            | Type::Ptr
            | Type::Channel(_)
            | Type::Task
            | Type::Cancellation
            | Type::Rc(_)
            | Type::Arc(_)
            | Type::Weak(_)
            | Type::Arena
            | Type::ArenaRef(_)
    )
}

pub(super) fn check(project: &CheckedProject) -> Vec<Diagnostic> {
    if !project
        .globals
        .values()
        .any(|g| requires_initializer(&g.ty))
    {
        return vec![];
    }
    let ranks: HashMap<_, _> = project
        .globals_in_initialization_order()
        .enumerate()
        .map(|(rank, global)| (global.key.as_str(), rank))
        .collect();
    let classes = immutable_classes(project);
    let callback_globals = immutable_callbacks(project);
    let mut diagnostics = Vec::new();
    let mut functions = HashMap::new();
    let mut passive_prefix = !project.interfaces.is_empty();
    let mut prefix = root_proof::Prefix::new(project, &ranks);
    let mut required = project.globals_in_initialization_order().enumerate()
        .filter(|(_, slot)| requires_initializer(&slot.ty)).peekable();
    for (rank, global) in project.globals_in_initialization_order().enumerate() {
        while required.peek().is_some_and(|(index, _)| *index < rank) {
            required.next();
        }
        // Once every required slot is ready, the initializer ordering rule
        // cannot reject later operations, including opaque or default reads.
        let Some(&(_, unavailable)) = required.peek() else { break };
        passive_prefix &= !global.hot;
        let (completed, exact) = match prefix.advance_proof(global, rank) {
            RootProof::Completed => (true, None),
            RootProof::Blocked(witness) => (false, Some(witness)),
            RootProof::Unproven => (false, None),
        };
        let Some(init) = &global.init else { continue };
        let mut scan = Scan::new(project, &classes, &callback_globals, &[]);
        scan.expr(init);
        let adjacent = if passive_prefix && !passive_initializer(project, init) {
            // Only the first non-passive root may have this one extra edge.
            // Keep the helper first (including the slot's own readiness read)
            // and never add the assigned class to reusable function facts.
            passive_prefix = false;
            let proof = adjacent_method(project, init);
            if let Some(proof) = proof {
                let call = Invocation::direct(proof.method, Vec::new());
                scan.facts.calls.push((call, init.span));
            }
            proof
        } else {
            None
        };
        let blocked = |read: &&Read<'_>| ranks[read.global.key.as_str()] >= rank;
        let mut failure = scan
            .facts
            .reads
            .iter()
            .find(blocked)
            .map(|read| (*read, read.span, None));
        let mut unknown = scan.facts.opaque.first().map(|site| (*site, site.span, None));
        if failure.is_none() {
            // Each context comes directly from one checked call site. A
            // parameter forwarded to another function never creates a new
            // receiver proof, so recursion cannot grow the context space.
            let mut queue: VecDeque<_> = scan.facts.calls.into_iter().map(|(call, root_span)| {
                let proven_site = adjacent
                    .filter(|proof| proof.helper.key == call.function.key && root_span == init.span)
                    .map(|proof| proof.site);
                (call, root_span, proven_site)
            }).collect();
            let mut visited = HashSet::new();
            while let Some((call, root_span, proven_site)) = queue.pop_front() {
                if call.ready_callback.is_some_and(|slot| ranks[slot.key.as_str()] >= rank) {
                    // The operand read reports the premature slot. Do not
                    // invent a callback invocation before it has a value.
                    continue;
                }
                let function = call.function;
                let key = (function.key.as_str(), call.receivers);
                if !visited.insert((key.clone(), proven_site)) {
                    continue;
                }
                let facts = functions.entry(key).or_insert_with_key(|(_, receivers)| {
                    let mut scan = Scan::new(project, &classes, &callback_globals, receivers);
                    if let (Some(source), Ok(Some(body))) =
                        (&function.body, executable_body(project, function))
                    {
                        scan.index_callback_lets(source);
                        scan.local_sites = local_interfaces::prove(project, &classes, body);
                        scan.body(body);
                    }
                    scan.facts
                });
                if let Some(read) = facts.reads.iter().find(blocked) {
                    failure = Some((*read, root_span, Some(function)));
                    break;
                }
                if unknown.is_none() {
                    unknown = facts.opaque.iter().find(|site| Some(site.id) != proven_site)
                        .map(|site| (*site, root_span, Some(function)));
                }
                // The adjacency witness applies to this one initiating root
                // edge, never a recursive or unrelated visit to the helper.
                queue.extend(facts.calls.iter().map(|(callee, _)| (callee.clone(), root_span, None)));
            }
        }
        if let Some((read, root_span, through)) = failure.or(exact) {
            let mut diagnostic = Diagnostic::error_code(
                Some(project.modules[global.module].source.clone()),
                root_span,
                "E_GLOBAL_INIT_ORDER",
                format!(
                    "global initializer for `{}` may read `{}` before its initializer completes",
                    global.name, read.global.name
                ),
            );
            if let Some(function) = through {
                let source = &project.modules[function.module].source;
                let (line, column) = source.line_col(read.span.start);
                diagnostic.notes.push(format!(
                    "read in `{}` at {}:{line}:{column}",
                    function.name,
                    source.display_path()
                ));
            }
            let target = &project.modules[read.global.module].source;
            let (line, column) = target.line_col(read.global.span.start);
            diagnostic.notes.push(format!(
                "`{}` has no valid default; its initializer is declared at {}:{line}:{column}",
                read.global.name,
                target.display_path()
            ));
            diagnostics.push(diagnostic);
        } else if !completed {
            if let Some((site, root_span, through)) = unknown {
                let root = &project.modules[global.module].source;
                let mut diagnostic = Diagnostic::error_code(
                    Some(root.clone()), root_span, "E_GLOBAL_INIT_UNPROVEN_CALL",
                    format!("cannot prove the synchronous Wang call in initializer for `{}` avoids unready globals", global.name),
                );
                let source = through.map_or(root, |function| &project.modules[function.module].source);
                let (line, column) = source.line_col(site.span.start);
                let location = format!("{}:{line}:{column}", source.display_path());
                diagnostic.notes.push(match through {
                    Some(function) => format!("unproven call in `{}` at {location}", function.name),
                    None => format!("unproven call at {location}"),
                });
                let target = &project.modules[unavailable.module].source;
                let (line, column) = target.line_col(unavailable.span.start);
                diagnostic.notes.push(format!(
                    "`{}` has no valid default; its initializer is declared at {}:{line}:{column}",
                    unavailable.name, target.display_path()
                ));
                diagnostics.push(diagnostic);
            }
        }
    }
    diagnostics
}

#[derive(Clone, Copy)]
struct Read<'a> {
    global: &'a GlobalDef,
    span: Span,
}

// Keys are checked project identities, never display names. The parameter
// name is only for matching an unshadowed read in this exact function.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Receiver<'a> {
    index: usize,
    name: &'a str,
    interface: &'a str,
    class: &'a str,
}

#[derive(Clone, Copy)]
struct OpaqueSite {
    id: ExprId,
    span: Span,
}

#[derive(Default)]
struct Facts<'a> {
    reads: Vec<Read<'a>>,
    calls: Vec<(Invocation<'a>, Span)>,
    opaque: Vec<OpaqueSite>,
}

fn resolved_global<'a>(project: &'a CheckedProject, expr: &Expr) -> Option<&'a GlobalDef> {
    let Res::Global { module, name } = project.resolutions.get(expr.id as usize)? else {
        return None;
    };
    project.globals.get(&format!("m{module}::{name}"))
}

fn plain_literal(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Int(_)
        | ExprKind::WideInt(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::BytesLit(_) => true,
        ExprKind::Str(parts) => parts.iter().all(|p| matches!(p, StrSeg::Text(_))),
        _ => false,
    }
}

fn literal_class<'a>(project: &'a CheckedProject, expr: &'a Expr) -> Option<&'a StructDef> {
    let ExprKind::StructLit { fields, .. } = &expr.kind else { return None };
    let class = ConstructorPlan::lower(project, expr).ok()?.definition;
    (!class.is_value && fields.iter().all(|(_, field)| plain_literal(field))).then_some(class)
}

// A preceding call, including a possible worker launch or host callback,
// ends the proof even if it appears to be harmless. Adjacency alone does
// not rule out writers already running when initialization reaches a store.
fn passive_initializer(project: &CheckedProject, expr: &Expr) -> bool {
    plain_literal(expr)
        || resolved_global(project, expr).is_some()
        || literal_class(project, expr).is_some()
}

#[derive(Clone, Copy)]
struct AdjacentMethod<'a> {
    helper: &'a FnDef,
    method: &'a FnDef,
    site: ExprId,
}

fn adjacent_method<'a>(project: &'a CheckedProject, init: &Expr) -> Option<AdjacentMethod<'a>> {
    let call = Call::lower(init, project.resolutions.get(init.id as usize)?)?;
    let CallTarget::Function { module, name, is_extern: false } = call.target else {
        return None;
    };
    let helper = project.functions.get(&format!("m{module}::{name}"))?;
    if helper.is_async
        || !call.arguments().is_empty()
        || !helper.params.is_empty()
        || !helper.type_params.is_empty()
        || helper.generic_instance.is_some()
        || !helper.annotations.is_empty()
    {
        return None;
    }
    let body = executable_body(project, helper).ok()??;
    let [write, tail] = body.instructions.as_ref() else { return None };
    let (Statement::Assign(store), Statement::Return(Some(expr))) = (&write.op, &tail.op) else {
        return None;
    };
    let Place::Global { module, name } = store.destination() else { return None };
    let StoreValue::Set(rhs) = store.value_plan() else { return None };
    let class = literal_class(project, rhs)?;
    let selector = Call::lower(expr, project.resolutions.get(expr.id as usize)?)?;
    let CallTarget::InterfaceMethod { interface, method, receiver } = selector.target else {
        return None;
    };
    let slot = resolved_global(project, receiver)?;
    if slot.module != module
        || slot.name != name
        || slot.hot
        || !slot.mutable
        || store.ty != slot.ty
        || !matches!(&slot.ty, Type::Struct(key) if key == interface)
        || !class.implements.iter().any(|key| key == interface)
        || !selector.arguments().iter().all(plain_literal)
    {
        return None;
    }
    project
        .functions
        .get(&format!("{}::{method}", class.key))
        .filter(|f| !f.is_async && !f.is_extern && f.body.is_some())
        .map(|method| AdjacentMethod { helper, method, site: expr.id })
}

// A class-to-interface coercion changes the checked type, not the object's
// class. Only invariant identities are safe in facts shared across calls.
fn immutable_classes(project: &CheckedProject) -> HashMap<&str, &StructDef> {
    let mut classes = HashMap::new();
    if project.interfaces.is_empty() {
        return classes;
    }
    for global in project.globals_in_initialization_order() {
        if global.mutable || global.hot || !matches!(global.ty, Type::Struct(_)) {
            continue;
        }
        let Some(init) = &global.init else { continue };
        let class = match &init.kind {
            ExprKind::StructLit { .. } => ConstructorPlan::lower(project, init)
                .ok()
                .map(|plan| plan.definition)
                .filter(|def| !def.is_value),
            // Only earlier proven global bindings are in the table.
            _ => resolved_global(project, init)
                .and_then(|source| classes.get(source.key.as_str()).copied()),
        };
        if let Some(class) = class {
            classes.insert(global.key.as_str(), class);
        }
    }
    classes
}

struct Scan<'a, 'm> {
    project: &'a CheckedProject,
    classes: &'m HashMap<&'a str, &'a StructDef>,
    callback_globals: &'m ImmutableCallbacks<'a>,
    receivers: &'m [Receiver<'a>],
    shadows: Vec<&'a str>,
    callback_lets: HashMap<ExprId, &'a str>,
    // The innermost binding wins. Even an unknown function masks its outer namesake.
    callbacks: Vec<(&'a str, Option<Vec<Callback<'a>>>)>,
    local_sites: Sites<'a>,
    active_locals: Option<Rc<Locals<'a>>>,
    facts: Facts<'a>,
}

impl<'a, 'm> Scan<'a, 'm> {
    fn new(
        project: &'a CheckedProject,
        classes: &'m HashMap<&'a str, &'a StructDef>,
        callback_globals: &'m ImmutableCallbacks<'a>,
        receivers: &'m [Receiver<'a>],
    ) -> Self {
        Self {
            project,
            classes,
            callback_globals,
            receivers,
            shadows: Vec::new(),
            callback_lets: HashMap::new(),
            callbacks: Vec::new(),
            local_sites: Sites::new(),
            active_locals: None,
            facts: Facts::default(),
        }
    }

    // Lowering preserves each binding's name and initializer ID, but not
    // mutability. Index only declarations; the IR still decides reachability.
    fn index_callback_lets(&mut self, block: &'a Block) {
        for stmt in &block.stmts {
            match stmt {
                Stmt::Let {
                    name,
                    mutable: false,
                    init,
                    ..
                } if self.is_function(init) => {
                    self.callback_lets.insert(init.id, name.as_str());
                }
                Stmt::If {
                    then_block,
                    else_block,
                    ..
                } => {
                    self.index_callback_lets(then_block);
                    if let Some(block) = else_block {
                        self.index_callback_lets(block);
                    }
                }
                Stmt::While { body, .. } | Stmt::For { body, .. } | Stmt::Block(body) => {
                    self.index_callback_lets(body);
                }
                _ => {}
            }
        }
    }

    fn is_function(&self, expr: &Expr) -> bool {
        matches!(self.project.types.get(expr.id as usize), Some(Type::Fn(..)))
    }

    /// Return whether this lexical body may fall through.
    fn body(&mut self, body: &'a Body) -> bool {
        let mark = self.callbacks.len();
        let outer = self.shadows.len();
        let falls_through = self.scan_body(body);
        self.shadows.truncate(outer);
        self.callbacks.truncate(mark);
        falls_through
    }

    fn shadow(&mut self, name: &'a str) {
        if self.receivers.iter().any(|binding| binding.name == name) {
            self.shadows.push(name);
        }
    }

    fn scan_body(&mut self, body: &'a Body) -> bool {
        for instruction in &body.instructions {
            match &instruction.op {
                Statement::Bind { name, init } => {
                    self.expr(init);
                    self.shadow(name);
                    if self.is_function(init) {
                        // The RHS sees the previous scope. Snapshot the function,
                        // not the source name, before installing a shadow.
                        let immutable = self.callback_lets.get(&init.id).copied() == Some(name.as_str());
                        let target = if immutable {
                            self.callback_targets(init)
                        } else {
                            None
                        };
                        self.callbacks.push((name.as_str(), target));
                    }
                }
                Statement::Evaluate(init) => self.expr(init),
                Statement::PropagateResult { success, operand, .. } => {
                    self.expr(operand);
                    match success {
                        ResultSuccess::ReturnOk => return false,
                        ResultSuccess::Bind(name) => self.shadow(name),
                    }
                }
                Statement::Assign(store) => {
                    for expr in store.operands() {
                        self.expr(expr);
                    }
                }
                Statement::Spawn(call) => {
                    let prior = std::mem::replace(
                        &mut self.active_locals, self.local_sites.get(&call.id).cloned(),
                    );
                    self.call(call, false);
                    self.active_locals = prior;
                }
                Statement::Scope(body) => {
                    if !self.body(body) {
                        return false;
                    }
                }
                Statement::Branch {
                    condition,
                    if_true,
                    if_false,
                } => {
                    self.expr(condition);
                    let truth = checked_bool(self.project, condition);
                    let true_next = truth != Some(false) && self.body(if_true);
                    let false_next =
                        truth != Some(true) && if_false.as_ref().is_none_or(|body| self.body(body));
                    if !true_next && !false_next {
                        return false;
                    }
                }
                Statement::While {
                    condition, body, ..
                } => {
                    self.expr(condition);
                    let truth = checked_bool(self.project, condition);
                    if truth != Some(false) {
                        self.body(body);
                        if truth == Some(true) && first_iteration_returns(self.project, body) {
                            return false;
                        }
                    }
                }
                Statement::Range { bounds, binding, body, .. } => {
                    self.expr(&bounds.start);
                    self.expr(&bounds.end);
                    let empty = matches!(
                        (&bounds.start.kind, &bounds.end.kind),
                        (ExprKind::Int(start), ExprKind::Int(end))
                            if !bounds.less_than(*start, *end)
                    );
                    if !empty {
                        let outer = self.shadows.len();
                        self.shadow(binding);
                        self.body(body);
                        self.shadows.truncate(outer);
                        if enters_literal_range(&self.project.types, &self.project.resolutions, bounds) && first_iteration_returns(self.project, body) {
                            return false;
                        }
                    }
                }
                Statement::Return(value) => {
                    if let Some(expr) = value {
                        self.expr(expr);
                    }
                    return false;
                }
                Statement::Jump(_) => return false,
            }
        }
        true
    }

    fn call(&mut self, expr: &Expr, enter_body: bool) {
        let Some(plan) = self
            .project
            .resolutions
            .get(expr.id as usize)
            .and_then(|resolution| Call::lower(expr, resolution))
        else {
            return;
        };
        for operand in plan.operands() {
            self.expr(operand);
        }
        if !enter_body {
            return;
        }
        match self.call_effect(expr.id, plan) {
            CallEffect::Finite { calls, incomplete } => {
                self.facts.calls.extend(calls.into_iter().map(|call| (call, expr.span)));
                if incomplete {
                    self.facts.opaque.push(OpaqueSite { id: expr.id, span: expr.span });
                }
            }
            CallEffect::NoInvoke | CallEffect::ExternalBoundary => {}
            CallEffect::Unproven => self.facts.opaque.push(OpaqueSite { id: expr.id, span: expr.span }),
        }
    }

    fn call_effect(&self, site: ExprId, plan: Call<'_>) -> CallEffect<'a> {
        let callee = match plan.target {
            CallTarget::Function {
                module,
                name,
                is_extern: false,
            }
            | CallTarget::Extension { module, name, .. } => {
                self.project.functions.get(&format!("m{module}::{name}"))
            }
            CallTarget::UserMethod { key, .. } => self.project.functions.get(key),
            CallTarget::ReadWindow { module, reader }
            | CallTarget::WriteWindow { module, writer: reader } => {
                // Both checked forms synchronously enter the named function;
                // range expressions are already visited as ordinary operands.
                self.project.functions.get(&format!("m{module}::{reader}"))
            }
            CallTarget::InterfaceMethod { interface, method, receiver } => {
                if let Some(methods) = self.local_methods(receiver, interface, method) {
                    return CallEffect::from_calls(
                        methods.into_iter().map(|f| Invocation::direct(f, Vec::new())),
                    );
                }
                self.interface_method(receiver, interface, method)
            }
            CallTarget::BuiltinMethod {
                name: name @ ("Where" | "Map" | "Any" | "All" | "Count" | "First"),
                receiver,
            } if matches!(self.project.types.get(receiver.id as usize),
                Some(Type::Array(_) | Type::List(_) | Type::ReadOnlyList(_))) => {
                return self.query_effect(name, receiver, plan.arguments());
            }
            CallTarget::Function { is_extern: true, .. } => return CallEffect::ExternalBoundary,
            // These checked operations have no synchronous unnamed Wang
            // body. Spawn's operands were visited before leaving the scan;
            // runtime worker launch is not a call into this cold frame.
            CallTarget::ResultCombinator { callback_module, callback_name, .. }
            | CallTarget::OptionCombinator { callback_module, callback_name, .. } => {
                self.project.functions.get(&format!("m{callback_module}::{callback_name}"))
            }
            CallTarget::Builtin(_) | CallTarget::BuiltinMethod { .. }
            | CallTarget::IntegerShift(_) | CallTarget::Fma32 | CallTarget::Simd(_)
            | CallTarget::InlineSum { .. } | CallTarget::PayloadCase(_) => return CallEffect::NoInvoke,
        };
        if callee.is_some_and(|function| function.is_extern) {
            return CallEffect::ExternalBoundary;
        }
        if let Some(calls) = callee.and_then(|function| self.local_argument_calls(site, function, plan))
        {
            return CallEffect::from_calls(calls);
        }
        CallEffect::from_calls(callee.map(|function| {
            let ordinary_extension = matches!(plan.target, CallTarget::Extension { .. })
                && !function.is_extern
                && !function.is_async
                && function.body.is_some()
                && function.annotations.is_empty()
                && !function.has_payload_signature();
            let receivers = if matches!(plan.target, CallTarget::Function { .. }) || ordinary_extension {
                self.direct_receivers(function, plan)
            } else {
                Vec::new()
            };
            Invocation::direct(function, receivers)
        }))
    }

    fn local_argument_calls(
        &self, site: ExprId, function: &'a FnDef, call: Call<'_>,
    ) -> Option<Vec<Invocation<'a>>> {
        if !matches!(call.target, CallTarget::Function { is_extern: false, .. })
            || function.is_async
            || function.is_extern
            || function.body.is_none()
            || !function.annotations.is_empty()
            || function.has_payload_signature()
            || !function.type_params.is_empty()
            || function.generic_instance.is_some()
            || !function.mutable_params.is_empty()
            || !function.take_params.is_empty()
        {
            return None;
        }
        let [(name, ty)] = function.params.as_slice() else { return None };
        let [actual] = call.arguments() else { return None };
        let (Type::Struct(interface), ExprKind::Ident(local)) = (ty, &actual.kind) else {
            return None;
        };
        if !self.project.interfaces.contains_key(interface)
            || self.project.types.get(actual.id as usize) != Some(ty)
            || !matches!(self.project.resolutions.get(actual.id as usize), Some(Res::None))
        {
            return None;
        }
        // The exact checked statement-expression site has already selected the
        // innermost dominating declaration. Do not inherit an enclosing
        // expression's state or re-use the caller's formal bindings.
        let classes = self.local_sites.get(&site)?.closed_declaration(local)?;
        // One checked argument, one context per possible class. All classes
        // must fit the formal; never discard a candidate or form a product.
        classes
            .iter()
            .map(|key| {
                let class = self.project.structs.get(*key)?;
                if class.is_value || !class.implements.contains(interface) {
                    return None;
                }
                let receiver = Receiver { index: 0, name, interface, class: &class.key };
                Some(Invocation::direct(function, vec![receiver]))
            })
            .collect()
    }

    fn direct_receivers(&self, function: &'a FnDef, call: Call<'_>) -> Vec<Receiver<'a>> {
        let fresh = matches!(call.target, CallTarget::Function { is_extern: false, .. })
            && !function.is_async
            && !function.is_extern
            && function.annotations.is_empty()
            && !function.has_payload_signature();
        if (!fresh && self.classes.is_empty())
            || !function.type_params.is_empty()
            || function.generic_instance.is_some()
            || !function.mutable_params.is_empty()
            || !function.take_params.is_empty()
            || function.params.len() != call.operands().count()
        {
            return Vec::new();
        }
        // The operand projection is also used for actual evaluation. An
        // extension receiver is formal zero, not a separate method receiver.
        let mut bindings = Vec::new();
        for (index, ((name, ty), arg)) in function.params.iter().zip(call.operands()).enumerate() {
            let Type::Struct(interface) = ty else { continue };
            if !self.project.interfaces.contains_key(interface)
                || self.project.types.get(arg.id as usize) != Some(ty)
            {
                continue;
            }
            // A fresh literal construction can authorize this operand even
            // when the immutable-global catalog is empty. Local declaration
            // facts are handled separately; parameters and dynamic expressions
            // cannot create a receiver proof here.
            let class = resolved_global(self.project, arg)
                .and_then(|global| self.classes.get(global.key.as_str()).copied())
                .or_else(|| {
                    if fresh {
                        fresh_arguments::class_for(self.project, arg, interface)
                    } else {
                        None
                    }
                });
            let Some(class) = class else { continue };
            if class.implements.contains(interface) {
                bindings.push(Receiver {
                    index,
                    name,
                    interface,
                    class: &class.key,
                });
            }
        }
        bindings
    }

    fn local_methods(
        &self, receiver: &Expr, interface: &str, method: &str,
    ) -> Option<Vec<&'a FnDef>> {
        let ExprKind::Ident(name) = &receiver.kind else { return None };
        if !matches!(self.project.resolutions.get(receiver.id as usize)?, Res::None)
            || !matches!(self.project.types.get(receiver.id as usize)?, Type::Struct(key) if key == interface)
        {
            return None;
        }
        let candidates = self.active_locals.as_ref()?.get(name)?;
        let implemented = |key: &str| {
            let class = self.project.structs.get(key)?;
            if !class.implements.iter().any(|key| key == interface) {
                return None;
            }
            self.project.functions.get(&format!("{key}::{method}"))
        };
        match candidates {
            Candidates::Untracked => return None,
            Candidates::Closed(classes) => {
                if let Some(methods) = classes.iter().map(|key| implemented(key)).collect() {
                    return Some(methods);
                }
            }
            Candidates::Open => {}
        }
        // A tracked binding with an unknown origin isn't a read-free edge.
        // Use the same checked nominal implementation set as interface dispatch.
        let mut methods: Vec<_> = self.project.structs.keys().filter_map(|key| implemented(key)).collect();
        methods.sort_unstable_by(|a, b| a.key.cmp(&b.key));
        Some(methods)
    }

    fn interface_method(&self, receiver: &Expr, interface: &str, method: &str) -> Option<&'a FnDef> {
        let class = if let Some(global) = resolved_global(self.project, receiver) {
            if !matches!(&global.ty, Type::Struct(key) if key == interface) {
                return None;
            }
            *self.classes.get(global.key.as_str())?
        } else if let Some(class) =
            fresh_arguments::readonly_global_field_class(self.project, receiver, interface)
        {
            class
        } else {
            let ExprKind::Ident(name) = &receiver.kind else { return None };
            let ty = self.project.types.get(receiver.id as usize)?;
            if !matches!(self.project.resolutions.get(receiver.id as usize)?, Res::None)
                || !matches!(ty, Type::Struct(key) if key == interface)
                || self.shadows.contains(&name.as_str())
            {
                return None;
            }
            let binding = self.receivers.iter().find(|binding| {
                binding.name == name.as_str() && binding.interface == interface
            })?;
            self.project.structs.get(binding.class)?
        };
        if !class.implements.iter().any(|key| key == interface) {
            return None;
        }
        self.project
            .functions
            .get(&format!("{}::{method}", class.key))
    }

    fn query_effect(&self, name: &str, receiver: &Expr, args: &[Expr]) -> CallEffect<'a> {
        if !matches!(
            self.project.types.get(receiver.id as usize),
            Some(Type::Array(_) | Type::List(_) | Type::ReadOnlyList(_))
        ) {
            return CallEffect::Unproven;
        }
        if args.is_empty() && matches!(name, "Count" | "First") {
            return CallEffect::NoInvoke;
        }
        let [callback] = args else { return CallEffect::Unproven };
        // Only an immediately constructed empty sequence is known empty.
        // Its callback expression still evaluates as an ordinary operand.
        if matches!(&receiver.kind, ExprKind::Array(items) if items.is_empty())
            || matches!(
                self.project.resolutions.get(receiver.id as usize),
                Some(Res::Builtin { name }) if name == "List.New"
            )
        {
            return CallEffect::NoInvoke;
        }
        CallEffect::from_calls(
            self.callback_targets(callback).into_iter().flatten().map(Callback::invocation),
        )
    }

    fn callback_targets(&self, callback: &Expr) -> Option<Vec<Callback<'a>>> {
        // The ordinary interest is a small, checked set of source functions.
        // Do not recursively chase arbitrary value producers or accumulate
        // an unbounded union through a chain of local declarations.
        let mut remaining_steps = 64;
        self.collect_callback_targets(callback, &mut remaining_steps)
    }

    fn collect_callback_targets(
        &self, callback: &Expr, remaining_steps: &mut usize,
    ) -> Option<Vec<Callback<'a>>> {
        const MAX_TARGETS: usize = 16;
        *remaining_steps = remaining_steps.checked_sub(1)?;
        if !self.is_function(callback) {
            return None;
        }
        let resolution = self.project.resolutions.get(callback.id as usize)?;
        if let (ExprKind::Match { subject, arms }, Res::None) = (&callback.kind, resolution) {
            if self.project.types.get(subject.id as usize) != Some(&Type::Bool) {
                return None;
            }
            let mut paths = Some(match checked_bool(self.project, subject) {
                Some(false) => [true, false],
                Some(true) => [false, true],
                None => [true, true],
            });
            let mut targets: Vec<Callback<'a>> = Vec::new();
            for arm in arms {
                // Charge even a skipped arm so this proof is bounded.
                *remaining_steps = remaining_steps.checked_sub(1)?;
                let entered = boolean_paths(&mut paths, &arm.pattern)?;
                if !entered.iter().any(|path| *path) {
                    continue;
                }
                let guard = arm.guard.as_ref().map_or(Some(true), |guard| checked_bool(self.project, guard));
                if guard == Some(false) {
                    continue;
                }
                for target in self.collect_callback_targets(&arm.result, remaining_steps)? {
                    if !targets.iter().any(|known| {
                        known.function.key == target.function.key
                            && known.ready_slot.map(|s| &s.key) == target.ready_slot.map(|s| &s.key)
                    }) {
                        if targets.len() == MAX_TARGETS {
                            return None;
                        }
                        targets.push(target);
                    }
                }
                // A dynamic guard may either invoke this arm or fall through.
                if guard == Some(true) {
                    entered.fill(false);
                }
            }
            if paths?.into_iter().any(|path| path) || targets.is_empty() {
                return None;
            }
            return Some(targets);
        }
        match resolution {
            Res::FnRef { module, name } => {
                let function = self.project.functions.get(&format!("m{module}::{name}"))?;
                Some(vec![Callback { function, ready_slot: None }])
            }
            Res::Global { .. } => {
                let slot = resolved_global(self.project, callback)?;
                let function = *self.callback_globals.get(slot.key.as_str())?;
                Some(vec![Callback { function, ready_slot: Some(slot) }])
            }
            Res::None => {
                let ExprKind::Ident(name) = &callback.kind else {
                    return None;
                };
                self.callbacks
                    .iter()
                    .rev()
                    .find(|(bound, _)| *bound == name.as_str())
                    .and_then(|(_, target)| target.clone())
            }
            _ => None,
        }
    }

    fn expr(&mut self, expr: &Expr) {
        if let Some(state) = self.local_sites.get(&expr.id).cloned() {
            let prior = self.active_locals.replace(state);
            self.scan_expr(expr);
            self.active_locals = prior;
        } else {
            self.scan_expr(expr);
        }
    }

    fn scan_expr(&mut self, expr: &Expr) {
        if let Some(global) = resolved_global(self.project, expr) {
            if requires_initializer(&global.ty) {
                self.facts.reads.push(Read {
                    global,
                    span: expr.span,
                });
            }
            return;
        }
        match &expr.kind {
            ExprKind::Int(_)
            | ExprKind::WideInt(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::BytesLit(_)
            | ExprKind::Ident(_)
            | ExprKind::EnumVariant { .. } => {}
            ExprKind::Str(parts) => {
                for part in parts {
                    if let StrSeg::Expr(expr) = part {
                        self.expr(expr);
                    }
                }
            }
            ExprKind::Unary { expr, .. } | ExprKind::Await(expr) | ExprKind::Cast { expr, .. } => {
                self.expr(expr);
            }
            ExprKind::Binary { op, left, right } => {
                self.expr(left);
                if !matches!(
                    (op, checked_bool(self.project, left)),
                    (BinOp::And, Some(false)) | (BinOp::Or, Some(true))
                ) {
                    self.expr(right);
                }
            }
            ExprKind::Range {
                start: left,
                end: right,
            }
            | ExprKind::Index {
                base: left,
                index: right,
            } => {
                self.expr(left);
                self.expr(right);
            }
            ExprKind::Call { .. } => self.call(expr, true),
            ExprKind::Field { base, .. } => self.expr(base),
            ExprKind::Match { subject, arms } => {
                self.expr(subject);
                // This is runtime reachability, not exhaustiveness: check_match
                // has already checked every pattern, guard and result.
                let mut remaining = MatchPaths::new(self.project, subject);
                for arm in arms {
                    if remaining.exhausted() {
                        break;
                    }
                    let paths = match remaining.arm(self.project, &arm.pattern) {
                        ArmPath::Skipped => continue,
                        ArmPath::Unproved => None,
                        ArmPath::Possible(paths) => Some(paths),
                    };
                    arm.pattern.visit(&mut |expr| self.expr(expr));
                    let guard = if let Some(guard) = &arm.guard {
                        self.expr(guard);
                        checked_bool(self.project, guard)
                    } else {
                        Some(true)
                    };
                    if guard == Some(false) {
                        continue;
                    }
                    self.expr(&arm.result);
                    // An unknown guard can fall through to the next arm.
                    if let (Some(true), Some(paths)) = (guard, paths) {
                        paths.fill(false);
                    }
                }
            }
            ExprKind::Array(items) => {
                for item in items {
                    self.expr(item);
                }
            }
            ExprKind::StructLit { fields, .. } => {
                for (_, expr) in fields {
                    self.expr(expr);
                }
            }
        }
    }
}

// The effect scan has already visited the first iteration. This only proves
// that it cannot reach the loop's suffix through a break or another iteration.
fn first_iteration_returns(project: &CheckedProject, body: &Body) -> bool {
    #[derive(Clone, Copy, Eq, PartialEq)]
    enum Exit {
        Return,
        FallsThrough,
        Unproved,
    }

    fn prove(project: &CheckedProject, body: &Body, level: u8, budget: &mut u8) -> Exit {
        if level == 0 {
            return Exit::Unproved;
        }
        for instruction in &body.instructions {
            let Some(remaining) = budget.checked_sub(1) else { return Exit::Unproved };
            *budget = remaining;
            let exit = match &instruction.op {
                Statement::Return(_) => Exit::Return,
                Statement::Bind { .. } | Statement::Evaluate(_) | Statement::Assign(_) => {
                    Exit::FallsThrough
                }
                Statement::Scope(body) => prove(project, body, level - 1, budget),
                Statement::Branch { condition, if_true, if_false } => {
                    let truth = checked_bool(project, condition);
                    // Skip only the arm proved dead by the same checked Bool
                    // predicate used by the existing effect scan.
                    let yes = if truth != Some(false) {
                        prove(project, if_true, level - 1, budget)
                    } else {
                        Exit::Return
                    };
                    let no = if truth != Some(true) {
                        if_false.as_ref().map_or(Exit::FallsThrough, |body| {
                            prove(project, body, level - 1, budget)
                        })
                    } else {
                        Exit::Return
                    };
                    match (yes, no) {
                        (Exit::Unproved, _) | (_, Exit::Unproved) => Exit::Unproved,
                        (Exit::Return, Exit::Return) => Exit::Return,
                        _ => Exit::FallsThrough,
                    }
                }
                // In particular, Jump is not equivalent to Return. Do not
                // infer anything about nested loops or Result transfers.
                _ => Exit::Unproved,
            };
            if exit != Exit::FallsThrough {
                return exit;
            }
        }
        Exit::FallsThrough
    }

    prove(project, body, 12, &mut 64) == Exit::Return
}

pub(super) fn enters_literal_range(types: &[Type], resolutions: &[Res], bounds: &crate::ir::RangeBounds) -> bool {
    use crate::{ir::Integer, types::IntTy};

    let width = bounds.integer;
    if !matches!(width, Integer::Signed(IntTy::I32 | IntTy::I64)) {
        return false;
    }
    let literal = |expr: &Expr| {
        if types.get(expr.id as usize) != Some(&width.ty())
            || !matches!(resolutions.get(expr.id as usize), Some(Res::None))
        {
            return None;
        }
        match expr.kind {
            ExprKind::Int(value) if width.wrap(value) == value => Some(value),
            _ => None,
        }
    };
    matches!((literal(&bounds.start), literal(&bounds.end)), (Some(start), Some(end))
        if bounds.less_than(start, end))
}

/// Select the still-possible subject values (false, true) tested by
/// this arm. None means no proof: scan normally and consume nothing.
fn boolean_paths<'a>(
    remaining: &'a mut Option<[bool; 2]>,
    pattern: &MatchPattern,
) -> Option<&'a mut [bool]> {
    let values = remaining.as_mut()?;
    match pattern {
        MatchPattern::Any => Some(&mut values[..]),
        MatchPattern::Constant(Expr {
            kind: ExprKind::Bool(value),
            ..
        }) => Some(std::slice::from_mut(&mut values[*value as usize])),
        _ => None,
    }
}

pub(super) fn known_bool(expr: &Expr) -> Option<bool> {
    match &expr.kind {
        ExprKind::Bool(value) => Some(*value),
        ExprKind::Unary {
            op: UnOp::Not,
            expr,
        } => known_bool(expr).map(|value| !value),
        ExprKind::Binary {
            op: BinOp::And,
            left,
            right,
        } => match known_bool(left)? {
            false => Some(false),
            true => known_bool(right),
        },
        ExprKind::Binary {
            op: BinOp::Or,
            left,
            right,
        } => match known_bool(left)? {
            true => Some(true),
            false => known_bool(right),
        },
        _ => None,
    }
}
