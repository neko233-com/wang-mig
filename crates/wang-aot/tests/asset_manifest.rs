#[path = "../build_support/asset_manifest.rs"]
mod asset_manifest;

use asset_manifest::{discover, missing_windows_objects, render};
use std::{fs, path::PathBuf};

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "wang-asset-{}-{label}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Only the direct files and empty test directories we created.
        for entry in fs::read_dir(&self.0).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                fs::remove_dir(path).unwrap();
            } else {
                fs::remove_file(path).unwrap();
            }
        }
        fs::remove_dir(&self.0).unwrap();
    }
}

#[test]
fn catalog_is_checkout_independent_and_standard_objects_win_prefix_matches() {
    let first = Scratch::new("one");
    let second = Scratch::new("two");
    let files = [
        "runtime-fs-x64-windows-backup.obj",
        "z.o",
        "runtime-fs-x64-windows.obj",
        "a.obj",
        "ignored.log",
    ];
    for name in files {
        fs::write(first.0.join(name), b"x").unwrap();
    }
    for name in files.into_iter().rev() {
        fs::write(second.0.join(name), b"x").unwrap();
    }
    fs::create_dir(first.0.join("directory.obj")).unwrap();
    let names = discover(&first.0).unwrap();
    assert_eq!(
        names,
        [
            "runtime-fs-x64-windows.obj",
            "a.obj",
            "runtime-fs-x64-windows-backup.obj",
            "z.o",
        ]
    );
    let source = render(&names);
    assert_eq!(source, render(&discover(&second.0).unwrap()));
    assert!(!source.contains(first.0.to_str().unwrap()));
    assert!(source.contains(r#"env!("CARGO_MANIFEST_DIR"), "/assets/""#));
}

#[test]
fn literal_escape_preserves_names_without_splicing_source() {
    let name = "é\\x\"\n.o".to_owned();
    let source = render(std::slice::from_ref(&name));
    assert_eq!(source.matches(&format!("{name:?}")).count(), 2);
    assert_eq!(source.lines().count(), 3);
}

#[test]
fn missing_is_not_the_same_as_an_invalid_directory() {
    let root = Scratch::new("missing");
    let path = root.0.join("assets");
    assert_eq!(discover(&path).unwrap(), Vec::<String>::new());
    fs::write(&path, b"not a directory").unwrap();
    assert!(discover(&path).is_err());
}

#[test]
fn missing_companions_are_named_until_the_complete_set_exists() {
    let mut names = vec!["runtime-fs-x64-windows.obj".to_owned()];
    assert_eq!(missing_windows_objects(&[]).len(), 4);
    assert_eq!(
        missing_windows_objects(&names),
        [
            "runtime-log-x64-windows.obj",
            "runtime-sync-x64-windows.obj",
            "runtime-types-x64-windows.obj",
        ]
    );
    names.extend(
        missing_windows_objects(&names)
            .into_iter()
            .map(String::from),
    );
    assert!(missing_windows_objects(&names).is_empty());
}

#[path = "../build_support/windows_types.rs"]
mod windows_types;

#[test]
fn windows_types_id_uses_each_raw_file_but_not_the_checkout_path() {
    let first = Scratch::new("types-a");
    let second = Scratch::new("types-b");
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let current = fs::read_to_string(manifest.join("build_support/windows_types.inputs")).unwrap();
    let first_list = first.0.join("windows_types.inputs");
    let second_list = second.0.join("windows_types.inputs");
    fs::write(&first_list, &current).unwrap();
    fs::write(&second_list, &current).unwrap();
    for name in current.lines() {
        for root in [&first.0, &second.0] {
            fs::write(root.join(name), b"a\r\nb\0").unwrap();
        }
    }
    let baseline = windows_types::marker(&first.0, &first_list).unwrap();
    assert_eq!(baseline, windows_types::marker(&second.0, &second_list).unwrap());
    for name in current.lines() {
        fs::write(second.0.join(name), b"a\nb\0").unwrap();
        assert_ne!(baseline, windows_types::marker(&second.0, &second_list).unwrap(), "{name}");
        fs::write(second.0.join(name), b"a\r\nb\0").unwrap();
    }

    let mut reordered: Vec<_> = current.lines().collect();
    reordered.swap(0, 1);
    fs::write(&second_list, reordered.join("\n")).unwrap();
    assert_ne!(baseline, windows_types::marker(&second.0, &second_list).unwrap());
    fs::write(&second_list, &current).unwrap();
    assert_eq!(baseline, windows_types::marker(&second.0, &second_list).unwrap());

    fs::remove_file(second.0.join("runtime_types.c")).unwrap();
    assert!(windows_types::marker(&second.0, &second_list).is_err());
}

#[test]
fn windows_types_list_covers_the_local_includes_in_this_translation_unit() {
    // The only excluded local includes are the POSIX block in runtime_types.c.
    // This is a maintenance check for the current literal includes, not a C parser.
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let src = manifest.join("src");
    let inputs = fs::read_to_string(manifest.join("build_support/windows_types.inputs")).unwrap();
    let listed = inputs.lines().collect::<std::collections::BTreeSet<_>>();
    let mut reachable = std::collections::BTreeSet::new();
    let mut pending = vec!["runtime_types.c".to_owned()];
    while let Some(name) = pending.pop() {
        if !reachable.insert(name.clone()) {
            continue;
        }
        let text = fs::read_to_string(src.join(&name)).unwrap();
        for line in text.lines() {
            if let Some(rest) = line.trim_start().strip_prefix("#include \"") {
                let (include, _) = rest.split_once('"').unwrap();
                if name == "runtime_types.c" && include.starts_with("posix_") {
                    continue;
                }
                assert!(listed.contains(include), "untracked types input: {include}");
                pending.push(include.to_owned());
            }
        }
    }
    assert_eq!(reachable.len(), listed.len());
}

#[path = "../build_support/windows_pair.rs"]
mod windows_pair;

#[test]
fn checked_in_win64_runtime_assets_are_complete_and_pass_windows_pair_validation() {
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    let names = discover(&assets).unwrap();
    assert!(
        missing_windows_objects(&names).is_empty(),
        "tracked cross-host Win64 runtime set is incomplete: {:?}",
        missing_windows_objects(&names)
    );
    // Same ownership/type-marker validation the Windows build script runs:
    // the clang-cross assets must be accepted by a Windows-host checkout too.
    windows_pair::validate(&assets, &names).unwrap();
}
