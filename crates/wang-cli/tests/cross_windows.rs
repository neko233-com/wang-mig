//! Host-independent Win64 cross-build contract.
//!
//! Runs the real `wang` binary on macOS/Linux (and Windows) to produce a
//! Windows x86-64 PE, a relocatable COFF object, hybrid metadata and a
//! wanglib/1 WBC archive without any Windows host SDK. The assertions inspect
//! PE/COFF structure, symbols, relocations, imports, NOBITS-style `.data`
//! tails, SHA-256 reproducibility and the two Windows-only code paths that
//! used to be gated to a Windows test host (CreateSymbolicLinkA and Win64
//! SIMD lowering).

use object::pe::{Subsystem, IMAGE_SUBSYSTEM_WINDOWS_CUI, IMAGE_SUBSYSTEM_WINDOWS_GUI};
use object::read::pe::PeFile64;
use object::{
    Architecture, BinaryFormat, LittleEndian, Object, ObjectKind, ObjectSection, ObjectSymbol,
    SectionKind, SymbolScope,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "wang-cross-windows-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn wang(root: &Path, args: &[&str]) {
    let output = Command::new(env!("CARGO_BIN_EXE_wang"))
        .args(args)
        .current_dir(root)
        .env_remove("WANG_AOT_CC")
        .env_remove("TARGET_CC")
        .env_remove("CC_x86_64_pc_windows_msvc")
        .env_remove("CC_x86_64_pc_windows_gnu")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "wang {args:?} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn read_sha(root: &Path, rel: &str) -> (Vec<u8>, String) {
    let bytes = fs::read(root.join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"));
    let mut out = String::with_capacity(64);
    for byte in sha2::Sha256::digest(&bytes) {
        out.push_str(&format!("{byte:02x}"));
    }
    (bytes, out)
}

use sha2::Digest;

fn assert_pe_imports_only_kernel32_and(pe: &PeFile64<'_>, required: &[&[u8]]) {
    let mut libraries = Vec::new();
    let mut names = Vec::new();
    for item in pe.imports().expect("import table") {
        let item = item.expect("import item");
        let library = item.library().to_ascii_lowercase();
        assert_eq!(
            library,
            b"kernel32.dll",
            "cross Win64 executable must only import kernel32.dll, got {}",
            String::from_utf8_lossy(&library)
        );
        libraries.push(library);
        if let Some(name) = item.name().into_name() {
            names.push(name.to_vec());
        }
    }
    assert!(!libraries.is_empty(), "PE must have a non-empty import table");
    for required in required {
        assert!(
            names.iter().any(|name| name.as_slice() == *required),
            "missing import {} in {:?}",
            String::from_utf8_lossy(required),
            names
                .iter()
                .map(|name| String::from_utf8_lossy(name).into_owned())
                .collect::<Vec<_>>()
        );
    }
}

fn assert_pe_sections_valid(bytes: &[u8], pe: &PeFile64<'_>, expected_subsystem: Subsystem) {
    assert!(pe.is_64());
    assert_eq!(pe.architecture(), Architecture::X86_64);
    assert_eq!(pe.kind(), ObjectKind::Executable);
    assert_eq!(
        pe.nt_headers().optional_header.subsystem.get(LittleEndian),
        expected_subsystem
    );
    let text = pe.section_by_name(".text").expect(".text section");
    let entry = pe.entry();
    assert!(
        entry >= text.address() && entry < text.address() + text.size(),
        "entry point {entry:#x} must be inside .text"
    );
    let mut found_reloc = false;
    let mut found_idata = false;
    let mut found_zero_tail = false;
    let mut raw_end = 0u64;
    for section in pe.section_table().iter() {
        let name = String::from_utf8_lossy(section.raw_name()).to_string();
        let virtual_size = u64::from(section.virtual_size.get(LittleEndian));
        let raw_size = u64::from(section.size_of_raw_data.get(LittleEndian));
        let raw_offset = u64::from(section.pointer_to_raw_data.get(LittleEndian));
        if raw_size != 0 {
            assert!(raw_offset + raw_size <= bytes.len() as u64, "section {name} exceeds file");
            raw_end = raw_end.max(raw_offset + raw_size);
        }
        if name == ".reloc" && raw_size != 0 {
            found_reloc = true;
        }
        if name == ".idata" && raw_size != 0 {
            found_idata = true;
        }
        // PE virtual-size > raw-size is the Windows equivalent of a NOBITS tail.
        if virtual_size > raw_size && raw_size != 0 {
            found_zero_tail = true;
        }
    }
    assert!(found_reloc, "PE must carry a non-empty .reloc section");
    assert!(found_idata, "PE must carry a non-empty .idata import section");
    assert!(
        found_zero_tail,
        "PE .data must expose virtual_size > raw_size (zero-filled tail)"
    );
    assert_eq!(
        raw_end,
        bytes.len() as u64,
        "cross PE must not contain a trailing overlay"
    );
}

#[test]
fn cross_windows_pe_coff_wanglib_and_media_are_structural_and_reproducible() {
    let root = repo_root();
    let scratch = scratch("main");
    let out_msvc = scratch.join("msvc");
    let out_triple = scratch.join("triple");
    let out_gnu = scratch.join("gnu");
    let out_app = scratch.join("app");
    let out_lib = scratch.join("lib");
    for out in [&out_msvc, &out_triple, &out_gnu, &out_app, &out_lib] {
        fs::create_dir_all(out).unwrap();
    }

    // 1. `wang build` routes named native targets to the native backend.
    wang(
        &root,
        &[
            "build",
            "examples/Hello.wang",
            "--target",
            "windows",
            "--no-plugins",
            "-o",
            out_msvc.to_str().unwrap(),
        ],
    );
    wang(
        &root,
        &[
            "build-bin",
            "examples/Hello.wang",
            "--target",
            "x86_64-pc-windows-msvc",
            "--no-plugins",
            "-o",
            out_triple.to_str().unwrap(),
        ],
    );
    wang(
        &root,
        &[
            "build",
            "examples/Hello.wang",
            "--target",
            "windows-gnu",
            "--no-plugins",
            "-o",
            out_gnu.to_str().unwrap(),
        ],
    );

    let (pe_bytes, pe_sha) = read_sha(&out_msvc, "Hello.exe");
    let (_, pe_sha_triple) = read_sha(&out_triple, "Hello.exe");
    let (_, pe_sha_gnu) = read_sha(&out_gnu, "Hello.exe");
    assert_eq!(pe_sha, pe_sha_triple, "short name and triple must be byte-identical");
    assert_eq!(pe_sha, pe_sha_gnu, "windows-gnu and windows-msvc must share the PE payload");
    for file in ["Hello.obj", "Hello.whm", "Hello.exe"] {
        let (a, _) = read_sha(&out_msvc, file);
        let (b, _) = read_sha(&out_gnu, file);
        assert_eq!(a, b, "{file} must be identical between MSVC and GNU target spellings");
    }

    let pe = PeFile64::parse(pe_bytes.as_slice()).unwrap();
    assert_pe_sections_valid(&pe_bytes, &pe, IMAGE_SUBSYSTEM_WINDOWS_CUI);
    assert_pe_imports_only_kernel32_and(&pe, &[b"ExitProcess", b"WriteFile"]);

    // 2. Relocatable COFF object: x86-64, global `main`, local hybrid meta with
    //    real relocations, and explicit `.text`/`.rdata`/`.data` sections.
    let (obj_bytes, _) = read_sha(&out_msvc, "Hello.obj");
    let obj = object::File::parse(obj_bytes.as_slice()).unwrap();
    assert_eq!(obj.format(), BinaryFormat::Coff);
    assert_eq!(obj.architecture(), Architecture::X86_64);
    assert_eq!(obj.kind(), ObjectKind::Relocatable);
    assert!(obj.symbols().any(|symbol| symbol.name().ok() == Some("main")
        && symbol.is_definition()
        && symbol.is_global()));
    assert!(obj.symbols().any(|symbol| symbol.name().ok() == Some("wang_hybrid_meta")
        && symbol.is_definition()
        && symbol.scope() == SymbolScope::Compilation));
    let text = obj.section_by_name(".text").expect(".text COFF section");
    assert_eq!(text.kind(), SectionKind::Text);
    assert!(text.size() > 0);
    assert!(
        text.relocations().count() > 0,
        "COFF .text must retain relocations for the PE linker"
    );
    assert!(obj.section_by_name(".rdata").is_some());
    assert!(obj.section_by_name(".data").is_some());

    // 3. Hybrid metadata is embedded both as a sidecar and as a COFF data symbol.
    let (whm, _) = read_sha(&out_msvc, "Hello.whm");
    assert_eq!(&whm[..4], b"WHM1");
    let meta_symbol = obj
        .symbols()
        .find(|symbol| symbol.name().ok() == Some("wang_hybrid_meta"))
        .unwrap();
    let meta_section = obj.section_by_index(meta_symbol.section_index().unwrap()).unwrap();
    let meta_data = meta_section.data().unwrap();
    let meta_start = meta_symbol.address() as usize;
    assert_eq!(&meta_data[meta_start..meta_start + whm.len()], whm.as_slice());

    // 4. app mode selects the GUI PE subsystem in the same cross link.
    wang(
        &root,
        &[
            "build",
            "examples/Hello.wang",
            "--target",
            "windows",
            "--mode",
            "app",
            "--no-plugins",
            "-o",
            out_app.to_str().unwrap(),
        ],
    );
    let (app_bytes, _) = read_sha(&out_app, "Hello.exe");
    let app_pe = PeFile64::parse(app_bytes.as_slice()).unwrap();
    assert_pe_sections_valid(&app_bytes, &app_pe, IMAGE_SUBSYSTEM_WINDOWS_GUI);
    assert_pe_imports_only_kernel32_and(&app_pe, &[b"ExitProcess"]);

    // 5. wanglib/1 WBC is target-neutral little-endian and records the requested
    //    native target in the sidecar without changing archive bytes.
    wang(
        &root,
        &[
            "build",
            "examples/Hello.wang",
            "--mode",
            "lib",
            "--target",
            "windows",
            "-o",
            out_lib.to_str().unwrap(),
        ],
    );
    let (lib_bytes, _) = read_sha(&out_lib, "Hello.wanglib");
    assert_eq!(&lib_bytes[..8], b"WANGWBC1");
    let image = wang_core::hybrid::Lib2Image::decode(&lib_bytes).expect("wanglib/1 WBC decodes");
    assert_eq!(image.target.tag(), "server");
    assert!(
        image.image.types.iter().any(|ty| ty.name == "Hello.wang"),
        "WANGMETA module names must be project-relative"
    );
    let lib_sha = {
        let mut out = String::new();
        for byte in sha2::Sha256::digest(&lib_bytes) {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    };
    // Golden byte-level hash shared by macOS and Linux hosts. Any leaked host
    // checkout root or accidental timestamp/path ordering change breaks it.
    assert_eq!(
        lib_sha, "2fbb6fe697a18f8c9d151df06f24af2f81194b202f7c984c6f58ddf6b89b1b91",
        "wanglib/1 WBC must be byte-identical across host platforms"
    );
    for forbidden in [b"/Users/".as_slice(), b"/home/".as_slice(), b"C:\\\\".as_slice()] {
        assert!(
            !lib_bytes.windows(forbidden.len()).any(|window| window == forbidden),
            "wanglib/1 WBC leaked a host absolute path"
        );
    }
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(out_lib.join("Hello.pack.json")).unwrap()).unwrap();
    assert_eq!(manifest["archive"], "wanglib/1");
    assert_eq!(manifest["runtime"], "wbc/1");
    assert_eq!(manifest["target"], "wanglib-server");
    assert_eq!(manifest["native_target"], "x86_64-pc-windows-msvc");
    assert_eq!(
        manifest["target_layout"],
        "wanglib/1-little-endian-target-neutral"
    );
    assert_eq!(
        manifest["image"]["sha256"].as_str().unwrap(),
        {
            let mut out = String::new();
            for byte in sha2::Sha256::digest(&lib_bytes) {
                out.push_str(&format!("{byte:02x}"));
            }
            out
        }
    );

    // 6. Windows symlink path: the cross-built PE imports the Win32
    //    CreateSymbolicLinkA entry instead of a host-only stub.
    let symlink_src = scratch.join("SymlinkProbe.wang");
    fs::write(
        &symlink_src,
        "fn main() {\n    let r = Sys.FsSymlink(\"target.txt\", \"link.txt\");\n    Io.Println(Json.Stringify(r));\n}\n",
    )
    .unwrap();
    let out_symlink = scratch.join("symlink");
    fs::create_dir_all(&out_symlink).unwrap();
    wang(
        &root,
        &[
            "build-bin",
            symlink_src.to_str().unwrap(),
            "--target",
            "windows",
            "--no-plugins",
            "-o",
            out_symlink.to_str().unwrap(),
        ],
    );
    let (symlink_pe_bytes, _) = read_sha(&out_symlink, "SymlinkProbe.exe");
    let symlink_pe = PeFile64::parse(symlink_pe_bytes.as_slice()).unwrap();
    assert_pe_sections_valid(&symlink_pe_bytes, &symlink_pe, IMAGE_SUBSYSTEM_WINDOWS_CUI);
    assert_pe_imports_only_kernel32_and(
        &symlink_pe,
        &[b"CreateSymbolicLinkA", b"GetFileAttributesA"],
    );

    // 7. Win64 self-linked SIMD: the previously Windows-only float32x4
    //    reduction fixture lowers to real SSE shuffle/add instructions in the
    //    cross object and still links into a valid kernel32-only PE.
    let out_simd = scratch.join("simd");
    fs::create_dir_all(&out_simd).unwrap();
    wang(
        &root,
        &[
            "build-bin",
            "tests/NumbersSimdSum.test.wang",
            "--target",
            "windows",
            "--no-plugins",
            "-o",
            out_simd.to_str().unwrap(),
        ],
    );
    let (simd_pe_bytes, _) = read_sha(&out_simd, "NumbersSimdSum_test.exe");
    let simd_pe = PeFile64::parse(simd_pe_bytes.as_slice()).unwrap();
    assert_pe_sections_valid(&simd_pe_bytes, &simd_pe, IMAGE_SUBSYSTEM_WINDOWS_CUI);
    assert_pe_imports_only_kernel32_and(&simd_pe, &[b"ExitProcess"]);
    let (simd_obj_bytes, _) = read_sha(&out_simd, "NumbersSimdSum_test.obj");
    let simd_obj = object::File::parse(simd_obj_bytes.as_slice()).unwrap();
    let simd_text = simd_obj.section_by_name(".text").unwrap().data().unwrap();
    // SSE: shufps (0F C6) for lane extraction and addss (F3 0F 58) for reduction.
    let has_shufps = simd_text.windows(2).any(|w| w == [0x0f, 0xc6]);
    let has_addss = simd_text.windows(3).any(|w| w == [0xf3, 0x0f, 0x58]);
    assert!(has_shufps, "SIMD object must contain shufps lane shuffles");
    assert!(has_addss, "SIMD object must contain addss reduction instructions");

    let _ = fs::remove_dir_all(&scratch);
}
#[test]
fn windows_cross_bundle_script_emits_verified_blackengine_consumer_bundle() {
    let root = repo_root();
    let scratch = scratch("bundle");
    let bundle = scratch.join("bundle");
    let output = Command::new("bash")
        .arg("scripts/package-windows-cross.sh")
        .args([
            "examples/Hello.wang",
            bundle.to_str().unwrap(),
            "windows-gnu",
        ])
        .current_dir(&root)
        .env("WANG_BIN", env!("CARGO_BIN_EXE_wang"))
        .env_remove("WANG_AOT_CC")
        .env_remove("TARGET_CC")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "package script failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(bundle.join("windows-cross.json")).unwrap()).unwrap();
    assert_eq!(manifest["format"], "wang-windows-cross-pack/1");
    assert_eq!(manifest["package"], "Hello");
    assert_eq!(manifest["target"], "x86_64-pc-windows-gnu");
    assert_eq!(
        manifest["wanglib_layout"],
        "wanglib/1-little-endian-target-neutral"
    );
    for (pointer, file) in [
        (&manifest["binary"]["file"], "bin/Hello.exe"),
        (&manifest["binary"]["object"], "bin/Hello.obj"),
        (&manifest["binary"]["hybrid_meta"], "bin/Hello.whm"),
        (&manifest["binary"]["manifest"], "bin/wang.pack.json"),
        (&manifest["wanglib"]["file"], "wanglib/Hello.wanglib"),
        (&manifest["wanglib"]["sidecar"], "wanglib/Hello.pack.json"),
    ] {
        assert_eq!(pointer.as_str(), Some(file), "unexpected bundle path {file}");
        assert!(bundle.join(file).is_file(), "missing bundle file {file}");
    }
    let exe = fs::read(bundle.join("bin/Hello.exe")).unwrap();
    let pe = PeFile64::parse(exe.as_slice()).unwrap();
    assert_pe_sections_valid(&exe, &pe, IMAGE_SUBSYSTEM_WINDOWS_CUI);
    assert_pe_imports_only_kernel32_and(&pe, &[b"ExitProcess", b"WriteFile"]);
    let lib = fs::read(bundle.join("wanglib/Hello.wanglib")).unwrap();
    assert_eq!(&lib[..8], b"WANGWBC1");
    assert_eq!(
        wang_core::hybrid::Lib2Image::decode(&lib).unwrap().target.tag(),
        "server"
    );

    let sums = fs::read_to_string(bundle.join("SHA256SUMS")).unwrap();
    let mut checked = 0usize;
    for line in sums.lines() {
        let (expected, rel) = line.split_once("  ").expect("sha entry");
        let data = fs::read(bundle.join(rel)).unwrap();
        let mut actual = String::new();
        for byte in sha2::Sha256::digest(&data) {
            actual.push_str(&format!("{byte:02x}"));
        }
        assert_eq!(actual, expected, "checksum mismatch for {rel}");
        checked += 1;
    }
    assert!(checked >= 7, "bundle must checksum binary, object, whm, lib, sidecars and manifest");

    let _ = fs::remove_dir_all(&scratch);
}
