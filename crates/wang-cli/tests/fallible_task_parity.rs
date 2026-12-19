use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..32 {
            let path = std::env::temp_dir().join(format!(
                "wang-task-failure-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => panic!("cannot create a case directory: {e}"),
            }
        }
        panic!("no exclusive case directory available");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn wang(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(dir)
        .args(args)
        .env_remove("WANG_AOT_CC")
        .output()
        .unwrap()
}

#[test]
fn checked_task_failure_has_exact_termination_and_diagnostic() {
    let dir = Scratch::new();
    fs::write(
        dir.0.join("entry.wang"),
        include_str!("support/FalliblePanic.wang"),
    )
    .unwrap();
    let vm = wang(&dir.0, &["run", "entry.wang"]);
    assert_eq!(vm.status.code(), Some(0), "{vm:?}");
    assert_eq!(
        vm.stdout,
        b"before-panic\nfalse\ntrue\nfalse\ntrue\nmain-survived\n"
    );
    assert_eq!(vm.stderr, "wang: task panic: scoped-ä-失败\n".as_bytes());

    // Windows verifies the embedded PE runtime in the regular CI workspace
    // check. The hosted native path is independently checked by native CI.
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        let compiled = wang(
            &dir.0,
            &["build", "entry.wang", "-o", "bin", "--no-plugins"],
        );
        assert!(compiled.status.success(), "{compiled:?}");
        let manifest = fs::read(dir.0.join("bin/wang.pack.json")).unwrap();
        let pack: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
        assert_eq!(pack["target"], "bin-aot");
        let pe = Command::new(dir.0.join("bin/entry.exe"))
            .current_dir(&dir.0)
            .output()
            .unwrap();
        assert_eq!(pe.status.code(), Some(0), "{pe:?}");
        assert_eq!(pe.stdout, vm.stdout);
        assert_eq!(pe.stderr, vm.stderr);
    }
}

#[test]
fn checked_calls_propagate_cancellation_before_consuming_their_result() {
    let expected_cancelled: &[u8] = b"true\nfalse\nfalse\ntrue\ntrue\nmain-survived\n";
    let cases = [
        (
            "take",
            include_str!("support/TakeCallCancel.wang"),
            expected_cancelled,
        ),
        (
            "plain",
            include_str!("support/PlainCallCancel.wang"),
            expected_cancelled,
        ),
        (
            "live_waiter",
            include_str!("support/TaskCallTargetFalse.wang"),
            &b"37\n"[..],
        ),
    ];
    for (name, source, expected) in cases {
        let dir = Scratch::new();
        fs::write(dir.0.join("entry.wang"), source).unwrap();
        let vm = wang(&dir.0, &["run", "entry.wang"]);
        assert_eq!(vm.status.code(), Some(0), "{name}: {vm:?}");
        assert_eq!(vm.stdout, expected, "{name}: {vm:?}");
        assert!(vm.stderr.is_empty(), "{name}: {vm:?}");

        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            let compiled = wang(
                &dir.0,
                &["build", "entry.wang", "-o", "bin", "--no-plugins"],
            );
            assert!(compiled.status.success(), "{name}: {compiled:?}");
            let manifest = fs::read(dir.0.join("bin/wang.pack.json")).unwrap();
            let pack: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
            assert_eq!(pack["target"], "bin-aot");
            assert!(pack["retention"]["pe_runtime"].is_object());
            let pe = Command::new(dir.0.join("bin/entry.exe")).output().unwrap();
            assert_eq!(pe.status.code(), Some(0), "{name}: {pe:?}");
            assert_eq!(pe.stdout, vm.stdout, "{name}: {pe:?}");
            assert_eq!(pe.stderr, vm.stderr, "{name}: {pe:?}");
        }
    }
}

#[test]
fn ordinary_check_rejects_unproven_fallible_return_edges() {
    let dir = Scratch::new();
    let cases = [
        ("extern fn external(); fn intermediate() { external(); } fn target() { intermediate(); }", "foreign"),
        ("fn bump(n: int) -> int { return n + 1; } fn target() { let xs = [1, 2]; let ys = xs.Map(bump); }", "Map"),
        ("class C { fn call() {} } fn target() { let object = new C {}; object.call(); }", "method-dispatch"),
        ("fn target() { wang func target(); }", "detached"),
    ];
    for (body, fragment) in cases {
        fs::write(
            dir.0.join("entry.wang"),
            format!("{body}\nfn main() {{ Task.LaunchFallible(target); }}"),
        )
        .unwrap();
        let rejected = wang(&dir.0, &["check", "entry.wang", "--json"]);
        assert_eq!(rejected.status.code(), Some(1), "{rejected:?}");
        let json: serde_json::Value = serde_json::from_slice(&rejected.stdout).unwrap();
        assert_eq!(
            json["diagnostics"][0]["code"], "E_TASK_FAILURE_UNPROVEN",
            "{json}"
        );
        let message = json["diagnostics"][0]["message"].as_str().unwrap();
        assert!(message.contains(fragment), "{message}");
    }
}

#[test]
fn fallible_compilation_does_not_change_ordinary_call_fatality() {
    let dir = Scratch::new();
    fs::write(
        dir.0.join("entry.wang"),
        r#"
        fn fail() { Panic("legacy-panic"); }
        fn worker() { fail(); }
        fn main() {
            if (Time.NowMs() < 0) {
                Task.LaunchFallible(worker);
            }
            let task = Task.Launch(worker);
            Io.Println(task.Join());
        }
    "#,
    )
    .unwrap();
    // The helper graph is itself a checked ordinary leaf on Windows, so the
    // dead fallible launch does not choose this launch site's behavior.
    let vm = wang(&dir.0, &["run", "entry.wang"]);
    assert_eq!(vm.status.code(), Some(0), "{vm:?}");
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    {
        assert_eq!(vm.stdout, b"false\n", "{vm:?}");
        assert_eq!(vm.stderr, b"wang: task panic: legacy-panic\n", "{vm:?}");
    }
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
    {
        assert_eq!(vm.stdout, b"true\n");
        assert!(
            String::from_utf8_lossy(&vm.stderr).contains("failed: runtime error: legacy-panic"),
            "{vm:?}"
        );
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        let build = wang(
            &dir.0,
            &["build", "entry.wang", "-o", "bin", "--no-plugins"],
        );
        assert!(build.status.success(), "{build:?}");
        let pe = Command::new(dir.0.join("bin/entry.exe")).output().unwrap();
        assert_eq!(pe.status.code(), Some(0), "{pe:?}");
        assert_eq!(pe.stdout, b"false\n", "{pe:?}");
        assert_eq!(pe.stderr, b"wang: task panic: legacy-panic\n", "{pe:?}");
    }
}

#[test]
fn cancelled_await_never_delivers_a_join_result_to_later_operands() {
    let dir = Scratch::new();
    fs::write(
        dir.0.join("entry.wang"),
        include_str!("support/TaskJoinBoundary.wang"),
    )
    .unwrap();
    let vm = wang(&dir.0, &["run", "entry.wang"]);
    assert_eq!(vm.status.code(), Some(0), "{vm:?}");
    assert_eq!(vm.stdout, b"false\ntrue\nfalse\ntrue\n");
    assert!(vm.stderr.is_empty(), "{vm:?}");
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        let build = wang(
            &dir.0,
            &["build", "entry.wang", "-o", "bin", "--no-plugins"],
        );
        assert!(build.status.success(), "{build:?}");
        let manifest = fs::read(dir.0.join("bin/wang.pack.json")).unwrap();
        let pack: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
        assert_eq!(pack["target"], "bin-aot");
        assert!(pack["retention"]["pe_runtime"].is_object());
        let pe = Command::new(dir.0.join("bin/entry.exe")).output().unwrap();
        assert_eq!(pe.status.code(), Some(0), "{pe:?}");
        assert_eq!(pe.stdout, vm.stdout);
        assert_eq!(pe.stderr, vm.stderr);
    }
}
