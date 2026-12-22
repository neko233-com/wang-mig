//! WBC archive content observation for hot reload.
//!
//! The watcher validates complete `WANGWBC1` images and only replaces the
//! observed fingerprint after a candidate decodes successfully.

use std::fs;
use std::path::Path;

use sha2::{Digest, Sha256};

type Fingerprint = [u8; 32];

/// WBC archive observer: validates `wanglib/1` bytes before returning a new generation.
pub struct WbcArchiveWatch {
    observed: Fingerprint,
}

impl WbcArchiveWatch {
    /// Read and validate the initial WBC archive.
    pub fn open(path: &Path) -> Result<(Vec<u8>, Self), String> {
        let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        crate::hybrid::Lib2Image::decode(&bytes)
            .map_err(|error| format!("{}: WBC archive rejected: {error}", path.display()))?;
        let observed = Sha256::digest(&bytes).into();
        Ok((bytes, Self { observed }))
    }

    /// Poll for a changed, valid WBC archive. Invalid or partial bytes never
    /// replace the previously observed fingerprint.
    pub fn poll(&mut self, path: &Path) -> Result<Option<Vec<u8>>, String> {
        let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        let digest: Fingerprint = Sha256::digest(&bytes).into();
        if digest == self.observed {
            return Ok(None);
        }
        crate::hybrid::Lib2Image::decode(&bytes)
            .map_err(|error| format!("{}: WBC archive rejected: {error}", path.display()))?;
        self.observed = digest;
        Ok(Some(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn wbc_archive_watch_accepts_only_changed_valid_images() {
        let project = crate::driver::build_sources(
            "main.wang",
            &[("main.wang".into(), "pub fn add(a: int, b: int) -> int { return a + b; }\nfn main() {}\n".into())],
        )
        .unwrap();
        let build = crate::driver::Build::from_checked(project, std::path::PathBuf::from("."), "demo", "0.0.0");
        let (_image, first, _report) = crate::hybrid::build::build_lib2(&build, crate::wanglib::ArchiveTarget::Server)
            .unwrap();
        let dir = std::env::temp_dir().join(format!("wang-wbc-watch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("app.wanglib");
        fs::write(&path, &first).unwrap();
        let (initial, mut watch) = WbcArchiveWatch::open(&path).unwrap();
        assert_eq!(initial, first);
        assert_eq!(watch.poll(&path).unwrap(), None);
        fs::write(&path, b"WANGWBC1partial").unwrap();
        assert!(watch.poll(&path).is_err());
        fs::write(&path, b"WANGLIB\x01{}").unwrap();
        assert!(watch.poll(&path).is_err());
        let second_project = crate::driver::build_sources(
            "main.wang",
            &[("main.wang".into(), "pub fn add(a: int, b: int) -> int { return a * b; }\nfn main() {}\n".into())],
        )
        .unwrap();
        let second_build = crate::driver::Build::from_checked(second_project, std::path::PathBuf::from("."), "demo", "0.0.0");
        let (_image, second, _report) = crate::hybrid::build::build_lib2(&second_build, crate::wanglib::ArchiveTarget::Server)
            .unwrap();
        fs::write(&path, &second).unwrap();
        assert_eq!(watch.poll(&path).unwrap(), Some(second));
        let _ = fs::remove_dir_all(&dir);
    }
}
