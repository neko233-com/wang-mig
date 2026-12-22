#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

mod support;

use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const FIXTURE: &str = include_str!("../../../tests/SimdFloat32CompareSelect.test.wang");
const EXPECTED: &[u8] =
    b"int32x4(-1, 0, 0, 0)\nint32x4(0, 0, 0, -1)\n3212836864\n1065353216\n2147483648\n1077936128\n12345\n";

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn hidden(exe: impl AsRef<Path>, root: &Path, args: &[&str]) -> Output {
    Command::new(exe.as_ref())
        .current_dir(root)
        .creation_flags(0x0800_0000)
        .env_remove("WANG_AOT_CC")
        .env_remove("WANG_AOT_MEMSTATS")
        .args(args)
        .output()
        .unwrap()
}

fn wang(root: &Path, args: &[&str]) -> Output {
    hidden(env!("CARGO_BIN_EXE_wang"), root, args)
}

fn build_pe(root: &Path, source: &str, dir: &str) -> PathBuf {
    let result = wang(root, &["build", source, "--no-plugins", "-o", dir]);
    assert!(result.status.success(), "{result:?}");
    let dir = root.join(dir);
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object(), "{pack}");
    let image = dir.join(pack["retention"]["image"]["file"].as_str().unwrap());
    assert!(fs::read(&image).unwrap().starts_with(b"MZ"));
    image
}

#[test]
fn ordinary_vector_clamp_matches_wbc_archive_and_default_win64_pe() {
    let scratch = Scratch(support::exclusive_temp_dir("simd-compare-select"));
    let root = &scratch.0;
    fs::write(root.join("main.wang"), FIXTURE).unwrap();
    let archive = support::wbc_archive(root, "main.wang", "app.wanglib");
    let native = build_pe(root, "main.wang", "native");
    for (out, archived) in [
        (wang(root, &["run", "main.wang"]), false),
        (wang(root, &["run", archive.to_str().unwrap()]), true),
        (hidden(native, root, &[]), false),
    ] {
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, EXPECTED);
        assert!(out.stderr.as_slice().is_empty(), "{out:?}");
    }

    let denied = root.join("denied");
    fs::create_dir(&denied).unwrap();
    fs::write(denied.join("wang.toml"), r#"
[package]
name = "deny-simd"
entry = "main.wang"
[modules]
allow = ["Io"]
deny = ["Simd"]
"#).unwrap();
    fs::write(denied.join("main.wang"), r#"
fn compare(a: float32x4, b: float32x4) -> int32x4 { return Simd.LessFloat32(a,b); }
fn pick(m: int32x4, a: float32x4, b: float32x4) -> float32x4 { return Simd.SelectFloat32(m,a,b); }
fn main() {}
"#).unwrap();
    let denied = wang(&denied, &["check", "."]);
    assert!(!denied.status.success(), "{denied:?}");
    assert!(String::from_utf8_lossy(&denied.stderr).contains("E_MODULE_DENIED"), "{denied:?}");
}

#[test]
fn nonfirst_nan_lanes_abort_before_later_effects_on_all_ordinary_paths() {
    let scratch = Scratch(support::exclusive_temp_dir("simd-compare-nan"));
    let root = &scratch.0;
    for (left, source, out_dir) in [(true, "left.wang", "left-native"), (false, "right.wang", "right-native")] {
        let program = format!(r#"
fn operand(digit: int32, unordered: bool) -> float32x4 {{
    Io.Println(digit);
    if (unordered) {{
        let qnan = Math.Float32FromBits(0x7fc00000);
        return Simd.Float32x4(1.0, qnan, 3.0, qnan);
    }}
    return Simd.Float32x4(0.0, 2.0, 4.0, 6.0);
}}
fn main() {{
    let mask = Simd.LessFloat32(operand(41, {left}), operand(42, {}));
    Io.Println(mask);
    Io.Println(99);
}}
"#, !left);
        fs::write(root.join(source), program).unwrap();
        let archive = support::wbc_archive(root, source, "app.wanglib");
        let native = build_pe(root, source, out_dir);
        for (out, archived) in [
            (wang(root, &["run", source]), false),
            (wang(root, &["run", archive.to_str().unwrap()]), true),
            (hidden(native, root, &[]), false),
        ] {
            assert_eq!(out.status.code(), Some(1), "{out:?}");
            assert_eq!(out.stdout, b"41\n42\n", "{out:?}");
            let message = String::from_utf8_lossy(out.stderr.as_slice());
            assert_eq!(message.matches("cannot compare NaN").count(), 1, "{out:?}");
        }
    }
}
