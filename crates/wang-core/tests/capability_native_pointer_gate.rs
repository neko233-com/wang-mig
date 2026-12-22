//! Raw native pointer surface (`Ptr.*`, `Lib.*`) is admitted under the
//! `NativePointer` token, gated at check, load and call time like the other
//! host boundaries.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use wang_core::driver::{build_script, build_sources, Build};
use wang_core::host::BufferHost;
use wang_core::manifest::{Manifest, ModulePolicy, Project};
use wang_core::parser::ScriptInput;
use wang_core::Diagnostic;
use wang_core::{CheckedProject, Vm};

fn policy_build(source: &str, allow: &[&str]) -> Result<Build, Vec<Diagnostic>> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut manifest = Manifest::synthetic("native-ptr-gate", "probe.wang");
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
        Ok(_) => panic!("restricted policy must reject the native pointer surface"),
        Err(errors) => errors,
    }
}

fn open_project(source: &str) -> Arc<CheckedProject> {
    build_sources("main.wang", &[("main.wang".into(), source.into())]).expect("open build")
}

#[test]
fn check_time_denies_ptr_without_native_pointer_capability() {
    let source = "fn probe() -> int32 { let p = Ptr.Null(); return 0; }";
    let errors = denied(source, &["Io"]);
    let denied = errors
        .iter()
        .find(|d| d.code.as_deref() == Some("E_MODULE_DENIED"))
        .expect("module diagnostic");
    assert!(denied.message.contains("Ptr"), "{denied:?}");
}

#[test]
fn check_time_denies_lib_without_native_pointer_capability() {
    let source = "fn probe() -> int32 { let h = Lib.Open(\"probe.so\"); return 0; }";
    let errors = denied(source, &["Io"]);
    let denied = errors
        .iter()
        .find(|d| d.code.as_deref() == Some("E_MODULE_DENIED"))
        .expect("module diagnostic");
    assert!(denied.message.contains("Lib"), "{denied:?}");
}

#[test]
fn check_time_permits_ptr_when_native_pointer_listed() {
    let source = "fn probe() -> int32 { let p = Ptr.Null(); return 0; }";
    policy_build(source, &["NativePointer"]).expect("token in allow list must admit Ptr");
}

#[test]
fn load_time_rejects_ptr_when_policy_narrowed() {
    let project = open_project("fn probe() -> int32 { let p = Ptr.Null(); return 0; }");
    let mut vm = Vm::new(BufferHost::new());
    let allowed: BTreeSet<String> = BTreeSet::from(["Io".to_string()]);
    vm.set_allowed_modules(Some(&allowed));
    let errors = vm
        .load(project, false)
        .expect_err("load must reject the out-of-policy pointer use");
    assert!(
        errors.iter().any(|d| d.code.as_deref() == Some("E_MODULE_DENIED")),
        "{errors:?}"
    );
}

#[test]
fn execution_backstop_denies_ptr_after_policy_narrowed() {
    let project = open_project("fn probe() -> int32 { let p = Ptr.Null(); return 0; }");
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();

    let allowed: BTreeSet<String> = BTreeSet::from(["Io".to_string()]);
    vm.set_allowed_modules(Some(&allowed));
    let errors = vm
        .run_function(0, "probe", vec![])
        .expect_err("call must be refused by the execution backstop");
    assert!(
        errors.iter().any(|d| d.code.as_deref() == Some("E_MODULE_DENIED")),
        "{errors:?}"
    );
}

#[test]
fn source_with_ptr_is_rejected_by_host_policy_without_token() {
    let program = open_project("fn probe() -> int32 { let p = Ptr.Null(); return 0; }");

    let denied = ModulePolicy {
        allow: vec!["Io".into()],
        deny: Vec::new(),
        profiles: Default::default(),
    };
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&denied.effective_allow(None)));
    let errors = vm
        .load(program.clone(), false)
        .expect_err("host policy without NativePointer must reject the program");
    assert!(
        errors.iter().any(|error| error.message.contains("NativePointer")),
        "{errors:?}"
    );

    let permitted = ModulePolicy {
        allow: vec!["NativePointer".into()],
        deny: Vec::new(),
        profiles: Default::default(),
    };
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&permitted.effective_allow(None)));
    vm.load(program, false)
        .expect("token in host allow list must admit the program");
}
