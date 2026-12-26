//! One dependency selection per load/get. The application's lock and an
//! independently maintained declaring package lock are distinct inputs.
use super::{
    ambiguous_git_pin, ensure_commit, git_head, load_lock, ref_tip, resolve_dependency, update,
    Dependency, LockFile, LockPackage, LockSelector, Manifest, Project, LOCK_VERSION, MEMBER_LOCK_VERSION,
};
use super::install::{self, ExactSource, PreparedSource};
use crate::project::LocalWorkspaceRoot;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Load,
    Get,
    Update,
}

struct Checkout {
    origin: String,
    reference: Option<String>,
    is_tag: bool,
    // Unpinned source loading does not require a Git query. If a later
    // parent demands a pin, compare to this checkout, never replace it.
    commit: Option<String>,
}

/// A physical Git object and the package path that imports may use are
/// deliberately separate. The loader verifies member-prefixed tree entries.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SelectedPin {
    pub(crate) checkout: PathBuf,
    pub(crate) commit: String,
    pub(crate) strict: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct MemberKey {
    origin: String,
    subdir: String,
}

#[derive(Default)]
pub(crate) struct Selections {
    installed_only: bool,
    by_location: HashMap<PathBuf, Checkout>,
    by_key: HashMap<(String, String, Option<String>), PathBuf>,
    member_locations: HashMap<MemberKey, PathBuf>,
    prepared_source: Option<(ExactSource, PathBuf)>,
}

pub(super) fn conflict(name: &str) -> String {
    format!("conflicting wang.lock pins for dependency {name}; align the application and declaring package locks")
}

pub(super) fn select<'a>(
    lock: Option<&'a LockFile>,
    name: &str,
    origin: &str,
) -> Result<Option<&'a LockPackage>, String> {
    select_at(lock, name, origin, None)
}

fn select_at<'a>(
    lock: Option<&'a LockFile>,
    name: &str,
    origin: &str,
    subdir: Option<&str>,
) -> Result<Option<&'a LockPackage>, String> {
    let Some(lock) = lock else { return Ok(None); };
    let row = lock.git_entry_at(name, origin, subdir)?;
    if row.is_some_and(|p| !p.commit.as_deref().is_some_and(super::is_commit_id)) {
        return Err(format!("invalid wang.lock commit for dependency {name}"));
    }
    Ok(row)
}

fn declared_selector(name: &str, dep: &Dependency) -> Result<LockSelector, String> {
    if dep.tag.as_deref().or(dep.branch.as_deref())
        .is_some_and(|reference| !super::valid_lock_ref_name(reference)) {
        return Err(format!("invalid Git reference for dependency {name}"));
    }
    Ok(match (&dep.tag, &dep.branch) {
        (Some(_), _) => LockSelector::Tag,
        (None, Some(_)) => LockSelector::Branch,
        (None, None) => LockSelector::Head,
    })
}

/// Legacy default HEAD is unambiguous; a named v1 pin cannot prove its kind.
pub(super) fn check_reference(
    name: &str, selected: Option<&LockPackage>, dependency: &Dependency,
) -> Result<(), String> {
    let reference = dependency.tag.as_deref().or(dependency.branch.as_deref());
    let kind = declared_selector(name, dependency)?;
    if selected.is_some_and(|pin| pin.tag.as_deref() != reference
        || pin.selector.is_some_and(|selector| selector != kind)) {
        return Err(format!(
            "wang.lock reference does not match dependency {name}; align its declaring lock or explicitly update the application lock"
        ));
    }
    if selected.is_some_and(|pin| pin.selector.is_none() && pin.tag.is_some()) {
        return Err(format!(
            "legacy named Git pin for dependency {name} has no selector kind; run wang get --update in the lock-owning package"
        ));
    }
    Ok(())
}

// This legacy graph has no captured explicit workspace member plan. Refuse
// the whole declaring owner before choosing any of its dependency routes.
fn require_legacy_owner(manifest: &Manifest) -> Result<(), String> {
    if manifest.dependencies.values().any(|dep| dep.local_package.is_some()) {
        return Err("E_WORKSPACE_LOCAL_SCOPE: versioned local dependencies require an explicit checked workspace member".into());
    }
    Ok(())
}

impl Selections {
    pub(crate) fn for_application(manifest: &Manifest) -> Self {
        Self { installed_only: manifest.uses_git_packages(), ..Self::default() }
    }

    pub(crate) fn is_installed_only(&self) -> bool { self.installed_only }

    /// The loader supplies the same validated snapshots it uses for watch
    /// baselines. An edge from the application has no separate parent lock.
    pub(crate) fn load(
        &mut self,
        root: &Path,
        name: &str,
        dep: &Dependency,
        app: Option<&LockFile>,
        parent: Option<&LockFile>,
    ) -> Result<(PathBuf, Option<SelectedPin>), String> {
        self.edge(root, name, dep, app, parent, Mode::Load)
            .map(|(path, _, pin)| (path, pin))
    }

    fn edge(
        &mut self,
        root: &Path,
        name: &str,
        dep: &Dependency,
        app: Option<&LockFile>,
        parent: Option<&LockFile>,
        mode: Mode,
    ) -> Result<(PathBuf, Option<LockPackage>, Option<SelectedPin>), String> {
        if dep.local_package.is_some() {
            return Err("E_WORKSPACE_LOCAL_SCOPE: a versioned local dependency cannot use the legacy dependency graph".into());
        }
        let member = dep.git_package.as_ref();
        if member.is_some() {
            dep.validate_source(name)?;
            if !self.installed_only || mode == Mode::Update {
                return Err("E_GIT_PACKAGE_SCOPE: declare a Git member in the application manifest and use offline wang get with its separately installed named checkout".into());
            }
        }
        let member_dep;
        let dep = match member {
            Some(member) => {
                // Reuse exact named-selector/cache validation, never the
                // declaring-package path resolver or acquiring root fallback.
                member_dep = Dependency {
                    git: Some(member.origin.clone()),
                    tag: member.tag.clone(),
                    branch: member.branch.clone(),
                    ..Dependency::default()
                };
                &member_dep
            }
            None => dep,
        };
        let Some(origin) = dep.git.as_deref().filter(|_| dep.path.is_none()) else {
            return resolve_dependency(root, dep).map(|p| (p, None, None));
        };
        let subdir = member.map(|p| p.subdir.as_str());
        // Select both exact keys before any access to this dependency cache.
        let project = select_at(app, name, origin, subdir)?;
        let declaring = select_at(parent, name, origin, subdir)?;
        check_reference(name, declaring, dep)?;
        if mode != Mode::Update {
            check_reference(name, project, dep)?;
        }
        let owner = declaring.and_then(|p| p.commit.as_deref());
        let old = project.and_then(|p| p.commit.as_deref());
        if mode != Mode::Update && owner.is_some() && old.is_some() && owner != old {
            return Err(conflict(name));
        }
        let required = if mode == Mode::Update {
            owner
        } else {
            old.or(owner)
        };
        let tag = dep.tag.as_deref();
        let branch = dep.branch.as_deref();
        let prepared = self.prepared_source.as_ref().filter(|(source, _)| source.matches(origin, tag, branch));
        let required = match prepared {
            Some((source, _)) if required.is_some_and(|pin| pin != source.commit.as_str()) => {
                return Err(conflict(name));
            }
            Some((source, _)) => Some(source.commit.as_str()),
            None => required,
        };
        let selector = declared_selector(name, dep)?;
        let named = selector != LockSelector::Head;
        if self.installed_only {
            if !named {
                return Err(format!("E_GIT_PACKAGE_SCOPE: offline Git member graph requires a named Git ref for dependency {name}"));
            }
            if mode == Mode::Load && required.is_none() {
                return Err(format!("E_GIT_PACKAGE_PIN: dependency {name} is not locked for this Git package; run wang get offline"));
            }
        }
        let legacy_cache = || super::package_cache_dir_under(&super::wang_home(), origin, tag, branch);
        let cache = match prepared {
            Some((_, repo)) => repo.clone(),
            None if self.installed_only && named && required.is_some() => {
                let exact = ExactSource::new(origin, tag, branch, required.expect("checked exact pin"))?;
                exact.lookup(name)?.unwrap_or_else(legacy_cache)
            }
            None => legacy_cache(),
        };

        let source = (mode == Mode::Update)
            .then(|| update::remote_ref(name, dep))
            .transpose()?;
        let path = if named && mode != Mode::Update {
            // No acquiring resolver here: a vanished or unsafe slot is an
            // offline refusal, not a reason to clone or use an ancestor Git dir.
            if self.installed_only {
                LocalWorkspaceRoot::open(&cache).map_err(|_| {
                    format!("E_GIT_PACKAGE_PATH: missing or redirected installed Git slot for {name}")
                })?;
            }
            update::installed_named_slot(&cache, name)?
        } else {
            let acquired = resolve_dependency(root, dep)?;
            if named { update::installed_named_slot(&acquired, name)? } else { acquired }
        };
        let location = path.canonicalize().map_err(|e| {
            format!("cannot identify Git checkout for dependency {name}: {e}")
        })?;
        let key = (name.to_owned(), origin.to_owned(), subdir.map(str::to_owned));
        if self.by_key.get(&key).is_some_and(|prior| prior != &location) {
            return Err(ambiguous_git_pin(name));
        }
        let reference = dep.tag.as_ref().or(dep.branch.as_ref());
        let commit = if let Some(first) = self.by_location.get_mut(&location) {
            if first.origin != origin
                || first.reference.as_ref() != reference
                || first.is_tag != dep.tag.is_some()
            {
                return Err(conflict(name));
            }
            if required.is_some() && first.commit.is_none() {
                first.commit = Some(git_head(&path)?);
            }
            if required.is_some() && required != first.commit.as_deref() {
                return Err(conflict(name));
            }
            if mode == Mode::Update {
                // A second alias may itself have an immutable tag constraint.
                let tip = first.commit.as_deref().ok_or("missing verified Git update")?;
                update::check_tag(name, dep, project, tip)?;
            }
            first.commit.clone()
        } else {
            let commit = if let Some(source) = source {
                let tip = update::refresh_to_tip(&path, name, dep, project, &source, owner)?;
                Some(tip)
            } else if let Some(pin) = required {
                if self.installed_only {
                    update::require_installed_pin(&path, name, origin, pin)?;
                } else if named {
                    update::ensure_named_pin(&path, name, origin, pin)?;
                } else {
                    ensure_commit(&path, pin, origin)?;
                }
                if let Some(reference) = reference.filter(|_| !self.installed_only) {
                    if ref_tip(&path, reference).is_some_and(|tip| tip != pin) {
                        eprintln!(
                            "[wang] lock: `{name}` reference `{reference}` moved; keeping pinned commit {pin} (use `wang get --update` to advance)"
                        );
                    }
                }
                Some(pin.to_owned())
            } else if named {
                Some(update::admitted_named_tip(&path, name, origin)?)
            } else if mode == Mode::Get {
                Some(git_head(&path)?)
            } else {
                None
            };
            self.by_location.insert(location.clone(), Checkout {
                origin: origin.to_owned(),
                reference: reference.cloned(),
                is_tag: dep.tag.is_some(),
                commit: commit.clone(),
            });
            commit
        };
        let package = match subdir {
            Some(subdir) => {
                let key = MemberKey { origin: origin.to_owned(), subdir: subdir.to_owned() };
                if self.member_locations.get(&key).is_some_and(|prior| prior != &location) {
                    return Err(format!("E_GIT_PACKAGE_PIN: one Git package selects incompatible checkouts for {name}"));
                }
                let boundary = LocalWorkspaceRoot::open(&location)
                    .map_err(|_| format!("E_GIT_PACKAGE_PATH: cannot identify the checkout for {name}"))?;
                let root = boundary.admit_dir(&location.join(subdir))
                    .map_err(|_| format!("E_GIT_PACKAGE_PATH: missing or redirected Git package subdir for {name}"))?;
                if root.canonicalize().ok().as_deref() != Some(root.as_path()) {
                    return Err(format!("E_GIT_PACKAGE_PATH: Git package subdir is not exact for {name}"));
                }
                self.member_locations.insert(key, location.clone());
                root
            }
            None => path,
        };
        let consumed_pin = if mode == Mode::Load || self.installed_only {
            required.map(str::to_owned).or_else(|| if named { commit.clone() } else { None })
                .map(|commit| SelectedPin { checkout: location.clone(), commit, strict: self.installed_only })
        } else {
            None
        };
        let first_key = self.by_key.insert(key, location).is_none();
        let row = if first_key && mode != Mode::Load {
            let commit = commit.ok_or("cannot record an unverified Git checkout")?;
            Some(LockPackage {
                name: name.to_owned(),
                git: Some(origin.to_owned()),
                selector: Some(selector),
                tag: reference.cloned(),
                subdir: subdir.map(str::to_owned),
                commit: Some(commit),
            })
        } else {
            None
        };
        Ok((package, row, consumed_pin))
    }
}

pub(super) fn direct(
    root: &Path,
    name: &str,
    dep: &Dependency,
    update: bool,
) -> Result<PathBuf, String> {
    if dep.local_package.is_some() || dep.git_package.is_some() || dep.path.is_some() || dep.git.is_none() {
        return resolve_dependency(root, dep);
    }
    let mode = if update { Mode::Update } else { Mode::Load };
    Selections::default()
        .edge(root, name, dep, load_lock(root)?.as_ref(), None, mode)
        .map(|v| v.0)
}

/// Exact named routes and the already validated declaring manifests. Ordinary
/// source loading may consume this graph, never resolve a second route.
pub(crate) struct InstalledSourceGraph {
    pub(crate) pins: HashMap<PathBuf, SelectedPin>,
    pub(crate) manifests: HashMap<PathBuf, Manifest>,
    pub(crate) edges: HashMap<PathBuf, HashMap<String, PathBuf>>,
}

pub(crate) fn installed_application_root(root: &Path) -> Result<LocalWorkspaceRoot, String> {
    let app = LocalWorkspaceRoot::open(root)
        .map_err(|_| "E_GIT_PACKAGE_PATH: cannot identify application package directory")?;
    // Validate the original configured chain, not a spelling recovered after
    // canonicalization. The application file owner must be disjoint from the
    // whole cache, even before the source has granted an import.
    let pkg = LocalWorkspaceRoot::open(&super::wang_home().join("pkg"))
        .map_err(|_| "E_GIT_PACKAGE_PATH: missing or redirected configured Wang package cache")?;
    if app.path().starts_with(pkg.path()) || pkg.path().starts_with(app.path()) {
        return Err("E_GIT_PACKAGE_SCOPE: application source root overlaps the installed package cache".into());
    }
    for name in ["wang.toml", "wang.lock"] {
        let file = app.path().join(name);
        app.admit_file(&file).map_err(|_| "E_GIT_PACKAGE_PATH: invalid application package input")?;
        match file.canonicalize() {
            Ok(actual) if actual == file => {}
            Err(error) if name == "wang.lock" && error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err("E_GIT_PACKAGE_PATH: application package input is not exact".into()),
        }
    }
    Ok(app)
}

pub(crate) fn installed_source_graph(
    root: &Path, manifest: &Manifest, lock: Option<&LockFile>,
) -> Result<InstalledSourceGraph, String> {
    let mut walk = Walk::new(root, Selections::for_application(manifest), Mode::Load, lock);
    walk.visit(root, manifest, None, false)?;
    walk.verify_installed_entries()?;
    Ok(InstalledSourceGraph {
        pins: walk.owners.into_iter().filter_map(|(path, pin)| pin.map(|pin| (path, pin))).collect(),
        manifests: walk.manifests,
        edges: walk.edges,
    })
}

struct Walk<'a> {
    app: Option<&'a LockFile>,
    mode: Mode,
    selections: Selections,
    visited: HashSet<PathBuf>,
    active: HashSet<PathBuf>,
    owners: HashMap<PathBuf, Option<SelectedPin>>,
    entries: BTreeMap<PathBuf, PathBuf>,
    manifests: HashMap<PathBuf, Manifest>,
    edges: HashMap<PathBuf, HashMap<String, PathBuf>>,
    installed_edges: usize,
    packages: Vec<PathBuf>,
    rows: Vec<LockPackage>,
}

impl<'a> Walk<'a> {
    fn new(root: &Path, selections: Selections, mode: Mode, app: Option<&'a LockFile>) -> Self {
        let owners = if selections.is_installed_only() {
            HashMap::from([(root.to_owned(), None)])
        } else {
            HashMap::new()
        };
        Self {
            app, mode, selections, owners,
            visited: HashSet::new(),
            active: HashSet::from([root.to_owned()]),
            entries: BTreeMap::new(), manifests: HashMap::new(), edges: HashMap::new(),
            installed_edges: 0, packages: Vec::new(), rows: Vec::new(),
        }
    }

    fn verify_installed_entries(&self) -> Result<(), String> {
        for (root, entry) in &self.entries {
            let pin = self.owners.get(root).and_then(Option::as_ref)
                .ok_or("E_GIT_PACKAGE_SCOPE: installed entry has no checked owner")?;
            let mut proof = super::identity_lock::PinnedCheckout::new_named(pin.commit.clone());
            // The loader will compare bytes for consumed source before
            // parsing. For an unused declaration prove the tree entry without
            // opening its source. The get transaction checks the live bytes.
            let present = if self.mode == Mode::Load {
                proof.has_regular_input(&pin.checkout, entry)?
            } else {
                proof.read_text(&pin.checkout, entry)?.is_some()
            };
            if !present {
                return Err("E_GIT_PACKAGE_PATH: package entry is not in the selected Git tree".into());
            }
        }
        Ok(())
    }

    fn claim_installed_owner(
        &mut self, name: &str, path: &Path, pin: Option<&SelectedPin>,
    ) -> Result<(), String> {
        if !self.selections.is_installed_only() {
            return Ok(());
        }
        let conflict = || format!("E_GIT_PACKAGE_SCOPE: dependency {name} has conflicting installed package ownership");
        if let Some(previous) = self.owners.get(path) {
            if previous.as_ref() != pin { return Err(conflict()); }
            return Ok(());
        }
        // Do not read a second overlapping manifest under a less restrictive
        // path authority. Two different logical Git roots may nest only inside
        // the same checked snapshot, e.g. repo root plus one member.
        for (other, previous) in &self.owners {
            if (path.starts_with(other) || other.starts_with(path))
                && (pin.is_some() || previous.is_some())
                && (pin.is_none() || pin != previous.as_ref())
            {
                return Err(conflict());
            }
        }
        if self.entries.iter().any(|(owner, entry)| {
            path != owner && path.starts_with(owner) && entry.starts_with(path)
        }) {
            return Err(conflict());
        }
        if self.owners.len() >= 4096 || self.active.len() >= crate::loader::MAX_IMPORT_DEPTH {
            return Err("E_GIT_PACKAGE_SCOPE: installed package graph exceeds its bounded size or depth".into());
        }
        self.owners.insert(path.to_owned(), pin.cloned());
        Ok(())
    }

    fn visit(
        &mut self,
        root: &Path,
        manifest: &Manifest,
        parent: Option<&LockFile>,
        pinned: bool,
    ) -> Result<(), String> {
        require_legacy_owner(manifest)?;
        let installed = self.selections.is_installed_only();
        for (name, dep) in &manifest.dependencies {
            if (installed || pinned) && dep.path.is_some() {
                return Err(format!("E_GIT_PACKAGE_SCOPE: path dependency {name} is not admitted in the installed Git graph"));
            }
            if installed {
                self.installed_edges += 1;
                if self.installed_edges > 16_384 {
                    return Err("E_GIT_PACKAGE_SCOPE: installed package graph has too many declared edges".into());
                }
            }
            let (path, row, selected) = self
                .selections
                .edge(root, name, dep, self.app, parent, self.mode)?;
            self.claim_installed_owner(name, &path, selected.as_ref())?;
            if installed && self.mode == Mode::Load {
                self.edges.entry(root.to_owned()).or_default().insert(name.to_owned(), path.clone());
            }
            if let Some(row) = row {
                // Different aliases need separate lock keys even when they
                // share the same already resolved checkout and module.
                self.rows.push(row);
            }
            if self.selections.is_installed_only() && self.active.contains(&path) {
                return Err(format!("E_GIT_PACKAGE_CYCLE: dependency {name} closes an installed package cycle"));
            }
            if !self.visited.insert(path.clone()) {
                continue;
            }
            let (child, child_lock) = if let Some(pin) = &selected {
                let (child, lock, entry) = validate_pinned_member(&path, pin)?;
                if self.owners.keys().any(|owner| owner != &path && owner.starts_with(&path)
                    && entry.starts_with(owner))
                {
                    return Err(format!("E_GIT_PACKAGE_SCOPE: dependency {name} uses another package's entry"));
                }
                self.entries.insert(path.clone(), entry);
                (child, lock)
            } else {
                let child = Manifest::load(&path)?;
                require_legacy_owner(&child)?;
                (child, load_lock(&path)?)
            };
            if dep.path.is_some() {
                self.rows.push(LockPackage {
                    name: name.clone(),
                    git: None,
                    selector: None,
                    tag: None,
                    subdir: None,
                    commit: None,
                });
            }
            self.packages.push(path.clone());
            self.active.insert(path.clone());
            self.visit(&path, &child, child_lock.as_ref(), selected.is_some())?;
            self.active.remove(&path);
            if installed && self.mode == Mode::Load {
                self.manifests.insert(path, child);
            }
        }
        Ok(())
    }
}

fn validate_pinned_member(
    path: &Path, pin: &SelectedPin,
) -> Result<(Manifest, Option<LockFile>, PathBuf), String> {
    let boundary = LocalWorkspaceRoot::open(path)
        .map_err(|_| "E_GIT_PACKAGE_PATH: cannot identify installed package root")?;
    let mut proof = super::identity_lock::PinnedCheckout::new_named(pin.commit.clone());
    let manifest = path.join("wang.toml");
    let manifest = boundary.admit_file(&manifest)
        .map_err(|_| "E_GIT_PACKAGE_PATH: invalid installed package manifest path")?;
    let (text, _) = proof.read_text(&pin.checkout, &manifest)?
        .ok_or("E_GIT_PACKAGE_PATH: package wang.toml is not in the selected Git tree")?;
    let manifest = Manifest::parse(&manifest, &text)?;
    require_legacy_owner(&manifest)?;
    let requested = manifest.entry_path(path);
    let entry = boundary.admit_file(&requested)
        .map_err(|_| "E_GIT_PACKAGE_PATH: installed package entry escapes its package or is redirected")?;
    if entry != requested || entry.extension().and_then(|ext| ext.to_str()) != Some("wang")
        || entry.canonicalize().ok().as_deref() != Some(entry.as_path())
    {
        return Err("E_GIT_PACKAGE_PATH: package entry is not an exact in-package .wang file".into());
    }
    let lock = boundary.admit_file(&path.join("wang.lock"))
        .map_err(|_| "E_GIT_PACKAGE_PATH: invalid installed package lock path")?;
    let parsed = proof.read_text(&pin.checkout, &lock)?
        .map(|(text, _)| super::parse_lock(&lock, &text)).transpose()?;
    Ok((manifest, parsed, entry))
}

pub(super) fn collect(project: &Project, update: bool) -> Result<Vec<PathBuf>, String> {
    require_legacy_owner(&project.manifest)?;
    let selections = Selections::for_application(&project.manifest);
    if update && selections.is_installed_only() {
        return Err("E_GIT_PACKAGE_OFFLINE: Git member graphs use installed named checkouts; provision the exact repository ref separately, then run wang get without --update".into());
    }
    let installed_only = selections.is_installed_only();
    let boundary = installed_only.then(|| installed_application_root(&project.root)).transpose()?;
    let root = boundary.as_ref().map_or(project.root.as_path(), LocalWorkspaceRoot::path);
    let before = super::read_lock(root)?;
    let mode = if update { Mode::Update } else { Mode::Get };
    let mut walk = Walk::new(root, selections, mode, before.as_ref().map(|(lock, _)| lock));
    walk.visit(root, &project.manifest, None, false)?;
    if installed_only {
        walk.verify_installed_entries()?;
    }
    // The only write follows graph validation and serialization. This
    // does not roll back cache fetches/checkouts or promise crash durability.
    if walk.rows.iter().any(|row| row.git.is_some()) {
        let lock = LockFile {
            version: if walk.rows.iter().any(|row| row.subdir.is_some()) { MEMBER_LOCK_VERSION } else { LOCK_VERSION },
            packages: walk.rows,
        };
        let text = lock.encode()?;
        if installed_only {
            write_member_lock(root, before.as_ref().map(|(_, text)| text.as_bytes()), &text, None)?;
        } else {
            write_root_lock(root, before.as_ref().map(|(_, text)| text.as_bytes()), &text)?;
        }
    }
    Ok(walk.packages)
}

pub(super) fn collect_install(project: &Project, alias: &str, commit: &str) -> Result<Vec<PathBuf>, String> {
    install::require_stage_platform()?;
    let application = LocalWorkspaceRoot::open(&project.root)
        .map_err(|_| "E_GIT_INSTALL_PATH: invalid application directory")?;
    let root = application.path();
    // The graph uses the same exact raw manifest captured for the publication
    // check, not potentially older discovery-time parsed metadata.
    let manifest_bytes = read_install_manifest(root)?;
    let manifest = Manifest::parse(&root.join("wang.toml"), std::str::from_utf8(&manifest_bytes)
        .map_err(|_| "E_GIT_INSTALL_PATH: application manifest is not UTF-8")?)?;
    require_legacy_owner(&manifest)?;
    let member = manifest.dependencies.get(alias).and_then(|dependency| dependency.git_package.as_ref())
        .ok_or("E_GIT_INSTALL_SCOPE: install must select a direct git_package alias")?;
    let source = ExactSource::new(&member.origin, member.tag.as_deref(), member.branch.as_deref(), commit)?;
    let pkg = install::bootstrap_cache(&project.root)?;
    if installed_application_root(&project.root)?.path() != root {
        return Err("E_GIT_INSTALL_PATH: application package directory changed before installation".into());
    }
    let before = super::read_lock(root)?;
    let lock = before.as_ref().map(|(lock, _)| lock);
    if let Some(pin) = select_at(lock, alias, &member.origin, Some(&member.subdir))? {
        let expected = if member.tag.is_some() { LockSelector::Tag } else { LockSelector::Branch };
        if pin.selector != Some(expected) || pin.tag.as_deref() != member.tag.as_deref().or(member.branch.as_deref())
            || pin.commit.as_deref() != Some(commit)
        {
            return Err(conflict(alias));
        }
    }

    let prepared = PreparedSource::prepare(pkg, source, alias)?;
    let validate = |repo: &Path| -> Result<(Vec<PathBuf>, String), String> {
        let mut selections = Selections::for_application(&manifest);
        selections.prepared_source = Some((prepared.source.clone(), repo.to_owned()));
        let mut walk = Walk::new(root, selections, Mode::Get, lock);
        walk.visit(root, &manifest, None, false)?;
        walk.verify_installed_entries()?;
        let encoded = LockFile { version: MEMBER_LOCK_VERSION, packages: walk.rows }.encode()?;
        Ok((walk.packages, encoded))
    };
    let (packages, encoded) = validate(&prepared.repo)?;

    // A whole verified generation is published without replacing a target.
    // If a separate process won, validate its actual member graph before
    // replacing the lock. If locking fails, a complete snapshot is reusable.
    verify_install_manifest(root, &manifest_bytes)?;
    let (published, concurrent) = prepared.publish(alias)?;
    let packages = if concurrent {
        let (packages, winner_lock) = validate(&published)?;
        if winner_lock != encoded {
            return Err("E_GIT_INSTALL_PIN: installed snapshot resolves a different package graph".into());
        }
        packages
    } else {
        packages.into_iter().map(|path| match path.strip_prefix(&prepared.repo) {
            Ok(part) if part.as_os_str().is_empty() => published.clone(),
            Ok(part) => published.join(part),
            Err(_) => path,
        }).collect()
    };
    write_member_lock(root, before.as_ref().map(|(_, text)| text.as_bytes()), &encoded, Some(&manifest_bytes))?;
    Ok(packages)
}

fn read_install_manifest(root: &Path) -> Result<Vec<u8>, String> {
    let boundary = LocalWorkspaceRoot::open(root)
        .map_err(|_| "E_GIT_INSTALL_PATH: invalid application manifest directory")?;
    let file = root.join("wang.toml");
    if boundary.path() != root || boundary.admit_file(&file).ok().as_deref() != Some(file.as_path())
        || file.canonicalize().ok().as_deref() != Some(file.as_path())
    {
        return Err("E_GIT_INSTALL_PATH: application manifest is not an exact ordinary file".into());
    }
    std::fs::read(&file).map_err(|_| "E_GIT_INSTALL_PATH: cannot read the exact application manifest".into())
}

fn verify_install_manifest(root: &Path, prior: &[u8]) -> Result<(), String> {
    if read_install_manifest(root).ok().as_deref() != Some(prior) {
        return Err("E_GIT_INSTALL_LOCK: application manifest changed while installing".into());
    }
    Ok(())
}

fn write_root_lock(root: &Path, prior: Option<&[u8]>, contents: &str) -> Result<(), String> {
    use std::io::{ErrorKind, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    let output = root.join("wang.lock");
    let unchanged = || -> Result<(), String> {
        let now = std::fs::read(&output);
        let matches = match (now, prior) {
            (Ok(now), Some(before)) => now.as_slice() == before,
            (Err(error), None) => error.kind() == ErrorKind::NotFound,
            _ => false,
        };
        if !matches {
            return Err("E_GIT_PACKAGE_LOCK: application lock changed while resolving".into());
        }
        Ok(())
    };
    unchanged()?;
    for _ in 0..16 {
        let leaf = format!(".wang-lock-stage-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let stage = root.join(leaf);
        let mut file = match std::fs::File::create_new(&stage) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("cannot create application lock stage: {error}")),
        };
        let written = file.write_all(contents.as_bytes()).and_then(|()| file.sync_all());
        drop(file);
        let result = written
            .map_err(|e| format!("cannot write application lock stage: {e}"))
            .and_then(|()| unchanged())
            .and_then(|()| std::fs::rename(&stage, &output).map_err(|e| format!("cannot publish wang.lock: {e}")));
        if result.is_err() {
            let _ = std::fs::remove_file(&stage);
        }
        result?;
        #[cfg(unix)]
        if let Ok(dir) = std::fs::File::open(root) {
            let _ = dir.sync_all();
        }
        return Ok(());
    }
    Err("cannot reserve an owned application lock stage".into())
}

#[cfg(test)]
mod root_lock_tests {
    use super::*;

    #[test]
    fn root_lock_publish_is_atomic_and_preserves_concurrent_bytes() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "wang-root-lock-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let lock = dir.join("wang.lock");
        std::fs::write(&lock, b"old").unwrap();
        write_root_lock(&dir, Some(b"old"), "version = 2\n").unwrap();
        assert_eq!(std::fs::read(&lock).unwrap(), b"version = 2\n");
        let rejected = write_root_lock(&dir, Some(b"old"), "version = 2\n# stale\n").unwrap_err();
        assert!(rejected.contains("E_GIT_PACKAGE_LOCK"), "{rejected}");
        assert_eq!(std::fs::read(&lock).unwrap(), b"version = 2\n");
        std::fs::remove_file(&lock).unwrap();
        write_root_lock(&dir, None, "version = 2\n").unwrap();
        assert_eq!(std::fs::read(&lock).unwrap(), b"version = 2\n");
        assert!(!std::fs::read_dir(&dir)
            .unwrap()
            .any(|entry| entry.unwrap().file_name().to_string_lossy().starts_with(".wang-lock-stage-")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn member_lock_publish_preserves_concurrent_and_manifest_guards() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "wang-member-lock-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = std::fs::canonicalize(&dir).unwrap();
        let manifest = b"[package]\nname='app'\nentry='main.wang'\n";
        std::fs::write(dir.join("wang.toml"), manifest).unwrap();
        let lock = dir.join("wang.lock");
        std::fs::write(&lock, b"old").unwrap();
        write_member_lock(&dir, Some(b"old"), "new", Some(manifest)).unwrap();
        assert_eq!(std::fs::read(&lock).unwrap(), b"new");
        let manifest_changed = write_member_lock(&dir, Some(b"new"), "next", Some(b"other")).unwrap_err();
        assert!(manifest_changed.contains("E_GIT_INSTALL_LOCK"), "{manifest_changed}");
        assert_eq!(std::fs::read(&lock).unwrap(), b"new");
        std::fs::write(&lock, b"mutated").unwrap();
        let concurrent = write_member_lock(&dir, Some(b"new"), "next", Some(manifest)).unwrap_err();
        assert!(concurrent.contains("E_GIT_PACKAGE_LOCK"), "{concurrent}");
        assert_eq!(std::fs::read(&lock).unwrap(), b"mutated");
        assert!(!std::fs::read_dir(&dir)
            .unwrap()
            .any(|entry| entry.unwrap().file_name().to_string_lossy().starts_with(".wang-lock-stage-")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn write_member_lock(
    root: &Path, prior: Option<&[u8]>, contents: &str, manifest_before: Option<&[u8]>,
) -> Result<(), String> {
    use std::io::{ErrorKind, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    let boundary = LocalWorkspaceRoot::open(root)
        .map_err(|_| "E_GIT_PACKAGE_PATH: cannot identify application package directory")?;
    let output = boundary.admit_file(&boundary.path().join("wang.lock"))
        .map_err(|_| "E_GIT_PACKAGE_PATH: invalid application lock path")?;
    let unchanged = || -> Result<(), String> {
        boundary.admit_file(&output).map_err(|_| "E_GIT_PACKAGE_PATH: invalid application lock path")?;
        let now = std::fs::read(&output);
        let matches = match (now, prior) {
            (Ok(now), Some(before)) => now.as_slice() == before,
            (Err(error), None) => error.kind() == ErrorKind::NotFound,
            _ => false,
        };
        if !matches { return Err("E_GIT_PACKAGE_LOCK: application lock changed while resolving".into()); }
        if let Some(manifest_before) = manifest_before {
            verify_install_manifest(root, manifest_before)?;
        }
        Ok(())
    };
    unchanged()?;
    for _ in 0..16 {
        let leaf = format!(".wang-lock-stage-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let stage = boundary.admit_direct_child(Path::new(&leaf))
            .map_err(|_| "E_GIT_PACKAGE_PATH: invalid application lock stage")?;
        let mut file = match std::fs::File::create_new(&stage) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("cannot create application lock stage: {error}")),
        };
        let written = file.write_all(contents.as_bytes()).and_then(|()| file.sync_all());
        drop(file);
        let result = written.map_err(|e| format!("cannot write application lock stage: {e}"))
            .and_then(|()| unchanged())
            .and_then(|()| std::fs::rename(&stage, &output).map_err(|e| format!("cannot publish application lock: {e}")));
        if result.is_err() { let _ = std::fs::remove_file(&stage); }
        return result;
    }
    Err("cannot reserve an owned application lock stage".into())
}
