//! Real-filesystem symlink escape test for the embed host `Fs.*` path
//! resolver. A link planted inside the sandbox root that redirects outside
//! must be rejected during path resolution, before any read or write touches
//! the outside target. Windows junction coverage lives in the core
//! `capability_junction_escape` test.

#![cfg(unix)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use wang_embed::*;

#[derive(Default)]
struct Diagnostics(RefCell<Vec<(i32, String)>>);

extern "C" fn report(user: *mut c_void, raw: *const WangError) {
    unsafe {
        let records = &*user.cast::<Diagnostics>();
        let error = &*raw;
        let bytes = if error.message_len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(error.message.cast::<u8>(), error.message_len)
        };
        records.0.borrow_mut().push((error.code, String::from_utf8_lossy(bytes).into()));
    }
}

struct Engine(*mut WangEngine, Box<Diagnostics>);

impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

impl Engine {
    fn open(root: &str) -> Self {
        let state = Box::<Diagnostics>::default();
        let user = std::ptr::from_ref(&*state).cast_mut().cast();
        // No path allowlist: the case under test is root containment, not the
        // virtual-path admission list.
        let config = WangConfig {
            sandbox_root: root.as_ptr().cast(),
            sandbox_root_len: root.len(),
            error_cb: Some(report),
            error_user: user,
            ..WangConfig::default()
        };
        let mut raw = std::ptr::null_mut();
        let status = unsafe {
            wang_embed_init(&config, &mut raw)
        };
        assert_eq!(status, WangStatus::Ok.as_i32());
        assert!(!raw.is_null());
        Self(raw, state)
    }

    fn read(&self, path: &str) -> i32 {
        let source = format!("fn main() -> string {{ return Fs.ReadToString(\"{path}\"); }}");
        let mut out = WangValue::default();
        wang_embed_eval(self.0, source.as_ptr().cast(), source.len(), &mut out)
    }
}

#[test]
fn symlink_inside_root_cannot_escape_to_outside_target() {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let base = PathBuf::from(std::env::temp_dir()).join(format!(
        "wang-embed-symlink-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let root = base.join("root");
    let outside = base.join("outside");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&outside).unwrap();

    fs::write(root.join("note.txt"), "inside").unwrap();
    fs::write(outside.join("note.txt"), "outside").unwrap();
    symlink(&outside, root.join("link")).unwrap();

    let engine = Engine::open(&root.display().to_string());

    // Normal in-root file is readable through the resolver.
    let inside = engine.read("note.txt");
    assert_eq!(inside, WangStatus::Ok.as_i32(), "{:?}", engine.1.0.borrow());

    // Walking through the planted link to the outside target is rejected.
    for path in ["link/note.txt", "link"] {
        let status = engine.read(path);
        assert_eq!(status, WangStatus::Runtime.as_i32(), "`{path}` must be rejected");
        let records = engine.1.0.borrow();
        let last = records.last().expect("expected a diagnostic");
        assert!(last.1.contains("SandboxViolation"), "{records:?}");
        assert!(last.1.contains("escapes the sandbox root"), "{records:?}");
    }

    // The outside file was never touched through the sandbox.
    assert_eq!(fs::read_to_string(outside.join("note.txt")).unwrap(), "outside");

    let _ = fs::remove_file(root.join("link"));
    let _ = fs::remove_file(root.join("note.txt"));
    let _ = fs::remove_file(outside.join("note.txt"));
    let _ = fs::remove_dir(&outside);
    let _ = fs::remove_dir(&root);
    let _ = fs::remove_dir(&base);
}
