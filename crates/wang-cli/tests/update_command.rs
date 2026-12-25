#![cfg(unix)]

use flate2::write::GzEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

fn temp_root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wang-update-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn host_target() -> &'static str {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "aarch64-apple-darwin"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "x86_64-apple-darwin"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "x86_64-unknown-linux-musl"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "aarch64-unknown-linux-musl"
    } else {
        "unsupported"
    }
}

fn tar_header(name: &str, size: usize) -> [u8; 512] {
    let mut header = [0u8; 512];
    header[..name.len()].copy_from_slice(name.as_bytes());
    header[100..108].copy_from_slice(b"0000755\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    let size_octal = format!("{size:011o}\0");
    header[124..136].copy_from_slice(size_octal.as_bytes());
    header[136..148].copy_from_slice(b"00000000000\0");
    header[148..156].copy_from_slice(b"        ");
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    let sum: u32 = header.iter().map(|b| *b as u32).sum();
    let checksum = format!("{sum:06o}\0 ");
    header[148..156].copy_from_slice(checksum.as_bytes());
    header
}

fn host_lib_name() -> &'static str {
    if cfg!(target_os = "macos") { "libwang_host.dylib" } else { "libwang_host.so" }
}

fn release_tar_gz(wang: &[u8], host_lib: &[u8]) -> Vec<u8> {
    let mut tar = Vec::new();
    for (name, data) in [( "wang", wang ), (host_lib_name(), host_lib)] {
        tar.extend_from_slice(&tar_header(name, data.len()));
        tar.extend_from_slice(data);
        let pad = (512 - data.len() % 512) % 512;
        tar.extend(std::iter::repeat(0u8).take(pad));
    }
    tar.extend(std::iter::repeat(0u8).take(1024));
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&tar).unwrap();
    encoder.finish().unwrap()
}

fn write_release(root: &Path, version: &str, wang: &[u8], host_lib: &[u8]) -> String {
    let version = version.trim_start_matches('v');
    let dir = root.join(format!("v{version}"));
    fs::create_dir_all(&dir).unwrap();
    let asset_name = format!("wang-{version}-{}.tar.gz", host_target());
    let archive = release_tar_gz(wang, host_lib);
    fs::write(dir.join(&asset_name), &archive).unwrap();
    let digest = Sha256::digest(&archive)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    fs::write(dir.join("SHA256SUMS"), format!("{digest}  {asset_name}\n")).unwrap();
    asset_name
}

fn make_install(root: &Path, version: &str, content: &str) {
    let dir = root.join("versions").join(format!("v{version}"));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("wang"), content).unwrap();
    let current = root.join("current");
    let _ = fs::remove_file(&current);
    std::os::unix::fs::symlink(&dir, current).unwrap();
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_wang"))
        .args(args)
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn current_target(root: &Path) -> String {
    fs::read_link(root.join("current"))
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
}

#[test]
fn update_installs_verified_source_release_and_switches_atomically() {
    let root = temp_root("install");
    let prefix = root.join("prefix");
    let source = root.join("source");
    make_install(&prefix, "1.0.0", "old");
    let version = "1.2.0";
    let asset = write_release(&source, version, b"new-binary", b"new-host");
    fs::write(source.join("latest"), "v1.2.0\n").unwrap();
    let output = run(&[
        "update",
        "--prefix",
        prefix.to_str().unwrap(),
        "--source-dir",
        source.to_str().unwrap(),
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(text(&output.stdout).contains("updated to v1.2.0"));
    assert_eq!(fs::read(prefix.join("versions/v1.2.0/wang")).unwrap(), b"new-binary");
    assert_eq!(fs::read(prefix.join(format!("versions/v1.2.0/{}", host_lib_name()))).unwrap(), b"new-host");
    assert_eq!(current_target(&prefix), "v1.2.0");
    assert_eq!(fs::read(prefix.join("current/wang")).unwrap(), b"new-binary");

    // Listing marks the active version.
    let list = run(&["update", "--prefix", prefix.to_str().unwrap(), "--list"]);
    assert!(list.status.success(), "{}", text(&list.stderr));
    let list_text = text(&list.stdout);
    assert!(list_text.contains("* v1.2.0"), "{list_text}");
    assert!(list_text.contains("  v1.0.0"), "{list_text}");

    // Explicit switch to an already installed version needs no release source.
    let switch = run(&[
        "update",
        "--prefix",
        prefix.to_str().unwrap(),
        "--version",
        "v1.0.0",
    ]);
    assert!(switch.status.success(), "{}", text(&switch.stderr));
    assert_eq!(current_target(&prefix), "v1.0.0");
    let _ = fs::remove_dir_all(&root);
    let _ = asset;
}

#[test]
fn update_rejects_bad_checksum_and_preserves_current() {
    let root = temp_root("checksum");
    let prefix = root.join("prefix");
    let source = root.join("source");
    make_install(&prefix, "1.0.0", "old");
    write_release(&source, "1.2.0", b"good", b"host");
    fs::write(source.join("latest"), "v1.2.0\n").unwrap();
    let dir = source.join("v1.3.0");
    fs::create_dir_all(&dir).unwrap();
    let asset_name = format!("wang-1.3.0-{}.tar.gz", host_target());
    fs::write(dir.join(&asset_name), release_tar_gz(b"bad", b"host")).unwrap();
    fs::write(
        dir.join("SHA256SUMS"),
        format!("{}  {asset_name}\n", "0".repeat(64)),
    )
    .unwrap();
    fs::write(source.join("latest"), "v1.3.0\n").unwrap();
    let output = run(&[
        "update",
        "--prefix",
        prefix.to_str().unwrap(),
        "--source-dir",
        source.to_str().unwrap(),
    ]);
    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("SHA256 mismatch"), "{}", text(&output.stderr));
    assert_eq!(current_target(&prefix), "v1.0.0");
    assert!(!prefix.join("versions/v1.3.0").exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn rollback_switches_versions_and_rejects_unknown_or_unsafe_links() {
    let root = temp_root("rollback");
    let prefix = root.join("prefix");
    let versions = prefix.join("versions");
    for (version, content) in [("0.9.0", "old"), ("1.0.0", "current"), ("1.2.0", "new")] {
        let dir = versions.join(format!("v{version}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("wang"), content).unwrap();
    }
    let current = prefix.join("current");
    std::os::unix::fs::symlink(versions.join("v1.0.0"), &current).unwrap();

    let target = run(&[
        "update",
        "--prefix",
        prefix.to_str().unwrap(),
        "--rollback",
        "v0.9.0",
    ]);
    assert!(target.status.success(), "{}", text(&target.stderr));
    assert_eq!(current_target(&prefix), "v0.9.0");

    let previous = run(&["update", "--prefix", prefix.to_str().unwrap(), "--rollback"]);
    assert!(previous.status.success(), "{}", text(&previous.stderr));
    assert_eq!(current_target(&prefix), "v1.2.0");

    let missing = run(&[
        "update",
        "--prefix",
        prefix.to_str().unwrap(),
        "--rollback",
        "v9.9.9",
    ]);
    assert!(!missing.status.success());
    assert!(text(&missing.stderr).contains("not installed"));
    assert_eq!(current_target(&prefix), "v1.2.0");

    let bad_version = run(&[
        "update",
        "--prefix",
        prefix.to_str().unwrap(),
        "--rollback",
        "../escape",
    ]);
    assert!(!bad_version.status.success());
    assert!(text(&bad_version.stderr).contains("invalid Wang version"));

    // Refuse replacing a real directory that is not a managed current link.
    fs::remove_file(&current).unwrap();
    fs::create_dir_all(&current).unwrap();
    fs::write(current.join("keep.txt"), "keep").unwrap();
    let refused = run(&[
        "update",
        "--prefix",
        prefix.to_str().unwrap(),
        "--rollback",
        "v1.0.0",
    ]);
    assert!(!refused.status.success());
    assert!(text(&refused.stderr).contains("refusing to replace non-symlink"));
    assert!(current.join("keep.txt").is_file());
    let _ = fs::remove_dir_all(&root);
}
