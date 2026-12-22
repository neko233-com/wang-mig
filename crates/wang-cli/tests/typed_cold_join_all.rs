#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

// WBC executable archive coverage for typed task joins on Win64. The old
// typed-cold `WANGLIB\x02` container and its pack-time authority checks were
// removed with the legacy archive format.

#[allow(dead_code)]
mod support;
#[allow(dead_code)]
#[path = "../src/native_test/windows_job.rs"]
mod windows_job;

use std::{fs, path::{Path, PathBuf}, time::Duration};
use windows_job::{Capture, Image};

const RUN: &str = "run app.wanglib --error-format json";

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn stock(cwd: &Path, tail: &str, exit: i32) -> Capture {
    let mut image = Image::new(Path::new(env!("CARGO_BIN_EXE_wang")));
    image.cwd = Some(cwd);
    image.tail = tail;
    let capture = image.capture_native_test(Duration::from_secs(20)).expect("own the exact stock CLI Job");
    assert!(capture.issues.is_empty(), "CLI did not retire cleanly: {:?}", capture.issues);
    assert_eq!(capture.status.and_then(|status| status.code()), Some(exit), "stderr: {:?}", capture.stderr);
    capture
}

fn build_archive(dir: &Path, source: &str) -> Vec<u8> {
    fs::write(
        dir.join("wang.toml"),
        "[package]\nname='typed-wbc-join-all'\nversion='1.0.0'\nentry='main.wang'\n",
    ).unwrap();
    fs::write(dir.join("main.wang"), source).unwrap();
    support::wbc_archive(dir, ".", "app.wanglib");
    let bytes = fs::read(dir.join("app.wanglib")).unwrap();
    assert_eq!(&bytes[..8], b"WANGWBC1");
    bytes
}

fn install(fixture: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let dir = fixture.join(name);
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("app.wanglib"), bytes).unwrap();
    dir
}

fn one_error_json(capture: &Capture) {
    assert!(capture.stdout.is_empty(), "failure leaked stdout: {:?}", capture.stdout);
    let stderr = std::str::from_utf8(&capture.stderr).unwrap();
    let line = stderr.strip_suffix('\n').expect("one newline terminated JSON diagnostic");
    assert!(!line.contains('\n'), "{stderr}");
    let record: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(record["severity"], "error");
}

#[test]
fn wbc_server_join_all_returns_ordered_values_or_first_hard_failure() {
    const SOURCE: &str = r#"
async fn left(n: int32) -> int32 { return n; }
async fn right(n: int32) -> int32 { return n; }
fn main() -> int32 {
    let a: Task<int32> = Task.Launch(left, 7);
    let b: Task<int32> = Task.Launch(right, 9);
    let all: ReadOnlyList<int32> = Task.JoinAll(a, b);
    return all[1] - all[0];
}
"#;
    let fixture = Fixture(support::exclusive_temp_dir("wbc-join-all"));
    let pack = fixture.0.join("pack");
    fs::create_dir(&pack).unwrap();
    let original = build_archive(&pack, SOURCE);
    let hard = build_archive(
        &pack,
        &SOURCE.replace(
            "async fn right(n: int32) -> int32 { return n; }",
            "async fn right(n: int32) -> int32 { Assert(false); return n; }",
        ),
    );
    assert_ne!(original, hard);
    let ok = install(&fixture.0, "ok", &original);
    let failed = install(&fixture.0, "failed", &hard);

    let ordered = stock(&ok, RUN, 2);
    assert!(ordered.stdout.is_empty() && ordered.stderr.is_empty());
    let rejected = stock(&failed, RUN, 1);
    one_error_json(&rejected);
    assert_eq!(fs::read(ok.join("app.wanglib")).unwrap(), original);
    assert_eq!(fs::read(failed.join("app.wanglib")).unwrap(), hard);
}

#[test]
fn wbc_server_cancel_first_joins_original_second_and_preserves_failures() {
    const SOURCE: &str = r#"
async fn left(n: int32) -> int32 { return n; }
async fn right(n: int32) -> int32 { return n; }
fn main() -> int32 {
    let a: Task<int32> = Task.Launch(left, 7);
    let b: Task<int32> = Task.Launch(right, 9);
    let stopped: bool = Task.CancelAndJoin(a);
    let kept: int32 = await b;
    return match (stopped) { true => kept + 100, false => kept };
}
"#;
    let fixture = Fixture(support::exclusive_temp_dir("wbc-cancel-first"));
    let pack = fixture.0.join("pack");
    fs::create_dir(&pack).unwrap();
    let original = build_archive(&pack, SOURCE);
    let hard = build_archive(
        &pack,
        &SOURCE.replace(
            "async fn right(n: int32) -> int32 { return n; }",
            "async fn right(n: int32) -> int32 { Assert(false); return n; }",
        ),
    );
    let ok = install(&fixture.0, "ok", &original);
    let failed = install(&fixture.0, "failed", &hard);

    let mut image = Image::new(Path::new(env!("CARGO_BIN_EXE_wang")));
    image.cwd = Some(&ok);
    image.tail = RUN;
    let capture = image.capture_native_test(Duration::from_secs(20)).expect("own the exact stock CLI Job");
    assert!(capture.issues.is_empty(), "{:?}", capture.issues);
    let code = capture.status.and_then(|status| status.code());
    assert!(matches!(code, Some(9) | Some(109)), "{code:?}: {:?}", capture.stderr);
    assert!(capture.stdout.is_empty() && capture.stderr.is_empty());
    let rejected = stock(&failed, RUN, 1);
    one_error_json(&rejected);
}

#[test]
fn wbc_server_linked_int32_returns_parent_result_or_one_hard_failure() {
    const SOURCE: &str = r#"
async fn child(n: int32) -> int32 { return n + 1; }
async fn parent(n: int32) -> int32 {
    let owned: Task<int32> = Task.Launch(child, n);
    let settled: int32 = await owned;
    return settled + 1;
}
fn main() -> int32 {
    let ticket: Task<int32> = Task.Launch(parent, 7);
    let result: int32 = await ticket;
    return result;
}
"#;
    let fixture = Fixture(support::exclusive_temp_dir("wbc-linked-int32"));
    let pack = fixture.0.join("pack");
    fs::create_dir(&pack).unwrap();
    let original = build_archive(&pack, SOURCE);
    let hard = build_archive(
        &pack,
        &SOURCE.replace(
            "async fn child(n: int32) -> int32 { return n + 1; }",
            "async fn child(n: int32) -> int32 { Assert(n == 8); return n + 1; }",
        ),
    );
    let ok = install(&fixture.0, "ok", &original);
    let failed = install(&fixture.0, "failed", &hard);

    let returned = stock(&ok, RUN, 9);
    assert!(returned.stdout.is_empty() && returned.stderr.is_empty());
    let failure = stock(&failed, RUN, 1);
    one_error_json(&failure);
}

#[test]
fn wbc_server_wide_join_result_preserves_value_and_rejection() {
    const SOURCE: &str = r#"
async fn worker(n: int64) -> int64 { return n; }
fn main() -> int32 {
    let ticket: Task<int64> = Task.Launch(worker, 9007199254740993);
    let result: Result<int64, int32> = Task.JoinResult(ticket);
    return match (result) {
        Result.Ok(value) if (value == 9007199254740993) => 42,
        Result.Ok(_) => 17,
        Result.Error(code) => code + 50,
    };
}
"#;
    let fixture = Fixture(support::exclusive_temp_dir("wbc-wide-join-result"));
    let pack = fixture.0.join("pack");
    fs::create_dir(&pack).unwrap();
    let ok_bytes = build_archive(&pack, SOURCE);
    let ok = install(&fixture.0, "ok", &ok_bytes);
    let wrong = install(
        &fixture.0,
        "wrong",
        &build_archive(&pack, &SOURCE.replace("9007199254740993", "9007199254740992")),
    );
    let rejected = install(
        &fixture.0,
        "failed",
        &build_archive(&pack, &SOURCE.replace("return n;", "Assert(false); return n;")),
    );

    let good = stock(&ok, RUN, 42);
    assert!(good.stdout.is_empty() && good.stderr.is_empty());
    let alternate = stock(&wrong, RUN, 17);
    assert!(alternate.stdout.is_empty() && alternate.stderr.is_empty());
    let error = stock(&rejected, RUN, 1);
    one_error_json(&error);
}
