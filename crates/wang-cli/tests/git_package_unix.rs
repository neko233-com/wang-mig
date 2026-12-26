//! Cross-platform package acquisition on Unix hosts with a private local
//! `file://` origin. Exercises hardened transport admission, lock pin
//! retention offline, explicit `--update`, and failure rollback of lock bytes.
#![cfg(unix)]

#[allow(dead_code)]
mod support;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self(support::exclusive_temp_dir("git-package-unix"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.join("empty.gitconfig"))
        .env("GIT_CONFIG_COUNT", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn wang(app: &Path, home: &Path, protocol: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(app)
        .env("WANG_HOME", home)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", protocol)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", app.join("empty.gitconfig"))
        .env("GIT_CONFIG_COUNT", "0")
        .args(args)
        .output()
        .unwrap()
}

fn write_app(app: &Path, git_url: &str, selector: &str) {
    fs::create_dir_all(app).unwrap();
    fs::write(app.join("empty.gitconfig"), "").unwrap();
    fs::write(
        app.join("wang.toml"),
        format!(
            "[package]\nname='app'\nentry='main.wang'\n[dependencies]\nlib = {{ git = '{git_url}'{selector} }}\n"
        ),
    )
    .unwrap();
    fs::write(
        app.join("main.wang"),
        "import lib;\nfn main() { Io.Println(lib.answer()); }\n",
    )
    .unwrap();
}

#[test]
fn file_origin_acquires_offline_retains_pin_and_update_advances_atomically() {
    let scratch = Scratch::new();
    let origin = scratch.0.join("origin");
    fs::create_dir_all(&origin).unwrap();
    fs::write(origin.join("empty.gitconfig"), "").unwrap();
    git(&origin, &["init", "-q", "--initial-branch=main", "--template="]);
    fs::write(
        origin.join("wang.toml"),
        "[package]\nname='library'\nentry='lib.wang'\n",
    )
    .unwrap();
    fs::write(origin.join("lib.wang"), "pub fn answer() -> int { return 7; }\n").unwrap();
    git(&origin, &["add", "wang.toml", "lib.wang"]);
    git(&origin, &["commit", "-qm", "v1"]);
    let url = format!(
        "file://{}",
        origin
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .replace('%', "%25")
            .replace(' ', "%20")
    );
    let app = scratch.0.join("app");
    let home = scratch.0.join("home");
    write_app(&app, &url, ", branch = 'main'");

    let first = wang(&app, &home, "file", &["get", ".", "--update"]);
    assert!(first.status.success(), "{first:?}");
    let lock = fs::read_to_string(app.join("wang.lock")).unwrap();
    assert!(lock.contains("commit = "), "{lock}");
    let run = wang(&app, &home, "none", &["run", "main.wang"]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"7\n");

    // Advance the origin; an offline ordinary get must retain the pinned commit.
    fs::write(origin.join("lib.wang"), "pub fn answer() -> int { return 9; }\n").unwrap();
    git(&origin, &["add", "lib.wang"]);
    git(&origin, &["commit", "-qm", "v2"]);
    let pinned = wang(&app, &home, "none", &["get", "."]);
    assert!(pinned.status.success(), "{pinned:?}");
    assert_eq!(fs::read_to_string(app.join("wang.lock")).unwrap(), lock);
    let still = wang(&app, &home, "none", &["run", "main.wang"]);
    assert!(still.status.success(), "{still:?}");
    assert_eq!(still.stdout, b"7\n");

    // Explicit update without transport admission fails before touching the lock.
    let refused = wang(&app, &home, "none", &["get", ".", "--update"]);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("E_GIT_TRANSPORT"));
    assert_eq!(fs::read_to_string(app.join("wang.lock")).unwrap(), lock);

    let advanced = wang(&app, &home, "file", &["get", ".", "--update"]);
    assert!(advanced.status.success(), "{advanced:?}");
    let updated = fs::read_to_string(app.join("wang.lock")).unwrap();
    assert_ne!(updated, lock);
    let run = wang(&app, &home, "none", &["run", "main.wang"]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"9\n");
}

#[test]
fn default_head_dependency_clones_offline_and_rejects_unadmitted_protocol() {
    let scratch = Scratch::new();
    let origin = scratch.0.join("origin");
    fs::create_dir_all(&origin).unwrap();
    fs::write(origin.join("empty.gitconfig"), "").unwrap();
    git(&origin, &["init", "-q", "--initial-branch=main", "--template="]);
    fs::write(
        origin.join("wang.toml"),
        "[package]\nname='library'\nentry='lib.wang'\n",
    )
    .unwrap();
    fs::write(origin.join("lib.wang"), "pub fn answer() -> int { return 11; }\n").unwrap();
    git(&origin, &["add", "wang.toml", "lib.wang"]);
    git(&origin, &["commit", "-qm", "v1"]);
    let url = format!(
        "file://{}",
        origin
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .replace('%', "%25")
            .replace(' ', "%20")
    );
    let app = scratch.0.join("app");
    let home = scratch.0.join("home");
    write_app(&app, &url, "");
    let unadmitted = wang(&app, &home, "none", &["get", "."]);
    assert!(!unadmitted.status.success(), "{unadmitted:?}");
    assert!(String::from_utf8_lossy(&unadmitted.stderr).contains("E_GIT_TRANSPORT"));
    assert!(!app.join("wang.lock").exists());

    let acquired = wang(&app, &home, "file", &["get", "."]);
    assert!(acquired.status.success(), "{acquired:?}");
    let run = wang(&app, &home, "none", &["run", "main.wang"]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"11\n");

    let bad = scratch.0.join("bad");
    write_app(&bad, "http://127.0.0.1:1/repo", "");
    let refused = wang(&bad, &home, "file", &["get", ".", "--update"]);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("E_GIT_TRANSPORT"));

    // HTTPS is admitted by default but must be refused before Git runs when
    // the process transport policy excludes it.
    let https = scratch.0.join("https-policy");
    write_app(&https, "https://example.invalid/wang/lib.git", "");
    let excluded = wang(&https, &home, "file", &["get", "."]);
    assert!(!excluded.status.success(), "{excluded:?}");
    assert!(String::from_utf8_lossy(&excluded.stderr).contains("E_GIT_TRANSPORT"));
    assert!(!https.join("wang.lock").exists());
}
