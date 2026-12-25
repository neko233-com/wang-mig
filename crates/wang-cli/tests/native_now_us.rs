use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

#[allow(dead_code)]
mod support;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self(support::exclusive_temp_dir("now-us"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const SOURCE: &str = "\
fn main() {
    let start = Time.NowUs();
    Time.SleepMs(5);
    let end = Time.NowUs();
    Io.Println(start >= 0);
    Io.Println(end >= start);
    Io.Println(end - start >= 1000);
}
";

const EXPECTED: &[u8] = b"true\ntrue\ntrue\n";

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(dir)
        .env("WANG_HOME", dir.join("wang-home"))
        .env_remove("WANG_AOT_CC")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn monotonic_microsecond_clock_works_in_vm_wbc_and_hosted_native() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(dir.join("main.wang"), SOURCE).unwrap();

    let vm = cli(dir, &["run", "main.wang"]);
    assert!(vm.status.success(), "{vm:?}");
    assert_eq!(vm.stdout, EXPECTED);
    assert!(vm.stderr.is_empty(), "{vm:?}");

    support::wbc_archive(dir, "main.wang", "clock.wanglib");
    let wbc = cli(dir, &["run", "clock.wanglib"]);
    assert!(wbc.status.success(), "{wbc:?}");
    assert_eq!(wbc.stdout, EXPECTED);
    assert!(wbc.stderr.is_empty(), "{wbc:?}");

    #[cfg(any(
        target_os = "macos",
        target_os = "linux",
        all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")
    ))]
    {
        let build = cli(dir, &["build", "main.wang", "--no-plugins", "-o", "out"]);
        assert!(build.status.success(), "{build:?}");
        let pack: Value =
            serde_json::from_slice(&fs::read(dir.join("out/wang.pack.json")).unwrap()).unwrap();
        assert_eq!(pack["target"], "bin-aot");
        let image = pack["retention"]["image"]["file"].as_str().unwrap();
        let native = Command::new(dir.join("out").join(image))
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(native.status.success(), "{native:?}");
        assert_eq!(native.stdout, EXPECTED);
        assert!(native.stderr.is_empty(), "{native:?}");
    }
}
