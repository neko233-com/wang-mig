//! Native host runtime for `.wanglib` business modules.
//!
//! The library is intentionally a `cdylib`: an AOT binary can load it at
//! runtime and delegate a business module to the interpreter without making
//! the AOT binary itself depend on the `wang` CLI. The AOT executable remains
//! native; only the replaceable business module is interpreted.
//!
//! C ABI:
//! - `wang_host_run(path)` — install and run once.
//! - `wang_host_run_watch(path)` — install and watch the file, replacing the
//!   whole module in-process when the archive changes. Schema-incompatible
//!   archives are rejected at load time; the VM rolls back and the old module
//!   keeps serving in the same process.
//! - `wang_host_abi_version()` — ABI version, `1`.
//!
//! The separately opted-in Rust archive runner reports scoped Wang worker
//! and watcher shutdown. The C entry points do not use that role.

use std::ffi::CStr;
use std::os::raw::c_char;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use wang_core::host::StdHost;
pub use wang_core::interp::{OwnedArchiveRunOutcome, OwnedArchiveStop};
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub use wang_core::interp::{HostedArchiveSession, HostedArchiveUpdate};
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod session_abi;
#[cfg(not(target_arch = "wasm32"))]
use wang_core::interp::{LoadFailure, OwnedWorkerShutdown};
use wang_core::interp::ReloadSlot;
use wang_core::wanglib::{self, ArchiveWatch, LibPackage};
#[cfg(not(target_arch = "wasm32"))]
use wang_core::wanglib::ObservedArchive;
use wang_core::Vm;

pub mod verified_requests;
pub use verified_requests::{open_configured_request_service, open_verified_request_service};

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

fn open_host(path: &Path) -> Result<wanglib::LibPackage, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    wanglib::open_bytes_for_consumer(&bytes, wanglib::ArchiveConsumer::NativePlugin)
}


fn installation_message(first: &LibPackage) -> String {
    format!(
        "installed {} v{} ({} module(s), entry {})",
        first.name, first.display_version(), first.program.modules.len(), first.entry
    )
}

fn load_and_run(path: &Path, watch: bool) -> i32 {
    let (first, observer) = match ArchiveWatch::open_hosted_native(path, watch) {
        Ok(initial) => initial,
        Err(error) => {
            report(error);
            return 2;
        }
    };
    report(installation_message(first.package()));
    let mut vm = Vm::new(StdHost::with_args(Vec::new()));
    if let Err(diagnostics) = vm.load_hosted_archive(first) {
        report(format!("load rejected: {:?}", diagnostics));
        return 3;
    }
    run_after_initial(path, &mut vm, observer, false, None, run).0
}

fn poll_hosted_replacement(
    path: &Path,
    observer: &mut ArchiveWatch,
    slot: &ReloadSlot,
    stopping: impl FnMut() -> bool,
    queued: impl FnOnce(&LibPackage),
) -> Result<(), String> {
    observer.poll_hosted_native_reload_until_stopped(path, slot, stopping, queued)
}

// Both entry roles use the same real watcher. The legacy C role retains its
// existing precedence; the owned role never masks a prior nonzero outcome.
fn run_after_initial(
    path: &Path, vm: &mut Vm<StdHost>, observer: Option<ArchiveWatch>, owned: bool,
    owner_stop: Option<&OwnedArchiveStop>, run_vm: impl FnOnce(&mut Vm<StdHost>) -> i32,
) -> (i32, bool) {
    let Some(mut observer) = observer else {
        return (run_vm(vm), false);
    };
    let slot = vm.reload_slot();
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    thread::scope(|scope| {
        let watcher = thread::Builder::new().name("wang-archive".into()).spawn_scoped(scope, move || {
            report(format!("watching {}; replace it to hot-swap", path.display()));
            let stopping = || owner_stop.is_some_and(OwnedArchiveStop::is_requested)
                || !matches!(stopped.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty));
            while !stopping() && matches!(stopped.recv_timeout(Duration::from_millis(200)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout))
            {
                if stopping() { break; }
                if owned {
                    let next = observer.poll_owned_native_reload_until_stopped(
                        path, &slot, stopping, |package|
                            format!("queued replacement: {} v{}", package.name, package.display_version()),
                    );
                    if stopping() { break; }
                    match next {
                        Ok(Some(notice)) => report(notice),
                        Ok(None) => {}
                        Err(error) => report(format!("hot-swap rejected: {error}")),
                    }
                } else {
                    let next = poll_hosted_replacement(path, &mut observer, &slot, stopping, |package| {
                        report(format!("queued replacement: {} v{}", package.name, package.display_version()));
                    });
                    if stopping() { break; }
                    if let Err(error) = next {
                        report(format!("hot-swap rejected: {error}"));
                    }
                }
            }
        });
        let watcher = match watcher {
            Ok(handle) => handle,
            Err(error) => {
                report(format!("cannot start archive watcher: {error}"));
                return (5, false);
            }
        };
        let code = run_vm(vm);
        drop(stop);
        if watcher.join().is_err() {
            report("archive watcher failed");
            return (if owned && code != 0 { code } else { 5 }, false);
        }
        (code, true)
    })
}

fn run(vm: &mut Vm<StdHost>) -> i32 {
    match vm.run() {
        Ok(code) => code,
        Err(diagnostics) => {
            report(format!("runtime error: {:?}", diagnostics));
            4
        }
    }
}

/// Result for the explicit Rust owner role, not a native module unload token.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub struct OwnedArchiveCompletion {
    pub exit_code: i32,
    /// Scoped logical-and-OS worker boundary, or no receipt if no VM opened
    /// or an owned boundary could not be established.
    pub workers: Option<OwnedWorkerShutdown>,
    /// True only for a watcher that successfully joined before returning.
    pub watcher_joined: bool,
}

#[cfg(not(target_arch = "wasm32"))]
enum OwnedArchiveInput {
    Once(LibPackage),
    Watched(ObservedArchive),
}

#[cfg(not(target_arch = "wasm32"))]
impl OwnedArchiveInput {
    fn package(&self) -> &LibPackage {
        match self {
            Self::Once(package) => package,
            Self::Watched(archive) => archive.package(),
        }
    }

    fn install<H: wang_core::host::Host>(self, vm: &mut Vm<H>) -> Result<(), LoadFailure> {
        // The native plugin host has no Wang project manifest of its own, so
        // there is no host module policy to apply; the archive's own ceiling
        // remains the admission gate.
        match self {
            Self::Once(package) => vm.load_owned_archive_package_with_host(package, None, None),
            Self::Watched(archive) => vm.load_owned_observed_archive_with_host(archive, None, None),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn open_owned_initial(path: &Path, watch: bool) -> Result<(OwnedArchiveInput, Option<ArchiveWatch>), String> {
    if watch {
        let (first, observer) = ArchiveWatch::open_owned_native(path)?;
        Ok((OwnedArchiveInput::Watched(first), Some(observer)))
    } else {
        open_host(path).map(|package| (OwnedArchiveInput::Once(package), None))
    }
}

/// Run a caller-trusted local native-plugin archive on this owning thread.
/// Cold initializers cannot launch Wang workers in this role; put such
/// launches in main. The checked image's capability ceiling can narrow but
/// cannot widen through a replacement. A watched image equal to the committed
/// archive does not restart the live root. On normal completion, owned workers are joined. This
/// can wait for accepted finite work and does not certify TCP, FFI, host
/// callback or caller TLS shutdown, or authorize unloading a DLL.
#[cfg(not(target_arch = "wasm32"))]
pub fn run_owned_archive(path: &Path, watch: bool) -> OwnedArchiveCompletion {
    match open_owned_initial(path, watch) {
        Ok((first, observer)) => run_owned_initial(path, first, observer),
        Err(error) => {
            report(error);
            OwnedArchiveCompletion { exit_code: 2, workers: None, watcher_joined: false }
        }
    }
}

/// Outcome and joined ownership boundary for an opt-in controlled Rust archive.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub struct ControlledArchiveCompletion {
    pub outcome: OwnedArchiveRunOutcome,
    pub workers: Option<OwnedWorkerShutdown>,
    pub watcher_joined: bool,
}

/// Run on the owning thread until ordinary exit or a caller stop is observed at
/// the current root's restartable boundary. Use a fresh signal per invocation.
/// Already accepted finite work drains unmodified, including nested callbacks
/// that finish of their own accord. This operation grants no deadline or
/// preemption of nested/host/foreign code and is not a native unload receipt.
#[cfg(not(target_arch = "wasm32"))]
pub fn run_owned_archive_until(
    path: &Path, watch: bool, stop: &OwnedArchiveStop,
) -> ControlledArchiveCompletion {
    match open_owned_initial(path, watch) {
        Ok((first, observer)) => run_owned_initial_controlled(path, first, observer, Some(stop)),
        Err(error) => {
            report(error);
            ControlledArchiveCompletion {
                outcome: OwnedArchiveRunOutcome::Exited(2), workers: None, watcher_joined: false,
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn run_owned_initial(path: &Path, first: OwnedArchiveInput, observer: Option<ArchiveWatch>) -> OwnedArchiveCompletion {
    let result = run_owned_initial_controlled(path, first, observer, None);
    let exit_code = match result.outcome {
        OwnedArchiveRunOutcome::Exited(code) => code,
        OwnedArchiveRunOutcome::StoppedByOwner => 5,
    };
    OwnedArchiveCompletion { exit_code, workers: result.workers, watcher_joined: result.watcher_joined }
}

#[cfg(not(target_arch = "wasm32"))]
fn run_owned_initial_controlled(
    path: &Path, first: OwnedArchiveInput, observer: Option<ArchiveWatch>, stop: Option<&OwnedArchiveStop>,
) -> ControlledArchiveCompletion {
    let greeting = installation_message(first.package());
    let mut vm = Vm::new(StdHost::with_args(Vec::new()));
    let mut stopped_by_owner = false;
    let (mut exit_code, watcher_joined) = match first.install(&mut vm) {
        Ok(()) => {
            report(greeting);
            // This returns after Vm::run's accepted graph drain (or before
            // admission on watcher/entry failure) and after watcher join.
            run_after_initial(path, &mut vm, observer, true, stop, |vm| {
                let Some(stop) = stop else { return run(vm); };
                match vm.run_owned_archive_until(stop) {
                    Ok(OwnedArchiveRunOutcome::Exited(code)) => code,
                    Ok(OwnedArchiveRunOutcome::StoppedByOwner) => {
                        stopped_by_owner = true;
                        0
                    }
                    Err(diagnostics) => {
                        report(format!("runtime error: {:?}", diagnostics));
                        4
                    }
                }
            })
        }
        Err(failure) => {
            let diagnostics = match failure {
                LoadFailure::Preflight(diags) | LoadFailure::Initialization(diags) => diags,
            };
            report(format!("load rejected: {}", wang_core::render_diagnostics(&diagnostics)));
            // The owned cold phase refused all worker starts, including an
            // indirect start, before a job/timer admission. No watcher was started.
            (3, false)
        }
    };
    let workers = vm.finish_owned_workers();
    if !workers.is_some_and(|receipt| receipt.panicked == 0) {
        report("owned worker shutdown did not finish normally");
        if exit_code == 0 { exit_code = 5; }
    }
    let outcome = if stopped_by_owner && exit_code == 0 {
        OwnedArchiveRunOutcome::StoppedByOwner
    } else {
        OwnedArchiveRunOutcome::Exited(exit_code)
    };
    ControlledArchiveCompletion { outcome, workers, watcher_joined }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod owned_tests;

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod hosted_archive_policy_tests;

/// Install and run a `.wanglib` once.
#[no_mangle]
pub extern "C" fn wang_host_run(path: *const c_char) -> i32 {
    match path_from_c(path) {
        Some(path) => load_and_run(&path, false),
        None => {
            report("null path");
            1
        }
    }
}

/// Install and run a `.wanglib`, watching the archive for whole-module
/// replacement. The new checked program is installed in the same VM;
/// this does not replace the containing native host library.
#[no_mangle]
pub extern "C" fn wang_host_run_watch(path: *const c_char) -> i32 {
    match path_from_c(path) {
        Some(path) => load_and_run(&path, true),
        None => {
            report("null path");
            1
        }
    }
}

#[no_mangle]
pub extern "C" fn wang_host_abi_version() -> u32 {
    ABI_VERSION
}
