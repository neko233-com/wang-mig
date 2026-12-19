use super::*;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{AbiParam, Block, Function, InstructionData, Opcode, ValueDef};
use cranelift_codegen::Context;
use cranelift_object::object::{self, Object};

#[test]
fn checked_within_copy_guards_one_directional_word_pair() {
    let build = crate::tests::in_memory_build(include_str!(
        "../../../../tests/fixtures/PackedFloat32CopyWithin.wang"
    ));
    let compiler = AotCompiler::new(&build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false)
        .unwrap();
    let mut sig = compiler.module.make_signature();
    sig.params.extend((0..7).map(|_| AbiParam::new(types::I64)));
    sig.returns.push(AbiParam::new(types::I8));
    let mut body = Function::with_name_signature(UserFuncName::user(0, 0), sig);
    let mut cx = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut body, &mut cx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let [data, len, base, width, dst, src, count] = <[Value; 7]>::try_from(b.block_params(entry))
        .unwrap();
    let result = copy_within_words(&mut b, data, len, base, width, dst, src, count);
    b.ins().return_(&[result]);
    b.seal_all_blocks();
    b.finalize(compiler.module.target_config());

    let dfg = &body.dfg;
    let edges = |block: Block| {
        let end = body.layout.last_inst(block).unwrap();
        dfg.insts[end].branch_destination(&dfg.jump_tables, &dfg.exception_tables)
            .iter().map(|dest| dest.block(&dfg.value_lists)).collect::<Vec<_>>()
    };
    let [extent, done] = <[Block; 2]>::try_from(edges(entry)).unwrap();
    let [starts, bad] = <[Block; 2]>::try_from(edges(extent)).unwrap();
    assert_eq!(bad, done);
    let [widths, bad] = <[Block; 2]>::try_from(edges(starts)).unwrap();
    assert_eq!(bad, done);
    let [valid, bad] = <[Block; 2]>::try_from(edges(widths)).unwrap();
    assert_eq!(bad, done);
    let [no_touch, setup] = <[Block; 2]>::try_from(edges(valid)).unwrap();
    assert_eq!(no_touch, done);
    let [head] = <[Block; 1]>::try_from(edges(setup)).unwrap();
    let [lane, stop] = <[Block; 2]>::try_from(edges(head)).unwrap();
    assert_eq!(stop, done);
    assert_eq!(edges(lane), [head]);
    assert_eq!(dfg.insts[body.layout.last_inst(done).unwrap()].opcode(), Opcode::Return);

    let def = |v| match dfg.value_def(v) {
        ValueDef::Result(inst, _) => inst,
        _ => panic!("expected real SSA result"),
    };

    let condition = |block: Block| dfg.inst_args(body.layout.last_inst(block).unwrap())[0];
    let cmp_args = |v: Value| {
        let inst = def(v);
        assert!(matches!(dfg.insts[inst], InstructionData::IntCompare {
            cond: IntCC::UnsignedLessThanOrEqual, ..
        }));
        <[Value; 2]>::try_from(dfg.inst_args(inst)).unwrap()
    };
    assert_eq!(cmp_args(condition(entry)), [base, len]);
    let [width_value, remaining] = cmp_args(condition(extent));
    assert_eq!(width_value, width);
    assert_eq!(dfg.insts[def(remaining)].opcode(), Opcode::Isub);
    assert_eq!(dfg.inst_args(def(remaining)), [len, base]);

    let both = |block| {
        let inst = def(condition(block));
        assert_eq!(dfg.insts[inst].opcode(), Opcode::Band);
        <[Value; 2]>::try_from(dfg.inst_args(inst)).unwrap()
    };
    let [dest_fits, source_fits] = both(starts);
    assert_eq!(cmp_args(dest_fits), [dst, width]);
    assert_eq!(cmp_args(source_fits), [src, width]);
    let [dest_fits, source_fits] = both(widths);
    for (fits, at) in [(dest_fits, dst), (source_fits, src)] {
        let [n, room] = cmp_args(fits);
        assert_eq!(n, count);
        assert_eq!(dfg.insts[def(room)].opcode(), Opcode::Isub);
        assert_eq!(dfg.inst_args(def(room)), [width, at]);
    }

    let mut mem = Vec::new();
    let mut choose = Vec::new();
    for block in body.layout.blocks() {
        for inst in body.layout.block_insts(block) {
            let op = dfg.insts[inst].opcode();
            if matches!(op, Opcode::Load | Opcode::Store) { mem.push((block, inst, op)); }
            if op == Opcode::Select { choose.push((block, inst)); }
            assert!(!matches!(op, Opcode::Call | Opcode::CallIndirect | Opcode::Fdemote
                | Opcode::Fpromote | Opcode::Bitcast));
        }
    }
    let [(load_block, load, Opcode::Load), (store_block, store, Opcode::Store)] = mem.as_slice()
        else { panic!("one raw lane load followed by one raw lane store"); };
    assert_eq!((*load_block, *store_block), (lane, lane));
    let [bits] = dfg.inst_results(*load) else { panic!("one word"); };
    assert_eq!(dfg.value_type(*bits), types::I32);
    assert_eq!(dfg.inst_args(*store)[0], *bits);
    let [(choose_block, pick)] = choose.as_slice() else { panic!("one loop direction choice"); };
    assert_eq!(*choose_block, lane);
    let [reverse, backward, forward] = <[Value; 3]>::try_from(dfg.inst_args(*pick)).unwrap();
    assert_eq!(dfg.block_params(head), [forward]);
    assert_eq!(dfg.insts[def(backward)].opcode(), Opcode::Isub);
    assert_eq!(dfg.inst_args(def(backward))[1], forward);
    let [rightward, overlap] = <[Value; 2]>::try_from(dfg.inst_args(def(reverse))).unwrap();
    assert_eq!(dfg.insts[def(reverse)].opcode(), Opcode::Band);
    assert!(matches!(dfg.insts[def(rightward)], InstructionData::IntCompare {
        cond: IntCC::UnsignedGreaterThan, ..
    }));
    assert_eq!(dfg.inst_args(def(rightward)), [dst, src]);
    assert!(matches!(dfg.insts[def(overlap)], InstructionData::IntCompare {
        cond: IntCC::UnsignedLessThan, ..
    }));
    let [overlap_dst, src_end] = <[Value; 2]>::try_from(dfg.inst_args(def(overlap))).unwrap();
    assert_eq!(overlap_dst, dst);
    assert_eq!(dfg.insts[def(src_end)].opcode(), Opcode::Iadd);
    assert_eq!(dfg.inst_args(def(src_end)), [src, count]);

    let mut native = Context::for_function(body);
    let code = native.compile(compiler.module.isa(), &mut ControlPlane::default()).unwrap();
    assert!(!code.code_buffer().is_empty() && code.buffer.relocs().is_empty());

    // Also compile the real checked Wang fixture through ordinary entry and lowering.
    let (bin, _, _, _) = compiler.compile().unwrap();
    let coff = object::File::parse(bin.as_slice()).unwrap();
    assert_eq!(coff.format(), object::BinaryFormat::Coff);
    assert_eq!(coff.architecture(), object::Architecture::X86_64);
}
