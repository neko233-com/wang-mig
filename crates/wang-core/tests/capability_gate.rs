//! Capability contract: check-time and execution-time denial, path escape,
//! grant revocation and namespace backstop.
//!
//! Check-time denial (`E_MODULE_DENIED` from the loader/checker) and load-time
//! referenced-set recheck are already covered by `test_module_policy.rs`,
//! `selected_module_profile.rs` and `test_runtime_gate.rs`; this file targets
//! the gaps those suites do not reach: the call-time policy backstop, sandbox
//! path containment and post-revocation host denial.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value as Json;
use wang_core::driver::build_sources;
use wang_core::host::BufferHost;
use wang_core::{Value, Vm};

fn json_envelope(value: Value) -> Json {
    let Value::Json(doc) = value else {
        panic!("expected json envelope, got {value:?}");
    };
    let cloned = doc.borrow().clone();
    Json::from(cloned)
}

fn envelope_kind(value: Value) -> String {
    let doc = json_envelope(value);
    doc["kind"].as_str().unwrap_or_default().to_string()
}

/// A narrowed policy installed after load must still deny a disabled builtin
/// at call time. The checked program's referenced set was re-checked at load,
/// so this guards a later policy change and any lazy/plugin admission path.
#[test]
fn narrowed_policy_denies_disabled_builtin_at_call_time() {
    let source = r#"
        fn work() -> json { return Sys.FsRoot(); }
        fn main() {}
    "#;
    let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();

    // Open default: the builtin is admitted.
    let ok = vm.run_function(0, "work", vec![]).unwrap();
    assert_eq!(json_envelope(ok)["ok"], Json::Bool(true));

    // Narrow the policy after load: the call-time backstop denies the Sys root.
    let allowed: BTreeSet<String> = BTreeSet::new();
    vm.set_allowed_modules(Some(&allowed));
    let errors = vm.run_function(0, "work", vec![]).unwrap_err();
    assert!(
        errors.iter().any(|d| d.code.as_deref() == Some("E_MODULE_DENIED")),
        "{errors:?}"
    );
}

/// Traversal and absolute paths are contained by the sandbox root before any
/// syscall touches the disk.
#[test]
fn traversal_and_absolute_paths_are_sandboxed() {
    let source = r#"
        fn probe(path: string) -> json { return Sys.FsNormalize(path); }
        fn main() {}
    "#;
    let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();

    for escaping in ["../escape", "/etc/hosts", "sub/../../escape"] {
        let value = vm
            .run_function(0, "probe", vec![Value::str(escaping)])
            .unwrap();
        assert_eq!(
            envelope_kind(value),
            "SandboxViolation",
            "path `{escaping}` should be rejected as a sandbox escape"
        );
    }
}

/// A revoked `delete` capability blocks the actual host removal, not just the
/// capability bit.
#[test]
fn revoked_delete_capability_denies_host_remove() {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let probe = PathBuf::from(std::env::temp_dir()).join(format!(
        "wang-cap-revoke-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&probe).unwrap();

    let source = r#"
        fn set_root(path: string) -> json { return Sys.FsSetRoot(path); }
        fn write_file(path: string) -> json { return Sys.FsWriteText(path, "x"); }
        fn grant_delete() -> json { return Sys.FsGrant("delete"); }
        fn revoke_delete() -> json { return Sys.FsRevoke("delete"); }
        fn remove_file(path: string) -> json { return Sys.FsRemove(path); }
        fn root() -> json { return Sys.FsRoot(); }
        fn main() {}
    "#;
    let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();

    // Save the inherited global root so the shared sys state is restored.
    let previous_root = json_envelope(vm.run_function(0, "root", vec![]).unwrap())["value"]
        .as_str()
        .unwrap()
        .to_string();

    let root = probe.to_string_lossy().to_string();
    vm.run_function(0, "set_root", vec![Value::str(root)])
        .unwrap();

    let name = "note.txt";
    let written = vm.run_function(0, "write_file", vec![Value::str(name)]).unwrap();
    assert_eq!(json_envelope(written)["ok"], Json::Bool(true));
    assert!(probe.join(name).exists());

    // Delete starts revoked: the first remove is denied before grant.
    let denied_before = vm
        .run_function(0, "remove_file", vec![Value::str(name)])
        .unwrap();
    assert_eq!(envelope_kind(denied_before), "PermissionDenied");
    assert!(probe.join(name).exists());

    // Grant delete: removal reaches the host.
    vm.run_function(0, "grant_delete", vec![]).unwrap();
    let removed = vm.run_function(0, "remove_file", vec![Value::str(name)]).unwrap();
    assert_eq!(json_envelope(removed)["ok"], Json::Bool(true));
    assert!(!probe.join(name).exists());

    // Re-create, revoke delete, and verify the host remove is blocked again.
    vm.run_function(0, "write_file", vec![Value::str(name)]).unwrap();
    vm.run_function(0, "revoke_delete", vec![]).unwrap();
    let denied_after = vm
        .run_function(0, "remove_file", vec![Value::str(name)])
        .unwrap();
    assert_eq!(envelope_kind(denied_after), "PermissionDenied");
    assert!(probe.join(name).exists());

    // Restore the inherited sandbox root.
    let _ = vm.run_function(0, "set_root", vec![Value::str(previous_root)]);
    let _ = fs::remove_file(probe.join(name));
    let _ = fs::remove_dir(&probe);
}
