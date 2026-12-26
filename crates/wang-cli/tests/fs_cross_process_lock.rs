//! Cross-process exclusive lock parity for `fs.lock_exclusive` / `Sys.FsLockExclusive`.
//! The first process holds the lease while a second process must observe
//! `AlreadyExists`; after unlock a new holder must succeed.

#[allow(dead_code)]
mod support;

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Output, Stdio};

const PROBE: &str = r#"
import fs;
import os;

fn main() {
    let mode = os.args().Get(0);
    if (mode == "hold") {
        let handle = fs.lock_exclusive("held.lock");
        Io.Println("locked");
        Time.SleepMs(1200);
        fs.unlock(handle);
        return;
    }
    if (mode == "try") {
        let result = Sys.FsLockExclusive("held.lock");
        if (!Json.AsBool(Json.Get(result, "ok"))) {
            Io.Println(Json.AsString(Json.Get(result, "kind")));
            return;
        }
        fs.unlock(Json.AsI64(Json.Get(result, "value")));
        Io.Println("acquired");
    }
}
"#;

fn run(args: &[&str], cwd: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(cwd)
        .env_remove("WANG_SANDBOX")
        .args(args)
        .output()
        .unwrap()
}

fn assert_cross_process(program: &Path, args: &[&str], cwd: &Path) {
    // Start the holder and wait until its lease is established.
    let mut holder = Command::new(program)
        .current_dir(cwd)
        .env_remove("WANG_SANDBOX")
        .args(args)
        .arg("hold")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut first = String::new();
    BufReader::new(holder.stdout.take().unwrap())
        .read_line(&mut first)
        .unwrap();
    assert_eq!(first, "locked\n", "holder did not acquire the lease");

    let denied = Command::new(program)
        .current_dir(cwd)
        .env_remove("WANG_SANDBOX")
        .args(args)
        .arg("try")
        .output()
        .unwrap();
    assert!(
        denied.status.success(),
        "contender failed: {:?}",
        String::from_utf8_lossy(&denied.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&denied.stdout), "AlreadyExists\n");

    let held = holder.wait().unwrap();
    assert!(held.success(), "holder exited with {:?}", held.code());

    let acquired = Command::new(program)
        .current_dir(cwd)
        .env_remove("WANG_SANDBOX")
        .args(args)
        .arg("try")
        .output()
        .unwrap();
    assert!(acquired.status.success());
    assert_eq!(String::from_utf8_lossy(&acquired.stdout), "acquired\n");
}

#[test]
fn posix_lock_conflicts_across_vm_processes_and_releases_on_unlock() {
    if cfg!(windows) {
        return;
    }
    let scratch = support::exclusive_temp_dir("fs-lock-cross-vm");
    fs::write(scratch.join("probe.wang"), PROBE).unwrap();
    assert_cross_process(
        Path::new(env!("CARGO_BIN_EXE_wang")),
        &["run", "probe.wang", "--"],
        &scratch,
    );
    let _ = fs::remove_dir_all(&scratch);
}

#[test]
fn posix_lock_conflicts_across_native_processes_and_releases_on_unlock() {
    if !cfg!(all(
        target_arch = "x86_64",
        any(windows, all(target_os = "linux", target_env = "musl"))
    )) {
        return;
    }
    let scratch = support::exclusive_temp_dir("fs-lock-cross-native");
    fs::write(scratch.join("probe.wang"), PROBE).unwrap();
    let built = run(
        &["build-bin", "probe.wang", "--backend", "native", "--no-plugins", "-o", "probe"],
        &scratch,
    );
    assert!(
        built.status.success(),
        "native build failed: {:?}",
        String::from_utf8_lossy(&built.stderr)
    );
    let exe = scratch
        .join("probe")
        .join(format!("probe{}", std::env::consts::EXE_SUFFIX));
    assert_cross_process(&exe, &[], &scratch);
    let _ = fs::remove_dir_all(&scratch);
}
