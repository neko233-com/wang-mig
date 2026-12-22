//! Keep the explicit command target unless --all actually finds a workspace.
//! The tests only check, list groups and inspect archives; no Wang code runs.
use super::{cmd_build, cmd_check, cmd_test};
use std::{fs, io::ErrorKind, path::PathBuf};
use wang_core::hybrid::{Lib2Image, WBC_MAGIC};
use wang_core::{testing::TestOptions, wanglib};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let root = (0..128)
            .find_map(|slot| {
                let path = std::env::temp_dir().join(format!(
                    "wang-workspace-target-{}-{slot}",
                    std::process::id()
                ));
                match fs::create_dir(&path) {
                    Ok(()) => Some(path),
                    Err(err) if err.kind() == ErrorKind::AlreadyExists => None,
                    Err(err) => panic!("create workspace fixture: {err}"),
                }
            })
            .expect("exclusive workspace fixture");
        let fixture = Self(root);
        fs::create_dir(fixture.0.join("unit")).unwrap();
        for (file, source) in [
            (
                "wang.toml",
                "[package]\nname='entry_probe'\nentry='main.wang'\n",
            ),
            ("main.wang", "fn main() {}"),
            ("chosen.wang", "fn main() { let x = 7; }"),
            ("broken.wang", "fn main() { let yes: bool = 42; }"),
            ("unit/one.test.wang", "@Test fn one() {}"),
            ("other.test.wang", "@Test fn other() {}"),
        ] {
            fs::write(fixture.0.join(file), source).unwrap();
        }
        fixture
    }

    fn library_pair() -> Self {
        let f = Self::new();
        f.workspace("[workspace]\nmembers = ['.']\n");
        for (member, version) in [("", "1.0.0"), ("unit", "2.0.0")] {
            let dir = f.0.join(member);
            fs::write(
                dir.join("wang.toml"),
                format!("[package]\nname='pair'\nversion='{version}'\nentry='main.wang'\n"),
            )
            .unwrap();
            fs::write(
                dir.join("main.wang"),
                format!("fn main() {{ Io.Println(\"{version}\"); }}"),
            )
            .unwrap();
        }
        f
    }

    fn check(&self, path: &str, all: bool) -> Result<(), String> {
        cmd_check(&self.0.join(path), all, None, "text", crate::inspect::OwnershipMode::Relaxed)
    }

    fn build(&self, path: &str, all: bool) -> Result<(), String> {
        cmd_build(
            &self.0.join(path),
            "native",
            Some(&self.0.join("probe.wanglib")),
            "lib",
            true,
            all,
            None,
            "text",
        )
    }

    fn list(&self, path: &str, group: &str, all: bool) -> Result<(), String> {
        cmd_test(
            &self.0.join(path),
            None,
            1,
            false,
            all,
            false,
            true,
            None,
            None,
            TestOptions {
                group: Some(group),
                ..Default::default()
            },
        )
    }

    fn workspace(&self, text: &str) {
        fs::write(self.0.join("wang.project.toml"), text).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for leaf in [
            "wang.project.toml",
            "wang.toml",
            "main.wang",
            "chosen.wang",
            "broken.wang",
            "unit/one.test.wang",
            "unit/wang.toml",
            "unit/main.wang",
            "unit/build",
            "other.test.wang",
            "probe.wanglib",
            "probe.pack.json",
        ] {
            let _ = fs::remove_file(self.0.join(leaf));
        }
        for dir in [self.0.join("build"), self.0.join("unit/build")] {
            let _ = fs::remove_file(dir.join("pair.wanglib"));
            let _ = fs::remove_file(dir.join("pair.pack.json"));
            let _ = fs::remove_dir(dir);
        }
        let _ = fs::remove_dir(self.0.join("unit"));
        let _ = fs::remove_dir(&self.0);
    }
}

#[test]
fn check_keeps_the_requested_file_instead_of_the_default_entry() {
    let f = Fixture::new();
    for all in [false, true] {
        f.check("", all).unwrap();
        assert!(f.check("broken.wang", all).is_err());
    }
    fs::write(f.0.join("main.wang"), "fn main() { let yes: bool = 42; }").unwrap();
    f.check("chosen.wang", true).unwrap();
}

#[test]
fn build_refuses_a_bad_entry_and_packs_only_the_explicit_file() {
    let f = Fixture::new();
    let archive = f.0.join("probe.wanglib");
    assert!(f.build("broken.wang", true).is_err());
    assert!(!archive.try_exists().unwrap());
    assert!(!archive.with_extension("pack.json").try_exists().unwrap());

    f.build("chosen.wang", false).unwrap();
    let normal = fs::read(&archive).unwrap();
    assert_eq!(&normal[..8], WBC_MAGIC.as_slice());
    let image = Lib2Image::decode(&normal).unwrap();
    assert_eq!(image.target, wanglib::ArchiveTarget::Server);
    let program = image.program.as_ref().expect("wbc-program/1 section");
    let entry = program.modules.iter().find(|module| module.is_entry).unwrap();
    assert!(entry.name.ends_with("chosen.wang"), "{}", entry.name);
    f.build("chosen.wang", true).unwrap();
    assert_eq!(fs::read(&archive).unwrap(), normal);
}

#[test]
fn listing_a_file_or_subtree_does_not_include_an_unrelated_sibling() {
    let f = Fixture::new();
    for path in ["unit", "unit/one.test.wang"] {
        for all in [false, true] {
            f.list(path, "one", all).unwrap();
            assert!(f
                .list(path, "other", all)
                .unwrap_err()
                .contains("unknown test group"));
        }
    }
}

#[test]
fn real_workspace_still_selects_declared_members_for_all_three_commands() {
    let f = Fixture::new();
    f.workspace("[workspace]\nmembers = ['.']\n");
    assert!(f.check("broken.wang", false).is_err());
    f.check("broken.wang", true).unwrap();
    f.build("chosen.wang", true).unwrap();
    let archive = fs::read(f.0.join("probe.wanglib")).unwrap();
    let image = Lib2Image::decode(&archive).unwrap();
    let program = image.program.as_ref().expect("wbc-program/1 section");
    let entry = program.modules.iter().find(|module| module.is_entry).unwrap();
    assert!(entry.name.ends_with("main.wang"), "{}", entry.name);
    f.list("unit/one.test.wang", "other", true).unwrap();

    f.workspace("[workspace]\nmembers = []\n");
    f.check("broken.wang", true).unwrap();
}

#[test]
fn implicit_workspace_libraries_match_independent_member_builds() {
    let f = Fixture::library_pair();
    let mut ws = wang_core::project::discover(&f.0).unwrap().unwrap();
    let plan = super::workspace_output::plan(&ws, None, "native", "LiB").unwrap();
    assert_eq!(plan.len(), 2);
    for member in &ws.members {
        assert_eq!(
            plan[&member.root],
            fs::canonicalize(&member.root).unwrap().join("build")
        );
    }
    cmd_build(&f.0, "native", None, "LiB", false, true, None, "text").unwrap();
    for (member, version) in [("", "1.0.0"), ("unit", "2.0.0")] {
        let dir = f.0.join(member).join("build");
        let archive = dir.join("pair.wanglib");
        let sidecar = dir.join("pair.pack.json");
        let bytes = fs::read(&archive).unwrap();
        assert_eq!(&bytes[..8], WBC_MAGIC.as_slice());
        assert_eq!(Lib2Image::decode(&bytes).unwrap().target, wanglib::ArchiveTarget::Server);
        let metadata: serde_json::Value =
            serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
        assert_eq!(metadata["package_version"], version);
        assert_eq!(metadata["archive_format"], 1);
        f.build(member, false).unwrap();
        for (local, reference) in [(archive, "probe.wanglib"), (sidecar, "probe.pack.json")] {
            assert_eq!(
                fs::read(local).unwrap(),
                fs::read(f.0.join(reference)).unwrap()
            );
        }
    }

    // Explicit slots and other default targets keep their old contracts.
    let out = f.0.join("out");
    let slots = super::workspace_output::plan(&ws, Some(&out), "native", "lib").unwrap();
    assert_eq!(slots[&ws.members[0].root], out.join("workspace-root"));
    assert!(slots[&ws.members[1].root].starts_with(&out));
    for (target, mode) in [("native", "server"), ("wasm", "app"), ("web", "server")] {
        assert!(super::workspace_output::plan(&ws, None, target, mode)
            .unwrap()
            .is_empty());
    }
    ws.members.pop();
    assert!(super::workspace_output::plan(&ws, None, "native", "lib")
        .unwrap()
        .is_empty());
}

#[test]
fn implicit_library_preflight_rejects_blocked_or_duplicate_slots_before_writes() {
    let f = Fixture::library_pair();
    // This hook does not exist: preflight must fail before even looking it up.
    fs::write(
        f.0.join("wang.toml"),
        "[package]\nname='pair'\nentry='main.wang'\n[build]\nbefore='missing.wang'\n",
    )
    .unwrap();
    let blocked = f.0.join("unit/build");
    fs::write(&blocked, "keep").unwrap();
    let err = cmd_build(&f.0, "native", None, "lib", false, true, None, "text").unwrap_err();
    assert!(err.contains("not a plain directory"), "{err}");
    assert_eq!(fs::read_to_string(&blocked).unwrap(), "keep");
    assert!(!f.0.join("build").try_exists().unwrap());

    let mut ws = wang_core::project::discover(&f.0).unwrap().unwrap();
    ws.members[1].root = fs::canonicalize(&f.0).unwrap();
    let err = super::workspace_output::plan(&ws, None, "native", "lib").unwrap_err();
    assert!(err.contains("workspace output collision"), "{err}");
    ws.root = f.0.join("unit");
    let err = super::workspace_output::plan(&ws, None, "native", "lib").unwrap_err();
    assert!(err.contains("outside workspace root"), "{err}");
    assert!(!f.0.join("build").try_exists().unwrap());
}

#[test]
fn malformed_workspace_is_not_treated_as_absent() {
    let f = Fixture::new();
    f.workspace("[workspace\n");
    f.check("chosen.wang", false).unwrap();
    for result in [
        f.check("chosen.wang", true),
        f.build("chosen.wang", true),
        f.list("unit", "one", true),
    ] {
        assert!(result.unwrap_err().contains("wang.project.toml"));
    }
    assert!(!f.0.join("probe.wanglib").try_exists().unwrap());
}
