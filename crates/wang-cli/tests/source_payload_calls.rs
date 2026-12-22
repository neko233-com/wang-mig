#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

mod support;

use object::{Architecture, Object, ObjectSymbol, SymbolScope};
use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const MAIN: &str = include_str!("../../../tests/b05-source-payload-call.test.wang");
const MOTION: &str = include_str!("../../../tests/fixtures/b05-source-payload-call/motion.wang");
const PHYSICS: &str = include_str!("../../../tests/fixtures/b05-source-payload-call/physics.wang");
const EXPECTED: &[u8] = b"-1\n7\n-8\n0\n1234\n4345\n";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn hidden(exe: impl AsRef<Path>, root: &Path, args: &[&str]) -> Output {
    Command::new(exe.as_ref())
        .current_dir(root)
        .creation_flags(0x0800_0000)
        .env_remove("WANG_AOT_CC")
        .env_remove("WANG_AOT_MEMSTATS")
        .args(args)
        .output()
        .unwrap()
}

fn wang(root: &Path, args: &[&str]) -> Output {
    hidden(env!("CARGO_BIN_EXE_wang"), root, args)
}

#[test]
fn source_only_payload_calls_agree_on_wbc_archive_and_fresh_win64_pe() {
    let scratch = Scratch(support::exclusive_temp_dir("source-payload-calls"));
    let root = &scratch.0;
    let fixtures = root.join("fixtures/b05-source-payload-call");
    fs::create_dir_all(&fixtures).unwrap();
    fs::write(root.join("main.wang"), MAIN).unwrap();
    fs::write(fixtures.join("motion.wang"), MOTION).unwrap();
    fs::write(fixtures.join("physics.wang"), PHYSICS).unwrap();
    let lib = support::wbc_archive(root, "main.wang", "app.wanglib");
    let build = wang(root, &["build", "main.wang", "--no-plugins", "-o", "native"]);
    assert!(build.status.success(), "{build:?}");
    let native = root.join("native");
    let receipt: serde_json::Value =
        serde_json::from_slice(&fs::read(native.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(receipt["target"], "bin-aot");
    assert!(receipt["retention"]["pe_runtime"].is_object(), "{receipt}");
    let exe = native.join(receipt["retention"]["image"]["file"].as_str().unwrap());
    let image = fs::read(&exe).unwrap();
    assert!(image.starts_with(b"MZ"));
    let pe = object::File::parse(image.as_slice()).unwrap();
    assert_eq!(pe.architecture(), Architecture::X86_64);
    let coff_bytes = fs::read(exe.with_extension("obj")).unwrap();
    let coff = object::File::parse(coff_bytes.as_slice()).unwrap();
    let exports = pe.exports().unwrap().collect::<Result<Vec<_>, _>>().unwrap();
    assert!(exports.is_empty(), "the native product must not export these source functions");
    for suffix in ["__Seed", "__step", "__Score"] {
        let symbol = coff.symbols().find(|s| s.name().is_ok_and(|n| n.ends_with(suffix)))
            .unwrap_or_else(|| panic!("no generated direct-call symbol ending in {suffix}"));
        assert_eq!(symbol.scope(), SymbolScope::Compilation);
    }
    assert!(!coff.symbols().any(|s| s.name().is_ok_and(|n| n.ends_with("__Unused"))));
    let unused = b"UNREACHABLE_SOURCE_PUBLIC_PAYLOAD_CALL";
    assert!(!image.windows(unused.len()).any(|bytes| bytes == unused));
    for (output, archive) in [
        (wang(root, &["run", "main.wang"]), false),
        (wang(root, &["run", lib.to_str().unwrap()]), true),
        (hidden(exe, root, &[]), false),
    ] {
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, EXPECTED);
        assert!(output.stderr.as_slice().is_empty(), "{output:?}");
    }
    let pruned = wang(root, &[
        "build-bin", "main.wang", "--no-plugins", "--prune", "physics", "-o", "pruned",
    ]);
    assert!(!pruned.status.success(), "{pruned:?}");
    let message = String::from_utf8_lossy(&pruned.stderr);
    assert!(message.contains("module `physics` is pruned") && message.contains("cannot be linked"), "{pruned:?}");
    assert!(!root.join("pruned/main.exe").exists());
    assert!(!root.join("pruned/wang.pack.json").exists());
}
