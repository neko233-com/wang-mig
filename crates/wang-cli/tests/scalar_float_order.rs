//! Golden IEEE words for inferred sign context, edge rounding and explicit scalar order.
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
const PROGRAM: &str = include_str!("support/ScalarFloatOrder.wang");

// Inspect exact words; +0 and -0 compare equal, and formatted floats may hide ULPs.
// Match the source order independently at both widths, then one integer control.
fn expected() -> String {
    let words: [u64; 28] = [
        0x8000_0000, 0x8000_0000, 0, 0x8000_0000, // odd / even signs
        0xcb80_0000, 0, 0xff80_0000, 0x7fc0_0000, // midpoint, cast, -inf, NaN
        1, 0x8000_0000, 2,                        // least, half and 1.5 subnormal units
        0, 0, 0x3f80_0000,                        // separate product; source-order folds
        0x8000_0000_0000_0000, 0x8000_0000_0000_0000, 0, 0x8000_0000_0000_0000,
        0xc340_0000_0000_0000, 0, 0xfff0_0000_0000_0000, 0x7ff8_0000_0000_0000,
        1, 0x8000_0000_0000_0000, 2,
        0, 0, 0x3ff0_0000_0000_0000,
    ];
    let mut text = String::new();
    for word in words {
        text.push_str(&format!("{word}\n"));
    }
    text.push_str("-128\n");
    text
}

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

fn refused(dir: &Path, source: &str) -> Vec<serde_json::Value> {
    fs::write(dir.join("main.wang"), source).unwrap();
    let out = output(dir, Path::new(CLI), "check main.wang --json", 1);
    assert!(out.stderr.is_empty(), "{:?}", out.stderr);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["format"], "wang-check/1");
    assert_eq!(doc["ok"], false);
    doc["diagnostics"].as_array().unwrap().clone()
}

fn check_rejections(dir: &Path) {
    let source = r#"fn main() {
        let s: int8 = 1;
        let u: uint8 = 1;
        let f: float64 = 1.0;
        let a = s * -129;
        let b = 128 * s;
        let c = -1 * u;
        let d = u * 256;
        let e = s * f;
    }"#;
    let rows = refused(dir, source);
    assert_eq!(rows.len(), 5, "{rows:?}");
    for (expr, message) in [
        ("-129", "literal `-129` does not fit in `int8`"),
        ("128", "literal `128` does not fit in `int8`"),
        ("-1", "literal `-1` does not fit in `uint8`"),
        ("256", "literal `256` does not fit in `uint8`"),
        ("s * f", "cannot mix integer and float operands; add an explicit `as float64`"),
    ] {
        let start = source.rfind(expr).unwrap();
        assert!(
            rows.iter().any(|row| row["message"] == message
                && row["span"]["start"] == start
                && row["span"]["end"] == start + expr.len()),
            "{expr}: {rows:?}"
        );
    }
    let rows = refused(
        dir,
        "@Deterministic fn f(x: float64) -> float64 { return x; }\nfn main() {}\n",
    );
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["code"], "E_EFFECT_UNPROVEN");
    assert!(rows[0]["message"].as_str().unwrap().contains("float64"));
    eprintln!("check-only: four literal bounds, typed mixed family, unsupported float effect");
}

fn build(dir: &Path) -> PathBuf {
    let cli = Path::new(CLI);
    output(dir, cli, "build-lib --format 1 main.wang -o scalar_order.wanglib", 0);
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
    eprintln!("scalar_order PE SHA-256 {:X}", Sha256::digest(&bytes));
    exe
}

fn check_route(dir: &Path, exe: &Path, run: &str, archive: bool) {
    let good = output(dir, exe, run, 0);
    assert_eq!(good.stdout, expected().as_bytes(), "{run}");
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
fn inferred_float_signs_and_scalar_order_in_vm_cold_and_win64_pe() {
    let scratch = Scratch(support::exclusive_temp_dir("scalar-float-order"));
    let dir = &scratch.0;
    let cli = Path::new(CLI);
    check_rejections(dir);
    let source = dir.join("main.wang");
    fs::write(&source, PROGRAM).unwrap();
    eprintln!("scalar_order source SHA-256 {:X}", Sha256::digest(PROGRAM.as_bytes()));
    check_route(dir, cli, "run main.wang", false);
    let exe = build(dir);

    let cold = dir.join("cold");
    fs::create_dir(&cold).unwrap();
    let archive = cold.join("scalar_order.wanglib");
    fs::copy(dir.join("scalar_order.wanglib"), &archive).unwrap();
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
    eprintln!("scalar_order archive ABI 2 SHA-256 {:X}", Sha256::digest(&bytes));
    check_route(&cold, cli, "run scalar_order.wanglib", true);
    check_route(dir, &exe, "", false);
}
