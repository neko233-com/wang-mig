//! Self-contained binary bundles for `wang build-bin`.
//!
//! The output is the current Wang runtime executable followed by a `.wanglib`
//! payload and a fixed trailer. No C/C++ compiler, linker or any
//! sibling runtime file is involved: the bundle only reads `current_exe()`
//! at startup. The runtime detects its own trailer and executes the embedded
//! program on the interpreter, so the Cranelift native path
//! remains the native-performance backend.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const MAGIC: &[u8; 16] = b"WANGBIN\x01\0\0\0\0\0\0\0\0";
const LENGTH_SIZE: u64 = 8;
const TRAILER_SIZE: u64 = LENGTH_SIZE + 16;

/// Return the embedded `.wanglib` payload when this executable is a bundle.
/// `Ok(None)` means this is a plain runtime; a malformed trailer is an error so
/// a damaged bundle cannot silently fall back to CLI behavior.
pub fn embedded_payload() -> Result<Option<Vec<u8>>, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("cannot locate the running executable: {}", e))?;
    read_payload(&exe).map_err(|error| format!("invalid embedded payload: {}", error))
}

fn create_staging(out: &Path) -> io::Result<(PathBuf, File)> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    for _ in 0..64 {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = out.with_file_name(format!(".wangbin-{}-{}.tmp", std::process::id(), id));
        if path == out {
            continue;
        }
        match File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "no free bundle staging path"))
}

/// Copy only the original runtime prefix, then append one payload and trailer.
pub fn write_bundle(runtime: &Path, payload: &[u8], out: &Path) -> Result<u64, String> {
    if runtime == out {
        return Err("build-bin output must differ from the running runtime".to_string());
    }
    if payload.is_empty() {
        return Err("cannot bundle an empty payload".into());
    }
    let mut source =
        File::open(runtime).map_err(|e| format!("cannot read {}: {}", runtime.display(), e))?;
    let mut runtime_len = source
        .metadata()
        .map_err(|e| format!("cannot stat {}: {}", runtime.display(), e))?
        .len();
    // Older builds could stack several trailers. Each valid layer removes
    // at least one payload byte and the trailer; do not load old payloads.
    while let Some((start, _)) = payload_bounds(&mut source, runtime_len)? {
        runtime_len = start;
    }
    if runtime_len == 0 {
        return Err("missing runtime before bundle payload".into());
    }
    source.rewind().map_err(|e| format!("cannot rewind runtime: {e}"))?;
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {}", parent.display(), e))?;
    }
    let (temporary, mut target) = create_staging(out)
        .map_err(|e| format!("cannot stage {}: {}", out.display(), e))?;
    let result = (|| {
        let mut prefix = (&mut source).take(runtime_len);
        let copied = io::copy(&mut prefix, &mut target)
            .map_err(|e| format!("cannot copy runtime: {}", e))?;
        if copied != runtime_len {
            return Err("runtime was truncated while copying".into());
        }
        target
            .write_all(payload)
            .map_err(|e| format!("cannot append payload: {}", e))?;
        target
            .write_all(&(payload.len() as u64).to_le_bytes())
            .map_err(|e| format!("cannot write payload length: {}", e))?;
        target
            .write_all(MAGIC)
            .map_err(|e| format!("cannot write bundle magic: {}", e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = source.metadata()
                .map_err(|e| format!("cannot stat {}: {}", runtime.display(), e))?
                .permissions().mode() & 0o777;
            target.set_permissions(fs::Permissions::from_mode(mode))
                .map_err(|e| format!("cannot make {} executable: {}", out.display(), e))?;
        }
        target
            .sync_all()
            .map_err(|e| format!("cannot flush bundle: {}", e))?;
        let size = target.metadata().map_err(|e| format!("cannot stat bundle: {}", e))?.len();
        drop(target);
        fs::rename(&temporary, out)
            .map_err(|e| format!("cannot replace {}: {}", out.display(), e))?;
        Ok(size)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Locate the payload (offset, length) at a prefix boundary. A matching
/// magic commits to the trailer format; malformed lengths are not plain data.
fn payload_bounds(file: &mut File, end: u64) -> Result<Option<(u64, u64)>, String> {
    let Some(available) = end.checked_sub(TRAILER_SIZE) else {
        return Ok(None);
    };
    file.seek(SeekFrom::Start(available))
        .map_err(|e| format!("cannot seek trailer: {}", e))?;
    let mut length_bytes = [0u8; 8];
    file.read_exact(&mut length_bytes)
        .map_err(|e| format!("cannot read payload length: {}", e))?;
    let mut magic = [0u8; 16];
    file.read_exact(&mut magic)
        .map_err(|e| format!("cannot read bundle magic: {}", e))?;
    if &magic != MAGIC {
        return Ok(None);
    }
    let payload_len = u64::from_le_bytes(length_bytes);
    if payload_len == 0 || payload_len > available {
        return Err(format!(
            "payload length {} exceeds executable payload area {}",
            payload_len, available
        ));
    }
    Ok(Some((available - payload_len, payload_len)))
}

fn read_payload(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let mut file =
        File::open(path).map_err(|e| format!("cannot read {}: {}", path.display(), e))?;
    let total = file
        .metadata()
        .map_err(|e| format!("cannot stat {}: {}", path.display(), e))?
        .len();
    let Some((start, payload_len)) = payload_bounds(&mut file, total)? else {
        return Ok(None);
    };
    let payload_len =
        usize::try_from(payload_len).map_err(|_| "payload length does not fit usize".to_string())?;
    file.seek(SeekFrom::Start(start))
        .map_err(|e| format!("cannot seek payload: {}", e))?;
    let mut payload = vec![0u8; payload_len];
    file.read_exact(&mut payload)
        .map_err(|e| format!("cannot read payload: {}", e))?;
    Ok(Some(payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_file(name: &str) -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("wang-bin-{}-{stamp}-{id}-{name}", std::process::id()))
    }

    #[test]
    fn concurrent_bundles_do_not_share_staging_files() {
        let dir = temp_file("parallel");
        fs::create_dir(&dir).unwrap();
        let runtime = dir.join("runtime");
        let sentinel = dir.join("app.wangbin.tmp");
        fs::write(&runtime, b"runtime").unwrap();
        fs::write(&sentinel, b"existing").unwrap();
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for name in ["app.exe", "app.bin"] {
                let (runtime, barrier, out) = (&runtime, &barrier, dir.join(name));
                scope.spawn(move || {
                    barrier.wait();
                    write_bundle(runtime, name.as_bytes(), &out).unwrap();
                });
            }
        });
        for name in ["app.exe", "app.bin"] {
            let path = dir.join(name);
            assert_eq!(read_payload(&path).unwrap().unwrap(), name.as_bytes());
            fs::remove_file(path).unwrap();
        }
        assert_eq!(fs::read(&sentinel).unwrap(), b"existing");
        fs::remove_file(sentinel).unwrap();
        fs::remove_file(runtime).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn failed_replace_removes_only_its_staging_file() {
        let dir = temp_file("failed");
        fs::create_dir(&dir).unwrap();
        let runtime = dir.join("runtime");
        let destination = dir.join("app");
        fs::write(&runtime, b"runtime").unwrap();
        fs::create_dir(&destination).unwrap();
        assert!(write_bundle(&runtime, b"payload", &destination).is_err());
        fs::remove_dir(destination).unwrap();
        fs::remove_file(runtime).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn bundle_trailer_round_trips() {
        let runtime = temp_file("runtime.exe");
        let output = temp_file("app.exe");
        fs::write(&runtime, b"runtime-image").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&runtime, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let payload = b"WANGWBC1\x01{\"format\":\"wanglib/1\"}";
        let size = write_bundle(&runtime, payload, &output).unwrap();
        assert!(size > payload.len() as u64);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&output).unwrap().permissions().mode();
            assert_ne!(mode & 0o111, 0, "bundle must stay executable");
        }
        let found = read_payload(&output).unwrap().expect("payload");
        assert_eq!(found, payload);
        let _ = fs::remove_file(&runtime);
        let _ = fs::remove_file(&output);
    }

    #[test]
    fn plain_runtime_has_no_payload() {
        let runtime = temp_file("plain.exe");
        fs::write(&runtime, b"plain-runtime").unwrap();
        assert!(read_payload(&runtime).unwrap().is_none());
        let _ = fs::remove_file(&runtime);
    }

    #[test]
    fn corrupt_trailer_is_rejected() {
        let runtime = temp_file("corrupt.exe");
        let mut bytes = b"runtime-image".to_vec();
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(MAGIC);
        fs::write(&runtime, bytes).unwrap();
        assert!(read_payload(&runtime).is_err());
        let _ = fs::remove_file(&runtime);
    }

    #[test]
    fn binary_payload_round_trips_byte_for_byte() {
        // The payload is an opaque `.wanglib` archive; it may contain NUL
        // bytes and non-UTF8 data. The bundle must preserve every byte.
        let runtime = temp_file("runtime.bin");
        let output = temp_file("app.bin");
        fs::write(&runtime, b"runtime-image").unwrap();
        let payload: Vec<u8> = (0..=255u16).map(|v| (v % 256) as u8).collect();
        write_bundle(&runtime, &payload, &output).unwrap();
        let found = read_payload(&output).unwrap().expect("payload");
        assert_eq!(found, payload);
        let _ = fs::remove_file(&runtime);
        let _ = fs::remove_file(&output);
    }

    #[test]
    fn bundle_refuses_to_overwrite_the_runtime_in_place() {
        let runtime = temp_file("same.exe");
        fs::write(&runtime, b"runtime-image").unwrap();
        let result = write_bundle(&runtime, b"payload", &runtime);
        assert!(result.is_err(), "in-place bundle must be rejected");
        let _ = fs::remove_file(&runtime);
    }

    #[test]
    fn zero_length_payload_with_magic_is_rejected() {
        let runtime = temp_file("zero.exe");
        let mut bytes = b"runtime-image".to_vec();
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(MAGIC);
        fs::write(&runtime, bytes).unwrap();
        let err = read_payload(&runtime).unwrap_err();
        assert!(err.contains("payload length"), "got: {err}");
        let _ = fs::remove_file(&runtime);
    }

    #[test]
    fn bundling_a_bundle_replaces_the_old_trailer() {
        let runtime = temp_file("runtime.exe");
        let first = temp_file("first.exe");
        let second = temp_file("second.exe");
        let direct = temp_file("direct.exe");
        let plain = [b"runtime-image".as_slice(), MAGIC, b"ordinary-tail"].concat();
        fs::write(&runtime, &plain).unwrap();
        let old = b"previous-source-marker";
        write_bundle(&runtime, old, &first).unwrap();
        let latest = b"second-payload-longer";
        let size = write_bundle(&runtime, latest, &direct).unwrap();
        assert_eq!(size, (plain.len() + latest.len()) as u64 + TRAILER_SIZE);
        let expected = fs::read(&direct).unwrap();
        assert!(expected.starts_with(&plain));
        assert_eq!(read_payload(&direct).unwrap().unwrap(), latest);

        assert!(!expected.windows(old.len()).any(|bytes| bytes == old));

        // Simulate the old writer, which appended to the entire bundle.
        let prior = fs::read(&first).unwrap();
        let stacked = [prior.as_slice(), old, &(old.len() as u64).to_le_bytes(), MAGIC].concat();
        for prior in [prior, stacked] {
            fs::write(&first, &prior).unwrap();
            assert_eq!(write_bundle(&first, latest, &second).unwrap(), size);
            assert_eq!(fs::read(&second).unwrap(), expected);
            assert_eq!(fs::read(&first).unwrap(), prior);
        }
        for path in [runtime, first, second, direct] {
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn invalid_rebundle_input_never_stages_or_replaces_the_destination() {
        let dir = temp_file("bad-runtime");
        fs::create_dir(&dir).unwrap();
        let runtime = dir.join("runtime");
        let out = dir.join("app");
        fs::write(&out, b"previous-output").unwrap();
        let framed = |data: &[u8], length: u64| {
            [data, &length.to_le_bytes(), MAGIC].concat()
        };
        let corrupt = framed(b"runtime", u64::MAX);
        let nested = framed(&[corrupt.as_slice(), b"old"].concat(), 3);
        for bytes in [vec![], framed(b"runtime", 0), framed(b"only", 4), corrupt, nested] {
            fs::write(&runtime, bytes).unwrap();
            assert!(write_bundle(&runtime, b"new", &out).is_err());
            assert_eq!(fs::read(&out).unwrap(), b"previous-output");
            assert!(write_bundle(&runtime, b"new", &dir.join("absent/app")).is_err());
            assert!(!dir.join("absent").exists());
        }
        fs::write(&runtime, b"runtime").unwrap();
        assert!(write_bundle(&runtime, b"", &out).is_err());
        assert_eq!(fs::read(&out).unwrap(), b"previous-output");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_file(runtime).unwrap();
        fs::remove_file(out).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn trailer_alone_is_not_a_bundle() {
        let tiny = temp_file("tiny.exe");
        fs::write(&tiny, &MAGIC[..]).unwrap();
        assert!(read_payload(&tiny).unwrap().is_none());
        let _ = fs::remove_file(&tiny);
    }
}
