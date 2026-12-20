//! Consume the Core-resolved ordinary List<int32> owner without reaching the
//! generic slot representation. Only the private stable descriptor crosses
//! the internal Win64 ABI; the growable backing never leaves the runtime.
use super::*;
use cranelift_codegen::ir::TrapCode;
use wang_core::ast::ExprId;
use wang_core::ir::{DenseListBinding, DenseListCall, DenseListOp};

#[derive(Clone, Copy)]
pub(super) struct DenseListRuntime {
    new: RuntimeId,
    len: RuntimeId,
    get: RuntimeId,
    set: RuntimeId,
    push: RuntimeId,
    drop: RuntimeId,
}

impl DenseListRuntime {
    pub(super) fn declare(
        declare: &mut impl FnMut(&str, &[ClType], &[ClType]) -> Result<RuntimeId, String>,
    ) -> Result<Self, String> {
        let word = types::I64;
        Ok(Self {
            new: declare("wang_dense_i32_new", &[], &[word])?,
            len: declare("wang_dense_i32_len", &[word], &[word])?,
            get: declare("wang_dense_i32_get", &[word, word], &[word])?,
            set: declare("wang_dense_i32_set", &[word, word, word], &[])?,
            push: declare("wang_dense_i32_push", &[word, word], &[])?,
            drop: declare("wang_dense_i32_drop", &[word], &[])?,
        })
    }
}

fn owner_handle(state: &FnState, declaration: ExprId) -> Result<Value, String> {
    state.drops.iter().find_map(|entry| match *entry {
        Cleanup::DenseList { declaration: id, handle } if id == declaration => Some(handle),
        _ => None,
    }).ok_or_else(|| "missing checked dense List<int32> owner".into())
}

impl AotCompiler<'_> {
    pub(super) fn bind_dense_list(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        plan: DenseListBinding,
    ) -> Result<(), String> {
        let rt = self.runtime.dense_i32.ok_or("dense List<int32> outside native runtime")?;
        match plan {
            DenseListBinding::Alias { owner } => {
                owner_handle(state, owner.declaration())?;
            }
            DenseListBinding::Allocate { owner } => {
                self.require_builtin_module("List", "List.New")?;
                let handle = self.call_runtime(builder, rt.new, &[])
                    .ok_or("dense List<int32> constructor returned no descriptor")?;
                let missing = builder.ins().icmp_imm_s(IntCC::Equal, handle, 0);
                let fail = builder.create_block();
                let live = builder.create_block();
                builder.ins().brif(missing, fail, &[], live, &[]);
                builder.switch_to_block(fail);
                // The private helper has already reported the same fatal error
                // if it cannot allocate. No null handle may acquire a cleanup.
                self.emit_fail(builder, "collection allocation failed")?;
                builder.ins().trap(TrapCode::user(1).expect("valid trap code"));
                builder.switch_to_block(live);
                state.drops.push(Cleanup::DenseList { declaration: owner.declaration(), handle });
            }
        }
        Ok(())
    }

    pub(super) fn dense_list_call(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        plan: DenseListCall<'_>,
    ) -> Result<Value, String> {
        let rt = self.runtime.dense_i32.ok_or("dense List<int32> outside native runtime")?;
        let handle = owner_handle(state, plan.owner.declaration())?;
        let operands = self.eval_args(builder, state, plan.operands)?;
        // The checked receiver lookup itself is pure. All mutable backing
        // accesses take place inside the helper after these ordered operands;
        // an operand may use the same descriptor and grow it first.
        let (method, arg_count, returns_word) = match plan.op {
            DenseListOp::Len => (rt.len, 0, true),
            DenseListOp::Get => (rt.get, 1, true),
            DenseListOp::Set => (rt.set, 2, false),
            DenseListOp::Push => (rt.push, 1, false),
        };
        if operands.len() != arg_count ||
            operands.iter().any(|&word| builder.func.dfg.value_type(word) != types::I64)
        {
            return Err("invalid checked dense List<int32> operand ABI".into());
        }
        let mut arguments = Vec::with_capacity(1 + arg_count);
        arguments.push(handle);
        for word in operands {
            let lane = builder.ins().ireduce(types::I32, word);
            arguments.push(builder.ins().sextend(types::I64, lane));
        }
        self.emit_fail_loc(builder, state)?;
        let value = self.call_runtime(builder, method, &arguments);
        if returns_word {
            value.ok_or_else(|| "dense List<int32> helper returned no scalar".into())
        } else {
            Ok(builder.ins().iconst(types::I64, 0))
        }
    }

    pub(super) fn drop_dense_list(&mut self, builder: &mut FunctionBuilder, handle: Value) {
        let rt = self.runtime.dense_i32.expect("checked dense List<int32> cleanup runtime");
        self.call_runtime(builder, rt.drop, &[handle]);
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod tests {
    use super::*;
    use cranelift_codegen::ir::{ExternalName, Function, Inst, InstructionData, Opcode};

    fn lower(compiler: &mut AotCompiler<'_>, key: &str) -> Function {
        let f = compiler.program.functions[key].clone();
        let (id, sig) = compiler.funcs[key].clone();
        let mut func = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
        let mut context = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut func, &mut context);
        compiler.compile_function_body(&mut builder, &mut FnState::new(), &f, None).unwrap();
        builder.seal_all_blocks();
        builder.finalize(compiler.module.target_config());
        func
    }

    fn calls<'a>(compiler: &'a AotCompiler<'_>, func: &Function, block: Block)
        -> Vec<(Inst, &'a str)>
    {
        func.layout.block_insts(block).filter_map(|inst| {
            let InstructionData::Call { func_ref, .. } = &func.dfg.insts[inst] else { return None };
            let ExternalName::User(name) = &func.dfg.ext_funcs[*func_ref].name else { return None };
            let id = func.params.user_named_funcs()[*name].index;
            compiler.runtime.imports.iter()
                .find(|import| import.bound.is_some_and(|bound| bound.as_u32() == id))
                .map(|import| (inst, import.name.as_str()))
        }).collect()
    }

    #[test]
    fn native_dense_i32_calls_share_one_descriptor_and_release_exact_exit() {
        let build = crate::tests::in_memory_build(r#"
            fn dense() -> int32 {
                let xs: List<int32> = List.New();
                let alias: List<int32> = xs;
                let index: int32 = 0;
                let initial: int32 = -31;
                alias.Push(initial);
                xs.Set(index, alias.Get(index) + xs.Len());
                var step: int32 = index;
                while (step < 1) { step += 1; }
                if (xs.Len() == 1) { return alias.Get(index); }
                return initial;
            }
            fn read_ordinary(xs: List<int32>) -> int32 { return xs.Len(); }
            fn escaping() -> int32 {
                let xs: List<int32> = List.New();
                let n: int32 = 2;
                xs.Push(n);
                return read_ordinary(xs);
            }
            fn main() {
                Io.Println(dense());
                Io.Println(escaping());
            }
        "#);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let f = lower(&mut compiler, "m0::dense");
        let found: Vec<_> = f.layout.blocks().flat_map(|block| calls(&compiler, &f, block)).collect();
        let new = found.iter().filter(|(_, name)| *name == "wang_dense_i32_new").collect::<Vec<_>>();
        assert_eq!(new.len(), 1);
        let handle = f.dfg.inst_results(new[0].0)[0];
        assert!(!found.iter().any(|(_, name)| name.starts_with("wang_list_")));
        let mut total_drops = 0;
        for &(inst, name) in &found {
            if !(name.starts_with("wang_dense_i32_") && name != "wang_dense_i32_new") {
                continue;
            }
            assert_eq!(f.dfg.resolve_aliases(f.dfg.inst_args(inst)[0]), handle);
            total_drops += usize::from(name == "wang_dense_i32_drop");
        }
        let sequence: Vec<_> = found.iter().filter_map(|(_, name)| match *name {
            "wang_dense_i32_push" | "wang_dense_i32_get" | "wang_dense_i32_len"
            | "wang_dense_i32_set" => Some(*name),
            _ => None,
        }).collect();
        assert_eq!(&sequence[..4], [
            "wang_dense_i32_push", "wang_dense_i32_get", "wang_dense_i32_len", "wang_dense_i32_set",
        ]);
        let returning: Vec<_> = f.layout.blocks().filter(|&block| {
            f.layout.last_inst(block).is_some_and(|inst| f.dfg.insts[inst].opcode() == Opcode::Return)
        }).collect();
        let mut direct_returns = 0;
        let mut default_exit = None;
        for block in returning {
            let local = calls(&compiler, &f, block);
            let drops = local.iter().filter(|(_, name)| *name == "wang_dense_i32_drop").count();
            if drops == 0 {
                assert!(default_exit.replace(block).is_none());
            } else {
                assert_eq!(drops, 1);
                assert_eq!(local.last().unwrap().1, "wang_dense_i32_drop");
                direct_returns += 1;
            }
        }
        assert_eq!(direct_returns, 2);
        assert_eq!(total_drops, 3); // two ordinary returns and one loop cancellation edge
        let release = f.layout.blocks().filter_map(|block| {
            let term = f.layout.last_inst(block)?;
            (f.dfg.insts[term].opcode() == Opcode::Jump &&
                calls(&compiler, &f, block).iter().any(|(_, name)| *name == "wang_dense_i32_drop"))
                .then_some((block, term))
        }).collect::<Vec<_>>();
        let [(release, term)] = release.as_slice() else { panic!("one cancellation cleanup"); };
        let target = f.dfg.insts[*term].branch_destination(&f.dfg.jump_tables, &f.dfg.exception_tables)[0]
            .block(&f.dfg.value_lists);
        assert_eq!(Some(target), default_exit);
        let cfg = cranelift_codegen::flowgraph::ControlFlowGraph::with_function(&f);
        let predecessors: Vec<_> = cfg.pred_iter(*release).collect();
        assert_eq!(predecessors.len(), 1);
        assert!(calls(&compiler, &f, predecessors[0].block).iter()
            .any(|(_, name)| *name == "wang_cancel_check"));

        let generic = lower(&mut compiler, "m0::escaping");
        let seen: Vec<_> = generic.layout.blocks().flat_map(|block| calls(&compiler, &generic, block)).collect();
        assert!(seen.iter().any(|(_, name)| *name == "wang_list_new"));
        assert!(seen.iter().any(|(_, name)| *name == "wang_list_push"));
        assert!(!seen.iter().any(|(_, name)| name.starts_with("wang_dense_i32_")));
    }
}
