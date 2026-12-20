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

    fn write(&self, name: &str, source: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, source.as_bytes()).unwrap();
        path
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
        if let Ok(entries) = fs::read_dir(&self.0) {
            for entry in entries.flatten() {
                let _ = fs::remove_file(entry.path());
            }
        }
        let _ = fs::remove_dir(&self.0);
    }
}

const SOURCE: &str = concat!(
    "import \"util.wang\" as u;\r\n",
    "struct Point { x: int32; y: int32; }\r\n",
    "enum Motion { Idle = 0, Move(int32) }\r\n",
    "fn Add(a: int32, take b: int32) -> int32 { return a + b; }\r\n",
    "var counter: int32 = 0;\r\n",
);

fn parse_doc(out: &std::process::Output) -> Value {
    let stdout = String::from_utf8(out.stdout.clone()).unwrap();
    let doc: Value = serde_json::from_str(stdout.trim_end()).unwrap();
    assert!(out.stderr.is_empty(), "unexpected stderr: {:?}", out.stderr);
    doc
}

#[test]
fn parses_single_file_into_stable_ast_document() {
    let fixture = Fixture::new("ast-query-ok");
    fixture.write("util.wang", "fn Score() -> int32 { return 7; }\r\n");
    fixture.write("main.wang", SOURCE);

    let out = fixture.run(&["ast", "main.wang", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let doc = parse_doc(&out);
    assert_eq!(doc["format"], "wang-ast/1");
    assert_eq!(doc["ok"], true);
    assert_eq!(doc["scope"], "single-source-file-ast");
    assert_eq!(doc["source"]["path"], "main.wang");
    assert_eq!(doc["source"]["bytes"], SOURCE.as_bytes().len() as u64);
    assert_eq!(doc["source"]["utf8"], true);

    let items = doc["items"].as_array().unwrap();
    let by_kind: Vec<&str> = items.iter().map(|i| i["kind"].as_str().unwrap()).collect();
    assert_eq!(by_kind, ["import", "struct", "enum", "fn", "global"]);

    let import = &items[0];
    assert_eq!(import["path"]["kind"], "file");
    assert_eq!(import["path"]["value"], "util.wang");
    assert_eq!(import["alias"], "u");

    let structure = &items[1];
    assert_eq!(structure["name"], "Point");
    let fields = structure["fields"].as_array().unwrap();
    assert_eq!(fields.iter().map(|f| f["name"].as_str().unwrap()).collect::<Vec<_>>(), ["x", "y"]);

    let enumeration = &items[2];
    assert_eq!(enumeration["variants"][0]["value"], 0);
    assert_eq!(enumeration["variants"][1]["case_signature"]["name"], "int32");

    let function = &items[3];
    assert_eq!(function["name"], "Add");
    assert_eq!(function["params"][1]["mode"], "take");
    assert_eq!(function["ret"]["name"], "int32");
    let body = function["body"]["stmts"].as_array().unwrap();
    assert_eq!(body[0]["kind"], "return");
    assert_eq!(body[0]["value"]["kind"], "binary");
    assert_eq!(body[0]["value"]["op"], "add");

    // UTF-8 byte ranges address the original source bytes, left-closed.
    let start = function["span"]["start"].as_u64().unwrap() as usize;
    let end = function["span"]["end"].as_u64().unwrap() as usize;
    assert_eq!(&SOURCE[start..start + 2], "fn");
    assert_eq!(&SOURCE[start + 3..start + 6], "Add");
    assert!(end > start);

    // Repeated runs are byte-identical: stable ordering and serialization.
    let again = fixture.run(&["ast", "main.wang", "--json"]);
    assert_eq!(again.stdout, out.stdout);
}

#[test]
fn pretty_json_is_the_default_output() {
    let fixture = Fixture::new("ast-query-pretty");
    fixture.write("main.wang", "fn main() {}\n");
    let out = fixture.run(&["ast", "main.wang"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.lines().count() > 1, "expected pretty multi-line JSON: {stdout}");
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(doc["format"], "wang-ast/1");
}

#[test]
fn parse_failure_is_one_nonzero_json_document() {
    let fixture = Fixture::new("ast-query-fail");
    fixture.write("main.wang", "fn main( -> int32 { return 1; }\n");
    let out = fixture.run(&["ast", "main.wang", "--json"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "single document only: {stdout}");
    let doc: Value = serde_json::from_str(stdout.trim_end()).unwrap();
    assert_eq!(doc["format"], "wang-ast/1");
    assert_eq!(doc["ok"], false);
    let diagnostics = doc["diagnostics"].as_array().unwrap();
    assert!(!diagnostics.is_empty());
}

#[test]
fn scope_rejects_directories_and_missing_files() {
    let fixture = Fixture::new("ast-query-scope");
    fs::create_dir_all(fixture.0.join("pkg")).unwrap();

    let dir = fixture.run(&["ast", "pkg", "--json"]);
    assert_eq!(dir.status.code(), Some(1), "{dir:?}");
    let doc = parse_doc(&dir);
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["diagnostics"][0]["code"], "E_AST_SCOPE");

    let missing = fixture.run(&["ast", "no-such.wang", "--json"]);
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    let doc = parse_doc(&missing);
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["diagnostics"][0]["code"], "E_AST_SCOPE");
}

#[test]
fn parses_program_without_executing_entry_or_assertions() {
    // The entry would fail an Assert and print a side effect if run. The AST
    // query only parses: it exits zero, emits one JSON document, and never
    // reaches the VM, host or plugin loader.
    let source = concat!(
        "fn main() {\n",
        "    Assert(false);\n",
        "    Io.Println(\"side-effect-visible\");\n",
        "}\n",
    );
    let fixture = Fixture::new("ast-query-no-exec");
    fixture.write("main.wang", source);

    let out = fixture.run(&["ast", "main.wang", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "only the JSON document: {stdout}");
    let doc: Value = serde_json::from_str(stdout.trim_end()).unwrap();
    assert_eq!(doc["ok"], true);
    assert_eq!(doc["format"], "wang-ast/1");

    let main = &doc["items"][0];
    assert_eq!(main["kind"], "fn");
    assert_eq!(main["name"], "main");
    let stmts = main["body"]["stmts"].as_array().unwrap();
    assert_eq!(stmts[0]["kind"], "expr");
    assert_eq!(stmts[0]["expr"]["kind"], "call");
    assert_eq!(stmts[1]["expr"]["args"][0]["literal"], "str");

    // No runtime artifact left behind by a phantom execution.
    assert!(fixture.0.read_dir().unwrap().count() == 1);
}

#[test]
fn non_ascii_source_uses_utf8_byte_offsets() {
    let source = "fn Add(é: int32) -> int32 { return 1; }\n";
    let fixture = Fixture::new("ast-query-utf8");
    fixture.write("main.wang", source);
    let out = fixture.run(&["ast", "main.wang", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let doc = parse_doc(&out);
    let param = &doc["items"][0]["params"][0];
    let start = param["span"]["start"].as_u64().unwrap() as usize;
    let end = param["span"]["end"].as_u64().unwrap() as usize;
    assert_eq!(&source[start..end], "é");
}
