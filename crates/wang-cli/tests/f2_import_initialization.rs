#[allow(dead_code)]
mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Project(PathBuf);

impl Project {
    fn new(case: &str) -> Self {
        Self(support::exclusive_temp_dir(&format!("global-{case}")))
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn command(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_wang"))
            .current_dir(&self.0)
            .env_remove("WANG_RETENTION_DETAILS")
            .args(args)
            .output()
            .unwrap()
    }

    fn checked_output(output: Output) -> Vec<u8> {
        assert!(output.status.success(), "{output:?}");
        output.stdout
    }

    fn artifacts(&self, source: &str, case: &str, expected: &[u8]) {
        assert_eq!(
            Self::checked_output(self.command(&["run", source])),
            expected
        );
        let archive = format!("{case}.wanglib");
        support::wbc_archive(&self.0, source, &archive);
        assert_eq!(
            Self::checked_output(self.command(&["run", &archive])),
            expected
        );
        assert_eq!(self.native(source, case, &[]), expected);
    }

    fn native(&self, source: &str, out: &str, flags: &[&str]) -> Vec<u8> {
        let mut args = vec![
            "build-bin",
            source,
            "--backend=native",
            "--no-plugins",
            "-o",
            out,
        ];
        args.extend(flags);
        Self::checked_output(self.command(&args));
        let package = self.0.join(out);
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(package.join("wang.pack.json")).unwrap()).unwrap();
        assert_eq!(manifest["target"], "bin-aot");
        let path = Path::new(manifest["retention"]["image"]["file"].as_str().unwrap());
        Self::checked_output(
            Command::new(package.join(path))
                .current_dir(&self.0)
                .output()
                .unwrap(),
        )
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn dependency_first_diamond_is_alias_independent_in_source_wbc_and_native() {
    let p = Project::new("diamond");
    p.write(
        "wang.toml",
        r#"
[package]
name = "init-order"
entry = "main.wang"
[dependencies]
sharedpkg = { path = "shared_pkg" }
"#,
    );
    p.write(
        "shared_pkg/wang.toml",
        r#"
[package]
name = "sharedpkg"
entry = "shared.wang"
"#,
    );
    p.write(
        "shared_pkg/shared.wang",
        r#"
pub let backing_src = b"wang";
pub let backing: memview = backing_src.View();
pub let seed: int = 7;
pub let marked: int = mark();
fn mark() -> int { Io.Println("shared"); return 1; }
pub fn size() -> int32 { return backing.Len(); }
"#,
    );
    for (case, reverse, left, right, imported) in [
        ("left-first", false, "left", "right", "sharedpkg"),
        ("renamed", false, "zulu", "alfa", "content"),
        ("right-first", true, "left", "right", "graph"),
    ] {
        p.write(
            "left.wang",
            &format!(
                r#"
import sharedpkg as {imported};
let marked: int = mark();
fn mark() -> int {{ Io.Println("left"); return {imported}.seed; }}
"#
            ),
        );
        p.write(
            "right.wang",
            &format!(
                r#"
import sharedpkg as {imported};
pub let snapshot: int = {imported}.seed;
pub let extent: int32 = peek();
fn peek() -> int32 {{ Io.Println("right"); return {imported}.size(); }}
"#
            ),
        );
        let l = format!(r#"import "left.wang" as {left};"#);
        let r = format!(r#"import "right.wang" as {right};"#);
        let (first, second) = if reverse { (r, l) } else { (l, r) };
        p.write(
            "main.wang",
            &format!(
                r#"
{first}
{second}
fn main() {{ Io.Println({right}.snapshot); Io.Println({right}.extent); }}
"#
            ),
        );
        let wanted: &[u8] = if reverse {
            b"shared\nleft\nright\n7\n4\n"
        } else {
            b"shared\nright\nleft\n7\n4\n"
        };
        p.artifacts(".", case, wanted);
    }

    let pruned = p.native(".", "pruned-left", &["--prune=left"]);
    assert_eq!(pruned, b"shared\nright\n7\n4\n");
    let removed = p.command(&[
        "build-bin",
        ".",
        "--backend=native",
        "--no-plugins",
        "--prune=shared",
        "-o",
        "cannot-prune-shared",
    ]);
    assert!(!removed.status.success(), "{removed:?}");
    let message = String::from_utf8_lossy(&removed.stderr);
    assert!(
        message.contains("is pruned") && message.contains("shared"),
        "{message}"
    );
}

#[test]
fn cycle_keeps_scalar_default_but_rejects_required_early_read() {
    let p = Project::new("cycle");
    p.write(
        "main.wang",
        r#"
import "a.wang";
fn main() { Io.Println(a.seed); Io.Println(a.cycle_value()); }
"#,
    );
    p.write(
        "a.wang",
        r#"
import "b.wang";
let within_module: int = local_seed;
let local_seed: int = 8;
pub let seed: int = 3;
pub fn cycle_value() -> int { return b.observed + within_module; }
"#,
    );
    p.write(
        "b.wang",
        r#"
import "a.wang";
pub let observed: int = a.seed + 5;
"#,
    );
    p.artifacts("main.wang", "cycle", b"3\n5\n");

    p.write(
        "a.wang",
        r#"
import "b.wang";
pub let seed: int = 3;
pub let backing_src = b"wang";
pub let backing: memview = backing_src.View();
pub fn size() -> int32 { return backing.Len(); }
pub fn cycle_value() -> int32 { return b.observed; }
"#,
    );
    p.write(
        "b.wang",
        r#"
import "a.wang";
pub let observed: int32 = a.size();
"#,
    );
    for args in [
        &["check", "main.wang"][..],
        &[
            "build-bin",
            "main.wang",
            "--backend=native",
            "--no-plugins",
            "-o",
            "bad",
        ],
    ] {
        let result = p.command(args);
        assert!(!result.status.success(), "{args:?}: {result:?}");
        let message = String::from_utf8_lossy(&result.stderr);
        assert!(
            message.contains("E_GLOBAL_INIT_ORDER") && message.contains("backing"),
            "{message}"
        );
    }
    let message = support::try_wbc_archive_to(&p.0, "main.wang", "bad.wanglib", "server")
        .unwrap_err();
    assert!(
        message.contains("E_GLOBAL_INIT_ORDER") && message.contains("backing"),
        "{message}"
    );
    assert!(!p.0.join("bad.wanglib").exists());
}
