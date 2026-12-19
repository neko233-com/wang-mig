use super::*;
use cranelift_codegen::flowgraph::ControlFlowGraph;
use cranelift_codegen::ir::{Block, Function, Inst, InstructionData, Opcode, ValueDef};
use cranelift_object::object::{self, Architecture, Object, ObjectSymbol};
use wang_core::ir::{F32_INFINITY_BITS, F32_MAGNITUDE_BITS, F32_QUIET_NAN_BITS};

fn checked_args<const N: usize>(body: &Function, value: Value, opcode: Opcode) -> [Value; N] {
    let inst = defining_inst(body, value);
    assert_eq!(body.dfg.insts[inst].opcode(), opcode);
    body.dfg.inst_args(inst).try_into().unwrap()
}

fn defining_inst(body: &Function, value: Value) -> Inst {
    let ValueDef::Result(inst, _) = body.dfg.value_def(value) else {
        panic!("expected a real SSA definition");
    };
    inst
}

fn integer(body: &Function, value: Value) -> i64 {
    let InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } =
        body.dfg.insts[defining_inst(body, value)] else { panic!("exact integer constant") };
    imm.bits()
}

fn guard_before(body: &Function, cfg: &ControlFlowGraph, success: Block) -> (Block, Value) {
    let mut preds = cfg.pred_iter(success);
    let pred = preds.next().expect("checked success predecessor").block;
    assert!(preds.next().is_none(), "no unchecked entry to packet block");
    let branch = body.layout.last_inst(pred).unwrap();
    let InstructionData::Brif { blocks, .. } = body.dfg.insts[branch] else {
        panic!("packet bound must branch on failure");
    };
    let [failure, checked] = blocks.map(|target| target.block(&body.dfg.value_lists));
    assert_eq!(checked, success);
    assert_eq!(body.dfg.insts[body.layout.last_inst(failure).unwrap()].opcode(), Opcode::Trap);
    (pred, body.dfg.inst_args(branch)[0])
}

fn compare(body: &Function, value: Value, condition: IntCC) -> [Value; 2] {
    assert!(matches!(body.dfg.insts[defining_inst(body, value)],
        InstructionData::IntCompare { cond, .. } if cond == condition));
    checked_args(body, value, Opcode::Icmp)
}

fn assert_store_nan_bits(body: &Function, stored: Value) {
    let [chosen] = checked_args(body, stored, Opcode::Bitcast);
    let [nan, canonical, words] = checked_args(body, chosen, Opcode::Bitselect);
    let [magnitude, infinity] = compare(body, nan, IntCC::SignedGreaterThan);
    let [same_words, signless] = checked_args(body, magnitude, Opcode::Band);
    assert_eq!(same_words, words);
    let [source] = checked_args(body, words, Opcode::Bitcast);
    assert_eq!(body.dfg.value_type(source), types::F32X4);
    assert_eq!(body.dfg.value_type(words), types::I32X4);
    for (splat, expected) in [
        (canonical, F32_QUIET_NAN_BITS), (infinity, F32_INFINITY_BITS), (signless, F32_MAGNITUDE_BITS),
    ] {
        let [constant] = checked_args(body, splat, Opcode::Splat);
        assert_eq!(integer(body, constant), i64::from(expected));
    }
}

#[test]
fn checked_float_packets_access_one_unaligned_vector_after_both_bounds() {
    // Inspect the real body, with independent evaluated operands, two owners,
    // and raw-bit edge values; no synthetic lowering or executable is run.
    let build = crate::tests::in_memory_build(include_str!(
        "../../../../tests/fixtures/CheckedPackedFloat32Packets.wang"
    ));
    let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
    let key = format!("m{}::main", build.program.entry);
    let f = compiler.program.functions[&key].clone();
    let (id, sig) = compiler.funcs[&key].clone();
    let mut body = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
    let mut cx = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut body, &mut cx);
    compiler.compile_function_body(&mut builder, &mut FnState::new(), &f, None).unwrap();
    builder.seal_all_blocks();
    builder.finalize(compiler.module.target_config());

    let cfg = ControlFlowGraph::with_function(&body);
    let mut loads = 0;
    let mut stores = 0;
    for block in body.layout.blocks() {
        for inst in body.layout.block_insts(block) {
            let (value, addr, flags, displacement, store) = match body.dfg.insts[inst] {
                InstructionData::Load { arg, flags, offset, .. } =>
                    (body.dfg.inst_results(inst)[0], arg, flags, offset, false),
                InstructionData::Store { args: [value, addr], flags, offset, .. } =>
                    (value, addr, flags, offset, true),
                _ => continue,
            };
            let flags = body.dfg.mem_flags[flags];
            if flags.explicit_endianness().is_none() && !body.dfg.value_type(value).is_vector() {
                continue; // Existing scalar storage and header operations.
            }
            assert_eq!(body.dfg.value_type(value), types::F32X4);
            assert_eq!(flags.explicit_endianness(), Some(Endianness::Little));
            assert!(!flags.aligned() && !flags.notrap());
            assert_eq!(i32::from(displacement), 0);

            let (abs_width_block, abs_width_test) = guard_before(&body, &cfg, block);
            let (abs_start_block, abs_start_test) = guard_before(&body, &cfg, abs_width_block);
            let (rel_width_block, rel_width_test) = guard_before(&body, &cfg, abs_start_block);
            let (_, rel_start_test) = guard_before(&body, &cfg, rel_width_block);
            let [relative, loan_count] = compare(&body, rel_start_test, IntCC::UnsignedGreaterThan);
            let [relative_room, width] = compare(&body, rel_width_test, IntCC::UnsignedLessThan);
            assert_eq!(integer(&body, width), PACKED_F32_PACKET_LANES);
            assert_eq!(checked_args::<2>(&body, relative_room, Opcode::Isub), [loan_count, relative]);
            let [absolute, len] = compare(&body, abs_start_test, IntCC::UnsignedGreaterThan);
            assert_eq!(checked_args::<2>(&body, absolute, Opcode::Iadd)[1], relative);
            let [absolute_room, same_width] = compare(&body, abs_width_test, IntCC::UnsignedLessThan);
            assert_eq!(same_width, width);
            assert_eq!(checked_args::<2>(&body, absolute_room, Opcode::Isub), [len, absolute]);

            let [data, byte_offset] = checked_args(&body, addr, Opcode::Iadd);
            let [lane_bytes, header] = checked_args(&body, byte_offset, Opcode::Iadd);
            assert_eq!(integer(&body, header), PackedF32::HEADER);
            let [index, stride] = checked_args(&body, lane_bytes, Opcode::Imul);
            assert_eq!(index, absolute);
            assert_eq!(integer(&body, stride), PackedF32::WIDTH);
            let [count_word] = checked_args(&body, len, Opcode::Uextend);
            let InstructionData::Load { arg: count_base, offset: count_delta, .. } =
                body.dfg.insts[defining_inst(&body, count_word)] else { panic!("initialized count load") };
            assert_eq!(body.dfg.value_type(count_word), types::I32);
            assert_eq!((count_base, i32::from(count_delta)), (data, 0));

            if store {
                assert_store_nan_bits(&body, value);
                stores += 1;
            } else {
                loads += 1;
            }
        }
    }
    assert_eq!((loads, stores), (2, 2));

    let main_symbol = symbol_for(&key);
    let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
    let (bytes, _, _, _) = compiler.compile().unwrap();
    let coff = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(coff.format(), object::BinaryFormat::Coff);
    assert_eq!(coff.architecture(), Architecture::X86_64);
    assert!(coff.symbols().any(|s| s.is_definition() && s.name().ok() == Some(main_symbol.as_str())));
}
