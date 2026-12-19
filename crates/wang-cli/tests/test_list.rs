use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Suite(PathBuf);

impl Suite {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "wang-list-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        let suite = Self(path);
        fs::create_dir(suite.0.join("unit")).unwrap();
        suite
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.0.join(name), text).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_wang"))
            .current_dir(&self.0)
            .arg("test")
            .args(args)
            .output()
            .unwrap()
    }

    fn list(&self, args: &[&str], ok: bool) -> Value {
        let result = self.run(args);
        assert_eq!(result.status.success(), ok, "{args:?} {result:?}");
        assert!(result.stderr.is_empty(), "{result:?}");
        let doc: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(doc["format"], "wang-tests/1");
        assert_eq!(doc["ok"], ok);
        assert_eq!(doc["diagnostics"].as_array().unwrap().is_empty(), ok);
        if !ok {
            assert_eq!(doc["tests"], json!([]));
        }
        doc
    }
}

impl Drop for Suite {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn checked_list_is_deterministic_and_does_not_execute_hooks_initializers_or_cases() {
    let suite = Suite::new();
    suite.write(
        "wang.toml",
        r#"
[package]
name = "inventory"
version = "0.1.0"
entry = "unit/a.test.wang"
[build]
before = "hook.wang"
after = "hook.wang"
on_fail = "hook.wang"
[modules]
allow = ["Panic"]
[modules.profiles.local]
allow = ["Panic"]
deny = ["Net"]
"#,
    );
    suite.write("hook.wang", r#"fn main() { Panic("hook ran"); }"#);
    let other = if cfg!(windows) { "linux" } else { "windows" };
    suite.write(
        "unit/a.test.wang",
        &format!(
            r#"
        fn bomb() -> int {{ Panic("initializer ran"); return 7; }}
        var startup: int = bomb();
        @Test fn z_case() {{ Panic("test ran"); }}
        @Skip @Test fn b_skip() {{}}
        @Platform("{other}") @Test fn a_foreign() {{}}
        @Test fn with_argument(x: int) {{}}
        @Ignore @Test fn c_ignore() {{}}
        fn main() {{ Panic("main ran"); }}
    "#
        ),
    );
    suite.write("unit/b.test.wang", "@Test fn z_case() {}");
    fs::create_dir(suite.0.join("build-no")).unwrap();
    suite.write("build-no/broken.test.wang", "not valid wang");
    let args = [".", "--list", "--json", "--profile", "local"];
    let doc = suite.list(&args, true);
    assert_eq!(doc, suite.list(&["--list"], true));
    assert_eq!(doc["host"], std::env::consts::OS);
    assert_eq!(doc["files"], 2);
    assert_eq!(doc["total"], 5);
    assert_eq!(doc["runnable"], 2);
    assert_eq!(doc["skipped"], 3);
    let cases = &doc["tests"];
    assert_eq!(cases[0]["file"], "unit/a.test.wang");
    assert_eq!(cases[0]["group"], "unit/a");
    assert_eq!(cases[0]["function"], "a_foreign");
    assert_eq!(cases[0]["platform"], other);
    assert_eq!(cases[0]["skip_reason"], "platform");
    assert_eq!(cases[1]["skip_reason"], "skip");
    assert_eq!(cases[2]["skip_reason"], "ignore");
    assert!(cases[3]["skip_reason"].is_null());
    assert_eq!(cases[4]["file"], "unit/b.test.wang");
    assert_eq!(doc["excluded"][0]["function"], "with_argument");
    assert!(!suite.run(&[".", "--strict"]).status.success());
}

#[test]
fn single_file_filters_and_malformed_inputs() {
    let suite = Suite::new();
    suite.write(
        "unit/a.test.wang",
        "@Test fn accept() {} @Test fn reject() {}",
    );
    suite.write("unit/b.test.wang", "@Test fn invalid() { missing(); }");
    suite.write("single.wang", "@Test fn legacy() {}");
    let doc = suite.list(&[".", "acc", "--list", "--json", "--group", "unit/a"], true);
    assert_eq!(doc["total"], 1);
    assert_eq!(doc["tests"][0]["function"], "accept");
    let doc = suite.list(&["single.wang", "--list", "--json"], true);
    assert_eq!(doc["tests"][0]["file"], "single.wang");
    let doc = suite.list(&["single.wang", "none", "--list"], true);
    assert_eq!(doc["total"], 0);
    suite.list(&[".", "--list", "--json"], false);
    suite.list(&[".", "--list", "--group", "missing"], false);
    suite.list(&["single.wang", "--list", "--profile", "missing"], false);
    suite.write("single.wang", r#"@Platform("nowhere") @Test fn bad() {}"#);
    suite.list(&["single.wang", "--list", "--json"], false);
}

#[test]
fn catalog_keeps_exact_unicode_path_components() {
    let suite = Suite::new();
    suite.write("unit/\u{6c6a}.test.wang", "@Test fn named_case() {}");
    let doc = suite.list(&[".", "--list", "--json", "--group", "unit/\u{6c6a}"], true);
    assert_eq!(doc["total"], 1);
    assert_eq!(doc["tests"][0]["file"], "unit/\u{6c6a}.test.wang");
    assert_eq!(doc["tests"][0]["group"], "unit/\u{6c6a}");
    let groups = suite.run(&[".", "--list-groups", "--group", "unit\\\u{6c6a}"]);
    assert!(groups.status.success(), "{groups:?}");
    assert_eq!(std::str::from_utf8(&groups.stdout).unwrap().trim(), "unit/\u{6c6a}");
}

#[cfg(unix)]
#[test]
fn catalog_refuses_ambiguous_or_lossy_labels_without_partial_tests() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let suite = Suite::new();
    suite.write("unit/a.test.wang", "@Test fn nested_case() {}");
    let alias = "unit\\a.test.wang";
    suite.write(alias, "@Test fn alias_case() {}");
    let doc = suite.list(&[".", "--list", "--json", "--group", "unit/a"], false);
    assert_eq!(doc["files"], 0);
    assert_eq!(doc["diagnostics"][0]["message"], "test paths must use unambiguous UTF-8 relative labels");
    fs::remove_file(suite.0.join(alias)).unwrap();

    // APFS rejects non-UTF-8 file names at the syscall boundary.
    if cfg!(not(target_os = "macos")) {
        let invalid = OsStr::from_bytes(b"\xff.test.wang");
        fs::write(suite.0.join("unit").join(invalid), "@Test fn invalid_name() {}").unwrap();
        let doc = suite.list(&[".", "--list", "--json"], false);
        assert_eq!(doc["files"], 0);
        assert_eq!(doc["diagnostics"][0]["message"], "test paths must use unambiguous UTF-8 relative labels");
    }
}

#[cfg(unix)]
#[test]
fn invalid_workspace_test_label_preflights_before_any_hook_or_group_output() {
    let suite = Suite::new();
    fs::create_dir_all(suite.0.join("unit/child/unit")).unwrap();
    suite.write("wang.project.toml", "[workspace]\nmembers = ['.']\n");
    suite.write("wang.toml", concat!(
        "[package]\nname='parent'\nversion='0.1.0'\nentry='unit/a.test.wang'\n",
        "[build]\nbefore='before.wang'\non_fail='fail.wang'\n",
    ));
    suite.write("unit/child/wang.toml",
        "[package]\nname='child'\nversion='0.1.0'\nentry='unit/a.test.wang'\n");
    suite.write("before.wang", r#"fn main() { Io.Println("unexpected-before"); }"#);
    suite.write("fail.wang", r#"fn main() { Io.Println("unexpected-on-fail"); }"#);
    suite.write("unit/a.test.wang", r#"@Test fn parent_case() { Panic("unexpected-parent"); }"#);
    suite.write("unit/child/unit/a.test.wang", "@Test fn child_case() {}");
    suite.write("unit/child/unit/child_only.test.wang", "@Test fn child_only() {}");
    let alias = "unit/child/unit\\a.test.wang";
    suite.write(alias, "@Test fn ambiguous() {}");

    for args in [
        &[".", "--all", "--group", "unit/a"][..],
        &[".", "--all", "--list-groups", "--group", "unit/a"][..],
        &["unit/child", "--group", "unit/a"][..],
    ] {
        let output = suite.run(args);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let errors = std::str::from_utf8(&output.stderr).unwrap();
        assert!(errors.contains("test paths must use unambiguous UTF-8 relative labels"), "{errors}");
        assert!(!errors.contains("unexpected-") && !errors.contains("unit\\a.test.wang"), "{errors}");
    }

    // A valid label absent in the first member remains a per-member error.
    // Its hooks need not run; the other member's selected test still runs.
    fs::remove_file(suite.0.join(alias)).unwrap();
    let output = suite.run(&[".", "--all", "--group", "unit/child_only", "--strict"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let errors = std::str::from_utf8(&output.stderr).unwrap();
    let report = std::str::from_utf8(&output.stdout).unwrap();
    assert!(errors.contains("unknown test group: unit/child_only"), "{errors}");
    assert!(report.contains("child_only ... ok") && report.contains("1 ok, 1 failed"), "{report}");
    assert!(!errors.contains("unexpected-") && !report.contains("unexpected-"), "{output:?}");
}

#[cfg(unix)]
#[test]
fn invalid_workspace_member_label_preflights_before_any_member_output() {
    let suite = Suite::new();
    let child = "unit/bad\\member";
    fs::create_dir_all(suite.0.join(child)).unwrap();
    suite.write("wang.project.toml", "[workspace]\nmembers = ['.']\n");
    suite.write("wang.toml", concat!(
        "[package]\nname='parent'\nversion='0.1.0'\nentry='unit/a.test.wang'\n",
        "[build]\nbefore='before.wang'\non_fail='before.wang'\n",
    ));
    suite.write("before.wang", r#"fn main() { Io.Println("unexpected-hook"); }"#);
    suite.write("unit/a.test.wang", "@Test fn parent_case() {}");
    suite.write(&format!("{child}/wang.toml"),
        "[package]\nname='child'\nversion='0.1.0'\nentry='a.test.wang'\n");
    suite.write(&format!("{child}/a.test.wang"), "@Test fn child_case() {}");

    let catalog = suite.run(&[".", "--all", "--list", "--json"]);
    assert_eq!(catalog.status.code(), Some(1), "{catalog:?}");
    let doc: Value = serde_json::from_slice(&catalog.stdout).unwrap();
    assert_eq!(doc["members"], json!([]));
    let message = doc["diagnostics"][0]["message"].as_str().unwrap();
    assert_eq!(message, "test paths must use unambiguous UTF-8 relative labels");
    for args in [&[".", "--all"][..], &[".", "--all", "--list-groups"][..]] {
        let output = suite.run(args);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let errors = std::str::from_utf8(&output.stderr).unwrap();
        assert!(errors.contains(message), "{errors}");
        assert!(!errors.contains("bad\\member") && !errors.contains("unexpected-hook"), "{errors}");
    }
}

#[test]
fn conflicting_run_flags_are_rejected_before_execution() {
    let suite = Suite::new();
    suite.write("unit/a.test.wang", "@Test fn run() { Panic(\"ran\"); }");
    for opt in [
        "--strict",
        "--native",
        "--list-groups",
        "-q",
        "-v",
        "--jobs=1",
    ] {
        let out = suite.run(&[".", "--list", "--json", opt]);
        assert_eq!(out.status.code(), Some(2), "{opt}: {out:?}");
        assert!(out.stdout.is_empty());
    }
    assert_eq!(suite.run(&["--json"]).status.code(), Some(2));
}

#[test]
fn workspace_catalog_keeps_same_name_members_and_nested_tests_separate() {
    let suite = Suite::new();
    let base = &suite.0;
    fs::create_dir_all(base.join("unit/child/unit")).unwrap();
    suite.write("wang.project.toml", "[workspace]\nmembers = ['.']\n");
    let member = concat!(
        "[package]\nname='same-package'\nversion='0.1.0'\nentry='unit/a.test.wang'\n",
        "[build]\nbefore='hook.wang'\nafter='hook.wang'\n",
        "[modules.profiles.local]\nallow=['Io']\n",
    );
    suite.write("wang.toml", member);
    suite.write("unit/child/wang.toml", member);
    let hook = "fn main() { Io.Println(\"hook output should not be in discovery\"); }\n";
    suite.write("hook.wang", hook);
    suite.write("unit/child/hook.wang", hook);
    suite.write("unit/a.test.wang", concat!(
        "fn startup() -> int32 { Io.Println(\"initializer should not run\"); return 7; }\n",
        "var state: int32 = startup();\n",
        "@Test fn same_case() { Io.Println(\"test should not run\"); }\n",
    ));
    suite.write("unit/child/unit/a.test.wang", "@Skip @Test fn same_case() {}\n");

    let args = [".", "same_case", "--list", "--all", "--json", "--group", "unit/a", "--profile", "local"];
    let out = suite.run(&args);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    assert!(std::str::from_utf8(&out.stdout).unwrap().lines().count() == 1);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["format"], "wang-workspace-tests/1");
    assert_eq!(doc["ok"], true);
    assert_eq!(doc["host"], std::env::consts::OS);
    assert_eq!(doc["diagnostics"], json!([]));

    let members = doc["members"].as_array().unwrap();
    assert_eq!(members.len(), 2);
    for (index, label) in [".", "unit/child"].into_iter().enumerate() {
        let found = &members[index];
        assert_eq!(found["path"], label);
        assert_eq!(found["package"], "same-package");
        assert_eq!(found["files"], 1);
        assert_eq!(found["total"], 1);
        assert_eq!(found["skipped"], index);
        assert_eq!(found["runnable"], 1 - index);
        assert_eq!(found["excluded"], json!([]));
        let tests = found["tests"].as_array().unwrap();
        assert_eq!(tests.len(), 1);
        assert_eq!(tests[0]["file"], "unit/a.test.wang");
        assert_eq!(tests[0]["group"], "unit/a");
        assert_eq!(tests[0]["function"], "same_case");
        assert_eq!(tests[0]["skip_reason"], if index == 0 { Value::Null } else { json!("skip") });
    }
    assert!(!base.join("wang.lock").exists());
    assert!(!base.join("unit/child/wang.lock").exists());
}
