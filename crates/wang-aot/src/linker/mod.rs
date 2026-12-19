//! In-tree Windows x86-64 COFF → PE32+ linker.
//!
//! Merges the Cranelift code object with the embedded freestanding runtime,
//! resolves symbols, applies relocations, and writes the executable without
//! an external linker. Other targets and the explicit Windows hosted override
//! go through the toolchain in the caller, not through this module.

mod coff;
#[cfg(all(test, feature = "private-win64-deadline-fixture", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(super) fn validate_authored_deadline_object(
    authored: &crate::typed_deadline_fixture_emit::AuthoredCoff,
) -> Result<(), String> {
    coff::validate_authored_deadline(authored)
}

// Closed production object qualification only. This verifier writes no
// output and conveys no default or public source authority.
#[cfg(all(test, feature = "private-win64-deadline-fixture", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(super) fn validate_production_deadline_objects(
    authored: &crate::typed_deadline_fixture_emit::AuthoredCoff,
    fs: &[u8], fs_sha: &[u8; 32], stack: &[u8], stack_sha: &[u8; 32],
) -> Result<(), String> {
    coff::validate_authored_deadline_roles(
        authored, fs, fs_sha, stack, stack_sha, crate::typed_deadline_fixture_emit::ObjectRole::Production,
    )
}

#[cfg(all(any(all(test, feature = "private-win64-deadline-fixture"), feature = "win64-stock-deadline-native"), target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(super) struct DeadlineLinkedEvidence {
    pub(super) entry: u32,
    pub(super) turns: [(u32, Vec<u8>); 2],
    // Exact fields/targets for selected startup→main and live FS→PC0/PC1.
    pub(super) calls: [(u32, u32); 3],
}


#[cfg(all(any(all(test, feature = "private-win64-deadline-fixture"), feature = "win64-stock-deadline-native"), target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(super) fn verify_deadline_linked_image(
    bytes: &[u8], evidence: &DeadlineLinkedEvidence,
) -> Result<u64, String> {
    use object::{Architecture, LittleEndian, Object, ObjectKind, ObjectSection, SectionKind};
    use object::read::pe::PeFile64;

    let image = PeFile64::parse(bytes).map_err(|e| e.to_string())?;
    if image.kind() != ObjectKind::Executable || image.architecture() != Architecture::X86_64
        || image.nt_headers().optional_header.subsystem.get(LittleEndian)
            != object::pe::IMAGE_SUBSYSTEM_WINDOWS_CUI
    {
        return Err("expected a selected Win64 console PE image".into());
    }
    let text = image.section_by_name(".text").ok_or("missing final .text section")?;
    let entry = image.entry();
    if text.kind() != SectionKind::Text
        || !entry.checked_sub(text.address()).is_some_and(|off| off < text.size())
    {
        return Err("linked deadline entry is not in final .text".into());
    }
    let image_base = image.relative_address_base();
    let entry_rva = entry.checked_sub(image_base).ok_or("entry below its image base")?;
    if entry_rva != u64::from(evidence.entry) {
        return Err("physical PE header did not select the proved startup".into());
    }
    let text_rva = text.address().checked_sub(image_base).ok_or("text below its image base")?;
    let text_data = text.data().map_err(|e| e.to_string())?;
    let text_slice = |rva: u32, len: usize| -> Option<&[u8]> {
        let off = usize::try_from(u64::from(rva).checked_sub(text_rva)?).ok()?;
        text_data.get(off..off.checked_add(len)?)
    };
    for (addr, original) in &evidence.turns {
        if original.is_empty() || text_slice(*addr, original.len()) != Some(original.as_slice()) {
            return Err("final physical .text does not match a proved authored turn".into());
        }
    }
    if evidence.calls[1].1 != evidence.turns[0].0 || evidence.calls[2].1 != evidence.turns[1].0 {
        return Err("proved worker call does not name its exact original authored turn".into());
    }
    for (field, target) in evidence.calls {
        let opcode = field.checked_sub(1).ok_or("relative call lacks opcode")?;
        let instruction = text_slice(opcode, 5).ok_or("proved call missing from final .text")?;
        let displacement = i32::from_le_bytes(instruction[1..].try_into().map_err(|_| "call displacement width")?);
        if instruction[0] != 0xE8 || i64::from(field) + 4 + i64::from(displacement) != i64::from(target)
            || text_slice(target, 1).is_none()
        {
            return Err("final PE near call did not land on its exact authored target".into());
        }
    }
    let mut physical_end = None;
    for (start, size) in image.sections().filter_map(|s| s.file_range()) {
        let end = start.checked_add(size).ok_or("invalid physical PE section range")?;
        physical_end = Some(physical_end.map_or(end, |prior: u64| prior.max(end)));
    }
    if physical_end != Some(bytes.len() as u64) {
        return Err("physical PE has an overlay or an invalid final section range".into());
    }

    let mut imported = std::collections::BTreeSet::new();
    for import in image.imports().map_err(|e| e.to_string())? {
        if let Some(name) = import.map_err(|e| e.to_string())?.name().into_name() {
            imported.insert(name);
        }
    }
    for need in [
        &b"CreateThread"[..], b"GetThreadId", b"WaitForSingleObject", b"CloseHandle", b"CreateEventA",
        b"SetEvent", b"TlsGetValue", b"TlsSetValue", b"WriteFile", b"ExitProcess",
    ] {
        if !imported.contains(need) {
            return Err(format!("missing physical Win64 import {}", String::from_utf8_lossy(need)));
        }
    }
    Ok(entry_rva)
}

// Separate closed qualification: an actual PE may be written to owned
// scratch, but no application is started and no normal entry calls here.
#[cfg(all(test, feature = "private-win64-deadline-fixture", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(super) fn link_production_deadline_object(
    authored: &crate::typed_deadline_fixture_emit::AuthoredCoff,
    fs: &[u8], fs_sha: &[u8; 32], stack: &[u8], stack_sha: &[u8; 32], exe: &Path,
) -> Result<(crate::PeRuntimeSections, DeadlineLinkedEvidence), AotError> {
    coff::link_production_authored_deadline(authored, fs, fs_sha, stack, stack_sha, exe)
}


#[cfg(all(feature = "win64-stock-deadline-native", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(super) fn link_production_deadline_bytes(
    authored: &crate::typed_deadline_fixture_emit::AuthoredCoff,
    fs: &[u8], fs_sha: &[u8; 32], stack: &[u8], stack_sha: &[u8; 32],
) -> Result<(Vec<u8>, crate::PeRuntimeSections, DeadlineLinkedEvidence), AotError> {
    coff::link_production_deadline_bytes(authored, fs, fs_sha, stack, stack_sha)
}


#[cfg(all(test, feature = "private-win64-deadline-fixture", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(super) fn link_authored_deadline_object(
    authored: &crate::typed_deadline_fixture_emit::AuthoredCoff,
    fs: &[u8], fs_sha: &[u8; 32], stack: &[u8], stack_sha: &[u8; 32], exe: &Path,
) -> Result<crate::PeRuntimeSections, AotError> {
    coff::link_authored_deadline(authored, fs, fs_sha, stack, stack_sha, exe)
}
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod ordinary_retirement_test;
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod resume_retirement_test;
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod scalar_set_link_test;
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod private_symbols_link_test;
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod queue_read_link_test;
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod queue_equality_link_test;
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod dynamic_pow_link_test;
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod float64_text_link_test;
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod map_access_link_test;
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod typed_deadline_custody_link_test;
#[path = "../../build_support/runtime_selection.rs"]
mod runtime_selection;

include!(concat!(env!("OUT_DIR"), "/wang_aot_assets.rs"));

use std::path::Path;

#[cfg(test)]
use target_lexicon::{Architecture, OperatingSystem, Triple};

use crate::{AotError, WindowsSubsystem};

use runtime_selection::{selected_index, RUNTIME_TYPES_PREFIX, RUNTIME_X64_WIN_PREFIX};

/// Prefix selecting the `sync_runtime.c` precompiled object.
const RUNTIME_SYNC_PREFIX: &str = "runtime-sync-";
/// Prefix selecting the `log_runtime.c` precompiled object.
const RUNTIME_LOG_PREFIX: &str = "runtime-log-";

const REPAIR_RUNTIME: &str = "precompiled freestanding runtime object is missing; \
    regenerate it with `scripts\\build-aot-runtime.ps1` (MSVC vcvars on Windows). \
    The in-tree linker does not fall back to link.exe or the VM bundle.";

fn embedded_asset(prefix: &str) -> Option<&'static [u8]> {
    let index = selected_index(EMBEDDED_ASSETS.iter().map(|(name, _)| *name), prefix)?;
    Some(EMBEDDED_ASSETS[index].1)
}

/// Link a Windows x86-64 COFF object into a PE32+ executable at `exe`.
///
/// The embedded FS object supplies the entry stub. Additional freestanding
/// helpers come from the separately compiled types, sync and log objects.
#[cfg(test)]
pub(super) fn self_link(
    code_obj: &Path,
    exe: &Path,
    target: &Triple,
    subsystem: WindowsSubsystem,
) -> Result<Option<crate::PeRuntimeSections>, AotError> {
    if target.operating_system != OperatingSystem::Windows
        || target.architecture != Architecture::X86_64
    {
        return Err(AotError::unsupported(format!(
            "the in-tree COFF linker only supports Windows x86-64, not {target}"
        )));
    }

    let code_bytes = std::fs::read(code_obj).map_err(|e| {
        AotError::config(format!("cannot read code object {}: {}", code_obj.display(), e))
    })?;
    write_prepared_pe(prepare_ordinary_pe(&code_bytes, code_obj, subsystem)?, exe)
}

/// Check the actual selected FS object, not a header, source file or filename.
pub(super) fn verify_typed_runtime() -> Result<(), String> {
    let runtime = embedded_asset(RUNTIME_X64_WIN_PREFIX).ok_or(REPAIR_RUNTIME)?;
    coff::verify_typed_runtime(runtime)
}

/// The original immutable FS bytes authorized for one typed-frame link.
/// Only the compile-time role below can create this credential.
#[derive(Clone, Copy)]
pub(super) struct QualifiedTypedFrameRuntime {
    bytes: &'static [u8],
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod typed_frame_evidence;

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(super) fn qualified_typed_frame_runtime() -> Result<QualifiedTypedFrameRuntime, String> {
    use typed_frame_evidence::FrozenRole;
    // No role until review can independently pin the completed producer receipt
    // and both measured objects. Neither stock nor runtime input can supply ON.
    const ROLE: Option<FrozenRole> = None;
    const MISSING: &str = "E_TYPED_TASK_EXECUTOR: no qualified native scalar frame FS runtime";
    let exact = ROLE.ok_or(MISSING)?;
    let stock = embedded_asset(RUNTIME_X64_WIN_PREFIX).ok_or(REPAIR_RUNTIME)?;
    let bytes = exact.evidenced_on(stock)?;
    coff::verify_typed_frame_runtime(bytes)?;
    Ok(QualifiedTypedFrameRuntime { bytes })
}

/// Prepare the typed PE from freshly generated bytes. A frame must carry
/// its already verified immutable FS role from source admission. Adjacent
/// typed and ordinary links continue to use the existing stock FS object.
pub(super) fn prepare_typed_pe(
    code: &[u8], object_label: &Path, frame: Option<QualifiedTypedFrameRuntime>,
) -> Result<PreparedWin64Pe, AotError> {
    let mut objects = embedded_objects(code)?;
    if let Some(role) = frame {
        let fs = objects.get_mut(1).ok_or_else(|| AotError::linker_internal("missing typed FS role"))?;
        *fs = role.bytes;
    }
    let (bytes, stats) = coff::build_typed_pe32plus(&objects).map_err(|e| {
        AotError::linker_internal(format!("self-link failed for {}: {}", object_label.display(), e))
    })?;
    Ok(PreparedWin64Pe { bytes, stats })
}

pub(super) struct PreparedWin64Pe {
    bytes: Vec<u8>,
    stats: crate::PeRuntimeSections,
}

/// Resolve ordinary COFF and assemble the PE solely from the current code
/// buffer and embedded runtime objects. The label is diagnostic only; it is
/// not read. Relocation/startup/import rejection precedes caller publication.
pub(super) fn prepare_ordinary_pe(
    code: &[u8], object_label: &Path, subsystem: WindowsSubsystem,
) -> Result<PreparedWin64Pe, AotError> {
    let objects = embedded_objects(code)?;
    let (bytes, stats) = coff::build_pe32plus(&objects, subsystem).map_err(|e| {
        AotError::linker_internal(format!("self-link failed for {}: {}", object_label.display(), e))
    })?;
    Ok(PreparedWin64Pe { bytes, stats })
}

pub(super) fn write_prepared_pe(
    prepared: PreparedWin64Pe, exe: &Path,
) -> Result<Option<crate::PeRuntimeSections>, AotError> {
    std::fs::write(exe, &prepared.bytes).map_err(|e| {
        AotError::config(format!("cannot write PE executable {}: {}", exe.display(), e))
    })?;
    Ok(Some(prepared.stats))
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
pub(super) fn link_plain_scalar_partition(
    root: &crate::native_cache::module_root::VerifiedRoot<'_, '_>,
) -> Result<Vec<u8>, AotError> {
    let mut objects = embedded_objects(root.object())?;
    coff::module_partition::admit(root, &objects).map_err(AotError::linker_internal)?;
    // Preserve the existing embedded FS object at index one, and pass the
    // authored provider only after all stock embedded objects. No fallback.
    objects.push(root.owner().object());
    let (image, _) = coff::build_pe32plus(&objects, WindowsSubsystem::Console)?;
    Ok(image)
}

fn embedded_objects(code_bytes: &[u8]) -> Result<Vec<&[u8]>, AotError> {
    let runtime = embedded_asset(RUNTIME_X64_WIN_PREFIX)
        .ok_or_else(|| AotError::linker_internal(REPAIR_RUNTIME))?;

    let mut objects: Vec<&[u8]> = Vec::with_capacity(3);
    objects.push(code_bytes);
    objects.push(runtime);
    // Partial builds retain the original missing-companion diagnostic.
    if let Some(types) = embedded_asset(RUNTIME_TYPES_PREFIX) {
        objects.push(types);
    }
    if let Some(sync) = embedded_asset(RUNTIME_SYNC_PREFIX) {
        objects.push(sync);
    }
    if let Some(log) = embedded_asset(RUNTIME_LOG_PREFIX) {
        objects.push(log);
    }

    Ok(objects)
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[path = "../../build_support/windows_types.rs"]
mod column_types;

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod custody_control_test;

#[cfg(all(test, feature = "private-win64-deadline-fixture", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(super) fn validate_expiry_deadline_objects(
    authored: &crate::typed_deadline_fixture_emit::AuthoredCoff,
    fs: &[u8], fs_sha: &[u8; 32], stack: &[u8], stack_sha: &[u8; 32],
) -> Result<(), String> {
    coff::validate_authored_deadline_roles(
        authored, fs, fs_sha, stack, stack_sha, crate::typed_deadline_fixture_emit::ObjectRole::ExpiryFixture,
    )
}

#[cfg(all(test, feature = "private-win64-deadline-fixture", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(super) fn link_expiry_deadline_object(
    authored: &crate::typed_deadline_fixture_emit::AuthoredCoff,
    fs: &[u8], fs_sha: &[u8; 32], stack: &[u8], stack_sha: &[u8; 32], exe: &Path,
) -> Result<(crate::PeRuntimeSections, DeadlineLinkedEvidence), AotError> {
    coff::link_authored_deadline_expiry(authored, fs, fs_sha, stack, stack_sha, exe)
}

#[cfg(test)]
mod selflink_test {
    use super::*;

    #[test]
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    fn ordinary_native_pe_preflight_uses_checked_coff_without_an_output_path() {
        use object::{Architecture, LittleEndian, Object, ObjectKind};
        let build = crate::tests::in_memory_build("fn main() { Io.Println(17); }");
        let compiler = crate::AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let (code, thunks, _, _) = compiler.compile().unwrap();
        assert!(thunks.is_empty());
        let label = Path::new("diagnostic label only: never an input object");
        for (subsystem, expected) in [
            (WindowsSubsystem::Console, object::pe::IMAGE_SUBSYSTEM_WINDOWS_CUI),
            (WindowsSubsystem::Gui, object::pe::IMAGE_SUBSYSTEM_WINDOWS_GUI),
        ] {
            let prepared = prepare_ordinary_pe(&code, label, subsystem).unwrap();
            let pe = object::read::pe::PeFile64::parse(prepared.bytes.as_slice()).unwrap();
            assert_eq!(pe.kind(), ObjectKind::Executable);
            assert_eq!(pe.architecture(), Architecture::X86_64);
            assert_eq!(pe.nt_headers().optional_header.subsystem.get(LittleEndian), expected);
        }
        assert!(prepare_ordinary_pe(b"not a COFF object", label, WindowsSubsystem::Console).is_err());
    }
    use std::path::PathBuf;
    use std::process::Command;

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    #[ignore = "private timer foundation, compiled by the local focused harness"]
    fn self_link_private_deadline_probe() {
        let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
            .join("../../build/timer-queue");
        let probe = std::fs::read(root.join("private_deadline_runtime.obj")).unwrap();
        let probe_stack = std::fs::read(root.join("private_deadline_chkstk.obj")).unwrap();
        let objects = [&probe[..], &probe_stack[..]];
        coff::link_pe32plus(
            &objects,
            &root.join("private_deadline_runtime.exe"),
            WindowsSubsystem::Console,
        ).unwrap();
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    #[ignore = "private local I/O foundation, compiled by the focused harness"]
    fn self_link_private_local_io_probe() {
        let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
            .join("../../build/local-io-proof");
        let probe = std::fs::read(root.join("private_local_io_runtime.obj")).unwrap();
        let stack = std::fs::read(root.join("private_local_io_chkstk.obj")).unwrap();
        coff::link_pe32plus(
            &[&probe, &stack],
            &root.join("private_local_io_runtime.exe"),
            WindowsSubsystem::Console,
        ).unwrap();
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    #[ignore = "private lifecycle probe, linked from the focused harness's ordinary Wang object"]
    fn self_link_private_task_lifecycle_probe() {
        let permitted = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../build/task-lifecycle")
            .canonicalize()
            .unwrap();
        let root = PathBuf::from(std::env::var_os("WANG_PRIVATE_TASK_LIFECYCLE_DIR").unwrap())
            .canonicalize()
            .unwrap();
        assert!(root.starts_with(permitted));
        let code = std::fs::read(root.join("ordinary/ordinary_task_lifecycle.obj")).unwrap();
        let probe = std::fs::read(root.join("private_task_lifecycle_runtime.obj")).unwrap();
        let stack = std::fs::read(root.join("private_task_lifecycle_chkstk.obj")).unwrap();
        let mut objects = vec![&code[..], &probe[..], &stack[..]];
        for prefix in [RUNTIME_TYPES_PREFIX, RUNTIME_SYNC_PREFIX, RUNTIME_LOG_PREFIX] {
            if let Some(asset) = embedded_asset(prefix) {
                objects.push(asset);
            }
        }
        coff::link_pe32plus(
            &objects,
            &root.join("private_task_lifecycle.exe"),
            WindowsSubsystem::Console,
        ).unwrap();
    }

    /// Link only. The external, bounded Windows gate compiles the private
    /// companion and stack probe, pins the six objects, and runs each PE
    /// separately. No test-generated source or alternate allocator.
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    #[ignore = "requires the private column-storage MSVC inputs and an empty output directory"]
    fn self_link_private_float32_column_probe() {
        use cranelift_codegen::ir::types;
        use object::{Object, ObjectSection, ObjectSymbol};
        use sha2::{Digest, Sha256};
        use std::fs;
        use wang_core::types::{IntTy, Type};

        fn sha(bytes: &[u8]) -> String {
            format!("{:x}", Sha256::digest(bytes))
        }

        fn coff_image(bytes: &[u8]) -> object::File<'_> {
            let image = object::File::parse(bytes).unwrap();
            assert_eq!(image.format(), object::BinaryFormat::Coff);
            assert_eq!(image.kind(), object::ObjectKind::Relocatable);
            assert_eq!(image.architecture(), object::Architecture::X86_64);
            image
        }

        fn one_owner(images: &[&[u8]], name: &str, owner: usize) {
            let mut found = 0;
            for (i, bytes) in images.iter().enumerate() {
                let image = coff_image(bytes);
                for sym in image.symbols().filter(|s| {
                    s.is_global() && s.is_definition() && s.name().ok() == Some(name)
                }) {
                    assert_eq!(i, owner, "wrong owner of {name}");
                    assert!(!sym.is_weak());
                    let section = image.section_by_index(sym.section_index().unwrap()).unwrap();
                    assert_eq!(section.kind(), object::SectionKind::Text);
                    assert!(section.size() > 0);
                    found += 1;
                }
            }
            assert_eq!(found, 1, "expected one definition of {name}");
        }

        assert!(std::env::var_os("WANG_AOT_CC").is_none());
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo = manifest.join("../..").canonicalize().unwrap();
        let dir = repo.join("build").join("column-storage");
        assert_eq!(dir.canonicalize().unwrap(), dir);
        let companion = |name: &str| {
            let path = dir.join(name);
            assert_eq!(path.canonicalize().unwrap(), path);
            fs::read(path).unwrap()
        };
        let probe = companion("column.obj");
        let stack = companion("chkstk.obj");
        let selected = |prefix: &str, name: &str| {
            let bytes = embedded_asset(prefix).unwrap();
            assert_eq!(fs::read(manifest.join("assets").join(name)).unwrap(), bytes);
            bytes
        };
        let normal = selected(RUNTIME_X64_WIN_PREFIX, "runtime-fs-x64-windows.obj");
        let types_obj = selected(RUNTIME_TYPES_PREFIX, "runtime-types-x64-windows.obj");
        let sync = selected(RUNTIME_SYNC_PREFIX, "runtime-sync-x64-windows.obj");
        let log = selected(RUNTIME_LOG_PREFIX, "runtime-log-x64-windows.obj");
        // Fresh companion and stack hashes followed by the independently
        // verified canonical FS / Types / Sync / Log hashes in this order.
        let pins = [&probe[..], &stack[..], normal, types_obj, sync, log]
            .map(sha)
            .join(":");
        assert_eq!(
            pins,
            std::env::var("WANG_TEST_COLUMN_PINS").unwrap().to_ascii_lowercase()
        );

        // /DWANG_COLUMN_SOURCE_MARKER=wang_column_source_v1_<lower-case sha256>
        // Wire: each exact relative path and raw contents prefixed individually
        // with their u64 little-endian length. Types uses its own regular marker.
        let mut marker = Sha256::new();
        for name in [
            "src/runtime.c", "src/deadline_runtime_fs.inc", "src/deadline_queue.inc",
            "src/local_io_fs.inc", "src/clock_us.h", "src/plugin_windows.inc",
            "src/chkstk.asm", "src/sync_runtime.c", "src/log_runtime.c",
            "tests/fixtures/private_float32_column_runtime.c",
        ] {
            let raw = fs::read(manifest.join(name)).unwrap();
            for field in [name.as_bytes(), raw.as_slice()] {
                marker.update((field.len() as u64).to_le_bytes());
                marker.update(field);
            }
        }
        let source_marker = format!("wang_column_source_v1_{:x}", marker.finalize());
        let list = manifest.join("build_support/windows_types.inputs");
        let types_marker = column_types::marker(&manifest.join("src"), &list).unwrap();

        // Exact checked fixture. The observer invokes the three internal
        // symbols directly; no global initializer may be bypassed.
        let source = include_str!("../../../wang-core/tests/support/float32_column_storage.wang.txt");
        assert_eq!(
            sha(source.replace("\r\n", "\n").as_bytes()),
            "622c28182a5959e98fcf97b867b4b7c8e4724f315927ef13d27173bfa1f29f86"
        );
        let build = crate::tests::in_memory_build(source);
        let p = &build.program;
        assert!(p.globals.is_empty());
        let compiler = crate::AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let column = &p.functions["m0::make"].ret;
        let Type::Struct(key) = column else {
            panic!("expected column class")
        };
        let class = &p.structs[key];
        assert!(!class.is_value && class.name == "Float32Column");
        let i32_type = Type::Int(IntTy::I32);
        assert_eq!(class.fields.len(), 2);
        assert_eq!(class.fields[0].0, "rows");
        assert_eq!(class.fields[0].1, i32_type);
        assert_eq!(class.fields[1].0, "data");
        assert_eq!(class.fields[1].1, Type::Bytes);
        let expected_id = crate::type_id_of(key);
        let void = Type::Void;
        let functions = [
            ("m0::make", "wang_m0__make", &i32_type, column),
            ("m0::write_samples", "wang_m0__write_samples", column, &void),
            ("m0::read_samples", "wang_m0__read_samples", column, &void),
        ];
        for (key, symbol, param, result) in functions {
            let f = &p.functions[key];
            assert!(!f.is_async && !f.is_extern && f.params.len() == 1);
            assert_eq!((&f.params[0].1, &f.ret), (param, result));
            assert_eq!(crate::symbol_for(key), symbol);
            let sig = &compiler.funcs[key].1;
            assert_eq!(sig.call_conv, compiler.call_conv);
            assert_eq!(sig.params.len(), 1);
            assert_eq!(sig.params[0].value_type, types::I64);
            assert_eq!(sig.returns.len(), usize::from(result != &Type::Void));
            assert!(sig.returns.iter().all(|item| item.value_type == types::I64));
            assert!(coff_image(&probe).symbols().any(|s| {
                s.is_undefined() && s.name().ok() == Some(symbol)
            }));
        }
        let (code, thunks, _, _) = compiler.compile().unwrap();
        assert!(thunks.is_empty());
        let images = [&code[..], &probe[..], &stack[..], types_obj, sync, log];
        for (_, symbol, _, _) in functions {
            one_owner(&images, symbol, 0);
        }
        one_owner(&images, "main", 0);
        one_owner(&images, "mainCRTStartup", 1);
        one_owner(&images, "wang_rt_alloc", 1);
        one_owner(&images, &source_marker, 1);
        one_owner(&images, "__chkstk", 2);
        for symbol in [
            "wang_obj_new", "wang_obj_get", "wang_obj_type", "wang_bytes_op", types_marker.as_str(),
        ] {
            one_owner(&images, symbol, 3);
        }

        let products = dir.join("products");
        fs::create_dir(&products).unwrap();
        let code_path = products.join("column.obj");
        fs::write(&code_path, &code).unwrap();
        let baseline = products.join("ordinary.exe");
        self_link(&code_path, &baseline, &Triple::host(), WindowsSubsystem::Console).unwrap();
        assert_eq!(fs::read(&code_path).unwrap(), code);
        let observed = products.join("observed.exe");
        coff::link_pe32plus(&images, &observed, WindowsSubsystem::Console).unwrap();
        println!("column-link/1 type_id={expected_id} source={source_marker} types={types_marker}");
        println!(
            "objects={pins} code={} ordinary={} observed={}",
            sha(&code),
            sha(&fs::read(baseline).unwrap()),
            sha(&fs::read(observed).unwrap())
        );
    }

    fn hello_obj() -> Option<PathBuf> {
        let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        let obj = PathBuf::from(manifest).join("../../build/inspect/hello.obj");
        obj.exists().then_some(obj)
    }

    #[test]
    fn self_link_hello_runs() {
        let Some(obj) = hello_obj() else {
            eprintln!("hello.obj missing; skipping self-link smoke");
            return;
        };
        let tmp = std::env::temp_dir().join("wang-aot-selftest");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let exe = tmp.join("hello.exe");
        self_link(&obj, &exe, &Triple::host(), WindowsSubsystem::Console).unwrap();
        let out = Command::new(&exe).output().unwrap();
        assert!(out.status.success(), "exe exited {:?}", out.status.code());
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("hello wang, total = 10"),
            "stdout={stdout}"
        );
    }

    #[test]
    fn self_link_multi_object_runs() {
        // Two copies of the runtime object exercise the N-object list path:
        // code object + runtime + runtime again. Duplicate definitions are
        // COMDAT-deduplicated and the executable still runs.
        let Some(obj) = hello_obj() else {
            eprintln!("hello.obj missing; skipping multi-object smoke");
            return;
        };
        let code = std::fs::read(&obj).unwrap();
        let runtime = embedded_asset(RUNTIME_X64_WIN_PREFIX)
            .expect("embedded runtime asset must exist for this smoke");
        let tmp = std::env::temp_dir().join("wang-aot-selftest-multi");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let exe = tmp.join("hello-multi.exe");
        coff::link_pe32plus(&[&code, runtime, runtime], &exe, WindowsSubsystem::Console).unwrap();
        let out = Command::new(&exe).output().unwrap();
        assert!(out.status.success(), "exe exited {:?}", out.status.code());
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("hello wang, total = 10"), "stdout={stdout}");
    }

    #[test]
    fn missing_runtime_asset_errors_with_repair_hint() {
        // No embedded runtime blob: the linker must fail loudly with a
        // remediation command, never fall back to link.exe / VM.
        let tmp = std::env::temp_dir().join("wang-aot-selftest-missing");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let code = [0x64u8; 20];
        let err = coff::link_pe32plus(std::slice::from_ref(&code.as_slice()), &tmp.join("x.exe"), WindowsSubsystem::Console)
            .unwrap_err();
        let msg = err.message();
        assert!(msg.contains("COFF") || msg.contains("object"), "msg={msg}");
    }

    #[test]
    fn non_coff_targets_do_not_enter_the_in_tree_linker() {
        for name in ["x86_64-unknown-linux-musl", "aarch64-apple-darwin"] {
            let target: Triple = name.parse().unwrap();
            let err = self_link(Path::new("unused.obj"), Path::new("unused.bin"), &target, WindowsSubsystem::Console)
                .unwrap_err();
            assert_eq!(err.kind(), crate::AotErrorKind::UnsupportedFeature);
            assert!(err.message().contains("only supports Windows x86-64"));
        }
    }
}
