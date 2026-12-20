//! Reflection capability gate: the `Reflect` namespace is itself a gated builtin
//! module, and reflection can only address declarations present in the checked
//! project. A dynamic string cannot resolve a disabled builtin module or a
//! symbol that was never admitted into the checked project.

#![cfg(not(target_arch = "wasm32"))]

use std::path::PathBuf;
use std::sync::Arc;

use wang_core::driver::{build_script, build_sources, Build};
use wang_core::host::BufferHost;
use wang_core::manifest::{Manifest, Project};
use wang_core::parser::ScriptInput;
use wang_core::Diagnostic;
use wang_core::{CheckedProject, Value, Vm};

fn policy_build(source: &str, allow: &[&str]) -> Result<Build, Vec<Diagnostic>> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut manifest = Manifest::synthetic("reflect-gate", "probe.wang");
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
        Ok(_) => panic!("restricted policy must reject the reflection namespace"),
        Err(errors) => errors,
    }
}

#[test]
fn check_time_denies_reflect_when_policy_excludes_reflect() {
    let source = "fn main() { let k = Reflect.Kind(\"Point\"); }";
    let errors = denied(source, &["Io"]);
    let denied = errors
        .iter()
        .find(|d| d.code.as_deref() == Some("E_MODULE_DENIED"))
        .expect("module diagnostic");
    assert!(denied.message.contains("Reflect"), "{denied:?}");
}

#[test]
fn check_time_permits_reflect_when_listed() {
    let source = "fn main() { let k = Reflect.Kind(\"Point\"); }";
    policy_build(source, &["Reflect"]).expect("Reflect in allow list must compile");
}

#[test]
fn reflect_cannot_resolve_disabled_or_unknown_names_at_runtime() {
    let source = r#"
        class Point { x: int32; }
        fn kind_of() -> string { return Reflect.Kind("Point"); }
        fn new_named(name: string) -> string { let _ = Reflect.New(name); return "ok"; }
        fn main() {}
    "#;
    let project: Arc<CheckedProject> =
        build_sources("main.wang", &[("main.wang".into(), source.into())]).expect("open build");
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();

    // A declaration admitted by the checked project is resolvable through reflection.
    let kind = vm.run_function(0, "kind_of", vec![]).unwrap();
    let Value::Str(kind) = kind else {
        panic!("expected string kind, got {kind:?}");
    };
    assert!(!kind.is_empty(), "resolved kind must not be empty");

    // Builtin namespace names reach the policy boundary: denied with the
    // module-policy code, not a type-resolution error.
    for name in ["Sys", "Io", "Reflect", "Ptr"] {
        let errors = vm
            .run_function(0, "new_named", vec![Value::str(name)])
            .expect_err("reflection must not construct or resolve `{name}`");
        assert!(
            errors.iter().any(|d| d.code.as_deref() == Some("E_MODULE_DENIED")),
            "{name} must be denied as a module policy boundary: {errors:?}"
        );
    }

    // A name that is neither a checked declaration nor a builtin namespace
    // stays an ordinary unknown-declaration resolution error.
    let errors = vm
        .run_function(0, "new_named", vec![Value::str("NoSuchType")])
        .expect_err("unknown declaration must fail resolution");
    assert!(
        errors.iter().all(|d| d.code.as_deref() != Some("E_MODULE_DENIED")),
        "unknown struct must not be reported as a policy denial: {errors:?}"
    );
}

#[test]
fn restricted_load_rejects_reflect_reference() {
    let project =
        build_sources("main.wang", &[("main.wang".into(), "fn main() { let k = Reflect.Kind(\"Point\"); }".into())])
            .expect("open build");
    let mut vm = Vm::new(BufferHost::new());
    let allowed: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::from(["Io".to_string()]);
    vm.set_allowed_modules(Some(&allowed));
    let errors = vm
        .load(project, false)
        .expect_err("load must recheck the referenced Reflect namespace");
    assert!(
        errors.iter().any(|d| d.code.as_deref() == Some("E_MODULE_DENIED")),
        "{errors:?}"
    );
}
