use std::path::Path;
use target_lexicon::{Architecture, Environment, OperatingSystem, Triple};

/// Known short names for the five active native deployment platforms. A
/// catalog entry describes configuration; it is not a platform test result.
#[derive(Debug)]
pub struct NativeTarget {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub triple: &'static str,
    pub platform: &'static str,
    pub sdk: Option<&'static str>,
}

pub static NATIVE_TARGETS: &[NativeTarget] = &[
    NativeTarget {
        name: "windows",
        aliases: &["win", "win64"],
        triple: "x86_64-pc-windows-msvc",
        platform: "windows",
        sdk: None,
    },
    NativeTarget {
        name: "windows-gnu",
        aliases: &["win-gnu", "mingw"],
        triple: "x86_64-pc-windows-gnu",
        platform: "windows",
        sdk: None,
    },
    NativeTarget {
        name: "windows-arm64",
        aliases: &["win-arm64"],
        triple: "aarch64-pc-windows-msvc",
        platform: "windows",
        sdk: None,
    },
    NativeTarget {
        name: "linux",
        aliases: &[],
        triple: "x86_64-unknown-linux-musl",
        platform: "linux",
        sdk: None,
    },
    NativeTarget {
        name: "linux-arm64",
        aliases: &[],
        triple: "aarch64-unknown-linux-musl",
        platform: "linux",
        sdk: None,
    },
    NativeTarget {
        name: "macos",
        aliases: &["darwin", "osx"],
        triple: "aarch64-apple-darwin",
        platform: "macos",
        sdk: None,
    },
    NativeTarget {
        name: "macos-x64",
        aliases: &[],
        triple: "x86_64-apple-darwin",
        platform: "macos",
        sdk: None,
    },
    NativeTarget {
        name: "android",
        aliases: &[],
        triple: "aarch64-linux-android",
        platform: "android",
        sdk: Some("ndk"),
    },
    NativeTarget {
        name: "android-x64",
        aliases: &[],
        triple: "x86_64-linux-android",
        platform: "android",
        sdk: Some("ndk"),
    },
    NativeTarget {
        name: "ios",
        aliases: &[],
        triple: "aarch64-apple-ios",
        platform: "ios",
        sdk: Some("xcode"),
    },
];

pub fn parse_target(raw: &str) -> Result<Triple, String> {
    let text = NATIVE_TARGETS
        .iter()
        .find(|target| target.name == raw || target.aliases.contains(&raw))
        .map_or(raw, |target| target.triple);
    text.parse::<Triple>()
        .map_err(|e| format!("invalid AOT target `{}`: {}", raw, e))
}

pub(crate) fn is_win64_msvc(target: &Triple) -> bool {
    // The freestanding Win64 runtime and in-tree PE linker use the Windows
    // x64 ABI and COFF/PE format; both the MSVC and GNU spellings of that
    // target are served by the same host-independent path.
    target.operating_system == OperatingSystem::Windows
        && target.architecture == Architecture::X86_64
        && matches!(target.environment, Environment::Msvc | Environment::Gnu)
}

pub(crate) fn target_label(target: &Triple) -> String {
    target
        .to_string()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect()
}

pub(crate) fn compiler_from(
    target: &Triple,
    mut read: impl FnMut(&str) -> Option<String>,
) -> Option<(String, String)> {
    for name in [
        "TARGET_CC".to_string(),
        format!("CC_{}", target_label(target)),
    ] {
        if let Some(value) = read(&name).filter(|value| !value.trim().is_empty()) {
            return Some((name, value));
        }
    }
    None
}

pub(crate) fn target_cc(target: &Triple) -> String {
    compiler_from(target, |name| std::env::var(name).ok())
        .map(|(_, value)| value)
        .unwrap_or_else(|| "cc".to_string())
}

/// Whether the selected C driver is a clang-family compiler. Apple Command
/// Line Tools expose `cc` and `clang` as sibling wrappers; treat the macOS
/// default `cc` as clang so `--target` cross-arch selection applies.
pub(crate) fn is_clang_family(cc: &str) -> bool {
    if cc.contains("clang") {
        return true;
    }
    let base = Path::new(cc).file_stem().and_then(|s| s.to_str()).unwrap_or(cc);
    cfg!(target_os = "macos") && (base == "cc" || base == "clang")
}

/// Read only the selection used by the actual native linker. Never run a C
/// compiler, inspect an alternative SDK, or disclose environment values.
#[derive(Debug, PartialEq, Eq)]
pub enum TargetTooling {
    InTreePe,
    HostToolchain,
    ConfiguredCrossCompiler(String),
    DefaultCrossCompiler,
}

pub fn target_tooling(raw: &str) -> Result<TargetTooling, String> {
    let target = parse_target(raw)?;
    let host = Triple::host();
    // The in-tree PE linker is host-independent: whenever the target is Win64
    // MSVC it links the embedded freestanding runtime without an external
    // compiler. `WANG_AOT_CC` is the explicit hosted-MSVC override for a
    // Windows host only; cross hosts never use it.
    if is_win64_msvc(&target)
        && (target != host || std::env::var("WANG_AOT_CC").is_err())
    {
        return Ok(TargetTooling::InTreePe);
    }
    if target == host {
        return Ok(TargetTooling::HostToolchain);
    }
    Ok(
        match compiler_from(&target, |name| std::env::var(name).ok()) {
            Some((name, _)) => TargetTooling::ConfiguredCrossCompiler(name),
            None => TargetTooling::DefaultCrossCompiler,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn catalog_has_unique_aliases_and_exact_platform_scope() {
        let mut names = BTreeSet::new();
        let mut platforms = BTreeSet::new();
        for row in NATIVE_TARGETS {
            let triple = row.triple.parse::<Triple>().unwrap();
            platforms.insert(row.platform);
            for name in std::iter::once(row.name).chain(row.aliases.iter().copied()) {
                assert!(names.insert(name));
                assert_eq!(parse_target(name).unwrap(), triple);
            }
        }
        assert_eq!(
            platforms,
            BTreeSet::from(["windows", "linux", "macos", "ios", "android"])
        );
        assert!(parse_target("console").is_err());
        assert!(parse_target("wasm").is_err());
    }

    #[test]
    fn linux_defaults_to_static_self_contained_targets() {
        assert_eq!(
            parse_target("linux").unwrap().to_string(),
            "x86_64-unknown-linux-musl"
        );
        assert_eq!(
            parse_target("linux-arm64").unwrap().to_string(),
            "aarch64-unknown-linux-musl"
        );
    }

    #[test]
    fn actual_cross_selector_prefers_override_then_canonical_target_key() {
        let target = parse_target("android").unwrap();
        let key = "CC_aarch64_linux_android";
        assert_eq!(format!("CC_{}", target_label(&target)), key);
        let mut vars = BTreeMap::from([
            ("TARGET_CC", "override"),
            (key, "specific"),
            ("CC", "not_used"),
        ]);
        let pick = |vars: &BTreeMap<_, _>| {
            compiler_from(&target, |k| vars.get(k).map(|s| String::from(*s)))
        };
        assert_eq!(pick(&vars), Some(("TARGET_CC".into(), "override".into())));
        vars.insert("TARGET_CC", " ");
        assert_eq!(pick(&vars), Some((key.into(), "specific".into())));
        vars.remove(key);
        assert_eq!(pick(&vars), None);
    }
}
