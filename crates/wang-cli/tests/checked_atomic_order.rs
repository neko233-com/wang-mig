#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

use std::{
    fs,
    io::ErrorKind,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        for i in 0..32 {
            let path = std::env::temp_dir().join(format!("wang-atomic-{}-{i}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create atomic scratch directory: {e}"),
            }
        }
        panic!("no exclusive atomic scratch directory available");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(program: impl AsRef<Path>, dir: &Path, args: &[&str]) -> Output {
    Command::new(program.as_ref())
        .current_dir(dir)
        .creation_flags(0x0800_0000)
        .env_remove("WANG_AOT_CC")
        .args(args)
        .output()
        .unwrap()
}

fn wang(dir: &Path, args: &[&str]) -> Output {
    run(env!("CARGO_BIN_EXE_wang"), dir, args)
}

fn run_default_pe(dir: &Path) -> Output {
    let build = wang(dir, &["build", "main.wang", "--no-plugins", "-o", "native"]);
    assert!(build.status.success(), "{build:?}");
    let native = dir.join("native");
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(native.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object(), "{pack}");
    let image = native.join(pack["retention"]["image"]["file"].as_str().unwrap());
    assert!(fs::read(&image).unwrap().starts_with(b"MZ"));
    run(image, dir, &[])
}

#[test]
fn actual_default_pe_and_source_vm_agree_on_order_admission_and_publication() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        include_str!("../../../tests/CheckedAtomicOrders.test.wang"),
    )
    .unwrap();
    for output in [wang(dir, &["run", "main.wang"]), run_default_pe(dir)] {
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"ordered atomics: 16 publications\n");
        assert!(output.stderr.is_empty(), "{output:?}");
    }
}

#[test]
fn invalid_public_order_aborts_both_standalone_paths_before_the_tail() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(dir.join("main.wang"), r#"
        import sync;
        fn main() {
            let atom = sync.atomic_i64(11);
            atom.store(23, "acquire");
            Io.Println("unexpected tail");
        }
    "#).unwrap();
    for output in [wang(dir, &["run", "main.wang"]), run_default_pe(dir)] {
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let stderr = std::str::from_utf8(&output.stderr).unwrap();
        assert!(stderr.contains("[InvalidArgument]"), "{output:?}");
        assert!(stderr.contains("invalid memory order for atomic store"), "{output:?}");
    }
}

#[test]
fn raw_atomic_hooks_require_arity_and_concrete_order_and_value_carriers() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    for (source, expected) in [
        (
            "fn main() { Sys.SyncAtomI64Load(1, 7); }",
            "requires a concrete `string` memory order",
        ),
        (
            "fn main() { let erased: any = \"release\"; Sys.SyncAtomBoolStore(1, true, erased); }",
            "requires a concrete `string` memory order",
        ),
        (
            "fn main() { let unsigned: uint64 = 2; Sys.SyncAtomI64Store(1, unsigned, \"seq_cst\"); }",
            "expects `int64` for argument 2",
        ),
        (
            "fn main() { Sys.SyncAtomBoolCas(1, false, 1, \"seq_cst\"); }",
            "expects `bool` for argument 3",
        ),
        (
            "fn main() { Sys.SyncAtomI64Load(); }",
            "expects 2 arguments",
        ),
    ] {
        fs::write(dir.join("main.wang"), source).unwrap();
        let output = wang(dir, &["check", "main.wang"]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let stderr = std::str::from_utf8(&output.stderr).unwrap();
        assert!(stderr.contains(expected), "{output:?}");
    }
}
