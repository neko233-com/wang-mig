//! Caller-driven game-loop session over a `WANGWBC1` module.
//!
//! The session owns one VM, installs a validated WBC archive once, and calls
//! one exported zero-argument `() -> int32` function per step. Candidates
//! passed to [`HostedArchiveSession::apply`] are decoded and checked before
//! installation; a rejected candidate leaves the installed generation intact.
//! Hot globals survive a committed replacement through the WBC reload path.

use std::collections::BTreeSet;

use sha2::{Digest, Sha256};
use wang_core::host::Host;
use wang_core::hybrid::{ExportKind, Lib2Error, Lib2Image, MethodFlags, TypeRef};
use crate::policy::HostPolicy;
use wang_core::Diagnostic;
use wang_core::Span;
use wang_core::Value;
use wang_core::Vm;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostedArchiveUpdate {
    Unchanged,
    Committed,
}

/// Caller-owned WBC session for a game loop that invokes one checked
/// `pub fn name() -> int32` between updates. It owns one VM and has no
/// filesystem watcher, main restart, or raw `Value` API.
pub struct HostedArchiveSession<H: Host> {
    entry: String,
    export: String,
    installed: [u8; 32],
    allowed_paths: Vec<String>,
    vm: Option<Vm<H>>,
}

impl<H: Host> HostedArchiveSession<H> {
    /// Cold-load a caller-trusted `WANGWBC1` archive after checking the entry.
    /// Legacy `WANGLIB\x01` source archives and `WANGLIB\x02` containers are
    /// rejected before any VM installation.
    pub fn open(host: H, bytes: &[u8], entry: &str) -> Result<Self, Vec<Diagnostic>> {
        Self::open_with_modules(host, bytes, entry, None)
    }

    /// Cold-load a caller-trusted WBC archive under an explicit module
    /// allow-list. The same policy is enforced for every later `apply`.
    pub fn open_with_modules(
        host: H,
        bytes: &[u8],
        entry: &str,
        allowed_modules: Option<&BTreeSet<String>>,
    ) -> Result<Self, Vec<Diagnostic>> {
        Self::open_inner(
            host,
            bytes,
            entry,
            allowed_modules.cloned(),
            None,
            Vec::new(),
        )
    }

    /// Cold-load a caller-trusted WBC archive under a host manifest policy:
    /// module allow set, profile name for diagnostics, and filesystem path
    /// allowlist for the WBC static path list. The same policy is enforced on
    /// every later `apply`.
    pub fn open_with_policy(
        host: H,
        bytes: &[u8],
        entry: &str,
        policy: &HostPolicy,
    ) -> Result<Self, Vec<Diagnostic>> {
        policy
            .validate()
            .map_err(|message| error("E_HOSTED_ARCHIVE_POLICY", message))?;
        Self::open_inner(
            host,
            bytes,
            entry,
            policy.effective_modules(),
            policy.profile.clone(),
            policy.allowed_paths.clone(),
        )
    }

    fn open_inner(
        host: H,
        bytes: &[u8],
        entry: &str,
        allowed_modules: Option<BTreeSet<String>>,
        profile: Option<String>,
        allowed_paths: Vec<String>,
    ) -> Result<Self, Vec<Diagnostic>> {
        let image = decode_image(bytes)?;
        let export = resolve_entry(&image, entry)?;
        admit_static_paths(&allowed_paths, &image.static_paths)?;
        let installed: [u8; 32] = Sha256::digest(bytes).into();
        let mut vm = Vm::new(host);
        vm.set_allowed_modules(allowed_modules.as_ref());
        vm.set_host_profile(profile.as_deref());
        vm.load_hybrid_module(bytes).map_err(|failure| {
            error(
                "E_HOSTED_ARCHIVE_LOAD",
                format!("WBC load rejected: {}", failure.message),
            )
        })?;
        Ok(Self {
            entry: entry.to_owned(),
            export,
            installed,
            allowed_paths,
            vm: Some(vm),
        })
    }

    /// Install only between steps. A normal refusal leaves the current
    /// generation usable. Retrying the exact installed image is a no-op; a
    /// changed candidate must decode, resolve the same entry, and reload
    /// cleanly before it replaces the running module.
    pub fn apply(&mut self, bytes: &[u8]) -> Result<HostedArchiveUpdate, Vec<Diagnostic>> {
        let vm = self.vm.as_mut().ok_or_else(unavailable)?;
        let digest: [u8; 32] = Sha256::digest(bytes).into();
        if digest == self.installed {
            return Ok(HostedArchiveUpdate::Unchanged);
        }
        let image = decode_image(bytes)?;
        let export = resolve_entry(&image, &self.entry)?;
        admit_static_paths(&self.allowed_paths, &image.static_paths)?;
        vm.reload_hybrid_module(bytes).map_err(|failure| {
            error(
                "E_HOSTED_ARCHIVE_RELOAD",
                format!("WBC reload rejected: {}", failure.message),
            )
        })?;
        self.export = export;
        self.installed = digest;
        Ok(HostedArchiveUpdate::Committed)
    }

    /// Run the current checked entry exactly once. There is no automatic
    /// replay and no raw runtime object crosses the API.
    pub fn step(&mut self) -> Result<i32, Vec<Diagnostic>> {
        let vm = self.vm.as_mut().ok_or_else(unavailable)?;
        let value = vm.call_hybrid_export(&self.export, &[]).map_err(|failure| {
            error(
                "E_HOSTED_ARCHIVE_STEP",
                format!("WBC execution failed: {}", failure.message),
            )
        })?;
        match value {
            Value::Int(raw) => i32::try_from(raw).map_err(|_| bad_entry()),
            Value::UInt(raw) => i32::try_from(raw).map_err(|_| bad_entry()),
            Value::Bool(flag) => Ok(i32::from(flag)),
            _ => Err(bad_entry()),
        }
    }

    /// The exact installed archive image, never a decoded-but-refused
    /// candidate.
    pub fn installed_image(&self) -> Option<[u8; 32]> {
        self.vm.as_ref().map(|_| self.installed)
    }
}

fn admit_static_paths(allowed_paths: &[String], paths: &[String]) -> Result<(), Vec<Diagnostic>> {
    HostPolicy {
        modules: None,
        profile: None,
        allowed_paths: allowed_paths.to_vec(),
    }
    .admit_static_paths(paths)
    .map_err(|message| error("E_MODULE_DENIED", message))
}

fn error(code: &str, message: impl Into<String>) -> Vec<Diagnostic> {
    vec![Diagnostic::error_code(None, Span::default(), code, message)]
}

fn unavailable() -> Vec<Diagnostic> {
    error(
        "E_HOSTED_ARCHIVE_UNAVAILABLE",
        "this hosted archive session no longer owns a usable VM",
    )
}

fn bad_entry() -> Vec<Diagnostic> {
    error(
        "E_HOSTED_ARCHIVE_ENTRY",
        "a hosted archive session needs a public synchronous zero-argument int32 WANGWBC1 export",
    )
}

fn decode_image(bytes: &[u8]) -> Result<Lib2Image, Vec<Diagnostic>> {
    Lib2Image::decode(bytes).map_err(|failure| {
        let message = match failure {
            Lib2Error::UnsupportedVersion(version) => format!(
                "legacy WANGLIB archive version {version} is not supported; expected a WANGWBC1 archive"
            ),
            Lib2Error::BadMagic => "expected a WANGWBC1 archive".to_owned(),
            other => format!("WBC archive rejected: {other}"),
        };
        error("E_HOSTED_ARCHIVE_BYTES", message)
    })
}

fn resolve_entry(image: &Lib2Image, entry: &str) -> Result<String, Vec<Diagnostic>> {
    let mut resolved: Option<String> = None;
    for export in &image.image.exports {
        if export.kind != ExportKind::Method {
            continue;
        }
        let simple = export
            .name
            .rsplit_once('.')
            .map_or(export.name.as_str(), |(_, name)| name);
        if export.name != entry && simple != entry {
            continue;
        }
        let Some(method) = image
            .image
            .methods
            .iter()
            .find(|method| method.handle.0 == export.handle)
        else {
            continue;
        };
        let valid = method.params.is_empty()
            && method.ret == TypeRef::I32
            && method.code.is_some()
            && !method.flags.contains(MethodFlags::SOURCE_ONLY);
        if !valid {
            continue;
        }
        if resolved.is_some() {
            return Err(error(
                "E_HOSTED_ARCHIVE_ENTRY",
                format!("WANGWBC1 entry `{entry}` is ambiguous"),
            ));
        }
        resolved = Some(export.name.clone());
    }
    resolved.ok_or_else(bad_entry)
}
