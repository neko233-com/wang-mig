use super::*;

impl<H: Host> Vm<H> {
    /// Public C host cold initialization retains its ordinary phase and status
    /// behavior. Only the checked module policy is newly installed with it.
    #[doc(hidden)]
    pub fn load_hosted_archive(
        &mut self,
        checked: crate::wanglib::HostedArchive,
    ) -> Result<(), Vec<Diagnostic>> {
        self.load_hosted_archive_with_host(checked, None, None)
    }

    /// Native host archive admitted against the host project's module policy.
    /// The installed policy is the host/ceiling intersection; a denied module
    /// fails preflight with `E_MODULE_DENIED`.
    #[doc(hidden)]
    pub fn load_hosted_archive_with_host(
        &mut self,
        checked: crate::wanglib::HostedArchive,
        host_policy: Option<&crate::manifest::ModulePolicy>,
        profile: Option<&str>,
    ) -> Result<(), Vec<Diagnostic>> {
        let package = checked.package().clone();
        package
            .check_host_admission(host_policy, profile)
            .map_err(|message| {
                vec![Diagnostic::error_code(
                    None, Span::default(), "E_MODULE_DENIED", message,
                )]
            })?;
        let policy = ReloadPolicy::HostedArchive(package.host_admission_allowed(host_policy, profile));
        let (program, image) = checked.0.into_program();
        self.load_with_image(program, false, policy, Some(image))
    }

    /// Keep the C host's existing single mailbox and watcher behavior while
    /// retaining the verified policy through the VM's own safe point.
    #[doc(hidden)]
    pub fn publish_hosted_archive(slot: &ReloadSlot, checked: crate::wanglib::HostedArchive) {
        PendingReload::offer_hosted_archive(slot, checked);
    }
}

impl PendingReload {
    pub(crate) fn offer_hosted_archive(
        slot: &ReloadSlot,
        checked: crate::wanglib::HostedArchive,
    ) -> bool {
        let policy = ReloadPolicy::HostedArchive(checked.package().runtime_capability_ceiling());
        Self::offer_archive_with_policy(slot, checked.0, None, policy)
    }

    pub(crate) fn withdraw_hosted_archive_offer(slot: &ReloadSlot, rejected: [u8; 32]) {
        let obsolete = slot.lock().ok().and_then(|mut pending| {
            let candidate = pending.as_ref()?;
            if matches!(&candidate.policy, ReloadPolicy::HostedArchive(_))
                && candidate.archive_image.is_some_and(|image| image != rejected)
            {
                pending.take()
            } else {
                None
            }
        });
        // Destroy only an unconsumed ordinary host offer, outside the lock.
        drop(obsolete);
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub use idle::{HostedArchiveSession, HostedArchiveUpdate};

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod idle {
    use super::*;
    use crate::{types::IntTy, wanglib::HostedArchive};

    /// A synchronous result from the VM's commit boundary, not a queued offer.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum HostedArchiveUpdate {
        Unchanged,
        Committed,
    }

    /// Caller-owned, plain native-plugin archive for a game loop that invokes
    /// one checked `pub fn name() -> int32` between updates. Owns one VM and has
    /// no filesystem watcher, main restart, raw Value API, or publisher trust.
    pub struct HostedArchiveSession<H: Host> {
        entry: String,
        host_policy: Option<crate::manifest::ModulePolicy>,
        vm: Option<Vm<H>>,
    }

    impl<H: Host> HostedArchiveSession<H> {
        /// Cold-load the exact caller-trusted bytes after checking the entry.
        /// The legacy caller passes no host module policy (admission stays open
        /// beyond the archive's own ceiling).
        pub fn open(host: H, bytes: &[u8], entry: &str) -> Result<Self, Vec<Diagnostic>> {
            Self::open_with_policy(host, bytes, entry, None)
        }

        /// Cold-load with the host project's module policy saved for every later
        /// candidate reload. A denied module fails preflight and leaves the
        /// current generation untouched.
        pub fn open_with_policy(
            host: H,
            bytes: &[u8],
            entry: &str,
            host_policy: Option<&crate::manifest::ModulePolicy>,
        ) -> Result<Self, Vec<Diagnostic>> {
            let checked = Self::decode(bytes)?;
            Self::checked_entry(&checked.package().program, entry)?;
            checked
                .package()
                .check_host_admission(host_policy, None)
                .map_err(|message| {
                    vec![Diagnostic::error_code(None, Span::default(), "E_MODULE_DENIED", message)]
                })?;
            let mut vm = Vm::new(host);
            vm.load_hosted_archive_with_host(checked, host_policy, None)?;
            Ok(Self {
                entry: entry.into(),
                host_policy: host_policy.cloned(),
                vm: Some(vm),
            })
        }

        /// Install only between calls. On a normal refusal the same generation
        /// can still run; retrying the exact installed image is a no-op. The
        /// saved host policy re-admits every candidate before it can replace the
        /// running module.
        pub fn apply(&mut self, bytes: &[u8]) -> Result<HostedArchiveUpdate, Vec<Diagnostic>> {
            let vm = self.vm.as_ref().ok_or_else(Self::unavailable)?;
            // A bad read/decode or missing entry has not started candidate init.
            let checked = Self::decode(bytes)?;
            checked
                .package()
                .check_host_admission(self.host_policy.as_ref(), None)
                .map_err(|message| {
                    vec![Diagnostic::error_code(None, Span::default(), "E_MODULE_DENIED", message)]
                })?;
            let policy = ReloadPolicy::HostedArchive(
                checked.package().host_admission_allowed(self.host_policy.as_ref(), None),
            );
            let (project, image) = checked.0.into_program();
            if vm.installed_archive_image == Some(image) {
                return Ok(HostedArchiveUpdate::Unchanged);
            }
            Self::checked_entry(&project, &self.entry)?;
            Self::with_vm(&mut self.vm, |vm| {
                vm.load_with_image(project, true, policy, Some(image))?;
                Ok(HostedArchiveUpdate::Committed)
            })
        }

        /// Run the current checked entry exactly once. There is no automatic
        /// replay, and no raw host argument or runtime object crosses the API.
        pub fn step(&mut self) -> Result<i32, Vec<Diagnostic>> {
            let entry = &self.entry;
            Self::with_vm(&mut self.vm, |vm| {
                let module = vm.project.as_ref().ok_or_else(Self::unavailable)?.entry;
                let Value::Int(raw) = vm.run_function(module, entry, Vec::new())? else {
                    return Err(Self::bad_entry());
                };
                i32::try_from(raw).map_err(|_| Self::bad_entry())
            })
        }

        /// The exact installed image, never a received-but-refused candidate.
        pub fn installed_image(&self) -> Option<[u8; 32]> {
            self.vm.as_ref().and_then(|vm| vm.installed_archive_image)
        }

        fn with_vm<T>(
            slot: &mut Option<Vm<H>>,
            operation: impl FnOnce(&mut Vm<H>) -> Result<T, Vec<Diagnostic>>,
        ) -> Result<T, Vec<Diagnostic>> {
            // A Rust host panic is not a normal Wang rejection. If a caller
            // catches the unwind, do not permit reuse of a partial VM state.
            let mut vm = slot.take().ok_or_else(Self::unavailable)?;
            let result = operation(&mut vm);
            *slot = Some(vm);
            result
        }

        fn decode(bytes: &[u8]) -> Result<HostedArchive, Vec<Diagnostic>> {
            HostedArchive::from_native_bytes(bytes).map_err(|error| vec![Diagnostic::error_code(
                None, Span::default(), "E_HOSTED_ARCHIVE_BYTES", error,
            )])
        }

        fn checked_entry(project: &CheckedProject, name: &str) -> Result<(), Vec<Diagnostic>> {
            let key = format!("m{}::{name}", project.entry);
            if project.functions.get(&key).is_some_and(|f| {
                f.module == project.entry && f.name == name && f.is_pub
                    && !f.is_async && !f.is_extern && f.body.is_some()
                    && f.type_params.is_empty() && f.generic_instance.is_none()
                    && f.params.is_empty() && f.ret == Type::Int(IntTy::I32)
            }) {
                Ok(())
            } else {
                Err(Self::bad_entry())
            }
        }

        fn bad_entry() -> Vec<Diagnostic> {
            vec![Diagnostic::error_code(None, Span::default(), "E_HOSTED_ARCHIVE_ENTRY",
                "a hosted archive session needs a public synchronous zero-argument int32 entry")]
        }

        fn unavailable() -> Vec<Diagnostic> {
            vec![Diagnostic::error_code(None, Span::default(), "E_HOSTED_ARCHIVE_UNAVAILABLE",
                "this hosted archive session no longer owns a usable VM")]
        }
    }
}
