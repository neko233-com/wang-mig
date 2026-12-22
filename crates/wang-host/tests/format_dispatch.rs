use std::ffi::CString;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use wang_host::wang_host_run;
use wang_core::driver::{build_sources, Build};
use wang_core::wanglib::ArchiveTarget;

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

#[test]
fn run_executes_wbc_executable_archive() {
    let path: PathBuf = std::env::temp_dir().join(format!(
        "wang-host-wbc-{}-{}.wanglib",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let project = build_sources(
        "main.wang",
        &[("main.wang".into(), "fn main() -> int64 { return 19; }".into())],
    )
    .unwrap();
    let build = Build::from_checked(project, PathBuf::from("."), "wbc-host", "0.1.0");
    let (_image, bytes, report) = wang_core::hybrid::build::build_wbc_executable(
        &build,
        ArchiveTarget::Server,
    )
    .unwrap();
    assert!(report.aot_only.is_empty(), "unexpected aot_only: {:?}", report.aot_only);
    fs::write(&path, &bytes).unwrap();
    let c_path = CString::new(path.to_string_lossy().as_bytes()).unwrap();

    let code = wang_host_run(c_path.as_ptr());

    let _ = fs::remove_file(&path);
    assert_eq!(code, 19);
}

#[test]
fn run_rejects_legacy_source_archive_before_install() {
    let path: PathBuf = std::env::temp_dir().join(format!(
        "wang-host-legacy-{}-{}.wanglib",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&path, b"WANGLIB\x01{\"format\":\"wanglib/1\"}").unwrap();
    let c_path = CString::new(path.to_string_lossy().as_bytes()).unwrap();

    let code = wang_host_run(c_path.as_ptr());

    let _ = fs::remove_file(&path);
    assert_eq!(code, 2);
}
