use super::{build_project, native_build_session, print_diagnostics, validate_profile, write_pack_manifest, Project};
use std::path::Path;
use wang_aot::WindowsSubsystem;

fn validate(
    mode: &str,
    backend: Option<&str>,
    win64_msvc: bool,
    compiler_override: bool,
    relocation_override: bool,
    detailed_retention: bool,
) -> Result<(&'static str, WindowsSubsystem), String> {
    let mode = if mode.eq_ignore_ascii_case("server") {
        ("server", WindowsSubsystem::Console)
    } else if mode.eq_ignore_ascii_case("app") {
        ("app", WindowsSubsystem::Gui)
    } else {
        return Err("E_PRIVATE_SYMBOLS: --private-symbols requires --mode server or app".into());
    };
    if backend.is_some_and(|value| !value.eq_ignore_ascii_case("native")) {
        return Err("E_PRIVATE_SYMBOLS: --private-symbols requires --backend native (no VM fallback)".into());
    }
    if !win64_msvc {
        return Err("E_PRIVATE_SYMBOLS: --private-symbols requires a local Windows x64 MSVC build".into());
    }
    if compiler_override || relocation_override {
        return Err("E_PRIVATE_SYMBOLS: unset WANG_AOT_CC and WANG_AOT_RELOC for the default Win64 self-linker".into());
    }
    if detailed_retention {
        return Err("E_PRIVATE_SYMBOLS: unset WANG_RETENTION_DETAILS for private-symbol builds".into());
    }
    Ok(mode)
}

pub(super) fn run(
    path: &Path,
    out: Option<&Path>,
    mode: &str,
    backend: Option<&str>,
    profile: Option<&str>,
) -> Result<(), String> {
    let (mode, subsystem) = validate(
        mode,
        backend,
        cfg!(all(windows, target_arch = "x86_64", target_env = "msvc")),
        std::env::var_os("WANG_AOT_CC").is_some(),
        std::env::var_os("WANG_AOT_RELOC").is_some(),
        std::env::var("WANG_RETENTION_DETAILS").as_deref() == Ok("1"),
    )?;
    let project = Project::discover(path)?;
    validate_profile(&project, profile)?;
    if project.manifest.build.as_ref().is_some_and(|hooks| {
        hooks.before.is_some() || hooks.after.is_some() || hooks.on_fail.is_some()
    }) {
        return Err("E_PRIVATE_SYMBOLS: remove the project's build lifecycle hooks or omit --private-symbols".into());
    }
    let build = build_project(&project, profile).map_err(|diagnostics| {
        print_diagnostics(&diagnostics);
        "build failed".to_string()
    })?;
    let pack = out.map(Path::to_path_buf).unwrap_or_else(|| build.root.join("build"))
        .join("wang.pack.json");
    match native_build_session::plain_metadata(&pack) {
        Ok(None) => {}
        Ok(Some(meta)) if meta.is_file() => {}
        Ok(Some(_)) => return Err(format!(
            "E_NATIVE_OUTPUT_SLOT: pack report is not a regular file: {}", pack.display(),
        )),
        Err(error) => return Err(format!(
            "E_NATIVE_OUTPUT_SLOT: cannot inspect pack report {}: {error}", pack.display(),
        )),
    }
    // This API does not expose symbol maps or retention reports. Keep the
    // standard pack identity separately, without the optional retention field.
    let image = wang_aot::build_bin_with_private_symbols_and_subsystem(&build, out, subsystem)
        .map_err(|error| format!("E_PRIVATE_SYMBOLS: native AOT backend failed: {error}"))?;
    write_pack_manifest(&build, &pack, mode, "bin-aot", None)?;
    println!("wang-aot: wrote {} ({} module(s), plugins off, private symbols on)",
        image.display(), build.program.modules.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Command};
    use clap::{error::ErrorKind, Parser};

    #[test]
    fn private_symbols_parse_is_explicit_and_rejects_conflicts() {
        const FIXTURE: &str = "tests/fixtures/PrivateSymbolPublicParity.wang";
        let off = Cli::try_parse_from(["wang", "build-bin", FIXTURE]).unwrap();
        assert!(matches!(off.command, Command::BuildBin {
            private_symbols: false, no_plugins: false, plugins: false, ..
        }));
        let pure_default = Cli::try_parse_from(["wang", "build-bin", FIXTURE]).unwrap();
        assert!(matches!(pure_default.command, Command::BuildBin { plugins: false, .. }));
        let on = Cli::try_parse_from(["wang", "build-bin", FIXTURE, "--private-symbols", "--no-plugins",
            "--backend", "native", "--mode", "server", "--profile", "local"]).unwrap();
        assert!(matches!(on.command, Command::BuildBin {
            private_symbols: true, no_plugins: true, path, backend: Some(backend), profile: Some(profile), ..
        } if path.as_path() == Path::new(FIXTURE) && backend == "native" && profile == "local"));
        // Pure AOT is the default, so --private-symbols needs no --no-plugins flag;
        // explicitly combining it with --plugins must conflict.
        assert!(Cli::try_parse_from(["wang", "build-bin", FIXTURE, "--private-symbols"]).is_ok());
        let conflict_plugins = Cli::try_parse_from([
            "wang", "build-bin", FIXTURE, "--private-symbols", "--plugins",
        ]);
        assert!(matches!(conflict_plugins, Err(e) if e.kind() == ErrorKind::ArgumentConflict));
        for extra in [
            &["--vm"][..], &["--runtime", "wang.exe"], &["--target", "x86_64-pc-windows-msvc"],
            &["--fast-compile"], &["--incremental"], &["--session"], &["--publish-new"], &["--prune", "Io"],
        ] {
            let mut args = vec!["wang", "build-bin", FIXTURE, "--private-symbols", "--no-plugins"];
            args.extend_from_slice(extra);
            let rejected = Cli::try_parse_from(args);
            assert!(matches!(rejected, Err(e) if e.kind() == ErrorKind::ArgumentConflict), "{extra:?}");
        }
        let source = include_str!("../../../tests/fixtures/PrivateSymbolPublicParity.wang");
        assert!(source.len() < 1024);
        assert!(wang_core::driver::build_sources("parity.wang", &[("parity.wang".into(), source.into())]).is_ok());
    }

    #[test]
    fn private_symbols_dispatch_guard_never_switches_subsystem_or_backend() {
        assert!(validate("server", None, true, false, false, false).is_ok());
        assert!(matches!(validate("SERVER", Some("Native"), true, false, false, false),
            Ok(("server", WindowsSubsystem::Console))));
        assert!(matches!(validate("APP", Some("Native"), true, false, false, false),
            Ok(("app", WindowsSubsystem::Gui))));
        for (mode, backend, host, cc, reloc, detail, detail_fragment) in [
            ("app", Some("vm"), true, false, false, false, "no VM fallback"),
            ("lib", None, true, false, false, false, "--mode server"),
            ("server", Some("vm"), true, false, false, false, "no VM fallback"),
            ("server", Some("wasm"), true, false, false, false, "--backend native"),
            ("server", None, false, false, false, false, "Windows x64 MSVC"),
            ("server", None, true, true, false, false, "WANG_AOT_CC"),
            ("server", None, true, false, true, false, "WANG_AOT_RELOC"),
            ("server", None, true, false, false, true, "WANG_RETENTION_DETAILS"),
        ] {
            let message = validate(mode, backend, host, cc, reloc, detail).unwrap_err();
            assert!(message.starts_with("E_PRIVATE_SYMBOLS:") && message.contains(detail_fragment));
        }
    }

    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    #[ignore = "real in-process Win64 link needs a fresh runner-owned directory; does not launch the image"]
    fn win64_private_symbols_pack_smoke() {
        smoke(false);
    }

    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    #[ignore = "real in-process Win64 GUI link in fresh runner-owned scratch; never launches a PE"]
    fn win64_private_gui_symbols_pack_parity() {
        smoke(true);
    }

    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    fn smoke(gui: bool) {
        use object::{read::pe::PeFile64, Architecture, BinaryFormat, LittleEndian, Object,
            ObjectSection, ObjectSymbol, SymbolScope};
        use sha2::{Digest, Sha256};
        use std::{
            fs::{self, File, OpenOptions},
            io::{Read, Write},
            os::windows::fs::MetadataExt,
            path::PathBuf,
        };

        const SOURCE: &[u8] = include_bytes!("../../../tests/fixtures/PrivateSymbolPublicParity.wang");
        const GUI_SOURCE: &[u8] = include_bytes!("../../../tests/fixtures/PrivateSymbolGuiParity.wang");
        const MANIFEST: &[u8] = b"[package]\nname = \"parity\"\nversion = \"1.0.0\"\nentry = \"parity.wang\"\n";
        const CAP: u64 = 8 * 1024 * 1024;
        fn create(path: &Path, bytes: &[u8]) {
            OpenOptions::new().write(true).create_new(true).open(path).unwrap()
                .write_all(bytes).unwrap();
        }
        fn verify_files(dir: &Path, expected: &[&str]) {
            let meta = fs::symlink_metadata(dir).unwrap();
            assert!(meta.is_dir() && meta.file_attributes() & 0x400 == 0);
            let mut found: Vec<_> = fs::read_dir(dir).unwrap().take(expected.len() + 1)
                .map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
            found.sort_unstable();
            let found: Vec<_> = found.iter().map(String::as_str).collect();
            assert_eq!(found.as_slice(), expected);
        }
        fn read_artifact(path: &Path, remaining: &mut u64) -> Vec<u8> {
            let meta = fs::symlink_metadata(path).unwrap();
            let len = meta.len();
            assert!(meta.is_file() && meta.file_attributes() & 0x400 == 0);
            assert!(len > 0 && len <= *remaining, "combined smoke budget exceeded");
            let file = File::open(path).unwrap();
            assert_eq!(file.metadata().unwrap().len(), len);
            let mut bytes = Vec::with_capacity(len as usize);
            file.take(len + 1).read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes.len() as u64, len);
            *remaining -= len;
            bytes
        }
        fn hash(bytes: &[u8]) -> String { format!("{:x}", Sha256::digest(bytes)) }

        let scratch = PathBuf::from(std::env::var_os("WANG_TEST_PRIVATE_SYMBOLS_CLI_DIR")
            .expect("fresh runner-owned CLI smoke directory"));
        assert!(scratch.is_absolute());
        for dir in scratch.ancestors() {
            let meta = fs::symlink_metadata(dir).unwrap();
            assert!(meta.is_dir() && meta.file_attributes() & 0x400 == 0);
        }
        verify_files(&scratch, &[]);
        let scope = scratch.join(if gui { "private-symbols-gui-v1" } else { "private-symbols-cli-v1" });
        fs::create_dir(&scope).unwrap();
        let source = scope.join("parity.wang");
        let manifest = scope.join("wang.toml");
        let fixture = if gui { GUI_SOURCE } else { SOURCE };
        assert!(fixture.len() + MANIFEST.len() < 1024);
        create(&source, fixture);
        create(&manifest, MANIFEST);

        let rejected = scope.join("denied-backend");
        let mode = if gui { "app" } else { "server" };
        let message = run(&source, Some(&rejected), mode, Some("vm"), None).unwrap_err();
        assert!(message.starts_with("E_PRIVATE_SYMBOLS:") && message.contains("no VM fallback"));
        assert!(!rejected.exists());
        verify_files(&scope, &["parity.wang", "wang.toml"]);

        let out = scope.join("product");
        run(&source, Some(&out), mode, Some("native"), None).unwrap();
        let baseline = scope.join("baseline");
        if gui {
            crate::cmd_build_bin(&source, Some(&baseline), mode, None, false, false,
                None, Some("native"), false, false, &[], None, None).unwrap();
            verify_files(&baseline, &["parity.exe", "parity.obj", "wang.pack.json"]);
            verify_files(&scope, &["baseline", "parity.wang", "product", "wang.toml"]);
        } else {
            verify_files(&scope, &["parity.wang", "product", "wang.toml"]);
        }
        verify_files(&out, &["parity.exe", "parity.obj", "wang.pack.json"]);
        let mut remaining = CAP;
        let authored = read_artifact(&source, &mut remaining);
        let recipe = read_artifact(&manifest, &mut remaining);
        let object = read_artifact(&out.join("parity.obj"), &mut remaining);
        let executable = read_artifact(&out.join("parity.exe"), &mut remaining);
        let report = read_artifact(&out.join("wang.pack.json"), &mut remaining);
        assert_eq!(authored.as_slice(), fixture);
        assert_eq!(recipe.as_slice(), MANIFEST);
        let obj = object::File::parse(object.as_slice()).unwrap();
        assert_eq!(obj.format(), BinaryFormat::Coff);
        assert!(obj.symbols().any(|symbol| {
            symbol.name().ok() == Some("__wang_local_v1_00000000")
                && symbol.is_definition() && symbol.scope() == SymbolScope::Compilation
        }));
        assert!(!obj.symbols().any(|symbol| symbol.name().ok() == Some("wang_m0__game_rule")));
        assert!(obj.symbols().any(|symbol| symbol.name().ok() == Some("wang_m0__score")));
        let pe = object::File::parse(executable.as_slice()).unwrap();
        assert_eq!(pe.format(), BinaryFormat::Pe);
        assert_eq!(pe.architecture(), Architecture::X86_64);
        assert_ne!(pe.entry(), 0);
        let document: serde_json::Value = serde_json::from_slice(&report).unwrap();
        assert_eq!(document["format"].as_str(), Some("wang-pack/1"));
        assert_eq!(document["package"].as_str(), Some("parity"));
        assert_eq!(document["mode"].as_str(), Some(mode));
        assert_eq!(document["target"].as_str(), Some("bin-aot"));
        assert!(!document.as_object().unwrap().contains_key("retention"));
        if gui {
            fn public_image(bytes: &[u8]) -> (u64, Vec<(Vec<u8>, Vec<u8>)>) {
                let pe = PeFile64::parse(bytes).unwrap();
                assert!(pe.is_64());
                assert_eq!(pe.architecture(), Architecture::X86_64);
                assert_eq!(pe.kind(), object::ObjectKind::Executable);
                assert_eq!(pe.nt_headers().optional_header.subsystem.get(LittleEndian),
                    object::pe::IMAGE_SUBSYSTEM_WINDOWS_GUI);
                let text = pe.section_by_name(".text").unwrap();
                assert!(pe.entry().checked_sub(text.address()).is_some_and(|off| off < text.size()));
                assert!(pe.exports().unwrap().next().is_none());
                let raw_end = pe.section_table().iter().filter_map(|section| {
                    let size = u64::from(section.size_of_raw_data.get(LittleEndian));
                    let offset = u64::from(section.pointer_to_raw_data.get(LittleEndian));
                    (size != 0).then_some(offset + size)
                }).max();
                assert_eq!(raw_end, Some(bytes.len() as u64), "unexpected PE overlay");
                let mut imports: Vec<_> = pe.imports().unwrap().map(|item| {
                    let item = item.unwrap();
                    assert!(item.library().eq_ignore_ascii_case(b"kernel32.dll"));
                    (item.library().to_ascii_lowercase(), item.name().into_name().unwrap().to_vec())
                }).collect();
                imports.sort_unstable();
                assert!(imports.iter().any(|(_, name)| name.as_slice() == b"ExitProcess"));
                (pe.entry().checked_sub(pe.relative_address_base()).unwrap(), imports)
            }
            let plain_obj = read_artifact(&baseline.join("parity.obj"), &mut remaining);
            let plain_pe = read_artifact(&baseline.join("parity.exe"), &mut remaining);
            let plain_pack = read_artifact(&baseline.join("wang.pack.json"), &mut remaining);
            let plain = object::File::parse(plain_obj.as_slice()).unwrap();
            assert_eq!(plain.format(), BinaryFormat::Coff);
            assert_eq!(plain.architecture(), Architecture::X86_64);
            assert!(plain.symbols().any(|symbol| symbol.name().ok() == Some("wang_m0__game_rule")
                && symbol.is_definition() && symbol.scope() == SymbolScope::Compilation));
            assert!(!plain.symbols().any(|symbol| symbol.name().ok() == Some("__wang_local_v1_00000000")));
            for name in ["main", "wang_m0__score"] {
                assert!(plain.symbols().any(|symbol| symbol.name().ok() == Some(name)
                    && symbol.is_definition() && symbol.is_global()));
                assert!(obj.symbols().any(|symbol| symbol.name().ok() == Some(name)
                    && symbol.is_definition() && symbol.is_global()));
            }
            assert_eq!(public_image(&plain_pe), public_image(&executable));
            let mut plain_document: serde_json::Value = serde_json::from_slice(&plain_pack).unwrap();
            assert!(plain_document.as_object_mut().unwrap().remove("retention").is_some());
            assert_eq!(plain_document, document);
            println!("private-symbol-gui-parity/1 source={} manifest={} base_object={} base_pe={} base_pack={} object={} pe={} pack={} bytes={}",
                hash(&authored), hash(&recipe), hash(&plain_obj), hash(&plain_pe), hash(&plain_pack),
                hash(&object), hash(&executable), hash(&report), CAP - remaining);
        } else {
            println!("private-symbol-cli-smoke/1 source={} manifest={} object={} pe={} pack={} bytes={}",
                hash(&authored), hash(&recipe), hash(&object), hash(&executable), hash(&report), CAP - remaining);
        }
    }
}
