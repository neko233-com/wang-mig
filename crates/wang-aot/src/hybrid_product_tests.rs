//! 产物级复验：真实 [`AotCompiler::compile`] 路径产出的对象文件与 WHM1 元数据段。
//!
//! 不直接构造表 API，而是走完整 codegen：编译一个小样例 → 取对象字节与 WHM1 字节 →
//! 在对象符号表中定位 `wang_hybrid_meta` 数据符号 → 解码内嵌段 → 校验入口描述符、
//! 调用计划与逐方法栈图，并用 `scan_roots` 实扫一帧。

use super::*;
use object::{Object, ObjectSection, ObjectSymbol};
use wang_core::hybrid::abi::{AbiScalar, AbiType, ArgLocation, ReturnLocation};
use wang_core::hybrid::stackmap::SlotKind;

fn sample_build() -> Build {
    crate::tests::in_memory_build(
        r#"
        fn add(a: int, b: int) -> int { return a + b; }
        fn greet(name: string) -> string { return name; }
        fn main() { add(1, 2); greet("hi"); }
        "#,
    )
}

fn symbol_data<'a>(file: &'a object::File<'a>, sym: &object::Symbol<'a, 'a>) -> Vec<u8> {
    let section = file
        .section_by_index(sym.section_index().expect("defined data symbol has a section"))
        .expect("hybrid meta section exists");
    let data = section.data().expect("hybrid meta section data readable");
    let start = (sym.address().saturating_sub(section.address())) as usize;
    // Mach-O local data symbols may carry nlist size 0; in that case the
    // symbol's data runs to the end of its section.
    let end = if sym.size() == 0 {
        data.len()
    } else {
        start + sym.size() as usize
    };
    data[start..end].to_vec()
}

#[test]
fn whm1_meta_is_embedded_in_object_and_roundtrips() {
    let build = sample_build();
    let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
    let (object, _, _, whm) = compiler.compile().unwrap();
    assert!(!whm.is_empty(), "WHM1 段不应为空表");

    // 返回的元数据段可独立解码。
    let meta = AotHybridMeta::decode(&whm).expect("returned WHM1 decodes");
    assert!(meta.entries.len() >= 2, "至少覆盖 add/greet 两个 native 方法");
    assert_eq!(meta.stackmaps.len(), meta.entries.len());

    // 对象文件内嵌同名数据符号，字节与返回段一致。
    let file = object::File::parse(object.as_slice()).expect("emitted object parses");
    let expected_symbol = format!("_{}", hybrid_emit::HYBRID_META_SYMBOL);
    let sym = file
        .symbols()
        .find(|s| {
            let name = s.name().unwrap_or("");
            name == hybrid_emit::HYBRID_META_SYMBOL || name == expected_symbol
        })
        .expect("hybrid meta data symbol embedded in object");
    assert!(sym.is_definition(), "hybrid meta symbol is a defined data symbol");
    let embedded = symbol_data(&file, &sym);
    assert_eq!(embedded, whm, "object 内嵌段与产物返回段一致");

    let decoded = AotHybridMeta::decode(&embedded).expect("embedded WHM1 decodes");
    assert_eq!(decoded.entries.len(), meta.entries.len());
    assert_eq!(decoded.stackmaps.len(), meta.stackmaps.len());
}

#[test]
fn native_entries_carry_abi_signature_and_call_plan() {
    let build = sample_build();
    let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
    let (_, _, _, whm) = compiler.compile().unwrap();
    let meta = AotHybridMeta::decode(&whm).unwrap();

    // add(int, int) -> int：两个 I64 标量参数 + I64 返回。
    let add = meta
        .entries
        .entries().iter()
        .find(|e| {
            e.signature.params.len() == 2
                && e.signature.params.iter().all(|p| *p == AbiType::Scalar(AbiScalar::I64))
                && e.signature.ret == AbiType::Scalar(AbiScalar::I64)
        })
        .expect("add entry present");
    assert_eq!(add.plan.locations.len(), 2);
    assert_eq!(add.plan.ret, ReturnLocation::Gpr);
    assert!(add.plan.gpr_used >= 2);

    // greet(str) -> str：引用参数 + 引用返回。
    let greet = meta
        .entries
        .entries().iter()
        .find(|e| e.signature.params == [AbiType::Ref] && e.signature.ret == AbiType::Ref)
        .expect("greet entry present");
    assert_eq!(greet.plan.locations.len(), 1);
    assert_eq!(greet.plan.locations[0], ArgLocation::Gpr(0));
    assert_eq!(greet.plan.ret, ReturnLocation::Gpr);

    // 两个句柄分别对应各自栈图。
    assert!(meta.stackmaps.get(add.handle).is_some());
    assert!(meta.stackmaps.get(greet.handle).is_some());
}

#[test]
fn stackmap_describes_frame_slots_and_scans_ref_roots() {
    let build = sample_build();
    let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
    let (_, _, _, whm) = compiler.compile().unwrap();
    let meta = AotHybridMeta::decode(&whm).unwrap();

    let greet = meta
        .entries
        .entries().iter()
        .find(|e| e.signature.params == [AbiType::Ref] && e.signature.ret == AbiType::Ref)
        .expect("greet entry present");
    let map = meta.stackmaps.get(greet.handle).expect("greet stackmap present");

    // 帧字：参数槽 + 返回值槽；入口返回槽已死，调用点返回槽为引用。
    let entry = map.descriptor(0).expect("entry safepoint pc=0");
    assert_eq!(entry.words.len(), 2);
    assert!(matches!(entry.words[0], SlotKind::Ref(_)));
    assert_eq!(entry.words[1], SlotKind::Dead);

    let body = map.descriptor(1).expect("call-site safepoint pc=1");
    assert_eq!(body.words.len(), 2);
    assert!(matches!(body.words[0], SlotKind::Ref(_)));
    assert!(matches!(body.words[1], SlotKind::Ref(_)));

    // 实扫一帧：参数槽是根；调用点返回槽已是引用根，入口返回槽不是根。
    let roots = map.scan_roots(1, &[0xDEAD_BEEF, 0x0000_0000]).unwrap();
    assert_eq!(roots, vec![0xDEAD_BEEF, 0x0000_0000]);
    let entry_roots = map.scan_roots(0, &[0xDEAD_BEEF, 0x0000_0000]).unwrap();
    assert_eq!(entry_roots, vec![0xDEAD_BEEF]);

    // add 的帧两个标量参数 + 标量返回：任何 safepoint 都不产出引用根。
    let add = meta
        .entries
        .entries().iter()
        .find(|e| e.signature.params.len() == 2
            && e.signature.params.iter().all(|p| *p == AbiType::Scalar(AbiScalar::I64)))
        .expect("add entry present");
    let add_map = meta.stackmaps.get(add.handle).expect("add stackmap present");
    let frame = [0x1111_2222, 0x3333_4444, 0x5555_6666];
    assert_eq!(add_map.scan_roots(0, &frame).unwrap(), Vec::<u64>::new());
    assert_eq!(add_map.scan_roots(1, &frame).unwrap(), Vec::<u64>::new());
}
