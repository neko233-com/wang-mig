//! VM vs hosted-native parity for the legacy direct Fs / Os / Yaml builtins.
//!
//! Every positive case runs through both `wang test --strict` (VM) and
//! `wang test --strict --native` (AOT). Refusal cases assert that both backends
//! fail with the same stable error code; there is no silent VM fallback.
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

#[allow(dead_code)]
mod support;

struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        Self(support::exclusive_temp_dir(label))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(dir)
        .env_remove("WANG_SANDBOX")
        .env_remove("WANG_AOT_CC")
        .args(args)
        .output()
        .unwrap()
}

fn combined(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

const POSITIVE_FIXTURE: &str = r##"
@Test fn os_platform() {
    let platform = Os.Platform();
    Assert(platform == "macos" || platform == "linux");
}

@Test fn os_getenv_absent() {
    AssertEq(Os.Getenv("WANG_AOT_PARITY_DEFINITELY_UNSET"), "");
}

@Test fn fs_read_to_string() {
    AssertEq(Fs.ReadToString("sample.txt"), "hello 世界\n");
    AssertEq(Fs.ReadToString("empty.txt"), "");
}

@Test fn fs_write_string() {
    Fs.WriteString("written.txt", "line one\nline two\n");
    AssertEq(Fs.ReadToString("written.txt"), "line one\nline two\n");
    Fs.WriteString("written.txt", "overwrite");
    AssertEq(Fs.ReadToString("written.txt"), "overwrite");
}

@Test fn fs_remove_file() {
    Fs.WriteString("remove-file.txt", "bye");
    Fs.Remove("remove-file.txt");
    Assert(!Fs.Exists("remove-file.txt"));
}

@Test fn fs_remove_dir() {
    Fs.CreateDirAll("remove-dir/child");
    Fs.WriteString("remove-dir/child/a.txt", "a");
    Fs.Remove("remove-dir");
    Assert(!Fs.Exists("remove-dir"));
}

@Test fn fs_create_dir_all() {
    Fs.CreateDirAll("nested/one/two");
    Fs.CreateDirAll("nested/one/two");
    Assert(Fs.Exists("nested/one/two"));
    Fs.WriteString("nested/one/two/leaf.txt", "leaf");
    AssertEq(Fs.ReadToString("nested/one/two/leaf.txt"), "leaf");
}

@Test fn fs_list_dir() {
    let entries = Fs.ListDir("listing");
    AssertEq(entries.Len(), 3);
    AssertEq(entries.Get(0), "a.txt");
    AssertEq(entries.Get(1), "b.txt");
    AssertEq(entries.Get(2), "sub");
}

@Test fn fs_cwd() {
    let cwd = Fs.Cwd();
    Assert(cwd.Len() > 0);
    AssertEq(Fs.Canonicalize("."), cwd);
}

@Test fn fs_canonicalize() {
    Fs.CreateDirAll("canon-nested/dir");
    AssertEq(Fs.Canonicalize("sample.txt"), Fs.Cwd() + "/sample.txt");
    AssertEq(Fs.Canonicalize("canon-nested/dir/../../sample.txt"), Fs.Cwd() + "/sample.txt");
}

@Test fn yaml_stringify() {
    AssertEq(Yaml.Stringify(Json.Null()), "null\n");
    AssertEq(Yaml.Stringify(Json.FromBool(true)), "true\n");
    AssertEq(Yaml.Stringify(Json.FromI64(42)), "42\n");
    AssertEq(Yaml.Stringify(Json.FromF64(1.5)), "1.5\n");
    AssertEq(Yaml.Stringify(Json.FromString("hello")), "hello\n");
    AssertEq(Yaml.Stringify(Json.FromString("")), "''\n");
    AssertEq(Yaml.Stringify(Json.FromString("42")), "'42'\n");
    AssertEq(Yaml.Stringify(Json.FromString("true")), "'true'\n");
    AssertEq(Yaml.Stringify(Json.FromString("a: b")), "'a: b'\n");
    AssertEq(Yaml.Stringify(Json.FromString("a\nb")), "|-\n  a\n  b\n");
    AssertEq(Yaml.Stringify(Json.FromString("a\n")), "|\n  a\n");
    AssertEq(Yaml.Stringify(Json.FromString("a\t\rb")), "\"a\\t\\rb\"\n");
    AssertEq(Yaml.Stringify(Json.FromString("a\u{1}b")), "\"a\\x01b\"\n");
    AssertEq(Yaml.Stringify(Json.FromString("'hi'")), "'''hi'''\n");
    AssertEq(Yaml.Stringify(Json.FromString("2026-01-01")), "2026-01-01\n");
    AssertEq(Yaml.Stringify(Json.Object()), r#"{}"# + "\n");
    AssertEq(Yaml.Stringify(Json.Array()), "[]\n");
    let obj = Json.Object();
    Json.Set(obj, "z", Json.FromI64(2));
    Json.Set(obj, "a", Json.FromI64(1));
    Json.Set(obj, "b", Json.FromString("x"));
    AssertEq(Yaml.Stringify(obj), "a: 1\nb: x\nz: 2\n");
    let nested = Json.Object();
    Json.Set(nested, "inner", obj);
    AssertEq(Yaml.Stringify(nested), "inner:\n  a: 1\n  b: x\n  z: 2\n");
    let arr = Json.Array();
    Json.Push(arr, Json.FromI64(1));
    Json.Push(arr, Json.FromString("two"));
    AssertEq(Yaml.Stringify(arr), "- 1\n- two\n");
    let arr2 = Json.Array();
    Json.Push(arr2, obj);
    Json.Push(arr2, arr);
    AssertEq(Yaml.Stringify(arr2), "- a: 1\n  b: x\n  z: 2\n- - 1\n  - two\n");
    AssertEq(Yaml.Stringify(Json.Parse(r#"{"b":[1,"two"]}"#)), "b:\n- 1\n- two\n");
    AssertEq(
        Yaml.Stringify(Json.Parse(r#"{"b":{"c":[1,2],"d":{"e":3}}}"#)),
        "b:\n  c:\n  - 1\n  - 2\n  d:\n    e: 3\n",
    );
}
"##;

fn write_positive_fixture(dir: &Path) -> &'static str {
    fs::create_dir_all(dir.join("listing")).unwrap();
    fs::create_dir_all(dir.join("listing/sub")).unwrap();
    fs::write(dir.join("listing/a.txt"), "a").unwrap();
    fs::write(dir.join("listing/b.txt"), "b").unwrap();
    fs::write(dir.join("sample.txt"), "hello 世界\n").unwrap();
    fs::write(dir.join("empty.txt"), "").unwrap();
    fs::write(dir.join("parity.test.wang"), POSITIVE_FIXTURE).unwrap();
    "parity.test.wang"
}

#[test]
fn direct_builtins_match_vm_in_strict_mode() {
    let scratch = Scratch::new("aot-direct-builtins-vm");
    let fixture = write_positive_fixture(&scratch.0);
    let out = cli(&scratch.0, &["test", fixture, "--strict", "-j", "1"]);
    assert!(out.status.success(), "{}", combined(&out));
    assert!(combined(&out).contains("11 passed"), "{}", combined(&out));
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn direct_builtins_match_vm_in_native_strict_mode() {
    let scratch = Scratch::new("aot-direct-builtins-native");
    let fixture = write_positive_fixture(&scratch.0);
    let out = cli(
        &scratch.0,
        &["test", fixture, "--strict", "--native", "-j", "1"],
    );
    assert!(out.status.success(), "{}", combined(&out));
    assert!(combined(&out).contains("11 passed"), "{}", combined(&out));
    let text = combined(&out);
    assert!(!text.contains(" unsupported:"), "{text}");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn os_getenv_matches_vm_and_native_with_real_environment() {
    let scratch = Scratch::new("aot-direct-getenv");
    let source = r#"
fn main() {
    Io.Println("[" + Os.Platform() + "]");
    Io.Println("[" + Os.Getenv("WANG_AOT_PARITY_ENV") + "]");
    Io.Println("[" + Os.Getenv("WANG_AOT_PARITY_UNSET") + "]");
}
"#;
    fs::write(scratch.0.join("main.wang"), source).unwrap();
    let vm = Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(&scratch.0)
        .env_remove("WANG_SANDBOX")
        .env("WANG_AOT_PARITY_ENV", "visible-value")
        .env_remove("WANG_AOT_PARITY_UNSET")
        .args(["run", "main.wang"])
        .output()
        .unwrap();
    assert!(vm.status.success(), "{}", combined(&vm));
    let expected = format!("[{}]\n[visible-value]\n[]\n", std::env::consts::OS);
    assert_eq!(String::from_utf8_lossy(&vm.stdout), expected);

    let build = Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(&scratch.0)
        .env_remove("WANG_SANDBOX")
        .args(["build", "main.wang", "--no-plugins", "-o", "out"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", combined(&build));
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(scratch.0.join("out/wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    let image = pack["retention"]["image"]["file"].as_str().unwrap();
    let native = Command::new(scratch.0.join("out").join(image))
        .current_dir(&scratch.0)
        .env_remove("WANG_SANDBOX")
        .env("WANG_AOT_PARITY_ENV", "visible-value")
        .env_remove("WANG_AOT_PARITY_UNSET")
        .output()
        .unwrap();
    assert!(native.status.success(), "{}", combined(&native));
    assert_eq!(String::from_utf8_lossy(&native.stdout), expected);
    assert!(native.stderr.is_empty(), "{native:?}");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn direct_builtin_refusals_carry_stable_codes_on_both_backends() {
    let cases: &[(&str, &str, &str)] = &[
        (
            "read_missing",
            "@Test fn read_missing() { Fs.ReadToString(\"absent.txt\"); }",
            "[E_TRAP_IO_UNAVAILABLE]",
        ),
        (
            "read_invalid_utf8",
            "@Test fn read_invalid_utf8() { Fs.ReadToString(\"bad.bin\"); }",
            "[E_TRAP_IO_UNAVAILABLE]",
        ),
        (
            "write_missing_parent",
            "@Test fn write_missing_parent() { Fs.WriteString(\"no/such/dir/out.txt\", \"x\"); }",
            "fs.write_string",
        ),
        (
            "remove_missing",
            "@Test fn remove_missing() { Fs.Remove(\"absent.txt\"); }",
            "fs.remove",
        ),
        (
            "create_dir_all_on_file",
            "@Test fn create_dir_all_on_file() { Fs.CreateDirAll(\"sample.txt\"); }",
            "fs.create_dir_all",
        ),
        (
            "list_dir_missing",
            "@Test fn list_dir_missing() { Fs.ListDir(\"absent-dir\"); }",
            "fs.list_dir",
        ),
        (
            "canonicalize_missing",
            "@Test fn canonicalize_missing() { Fs.Canonicalize(\"absent.txt\"); }",
            "fs.canonicalize",
        ),
    ];
    for (label, body, code) in cases {
        let scratch = Scratch::new(&format!("aot-direct-refusal-{label}"));
        fs::write(scratch.0.join("sample.txt"), "ok").unwrap();
        fs::write(scratch.0.join("bad.bin"), [0xffu8, 0xfe]).unwrap();
        let fixture = format!("{label}.test.wang");
        fs::write(scratch.0.join(&fixture), body).unwrap();
        for extra in [[].as_slice(), ["--native"].as_slice()] {
            let mut args = vec!["test", fixture.as_str(), "--strict"];
            args.extend_from_slice(extra);
            let out = cli(&scratch.0, &args);
            let text = combined(&out);
            assert!(!out.status.success(), "{label} {extra:?}: {text}");
            assert!(
                text.contains(code),
                "{label} {extra:?}: expected `{code}` in {text}"
            );
            assert!(!text.contains(" unsupported:"), "{label} {extra:?}: {text}");
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn yaml_stringify_exotic_block_indentation_rejects_with_stable_code() {
    let scratch = Scratch::new("aot-direct-yaml-reject");
    let fixture = "reject.test.wang";
    fs::write(
        scratch.0.join(fixture),
        "@Test fn exotic() { Yaml.Stringify(Json.FromString(\" a\\nb\")); }\n",
    )
    .unwrap();
    let vm = cli(&scratch.0, &["test", fixture, "--strict"]);
    assert!(vm.status.success(), "{}", combined(&vm));
    let native = cli(&scratch.0, &["test", fixture, "--strict", "--native"]);
    assert!(!native.status.success(), "{}", combined(&native));
    assert!(
        combined(&native).contains("[E_NATIVE_YAML_UNSUPPORTED]"),
        "{}",
        combined(&native)
    );
}
