//! No process launch, Git commands, hooks or application evaluation.
use super::*;
use crate::inspect::{inspect, OwnershipMode, View};
use clap::Parser;
use std::fs;

const CHECK: &str = "{\"format\":\"wang-check-session/1\",\"op\":\"check\"}\n";
const QUIT: &str = "{\"format\":\"wang-check-session/1\",\"op\":\"quit\"}\n";
const MANIFEST: &str = "[package]\nname='session'\nentry='main.wang'\n";
const DEP: &str = "[dependencies]\ndep={path='../dep'}\n";
const PROFILE: &str = "[modules.profiles.local]\nallow=['dep','Io']\n";

struct Tree(PathBuf);

impl Tree {
    fn new() -> Self {
        for slot in 0..128 {
            let root = std::env::temp_dir().join(format!("wang-check-stream-{}-{slot}", std::process::id()));
            match fs::create_dir(&root) {
                Ok(()) => {
                    let tree = Self(root);
                    tree.put("app/wang.toml", MANIFEST);
                    tree.put("app/main.wang", "fn main() { Io.Println(\"茶\"); }\n");
                    return tree;
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("session fixture: {e}"),
            }
        }
        panic!("could not reserve exclusive session scratch")
    }

    fn put(&self, name: &str, content: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn input(&self, name: &str) -> Input {
        Input { path: self.0.join(name), profile: None, json: true }
    }

    fn dependency(&self) {
        self.put("app/wang.toml", &format!("{MANIFEST}{DEP}{PROFILE}"));
        self.put("app/main.wang", "import dep;\nfn main() { Io.Println(dep.value()); }\n");
        self.put("dep/wang.toml", "[package]\nname='dep'\nentry='lib.wang'\n");
        self.put("dep/lib.wang", "pub struct Point { x: uint32; }\npub fn value() -> int { return 3; }\n");
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let Ok(parent) = std::env::temp_dir().canonicalize() else { return };
        if self.0.canonicalize().is_ok_and(|p| p.parent() == Some(parent.as_path())) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn compare(session: &mut Session, input: &Input, ownership: super::super::OwnershipMode, success: bool) -> Value {
    let warm = document(CHECK_FORMAT, session.check(input, ownership));
    let cold = document(CHECK_FORMAT, inspect(input, View::Check(ownership)));
    assert_eq!(warm.to_string(), cold.to_string());
    assert_eq!(warm["ok"], success, "{warm}");
    warm
}

#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    flushed: usize,
}

impl Write for Output {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.bytes.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flushed += 1;
        Ok(())
    }
}

fn frames(input: &Input, data: &[u8], expected: i32) -> (Vec<Value>, String) {
    let mut out = Output::default();
    let mut log = Vec::new();
    let code = serve(input, OwnershipMode::Relaxed, data, &mut out, Some(&mut log)).unwrap();
    assert_eq!(code, expected);
    let text = String::from_utf8(out.bytes).unwrap();
    let replies: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(out.flushed, replies.len());
    (replies, String::from_utf8(log).unwrap())
}

#[test]
fn exact_frames_are_flushed_one_per_request_and_quit_or_eof_stop() {
    for args in [
        vec!["wang", "check", "--session"],
        vec!["wang", "check", "--session", "--json", "--error-format", "json"],
    ] {
        assert!(crate::Cli::try_parse_from(args).is_err());
    }
    crate::Cli::try_parse_from(["wang", "check", "--session", "--json", "--ownership"]).unwrap();
    crate::Cli::try_parse_from(["wang", "check", "--session", "--json", "--all"]).unwrap();
    let f = Tree::new();
    let input = f.input("app");
    let expected = document(CHECK_FORMAT, inspect(&input, View::Check(OwnershipMode::Relaxed)));
    assert_eq!(expected["ok"], true);
    let first = format!("{}{}", " ".repeat(MAX_LINE - CHECK.len()), CHECK);
    let second = CHECK.replace('\n', "\r\n");
    let (rows, log) = frames(&input, format!("{first}{second}{QUIT}{CHECK}").as_bytes(), 0);
    assert_eq!(rows, [expected.clone(), expected]);
    assert_eq!(log.lines().count(), 2);
    assert!(log.lines().next().unwrap().ends_with("semantic_hits=0 checks=1"), "{log}");
    assert!(log.lines().last().unwrap().ends_with("semantic_hits=1 checks=0"), "{log}");
    assert!(frames(&input, b"", 0).0.is_empty());
    f.put("app/main.wang", "fn main() { unknown(); }");
    let (rows, _) = frames(&input, CHECK.as_bytes(), 1);
    assert_eq!(rows, [document(CHECK_FORMAT, inspect(&input, View::Check(OwnershipMode::Relaxed)))]);
}

#[test]
fn protocol_errors_stop_before_checking_or_echoing_untrusted_frames() {
    let f = Tree::new();
    let input = f.input("app");
    let error = "E_CHECK_SESSION_FRAME";
    for (line, reason) in [
        (CHECK.replace("/1", "/2"), "E_CHECK_SESSION_VERSION"),
        (CHECK.replace("check\"", "other\""), error),
        (CHECK.replace("{", "{\"path\":\"ignored\","), error),
        (CHECK.replace("{", "{\"op\":\"check\","), error),
        ("[\"wang-check-session/1\",\"check\"]\n".into(), error),
        (format!("{}{CHECK}", " ".repeat(MAX_LINE + 1 - CHECK.len())), error),
    ] {
        let (rows, log) = frames(&input, format!("{line}{CHECK}").as_bytes(), 2);
        assert_eq!(rows, [json!({"format":FORMAT,"ok":false,"code":reason})]);
        assert!(log.is_empty());
    }
    for invalid in [CHECK.trim().as_bytes(), &b"\xff\n"[..]] {
        let (rows, log) = frames(&input, invalid, 2);
        assert_eq!(rows[0]["code"], error);
        assert!(log.is_empty());
    }
    let (rows, log) = frames(&input, CHECK.repeat(MAX_CHECKS + 1).as_bytes(), 2);
    assert_eq!(rows.len(), MAX_CHECKS + 1);
    assert_eq!(rows[MAX_CHECKS]["code"], "E_CHECK_SESSION_LIMIT");
    assert_eq!(log.lines().count(), MAX_CHECKS);
}

#[test]
fn current_bytes_layout_interface_profile_and_locks_control_reuse() {
    let f = Tree::new();
    f.dependency();
    let mut input = f.input("app");
    input.profile = Some("local".into());
    let mut session = Session::new();
    let size = |s: &Session| {
        let p = &s.last_success.as_ref().unwrap().program;
        let point = p.structs.values().find(|d| d.name == "Point").unwrap();
        p.value_layout(&point.key).unwrap().size
    };
    compare(&mut session, &input, OwnershipMode::Relaxed, true);
    compare(&mut session, &input, OwnershipMode::Relaxed, true);
    assert_eq!(session.checker.check_stats().hits, 1);
    assert_eq!(size(&session), 4);
    f.put("dep/lib.wang", "pub struct Point { x: uint64; }\npub fn value() -> int { return 3; }\n");
    compare(&mut session, &input, OwnershipMode::Relaxed, true);
    assert_eq!(size(&session), 8);
    assert_eq!(session.checker.check_stats().checks, 2);
    f.put("dep/wang.lock", "version=1\n");
    compare(&mut session, &input, OwnershipMode::Relaxed, true);
    f.put("dep/wang.lock", "version=1\n# same selections, new bytes\n");
    compare(&mut session, &input, OwnershipMode::Relaxed, true);
    assert_eq!(session.checker.check_stats().checks, 4);
    f.put("dep/wang.lock", "version=999\n");
    compare(&mut session, &input, OwnershipMode::Relaxed, false);
    assert_eq!(session.checker.check_stats().checks, 4);
    f.put("dep/wang.lock", "version=1\n");
    f.put("app/wang.toml", &format!("{MANIFEST}{DEP}{PROFILE}deny=['Io']\n"));
    let rejected = compare(&mut session, &input, OwnershipMode::Relaxed, false);
    assert!(rejected["diagnostics"].as_array().unwrap().iter().any(|d| d["code"] == "E_MODULE_DENIED"));
    f.put("app/wang.toml", &format!("{MANIFEST}{DEP}"));
    compare(&mut session, &input, OwnershipMode::Relaxed, false);
    f.put("app/wang.toml", &format!("{MANIFEST}{DEP}{PROFILE}"));
    f.put("dep/lib.wang", "pub fn value(n: int) -> int { return n; }");
    let invalid = compare(&mut session, &input, OwnershipMode::Relaxed, false);
    assert!(invalid["diagnostics"][0]["span"].is_object());
    f.put("dep/lib.wang", "pub fn value() -> int { return 4; }");
    compare(&mut session, &input, OwnershipMode::Relaxed, true);
}

#[test]
fn local_admission_precedes_resolution_and_root_changes_require_restart() {
    let f = Tree::new();
    f.dependency();
    let mut input = f.input("app/main.wang");
    input.profile = Some("local".into());
    let mut session = Session::new();
    compare(&mut session, &input, OwnershipMode::Relaxed, true);
    // Do not invoke the ordinary resolver on deliberately nonlocal edges.
    for spec in ["{git='fixture'}", "{git='fixture',path='../dep'}"] {
        f.put("app/wang.toml", &format!("{MANIFEST}[dependencies]\ndep={spec}\n{PROFILE}"));
        let doc = document(CHECK_FORMAT, session.check(&input, OwnershipMode::Relaxed));
        assert_eq!(doc["diagnostics"][0]["code"], "E_CHECK_SESSION_NONLOCAL", "{doc}");
    }
    f.dependency();
    f.put("dep/wang.toml", "[package]\nname='dep'\nentry='lib.wang'\n[dependencies]\ndep={git='fixture'}\n");
    f.put("dep/lib.wang", "import dep as nested;\npub fn value() -> int { return 3; }");
    let denied = document(CHECK_FORMAT, session.check(&input, OwnershipMode::Relaxed));
    assert_eq!(denied["diagnostics"][0]["code"], "E_CHECK_SESSION_NONLOCAL", "{denied}");
    f.dependency();
    f.put("wang.toml", MANIFEST);
    fs::rename(f.0.join("app/wang.toml"), f.0.join("app/parked.toml")).unwrap();
    let drift = document(CHECK_FORMAT, session.check(&input, OwnershipMode::Relaxed));
    assert!(drift["diagnostics"][0]["message"].as_str().unwrap().contains("project changed"));
    fs::rename(f.0.join("app/parked.toml"), f.0.join("app/wang.toml")).unwrap();
    f.put("app/wang.toml", &format!("{}{PROFILE}", MANIFEST.replace("main.wang", "../outside.wang")));
    f.put("outside.wang", "fn main() {}");
    let mut other = Session::new();
    let escape = document(CHECK_FORMAT, other.check(&f.input("app"), OwnershipMode::Relaxed));
    assert!(escape["diagnostics"][0]["message"].as_str().unwrap().contains("outside its package"));
    f.dependency();
    compare(&mut session, &input, OwnershipMode::Relaxed, true);
}

#[test]
fn ownership_failure_is_not_success_and_repaired_input_recovers() {
    let f = Tree::new();
    let input = f.input("app");
    let mut session = Session::new();
    let bad = "class Ctx { n: int; }\nfn touch(c: Ctx) -> int { return 1; }\n\
               fn main() { var a = new Ctx { n: 0 }; var b = a; Io.Println(\"{touch(a)}\"); }";
    f.put("app/main.wang", bad);
    let failure = compare(&mut session, &input, OwnershipMode::Strict, false);
    assert!(failure["diagnostics"].as_array().unwrap().iter().any(|d| d["code"] == "E_MOVE_USE"));
    assert!(session.last_success.is_none());
    f.put("app/main.wang", &bad.replace("touch(a)", "touch(b)"));
    compare(&mut session, &input, OwnershipMode::Strict, true);
    compare(&mut session, &input, OwnershipMode::Strict, true);
    assert_eq!(session.checker.check_stats().hits, 1);
}
