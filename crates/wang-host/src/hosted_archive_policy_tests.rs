//! Exercise the C host's real checked open and offer paths without a watcher
//! thread, plugin loader, host callbacks, or externally visible Wang effects.
use super::{poll_hosted_replacement, wang_host_run, ArchiveWatch, Vm};
use std::{
    ffi::CString,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{atomic::{AtomicUsize, Ordering}, Arc},
};
use wang_core::{driver::{build_sources, Build}, host::BufferHost, wanglib};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..32 {
            let path = std::env::temp_dir().join(format!(
                "wang-hosted-archive-policy-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create private fixture: {error}"),
            }
        }
        panic!("no free private fixture")
    }

    fn archive(&self) -> PathBuf { self.0.join("plugin.wanglib") }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.archive());
        let _ = fs::remove_dir(&self.0);
    }
}

fn write(path: &Path, permitted: Option<&[&str]>, step: i64, fail: bool) {
    let guard = if fail {
        "fn cannot_initialize() -> int64 { Assert(false); return 0; }\n         let unpublished: int64 = cannot_initialize();"
    } else { "" };
    let text = format!(
        "hot var count: int = 10;\nfn main() -> int {{ count += {step}; return count; }}\n{guard}"
    );
    let program = build_sources("main.wang", &[("main.wang".into(), text)]).unwrap();
    let mut build = Build::from_checked(program, ".".into(), "hosted-permission", "1");
    build.allowed_modules = permitted.map(|names| names.iter().map(|name| (*name).to_owned()).collect());
    fs::write(path, wanglib::encode_for(&build, "server").unwrap()).unwrap();
}

#[test]
fn native_host_checked_archive_replacement_retains_and_rolls_back_its_ceiling() {
    let owned = Scratch::new();
    let path = owned.archive();
    write(&path, Some(&["Assert", "Math"]), 1, false);
    let (first, observer) = ArchiveWatch::open_hosted_native(&path, true).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load_hosted_archive(first).unwrap();
    let first = vm.project().unwrap().clone();
    let slot = vm.reload_slot();
    let mut observer = observer.unwrap();

    let mut offer = |permitted, step, fail| {
        write(&path, permitted, step, fail);
        let mut queued = false;
        poll_hosted_replacement(&path, &mut observer, &slot, || false, |_| queued = true).unwrap();
        assert!(queued, "valid independently checked candidate should enter the mailbox");
    };
    assert_eq!(vm.run().unwrap(), 11);

    // Io is unused metadata; the offered image only changes scalar arithmetic.
    offer(Some(&["Assert", "Math", "Io"]), 1000, false);
    assert_eq!(vm.run().unwrap(), 12);
    assert!(Arc::ptr_eq(&first, vm.project().unwrap()));
    assert_eq!(vm.reload_count, 0);
    assert!(vm.host().take_err().contains("E_HOT_RELOAD_POLICY_WIDEN"));

    offer(Some(&["Assert"]), 1000, true);
    assert_eq!(vm.run().unwrap(), 13);
    assert!(Arc::ptr_eq(&first, vm.project().unwrap()));
    assert_eq!(vm.reload_count, 0);
    assert!(vm.host().take_err().contains("assertion failed"));

    // The failed candidate must not leave its narrower policy installed.
    offer(Some(&["Assert", "Math"]), 10, false);
    assert_eq!(vm.run().unwrap(), 23);
    assert_eq!(vm.reload_count, 1);
    assert!(vm.host().take_err().is_empty());
    offer(Some(&["Assert"]), 100, false);
    assert_eq!(vm.run().unwrap(), 123);
    assert_eq!(vm.reload_count, 2);
    assert!(vm.host().take_err().is_empty());
    let narrow = vm.project().unwrap().clone();

    offer(None, 1000, false);
    assert_eq!(vm.run().unwrap(), 223);
    assert_eq!(vm.reload_count, 2);
    assert!(Arc::ptr_eq(&narrow, vm.project().unwrap()));
    let denied = vm.host().take_err();
    assert!(denied.contains("E_HOT_RELOAD_POLICY_WIDEN") && denied.contains("unrestricted"), "{denied}");
    assert!(vm.host().take_out().is_empty());
}

#[test]
fn native_host_c_once_accepts_an_ordinary_checked_scalar_archive() {
    let owned = Scratch::new();
    let path = owned.archive();
    write(&path, Some(&["Assert"]), 1, false);
    let path = CString::new(path.to_str().unwrap()).unwrap();
    assert_eq!(wang_host_run(path.as_ptr()), 11);
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn hosted_session_apply_rejects_candidate_outside_host_policy_and_keeps_old_generation() {
    use std::collections::BTreeMap;
    use wang_core::interp::HostedArchiveSession;
    use wang_core::manifest::ModulePolicy;

    fn image(body: &str) -> Vec<u8> {
        let program = build_sources(
            "main.wang",
            &[("main.wang".into(), format!("pub fn tick() -> int32 {{ {body} }}"))],
        )
        .unwrap();
        let build = Build::from_checked(program, ".".into(), "session-policy", "1");
        wanglib::encode_for(&build, "server").unwrap()
    }

    let host = ModulePolicy {
        allow: vec!["Assert".to_owned(), "Math".to_owned()],
        deny: Vec::new(),
        profiles: BTreeMap::new(),
    };
    let first = image("return 11;");
    let candidate = image("Io.Println(\"candidate\"); return 22;");

    let mut session =
        HostedArchiveSession::open_with_policy(BufferHost::new(), &first, "tick", Some(&host)).unwrap();
    assert_eq!(session.step().unwrap(), 11);

    let rejected = session.apply(&candidate).unwrap_err();
    assert!(
        rejected.iter().any(|d| d.code.as_deref() == Some("E_MODULE_DENIED")),
        "{rejected:?}"
    );

    // The refused candidate must not replace the running generation.
    assert_eq!(session.step().unwrap(), 11);
}
