#[allow(dead_code)]
mod support;

use serde_json::Value;
use std::{
    fs,
    io::ErrorKind,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

struct Case(PathBuf);
impl Case {
    fn new(source: &str) -> Self {
        let tick = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        Self::new_at(source, tick)
    }

    fn new_at(source: &str, tick: u128) -> Self {
        static SEQUENCE: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..32 {
            let slot = SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("wang-inspect-{}-{tick}-{slot}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => {
                    let case = Self(path);
                    fs::write(case.0.join("main.wang"), source).unwrap();
                    return case;
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create Wang test directory: {error}"),
            }
        }
        panic!("cannot reserve a distinct Wang test directory after 32 attempts");
    }

    fn query(&self, args: &[&str], ok: bool) -> Value {
        let run = Command::new(env!("CARGO_BIN_EXE_wang"))
            .current_dir(&self.0)
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(run.status.success(), ok, "{run:?}");
        assert!(run.stderr.is_empty(), "{run:?}");
        serde_json::from_slice(&run.stdout).unwrap()
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn symbols_expose_explicit_take_only_on_marked_functions() {
    let case = Case::new(
        "class Cell { v:int32; } fn marked(n:int32, take x:Cell, take y:Cell) {} \
         fn ordinary(take:Cell) {} fn main() {}",
    );
    let doc = case.query(&["symbols", "main.wang"], true);
    assert_eq!(doc["format"], "wang-symbols/1");
    let symbols = doc["symbols"].as_array().unwrap();
    let find = |name: &str| symbols.iter().find(|row| row["name"] == name).unwrap();
    assert_eq!(find("marked")["take_parameter_indices"], serde_json::json!([1, 2]));
    for name in ["ordinary", "Cell"] {
        assert!(find(name).get("take_parameter_indices").is_none());
    }
}

#[test]
fn symbols_and_check_show_explicit_var_without_changing_ordinary_rows() {
    let case = Case::new(
        "class Cell { v:int32; } fn marked(take:int32, var x:Cell, var y:Cell) {} \
         fn ordinary(take:Cell) {} fn main() {}",
    );
    let doc = case.query(&["symbols", "main.wang"], true);
    assert_eq!(doc["format"], "wang-symbols/1");
    let symbols = doc["symbols"].as_array().unwrap();
    let find = |name: &str| symbols.iter().find(|row| row["name"] == name).unwrap();
    assert_eq!(find("marked")["mutable_parameter_indices"], serde_json::json!([1, 2]));
    for name in ["ordinary", "Cell", "main"] {
        assert!(find(name).get("mutable_parameter_indices").is_none());
    }
    let invalid = Case::new(
        "class Cell { v:int32; } fn change(var a:Cell, b:Cell) {} \
         fn main() { let local = new Cell {v:1}; change(local, local); }",
    );
    let doc = invalid.query(&["check", "main.wang"], false);
    assert_eq!(doc["diagnostics"][0]["code"], "E_VAR_EXCLUSIVE");
}

#[test]
fn specialized_generic_instances_do_not_create_source_symbol_rows() {
    let case = Case::new(
        "@Specialize fn pass<T>(x:T)->T { return x; } \
         fn main() { Io.Println(pass(1.25)); Io.Println(pass(true)); }",
    );
    let result = case.query(&["symbols", "main.wang"], true);
    assert_eq!(result["format"], "wang-symbols/1");
    let names = result["symbols"].as_array().unwrap().iter()
        .map(|row| row["name"].as_str().unwrap()).collect::<std::collections::BTreeSet<_>>();
    assert_eq!(names, std::collections::BTreeSet::from(["main", "pass"]));
}

#[test]
fn concurrent_cases_have_exclusive_directories_at_the_same_clock_tick() {
    let cases = std::thread::scope(|scope| {
        (0..16)
            .map(|_| scope.spawn(|| Case::new_at("fn main() {}", 0)))
            .collect::<Vec<_>>()
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });
    let paths: std::collections::HashSet<_> = cases.iter().map(|case| &case.0).collect();
    assert_eq!(paths.len(), cases.len());
    for case in &cases {
        assert_eq!(
            fs::read_to_string(case.0.join("main.wang")).unwrap(),
            "fn main() {}"
        );
    }
}

#[test]
fn inspect_layout_distinguishes_data_from_reference_and_registers() {
    let c=Case::new("struct Vector3 { x: float32; y: float32; z: float32; } class Player { id: int; } fn main(){ Panic(\"query ran code\"); }");
    let args = ["layout", "main.wang", "--type", "Vector3"];
    let doc = c.query(&args, true);
    assert_eq!(doc, c.query(&args, true));
    assert_eq!(doc["format"], "wang-layout/1");
    let row = &doc["types"][0];
    assert_eq!(row["size"], 12);
    assert_eq!(row["align"], 4);
    assert_eq!(row["fields"][2]["offset"], 8);
    let integers = c.query(&["layout", "main.wang", "--type", "int32x4"], true);
    let floats = c.query(&["layout", "main.wang", "--type", "float32x4"], true);
    let int_lanes = &integers["types"][0];
    let float_lanes = &floats["types"][0];
    assert_eq!(int_lanes["element"], "int32");
    assert_eq!(float_lanes["element"], "float32");
    assert_ne!(int_lanes["type_id"], float_lanes["type_id"]);
    assert_eq!(int_lanes["layout_hash"], float_lanes["layout_hash"]);
    for lane_type in [int_lanes, float_lanes] {
        assert_eq!(lane_type["size"], 16);
        assert_eq!(lane_type["align"], 16);
        assert_eq!(lane_type["lanes"], 4);
        assert_eq!(lane_type["lane_byte_offsets"], serde_json::json!([0, 4, 8, 12]));
        assert_eq!(lane_type["fields"], serde_json::json!([]));
    }
    let all = c.query(&["layout", "main.wang"], true);
    assert_eq!(all["types"].as_array().unwrap().len(), 3);
    assert_eq!(
        c.query(&["layout", "main.wang", "--type", "Player"], false)["ok"],
        false
    );
    fs::write(
        c.0.join("main.wang"),
        "struct Vector3 { y: float32; x: float32; z: float32; } fn main(){}",
    )
    .unwrap();
    assert_ne!(
        row["layout_hash"],
        c.query(&args, true)["types"][0]["layout_hash"]
    );
}

#[test]
fn ambiguous_names_require_qualification() {
    let c = Case::new(r#"import "a.wang" as a; import "b.wang" as b; fn main() {}"#);
    for file in ["a.wang", "b.wang"] {
        fs::write(c.0.join(file), "pub struct Point { x: int32; }").unwrap();
    }
    let list = c.query(&["symbols", "main.wang"], true);
    let points: Vec<_> = list["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["name"] == "Point")
        .collect();
    assert_eq!(points.len(), 2);
    assert_ne!(points[0]["type_id"], points[1]["type_id"]);
    c.query(&["layout", "main.wang", "--type", "Point"], false);
    let key = points[0]["qualified_name"].as_str().unwrap();
    let doc = c.query(&["layout", "main.wang", "--type", key], true);
    assert_eq!(doc["types"][0]["type_id"], points[0]["type_id"]);
}

#[test]
fn inspect_typed_cfg_and_single_diagnostic_document() {
    let c=Case::new("fn main(){var i = 1; while (i < 10) { i += 1; if (i == 2) { continue; } break; } return; }");
    let doc = c.query(&["ir", "main.wang"], true);
    let blocks = doc["functions"]["m0::main"]["blocks"].as_array().unwrap();
    let find = |op: &str| blocks.iter().find(|x| x["op"] == op).unwrap();
    let target = |op: &str| find(op)["successors"][0].as_u64().unwrap() as usize;
    assert_eq!(blocks[target("continue")]["op"], "while");
    assert_eq!(blocks[target("break")]["op"], "return");
    assert_eq!(find("while")["inputs"][0]["type_id"], "bool");
    assert_eq!(c.query(&["check", "main.wang"], true)["ok"], true);
    fs::write(c.0.join("main.wang"), "fn main(){ unknown(); }").unwrap();
    let error = c.query(&["check", "main.wang"], false);
    assert!(!error["diagnostics"].as_array().unwrap().is_empty());
    let caps = c.query(&["capabilities"], true);
    let contracts = caps["contracts"].as_array().unwrap();
    assert_eq!(contracts.len(), 24);
    assert_eq!(
        contracts.iter().filter(|r| r["priority"] == "P0").count(),
        21
    );
    assert!(contracts.iter().all(|r| r["id"] != "agent"));
    let spec = include_str!("../../../docs/foundation.md");
    for r in contracts {
        assert!(
            spec.contains(r["scope"].as_str().unwrap()),
            "capabilities scope missing from foundation docs: {}",
            r["id"]
        );
    }
}

#[test]
fn ir_exposes_checked_simd_without_marking_ordinary_calls() {
    let c = Case::new(
        "fn id(x: int) -> int { return x; }
         fn main() {
             let v = Simd.Int32x4(1, 2, 3, 4);
             let sum = Simd.Add(v, v);
             let lane = Simd.Lane(sum, 2);
             let plain = id(3);
         }",
    );
    let doc = c.query(&["ir", "main.wang"], true);
    let blocks = doc["functions"]["m0::main"]["blocks"].as_array().unwrap();
    let mut index = doc["functions"]["m0::main"]["entry"].as_u64().unwrap() as usize;
    for name in ["simd.int32x4", "simd.add", "simd.lane"] {
        let block = &blocks[index];
        assert_eq!(block["inputs"][0]["opcode"], name);
        index = block["successors"][0].as_u64().unwrap() as usize;
    }
    assert!(blocks[index]["inputs"][0].get("opcode").is_none());
    fs::write(
        c.0.join("main.wang"),
        "fn main(){ let v = Simd.Int32x4(1,2,3,4); let bad = Simd.Lane(v, 4); }",
    )
    .unwrap();
    assert_eq!(c.query(&["ir", "main.wang"], false)["ok"], false);
}

#[test]
fn ir_shows_folding_without_evaluating_partial_or_lazy_expressions() {
    let c = Case::new(
        "async fn add(x: int) -> int { return x + 1; }
         async fn main() {
            let n: int8 = (120 + 7) + 1;
            let wide: uint64 = 0 - 1;
            let zero = 2 / 0;
            let lazy = false && zero == 1;
            let next = await add(42);
         }",
    );
    let doc = c.query(&["ir", "main.wang"], true);
    let graph = &doc["functions"]["m0::main"];
    let mut at = graph["entry"].as_u64().unwrap() as usize;
    for (code, constant) in [
        ("const.integer", Some("-128")),
        ("const.integer", Some("18446744073709551615")),
        ("div", None),
        ("and.short", None),
        ("await.sync", None),
    ] {
        let block = &graph["blocks"][at];
        let input = &block["inputs"][0];
        assert_eq!(input["opcode"], code);
        assert_eq!(input["constant"].as_str(), constant);
        at = block["successors"][0].as_u64().unwrap() as usize;
    }
}

#[test]
fn ir_projects_only_nominal_task_join_awaits() {
    let c = Case::new(include_str!("../../../tests/TypedTaskAwait.test.wang"));
    let doc = c.query(&["ir", "main.wang"], true);
    let mut task = Vec::new();
    let mut other = Vec::new();
    for (function, outputs) in [
        ("m0::typed_task_aliases_evaluate_receiver_once_and_keep_results", &mut task),
        ("m0::non_task_join_still_uses_ordinary_sync_await", &mut other),
    ] {
        for block in doc["functions"][function]["blocks"].as_array().unwrap() {
            for input in block["inputs"].as_array().unwrap() {
                if let Some(op) = input["opcode"].as_str().filter(|v| v.starts_with("await.")) {
                    outputs.push((op, input["type_id"].as_str().unwrap()));
                }
            }
        }
    }
    assert_eq!(task, vec![("await.task.join.sync", "bool"); 3]);
    assert_eq!(other.len(), 2);
    assert!(other.iter().all(|(op, _)| *op == "await.sync"), "{other:?}");
}

#[test]
fn ordinary_source_bom_keeps_original_spans_and_does_not_leak_into_program_text() {
    let case = Case::new("\u{feff}  fn main() { Io.Println(\"x\u{feff}y\".Len()); }\r\n");
    assert_eq!(case.query(&["check", "main.wang"], true)["ok"], true);
    let run = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_wang"))
            .current_dir(&case.0)
            .env_remove("WANG_AOT_CC")
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        result.stdout
    };
    assert_eq!(run(&["run", "main.wang"]), b"3\n");
    run(&["format", "main.wang"]);
    assert_eq!(
        fs::read_to_string(case.0.join("main.wang")).unwrap(),
        "\u{feff}fn main() { Io.Println(\"x\u{feff}y\".Len()); }\r\n"
    );
    support::wbc_archive(&case.0, "main.wang", "main.wanglib");
    assert_eq!(run(&["run", "main.wanglib"]), b"3\n");
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    {
        run(&["build-bin", "main.wang", "--no-plugins", "-o", "native"]);
        let native = Command::new(case.0.join("native/main.exe"))
            .current_dir(&case.0)
            .output()
            .unwrap();
        assert!(native.status.success(), "{native:?}");
        assert_eq!(native.stdout, b"3\n");
    }

    let invalid = Case::new("\u{feff}fn main() { missing(); }\r\n");
    let document = invalid.query(&["check", "main.wang"], false);
    let d = &document["diagnostics"][0];
    assert_eq!(d["span"], serde_json::json!({"start":15,"end":22}));
    assert_eq!(d["line"], 1);
    assert_eq!(d["column"], 13);

    for text in [" \u{feff}fn main() {}", "\u{feff}\u{feff}fn main() {}"] {
        let misplaced = Case::new(text);
        assert_eq!(misplaced.query(&["check", "main.wang"], false)["ok"], false);
    }
}
