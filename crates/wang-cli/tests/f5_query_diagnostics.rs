#[allow(dead_code)]
mod support;

use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Case {
    root: PathBuf,
    names: Vec<&'static str>,
}

impl Case {
    fn new(files: &[(&'static str, &str)]) -> Self {
        let root = support::exclusive_temp_dir("f5-query-diagnostics");
        for (file, source) in files {
            fs::write(root.join(file), source).unwrap();
        }
        Self {
            root,
            names: files.iter().map(|(name, _)| *name).collect(),
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_wang"))
            .current_dir(&self.root)
            .args(args)
            .output()
            .unwrap()
    }

    fn rejected_query(&self, args: &[&str]) -> Output {
        let out = self.run(args);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stderr.is_empty(), "{out:?}");
        out
    }

    fn rejected_jsonl(&self, args: &[&str]) -> Vec<Value> {
        let out = self.run(args);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.ends_with('\n'), "{stderr:?}");
        let rows: Vec<Value> = stderr.lines().map(|line| {
            let row: Value = serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("non-JSON stderr line {line:?}: {error}"));
            assert_eq!(row.as_object().unwrap().len(), 9, "{row:?}");
            row
        }).collect();
        assert!(!rows.is_empty());
        rows
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        for name in &self.names {
            let _ = fs::remove_file(self.root.join(name));
        }
        let _ = fs::remove_dir(&self.root);
    }
}

#[test]
fn query_orders_modules_and_locations_and_uses_original_utf8_bytes() {
    // CRLF, a two-byte scalar and a four-byte non-BMP scalar make the
    // distinction between byte offset, character column and UTF-16 visible.
    let main = concat!(
        "import \"z.wang\" as z;\r\nimport \"a.wang\" as a;\r\n",
        "fn zebra() { let label = \"é🌱\"; let broken: bool = 17; }\r\n",
        "fn alpha() { let broken: bool = 49; }\r\n",
    );
    let alpha = "fn hidden() { let broken: bool = 23; }\n";
    let zulu = "fn hidden() { let broken: bool = 65; }\n";
    let fixture = Case::new(&[("main.wang", main), ("z.wang", zulu), ("a.wang", alpha)]);
    let args = ["check", "main.wang", "--json"];
    let out = fixture.rejected_query(&args);
    assert_eq!(out.stdout, fixture.rejected_query(&args).stdout);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["format"], "wang-check/1");
    assert_eq!(doc["ok"], false);
    let diagnostics = doc["diagnostics"].as_array().unwrap();
    let expected = [
        ("a.wang", alpha, "23", 1),
        ("main.wang", main, "17", 3),
        ("main.wang", main, "49", 4),
        ("z.wang", zulu, "65", 1),
    ];
    assert_eq!(diagnostics.len(), expected.len());
    for (diagnostic, (file, source, token, line)) in diagnostics.iter().zip(expected) {
        let reported_file = Path::new(diagnostic["file"].as_str().unwrap());
        assert_eq!(reported_file.file_name().unwrap(), file);
        assert_eq!(diagnostic["line"], line);
        let start = source.find(token).unwrap();
        assert_eq!(
            diagnostic["span"],
            json!({"start": start, "end": start + token.len()})
        );
        let span = &diagnostic["span"];
        let a = span["start"].as_u64().unwrap() as usize;
        let b = span["end"].as_u64().unwrap() as usize;
        assert_eq!(&source[a..b], token);
    }
    let unicode = &diagnostics[1];
    let prefix = &main[..main.find("17").unwrap()];
    let columns = prefix.rsplit_once('\n').unwrap().1.chars().count() + 1;
    assert_eq!(unicode["column"], columns);

    // The legacy stream has the same scalar coordinates and diagnostic
    // contents, without the versioned query's byte span or outer document.
    let args = ["check", "main.wang", "--error-format", "json"];
    let rows = fixture.rejected_jsonl(&args);
    assert_eq!(rows, fixture.rejected_jsonl(&args));
    let mut actual = rows;
    let mut expected = diagnostics.clone();
    for row in &mut expected { row.as_object_mut().unwrap().remove("span"); }
    actual.sort_by_key(|d| d.to_string());
    expected.sort_by_key(|d| d.to_string());
    assert_eq!(actual, expected);
}

#[test]
fn unlocated_errors_have_null_locations_and_legacy_jsonl_remains_unversioned() {
    let fixture = Case::new(&[("main.wang", "fn main() { let bad: bool = 42; }")]);
    let absent = fixture.rejected_query(&["check", "missing.wang", "--json"]);
    let absent: Value = serde_json::from_slice(&absent.stdout).unwrap();
    let unknown = &absent["diagnostics"][0];
    assert_eq!(unknown["file"], Value::Null);
    assert_eq!(unknown["line"], Value::Null);
    assert_eq!(unknown.get("span"), Some(&Value::Null));

    let legacy = fixture.rejected_jsonl(&["check", "main.wang", "--error-format", "json"]);
    assert_eq!(legacy.len(), 1);
    let row = &legacy[0];
    assert_eq!(row["line"], 1);
    assert!(row.get("span").is_none(), "{row:?}");
    assert!(row.get("format").is_none(), "{row:?}");

    for args in [
        vec!["check", "missing.wang", "--error-format", "json"],
        vec!["check", "main.wang", "--error-format", "json", "--profile", "missing"],
    ] {
        let rows = fixture.rejected_jsonl(&args);
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        for field in ["code", "file", "line", "column", "end_line", "end_column"] {
            assert_eq!(row.get(field), Some(&Value::Null), "{row:?}");
        }
        assert_eq!(row["severity"], "error");
        assert!(!row["message"].as_str().unwrap().is_empty());
    }
}

#[test]
fn legacy_jsonl_syntax_failure_and_text_mode_keep_their_own_format() {
    let fixture = Case::new(&[
        ("main.wang", "fn main() { let text = \"东🌱\"; let broken = ; }"),
        ("valid.wang", "fn main() { Io.Println(\"not executed by check\"); }"),
    ]);
    let failure = fixture.rejected_jsonl(&["check", "main.wang", "--error-format", "json"]);
    assert!(failure.iter().all(|row| row["line"] == 1));
    let text = fixture.run(&["check", "main.wang"]);
    assert_eq!(text.status.code(), Some(1));
    assert!(text.stdout.is_empty());
    let stderr = String::from_utf8(text.stderr).unwrap();
    assert!(stderr.starts_with("error:"));
    assert_eq!(stderr.lines().last(), Some("check failed"));
    let ok = fixture.run(&["check", "valid.wang", "--error-format", "json"]);
    assert!(ok.status.success());
    assert!(ok.stderr.is_empty());
    assert_eq!(
        ok.stdout,
        b"ok: 1 module(s), 1 function(s), 0 struct(s)\nownership: ok (single-owner model)\n"
    );
}

#[test]
fn query_locates_missing_and_unreadable_files_in_the_actual_importer() {
    const MAIN: &str = "import \"helper.wang\" as lib;\r\nfn main() { Io.Println(lib.answer()); }\r\n";
    const PREFIX: &str = "// local dependency\r\n/* é🌱 */ ";
    const MISSING: &str = "import \"libray.wang\" as missing;";
    const DIRECTORY: &str = "import \".\" as folder;";
    let original = format!("{PREFIX}{MISSING}\r\npub fn answer() -> int {{ return 42; }}\r\n");
    let fixture = Case::new(&[("main.wang", MAIN), ("helper.wang", &original)]);
    let args = ["check", "main.wang", "--json"];
    for (statement, message) in [(MISSING, "cannot open"), (DIRECTORY, "cannot read")] {
        let source = format!("{PREFIX}{statement}\r\npub fn answer() -> int {{ return 42; }}\r\n");
        fs::write(fixture.root.join("helper.wang"), &source).unwrap();
        let result = fixture.rejected_query(&args);
        let doc: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(doc["format"], "wang-check/1");
        assert_eq!(doc["ok"], false);
        let rows = doc["diagnostics"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        let row = &rows[0];
        assert_eq!(Path::new(row["file"].as_str().unwrap()).file_name().unwrap(), "helper.wang");
        assert_eq!(row["line"], 2);
        assert_eq!(row["column"], 10);
        assert_eq!(row["end_line"], 2);
        assert_eq!(row["end_column"], 10 + statement.chars().count());
        assert_eq!(row["code"], Value::Null);
        assert!(row["message"].as_str().unwrap().contains(message), "{row:?}");
        assert_eq!(row["span"], json!({"start": PREFIX.len(), "end": PREFIX.len() + statement.len()}));
        let start = row["span"]["start"].as_u64().unwrap() as usize;
        let end = row["span"]["end"].as_u64().unwrap() as usize;
        assert_eq!(&source.as_bytes()[start..end], statement.as_bytes());
        let legacy = fixture.rejected_jsonl(&["check", "main.wang", "--error-format", "json"]);
        let mut without_span = row.clone();
        without_span.as_object_mut().unwrap().remove("span");
        assert_eq!(legacy, [without_span]);
    }

    // Reading the file, checking its declarations and resolving its public
    // exports still work normally; private functions remain private.
    fs::write(fixture.root.join("helper.wang"),
        "fn secret() -> int { return 7; }\r\npub fn answer() -> int { return secret(); }\r\n").unwrap();
    let valid = fixture.run(&args);
    assert!(valid.status.success() && valid.stderr.is_empty(), "{valid:?}");
    let valid: Value = serde_json::from_slice(&valid.stdout).unwrap();
    assert_eq!(valid["modules"], 2);
    assert_eq!(valid["functions"], 3);

    let main = MAIN.replace("lib.answer()", "lib.secret()");
    fs::write(fixture.root.join("main.wang"), &main).unwrap();
    let rejected = fixture.rejected_query(&args);
    let doc: Value = serde_json::from_slice(&rejected.stdout).unwrap();
    let private = &doc["diagnostics"][0];
    assert_eq!(Path::new(private["file"].as_str().unwrap()).file_name().unwrap(), "main.wang");
    assert!(private["message"].as_str().unwrap().contains("function \x60lib.secret\x60 is private"));
    let start = private["span"]["start"].as_u64().unwrap() as usize;
    let end = private["span"]["end"].as_u64().unwrap() as usize;
    assert_eq!(&main[start..end], "lib.secret");
}
