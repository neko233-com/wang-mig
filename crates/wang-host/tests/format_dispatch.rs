use std::ffi::CString;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use wang_host::wang_host_run;

static NEXT: AtomicUsize = AtomicUsize::new(0);

#[test]
fn run_rejects_binary_wanglib2_before_install() {
    let path: PathBuf = std::env::temp_dir().join(format!(
        "wang-host-format2-{}-{}.wanglib",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&path, b"WANGLIB\x02binary-hybrid-payload").unwrap();
    let c_path = CString::new(path.to_string_lossy().as_bytes()).unwrap();

    let code = wang_host_run(c_path.as_ptr());

    let _ = fs::remove_file(&path);
    assert_eq!(code, 2);
}
