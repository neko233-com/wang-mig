//! One isolated AOT executable per test file. Compile and run at most -j
//! files concurrently, then report them in stable discovery order.
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(not(all(windows, target_arch = "x86_64")))]
use std::process::Command;
use std::time::Duration;
#[cfg(all(windows, target_arch = "x86_64"))]
mod windows_job;
use std::sync::atomic::{AtomicUsize, Ordering};
use wang_core::testing::{self, TestOptions};

#[cfg(all(windows, target_arch = "x86_64"))]
fn win64_execution_limit(requested: Option<Duration>) -> Duration {
    requested.unwrap_or(Duration::from_secs(60))
}

#[derive(Default)]
struct Report {
    passed: usize,
    failed: usize,
    unsupported: usize,
    attempted: usize,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    file_error: Option<String>,
}

fn scratch_dir() -> Result<PathBuf, String> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let root = std::env::temp_dir().join("wang-native-tests");
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    loop {
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = root.join(format!("{}-{sequence}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
}

// Stable cache identity for one selected test file. Hashing the complete
// build input (the test plus every imported source/manifest) avoids stale
// binaries when a dependency changes, not just the test file itself.
fn native_cache_key(
    file: &Path,
    filter: Option<&str>,
    options: TestOptions<'_>,
    build: &wang_core::driver::Build,
) -> Result<String, String> {
    let mut hash = Sha256::new();
    hash.update(b"wang-native-test-cache/1\0");
    hash.update(std::env::consts::OS.as_bytes());
    hash.update(b"\0");
    hash.update(std::env::consts::ARCH.as_bytes());
    hash.update(b"\0");
    hash.update(filter.unwrap_or("").as_bytes());
    hash.update(b"\0");
    hash.update(options.profile.unwrap_or("").as_bytes());
    hash.update(b"\0");
    if let Ok(exe) = std::env::current_exe() {
        if let Ok(meta) = std::fs::metadata(&exe) {
            hash.update(exe.to_string_lossy().as_bytes());
            hash.update(&meta.len().to_le_bytes());
            if let Ok(modified) = meta.modified() {
                if let Ok(elapsed) = modified.duration_since(std::time::UNIX_EPOCH) {
                    hash.update(&elapsed.as_nanos().to_le_bytes());
                }
            }
        }
    }
    for key in ["WANG_AOT_CC", "WANG_AOT_CFLAGS", "WANG_AOT_LDFLAGS"] {
        if let Ok(value) = std::env::var(key) {
            hash.update(key.as_bytes());
            hash.update(b"=");
            hash.update(value.as_bytes());
            hash.update(b"\0");
        }
    }
    let canonical = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    hash.update(canonical.to_string_lossy().as_bytes());
    hash.update(b"\0");
    let mut files = build.files.clone();
    files.sort();
    files.dedup();
    for source in files {
        hash.update(source.to_string_lossy().as_bytes());
        hash.update(b"\0");
        let bytes = std::fs::read(&source)
            .map_err(|e| format!("cannot hash native test input {}: {e}", source.display()))?;
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(&bytes);
    }
    let digest = hash.finalize();
    let mut key = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(key, "{byte:02x}");
    }
    Ok(key)
}

fn copy_native_executable(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let data = std::fs::read(from).map_err(|e| format!("cannot read {}: {e}", from.display()))?;
    std::fs::write(to, data).map_err(|e| format!("cannot write {}: {e}", to.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(to, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("cannot mark cached native test executable: {e}"))?;
    }
    Ok(())
}

fn cache_executable(cache_dir: &Path, key: &str, exe: &Path) -> Result<(), String> {
    std::fs::create_dir_all(cache_dir).map_err(|e| e.to_string())?;
    let suffix = if cfg!(windows) { ".exe" } else { ".bin" };
    let target = cache_dir.join(format!("{key}{suffix}"));
    if target.is_file() {
        return Ok(());
    }
    static TEMP: AtomicUsize = AtomicUsize::new(0);
    let temp = cache_dir.join(format!(
        ".{key}.{}.{}.tmp",
        std::process::id(),
        TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::copy(exe, &temp).map_err(|e| format!("cannot stage cached native test executable: {e}"))?;
    match std::fs::rename(&temp, &target) {
        Ok(()) => Ok(()),
        Err(_) if target.is_file() => {
            let _ = std::fs::remove_file(&temp);
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_file(&temp);
            Err(format!("cannot publish cached native test executable: {e}"))
        }
    }
}

fn result_row(line: &str) -> Option<(&str, &str)> {
    let (name, status) = line.strip_prefix("test ")?.rsplit_once(" ... ")?;
    matches!(status, "ok" | "FAILED").then_some((name, status))
}

// Presentation only, after checking the raw stream. The runtime's record
// separator closes an unterminated user line. Remove only the last separator
// immediately before a result, not the user's own trailing whitespace.
fn display_stdout(stdout: &str) -> String {
    let mut visible = String::with_capacity(stdout.len());
    for line in stdout.split_inclusive('\n') {
        if line.lines().next().and_then(result_row).is_some() {
            for boundary in ["\x1ewang-test/1\n", "\x1ewang-test/1\r\n"] {
                if visible.ends_with(boundary) {
                    visible.truncate(visible.len() - boundary.len());
                    if !visible.is_empty() && !visible.ends_with('\n') {
                        visible.push('\n');
                    }
                    break;
                }
            }
        }
        visible.push_str(line);
    }
    visible
}

// The runtime prints one terminal status per selected entry, including when
// a test assertion fails. Never infer success from an arbitrary substring.
fn check_results(stdout: &str, entries: &[(String, String)]) -> Result<(usize, usize), String> {
    let mut seen = 0;
    let mut failed = 0;
    for line in stdout.lines() {
        let Some((name, status)) = result_row(line) else {
            continue;
        };
        if entries.get(seen).map(|(_, n)| n.as_str()) != Some(name) {
            return Err(format!("unexpected native result: {name}"));
        }
        seen += 1;
        failed += usize::from(status == "FAILED");
    }
    if seen != entries.len() {
        return Err(format!(
            "incomplete native results: {seen}/{}",
            entries.len()
        ));
    }
    Ok((seen - failed, failed))
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn checked_capture(
    capture: &windows_job::Capture,
    entries: &[(String, String)],
) -> Result<(usize, usize), String> {
    if !capture.issues.is_empty() {
        return Err(capture.issues.join("; "));
    }
    let code = capture
        .status
        .and_then(|s| s.code())
        .ok_or("missing native exit status")?;
    let stdout = String::from_utf8_lossy(&capture.stdout);
    if !stdout.ends_with('\n') && stdout.lines().last().and_then(result_row).is_some() {
        return Err("unterminated native result row".into());
    }
    let (passed, failed) = check_results(&stdout, entries)?;
    if code != (failed != 0) as i32 {
        return Err(format!(
            "exit code {code} disagrees with {failed} failed cases"
        ));
    }
    Ok((passed, failed))
}

fn run_file(
    file: &Path,
    filter: Option<&str>,
    verbose: bool,
    options: TestOptions<'_>,
    runtime: &wang_aot::NativeTestRuntime,
    budget: Option<Duration>,
    cache_dir: Option<&Path>,
) -> Result<Report, String> {
    let build = testing::build_test(file, options.profile)?;
    let entries = wang_aot::select_tests(&build.program, filter)?;
    if entries.is_empty() {
        return Ok(Report::default());
    }
    let dir = scratch_dir()?;
    let mut report = Report {
        attempted: 1,
        ..Report::default()
    };
    let cache = match cache_dir {
        Some(root) => Some((root.to_path_buf(), native_cache_key(file, filter, options, &build)?)),
        None => None,
    };
    let suffix = if cfg!(windows) { ".exe" } else { ".bin" };
    let exe = if let Some((root, key)) = cache.as_ref() {
        let target = root.join(format!("{key}{suffix}"));
        if target.is_file() {
            let stem = format!("cached-{}", &key[..16]);
            let exe_name = if cfg!(windows) { format!("{stem}.exe") } else { stem };
            let copy = dir.join(exe_name);
            copy_native_executable(&target, &copy)?;
            copy
        } else {
            let built = match wang_aot::build_selected_tests_with_runtime(&build, &dir, filter, runtime) {
                Ok(exe) => exe,
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&dir);
                    if matches!(e.kind(), wang_aot::AotErrorKind::UnsupportedFeature) {
                        report.unsupported = 1;
                        report.stdout =
                            format!("native: {} unsupported: {e}\n", file.display()).into_bytes();
                        return Ok(report);
                    }
                    return Err(format!("native AOT build failed: {e}"));
                }
            };
            cache_executable(root, key, &built)?;
            built
        }
    } else {
        match wang_aot::build_selected_tests_with_runtime(&build, &dir, filter, runtime) {
            Ok(exe) => exe,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                if matches!(e.kind(), wang_aot::AotErrorKind::UnsupportedFeature) {
                    report.unsupported = 1;
                    report.stdout =
                        format!("native: {} unsupported: {e}\n", file.display()).into_bytes();
                    return Ok(report);
                }
                return Err(format!("native AOT build failed: {e}"));
            }
        }
    };
    #[cfg(all(windows, target_arch = "x86_64"))]
    let (output, passed, failed) = {
        let output = windows_job::Image::new(&exe).capture_native_test(win64_execution_limit(budget)).map_err(|e| {
            format!(
                "cannot start supervised {}: {e}; artifacts kept at {}",
                exe.display(),
                dir.display()
            )
        })?;
        match checked_capture(&output, &entries) {
            Ok((passed, failed)) => (output, passed, failed),
            Err(reason) => {
                // A partial stream is evidence, not a receipt for any case.
                let status = output
                    .status
                    .map_or_else(|| "unknown status".into(), |s| s.to_string());
                report.file_error = Some(format!(
                    "{reason} ({status}); artifacts kept at {}",
                    dir.display()
                ));
                report.stdout = output.stdout;
                report.stderr = output.stderr;
                return Ok(report);
            }
        }
    };
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    let (output, passed, failed) = {
        debug_assert!(budget.is_none());
        let output = Command::new(&exe)
            .output()
            .map_err(|e| format!("cannot run {}: {e}", exe.display()))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let (passed, failed) = check_results(&stdout, &entries).map_err(|reason| {
            format!(
                "{reason} ({}); {}\nartifacts kept at {}",
                output.status,
                String::from_utf8_lossy(&output.stderr),
                dir.display()
            )
        })?;
        (output, passed, failed)
    };
    report.passed = passed;
    report.failed = failed;
    report.stderr = output.stderr;
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    if !output.status.success() && failed == 0 {
        report.failed += 1;
        report.stderr.extend_from_slice(
            format!("native: {} exited with {}\n", file.display(), output.status).as_bytes(),
        );
    }
    if verbose || report.failed != 0 {
        report.stdout = display_stdout(&String::from_utf8_lossy(&output.stdout)).into_bytes();
    }
    if report.failed == 0 {
        let _ = std::fs::remove_dir_all(&dir);
    } else {
        report
            .stderr
            .extend_from_slice(format!("native: artifacts kept at {}\n", dir.display()).as_bytes());
    }
    Ok(report)
}

pub fn run(
    files: &[PathBuf],
    filter: Option<&str>,
    jobs: usize,
    verbose: bool,
    options: TestOptions<'_>,
    budget: Option<Duration>,
    cache_dir: Option<&Path>,
) -> Result<(), String> {
    if files.is_empty() && !options.strict {
        println!("no *.test.wang files found");
        return Ok(());
    }
    let runtime = wang_aot::NativeTestRuntime::default();
    let results = testing::parallel_files(files, jobs, |file| {
        run_file(file, filter, verbose, options, &runtime, budget, cache_dir)
    })?;
    let (mut passed, mut failed, mut unsupported, mut attempted) = (0, 0, 0, 0);
    let mut file_errors = 0;
    for (index, result) in results {
        match result {
            Ok(report) => {
                attempted += report.attempted;
                passed += report.passed;
                failed += report.failed;
                unsupported += report.unsupported;
                if verbose && report.attempted > 0 {
                    println!("== {} ==", files[index].display());
                }
                std::io::stdout()
                    .write_all(&report.stdout)
                    .map_err(|e| e.to_string())?;
                std::io::stderr()
                    .write_all(&report.stderr)
                    .map_err(|e| e.to_string())?;
                if let Some(reason) = report.file_error {
                    file_errors += 1;
                    if !report.stderr.is_empty() && !report.stderr.ends_with(b"\n") {
                        eprintln!();
                    }
                    eprintln!("native: {}: {reason}", files[index].display());
                }
            }
            Err(message) => {
                if cfg!(all(windows, target_arch = "x86_64")) {
                    file_errors += 1;
                } else {
                    failed += 1;
                }
                attempted += 1;
                eprintln!("native: {}: {message}", files[index].display());
            }
        }
    }
    if file_errors != 0 {
        println!("native: {passed} passed, {failed} failed, {unsupported} unsupported, {attempted} file(s), {file_errors} file error(s)");
        return Err(format!(
            "{file_errors} native test file(s) did not complete"
        ));
    }
    println!(
        "native: {passed} passed, {failed} failed, {unsupported} unsupported, {attempted} file(s)"
    );
    if failed > 0 {
        Err(format!("{failed} native test(s) failed"))
    } else if options.strict && (unsupported > 0 || passed == 0) {
        Err(format!(
            "incomplete native suite: {passed} passed, {unsupported} unsupported"
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn stock_win64_native_execution_is_bounded_without_an_override() {
        assert_eq!(win64_execution_limit(None), Duration::from_secs(60));
        for override_ms in [1, 90_000] {
            let requested = Duration::from_millis(override_ms);
            assert_eq!(win64_execution_limit(Some(requested)), requested);
        }
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn supervised_result_requires_complete_capture_and_matching_status() {
        use std::os::windows::process::ExitStatusExt;
        use std::process::ExitStatus;
        let entries = vec![("key".into(), "alpha".into())];
        let mut data = windows_job::Capture {
            status: Some(ExitStatus::from_raw(0)),
            stdout: b"test alpha ... ok\n".to_vec(),
            stderr: Vec::new(),
            issues: Vec::new(),
        };
        assert_eq!(checked_capture(&data, &entries), Ok((1, 0)));
        data.issues.push("incomplete capture".into());
        assert!(checked_capture(&data, &entries).is_err());
        data.issues.clear();
        data.status = Some(ExitStatus::from_raw(1));
        assert!(checked_capture(&data, &entries).is_err());
        data.stdout = b"test alpha ... FAILED\n".to_vec();
        assert_eq!(checked_capture(&data, &entries), Ok((0, 1)));
        for code in [0, 86, 259] {
            data.status = Some(ExitStatus::from_raw(code));
            assert!(checked_capture(&data, &entries).is_err());
        }
        data.status = None;
        assert!(checked_capture(&data, &entries).is_err());
        data.status = Some(ExitStatus::from_raw(1));
        data.stdout.pop();
        assert!(checked_capture(&data, &entries).is_err());
    }

    #[test]
    fn status_frames_do_not_own_user_lines_or_relax_result_checks() {
        let entries = vec![
            ("one".into(), "alpha".into()),
            ("two".into(), "beta".into()),
        ];
        let frame = "\x1ewang-test/1\n";
        let pass = "test alpha ... ok\n";
        let fail = "test beta ... FAILED\n";
        for (text, expected) in [
            ("", ""),
            ("progress", "progress\n"),
            ("progress  ", "progress  \n"),
            ("value\n\n", "value\n\n"),
            ("\r\n\r\n", "\r\n\r\n"),
            (frame, frame),
        ] {
            let raw = format!("{text}{frame}{pass}尾声{frame}{fail}");
            assert_eq!(check_results(&raw, &entries), Ok((1, 1)));
            assert_eq!(
                display_stdout(&raw),
                format!("{expected}{pass}尾声\n{fail}")
            );
        }
        let legacy = format!("\n{pass}note\n\n{fail}");
        assert_eq!(check_results(&legacy, &entries), Ok((1, 1)));
        assert_eq!(display_stdout(&legacy), legacy);
        assert_eq!(
            display_stdout("one\x1ewang-test/1\r\ntest alpha ... ok\r\n"),
            "one\ntest alpha ... ok\r\n"
        );
        for invalid in [
            format!("noise{pass}{fail}"),
            format!("{frame}{pass}"),
            format!("{frame}{fail}{frame}{pass}"),
            format!("{frame}{pass}{frame}{pass}{frame}{fail}"),
        ] {
            assert!(check_results(&invalid, &entries).is_err(), "{invalid}");
        }
    }

    #[test]
    fn detects_partial_duplicate_and_unexpected_results() {
        let expected = vec![("key".into(), "alpha".into())];
        assert!(check_results("noise ... ok\n", &expected).is_err());
        assert!(check_results("test beta ... ok\n", &expected).is_err());
        assert!(check_results("test alpha ... ok\ntest alpha ... ok\n", &expected).is_err());
        assert_eq!(
            check_results("test alpha ... FAILED\n", &expected),
            Ok((0, 1))
        );
    }
}

#[cfg(all(test, windows, target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn capture_native_fixture(path: &Path) -> Result<(i32, Vec<u8>, Vec<u8>), String> {
    let capture = windows_job::Image::new(path)
        .capture(Some(Duration::from_secs(5))).map_err(|error| error.to_string())?;
    if !capture.issues.is_empty() {
        return Err(capture.issues.join("; "));
    }
    let exit = capture.status.and_then(|status| status.code())
        .ok_or("missing genuine native exit")?;
    Ok((exit, capture.stdout, capture.stderr))
}
