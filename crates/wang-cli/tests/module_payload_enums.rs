#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

mod support;

use object::{Object, ObjectSymbol, SymbolScope};

use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const PROGRAM: &str = include_str!("../../../tests/b05-module-payload-enums.test.wang");
const MOTION: &str = include_str!("../../../tests/fixtures/b05-module-payload/motion.wang");
const PHYSICS: &str = include_str!("../../../tests/fixtures/b05-module-payload/physics.wang");
const EXPECTED: &[u8] = b"9\n10\n20\n-7\n10\n20\n0\n10\n20\n8\n-2\n17\n";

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
fn named_enum_source_imports_match_rechecked_archive_and_real_native_with_pruning() {
    let scratch = Scratch(support::exclusive_temp_dir("module-payload-enum"));
    let root = &scratch.0;
    let modules = root.join("fixtures/b05-module-payload");
    fs::create_dir_all(&modules).unwrap();
    fs::write(root.join("main.wang"), PROGRAM).unwrap();
    fs::write(modules.join("motion.wang"), MOTION).unwrap();
    fs::write(modules.join("physics.wang"), PHYSICS).unwrap();

    let archive = support::wbc_archive(root, "main.wang", "app.wanglib");
    let bin = wang(root, &["build", "main.wang", "--no-plugins", "-o", "native"]);
    assert!(bin.status.success(), "{bin:?}");
    let native = root.join("native");
    let receipt: serde_json::Value =
        serde_json::from_slice(&fs::read(native.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(receipt["target"], "bin-aot");
    assert!(receipt["retention"]["pe_runtime"].is_object(), "{receipt}");
    let image = native.join(receipt["retention"]["image"]["file"].as_str().unwrap());
    let bytes = fs::read(&image).unwrap();
    assert!(bytes.starts_with(b"MZ"));
    let object = fs::read(image.with_extension("obj")).unwrap();
    let coff = object::File::parse(object.as_slice()).unwrap();
    for suffix in ["__read", "__sample"] {
        let symbol = coff.symbols().find(|s| s.name().is_ok_and(|name| name.ends_with(suffix)))
            .unwrap_or_else(|| panic!("missing {suffix} in checked native module"));
        assert_eq!(symbol.scope(), SymbolScope::Compilation);
    }
    let dead_helper = b"UNREACHABLE_NAMED_ENUM_MODULE_HELPER";
    assert!(!bytes.windows(dead_helper.len()).any(|x| x == dead_helper));

    for (out, archive) in [
        (wang(root, &["run", "main.wang"]), false),
        (wang(root, &["run", archive.to_str().unwrap()]), true),
        (hidden(image, root, &[]), false),
    ] {
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, EXPECTED);
        assert!(out.stderr.as_slice().is_empty(), "{out:?}");
    }

    // This pruned fixture has no unrelated ordinary integral dependency.
    fs::write(root.join("only_payload.wang"), r#"
import "fixtures/b05-module-payload/motion.wang" as state;
fn main() {
    let value = match (state.Motion.Moving(17)) {
        state.Motion.Moving(v) => v,
        _ => 0,
    };
    Io.Println(value);
}
"#).unwrap();
    let pruned = wang(root, &[
        "build-bin", "only_payload.wang", "--no-plugins", "--prune", "motion", "-o", "pruned",
    ]);
    assert!(!pruned.status.success(), "{pruned:?}");
    let error = String::from_utf8_lossy(&pruned.stderr);
    assert!(error.contains("module `motion` is pruned") && error.contains("named payload enum case"), "{pruned:?}");
    assert!(!root.join("pruned/only_payload.exe").exists());
    assert!(!root.join("pruned/wang.pack.json").exists());
}
