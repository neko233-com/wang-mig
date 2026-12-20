// Win64 one-shot typed roots run from source or a sealed cold server
// archive. The ordinary plugin build still cannot erase the typed result.
#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

#[path = "support/fixture_process.rs"]
mod fixture_process;
#[allow(dead_code)]
#[path = "../src/native_test/windows_job.rs"]
mod linked_source_job;
#[allow(dead_code)]
mod support;

const SOURCE: &str = r#"
async fn echo(n: int32) -> int32 { return n; }
fn main() {
    let pending: Task<int32> = Task.Launch(echo, -2147483648);
    let result: int32 = await pending;
    Io.Println(result);
}
"#;

struct Scratch(PathBuf);

impl Scratch {
    fn empty(label: &str) -> Self {
        Self(support::exclusive_temp_dir(label))
    }

    fn new(label: &str) -> Self {
        let scratch = Self::empty(label);
        fs::write(scratch.0.join("entry.wang"), SOURCE).unwrap();
        scratch
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // This is only the exclusive directory reserved by this fixture.
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn wang(dir: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_wang"));
    command
        .current_dir(dir)
        .env_remove("WANG_SANDBOX")
        .env_remove("WANG_JOIN_STATS")
        .env_remove("WANG_AOT_TIMING")
        .env_remove("WANG_AOT_CC")
        .args(args);
    fixture_process::run(&mut command)
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort_unstable();
    names
}

#[test]
fn exact_int32_typed_root_runs_from_source_and_cold_server_archive() {
    let input = Scratch::new("typed-source-root");
    let source_path = input.0.join("entry.wang");
    fs::write(
        input.0.join("wang.toml"),
        "[package]\nname='typed-cold-fixture'\nversion='0.1.0'\nentry='entry.wang'\n",
    ).unwrap();
    let source = wang(&input.0, &["run", "."]);
    assert_eq!(source.status.code(), Some(0), "{source:?}");
    assert_eq!(source.stdout, b"-2147483648\n", "{source:?}");
    assert!(source.stderr.is_empty(), "{source:?}");

    let packed = wang(&input.0, &["build-lib", "--format", "1", ".", "--target", "server", "-o", "app.wanglib"]);
    assert_eq!(packed.status.code(), Some(0), "{packed:?}");
    let bundle = input.0.join("app.wanglib");
    let bytes = fs::read(&bundle).unwrap();
    let body = bytes.strip_prefix(b"WANGLIB\x02").expect("typed cold server framing");
    let header: serde_json::Value = serde_json::from_slice(body).unwrap();
    assert_eq!(header["format"], "wanglib/2");
    assert_eq!(header["abi"], 2);
    assert_eq!(header["target"], "server");
    assert_eq!(header["entry"], "entry.wang");
    assert_eq!(header["files"].as_array().unwrap().len(), 1);
    assert_eq!(header["required"], serde_json::json!(["Io", "Task"]));
    assert_eq!(header["links"], serde_json::json!([]));

    let installed = Scratch::empty("typed-archive-installed");
    assert!(entries(&installed.0).is_empty());
    let installed_bundle = installed.0.join("app.wanglib");
    fs::rename(&bundle, &installed_bundle).unwrap();
    // Delete only the fixture's original loose source; leave the packing
    // manifest/sidecar where they were, never beside the installed archive.
    fs::remove_file(&source_path).unwrap();
    assert_eq!(fs::symlink_metadata(&source_path).unwrap_err().kind(), std::io::ErrorKind::NotFound);
    assert_eq!(entries(&installed.0), ["app.wanglib"]);

    let human = wang(&installed.0, &["run", "app.wanglib"]);
    assert_eq!(human.status.code(), Some(0), "{human:?}");
    assert_eq!(human.stdout, b"-2147483648\n", "{human:?}");
    assert_eq!(human.stderr,
        b"[wanglib] installed typed-cold-fixture v0.1.0 (1 module(s), entry entry.wang)\n",
        "{human:?}");

    let json = wang(&installed.0, &["run", "app.wanglib", "--error-format", "json"]);
    assert_eq!(json.status.code(), Some(0), "{json:?}");
    assert_eq!(json.stdout, b"-2147483648\n", "{json:?}");
    assert!(json.stderr.is_empty(), "JSONL success must not emit a banner: {json:?}");
    assert_eq!(fs::read(installed_bundle).unwrap(), bytes, "cold runs changed the archive");
    assert_eq!(entries(&installed.0), ["app.wanglib", "fixture.stderr", "fixture.stdout"]);
}

#[test]
fn typed_cold_failed_replacement_preserves_owner_and_runs_original_worker_failure() {
    let input = Scratch::empty("typed-cold-failed-replacement");
    let source_path = input.0.join("entry.wang");
    let original = SOURCE
        .replace("{ return n; }", "{ Assert(false); return n; }")
        .replace("Io.Println(result);", "Io.Println(\"unexpected continuation\");");
    fs::write(&source_path, &original).unwrap();
    fs::write(
        input.0.join("wang.toml"),
        "[package]\nname='typed-failure-owner'\nversion='0.1.0'\nentry='entry.wang'\n",
    ).unwrap();

    let pack = ["build-lib", "--format", "1", ".", "--target", "server", "-o", "app.wanglib"];
    let initial = wang(&input.0, &pack);
    assert_eq!(initial.status.code(), Some(0), "{initial:?}");
    let bundle = input.0.join("app.wanglib");
    let sidecar = input.0.join("app.pack.json");
    let owner_archive = fs::read(&bundle).unwrap();
    let owner_sidecar = fs::read(&sidecar).unwrap();
    assert!(owner_archive.starts_with(b"WANGLIB\x02"));
    assert!(serde_json::from_slice::<serde_json::Value>(&owner_sidecar).unwrap().is_object());
    let owner_entries = entries(&input.0);
    assert_eq!(owner_entries,
        ["app.pack.json", "app.wanglib", "entry.wang", "fixture.stderr", "fixture.stdout", "wang.toml"]);

    // A root can only offer a checked leaf; replacing Assert(false) with an
    // actual I/O effect fails checking before touching any owned output.
    let rejected = original.replace("Assert(false);", "Io.Println(n);");
    assert_ne!(rejected, original);
    fs::write(&source_path, rejected).unwrap();
    let replacement = wang(&input.0, &pack);
    assert_eq!(replacement.status.code(), Some(1), "{replacement:?}");
    assert!(replacement.stdout.is_empty(), "{replacement:?}");
    let diagnostic = std::str::from_utf8(&replacement.stderr).unwrap();
    assert!(diagnostic.contains("E_TYPED_TASK_LEAF"), "{diagnostic}");
    assert_eq!(fs::read(&bundle).unwrap(), owner_archive, "existing archive was replaced");
    assert_eq!(fs::read(&sidecar).unwrap(), owner_sidecar, "existing sidecar was replaced");
    assert_eq!(entries(&input.0), owner_entries, "failed pack left a partial or temporary file");

    // Open only the preserved bytes from an otherwise empty cwd. The
    // invalid replacement source and original project never participate.
    let installed = Scratch::empty("typed-cold-failure-installed");
    fs::rename(bundle, installed.0.join("app.wanglib")).unwrap();
    fs::remove_file(source_path).unwrap();
    assert_eq!(entries(&installed.0), ["app.wanglib"]);
    let run = wang(&installed.0, &["run", "app.wanglib", "--error-format", "json"]);
    assert_eq!(run.status.code(), Some(1), "{run:?}");
    assert!(run.stdout.is_empty(), "failed worker exposed its continuation: {run:?}");
    let stderr = std::str::from_utf8(&run.stderr).unwrap();
    let line = stderr.strip_suffix('\n').expect("one newline-terminated diagnostic");
    assert!(!line.contains('\n'), "extra stderr: {stderr:?}");
    let row: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(row["severity"], "error");
    assert_eq!(row["code"], "E_TYPED_TASK_FAILED");
}

#[test]
fn ordinary_v1_server_archive_still_runs_through_cold_dispatch() {
    let input = Scratch::empty("ordinary-v1-pack");
    fs::write(input.0.join("entry.wang"), "fn main() { Io.Println(7); }").unwrap();
    fs::write(
        input.0.join("wang.toml"),
        "[package]\nname='ordinary-v1-fixture'\nversion='0.1.0'\nentry='entry.wang'\n",
    ).unwrap();
    let packed = wang(&input.0, &["build-lib", "--format", "1", ".", "-o", "ordinary.wanglib"]);
    assert_eq!(packed.status.code(), Some(0), "{packed:?}");
    let bundle = input.0.join("ordinary.wanglib");
    let bytes = fs::read(&bundle).unwrap();
    assert!(bytes.starts_with(b"WANGLIB\x01"), "ordinary source lost its v1 framing");

    let installed = Scratch::empty("ordinary-v1-installed");
    fs::rename(bundle, installed.0.join("ordinary.wanglib")).unwrap();
    assert_eq!(entries(&installed.0), ["ordinary.wanglib"]);
    let run = wang(&installed.0, &["run", "ordinary.wanglib"]);
    assert_eq!(run.status.code(), Some(0), "{run:?}");
    assert_eq!(run.stdout, b"7\n", "{run:?}");
    assert_eq!(run.stderr,
        b"[wanglib] installed ordinary-v1-fixture v0.1.0 (1 module(s), entry entry.wang)\n",
        "{run:?}");
}

#[test]
fn exact_int32_typed_root_still_refuses_default_plugin_build() {
    let input = Scratch::new("typed-source-plugin-refused");
    let refused = wang(&input.0, &["build", "entry.wang", "-o", "refused-bin"]);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(refused.stdout.is_empty(), "{refused:?}");
    let stderr = std::str::from_utf8(&refused.stderr).unwrap();
    assert!(stderr.contains("E_TYPED_TASK_EXECUTOR"), "{stderr}");
    assert!(stderr.contains("typed tasks require the checked one-shot source VM"), "{stderr}");
    // Only the input and process helper captures, no output dir/artifact.
    assert_eq!(entries(&input.0), ["entry.wang", "fixture.stderr", "fixture.stdout"]);
}

#[test]
fn typed_source_respects_explicit_task_denial_before_effects() {
    let input = Scratch::new("typed-source-denied");
    let source = SOURCE.replace("fn main() {", "fn main() {\n    Io.Println(\"before-launch\");");
    assert!(source.contains("before-launch"));
    fs::write(input.0.join("entry.wang"), source).unwrap();

    let manifest = input.0.join("wang.toml");
    let policy = "[package]\nname='typed-policy-fixture'\nversion='0.1.0'\nentry='entry.wang'\n[modules]\nallow=['Io','Task']\n";
    fs::write(&manifest, policy).unwrap();
    let allowed = wang(&input.0, &["run", "."]);
    assert_eq!(allowed.status.code(), Some(0), "{allowed:?}");
    assert_eq!(allowed.stdout, b"before-launch\n-2147483648\n", "{allowed:?}");
    assert!(allowed.stderr.is_empty(), "{allowed:?}");

    fs::write(&manifest, format!("{policy}deny=['Task']\n")).unwrap();
    let denied = wang(&input.0, &["run", "."]);
    assert_eq!(denied.status.code(), Some(1), "{denied:?}");
    assert!(denied.stdout.is_empty(), "source ran before Task denial: {denied:?}");
    let stderr = std::str::from_utf8(&denied.stderr).unwrap();
    assert!(stderr.contains("[E_MODULE_DENIED] builtin module \x60Task\x60 is disabled by the project module policy"), "{stderr}");
    assert!(!stderr.contains("E_TYPED_TASK_EXECUTOR"), "wrong executor lane: {stderr}");
}

#[test]
fn stock_source_linked_int32_parent_and_child_return_after_retirement() {
    use std::time::Duration;
    const SOURCE: &str = r#"
        async fn child(n: int32) -> int32 { return n + 1; }
        async fn parent(n: int32) -> int32 {
            let owned: Task<int32> = Task.Launch(child, n);
            let settled: int32 = await owned;
            return settled + 1;
        }
        fn main() -> int32 {
            let ticket: Task<int32> = Task.Launch(parent, 7);
            let result: int32 = await ticket;
            return result;
        }
    "#;
    const POLICY: &str = "[package]\nname='linked-source-fixture'\nversion='1.0.0'\nentry='entry.wang'\n[modules]\nallow=['Assert','Task']\n";
    struct Owned(PathBuf);
    impl Drop for Owned {
        fn drop(&mut self) {
            for name in ["entry.wang", "wang.toml"] { let _ = fs::remove_file(self.0.join(name)); }
            let _ = fs::remove_dir(&self.0);
        }
    }
    let owned = Owned(support::exclusive_temp_dir("stock-linked-int32"));
    let source = owned.0.join("entry.wang");
    let manifest = owned.0.join("wang.toml");
    let run = |tail: &str, code: i32| {
        let mut image = linked_source_job::Image::new(Path::new(env!("CARGO_BIN_EXE_wang")));
        image.cwd = Some(&owned.0);
        image.tail = tail;
        let capture = image.capture_native_test(Duration::from_secs(20)).expect("own stock linked Job");
        assert!(capture.issues.is_empty(), "{:?}", capture.issues);
        assert_eq!(capture.status.and_then(|status| status.code()), Some(code), "{:?}", capture.stderr);
        assert!(capture.stdout.is_empty(), "{:?}", capture.stdout);
        capture.stderr
    };
    let only = |body: Vec<u8>, expected: &str| {
        let stderr = std::str::from_utf8(&body).unwrap();
        let mut rows = stderr.lines();
        let row: serde_json::Value = serde_json::from_str(rows.next().unwrap()).unwrap();
        assert_eq!(row["code"], expected, "{stderr}");
        assert!(rows.next().is_none(), "{stderr}");
    };
    const RUN: &str = "run entry.wang --error-format json";
    fs::write(&manifest, POLICY).unwrap();
    fs::write(&source, SOURCE).unwrap();
    assert!(run(RUN, 9).is_empty());
    fs::write(&source, SOURCE.replace("return n + 1;", "Assert(n == 8); return n + 1;")).unwrap();
    only(run(RUN, 1), "E_TYPED_TASK_FAILED");
    fs::write(&source, SOURCE.replace("let settled: int32", "let alias = owned;\n            let settled: int32")).unwrap();
    assert!(String::from_utf8(run(RUN, 1)).unwrap().contains("E_TYPED_TASK_CONTEXT"));
    fs::write(&source, SOURCE).unwrap();
    assert!(String::from_utf8(run("run . --error-format json", 1)).unwrap().contains("E_TYPED_TASK_CONTEXT"));
    fs::write(&manifest, format!("{POLICY}deny=['Task']\n")).unwrap();
    assert!(String::from_utf8(run(RUN, 1)).unwrap().contains("E_MODULE_DENIED"));
    assert_eq!(fs::read_to_string(&source).unwrap(), SOURCE);
    assert_eq!(fs::read_to_string(&manifest).unwrap(), format!("{POLICY}deny=['Task']\n"));
    assert_eq!(entries(&owned.0), ["entry.wang", "wang.toml"]);
}

#[test]
fn typed_cold_open_failures_preserve_the_public_json_diagnostics() {
    let scratch = Scratch::empty("typed-cold-open-json");
    let path = scratch.0.join("malformed.wanglib");
    let arg = path.to_str().unwrap();
    let options = ["run", arg, "--error-format", "json"];

    let row = |out: Output| {
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        let stderr = std::str::from_utf8(&out.stderr).unwrap();
        assert!(stderr.ends_with('\n'), "{stderr:?}");
        let lines: Vec<_> = stderr.lines().collect();
        assert_eq!(lines.len(), 1, "{stderr:?}");
        let json: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(json.as_object().unwrap().len(), 9, "{json:?}");
        assert_eq!(json["severity"], "error");
        assert!(json["file"].is_null() && json["line"].is_null() && json["column"].is_null(), "{json:?}");
        json
    };

    fs::write(&path, b"WANGLIB\x02{").unwrap();
    let typed = row(wang(&scratch.0, &options));
    assert_eq!(typed["code"], "E_ARCHIVE_TYPED_FORMAT");
    assert!(!typed["message"].as_str().unwrap().contains(arg), "{typed:?}");
    assert!(!typed["message"].as_str().unwrap().contains("malformed.wanglib"), "{typed:?}");

    let deny_profile = row(wang(&scratch.0, &[
        "run", arg, "--error-format", "json", "--profile", "other",
    ]));
    assert_eq!(deny_profile["code"], "E_MODULE_DENIED");
    assert_eq!(deny_profile["message"], "typed cold archives do not accept a profile override");
    assert!(!deny_profile["message"].as_str().unwrap().contains(arg), "{deny_profile:?}");

    fs::write(&path, b"WANGLIB\x01{").unwrap();
    let ordinary = row(wang(&scratch.0, &options));
    assert!(ordinary["code"].is_null(), "{ordinary:?}");
    let message = ordinary["message"].as_str().unwrap();
    assert!(message.starts_with(arg), "{ordinary:?}");
    assert!(message.contains(": invalid .wanglib header: "), "{ordinary:?}");
}
