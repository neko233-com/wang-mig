//! Cranelift consumes an already verified graph for a bounded scalar subset.
//! No input expressions, source-name scopes or ownership decisions enter here.
use super::*;
use wang_core::ir::{
    checked_scalar_register_graph, ScalarRegister, ScalarRegisterGraph, ScalarRegisterKind, ScalarRegisterOp,
};
use wang_core::types::IntTy;

pub(super) struct Plan<'a> {
    graph: ScalarRegisterGraph<'a>,
    leaders: Vec<bool>,
    // Only checked Call PCs can carry a preflighted native function ID.
    calls: Vec<Option<FuncId>>,
    loops: CheckedLoops,
}

#[derive(Clone, Copy)]
struct LoopDescriptor {
    header: usize,
    check: usize,
    exit: usize,
    latch: Option<usize>,
    // A range latch advances this exact hidden register. A Bool while
    // re-evaluates its guard without changing any induction register.
    cursor: Option<ScalarRegister>,
}

struct CheckedLoops {
    regions: Vec<LoopDescriptor>,
    at_pc: Vec<Option<usize>>,
    terminal_numeric: bool,
}

impl CheckedLoops {
    fn at(&self, pc: usize) -> Option<LoopDescriptor> {
        let index = (*self.at_pc.get(pc)?)?;
        self.regions.get(index).copied()
    }

    fn permits_body_effect(&self, ops: &[ScalarRegisterOp], pc: usize) -> Option<()> {
        self.regions.iter().any(|region| region.check < pc && pc < region.exit).then_some(())?;
        for region in &self.regions {
            if pc > region.check {
                continue;
            }
            let setup = if region.cursor.is_some() {
                // Range bounds precede RangeStart. The lowerer emits a
                // statement marker before both complete operand trees.
                let start = region.header.checked_sub(1)?;
                ops.get(..start)?.iter().rposition(|op| matches!(op, ScalarRegisterOp::Statement(_)))?
            } else {
                region.header
            };
            if (setup..=region.check).contains(&pc) {
                return None; // also excludes a nested guard in an outer body
            }
        }
        Some(())
    }

    fn checked(graph: &ScalarRegisterGraph<'_>) -> Option<Self> {
        use ScalarRegisterOp::*;
        let ops = graph.instructions();
        let mut loops = Self { regions: Vec::new(), at_pc: vec![None; ops.len()], terminal_numeric: false };
        for (header, op) in ops.iter().enumerate() {
            let (start, check, exit, cursor) = match *op {
                RangeCheck { cursor, limit, exit, .. } => {
                    let start = header.checked_sub(1)?;
                    if !matches!(ops.get(start),
                        Some(RangeStart { cursor: c, limit: l, .. }) if *c == cursor && *l == limit)
                    {
                        return None;
                    }
                    (Some(start), header, exit, Some(cursor))
                }
                WhileHead { check, exit, .. } => {
                    if check <= header || !matches!(ops.get(check),
                        Some(WhileCheck { header: site, .. }) if *site == header)
                    {
                        return None;
                    }
                    (None, check, exit, None)
                }
                _ => continue,
            };
            let body = check.checked_add(1)?;
            if body >= exit || exit >= ops.len() { return None; }
            // A checked body whose every path breaks or returns has no latch.
            // If a backedge exists the verifier fixes it at this exact PC.
            let last = exit - 1;
            let latch = matches!(ops.get(last), Some(LoopNext { header: site }) if *site == header)
                .then_some(last);
            let index = loops.regions.len();
            for pc in [start, Some(header), (check != header).then_some(check), latch]
                .into_iter().flatten()
            {
                if loops.at_pc.get_mut(pc)?.replace(index).is_some() { return None; }
            }
            loops.regions.push(LoopDescriptor { header, check, exit, latch, cursor });
        }
        // Every setup, check and backedge is charged to its exact verified
        // loop. CFG reachability, nesting and definition proofs remain in core.
        for (pc, op) in ops.iter().enumerate() {
            if matches!(op, RangeStart { .. } | RangeCheck { .. } | WhileHead { .. }
                | WhileCheck { .. } | LoopNext { .. }) != loops.at_pc[pc].is_some()
            {
                return None;
            }
        }
        if !loops.regions.is_empty() {
            let wide = ScalarRegisterKind::Integer(Integer::Signed(IntTy::I64));
            let narrow = ScalarRegisterKind::Integer(Integer::Signed(IntTy::I32));
            let bool_kind = ScalarRegisterKind::Bool;
            // Retain the existing signed64 lane and its checked loop-body
            // callees. An Int32 result uses a smaller lane: no calls, no
            // traps or integer conversions. A range retains its established
            // signed64 induction registers; exact Int32 arithmetic is still
            // normalized at each checked operation, not just on return.
            let admitted = if graph.result() == wide {
                graph.register_kinds().iter().all(|&kind| kind == wide || kind == bool_kind)
            } else if graph.result() == narrow {
                graph.register_kinds().iter().all(|&kind| kind == wide || kind == narrow || kind == bool_kind)
                    && !ops.iter().any(|op| matches!(op, Call { .. } | CastInteger { .. }))
            } else {
                false
            };
            if !admitted { return None; }
            for (pc, op) in ops.iter().enumerate() {
                if matches!(op, Binary { operator: BinOp::Div | BinOp::Mod, .. }) {
                    if graph.result() != wide { return None; }
                    // The numeric failure is local to the verified body, not
                    // a guard or range setup that precedes the entry poll.
                    loops.permits_body_effect(ops, pc)?;
                    loops.terminal_numeric = true;
                }
            }
            if loops.terminal_numeric && ops.iter().any(|op| matches!(op, Call { .. })) {
                return None;
            }
        }
        Some(loops)
    }
}

fn carrier(kind: ScalarRegisterKind) -> ClType {
    match kind {
        ScalarRegisterKind::Bool => types::I8,
        ScalarRegisterKind::Integer(_) => types::I64,
        ScalarRegisterKind::Float(_)
        | ScalarRegisterKind::Str
        | ScalarRegisterKind::Ref
        | ScalarRegisterKind::PayloadEnum
        | ScalarRegisterKind::InlineSum
        | ScalarRegisterKind::Void => {
            unreachable!("non-scalar register is not admitted to native carriers")
        }
    }
}

impl<'a> AotCompiler<'a> {
    pub(super) fn scalar_register_plan(
        &self,
        f: &FnDef,
        signature: &Signature,
        resuming: bool,
    ) -> Option<Plan<'a>> {
        // Keep hosted, plugin and continuation execution on their existing
        // boundaries. The native case wrapper and checked task frames remain
        // structured; only plain scalar helpers with calls join test mode.
        if !self.self_link_win64
            || self.runtime.plugin.is_some()
            || resuming
            || self.program.may_unwind_fallible_task(&f.key)
            || self.checked_leaf_frames.contains(f.key.as_str())
            || self.program.continuation(&f.key).is_some()
        {
            return None;
        }

        let graph = checked_scalar_register_graph(self.program, f)?;
        if graph.register_kinds().iter().any(|kind| {
            matches!(
                kind,
                ScalarRegisterKind::Float(_)
                    | ScalarRegisterKind::Str
                    | ScalarRegisterKind::Ref
                    | ScalarRegisterKind::PayloadEnum
                    | ScalarRegisterKind::InlineSum
                    | ScalarRegisterKind::Void
            )
        }) {
            return None;
        }
        let loops = CheckedLoops::checked(&graph)?;
        if !loops.regions.is_empty() && self.test_mode {
            return None;
        }
        if loops.terminal_numeric && !self.closed_terminal_scalar_image() {
            return None;
        }
        let params = graph.parameter_count();
        if signature.params.len() != params
            || !graph
                .register_kinds()
                .iter()
                .take(params)
                .zip(&signature.params)
                .all(|(&kind, abi)| carrier(kind) == abi.value_type)
            || !matches!(signature.returns.as_slice(), [abi] if carrier(graph.result()) == abi.value_type)
        {
            return None;
        }

        // The core verifier already proved every target/slot and reaching
        // definition. Classify this backend's complete opcode subset and
        // record its basic-block leaders before touching Cranelift.
        use ScalarRegisterOp::*;
        let instructions = graph.instructions();
        let mut leaders = vec![false; instructions.len()];
        let mut calls = vec![None; instructions.len()];
        *leaders.first_mut()? = true;
        for region in &loops.regions {
            for pc in [Some(region.header), Some(region.check + 1), Some(region.exit), region.latch]
                .into_iter().flatten()
            {
                *leaders.get_mut(pc)? = true;
            }
        }
        for (pc, op) in instructions.iter().enumerate() {
            match op {
                If { target, .. } => {
                    *leaders.get_mut(*target)? = true;
                    *leaders.get_mut(pc + 1)? = true;
                }
                Jump(target) => *leaders.get_mut(*target)? = true,
                Statement(_) | EndStatement | Const(..) | Copy(..) | CastInteger { .. }
                | Unary { .. } | Binary { .. } | Return(_) => {}
                StrConst(..) | BytesConst(..) | Builtin { .. } | NewObj { .. }
                | FnRef { .. } | TaskLaunch { .. } | ReturnVoid
                | GlobalGet { .. } | GlobalSet { .. }
                | GetField { .. } | SetField { .. } | CallMethod { .. }
                | CallInterface { .. }
                | PayloadPack { .. } | PayloadTest { .. } | PayloadExtract { .. }
                | InlineSumPack { .. } | InlineSumVariant { .. }
                | InlineSumPayload { .. } | InlineSumEquals { .. }
                | IntegerShift { .. }
                | FloatWiden { .. }
                | RecordSetLane { .. } | RecordGetLane { .. }
                | RecordGetLaneDynamic { .. } => {
                    return None
                }
                RangeStart { .. } | RangeCheck { .. } | LoopNext { .. }
                | WhileHead { .. } | WhileCheck { .. } => { loops.at(pc)?; }
                Call {
                    dst,
                    module,
                    name,
                    args,
                    ..
                } => {
                    let permitted_module_edge = f.module == *module
                        || graph.proves_direct_source_file_call(self.program, f.module, pc);
                    if !permitted_module_edge {
                        return None;
                    }
                    if !loops.regions.is_empty() {
                        loops.permits_body_effect(instructions, pc)?;
                        if *module != f.module {
                            return None;
                        }
                        self.scalar_loop_leaf_target(*module, name)?;
                    }
                    calls[pc] = Some(self.scalar_direct_target(
                        *module,
                        name,
                        args,
                        *dst,
                        graph.register_kinds(),
                    )?);
                }
            }
        }

        if self.test_mode && calls.iter().all(Option::is_none) {
            return None;
        }
        Some(Plan {
            graph,
            leaders,
            calls,
            loops,
        })
    }

    fn closed_terminal_scalar_image(&self) -> bool {
        // No new permission to enter from a worker, error-catching native
        // case, callee reference or foreign callback. Over-admission is more
        // costly than keeping the pre-existing structured path.
        !self.program.resolutions.iter().any(|res| matches!(res, Res::FnRef { .. })
            || matches!(res, Res::Builtin { name } if name.starts_with("Task.")))
            && !self.program.functions.values().any(|f| f.is_async || f.is_extern || f.dll.is_some()
                || f.body.as_ref().is_some_and(super::local_strong::spawns))
    }

    fn scalar_loop_leaf_target(&self, module: usize, name: &str) -> Option<()> {
        let key = format!("m{module}::{name}");
        let f = self.program.functions.get(&key)?;
        if self.checked_leaf_frames.contains(key.as_str()) {
            return None;
        }
        // Inspect the already checked body, not another native plan. A
        // verified straight-line/forward scalar leaf cannot call, suspend,
        // poll a loop, access storage, or return a failure placeholder.
        let graph = checked_scalar_register_graph(self.program, f)?;
        let signed = ScalarRegisterKind::Integer(Integer::Signed(IntTy::I64));
        if graph.register_kinds().iter().any(|&kind| kind != signed && kind != ScalarRegisterKind::Bool) {
            return None;
        }
        use ScalarRegisterOp::*;
        graph.instructions().iter().all(|op| matches!(op,
            Statement(_) | EndStatement | Const(..) | Copy(..) | Unary { .. }
                | Binary {
                    operator: BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Eq | BinOp::Ne
                        | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, ..
                }
                | If { .. } | Jump(_) | Return(_)
        )).then_some(())
    }

    fn scalar_direct_target(
        &self,
        module: usize,
        name: &str,
        args: &[wang_core::ir::ScalarRegister],
        dst: wang_core::ir::ScalarRegister,
        kinds: &[ScalarRegisterKind],
    ) -> Option<FuncId> {
        let key = format!("m{module}::{name}");
        let f = self.program.functions.get(&key)?;
        // This consumes the checked target, not its body. The callee can
        // already lower through either existing path, and its extent, drop
        // obligations and ordinary effects remain the callee's responsibility.
        if f.module != module
            || f.name != name
            || self.program.continuation(&key).is_some()
            || self.program.may_unwind_fallible_task(&key)
            || self.checked_leaf_workers.contains(key.as_str())
        {
            return None;
        }
        let (id, sig) = self.funcs.get(&key)?;
        let ret = *kinds.get(dst.index())?;
        if f.ret != ret.ty()
            || sig.call_conv != self.call_conv
            || sig.returns.as_slice() != [AbiParam::new(carrier(ret))]
            || args.len() != f.params.len()
            || args.len() != sig.params.len()
        {
            return None;
        }
        for ((reg, (_, ty)), abi) in args.iter().zip(&f.params).zip(&sig.params) {
            let actual = *kinds.get(reg.index())?;
            if actual.ty() != *ty || AbiParam::new(carrier(actual)) != *abi {
                return None;
            }
        }
        Some(*id)
    }

    pub(super) fn emit_scalar_register_graph(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        plan: Plan<'_>,
    ) -> Result<(), String> {
        use ScalarRegisterOp::*;
        let graph = plan.graph;
        let blocks: Vec<_> = plan
            .leaders
            .iter()
            .map(|&leader| leader.then(|| builder.create_block()))
            .collect();
        let target = |pc: usize| blocks[pc].expect("checked scalar block leader");
        let entry = target(0);
        let stopped = (self.test_mode || !plan.loops.regions.is_empty())
            .then(|| builder.create_block());
        // Test failure and the ordinary loop poll keep their own established
        // checks. Their admitted graph modes are disjoint.
        state.cancel_block = stopped;
        state.terminal_scalar_numeric = plan.loops.terminal_numeric;
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);

        // Cranelift's variables construct SSA joins from the actual
        // predecessors. They are not stack allocations or Wang bindings.
        let kinds = graph.register_kinds();
        let vars: Vec<_> = kinds
            .iter()
            .map(|&kind| builder.declare_var(carrier(kind)))
            .collect();
        for (i, var) in vars.iter().take(graph.parameter_count()).enumerate() {
            builder.def_var(*var, builder.block_params(entry)[i]);
        }

        for (pc, op) in graph.instructions().iter().enumerate() {
            if pc != 0 {
                if let Some(block) = blocks[pc] {
                    jump_if_open(builder, block);
                    builder.switch_to_block(block);
                }
            }
            match *op {
                // Ordinary native statements have no per-statement poll.
                // Only the accepted iteration edge below retains its poll.
                Statement(_) | EndStatement => {}
                StrConst(..) | BytesConst(..) | Builtin { .. } | NewObj { .. }
                | FnRef { .. } | TaskLaunch { .. } | ReturnVoid
                | GlobalGet { .. } | GlobalSet { .. }
                | GetField { .. } | SetField { .. } | CallMethod { .. }
                | CallInterface { .. }
                | PayloadPack { .. } | PayloadTest { .. } | PayloadExtract { .. }
                | InlineSumPack { .. } | InlineSumVariant { .. }
                | InlineSumPayload { .. } | InlineSumEquals { .. }
                | IntegerShift { .. }
                | FloatWiden { .. }
                | RecordSetLane { .. } | RecordGetLane { .. }
                | RecordGetLaneDynamic { .. } => {
                    unreachable!("non-scalar ops are rejected by the native plan")
                }
                Const(dst, bits) => {
                    let value = builder.ins().iconst(carrier(kinds[dst.index()]), bits);
                    builder.def_var(vars[dst.index()], value);
                }
                Copy(dst, src) => {
                    let value = builder.use_var(vars[src.index()]);
                    builder.def_var(vars[dst.index()], value);
                }
                CastInteger { dst, input } => {
                    let ScalarRegisterKind::Integer(to) = kinds[dst.index()] else {
                        unreachable!("verified integer cast destination")
                    };
                    let value = builder.use_var(vars[input.index()]);
                    let result = Self::wrap_integer(builder, value, Some(to));
                    builder.def_var(vars[dst.index()], result);
                }
                Unary {
                    dst,
                    operator,
                    input,
                } => {
                    let value = builder.use_var(vars[input.index()]);
                    let result = match operator {
                        UnOp::Neg => builder.ins().ineg(value),
                        UnOp::Not => builder.ins().icmp_imm(IntCC::Equal, value, 0),
                    };
                    builder.def_var(vars[dst.index()], result);
                }
                Binary {
                    dst,
                    operator,
                    left,
                    right,
                    width,
                    ..
                } => {
                    let lhs = builder.use_var(vars[left.index()]);
                    let rhs = builder.use_var(vars[right.index()]);
                    let lhs_ty = kinds[left.index()].ty();
                    let rhs_ty = kinds[right.index()].ty();
                    let value = self.binary(builder, state, lhs, &lhs_ty, operator, rhs, &rhs_ty, false)?;
                    // The old native arithmetic emits into an I64 carrier.
                    // Keep the checked scalar width via the same normalizer.
                    let value = Self::wrap_integer(builder, value, width);
                    builder.def_var(vars[dst.index()], value);
                }
                If {
                    input,
                    equals,
                    target: pc_target,
                } => {
                    let condition = builder.use_var(vars[input.index()]);
                    let (on_true, on_false) = if equals {
                        (target(pc_target), target(pc + 1))
                    } else {
                        (target(pc + 1), target(pc_target))
                    };
                    builder.ins().brif(condition, on_true, &[], on_false, &[]);
                }
                Jump(pc_target) => {
                    builder.ins().jump(target(pc_target), &[]);
                }
                Call { dst, ref args, .. } => {
                    let id = plan.calls[pc].ok_or("missing checked scalar direct target")?;
                    let words: Vec<_> = args
                        .iter()
                        .map(|arg| builder.use_var(vars[arg.index()]))
                        .collect();
                    let callee = self.module.declare_func_in_func(id, builder.func);
                    let call = builder.ins().call(callee, &words);
                    // In native cases the callee may return an ABI placeholder.
                    // Only the existing no-failure edge may see the result or
                    // execute the next operand, including another Call.
                    self.emit_test_failure_check(builder, state)?;
                    let value = builder.inst_results(call)[0];
                    builder.def_var(vars[dst.index()], value);
                }
                Return(reg) => {
                    let value = builder.use_var(vars[reg.index()]);
                    builder.ins().return_(&[value]);
                }
                RangeStart {
                    cursor,
                    limit,
                    start,
                    end,
                } => {
                    let first = builder.use_var(vars[start.index()]);
                    let last = builder.use_var(vars[end.index()]);
                    builder.def_var(vars[cursor.index()], first);
                    builder.def_var(vars[limit.index()], last);
                }
                RangeCheck {
                    cursor,
                    limit,
                    exit,
                    ..
                } => {
                    let region = plan.loops.at(pc).ok_or("missing checked scalar range")?;
                    debug_assert_eq!((pc, exit, Some(cursor)), (region.check, region.exit, region.cursor));
                    let current = builder.use_var(vars[cursor.index()]);
                    let last = builder.use_var(vars[limit.index()]);
                    let enters = builder.ins().icmp(IntCC::SignedLessThan, current, last);
                    let poll = builder.create_block();
                    builder.ins().brif(enters, poll, &[], target(region.exit), &[]);
                    builder.switch_to_block(poll);
                    // The helper can still be called from ordinary worker TLS.
                    // Empty/exhausted ranges and the latch do not poll.
                    self.emit_cancel_check(builder, state)?;
                    builder.ins().jump(target(pc + 1), &[]);
                }
                LoopNext { header } => {
                    let region = plan.loops.at(pc).ok_or("missing checked scalar latch")?;
                    debug_assert_eq!((Some(pc), header), (region.latch, region.header));
                    if let Some(cursor) = region.cursor {
                        let word = builder.use_var(vars[cursor.index()]);
                        let one = builder.ins().iconst(types::I64, 1);
                        let next = builder.ins().iadd(word, one);
                        builder.def_var(vars[cursor.index()], next);
                    }
                    builder.ins().jump(target(region.header), &[]);
                }
                WhileHead { .. } => {}
                WhileCheck { header, input } => {
                    let region = plan.loops.at(pc).ok_or("missing checked scalar while")?;
                    debug_assert_eq!((pc, header), (region.check, region.header));
                    let condition = builder.use_var(vars[input.index()]);
                    let poll = builder.create_block();
                    builder.ins().brif(condition, poll, &[], target(region.exit), &[]);
                    builder.switch_to_block(poll);
                    // Like the structured native path, poll only on entry to
                    // the body, never on the false edge or on the backedge.
                    self.emit_cancel_check(builder, state)?;
                    builder.ins().jump(target(pc + 1), &[]);
                }
            }
        }
        if let Some(exit) = stopped {
            builder.switch_to_block(exit);
            self.emit_default_return(builder, &graph.result().ty())?;
        }
        #[cfg(test)]
        {
            state.scalar_register_op_count = graph.instructions().len();
        }
        Ok(())
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod tests {
    use super::*;
    use cranelift_codegen::ir::{ExternalName, Function, Inst, InstructionData, Opcode, ValueDef};

    const SOURCE: &str = include_str!("../../../tests/fixtures/SharedNativeScalarCfg.wang");
    const CALLS: &str = include_str!("../../../tests/fixtures/SharedNativeScalarCfgCalls.wang");

    fn lower(compiler: &mut AotCompiler<'_>, key: &str) -> (Function, usize) {
        let f = compiler.program.functions[key].clone();
        let (id, sig) = compiler.funcs[key].clone();
        let mut func = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
        let mut fb = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut func, &mut fb);
        let mut state = FnState::new();
        compiler
            .compile_function_body(&mut builder, &mut state, &f, None)
            .unwrap();
        builder.seal_all_blocks();
        builder.finalize(compiler.module.target_config());
        (func, state.scalar_register_op_count)
    }

    fn reaches_opcode(func: &Function, start: Block, opcode: Opcode) -> bool {
        let mut pending = vec![start];
        let mut seen = HashSet::new();
        while let Some(block) = pending.pop() {
            if !seen.insert(block) {
                continue;
            }
            if func.layout.block_insts(block).any(|i| func.dfg.insts[i].opcode() == opcode) {
                return true;
            }
            if let Some(term) = func.layout.last_inst(block) {
                pending.extend(
                    func.dfg.insts[term]
                        .branch_destination(&func.dfg.jump_tables, &func.dfg.exception_tables)
                        .iter()
                        .map(|destination| destination.block(&func.dfg.value_lists)),
                );
            }
        }
        false
    }

    #[test]
    fn native_scalar_cfg_emits_the_guarded_branches_from_verified_registers() {
        let build = crate::tests::in_memory_build(SOURCE);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let program = build.program.as_ref();
        let key = "m0::guarded_mix";
        let graph = checked_scalar_register_graph(program, &program.functions[key]).unwrap();
        let (func, emitted) = lower(&mut compiler, key);
        assert!(emitted > 0);
        assert_eq!(emitted, graph.instructions().len());
        let entry = func.layout.entry_block().unwrap();
        let enabled = func.dfg.block_params(entry)[0];
        let branch = func.layout.last_inst(entry).unwrap();
        assert_eq!(func.dfg.insts[branch].opcode(), Opcode::Brif);
        assert_eq!(func.dfg.inst_args(branch).first().copied(), Some(enabled));
        let successors = func.dfg.insts[branch]
            .branch_destination(&func.dfg.jump_tables, &func.dfg.exception_tables);
        let on_true = successors[0].block(&func.dfg.value_lists);
        let on_false = successors[1].block(&func.dfg.value_lists);
        assert!(reaches_opcode(&func, on_true, Opcode::Sdiv));
        assert!(!reaches_opcode(&func, on_false, Opcode::Sdiv));
        assert!(reaches_opcode(&func, entry, Opcode::Srem));

        let key = "m0::high_word";
        let (func, emitted) = lower(&mut compiler, key);
        assert_eq!(
            emitted,
            checked_scalar_register_graph(program, &program.functions[key])
                .unwrap()
                .instructions()
                .len(),
        );
        assert!(emitted > 0);
        assert!(reaches_opcode(&func, func.layout.entry_block().unwrap(), Opcode::Icmp));
    }

    #[test]
    fn native_scalar_cfg_keeps_normal_fallback_before_any_emission() {
        let build = crate::tests::in_memory_build(SOURCE);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let program = build.program.as_ref();
        let loop_key = "m0::count_backedges";
        assert!(checked_scalar_register_graph(program, &program.functions[loop_key]).is_some());
        assert!(lower(&mut compiler, loop_key).1 > 0);
        let cast = "m0::ordinary_cast";
        let graph = checked_scalar_register_graph(program, &program.functions[cast]).unwrap();
        assert_eq!(lower(&mut compiler, cast).1, graph.instructions().len());
    }

    #[test]
    fn scalar_integer_cast_static_fallback_retains_other_checked_conversion_paths() {
        let source = r#"
            fn floating(value: float64) -> int8 { return value as int8; }
            fn boolean(value: bool) -> int8 { return value as int8; }
            fn literal() -> int8 { return 257 as int8; }
            fn contextual(value: int64) -> int64 { return value as int8; }
            fn echo(value: int64) -> int64 { return value; }
            fn with_call(value: int64) -> int8 { return echo(value) as int8; }
            fn with_division(value: int64) -> int8 { return (value / 2) as int8; }
            fn with_range(start: int64, end: int64) -> int8 {
                var small: int8 = 0;
                for index in start..end {
                    small = index as int8;
                }
                return small;
            }
            fn main() {
                Io.Println(floating(12.5));
                Io.Println(boolean(true));
                Io.Println(literal());
                Io.Println(contextual(130));
                Io.Println(with_call(130));
                Io.Println(with_division(260));
                Io.Println(with_range(0, 2));
            }
        "#;
        let build = crate::tests::in_memory_build(source);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        for key in [
            "floating", "boolean", "literal", "contextual", "with_call", "with_division", "with_range",
        ] {
            let key = format!("m0::{key}");
            assert!(checked_scalar_register_graph(
                compiler.program, &compiler.program.functions[&key],
            ).is_none(), "{key} unexpectedly admitted");
            assert_eq!(lower(&mut compiler, &key).1, 0, "{key} must keep structured lowering");
        }
    }

    fn successors(func: &Function, block: Block) -> Vec<Block> {
        let term = func.layout.last_inst(block).unwrap();
        func.dfg.insts[term]
            .branch_destination(&func.dfg.jump_tables, &func.dfg.exception_tables)
            .iter()
            .map(|dest| dest.block(&func.dfg.value_lists))
            .collect()
    }

    fn direct_calls(func: &Function, block: Block) -> Vec<(Inst, u32)> {
        func.layout.block_insts(block).filter_map(|inst| {
            let InstructionData::Call { func_ref, .. } = &func.dfg.insts[inst] else {
                return None;
            };
            let ExternalName::User(name) = &func.dfg.ext_funcs[*func_ref].name else {
                panic!("expected an actual declared Wang or runtime function");
            };
            Some((inst, func.params.user_named_funcs()[*name].index))
        }).collect()
    }

    fn call_result(func: &Function, call: Inst) -> Value {
        func.dfg.resolve_aliases(func.dfg.inst_results(call)[0])
    }

    fn call_arg(func: &Function, call: Inst, i: usize) -> Value {
        func.dfg.resolve_aliases(func.dfg.inst_args(call)[i])
    }

    fn constant(func: &Function, value: Value) -> i64 {
        let ValueDef::Result(inst, _) = func.dfg.value_def(func.dfg.resolve_aliases(value)) else {
            panic!("expected a checked literal argument");
        };
        let InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } = &func.dfg.insts[inst] else {
            panic!("expected a scalar constant");
        };
        imm.bits()
    }

    #[test]
    fn native_scalar_cfg_calls_consume_checked_slots_in_order() {
        let build = crate::tests::in_memory_build(CALLS);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let key = "m0::choose";
        let tag = compiler.funcs["m0::tag"].0.as_u32();
        let pair = compiler.funcs["m0::pair"].0.as_u32();
        // An effectful callee with a copied signature retains its own emitter.
        assert!(checked_scalar_register_graph(&build.program, &build.program.functions["m0::tag"]).is_none());
        let (func, count) = lower(&mut compiler, key);
        let graph = checked_scalar_register_graph(&build.program, &build.program.functions[key]).unwrap();
        assert_eq!(count, graph.instructions().len());
        assert!(count > 0);

        let entry = func.layout.entry_block().unwrap();
        let paths = successors(&func, entry);
        assert_eq!(paths.len(), 2);
        let calls = direct_calls(&func, paths[0]);
        assert_eq!(calls.iter().map(|&(_, target)| target).collect::<Vec<_>>(), [tag, tag, pair]);
        assert_eq!(constant(&func, call_arg(&func, calls[0].0, 0)), 1);
        assert_eq!(constant(&func, call_arg(&func, calls[1].0, 0)), 2);
        assert_eq!(call_arg(&func, calls[2].0, 0), call_result(&func, calls[0].0));
        assert_eq!(call_arg(&func, calls[2].0, 1), call_result(&func, calls[1].0));
        assert_eq!(call_arg(&func, calls[2].0, 2), func.dfg.block_params(entry)[0]);
        let alternate = direct_calls(&func, paths[1]);
        assert_eq!(alternate.len(), 1);
        assert_eq!(alternate[0].1, tag);
        assert_eq!(constant(&func, call_arg(&func, alternate[0].0, 0)), 3);
    }

    #[test]
    fn native_scalar_cfg_calls_guard_each_test_result_before_its_successor() {
        let build = crate::tests::in_memory_build(CALLS);
        let entries = select_tests(&build.program, None).unwrap();
        assert_eq!(entries.len(), 1);
        let case = entries[0].0.clone();
        let mut compiler = AotCompiler::new(&build, false, None, entries, false).unwrap();
        // The annotated entry itself uses the production preflight. Its
        // ordinary body needs global slots from the full object builder;
        // this CLIF harness compiles only the selected scalar helper.
        assert!(
            compiler
                .scalar_register_plan(
                    &compiler.program.functions[&case],
                    &compiler.funcs[&case].1,
                    false,
                )
                .is_none(),
            "annotated entry stays structured",
        );
        assert_eq!(lower(&mut compiler, "m0::pair").1, 0, "call-free test helper stays on its prior path");
        let (func, emitted) = lower(&mut compiler, "m0::choose");
        assert!(emitted > 0);
        let tag = compiler.funcs["m0::tag"].0.as_u32();
        let pair = compiler.funcs["m0::pair"].0.as_u32();
        let poll = compiler.runtime.imports.iter()
            .find(|entry| entry.name == "wang_test_failure_pending")
            .and_then(|entry| entry.bound)
            .unwrap().as_u32();

        let entry = func.layout.entry_block().unwrap();
        let paths = successors(&func, entry);
        assert_eq!(paths.len(), 2);
        let mut resume = paths[0];
        let mut returns = Vec::new();
        let mut failure = None;
        for target in [tag, tag, pair] {
            let calls = direct_calls(&func, resume);
            assert_eq!(calls.iter().map(|&(_, id)| id).collect::<Vec<_>>(), [target, poll]);
            let branch = func.layout.last_inst(resume).unwrap();
            assert_eq!(func.dfg.insts[branch].opcode(), Opcode::Brif);
            let predicate = call_arg(&func, branch, 0);
            let ValueDef::Result(check, _) = func.dfg.value_def(predicate) else {
                panic!("missing native failure predicate");
            };
            let InstructionData::IntCompare { opcode: Opcode::Icmp, cond, .. } =
                &func.dfg.insts[check]
            else {
                panic!("expected the existing native test status check");
            };
            assert_eq!(*cond, IntCC::NotEqual);
            assert_eq!(call_arg(&func, check, 0), call_result(&func, calls[1].0));
            assert_eq!(constant(&func, call_arg(&func, check, 1)), 0);

            let next = successors(&func, resume);
            assert_eq!(next.len(), 2);
            let exit = next[0];
            if let Some(previous) = failure {
                assert_eq!(exit, previous);
            }
            failure = Some(exit);
            assert!(successors(&func, exit).is_empty());
            assert!(direct_calls(&func, exit).is_empty());
            let abort = func.layout.last_inst(exit).unwrap();
            assert_eq!(func.dfg.insts[abort].opcode(), Opcode::Return);
            assert_eq!(constant(&func, call_arg(&func, abort, 0)), 0);
            if target == pair {
                assert_eq!(call_arg(&func, calls[0].0, 0), returns[0]);
                assert_eq!(call_arg(&func, calls[0].0, 1), returns[1]);
            }
            returns.push(call_result(&func, calls[0].0));
            resume = next[1];
        }
        let success = func.layout.last_inst(resume).unwrap();
        assert_eq!(func.dfg.insts[success].opcode(), Opcode::Return);
        assert_eq!(call_arg(&func, success, 0), returns[2]);
    }

    #[test]
    fn native_scalar_cfg_calls_use_exact_checked_file_import_targets() {
        let sources = [
            ("main.wang".into(), include_str!(
                "../../../tests/fixtures/shared-native-scalar-file-calls/Main.wang"
            ).into()),
            ("West.wang".into(), include_str!(
                "../../../tests/fixtures/shared-native-scalar-file-calls/West.wang"
            ).into()),
            ("East.wang".into(), include_str!(
                "../../../tests/fixtures/shared-native-scalar-file-calls/East.wang"
            ).into()),
        ];
        let project = wang_core::driver::build_sources("main.wang", &sources).unwrap();
        let build = Build::from_checked(project, PathBuf::new(), "file_scalar_cfg", "0.1.0");
        let mut compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        let key = "m0::inspect";
        let caller = &build.program.functions[key];
        let graph = checked_scalar_register_graph(&build.program, caller).unwrap();
        let mut actual = Vec::new();
        let mut expected_ids = Vec::new();
        for (pc, op) in graph.instructions().iter().enumerate() {
            let ScalarRegisterOp::Call { module, name, .. } = op else { continue };
            assert!(graph.proves_direct_source_file_call(&build.program, caller.module, pc));
            assert!(!graph.proves_direct_source_file_call(&build.program, *module, pc));
            let path = Path::new(&build.program.modules[*module].path)
                .file_name().unwrap().to_str().unwrap();
            actual.push((path, name.as_ref()));
            expected_ids.push(compiler.funcs[&format!("m{module}::{name}")].0.as_u32());
        }
        assert_eq!(actual, [
            ("West.wang", "First"), ("East.wang", "Second"), ("West.wang", "Next"),
            ("East.wang", "First"), ("West.wang", "Second"), ("East.wang", "Next"),
        ]);
        let (func, emitted) = lower(&mut compiler, key);
        assert_eq!(emitted, graph.instructions().len());
        let mut emitted_ids: Vec<_> = func.layout.blocks()
            .flat_map(|block| direct_calls(&func, block))
            .map(|(_, id)| id).collect();
        emitted_ids.sort_unstable();
        expected_ids.sort_unstable();
        assert_eq!(emitted_ids, expected_ids);
    }

    #[test]
    fn native_scalar_cfg_calls_keep_package_edges_on_the_old_path() {
        let source = r#"
            import relay as foreign;
            fn imported(n: int) -> int { return foreign.Next(n); }
            fn main() { Io.Println(imported(45)); }
        "#;
        let links = std::collections::HashMap::from([
            (("main.wang".into(), "relay".into()), "foreign.wang".into()),
        ]);
        let project = wang_core::driver::build_sources_with_links("main.wang", &[
            ("main.wang".into(), source.into()),
            ("foreign.wang".into(), "pub fn Next(value: int) -> int { return value; }".into()),
        ], &links).unwrap();
        let build = Build::from_checked(project, PathBuf::new(), "package_scalar_cfg", "0.1.0");
        let mut compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        let key = "m0::imported";
        let caller = &build.program.functions[key];
        let graph = checked_scalar_register_graph(&build.program, caller).unwrap();
        let pc = graph.instructions().iter()
            .position(|op| matches!(op, ScalarRegisterOp::Call { .. })).unwrap();
        assert!(!graph.proves_direct_source_file_call(&build.program, caller.module, pc));
        let (func, emitted) = lower(&mut compiler, key);
        assert_eq!(emitted, 0);
        let target = compiler.funcs.iter().find_map(|(key, (id, _))| {
            key.ends_with("::Next").then_some(id.as_u32())
        }).unwrap();
        let calls = direct_calls(&func, func.layout.entry_block().unwrap());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1, target);
    }

    fn single_loop(graph: &ScalarRegisterGraph<'_>) -> LoopDescriptor {
        let loops = CheckedLoops::checked(graph).unwrap();
        let [region] = loops.regions.as_slice() else { panic!("expected one verified loop"); };
        *region
    }

    const RANGE: &str = include_str!("../../../tests/fixtures/SharedNativeScalarRange.wang");

    fn integer_branch(func: &Function, block: Block) -> Option<(Inst, IntCC)> {
        let branch = func.layout.last_inst(block)?;
        if func.dfg.insts[branch].opcode() != Opcode::Brif {
            return None;
        }
        let ValueDef::Result(cmp, _) = func.dfg.value_def(call_arg(func, branch, 0)) else {
            return None;
        };
        let InstructionData::IntCompare { cond, .. } = &func.dfg.insts[cmp] else {
            return None;
        };
        Some((cmp, *cond))
    }

    fn only_ssa_origin(
        func: &Function,
        cfg: &cranelift_codegen::flowgraph::ControlFlowGraph,
        value: Value,
        expected: Value,
    ) -> bool {
        let expected = func.dfg.resolve_aliases(expected);
        let mut pending = vec![value];
        let mut seen = HashSet::new();
        let mut edges = Vec::new();
        while let Some(value) = pending.pop() {
            let value = func.dfg.resolve_aliases(value);
            if !seen.insert(value) || value == expected {
                continue;
            }
            let ValueDef::Param(block, slot) = func.dfg.value_def(value) else {
                return false;
            };
            let mut has_input = false;
            for pred in cfg.pred_iter(block) {
                for target in func.dfg.insts[pred.inst]
                    .branch_destination(&func.dfg.jump_tables, &func.dfg.exception_tables)
                {
                    if target.block(&func.dfg.value_lists) != block {
                        continue;
                    }
                    let Some(BlockArg::Value(incoming)) = target.args(&func.dfg.value_lists).nth(slot)
                    else {
                        return false;
                    };
                    let incoming = func.dfg.resolve_aliases(incoming);
                    edges.push((value, incoming));
                    pending.push(incoming);
                    has_input = true;
                }
            }
            if !has_input {
                return false;
            }
        }

        // An invariant carried by a self-referential phi is valid only when
        // all leaves match, and every traversed phi reaches that real origin.
        let mut anchored = HashSet::from([expected]);
        loop {
            let prior = anchored.len();
            for (value, incoming) in &edges {
                if anchored.contains(incoming) {
                    anchored.insert(*value);
                }
            }
            if anchored.len() == prior {
                return seen.is_subset(&anchored);
            }
        }
    }

    #[test]
    fn native_scalar_i64_range_emits_exact_checkpoint_and_checked_transfers() {
        let build = crate::tests::in_memory_build(RANGE);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let key = "m0::summarize_range";
        let graph = checked_scalar_register_graph(&build.program, &build.program.functions[key])
            .unwrap();
        let range = single_loop(&graph);
        assert!(matches!(
            graph.instructions()[range.latch.unwrap()],
            ScalarRegisterOp::LoopNext { header } if header == range.header
        ));
        let (func, emitted) = lower(&mut compiler, key);
        assert_eq!(emitted, graph.instructions().len());
        let cfg = cranelift_codegen::flowgraph::ControlFlowGraph::with_function(&func);
        let entry = func.layout.entry_block().unwrap();
        let args = func.dfg.block_params(entry);
        let cancel = compiler
            .runtime
            .imports
            .iter()
            .find(|entry| entry.name == "wang_cancel_check")
            .and_then(|entry| entry.bound)
            .expect("ordinary native cancellation symbol")
            .as_u32();

        let heads = func
            .layout
            .blocks()
            .filter_map(|block| {
                let (cmp, cond) = integer_branch(&func, block)?;
                (cond == IntCC::SignedLessThan).then_some((block, cmp))
            })
            .collect::<Vec<_>>();
        let [(header, guard)] = heads.as_slice() else {
            panic!("expected a single signed exclusive range guard");
        };
        let cursor = call_arg(&func, *guard, 0);
        assert!(
            only_ssa_origin(&func, &cfg, call_arg(&func, *guard, 1), args[1]),
            "each limit predecessor must preserve the original captured end argument"
        );
        let ValueDef::Param(cursor_header, cursor_slot) = func.dfg.value_def(cursor) else {
            panic!("cursor must be a loop-header SSA argument");
        };
        assert_eq!(cursor_header, *header);
        let header_args = func.dfg.block_params(*header);
        assert_eq!(header_args[cursor_slot], cursor);
        assert!(header_args.iter().filter(|&&v| func.dfg.value_type(v) == types::I64).count() >= 2,
            "cursor and accumulator must cross the backedge");
        let edges = successors(&func, *header);
        let [poll, leave] = edges.as_slice() else {
            panic!("range guard needs distinct accepted and exhausted edges");
        };
        let calls = func
            .layout
            .blocks()
            .flat_map(|block| direct_calls(&func, block).into_iter().map(move |call| (block, call)))
            .collect::<Vec<_>>();
        let [(where_called, (check, actual_target))] = calls.as_slice() else {
            panic!("only the graph's iteration edge may call the native poll");
        };
        assert_eq!(where_called, poll);
        assert_eq!(*actual_target, cancel);
        let stop = func.layout.last_inst(*poll).unwrap();
        assert_eq!(func.dfg.insts[stop].opcode(), Opcode::Brif);
        let ValueDef::Result(pred, _) = func.dfg.value_def(call_arg(&func, stop, 0)) else {
            panic!("missing worker TLS poll predicate");
        };
        assert!(matches!(
            &func.dfg.insts[pred],
            InstructionData::IntCompare { opcode: Opcode::Icmp, cond: IntCC::NotEqual, .. }
        ));
        assert_eq!(call_arg(&func, pred, 0), call_result(&func, *check));
        assert_eq!(constant(&func, call_arg(&func, pred, 1)), 0);
        let exits = successors(&func, *poll);
        let [cancelled, enter] = exits.as_slice() else {
            panic!("poll must guard the body");
        };
        assert_ne!(cancelled, leave);
        assert_eq!(successors(&func, *enter).len(), 1);
        let abort = func.layout.last_inst(*cancelled).unwrap();
        let done = func.layout.last_inst(*leave).unwrap();
        assert_eq!(func.dfg.insts[abort].opcode(), Opcode::Return);
        assert_eq!(func.dfg.insts[done].opcode(), Opcode::Return);
        assert_eq!(constant(&func, call_arg(&func, abort, 0)), 0);
        assert_ne!(call_arg(&func, done, 0), call_arg(&func, abort, 0));

        let latches = func
            .layout
            .blocks()
            .filter(|&block| successors(&func, block) == [*header])
            .filter_map(|block| {
                let inc = func.layout.block_insts(block).find(|&inst| {
                    func.dfg.insts[inst].opcode() == Opcode::Iadd
                })?;
                Some((block, inc))
            })
            .collect::<Vec<_>>();
        let [(latch, inc)] = latches.as_slice() else {
            panic!("only the selected latch may increment the induction variable");
        };
        assert!(only_ssa_origin(&func, &cfg, call_arg(&func, *inc, 0), cursor));
        assert_eq!(constant(&func, call_arg(&func, *inc, 1)), 1,
            "the actual CLIF induction increment must be exactly one");
        let next_cursor = func.dfg.inst_results(*inc)[0];
        let mut cursor_edges = [0; 2];
        for pred in cfg.pred_iter(*header) {
            for target in func.dfg.insts[pred.inst]
                .branch_destination(&func.dfg.jump_tables, &func.dfg.exception_tables)
            {
                if target.block(&func.dfg.value_lists) != *header {
                    continue;
                }
                let Some(BlockArg::Value(word)) = target.args(&func.dfg.value_lists).nth(cursor_slot)
                else {
                    panic!("missing real cursor argument on an incoming edge");
                };
                let back = usize::from(pred.block == *latch);
                cursor_edges[back] += 1;
                let expected = if back == 0 { args[0] } else { next_cursor };
                assert!(only_ssa_origin(&func, &cfg, word, expected));
            }
        }
        assert_eq!(cursor_edges, [1, 1], "one captured start edge and one real latch edge");

        // The two branch predicates compare against distinct originating
        // arguments. Compare actual branch successors, not block numbers.
        for (param, destination) in [(args[2], *latch), (args[3], *leave)] {
            let taken = func.layout.blocks().find_map(|block| {
                let (cmp, cond) = integer_branch(&func, block)?;
                if cond == IntCC::Equal
                    && only_ssa_origin(&func, &cfg, call_arg(&func, cmp, 1), param)
                {
                    Some(successors(&func, block)[0])
                } else {
                    None
                }
            }).expect("checked continue/break branch");
            assert_eq!(successors(&func, taken), [destination]);
        }
    }

    const WHILE: &str = include_str!("../../../tests/fixtures/SharedNativeScalarWhile.wang");

    #[test]
    fn native_scalar_i64_while_emits_true_edge_poll_and_checked_transfers() {
        use ScalarRegisterOp::*;
        let build = crate::tests::in_memory_build(WHILE);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let key = "m0::summarize_while";
        let graph = checked_scalar_register_graph(&build.program, &build.program.functions[key])
            .unwrap();
        let while_loop = single_loop(&graph);
        assert!(while_loop.cursor.is_none());
        assert!(matches!(
            graph.instructions()[while_loop.latch.unwrap()],
            LoopNext { header } if header == while_loop.header
        ));
        let (func, emitted) = lower(&mut compiler, key);
        assert_eq!(emitted, graph.instructions().len());
        let cfg = cranelift_codegen::flowgraph::ControlFlowGraph::with_function(&func);
        let entry = func.layout.entry_block().unwrap();
        let args = func.dfg.block_params(entry);
        let cancel = compiler
            .runtime
            .imports
            .iter()
            .find(|entry| entry.name == "wang_cancel_check")
            .and_then(|entry| entry.bound)
            .expect("ordinary native cancellation symbol")
            .as_u32();

        let guards = func.layout.blocks().filter_map(|block| {
            let (cmp, cond) = integer_branch(&func, block)?;
            (cond == IntCC::SignedLessThan).then_some((block, cmp))
        }).collect::<Vec<_>>();
        let [(header, guard)] = guards.as_slice() else {
            panic!("one signed checked condition");
        };
        assert!(only_ssa_origin(&func, &cfg, call_arg(&func, *guard, 1), args[0]));
        assert!(matches!(
            func.dfg.value_def(call_arg(&func, *guard, 0)),
            ValueDef::Param(block, _) if block == *header
        ));
        let edges = successors(&func, *header);
        let [poll, leave] = edges.as_slice() else { panic!("condition needs two exact edges"); };
        let calls = func.layout.blocks()
            .flat_map(|block| direct_calls(&func, block).into_iter().map(move |call| (block, call)))
            .collect::<Vec<_>>();
        let [(called_from, (check, target))] = calls.as_slice() else {
            panic!("only the selected body-entry edge may call the runtime poll");
        };
        assert_eq!((called_from, *target), (poll, cancel));
        let stop = func.layout.last_inst(*poll).unwrap();
        let ValueDef::Result(predicate, _) = func.dfg.value_def(call_arg(&func, stop, 0)) else {
            panic!("poll must branch on its own result");
        };
        assert_eq!(call_arg(&func, predicate, 0), call_result(&func, *check));
        let after_poll = successors(&func, *poll);
        let [cancelled, enter] = after_poll.as_slice() else { panic!("poll must bypass the body"); };
        assert_ne!(cancelled, leave);
        assert_eq!(func.dfg.insts[func.layout.last_inst(*cancelled).unwrap()].opcode(), Opcode::Return);
        assert_eq!(func.dfg.insts[func.layout.last_inst(*leave).unwrap()].opcode(), Opcode::Return);
        assert_eq!(successors(&func, *enter).len(), 1, "allowed poll edge enters the body");

        let branch_destination = |arg| {
            func.layout.blocks().find_map(|block| {
                let (cmp, cond) = integer_branch(&func, block)?;
                (cond == IntCC::Equal
                    && only_ssa_origin(&func, &cfg, call_arg(&func, cmp, 1), arg))
                    .then(|| successors(&func, block)[0])
            }).expect("one checked transfer predicate")
        };
        let keep_going = branch_destination(args[1]);
        let latch = successors(&func, keep_going);
        assert_eq!(latch.len(), 1);
        assert_eq!(successors(&func, latch[0]), [*header]);
        assert!(!func.layout.block_insts(latch[0]).any(|inst| {
            func.dfg.insts[inst].opcode() == Opcode::Iadd
        }), "while backedge must not synthesize an induction step");
        assert_eq!(successors(&func, branch_destination(args[2])), [*leave]);
        let early = branch_destination(args[3]);
        assert_eq!(func.dfg.insts[func.layout.last_inst(early).unwrap()].opcode(), Opcode::Return);
        assert_ne!(early, *leave);
    }

    #[test]
    fn native_scalar_while_keeps_wider_graphs_and_selected_cases_structured() {
        let controls = r#"
            fn guard(i: int, n: int) -> bool { return i < n; }
            fn while_with_call(n: int) -> int {
                var s: int = 0;
                while (guard(s, n)) { s += 1; }
                return s;
            }
            fn while_with_division(n: int) -> int {
                var s: int = 0;
                while (s / 2 < n) { s += 1; }
                return s;
            }
            fn nested_while(n: int) -> int {
                var i: int = 0;
                while (i < n) {
                    var j: int = 0;
                    while (j < i) { j += 1; }
                    i += 1;
                }
                return i;
            }
            fn while_without_latch(n: int) -> int {
                var i: int = 0;
                while (i < n) { return i; }
                return -1;
            }
            @Test
            fn selected_while_case() { AssertEq(summarize_while(5, 2, 8, 8), 13); }
            fn main() {
                Io.Println(while_with_call(3));
                Io.Println(while_with_division(2));
                Io.Println(nested_while(3));
                Io.Println(while_without_latch(3));
                Io.Println(summarize_while(5, 2, 8, 8));
            }
        "#;
        let (worker, _) = WHILE.split_once("fn main()").unwrap();
        let build = crate::tests::in_memory_build(&format!("{worker}\n{controls}"));
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        for name in ["while_with_call", "while_with_division"] {
            let key = format!("m0::{name}");
            let f = &build.program.functions[&key];
            let graph = checked_scalar_register_graph(&build.program, f)
                .expect("real verified graph beyond selected native scope");
            assert_eq!(CheckedLoops::checked(&graph).is_some(), name == "while_with_call");
            assert!(compiler.scalar_register_plan(f, &compiler.funcs[&key].1, false).is_none(),
                "{name} must not widen actual native admission");
            assert_eq!(lower(&mut compiler, &key).1, 0);
        }

        for (name, count) in [("nested_while", 2), ("while_without_latch", 1)] {
            let key = format!("m0::{name}");
            let graph = checked_scalar_register_graph(&build.program, &build.program.functions[&key]).unwrap();
            assert_eq!(CheckedLoops::checked(&graph).unwrap().regions.len(), count);
            assert_eq!(lower(&mut compiler, &key).1, graph.instructions().len());
        }

        let tests = select_tests(&build.program, None).unwrap();
        assert_eq!(tests.len(), 1);
        let mut native_case = AotCompiler::new(&build, false, None, tests, false).unwrap();
        let key = "m0::summarize_while";
        assert!(native_case.funcs.contains_key(key));
        assert_eq!(lower(&mut native_case, key).1, 0);
    }

    #[test]
    fn native_scalar_i64_range_keeps_other_loop_and_case_modes_structured() {
        let controls = r#"
            fn passthrough(i: int) -> int { return i; }

            fn bounds_with_call(n: int) -> int {
                var s: int = 0;
                for i in 0..passthrough(n) { s += i; }
                return s;
            }

            fn nested_ranges(n: int) -> int {
                var s: int = 0;
                for i in 0..n { for j in 0..n { s += i + j; } }
                return s;
            }

            fn while_before_condition(n: int) -> int {
                var s: int = 0;
                while (passthrough(s) < n) { s += 1; }
                return s;
            }

            fn divides_by_three(n: int) -> int {
                var s: int = 0;
                for i in 0..n { s += i / 3; }
                return s;
            }

            fn remainder_by_three(n: int) -> int {
                var s: int = 0;
                for i in 0..n { s += i % 3; }
                return s;
            }

            fn returns_without_a_latch(n: int) -> int {
                for i in 0..n { return i; }
                return -1;
            }

            fn returns_with_a_local_owner(n: int) -> int {
                let held: Arc<int> = Arc.New(n);
                for i in 0..n { if (i == 2) { return held.Get(); } }
                return 0;
            }

            @Test
            fn one_range_case() { AssertEq(summarize_range(2, 2, 0, 0), 0); }
        "#;
        let (worker, _) = RANGE.split_once("fn main()").unwrap();
        let roots = r#"
            fn main() {
                Io.Println(bounds_with_call(3));
                Io.Println(nested_ranges(2));
                Io.Println(while_before_condition(3));
                Io.Println(divides_by_three(3));
                Io.Println(remainder_by_three(3));
                Io.Println(returns_without_a_latch(3));
                Io.Println(returns_with_a_local_owner(3));
            }
        "#;
        let build = crate::tests::in_memory_build(&format!("{worker}\n{controls}\n{roots}"));
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        for name in [
            "bounds_with_call",
            "while_before_condition",
        ] {
            let key = format!("m0::{name}");
            assert!(checked_scalar_register_graph(&build.program, &build.program.functions[&key])
                .is_some(), "{name} is a real verified graph outside native admission");
            assert!(compiler.funcs.contains_key(&key), "{name} must be retained by the real main");
            assert_eq!(lower(&mut compiler, &key).1, 0, "{name} must keep structured lowering");
        }

        let nested = "m0::nested_ranges";
        let graph = checked_scalar_register_graph(&build.program, &build.program.functions[nested]).unwrap();
        assert_eq!(CheckedLoops::checked(&graph).unwrap().regions.len(), 2);
        assert_eq!(lower(&mut compiler, nested).1, graph.instructions().len());

        let no_latch = "m0::returns_without_a_latch";
        let f = &compiler.program.functions[no_latch];
        let verified = checked_scalar_register_graph(compiler.program, f).unwrap();
        assert!(verified.instructions().iter()
            .any(|op| matches!(op, ScalarRegisterOp::RangeStart { .. })));
        assert!(!verified.instructions().iter()
            .any(|op| matches!(op, ScalarRegisterOp::LoopNext { .. })));
        assert!(compiler.funcs.contains_key(no_latch));
        assert!(single_loop(&verified).latch.is_none());
        assert_eq!(lower(&mut compiler, no_latch).1, verified.instructions().len());

        let owner = "m0::returns_with_a_local_owner";
        assert!(compiler.funcs.contains_key(owner));
        assert!(checked_scalar_register_graph(&build.program, &build.program.functions[owner])
            .is_none(), "an owning return path must not receive a scalar graph");
        assert!(compiler.scalar_register_plan(
            &compiler.program.functions[owner],
            &compiler.funcs[owner].1,
            false,
        ).is_none());

        let selected = select_tests(&build.program, None).unwrap();
        assert_eq!(selected.len(), 1);
        let native_case = AotCompiler::new(&build, false, None, selected, false).unwrap();
        let key = "m0::summarize_range";
        assert!(native_case.funcs.contains_key(key), "the real case retains its loop helper");
        assert!(native_case.scalar_register_plan(
            &native_case.program.functions[key],
            &native_case.funcs[key].1,
            false,
        ).is_none(), "the selected case keeps the ordinary loop path");
    }

    #[test]
    fn native_scalar_i64_range_healthy_fixture_enters_the_vm_graph() {
        let project = wang_core::driver::build_sources(
            "main.wang",
            &[("main.wang".into(), RANGE.into())],
        ).unwrap();
        let analysis = wang_core::AnalysisSink::new();
        let mut vm = wang_core::Vm::new(wang_core::BufferHost::new());
        vm.attach_analysis(analysis.clone());
        vm.load(project, false).unwrap();
        assert_eq!(vm.run().unwrap(), 0);
        assert_eq!(vm.host().out, "-4\n0\n0\n4\n9223372036854775806\n");
        assert_eq!(analysis.snapshot().register_calls, 5);
    }


    const MIXED_LOOPS: &str = include_str!("../../../tests/fixtures/SharedNativeScalarMixedLoops.wang");
    const MIXED_OUTPUT: &str = "12\n9\n106\n6\n0\n8\n-1\n";

    #[test]
    fn native_scalar_mixed_loops_keep_each_verified_poll_and_latch_local() {
        let build = crate::tests::in_memory_build(MIXED_LOOPS);
        let mut compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        let program = build.program.as_ref();
        for (key, layout) in [
            ("m0::woven", &[(true, true), (false, true), (false, true), (true, true)][..]),
            ("m0::latchless", &[(false, false), (true, false)][..]),
        ] {
            let graph = checked_scalar_register_graph(program, &program.functions[key]).unwrap();
            let loops = CheckedLoops::checked(&graph).unwrap();
            let shape: Vec<_> = loops.regions.iter().map(|region|
                (region.cursor.is_some(), region.latch.is_some())).collect();
            assert_eq!(shape.as_slice(), layout, "{key}");
            for region in &loops.regions {
                // The actual graph check and (if present) latch name their
                // own region, even when nested or directly after another exit.
                assert_eq!(loops.at(region.check).unwrap().header, region.header);
                if let Some(latch) = region.latch {
                    assert_eq!(loops.at(latch).unwrap().header, region.header);
                    assert!(matches!(graph.instructions()[latch],
                        ScalarRegisterOp::LoopNext { header } if header == region.header));
                }
            }

            let (func, emitted) = lower(&mut compiler, key);
            assert_eq!(emitted, graph.instructions().len(), "{key} must execute verified code");
            // The runtime import is bound lazily by actual lowering.
            let poll = compiler.runtime.imports.iter().find(|entry| entry.name == "wang_cancel_check")
                .and_then(|entry| entry.bound).expect("lowered loop binds its cancel poll").as_u32();
            let cfg = cranelift_codegen::flowgraph::ControlFlowGraph::with_function(&func);
            let polls: Vec<_> = func.layout.blocks().flat_map(|block|
                direct_calls(&func, block).into_iter().map(move |(call, id)| (block, call, id))
            ).collect();
            assert_eq!(polls.len(), layout.len(), "{func}");
            let mut stop = None;
            let mut guards = HashSet::new();
            for (block, call, id) in polls {
                assert_eq!(id, poll, "{func}");
                let preds: Vec<_> = cfg.pred_iter(block).map(|pred| pred.block).collect();
                let [guard] = preds.as_slice() else { panic!("poll must have one local true edge: {func}"); };
                assert!(guards.insert(*guard));
                let entering = successors(&func, *guard);
                let [enter, leave] = entering.as_slice() else { panic!("{func}"); };
                assert_eq!(*enter, block, "{func}");
                assert_ne!(enter, leave, "{func}");
                let (predicate, condition) = integer_branch(&func, block).expect("cancel predicate");
                assert_eq!(condition, IntCC::NotEqual);
                assert_eq!(call_arg(&func, predicate, 0), call_result(&func, call));
                let edges = successors(&func, block);
                let [aborted, body] = edges.as_slice() else { panic!("{func}"); };
                assert_ne!(aborted, body);
                assert_ne!(leave, body);
                if let Some(previous) = stop { assert_eq!(*aborted, previous); }
                stop = Some(*aborted);
            }
            let failure = func.layout.last_inst(stop.unwrap()).unwrap();
            assert_eq!(func.dfg.insts[failure].opcode(), Opcode::Return);
            assert_eq!(constant(&func, call_arg(&func, failure, 0)), 0);
        }
    }

    #[test]
    fn mixed_loop_fixture_checks_exact_vm_results_and_verified_register_entry() {
        let project = wang_core::driver::build_sources(
            "main.wang", &[("main.wang".into(), MIXED_LOOPS.into())],
        ).unwrap();
        let analysis = wang_core::AnalysisSink::new();
        let mut vm = wang_core::Vm::new(wang_core::BufferHost::new());
        vm.attach_analysis(analysis.clone());
        vm.load(project, false).unwrap();
        assert_eq!(vm.run().unwrap(), 0);
        assert_eq!(vm.host().out, MIXED_OUTPUT);
        assert_eq!(analysis.snapshot().register_calls, 7);
    }

    const INTEGER_CASTS: &str = include_str!("../../../tests/fixtures/SharedNativeScalarCasts.wang");

    #[test]
    fn native_scalar_loop_integer_fault_has_no_result_or_backedge() {
        let source = r#"
            fn collect(lo: int64, limit: int64, divisor: int64) -> int64 {
                var score: int64 = 0;
                for cursor in lo..limit {
                    score = score + (cursor / divisor);
                    score = score + (cursor % divisor);
                }
                return score;
            }
            fn only_mod(lo: int64, limit: int64, divisor: int64) -> int64 {
                var score: int64 = 0;
                for cursor in lo..limit { score = score + (cursor % divisor); }
                return score;
            }
            fn main() {
                Io.Println(collect(2, 5, 2));
                Io.Println(collect(4, 2, 0));
                let min: int64 = -9223372036854775807 - 1;
                let next = min + 1;
                let neg: int64 = -1;
                Io.Println(collect(min, next, neg));
            }
        "#;
        let build = crate::tests::in_memory_build(source);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let runtime_id = |id| match id {
            RuntimeId::Slot(index) => compiler.runtime.imports[index].bound.unwrap().as_u32(),
            RuntimeId::Bound(id) => id.as_u32(),
        };
        let fail = runtime_id(compiler.runtime.fail);
        let cancel = runtime_id(compiler.runtime.cancel_check);
        let graph = checked_scalar_register_graph(&build.program, &build.program.functions["m0::collect"]).unwrap();
        assert!(CheckedLoops::checked(&graph).unwrap().terminal_numeric);
        let (func, emitted) = lower(&mut compiler, "m0::collect");
        assert_eq!(emitted, graph.instructions().len(), "emit the whole checked scalar graph");

        let calls = func.layout.blocks().flat_map(|block|
            direct_calls(&func, block).into_iter().map(move |(inst, id)| (block, inst, id)))
            .collect::<Vec<_>>();
        assert_eq!(calls.iter().filter(|(_, _, id)| *id == cancel).count(), 1);
        assert_eq!(calls.iter().filter(|(_, _, id)| *id == fail).count(), 2);
        assert_eq!(calls.len(), 3);
        let mut valid_ops = Vec::new();
        for &(error, _, id) in &calls {
            if id != fail { continue; }
            assert_eq!(func.dfg.insts[func.layout.last_inst(error).unwrap()].opcode(), Opcode::Trap);
            assert!(successors(&func, error).is_empty(), "a returned fatal hook cannot rejoin the graph");
            let guards = func.layout.blocks().filter(|&block|
                successors(&func, block).first() == Some(&error)).collect::<Vec<_>>();
            let [guard] = guards.as_slice() else { panic!("one invalid predicate edge per failure") };
            let edges = successors(&func, *guard);
            let [bad, valid] = edges.as_slice() else { panic!("distinct zero and valid paths") };
            assert_eq!(*bad, error);
            let operation = func.layout.block_insts(*valid).map(|inst| func.dfg.insts[inst].opcode())
                .find(|op| matches!(op, Opcode::Sdiv | Opcode::Srem)).expect("machine operation only on valid branch");
            valid_ops.push(operation);
        }
        assert!(valid_ops.contains(&Opcode::Sdiv) && valid_ops.contains(&Opcode::Srem));

        let mut vm = wang_core::Vm::new(wang_core::BufferHost::new());
        vm.load(build.program.clone(), false).unwrap();
        assert_eq!(vm.run().unwrap(), 0);
        assert_eq!(vm.host().out, "5\n0\n-9223372036854775808\n");
        for (name, trap) in [
            ("collect", NumericTrap::ZeroDivisor),
            ("only_mod", NumericTrap::ZeroDivisor),
        ] {
            let result = vm.run_function(0, name, vec![
                wang_core::Value::Int(2), wang_core::Value::Int(3), wang_core::Value::Int(0),
            ]).unwrap_err();
            assert_eq!(result.len(), 1);
            assert!(result[0].message.contains(trap.message()), "{result:?}");
        }
    }

    #[test]
    fn native_scalar_int32_loops_execute_shared_graph_with_typed_wrapping() {
        let source = r#"
            fn fold_range(start: int64, end: int64, seed: int32, step: int32) -> int32 {
                var score: int32 = seed;
                for index in start..end { score = score + step; }
                return score;
            }
            fn fold_while(count: int32, seed: int32, step: int32) -> int32 {
                let zero: int32 = 0;
                let one: int32 = 1;
                var remaining: int32 = count;
                var score: int32 = seed;
                while (remaining > zero) {
                    remaining = remaining - one;
                    score = score + step;
                }
                return score;
            }
            fn used(n: int32) -> int32 { return n; }
            fn declined(end: int64, seed: int32) -> int32 {
                var score: int32 = seed;
                for index in 0..end { score = used(score); }
                return score;
            }
            fn main() {
                Io.Println(fold_range(0, 2, 2147483646, 1));
                Io.Println(fold_range(2, 0, 7, 1));
                let seed: int32 = -2147483647;
                let step: int32 = -1;
                Io.Println(fold_while(2, seed, step));
                Io.Println(fold_while(0, 6, step));
                Io.Println(declined(1, 9));
            }
        "#;
        let build = crate::tests::in_memory_build(source);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let cancel = compiler.runtime.imports.iter().find(|entry| entry.name == "wang_cancel_check")
            .and_then(|entry| entry.bound).unwrap().as_u32();
        let width = Integer::Signed(IntTy::I32);
        for key in ["m0::fold_range", "m0::fold_while"] {
            let graph = checked_scalar_register_graph(&build.program, &build.program.functions[key]).unwrap();
            let region = single_loop(&graph);
            assert_eq!(region.cursor.is_some(), key == "m0::fold_range");
            assert_eq!(graph.result(), ScalarRegisterKind::Integer(width));
            assert!(graph.instructions().iter().any(|op| matches!(op,
                ScalarRegisterOp::Binary { operator: BinOp::Add, width: Some(actual), .. }
                    if *actual == width)));
            let (func, count) = lower(&mut compiler, key);
            assert_eq!(count, graph.instructions().len(), "entire checked graph is emitted");
            let calls = func.layout.blocks().flat_map(|bb| direct_calls(&func, bb))
                .map(|(_, target)| target).collect::<Vec<_>>();
            assert_eq!(calls, [cancel], "only the body-entry cancellation check");
            assert!(func.layout.blocks().flat_map(|bb| func.layout.block_insts(bb))
                .any(|inst| func.dfg.insts[inst].opcode() == Opcode::Ireduce
                    && func.dfg.value_type(func.dfg.inst_results(inst)[0]) == types::I32));
        }
        let declined = "m0::declined";
        assert!(checked_scalar_register_graph(&build.program, &build.program.functions[declined])
            .expect("the negative is checked and register-executable").instructions().iter()
            .any(|op| matches!(op, ScalarRegisterOp::Call { .. })));
        assert_eq!(lower(&mut compiler, declined).1, 0, "narrow CFG does not admit calls");

        let mut vm = wang_core::Vm::new(wang_core::BufferHost::new());
        vm.load(build.program.clone(), false).unwrap();
        assert_eq!(vm.run().unwrap(), 0);
        assert_eq!(vm.host().out, "-2147483648\n7\n2147483647\n6\n9\n");
    }

    #[test]
    fn scalar_integer_cast_native_branches_keep_the_written_narrow_width() {
        let build = crate::tests::in_memory_build(INTEGER_CASTS);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let key = "m0::cast_path";
        let graph = checked_scalar_register_graph(compiler.program, &compiler.program.functions[key])
            .unwrap();
        let kinds = graph.register_kinds();
        let casts = graph.instructions().iter().filter_map(|op| match *op {
            ScalarRegisterOp::CastInteger { dst, input } =>
                Some((kinds[input.index()].ty(), kinds[dst.index()].ty())),
            _ => None,
        }).collect::<Vec<_>>();
        use wang_core::types::UIntTy;
        assert_eq!(casts, [
            (Type::Int(IntTy::I64), Type::Int(IntTy::I8)),
            (Type::Int(IntTy::I8), Type::Int(IntTy::I64)),
            (Type::UInt(UIntTy::U64), Type::UInt(UIntTy::U8)),
            (Type::UInt(UIntTy::U8), Type::Int(IntTy::I64)),
        ]);

        let expected_count = graph.instructions().len();
        let (func, emitted) = lower(&mut compiler, key);
        assert_eq!(emitted, expected_count);
        let cfg = cranelift_codegen::flowgraph::ControlFlowGraph::with_function(&func);
        let entry = func.layout.entry_block().unwrap();
        let args = func.dfg.block_params(entry);
        let branch = func.layout.last_inst(entry).unwrap();
        assert_eq!(func.dfg.insts[branch].opcode(), Opcode::Brif);
        assert!(only_ssa_origin(&func, &cfg, call_arg(&func, branch, 0), args[0]));
        let arms = successors(&func, entry);
        let [signed, unsigned] = arms.as_slice() else {
            panic!("each checked conversion needs its own selected path");
        };
        assert_ne!(signed, unsigned);

        for (block, source, extension) in [
            (*signed, args[1], Opcode::Sextend),
            (*unsigned, args[2], Opcode::Uextend),
        ] {
            let ret = func.layout.last_inst(block).unwrap();
            assert_eq!(func.dfg.insts[ret].opcode(), Opcode::Return);
            assert!(successors(&func, block).is_empty());
            let result = call_arg(&func, ret, 0);
            let ValueDef::Result(extend, _) = func.dfg.value_def(result) else {
                panic!("the selected arm returns its own extended cast");
            };
            assert_eq!(func.layout.inst_block(extend), Some(block));
            assert_eq!(func.dfg.insts[extend].opcode(), extension);
            assert_eq!(func.dfg.value_type(result), types::I64);
            let narrow = call_arg(&func, extend, 0);
            let ValueDef::Result(reduce, _) = func.dfg.value_def(narrow) else {
                panic!("extension must consume the written narrow width");
            };
            assert_eq!(func.layout.inst_block(reduce), Some(block));
            assert_eq!(func.dfg.insts[reduce].opcode(), Opcode::Ireduce);
            assert_eq!(func.dfg.value_type(narrow), types::I8);
            assert!(only_ssa_origin(&func, &cfg, call_arg(&func, reduce, 0), source));
            for op in [Opcode::Ireduce, Opcode::Sextend, Opcode::Uextend] {
                assert_eq!(
                    func.layout.block_insts(block).filter(|&i| func.dfg.insts[i].opcode() == op).count(),
                    (op == Opcode::Ireduce || op == extension) as usize,
                );
            }
        }

        for key in ["m0::signed_word", "m0::unsigned_word"] {
            let graph = checked_scalar_register_graph(
                compiler.program, &compiler.program.functions[key],
            ).unwrap();
            let expected = graph.instructions().len();
            let (func, emitted) = lower(&mut compiler, key);
            assert_eq!(emitted, expected);
            let entry = func.layout.entry_block().unwrap();
            let ret = func.layout.last_inst(entry).unwrap();
            assert_eq!(func.dfg.insts[ret].opcode(), Opcode::Return);
            assert_eq!(call_arg(&func, ret, 0), func.dfg.block_params(entry)[0]);
            assert!(!reaches_opcode(&func, entry, Opcode::Ireduce));
        }
    }

    #[test]
    fn scalar_integer_cast_vm_selected_paths_preserve_signed_and_unsigned_words() {
        let project = wang_core::driver::build_sources(
            "main.wang", &[("main.wang".into(), INTEGER_CASTS.into())],
        ).unwrap();
        let analysis = wang_core::AnalysisSink::new();
        let mut vm = wang_core::Vm::new(wang_core::BufferHost::new());
        vm.attach_analysis(analysis.clone());
        vm.load(project, false).unwrap();
        assert_eq!(vm.run().unwrap(), 0);
        assert_eq!(vm.host().out, "-126\n130\n-1\n18446744073709551615\n");
        assert_eq!(analysis.snapshot().register_calls, 4);
    }

    const RANGE_RETURNS: &str =
        include_str!("../../../tests/fixtures/SharedNativeScalarRangeReturns.wang");

    #[test]
    fn native_scalar_i64_range_return_emits_two_distinct_typed_terminal_edges() {
        let build = crate::tests::in_memory_build(RANGE_RETURNS);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let key = "m0::route_range";
        let graph = checked_scalar_register_graph(&build.program, &build.program.functions[key])
            .unwrap();
        let range = single_loop(&graph);
        assert_eq!(
            graph.instructions()[range.header + 1..range.latch.unwrap()]
                .iter()
                .filter(|op| matches!(op, ScalarRegisterOp::Return(_)))
                .count(),
            2,
            "both returns are inside the real checked loop"
        );
        let (func, emitted) = lower(&mut compiler, key);
        assert_eq!(emitted, graph.instructions().len());
        let cfg = cranelift_codegen::flowgraph::ControlFlowGraph::with_function(&func);
        let dom = cranelift_codegen::dominator_tree::DominatorTree::with_function(&func, &cfg);
        let args = func.dfg.block_params(func.layout.entry_block().unwrap());
        let guards = func.layout.blocks().filter_map(|block| {
            let (cmp, cond) = integer_branch(&func, block)?;
            (cond == IntCC::SignedLessThan).then_some((block, cmp))
        }).collect::<Vec<_>>();
        let [(header, guard)] = guards.as_slice() else {
            panic!("one signed exclusive-limit range guard");
        };
        let cursor = call_arg(&func, *guard, 0);
        assert!(only_ssa_origin(&func, &cfg, call_arg(&func, *guard, 1), args[1]));
        let entries = successors(&func, *header);
        let [poll, exhaust] = entries.as_slice() else {
            panic!("only the true range edge may poll");
        };
        let cancel_id = compiler.runtime.imports.iter()
            .find(|item| item.name == "wang_cancel_check")
            .and_then(|item| item.bound).unwrap().as_u32();
        let calls = func.layout.blocks().flat_map(|block| {
            direct_calls(&func, block).into_iter().map(move |call| (block, call))
        }).collect::<Vec<_>>();
        let [(poll_block, (checked_flag, actual_id))] = calls.as_slice() else {
            panic!("the body-entry cancellation check is the only call");
        };
        assert_eq!(poll_block, poll);
        assert_eq!(*actual_id, cancel_id);
        let (cmp, condition) = integer_branch(&func, *poll).unwrap();
        assert_eq!(condition, IntCC::NotEqual);
        assert_eq!(call_arg(&func, cmp, 0), call_result(&func, *checked_flag));
        assert_eq!(constant(&func, call_arg(&func, cmp, 1)), 0);
        let exits = successors(&func, *poll);
        let [cancel, enter] = exits.as_slice() else {
            panic!("the existing native cancel exit must guard the body");
        };

        let mut returned = HashSet::new();
        for (which, payload, operator) in [(args[3], args[6], Opcode::Iadd), (args[4], args[7], Opcode::Isub)] {
            let hits = func.layout.blocks().filter(|&block| {
                integer_branch(&func, block).is_some_and(|(cmp, cond)| {
                    cond == IntCC::Equal
                        && only_ssa_origin(&func, &cfg, call_arg(&func, cmp, 0), cursor)
                        && only_ssa_origin(&func, &cfg, call_arg(&func, cmp, 1), which)
                })
            }).collect::<Vec<_>>();
            let [branch] = hits.as_slice() else {
                panic!("each early return keeps its checked predicate");
            };
            let targets = successors(&func, *branch);
            let [take, skip] = targets.as_slice() else {
                panic!("the return needs separate selected and unselected edges");
            };
            assert_ne!(take, skip);
            assert!(dom.dominates(*enter, *take, &func.layout));
            assert!(returned.insert(*take), "two distinct explicit native returns");
            assert!(successors(&func, *take).is_empty(), "return cannot enter body, latch or exit");
            let ret = func.layout.last_inst(*take).unwrap();
            assert_eq!(func.dfg.insts[ret].opcode(), Opcode::Return);
            let value = call_arg(&func, ret, 0);
            assert_eq!(func.dfg.value_type(value), types::I64);
            let ValueDef::Result(compute, _) = func.dfg.value_def(value) else {
                panic!("the returned value is the selected branch's computed result");
            };
            assert_eq!(func.layout.inst_block(compute), Some(*take));
            assert_eq!(func.dfg.insts[compute].opcode(), operator);
            assert!(only_ssa_origin(&func, &cfg, call_arg(&func, compute, 0), payload));
            assert!(only_ssa_origin(&func, &cfg, call_arg(&func, compute, 1), cursor));
        }

        assert!(returned.insert(*exhaust), "the post-range result is not an in-body return");
        let normal = func.layout.last_inst(*exhaust).unwrap();
        assert_eq!(func.dfg.insts[normal].opcode(), Opcode::Return);
        assert_eq!(func.dfg.value_type(call_arg(&func, normal, 0)), types::I64);
        assert!(returned.insert(*cancel), "cancellation is neither a selected nor a post-range result");
        let stopped = func.layout.last_inst(*cancel).unwrap();
        assert_eq!(func.dfg.insts[stopped].opcode(), Opcode::Return);
        assert_eq!(func.dfg.value_type(call_arg(&func, stopped, 0)), types::I64);
        assert_eq!(constant(&func, call_arg(&func, stopped, 0)), 0);
        assert!(successors(&func, *cancel).is_empty());
    }

    #[test]
    fn native_scalar_i64_range_return_keeps_case_separate_and_vm_results_exact() {
        let extended = format!("{RANGE_RETURNS}\n{}", r#"
            @Test
            fn one_return_case() {
                AssertEq(route_range(1, 6, 2, 4, 5, 99, 110, -72), 114);
            }
        "#);
        let build = crate::tests::in_memory_build(&extended);
        let selected = select_tests(&build.program, None).unwrap();
        assert_eq!(selected.len(), 1);
        let native_case = AotCompiler::new(&build, false, None, selected, false).unwrap();
        let key = "m0::route_range";
        let f = &native_case.program.functions[key];
        assert!(native_case.funcs.contains_key(key));
        assert!(single_loop(&checked_scalar_register_graph(native_case.program, f).unwrap())
            .latch.is_some());
        assert!(native_case.scalar_register_plan(f, &native_case.funcs[key].1, false).is_none(),
            "native case remains on its own recovery path");

        let project = wang_core::driver::build_sources(
            "main.wang",
            &[("main.wang".into(), RANGE_RETURNS.into())],
        ).unwrap();
        let analysis = wang_core::AnalysisSink::new();
        let mut vm = wang_core::Vm::new(wang_core::BufferHost::new());
        vm.attach_analysis(analysis.clone());
        vm.load(project, false).unwrap();
        assert_eq!(vm.run().unwrap(), 0);
        assert_eq!(vm.host().out, "114\n-75\n8\n15\n7\n111\n");
        assert_eq!(analysis.snapshot().register_calls, 6);
    }

    #[test]
    fn native_scalar_composed_loop_consumes_exact_casts_and_complementary_match() {
        use ScalarRegisterOp::*;
        const SOURCE: &str = include_str!("../../../tests/fixtures/SharedScalarComposedLoop.wang");
        let build = crate::tests::in_memory_build(SOURCE);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let key = "m0::composed";
        let graph = checked_scalar_register_graph(&build.program, &build.program.functions[key])
            .expect("cast and exhaustive match must share the checked loop graph");
        let loops = CheckedLoops::checked(&graph).unwrap();
        let [outer, inner] = loops.regions.as_slice() else { panic!("one nested range/while pair"); };
        assert!(outer.cursor.is_some() && inner.cursor.is_none());
        assert!(outer.check < inner.header && inner.exit <= outer.latch.unwrap());

        let ops = graph.instructions();
        let body_start = inner.check + 1;
        let inner_body = &ops[body_start..inner.latch.unwrap()];
        let signed = ScalarRegisterKind::Integer(Integer::Signed(IntTy::I64));
        let kind = |reg: ScalarRegister| graph.register_kinds()[reg.index()];
        let comparisons = |operator, input_kind| {
            inner_body.iter().filter(|op| matches!(op,
                Binary { operator: actual, left, right, dst, .. } if *actual == operator
                    && kind(*left) == input_kind && kind(*right) == input_kind
                    && kind(*dst) == ScalarRegisterKind::Bool
            )).count()
        };
        assert_eq!(comparisons(BinOp::Ne, signed), 1, "full int64 nonzero test");
        assert_eq!(comparisons(BinOp::Eq, ScalarRegisterKind::Bool), 2,
            "the guarded true and covering true are tested; final literal false is unconditional");
        assert_eq!(inner_body.windows(3).enumerate().filter(|(i, ops)| matches!(ops,
            [Const(zero, 0), If { input, equals: false, target }, Const(one, 1)]
                if zero == one && kind(*zero) == signed && kind(*input) == ScalarRegisterKind::Bool
                    && *target == body_start + *i + 3
        )).count(), 1, "the exact Bool-to-int64 cast defines one result on both edges");
        assert!(!ops.iter().any(|op| matches!(op, Call { .. }
            | Binary { operator: BinOp::Div | BinOp::Mod, .. })));

        let (func, emitted) = lower(&mut compiler, key);
        assert!(emitted > 0);
        assert_eq!(emitted, ops.len(), "this entire function must not use structured fallback");
        let cancel_id = compiler.runtime.imports.iter()
            .find(|entry| entry.name == "wang_cancel_check")
            .and_then(|entry| entry.bound).unwrap().as_u32();
        let calls = func.layout.blocks().flat_map(|block| direct_calls(&func, block))
            .map(|(_, target)| target).collect::<Vec<_>>();
        assert_eq!(calls, [cancel_id, cancel_id], "only the two loop body-entry polls may call");

        let analysis = wang_core::AnalysisSink::new();
        let mut vm = wang_core::Vm::new(wang_core::BufferHost::new());
        vm.attach_analysis(analysis.clone());
        vm.load(build.program.clone(), false).unwrap();
        assert_eq!(vm.run().unwrap(), 0);
        // For i = 0, 1, 2 the guarded row sums are 1, 3, 6 and
        // unguarded are 1, 1, -2. Both signed high-word cases take
        // true twice at i = 0; reversed range bounds take no body.
        assert_eq!(vm.host().out, "10\n0\n2\n2\n0\n");
        assert_eq!(analysis.snapshot().register_calls, 5);
    }

    #[test]
    fn native_scalar_literal_match_loop_uses_the_full_selected_register_graph() {
        let build = crate::tests::in_memory_build(include_str!(
            "../../../tests/fixtures/LiteralBoolMatchRegister.wang"
        ));
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let key = "m0::picked";
        let graph = checked_scalar_register_graph(&build.program, &build.program.functions[key]).unwrap();
        let region = single_loop(&graph);
        assert!(region.cursor.is_some() && region.latch.is_some());
        let (func, emitted) = lower(&mut compiler, key);
        assert!(emitted > 0);
        assert_eq!(emitted, graph.instructions().len(), "must not use structured fallback");
        assert!(!reaches_opcode(&func, func.layout.entry_block().unwrap(), Opcode::Sdiv));
        let cancel_id = compiler.runtime.imports.iter().find(|entry| entry.name == "wang_cancel_check")
            .and_then(|entry| entry.bound).unwrap().as_u32();
        let calls = func.layout.blocks().flat_map(|block| direct_calls(&func, block))
            .map(|(_, target)| target).collect::<Vec<_>>();
        assert_eq!(calls, [cancel_id], "only the original loop-entry poll may call");

        let key = "m0::dynamic";
        assert!(compiler.scalar_register_plan(
            &compiler.program.functions[key], &compiler.funcs[key].1, false,
        ).is_none(), "unknown guards do not acquire an erased or static path");
    }

    #[test]
    fn native_scalar_fixed_width_negation_emits_typed_wrapping_subtraction() {
        let build = crate::tests::in_memory_build(include_str!(
            "../../../tests/fixtures/SharedRegisterFixedWidthNegation.wang"
        ));
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let note = compiler.funcs["m0::note"].0.as_u32();
        for (name, width, extension) in [
            ("neg_i8", types::I8, Some(Opcode::Sextend)),
            ("neg_i16", types::I16, Some(Opcode::Sextend)),
            ("neg_i32", types::I32, Some(Opcode::Sextend)),
            ("neg_u8", types::I8, Some(Opcode::Uextend)),
            ("neg_u16", types::I16, Some(Opcode::Uextend)),
            ("neg_u32", types::I32, Some(Opcode::Uextend)),
            ("neg_u64", types::I64, None),
            ("neg_once", types::I16, Some(Opcode::Sextend)),
        ] {
            let key = format!("m0::{name}");
            let graph = checked_scalar_register_graph(&build.program, &build.program.functions[&key]).unwrap();
            let (func, emitted) = lower(&mut compiler, &key);
            assert_eq!(emitted, graph.instructions().len(), "{name}: must not fall back");
            let entry = func.layout.entry_block().unwrap();
            let ret = func.layout.last_inst(entry).unwrap();
            assert_eq!(func.dfg.insts[ret].opcode(), Opcode::Return);
            let returned = call_arg(&func, ret, 0);
            assert_eq!(func.dfg.value_type(returned), types::I64);
            let difference = if let Some(expected) = extension {
                let ValueDef::Result(extend, _) = func.dfg.value_def(returned) else { panic!("{func}"); };
                assert_eq!(func.dfg.insts[extend].opcode(), expected);
                let narrowed = call_arg(&func, extend, 0);
                assert_eq!(func.dfg.value_type(narrowed), width);
                let ValueDef::Result(reduce, _) = func.dfg.value_def(narrowed) else { panic!("{func}"); };
                assert_eq!(func.dfg.insts[reduce].opcode(), Opcode::Ireduce);
                call_arg(&func, reduce, 0)
            } else {
                returned
            };
            let ValueDef::Result(sub, _) = func.dfg.value_def(difference) else { panic!("{func}"); };
            assert_eq!(func.dfg.insts[sub].opcode(), Opcode::Isub);
            assert_eq!(constant(&func, call_arg(&func, sub, 0)), 0);
            let operand = if name == "neg_once" {
                let calls = direct_calls(&func, entry);
                let [(once, target)] = calls.as_slice() else { panic!("{func}"); };
                assert_eq!(*target, note);
                call_result(&func, *once)
            } else {
                assert!(direct_calls(&func, entry).is_empty());
                func.dfg.block_params(entry)[0]
            };
            assert_eq!(call_arg(&func, sub, 1), operand);
        }
        assert_eq!(lower(&mut compiler, "m0::neg_literal_i8").1, 0,
            "a different checked operand lane must stay structured");
    }

    const LOOP_LEAF: &str = include_str!("../../../tests/fixtures/CheckedNativeScalarLoopLeafCall.wang");

    #[test]
    fn native_scalar_loop_calls_proven_leaf_only_after_poll_and_selection() {
        let build = crate::tests::in_memory_build(LOOP_LEAF);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let key = "m0::fold";
        let graph = checked_scalar_register_graph(&build.program, &build.program.functions[key]).unwrap();
        assert!(single_loop(&graph).latch.is_some());
        assert_eq!(graph.instructions().iter().filter(|op|
            matches!(op, ScalarRegisterOp::Call { .. })).count(), 1);
        let (func, emitted) = lower(&mut compiler, key);
        assert_eq!(emitted, graph.instructions().len(), "must not fall back");

        let cfg = cranelift_codegen::flowgraph::ControlFlowGraph::with_function(&func);
        let dom = cranelift_codegen::dominator_tree::DominatorTree::with_function(&func, &cfg);
        let header_and_guard: Vec<_> = func.layout.blocks().filter_map(|block| {
            let (guard, condition) = integer_branch(&func, block)?;
            (condition == IntCC::SignedLessThan).then_some((block, guard))
        }).collect();
        let [(header, range_guard)] = header_and_guard.as_slice() else { panic!("{func}"); };
        let cursor = call_arg(&func, *range_guard, 0);
        let successors_on_range = successors(&func, *header);
        let [poll, exhausted] = successors_on_range.as_slice() else { panic!("{func}"); };

        let cancel = compiler.runtime.imports.iter().find(|entry| entry.name == "wang_cancel_check")
            .and_then(|entry| entry.bound).unwrap().as_u32();
        let target = compiler.funcs["m0::step"].0.as_u32();
        let calls: Vec<_> = func.layout.blocks().flat_map(|block| direct_calls(&func, block)
            .into_iter().map(move |call| (block, call))).collect();
        assert_eq!(calls.len(), 2, "{func}");
        assert!(calls.iter().any(|(block, (_, id))| block == poll && *id == cancel));
        let (call_block, (call, _)) = *calls.iter().find(|(_, (_, id))| *id == target).unwrap();
        assert!(dom.dominates(*poll, call_block, &func.layout));
        assert!(successors(&func, *exhausted).is_empty());
        assert!(direct_calls(&func, *exhausted).is_empty());

        let conditional: Vec<_> = func.layout.blocks().filter(|&block|
            integer_branch(&func, block).is_some_and(|(_, condition)| condition == IntCC::Equal)
        ).collect();
        let [skip_condition] = conditional.as_slice() else { panic!("{func}"); };
        let skip_edges = successors(&func, *skip_condition);
        let [skip, run] = skip_edges.as_slice() else { panic!("{func}"); };
        let skip_target = successors(&func, *skip);
        let [latch] = skip_target.as_slice() else { panic!("{func}"); };
        assert_eq!(successors(&func, *latch), [*header]);
        assert!(direct_calls(&func, *skip).is_empty() && direct_calls(&func, *latch).is_empty());
        assert!(dom.dominates(*run, call_block, &func.layout));
        assert!(only_ssa_origin(&func, &cfg, call_arg(&func, call, 0), cursor));
        let entry = func.layout.entry_block().unwrap();
        assert!(only_ssa_origin(&func, &cfg, call_arg(&func, call, 1),
            func.dfg.block_params(entry)[1]));
        let result = call_result(&func, call);
        assert!(func.layout.block_insts(call_block).any(|inst| {
            func.dfg.insts[inst].opcode() == Opcode::Iadd
                && func.dfg.inst_args(inst).iter().any(|&arg| func.dfg.resolve_aliases(arg) == result)
        }));

        let sink = wang_core::AnalysisSink::new();
        let mut vm = wang_core::Vm::new(wang_core::BufferHost::new());
        vm.attach_analysis(sink.clone());
        vm.load(build.program.clone(), false).unwrap();
        assert_eq!(vm.run().unwrap(), 0);
        assert_eq!(vm.host().out, "18\n-1\n0\n");
        assert_eq!(sink.snapshot().register_calls, 9);
    }

    #[test]
    fn native_scalar_loop_leaf_admission_preserves_unproved_call_fallbacks() {
        let fixture = LOOP_LEAF.split_once("fn main()").unwrap().0;
        let controls = r#"
            var seen: int64 = 0;
            fn dirty(x: int64) -> int64 { seen = seen + x; return x; }
            fn quotient(x: int64, divisor: int64) -> int64 { return x / divisor; }
            fn recurse(x: int64) -> int64 {
                if (x > 0) { return recurse(x - 1) + 1; }
                return 1;
            }
            fn guard(x: int64, end: int64) -> bool { return x < end; }
            fn effect(n: int64) -> int64 {
                var sum: int64 = 0; for i in 0..n { sum += dirty(i); } return sum;
            }
            fn trap(n: int64, divisor: int64) -> int64 {
                var sum: int64 = 0; for i in 0..n { sum += quotient(i, divisor); } return sum;
            }
            fn recursive(n: int64) -> int64 {
                var sum: int64 = 0; for i in 0..n { sum += recurse(i); } return sum;
            }
            fn guard_call(n: int64) -> int64 {
                var x: int64 = 0; while (guard(x, n)) { x += 1; } return x;
            }
            fn nested_bounds(n: int64) -> int64 {
                var sum: int64 = 0;
                for i in 0..n { for j in 0..step(i, true) { sum += j; } }
                return sum;
            }
            fn outside(n: int64) -> int64 {
                var sum: int64 = step(n, true); for i in 0..n { sum += i; } return sum;
            }
            fn main() {
                Io.Println(fold(4, true));
                Io.Println(effect(3));
                Io.Println(trap(3, 2));
                Io.Println(recursive(2));
                Io.Println(guard_call(3));
                Io.Println(nested_bounds(2));
                Io.Println(outside(2));
            }
        "#;
        let build = crate::tests::in_memory_build(&format!("{fixture}\n{controls}"));
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        for name in ["effect", "trap", "recursive", "guard_call", "nested_bounds", "outside"] {
            let key = format!("m0::{name}");
            let f = &build.program.functions[&key];
            let graph = checked_scalar_register_graph(&build.program, f)
                .expect("a real verified graph denied only by native admission");
            assert!(CheckedLoops::checked(&graph).is_some());
            assert!(compiler.scalar_register_plan(f, &compiler.funcs[&key].1, false).is_none(),
                "{name}: call site or target is outside the proven native tier");
            let (_, actual) = lower(&mut compiler, &key);
            assert_eq!(actual, 0, "{name}: normal structured native compilation must still work");
        }
    }
}
