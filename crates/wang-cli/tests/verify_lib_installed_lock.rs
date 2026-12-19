//! Real Windows CLI with two authored Git fixtures in an exclusive local cache.
//! Only the ordinary trusted source is executed. The candidate remains data.
#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

#[allow(dead_code)]
mod support;
#[path = "../src/native_test/windows_job.rs"]
mod windows_job;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs};
use windows_job::{Capture, Image};

struct Fixture {
    root: PathBuf,
    git: PathBuf,
    environment: Vec<u16>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let Ok(tmp) = env::temp_dir().canonicalize() else { return };
        if self.root.canonicalize().is_ok_and(|p| p.parent() == Some(tmp.as_path())) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

impl Fixture {
    fn new() -> Self {
        let root = support::exclusive_temp_dir("installed-archive");
        let git = env::split_paths(&env::var_os("PATH").unwrap())
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("git.exe"))
            .find(|exe| exe.is_file()).expect("place native Git on PATH");
        let system = PathBuf::from(env::var_os("SystemRoot").unwrap());
        let empty = root.join("empty.config");
        fs::write(&empty, "").unwrap();
        let mut vars = BTreeMap::<&str, OsString>::new();
        for key in ["HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "TEMP", "TMP", "GIT_CEILING_DIRECTORIES"] {
            vars.insert(key, root.clone().into());
        }
        vars.insert("WANG_HOME", root.join("cache").into());
        for key in ["SYSTEMROOT", "WINDIR"] { vars.insert(key, system.clone().into()); }
        vars.insert("SystemDrive", env::var_os("SystemDrive").unwrap_or_else(|| "C:".into()));
        vars.insert("PATH", env::join_paths([git.parent().unwrap().to_owned(), system.join("System32")]).unwrap());
        vars.insert("GIT_CONFIG_GLOBAL", empty.into());
        for (key, value) in [
            ("GIT_CONFIG_NOSYSTEM", "1"), ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_ALLOW_PROTOCOL", "none"), ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_AUTHOR_NAME", "fixture"), ("GIT_AUTHOR_EMAIL", "fixture@example.invalid"),
            ("GIT_COMMITTER_NAME", "fixture"), ("GIT_COMMITTER_EMAIL", "fixture@example.invalid"),
            ("GIT_CONFIG_COUNT", "1"), ("GIT_CONFIG_KEY_0", "core.autocrlf"),
            ("GIT_CONFIG_VALUE_0", "false"),
        ] {
            vars.insert(key, value.into());
        }
        let mut entries: Vec<_> = vars.into_iter().collect();
        entries.sort_by(|a, b| a.0.to_ascii_uppercase().cmp(&b.0.to_ascii_uppercase()));
        let mut environment = Vec::new();
        for (key, value) in entries {
            environment.extend(key.encode_utf16());
            environment.push('=' as u16);
            environment.extend(value.encode_wide());
            environment.push(0);
        }
        environment.push(0);
        Self { root, git, environment }
    }

    fn launch(&self, exe: &Path, cwd: &Path, args: &str, code: i32) -> Capture {
        let mut image = Image::new(exe);
        image.cwd = Some(cwd);
        image.tail = args;
        image.environment = Some(&self.environment);
        image.nested_git = true;
        let got = image.capture(Some(Duration::from_secs(20))).unwrap();
        let err = String::from_utf8_lossy(&got.stderr);
        assert!(got.issues.is_empty(), "{args}: {:?} {err}", got.issues);
        assert_eq!(got.status.as_ref().and_then(|status| status.code()), Some(code), "{args}: {err}");
        got
    }

    fn cli(&self, args: &str, exit: i32) -> Capture {
        self.launch(Path::new(env!("CARGO_BIN_EXE_wang")), &self.root, args, exit)
    }

    fn git(&self, path: &Path, args: &str) -> String {
        assert!(path.starts_with(&self.root));
        let got = self.launch(&self.git, path, args, 0);
        String::from_utf8(got.stdout).unwrap().trim().into()
    }

    fn repo(&self, package: &str) -> PathBuf {
        self.root.join("cache/pkg").join(format!("tile-fixture.invalid-team-{package}-head"))
    }

    fn install(&self, package: &str, dependencies: &str, source: &str, lock: Option<&str>) -> String {
        let repo = self.repo(package);
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("wang.toml"), format!(
            "[package]\nname='{package}'\nversion='1.0.0'\nentry='src/lib.wang'\n{dependencies}"
        )).unwrap();
        fs::write(repo.join("src/lib.wang"), source).unwrap();
        if let Some(lock) = lock { fs::write(repo.join("wang.lock"), lock).unwrap(); }
        self.git(&repo, "init -q --template= --initial-branch=fixture");
        // Set only metadata inside this disposable repository; never access its URL.
        self.git(&repo, &format!("config --local remote.origin.url {}", origin(package)));
        self.git(&repo, "add -- .");
        self.git(&repo, "commit -qm fixture");
        self.git(&repo, "rev-parse HEAD")
    }

    fn write_app(&self, name: &str, bonus: i32, lock: &str) {
        let app = self.root.join(name);
        fs::create_dir(&app).unwrap();
        fs::write(app.join("wang.toml"), format!(
            "[package]\nname='tile-costs'\nversion='1.0.0'\nentry='main.wang'\n\
             [dependencies]\nterrain={{git='{}'}}\n", origin("terrain")
        )).unwrap();
        fs::write(app.join("wang.lock"), lock).unwrap();
        fs::write(app.join("main.wang"), format!(
            "import terrain;\nfn main() {{\n    Io.Println(\"7:\" + ToString(terrain.cost(7, {bonus})));\n\
                 Io.Println(\"12:\" + ToString(terrain.cost(12, 5)));\n}}\n"
        )).unwrap();
    }

    fn verify(&self, reference: &str, installed: bool, code: i32) -> Value {
        let flag = if installed { " --installed-lock" } else { "" };
        let got = self.cli(&format!("verify-lib old.wanglib --source {reference} --json{flag}"), code);
        assert!(got.stderr.is_empty(), "{}", String::from_utf8_lossy(&got.stderr));
        let report: Value = serde_json::from_slice(&got.stdout).unwrap();
        assert_eq!(report["format"], "wang-verify-lib/1");
        assert_eq!(report["ok"], code == 0);
        report
    }
}

fn origin(package: &str) -> String {
    format!("https://tile-fixture.invalid/team/{package}.git")
}

fn row(package: &str, commit: &str) -> String {
    format!("[[packages]]\nname='{package}'\ngit='{}'\ncommit='{commit}'\n", origin(package))
}

fn digest(bytes: &[u8]) -> String { format!("{:x}", Sha256::digest(bytes)) }

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Option<String>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Option<String>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let ty = entry.file_type().unwrap();
            let name = path.strip_prefix(root).unwrap().to_owned();
            if ty.is_dir() {
                out.insert(name, None);
                walk(root, &path, out);
            } else {
                assert!(ty.is_file(), "unexpected entry: {path:?}");
                out.insert(name, Some(digest(&fs::read(path).unwrap())));
            }
        }
    }
    let mut files = BTreeMap::new();
    walk(root, root, &mut files);
    files
}

#[test]
fn ordinary_archive_matches_only_the_exact_already_installed_transitive_lock_graph() {
    let f = Fixture::new();
    let palette = f.install("palette", "", "pub fn weight(tile: int32) -> int32 { return tile * 4; }\n", None);
    let transitive = row("palette", &palette);
    let terrain = f.install(
        "terrain", &format!("[dependencies]\npalette={{git='{}'}}\n", origin("palette")),
        "import palette;\npub fn cost(tile: int32, bonus: int32) -> int32 { return palette.weight(tile) + bonus; }\n",
        Some(&format!("version=1\n{transitive}")),
    );
    let lock = format!("version=1\n{}{transitive}", row("terrain", &terrain));
    f.write_app("app", 3, &lock);
    f.write_app("changed", 4, &lock);
    // The reference is a lawful game-tool workload; 7*4+3=31, 12*4+5=53.
    assert_eq!(f.cli("run app", 0).stdout.as_slice(), b"7:31\n12:53\n");
    f.cli("build-lib app -o old.wanglib", 0);
    f.cli("build-lib changed -o changed.wanglib", 0);
    let old = fs::read(f.root.join("old.wanglib")).unwrap();
    let changed = fs::read(f.root.join("changed.wanglib")).unwrap();
    assert_eq!(&old[..8], b"WANGLIB\x01");
    let header: Value = serde_json::from_slice(&old[8..]).unwrap();
    assert_eq!(header["abi"], 2);
    assert_eq!(header["required"], json!(["terrain", "palette"]));
    assert_eq!(header["links"].as_array().unwrap().len(), 2);
    assert_eq!(header["files"].as_array().unwrap().len(), 3);
    let difference = old.iter().zip(&changed).position(|(a, b)| a != b).unwrap();
    // A normal build would fail a missing hook; neither reference hook may run
    // during verification. This metadata does not affect ordinary archive bytes.
    for app in ["app", "changed"] {
        use std::io::Write;
        let mut manifest = fs::OpenOptions::new().append(true).open(f.root.join(app).join("wang.toml")).unwrap();
        manifest.write_all(b"\n[build]\nbefore='must-not-run.wang'\nafter='must-not-run.wang'\non_fail='must-not-run.wang'\n").unwrap();
    }
    let original = snapshot(&f.root);
    let default = f.verify("app", false, 2);
    assert_eq!(default["status"], "unverified");
    assert!(default["diagnostics"].as_array().unwrap().iter().any(|d| d["code"] == "E_VERIFY_NONLOCAL"));
    let equal = f.verify("app", true, 0);
    assert_eq!(equal["status"], "match");
    assert_eq!(equal["evidence"]["candidate"]["sha256"], digest(&old));
    assert_eq!(equal["evidence"]["expected"], equal["evidence"]["candidate"]);
    assert!(equal["evidence"]["first_difference"].is_null());
    let different = f.verify("changed", true, 1);
    assert_eq!(different["status"], "different");
    assert_eq!(different["evidence"]["first_difference"], difference);
    assert_eq!(different["evidence"]["candidate"]["sha256"], digest(&old));
    assert_eq!(different["evidence"]["expected"]["sha256"], digest(&changed));
    assert_eq!(snapshot(&f.root), original);
    fs::rename(f.repo("palette"), f.root.join("parked-palette")).unwrap();
    let absent = snapshot(&f.root);
    let missing = f.verify("app", true, 2);
    assert_eq!(missing["status"], "unverified");
    assert_eq!(missing["failure_stage"], "reference_validation");
    assert!(missing["evidence"].is_null());
    assert!(missing["diagnostics"].as_array().unwrap().iter().any(|d| d["code"] == "E_VERIFY_INSTALLED_LOCK"));
    assert_eq!(snapshot(&f.root), absent);
}
