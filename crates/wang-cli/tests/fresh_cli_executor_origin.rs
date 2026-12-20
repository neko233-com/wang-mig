#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

#[path = "support/fixture_process.rs"]
mod fixture_process;
#[allow(dead_code)]
mod support;

use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const PROGRAM: &str = r#"
fn main(args: [string]) -> int32 {
    Io.Println(17);
    if (args.Len() != 0) {
        Panic("fresh-cli-origin-witness");
    }
    return 7;
}
"#;

fn cli(dir: &std::path::Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_wang"));
    command.current_dir(dir).env_remove("WANG_JOIN_STATS").args(args);
    fixture_process::run(&mut command)
}

fn check_routes(dir: &std::path::Path, input: &str, archived: bool) {
    for json in [false, true] {
        let mut args = vec!["run", input];
        if json {
            args.extend(["--error-format", "json"]);
        }
        let good = cli(dir, &args);
        assert_eq!(good.status.code(), Some(7), "{good:?}");
        assert_eq!(good.stdout, b"17\n", "{good:?}");
        assert!(support::app_stderr(&good.stderr, archived && !json).is_empty(), "{good:?}");

        args.extend(["--", "fail"]);
        let bad = cli(dir, &args);
        assert_eq!(bad.status.code(), Some(1), "{bad:?}");
        assert_eq!(bad.stdout, b"17\n", "{bad:?}");
        let stderr = std::str::from_utf8(support::app_stderr(&bad.stderr, archived && !json)).unwrap();
        assert!(stderr.ends_with('\n'), "{stderr:?}");
        if json {
            let lines: Vec<_> = stderr.lines().collect();
            assert_eq!(lines.len(), 1, "{stderr:?}");
            let diagnostic: Value = serde_json::from_str(lines[0]).unwrap();
            assert_eq!(diagnostic.as_object().unwrap().len(), 9, "{diagnostic:?}");
            assert_eq!(diagnostic["severity"], "error");
            assert_eq!(diagnostic["line"], 5);
            assert!(diagnostic["message"].as_str().unwrap().contains("fresh-cli-origin-witness"));
        } else {
            assert!(stderr.contains("error: runtime error: fresh-cli-origin-witness"), "{stderr:?}");
            assert!(stderr.ends_with("runtime error\n"), "{stderr:?}");
        }
    }
}

#[test]
fn source_and_reopened_abi2_have_the_same_program_result_but_separate_diagnostic_routes() {
    let scratch = Scratch(support::exclusive_temp_dir("fresh-cli-executor-origin"));
    let workspace = scratch.0.join("source");
    let cold = scratch.0.join("cold");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(&cold).unwrap();
    let source = workspace.join("main.wang");
    fs::write(&source, PROGRAM).unwrap();
    check_routes(&workspace, "main.wang", false);

    let built = cli(&workspace, &["build-lib", "--format", "1", "main.wang", "-o", "fixture.wanglib"]);
    assert!(built.status.success(), "{built:?}");
    fs::rename(workspace.join("fixture.wanglib"), cold.join("fixture.wanglib")).unwrap();
    fs::remove_file(&source).unwrap();
    assert!(!source.exists());
    assert_eq!(fs::read_dir(&cold).unwrap().count(), 1);
    check_routes(&cold, "fixture.wanglib", true);
}
