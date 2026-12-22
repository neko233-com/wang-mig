//! Virtual project sources and checked package bindings, no watcher or child processes.
use std::{collections::HashMap, sync::Arc};

use wang_core::{
    driver::build_sources_with_links,
    BufferHost, CheckedProject, Vm,
};

const INITIAL: &str = "import red as a; import blue as b; fn main() { a.tick(); b.tick(); }";
const REVERSED: &str =
    "import blue as north; import red as south; fn main() { south.tick(); north.tick(); }";
const MARKER: &str = r#"
fn initialize() -> int { Io.Println("candidate"); return 0; }
var marker: int = initialize();
"#;

fn package_sources(root: &str, n: i32, phase: i32, marked: bool, extra: &str) -> (String, String) {
    let main = format!(
        r#"import "state.wang" as data;
hot var n: int = {n};
pub fn tick() {{ n += 1; Io.Println(n); data.show(); }}"#
    );
    let mut state = if marked {
        format!(
            r#"@WangSchema(id = "count.{root}", version = 1)
class Score {{ @WangField(id = 1) points: int; }}
enum Phase {{ Ready = {phase} }}
hot var score: Score = new Score {{ points: {n} }};
hot var step: Phase = Phase.Ready;
pub fn show() {{ score.points += 2; Io.Println(score.points); Io.Println(step); }}"#
        )
    } else {
        "pub fn show() {}".to_owned()
    };
    if root == "red" {
        state.push_str(extra);
    }
    (main, state)
}

fn package_order(main: &str) -> Vec<&str> {
    let bytes = main.as_bytes();
    let mut names = Vec::new();
    let mut cursor = 0usize;
    while let Some(offset) = main[cursor..].find("import ") {
        let mut p = cursor + offset + "import ".len();
        while p < bytes.len() && bytes[p].is_ascii_whitespace() {
            p += 1;
        }
        if p < bytes.len() && bytes[p] == b'"' {
            cursor = p + 1;
            continue;
        }
        let start = p;
        while p < bytes.len() && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_') {
            p += 1;
        }
        let name = &main[start..p];
        if !name.is_empty() {
            names.push(name);
        }
        cursor = p.max(cursor + offset + "import ".len());
    }
    names
}

fn archive(main: &str, marked: bool, extra: &str) -> Arc<CheckedProject> {
    let mut files: Vec<(String, String)> = vec![("main.wang".into(), main.into())];
    let mut links: HashMap<(String, String), String> = HashMap::new();
    let mut reserved = std::collections::BTreeSet::new();
    if main.contains("\"deps/pkg0/main.wang\"") {
        reserved.insert("pkg0".to_string());
        files.push((
            "deps/pkg0/main.wang".into(),
            "hot var n: int = 400; pub fn tick() { n += 1; Io.Println(n); }".into(),
        ));
    }
    let mut next = 0usize;
    let mut root_slots: HashMap<&str, String> = HashMap::new();
    for name in package_order(main) {
        let root = match name {
            "red" | "second_red" => "red",
            "blue" => "blue",
            _ => continue,
        };
        if !root_slots.contains_key(root) {
            let slot = loop {
                let folder = format!("pkg{next}");
                next += 1;
                if !reserved.contains(&folder) {
                    break format!("deps/{folder}");
                }
            };
            let (n, phase) = if root == "red" { (10, 7) } else { (80, 9) };
            let (module_main, state) = package_sources(root, n, phase, marked, extra);
            files.push((format!("{slot}/main.wang"), module_main));
            files.push((format!("{slot}/state.wang"), state));
            root_slots.insert(root, slot);
        }
        let slot = root_slots[root].clone();
        links.insert(
            ("main.wang".to_string(), name.to_string()),
            format!("{slot}/main.wang"),
        );
    }
    build_sources_with_links("main.wang", &files, &links).unwrap()
}

fn output(vm: &mut Vm<BufferHost>, expected: &str) {
    vm.run().unwrap();
    assert_eq!(vm.host().take_out(), expected);
}

fn refused(vm: &mut Vm<BufferHost>, bad: Arc<CheckedProject>) {
    let old = vm.project().unwrap().clone();
    let count = vm.reload_count;
    let errors = vm.load(bad, true).unwrap_err();
    assert_eq!(errors[0].code.as_deref(), Some("E_HOT_SCHEMA_INCOMPATIBLE"));
    assert!(errors[0].message.contains("package relocation"), "{errors:?}");
    assert!(vm.host().take_out().is_empty());
    assert!(Arc::ptr_eq(vm.project().unwrap(), &old));
    assert_eq!(vm.reload_count, count);
}

#[test]
fn reversed_direct_packages_keep_globals_fields_and_enum_owners() {
    let old = archive(INITIAL, true, "");
    let new = archive(REVERSED, true, "");
    let path = |p: &CheckedProject, alias: &str| {
        p.modules[p.modules[p.entry].aliases[alias]].path.clone()
    };
    assert_eq!(path(&old, "a"), "deps/pkg0/main.wang");
    assert_eq!(path(&new, "north"), "deps/pkg0/main.wang");
    assert_eq!(path(&new, "south"), "deps/pkg1/main.wang");
    let mut vm = Vm::new(BufferHost::new());
    vm.load(old, false).unwrap();
    output(&mut vm, "11\n12\n7\n81\n82\n9\n");
    vm.load(new, true).unwrap();
    output(&mut vm, "12\n14\n7\n82\n84\n9\n");
    assert_eq!(vm.reload_count, 1);
}

#[test]
fn edited_helper_or_extra_root_binding_refuses_then_exact_retry_commits() {
    let mut vm = Vm::new(BufferHost::new());
    vm.load(archive(INITIAL, false, ""), false).unwrap();
    output(&mut vm, "11\n81\n");
    let changed = format!("{REVERSED}\n{MARKER}");
    refused(&mut vm, archive(&changed, false, "\n// edit"));
    output(&mut vm, "12\n82\n");
    let shared = format!("import blue; import red; import second_red;\n{MARKER}\nfn main() {{}}");
    refused(&mut vm, archive(&shared, false, ""));
    output(&mut vm, "13\n83\n");
    vm.load(archive(REVERSED, false, ""), true).unwrap();
    output(&mut vm, "14\n84\n");
    assert_eq!(vm.reload_count, 1);
}

#[test]
fn genuine_local_file_can_displace_a_package_and_then_edit_in_place() {
    let mut vm = Vm::new(BufferHost::new());
    vm.load(archive(INITIAL, false, ""), false).unwrap();
    output(&mut vm, "11\n81\n");
    let main = r#"import red as a; import blue as b; import "deps/pkg0/main.wang" as own;
fn main() { a.tick(); b.tick(); own.tick(); }"#;
    vm.load(archive(main, false, ""), true).unwrap();
    output(&mut vm, "12\n82\n401\n");
    vm.load(archive(main, false, "\n// same owner and slot"), true)
        .unwrap();
    output(&mut vm, "13\n83\n402\n");
}

#[test]
fn overwritten_local_alias_cannot_authorize_even_a_single_file_move() {
    // Virtual bundles historically retain the last local alias, unlike the
    // physical loader. A surviving link must not erase a collision.
    let project = |slot: &str, imports: &str| {
        build_sources_with_links(
            "main.wang",
            &[
                ("main.wang".into(), format!("{imports} fn main() {{ p.tick(); }}")),
                ("extra.wang".into(), "fn spare() {}".into()),
                (
                    slot.into(),
                    "hot var n: int = 3; pub fn tick() { n += 1; Io.Println(n); }".into(),
                ),
            ],
            &[(("main.wang".to_owned(), "red".to_owned()), slot.into())].into(),
        )
        .unwrap()
    };
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project("deps/pkg0/main.wang", "import red as p;"), false)
        .unwrap();
    output(&mut vm, "4\n");
    let imports = r#"import "extra.wang" as p; import red as p;"#;
    refused(&mut vm, project("deps/pkg1/main.wang", imports));
    output(&mut vm, "5\n");
}

#[test]
fn indirect_binding_with_the_same_synthetic_importer_path_is_not_a_proof() {
    let project = |first: &str, second: &str, left: i32, right: i32| {
        let head = "main.wang";
        let branch = "import common; pub fn tick() { common.tick(); }";
        let leaf = |n| format!("hot var n: int = {n}; pub fn tick() {{ n += 1; Io.Println(n); }}");
        let a = "deps/pkg0/main.wang";
        let x = "deps/pkg1/main.wang";
        let b = "deps/pkg2/main.wang";
        let y = "deps/pkg3/main.wang";
        let main =
            format!("import {first}; import {second}; fn main() {{ red.tick(); blue.tick(); }}");
        build_sources_with_links(
            head,
            &[
                (head.into(), main),
                (a.into(), branch.into()),
                (x.into(), leaf(left)),
                (b.into(), branch.into()),
                (y.into(), leaf(right)),
            ],
            &[
                ((head.into(), first.into()), a.into()),
                ((head.into(), second.into()), b.into()),
                ((a.into(), "common".into()), x.into()),
                ((b.into(), "common".into()), y.into()),
            ]
            .into(),
        )
        .unwrap()
    };
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project("red", "blue", 10, 80), false).unwrap();
    output(&mut vm, "11\n81\n");
    refused(&mut vm, project("blue", "red", 80, 10));
    output(&mut vm, "12\n82\n");
}
