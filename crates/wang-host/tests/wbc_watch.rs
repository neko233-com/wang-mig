use std::ffi::CString;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use wang_core::driver::{build_sources, Build};
use wang_core::wanglib::ArchiveTarget;
use wang_host::wang_host_run_watch;

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Fixture {
    path: PathBuf,
    staged: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_file(&self.staged);
        if let Some(parent) = self.path.parent() {
            let _ = fs::remove_dir(parent);
        }
    }
}

fn wbc(source: &str) -> Vec<u8> {
    let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let build = Build::from_checked(project, PathBuf::from("."), "wbc-watch-host", "0.1.0");
    let (_image, bytes, report) =
        wang_core::hybrid::build::build_wbc_executable(&build, ArchiveTarget::Server).unwrap();
    assert!(
        report.aot_only.is_empty(),
        "unexpected aot_only: {:?}",
        report.aot_only
    );
    bytes
}

#[test]
fn watch_reloads_validated_wbc_replacement_and_stops_when_main_exits() {
    let dir = std::env::temp_dir().join(format!(
        "wang-host-wbc-watch-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let fixture = Fixture {
        path: dir.join("service.wanglib"),
        staged: dir.join("staged.wanglib"),
    };
    const FIRST: &str = r#"
hot var waited: int = 0;
fn main() -> int {
    while (waited < 3000) {
        waited += 1;
        Time.SleepMs(1);
    }
    return 91;
}
"#;
    const SECOND: &str = r#"
hot var waited: int = 0;
fn main() -> int { return 37; }
"#;
    fs::write(&fixture.path, wbc(FIRST)).unwrap();
    let staged = fixture.staged.clone();
    let live = fixture.path.clone();
    let controller = thread::spawn(move || {
        thread::sleep(Duration::from_millis(250));
        fs::write(&staged, wbc(SECOND)).unwrap();
        fs::rename(&staged, &live).unwrap();
    });
    let c_path = CString::new(fixture.path.to_str().unwrap()).unwrap();
    let code = wang_host_run_watch(c_path.as_ptr());
    controller.join().unwrap();
    assert_eq!(code, 37);
}

#[test]
fn watch_rejects_legacy_source_archive_before_starting_watcher() {
    let dir = std::env::temp_dir().join(format!(
        "wang-host-wbc-watch-legacy-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("legacy.wanglib");
    fs::write(&path, b"WANGLIB\x01{\"format\":\"wanglib/1\"}").unwrap();
    let c_path = CString::new(path.to_str().unwrap()).unwrap();
    let code = wang_host_run_watch(c_path.as_ptr());
    let _ = fs::remove_file(&path);
    let _ = fs::remove_dir(&dir);
    assert_eq!(code, 2);
}
