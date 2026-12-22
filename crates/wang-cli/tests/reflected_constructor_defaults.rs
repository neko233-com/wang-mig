#[allow(dead_code)]
mod support;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..32 {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("wang-reflection-init-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create scratch directory: {e}"),
            }
        }
        panic!("no exclusive reflection test directory available");
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn command(path: impl AsRef<Path>, cwd: &Path) -> Command {
    let mut cmd = Command::new(path.as_ref());
    cmd.current_dir(cwd);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd
}

fn wang(cwd: &Path, args: &[&str]) -> Output {
    command(env!("CARGO_BIN_EXE_wang"), cwd)
        .env_remove("WANG_AOT_CC")
        .args(args)
        .output()
        .unwrap()
}

const UNSAFE_CLASS: &str = "class Child { id: int32; }\nclass Parent { child: Child; }\n";

#[test]
fn literal_required_fields_fail_check_and_packing_before_entry() {
    let scratch = Scratch::new();
    let source = format!(
        "{UNSAFE_CLASS}// 中文\nfn main() {{ Io.Println(\"entry\"); Reflect.New(\"Parent\"); }}"
    );
    fs::write(scratch.0.join("main.wang"), &source).unwrap();
    let check = wang(&scratch.0, &["check", "main.wang", "--json"]);
    assert!(!check.status.success(), "{check:?}");
    let json: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
    assert_eq!(json["format"], "wang-check/1");
    assert_eq!(json["ok"], false);
    let error = &json["diagnostics"][0];
    assert_eq!(error["code"], "E_REFLECT_INIT_REQUIRED");
    let lo = error["span"]["start"].as_u64().unwrap() as usize;
    let hi = error["span"]["end"].as_u64().unwrap() as usize;
    assert_eq!(&source[lo..hi], "\"Parent\"");
    for args in [
        &["run", "main.wang"][..],
        &["build", "main.wang", "--no-plugins", "-o", "native"][..],
    ] {
        let blocked = wang(&scratch.0, args);
        assert!(!blocked.status.success(), "{blocked:?}");
        assert!(blocked.stdout.is_empty(), "{blocked:?}");
        let message = String::from_utf8_lossy(&blocked.stderr);
        assert!(
            message.contains("E_REFLECT_INIT_REQUIRED") && message.contains("Parent.child"),
            "{message}"
        );
    }
    let archive_error = support::try_wbc_archive_to(&scratch.0, "main.wang", "bad.wanglib", "server")
        .unwrap_err();
    assert!(
        archive_error.contains("E_REFLECT_INIT_REQUIRED") && archive_error.contains("Parent.child"),
        "{archive_error}"
    );
    assert!(!scratch.0.join("native/wang.pack.json").exists());
    assert!(!scratch.0.join("bad.wanglib").exists());
}

#[test]
fn dynamic_vm_name_is_evaluated_once_and_invalid_defaults_do_not_escape() {
    let scratch = Scratch::new();
    let source = format!(
        r#"{UNSAFE_CLASS}
fn select() -> string {{
    Io.Println("selected");
    return "Parent";
}}
fn main() {{
    let value = Reflect.New(select()) as Parent;
    Io.Println("escaped");
}}
"#
    );
    fs::write(scratch.0.join("main.wang"), source).unwrap();
    assert!(wang(&scratch.0, &["check", "main.wang"]).status.success());
    let vm = wang(&scratch.0, &["run", "main.wang"]);
    assert!(!vm.status.success(), "{vm:?}");
    assert_eq!(vm.stdout, b"selected\n");
    let message = String::from_utf8_lossy(&vm.stderr);
    assert!(
        message.contains("Parent.child") && message.contains("explicit fields"),
        "{message}"
    );
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn valid_reflection_and_explicit_initialization_run_in_vm_and_win64_pe() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(
        dir.join("main.wang"),
        include_str!("../../../tests/ReflectCheckedDefaults.test.wang"),
    )
    .unwrap();
    let vm = wang(dir, &["run", "main.wang"]);
    assert!(vm.status.success(), "{vm:?}");
    assert!(vm.stderr.is_empty(), "{vm:?}");
    assert_eq!(vm.stdout, b"reflected fields initialized\n");

    let build = wang(dir, &["build", "main.wang", "--no-plugins", "-o", "native"]);
    assert!(build.status.success(), "{build:?}");
    let out = dir.join("native");
    let pack: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("wang.pack.json")).unwrap()).unwrap();
    assert_eq!(pack["target"], "bin-aot");
    assert!(pack["retention"]["pe_runtime"].is_object(), "{pack}");
    let program = pack["retention"]["image"]["file"].as_str().unwrap();
    let native = command(out.join(program), dir).output().unwrap();
    assert!(native.status.success(), "{native:?}");
    assert_eq!(native.stdout, vm.stdout);
    assert_eq!(native.stderr, vm.stderr);
}
