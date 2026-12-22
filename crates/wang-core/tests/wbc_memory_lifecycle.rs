//! WBC memory/lifecycle invariants: explicit handle release, hot-state
//! preservation across generation reload, and no-GC language surface.

use std::cell::RefCell;
use std::rc::Rc;

use wang_core::driver::{build_sources, Build};
use wang_core::hybrid::build::build_wbc_executable;
use wang_core::hybrid::bytecode::Value as BcValue;
use wang_core::hybrid::vm::HybridRegistry;
use wang_core::wanglib::ArchiveTarget;
use wang_core::Value;

fn build_wbc(source: &str) -> Vec<u8> {
    let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let build = Build::from_checked(project, ".".into(), "lifecycle", "0.0.0");
    let (_image, bytes, report) = build_wbc_executable(&build, ArchiveTarget::Server).unwrap();
    assert!(report.aot_only.is_empty(), "unexpected aot_only: {:?}", report.aot_only);
    bytes
}

fn export_ending(registry: &HybridRegistry, suffix: &str) -> String {
    registry
        .export_names()
        .into_iter()
        .find(|name| name.ends_with(suffix))
        .unwrap_or_else(|| panic!("missing export {suffix}: {:?}", registry.export_names()))
}

#[test]
fn explicit_handle_release_drops_host_object_and_rejects_stale_generation() {
    let mut registry = HybridRegistry::new();
    let list = Rc::new(RefCell::new(vec![Value::Int(7)]));
    let weak = Rc::downgrade(&list);
    let handle = registry.register_handle(Value::List(list.clone()));
    drop(list);

    assert_eq!(weak.strong_count(), 1, "handle slot owns the only strong ref");
    assert!(registry.resolve_handle(handle).is_some());
    assert!(registry.release_handle(handle), "live handle must release");
    assert!(weak.upgrade().is_none(), "released handle must drop the host object");
    assert!(registry.resolve_handle(handle).is_none());

    let reused = registry.register_handle(Value::Int(2));
    assert_ne!(handle, reused, "slot reuse must bump the handle generation");
    assert!(!registry.release_handle(handle), "stale handle must not release reused slot");
    assert!(registry.resolve_handle(reused).is_some());
    assert_eq!(registry.handle_count(), 1);
    assert!(registry.release_handle(reused));
    assert_eq!(registry.handle_count(), 0);

    let pinned = registry.register_handle(Value::Int(9));
    let temporary = registry
        .handles_mut()
        .insert(Value::Int(10), wang_core::hybrid::abi::TypeHandle(0));
    assert_eq!(registry.release_handles_unreferenced(&[pinned, temporary]), 1);
    assert!(registry.resolve_handle(pinned).is_some());
    assert!(registry.resolve_handle(temporary).is_none());
    assert!(registry.release_handle(pinned));
    assert_eq!(registry.handle_count(), 0);
}

#[test]
fn wbc_reload_preserves_hot_state_and_corrupt_candidate_keeps_current_generation() {
    let first = build_wbc(
        "hot var total: int = 0;\n\
pub fn bump() -> int { total += 1; return total; }\n\
fn main() {}\n",
    );
    let mut registry = HybridRegistry::new();
    let loaded = registry.load(&first).unwrap();
    let bump = export_ending(&registry, ".bump");
    assert_eq!(registry.call_export(&bump, &[]).unwrap(), BcValue::I64(1));
    assert_eq!(registry.call_export(&bump, &[]).unwrap(), BcValue::I64(2));

    let second = build_wbc(
        "hot var total: int = 0;\n\
pub fn bump() -> int { total += 10; return total; }\n\
fn main() {}\n",
    );
    let reloaded = registry.load(&second).unwrap();
    assert_eq!(reloaded.image_id, loaded.image_id);
    assert!(reloaded.rebound > 0);
    assert_eq!(registry.call_export(&bump, &[]).unwrap(), BcValue::I64(12));

    let mut corrupt = second.clone();
    let last = corrupt.len() - 1;
    corrupt[last] ^= 0xFF;
    assert!(registry.load(&corrupt).is_err(), "corrupt candidate must be rejected");
    assert_eq!(
        registry.call_export(&bump, &[]).unwrap(),
        BcValue::I64(22),
        "failed candidate must leave the current generation serving"
    );
    assert_eq!(registry.archived_count(), 1);
}

#[test]
fn vm_boundary_calls_do_not_accumulate_temporary_handles() {
    use wang_core::BufferHost;
    use wang_core::Vm;

    let bytes = build_wbc(
        "pub fn make(n: int) -> List<int> {\n\
    let l: List<int> = List.New();\n\
    l.Push(n);\n\
    return l;\n\
}\n\
fn main() {}\n",
    );
    let mut vm = Vm::new(BufferHost::new());
    let summary = vm.load_hybrid_module(&bytes).unwrap();
    let make = summary
        .exports
        .into_iter()
        .find(|name| name.ends_with(".make"))
        .expect("make export");
    let baseline = vm.hybrid_handle_count();
    for n in 1..=5 {
        let value = vm.call_hybrid_export(&make, &[Value::Int(n)]).unwrap();
        assert!(matches!(value, Value::List(_)), "unexpected value {value:?}");
    }
    assert_eq!(
        vm.hybrid_handle_count(),
        baseline,
        "temporary WBC handles must be released after host conversion"
    );
}

#[test]
fn vm_load_is_cold_and_reload_preserves_hot_state() {
    use wang_core::BufferHost;
    use wang_core::Vm;

    let first = build_wbc(
        "hot var total: int = 0;\n\
pub fn bump() -> int { total += 1; return total; }\n\
fn main() {}\n",
    );
    let second = build_wbc(
        "hot var total: int = 0;\n\
pub fn bump() -> int { total += 10; return total; }\n\
fn main() {}\n",
    );
    let mut vm = Vm::new(BufferHost::new());
    let summary = vm.load_hybrid_module(&first).unwrap();
    let bump = summary.exports.iter().find(|n| n.ends_with(".bump")).unwrap().clone();
    assert!(matches!(vm.call_hybrid_export(&bump, &[]).unwrap(), Value::Int(1)));
    assert!(matches!(vm.call_hybrid_export(&bump, &[]).unwrap(), Value::Int(2)));

    vm.load_hybrid_module(&second).unwrap();
    assert!(
        matches!(vm.call_hybrid_export(&bump, &[]).unwrap(), Value::Int(10)),
        "cold load must re-run initializers and reset hot state"
    );
    vm.reload_hybrid_module(&first).unwrap();
    assert!(
        matches!(vm.call_hybrid_export(&bump, &[]).unwrap(), Value::Int(11)),
        "reload must preserve compatible hot state"
    );
}

#[test]
fn vm_reload_rejects_hot_global_type_change_and_keeps_current_state() {
    use wang_core::BufferHost;
    use wang_core::Vm;

    let first = build_wbc(
        "hot var total: int = 0;\n\
pub fn bump() -> int { total += 1; return total; }\n\
fn main() {}\n",
    );
    let bad = build_wbc(
        "hot var total: string = \"x\";\n\
pub fn bump() -> int { return 0; }\n\
fn main() {}\n",
    );
    let mut vm = Vm::new(BufferHost::new());
    let summary = vm.load_hybrid_module(&first).unwrap();
    let bump = summary.exports.iter().find(|n| n.ends_with(".bump")).unwrap().clone();
    assert!(matches!(vm.call_hybrid_export(&bump, &[]).unwrap(), Value::Int(1)));
    assert!(vm.reload_hybrid_module(&bad).is_err(), "type conflict must reject candidate");
    assert!(matches!(vm.call_hybrid_export(&bump, &[]).unwrap(), Value::Int(2)));
}

#[test]
fn hot_global_overwrite_releases_previous_string_handle() {
    use wang_core::BufferHost;
    use wang_core::Vm;

    let bytes = build_wbc(
        "hot var saved: string = \"\";\n\
pub fn keep(s: string) -> string { saved = s; return s; }\n\
pub fn get() -> string { return saved; }\n\
fn main() {}\n",
    );
    let mut vm = Vm::new(BufferHost::new());
    let summary = vm.load_hybrid_module(&bytes).unwrap();
    let keep = summary.exports.iter().find(|n| n.ends_with(".keep")).unwrap().clone();
    let get = summary.exports.iter().find(|n| n.ends_with(".get")).unwrap().clone();
    let baseline = vm.hybrid_handle_count();
    for text in ["one", "two", "three"] {
        let value = vm.call_hybrid_export(&keep, &[Value::str(text)]).unwrap();
        assert!(matches!(value, Value::Str(ref s) if &**s == text));
        assert_eq!(vm.hybrid_handle_count(), baseline,
            "overwritten hot global must release its previous handle");
    }
    let value = vm.call_hybrid_export(&get, &[]).unwrap();
    assert!(matches!(value, Value::Str(ref s) if &**s == "three"));
    assert_eq!(vm.hybrid_handle_count(), baseline);
}

#[test]
fn wbc_task_worker_copies_string_argument_into_worker_table() {
    use wang_core::BufferHost;
    use wang_core::Vm;

    let bytes = build_wbc(
        "fn worker(s: string) -> int { AssertEq(s.Len(), 5); return 9; }\n\
fn main() -> int {\n\
    let t = Task.Launch(worker, \"hello\");\n\
    Assert(t.Join());\n\
    return 5;\n\
}\n",
    );
    let mut vm = Vm::new(BufferHost::new());
    let summary = vm.load_hybrid_module(&bytes).unwrap();
    let main = summary.exports.iter().find(|n| n.ends_with(".main")).unwrap().clone();
    let value = vm.call_hybrid_export(&main, &[]).unwrap();
    assert!(matches!(value, Value::Int(5)), "unexpected value {value:?}");
}

#[test]
fn vm_hybrid_load_enforces_wbc_capability_policy() {
    use std::collections::BTreeSet;
    use wang_core::BufferHost;
    use wang_core::Vm;

    let bytes = build_wbc("fn main() { Io.Println(\"io\"); }\n");
    let mut vm = Vm::new(BufferHost::new());
    let allowed = BTreeSet::from(["Net".to_string()]);
    vm.set_allowed_modules(Some(&allowed));
    let error = vm.load_hybrid_module(&bytes).unwrap_err();
    assert!(error.message.contains("Io"), "{}", error.message);
    assert!(vm.hybrid_exports().is_empty());
}

#[test]
fn wbc_archive_profile_policy_snapshot_is_enforced_before_load() {
    use std::collections::BTreeSet;
    use wang_core::BufferHost;
    use wang_core::Vm;

    let project = build_sources(
        "main.wang",
        &[("main.wang".into(), "fn main() { Io.Println(\"io\"); }\n".into())],
    )
    .unwrap();
    let mut build = Build::from_checked(project, ".".into(), "policy", "0.0.0");
    build.allowed_modules = Some(BTreeSet::from(["Net".to_string()]));
    let (image, bytes, report) =
        build_wbc_executable(&build, ArchiveTarget::Server).unwrap();
    assert!(report.aot_only.is_empty(), "{:?}", report.aot_only);
    let decoded = wang_core::hybrid::Lib2Image::decode(&bytes).unwrap();
    assert!(decoded
        .policy
        .as_ref()
        .is_some_and(|policy| policy.allow == vec!["Net".to_string()]));
    assert_eq!(image.required_capabilities.iter().any(|cap| cap == "Io"), true);

    let mut vm = Vm::new(BufferHost::new());
    let error = vm.load_hybrid_module(&bytes).unwrap_err();
    assert!(
        error.message.contains("exceeds the archive profile policy"),
        "{}",
        error.message
    );
    assert!(vm.hybrid_exports().is_empty());

    // A named build profile travels in section 11 so the runtime reports the
    // profile name in the denial diagnostic.
    let project = build_sources(
        "main.wang",
        &[("main.wang".into(), "fn main() { Io.Println(\"io\"); }\n".into())],
    )
    .unwrap();
    let mut named = Build::from_checked(project, ".".into(), "policy-named", "0.0.0");
    named.allowed_modules = Some(BTreeSet::from(["Net".to_string()]));
    named.profile = Some("locked".into());
    let (image, named_bytes, _) =
        build_wbc_executable(&named, ArchiveTarget::Server).unwrap();
    assert_eq!(image.selected_profile.as_deref(), Some("locked"));
    let mut vm = Vm::new(BufferHost::new());
    let error = vm.load_hybrid_module(&named_bytes).unwrap_err();
    assert!(
        error.message.contains("module `Io` not allowed by profile `locked`"),
        "{}",
        error.message
    );
    assert!(vm.hybrid_exports().is_empty());

    let project = build_sources(
        "main.wang",
        &[("main.wang".into(), "fn main() { Io.Println(\"io\"); }\n".into())],
    )
    .unwrap();
    let mut build = Build::from_checked(project, ".".into(), "policy-ok", "0.0.0");
    build.allowed_modules = Some(BTreeSet::from(["Io".to_string()]));
    let (_image, bytes, report) =
        build_wbc_executable(&build, ArchiveTarget::Server).unwrap();
    assert!(report.aot_only.is_empty(), "{:?}", report.aot_only);
    let mut vm = Vm::new(BufferHost::new());
    vm.load_hybrid_module(&bytes).unwrap();
}

#[test]
fn wbc_lowers_mixed_width_range_cursor_coercion_without_direct_cursor_reads() {
    let project = build_sources(
        "main.wang",
        &[(
            "main.wang".into(),
            "pub fn compute() -> int64 {\n\
    var n: int64 = 10;\n\
    var sum: int64 = 0;\n\
    for i in 0..5 {\n\
        sum = sum * 31 + i;\n\
    }\n\
    for i in 0..n {\n\
        sum += i;\n\
    }\n\
    return sum;\n\
}\n\
fn main() { let s = compute(); Io.Println(\"sum={s}\"); }\n"
                .into(),
        )],
    )
    .unwrap();
    let build = Build::from_checked(project, ".".into(), "range-width", "0.0.0");
    let (_image, bytes, report) = build_wbc_executable(&build, ArchiveTarget::Server).unwrap();
    assert!(report.aot_only.is_empty(), "unexpected aot_only: {:?}", report.aot_only);
    let mut vm = wang_core::Vm::new(wang_core::BufferHost::new());
    vm.load_hybrid_module(&bytes).unwrap();
    let compute = vm
        .hybrid_exports()
        .into_iter()
        .find(|name| name.ends_with(".compute"))
        .expect("compute export");
    let value = vm.call_hybrid_export(&compute, &[]).unwrap();
    assert!(matches!(value, wang_core::Value::Int(31855)), "{value:?}");
}

#[test]
fn wbc_static_paths_collect_literals_and_skip_dynamic_paths() {
    let project = build_sources(
        "main.wang",
        &[(
            "main.wang".into(),
            "import fs;\n\
fn main() {\n\
    let a = Fs.Exists(\"config/app.toml\");\n\
    let b = fs.read_text(\"data/\" + \"save.json\");\n\
    let c = Sys.FsWriteText(\"out/log.txt\", \"x\");\n\
    let dynamic = \"runtime.txt\";\n\
    let d = fs.exists(dynamic);\n\
}\n"
                .into(),
        )],
    )
    .unwrap();
    let build = Build::from_checked(project, ".".into(), "static-paths", "0.0.0");
    let (image, bytes, report) = build_wbc_executable(&build, ArchiveTarget::Server).unwrap();
    assert!(report.aot_only.is_empty(), "{:?}", report.aot_only);
    assert_eq!(
        image.static_paths,
        vec![
            "config/app.toml".to_string(),
            "data/save.json".to_string(),
            "out/log.txt".to_string(),
        ]
    );
    let decoded = wang_core::hybrid::Lib2Image::decode(&bytes).unwrap();
    assert_eq!(decoded.static_paths, image.static_paths);
}

#[test]
fn wbc_extern_call_lowers_to_call_native_and_dispatches_registered_native() {
    use wang_core::hybrid::bytecode::{RegType, Value as BcValue};
    use wang_core::hybrid::vm::LoadedLib;

    let bytes = build_wbc(
        "extern fn host_add(a: int, b: int) -> int;\n\
pub fn run() -> int { return host_add(20, 22); }\n\
fn main() {}\n",
    );
    let image = wang_core::hybrid::Lib2Image::decode(&bytes).unwrap();
    let method = image
        .image
        .methods
        .iter()
        .find(|method| method.name == "host_add")
        .expect("extern declaration must be in the image");
    assert!(method.code.is_none(), "extern method carries no WBC body");
    let handle = method.handle;
    let decoded = LoadedLib::decode(&bytes).unwrap();
    let sig = decoded.symbols().native_sig(handle).unwrap().clone();
    assert_eq!(sig.params, vec![RegType::I64, RegType::I64]);
    let mut registry = HybridRegistry::new();
    registry
        .register_native(
            handle,
            sig,
            Box::new(|args: &[BcValue], _handles| {
                let (BcValue::I64(a), BcValue::I64(b)) = (&args[0], &args[1]) else {
                    return Err(wang_core::hybrid::bytecode::VmError::Native(
                        "expected i64 extern args".into(),
                    ));
                };
                Ok(BcValue::I64(a + b))
            }),
        )
        .unwrap();
    registry.load(&bytes).unwrap();
    let run = export_ending(&registry, ".run");
    assert_eq!(registry.call_export(&run, &[]).unwrap(), BcValue::I64(42));
}

#[test]
fn no_gc_collect_api_exists_in_source_or_checker() {
    let source = "fn main() { gc.collect(); }";
    let error = build_sources("main.wang", &[("main.wang".into(), source.into())])
        .expect_err("gc.collect must not be a Wang builtin");
    assert!(
        error.iter().any(|diagnostic| diagnostic.message.contains("gc")),
        "expected unknown gc namespace diagnostic, got {error:?}"
    );
}
