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
            let path = std::env::temp_dir().join(format!("wang-binary32-ops-{}-{i}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create binary32 scratch directory: {e}"),
            }
        }
        panic!("no exclusive binary32 arithmetic scratch directory available");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(exe: impl AsRef<Path>, dir: &Path, args: &[&str]) -> Output {
    let output = Command::new(exe.as_ref())
        .current_dir(dir)
        .creation_flags(0x0800_0000)
        .env_remove("WANG_AOT_CC")
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    output
}

#[test]
fn real_source_archive_and_default_pe_round_before_binary64_widening() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    let wang = env!("CARGO_BIN_EXE_wang");
    const EXPECTED: &[u8] =
        b"4715268809856909312\n0\n9223372036854775808\n9218868437227405312\n";
    fs::write(
        dir.join("main.wang"),
        include_str!("../../../tests/CheckedBinary32Operations.test.wang"),
    )
    .unwrap();

    let source = run(wang, dir, &["run", "main.wang"]);
    assert_eq!(source.stdout, EXPECTED);
    assert!(source.stderr.is_empty(), "{source:?}");

    run(wang, dir, &["build-lib", "--format", "1", "main.wang", "-o", "arithmetic.wanglib"]);
    let archive = run(wang, dir, &["run", "arithmetic.wanglib"]);
    assert_eq!(archive.stdout, EXPECTED);
    let notice = std::str::from_utf8(&archive.stderr).unwrap();
    assert!(notice.starts_with("[wanglib] installed main "), "{archive:?}");
    assert_eq!(notice.lines().count(), 1, "{archive:?}");

    run(wang, dir, &["build", "main.wang", "--no-plugins", "-o", "native"]);
    let out = dir.join("native");
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object(), "{pack}");
    let executable = out.join(pack["retention"]["image"]["file"].as_str().unwrap());
    assert!(fs::read(&executable).unwrap().starts_with(b"MZ"));
    let native = run(executable, dir, &[]);
    assert_eq!(native.stdout, EXPECTED);
    assert!(native.stderr.is_empty(), "{native:?}");
}
