//! Build only the two products we inspect. Neither product is executed.
#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

#[allow(dead_code)]
mod support;
#[path = "../src/native_test/windows_job.rs"]
mod windows_job;

use object::{Architecture, BinaryFormat, Object, ObjectSymbol};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs};
use windows_job::{Capture, Image};

const MAIN: &str = "import rules;\nimport preview;\nimport preview as thumbnail;\nimport \"meta.wang\" as meta;\n\
    fn hidden() -> int64 { return 1; }\n\
    pub fn cost(tile: int32, bonus: int64) -> int64 { return (rules.weight(tile) as int64) + bonus + hidden(); }\n\
    pub fn caption() -> string { return \"tile costs\"; }\n\
    fn main() { if (meta.qualifies(7)) { Io.Println(cost(7, 3)); } }\n";
const META: &str = "pub fn qualifies(layer: int32) -> bool { return layer > 0; }\n";
const RULES: &str = "pub fn weight(tile: int32) -> int32 { return tile * 4; }\n";
const PREVIEW: &str = "pub fn weight(tile: int64) -> int64 { return tile * 2; }\n";

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let Ok(tmp) = env::temp_dir().canonicalize() else { return };
        if self.0.canonicalize().is_ok_and(|p| p.parent() == Some(tmp.as_path())) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

impl Fixture {
    fn create() -> Self {
        let f = Self(support::exclusive_temp_dir("archive-interface"));
        let src = f.0.join("source");
        for (pkg, text) in [("rules", RULES), ("preview", PREVIEW)] {
            let dir = src.join(pkg);
            fs::create_dir_all(dir.join("src")).unwrap();
            fs::write(dir.join("wang.toml"), "[package]\nname='tiles'\nversion='1.0.0'\nentry='src/lib.wang'\n").unwrap();
            fs::write(dir.join("src/lib.wang"), text).unwrap();
        }
        let app = src.join("app");
        fs::create_dir_all(app.join("src")).unwrap();
        fs::write(app.join("wang.toml"), "[package]\nname='terrain-report'\nversion='1.2.3'\nentry='src/main.wang'\n\
            [dependencies]\nrules={path='../rules'}\npreview={path='../preview'}\n\
            [modules]\nallow=['Io','preview','rules']\n").unwrap();
        fs::write(app.join("src/main.wang"), MAIN).unwrap();
        fs::write(app.join("src/meta.wang"), META).unwrap();
        f
    }

    fn cli(&self, cwd: &Path, tag: &str, invocation: &str, exit: i32) -> Capture {
        assert!(cwd.starts_with(&self.0));
        let home = self.0.join(format!("home-{tag}"));
        fs::create_dir(&home).unwrap();
        let system = PathBuf::from(env::var_os("SystemRoot").unwrap());
        let mut vars = BTreeMap::<&str, OsString>::new();
        for key in ["HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "TEMP", "TMP", "WANG_HOME"] {
            vars.insert(key, home.clone().into());
        }
        vars.insert("PATH", system.join("System32").into());
        vars.insert("SYSTEMROOT", system.clone().into());
        vars.insert("WINDIR", system.into());
        vars.insert("WANG_RETENTION_DETAILS", "1".into());
        vars.insert("GIT_ALLOW_PROTOCOL", "none".into());
        let mut environment = Vec::new();
        for (key, value) in vars {
            environment.extend(key.encode_utf16());
            environment.push('=' as u16);
            environment.extend(value.encode_wide());
            environment.push(0);
        }
        environment.push(0);

        let mut image = Image::new(Path::new(env!("CARGO_BIN_EXE_wang")));
        image.cwd = Some(cwd);
        image.tail = invocation;
        image.environment = Some(&environment);
        let got = image.capture(Some(Duration::from_secs(20))).unwrap();
        let err = String::from_utf8_lossy(&got.stderr);
        assert!(got.issues.is_empty(), "{tag}: {:?} {err}", got.issues);
        assert_eq!(got.status.as_ref().and_then(|status| status.code()), Some(exit),
            "{tag}: {err} {}", String::from_utf8_lossy(&got.stdout));
        got
    }
}

fn digest(s: &str) -> String { format!("{:x}", Sha256::digest(s.as_bytes())) }

#[test]
fn ordinary_archive_interface_preserves_scoped_types_and_distinguishes_native_trim() {
    let f = Fixture::create();
    f.cli(&f.0, "pack", "build-lib --format 1 source/app -o product.wanglib", 0);
    f.cli(&f.0, "link", "build-bin source/app --prune=pkg:preview --no-plugins -o native", 0);
    let native = f.0.join("native");
    let pack: Value = serde_json::from_slice(&fs::read(native.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    let retained = &pack["retention"];
    assert_eq!(retained["plugins"], false);
    assert_eq!(retained["requested_pruning"], json!(["pkg:preview"]));
    assert_eq!(retained["triple"], "x86_64-pc-windows-msvc");
    let modules = retained["modules"].as_array().unwrap();
    let entry = pack["entry_module"].as_u64().unwrap();
    let root = modules.iter().find(|row| row["id"] == entry).unwrap();
    let pkgs = root["packages"].as_array().unwrap();
    let find = |name: &str| {
        let id = &pkgs.iter().find(|row| row[0] == name).unwrap()[1];
        modules.iter().find(|row| row["id"] == *id).unwrap()
    };
    assert_eq!(find("rules")["file"], "lib.wang");
    assert_eq!(find("preview")["file"], "lib.wang");
    assert_ne!(find("rules")["id"], find("preview")["id"]);
    assert_eq!(find("rules")["state"], "included");
    assert_eq!(find("preview")["state"], "excluded");
    assert_eq!(find("preview")["excluded_by"], "pkg:preview");
    let object_path = native.join(retained["object"]["file"].as_str().unwrap());
    let object_bytes = fs::read(object_path).unwrap();
    let obj = object::File::parse(object_bytes.as_slice()).unwrap();
    assert_eq!(obj.format(), BinaryFormat::Coff);
    assert_eq!(obj.architecture(), Architecture::X86_64);
    let functions = retained["functions"].as_array().unwrap();
    let cost_key = format!("m{entry}::cost");
    let cost = functions.iter().find(|row| row["key"] == cost_key).unwrap();
    assert_eq!(cost["reason"], "caller");
    let cost_symbol = cost["symbol"].as_str().unwrap();
    assert!(obj.symbols().any(|sym| sym.is_definition() && sym.name().ok() == Some(cost_symbol)));
    let preview_key = format!("m{}::weight", find("preview")["id"].as_u64().unwrap());
    let preview = functions.iter().find(|row| row["key"] == preview_key).unwrap();
    assert_eq!(preview["reason"], "excluded");
    assert_eq!(preview["object_defined"], false);
    let image = fs::read(native.join(retained["image"]["file"].as_str().unwrap())).unwrap();
    assert_eq!(retained["image"]["appended_bytes"], 0);
    let pe_offset = u32::from_le_bytes(image[0x3c..0x40].try_into().unwrap()) as usize;
    assert_eq!(&image[..2], b"MZ");
    assert_eq!(&image[pe_offset..pe_offset + 6], b"PE\0\0\x64\x86");
    assert_eq!(&image[pe_offset + 24..pe_offset + 26], b"\x0b\x02");

    let archive = f.0.join("product.wanglib");
    let isolated = f.0.join("cold");
    fs::create_dir(&isolated).unwrap();
    fs::rename(f.0.join("source"), f.0.join("parked-source")).unwrap();
    assert!(!f.0.join("source").exists());
    fs::copy(&archive, isolated.join("product.wanglib")).unwrap();
    let expected_archive = fs::read(&archive).unwrap();
    let got = f.cli(&isolated, "inspect", "archive-interface product.wanglib --json", 0);
    assert!(got.stderr.is_empty());
    let got: Value = serde_json::from_slice(&got.stdout).unwrap();
    let interface = &got["interface"];
    let expected_files = [
        ("deps/pkg0/src/lib.wang", RULES), ("deps/pkg1/src/lib.wang", PREVIEW),
        ("src/main.wang", MAIN), ("src/meta.wang", META),
    ].map(|(file, text)| json!({"file":file,"bytes":text.len(),"sha256":digest(text)}));
    assert_eq!(got, json!({
        "format":"wang-archive-interface/1","ok":true,"error":null,"interface":{
            "scope":"checked-ordinary-archive-local-scalars","package":"terrain-report",
            "package_version":"1.2.3","abi":2,"target":"server","entry":"src/main.wang",
            "files":expected_files,
            "relative_imports":[{"from":"src/main.wang","alias":"meta","to":"src/meta.wang"}],
            "package_links":[
                {"from":"src/main.wang","package":"preview","to":"deps/pkg1/src/lib.wang"},
                {"from":"src/main.wang","package":"preview","to":"deps/pkg1/src/lib.wang"},
                {"from":"src/main.wang","package":"rules","to":"deps/pkg0/src/lib.wang"}
            ],
            "signatures":[
                {"file":"deps/pkg0/src/lib.wang","name":"weight","parameters":["int32"],"result":"int32"},
                {"file":"deps/pkg1/src/lib.wang","name":"weight","parameters":["int64"],"result":"int64"},
                {"file":"src/main.wang","name":"cost","parameters":["int32","int64"],"result":"int64"},
                {"file":"src/meta.wang","name":"qualifies","parameters":["int32"],"result":"bool"}
            ],
            "omitted_public_functions":1,
            "declared_required":["rules","preview"],"checked_referenced":["Io","preview","rules"],
            "baked_policy":{"allow":["Io","preview","rules"],"deny":[],"profiles":{}}
        }
    }));
    assert_eq!(interface["target"], "server");
    assert_eq!(fs::read(isolated.join("product.wanglib")).unwrap(), expected_archive);
    assert_eq!(fs::read_dir(&isolated).unwrap().count(), 1);
    assert!(fs::read_dir(f.0.join("home-inspect")).unwrap().next().is_none());
    let missing = f.cli(&isolated, "miss", "archive-interface absent.wanglib --json", 1);
    assert!(missing.stderr.is_empty());
    assert_eq!(serde_json::from_slice::<Value>(&missing.stdout).unwrap()["interface"], Value::Null);
}
