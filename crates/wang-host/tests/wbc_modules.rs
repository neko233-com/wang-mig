use std::ffi::{CString};
use std::fs;
use std::os::raw::c_char;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use wang_core::driver::{build_sources, Build};
use wang_core::wanglib::ArchiveTarget;
use wang_host::{wang_host_run, wang_host_run_with_modules};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn fixture_with_source(source: &str) -> (PathBuf, CString) {
    let path = std::env::temp_dir().join(format!(
        "wang-host-modules-{}-{}.wanglib",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let project = build_sources(
        "main.wang",
        &[("main.wang".into(), source.into())],
    )
    .unwrap();
    let build = Build::from_checked(project, PathBuf::from("."), "host-modules", "0.1.0");
    let (_image, bytes, report) =
        wang_core::hybrid::build::build_wbc_executable(&build, ArchiveTarget::Server).unwrap();
    assert!(report.aot_only.is_empty(), "{:?}", report.aot_only);
    fs::write(&path, &bytes).unwrap();
    let c_path = CString::new(path.to_string_lossy().as_bytes()).unwrap();
    (path, c_path)
}

fn fixture() -> (PathBuf, CString) {
    fixture_with_source("fn main() -> int32 { Io.Println(\"host-io\"); return 7; }")
}

fn module_ptrs(modules: &[CString]) -> Vec<*const c_char> {
    modules.iter().map(|module| module.as_ptr()).collect()
}

#[test]
fn host_c_entry_enforces_wbc_module_allow_list_before_install() {
    let (path, c_path) = fixture();
    let allowed = [CString::new("Io").unwrap()];
    let pointers = module_ptrs(&allowed);
    let code = unsafe {
        wang_host_run_with_modules(c_path.as_ptr(), pointers.as_ptr(), pointers.len())
    };
    assert_eq!(code, 7);

    let denied = [CString::new("Net").unwrap()];
    let denied_ptrs = module_ptrs(&denied);
    let code = unsafe {
        wang_host_run_with_modules(c_path.as_ptr(), denied_ptrs.as_ptr(), denied_ptrs.len())
    };
    assert_eq!(code, 3, "capability denial must reject before running main");

    // Unrestricted legacy-compatible entry still runs with no policy input.
    assert_eq!(wang_host_run(c_path.as_ptr()), 7);
    let _ = fs::remove_file(path);
}

#[test]
fn host_c_entry_rejects_invalid_allow_lists() {
    let (path, c_path) = fixture();
    let null_entry: [*const c_char; 1] = [std::ptr::null()];
    let code = unsafe {
        wang_host_run_with_modules(c_path.as_ptr(), null_entry.as_ptr(), null_entry.len())
    };
    assert_eq!(code, 1);
    let _ = fs::remove_file(path);
}

#[test]
fn hosted_session_enforces_module_allow_list_for_open_and_apply() {
    use std::collections::BTreeSet;
    use wang_core::host::StdHost;
    use wang_host::HostedArchiveSession;

    let (path, _c_path) = fixture();
    let bytes = fs::read(&path).unwrap();
    let denied = BTreeSet::from(["Net".to_string()]);
    let error = HostedArchiveSession::open_with_modules(
        StdHost::with_args(Vec::new()),
        &bytes,
        "main",
        Some(&denied),
    )
    .err()
    .expect("capability policy must reject before installation");
    assert!(error.iter().any(|diag| diag.message.contains("Io")), "{error:?}");

    let allowed = BTreeSet::from(["Io".to_string()]);
    let mut session = HostedArchiveSession::open_with_modules(
        StdHost::with_args(Vec::new()),
        &bytes,
        "main",
        Some(&allowed),
    )
    .unwrap();
    assert_eq!(session.step().unwrap(), 7);
    let _ = fs::remove_file(path);
}

#[test]
fn hosted_session_enforces_host_manifest_policy_profile_and_static_paths() {
    use std::collections::BTreeMap;
    use wang_core::host::StdHost;
    use wang_core::manifest::{ModulePolicy, ModuleProfile};
    use wang_host::{HostedArchiveSession, HostPolicy};

    let (path, _c_path) = fixture_with_source(
        "fn main() -> int32 { let ok = Fs.Exists(\"data/save.json\"); Io.Println(\"path-ok\"); return 7; }",
    );
    let bytes = fs::read(&path).unwrap();

    let denied_modules = HostPolicy {
        modules: Some(ModulePolicy {
            allow: vec!["Net".into()],
            deny: vec![],
            profiles: BTreeMap::from([(
                "hostprod".to_string(),
                ModuleProfile { allow: vec!["Net".into()], deny: vec![] },
            )]),
        }),
        profile: Some("hostprod".into()),
        allowed_paths: vec!["data".into()],
    };
    let error = HostedArchiveSession::open_with_policy(
        StdHost::with_args(Vec::new()),
        &bytes,
        "main",
        &denied_modules,
    )
    .err()
    .expect("host module policy must reject before installation");
    assert!(
        error.iter().any(|diag| {
            diag.message.contains("not allowed by profile `hostprod`")
                && (diag.message.contains("`Fs`") || diag.message.contains("`Io`"))
        }),
        "{error:?}"
    );

    let allowed = HostPolicy {
        modules: Some(ModulePolicy {
            allow: vec!["Io".into(), "Fs".into()],
            deny: vec![],
            profiles: BTreeMap::from([(
                "hostprod".to_string(),
                ModuleProfile { allow: vec!["Io".into(), "Fs".into()], deny: vec![] },
            )]),
        }),
        profile: Some("hostprod".into()),
        allowed_paths: vec!["data".into()],
    };
    let mut session = HostedArchiveSession::open_with_policy(
        StdHost::with_args(Vec::new()),
        &bytes,
        "main",
        &allowed,
    )
    .unwrap();
    assert_eq!(session.step().unwrap(), 7);

    // A candidate whose static path escapes the host path allowlist is rejected
    // while the installed generation keeps serving.
    let (denied_path, _) = fixture_with_source(
        "fn main() -> int32 { let ok = Fs.Exists(\"secrets/key.txt\"); return 9; }",
    );
    let denied_bytes = fs::read(&denied_path).unwrap();
    let error = session.apply(&denied_bytes).err().expect("static path policy must reject apply");
    assert!(
        error.iter().any(|diag| diag.message.contains("secrets/key.txt")),
        "{error:?}"
    );
    assert_eq!(session.step().unwrap(), 7, "rejected candidate must keep the old generation");
    let _ = fs::remove_file(path);
    let _ = fs::remove_file(denied_path);
}

#[test]
fn host_c_policy_entry_and_session_enforce_profile_and_static_paths() {
    use wang_host::{
        wang_host_run_with_policy, wang_host_session_create_with_policy,
        wang_host_session_drop, wang_host_session_tick,
    };

    let (path, c_path) = fixture_with_source(
        "fn main() -> int32 { let ok = Fs.Exists(\"data/save.json\"); Io.Println(\"path-ok\"); return 7; }",
    );
    let modules = [CString::new("Io").unwrap(), CString::new("Fs").unwrap()];
    let module_c_ptrs = module_ptrs(&modules);
    let profile = CString::new("hostprod").unwrap();
    let allowed_paths = [CString::new("data").unwrap()];
    let allowed_path_ptrs = module_ptrs(&allowed_paths);
    let code = unsafe {
        wang_host_run_with_policy(
            c_path.as_ptr(),
            module_c_ptrs.as_ptr(),
            module_c_ptrs.len(),
            profile.as_ptr(),
            allowed_path_ptrs.as_ptr(),
            allowed_path_ptrs.len(),
        )
    };
    assert_eq!(code, 7);

    let denied_paths = [CString::new("secrets").unwrap()];
    let denied_path_ptrs = module_ptrs(&denied_paths);
    let code = unsafe {
        wang_host_run_with_policy(
            c_path.as_ptr(),
            module_c_ptrs.as_ptr(),
            module_c_ptrs.len(),
            profile.as_ptr(),
            denied_path_ptrs.as_ptr(),
            denied_path_ptrs.len(),
        )
    };
    assert_eq!(code, 3, "static path outside host allowlist must reject before running main");

    let denied_modules = [CString::new("Net").unwrap()];
    let denied_module_ptrs = module_ptrs(&denied_modules);
    let code = unsafe {
        wang_host_run_with_policy(
            c_path.as_ptr(),
            denied_module_ptrs.as_ptr(),
            denied_module_ptrs.len(),
            profile.as_ptr(),
            allowed_path_ptrs.as_ptr(),
            allowed_path_ptrs.len(),
        )
    };
    assert_eq!(code, 3, "host profile must reject before running main");

    let archive = fs::read(&path).unwrap();
    let entry = b"main";
    let mut token = 0u64;
    let status = unsafe {
        wang_host_session_create_with_policy(
            archive.as_ptr(), archive.len(), entry.as_ptr(), entry.len(),
            module_c_ptrs.as_ptr() as *const *const u8, [2usize, 2].as_ptr(), 2,
            profile.as_ptr() as *const u8, profile.as_bytes().len(),
            allowed_path_ptrs.as_ptr() as *const *const u8, [4usize].as_ptr(), 1,
            &mut token,
        )
    };
    assert_eq!(status, 0);
    let mut value = 0i32;
    assert_eq!(unsafe { wang_host_session_tick(token, &mut value) }, 0);
    assert_eq!(value, 7);
    assert_eq!(wang_host_session_drop(token), 0);

    let mut denied_token = 0u64;
    let status = unsafe {
        wang_host_session_create_with_policy(
            archive.as_ptr(), archive.len(), entry.as_ptr(), entry.len(),
            module_c_ptrs.as_ptr() as *const *const u8, [2usize, 2].as_ptr(), 2,
            profile.as_ptr() as *const u8, profile.as_bytes().len(),
            denied_path_ptrs.as_ptr() as *const *const u8, [7usize].as_ptr(), 1,
            &mut denied_token,
        )
    };
    assert_eq!(status, -4, "denied static path must be REJECTED");
    assert_eq!(denied_token, 0);
    let _ = fs::remove_file(path);
}

#[test]
fn c_session_create_with_modules_enforces_allow_list() {
    use wang_host::{
        wang_host_session_create_with_modules, wang_host_session_drop,
        wang_host_session_tick,
    };

    let (path, _c_path) = fixture();
    let archive = fs::read(&path).unwrap();
    let entry = b"main";
    let mut token = 0u64;
    let denied = b"Net";
    let denied_ptrs = [denied.as_ptr()];
    let denied_lens = [denied.len()];
    let status = unsafe {
        wang_host_session_create_with_modules(
            archive.as_ptr(), archive.len(), entry.as_ptr(), entry.len(),
            denied_ptrs.as_ptr(), denied_lens.as_ptr(), 1, &mut token,
        )
    };
    assert_eq!(status, -4, "denied capability must be REJECTED");
    assert_eq!(token, 0);

    let allowed = b"Io";
    let allowed_ptrs = [allowed.as_ptr()];
    let allowed_lens = [allowed.len()];
    let status = unsafe {
        wang_host_session_create_with_modules(
            archive.as_ptr(), archive.len(), entry.as_ptr(), entry.len(),
            allowed_ptrs.as_ptr(), allowed_lens.as_ptr(), 1, &mut token,
        )
    };
    assert_eq!(status, 0);
    let mut value = 0i32;
    assert_eq!(unsafe { wang_host_session_tick(token, &mut value) }, 0);
    assert_eq!(value, 7);
    assert_eq!(wang_host_session_drop(token), 0);

    let mut invalid_token = 0u64;
    let status = unsafe {
        wang_host_session_create_with_modules(
            archive.as_ptr(), archive.len(), entry.as_ptr(), entry.len(),
            std::ptr::null(), std::ptr::null(), 1, &mut invalid_token,
        )
    };
    assert_eq!(status, -1);
    let _ = fs::remove_file(path);
}
