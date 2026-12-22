use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::ast::{ImportPath, Item, ModuleAst};
use crate::checker::ModuleUnit;
use crate::manifest::{self, Manifest, Project};
use crate::parser;
use crate::source::{Diagnostic, SourceFile, Span};

mod parse_cache;
pub use parse_cache::{ParseCache, ParseStats};

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
mod offline_leaf;
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
pub(crate) use offline_leaf::{require_plain_ast, require_plain_program, require_plain_units, PreparedLockedOfflineLeaf, PreparedOfflineEnablePreview, PreparedOfflineLeaf};

// Constructed only by the private exact held-store adapter. No callbacks
// or roots supplied by an import can construct this source role.
struct OfflineLeafInput {
    alias: String,
    logical: PathBuf,
    path: PathBuf,
    manifest: Manifest,
    text: String,
}

/// Maximum number of simultaneously loading modules, including the entry.
pub(crate) const MAX_IMPORT_DEPTH: usize = 64;

pub struct LoadedProject {
    pub modules: Vec<ModuleUnit>,
    pub entry: usize,
    pub root: PathBuf,
    pub manifest: Manifest,
    /// Existing source and configuration files participating in the build.
    pub files: Vec<PathBuf>,
    /// Source watch inputs, including optional configuration not yet present.
    pub watch_paths: Vec<PathBuf>,
    pub(crate) identity: Option<IdentityInputs>,
    pub(crate) consumed_configs: Option<Vec<ConsumedConfig>>,
    pub(crate) pinned_watch_sources: HashMap<PathBuf, [u8; 32]>,
}

pub(crate) struct IdentityInputs {
    pub(crate) manifests: HashMap<PathBuf, Manifest>,
    pub(crate) locked: HashMap<PathBuf, manifest::identity_lock::LockedGit>,
}

pub(crate) struct ConsumedConfig {
    pub root: PathBuf,
    pub manifest: Manifest,
    pub lock_digest: Option<[u8; 32]>,
    /// Source watch only: observed TOML for a validated dependency input.
    pub path_manifest_digest: Option<[u8; 32]>,
}

type NativeLocks = BTreeMap<PathBuf, Option<(manifest::LockFile, [u8; 32])>>;

pub fn load(project: &Project, profile: Option<&str>) -> Result<LoadedProject, Vec<Diagnostic>> {
    load_inner(project, profile, None, None)
}

/// Reproduction must never enter cache resolution, even through a path package.
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn load_local(project: &Project, profile: Option<&str>) -> Result<LoadedProject, Vec<Diagnostic>> {
    load_mode(project, profile, None, None, LoadMode::LocalOnly, None)
}

pub fn load_cached(
    project: &Project,
    profile: Option<&str>,
    cache: &mut ParseCache,
) -> Result<LoadedProject, Vec<Diagnostic>> {
    load_inner(project, profile, None, Some(cache))
}

pub(crate) fn load_inner(
    project: &Project,
    profile: Option<&str>,
    script: Option<(Arc<SourceFile>, ModuleAst)>,
    cache: Option<&mut ParseCache>,
) -> Result<LoadedProject, Vec<Diagnostic>> {
    load_mode(project, profile, script, cache, LoadMode::Ordinary, None)
}

pub(crate) fn load_identity(project: &Project, profile: Option<&str>) -> Result<LoadedProject, Vec<Diagnostic>> {
    load_mode(project, profile, None, None, LoadMode::StableIdentity, None)
}

// Use the same lock snapshot to validate config and resolve dependencies.
pub(crate) fn load_config_snapshot(
    project: &Project,
    profile: Option<&str>,
    cache: Option<&mut ParseCache>,
) -> Result<LoadedProject, Vec<Diagnostic>> {
    load_mode(project, profile, None, cache, LoadMode::ConfigSnapshot, None)
}

#[derive(Default)]
pub(crate) struct FailedWatchLoad {
    pub(crate) missing_leaves: Vec<PathBuf>,
    pub(crate) local_sources: Vec<Arc<SourceFile>>,
    pub(crate) invalid_utf8: HashMap<PathBuf, [u8; 32]>,
}

pub(crate) fn load_watch_snapshot(
    project: &Project,
    profile: Option<&str>,
    cache: &mut ParseCache,
    failed: &mut FailedWatchLoad,
    local_only: bool,
) -> Result<LoadedProject, Vec<Diagnostic>> {
    let mode = if local_only { LoadMode::LocalSnapshot } else { LoadMode::ConfigSnapshot };
    load_mode(project, profile, None, Some(cache), mode, Some(failed))
}

/// Use the same snapshot loader, with the workspace editor's pre-read fence.
pub(crate) fn load_workspace_snapshot(
    project: &Project,
    profile: Option<&str>,
    cache: &mut ParseCache,
    failed: &mut FailedWatchLoad,
    root: &crate::project::LocalWorkspaceRoot,
) -> Result<LoadedProject, Vec<Diagnostic>> {
    load_mode_with_workspace(project, profile, None, Some(cache),
        LoadMode::LocalSnapshot, Some(failed), Some(root), None, None)
}

/// Load only through the exact explicit workspace membership, already sampled
/// manifests and mapped path edges. No installed Git or ambient lock selection.
pub(crate) fn load_explicit_workspace_member(
    project: &Project, profile: Option<&str>, members: &crate::project::local_plan::ExplicitMembers,
) -> Result<LoadedProject, Vec<Diagnostic>> {
    load_mode_with_workspace(project, profile, None, None, LoadMode::LocalOnly,
        None, Some(&members.root), Some(members), None)
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn load_affected_workspace_member(
    project: &Project,
    members: &crate::project::local_plan::ExplicitMembers,
    custody: &crate::manifest::portable_release::offline_input::AffectedWorkspaceRoot<'_>,
) -> Result<LoadedProject, Vec<Diagnostic>> {
    let read = |owner: &Path, file: &Path, cap|
        custody.read_source(members, owner, file, cap);
    load_mode_with_workspace_reader(project, None, None, None, LoadMode::LocalOnly,
        None, Some(&members.root), Some(members), None, Some(&read))
}

/// This lane cannot resolve package dependencies. Bounds apply at each
/// actual plain-file read, not after allocating arbitrary input.
pub(crate) fn load_refactor_snapshot(
    project: &Project, root: &crate::project::LocalWorkspaceRoot,
) -> Result<LoadedProject, Vec<Diagnostic>> {
    let mut failed = FailedWatchLoad::default();
    load_mode_with_workspace(project, None, None, None, LoadMode::LocalRefactor,
        Some(&mut failed), Some(root), None, None)
}

/// Only one direct source import for the native partition producer. Use
/// regular lexer/parser, path ownership and checked snapshot bookkeeping.
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn load_native_partition_snapshot(
    project: &Project, root: &crate::project::LocalWorkspaceRoot,
) -> Result<LoadedProject, Vec<Diagnostic>> {
    let mut failed = FailedWatchLoad::default();
    load_mode_with_workspace(project, None, None, None, LoadMode::LocalPartition,
        Some(&mut failed), Some(root), None, None)
}

const EXPLICIT_MEMBER_SOURCE_BYTES: usize = 1024 * 1024;
const EXPLICIT_MEMBER_INPUT_BYTES: usize = 4 * EXPLICIT_MEMBER_SOURCE_BYTES;
const EXPLICIT_MEMBER_INPUT_FILES: usize = 64;

pub(crate) const REFACTOR_SOURCE_BYTES: usize = 1024 * 1024;
pub(crate) const REFACTOR_INPUT_BYTES: usize = 4 * REFACTOR_SOURCE_BYTES;
pub(crate) const REFACTOR_INPUT_FILES: usize = 64;
pub(crate) const REFACTOR_CONFIG_BYTES: usize = 64 * 1024;

pub(crate) fn read_refactor_text(path: &Path, cap: usize) -> std::io::Result<String> {
    use std::io::Read;
    let mut input = std::fs::File::open(path)?.take(cap as u64 + 1);
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes)?;
    if bytes.len() > cap {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "refactor input byte limit"));
    }
    String::from_utf8(bytes).map_err(|_| std::io::Error::new(
        std::io::ErrorKind::InvalidData, "refactor input is not UTF-8",
    ))
}

/// Project-relative target without using the filesystem or escaping the
/// supplied virtual root. The loaders additionally compare the actual file.
pub(crate) fn local_file_import(base: &Path, request: &Path) -> Option<PathBuf> {
    use std::path::Component::*;
    if !base.components().all(|piece| matches!(piece, Normal(_))) {
        return None;
    }
    let mut target = base.parent()?.to_path_buf();
    for piece in request.components() {
        match piece {
            Normal(name) => target.push(name),
            CurDir => {}
            ParentDir if target.pop() => {}
            _ => return None,
        }
    }
    (!target.as_os_str().is_empty()).then_some(target)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoadMode {
    Ordinary,
    LocalOnly,
    StableIdentity,
    ConfigSnapshot,
    LocalSnapshot,
    LocalRefactor,
    LocalPartition,
}

fn load_mode(
    project: &Project,
    profile: Option<&str>,
    script: Option<(Arc<SourceFile>, ModuleAst)>,
    cache: Option<&mut ParseCache>,
    mode: LoadMode,
    failed_watch: Option<&mut FailedWatchLoad>,
) -> Result<LoadedProject, Vec<Diagnostic>> {
    load_mode_with_workspace(project, profile, script, cache, mode, failed_watch, None, None, None)
}

fn load_mode_with_workspace(
    project: &Project,
    profile: Option<&str>,
    script: Option<(Arc<SourceFile>, ModuleAst)>,
    cache: Option<&mut ParseCache>,
    mode: LoadMode,
    failed_watch: Option<&mut FailedWatchLoad>,
    workspace: Option<&crate::project::LocalWorkspaceRoot>,
    explicit_members: Option<&crate::project::local_plan::ExplicitMembers>,
    offline_leaf: Option<&OfflineLeafInput>,
) -> Result<LoadedProject, Vec<Diagnostic>> {
    load_mode_with_workspace_reader(project, profile, script, cache, mode, failed_watch,
        workspace, explicit_members, offline_leaf, None)
}

type AffectedSourceRead<'a> = dyn Fn(&Path, &Path, usize) -> std::io::Result<String> + 'a;

fn load_mode_with_workspace_reader(
    project: &Project,
    profile: Option<&str>,
    script: Option<(Arc<SourceFile>, ModuleAst)>,
    cache: Option<&mut ParseCache>,
    mode: LoadMode,
    failed_watch: Option<&mut FailedWatchLoad>,
    workspace: Option<&crate::project::LocalWorkspaceRoot>,
    explicit_members: Option<&crate::project::local_plan::ExplicitMembers>,
    offline_leaf: Option<&OfflineLeafInput>,
    affected_source_read: Option<&AffectedSourceRead<'_>>,
) -> Result<LoadedProject, Vec<Diagnostic>> {
    // An explicitly requested profile is authority, not a hint. Reject an
    // unknown root profile before touching locks, dependencies, source or the
    // parse cache; otherwise the policy helpers use the broader base settings.
    project.validate_profile(profile).map_err(|message| {
        vec![Diagnostic::error_code(None, Span::default(), "E_MODULE_PROFILE", message)]
    })?;
    if explicit_members.is_none() && project.manifest.dependencies.values().any(|dep| dep.local_package.is_some()) {
        return Err(vec![Diagnostic::error_code(None, Span::default(), "E_WORKSPACE_LOCAL_SCOPE",
            "versioned local dependencies require an explicit checked workspace member")]);
    }
    let member_root = if project.manifest.uses_git_packages() {
        if mode != LoadMode::Ordinary || workspace.is_some() || script.is_some() || project.single_file {
            return Err(vec![Diagnostic::error_code(None, Span::default(), "E_GIT_PACKAGE_SCOPE",
                "installed Git packages require an ordinary filesystem source project")]);
        }
        Some(manifest::installed_application_root(&project.root).map_err(|message| {
            vec![Diagnostic::error_code(None, Span::default(), "E_GIT_PACKAGE_SCOPE", message)]
        })?)
    } else {
        None
    };
    let root = match (member_root.as_ref(), workspace) {
        (Some(boundary), _) => boundary.path().to_owned(),
        (_, Some(workspace)) => workspace.admit_dir(&project.root).map_err(|message| {
            vec![Diagnostic::error_code(None, Span::default(), "E_CHECK_SESSION_WORKSPACE_PATH", message)]
        })?,
        _ => std::fs::canonicalize(&project.root).unwrap_or_else(|_| project.root.clone()),
    };
    let mut loader = Loader {
        workspace,
        explicit_members,
        offline_leaf,
        affected_source_read,
        explicit_member_remaining: explicit_members.map(|_| EXPLICIT_MEMBER_INPUT_BYTES),
        project,
        modules: Vec::new(),
        by_path: HashMap::new(),
        manifests: HashMap::new(),
        application_root: root.clone(),
        local_only: matches!(mode, LoadMode::LocalOnly | LoadMode::LocalSnapshot | LoadMode::LocalRefactor | LoadMode::LocalPartition),
        refactor_remaining: match mode {
            LoadMode::LocalRefactor => Some(REFACTOR_INPUT_BYTES),
            LoadMode::LocalPartition => Some(128 * 1024),
            _ => None,
        },
        two_file_partition: mode == LoadMode::LocalPartition,
        selections: manifest::Selections::for_application(&project.manifest),
        member_root,
        member_edges: HashMap::new(),
        ordinary_pins: HashMap::new(),
        active_packages: HashSet::from([root.clone()]),
        pinned_watch_sources: HashMap::new(),
        native_locks: BTreeMap::new(),
        diagnostics: Vec::new(),
        files: Vec::new(),
        watch_paths: Vec::new(),
        profile,
        cache,
        locked: matches!(mode, LoadMode::StableIdentity)
            .then(HashMap::new),
        source_watch: failed_watch.map(|attempt| WatchLoad {
            root: root.clone(),
            attempt,
            path_manifests: HashMap::new(),
        }),
    };
    // The held-store preparation already witnessed raw prior lock bytes;
    // they are not a V1-3 Git/package lookup or authority to mutate a lock.
    if offline_leaf.is_none() {
        if let Err(error) = loader.validate_lock(&root) {
            return Err(vec![Diagnostic::error_code(None, Span::default(), "E_PACKAGE_LOCK", error)]);
        }
    }
    loader.manifests.insert(root.clone(), project.manifest.clone());
    if explicit_members.is_none() && offline_leaf.is_none() { loader.watch_package_inputs(&root); }
    let entry = if let Some((source, ast)) = script {
        let package_entry = offline_leaf.is_some() && !project.single_file;
        loader.register_module(&root, &project.manifest, source, ast, package_entry, 0, true)
    } else {
        let member_entry;
        let entry = if loader.member_root.is_some() {
            member_entry = project.manifest.entry_path(&root);
            member_entry.as_path()
        } else {
            project.entry.as_path()
        };
        loader.load_module(&root, &project.manifest, entry, !project.single_file, 0, None)
    };
    let Some(entry) = entry else {
        if loader.diagnostics.is_empty() {
            loader.diagnostics.push(Diagnostic::error_plain(format!(
                "cannot load entry file {}",
                project.entry.display()
            )));
        }
        return Err(loader.into_watch_failure());
    };
    if crate::source::has_errors(&loader.diagnostics) {
        return Err(loader.into_watch_failure());
    }
    let identity = loader.locked.take().map(|locked| IdentityInputs {
        manifests: std::mem::take(&mut loader.manifests),
        locked,
    });
    let snapshot = matches!(mode, LoadMode::ConfigSnapshot | LoadMode::LocalSnapshot | LoadMode::LocalRefactor | LoadMode::LocalPartition);
    let consumed_configs = snapshot.then(|| {
        let locks = &loader.native_locks;
        let mut configs: Vec<_> = std::mem::take(&mut loader.manifests).into_iter().map(|(root, manifest)| {
            let lock_digest = locks[&root].as_ref().map(|(_, digest)| *digest);
            let path_manifest_digest = loader.source_watch.as_ref()
                .and_then(|watch| watch.path_manifests.get(&root)).copied();
            ConsumedConfig { root, manifest, lock_digest, path_manifest_digest }
        }).collect();
        configs.sort_by(|a, b| a.root.cmp(&b.root));
        configs
    });
    Ok(LoadedProject {
        modules: loader.modules,
        entry,
        root,
        manifest: project.manifest.clone(),
        files: loader.files,
        watch_paths: loader.watch_paths,
        identity,
        consumed_configs,
        pinned_watch_sources: loader.pinned_watch_sources,
    })
}

struct Loader<'a> {
    workspace: Option<&'a crate::project::LocalWorkspaceRoot>,
    explicit_members: Option<&'a crate::project::local_plan::ExplicitMembers>,
    affected_source_read: Option<&'a AffectedSourceRead<'a>>,
    offline_leaf: Option<&'a OfflineLeafInput>,
    explicit_member_remaining: Option<usize>,
    project: &'a Project,
    modules: Vec<ModuleUnit>,
    by_path: HashMap<PathBuf, usize>,
    manifests: HashMap<PathBuf, Manifest>,
    application_root: PathBuf,
    local_only: bool,
    refactor_remaining: Option<usize>,
    two_file_partition: bool,
    selections: manifest::Selections,
    member_root: Option<crate::project::LocalWorkspaceRoot>,
    member_edges: HashMap<PathBuf, HashMap<String, PathBuf>>,
    ordinary_pins: HashMap<PathBuf, PinnedPackage>,
    active_packages: HashSet<PathBuf>,
    pinned_watch_sources: HashMap<PathBuf, [u8; 32]>,
    // Keep the validated input, including absence, for both ordinary and
    // read-only identity resolution. Only config snapshots export digests.
    native_locks: NativeLocks,
    diagnostics: Vec<Diagnostic>,
    files: Vec<PathBuf>,
    watch_paths: Vec<PathBuf>,
    profile: Option<&'a str>,
    cache: Option<&'a mut ParseCache>,
    locked: Option<HashMap<PathBuf, manifest::identity_lock::LockedGit>>,
    source_watch: Option<WatchLoad<'a>>,
}

struct PinnedPackage {
    checkout: PathBuf,
    boundary: Option<crate::project::LocalWorkspaceRoot>,
    proof: manifest::identity_lock::PinnedCheckout,
}

impl PinnedPackage {
    fn new(root: &Path, pin: &manifest::SelectedPin) -> Result<Self, String> {
        let boundary = if pin.strict {
            Some(crate::project::LocalWorkspaceRoot::open(root)
                .map_err(|_| "E_GIT_PACKAGE_PATH: cannot identify the selected installed package")?)
        } else { None };
        if boundary.as_ref().is_some_and(|b| b.path() != root) {
            return Err("E_GIT_PACKAGE_PATH: installed package path is not exact".into());
        }
        let proof = if pin.strict {
            manifest::identity_lock::PinnedCheckout::new_named(pin.commit.clone())
        } else {
            manifest::identity_lock::PinnedCheckout::new(pin.commit.clone())
        };
        Ok(Self { checkout: pin.checkout.clone(), boundary, proof })
    }

    fn shares_pin(&self, other: &Self) -> bool {
        self.boundary.is_some() && other.boundary.is_some() && self.checkout == other.checkout
            && self.proof.commit() == other.proof.commit()
    }

    fn read_text(&mut self, file: &Path) -> Result<Option<(String, [u8; 32])>, String> {
        if let Some(boundary) = &self.boundary {
            if boundary.admit_file(file).ok().as_deref() != Some(file) {
                return Err("E_GIT_PACKAGE_PATH: installed input is redirected or outside its package".into());
            }
        }
        self.proof.read_text(&self.checkout, file)
    }

    fn prefetch(&mut self, files: impl IntoIterator<Item = PathBuf>) {
        self.proof.prefetch(&self.checkout, files);
    }
}

struct WatchLoad<'a> {
    root: PathBuf,
    attempt: &'a mut FailedWatchLoad,
    // Promoted only on loader success. Never extend a failed loader's retry set.
    path_manifests: HashMap<PathBuf, [u8; 32]>,
}

#[derive(Clone, Copy)]
struct ImportSite<'a> {
    source: &'a Arc<SourceFile>,
    span: Span,
    local_leaf: bool,
}

impl<'a> Loader<'a> {
    fn watch(&mut self, path: PathBuf, optional: bool) {
        let exists = path.exists();
        if exists && !self.files.contains(&path) {
            self.files.push(path.clone());
        }
        if (exists || optional) && !self.watch_paths.contains(&path) {
            self.watch_paths.push(path);
        }
    }

    fn watch_package_inputs(&mut self, root: &Path) {
        self.watch(root.join("wang.toml"), true);
        self.watch(root.join("wang.lock"), true);
    }

    fn into_watch_failure(mut self) -> Vec<Diagnostic> {
        if let Some(watch) = self.source_watch.take() {
            // Only files actually opened by this attempt and owned by the
            // current local project can extend a failed loader observation.
            watch.attempt.local_sources = self.modules.iter()
                .filter(|module| module.package_root == watch.root && module.source.path.starts_with(&watch.root))
                .map(|module| Arc::clone(&module.source))
                .collect();
        }
        self.diagnostics
    }

    /// Only the root project's ordinary sibling imports can extend the
    /// retry set before a module has been decoded, parsed or checked.
    fn observe_local_leaf(&mut self, package_root: &Path, file: &Path, site: ImportSite<'_>) -> Option<&mut FailedWatchLoad> {
        let watch = self.source_watch.as_mut()?;
        let parent = site.source.path.parent()?;
        (site.local_leaf
            && package_root == watch.root.as_path()
            && parent.starts_with(package_root)
            && file.parent() == Some(parent))
            .then_some(&mut *watch.attempt)
    }

    fn read_module_text(
        &mut self,
        package_root: &Path,
        file: &Path,
        canonical: &Path,
        imported_from: Option<ImportSite<'_>>,
    ) -> std::io::Result<String> {
        if let Some(remaining) = self.explicit_member_remaining.as_mut() {
            let message = self.explicit_members.expect("bounded explicit workspace").read_limit_error();
            let deny = || std::io::Error::new(std::io::ErrorKind::InvalidData, message);
            if self.modules.len() >= EXPLICIT_MEMBER_INPUT_FILES { return Err(deny()); }
            let cap = (*remaining).min(EXPLICIT_MEMBER_SOURCE_BYTES);
            let text = match self.affected_source_read {
                Some(read) => read(package_root, canonical, cap),
                None => read_refactor_text(canonical, cap),
            }.map_err(|_| deny())?;
            *remaining -= text.len();
            return Ok(text);
        }
        if let Some(remaining) = self.refactor_remaining.as_mut() {
            if !canonical.starts_with(package_root) || canonical.extension().is_none_or(|ext| ext != "wang")
                || self.modules.len() >= REFACTOR_INPUT_FILES
            {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "refactor source outside supported graph"));
            }
            let per_source = if self.two_file_partition { 64 * 1024 } else { REFACTOR_SOURCE_BYTES };
            let text = read_refactor_text(canonical, (*remaining).min(per_source))?;
            *remaining -= text.len();
            return Ok(text);
        }
        let Some(attempt) = imported_from
            .filter(|_| file == canonical)
            .and_then(|site| self.observe_local_leaf(package_root, file, site))
        else {
            return std::fs::read_to_string(canonical);
        };
        // Keep the bytes consumed by this attempt, never an extra disk read
        // that might acknowledge a repair between failure and publication.
        String::from_utf8(std::fs::read(canonical)?).map_err(|error| {
            attempt.invalid_utf8.insert(canonical.to_owned(), Sha256::digest(error.as_bytes()).into());
            std::io::Error::new(std::io::ErrorKind::InvalidData, "stream did not contain valid UTF-8")
        })
    }

    fn accept_depth(&mut self, path: &Path, depth: usize) -> bool {
        if depth < MAX_IMPORT_DEPTH {
            return true;
        }
        self.diagnostics.push(Diagnostic::error_code(
            None,
            Span::default(),
            "E_IMPORT_DEPTH",
            format!(
                "import into {} exceeds {MAX_IMPORT_DEPTH} active modules",
                crate::source::plain_path(path).display()
            ),
        ));
        false
    }

    fn load_module(
        &mut self,
        package_root: &Path,
        manifest: &Manifest,
        file: &Path,
        is_dep: bool,
        depth: usize,
        imported_from: Option<ImportSite<'_>>,
    ) -> Option<usize> {
        let io_diagnostic = |message| match imported_from {
            Some(site) => Diagnostic::error(Some(Arc::clone(site.source)), site.span, message),
            None => Diagnostic::error_plain(message),
        };
        if self.two_file_partition && (depth > 1 || self.modules.len() >= 2
            || file.parent() != Some(package_root) || file.extension().is_none_or(|ext| ext != "wang"))
        {
            self.diagnostics.push(io_diagnostic("module partition only admits one direct-child .wang import".into()));
            return None;
        }
        let admitted;
        let file = if let Some(workspace) = self.workspace {
            admitted = match workspace.admit_file(file) {
                Ok(admitted) => admitted,
                Err(message) => {
                    self.diagnostics.push(match imported_from {
                        Some(site) => Diagnostic::error_code(Some(Arc::clone(site.source)), site.span,
                            "E_CHECK_SESSION_WORKSPACE_PATH", message),
                        None => Diagnostic::error_code(None, Span::default(),
                            "E_CHECK_SESSION_WORKSPACE_PATH", message),
                    });
                    return None;
                }
            };
            admitted.as_path()
        } else {
            file
        };
        let member_boundary = self.member_root.as_ref()
            .filter(|_| package_root == self.application_root.as_path())
            .or_else(|| self.ordinary_pins.get(package_root).and_then(|pin| pin.boundary.as_ref()));
        let exact_member_file = match member_boundary {
            Some(boundary) => match boundary.admit_file(file) {
                Ok(exact) if exact.extension().and_then(|ext| ext.to_str()) == Some("wang") => Some(exact),
                _ => {
                    self.diagnostics.push(io_diagnostic(
                        "E_GIT_PACKAGE_PATH: installed entry or import is not an ordinary in-package .wang file".into()));
                    return None;
                }
            },
            None => None,
        };
        // The affected reader proves the exact final handle path and
        // ordinary ancestry before reading. Do not follow a pathname here
        // to infer that identity from a different filesystem operation.
        let canonical = match if self.affected_source_read.is_some() {
            Ok(file.to_path_buf())
        } else {
            std::fs::canonicalize(file)
        } {
            Ok(path) => path,
            Err(e) => {
                if e.kind() == std::io::ErrorKind::NotFound && depth < MAX_IMPORT_DEPTH {
                    if let Some(attempt) = imported_from.and_then(|site| self.observe_local_leaf(package_root, file, site)) {
                        if !attempt.missing_leaves.iter().any(|known| known == file) {
                            attempt.missing_leaves.push(file.to_owned());
                        }
                    }
                }
                self.diagnostics.push(io_diagnostic(format!(
                    "cannot open {}: {}",
                    file.display(),
                    e
                )));
                return None;
            }
        };
        // A local session may follow declared path packages, each with its
        // own root. A file import or entry is not a new package grant.
        if self.local_only && self.source_watch.is_some() && !canonical.starts_with(package_root) {
            self.diagnostics.push(io_diagnostic(
                "check session source is outside its package root; use a local path dependency".into(),
            ));
            return None;
        }
        if let Some(workspace) = self.workspace {
            if let Err(message) = workspace.admit_file(&canonical) {
                self.diagnostics.push(io_diagnostic(message));
                return None;
            }
        }
        if let Some(members) = self.explicit_members {
            if let Err(message) = members.validate_source(package_root, file, &canonical) {
                self.diagnostics.push(io_diagnostic(message.into()));
                return None;
            }
        }
        if let Some(exact) = exact_member_file {
            if canonical != exact {
                self.diagnostics.push(io_diagnostic("E_GIT_PACKAGE_PATH: installed source path is not exact".into()));
                return None;
            }
            // A parent package never inherits a nested package's source. The
            // complete declared owner map exists before any dependency source
            // load, so this is independent of import and traversal order.
            let owner = self.ordinary_pins.keys().filter(|root| canonical.starts_with(root))
                .max_by_key(|root| root.components().count())
                .map_or(self.application_root.as_path(), PathBuf::as_path);
            if owner != package_root {
                self.diagnostics.push(io_diagnostic(
                    "E_GIT_PACKAGE_SCOPE: file import belongs to another installed package; use its declared package name".into()));
                return None;
            }
        } else if self.ordinary_pins.iter().any(|(root, pin)| {
            root.as_path() != package_root && canonical.starts_with(root)
                && !self.ordinary_pins.get(package_root).is_some_and(|owner|
                    package_root.starts_with(root) && canonical.starts_with(package_root) && pin.shares_pin(owner))
        }) {
            self.diagnostics.push(io_diagnostic("pinned source is owned by a different package".into()));
            return None;
        }
        let pinned_file = if self.ordinary_pins.contains_key(package_root) {
            match pinned_source_path(package_root, file, &canonical) {
                Ok(member) => Some(member),
                Err(message) => {
                    self.diagnostics.push(io_diagnostic(message));
                    return None;
                }
            }
        } else {
            None
        };
        if let Some(&id) = self.by_path.get(&canonical) {
            if (self.locked.is_some() || self.selections.is_installed_only())
                && self.modules[id].package_root != package_root
            {
                let code = if self.selections.is_installed_only() { "E_GIT_PACKAGE_SCOPE" } else { "E_STABLE_SYMBOL_LOCK" };
                self.diagnostics.push(Diagnostic::error_code(
                    Some(self.modules[id].source.clone()), Span::default(),
                    code, "source module has conflicting checked package owners",
                ));
                return None;
            }
            return Some(id);
        }
        if !self.accept_depth(&canonical, depth) {
            return None;
        }
        let text = if let Some(member) = pinned_file {
            let checkout = self.ordinary_pins.get_mut(package_root).expect("selected pinned checkout");
            match checkout.read_text(&member) {
                Ok(Some((text, observed))) => {
                    if self.source_watch.is_some() {
                        self.pinned_watch_sources.insert(canonical.clone(), observed);
                    }
                    text
                }
                Ok(None) => {
                    self.diagnostics.push(io_diagnostic("pinned dependency source is not in its locked Git tree".into()));
                    return None;
                }
                Err(error) => {
                    self.diagnostics.push(io_diagnostic(error));
                    return None;
                }
            }
        } else {
            match self.read_module_text(package_root, file, &canonical, imported_from) {
                Ok(text) => text,
                Err(_) if self.affected_source_read.is_some() => {
                    let (source, span) = imported_from.map_or((None, Span::default()), |site|
                        (Some(Arc::clone(site.source)), site.span));
                    self.diagnostics.push(Diagnostic::error_code(source, span,
                        "E_WORKSPACE_AFFECTED_SOURCE",
                        "expected a bounded ordinary selected source under its exact workspace owner"));
                    return None;
                }
                Err(e) => {
                    self.diagnostics.push(io_diagnostic(format!(
                        "cannot read {}: {}",
                        canonical.display(),
                        e
                    )));
                    return None;
                }
            }
        };
        self.load_module_source(package_root, manifest, canonical, text, is_dep, depth)
    }

    /// Load a module from source text. Used for files and for built-in
    /// packages whose source is embedded in the compiler.
    fn load_module_source(
        &mut self,
        package_root: &Path,
        manifest: &Manifest,
        path: PathBuf,
        text: impl Into<String>,
        is_dep: bool,
        depth: usize,
    ) -> Option<usize> {
        if let Some(&id) = self.by_path.get(&path) {
            return Some(id);
        }
        if !self.accept_depth(&path, depth) {
            return None;
        }
        let text = text.into();
        let (source, ast, mut diagnostics) = if let Some(cache) = self.cache.as_deref_mut() {
            cache.parse(path, text)
        } else {
            let source = SourceFile::new(path, text);
            let (ast, diagnostics) = parser::parse_file(Arc::clone(&source));
            (source, ast, diagnostics)
        };
        let follow_imports = !diagnostics.iter().any(|diagnostic|
            diagnostic.code.as_deref() == Some(crate::lexer::UNEXPECTED_CHARACTER_CODE))
            && (self.offline_leaf.is_none() || !crate::source::has_errors(&diagnostics));
        self.diagnostics.append(&mut diagnostics);
        self.register_module(package_root, manifest, source, ast, is_dep, depth, follow_imports)
    }

    fn register_module(
        &mut self,
        package_root: &Path,
        manifest: &Manifest,
        source: std::sync::Arc<SourceFile>,
        ast: ModuleAst,
        is_dep: bool,
        depth: usize,
        follow_imports: bool,
    ) -> Option<usize> {
        let path = source.path.clone();
        let held_leaf = self.offline_leaf.is_some_and(|leaf| package_root == leaf.logical.as_path());
        if !held_leaf { self.watch(path.clone(), false); }
        let id = self.modules.len();
        self.modules.push(ModuleUnit {
            id,
            path: path.display().to_string(),
            source: source.clone(),
            ast,
            aliases: HashMap::new(),
            source_file_aliases: Default::default(),
            package_root: package_root.to_path_buf(),
            is_dep,
        });
        self.by_path.insert(path.clone(), id);

        // Registration retains the source and recovered AST for observation
        // and diagnostic recovery. Recovered imports in a lexically damaged
        // module never grant permission for another source or package read.
        if !follow_imports {
            return Some(id);
        }

        if depth == 0 && self.member_root.is_some() {
            // The application entry is in a physically disjoint local tree.
            // Once parsed, validate the declared graph before following any
            // import; lexical recovery above must not start package reads.
            if crate::source::has_errors(&self.diagnostics) {
                return Some(id);
            }
            if let Err(message) = self.prepare_member_graph() {
                self.diagnostics.push(Diagnostic::error_code(
                    Some(source.clone()), Span::default(), "E_GIT_PACKAGE_SCOPE", message));
                return Some(id);
            }
        }

        let imports: Vec<_> = self.modules[id]
            .ast
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Import(import) => Some(import.clone()),
                _ => None,
            })
            .collect();

        if let Some(leaf) = self.offline_leaf {
            // No other in-project files, child imports, ambient embedded
            // packages, or alternate resolver can extend this closed graph.
            let authorized = if held_leaf {
                depth == 1 && imports.is_empty()
            } else {
                depth == 0 && package_root == self.application_root.as_path()
                    && imports.len() == 1 && matches!(&imports[0].path,
                        ImportPath::Package(name) if name == &leaf.alias)
            };
            if !authorized {
                self.diagnostics.push(Diagnostic::error_code(
                    Some(source.clone()), Span::default(), "E_STORE_MODULE_SCOPE",
                    "expected one root package import and an import-free module leaf",
                ));
                return Some(id);
            }
        }

        if self.member_root.is_none() && path.starts_with(package_root) && !crate::source::has_errors(&self.diagnostics) {
            if let (Some(checkout), Some(parent)) = (self.ordinary_pins.get_mut(package_root), path.parent()) {
                checkout.prefetch(imports.iter().filter_map(|import| {
                    let ImportPath::File(request) = &import.path else { return None };
                    let mut pieces = Path::new(request).components()
                        .filter(|piece| !matches!(piece, std::path::Component::CurDir));
                    let std::path::Component::Normal(name) = pieces.next()? else { return None };
                    (pieces.next().is_none() && Path::new(name).extension().is_some_and(|ext| ext == "wang"))
                        .then(|| parent.join(name))
                }));
            }
        }

        let mut aliases: HashMap<String, usize> = HashMap::new();
        let mut source_file_aliases = std::collections::HashSet::new();
        for import in imports {
            let alias = match &import.path {
                ImportPath::File(path) => {
                    let relative = Path::new(path);
                    // Check the original relative spelling before any
                    // Windows verbatim PathBuf join can remove "dir/..".
                    if self.explicit_members.is_some_and(|members| members.is_entry_check())
                        && (relative.components().any(|part| part == std::path::Component::ParentDir)
                            || source.path.strip_prefix(package_root).ok()
                                .and_then(|base| local_file_import(base, relative)).is_none())
                    {
                        self.diagnostics.push(Diagnostic::error_code(Some(source.clone()), import.span,
                            "E_WORKSPACE_CHECK_OWNER", "file import must be package-relative without parent components"));
                        continue;
                    }
                    // Keep the original path for ordinary prefix admission.
                    // An intermediate reparse or absent directory is not
                    // erased by the lexical owner check above.
                    let target = match source.path.parent() {
                        Some(parent) => parent.join(path),
                        None => PathBuf::from(path),
                    };
                    let local_leaf = self.source_watch.is_some()
                        && matches!(relative.components().next(), Some(std::path::Component::Normal(_)))
                        && relative.components().count() == 1
                        && relative.extension().is_some_and(|ext| ext == "wang")
                        && {
                            let alias = import.alias.as_deref()
                                .or_else(|| relative.file_stem().and_then(|stem| stem.to_str()))
                                .unwrap_or("");
                            is_valid_identifier(alias) && !aliases.contains_key(alias)
                        };
                    let site = ImportSite { source: &source, span: import.span, local_leaf };
                    let Some(target_id) = self.load_module(
                        package_root, manifest, &target, is_dep, depth + 1, Some(site),
                    ) else {
                        continue;
                    };
                    let default_alias = Path::new(path)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_string();
                    let alias = import.alias.clone().unwrap_or(default_alias);
                    if !is_valid_identifier(&alias) {
                        self.diagnostics.push(Diagnostic::error(
                            Some(source.clone()),
                            import.span,
                            format!(
                                "invalid import alias `{}`; add `as some_name` after the path",
                                alias
                            ),
                        ));
                        continue;
                    }
                    let checked_file = source.path.strip_prefix(package_root).ok()
                        .and_then(|base| local_file_import(base, relative))
                        .is_some_and(|expected| {
                            let loaded = &self.modules[target_id];
                            loaded.package_root == package_root
                                && loaded.source.path.strip_prefix(package_root).ok() == Some(expected.as_path())
                        });
                    (alias, target_id, checked_file)
                }
                ImportPath::Package(name) => {
                    if self.refactor_remaining.is_some() {
                        self.diagnostics.push(Diagnostic::error_code(Some(source.clone()), import.span,
                            if self.two_file_partition { "E_NATIVE_PARTITION_SOURCE" } else { "E_REFACTOR_DEPENDENCY" },
                            if self.two_file_partition { "module partition admits no package imports" }
                            else { "rename plan allows only in-package file imports" }));
                        continue;
                    }
                    // Authorize the declared package, not its local alias or origin.
                    // Do this even if another import has already populated by_path.
                    if !self.project.manifest.modules.is_allowed(name, self.profile) {
                        let allowed = self
                            .project
                            .manifest
                            .modules
                            .effective_allow(self.profile)
                            .into_iter()
                            .collect::<Vec<_>>()
                            .join(", ");
                        self.diagnostics.push(
                            Diagnostic::error_code(
                                Some(source.clone()),
                                import.span,
                                "E_MODULE_DENIED",
                                format!(
                                    "module `{}` is not allowed under profile `{}`",
                                    name,
                                    self.profile.unwrap_or("default")
                                ),
                            )
                            .with_note(format!("allowed modules: {}", allowed)),
                        );
                        continue;
                    }
                    if let Some(leaf) = self.offline_leaf {
                        if held_leaf || depth != 0 || name != &leaf.alias
                            || !manifest.dependencies.contains_key(name)
                            || crate::builtin_packages::lookup(name).is_some()
                        {
                            self.diagnostics.push(Diagnostic::error_code(
                                Some(source.clone()), import.span, "E_STORE_MODULE_SCOPE",
                                "offline module binding did not match this declared root import",
                            ));
                            continue;
                        }
                        let alias = import.alias.clone().unwrap_or_else(|| name.clone());
                        if !is_valid_identifier(&alias) {
                            self.diagnostics.push(Diagnostic::error_code(
                                Some(source.clone()), import.span, "E_STORE_MODULE_SCOPE",
                                "invalid declared module import alias",
                            ));
                            continue;
                        }
                        let Some(dep_id) = self.load_module_source(&leaf.logical, &leaf.manifest,
                            leaf.path.clone(), leaf.text.as_str(), true, depth + 1) else { continue; };
                        (alias, dep_id, false)
                    } else if let Some(package) = crate::builtin_packages::lookup(name) {
                        let builtin_path =
                            PathBuf::from(format!("<wang-stdlib>/{}.wang", package.name));
                        let Some(dep_id) = self.load_module_source(
                            package_root,
                            manifest,
                            builtin_path,
                            package.source,
                            true,
                            depth + 1,
                        ) else {
                            continue;
                        };
                        let alias = import.alias.clone().unwrap_or_else(|| name.clone());
                        if !is_valid_identifier(&alias) {
                            self.diagnostics.push(Diagnostic::error(
                                Some(source.clone()),
                                import.span,
                                format!("invalid import alias `{}`", alias),
                            ));
                            continue;
                        }
                        (alias, dep_id, false)
                    } else {
                        let Some(dep) = manifest.dependencies.get(name).cloned() else {
                            self.diagnostics.push(Diagnostic::error(
                                Some(source.clone()),
                                import.span,
                                format!(
                                    "package `{}` is not declared in wang.toml [dependencies]",
                                    name
                                ),
                            ));
                            continue;
                        };
                        let checked_local = if let Some(local) = dep.local_package.as_ref() {
                            let admitted = self.explicit_members.is_some_and(|members|
                                members.manifests.get(package_root)
                                    .and_then(|declaring| declaring.dependencies.get(name))
                                    .and_then(|captured| captured.local_package.as_ref()) == Some(local)
                                && members.edges.get(package_root).is_some_and(|edges| edges.contains_key(name)));
                            if !admitted || self.member_root.is_some() || self.locked.is_some() {
                                self.diagnostics.push(Diagnostic::error_code(Some(source.clone()), import.span,
                                    "E_WORKSPACE_LOCAL_SCOPE", "versioned local dependency lacks its checked workspace edge"));
                                continue;
                            }
                            true
                        } else {
                            false
                        };
                        if self.local_only && ((!checked_local && dep.path.is_none())
                            || dep.git.is_some() || dep.git_package.is_some()) {
                            self.diagnostics.push(Diagnostic::error_code(
                                Some(source.clone()), import.span, "E_CHECK_SESSION_NONLOCAL",
                                format!("cannot check dependency `{name}`: only local path and embedded packages are supported"),
                            ));
                            continue;
                        }
                        let dep_root = match self.resolve_dependency(package_root, name, &dep) {
                            Ok(root) => root,
                            Err(message) => {
                                self.diagnostics.push(if self.locked.is_some() {
                                    Diagnostic::error_code(Some(source.clone()), import.span, "E_STABLE_SYMBOL_LOCK", message)
                                } else {
                                    Diagnostic::error(Some(source.clone()), import.span, message)
                                });
                                continue;
                            }
                        };
                        let dep_manifest = match self.manifest_for(&dep_root, dep.path.is_some()) {
                            Ok(manifest) => manifest,
                            Err(e) => {
                                self.diagnostics.push(Diagnostic::error(
                                    Some(source.clone()),
                                    import.span,
                                    e,
                                ));
                                continue;
                            }
                        };
                        let dep_entry = if let Some(members) = self.explicit_members {
                            match members.declared_entry(&dep_root, &dep_manifest) {
                                Ok(entry) => entry,
                                Err(message) => {
                                    self.diagnostics.push(Diagnostic::error(Some(source.clone()), import.span, message));
                                    continue;
                                }
                            }
                        } else {
                            dep_manifest.entry_path(&dep_root)
                        };
                        let site = ImportSite { source: &source, span: import.span, local_leaf: false };
                        let scoped = self.selections.is_installed_only();
                        if scoped && !self.active_packages.insert(dep_root.clone()) {
                            self.diagnostics.push(Diagnostic::error_code(
                                Some(source.clone()), import.span, "E_GIT_PACKAGE_CYCLE",
                                format!("dependency {name} closes an installed package cycle"),
                            ));
                            continue;
                        }
                        let dependency = self.load_module(
                            &dep_root, &dep_manifest, &dep_entry, true, depth + 1, Some(site),
                        );
                        if scoped { self.active_packages.remove(&dep_root); }
                        let Some(dep_id) = dependency else { continue; };
                        let alias = import.alias.clone().unwrap_or_else(|| name.clone());
                        if !is_valid_identifier(&alias) {
                            self.diagnostics.push(Diagnostic::error(
                                Some(source.clone()),
                                import.span,
                                format!("invalid import alias `{}`", alias),
                            ));
                            continue;
                        }
                        (alias, dep_id, false)
                    }
                }
            };
            if aliases.contains_key(&alias.0) {
                self.diagnostics.push(Diagnostic::error(
                    Some(source.clone()),
                    import.span,
                    format!("duplicate import alias `{}`", alias.0),
                ));
            } else {
                if alias.2 {
                    source_file_aliases.insert(alias.0.clone());
                }
                aliases.insert(alias.0, alias.1);
            }
        }
        self.modules[id].aliases = aliases;
        self.modules[id].source_file_aliases = source_file_aliases;
        let _ = self.project;
        let _ = Span::default();
        Some(id)
    }

    fn validate_lock(&mut self, root: &Path) -> Result<(), String> {
        if self.explicit_members.is_some() {
            self.native_locks.insert(root.to_owned(), None);
            return Ok(());
        }
        if let Some(workspace) = self.workspace {
            workspace.admit_file(&root.join("wang.lock"))?;
        }
        let path = root.join("wang.lock");
        if self.two_file_partition {
            match std::fs::symlink_metadata(&path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    self.native_locks.insert(root.to_owned(), None);
                    return Ok(());
                }
                _ => return Err("module partition requires an absent wang.lock".into()),
            }
        }
        if self.refactor_remaining.is_some() {
            let input = match read_refactor_text(&path, REFACTOR_CONFIG_BYTES) {
                Ok(text) => Some((manifest::parse_lock(&path, &text)?, Sha256::digest(text.as_bytes()).into())),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.to_string()),
            };
            self.native_locks.insert(root.to_owned(), input);
            return Ok(());
        }
        if let Some(checkout) = self.ordinary_pins.get_mut(root) {
            let input = checkout.read_text(&path)?
                .map(|(text, observed)| {
                    let digest = if self.source_watch.is_some() {
                        observed
                    } else {
                        Sha256::digest(text.as_bytes()).into()
                    };
                    manifest::parse_lock(&path, &text).map(|lock| (lock, digest))
                }).transpose()?;
            self.native_locks.insert(root.to_owned(), input);
            return Ok(());
        }
        let read = manifest::read_lock(root)?;
        let input = read.map(|(lock, text)| {
            (lock, Sha256::digest(text.as_bytes()).into())
        });
        self.native_locks.insert(root.to_owned(), input);
        Ok(())
    }

    fn prepare_member_graph(&mut self) -> Result<(), String> {
        let lock = self.native_locks.get(&self.application_root)
            .ok_or("missing application lock input")?.as_ref().map(|(lock, _)| lock);
        let graph = manifest::installed_source_graph(&self.application_root, &self.project.manifest, lock)?;
        for (root, selected) in graph.pins {
            let pin = PinnedPackage::new(&root, &selected)?;
            self.ordinary_pins.insert(root, pin);
        }
        self.manifests.extend(graph.manifests);
        self.member_edges = graph.edges;
        Ok(())
    }

    fn resolve_dependency(
        &mut self, root: &Path, name: &str, dep: &manifest::Dependency,
    ) -> Result<PathBuf, String> {
        if self.member_root.is_some() {
            return self.member_edges.get(root).and_then(|edges| edges.get(name)).cloned()
                .ok_or_else(|| format!("E_GIT_PACKAGE_SCOPE: dependency {name} lacks a checked installed package edge"));
        }
        if let Some(members) = self.explicit_members {
            return members.edges.get(root).and_then(|edges| edges.get(name)).cloned()
                .ok_or_else(|| "E_WORKSPACE_TEST_OWNER: missing exact declared local dependency".into());
        }
        if let Some(workspace) = self.workspace {
            // The normal local-only guard already rejects Git and mixed edges.
            // Authorize the resolver's path before it can canonicalize it.
            let path = dep.path.as_deref().ok_or("workspace dependency is not a local path")?;
            workspace.admit_dir(&root.join(path))?;
        }
        let key = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let app = self.native_locks.get(&self.application_root)
            .ok_or("missing application lock input")?.as_ref().map(|(lock, _)| lock);
        let transitive = key != self.application_root;
        let parent = if transitive {
            self.native_locks.get(&key)
                .ok_or("checked source is missing its package lock input")?.as_ref().map(|(lock, _)| lock)
        } else {
            None
        };
        if self.locked.is_some() && dep.git_package.is_some() {
            return Err("E_GIT_PACKAGE_SCOPE: stable identity queries do not yet admit Git subdirectory packages".into());
        }
        if dep.path.is_some() && self.ordinary_pins.get(&key).is_some_and(|pin| pin.boundary.is_some()) {
            return Err(format!("E_GIT_PACKAGE_SCOPE: installed Git package cannot delegate to path dependency {name}"));
        }
        if let Some(locked) = &mut self.locked {
            // A missing transitive parent lock is NOT an invitation to use
            // the application's pin as authority for that dependency.
            let (declaring, constraint) = if transitive { (parent, app) } else { (app, None) };
            let (root, pin) =
                manifest::identity_lock::resolve(root, name, dep, declaring, constraint)?;
            if let Some(pin) = pin {
                if locked.insert(root.clone(), pin.clone()).is_some_and(|previous| previous != pin) {
                    return Err(format!("conflicting locked identities for dependency {name}"));
                }
            }
            Ok(root)
        } else {
            let (path, selected) = self.selections.load(root, name, dep, app, parent)?;
            if let Some(pin) = selected {
                let canonical = path.canonicalize()
                    .map_err(|_| "cannot identify the selected pinned package")?;
                let proposed = PinnedPackage::new(&canonical, &pin)?;
                if let Some(existing) = self.ordinary_pins.get(&canonical) {
                    if existing.checkout != pin.checkout || existing.proof.commit() != pin.commit
                        || existing.boundary.is_some() != pin.strict
                    {
                        return Err("conflicting selected commits for one cached package".into());
                    }
                } else {
                    // The repository root can be a separate package from an
                    // already admitted child. It cannot steal any child input
                    // (or bless a previously consumed unpinned source).
                    if self.manifests.contains_key(&canonical) || self.modules.iter().any(|module| {
                        let owner = &module.package_root;
                        module.source.path.starts_with(&canonical)
                            && !(owner != &canonical && owner.starts_with(&canonical)
                                && self.ordinary_pins.get(owner)
                                    .is_some_and(|existing| proposed.shares_pin(existing)))
                    }) {
                        return Err("a cached package was already consumed without its selected pin".into());
                    }
                    self.ordinary_pins.insert(canonical.clone(), proposed);
                }
                return Ok(canonical);
            }
            if !self.ordinary_pins.is_empty() {
                if let Ok(canonical) = path.canonicalize() {
                    if self.ordinary_pins.iter().any(|(root, pin)|
                        canonical == *root || (pin.boundary.is_some() && canonical.starts_with(root)))
                    {
                        if dep.path.is_some() {
                            return Err("one source root cannot be both a local path and a pinned Git package".into());
                        }
                        return Ok(canonical);
                    }
                }
            }
            Ok(path)
        }
    }

    fn manifest_for(&mut self, root: &Path, path_dependency: bool) -> Result<Manifest, String> {
        if let Some(members) = self.explicit_members {
            return members.manifests.get(root).cloned()
                .ok_or_else(|| "E_WORKSPACE_TEST_OWNER: missing captured member manifest".into());
        }
        if self.member_root.is_some() {
            let manifest = self.manifests.get(root).cloned()
                .ok_or("E_GIT_PACKAGE_SCOPE: package has no validated installed manifest")?;
            self.watch_package_inputs(root);
            return Ok(manifest);
        }
        let canonical = match self.workspace {
            Some(workspace) => {
                let root = workspace.admit_dir(root)?;
                workspace.admit_file(&root.join("wang.toml"))?;
                root
            }
            None => std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()),
        };
        let manifest = if let Some(cached) = self.manifests.get(&canonical) {
            cached.clone()
        } else {
            let manifest = if let Some(checkout) = self.ordinary_pins.get_mut(&canonical) {
                let path = canonical.join("wang.toml");
                checkout.prefetch([path.clone(), canonical.join("wang.lock")]);
                let (text, observed) = checkout.read_text(&path)?
                    .ok_or("pinned dependency manifest is missing from its locked Git tree")?;
                let manifest = Manifest::parse(&path, &text)?;
                if let Some(watch) = &mut self.source_watch {
                    watch.path_manifests.insert(canonical.clone(), observed);
                }
                manifest
            } else {
                match &mut self.source_watch {
                    Some(watch) if path_dependency => {
                        let (manifest, text) = Manifest::load_with_text(&canonical)?;
                        watch.path_manifests.insert(canonical.clone(), Sha256::digest(text.as_bytes()).into());
                        manifest
                    }
                    _ => Manifest::load(&canonical)?,
                }
            };
            self.validate_lock(&canonical)?;
            self.manifests.insert(canonical.clone(), manifest.clone());
            manifest
        };
        // A Windows package cache path need not have the canonical prefix
        // used in the consumed lock map. Register the exact validated root.
        self.watch_package_inputs(if self.source_watch.is_some() { &canonical } else { root });
        Ok(manifest)
    }
}

/// Preserve in-package relative imports while refusing lexical escape and
/// paths that only resolve to a different tracked input through a reparse.
fn pinned_source_path(root: &Path, file: &Path, canonical: &Path) -> Result<PathBuf, String> {
    use std::path::Component::*;
    let invalid = || "pinned dependency source is not an exact in-package file".to_owned();
    let relative = file.strip_prefix(root).map_err(|_| invalid())?;
    let mut member = PathBuf::new();
    for component in relative.components() {
        match component {
            Normal(name) => member.push(name),
            CurDir => {}
            ParentDir if member.pop() => {}
            _ => return Err(invalid()),
        }
    }
    let member = root.join(member);
    if member != canonical {
        return Err(invalid());
    }
    Ok(member)
}

pub(crate) fn is_valid_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first == '_' || first.is_alphabetic()) {
        return false;
    }
    chars.all(|c| c == '_' || c.is_alphanumeric())
}

pub fn module_files(modules: &[ModuleUnit]) -> HashSet<PathBuf> {
    modules.iter().map(|m| PathBuf::from(&m.path)).collect()
}
