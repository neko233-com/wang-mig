#[allow(dead_code)]
mod support;

use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct Fixture(PathBuf);

impl Fixture {
    fn new(label: &str) -> Self {
        Self(support::exclusive_temp_dir(label))
    }

    fn write(&self, name: &str, source: &str) {
        fs::write(self.0.join(name), source.as_bytes()).unwrap();
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_wang"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for entry in fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let _ = fs::remove_file(entry.path());
        }
        let _ = fs::remove_dir(&self.0);
    }
}

fn parse_doc(out: &std::process::Output) -> Value {
    let stdout = String::from_utf8(out.stdout.clone()).unwrap();
    let doc: Value = serde_json::from_str(stdout.trim_end()).unwrap();
    assert!(out.stderr.is_empty(), "unexpected stderr: {:?}", out.stderr);
    doc
}

const MANIFEST: &str = "[package]\nname = \"demo\"\nentry = \"main.wang\"\n";

const MAIN: &str = concat!(
    "import \"util.wang\" as logic;\n",
    "import \"other.wang\" as other;\n",
    "fn visitor(p: logic.Point) -> int32 { return p.x; }\n",
    "fn main() -> int32 {\n",
    "    let a = logic.Score();\n",
    "    let b = other.Score();\n",
    "    let p = new logic.Point { x: 1 };\n",
    "    Assert(false);\n",
    "    return a + b + p.x;\n",
    "}\n",
);

const UTIL: &str = concat!(
    "pub struct Point { x: int32; }\n",
    "pub fn Score() -> int32 { return 7; }\n",
    "fn again() -> int32 { return Score(); }\n",
);

const OTHER: &str = "pub fn Score() -> int32 { return 8; }\n";

fn fixture() -> Fixture {
    let fixture = Fixture::new("references-project");
    fixture.write("wang.toml", MANIFEST);
    fixture.write("main.wang", MAIN);
    fixture.write("util.wang", UTIL);
    fixture.write("other.wang", OTHER);
    fixture
}

#[test]
fn qualified_cross_module_calls_resolve_to_checked_targets() {
    let fixture = fixture();
    let out = fixture.run(&["references", ".", "--project", "--symbol", "Score", "--json"]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    let doc = parse_doc(&out);
    assert_eq!(doc["format"], "wang-references/1");
    assert_eq!(doc["scope"], "checked-project-file-import-graph");
    assert_eq!(doc["ambiguous"], true);

    let declarations = doc["declarations"].as_array().unwrap();
    assert_eq!(declarations.len(), 2);
    let keys: Vec<&str> = declarations.iter().map(|d| d["key"].as_str().unwrap()).collect();
    assert!(keys.iter().any(|k| k.ends_with("::Score")));

    let references = doc["references"].as_array().unwrap();
    let logic_call = references
        .iter()
        .find(|r| r["role"] == "qualified-call" && r["via"] == "logic")
        .expect("logic.Score qualified call");
    assert_eq!(logic_call["cross_module"], true);
    assert_eq!(logic_call["resolved"], true);
    assert!(logic_call["target_key"].as_str().unwrap().ends_with("::Score"));

    let other_call = references
        .iter()
        .find(|r| r["role"] == "qualified-call" && r["via"] == "other")
        .expect("other.Score qualified call");
    assert_eq!(other_call["cross_module"], true);
    assert_eq!(other_call["resolved"], true);

    let local = references
        .iter()
        .find(|r| r["role"] == "call" && r["name"] == "Score")
        .expect("local Score call in util.wang");
    assert_eq!(local["cross_module"], false);
    assert_eq!(local["resolved"], true);
}

#[test]
fn qualified_type_reference_resolves_to_imported_struct() {
    let fixture = fixture();
    let out = fixture.run(&["references", ".", "--project", "--symbol", "Point", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let doc = parse_doc(&out);

    let declarations = doc["declarations"].as_array().unwrap();
    assert_eq!(declarations.len(), 1);
    assert_eq!(declarations[0]["role"], "struct");
    assert_eq!(declarations[0]["name"], "Point");

    let references = doc["references"].as_array().unwrap();
    let type_ref = references
        .iter()
        .find(|r| r["role"] == "qualified-type" && r["via"] == "logic")
        .expect("logic.Point qualified type reference");
    assert_eq!(type_ref["cross_module"], true);
    assert_eq!(type_ref["resolved"], true);

    let constructor = references
        .iter()
        .find(|r| r["role"] == "qualified-constructor" && r["via"] == "logic")
        .expect("new logic.Point constructor");
    assert_eq!(constructor["cross_module"], true);
    assert_eq!(constructor["resolved"], true);
}

#[test]
fn unknown_symbol_exits_two_with_clear_status() {
    let fixture = fixture();
    let out = fixture.run(&["references", ".", "--project", "--symbol", "Missing", "--json"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let doc = parse_doc(&out);
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["status"], "unknown-symbol");
    assert!(doc["declarations"].as_array().unwrap().is_empty());
    assert!(doc["references"].as_array().unwrap().is_empty());
}

#[test]
fn ambiguous_declarations_exit_three_while_single_file_keeps_exit_zero() {
    let fixture = fixture();
    let out = fixture.run(&["references", ".", "--project", "--symbol", "Score", "--json"]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    let doc = parse_doc(&out);
    assert_eq!(doc["status"], "ambiguous");
    assert_eq!(doc["ambiguous"], true);

    // The single-file lane still does not treat two same-name declarations as a
    // semantic ambiguity; it keeps the legacy exit-zero spelling report.
    let single = fixture.run(&["references", "util.wang", "--symbol", "Score", "--json"]);
    assert_eq!(single.status.code(), Some(0), "{single:?}");
}

#[test]
fn project_query_does_not_execute_entry_assertion() {
    let fixture = fixture();
    let out = fixture.run(&["references", ".", "--project", "--symbol", "visitor", "--json"]);
    // Assert(false) would trap at runtime; the checked query must not reach it.
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "only the JSON document: {stdout}");
    let doc: Value = serde_json::from_str(stdout.trim_end()).unwrap();
    assert_eq!(doc["ok"], true);
    assert_eq!(doc["format"], "wang-references/1");
    assert!(fixture.0.read_dir().unwrap().count() == 4);
}

#[test]
fn repeated_project_runs_are_byte_identical_and_stably_ordered() {
    let fixture = fixture();
    let first = fixture.run(&["references", ".", "--project", "--symbol", "Score", "--json"]);
    let second = fixture.run(&["references", ".", "--project", "--symbol", "Score", "--json"]);
    assert_eq!(first.stdout, second.stdout);

    let doc = parse_doc(&first);
    let references = doc["references"].as_array().unwrap();
    let sites: Vec<(String, u64, u64)> = references
        .iter()
        .map(|r| {
            (
                r["file"].as_str().unwrap().to_string(),
                r["span"]["start"].as_u64().unwrap(),
                r["span"]["end"].as_u64().unwrap(),
            )
        })
        .collect();
    let mut sorted = sites.clone();
    sorted.sort();
    assert_eq!(sites, sorted);
}
