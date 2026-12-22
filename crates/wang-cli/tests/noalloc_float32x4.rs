#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

#[allow(dead_code)]
mod support;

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
            let path = std::env::temp_dir().join(format!("wang-noalloc-{}-{n}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create noalloc scratch directory: {e}"),
            }
        }
        panic!("no exclusive noalloc scratch directory available");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(exe: impl AsRef<Path>, cwd: &Path, args: &[&str], stats: bool) -> Output {
    let mut command = Command::new(exe.as_ref());
    command
        .current_dir(cwd)
        .creation_flags(0x0800_0000)
        .env_remove("WANG_AOT_CC")
        .env_remove("WANG_AOT_MEMSTATS")
        .args(args);
    if stats {
        command.env("WANG_AOT_MEMSTATS", "1");
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    output
}

fn wang(dir: &Path, args: &[&str]) -> Output {
    run(env!("CARGO_BIN_EXE_wang"), dir, args, false)
}

fn native_alloc_events(dir: &Path, source: &str, build_dir: &str) -> u64 {
    wang(dir, &["build", source, "--no-plugins", "-o", build_dir]);
    let out = dir.join(build_dir);
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object(), "{pack}");
    let exe = out.join(pack["retention"]["image"]["file"].as_str().unwrap());
    assert!(fs::read(&exe).unwrap().starts_with(b"MZ"));
    let output = run(exe, dir, &[], true);
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = std::str::from_utf8(&output.stderr).unwrap();
    stderr
        .lines()
        .find_map(|line| line.strip_prefix("wang-memstats alloc_n="))
        .unwrap_or_else(|| panic!("expected existing arena statistics: {output:?}"))
        .split_ascii_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
fn noalloc_simd_position_step_in_wbc_archive_and_default_pe() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        include_str!("../../../tests/NoallocFloat32x4HotLoop.wang"),
    )
    .unwrap();

    let analysis = wang(dir, &["analysis", "main.wang", "--json"]);
    let analysis: serde_json::Value = serde_json::from_slice(&analysis.stdout).unwrap();
    assert_eq!(analysis["status"], "exited");
    assert_eq!(analysis["exit_code"], 0);
    assert_eq!(analysis["live_slots"], 0);
    assert_eq!(analysis["stdout"], "");

    support::wbc_archive(dir, "main.wang", "positions.wanglib");
    let archive = wang(dir, &["run", "positions.wanglib"]);
    assert!(archive.stdout.is_empty(), "{archive:?}");

    assert_eq!(native_alloc_events(dir, "main.wang", "native"), 0);

    fs::write(dir.join("control.wang"), r#"
        class Particle { position: int32; }
        fn main() -> int32 {
            let p = new Particle { position: 5 };
            if (p.position == 5) { return 0; }
            return 19;
        }
    "#).unwrap();
    assert!(native_alloc_events(dir, "control.wang", "control") > 0);
}
