//! Horizontal signed integer SIMD reductions for the checked Win64 path.
use super::*;

pub(super) fn sum_wide_int32(builder: &mut FunctionBuilder, words: Value) -> Value {
    // I64X2 halves are signed extensions of [0, 1] and [2, 3].
    let low = builder.ins().swiden_low(words);
    let high = builder.ins().swiden_high(words);
    let pairs = builder.ins().iadd(low, high);

    // Swap the two whole i64 lanes in registers. The x64 backend can express
    // this as SSE2 PSHUFD, moving complete 32-bit words in order [2,3,0,1].
    let flags = MemFlagsData::new().with_endianness(Endianness::Little);
    let bytes = builder.ins().bitcast(types::I8X16, flags, pairs);
    let mask = builder.func.dfg.immediates.push(
        vec![8, 9, 10, 11, 12, 13, 14, 15, 0, 1, 2, 3, 4, 5, 6, 7].into(),
    );
    let swapped = builder.ins().shuffle(bytes, bytes, mask);
    let swapped = builder.ins().bitcast(types::I64X2, flags, swapped);
    let total = builder.ins().iadd(pairs, swapped);
    builder.ins().extractlane(total, 0)
}

/// Horizontal binary32 sum in the fixed lane order 0, 1, 2, 3.
///
/// Extracts each f32 lane and chains three scalar `fadd` nodes in the same
/// left-to-right order as the VM; no pairwise shuffle, no FMA, no NaN
/// canonicalization. The internal scalar ABI carries floats as `f64`, so the
/// finished binary32 sum is promoted once at the boundary, matching
/// `Simd.LaneFloat32`.
pub(super) fn sum_float32(builder: &mut FunctionBuilder, vector: Value) -> Value {
    let lanes = [0u8, 1, 2, 3].map(|index| builder.ins().extractlane(vector, index));
    let pair = builder.ins().fadd(lanes[0], lanes[1]);
    let triple = builder.ins().fadd(pair, lanes[2]);
    let sum = builder.ins().fadd(triple, lanes[3]);
    builder.ins().fpromote(types::F64, sum)
}

/// Horizontal binary32 extreme in the fixed lane order 0, 1, 2, 3.
///
/// Extracts each f32 lane and chains three scalar `fmin`/`fmax` nodes in the
/// same left-to-right order as the VM; no pairwise shuffle, no call. NaN
/// propagates per the CLIF scalar `fmin`/`fmax` WebAssembly rule, and the NaN
/// payload is not preserved at the boundary. Mixed signed zeros: `fmin` keeps
/// `-0`, `fmax` keeps `+0`. The internal scalar ABI carries floats as `f64`,
/// so the finished binary32 extreme is promoted once at the boundary, matching
/// `Simd.LaneFloat32`.
pub(super) fn extreme_float32(builder: &mut FunctionBuilder, vector: Value, is_min: bool) -> Value {
    let lanes = [0u8, 1, 2, 3].map(|index| builder.ins().extractlane(vector, index));
    let mut acc = lanes[0];
    for lane in lanes[1..].iter().copied() {
        acc = if is_min {
            builder.ins().fmin(acc, lane)
        } else {
            builder.ins().fmax(acc, lane)
        };
    }
    builder.ins().fpromote(types::F64, acc)
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod tests {
    use super::*;
    use cranelift_codegen::control::ControlPlane;
    use cranelift_codegen::dominator_tree::DominatorTree;
    use cranelift_codegen::flowgraph::ControlFlowGraph;
    use cranelift_codegen::ir::{Function, Inst, InstructionData, Opcode, SourceLoc};
    use cranelift_codegen::{isa, Context};
    use cranelift_object::object::{self, Architecture, Object, ObjectSymbol};

    fn result(body: &Function, inst: Inst, op: Opcode, args: &[Value], ty: ClType) -> Value {
        assert_eq!(body.dfg.insts[inst].opcode(), op);
        assert_eq!(body.dfg.inst_args(inst), args);
        let [value] = body.dfg.inst_results(inst) else {
            panic!("expected one result from the checked vector kernel");
        };
        assert_eq!(body.dfg.value_type(*value), ty);
        *value
    }

    #[test]
    fn sum_wide_int32_sign_extends_then_reduces_with_baseline_sse2() {
        let build = crate::tests::in_memory_build(
            r#"
fn tile_total(words: int32x4) -> int64 { return Simd.SumWideInt32(words); }
fn main() { Io.Println(tile_total(Simd.Int32x4(-2147483648, -1, 2147483647, 7))); }
"#,
        );
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let baseline = isa::lookup(compiler.module.isa().triple().clone())
            .unwrap()
            .finish(settings::Flags::new(settings::builder()))
            .unwrap();
        let key = format!("m{}::tile_total", build.program.entry);
        let f = compiler.program.functions[&key].clone();
        let (id, sig) = compiler.funcs[&key].clone();
        assert_eq!(sig.params.len(), 1);
        assert_eq!(sig.params[0].value_type, types::I32X4);
        assert_eq!(sig.returns.len(), 1);
        assert_eq!(sig.returns[0].value_type, types::I64);
        let mut body = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
        let mut builder_context = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut body, &mut builder_context);
        let mut state = FnState::new();
        compiler.compile_function_body(&mut builder, &mut state, &f, None).unwrap();
        let abort = state.cancel_block.expect("compiler default-return stub");
        builder.seal_all_blocks();
        builder.finalize(compiler.module.target_config());

        let flow = ControlFlowGraph::with_function(&body);
        let dom = DominatorTree::with_function(&body, &flow);
        let entry = body.layout.entry_block().unwrap();
        assert_eq!(body.layout.blocks().collect::<Vec<_>>(), [entry, abort]);
        assert!(dom.is_reachable(entry));
        assert!(!dom.is_reachable(abort) && flow.pred_iter(abort).next().is_none());
        let normal: Vec<_> = body.layout.block_insts(entry).collect();
        let [lo, hi, pairs, to_bytes, shuffle, from_bytes, sum, extract, ret] = normal.as_slice()
        else {
            panic!("expected entire packed dataflow and one scalar extraction");
        };
        let param = body.dfg.block_params(entry);
        let lo = result(&body, *lo, Opcode::SwidenLow, param, types::I64X2);
        let hi = result(&body, *hi, Opcode::SwidenHigh, param, types::I64X2);
        let pairs = result(&body, *pairs, Opcode::Iadd, &[lo, hi], types::I64X2);
        let bytes = result(&body, *to_bytes, Opcode::Bitcast, &[pairs], types::I8X16);
        let shuffled = result(&body, *shuffle, Opcode::Shuffle, &[bytes, bytes], types::I8X16);
        let InstructionData::Shuffle { imm, .. } = body.dfg.insts[*shuffle] else {
            panic!("missing the real shuffle immediate");
        };
        assert_eq!(body.dfg.immediates[imm].as_slice(), [8, 9, 10, 11, 12, 13, 14, 15, 0, 1, 2, 3, 4, 5, 6, 7]);
        let swapped = result(&body, *from_bytes, Opcode::Bitcast, &[shuffled], types::I64X2);
        for bitcast in [*to_bytes, *from_bytes] {
            let InstructionData::LoadNoOffset { flags, .. } = body.dfg.insts[bitcast] else {
                panic!("unexpected bitcast format");
            };
            assert_eq!(body.dfg.mem_flags[flags].explicit_endianness(), Some(Endianness::Little));
        }
        let sum = result(&body, *sum, Opcode::Iadd, &[pairs, swapped], types::I64X2);
        let scalar = result(&body, *extract, Opcode::Extractlane, &[sum], types::I64);
        assert!(matches!(body.dfg.insts[*extract], InstructionData::BinaryImm8 { imm: 0, .. }));
        assert_eq!(body.dfg.insts[*ret].opcode(), Opcode::Return);
        assert_eq!(body.dfg.inst_args(*ret), [scalar]);

        // Attribute the real emitted register shuffle to this exact CLIF node.
        let mark = SourceLoc::new(0x5336_3453);
        assert!(body.layout.blocks().flat_map(|b| body.layout.block_insts(b))
            .all(|inst| body.srcloc(inst) != mark));
        body.set_srcloc(*shuffle, mark);
        let mut context = Context::for_function(body);
        context.set_disasm(true);
        let code = context.compile(baseline.as_ref(), &mut ControlPlane::default()).unwrap();
        assert!(code.buffer.relocs().is_empty());
        let listing = code.vcode.as_deref().expect("baseline emitter listing");
        let instructions: Vec<_> = listing.lines()
            .filter_map(|line| line.split_ascii_whitespace().next()).collect();
        assert_eq!(instructions.iter().filter(|&&inst| inst == "paddq").count(), 2, "{listing}");
        assert!(instructions.contains(&"pcmpgtd") && instructions.contains(&"punpckldq"), "{listing}");
        assert!(!instructions.iter().any(|inst| inst.starts_with("call")
            || matches!(*inst, "paddd" | "pmovsxdq" | "vpmovsxdq" | "vpaddq")), "{listing}");
        let tagged: Vec<_> = code.buffer.get_srclocs_sorted().iter()
            .filter(|range| range.loc.is_abs() && range.loc.as_abs() == mark).collect();
        let [range] = tagged.as_slice() else {
            panic!("expected one baseline emission range tied to the pair swap");
        };
        let bytes = code.code_buffer().get(range.start as usize .. range.end as usize).unwrap();
        let (modrm, selector) = match bytes {
            [0x66, 0x0f, 0x70, modrm, selector] => (*modrm, *selector),
            [0x66, rex, 0x0f, 0x70, modrm, selector] if matches!(*rex, 0x41 | 0x44 | 0x45) => {
                (*modrm, *selector)
            }
            _ => panic!("expected register PSHUFD at the pair swap: {bytes:02x?}"),
        };
        assert_eq!(modrm & 0xc0, 0xc0, "registers only");
        assert_eq!(selector, 0x4e, "the two 64-bit pairs must swap");

        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let (object, _, _, _) = compiler.compile().unwrap();
        let object = object::File::parse(object.as_slice()).unwrap();
        assert_eq!(object.architecture(), Architecture::X86_64);
        let label = symbol_for(&key);
        assert!(object.symbols().any(|sym| sym.is_definition()
            && sym.kind() == object::SymbolKind::Text && sym.name().ok() == Some(label.as_str())));
    }

    #[test]
    fn sum_float32_extracts_four_lanes_and_chains_three_fadds_without_calls() {
        let build = crate::tests::in_memory_build(
            r#"
fn reduce(v: float32x4) -> float32 { return Simd.SumFloat32(v); }
fn main() { Io.Println(reduce(Simd.Float32x4(1.0, 2.0, 3.0, 4.0))); }
"#,
        );
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let key = format!("m{}::reduce", build.program.entry);
        let f = compiler.program.functions[&key].clone();
        let (id, sig) = compiler.funcs[&key].clone();
        assert_eq!(sig.params.len(), 1);
        assert_eq!(sig.params[0].value_type, types::F32X4);
        assert_eq!(sig.returns.len(), 1);
        assert_eq!(sig.returns[0].value_type, types::F64);
        let mut body = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
        let mut builder_context = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut body, &mut builder_context);
        let mut state = FnState::new();
        compiler.compile_function_body(&mut builder, &mut state, &f, None).unwrap();
        let abort = state.cancel_block.expect("compiler default-return stub");
        builder.seal_all_blocks();
        builder.finalize(compiler.module.target_config());

        let flow = ControlFlowGraph::with_function(&body);
        let dom = DominatorTree::with_function(&body, &flow);
        let entry = body.layout.entry_block().unwrap();
        assert_eq!(body.layout.blocks().collect::<Vec<_>>(), [entry, abort]);
        assert!(dom.is_reachable(entry));
        assert!(!dom.is_reachable(abort) && flow.pred_iter(abort).next().is_none());
        let normal: Vec<_> = body.layout.block_insts(entry).collect();
        let [e0, e1, e2, e3, pair, triple, total, promote, ret] = normal.as_slice() else {
            panic!("four extracts, three scalar fadds, one boundary promote and one return: {normal:?}");
        };
        let param = body.dfg.block_params(entry);
        let extract = |inst: &Inst, index: u8| -> Value {
            assert_eq!(body.dfg.insts[*inst].opcode(), Opcode::Extractlane);
            assert_eq!(body.dfg.inst_args(*inst), param);
            assert!(matches!(body.dfg.insts[*inst], InstructionData::BinaryImm8 { imm, .. } if *imm == index));
            let [lane] = body.dfg.inst_results(*inst) else { panic!("one extracted lane"); };
            assert_eq!(body.dfg.value_type(*lane), types::F32);
            *lane
        };
        let l0 = extract(e0, 0);
        let l1 = extract(e1, 1);
        let l2 = extract(e2, 2);
        let l3 = extract(e3, 3);
        let fadd = |inst: &Inst, args: &[Value]| -> Value {
            assert_eq!(body.dfg.insts[*inst].opcode(), Opcode::Fadd);
            assert_eq!(body.dfg.inst_args(*inst), args);
            let [value] = body.dfg.inst_results(*inst) else { panic!("one scalar sum"); };
            assert_eq!(body.dfg.value_type(*value), types::F32);
            *value
        };
        let p = fadd(pair, &[l0, l1]);
        let t = fadd(triple, &[p, l2]);
        let sum = fadd(total, &[t, l3]);
        assert_eq!(body.dfg.insts[*promote].opcode(), Opcode::Fpromote);
        assert_eq!(body.dfg.inst_args(*promote), [sum]);
        let [promoted] = body.dfg.inst_results(*promote) else { panic!("one promoted sum"); };
        assert_eq!(body.dfg.value_type(*promoted), types::F64);
        assert_eq!(body.dfg.insts[*ret].opcode(), Opcode::Return);
        assert_eq!(body.dfg.inst_args(*ret), [*promoted]);

        for forbidden in [
            Opcode::Call,
            Opcode::CallIndirect,
            Opcode::Load,
            Opcode::Store,
            Opcode::Insertlane,
            Opcode::Fdemote,
        ] {
            assert!(
                !body.layout.blocks().flat_map(|b| body.layout.block_insts(b))
                    .any(|inst| body.dfg.insts[inst].opcode() == forbidden),
                "{forbidden:?} leaked into the float32 reduction leaf"
            );
        }
    }

    #[test]
    fn extreme_float32_extracts_four_lanes_and_chains_three_fmin_fmax_without_calls() {
        for (is_min, op_name) in [(true, "Simd.MinFloat32"), (false, "Simd.MaxFloat32")] {
            let build = crate::tests::in_memory_build(
                &format!(r#"
fn reduce(v: float32x4) -> float32 {{ return {op_name}(v); }}
fn main() {{ Io.Println(reduce(Simd.Float32x4(1.0, 2.0, 3.0, 4.0))); }}
"#),
            );
            let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
            let key = format!("m{}::reduce", build.program.entry);
            let f = compiler.program.functions[&key].clone();
            let (id, sig) = compiler.funcs[&key].clone();
            assert_eq!(sig.params.len(), 1);
            assert_eq!(sig.params[0].value_type, types::F32X4);
            assert_eq!(sig.returns.len(), 1);
            assert_eq!(sig.returns[0].value_type, types::F64);
            let mut body = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
            let mut builder_context = FunctionBuilderContext::new();
            let mut builder = FunctionBuilder::new(&mut body, &mut builder_context);
            let mut state = FnState::new();
            compiler.compile_function_body(&mut builder, &mut state, &f, None).unwrap();
            let abort = state.cancel_block.expect("compiler default-return stub");
            builder.seal_all_blocks();
            builder.finalize(compiler.module.target_config());

            let flow = ControlFlowGraph::with_function(&body);
            let dom = DominatorTree::with_function(&body, &flow);
            let entry = body.layout.entry_block().unwrap();
            assert_eq!(body.layout.blocks().collect::<Vec<_>>(), [entry, abort]);
            assert!(dom.is_reachable(entry));
            assert!(!dom.is_reachable(abort) && flow.pred_iter(abort).next().is_none());
            let normal: Vec<_> = body.layout.block_insts(entry).collect();
            let [e0, e1, e2, e3, first, second, third, promote, ret] = normal.as_slice() else {
                panic!("four extracts, three scalar extremes, one boundary promote and one return: {normal:?}");
            };
            let param = body.dfg.block_params(entry);
            let extract = |inst: &Inst, index: u8| -> Value {
                assert_eq!(body.dfg.insts[*inst].opcode(), Opcode::Extractlane);
                assert_eq!(body.dfg.inst_args(*inst), param);
                assert!(matches!(body.dfg.insts[*inst], InstructionData::BinaryImm8 { imm, .. } if *imm == index));
                let [lane] = body.dfg.inst_results(*inst) else { panic!("one extracted lane"); };
                assert_eq!(body.dfg.value_type(*lane), types::F32);
                *lane
            };
            let l0 = extract(e0, 0);
            let l1 = extract(e1, 1);
            let l2 = extract(e2, 2);
            let l3 = extract(e3, 3);
            let extreme = |inst: &Inst, args: &[Value]| -> Value {
                let opcode = body.dfg.insts[*inst].opcode();
                if is_min {
                    assert_eq!(opcode, Opcode::Fmin);
                } else {
                    assert_eq!(opcode, Opcode::Fmax);
                }
                assert_eq!(body.dfg.inst_args(*inst), args);
                let [value] = body.dfg.inst_results(*inst) else { panic!("one scalar extreme"); };
                assert_eq!(body.dfg.value_type(*value), types::F32);
                *value
            };
            let a = extreme(first, &[l0, l1]);
            let b = extreme(second, &[a, l2]);
            let c = extreme(third, &[b, l3]);
            assert_eq!(body.dfg.insts[*promote].opcode(), Opcode::Fpromote);
            assert_eq!(body.dfg.inst_args(*promote), [c]);
            let [promoted] = body.dfg.inst_results(*promote) else { panic!("one promoted extreme"); };
            assert_eq!(body.dfg.value_type(*promoted), types::F64);
            assert_eq!(body.dfg.insts[*ret].opcode(), Opcode::Return);
            assert_eq!(body.dfg.inst_args(*ret), [*promoted]);

            for forbidden in [
                Opcode::Call,
                Opcode::CallIndirect,
                Opcode::Load,
                Opcode::Store,
                Opcode::Insertlane,
                Opcode::Fdemote,
            ] {
                assert!(
                    !body.layout.blocks().flat_map(|b| body.layout.block_insts(b))
                        .any(|inst| body.dfg.insts[inst].opcode() == forbidden),
                    "{forbidden:?} leaked into the float32 extreme leaf"
                );
            }
        }
    }
}
