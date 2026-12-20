//! Scalar float64 extrema: integer-only oracle, fresh archive and self-linked Win64.
#![cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]

#[allow(dead_code)]
mod support;
#[path = "../src/native_test/windows_job.rs"]
mod windows_job;

use object::{Architecture, BinaryFormat, Object};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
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
    eprintln!("extrema PE SHA-256 {:X}", Sha256::digest(&bytes));
    exe
}

// Use the sign and monotonically ordered magnitude, not any float min/max
// implementation. Inverting negative words also places -0 just before +0.
const SIGN: u64 = 1 << 63;
const INF: u64 = 0x7ff0_0000_0000_0000;
const NAN: u64 = 0x7ff8_0000_0000_0000;
const LOW_NORMAL: u64 = 1 << 52;
const TWELVE: u64 = 0x4028_0000_0000_0000;
const NEG_THREE: u64 = 0xc008_0000_0000_0000;
const SAMPLES: [u64; 16] = [
    0,
    SIGN,
    1,
    SIGN | 1,
    LOW_NORMAL - 1,
    SIGN | (LOW_NORMAL - 1),
    LOW_NORMAL,
    SIGN | LOW_NORMAL,
    TWELVE,
    NEG_THREE,
    INF - 1,
    SIGN | (INF - 1),
    INF,
    SIGN | INF,
    NAN,
    SIGN | NAN | 0x42,
];

fn key(bits: u64) -> u64 {
    if bits & SIGN == 0 {
        bits | SIGN
    } else {
        !bits
    }
}

fn bounds(a: u64, b: u64) -> [u64; 2] {
    match ((a & !SIGN) > INF, (b & !SIGN) > INF) {
        (true, true) => [NAN, NAN],
        (true, false) => [b, b],
        (false, true) => [a, a],
        (false, false) if key(a) <= key(b) => [a, b],
        (false, false) => [b, a],
    }
}

fn oracle() -> String {
    use std::fmt::Write;
    let mut expected = String::new();
    for a in SAMPLES {
        for b in SAMPLES {
            for word in bounds(a, b) {
                writeln!(expected, "{word}").unwrap();
            }
        }
    }
    // Independent endpoints for the two four-sample reductions.
    for word in [NEG_THREE, TWELVE, SIGN, 0] {
        writeln!(expected, "{word}").unwrap();
    }
    expected
}

fn check(label: &str, result: Capture, expected: &str, archive: bool) {
    let stderr = support::app_stderr(&result.stderr, archive);
    assert!(stderr.is_empty(), "{label}: {stderr:?}");
    let actual = std::str::from_utf8(&result.stdout).unwrap();
    let mut lines = actual.split_inclusive('\n');
    for (i, want) in expected.split_inclusive('\n').enumerate() {
        assert_eq!(lines.next(), Some(want), "{label} output index {i}");
    }
    assert_eq!(lines.next(), None, "{label}: extra output");
    eprintln!(
        "{label}: 256 pairs + 2 folds, {} bytes, SHA-256 {:X}",
        result.stdout.len(),
        Sha256::digest(&result.stdout)
    );
}

#[test]
fn numeric_extrema_match_bits_in_source_cold_archive_and_win64_pe() {
    let expected = oracle();
    let scratch = Scratch(support::exclusive_temp_dir("math-extrema"));
    let dir = &scratch.0;
    let cli = Path::new(CLI);
    let source = dir.join("main.wang");
    fs::write(&source, include_str!("support/MathExtrema.wang")).unwrap();
    check("VM", run(dir, cli, "run main.wang"), &expected, false);
    run(dir, cli, "build-lib --format 1 main.wang -o extrema.wanglib");
    let exe = build(dir);

    let cold = dir.join("cold");
    fs::create_dir(&cold).unwrap();
    let archive = cold.join("extrema.wanglib");
    fs::copy(dir.join("extrema.wanglib"), &archive).unwrap();
    fs::remove_file(&source).unwrap();
    assert!(!source.try_exists().unwrap());
    assert_eq!(fs::read_dir(&cold).unwrap().count(), 1);
    eprintln!(
        "cold archive SHA-256 {:X}",
        Sha256::digest(fs::read(&archive).unwrap())
    );
    check(
        "archive VM",
        run(&cold, cli, "run extrema.wanglib"),
        &expected,
        true,
    );
    check("PE", run(dir, &exe, ""), &expected, false);
}
