//! FFI/host-boundary capability gate: extern host callbacks and bound DLL
//! imports are part of the module policy. They are denied at check time,
//! rejected again at load and refused at call time when the restricted policy
//! omits the `Ffi` capability; an archive carrying an extern cannot pass a
//! host policy that omits `Ffi`.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use wang_core::driver::{build_script, build_sources, Build};
use wang_core::Diagnostic;
use wang_core::host::BufferHost;
use wang_core::manifest::{Manifest, ModulePolicy, ModuleProfile, Project};
use wang_core::parser::ScriptInput;
use wang_core::{CheckedProject, Vm};

fn policy_build(source: &str, allow: &[&str]) -> Result<Build, Vec<Diagnostic>> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut manifest = Manifest::synthetic("ffi-gate", "probe.wang");
    manifest.modules.allow = allow.iter().map(|s| s.to_string()).collect();
    let project = Project {
        entry: root.join("probe.wang"),
        root,
        manifest,
        single_file: true,
    };
    build_script(&project, None, source.to_string(), ScriptInput::None).map(|(build, _)| build)
}

fn denied(source: &str, allow: &[&str]) -> Vec<Diagnostic> {
    match policy_build(source, allow) {
        Ok(_) => panic!("restricted policy must reject the FFI boundary"),
        Err(errors) => errors,
    }
}

fn extern_project(source: &str) -> Arc<CheckedProject> {
    build_sources("main.wang", &[("main.wang".into(), source.into())]).expect("open build")
}

#[test]
fn check_time_denies_extern_callback_without_ffi_capability() {
    let source = "extern fn host_value() -> int32; fn main() {}";
    let errors = denied(source, &["Io"]);
    let denied = errors
        .iter()
        .find(|d| d.code.as_deref() == Some("E_MODULE_DENIED"))
        .expect("module diagnostic");
    assert!(denied.message.contains("extern host callback"), "{denied:?}");
}

#[test]
fn check_time_permits_extern_callback_when_ffi_allowed() {
    let source = "extern fn host_value() -> int32; fn main() {}";
    policy_build(source, &["Ffi"]).expect("Ffi in allow list must admit the extern");
}

#[test]
fn check_time_denies_dll_import_without_ffi_capability() {
    let source = r#"extern "probe.dll" { fn first(); } fn main() {}"#;
    let errors = denied(source, &["Io"]);
    let denied = errors
        .iter()
        .find(|d| d.code.as_deref() == Some("E_MODULE_DENIED"))
        .expect("module diagnostic");
    assert!(denied.message.contains("foreign library import"), "{denied:?}");
}

#[test]
fn load_time_rejects_extern_when_policy_narrowed() {
    let project = extern_project("extern fn host_value() -> int32; fn main() {}");
    let mut vm = Vm::new(BufferHost::new());
    let allowed: BTreeSet<String> = BTreeSet::from(["Io".to_string()]);
    vm.set_allowed_modules(Some(&allowed));
    let errors = vm
        .load(project, false)
        .expect_err("load must reject the out-of-policy extern");
    assert!(
        errors.iter().any(|d| {
            d.code.as_deref() == Some("E_MODULE_DENIED") && d.message.contains("Ffi")
        }),
        "{errors:?}"
    );
}

#[test]
fn execution_backstop_denies_extern_after_policy_narrowed() {
    let project = extern_project("extern fn host_value() -> int32; fn main() {}");
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();

    // Narrow after load: the call-time backstop still refuses the host boundary.
    let allowed: BTreeSet<String> = BTreeSet::from(["Io".to_string()]);
    vm.set_allowed_modules(Some(&allowed));
    let errors = vm
        .run_function(0, "host_value", vec![])
        .expect_err("call must be refused by the execution backstop");
    assert!(
        errors.iter().any(|d| d.code.as_deref() == Some("E_MODULE_DENIED")),
        "{errors:?}"
    );
}

#[test]
fn source_carrying_extern_is_rejected_by_host_policy_without_ffi() {
    let program = extern_project("extern fn host_value() -> int32; fn main() {}");

    let denied = ModulePolicy {
        allow: vec!["Io".into()],
        deny: Vec::new(),
        profiles: BTreeMap::new(),
    };
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&denied.effective_allow(None)));
    let errors = vm
        .load(program.clone(), false)
        .expect_err("host policy without Ffi must reject the program");
    assert!(
        errors.iter().any(|error| error.message.contains("Ffi")),
        "{errors:?}"
    );

    let permitted = ModulePolicy {
        allow: vec!["Ffi".into()],
        deny: Vec::new(),
        profiles: BTreeMap::new(),
    };
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&permitted.effective_allow(None)));
    vm.load(program, false)
        .expect("Ffi in host allow list must admit the program");
}

#[test]
fn ffi_capability_survives_a_named_profile() {
    let program = extern_project("extern fn host_value() -> int32; fn main() {}");
    let mut host = ModulePolicy::default();
    host.profiles.insert(
        "headless".into(),
        ModuleProfile {
            allow: vec!["Ffi".into()],
            ..ModuleProfile::default()
        },
    );
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&host.effective_allow(Some("headless"))));
    vm.load(program, false)
        .expect("named profile listing Ffi must admit the program");
}
