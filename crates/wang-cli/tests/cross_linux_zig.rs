//! Default pure-AOT and zero-preinstalled-toolchain Linux cross contract.
//!
//! Exercises the real `wang` binary with neither `--no-plugins` nor
//! `TARGET_CC`/`CC_*` set:
//! 1. Native `build-bin` defaults to pure AOT (`plugins off`).
//! 2. `--target linux` (musl) cross builds a static ELF via the bundled/auto
//!    zig cc bootstrap and executes on a matching Linux host.
//! 3. `--target x86_64-unknown-linux-gnu` (cross host) pins glibc symbol
//!    versions at or below GLIBC_2.39 (Ubuntu 24.04 LTS baseline).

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
        "wang-cross-linux-zig-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn wang_clean(root: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wang"));
    cmd.args(args)
        .current_dir(root)
        .env_remove("WANG_AOT_CC")
        .env_remove("TARGET_CC")
        .env_remove("CC_x86_64_unknown_linux_gnu")
        .env_remove("CC_x86_64_unknown_linux_musl")
        .env_remove("WANG_ZIG");
    cmd.output().unwrap()
}

fn assert_ok(out: &Output, label: &str) {
    assert!(
        out.status.success(),
        "{label} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn glibc_versions(bytes: &[u8]) -> Vec<(u32, u32)> {
    let text = String::from_utf8_lossy(bytes);
    let mut versions = Vec::new();
    let mut rest = text.as_ref();
    while let Some(idx) = rest.find("GLIBC_") {
        let tail = &rest[idx + 6..];
        let end = tail
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(tail.len());
        let token = &tail[..end];
        if let Some((major, minor)) = token.split_once('.') {
            if let (Ok(ma), Ok(mi)) = (major.parse::<u32>(), minor.parse::<u32>()) {
                versions.push((ma, mi));
            }
        }
        rest = &tail[end..];
    }
    versions
}

#[test]
fn default_build_bin_is_pure_aot_and_linux_cross_runs_without_target_cc() {
    let root = repo_root();
    let dir = scratch("default");
    let entry = root.join("examples/Hello.wang");

    let native_out_dir = dir.join("native");
    let native = wang_clean(
        &root,
        &[
            "build-bin",
            entry.to_str().unwrap(),
            "-o",
            native_out_dir.to_str().unwrap(),
        ],
    );
    assert_ok(&native, "native default build-bin");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&native.stdout),
        String::from_utf8_lossy(&native.stderr)
    );
    assert!(
        combined.contains("plugins off"),
        "default must be pure AOT:\n{combined}"
    );

    let musl_out_dir = dir.join("musl");
    let cross = wang_clean(
        &root,
        &[
            "build-bin",
            entry.to_str().unwrap(),
            "--target",
            "linux",
            "-o",
            musl_out_dir.to_str().unwrap(),
        ],
    );
    assert_ok(
        &cross,
        "cross build-bin --target linux (no TARGET_CC, no --no-plugins)",
    );
    let bin = musl_out_dir.join("Hello");
    let bytes = fs::read(&bin).unwrap();
    assert_eq!(&bytes[..4], b"\x7fELF", "linux target must emit ELF");

    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        let run = Command::new(&bin).output().unwrap();
        assert_eq!(
            run.status.code(),
            Some(0),
            "cross musl ELF must run on Linux host"
        );
        assert!(
            fs::metadata(&bin).unwrap().len() < 8 * 1024 * 1024,
            "stripped CLI size budget"
        );
    }
}

#[test]
fn cross_linux_gnu_pins_glibc_2_39_when_cross_host() {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        // Native-arch Linux host links with host cc (cross flag false); the
        // Ubuntu 24.04 baseline build path on native Linux is --target linux
        // or running on the 24.04 build host. Cross-host path tested below.
        return;
    }
    let root = repo_root();
    let dir = scratch("gnu239");
    let entry = root.join("examples/Hello.wang");
    let gnu_out_dir = dir.join("gnu");
    let out = wang_clean(
        &root,
        &[
            "build-bin",
            entry.to_str().unwrap(),
            "--target",
            "x86_64-unknown-linux-gnu",
            "-o",
            gnu_out_dir.to_str().unwrap(),
        ],
    );
    assert_ok(&out, "cross build-bin --target x86_64-unknown-linux-gnu");
    let bytes = fs::read(gnu_out_dir.join("Hello")).unwrap();
    assert_eq!(&bytes[..4], b"\x7fELF");
    let versions = glibc_versions(&bytes);
    assert!(
        versions
            .iter()
            .all(|&(ma, mi)| ma < 2 || (ma == 2 && mi <= 39)),
        "glibc symbol versions exceed 2.39: {versions:?}"
    );
}
