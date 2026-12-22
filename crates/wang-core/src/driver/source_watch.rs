use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use sha2::{Digest, Sha256};

use super::{build_from_loaded, Build, BuildPolicy};
use crate::checker::{self, BodyProofs, CheckedModule, CheckedProject, ModuleUnit, WatchBodyCheck, WatchBodyStats};
use crate::loader::{self, ParseCache, ParseStats};
use crate::manifest::Project;
use crate::source::{Diagnostic, SourceFile};

mod dependency_delta;
pub use dependency_delta::{SourceDependencyImpact, SourceDependencyScope, SourceDependencySnapshot};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WatchCheckStats {
    pub hits: u64,
    /// Calls to the checker, including failing calls. Loader failures do not count.
    pub checks: u64,
}

#[derive(Default)]
struct ConfigInputs {
    // Only validated locks appear here. NotFound is an observed absence, not
    // a failed read or an unvisited package.
    locks: BTreeMap<PathBuf, Fingerprint>,
    // Polling evidence only. The loader still resolves and authorizes imports
    // every time; a comment edit does not invalidate a checked program.
    path_manifests: BTreeMap<PathBuf, Fingerprint>,
    pinned_sources: HashMap<PathBuf, Fingerprint>,
    // Only path discovery can attest to root bytes. A supplied Project can
    // be synthetic or have an explicit file overriding its package entry.
    root_manifest: Option<(PathBuf, Fingerprint)>,
}

impl ConfigInputs {
    fn get(&self, path: &Path) -> Option<&Fingerprint> {
        self.locks.get(path).or_else(|| self.path_manifests.get(path)).or_else(|| self.pinned_sources.get(path)).or_else(|| {
            self.root_manifest.as_ref().filter(|(key, _)| key == path).map(|(_, value)| value)
        })
    }
}

struct LastCheck {
    program: Weak<CheckedProject>,
    profile: Option<String>,
    policy: BuildPolicy,
    configs: ConfigInputs,
    body_proofs: Option<BodyProofs>,
}

/// Keep discovery/profile diagnostics distinct from loader/checker diagnostics.
#[derive(Debug)]
pub enum SourceWatchError {
    Setup(String),
    Checked(Vec<Diagnostic>),
}

/// One process-local filesystem source-watch session. Does not keep old
/// checked/VM generations alive or offer a persistent artifact identity.
#[derive(Default)]
pub struct SourceWatchSession {
    local_only: bool,
    parse: ParseCache,
    last: Option<LastCheck>,
    checks: WatchCheckStats,
    body_mode: Option<bool>,
    bodies: WatchBodyStats,
    failed_watch: Option<FailedSourceWatch>,
}

/// Actual inputs from a single failed watch attempt, not a checked graph.
#[derive(Default)]
pub struct FailedSourceWatch {
    paths: Vec<PathBuf>,
    sources: HashMap<PathBuf, Fingerprint>,
    configs: ConfigInputs,
    missing_leaves: Vec<PathBuf>,
}

impl FailedSourceWatch {
    fn record(
        paths: Vec<PathBuf>,
        sources: Vec<Arc<SourceFile>>,
        missing_leaves: Vec<PathBuf>,
        configs: ConfigInputs,
    ) -> Self {
        let sources = sources.into_iter().map(|source| {
            (source.path.clone(), Fingerprint::Bytes(Sha256::digest(source.text.as_bytes()).into()))
        }).collect();
        Self { paths, sources, missing_leaves, configs }
    }
}

impl SourceWatchSession {
    /// Check trusted local trees only. This mode is fixed for the session's
    /// lifetime: a prior approval must never come from an acquiring loader.
    pub fn local_only() -> Self {
        Self { local_only: true, ..Self::default() }
    }

    /// Enable closed, process-local body replay in trusted local trees.
    /// Import discovery and authority checks still run on each attempt.
    pub fn local_only_with_body_replay() -> Self {
        Self { local_only: true, ..Self::with_body_replay(true) }
    }


    /// Enable closed body replay, or (false) only count ordinary body checks.
    pub fn with_body_replay(reuse: bool) -> Self {
        Self { body_mode: Some(reuse), ..Self::default() }
    }

    pub fn body_stats(&self) -> Option<WatchBodyStats> {
        self.body_mode.map(|_| self.bodies)
    }

    pub fn parse_stats(&self) -> ParseStats {
        self.parse.stats()
    }

    pub fn check_stats(&self) -> WatchCheckStats {
        self.checks
    }

    /// Record a CLI snapshot from this session's latest successful attempt.
    /// A detached build must not inherit a different generation's inputs.
    pub fn snapshot_for_build(
        &self,
        build: &Build,
        before: Option<&SourceWatchSnapshot>,
    ) -> SourceWatchSnapshot {
        SourceWatchSnapshot::with_configs(build, before, self.configs_for_build(build), None)
    }

    /// Return the ordinary poll baseline and, separately, the bytes that this
    /// checked offer actually consumed. The offer must not bind fallback
    /// samples of a path we only know to watch.
    pub fn snapshot_for_offer(
        &self,
        build: &Build,
        before: &SourceWatchSnapshot,
    ) -> (SourceWatchSnapshot, SourceWatchSnapshot) {
        let mut consumed_bytes = HashMap::new();
        let baseline = SourceWatchSnapshot::with_configs(
            build, Some(before), self.configs_for_build(build), Some(&mut consumed_bytes),
        );
        (baseline, SourceWatchSnapshot { content: consumed_bytes, missing_leaves: HashMap::new() })
    }

    fn configs_for_build(&self, build: &Build) -> Option<&ConfigInputs> {
        self.last.as_ref()
            .filter(|last| last.program.ptr_eq(&Arc::downgrade(&build.program)))
            .map(|last| &last.configs)
    }

    /// Discover on every attempt, retaining only the root observation from
    /// this read. No manifest is reconstructed from a caller-supplied Project.
    pub fn build_path(&mut self, path: &Path, profile: Option<&str>) -> Result<Build, SourceWatchError> {
        self.failed_watch = None;
        let mut receipt = None;
        let mut observe = |root: &Path, bytes: Option<&[u8]>| {
            if let Ok(root) = root.canonicalize() {
                let value = match bytes {
                    Some(bytes) => Fingerprint::Bytes(Sha256::digest(bytes).into()),
                    None => Fingerprint::Unavailable(io::ErrorKind::NotFound),
                };
                receipt = Some((root.join("wang.toml"), value));
            }
        };
        let result = Project::discover_observed(path, Some(&mut observe))
            .map_err(SourceWatchError::Setup)
            .and_then(|project| {
                project.validate_profile(profile).map_err(SourceWatchError::Setup)?;
                self.build_project(&project, profile).map_err(SourceWatchError::Checked)
            });

        if let Some((key, value)) = receipt {
            match &result {
                Ok(build) if key == build.root.join("wang.toml") => {
                    if let Some(last) = &mut self.last {
                        last.configs.root_manifest = Some((key, value));
                    }
                }
                Err(_) => {
                    // An unsuccessful discovery must not add another package
                    // or a new ancestor to the live watch graph.
                    let previous = self.last.as_ref().and_then(|last| last.configs.root_manifest.as_ref());
                    if previous.is_some_and(|(path, _)| path == &key) {
                        let failed = self.failed_watch.get_or_insert_with(FailedSourceWatch::default);
                        failed.configs.root_manifest = Some((key, value));
                    }
                }
                Ok(_) => {}
            }
        }
        result
    }

    pub fn build_project(
        &mut self,
        project: &Project,
        profile: Option<&str>,
    ) -> Result<Build, Vec<Diagnostic>> {
        self.build_project_scoped(project, profile, None)
    }

    /// The editor requests a fresh local-only observation of a member already
    /// discovered through the same trusted workspace root.
    pub fn build_workspace_member(
        &mut self,
        root: &crate::project::LocalWorkspaceRoot,
        project: &Project,
        profile: Option<&str>,
    ) -> Result<Build, Vec<Diagnostic>> {
        self.build_project_scoped(project, profile, Some(root))
    }

    fn build_project_scoped(
        &mut self,
        project: &Project,
        profile: Option<&str>,
        workspace: Option<&crate::project::LocalWorkspaceRoot>,
    ) -> Result<Build, Vec<Diagnostic>> {
        // Every attempt reads and verifies config, resolves all imports and
        // authorizes them before the session may consider a checked hit.
        self.failed_watch = None;
        let mut failed_load = loader::FailedWatchLoad::default();
        let attempt = match workspace {
            Some(root) => loader::load_workspace_snapshot(
                project, profile, &mut self.parse, &mut failed_load, root,
            ),
            None => loader::load_watch_snapshot(
                project, profile, &mut self.parse, &mut failed_load, self.local_only,
            ),
        };
        let mut loaded = match attempt {
            Ok(loaded) => loaded,
            Err(diagnostics) => {
                let paths = failed_load.local_sources.iter().map(|source| source.path.clone()).collect();
                let mut attempt = FailedSourceWatch::record(
                    paths, failed_load.local_sources, failed_load.missing_leaves, ConfigInputs::default(),
                );
                for (path, digest) in failed_load.invalid_utf8 {
                    attempt.paths.push(path.clone());
                    attempt.sources.insert(path, Fingerprint::Bytes(digest));
                }
                self.failed_watch = Some(attempt);
                return Err(diagnostics);
            }
        };
        let mut configs = ConfigInputs::default();
        configs.pinned_sources.extend(std::mem::take(&mut loaded.pinned_watch_sources)
            .into_iter().map(|(path, digest)| (path, Fingerprint::Bytes(digest))));
        for config in loaded.consumed_configs.take().expect("source watch records consumed inputs") {
            let lock = config.lock_digest.map_or(
                Fingerprint::Unavailable(io::ErrorKind::NotFound), Fingerprint::Bytes,
            );
            configs.locks.insert(config.root.join("wang.lock"), lock);
            if let Some(digest) = config.path_manifest_digest {
                configs.path_manifests.insert(config.root.join("wang.toml"), Fingerprint::Bytes(digest));
            }
        }
        let policy = BuildPolicy::for_project(project, profile);
        let eligible = self.last.as_mut().filter(|last| {
            last.profile.as_deref() == profile && last.policy == policy && last.configs.locks == configs.locks
                && last.configs.pinned_sources == configs.pinned_sources
        });
        let prior = eligible.as_deref().and_then(|last| last.program.upgrade());
        let exact = prior.as_ref().filter(|program| {
            program.entry == loaded.entry
                && program.modules.len() == loaded.modules.len()
                && loaded.modules.iter().zip(&program.modules)
                    .all(|(current, checked)| same_module(current, checked))
        });
        let program = if let Some(program) = exact {
            // The checked graph can be identical even though a manifest's
            // exact bytes differ. Refresh the poll evidence on a hit too.
            eligible.expect("checked hit has prior inputs").configs = configs;
            self.checks.hits = self.checks.hits.saturating_add(1);
            Arc::clone(program)
        } else {
            self.checks.checks = self.checks.checks.saturating_add(1);
            let previous_bodies = prior.as_deref()
                .zip(eligible.and_then(|last| last.body_proofs.as_ref()));
            let mut watch = self.body_mode.map(|reuse| WatchBodyCheck::new(
                reuse, previous_bodies, &loaded.modules, loaded.entry,
            ));
            // Retain the actual parsed inputs only until this check resolves.
            let sources = loaded.modules.iter().map(|module| Arc::clone(&module.source)).collect();
            let checked = checker::check_with_watch_bodies(
                std::mem::take(&mut loaded.modules), loaded.entry, policy.allowed.as_ref(),
                watch.as_mut(),
            );
            if let Some(watch) = &watch {
                self.bodies.checked = self.bodies.checked.saturating_add(watch.stats.checked);
                self.bodies.replayed = self.bodies.replayed.saturating_add(watch.stats.replayed);
                self.bodies.elapsed_us = self.bodies.elapsed_us.saturating_add(watch.stats.elapsed_us);
            }
            let program = match checked {
                Ok(checked) => Arc::new(checked),
                Err(diagnostics) => {
                    self.failed_watch = Some(FailedSourceWatch::record(
                        loaded.watch_paths, sources, Vec::new(), configs,
                    ));
                    return Err(diagnostics);
                }
            };
            self.last = Some(LastCheck {
                program: Arc::downgrade(&program),
                profile: profile.map(str::to_owned),
                policy: BuildPolicy { allowed: policy.allowed.clone(), pruned: policy.pruned.clone() },
                configs,
                body_proofs: watch.and_then(WatchBodyCheck::into_proofs),
            });
            program
        };
        Ok(build_from_loaded(project, loaded, program, policy, profile))
    }

    /// Consume failure observations from the original attempt without a
    /// second resolution or syntax parse.
    pub fn take_failed_watch(&mut self) -> Option<FailedSourceWatch> {
        self.failed_watch.take()
    }
}

fn same_module(current: &ModuleUnit, checked: &CheckedModule) -> bool {
    // Destructure exhaustively so a new checker module input gets reviewed
    // here. Parsed AST is determined by exact source bytes in this process.
    let ModuleUnit { id, path, source, ast: _, aliases, source_file_aliases, package_root, is_dep } = current;
    *id == checked.id
        && *path == checked.path
        && *is_dep == checked.is_dep
        && *package_root == checked.package_root
        && *aliases == checked.aliases
        && *source_file_aliases == checked.source_file_aliases
        && (Arc::ptr_eq(source, &checked.source)
            || (source.path == checked.source.path && source.text == checked.source.text))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Fingerprint {
    Bytes([u8; 32]),
    Unavailable(io::ErrorKind),
}

impl Fingerprint {
    fn read(path: &Path) -> Self {
        Self::read_file(path).unwrap_or_else(|error| Self::Unavailable(error.kind()))
    }

    fn read_file(path: &Path) -> io::Result<Self> {
        if !path.metadata()?.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular watch input"));
        }
        let mut file = File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buffer = [0; 8192];
        loop {
            let count = match file.read(&mut buffer) {
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if count == 0 {
                break;
            }
            hasher.update(&buffer[..count]);
        }
        Ok(Self::Bytes(hasher.finalize().into()))
    }
}

/// Disk content observed by a single CLI source-watch loop, not an artifact cache.
#[derive(Debug, Eq, PartialEq)]
pub struct SourceWatchSnapshot {
    content: HashMap<PathBuf, Fingerprint>,
    missing_leaves: HashMap<PathBuf, bool>,
}

impl SourceWatchSnapshot {
    pub fn capture(paths: &[PathBuf]) -> Self {
        Self {
            content: paths.iter().map(|path| (path.clone(), Fingerprint::read(path))).collect(),
            missing_leaves: HashMap::new(),
        }
    }

    pub fn recapture(&self) -> Self {
        Self {
            content: self.content.keys().map(|path| (path.clone(), Fingerprint::read(path))).collect(),
            missing_leaves: self.missing_leaves.keys().map(|path| {
                // Watch only presence of an ordinary file, not the bytes of
                // an unvalidated import. A moved/rebound parent is not the
                // canonical directory that the original attempt resolved.
                let present = path.parent().is_some_and(|parent| {
                    std::fs::canonicalize(parent).is_ok_and(|canonical| canonical == parent)
                        && std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
                });
                (path.clone(), present)
            }).collect(),
        }
    }

    /// Compare a queued build's known bytes with a new poll or the actual
    /// reads from its unsuccessful check. Unavailable paths, new unknown
    /// paths, and fallback samples made after a failure are not evidence.
    pub fn confirmed_byte_change(
        &self,
        poll: &Self,
        failed: Option<&FailedSourceWatch>,
    ) -> bool {
        self.content.iter().any(|(path, previous)| {
            let Fingerprint::Bytes(previous) = previous else { return false };
            let changed = |observed: Option<&Fingerprint>| {
                matches!(observed, Some(Fingerprint::Bytes(next)) if next != previous)
            };
            changed(poll.content.get(path))
                || failed.is_some_and(|failed| {
                    changed(failed.sources.get(path)) || changed(failed.configs.get(path))
                })
        })
    }

    /// The baseline of a checked build is the exact source bytes that it
    /// consumed, including files newly introduced by an import edit. A disk
    /// sample taken after parsing could otherwise acknowledge unseen edits.
    ///
    /// For builds not associated with a session, retain prior configuration
    /// samples where available. Source watch should use
    /// [`SourceWatchSession::snapshot_for_build`] for validated configuration evidence.
    pub fn for_build(build: &Build, before: Option<&Self>) -> Self {
        Self::with_configs(build, before, None, None)
    }

    fn with_configs(
        build: &Build,
        before: Option<&Self>,
        configs: Option<&ConfigInputs>,
        mut consumed_bytes: Option<&mut HashMap<PathBuf, Fingerprint>>,
    ) -> Self {
        let sources: HashMap<_, _> = build.program.modules.iter()
            .map(|module| (&module.source.path, &module.source.text))
            .collect();
        let content = build.watch_paths.iter().map(|path| {
            let consumed = configs.and_then(|inputs| inputs.get(path)).copied()
                .or_else(|| sources.get(path).map(|text| {
                    Fingerprint::Bytes(Sha256::digest(text.as_bytes()).into())
                }));
            if let (Some(offer), Some(bytes @ Fingerprint::Bytes(_))) =
                (consumed_bytes.as_deref_mut(), consumed)
            {
                offer.insert(path.clone(), bytes);
            }
            (path.clone(), consumed.unwrap_or_else(|| Self::previous_or_read(before, path)))
        }).collect();
        Self { content, missing_leaves: HashMap::new() }
    }

    /// Retry against the last checked paths and this failed attempt only.
    /// Consumed sources and validated configurations take precedence over
    /// both the pre-attempt poll and any after-the-fact sample.
    pub fn after_failed_attempt(&self, checked_paths: &[PathBuf], failed: Option<FailedSourceWatch>) -> Self {
        let mut content: HashMap<_, _> = checked_paths.iter().map(|path| {
            (path.clone(), Self::previous_or_read(Some(self), path))
        }).collect();
        let mut missing_leaves = HashMap::new();
        if let Some(failed) = failed {
            // Setup and early loader failures may not have any source paths.
            // Update only a root already retained by the checked graph.
            if let Some((key, value)) = &failed.configs.root_manifest {
                if let Some(previous) = content.get_mut(key) {
                    *previous = *value;
                }
            }
            for path in failed.paths {
                let fingerprint = failed.configs.get(&path)
                    .or_else(|| failed.sources.get(&path))
                    .or_else(|| self.content.get(&path))
                    .copied().unwrap_or_else(|| Fingerprint::read(&path));
                content.insert(path, fingerprint);
            }
            // The resolver observed these exact leaves missing. Do not take
            // a later disk baseline which could acknowledge the file's save.
            for path in failed.missing_leaves {
                if !content.contains_key(&path) {
                    missing_leaves.insert(path, false);
                }
            }
        }
        Self { content, missing_leaves }
    }

    fn previous_or_read(before: Option<&Self>, path: &Path) -> Fingerprint {
        before.and_then(|snapshot| snapshot.content.get(path).copied())
            .unwrap_or_else(|| Fingerprint::read(path))
    }
}
