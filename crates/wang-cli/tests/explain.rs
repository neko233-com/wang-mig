//! Integration tests for `wang explain <CODE>` (`wang-explain/1`).
//!
//! Read-only lookup: no source file is read and no user program runs. Unknown
//! codes exit non-zero with a single failure document.

use serde_json::Value;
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
            "wang-explain-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn run(&self, code: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_wang"))
            .current_dir(&self.0)
            .args(["explain", code])
            .output()
            .unwrap()
    }
}

impl Drop for Suite {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn registered_code_returns_summary_and_help() {
    let suite = Suite::new("known");
    let out = suite.run("E_PAYLOAD_ENUM_DECL");
    assert!(out.status.success(), "{out:?}");
    assert!(out.stderr.is_empty(), "{:?}", out.stderr);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["format"], "wang-explain/1");
    assert_eq!(doc["ok"], true);
    assert_eq!(doc["registered"], true);
    assert_eq!(doc["code"], "E_PAYLOAD_ENUM_DECL");
    assert_eq!(doc["severity"], "error");
    assert!(!doc["summary"].as_str().unwrap().is_empty());
    assert!(!doc["help"].as_str().unwrap().is_empty());
    assert!(doc["diagnostics"].is_null());
}

#[test]
fn unknown_code_exits_nonzero_with_failure_document() {
    let suite = Suite::new("unknown");
    let out = suite.run("E_DEFINITELY_NOT_REGISTERED");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stderr.is_empty(), "{:?}", out.stderr);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["format"], "wang-explain/1");
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["registered"], false);
    assert_eq!(doc["code"], "E_DEFINITELY_NOT_REGISTERED");
    let diagnostics = doc["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1);
    assert!(diagnostics[0]["message"].as_str().unwrap().contains("not registered"));
}

#[test]
fn explain_does_not_require_a_project_or_source_file() {
    let suite = Suite::new("empty-dir");
    let out = suite.run("E_MODULE_DENIED");
    assert!(out.status.success(), "{out:?}");
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["ok"], true);
    assert_eq!(doc["registered"], true);
}
