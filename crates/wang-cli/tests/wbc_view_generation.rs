use std::{fs, path::PathBuf, process::{Command, Output}};

#[allow(dead_code)]
mod support;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self(support::exclusive_temp_dir("wbc-view-generation"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cli(dir: &PathBuf, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(dir)
        .env("WANG_HOME", dir.join("wang-home"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn cleared_backing_view_traps_the_same_way_in_vm_and_wbc() {
    let scratch = Scratch::new();
    let source = r#"
fn main() {
    let owner = b"abcdef";
    let view = owner.View();
    AssertEq(view.Get(0), 97);
    owner.Clear();
    Io.Println(view.Get(0));
}
"#;
    fs::write(scratch.0.join("main.wang"), source).unwrap();
    let vm = cli(&scratch.0, &["run", "main.wang"]);
    assert!(!vm.status.success(), "{vm:?}");
    let vm_err = String::from_utf8_lossy(&vm.stderr);
    assert!(vm_err.contains("no longer covers backing storage"), "{vm_err}");
    support::wbc_archive(&scratch.0, "main.wang", "view.wanglib");
    let wbc = cli(&scratch.0, &["run", "view.wanglib"]);
    assert!(!wbc.status.success(), "{wbc:?}");
    let wbc_err = String::from_utf8_lossy(&wbc.stderr);
    assert!(wbc_err.contains("no longer covers backing storage"), "{wbc_err}");
}
