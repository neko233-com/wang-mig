#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

use std::{
    fs,
    io::ErrorKind,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const FIXTURE: &str = include_str!("../../../tests/B04SpecializedScalarEquality.test.wang");
const EXPECTED: &[u8] = b"true\ntrue\nfalse\nfalse\n12\n";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        for i in 0..64 {
            let path = std::env::temp_dir()
                .join(format!("wang-checked-equality-{}-{i}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create checked equality scratch: {e}"),
            }
        }
        panic!("no checked equality scratch available");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(exe: impl AsRef<Path>, root: &Path, args: &[&str]) -> Output {
    Command::new(exe.as_ref())
        .current_dir(root)
        .creation_flags(0x0800_0000)
        .env_remove("WANG_AOT_CC")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn concrete_equality_matches_source_archive_and_default_win64_pe() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    let wang = env!("CARGO_BIN_EXE_wang");
    fs::write(dir.join("main.wang"), FIXTURE).unwrap();

    let vm = run(wang, dir, &["run", "main.wang"]);
    assert!(vm.status.success(), "{vm:?}");
    assert_eq!(vm.stdout, EXPECTED);
    assert!(vm.stderr.is_empty(), "{vm:?}");

    let archive = run(
        wang,
        dir,
        &["build-lib", "--format", "1", "main.wang", "-o", "source.wanglib"],
    );
    assert!(archive.status.success(), "{archive:?}");
    let restored = run(wang, dir, &["run", "source.wanglib"]);
    assert!(restored.status.success(), "{restored:?}");
    assert_eq!(restored.stdout, EXPECTED);

    let build = run(
        wang,
        dir,
        &["build", "main.wang", "--no-plugins", "-o", "native"],
    );
    assert!(build.status.success(), "{build:?}");
    let native_dir = dir.join("native");
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(native_dir.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object(), "{pack}");
    let exe = native_dir.join(pack["retention"]["image"]["file"].as_str().unwrap());
    assert!(fs::read(&exe).unwrap().starts_with(b"MZ"));
    let pe = run(exe, dir, &[]);
    assert!(pe.status.success(), "{pe:?}");
    assert_eq!(pe.stdout, EXPECTED);
    assert!(pe.stderr.is_empty(), "{pe:?}");
}
