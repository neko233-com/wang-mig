#![cfg(all(target_os = "windows", target_arch = "x86_64"))]

#[allow(dead_code)]
mod support;

use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        for file in [
            "app/wang.toml", "app/main.wang", "app/wang.lock",
            "library/wang.toml", "library/custom-entry.wang", "library/wang.lock",
        ] {
            let _ = fs::remove_file(self.0.join(file));
        }
        for dir in ["app", "library"] {
            let _ = fs::remove_dir(self.0.join(dir));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

fn wang(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(root.join("app"))
        .env("WANG_HOME", root.join("unused-home"))
        .creation_flags(0x0800_0000)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn offline_get_checks_local_child_locks_without_writing_a_local_only_root_lock() {
    let owned = Scratch(support::exclusive_temp_dir("local-path-lock"));
    let root = &owned.0;
    let app = root.join("app");
    let lib = root.join("library");
    fs::create_dir(&app).unwrap();
    fs::create_dir(&lib).unwrap();

    let manifest = concat!(
        "[package]\nname = 'local-app'\nstable_id = 'test.app'\nentry = 'main.wang'\n",
        "[dependencies]\nlocal_alias = { path = '../library' }\n"
    );
    fs::write(app.join("wang.toml"), manifest).unwrap();
    fs::write(app.join("main.wang"), r#"
        import local_alias as shared;
        fn main() { Io.Println("local={shared.answer()}"); }
    "#).unwrap();
    fs::write(lib.join("wang.toml"),
        "[package]\nname = 'local-lib'\nstable_id = 'test.lib'\nentry = 'custom-entry.wang'\n").unwrap();
    fs::write(lib.join("custom-entry.wang"),
        r#"@WangSymbol(id = "answer") pub fn answer() -> int { return 42; }"#).unwrap();

    let lock = app.join("wang.lock");
    let child_lock = lib.join("wang.lock");
    let before = b"# keep this checked-in lock exactly as written\r\nversion = 1\r\n";
    let versions = [&["get", "."][..], &["get", ".", "--update"][..]];
    for args in versions {
        let fresh = wang(root, args);
        assert!(fresh.status.success(), "{args:?}: {fresh:?}");
        assert!(String::from_utf8_lossy(&fresh.stdout).starts_with("resolved 1 package(s)\n"));
        assert!(!lock.exists(), "{args:?} created a pure-path lock");
    }
    let healthy = wang(root, &["check", ".", "--error-format", "json"]);
    assert!(healthy.status.success() && healthy.stderr.is_empty(), "{healthy:?}");
    let run = wang(root, &["run", "."]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"local=42\n");

    // A path override wins even when the declaration carries Git metadata.
    // The Git alternative is a nonexistent local path, never a network URL.
    fs::write(app.join("wang.toml"), manifest.replace(
        "path = '../library'", "git = '../unused-local-git', tag = 'unused', path = '../library'",
    )).unwrap();
    let override_get = wang(root, &["get", "."]);
    assert!(override_get.status.success(), "{override_get:?}");
    assert!(!lock.exists(), "a path override is not a Git edge");
    fs::write(app.join("wang.toml"), manifest).unwrap();

    let incompatible = b"version = 4\n";
    fs::write(&child_lock, incompatible).unwrap();
    let bad_check = wang(root, &["check", ".", "--error-format", "json"]);
    assert_eq!(bad_check.status.code(), Some(1), "{bad_check:?}");
    let diag: serde_json::Value = serde_json::from_slice(&bad_check.stderr).unwrap();
    let message = diag["message"].as_str().unwrap();
    assert!(message.contains("unsupported dependency lock version 4")
        && message.contains("library") && message.contains("wang.lock"), "{diag}");
    for args in versions {
        let missing = wang(root, args);
        assert_eq!(missing.status.code(), Some(1), "{args:?}: {missing:?}");
        assert!(missing.stdout.is_empty() && String::from_utf8_lossy(&missing.stderr).contains(message));
        assert!(!lock.exists(), "{args:?} created a lock after a child failure");
    }
    fs::write(&lock, before).unwrap();
    for args in versions {
        let invalid = wang(root, args);
        assert_eq!(invalid.status.code(), Some(1), "{args:?}: {invalid:?}");
        assert!(invalid.stdout.is_empty() && String::from_utf8_lossy(&invalid.stderr).contains(message));
        assert_eq!(fs::read(&lock).unwrap(), before);
        assert_eq!(fs::read(&child_lock).unwrap(), incompatible);
    }

    let fixed = b"# child package lock\nversion = 1\n";
    fs::write(&child_lock, fixed).unwrap();
    for args in versions {
        let recovered = wang(root, args);
        assert!(recovered.status.success(), "{args:?}: {recovered:?}");
        assert_eq!(fs::read(&lock).unwrap(), before);
        assert_eq!(fs::read(&child_lock).unwrap(), fixed);
    }
    let run = wang(root, &["run", "."]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"local=42\n");

    let stable = wang(root, &["stable-symbols", ".", "--json"]);
    assert_eq!(stable.status.code(), Some(1), "{stable:?}");
    let doc: serde_json::Value = serde_json::from_slice(&stable.stdout).unwrap();
    assert_eq!(doc["diagnostics"][0]["code"], "E_STABLE_SYMBOL");
    assert!(doc["diagnostics"][0]["message"].as_str().unwrap().contains("path dependency has no immutable Git lock identity"));
    assert!(!root.join("unused-home").exists(), "pure path graph created a package cache");
}
