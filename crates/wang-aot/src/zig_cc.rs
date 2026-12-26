//! Zero-preinstalled-toolchain cross C compiler for Linux targets (`zig cc`).
//!
//! Resolution order:
//! 1. Explicit `TARGET_CC` / `CC_<triple>` are handled by the caller and never
//!    reach this module.
//! 2. `WANG_ZIG` (or `ZIG`) executable path, then `zig` on `PATH`.
//! 3. Cached pinned Zig 0.14.1 under `<wang tools>/zig/zig-<arch>-<os>-0.14.1`.
//! 4. Download the official Zig 0.14.1 archive (parallel HTTP Range parts when the
//!    server supports ranges, falling back to a single stream), verify SHA-256,
//!    extract with the system `tar` (bsdtar on Windows handles `.zip` and
//!    `.tar.xz`), and move it into the cache directory under a directory lock.
//!
//! Set `WANG_ZIG_AUTO_DOWNLOAD=0` to forbid network downloads.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use target_lexicon::{Environment, OperatingSystem, Triple};

use crate::AotError;

const ZIG_VERSION: &str = "0.14.1";

struct ZigDist {
    plat: &'static str,
    archive_ext: &'static str,
    inner_dir: &'static str,
    sha256: &'static str,
}

fn host_dist() -> Option<ZigDist> {
    let (plat, archive_ext, inner_dir, sha256) =
        if cfg!(all(target_arch = "x86_64", target_os = "linux")) {
            (
                "x86_64-linux",
                "tar.xz",
                "zig-x86_64-linux-0.14.1",
                "24aeeec8af16c381934a6cd7d95c807a8cb2cf7df9fa40d359aa884195c4716c",
            )
        } else if cfg!(all(target_arch = "aarch64", target_os = "linux")) {
            (
                "aarch64-linux",
                "tar.xz",
                "zig-aarch64-linux-0.14.1",
                "f7a654acc967864f7a050ddacfaa778c7504a0eca8d2b678839c21eea47c992b",
            )
        } else if cfg!(all(target_arch = "x86_64", target_os = "windows")) {
            (
                "x86_64-windows",
                "zip",
                "zig-x86_64-windows-0.14.1",
                "554f5378228923ffd558eac35e21af020c73789d87afeabf4bfd16f2e6feed2c",
            )
        } else if cfg!(all(target_arch = "x86_64", target_os = "macos")) {
            (
                "x86_64-macos",
                "tar.xz",
                "zig-x86_64-macos-0.14.1",
                "b0f8bdfb9035783db58dd6c19d7dea89892acc3814421853e5752fe4573e5f43",
            )
        } else if cfg!(all(target_arch = "aarch64", target_os = "macos")) {
            (
                "aarch64-macos",
                "tar.xz",
                "zig-aarch64-macos-0.14.1",
                "39f3dc5e79c22088ce878edc821dedb4ca5a1cd9f5ef915e9b3cc3053e8faefa",
            )
        } else {
            return None;
        };
    Some(ZigDist {
        plat,
        archive_ext,
        inner_dir,
        sha256,
    })
}

fn zig_exe_name() -> &'static str {
    if cfg!(windows) {
        "zig.exe"
    } else {
        "zig"
    }
}

fn tools_root() -> PathBuf {
    if let Ok(p) = env::var("WANG_ZIG_CACHE_DIR") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    if let Ok(h) = env::var("WANG_HOME") {
        if !h.trim().is_empty() {
            return PathBuf::from(h).join("tools").join("zig");
        }
    }
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".wang").join("tools").join("zig")
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    for dir in env::split_paths(&path) {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Map a Linux Rust triple to a `zig cc -target` string.
/// GNU targets pin glibc 2.39 so cross products meet the Ubuntu 24.04 LTS baseline.
pub(crate) fn zig_target_string(target: &Triple) -> Option<String> {
    if target.operating_system != OperatingSystem::Linux {
        return None;
    }
    let arch = match target.architecture.to_string().as_str() {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        _ => return None,
    };
    let abi = match target.environment {
        Environment::Musl => "musl",
        Environment::Gnu => "gnu.2.39",
        _ => return None,
    };
    Some(format!("{arch}-linux-{abi}"))
}

/// 固定版本的缓存 Zig 优先于 PATH 上任意版本，保证 glibc 静态交叉链接可复现。
fn choose_cached_before_path(cached: Option<PathBuf>, on_path: Option<PathBuf>) -> Option<PathBuf> {
    cached.or(on_path)
}

/// Locate or fetch `zig` and return `(zig_binary, zig_target_string)`.
pub(crate) fn resolve(target: &Triple) -> Result<(PathBuf, String), AotError> {
    let ztarget = zig_target_string(target).ok_or_else(|| {
        AotError::config(format!(
            "zig cc cross bootstrap does not support target {target}; set TARGET_CC"
        ))
    })?;
    if let Ok(p) = env::var("WANG_ZIG") {
        if !p.trim().is_empty() {
            return Ok((PathBuf::from(p), ztarget));
        }
    }
    if let Ok(p) = env::var("ZIG") {
        if !p.trim().is_empty() {
            return Ok((PathBuf::from(p), ztarget));
        }
    }
    let exe_name = zig_exe_name();
    let dist = host_dist().ok_or_else(|| {
        AotError::toolchain_missing(
            format!("no cross C compiler for {target} and no bundled zig archive for this host"),
            "install zig on PATH or set TARGET_CC (or CC_<triple>)".to_string(),
        )
    })?;
    let root = tools_root();
    let cached_zig = root.join(dist.inner_dir).join(exe_name);
    if let Some(path) = choose_cached_before_path(
        cached_zig.is_file().then(|| cached_zig.clone()),
        find_on_path(exe_name),
    ) {
        return Ok((path, ztarget));
    }

    let auto_dl = env::var("WANG_ZIG_AUTO_DOWNLOAD").unwrap_or_default();
    if auto_dl == "0" || auto_dl.eq_ignore_ascii_case("false") {
        return Err(AotError::toolchain_missing(
            format!("zig not found and auto download disabled for cross target {target}"),
            "install zig on PATH, set TARGET_CC, or enable WANG_ZIG_AUTO_DOWNLOAD".to_string(),
        ));
    }

    fs::create_dir_all(&root).map_err(|e| {
        AotError::toolchain_failure(format!("cannot create zig cache {}: {e}", root.display()))
    })?;
    let lock_dir = root.join(format!(".lock-{}", dist.inner_dir));
    let deadline = Instant::now() + Duration::from_secs(1800);
    loop {
        match fs::create_dir(&lock_dir) {
            Ok(()) => break,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if cached_zig.is_file() {
                    return Ok((cached_zig, ztarget));
                }
                if Instant::now() > deadline {
                    return Err(AotError::toolchain_failure(format!(
                        "timed out waiting for zig bootstrap lock {}",
                        lock_dir.display()
                    )));
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(e) => {
                return Err(AotError::toolchain_failure(format!(
                    "cannot acquire zig bootstrap lock {}: {e}",
                    lock_dir.display()
                )))
            }
        }
    }
    let result = download_and_extract(&root, &dist);
    let _ = fs::remove_dir(&lock_dir);
    match result {
        Ok(()) if cached_zig.is_file() => Ok((cached_zig, ztarget)),
        Ok(()) => Err(AotError::toolchain_failure(format!(
            "zig archive extracted but {} is missing",
            cached_zig.display()
        ))),
        Err(e) => Err(e),
    }
}

fn curl_program() -> PathBuf {
    #[cfg(windows)]
    {
        let sys = env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let sys_curl = sys.join("System32").join("curl.exe");
        if sys_curl.is_file() {
            return sys_curl;
        }
    }
    PathBuf::from("curl")
}

fn tar_program() -> PathBuf {
    #[cfg(windows)]
    {
        let sys = env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let sys_tar = sys.join("System32").join("tar.exe");
        if sys_tar.is_file() {
            return sys_tar;
        }
    }
    PathBuf::from("tar")
}


fn hidden_command(program: &Path) -> Command {
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

fn probe_total_size(url: &str, stage: &Path) -> Option<u64> {
    let hdr = stage.join("probe.headers");
    let body = stage.join("probe.byte");
    let out = hidden_command(&curl_program())
        .args(["-fsSL", "--connect-timeout", "15", "--max-time", "60", "-r", "0-0", "-D"])
        .arg(&hdr)
        .arg("-o")
        .arg(&body)
        .arg(url)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = fs::read_to_string(&hdr).ok()?;
    let mut total = None;
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("content-range:") {
            if let Some((_, size_str)) = rest.trim().rsplit_once('/') {
                if let Ok(n) = size_str.trim().parse::<u64>() {
                    total = Some(n);
                }
            }
        }
    }
    total
}

/// Download via 16 concurrent HTTP Range parts when the server supports ranges
/// and the archive is >= 4 MiB. Returns false on any failure (caller falls back
/// to single-stream curl). Full-archive SHA-256 is verified by the caller.
fn download_parallel(url: &str, archive: &Path, stage: &Path) -> bool {
    let Some(total) = probe_total_size(url, stage) else {
        return false;
    };
    if total < 4 * 1024 * 1024 {
        return false;
    }
    eprintln!("wang-aot: parallel range download (16 parts, {total} bytes)");
    const PARTS: u64 = 16;
    let chunk = total.div_ceil(PARTS);
    let mut children = Vec::new();
    let mut expected = Vec::new();
    let mut paths = Vec::new();
    for i in 0..PARTS {
        let start = i * chunk;
        if start >= total {
            continue;
        }
        let end = ((i + 1) * chunk - 1).min(total - 1);
        let part_path = stage.join(format!("part_{i:03}"));
        let range = format!("{start}-{end}");
        let Ok(child) = hidden_command(&curl_program())
            .args([
                "-fsSL", "--retry", "5", "--retry-all-errors",
                "--connect-timeout", "20", "--max-time", "1800",
                "-r", &range, "-o",
            ])
            .arg(&part_path)
            .arg(url)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
        else {
            return false;
        };
        children.push(child);
        expected.push(end - start + 1);
        paths.push(part_path);
    }
    let mut all_ok = true;
    for mut child in children {
        match child.wait() {
            Ok(st) if st.success() => {}
            _ => all_ok = false,
        }
    }
    if !all_ok {
        return false;
    }
    for (path, want) in paths.iter().zip(expected.iter()) {
        match fs::metadata(path) {
            Ok(m) if m.len() == *want => {}
            _ => return false,
        }
    }
    let Ok(mut out) = fs::File::create(archive) else {
        return false;
    };
    for path in &paths {
        let Ok(mut f) = fs::File::open(path) else {
            return false;
        };
        if io::copy(&mut f, &mut out).is_err() {
            return false;
        }
    }
    drop(out);
    let merged_ok = fs::metadata(archive).map(|m| m.len() == total).unwrap_or(false);
    for path in &paths {
        let _ = fs::remove_file(path);
    }
    merged_ok
}

fn download_and_extract(root: &Path, dist: &ZigDist) -> Result<(), AotError> {
    let archive_name = format!("zig-{}-{}.{}", dist.plat, ZIG_VERSION, dist.archive_ext);
    let base_url = env::var("WANG_ZIG_BASE_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("https://ziglang.org/download/{ZIG_VERSION}"));
    let url = if base_url.ends_with(&archive_name) {
        base_url
    } else {
        format!("{base_url}/{archive_name}")
    };
    let stage = root.join(format!(".dl-{}-{}", dist.plat, std::process::id()));
    let _ = fs::remove_dir_all(&stage);
    fs::create_dir_all(&stage).map_err(|e| {
        AotError::toolchain_failure(format!(
            "cannot create zig staging {}: {e}",
            stage.display()
        ))
    })?;
    let archive = stage.join(&archive_name);
    eprintln!("wang-aot: fetching cross C toolchain {url} (cached after first download)");

    if !download_parallel(&url, &archive, &stage) {
        let curl_out = hidden_command(&curl_program())
            .args([
                "-fL",
                "--retry",
                "5",
                "--connect-timeout",
                "20",
                "--max-time",
                "3600",
                "-o",
            ])
            .arg(&archive)
            .arg(&url)
            .output()
            .map_err(|e| {
                AotError::toolchain_failure(format!("cannot run curl for zig download: {e}"))
            })?;
        if !curl_out.status.success() {
            let _ = fs::remove_dir_all(&stage);
            return Err(AotError::toolchain_failure(format!(
                "zig download failed from {url}: {}",
                String::from_utf8_lossy(&curl_out.stderr)
            )));
        }
    }

    let bytes = fs::read(&archive).map_err(|e| {
        AotError::toolchain_failure(format!("cannot read downloaded zig archive: {e}"))
    })?;
    let digest = format!("{:x}", Sha256::digest(&bytes));
    if !digest.eq_ignore_ascii_case(dist.sha256) {
        let _ = fs::remove_dir_all(&stage);
        return Err(AotError::toolchain_failure(format!(
            "zig archive SHA-256 mismatch: expected {}, got {digest}",
            dist.sha256
        )));
    }

    let tar_out = hidden_command(&tar_program())
        .arg("-xf")
        .arg(&archive)
        .arg("-C")
        .arg(&stage)
        .output()
        .map_err(|e| AotError::toolchain_failure(format!("cannot run tar to unpack zig: {e}")))?;
    if !tar_out.status.success() {
        let _ = fs::remove_dir_all(&stage);
        return Err(AotError::toolchain_failure(format!(
            "unpack zig archive failed: {}",
            String::from_utf8_lossy(&tar_out.stderr)
        )));
    }
    let extracted = stage.join(dist.inner_dir);
    let dest = root.join(dist.inner_dir);
    if !dest.is_dir() {
        fs::rename(&extracted, &dest).map_err(|e| {
            AotError::toolchain_failure(format!(
                "cannot move unpacked zig to {}: {e}",
                dest.display()
            ))
        })?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let zexe = dest.join(zig_exe_name());
        let _ = fs::set_permissions(&zexe, fs::Permissions::from_mode(0o755));
    }
    let _ = fs::remove_dir_all(&stage);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zig_target_pins_gnu_2_39_and_musl() {
        let t1 = "x86_64-unknown-linux-gnu".parse::<Triple>().unwrap();
        assert_eq!(
            zig_target_string(&t1).as_deref(),
            Some("x86_64-linux-gnu.2.39")
        );
        let t2 = "x86_64-unknown-linux-musl".parse::<Triple>().unwrap();
        assert_eq!(zig_target_string(&t2).as_deref(), Some("x86_64-linux-musl"));
        let t3 = "aarch64-unknown-linux-gnu".parse::<Triple>().unwrap();
        assert_eq!(
            zig_target_string(&t3).as_deref(),
            Some("aarch64-linux-gnu.2.39")
        );
        let win = "x86_64-pc-windows-msvc".parse::<Triple>().unwrap();
        assert!(zig_target_string(&win).is_none());
    }

    #[test]
    fn host_dist_archive_and_inner_dir_are_consistent() {
        let d = host_dist().expect("supported host for unit test runner");
        let archive_name = format!("zig-{}-{}.{}", d.plat, ZIG_VERSION, d.archive_ext);
        assert!(archive_name.starts_with(&format!("zig-{}-", d.plat)));
        assert!(archive_name.ends_with(".tar.xz") || archive_name.ends_with(".zip"));
        assert_eq!(d.inner_dir, format!("zig-{}-{}", d.plat, ZIG_VERSION));
        assert_eq!(d.sha256.len(), 64);
    }
}

#[cfg(test)]
mod tests {
    use super::choose_cached_before_path;
    use std::path::PathBuf;

    #[test]
    fn pinned_cached_zig_wins_over_unpinned_path_zig() {
        let pinned = PathBuf::from("/cache/zig-0.14.1/zig");
        let on_path = PathBuf::from("/usr/local/bin/zig");
        assert_eq!(
            choose_cached_before_path(Some(pinned.clone()), Some(on_path.clone())),
            Some(pinned)
        );
        assert_eq!(
            choose_cached_before_path(None, Some(on_path.clone())),
            Some(on_path)
        );
        assert_eq!(choose_cached_before_path(None, None), None);
    }
}
