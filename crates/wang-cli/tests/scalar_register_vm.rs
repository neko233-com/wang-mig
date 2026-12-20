#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

use std::{
    fs,
    io::ErrorKind,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};
use wang_core::{AnalysisSink, BufferHost, Vm};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..32 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("wang-register-vm-{}-{n}", std::process::id()));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create register scratch directory: {e}"),
            }
        }
        panic!("no exclusive register VM directory available");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(path: impl AsRef<Path>, dir: &Path, args: &[&str]) -> Output {
    Command::new(path.as_ref())
        .current_dir(dir)
        .creation_flags(0x0800_0000)
        .env_remove("WANG_AOT_CC")
        .args(args)
        .output()
        .unwrap()
}
fn wang(dir: &Path, args: &[&str]) -> Output {
    run(env!("CARGO_BIN_EXE_wang"), dir, args)
}
fn native(dir: &Path) -> Output {
    run(native_image(dir), dir, &[])
}

fn native_image(dir: &Path) -> PathBuf {
    let build = wang(dir, &["build", "main.wang", "--no-plugins", "-o", "native"]);
    assert!(build.status.success(), "{build:?}");
    let out = dir.join("native");
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object(), "{pack}");
    let image = pack["retention"]["image"]["file"].as_str().unwrap();
    out.join(image)
}

#[test]
fn physical_source_archive_and_default_pe_agree_with_real_register_dispatch() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        include_str!("../../../tests/CheckedScalarRegisterVm.test.wang"),
    )
    .unwrap();
    let source = wang(dir, &["run", "main.wang"]);
    assert!(source.status.success(), "{source:?}");
    assert_eq!(source.stdout, b"123\n");
    assert!(source.stderr.is_empty());

    let packed = wang(dir, &["build-lib", "--format", "1", "main.wang", "-o", "scalar.wanglib"]);
    assert!(packed.status.success(), "{packed:?}");
    let archive = wang(dir, &["run", "scalar.wanglib"]);
    assert!(archive.status.success(), "{archive:?}");
    assert_eq!(archive.stdout, source.stdout);
    let package = wang_core::wanglib::open(&dir.join("scalar.wanglib")).unwrap();
    let sink = AnalysisSink::new();
    let mut loaded = Vm::new(BufferHost::new());
    loaded.attach_analysis(sink.clone());
    loaded.load(package.program, false).unwrap();
    assert_eq!(loaded.run().unwrap(), 0);
    assert_eq!(loaded.host().out.as_bytes(), source.stdout);
    assert_eq!(sink.snapshot().register_calls, 5);
    assert_eq!(sink.snapshot().calls, 10);

    let pe = native(dir);
    assert!(pe.status.success(), "{pe:?}");
    assert_eq!(pe.stdout, source.stdout);
    assert_eq!(pe.stderr, source.stderr);
}

#[test]
fn scalar_runtime_error_stops_before_later_effect_in_vm_and_default_pe() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        r#"
        fn later() -> int { Io.Println("later"); return 1; }
        fn checked(n: int) -> int { return 20 / n + later(); }
        fn main() { Io.Println(checked(0)); }
    "#,
    )
    .unwrap();
    for output in [wang(dir, &["run", "main.wang"]), native(dir)] {
        assert!(!output.status.success(), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("division by zero"),
            "{output:?}"
        );
    }
}

#[test]
fn physical_ranges_dispatch_from_source_and_archive_and_match_default_pe() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    let fixture = include_str!("../../../tests/CheckedRegisterRanges.test.wang");
    fs::write(dir.join("main.wang"), fixture).unwrap();
    let source = wang(dir, &["run", "main.wang"]);
    assert!(source.status.success(), "{source:?}");
    assert_eq!(source.stdout, b"123344\n");
    assert!(source.stderr.is_empty(), "{source:?}");

    let packed = wang(dir, &["build-lib", "--format", "1", "main.wang", "-o", "ranges.wanglib"]);
    assert!(packed.status.success(), "{packed:?}");
    let archive = wang(dir, &["run", "ranges.wanglib"]);
    assert!(archive.status.success(), "{archive:?}");
    assert_eq!(archive.stdout, source.stdout);
    let package = wang_core::wanglib::open(&dir.join("ranges.wanglib")).unwrap();
    let sink = AnalysisSink::new();
    let mut vm = Vm::new(BufferHost::new());
    vm.attach_analysis(sink.clone());
    vm.load(package.program, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out.as_bytes(), source.stdout);
    assert_eq!(sink.snapshot().register_calls, 7);

    let pe = native(dir);
    assert!(pe.status.success(), "{pe:?}");
    assert_eq!(pe.stdout, source.stdout);
    assert_eq!(pe.stderr, source.stderr);
}

#[test]
fn range_trap_stops_before_later_operands_and_iterations_in_vm_and_default_pe() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        r#"
        fn note(x: int) -> int { Io.Println(x); return x; }
        fn trip(n: int) -> int {
            var total: int = 0;
            let first: int = 0;
            for i in first..n {
                total += 20 / (1 - note(i)) + note(8);
            }
            return total;
        }
        fn main() { Io.Println(trip(4)); }
        "#,
    )
    .unwrap();
    for output in [wang(dir, &["run", "main.wang"]), native(dir)] {
        assert!(!output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"0\n8\n1\n", "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("division by zero"),
            "{output:?}"
        );
    }
}

#[test]
fn physical_while_dispatches_from_source_and_archive_and_matches_default_pe() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        include_str!("../../../tests/CheckedRegisterWhile.test.wang"),
    )
    .unwrap();
    let source = wang(dir, &["run", "main.wang"]);
    assert!(source.status.success(), "{source:?}");
    assert_eq!(source.stdout, b"1273112312\n");
    assert!(source.stderr.is_empty(), "{source:?}");

    let packed = wang(dir, &["build-lib", "--format", "1", "main.wang", "-o", "guards.wanglib"]);
    assert!(packed.status.success(), "{packed:?}");
    let archive = wang(dir, &["run", "guards.wanglib"]);
    assert!(archive.status.success(), "{archive:?}");
    assert_eq!(archive.stdout, source.stdout);
    let package = wang_core::wanglib::open(&dir.join("guards.wanglib")).unwrap();
    let sink = AnalysisSink::new();
    let mut vm = Vm::new(BufferHost::new());
    vm.attach_analysis(sink.clone());
    vm.load(package.program, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out.as_bytes(), source.stdout);
    assert_eq!(sink.snapshot().register_calls, 16);

    let pe = native(dir);
    assert!(pe.status.success(), "{pe:?}");
    assert_eq!(pe.stdout, source.stdout);
    assert_eq!(pe.stderr, source.stderr);
}

#[test]
fn a_second_while_guard_trap_stops_at_the_same_operand_in_vm_and_default_pe() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        r#"
        fn note(x: int) -> int { Io.Println(x); return x; }
        fn trip(limit: int) -> int {
            var index: int = 0;
            while (index < limit && note(index) < 20 / (1 - index) && note(8) > 0) {
                index += 1;
            }
            return index;
        }
        fn main() { Io.Println(trip(4)); }
        "#,
    )
    .unwrap();
    for output in [wang(dir, &["run", "main.wang"]), native(dir)] {
        assert!(!output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"0\n8\n1\n", "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("division by zero"),
            "{output:?}"
        );
    }
}

#[test]
fn physical_unsigned_words_dispatch_from_source_archive_and_match_default_pe() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        include_str!("../../../tests/CheckedRegisterUnsigned.test.wang"),
    )
    .unwrap();
    let source = wang(dir, &["run", "main.wang"]);
    assert!(source.status.success(), "{source:?}");
    assert_eq!(source.stdout, b"12\n9223372036854775808\n");
    assert!(source.stderr.is_empty(), "{source:?}");

    let packed = wang(dir, &["build-lib", "--format", "1", "main.wang", "-o", "unsigned.wanglib"]);
    assert!(packed.status.success(), "{packed:?}");
    let archive = wang(dir, &["run", "unsigned.wanglib"]);
    assert!(archive.status.success(), "{archive:?}");
    assert_eq!(archive.stdout, source.stdout);
    let package = wang_core::wanglib::open(&dir.join("unsigned.wanglib")).unwrap();
    let sink = AnalysisSink::new();
    let mut vm = Vm::new(BufferHost::new());
    vm.attach_analysis(sink.clone());
    vm.load(package.program, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out.as_bytes(), source.stdout);
    assert_eq!(sink.snapshot().register_calls, 14);

    let pe = native(dir);
    assert!(pe.status.success(), "{pe:?}");
    assert_eq!(pe.stdout, source.stdout);
    assert_eq!(pe.stderr, source.stderr);
}

#[test]
fn unsigned_zero_trap_keeps_only_the_prior_effect_in_vm_and_default_pe() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        r#"
        fn note(x: uint64) -> uint64 { Io.Println(x); return x; }
        fn quotient(n: uint64, zero: uint64) -> uint64 { return note(n) / zero + note(8); }
        fn main() { Io.Println(quotient(18446744073709551615, 0)); }
    "#,
    )
    .unwrap();
    for output in [wang(dir, &["run", "main.wang"]), native(dir)] {
        assert!(!output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"18446744073709551615\n", "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("division by zero"),
            "{output:?}"
        );
    }
}

#[test]
fn physical_narrow_signed_values_dispatch_in_source_archive_and_default_pe() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        include_str!("../../../tests/CheckedRegisterNarrowSigned.test.wang"),
    )
    .unwrap();
    let source = wang(dir, &["run", "main.wang"]);
    assert!(source.status.success(), "{source:?}");
    assert_eq!(source.stdout, b"-2147483648\n");
    assert!(source.stderr.is_empty(), "{source:?}");

    let packed = wang(dir, &["build-lib", "--format", "1", "main.wang", "-o", "signed.wanglib"]);
    assert!(packed.status.success(), "{packed:?}");
    let archive = wang(dir, &["run", "signed.wanglib"]);
    assert!(archive.status.success(), "{archive:?}");
    assert_eq!(archive.stdout, source.stdout);
    let package = wang_core::wanglib::open(&dir.join("signed.wanglib")).unwrap();
    let sink = AnalysisSink::new();
    let mut vm = Vm::new(BufferHost::new());
    vm.attach_analysis(sink.clone());
    vm.load(package.program, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out.as_bytes(), source.stdout);
    assert_eq!(sink.snapshot().register_calls, 8);

    let pe = native(dir);
    assert!(pe.status.success(), "{pe:?}");
    assert_eq!(pe.stdout, source.stdout);
    assert_eq!(pe.stderr, source.stderr);
}

#[test]
fn narrow_signed_zero_trap_keeps_only_the_prior_effect_in_vm_and_default_pe() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        r#"
        fn emit16(value: int16) -> int16 { Io.Println(value); return value; }
        fn divide16(value: int16, divisor: int16) -> int16 {
            return emit16(value) / divisor + emit16(9);
        }
        fn main() { Io.Println(divide16(-32768, 0)); }
    "#,
    )
    .unwrap();
    for output in [wang(dir, &["run", "main.wang"]), native(dir)] {
        assert!(!output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"-32768\n", "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("division by zero"),
            "{output:?}"
        );
    }
}

#[test]
fn physical_word_leaf_calls_match_source_archive_and_default_pe() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        include_str!("../../../tests/CheckedRegisterLeafCalls.test.wang"),
    )
    .unwrap();
    let source = wang(dir, &["run", "main.wang"]);
    assert!(source.status.success(), "{source:?}");
    assert_eq!(source.stdout, b"12\n");
    assert!(source.stderr.is_empty(), "{source:?}");

    let packed = wang(dir, &["build-lib", "--format", "1", "main.wang", "-o", "leaves.wanglib"]);
    assert!(packed.status.success(), "{packed:?}");
    let archive = wang(dir, &["run", "leaves.wanglib"]);
    assert!(archive.status.success(), "{archive:?}");
    assert_eq!(archive.stdout, source.stdout);
    let package = wang_core::wanglib::open(&dir.join("leaves.wanglib")).unwrap();
    let sink = AnalysisSink::new();
    let mut vm = Vm::new(BufferHost::new());
    vm.attach_analysis(sink.clone());
    vm.load(package.program, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out.as_bytes(), source.stdout);
    let counters = sink.snapshot();
    assert_eq!(counters.calls, 7);
    assert_eq!(counters.register_calls, 3);
    assert_eq!(counters.direct_register_leaf_calls, 1);

    let pe = native(dir);
    assert!(pe.status.success(), "{pe:?}");
    assert_eq!(pe.stdout, source.stdout);
    assert_eq!(pe.stderr, source.stderr);
}

#[test]
fn a_word_leaf_trap_in_source_and_default_pe_stops_after_the_same_effect() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        r#"
        fn emit(value: uint16) -> uint16 { Io.Println(value); return value; }
        fn divisor(value: uint16, denom: uint16) -> uint16 {
            return value / denom;
        }
        fn outer(value: uint16, denom: uint16) -> uint16 {
            return divisor(emit(value), denom) + emit(9);
        }
        fn main() { Io.Println(outer(65535, 0)); }
    "#,
    )
    .unwrap();
    for output in [wang(dir, &["run", "main.wang"]), native(dir)] {
        assert!(!output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"65535\n", "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("division by zero"),
            "{output:?}"
        );
    }
}

#[test]
fn scalar_match_physical_source_and_archive_dispatch_match_the_default_pe() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        include_str!("../../../tests/CheckedRegisterMatch.test.wang"),
    )
    .unwrap();
    let source = wang(dir, &["run", "main.wang"]);
    assert!(source.status.success(), "{source:?}");
    assert_eq!(source.stdout, b"18\n");
    assert!(source.stderr.is_empty(), "{source:?}");

    let built = wang(dir, &["build-lib", "--format", "1", "main.wang", "-o", "matched.wanglib"]);
    assert!(built.status.success(), "{built:?}");
    let archive = wang(dir, &["run", "matched.wanglib"]);
    assert!(archive.status.success(), "{archive:?}");
    assert_eq!(archive.stdout, source.stdout);
    let pack = wang_core::wanglib::open(&dir.join("matched.wanglib")).unwrap();
    let sink = AnalysisSink::new();
    let mut vm = Vm::new(BufferHost::new());
    vm.attach_analysis(sink.clone());
    vm.load(pack.program, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().out.as_bytes(), source.stdout);
    assert_eq!(sink.snapshot().register_calls, 16);

    let pe = native(dir);
    assert!(pe.status.success(), "{pe:?}");
    assert_eq!(pe.stdout, source.stdout);
    assert_eq!(pe.stderr, source.stderr);
}

#[test]
fn scalar_match_selected_guard_or_result_traps_without_visiting_other_arms() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        include_str!("../../../tests/fixtures/CheckedRegisterMatchTraps.wang"),
    )
    .unwrap();
    let native = native_image(dir);
    let package = wang(dir, &["build-lib", "--format", "1", "main.wang", "-o", "traps.wanglib"]);
    assert!(package.status.success(), "{package:?}");
    for (action, trace) in [("0", "1\n2\n"), ("1", "1\n3\n")] {
        for output in [
            wang(dir, &["run", "main.wang", "--", action, "0"]),
            wang(dir, &["run", "traps.wanglib", "--", action, "0"]),
            run(&native, dir, &[action, "0"]),
        ] {
            assert!(!output.status.success(), "{output:?}");
            assert_eq!(output.stdout, trace.as_bytes(), "{output:?}");
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("division by zero"),
                "{output:?}"
            );
        }
    }
}
