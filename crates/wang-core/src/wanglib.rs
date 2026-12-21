use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::checker::CheckedProject;
use crate::driver::{build_archive_sources_with_links, Build};
use crate::manifest::ModulePolicy;
use crate::source::Diagnostic;

mod cold;
pub use cold::{
    open_fresh_cli_archive, open_fresh_cli_archive_diagnostics, open_fresh_cli_run_archive,
    open_fresh_cli_run_archive_diagnostics, pack_cli_server, FreshCliArchive, FreshCliRunArchive,
};
pub(crate) use cold::Opened;
pub mod inspection;
pub mod provenance;
#[cfg(all(feature = "publisher-archives", not(target_arch = "wasm32")))]
pub mod publisher;
pub mod reproduce;
mod sidecar;
mod target;
mod watch;
pub use target::{ArchiveConsumer, ArchiveTarget};
pub use watch::{ArchiveWatch, HostedArchive, ObservedArchive};

/// Narrow fixed-name Win64 session commit result. Only a demonstrably
/// unchanged PE slot after a failed rename permits report rollback.
#[doc(hidden)]
pub enum NativeSessionPeCommit {
    Committed,
    NotCommitted(String),
    Unknown(String),
}

#[doc(hidden)]
pub enum NativeSessionReportError {
    Refused(String),
    Indeterminate(String),
}

/// Use the existing held report discipline without changing the archive
/// writer. The session supplies its independently checked PE commit point.
#[doc(hidden)]
pub fn publish_native_session_report(
    path: &Path,
    report: &[u8],
    prior_digest: Option<&str>,
    confirm: impl FnOnce() -> Result<(), String>,
    publish: impl FnOnce() -> NativeSessionPeCommit,
) -> Result<(), NativeSessionReportError> {
    #[cfg(windows)]
    { sidecar::commit_native_session(path, report, prior_digest, confirm, publish) }
    #[cfg(not(windows))]
    {
        let _ = (path, report, prior_digest, confirm, publish);
        Err(NativeSessionReportError::Refused("native session reports require Windows".into()))
    }
}

const MAGIC: &[u8] = b"WANGLIB\x01";
pub(crate) const HYBRID_V2_SOURCE_HOST_UNSUPPORTED: &str = "wanglib/2 image has no embedded VM archive; rebuild with the current CLI or use a scalar hybrid export";
pub const ABI_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibFile {
    pub name: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibLink {
    pub from: String,
    pub package: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibHeader {
    pub format: String,
    pub abi: u32,
    pub name: String,
    /// Legacy producer/compiler version, kept wire-compatible.
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_version: Option<String>,
    pub entry: String,
    #[serde(default = "default_target")]
    pub target: String,
    pub files: Vec<LibFile>,
    #[serde(default)]
    pub links: Vec<LibLink>,
    /// Imported package and typed intrinsic capabilities. The host
    /// validates this set against its active allow list before installation.
    #[serde(default)]
    pub required: Vec<String>,
    /// Baked snapshot of the building project's `[modules]` policy. A default
    /// (empty) policy is unrestricted; a host may override it at load time.
    #[serde(default)]
    pub policy: ModulePolicy,
}

fn default_target() -> String {
    ArchiveTarget::Server.tag().to_string()
}

#[derive(Clone)]
pub struct LibPackage {
    pub target: String,
    pub name: String,
    /// Version of the Wang toolchain that wrote this archive.
    pub version: String,
    pub package_version: Option<String>,
    pub entry: String,
    pub program: Arc<CheckedProject>,
    pub required: Vec<String>,
    pub policy: ModulePolicy,
}

/// Pack a checked build into a single self-contained `.wanglib` archive.
/// The archive is source + metadata, so it is loaded by the interpreter and
/// can be replaced wholesale for hot updates.
pub fn pack(build: &Build, out: Option<&Path>) -> Result<PathBuf, String> {
    pack_for_target(build, out, ArchiveTarget::Server)
}

pub fn pack_for(build: &Build, out: Option<&Path>, target: &str) -> Result<PathBuf, String> {
    pack_for_target(build, out, ArchiveTarget::parse_tag(target)?)
}

/// Pack an already selected deployment without interpreting another string.
pub fn pack_for_target(
    build: &Build,
    out: Option<&Path>,
    target: ArchiveTarget,
) -> Result<PathBuf, String> {
    let bytes = encode_for_target(build, target)?;
    write_archive(build, out, &bytes)
}

/// Publish the CLI's required pack report before making a new archive
/// visible to a watcher. Unpaired library and provenance writers do not
/// implicitly start creating reports.
pub fn pack_for_target_with_manifest(
    build: &Build,
    out: Option<&Path>,
    target: ArchiveTarget,
    manifest: &[u8],
) -> Result<PathBuf, String> {
    let bytes = encode_for_target(build, target)?;
    write_outputs(build, out, &bytes, Some(manifest))
}

fn write_archive(build: &Build, out: Option<&Path>, bytes: &[u8]) -> Result<PathBuf, String> {
    write_outputs(build, out, bytes, None)
}

fn write_outputs(
    build: &Build,
    out: Option<&Path>,
    bytes: &[u8],
    manifest: Option<&[u8]>,
) -> Result<PathBuf, String> {
    let out_path = match out {
        Some(path) if path.extension().and_then(|e| e.to_str()) == Some("wanglib") => {
            path.to_path_buf()
        }
        Some(dir) => dir.join(format!("{}.wanglib", build.name)),
        None => PathBuf::from("build").join(format!("{}.wanglib", build.name)),
    };
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {}", parent.display(), e))?;
    }
    publish_archive(&out_path, bytes, manifest)?;

    println!(
        "wanglib: wrote {} ({} module(s), {} KB)",
        out_path.display(),
        build.program.modules.len(),
        bytes.len() / 1024
    );
    Ok(out_path)
}

fn create_archive_staging(out: &Path) -> io::Result<(PathBuf, File)> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    for _ in 0..64 {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = out.with_file_name(format!(".wanglib-{}-{id}.tmp", std::process::id()));
        if path == out {
            continue;
        }
        match File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free archive staging path",
    ))
}

fn publish_archive(out: &Path, bytes: &[u8], manifest: Option<&[u8]>) -> Result<(), String> {
    let (staging, mut file) = create_archive_staging(out)
        .map_err(|err| format!("cannot stage {}: {err}", out.display()))?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    // A Windows rename must not depend on sharing one active output handle.
    drop(file);
    let result = written
        .map_err(|err| format!("cannot write {}: {err}", staging.display()))
        .and_then(|()| {
            // This same-directory rename is the only archive commit point.
            let replace = || fs::rename(&staging, out)
                .map_err(|err| format!("cannot replace {}: {err}", out.display()));
            match manifest {
                Some(bytes) => sidecar::commit(&out.with_extension("pack.json"), bytes, replace),
                None => replace(),
            }
        });
    if result.is_err() {
        let _ = fs::remove_file(staging);
    }
    result
}

/// Encode a checked build as a `.wanglib` byte image without printing or
/// writing a file. Used by `wang build-bin` to append the program to the
/// runtime executable.
pub fn encode_for(build: &Build, target: &str) -> Result<Vec<u8>, String> {
    encode_for_target(build, ArchiveTarget::parse_tag(target)?)
}

fn encode_for_target(build: &Build, target: ArchiveTarget) -> Result<Vec<u8>, String> {
    encode_header(&ordinary_header(build, target)?)
}

fn ordinary_header(build: &Build, target: ArchiveTarget) -> Result<LibHeader, String> {
    let root = build
        .root
        .canonicalize()
        .unwrap_or_else(|_| build.root.clone());
    let names = module_names(build, &root);
    build_header(build, target, &names)
}

fn build_header(build: &Build, target: ArchiveTarget, names: &[String]) -> Result<LibHeader, String> {
    if build.program.uses_source_derives() {
        return Err("E_DERIVE_ARCHIVE: source archives do not support compiler derives".into());
    }
    if build.program.is_hosted_source_only() {
        return Err("hosted VM source programs cannot be packed as archives".to_string());
    }
    if build.program.has_direct_value_struct_globals() {
        return Err("global value structs cannot be packed as archives".to_string());
    }
    if target.requires_mobile_checks() {
        validate_mobile_program(&build.program)?;
    }
    let entry = names[build.program.entry].clone();

    let mut files = Vec::new();
    for module in &build.program.modules {
        files.push(LibFile {
            name: names[module.id].clone(),
            source: module.source.text.clone(),
        });
    }

    let mut links = Vec::new();
    for module in &build.program.modules {
        // Use the checked import edges, including aliases, rather than parsing
        // source a second time (a script entry need not be a normal file).
        for (package, target) in &module.package_imports {
            links.push(LibLink {
                from: names[module.id].clone(),
                package: package.clone(),
                to: names[*target].clone(),
            });
        }
    }

    let mut required = Vec::new();
    include_capabilities(&build.program, &mut required);
    Ok(LibHeader {
        format: "wanglib/1".to_string(),
        abi: ABI_VERSION,
        name: build.name.clone(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        package_version: Some(build.package_version.clone()),
        entry,
        target: target.tag().to_string(),
        files,
        links,
        required,
        policy: archive_policy(build),
    })
}

fn encode_header(header: &impl Serialize) -> Result<Vec<u8>, String> {
    let json = serde_json::to_vec(header)
        .map_err(|e| format!("cannot serialize .wanglib header: {}", e))?;

    let mut bytes = Vec::with_capacity(MAGIC.len() + json.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&json);
    Ok(bytes)
}

/// Read and type-check a `.wanglib` archive.
pub fn open(path: &Path) -> Result<LibPackage, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read {}: {}", path.display(), e))?;
    open_bytes(&bytes).map_err(|e| format!("{}: {}", path.display(), e))
}

/// Read and type-check a `.wanglib` byte image (used by embedded binaries).
pub fn open_bytes(bytes: &[u8]) -> Result<LibPackage, String> {
    open_bytes_for_consumer(bytes, ArchiveConsumer::Interpreter)
}

/// Require the host target before even parsing Wang sources. The target tag
/// is a compatibility check, not authentication.
pub fn open_bytes_for(bytes: &[u8], target: &str) -> Result<LibPackage, String> {
    let expected = ArchiveTarget::parse_tag(target)?;
    open_bytes_for_consumer(bytes, ArchiveConsumer::Exact(expected))
}

/// Validate the ABI and deployment policy before type-checking any source.
pub fn open_bytes_for_consumer(
    bytes: &[u8],
    consumer: ArchiveConsumer,
) -> Result<LibPackage, String> {
    if let Some(package) = open_hybrid_v2_vm_archive(bytes, consumer)? {
        return Ok(package);
    }
    decode(bytes, consumer)
}

fn open_hybrid_v2_vm_archive(
    bytes: &[u8],
    consumer: ArchiveConsumer,
) -> Result<Option<LibPackage>, String> {
    use crate::hybrid::container::{peek_version, ArchiveVersion, Lib2Image};

    if peek_version(bytes) != ArchiveVersion::V2 {
        return Ok(None);
    }
    let image = Lib2Image::decode(bytes).map_err(|error| format!("invalid wanglib/2 image: {error}"))?;
    let Some(vm_archive) = image.vm_archive.as_deref() else {
        return Err(HYBRID_V2_SOURCE_HOST_UNSUPPORTED.to_string());
    };
    let package = open_bytes_for_consumer(vm_archive, consumer)?;
    if package.target != image.target.tag() {
        return Err(format!(
            "wanglib/2 target `{}` does not match embedded VM archive target `{}`",
            image.target.tag(),
            package.target
        ));
    }
    Ok(Some(package))
}

/// Decode an archive and admit it against the host's active module policy.
/// `None` host policy keeps the archive's own baked-policy/ceiling checks; a
/// narrow host policy rejects, and a wide host policy cannot cross the archive
/// ceiling.
pub fn open_bytes_for_host(
    bytes: &[u8],
    host_policy: Option<&ModulePolicy>,
    profile: Option<&str>,
) -> Result<LibPackage, String> {
    let package = open_bytes_for_consumer(bytes, ArchiveConsumer::Interpreter)?;
    package.check_host_admission(host_policy, profile)?;
    Ok(package)
}

fn validate_mobile_program(program: &CheckedProject) -> Result<(), String> {
    if program.functions.values().any(|f| f.dll.is_some()) {
        return Err("E_MOBILE_NATIVE: DLL imports are not allowed in mobile archives".into());
    }
    for res in &program.resolutions {
        if let crate::checker::Res::Builtin { name } = res {
            if name.starts_with("Ptr.") || name == "Sys.OsExit" {
                return Err(format!("E_MOBILE_NATIVE: {name} is not allowed in mobile archives"));
            }
        }
    }
    Ok(())
}

fn include_capabilities(program: &CheckedProject, required: &mut Vec<String>) {
    for name in program.required_capabilities() {
        if !required.iter().any(|item| item == name) {
            required.push(name.to_owned());
        }
    }
}

fn decode(bytes: &[u8], consumer: ArchiveConsumer) -> Result<LibPackage, String> {
    check_decoded_header(read_header(bytes)?, consumer)
}

/// Checked embedder admission shares the ordinary ABI, target and baked-policy
/// checks. The caller's package ceiling never replaces the baked policy.
#[doc(hidden)]
pub fn open_bytes_for_embed(
    bytes: &[u8],
    packages: &crate::driver::EmbedPackageCeiling,
) -> Result<LibPackage, String> {
    open_embed_archive_diagnostics(bytes, Some(packages)).map_err(EmbedArchiveOpenError::into_text)
}

/// Keep checked source diagnostics intact for an embedder with structured errors.
#[doc(hidden)]
#[derive(Debug)]
pub enum EmbedArchiveOpenError {
    Archive(String),
    Checked(Vec<Diagnostic>),
}

impl From<String> for EmbedArchiveOpenError {
    fn from(message: String) -> Self {
        Self::Archive(message)
    }
}

impl EmbedArchiveOpenError {
    fn into_text(self) -> String {
        match self {
            Self::Archive(message) => message,
            Self::Checked(diagnostics) => crate::source::render_diagnostics(&diagnostics),
        }
    }
}

/// Same interpreter archive admission, with diagnostics before string rendering.
#[doc(hidden)]
pub fn open_embed_archive_diagnostics(
    bytes: &[u8],
    packages: Option<&crate::driver::EmbedPackageCeiling>,
) -> Result<LibPackage, EmbedArchiveOpenError> {
    check_header_with_embed_policy(read_header(bytes)?, ArchiveConsumer::Interpreter, packages)
}

/// Exact ordinary archive checked from caller-owned bytes and the same host
/// package ceiling used by the Embed engine. The install kind is not mutable
/// by the embedding caller after the recheck.
#[doc(hidden)]
pub struct CheckedEmbedArchive {
    pub(crate) package: LibPackage,
    pub(crate) retain_policy: bool,
}

#[doc(hidden)]
pub fn open_embed_archive_for_install(
    bytes: &[u8],
    packages: Option<&crate::driver::EmbedPackageCeiling>,
    host_policy: Option<&ModulePolicy>,
    profile: Option<&str>,
) -> Result<CheckedEmbedArchive, EmbedArchiveOpenError> {
    let package = open_embed_archive_diagnostics(bytes, packages)?;
    if let Some(ceiling) = packages {
        ceiling.check(&package.program).map_err(EmbedArchiveOpenError::Checked)?;
    }
    package
        .check_host_admission(host_policy, profile)
        .map_err(EmbedArchiveOpenError::Archive)?;
    Ok(CheckedEmbedArchive { package, retain_policy: packages.is_some() })
}

fn check_decoded_header(header: LibHeader, consumer: ArchiveConsumer) -> Result<LibPackage, String> {
    check_header_with_embed_policy(header, consumer, None).map_err(EmbedArchiveOpenError::into_text)
}

fn check_header_with_embed_policy(
    header: LibHeader,
    consumer: ArchiveConsumer,
    packages: Option<&crate::driver::EmbedPackageCeiling>,
) -> Result<LibPackage, EmbedArchiveOpenError> {
    if header.abi != ABI_VERSION {
        return Err(format!(
            ".wanglib ABI {} is not supported by this runtime (expected ABI {}); rebuild it with `wang build-lib`",
            header.abi, ABI_VERSION
        ).into());
    }
    let target = ArchiveTarget::parse_tag(&header.target)?;
    consumer.check_current_host(target)?;
    let sources: Vec<(String, String)> = header.files.into_iter()
        .map(|file| (file.name, file.source)).collect();
    let mut links = HashMap::new();
    let mut alternate_from = HashMap::new();
    for link in header.links {
        let (from, spelling) = if packages.is_none() {
            let normalized = crate::driver::normalize_name(&link.from);
            let spelling = (normalized != link.from).then_some(link.from);
            (normalized, spelling)
        } else {
            // Restricted Embed retains the raw link and its existing ceiling.
            (link.from, None)
        };
        let key = (from, link.package);
        if let Some(previous) = links.get(&key) {
            // The writer records byte-identical repeated imports including
            // separate aliases. Do not collapse distinct source spellings.
            if alternate_from.get(&key) != spelling.as_ref() {
                return Err(format!(
                    "E_ARCHIVE_DUPLICATE: conflicting source spellings for `{}` in `{}`",
                    key.1, key.0
                ).into());
            }
            if previous != &link.to {
                return Err(format!(
                    "E_ARCHIVE_DUPLICATE: conflicting targets for `{}` in `{}`", key.1, key.0
                ).into());
            }
        } else {
            if let Some(raw) = spelling {
                alternate_from.insert(key.clone(), raw);
            }
            links.insert(key, link.to);
        }
    }
    let program = match packages {
        Some(packages) => crate::driver::build_sources_for_embed(&header.entry, &sources, &links, packages),
        None => build_archive_sources_with_links(&header.entry, &sources, &links),
    }.map_err(EmbedArchiveOpenError::Checked)?;
    if target.requires_mobile_checks() {
        validate_mobile_program(&program)?;
    }
    // Extra header capabilities are retained, but importing a package or
    // executing a typed intrinsic cannot be hidden by editing the header.
    let mut required = header.required;
    include_capabilities(&program, &mut required);
    let package = LibPackage {
        target: header.target,
        name: header.name,
        version: header.version,
        package_version: header.package_version,
        entry: header.entry,
        program,
        required,
        policy: header.policy,
    };
    package.check_capabilities(None, None)?;
    Ok(package)
}

/// Store the selected profile's effective permissions, not every profile in
/// the source project. Native-only prune flags do not turn an open VM into
/// a deny-all policy.
fn archive_policy(build: &Build) -> ModulePolicy {
    let Some(allowed) = &build.allowed_modules else {
        return ModulePolicy::default();
    };
    let mut policy = ModulePolicy {
        allow: allowed.iter().cloned().collect(),
        deny: build.pruned_modules.iter().cloned().collect(),
        ..ModulePolicy::default()
    };
    if policy.is_default() {
        // An explicitly empty profile rejects everything, whereas an absent
        // policy permits everything. Preserve that distinction in ABI 2.
        policy.profiles.insert("default".into(), Default::default());
    }
    policy
}

impl LibPackage {
    /// Prefer the source package release; older archives only recorded the producer.
    pub fn display_version(&self) -> &str {
        self.package_version.as_deref().unwrap_or(&self.version)
    }
    /// Ceiling carried by this image when the ordinary CLI or explicit Rust owner installs it.
    /// Open policy is not the same as an explicit empty allow set.
    #[doc(hidden)]
    pub fn runtime_capability_ceiling(&self) -> Option<BTreeSet<String>> {
        (!self.policy.is_default()).then(|| self.policy.effective_allow(None))
    }

    /// Validate that every required module is permitted by the active policy.
    /// A `host_policy` override replaces the archive-baked snapshot; `profile`
    /// selects a named `[modules.profiles]` entry. Returns the first disallowed
    /// capability with the offending module name and profile label.
    pub fn check_capabilities(
        &self,
        host_policy: Option<&ModulePolicy>,
        profile: Option<&str>,
    ) -> Result<(), String> {
        let policy = host_policy.unwrap_or(&self.policy);
        if policy.is_default() {
            return Ok(());
        }
        let allowed = policy.effective_allow(profile);
        let label = profile.unwrap_or("default");
        // Preserve additional declarations and check the same resolved uses as the VM.
        let declared = self.required.iter().map(String::as_str);
        for module in declared.chain(self.program.referenced_capabilities()) {
            if !allowed.contains(module) {
                return Err(format!(
                    "module {} not allowed by profile {}",
                    module, label
                ));
            }
        }
        Ok(())
    }

    /// Intersection of the host's active allow list and the archive's own
    /// ceiling. The host may narrow admission, but cannot grant a module the
    /// archive was not built with; an open archive (default policy) carries no
    /// ceiling, so only the host policy restricts it.
    pub fn host_admission_allowed(
        &self,
        host_policy: Option<&ModulePolicy>,
        profile: Option<&str>,
    ) -> Option<BTreeSet<String>> {
        let host = host_policy
            .filter(|p| !p.is_default())
            .map(|p| p.effective_allow(profile));
        let ceiling = self.runtime_capability_ceiling();
        match (host, ceiling) {
            (None, None) => None,
            (Some(h), None) => Some(h),
            (None, Some(c)) => Some(c),
            (Some(h), Some(c)) => Some(h.intersection(&c).cloned().collect()),
        }
    }

    /// Embedder/native-host admission: every required or referenced module must
    /// be permitted by both the host policy and the archive ceiling. A host
    /// policy narrower than the ceiling rejects; a host policy wider than the
    /// ceiling still cannot cross it. `None` host policy keeps the archive's
    /// own baked-policy/ceiling checks.
    pub fn check_host_admission(
        &self,
        host_policy: Option<&ModulePolicy>,
        profile: Option<&str>,
    ) -> Result<(), String> {
        let allowed = self.host_admission_allowed(host_policy, profile);
        let host_allow = host_policy
            .filter(|p| !p.is_default())
            .map(|p| p.effective_allow(profile));
        let ceiling = self.runtime_capability_ceiling();
        let label = profile.unwrap_or("default");
        let declared = self.required.iter().map(String::as_str);
        for module in declared.chain(self.program.referenced_capabilities()) {
            let Some(allowed) = &allowed else { continue };
            if allowed.contains(module) { continue }
            let denied_by_host = host_allow.as_ref().is_some_and(|h| !h.contains(module));
            let crosses_ceiling = ceiling.as_ref().is_some_and(|c| !c.contains(module));
            let reason = match (denied_by_host, crosses_ceiling) {
                (true, true) => format!("host policy and archive ceiling (profile {label})"),
                (true, false) => format!("host policy profile {label}"),
                (false, true) => format!("archive ceiling (profile {label})"),
                (false, false) => format!("policy profile {label}"),
            };
            return Err(format!("module {module} not allowed by {reason}"));
        }
        Ok(())
    }
}

fn read_header(bytes: &[u8]) -> Result<LibHeader, String> {
    if bytes.len() >= 8 && &bytes[..8] == b"WANGLIB\x02" {
        return Err(HYBRID_V2_SOURCE_HOST_UNSUPPORTED.to_string());
    }
    if bytes.len() < MAGIC.len() || &bytes[..MAGIC.len()] != MAGIC {
        return Err("not a Wang library (bad WANGLIB magic)".to_string());
    }
    let header: LibHeader = serde_json::from_slice(&bytes[MAGIC.len()..])
        .map_err(|e| format!("invalid .wanglib header: {}", e))?;
    if header.format != "wanglib/1" {
        return Err(format!("unsupported .wanglib format `{}`", header.format));
    }
    Ok(header)
}

fn module_names(build: &Build, root: &Path) -> Vec<String> {
    let mut names = vec![String::new(); build.program.modules.len()];
    let mut reserved = std::collections::HashSet::new();
    let mut external = Vec::new();
    // A package import may be checked before a local file under deps/pkgN/.
    // Reserve the whole folder first so relative imports stay together.
    for module in &build.program.modules {
        let path = module
            .source
            .path
            .canonicalize()
            .unwrap_or_else(|_| module.source.path.clone());
        if let Ok(relative) = path.strip_prefix(root) {
            let name = relative.to_string_lossy().replace('\\', "/");
            if !name.is_empty() && !name.starts_with("../") {
                // Archive keys are case-sensitive, including on Windows.
                if let Some((folder, _)) = name
                    .trim_start_matches("./")
                    .strip_prefix("deps/")
                    .and_then(|rest| rest.split_once('/'))
                {
                    reserved.insert(folder.to_owned());
                }
                names[module.id] = name;
                continue;
            }
        }
        external.push((module, path));
    }

    let mut dep_roots: HashMap<PathBuf, String> = HashMap::new();
    let mut next_dep = 0usize;
    for (module, path) in external {
        let package_root = module
            .package_root
            .canonicalize()
            .unwrap_or_else(|_| module.package_root.clone());
        let prefix = dep_roots.entry(package_root.clone()).or_insert_with(|| loop {
            let folder = format!("pkg{next_dep}");
            next_dep += 1;
            if !reserved.contains(&folder) {
                break format!("deps/{folder}");
            }
        });
        let relative = path
            .strip_prefix(&package_root)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .or_else(|| {
                path.file_name()
                    .map(|name| name.to_string_lossy().to_string())
            })
            .unwrap_or_else(|| format!("module{}", module.id));
        names[module.id] = format!("{}/{}", prefix, relative);
    }
    names
}

#[cfg(test)]
mod publication_tests {
    use super::*;

    struct Case(PathBuf);

    impl Case {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            for _ in 0..32 {
                let id = NEXT.fetch_add(1, Ordering::Relaxed);
                let dir = std::env::temp_dir().join(format!(
                    "wang-archive-publication-{}-{id}",
                    std::process::id()
                ));
                match fs::create_dir(&dir) {
                    Ok(()) => return Self(dir),
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(err) => panic!("fixture creation failed: {err}"),
                }
            }
            panic!("no free archive fixture directory");
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<_> = fs::read_dir(&self.0).unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        }
    }

    impl Drop for Case {
        fn drop(&mut self) {
            for name in ["artifact.wanglib", "artifact.wanglib.tmp", "artifact.pack.json", "main.wang"] {
                let _ = fs::remove_file(self.0.join(name));
            }
            let _ = fs::remove_dir(self.0.join("artifact.wanglib"));
            let _ = fs::remove_dir(&self.0);
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn typed_cold_publish_and_one_shot_hold_the_checked_program() {
        let case = Case::new();
        let entry = case.0.join("main.wang");
        let out = case.0.join("artifact.wanglib");
        let typed = r#"
async fn echo(n: int32) -> int32 { return n; }
fn main() {
    let pending: Task<int32> = Task.Launch(echo, 41);
    let result: int32 = await pending;
    Assert(result == 41);
}
"#;
        fs::write(&entry, typed).unwrap();
        let project = crate::manifest::Project::discover(&entry).unwrap();
        let pack = || pack_cli_server(&project, Some(&out), |_, _, _, _| Ok(b"{}".to_vec())).unwrap();
        pack();
        let bytes = fs::read(&out).unwrap();
        assert!(bytes.starts_with(b"WANGLIB\x02"));
        assert!(open(&out).is_err());
        assert!(ArchiveWatch::open_observed(&out).is_err());
        assert!(open_fresh_cli_archive(&out, Some("default"), None).is_err());
        let packet = open_fresh_cli_archive(&out, None, None).unwrap();
        fs::write(&entry, "fn main() { Assert(false); }").unwrap();
        pack();
        assert!(fs::read(&out).unwrap().starts_with(MAGIC));
        assert!(open(&out).is_ok());
        assert_eq!(crate::Vm::<crate::host::StdHost>::run_opened_cli_archive(packet, vec![]).unwrap(), 0);
    }

    #[test]
    fn typed_cold_public_open_reports_structured_errors_without_host_paths() {
        let case = Case::new();
        let path = case.0.join("artifact.wanglib");
        fs::write(&path, b"WANGLIB\x02{").unwrap();

        let typed = open_fresh_cli_archive_diagnostics(&path, None, None).err().unwrap();
        assert_eq!(typed.len(), 1);
        assert_eq!(typed[0].code.as_deref(), Some("E_ARCHIVE_TYPED_FORMAT"));
        let row: serde_json::Value = serde_json::from_str(&typed[0].json_line()).unwrap();
        assert!(row["file"].is_null());
        assert!(row["line"].is_null());
        assert!(!typed[0].message.contains(&*case.0.to_string_lossy()));

        let denied = open_fresh_cli_archive_diagnostics(&path, Some("other"), None).err().unwrap();
        assert_eq!(denied[0].code.as_deref(), Some("E_MODULE_DENIED"));
        assert!(denied[0].span.is_none());

        fs::write(&path, b"WANGLIB\x01{").unwrap();
        let ordinary = open_fresh_cli_archive_diagnostics(&path, None, None).err().unwrap();
        assert_eq!(ordinary.len(), 1);
        assert!(ordinary[0].code.is_none());
        assert_eq!(ordinary[0].message, open(&path).err().unwrap());
        assert_eq!(ordinary[0].message, open_fresh_cli_archive(&path, None, None).err().unwrap());
    }


    #[test]
    fn abi2_reopen_rechecks_and_refuses_typed_source_only_tasks() {
        const OPEN_CONTROL: &str = "fn main() { Io.Println(17); }";
        const TYPED: &str = r#"
async fn echo(n: int32) -> int32 { return n; }
fn main() {
    let pending: Task<int32> = Task.Launch(echo, -2147483648);
    let result: int32 = await pending;
    Io.Println(result);
}
"#;

        // Use the real, private codec on two intentionally authored test
        // inputs. The typed one is not a checked Build or published product:
        // the public pack route must already reject this source.
        let header = |source: &str, required: &[&str]| LibHeader {
            format: "wanglib/1".into(),
            abi: ABI_VERSION,
            name: "typed-reopen-fixture".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            package_version: Some("0.1.0".into()),
            entry: "entry.wang".into(),
            target: ArchiveTarget::Server.tag().into(),
            files: vec![LibFile { name: "entry.wang".into(), source: source.into() }],
            links: Vec::new(),
            required: required.iter().map(|name| (*name).to_owned()).collect(),
            policy: ModulePolicy::default(),
        };
        let control = Case::new();
        let file = control.0.join("artifact.wanglib");
        fs::write(&file, encode_header(&header(OPEN_CONTROL, &["Io"])).unwrap()).unwrap();
        let installed = open(&file).expect("ABI2 control must open through the real verifier");
        assert_eq!(installed.entry, "entry.wang");
        assert!(installed.program.main_key().is_some());

        let typed = Case::new();
        let file = typed.0.join("artifact.wanglib");
        fs::write(&file, encode_header(&header(TYPED, &["Io", "Task"])).unwrap()).unwrap();
        let error = open(&file).err().expect("an ABI2 opener must not admit a source-only task");
        assert!(
            error.contains("[E_TYPED_TASK_EXECUTOR] typed tasks require the checked one-shot source VM"),
            "{error}"
        );
        assert!(error.contains("entry.wang"), "{error}");
        assert_eq!(typed.names(), ["artifact.wanglib"]);
    }

    #[cfg(windows)]
    #[test]
    fn library_pair_excludes_another_publisher_and_keeps_the_primary_error() {
        let case = Case::new();
        let report = case.0.join("artifact.pack.json");
        for original in [None, Some(&b"old"[..])] {
            if let Some(old) = original {
                fs::write(&report, old).unwrap();
            }
            let error = sidecar::commit(&report, b"provisional", || {
                let other = sidecar::commit(&report, b"another", || panic!("stole the reservation"));
                assert!(other.unwrap_err().contains("cannot prepare"));
                Err("archive rename failed".into())
            }).unwrap_err();
            assert_eq!(error, "archive rename failed");
            match original {
                Some(old) => assert_eq!(fs::read(&report).unwrap(), old),
                None => assert!(!report.try_exists().unwrap()),
            }
        }
    }

    #[test]
    fn library_pair_bounds_both_reports_before_backup_or_creation() {
        use std::io::Read;

        const OVERSIZED: usize = 16 * 1024 * 1024 + 1;
        let case = Case::new();
        let out = case.0.join("artifact.wanglib");
        let report = out.with_extension("pack.json");
        fs::write(&out, b"old archive").unwrap();

        let err = publish_archive(&out, b"next", Some(&vec![0; OVERSIZED])).unwrap_err();
        assert!(err.contains("new pack report exceeds 16 MiB"), "{err}");
        assert!(err.contains("artifact.pack.json"));
        assert_eq!(fs::read(&out).unwrap(), b"old archive");
        assert_eq!(case.names(), ["artifact.wanglib"]);

        // Extend by length, without writing or reading a large report buffer.
        let mut old = File::create_new(&report).unwrap();
        old.write_all(b"old").unwrap();
        old.set_len(OVERSIZED as u64).unwrap();
        drop(old);
        let err = publish_archive(&out, b"next", Some(b"new")).unwrap_err();
        assert!(err.contains("existing pack report exceeds 16 MiB"), "{err}");
        assert!(err.contains("artifact.pack.json"));
        assert_eq!(fs::read(&out).unwrap(), b"old archive");
        assert_eq!(fs::metadata(&report).unwrap().len(), OVERSIZED as u64);
        let mut prefix = [0; 3];
        File::open(&report).unwrap().read_exact(&mut prefix).unwrap();
        assert_eq!(&prefix, b"old");
        assert_eq!(case.names(), ["artifact.pack.json", "artifact.wanglib"]);
    }

    #[test]
    fn successful_replace_preserves_an_existing_legacy_sibling() {
        let case = Case::new();
        let out = case.0.join("artifact.wanglib");
        let sibling = out.with_extension("wanglib.tmp");
        fs::write(&out, b"old").unwrap();
        fs::write(&sibling, b"unrelated").unwrap();
        publish_archive(&out, b"complete new archive", None).unwrap();
        assert_eq!(fs::read(out).unwrap(), b"complete new archive");
        assert_eq!(fs::read(sibling).unwrap(), b"unrelated");
        assert_eq!(case.names(), ["artifact.wanglib", "artifact.wanglib.tmp"]);
    }

    #[test]
    fn failed_replace_removes_only_its_own_staging() {
        let case = Case::new();
        let out = case.0.join("artifact.wanglib");
        let sibling = out.with_extension("wanglib.tmp");
        fs::create_dir(&out).unwrap();
        fs::write(&sibling, b"unrelated").unwrap();
        assert!(publish_archive(&out, b"complete archive", None).unwrap_err().contains("cannot replace"));
        assert!(out.is_dir());
        assert_eq!(fs::read(sibling).unwrap(), b"unrelated");
        assert_eq!(case.names(), ["artifact.wanglib", "artifact.wanglib.tmp"]);
    }

    #[test]
    fn concurrent_publishers_leave_one_complete_image() {
        let case = Case::new();
        let out = case.0.join("artifact.wanglib");
        let ready = std::sync::Barrier::new(12);
        std::thread::scope(|threads| {
            for id in 0..12u8 {
                let out = &out;
                let ready = &ready;
                threads.spawn(move || {
                    let bytes = vec![id; 1024 * 256 + usize::from(id)];
                    ready.wait();
                    publish_archive(out, &bytes, None).unwrap();
                });
            }
        });
        let got = fs::read(&out).unwrap();
        assert!(got[0] < 12);
        assert_eq!(got, vec![got[0]; 1024 * 256 + usize::from(got[0])]);
        assert_eq!(case.names(), ["artifact.wanglib"]);
    }
}

#[cfg(test)]
mod format_dispatch_tests {
    use super::*;

    #[test]
    fn hybrid_v2_is_dispatched_before_the_v1_json_parser() {
        let Err(error) = open_bytes_for_consumer(
            b"WANGLIB\x02binary-hybrid-payload",
            ArchiveConsumer::NativePlugin,
        ) else {
            panic!("hybrid v2 must not enter the v1 source archive parser");
        };

        assert!(error.contains("invalid wanglib/2 image"), "{error}");
    }
}
