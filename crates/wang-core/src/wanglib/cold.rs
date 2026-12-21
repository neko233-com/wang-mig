//! Dedicated one-shot server CLI. Framing selects a verifier, never a grant.
//! These unsigned bytes identify no publisher. They can restrict, but never
//! extend, the stock executor's own capability set.
use super::*;
use crate::{
    host::StdHost,
    manifest::{ModulePolicy, Project},
    source::Diagnostic,
    Vm,
};
use std::io::Read;

const COLD: &[u8; 8] = b"WANGLIB\x02";
const FORMAT: &str = "wanglib/2";
const LIMIT: usize = 1024 * 1024;

fn ceiling() -> BTreeSet<String> {
    ["Assert", "Io", "Task"].into_iter().map(String::from).collect()
}

fn capabilities(program: &CheckedProject) -> Vec<String> {
    program.referenced_capabilities().collect::<BTreeSet<_>>()
        .into_iter().map(String::from).collect()
}

pub(crate) struct ColdRoot {
    program: Arc<CheckedProject>,
    allowed: BTreeSet<String>,
}

impl ColdRoot {
    pub(crate) fn into_parts(self) -> (Arc<CheckedProject>, BTreeSet<String>) {
        (self.program, self.allowed)
    }
}

pub(crate) enum Opened {
    Legacy(LibPackage),
    Cold(ColdRoot),
    ColdDeadline(ColdRoot),
    ColdJoinAll(ColdRoot),
    ColdCancelFirst(ColdRoot),
    ColdJoinResult(ColdRoot),
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    ColdLinkedI32(ColdRoot),
}

#[doc(hidden)]
pub struct FreshCliArchive {
    opened: Opened,
    banner: String,
}

impl FreshCliArchive {
    pub fn banner(&self) -> &str { &self.banner }
    pub(crate) fn into_opened(self) -> Opened { self.opened }
}

#[derive(Debug)]
enum OpenFailure {
    Legacy(String),
    Typed(Vec<Diagnostic>),
}

impl OpenFailure {
    fn typed(code: &str, message: impl Into<String>) -> Self {
        let mut diagnostic = Diagnostic::error_plain(message);
        diagnostic.code = Some(code.to_owned());
        Self::Typed(vec![diagnostic])
    }

    fn from_snapshot(mut diagnostics: Vec<Diagnostic>) -> Self {
        for diagnostic in &mut diagnostics {
            if diagnostic.code.is_none() {
                diagnostic.code = Some("E_ARCHIVE_TYPED_SOURCE".into());
            }
            // Locationless driver errors may carry a default zero span.
            // Preserve only coordinates actually anchored to virtual source.
            if diagnostic.file.is_none() {
                diagnostic.span = None;
            }
        }
        Self::Typed(diagnostics)
    }

    fn into_text(self) -> String {
        match self {
            Self::Legacy(message) => message,
            Self::Typed(diagnostics) => crate::source::render_diagnostics(&diagnostics),
        }
    }
}


fn encode(header: &LibHeader) -> Result<Vec<u8>, String> {
    let mut bytes = COLD.to_vec();
    serde_json::to_writer(&mut bytes, header).map_err(|e| e.to_string())?;
    Ok(bytes)
}

fn verify(
    bytes: &[u8],
    host: &BTreeSet<String>,
    allow_deadline: bool,
    host_policy: Option<&ModulePolicy>,
) -> Result<FreshCliArchive, OpenFailure> {
    if bytes.len() > LIMIT {
        return Err(OpenFailure::typed("E_ARCHIVE_TYPED_SIZE", "typed .wanglib exceeds 1 MiB"));
    }
    let body = bytes.strip_prefix(COLD).ok_or_else(|| OpenFailure::typed("E_ARCHIVE_TYPED_FORMAT", "bad framing"))?;
    let h: LibHeader = serde_json::from_slice(body)
        .map_err(|e| OpenFailure::typed("E_ARCHIVE_TYPED_FORMAT", e.to_string()))?;
    // Byte equality also rejects unknown keys, missing defaulted fields,
    // trailing whitespace and alternate spellings within nested metadata.
    if h.format != FORMAT || h.abi != ABI_VERSION || h.target != ArchiveTarget::Server.tag()
        || h.files.len() != 1 || h.files[0].name != h.entry || !h.links.is_empty()
        || !h.policy.profiles.is_empty() || encode(&h).map_err(|message| OpenFailure::typed("E_ARCHIVE_TYPED_FORMAT", message))?.as_slice() != bytes
    {
        return Err(OpenFailure::typed("E_ARCHIVE_TYPED_FORMAT", "expected canonical single-source server ABI 2"));
    }
    let mut allowed = ceiling();
    allowed.retain(|name| host.contains(name));
    if !h.policy.is_default() {
        let baked = h.policy.effective_allow(None);
        allowed.retain(|name| baked.contains(name));
    }
    if let Some(host_policy) = host_policy {
        let host_allow = host_policy.effective_allow(None);
        allowed.retain(|name| host_allow.contains(name));
    }
    let program = crate::driver::check_typed_cold_snapshot(&h.entry, &h.files[0].source, &allowed, allow_deadline)
        .map_err(OpenFailure::from_snapshot)?;
    if h.required != capabilities(&program) {
        return Err(OpenFailure::typed("E_ARCHIVE_TYPED_CAPABILITIES", "noncanonical required capabilities"));
    }
    // Only the freshly checked executable decides the lane. The envelope
    // carries neither an executor choice nor transferable Task authority.
    let version = h.package_version.as_deref().unwrap_or(&h.version);
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    if program.linked_i32_parent.is_some() {
        if h.name.chars().chain(version.chars()).any(char::is_control) {
            return Err(OpenFailure::typed("E_ARCHIVE_TYPED_FORMAT", "invalid linked int32 archive display metadata"));
        }
        // A linked shape must not fall through to any ordinary or deadline
        // lane. This verifier mints no Task grant; stock execution rebinds it.
        if !allow_deadline || !Vm::<StdHost>::eligible_cold_linked_i32_root(&program) {
            return Err(OpenFailure::typed("E_TYPED_TASK_EXECUTOR", "ineligible checked linked int32 cold root"));
        }
        return Ok(FreshCliArchive {
            banner: format!("[wanglib] installed {} v{} (1 module(s), entry {})", h.name, version, h.entry),
            opened: Opened::ColdLinkedI32(ColdRoot { program, allowed }),
        });
    }
    let opened = if program.typed_task_join_all.is_some() {
        if h.name.chars().chain(version.chars()).any(char::is_control) {
            return Err(OpenFailure::typed("E_ARCHIVE_TYPED_FORMAT", "invalid JoinAll archive display metadata"));
        }
        // Neither the header, a detached caller, nor the ordinary cold
        // role can mint a two-observer runtime owner. Require the freshly
        // lowered original pair and the real stock-only opener.
        if !allow_deadline || !Vm::<StdHost>::eligible_cold_join_all_root(&program) {
            return Err(OpenFailure::typed("E_TYPED_TASK_EXECUTOR", "ineligible checked JoinAll cold root"));
        }
        Opened::ColdJoinAll(ColdRoot { program, allowed })
    } else if program.typed_task_group && program.has_stock_typed_observation() {
        if h.name.chars().chain(version.chars()).any(char::is_control) {
            return Err(OpenFailure::typed("E_ARCHIVE_TYPED_FORMAT", "invalid CancelAndJoin archive display metadata"));
        }
        // Rebind exactly CancelAndJoin(first) followed by await second.
        // Other group shapes do not use the ordinary cold or deadline route.
        if !allow_deadline || !Vm::<StdHost>::eligible_cold_cancel_first_root(&program) {
            return Err(OpenFailure::typed("E_TYPED_TASK_EXECUTOR", "ineligible checked CancelAndJoin cold root"));
        }
        Opened::ColdCancelFirst(ColdRoot { program, allowed })
    } else if program.has_stock_typed_observation() {
        if h.name.chars().chain(version.chars()).any(char::is_control) {
            return Err(OpenFailure::typed("E_ARCHIVE_TYPED_FORMAT", "invalid JoinResult archive display metadata"));
        }
        if !allow_deadline || !Vm::<StdHost>::eligible_cold_join_result_root(&program) {
            return Err(OpenFailure::typed("E_TYPED_TASK_EXECUTOR", "ineligible checked JoinResult cold root"));
        }
        Opened::ColdJoinResult(ColdRoot { program, allowed })
    } else if crate::driver::checked_deadline_entry(&program) {
        if h.name.chars().chain(version.chars()).any(char::is_control) {
            return Err(OpenFailure::typed("E_ARCHIVE_TYPED_FORMAT", "invalid deadline archive display metadata"));
        }
        if !allow_deadline || !Vm::<StdHost>::eligible_cold_deadline_root(&program) {
            return Err(OpenFailure::typed("E_TYPED_TASK_EXECUTOR", "ineligible checked deadline cold root"));
        }
        Opened::ColdDeadline(ColdRoot { program, allowed })
    } else {
        if !Vm::<StdHost>::eligible_cold_root(&program) {
            return Err(OpenFailure::typed("E_TYPED_TASK_EXECUTOR", "ineligible typed cold root"));
        }
        Opened::Cold(ColdRoot { program, allowed })
    };
    Ok(FreshCliArchive {
        banner: format!("[wanglib] installed {} v{} (1 module(s), entry {})", h.name, version, h.entry),
        opened,
    })
}

fn looks_like_json_cold_body(body: &[u8]) -> bool {
    body.iter()
        .find(|b| !b.is_ascii_whitespace())
        .is_some_and(|token| *token == b'{')
}

fn read_once(
    mut file: File,
    profile: Option<&str>,
    allow_deadline: bool,
    host_policy: Option<&ModulePolicy>,
) -> Result<FreshCliArchive, OpenFailure> {
    let mut bytes = Vec::new();
    Read::by_ref(&mut file).take(COLD.len() as u64).read_to_end(&mut bytes).map_err(|e| OpenFailure::Legacy(e.to_string()))?;
    if bytes.as_slice() == COLD {
        if profile.is_some() {
            return Err(OpenFailure::typed("E_MODULE_DENIED", "typed cold archives do not accept a profile override"));
        }
        file.take((LIMIT + 1 - COLD.len()) as u64)
            .read_to_end(&mut bytes).map_err(|e| OpenFailure::typed("E_ARCHIVE_TYPED_IO", e.to_string()))?;
        let json_body = bytes.get(COLD.len()..).unwrap_or_default();
        if !looks_like_json_cold_body(json_body) {
            return Err(OpenFailure::Legacy(
                super::HYBRID_V2_SOURCE_HOST_UNSUPPORTED.to_string(),
            ));
        }
        return verify(&bytes, &ceiling(), allow_deadline, host_policy);
    }
    if bytes.as_slice() == MAGIC {
        file.read_to_end(&mut bytes).map_err(|e| OpenFailure::Legacy(e.to_string()))?;
    }
    let package = open_bytes_for_consumer(&bytes, ArchiveConsumer::Interpreter)
        .map_err(OpenFailure::Legacy)?;
    package
        .check_host_admission(host_policy, profile)
        .map_err(|message| OpenFailure::typed("E_MODULE_DENIED", message))?;
    Ok(FreshCliArchive {
        banner: format!("[wanglib] installed {} v{} ({} module(s), entry {})",
            package.name, package.display_version(), package.program.modules.len(), package.entry),
        opened: Opened::Legacy(package),
    })
}

fn read_path(
    path: &Path,
    profile: Option<&str>,
    allow_deadline: bool,
    host_policy: Option<&ModulePolicy>,
) -> Result<FreshCliArchive, OpenFailure> {
    let file = File::open(path).map_err(|e| OpenFailure::Legacy(format!("cannot read {}: {e}", path.display())))?;
    read_once(file, profile, allow_deadline, host_policy).map_err(|error| match error {
        OpenFailure::Legacy(message) => OpenFailure::Legacy(format!("{}: {message}", path.display())),
        typed => typed,
    })
}

#[doc(hidden)]
pub fn open_fresh_cli_archive(
    path: &Path, profile: Option<&str>, host_policy: Option<&ModulePolicy>,
) -> Result<FreshCliArchive, String> {
    read_path(path, profile, false, host_policy).map_err(OpenFailure::into_text)
}

/// Share the exact opener while preserving typed admission error codes and
/// coordinates in the virtual archive source, not the host filesystem.
#[doc(hidden)]
pub fn open_fresh_cli_archive_diagnostics(
    path: &Path, profile: Option<&str>, host_policy: Option<&ModulePolicy>,
) -> Result<FreshCliArchive, Vec<Diagnostic>> {
    read_path(path, profile, false, host_policy).map_err(open_diagnostics)
}

/// Opaque from-file origin for the stock one-shot archive command. No
/// parser or host install operation can construct this execution packet.
#[doc(hidden)]
pub struct FreshCliRunArchive(FreshCliArchive);

impl FreshCliRunArchive {
    pub fn banner(&self) -> &str { self.0.banner() }
    pub(crate) fn into_opened(self) -> Opened { self.0.into_opened() }
}

#[doc(hidden)]
pub fn open_fresh_cli_run_archive(
    path: &Path, profile: Option<&str>, host_policy: Option<&ModulePolicy>,
) -> Result<FreshCliRunArchive, String> {
    read_path(path, profile, true, host_policy).map(FreshCliRunArchive).map_err(OpenFailure::into_text)
}

#[doc(hidden)]
pub fn open_fresh_cli_run_archive_diagnostics(
    path: &Path, profile: Option<&str>, host_policy: Option<&ModulePolicy>,
) -> Result<FreshCliRunArchive, Vec<Diagnostic>> {
    read_path(path, profile, true, host_policy).map(FreshCliRunArchive).map_err(open_diagnostics)
}

fn open_diagnostics(error: OpenFailure) -> Vec<Diagnostic> {
    match error {
        OpenFailure::Legacy(message) => vec![Diagnostic::error_plain(message)],
        OpenFailure::Typed(diagnostics) => diagnostics,
    }
}


/// Only the explicit build-lib server route uses this loader. The CLI report
/// callback receives metadata, not the checked project or an execution token.
#[doc(hidden)]
pub fn pack_cli_server(
    project: &Project, out: Option<&Path>,
    report: impl FnOnce(&str, &str, usize, usize) -> Result<Vec<u8>, String>,
) -> Result<PathBuf, String> {
    let host = ceiling();
    let build = crate::driver::build_typed_cold_pack_source(project, None, &host)
        .map_err(|errors| crate::source::render_diagnostics(&errors))?;
    let bytes = if build.program.uses_typed_tasks() {
        let mut header = ordinary_header(&build, ArchiveTarget::Server)?;
        header.format = FORMAT.into();
        header.required = capabilities(&build.program);
        let bytes = encode(&header)?;
        // Reparse exactly what would be published, under the original
        // effective policy as well as its serialized snapshot.
        verify(&bytes, build.allowed_modules.as_ref().unwrap_or(&host), true, None)
            .map_err(OpenFailure::into_text)?;
        bytes
    } else {
        encode_for_target(&build, ArchiveTarget::Server)?
    };
    let manifest = report(&build.name, &build.package_version, build.program.modules.len(), build.program.entry)?;
    write_outputs(&build, out, &bytes, Some(&manifest))
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod tests {
    use super::*;

    fn fixture() -> LibHeader {
        let source = r#"
async fn echo(n: int32) -> int32 { return n; }
fn main() {
    let pending: Task<int32> = Task.Launch(echo, -2147483648);
    let result: int32 = await pending;
    Io.Println(result);
}
"#;
        LibHeader {
            format: FORMAT.into(), abi: ABI_VERSION, name: "demo".into(),
            version: env!("CARGO_PKG_VERSION").into(), package_version: Some("1.0.0".into()),
            entry: "main.wang".into(), target: "server".into(),
            files: vec![LibFile { name: "main.wang".into(), source: source.into() }],
            links: vec![], required: vec!["Io".into(), "Task".into()], policy: ModulePolicy::default(),
        }
    }

    #[test]
    fn typed_cold_framing_is_not_an_ordinary_package_or_a_grant() {
        let h = fixture();
        let mut bytes = encode(&h).unwrap();
        assert!(open_bytes(&bytes).is_err());
        assert!(open_bytes_for(&bytes, "server").is_err());
        let packet = verify(&bytes, &ceiling(), false).unwrap();
        let Opened::Cold(root) = packet.into_opened() else { panic!("ordinary fallback"); };
        let (program, allowed) = root.into_parts();
        assert!(Vm::<StdHost>::run_fresh_cli(program, Some(&allowed), vec![]).is_err());
        bytes.push(b' ');
        assert!(verify(&bytes, &ceiling(), false).is_err());
        bytes.resize(LIMIT + 1, b' ');
        assert!(verify(&bytes, &ceiling(), false).err().unwrap().into_text().contains("E_ARCHIVE_TYPED_SIZE"));
    }

    #[test]
    fn cold_cancel_first_requires_stock_verification_and_exact_originals() {
        let mut h = fixture();
        h.required = vec!["Task".into()];
        h.files[0].source = r#"
async fn answer(n: int32) -> int32 { return n; }
fn main() -> int32 {
    let a: Task<int32> = Task.Launch(answer, 7);
    let b: Task<int32> = Task.Launch(answer, 9);
    let stopped: bool = Task.CancelAndJoin(a);
    let kept: int32 = await b;
    return match (stopped) { true => kept + 100, false => kept };
}
"#.into();
        let bytes = encode(&h).unwrap();
        let host = ceiling();
        assert!(matches!(verify(&bytes, &host, true).unwrap().into_opened(), Opened::ColdCancelFirst(_)));
        assert!(verify(&bytes, &host, false).is_err());
        let mut denied = host.clone();
        denied.remove("Task");
        assert!(verify(&bytes, &denied, true).is_err());

        let original = h.files[0].source.clone();
        for invalid in [
            original.replace("CancelAndJoin(a)", "CancelAndJoin(b)"),
            original.replace("let stopped: bool = Task.CancelAndJoin(a);", "let first: int32 = await a;")
                .replace("match (stopped) { true => kept + 100, false => kept }", "kept - first"),
        ] {
            h.files[0].source = invalid;
            assert!(verify(&encode(&h).unwrap(), &host, true).is_err());
        }
    }

    #[test]
    fn cold_join_result_requires_one_original_retired_result_and_stock_origin() {
        let mut h = fixture();
        h.required = vec!["Task".into()];
        h.files[0].source = r#"
async fn echo(n: int32) -> int32 { return n; }
fn main() -> int32 {
    let ticket: Task<int32> = Task.Launch(echo, 7);
    let result = Task.JoinResult(ticket);
    return match (result) { Result.Ok(value) => value, Result.Error(code) => code + 50 };
}
"#.into();
        let checked = encode(&h).unwrap();
        let host = ceiling();
        assert!(matches!(verify(&checked, &host, true).unwrap().into_opened(), Opened::ColdJoinResult(_)));
        assert!(verify(&checked, &host, false).is_err());

        let source = h.files[0].source.clone();
        for invalid in [
            source.replace("let result = Task.JoinResult(ticket);",
                "let alias = ticket; let result = Task.JoinResult(alias);"),
            source.replace("Result.Error(code) => code + 50", "Result.Error(code) => 51"),
            source.replace("Result.Error(code) => code + 50", "Result.Error(code) => code + 25 + 25"),
        ] {
            h.files[0].source = invalid;
            assert!(verify(&encode(&h).unwrap(), &host, true).is_err());
        }
    }

    #[test]
    fn typed_cold_metadata_and_policy_cannot_supply_authority() {
        let reject = |change: fn(&mut LibHeader)| {
            let mut h = fixture();
            change(&mut h);
            assert!(verify(&encode(&h).unwrap(), &ceiling(), false).is_err(), "{h:?}");
        };
        reject(|h| h.format = "wanglib/1".into());
        reject(|h| h.abi += 1);
        reject(|h| h.target = "android".into());
        reject(|h| h.files.push(h.files[0].clone()));
        reject(|h| h.files[0].name = "./main.wang".into());
        reject(|h| h.links.push(LibLink { from: h.entry.clone(), package: "extra".into(), to: h.entry.clone() }));
        reject(|h| h.files[0].source = "fn main() { Io.Println(1); }".into());
        reject(|h| h.required.reverse());
        reject(|h| h.required.push("Task".into()));
        reject(|h| h.required.insert(0, "Assert".into()));
        reject(|h| h.required.retain(|cap| cap != "Task"));
        reject(|h| {
            h.policy.allow = h.required.clone();
            h.policy.deny.push("Task".into());
        });
        let mut host = ceiling();
        host.remove("Io");
        assert!(verify(&encode(&fixture()).unwrap(), &host, false).is_err());
    }

    #[test]
    fn checked_deadline_archive_seals_only_the_rechecked_bounded_role() {
        let mut header = fixture();
        header.files[0].source = header.files[0].source
            .replace("return n;", "let timer: Task = Task.AfterMs(n);\n\
                let ready: bool = await timer.Join();\nAssert(ready);\nreturn n;")
            .replace("-2147483648", "7");
        header.required.insert(0, "Assert".into());
        header.policy.allow = header.required.clone();
        let mut host = ceiling();
        host.insert("Net".into());
        let bytes = encode(&header).unwrap();
        let packet = verify(&bytes, &host, true).unwrap();
        let Opened::ColdDeadline(root) = packet.into_opened() else { panic!("wrong sealed role"); };
        let (program, allowed) = root.into_parts();
        assert_eq!(allowed, ceiling());
        assert!(Vm::<StdHost>::eligible_cold_deadline_root(&program));
        assert!(!Vm::<StdHost>::eligible_cold_root(&program));
        assert!(verify(&bytes, &host, false).is_err());
        assert!(open_bytes(&bytes).is_err());

        let expect = |result: Result<FreshCliArchive, OpenFailure>, code: &str| {
            let OpenFailure::Typed(diagnostics) = result.err().expect("refusal") else {
                panic!("non-typed refusal for {code}");
            };
            assert!(diagnostics.iter().any(|d| d.code.as_deref() == Some(code)), "{diagnostics:?}");
        };
        let mut narrower = host.clone();
        narrower.remove("Task");
        expect(verify(&bytes, &narrower, true), "E_MODULE_DENIED");

        let mut denied = header.clone();
        denied.policy.allow.retain(|name| name != "Task");
        expect(verify(&encode(&denied).unwrap(), &host, true), "E_MODULE_DENIED");
        let mut forged = header.clone();
        forged.required.retain(|name| name != "Assert");
        expect(verify(&encode(&forged).unwrap(), &host, true), "E_ARCHIVE_TYPED_CAPABILITIES");
        forged = header.clone();
        forged.name.push('\n');
        expect(verify(&encode(&forged).unwrap(), &host, true), "E_ARCHIVE_TYPED_FORMAT");
        let mut bytes = bytes;
        bytes.push(b' ');
        expect(verify(&bytes, &host, true), "E_ARCHIVE_TYPED_FORMAT");

        // The exact worker is still recognized, but an extra effect means
        // this root is not eligible; it must not acquire the leaf runner.
        header.files[0].source = header.files[0].source.replace("Io.Println(result);",
            "Io.Println(result);\nIo.Println(42);");
        expect(verify(&encode(&header).unwrap(), &host, true), "E_TYPED_TASK_EXECUTOR");
    }

    #[test]
    fn typed_cold_admission_reports_only_real_virtual_source_locations() {
        let errors = |bytes: &[u8]| match verify(bytes, &ceiling(), false).err().unwrap() {
            OpenFailure::Typed(errors) => errors,
            OpenFailure::Legacy(message) => panic!("{message}"),
        };
        let mut imported = fixture();
        imported.files[0].source = format!("import \"main.wang\" as again;\n{}", imported.files[0].source);
        let diagnostics = errors(&encode(&imported).unwrap());
        let import = diagnostics.iter().find(|d| d.code.as_deref() == Some("E_ARCHIVE_TYPED_SOURCE")).unwrap();
        assert_eq!(import.file.as_ref().unwrap().display_path(), "main.wang");
        let span = import.span.unwrap();
        assert_eq!(import.file.as_ref().unwrap().line_col(span.start).0, 1);
        assert!(span.end > span.start);

        let mut fixture = fixture();
        fixture.policy.allow = vec!["Io".into()];
        let diagnostics = errors(&encode(&fixture).unwrap());
        assert_eq!(diagnostics[0].code.as_deref(), Some("E_MODULE_DENIED"));
        assert!(diagnostics[0].file.is_none());
        assert!(diagnostics[0].span.is_none());

        let diagnostics = errors(b"WANGLIB\x02{");
        assert_eq!(diagnostics[0].code.as_deref(), Some("E_ARCHIVE_TYPED_FORMAT"));
        assert!(diagnostics[0].file.is_none());
        assert!(diagnostics[0].span.is_none());
    }

}

#[cfg(test)]
mod format_dispatch_tests {
    use super::looks_like_json_cold_body;

    #[test]
    fn json_detection_skips_whitespace_and_rejects_binary_abi_header() {
        assert!(looks_like_json_cold_body(b"\n  {\"format\":\"wanglib/2\"}"));
        assert!(!looks_like_json_cold_body(&[1, 0, 0, 0, 3, 0, 0, 0]));
        assert!(!looks_like_json_cold_body(b""));
    }
}
