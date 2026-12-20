//! Exercise both CLI dispatch paths without starting a watcher, VM or subprocess.
use super::{cmd_build, cmd_build_lib, cmd_check};
use std::{fs, io::ErrorKind, path::PathBuf};
use wang_core::wanglib;

const MATH: &str = "fn main() { let x = Math.Round(1.5); }";
const POLICY: &str = r#"
[modules]
allow = ["Math", "Io"]
deny = ["Fs"]

[modules.profiles.locked]
allow = ["Math", "Io"]
deny = ["Math"]

[modules.profiles.pure]
allow = ["Math", "Fs", "Io"]
deny = ["Io"]
"#;

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str, policy: &str) -> Self {
        let root = (0..128)
            .find_map(|slot| {
                let dir = std::env::temp_dir()
                    .join(format!("wang-lib-profile-{}-{slot}", std::process::id()));
                match fs::create_dir(&dir) {
                    Ok(()) => Some(dir),
                    Err(err) if err.kind() == ErrorKind::AlreadyExists => None,
                    Err(err) => panic!("cannot create library fixture: {err}"),
                }
            })
            .expect("exclusive library fixture");
        let fixture = Self(root);
        fs::write(fixture.0.join("main.wang"), source).unwrap();
        fs::write(
            fixture.0.join("wang.toml"),
            format!("[package]\nname='profile_probe'\nentry='main.wang'\n{policy}"),
        )
        .unwrap();
        fixture
    }

    fn archive(&self) -> PathBuf {
        self.0.join("probe.wanglib")
    }

    fn build(&self, profile: Option<&str>) -> Result<(), String> {
        cmd_build(
            &self.0,
            "native",
            Some(&self.archive()),
            "lib",
            true,
            false,
            profile,
            "text",
            Some("1"),
        )
    }

    fn assert_unpublished(&self) {
        assert!(!self.archive().try_exists().unwrap());
        assert!(!self
            .archive()
            .with_extension("pack.json")
            .try_exists()
            .unwrap());
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for name in [
            "main.wang",
            "wang.toml",
            "wang.lock",
            "probe.wanglib",
            "probe.pack.json",
            "also.json",
        ] {
            let _ = fs::remove_file(self.0.join(name));
        }
        let _ = fs::remove_dir(self.archive());
        let _ = fs::remove_dir(&self.0);
    }
}

#[test]
fn deny_beats_default_grant_before_either_output() {
    let fixture = Fixture::new(MATH, POLICY);
    let profile = Some("locked");
    cmd_check(&fixture.0, false, None, "text", crate::inspect::OwnershipMode::Relaxed).unwrap();
    assert!(cmd_check(&fixture.0, false, profile, "text", crate::inspect::OwnershipMode::Relaxed).is_err());
    assert!(fixture.build(profile).is_err());
    fixture.assert_unpublished();
}

#[test]
fn grant_replaces_default_allow_and_keeps_both_denials() {
    let fixture = Fixture::new(MATH, &POLICY.replacen(r#"["Math", "Io"]"#, r#"["Io"]"#, 1));
    let profile = Some("pure");
    assert!(cmd_check(&fixture.0, false, None, "text", crate::inspect::OwnershipMode::Relaxed).is_err());
    cmd_check(&fixture.0, false, profile, "text", crate::inspect::OwnershipMode::Relaxed).unwrap();
    fixture.build(profile).unwrap();
    let package = wanglib::open(&fixture.archive()).unwrap();
    assert_eq!(package.policy.allow, ["Math"]);
    assert_eq!(package.policy.deny, ["Fs", "Io"]);
    assert!(package.policy.profiles.is_empty());
    assert!(fixture.archive().with_extension("pack.json").is_file());
}

#[test]
fn unknown_profile_never_publishes_outputs() {
    let fixture = Fixture::new(MATH, POLICY);
    let err = fixture.build(Some("unknown")).unwrap_err();
    assert!(err.contains("unknown module profile"), "{err}");
    fixture.assert_unpublished();
}

#[test]
fn each_build_snapshots_its_policy_even_with_unchanged_source() {
    let fixture = Fixture::new("fn main() {}", POLICY);
    fixture.build(None).unwrap();
    let archive = fixture.archive();
    let default = fs::read(&archive).unwrap();
    assert_eq!(
        wanglib::open_bytes(&default).unwrap().policy.allow,
        ["Io", "Math"]
    );

    fixture.build(Some("locked")).unwrap();
    let package = wanglib::open(&archive).unwrap();
    assert_eq!(package.policy.allow, ["Io"]);
    assert_eq!(package.policy.deny, ["Fs", "Math"]);

    cmd_build_lib(&fixture.0, Some(&archive), "server", false, "1").unwrap();
    assert_eq!(fs::read(&archive).unwrap(), default);
}

fn checked_outputs(fixture: &Fixture, expected: &[&str]) -> (Vec<u8>, Vec<u8>) {
    let archive = fs::read(fixture.archive()).unwrap();
    let report = fs::read(fixture.archive().with_extension("pack.json")).unwrap();
    let header: wanglib::LibHeader =
        serde_json::from_slice(archive.strip_prefix(b"WANGLIB\x01").unwrap()).unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&report).unwrap();
    assert_eq!(manifest["format"], "wang-pack/1");
    let names: Vec<_> = header
        .files
        .iter()
        .map(|file| file.name.rsplit('/').next().unwrap())
        .collect();
    assert_eq!(names, expected);
    assert_eq!(manifest["source_files"], header.files.len());
    let id = manifest["entry_module"].as_u64().unwrap() as usize;
    assert_eq!(header.files[id].name, header.entry);
    (archive, report)
}

#[test]
fn pack_count_excludes_configuration_but_still_validates_locks() {
    let fixture = Fixture::new("fn main() {}", "");
    fixture.build(None).unwrap();
    let plain = checked_outputs(&fixture, &["main.wang"]);
    fs::write(fixture.0.join("wang.lock"), "version = 1\n").unwrap();
    fixture.build(None).unwrap();
    assert_eq!(checked_outputs(&fixture, &["main.wang"]), plain);

    let broken = Fixture::new("fn main() {}", "");
    fs::write(broken.0.join("wang.lock"), "version = 0\n").unwrap();
    assert!(broken.build(None).is_err());
    broken.assert_unpublished();
}

#[test]
fn pack_count_includes_embedded_transitive_sources_once_in_checked_order() {
    let fixture = Fixture::new(
        r#"import decimal as price;
import bigint as wide;
fn main() { Io.Println(price.add("0.1", "0.2")); }"#,
        "",
    );
    let expected = ["main.wang", "decimal.wang", "bigint.wang"];
    fixture.build(None).unwrap();
    let first = checked_outputs(&fixture, &expected);
    cmd_build_lib(&fixture.0, Some(&fixture.archive()), "server", false, "1").unwrap();
    assert_eq!(checked_outputs(&fixture, &expected), first);
}

// The critical assertion concerns files only. Neither entry executes a
// library, uses provenance, or starts the archive watcher.
fn publish_pair(fixture: &Fixture, direct: bool) -> Result<(), String> {
    if direct {
        cmd_build_lib(&fixture.0, Some(&fixture.archive()), "server", false, "1")
    } else {
        fixture.build(None)
    }
}

fn no_pair_staging(fixture: &Fixture) {
    assert!(fs::read_dir(&fixture.0).unwrap().all(|e| !e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".wanglib-")));
}

#[cfg(windows)]
#[test]
fn library_pair_locked_report_preserves_the_archive_until_retry() {
    use std::os::windows::fs::OpenOptionsExt;
    for direct in [true, false] {
        let fixture = Fixture::new("fn main() { let value = 11; }", "");
        let manifest = fixture.archive().with_extension("pack.json");
        publish_pair(&fixture, direct).unwrap();
        let before = checked_outputs(&fixture, &["main.wang"]);
        fs::write(
            fixture.0.join("wang.toml"),
            "[package]\nname='proof_b'\nentry='main.wang'\n",
        )
        .unwrap();
        fs::write(fixture.0.join("main.wang"), "fn main() { let value = 22; }").unwrap();

        let reader = fs::File::options()
            .read(true)
            .share_mode(1)
            .open(&manifest)
            .unwrap();
        let err = publish_pair(&fixture, direct).unwrap_err();
        assert!(err.contains("probe.pack.json"), "{err}");
        assert_eq!(checked_outputs(&fixture, &["main.wang"]), before);
        no_pair_staging(&fixture);
        drop(reader);

        publish_pair(&fixture, direct).unwrap();
        let after = checked_outputs(&fixture, &["main.wang"]);
        assert_ne!(after.0, before.0);
        assert_ne!(after.1, before.1);
        let report: serde_json::Value = serde_json::from_slice(&after.1).unwrap();
        assert_eq!(report["package"], "proof_b");
        assert_eq!(report["target"], "wanglib-server");
        publish_pair(&fixture, !direct).unwrap();
        assert_eq!(checked_outputs(&fixture, &["main.wang"]), after);
        no_pair_staging(&fixture);
    }
}

#[test]
fn library_pair_failed_final_rename_restores_old_or_absent_report() {
    for direct in [true, false] {
        let fixture = Fixture::new("fn main() {}", "");
        let out = fixture.archive();
        let sidecar = out.with_extension("pack.json");
        // An existing directory forces the final rename to fail after the
        // sidecar is prepared, independently of platform sharing behavior.
        fs::create_dir(&out).unwrap();
        let err = publish_pair(&fixture, direct).unwrap_err();
        assert!(
            err.starts_with("cannot replace ") && err.contains("probe.wanglib"),
            "{err}"
        );
        assert!(!sidecar.try_exists().unwrap());
        no_pair_staging(&fixture);

        for bytes in [vec![], b"old".to_vec(), vec![b'X'; 4096]] {
            fs::write(&sidecar, &bytes).unwrap();
            let err = publish_pair(&fixture, direct).unwrap_err();
            assert!(
                err.starts_with("cannot replace ") && !err.contains("additionally"),
                "{err}"
            );
            assert!(out.is_dir());
            assert_eq!(fs::read(&sidecar).unwrap(), bytes);
            no_pair_staging(&fixture);
        }
        fs::remove_dir(&out).unwrap();
        publish_pair(&fixture, direct).unwrap();
        checked_outputs(&fixture, &["main.wang"]);
        no_pair_staging(&fixture);
    }
}

#[cfg(windows)]
#[test]
fn library_pair_refuses_a_multiply_linked_report_before_publication() {
    let fixture = Fixture::new("fn main() {}", "");
    publish_pair(&fixture, true).unwrap();
    let before = checked_outputs(&fixture, &["main.wang"]);
    let manifest = fixture.archive().with_extension("pack.json");
    let sibling = fixture.0.join("also.json");
    fs::hard_link(&manifest, &sibling).unwrap();
    fs::write(fixture.0.join("main.wang"), "fn main() { let value = 2; }").unwrap();
    let err = publish_pair(&fixture, false).unwrap_err();
    assert!(err.contains("more than one link"), "{err}");
    assert_eq!(fs::read(&sibling).unwrap(), before.1);
    assert_eq!(checked_outputs(&fixture, &["main.wang"]), before);
    no_pair_staging(&fixture);
}
