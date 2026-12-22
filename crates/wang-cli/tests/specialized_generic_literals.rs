#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

mod support;
#[allow(dead_code)]
#[path = "../src/native_test/windows_job.rs"]
mod windows_job;

use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::Duration,
};

const FIXTURE: &str = include_str!("../../../tests/B04SpecializedGenericLiterals.test.wang");
const EXPECTED: &[u8] = b"-128\n0\n1\ntrue\n";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(exe: impl AsRef<Path>, root: &Path, args: &[&str]) -> Output {
    Command::new(exe.as_ref())
        .current_dir(root)
        .creation_flags(0x0800_0000)
        .env_remove("WANG_AOT_CC")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn contextual_generic_literals_match_wbc_archive_and_default_win64_pe() {
    let scratch = Scratch(support::exclusive_temp_dir("checked-generic-literals"));
    let root = &scratch.0;
    let wang = env!("CARGO_BIN_EXE_wang");
    fs::write(root.join("main.wang"), FIXTURE).unwrap();

    let archive = support::wbc_archive(root, "main.wang", "app.wanglib");
    let build = run(wang, root, &["build-bin", "main.wang", "--no-plugins", "-o", "native"]);
    assert!(build.status.success(), "{build:?}");
    let native = root.join("native");
    let receipt: serde_json::Value =
        serde_json::from_slice(&fs::read(native.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(receipt["target"], "bin-aot");
    assert!(receipt["retention"]["pe_runtime"].is_object(), "{receipt}");
    let exe = native.join(receipt["retention"]["image"]["file"].as_str().unwrap());
    assert!(fs::read(&exe).unwrap().starts_with(b"MZ"));

    for (output, archive) in [
        (run(wang, root, &["run", "main.wang"]), false),
        (run(wang, root, &["run", archive.to_str().unwrap()]), true),
        (run(exe, root, &[]), false),
    ] {
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, EXPECTED);
        assert!(output.stderr.as_slice().is_empty(), "{output:?}");
    }
}

#[test]
fn explicit_generic_class_literals_match_source_and_default_win64_pe() {
    const GOOD: &str = r#"
class Pair<L, R> {
    readonly right: R;
    readonly left: L;
    fn Left() -> L { return self.left; }
    fn Right() -> R { return self.right; }
}
fn main() {
    let edges = new Pair<int8, uint16> { left: -128, right: 0xFE_DC };
    let literal = new Pair<int8, uint16> { left: 0b1_11, right: 0xFFFF };
    let narrow: int8 = 7;
    let unsigned: uint16 = 2;
    var same = new Pair { left: narrow, right: unsigned };
    same = literal;
    let extreme = new Pair<uint64, int32> { right: -(-35), left: 18446744073709551615 };
    Io.Println(edges.Left());
    Io.Println(edges.Right());
    Io.Println(same.Left());
    Io.Println(same.Right());
    Io.Println(extreme.Left());
    Io.Println(extreme.Right());
}
"#;
    const EXPECTED: &[u8] = b"-128\n65244\n7\n65535\n18446744073709551615\n35\n";
    const BAD: &str = r#"
class Slot<T> { readonly value: T; }
fn main() {
    let tooBig = new Slot<int8> { value: 128 };
    let negative = new Slot<uint8> { value: -1 };
    let narrow: int8 = 7;
    let typedWiden = new Slot<int32> { value: narrow };
    let wide: int32 = 7;
    let typedNarrow = new Slot<int8> { value: wide };
    let boxed: any = 7;
    let erased = new Slot<int8> { value: boxed };
    let arithmetic = new Slot<int8> { value: 1 + 2 };
}
"#;
    let scratch = Scratch(support::exclusive_temp_dir("explicit-class-integer-literals"));
    let root = &scratch.0;
    let wang = Path::new(env!("CARGO_BIN_EXE_wang"));
    let owned = |exe: &Path, cwd: &Path, args: &str, code: i32| {
        let mut image = windows_job::Image::new(exe);
        image.cwd = Some(cwd);
        image.tail = args;
        let output = image.capture_native_test(Duration::from_secs(20)).expect("owned process");
        assert!(output.issues.is_empty(), "{args}: {:?}", output.issues);
        assert_eq!(output.status.as_ref().and_then(|status| status.code()), Some(code), "{args}: {}",
            String::from_utf8_lossy(&output.stderr));
        output
    };
    fs::write(root.join("main.wang"), GOOD).unwrap();
    let vm = owned(wang, root, "run main.wang", 0);
    assert!(vm.stderr.is_empty());
    assert_eq!(vm.stdout, EXPECTED);
    owned(wang, root, "build-bin main.wang --no-plugins -o native", 0);
    let native = root.join("native");
    let receipt: serde_json::Value =
        serde_json::from_slice(&fs::read(native.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(receipt["target"], "bin-aot");
    assert!(receipt["retention"]["pe_runtime"].is_object(), "{receipt}");
    let leaf = receipt["retention"]["image"]["file"].as_str().unwrap();
    assert_eq!(Path::new(leaf).components().count(), 1);
    assert!(matches!(Path::new(leaf).components().next(), Some(std::path::Component::Normal(_))));
    let exe = native.join(leaf);
    let pe = fs::read(&exe).unwrap();
    assert!(pe.starts_with(b"MZ"));
    let run = owned(&exe, &native, "", 0);
    assert!(run.stderr.is_empty());
    assert_eq!(run.stdout, EXPECTED);

    fs::write(root.join("main.wang"), BAD).unwrap();
    let check = owned(wang, root, "check main.wang --json", 1);
    assert!(check.stderr.is_empty());
    let report: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
    assert_eq!(report["format"], "wang-check/1");
    assert_eq!(report["ok"], false);
    let diagnostics = report["diagnostics"].as_array().unwrap();
    let at = |source: &str| {
        let value = format!("value: {source}");
        BAD.find(&value).unwrap() + "value: ".len()
    };
    let witness = |token: &str, code: Option<&str>, message: &str| {
        let start = at(token);
        assert!(diagnostics.iter().any(|d|
            d["span"]["start"] == start && d["span"]["end"] == start + token.len()
                && code.is_none_or(|code| d["code"] == code)
                && d["message"].as_str().is_some_and(|text| text.contains(message))
        ), "{token}: {report}");
    };
    witness("128", None, "does not fit in \u{60}int8\u{60}");
    witness("-1", Some("E_INT_LITERAL_RANGE"), "does not fit in \u{60}uint8\u{60}");
    witness("narrow", Some("E_GENERIC_CLASS_ARGS"), "independently checked type");
    witness("wide", Some("E_GENERIC_CLASS_ARGS"), "independently checked type");
    witness("boxed", Some("E_GENERIC_CLASS_INFERENCE"), "exact concrete");
    witness("1 + 2", Some("E_GENERIC_CLASS_ARGS"), "independently checked type");
    let refused = owned(wang, root, "build-bin main.wang --no-plugins -o refused", 1);
    assert!(refused.stdout.is_empty());
    assert!(!root.join("refused").exists());
    assert_eq!(fs::read(exe).unwrap(), pe);
}
