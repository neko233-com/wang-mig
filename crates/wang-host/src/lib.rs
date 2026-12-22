//! Native host runtime for binary Wang modules (`WANGWBC1`).
//!
//! The library is intentionally a `cdylib`: an AOT binary can load it at
//! runtime and delegate a business module to the interpreter without making
//! the AOT binary itself depend on the `wang` CLI. The AOT executable remains
//! native; only the replaceable business module is interpreted.
//!
//! C ABI:
//! - `wang_host_run(path)` — load and run a `WANGWBC1` archive once.
//! - `wang_host_run_watch(path)` — load and watch the file, replacing the
//!   whole module in-process when a changed `WANGWBC1` archive validates.
//!   Invalid candidates are rejected at load time; the running generation
//!   keeps serving.
//! - `wang_host_abi_version()` — ABI version, `1`.
//!
//! Every host entry point accepts only `WANGWBC1`. Legacy `WANGLIB\x01`
//! source archives and `WANGLIB\x02` containers are rejected before install.
//! The optional additive C session ABI and [`HostedArchiveSession`] expose a
//! caller-driven WBC game-loop session over the same WBC loader.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CStr;
use std::os::raw::c_char;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use wang_core::host::StdHost;
use wang_core::manifest::{ModulePolicy, ModuleProfile};
use wang_core::Vm;

pub mod verified_requests;
pub use verified_requests::{open_configured_request_service, open_verified_request_service};

mod policy;
pub use policy::HostPolicy;

mod wbc_session;
pub use wbc_session::{HostedArchiveSession, HostedArchiveUpdate};

#[cfg(not(target_arch = "wasm32"))]
mod session_abi;
#[cfg(not(target_arch = "wasm32"))]
pub use session_abi::{
    wang_host_session_abi_version, wang_host_session_apply, wang_host_session_create,
    wang_host_session_create_with_modules, wang_host_session_create_with_policy,
    wang_host_session_drop, wang_host_session_tick,
};

pub const ABI_VERSION: u32 = 1;

fn path_from_c(raw: *const c_char) -> Option<PathBuf> {
    if raw.is_null() {
        return None;
    }
    let text = unsafe { CStr::from_ptr(raw) }.to_string_lossy();
    if text.is_empty() {
        None
    } else {
        Some(PathBuf::from(text.as_ref()))
    }
}

fn report(message: impl AsRef<str>) {
    eprintln!("[wang-host] {}", message.as_ref());
}

fn run_wbc_archive(
    path: &Path,
    bytes: &[u8],
    watch: bool,
    allowed_modules: Option<&BTreeSet<String>>,
    host_policy: Option<&HostPolicy>,
) -> i32 {
    let image = match wang_core::hybrid::Lib2Image::decode(bytes) {
        Ok(image) => image,
        Err(error) => {
            report(format!("WBC decode rejected: {error}"));
            return 2;
        }
    };
    if let Some(policy) = host_policy {
        if let Err(message) = policy.validate() {
            report(format!("host policy rejected: {message}"));
            return 1;
        }
        if let Err(message) = policy.admit_static_paths(&image.static_paths) {
            report(format!("WBC static path policy rejected: {message}"));
            return 3;
        }
    }
    let main = image
        .image
        .methods
        .iter()
        .find(|method| method.name == "main" && method.code.is_some());
    let effective_modules = match host_policy {
        Some(policy) => policy.effective_modules(),
        None => allowed_modules.cloned(),
    };
    let mut vm = Vm::new(StdHost::with_args(Vec::new()));
    vm.set_allowed_modules(effective_modules.as_ref());
    vm.set_host_profile(host_policy.and_then(|policy| policy.profile.as_deref()));
    let summary = match vm.load_hybrid_module(bytes) {
        Ok(summary) => summary,
        Err(error) => {
            report(format!("WBC load rejected: {}", error.message));
            return 3;
        }
    };
    let Some(entry) = summary
        .exports
        .iter()
        .find(|name| name.ends_with(".main"))
        .or_else(|| summary.exports.iter().find(|name| name.as_str() == "main"))
        .cloned()
    else {
        report("WBC archive has no `main` export".to_string());
        return 3;
    };
    let args = match main.map(|method| method.params.len()) {
        Some(1) => vec![wang_core::Value::array(Vec::new())],
        _ => Vec::new(),
    };
    let watcher = if watch {
        match wang_core::wanglib::WbcArchiveWatch::open(path) {
            Ok((_, mut watcher)) => {
                let slot = vm.hybrid_reload_slot();
                let watched_path = path.to_path_buf();
                let (stop, stopped) = std::sync::mpsc::channel::<()>();
                let handle = match thread::Builder::new()
                    .name("wang-wbc-watch".into())
                    .spawn(move || {
                        report(format!("watching WBC archive {}", watched_path.display()));
                        loop {
                            match stopped.recv_timeout(Duration::from_millis(200)) {
                                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                            }
                            match watcher.poll(&watched_path) {
                                Ok(Some(next)) => {
                                    *slot.lock().expect("reload slot poisoned") = Some(next);
                                }
                                Ok(None) => {}
                                Err(error) => report(format!("WBC reload rejected: {error}")),
                            }
                        }
                    }) {
                    Ok(handle) => handle,
                    Err(error) => {
                        report(format!("cannot start WBC watcher: {error}"));
                        return 5;
                    }
                };
                Some((stop, handle))
            }
            Err(error) => {
                report(error);
                return 2;
            }
        }
    } else {
        None
    };
    let code = match vm.run_hybrid_main_watch(&entry, &args) {
        Ok(code) => code,
        Err(error) => {
            report(format!("WBC runtime error: {}", error.message));
            4
        }
    };
    if let Some((stop, handle)) = watcher {
        let _ = stop.send(());
        if handle.join().is_err() {
            report("WBC watcher failed".to_string());
            if code == 0 {
                return 5;
            }
        }
    }
    code
}

fn load_and_run(
    path: &Path,
    watch: bool,
    allowed_modules: Option<&BTreeSet<String>>,
) -> i32 {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            report(format!("{}: {error}", path.display()));
            return 2;
        }
    };
    if !bytes.starts_with(wang_core::hybrid::WBC_MAGIC) {
        report("host accepts only WANGWBC1 archives".to_string());
        return 2;
    }
    run_wbc_archive(path, &bytes, watch, allowed_modules, None)
}

fn load_and_run_with_policy(path: &Path, watch: bool, policy: &HostPolicy) -> i32 {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            report(format!("{}: {error}", path.display()));
            return 2;
        }
    };
    if !bytes.starts_with(wang_core::hybrid::WBC_MAGIC) {
        report("host accepts only WANGWBC1 archives".to_string());
        return 2;
    }
    run_wbc_archive(path, &bytes, watch, None, Some(policy))
}

/// Install and run a `WANGWBC1` archive once.
#[no_mangle]
pub extern "C" fn wang_host_run(path: *const c_char) -> i32 {
    match path_from_c(path) {
        Some(path) => load_and_run(&path, false, None),
        None => {
            report("null path");
            1
        }
    }
}

/// Install and run a `WANGWBC1` archive, watching the file for whole-module
/// replacement. Validated replacements are installed in the same VM at a
/// statement boundary; the containing native host library is not replaced.
#[no_mangle]
pub extern "C" fn wang_host_run_watch(path: *const c_char) -> i32 {
    match path_from_c(path) {
        Some(path) => load_and_run(&path, true, None),
        None => {
            report("null path");
            1
        }
    }
}

fn modules_from_c(modules: *const *const c_char, count: usize) -> Option<BTreeSet<String>> {
    if modules.is_null() {
        return if count == 0 { None } else { Some(BTreeSet::new()) };
    }
    let mut allowed = BTreeSet::new();
    let entries = unsafe { std::slice::from_raw_parts(modules, count) };
    for entry in entries {
        if entry.is_null() {
            return Some(BTreeSet::new());
        }
        let text = unsafe { CStr::from_ptr(*entry) }.to_string_lossy();
        if text.is_empty() || !allowed.insert(text.into_owned()) {
            return Some(BTreeSet::new());
        }
    }
    Some(allowed)
}

/// Install and run a `WANGWBC1` archive under an explicit module/capability
/// allow-list. A null/empty list keeps the default unrestricted host policy.
/// Denied capabilities fail before installation and return 3.
#[no_mangle]
pub unsafe extern "C" fn wang_host_run_with_modules(
    path: *const c_char,
    modules: *const *const c_char,
    module_count: usize,
) -> i32 {
    let Some(path) = path_from_c(path) else {
        report("null path");
        return 1;
    };
    let allowed = modules_from_c(modules, module_count);
    if allowed.as_ref().is_some_and(BTreeSet::is_empty) {
        report("invalid module allow-list".to_string());
        return 1;
    }
    load_and_run(&path, false, allowed.as_ref())
}

fn profile_from_c(profile: *const c_char) -> Result<Option<String>, String> {
    if profile.is_null() {
        return Ok(None);
    }
    let text = unsafe { CStr::from_ptr(profile) }.to_string_lossy();
    if text.is_empty() {
        return Ok(None);
    }
    if text.len() > 256 {
        return Err("host profile name exceeds 256 bytes".into());
    }
    Ok(Some(text.into_owned()))
}

fn paths_from_c(paths: *const *const c_char, count: usize) -> Result<Vec<String>, String> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if paths.is_null() || count > 1024 {
        return Err("invalid host path allowlist".into());
    }
    let entries = unsafe { std::slice::from_raw_parts(paths, count) };
    let mut out = Vec::with_capacity(count);
    for entry in entries {
        if entry.is_null() {
            return Err("invalid host path allowlist".into());
        }
        let text = unsafe { CStr::from_ptr(*entry) }.to_string_lossy();
        if text.is_empty() || text.len() > 4096 {
            return Err("invalid host path allowlist".into());
        }
        out.push(text.into_owned());
    }
    Ok(out)
}

/// Install and run a `WANGWBC1` archive under a host manifest policy:
/// module allow-list, optional profile name for diagnostics, and filesystem
/// path allowlist checked against the archive's static path list. Denied
/// capabilities/paths fail before installation and return 3.
#[no_mangle]
pub unsafe extern "C" fn wang_host_run_with_policy(
    path: *const c_char,
    modules: *const *const c_char,
    module_count: usize,
    profile: *const c_char,
    paths: *const *const c_char,
    path_count: usize,
) -> i32 {
    let Some(path) = path_from_c(path) else {
        report("null path");
        return 1;
    };
    let allowed = modules_from_c(modules, module_count);
    if allowed.as_ref().is_some_and(BTreeSet::is_empty) {
        report("invalid module allow-list".to_string());
        return 1;
    }
    let profile = match profile_from_c(profile) {
        Ok(profile) => profile,
        Err(message) => {
            report(message);
            return 1;
        }
    };
    let allowed_paths = match paths_from_c(paths, path_count) {
        Ok(paths) => paths,
        Err(message) => {
            report(message);
            return 1;
        }
    };
    let modules = allowed.map(|set| {
        let allow: Vec<String> = set.into_iter().collect();
        let profiles = profile
            .as_ref()
            .map(|name| {
                BTreeMap::from([(
                    name.clone(),
                    ModuleProfile { allow: allow.clone(), deny: Vec::new() },
                )])
            })
            .unwrap_or_default();
        ModulePolicy { allow, deny: Vec::new(), profiles }
    });
    let policy = HostPolicy { modules, profile, allowed_paths };
    load_and_run_with_policy(&path, false, &policy)
}

/// Watching variant of [`wang_host_run_with_modules`].
#[no_mangle]
pub unsafe extern "C" fn wang_host_run_watch_with_modules(
    path: *const c_char,
    modules: *const *const c_char,
    module_count: usize,
) -> i32 {
    let Some(path) = path_from_c(path) else {
        report("null path");
        return 1;
    };
    let allowed = modules_from_c(modules, module_count);
    if allowed.as_ref().is_some_and(BTreeSet::is_empty) {
        report("invalid module allow-list".to_string());
        return 1;
    }
    load_and_run(&path, true, allowed.as_ref())
}

#[no_mangle]
pub extern "C" fn wang_host_abi_version() -> u32 {
    ABI_VERSION
}
