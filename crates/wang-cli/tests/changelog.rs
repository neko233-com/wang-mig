use serde_json::Value;
use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_wang"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn prints_current_release_notes_for_humans() {
    let output = run(&["changelog"]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.starts_with(&format!("Wang {} (2026-12-26)", env!("CARGO_PKG_VERSION"))),
        "{stdout}"
    );
    assert!(stdout.contains("Release\n"));
    assert!(stdout.lines().any(|line| line.starts_with("  - ")));
}

#[test]
fn json_mode_exposes_structured_releases() {
    let output = run(&["changelog", "--json"]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(doc["format"], "wang-changelog/1");
    assert_eq!(doc["current_version"], env!("CARGO_PKG_VERSION"));
    let releases = doc["releases"].as_array().unwrap();
    assert!(releases.len() >= 4);
    assert_eq!(releases[0]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(releases[0]["current"], true);
    let one_zero_one = releases
        .iter()
        .find(|release| release["version"] == "1.0.1")
        .unwrap();
    assert_eq!(one_zero_one["current"], false);
    assert!(one_zero_one["sections"]
        .as_array()
        .unwrap()
        .iter()
        .any(|section| section["title"] == "Release"));
    assert!(releases.iter().all(|release| release["date"].is_string()));
}

#[test]
fn selects_one_version_with_or_without_v_prefix() {
    for version in ["1.0.1", "v1.0.1"] {
        let output = run(&["changelog", "--version", version]);
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.starts_with("Wang 1.0.1 (2026-12-26)"), "{stdout}");
        assert!(!stdout.contains("Wang 1.0.2"));
    }
    let output = run(&["changelog", "--version", "1.0.1", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    let releases = doc["releases"].as_array().unwrap();
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0]["version"], "1.0.1");
    assert_eq!(doc["current_version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn all_shows_history_and_unknown_version_fails() {
    let output = run(&["changelog", "--all"]);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    for version in [env!("CARGO_PKG_VERSION"), "1.0.1", "1.0.0", "0.1.0"] {
        assert!(stdout.contains(&format!("Wang {version} ")), "{stdout}");
    }
    let missing = run(&["changelog", "--version", "9.9.9"]);
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
    let stderr = String::from_utf8(missing.stderr).unwrap();
    assert!(stderr.contains("unknown changelog version `9.9.9`"), "{stderr}");
}
