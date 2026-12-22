//! `build-lib` and `build --mode lib` emit only the final WBC Hybrid
//! AOT/WangLib container (`WANGWBC1`, `wanglib/1`). The old public
//! `--format 1|2` selection is gone and rejected as an unknown flag.

#[allow(dead_code)]
mod support;

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use wang_core::hybrid::{Lib2Image, WBC_MAGIC};
use wang_core::wanglib::ArchiveTarget;

const CLI: &str = env!("CARGO_BIN_EXE_wang");

const SOURCE: &str = "\
pub fn add(a: int, b: int) -> int { return a + b; }\n\
fn main() { let _ = add(1, 2); }\n";

const LIB_SOURCE: &str = "pub fn add(a: int, b: int) -> int { return a + b; }\n";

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
            "rejected.wanglib",
            "rejected.pack.json",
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

fn assert_wbc(bytes: &[u8], target: ArchiveTarget) -> Lib2Image {
    assert_eq!(&bytes[..8], WBC_MAGIC.as_slice(), "WANGWBC1 magic");
    let image = Lib2Image::decode(bytes).expect("decodable WBC wanglib/1 image");
    assert_eq!(image.target, target);
    image
}

#[test]
fn default_build_lib_writes_decodable_wbc_image() {
    let scratch = Scratch::new("lib2-default");
    let out = scratch.run(&["build-lib", "main.wang", "-o", "lib2.wanglib"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("deprecated"));

    let bytes = fs::read(scratch.0.join("lib2.wanglib")).unwrap();
    let image = assert_wbc(&bytes, ArchiveTarget::Server);
    assert!(!image.code.methods.is_empty(), "lowered methods present");

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("lowered:"), "{stdout}");
    assert!(stdout.contains("aot-only:"), "{stdout}");
    assert!(stdout.contains("skipped:"), "{stdout}");
}

#[test]
fn mobile_release_requires_complete_wbc_lowering() {
    let scratch = Scratch::new("lib2-android-reject");
    let out = scratch.run(&[
        "build-lib", "main.wang", "--target", "android", "-o", "android.wanglib",
    ]);
    assert!(!out.status.success(), "incomplete mixed source must fail strict mobile release");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("E_WBC_INCOMPLETE"), "{stderr}");
    assert!(!scratch.0.join("android.wanglib").exists());
    assert!(!scratch.0.join("android.pack.json").exists());
}

#[test]
fn mobile_release_accepts_complete_wbc_lowering() {
    let scratch = Scratch::new("lib2-android-accept");
    fs::write(scratch.0.join("main.wang"), LIB_SOURCE).unwrap();
    let out = scratch.run(&[
        "build-lib", "main.wang", "--target", "android", "-o", "android.wanglib",
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let bytes = fs::read(scratch.0.join("android.wanglib")).unwrap();
    let image = assert_wbc(&bytes, ArchiveTarget::Android);
    assert!(!image.code.methods.is_empty());
    let sidecar = fs::read(scratch.0.join("android.pack.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&sidecar).unwrap();
    assert_eq!(doc["target"], "wanglib-android");
    assert_eq!(doc["archive_format"], 1);
    assert_eq!(doc["execution"]["wbc_complete"], true);
}

#[test]
fn build_command_lib_mode_defaults_to_wbc_image() {
    let scratch = Scratch::new("build-lib2-default");
    let out = scratch.run(&[
        "build", "main.wang", "--target", "native", "--mode", "lib", "-o", "b.wanglib",
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let bytes = fs::read(scratch.0.join("b.wanglib")).unwrap();
    assert_wbc(&bytes, ArchiveTarget::Server);
    let sidecar = fs::read(scratch.0.join("b.pack.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&sidecar).expect("pack.json is valid JSON");
    assert_eq!(doc["archive_format"], 1);
    assert_eq!(doc["archive"], "wanglib/1");
    assert_eq!(doc["runtime"], "wbc/1");
    assert_eq!(doc["target"], "wanglib-server");
    assert_eq!(doc["mode"], "lib");
}

#[test]
fn build_lib_server_target_writes_wbc_image() {
    let scratch = Scratch::new("lib2-server");
    let out = scratch.run(&[
        "build-lib", "main.wang", "--target", "server", "-o", "server.wanglib",
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let bytes = fs::read(scratch.0.join("server.wanglib")).unwrap();
    assert_wbc(&bytes, ArchiveTarget::Server);
}

#[test]
fn build_lib_writes_compatible_pack_json_sidecar() {
    let scratch = Scratch::new("lib2-sidecar");
    let out = scratch.run(&["build-lib", "main.wang", "-o", "lib2.wanglib"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let bytes = fs::read(scratch.0.join("lib2.wanglib")).unwrap();
    let sidecar = fs::read(scratch.0.join("lib2.pack.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&sidecar).expect("pack.json is valid JSON");

    assert_eq!(doc["format"], "wang-pack/1");
    assert!(doc["package"].is_string());
    assert_eq!(doc["mode"], "lib");
    assert_eq!(doc["target"], "wanglib-server");
    assert!(doc["source_files"].is_number());
    assert!(doc["entry_module"].is_number());

    assert_eq!(doc["archive_format"], 1);
    assert_eq!(doc["archive"], "wanglib/1");
    assert_eq!(doc["runtime"], "wbc/1");
    assert_eq!(doc["execution"]["requested"], "hybrid-aot-wbc");
    assert_eq!(doc["execution"]["wbc_complete"], false);
    assert_eq!(doc["execution"]["wbc_methods"], 1);
    assert_eq!(doc["image"]["sha256"], sha256_hex(&bytes));
    assert_eq!(doc["image"]["bytes"], bytes.len());
    let stats = &doc["stats"];
    assert!(stats["lowered"].is_number());
    assert!(stats["aot_only"].is_number());
    assert!(stats["skipped"].is_number());
}

#[test]
fn build_lib_provenance_is_recorded_in_sidecar() {
    let scratch = Scratch::new("lib2-provenance");
    let out = scratch.run(&[
        "build-lib", "main.wang", "--provenance", "-o", "prov.wanglib",
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let bytes = fs::read(scratch.0.join("prov.wanglib")).unwrap();
    assert_wbc(&bytes, ArchiveTarget::Server);
    let sidecar = fs::read(scratch.0.join("prov.pack.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&sidecar).expect("pack.json is valid JSON");

    let provenance = &doc["provenance"];
    assert!(provenance.is_object(), "provenance block recorded for WBC");
    assert_eq!(provenance["target"], "server");
    assert_eq!(provenance["image_sha256"], sha256_hex(&bytes));
    let sources = provenance["sources"].as_array().expect("source claims listed");
    assert!(!sources.is_empty());
    let claim = &sources[0];
    assert!(claim["module"].is_string());
    assert!(claim["source_sha256"].is_string());
}

#[test]
fn format_flag_is_rejected_everywhere() {
    let scratch = Scratch::new("lib-format-removed");
    let commands = [
        vec!["build-lib", "main.wang", "--format", "1", "-o", "rejected.wanglib"],
        vec!["build-lib", "main.wang", "--format", "2", "-o", "rejected.wanglib"],
        vec!["build-lib", "main.wang", "--format", "3", "-o", "rejected.wanglib"],
        vec![
            "build", "main.wang", "--target", "native", "--mode", "lib", "--format", "1",
            "-o", "rejected.wanglib",
        ],
        vec![
            "build", "main.wang", "--target", "native", "--mode", "lib", "--format", "2",
            "-o", "rejected.wanglib",
        ],
        vec!["build", "main.wang", "--target", "native", "--mode", "server", "--format", "2"],
        vec!["build", "main.wang", "--target", "native", "--mode", "app", "--format", "2"],
    ];
    for args in commands {
        let out = scratch.run(&args);
        assert!(!out.status.success(), "{args:?} must reject removed --format");
        assert!(out.stdout.is_empty(), "{args:?}: {:?}", out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("--format"), "{args:?}: {stderr}");
        assert!(
            stderr.contains("unexpected argument") || stderr.contains("error:"),
            "{args:?}: {stderr}"
        );
        assert!(!scratch.0.join("rejected.wanglib").exists(), "{args:?}");
        assert!(!scratch.0.join("rejected.pack.json").exists(), "{args:?}");
    }
}

#[test]
fn help_does_not_advertise_format_selection() {
    for command in ["build-lib", "build"] {
        let out = Command::new(CLI).args([command, "--help"]).output().unwrap();
        assert!(out.status.success(), "{command}: {out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(!stdout.contains("--format"), "{command} help still advertises --format: {stdout}");
        assert!(!stdout.contains("Format 1"), "{command} help still advertises legacy source archives: {stdout}");
    }
}

#[test]
fn build_bin_vm_bundle_embeds_wbc_payload_and_runs_it() {
    let scratch = Scratch::new("bin-wbc-payload");
    fs::write(
        scratch.0.join("main.wang"),
        "fn main() { Io.Println(\"stdlib ok\"); }\n",
    ).unwrap();
    let out = scratch.run(&["build-bin", "main.wang", "--backend", "vm", "-o", "out"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let exe = scratch.0.join("out").join(format!("main{}", std::env::consts::EXE_SUFFIX));
    let bytes = fs::read(&exe).unwrap();
    // Bundle trailer: payload length (u64 LE) + WANGBIN magic.
    let trailer = 8 + 16;
    let len_start = bytes.len() - trailer;
    let mut length_bytes = [0u8; 8];
    length_bytes.copy_from_slice(&bytes[len_start..len_start + 8]);
    let payload_len = u64::from_le_bytes(length_bytes) as usize;
    let payload_start = len_start - payload_len;
    let payload = &bytes[payload_start..len_start];
    assert_eq!(&payload[..8], WBC_MAGIC.as_slice(), "VM bundle must embed WBC");

    let run = std::process::Command::new(&exe).output().unwrap();
    assert!(run.status.success(), "{:?}", run);
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "stdlib ok");
}

#[test]
fn run_wbc_executable_archive_executes_main_export() {
    use wang_core::driver::{build_sources, Build};
    use wang_core::hybrid::build::build_wbc_executable;
    use wang_core::wanglib::ArchiveTarget;

    let scratch = Scratch::new("run-wbc-archive");
    let source = "pub fn answer() -> int { return 42; }\nfn main() { Io.Println(\"wbc archive ok\"); }\n";
    let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let build = Build::from_checked(project, scratch.0.clone(), "demo", "0.0.0");
    let (_image, bytes, report) = build_wbc_executable(&build, ArchiveTarget::Server).unwrap();
    assert!(report.aot_only.is_empty(), "{report:?}");
    fs::write(scratch.0.join("app.wanglib"), &bytes).unwrap();

    let out = scratch.run(&["run", "app.wanglib"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "wbc archive ok");
}
