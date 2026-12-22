//! Check the real CLI routes under bounded, pre-enrolled Windows Jobs.
#![cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]

#[allow(dead_code)]
mod support;
#[path = "../src/native_test/windows_job.rs"]
mod windows_job;

use object::{Architecture, BinaryFormat, Object};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs};
use windows_job::{Capture, Image};

const CLI: &str = env!("CARGO_BIN_EXE_wang");
const SOURCE: &str = include_str!("support/ColdRunJsonl.wang");
const PASSED: &[u8] = b"values and owners intact\n";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let Ok(tmp) = env::temp_dir().canonicalize() else { return };
        if self.0.canonicalize().is_ok_and(|p| p.parent() == Some(tmp.as_path())) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn launch(dir: &Path, exe: &Path, args: &str, expected: i32) -> Capture {
    let mut envs = BTreeMap::<&str, OsString>::new();
    for key in ["SYSTEMROOT", "WINDIR"] {
        if let Some(value) = env::var_os(key) {
            envs.insert(key, value);
        }
    }
    let scratch = dir.parent().unwrap().join("temp");
    for key in ["TEMP", "TMP", "LOCALAPPDATA", "USERPROFILE", "WANG_HOME"] {
        envs.insert(key, scratch.clone().into());
    }
    let mut block = Vec::new();
    for (key, value) in envs {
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
    let capture = image.capture(Some(Duration::from_secs(20))).unwrap();
    let code = capture.status.and_then(|status| status.code());
    eprintln!("{args:?} exit={code:?} stdout={:X} stderr={:X}",
        Sha256::digest(&capture.stdout), Sha256::digest(&capture.stderr));
    assert!(capture.issues.is_empty(), "{:?}", capture.issues);
    assert_eq!(code, Some(expected), "{args}: {}", String::from_utf8_lossy(&capture.stderr));
    capture
}

fn package(dir: &Path, cold: &Path) -> PathBuf {
    let cli = Path::new(CLI);
    support::wbc_archive(dir, ".", "app.wanglib");
    fs::copy(dir.join("app.wanglib"), cold.join("app.wanglib")).unwrap();
    let archive = fs::read(cold.join("app.wanglib")).unwrap();
    assert_eq!(&archive[..8], b"WANGWBC1");
    assert_eq!(archive, fs::read(dir.join("app.wanglib")).unwrap());
    assert_eq!(fs::read_dir(cold).unwrap().count(), 1);
    launch(dir, cli, "build-bin . --no-plugins -o native", 0);
    let out = dir.join("native");
    let manifest = fs::read(out.join("wang.pack.json")).unwrap();
    let pack: Value = serde_json::from_slice(&manifest).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object());
    let name = pack["retention"]["image"]["file"].as_str().unwrap();
    assert_eq!(Path::new(name).file_name().and_then(|s| s.to_str()), Some(name));
    let exe = out.join(name);
    let bytes = fs::read(&exe).unwrap();
    let image = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(image.format(), BinaryFormat::Pe);
    assert_eq!(image.architecture(), Architecture::X86_64);
    eprintln!("source={:X} archive={:X} pack={:X} image={:X}",
        Sha256::digest(SOURCE.as_bytes()), Sha256::digest(&archive),
        Sha256::digest(&manifest), Sha256::digest(&bytes));
    exe
}

fn one(stderr: &[u8]) -> Value {
    let data = std::str::from_utf8(stderr).unwrap();
    assert!(data.ends_with('\n') && data.lines().count() == 1, "{data:?}");
    let row: Value = serde_json::from_str(data).unwrap();
    assert_eq!(row.as_object().unwrap().len(), 9);
    assert_eq!(row["severity"], "error");
    row
}

fn check_panic(stderr: &[u8], message: &str) {
    let row = one(stderr);
    let call = format!("Panic(\"{message}\");");
    let (index, line) = SOURCE.lines().enumerate().find(|(_, s)| s.contains(&call)).unwrap();
    let column = line.split_once(&call).unwrap().0.chars().count() + 1;
    let path = row["file"].as_str().unwrap();
    assert!(Path::new(path).is_absolute());
    assert!(Path::new(path).ends_with("src/main.wang"));
    assert_eq!(row["line"], index + 1);
    assert_eq!(row["end_line"], index + 1);
    assert_eq!(row["column"], column);
    assert_eq!(row["end_column"], column + call.chars().count());
    assert!(row["message"].as_str().unwrap().contains(message));
    let notes = row["notes"].as_array().unwrap();
    let frames: &[&str] = match message {
        "archive initialization" => &["initialize"],
        _ => &["operand", "through", "main"],
    };
    for frame in frames {
        let name = format!("in `{frame}` at ");
        assert!(notes.iter().any(|n| n.as_str().unwrap().starts_with(&name)), "{row}");
    }
}

fn check_wbc_panic(stderr: &[u8], message: &str) {
    let row = one(stderr);
    assert!(row["file"].is_null() && row["line"].is_null() && row["column"].is_null(), "{row}");
    assert!(row["message"].as_str().unwrap().contains(message), "{row}");
}

#[test]
fn recoverable_values_and_fatal_diagnostics_are_distinct_after_packaging() {
    let tree = Scratch(support::exclusive_temp_dir("archive-jsonl"));
    let src = tree.0.join("project");
    let cold = tree.0.join("cold");
    fs::create_dir_all(src.join("src")).unwrap();
    fs::create_dir(&cold).unwrap();
    fs::create_dir(tree.0.join("temp")).unwrap();
    fs::write(src.join("wang.toml"), "[package]\nname='sample'\nentry='src/main.wang'\n").unwrap();
    fs::write(src.join("src/main.wang"), SOURCE).unwrap();
    let exe = package(&src, &cold);
    let cli = Path::new(CLI);
    let cases = [
        ("", 0, PASSED, None),
        ("exit", 7, PASSED, None),
        ("load", 1, &b""[..], Some("archive initialization")),
        ("panic", 1, &b"values and owners intact\nbefore operand\n"[..], Some("archive operand")),
    ];
    for (dir, input, archived) in [(&src, ".", false), (&cold, "app.wanglib", true)] {
        if archived {
            // Only the source copy created above. No source or sidecar next
            // to the archived program; the first physical file is now absent.
            fs::remove_file(src.join("src/main.wang")).unwrap();
        }
        for (arg, code, stdout, failure) in cases {
            let tail = if arg.is_empty() { String::new() } else { format!(" -- {arg}") };
            let run = launch(dir, cli, &format!("run {input} --error-format json{tail}"), code);
            assert_eq!(run.stdout, stdout);
            if let Some(message) = failure {
                if archived {
                    check_wbc_panic(&run.stderr, message);
                } else {
                    check_panic(&run.stderr, message);
                }
            } else {
                assert!(run.stderr.is_empty(), "{:?}", run.stderr);
            }
            if !archived {
                let pe = launch(&src, &exe, arg, code);
                assert_eq!(pe.stdout, stdout);
                let error = failure.map(|message| format!("wang: {message}\n")).unwrap_or_default();
                assert_eq!(pe.stderr, error.as_bytes());
            }
        }
    }
    let text = launch(&cold, cli, "run app.wanglib", 0);
    assert_eq!(text.stdout, PASSED);
    assert!(text.stderr.as_slice().is_empty());
    let missing = launch(&cold, cli, "run missing.wanglib --error-format json", 1);
    assert!(missing.stdout.is_empty());
    let row = one(&missing.stderr);
    assert!(row["message"].as_str().unwrap().contains("missing.wanglib"));
    for field in ["file", "line", "column", "end_line", "end_column"] {
        assert!(row[field].is_null());
    }
    assert_eq!(fs::read_dir(&cold).unwrap().count(), 1);

    fs::write(src.join("bad.wang"), "fn main() { let flag: bool = 17; }\n").unwrap();
    let diagnostic = launch(&src, cli, "run bad.wang --error-format json", 1);
    assert!(diagnostic.stdout.is_empty());
    assert_eq!(one(&diagnostic.stderr)["line"], 1);
}
