//! Native/AOT trap diagnostic location contract.
//!
//! Boundary traps (zero divisor, NaN ordering) compiled to native must exit
//! `1`, carry the stable machine-readable `[E_TRAP_*]` code, and attach a
//! compile-time-resolved `file:line` — without relying on a native debug
//! table. A plain successful run exits `0` with an empty diagnostic stream.
//! The VM-side vectors live in `crates/wang-core/tests/errors_trap_codes.rs`.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("errors-location-{tag}-{}-{id}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn program(&self, source: &str) {
        fs::write(self.0.join("main.wang"), source).unwrap();
    }

    fn out_dir(&self) -> PathBuf {
        self.0.join("out")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn build_and_run(scratch: &Scratch) -> Output {
    let build = Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(&scratch.0)
        .args(["build", "main.wang", "--no-plugins", "-o", "out"])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "native build failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(scratch.out_dir().join("wang.pack.json")).unwrap()).unwrap();
    let image = pack["retention"]["image"]["file"].as_str().unwrap();
    Command::new(scratch.out_dir().join(image))
        .current_dir(&scratch.0)
        .output()
        .unwrap()
}

#[test]
fn native_zero_divisor_reports_code_file_line_and_exits_one() {
    let scratch = Scratch::new("divzero");
    scratch.program(
        r#"
fn probe() -> int32 {
    let a: int32 = 1;
    let b: int32 = 0;
    return a / b;
}

fn main() {
    probe();
}
"#,
    );
    let output = build_and_run(&scratch);

    assert_eq!(
        output.status.code(),
        Some(1),
        "div-zero trap must exit 1, got {:?}",
        output.status
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("[E_TRAP_DIV_ZERO]"),
        "stderr missing stable code: {stderr}"
    );
    assert!(
        stderr.contains("main.wang:5"),
        "stderr missing compile-time file:line: {stderr}"
    );
    assert!(stderr.contains("division by zero"), "stderr: {stderr}");
}

#[test]
fn native_nan_ordering_reports_code_file_line_and_exits_one() {
    let scratch = Scratch::new("nan");
    scratch.program(
        r#"
fn main() {
    let a = Math.Float32FromBits(0x7fc00000);
    let b = Math.Float32FromBits(0x7fc00000);
    let ordered = a < b;
}
"#,
    );
    let output = build_and_run(&scratch);

    assert_eq!(
        output.status.code(),
        Some(1),
        "NaN trap must exit 1, got {:?}",
        output.status
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("[E_TRAP_NAN_ORDER]"),
        "stderr missing stable code: {stderr}"
    );
    assert!(
        stderr.contains("main.wang:5"),
        "stderr missing compile-time file:line: {stderr}"
    );
    assert!(stderr.contains("cannot compare NaN"), "stderr: {stderr}");
}

#[test]
fn native_plain_success_exits_zero_without_diagnostic() {
    let scratch = Scratch::new("success");
    scratch.program(
        r#"
fn add(a: int32, b: int32) -> int32 { return a + b; }

fn main() {
    let total = add(2, 3);
}
"#,
    );
    let output = build_and_run(&scratch);

    assert_eq!(
        output.status.code(),
        Some(0),
        "success must exit 0, got {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "success must carry no diagnostic: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn native_bytes_view_index_out_of_bounds_reports_code_file_line() {
    let scratch = Scratch::new("bytes-oob");
    scratch.program(
        r#"
fn probe() -> int32 {
    let owner = b"abc";
    let view = owner.View();
    return view.Get(9);
}

fn main() {
    probe();
}
"#,
    );
    let output = build_and_run(&scratch);

    assert_eq!(
        output.status.code(),
        Some(1),
        "bounds trap must exit 1, got {:?}",
        output.status
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("[E_TRAP_BOUNDS]"),
        "stderr missing stable code: {stderr}"
    );
    assert!(
        stderr.contains("main.wang:5"),
        "stderr missing compile-time file:line: {stderr}"
    );
    assert!(stderr.contains("index out of bounds"), "stderr: {stderr}");
}

#[test]
fn native_substr_out_of_bounds_reports_code_file_line() {
    let scratch = Scratch::new("substr-oob");
    scratch.program(
        r#"
fn probe() -> string {
    let s = "hello";
    return s.Substr(9, 2);
}

fn main() {
    probe();
}
"#,
    );
    let output = build_and_run(&scratch);

    assert_eq!(
        output.status.code(),
        Some(1),
        "substr bounds trap must exit 1, got {:?}",
        output.status
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("[E_TRAP_BOUNDS]"),
        "stderr missing stable code: {stderr}"
    );
    assert!(
        stderr.contains("main.wang:4"),
        "stderr missing compile-time file:line: {stderr}"
    );
    assert!(stderr.contains("substr"), "stderr: {stderr}");
}
