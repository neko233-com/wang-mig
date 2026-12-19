//! Read-only Git provenance for durable queries and pinned source inputs.
//! Ordinary acquisition still belongs to the package resolver.

use super::{graph, is_commit_id, package_cache_dir_under, resolve_dependency, Dependency, LockFile};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LockedGit {
    pub(crate) origin: String,
    pub(crate) commit: String,
}

fn origin(url: &str) -> Option<String> {
    let (host, path) = url.strip_prefix("https://")?.split_once('/')?;
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        || host.starts_with('.')
        || host.ends_with('.')
    {
        return None;
    }
    let path = path.strip_suffix(".git").unwrap_or(path);
    if !path.split('/').all(|part| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    }) {
        return None;
    }
    Some(format!("https://{host}/{path}"))
}

pub(super) fn offline_git_command(root: &Path, args: &[&str]) -> Command {
    let mut git = Command::new("git");
    // Identity queries must name the original locked object, not a local
    // replacement ref, and must never acquire missing objects from a remote.
    git.arg("--literal-pathspecs")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args([
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
        ]);
    // Identity reads open packed objects too. Use the same per-process
    // path support as the named cache writer without changing OS settings.
    #[cfg(windows)]
    git.args(["-c", "core.longpaths=true"]);
    git.arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1");
    git
}

pub(super) fn git_read(root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    // git-next on Windows can exit 1 with empty stderr under transient
    // process startup pressure; read-only queries are safe to retry.
    for attempt in 0..8 {
        let output = offline_git_command(root, args).output()
            .map_err(|_| "cannot run Git for checked identity".to_string())?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        if !output.stderr.is_empty() || attempt == 7 {
            return Err(format!(
                "cannot read Git {} in the installed identity cache: {} (exit {:?})",
                args[0],
                String::from_utf8_lossy(&output.stderr).trim(),
                output.status.code()
            ));
        }
    }
    unreachable!()
}

pub(crate) fn resolve(
    parent: &Path,
    name: &str,
    dependency: &Dependency,
    declaring: Option<&LockFile>,
    application: Option<&LockFile>,
) -> Result<(PathBuf, Option<LockedGit>), String> {
    resolve_with_mode(parent, name, dependency, declaring, application, false)
}

pub(crate) fn resolve_installed(
    parent: &Path,
    name: &str,
    dependency: &Dependency,
    declaring: Option<&LockFile>,
    application: Option<&LockFile>,
) -> Result<(PathBuf, Option<LockedGit>), String> {
    resolve_with_mode(parent, name, dependency, declaring, application, true)
}

fn resolve_with_mode(
    parent: &Path,
    name: &str,
    dependency: &Dependency,
    declaring: Option<&LockFile>,
    application: Option<&LockFile>,
    installed_archive: bool,
) -> Result<(PathBuf, Option<LockedGit>), String> {
    if dependency.local_package.is_some() {
        return Err("E_WORKSPACE_LOCAL_SCOPE: installed archives and stable identity queries cannot resolve versioned local workspace edges".into());
    }
    if dependency.git_package.is_some() {
        return Err("E_GIT_PACKAGE_SCOPE: installed archive and stable identity queries do not yet admit Git subdirectory packages".into());
    }
    if dependency.path.is_some() {
        return resolve_dependency(parent, dependency).map(|root| (root, None));
    }
    let declared = dependency
        .git
        .as_deref()
        .ok_or("dependency needs either git or path")?;
    let origin_id =
        origin(declared).ok_or("stable identity requires a credential-free HTTPS Git origin")?;
    let lock = declaring
        .ok_or_else(|| format!("dependency {name} requires an existing wang.lock pin"))?;
    let pin = lock.git_entry(name, declared)?
        .ok_or_else(|| format!("dependency {name} is not pinned by this wang.lock"))?;

    graph::check_reference(name, Some(pin), dependency)?;
    let commit = pin
        .commit
        .as_ref()
        .filter(|hex| is_commit_id(hex))
        .ok_or_else(|| format!("dependency {name} requires a full lowercase Git commit pin"))?;

    // Compare the raw declaration, not the normalized origin used in IDs.
    // No optional row can replace the mandatory declaring lock above.
    let application_pin = graph::select(application, name, declared)?;
    graph::check_reference(name, application_pin, dependency)?;
    if application_pin.is_some_and(|row| row.commit.as_ref() != Some(commit)) {
        return Err(graph::conflict(name));
    }

    // Do not clone, fetch, update refs, replace the worktree, or fall back to
    // the declared tag. The normal package resolver is not a query primitive.
    let cache = package_cache_dir_under(&super::wang_home(), declared,
        dependency.tag.as_deref(), dependency.branch.as_deref())
        .canonicalize()
        .map_err(|_| format!("locked dependency {name} is not installed in the package cache"))?;
    let cache_root = super::wang_home()
        .join("pkg")
        .canonicalize()
        .map_err(|_| "cannot locate installed package cache".to_string())?;
    if !cache.starts_with(&cache_root) || !cache.join(".git").exists() {
        return Err(format!(
            "locked dependency {name} is not an installed Git worktree"
        ));
    }
    let actual_url = git_read(&cache, &["config", "--local", "--get", "remote.origin.url"])?;
    if std::str::from_utf8(&actual_url)
        .ok()
        .and_then(|s| origin(s.trim()))
        .as_deref()
        != Some(&origin_id)
    {
        return Err(format!(
            "installed Git origin disagrees with the locked dependency {name}"
        ));
    }
    let head = git_read(&cache, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    if std::str::from_utf8(&head).map(str::trim).ok() != Some(commit.as_str()) {
        return Err(format!(
            "installed Git HEAD is not the locked commit for dependency {name}"
        ));
    }
    if !git_read(
        &cache,
        &[
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )?
    .is_empty()
    {
        return Err(format!("installed worktree for dependency {name} is dirty"));
    }

    let identity = LockedGit {
        origin: origin_id,
        commit: commit.clone(),
    };
    if !installed_archive {
        verify_file(
            &cache,
            &identity,
            "wang.toml",
            &std::fs::read(cache.join("wang.toml"))
                .map_err(|_| "cannot read the locked dependency manifest".to_string())?,
        )?;
    }
    // Installed archive comparison verifies the actual consumed manifest (and
    // any declaring lock) before using it, rather than an earlier disk read.
    Ok((cache, Some(identity)))
}

/// A clean index does not establish provenance for an ignored imported file.
/// Bind checked source bytes to a blob in the exact locked tree.
pub(crate) fn verify_file(
    root: &Path,
    pin: &LockedGit,
    module: &str,
    source: &[u8],
) -> Result<(), String> {
    let spec = format!("{}:{module}", pin.commit);
    if git_read(root, &["cat-file", "blob", &spec])? != source {
        return Err(format!(
            "checked {module} bytes do not match the locked Git blob"
        ));
    }
    Ok(())
}

fn installed_relative(root: &Path, file: &Path) -> Result<String, String> {
    let relative = file.strip_prefix(root)
        .map_err(|_| "installed input is outside its checked package root")?;
    if relative.as_os_str().is_empty()
        || !relative.components().all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        return Err("installed input is not a normal in-package path".into());
    }
    let relative = relative.to_str().ok_or("installed input path is not UTF-8")?;
    if relative.chars().any(char::is_control) {
        return Err("installed input path contains a control character".into());
    }
    Ok(relative.replace('\\', "/"))
}

/// Check the ordinary worktree file before opening it. An optional absent
/// lock is also checked against the pinned tree by verify_installed_input.
pub(crate) fn installed_input_present(root: &Path, file: &Path) -> Result<bool, String> {
    let relative = installed_relative(root, file)?;
    match std::fs::symlink_metadata(file) {
        Ok(meta) if meta.is_file() && file.canonicalize().ok().as_deref() == Some(file) => Ok(true),
        Ok(_) => Err(format!("installed input {relative} is not a regular in-package file")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("cannot inspect installed input {relative}: {error}")),
    }
}

/// Authenticate the bytes actually consumed, including an absent optional
/// lock. Only exact regular-file entries are accepted, not symlinks or trees.
pub(crate) fn verify_installed_input(
    root: &Path,
    pin: &LockedGit,
    file: &Path,
    consumed: Option<&[u8]>,
) -> Result<(), String> {
    let relative = installed_relative(root, file)?;
    let blob = pinned_regular_blob(root, &pin.commit, &relative)?;
    if blob.as_deref() != consumed {
        return Err(format!("installed input {relative} does not match its locked Git entry"));
    }
    Ok(())
}

fn pinned_regular_blob(root: &Path, commit: &str, relative: &str) -> Result<Option<Vec<u8>>, String> {
    pinned_regular_oid(root, commit, relative)?
        .map(|oid| git_read(root, &["cat-file", "blob", &oid])).transpose()
}

fn pinned_regular_oid(root: &Path, commit: &str, relative: &str) -> Result<Option<String>, String> {
    pinned_regular_oid_with(root, commit, relative, git_read)
}

fn pinned_regular_oid_with(
    root: &Path, commit: &str, relative: &str,
    read: impl Fn(&Path, &[&str]) -> Result<Vec<u8>, String>,
) -> Result<Option<String>, String> {
    let entry = read(root, &["ls-tree", "--full-tree", "-z", commit, "--", relative])?;
    if entry.is_empty() {
        return Ok(None);
    }
    let invalid = || format!("installed input {relative} does not match its locked Git entry");
    let suffix = format!("\t{relative}\0");
    let head = std::str::from_utf8(&entry).ok().and_then(|entry| entry.strip_suffix(&suffix))
        .ok_or_else(&invalid)?;
    regular_oid(head).map(|oid| Some(oid.to_owned())).ok_or_else(&invalid)
}

fn regular_oid(metadata: &str) -> Option<&str> {
    metadata.strip_prefix("100644 blob ").or_else(|| metadata.strip_prefix("100755 blob "))
        .filter(|oid| is_commit_id(oid))
}

const MAX_EXACT_PATHS: usize = 16;
const MAX_EXACT_PATH_BYTES: usize = 240;
const MAX_TREE_ROWS_PER_LOAD: usize = 256;
const MAX_BLOBS_PER_LOAD: usize = 64;
const MAX_BLOB_MEMO_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone)]
enum TreeEntry {
    Absent,
    Blob(String),
    NonRegular,
}

/// A selected ordinary checkout can share immutable proof only for this
/// load. The owning Loader keys the state by the canonical checkout root.
pub(crate) struct PinnedCheckout {
    commit: String,
    named: bool,
    entries: HashMap<String, TreeEntry>,
    blobs: HashMap<String, std::sync::Arc<Vec<u8>>>,
    memo_bytes: usize,
}

impl PinnedCheckout {
    pub(crate) fn new(commit: String) -> Self {
        Self {
            commit,
            named: false,
            entries: HashMap::new(),
            blobs: HashMap::new(),
            memo_bytes: 0,
        }
    }

    /// The caller already admitted the exact named checkout. All object
    /// reads also bind its local .git and scrub inherited repository locators.
    pub(crate) fn new_named(commit: String) -> Self {
        Self { named: true, ..Self::new(commit) }
    }

    fn git_read(&self, root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
        if self.named { super::update::named_read(root, args) } else { git_read(root, args) }
    }

    pub(crate) fn commit(&self) -> &str {
        &self.commit
    }

    /// Memoize only a closed set of exact, already named paths. With no
    /// recursion or patterns the maximum output is the requested row count
    /// times one bounded path plus Git's fixed mode/type/OID fields. Invalid
    /// or unrecognized output leaves the exact single-path route untouched.
    pub(crate) fn prefetch(&mut self, root: &Path, files: impl IntoIterator<Item = PathBuf>) {
        let limit = (MAX_TREE_ROWS_PER_LOAD - self.entries.len()).min(MAX_EXACT_PATHS);
        if limit < 2 {
            return;
        }
        let mut paths = BTreeSet::new();
        for file in files {
            let Ok(relative) = installed_relative(root, &file) else { continue };
            if relative.len() <= MAX_EXACT_PATH_BYTES && !self.entries.contains_key(&relative) {
                paths.insert(relative);
            }
            if paths.len() == limit {
                break;
            }
        }
        if paths.len() < 2 {
            return;
        }
        let mut args = vec!["ls-tree", "--full-tree", "-z", &self.commit, "--"];
        args.extend(paths.iter().map(String::as_str));
        let Ok(output) = self.git_read(root, &args) else { return };
        if let Some(entries) = exact_tree_rows(&paths, &output) {
            self.entries.extend(entries);
        }
    }

    fn resolved_blob(
        &mut self,
        root: &Path,
        relative: &str,
    ) -> Result<Option<std::sync::Arc<Vec<u8>>>, String> {
        let oid = match self.entries.get(relative) {
            Some(TreeEntry::Absent) => return Ok(None),
            Some(TreeEntry::NonRegular) => {
                return Err(format!("installed input {relative} does not match its locked Git entry"));
            }
            Some(TreeEntry::Blob(oid)) => oid.clone(),
            None => {
                let Some(oid) = pinned_regular_oid_with(root, &self.commit, relative,
                    |repo, args| self.git_read(repo, args))? else {
                    return Ok(None);
                };
                oid
            }
        };
        if let Some(blob) = self.blobs.get(&oid) {
            return Ok(Some(blob.clone()));
        }
        let blob = std::sync::Arc::new(self.git_read(root, &["cat-file", "blob", &oid])?);
        if self.blobs.len() < MAX_BLOBS_PER_LOAD && blob.len() <= MAX_BLOB_MEMO_BYTES - self.memo_bytes {
            self.memo_bytes += blob.len();
            self.blobs.insert(oid, blob.clone());
        }
        Ok(Some(blob))
    }

    /// Prove the exact tracked entry without reading package source bytes.
    pub(super) fn has_regular_input(&self, root: &Path, file: &Path) -> Result<bool, String> {
        let relative = installed_relative(root, file)?;
        pinned_regular_oid_with(root, &self.commit, &relative,
            |repo, args| self.git_read(repo, args)).map(|oid| oid.is_some())
    }

    /// Every admitted path still reads and compares its own live bytes. Only
    /// the original Git blob is memoized; the watcher hashes the same read.
    pub(crate) fn read_text(
        &mut self,
        root: &Path,
        file: &Path,
    ) -> Result<Option<(String, [u8; 32])>, String> {
        let relative = installed_relative(root, file)?;
        let expected = self.resolved_blob(root, &relative)?;
        verified_checkout_text(root, file, &relative, expected)
    }
}

fn exact_tree_rows(paths: &BTreeSet<String>, output: &[u8]) -> Option<HashMap<String, TreeEntry>> {
    // Reject missing terminal framing, unexpected paths and duplicates even
    // for identical modes. Only a complete successful exact query proves
    // absent optional members.
    let mut resolved = HashMap::new();
    if !output.is_empty() {
        let rows = output.strip_suffix(&[0])?;
        for row in rows.split(|&byte| byte == 0) {
            let (metadata, path) = std::str::from_utf8(row).ok()?.split_once('\t')?;
            if !paths.contains(path) || resolved.contains_key(path) {
                return None;
            }
            let entry = regular_oid(metadata)
                .map_or(TreeEntry::NonRegular, |oid| TreeEntry::Blob(oid.to_owned()));
            resolved.insert(path.to_owned(), entry);
        }
    }
    for path in paths {
        resolved.entry(path.clone()).or_insert(TreeEntry::Absent);
    }
    Some(resolved)
}

fn verified_checkout_text(
    root: &Path,
    file: &Path,
    relative: &str,
    expected: Option<std::sync::Arc<Vec<u8>>>,
) -> Result<Option<(String, [u8; 32])>, String> {
    use sha2::{Digest, Sha256};

    let present = installed_input_present(root, file)?;
    let mismatch = || format!("pinned dependency input `{relative}` does not match its locked Git blob");
    let Some(expected) = expected else {
        return if present { Err(mismatch()) } else { Ok(None) };
    };
    if !present {
        return Err(mismatch());
    }
    let observed = std::fs::read(file)
        .map_err(|err| format!("cannot read pinned dependency input `{relative}`: {err}"))?;
    if expected.as_slice() != observed.as_slice() && !windows_checkout_rendering(&expected, &observed) {
        return Err(mismatch());
    }
    let digest = Sha256::digest(&observed).into();
    let canonical = std::sync::Arc::try_unwrap(expected).unwrap_or_else(|blob| blob.as_ref().clone());
    let text = String::from_utf8(canonical)
        .map_err(|_| format!("pinned dependency input `{relative}` is not valid UTF-8"))?;
    Ok(Some((text, digest)))
}

fn windows_checkout_rendering(blob: &[u8], worktree: &[u8]) -> bool {
    if !cfg!(windows) || blob.contains(&b'\r') {
        return false;
    }
    let mut observed = worktree.iter().copied();
    for byte in blob.iter().copied() {
        if byte == b'\n' && observed.next() != Some(b'\r') {
            return false;
        }
        if observed.next() != Some(byte) {
            return false;
        }
    }
    observed.next().is_none()
}

#[cfg(test)]
mod offline_command_tests {
    use super::offline_git_command;
    use std::{ffi::OsStr, path::Path};

    #[test]
    fn locked_identity_git_reads_disable_remote_and_replacement_objects() {
        let command = offline_git_command(Path::new("cache"), &["cat-file", "blob", "pin:main.wang"]);
        let settings = command.get_envs().collect::<std::collections::BTreeMap<_, _>>();
        for (key, value) in [
            ("GIT_ALLOW_PROTOCOL", ""), ("GIT_NO_REPLACE_OBJECTS", "1"),
            ("GIT_TERMINAL_PROMPT", "0"), ("GIT_NO_LAZY_FETCH", "1"),
        ] {
            assert_eq!(settings.get(OsStr::new(key)).copied(), Some(Some(OsStr::new(value))));
        }
        assert_eq!(command.get_args().next(), Some(OsStr::new("--literal-pathspecs")));
        #[cfg(windows)]
        {
            let before_checkout: Vec<_> =
                command.get_args().take_while(|arg| *arg != OsStr::new("-C")).collect();
            assert!(before_checkout.windows(2).any(|pair| pair ==
                [OsStr::new("-c"), OsStr::new("core.longpaths=true")]));
        }
    }
}
