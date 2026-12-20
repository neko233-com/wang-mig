//! Integration tests for `wang test --result-json` (`wang-tests-result/1`).
//!
//! The flag really executes the selected `@Test` functions on the reference VM;
//! the single result document goes to stdout and runner progress never leaks
//! there. These cases cover passing, failing, skipped and empty files, stable
//! ordering, a missing path, and the boundary that the program `main` entry
//! (and hooks) is not run.

use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Suite(PathBuf);

impl Suite {
    fn new(label: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "wang-result-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.0.join(name), text).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_wang"))
            .current_dir(&self.0)
            .arg("test")
            .args(args)
            .output()
            .unwrap()
    }

    fn result(&self, args: &[&str], ok: bool) -> Value {
        let out = self.run(args);
        assert_eq!(out.status.success(), ok, "{args:?} {out:?}");
        assert!(out.stderr.is_empty(), "{args:?} stderr: {:?}", out.stderr);
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!("stdout is not one JSON document: {e}\n{}", String::from_utf8_lossy(&out.stdout))
        });
        assert_eq!(doc["format"], "wang-tests-result/1");
        assert_eq!(doc["ok"], ok);
        assert_eq!(doc["host"], std::env::consts::OS);
        assert_eq!(doc["scope"], "executed-vm-tests");
        doc
    }
}

impl Drop for Suite {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn passing_file_counts_and_sorts_cases() {
    let suite = Suite::new("pass");
    suite.write(
        "success.test.wang",
        "@Test fn beta() { AssertEq(1 + 1, 2); }\n@Test fn alpha() { Assert(true); }\n",
    );
    let doc = suite.result(&["success.test.wang", "--result-json"], true);
    assert_eq!(doc["counts"], json!({"files": 1, "passed": 2, "failed": 0, "skipped": 0, "unsupported": 0, "total": 2}));
    let files = doc["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["file"], "success.test.wang");
    assert_eq!(files[0]["status"], "pass");
    assert_eq!(files[0]["counts"], json!({"passed": 2, "failed": 0, "skipped": 0, "unsupported": 0, "total": 2}));
    let cases = files[0]["cases"].as_array().unwrap();
    // Stable ordering: name, then module as tie-break.
    let names: Vec<&str> = cases.iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["alpha", "beta"]);
    assert!(cases.iter().all(|c| c["status"] == "pass" && c["diagnostics"] == json!([])));
    assert_eq!(files[0]["excluded"], json!([]));
    assert_eq!(files[0]["diagnostics"], json!([]));
}

#[test]
fn failing_file_reports_per_case_status_and_nonzero_exit() {
    let suite = Suite::new("fail");
    suite.write(
        "mixed.test.wang",
        "@Test fn zeta() { Assert(false); }\n@Test fn alpha() { Assert(true); }\n",
    );
    let doc = suite.result(&["mixed.test.wang", "--result-json"], false);
    assert_eq!(doc["counts"]["passed"], json!(1));
    assert_eq!(doc["counts"]["failed"], json!(1));
    assert_eq!(doc["counts"]["total"], json!(2));
    let file = &doc["files"][0];
    assert_eq!(file["status"], "fail");
    let cases = file["cases"].as_array().unwrap();
    let by_name: Vec<(&str, &Value)> = cases.iter().map(|c| (c["name"].as_str().unwrap(), c)).collect();
    assert_eq!(by_name[0].0, "alpha");
    assert_eq!(by_name[0].1["status"], "pass");
    assert_eq!(by_name[1].0, "zeta");
    assert_eq!(by_name[1].1["status"], "fail");
    assert!(!by_name[1].1["diagnostics"].as_array().unwrap().is_empty());
}

#[test]
fn skipped_case_is_counted_separately_and_not_failed() {
    let suite = Suite::new("skip");
    suite.write(
        "skipped.test.wang",
        "@Skip @Test fn deferred() { Assert(false); }\n@Test fn active() { Assert(true); }\n",
    );
    let doc = suite.result(&["skipped.test.wang", "--result-json"], true);
    assert_eq!(doc["counts"]["skipped"], json!(1));
    assert_eq!(doc["counts"]["passed"], json!(1));
    assert_eq!(doc["counts"]["failed"], json!(0));
    let cases = doc["files"][0]["cases"].as_array().unwrap();
    let skipped = cases.iter().find(|c| c["name"] == "deferred").unwrap();
    assert_eq!(skipped["status"], "skip");
    assert_eq!(skipped["skip_reason"], "skip");
}

#[test]
fn empty_test_file_is_an_ok_zero_total() {
    let suite = Suite::new("empty");
    suite.write("empty.test.wang", "fn helper() { Assert(true); }\n");
    let doc = suite.result(&["empty.test.wang", "--result-json"], true);
    assert_eq!(doc["counts"]["total"], json!(0));
    assert_eq!(doc["files"][0]["cases"], json!([]));
    assert_eq!(doc["files"][0]["status"], "pass");
}

#[test]
fn main_entry_is_not_executed_for_the_result_query() {
    let suite = Suite::new("no-main-run");
    // If the runner executed `main`, the Panic would fail the command.
    suite.write("entry.test.wang", "fn main() { Panic(\"main must not run\"); }\n");
    let doc = suite.result(&["entry.test.wang", "--result-json"], true);
    assert_eq!(doc["counts"]["total"], json!(0));
}

#[test]
fn missing_path_emits_one_failure_document() {
    let suite = Suite::new("missing");
    let out = suite.run(&["does-not-exist.test.wang", "--result-json"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stderr.is_empty(), "{:?}", out.stderr);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["format"], "wang-tests-result/1");
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["files"], json!([]));
    let diagnostics = doc["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1);
    assert!(diagnostics[0]["message"].as_str().unwrap().contains("path not found"));
}

#[test]
fn directory_mix_keeps_file_and_case_order_stable() {
    let suite = Suite::new("dir");
    suite.write("b.test.wang", "@Test fn zeta() { Assert(true); }\n");
    suite.write("a.test.wang", "@Test fn alpha() { Assert(true); }\n@Test fn middle() { Assert(true); }\n");
    let doc = suite.result(&[".", "--result-json"], true);
    let files = doc["files"].as_array().unwrap();
    let file_names: Vec<&str> = files.iter().map(|f| (*f)["file"].as_str().unwrap()).collect();
    assert_eq!(file_names, ["a.test.wang", "b.test.wang"]);
    let a_cases: Vec<&str> = files[0]["cases"].as_array().unwrap().iter()
        .map(|c| (*c)["name"].as_str().unwrap()).collect();
    assert_eq!(a_cases, ["alpha", "middle"]);
}

#[test]
fn result_json_conflicts_with_declaration_listing() {
    let suite = Suite::new("conflict");
    suite.write("a.test.wang", "@Test fn run() { Assert(true); }\n");
    let out = suite.run(&["a.test.wang", "--result-json", "--list"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{:?}", out.stdout);
}

#[test]
fn positional_filter_selects_cases_only() {
    let suite = Suite::new("filter");
    suite.write("a.test.wang", "@Test fn keep_me() { Assert(true); }\n@Test fn skip_me() { Assert(false); }\n");
    let doc = suite.result(&["a.test.wang", "keep", "--result-json"], true);
    let cases = doc["files"][0]["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 1);
    assert_eq!(cases[0]["name"], "keep_me");
}
