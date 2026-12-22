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

    pub fn parse_tag(tag: &str) -> Result<Self, String> {
        match tag {
            "app" => Ok(Self::App),
            "server" => Ok(Self::Server),
            "android" => Ok(Self::Android),
            "ios" => Ok(Self::Ios),
            _ => Err(format!("unsupported `.wanglib` target `{tag}`")),
        }
    }

    /// The public build-lib command accepts case-insensitive server/mobile
    /// names, but not the internal bundled-app deployment.
    pub fn parse_library_option(value: &str) -> Result<Self, String> {
        let value = value.to_ascii_lowercase();
        if let Ok(target @ (Self::Server | Self::Android | Self::Ios)) = Self::parse_tag(&value) {
            return Ok(target);
        }
        Err(format!(
            "unsupported `.wanglib` target `{value}`; use server, android or ios"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
