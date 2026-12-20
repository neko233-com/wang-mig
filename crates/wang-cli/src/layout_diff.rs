//! Read-only logical layout comparison between two checked projects.
//!
//! `wang layout-diff <A> <B>` builds each side with the ordinary check path
//! (no entry point, hook, plugin or archive is executed) and compares the
//! same-named value layouts: size, alignment, layout hash, type id and field
//! offset/size/align/type. The output is one versioned document, stable
//! sorted by type key. Exit codes distinguish an identical result (0), a
//! detected layout difference (2) and an error such as a missing or
//! unparseable project (1).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde_json::{json, Value};

use crate::inspect::{self, Input};

const FORMAT: &str = "wang-layout-diff/1";

pub struct Options {
    pub a: PathBuf,
    pub b: PathBuf,
    pub profile: Option<String>,
    pub ty: Option<String>,
    pub json: bool,
}

fn row_key(row: &Value) -> String {
    row["qualified_name"]
        .as_str()
        .or_else(|| row["name"].as_str())
        .unwrap_or_default()
        .to_string()
}

fn row_name(row: &Value) -> String {
    row["name"].as_str().unwrap_or_default().to_string()
}

/// Compare one scalar layout attribute across two sides.
fn scalar_diff(left: Option<&Value>, right: Option<&Value>, field: &str) -> Value {
    let a = left.map(|row| row[field].clone());
    let b = right.map(|row| row[field].clone());
    let changed = a != b;
    json!({ "a": a.unwrap_or(Value::Null), "b": b.unwrap_or(Value::Null), "changed": changed })
}

fn field_index(row: Option<&Value>) -> BTreeMap<String, Value> {
    let mut map = BTreeMap::new();
    if let Some(fields) = row.and_then(|r| r["fields"].as_array()) {
        for field in fields {
            let name = field["name"].as_str().unwrap_or_default().to_string();
            map.insert(name, field.clone());
        }
    }
    map
}

fn fields_diff(left: Option<&Value>, right: Option<&Value>) -> Value {
    let lf = field_index(left);
    let rf = field_index(right);
    let names: BTreeSet<&String> = lf.keys().chain(rf.keys()).collect();
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut changed = Vec::new();
    for name in names {
        match (lf.get(name), rf.get(name)) {
            (None, Some(_)) => added.push(name.clone()),
            (Some(_), None) => removed.push(name.clone()),
            (Some(l), Some(r)) => {
                let differs = ["type_id", "offset", "size", "align", "nested_layout_hash"]
                    .iter()
                    .any(|field| l[*field] != r[*field]);
                if differs {
                    let mut changes = serde_json::Map::new();
                    for field in ["type_id", "offset", "size", "align", "nested_layout_hash"] {
                        if l[field] != r[field] {
                            changes.insert(field.to_string(), json!({ "a": l[field].clone(), "b": r[field].clone() }));
                        }
                    }
                    changed.push(json!({ "name": name, "changes": Value::Object(changes) }));
                }
            }
            (None, None) => unreachable!("name came from one of the two maps"),
        }
    }
    added.sort();
    removed.sort();
    changed.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    json!({ "added": added, "removed": removed, "changed": changed })
}

/// Pure comparison of two layout documents produced by [`inspect::layout_document`].
/// Returns the document and whether any layout differs.
fn compare(left: &Value, right: &Value) -> Result<(Value, bool), String> {
    let left_rows = left["types"]
        .as_array()
        .ok_or_else(|| "left layout document has no types array".to_string())?;
    let right_rows = right["types"]
        .as_array()
        .ok_or_else(|| "right layout document has no types array".to_string())?;

    let mut left_map: BTreeMap<String, Value> = BTreeMap::new();
    let mut right_map: BTreeMap<String, Value> = BTreeMap::new();
    for row in left_rows {
        left_map.insert(row_key(row), row.clone());
    }
    for row in right_rows {
        right_map.insert(row_key(row), row.clone());
    }

    let keys: BTreeSet<String> = left_map.keys().chain(right_map.keys()).cloned().collect();
    let mut rows = Vec::new();
    let mut any_changed = false;

    for key in keys {
        let l = left_map.get(&key);
        let r = right_map.get(&key);
        let name = l.or(r).map(row_name).unwrap_or_default();

        let status = match (l, r) {
            (None, _) => "missing-a",
            (_, None) => "missing-b",
            (Some(l), Some(r)) => {
                let scalar_fields = ["size", "align", "layout_hash", "type_id", "lanes", "element"];
                let scalars_changed = scalar_fields.iter().any(|field| {
                    l[*field] != r[*field]
                });
                let fields = fields_diff(Some(l), Some(r));
                let fields_changed =
                    !fields["added"].as_array().unwrap().is_empty()
                        || !fields["removed"].as_array().unwrap().is_empty()
                        || !fields["changed"].as_array().unwrap().is_empty();
                if scalars_changed || fields_changed {
                    "changed"
                } else {
                    "same"
                }
            }
        };

        if status != "same" {
            any_changed = true;
        }

        let mut row = json!({
            "key": key,
            "name": name,
            "status": status,
            "present_in_a": l.is_some(),
            "present_in_b": r.is_some(),
            "size": scalar_diff(l, r, "size"),
            "align": scalar_diff(l, r, "align"),
            "layout_hash": scalar_diff(l, r, "layout_hash"),
            "type_id": scalar_diff(l, r, "type_id"),
            "fields": fields_diff(l, r),
        });
        if status == "same" {
            row["fields"].as_object_mut().unwrap().remove("added");
            row["fields"].as_object_mut().unwrap().remove("removed");
            row["fields"].as_object_mut().unwrap().remove("changed");
        }
        rows.push(row);
    }

    rows.sort_by(|a, b| a["key"].as_str().cmp(&b["key"].as_str()));
    let doc = json!({
        "format": FORMAT,
        "ok": true,
        "scope": "logical-value-data",
        "changed": any_changed,
        "compared": rows.len(),
        "types": rows,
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

    let left = inspect::layout_document(&input_a, options.ty.as_deref());
    let right = inspect::layout_document(&input_b, options.ty.as_deref());

    match (left, right) {
        (Ok(left), Ok(right)) => match compare(&left, &right) {
            Ok((doc, changed)) => {
                print_document(doc, options.json);
                if changed {
                    2
                } else {
                    0
                }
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

    fn layout(types: Value) -> Value {
        json!({ "scope": "logical-value-data", "types": types })
    }

    fn row(key: &str, size: u32, align: u32, fields: Value) -> Value {
        json!({
            "name": key,
            "qualified_name": format!("m0::{key}"),
            "type_id": format!("struct:m0::{key}"),
            "size": size,
            "align": align,
            "layout_hash": format!("hash-{key}"),
            "fields": fields,
        })
    }

    #[test]
    fn identical_layouts_report_same_with_exit_zero() {
        let fields = json!([{
            "name": "x", "type_id": "int32", "offset": 0, "size": 4, "align": 4
        }]);
        let doc = layout(json!([row("Point", 12, 4, fields.clone())]));
        let (out, changed) = compare(&doc, &doc).unwrap();
        assert!(!changed);
        assert_eq!(out["changed"], false);
        assert_eq!(out["types"][0]["status"], "same");
        assert_eq!(out["types"][0]["size"]["changed"], false);
    }

    #[test]
    fn changed_size_align_and_field_offset_are_reported() {
        let fields_a = json!([{
            "name": "x", "type_id": "int32", "offset": 0, "size": 4, "align": 4
        }]);
        let fields_b = json!([{
            "name": "x", "type_id": "int64", "offset": 8, "size": 8, "align": 8
        }]);
        let a = layout(json!([row("Point", 12, 4, fields_a)]));
        let b = layout(json!([row("Point", 24, 8, fields_b)]));
        let (out, changed) = compare(&a, &b).unwrap();
        assert!(changed);
        assert_eq!(out["types"][0]["status"], "changed");
        assert_eq!(out["types"][0]["size"]["b"], 24);
        assert_eq!(out["types"][0]["align"]["b"], 8);
        let field_change = &out["types"][0]["fields"]["changed"][0];
        assert_eq!(field_change["name"], "x");
        assert_eq!(field_change["changes"]["offset"]["b"], 8);
        assert_eq!(field_change["changes"]["type_id"]["b"], "int64");
    }

    #[test]
    fn type_missing_on_one_side_is_reported() {
        let a = layout(json!([row("Point", 12, 4, json!([])), row("Other", 4, 4, json!([]))]));
        let b = layout(json!([row("Point", 12, 4, json!([]))]));
        let (out, changed) = compare(&a, &b).unwrap();
        assert!(changed);
        let other = out["types"].as_array().unwrap().iter().find(|r| r["name"] == "Other").unwrap();
        assert_eq!(other["status"], "missing-b");
        assert_eq!(other["present_in_a"], true);
        assert_eq!(other["present_in_b"], false);
    }

    #[test]
    fn malformed_document_is_a_parse_error() {
        let bad = json!({ "scope": "logical-value-data" });
        let good = layout(json!([row("Point", 12, 4, json!([]))]));
        assert!(compare(&bad, &good).is_err());
        assert!(compare(&good, &bad).is_err());
    }

    #[test]
    fn output_rows_are_stable_sorted_by_key() {
        let a = layout(json!([
            row("Zeta", 4, 4, json!([])),
            row("Alpha", 4, 4, json!([])),
            row("Mid", 4, 4, json!([])),
        ]));
        let (out, _) = compare(&a, &a).unwrap();
        let names: Vec<&str> = out["types"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["Alpha", "Mid", "Zeta"]);
    }
}
