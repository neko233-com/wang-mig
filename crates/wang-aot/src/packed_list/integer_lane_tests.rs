use super::*;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{AbiParam, Function, Opcode};
use cranelift_codegen::Context;
use cranelift_object::object::{self, Object};

#[test]
fn packed_integer_scalar_carriers_use_the_shared_word_and_extend_by_type() {
    let build = crate::tests::in_memory_build(include_str!(
        "../../../../tests/fixtures/PackedInt32Uint32OwnerViews.wang"
    ));
    let compiler = AotCompiler::new(&build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false)
        .unwrap();

    for (element, ext) in [(PackedElement::I32, Opcode::Sextend), (PackedElement::U32, Opcode::Uextend)] {
        let mut sig = compiler.module.make_signature();
        assert_eq!(lane_carrier(element), types::I64);
        sig.params.push(AbiParam::new(lane_carrier(element)));
        sig.returns.push(AbiParam::new(types::I64));
        let mut f = Function::with_name_signature(UserFuncName::user(0, 0), sig);
        let mut cx = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut f, &mut cx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let input = b.block_params(entry)[0];
        let bits = pack_lane(&mut b, element, input);
        let value = unpack_lane(&mut b, element, bits);
        b.ins().return_(&[value]);
        b.seal_all_blocks();
        b.finalize(compiler.module.target_config());
        let instructions: Vec<_> = f.layout.block_insts(entry).collect();
        let [reduce, extend, ret] = instructions.as_slice() else {
            panic!("only integral lane packing, unpacking and return");
        };
        let d = &f.dfg;
        assert_eq!(d.insts[*reduce].opcode(), Opcode::Ireduce);
        assert_eq!(d.inst_args(*reduce), [input]);
        assert_eq!(d.inst_results(*reduce), [bits]);
        assert_eq!(d.value_type(bits), types::I32);
        assert_eq!(d.insts[*extend].opcode(), ext);
        assert_eq!(d.inst_args(*extend), [bits]);
        assert_eq!(d.inst_results(*extend), [value]);
        assert_eq!(d.value_type(value), types::I64);
        assert_eq!(d.insts[*ret].opcode(), Opcode::Return);
        assert_eq!(d.inst_args(*ret), [value]);

        let mut native = Context::for_function(f);
        let code = native.compile(compiler.module.isa(), &mut ControlPlane::default()).unwrap();
        assert!(!code.code_buffer().is_empty() && code.buffer.relocs().is_empty());
    }

    // The independent lawful app reaches these codecs through owner and
    // borrowed lane operations and the ordinary checked Windows AOT entry.
    let (bytes, _, _, _) = compiler.compile().unwrap();
    let coff = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(coff.format(), object::BinaryFormat::Coff);
    assert_eq!(coff.architecture(), object::Architecture::X86_64);
}
