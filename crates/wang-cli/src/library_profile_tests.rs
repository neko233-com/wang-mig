//! Exercise both CLI dispatch paths without starting a watcher, VM or subprocess.
use super::{cmd_build, cmd_build_lib, cmd_check};
use std::{fs, io::ErrorKind, path::PathBuf};
use wang_core::hybrid::{Lib2Image, WBC_MAGIC};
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
    let (archive, report) = checked_outputs(&fixture, &["main.wang"]);
    assert_eq!(&archive[..8], WBC_MAGIC.as_slice());
    let image = Lib2Image::decode(&archive).expect("decodable WBC archive");
    assert_eq!(image.target, wanglib::ArchiveTarget::Server);
    let manifest: serde_json::Value = serde_json::from_slice(&report).unwrap();
    assert_eq!(manifest["archive_format"], 1);
    assert_eq!(manifest["target"], "wanglib-server");
    assert!(fixture.archive().with_extension("pack.json").is_file());
}

#[test]
fn pack_sidecar_and_archive_record_static_paths() {
    let fixture = Fixture::new(
        "fn main() { let _ = Fs.Exists(\"config/app.toml\"); }",
        "",
    );
    fixture.build(None).unwrap();
    let archive = fs::read(fixture.archive()).unwrap();
    let image = Lib2Image::decode(&archive).unwrap();
    assert_eq!(image.static_paths, vec!["config/app.toml".to_string()]);
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(fixture.archive().with_extension("pack.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["static_paths"], serde_json::json!(["config/app.toml"]));
}

#[test]
fn unknown_profile_never_publishes_outputs() {
    let fixture = Fixture::new(MATH, POLICY);
    let err = fixture.build(Some("unknown")).unwrap_err();
    assert!(err.contains("unknown module profile"), "{err}");
    fixture.assert_unpublished();
}

#[test]
fn each_build_keeps_profile_admission_and_rebuilds_deterministically() {
    let fixture = Fixture::new("fn main() {}", POLICY);
    fixture.build(None).unwrap();
    let archive = fixture.archive();
    let default = fs::read(&archive).unwrap();
    assert_eq!(&default[..8], WBC_MAGIC.as_slice());
    let default_image = Lib2Image::decode(&default).unwrap();
    assert_eq!(default_image.selected_profile, None);
    let default_manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(archive.with_extension("pack.json")).unwrap()).unwrap();
    assert_eq!(default_manifest["module_profile"], serde_json::Value::Null);

    fixture.build(Some("locked")).unwrap();
    let locked = fs::read(&archive).unwrap();
    assert_eq!(&locked[..8], WBC_MAGIC.as_slice());
    let locked_image = Lib2Image::decode(&locked).unwrap();
    assert_eq!(locked_image.selected_profile.as_deref(), Some("locked"));
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(archive.with_extension("pack.json")).unwrap()).unwrap();
    assert_eq!(manifest["package"], "profile_probe");
    assert_eq!(manifest["module_profile"], "locked");
    assert_eq!(manifest["archive_format"], 1);

    cmd_build_lib(&fixture.0, Some(&archive), "server", false).unwrap();
    assert_eq!(fs::read(&archive).unwrap(), default);
}

fn checked_outputs(fixture: &Fixture, expected: &[&str]) -> (Vec<u8>, Vec<u8>) {
    let archive = fs::read(fixture.archive()).unwrap();
    let report = fs::read(fixture.archive().with_extension("pack.json")).unwrap();
    assert_eq!(&archive[..8], WBC_MAGIC.as_slice(), "wanglib/1 WBC magic");
    let image = Lib2Image::decode(&archive).expect("decodable WBC archive");
    let manifest: serde_json::Value = serde_json::from_slice(&report).unwrap();
    assert_eq!(manifest["format"], "wang-pack/1");
    assert_eq!(manifest["mode"], "lib");
    assert_eq!(manifest["target"], "wanglib-server");
    assert_eq!(manifest["archive_format"], 1);
    assert_eq!(manifest["archive"], "wanglib/1");
    assert_eq!(manifest["runtime"], "wbc/1");
    let program = image.program.as_ref().expect("wbc-program/1 section");
    let names: Vec<_> = program
        .modules
        .iter()
        .map(|module| module.name.rsplit('/').next().unwrap())
        .collect();
    assert_eq!(names, expected);
    assert_eq!(manifest["source_files"], program.modules.len());
    let id = manifest["entry_module"].as_u64().unwrap() as usize;
    let entry = program.modules.iter().find(|module| module.id as usize == id).unwrap();
    assert!(entry.is_entry);
    assert_eq!(entry.name.rsplit('/').next().unwrap(), expected[id]);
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
    cmd_build_lib(&fixture.0, Some(&fixture.archive()), "server", false).unwrap();
    assert_eq!(checked_outputs(&fixture, &expected), first);
}

// The critical assertion concerns files only. Neither entry executes a
// library, uses provenance, or starts the archive watcher.
fn publish_pair(fixture: &Fixture, direct: bool) -> Result<(), String> {
    if direct {
        cmd_build_lib(&fixture.0, Some(&fixture.archive()), "server", false)
    } else {
        fixture.build(None)
    }
}

fn no_pair_staging(fixture: &Fixture) {
    assert!(fs::read_dir(&fixture.0).unwrap().all(|e| {
        let name = e.unwrap().file_name();
        let name = name.to_string_lossy();
        !name.starts_with(".wanglib-") && !name.starts_with(".wanglib2-")
    }));
}

#[cfg(windows)]
#[test]
fn library_pair_locked_report_preserves_sidecar_until_retry() {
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
        assert_eq!(fs::read(&manifest).unwrap(), before.1);
        assert_ne!(fs::read(fixture.archive()).unwrap(), before.0);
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
fn library_pair_replaces_the_sidecar_without_mutating_a_hard_linked_sibling() {
    let fixture = Fixture::new("fn main() {}", "");
    publish_pair(&fixture, true).unwrap();
    let before = checked_outputs(&fixture, &["main.wang"]);
    let manifest = fixture.archive().with_extension("pack.json");
    let sibling = fixture.0.join("also.json");
    fs::hard_link(&manifest, &sibling).unwrap();
    fs::write(fixture.0.join("main.wang"), "fn main() { let value = 2; }").unwrap();
    publish_pair(&fixture, false).unwrap();
    assert_eq!(fs::read(&sibling).unwrap(), before.1);
    let after = checked_outputs(&fixture, &["main.wang"]);
    assert_ne!(after.1, before.1);
    assert_ne!(after.0, before.0);
    assert_ne!(fs::read(&manifest).unwrap(), before.1);
    no_pair_staging(&fixture);
}
