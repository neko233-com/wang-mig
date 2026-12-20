//! Runtime module-policy artifact evidence on a real on-disk project.
//!
//! The pure [`ModulePolicy`] resolution is covered by `test_module_policy.rs`
//! and the profile chain by `selected_module_profile.rs`. This file pins the
//! remaining Linux-runnable slice: the manifest `[modules]` deny list is
//! recorded on the produced [`Build`] as `pruned_modules` (the list the AOT
//! product strips / refuses to link), the allow list reaches the VM gate, and
//! a program referencing a denied builtin is rejected with `E_MODULE_DENIED`.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use wang_core::driver::build_project;
use wang_core::manifest::Project;
use wang_core::{BufferHost, Build, Vm};

const CONFIG: &str = r#"
[package]
name = "policy-artifact"
entry = "main.wang"
[modules]
allow = ["Io", "Math"]
deny = ["Fs"]
"#;

const ALLOWED_SOURCE: &str = "fn main() { Io.Println(Math.Iabs(-3)); }";
const DENIED_SOURCE: &str = r#"
fn probe() -> bool { return Fs.Exists("policy-artifact.txt"); }
fn main() { Io.Println(probe()); }
"#;

struct Probe(PathBuf);

impl Probe {
    fn new() -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..32 {
            let path = std::env::temp_dir().join(format!(
                "wang-policy-artifact-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => {
                    let probe = Self(path);
                    probe.write("wang.toml", CONFIG);
                    probe.write("main.wang", ALLOWED_SOURCE);
                    return probe;
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create isolated policy test directory: {error}"),
            }
        }
        panic!("no free isolated policy test directory");
    }

    fn write(&self, item: &str, body: &str) {
        fs::write(self.0.join(item), body).unwrap();
    }

    fn project(&self) -> Project {
        Project::discover(&self.0).unwrap()
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        for item in ["wang.toml", "main.wang", "wang.lock"] {
            let _ = fs::remove_file(self.0.join(item));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

#[test]
fn manifest_deny_list_is_recorded_as_pruned_and_allowed_set_reaches_vm_gate() {
    let probe = Probe::new();
    let project = probe.project();

    let build: Build = match build_project(&project, None) {
        Ok(build) => build,
        Err(errors) => panic!("allowed-only program must check: {errors:?}"),
    };
    assert_eq!(
        build.allowed_modules,
        Some(BTreeSet::from(["Io".into(), "Math".into()])),
    );
    // The deny list is the strip / refuse-to-link list carried into the product.
    assert_eq!(build.pruned_modules, BTreeSet::from(["Fs".into()]));

    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(build.allowed_modules.as_ref());
    vm.load(build.program, false).expect("gated load must succeed");
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "3\n");
}

#[test]
fn program_referencing_denied_builtin_is_rejected_before_install() {
    let probe = Probe::new();
    probe.write("main.wang", DENIED_SOURCE);
    let project = probe.project();

    let errors = match build_project(&project, None) {
        Ok(_) => panic!("Fs is denied by policy; build must reject"),
        Err(errors) => errors,
    };
    assert!(
        errors.iter().any(|diagnostic| {
            diagnostic.code.as_deref() == Some("E_MODULE_DENIED")
                && diagnostic.message.contains("Fs")
        }),
        "{errors:?}",
    );
}
