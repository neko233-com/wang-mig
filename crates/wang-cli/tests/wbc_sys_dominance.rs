use std::{fs, path::PathBuf, process::{Command, Output}};

#[allow(dead_code)]
mod support;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self(support::exclusive_temp_dir("wbc-sys-dominance"))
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
fn sys_builtin_op_names_are_dominating_across_branches() {
    let scratch = Scratch::new();
    let source = "fn main() {\n\
        let atom = Json.AsI64(Json.Get(Sys.SyncAtomI64New(0), \"value\"));\n\
        if (Time.NowMs() >= 0) {\n\
            let _first = Json.AsI64(Json.Get(Sys.SyncAtomI64Load(atom, \"seq_cst\"), \"value\"));\n\
        }\n\
        let second = Json.AsI64(Json.Get(Sys.SyncAtomI64Load(atom, \"seq_cst\"), \"value\"));\n\
        Io.Println(second);\n\
    }\n";
    fs::write(scratch.0.join("main.wang"), source).unwrap();
    let vm = cli(&scratch.0, &["run", "main.wang"]);
    assert!(vm.status.success(), "{vm:?}");
    support::wbc_archive(&scratch.0, "main.wang", "sys.wanglib");
    let wbc = cli(&scratch.0, &["run", "sys.wanglib"]);
    assert!(wbc.status.success(), "{wbc:?}");
    assert_eq!(vm.stdout, wbc.stdout);
}
