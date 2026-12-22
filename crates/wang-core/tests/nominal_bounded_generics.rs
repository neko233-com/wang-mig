use std::{collections::BTreeSet, path::PathBuf, sync::Arc};
use wang_core::{
    ast::{ExprKind, Item, Stmt, TypeRefKind},
    checker::Res,
    driver::build_sources,
    parser::parse_file,
    BufferHost, CheckedProject, SourceFile, Type, Vm,
};

const MAIN: &str = include_str!("../../../tests/fixtures/nominal-bounded-generics/main.wang");
const RULES: &str = include_str!("../../../tests/fixtures/nominal-bounded-generics/rules.wang");
const OTHER: &str = include_str!("../../../tests/fixtures/nominal-bounded-generics/other.wang");

fn verify(program: &CheckedProject) {
    let functions = program.functions.values().filter(|f| f.generic_instance.is_some())
        .collect::<Vec<_>>();
    assert_eq!(functions.len(), 2);
    let mut classes = BTreeSet::new();
    for f in functions {
        let origin = f.generic_instance.as_ref().unwrap();
        let [Type::Struct(owner)] = origin.concrete_types.as_slice() else { panic!("typed nominal operand") };
        assert!(classes.insert(owner.clone()));
        assert_eq!(program.structs[owner].name, "Actor");
        assert_eq!(&f.params[0].1, &Type::Struct(owner.clone()));
        let original = &program.functions[&origin.template];
        assert!(original.is_specialization_template());
        assert!(!f.is_pub && !f.is_specialization_template());
        assert_eq!(f.key.split("::").count(), 2);
        let [Stmt::Let { init, .. }, Stmt::If { then_block, .. }, ..] =
            f.body.as_ref().unwrap().stmts.as_slice() else { panic!("the real checked body") };
        let [Stmt::Return { value: Some(sum), .. }] = then_block.stmts.as_slice()
            else { panic!("the positive branch") };
        let ExprKind::Binary { right, .. } = &sum.kind else { panic!("bound call operand") };
        for call in [init, right.as_ref()] {
            assert!(matches!(&program.resolutions[call.id as usize],
                Res::UserMethod { key, owner: receiver }
                    if receiver == owner && *key == format!("{owner}::Read")));
        }
        let [Stmt::Let { init: original_call, .. }, ..] = original.body.as_ref().unwrap().stmts.as_slice()
            else { panic!("the original symbolic body") };
        assert_ne!(init.id, original_call.id);
        assert!(matches!(&program.resolutions[original_call.id as usize], Res::InterfaceMethod { .. }));
    }
}

#[test]
fn bound_generic_dispatches_concrete_classes_in_source_and_rechecked_project() {
    assert!(MAIN.len() + RULES.len() + OTHER.len() < 1024);
    let sources = [
        ("main.wang".into(), MAIN.into()), ("rules.wang".into(), RULES.into()),
        ("other.wang".into(), OTHER.into()),
    ];
    let source = build_sources("main.wang", &sources).unwrap();
    let rechecked = build_sources("main.wang", &sources).unwrap();
    assert!(!Arc::ptr_eq(&source, &rechecked));
    for program in [source, rechecked] {
        verify(&program);
        let mut vm = Vm::new(BufferHost::default());
        vm.load(program, false).unwrap();
        assert_eq!(vm.run().unwrap(), 0);
        assert_eq!(vm.host().out, "26\n25\n12\n");
    }
}

#[test]
fn bound_generic_parser_and_checker_do_not_admit_erased_or_structural_bindings() {
    let (ast, errors) = parse_file(SourceFile::new(PathBuf::from("main.wang"), MAIN));
    assert!(errors.is_empty(), "{errors:?}");
    let Item::Fn(decl) = &ast.items[2] else { panic!("generic declaration") };
    assert_eq!(decl.type_params.as_slice(), &[String::from("T")]);
    let [(0, bound)] = decl.type_bounds.as_slice() else { panic!("one ordinal bound") };
    assert!(matches!(&bound.kind, TypeRefKind::Named { module: Some(alias), name, args }
        if alias == "rules" && name == "ICounter" && args.is_empty()));

    let prefix = "interface I { fn Read(v: int32) -> int32; }
        interface Other { fn Read(v: int32) -> int32; }
        class A implements I { fn Read(x: int32) -> int32 { return x; } }
        class B implements I { fn Read(x: int32) -> int32 { return x; } }
        class Wrong implements Other { fn Read(x: int32) -> int32 { return x; } }
        fn Read<T: I>(left: T, right: T) -> int32 { return left.Read(right.Read(1)); }";
    for (body, code) in [
        ("fn main() { let x = new Wrong {}; let y = Read(x,x); }", "E_GENERIC_BOUND_ARGUMENT"),
        ("fn main() { let a = new A {}; let b = new B {}; let y = Read(a,b); }", "E_GENERIC_BOUND_ARGUMENT"),
        ("fn main() { let a: I = new A {}; let y = Read(a,a); }", "E_GENERIC_BOUND_ARGUMENT"),
        ("fn main() { let a: any = new A {}; let y = Read(a,a); }", "E_GENERIC_BOUND_ARGUMENT"),
        ("fn main() { let indirect = Read; }", "E_GENERIC_TARGET"),
        ("fn main() { Task.Launch(Read, new A {}, new A {}); }", "E_GENERIC_TARGET"),
        ("let g: int32 = Read(new A {}, new A {}); fn main() {}", "E_GENERIC_TARGET"),
        ("fn Lost<T: I>(x: T) -> int32 { return x.ClassOnly(1); } fn main() {}", "E_GENERIC_BOUND_BODY"),
        ("fn Two<T: I,U: I>(x: T,y: U) -> int32 { return x.Read(1); } fn main() {}", "E_GENERIC_BOUND_DECL"),
        ("fn Invalid<T: A>(x: T) -> int32 { return x.Read(1); } fn main() {}", "E_GENERIC_BOUND_DECL"),
        ("class C { fn Bad<T: I>(x: T) -> int32 { return x.Read(1); } } fn main() {}", "E_GENERIC_BOUND_DECL"),
        ("class C<X> { readonly value: X; fn Bad<T: I>(x: T) -> int32 { return x.Read(1); } } fn main() {}", "E_GENERIC_BOUND_DECL"),
        ("async fn Bad<T: I>(x: T) -> int32 { return x.Read(1); } fn main() {}", "E_GENERIC_BOUND_DECL"),
    ] {
        let errors = build_sources("main.wang", &[("main.wang".into(), format!("{prefix}\n{body}"))])
            .unwrap_err();
        assert!(errors.iter().any(|error| error.code.as_deref() == Some(code)), "{body}: {errors:?}");
    }
    let same_display_name = r#"
        pub interface ICounter { fn Read(extra: int32) -> int32; }
        pub class Actor implements ICounter {
            readonly bias: int32;
            fn Read(extra: int32) -> int32 { return self.bias + extra; }
        }
    "#;
    let errors = build_sources("main.wang", &[
        ("main.wang".into(), MAIN.into()), ("rules.wang".into(), RULES.into()),
        ("other.wang".into(), same_display_name.into()),
    ]).unwrap_err();
    assert!(errors.iter().any(|error| error.code.as_deref() == Some("E_GENERIC_BOUND_ARGUMENT")),
        "{errors:?}");
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn stock_windows_preflights_admit_ordinary_bounds_and_refuse_a_typed_mix() {
    use std::{fs, io, sync::atomic::{AtomicUsize, Ordering}};
    use wang_core::driver::{build_freestanding_win64_source, build_fresh_cli_run_source};
    const ARTIFACTS: &[&str] = &[
        "main.wang", "rules.wang", "other.wang",
        "single.wang", "typed.wang", "mixed.wang",
    ];
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            for name in ARTIFACTS { let _ = fs::remove_file(self.0.join(name)); }
            let _ = fs::remove_dir(&self.0);
        }
    }
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let root = loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("wang-nominal-bound-{}-{id}", std::process::id()));
        match fs::create_dir(&root) {
            Ok(()) => break Scratch(root),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("could not create private fixture: {error}"),
        }
    };
    let path = |name: &str| root.0.join(name);
    for (name, contents) in [("main.wang", MAIN), ("rules.wang", RULES), ("other.wang", OTHER)] {
        fs::write(path(name), contents).unwrap();
    }
    let entry = path("main.wang");
    if let Err(problem) = build_fresh_cli_run_source(&entry, None) {
        panic!("stock ordinary run preflight: {:?}", problem.into_diagnostics());
    }
    let native = build_freestanding_win64_source(&entry, None).unwrap();
    assert!(!native.build().program.uses_typed_tasks());
    verify(&native.build().program);
    let ordinary = wang_core::driver::build(&entry).unwrap();
    assert!(!ordinary.program.uses_typed_tasks());
    verify(&ordinary.program);

    const BOUND: &str = "interface I { fn Read(n: int32) -> int32; }
        fn Bound<T: I>(x: T) -> int32 { return x.Read(1); }\n";
    const TYPED: &str = "async fn echo(n: int32) -> int32 { return n; }
        fn main() {
            let pending: Task<int32> = Task.Launch(echo, 42);
            let result: int32 = await pending;
            Io.Println(result);
        }";
    fs::write(path("single.wang"), format!("{BOUND}fn main() {{}}")).unwrap();
    if let Err(problem) = build_fresh_cli_run_source(&path("single.wang"), None) {
        panic!("import-free stock ordinary run preflight: {:?}", problem.into_diagnostics());
    }
    fs::write(path("typed.wang"), TYPED).unwrap();
    if let Err(problem) = build_fresh_cli_run_source(&path("typed.wang"), None) {
        panic!("the independent typed control must still check: {:?}", problem.into_diagnostics());
    }
    let typed = build_freestanding_win64_source(&path("typed.wang"), None).unwrap();
    assert!(typed.build().program.uses_typed_tasks());
    fs::write(path("mixed.wang"), format!("{BOUND}{TYPED}")).unwrap();
    let mixed = path("mixed.wang");
    let run_errors = match build_fresh_cli_run_source(&mixed, None) {
        Ok(_) => panic!("a mixed source must not receive the run packet"),
        Err(problem) => problem.into_diagnostics(),
    };
    let native_errors = match build_freestanding_win64_source(&mixed, None) {
        Ok(_) => panic!("a mixed source must not receive the native packet"),
        Err(problem) => problem,
    };
    for errors in [run_errors, native_errors] {
        assert!(errors.iter().any(|d| d.code.as_deref() == Some("E_GENERIC_BOUND_TYPED_TASK")),
            "{errors:?}");
    }
}
