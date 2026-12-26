use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

#[allow(dead_code)]
pub(crate) mod portable_release;
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
pub use portable_release::account_policy::{
    approve_module_from_attached_console, setup_module_policy_from_attached_console,
    ModuleSetupError, ModuleTrustError, ModuleTrustOutcome,
};
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
pub use portable_release::offline_input::{
    import_local_module, verify_local_module_bundle, ModuleImportError, ModuleImportOutcome, ModuleVerifyError,
};

/// Exact ordinary source-only WANGTR01 bytes. The digest identifies content,
/// not a trusted origin, release approval, project lock or activation.
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
pub struct ModuleSourceExport(store::SourceBundleFrame);

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
impl ModuleSourceExport {
    pub fn bytes(&self) -> &[u8] { self.0.bytes() }
    pub fn content_id(&self) -> String { self.0.content_id().to_string() }
}

/// Frame one ordinary held local source leaf without opening account policy,
/// shared store, project lock, repository or output file.
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
pub fn export_local_module_bundle(path: &Path) -> Result<ModuleSourceExport, Vec<crate::source::Diagnostic>> {
    let root = bundle_export_root(path)?;
    store::SourceBundleFrame::from_local_leaf(&root).map(ModuleSourceExport)
}

/// Exact source-only WANGTR01 preview bytes; neither publication nor a
/// release approval, project lock or permission to activate a module.
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
pub struct ModuleRangeExport(store::RangeBundleFrame);

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
impl ModuleRangeExport {
    pub fn bytes(&self) -> &[u8] { self.0.bytes() }
    pub fn content_id(&self) -> String { self.0.content_id().to_string() }
}

/// Frame one explicit held local leaf for range planning without opening
/// an account policy, shared store, project lock, repository or output file.
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
pub fn export_local_range_bundle(path: &Path) -> Result<ModuleRangeExport, Vec<crate::source::Diagnostic>> {
    let root = bundle_export_root(path)?;
    store::RangeBundleFrame::from_local_range_leaf(&root).map(ModuleRangeExport)
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
fn bundle_export_root(path: &Path) -> Result<crate::project::LocalWorkspaceRoot, Vec<crate::source::Diagnostic>> {
    use crate::source::{Diagnostic, Span};
    crate::project::LocalWorkspaceRoot::open(path).map_err(|_| {
        vec![Diagnostic::error_code(None, Span::default(), "E_STORE_BUNDLE_SOURCE",
            "expected one explicit ordinary local module directory")]
    })
}

mod graph;
pub(crate) use graph::{installed_application_root, installed_source_graph, SelectedPin, Selections};
pub(crate) mod identity_lock;
pub(crate) mod store;
mod install;
mod update;

fn default_version() -> String {
    "0.1.0".to_string()
}

fn default_entry() -> String {
    "src/main.wang".to_string()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PackageInfo {
    /// Explicit namespace for stable symbol queries, not a dependency alias.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stable_id: Option<String>,
    pub name: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default = "default_entry")]
    pub entry: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub authors: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Dependency {
    pub git: Option<String>,
    pub tag: Option<String>,
    pub branch: Option<String>,
    pub path: Option<String>,
    /// An explicitly version-checked edge in one declared local workspace.
    /// No legacy selector is populated by this envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_package: Option<LocalPackage>,
    /// A separately named package in a repository. Do not combine with the
    /// legacy root source fields: older tools must not silently use the root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_package: Option<GitPackage>,
    // Reject the tempting legacy spelling explicitly. Keeping the actual
    // selector in its own envelope also prevents an older tool from using
    // the repository root for a new subdirectory declaration.
    #[doc(hidden)]
    #[serde(default, rename = "subdir", skip_serializing_if = "Option::is_none")]
    pub invalid_bare_subdir: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LocalPackage {
    pub path: String,
    pub require: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GitPackage {
    pub origin: String,
    pub subdir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

fn valid_member_subdir(path: &str) -> bool {
    let count = path.split('/').count();
    !path.is_empty() && path.len() <= 240 && count <= 16 && path.split('/').all(|part| {
        let stem = part.split('.').next().unwrap_or_default().to_ascii_uppercase();
        !part.is_empty() && !part.starts_with('.') && !part.ends_with('.')
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            && !stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"))
                .is_some_and(|digit| digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit())
    })
}

pub(crate) fn valid_local_package_name(name: &str) -> bool {
    name.len() <= 128 && crate::loader::is_valid_identifier(name)
        && crate::builtin_packages::lookup(name).is_none()
}

impl Dependency {
    fn validate_source(&self, name: &str) -> Result<(), String> {
        if let Some(local) = &self.local_package {
            if self.path.is_some() || self.git.is_some() || self.tag.is_some()
                || self.branch.is_some() || self.git_package.is_some()
                || self.invalid_bare_subdir.is_some()
                || !valid_local_package_name(name)
                || !portable_release::range_plan::valid_local_requirement(&local.require)
            {
                return Err(format!("E_WORKSPACE_LOCAL_DECLARATION: dependency {name} requires one local_package selector, a non-built-in alias and a stable version requirement"));
            }
        }
        if self.invalid_bare_subdir.is_some() {
            return Err(format!("E_GIT_PACKAGE_DECLARATION: use git_package.subdir for dependency {name}"));
        }
        let Some(member) = &self.git_package else { return Ok(()) };
        if self.git.is_some() || self.tag.is_some() || self.branch.is_some() || self.path.is_some()
            || !valid_member_subdir(&member.subdir) || member.origin.is_empty()
            || member.origin.chars().any(char::is_control)
            || (member.tag.is_some() == member.branch.is_some())
            || !member.tag.as_deref().or(member.branch.as_deref()).is_some_and(valid_lock_ref_name)
        {
            return Err(format!("E_GIT_PACKAGE_DECLARATION: dependency {name} requires one named ref, origin and a canonical relative Git package subdir"));
        }
        Ok(())
    }

    pub(crate) fn is_git(&self) -> bool {
        self.git_package.is_some() || (self.path.is_none() && self.git.is_some())
    }
}

impl Manifest {
    pub(crate) fn uses_git_packages(&self) -> bool {
        self.dependencies.values().any(|dep| dep.git_package.is_some())
    }
}

/// Lifecycle hooks declared in `[build]` of `wang.toml`. Each value is a
/// relative path to a Wang script executed by the interpreter; shell commands
/// are intentionally not supported.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct BuildHooks {
    /// Script run before the build/test/pack operation.
    #[serde(default)]
    pub before: Option<String>,
    /// Script run after the operation completes successfully.
    #[serde(default)]
    pub after: Option<String>,
    /// Script run when the main operation fails.
    #[serde(default)]
    pub on_fail: Option<String>,
}

/// One named module profile: an allow list and a deny list that override the
/// default `[modules]` section when selected via `--profile <name>`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ModuleProfile {
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
}

/// Module capability gate declared in `[modules]` of `wang.toml`.
///
/// Resolution rules: `deny` always wins over `allow`; a named profile replaces
/// the default allow list and unions its deny list with the base deny list; a
/// module absent from every active allow list is treated as disabled.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ModulePolicy {
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
    #[serde(default)]
    pub profiles: BTreeMap<String, ModuleProfile>,
}

impl ModulePolicy {
    /// A policy with no allow/deny/profiles is the open default: it must not
    /// restrict any module, so existing packages keep compiling.
    pub fn is_default(&self) -> bool {
        self.allow.is_empty() && self.deny.is_empty() && self.profiles.is_empty()
    }

    /// Modules permitted under the selected profile (after deny subtraction).
    pub fn effective_allow(&self, profile: Option<&str>) -> BTreeSet<String> {
        let allow: BTreeSet<String> = match profile.and_then(|name| self.profiles.get(name)) {
            Some(profile) => profile.allow.iter().cloned().collect(),
            None => self.allow.iter().cloned().collect(),
        };
        let mut deny: BTreeSet<String> = self.deny.iter().cloned().collect();
        if let Some(profile) = profile.and_then(|name| self.profiles.get(name)) {
            for module in &profile.deny {
                deny.insert(module.clone());
            }
        }
        allow.into_iter().filter(|module| !deny.contains(module)).collect()
    }

    /// Modules explicitly denied under the selected profile (base `deny` ∪
    /// profile `deny`). These are the names the AOT product MUST strip and
    /// must refuse to link; unlike [`effective_allow`] this stays populated
    /// even under an otherwise open policy.
    pub fn effective_deny(&self, profile: Option<&str>) -> BTreeSet<String> {
        let mut deny: BTreeSet<String> = self.deny.iter().cloned().collect();
        if let Some(profile) = profile.and_then(|name| self.profiles.get(name)) {
            for module in &profile.deny {
                deny.insert(module.clone());
            }
        }
        deny
    }

    /// Whether `module` may be loaded/called under the selected profile.
    pub fn is_allowed(&self, module: &str, profile: Option<&str>) -> bool {
        if self.is_default() {
            return true;
        }
        self.effective_allow(profile).contains(module)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Manifest {
    pub package: PackageInfo,
    #[serde(default)]
    pub dependencies: BTreeMap<String, Dependency>,
    #[serde(default)]
    pub build: Option<BuildHooks>,
    #[serde(default)]
    pub modules: ModulePolicy,
}

impl Manifest {
    pub fn load(root: &Path) -> Result<Manifest, String> {
        Self::load_with_text(root).map(|(manifest, _)| manifest)
    }

    pub(crate) fn load_with_text(root: &Path) -> Result<(Manifest, String), String> {
        let path = root.join("wang.toml");
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read {}: {}", path.display(), e))?;
        Ok((Self::parse(&path, &text)?, text))
    }

    pub(crate) fn parse(path: &Path, text: &str) -> Result<Self, String> {
        let manifest: Self = toml::from_str(text).map_err(|e| format!("invalid {}: {}", path.display(), e))?;
        for (name, dependency) in &manifest.dependencies { dependency.validate_source(name)?; }
        Ok(manifest)
    }

    /// A discovered manifest is optional only when its directory entry does
    /// not exist. Never convert failed access or decoding into an open project.
    fn load_if_present(
        root: &Path,
        observer: &mut Option<&mut ManifestObserver<'_>>,
    ) -> Result<Option<Self>, String> {
        let path = root.join("wang.toml");
        let entry = match std::fs::symlink_metadata(&path) {
            Ok(entry) => entry,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("cannot inspect {}: {}", path.display(), error)),
        };
        // Preserve valid manifest links. A dangling link still counts as a
        // discovered entry and must not make the search continue upward.
        let target = if entry.file_type().is_symlink() {
            std::fs::metadata(&path)
                .map_err(|error| format!("cannot read {}: {}", path.display(), error))?
        } else {
            entry
        };
        if !target.is_file() {
            return Err(format!("cannot read {}: manifest is not a regular file", path.display()));
        }
        let Some(observe) = observer.as_mut() else {
            return Self::load(root).map(Some);
        };
        // Keep the bytes of a malformed manifest too. Never reopen after
        // discovery, and never convert a failed read into confirmed absence.
        let bytes = std::fs::read(&path)
            .map_err(|e| format!("cannot read {}: {}", path.display(), e))?;
        observe(root, Some(&bytes));
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| format!("cannot read {}: stream did not contain valid UTF-8", path.display()))?;
        Self::parse(&path, text).map(Some)
    }

    pub fn synthetic(name: &str, entry: &str) -> Manifest {
        Manifest {
            package: PackageInfo {
                stable_id: None,
                name: name.to_string(),
                version: "0.1.0".to_string(),
                entry: entry.to_string(),
                description: String::new(),
                authors: Vec::new(),
            },
            dependencies: BTreeMap::new(),
            build: None,
            modules: ModulePolicy::default(),
        }
    }

    pub fn entry_path(&self, root: &Path) -> PathBuf {
        root.join(&self.package.entry)
    }
}

#[derive(Clone, Debug)]
pub struct Project {
    pub root: PathBuf,
    pub entry: PathBuf,
    pub manifest: Manifest,
    pub single_file: bool,
}

// Observe only the selected manifest or the synthetic root's confirmed
// absence. Missing intermediate paths in an ancestor search are not inputs.
pub(crate) type ManifestObserver<'a> = dyn FnMut(&Path, Option<&[u8]>) + 'a;

impl Project {
    pub fn discover(path: &Path) -> Result<Project, String> {
        Self::discover_observed(path, None)
    }

    pub(crate) fn discover_observed(
        path: &Path,
        mut observer: Option<&mut ManifestObserver<'_>>,
    ) -> Result<Project, String> {
        let path = if path.as_os_str().is_empty() {
            Path::new(".")
        } else {
            path
        };
        let metadata = std::fs::metadata(path)
            .map_err(|e| format!("cannot open {}: {}", path.display(), e))?;
        if metadata.is_file() {
            // A relative path's lexical parents end at "" and never reach
            // packages above the working directory. Anchor the search without
            // following a file symlink into a different package.
            let absolute = std::path::absolute(path)
                .map_err(|e| format!("cannot resolve {}: {}", path.display(), e))?;
            let start = absolute.parent()
                .ok_or_else(|| format!("file has no containing directory: {}", path.display()))?;
            let cwd = path.is_relative().then(std::env::current_dir).transpose()
                .map_err(|e| format!("cannot resolve working directory: {e}"))?;
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("main")
                .to_string();
            let file_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("main.wang")
                .to_string();
            // Walk upward for the nearest `wang.toml` so files nested inside a
            // package (for example `tests/*.test.wang`) inherit its
            // `[dependencies]` instead of getting an empty synthetic manifest.
            let mut attached = None;
            for dir in start.ancestors() {
                // Keep relative diagnostics for manifest paths below cwd, but
                // never pass an empty project root to dependency resolution.
                let lookup = cwd.as_ref().and_then(|base| dir.strip_prefix(base).ok())
                    .filter(|relative| !relative.as_os_str().is_empty())
                    .unwrap_or(dir);
                if let Some(manifest) = Manifest::load_if_present(lookup, &mut observer)? {
                    attached = Some((dir.to_path_buf(), manifest));
                    break;
                }
            }
            return match attached {
                Some((root, mut manifest)) => {
                    // Keep the invoked file as the entry; the root manifest
                    // supplies package metadata and dependencies.
                    manifest.package.entry = file_name.clone();
                    Ok(Project {
                        root,
                        entry: path.to_path_buf(),
                        manifest,
                        single_file: true,
                    })
                }
                None => {
                    if let Some(observe) = observer.as_mut() {
                        observe(start, None);
                    }
                    let mut manifest = Manifest::synthetic(&name, &file_name);
                    manifest.package.entry = file_name;
                    Ok(Project {
                        root: start.to_path_buf(),
                        entry: path.to_path_buf(),
                        manifest,
                        single_file: true,
                    })
                }
            };
        }
        let root = path.to_path_buf();
        let manifest = if let Some(manifest) = Manifest::load_if_present(&root, &mut observer)? {
            manifest
        } else {
            if let Some(observe) = observer.as_mut() {
                observe(&root, None);
            }
            let entry = if root.join("src/main.wang").exists() {
                "src/main.wang"
            } else if root.join("main.wang").exists() {
                "main.wang"
            } else {
                return Err(format!(
                    "{} is not a Wang package: missing wang.toml or src/main.wang",
                    root.display()
                ));
            };
            let name = root
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("app")
                .to_string();
            Manifest::synthetic(&name, entry)
        };
        let entry = manifest.entry_path(&root);
        Ok(Project {
            root,
            entry,
            manifest,
            single_file: false,
        })
    }

    /// Reject an unknown `--profile` name up front; lists the profiles declared
    /// in the manifest's `[modules.profiles]`.
    pub fn validate_profile(&self, profile: Option<&str>) -> Result<(), String> {
        let Some(name) = profile else {
            return Ok(());
        };
        if self.manifest.modules.profiles.contains_key(name) {
            return Ok(());
        }
        let available: Vec<&str> = self
            .manifest
            .modules
            .profiles
            .keys()
            .map(|k| k.as_str())
            .collect();
        Err(format!(
            "unknown module profile `{}`; available profiles: {}",
            name,
            if available.is_empty() {
                "(none)".to_string()
            } else {
                available.join(", ")
            }
        ))
    }

    pub fn name(&self) -> &str {
        &self.manifest.package.name
    }

    /// Whether a module may be used under the selected `--profile` name.
    pub fn is_module_allowed(&self, module: &str, profile: Option<&str>) -> bool {
        self.manifest.modules.is_allowed(module, profile)
    }
}

pub fn wang_home() -> PathBuf {
    if let Ok(home) = std::env::var("WANG_HOME") {
        return PathBuf::from(home);
    }
    let base = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(base).join(".wang")
}

pub fn package_cache_dir(git: &str, tag: Option<&str>) -> PathBuf {
    package_cache_dir_under(&wang_home(), git, tag, None)
}

/// Locate a cache slot by origin and the effective ref kind and name.
pub fn package_cache_dir_under(
    home: &Path, git: &str, tag: Option<&str>, branch: Option<&str>,
) -> PathBuf {
    use sha2::{Digest, Sha256};
    if let Some((kind, reference)) =
        tag.map(|s| (b't', s)).or_else(|| branch.map(|s| (b'b', s)))
    {
        let mut key = Sha256::new();
        key.update(b"wang-git-selector-v2");
        key.update([kind]);
        key.update((git.len() as u64).to_le_bytes());
        key.update(git.as_bytes());
        key.update(reference.as_bytes());
        return home.join("pkg").join(format!("selector-v2-{}", hex::encode(key.finalize())));
    }
    let mut name = git
        .trim_end_matches(".git")
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("ssh://")
        .replace(['/', ':', '\\', '@'], "-");
    name.push_str("-head");
    home.join("pkg").join(name)
}

/// Do not allow inherited Git config or repository locators to redirect a
/// named checkout. Keep explicit transport policy and credential environment.
/// Isolated empty regular file for `GIT_CONFIG_GLOBAL`. Device paths like
/// `NUL` (Windows) or `/dev/null` get rewritten by Git for Windows / MSYS path
/// canonicalization and fail with `unable to access 'NUL': Invalid argument`.
fn isolated_git_config_file() -> PathBuf {
    let path = wang_home().join("pkg").join("empty-gitconfig");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if !path.exists() {
        let _ = std::fs::write(&path, b"");
    }
    path
}

fn configure_named_git(command: &mut Command) {
    for key in [
        "GIT_DIR", "GIT_COMMON_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_NAMESPACE",
        "GIT_CONFIG", "GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS", "GIT_CONFIG_SYSTEM",
        "GIT_REPLACE_REF_BASE", "GIT_TEMPLATE_DIR", "GIT_SHALLOW_FILE",
    ] {
        command.env_remove(key);
    }
    command.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", isolated_git_config_file())
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .arg("-c").arg("core.hooksPath=")
        .arg("-c").arg("core.fsmonitor=false");
    // Git for Windows can exceed MAX_PATH in transient pack filenames
    // inside the full selector-v2 cache slot. Keep the override per process.
    #[cfg(windows)]
    command.args(["-c", "core.longpaths=true"]);
}

/// Admit an origin and return the exact Git transport protocol to authorize.
/// HTTPS is allowed unless the process policy excludes it; local file origins
/// require an explicit `file` allowance, matching package install admission.
pub(super) fn admit_git_protocol(origin: &str, policy: Option<&str>) -> Result<&'static str, String> {
    let allows = |protocol: &str| {
        policy.is_none_or(|value| value.split(':').any(|entry| entry == protocol))
    };
    if origin.starts_with("https://") {
        return if allows("https") {
            Ok("https")
        } else {
            Err("E_GIT_TRANSPORT: HTTPS Git origin is not admitted by GIT_ALLOW_PROTOCOL".into())
        };
    }
    if origin.starts_with("file://") {
        return if policy.is_some_and(|value| value.split(':').any(|entry| entry == "file")) {
            Ok("file")
        } else {
            Err("E_GIT_TRANSPORT: local file Git origin requires GIT_ALLOW_PROTOCOL to allow file".into())
        };
    }
    Err("E_GIT_TRANSPORT: unsupported Git origin; use an admitted HTTPS origin or an explicitly allowed file URL".into())
}

pub(super) fn admitted_git_protocol(origin: &str) -> Result<&'static str, String> {
    admit_git_protocol(origin, std::env::var("GIT_ALLOW_PROTOCOL").ok().as_deref())
}

/// Isolated Git execution with an explicit transport allowlist, no prompts,
/// no redirects, no lazy promisor fetches and bounded network stalls.
pub(super) fn configure_transport_git(command: &mut Command, protocol: &str) {
    configure_named_git(command);
    command
        .env("GIT_ALLOW_PROTOCOL", protocol)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS")
        .env_remove("GIT_SSL_NO_VERIFY")
        .args([
            "-c",
            "http.followRedirects=false",
            "-c",
            "http.lowSpeedLimit=1",
            "-c",
            "http.lowSpeedTime=15",
        ]);
}

fn local_git_output(repo: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    let mut command = Command::new("git");
    command.arg("-C").arg(repo);
    configure_named_git(&mut command);
    command
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(args)
        .output()
        .map_err(|e| format!("cannot run git: {}", e))
}

/// Resolve one dependency to a package root, cloning public git tags into the
/// local Wang package cache the same way `go get` does.
pub fn resolve_dependency(root: &Path, dep: &Dependency) -> Result<PathBuf, String> {
    if dep.local_package.is_some() {
        return Err("E_WORKSPACE_LOCAL_SCOPE: versioned local edges require an explicit checked workspace member".into());
    }
    if dep.git_package.is_some() {
        return Err("E_GIT_PACKAGE_SCOPE: Git members require the checked installed package graph".into());
    }
    if let Some(path) = &dep.path {
        let resolved = root.join(path);
        return std::fs::canonicalize(&resolved)
            .map_err(|e| format!("cannot resolve path dependency {}: {}", resolved.display(), e));
    }
    let Some(git) = &dep.git else {
        return Err("dependency needs either `git` or `path`".to_string());
    };
    let target = package_cache_dir_under(&wang_home(), git, dep.tag.as_deref(), dep.branch.as_deref());
    if target.join(".git").exists() {
        return Ok(target);
    }
    let protocol = admitted_git_protocol(git)?;
    std::fs::create_dir_all(target.parent().unwrap())
        .map_err(|e| format!("cannot create package cache: {}", e))?;
    let mut command = Command::new("git");
    configure_transport_git(&mut command, protocol);
    let reference = dep.tag.as_ref().or(dep.branch.as_ref());
    command.arg("clone").arg("--depth").arg("1");
    if let Some(reference) = reference {
        command.args(["--template=", "--no-recurse-submodules", "--branch"]).arg(reference);
    } else {
        command.args(["--template=", "--no-recurse-submodules"]);
    }
    command.arg("--").arg(git).arg(&target);
    let output = command
        .output()
        .map_err(|e| format!("cannot run git: {}", e))?;
    if !output.status.success() {
        return Err(format!(
            "git clone {} failed: {}",
            git,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(target)
}

/// Resolve a dependency and, when `wang.lock` pins its commit, force the cache
/// to that exact commit. A moved tag or a stale clone must not silently change
/// what the build compiles. When `update` is set, refresh to the current
/// tag/branch tip instead of keeping the pinned revision.
pub fn resolve_dependency_locked(
    root: &Path,
    name: &str,
    dep: &Dependency,
    update: bool,
) -> Result<PathBuf, String> {
    graph::direct(root, name, dep, update)
}

fn ref_tip(repo: &Path, reference: &str) -> Option<String> {
    if !repo.join(".git").exists() {
        return None;
    }
    let reference = format!("{reference}^{{commit}}");
    let output = identity_lock::git_read(repo, &["rev-parse", "--verify", &reference]).ok()?;
    Some(std::str::from_utf8(&output).ok()?.trim().to_owned())
}

const LEGACY_LOCK_VERSION: u32 = 1;
const LOCK_VERSION: u32 = 2;
const MEMBER_LOCK_VERSION: u32 = 3;

fn load_lock(root: &Path) -> Result<Option<LockFile>, String> {
    read_lock(root).map(|lock| lock.map(|(parsed, _)| parsed))
}

pub(crate) fn read_lock(root: &Path) -> Result<Option<(LockFile, String)>, String> {
    let path = root.join("wang.lock");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("cannot read dependency lock {}: {err}", path.display())),
    };
    let lock = parse_lock(&path, &text)?;
    Ok(Some((lock, text)))
}

pub(crate) fn parse_lock(path: &Path, text: &str) -> Result<LockFile, String> {
    let lock: LockFile = toml::from_str(text)
        .map_err(|err| format!("invalid dependency lock {}: {err}", path.display()))?;
    if !matches!(lock.version, LEGACY_LOCK_VERSION | LOCK_VERSION | MEMBER_LOCK_VERSION) {
        return Err(format!(
            "unsupported dependency lock version {} in {}; expected version 1, 2 or 3",
            lock.version, path.display(),
        ));
    }
    lock.check_selectors()?;
    Ok(lock)
}

fn git_head(repo: &Path) -> Result<String, String> {
    let output = local_git_output(repo, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    if !output.status.success() {
        return Err(format!(
            "git rev-parse failed in {}: {}",
            repo.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    std::str::from_utf8(&output.stdout)
        .ok()
        .map(str::trim)
        .filter(|id| is_commit_id(id))
        .map(str::to_owned)
        .ok_or_else(|| "invalid Git HEAD commit".to_string())
}

fn is_commit_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64)
        && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn ensure_commit(repo: &Path, commit: &str, origin: &str) -> Result<(), String> {
    let head = git_head(repo)?;
    if head == commit {
        return Ok(());
    }
    let object = format!("{commit}^{{commit}}");
    let present = |repo: &Path| -> Result<bool, String> {
        let out = local_git_output(repo, &["cat-file", "-e", &object])?;
        Ok(out.status.success())
    };
    if !present(repo)? {
        let protocol = admitted_git_protocol(origin)?;
        let mut fetch = Command::new("git");
        fetch.arg("-C").arg(repo);
        configure_transport_git(&mut fetch, protocol);
        let fetch = fetch
            .args(["fetch", "--no-recurse-submodules", "--tags", "origin"])
            .output()
            .map_err(|e| format!("cannot run git: {}", e))?;
        if !fetch.status.success() {
            return Err(format!(
                "cannot fetch pinned commit {} in {}: {}",
                commit,
                repo.display(),
                String::from_utf8_lossy(&fetch.stderr).trim()
            ));
        }
        if !present(repo)? {
            // A shallow clone may not contain an older pinned commit. Unshallow
            // once, then require the exact object to exist.
            let mut unshallow = Command::new("git");
            unshallow.arg("-C").arg(repo);
            configure_transport_git(&mut unshallow, protocol);
            let unshallow = unshallow
                .args(["fetch", "--no-recurse-submodules", "--unshallow", "origin"])
                .output()
                .map_err(|e| format!("cannot run git: {}", e))?;
            if !unshallow.status.success() {
                return Err(format!(
                    "cannot fetch pinned commit {} in {}: {}",
                    commit,
                    repo.display(),
                    String::from_utf8_lossy(&unshallow.stderr).trim()
                ));
            }
        }
    }
    let checkout = local_git_output(
        repo,
        &["-c", "core.hooksPath=", "checkout", "--no-recurse-submodules", "--detach", commit],
    )?;
    if !checkout.status.success() {
        return Err(format!(
            "cannot checkout pinned commit {} in {}: {}",
            commit,
            repo.display(),
            String::from_utf8_lossy(&checkout.stderr).trim()
        ));
    }
    if git_head(repo)? != commit {
        return Err("Git HEAD disagrees with the locked commit".to_string());
    }
    Ok(())
}

#[derive(Serialize, Deserialize, Default)]
pub(crate) struct LockFile {
    version: u32,
    #[serde(default)]
    packages: Vec<LockPackage>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum LockSelector {
    Head,
    Branch,
    Tag,
}

/// Admission for a component path under refs/heads or refs/tags. Reject
/// revision operators, filesystem traversal and empty/dot ref components
/// without invoking Git. Explicit remote resolution still uses check-ref-format.
fn valid_lock_ref_name(name: &str) -> bool {
    !name.is_empty() && !name.ends_with('.') && !name.contains("..")
        && !name.contains("@{")
        && !name.bytes().any(|b| b <= b' ' || b == 0x7f || b"~^:?*[\\".contains(&b))
        && name.split('/').all(|part| !part.is_empty()
            && !part.starts_with('.') && !part.ends_with(".lock"))
}

#[derive(Serialize, Deserialize)]
struct LockPackage {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    git: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selector: Option<LockSelector>,
    // Kept on the wire as "tag": the name of either named selector.
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subdir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
}

fn ambiguous_git_pin(name: &str) -> String {
    // The Git URL may contain credentials; report the key shape, not its value.
    format!("ambiguous wang.lock entries for dependency {name}; keep one row per dependency name and Git origin")
}

impl LockFile {
    fn check_selectors(&self) -> Result<(), String> {
        for row in &self.packages {
            if let Some(path) = &row.subdir {
                if self.version != MEMBER_LOCK_VERSION || !valid_member_subdir(path)
                    || !row.git.as_ref().is_some_and(|origin| !origin.is_empty())
                    || !matches!(row.selector, Some(LockSelector::Tag | LockSelector::Branch))
                    || !row.commit.as_deref().is_some_and(is_commit_id)
                {
                    return Err(format!("invalid wang.lock Git member for dependency {}", row.name));
                }
            }
            let valid = match (self.version, row.git.is_some(), row.selector) {
                (LEGACY_LOCK_VERSION, _, None) => true,
                (LOCK_VERSION | MEMBER_LOCK_VERSION, false, None) => row.tag.is_none() && row.commit.is_none(),
                (LOCK_VERSION | MEMBER_LOCK_VERSION, true, Some(LockSelector::Head)) => row.tag.is_none(),
                (LOCK_VERSION | MEMBER_LOCK_VERSION, true, Some(LockSelector::Tag | LockSelector::Branch)) =>
                    row.tag.as_deref().is_some_and(valid_lock_ref_name),
                _ => false,
            };
            if !valid {
                return Err(format!("invalid wang.lock selector for dependency {}", row.name));
            }
        }
        Ok(())
    }
    fn git_entry(&self, name: &str, git: &str) -> Result<Option<&LockPackage>, String> {
        self.git_entry_at(name, git, None)
    }

    fn git_entry_at(&self, name: &str, git: &str, subdir: Option<&str>) -> Result<Option<&LockPackage>, String> {
        let mut rows = self.packages.iter().filter(|row| {
            row.name == name && row.git.as_deref() == Some(git) && row.subdir.as_deref() == subdir
        });
        let first = rows.next();
        if rows.next().is_some() {
            return Err(ambiguous_git_pin(name));
        }
        Ok(first)
    }

    fn encode(&self) -> Result<String, String> {
        self.check_selectors()?;
        // This format has no parent-package namespace. Do not write a
        // transitive conflict that the very next build would reject.
        let mut keys = HashSet::new();
        for row in &self.packages {
            if let Some(git) = &row.git {
                if !keys.insert((&row.name, git, row.subdir.as_deref())) {
                    return Err(ambiguous_git_pin(&row.name));
                }
            }
        }
        toml::to_string_pretty(self).map_err(|e| format!("cannot serialize wang.lock: {e}"))
    }
}

#[cfg(test)]
mod lock_selection;

/// Clone every dependency (recursively) and write `wang.lock` with commit
/// pins. Public tags need no registry and no authentication.
///
/// When `update` is `false` (plain `wang get`), an existing lock entry keeps
/// its pinned `commit` even if the tag has drifted; only `wang get --update`
/// refreshes revisions to the current tag/branch tip.
pub fn resolve_all(project: &Project, update: bool) -> Result<Vec<PathBuf>, String> {
    graph::collect(project, update)
}

/// Acquire one explicitly named Git source at the exact requested commit.
/// Existing lock rows are constraints, not requests to advance current pins.
pub fn install_git_member_source(
    project: &Project, alias: &str, commit: &str,
) -> Result<Vec<PathBuf>, String> {
    graph::collect_install(project, alias, commit)
}

#[cfg(test)]
mod git_isolation_tests {
    use super::*;

    /// These tests mutate the process-wide `WANG_HOME` used by Git isolation;
    /// serialize them so parallel cargo test threads cannot observe each
    /// other's temporary home or remove it mid-assertion.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn git_transport_admission_matches_policy() {
        assert_eq!(admit_git_protocol("https://example.test/a/b", None), Ok("https"));
        assert_eq!(admit_git_protocol("https://example.test/a/b", Some("https:file")), Ok("https"));
        assert!(admit_git_protocol("https://example.test/a/b", Some("file")).is_err());
        assert!(admit_git_protocol("file:///tmp/repo", None).is_err());
        assert!(admit_git_protocol("file:///tmp/repo", Some("none")).is_err());
        assert_eq!(admit_git_protocol("file:///tmp/repo", Some("file")), Ok("file"));
        assert!(admit_git_protocol("http://example.test/a", None).is_err());
        assert!(admit_git_protocol("ssh://git@example.test/a", None).is_err());
        assert!(admit_git_protocol("git://example.test/a", None).is_err());
    }

    #[test]
    fn transport_git_hardens_env_and_args() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let home = std::env::temp_dir().join(format!("wang-git-transport-{}", std::process::id()));
        let old_home = std::env::var_os("WANG_HOME");
        std::env::set_var("WANG_HOME", &home);
        let mut cmd = Command::new("git");
        configure_transport_git(&mut cmd, "https");
        let env: std::collections::HashMap<_, _> = cmd
            .get_envs()
            .filter_map(|(k, v)| v.map(|v| (k.to_string_lossy().into_owned(), v.to_os_string())))
            .collect();
        assert_eq!(env.get("GIT_ALLOW_PROTOCOL").and_then(|v| v.to_str()), Some("https"));
        assert_eq!(env.get("GIT_TERMINAL_PROMPT").and_then(|v| v.to_str()), Some("0"));
        assert_eq!(env.get("GIT_NO_LAZY_FETCH").and_then(|v| v.to_str()), Some("1"));
        assert_eq!(env.get("GIT_NO_REPLACE_OBJECTS").and_then(|v| v.to_str()), Some("1"));
        let removed: Vec<String> = cmd
            .get_envs()
            .filter(|(_, v)| v.is_none())
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        for key in ["GIT_ASKPASS", "SSH_ASKPASS", "GIT_SSL_NO_VERIFY"] {
            assert!(removed.iter().any(|k| k == key), "missing scrub for {key}");
        }
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(args.windows(2).any(|w| w[0] == "-c" && w[1] == "http.followRedirects=false"));
        assert!(args.windows(2).any(|w| w[0] == "-c" && w[1] == "http.lowSpeedTime=15"));
        match old_home { Some(v) => std::env::set_var("WANG_HOME", v), None => std::env::remove_var("WANG_HOME") }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn named_git_uses_regular_global_config_and_empty_hooks_path() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let home = std::env::temp_dir().join(format!("wang-git-isol-home-{}", std::process::id()));
        let old_home = std::env::var_os("WANG_HOME");
        std::env::set_var("WANG_HOME", &home);
        let mut cmd = Command::new("git");
        configure_named_git(&mut cmd);
        let cfg_env = cmd.get_envs().find(|(k, _)| *k == "GIT_CONFIG_GLOBAL").and_then(|(_, v)| v).unwrap();
        let p = PathBuf::from(cfg_env);
        assert!(p.is_file(), "GIT_CONFIG_GLOBAL must be a regular file, got {:?}", p);
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 0);
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(args.windows(2).any(|w| w[0] == "-c" && w[1] == "core.hooksPath="));
        assert!(!args.iter().any(|a| a.contains("/dev/null")));
        match old_home { Some(v) => std::env::set_var("WANG_HOME", v), None => std::env::remove_var("WANG_HOME") }
        let _ = std::fs::remove_dir_all(&home);
    }
}
