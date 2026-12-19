//! Qualification for a dedicated Win64 production deadline object pair.
//!
//! This is not the ordinary asset catalog. Only a reviewed in-source pin can
//! authorize this exact pair. No fixture object, caller path or runtime
//! override can supply that authority.

use object::{Architecture, BinaryFormat, Object, ObjectKind, ObjectSection, ObjectSymbol};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

const TRIPLE: &str = "x86_64-pc-windows-msvc";
const ROLE_ABI: &str = "wang-win64-authored-deadline/1";
const INPUT_DIR: &str = "qualified/win64-deadline-production";
const RUNTIME: &str = "runtime-deadline-fs-x64-windows.obj";
const STACK: &str = "runtime-deadline-chkstk-x64-windows.obj";
const GENERATED: &str = "wang_win64_deadline_production_assets.rs";
const SOURCES: &[&str] = &[
    "src/chkstk.asm",
    "src/clock_us.h",
    "src/deadline_queue.inc",
    "src/deadline_runtime_fs.inc",
    "src/local_io_fs.inc",
    "src/ordinary_worker_retire_fs.inc",
    "src/plugin_windows.inc",
    "src/resume_worker_retire_fs.inc",
    "src/runtime.c",
    "src/typed_deadline_authored_entry_fs.inc",
    "src/typed_deadline_custody_probe.inc",
    "src/typed_deadline_win64_runtime.c",
];
const RUNTIME_DEFINITIONS: &[&str] = &[
    "wang_typed_deadline_win64_mainCRTStartup",
    "wang_typed_deadline_win64_enter",
    "wang_typed_deadline_win64_submit",
    "wang_typed_deadline_win64_observe",
    "wang_typed_deadline_win64_fail",
];
const AUTHORED_IMPORTS: &[&str] = &[
    "main",
    "wang_typed_deadline_win64_pc0",
    "wang_typed_deadline_win64_pc1",
];
const STACK_DEFINITIONS: &[&str] = &["__chkstk", "_chkstk"];
const RUNTIME_CAP: usize = 8 * 1024 * 1024;
const STACK_CAP: usize = 64 * 1024;
const SOURCE_CAP: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy)]
struct FilePin {
    len: usize,
    sha: [u8; 32],
}

struct Qualification {
    producer_commit: &'static str,
    producer_policy: &'static str,
    producer_tree: &'static str,
    producer_receipt: [u8; 32],
    canonical_source: [u8; 32],
    runtime: FilePin,
    stack: FilePin,
}

// The W141 measured pair is prior evidence, not an installed pin for the
// current native C/ASM closure. W144 expiry material is never a candidate.
// Set this only together with the separately measured current production
// pair, its canonical closure, and its original independent producer receipt.
const QUALIFIED: Option<Qualification> = Some(Qualification {
    producer_commit: "f9138c5fccbd58d13981d465c2674a2346fb8f56",
    producer_tree: "90e79b49b516ae035496f3eee7b37b57964efd04",
    producer_policy: "stock-deadline-2000-observe-2000-close/1",
    producer_receipt: [0x67, 0xfe, 0x8c, 0x3f, 0xcc, 0xdb, 0xd7, 0x61, 0x44, 0x9d, 0x1a, 0x22, 0x51, 0xde, 0x8c, 0x77, 0x64, 0xa8, 0xda, 0x3d, 0xcc, 0x25, 0xf1, 0xf0, 0x49, 0x5b, 0xdc, 0x96, 0x68, 0xa4, 0xd2, 0x16],
    canonical_source: [0x96, 0xec, 0x0f, 0x6e, 0x9f, 0x55, 0x58, 0xad, 0xf4, 0x05, 0x90, 0x41, 0xb1, 0xb6, 0xb5, 0x49, 0xa1, 0x53, 0xcc, 0x89, 0xb4, 0x10, 0x96, 0xf4, 0xb0, 0x23, 0x6b, 0xa4, 0xbd, 0x26, 0x3c, 0x78],
    runtime: FilePin { len: 225_923, sha: [0xcd, 0xf5, 0xcb, 0x1b, 0xf5, 0xbb, 0x10, 0x17, 0xe4, 0xfe, 0x58, 0x00, 0x25, 0xee, 0x56, 0x80, 0x45, 0x7b, 0x98, 0xb3, 0xbb, 0xe0, 0x11, 0x32, 0x16, 0x4b, 0x9d, 0xa3, 0x69, 0xf7, 0x7d, 0x42] },
    stack: FilePin { len: 568, sha: [0xe5, 0x1f, 0xd3, 0xd8, 0x82, 0x2e, 0x92, 0xb1, 0x13, 0x65, 0xc7, 0xdc, 0x80, 0xf7, 0x19, 0x9d, 0x8a, 0x96, 0x96, 0x49, 0xcf, 0x20, 0xe8, 0x1f, 0x57, 0x85, 0xa4, 0xea, 0x25, 0x96, 0x97, 0x6b] },
});

pub(super) fn checked_build_snapshot(
    package: &Path,
    out: &Path,
    host: &str,
    target: &str,
) -> Result<(), String> {
    if host == TRIPLE && target == TRIPLE && QUALIFIED.is_some() {
        for rel in SOURCES {
            println!("cargo:rerun-if-changed={}", package.join(rel).display());
        }
        let input = package.join(INPUT_DIR);
        for leaf in [RUNTIME, STACK] {
            println!("cargo:rerun-if-changed={}", input.join(leaf).display());
        }
    }
    write_snapshot(package, out, host, target, QUALIFIED.as_ref())
}

fn write_snapshot(
    package: &Path,
    out: &Path,
    host: &str,
    target: &str,
    pin: Option<&Qualification>,
) -> Result<(), String> {
    let module = out.join(GENERATED);
    // Never infer a grant from assets in the checkout, even an exact pair.
    // Before qualification (or on another host/target) all-features remains
    // buildable and the generated capability is explicitly unavailable.
    let Some(pin) = pin.filter(|_| host == TRIPLE && target == TRIPLE) else {
        return write_module(&module, "pub(super) const DEADLINE_PRODUCTION_QUALIFIED: bool = false;\nconst VERIFIED_DEADLINE_PRODUCTION_PAIR: Option<GeneratedDeadlineProductionBundle> = None;\n");
    };
    let (runtime, stack) = verify_install(package, pin)?;
    let rt_leaf = snapshot_name("runtime", pin.runtime.sha);
    let st_leaf = snapshot_name("stack", pin.stack.sha);
    freeze(&out.join(&rt_leaf), &runtime, pin.runtime)?;
    freeze(&out.join(&st_leaf), &stack, pin.stack)?;

    // Only fixed role names and compile-time trusted data enter this module.
    // OUT_DIR snapshots are content addressed, and never mix with the
    // normal assets directory. The later link stage must recheck digests
    // and actual relocations of the exact bytes embedded by rustc.
    let text = format!(
        concat!(
            "pub(super) const DEADLINE_PRODUCTION_QUALIFIED: bool = true;\n",
            "pub(super) const ROLE_ABI: &str = {:?};\n",
            "pub(super) const PRODUCER_COMMIT: &str = {:?};\n",
            "pub(super) const PRODUCER_TREE: &str = {:?};\n",
            "pub(super) const PRODUCER_POLICY: &str = {:?};\n",
            "pub(super) const PRODUCER_RECEIPT: [u8; 32] = {:?};\n",
            "pub(super) const SOURCE_CLOSURE: [u8; 32] = {:?};\n",
            "pub(super) const RUNTIME_SHA: [u8; 32] = {:?};\n",
            "pub(super) const STACK_SHA: [u8; 32] = {:?};\n",
            "pub(super) static RUNTIME: &[u8; {}] = include_bytes!({:?});\n",
            "pub(super) static STACK: &[u8; {}] = include_bytes!({:?});\n",
            "const VERIFIED_DEADLINE_PRODUCTION_PAIR: Option<GeneratedDeadlineProductionBundle> = Some(GeneratedDeadlineProductionBundle {{\n",
            "    abi: ROLE_ABI, producer_commit: PRODUCER_COMMIT, producer_tree: PRODUCER_TREE,\n",
            "    producer_policy: PRODUCER_POLICY,\n",
            "    producer_receipt: PRODUCER_RECEIPT, source_closure: SOURCE_CLOSURE,\n",
            "    runtime: RUNTIME, runtime_sha: RUNTIME_SHA, stack: STACK, stack_sha: STACK_SHA,\n",
            "}});\n",
        ),
        ROLE_ABI, pin.producer_commit, pin.producer_tree, pin.producer_policy, pin.producer_receipt,
        pin.canonical_source, pin.runtime.sha, pin.stack.sha, pin.runtime.len,
        rt_leaf, pin.stack.len, st_leaf,
    );
    write_module(&module, &text)
}

fn valid_oid(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && s.bytes().any(|b| b != b'0')
}

fn verify_install(package: &Path, pin: &Qualification) -> Result<(Vec<u8>, Vec<u8>), String> {
    if !valid_oid(pin.producer_commit) || !valid_oid(pin.producer_tree)
        || !matches!(pin.producer_policy, "private-deadline-max-plus-5000-6000/1" | "stock-deadline-2000-observe-2000-close/1")
        || pin.producer_receipt == [0; 32] || pin.canonical_source == [0; 32]
        || pin.runtime.len == 0 || pin.runtime.len > RUNTIME_CAP
        || pin.stack.len == 0 || pin.stack.len > STACK_CAP
        || pin.runtime.sha == pin.stack.sha
    {
        return Err("invalid committed Win64 deadline production qualification".into());
    }
    if source_closure(package)? != pin.canonical_source {
        return Err("Win64 deadline canonical production source closure changed".into());
    }
    let common = package.join("qualified");
    require_kind(&common, true)?;
    let input = package.join(INPUT_DIR);
    require_kind(&input, true)?;
    for item in fs::read_dir(&input).map_err(|e| err(&input, e))? {
        let item = item.map_err(|e| err(&input, e))?;
        let name = item.file_name();
        if name.as_os_str() != std::ffi::OsStr::new(RUNTIME) && name.as_os_str() != std::ffi::OsStr::new(STACK) {
            return Err(format!("foreign Win64 deadline production asset: {}", name.to_string_lossy()));
        }
    }
    let runtime = capture(&input.join(RUNTIME), pin.runtime)?;
    let stack = capture(&input.join(STACK), pin.stack)?;
    verify_coff(&runtime, false).map_err(|e| format!("{RUNTIME}: {e}"))?;
    verify_coff(&stack, true).map_err(|e| format!("{STACK}: {e}"))?;
    Ok((runtime, stack))
}

fn verify_coff(bytes: &[u8], stack: bool) -> Result<(), String> {
    let obj = object::File::parse(bytes).map_err(|e| e.to_string())?;
    if obj.format() != BinaryFormat::Coff || obj.kind() != ObjectKind::Relocatable
        || obj.architecture() != Architecture::X86_64
    {
        return Err("expected an AMD64 relocatable COFF object".into());
    }
    let (definitions, imports): (&[&str], &[&str]) = if stack {
        (STACK_DEFINITIONS, &[][..])
    } else {
        (RUNTIME_DEFINITIONS, AUTHORED_IMPORTS)
    };
    let mut found_def = vec![false; definitions.len()];
    let mut found_import = vec![false; imports.len()];
    for symbol in obj.symbols() {
        let name = symbol.name_bytes().map_err(|e| e.to_string())?;
        if name.starts_with(b"wang_private_deadline_fixture_")
            || name.starts_with(b"wang_typed_deadline_expiry_fixture_")
        {
            return Err("fixture namespace in production asset".into());
        }
        let definition = definitions.iter().position(|s| name == s.as_bytes());
        let import = imports.iter().position(|s| name == s.as_bytes());
        if let Some(slot) = definition {
            let text = symbol.section_index().and_then(|i| obj.section_by_index(i).ok())
                .is_some_and(|s| s.kind() == object::SectionKind::Text
                    && symbol.address().checked_sub(s.address()).is_some_and(|o| o < s.size()));
            if found_def[slot] || !symbol.is_global() || !symbol.is_definition() || symbol.is_weak() || !text {
                return Err(format!("not a unique strong code definition: {}", definitions[slot]));
            }
            found_def[slot] = true;
        } else if let Some(slot) = import {
            if found_import[slot] || !symbol.is_global() || !symbol.is_undefined() || symbol.is_weak() {
                return Err(format!("authored function must remain a strong import: {}", imports[slot]));
            }
            found_import[slot] = true;
        } else if (stack && symbol.is_global())
            || (name.starts_with(b"wang_typed_deadline_win64_"))
            || (!stack && symbol.is_definition() && STACK_DEFINITIONS.iter().any(|s| name == s.as_bytes()))
        {
            return Err(format!("unexpected symbol owner in deadline roles: {}", String::from_utf8_lossy(name)));
        }
    }
    for (name, has) in definitions.iter().zip(found_def).chain(imports.iter().zip(found_import)) {
        if !has { return Err(format!("missing required deadline role symbol: {name}")); }
    }
    Ok(())
}

// Git checkouts may use CRLF; the producer receipt records its physical raw
// closure separately. This canonical source fingerprint contains normalized
// exact file bytes, ordered relative names and unambiguous byte lengths.
fn source_closure(package: &Path) -> Result<[u8; 32], String> {
    let mut hash = Sha256::new();
    hash.update(b"wang-win64-authored-deadline/1/source-closure\0");
    for rel in SOURCES {
        let raw = bounded(&package.join(rel), SOURCE_CAP)?;
        let mut bytes = Vec::with_capacity(raw.len());
        for (i, &byte) in raw.iter().enumerate() {
            if byte != b'\r' || raw.get(i + 1) != Some(&b'\n') { bytes.push(byte); }
        }
        for part in [rel.as_bytes(), &bytes] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part);
        }
    }
    Ok(hash.finalize().into())
}

fn require_kind(path: &Path, dir: bool) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path).map_err(|e| err(path, e))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(format!("reparse point is not a qualification input: {}", path.display()));
        }
    }
    if (dir && !metadata.is_dir()) || (!dir && !metadata.is_file()) {
        return Err(format!("unexpected qualification path kind: {}", path.display()));
    }
    Ok(())
}

fn bounded(path: &Path, cap: usize) -> Result<Vec<u8>, String> {
    require_kind(path, false)?;
    let file = fs::File::open(path).map_err(|e| err(path, e))?;
    let len = file.metadata().map_err(|e| err(path, e))?.len();
    if len == 0 || len > cap as u64 { return Err(format!("size outside bound: {}", path.display())); }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take((cap + 1) as u64).read_to_end(&mut bytes).map_err(|e| err(path, e))?;
    if bytes.len() as u64 != len { return Err(format!("input size changed: {}", path.display())); }
    Ok(bytes)
}

fn capture(path: &Path, pin: FilePin) -> Result<Vec<u8>, String> {
    let bytes = bounded(path, pin.len)?;
    if bytes.len() != pin.len || digest(&bytes) != pin.sha {
        return Err(format!("size or SHA-256 mismatch: {}", path.display()));
    }
    Ok(bytes)
}

fn digest(bytes: &[u8]) -> [u8; 32] { Sha256::digest(bytes).into() }

fn snapshot_name(role: &str, pin: [u8; 32]) -> String {
    let suffix: String = pin.iter().map(|b| format!("{b:02x}")).collect();
    format!("win64-deadline-production-{role}-{suffix}.obj")
}

fn freeze(path: &Path, bytes: &[u8], pin: FilePin) -> Result<(), String> {
    use std::io::Write;
    match fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => file.write_all(bytes).map_err(|e| err(path, e))?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            // Immutable, content-addressed output. Never replace another
            // owner's file even if the generated name is the same.
            capture(path, pin)?;
        }
        Err(e) => return Err(err(path, e)),
    }
    Ok(())
}

fn write_module(path: &Path, text: &str) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(_) => require_kind(path, false)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(err(path, e)),
    }
    fs::write(path, text.as_bytes()).map_err(|e| err(path, e))
}

fn err(path: &Path, e: io::Error) -> String { format!("{}: {e}", path.display()) }

#[cfg(test)]
mod qualification {
    use super::*;
    use std::path::PathBuf;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let label = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "wang-deadline-assets-{}-{label}-{seq}", std::process::id()
            ));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) { fs::remove_dir_all(&self.0).unwrap(); }
    }

    // Byte fixture, not assembled/executed. A conventional relocatable COFF
    // with one .text contribution, strong definitions and undefined imports.
    fn tiny_coff(defs: &[&str], imports: &[&str]) -> Vec<u8> {
        let mut data = vec![0; 76];
        data[..2].copy_from_slice(&0x8664_u16.to_le_bytes());
        data[2..4].copy_from_slice(&1_u16.to_le_bytes());
        data[8..12].copy_from_slice(&76_u32.to_le_bytes());
        data[12..16].copy_from_slice(&((defs.len() + imports.len()) as u32).to_le_bytes());
        data[20..25].copy_from_slice(b".text");
        data[36..40].copy_from_slice(&16_u32.to_le_bytes());
        data[40..44].copy_from_slice(&60_u32.to_le_bytes());
        data[56..60].copy_from_slice(&0x6050_0020_u32.to_le_bytes());
        let mut strings = vec![0; 4];
        for (i, &name) in defs.iter().chain(imports).enumerate() {
            let mut symbol = [0_u8; 18];
            if name.len() <= 8 {
                symbol[..name.len()].copy_from_slice(name.as_bytes());
            } else {
                symbol[4..8].copy_from_slice(&(strings.len() as u32).to_le_bytes());
                strings.extend_from_slice(name.as_bytes());
                strings.push(0);
            }
            let definition = i < defs.len();
            symbol[8..12].copy_from_slice(&(if definition { i as u32 } else { 0 }).to_le_bytes());
            symbol[12..14].copy_from_slice(&(if definition { 1_u16 } else { 0 }).to_le_bytes());
            symbol[14..16].copy_from_slice(&0x20_u16.to_le_bytes());
            symbol[16] = 2; // EXTERNAL
            data.extend_from_slice(&symbol);
        }
        let len = strings.len() as u32;
        strings[..4].copy_from_slice(&len.to_le_bytes());
        data.extend_from_slice(&strings);
        data
    }

    fn synthetic_pin(bytes: &[u8]) -> FilePin { FilePin { len: bytes.len(), sha: digest(bytes) } }

    fn install_fixture(package: &Path) -> Qualification {
        fs::create_dir(package.join("src")).unwrap();
        let input = package.join(INPUT_DIR);
        fs::create_dir_all(&input).unwrap();
        for rel in SOURCES { fs::write(package.join(rel), format!("{rel}\n")).unwrap(); }
        let runtime = tiny_coff(RUNTIME_DEFINITIONS, AUTHORED_IMPORTS);
        let stack = tiny_coff(STACK_DEFINITIONS, &[]);
        fs::write(input.join(RUNTIME), &runtime).unwrap();
        fs::write(input.join(STACK), &stack).unwrap();
        Qualification {
            producer_commit: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            producer_tree: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            producer_policy: "private-deadline-max-plus-5000-6000/1",
            producer_receipt: [0x55; 32],
            canonical_source: source_closure(package).unwrap(),
            runtime: synthetic_pin(&runtime),
            stack: synthetic_pin(&stack),
        }
    }

    #[test]
    fn unqualified_or_nonmatching_target_has_no_bundle_even_if_files_exist() {
        let tmp = Scratch::new();
        let package = &tmp.0;
        let out = package.join("out");
        fs::create_dir(&out).unwrap();
        let synthetic = install_fixture(package);
        for (host, target, pin) in [(TRIPLE, TRIPLE, None),
            (TRIPLE, "aarch64-pc-windows-msvc", Some(&synthetic)),
            ("x86_64-unknown-linux-gnu", TRIPLE, Some(&synthetic))] {
            write_snapshot(package, &out, host, target, pin).unwrap();
            assert_eq!(fs::read_to_string(out.join(GENERATED)).unwrap(),
                "pub(super) const DEADLINE_PRODUCTION_QUALIFIED: bool = false;\nconst VERIFIED_DEADLINE_PRODUCTION_PAIR: Option<GeneratedDeadlineProductionBundle> = None;\n");
            assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
        }
        checked_build_snapshot(package, &out, "x86_64-unknown-linux-gnu", TRIPLE).unwrap();
    }

    #[test]
    fn exact_roles_preserve_bytes_and_corruption_never_replaces_an_outdir_file() {
        let tmp = Scratch::new();
        let package = &tmp.0;
        let pin = install_fixture(package);
        let out = package.join("out");
        fs::create_dir(&out).unwrap();
        let input = package.join(INPUT_DIR);
        write_snapshot(package, &out, TRIPLE, TRIPLE, Some(&pin)).unwrap();
        let r = out.join(snapshot_name("runtime", pin.runtime.sha));
        let s = out.join(snapshot_name("stack", pin.stack.sha));
        assert_eq!(fs::read(&r).unwrap(), fs::read(input.join(RUNTIME)).unwrap());
        assert_eq!(fs::read(&s).unwrap(), fs::read(input.join(STACK)).unwrap());
        let manifest = fs::read_to_string(out.join(GENERATED)).unwrap();
        assert!(manifest.contains(ROLE_ABI) && manifest.contains("PRODUCER_RECEIPT"));
        write_snapshot(package, &out, TRIPLE, TRIPLE, Some(&pin)).unwrap();
        fs::write(&s, b"foreign prior file").unwrap();
        assert!(write_snapshot(package, &out, TRIPLE, TRIPLE, Some(&pin)).is_err());
        assert_eq!(fs::read(&s).unwrap(), b"foreign prior file");
    }

    #[test]
    fn missing_corrupt_or_extra_input_and_changed_source_fail_closed() {
        let tmp = Scratch::new();
        let package = &tmp.0;
        let pin = install_fixture(package);
        let out = package.join("out");
        fs::create_dir(&out).unwrap();
        let input = package.join(INPUT_DIR);
        let stack = input.join(STACK);
        let original = fs::read(&stack).unwrap();
        fs::remove_file(&stack).unwrap();
        assert!(write_snapshot(package, &out, TRIPLE, TRIPLE, Some(&pin)).unwrap_err().contains(STACK));
        let mut corrupt = original.clone();
        corrupt[62] ^= 1;
        fs::write(&stack, corrupt).unwrap();
        assert!(verify_install(package, &pin).unwrap_err().contains("SHA-256 mismatch"));
        fs::write(&stack, original).unwrap();
        let extra = input.join("runtime-expiry-fs-x64-windows.obj");
        fs::write(&extra, b"foreign").unwrap();
        assert!(verify_install(package, &pin).unwrap_err().contains("foreign"));
        fs::remove_file(extra).unwrap();
        let source = package.join(SOURCES[0]);
        fs::write(&source, format!("{}\r\n", SOURCES[0])).unwrap();
        assert!(verify_install(package, &pin).is_ok());
        fs::write(&source, b"real changed source\n").unwrap();
        assert!(verify_install(package, &pin).unwrap_err().contains("source closure changed"));
        assert_eq!(fs::read_dir(out).unwrap().count(), 0);
    }

    #[test]
    fn even_matching_fixture_digest_cannot_grant_production_role() {
        let tmp = Scratch::new();
        let package = &tmp.0;
        let mut pin = install_fixture(package);
        let input = package.join(INPUT_DIR);
        let runtime = input.join(RUNTIME);
        let defs: Vec<_> = RUNTIME_DEFINITIONS.iter().copied()
            .chain(["wang_typed_deadline_expiry_fixture_enter"]).collect();
        let foreign = tiny_coff(&defs, AUTHORED_IMPORTS);
        pin.runtime = synthetic_pin(&foreign);
        fs::write(&runtime, foreign).unwrap();
        assert!(verify_install(package, &pin).unwrap_err().contains("fixture namespace"));

        let valid = tiny_coff(RUNTIME_DEFINITIONS, AUTHORED_IMPORTS);
        pin.runtime = synthetic_pin(&valid);
        fs::write(&runtime, valid).unwrap();
        let mixed = tiny_coff(&["__chkstk", "_chkstk", "other"], &[]);
        pin.stack = synthetic_pin(&mixed);
        fs::write(input.join(STACK), mixed).unwrap();
        assert!(verify_install(package, &pin).unwrap_err().contains("unexpected symbol owner"));
    }
}
