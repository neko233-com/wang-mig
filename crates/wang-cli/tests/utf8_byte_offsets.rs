//! Run one text corpus in the source VM, an isolated ABI 2 archive and a self-linked PE.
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
const PROGRAM: &str = include_str!("support/Utf8StringUnits.wang");
const GOOD: &str = concat!(
    "scalars=5 zero=2 x=4 bytes=9\n",
    "b\"cc8100f09f9880\"\nb\"00\"\nb\"65cc8100f09f988078\"\nb\"cc8100f09f9880\"\n",
    "scalars=7 bytes=16 laptop=5\n",
    "e\u{301}\0👩\u{200d}💻x\n",
    "b\"65cc8100f09f91a9e2808df09f92bb78\"\n",
    "b\"65cc8100f09f91a9e2808df09f92bb78\"\n",
    "b\"f09f91a9e2808df09f92bb\"\n",
    "b\"f09f91a8e2808df09f92ba\"\n",
    "b\"65cc8100f09f91a8e2808df09f92ba78\"\n",
);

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

// Only fixed ASCII command tails and hexadecimal data. Never inherit an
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

fn check_string_indices(dir: &Path) {
    // A mutable binding does not make a string into an indexed buffer.
    for (expr, message) in [
        ("let item = s[0];", "cannot index a value of type `string`"),
        ("s[0] = 65;", "only arrays and lists can be indexed"),
    ] {
        let src = format!(r#"fn main() {{ var s = "茶"; {expr} }}"#);
        fs::write(dir.join("main.wang"), &src).unwrap();
        let out = output(dir, Path::new(CLI), "check main.wang --json", 1);
        assert!(out.stderr.is_empty(), "{:?}", out.stderr);
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["format"], "wang-check/1");
        assert_eq!(doc["ok"], false);
        let start = src.find("s[0]").unwrap();
        assert!(
            doc["diagnostics"].as_array().unwrap().iter().any(|d| {
                d["message"] == message
                    && d["span"]["start"] == start
                    && d["span"]["end"] == start + "s[0]".len()
            }),
            "{expr}: {doc}"
        );
    }
}

fn build(dir: &Path) -> PathBuf {
    let cli = Path::new(CLI);
    output(dir, cli, "build-lib --format 1 main.wang -o text.wanglib", 0);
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
    eprintln!("text PE SHA-256 {:X}", Sha256::digest(&bytes));
    exe
}

fn check_route(dir: &Path, exe: &Path, run: &str, archive: bool) {
    let app = |args: &str, code| {
        let tail = match (run.is_empty(), args.is_empty()) {
            (true, _) => args.to_owned(),
            (_, true) => run.to_owned(),
            _ => format!("{run} -- {args}"),
        };
        output(dir, exe, &tail, code)
    };
    let good = app("", 0);
    assert_eq!(good.stdout, GOOD.as_bytes(), "{run}");
    assert!(
        support::app_stderr(&good.stderr, archive).is_empty(),
        "{:?}",
        good.stderr
    );

    let reject = |args: &str, message: &str| {
        let bad = app(args, 1);
        assert!(bad.stdout.is_empty(), "{run} {args}: {:?}", bad.stdout);
        let err = std::str::from_utf8(support::app_stderr(&bad.stderr, archive)).unwrap();
        assert!(
            err.lines().any(|line| line.ends_with(message)),
            "{run} {args}: {err}"
        );
    };
    for (bytes, position) in [
        ("80", 0),                 // isolated continuation
        ("61c080", 1),             // invalid overlong leading byte
        ("00e08080", 1),           // overlong three-byte form, after NUL
        ("61cc81eda080", 3),       // encoded surrogate, after a combining scalar
        ("61f4908080", 1),         // above U+10FFFF
        ("6162e2827880", 2),       // third byte invalid, report the lead
        ("00f09f98", 1),           // truncated four-byte sequence
        ("6161616161616161616161ff", 11), // multi-digit byte offset
    ] {
        let message = format!("bytes.as_string: invalid UTF-8 at byte {position}");
        reject(&format!("bytes {bytes}"), &message);
        // A nonzero view origin must not shift the diagnostic by one.
        reject(&format!("view 78{bytes}"), &message);
    }
    reject("cut-tail", "bytes.as_string: invalid UTF-8 at byte 3");
    reject("cut-head", "bytes.as_string: invalid UTF-8 at byte 0");
    for arg in ["negative-start", "negative-length"] {
        reject(arg, "substr start and length must be non-negative");
    }
    reject("past-end", "substr start is out of bounds");
    // VM diagnostics distinguish the kind of buffer; the PE has one bounds check.
    if run.is_empty() {
        reject("past-bytes", "byte[] slice out of bounds");
        reject("reversed-view", "byte[] slice out of bounds");
    } else {
        reject("past-bytes", "byte[] slice 0..17 out of bounds (length 16)");
        reject("reversed-view", "memview sub 8..4 out of bounds (view length 16)");
    }
    eprintln!(
        "{exe:?} {run}: 18 UTF-8 + 5 bounds refusals; stdout {} bytes SHA-256 {:X}",
        good.stdout.len(),
        Sha256::digest(&good.stdout)
    );
}

#[test]
fn byte_and_view_decoding_report_the_same_utf8_sequence_start_in_vm_and_default_pe() {
    let scratch = Scratch(support::exclusive_temp_dir("utf8-byte-offset"));
    let dir = &scratch.0;
    let cli = Path::new(CLI);
    check_string_indices(dir);
    let source = dir.join("main.wang");
    fs::write(&source, PROGRAM).unwrap();
    check_route(dir, cli, "run main.wang", false);
    let exe = build(dir);

    let cold = dir.join("cold");
    fs::create_dir(&cold).unwrap();
    let archive = cold.join("text.wanglib");
    fs::copy(dir.join("text.wanglib"), &archive).unwrap();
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
    eprintln!("text archive ABI 2 SHA-256 {:X}", Sha256::digest(&bytes));
    check_route(&cold, cli, "run text.wanglib", true);
    check_route(dir, &exe, "", false);
}
