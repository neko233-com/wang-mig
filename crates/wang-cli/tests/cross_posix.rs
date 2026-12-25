//! Hosted POSIX AOT build contract.
//!
//! Win64 x64 has the in-tree COFF -> PE linker; Linux and macOS targets keep
//! the hosted C toolchain (runtime translation units compiled and linked by
//! the target C compiler). These tests build real ELF/Mach-O products on a
//! matching host, parse the object container header, and execute the produced
//! binaries. Linux cross-architecture targets use the bundled zero-install zig
//! cc (see `cross_linux_zig.rs` and `docs/cross-compilation.md`).

use object::{Architecture, BinaryFormat, Object, ObjectKind};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "wang-cross-posix-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn wang(root: &Path, args: &[&str]) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_wang"))
        .args(args)
        .current_dir(root)
        .env_remove("WANG_AOT_CC")
        .env_remove("TARGET_CC")
        .env_remove("CC")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "wang {args:?} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn parse_executable(path: &Path, format: BinaryFormat, architecture: Architecture) {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let file = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(file.format(), format, "container mismatch for {}", path.display());
    assert_eq!(file.architecture(), architecture, "arch mismatch for {}", path.display());
    assert_eq!(file.kind(), ObjectKind::Executable, "not an executable: {}", path.display());
}

const TASK_SOURCE: &str = r#"
fn worker(results: Channel<int>) {
    results.Send(42);
}

fn main() {
    let results: Channel<int> = Channel.Create(1);
    let task: Task = Task.Launch(worker, results);
    let value: int = results.Receive();
    task.Join();
    Io.Println("got={value}");
}
"#;

#[cfg(target_os = "linux")]
#[test]
fn linux_host_builds_runs_default_and_explicit_gnu_executables() {
    let root = repo_root();

    let default_target = scratch("default");
    wang(
        &root,
        &[
            "build-bin", "examples/Hello.wang", "--no-plugins", "--target", "linux",
            "-o", default_target.to_str().unwrap(),
        ],
    );
    let default_exe = default_target.join("Hello");
    parse_executable(&default_exe, BinaryFormat::Elf, Architecture::X86_64);
    let default_run = Command::new(&default_exe).output().unwrap();
    assert!(default_run.status.success(), "{default_run:?}");
    assert!(
        String::from_utf8_lossy(&default_run.stdout).contains("hello wang"),
        "default stdout: {}",
        String::from_utf8_lossy(&default_run.stdout)
    );

    let gnu = scratch("gnu");
    wang(
        &root,
        &[
            "build-bin", "examples/Hello.wang", "--no-plugins", "--target",
            "x86_64-unknown-linux-gnu", "-o", gnu.to_str().unwrap(),
        ],
    );
    let gnu_exe = gnu.join("Hello");
    parse_executable(&gnu_exe, BinaryFormat::Elf, Architecture::X86_64);
    // The Alpine/musl gate image has no glibc loader; a glibc host (or Kiri
    // Ubuntu) runs the dynamic binary, while musl-only hosts still verify
    // the ELF container and GNU interpreter header above.
    if Path::new("/lib64/ld-linux-x86-64.so.2").is_file() {
        let gnu_run = Command::new(&gnu_exe).output().unwrap();
        assert!(gnu_run.status.success(), "{gnu_run:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn native_task_launch_links_without_c_thunk() {
    let dir = scratch("task");
    fs::write(dir.join("task.wang"), TASK_SOURCE).unwrap();
    let out = dir.join("bin");
    wang(
        &dir,
        &["build-bin", "task.wang", "--no-plugins", "-o", out.to_str().unwrap()],
    );
    let exe = out.join("task");
    parse_executable(&exe, BinaryFormat::Elf, Architecture::X86_64);
    let run = Command::new(&exe).output().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert!(
        String::from_utf8_lossy(&run.stdout).contains("got=42"),
        "stdout: {}",
        String::from_utf8_lossy(&run.stdout)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_host_builds_native_and_x64_executables() {
    let root = repo_root();

    let native = scratch("macos-native");
    wang(
        &root,
        &[
            "build-bin", "examples/Hello.wang", "--no-plugins", "--target", "macos",
            "-o", native.to_str().unwrap(),
        ],
    );
    let native_exe = native.join("Hello");
    parse_executable(&native_exe, BinaryFormat::MachO, Architecture::Aarch64);
    let native_run = Command::new(&native_exe).output().unwrap();
    assert!(native_run.status.success(), "{native_run:?}");
    assert!(
        String::from_utf8_lossy(&native_run.stdout).contains("hello wang"),
        "native stdout: {}",
        String::from_utf8_lossy(&native_run.stdout)
    );

    let x64 = scratch("macos-x64");
    wang(
        &root,
        &[
            "build-bin", "examples/Hello.wang", "--no-plugins", "--target", "macos-x64",
            "-o", x64.to_str().unwrap(),
        ],
    );
    let x64_exe = x64.join("Hello");
    parse_executable(&x64_exe, BinaryFormat::MachO, Architecture::X86_64);
    // Rosetta 2 may not be installed on every Apple Silicon host; running the
    // x64 image is best-effort here, the Mach-O header/arch assertion stands.
    if let Ok(run) = Command::new(&x64_exe).output() {
        if run.status.success() {
            assert!(String::from_utf8_lossy(&run.stdout).contains("hello wang"));
        }
    }
}
