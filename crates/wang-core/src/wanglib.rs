//! Active Wang archive support: deployment targets, WBC watch observation and
//! the narrow native-session report commit helper.
//!
//! Legacy `WANGLIB\x01` source archives and `WANGLIB\x02` cold frames have been
//! removed from production. The only released archive container is
//! `WANGWBC1` (`wanglib/1` / `wbc/1`) in `crate::hybrid::container`.

use std::path::Path;

#[cfg(windows)]
mod sidecar;
mod target;
mod watch;
pub use target::ArchiveTarget;
pub use watch::WbcArchiveWatch;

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
