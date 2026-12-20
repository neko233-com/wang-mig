//! Real-filesystem symlink escape test (Unix/Linux). A link planted inside the
//! sandbox root that redirects outside must be detected while walking the
//! path, before any read/normalize touches the target outside the root.
//!
//! Windows symlink/junction escape behavior is not covered by this host;
//! see the capabilities P0 residual gaps report.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value as Json;
use wang_core::driver::build_sources;
use wang_core::host::BufferHost;
use wang_core::{Value, Vm};

fn json_envelope(value: &Value) -> Json {
    let Value::Json(doc) = value else { panic!("expected json envelope, got {value:?}") };
    Json::from(doc.borrow().clone())
}

fn envelope_kind(value: &Value) -> String {
    json_envelope(value)["kind"].as_str().unwrap_or_default().to_string()
}

#[test]
fn symlink_inside_root_cannot_escape_to_outside_target() {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let base = PathBuf::from(std::env::temp_dir()).join(format!(
        "wang-symlink-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let root = base.join("root");
    let outside = base.join("outside");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&outside).unwrap();

    // File that lives outside the sandbox root.
    fs::write(outside.join("note.txt"), "outside").unwrap();
    // A regular in-root file to prove containment works in the normal case.
    fs::write(root.join("note.txt"), "inside").unwrap();
    // Link planted inside the root, pointing at the outside directory.
    symlink(&outside, root.join("link")).unwrap();

    let source = r#"
        fn set_root(path: string) -> json { return Sys.FsSetRoot(path); }
        fn root() -> json { return Sys.FsRoot(); }
        fn read_text(path: string) -> json { return Sys.FsReadText(path); }
        fn normalize(path: string) -> json { return Sys.FsNormalize(path); }
        fn main() {}
    "#;
    let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();

    let previous_root = json_envelope(&vm.run_function(0, "root", vec![]).unwrap())["value"]
        .as_str()
        .unwrap()
        .to_string();

    vm.run_function(0, "set_root", vec![Value::str(root.to_string_lossy())]).unwrap();

    // Normal in-root file is readable.
    let inside = vm.run_function(0, "read_text", vec![Value::str("note.txt")]).unwrap();
    assert_eq!(json_envelope(&inside)["ok"], Json::Bool(true));
    assert_eq!(json_envelope(&inside)["value"], Json::String("inside".into()));

    // Walking through the planted link to the outside target is rejected.
    for path in ["link/note.txt", "link"] {
        let via_link = vm
            .run_function(0, "read_text", vec![Value::str(path)])
            .unwrap();
        assert_eq!(
            envelope_kind(&via_link),
            "SandboxViolation",
            "read `{path}` must be rejected as a symlink escape"
        );
        let normalized = vm
            .run_function(0, "normalize", vec![Value::str(path)])
            .unwrap();
        assert_eq!(
            envelope_kind(&normalized),
            "SandboxViolation",
            "normalize `{path}` must be rejected as a symlink escape"
        );
    }

    // The outside file was never touched through the sandbox.
    assert_eq!(fs::read_to_string(outside.join("note.txt")).unwrap(), "outside");

    // Restore the inherited root and clean up.
    let _ = vm.run_function(0, "set_root", vec![Value::str(previous_root)]);
    let _ = fs::remove_file(root.join("link"));
    let _ = fs::remove_file(root.join("note.txt"));
    let _ = fs::remove_file(outside.join("note.txt"));
    let _ = fs::remove_dir(&outside);
    let _ = fs::remove_dir(&root);
    let _ = fs::remove_dir(&base);
}
