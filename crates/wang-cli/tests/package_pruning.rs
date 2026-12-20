//! Checked import → native plan → COFF → Win64, with one Job per process.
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
const MARKS: [&str; 5] = [
    "w63-day-entry-19",
    "w63-day-file-20",
    "w63-night-entry-81",
    "w63-night-file-82",
    "w63-shared-library-73",
];
const IMPORTS: &str = r#"import Tone as light;
import tone as dark;
import mirror as second;
import minstd;
"#;
const MAIN: &str = "fn main() { Io.Println(minstd.step(1)); }";

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let Ok(tmp) = env::temp_dir().canonicalize() else { return };
        if self.0.canonicalize().is_ok_and(|p| p.parent() == Some(tmp.as_path())) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn launch(cwd: &Path, path: &Path, args: &str, success: bool) -> Capture {
    let mut vars = BTreeMap::<&str, OsString>::new();
    for key in ["SYSTEMROOT", "WINDIR", "PATH", "USERPROFILE", "LOCALAPPDATA"] {
        if let Some(value) = env::var_os(key) {
            vars.insert(key, value);
        }
    }
    vars.insert("TEMP", cwd.as_os_str().to_owned());
    vars.insert("TMP", cwd.as_os_str().to_owned());
    vars.insert("WANG_HOME", cwd.join("home").into());
    let mut block = Vec::new();
    for (key, value) in vars {
        block.extend(key.encode_utf16());
        block.push(b'=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    let mut image = Image::new(path);
    image.cwd = Some(cwd);
    image.tail = args;
    image.environment = Some(&block);
    let run = image.capture(Some(Duration::from_secs(20))).unwrap();
    let err = String::from_utf8_lossy(&run.stderr);
    assert!(run.issues.is_empty(), "{args}: {:?} {err}", run.issues);
    assert_eq!(run.status.unwrap().code(), Some(if success { 0 } else { 1 }), "{args}: {err}");
    eprintln!(
        "{args} exit={} stdout={:X} stderr={:X}",
        run.status.unwrap().code().unwrap(),
        Sha256::digest(&run.stdout),
        Sha256::digest(&run.stderr),
    );
    run
}

fn project() -> Scratch {
    let tree = Scratch(support::exclusive_temp_dir("checked-package"));
    let put = |name: &str, body: &str| {
        let file = tree.0.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, body).unwrap();
    };
    put("app/wang.toml", r#"[package]
name = "scene"
entry = "main.wang"
[dependencies]
Tone = { path = "../day" }
tone = { path = "../night" }
mirror = { path = "../day" }
[modules]
allow = ["Io", "minstd", "Tone", "tone", "mirror", "Accent"]
[modules.profiles.blocked]
allow = ["Io", "minstd", "Tone", "tone", "mirror", "Accent"]
deny = ["Accent"]
"#);
    put("app/main.wang", &format!("{IMPORTS}{MAIN}"));
    put("common/wang.toml", "[package]\nname=\"palette\"\nversion=\"2.0.0\"\nentry=\"src/lib.wang\"\n");
    put("common/src/lib.wang", &format!(r#"
pub let bias: int = init_shared();
fn init_shared() -> int {{ Io.Println("{}"); return 2; }}
"#, MARKS[4]));
    // Tone on the day package's own edge selects *common*, not day.
    // minstd is first seen via day: a virtual package is not a day-owned file.
    for (dir, shared, offset) in [("day", "Tone", 0), ("night", "Accent", 2)] {
        put(&format!("{dir}/wang.toml"), &format!(r#"[package]
name = "palette"
version = "2.0.0"
entry = "src/lib.wang"
[dependencies]
{shared} = {{ path = "../common" }}
"#));
        put(&format!("{dir}/src/lib.wang"), &format!(r#"
import "part.wang" as helper;
import {shared} as base;
import minstd;
let loaded: int = init_palette();
fn init_palette() -> int {{ Io.Println("{}"); return helper.read() + base.bias; }}
pub fn observe() -> int {{ return loaded; }}
"#, MARKS[offset]));
        put(&format!("{dir}/src/part.wang"), &format!(
            r#"pub fn read() -> int {{ Io.Println("{}"); return 40; }}"#, MARKS[offset + 1]
        ));
    }
    tree
}

fn package(module: &Value, key: &str) -> usize {
    let declared = module["packages"].as_array().unwrap();
    let pair = declared.iter().find(|pair| pair[0] == key).unwrap();
    pair[1].as_u64().unwrap() as usize
}

fn product(dir: &Path, dest: &str, request: Option<&str>, vm: &str) {
    let option = request.map_or(String::new(), |name| format!(" --prune={name}"));
    launch(dir, Path::new(CLI), &format!("build-bin . --no-plugins -o {dest}{option}"), true);
    let out = dir.join(dest);
    let manifest = fs::read(out.join("wang.pack.json")).unwrap();
    let doc: Value = serde_json::from_slice(&manifest).unwrap();
    assert_eq!(doc["target"], "bin-aot");
    let report = &doc["retention"];
    assert!(report["pe_runtime"].is_object());
    let expected = match request {
        None => [true; 5],
        Some("pkg:Tone") => [false, false, true, true, true],
        Some("pkg:tone") => [true, true, false, false, true],
        Some("LiB") => [false; 5],
        _ => unreachable!(),
    };
    let requested = request.map(|v| if v == "LiB" { "lib" } else { v });
    assert_eq!(report["requested_pruning"], serde_json::json!(requested.into_iter().collect::<Vec<_>>()));
    let rows = report["modules"].as_array().unwrap();
    assert_eq!(rows.len(), 7);
    let root = &rows[doc["entry_module"].as_u64().unwrap() as usize];
    let day = package(root, "Tone");
    let night = package(root, "tone");
    assert_ne!(day, night);
    assert_eq!(day, package(root, "mirror"));
    let common = package(&rows[day], "Tone");
    let rng = package(root, "minstd");
    assert_eq!(common, package(&rows[night], "Accent"));
    assert_ne!(common, day);
    assert_ne!(common, night);
    assert_eq!(rows[rng]["excluded"], false);
    assert_eq!(rows[common]["excluded"], !expected[4]);
    for (id, position) in [(day, 0), (night, 2)] {
        let member = &rows[id];
        assert_eq!(member["file"], "lib.wang");
        assert_eq!(package(member, "minstd"), rng);
        let parts: Vec<_> = member["imports"].as_array().unwrap().iter()
            .map(|id| &rows[id.as_u64().unwrap() as usize])
            .filter(|row| row["file"] == "part.wang")
            .collect();
        assert_eq!(parts.len(), 1);
        assert_eq!(member["excluded"], !expected[position]);
        assert_eq!(parts[0]["excluded"], request != Some("LiB") && !expected[position]);
        for row in [member, parts[0]] {
            if row["excluded"] == true {
                assert_eq!(row["excluded_by"], requested.unwrap());
            }
        }
    }

    for (kind, format) in [("object", BinaryFormat::Coff), ("image", BinaryFormat::Pe)] {
        let name = report[kind]["file"].as_str().unwrap();
        assert_eq!(Path::new(name).file_name().and_then(|v| v.to_str()), Some(name));
        let path = out.join(name);
        let bytes = fs::read(&path).unwrap();
        let parsed = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(parsed.format(), format);
        assert_eq!(parsed.architecture(), Architecture::X86_64);
        for (index, marker) in MARKS.iter().enumerate() {
            assert_eq!(bytes.windows(marker.len()).any(|w| w == marker.as_bytes()),
                expected[index], "{dest} {kind} {marker}");
        }
        eprintln!("{dest} {kind}={:X} manifest={:X}", Sha256::digest(&bytes), Sha256::digest(&manifest));
        if kind == "image" {
            let mut lines: Vec<_> = vm.lines().filter(|line| {
                MARKS.iter().position(|m| m == line).is_none_or(|i| expected[i])
            }).collect();
            lines.push("");
            let native = launch(dir, &path, "", true);
            assert_eq!(native.stdout, lines.join("\n").as_bytes());
            assert!(native.stderr.is_empty());
        }
    }
}

#[test]
fn exact_owners_keep_distinct_data_initialization_and_checked_transitive_imports() {
    let tree = project();
    let dir = tree.0.join("app");
    let cli = Path::new(CLI);
    let source = launch(&dir, cli, "run .", true);
    assert!(source.stderr.is_empty());
    let vm = std::str::from_utf8(&source.stdout).unwrap();
    let mut lines: Vec<_> = vm.lines().collect();
    let mut expected = MARKS.to_vec();
    expected.push("48271");
    lines.sort_unstable();
    expected.sort_unstable();
    assert_eq!(lines, expected);
    assert!(vm.starts_with("w63-shared-library-73\n") && vm.ends_with("48271\n"));
    for (dest, request) in [("plain", None), ("day", Some("pkg:Tone")),
        ("night", Some("pkg:tone")), ("legacy", Some("LiB"))] {
        product(&dir, dest, request, vm);
    }

    let cold = Scratch(support::exclusive_temp_dir("checked-package-cold"));
    launch(&dir, cli, "build-lib --format 1 . -o scene.wanglib", true);
    let archive = cold.0.join("scene.wanglib");
    fs::copy(dir.join("scene.wanglib"), &archive).unwrap();
    eprintln!("scene.wanglib={:X}", Sha256::digest(fs::read(&archive).unwrap()));
    let original = tree.0.clone();
    drop(tree);
    assert!(!original.try_exists().unwrap());
    assert_eq!(fs::read_dir(&cold.0).unwrap().count(), 1);
    let run = launch(&cold.0, cli, "run scene.wanglib", true);
    assert_eq!(run.stdout, source.stdout);
    assert!(support::app_stderr(&run.stderr, true).is_empty());
}

#[test]
fn rejected_bindings_and_policy_never_publish_a_native_product() {
    let tree = project();
    let dir = tree.0.join("app");
    let refuse = |dest: &str, flags: &str, reason: &str| {
        let result = launch(&dir, Path::new(CLI),
            &format!("build-bin . --no-plugins -o {dest} {flags}"), false);
        let err = String::from_utf8_lossy(&result.stderr);
        assert!(err.contains(reason), "{dest}: {err}");
        let target = dir.join(dest);
        assert!(!target.exists() || fs::read_dir(&target).unwrap().next().is_none());
    };
    refuse("alias", "--prune=pkg:light", "directly imported external source package");
    refuse("nested", "--prune=pkg:Accent", "directly imported external source package");
    refuse("virtual", "--prune=pkg:minstd", "directly imported external source package");
    refuse("blocked", "--prune=pkg:tone --profile blocked", "E_MODULE_DENIED");
    fs::write(dir.join("main.wang"),
        format!("{IMPORTS}fn main() {{ Io.Println(second.observe()); }}")).unwrap();
    refuse("reachable", "--prune=pkg:Tone", "`pkg:Tone` is pruned");
    fs::write(dir.join("main.wang"),
        format!("{IMPORTS}import \"../day/src/part.wang\" as stray;\n{MAIN}")).unwrap();
    refuse("mixed", "--prune=pkg:Tone", "ambiguous package ownership");
}
