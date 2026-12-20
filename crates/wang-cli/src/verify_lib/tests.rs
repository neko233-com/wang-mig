//! Exercise the real CLI parser, build-lib writer and verifier in process.
//! No watcher, test executor, VM, child process, network or archive install.
use super::{report, Options};
use crate::{cmd_build, cmd_build_lib, Cli, Command};
use clap::Parser;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fs, io::ErrorKind, path::PathBuf};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        for slot in 0..128 {
            let path = std::env::temp_dir()
                .join(format!("wang-verify-lib-{}-{slot}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot reserve verify-lib fixture: {e}"),
            }
        }
        panic!("no exclusive fixture directory");
    }

    fn project(&self, copy: &str) -> PathBuf {
        let dir = self.0.join(copy);
        fs::create_dir_all(dir.join("app")).unwrap();
        fs::create_dir(dir.join("lib")).unwrap();
        let hooks = if copy == "moved" {
            // If verification invokes the lifecycle this valid snapshot won't compare.
            "\n[build]\nbefore='absent-before.wang'\nafter='absent-after.wang'\n"
        } else {
            ""
        };
        fs::write(
            dir.join("app/wang.toml"),
            format!(
                "[package]\nname='reader'\nentry='main.wang'\n\
                 [dependencies]\nw60numbers={{path='../lib'}}\n{hooks}"
            ),
        ).unwrap();
        fs::write(
            dir.join("app/main.wang"),
            "import flags;\nimport w60numbers as n;\nfn main() { Io.Println(n.result()); }\n",
        ).unwrap();
        fs::write(
            dir.join("lib/wang.toml"),
            "[package]\nname='numbers'\nentry='lib.wang'\n",
        ).unwrap();
        fs::write(
            dir.join("lib/lib.wang"),
            "import \"local.wang\" as c;\npub fn result() -> int32 { return c.w60answer(); }\n",
        ).unwrap();
        fs::write(
            dir.join("lib/local.wang"),
            format!("//{}\npub fn w60answer() -> int32 {{ return 41; }}\n", "x".repeat(17000)),
        ).unwrap();
        dir.join("app")
    }

    fn options(&self, source: PathBuf) -> Options {
        let archive = self.0.join("out.wanglib");
        let parsed = Cli::try_parse_from([
            "wang", "verify-lib", archive.to_str().unwrap(),
            "--source", source.to_str().unwrap(), "--json",
        ]).unwrap();
        let Command::VerifyLib(opts) = parsed.command else { panic!("wrong command") };
        assert!(opts.json);
        assert_eq!(opts.target, "server");
        opts
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Only the exclusive directory created above; never a supplied source.
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn expect(opts: &Options, code: i32, status: &str) -> Value {
    let (seen, doc) = report(opts);
    assert_eq!(seen, code, "{doc}");
    assert_eq!(doc["format"], "wang-verify-lib/1");
    assert_eq!(doc["ok"], code == 0);
    assert_eq!(doc["status"], status);
    assert_eq!(doc["evidence"].is_null(), code == 2);
    assert_eq!(doc["error"].is_string(), code == 2);
    doc
}

#[test]
fn relocated_local_graph_detects_one_changed_byte_in_a_path_dependency() {
    let fixture = Fixture::new();
    let original = fixture.project("base");
    let moved = fixture.project("moved");
    let opts = fixture.options(moved.clone());
    cmd_build_lib(&original, Some(&opts.archive), "server", false, "1").unwrap();
    let sidecar = opts.archive.with_extension("pack.json");
    let original_report = fs::read(&sidecar).unwrap();
    let bytes = fs::read(&opts.archive).unwrap();
    let ok = expect(&opts, 0, "match");
    let proof = &ok["evidence"];
    assert_eq!(proof["candidate"], proof["expected"]);
    assert_eq!(proof["candidate"]["sha256"], format!("{:x}", Sha256::digest(&bytes)));
    assert_eq!(proof["entry"], "main.wang");
    assert!(proof["first_difference"].is_null());
    let inputs = proof["inputs"].as_array().unwrap();
    assert_eq!(inputs.len(), 4);
    let names: Vec<_> = inputs.iter().map(|v| v["name"].as_str().unwrap()).collect();
    assert!(names.windows(2).all(|w| w[0] < w[1]));
    assert!(names.iter().any(|n| n.ends_with("/flags.wang")));
    let path = fixture.0.join("moved/lib/local.wang");
    let leaf = fs::read_to_string(&path).unwrap();
    fs::write(&path, leaf.replace("41;", "42;")).unwrap();
    let changed = expect(&opts, 1, "different");
    let diff = &changed["evidence"];
    let needle = b"fn w60answer() -> int32 { return 41";
    let offset = bytes.windows(needle.len()).position(|part| part == needle).unwrap()
        + needle.len() - 1;
    assert!(offset > 16 * 1024);
    assert_eq!(diff["first_difference"], offset as u64);
    assert_eq!(diff["candidate"], proof["candidate"]);
    assert_eq!(diff["expected"]["bytes"], proof["expected"]["bytes"]);
    let updated = diff["inputs"].as_array().unwrap();
    assert_eq!(inputs.len(), updated.len());
    let changes: Vec<_> = inputs.iter().zip(updated).filter(|(a, b)| a != b).collect();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].0["name"], changes[0].1["name"]);
    assert!(changes[0].0["name"].as_str().unwrap().ends_with("/local.wang"));
    fs::write(&path, leaf).unwrap();
    assert_eq!(expect(&opts, 0, "match"), ok);
    assert_eq!(fs::read(&opts.archive).unwrap(), bytes);
    assert_eq!(fs::read(sidecar).unwrap(), original_report);
    assert!(!moved.join("build").exists());
    assert!(!moved.join("wang.lock").exists());
}

#[test]
fn unverified_is_not_a_difference_and_never_falls_back_to_get() {
    let fixture = Fixture::new();
    let opts = fixture.options(fixture.project("moved"));
    assert!(expect(&opts, 2, "unverified")["error"].as_str().unwrap().contains("cannot compare"));
    let dep = fixture.0.join("moved/lib");
    fs::write(dep.join("wang.lock"), "version=999\n").unwrap();
    assert!(expect(&opts, 2, "unverified")["error"].as_str().unwrap().contains("unsupported dependency lock"));
    fs::write(dep.join("wang.lock"), "version=1\n").unwrap();
    fs::write(dep.join("wang.toml"),
        "[package]\nname='numbers'\nentry='lib.wang'\n[dependencies]\nhelper={git='never-resolve-this-local-name'}\n",
    ).unwrap();
    fs::write(dep.join("lib.wang"), "import helper;\npub fn result() -> int32 { return 41; }\n").unwrap();
    let doc = expect(&opts, 2, "unverified");
    let message = doc["error"].as_str().unwrap();
    assert!(message.contains("E_VERIFY_NONLOCAL") && message.contains("helper"), "{message}");
    assert!(!message.contains("never-resolve-this-local-name"));
    assert_eq!(fs::read_to_string(dep.join("wang.lock")).unwrap(), "version=1\n");
    assert!(!opts.archive.exists());
    assert!(!opts.archive.with_extension("pack.json").exists());
}

#[test]
fn profile_is_a_real_wire_input_not_a_candidate_claim() {
    let fixture = Fixture::new();
    let mut opts = fixture.options(fixture.0.clone());
    fs::write(fixture.0.join("main.wang"), "fn main() {}\n").unwrap();
    fs::write(fixture.0.join("wang.toml"), concat!(
        "[package]\nname='pure'\nentry='main.wang'\n",
        "[modules]\nallow=['Io','Math']\n[modules.profiles.calc]\nallow=['Math']\n",
    )).unwrap();
    cmd_build(
        &opts.source, "native", Some(&opts.archive), "lib", true, false, Some("calc"), "text", Some("1"),
    ).unwrap();
    let other = expect(&opts, 1, "different");
    opts.profile = Some("calc".into());
    let matching = expect(&opts, 0, "match");
    assert_eq!(other["evidence"]["inputs"], matching["evidence"]["inputs"]);
    opts.profile = Some("unknown".into());
    expect(&opts, 2, "unverified");
}

#[test]
fn opaque_data_differs_at_eof_without_installing_or_trusting_a_header() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("demo.wang");
    fs::write(&entry, "fn main() {}\n").unwrap();
    let opts = fixture.options(entry);
    let expected = wang_core::wanglib::encode_for(
        &wang_core::driver::build(&opts.source).unwrap(), "server",
    ).unwrap();
    for size in [0, expected.len() - 1, expected.len() + 1] {
        let mut candidate = expected.clone();
        candidate.resize(size, b' ');
        fs::write(&opts.archive, &candidate).unwrap();
        let changed = expect(&opts, 1, "different");
        assert_eq!(changed["evidence"]["first_difference"], size.min(expected.len()) as u64);
        assert_eq!(changed["evidence"]["candidate"]["bytes"], size as u64);
        assert_eq!(fs::read(&opts.archive).unwrap(), candidate);
    }
    assert!(!opts.archive.with_extension("pack.json").exists());
}
