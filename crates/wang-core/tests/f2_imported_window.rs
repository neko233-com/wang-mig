use std::{collections::HashMap, path::Path, sync::Arc};
use wang_core::{
    checker::Res,
    driver::{build_sources, build_sources_with_links},
    BufferHost, CheckedProject, Diagnostic, Vm,
};

const PUBLIC: &str = "pub fn scan(view: memview) -> int32 { return view.Len(); }";
const CALLER: &str = r#"
    import "reader.wang" as chosen;
    fn main() { let bytes = b"ABCD"; Bytes.WithReadWindow(bytes, 1, 3, chosen.scan); }
"#;

fn source_with_reader(caller: &str, reader: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources(
        "main.wang",
        &[
            ("main.wang".into(), caller.into()),
            ("reader.wang".into(), reader.into()),
        ],
    )
}

fn select_error<'a>(errors: &'a [Diagnostic], code: &str) -> &'a Diagnostic {
    errors
        .iter()
        .find(|error| error.code.as_deref() == Some(code))
        .unwrap_or_else(|| panic!("expected {code}, found {errors:?}"))
}

fn output(project: Arc<CheckedProject>) -> String {
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    vm.host().take_out()
}

#[test]
fn native_fixture_is_also_executable_in_the_source_vm() {
    let project = build_sources(
        "main.wang",
        &[
            (
                "main.wang".into(),
                include_str!("../../../tests/F2ImportedWindow.test.wang").into(),
            ),
            (
                "fixtures/f2-imported-window/weighted/Reader.wang".into(),
                include_str!("../../../tests/fixtures/f2-imported-window/weighted/Reader.wang")
                    .into(),
            ),
            (
                "fixtures/f2-imported-window/head/Reader.wang".into(),
                include_str!("../../../tests/fixtures/f2-imported-window/head/Reader.wang").into(),
            ),
        ],
    )
    .unwrap();
    assert_eq!(output(project), "direct imported read windows passed\n");
}

#[test]
fn package_alias_renaming_and_homonyms_do_not_change_the_selected_body() {
    let left = "packages/left/reader.wang";
    let right = "packages/right/reader.wang";
    let links = HashMap::from([
        (("main.wang".into(), "left_package".into()), left.into()),
        (("main.wang".into(), "right_package".into()), right.into()),
    ]);

    for (alias, other) in [("chosen", "opposite"), ("renamed", "chosen")] {
        let source = format!(
            r#"
            import left_package as {alias};
            import right_package as {other};
            fn main() {{
                let owner = b"ABCD";
                Io.Println(Bytes.WithReadWindow(owner, 1, 3, {alias}.scan));
                Io.Println(Bytes.WithReadWindow(owner, 1, 3, {other}.scan));
            }}
        "#
        );
        let project = build_sources_with_links(
            "main.wang",
            &[
                ("main.wang".into(), source),
                (left.into(), PUBLIC.into()),
                (
                    right.into(),
                    "pub fn scan(view:memview)->int32 { return view.Get(0); }".into(),
                ),
            ],
            &links,
        )
        .unwrap();
        let resolved: Vec<_> = project
            .resolutions
            .iter()
            .filter_map(|resolution| match resolution {
                Res::ReadWindow { module, reader } => Some((
                    project.modules[*module].source.path.as_path(),
                    reader.as_str(),
                )),
                _ => None,
            })
            .collect();
        assert_eq!(
            resolved,
            [(Path::new(left), "scan"), (Path::new(right), "scan")]
        );
        assert_eq!(output(project), "2\n66\n");
    }
}

#[test]
fn qualified_reader_shape_rejects_private_foreign_generic_and_indirect_names() {
    for source in [
        "fn scan(view:memview)->int32 { return view.Len(); }",
        "pub extern fn scan(view:memview)->int32;",
        "pub fn scan<T>(view:memview)->int32 { return view.Len(); }",
        "pub async fn scan(view:memview)->int32 { return view.Len(); }",
        "pub fn scan(view:memview)->memview { return view; }",
    ] {
        let errors = source_with_reader(CALLER, source).expect_err(source);
        let error = select_error(&errors, "E_READ_WINDOW");
        let file = error.file.as_ref().unwrap();
        assert!(file.path.ends_with("main.wang"));
        let span = error.span.unwrap();
        assert_eq!(
            &file.text[span.start as usize..span.end as usize],
            "chosen.scan"
        );
    }

    for source in [
        r#"import "reader.wang" as chosen;
           fn main() { let chosen = 0; let b = b"a"; Bytes.WithReadWindow(b, 0, 1, chosen.scan); }"#,
        r#"import "reader.wang" as chosen; let chosen = 0;
           fn main() { let b = b"a"; Bytes.WithReadWindow(b, 0, 1, chosen.scan); }"#,
        r#"import "reader.wang" as chosen;
           fn main() { let b = b"a"; Bytes.WithReadWindow(b, 0, 1, chosen.inner.scan); }"#,
        r#"fn main() { let b = b"a"; Bytes.WithReadWindow(b, 0, 1, Missing.scan); }"#,
    ] {
        let errors = source_with_reader(source, PUBLIC).expect_err(source);
        select_error(&errors, "E_READ_WINDOW");
    }
}

#[test]
fn import_does_not_bypass_reader_effects_or_owner_provenance() {
    for (reader, forbidden) in [
        ("pub fn scan(w:memview)->int32 { w[0] = 9; return 0; }", "w[0]"),
        ("pub fn scan(w:memview)->int32 { let alias = w; return 0; }", "w"),
        ("pub fn scan(w:memview)->int32 { let erased:any = w; return 0; }", "w"),
        ("let stored_backing = b\"a\"; var stored:memview = stored_backing.View(); pub fn scan(w:memview)->int32 { stored = w; return 0; }", "stored"),
        ("extern fn inspect(w:ptr); pub fn scan(w:memview)->int32 { inspect(w); return 0; }", "inspect"),
        ("fn delayed(w:memview) {} pub fn scan(w:memview)->int32 { wang func delayed(w); return 0; }", "delayed"),
    ] {
        let errors = source_with_reader(CALLER, reader).expect_err(reader);
        let error = select_error(&errors, "E_READ_WINDOW_READER");
        let file = error.file.as_ref().unwrap();
        assert!(file.path.ends_with("reader.wang") && !file.path.ends_with("main.wang"));
        let span = error.span.unwrap();
        assert!(file.text[span.start as usize..span.end as usize].contains(forbidden), "{error:?}");
    }
    for source in [
        r#"import "reader.wang" as chosen;
           fn main() { let b = b"a"; let alias = b.View(); Bytes.WithReadWindow(b, 0, 1, chosen.scan); }"#,
        r#"import "reader.wang" as chosen;
           fn expose(bytes:byte[]) -> int64 { return 0; }
           fn main() { let b = b"a"; Bytes.WithReadWindow(b, expose(b), 1, chosen.scan); }"#,
    ] {
        let errors = source_with_reader(source, PUBLIC).expect_err(source);
        select_error(&errors, "E_READ_WINDOW_OWNER");
    }
}
