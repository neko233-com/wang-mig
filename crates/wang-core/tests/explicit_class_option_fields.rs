use std::sync::Arc;

use wang_core::{
    driver::build_sources, BufferHost, CheckedProject, Diagnostic, Value, Vm,
};

const SOURCE: &str = include_str!("../../../tests/fixtures/explicit-class-option-storage/Main.wang");

fn checked(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

#[test]
fn explicit_option_cells_persist_through_calls_in_source_and_rechecked_project() {
    assert!(SOURCE.len() < 1024);
    let source = checked(SOURCE).unwrap();
    let rechecked = checked(SOURCE).unwrap();
    assert!(!Arc::ptr_eq(&source, &rechecked));

    for graph in [source, rechecked] {
        let mut vm = Vm::new(BufferHost::default());
        vm.load(graph, false).unwrap();
        assert_eq!(vm.run().unwrap(), 0);
        assert_eq!(vm.host().out, "class-option:42\n");
    }
}

#[test]
fn unrelated_option_storage_defaults_and_reflected_setters_stay_closed() {
    // An unused template is metadata, not a claim about its field storage.
    checked("class Cell<T> { readonly choice: Option<int32>; } fn main() {}").unwrap();
    checked("class Cell<T> { readonly choice: T; } fn main() { let x = new Cell { choice: 7 }; Assert(x.choice == 7); }")
        .unwrap();
    for (text, expected) in [
        ("class Cell { choice: Option<float32>; }", "E_OPTION_CONTEXT"),
        ("class Cell { choice: Option<int64>; }", "E_OPTION_CONTEXT"),
        ("class Cell { choice: Option<rc<int64>>; }", "E_OPTION_CONTEXT"),
        ("struct Cell { choice: Option<int32>; }", "E_OPTION_CONTEXT"),
        ("class Cell<T> { readonly choice: Option<int32>; } fn bad() { let x = new Cell { choice: Option.Some(0) }; }",
            "E_GENERIC_CLASS_DECL"),
        ("class Cell<T> { readonly choice: T; } fn bad() { let x = new Cell { choice: Option.Some(0) }; }",
            "E_GENERIC_CLASS_INFERENCE"),
        ("class Cell { choice: Result<int32, int32>; }", "E_RESULT_CONTEXT"),
        ("var choice: Option<int32> = Option.None();", "E_OPTION_CONTEXT"),
        ("class Cell { choice: Option<int32>; } fn bad() { let x = Reflect.New(\"Cell\"); }",
            "E_REFLECT_INIT_REQUIRED"),
        ("class Cell { choice: Option<int32>; } fn bad() { let x = new Cell { choice: Option.None() }; Reflect.FieldSet(x, \"choice\", Option.Some(3)); }",
            "E_REFLECT_FIELD_WRITE"),
    ] {
        let errors = checked(&format!("{text}\nfn main() {{}}")).unwrap_err();
        assert!(errors.iter().any(|d| d.code.as_deref() == Some(expected)), "{text}: {errors:?}");
    }
    for (text, expected) in [
        ("class Cell { choice: Option<int32>; pad: int32; } fn main() { let x = new Cell { pad: 0 }; }",
            "missing field `choice`"),
        ("class Cell { choice: Option<int32>; } fn main() { let x = new Cell { choice: 0 }; }",
            "Option<int32>"),
    ] {
        let errors = checked(text).unwrap_err();
        assert!(errors.iter().any(|d| d.message.contains(expected)), "{errors:?}");
    }
}

#[test]
fn late_bound_and_erased_reflection_cannot_change_a_checked_option_cell() {
    let source = r#"
        class Cell { choice: Option<int32>; count: int32; }
        fn make() -> Cell { return new Cell { choice: Option.Some(0), count: 1 }; }
        fn by_name(cell: Cell, field: string) -> bool { return Reflect.FieldSet(cell, field, 7); }
        fn erased(cell: any) -> bool { return Reflect.FieldSet(cell, "choice", 7); }
        fn verify(cell: Cell) -> int32 {
            Assert(cell.choice == Option.Some(0));
            return cell.count;
        }
        fn main() {}
    "#;
    let mut vm = Vm::new(BufferHost::default());
    vm.load(checked(source).unwrap(), false).unwrap();
    let cell = vm.run_function(0, "make", vec![]).unwrap();
    for (name, arguments) in [
        ("by_name", vec![cell.clone(), Value::str("choice")]),
        ("erased", vec![cell.clone()]),
    ] {
        let problems = vm.run_function(0, name, arguments).unwrap_err();
        assert!(problems.iter().any(|problem| problem.message.contains("cannot write explicit Option field")),
            "{name}: {problems:?}");
        assert!(matches!(vm.run_function(0, "verify", vec![cell.clone()]).unwrap(), Value::Int(1)));
    }
    assert!(matches!(vm.run_function(0, "by_name", vec![cell.clone(), Value::str("count")]).unwrap(), Value::Bool(true)));
    assert!(matches!(vm.run_function(0, "verify", vec![cell]).unwrap(), Value::Int(7)));
}
