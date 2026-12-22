use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};

use wang_core::driver::{build, Build};
use wang_core::{BufferHost, Vm};

// Real path packages exercise canonicalization and the checked import order.
fn project(main: &str, local_files: &[&str]) -> Build {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "wang-archive-paths-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let write = |name: &str, text: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write(
        "app/wang.toml",
        r#"[package]
name = "local-app"
entry = "main.wang"
[dependencies]
local_alias = { path = "../library" }
other = { path = "../other" }
"#,
    );
    write("app/main.wang", main);
    for name in local_files {
        write(
            &format!("app/{name}"),
            "pub fn answer() -> int { return 1; }",
        );
    }
    for package in ["library", "other"] {
        write(
            &format!("{package}/wang.toml"),
            &format!("[package]\nname = \"{package}\"\nentry = \"main.wang\"\n"),
        );
    }
    write(
        "library/main.wang",
        r#"import "helper.wang" as h;
pub fn answer() -> int { return h.value(); }"#,
    );
    write(
        "library/helper.wang",
        "pub fn value() -> int { return 41; }",
    );
    write("other/main.wang", "pub fn answer() -> int { return 2; }");

    let built = build(&dir.join("app")).unwrap();
    fs::remove_dir_all(&dir).unwrap();
    built
}

#[test]
fn local_paths_win_in_either_import_order() {
    let own = r#"import "deps/pkg0/main.wang" as own;"#;
    let dep = "import local_alias as shared;";
    for (first, second) in [(dep, own), (own, dep)] {
        let main = format!(
            "{first}\n{second}\nfn main() {{ Io.Println(shared.answer() + own.answer()); }}"
        );
        let built = project(&main, &["deps/pkg0/main.wang"]);
        let modules = &built.program.modules;
        let entry = &modules[built.program.entry];
        let shared = &modules[entry.aliases["shared"]];
        assert!(shared.path.ends_with("library/main.wang"), "{}", shared.path);
        assert!(
            modules[shared.aliases["h"]].path.ends_with("library/helper.wang"),
            "{}",
            modules[shared.aliases["h"]].path
        );
        let own_module = &modules[entry.aliases["own"]];
        assert!(
            own_module.path.ends_with("deps/pkg0/main.wang"),
            "{}",
            own_module.path
        );
        let mut vm = Vm::new(BufferHost::new());
        vm.load(built.program, false).unwrap();
        assert_eq!(vm.run().unwrap(), 0);
        assert_eq!(vm.host().take_out(), "42\n");
    }
}
