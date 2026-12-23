#![cfg(not(target_arch = "wasm32"))]

use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
use wang_core::{
    driver::{build, SourceWatchSession},
    hybrid::{build_lib2, Lib2Image},
    manifest::package_cache_dir,
    wanglib::ArchiveTarget,
    BufferHost, CheckedProject, Diagnostic, Vm,
};

const ORIGIN: &str = "local-w135-disconnected-origin";
const MANIFEST: &str = "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nentry = \"lib.wang\"\n";
const LIB: &str =
    "import \"./answer.wang\" as value;\npub fn answer() -> int { return value.answer(); }\n";
const ANSWER: &str = "pub fn answer() -> int { return 42; }\n";
const EMPTY_LOCK: &str = "version = 1\n";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..64 {
            let dir = std::env::temp_dir().join(format!(
                "w135-pin-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("{err}"),
            }
        }
        panic!("no unused pinned-checkout fixture directory");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// This integration executable has one test. Both values are restored before
// the scratch directory is released; no external origin can be contacted.
struct Environment {
    home: Option<OsString>,
    protocols: Option<OsString>,
}

impl Environment {
    fn offline(home: &Path) -> Self {
        let guard = Self {
            home: std::env::var_os("WANG_HOME"),
            protocols: std::env::var_os("GIT_ALLOW_PROTOCOL"),
        };
        std::env::set_var("WANG_HOME", home);
        std::env::set_var("GIT_ALLOW_PROTOCOL", "");
        guard
    }
}

impl Drop for Environment {
    fn drop(&mut self) {
        for (key, prior) in [
            ("WANG_HOME", self.home.as_ref()),
            ("GIT_ALLOW_PROTOCOL", self.protocols.as_ref()),
        ] {
            match prior {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

fn empty_git_config() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "wang-pinned-gitconfig-{}.config",
        std::process::id()
    ));
    if !path.exists() {
        let _ = fs::write(&path, b"");
    }
    path
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", empty_git_config())
        .args(["-C"])
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn commit(root: &Path) -> String {
    git(
        root,
        &[
            "-c",
            "user.name=Wang",
            "-c",
            "user.email=wang@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
        ],
    );
    git(root, &["rev-parse", "HEAD"])
}

fn app_pin(app: &Path, pin: &str) {
    fs::write(
        app.join("wang.lock"),
        format!(
            "version = 1\n[[packages]]\nname = \"dep\"\ngit = \"{ORIGIN}\"\ncommit = \"{pin}\"\n"
        ),
    )
    .unwrap();
}

fn run(program: std::sync::Arc<CheckedProject>) {
    let mut vm = Vm::new(BufferHost::new());
    vm.load(program, false).unwrap();
    assert_eq!(vm.run().unwrap(), 42);
}

fn publish(entry: &Path, archive: &Path) -> Result<Vec<u8>, Vec<Diagnostic>> {
    let build = build(entry)?;
    let (_image, bytes, _report) = build_lib2(&build, ArchiveTarget::Server)
        .map_err(|message| vec![Diagnostic::error_plain(message)])?;
    fs::write(archive, &bytes).unwrap();
    Ok(bytes)
}

fn verified_publish(entry: &Path, archive: &Path) -> Vec<u8> {
    let bytes = publish(entry, archive).unwrap();
    run(build(entry).unwrap().program);
    Lib2Image::decode(&bytes).expect("published WBC image must decode");
    bytes
}

fn refused(entry: &Path, archive: &Path, previous: &[u8], member: &str) {
    let errors = publish(entry, archive).expect_err("unverified bytes reached the real producer");
    assert!(
        errors.iter().any(|error| error.message.contains(member)
            && error.message.contains("does not match its locked Git blob")),
        "{errors:?}"
    );
    assert_eq!(fs::read(archive).unwrap(), previous);
}

#[test]
fn ordinary_build_and_pack_require_the_actual_pinned_git_inputs() {
    let scratch = Scratch::new();
    let _environment = Environment::offline(&scratch.0.join("home"));
    let cache = package_cache_dir(ORIGIN, None);
    fs::create_dir_all(&cache).unwrap();
    git(&cache, &["init", "-q"]);
    git(&cache, &["config", "core.autocrlf", "false"]);
    git(&cache, &["config", "core.hooksPath", ""]);
    git(&cache, &["config", "remote.origin.url", ORIGIN]);
    fs::write(cache.join(".gitignore"), "wang.lock\nonly-local.wang\n").unwrap();
    fs::write(cache.join("wang.toml"), MANIFEST).unwrap();
    fs::write(cache.join("lib.wang"), LIB).unwrap();
    fs::write(cache.join("answer.wang"), ANSWER).unwrap();
    git(&cache, &["add", "."]);
    let pin = commit(&cache);

    let app = scratch.0.join("app");
    fs::create_dir(&app).unwrap();
    fs::write(app.join("wang.toml"), format!(
        "[package]\nname = \"origin-probe\"\nversion = \"0.1.0\"\nentry = \"main.wang\"\n[dependencies]\ndep = {{ git = \"{ORIGIN}\" }}\n"
    )).unwrap();
    let entry = app.join("main.wang");
    fs::write(
        &entry,
        "import dep;\nfn main() -> int { return dep.answer(); }\n",
    )
    .unwrap();
    app_pin(&app, &pin);
    let owner = fs::read(app.join("wang.lock")).unwrap();
    let archive = app.join("existing.wanglib");
    let baseline = verified_publish(&entry, &archive);
    assert!(!cache.join("wang.lock").exists());

    fs::write(cache.join("answer.wang"), ANSWER.replace("42", "99")).unwrap();
    refused(&entry, &archive, &baseline, "answer.wang");
    assert!(fs::read_to_string(cache.join("answer.wang"))
        .unwrap()
        .contains("99"));
    fs::write(cache.join("answer.wang"), ANSWER).unwrap();

    fs::write(cache.join("wang.toml"), MANIFEST.replace("0.1.0", "9.9.9")).unwrap();
    refused(&entry, &archive, &baseline, "wang.toml");
    fs::write(cache.join("wang.toml"), MANIFEST).unwrap();

    fs::write(cache.join("wang.lock"), EMPTY_LOCK).unwrap();
    refused(&entry, &archive, &baseline, "wang.lock");
    fs::remove_file(cache.join("wang.lock")).unwrap();
    assert_eq!(git(&cache, &["rev-parse", "HEAD"]), pin);
    assert_eq!(fs::read(app.join("wang.lock")).unwrap(), owner);
    assert_eq!(verified_publish(&entry, &archive), baseline);

    if cfg!(windows) {
        for (name, text) in [
            ("wang.toml", MANIFEST),
            ("lib.wang", LIB),
            ("answer.wang", ANSWER),
        ] {
            fs::write(cache.join(name), text.replace('\n', "\r\n")).unwrap();
        }
        assert_eq!(verified_publish(&entry, &archive), baseline);
        let mut watcher = SourceWatchSession::default();
        let watched = watcher.build_path(&entry, None).unwrap();
        let observed = watcher.snapshot_for_build(&watched, None);
        assert_eq!(
            observed,
            observed.recapture(),
            "poll must keep witnessed disk rendering"
        );
        // Two authentic source lines with only one CRLF is not a full checkout rendering.
        fs::write(cache.join("lib.wang"), LIB.replacen('\n', "\r\n", 1)).unwrap();
        refused(&entry, &archive, &baseline, "lib.wang");
        for (name, text) in [
            ("wang.toml", MANIFEST),
            ("lib.wang", LIB),
            ("answer.wang", ANSWER),
        ] {
            fs::write(cache.join(name), text).unwrap();
        }
    }

    // A declared optional lock that is present in the selected commit is
    // mandatory input, even when the current project has no transitive edge.
    fs::write(cache.join("wang.lock"), EMPTY_LOCK).unwrap();
    git(&cache, &["add", "-f", "wang.lock"]);
    let with_lock = commit(&cache);
    app_pin(&app, &with_lock);
    let verified = verified_publish(&entry, &archive);
    fs::remove_file(cache.join("wang.lock")).unwrap();
    refused(&entry, &archive, &verified, "wang.lock");
    fs::write(cache.join("wang.lock"), EMPTY_LOCK).unwrap();

    // The committed importer cannot delegate a file read to an ignored,
    // worktree-only source that consequently has no blob in the pin.
    fs::write(
        cache.join("lib.wang"),
        LIB.replace("answer.wang", "only-local.wang"),
    )
    .unwrap();
    fs::write(cache.join("only-local.wang"), ANSWER).unwrap();
    git(&cache, &["add", "lib.wang"]);
    let missing_member = commit(&cache);
    app_pin(&app, &missing_member);
    refused(&entry, &archive, &verified, "only-local.wang");
    assert_eq!(git(&cache, &["rev-parse", "HEAD"]), missing_member);
    assert!(cache.join("only-local.wang").exists());
    sibling_batch_witness(&cache, &app, &entry, &archive);
}

fn measured_input_commands(trace: &Path, entry: &Path) -> (wang_core::Build, (usize, usize)) {
    struct TraceEnv(Option<OsString>);
    impl Drop for TraceEnv {
        fn drop(&mut self) {
            match &self.0 {
                Some(previous) => std::env::set_var("GIT_TRACE2_EVENT", previous),
                None => std::env::remove_var("GIT_TRACE2_EVENT"),
            }
        }
    }
    let saved = TraceEnv(std::env::var_os("GIT_TRACE2_EVENT"));
    assert!(!trace.exists());
    std::env::set_var("GIT_TRACE2_EVENT", trace);
    let built = build(entry);
    drop(saved);
    let (mut trees, mut blobs) = (0, 0);
    for line in fs::read_to_string(trace).unwrap().lines() {
        let event: serde_json::Value = serde_json::from_str(line).unwrap();
        if event["event"] != "start" {
            continue;
        }
        let Some(args) = event["argv"].as_array() else {
            continue;
        };
        if args.iter().any(|arg| arg == "ls-tree") {
            trees += 1;
        }
        if args
            .windows(2)
            .any(|pair| pair[0] == "cat-file" && pair[1] == "blob")
        {
            blobs += 1;
        }
    }
    (built.unwrap(), (trees, blobs))
}

fn sibling_batch_witness(cache: &Path, app: &Path, entry: &Path, archive: &Path) {
    let mut library = String::new();
    for index in 0..16 {
        let name = format!("part{index}.wang");
        fs::write(cache.join(&name), ANSWER).unwrap();
        git(cache, &["add", &name]);
        library.push_str(&format!("import \"./{name}\" as p{index};\n"));
    }
    library
        .push_str("pub fn answer() -> int { Assert(p15.answer() == 42); return p0.answer(); }\n");
    fs::write(cache.join("lib.wang"), library).unwrap();
    git(cache, &["add", "lib.wang"]);
    let pin = commit(cache);
    app_pin(app, &pin);

    let trace = app.join("pin-input-git-trace.jsonl");
    let (checked, commands) = measured_input_commands(&trace, entry);
    // Exact config pair, entry, and 16 sibling names get three tree queries;
    // the manifest, lock, entry and one identical leaf blob get four reads.
    // The same graph previously required 19 queries and 19 blob reads.
    assert_eq!(commands, (3, 4));
    let (_image, previous, _report) = build_lib2(&checked, ArchiveTarget::Server).unwrap();
    fs::write(archive, &previous).unwrap();
    run(checked.program);
    Lib2Image::decode(&previous).expect("published WBC image must decode");

    // A later identical-OID sibling still uses its own working bytes, and
    // a later load cannot reuse an earlier accepted disk observation.
    let last = cache.join("part15.wang");
    fs::write(&last, ANSWER.replace("42", "99")).unwrap();
    refused(entry, archive, &previous, "part15.wang");
    fs::write(&last, ANSWER).unwrap();

    // Even a normal-looking file with byte-identical contents cannot
    // satisfy a nonregular Git tree entry. No OS symlink is needed.
    let oid = git(cache, &["rev-parse", "HEAD:part15.wang"]);
    let object = format!("120000,{oid},part15.wang");
    git(cache, &["update-index", "--add", "--cacheinfo", &object]);
    let mode_pin = commit(cache);
    app_pin(app, &mode_pin);
    let diagnostics = publish(entry, archive).expect_err("nonregular tree mode accepted");
    assert!(
        diagnostics.iter().any(|error| {
            error.message.contains("part15.wang") && error.message.contains("locked Git entry")
        }),
        "{diagnostics:?}"
    );
    assert_eq!(fs::read(archive).unwrap(), previous);
}
