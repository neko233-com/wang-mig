//! Labels for native trap strings only. Never use them for source resolution.
use std::path::{Component, Path};

/// A compiler-generated runtime error is read on the destination machine.
/// Keep local compiler, VM and source-map identities out of this conversion.
pub(super) fn native_source_label(
    source: &Path,
    package: &Path,
    id: usize,
    dependency: bool,
) -> String {
    fn valid(part: &str) -> bool {
        !part.is_empty()
            && part != "."
            && part != ".."
            && !part.contains([':', '\\', '/'])
            && !part.chars().any(char::is_control)
    }
    let relative = source.strip_prefix(package).ok().filter(|path| {
        package
            .components()
            .any(|c| matches!(c, Component::Normal(_)))
            && !path.as_os_str().is_empty()
            && path.components().all(|part| match part {
                Component::Normal(name) => name.to_str().is_some_and(valid),
                _ => false,
            })
    });
    if let Some(path) = relative {
        let name = path.to_string_lossy().replace('\\', "/");
        if !dependency {
            return name;
        }
        return format!("module-{id}/{name}");
    }

    // Synthetic or externally rooted sources can carry separators from
    // a different platform. Never use the full display path as fallback.
    let name = source
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.rsplit(['/', '\\']).next())
        .filter(|n| valid(n))
        .unwrap_or("source");
    format!("module-{id}/{name}")
}

#[cfg(test)]
mod tests {
    use super::native_source_label;
    use std::path::Path;

    fn label(module: &str, root: &str, dep: bool) -> String {
        native_source_label(Path::new(module), Path::new(root), 37, dep)
    }

    #[test]
    fn native_source_label_relocates_source_without_changing_project_layout() {
        let expected = "src/战斗/Player.wang";
        assert_eq!(
            label("a/work/src/战斗/Player.wang", "a/work", false),
            expected
        );
        assert_eq!(
            label("b/work/src/战斗/Player.wang", "b/work", false),
            expected
        );
        assert_eq!(label("pkg/src/a.wang", "pkg", true), "module-37/src/a.wang");
    }

    #[test]
    fn native_source_label_refuses_absolute_or_escaping_components() {
        for (file, root) in [
            ("/Users/author/account/a.wang", "/Users/author/app"),
            ("/Users/author/account/a.wang", "/"),
            ("src/../private/a.wang", "src"),
            ("other/a.wang", ""),
            (r"C:\Users\author\file\a.wang", "project"),
            (r"\\server\share\a.wang", "project"),
        ] {
            assert_eq!(label(file, root, false), "module-37/a.wang");
        }
        assert_eq!(label("", "", false), "module-37/source");
        assert_eq!(label("d/line\nbreak.wang", "d", false), "module-37/source");
    }
}
