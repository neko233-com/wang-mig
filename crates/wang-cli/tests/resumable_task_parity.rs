use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..32 {
            let path = std::env::temp_dir().join(format!(
                "wang-resume-{}-{}",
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

fn bounded(command: &mut Command) -> Output {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let output = child.wait_with_output().unwrap();
            panic!("command {command:?} timed out: {output:?}");
        }
        // Test deadline only. The Wang synchronization uses channel handshakes.
        std::thread::sleep(Duration::from_millis(5));
    }
    child.wait_with_output().unwrap()
}

fn wang(dir: &Path, args: &[&str]) -> Output {
    bounded(
        Command::new(env!("CARGO_BIN_EXE_wang"))
            .current_dir(dir)
            .args(args)
            .env_remove("WANG_AOT_CC"),
    )
}

fn verify_case(source: &str, stdout: &[u8], stderr: &[u8]) {
    let dir = Scratch::new();
    fs::write(dir.0.join("entry.wang"), source).unwrap();
    let vm = wang(&dir.0, &["run", "entry.wang"]);
    assert_eq!(vm.status.code(), Some(0), "{vm:?}");
    assert_eq!(vm.stdout, stdout, "{vm:?}");
    assert_eq!(vm.stderr, stderr, "{vm:?}");

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    {
        let build = wang(&dir.0, &["build", "entry.wang", "-o", "pe", "--no-plugins"]);
        assert!(build.status.success(), "{build:?}");
        let pack: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.0.join("pe/wang.pack.json")).unwrap()).unwrap();
        assert_eq!(pack["target"], "bin-aot");
        assert!(pack["retention"]["pe_runtime"].is_object());
        let native = bounded(Command::new(dir.0.join("pe/entry.exe")).current_dir(&dir.0));
        assert_eq!(native.status.code(), Some(0), "{native:?}");
        assert_eq!(native.stdout, stdout, "{native:?}");
        assert_eq!(native.stderr, stderr, "{native:?}");
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn checked_ordinary_task_invocation_keeps_source_order_and_one_arc_claim() {
    use wang_core::ast::ExprKind;
    use wang_core::checker::Res;
    use wang_core::driver::build_sources;
    use wang_core::ir::{executable_body, Call, CallTarget, Statement};
    use wang_core::types::{IntTy, Type};

    let source = include_str!("support/OrdinaryTaskInvocation.wang");
    let project = build_sources("entry.wang", &[("entry.wang".into(), source.into())]).unwrap();
    let main = &project.functions[&format!("m{}::main", project.entry)];
    let body = executable_body(&project, main).unwrap().unwrap();
    let scalar = Type::Int(IntTy::I64);
    let expected = [
        scalar.clone(),
        Type::Arc(Box::new(scalar.clone())),
        scalar.clone(),
        Type::Channel(Box::new(scalar)),
    ];

    for job in ["borrowed_job", "fresh_job"] {
        let expr = body.instructions.iter().find_map(|instruction| match &instruction.op {
            Statement::Bind { name, init } if name == job => Some(init),
            _ => None,
        }).unwrap();
        let launch = Call::lower(expr, &project.resolutions[expr.id as usize]).unwrap();
        assert!(matches!(launch.target, CallTarget::Builtin("Task.Launch")));
        assert_eq!(project.types[expr.id as usize], Type::Task);
        let [callee, first, capture, last, gate] = launch.arguments() else {
            panic!("expected the function and four ordered worker operands");
        };
        let Res::FnRef { module, name } = &project.resolutions[callee.id as usize] else {
            panic!("ordinary launch should resolve to the named worker");
        };
        assert_eq!(name, "worker");
        let worker = &project.functions[&format!("m{module}::{name}")];
        assert!(!worker.is_extern && !worker.is_async);
        assert_eq!(worker.params.len(), expected.len());
        for (index, actual) in [first, capture, last, gate].iter().enumerate() {
            assert_eq!(worker.params[index].1, expected[index]);
            assert_eq!(project.types[actual.id as usize], expected[index]);
        }
        for operand in [first, last] {
            let call = Call::lower(operand, &project.resolutions[operand.id as usize]).unwrap();
            assert!(matches!(call.target, CallTarget::Function { name: "mark", is_extern: false, .. }));
        }
        if job == "borrowed_job" {
            assert!(matches!(&capture.kind, ExprKind::Ident(name) if name == "saved"));
            assert!(matches!(project.resolutions[capture.id as usize], Res::None));
        } else {
            let call = Call::lower(capture, &project.resolutions[capture.id as usize]).unwrap();
            assert!(matches!(call.target, CallTarget::Function { name: "fresh", is_extern: false, .. }));
        }
    }

    verify_case(
        source,
        b"1\n3\nworker-entered\nworker=1,3,70,2\n4\n5\n6\nworker-entered\nworker=4,6,84,1\nordinary invocation checked\n",
        b"",
    );
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn checked_ordinary_task_capture_plan_preserves_existing_native_edges() {
    verify_case(
        include_str!("support/OrdinaryTaskCapturePlan.wang"),
        b"1\n3\nworker=1,3,70\n4\n5\n6\nworker=4,6,84\nscalar slots checked\n",
        b"",
    );
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn checked_ordinary_task_nonexact_width_preserves_existing_arc_borrow() {
    verify_case(
        r#"
            fn report_width(value: int64, owner: Arc<int64>) {
                Assert(owner.Get() == 42);
                Io.Println(value);
            }

            fn main() {
                let narrow: int32 = -7;
                let owner: Arc<int64> = Arc.New(42);
                let before = owner.StrongCount();
                let first = Task.Launch(report_width, narrow, owner);
                Assert(first.Join() && owner.StrongCount() == before);
                let second = Task.Launch(report_width, 17, owner);
                Assert(second.Join() && owner.StrongCount() == before);
                Assert(owner.Get() == 42);
            }
        "#,
        b"-7\n17\n",
        b"",
    );
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn windows_checked_ordinary_leaf_publishes_failure_without_linking() {
    verify_case(
        include_str!("support/CheckedOrdinaryTaskLeaf.wang"),
        b"parent saw unlinked failure\ncaller saw assertion failure\nordinary leaf returned\nordinary leaves checked\n",
        b"wang: task panic: ordinary leaf panic\nwang: task panic: assertion failed\n",
    );
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn windows_checked_ordinary_leaf_drops_only_initialized_arc_slots() {
    const TEMPLATE: &str = r#"
        fn worker() {
            let value: int64 = 11;
            BEFORE
            Assert(false);
            let never: Arc<int64> = Arc.New(value);
            Io.Println("BAD-later-owner");
        }

        fn main() {
            let task = Task.Launch(worker);
            Assert(!task.Join() && task.IsFailed() && !task.IsCancelled());
            Io.Println("failure drained");
        }
    "#;

    let stats = |before| {
        let source = TEMPLATE.replace("BEFORE", before);
        let dir = Scratch::new();
        fs::write(dir.0.join("entry.wang"), source).unwrap();
        let build = wang(&dir.0, &["build", "entry.wang", "-o", "pe", "--no-plugins"]);
        assert!(build.status.success(), "{build:?}");
        let native = bounded(Command::new(dir.0.join("pe/entry.exe"))
            .current_dir(&dir.0).env("WANG_AOT_MEMSTATS", "1"));
        assert_eq!(native.status.code(), Some(0), "{native:?}");
        assert_eq!(native.stdout, b"failure drained\n", "{native:?}");
        let stderr = String::from_utf8(native.stderr).unwrap();
        let (error, counters) = stderr.trim_end().split_once("\nwang-memstats ").unwrap();
        assert_eq!(error, "wang: task panic: assertion failed");
        counters.split_whitespace().map(|field| {
            let (name, value) = field.split_once('=').unwrap();
            (name.to_owned(), value.parse::<u64>().unwrap())
        }).collect::<std::collections::HashMap<_, _>>()
    };

    let control = stats("");
    let initialized = stats("let live: Arc<int64> = Arc.New(value);");
    // The freestanding allocator accounts reused blocks and fresh blocks
    // differently in byte counters. Compare exact allocation/free calls.
    assert_eq!(initialized["alloc_n"], control["alloc_n"] + 1, "{initialized:?} vs {control:?}");
    assert_eq!(initialized["free_n"], control["free_n"] + 1, "{initialized:?} vs {control:?}");
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn windows_checked_ordinary_leaf_does_not_change_alias_or_direct_call() {
    const TEMPLATE: &str = r#"
        fn worker() { Panic("ordinary invocation control"); }
        fn main() {
            let checked = Task.Launch(worker);
            Assert(!checked.Join() && checked.IsFailed());
            Io.Println("checked failure observed");
            AFTER
        }
    "#;
    let dir = Scratch::new();
    let entry = dir.0.join("entry.wang");
    fs::write(&entry, TEMPLATE.replace("AFTER", "worker();")).unwrap();
    let direct_vm = wang(&dir.0, &["run", "entry.wang"]);
    assert_eq!(direct_vm.status.code(), Some(1), "{direct_vm:?}");
    assert_eq!(direct_vm.stdout, b"checked failure observed\n", "{direct_vm:?}");
    let vm_detail = String::from_utf8_lossy(&direct_vm.stderr);
    assert_eq!(vm_detail.matches("wang: task panic: ").count(), 1, "{direct_vm:?}");
    assert!(vm_detail.contains("runtime error: ordinary invocation control"), "{direct_vm:?}");

    let build = wang(&dir.0, &["build", "entry.wang", "-o", "pe", "--no-plugins"]);
    assert!(build.status.success(), "{build:?}");
    let direct_pe = bounded(Command::new(dir.0.join("pe/entry.exe")).current_dir(&dir.0));
    assert_eq!(direct_pe.status.code(), Some(1), "{direct_pe:?}");
    assert_eq!(direct_pe.stdout, b"checked failure observed\n", "{direct_pe:?}");
    assert_eq!(direct_pe.stderr,
        b"wang: task panic: ordinary invocation control\nwang: ordinary invocation control\n", "{direct_pe:?}");

    let hosted = bounded(Command::new(env!("CARGO_BIN_EXE_wang")).current_dir(&dir.0)
        .args(["build", "entry.wang", "-o", "hosted", "--no-plugins"])
        .env("WANG_AOT_CC", "unused-compiler-override"));
    assert!(!hosted.status.success(), "{hosted:?}");
    assert!(String::from_utf8_lossy(&hosted.stderr)
        .contains("checked ordinary task leaves require the default Windows x64 MSVC self-linker"), "{hosted:?}");

    fs::write(&entry, TEMPLATE.replace("AFTER", r#"
        let alias = worker;
        let legacy = Task.Launch(alias);
        Assert(legacy.Join() && legacy.IsCompleted() && !legacy.IsFailed());
        Io.Println("alias kept ordinary behavior");
    "#)).unwrap();
    let alias_vm = wang(&dir.0, &["run", "entry.wang"]);
    assert_eq!(alias_vm.status.code(), Some(0), "{alias_vm:?}");
    assert_eq!(alias_vm.stdout, b"checked failure observed\nalias kept ordinary behavior\n", "{alias_vm:?}");
    assert_eq!(alias_vm.stderr, b"wang: task panic: ordinary invocation control\n[wang] coroutine `worker` failed: runtime error: ordinary invocation control\n", "{alias_vm:?}");
    let alias_aot = wang(&dir.0, &["build", "entry.wang", "-o", "alias-pe", "--no-plugins"]);
    assert!(!alias_aot.status.success(), "{alias_aot:?}");
    assert!(String::from_utf8_lossy(&alias_aot.stderr).contains("AOT cannot resolve variable `worker`"), "{alias_aot:?}");
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn windows_checked_scoped_leaf_preserves_membership_and_failure_precedence() {
    verify_case(
        include_str!("support/CheckedScopedTaskLeaf.wang"),
        b"sibling survived failure\nparent recorded failure\nsibling inherited cancellation\nparent recorded failure\nscoped checked leaf returned\nordinary site stayed unlinked\n",
        b"wang: task panic: scoped checked leaf failed\nwang: task panic: scoped checked leaf failed\nwang: task panic: scoped checked leaf failed\n",
    );
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn windows_checked_scoped_leaf_preserves_unproved_launch_and_target_guards() {
    let dir = Scratch::new();
    let entry = dir.0.join("entry.wang");
    fs::write(&entry, r#"
        fn helper() {
            let value: int32 = 1 + 1;
            Panic("scoped legacy control");
        }
        fn worker() { helper(); }
        fn force_proof() { let checked = Task.LaunchFallible(worker); checked.Join(); }
        fn main() {
            let legacy = Task.LaunchScoped(worker);
            Assert(legacy.Join() && legacy.IsCompleted() && !legacy.IsFailed());
            Io.Println("legacy VM continued");
        }
    "#).unwrap();
    let vm = wang(&dir.0, &["run", "entry.wang"]);
    assert_eq!(vm.status.code(), Some(0), "{vm:?}");
    assert_eq!(vm.stdout, b"legacy VM continued\n", "{vm:?}");
    assert_eq!(vm.stderr, b"[wang] coroutine `worker` failed: runtime error: scoped legacy control\n", "{vm:?}");

    let build = wang(&dir.0, &["build", "entry.wang", "-o", "legacy-pe", "--no-plugins"]);
    assert!(build.status.success(), "{build:?}");
    let pe = bounded(Command::new(dir.0.join("legacy-pe/entry.exe")).current_dir(&dir.0));
    assert_eq!(pe.status.code(), Some(1), "{pe:?}");
    assert!(pe.stdout.is_empty(), "{pe:?}");
    assert_eq!(pe.stderr, b"wang: scoped legacy control\n", "{pe:?}");

    fs::write(&entry, r#"
        fn worker() { Assert(false); }
        fn main() { let alias = worker; Task.LaunchScoped(alias); }
    "#).unwrap();
    let alias = wang(&dir.0, &["check", "entry.wang"]);
    assert!(!alias.status.success(), "{alias:?}");
    assert!(String::from_utf8_lossy(&alias.stderr)
        .contains("`Task.LaunchScoped` requires a named synchronous non-generic Wang function returning void"), "{alias:?}");

    fs::write(&entry, r#"
        fn worker() { Assert(false); }
        fn main() { let checked = Task.LaunchScoped(worker); checked.Join(); }
    "#).unwrap();
    let hosted = bounded(Command::new(env!("CARGO_BIN_EXE_wang")).current_dir(&dir.0)
        .args(["build", "entry.wang", "-o", "hosted", "--no-plugins"])
        .env("WANG_AOT_CC", "unused-compiler-override"));
    assert!(!hosted.status.success(), "{hosted:?}");
    assert!(String::from_utf8_lossy(&hosted.stderr)
        .contains("checked scoped task leaves require the default Windows x64 MSVC self-linker"), "{hosted:?}");
    assert!(!dir.0.join("hosted/wang.pack.json").exists());
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn local_deadline_prologue_and_ready_result_agree_on_source_archive_and_pe() {
    let source = include_str!("support/ResumableLocalDeadline.wang");
    let out = b"wave prologue\nframe activated\nwave prologue\ncooldown expired\nwave prologue\ninvalid cooldown stayed failed\n";
    verify_case(source, out, b"");

    let dir = Scratch::new();
    fs::write(dir.0.join("entry.wang"), source).unwrap();
    let pack = wang(&dir.0, &["build-lib", "entry.wang", "-o", "wave.wanglib"]);
    assert!(pack.status.success(), "{pack:?}");
    let archive = wang(&dir.0, &["run", "wave.wanglib"]);
    assert_eq!(archive.status.code(), Some(0), "{archive:?}");
    assert_eq!(archive.stdout, out, "{archive:?}");
    assert_eq!(archive.stderr, b"[wanglib] installed entry v0.1.0 (1 module(s), entry entry.wang)\n", "{archive:?}");
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn local_deadline_proof_refuses_escape_blocking_entry_and_hosted_override() {
    let dir = Scratch::new();
    let file = dir.0.join("entry.wang");
    let source = r#"
        async fn worker(ms: int32) {
            let d = Task.AfterMs(ms);
            let ready = await d.Join();
            TAIL
        }
        fn main() {
            let ms: int32 = 1;
            let active = Task.LaunchResumable(worker, ms);
            ENTRY
            active.Join();
        }
    "#;
    for (tail, entry, code, detail) in [
        ("d.IsDone();", "", "E_TASK_RESUME_UNPROVEN", "cannot escape"),
        ("", "worker(ms);", "E_TASK_RESUME_ENTRY", "continuation-only"),
        ("", "let alias = worker;", "E_TASK_RESUME_ENTRY", "continuation-only"),
        ("let second = await d.Join();", "", "E_TASK_RESUME_UNPROVEN", "await is outside"),
    ] {
        fs::write(&file, source.replace("TAIL", tail).replace("ENTRY", entry)).unwrap();
        let checked = wang(&dir.0, &["check", "entry.wang", "--json"]);
        assert_eq!(checked.status.code(), Some(1), "{checked:?}");
        let json: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap();
        assert_eq!(json["diagnostics"][0]["code"], code, "{checked:?}");
        assert!(json["diagnostics"][0]["message"].as_str().unwrap().contains(detail), "{checked:?}");
    }

    for ordinary_entry in [
        "async fn main() { let d = Task.AfterMs(0); let ok = await d.Join(); } fn start() { Task.LaunchResumable(main); }",
        "@Test async fn worker() { let d = Task.AfterMs(0); let ok = await d.Join(); } fn main() { Task.LaunchResumable(worker); }",
    ] {
        fs::write(&file, ordinary_entry).unwrap();
        let check = wang(&dir.0, &["check", "entry.wang", "--json"]);
        assert_eq!(check.status.code(), Some(1), "{check:?}");
        let json: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
        assert_eq!(json["diagnostics"][0]["code"], "E_TASK_RESUME_UNPROVEN", "{check:?}");
        assert!(json["diagnostics"][0]["message"].as_str().unwrap().contains("not main or a test entry"), "{check:?}");
    }
    fs::write(&file, source.replace("TAIL", "").replace("ENTRY", "")).unwrap();
    let hosted = bounded(Command::new(env!("CARGO_BIN_EXE_wang")).current_dir(&dir.0)
        .args(["build", "entry.wang", "-o", "hosted", "--no-plugins"])
        .env("WANG_AOT_CC", "unused-compiler-override"));
    assert!(!hosted.status.success(), "{hosted:?}");
    assert!(String::from_utf8_lossy(&hosted.stderr)
        .contains("Task.AfterMs requires the default self-linked Windows x64 MSVC backend"), "{hosted:?}");
    assert!(!dir.0.join("hosted/wang.pack.json").exists());
}

#[test]
fn dormant_task_receives_exact_terminal_result_and_releases_captures() {
    verify_case(
        include_str!("support/ResumableTaskJoin.wang"),
        b"42\n5\n5\n3\n7\n13\nresumed-and-clean\n",
        b"wang: task panic: resumable-target-failure\nwang: task panic: division by zero\n",
    );
}

#[test]
fn racing_readiness_and_cancellation_have_at_most_one_delivery() {
    verify_case(
        include_str!("support/ResumableTaskRace.wang"),
        b"100 single deliveries\n",
        b"",
    );
}

#[test]
fn second_pc_parks_owns_its_spills_and_releases_the_same_ticket() {
    verify_case(
        include_str!("support/ResumableTaskTwoJoins.wang"),
        b"21\n41\n21\n-41\n-21\n-1\n21\n41\ntwo-joins-clean\nmain-return\nsecond-drained\n",
        b"wang: task panic: division by zero\nwang: task panic: division by zero\n",
    );
    verify_case(
        include_str!("support/ResumableTaskTwoRace.wang"),
        b"100 second deliveries\n",
        b"",
    );
}

#[test]
fn checked_if_chooses_one_await_and_converges_without_leaking_or_replaying() {
    verify_case(
        include_str!("support/ResumableTaskBranch.wang"),
        b"choice evaluated once\ntrue arm\nconverged once\nchoice evaluated once\nfalse arm\nconverged once\nchoice evaluated once\nchoice evaluated once\nbranch ownership clean\n",
        b"wang: task panic: arm fault\nwang: task panic: condition fault\n",
    );
    verify_case(
        include_str!("support/ResumableTaskBranchScopeRace.wang"),
        b"100 conditional scope races\n",
        b"",
    );
}

#[test]
fn independently_selected_branch_groups_share_an_eight_pc_graph() {
    verify_case(
        include_str!("support/ResumableTaskGraph.wang"),
        b"10\n11\n20\n22\n82\n10\n12\n20\n21\n128\n10\n11\n20\nmulti-branch graph clean\n",
        b"wang: task panic: second predicate fault\n",
    );
}

#[test]
fn scheduled_task_selection_rejects_unproved_selectors_and_slots() {
    let dir = Scratch::new();
    for (trips, subject, arms, reason) in [
        (
            4,
            "i % 0 == 0",
            "true => left, false => right,",
            "pure checked induction predicate",
        ),
        (
            4,
            "first",
            "true => left, false => right,",
            "pure checked induction predicate",
        ),
        (
            4,
            "i < 8",
            "true => left, false => right,",
            "must choose both captures",
        ),
        (
            4,
            "choose(i)",
            "true => left, false => right,",
            "pure checked induction predicate",
        ),
        (
            4,
            "i % 2 == 0",
            "true => left, false => left,",
            "two distinct captured Task parameters",
        ),
        (
            4,
            "i % 2 == 0",
            "true => through(left), false => right,",
            "awaited Task must be a captured parameter",
        ),
        (
            4,
            "i % 2 == 0",
            "true if (i == 0) => left, true => left, false => right,",
            "does not allow guards",
        ),
        (
            1,
            "i % 2 == 0",
            "true => left, false => right,",
            "requires at least two iterations",
        ),
    ] {
        fs::write(
            dir.0.join("entry.wang"),
            format!(
                r#"
                fn empty() {{}}
                fn through(task: Task) -> Task {{ return task; }}
                fn choose(i: int) -> bool {{ return i == 0; }}
                async fn worker(left: Task, right: Task) {{
                    let first = await left.Join();
                    for i in 0..{trips} {{
                        let ready = await Task.Join(match ({subject}) {{ {arms} }});
                    }}
                    let done = await right.Join();
                }}
                fn main() {{
                    let a = Task.Launch(empty);
                    let b = Task.Launch(empty);
                    Task.LaunchResumable(worker, a, b);
                }}
            "#
            ),
        )
        .unwrap();
        let output = wang(&dir.0, &["check", "entry.wang", "--json"]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let doc: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            doc["diagnostics"].as_array().unwrap().iter().any(|diag| {
                diag["code"] == "E_TASK_RESUME_UNPROVEN"
                    && diag["message"].as_str().is_some_and(|m| m.contains(reason))
            }),
            "{reason}: {doc}"
        );
    }
}

#[test]
fn alternating_task_registration_refuses_aliasing_actual_handles() {
    let dir = Scratch::new();
    fs::write(
        dir.0.join("entry.wang"),
        r#"
        fn empty() {}
        async fn worker(left: Task, right: Task) {
            let first = await left.Join();
            Io.Println("must not execute worker");
            for i in 0..2 {
                let ready = await Task.Join(match (i % 2 == 0) { true => left, false => right, });
            }
            let done = await right.Join();
        }
        fn main() {
            let t = Task.Launch(empty);
            Assert(t.Join());
            Task.LaunchResumable(worker, t, t);
            Io.Println("must not publish a handle");
        }
    "#,
    )
    .unwrap();
    let vm = wang(&dir.0, &["run", "entry.wang"]);
    assert!(!vm.status.success() && vm.stdout.is_empty(), "{vm:?}");
    assert!(
        String::from_utf8_lossy(&vm.stderr).contains("distinct captured Task handles"),
        "{vm:?}"
    );

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    {
        let build = wang(&dir.0, &["build", "entry.wang", "-o", "pe", "--no-plugins"]);
        assert!(build.status.success(), "{build:?}");
        let native = bounded(Command::new(dir.0.join("pe/entry.exe")).current_dir(&dir.0));
        assert!(
            !native.status.success() && native.stdout.is_empty(),
            "{native:?}"
        );
        assert!(
            String::from_utf8_lossy(&native.stderr).contains("cannot register resumable Task"),
            "{native:?}"
        );
    }
}

#[test]
fn checked_resume_accumulator_keeps_ordered_typed_stores() {
    verify_case(
        include_str!("support/ResumableTaskAccumulator.wang"),
        b"0\n4\n1\n10\n0\n4\n1\n14\n2\n24\n3\n34\n34\n0\n4\naccumulator clean\n",
        b"wang: task panic: division by zero\n",
    );
}

#[test]
fn checked_resume_accumulator_rejects_unproved_destinations_and_types() {
    let dir = Scratch::new();
    for (prelude, step, reason) in [
        (
            "var sum = 0; var other = 0;",
            "sum += i;",
            "only one mutable scalar accumulator",
        ),
        (
            "var sum = Arc.New(1);",
            "",
            "accumulator must be a checked scalar",
        ),
        (
            "var sum = 0;",
            "external += i;",
            "must target the outer scalar accumulator local",
        ),
        (
            "var sum = 0;",
            "sum += i; let sum = 7;",
            "cannot shadow its mutable outer accumulator",
        ),
        (
            "var sum = 0;",
            "var local = 1; local += i;",
            "straight-line immutable",
        ),
    ] {
        fs::write(
            dir.0.join("entry.wang"),
            format!(
                r#"
                var external: int = 0;
                async fn worker(t: Task) {{
                    let a = await t.Join();
                    {prelude}
                    for i in 0..2 {{ let ready = await t.Join(); {step} }}
                    let done = await t.Join();
                }}
                fn empty() {{}}
                fn main() {{ let t = Task.Launch(empty); Task.LaunchResumable(worker, t); }}
            "#
            ),
        )
        .unwrap();
        let output = wang(&dir.0, &["check", "entry.wang", "--json"]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let doc: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            doc["diagnostics"].as_array().unwrap().iter().any(|diag| {
                diag["code"] == "E_TASK_RESUME_UNPROVEN"
                    && diag["message"].as_str().is_some_and(|m| m.contains(reason))
            }),
            "{reason}: {doc}"
        );
    }
}

#[test]
fn checked_guarded_break_converges_without_repeating_or_leaking() {
    verify_case(
        include_str!("support/ResumableTaskGuardedBreak.wang"),
        b"0\n100\n1\n101\n2\n902\n0\n100\n1\n101\n2\n102\n3\n103\n908\n0\n906\n0\n100\n1\nguarded break clean\n",
        b"wang: task panic: break guard fault\n",
    );
}

#[test]
fn checked_guarded_break_rejects_other_iteration_transfers() {
    let dir = Scratch::new();
    for (body, reason) in [
        ("if (ready) { continue; }", "straight-line immutable"),
        (
            "if (ready) { break; } else { Io.Println(1); }",
            "straight-line immutable",
        ),
        (
            "if (ready) { Io.Println(1); break; }",
            "straight-line immutable",
        ),
        (
            "if (ready) { if (i == 0) { break; } }",
            "straight-line immutable",
        ),
        (
            "if (ready) { break; } if (i == 2) { break; }",
            "at most one guarded break",
        ),
        ("if (await t.Join()) { break; }", "await is outside"),
    ] {
        fs::write(
            dir.0.join("entry.wang"),
            format!(
                r#"
                async fn worker(t: Task) {{
                    let a = await t.Join();
                    for i in 0..2 {{ let ready = await t.Join(); {body} }}
                    let done = await t.Join();
                }}
                fn empty() {{}}
                fn main() {{ let t = Task.Launch(empty); Task.LaunchResumable(worker, t); }}
            "#
            ),
        )
        .unwrap();
        let output = wang(&dir.0, &["check", "entry.wang", "--json"]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let doc: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            doc["diagnostics"].as_array().unwrap().iter().any(|diag| {
                diag["code"] == "E_TASK_RESUME_UNPROVEN"
                    && diag["message"].as_str().is_some_and(|m| m.contains(reason))
            }),
            "{reason}: {doc}"
        );
    }
}

#[test]
fn checked_counted_resume_repeats_without_replaying_or_leaking() {
    verify_case(
        include_str!("support/ResumableTaskCountedLoop.wang"),
        b"enter counted range\n0\n1\n2\n3\n4\n5\n6\n7\n41\nenter counted range\n0\n1\n2\ncounted graph clean\n",
        b"wang: task panic: counted iteration fault\n",
    );
}

#[test]
fn checked_counted_resume_rejects_unbounded_or_lexically_unproved_loops() {
    let dir = Scratch::new();
    for (body, reason) in [
        ("for i in 0..9 { let b = await t.Join(); } let c = await t.Join();", "one to eight iterations"),
        ("for i in 0..0 { let b = await t.Join(); } let c = await t.Join();", "one to eight iterations"),
        ("let bound = 3; for i in 0..bound { let b = await t.Join(); } let c = await t.Join();", "literal bounds 0..N"),
        ("for i in 1..3 { let b = await t.Join(); } let c = await t.Join();", "literal bounds 0..N"),
        ("for i in 0..2 { let b = await t.Join(); break; } let c = await t.Join();", "straight-line immutable"),
        ("for i in 0..2 { let b = await t.Join(); let d = await t.Join(); } let c = await t.Join();", "one leading await"),
        ("for i in 0..2 { let b = await t.Join(); let i = 7; } let c = await t.Join();", "without induction shadowing"),
        ("for i in 0..2 { let b = await t.Join(); }", "immediately following top-level await"),
        ("for i in 0..2 { let b = await t.Join(); } let c = await t.Join(); for i in 0..2 { let b = await t.Join(); } let d = await t.Join();", "only one checked top-level resumable range"),
        ("if (a) { let b = await t.Join(); for i in 0..2 { let q = await t.Join(); } let r = await t.Join(); } else { let b = await t.Join(); } let c = await t.Join();", "only one checked top-level resumable range"),
        ("while (a) { let b = await t.Join(); }", "await is outside"),
    ] {
        fs::write(
            dir.0.join("entry.wang"),
            format!(r#"
                async fn worker(t: Task) {{ let a = await t.Join(); {body} }}
                fn empty() {{}}
                fn main() {{ let t = Task.Launch(empty); Task.LaunchResumable(worker, t); }}
            "#),
        ).unwrap();
        let output = wang(&dir.0, &["check", "entry.wang", "--json"]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let doc: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(doc["diagnostics"].as_array().unwrap().iter().any(|diag| {
            diag["code"] == "E_TASK_RESUME_UNPROVEN"
                && diag["message"].as_str().is_some_and(|m| m.contains(reason))
        }), "{reason}: {doc}");
    }
}

#[test]
fn checked_nested_arms_restore_and_retire_lexical_slots() {
    verify_case(
        include_str!("support/ResumableTaskNestedGraph.wang"),
        b"10\n20\n1105\n5\n105\n5\n10\n20\n2107\n7\n107\n7\n10\n14\n11\n10\n20\n10\n20\nnested lexical graph clean\n",
        b"wang: task panic: nested condition fault\nwang: task panic: nested arm fault\n",
    );
}

#[test]
fn checked_nested_graph_fails_closed_for_owned_spill_and_missing_lexical_join() {
    let dir = Scratch::new();
    for (body, reason) in [
        (
            "if (a) { let b = await t.Join(); let retained = owner.Clone(); if (b) { let c = await t.Join(); } else { let c = await t.Join(); } let d = await t.Join(); Io.Println(retained.Get()); } else { let b = await t.Join(); } let e = await t.Join();",
            "only scalars may cross a suspension from a lexical arm",
        ),
        (
            "if (a) { let b = await t.Join(); if (b) { let c = await t.Join(); } else { let c = await t.Join(); } } else { let b = await t.Join(); } let e = await t.Join();",
            "immediately following await in its lexical arm",
        ),
        (
            "if (a) { let b = await t.Join(); if (b) { let c = await t.Join(); if (c) { let g = await t.Join(); } else { let g = await t.Join(); } let h = await t.Join(); } else { let c = await t.Join(); } let d = await t.Join(); } else { let b = await t.Join(); } let e = await t.Join();",
            "at most two nested lexical suspension levels",
        ),
        (
            "if (a) { let b = await t.Join(); if (b && await t.Join()) { let c = await t.Join(); } else { let c = await t.Join(); } let d = await t.Join(); } else { let b = await t.Join(); } let e = await t.Join();",
            "await is outside",
        ),
    ] {
        fs::write(
            dir.0.join("entry.wang"),
            format!(r#"
                async fn worker(t: Task, owner: Arc<int>) {{ let a = await t.Join(); {body} }}
                fn empty() {{}}
                fn main() {{ let t = Task.Launch(empty); let owner = Arc.New(4); Task.LaunchResumable(worker, t, owner); }}
            "#),
        ).unwrap();
        let rejected = wang(&dir.0, &["check", "entry.wang", "--json"]);
        assert_eq!(rejected.status.code(), Some(1), "{rejected:?}");
        let doc: serde_json::Value = serde_json::from_slice(&rejected.stdout).unwrap();
        assert!(doc["diagnostics"].as_array().unwrap().iter().any(|diag| {
            diag["code"] == "E_TASK_RESUME_UNPROVEN"
                && diag["message"].as_str().is_some_and(|m| m.contains(reason))
        }), "{reason}: {doc}");
    }
}

#[test]
fn unsafe_conditional_continuation_shapes_fail_during_check() {
    let dir = Scratch::new();
    for (body, reason) in [
        (
            "if (a) { let b = await t.Join(); } else { let b = await t.Join(); }",
            "immediately following top-level await",
        ),
        (
            "if (a) { Io.Println(a); let b = await t.Join(); } else { let b = await t.Join(); } let c = await t.Join();",
            "must start with a checked Task join await",
        ),
        (
            "if (a) { let b = await t.Join(); let d = await t.Join(); } else { let b = await t.Join(); } let c = await t.Join();",
            "after the arm await only straight-line",
        ),
        (
            "if (a) { let b = await t.Join(); return; } else { let b = await t.Join(); } let c = await t.Join();",
            "after the arm await only straight-line",
        ),
        (
            "if (a) { let b = await t.Join(); if (b) { let c = await t.Join(); } } else { let b = await t.Join(); } let d = await t.Join();",
            "requires an explicit else arm",
        ),
        (
            "if (a) { let b = await t.Join(); } else { let b = await t.Join(); } let c = await t.Join(); if (c) { let b = await t.Join(); } else { let b = await t.Join(); } let d = await t.Join(); let e = await t.Join(); let f = await t.Join();",
            "at most eight checked Task awaits",
        ),
        (
            "while (a) { let b = await t.Join(); }",
            "await is outside",
        ),
        (
            "if (a) { let b = await t.Join(); } else { let b = await t.Join(); } let c = await t.Join(); Io.Println(b);",
            "unknown",
        ),
    ] {
        fs::write(
            dir.0.join("entry.wang"),
            format!(r#"
                async fn worker(t: Task) {{ let a = await t.Join(); {body} }}
                fn empty() {{}}
                fn main() {{ let t = Task.Launch(empty); Task.LaunchResumable(worker, t); }}
            "#),
        ).unwrap();
        let rejected = wang(&dir.0, &["check", "entry.wang", "--json"]);
        assert_eq!(rejected.status.code(), Some(1), "{rejected:?}");
        let doc: serde_json::Value = serde_json::from_slice(&rejected.stdout).unwrap();
        assert!(doc["diagnostics"].as_array().unwrap().iter().any(|diag| {
            (reason == "unknown" || diag["code"] == "E_TASK_RESUME_UNPROVEN")
                && diag["message"].as_str().is_some_and(|m| m.contains(reason))
        }), "{reason}: {doc}");
    }
}

#[test]
fn over_capacity_fails_without_losing_a_ticket_and_unjoined_tasks_drain() {
    verify_case(
        include_str!("support/ResumableTaskLimitDrain.wang"),
        b"main-return\n42\n",
        b"",
    );
}

#[test]
fn unproven_continuations_fail_in_ordinary_check() {
    let dir = Scratch::new();
    let cases = [
        ("fn worker(t: Task) {}", "t", "named non-generic async Wang worker"),
        ("async fn worker(t: Task) { let x = true; let y = await t.Join(); }", "t", "first binding"),
        ("class C { fn Join() -> bool { return true; } } async fn worker(t: Task) { let x = await new C {}.Join(); }", "t", "first binding"),
        ("async fn worker(t: Task) { let a = await t.Join(); if (a) { let b = await t.Join(); } }", "t", "await is outside"),
        ("async fn worker(t: Task) { let a = await t.Join(); } fn indirect(t: Task) -> Task { return t; }", "indirect(t)", "unsupported resumable capture"),

        ("async fn worker(t: Task, items: [int]) { let a = await t.Join(); }", "t, [1]", "unsupported resumable capture"),
        ("async fn worker(t: Task) { let a = await t.Join(); extern_helper(); } extern fn extern_helper();", "t", "foreign"),
        ("var value: int = 7; fn helper() -> int { return value; } async fn worker(t: Task) { let a = await t.Join(); helper(); }", "t", "globals"),
        ("async fn worker(t: Task, c: Channel<int>) { let b = await t.Join(); c.Receive(); }", "t, c", "Receive"),
    ];
    for (worker, captures, fragment) in cases {
        fs::write(
            dir.0.join("entry.wang"),
            format!(
                r#"
            {worker}
            fn target() {{}}
            fn main() {{
                let t = Task.Launch(target);
                let c: Channel<int> = Channel.Create(1);
                Task.LaunchResumable(worker, {captures});
            }}
        "#
            ),
        )
        .unwrap();
        let rejected = wang(&dir.0, &["check", "entry.wang", "--json"]);
        assert_eq!(rejected.status.code(), Some(1), "{rejected:?}");
        let document: serde_json::Value = serde_json::from_slice(&rejected.stdout).unwrap();
        let diagnostics = document["diagnostics"].as_array().unwrap();
        assert!(
            diagnostics.iter().any(|d| {
                d["code"] == "E_TASK_RESUME_UNPROVEN"
                    && d["message"].as_str().is_some_and(|m| m.contains(fragment))
            }),
            "{fragment}: {document}"
        );
    }
}

#[test]
fn second_pc_rejects_unproven_spill_and_control_flow_at_check_time() {
    let dir = Scratch::new();
    let cases = [
        (
            "let a = await first.Join(); if (a) { let b = await second.Join(); }",
            "await is outside",
        ),
        (
            "let a = await first.Join(); let b = await second.Join(); if (b) { let c = await first.Join(); }",
            "await is outside",
        ),

        (
            "let a = await first.Join(); let values = [1]; let b = await second.Join();",
            "spill must be a scalar",
        ),
        (
            "let a = await first.Join(); let owned = Arc.New(4); let b = await second.Join();",
            "must clone",
        ),
        (
            "let a = await first.Join(); let a = 2; let b = await second.Join();",
            "already declared",
        ),
        (
            "let a = await first.Join(); var x = 3; let b = await second.Join();",
            "straight-line immutable",
        ),
        (
            "let a = await first.Join(); let b = await task_get(second).Join();",
            "captured parameter",
        ),
        (
            "let a = await first.Join(); let x: any = 3; let b = await second.Join();",
            "straight-line immutable",
        ),
    ];
    for (body, reason) in cases {
        fs::write(
            dir.0.join("entry.wang"),
            format!(
                r#"
            fn ordinary() {{}}
            fn task_get(t: Task) -> Task {{ return t; }}
            async fn worker(first: Task, second: Task) {{ {body} }}
            fn main() {{
                let t = Task.Launch(ordinary);
                Task.LaunchResumable(worker, t, t);
            }}
        "#
            ),
        )
        .unwrap();
        let rejected = wang(&dir.0, &["check", "entry.wang", "--json"]);
        assert_eq!(rejected.status.code(), Some(1), "{rejected:?}");
        let json: serde_json::Value = serde_json::from_slice(&rejected.stdout).unwrap();
        assert!(
            json["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(
                    |d| (d["code"] == "E_TASK_RESUME_UNPROVEN" || reason == "already declared")
                        && d["message"].as_str().is_some_and(|m| m.contains(reason))
                ),
            "{reason}: {json}"
        );
    }
    fs::write(
        dir.0.join("entry.wang"),
        r#"
        class Payload { value: int; }
        async fn worker(first: Task, second: Task, var borrowed: Payload) {
            let a = await first.Join();
            let b = await second.Join();
        }
        fn empty() {}
        fn main() {
            let t = Task.Launch(empty);
            let p = new Payload { value: 0 };
            Task.LaunchResumable(worker, t, t, p);
        }
    "#,
    )
    .unwrap();
    let rejected = wang(&dir.0, &["check", "entry.wang", "--json"]);
    assert_eq!(rejected.status.code(), Some(1), "{rejected:?}");
    let stderr = String::from_utf8_lossy(&rejected.stdout);
    assert!(
        stderr.contains("E_VAR") || stderr.contains("E_TASK_RESUME_UNPROVEN"),
        "{stderr}"
    );
}

#[test]
fn sequential_joins_at_three_distinct_targets_and_eight_pcs() {
    verify_case(
        include_str!("support/ResumableTaskChain.wang"),
        b"three resumed once\nall spill epochs clean\n",
        b"wang: task panic: division by zero\nwang: task panic: division by zero\n",
    );
    verify_case(
        include_str!("support/ResumableTaskSequenceLimit.wang"),
        b"0\n1\n2\n3\n4\n5\n6\n39\n",
        b"",
    );
}

#[test]
fn ninth_site_and_thirteenth_spill_are_rejected_without_blocking_fallback() {
    let dir = Scratch::new();
    let sites = (0..9)
        .map(|n| format!("let a{n} = await task.Join();"))
        .collect::<String>();
    let scalars = (0..12)
        .map(|n| format!("let s{n} = {n};"))
        .collect::<String>();
    let spills = format!("let first = await task.Join(); {scalars} let last = await task.Join();");
    for (body, reason) in [(sites, "at most eight"), (spills, "twelve spill slots")] {
        fs::write(
            dir.0.join("entry.wang"),
            format!(
                r#"
            fn done() {{}}
            async fn worker(task: Task) {{ {body} }}
            fn main() {{
                let t = Task.Launch(done);
                Task.LaunchResumable(worker, t);
            }}
        "#
            ),
        )
        .unwrap();
        let rejected = wang(&dir.0, &["check", "entry.wang", "--json"]);
        let doc: serde_json::Value = serde_json::from_slice(&rejected.stdout).unwrap();
        assert_eq!(rejected.status.code(), Some(1), "{rejected:?}");
        assert!(
            doc["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "E_TASK_RESUME_UNPROVEN"
                    && d["message"].as_str().is_some_and(|m| m.contains(reason))),
            "{doc}"
        );
    }
}

#[test]
fn scoped_continuations_wait_and_propagate_terminal_events_without_waking_siblings() {
    verify_case(
        include_str!("support/ResumableTaskScope.wang"),
        b"parent drained child\nparent woke dormant child\ntoken woke dormant child\nfailure propagated without cancelling sibling\nancestor join delivered false\nmain-return before scope\nscope drained nested frame\n",
        b"wang: task panic: nested-resumable-fault\n",
    );
    verify_case(
        include_str!("support/ResumableTaskScopeRace.wang"),
        b"100 scoped cancellation races\n",
        b"",
    );
}

#[test]
fn unsupported_runtime_targets_are_explicit_errors() {
    let dir = Scratch::new();
    fs::write(
        dir.0.join("entry.wang"),
        include_str!("support/ResumableTaskJoin.wang"),
    )
    .unwrap();
    for (args, reason) in [
        (
            vec!["build", "entry.wang", "--target", "wasm", "-o", "web"],
            "single-threaded WebAssembly runtime",
        ),
        (
            vec![
                "build-bin",
                "entry.wang",
                "--target",
                "x86_64-unknown-linux-musl",
                "--no-plugins",
                "-o",
                "linux",
            ],
            "only supported on Windows x64 MSVC",
        ),
        (
            vec!["run", "entry.wang", "--watch"],
            "does not support hot reload",
        ),
    ] {
        let rejected = wang(&dir.0, &args);
        assert_eq!(rejected.status.code(), Some(1), "{rejected:?}");
        let stderr = String::from_utf8_lossy(&rejected.stderr);
        assert!(stderr.contains(reason), "{stderr}");
    }
    assert!(!dir.0.join("web/bundle.json").exists());
    assert!(!dir.0.join("linux/entry").exists());
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn after_ms_ordinary_wang_can_join_resume_cancel_inherit_and_drain() {
    verify_case(
        include_str!("support/TaskAfterMs.wang"),
        b"zero ready\ndeadline ready\ndeadline cancelled\nscope drained\nmain released final handle\ndeadline ready\n",
        b"",
    );
    verify_case(
        include_str!("support/TaskAfterMsCapacity.wang"),
        b"bounded deadline capacity and restart\n",
        b"",
    );
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn after_ms_only_root_drains_even_when_the_handle_is_dropped() {
    let dir = Scratch::new();
    fs::write(
        dir.0.join("entry.wang"),
        include_str!("support/TaskAfterMsRootDrain.wang"),
    )
    .unwrap();

    // The Wang fixture checks a genuinely pending task before dropping its
    // last visible handle. Timing is secondary to the emitted drain call.
    let deadline_lower_bound = Duration::from_millis(750);
    let expected = b"timer-body-returning\n";
    let started = Instant::now();
    let vm = wang(&dir.0, &["run", "entry.wang"]);
    assert!(started.elapsed() >= deadline_lower_bound, "VM exited before the deadline: {vm:?}");
    assert_eq!(vm.status.code(), Some(0), "{vm:?}");
    assert_eq!(vm.stdout, expected);
    assert!(vm.stderr.is_empty(), "{vm:?}");

    let build = wang(&dir.0, &["build", "entry.wang", "-o", "pe", "--no-plugins"]);
    assert!(build.status.success(), "{build:?}");
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.0.join("pe/wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object());
    let started = Instant::now();
    let native = bounded(Command::new(dir.0.join("pe/entry.exe")).current_dir(&dir.0));
    assert!(started.elapsed() >= deadline_lower_bound, "PE exited before the deadline: {native:?}");
    assert_eq!(native.status.code(), Some(0), "{native:?}");
    assert_eq!(native.stdout, expected);
    assert!(native.stderr.is_empty(), "{native:?}");

    let symbol_present = |object: &[u8], name: &[u8]| {
        object.windows(name.len()).any(|candidate| candidate == name)
    };
    let timer = b"wang_task_after_ms\0";
    let drain = b"wang_task_drain\0";
    let root_object = fs::read(dir.0.join("pe/entry.obj")).unwrap();
    assert!(symbol_present(&root_object, timer));
    assert!(symbol_present(&root_object, drain));

    // An unrelated program still has no reason to pull in scheduler code.
    fs::write(dir.0.join("plain.wang"), "fn main() { Io.Println(\"plain\"); }\n").unwrap();
    let plain = wang(&dir.0, &["build", "plain.wang", "-o", "plain", "--no-plugins"]);
    assert!(plain.status.success(), "{plain:?}");
    let plain_object = fs::read(dir.0.join("plain/plain.obj")).unwrap();
    assert!(!symbol_present(&plain_object, timer));
    assert!(!symbol_present(&plain_object, drain));
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn after_ms_runtime_i32_has_explicit_bounds_failure_without_unstructured_trap() {
    verify_case(
        include_str!("support/TaskAfterMsDynamic.wang"),
        b"40\n0\n-1\nresumable received range rejection\n60001\nordinary worker continued\n-2147483648\n60000\ndynamic deadlines drained\n",
        b"",
    );
}

#[test]
fn after_ms_check_refuses_wrong_types_constants_async_and_global_initializers() {
    let dir = Scratch::new();
    for (source, code, message) in [
        (
            "fn main() { let delay: int64 = 40; Task.AfterMs(delay); }",
            "E_TASK_DEADLINE",
            "requires a concrete int32",
        ),
        (
            "fn main() { let delay: uint32 = 40; Task.AfterMs(delay); }",
            "E_TASK_DEADLINE",
            "requires a concrete int32",
        ),
        (
            "fn main() { let delay: any = 40; Task.AfterMs(delay); }",
            "E_TASK_DEADLINE",
            "requires a concrete int32",
        ),
        ("fn main() { Task.AfterMs(-1); }", "E_TASK_DEADLINE_RANGE", "constant delay"),
        ("fn main() { Task.AfterMs(60001); }", "E_TASK_DEADLINE_RANGE", "constant delay"),
        ("fn main() { Task.AfterMs(60000 + 1); }", "E_TASK_DEADLINE_RANGE", "constant delay"),
        ("fn main() { Task.AfterMs(1.5); }", "E_TASK_DEADLINE", "requires a concrete int32"),
        ("fn main() { Task.AfterMs(); }", "E_TASK_DEADLINE", "expects one int32 duration"),
        (
            "fn main() { Task.DeadlineFailureCode(1); }",
            "E_TASK_DEADLINE",
            "requires a concrete Task handle",
        ),
        (
            "async fn later() { Task.AfterMs(0); } fn main() {}",
            "E_TASK_DEADLINE",
            "only allowed directly inside ordinary non-initializer functions",
        ),
        (
            "let deadline = Task.AfterMs(0); fn main() {}",
            "E_TASK_DEADLINE",
            "only allowed directly inside ordinary non-initializer functions",
        ),
    ] {
        fs::write(dir.0.join("entry.wang"), source).unwrap();
        let check = wang(&dir.0, &["check", "entry.wang", "--json"]);
        assert_eq!(check.status.code(), Some(1), "{source}: {check:?}");
        let json: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
        assert!(
            json["diagnostics"].as_array().unwrap().iter().any(|diag| {
                diag["code"] == code
                    && diag["message"].as_str().is_some_and(|value| value.contains(message))
            }),
            "{source}: {json}",
        );
    }
    fs::write(
        dir.0.join("entry.wang"),
        r#"
        fn end() {}
        fn schedule() { Task.AfterMs(0); }
        async fn observer(t: Task) {
            let ready = await t.Join();
            schedule();
        }
        fn main() {
            let t = Task.Launch(end);
            Task.LaunchResumable(observer, t);
            Task.LaunchFallible(schedule);
        }
        "#,
    )
    .unwrap();
    let check = wang(&dir.0, &["check", "entry.wang", "--json"]);
    assert!(!check.status.success(), "{check:?}");
    let json: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
    for code in ["E_TASK_RESUME_UNPROVEN", "E_TASK_FAILURE_UNPROVEN"] {
        assert!(json["diagnostics"].as_array().unwrap().iter().any(|d| {
            d["code"] == code
                && d["message"].as_str().is_some_and(|msg| msg.contains("builtin `Task.AfterMs`"))
        }), "{code}: {json}");
    }
}

#[test]
fn after_ms_unsupported_routes_reject_before_native_object_or_wasm_emission() {
    let dir = Scratch::new();
    fs::write(
        dir.0.join("entry.wang"),
        "fn main() { let due = Task.AfterMs(0); Assert(due.Join()); }",
    )
    .unwrap();
    for (args, message, output) in [
        (
            vec!["run", "entry.wang", "--watch"],
            "does not support hot reload",
            "not-built",
        ),
        (
            vec!["build", "entry.wang", "--target", "wasm", "-o", "web"],
            "unavailable for WebAssembly",
            "web",
        ),
        (
            vec!["build-bin", "entry.wang", "--target", "x86_64-unknown-linux-musl", "--no-plugins", "-o", "linux"],
            "requires the default self-linked Windows x64 MSVC backend",
            "linux/entry.o",
        ),
    ] {
        let got = wang(&dir.0, &args);
        assert!(!got.status.success(), "{args:?}: {got:?}");
        let text = String::from_utf8_lossy(&got.stderr);
        assert!(text.contains(message), "{args:?}: {text}");
        assert!(!dir.0.join(output).exists());
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    {
        let hosted = bounded(
            Command::new(env!("CARGO_BIN_EXE_wang"))
                .current_dir(&dir.0)
                .args(["build", "entry.wang", "--no-plugins", "-o", "hosted"])
                .env("WANG_AOT_CC", "1"),
        );
        assert!(!hosted.status.success(), "{hosted:?}");
        assert!(
            String::from_utf8_lossy(&hosted.stderr).contains("hosted and other targets are not supported"),
            "{hosted:?}"
        );
        assert!(!dir.0.join("hosted/entry.obj").exists());

        let plugins = wang(&dir.0, &["build", "entry.wang", "-o", "plugins"]);
        assert!(!plugins.status.success(), "{plugins:?}");
        assert!(String::from_utf8_lossy(&plugins.stderr).contains("pass --no-plugins"), "{plugins:?}");
        assert!(!dir.0.join("plugins/entry.obj").exists());
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn channel_select_pair_observes_both_channels_and_cancels_without_publishing_index() {
    verify_case(
        include_str!("support/ChannelSelectPair.wang"),
        b"-1\n10\n11\n1\n9\n0\n0\n0\n3\n0\n7\nselection scopes drained\n",
        b"",
    );
}

#[test]
fn channel_select_pair_refuses_wider_erased_or_noninteger_shapes() {
    let dir = Scratch::new();
    let prefix = "fn main() { let a: Channel<int32> = Channel.Create(1); let b: Channel<uint32> = Channel.Create(1); let f: Channel<float32> = Channel.Create(1);";
    for bad in [
        "Channel.Select([a]);",
        "Channel.Select([a, a, a]);",
        "let erased: any = [a, a]; Channel.Select(erased);",
        "let list: [Channel<int32>] = [a, a]; Channel.Select(list);",
        "Channel.Select([a, b]);",
        "Channel.Select([f, f]);",
        "Channel.Select([a, 2]);",
    ] {
        fs::write(dir.0.join("entry.wang"), format!("{prefix} {bad} }}")).unwrap();
        let res = wang(&dir.0, &["check", "entry.wang", "--json"]);
        assert_eq!(res.status.code(), Some(1), "{bad}: {res:?}");
        let json: serde_json::Value = serde_json::from_slice(&res.stdout).unwrap();
        assert!(json["diagnostics"].as_array().unwrap().iter().any(|d| d["code"] == "E_CHANNEL_SELECT_PAIR"), "{bad}: {json}");
    }
}

#[test]
fn channel_select_pair_unavailable_routes_fail_before_emitting_an_artifact() {
    let dir = Scratch::new();
    fs::write(dir.0.join("entry.wang"), "fn main() { let a: Channel<int32> = Channel.Create(1); Channel.Select([a, a]); }").unwrap();
    for (args, text, output) in [
        (vec!["run", "entry.wang", "--watch"], "does not support hot reload", "no-watch"),
        (vec!["build", "entry.wang", "--target", "wasm", "-o", "web"], "unavailable for WebAssembly", "web"),
        (vec!["build-bin", "entry.wang", "--no-plugins", "--target", "x86_64-unknown-linux-musl", "-o", "other"], "requires default self-linked Windows x64 MSVC", "other/entry.o"),
    ] {
        let r = wang(&dir.0, &args);
        assert!(!r.status.success(), "{args:?}: {r:?}");
        assert!(String::from_utf8_lossy(&r.stderr).contains(text), "{args:?}: {r:?}");
        assert!(!dir.0.join(output).exists());
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    {
        let r = bounded(
            Command::new(env!("CARGO_BIN_EXE_wang")).current_dir(&dir.0)
                .args(["build", "entry.wang", "--no-plugins", "-o", "hosted"])
                .env("WANG_AOT_CC", "1"),
        );
        assert!(!r.status.success(), "{r:?}");
        assert!(String::from_utf8_lossy(&r.stderr).contains("hosted and other targets are unsupported"), "{r:?}");
        assert!(!dir.0.join("hosted/entry.obj").exists());
    }
}
