use std::sync::Arc;
use wang_core::{
    checker::Res, driver::build_sources, ownership, BufferHost, CheckedProject, Diagnostic, Vm,
};

const EDIT: &str = "fn edit(var w: memview) -> int32 { w.Set(0, 91); return w[0]; }";
const USE: &str = r#"fn main() { let owner = b"ABC"; Bytes.WithWriteWindow(owner, 0, 1, edit); }"#;

fn checked(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

fn reject(source: &str, code: &str, expected: Option<&str>) {
    // Negative sources stop at the checker; there is no VM or backend call.
    let errors = checked(source).expect_err(source);
    let error = errors.iter().find(|d| d.code.as_deref() == Some(code))
        .unwrap_or_else(|| panic!("{source}: expected {code}, got {errors:?}"));
    if let Some(expected) = expected {
        let file = error.file.as_ref().unwrap();
        let span = error.span.unwrap();
        assert_eq!(&file.text[span.start as usize..span.end as usize], expected);
    }
}

fn run(project: Arc<CheckedProject>) -> String {
    let diagnostics = ownership::check(&project);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    vm.host().take_out()
}

#[test]
fn write_window_runs_each_bound_once_and_borrows_again_after_return() {
    let project = checked(include_str!("../../../tests/ScopedWriteWindow.test.wang")).unwrap();
    let sites = project.resolutions.iter().filter(|r| {
        matches!(r, Res::WriteWindow { module, writer } if *module == project.entry && writer == "edit")
    }).count();
    assert_eq!(sites, 3);
    assert!(project.functions[&format!("m{}::edit", project.entry)].is_window_writer());
    assert_eq!(run(project), "write window passed\n");
}

#[test]
fn write_window_tracks_direct_public_import_not_a_local_homonym() {
    let main = r#"
        import "writer.wang" as chosen;
        fn edit(w: memview) -> int32 { return w.Get(0); }
        fn main() {
            let owner = Bytes.New(4);
            Io.Println(Bytes.WithWriteWindow(owner, 2, 4, chosen.edit));
            Io.Println(owner[2]);
        }
    "#;
    let project = |writer: &str| build_sources("main.wang", &[
        ("main.wang".into(), main.into()), ("writer.wang".into(), writer.into()),
    ]);
    let errors = project(EDIT).unwrap_err();
    assert!(errors.iter().any(|d| d.code.as_deref() == Some("E_WRITE_WINDOW")));
    let valid = project(&format!("pub {EDIT}")).unwrap();
    assert!(valid.resolutions.iter().any(|r| {
        matches!(r, Res::WriteWindow { module, writer }
            if valid.modules[*module].source.path.ends_with("writer.wang") && writer == "edit")
    }));
    assert_eq!(run(valid), "91\n91\n");
}

#[test]
fn write_window_rejects_owner_exposure_on_any_path_or_during_bounds() {
    for statement in [
        "let alias = owner;",
        "let raw = owner.View();",
        "let boxed: any = owner;",
        "if (flag) { let alias = owner; }",
        "while (flag) { let alias = owner; break; }",
        "let alias = owner; owner = alias;",
    ] {
        reject(
            &format!(r#"{EDIT} fn f(flag: bool) {{ var owner=b"abc"; {statement}
                Bytes.WithWriteWindow(owner, 0, 1, edit); }}"#),
            "E_WRITE_WINDOW_OWNER", Some("owner"),
        );
    }
    reject(
        &format!("{EDIT} fn f(owner: byte[]) {{ Bytes.WithWriteWindow(owner, 0, 1, edit); }}"),
        "E_WRITE_WINDOW_OWNER", Some("owner"),
    );
    reject(
        &format!(r#"{EDIT} fn share(b: byte[]) -> int64 {{ return 1; }}
            fn main() {{ let owner=b"a"; Bytes.WithWriteWindow(owner, 0, share(owner), edit); }}"#),
        "E_WRITE_WINDOW_OWNER", Some("owner"),
    );
}

#[test]
fn write_window_requires_exclusive_mode_and_disallows_reentry_or_callable_values() {
    reject(&format!("fn edit(w: memview) -> int32 {{ return w.Len(); }} {USE}"),
        "E_WRITE_WINDOW", Some("edit"));
    reject(&format!("{EDIT} {USE} fn other(v: memview) {{ edit(v); }}"),
        "E_WRITE_WINDOW_TARGET", None);
    reject(&format!("{EDIT} {USE} fn other() {{ let callback = edit; }}"),
        "E_VAR_TARGET", Some("edit"));
    reject(&format!("{EDIT} {USE} fn other() {{ let b=b\"x\"; Bytes.WithReadWindow(b,0,1,edit); }}"),
        "E_READ_WINDOW", Some("edit"));
    reject(&format!("{EDIT} async fn other() {{ let b=b\"x\"; Bytes.WithWriteWindow(b,0,1,edit); }}"),
        "E_WRITE_WINDOW", None);
    reject(&format!(r#"{EDIT} fn other() {{ let b: any=b"x"; Bytes.WithWriteWindow(b,0,1,edit); }}"#),
        "E_WRITE_WINDOW", Some("b"));
    reject(&format!(r#"{EDIT} fn other() {{ let b=b"x"; Bytes.WithWriteWindow(b,false,1,edit); }}"#),
        "E_WRITE_WINDOW", Some("false"));
    reject(EDIT, "E_VAR_SIGNATURE", None);
}

#[test]
fn write_window_checks_dead_code_aliases_stores_and_every_operand() {
    for body in [
        "let retained = w;",
        "let erased: any = w;",
        "saved = w;",
        "let child = w.Sub(0,1);",
        "w.Set(0, helper(w));",
        "w[0] = other;",
        "w.Set(0, separate[0]);",
        "separate[0] = w[0];",
        "if (false) { w.Set(other, 0); }",
        "if (false) { helper(w); }",
        "wang func background(w);",
    ] {
        let source = format!(r#"
            var other: int32 = 0;
            var separate: byte[] = b"z";
            var saved_src = b"s";
            var saved: memview = saved_src.View();
            fn helper(x: memview) -> int32 {{ return x.Len(); }}
            fn background(x: memview) {{}}
            fn edit(var w: memview) -> int32 {{ {body} return w.Len(); }}
            {USE}
        "#);
        reject(&source, "E_WRITE_WINDOW_WRITER", None);
    }
}

#[test]
fn write_window_is_a_real_edge_in_the_owning_record_check() {
    // Only checked source. Neither a worker nor a callback is launched here.
    let decl = "struct packet { n: uint32; v: Arc<int64>; }";
    let init = "let p = new packet { n: 1, v: Arc.New(4000000000) };";
    let caller = r#"let owner=b"x"; Bytes.WithWriteWindow(owner,0,1,edit);"#;
    checked(&format!("{decl} {EDIT} fn main() {{ {init} {caller} }}")).unwrap();

    // The same local inside a writer is forbidden by its effect proof.
    // With a worker root the earlier record-placement pass must also see the
    // edge, although there is no first-class function reference to edit.
    let writer = format!("fn edit(var w: memview) -> int32 {{ {init} return w[0]; }}");
    reject(&format!("{decl} {writer} fn main() {{ {caller} }}"),
        "E_WRITE_WINDOW_WRITER", None);
    reject(&format!("{decl} {writer} fn worker() {{ {caller} }}
        fn main() {{ let task = Task.Launch(worker); Assert(task.Join()); }}"),
        "E_OWNED_RECORD", None);
}
