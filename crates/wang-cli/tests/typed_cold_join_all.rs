#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

// Use an independently owned outer Job for the fixture process too.
#[allow(dead_code)]
mod support;
#[allow(dead_code)]
#[path = "../src/native_test/windows_job.rs"]
mod windows_job;

use std::{fs, path::{Path, PathBuf}, time::Duration};
use windows_job::{Capture, Image};

const MANIFEST: &str = "[package]\nname='typed-cold-join-all'\nversion='1.0.0'\nentry='main.wang'\n";
const PACK: &str = "build-lib --format 1 . --target server -o app.wanglib";
const RUN: &str = "run app.wanglib --error-format json";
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

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        for slot in ["pack", "ok", "failed"] {
            let dir = self.0.join(slot);
            for name in ["main.wang", "wang.toml", "app.wanglib", "app.pack.json"] {
                let _ = fs::remove_file(dir.join(name));
            }
            let _ = fs::remove_dir(&dir);
        }
        let _ = fs::remove_dir(&self.0);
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

fn read(dir: &Path, name: &str) -> Vec<u8> { fs::read(dir.join(name)).unwrap() }

fn only_archive(dir: &Path) {
    let names = fs::read_dir(dir).unwrap().map(|row| row.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(names, [std::ffi::OsString::from("app.wanglib")]);
}

#[test]
fn stock_cold_server_join_all_returns_ordered_values_or_first_hard_failure() {
    let fixture = Fixture(support::exclusive_temp_dir("cold-typed-join-all"));
    for slot in ["pack", "ok", "failed"] { fs::create_dir(fixture.0.join(slot)).unwrap(); }
    let pack = fixture.0.join("pack");
    let ok = fixture.0.join("ok");
    let failed = fixture.0.join("failed");
    let source = pack.join("main.wang");
    let manifest = pack.join("wang.toml");

    fs::write(&manifest, MANIFEST).unwrap();
    fs::write(&source, SOURCE).unwrap();
    let initial = stock(&pack, PACK, 0);
    assert!(initial.stderr.is_empty(), "{:?}", initial.stderr);
    let original = read(&pack, "app.wanglib");
    let sidecar = read(&pack, "app.pack.json");
    assert!(original.len() < 8192 && sidecar.len() < 8192);
    let metadata: serde_json::Value = serde_json::from_slice(original.strip_prefix(b"WANGLIB\x02").unwrap()).unwrap();
    assert_eq!(metadata["abi"], 2);
    assert_eq!(metadata["target"], "server");
    assert_eq!(metadata["required"], serde_json::json!(["Task"]));
    assert_eq!(metadata["files"].as_array().unwrap().len(), 1);
    assert_eq!(metadata["links"], serde_json::json!([]));

    fs::write(&source, SOURCE.replace("JoinAll(a, b)", "JoinAll(b, a)")).unwrap();
    let wrong = stock(&pack, PACK, 1);
    assert!(wrong.stdout.is_empty() && String::from_utf8_lossy(&wrong.stderr).contains("E_TYPED_TASK_CONTEXT"));
    assert_eq!(read(&pack, "app.wanglib"), original);
    assert_eq!(read(&pack, "app.pack.json"), sidecar);

    fs::write(&source, SOURCE).unwrap();
    fs::write(&manifest, format!("{MANIFEST}[modules]\ndeny=['Task']\n")).unwrap();
    let denied = stock(&pack, PACK, 1);
    assert!(denied.stdout.is_empty() && String::from_utf8_lossy(&denied.stderr).contains("E_MODULE_DENIED"));
    assert_eq!(read(&pack, "app.wanglib"), original);
    assert_eq!(read(&pack, "app.pack.json"), sidecar);
    fs::rename(pack.join("app.wanglib"), ok.join("app.wanglib")).unwrap();

    fs::write(&manifest, MANIFEST).unwrap();
    fs::write(&source, SOURCE.replace(
        "async fn right(n: int32) -> int32 { return n; }",
        "async fn right(n: int32) -> int32 { Assert(false); return n; }",
    )).unwrap();
    let negative_pack = stock(&pack, PACK, 0);
    assert!(negative_pack.stderr.is_empty(), "{:?}", negative_pack.stderr);
    let negative = read(&pack, "app.wanglib");
    assert!(negative.starts_with(b"WANGLIB\x02") && negative.len() < 8192 && negative != original);
    fs::rename(pack.join("app.wanglib"), failed.join("app.wanglib")).unwrap();
    fs::remove_file(source).unwrap();
    fs::remove_file(manifest).unwrap();
    only_archive(&ok);
    only_archive(&failed);

    // The admitted root returns slot 1 minus slot 0. Swapped results
    // would exit -2. This is the program's deliberate result, not a build.
    let ordered = stock(&ok, RUN, 2);
    assert!(ordered.stdout.is_empty() && ordered.stderr.is_empty());
    let rejected = stock(&failed, RUN, 1);
    assert!(rejected.stdout.is_empty(), "a hard peer failure leaked partial output");
    let err = std::str::from_utf8(&rejected.stderr).unwrap();
    let line = err.strip_suffix('\n').expect("one newline terminated JSON diagnostic");
    assert!(!line.contains('\n'), "{err}");
    let record: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(record["code"], "E_TYPED_TASK_FAILED");
    assert_eq!(record["severity"], "error");
    assert_eq!(read(&ok, "app.wanglib"), original);
    assert_eq!(read(&failed, "app.wanglib"), negative);
    only_archive(&ok);
    only_archive(&failed);
}

#[test]
fn stock_cold_server_cancel_first_joins_original_second_and_preserves_failures() {
    const CANCEL_MANIFEST: &str = "[package]\nname='typed-cold-cancel-first'\nversion='1.0.0'\nentry='main.wang'\n";
    const CANCEL_SOURCE: &str = r#"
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
    let fixture = Fixture(support::exclusive_temp_dir("cold-typed-cancel-first"));
    for slot in ["pack", "ok", "failed"] { fs::create_dir(fixture.0.join(slot)).unwrap(); }
    let pack = fixture.0.join("pack");
    let ok = fixture.0.join("ok");
    let failed = fixture.0.join("failed");
    let source = pack.join("main.wang");
    let manifest = pack.join("wang.toml");

    fs::write(&source, CANCEL_SOURCE).unwrap();
    fs::write(&manifest, CANCEL_MANIFEST).unwrap();
    assert!(stock(&pack, PACK, 0).stderr.is_empty());
    let original = read(&pack, "app.wanglib");
    let sidecar = read(&pack, "app.pack.json");
    assert!(original.len() < 8192 && sidecar.len() < 8192);
    let header: serde_json::Value = serde_json::from_slice(original.strip_prefix(b"WANGLIB\x02").unwrap()).unwrap();
    assert_eq!(header["abi"], 2);
    assert_eq!(header["target"], "server");
    assert_eq!(header["required"], serde_json::json!(["Task"]));
    assert_eq!(header["files"].as_array().unwrap().len(), 1);
    assert_eq!(header["links"], serde_json::json!([]));

    fs::write(&source, CANCEL_SOURCE.replace("CancelAndJoin(a)", "CancelAndJoin(b)")).unwrap();
    let wrong = stock(&pack, PACK, 1);
    assert!(wrong.stdout.is_empty() && String::from_utf8_lossy(&wrong.stderr).contains("E_TYPED_TASK_CONTEXT"));
    assert_eq!(read(&pack, "app.wanglib"), original);
    assert_eq!(read(&pack, "app.pack.json"), sidecar);

    fs::write(&source, CANCEL_SOURCE).unwrap();
    fs::write(&manifest, format!("{CANCEL_MANIFEST}[modules]\ndeny=['Task']\n")).unwrap();
    let denied = stock(&pack, PACK, 1);
    assert!(denied.stdout.is_empty() && String::from_utf8_lossy(&denied.stderr).contains("E_MODULE_DENIED"));
    assert_eq!(read(&pack, "app.wanglib"), original);
    assert_eq!(read(&pack, "app.pack.json"), sidecar);
    fs::rename(pack.join("app.wanglib"), ok.join("app.wanglib")).unwrap();

    fs::write(&manifest, CANCEL_MANIFEST).unwrap();
    fs::write(&source, CANCEL_SOURCE.replace(
        "async fn right(n: int32) -> int32 { return n; }",
        "async fn right(n: int32) -> int32 { Assert(false); return n; }",
    )).unwrap();
    assert!(stock(&pack, PACK, 0).stderr.is_empty());
    let negative = read(&pack, "app.wanglib");
    assert!(negative.starts_with(b"WANGLIB\x02") && negative.len() < 8192 && negative != original);
    fs::rename(pack.join("app.wanglib"), failed.join("app.wanglib")).unwrap();
    fs::remove_file(source).unwrap();
    fs::remove_file(manifest).unwrap();
    only_archive(&ok);
    only_archive(&failed);

    // Completion may already have won the first observer. Either Bool
    // branch must return the exact second value; no timing or sleep oracle.
    let mut image = Image::new(Path::new(env!("CARGO_BIN_EXE_wang")));
    image.cwd = Some(&ok);
    image.tail = RUN;
    let result = image.capture_native_test(Duration::from_secs(20)).expect("own the exact stock CLI Job");
    assert!(result.issues.is_empty(), "CLI did not retire cleanly: {:?}", result.issues);
    assert!(matches!(result.status.and_then(|status| status.code()), Some(9) | Some(109)));
    assert!(result.stdout.is_empty() && result.stderr.is_empty());

    let rejected = stock(&failed, RUN, 1);
    assert!(rejected.stdout.is_empty());
    let err = std::str::from_utf8(&rejected.stderr).unwrap();
    let line = err.strip_suffix('\n').expect("one newline terminated JSON diagnostic");
    assert!(!line.contains('\n'), "{err}");
    let record: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(record["code"], "E_TYPED_TASK_FAILED");
    assert_eq!(record["severity"], "error");
    only_archive(&ok);
    only_archive(&failed);
    assert_eq!(read(&ok, "app.wanglib"), original);
    assert_eq!(read(&failed, "app.wanglib"), negative);
}

#[test]
fn stock_cold_server_linked_int32_returns_parent_result_or_one_hard_failure() {
    const MANIFEST: &str = "[package]\nname='typed-cold-linked-int32'\nversion='1.0.0'\nentry='main.wang'\n";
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
    fn assert_header(bytes: &[u8], source: &str, capabilities: serde_json::Value) {
        assert!(bytes.len() < 8192);
        let header: serde_json::Value = serde_json::from_slice(bytes.strip_prefix(b"WANGLIB\x02").unwrap()).unwrap();
        assert_eq!(header["format"], "wanglib/2");
        assert_eq!(header["abi"], 2);
        assert_eq!(header["target"], "server");
        assert_eq!(header["required"], capabilities);
        assert_eq!(header["files"].as_array().unwrap().len(), 1);
        assert_eq!(header["files"][0]["name"], "main.wang");
        assert_eq!(header["files"][0]["source"], source);
        assert_eq!(header["links"], serde_json::json!([]));
    }

    let fixture = Fixture(support::exclusive_temp_dir("cold-typed-linked-int32"));
    for slot in ["pack", "ok", "failed"] { fs::create_dir(fixture.0.join(slot)).unwrap(); }
    let pack = fixture.0.join("pack");
    let ok = fixture.0.join("ok");
    let failed = fixture.0.join("failed");
    let source = pack.join("main.wang");
    let manifest = pack.join("wang.toml");

    fs::write(&manifest, MANIFEST).unwrap();
    fs::write(&source, SOURCE).unwrap();
    assert!(stock(&pack, PACK, 0).stderr.is_empty());
    let original = read(&pack, "app.wanglib");
    let report = read(&pack, "app.pack.json");
    assert!(report.len() < 8192);
    assert_header(&original, SOURCE, serde_json::json!(["Task"]));

    // A locally altered edge is not the exact checked scalar handoff.
    fs::write(&source, SOURCE.replace("Task.Launch(child, n)", "Task.Launch(child, n + 0)")).unwrap();
    let malformed = stock(&pack, PACK, 1);
    assert!(malformed.stdout.is_empty()
        && String::from_utf8_lossy(&malformed.stderr).contains("E_TYPED_TASK_CONTEXT"));
    assert_eq!(read(&pack, "app.wanglib"), original);
    assert_eq!(read(&pack, "app.pack.json"), report);

    fs::write(&source, SOURCE).unwrap();
    fs::write(&manifest, format!("{MANIFEST}[modules]\ndeny=['Task']\n")).unwrap();
    let denied = stock(&pack, PACK, 1);
    assert!(denied.stdout.is_empty()
        && String::from_utf8_lossy(&denied.stderr).contains("E_MODULE_DENIED"));
    assert_eq!(read(&pack, "app.wanglib"), original);
    assert_eq!(read(&pack, "app.pack.json"), report);
    fs::rename(pack.join("app.wanglib"), ok.join("app.wanglib")).unwrap();

    let hard_source = SOURCE.replace(
        "async fn child(n: int32) -> int32 { return n + 1; }",
        "async fn child(n: int32) -> int32 { Assert(n == 8); return n + 1; }",
    );
    fs::write(&manifest, MANIFEST).unwrap();
    fs::write(&source, &hard_source).unwrap();
    assert!(stock(&pack, PACK, 0).stderr.is_empty());
    let hard = read(&pack, "app.wanglib");
    assert_header(&hard, &hard_source, serde_json::json!(["Assert", "Task"]));
    fs::rename(pack.join("app.wanglib"), failed.join("app.wanglib")).unwrap();

    fs::remove_file(source).unwrap();
    fs::remove_file(manifest).unwrap();
    only_archive(&ok);
    only_archive(&failed);
    let returned = stock(&ok, RUN, 9);
    assert!(returned.stdout.is_empty() && returned.stderr.is_empty());
    let failure = stock(&failed, RUN, 1);
    assert!(failure.stdout.is_empty());
    let diagnostic = std::str::from_utf8(&failure.stderr).unwrap()
        .strip_suffix('\n').expect("one newline-terminated JSON diagnostic");
    assert!(!diagnostic.contains('\n'));
    let diagnostic: serde_json::Value = serde_json::from_str(diagnostic).unwrap();
    assert_eq!(diagnostic["code"], "E_TYPED_TASK_FAILED");
    assert_eq!(diagnostic["severity"], "error");
    only_archive(&ok);
    only_archive(&failed);
    assert_eq!(read(&ok, "app.wanglib"), original);
    assert_eq!(read(&failed, "app.wanglib"), hard);
}

#[test]
fn stock_cold_server_wide_join_result_matches_exact_i64_and_keeps_rejection_recoverable() {
    const WIDE_MANIFEST: &str = "[package]\nname='typed-cold-wide-result'\nversion='1.0.0'\nentry='main.wang'\n";
    const WIDE: &str = r#"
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
    let fixture = Fixture(support::exclusive_temp_dir("cold-typed-wide-result"));
    let pack = fixture.0.join("pack");
    let run = fixture.0.join("ok");
    fs::create_dir(&pack).unwrap();
    fs::create_dir(&run).unwrap();
    let source = pack.join("main.wang");
    let manifest = pack.join("wang.toml");
    let neighbor = WIDE.replacen("9007199254740993", "9007199254740992", 1);
    let rejection = WIDE.replace("return n;", "Assert(false); return n;");
    for (index, (text, status)) in [
        (WIDE, 42), (neighbor.as_str(), 17), (rejection.as_str(), 51),
    ].into_iter().enumerate() {
        fs::write(&source, text).unwrap();
        fs::write(&manifest, WIDE_MANIFEST).unwrap();
        if index == 0 {
            let direct = stock(&pack, "run main.wang --error-format json", status);
            assert!(direct.stdout.is_empty() && direct.stderr.is_empty());
        }
        let built = stock(&pack, PACK, 0);
        assert!(built.stderr.is_empty());
        let archive = read(&pack, "app.wanglib");
        let report = read(&pack, "app.pack.json");
        assert!(archive.len() < 8192 && report.len() < 8192);
        let header: serde_json::Value = serde_json::from_slice(
            archive.strip_prefix(b"WANGLIB\x02").unwrap()).unwrap();
        assert_eq!(header["abi"], 2);
        assert_eq!(header["target"], "server");
        assert_eq!(header["files"].as_array().unwrap().len(), 1);
        assert_eq!(header["files"][0]["source"], text);
        assert_eq!(header["links"], serde_json::json!([]));
        assert_eq!(header["required"], if index == 2 { serde_json::json!(["Assert", "Task"]) }
            else { serde_json::json!(["Task"]) });

        if index == 0 {
            for (bad, expected) in [
                (text.replace("Result<int64, int32>", "Result<int32, int32>"), "E_TYPED_TASK_TYPE"),
                (text.replace("let result:", "let extra: Task<int64> = Task.Launch(worker, 7);\n    let result:"), "E_TYPED_TASK_CONTEXT"),
                (text.replace("let result:", "let alias = ticket;\n    let result:").replace("JoinResult(ticket)", "JoinResult(alias)"), "E_TYPED_TASK_CONTEXT"),
            ] {
                fs::write(&source, bad).unwrap();
                let denied = stock(&pack, PACK, 1);
                assert!(denied.stdout.is_empty() && String::from_utf8_lossy(&denied.stderr).contains(expected),
                    "expected {expected}: {:?}", denied.stderr);
                assert_eq!(read(&pack, "app.wanglib"), archive);
                assert_eq!(read(&pack, "app.pack.json"), report);
            }
        }
        fs::remove_file(&source).unwrap();
        fs::remove_file(&manifest).unwrap();
        let product = run.join("app.wanglib");
        fs::rename(pack.join("app.wanglib"), &product).unwrap();
        only_archive(&run);
        let cold = stock(&run, RUN, status);
        assert!(cold.stdout.is_empty() && cold.stderr.is_empty(), "{:?}", cold.stderr);
        assert_eq!(read(&run, "app.wanglib"), archive);
        only_archive(&run);
        fs::remove_file(product).unwrap();
    }
}

#[test]
fn stock_cold_server_join_result_keeps_authored_rejection_recoverable() {
    const RESULT_MANIFEST: &str = "[package]\nname='typed-cold-join-result'\nversion='1.0.0'\nentry='main.wang'\n";
    const RESULT_SOURCE: &str = r#"
async fn worker(n: int32) -> int32 { return n; }
fn main() -> int32 {
    let ticket: Task<int32> = Task.Launch(worker, 7);
    let result: Result<int32, int32> = Task.JoinResult(ticket);
    return match (result) {
        Result.Ok(value) => value,
        Result.Error(code) => code + 50,
    };
}
"#;
    let fixture = Fixture(support::exclusive_temp_dir("cold-typed-join-result"));
    for slot in ["pack", "ok", "failed"] { fs::create_dir(fixture.0.join(slot)).unwrap(); }
    let pack = fixture.0.join("pack");
    let source = pack.join("main.wang");
    let manifest = pack.join("wang.toml");
    for (number, (body, code)) in [
        ("return n;", 7),
        ("Assert(false); return n;", 51),
        ("Assert(n == 8); return n;", 1),
    ].into_iter().enumerate() {
        let text = RESULT_SOURCE.replace("return n;", body);
        fs::write(&source, &text).unwrap();
        fs::write(&manifest, RESULT_MANIFEST).unwrap();
        let packed = stock(&pack, PACK, 0);
        assert!(packed.stderr.is_empty());
        let archive = read(&pack, "app.wanglib");
        assert!(archive.len() < 8192);
        let header: serde_json::Value = serde_json::from_slice(archive.strip_prefix(b"WANGLIB\x02").unwrap()).unwrap();
        assert_eq!(header["abi"], 2);
        assert_eq!(header["target"], "server");
        let required = if number == 0 {
            serde_json::json!(["Task"])
        } else {
            serde_json::json!(["Assert", "Task"])
        };
        assert_eq!(header["required"], required);
        assert_eq!(header["files"].as_array().unwrap().len(), 1);
        assert_eq!(header["files"][0]["source"], text.as_str());
        assert_eq!(header["links"], serde_json::json!([]));

        if number == 0 {
            let report = read(&pack, "app.pack.json");
            assert!(report.len() < 8192);
            fs::write(&source, text.replace("let result:", "let other: Task<int32> = Task.Launch(worker, 8);\n    let result:")).unwrap();
            let wrong = stock(&pack, PACK, 1);
            assert!(wrong.stdout.is_empty()
                && String::from_utf8_lossy(&wrong.stderr).contains("E_TYPED_TASK_CONTEXT"));
            assert_eq!(read(&pack, "app.wanglib"), archive);
            assert_eq!(read(&pack, "app.pack.json"), report);

            fs::write(&source, &text).unwrap();
            fs::write(&manifest, format!("{RESULT_MANIFEST}[modules]\ndeny=['Task']\n")).unwrap();
            let denied = stock(&pack, PACK, 1);
            assert!(denied.stdout.is_empty()
                && String::from_utf8_lossy(&denied.stderr).contains("E_MODULE_DENIED"));
            assert_eq!(read(&pack, "app.wanglib"), archive);
            assert_eq!(read(&pack, "app.pack.json"), report);
        }
        fs::remove_file(&source).unwrap();
        fs::remove_file(&manifest).unwrap();
        let run = fixture.0.join(if number == 2 { "failed" } else { "ok" });
        let product = run.join("app.wanglib");
        fs::rename(pack.join("app.wanglib"), &product).unwrap();
        only_archive(&run);
        assert_eq!(read(&run, "app.wanglib"), archive);

        let output = stock(&run, RUN, code);
        assert!(output.stdout.is_empty());
        if number == 2 {
            let err = std::str::from_utf8(&output.stderr).unwrap();
            let line = err.strip_suffix('\n').expect("one newline terminated JSON diagnostic");
            assert!(!line.contains('\n'), "{err}");
            let record: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(record["code"], "E_TYPED_TASK_FAILED");
            assert_eq!(record["severity"], "error");
        } else {
            assert!(output.stderr.is_empty());
        }
        only_archive(&run);
        assert_eq!(read(&run, "app.wanglib"), archive);
        fs::remove_file(product).unwrap();
    }
}
