//! Opt-in definite liveness for local owners (`wang check --ownership`).
//!
//! An owned local transferred by a binding or assignment must be live on
//! every incoming path before it can be read again. This is a static check
//! on the reference-counted runtime, not a different memory implementation.
//! Borrowed inputs are not moved. The same flow checks whether a return
//! or a known persistent store carries an input reference; this is not lifetime checking.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::ast::{AssignOp, Block, Expr, ExprId, ExprKind, Stmt, StrSeg};
use crate::checker::{CheckedProject, StructDef};
use crate::source::{Diagnostic, SourceFile};
use crate::types::Type;

mod arena;
mod borrowed;
mod read_only;
mod take;
pub(crate) use take::{check_explicit_parameters, ByteGrowth, TcpSendWindow};

/// Stable diagnostic code for a value that may have been moved before use.
pub const E_MOVE_USE: &str = "E_MOVE_USE";
/// Stable diagnostic code for an escape of a tracked input borrow.
pub const E_BORROW_ESCAPE: &str = "E_BORROW_ESCAPE";
/// Stable diagnostic code for a direct write through a tracked read-only borrow.
pub const E_BORROW_WRITE: &str = "E_BORROW_WRITE";
/// A directly proved local frame may have ended before a slot read or allocation.
pub const E_ARENA_ENDED: &str = "E_ARENA_ENDED";
/// A direct weak slot return depends only on a proved local arena frame.
pub const E_ARENA_ESCAPE: &str = "E_ARENA_ESCAPE";

/// These bits describe possibilities, not guarantees. A read is valid only
/// when no incoming path marks this binding moved.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Binding {
    owning: bool,
    moved: bool,
    take_eligible: bool,
    fresh_bytes: bool,
    // A detached Slice allocation is usable only for a scoped write window.
    fresh_slice_for_write_window: bool,
    // Exact Bytes.New initializer ExprId, not a name or erased type.
    // A synchronous Net.TcpRecvInto may keep only this private proof.
    fresh_for_tcp_window: Option<ExprId>,
    arena: arena::Origin,
    mutable_formal: bool,
    borrowed: bool,
    read_only: read_only::Origin,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct State {
    scopes: Vec<HashMap<String, Binding>>,
}

impl State {
    fn enter_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn leave_scope(&mut self) {
        self.scopes.pop().expect("ownership scope");
    }

    fn binding_mut(&mut self, name: &str) -> Option<&mut Binding> {
        self.scopes.iter_mut().rev().find_map(|s| s.get_mut(name))
    }

    fn binding(&self, name: &str) -> Option<&Binding> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    fn declare(&mut self, name: &str, binding: Binding) {
        self.scopes
            .last_mut()
            .expect("ownership scope")
            .insert(name.to_owned(), binding);
    }

    fn join(&mut self, other: &Self) {
        // Join only after popping child scopes. Each remaining binding denotes
        // the same declaration on both paths, even when names were shadowed.
        debug_assert_eq!(self.scopes.len(), other.scopes.len());
        for (ours, theirs) in self.scopes.iter_mut().zip(&other.scopes) {
            debug_assert_eq!(ours.len(), theirs.len());
            for (name, from) in theirs {
                let to = ours
                    .get_mut(name)
                    .expect("different bindings at ownership join");
                to.moved |= from.moved;
                to.take_eligible &= from.take_eligible;
                to.fresh_bytes &= from.fresh_bytes;
                to.fresh_slice_for_write_window &= from.fresh_slice_for_write_window;
                if to.fresh_for_tcp_window != from.fresh_for_tcp_window {
                    to.fresh_for_tcp_window = None;
                }
                to.arena.merge(from.arena);
                to.mutable_formal |= from.mutable_formal;
                to.owning |= from.owning;
                to.borrowed |= from.borrowed;
                to.read_only.merge(from.read_only);
            }
        }
    }
}

fn join_edge(target: &mut Option<State>, source: Option<State>) {
    if let Some(source) = source {
        if let Some(target) = target {
            target.join(&source);
        } else {
            *target = Some(source);
        }
    }
}

/// Each loop consumes its own breaks and continues. A return has no outgoing
/// edge; a break never feeds the next iteration and a continue never feeds
/// the rest of its body.
#[derive(Default)]
struct Edges {
    next: Option<State>,
    breaks: Option<State>,
    continues: Option<State>,
}

impl Edges {
    fn fallthrough(state: State) -> Self {
        Self {
            next: Some(state),
            ..Self::default()
        }
    }

    fn join(&mut self, other: Self) {
        join_edge(&mut self.next, other.next);
        join_edge(&mut self.breaks, other.breaks);
        join_edge(&mut self.continues, other.continues);
    }
}

/// Run the conservative single-owner analysis over an already checked project.
/// This is the strict mode: it reports local-move, borrow-escape, direct
/// read-only place writes and the tracked lifetime rules.
pub fn check(project: &CheckedProject) -> Vec<Diagnostic> {
    check_with(project, true)
}

/// Default safety-net analysis. It runs the same pass, but reference-counted
/// handles (classes, containers, JSON) are treated as aliasable shared
/// references rather than exclusive owners or borrows, matching the runtime
/// reference semantics. The direct read-only write gate is disabled. Arena
/// lifetime and explicit `take`/`var` parameter rules still apply.
pub fn check_relaxed(project: &CheckedProject) -> Vec<Diagnostic> {
    check_with(project, false)
}

fn check_with(project: &CheckedProject, strict: bool) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let checked_writes = read_only::entry_functions(project);
    let mut keys: Vec<_> = project.functions.keys().collect();
    keys.sort();
    for key in keys {
        let def = &project.functions[key];
        let Some(body) = &def.body else { continue };
        let Some(module) = project.modules.get(def.module) else {
            continue;
        };
        let check_writes = strict && checked_writes.contains(key);
        let stores = if check_writes {
            crate::ir::executable_body(project, def).ok().flatten()
                .map_or_else(HashMap::new, read_only::store_bases)
        } else { HashMap::new() };
        let mut state = State::default();
        state.enter_scope();
        if strict {
            if let Some((owner, _)) = def.key.rsplit_once("::") {
                if project
                    .structs
                    .get(owner)
                    .is_some_and(|owner| !owner.is_value)
                {
                    state.declare(
                        "self",
                        Binding {
                            borrowed: true,
                            ..Binding::default()
                        },
                    );
                }
            }
        }
        for (i, (name, ty)) in def.params.iter().enumerate() {
            let taken = def.take_params.binary_search(&i).is_ok();
            let mutable = def.mutable_params.binary_search(&i).is_ok();
            state.declare(
                name,
                Binding {
                    borrowed: strict && !taken && borrowed::is_reference_type(project, ty),
                    read_only: if strict && check_writes && !taken && !mutable && borrowed::is_reference_type(project, ty) {
                        read_only::Origin::BORROW
                    } else { read_only::Origin::default() },
                    owning: taken,
                    ..Binding::default()
                },
            );
        }
        let mut analysis = Analysis {
            project,
            file: &module.source,
            diagnostics: &mut diagnostics,
            reported: HashSet::new(),
            reported_borrows: HashSet::new(),
            reported_writes: HashSet::new(),
            strict,
            check_writes,
            stores,
        };
        analysis.block(body, state, None);
    }
    diagnostics
}

struct Analysis<'a> {
    project: &'a CheckedProject,
    file: &'a Arc<SourceFile>,
    diagnostics: &'a mut Vec<Diagnostic>,
    reported: HashSet<ExprId>,
    reported_borrows: HashSet<ExprId>,
    reported_writes: HashSet<ExprId>,
    strict: bool,
    check_writes: bool,
    stores: HashMap<ExprId, &'a Expr>,
}

impl Analysis<'_> {
    fn block(&mut self, block: &Block, mut state: State, index: Option<&str>) -> Edges {
        state.enter_scope();
        if let Some(index) = index {
            state.declare(index, Binding::default());
        }
        let mut flow = Edges::fallthrough(state);
        for stmt in &block.stmts {
            let Some(incoming) = flow.next.take() else {
                break;
            };
            let mut outgoing = self.statement(stmt, incoming);
            // Breaks and continues can leave this block before later locals
            // are declared. Pop this lexical scope before joining those edges.
            for state in [&mut outgoing.breaks, &mut outgoing.continues]
                .into_iter()
                .flatten()
            {
                state.leave_scope();
            }
            flow.join(outgoing);
        }
        if let Some(state) = &mut flow.next {
            state.leave_scope();
        }
        flow
    }

    fn statement(&mut self, stmt: &Stmt, mut state: State) -> Edges {
        match stmt {
            Stmt::Let { name, init, .. } => {
                let binding = self.assigned_value(init, &state);
                self.expression(init, &mut state, true);
                state.declare(name, binding);
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                if *op == AssignOp::Set {
                    let assigned = self.assigned_value(value, &state);
                    self.expression(value, &mut state, true);
                    self.check_store_write(target, &state);
                    if assigned.borrowed
                        && borrowed::is_persistent_destination(self.project, target)
                    {
                        self.report_borrow_escape(
                            value,
                            "stored value may retain a borrowed parameter or receiver",
                        );
                    }
                    if let ExprKind::Ident(name) = &target.kind {
                        // Plain assignment initializes the target without
                        // reading it, even when the old value was moved.
                        if let Some(binding) = state.binding_mut(name) {
                            *binding = assigned;
                        }
                    } else {
                        self.expression(target, &mut state, false);
                    }
                } else {
                    self.expression(target, &mut state, false);
                    self.expression(value, &mut state, false);
                    self.check_store_write(target, &state);
                }
            }
            Stmt::Expr(expr) => self.expression(expr, &mut state, false),
            Stmt::If {
                cond,
                then_block,
                else_block,
                ..
            } => {
                self.expression(cond, &mut state, false);
                let mut paths = self.block(then_block, state.clone(), None);
                paths.join(if let Some(else_block) = else_block {
                    self.block(else_block, state, None)
                } else {
                    Edges::fallthrough(state)
                });
                return paths;
            }
            Stmt::While { cond, body, .. } => {
                return self.loop_edges(body, Some(cond), None, state);
            }
            Stmt::For {
                var,
                start,
                end,
                body,
                ..
            } => {
                self.expression(start, &mut state, false);
                self.expression(end, &mut state, false);
                return self.loop_edges(body, None, Some(var), state);
            }
            Stmt::Return { value, .. } => {
                if let Some(value) = value {
                    self.expression(value, &mut state, false);
                    if borrowed::retains_input(self.project, &state, value) {
                        self.report_borrow_escape(
                            value,
                            "returned value may retain a borrowed parameter or receiver",
                        );
                    }
                }
                return Edges::default();
            }
            Stmt::Spawn { call, .. } => self.expression(call, &mut state, false),
            Stmt::Block(block) => return self.block(block, state, None),
            Stmt::Break(_) => {
                return Edges {
                    breaks: Some(state),
                    ..Edges::default()
                }
            }
            Stmt::Continue(_) => {
                return Edges {
                    continues: Some(state),
                    ..Edges::default()
                }
            }
        }
        Edges::fallthrough(state)
    }

    fn loop_edges(
        &mut self,
        body: &Block,
        condition: Option<&Expr>,
        index: Option<&str>,
        entry: State,
    ) -> Edges {
        let mut head = entry.clone();
        loop {
            if let Some(condition) = condition {
                self.expression(condition, &mut head, false);
            }
            let body = self.block(body, head.clone(), index);
            let mut back = Some(entry.clone());
            join_edge(&mut back, body.next);
            join_edge(&mut back, body.continues);
            let next_head = back.expect("loop entry edge");
            if next_head == head {
                // The condition might fail before the first iteration or at
                // any later iteration. A break exits without rechecking it.
                let mut exit = Some(head);
                join_edge(&mut exit, body.breaks);
                return Edges {
                    next: exit,
                    ..Edges::default()
                };
            }
            head = next_head;
        }
    }

    fn expression(&mut self, expr: &Expr, state: &mut State, transfer: bool) {
        match &expr.kind {
            ExprKind::Ident(name) => {
                if let Some(binding) = state.binding_mut(name) {
                    if binding.moved && self.reported.insert(expr.id) {
                        let mut diag = Diagnostic::error_code(
                            Some(self.file.clone()),
                            expr.span,
                            E_MOVE_USE,
                            format!("use of moved value `{name}`: not live on every incoming path"),
                        );
                        diag.notes.push(
                            "fix: use the new owner, or assign a fresh value on every incoming path"
                                .into(),
                        );
                        self.diagnostics.push(diag);
                    }
                    binding.moved |= transfer && binding.owning;
                }
            }
            ExprKind::Match { subject, arms } => {
                self.expression(subject, state, false);
                if transfer {
                    // Only the selected arm moves its result. All checked
                    // matches are exhaustive, so there is no unmatched edge.
                    let mut result = None;
                    for arm in arms {
                        if let Some(guard) = &arm.guard {
                            self.expression(guard, state, false);
                        }
                        let mut selected = state.clone();
                        self.expression(&arm.result, &mut selected, true);
                        join_edge(&mut result, Some(selected));
                    }
                    if let Some(result) = result {
                        *state = result;
                    }
                } else {
                    for arm in arms {
                        if let Some(guard) = &arm.guard {
                            self.expression(guard, state, false);
                        }
                        self.expression(&arm.result, state, false);
                    }
                }
            }
            ExprKind::Int(_)
            | ExprKind::WideInt(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::BytesLit(_)
            | ExprKind::EnumVariant { .. } => {}
            ExprKind::Str(segments) => {
                for seg in segments {
                    if let StrSeg::Expr(inner) = seg {
                        self.expression(inner, state, false);
                    }
                }
            }
            ExprKind::Unary { expr, .. } | ExprKind::Await(expr) | ExprKind::Cast { expr, .. } => {
                self.expression(expr, state, false);
            }
            ExprKind::Binary { left, right, .. }
            | ExprKind::Range {
                start: left,
                end: right,
            } => {
                self.expression(left, state, false);
                self.expression(right, state, false);
            }
            ExprKind::Call { callee, args } => {
                self.expression(callee, state, false);
                for arg in args {
                    self.expression(arg, state, false);
                }
                if self.check_writes {
                    if let Some(base) = read_only::mutated_base(self.project, expr) {
                        if read_only::origin(self.project, state, base).here {
                            self.report_borrow_write(base);
                        }
                    }
                }
                for arg in borrowed::retaining_arguments(self.project, expr, callee, args) {
                    if borrowed::retains_input(self.project, state, arg) {
                        self.report_borrow_escape(
                            arg,
                            "container store may retain a borrowed parameter or receiver",
                        );
                    }
                }
            }
            ExprKind::Field { base, .. } => self.expression(base, state, false),
            ExprKind::Index { base, index } => {
                self.expression(base, state, false);
                self.expression(index, state, false);
            }
            ExprKind::Array(items) => {
                for item in items {
                    self.expression(item, state, false);
                }
            }
            ExprKind::StructLit { fields, .. } => {
                for (_, value) in fields {
                    self.expression(value, state, false);
                }
            }
        }
    }

    fn check_store_write(&mut self, target: &Expr, state: &State) {
        let readonly = self.stores.get(&target.id)
            .is_some_and(|base| read_only::origin(self.project, state, base).here);
        if readonly {
            self.report_borrow_write(target);
        }
    }

    fn report_borrow_write(&mut self, expr: &Expr) {
        if self.reported_writes.insert(expr.id) {
            self.diagnostics.push(Diagnostic::error_code(
                Some(self.file.clone()),
                expr.span,
                E_BORROW_WRITE,
                "cannot write through a read-only borrowed parameter",
            ).with_note("fix: write independently owned storage or copy the data first"));
        }
    }

    fn report_borrow_escape(&mut self, expr: &Expr, message: &'static str) {
        if self.reported_borrows.insert(expr.id) {
            let mut diagnostic = Diagnostic::error_code(
                Some(self.file.clone()),
                expr.span,
                E_BORROW_ESCAPE,
                message,
            );
            diagnostic
                .notes
                .push("fix: use an independently owned value or copy the needed data".into());
            self.diagnostics.push(diagnostic);
        }
    }

    fn assigned_value(&self, expr: &Expr, state: &State) -> Binding {
        Binding {
            owning: self.is_owning(expr),
            borrowed: borrowed::retains_input(self.project, state, expr),
            read_only: if self.check_writes { read_only::origin(self.project, state, expr) }
                else { read_only::Origin::default() },
            ..Binding::default()
        }
    }

    fn is_owning(&self, expr: &Expr) -> bool {
        if !self.strict {
            // Relaxed mode treats reference-counted handles as aliasable
            // shared references; a local binding does not exclusively own them.
            return false;
        }
        match self.project.types.get(expr.id as usize) {
            Some(Type::Struct(key)) => !self
                .project
                .structs
                .get(key)
                .is_some_and(|def| def.is_value),
            Some(Type::List(_) | Type::Map(_, _) | Type::Set(_) | Type::Queue(_) | Type::Json) => {
                true
            }
            _ => false,
        }
    }
}

/// Classes are owning handles, even without methods. Value structs copy.
pub fn is_owning_struct(project: &CheckedProject, name: &str) -> bool {
    project
        .structs
        .values()
        .any(|def: &StructDef| !def.is_value && (def.name == name || def.key == name))
}
