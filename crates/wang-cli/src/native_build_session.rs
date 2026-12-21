//! Bounded same-process frontend reuse into the ordinary Win64 self-linker.
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;
use sha2::{Digest, Sha256};
use wang_core::driver::{Build, SourceWatchSession};
use wang_core::project::LocalWorkspaceRoot;
use wang_core::wanglib::{publish_native_session_report, NativeSessionPeCommit, NativeSessionReportError};

use crate::inspect::check_session::{bounded_source_diagnostics, serve_build_frames, Frame};

const FORMAT: &str = "wang-native-build/1";
const PACK: &str = "wang.pack.json";

#[derive(Clone, Copy)]
struct Failure {
    code: &'static str,
    message: &'static str,
}

const OPTIONS: Failure = Failure { code: "E_NATIVE_BUILD_SESSION_OPTIONS",
    message: "use native Win64 server defaults, --no-plugins, and a new direct-child --out" };
const INPUT: Failure = Failure { code: "E_NATIVE_BUILD_SESSION_INPUT",
    message: "the selected package, identity, or profile is not admitted" };
const HOOKS: Failure = Failure { code: "E_NATIVE_BUILD_SESSION_HOOKS",
    message: "build sessions do not admit configured lifecycle hooks" };
const CHECK: Failure = Failure { code: "E_NATIVE_BUILD_SESSION_CHECK",
    message: "the current local source did not pass checking" };
const OUTPUT: Failure = Failure { code: "E_NATIVE_BUILD_SESSION_OUTPUT",
    message: "the output directory or its owned files could not be admitted" };
const LINK: Failure = Failure { code: "E_NATIVE_BUILD_SESSION_LINK",
    message: "staged Win64 self-link or pack metadata failed" };
const PUBLISH: Failure = Failure { code: "E_NATIVE_BUILD_SESSION_PUBLISH",
    message: "publication may be partial; start a new session with a new output directory" };
const CLEANUP: Failure = Failure { code: "E_NATIVE_BUILD_SESSION_CLEANUP",
    message: "a private stage could not be removed; inspect it before starting a new session" };

struct Session {
    request_path: PathBuf,
    root: LocalWorkspaceRoot,
    leaf: PathBuf,
    profile: Option<String>,
    checker: SourceWatchSession,
    last_success: Option<Build>,
    stem: Option<String>,
    output_created: bool,
    stage_attempts: u8,
    published: Option<Pair>,
    blocked: bool,
}

struct Evidence {
    reused: bool,
    image: String,
    manifest: String,
    published: Pair,
}

#[derive(PartialEq, Eq, Clone)]
struct Pair {
    image: String,
    manifest: String,
}

pub(super) fn default_self_link() -> bool {
    wang_aot::native_object_cache_supported(false, None)
        && std::env::var_os("WANG_AOT_RELOC").is_none()
        && std::env::var_os("WANG_AOT_TIMING").is_none()
}

pub(super) fn plain_metadata(path: &Path) -> io::Result<Option<Metadata>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if metadata.file_type().is_symlink() {
        return Err(io::Error::other("redirected output"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("redirected output"));
        }
    }
    Ok(Some(metadata))
}

pub(super) fn require_pack_report_slot(pack: &Path) -> Result<(), String> {
    match plain_metadata(pack) {
        Ok(None) => Ok(()),
        Ok(Some(meta)) if meta.is_file() => Ok(()),
        Ok(Some(_)) => Err(format!(
            "E_NATIVE_OUTPUT_SLOT: pack report is not a regular file: {}", pack.display(),
        )),
        Err(error) => Err(format!(
            "E_NATIVE_OUTPUT_SLOT: cannot inspect pack report {}: {error}", pack.display(),
        )),
    }
}

// Check placement before invoking the closure that opens the real cache
// and enters the build lifecycle. A valid slot is not an output reservation.
pub(super) fn with_incremental_report_slot(
    project_root: &Path,
    out: Option<&Path>,
    start: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let dir = out.map(Path::to_path_buf).unwrap_or_else(|| project_root.join("build"));
    require_pack_report_slot(&dir.join(PACK))?;
    start()
}

pub(super) fn ordinary_stem(name: &str) -> bool {
    if name.is_empty() || name.len() > 64
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return false;
    }
    let upper = name.to_ascii_uppercase();
    let bytes = upper.as_bytes();
    !matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !(bytes.len() == 4 && bytes[3].is_ascii_digit()
            && (bytes.starts_with(b"COM") || bytes.starts_with(b"LPT")))
}

fn digest_file(path: &Path) -> io::Result<String> {
    if !plain_metadata(path)?.is_some_and(|entry| entry.is_file()) {
        return Err(io::Error::other("not an ordinary staged file"));
    }
    digest_reader(&mut fs::File::open(path)?)
}

fn digest_reader(file: &mut fs::File) -> io::Result<String> {
    let mut hash = Sha256::new();
    let mut bytes = [0; 16 * 1024];
    loop {
        let n = file.read(&mut bytes)?;
        if n == 0 { return Ok(format!("{:x}", hash.finalize())); }
        hash.update(&bytes[..n]);
    }
}

#[derive(PartialEq, Eq)]
struct ImageWitness {
    digest: String,
    #[cfg(windows)]
    identity: (u32, u32, u32),
}

fn observe_image(path: &Path) -> io::Result<Option<ImageWitness>> {
    let Some(metadata) = plain_metadata(path)? else { return Ok(None) };
    if !metadata.is_file() {
        return Err(io::Error::other("non-file native publication slot"));
    }
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
        };
        options.share_mode(FILE_SHARE_DELETE | FILE_SHARE_READ).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut file = options.open(path)?;
    #[cfg(windows)]
    let identity = {
        use std::os::windows::fs::MetadataExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        let actual = file.metadata()?;
        if !actual.is_file() || actual.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("redirected native publication slot"));
        }
        let mut id = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: this live observed file and output structure have matching Win32 types.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut id) } == 0 {
            return Err(io::Error::last_os_error());
        }
        (id.dwVolumeSerialNumber, id.nFileIndexHigh, id.nFileIndexLow)
    };
    Ok(Some(ImageWitness {
        digest: digest_reader(&mut file)?,
        #[cfg(windows)]
        identity,
    }))
}

impl Pair {
    fn capture(dir: &Path, image: &str) -> io::Result<Self> {
        Ok(Self { image: digest_file(&dir.join(image))?, manifest: digest_file(&dir.join(PACK))? })
    }
}

/// A stage is created atomically by this attempt. Cleanup names the files the
/// in-tree linker and pack writer were asked to produce: executable, object,
/// hybrid `.whm` sidecar and manifest.
struct Stage {
    path: PathBuf,
    image: PathBuf,
    object: PathBuf,
    manifest: PathBuf,
    whm: PathBuf,
    cleanup_attempted: bool,
}

impl Stage {
    fn create(output: &Path, stem: &str, attempt: u8) -> io::Result<Self> {
        for index in 0..16 {
            let path = output.join(format!(".wang-rebuild-stage-{attempt:02}-{index:02}"));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self {
                    image: path.join(format!("{stem}.exe")), object: path.join(format!("{stem}.obj")),
                    manifest: path.join(PACK), whm: path.join(format!("{stem}.whm")), path,
                    cleanup_attempted: false,
                }),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::other("no private rebuild stage available"))
    }

    fn cleanup(&mut self) -> io::Result<()> {
        self.cleanup_attempted = true;
        if !plain_metadata(&self.path)?.is_some_and(|entry| entry.is_dir()) {
            return Err(io::Error::other("missing private rebuild stage"));
        }
        for file in [&self.image, &self.object, &self.manifest, &self.whm] {
            if let Some(entry) = plain_metadata(file)? {
                if !entry.is_file() { return Err(io::Error::other("unexpected rebuild stage entry")); }
                fs::remove_file(file)?;
            }
        }
        fs::remove_dir(&self.path)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        // Panic/early-return backstop; normal invocations classify cleanup.
        if !self.cleanup_attempted { let _ = self.cleanup(); }
    }
}

impl Session {
    fn start(path: &Path, leaf: Option<&Path>, profile: Option<&str>) -> Result<Self, Failure> {
        if !default_self_link() { return Err(OPTIONS); }
        let root = LocalWorkspaceRoot::open(path).map_err(|_| INPUT)?;
        let leaf = leaf.ok_or(OPTIONS)?;
        let output = root.admit_direct_child(leaf).map_err(|_| OUTPUT)?;
        if plain_metadata(&output).map_err(|_| OUTPUT)?.is_some() { return Err(OUTPUT); }
        Ok(Self {
            request_path: path.to_owned(), root, leaf: leaf.to_owned(), profile: profile.map(str::to_owned),
            checker: SourceWatchSession::local_only(), last_success: None, stem: None,
            output_created: false, stage_attempts: 0, published: None, blocked: false,
        })
    }

    fn current_root(&self) -> Result<LocalWorkspaceRoot, Failure> {
        let root = LocalWorkspaceRoot::open(&self.request_path).map_err(|_| INPUT)?;
        if root.path() != self.root.path() { return Err(INPUT); }
        Ok(root)
    }

    fn output_path(&self) -> Result<PathBuf, Failure> {
        self.current_root()?.admit_direct_child(&self.leaf).map_err(|_| OUTPUT)
    }

    fn verify_output(&self, dir: &Path, image: &str, stage: Option<&Stage>) -> Result<(), Failure> {
        let metadata = plain_metadata(dir).map_err(|_| OUTPUT)?;
        if !self.output_created {
            return if metadata.is_none() { Ok(()) } else { Err(OUTPUT) };
        }
        if !metadata.is_some_and(|entry| entry.is_dir()) { return Err(OUTPUT); }
        let found: BTreeSet<OsString> = fs::read_dir(dir).map_err(|_| OUTPUT)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<_>>().map_err(|_| OUTPUT)?;
        let mut expected = BTreeSet::new();
        if let Some(original) = &self.published {
            expected.insert(OsString::from(image));
            expected.insert(OsString::from(PACK));
            if &Pair::capture(dir, image).map_err(|_| OUTPUT)? != original {
                return Err(OUTPUT);
            }
        }
        if let Some(stage) = stage {
            if !plain_metadata(&stage.path).map_err(|_| OUTPUT)?.is_some_and(|entry| entry.is_dir()) {
                return Err(OUTPUT);
            }
            expected.insert(stage.path.file_name().ok_or(OUTPUT)?.to_os_string());
        }
        if expected != found { return Err(OUTPUT); }
        Ok(())
    }

    fn staged_link(
        &mut self, build: &Build, stage: &mut Stage, output: &Path, image: &str,
    ) -> Result<Pair, Failure> {
        if !default_self_link() { return Err(OPTIONS); }
        let product = wang_aot::build_staged_win64_console(build, &stage.path).map_err(|_| LINK)?;
        if product.executable != stage.image || product.object != stage.object || product.pe_runtime.is_none() {
            return Err(LINK);
        }
        let retention = super::retention::describe(build, &product, false).map_err(|_| LINK)?;
        let manifest = super::pack_manifest(build, "server", "bin-aot", Some(retention)).map_err(|_| LINK)?;
        fs::write(&stage.manifest, &manifest).map_err(|_| LINK)?;
        let expected = Pair::capture(&stage.path, image).map_err(|_| LINK)?;
        if expected.manifest != format!("{:x}", Sha256::digest(&manifest)) { return Err(LINK); }

        if self.output_path()?.as_path() != output { return Err(OUTPUT); }
        self.verify_output(output, image, Some(stage))?;
        let image_slot = output.join(image);
        let prior_image = observe_image(&image_slot).map_err(|_| OUTPUT)?;
        let staged_image = observe_image(&stage.image).map_err(|_| OUTPUT)?;
        if prior_image.as_ref().map(|prior| prior.digest.as_str())
            != self.published.as_ref().map(|prior| prior.image.as_str())
            || staged_image.as_ref().map(|staged| staged.digest.as_str()) != Some(expected.image.as_str())
        {
            return Err(OUTPUT);
        }

        let still_owns_pe_pair = || {
            self.output_path().is_ok_and(|path| path.as_path() == output)
                && observe_image(&image_slot).is_ok_and(|observed| observed == prior_image)
                && observe_image(&stage.image).is_ok_and(|observed| observed == staged_image)
        };
        let result = publish_native_session_report(
            &output.join(PACK),
            &manifest,
            self.published.as_ref().map(|prior| prior.manifest.as_str()),
            || if still_owns_pe_pair() { Ok(()) } else { Err("native PE inputs changed".into()) },
            || {
                if !still_owns_pe_pair() {
                    return NativeSessionPeCommit::Unknown("native PE inputs changed after report reservation".into());
                }
                // Same-volume private sibling; this PE rename is the only
                // commit. Even an error does not authorize a rollback without
                // seeing the same two PE identities and bytes afterwards.
                match fs::rename(&stage.image, &image_slot) {
                    Ok(()) => NativeSessionPeCommit::Committed,
                    Err(error) if still_owns_pe_pair() => NativeSessionPeCommit::NotCommitted(error.to_string()),
                    Err(error) => NativeSessionPeCommit::Unknown(error.to_string()),
                }
            },
        );
        match result {
            Err(NativeSessionReportError::Refused(_)) => {
                self.blocked = true;
                return Err(PUBLISH);
            }
            Err(NativeSessionReportError::Indeterminate(_)) => {
                self.blocked = true;
                // Do not assume paths are still owned after identity loss.
                stage.cleanup_attempted = true;
                return Err(PUBLISH);
            }
            Ok(()) => {}
        }
        if !Pair::capture(output, image).is_ok_and(|actual| actual == expected) {
            self.blocked = true;
            stage.cleanup_attempted = true;
            return Err(PUBLISH);
        }
        Ok(expected)
    }

    #[cfg(test)]
    fn rebuild(&mut self) -> Result<Evidence, Failure> {
        self.rebuild_with_diagnostics(&mut None)
    }

    fn rebuild_with_diagnostics(
        &mut self, source_diagnostics: &mut Option<serde_json::Value>,
    ) -> Result<Evidence, Failure> {
        if self.blocked { return Err(PUBLISH); }
        if !default_self_link() { return Err(OPTIONS); }
        let root = self.current_root()?;
        let project = root.discover_explicit_package().map_err(|_| INPUT)?;
        if project.manifest.build.as_ref().is_some_and(|build| {
            build.before.is_some() || build.after.is_some() || build.on_fail.is_some()
        }) {
            return Err(HOOKS);
        }
        project.validate_profile(self.profile.as_deref()).map_err(|_| INPUT)?;
        let stem = project.name();
        if !ordinary_stem(stem) || self.stem.as_deref().is_some_and(|prior| prior != stem) {
            return Err(INPUT);
        }
        self.stem.get_or_insert_with(|| stem.to_owned());
        let build = self.checker.build_workspace_member(&root, &project, self.profile.as_deref())
            .map_err(|errors| {
                *source_diagnostics = Some(bounded_source_diagnostics(root.path(), errors));
                CHECK
            })?;
        if build.root.as_path() != root.path() || build.name.as_str() != stem { return Err(INPUT); }
        let reused = self.last_success.as_ref().is_some_and(|previous| {
            Arc::ptr_eq(&previous.program, &build.program)
        });

        // Nothing above has a write path. In particular, a type refusal does
        // not allocate a stage, open the output files or reach the linker.
        let output = self.output_path()?;
        let image = format!("{stem}.exe");
        self.verify_output(&output, &image, None)?;
        if !self.output_created {
            fs::create_dir(&output).map_err(|_| OUTPUT)?;
            self.output_created = true;
        }
        self.stage_attempts = self.stage_attempts.checked_add(1).ok_or(OUTPUT)?;
        let mut stage = Stage::create(&output, stem, self.stage_attempts).map_err(|_| OUTPUT)?;
        let result = self.staged_link(&build, &mut stage, &output, &image);
        if !stage.cleanup_attempted && stage.cleanup().is_err() {
            self.blocked = true;
            return match result {
                Err(error) if error.code == PUBLISH.code => Err(error),
                _ => Err(CLEANUP),
            };
        }
        let published = result?;
        self.published = Some(published.clone());
        self.last_success = Some(build);
        let leaf = self.leaf.to_str().expect("only ordinary UTF-8 child admitted");
        Ok(Evidence { reused, image: format!("{leaf}/{image}"), manifest: format!("{leaf}/{PACK}"), published })
    }
}

fn frame(result: Result<Evidence, Failure>, source_diagnostics: Option<serde_json::Value>) -> Frame {
    let (ok, mut doc) = match result {
        Ok(evidence) => (true, json!({"format":FORMAT,"ok":true,"checked_reused":evidence.reused,
            "executable":evidence.image,"manifest":evidence.manifest,"pe_sha256":evidence.published.image,
            "manifest_sha256":evidence.published.manifest,"diagnostics":[]})),
        Err(error) => (false, json!({"format":FORMAT,"ok":false,"checked_reused":null,
            "executable":null,"manifest":null,"pe_sha256":null,"manifest_sha256":null,
            "diagnostics":[{"code":error.code,"message":error.message}]})),
    };
    if let Some(details) = source_diagnostics {
        doc["source_diagnostics"] = details;
    }
    Frame { ok, doc, log: None }
}

fn serve(session: &mut Session, reader: impl BufRead, output: impl Write) -> io::Result<i32> {
    serve_build_frames(reader, output, |_, _| {
        let mut details = None;
        let result = session.rebuild_with_diagnostics(&mut details);
        frame(result, details)
    })
}

fn startup_failure(error: Failure) -> i32 {
    println!("{}", frame(Err(error), None).doc);
    2
}

pub(crate) fn unsupported() -> i32 { startup_failure(OPTIONS) }

pub(crate) fn run(path: &Path, out: Option<&Path>, profile: Option<&str>) -> i32 {
    let mut session = match Session::start(path, out, profile) {
        Ok(session) => session,
        Err(error) => return startup_failure(error),
    };
    match serve(&mut session, io::stdin().lock(), io::stdout().lock()) {
        Ok(status) => status,
        Err(_) => {
            eprintln!("native build session I/O failed");
            2
        }
    }
}

#[cfg(all(test, windows, target_arch = "x86_64", target_env = "msvc"))]
mod tests;
