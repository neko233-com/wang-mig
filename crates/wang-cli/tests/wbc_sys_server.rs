use std::{fs, path::PathBuf, process::{Command, Output}};

#[allow(dead_code)]
mod support;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self(support::exclusive_temp_dir("wbc-sys-server"))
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
fn sys_scalar_and_string_returns_match_vm_and_wbc() {
    let scratch = Scratch::new();
    let source = r#"
fn main() {
    let h = Sys.ServerBind("127.0.0.1:0");
    let addr = Sys.ServerAddr(h);
    Io.Println(addr.Len() > 0);
    Io.Println(Sys.ServerCount(h));
    Io.Println(Sys.ServerFailures(h));
    Io.Println(Sys.ServerShutdown(h, 0) >= 0);
    Io.Println(Sys.OsPlatform().Len() > 0);
}
"#;
    fs::write(scratch.0.join("main.wang"), source).unwrap();
    let vm = cli(&scratch.0, &["run", "main.wang"]);
    assert!(vm.status.success(), "{vm:?}");
    support::wbc_archive(&scratch.0, "main.wang", "sys.wanglib");
    let wbc = cli(&scratch.0, &["run", "sys.wanglib"]);
    assert!(wbc.status.success(), "{wbc:?}");
    assert_eq!(vm.stdout, wbc.stdout);
    assert_eq!(String::from_utf8_lossy(&vm.stdout), "true\n0\n0\ntrue\ntrue\n");
}
