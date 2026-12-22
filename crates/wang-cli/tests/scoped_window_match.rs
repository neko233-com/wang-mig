#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

mod support;

use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const SOURCE: &str = include_str!("../../../tests/F2ScopedWindowMatch.test.wang");
const EXPECTED: &[u8] = b"65\n69\n-1\n0\n";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self(support::exclusive_temp_dir("scoped-window-match"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(exe: impl AsRef<Path>, dir: &Path, args: &[&str], memstats: bool) -> Output {
    let mut command = Command::new(exe.as_ref());
    command
        .creation_flags(0x0800_0000)
        .current_dir(dir)
        .env_remove("WANG_AOT_CC")
        .env_remove("WANG_AOT_MEMSTATS")
        .args(args);
    if memstats {
        command.env("WANG_AOT_MEMSTATS", "1");
    }
    command.output().unwrap()
}

fn wang(dir: &Path, args: &[&str]) -> Output {
    run(env!("CARGO_BIN_EXE_wang"), dir, args, false)
}

fn default_pe(dir: &Path, input: &str, name: &str) -> PathBuf {
    let built = wang(dir, &["build", input, "--no-plugins", "-o", name]);
    assert!(built.status.success(), "{built:?}");
    let out = dir.join(name);
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object(), "{pack}");
    let image = out.join(pack["retention"]["image"]["file"].as_str().unwrap());
    assert!(fs::read(&image).unwrap().starts_with(b"MZ"));
    image
}

#[test]
fn scoped_window_match_matches_real_wbc_archive_and_default_pe() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(dir.join("main.wang"), SOURCE).unwrap();
    let archive = support::wbc_archive(dir, "main.wang", "app.wanglib");
    let native = default_pe(dir, "main.wang", "native");
    for (output, archived) in [
        (wang(dir, &["run", "main.wang"]), false),
        (wang(dir, &["run", archive.to_str().unwrap()]), true),
        (run(native, dir, &[], false), false),
    ] {
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, EXPECTED);
        assert!(
            output.stderr.as_slice().is_empty(),
            "{output:?}"
        );
    }
}

#[test]
fn native_scoped_matches_add_no_wang_allocations_over_the_same_owned_buffer() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    let source = r#"
fn decode(window: memview) -> int32 {
    return match (window.Get(0)) {
        68 if (window.Len() == 3) => window[1],
        _ => 0,
    };
}
fn main() {
    let owner = Bytes.New(5);
    owner.Set(1, 68);
    owner.Set(2, 65);
    var score: int32 = 0;
    let n: int64 = 64;
    for iteration in 0..n {
        score += Bytes.WithReadWindow(owner, 1, 4, decode);
    }
    AssertEq(score, 4160);
    AssertEq(owner.Get(0), 0);
    AssertEq(owner.Get(4), 0);
}
"#;
    let control = source.replace("Bytes.WithReadWindow(owner, 1, 4, decode)", "owner.Get(2)");
    assert_ne!(source, control);
    fs::write(dir.join("borrowed.wang"), source).unwrap();
    fs::write(dir.join("control.wang"), control).unwrap();

    let receipt = |input, name| {
        let output = run(default_pe(dir, input, name), dir, &[], true);
        assert!(
            output.status.success() && output.stdout.is_empty(),
            "{output:?}"
        );
        let stderr = String::from_utf8(output.stderr).unwrap();
        let stats = stderr
            .lines()
            .find(|line| line.starts_with("wang-memstats "))
            .unwrap();
        let metric = |key: &str| {
            stats
                .split_ascii_whitespace()
                .find_map(|part| part.strip_prefix(key))
                .unwrap()
                .parse::<u64>()
                .unwrap()
        };
        (metric("alloc_n="), metric("alloc_bytes="))
    };
    let control = receipt("control.wang", "control");
    let borrowed = receipt("borrowed.wang", "borrowed");
    assert!(control.0 > 0 && control.1 > 0);
    assert_eq!(borrowed, control);
    println!("native Wang allocation counters (count, bytes): owner-only={control:?}; owner plus 64 checked matches={borrowed:?}");
}
