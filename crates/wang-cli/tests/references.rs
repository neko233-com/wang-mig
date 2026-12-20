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

fn parse_doc(out: &std::process::Output) -> Value {
    let stdout = String::from_utf8(out.stdout.clone()).unwrap();
    let doc: Value = serde_json::from_str(stdout.trim_end()).unwrap();
    assert!(out.stderr.is_empty(), "unexpected stderr: {:?}", out.stderr);
    doc
}

#[test]
fn finds_function_declaration_and_call_reference() {
    let fixture = Fixture::new("references-fn");
    let source = concat!(
        "fn Add(a: int32, take b: int32) -> int32 { return a + b; }\n",
        "fn main() { let c = Add(1, 2); return c; }\n",
    );
    fixture.write("main.wang", source);

    let out = fixture.run(&["references", "main.wang", "--symbol", "Add", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let doc = parse_doc(&out);
    assert_eq!(doc["format"], "wang-references/1");
    assert_eq!(doc["ok"], true);
    assert_eq!(doc["status"], "ok");
    assert_eq!(doc["scope"], "single-source-file-ast");
    assert_eq!(doc["symbol"], "Add");

    let declarations = doc["declarations"].as_array().unwrap();
    assert_eq!(declarations.len(), 1);
    assert_eq!(declarations[0]["role"], "fn");
    assert_eq!(declarations[0]["name"], "Add");

    let references = doc["references"].as_array().unwrap();
    let call = references.iter().find(|r| r["role"] == "ident" && r["name"] == "Add");
    assert!(call.is_some(), "missing call reference: {references:?}");

    // The declaration token itself is not listed as a reference.
    let decl_span = &declarations[0]["span"];
    assert!(!references.iter().any(|r| &r["span"] == decl_span));
}

#[test]
fn covers_field_param_local_and_type_references() {
    let fixture = Fixture::new("references-kinds");
    let source = concat!(
        "struct Point { x: int32; }\n",
        "fn shift(p: Point, x: int32) -> int32 { let x = p.x; return x; }\n",
    );
    fixture.write("main.wang", source);

    let out = fixture.run(&["references", "main.wang", "--symbol", "x", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let doc = parse_doc(&out);
    let roles: Vec<&str> = doc["declarations"].as_array().unwrap()
        .iter().map(|d| d["role"].as_str().unwrap()).collect();
    assert!(roles.contains(&"field"), "{roles:?}");
    assert!(roles.contains(&"param"), "{roles:?}");
    assert!(roles.contains(&"local"), "{roles:?}");

    let references = doc["references"].as_array().unwrap();
    assert!(references.iter().any(|r| r["role"] == "field" && r["name"] == "x"));
    assert!(references.iter().any(|r| r["role"] == "ident" && r["name"] == "x"));

    let type_doc = fixture.run(&["references", "main.wang", "--symbol", "Point", "--json"]);
    let type_doc = parse_doc(&type_doc);
    assert!(type_doc["references"].as_array().unwrap()
        .iter().any(|r| r["role"] == "type" && r["name"] == "Point"));
}

#[test]
fn unknown_symbol_exits_nonzero_with_clear_status() {
    let fixture = Fixture::new("references-unknown");
    fixture.write("main.wang", "fn Add(a: int32) -> int32 { return a; }\n");

    let out = fixture.run(&["references", "main.wang", "--symbol", "Missing", "--json"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let doc = parse_doc(&out);
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["status"], "unknown-symbol");
    assert!(doc["declarations"].as_array().unwrap().is_empty());
    assert!(doc["references"].as_array().unwrap().is_empty());
}

#[test]
fn repeated_runs_are_byte_identical_and_stably_ordered() {
    let fixture = Fixture::new("references-stable");
    let source = concat!(
        "fn Add(a: int32, b: int32) -> int32 { return a + b; }\n",
        "fn main() { let c = Add(1, 2); let d = Add(c, b); return d; }\n",
    );
    fixture.write("main.wang", source);

    let first = fixture.run(&["references", "main.wang", "--symbol", "Add", "--json"]);
    let second = fixture.run(&["references", "main.wang", "--symbol", "Add", "--json"]);
    assert_eq!(first.stdout, second.stdout);

    let doc = parse_doc(&first);
    let references = doc["references"].as_array().unwrap();
    let spans: Vec<(u64, u64)> = references.iter()
        .map(|r| (r["span"]["start"].as_u64().unwrap(), r["span"]["end"].as_u64().unwrap()))
        .collect();
    let mut sorted = spans.clone();
    sorted.sort();
    assert_eq!(spans, sorted);
}

#[test]
fn query_does_not_execute_entry_or_assertions() {
    // The entry would fail an Assert and print a side effect if run. The
    // references query only parses: it exits zero, emits one JSON document,
    // and never reaches the VM, host or plugin loader.
    let source = concat!(
        "fn main() {\n",
        "    Assert(false);\n",
        "    Io.Println(\"side-effect-visible\");\n",
        "}\n",
    );
    let fixture = Fixture::new("references-no-exec");
    fixture.write("main.wang", source);

    let out = fixture.run(&["references", "main.wang", "--symbol", "main", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "only the JSON document: {stdout}");
    let doc: Value = serde_json::from_str(stdout.trim_end()).unwrap();
    assert_eq!(doc["ok"], true);
    assert_eq!(doc["format"], "wang-references/1");

    // No runtime artifact left behind by a phantom execution.
    assert!(fixture.0.read_dir().unwrap().count() == 1);
}

#[test]
fn scope_rejects_directories_and_missing_files() {
    let fixture = Fixture::new("references-scope");
    fs::create_dir_all(fixture.0.join("pkg")).unwrap();

    let dir = fixture.run(&["references", "pkg", "--symbol", "x", "--json"]);
    assert_eq!(dir.status.code(), Some(1), "{dir:?}");
    let doc = parse_doc(&dir);
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["diagnostics"][0]["code"], "E_REF_SCOPE");

    let missing = fixture.run(&["references", "no-such.wang", "--symbol", "x", "--json"]);
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    let doc = parse_doc(&missing);
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["diagnostics"][0]["code"], "E_REF_SCOPE");
}

#[test]
fn non_ascii_source_uses_utf8_byte_offsets() {
    let source = "fn Add(é: int32) -> int32 { return 1; }\n";
    let fixture = Fixture::new("references-utf8");
    fixture.write("main.wang", source);
    let out = fixture.run(&["references", "main.wang", "--symbol", "Add", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let doc = parse_doc(&out);
    let span = &doc["declarations"][0]["span"];
    let start = span["start"].as_u64().unwrap() as usize;
    let end = span["end"].as_u64().unwrap() as usize;
    assert_eq!(&source[start..end], "Add");
}
