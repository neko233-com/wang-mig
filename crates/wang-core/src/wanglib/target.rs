//! Archive deployment policy is not a CPU, object format, or SDK target.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchiveTarget {
    /// Embedded payload of a self-contained VM application.
    App,
    Server,
    Android,
    Ios,
}

impl ArchiveTarget {
    pub const fn tag(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Server => "server",
            Self::Android => "android",
            Self::Ios => "ios",
        }
    }

    /// The ABI-2 wire and existing exact-target Rust APIs are case-sensitive.
    pub fn parse_tag(tag: &str) -> Result<Self, String> {
        match tag {
            "app" => Ok(Self::App),
            "server" => Ok(Self::Server),
            "android" => Ok(Self::Android),
            "ios" => Ok(Self::Ios),
            _ => Err(format!("unsupported `.wanglib` target `{tag}`")),
        }
    }

    /// The public build-lib command has always accepted case-insensitive
    /// server/mobile names, but not the internal bundled-app deployment.
    pub fn parse_library_option(value: &str) -> Result<Self, String> {
        let value = value.to_ascii_lowercase();
        if let Ok(target @ (Self::Server | Self::Android | Self::Ios)) = Self::parse_tag(&value) {
            return Ok(target);
        }
        Err(format!(
            "unsupported `.wanglib` target `{value}`; use server, android or ios"
        ))
    }

    pub(crate) const fn requires_mobile_checks(self) -> bool {
        matches!(self, Self::Android | Self::Ios)
    }
}

/// Choose the consumption policy explicitly without conflating it with the
/// machine running the VM. On a mobile host, the physical constraint still
/// applies first, even when the caller requests an exact deployment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchiveConsumer {
    Interpreter,
    NativePlugin,
    Exact(ArchiveTarget),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HostSystem {
    Windows,
    Linux,
    Macos,
    Android,
    Ios,
    Other,
}

impl HostSystem {
    fn from_os(os: &str) -> Self {
        match os {
            "windows" => Self::Windows,
            "linux" => Self::Linux,
            "macos" => Self::Macos,
            "android" => Self::Android,
            "ios" => Self::Ios,
            _ => Self::Other,
        }
    }

    const fn physical_target(self) -> Option<ArchiveTarget> {
        match self {
            Self::Android => Some(ArchiveTarget::Android),
            Self::Ios => Some(ArchiveTarget::Ios),
            _ => None,
        }
    }
}

impl ArchiveConsumer {
    pub(crate) fn check_current_host(self, found: ArchiveTarget) -> Result<(), String> {
        self.check(HostSystem::from_os(std::env::consts::OS), found)
    }

    fn check(self, host: HostSystem, found: ArchiveTarget) -> Result<(), String> {
        let physical = host.physical_target();
        let requested = match self {
            Self::Interpreter => None,
            Self::NativePlugin => Some(physical.unwrap_or(ArchiveTarget::Server)),
            Self::Exact(target) => Some(target),
        };
        for required in [physical, requested].into_iter().flatten() {
            if required != found {
                return Err(format!(
                    "E_ARCHIVE_TARGET: expected {}, found {}",
                    required.tag(),
                    found.tag()
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_target_desktop_inspection_and_plugin_are_distinct() {
        for os in ["windows", "linux", "macos"] {
            let host = HostSystem::from_os(os);
            for tag in ["app", "server", "android", "ios"] {
                let target = ArchiveTarget::parse_tag(tag).unwrap();
                assert_eq!(tag, target.tag());
                assert!(ArchiveConsumer::Interpreter.check(host, target).is_ok());
                assert!(ArchiveConsumer::Exact(target).check(host, target).is_ok());
                assert_eq!(
                    ArchiveConsumer::NativePlugin.check(host, target).is_ok(),
                    target == ArchiveTarget::Server,
                );
            }
        }
    }

    #[test]
    fn archive_target_physical_mobile_precedes_exact_intent() {
        for (os, local, foreign) in [
            ("android", ArchiveTarget::Android, ArchiveTarget::Ios),
            ("ios", ArchiveTarget::Ios, ArchiveTarget::Android),
        ] {
            let host = HostSystem::from_os(os);
            assert!(ArchiveConsumer::NativePlugin.check(host, local).is_ok());
            assert!(ArchiveConsumer::Interpreter.check(host, local).is_ok());
            assert_eq!(
                ArchiveConsumer::Exact(foreign)
                    .check(host, foreign)
                    .unwrap_err(),
                format!(
                    "E_ARCHIVE_TARGET: expected {}, found {}",
                    local.tag(),
                    foreign.tag()
                ),
            );
            assert_eq!(
                ArchiveConsumer::Exact(foreign)
                    .check(host, local)
                    .unwrap_err(),
                format!(
                    "E_ARCHIVE_TARGET: expected {}, found {}",
                    foreign.tag(),
                    local.tag()
                ),
            );
        }
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn archive_target_decoder_rejects_abi_and_role_before_source() {
        use crate::wanglib::{open_bytes_for, open_bytes_for_consumer, ABI_VERSION, MAGIC};
        fn write(abi: u32, target: &str, source: &str) -> Vec<u8> {
            let mut image = MAGIC.to_vec();
            let header = serde_json::json!({
                "format": "wanglib/1",
                "abi": abi, "name": "main", "version": "1", "entry": "main.wang",
                "target": target, "files": [{ "name": "main.wang", "source": source }],
            });
            image.extend(serde_json::to_vec(&header).unwrap());
            image
        }
        let read = |image: &[u8]| open_bytes_for_consumer(image, ArchiveConsumer::NativePlugin);
        let bad_abi = write(ABI_VERSION + 1, "invalid", "fn main(");
        assert!(read(&bad_abi)
            .err()
            .unwrap()
            .contains(&format!("ABI {} is not supported", ABI_VERSION + 1)));
        let bad_tag = write(ABI_VERSION, "windows", "fn main(");
        assert_eq!(
            read(&bad_tag).err().unwrap(),
            "unsupported `.wanglib` target `windows`"
        );
        let wrong_role = write(ABI_VERSION, "android", "fn main(");
        assert_eq!(
            read(&wrong_role).err().unwrap(),
            "E_ARCHIVE_TARGET: expected server, found android",
        );
        assert!(open_bytes_for(&wrong_role, "android")
            .err()
            .unwrap()
            .contains("main.wang"));
    }

    #[test]
    fn archive_target_wire_and_cli_names_remain_different() {
        assert_eq!(
            ArchiveTarget::parse_library_option("AnDrOiD").unwrap(),
            ArchiveTarget::Android,
        );
        assert!(ArchiveTarget::parse_library_option("APP").is_err());
        for tag in [
            "Android",
            "windows",
            "x86_64-pc-windows-msvc",
            "linux",
            "macos",
            " ios",
        ] {
            assert!(ArchiveTarget::parse_tag(tag).is_err(), "{tag}");
        }
    }
}
