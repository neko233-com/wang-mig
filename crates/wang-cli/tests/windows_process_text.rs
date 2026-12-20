//! Read-only process text only. The validation runner must place the complete
//! test in a suspended-before-entry job; fixture_process also bounds each child.
#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

#[path = "support/fixture_process.rs"]
mod fixture_process;
#[allow(dead_code)]
mod support;

use object::{NameOrOrdinal, Object};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs,
    os::windows::{ffi::OsStringExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Output},
};

const PROGRAM: &str = r#"
import os;

fn main() {
    let cwd = os.cwd();
    if (cwd.EndsWith("raw-only")) {
        Io.Println(Os.Args().Len());
        return;
    }
    let result = Sys.OsArgs();
    Io.Println(Json.Stringify(result));
    if (!Json.AsBool(Json.Get(result, "ok"))) {
        return;
    }
    let raw = Os.Args();
    let wrapped = os.args();
    AssertEq(raw.Len(), wrapped.Len());
    var i: int32 = 0;
    while (i < raw.Len()) {
        AssertEq(raw.Get(i), wrapped.Get(i));
        i += 1;
    }
    if (raw.Len() > 0) {
        let first = wrapped.Get(0);
        raw.Set(0, "changed");
        AssertEq(Os.Args().Get(0), first);
        AssertEq(wrapped.Get(0), first);
    }
    Io.Println(Json.Stringify(Sys.OsCwd()));
    Io.Println(cwd);
}
"#;

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let Ok(parent) = fs::canonicalize(std::env::temp_dir()) else {
            return;
        };
        if fs::canonicalize(&self.0).is_ok_and(|actual| actual.parent() == Some(parent.as_path())) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn command(exe: impl AsRef<Path>, dir: &Path) -> Command {
    let mut cmd = Command::new(exe.as_ref());
    cmd.current_dir(dir)
        .env("WANG_HOME", dir.join("home"))
        .env_remove("WANG_AOT_CC");
    cmd
}

fn build(dir: &Path) -> PathBuf {
    let output = fixture_process::run(command(env!("CARGO_BIN_EXE_wang"), dir).args([
        "build",
        "main.wang",
        "--no-plugins",
        "-o",
        "native",
    ]));
    assert!(output.status.success(), "{output:?}");
    let pack: Value =
        serde_json::from_slice(&fs::read(dir.join("native/wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object(), "{pack}");
    let name = pack["retention"]["image"]["file"].as_str().unwrap();
    assert_eq!(
        Path::new(name).file_name().and_then(|s| s.to_str()),
        Some(name)
    );
    let exe = dir.join("native").join(name);
    let image = fs::read(&exe).unwrap();
    assert!(image.starts_with(b"MZ"));
    let pe = object::File::parse(image.as_slice()).unwrap();
    let imports = pe
        .imports()
        .unwrap()
        .collect::<object::Result<Vec<_>>>()
        .unwrap();
    // Refuse to start an old embedded runtime, especially for the malformed inputs.
    for symbol in [
        "GetCommandLineW",
        "GetCurrentDirectoryW",
        "WideCharToMultiByte",
    ] {
        assert!(
            imports
                .iter()
                .any(|item| item.library().eq_ignore_ascii_case(b"kernel32.dll")
                    && matches!(item.name(), NameOrOrdinal::Name(bytes) if bytes == symbol.as_bytes())),
            "missing {symbol}: rebuild the types COFF and CLI first"
        );
    }
    assert!(!imports.iter().any(
        |item| matches!(item.name(), NameOrOrdinal::Name(bytes) if bytes == b"GetCommandLineA")
    ));
    eprintln!("process-text PE SHA-256 {:X}", Sha256::digest(&image));
    exe
}

#[derive(Clone, Copy, PartialEq)]
enum Route {
    Source,
    Cold,
    Native,
}

fn verify(out: Output, dir: &Path, args: &[&str], route: Route) {
    assert!(out.status.success(), "{out:?}");
    assert!(
        support::app_stderr(&out.stderr, route == Route::Cold).is_empty(),
        "{out:?}"
    );
    let native = route == Route::Native;
    let text = String::from_utf8(out.stdout).unwrap();
    let mut lines = text.lines();
    let list: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    assert_eq!(
        list,
        json!({"ok":true,"kind":"","message":"","path":"","value":args})
    );
    let cwd: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    let display = lines.next().unwrap();
    assert_eq!(lines.next(), None);
    let path = if native { display } else { "" };
    assert_eq!(
        cwd,
        json!({"ok":true,"kind":"","message":"","path":path,"value":display})
    );
    // The VM may canonicalize a short temp path. The PE reports the current
    // directory exactly as read; neither path changes the sandbox.
    assert_eq!(Path::new(display).file_name(), dir.file_name());
    if native {
        assert_eq!(Path::new(display), dir);
    }
}

#[test]
fn win64_process_text_preserves_unicode_quote_rules_and_read_boundaries() {
    let scratch = Scratch(support::exclusive_temp_dir("win64-process-text"));
    let dir = scratch.0.join("目录 😀 e\u{301}");
    let bare = scratch.0.join("raw-only");
    fs::create_dir(&dir).unwrap();
    fs::create_dir(&bare).unwrap();
    fs::write(dir.join("main.wang"), PROGRAM).unwrap();
    let exe = build(&dir);
    let cli = env!("CARGO_BIN_EXE_wang");
    let lib = fixture_process::run(command(cli, &dir).args([
        "build-lib", "--format", "1",
        "main.wang",
        "-o",
        "app.wanglib",
    ]));
    assert!(lib.status.success(), "{lib:?}");
    let bytes = fs::read(dir.join("app.wanglib")).unwrap();
    let header: Value =
        serde_json::from_slice(bytes.strip_prefix(b"WANGLIB\x01").unwrap()).unwrap();
    assert_eq!(header["abi"], 2);
    eprintln!("process-text ABI2 SHA-256 {:X}", Sha256::digest(&bytes));

    let edge = "a".repeat(1023);
    let over = format!("{edge}x");
    let split = format!("{edge}🚀末");
    let long = "中😀".repeat(1100);
    let args = [
        "",
        "two words",
        "\t",
        "甲 🚀 e\u{301}",
        "\"quote\"tail",
        "slash\\",
        "space slash\\",
        "a\\\"b",
        "a\\\\\"b",
        "\\path\\file",
        &edge,
        &over,
        &split,
        &long,
        "",
    ];
    // Use the Rust CLI itself as the valid UTF-16 reference. This raw tail
    // exercises doubled quotes, backslash parity, concatenation and an
    // unclosed quoted group, not just Command's normal escaping.
    let raw = concat!(
        r#""a""b"  left" joined"t a\\\"b x\\"y z" """q""" "" "#,
        "\t",
        r#""open tail"#
    );
    let parsed = [
        "a\"b",
        "left joinedt",
        "a\\\"b",
        "x\\y z",
        "\"q\"",
        "",
        "open tail",
    ];
    for route in [Route::Source, Route::Cold, Route::Native] {
        if route == Route::Cold {
            fs::remove_file(dir.join("main.wang")).unwrap();
        }
        let product = |has_args: bool| {
            if route == Route::Native {
                command(&exe, &dir)
            } else {
                let mut vm = command(cli, &dir);
                let entry = if route == Route::Cold {
                    "app.wanglib"
                } else {
                    "main.wang"
                };
                vm.args(["run", entry]);
                if has_args {
                    vm.arg("--");
                }
                vm
            }
        };
        verify(fixture_process::run(&mut product(false)), &dir, &[], route);
        verify(
            fixture_process::run(product(true).args(args)),
            &dir,
            &args,
            route,
        );
        verify(
            fixture_process::run(product(true).raw_arg(raw)),
            &dir,
            &parsed,
            route,
        );
    }

    // OsString can preserve lone UTF-16 halves. Do not run these through
    // Rust std::env::args, whose Unicode conversion is not the Wang contract.
    for u in [0xd800, 0xdc00] {
        let malformed = OsString::from_wide(&[0x41, u, 0x42]);
        let sys = fixture_process::run(command(&exe, &dir).arg("prefix").arg(&malformed));
        assert!(sys.status.success() && sys.stderr.is_empty(), "{sys:?}");
        let value: Value = serde_json::from_slice(&sys.stdout).unwrap();
        assert_eq!(
            value,
            json!({"ok":false,"kind":"IoError","message":"cannot decode process arguments","path":"","value":null})
        );
        let raw = fixture_process::run(command(&exe, &bare).arg("prefix").arg(&malformed));
        assert_eq!(raw.status.code(), Some(1), "{raw:?}");
        assert!(raw.stdout.is_empty());
        assert_eq!(raw.stderr, b"wang: cannot decode process arguments\n");
    }
}
