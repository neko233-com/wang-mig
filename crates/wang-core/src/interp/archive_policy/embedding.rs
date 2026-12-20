use super::*;

impl<H: Host> Vm<H> {
    /// Install only a packet produced by the actual Embed archive checker.
    /// Reuse the VM's staged program/policy rollback, not the stock owned
    /// archive executor or scheduler admission.
    #[doc(hidden)]
    pub fn load_checked_embed_archive(
        &mut self,
        checked: crate::wanglib::CheckedEmbedArchive,
        preserve_hot: bool,
    ) -> Result<(), LoadFailure> {
        self.load_checked_embed_archive_with_host(checked, preserve_hot, None, None)
    }

    /// Embed archive admitted against the host project's module policy. The
    /// installed policy is the host/ceiling intersection when the embed
    /// checker retained a policy; a denied module fails preflight.
    #[doc(hidden)]
    pub fn load_checked_embed_archive_with_host(
        &mut self,
        checked: crate::wanglib::CheckedEmbedArchive,
        preserve_hot: bool,
        host_policy: Option<&crate::manifest::ModulePolicy>,
        profile: Option<&str>,
    ) -> Result<(), LoadFailure> {
        checked
            .package
            .check_host_admission(host_policy, profile)
            .map_err(|message| {
                LoadFailure::Preflight(vec![crate::source::Diagnostic::error_code(
                    None, crate::source::Span::default(), "E_MODULE_DENIED", message,
                )])
            })?;
        let policy = if checked.retain_policy {
            ReloadPolicy::EmbedArchive(checked.package.host_admission_allowed(host_policy, profile))
        } else {
            ReloadPolicy::Keep
        };
        self.load_staged(
            checked.package.program, preserve_hot, policy,
            PublicationPhase::ColdInitialization, None,
        )
    }
}
