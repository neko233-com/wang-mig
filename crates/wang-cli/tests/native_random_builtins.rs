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
        Self(support::exclusive_temp_dir("random-builtins"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const SOURCE: &str = "\
fn in_unit(x: float64) -> bool { return x >= 0.0 && x < 1.0; }
fn main() {
    Io.Println(Random.Int(9, 2));
    Io.Println(Random.Int(5, 6));
    Io.Println(Random.Int(-7, -7));
    var low = 0;
    var high = 0;
    var inside = true;
    var i = 0;
    while (i < 400) {
        let v = Random.Int(-7, 41);
        if (v < -7 || v >= 41) { inside = false; }
        if (v < 17) { low = low + 1; } else { high = high + 1; }
        i = i + 1;
    }
    Io.Println(inside && low > 0 && high > 0);
    Io.Println(in_unit(Math.Random()));
    Io.Println(in_unit(Random.Float()));
}
";

const EXPECTED: &[u8] = b"9\n5\n-7\ntrue\ntrue\ntrue\n";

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
fn random_builtins_match_vm_wbc_and_native() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(dir.join("main.wang"), SOURCE).unwrap();

    let vm = cli(dir, &["run", "main.wang"]);
    assert!(vm.status.success(), "{vm:?}");
    assert_eq!(vm.stdout, EXPECTED);
    assert!(vm.stderr.is_empty(), "{vm:?}");

    support::wbc_archive(dir, "main.wang", "random.wanglib");
    let wbc = cli(dir, &["run", "random.wanglib"]);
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
