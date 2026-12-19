use std::sync::Arc;

use wang_core::{driver::build_sources, CheckedProject, Host, Value, Vm};

#[derive(Default)]
struct EffectHost {
    published: Vec<i64>,
}

impl Host for EffectHost {
    fn print(&mut self, _text: &str) {}
    fn eprint(&mut self, _text: &str) {}
    fn now_ms(&mut self) -> i64 {
        0
    }

    fn call_extern(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        match (name, args) {
            ("publish_host", [Value::Int(value)]) => {
                self.published.push(*value);
                Ok(Value::Int(*value))
            }
            _ => Err(format!("unexpected host call {name}")),
        }
    }
}

fn checked(src: &str) -> Arc<CheckedProject> {
    build_sources("main.wang", &[("main.wang".into(), src.into())]).unwrap()
}

fn call(vm: &mut Vm<EffectHost>, name: &str) -> i64 {
    let Value::Int(value) = vm.run_function(0, name, Vec::new()).unwrap() else {
        panic!("expected int from {name}");
    };
    value
}

#[test]
fn rejected_candidate_never_publishes_a_host_effect_and_the_committed_entry_can() {
    let old = checked(
        r#"
hot var counter: int = 11;
fn advance() -> int { counter += 1; return counter; }
fn probe() -> int { return counter; }
"#,
    );
    let bad = build_sources(
        "main.wang",
        &[
            (
                "main.wang".into(),
                r#"
import "prepare.wang" as candidate;
hot var counter: int = 999;
fn stage() -> int {
    counter += 100;
    return candidate.prepare(counter);
}
let startup = stage();
fn probe() -> int { return -1; }
"#
                .into(),
            ),
            (
                "prepare.wang".into(),
                r#"
extern fn publish_host(value: int) -> int;
pub fn prepare(value: int) -> int {
    let sent = publish_host(value);
    Panic("candidate failure after a host callback");
    return sent;
}
"#
                .into(),
            ),
        ],
    )
    .unwrap();
    let good = checked(
        r#"
extern fn publish_host(value: int) -> int;
hot var counter: int = publish_host(999);
fn prepare(should_publish: bool) -> int {
    if (should_publish) { return publish_host(-1); }
    return 8;
}
let startup = prepare(false);
fn probe() -> int { return counter + startup; }
fn publish_after_commit() -> int { return publish_host(probe()); }
"#,
    );

    let mut vm = Vm::new(EffectHost::default());
    vm.load(old.clone(), false).unwrap();
    assert_eq!(call(&mut vm, "advance"), 12);
    for _ in 0..3 {
        let diagnostics = vm.load(bad.clone(), true).unwrap_err();
        assert!(Arc::ptr_eq(vm.project().unwrap(), &old));
        assert_eq!(vm.reload_count, 0);
        assert_eq!(call(&mut vm, "probe"), 12);
        assert!(
            vm.host().published.is_empty(),
            "rejected generation published externally: {:?}",
            vm.host().published
        );
        let diagnostic = &diagnostics[0];
        assert_eq!(
            diagnostic.code.as_deref(),
            Some("E_HOT_RELOAD_UNCOMMITTED_HOST_CALL")
        );
        let file = diagnostic.file.as_ref().unwrap();
        assert!(file.path.ends_with("prepare.wang"), "{diagnostic:?}");
        let line = file.line_col(diagnostic.span.unwrap().start).0;
        assert!(
            file.line_text(line).contains("extern fn publish_host"),
            "{diagnostic:?}"
        );
        assert!(
            diagnostic.message.contains("startup") && diagnostic.message.contains("publish_host"),
            "{diagnostic:?}"
        );
    }

    vm.load(good.clone(), true).unwrap();
    assert_eq!(vm.reload_count, 1);
    assert!(Arc::ptr_eq(vm.project().unwrap(), &good));
    assert_eq!(call(&mut vm, "probe"), 20);
    assert!(vm.host().published.is_empty()); // untaken path and preserved hot initializer
    assert_eq!(call(&mut vm, "publish_after_commit"), 20);
    assert_eq!(vm.host().published, [20]);
}

#[test]
fn ordinary_cold_load_and_first_preserving_load_keep_existing_host_bindings() {
    let project = checked(
        r#"
extern fn publish_host(value: int) -> int;
let published = publish_host(31);
fn probe() -> int { return published; }
"#,
    );
    let mut vm = Vm::new(EffectHost::default());
    vm.load(project.clone(), true).unwrap();
    assert_eq!(vm.reload_count, 0);
    assert_eq!(call(&mut vm, "probe"), 31);
    assert_eq!(vm.host().published, [31]);

    vm.load(project, false).unwrap();
    assert_eq!(vm.reload_count, 1);
    assert_eq!(call(&mut vm, "probe"), 31);
    assert_eq!(vm.host().published, [31, 31]);
}

#[cfg(not(target_arch = "wasm32"))]
mod staged_io {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};
    use wang_core::BufferHost;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("wang-hot-{}-{stamp}-{seq}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            let own = Self(dir.join("state.txt"));
            fs::write(&own.0, "original").unwrap();
            own
        }

        fn source(&self, src: &str) -> Arc<CheckedProject> {
            let path = self.0.to_str().unwrap();
            assert!(!path.contains("\"#"));
            checked(&src.replace("FILE_PATH", &format!("r#\"{path}\"#")))
        }

        fn read(&self) -> String {
            fs::read_to_string(&self.0).unwrap()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
            let _ = fs::remove_dir(self.0.parent().unwrap());
        }
    }

    #[test]
    fn rejected_source_write_keeps_file_policy_and_live_state_then_commit_can_write() {
        let file = Scratch::new();
        let old = checked(
            r#"
hot var visits: int = 7;
fn main() { visits += 1; Io.Println(visits); }
"#,
        );
        let bad = file.source(
            r#"
hot var visits: int = 900;
fn stage() -> int {
    visits += 100;
    Fs.WriteString(FILE_PATH, "staged");
    return visits;
}
let startup = stage();
fn main() {}
"#,
        );
        let broad = ["Fs".to_string(), "Io".to_string()].into();
        let mut vm = Vm::new(BufferHost::new());
        vm.set_allowed_modules(Some(&broad));
        vm.load(old.clone(), false).unwrap();
        let slot = vm.reload_slot();
        Vm::<BufferHost>::publish_source_reload(&slot, bad, Some(["Fs".to_string()].into()));
        assert_eq!(vm.run().unwrap(), 0);
        let diagnostic = vm.host().take_err();
        assert!(diagnostic.contains("E_HOT_RELOAD_UNCOMMITTED_IO"), "{diagnostic}");
        assert!(diagnostic.contains("Fs.WriteString") && diagnostic.contains("startup"));
        assert_eq!(file.read(), "original");
        assert_eq!(vm.host().take_out(), "8\n");
        assert!(Arc::ptr_eq(vm.project().unwrap(), &old));
        assert_eq!(vm.reload_count, 0);

        // If the rejected candidate had kept its narrower policy, restoring
        // the original set would now fail as a policy widening.
        let good = file.source(
            r#"
fn stage(write: bool) -> int {
    if (write) { Fs.WriteString(FILE_PATH, "skipped"); }
    return 999;
}
hot var visits: int = stage(true);
let skipped = stage(false);
let prior = Fs.ReadToString(FILE_PATH);
fn main() {
    Io.Println(prior);
    Io.Println(visits);
    Fs.WriteString(FILE_PATH, "committed");
}
"#,
        );
        Vm::<BufferHost>::publish_source_reload(&slot, good.clone(), Some(broad));
        assert_eq!(vm.run().unwrap(), 0);
        assert_eq!(vm.host().take_err(), "");
        assert_eq!(vm.host().take_out(), "original\n8\n");
        assert_eq!(file.read(), "committed");
        assert!(Arc::ptr_eq(vm.project().unwrap(), &good));
        assert_eq!(vm.reload_count, 1);
    }

    #[test]
    fn actual_package_operation_has_a_span_but_an_argument_error_wins() {
        let file = Scratch::new();
        let old = checked("fn probe() -> int { return 11; }");
        let mut vm = Vm::new(EffectHost::default());
        vm.load(old.clone(), false).unwrap();
        let alias = file.source(
            r#"
import fs as storage;
fn prepare() -> int {
    storage.write_text(FILE_PATH, "staged");
    return 3;
}
let startup = prepare();
"#,
        );
        let diagnostics = vm.load(alias, true).unwrap_err();
        let diag = &diagnostics[0];
        assert_eq!(diag.code.as_deref(), Some("E_HOT_RELOAD_UNCOMMITTED_IO"));
        assert!(diag.message.contains("Sys.FsWriteText") && diag.message.contains("startup"));
        let source = diag.file.as_ref().unwrap();
        assert!(source.path.ends_with("fs"), "{diag:?}");
        let line = source.line_col(diag.span.unwrap().start).0;
        assert!(source.line_text(line).contains("Sys.FsWriteText("));

        let arg_error = checked(
            r#"
fn first() -> string { Panic("first operand"); return ""; }
fn second() -> string { Panic("second operand"); return ""; }
fn prepare() -> int { Fs.WriteString(first(), second()); return 0; }
let startup = prepare();
"#,
        );
        let diagnostics = vm.load(arg_error, true).unwrap_err();
        assert!(diagnostics[0].message.contains("first operand"), "{diagnostics:?}");
        assert_ne!(diagnostics[0].code.as_deref(), Some("E_HOT_RELOAD_UNCOMMITTED_IO"));
        assert_eq!(file.read(), "original");
        assert!(Arc::ptr_eq(vm.project().unwrap(), &old));
        assert_eq!(vm.reload_count, 0);
        assert_eq!(call(&mut vm, "probe"), 11);

        // A normal module with the same spelling is not a builtin.
        let library = build_sources(
            "main.wang",
            &[
                ("main.wang".into(), r#"
import "local.wang" as Fs;
let value = Fs.WriteString("a", "b");
fn probe() -> int { return value; }
"#.into()),
                ("local.wang".into(), "pub fn WriteString(a: string, b: string) -> int { return 42; }".into()),
            ],
        ).unwrap();
        vm.load(library, true).unwrap();
        assert_eq!(call(&mut vm, "probe"), 42);
    }

    #[test]
    fn initial_preserving_and_explicit_cold_load_can_initialize_files() {
        let file = Scratch::new();
        let mut vm = Vm::new(EffectHost::default());
        let source = r#"
fn prepare() -> int { Fs.WriteString(FILE_PATH, "initialized"); return 30; }
let startup = prepare();
fn probe() -> int { return startup; }
"#;
        for preserve in [true, false] {
            fs::write(&file.0, "original").unwrap();
            vm.load(file.source(source), preserve).unwrap();
            assert_eq!(file.read(), "initialized");
            assert_eq!(call(&mut vm, "probe"), 30);
        }
        assert_eq!(vm.reload_count, 1);
    }
}
