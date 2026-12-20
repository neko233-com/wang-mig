//! C ABI 失败边界证据（hosted Linux x64）。
//!
//! Wang 的原生失败模型不使用 C++ 异常展开，也不使用 longjmp：
//! 独立进程走 `exit(1)`，测试记录路径把失败记到包装器后正常返回，致命终止走
//! `abort()`。本模块真实编译链接 `runtime.c` + `runtime_types.c`，运行三个小样：
//!   1. 独立进程内 `wang_fail` 以退出码 1 终止，不返回跨 C ABI 调用方；
//!   2. 测试包装器记录失败后正常返回，用例返回 1、通过用例返回 0；
//!   3. 目标文件与运行时源码都不引用展开/跳转机制（Unwind、longjmp/setjmp）。
#![cfg(not(windows))]

use super::*;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static SCRATCH_SEQ: AtomicU64 = AtomicU64::new(0);

const STANDALONE_FAIL_MAIN: &str = r#"
#include <stdint.h>
extern void wang_fail(const char *ptr, int64_t len);

int main(void) {
    wang_fail("E_CONTRACT_FAIL", 16);
    return 0;
}
"#;

const TEST_RECORD_MAIN: &str = r#"
#include <stdint.h>
#include <stdio.h>
extern void wang_fail(const char *ptr, int64_t len);
extern void wang_test_begin(void);
extern int wang_test_run(const char *name, void (*fn)(void));

static void failing_case(void) {
    wang_fail("E_TEST_RECORD", 13);
}

static void passing_case(void) {}

int main(void) {
    wang_test_begin();
    int failed = wang_test_run("failing", failing_case);
    wang_test_begin();
    int passed = wang_test_run("passing", passing_case);
    printf("RECORD %d %d\n", failed, passed);
    return 0;
}
"#;

fn scratch_dir(tag: &str) -> PathBuf {
    let seq = SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "wang-abi-no-unwind-{}-{}-{}-{tag}",
        std::process::id(),
        seq,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    fs::create_dir(&dir).unwrap();
    dir
}

fn build_harness(main_c: &str, tag: &str) -> (PathBuf, PathBuf) {
    let host = Triple::host();
    let dir = scratch_dir(tag);

    let runtime_src = dir.join("runtime.c");
    let runtime_obj = dir.join("runtime.o");
    let types_src = dir.join("types.c");
    let types_obj = dir.join("types.o");
    let main_src = dir.join("main.c");
    let main_obj = dir.join("main.o");
    let exe = dir.join(tag);

    fs::write(&runtime_src, hosted_runtime_source(&host, "")).unwrap();
    fs::write(&types_src, hosted_runtime_types()).unwrap();
    fs::write(&main_src, main_c).unwrap();

    let mut cc_runtime = Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into()));
    cc_runtime
        .args(HOSTED_C_OPTIONS)
        .args(runtime_c_flags(&host))
        .arg("-c")
        .arg(&runtime_src)
        .arg("-o")
        .arg(&runtime_obj);
    let output = cc_runtime.output().unwrap();
    assert!(output.status.success(), "runtime.c compile failed: {}", String::from_utf8_lossy(&output.stderr));

    let mut cc_types = Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into()));
    cc_types
        .args(HOSTED_C_OPTIONS)
        .args(runtime_c_flags(&host))
        .arg("-c")
        .arg(&types_src)
        .arg("-o")
        .arg(&types_obj);
    let output = cc_types.output().unwrap();
    assert!(output.status.success(), "types.c compile failed: {}", String::from_utf8_lossy(&output.stderr));

    let mut cc_main = Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into()));
    cc_main
        .args(HOSTED_C_OPTIONS)
        .arg("-c")
        .arg(&main_src)
        .arg("-o")
        .arg(&main_obj);
    let output = cc_main.output().unwrap();
    assert!(output.status.success(), "main.c compile failed: {}", String::from_utf8_lossy(&output.stderr));

    let mut link = Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into()));
    link.arg(&types_obj)
        .arg(&runtime_obj)
        .arg(&main_obj)
        .arg("-o")
        .arg(&exe);
    if cfg!(target_os = "linux") {
        linux_link_flags(&mut link, &host);
    }
    let output = link.output().unwrap();
    assert!(
        output.status.success(),
        "link failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (dir, exe)
}

#[test]
fn standalone_wang_fail_exits_one_without_unwinding() {
    let (dir, exe) = build_harness(STANDALONE_FAIL_MAIN, "standalone-fail");
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "standalone failure must exit 1, got {:?}",
        output.status
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("E_CONTRACT_FAIL"), "stderr: {stderr}");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn test_wrapper_records_failure_and_returns_normally() {
    let (dir, exe) = build_harness(TEST_RECORD_MAIN, "test-record");
    let output = Command::new(&exe).output().unwrap();
    assert!(
        output.status.success(),
        "recorded failure must not terminate the harness: {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("RECORD 1 0"), "stdout: {stdout}");
    assert!(stdout.contains("FAILED"), "stdout: {stdout}");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn runtime_objects_and_sources_reference_no_unwind_or_longjmp() {
    let host = Triple::host();
    let dir = scratch_dir("unwind-audit");
    let runtime_src = dir.join("runtime.c");
    let runtime_obj = dir.join("runtime.o");
    fs::write(&runtime_src, hosted_runtime_source(&host, "")).unwrap();

    let mut cc = Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into()));
    cc.args(HOSTED_C_OPTIONS)
        .args(runtime_c_flags(&host))
        .arg("-c")
        .arg(&runtime_src)
        .arg("-o")
        .arg(&runtime_obj);
    let output = cc.output().unwrap();
    assert!(output.status.success(), "runtime.c compile: {}", String::from_utf8_lossy(&output.stderr));

    let nm = Command::new("nm").arg("-u").arg(&runtime_obj).output().unwrap();
    let undefined = String::from_utf8_lossy(&nm.stdout);
    for symbol in undefined.lines() {
        let symbol = symbol.trim();
        assert!(
            !symbol.contains("_Unwind_")
                && !symbol.contains("longjmp")
                && !symbol.contains("setjmp")
                && !symbol.contains("siglongjmp"),
            "runtime references unwind/longjmp symbol: {symbol}"
        );
    }

    for source in [super::RUNTIME_C, super::RUNTIME_TYPES_C] {
        for banned in ["longjmp", "siglongjmp", "_Unwind_Resume"] {
            assert!(!source.contains(banned), "runtime source references {banned}");
        }
    }
    fs::remove_dir_all(&dir).ok();
}
