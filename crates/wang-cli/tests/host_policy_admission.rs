//! M7 host-policy admission through the real CLI archive load path. A host
//! project manifest's `[modules]` list narrows admission for a loaded archive;
//! a module the host did not allow fails preflight instead of running.

#[allow(dead_code)]
mod support;

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

struct Fixture(PathBuf);

impl Fixture {
    fn new(label: &str) -> Self {
        Self(support::exclusive_temp_dir(label))
    }

    fn host_dir(&self) -> PathBuf {
        self.0.join("host")
    }

    fn host_manifest(&self, allow: &[&str]) {
        let host = self.host_dir();
        fs::create_dir(&host).unwrap();
        let list = allow
            .iter()
            .map(|module| format!("'{module}'"))
            .collect::<Vec<_>>()
            .join(",");
        let manifest = format!(
            "[package]\nname='host-policy'\nversion='0.1.0'\nentry='main.wang'\n\
            [modules]\nallow=[{list}]\n"
        );
        fs::write(host.join("wang.toml"), manifest).unwrap();
    }

    fn pack_io_archive(&self) {
        // Pack in a sibling staging dir outside the host manifest's upward
        // discovery chain, so the build-time source policy stays open; the
        // host project manifest narrows admission only at run-time load.
        let pack_dir = self.0.join("stage");
        fs::create_dir(&pack_dir).unwrap();
        fs::write(
            pack_dir.join("input.wang"),
            "fn main() { Io.Println(\"x\"); }\n",
        )
        .unwrap();
        let packed = Command::new(env!("CARGO_BIN_EXE_wang"))
            .current_dir(&pack_dir)
            .args(["build-lib", "--format", "1", "input.wang", "-o", "../host/app.wanglib"])
            .output()
            .unwrap();
        assert!(packed.status.success(), "{}", String::from_utf8_lossy(&packed.stderr));
    }

    fn run(&self, watch: bool) -> std::process::Output {
        let home = self.0.join("wang-home");
        fs::create_dir(&home).unwrap();
        let mut args = vec!["run", "app.wanglib"];
        if watch {
            args.push("--watch");
        }
        Command::new(env!("CARGO_BIN_EXE_wang"))
            .current_dir(self.host_dir())
            .env("WANG_HOME", home)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cli_host_manifest_narrow_policy_rejects_archive_module() {
    let fixture = Fixture::new("host-policy-reject");
    fixture.host_manifest(&["Net"]);
    fixture.pack_io_archive();

    let output = fixture.run(true);
    assert!(!output.status.success(), "narrow host policy must refuse the archive");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("module Io"), "{stderr}");
    assert!(stderr.contains("E_MODULE_DENIED"), "{stderr}");
}

#[test]
fn cli_cold_host_manifest_narrow_policy_rejects_archive_module() {
    let fixture = Fixture::new("host-policy-cold-reject");
    fixture.host_manifest(&["Net"]);
    fixture.pack_io_archive();

    let output = fixture.run(false);
    assert!(!output.status.success(), "cold host policy must refuse the archive");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("module Io"), "{stderr}");
    assert!(stderr.contains("E_MODULE_DENIED"), "{stderr}");
}

#[test]
fn cli_cold_host_manifest_matching_policy_admits_archive() {
    let fixture = Fixture::new("host-policy-cold-admit");
    fixture.host_manifest(&["Io"]);
    fixture.pack_io_archive();

    let output = fixture.run(false);
    assert!(output.status.success(), "matching host policy must run the archive");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("x"), "{stdout}");
}
