//! Shared WBC fixture helpers for the embedding integration tests.
#![allow(dead_code)]

use std::path::PathBuf;

use wang_core::driver::{build_sources, Build};
use wang_core::wanglib::ArchiveTarget;

/// Check and lower a multi-file fixture into a self-contained `WANGWBC1`
/// executable image. The fixture must lower completely so a failure is a
/// fixture defect rather than a silently missing export.
pub fn wbc_executable(
    root: &str,
    name: &str,
    entry: &str,
    files: &[(&str, &str)],
) -> Vec<u8> {
    let sources: Vec<(String, String)> = files
        .iter()
        .map(|(path, source)| ((*path).to_owned(), (*source).to_owned()))
        .collect();
    let program = build_sources(entry, &sources).expect("fixture source must check");
    let build = Build::from_checked(program, PathBuf::from(root), name, "0.1.0");
    let (_image, bytes, report) =
        wang_core::hybrid::build::build_wbc_executable(&build, ArchiveTarget::Server)
            .expect("WBC fixture must build");
    assert!(report.aot_only.is_empty(), "fixture must lower completely: {report:?}");
    bytes
}

/// Single-file WBC executable fixture rooted at `main.wang`.
pub fn wbc_single(source: &str) -> Vec<u8> {
    wbc_executable(".", "demo", "main.wang", &[("main.wang", source)])
}

/// Corrupt the trailing whole-image digest so decode rejects the candidate
/// after verifying its section hashes.
pub fn corrupt_digest(mut bytes: Vec<u8>) -> Vec<u8> {
    let last = bytes.last_mut().expect("fixture archive is nonempty");
    *last ^= 0xFF;
    bytes
}
