//! Host-policy admission: an embedder/native host installs its own module
//! policy before loading a checked program. The host narrows admission; the
//! checked program's actual referenced capabilities are re-resolved at load.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::BTreeMap;
use std::sync::Arc;

use wang_core::driver::build_sources;
use wang_core::host::BufferHost;
use wang_core::interp::LoadFailure;
use wang_core::manifest::{ModulePolicy, ModuleProfile};
use wang_core::{CheckedProject, Vm};

fn io_program() -> Arc<CheckedProject> {
    build_sources(
        "main.wang",
        &[("main.wang".into(), "fn main() { Io.Println(\"x\"); }".into())],
    )
    .expect("fixture must compile")
}

fn policy(allow: &[&str]) -> ModulePolicy {
    ModulePolicy {
        allow: allow.iter().map(|s| s.to_string()).collect(),
        deny: Vec::new(),
        profiles: BTreeMap::new(),
    }
}

#[test]
fn host_narrow_policy_rejects_program() {
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&policy(&["Net"]).effective_allow(None)));
    let errors = vm
        .load(io_program(), false)
        .expect_err("host without Io must reject the program");
    assert!(
        errors.iter().any(|error| error.message.contains("Io")),
        "{errors:?}"
    );
}

#[test]
fn host_matching_policy_admits_program() {
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&policy(&["Io"]).effective_allow(None)));
    vm.load(io_program(), false)
        .expect("host listing Io must admit the program");
    assert_eq!(vm.run().unwrap(), 0);
}

#[test]
fn named_host_profile_admits_program() {
    let mut host = ModulePolicy::default();
    host.profiles.insert(
        "headless".into(),
        ModuleProfile {
            allow: vec!["Io".into()],
            ..ModuleProfile::default()
        },
    );
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&host.effective_allow(Some("headless"))));
    vm.load(io_program(), false)
        .expect("matching named profile must admit the program");

    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&host.effective_allow(Some("missing"))));
    let errors = vm
        .load(io_program(), false)
        .expect_err("unknown profile rejects the program");
    assert!(
        errors.iter().any(|error| error.message.contains("Io")),
        "{errors:?}"
    );
}

#[test]
fn embed_load_rejects_then_admits_against_host_policy() {
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&policy(&["Net"]).effective_allow(None)));
    let err = vm
        .load_for_embedding(io_program())
        .expect_err("narrow host policy must reject the embed program");
    let LoadFailure::Preflight(diagnostics) = err else {
        panic!("expected preflight failure, got {err:?}");
    };
    assert!(
        diagnostics.iter().any(|d| d.message.contains("Io")),
        "{diagnostics:?}"
    );

    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&policy(&["Io"]).effective_allow(None)));
    vm.load_for_embedding(io_program())
        .expect("embed install must succeed under matching host policy");
}
