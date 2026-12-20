#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

use std::{
    fs,
    io::ErrorKind,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

const FIXTURE: &str = include_str!("../../../tests/CheckedPackedLocalRecordArrays.test.wang");

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..32 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("wang-packed-local-{}-{n}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create packed-local scratch: {e}"),
            }
        }
        panic!("no packed-local scratch available");
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(exe: impl AsRef<Path>, dir: &Path, args: &[&str], memory_stats: bool) -> Output {
    let mut child = Command::new(exe.as_ref());
    child
        .creation_flags(0x0800_0000)
        .current_dir(dir)
        .env_remove("WANG_AOT_CC")
        .env_remove("WANG_AOT_MEMSTATS")
        .args(args);
    if memory_stats {
        child.env("WANG_AOT_MEMSTATS", "1");
    }
    child.output().unwrap()
}

fn wang(dir: &Path, args: &[&str]) -> Output {
    run(env!("CARGO_BIN_EXE_wang"), dir, args, false)
}

fn default_pe(dir: &Path, file: &str, output: &str) -> PathBuf {
    let build = wang(dir, &["build", file, "--no-plugins", "-o", output]);
    assert!(build.status.success(), "{build:?}");
    let out = dir.join(output);
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object(), "{pack}");
    out.join(pack["retention"]["image"]["file"].as_str().unwrap())
}

#[test]
fn physical_source_archive_and_win64_pe_match_for_packed_rows() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(dir.join("main.wang"), FIXTURE).unwrap();

    let layout = wang(dir, &["layout", "main.wang", "--type", "Point", "--json"]);
    assert!(layout.status.success(), "{layout:?}");
    let json: serde_json::Value = serde_json::from_slice(&layout.stdout).unwrap();
    let point = &json["types"][0];
    assert_eq!(point["size"], 12);
    assert_eq!(point["align"], 4);
    assert_eq!(point["fields"][0]["offset"], 0);
    assert_eq!(point["fields"][1]["offset"], 8);

    let vm = wang(dir, &["run", "main.wang"]);
    assert!(vm.status.success(), "{vm:?}");
    assert_eq!(vm.stdout, b"129\n");
    assert!(vm.stderr.is_empty(), "{vm:?}");

    let pack = wang(dir, &["build-lib", "--format", "1", "main.wang", "-o", "packed.wanglib"]);
    assert!(pack.status.success(), "{pack:?}");
    let archive = wang(dir, &["run", "packed.wanglib"]);
    assert!(archive.status.success(), "{archive:?}");
    assert_eq!(archive.stdout, vm.stdout);

    let native = run(default_pe(dir, "main.wang", "native"), dir, &[], false);
    assert!(native.status.success(), "{native:?}");
    assert_eq!(native.stdout, vm.stdout);
    assert_eq!(native.stderr, vm.stderr);

    // Remove only output formatting. The actual row construction,
    // nested dynamic reads and assertions still run in this new PE.
    let control = FIXTURE.replace("    Io.Println(trace);\n", "");
    assert_ne!(control, FIXTURE);
    fs::write(dir.join("cost.wang"), control).unwrap();
    let stats = run(default_pe(dir, "cost.wang", "cost"), dir, &[], true);
    assert!(
        stats.status.success() && stats.stdout.is_empty(),
        "{stats:?}"
    );
    assert!(
        String::from_utf8_lossy(&stats.stderr).contains("wang-memstats alloc_n=0 alloc_bytes=0 "),
        "{stats:?}"
    );
}

#[test]
fn dynamic_bounds_fail_before_read_or_following_effect_in_both_backends() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        r#"
        import os;
        struct Point { x: int32; }
        fn read(index: int) -> int32 {
            let rows: [Point; 2] = [new Point { x: 1 }, new Point { x: 2 }];
            return rows[index].x;
        }
        fn main() {
            let args = os.args();
            Io.Println("before");
            Io.Println(read(ParseI64(args.Get(0))));
            Io.Println("after");
        }
    "#,
    )
    .unwrap();
    let exe = default_pe(dir, "main.wang", "native");
    for index in ["-1", "2"] {
        for output in [
            wang(dir, &["run", "main.wang", "--", index]),
            run(&exe, dir, &[index], false),
        ] {
            assert!(!output.status.success(), "{output:?}");
            assert_eq!(output.stdout, b"before\n", "{output:?}");
            assert!(
                String::from_utf8_lossy(&output.stderr)
                    .contains("packed record array index out of bounds"),
                "{output:?}"
            );
        }
    }
}

const MUTABLE: &str = include_str!("../../../tests/CheckedMutablePackedLocalRecords.test.wang");

#[test]
fn checked_row_replacement_physical_vm_archive_and_pe_match() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(dir.join("main.wang"), MUTABLE).unwrap();
    let layout = wang(dir, &["layout", "main.wang", "--type", "Point", "--json"]);
    assert!(layout.status.success(), "{layout:?}");
    let json: serde_json::Value = serde_json::from_slice(&layout.stdout).unwrap();
    let point = &json["types"][0];
    assert_eq!(point["size"], 12);
    assert_eq!(point["align"], 4);
    assert_eq!(point["fields"][0]["offset"], 0);
    assert_eq!(point["fields"][1]["offset"], 8);
    let build = wang(
        dir,
        &["build-lib", "--format", "1", "main.wang", "-o", "replacement.wanglib"],
    );
    assert!(build.status.success(), "{build:?}");
    let native = default_pe(dir, "main.wang", "native");
    for output in [
        wang(dir, &["run", "main.wang"]),
        run(native, dir, &[], false),
    ] {
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"1212\n");
        assert!(output.stderr.is_empty(), "{output:?}");
    }
    let archive = wang(dir, &["run", "replacement.wanglib"]);
    assert!(archive.status.success(), "{archive:?}");
    assert_eq!(archive.stdout, b"1212\n");
    assert!(
        String::from_utf8_lossy(&archive.stderr).starts_with("[wanglib] installed "),
        "{archive:?}"
    );

    // The exact same replacement and assertions run; only stdout formatting is removed.
    let cost = MUTABLE.replace("    Io.Println(trace);\n", "");
    assert_ne!(cost, MUTABLE);
    fs::write(dir.join("cost.wang"), cost).unwrap();
    let stats = run(default_pe(dir, "cost.wang", "cost"), dir, &[], true);
    assert!(
        stats.status.success() && stats.stdout.is_empty(),
        "{stats:?}"
    );
    assert!(
        String::from_utf8_lossy(&stats.stderr).contains("wang-memstats alloc_n=0 alloc_bytes=0 "),
        "{stats:?}"
    );
}

#[test]
fn packed_store_failure_order_matches_vm_and_pe() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        r#"
        import os;
        struct Point { x: int32; }
        fn replacement(mode: int) -> Point {
            Io.Println("rhs");
            var divisor: int32 = 1;
            if (mode == 1) { divisor = 0; }
            return new Point { x: 7 / divisor };
        }
        fn index_once(mode: int, index: int) -> int {
            Io.Println("index");
            var divisor: int = 1;
            if (mode == 2) { divisor = 0; }
            return index / divisor;
        }
        fn mutate(mode: int, index: int) -> int32 {
            var rows: [Point; 2] = [new Point { x: 4 }, new Point { x: 5 }];
            rows[index_once(mode, index)] = replacement(mode);
            return rows[index].x;
        }
        fn main() {
            let args = os.args();
            Io.Println(mutate(ParseI64(args.Get(0)), ParseI64(args.Get(1))));
            Io.Println("after");
        }
        "#,
    )
    .unwrap();
    let native = default_pe(dir, "main.wang", "native");
    for (mode, index, expected, error) in [
        ("0", "1", "rhs\nindex\n7\nafter\n", ""),
        (
            "0",
            "-1",
            "rhs\nindex\n",
            "packed record array index out of bounds",
        ),
        (
            "0",
            "2",
            "rhs\nindex\n",
            "packed record array index out of bounds",
        ),
        ("1", "0", "rhs\n", "division by zero"),
        ("2", "0", "rhs\nindex\n", "division by zero"),
    ] {
        for output in [
            wang(dir, &["run", "main.wang", "--", mode, index]),
            run(&native, dir, &[mode, index], false),
        ] {
            assert_eq!(output.status.success(), error.is_empty(), "{output:?}");
            assert_eq!(output.stdout, expected.as_bytes(), "{output:?}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                if error.is_empty() {
                    stderr.is_empty()
                } else {
                    stderr.contains(error)
                },
                "{output:?}"
            );
        }
    }
}
