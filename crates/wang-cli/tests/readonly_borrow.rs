use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Site(PathBuf);
impl Site {
    fn make() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..32 {
            let path = std::env::temp_dir().join(format!(
                "wang-readonly-borrow-{}-{}",
                std::process::id(),
                ID.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => {
                    fs::create_dir(path.join("vendor")).unwrap();
                    return Self(path);
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => panic!("create borrow fixture: {err}"),
            }
        }
        panic!("could not create borrow fixture");
    }
    fn put(&self, path: &str, text: &str) {
        fs::write(self.0.join(path), text).unwrap();
    }
    fn check(&self, strict: bool) -> (bool, Value) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_wang"));
        cmd.current_dir(&self.0).args(["check", ".", "--json"]);
        if strict {
            cmd.arg("--ownership");
        } else {
            cmd.arg("--no-ownership");
        }
        let out = cmd.output().unwrap();
        assert!(out.stderr.is_empty(), "{out:?}");
        (
            out.status.success(),
            serde_json::from_slice(&out.stdout).unwrap(),
        )
    }
}
impl Drop for Site {
    fn drop(&mut self) {
        for named in [
            "wang.toml",
            "wang.lock",
            "main.wang",
            "same.wang",
            "vendor/wang.toml",
            "vendor/main.wang",
        ] {
            let _ = fs::remove_file(self.0.join(named));
        }
        let _ = fs::remove_dir(self.0.join("vendor"));
        let _ = fs::remove_dir(&self.0);
    }
}

#[test]
fn unused_own_functions_and_imported_package_mutators_are_not_blamed() {
    let s = Site::make();
    s.put(
        "wang.toml",
        r#"
[package]
name = "demo"
version = "1.0.0"
entry = "main.wang"
[dependencies]
vendor = { path = "vendor" }
"#,
    );
    s.put(
        "vendor/wang.toml",
        r#"
[package]
name = "vendor"
version = "1.0.0"
entry = "main.wang"
"#,
    );
    s.put(
        "vendor/main.wang",
        r#"
pub class Cell {
    value:int32;
    fn Set(v:int32) { self.value = v; }
}
pub fn Change(c:Cell) { c.value = 21; }
"#,
    );
    s.put(
        "same.wang",
        r#"
pub class Local { value:int32; }
pub fn LocalWrite(c:Local) { c.value = 29; }
"#,
    );
    s.put(
        "main.wang",
        r#"
import vendor;
import binary;
import "same.wang" as own;
fn never_called(c:vendor.Cell) { c.value = 30; }
fn main() {
    let cell = new vendor.Cell {value:0};
    vendor.Change(cell);
    cell.Set(42);
}
"#,
    );
    let (passed, doc) = s.check(true);
    assert!(passed, "{doc}");
    s.put(
        "main.wang",
        r#"
import vendor;
import "same.wang" as own;
fn main() { let local = new own.Local {value:1}; own.LocalWrite(local); }
"#,
    );
    assert!(s.check(false).0);
    let (passed, doc) = s.check(true);
    assert!(!passed, "{doc}");
    let diags = doc["diagnostics"].as_array().unwrap();
    assert_eq!(diags.len(), 1, "{doc}");
    assert_eq!(diags[0]["code"], "E_BORROW_WRITE");
    assert!(diags[0]["file"].as_str().unwrap().ends_with("same.wang"));
}
