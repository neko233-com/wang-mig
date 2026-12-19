#[test]
fn checked_atomic_publication_reaches_ordered_windows_bridge() {
    use crate::{tests::in_memory_build, AotCompiler};
    use cranelift_object::object::{self, Object, ObjectSection, ObjectSymbol, RelocationTarget};

    let build = in_memory_build(include_str!("../../../tests/fixtures/CheckedAtomicCasPublication.wang"));
    let compiler = AotCompiler::new(
        &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
    ).unwrap();
    assert!(compiler.self_link_win64);
    let (bytes, _, _, _) = compiler.compile().unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(file.format(), object::BinaryFormat::Coff);
    assert_eq!(file.architecture(), object::Architecture::X86_64);

    let mut ordered = 0;
    let mut constructors = 0;
    for section in file.sections() {
        for (_, reloc) in section.relocations() {
            if let RelocationTarget::Symbol(index) = reloc.target() {
                let symbol = file.symbol_by_index(index).unwrap();
                if symbol.is_undefined() {
                    match symbol.name().ok() {
                        Some("wang_win_atomic") => ordered += 1,
                        Some("wang_win_sync") => constructors += 1,
                        _ => {}
                    }
                }
            }
        }
    }
    assert_eq!(ordered, 5, "two CAS probes, two producer stores, one payload load");
    assert_eq!(constructors, 3, "only the three actual constructors use generic sync");
}
