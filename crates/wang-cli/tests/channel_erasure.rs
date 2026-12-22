#[allow(dead_code)]
mod support;

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..32 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("wang-channel-type-{}-{n}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create test directory: {e}"),
            }
        }
        panic!("no exclusive channel test directory available");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(dir)
        .env_remove("WANG_AOT_CC")
        .args(args)
        .output()
        .unwrap()
}

fn assert_rejected(output: Output) {
    assert!(!output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("E_CHANNEL_ERASURE") && stderr.contains("original typed handle"),
        "{stderr}"
    );
}

#[test]
fn source_and_packed_sources_reject_erased_channels_before_execution() {
    let Scratch(ref dir) = Scratch::new();
    const INVALID: &str = "// 中文\nfn restore(erased: any) -> Channel<bool> { return erased as Channel<bool>; }\nfn main() {}\n";
    let file = dir.join("main.wang");
    fs::write(&file, INVALID).unwrap();
    let report = cli(dir, &["check", "main.wang", "--json"]);
    assert!(!report.status.success(), "{report:?}");
    let json: serde_json::Value = serde_json::from_slice(&report.stdout).unwrap();
    assert_eq!(json["format"], "wang-check/1");
    assert_eq!(json["ok"], false);
    let [error] = json["diagnostics"].as_array().unwrap().as_slice() else {
        panic!("{json}");
    };
    assert_eq!(error["code"], "E_CHANNEL_ERASURE");
    let start = error["span"]["start"].as_u64().unwrap() as usize;
    let end = error["span"]["end"].as_u64().unwrap() as usize;
    assert_eq!(&INVALID[start..end], "erased");
    assert_eq!(
        start,
        INVALID.find("return erased").unwrap() + "return ".len()
    );

    for args in [
        &["run", "main.wang"][..],
        &["build", "main.wang", "--no-plugins", "-o", "native"][..],
        &["build-bin", "main.wang", "--backend", "vm", "-o", "vm"][..],
    ] {
        assert_rejected(cli(dir, args));
    }
    let archive_error = support::try_wbc_archive_to(dir, "main.wang", "invalid.wanglib", "server")
        .unwrap_err();
    assert!(
        archive_error.contains("E_CHANNEL_ERASURE") && archive_error.contains("original typed handle"),
        "{archive_error}"
    );
    for artifact in [
        "native/wang.pack.json",
        "vm/wang.pack.json",
        "invalid.wanglib",
    ] {
        assert!(!dir.join(artifact).exists(), "{artifact}");
    }

    // A legacy source-archive envelope is not executable: reject it before
    // any archive payload could run, in both text and JSON diagnostic modes.
    fs::write(&file, "fn main() {}").unwrap();
    support::wbc_archive(dir, "main.wang", "valid.wanglib");
    let legacy = dir.join("prior.wanglib");
    fs::write(&legacy, b"WANGLIB\x01{\"format\":\"wanglib/1\"}").unwrap();
    for args in [
        &["run", "prior.wanglib"][..],
        &["run", "prior.wanglib", "--error-format", "json"][..],
    ] {
        let rejected = cli(dir, args);
        assert!(!rejected.status.success(), "{rejected:?}");
        assert!(rejected.stdout.is_empty(), "{rejected:?}");
        let stderr = String::from_utf8_lossy(&rejected.stderr);
        assert!(
            stderr.contains("not a WBC wanglib/1 archive")
                && stderr.contains("WANGWBC1"),
            "{stderr}"
        );
    }
}

#[test]
fn valid_typed_aliases_and_one_way_erasure_work_in_vm_archive_and_native() {
    let Scratch(ref dir) = Scratch::new();
    fs::write(
        dir.join("main.wang"),
        include_str!("../../../tests/CheckedChannelErasure.test.wang"),
    )
    .unwrap();
    let stdout =
        b"opaque transport accepted\nopaque transport accepted\ntyped channels preserved\n";
    let vm = cli(dir, &["run", "main.wang"]);
    assert!(vm.status.success(), "{vm:?}");
    assert_eq!(vm.stdout, stdout);
    assert!(vm.stderr.is_empty(), "{vm:?}");

    support::wbc_archive(dir, "main.wang", "good.wanglib");
    let archive = cli(dir, &["run", "good.wanglib"]);
    assert!(archive.status.success(), "{archive:?}");
    assert_eq!(archive.stdout, stdout);
    assert!(archive.stderr.is_empty(), "{archive:?}");

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    {
        let build = cli(dir, &["build", "main.wang", "--no-plugins", "-o", "native"]);
        assert!(build.status.success(), "{build:?}");
        let out = dir.join("native");
        let pack: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("wang.pack.json")).unwrap()).unwrap();
        assert_eq!(pack["target"], "bin-aot");
        let file = pack["retention"]["image"]["file"].as_str().unwrap();
        let native = Command::new(out.join(file))
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(native.status.success(), "{native:?}");
        assert_eq!(native.stdout, stdout);
        assert!(native.stderr.is_empty(), "{native:?}");
    }
}
