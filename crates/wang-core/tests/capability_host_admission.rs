//! M7 host-policy admission: an embedder/native host passes its own module
//! policy to the archive load path. The host narrows admission; the host
//! cannot widen past the archive's own ceiling.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::json;
use wang_core::driver::{build_sources, Build};
use wang_core::host::BufferHost;
use wang_core::manifest::{ModulePolicy, ModuleProfile};
use wang_core::interp::LoadFailure;
use wang_core::wanglib::{
    encode_for, open_bytes_for_host, open_embed_archive_for_install, LibPackage, ABI_VERSION,
};
use wang_core::Vm;

fn io_package(policy: ModulePolicy) -> LibPackage {
    let program = build_sources(
        "main.wang",
        &[("main.wang".into(), "fn main() { Io.Println(\"x\"); }".into())],
    )
    .expect("fixture must compile");
    LibPackage {
        target: "server".into(),
        name: "host-admission".into(),
        version: "0.1.0".into(),
        package_version: None,
        entry: "main.wang".into(),
        program,
        required: Vec::new(),
        policy,
    }
}

fn policy(allow: &[&str]) -> ModulePolicy {
    ModulePolicy {
        allow: allow.iter().map(|s| s.to_string()).collect(),
        deny: Vec::new(),
        profiles: BTreeMap::new(),
    }
}

#[test]
fn host_narrow_policy_rejects_archive() {
    let package = io_package(ModulePolicy::default());
    let err = package
        .check_host_admission(Some(&policy(&["Net"])), None)
        .expect_err("host without Io must reject the archive");
    assert!(err.contains("module Io"), "{err}");
    assert!(err.contains("host policy"), "{err}");
}

#[test]
fn host_matching_policy_admits_archive() {
    let package = io_package(ModulePolicy::default());
    package
        .check_host_admission(Some(&policy(&["Io"])), None)
        .expect("host listing Io must admit the archive");
}

#[test]
fn host_wide_policy_cannot_cross_archive_ceiling() {
    // Baked ceiling only allows Net; the program nonetheless references Io, so
    // even a host that grants Io + Net cannot admit this mismatched archive.
    let ceiling = ModulePolicy {
        allow: vec!["Net".into()],
        deny: Vec::new(),
        profiles: BTreeMap::new(),
    };
    let package = io_package(ceiling);
    let err = package
        .check_host_admission(Some(&policy(&["Io", "Net"])), None)
        .expect_err("host widening cannot cross the archive ceiling");
    assert!(err.contains("module Io"), "{err}");
    assert!(err.contains("ceiling"), "{err}");
}

#[test]
fn named_host_profile_admits_archive() {
    let mut host = ModulePolicy::default();
    host.profiles.insert(
        "headless".into(),
        ModuleProfile {
            allow: vec!["Io".into()],
            ..ModuleProfile::default()
        },
    );
    let package = io_package(ModulePolicy::default());
    package
        .check_host_admission(Some(&host), Some("headless"))
        .expect("matching named profile must admit the archive");

    let err = package
        .check_host_admission(Some(&host), Some("missing"))
        .expect_err("unknown profile rejects the archive");
    assert!(err.contains("module Io"), "{err}");
}

fn io_archive_bytes() -> Vec<u8> {
    let header = json!({
        "format": "wanglib/1",
        "abi": ABI_VERSION,
        "name": "host-open",
        "version": "0.1.0",
        "entry": "main.wang",
        "target": "server",
        "files": [{ "name": "main.wang", "source": "fn main() { Io.Println(\"x\"); }" }],
        "links": [],
        "required": [],
        "policy": { "allow": [], "deny": [], "profiles": {} },
    });
    let mut bytes = Vec::from(b"WANGLIB\x01".as_ref());
    bytes.extend_from_slice(&serde_json::to_vec(&header).unwrap());
    bytes
}

#[test]
fn open_bytes_for_host_admits_or_rejects() {
    let bytes = io_archive_bytes();
    assert!(open_bytes_for_host(&bytes, Some(&policy(&["Net"])), None).is_err());
    assert!(open_bytes_for_host(&bytes, Some(&policy(&["Io"])), None).is_ok());
}

#[test]
fn owned_load_runs_host_admission_preflight() {
    let narrow = policy(&["Net"]);
    let package = io_package(ModulePolicy::default());

    let mut vm = Vm::new(BufferHost::new());
    let err = vm
        .load_owned_archive_package_with_host(package, Some(&narrow), None)
        .expect_err("narrow host policy must fail owned preflight");
    let LoadFailure::Preflight(diagnostics) = err else {
        panic!("expected preflight failure, got {err:?}");
    };
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("E_MODULE_DENIED")),
        "{diagnostics:?}"
    );

    let package = io_package(ModulePolicy::default());
    let mut vm = Vm::new(BufferHost::new());
    vm.load_owned_archive_package_with_host(package, Some(&policy(&["Io"])), None)
        .expect("matching host policy must install the owned archive");
}

#[test]
fn owned_load_default_keeps_archive_ceiling_check() {
    let package = io_package(ModulePolicy::default());
    let mut vm = Vm::new(BufferHost::new());
    vm.load_owned_archive_package(package)
        .expect("legacy owned load signature keeps working");
}

fn io_encoded_archive_bytes() -> Vec<u8> {
    let program = build_sources(
        "main.wang",
        &[("main.wang".into(), "fn main() { Io.Println(\"x\"); }".into())],
    )
    .expect("fixture must compile");
    let build = Build::from_checked(program, PathBuf::from("."), "embed-host-admission", "1.0.0");
    encode_for(&build, "server").expect("archive must encode")
}

fn embed_error_text(error: wang_core::wanglib::EmbedArchiveOpenError) -> String {
    match error {
        wang_core::wanglib::EmbedArchiveOpenError::Archive(message) => message,
        wang_core::wanglib::EmbedArchiveOpenError::Checked(diagnostics) => {
            wang_core::source::render_diagnostics(&diagnostics)
        }
    }
}

#[test]
fn embed_open_and_install_reject_then_admit_against_host_policy() {
    let bytes = io_encoded_archive_bytes();

    let err = match open_embed_archive_for_install(&bytes, None, Some(&policy(&["Net"])), None) {
        Ok(_) => panic!("narrow host policy must reject the embed archive"),
        Err(error) => embed_error_text(error),
    };
    assert!(err.contains("module Io"), "{err}");

    let checked = open_embed_archive_for_install(&bytes, None, Some(&policy(&["Io"])), None)
        .expect("matching host policy must admit the embed archive");
    let mut vm = Vm::new(BufferHost::new());
    vm.load_checked_embed_archive_with_host(checked, false, Some(&policy(&["Io"])), None)
        .expect("embed install must succeed under matching host policy");
}
