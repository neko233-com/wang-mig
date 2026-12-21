//! v2 host policy enforcement: filesystem path allowlist / sandbox root and
//! the NativePointer capability switch.

use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void};
use std::mem::size_of;
use std::ptr;
use std::slice;

use wang_embed::*;

#[derive(Default)]
struct Observation {
    calls: Cell<usize>,
    diagnostics: RefCell<Vec<(i32, String)>>,
}

extern "C" fn error(user: *mut c_void, diagnostic: *const WangError) {
    unsafe {
        let state = &*user.cast::<Observation>();
        let diag = &*diagnostic;
        let msg = slice::from_raw_parts(diag.message.cast::<u8>(), diag.message_len);
        state.diagnostics.borrow_mut().push((diag.code, String::from_utf8_lossy(msg).into()));
    }
}

struct Engine(*mut WangEngine, Box<Observation>);

impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

impl Engine {
    fn open(config: &WangConfig) -> Self {
        let state = Box::<Observation>::default();
        let user = ptr::from_ref(&*state).cast_mut().cast();
        let mut config = *config;
        config.error_user = user;
        let mut raw = ptr::null_mut();
        let status = unsafe {
            wang_embed_init_checked(
                WANG_EMBED_ABI_VERSION,
                size_of::<WangConfig>(),
                size_of::<WangValue>(),
                size_of::<WangError>(),
                &config,
                &mut raw,
            )
        };
        assert_eq!(status, WangStatus::Ok.as_i32());
        assert!(!raw.is_null());
        Self(raw, state)
    }

    fn eval(&self, source: &str) -> i32 {
        let mut out = WangValue::default();
        wang_embed_eval(
            self.0,
            source.as_ptr().cast(),
            source.len(),
            &mut out,
        )
    }

    fn eval_str(&self, source: &str) -> String {
        let mut out = WangValue::default();
        let status = wang_embed_eval(
            self.0,
            source.as_ptr().cast(),
            source.len(),
            &mut out,
        );
        assert_eq!(status, WangStatus::Ok.as_i32(), "{:?}", self.1.diagnostics.borrow());
        let bytes = unsafe { std::slice::from_raw_parts(out.s as *const u8, out.s_len) };
        String::from_utf8_lossy(bytes).into_owned()
    }
}

fn temp_root() -> String {
    let root = std::env::temp_dir().join(format!("wang-embed-policy-{}", std::process::id()));
    std::fs::create_dir_all(root.join("data")).unwrap();
    std::fs::write(root.join("data").join("allowed.txt"), "ok-123").unwrap();
    std::fs::write(root.join("secret.txt"), "secret-456").unwrap();
    root.display().to_string()
}

fn config(
    root: Option<&str>,
    paths: &[*const c_char],
    allow_native_pointer: i32,
) -> WangConfig {
    WangConfig {
        sandbox_root: root.map(|r| r.as_ptr().cast()).unwrap_or(ptr::null()),
        sandbox_root_len: root.map(|r| r.len()).unwrap_or(0),
        allowed_paths: if paths.is_empty() { ptr::null() } else { paths.as_ptr() },
        allowed_path_count: paths.len(),
        allow_ffi: 1,
        allow_native_pointer,
        error_cb: Some(error),
        error_user: ptr::null_mut(),
        ..WangConfig::default()
    }
}

#[test]
fn fs_admitted_path_reads_and_writes_inside_root() {
    let root = temp_root();
    let data: *const c_char = b"data\0".as_ptr().cast();
    let engine = Engine::open(&config(Some(&root), &[data], 1));

    let text = engine.eval_str("fn main() -> string { return Fs.ReadToString(\"data/allowed.txt\"); }");
    assert_eq!(text, "ok-123");

    let write = engine.eval("fn main() { Fs.WriteString(\"data/note.txt\", \"hi\"); }");
    assert_eq!(write, WangStatus::Ok.as_i32());
    let written = std::fs::read_to_string(std::path::Path::new(&root).join("data").join("note.txt")).unwrap();
    assert_eq!(written, "hi");
}

#[test]
fn fs_rejects_unlisted_and_escaping_paths() {
    let root = temp_root();
    let data: *const c_char = b"data\0".as_ptr().cast();
    let engine = Engine::open(&config(Some(&root), &[data], 1));

    // Unlisted file at the root.
    let status = engine.eval("fn main() { let _ = Fs.ReadToString(\"secret.txt\"); }");
    assert_eq!(status, WangStatus::Runtime.as_i32());
    let diags: Vec<_> = engine.1.diagnostics.borrow().clone();
    assert!(diags.iter().any(|(_, m)| m.contains("not admitted by the embed host filesystem policy")),
            "{diags:?}");

    // Lexical escape through `..` under the admitted directory.
    let status = engine.eval("fn main() { let _ = Fs.ReadToString(\"data/../secret.txt\"); }");
    assert_eq!(status, WangStatus::Runtime.as_i32());
    let diags: Vec<_> = engine.1.diagnostics.borrow().clone();
    assert!(diags.iter().any(|(_, m)| m.contains("not admitted by the embed host filesystem policy")),
            "{diags:?}");

    // Absolute path is refused as a sandbox-relative virtual path.
    let status = engine.eval("fn main() { let _ = Fs.ReadToString(\"/etc/hostname\"); }");
    assert_eq!(status, WangStatus::Runtime.as_i32());
}

#[test]
fn native_pointer_open_when_policy_allows() {
    let engine = Engine::open(&config(None, &[], 1));
    let status = engine.eval("fn main() { let _ = Ptr.Null(); }");
    assert_eq!(status, WangStatus::Ok.as_i32(), "{:?}", engine.1.diagnostics.borrow());
}

#[test]
fn native_pointer_refused_when_policy_disabled() {
    let engine = Engine::open(&config(None, &[], 0));
    let status = engine.eval("fn main() { let _ = Ptr.Null(); }");
    assert_eq!(status, WangStatus::Runtime.as_i32());
    let diags: Vec<_> = engine.1.diagnostics.borrow().clone();
    assert!(diags.iter().any(|(_, m)| m.contains("NativePointer")), "{diags:?}");
}
