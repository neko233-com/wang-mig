//! Opt-in Win64 publication into a fresh generation directory. Ordinary
//! single-file outputs and the checked rebuild session keep their old paths.
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PublicationMode {
    Server,
    App,
}

impl PublicationMode {
    fn parse(mode: &str) -> Option<Self> {
        if mode.eq_ignore_ascii_case("server") { Some(Self::Server) }
        else if mode.eq_ignore_ascii_case("app") { Some(Self::App) }
        else { None }
    }
}

pub(crate) fn run(path: &Path, out: Option<&Path>, mode: &str, defaults: bool) -> i32 {
    let usage = "E_NATIVE_PUBLISH_OPTIONS: use an explicit local package and --publish-new --no-plugins -o LEAF with default Win64 server or app options";
    let result = match (defaults, out, PublicationMode::parse(mode)) {
        (true, Some(leaf), Some(mode)) => publish(path, leaf, mode, usage),
        _ => Err(usage.to_owned()),
    };
    match result {
        Ok(()) => 0,
        Err(error) => { eprintln!("{error}"); 1 }
    }
}

// A separate versioned receipt: the root COFF is not the complete link input.
#[cfg(test)]
fn partition_receipt(
    fingerprint: &[u8; 32], root: &[u8], provider: &[u8], pe: &[u8], reused: bool,
) -> Result<Vec<u8>, String> {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    if root.is_empty() || root.len() > 64 * 1024 || provider.is_empty() || provider.len() > 64 * 1024
        || pe.is_empty() || pe.len() > 16 * 1024 * 1024
    { return Err("native partition artifact exceeds its bound".into()); }
    let mut checked = String::with_capacity(64);
    for byte in fingerprint { write!(&mut checked, "{byte:02x}").map_err(|e| e.to_string())?; }
    let artifact = |name: &str, bytes: &[u8]| serde_json::json!({
        "path": name, "bytes": bytes.len(), "sha256": format!("{:x}", Sha256::digest(bytes)),
    });
    serde_json::to_vec_pretty(&serde_json::json!({
        "format": "wang-native-scalar-partition/1",
        "target": "x86_64-pc-windows-msvc", "mode": "server",
        "checked_source_sha256": checked,
        "objects": [
            {"role": "root", "reused": false, "artifact": artifact("program.obj", root)},
            {"role": "provider", "reused": reused, "artifact": artifact("provider.obj", provider)},
        ],
        "executable": artifact("program.exe", pe), "relinked": true,
    })).map_err(|err| err.to_string())
}

#[cfg(test)]
mod partition_receipt_tests {
    use super::partition_receipt;
    use sha2::{Digest, Sha256};

    #[test]
    fn partition_receipt_records_two_ordered_objects_and_final_image() {
        let encoded = partition_receipt(&[0x19; 32], b"root", b"leaf", b"image", true).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(value["format"], "wang-native-scalar-partition/1");
        assert_eq!(value["checked_source_sha256"], "19".repeat(32).as_str());
        assert_eq!(value["relinked"], true);
        let objects = value["objects"].as_array().unwrap();
        assert_eq!(objects.len(), 2);
        assert_eq!(objects[0]["role"], "root");
        assert_eq!(objects[0]["reused"], false);
        assert_eq!(objects[0]["artifact"]["path"], "program.obj");
        assert_eq!(objects[1]["role"], "provider");
        assert_eq!(objects[1]["reused"], true);
        assert_eq!(objects[1]["artifact"]["path"], "provider.obj");
        assert_eq!(objects[1]["artifact"]["sha256"], format!("{:x}", Sha256::digest(b"leaf")).as_str());
        assert_eq!(value["executable"]["path"], "program.exe");
        assert_eq!(value["executable"]["sha256"], format!("{:x}", Sha256::digest(b"image")).as_str());
        assert!(partition_receipt(&[0; 32], b"root", b"", b"image", false).is_err());
    }
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
use win64::publish;

#[cfg(not(all(windows, target_arch = "x86_64", target_env = "msvc")))]
fn publish(_: &Path, _: &Path, _: PublicationMode, usage: &str) -> Result<(), String> { Err(usage.into()) }

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
mod win64 {
    use std::fs::{self, File};
    use std::io::{self, Read, Seek, SeekFrom, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use wang_core::driver::SourceWatchSession;
    use wang_core::project::LocalWorkspaceRoot;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, MoveFileExW, BY_HANDLE_FILE_INFORMATION,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    use super::PublicationMode;
    use crate::native_build_session::{default_self_link, ordinary_stem, plain_metadata};
    use crate::{pack_manifest, retention};

    const PACK: &str = "wang.pack.json";

    /// Use a real filesystem identity, not the spelling of a temporary name.
    #[derive(Clone, Copy, PartialEq, Eq)]
    struct FileId { volume: u32, number: u64 }

    fn information(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
        // SAFETY: Win32 fills this fixed-size POD and does not retain its
        // address; the live File keeps the kernel handle valid for the call.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info)
    }

    fn directory_id(file: &File) -> io::Result<FileId> {
        let meta = file.metadata()?;
        let info = information(file)?;
        let number = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
        if !meta.is_dir() || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || number == 0 {
            return Err(io::Error::other("not a plain identified Windows directory"));
        }
        Ok(FileId { volume: info.dwVolumeSerialNumber, number })
    }

    struct Directory {
        path: PathBuf,
        file: File,
        id: FileId,
        share: u32,
    }

    impl Directory {
        fn open(path: &Path, movable: bool) -> io::Result<Self> {
            let share = FILE_SHARE_READ | FILE_SHARE_WRITE | if movable { FILE_SHARE_DELETE } else { 0 };
            let file = Self::open_handle(path, share)?;
            let id = directory_id(&file)?;
            Ok(Self { path: path.to_owned(), file, id, share })
        }

        fn open_handle(path: &Path, share: u32) -> io::Result<File> {
            File::options().read(true).share_mode(share)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)
        }

        fn check(&self) -> io::Result<()> {
            if !self.path.is_absolute() || self.path.canonicalize()? != self.path
                || directory_id(&self.file)? != self.id
                || directory_id(&Self::open_handle(&self.path, self.share)?)? != self.id
            {
                return Err(io::Error::other("release directory identity changed"));
            }
            Ok(())
        }
    }

    struct Stage {
        directory: Directory,
        image: PathBuf,
        object: PathBuf,
        pack: PathBuf,
        whm: PathBuf,
    }

    impl Stage {
        fn reserve(root: &Directory, boundary: &LocalWorkspaceRoot, stem: &str) -> Result<Self, String> {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            for _ in 0..32 {
                root.check().map_err(|e| format!("cannot reserve native stage: {e}"))?;
                let leaf = format!(".wang-release-stage-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
                let path = boundary.admit_direct_child(Path::new(&leaf))?;
                match fs::create_dir(&path) {
                    Ok(()) => {
                        let directory = Directory::open(&path, true).map_err(|e| {
                            // Do not remove an unverified directory by name.
                            format!("cannot identify reserved native stage {}: {e}", path.display())
                        })?;
                        return Ok(Self {
                            directory, image: path.join(format!("{stem}.exe")),
                            object: path.join(format!("{stem}.obj")), pack: path.join(PACK),
                            whm: path.join(format!("{stem}.whm")),
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(format!("cannot reserve native stage: {e}")),
                }
            }
            Err("no free private native generation stage".into())
        }

        fn check(&self, root: &Directory) -> io::Result<()> {
            root.check()?;
            self.directory.check()?;
            if self.directory.path.parent() != Some(root.path.as_path())
                || self.directory.id.volume != root.id.volume
            {
                return Err(io::Error::other("native stage is not a checked same-volume sibling"));
            }
            Ok(())
        }

        fn expected_paths(&self) -> [&Path; 4] {
            [&self.image, &self.object, &self.pack, &self.whm]
        }

        fn inspect_files(&self, root: &Directory, complete: bool) -> io::Result<Vec<PathBuf>> {
            self.check(root)?;
            let expected = self.expected_paths();
            let mut files = Vec::new();
            let mut required = 0usize;
            for entry in fs::read_dir(&self.directory.path)? {
                let path = entry?.path();
                if !expected.contains(&path.as_path()) {
                    return Err(io::Error::other("unexpected private stage entry; no cleanup by recursion"));
                }
                if !plain_metadata(&path)?.is_some_and(|m| m.is_file()) || path.canonicalize()? != path {
                    return Err(io::Error::other("stage entry is not an exact plain file"));
                }
                let handle = File::options().read(true)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(&path)?;
                let info = information(&handle)?;
                let meta = handle.metadata()?;
                if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                    || info.nNumberOfLinks != 1 || (complete && meta.len() == 0)
                {
                    return Err(io::Error::other("unowned or incomplete native artifact"));
                }
                if path != self.whm {
                    required += 1;
                }
                files.push(path);
            }
            if complete && required != 3 {
                return Err(io::Error::other("native generation does not have exactly image, object and pack"));
            }
            Ok(files)
        }

        fn cleanup(self, root: &Directory) -> io::Result<()> {
            // Enumerate/validate the whole set before removing any file.
            let files = self.inspect_files(root, false)?;
            for path in files {
                self.check(root)?;
                fs::remove_file(path)?;
            }
            self.check(root)?;
            fs::remove_dir(&self.directory.path)
        }

        fn commit(&self, root: &Directory, final_path: &Path) -> io::Result<()> {
            self.commit_checked(root, final_path, PublicationMode::Server)
        }

        fn commit_checked(&self, root: &Directory, final_path: &Path, mode: PublicationMode) -> io::Result<()> {
            self.inspect_files(root, true)?;
            if final_path.parent() != Some(root.path.as_path())
                || final_path == self.directory.path || !final_path.is_absolute()
            {
                return Err(io::Error::other("generation target is not an exact sibling"));
            }
            // Zero flags: no replacement and no copy across volumes. Neither
            // the destination nor an earlier generation is opened for writing.
            let wide = |p: &Path| p.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
            let from = wide(&self.directory.path);
            let to = wide(final_path);
            if mode == PublicationMode::App {
                verify_app_image(&self.image)?;
            }
            // SAFETY: both checked names are NUL-terminated and live through
            // this synchronous MoveFileExW call. No pointers are retained.
            if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    // Verify actual staged bytes without buffering the rest of a potentially
    // large image. Do not write-share while inspecting; close before moving
    // its containing directory, which must not depend on open-child semantics.
    fn verify_app_image(path: &Path) -> io::Result<()> {
        let mut file = File::options().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
        let info = information(&file)?;
        let meta = file.metadata()?;
        if !meta.is_file() || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || info.nNumberOfLinks != 1 || path.canonicalize()? != path
        {
            return Err(io::Error::other("staged App image is not an exact plain file"));
        }
        check_app_header(&mut file, meta.len())
    }

    fn check_app_header(image: &mut (impl Read + Seek), image_len: u64) -> io::Result<()> {
        let invalid = || io::Error::other("staged App image must be an AMD64 PE32+ GUI executable");
        let mut dos = [0; 64];
        image.read_exact(&mut dos)?;
        let pe = u64::from(u32::from_le_bytes(dos[60..64].try_into().unwrap()));
        // PE signature + COFF header + PE32+ optional header through Subsystem.
        let mut header = [0; 94];
        if &dos[..2] != b"MZ" || pe < 64 || pe + header.len() as u64 > image_len {
            return Err(invalid());
        }
        image.seek(SeekFrom::Start(pe))?;
        image.read_exact(&mut header)?;
        let word = |at: usize| u16::from_le_bytes([header[at], header[at + 1]]);
        let optional_size = u64::from(word(20));
        let characteristics = object::pe::FileFlags(word(22));
        if &header[..4] != b"PE\0\0" || word(4) != object::pe::IMAGE_FILE_MACHINE_AMD64.0
            || !characteristics.contains(object::pe::IMAGE_FILE_EXECUTABLE_IMAGE)
            || characteristics.contains(object::pe::IMAGE_FILE_DLL)
            || optional_size < 112 || pe + 24 + optional_size > image_len
            || word(24) != object::pe::IMAGE_NT_OPTIONAL_HDR64_MAGIC
            || header[40..44] == [0; 4]
            || word(92) != object::pe::IMAGE_SUBSYSTEM_WINDOWS_GUI.0
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub(super) fn publish(path: &Path, leaf: &Path, mode: PublicationMode, usage: &str) -> Result<(), String> {
        if !default_self_link() || !leaf.to_str().is_some_and(ordinary_stem)
            || (mode == PublicationMode::App && !path.is_dir())
        {
            return Err(usage.into());
        }
        #[cfg(feature = "win64-stock-deadline-native")]
        if mode == PublicationMode::Server
            && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("wang")) && path.is_file()
        {
            // Only this explicit new-generation route may consume the
            // production deadline source. A refusal never retries another
            // checker, emits a VM bundle, or activates a previous generation.
            return stock_deadline::publish(path, leaf);
        }
        let boundary = LocalWorkspaceRoot::open(path)?;
        let root = Directory::open(boundary.path(), false).map_err(|e| format!("cannot identify release root: {e}"))?;
        root.check().map_err(|e| format!("cannot verify release root: {e}"))?;
        let output = boundary.admit_direct_child(leaf)?;
        if plain_metadata(&output).map_err(|e| format!("cannot inspect release destination: {e}"))?.is_some() {
            return Err("E_NATIVE_PUBLISH_OCCUPIED: the generation directory must not already exist".into());
        }
        let project = boundary.discover_explicit_package()?;
        if project.manifest.build.as_ref().is_some_and(|hooks|
            hooks.before.is_some() || hooks.after.is_some() || hooks.on_fail.is_some())
        {
            return Err("E_NATIVE_PUBLISH_HOOKS: generation publication does not run configured hooks".into());
        }
        let stem = project.name();
        if !ordinary_stem(stem) { return Err("invalid native publication package stem".into()); }
        let build = SourceWatchSession::local_only().build_workspace_member(&boundary, &project, None)
            .map_err(|diags| wang_core::source::render_diagnostics(&diags))?;
        if build.root.as_path() != root.path || build.name.as_str() != stem {
            return Err("checked project does not match the selected publication root".into());
        }

        let stage = Stage::reserve(&root, &boundary, stem)?;
        let result = (|| {
            stage.check(&root).map_err(|e| format!("cannot verify native stage: {e}"))?;
            let product = match mode {
                PublicationMode::Server => wang_aot::build_staged_win64_console(&build, &stage.directory.path),
                PublicationMode::App => wang_aot::build_staged_win64_app(&build, &stage.directory.path),
            }.map_err(|e| format!("native generation build failed: {e}"))?;
            if product.executable != stage.image || product.object != stage.object || product.pe_runtime.is_none() {
                return Err("self-linker did not produce the checked private native generation".into());
            }
            let pack_mode = match mode {
                PublicationMode::Server => "server",
                PublicationMode::App => "app",
            };
            let evidence = retention::describe_published_generation(&build, &product)?;
            let pack = pack_manifest(&build, pack_mode, "bin-aot", Some(evidence))?;
            let mut file = File::create_new(&stage.pack).map_err(|e| format!("cannot create staged pack: {e}"))?;
            file.write_all(&pack).and_then(|()| file.sync_all())
                .map_err(|e| format!("cannot complete staged pack: {e}"))?;
            drop(file);
            match mode {
                PublicationMode::Server => stage.commit(&root, &output),
                PublicationMode::App => stage.commit_checked(&root, &output, mode),
            }.map_err(|e| format!("E_NATIVE_PUBLISH_COMMIT: {e}"))
        })();
        if let Err(error) = result {
            let path = stage.directory.path.display().to_string();
            return match stage.cleanup(&root) {
                Ok(()) => Err(error),
                Err(cleanup) => Err(format!("{error}; private stage {path} not fully cleaned: {cleanup}")),
            };
        }
        println!("wang-aot: published native generation {}", output.display());
        Ok(())
    }

    #[cfg(feature = "win64-stock-deadline-native")]
    mod stock_deadline;
    #[cfg(test)]
    mod tests;
}
