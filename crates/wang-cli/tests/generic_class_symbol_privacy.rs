//! P0 generics: monomorphized generic class and function instances are private
//! symbols. `wang symbols` must only list source declarations, never the
//! private `$wang-class$` / `$wang-specialize$` instance rows.
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

const SOURCE: &str = r#"
class Holder<T> { readonly value: T; fn get() -> T { return self.value; } }
@Specialize fn pass<T>(x: T) -> T { return x; }
fn main() {
    let n = new Holder { value: 7 };
    let b = new Holder { value: true };
    Io.Println(n.get());
    Io.Println(b.get());
    Io.Println(pass(1));
    Io.Println(pass(true));
}
"#;

fn scratch() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "wang-generic-private-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    fs::create_dir(&path).unwrap();
    fs::write(path.join("main.wang"), SOURCE).unwrap();
    path
}

#[test]
fn generic_instances_leave_no_source_symbol_rows() {
    let dir = scratch();
    let output = Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(&dir)
        .args(["symbols", "main.wang", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(doc["format"], "wang-symbols/1");

    let symbols = doc["symbols"].as_array().unwrap();
    let private_rows: Vec<_> = symbols
        .iter()
        .filter(|row| {
            let qualified = row["qualified_name"].as_str().unwrap_or_default();
            let name = row["name"].as_str().unwrap_or_default();
            qualified.contains("$wang-class$")
                || qualified.contains("$wang-specialize$")
                || name.contains("$wang-class$")
                || name.contains("$wang-specialize$")
        })
        .collect();
    assert!(private_rows.is_empty(), "private instances leaked into symbols: {private_rows:?}");

    let names: Vec<&str> = symbols.iter().map(|row| row["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"Holder"));
    assert!(names.contains(&"pass"));
    assert!(names.contains(&"main"));

    let _ = fs::remove_dir_all(&dir);
}
