#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

mod support;

use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const FIXTURE: &str = include_str!("../../../tests/B05PrivateNamedPayloadEnums.test.wang");
const EXPECTED: &[u8] = b"-1\n0\n1\n-2\n11212\n";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn hidden(exe: impl AsRef<Path>, root: &Path, args: &[&str], stats: bool) -> Output {
    let mut cmd = Command::new(exe.as_ref());
    cmd.current_dir(root)
        .creation_flags(0x0800_0000)
        .env_remove("WANG_AOT_CC")
        .env_remove("WANG_AOT_MEMSTATS")
        .args(args);
    if stats {
        cmd.env("WANG_AOT_MEMSTATS", "1");
    }
    cmd.output().unwrap()
}

fn run_wang(root: &Path, args: &[&str]) -> Output {
    hidden(env!("CARGO_BIN_EXE_wang"), root, args, false)
}

fn native(root: &Path, file: &str, out: &str) -> PathBuf {
    let build = run_wang(root, &["build", file, "--no-plugins", "-o", out]);
    assert!(build.status.success(), "{build:?}");
    let out = root.join(out);
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object(), "{pack}");
    let image = out.join(pack["retention"]["image"]["file"].as_str().unwrap());
    assert!(fs::read(&image).unwrap().starts_with(b"MZ"));
    image
}

#[test]
fn named_payload_enum_matches_source_rechecked_archive_and_win64_pe() {
    let scratch = Scratch(support::exclusive_temp_dir("named-payload-enum"));
    let root = &scratch.0;
    fs::write(root.join("main.wang"), FIXTURE).unwrap();
    let archive = support::wbc_archive(root, "main.wang", "app.wanglib");
    let pe = native(root, "main.wang", "native");
    for (output, archived) in [
        (run_wang(root, &["run", "main.wang"]), false),
        (run_wang(root, &["run", archive.to_str().unwrap()]), true),
        (hidden(pe, root, &[], false), false),
    ] {
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, EXPECTED);
        assert!(
            output.stderr.as_slice().is_empty(),
            "{output:?}"
        );
    }

    // Preserve all nominal constructors, private transitions and checks with
    // stdout formatting removed. Counters cover Wang heap activity only.
    let mut cost = FIXTURE.to_owned();
    for expected in [-1, 0, 1, -2] {
        cost = cost.replacen(
            "Io.Println(score(state));",
            &format!("AssertEq(score(state), {expected});"),
            1,
        );
    }
    cost = cost.replace("Io.Println(trace);", "AssertEq(trace, 11212);");
    assert!(!cost.contains("Io.Println"));
    fs::write(root.join("cost.wang"), cost).unwrap();
    let stats = hidden(native(root, "cost.wang", "cost"), root, &[], true);
    assert!(
        stats.status.success() && stats.stdout.is_empty(),
        "{stats:?}"
    );
    assert!(
        String::from_utf8_lossy(&stats.stderr).contains("wang-memstats alloc_n=0 alloc_bytes=0 "),
        "{stats:?}"
    );
}
