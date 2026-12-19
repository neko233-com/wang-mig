//! Explicit OS yield for the ordinary Win64 freestanding path.
//! This does not park a Wang continuation or promise which thread runs next.
use super::*;

impl AotCompiler<'_> {
    pub(super) fn lower_thread_yield(
        &mut self, builder: &mut FunctionBuilder, args: &[Expr],
    ) -> Result<Value, String> {
        if !args.is_empty() { return Err("AOT Thread.YieldNow takes no arguments".into()); }
        if !self.self_link_win64 || self.runtime.plugin.is_some() {
            return Err(
                "AOT Thread.YieldNow requires the default Win64 MSVC self-linker with --no-plugins".into()
            );
        }
        // The Windows std::thread::yield_now used by the VM invokes the
        // same Win32 routine. Its BOOL acknowledges an OS scheduling choice,
        // not a Wang value, failure, cancellation or guarantee of fairness.
        // The freestanding linker binds this raw Win32 import to kernel32.
        let switch = self.hosted_import("SwitchToThread", &[], &[types::I32])?;
        let reference = self.runtime_ref(switch, builder.func);
        // Promise distance to our local PE import *thunk*, not to kernel32.
        // Without this flag, non-PIC Cranelift emits MOVABS + indirect CALL
        // (ADDR64). The PE linker's ADDR64-import address is the IAT slot,
        // which is data, not the function. Direct near CALL uses REL32 and
        // lands on the executable local thunk that reads the slot.
        builder.func.dfg.ext_funcs[reference].colocated = true;
        builder.ins().call(reference, &[]);
        Ok(builder.ins().iconst(types::I64, 0))
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod tests {
    use super::*;
    use cranelift_object::object::{
        self, Object, ObjectSection, ObjectSymbol, RelocationFlags, RelocationTarget, SectionKind,
    };

    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0); // only our explicitly reserved directory
        }
    }

    fn assert_linked_switch_call(coff: &[u8]) {
        let salt = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("wang-switch-link-{}-{salt}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let guard = Scratch(dir);
        let object = guard.0.join("yield.obj");
        let image = guard.0.join("yield.exe");
        std::fs::write(&object, coff).unwrap();
        crate::linker::self_link(&object, &image, &Triple::host(), WindowsSubsystem::Console).unwrap();

        // Inspect the *linked* shipping-layout PE, without running it.
        let raw = std::fs::read(image).unwrap();
        let pe = object::File::parse(raw.as_slice()).unwrap();
        assert_eq!(pe.format(), object::BinaryFormat::Pe);
        assert_eq!(pe.architecture(), object::Architecture::X86_64);
        let base = pe.relative_address_base();
        let idata = pe.section_by_name(".idata").unwrap();
        let idata_rva = (idata.address() - base) as usize;
        let imports = idata.data().unwrap();
        let at_import = |rva: usize| &imports[rva.checked_sub(idata_rva).unwrap()..];
        let word = |data: &[u8], at: usize| {
            u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize
        };
        let addr = |data: &[u8], at: usize| {
            u64::from_le_bytes(data[at..at + 8].try_into().unwrap()) as usize
        };
        let cstr = |data: &[u8]| -> Vec<u8> {
            data[..data.iter().position(|&b| b == 0).unwrap()].to_vec()
        };
        let header = word(&raw, 0x3c);
        assert_eq!(word(&raw, header), 0x4550);
        // PE32+ import directory, then the 20-byte IMAGE_IMPORT_DESCRIPTORs.
        let first = word(&raw, header + 24 + 120);
        let descriptors = at_import(first).chunks_exact(20)
            .take_while(|row| row.iter().any(|&byte| byte != 0));
        let mut iat = None;
        for row in descriptors {
            if !cstr(at_import(word(row, 12))).eq_ignore_ascii_case(b"kernel32.dll") {
                continue;
            }
            let ilt = at_import(word(row, 0));
            let first_thunk = word(row, 16);
            for (index, bytes) in ilt.chunks_exact(8).enumerate() {
                let named = addr(bytes, 0);
                if named == 0 { break; }
                if named & (1usize << 63) == 0
                    && cstr(&at_import(named)[2..]) == b"SwitchToThread"
                {
                    let slot = first_thunk + index * 8;
                    assert_eq!(addr(at_import(slot), 0), named);
                    assert!(iat.replace(slot).is_none(), "duplicate named kernel32 IAT slot");
                }
            }
        }
        let slot = iat.expect("named kernel32 SwitchToThread slot");
        let text = pe.section_by_name(".text").unwrap();
        assert_eq!(text.kind(), SectionKind::Text);
        let text_rva = (text.address() - base) as usize;
        let code = text.data().unwrap();
        let branch_target = |next: usize, displacement: &[u8]| {
            let signed = i32::from_le_bytes(displacement.try_into().unwrap());
            (next as i64 + i64::from(signed)) as usize
        };
        let thunks: Vec<_> = code.windows(6).enumerate().filter_map(|(off, bytes)| {
            (bytes.starts_with(&[0xff, 0x25])
                && branch_target(text_rva + off + 6, &bytes[2..]) == slot).then_some(text_rva + off)
        }).collect();
        assert_eq!(thunks.len(), 1, "one executable JMP [named IAT] thunk");
        let calls = code.windows(5).enumerate().filter(|(off, bytes)| {
            bytes[0] == 0xe8 && branch_target(text_rva + off + 5, &bytes[1..]) == thunks[0]
        }).count();
        assert_eq!(calls, 1, "one direct CALL to that executable thunk, not to the IAT data");
    }

    #[test]
    fn thread_yield_emits_only_a_reachable_win64_os_relocation() {
        let root = "fn main() { Thread.YieldNow(); }";
        let unused = "fn unused() { Thread.YieldNow(); } fn main() {}";
        for (source, expected) in [(root, 1), (unused, 0)] {
            let build = crate::tests::in_memory_build(source);
            let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
            let (bytes, _, _, _) = compiler.compile().unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            let undefined = file.symbols().filter(|s| {
                s.is_undefined() && s.name().ok() == Some("SwitchToThread")
            }).count();
            let relocations = file.sections().filter(|s| s.kind() == SectionKind::Text)
                .map(|section| {
                    let code = section.data().unwrap();
                    section.relocations().filter(|(off, reloc)| {
                        let RelocationTarget::Symbol(index) = reloc.target() else { return false };
                        if !file.symbol_by_index(index).is_ok_and(|s|
                            s.is_undefined() && s.name().ok() == Some("SwitchToThread"))
                        {
                            return false;
                        }
                        assert_eq!(reloc.flags(), RelocationFlags::Coff {
                            typ: object::pe::IMAGE_REL_AMD64_REL32,
                        });
                        assert_eq!(code[usize::try_from(*off).unwrap() - 1], 0xe8);
                        true
                    }).count()
                }).sum::<usize>();
            assert_eq!((undefined, relocations), (expected, expected));
            if expected != 0 {
                assert_linked_switch_call(&bytes);
            }
        }

        let build = crate::tests::in_memory_build(root);
        let plugin = AotCompiler::new(&build, true, None, Vec::new(), false).unwrap();
        assert!(plugin.compile().unwrap_err().contains("--no-plugins"));
        let cross = AotCompiler::new(&build, false, Some("x86_64-unknown-linux-gnu"), Vec::new(), false).unwrap();
        assert!(cross.compile().unwrap_err().contains("default Win64 MSVC self-linker"));
    }
}
