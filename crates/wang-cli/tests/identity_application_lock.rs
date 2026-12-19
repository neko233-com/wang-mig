//! Real offline Windows CLI. All Git metadata lives under a freshly owned
//! directory; the origin strings identify installed fixtures, never remotes.
#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

#[allow(dead_code)]
mod support;
#[path = "../src/native_test/windows_job.rs"]
mod windows_job;

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs};
use windows_job::{Capture, Image};

const SOURCE: &str = "stable-symbols app --json";
const VERIFY: &str = "stable-symbols proof.wanglib --verify-source app --json";
const PACK: &str = "build-lib app --provenance -o proof.wanglib";
const CLASH: &str = "conflicting wang.lock pins for dependency shared";

struct Case {
    root: PathBuf,
    git: PathBuf,
    environment: Vec<u16>,
    nested_git: bool,
}

impl Drop for Case {
    fn drop(&mut self) {
        let Ok(tmp) = env::temp_dir().canonicalize() else { return };
        if self.root.canonicalize().is_ok_and(|p| p.parent() == Some(tmp.as_path())) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

impl Case {
    fn new() -> Self {
        let root = support::exclusive_temp_dir("dual-pin");
        let git = env::split_paths(&env::var_os("PATH").unwrap())
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("git.exe"))
            .find(|exe| exe.is_file())
            .expect("place native Git first on PATH");
        let system = PathBuf::from(env::var_os("SYSTEMROOT").unwrap());
        fs::write(root.join("empty.config"), "").unwrap();
        // Pass an explicit environment, not the invoking user's Git config,
        // directory, object store, credentials or Wang package home.
        let mut vars = BTreeMap::<&str, OsString>::new();
        for key in ["HOME", "USERPROFILE", "LOCALAPPDATA", "TEMP", "TMP", "GIT_CEILING_DIRECTORIES"] {
            vars.insert(key, root.clone().into());
        }
        vars.insert("WANG_HOME", root.join("cache").into());
        vars.insert("SYSTEMROOT", system.clone().into());
        vars.insert("WINDIR", system.clone().into());
        vars.insert("SystemDrive", env::var_os("SystemDrive")
            .unwrap_or_else(|| "C:".into()));
        let tools = [git.parent().unwrap().to_path_buf(), system.join("System32")];
        vars.insert("PATH", env::join_paths(tools).unwrap());
        vars.insert("GIT_CONFIG_GLOBAL", root.join("empty.config").into());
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
        Self { root, git, environment, nested_git: false }
    }

    fn launch(&self, exe: &Path, cwd: &Path, args: &str, exit: i32) -> Capture {
        let mut image = Image::new(exe);
        image.cwd = Some(cwd);
        image.tail = args;
        image.environment = Some(&self.environment);
        image.nested_git = self.nested_git;
        let output = image.capture(Some(Duration::from_secs(25))).unwrap();
        eprintln!("{args} exit={:?} stdout={:X} stderr={:X}",
            output.status.as_ref().and_then(|s| s.code()),
            Sha256::digest(&output.stdout), Sha256::digest(&output.stderr));
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.issues.is_empty(), "{args}: {:?} {error}", output.issues);
        assert_eq!(output.status.unwrap().code(), Some(exit), "{args}: {error} {}",
            String::from_utf8_lossy(&output.stdout));
        output
    }

    fn cli(&self, args: &str, exit: i32) -> Capture {
        self.launch(Path::new(env!("CARGO_BIN_EXE_wang")), &self.root, args, exit)
    }

    fn check(&self, args: &str, exit: i32) -> Value {
        let out = self.cli(args, exit);
        assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["format"], "wang-check/1");
        assert_eq!(doc["ok"], exit == 0, "{doc}");
        doc
    }

    fn symbols(&self, args: &str, exit: i32) -> Value {
        let out = self.cli(args, exit);
        assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["format"], "wang-stable-symbols/1");
        assert_eq!(doc["ok"], exit == 0, "{doc}");
        if exit != 0 {
            assert!(doc["symbols"].is_null(), "{doc}");
        }
        doc
    }

    fn rejects(&self, args: &str, expected: &str) {
        let doc = self.symbols(args, 1);
        assert!(doc["diagnostics"].as_array().unwrap().iter().any(|d| {
            d["code"] == "E_STABLE_SYMBOL_LOCK" &&
                d["message"].as_str().unwrap_or("").contains(expected)
        }), "{expected}: {doc}");
    }

    fn repo(&self, name: &str) -> PathBuf {
        self.root.join("cache/pkg").join(format!("pins.invalid-team-{name}-head"))
    }

    fn git(&self, repo: &Path, args: &str) -> String {
        assert!(repo.starts_with(&self.root));
        let out = self.launch(&self.git, repo, args, 0);
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn install(&self, name: &str, deps: &str, code: &str, lock: &str) -> String {
        let dir = self.repo(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("wang.toml"), format!(
            "[package]\nname='same'\nstable_id='test.same'\nversion='1.0.0'\nentry='lib.wang'\n{deps}"
        )).unwrap();
        fs::write(dir.join("lib.wang"), code).unwrap();
        if !lock.is_empty() {
            fs::write(dir.join("wang.lock"), lock).unwrap();
        }
        self.git(&dir, "init -q --template= --initial-branch=fixture");
        self.git(&dir, &format!("config --local remote.origin.url https://pins.invalid/team/{name}.git"));
        self.git(&dir, "add -f -- .");
        self.git(&dir, "commit -qm fixture");
        self.git(&dir, "rev-parse HEAD")
    }

    fn app(&self, deps: &str, source: &str) {
        let dir = self.root.join("app");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("wang.toml"), format!(
            "[package]\nname='root'\nstable_id='test.root'\nentry='main.wang'\n[dependencies]\n{deps}"
        )).unwrap();
        fs::write(dir.join("main.wang"), source).unwrap();
    }
}

fn row(key: &str, repo: &str, commit: &str) -> String {
    format!("[[packages]]\nname='{key}'\ngit='https://pins.invalid/team/{repo}.git'\ncommit='{commit}'\n")
}

#[test]
fn two_origins_one_key_agree_across_source_and_provenance() {
    let mut f = Case::new();
    f.nested_git = true;
    let west_src = "@WangSymbol(id=\"amount\")\npub fn amount() -> int { return Math.Iabs(-17); }\n";
    let west = f.install("west", "", west_src, "");
    let east = f.install("east", "",
        "@WangSymbol(id=\"amount\")\npub fn amount() -> int { return 25; }\n\
         pub fn local_only() -> int { return amount(); }\n", "");
    let edge = row("shared", "west", &west);
    let declaring = format!("version=1\n{edge}");
    let bridge = f.install("bridge",
        "[dependencies]\nshared={git='https://pins.invalid/team/west.git'}\n",
        "import shared as inner;\nfn local_only() -> int { return inner.amount(); }\n\
         pub fn read() -> int { return local_only(); }\n", &declaring);
    let app_src = "import via as outer; import shared as direct;\n\
                   fn main() { Io.Println(outer.read() + direct.local_only()); }\n";
    f.app("via={git='https://pins.invalid/team/bridge.git'}\nshared={git='https://pins.invalid/team/east.git'}\n\
           [modules]\nallow=['Io','Math','via','shared']\n\
           [modules.profiles.no_math]\nallow=['Io','Math','via','shared']\ndeny=['Math']\n",
        app_src);
    let lock = f.root.join("app/wang.lock");
    let dormant = row("shared", "west", &east).replace("west.git", "west");
    let direct = format!("version=1\n{}{}{}{dormant}", row("via", "bridge", &bridge),
        row("shared", "east", &east), row("unrelated", "west", &east));
    let matching = format!("{direct}{edge}");
    fs::write(&lock, &matching).unwrap();
    let healthy = f.check("check app --json", 0);
    assert_eq!(healthy["modules"], 4, "{healthy}");
    eprintln!("full check: {healthy}");
    let symbols = f.symbols(SOURCE, 0)["symbols"].clone();
    let items = symbols.as_array().unwrap();
    assert_eq!(items.len(), 2);
    for (repo, pin) in [("west", &west), ("east", &east)] {
        assert!(items.iter().any(|item| item["declared_id"] == "amount"
            && item["module"] == "lib.wang"
            && item["package"]["git"]["origin"] == format!("https://pins.invalid/team/{repo}")
            && item["package"]["git"]["commit"] == pin.as_str()), "{symbols}");
    }
    assert_ne!(items[0]["symbol_id"], items[1]["symbol_id"]);
    assert_ne!(items[0]["package"]["package_id"], items[1]["package"]["package_id"]);
    f.cli(PACK, 0);
    let output = f.root.join("proof.wanglib");
    let bytes = fs::read(&output).unwrap();
    let archive_hash = format!("{:x}", Sha256::digest(&bytes));
    eprintln!("provenance={archive_hash} bytes={} west={west} east={east} bridge={bridge}", bytes.len());
    let verified = f.symbols(VERIFY, 0);
    assert_eq!(verified["symbols"], symbols);
    assert_eq!(verified["archive_sha256"], archive_hash);
    assert_eq!(fs::read_to_string(&lock).unwrap(), matching);

    // Neither a second selected origin, an unrelated key nor a spelling
    // equivalent only after stable-ID normalization can select this edge.
    fs::write(&lock, &direct).unwrap();
    assert_eq!(f.symbols(SOURCE, 0)["symbols"], symbols);
    let conflict = format!("{direct}{}", row("shared", "west", &east));
    fs::write(&lock, &conflict).unwrap();
    f.rejects(VERIFY, CLASH);
    let ordinary = f.cli("check app", 1);
    assert!(String::from_utf8_lossy(&ordinary.stderr).contains(CLASH));
    let refused = f.cli(PACK, 1);
    assert!(String::from_utf8_lossy(&refused.stderr).contains(CLASH));
    assert_eq!(fs::read(&output).unwrap(), bytes);
    assert_eq!(fs::read_to_string(&lock).unwrap(), conflict);
    assert_eq!(fs::read_to_string(f.repo("bridge").join("wang.lock")).unwrap(), declaring);

    fs::write(&lock, &matching).unwrap();
    // The policy is application-wide, not per package. With both same-name
    // leaves installed, only the actual builtin call in west is disabled.
    let restricted = "check app --profile no_math --json";
    let denied = f.check(restricted, 1);
    let rejects: Vec<_> = denied["diagnostics"].as_array().unwrap().iter()
        .filter(|d| d["code"] == "E_MODULE_DENIED").collect();
    assert_eq!(rejects.len(), 1, "{denied}");
    let d = rejects[0];
    assert!(d["message"].as_str().unwrap().contains("`Math`"), "{denied}");
    let file = Path::new(d["file"].as_str().unwrap()).canonicalize().unwrap();
    assert_eq!(file, f.repo("west").join("lib.wang").canonicalize().unwrap());
    let start = west_src.find("Math.Iabs").unwrap();
    assert_eq!(d["span"]["start"], start);
    assert_eq!(d["span"]["end"], start + "Math.Iabs".len());
    eprintln!("west/lib.wang: {} span={}", d["code"], d["span"]);

    let entry = f.root.join("app/main.wang");
    fs::write(&entry, "import shared as direct;\nfn main() { Io.Println(direct.local_only()); }\n").unwrap();
    let isolated = f.check(restricted, 0);
    assert_eq!(isolated["modules"], 2, "{isolated}");
    eprintln!("direct-only check under same profile: {isolated}");
    // Change only the receiver. Both imports remain present; the public
    // declaration on direct must not make the private one on outer visible.
    fs::write(&entry, app_src.replace("direct.local_only()", "outer.local_only()")).unwrap();
    let error = f.symbols(SOURCE, 1);
    assert!(error["diagnostics"].as_array().unwrap().iter().any(|d| {
        d["message"] == "function `outer.local_only` is private"
    }), "{error}");
    eprintln!("outer.local_only private; direct.local_only public");
    for (repo, pin) in [("west", west), ("east", east), ("bridge", bridge)] {
        assert_eq!(f.git(&f.repo(repo), "rev-parse HEAD"), pin);
        assert!(f.git(&f.repo(repo), "status --porcelain --untracked-files=all").is_empty());
    }
}

#[test]
fn selected_pin_errors_precede_access_to_uninstalled_leaf() {
    let f = Case::new();
    let pin = "1".repeat(40);
    let edge = row("shared", "missing", &pin);
    // This is a declaring path package, not an exported durable identity.
    // Its uninstalled Git child must fail at the lock rather than the cache.
    f.app("via={path='../declaring'}\n", "import via;\nfn main() {}\n");
    let parent = f.root.join("declaring");
    fs::create_dir(&parent).unwrap();
    fs::write(parent.join("wang.toml"),
        "[package]\nname='owner'\nentry='lib.wang'\n[dependencies]\nshared={git='https://pins.invalid/team/missing.git'}\n").unwrap();
    fs::write(parent.join("lib.wang"), "import shared;\n").unwrap();
    let app_lock = f.root.join("app/wang.lock");
    let owner_lock = parent.join("wang.lock");
    let matching = format!("version=1\n{edge}");
    fs::write(&app_lock, &matching).unwrap();
    f.rejects(SOURCE, "requires an existing wang.lock pin");
    assert!(!owner_lock.exists());
    fs::write(&owner_lock, format!("{matching}tag='wrong'\n")).unwrap();
    f.rejects(SOURCE, "reference does not match");
    fs::write(&owner_lock, &matching).unwrap();
    for (rows, reason) in [
        (row("shared", "missing", &"2".repeat(40)), CLASH),
        (row("shared", "missing", "abc"), "invalid wang.lock commit"),
        (format!("{edge}{edge}"), "ambiguous wang.lock"),
        (edge, "is not installed in the package cache"),
    ] {
        let text = format!("version=1\n{rows}");
        fs::write(&app_lock, &text).unwrap();
        f.rejects(SOURCE, reason);
        assert_eq!(fs::read_to_string(&app_lock).unwrap(), text);
        assert_eq!(fs::read_to_string(&owner_lock).unwrap(), matching);
        assert!(!f.repo("missing").exists());
    }
}
