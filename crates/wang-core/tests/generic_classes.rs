use wang_core::checker::Res;
use wang_core::driver::build_sources;
use wang_core::types::{FloatTy, IntTy};
use wang_core::{BufferHost, CheckedProject, Diagnostic, Type, Vm};
use std::sync::Arc;

const HOLDER: &str = "class Holder<T> { readonly value:T; fn get()->T { return self.value; } }";

fn check(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

fn rejects(source: &str, code: &str) {
    let ds = match check(source) { Ok(_) => panic!("unexpectedly accepted: {source}"), Err(e) => e };
    assert!(ds.iter().any(|d| d.code.as_deref() == Some(code)), "{source}\n{ds:?}");
}

#[test]
fn inferred_classes_use_concrete_constructor_fields_and_getters_once_per_key() {
    let project = check(&format!("{HOLDER} {}", r#"
        fn main() {
            let numeric = new Holder { value:1.25 };
            let copy = numeric;
            let second = new Holder { value:0.5 };
            let boolean = new Holder { value:false };
            let string = new Holder { value:"neko" };
            Io.Println(copy.get()); Io.Println(numeric.value);
            Io.Println(second.get()); Io.Println(boolean.get()); Io.Println(string.get());
        }
    "#)).unwrap();
    let source = &project.structs["m0::Holder"];
    assert_eq!(source.fields[0].1, Type::GenericSlot { declaration: source.key.clone(), ordinal: 0 });
    assert!(!project.functions.contains_key("m0::Holder::get"));
    let instantiated: Vec<_> = project.structs.values().filter(|s| s.generic_instance.is_some()).collect();
    assert_eq!(instantiated.len(), 3);
    let constructors: Vec<_> = project.resolutions.iter().filter_map(|r| match r {
        Res::StructCtor { key } => Some(key.as_str()),
        _ => None,
    }).collect();
    assert_eq!(constructors.len(), 4);
    for expected in [Type::Float(FloatTy::F64), Type::Bool, Type::Str] {
        let def = instantiated.iter().find(|def| def.fields[0].1 == expected).unwrap();
        let metadata = def.generic_instance.as_ref().unwrap();
        assert_eq!(metadata.template, source.key);
        assert_eq!(metadata.concrete_types, [expected.clone()]);
        assert!(def.type_params.is_empty() && def.readonly_fields == ["value"]);
        let getter = &project.functions[&format!("{}::get", def.key)];
        assert_eq!(getter.ret, expected);
        assert_eq!(getter.generic_instance.as_ref().unwrap().concrete_types, [expected.clone()]);
        assert!(!project.reflection.types.iter().any(|visible| visible.key == def.key));
    }
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "1.25\n1.25\n0.5\nfalse\nneko\n");
}

#[test]
fn same_short_class_name_in_different_modules_has_distinct_owner_identity() {
    let modules = [
        ("main.wang".into(), r#"import "a.wang" as a; import "b.wang" as b;
            fn main() {
                let left = new a.Cell { value:7 }; let right = new b.Cell { value:9 };
                Io.Println(left.Get()); Io.Println(right.Get());
            }"#.into()),
        ("a.wang".into(), "pub class Cell<T> { readonly value:T; pub fn Get()->T { return self.value; } }".into()),
        ("b.wang".into(), "pub class Cell<T> { readonly value:T; pub fn Get()->T { return self.value; } }".into()),
    ];
    let project = build_sources("main.wang", &modules).unwrap();
    let slots: Vec<_> = project.structs.values().filter_map(|s| s.generic_instance.as_ref()).collect();
    assert_eq!(slots.len(), 2);
    assert_ne!(slots[0].template, slots[1].template);
    assert!(slots.iter().all(|slot| slot.concrete_types == [Type::Int(IntTy::I32)]));
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "7\n9\n");
}

#[test]
fn erased_class_mismatch_and_other_unsupported_paths_do_not_execute() {
    let old = format!("{HOLDER} fn main() {{ let holder = new Holder {{ value:2718 }}; let flag:bool = holder.get(); }}");
    let ds = check(&old).unwrap_err();
    assert!(ds.iter().any(|d| d.message.contains("expected `bool`, found `int32`")));
    let readonly = format!("{HOLDER} fn main() {{ var h = new Holder {{ value:1 }}; h.value = 2; }}");
    assert!(check(&readonly).unwrap_err().iter().any(|d| d.message.contains("readonly")));
    for (source, code) in [
        ("fn main() { let escaped:any = new Holder { value:1 }; }", "E_GENERIC_CLASS_TARGET"),
        ("fn main() { let h = new Holder { value:1 }; let escaped = h as any; }", "E_GENERIC_CLASS_TARGET"),
        ("fn main() { let h = new Holder { value:1 }; let nested = [h]; }", "E_GENERIC_CLASS_TARGET"),
        ("fn main() { let h = new Holder { value:1 }; Io.Println(h); }", "E_GENERIC_CLASS_TARGET"),
        ("fn take_holder(x:Holder) {}", "E_GENERIC_CLASS_TARGET"),
        ("fn main() { var a = new Holder { value:1 }; a = new Holder { value:true }; }", "E_GENERIC_CLASS_TARGET"),
        ("fn main() { let h = new Holder { value:1 }; Reflect.FieldSet(h,\"value\",true); }", "E_GENERIC_CLASS_TARGET"),
        ("var global_value = new Holder { value:1 };", "E_GENERIC_CLASS_TARGET"),
        ("async fn unsupported() { let h = new Holder { value:1 }; }", "E_GENERIC_CLASS_TARGET"),
        ("fn main() { let x:any = 1; let h = new Holder { value:x }; }", "E_GENERIC_CLASS_INFERENCE"),
        ("fn main() { let h = new Holder { value:[1] }; }", "E_GENERIC_CLASS_INFERENCE"),
        ("fn main() { let h = new Holder {}; }", "E_GENERIC_CLASS_INFERENCE"),
        ("fn main() { Reflect.New(\"Holder\"); }", "E_REFLECT_INIT_REQUIRED"),
    ] {
        rejects(&format!("{HOLDER} {source}"), code);
    }
    let annotated = check(&format!("{HOLDER} fn main() {{ let h:Holder<int32> = new Holder {{ value:7 }}; Io.Println(h.get()); }}")).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(annotated, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "7\n");
    rejects("class Bad<T> { value:T; } fn main() { let h = new Bad { value:1 }; }", "E_GENERIC_CLASS_DECL");
    assert!(check("enum Clash { A } class Clash<T> { readonly value:T; }").is_err());
    rejects("class Bad<T> { readonly value:T; fn get()->T { return 7; } } fn main() { let h = new Bad { value:1 }; }", "E_GENERIC_CLASS_DECL");
}

#[test]
fn constructor_instance_budget_is_deterministic() {
    let mut decls = String::new();
    let mut calls = String::new();
    for i in 0..=64 {
        decls.push_str(&format!("class Holder{i}<T> {{ readonly value:T; }} "));
        calls.push_str(&format!("let value{i} = new Holder{i} {{ value:{i} }}; "));
    }
    rejects(&format!("{decls} fn main() {{ {calls} }}"), "E_GENERIC_CLASS_BUDGET");
}

#[test]
fn inferred_generic_class_cannot_erase_the_implicit_extension_receiver() {
    for (call, detail) in [
        ("observe(holder)", "cross a dynamic boundary"),
        ("holder.Note()", "as an extension receiver"),
    ] {
        let source = format!(
            r#"{HOLDER}
            @Extension("Note")
            pub fn observe(_receiver:any) -> int32 {{ return 5; }}
            fn main() {{
                let holder = new Holder {{ value:7 }};
                Io.Println({call});
            }}"#
        );
        let diagnostics = check(&source).unwrap_err();
        assert!(
            diagnostics.iter().any(|d|
                d.code.as_deref() == Some("E_GENERIC_CLASS_TARGET") && d.message.contains(detail)
            ),
            "{call}: {diagnostics:?}"
        );
    }
}

#[test]
fn checked_scalar_extension_keeps_distinct_generic_class_receiver_origins() {
    let project = build_sources(
        "main.wang",
        &[
            ("main.wang".into(), include_str!("support/generic_extension_receiver/main.wang.txt").into()),
            ("left.wang".into(), include_str!("support/generic_extension_receiver/left.wang.txt").into()),
            ("right.wang".into(), include_str!("support/generic_extension_receiver/right.wang.txt").into()),
        ],
    )
    .unwrap();
    let instances: Vec<_> = project
        .structs
        .values()
        .filter(|s| s.generic_instance.is_some())
        .collect();
    assert_eq!(instances.len(), 2);
    assert_ne!(instances[0].key, instances[1].key);
    let a = instances[0].generic_instance.as_ref().unwrap();
    let b = instances[1].generic_instance.as_ref().unwrap();
    assert_ne!(a.template, b.template);
    assert!(a.concrete_types == [Type::Int(IntTy::I32)] && b.concrete_types == a.concrete_types);
    for instance in instances {
        let getter = &project.functions[&format!("{}::Get", instance.key)];
        let origin = getter.generic_instance.as_ref().unwrap();
        assert_eq!(origin.template, format!("{}::Get", instance.generic_instance.as_ref().unwrap().template));
        assert_eq!(getter.ret, Type::Int(IntTy::I32));
    }
    assert_eq!(
        project.resolutions.iter().filter(|res| matches!(res, Res::Extension { name, .. } if name == "observe")).count(),
        1,
    );
}
