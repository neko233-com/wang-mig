//! Process-owned portable C runtime objects for one native musl test suite.
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Permissions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use sha2::{Digest, Sha256};
use target_lexicon::Triple;

use crate::{hosted_runtime_source, hosted_runtime_types, runtime_c_flags, HOSTED_C_OPTIONS};

#[derive(Default)]
pub(super) struct Session(OnceLock<Option<Prepared>>);

impl Session {
    pub(super) fn objects(&self, target: &Triple) -> Option<(&Path, &Path)> {
        if target != &Triple::host() { return None; }
        let prepared = self.0.get_or_init(|| Prepared::new(target).ok()).as_ref()?;
        if !prepared.compiler.is_current() || &prepared.target != target {
            return None;
        }
        Some((&prepared.runtime, &prepared.types))
    }
}

struct Prepared {
    _stage: Stage,
    compiler: Compiler,
    target: Triple,
    runtime: PathBuf,
    types: PathBuf,
}

impl Prepared {
    fn new(target: &Triple) -> io::Result<Self> {
        let compiler = Compiler::capture()?;
        let stage = Stage::reserve()?;
        let runtime = compiler.compile(
            &stage.0.join("base"), target, &hosted_runtime_source(target),
        )?;
        let types = compiler.compile(&stage.0.join("types"), target, &hosted_runtime_types())?;
        if !compiler.is_current() { return Err(unavailable("compiler changed during preparation")); }
        Ok(Self { _stage: stage, compiler, target: target.clone(), runtime, types })
    }
}

struct Compiler {
    command: PathBuf,
    environment: Vec<(OsString, OsString)>,
    inputs: [Tool; 3],
}

impl Compiler {
    fn capture() -> io::Result<Self> {
        let mut environment: Vec<_> = env::vars_os().collect();
        environment.sort_unstable();
        if environment.iter().any(|(name, value)| name == "CC" && value != "cc") {
            return Err(unavailable("explicit CC override"));
        }
        let path = environment.iter().find(|(name, _)| name == "PATH")
            .map(|(_, value)| value.as_os_str()).ok_or_else(|| unavailable("missing PATH"))?;
        // Do not select the shared path for arbitrary wrappers. Prefer the
        // existing per-file compilation whenever the compiler isn't a native
        // GCC targeting the same x86_64 musl environment.
        let cc = Tool::open(OsString::from("cc"), path)?;
        let command = cc.path.clone();
        let query = |arg: &str| output(gcc(&command, &environment).arg(arg));
        let target = query("-dumpmachine")?;
        if !target.starts_with("x86_64-") || !target.ends_with("-musl") {
            return Err(unavailable("C compiler does not target x86_64 musl"));
        }
        let cc1 = Tool::open(query("-print-prog-name=cc1")?.into(), path)?;
        let assembler = Tool::open(query("-print-prog-name=as")?.into(), path)?;
        Ok(Self { command, environment, inputs: [cc, cc1, assembler] })
    }

    fn is_current(&self) -> bool {
        // Workers share this exact invocation domain. Do not accept a warm
        // object after an observable compiler/tool or environment replacement.
        let mut current: Vec<_> = env::vars_os().collect();
        current.sort_unstable();
        if current != self.environment { return false; }
        let Some(path) = current.iter().find(|(name, _)| name == "PATH")
            .map(|(_, value)| value.as_os_str()) else { return false };
        self.inputs.iter().all(|tool| tool.is_current(path))
    }

    fn compile(&self, directory: &Path, target: &Triple, source: &str) -> io::Result<PathBuf> {
        fs::create_dir(directory)?;
        let c = directory.join("runtime.c");
        let preprocessed = directory.join("runtime.i");
        let object = directory.join("runtime.o");
        fs::write(&c, source)?;
        let mut arguments = gcc(&self.command, &self.environment);
        arguments.args(HOSTED_C_OPTIONS).args(runtime_c_flags(target));
        output(arguments.arg("-E").arg(&c).arg("-o").arg(&preprocessed))?;

        // The preprocessed input is the exact C source plus the compiler's
        // actual transitive headers, predefined macros and compile env.
        let mut hash = Sha256::new();
        let mut field = |bytes: &[u8]| {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        };
        field(b"wang-musl-test-runtime-v1");
        field(target.to_string().as_bytes());
        for input in &self.inputs { field(&input.digest); }
        for flag in HOSTED_C_OPTIONS.iter().chain(runtime_c_flags(target)) { field(flag.as_bytes()); }
        field(&file_digest(&preprocessed, 64 * 1024 * 1024)?);
        let identity = hash.finalize();

        let mut arguments = gcc(&self.command, &self.environment);
        arguments.args(HOSTED_C_OPTIONS).args(runtime_c_flags(target));
        output(arguments.args(["-x", "cpp-output", "-c"]).arg(&preprocessed).arg("-o").arg(&object))?;
        validate_object(&object)?;
        fs::set_permissions(&object, Permissions::from_mode(0o400))?;
        if env::var_os("WANG_AOT_TIMING").is_some() {
            eprintln!("[timing] shared musl runtime codegen {:x}", identity);
        }
        Ok(object)
    }
}

fn gcc(program: &Path, environment: &[(OsString, OsString)]) -> Command {
    let mut command = Command::new(program);
    command.env_clear().envs(environment.iter().map(|(name, value)| (name, value)));
    command
}

fn output(command: &mut Command) -> io::Result<String> {
    let result = command.output()?;
    if !result.status.success() {
        return Err(unavailable("cannot prepare shared C runtime"));
    }
    String::from_utf8(result.stdout)
        .map(|text| text.trim().to_owned())
        .map_err(|_| unavailable("invalid compiler output"))
}

fn resolve(name: &OsStr, path: &OsStr) -> io::Result<PathBuf> {
    let file = Path::new(name);
    if file.is_absolute() { return Ok(file.to_owned()); }
    if file.components().count() != 1 {
        return Err(unavailable("relative toolchain location"));
    }
    for directory in env::split_paths(path) {
        let candidate = directory.join(file);
        if fs::metadata(&candidate).is_ok_and(|meta| meta.is_file() && meta.mode() & 0o111 != 0) {
            if !candidate.is_absolute() { return Err(unavailable("relative PATH resolution")); }
            return Ok(candidate);
        }
    }
    Err(unavailable("cannot resolve C toolchain"))
}

struct Tool {
    name: OsString,
    path: PathBuf,
    stamp: Stamp,
    digest: [u8; 32],
}

#[derive(PartialEq, Eq)]
struct Stamp(u64, u64, u64, i64, i64, i64, i64);

impl From<fs::Metadata> for Stamp {
    fn from(meta: fs::Metadata) -> Self {
        Self(meta.dev(), meta.ino(), meta.len(), meta.mtime(), meta.mtime_nsec(), meta.ctime(), meta.ctime_nsec())
    }
}

impl Tool {
    fn open(name: OsString, search: &OsStr) -> io::Result<Self> {
        let path = resolve(&name, search)?;
        let mut file = File::open(&path)?;
        let stamp = Stamp::from(file.metadata()?);
        let mut magic = [0; 4];
        file.read_exact(&mut magic)?;
        if &magic != b"\x7fELF" { return Err(unavailable("toolchain wrapper rather than native ELF")); }
        let digest = file_digest(&path, 256 * 1024 * 1024)?;
        let tool = Self { name, path, stamp, digest };
        if !tool.is_current(search) { return Err(unavailable("compiler changed while hashing")); }
        Ok(tool)
    }

    fn is_current(&self, search: &OsStr) -> bool {
        resolve(&self.name, search).is_ok_and(|path| path == self.path)
            && fs::metadata(&self.path).is_ok_and(|meta| Stamp::from(meta) == self.stamp)
    }
}

fn file_digest(path: &Path, limit: u64) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?.take(limit + 1);
    let mut hash = Sha256::new();
    let count = io::copy(&mut file, &mut hash)?;
    if count == 0 || count > limit { return Err(unavailable("empty or oversized toolchain input")); }
    Ok(hash.finalize().into())
}

fn validate_object(path: &Path) -> io::Result<()> {
    let mut file = File::open(path)?;
    let mut header = [0u8; 64];
    file.read_exact(&mut header)?;
    let len = file.metadata()?.len();
    let section_offset = u64::from_le_bytes(header[40..48].try_into().unwrap());
    if &header[..7] != b"\x7fELF\x02\x01\x01" || header[16..20] != [1, 0, 62, 0]
        || len > 8 * 1024 * 1024 || !(64..len).contains(&section_offset)
    {
        return Err(unavailable("invalid shared ELF relocatable object"));
    }
    Ok(())
}

fn unavailable(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, reason)
}

struct Stage(PathBuf);

impl Stage {
    fn reserve() -> io::Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        // Use the local sticky temp root rather than following a
        // project-supplied TMPDIR. A fresh mode-0700 directory owns its files.
        let root = Path::new("/tmp");
        let info = fs::symlink_metadata(root)?;
        if !info.is_dir() || info.mode() & 0o1000 == 0 {
            return Err(unavailable("missing sticky /tmp"));
        }
        for _ in 0..16 {
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = root.join(format!("wang-musl-runtime-{}-{sequence}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(unavailable("no private C runtime stage"))
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        for domain in ["base", "types"] {
            let child = self.0.join(domain);
            for name in ["runtime.c", "runtime.i", "runtime.o"] {
                let _ = fs::remove_file(child.join(name));
            }
            let _ = fs::remove_dir(child);
        }
        let _ = fs::remove_dir(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn shared_musl_stage_matches_the_cold_static_executable_across_workers() {
        if Compiler::capture().is_err() {
            eprintln!("default native musl GCC unavailable; shared-runtime test not applicable");
            return;
        }
        let test_paths = Stage::reserve().unwrap();
        let reference = test_paths.0.join("legacy");
        let build = crate::tests::in_memory_build(
            "@Test fn match_hosted() { Assert(1 + 2 == 3); }",
        );
        let cold = crate::build_selected_tests(&build, &reference, None).unwrap();
        let session = crate::NativeTestRuntime::default();
        let two = thread::scope(|threads| {
            let jobs: Vec<_> = (1..=2).map(|i| {
                let base = &test_paths.0;
                let build = &build;
                let session = &session;
                threads.spawn(move || {
                    let directory = base.join(format!("warm-{i}"));
                    let executable = crate::build_selected_tests_with_runtime(
                        build, &directory, None, session,
                    ).unwrap();
                    assert!(!directory.join(".wang-aot").exists());
                    executable
                })
            }).collect();
            jobs.into_iter().map(|job| job.join().unwrap()).collect::<Vec<_>>()
        });
        let prepared = session.musl.0.get().unwrap().as_ref().unwrap();
        assert!(prepared.runtime.exists() && prepared.types.exists());
        let reference_output = Command::new(&cold).output().unwrap();
        assert!(reference_output.status.success());
        let cold = fs::read(cold).unwrap();
        assert_eq!(&cold[..7], b"\x7fELF\x02\x01\x01");
        let program_offset = u64::from_le_bytes(cold[32..40].try_into().unwrap()) as usize;
        let entry_size = u16::from_le_bytes(cold[54..56].try_into().unwrap()) as usize;
        let entry_count = u16::from_le_bytes(cold[56..58].try_into().unwrap()) as usize;
        for index in 0..entry_count {
            let start = program_offset + index * entry_size;
            let kind = u32::from_le_bytes(cold[start..start + 4].try_into().unwrap());
            assert_ne!(kind, 3, "static ELF requested a dynamic interpreter");
        }
        for executable in two {
            assert_eq!(fs::read(&executable).unwrap(), cold, "static executable bytes changed");
            let output = Command::new(executable).output().unwrap();
            assert!(output.status.success());
            assert_eq!(output.stdout, reference_output.stdout);
            assert_eq!(output.stderr, reference_output.stderr);
        }
        for name in ["legacy", "warm-1", "warm-2"] {
            fs::remove_dir_all(test_paths.0.join(name)).unwrap();
        }
        let private = prepared._stage.0.clone();
        drop(session);
        assert!(!private.exists(), "native test session leaked runtime files");
    }
}
