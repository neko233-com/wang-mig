//! Read-only checked-symbol schema comparison between two projects.
//!
//! `wang schema-diff <A> <B>` builds each side through the ordinary check path
//! (no entry point, hook or plugin is executed) and compares the checked
//! symbol set: declarations present on only one side, plus signature
//! (`type_id`) or kind changes for symbols present on both. The output is one
//! versioned document, stable sorted by qualified key. Exit codes: identical
//! (0), detected schema difference (2), error such as a missing or
//! unparseable project (1).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde_json::{json, Value};

use crate::inspect::{self, Input};

const FORMAT: &str = "wang-schema-diff/1";

pub struct Options {
    pub a: PathBuf,
    pub b: PathBuf,
    pub profile: Option<String>,
    pub json: bool,
}

fn symbol_rows(doc: &Value) -> Result<&[Value], String> {
    doc["symbols"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "schema document has no symbols array".to_string())
}

fn index(rows: &[Value]) -> BTreeMap<String, &Value> {
    rows.iter()
        .map(|row| {
            let key = row["qualified_name"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            (key, row)
        })
        .collect()
}

fn scalar_diff(left: Option<&Value>, right: Option<&Value>, field: &str) -> Value {
    let a = left.map(|row| row[field].clone()).unwrap_or(Value::Null);
    let b = right.map(|row| row[field].clone()).unwrap_or(Value::Null);
    json!({ "a": a, "b": b, "changed": a != b })
}

fn compare(left: &Value, right: &Value) -> Result<(Value, bool), String> {
    let left_rows = symbol_rows(left)?;
    let right_rows = symbol_rows(right)?;
    let left_map = index(left_rows);
    let right_map = index(right_rows);

    let keys: BTreeSet<String> = left_map.keys().chain(right_map.keys()).cloned().collect();
    let mut rows = Vec::new();
    let mut any_changed = false;

    for key in keys {
        let l = left_map.get(&key).copied();
        let r = right_map.get(&key).copied();
        let name = l.or(r).map(|row| row["name"].as_str().unwrap_or_default())
            .unwrap_or_default();
        let kind = l.or(r).map(|row| row["kind"].as_str().unwrap_or_default())
            .unwrap_or_default();

        let status = match (l, r) {
            (None, Some(_)) => "added",
            (Some(_), None) => "removed",
            (Some(l), Some(r)) => {
                if l["type_id"] != r["type_id"] || l["kind"] != r["kind"] {
                    "changed"
                } else {
                    "same"
                }
            }
            (None, None) => "same",
        };
        if status != "same" {
            any_changed = true;
        }

        rows.push(json!({
            "key": key,
            "name": name,
            "kind": kind,
            "status": status,
            "present_in_a": l.is_some(),
            "present_in_b": r.is_some(),
            "type_id": scalar_diff(l, r, "type_id"),
        }));
    }

    rows.sort_by(|a, b| a["key"].as_str().unwrap_or_default().cmp(b["key"].as_str().unwrap_or_default()));
    let doc = json!({
        "format": FORMAT,
        "ok": true,
        "scope": "checked-project-symbols",
        "changed": any_changed,
        "compared": rows.len(),
        "symbols": rows,
    });
    Ok((doc, any_changed))
}

fn print_document(doc: Value, compact: bool) {
    if compact {
        println!("{doc}");
    } else {
        println!("{doc:#}");
    }
}

pub fn run(options: &Options) -> i32 {
    let input_a = Input {
        path: options.a.clone(),
        profile: options.profile.clone(),
        json: options.json,
    };
    let input_b = Input {
        path: options.b.clone(),
        profile: options.profile.clone(),
        json: options.json,
    };

    let left = inspect::symbols_document(&input_a);
    let right = inspect::symbols_document(&input_b);

    match (left, right) {
        (Ok(left), Ok(right)) => match compare(&left, &right) {
            Ok((doc, changed)) => {
                print_document(doc, options.json);
                if changed { 2 } else { 0 }
            }
            Err(message) => {
                let doc = json!({ "format": FORMAT, "ok": false, "diagnostics": [message] });
                print_document(doc, options.json);
                1
            }
        },
        (Err(errors), _) | (_, Err(errors)) => {
            let doc = json!({
                "format": FORMAT,
                "ok": false,
                "diagnostics": inspect::query_diagnostics(&errors),
            });
            print_document(doc, options.json);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbols(rows: Value) -> Value {
        json!({ "scope": "checked-project", "symbols": rows })
    }

    fn row(key: &str, name: &str, kind: &str, type_id: &str) -> Value {
        json!({
            "kind": kind,
            "qualified_name": key,
            "name": name,
            "type_id": type_id,
        })
    }

    #[test]
    fn identical_symbols_report_same_with_exit_zero() {
        let doc = symbols(json!([
            row("m0::Point", "Point", "struct", "struct:m0::Point"),
            row("m0::add", "add", "fn", "fn(int32,int32)->int32"),
        ]));
        let (out, changed) = compare(&doc, &doc).unwrap();
        assert!(!changed);
        assert_eq!(out["changed"], false);
        assert!(out["symbols"].as_array().unwrap().iter().all(|r| r["status"] == "same"));
    }

    #[test]
    fn added_removed_and_type_changes_are_reported() {
        let a = symbols(json!([
            row("m0::Point", "Point", "struct", "struct:m0::Point"),
            row("m0::add", "add", "fn", "fn(int32,int32)->int32"),
        ]));
        let b = symbols(json!([
            row("m0::Point", "Point", "struct", "struct:m0::Point"),
            row("m0::add", "add", "fn", "fn(int32)->int32"),
            row("m0::New", "New", "enum", "enum:10:m0::New"),
        ]));
        let (out, changed) = compare(&a, &b).unwrap();
        assert!(changed);
        let rows = out["symbols"].as_array().unwrap();
        let by_key: std::collections::BTreeMap<&str, &Value> = rows
            .iter()
            .map(|r| (r["key"].as_str().unwrap(), r))
            .collect();
        assert_eq!(by_key["m0::add"]["status"], "changed");
        assert_eq!(by_key["m0::New"]["status"], "added");
        assert!(by_key["m0::New"]["present_in_b"].as_bool().unwrap());
        assert!(!by_key["m0::New"]["present_in_a"].as_bool().unwrap());
    }

    #[test]
    fn missing_symbol_on_one_side_is_reported() {
        let a = symbols(json!([row("m0::A", "A", "struct", "struct:m0::A")]));
        let b = symbols(json!([]));
        let (out, changed) = compare(&a, &b).unwrap();
        assert!(changed);
        assert_eq!(out["symbols"][0]["status"], "removed");
    }

    #[test]
    fn malformed_document_is_a_parse_error() {
        let good = symbols(json!([row("m0::A", "A", "struct", "struct:m0::A")]));
        let bad = json!({ "scope": "checked-project" });
        assert!(compare(&bad, &good).is_err());
        assert!(compare(&good, &bad).is_err());
    }

    #[test]
    fn output_rows_are_stable_sorted_by_key() {
        let a = symbols(json!([
            row("m0::Zeta", "Zeta", "struct", "struct:m0::Zeta"),
            row("m0::Alpha", "Alpha", "struct", "struct:m0::Alpha"),
            row("m0::Mid", "Mid", "struct", "struct:m0::Mid"),
        ]));
        let (out, _) = compare(&a, &a).unwrap();
        let names: Vec<&str> = out["symbols"].as_array().unwrap()
            .iter().map(|r| r["key"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["m0::Alpha", "m0::Mid", "m0::Zeta"]);
    }
}
