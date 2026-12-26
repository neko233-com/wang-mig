use std::{fs, path::PathBuf, process::{Command, Output}};

#[allow(dead_code)]
mod support;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self(support::exclusive_temp_dir("wbc-mock"))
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
fn mock_registry_matches_vm_and_wbc() {
    let scratch = Scratch::new();
    let source = r#"
fn main() {
    Mock.Set("greeting", "hi");
    Io.Println(Mock.Get("greeting"));
    Io.Println(Mock.Has("greeting"));
    Mock.Set("count", 42);
    Io.Println(Mock.GetI64("count"));
    Mock.Clear();
    Io.Println(Mock.Has("greeting"));
}
"#;
    fs::write(scratch.0.join("main.wang"), source).unwrap();
    let vm = cli(&scratch.0, &["run", "main.wang"]);
    assert!(vm.status.success(), "{vm:?}");
    support::wbc_archive(&scratch.0, "main.wang", "mock.wanglib");
    let wbc = cli(&scratch.0, &["run", "mock.wanglib"]);
    assert!(wbc.status.success(), "{wbc:?}");
    assert_eq!(vm.stdout, wbc.stdout);
    assert_eq!(String::from_utf8_lossy(&vm.stdout), "hi\ntrue\n42\nfalse\n");
}
