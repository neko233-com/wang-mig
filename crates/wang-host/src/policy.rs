//! Host-side pre-install policy for WBC archives.
//!
//! A host process that embeds a Wang game module can pass its own manifest
//! `[modules]` policy, selected profile name, and filesystem path allowlist.
//! The archive's baked capability metadata, section 10 policy snapshot, section
//! 11 profile name, and section 12 static path list are checked against this
//! host policy before any VM installation or reload.

use std::collections::BTreeSet;

use wang_core::manifest::ModulePolicy;

#[derive(Clone, Debug, Default)]
pub struct HostPolicy {
    /// Host manifest module policy. `None` or a default policy is unrestricted.
    pub modules: Option<ModulePolicy>,
    /// Selected host manifest profile name, used in `module <X> not allowed by profile <Y>`.
    pub profile: Option<String>,
    /// Host filesystem virtual-path allowlist; empty means unrestricted.
    pub allowed_paths: Vec<String>,
}

impl HostPolicy {
    /// Validate the selected profile against the host manifest's declared
    /// profile table. An empty policy with a profile name is allowed when the
    /// host only wants the profile label for diagnostics.
    pub fn validate(&self) -> Result<(), String> {
        let Some(profile) = self.profile.as_deref() else {
            return Ok(());
        };
        if profile.is_empty() {
            return Err("host profile name must not be empty".into());
        }
        if let Some(policy) = &self.modules {
            if !policy.is_default() && !policy.profiles.contains_key(profile) {
                let available: Vec<&str> = policy.profiles.keys().map(String::as_str).collect();
                return Err(format!(
                    "unknown module profile `{profile}`; available profiles: {}",
                    if available.is_empty() {
                        "(none)".to_string()
                    } else {
                        available.join(", ")
                    }
                ));
            }
        }
        Ok(())
    }

    /// Effective host module allow set under the selected profile.
    pub fn effective_modules(&self) -> Option<BTreeSet<String>> {
        let policy = self.modules.as_ref()?;
        if policy.is_default() {
            return None;
        }
        Some(policy.effective_allow(self.profile.as_deref()))
    }

    /// Pre-install check of the WBC static path list against the host path
    /// allowlist. Dynamic paths are still checked at each filesystem call.
    pub fn admit_static_paths(&self, paths: &[String]) -> Result<(), String> {
        if self.allowed_paths.is_empty() {
            return Ok(());
        }
        for path in paths {
            if path.starts_with('/') || path.contains('\\') {
                return Err(format!(
                    "path `{path}` must be a sandbox-relative virtual path"
                ));
            }
            let rel = wang_core::hybrid::normalize_virtual_path(path)?;
            let rel_str = rel.join("/");
            let admitted = self.allowed_paths.iter().any(|entry| {
                let Ok(allowed) = wang_core::hybrid::normalize_virtual_path(entry) else {
                    return false;
                };
                let allowed_str = allowed.join("/");
                rel_str == allowed_str || rel_str.starts_with(&format!("{allowed_str}/"))
            });
            if !admitted {
                return Err(format!(
                    "path `{path}` is not admitted by the host filesystem policy"
                ));
            }
        }
        Ok(())
    }
}
