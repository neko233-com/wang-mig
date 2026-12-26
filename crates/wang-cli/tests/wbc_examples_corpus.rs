use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

#[allow(dead_code)]
mod support;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self(support::exclusive_temp_dir("wbc-examples-corpus"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cli(dir: &PathBuf, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(dir)
        .env("WANG_HOME", dir.join("wang-home"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn every_example_program_completes_wbc_lowering() {
    let scratch = Scratch::new();
    let examples =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut files: Vec<PathBuf> = fs::read_dir(&examples)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().and_then(|e| e.to_str()) == Some("wang"))
        .collect();
    files.sort();
    assert!(files.len() >= 67, "expected the full example corpus");
    let mut failures = Vec::new();
    for file in files {
        let name = file.file_name().unwrap().to_string_lossy().to_string();
        let out = scratch.0.join(format!("out-{}", name.replace('.', "_")));
        let _ = fs::remove_dir_all(&out);
        let res = cli(
            &scratch.0,
            &[
                "build-bin",
                file.to_str().unwrap(),
                "--vm",
                "-o",
                out.to_str().unwrap(),
            ],
        );
        if !res.status.success() {
            failures.push(format!(
                "{name}: {}",
                String::from_utf8_lossy(&res.stderr).trim()
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "WBC lowering incomplete for {} example(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn repeated_scoped_bindings_narrow_globals_and_float_literals_match_vm_and_wbc() {
    let scratch = Scratch::new();
    let mut source = String::from("let CHUNK = 65536;\nfn main() {\n    var total: int64 = 0;\n");
    for i in 0..280 {
        source.push_str(&format!(
            "    if (Time.NowMs() >= 0) {{ let v{i}: int64 = {i}; total += v{i}; }}\n"
        ));
    }
    source.push_str(
        "    let buf = Bytes.New(CHUNK);\n\
         let mixed = [1, 2.5, 3];\n\
         Io.Println(total);\n\
         Io.Println(buf.Len());\n\
         Io.Println(mixed[0] + mixed[1] + mixed[2]);\n\
         }\n",
    );
    fs::write(scratch.0.join("main.wang"), source).unwrap();
    let vm = cli(&scratch.0, &["run", "main.wang"]);
    assert!(vm.status.success(), "{vm:?}");
    let expected = String::from_utf8_lossy(&vm.stdout).into_owned();
    assert_eq!(expected, "39060\n65536\n6.5\n");
    let build = cli(&scratch.0, &["build-bin", "main.wang", "--vm", "-o", "out"]);
    assert!(build.status.success(), "{build:?}");
    let exe = scratch.0.join("out").join("main");
    let wbc = Command::new(&exe).current_dir(&scratch.0).output().unwrap();
    assert!(wbc.status.success(), "{wbc:?}");
    assert_eq!(String::from_utf8_lossy(&wbc.stdout), expected);
}

#[test]
fn immutable_function_alias_matches_vm_wbc_and_native() {
    let scratch = Scratch::new();
    let source = r#"
fn is_even(n: int) -> bool {
    return n % 2 == 0;
}
fn main() {
    let f = is_even;
    Io.Println(f(4));
    let g = f;
    Io.Println(g(3));
    let xs: List<int> = List.New();
    xs.Push(2);
    xs.Push(4);
    Io.Println(xs.Where(f).Len());
}
"#;
    fs::write(scratch.0.join("main.wang"), source).unwrap();
    let expected = b"true\nfalse\n2\n";
    let vm = cli(&scratch.0, &["run", "main.wang"]);
    assert!(vm.status.success(), "{vm:?}");
    assert_eq!(vm.stdout, expected);
    support::wbc_archive(&scratch.0, "main.wang", "alias.wanglib");
    let wbc = cli(&scratch.0, &["run", "alias.wanglib"]);
    assert!(wbc.status.success(), "{wbc:?}");
    assert_eq!(wbc.stdout, expected);
    if cfg!(all(target_arch = "x86_64", any(windows, all(target_os = "linux", target_env = "musl")))) {
        let build = cli(
            &scratch.0,
            &["build-bin", "main.wang", "--backend", "native", "--no-plugins", "-o", "native"],
        );
        assert!(build.status.success(), "{build:?}");
        let exe = scratch
            .0
            .join("native")
            .join(format!("main{}", std::env::consts::EXE_SUFFIX));
        let native = Command::new(exe).current_dir(&scratch.0).output().unwrap();
        assert!(native.status.success(), "{native:?}");
        assert_eq!(native.stdout, expected);
    }
}
