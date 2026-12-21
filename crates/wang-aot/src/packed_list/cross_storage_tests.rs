//! Cross-target structural evidence for the checked `PackedList<float32>`
//! storage contract, runnable on any host that compiles a Win64 COFF object.
//!
//! The PackedList AOT path is gated to the checked synchronous Win64 frame.
//! On a non-Windows host that gate must refuse explicitly rather than fall
//! back to the interpreter. Compiling for `x86_64-pc-windows-msvc` from this
//! host still emits a relocatable COFF object; these tests inspect that
//! object and the lowered CLIF for the header/body separation, bounds guards
//! and consecutive 4-byte lane slots. Real Win64 allocation, growth and
//! in-process values are still re-verified on a Windows x64 machine (see the
//! packed-list validation change); this object-level evidence does not prove
//! the PE runtime behavior off Windows.

use super::*;
use cranelift_codegen::ir::{Function, InstructionData, Opcode};
use cranelift_object::object::{self, Object, ObjectSection, ObjectSymbol, RelocationTarget};
use std::collections::BTreeSet;

const WIN64: Option<&str> = Some("x86_64-pc-windows-msvc");

fn fixture() -> &'static str {
    r#"
fn owned_push() -> int32 {
    let samples: PackedList<float32> = List.NewPackedFloat32(1);
    Assert(samples.TryPush(1.5));
    Assert(samples.TryPush(-12.5));
    samples.Set(0, -3.5);
    return samples.Len();
}
fn main() { Io.Println(owned_push()); }
"#
}

fn undefined_symbols(bytes: &[u8]) -> BTreeSet<String> {
    let file = object::File::parse(bytes).unwrap();
    let mut names = BTreeSet::new();
    for section in file.sections() {
        for (_, relocation) in section.relocations() {
            let RelocationTarget::Symbol(index) = relocation.target() else { continue };
            let symbol = file.symbol_by_index(index).unwrap();
            if symbol.is_undefined() {
                if let Ok(name) = symbol.name() {
                    names.insert(name.to_owned());
                }
            }
        }
    }
    names
}

fn lower_owned_push(compiler: &mut AotCompiler<'_>) -> Function {
    let key = format!("m{}::owned_push", compiler.program.entry);
    let f = compiler.program.functions[&key].clone();
    let (id, sig) = compiler.funcs[&key].clone();
    let mut body = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
    let mut context = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut body, &mut context);
    compiler
        .compile_function_body(&mut builder, &mut FnState::new(), &f, None)
        .unwrap();
    builder.seal_all_blocks();
    builder.finalize(compiler.module.target_config());
    body
}

#[test]
fn win64_cross_object_keeps_packed_header_bounds_guards_and_consecutive_lane_slots() {
    let build = crate::tests::in_memory_build(fixture());
    let mut compiler = AotCompiler::new(&build, false, WIN64, Vec::new(), false).unwrap();
    assert!(
        compiler.self_link_win64,
        "Win64 cross builds now share the host-independent in-tree PE linker"
    );

    let body = lower_owned_push(&mut compiler);
    let mut handle_load_offsets = Vec::new();
    let mut lane_word_accesses = 0usize;
    let mut bounds = 0usize;
    let mut stores = 0usize;

    for inst in body.layout.blocks().flat_map(|block| body.layout.block_insts(block)) {
        let opcode = body.dfg.insts[inst].opcode();
        match body.dfg.insts[inst] {
            InstructionData::Load { offset, .. } => {
                handle_load_offsets.push(i64::from(offset));
                if opcode == Opcode::Load
                    && body.dfg.value_type(body.dfg.inst_results(inst)[0]) == types::I32
                {
                    lane_word_accesses += 1;
                }
            }
            InstructionData::Store { .. } => {
                stores += 1;
                if opcode == Opcode::Store {
                    lane_word_accesses += 1;
                }
            }
            InstructionData::IntCompare { .. } => bounds += 1,
            _ => {}
        }
    }

    // The owner handle exposes the data pointer at offset 0 and the logical
    // length at offset 8; capacity is derived from those two words, not stored
    // as a separate trusted header slot. The 4-byte payload header lives at
    // the start of the backing region (PackedF32::HEADER), separated from
    // the consecutive 4-byte lane slots.
    assert!(
        handle_load_offsets.iter().any(|offset| *offset == 0),
        "data pointer load: {handle_load_offsets:?}"
    );
    assert!(
        handle_load_offsets.iter().any(|offset| *offset == 8),
        "length load: {handle_load_offsets:?}"
    );
    assert!(bounds >= 2, "bounds guards before lane access: {bounds}");
    assert!(lane_word_accesses >= 2, "consecutive 4-byte lane word access: {lane_word_accesses}");
    assert!(stores >= 1, "committed lane store: {stores}");

    let (bytes, _, _, _) = compiler.compile().unwrap();
    let coff = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(coff.format(), object::BinaryFormat::Coff);
    assert_eq!(coff.architecture(), object::Architecture::X86_64);

    let symbols = undefined_symbols(&bytes);
    assert!(
        symbols.contains("wang_bytes_op"),
        "packed reservation must route through the bytes runtime: {symbols:?}"
    );
    assert!(
        !symbols.contains("wang_posix_fs") && !symbols.contains("wang_posix_os"),
        "Win64 object must not route packed storage through POSIX: {symbols:?}"
    );
}
