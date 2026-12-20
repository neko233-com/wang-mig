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
            let path = std::env::temp_dir().join(format!("wang-binary32-{}-{i}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create binary32 scratch directory: {e}"),
            }
        }
        panic!("no exclusive binary32 scratch directory available");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(program: impl AsRef<Path>, dir: &Path, args: &[&str]) -> Output {
    let output = Command::new(program.as_ref())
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
fn source_archive_and_actual_default_pe_have_the_same_golden_binary32_cast_bits() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    let wang = env!("CARGO_BIN_EXE_wang");
    let expected = b"4607182418800017408\n1585446913\n1593835521\n";
    fs::write(
        dir.join("main.wang"),
        include_str!("../../../tests/CheckedBinary32Casts.test.wang"),
    )
    .unwrap();

    let source = run(wang, dir, &["run", "main.wang"]);
    assert_eq!(source.stdout, expected);
    assert!(source.stderr.is_empty(), "{source:?}");

    run(wang, dir, &["build-lib", "--format", "1", "main.wang", "-o", "cast.wanglib"]);
    let archive = run(wang, dir, &["run", "cast.wanglib"]);
    assert_eq!(archive.stdout, expected);
    let notice = std::str::from_utf8(&archive.stderr).unwrap();
    assert!(notice.starts_with("[wanglib] installed main "), "{archive:?}");
    assert_eq!(notice.lines().count(), 1, "{archive:?}");

    run(wang, dir, &["build", "main.wang", "--no-plugins", "-o", "native"]);
    let native = dir.join("native");
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(native.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object(), "{pack}");
    let image = native.join(pack["retention"]["image"]["file"].as_str().unwrap());
    assert!(fs::read(&image).unwrap().starts_with(b"MZ"));
    let pe = run(image, dir, &[]);
    assert_eq!(pe.stdout, expected);
    assert!(pe.stderr.is_empty(), "{pe:?}");
}
