//! Check compound numeric updates from source, a cold ABI 2 archive, and a self-linked PE.
#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

#[allow(dead_code)]
mod support;
#[path = "../src/native_test/windows_job.rs"]
mod windows_job;

use object::{Architecture, BinaryFormat, Object};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::Duration,
};
use windows_job::{Capture, Image};

const CLI: &str = env!("CARGO_BIN_EXE_wang");
const PROGRAM: &str = include_str!("support/CompoundNumbers.wang");
// Independent expected words, not VM-derived output or formatted floats.
const GOLD: &[u8] = concat!(
    "1080033280\n1056964608\n",       // 3.5f, 0.5f
    "0\n1065353216\n",                // 2^24 + 1: literal vs typed float64
    "2147483648\n2\n9221120237041090560\n", // -0f, subnormal tie to even, canonical NaN
    "0\n255\n0\n",                    // unsigned division/remainder and write-back
    "-128\n0\n0\n",                   // signed min / -1, remainder, uint64 roll-over
    "rhs\n-2147483648\n3\nwang\n",    // field update, explicit cast, string control
)
.as_bytes();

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

// Only fixed ASCII command tails. Never inherit an
// alternate compiler, runtime or home. The private Job owns each process
// before its loader runs and requires the whole child tree to exit.
fn output(dir: &Path, exe: &Path, args: &str, code: i32) -> Capture {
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
    let out = image.capture(Some(Duration::from_secs(20))).unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.issues.is_empty(), "{args}: {:?} {err}", out.issues);
    assert_eq!(out.status.unwrap().code(), Some(code), "{exe:?} {args}: {err}");
    out
}

fn check_rejections(dir: &Path) {
    // Negative programs go only to check, never to run, build-lib or build.
    const FAMILY: &str = "cannot mix integer and float operands; add an explicit `as float64`";
    const SIGN: &str = "cannot mix signed and unsigned operands; add an explicit cast";
    for op in ["+=", "-=", "*=", "/=", "%="] {
        let mut source = String::from(
            "fn main() {\nvar i: int32 = 1; var f: float32 = 4.0; var u: uint8 = 2;\n",
        );
        let mut expected = vec![];
        let mut statement = |lhs: &str, operator: &str, rhs: &str, message: &'static str| {
            source.push_str(&format!("{lhs} {operator} "));
            let start = source.len();
            source.push_str(rhs);
            expected.push((start, source.len(), message));
            source.push_str(";\n");
        };
        statement("i", op, "f", FAMILY);
        statement("f", op, "i", FAMILY);
        statement("u", op, "f", FAMILY);
        statement("f", op, "u", FAMILY);
        statement("i", op, "u", SIGN);
        statement("u", op, "i", SIGN);
        statement("u", op, "-1", "integer literal `-1` does not fit in `uint8`");
        statement("u", op, "256", "integer literal `256` does not fit in `uint8`");
        statement("i", op, "0.5", "type mismatch: expected `int32`, found `0.5`");
        if op == "+=" {
            statement(
                "var small: int8 = 2; small",
                "=",
                "i",
                "type mismatch: expected `int8`, found `int32`",
            );
        }
        source.push_str("}\n");
        fs::write(dir.join("main.wang"), &source).unwrap();
        let out = output(dir, Path::new(CLI), "check main.wang --json", 1);
        assert!(out.stderr.is_empty(), "{:?}", out.stderr);
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["format"], "wang-check/1");
        assert_eq!(doc["ok"], false);
        let diagnostics = doc["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), expected.len(), "{op}: {doc}");
        for (start, end, message) in expected {
            assert!(
                diagnostics.iter().any(|d| d["message"] == message
                    && d["span"]["start"] == start
                    && d["span"]["end"] == end),
                "{op} {start}..{end}: {doc}"
            );
        }
        eprintln!("{op}: {} check-only refusals", diagnostics.len());
    }
}

fn build(dir: &Path) -> PathBuf {
    let cli = Path::new(CLI);
    output(dir, cli, "build-lib --format 1 main.wang -o updates.wanglib", 0);
    output(dir, cli, "build main.wang --no-plugins -o native", 0);
    let native = dir.join("native");
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(native.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object(), "{pack}");
    let file = pack["retention"]["image"]["file"].as_str().unwrap();
    assert_eq!(
        Path::new(file).file_name().and_then(|n| n.to_str()),
        Some(file)
    );
    let exe = native.join(file);
    let bytes = fs::read(&exe).unwrap();
    assert_eq!(&bytes[..2], b"MZ");
    let offset = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
    assert_eq!(&bytes[offset..offset + 6], b"PE\0\0\x64\x86");
    let pe = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(pe.format(), BinaryFormat::Pe);
    assert_eq!(pe.architecture(), Architecture::X86_64);
    eprintln!("updates PE SHA-256 {:X}", Sha256::digest(&bytes));
    exe
}

fn check_route(dir: &Path, exe: &Path, run: &str, archive: bool) {
    let good = output(dir, exe, run, 0);
    assert_eq!(good.stdout, GOLD, "{run}");
    assert!(
        support::app_stderr(&good.stderr, archive).is_empty(),
        "{:?}",
        good.stderr
    );
    eprintln!(
        "{exe:?} {run}: {} bytes SHA-256 {:X}",
        good.stdout.len(),
        Sha256::digest(&good.stdout)
    );
}

#[test]
fn compound_operands_checked_before_lowering_and_wrapped_only_on_store() {
    let scratch = Scratch(support::exclusive_temp_dir("compound-numbers"));
    let dir = &scratch.0;
    let cli = Path::new(CLI);
    check_rejections(dir);
    let source = dir.join("main.wang");
    fs::write(&source, PROGRAM).unwrap();
    eprintln!("updates source SHA-256 {:X}", Sha256::digest(PROGRAM.as_bytes()));
    check_route(dir, cli, "run main.wang", false);
    let exe = build(dir);

    let cold = dir.join("cold");
    fs::create_dir(&cold).unwrap();
    let archive = cold.join("updates.wanglib");
    fs::copy(dir.join("updates.wanglib"), &archive).unwrap();
    fs::remove_file(&source).unwrap();
    assert!(!source.try_exists().unwrap());
    assert_eq!(fs::read_dir(&cold).unwrap().count(), 1);
    let bytes = fs::read(&archive).unwrap();
    let header: wang_core::wanglib::LibHeader =
        serde_json::from_slice(bytes.strip_prefix(b"WANGLIB\x01").unwrap()).unwrap();
    assert_eq!(header.abi, 2);
    assert_eq!(header.files.len(), 1);
    assert_eq!(header.files[0].name, header.entry);
    assert_eq!(header.files[0].source, PROGRAM);
    eprintln!("updates archive ABI 2 SHA-256 {:X}", Sha256::digest(&bytes));
    check_route(&cold, cli, "run updates.wanglib", true);
    check_route(dir, &exe, "", false);
}
