use std::{fs, path::PathBuf, process::{Command, Output}};

#[allow(dead_code)]
mod support;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self(support::exclusive_temp_dir("wbc-ownership"))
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
fn ownership_examples_match_vm_and_wbc() {
    let scratch = Scratch::new();
    for name in ["OwnershipRc", "OwnershipArena", "OwnershipArc"] {
        eprintln!("checking {name}");
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples")
            .join(format!("{name}.wang"));
        let source = fs::read_to_string(&path).unwrap();
        fs::write(scratch.0.join("main.wang"), source).unwrap();
        let archive = format!("{name}.wanglib");
        support::wbc_archive(&scratch.0, "main.wang", &archive);

        let vm = cli(&scratch.0, &["run", "main.wang"]);
        let wbc = cli(&scratch.0, &["run", &archive]);
        assert!(vm.status.success(), "{name} VM: {vm:?}");
        assert!(wbc.status.success(), "{name} WBC: {wbc:?}");
        if name == "OwnershipArc" {
            let prefix = b"arc bench workers=8 rounds=1000 clones=8000 main_count=2";
            assert!(vm.stdout.starts_with(prefix), "{vm:?}");
            assert!(wbc.stdout.starts_with(prefix), "{wbc:?}");
        } else {
            assert_eq!(vm.stdout, wbc.stdout, "{name}");
        }
    }
}
