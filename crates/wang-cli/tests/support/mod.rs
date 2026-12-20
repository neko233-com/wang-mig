use std::path::{Path, PathBuf};
use std::process::Command;

/// Keep the archive outside each disposable sandbox, as for the source file.
pub fn build_archive(dir: &Path, source: &str) -> PathBuf {
    let output = Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(dir)
        .args(["build-lib", "--format", "1", source, "-o", "app.wanglib"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    dir.join("app.wanglib")
}

/// The CLI reports archive installation on stderr before running the entry.
/// Strip only that banner, preserving all application output for exact checks.
pub fn app_stderr(stderr: &[u8], archive: bool) -> &[u8] {
    if !archive {
        return stderr;
    }
    assert!(stderr.starts_with(b"[wanglib] installed "), "{stderr:?}");
    let end = stderr
        .iter()
        .position(|&b| b == b'\n')
        .expect("missing banner newline");
    &stderr[end + 1..]
}

/// Reserve a directory no other test process or fixture owns. Wall clocks can
/// return the same tick to threads, and an older process ID can be reused.
#[allow(dead_code)]
pub fn exclusive_temp_dir(label: &str) -> PathBuf {
    use std::io::ErrorKind;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let parent = std::env::temp_dir();
    for _ in 0..128 {
        let slot = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!("wang-{label}-{}-{slot}", std::process::id()));
        match std::fs::create_dir(&path) {
            Ok(()) => return path,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create disposable Wang fixture directory: {error}"),
        }
    }
    panic!("could not reserve a disposable Wang fixture directory after 128 attempts");
}
