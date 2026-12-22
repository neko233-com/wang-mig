use std::fs::File;
use std::io::Read;
use std::path::Path;

use super::{map_io_err, SysErr};

const MAX_BYTES: i64 = 1_048_576;
const HEX: &[u8; 16] = b"0123456789abcdef";

pub(super) struct Limit(usize);

impl Limit {
    pub(super) fn checked(value: i64, path: &str) -> Result<Self, SysErr> {
        if !(0..=MAX_BYTES).contains(&value) {
            return Err(failure("InvalidLimit", "file byte limit must be 0..1048576", path));
        }
        Ok(Self(value as usize))
    }
}

fn failure(kind: &'static str, message: &str, path: &str) -> SysErr {
    SysErr { kind, message: message.into(), path: path.into() }
}

// Keep unknown ABIs closed: openat flags differ even between Linux targets.
#[cfg(not(any(windows, target_os = "macos",
    all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))
)))]
pub(super) fn open(_root: &Path, _path: &Path, input: &str) -> Result<File, SysErr> {
    Err(failure("Unsupported", "bounded file reads unavailable on this host", input))
}

#[cfg(any(target_os = "macos",
    all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(super) fn open(root: &Path, path: &Path, input: &str) -> Result<File, SysErr> {
    use std::ffi::{c_char, c_int, CString};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::Component;

    extern "C" {
        fn openat(dirfd: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    }
    // Platform fcntl.h. O_RDONLY is zero. Never create or truncate a file.
    #[cfg(target_os = "macos")]
    const COMMON: c_int = 0x01000000 | 0x100; // O_CLOEXEC | O_NOFOLLOW
    #[cfg(target_os = "macos")]
    const DIRECTORY: c_int = 0x00100000;
    #[cfg(target_os = "macos")]
    const LEAF: c_int = 0x4 | 0x00020000; // O_NONBLOCK | O_NOCTTY
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    const COMMON: c_int = 0x80000 | 0x20000;
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    const DIRECTORY: c_int = 0x10000;
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    const COMMON: c_int = 0x80000 | 0x8000;
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    const DIRECTORY: c_int = 0x4000;
    #[cfg(target_os = "linux")]
    const LEAF: c_int = 0x800 | 0x100;

    // resolve() already checked the normalized path and canonical ancestry.
    // Also anchor it to the original sandbox spelling and reject non-files
    // before opening. The same checks on the held leaf remain authoritative.
    let redirect = || failure("SandboxViolation", "cannot follow a sandbox redirect", input);
    let invalid = || failure("InvalidPath", "bounded read needs a regular file", input);
    let io = |e| map_io_err(&e, input);
    if !root.is_absolute() || !path.starts_with(root) || path == root {
        return Err(redirect());
    }
    let before = std::fs::symlink_metadata(path).map_err(io)?;
    if before.is_symlink() { return Err(redirect()); }
    if !before.is_file() { return Err(invalid()); }

    // Walk the entire canonical ancestor chain, including the sandbox root.
    // Each open resolves exactly one name relative to a still-held directory.
    let mut held = File::open("/").map_err(io)?;
    let mut parts = path.components().skip(1).peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(segment) = part else { return Err(redirect()); };
        let name = CString::new(segment.as_bytes()).map_err(|_| invalid())?;
        let leaf = parts.peek().is_none();
        let flags = COMMON | if leaf { LEAF } else { DIRECTORY };
        // SAFETY: parent and terminated name are live through openat. No mode
        // argument is needed since O_CREAT and O_TMPFILE are never requested.
        let fd = unsafe { openat(held.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 { return Err(io(std::io::Error::last_os_error())); }
        // SAFETY: successful openat transfers a fresh descriptor to File.
        held = unsafe { File::from_raw_fd(fd) };
    }
    let after = held.metadata().map_err(io)?;
    if !after.is_file() { return Err(invalid()); }
    if before.dev() != after.dev() || before.ino() != after.ino() { return Err(redirect()); }
    Ok(held)
}

#[cfg(windows)]
pub(super) fn open(_root: &Path, path: &Path, input: &str) -> Result<File, SysErr> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        if !super::windows_file_lock::is_plain_local(path) {
            return Err(failure("InvalidPath", "bounded read needs a plain local file", input));
        }
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(|e| map_io_err(&e, input))?;
    let meta = file.metadata().map_err(|e| map_io_err(&e, input))?;
    {
        use std::os::windows::fs::MetadataExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileType, FILE_TYPE_DISK, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(failure("SandboxViolation", "cannot follow a sandbox redirect", input));
        }
        // SAFETY: this inspects the handle owned by file, which is live.
        if unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK {
            return Err(failure("InvalidPath", "bounded read needs a plain local file", input));
        }
    }
    if !meta.is_file() {
        return Err(failure("InvalidPath", "bounded read needs a plain local file", input));
    }
    Ok(file)
}

// No pathname reopen, bulk read, text conversion, or partial success. Hex is
// the existing JSON-envelope carrier, not a second unbounded input buffer.
pub(super) fn read_hex(input: &mut impl Read, limit: Limit, path: &str) -> Result<String, SysErr> {
    let max = limit.0;
    let mut output = String::new();
    output.try_reserve_exact(max * 2).map_err(|_| {
        failure("IoError", "bounded file buffer allocation failed", path)
    })?;
    let mut scratch = [0u8; 4096];
    let mut total = 0;
    while total < max {
        let want = (max - total).min(scratch.len());
        let got = input.read(&mut scratch[..want]).map_err(|e| map_io_err(&e, path))?;
        if got > want {
            return Err(failure("IoError", "file returned an invalid read length", path));
        }
        if got == 0 {
            return Ok(output);
        }
        for byte in &scratch[..got] {
            output.push(HEX[usize::from(*byte >> 4)] as char);
            output.push(HEX[usize::from(*byte & 15)] as char);
        }
        total += got;
    }
    // A file of exactly max bytes must succeed. Retain no byte from the probe.
    if input.read(&mut scratch[..1]).map_err(|e| map_io_err(&e, path))? != 0 {
        return Err(failure("LimitExceeded", "file exceeds the byte limit", path));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use std::io::{self, Cursor, Read};

    use super::{read_hex, Limit};

    #[cfg(any(target_os = "macos", all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))))]
    #[test]
    fn limited_file_read_uses_held_regular_file_and_rejects_redirects() {
        use std::fs;
        use std::os::unix::fs::symlink;
        use std::time::{SystemTime, UNIX_EPOCH};

        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
        }

        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let base = std::env::temp_dir().canonicalize().unwrap()
            .join(format!("wang-bounded-{}-{nonce}", std::process::id()));
        fs::create_dir(&base).unwrap();
        let root = Scratch(base);
        let dir = root.0.join("角色");
        fs::create_dir(&dir).unwrap();
        let file = dir.join("data");
        fs::write(&file, [0, 255]).unwrap();
        let mut held = super::open(&root.0, &file, "角色/data")
            .unwrap_or_else(|e| panic!("{}: {}", e.kind, e.message));
        fs::rename(&file, dir.join("previous")).unwrap();
        fs::write(&file, [42]).unwrap();
        assert!(matches!(read_hex(&mut held, Limit(2), "角色/data"), Ok(s) if s == "00ff"));
        assert!(super::open(&root.0, &dir, "角色").is_err());
        let other = root.0.join("other");
        fs::write(&other, [42]).unwrap();
        assert!(matches!(super::open(&dir, &other, "other"),
            Err(e) if e.kind == "SandboxViolation"));
        symlink(&file, dir.join("alias")).unwrap();
        symlink(&dir, root.0.join("link")).unwrap();
        for name in ["角色/alias", "link/data"] {
            assert!(super::open(&root.0, &root.0.join(name), name).is_err());
        }
    }

    #[test]
    fn limited_file_read_uses_one_handle_and_at_most_one_extra_byte() {
        let file = [0, 0xff, 0xa6, 0x5a, 0x2b];
        let mut exact = Cursor::new(file);
        assert!(matches!(read_hex(&mut exact, Limit(5), "level"), Ok(s) if s == "00ffa65a2b"));
        assert_eq!(exact.position(), 5);

        let mut excessive = Cursor::new(file);
        assert!(matches!(read_hex(&mut excessive, Limit(3), "level"),
            Err(err) if err.kind == "LimitExceeded" && err.path == "level"));
        assert_eq!(excessive.position(), 4);

        let mut empty = Cursor::new([] as [u8; 0]);
        assert!(matches!(read_hex(&mut empty, Limit(0), "level"), Ok(s) if s.is_empty()));
        let mut zero = Cursor::new(file);
        assert!(matches!(read_hex(&mut zero, Limit(0), "level"),
            Err(err) if err.kind == "LimitExceeded"));
        assert_eq!(zero.position(), 1);
        for bad in [-1, 1_048_577, i64::MAX] {
            assert!(matches!(Limit::checked(bad, "level"), Err(err) if err.kind == "InvalidLimit"));
        }

        struct Fault(bool);
        impl Read for Fault {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                if self.0 {
                    return Err(io::Error::other("synthetic bounded stream failure"));
                }
                self.0 = true;
                out[0] = 0xff;
                Ok(1)
            }
        }
        for budget in [1, 5] {
            // Fail during the EOF probe or a short read's continuation.
            assert!(matches!(read_hex(&mut Fault(false), Limit(budget), "level"),
                Err(err) if err.kind == "IoError"));
        }
        let mut across = Cursor::new(vec![0xaa; 4097]);
        assert!(matches!(read_hex(&mut across, Limit(4097), "level"),
            Ok(s) if s == "aa".repeat(4097)));
    }
}
