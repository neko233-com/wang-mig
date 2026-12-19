//! `build-lib --format 1|2` wiring: format 1 keeps the existing source archive,
//! format 2 writes a decodable wanglib/2 hybrid image with a lowering summary.

#[allow(dead_code)]
mod support;

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use wang_core::hybrid::Lib2Image;
use wang_core::wanglib::ArchiveTarget;

const CLI: &str = env!("CARGO_BIN_EXE_wang");

const SOURCE: &str = "\
pub fn add(a: int, b: int) -> int { return a + b; }\n\
fn main() { let _ = add(1, 2); }\n";

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let root = support::exclusive_temp_dir(label);
        fs::write(root.join("main.wang"), SOURCE).unwrap();
        Self(root)
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        let mut command = Command::new(CLI);
        command
            .current_dir(&self.0)
            .env("WANG_HOME", self.0.join("wang-home"))
            .stdin(Stdio::null())
            .args(args);
        command.output().unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        for file in ["main.wang", "lib1.wanglib", "lib2.wanglib", "android.wanglib"] {
            let _ = fs::remove_file(self.0.join(file));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

#[test]
fn format_two_writes_decodable_hybrid_image() {
    let scratch = Scratch::new("lib2-format");
    let out = scratch.run(&["build-lib", "main.wang", "--format", "2", "-o", "lib2.wanglib"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let bytes = fs::read(scratch.0.join("lib2.wanglib")).unwrap();
    assert_eq!(&bytes[..8], b"WANGLIB\x02", "wanglib/2 magic");
    let image = Lib2Image::decode(&bytes).expect("decodable wanglib/2");
    assert_eq!(image.target, ArchiveTarget::Server);
    assert!(!image.code.methods.is_empty(), "lowered methods present");

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("lowered:"), "{stdout}");
    assert!(stdout.contains("aot-only:"), "{stdout}");
    assert!(stdout.contains("skipped:"), "{stdout}");
}

#[test]
fn format_two_accepts_mobile_target() {
    let scratch = Scratch::new("lib2-android");
    let out = scratch.run(&[
        "build-lib", "main.wang", "--format", "2", "--target", "android", "-o", "android.wanglib",
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let bytes = fs::read(scratch.0.join("android.wanglib")).unwrap();
    let image = Lib2Image::decode(&bytes).expect("decodable wanglib/2");
    assert_eq!(image.target, ArchiveTarget::Android);
}

#[test]
fn format_one_keeps_source_archive() {
    let scratch = Scratch::new("lib1-format");
    let out = scratch.run(&["build-lib", "main.wang", "--format", "1", "-o", "lib1.wanglib"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let bytes = fs::read(scratch.0.join("lib1.wanglib")).unwrap();
    assert_eq!(&bytes[..8], b"WANGLIB\x01", "source archive magic");
}

#[test]
fn default_format_is_source_archive() {
    let scratch = Scratch::new("lib1-default");
    let out = scratch.run(&["build-lib", "main.wang", "-o", "lib1.wanglib"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let bytes = fs::read(scratch.0.join("lib1.wanglib")).unwrap();
    assert_eq!(&bytes[..8], b"WANGLIB\x01", "default must stay format 1");
}

#[test]
fn rejects_unknown_format() {
    let scratch = Scratch::new("lib2-bad-format");
    let out = scratch.run(&["build-lib", "main.wang", "--format", "3"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("use 1 or 2"), "{stderr}");
}
