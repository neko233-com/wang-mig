use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use hmac::{Hmac, Mac};
use wang_core::driver::build_native_source;

use super::*;

type TestMac = Hmac<Sha256>;

// Fresh credentials and paths supplied only to unit tests. The CLI has no
// test override, and tests do not initialize DPAPI or touch LocalAppData.
struct TestIdentity(u8);

impl Protector for TestIdentity {
    fn protect(&self, plaintext: &[u8]) -> Option<Vec<u8>> {
        let mut mac = TestMac::new_from_slice(&[self.0; 32]).unwrap();
        mac.update(plaintext);
        let mut blob = mac.finalize().into_bytes().to_vec();
        blob.extend_from_slice(plaintext);
        Some(blob)
    }

    fn unprotect(&self, ciphertext: &[u8]) -> Option<Vec<u8>> {
        let (tag, payload) = ciphertext.split_at_checked(32)?;
        let mut mac = TestMac::new_from_slice(&[self.0; 32]).unwrap();
        mac.update(payload);
        mac.verify_slice(tag).ok()?;
        Some(payload.to_vec())
    }
}

impl FilesystemStore<TestIdentity> {
    fn resident_path(&self, key: &EntryKey) -> Option<PathBuf> {
        let bucket = bucket(&key.scope);
        (0..WAYS).map(|way| entry_path(&self.directory, bucket, way))
            .find(|path| self.read(path).is_some_and(|data| decode(key, &data).is_some()))
    }
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let base = std::env::temp_dir();
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = base.join(format!("wang-object-cache-test-{}-{id}", std::process::id()));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create cache fixture: {error}"),
            }
        }
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.0.join(name), text).unwrap();
    }

    fn store(&self, identity: u8, variant: u8) -> FilesystemStore<TestIdentity> {
        FilesystemStore { directory: self.0.clone(), image: [variant; 32], protector: TestIdentity(identity) }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for bucket in 0..BUCKETS {
            for way in 0..WAYS {
                let _ = fs::remove_file(entry_path(&self.0, bucket, way));
                let _ = fs::remove_file(leaf_path(&self.0, bucket, way));
                #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
                let _ = fs::remove_file(partition_path(&self.0, bucket, way));
            }
            for index in 0..STAGES_PER_BUCKET { let _ = fs::remove_file(stage_path(&self.0, bucket, index)); }
            let _ = fs::remove_file(lease_path(&self.0, bucket));
        }
        for name in ["wang.toml", "wang.lock", "main.wang", "value.wang", "tools.wang", "relink.obj", "relink.exe", "relink-uncached.exe"] {
            let _ = fs::remove_file(self.0.join(name));
        }
        for name in ["vendor/wang.toml", "vendor/lib.wang"] {
            let _ = fs::remove_file(self.0.join(name));
        }
        let _ = fs::remove_dir(self.0.join("vendor"));
        let _ = fs::remove_dir(&self.0);
    }
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn plain_module_partition_reuses_exact_owner_across_root_edit() {
    use super::module_emit::{emit_or_reuse_plain_owner, emit_plain_owner};
    use super::module_plan::{ModuleKey, ModuleSnapshot};

    let fixture = Fixture::new();
    let entry = fixture.0.join("main.wang");
    fixture.write("wang.toml", "[package]\nname='partition'\nentry='main.wang'\n");
    fixture.write("value.wang", "pub fn Answer(x: int64) -> int64 { return x + 5; }");
    let write_root = |arg: i64| fixture.write("main.wang",
        &format!("import \"value.wang\" as value; fn main() -> int64 {{ return value.Answer({arg}); }}"));
    let owner = |origin: &CheckedNativeSource| -> ModuleKey {
        let program = &origin.build().program;
        let module = program.modules.iter().find(|m| m.id != program.entry).unwrap();
        ModuleSnapshot::capture(origin).unwrap().records().keys()
            .find(|key| key.identifies(&module.package_root, &module.source.path)).unwrap().clone()
    };
    write_root(37);
    let a = build_native_source(&entry, None).unwrap();
    let writer = fixture.store(57, 37);
    let (first, reused) = emit_or_reuse_plain_owner(&a, &owner(&a), Some(&writer)).unwrap();
    assert!(!reused);

    write_root(38);
    let b = build_native_source(&entry, None).unwrap();
    assert_ne!(a.fingerprint(), b.fingerprint());
    let reader = fixture.store(57, 37);
    let (hit, reused) = emit_or_reuse_plain_owner(&b, &owner(&b), Some(&reader)).unwrap();
    assert!(reused && hit.belongs_to(&b) && !hit.belongs_to(&a));
    assert_eq!(first.object(), hit.object());
    let fresh = emit_plain_owner(&b, &owner(&b)).unwrap();
    assert_eq!(fresh.object(), hit.object());

    let rows: Vec<_> = (0..BUCKETS).flat_map(|b| (0..WAYS).map(move |w| (b, w)))
        .map(|(b, w)| partition_path(&fixture.0, b, w)).filter(|path| path.exists()).collect();
    let [row] = rows.as_slice() else { panic!("expected one bounded partition row") };
    let mut bytes = fs::read(row).unwrap();
    assert!(!bytes.is_empty() && bytes.len() <= module_bank::MAX_BLOB);
    bytes[0] ^= 1;
    fs::write(row, bytes).unwrap();
    let (recomputed, reused) = emit_or_reuse_plain_owner(&b, &owner(&b), Some(&reader)).unwrap();
    assert!(!reused);
    assert_eq!(recomputed.object(), fresh.object());

    fixture.write("value.wang", "pub fn Answer(x: int64) -> int64 { return x + 6; }");
    let c = build_native_source(&entry, None).unwrap();
    let (changed, reused) = emit_or_reuse_plain_owner(&c, &owner(&c), Some(&reader)).unwrap();
    assert!(!reused);
    assert_ne!(changed.object(), first.object());
}

fn plan<'a>(origin: &'a CheckedNativeSource, fast: bool) -> AotCompiler<'a> {
    AotCompiler::new(
        origin.build(), false, Some("x86_64-pc-windows-msvc"), Vec::new(), fast,
    ).unwrap()
}

#[test]
fn cache_admission_uses_the_selected_lane_and_same_checked_build() {
    let fixture = Fixture::new();
    fixture.write("wang.toml", "[package]\nname=\"lane\"\nentry=\"main.wang\"\n");
    fixture.write("main.wang", "fn main() {}");
    let source = build_native_source(&fixture.0, None).unwrap();
    let fresh = build_native_source(&fixture.0, None).unwrap();
    let mut compiler = plan(&source, false);
    let build = source.build();
    assert_eq!(admitted(&source, build, &compiler, false), compiler.self_link_win64);
    assert!(!admitted(&fresh, build, &compiler, false));
    assert!(!admitted(&source, build, &compiler, true));
    assert!(!admitted(&source, build, &plan(&source, true), false));
    compiler.self_link_win64 = false;
    assert!(!admitted(&source, build, &compiler, false));
}

#[test]
fn explicit_json_default_pruning_has_a_distinct_native_cache_key() {
    let fixture = Fixture::new();
    fixture.write("wang.toml", "[package]\nname=\"trim\"\nentry=\"main.wang\"\n[modules]\ndeny=[\"Json\"]\n");
    fixture.write("main.wang", "var document: json; fn main() {}");
    let baseline = build_native_source(&fixture.0, None).unwrap();
    let mut explicit = build_native_source(&fixture.0, None).unwrap();
    explicit.prune_modules(&std::collections::HashSet::from(["jSoN".into()]));
    let original = plan(&baseline, false);
    let changed = plan(&explicit, false);
    assert_eq!(baseline.fingerprint(), explicit.fingerprint());
    assert_eq!(original.pruned_names, changed.pruned_names);
    assert!(!original.prune_implicit_json_defaults && changed.prune_implicit_json_defaults);
    let store = fixture.store(1, 10);
    assert_ne!(key(&store, &baseline, &original), key(&store, &explicit, &changed));
}

#[test]
fn checked_package_cache_keys_are_exact_and_separate_from_stems() {
    let fixture = Fixture::new();
    fixture.write("wang.toml", r#"[package]
name = "source"
entry = "main.wang"
[dependencies]
Tone = { path = "vendor" }
tone = { path = "vendor" }
"#);
    fs::create_dir(fixture.0.join("vendor")).unwrap();
    fixture.write("vendor/wang.toml", "[package]\nname=\"palette\"\nentry=\"lib.wang\"\n");
    fixture.write("vendor/lib.wang", "pub fn ready() -> bool { return true; }");
    fixture.write("main.wang", "import Tone as a; import tone as b; fn main() {}");
    let mut origin = build_native_source(&fixture.0, None).unwrap();
    let store = fixture.store(1, 10);
    let selected = |name: &str| {
        let compiler = AotCompiler::with_packages(
            origin.build(), false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
            &std::collections::BTreeSet::from([name.to_owned()]),
        ).unwrap();
        assert_eq!(compiler.pruned_modules.len(), 1);
        key(&store, &origin, &compiler)
    };
    let lower = selected("tone");
    assert_ne!(selected("Tone"), lower);
    assert_eq!(selected("tone"), lower);
    assert_ne!(key(&store, &origin, &plan(&origin, false)), lower);
    // The old namespace remains literal: it can contain the same text as
    // the qualified CLI request but must never select a package or hit it.
    origin.prune_modules(&std::collections::HashSet::from(["pkg:tone".to_owned()]));
    let bare = plan(&origin, false);
    assert!(bare.pruned_modules.is_empty());
    assert_ne!(key(&store, &origin, &bare), lower);
}

#[test]
fn native_package_cut_refuses_a_kept_nominal_constructor() {
    let fixture = Fixture::new();
    fixture.write("wang.toml", r#"[package]
name = "gateway"
entry = "main.wang"
[dependencies]
Wire = { path = "vendor" }
"#);
    fs::create_dir(fixture.0.join("vendor")).unwrap();
    fixture.write("vendor/wang.toml", "[package]\nname=\"wire\"\nentry=\"lib.wang\"\n");
    for source in ["vendor/lib.wang", "value.wang"] {
        fixture.write(source, "pub class Packet { port: int32; }");
    }

    for (body, denied) in [
        ("fn main() { let packet = new local.Packet { port: 4000 }; Io.Println(packet.port); }", false),
        (r#"fn next_port() -> int32 { Io.Println("field operand"); return 4000; }
fn main() { let packet = new other.Packet { port: next_port() }; Io.Println(packet.port); }"#, true),
        (r#"let boot = new other.Packet { port: ParseI32("bad port") };
fn main() { Io.Println(boot.port); }"#, true),
    ] {
        let text = format!(r#"import Wire as other;
import "value.wang" as local;
{body}"#);
        fixture.write("main.wang", &text);
        let origin = build_native_source(&fixture.0, None).unwrap();
        let selected = std::collections::BTreeSet::from(["Wire".to_owned()]);
        let compiler = AotCompiler::with_packages(
            origin.build(), false, Some("x86_64-pc-windows-msvc"), Vec::new(), false, &selected,
        ).unwrap();
        assert_eq!(compiler.pruned_modules.len(), 1);
        let (&module, reason) = compiler.pruned_modules.iter().next().unwrap();
        assert_eq!(reason, "pkg:Wire");
        let result = compiler.compile();
        if denied {
            let error = result.unwrap_err();
            assert!(error.contains(&format!(
                "module `pkg:Wire` is pruned from the product; constructor `m{module}::Packet`"
            )), "{error}");
        } else {
            let (object, _, _, _) = result.unwrap();
            assert!(!object.is_empty(), "same short name from retained module compiles");
        }
    }
}

#[test]
fn persisted_coff_hit_reuses_exact_object_and_never_calls_codegen() {
    let fixture = Fixture::new();
    fixture.write("main.wang", r#"
        @route("stable")
        fn action() {}
        fn main() {
            Io.Println(Reflect.Get("fn:action", "route", "value"));
            let selector = "fn:action";
            Io.Println(Reflect.Get(selector, "route", "value"));
        }
    "#);
    let origin = build_native_source(&fixture.0, None).unwrap();
    let store = fixture.store(1, 10);
    let compiler = plan(&origin, false);
    let input = key(&store, &origin, &compiler);
    let calls = Cell::new(0);
    let ((cold, thunks, metadata), hit) = get_or_codegen(Some((&store, &input)), || {
        calls.set(calls.get() + 1);
        compiler.compile().map(|(o, t, m, _)| (o, t, m))
    }).unwrap();
    assert!(!hit);
    assert_eq!(calls.get(), 1);
    assert!(thunks.is_empty());
    assert!(metadata.folded_calls > 0);
    assert!(metadata.dynamic_calls > 0 && metadata.table_bytes > 0);
    assert_eq!(plan(&origin, false).compile().unwrap().0, cold);
    store.save(&input, &cold, &metadata);

    let fresh_origin = build_native_source(&fixture.0, None).unwrap();
    let reader = fixture.store(1, 10);
    let next_input = key(&reader, &fresh_origin, &plan(&fresh_origin, false));
    assert_eq!(next_input, input);
    let ((warm, _, warm_evidence), hit) = get_or_codegen(Some((&reader, &next_input)), || {
        panic!("warm Wang object ran codegen");
    }).unwrap();
    assert!(hit);
    assert_eq!(warm, cold);
    assert_eq!(serde_json::to_value(&warm_evidence).unwrap(), serde_json::to_value(&metadata).unwrap());

    let stage = stage_path(&fixture.0, bucket(&input.scope), 0);
    fs::write(&stage, b"partial, never published").unwrap();
    assert_eq!(reader.load(&input).unwrap().0, cold);
    assert!(fixture.store(2, 10).load(&input).is_none(), "foreign user receipt");
    assert!(reader.load(&EntryKey { exact: [123; 32], ..input }).is_none(), "wrong key");
    let path = reader.resident_path(&input).unwrap();
    let mut broken = fs::read(&path).unwrap();
    broken[0] ^= 1;
    fs::write(&path, broken).unwrap();
    let ((replacement, _, evidence), hit) = get_or_codegen(Some((&reader, &input)), || {
        calls.set(calls.get() + 1);
        plan(&fresh_origin, false).compile().map(|(o, t, m, _)| (o, t, m))
    }).unwrap();
    assert!(!hit);
    assert_eq!(calls.get(), 2);
    assert_eq!(replacement, cold);
    reader.save(&input, &replacement, &evidence);
    assert_eq!(reader.load(&input).unwrap().0, cold);
    let invalid = b"authenticated but not a relocatable object";
    reader.save(&input, invalid, &evidence);
    assert_eq!(reader.load(&input).unwrap().0, cold, "invalid write must preserve incumbent");
    let bad_record = encode(&input, invalid, &evidence).unwrap();
    fs::write(reader.resident_path(&input).unwrap(), reader.protector.protect(&bad_record).unwrap()).unwrap();
    assert!(reader.load(&input).is_none(), "even authenticated non-COFF is not reusable");
    assert_eq!(fs::read(stage).unwrap(), b"partial, never published");
}

#[test]
fn current_source_interface_profile_lock_pruning_and_toolchain_invalidate() {
    let fixture = Fixture::new();
    fixture.write("main.wang", r#"import "value.wang" as dep; fn main() { Io.Println(dep.get() + 1); }"#);
    fixture.write("value.wang", "pub fn get() -> int { return 1; }");
    fixture.write("wang.toml", r#"
[package]
name = "object-key"
entry = "main.wang"
[modules.profiles.alpha]
allow = ["Io"]
[modules.profiles.beta]
allow = ["Io"]
[modules.profiles.closed]
deny = ["Io"]
"#);
    fixture.write("wang.lock", "version = 1\n");
    let store = fixture.store(1, 10);
    let baseline = build_native_source(&fixture.0, Some("alpha")).unwrap();
    let initial = key(&store, &baseline, &plan(&baseline, false));
    let (object, _, evidence, _) = plan(&baseline, false).compile().unwrap();
    store.save(&initial, &object, &evidence);

    let lookup = |origin: &CheckedNativeSource, reader: &dyn Store, fast| {
        let changed = key(reader, origin, &plan(origin, fast));
        assert_ne!(changed, initial);
        assert!(reader.load(&changed).is_none());
    };
    lookup(&baseline, &store, true);
    lookup(&baseline, &fixture.store(1, 11), false);
    let other_isa = AotCompiler::new(
        baseline.build(), false, Some("x86_64-unknown-linux-musl"), Vec::new(), false,
    ).unwrap();
    assert_ne!(key(&store, &baseline, &other_isa), initial);
    lookup(&build_native_source(&fixture.0, Some("beta")).unwrap(), &store, false);
    let mut pruned = build_native_source(&fixture.0, Some("alpha")).unwrap();
    pruned.prune_modules(&std::collections::HashSet::from(["unused".to_string()]));
    lookup(&pruned, &store, false);
    let denied = build_native_source(&fixture.0, Some("closed"));
    assert!(denied.is_err(), "fresh policy denied Io despite a stored object");
    assert!(store.load(&initial).is_some());

    fixture.write("wang.lock", "version = 1\n# exact lock bytes changed\n");
    lookup(&build_native_source(&fixture.0, Some("alpha")).unwrap(), &store, false);
    fixture.write("wang.lock", "version = 1\n");
    let dep = fixture.0.join("value.wang");
    let stamp = fs::metadata(&dep).unwrap().modified().unwrap();
    fixture.write("value.wang", "pub fn get() -> int { return 9; }");
    OpenOptions::new().write(true).open(dep).unwrap()
        .set_times(fs::FileTimes::new().set_modified(stamp)).unwrap();
    let changed = build_native_source(&fixture.0, Some("alpha")).unwrap();
    fixture.write("value.wang", "pub fn get() -> int32 { return 9; }");
    let new_interface = build_native_source(&fixture.0, Some("alpha")).unwrap();
    lookup(&new_interface, &store, false);
    assert_ne!(new_interface.fingerprint(), changed.fingerprint());
    lookup(&changed, &store, false);
    assert_ne!(plan(&changed, false).compile().unwrap().0, object);
    fixture.write("value.wang", "pub fn get(n: int) -> int { return n; }");
    assert!(build_native_source(&fixture.0, Some("alpha")).is_err(), "no hit can hide a changed imported signature");
}



#[cfg(all(windows, target_env = "msvc"))]
#[test]
fn the_build_entry_point_relinks_after_the_original_outputs_are_removed() {
    use std::process::Command;

    let fixture = Fixture::new();
    fixture.write("wang.toml", "[package]\nname = \"relink\"\nentry = \"main.wang\"\n");
    fixture.write("main.wang", "fn main() { Io.Println(42); }");
    let source = build_native_source(&fixture.0, None).unwrap();
    let old = fixture.store(3, 10);
    let compile = |source: &CheckedNativeSource, store: &dyn Store| {
        super::super::build_bin_impl(
            source.build(), Some(&fixture.0), false, None, false, Some((source, store)),
            crate::WindowsSubsystem::Console, &std::collections::BTreeSet::new(), None,
        ).unwrap()
    };
    let first = compile(&source, &old);
    let object = fs::read(&first.object).unwrap();
    let executable = fs::read(&first.executable).unwrap();
    let selected = AotCompiler::new(source.build(), false, None, Vec::new(), false).unwrap();
    assert!(old.resident_path(&key(&old, &source, &selected)).is_some());
    fs::remove_file(first.object).unwrap();
    fs::remove_file(first.executable).unwrap();

    let next = build_native_source(&fixture.0, None).unwrap();
    let reader = fixture.store(3, 10);
    let second = compile(&next, &reader);
    assert_eq!(fs::read(second.object).unwrap(), object);
    assert_eq!(fs::read(&second.executable).unwrap(), executable);
    let run = Command::new(second.executable).output().unwrap();
    assert!(run.status.success());
    assert_eq!(run.stdout, b"42\n");
}

#[test]
fn policy_list_order_and_duplicates_reuse_exact_native_object() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.0.join("vendor")).unwrap();
    fixture.write("main.wang", r#"
import dep;
fn main() { Io.Println(dep.value()); }
"#);
    fixture.write("vendor/lib.wang", "pub fn value() -> int { return 42; }");
    fixture.write("wang.lock", "version = 1\n");
    let root = r#"
[package]
name = "canonical-policy-key"
entry = "main.wang"
[dependencies]
dep = { path = "vendor" }
[modules]
allow = ["dep", "Io", "Math"]
deny = ["Crypto", "Time"]
[modules.profiles.dev]
allow = ["dep", "Io", "Math"]
deny = ["Json", "Bytes"]
"#;
    let equivalent_root = r#"
[package]
name = "canonical-policy-key"
entry = "main.wang"
[dependencies]
dep = { path = "vendor" }
[modules]
allow = ["Math", "dep", "Io", "dep"]
deny = ["Time", "Crypto", "Time"]
[modules.profiles.dev]
allow = ["Io", "Math", "dep", "Io"]
deny = ["Bytes", "Json", "Bytes"]
"#;
    let dependency = r#"
[package]
name = "vendor-proof"
entry = "lib.wang"
[modules]
allow = ["Bytes", "Io"]
deny = ["Crypto", "Time"]
[modules.profiles.dev]
allow = ["Bytes", "Io"]
deny = ["Task", "Json"]
"#;
    let equivalent_dependency = dependency
        .replace(r#"["Bytes", "Io"]"#, r#"["Io", "Bytes", "Io"]"#)
        .replace(r#"["Crypto", "Time"]"#, r#"["Time", "Crypto", "Time"]"#)
        .replace(r#"["Task", "Json"]"#, r#"["Json", "Task", "Json"]"#);
    fixture.write("wang.toml", root);
    fixture.write("vendor/wang.toml", dependency);

    let store = fixture.store(1, 10);
    let baseline = build_native_source(&fixture.0, Some("dev")).unwrap();
    let first = plan(&baseline, false);
    let old_key = key(&store, &baseline, &first);
    let ((object, _, evidence), hit) = get_or_codegen(Some((&store, &old_key)), || {
        first.compile().map(|(o, t, m, _)| (o, t, m))
    }).unwrap();
    assert!(!hit, "fresh store must take cold codegen");
    store.save(&old_key, &object, &evidence);

    fixture.write("wang.toml", equivalent_root);
    fixture.write("vendor/wang.toml", &equivalent_dependency);
    let equivalent = build_native_source(&fixture.0, Some("dev")).unwrap();
    assert_eq!(equivalent.build().allowed_modules, baseline.build().allowed_modules);
    assert_eq!(equivalent.build().pruned_modules, baseline.build().pruned_modules);
    assert_eq!(equivalent.fingerprint(), baseline.fingerprint());
    assert_eq!(plan(&equivalent, false).compile().unwrap().0, object, "fresh COFF matches cold");
    let reader = fixture.store(1, 10);
    let new_key = key(&reader, &equivalent, &plan(&equivalent, false));
    let ((reused, _, _), hit) = get_or_codegen(Some((&reader, &new_key)), || {
        panic!("equivalent effective policy regenerated code");
    }).unwrap();
    assert!(hit);
    assert_eq!(reused, object);

    // Even an unused grant is a set change, including in a resolved dependency.
    fixture.write("vendor/wang.toml", &equivalent_dependency.replace(
        r#"["Io", "Bytes", "Io"]"#, r#"["Io", "Bytes", "Assert", "Io"]"#,
    ));
    let changed = build_native_source(&fixture.0, Some("dev")).unwrap();
    let changed_key = key(&reader, &changed, &plan(&changed, false));
    assert_ne!(changed_key, new_key);
    assert!(reader.load(&changed_key).is_none());

    // A deny is authorization, not cache policy. The currently denied
    // source must fail checking before it can offer any key.
    fixture.write("wang.toml", &equivalent_root.replace(
        r#"["Bytes", "Json", "Bytes"]"#, r#"["Bytes", "Io", "Json", "Bytes"]"#,
    ));
    let denied = build_native_source(&fixture.0, Some("dev")).err().expect("deny Io");
    assert!(denied.iter().any(|diag| diag.code.as_deref() == Some("E_MODULE_DENIED")));
    assert!(reader.load(&new_key).is_some());
}


struct RootPair {
    parent: Fixture,
    client: PathBuf,
    tools: PathBuf,
}

impl RootPair {
    fn new() -> Self {
        let parent = Fixture::new();
        let root = parent.0.canonicalize().unwrap();
        let client = root.join("client");
        let desired_bucket = bucket(&root_scope(&client, &client.join("main.wang")));
        // Find a same-bucket root in memory, then create only that fixture.
        let tools = (0..128).map(|i| root.join(format!("tools-{i}")))
            .find(|path| bucket(&root_scope(path, &path.join("main.wang"))) == desired_bucket)
            .expect("second root collides in the two-bucket fixture");
        let pair = Self { parent, client, tools };
        fs::create_dir(&pair.client).unwrap();
        fs::create_dir(pair.client.join("vendor")).unwrap();
        fs::create_dir(&pair.tools).unwrap();
        fs::write(pair.client.join("wang.toml"), r#"[package]
name = "client"
entry = "main.wang"
[dependencies]
Shared = { path = "vendor" }
"#).unwrap();
        fs::write(pair.client.join("main.wang"),
            "import Shared as shared; fn main() { Io.Println(shared.value()); }").unwrap();
        fs::write(pair.client.join("vendor/wang.toml"),
            "[package]\nname = \"shared\"\nentry = \"lib.wang\"\n").unwrap();
        fs::write(pair.client.join("vendor/lib.wang"), "pub fn value() -> int { return 3; }").unwrap();
        fs::write(pair.tools.join("wang.toml"), "[package]\nname = \"tools\"\nentry = \"main.wang\"\n").unwrap();
        fs::write(pair.tools.join("main.wang"), "fn main() { Io.Println(8); }").unwrap();
        pair
    }
}

impl Drop for RootPair {
    fn drop(&mut self) {
        for name in ["wang.toml", "main.wang", "vendor/wang.toml", "vendor/lib.wang", "asset.bin"] {
            let _ = fs::remove_file(self.client.join(name));
        }
        let _ = fs::remove_dir(self.client.join("vendor"));
        let _ = fs::remove_dir(&self.client);
        for name in ["wang.toml", "main.wang"] {
            let _ = fs::remove_file(self.tools.join(name));
        }
        let _ = fs::remove_dir(&self.tools);
    }
}

#[test]
fn native_root_cache_reuses_unrelated_coff_after_declared_dependency_edit() {
    let fixture = RootPair::new();
    let writer = fixture.parent.store(1, 12);
    let calls = Cell::new(0);
    let check_and_get = |root: &Path, store: &dyn Store| {
        let origin = build_native_source(root, None).unwrap();
        let compiler = plan(&origin, false);
        let key = key(store, &origin, &compiler);
        let (product, hit) = get_or_codegen(Some((store, &key)), || {
            calls.set(calls.get() + 1);
            compiler.compile().map(|(o, t, m, _)| (o, t, m))
        }).unwrap();
        if !hit { store.save(&key, &product.0, &product.2); }
        (key, product, hit)
    };

    let (old_client, a, hit) = check_and_get(&fixture.client, &writer);
    assert!(!hit);
    let (old_tools, tools, hit) = check_and_get(&fixture.tools, &writer);
    assert!(!hit);
    assert_eq!(calls.get(), 2);
    assert_eq!(bucket(&old_client.scope), bucket(&old_tools.scope));
    assert_ne!(old_client.scope, old_tools.scope);
    let tool_path = writer.resident_path(&old_tools).expect("tools way");
    let tool_file = fs::read(&tool_path).unwrap();
    let old_client_path = writer.resident_path(&old_client).expect("client way");
    assert_ne!(old_client_path, tool_path);
    drop(writer);

    // Reopen storage and fresh checked builds, not the compiled/checked Arc.
    let reader = fixture.parent.store(1, 12);
    fs::write(fixture.client.join("asset.bin"), b"x").unwrap();
    let (unchanged, unchanged_coff, hit) = check_and_get(&fixture.client, &reader);
    assert!(hit);
    assert_eq!(old_client, unchanged);
    assert_eq!(unchanged_coff.0, a.0);
    fs::write(fixture.client.join("vendor/lib.wang"),
        "pub fn value() -> int { return 4; }").unwrap();
    let (new_client, b, hit) = check_and_get(&fixture.client, &reader);
    assert!(!hit);
    assert_eq!(old_client.scope, new_client.scope);
    assert_ne!(old_client.exact, new_client.exact);
    assert_ne!(a.0, b.0);
    assert_eq!(reader.resident_path(&new_client).unwrap(), old_client_path);
    assert!(reader.load(&old_client).is_none());
    assert_eq!(calls.get(), 3);

    let (new_tools, reused, hit) = check_and_get(&fixture.tools, &reader);
    assert!(hit);
    assert_eq!(calls.get(), 3, "unchanged root did not regenerate any object");
    assert_eq!(new_tools, old_tools);
    assert_eq!(reused.0, tools.0);
    assert_eq!(serde_json::to_value(&reused.2).unwrap(), serde_json::to_value(&tools.2).unwrap());
    assert_eq!(fs::read(&tool_path).unwrap(), tool_file, "client update did not replace tools way");

    fs::write(fixture.client.join("vendor/lib.wang"),
        "pub fn value(x: int) -> int { return x; }").unwrap();
    assert!(build_native_source(&fixture.client, None).is_err(), "invalid current import must fail before cache");
    assert_eq!(reader.load(&new_client).unwrap().0, b.0);
    assert_eq!(reader.load(&new_tools).unwrap().0, tools.0);
}

#[test]
fn native_root_cache_full_stages_leave_existing_entries_unchanged() {
    let fixture = Fixture::new();
    fixture.write("main.wang", "fn main() { Io.Println(5); }");
    let source = build_native_source(&fixture.0, None).unwrap();
    let writer = fixture.store(1, 12);
    let same_bucket = |byte| EntryKey { scope: [byte; 32], exact: [byte; 32] };
    let keys = [same_bucket(0), same_bucket(2), same_bucket(4)];
    let (object, _, evidence, _) = plan(&source, false).compile().unwrap();
    for key in &keys[..2] { writer.save(key, &object, &evidence); }
    for key in &keys[..2] { assert!(writer.load(key).is_some()); }
    let bucket = bucket(&keys[2].scope);
    for index in 0..STAGES_PER_BUCKET {
        fs::write(stage_path(&fixture.0, bucket, index), b"prior incomplete stage").unwrap();
    }
    writer.save(&keys[2], &object, &evidence);
    assert!(writer.load(&keys[2]).is_none());
    for key in &keys[..2] { assert!(writer.load(key).is_some()); }
    for index in 0..STAGES_PER_BUCKET {
        assert_eq!(fs::read(stage_path(&fixture.0, bucket, index)).unwrap(), b"prior incomplete stage");
    }

    // A known clean staging slot permits only the deterministic bucket victim.
    fs::remove_file(stage_path(&fixture.0, bucket, 1)).unwrap();
    writer.save(&keys[2], &object, &evidence);
    assert!(writer.load(&keys[0]).is_none());
    assert!(writer.load(&keys[1]).is_some());
    assert!(writer.load(&keys[2]).is_some());
}


#[test]
fn native_root_cache_unavailable_way_is_not_recyclable() {
    let scope = [0; 32];
    assert_eq!(choose_way(&scope, |_| Placement::Unavailable), None);
    let peer = [7; 32];
    assert_eq!(choose_way(&scope, |way| if way == 0 {
        Placement::Unavailable
    } else {
        Placement::Authenticated(peer)
    }), None, "an unknown way might already be ours; preserve the known peer");
    assert_eq!(choose_way(&scope, |way| if way == 0 {
        Placement::Unavailable
    } else {
        Placement::Authenticated(scope)
    }), Some(1), "still refresh a confirmed own way");
    assert_eq!(choose_way(&scope, |way| if way == 0 {
        Placement::Unavailable
    } else {
        Placement::Recyclable
    }), Some(1));
    assert_eq!(choose_way(&scope, |way| if way == 0 {
        Placement::Recyclable
    } else {
        Placement::Authenticated(scope)
    }), Some(1), "available space does not displace the existing authenticated scope");
}

#[cfg(all(windows, target_env = "msvc"))]
#[test]
fn native_root_cache_own_sharing_refusal_does_not_offer_that_way() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_DELETE;

    let fixture = Fixture::new();
    let store = fixture.store(1, 12);
    let key = EntryKey { scope: [0; 32], exact: [1; 32] };
    let bucket = bucket(&key.scope);
    let occupied = entry_path(&fixture.0, bucket, 0);
    fs::write(&occupied, b"owned test way").unwrap();
    // A normal private fixture handle, not an ACL, reparse trick, or user file.
    // Do not try to delete or replace it while this handle exists.
    let held = OpenOptions::new().read(true).share_mode(FILE_SHARE_DELETE).open(&occupied).unwrap();
    let error = open_options(true).read(true).open(&occupied).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(ERROR_SHARING_VIOLATION as i32));
    assert_eq!(store.placement(&occupied), Placement::Unavailable);
    assert_eq!(store.target(&key), Some(entry_path(&fixture.0, bucket, 1)));
    drop(held);
    assert_eq!(store.placement(&occupied), Placement::Recyclable, "fully readable invalid data is recyclable");
    assert_eq!(fs::read(&occupied).unwrap(), b"owned test way");
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn scalar_leaf_codegen_reuses_only_unchanged_branch_inside_one_checked_native_root() {
    let fixture = Fixture::new();
    fixture.write("wang.toml", "[package]\nname='leaf-bank'\nentry='main.wang'\n");
    fixture.write("main.wang", r#"
import "value.wang" as value;
import "tools.wang" as tools;
fn main() { Io.Println(value.Dep(3) + tools.Independent(4)); }
"#);
    fixture.write("value.wang", "pub fn Dep(x: int64) -> int64 { return x + 5; }");
    fixture.write("tools.wang", "pub fn Independent(x: int64) -> int64 { return x * 7; }");

    let before = build_native_source(&fixture.0, None).unwrap();
    let store = fixture.store(57, 37);
    let compiler = plan(&before, false);
    assert!(admitted(&before, before.build(), &compiler, false));
    let whole_before = key(&store, &before, &compiler);
    let leaves = leaf_key(&store, &before, &compiler);
    let mut cold = fragments::Bank::open(&store, leaves);
    let (before_object, _, metadata) = compiler.compile_with_leaf_cache(Some(&mut cold)).unwrap();
    assert_eq!((cold.compiled, cold.reused), (2, 0));
    let obj = fixture.0.join("relink.obj");
    let exe = fixture.0.join("relink.exe");
    fs::write(&obj, &before_object).unwrap();
    let image = crate::linker::prepare_ordinary_pe(&before_object, &obj, crate::WindowsSubsystem::Console).unwrap();
    crate::linker::write_prepared_pe(image, &exe).unwrap();
    let before_image = fs::read(&exe).unwrap();
    store.save(&whole_before, &before_object, &metadata);
    cold.save();
    drop(cold);

    fixture.write("value.wang", "pub fn Dep(x: int64) -> int64 { return x + 6; }");
    let after = build_native_source(&fixture.0, None).unwrap();
    let reader = fixture.store(57, 37);
    let compiler = plan(&after, false);
    let whole_after = key(&reader, &after, &compiler);
    assert_ne!(whole_before, whole_after);
    assert!(reader.load(&whole_after).is_none());
    assert_eq!(leaf_key(&reader, &after, &compiler), leaves);
    let mut warm = fragments::Bank::open(&reader, leaves);
    let (changed, _, _) = compiler.compile_with_leaf_cache(Some(&mut warm)).unwrap();
    assert_eq!((warm.compiled, warm.reused), (1, 1));
    assert_ne!(before_object, changed);
    let uncached = plan(&after, false).compile().unwrap().0;
    assert_eq!(changed, uncached, "same input produces identical ordinary COFF");
    let image = crate::linker::prepare_ordinary_pe(&changed, &obj, crate::WindowsSubsystem::Console).unwrap();
    crate::linker::write_prepared_pe(image, &exe).unwrap();
    let changed_image = fs::read(&exe).unwrap();
    let uncached_exe = fixture.0.join("relink-uncached.exe");
    let fresh_pe = crate::linker::prepare_ordinary_pe(&uncached, &obj, crate::WindowsSubsystem::Console).unwrap();
    crate::linker::write_prepared_pe(fresh_pe, &uncached_exe).unwrap();
    let fresh_image = fs::read(&uncached_exe).unwrap();
    assert_ne!(before_image, changed_image);
    assert_eq!(fresh_image, changed_image, "same input produces identical linked PE bytes");
    fn exception_directory(image: &[u8]) -> Option<(u32, u32, &[u8])> {
        let pe = object::read::pe::PeFile64::parse(image).unwrap();
        let dir = pe.data_directory(object::pe::IMAGE_DIRECTORY_ENTRY_EXCEPTION)?;
        let rva = dir.virtual_address.get(object::LittleEndian);
        let size = dir.size.get(object::LittleEndian);
        let rows = dir.data(image, &pe.section_table()).unwrap();
        Some((rva, size, rows))
    }
    assert_eq!(exception_directory(&fresh_image), exception_directory(&changed_image),
        "linked PE retains exactly the stock exception directory");
    fs::write(&obj, &changed).unwrap();
    warm.save();
    let mut mismatched = leaves;
    mismatched.exact[0] ^= 1;
    assert!(reader.load_leaves(&mismatched).is_empty(), "valid bytes are scoped to the exact contextual pin");
    let mut wrong_frame = reader.load_leaves(&leaves);
    wrong_frame.values_mut().next().expect("published leaf").code[0] ^= 1;
    assert!(fragments::encode_bank(&leaves, &wrong_frame).is_none(),
        "a fragment without the stock RBP envelope cannot be published");

    fixture.write("value.wang", "pub fn Dep(x: string) -> int64 { return 6; }");
    assert!(build_native_source(&fixture.0, None).is_err(), "an old fragment cannot check a stale import");
    assert_eq!(fs::read(&obj).unwrap(), changed);
    assert_eq!(fs::read(&exe).unwrap(), changed_image);

    let bank = (0..WAYS).map(|way| leaf_path(&fixture.0, bucket(&leaves.scope), way))
        .find(|name| reader.read_leaf_bank(name).1.is_some()).unwrap();
    let mut corrupt = fs::read(&bank).unwrap();
    corrupt[0] ^= 1;
    fs::write(&bank, corrupt).unwrap();
    assert!(reader.load_leaves(&leaves).is_empty());
    fixture.write("value.wang", "pub fn Dep(x: int64) -> int64 { return x + 6; }");
    let checked_again = build_native_source(&fixture.0, None).unwrap();
    let mut miss = fragments::Bank::open(&reader, leaves);
    assert_eq!(plan(&checked_again, false).compile_with_leaf_cache(Some(&mut miss)).unwrap().0, changed);
    assert_eq!((miss.compiled, miss.reused), (2, 0));
}
