//! Authored source bridge tests only; no emitter, real runtime or linker.
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use wang_core::ast::{ExprKind, Stmt};
use wang_core::driver::{self, build_freestanding_win64_deadline_fixture};
use wang_core::manifest::Project;
use wang_core::source::Diagnostic;

pub(super) const SOURCE: &str = r#"async fn echo(n: int32) -> int32 {
    let deadline: Task = Task.AfterMs(n);
    let ready: bool = await deadline.Join();
    Assert(ready);
    return n;
}
fn main() {
    let task: Task<int32> = Task.Launch(echo, 7);
    let result: int32 = await task;
    Io.Println(result);
}
"#;

pub(super) struct Fixture {
    pub(super) root: PathBuf,
    pub(super) source: PathBuf,
}

impl Fixture {
    pub(super) fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "wang-native-deadline-source-{}-{}", std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir(&root).unwrap();
        let fixture = Self { source: root.join("main.wang"), root };
        std::fs::File::create_new(fixture.root.join("wang.toml")).unwrap()
            .write_all(b"[package]\nname = \"deadline-proof\"\nentry = \"main.wang\"\n").unwrap();
        std::fs::File::create_new(&fixture.source).unwrap().write_all(SOURCE.as_bytes()).unwrap();
        fixture
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.source);
        let _ = std::fs::remove_file(self.root.join("wang.toml"));
        let _ = std::fs::remove_dir(&self.root);
    }
}

fn require_error<T>(outcome: Result<T, Vec<Diagnostic>>, code: &str, message: &str) {
    let Err(diagnostics) = outcome else { panic!("unexpected fixture admission") };
    assert!(diagnostics.iter().any(|d| d.code.as_deref() == Some(code) && d.message == message),
        "expected {code}: {message}; actual {diagnostics:?}");
}

#[test]
fn authored_deadline_fixture_owns_the_exact_checked_build_and_sites() {
    let fixture = Fixture::new();
    let sealed = build_freestanding_win64_deadline_fixture(&fixture.source).unwrap();
    let (build, proof) = sealed.checked();
    let p = &build.program;
    assert_eq!(p.main_key().as_deref(), Some(proof.owner_entry));
    assert_eq!(proof.worker, "m0::echo");
    let root = &p.functions[proof.owner_entry].body.as_ref().unwrap().stmts;
    let [Stmt::Let { init: launch, .. }, Stmt::Let { init: wait, .. }, Stmt::Expr(_)] =
        root.as_slice() else { panic!("root shape") };
    let launch_plan = p.typed_task_launch(launch).unwrap();
    let await_plan = p.typed_task_await(wait).unwrap();
    let ExprKind::Call { args, .. } = &launch.kind else { panic!("launch shape") };
    assert_eq!((proof.launch, proof.capture, proof.target, proof.root_await),
        (launch_plan.site, launch_plan.capture, args[0].id, await_plan.site));
    assert_eq!(await_plan.launch, proof.launch);
    let worker = &p.functions[proof.worker].body.as_ref().unwrap().stmts;
    let [Stmt::Let { init: producer, .. }, Stmt::Let { init: pending, .. },
         Stmt::Expr(assertion), Stmt::Return { value: Some(returned), .. }] =
        worker.as_slice() else { panic!("worker shape") };
    let ExprKind::Call { args: duration, .. } = &producer.kind else { panic!("producer shape") };
    let ExprKind::Await(join) = &pending.kind else { panic!("await shape") };
    let ExprKind::Call { callee, .. } = &join.kind else { panic!("join shape") };
    let ExprKind::Field { base: receiver, .. } = &callee.kind else { panic!("receiver shape") };
    let ExprKind::Call { args: condition, .. } = &assertion.kind else { panic!("assertion shape") };
    assert_eq!([proof.producer, proof.duration, proof.worker_await, proof.join, proof.receiver,
                proof.assertion, proof.condition, proof.returned],
               [producer.id, duration[0].id, pending.id, join.id, receiver.id,
                assertion.id, condition[0].id, returned.id]);

    // The model cannot be supplied again from the path or replaced after the
    // seal; a fresh check sees the new source and does not earn a grant.
    std::fs::write(&fixture.source, SOURCE.replace("AfterMs(n)", "AfterMs(0)")).unwrap();
    require_error(build_freestanding_win64_deadline_fixture(&fixture.source),
        "E_TYPED_TASK_LEAF",
        "typed worker must return a bounded pure int32 expression over its parameter, optionally after Assert(false)");
    let (same, same_proof) = sealed.checked();
    assert!(std::ptr::eq(same, build));
    assert_eq!(same_proof.producer, proof.producer);
    assert_eq!(same.program.modules[p.entry].source.text.as_str(), SOURCE);
}

#[test]
fn authored_deadline_fixture_does_not_change_normal_checker_routes() {
    let fixture = Fixture::new();
    let project = Project::discover(&fixture.source).unwrap();
    let leaf_refusal =
        "typed worker must return a bounded pure int32 expression over its parameter, optionally after Assert(false)";
    require_error(driver::build_fresh_cli_source(&project, None), "E_TYPED_TASK_LEAF", leaf_refusal);
    require_error(driver::build_freestanding_win64_source(&fixture.source, None),
        "E_TYPED_TASK_LEAF", leaf_refusal);
    require_error(driver::build_native_source(&fixture.source, None),
        "E_TYPED_TASK_EXECUTOR", "typed tasks require the checked one-shot source VM");
    require_error(build_freestanding_win64_deadline_fixture(&fixture.root),
        "E_TYPED_TASK_EXECUTOR", "typed deadline fixture requires an explicit Win64 MSVC self-link source file");

    // A normal pure worker stays admitted by the old native gate but must not
    // mint the new deadline token, even when the feature is present.
    let pure = SOURCE.replace(
        "    let deadline: Task = Task.AfterMs(n);\n    let ready: bool = await deadline.Join();\n    Assert(ready);\n",
        "",
    );
    std::fs::write(&fixture.source, pure).unwrap();
    assert!(driver::build_freestanding_win64_source(&fixture.source, None).is_ok());
    require_error(build_freestanding_win64_deadline_fixture(&fixture.source),
        "E_TYPED_TASK_LEAF", "typed deadline fixture requires the exact checked continuation");
}

#[test]
fn authored_deadline_emits_real_coff_turns_main_and_only_private_relocations() {
    use crate::typed_deadline_fixture_emit::emit;

    let fixture = Fixture::new();
    let positive = build_freestanding_win64_deadline_fixture(&fixture.source).unwrap();
    let success = emit(&positive).expect("actual authored positive object");
    crate::linker::validate_authored_deadline_object(&success).unwrap();

    std::fs::write(&fixture.source, SOURCE.replace("Task.Launch(echo, 7)", "Task.Launch(echo, -1)"))
        .unwrap();
    let negative = build_freestanding_win64_deadline_fixture(&fixture.source).unwrap();
    let failure = emit(&negative).expect("range failure is a runtime worker outcome");
    crate::linker::validate_authored_deadline_object(&failure).unwrap();
    assert_ne!(success.bytes(), failure.bytes(), "authored capture must affect emitted code");

    std::fs::write(&fixture.source, SOURCE.replace("Io.Println(result)", "Io.Println(999)"))
        .unwrap();
    let valid_worker = build_freestanding_win64_deadline_fixture(&fixture.source).unwrap();
    let refusal = emit(&valid_worker).err().expect("different root tail is not a private fixture");
    assert!(refusal.starts_with("E_TYPED_TASK_CONTEXT:"), "{refusal}");
}

#[test]
fn authored_production_deadline_role_rejects_fixture_code_and_normal_stock() {
    use crate::typed_deadline_fixture_emit::{emit, emit_for_role, ObjectRole};
    use sha2::{Digest, Sha256};

    let fixture = Fixture::new();
    let source = build_freestanding_win64_deadline_fixture(&fixture.source).unwrap();
    let old = emit(&source).unwrap();
    let new = emit_for_role(&source, ObjectRole::Production).unwrap();
    assert_ne!(old.bytes(), new.bytes());
    assert!(crate::linker::validate_authored_deadline_object(&new)
        .unwrap_err().contains("different object role"));

    // A normal, genuine macro-off FS asset does not acquire a role by being
    // correctly hashed. Empty stack here is not a qualification: defer stack
    // parsing until after the runtime denial, without output or fake C code.
    let stock = include_bytes!("../assets/runtime-fs-x64-windows.obj");
    let fs_sha: [u8; 32] = Sha256::digest(stock).into();
    let unused = b"";
    let unused_sha: [u8; 32] = Sha256::digest(unused).into();
    let validate = |obj| crate::linker::validate_production_deadline_objects(
        obj, stock, &fs_sha, unused, &unused_sha,
    );
    assert!(validate(&old).unwrap_err().contains("different object role"));
    let refused = validate(&new).unwrap_err();
    assert!(refused.contains("missing wang_typed_deadline_win64_mainCRTStartup"), "{refused}");
}

fn pinned_sha(sha_var: &str) -> [u8; 32] {
    let hex = std::env::var(sha_var).expect("approved measured SHA-256");
    assert!(hex.len() == 64 && hex.as_bytes().iter().all(u8::is_ascii_hexdigit));
    let mut expected = [0; 32];
    for (index, bytes) in expected.iter_mut().enumerate() {
        *bytes = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).unwrap();
    }
    expected
}

fn pinned_input(path_var: &str, sha_var: &str) -> (Vec<u8>, [u8; 32]) {
    let path = PathBuf::from(std::env::var_os(path_var).expect("approved exact physical input path"));
    assert!(path.is_absolute() && path.is_file(), "input role must be an existing absolute file");
    let expected = pinned_sha(sha_var);
    (std::fs::read(path).unwrap(), expected)
}

const REPARSE_POINT: u32 = 0x400;

fn production_directory(path: &std::path::Path) -> PathBuf {
    use std::os::windows::fs::MetadataExt;

    assert!(path.is_absolute() && !path.components().any(|part| {
        matches!(part, std::path::Component::ParentDir | std::path::Component::CurDir)
    }), "supply an exact absolute private directory");
    for ancestor in path.ancestors() {
        let meta = std::fs::symlink_metadata(ancestor).unwrap();
        assert!(meta.is_dir() && meta.file_attributes() & REPARSE_POINT == 0,
            "qualification directory must stay inside its physical path");
    }
    std::fs::canonicalize(path).unwrap()
}

fn production_input(
    scratch: &std::path::Path, name: &str, sha_var: &str, max: u64,
) -> (Vec<u8>, [u8; 32]) {
    use std::io::Read;
    use std::os::windows::fs::MetadataExt;

    let scratch = production_directory(scratch);
    let path = scratch.join(name);
    let meta = std::fs::symlink_metadata(&path).unwrap();
    assert!(meta.is_file() && meta.file_attributes() & REPARSE_POINT == 0,
        "expected the exact regular object role: {name}");
    let physical = std::fs::canonicalize(&path).unwrap();
    assert_eq!(physical, scratch.join(name), "object role escaped its approved scratch directory");
    let file = std::fs::File::open(&physical).unwrap();
    let len = file.metadata().unwrap().len();
    assert!((1..=max).contains(&len), "object role size is outside its bound: {name}");
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(max + 1).read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes.len() as u64, len, "object role changed while opening: {name}");
    (bytes, pinned_sha(sha_var))
}

#[test]
#[ignore = "requires separately measured exact production runtime and x64 stack COFF; no link"]
fn authored_production_deadline_validates_measured_runtime_and_stack_without_linking() {
    use crate::typed_deadline_fixture_emit::{emit_for_role, ObjectRole};
    use sha2::{Digest, Sha256};

    let scratch = PathBuf::from(std::env::var_os("WANG_WIN64_DEADLINE_PRODUCTION_INPUT_DIR")
        .expect("owner-approved exact private object directory"));
    let (runtime, runtime_sha) = production_input(
        &scratch, "runtime-deadline-fs-x64-windows.obj", "WANG_WIN64_DEADLINE_PRODUCTION_FS_SHA256",
        8 * 1024 * 1024,
    );
    let (stack, stack_sha) = production_input(
        &scratch, "runtime-deadline-chkstk-x64-windows.obj", "WANG_WIN64_DEADLINE_PRODUCTION_STACK_SHA256",
        64 * 1024,
    );
    let fixture = Fixture::new();
    let source = build_freestanding_win64_deadline_fixture(&fixture.source).unwrap();
    let authored = emit_for_role(&source, ObjectRole::Production).unwrap();
    crate::linker::validate_production_deadline_objects(&authored, &runtime, &runtime_sha, &stack, &stack_sha)
        .expect("three authenticated, disjoint authored deadline object roles");
    println!("validated production deadline runtime {:x}; stack {:x}; authored {:x}; no link",
        Sha256::digest(&runtime), Sha256::digest(&stack), Sha256::digest(authored.bytes()));
}

fn assert_linked_authored_deadline_image(
    bytes: &[u8], evidence: &crate::linker::DeadlineLinkedEvidence,
) -> u64 {
    crate::linker::verify_deadline_linked_image(bytes, evidence).expect("exact physical deadline PE proof")
}

#[test]
#[ignore = "requires measured production FS and stack roles and a fresh owned output parent; link only"]
fn authored_production_deadline_links_measured_roles_without_running() {
    use crate::typed_deadline_fixture_emit::{emit_for_role, ObjectRole, PRINT};
    use sha2::{Digest, Sha256};

    let scratch = PathBuf::from(std::env::var_os("WANG_WIN64_DEADLINE_PRODUCTION_INPUT_DIR")
        .expect("owner-approved exact private object directory"));
    let parent = PathBuf::from(std::env::var_os("WANG_WIN64_DEADLINE_PRODUCTION_LINK_PARENT")
        .expect("owner-approved private parent for fresh outputs"));
    let input = production_directory(&scratch);
    let parent = production_directory(&parent);
    assert!(!parent.starts_with(&input) && !input.starts_with(&parent),
        "input and output directory trees must be physically disjoint");
    let output = parent.join("linked-production-authored-deadline");
    assert!(!output.exists(), "never reuse an actual link attempt's output");

    let (runtime, runtime_sha) = production_input(
        &input, "runtime-deadline-fs-x64-windows.obj", "WANG_WIN64_DEADLINE_PRODUCTION_FS_SHA256",
        8 * 1024 * 1024,
    );
    let (stack, stack_sha) = production_input(
        &input, "runtime-deadline-chkstk-x64-windows.obj", "WANG_WIN64_DEADLINE_PRODUCTION_STACK_SHA256",
        64 * 1024,
    );
    let role = ObjectRole::Production;
    let mut cases = Vec::new();
    for (label, n) in [("n7", 7), ("n0", 0), ("nminus1", -1)] {
        let fixture = Fixture::new();
        let source = SOURCE.replace("Task.Launch(echo, 7)", &format!("Task.Launch(echo, {n})"));
        std::fs::write(&fixture.source, &source).unwrap();
        let sealed = build_freestanding_win64_deadline_fixture(&fixture.source).unwrap();
        let authored = emit_for_role(&sealed, role).unwrap();
        crate::linker::validate_production_deadline_objects(
            &authored, &runtime, &runtime_sha, &stack, &stack_sha,
        ).unwrap();
        cases.push((label, source, authored));
    }
    for (i, (_, _, left)) in cases.iter().enumerate() {
        for (_, _, right) in &cases[i + 1..] {
            assert_ne!(left.bytes(), right.bytes(), "different capture must change actual emitted COFF");
        }
    }

    // All authored shapes and measured input roles were proven before there
    // were any corpus outputs. The existing linker writes only in this newly
    // reserved tree; no existing output or stock artifact can be replaced.
    std::fs::create_dir(&output).unwrap();
    assert_eq!(production_directory(&output), output);
    let production = role.symbols();
    let legacy = ObjectRole::Fixture.symbols();
    for (label, source, authored) in cases {
        let case = output.join(label);
        std::fs::create_dir(&case).unwrap();
        assert_eq!(production_directory(&case), case);
        let pe = case.join("authored.exe");
        let (live, evidence) = crate::linker::link_production_deadline_object(
            &authored, &runtime, &runtime_sha, &stack, &stack_sha, &pe,
        ).unwrap();
        for name in [production.start, production.enter, production.submit, production.observe,
            production.fail, PRINT] {
            assert!(live.kept_entries.contains(name), "missing live production role {name}");
        }
        for name in [legacy.start, legacy.enter, legacy.submit, legacy.observe, legacy.fail,
            "wang_typed_mainCRTStartup", "wang_task_join",
            "wang_task_spawn_resumable"] {
            assert!(!live.kept_entries.contains(name), "legacy/fixture role reachable: {name}");
        }
        {
            use std::io::Read;
            const PE_MAX: u64 = 2 * 1024 * 1024;
            let image = std::fs::File::open(&pe).unwrap();
            let len = image.metadata().unwrap().len();
            assert!((1..=PE_MAX).contains(&len));
            let mut bytes = Vec::with_capacity(len as usize);
            image.take(PE_MAX + 1).read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes.len() as u64, len);
            let entry_rva = assert_linked_authored_deadline_image(&bytes, &evidence);
            std::fs::File::create_new(case.join("authored.obj")).unwrap()
                .write_all(authored.bytes()).unwrap();
            println!("production-deadline-link-only/1 case={label} source={:x} runtime={:x} stack={:x} authored={:x} pe={:x} entry_rva={entry_rva:x}",
                Sha256::digest(source.as_bytes()), Sha256::digest(&runtime), Sha256::digest(&stack),
                Sha256::digest(authored.bytes()), Sha256::digest(&bytes));
        }
    }
}

// Actual linking is explicitly gated and gets its measured C/assembler
// records from the validating owner. This selector never launches a PE.
#[test]
#[ignore = "requires separately qualified private C and stack producer receipts"]
fn authored_deadline_links_only_measured_native_runtime_and_stack_roles() {
    use crate::typed_deadline_fixture_emit::emit;
    use sha2::{Digest, Sha256};

    let output = PathBuf::from(std::env::var_os("WANG_PRIVATE_DEADLINE_LINK_OUTPUT")
        .expect("approved distinct output directory"));
    assert!(output.is_absolute() && !output.exists(), "link output must be a new isolated directory");
    let (fs, fs_sha) = pinned_input("WANG_PRIVATE_DEADLINE_FS_COFF", "WANG_PRIVATE_DEADLINE_FS_SHA256");
    let (stack, stack_sha) = pinned_input("WANG_PRIVATE_DEADLINE_STACK_COFF", "WANG_PRIVATE_DEADLINE_STACK_SHA256");
    assert_eq!(<[u8; 32]>::from(Sha256::digest(&fs)), fs_sha);
    assert_eq!(<[u8; 32]>::from(Sha256::digest(&stack)), stack_sha);
    let fixture = Fixture::new();
    let ok = emit(&build_freestanding_win64_deadline_fixture(&fixture.source).unwrap()).unwrap();
    std::fs::write(&fixture.source, SOURCE.replace("Task.Launch(echo, 7)", "Task.Launch(echo, -1)"))
        .unwrap();
    let denied = emit(&build_freestanding_win64_deadline_fixture(&fixture.source).unwrap()).unwrap();
    assert_ne!(ok.bytes(), denied.bytes());
    crate::linker::validate_authored_deadline_object(&ok).unwrap();
    crate::linker::validate_authored_deadline_object(&denied).unwrap();

    std::fs::create_dir(&output).unwrap();
    for (name, code) in [("authored_success", ok), ("authored_invalid_range", denied)] {
        let obj = output.join(format!("{name}.obj"));
        let exe = output.join(format!("{name}.exe"));
        crate::linker::link_authored_deadline_object(&code, &fs, &fs_sha, &stack, &stack_sha, &exe)
            .unwrap();
        std::fs::File::create_new(&obj).unwrap().write_all(code.bytes()).unwrap();
    }
}

#[test]
#[ignore = "requires independently measured native expiry FS and stack COFF, link only"]
fn authored_deadline_expiry_links_measured_private_roles_without_running() {
    use crate::typed_deadline_fixture_emit::{emit_for_role, ObjectRole};
    use sha2::{Digest, Sha256};

    const SOURCE: &str = include_str!("../../../tests/fixtures/PrivateAuthoredDeadlineExpiry.wang");
    let input = PathBuf::from(std::env::var_os("WANG_PRIVATE_DEADLINE_EXPIRY_INPUT_DIR")
        .expect("owner-approved exact expiry input directory"));
    let parent = PathBuf::from(std::env::var_os("WANG_PRIVATE_DEADLINE_EXPIRY_OUTPUT_PARENT")
        .expect("owner-approved exact isolated output parent"));
    fn canonical_dir(path: &std::path::Path) -> PathBuf {
        use std::os::windows::fs::MetadataExt;
        assert!(path.is_absolute() && !path.components().any(|x| {
            matches!(x, std::path::Component::CurDir | std::path::Component::ParentDir)
        }), "require exact absolute physical directory");
        for part in path.ancestors() {
            let m = std::fs::symlink_metadata(part).unwrap();
            assert!(m.is_dir() && m.file_attributes() & 0x400 == 0, "reparse path");
        }
        std::fs::canonicalize(path).unwrap()
    }
    let input = canonical_dir(&input);
    let parent = canonical_dir(&parent);
    assert!(!parent.starts_with(&input) && !input.starts_with(&parent), "disjoint input and output roles");
    let output = parent.join("linked-native-authored-expiry-fixture");
    assert!(!output.exists(), "never replace a previous actual link");
    let (runtime, runtime_sha) = production_input(
        &input, "runtime-expiry-fs-x64-windows.obj", "WANG_PRIVATE_DEADLINE_EXPIRY_FS_SHA256",
        8 * 1024 * 1024,
    );
    let (stack, stack_sha) = production_input(
        &input, "runtime-expiry-chkstk-x64-windows.obj", "WANG_PRIVATE_DEADLINE_EXPIRY_STACK_SHA256",
        64 * 1024,
    );
    let fixture = Fixture::new();
    let ordinary = build_freestanding_win64_deadline_fixture(&fixture.source).unwrap();
    assert!(emit_for_role(&ordinary, ObjectRole::ExpiryFixture).is_err(),
        "normal capture must not acquire the private expiry role");
    std::fs::write(&fixture.source, SOURCE).unwrap();
    let sealed = build_freestanding_win64_deadline_fixture(&fixture.source).unwrap();
    let authored = emit_for_role(&sealed, ObjectRole::ExpiryFixture).unwrap();
    assert!(crate::linker::validate_authored_deadline_object(&authored).is_err());
    assert!(crate::linker::validate_production_deadline_objects(
        &authored, &runtime, &runtime_sha, &stack, &stack_sha,
    ).unwrap_err().contains("different object role"));
    let production = emit_for_role(&ordinary, ObjectRole::Production).unwrap();
    let legacy = emit_for_role(&ordinary, ObjectRole::Fixture).unwrap();
    let legacy_sha: [u8; 32] = Sha256::digest(legacy.bytes()).into();
    let foreign_legacy = crate::linker::validate_production_deadline_objects(
        &production, legacy.bytes(), &legacy_sha, &stack, &stack_sha,
    ).unwrap_err();
    assert!(foreign_legacy.starts_with("foreign authored deadline role symbol: ")
        && foreign_legacy.contains("wang_private_deadline_fixture_"), "{foreign_legacy}");
    let wrong_runtime = crate::linker::validate_production_deadline_objects(
        &production, &runtime, &runtime_sha, &stack, &stack_sha,
    ).unwrap_err();
    assert!(wrong_runtime.starts_with("foreign authored deadline role symbol: ")
        && wrong_runtime.contains("wang_typed_deadline_expiry_fixture_"), "{wrong_runtime}");
    crate::linker::validate_expiry_deadline_objects(
        &authored, &runtime, &runtime_sha, &stack, &stack_sha,
    ).unwrap();

    std::fs::create_dir(&output).unwrap();
    assert_eq!(canonical_dir(&output), output);
    let image = output.join("authored-expiry.exe");
    let (live, evidence) = crate::linker::link_expiry_deadline_object(
        &authored, &runtime, &runtime_sha, &stack, &stack_sha, &image,
    ).unwrap();
    let expiry = ObjectRole::ExpiryFixture.symbols();
    for expected in [expiry.start, expiry.enter, expiry.submit, expiry.observe, expiry.fail] {
        assert!(live.kept_entries.contains(expected), "missing live private C role {expected}");
    }
    // Runtime-only kept_entries does not list authored PCs. Check their
    // physical ranges/targets again after reading the finished PE.
    use std::io::Read;
    const PE_MAX: u64 = 2 * 1024 * 1024;
    let file = std::fs::File::open(&image).unwrap();
    let len = file.metadata().unwrap().len();
    assert!((1..=PE_MAX).contains(&len));
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(PE_MAX + 1).read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes.len() as u64, len);
    let entry_rva = assert_linked_authored_deadline_image(&bytes, &evidence);
    std::fs::File::create_new(output.join("authored-expiry.obj")).unwrap()
        .write_all(authored.bytes()).unwrap();
    println!("authored-deadline-expiry-link-only/1 source={:x} runtime={:x} stack={:x} authored={:x} pe={:x} entry_rva={entry_rva:x}",
        Sha256::digest(SOURCE.as_bytes()), Sha256::digest(&runtime), Sha256::digest(&stack),
        Sha256::digest(authored.bytes()), Sha256::digest(&bytes));
}
