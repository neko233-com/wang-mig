//! `build-lib --format 1|2` wiring: format 2 is the default wanglib/2 hybrid
//! image; format 1 remains as a deprecated legacy source archive.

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
        for file in [
            "main.wang",
            "lib1.wanglib",
            "lib1.pack.json",
            "lib2.wanglib",
            "lib2.pack.json",
            "android.wanglib",
            "android.pack.json",
            "server.wanglib",
            "server.pack.json",
            "prov.wanglib",
            "prov.pack.json",
            "b.wanglib",
            "b.pack.json",
        ] {
            let _ = fs::remove_file(self.0.join(file));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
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
    assert!(image.vm_archive.is_some(), "mobile format2 must carry a runnable VM payload");
}

#[test]
fn format_two_embeds_and_runs_vm_archive() {
    let scratch = Scratch::new("lib2-vm-run");
    let build = scratch.run(&["build-lib", "main.wang", "--format", "2", "-o", "lib2.wanglib"]);
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));

    let bytes = fs::read(scratch.0.join("lib2.wanglib")).unwrap();
    let image = Lib2Image::decode(&bytes).expect("decodable wanglib/2");
    let vm_archive = image.vm_archive.expect("runnable VM payload");
    assert_eq!(&vm_archive[..8], b"WANGLIB\x01");

    let run = scratch.run(&["run", "lib2.wanglib"]);
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
}

#[test]
fn format_one_keeps_source_archive_with_deprecation_warning() {
    let scratch = Scratch::new("lib1-format");
    let out = scratch.run(&["build-lib", "main.wang", "--format", "1", "-o", "lib1.wanglib"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let bytes = fs::read(scratch.0.join("lib1.wanglib")).unwrap();
    assert_eq!(&bytes[..8], b"WANGLIB\x01", "source archive magic");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("deprecated"), "{stderr}");
    assert!(stderr.contains("--format 2"), "{stderr}");
}

#[test]
fn default_format_is_wanglib2() {
    let scratch = Scratch::new("lib2-default");
    let out = scratch.run(&["build-lib", "main.wang", "-o", "lib1.wanglib"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let bytes = fs::read(scratch.0.join("lib1.wanglib")).unwrap();
    assert_eq!(&bytes[..8], b"WANGLIB\x02", "default must be wanglib/2");
    let image = Lib2Image::decode(&bytes).expect("decodable wanglib/2");
    assert!(!image.code.methods.is_empty(), "lowered methods present");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("lowered:"), "{stdout}");
}

#[test]
fn build_mode_lib_default_format_is_wanglib2() {
    let scratch = Scratch::new("build-lib2-default");
    let out = scratch.run(&[
        "build", "main.wang", "--target", "native", "--mode", "lib", "-o", "b.wanglib",
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let bytes = fs::read(scratch.0.join("b.wanglib")).unwrap();
    assert_eq!(&bytes[..8], b"WANGLIB\x02", "default must be wanglib/2");
    let sidecar = fs::read(scratch.0.join("b.pack.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&sidecar).expect("pack.json is valid JSON");
    assert_eq!(doc["archive_format"], 2);
}

#[test]
fn rejects_unknown_format() {
    let scratch = Scratch::new("lib2-bad-format");
    let out = scratch.run(&["build-lib", "main.wang", "--format", "3"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("use 1 or 2"), "{stderr}");
}

#[test]
fn format_two_server_target_writes_hybrid_image() {
    let scratch = Scratch::new("lib2-server");
    let out = scratch.run(&[
        "build-lib", "main.wang", "--target", "server", "--format", "2", "-o", "server.wanglib",
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let bytes = fs::read(scratch.0.join("server.wanglib")).unwrap();
    assert_eq!(&bytes[..8], b"WANGLIB\x02", "wanglib/2 magic");
    let image = Lib2Image::decode(&bytes).expect("decodable wanglib/2");
    assert_eq!(image.target, ArchiveTarget::Server);
}

#[test]
fn format_two_writes_compatible_pack_json_sidecar() {
    let scratch = Scratch::new("lib2-sidecar");
    let out = scratch.run(&["build-lib", "main.wang", "--format", "2", "-o", "lib2.wanglib"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let bytes = fs::read(scratch.0.join("lib2.wanglib")).unwrap();
    let sidecar = fs::read(scratch.0.join("lib2.pack.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&sidecar).expect("pack.json is valid JSON");

    // Format-1 readers keep their known fields; hybrid-only metadata is added alongside.
    assert_eq!(doc["format"], "wang-pack/1");
    assert!(doc["package"].is_string());
    assert_eq!(doc["mode"], "lib");
    assert_eq!(doc["target"], "wanglib-server");
    assert!(doc["source_files"].is_number());
    assert!(doc["entry_module"].is_number());

    assert_eq!(doc["archive_format"], 2);
    assert_eq!(doc["archive"], "wanglib/2");
    assert_eq!(doc["image"]["sha256"], sha256_hex(&bytes));
    assert_eq!(doc["image"]["bytes"], bytes.len());
    let stats = &doc["stats"];
    assert!(stats["lowered"].is_number());
    assert!(stats["aot_only"].is_number());
    assert!(stats["skipped"].is_number());
}

#[test]
fn format_one_sidecar_stays_wang_pack_one() {
    let scratch = Scratch::new("lib1-sidecar");
    let out = scratch.run(&["build-lib", "main.wang", "--format", "1", "-o", "lib1.wanglib"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let sidecar = fs::read(scratch.0.join("lib1.pack.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&sidecar).expect("pack.json is valid JSON");
    assert_eq!(doc["format"], "wang-pack/1");
    assert!(doc["archive_format"].is_null(), "format 1 must not carry archive_format 2");
}

#[test]
fn build_command_lib_format_two_writes_hybrid_image() {
    let scratch = Scratch::new("build-lib2");
    let out = scratch.run(&[
        "build", "main.wang", "--target", "native", "--mode", "lib", "--format", "2", "-o", "b.wanglib",
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let bytes = fs::read(scratch.0.join("b.wanglib")).unwrap();
    assert_eq!(&bytes[..8], b"WANGLIB\x02", "wanglib/2 magic");
    let image = Lib2Image::decode(&bytes).expect("decodable wanglib/2");
    assert_eq!(image.target, ArchiveTarget::Server);

    let sidecar = fs::read(scratch.0.join("b.pack.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&sidecar).expect("pack.json is valid JSON");
    assert_eq!(doc["archive_format"], 2);
    assert_eq!(doc["image"]["sha256"], sha256_hex(&bytes));
}

#[test]
fn build_command_rejects_unknown_format_in_lib_mode() {
    let scratch = Scratch::new("build-bad-format");
    let out = scratch.run(&[
        "build", "main.wang", "--target", "native", "--mode", "lib", "--format", "3",
    ]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("use 1 or 2"), "{stderr}");
}

#[test]
fn build_command_rejects_format_two_on_binary_modes() {
    let scratch = Scratch::new("build-format2-bin");
    for mode in ["server", "app"] {
        let out = scratch.run(&[
            "build", "main.wang", "--target", "native", "--mode", mode, "--format", "2",
        ]);
        assert!(!out.status.success(), "mode {mode} must reject --format 2");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("--format 2 requires --mode lib"), "{stderr}");
    }
}

#[test]
fn format_two_provenance_is_recorded_in_sidecar() {
    let scratch = Scratch::new("lib2-provenance");
    let out = scratch.run(&[
        "build-lib", "main.wang", "--format", "2", "--provenance", "-o", "prov.wanglib",
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let bytes = fs::read(scratch.0.join("prov.wanglib")).unwrap();
    let sidecar = fs::read(scratch.0.join("prov.pack.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&sidecar).expect("pack.json is valid JSON");

    let provenance = &doc["provenance"];
    assert!(provenance.is_object(), "provenance block recorded for format 2");
    assert_eq!(provenance["target"], "server");
    assert_eq!(provenance["image_sha256"], sha256_hex(&bytes));
    let sources = provenance["sources"].as_array().expect("source claims listed");
    assert!(!sources.is_empty());
    let claim = &sources[0];
    assert!(claim["module"].is_string());
    assert!(claim["source_sha256"].is_string());
}
