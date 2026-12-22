use std::path::{Path, PathBuf};

fn resolve(dir: &Path, value: impl AsRef<Path>) -> PathBuf {
    let value = value.as_ref();
    if value.is_absolute() {
        value.to_path_buf()
    } else {
        dir.join(value)
    }
}

/// Build a final WBC executable `.wanglib` fixture (`WANGWBC1`) through
/// `wang-core`. Unlike `build-lib`, this includes and exports `main`, so CLI
/// `run` executes it without any legacy source-archive loader.
pub fn try_wbc_archive_to(
    dir: &Path,
    input: &str,
    out: impl AsRef<Path>,
    target: &str,
) -> Result<PathBuf, String> {
    let input = resolve(dir, input);
    let out = resolve(dir, out);
    let target = wang_core::wanglib::ArchiveTarget::parse_library_option(target)?;
    let project = wang_core::manifest::Project::discover(&input)?;
    let build = wang_core::driver::build_project(&project, None)
        .map_err(|diagnostics| wang_core::source::render_diagnostics(&diagnostics))?;
    let (image, bytes, report) =
        wang_core::hybrid::build::build_wbc_executable(&build, target)
            .map_err(|error| format!("WBC executable build failed: {error}"))?;
    let has_main_method = image
        .image
        .methods
        .iter()
        .any(|method| method.name == "main" && method.code.is_some());
    let has_main_export = image
        .image
        .exports
        .iter()
        .any(|entry| entry.name == "main" || entry.name.ends_with(".main"));
    if !has_main_method || !has_main_export {
        let reason = report
            .aot_only
            .iter()
            .find(|item| item.key.ends_with("::main"))
            .map(|item| format!(": {}", item.reason))
            .unwrap_or_default();
        let all: Vec<String> = report
            .aot_only
            .iter()
            .map(|item| format!("{}: {}", item.key, item.reason))
            .collect();
        return Err(format!(
            "WBC executable fixture has no lowered/exported `main`{reason}; aot_only={all:?}"
        ));
    }
    if let Some(parent) = out.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create archive output directory {}: {error}", parent.display()))?;
    }
    std::fs::write(&out, &bytes)
        .map_err(|error| format!("cannot write WBC archive {}: {error}", out.display()))?;
    Ok(out)
}

#[allow(dead_code)]
pub fn wbc_archive(dir: &Path, input: &str, out: &str) -> PathBuf {
    match try_wbc_archive_to(dir, input, out, "server") {
        Ok(path) => path,
        Err(message) => panic!("WBC archive fixture failed: {message}"),
    }
}

#[allow(dead_code)]
pub fn wbc_archive_to(
    dir: &Path,
    input: &str,
    out: impl AsRef<Path>,
    target: &str,
) -> PathBuf {
    match try_wbc_archive_to(dir, input, out, target) {
        Ok(path) => path,
        Err(message) => panic!("WBC archive fixture failed: {message}"),
    }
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
