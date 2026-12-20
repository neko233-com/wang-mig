//! Generic `List` layout boundary audit.
//!
//! The ordinary `List<T>` runtime backing is `Rc<RefCell<Vec<Value>>>`: a
//! growable vector of tagged value slots, not a tight stride of raw element
//! bytes. This probe records that representation on the VM and checks that
//! the narrow raw-word `dense_list` proof does not admit any ordinary List
//! use off its Win64 frame. Tight consecutive storage on this target is
//! limited to the explicit `PackedList`, the fixed SoA `bytes` column, and
//! `bytes` itself; the generic List contract makes no tight-storage promise.

use std::sync::Arc;
use wang_core::ast::{Block, Stmt};
use wang_core::driver::build_sources;
use wang_core::ir::{dense_list_binding, dense_list_call};
use wang_core::{BufferHost, CheckedProject, Value, Vm};

fn checked(text: &str) -> Arc<CheckedProject> {
    build_sources("main.wang", &[("main.wang".into(), text.into())]).unwrap()
}

#[test]
fn ordinary_list_backing_is_a_vector_of_tagged_value_slots() {
    let source = r#"
fn build() -> List<int32> {
    let rows: List<int32> = List.New();
    rows.Push(1);
    rows.Push(2);
    rows.Push(3);
    return rows;
}
fn main() { }
"#;
    let project = checked(source);
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    let returned = vm.run_function(0, "build", vec![]).unwrap();
    let Value::List(items) = returned else {
        panic!("generic List must stay on the ordinary Value vector path");
    };
    let slots = items.borrow();
    assert_eq!(slots.len(), 3);
    for (at, slot) in slots.iter().enumerate() {
        assert!(matches!(slot, Value::Int(n) if *n == at as i64 + 1));
    }
    // A tagged Value slot is wider than the raw 4-byte i32 lane; the generic
    // List does not pack elements into a consecutive binary stride.
    assert!(std::mem::size_of::<Value>() > 4);
    println!(
        "generic List len={} capacity={} size_of_value={} bytes_per_slot={}",
        slots.len(),
        slots.capacity(),
        std::mem::size_of::<Value>(),
        std::mem::size_of::<Value>()
    );
}

fn walk_block<'a>(block: &'a Block, inits: &mut Vec<&'a wang_core::ast::Expr>, calls: &mut Vec<&'a wang_core::ast::Expr>) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { init, .. } => inits.push(init),
            Stmt::Expr(expr) => calls.push(expr),
            Stmt::Block(inner) => walk_block(inner, inits, calls),
            Stmt::If { then_block, else_block, .. } => {
                walk_block(then_block, inits, calls);
                if let Some(else_block) = else_block {
                    walk_block(else_block, inits, calls);
                }
            }
            Stmt::While { body, .. } | Stmt::For { body, .. } => walk_block(body, inits, calls),
            _ => {}
        }
    }
}

#[test]
fn ordinary_list_uses_keep_the_generic_representation() {
    let cases: &[(&str, &str)] = &[
        ("", "rows.Push(2); rows.Push(3);"),
        ("", "let removed = rows.Pop();"),
        ("", "var alias = rows; alias.Push(9);"),
        ("", "let alias = rows; let selected = alias[0];"),
        ("", "{ let rows: List<int32> = [2]; rows.Push(3); }"),
        ("", "let dynamic: any = rows;"),
        (" -> List<int32>", "return rows;"),
    ];
    for (sig, tail) in cases {
        let source = format!(
            "fn holder(){sig} {{ let rows: List<int32> = List.New(); rows.Push(1); {tail} }}"
        );
        let project = checked(&source);
        let f = &project.functions[&format!("m{}::holder", project.entry)];
        let body = f.body.as_ref().unwrap();
        let mut inits = Vec::new();
        let mut calls = Vec::new();
        walk_block(body, &mut inits, &mut calls);
        for init in inits {
            assert!(
                dense_list_binding(&project, f.module, init).unwrap().is_none(),
                "{tail}: ordinary List binding must not admit the dense raw-word path"
            );
        }
        for call in calls {
            assert!(
                dense_list_call(&project, f.module, call).unwrap().is_none(),
                "{tail}: ordinary List call must not admit the dense raw-word path"
            );
        }
    }
}
