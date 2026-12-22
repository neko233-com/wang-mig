#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

mod support;

use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const MAIN: &str = include_str!("../../../tests/b05-typed-payload-lanes.test.wang");
const SENSOR: &str = include_str!("../../../tests/fixtures/b05-typed-payload-lanes/sensor.wang");
const PHYSICS: &str = include_str!("../../../tests/fixtures/b05-typed-payload-lanes/physics.wang");
const EXPECTED: &[u8] = b"-1\n0\n1\n0\n2147483648\n4294967295\n-2147483648\n0\n123123\n";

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
fn bool_and_uint32_named_lanes_match_wbc_archive_and_actual_default_pe() {
    let scratch = Scratch(support::exclusive_temp_dir("typed-payload-lanes"));
    let root = &scratch.0;
    let files = root.join("fixtures/b05-typed-payload-lanes");
    fs::create_dir_all(&files).unwrap();
    fs::write(root.join("main.wang"), MAIN).unwrap();
    fs::write(files.join("sensor.wang"), SENSOR).unwrap();
    fs::write(files.join("physics.wang"), PHYSICS).unwrap();
    let archive = support::wbc_archive(root, "main.wang", "app.wanglib");
    let build = wang(root, &["build", "main.wang", "--no-plugins", "-o", "native"]);
    assert!(build.status.success(), "{build:?}");
    let native = root.join("native");
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(native.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object(), "{pack}");
    let executable = native.join(pack["retention"]["image"]["file"].as_str().unwrap());
    assert!(fs::read(&executable).unwrap().starts_with(b"MZ"));
    for (output, archived) in [
        (wang(root, &["run", "main.wang"]), false),
        (wang(root, &["run", archive.to_str().unwrap()]), true),
        (hidden(executable, root, &[]), false),
    ] {
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, EXPECTED);
        assert!(output.stderr.as_slice().is_empty(), "{output:?}");
    }
}
