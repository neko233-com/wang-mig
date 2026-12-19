use super::*;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::dominator_tree::DominatorTree;
use cranelift_codegen::flowgraph::ControlFlowGraph;
use cranelift_codegen::ir::{Function, Inst, InstructionData, Opcode, ValueDef};
use cranelift_codegen::Context;
use cranelift_object::object::{self, Architecture, Object, ObjectSymbol};

fn producer(body: &Function, value: Value) -> Option<Inst> {
    match body.dfg.value_def(body.dfg.resolve_aliases(value)) {
        ValueDef::Result(inst, _) => Some(inst),
        _ => None,
    }
}

fn stack_base(body: &Function, value: Value) -> Option<(StackSlot, i32)> {
    match body.dfg.insts[producer(body, value)?] {
        InstructionData::StackAddr { opcode: Opcode::StackAddr, stack_slot, offset } => {
            Some((stack_slot, i32::from(offset)))
        }
        _ => None,
    }
}

fn assert_row_access(
    body: &Function,
    flow: &ControlFlowGraph,
    addr: Inst,
    stride_value: Value,
    stride: usize,
) {
    let scale = producer(body, stride_value).expect("checked row displacement");
    assert_eq!(body.dfg.insts[scale].opcode(), Opcode::Imul);
    let [_, width] = body.dfg.inst_args(scale) else { panic!("index and stride"); };
    let constant = producer(body, *width).expect("constant checked row stride");
    let InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } = body.dfg.insts[constant] else {
        panic!("not a constant row stride");
    };
    assert_eq!(imm.bits(), stride as i64);
    let access = body.layout.inst_block(addr).unwrap();
    let predecessors: Vec<_> = flow.pred_iter(access).collect();
    let [pred] = predecessors.as_slice() else { panic!("one checked row access edge"); };
    let InstructionData::Brif { blocks, .. } = body.dfg.insts[pred.inst] else {
        panic!("row address is not behind its bounds branch");
    };
    let [failure, valid] = blocks.map(|target| target.block(&body.dfg.value_lists));
    assert_ne!(failure, access);
    assert_eq!(valid, access);
}

#[test]
fn paired_pod_places_lower_to_distinct_bounded_win64_stack_slots() {
    let source = include_str!("../../../../tests/CheckedPairedPackedLocalRecords.test.wang");
    let build = crate::tests::in_memory_build(source);
    let cases = [
        ("positions", [(24, 4), (24, 4)], true),
        ("timestamps", [(16, 8), (16, 8)], true),
        ("mixed_frame", [(12, 4), (16, 8)], false),
    ];
    let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
    // Direct body lowering bypasses AotCompiler::compile's normal global-data
    // declarations. Set up the same sorted, non-pruned slots for this fixture
    // (which reads trace); the full compile below still emits the real object.
    let mut keys: Vec<_> = compiler.program.globals.values()
        .filter(|g| !compiler.pruned_modules.contains_key(&g.module))
        .map(|g| &g.key).collect();
    keys.sort();
    for (index, key) in keys.into_iter().enumerate() {
        let slot = compiler.module.declare_data(&format!("wang_global_{index}"), Linkage::Local, true, false)
            .expect("declare actual fixture global slot");
        let mut data = DataDescription::new();
        data.set_align(8);
        data.define(vec![0; 8].into_boxed_slice());
        compiler.module.define_data(slot, &data).expect("define actual fixture global slot");
        compiler.global_slots.insert(key.clone(), slot);
    }
    for (name, shapes, writes) in cases {
        let key = format!("m{}::{name}", build.program.entry);
        let f = compiler.program.functions[&key].clone();
        let (id, sig) = compiler.funcs[&key].clone();
        let mut body = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
        let mut ctx = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut body, &mut ctx);
        let mut state = FnState::new();
        compiler.compile_function_body(&mut builder, &mut state, &f, None).unwrap();
        builder.seal_all_blocks();
        builder.finalize(compiler.module.target_config());

        let [Some(first), Some(second)] = state.packed_local else { panic!("two actual slots"); };
        assert_ne!(first.declaration, second.declaration);
        assert_ne!(first.slot, second.slot);
        let places = [first, second];
        for (place, (bytes, align)) in places.into_iter().zip(shapes) {
            let d = &body.sized_stack_slots[place.slot];
            assert_eq!(d.kind, StackSlotKind::ExplicitSlot);
            assert_eq!((d.size as usize, 1usize << d.align_shift), (bytes, align));
            assert_eq!((place.layout.bytes(), place.layout.align()), (bytes, align));
        }

        let flow = ControlFlowGraph::with_function(&body);
        let dom = DominatorTree::with_function(&body, &flow);
        let mut init_offsets = [Vec::new(), Vec::new()];
        let mut reads = [0; 2];
        let mut updates = [0; 2];
        for block in body.layout.blocks().filter(|b| dom.is_reachable(*b)) {
            for inst in body.layout.block_insts(block) {
                let (addr, value, offset, store) = match body.dfg.insts[inst] {
                    InstructionData::Load { arg, offset, .. } =>
                        (arg, body.dfg.inst_results(inst)[0], i32::from(offset), false),
                    InstructionData::Store { args: [val, addr], offset, .. } =>
                        (addr, val, i32::from(offset), true),
                    _ => continue,
                };
                if let Some((slot, at)) = stack_base(&body, addr) {
                    if let Some(i) = places.iter().position(|place| place.slot == slot) {
                        assert!(store && offset == 0 && body.dfg.value_type(value) == types::I32);
                        init_offsets[i].push(at);
                    }
                    continue;
                }
                let Some(add) = producer(&body, addr) else { continue };
                if body.dfg.insts[add].opcode() != Opcode::Iadd { continue; }
                let [base, displacement] = body.dfg.inst_args(add) else { continue };
                let Some((slot, start)) = stack_base(&body, *base) else { continue };
                let Some(i) = places.iter().position(|place| place.slot == slot) else { continue };
                let place = places[i];
                assert_eq!(start, 0);
                assert!(offset >= 0 && offset % 4 == 0 && (offset as usize) < place.layout.stride());
                assert_eq!(body.dfg.value_type(value), types::I32);
                assert_row_access(&body, &flow, add, *displacement, place.layout.stride());
                if store { updates[i] += 1; } else { reads[i] += 1; }
            }
        }
        for (i, offsets) in init_offsets.iter_mut().enumerate() {
            offsets.sort_unstable();
            assert_eq!(*offsets, (0..shapes[i].0 as i32).step_by(4).collect::<Vec<_>>());
            assert!(reads[i] >= places[i].layout.row_words());
        }
        assert_eq!(updates, [0, if writes { second.layout.row_words() } else { 0 }]);

        // Cranelift's real emitted-frame metadata, not declared sizes alone.
        let mut lower = Context::for_function(body);
        let code = lower.compile(compiler.module.isa(), &mut ControlPlane::default()).unwrap();
        assert!(!code.code_buffer().is_empty());
        let frame = code.buffer.frame_layout().expect("declared stack slots reach machine code");
        let base = places.map(|place| frame.stackslots.get(place.slot).unwrap().offset as usize);
        for i in 0..2 {
            assert_eq!(base[i] % shapes[i].1, 0);
        }
        assert!(base[0] + shapes[0].0 <= base[1] || base[1] + shapes[1].0 <= base[0],
            "{name}: machine stack rows overlap");
    }

    let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
    let (bytes, _, _, _) = compiler.compile().unwrap();
    let object = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(object.architecture(), Architecture::X86_64);
    for (name, _, _) in cases {
        let label = symbol_for(&format!("m{}::{name}", build.program.entry));
        assert!(object.symbols().any(|sym| sym.is_definition()
            && sym.kind() == object::SymbolKind::Text && sym.name().ok() == Some(label.as_str())));
    }
}
