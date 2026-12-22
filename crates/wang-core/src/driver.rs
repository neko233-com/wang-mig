use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::ast::{ImportPath, Item};
use crate::checker::{self, CheckedProject, ModuleUnit};
use crate::loader;
use crate::manifest::Project;
use crate::parser;
use crate::source::{Diagnostic, SourceFile};

mod native_source;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod stock_native_deadline;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[doc(hidden)]
pub use stock_native_deadline::{
    build_win64_stock_deadline_source, Win64StockDeadlineSites, Win64StockDeadlineSource,
};
#[cfg(all(feature = "private-win64-deadline-fixture", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod native_deadline_fixture;
#[cfg(all(feature = "private-win64-deadline-fixture", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[doc(hidden)]
pub use native_deadline_fixture::{
    build_freestanding_win64_deadline_fixture, FreestandingWin64DeadlineFixture, Win64DeadlineFixtureSites,
};
#[cfg(test)]
mod typed_cold_tests;
mod source_watch;
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
mod source_watch_batch;
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
#[doc(hidden)]
pub use source_watch_batch::{ManualSourceWatch, ManualSourcePoll, ManualSourceOffer};
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
mod workspace_affected;
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
#[doc(hidden)]
pub use workspace_affected::{check_workspace_affected, AffectedMemberFailure, WorkspaceAffectedCheck};
pub use native_source::{
    build_freestanding_win64_source, build_native_source, CheckedNativeSource, FreestandingWin64Source,
};
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
#[doc(hidden)]
pub use native_source::{build_native_partition_source, NativePartitionSource};
#[doc(hidden)]
pub use native_source::{build_win64_backend_source, build_win64_backend_with_derive_selector, Win64BackendSource, DerivedWin64BackendSource};
pub use source_watch::{
    SourceDependencyImpact, SourceDependencyScope, SourceDependencySnapshot, SourceWatchError,
    SourceWatchSession, SourceWatchSnapshot, WatchCheckStats,
};

pub struct Build {
    pub program: Arc<CheckedProject>,
    /// Modules permitted by the project policy under the selected profile.
    /// `None` means unrestricted (open default policy).
    pub allowed_modules: Option<BTreeSet<String>>,
    /// Modules stripped from the AOT product: the manifest `deny` set under
    /// the selected profile, unioned with any caller-supplied prune list.
    /// The AOT backend skips their function bodies, module init and static
    /// data; a reference to one is a compile-time error, never a link error.
    pub pruned_modules: BTreeSet<String>,
    // Keep caller-requested names separate from manifest authorization.
    pub(crate) explicit_pruned_modules: BTreeSet<String>,
    /// Source files and manifests that participate in this build.
    pub files: Vec<PathBuf>,
    /// Records optional manifests and locks as watch inputs before creation.
    pub watch_paths: Vec<PathBuf>,
    pub root: PathBuf,
    pub name: String,
    pub package_version: String,
    pub single_file: bool,
    /// Explicitly selected module profile name, when one was requested.
    pub profile: Option<String>,
}

impl Build {
    /// Construct an artifact input from a program checked entirely in memory.
    /// No filesystem files are watched and no project policy is inferred.
    pub fn from_checked(
        program: Arc<CheckedProject>,
        root: PathBuf,
        name: impl Into<String>,
        package_version: impl Into<String>,
    ) -> Self {
        Self {
            program,
            allowed_modules: None,
            pruned_modules: BTreeSet::new(),
            explicit_pruned_modules: BTreeSet::new(),
            files: Vec::new(),
            watch_paths: Vec::new(),
            root,
            name: name.into(),
            package_version: package_version.into(),
            single_file: true,
            profile: None,
        }
    }
    /// Record additional modules to prune from the AOT product. Unioned
    /// with the manifest deny set already captured at build time.
    pub fn prune_modules(&mut self, modules: &HashSet<String>) {
        self.pruned_modules.extend(modules.iter().cloned());
        self.explicit_pruned_modules.extend(modules.iter().map(|name| name.to_ascii_lowercase()));
    }

    /// Recognize actual caller-requested native pruning, not profile denial.
    #[doc(hidden)]
    pub fn explicitly_prunes_module(&self, name: &str) -> bool {
        self.explicit_pruned_modules.contains(&name.to_ascii_lowercase())
    }
}

pub fn build(path: &Path) -> Result<Build, Vec<Diagnostic>> {
    let project = Project::discover(path).map_err(|e| vec![Diagnostic::error_plain(e)])?;
    build_project(&project, None)
}

pub fn build_project(project: &Project, profile: Option<&str>) -> Result<Build, Vec<Diagnostic>> {
    let loaded = loader::load(project, profile)?;
    check_loaded(project, profile, loaded)
}

/// Check the entry of one explicitly declared member and the source closure
/// it actually imports. Does not discover tests, run hooks or use Git/locks.
#[doc(hidden)]
pub fn check_workspace_member(path: &Path, member: &str, profile: Option<&str>)
    -> Result<Build, Vec<Diagnostic>>
{
    let members = crate::project::local_plan::ExplicitMembers::open_for_check(path, member)
        .map_err(|message| workspace_check_error(&message))?;
    let (project, loaded) = load_admitted_workspace_entry(&members, profile)?;
    let build = check_admitted_workspace_entry(&project, profile, loaded)?;
    // Resample the exact known configuration and bytes actually checked;
    // this is not a live namespace write lock.
    members.require_current_config().map_err(|message| workspace_check_error(&message))?;
    members.require_current_sources(&build).map_err(|message| workspace_check_error(&message))?;
    Ok(build)
}

fn workspace_check_error(message: &str) -> Vec<Diagnostic> {
    let (code, text) = message.split_once(": ").filter(|(code, _)| code.starts_with("E_WORKSPACE_"))
        .unwrap_or(("E_WORKSPACE_CHECK", message));
    vec![Diagnostic::error_code(None, crate::Span::default(), code, text)]
}

fn load_admitted_workspace_entry(
    members: &crate::project::local_plan::ExplicitMembers, profile: Option<&str>,
) -> Result<(Project, loader::LoadedProject), Vec<Diagnostic>> {
    let project = members.entry_project().map_err(workspace_check_error)?;
    let loaded = loader::load_explicit_workspace_member(&project, profile, members)?;
    Ok((project, loaded))
}

fn check_admitted_workspace_entry(
    project: &Project, profile: Option<&str>, loaded: loader::LoadedProject,
) -> Result<Build, Vec<Diagnostic>> {
    let build = check_loaded(project, profile, loaded)?;
    let entry = build.program.modules.get(build.program.entry).filter(|entry|
        entry.package_root == project.root && entry.source.path == project.entry);
    if entry.is_none() {
        return Err(workspace_check_error("E_WORKSPACE_CHECK_OWNER: checked entry is not the selected member entry"));
    }
    Ok(build)
}

/// One checked filesystem source run with the capability policy from that check.
/// Unlike Build, this packet cannot be created from an already checked program
/// or have its program/policy replaced by the caller. It is not a typed-task
/// grant: all current builds still use the ordinary checker.
#[doc(hidden)]
pub struct FreshCliSource {
    program: Arc<CheckedProject>,
    allowed_modules: Option<BTreeSet<String>>,
}

impl FreshCliSource {
    pub(crate) fn into_parts(self) -> (Arc<CheckedProject>, Option<BTreeSet<String>>) {
        (self.program, self.allowed_modules)
    }
}

/// Check a project through the ordinary filesystem source loader, then seal
/// only the checked program and its selected policy for one-shot CLI dispatch.
#[doc(hidden)]
pub fn build_fresh_cli_source(
    project: &Project, profile: Option<&str>,
) -> Result<FreshCliSource, Vec<Diagnostic>> {
    check_fresh_cli_source(project, profile, false).map(|(source, _)| source)
}

/// Only the stock, non-watch source command uses this separate packet.
/// Other public build/open consumers cannot create its execution origin.
#[doc(hidden)]
pub struct FreshCliRunSource {
    source: FreshCliSource,
    deadline: bool,
}

impl FreshCliRunSource {
    pub(crate) fn into_parts(self) -> (FreshCliSource, bool) {
        (self.source, self.deadline)
    }
}

#[doc(hidden)]
pub enum FreshCliRunBuildError {
    Setup(String),
    Checked(Vec<Diagnostic>),
}

impl FreshCliRunBuildError {
    pub fn into_diagnostics(self) -> Vec<Diagnostic> {
        match self {
            Self::Setup(message) => vec![Diagnostic::error_plain(message)],
            Self::Checked(diagnostics) => diagnostics,
        }
    }
}

#[doc(hidden)]
pub fn build_fresh_cli_run_source(
    path: &Path, profile: Option<&str>,
) -> Result<FreshCliRunSource, FreshCliRunBuildError> {
    // Bind to the actual source path and its nearest manifest. A caller's
    // manually constructed Project cannot acquire this execution origin.
    let project = Project::discover(path).map_err(FreshCliRunBuildError::Setup)?;
    project.validate_profile(profile).map_err(FreshCliRunBuildError::Setup)?;
    let (source, deadline) = check_fresh_cli_source(&project, profile, true)
        .map_err(FreshCliRunBuildError::Checked)?;
    Ok(FreshCliRunSource { source, deadline })
}

/// Build only the exact declared member's checked local source closure for the
/// stock, non-watch dispatcher. This never grants typed or deadline execution.
#[doc(hidden)]
pub fn build_fresh_cli_run_workspace_member(
    path: &Path, member: &str, profile: Option<&str>,
) -> Result<FreshCliRunSource, FreshCliRunBuildError> {
    // The selected-entry checker owns membership, local dependency edges,
    // profile, permissions, and the last resample of the consumed readset.
    let build = check_workspace_member(path, member, profile)
        .map_err(FreshCliRunBuildError::Checked)?;
    if build.program.uses_typed_tasks() {
        return Err(FreshCliRunBuildError::Checked(vec![Diagnostic::error_code(
            None, crate::Span::default(), "E_TYPED_TASK_EXECUTOR",
            "workspace member runs require ordinary checked source",
        )]));
    }
    Ok(FreshCliRunSource {
        source: FreshCliSource {
            program: build.program,
            allowed_modules: build.allowed_modules,
        },
        deadline: false,
    })
}

fn check_fresh_cli_source(
    project: &Project, profile: Option<&str>, stock_run: bool,
) -> Result<(FreshCliSource, bool), Vec<Diagnostic>> {
    project.validate_profile(profile).map_err(|message| vec![Diagnostic::error_plain(message)])?;
    // The fresh source CLI and separate Win64 scheduler/VM lane have been
    // integrated in this candidate. Other callers remain on ordinary checking.
    const TYPED_SOURCE_EXECUTOR_READY: bool = true;
    let executor = if TYPED_SOURCE_EXECUTOR_READY
        && cfg!(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))
    {
        checker::ExecutorProfile::FreshSourceTyped
    } else {
        checker::ExecutorProfile::Ordinary
    };
    let loaded = loader::load(project, profile)?;
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    let executor = if stock_run && executor == checker::ExecutorProfile::FreshSourceTyped
        && project.single_file && project.entry.extension().and_then(|extension| extension.to_str()) == Some("wang")
        && profile.is_none() && loaded.modules.len() == 1
        && !loaded.modules[0].ast.items.iter().any(|item| matches!(item, Item::Import(_)))
    {
        checker::ExecutorProfile::FreshSourceTypedDeadline
    } else {
        executor
    };
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
    let _ = stock_run;
    let build = check_loaded_with_stock_ordinary_branch(project, profile, loaded, executor)?;
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    let deadline = executor == checker::ExecutorProfile::FreshSourceTypedDeadline
        && checked_deadline_entry(&build.program);
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    if deadline {
        // Uses the identical ancestor manifest/effective default set applied
        // by check_loaded_with_executor, including a denied Task/Io. There
        // is no synthetic permissive project and no policy after fallback.
        if let Some(allowed) = &build.allowed_modules {
            if !allowed.contains("Task") || build.program.referenced_capabilities().any(|name| !allowed.contains(name)) {
                return Err(cold_typed_error("E_MODULE_DENIED", "checked source deadline exceeds the active module ceiling"));
            }
        }
    }
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
    let deadline = false;
    Ok((FreshCliSource { program: build.program, allowed_modules: build.allowed_modules }, deadline))
}

pub(crate) fn checked_deadline_entry(program: &CheckedProject) -> bool {
    let Some(main) = program.main_key().and_then(|key| program.functions.get(&key)) else { return false };
    let Ok(Some(body)) = crate::ir::executable_body(program, main) else { return false };
    body.instructions.iter().any(|instruction| {
        let crate::ir::Statement::Bind { init, .. } = &instruction.op else { return false };
        program.typed_task_launch(init).and_then(|launch| launch.deadline_proof(program)).is_some()
    })
}


#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) struct FreshCliDeadlineFixture(FreshCliSource);

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
impl FreshCliDeadlineFixture {
    pub(crate) fn into_parts(self) -> (Arc<CheckedProject>, Option<BTreeSet<String>>) {
        self.0.into_parts()
    }
}

// Deliberately not the ordinary sealed source packet, even in libtest.
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn build_fresh_cli_deadline_fixture(
    project: &Project,
) -> Result<FreshCliDeadlineFixture, Vec<Diagnostic>> {
    project.validate_profile(None).map_err(|message| vec![Diagnostic::error_plain(message)])?;
    let loaded = loader::load(project, None)?;
    let build = check_loaded_with_executor(
        project, None, loaded, checker::ExecutorProfile::FreshSourceTypedDeadlineFixture,
    )?;
    Ok(FreshCliDeadlineFixture(FreshCliSource {
        program: build.program, allowed_modules: build.allowed_modules,
    }))
}

/// Reuse only unchanged file syntax, then resolve dependencies and check the
/// current project and profile from scratch.
pub fn build_project_cached(
    project: &Project,
    profile: Option<&str>,
    cache: &mut loader::ParseCache,
) -> Result<Build, Vec<Diagnostic>> {
    let loaded = loader::load_cached(project, profile, cache)?;
    check_loaded(project, profile, loaded)
}

/// Only the entry is a script. All imports follow the regular module loader
/// (including manifest dependencies and module policy).
pub fn build_script(
    project: &Project,
    profile: Option<&str>,
    text: String,
    input: parser::ScriptInput,
) -> Result<(Build, parser::ScriptEntry), Vec<Diagnostic>> {
    let source = SourceFile::new(project.entry.clone(), text);
    let (ast, entry, diagnostics) = parser::parse_script(source.clone(), input);
    if crate::source::has_errors(&diagnostics) { return Err(diagnostics); }
    let loaded = loader::load_inner(project, profile, Some((source, ast)), None)?;
    let build = check_loaded(project, profile, loaded)?;
    if entry == parser::ScriptEntry::ExplicitMain {
        let program = &build.program;
        let Some(main) = program.main_key().and_then(|key| program.functions.get(&key)) else {
            return Err(vec![Diagnostic::error_plain("no `fn main()` found in the entry module")]);
        };
        let valid = match main.params.as_slice() {
            [] => true,
            [(_, crate::Type::Array(element))] => **element == crate::Type::Str,
            _ => false,
        };
        if !valid {
            return Err(vec![Diagnostic::error(
                Some(program.modules[program.entry].source.clone()),
                main.span,
                "`main` must take zero parameters or one `[string]` parameter",
            )]);
        }
    }
    Ok((build, entry))
}

pub(crate) fn check_loaded(
    project: &Project,
    profile: Option<&str>,
    loaded: loader::LoadedProject,
) -> Result<Build, Vec<Diagnostic>> {
    check_loaded_with_executor(project, profile, loaded, checker::ExecutorProfile::Ordinary)
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
fn check_prepared_offline_input(
    prepared: &loader::PreparedOfflineLeaf<'_, '_>,
    before_final: impl FnOnce() -> Result<(), Vec<Diagnostic>>,
) -> Result<Build, Vec<Diagnostic>> {
    let loaded = prepared.load()?;
    loader::require_plain_ast(&loaded)?;
    let build = check_loaded(prepared.project(), prepared.profile(), loaded)?;
    loader::require_plain_program(&build.program)?;
    before_final()?;
    prepared.require_current(&build.program, build.allowed_modules.as_ref())?;
    Ok(build)
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn check_prepared_offline_leaf(
    prepared: &loader::PreparedOfflineLeaf<'_, '_>,
) -> Result<(), Vec<Diagnostic>> {
    check_prepared_offline_input(prepared, || Ok(())).map(drop)
}

/// Locked read-only checks resample the same verified ordinary Build after the
/// exact account/custody re-observation, without returning a runnable input.
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn check_prepared_offline_leaf_after(
    prepared: &loader::PreparedOfflineLeaf<'_, '_>,
    before_final: impl FnOnce() -> Result<(), Vec<Diagnostic>>,
) -> Result<(), Vec<Diagnostic>> {
    check_prepared_offline_input(prepared, before_final).map(drop)
}

// Private ordinary VM only. This route cannot produce a stock typed-task,
// archive, AOT, hook, cached-build, or watch execution certificate.
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn run_prepared_offline_leaf(
    prepared: loader::PreparedOfflineLeaf<'_, '_>,
) -> Result<i32, crate::interp::FreshCliFailure> {
    let build = check_prepared_offline_input(&prepared, || Ok(())).map_err(crate::interp::FreshCliFailure::Load)?;
    // This is a plain VM only. A FreshCliSource could select a specialized
    // task executor even without a stock CLI role; never mint one here.
    let mut vm = crate::Vm::new(crate::StdHost::with_args(Vec::new()));
    vm.set_allowed_modules(build.allowed_modules.as_ref());
    let result = vm.load(build.program, false).map_err(crate::interp::FreshCliFailure::Load)
        .and_then(|()| vm.run().map_err(crate::interp::FreshCliFailure::Run));
    drop(prepared); // The exact input and shared module handles span load and run.
    result
}

fn check_loaded_with_executor(
    project: &Project, profile: Option<&str>, loaded: loader::LoadedProject,
    executor: checker::ExecutorProfile,
) -> Result<Build, Vec<Diagnostic>> {
    check_loaded_with_stock_branch(project, profile, loaded, executor, false)
}

fn check_loaded_with_stock_ordinary_branch(
    project: &Project, profile: Option<&str>, loaded: loader::LoadedProject,
    executor: checker::ExecutorProfile,
) -> Result<Build, Vec<Diagnostic>> {
    check_loaded_with_stock_branch(project, profile, loaded, executor, true)
}

fn check_loaded_with_stock_branch(
    project: &Project, profile: Option<&str>, mut loaded: loader::LoadedProject,
    executor: checker::ExecutorProfile, stock_ordinary_branch: bool,
) -> Result<Build, Vec<Diagnostic>> {
    let policy = BuildPolicy::for_project(project, profile);
    let modules = std::mem::take(&mut loaded.modules);
    let allowed = policy.allowed.as_ref();
    let program = if stock_ordinary_branch {
        checker::check_with_stock_ordinary_branch(modules, loaded.entry, allowed, executor)?
    } else {
        checker::check_with_executor_profile(modules, loaded.entry, allowed, None, executor)?
    };
    Ok(build_from_loaded(project, loaded, Arc::new(program), policy, profile))
}

/// Explicit local source analysis. Does not issue a native or VM token.
#[doc(hidden)]
pub fn check_local_source_with_builtin_derives(
    project: &Project, profile: Option<&str>,
) -> Result<Build, Vec<Diagnostic>> {
    let loaded = loader::load(project, profile)?;
    check_loaded_with_builtin_derives(project, profile, loaded)
}

fn check_loaded_with_builtin_derives(
    project: &Project, profile: Option<&str>, loaded: loader::LoadedProject,
) -> Result<Build, Vec<Diagnostic>> {
    check_loaded_with_derives(project, profile, loaded, None)
}

fn check_loaded_with_derives(
    project: &Project, profile: Option<&str>, mut loaded: loader::LoadedProject,
    selector: Option<&checker::derive_selector::DeriveSelector>,
) -> Result<Build, Vec<Diagnostic>> {
    let policy = BuildPolicy::for_project(project, profile);
    let modules = std::mem::take(&mut loaded.modules);
    let program = match selector {
        Some(selector) => checker::check_ordinary_with_pinned_derive(
            modules, loaded.entry, policy.allowed.as_ref(), selector,
        )?,
        None => checker::check_ordinary_with_derives(modules, loaded.entry, policy.allowed.as_ref())?,
    };
    Ok(build_from_loaded(project, loaded, Arc::new(program), policy, profile))
}

#[derive(PartialEq, Eq)]
struct BuildPolicy {
    allowed: Option<BTreeSet<String>>,
    pruned: BTreeSet<String>,
}

impl BuildPolicy {
    fn for_project(project: &Project, profile: Option<&str>) -> Self {
        let policy = &project.manifest.modules;
        Self {
            allowed: (!policy.is_default()).then(|| policy.effective_allow(profile)),
            pruned: policy.effective_deny(profile),
        }
    }
}

fn build_from_loaded(
    project: &Project,
    loaded: loader::LoadedProject,
    program: Arc<CheckedProject>,
    policy: BuildPolicy,
    profile: Option<&str>,
) -> Build {
    Build {
        program,
        allowed_modules: policy.allowed,
        pruned_modules: policy.pruned,
        explicit_pruned_modules: BTreeSet::new(),
        files: loaded.files,
        watch_paths: loaded.watch_paths,
        root: loaded.root,
        name: loaded.manifest.package.name,
        package_version: loaded.manifest.package.version,
        single_file: project.single_file,
        profile: profile.map(str::to_owned),
    }
}

/// Build a program entirely from in-memory sources. This is the entry point
/// used by the WebAssembly runtime, where there is no filesystem. A source map
/// name is a forward-slash relative path such as `main.wang` or `lib/math.wang`.
pub fn build_sources(
    entry_name: &str,
    sources: &[(String, String)],
) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources_with_links(entry_name, sources, &HashMap::new())
}

/// Source checked for `Vm::load_hosted_sources` only. There is no public
/// constructor from a checked project or getter for the underlying Arc.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub struct HostedSources(Arc<CheckedProject>);

#[cfg(not(target_arch = "wasm32"))]
impl HostedSources {
    pub(crate) fn into_program(self) -> Arc<CheckedProject> {
        self.0
    }
}

/// Build in-memory source for an ordinary hosted VM, with opt-in support for
/// direct local POD `hot var` state with no more than one nested record level.
/// This is not an archive or native-AOT build.
/// All other checker rules, including the requirements for typed tasks, apply.
#[cfg(not(target_arch = "wasm32"))]
pub fn build_hosted_sources(
    entry_name: &str,
    sources: &[(String, String)],
) -> Result<HostedSources, Vec<Diagnostic>> {
    if !sources.iter().any(|(name, _)| normalize_name(name) == normalize_name(entry_name)) {
        return Err(vec![Diagnostic::error_plain("hosted source map is missing its entry")]);
    }
    build_memory_with_hosted_pod(
        entry_name,
        sources,
        Memory::Linked {
            links: &HashMap::new(),
            embed_packages: None,
            require_supplied_entry: false,
        },
        true,
    )
    .map(HostedSources)
}

/// Like [`build_sources`], but package imports are resolved through an explicit
/// link table so already collected virtual maps stay self-contained.
pub fn build_sources_with_links(
    entry_name: &str,
    sources: &[(String, String)],
    links: &HashMap<(String, String), String>,
) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_memory(entry_name, sources, Memory::Linked {
        links, embed_packages: None, require_supplied_entry: false,
    })
}

/// Package-only ceiling for the checked C embedding role. The current role
/// can identify only the compiler's own embedded package source bytes.
#[doc(hidden)]
pub struct EmbedPackageCeiling(BTreeSet<String>);

impl EmbedPackageCeiling {
    pub fn embedded_only(names: BTreeSet<String>) -> Option<Self> {
        (!names.is_empty() && names.iter().all(|name| builtin_package(name).is_some()))
            .then_some(Self(names))
    }

    fn source(&self, name: &str) -> Option<&'static str> {
        self.0.contains(name).then(|| builtin_package(name)).flatten().map(|pkg| pkg.source)
    }

    /// Independent admission against the actual checked package edges.
    pub fn check(&self, project: &CheckedProject) -> Result<(), Vec<Diagnostic>> {
        for module in &project.modules {
            for (name, target) in &module.package_imports {
                let allowed = self.source(name).is_some_and(|source| {
                    project.modules.get(*target).is_some_and(|owner| {
                        !owner.ambiguous_link_target && owner.source.text == source
                    })
                });
                if !allowed {
                    return Err(vec![Diagnostic::error_code(
                        None, crate::source::Span::default(), "E_MODULE_DENIED",
                        format!("checked host package ceiling does not authorize `{name}`"),
                    )]);
                }
            }
        }
        Ok(())
    }
}

fn builtin_package(name: &str) -> Option<&'static crate::builtin_packages::BuiltinPackage> {
    crate::builtin_packages::lookup(name)
}

#[doc(hidden)]
pub fn build_embed_source(
    src: &str,
    packages: &EmbedPackageCeiling,
) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources_for_embed("main.wang", &[("main.wang".into(), src.into())], &HashMap::new(), packages)
}

pub(crate) fn build_sources_for_embed(
    entry: &str,
    sources: &[(String, String)],
    links: &HashMap<(String, String), String>,
    packages: &EmbedPackageCeiling,
) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_memory(entry, sources, Memory::Linked {
        links, embed_packages: Some(packages), require_supplied_entry: true,
    })
}

fn cold_typed_error(code: &'static str, message: &'static str) -> Vec<Diagnostic> {
    vec![Diagnostic::error_code(None, crate::Span::default(), code, message)]
}

fn cold_typed_executor(allow_deadline: bool) -> checker::ExecutorProfile {
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    {
        if allow_deadline {
            checker::ExecutorProfile::ColdTypedDeadline
        } else {
            checker::ExecutorProfile::ColdTypedRoot
        }
    }
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
    {
        let _ = allow_deadline;
        checker::ExecutorProfile::Ordinary
    }
}

/// Check actual filesystem sources once for the versioned typed cold encoder.
/// The result is a Build for same-module publication only; it is not a VM
/// grant. Ordinary programs keep the selected profile and loader semantics.
pub(crate) fn build_typed_cold_pack_source(
    project: &Project,
    profile: Option<&str>,
    ceiling: &BTreeSet<String>,
) -> Result<Build, Vec<Diagnostic>> {
    project.validate_profile(profile).map_err(|err| vec![Diagnostic::error_plain(err)])?;
    let loaded = loader::load(project, profile)?;
    let one_import_free_source = loaded.modules.len() == 1 && loaded.modules.first().is_some_and(|module| {
        !module.ast.items.iter().any(|item| matches!(item, Item::Import(_)))
    });
    let build = check_loaded_with_stock_ordinary_branch(project, profile, loaded, cold_typed_executor(true))?;
    if build.program.uses_typed_tasks() {
        if !one_import_free_source || !build.program.globals.is_empty() {
            return Err(cold_typed_error("E_ARCHIVE_TYPED_SOURCE", "typed cold roots require one import-free global-free source"));
        }
        require_cold_typed_capabilities(&build.program, ceiling)?;
    }
    Ok(build)
}

fn require_cold_typed_capabilities(
    program: &CheckedProject, ceiling: &BTreeSet<String>,
) -> Result<(), Vec<Diagnostic>> {
    if !ceiling.contains("Task") || program.referenced_capabilities().any(|name| !ceiling.contains(name)) {
        return Err(cold_typed_error("E_MODULE_DENIED", "typed cold root exceeds the active capability ceiling"));
    }
    Ok(())
}

/// Recheck just the exact supplied virtual entry under the already
/// intersected local and baked policy. This does not authorize execution.
pub(crate) fn check_typed_cold_snapshot(
    entry: &str,
    source: &str,
    allowed: &BTreeSet<String>,
    allow_deadline: bool,
) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    let executor = cold_typed_executor(allow_deadline);
    if executor == checker::ExecutorProfile::Ordinary {
        return Err(cold_typed_error("E_TYPED_TASK_EXECUTOR", "typed cold roots require the Windows x64 MSVC one-shot VM"));
    }
    if !allowed.contains("Task") {
        return Err(cold_typed_error("E_MODULE_DENIED", "typed cold roots require the active Task capability"));
    }
    let project = build_memory(
        entry, &[(entry.to_owned(), source.to_owned())], Memory::TypedColdSnapshot(allowed, executor),
    )?;
    if !project.uses_typed_tasks() || !project.globals.is_empty() {
        return Err(cold_typed_error("E_ARCHIVE_TYPED_SOURCE", "typed cold envelope requires an actual checked typed root"));
    }
    require_cold_typed_capabilities(&project, allowed)?;
    Ok(project)
}

#[derive(Clone, Copy)]
enum Memory<'a> {
    Linked {
        links: &'a HashMap<(String, String), String>,
        embed_packages: Option<&'a EmbedPackageCeiling>,
        require_supplied_entry: bool,
    },
    Snapshot(Option<&'a BTreeSet<String>>),
    TypedColdSnapshot(&'a BTreeSet<String>, checker::ExecutorProfile),
}

// Virtual keys, not OS paths. Validate before the legacy normalizer can
// erase a leading ./, a parent hop, or a duplicate separator.
pub(crate) fn snapshot_path(name: &str) -> bool {
    name.len() <= 1024
        && name.ends_with(".wang")
        && name.rsplit('/').next() != Some(".wang")
        && !name.contains(['\\', ':'])
        && !name.chars().any(char::is_control)
        && name.split('/').all(|s| !matches!(s, "" | "." | ".."))
}

pub(crate) fn check_snapshot(
    entry_name: &str,
    sources: &[(String, String)],
    allowed: Option<&BTreeSet<String>>,
) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_memory(entry_name, sources, Memory::Snapshot(allowed))
}

fn build_memory(
    entry_name: &str,
    sources: &[(String, String)],
    input: Memory<'_>,
) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_memory_with_hosted_pod(entry_name, sources, input, false)
}

fn build_memory_with_hosted_pod(
    entry_name: &str,
    sources: &[(String, String)],
    input: Memory<'_>,
    hosted_pod: bool,
) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    let sealed = matches!(input, Memory::Snapshot(_) | Memory::TypedColdSnapshot(..));
    if sealed && (!snapshot_path(entry_name) || sources.iter().any(|(n, _)| !snapshot_path(n))) {
        return Err(vec![Diagnostic::error_plain("noncanonical trusted snapshot name")]);
    }
    let mut available = HashMap::new();
    for (name, source) in sources {
        let key = normalize_name(name);
        if available.insert(key.clone(), source.as_str()).is_some() {
            return Err(vec![Diagnostic::error_plain(format!(
                "E_ARCHIVE_DUPLICATE: repeated source module `{key}`"
            ))]);
        }
    }
    let entry_name = normalize_name(entry_name);
    // Ordinary ABI2 archives distinguish supplied files from stock fallback.
    // Restricted Embed and direct linked memory keep their own lookup rules.
    let archive = matches!(
        input,
        Memory::Linked {
            embed_packages: None,
            require_supplied_entry: true,
            ..
        }
    );
    let supplied_entry_only = sealed
        || matches!(input, Memory::Linked { require_supplied_entry: true, .. });
    if !available.contains_key(&entry_name)
        && (supplied_entry_only || crate::builtin_packages::lookup(&entry_name).is_none())
    {
        return Err(vec![Diagnostic::error_plain(format!(
            "bundle is missing entry `{}`",
            entry_name
        ))]);
    }

    let mut modules: Vec<ModuleUnit> = Vec::new();
    // An archive member and a bare implicit stock package can share a name
    // without representing the same module. Legacy memory uses only slot 0.
    let mut ids: HashMap<String, [Option<usize>; 2]> = HashMap::new();
    let mut diagnostics = Vec::new();
    let mut ambiguous_aliases = HashSet::new();
    let mut imports_by_module: Vec<Vec<(ImportPath, Option<String>, crate::source::Span)>> =
        Vec::new();

    fn load(
        name: &str,
        depth: usize,
        archive: bool,
        member: bool,
        available: &HashMap<String, &str>,
        input: Memory<'_>,
        modules: &mut Vec<ModuleUnit>,
        ids: &mut HashMap<String, [Option<usize>; 2]>,
        imports_by_module: &mut Vec<Vec<(ImportPath, Option<String>, crate::source::Span)>>,
        diagnostics: &mut Vec<Diagnostic>,
        ambiguous_aliases: &mut HashSet<usize>,
    ) -> Option<usize> {
        let slot = if archive && member { 1 } else { 0 };
        if let Some(id) = ids.get(name).and_then(|identities| identities[slot]) {
            return Some(id);
        }
        // Count only active imports, not siblings or already-interned modules.
        if depth >= loader::MAX_IMPORT_DEPTH {
            diagnostics.push(Diagnostic::error_plain(format!(
                "E_ARCHIVE_DEPTH: import into `{name}` exceeds {} modules",
                loader::MAX_IMPORT_DEPTH,
            )));
            return None;
        }
        // Preserve the embedded package's precedence for bare package keys.
        // Archive links have already mapped the import to its actual file.
        let embedded = match input {
            Memory::Linked { .. } if archive && member => None,
            Memory::Linked { embed_packages: Some(_), .. } if available.contains_key(name) => None,
            Memory::Linked { .. } => crate::builtin_packages::lookup(name),
            Memory::Snapshot(_) | Memory::TypedColdSnapshot(..) => None,
        };
        let text = match (embedded, available.get(name)) {
            (Some(package), _) => package.source,
            (_, Some(&source)) => source,
            _ => {
                diagnostics.push(Diagnostic::error_plain(format!(
                    "cannot load `{}`: not present in the bundle",
                    name
                )));
                return None;
            }
        };
        let module_name = if archive && embedded.is_some() && available.contains_key(name) {
            // Preserve the legacy display name unless the archive supplies
            // a real module with it. A fallback gets no supplied identity.
            let mut synthetic = format!("<wang-stdlib>/{name}.wang");
            let mut suffix = 0usize;
            while available.contains_key(&synthetic) {
                suffix += 1;
                synthetic = format!("<wang-stdlib>/{suffix}/{name}.wang");
            }
            synthetic
        } else {
            name.to_owned()
        };
        let source = SourceFile::new(PathBuf::from(&module_name), text);
        let source_for_errors = source.clone();
        let (ast, mut parse_diagnostics) = parser::parse_file(source.clone());
        let has_errors = crate::source::has_errors(&parse_diagnostics);
        diagnostics.append(&mut parse_diagnostics);
        let id = modules.len();
        let imports = ast
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Import(import) => {
                    Some((import.path.clone(), import.alias.clone(), import.span))
                }
                _ => None,
            })
            .collect();
        modules.push(ModuleUnit {
            id,
            path: module_name.clone(),
            source,
            ast,
            aliases: HashMap::new(),
            source_file_aliases: Default::default(),
            package_root: PathBuf::from("."),
            is_dep: false,
        });
        ids.entry(name.to_owned()).or_default()[slot] = Some(id);
        imports_by_module.push(imports);
        if has_errors {
            return Some(id);
        }
        let imports = imports_by_module[id].clone();
        if matches!(input, Memory::TypedColdSnapshot(..)) && !imports.is_empty() {
            diagnostics.push(Diagnostic::error_code(
                Some(source_for_errors.clone()), imports[0].2, "E_ARCHIVE_TYPED_SOURCE",
                "typed cold roots do not permit imports, including self-imports",
            ));
            return Some(id);
        }
        let mut aliases = HashMap::new();
        let mut source_file_aliases = std::collections::HashSet::new();
        for (path, alias, span) in imports {
            let (alias, target_id, checked_file) = match path {
                ImportPath::File(path) => {
                    if matches!(input, Memory::Snapshot(_)) && !snapshot_path(&path) {
                        diagnostics.push(Diagnostic::error(
                            Some(source_for_errors.clone()),
                            span,
                            "trusted snapshot imports require canonical relative .wang names",
                        ));
                        continue;
                    }
                    if archive && !member {
                        diagnostics.push(Diagnostic::error_code(
                            Some(source_for_errors.clone()), span, "E_ARCHIVE_MISSING_MEMBER",
                            "an unlinked embedded fallback cannot own archive file imports",
                        ));
                        continue;
                    }
                    let target = normalize_relative(&module_name, &path);
                    if archive && !available.contains_key(&target) {
                        diagnostics.push(Diagnostic::error_code(
                            Some(source_for_errors.clone()), span, "E_ARCHIVE_MISSING_MEMBER",
                            format!("archive file import `{path}` requires supplied member `{target}`"),
                        ));
                        continue;
                    }
                    if matches!(input, Memory::Linked { embed_packages: Some(_), .. })
                        && !available.contains_key(&target)
                    {
                        diagnostics.push(Diagnostic::error_code(
                            Some(source_for_errors.clone()), span, "E_MODULE_DENIED",
                            "checked host file imports require an actual supplied source",
                        ));
                        continue;
                    }
                    let Some(target_id) = load(
                        &target,
                        depth + 1,
                        archive,
                        true,
                        available,
                        input,
                        modules,
                        ids,
                        imports_by_module,
                        diagnostics,
                        ambiguous_aliases,
                    ) else {
                        continue;
                    };
                    let alias = alias.unwrap_or_else(|| {
                        Path::new(&path)
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("module")
                            .to_string()
                    });
                    // A bare embedded fallback or a non-relative file
                    // spelling is not a checked source-file edge.
                    let checked_file = available.contains_key(&target)
                        && (archive || crate::builtin_packages::lookup(&target).is_none())
                        && loader::local_file_import(Path::new(&module_name), Path::new(&path))
                            .as_deref() == Some(Path::new(&target));
                    (alias, target_id, checked_file)
                }
                ImportPath::Package(name) => {
                    let Memory::Linked { links, embed_packages, .. } = input else {
                        diagnostics.push(Diagnostic::error(
                            Some(source_for_errors.clone()),
                            span,
                            "trusted snapshots accept only supplied file imports",
                        ));
                        continue;
                    };
                    // Only supplied modules can own archived package links;
                    // synthetic stock fallback never acquires links from a
                    // supplied member with the same display name.
                    let link = if archive && !member {
                        None
                    } else {
                        links.get(&(module_name.clone(), name.clone()))
                    };
                    if let Some(ceiling) = embed_packages {
                        let owner = ceiling.source(&name);
                        let supplied = match link {
                            Some(target) => available.get(target).copied(),
                            None => available.get(&name).copied().or(owner),
                        };
                        if owner.is_none() || supplied != owner {
                            diagnostics.push(Diagnostic::error_code(
                                Some(source_for_errors.clone()), span, "E_MODULE_DENIED",
                                format!("checked host package ceiling does not authorize `{name}`"),
                            ));
                            continue;
                        }
                    }
                    let target = if let Some(target) = link {
                        if archive {
                            let target = normalize_name(target);
                            if !available.contains_key(&target) {
                                diagnostics.push(Diagnostic::error_code(
                                    Some(source_for_errors.clone()), span, "E_ARCHIVE_MISSING_MEMBER",
                                    format!("archive package import `{name}` links to missing supplied member `{target}`"),
                                ));
                                continue;
                            }
                            target
                        } else {
                            target.clone()
                        }
                    } else if crate::builtin_packages::lookup(&name).is_some() {
                        name.clone()
                    } else {
                        diagnostics.push(Diagnostic::error(
                            Some(source_for_errors.clone()),
                            span,
                            format!(
                                "package import `{}` is not linked in this bundle; rebuild the library with `wang build-lib`",
                                name
                            ),
                        ));
                        continue;
                    };
                    let Some(target_id) = load(
                        &target,
                        depth + 1,
                        archive,
                        link.is_some(),
                        available,
                        input,
                        modules,
                        ids,
                        imports_by_module,
                        diagnostics,
                        ambiguous_aliases,
                    ) else {
                        continue;
                    };
                    if embed_packages.is_some() && imports_by_module[target_id].iter()
                        .any(|(path, _, _)| matches!(path, ImportPath::File(_)))
                    {
                        diagnostics.push(Diagnostic::error_code(
                            Some(source_for_errors.clone()), span, "E_MODULE_DENIED",
                            format!("checked host cannot attest relative imports of package `{name}`"),
                        ));
                        continue;
                    }
                    (alias.unwrap_or(name), target_id, false)
                }
            };
            if checked_file {
                source_file_aliases.insert(alias.clone());
            }
            if let Some(hidden) = aliases.insert(alias, target_id) {
                ambiguous_aliases.insert(hidden);
                ambiguous_aliases.insert(target_id);
            }
        }
        modules[id].aliases = aliases;
        modules[id].source_file_aliases = source_file_aliases;
        Some(id)
    }

    let entry = load(
        &entry_name,
        0,
        archive,
        true,
        &available,
        input,
        &mut modules,
        &mut ids,
        &mut imports_by_module,
        &mut diagnostics,
        &mut ambiguous_aliases,
    );
    let Some(entry) = entry else {
        return Err(diagnostics);
    };
    if crate::source::has_errors(&diagnostics) {
        return Err(diagnostics);
    }
    if sealed && (modules.len() != available.len() || !ambiguous_aliases.is_empty()) {
        return Err(vec![Diagnostic::error_plain(
            "trusted snapshot has unreachable files or ambiguous import aliases",
        )]);
    }
    if !ambiguous_aliases.is_empty()
        && matches!(input, Memory::Linked { embed_packages: Some(_), .. })
    {
        return Err(vec![Diagnostic::error_code(
            None, crate::source::Span::default(), "E_MODULE_DENIED",
            "checked host package admission requires unambiguous imports",
        )]);
    }
    if !ambiguous_aliases.is_empty() {
        // Keep legacy archive resolution for other language features, but
        // a lossy import graph cannot prove named-enum source provenance.
        for module in &mut modules {
            module.source_file_aliases.clear();
        }
    }
    let (allowed, executor) = match input {
        Memory::Linked { embed_packages: None, require_supplied_entry: false, links }
            if hosted_pod && links.is_empty() => (None, checker::ExecutorProfile::HostedHotPod),
        Memory::Linked { .. } => (None, checker::ExecutorProfile::Ordinary),
        Memory::Snapshot(allowed) => (allowed, checker::ExecutorProfile::Ordinary),
        Memory::TypedColdSnapshot(allowed, executor) => (Some(allowed), executor),
    };
    let mut project = checker::check_with_executor_profile(modules, entry, allowed, None, executor)?;
    for target in ambiguous_aliases {
        project.modules[target].ambiguous_link_target = true;
    }
    Ok(Arc::new(project))
}

pub(crate) fn normalize_name(name: &str) -> String {
    name.replace('\\', "/").trim_start_matches("./").to_string()
}

fn normalize_relative(base: &str, path: &str) -> String {
    let mut parts: Vec<&str> = base
        .split('/')
        .filter(|p| !p.is_empty())
        .collect();
    parts.pop();
    let path = path.replace('\\', "/");
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

#[cfg(test)]
mod embed_entry_tests {
    use super::*;

    #[test]
    fn checked_embed_requires_a_supplied_entry_even_if_the_name_is_embedded() {
        let links = HashMap::new();
        let ceiling = EmbedPackageCeiling::embedded_only(["minstd".into()].into_iter().collect())
            .expect("fixture package is installed");
        let refused = build_sources_for_embed("minstd", &[], &links, &ceiling)
            .err().expect("checked host requires the caller to supply the entry");
        assert_eq!(refused[0].message, "bundle is missing entry `minstd`");

        let src = "fn main() -> int64 { return 17; }";
        let supplied = [("minstd".into(), src.into())];
        let checked = build_sources_for_embed("minstd", &supplied, &links, &ceiling).unwrap();
        assert_eq!(checked.modules[checked.entry].source.text, src);
        ceiling.check(&checked).unwrap();

        // The normal loader may still use its already supported embedded
        // source fallback. This is a compile-only compatibility control.
        let legacy = build_sources_with_links("minstd", &[], &links).unwrap();
        assert_eq!(
            legacy.modules[legacy.entry].source.text,
            builtin_package("minstd").unwrap().source,
        );
    }
}
