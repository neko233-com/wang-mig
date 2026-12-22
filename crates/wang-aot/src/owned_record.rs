//! Owned records never use the POD copy path. The private carrier has
//! two word-pairs. The high pair always owns one strong, the low pair is
//! [tag, 0] or another independent strong. Only checked local sites may unpack.
use super::*;
use wang_core::ir::{OwnedInput, OwnedProjection, OwnedTransfer, PackedPlace};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ContainerKind {
    List,
    Map,
}

#[derive(Clone, Copy)]
pub(super) enum Cleanup {
    Fixed(Value, i64),
    /// Previously evaluated, still-owned text while a later operand may fail.
    TemporaryText(Value),
    PackedList { owner: PackedPlace, handle: Value },
    DenseList { declaration: wang_core::ast::ExprId, handle: Value },
    /// Fresh local List/Map that never escaped its lexical scope.
    OwnedContainer { variable: Variable, kind: ContainerKind },
    /// Fresh local string that never escaped its lexical scope.
    OwnedString { variable: Variable },
    LocalStrong { declaration: u32, variable: Variable },
    // An immutable Begin or alias contributes exactly one frame owner.
    LocalArena { variable: Variable, handle: Value, alias: bool },
    // A replacement can occur on just one CFG edge. Read the current value at
    // the exit, never the SSA value that happened to initialize this binding.
    Record { declaration: u32, variable: Variable, paired: bool },
}

impl FnState {
    fn record_variable(&self, expression: &Expr, id: u32, paired: bool) -> Result<Variable, String> {
        let ExprKind::Ident(name) = &expression.kind else {
            return Err("owning record expected a local".into());
        };
        let var = self.lookup(name).ok_or("unbound owning record")?;
        if !self.drops.iter().any(|entry| {
            matches!(entry, Cleanup::Record { declaration, variable, paired: shape }
                if *declaration == id && *variable == var && *shape == paired)
        }) {
            return Err("stale owning record binding".into());
        }
        Ok(var)
    }
}

fn handle(builder: &mut FunctionBuilder, packed: Value, first: bool) -> Value {
    let lane: u8 = if first { 0 } else { 2 };
    let low = builder.ins().extractlane(packed, lane);
    let high = builder.ins().extractlane(packed, lane + 1);
    let low = builder.ins().uextend(types::I64, low);
    let high = builder.ins().uextend(types::I64, high);
    let shift = builder.ins().iconst(types::I64, 32);
    let upper = builder.ins().ishl(high, shift);
    builder.ins().bor(upper, low)
}

fn insert_handle(builder: &mut FunctionBuilder, packed: Value, ptr: Value, first: bool) -> Value {
    let lane: u8 = if first { 0 } else { 2 };
    let shift = builder.ins().iconst(types::I64, 32);
    let high = builder.ins().ushr(ptr, shift);
    let low = builder.ins().ireduce(types::I32, ptr);
    let high = builder.ins().ireduce(types::I32, high);
    let packed = builder.ins().insertlane(packed, low, lane);
    builder.ins().insertlane(packed, high, lane + 1)
}

impl AotCompiler<'_> {
    fn release_record(&mut self, builder: &mut FunctionBuilder, packed: Value, paired: bool) {
        let last = handle(builder, packed, false);
        self.own(builder, 222, last, None);
        if paired {
            let first = handle(builder, packed, true);
            self.own(builder, 222, first, None);
        }
    }

    pub(super) fn cleanup(&mut self, builder: &mut FunctionBuilder, state: &FnState, start: usize) {
        for &entry in state.drops[start..].iter().rev() {
            match entry {
                Cleanup::Fixed(value, op) => { self.own(builder, op, value, None); }
                Cleanup::LocalArena { handle, .. } => {
                    self.own(builder, local_arena::RELEASE, handle, None);
                }
                Cleanup::TemporaryText(value) => self.free_rt(builder, value),
                Cleanup::PackedList { handle, .. } => self.free_rt(builder, handle),
                Cleanup::DenseList { handle, .. } => self.drop_dense_list(builder, handle),
                Cleanup::OwnedContainer { variable, kind } => {
                    if !state.escaped_containers.contains(&variable.as_u32()) {
                        let current = builder.use_var(variable);
                        let runtime = match kind {
                            ContainerKind::List => self.runtime.list_free,
                            ContainerKind::Map => self.runtime.map_free,
                        };
                        self.call_runtime(builder, runtime, &[current]);
                    }
                }
                Cleanup::OwnedString { variable } => {
                    if !state.escaped_containers.contains(&variable.as_u32()) {
                        let current = builder.use_var(variable);
                        self.free_rt(builder, current);
                    }
                }
                Cleanup::LocalStrong { variable, .. } => {
                    let current = builder.use_var(variable);
                    self.own(builder, 222, current, None);
                }
                Cleanup::Record { variable, paired, .. } => {
                    let current = builder.use_var(variable);
                    self.release_record(builder, current, paired);
                }
            }
        }
    }

    pub(super) fn read_owned_record(
        &self,
        builder: &mut FunctionBuilder,
        state: &FnState,
        receiver: &Expr,
        plan: OwnedProjection,
    ) -> Result<Value, String> {
        let (id, paired) = match plan {
            OwnedProjection::BorrowArc(id) | OwnedProjection::Tag(id) => (id, false),
            OwnedProjection::PairArc { declaration, .. } => (declaration, true),
        };
        let raw = builder.use_var(state.record_variable(receiver, id, paired)?);
        Ok(match plan {
            OwnedProjection::BorrowArc(_) => handle(builder, raw, false),
            OwnedProjection::PairArc { first, .. } => handle(builder, raw, first),
            OwnedProjection::Tag(_) => {
                let tag = builder.ins().extractlane(raw, 0);
                builder.ins().uextend(types::I64, tag)
            }
        })
    }

    fn acquire_member(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        source: &Expr,
        retain: bool,
    ) -> Result<Value, String> {
        let raw = self.expr(builder, state, source)?;
        if builder.func.dfg.value_type(raw) != types::I64 {
            return Err("invalid owning record handle carrier".into());
        }
        Ok(if retain { self.own(builder, 221, raw, None) } else { raw })
    }

    fn acquire_record(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        rhs: &Expr,
        plan: OwnedTransfer<'_>,
    ) -> Result<Value, String> {
        let paired = plan.owns_first();
        match plan.input {
            OwnedInput::Copy { source } => {
                let raw = builder.use_var(state.record_variable(rhs, source, paired)?);
                // Both already-live fields are retained, even if identical.
                if paired {
                    let first = handle(builder, raw, true);
                    self.own(builder, 221, first, None);
                }
                let last = handle(builder, raw, false);
                self.own(builder, 221, last, None);
                Ok(raw)
            }
            OwnedInput::New { tag, owner, retained } => {
                let n = self.expr(builder, state, tag)?;
                if builder.func.dfg.value_type(n) != types::I64 {
                    return Err("invalid owning record tag carrier".into());
                }
                let ptr = self.acquire_member(builder, state, owner, retained.is_some())?;
                let id = builder.ins().ireduce(types::I32, n);
                let packed = zero_value(builder, types::I32X4);
                let packed = builder.ins().insertlane(packed, id, 0);
                Ok(insert_handle(builder, packed, ptr, false))
            }
            OwnedInput::Pair { owners, retained } => {
                let first = self.acquire_member(builder, state, owners[0], retained[0].is_some())?;
                // The original destination stays live. Any checked failure edge
                // emitted by the second operand must unwind this prefix first.
                let mark = state.drops.len();
                state.drops.push(Cleanup::Fixed(first, 222));
                let last = self.acquire_member(builder, state, owners[1], retained[1].is_some());
                // On the continuation only infallible packing remains. Transfer
                // the prefix to the record, without emitting a second release.
                state.drops.truncate(mark);
                let last = last?;
                let packed = zero_value(builder, types::I32X4);
                let packed = insert_handle(builder, packed, first, true);
                Ok(insert_handle(builder, packed, last, false))
            }
        }
    }

    pub(super) fn bind_owned_record(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        name: &str,
        init: &Expr,
        plan: OwnedTransfer<'_>,
    ) -> Result<(), String> {
        let declaration = plan.destination;
        let paired = plan.owns_first();
        let value = self.acquire_record(builder, state, init, plan)?;
        let variable = state.bind_typed(builder, name, ClTy::I32x4, self.expr_type(init.id)?);
        builder.def_var(variable, value);
        state.drops.push(Cleanup::Record { declaration, variable, paired });
        Ok(())
    }

    pub(super) fn replace_owned_record(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        store: &Store,
        plan: OwnedTransfer<'_>,
    ) -> Result<(), String> {
        let paired = plan.owns_first();
        let var = state.record_variable(&store.target, plan.destination, paired)?;
        let next = self.acquire_record(builder, state, &store.rhs, plan)?;
        let previous = builder.use_var(var);
        builder.def_var(var, next);
        self.release_record(builder, previous, paired);
        Ok(())
    }
}
