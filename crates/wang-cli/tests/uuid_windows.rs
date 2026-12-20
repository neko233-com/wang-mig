//! UUID field and clock checks; do not require identical random bytes.
#![cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]

#[allow(dead_code)]
mod support;
#[path = "../../wang-aot/build_support/windows_types.rs"]
mod windows_types;
#[path = "../src/native_test/windows_job.rs"]
mod windows_job;

use object::{Architecture, BinaryFormat, NameOrOrdinal, Object};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{env, fs};
use windows_job::{Capture, Image};

const CLI: &str = env!("CARGO_BIN_EXE_wang");

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let Ok(parent) = fs::canonicalize(env::temp_dir()) else {
            return;
        };
        if fs::canonicalize(&self.0).is_ok_and(|p| p.parent() == Some(parent.as_path())) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn run(dir: &Path, exe: &Path, args: &str) -> Capture {
    let mut vars: BTreeMap<&str, OsString> = BTreeMap::new();
    for key in ["SYSTEMROOT", "WINDIR", "PATH", "USERPROFILE", "LOCALAPPDATA"] {
        if let Some(value) = env::var_os(key) {
            vars.insert(key, value);
        }
    }
    vars.insert("TEMP", dir.as_os_str().to_owned());
    vars.insert("TMP", dir.as_os_str().to_owned());
    vars.insert("WANG_HOME", dir.join("home").into());
    let mut block = Vec::new();
    for (key, value) in vars {
        block.extend(key.encode_utf16());
        block.push(b'=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    let mut image = Image::new(exe);
    image.tail = args;
    image.cwd = Some(dir);
    image.environment = Some(&block);
    let output = image.capture(Some(Duration::from_secs(20))).unwrap();
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.issues.is_empty(), "{args}: {:?} {err}", output.issues);
    assert_eq!(output.status.unwrap().code(), Some(0), "{args}: {err}");
    output
}

// Reject a stale Cargo image before running any Wang program. The self-linker
// embeds the original COFF object including its input marker, not just PE code.
fn current_cli() -> &'static Path {
    let path = Path::new(CLI);
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../wang-aot/src");
    let list = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../wang-aot/build_support/windows_types.inputs");
    let marker = windows_types::marker(&src, &list).unwrap();
    let bytes = fs::read(path).unwrap();
    assert!(
        bytes.windows(marker.len()).any(|s| s == marker.as_bytes()),
        "missing {marker}: regenerate the Windows types object and rebuild the CLI"
    );
    eprintln!("UUID CLI SHA-256 {:X}, {marker}", Sha256::digest(&bytes));
    path
}

fn build(dir: &Path) -> PathBuf {
    run(dir, Path::new(CLI), "build main.wang --no-plugins -o native");
    let out = dir.join("native");
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object());
    let file = pack["retention"]["image"]["file"].as_str().unwrap();
    assert_eq!(
        Path::new(file).file_name().and_then(|s| s.to_str()),
        Some(file)
    );
    let exe = out.join(file);
    let bytes = fs::read(&exe).unwrap();
    let pe = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(pe.format(), BinaryFormat::Pe);
    assert_eq!(pe.architecture(), Architecture::X86_64);
    let imports = pe
        .imports()
        .unwrap()
        .collect::<object::Result<Vec<_>>>()
        .unwrap();
    for symbol in [
        "LoadLibraryExW",
        "GetProcAddress",
        "FreeLibrary",
        "GetSystemTimeAsFileTime",
    ] {
        assert!(
            imports
                .iter()
                .any(|item| item.library().eq_ignore_ascii_case(b"kernel32.dll")
                    && matches!(item.name(), NameOrOrdinal::Name(s) if s == symbol.as_bytes())),
            "missing UUID path: {symbol}"
        );
    }
    let rng = b"BCryptGenRandom\0";
    assert!(bytes.windows(rng.len()).any(|s| s == rng));
    eprintln!("UUID PE SHA-256 {:X}", Sha256::digest(&bytes));
    exe
}

fn fields(text: &[u8], version: u8) -> [u8; 16] {
    assert_eq!(text.len(), 36);
    let mut raw = [0u8; 16];
    let mut n = 0usize;
    for (i, &byte) in text.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            assert_eq!(byte, b'-');
            continue;
        }
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            _ => panic!("not a lowercase hex digit at {i}"),
        };
        raw[n / 2] = (raw[n / 2] << 4) | digit;
        n += 1;
    }
    assert_eq!(raw[6] >> 4, version);
    assert_eq!(raw[8] >> 6, 2);
    raw
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn check(label: &str, dir: &Path, exe: &Path, args: &str, archive: bool) {
    let elapsed = Instant::now();
    let start = unix_ms();
    let result = run(dir, exe, args);
    let end = unix_ms();
    // Permit a clock step in either direction, including a correction just
    // before exit, plus coarse Windows FILETIME vs the host's precise clock.
    let pad = elapsed.elapsed().as_millis() as u64 + 32;
    let low = start.min(end).saturating_sub(pad);
    let high = start.max(end) + pad;
    let stderr = support::app_stderr(&result.stderr, archive);
    assert!(stderr.is_empty(), "{label}: {stderr:?}");
    let lines = result.stdout.chunks_exact(37);
    assert_eq!(lines.len(), 128);
    assert!(lines.remainder().is_empty());

    let mut seen = BTreeSet::new();
    let mut tails = BTreeSet::new();
    for (i, line) in lines.enumerate() {
        assert_eq!(line[36], b'\n');
        let version = if i % 2 == 0 { 4 } else { 7 };
        let raw = fields(&line[..36], version);
        assert!(seen.insert(raw), "{label} repeated v{version} at {i}");
        if version == 7 {
            let mut stamp = [0u8; 8];
            stamp[2..].copy_from_slice(&raw[..6]);
            let value = u64::from_be_bytes(stamp);
            let offset = value.wrapping_sub(low) & 0xffff_ffff_ffff;
            assert!(
                offset <= high - low,
                "{label} v7 item {i}: {value} outside [{low}, {high}]"
            );
            let tail: [u8; 10] = raw[6..].try_into().unwrap();
            assert!(tails.insert(tail), "{label}: repeated v7 tail at {i}");
        }
    }
    eprintln!(
        "{label}: 64 v4 + 64 v7, {} distinct v7 tails, window [{low}, {high}], {} bytes, SHA-256 {:X}",
        tails.len(),
        result.stdout.len(),
        Sha256::digest(&result.stdout)
    );
}

#[test]
fn uuid_fields_in_source_cold_archive_and_win64_pe() {
    let cli = current_cli();
    let scratch = Scratch(support::exclusive_temp_dir("uuid-windows"));
    let dir = &scratch.0;
    let source = dir.join("main.wang");
    fs::write(&source, include_str!("support/UuidWindows.wang")).unwrap();
    check("VM", dir, cli, "run main.wang", false);
    run(dir, cli, "build-lib --format 1 main.wang -o ids.wanglib");
    let exe = build(dir);

    let cold = dir.join("cold");
    fs::create_dir(&cold).unwrap();
    let archive = cold.join("ids.wanglib");
    fs::copy(dir.join("ids.wanglib"), &archive).unwrap();
    fs::remove_file(&source).unwrap();
    assert!(!source.try_exists().unwrap());
    assert_eq!(fs::read_dir(&cold).unwrap().count(), 1);
    let bytes = fs::read(&archive).unwrap();
    let header: wang_core::wanglib::LibHeader =
        serde_json::from_slice(bytes.strip_prefix(b"WANGLIB\x01").unwrap()).unwrap();
    assert_eq!(header.abi, 2);
    eprintln!("cold archive ABI 2 SHA-256 {:X}", Sha256::digest(&bytes));
    check("archive VM", &cold, cli, "run ids.wanglib", true);
    check("PE", dir, &exe, "", false);
}
