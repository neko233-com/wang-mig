//! Exercise only the production Win64 lowering, under a private Job for every image.
#![cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]

#[path = "support/direct_strong_observers.rs"]
mod direct_strong_observers;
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

fn run(dir: &Path, exe: &Path, args: &str, stats: bool) -> Capture {
    run_expected(dir, exe, args, stats, 0)
}

fn run_expected(dir: &Path, exe: &Path, args: &str, stats: bool, exit: i32) -> Capture {
    let mut vars: BTreeMap<&str, OsString> = BTreeMap::new();
    for key in ["SYSTEMROOT", "WINDIR", "PATH", "USERPROFILE", "LOCALAPPDATA"] {
        if let Some(value) = env::var_os(key) {
            vars.insert(key, value);
        }
    }
    vars.insert("TEMP", dir.as_os_str().to_owned());
    vars.insert("TMP", dir.as_os_str().to_owned());
    vars.insert("WANG_HOME", dir.join("home").into());
    if stats {
        vars.insert("WANG_AOT_MEMSTATS", "1".into());
    }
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
    assert_eq!(output.status.unwrap().code(), Some(exit), "{args}: {err}");
    output
}

fn build(dir: &Path) -> PathBuf {
    run(
        dir,
        Path::new(CLI),
        "build main.wang --no-plugins -o native",
        false,
    );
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
    eprintln!("Win64 PE SHA-256 {:X}", Sha256::digest(&bytes));
    exe
}

fn memstats(stderr: &[u8]) -> (&str, u64, u64) {
    let stderr = std::str::from_utf8(stderr).unwrap();
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    let line = stderr.trim_end().strip_prefix("wang-memstats ").unwrap();
    let counts: BTreeMap<_, _> = line
        .split_ascii_whitespace()
        .map(|entry| {
            let (key, value) = entry.split_once('=').unwrap();
            (key, value.parse::<u64>().unwrap())
        })
        .collect();
    (line, counts["alloc_n"], counts["free_n"])
}

fn sample(dir: &Path, exe: &Path, rounds: u64) -> (u64, u64) {
    // Every independent condition contributes a distinct bit, every round.
    let expected = format!("{}\n0\n{}", 65535 * rounds, "猫abc\n".repeat(5));
    let source = run(
        dir,
        Path::new(CLI),
        &format!("run main.wang -- {rounds}"),
        false,
    );
    assert_eq!(source.stdout, expected.as_bytes());
    assert!(source.stderr.is_empty(), "{:?}", source.stderr);
    let native = run(dir, exe, &rounds.to_string(), true);
    assert_eq!(native.stdout, expected.as_bytes());

    let (line, allocated, freed) = memstats(&native.stderr);
    let outstanding = allocated.checked_sub(freed).unwrap();
    assert!(freed > 0);
    eprintln!(
        "rounds={rounds} checksum={} VM/PE stdout SHA-256 {:X} {line} outstanding={outstanding}",
        65535 * rounds,
        Sha256::digest(&native.stdout)
    );
    (allocated, outstanding)
}

#[test]
fn fresh_scalar_text_inputs_balance_without_retiring_aliases() {
    let scratch = Scratch(support::exclusive_temp_dir("scalar-text"));
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        include_str!("support/ScalarTextReads.wang"),
    )
    .unwrap();
    let exe = build(dir);
    let n = sample(dir, &exe, 1024);
    let twice = sample(dir, &exe, 2048);
    assert!(twice.0 > n.0, "missing allocation traffic: {n:?}, {twice:?}");
    assert_eq!(twice.1, n.1, "logical balance, not arena capacity or RSS");
}

#[test]
fn win64_eprintln_writes_only_the_checked_line_to_stderr() {
    const OUT: &str = "begin\ncalled\n王\0茶🍵\nend\n";
    const ERR: &str = "\n王\0茶🍵\nagain:王\0茶🍵\n王\0茶🍵:suffix\ntail\n\n";
    const NOTICE: &[u8] = b"[wanglib] installed main v0.1.0 (1 module(s), entry main.wang)\n";

    let scratch = Scratch(support::exclusive_temp_dir("stderr-text"));
    let dir = &scratch.0;
    let cold = dir.join("cold");
    fs::create_dir(&cold).unwrap();
    fs::write(
        dir.join("main.wang"),
        include_str!("support/Win64TextStderr.wang"),
    )
    .unwrap();

    let cli = Path::new(CLI);
    let source = run(dir, cli, "run main.wang", false);
    assert_eq!(source.stdout, OUT.as_bytes());
    assert_eq!(source.stderr, ERR.as_bytes());

    run(dir, cli, "build-lib --format 1 main.wang -o app.wanglib", false);
    fs::copy(dir.join("app.wanglib"), cold.join("app.wanglib")).unwrap();
    let archive = run(&cold, cli, "run app.wanglib", false);
    assert_eq!(archive.stdout, OUT.as_bytes());
    assert_eq!(archive.stderr.strip_prefix(NOTICE), Some(ERR.as_bytes()));

    let image = build(dir);
    let native = run(dir, &image, "", false);
    assert_eq!(native.stdout, OUT.as_bytes());
    assert_eq!(native.stderr, ERR.as_bytes());
    eprintln!(
        "source/cold/PE app stdout SHA-256 {:X}, stderr SHA-256 {:X}",
        Sha256::digest(&native.stdout),
        Sha256::digest(&native.stderr)
    );
}

#[test]
fn while_result_try_ownership_matches_vm_abi2_and_native() {
    let scratch = Scratch(support::exclusive_temp_dir("while-result-owner"));
    let dir = &scratch.0;
    let cli = Path::new(CLI);
    let original = include_str!("../../../tests/fixtures/RangeResultLocalStrong.wang");
    fn once(source: &str, from: &str, to: &str) -> String {
        assert_eq!(source.matches(from).count(), 1, "{from}");
        source.replacen(from, to, 1)
    }
    let source = once(original, "    for i in lo..end {\n",
        "    let step: int64 = 1;\n    var i: int64 = lo;\n    while (i < end) {\n");
    let source = once(&source,
        "        AssertEq(accepted, running.Get() + batch.Get());\n",
        "        AssertEq(accepted, running.Get() + batch.Get());\n        i = i + step;\n");
    let source = once(&source, "range result owner cleanup passed", "while result owner cleanup passed");
    let entry = dir.join("main.wang");
    fs::write(&entry, &source).unwrap();
    let expected = b"while result owner cleanup passed\n";
    let vm = run(dir, cli, "run main.wang", false);
    assert_eq!(vm.stdout, expected);
    assert!(vm.stderr.is_empty(), "{:?}", vm.stderr);
    run(dir, cli, "build-lib --format 1 main.wang -o app.wanglib", false);
    let exe = build(dir);

    let cold = dir.join("cold");
    fs::create_dir(&cold).unwrap();
    let app = cold.join("app.wanglib");
    fs::rename(dir.join("app.wanglib"), &app).unwrap();
    fs::remove_file(&entry).unwrap();
    assert!(!entry.try_exists().unwrap());
    assert_eq!(fs::read_dir(&cold).unwrap().count(), 1);
    assert!(fs::metadata(&app).unwrap().len() <= 256 * 1024);
    let bytes = fs::read(&app).unwrap();
    let header: wang_core::wanglib::LibHeader =
        serde_json::from_slice(bytes.strip_prefix(b"WANGLIB\x01").unwrap()).unwrap();
    assert_eq!((header.format.as_str(), header.abi), ("wanglib/1", 2));
    let embedded = header.files.iter().find(|file| file.name == header.entry).unwrap();
    assert_eq!(embedded.source, source);

    let packed = run(&cold, cli, "run app.wanglib", false);
    assert_eq!(packed.stdout, expected);
    assert!(support::app_stderr(&packed.stderr, true).is_empty());
    let pe = run(dir, &exe, "", false);
    assert_eq!(pe.stdout, expected);
    assert!(pe.stderr.is_empty(), "{:?}", pe.stderr);
}

#[test]
fn nonempty_signed_literal_range_proves_first_value_return_vm_and_native() {
    let scratch = Scratch(support::exclusive_temp_dir("literal-range-return"));
    let dir = &scratch.0;
    let cli = Path::new(CLI);
    fs::write(dir.join("main.wang"), r#"
fn narrow() -> int32 { for i in 0..1 { return i + 7; } }
fn wide() -> int64 { for i in 4294967296..4294967297 { return i; } }
fn main() { Io.Println(narrow()); Io.Println(wide()); }
"#).unwrap();
    fs::write(dir.join("negative.wang"), r#"
fn empty() -> int32 { for i in 0..0 { return i; } }
fn inverted() -> int32 { for i in 2..1 { return i; } }
fn dynamic(limit: int32) -> int32 { for i in 0..limit { return i; } }
fn maybe_break(flag: bool) -> int32 { for i in 0..1 { if (flag) { break; } return i; } }
fn maybe_missing(flag: bool) -> int32 { for i in 0..1 { if (flag) { return i; } } }
fn main() {}
"#).unwrap();
    let denied = run_expected(dir, cli, "check negative.wang --json", false, 1);
    let parsed: serde_json::Value = serde_json::from_slice(&denied.stdout).unwrap();
    let rows = parsed["diagnostics"].as_array().unwrap();
    assert_eq!(rows.len(), 5, "{parsed}");
    for name in ["empty", "inverted", "dynamic", "maybe_break", "maybe_missing"] {
        let wanted = format!("function \x60{name}\x60 may reach the end without returning");
        assert!(rows.iter().any(|row| row["message"].as_str().is_some_and(|m| m.contains(&wanted))), "{parsed}");
    }
    let denied = run_expected(dir, cli, "build-bin negative.wang --no-plugins -o denied", false, 1);
    assert!(std::str::from_utf8(&denied.stderr).unwrap().contains("may reach the end"));
    assert!(!dir.join("denied").try_exists().unwrap());
    let expected = b"7\n4294967296\n";
    let vm = run(dir, cli, "run main.wang", false);
    assert_eq!(vm.stdout, expected);
    assert!(vm.stderr.is_empty(), "{:?}", vm.stderr);
    let exe = build(dir);
    let aot = run(dir, &exe, "", false);
    assert_eq!(aot.stdout, expected);
    assert!(aot.stderr.is_empty(), "{:?}", aot.stderr);
}
