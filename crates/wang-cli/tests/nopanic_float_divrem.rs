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
        for n in 0..32 {
            let path = std::env::temp_dir().join(format!("wang-nopanic-float-{}-{n}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create NoPanic float scratch directory: {e}"),
            }
        }
        panic!("no exclusive NoPanic float scratch directory available");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(exe: impl AsRef<Path>, cwd: &Path, args: &[&str]) -> Output {
    let output = Command::new(exe.as_ref())
        .current_dir(cwd)
        .creation_flags(0x0800_0000)
        .env_remove("WANG_AOT_CC")
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    output
}

#[test]
fn checked_nontrapping_float_has_source_archive_and_standalone_win64_pe_parity() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    let wang = env!("CARGO_BIN_EXE_wang");
    const EXPECTED: &[u8] = b"2139095040\n2143289344\n9221120237041090560\n9223372036854775808\n4286578688\n9221120237041090560\n";
    fs::write(
        dir.join("main.wang"),
        include_str!("../../../tests/CheckedNopanicFloatDivrem.test.wang"),
    )
    .unwrap();

    let source = run(wang, dir, &["run", "main.wang"]);
    assert_eq!(source.stdout, EXPECTED);
    assert!(source.stderr.is_empty(), "{source:?}");

    run(wang, dir, &["build-lib", "--format", "1", "main.wang", "-o", "float-proof.wanglib"]);
    let archive = run(wang, dir, &["run", "float-proof.wanglib"]);
    assert_eq!(archive.stdout, EXPECTED);
    let notice = std::str::from_utf8(&archive.stderr).unwrap();
    assert!(notice.starts_with("[wanglib] installed main "), "{archive:?}");

    run(wang, dir, &["build", "main.wang", "--no-plugins", "-o", "native"]);
    let out = dir.join("native");
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object(), "{pack}");
    let image = out.join(pack["retention"]["image"]["file"].as_str().unwrap());
    assert!(fs::read(&image).unwrap().starts_with(b"MZ"));
    let native = run(image, dir, &[]);
    assert_eq!(native.stdout, EXPECTED);
    assert!(native.stderr.is_empty(), "{native:?}");
}
