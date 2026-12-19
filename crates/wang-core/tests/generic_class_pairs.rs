use std::sync::Arc;

use wang_core::driver::build_sources;
use wang_core::ir::{executable_body, ConstructorPlan, Statement};
use wang_core::types::{FloatTy, IntTy, UIntTy};
use wang_core::{BufferHost, CheckedProject, Diagnostic, Type, Vm};

const PAIRS: &str = include_str!("../../../tests/B04InferredClassPairs.test.wang");
const WRONG: &str = include_str!("../../../tests/fixtures/b04-generics/wrong-getter-slot.wang.txt");
const PLAIN: &str = "class Duo<A,B> { readonly x:A; readonly y:B; }";

fn check(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

fn rejects(source: &str, code: &str) -> Diagnostic {
    let issues = match check(source) { Ok(_) => panic!("unexpectedly accepted: {source}"), Err(e) => e };
    issues
        .iter()
        .find(|issue| issue.code.as_deref() == Some(code))
        .unwrap_or_else(|| panic!("expected {code}: {issues:?}\n{source}"))
        .clone()
}

#[test]
fn readonly_pairs_concrete_keys_follow_parameters_and_plans_follow_declared_fields() {
    let p = check(PAIRS).unwrap();
    let declaration = &p.structs["m0::Entry"];
    for (index, ordinal) in [(0, 1), (1, 0)] {
        assert_eq!(declaration.fields[index].1, Type::GenericSlot {
            declaration: declaration.key.clone(),
            ordinal,
        });
    }
    let instances: Vec<_> = p.structs.values().filter(|s| s.generic_instance.is_some()).collect();
    assert_eq!(instances.len(), 5);
    let i32_ty = Type::Int(IntTy::I32);
    for (k, v) in [
        (i32_ty.clone(), Type::Bool),
        (Type::Bool, i32_ty.clone()),
        (i32_ty.clone(), i32_ty),
        (Type::Int(IntTy::I8), Type::UInt(UIntTy::U8)),
        (Type::Str, Type::Float(FloatTy::F64)),
    ] {
        let tuple = [k, v];
        let def = instances.iter().find(|s| {
            s.generic_instance.as_ref().unwrap().concrete_types == tuple
        }).expect("missing type tuple");
        assert_eq!(def.generic_instance.as_ref().unwrap().template, declaration.key);
        assert!(!def.is_pub && def.type_params.is_empty());
        assert_eq!(def.readonly_fields, ["payload", "key"]);
        assert_eq!(def.fields[0].1, tuple[1]);
        assert_eq!(def.fields[1].1, tuple[0]);
        assert!(p.value_layout(&def.key).is_none());
        assert!(!p.reflection.types.iter().any(|visible| visible.key == def.key));
        for (method, slot) in [("GetKey", 0), ("GetPayload", 1)] {
            let getter = &p.functions[&format!("{}::{method}", def.key)];
            let origin = getter.generic_instance.as_ref().unwrap();
            assert_eq!(origin.template, format!("m0::Entry::{method}"));
            assert_eq!(origin.concrete_types, tuple);
            assert_eq!(getter.ret, tuple[slot]);
            assert!(executable_body(&p, getter).unwrap().is_some());
        }
    }
    let worker = &p.functions["m0::readonly_pairs_follow_declarations_and_keep_each_slot"];
    let body = executable_body(&p, worker).unwrap().unwrap();
    let Statement::Bind { init, .. } = &body.instructions[1].op else {
        panic!("missing first pair");
    };
    let plan = ConstructorPlan::lower(&p, init).unwrap();
    let fields = plan.initializers().collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(fields.len(), 2);
    for (field, expected) in fields.iter().zip(["record_payload(trace)", "record_key(trace)"]) {
        assert!(field.register.is_none());
        let span = field.expression.span;
        assert_eq!(&PAIRS[span.start as usize..span.end as usize], expected);
    }
}

#[test]
fn readonly_pairs_execute_each_initializer_once_and_keep_narrow_signedness() {
    let mut vm = Vm::new(BufferHost::new());
    vm.load(check(PAIRS).unwrap(), false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(
        vm.host().take_out(),
        "2\n1\n41\nfalse\n43\n44\n45\n-128\n255\nwolf\n1.25\n"
    );
}

#[test]
fn readonly_pairs_reject_mismatched_getter_slots_before_equal_types_can_hide_them() {
    let bad = WRONG.replace("\r\n", "\n");
    let span = rejects(&bad, "E_GENERIC_CLASS_DECL").span.unwrap();
    assert_eq!(&bad[span.start as usize..span.end as usize], "new Entry { key: 44, payload: 45 }");
    for members in [
        "readonly x:A; readonly y:A;",
        "readonly x:A; readonly x:B;",
        "readonly x:A; y:B;",
        "readonly x:A; readonly y:[B];",
        "readonly x:A; readonly y:B; fn a()->A{return self.x;} fn b()->A{return self.x;}",
        "readonly x:A; readonly y:B; fn a()->A{return self.x;} fn a()->B{return self.y;}",
        "readonly x:A; readonly y:B; fn a()->A{return 1;}",
    ] {
        rejects(&format!(
            "class Duo<A,B> {{ {members} }} fn main() {{ let d = new Duo {{ x:1, y:2 }}; }}"
        ), "E_GENERIC_CLASS_DECL");
    }
}

#[test]
fn readonly_pairs_reject_incomplete_arguments_and_dynamic_escapes() {
    for args in ["x:1", "x:1, z:true", "x:1, x:2", "x:1, y:[1]", "x:1, y:erased"] {
        let source = format!("{PLAIN} fn main() {{ let erased:any = 2; let d = new Duo {{ {args} }}; }}");
        rejects(&source, "E_GENERIC_CLASS_INFERENCE");
    }
    for consumer in [
        "let boxed:any = d;",
        "let nested = [d];",
        "d = new Duo { x:true, y:1 };",
        "Reflect.FieldSet(d, \"x\", true);",
    ] {
        let source = format!("{PLAIN} fn main() {{ var d = new Duo {{ x:1, y:true }}; {consumer} }}");
        rejects(&source, "E_GENERIC_CLASS_TARGET");
    }
    for context in [
        "let global = new Duo { x:1, y:true };",
        "async fn work() { let d = new Duo { x:1, y:true }; }",
    ] {
        rejects(&format!("{PLAIN} {context}"), "E_GENERIC_CLASS_TARGET");
    }
    let annotated = check(&format!("{PLAIN} fn main() {{ let d:Duo<int32,bool> = new Duo {{ x:1, y:true }}; Io.Println(d.x); Io.Println(d.y); }}")).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(annotated, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "1\ntrue\n");
    for field in ["x", "y"] {
        let code = format!("{PLAIN} fn main() {{ var d = new Duo {{ x:1, y:2 }}; d.{field} = 3; }}");
        assert!(check(&code).unwrap_err().iter().any(|d| d.message.contains("readonly")));
    }
}

#[test]
fn readonly_pairs_qualify_same_named_classes_across_modules_with_optional_getters() {
    let class = "pub class Two<T,U> { readonly first:T; readonly second:U; \
        pub fn right()->U { return self.second; } }";
    let p = build_sources("main.wang", &[
        ("main.wang".into(), r#"import "a.wang" as a; import "b.wang" as b;
            fn main() {
                let x = new a.Two { second:8, first:true };
                let y = new b.Two { first:true, second:9 };
                Io.Println(x.right());
                Io.Println(y.right());
            }"#.into()),
        ("a.wang".into(), class.into()),
        ("b.wang".into(), class.into()),
    ]).unwrap();
    let instances: Vec<_> = p.structs.values().filter_map(|s| s.generic_instance.as_ref()).collect();
    assert_eq!(instances.len(), 2);
    assert_ne!(instances[0].template, instances[1].template);
    assert_eq!(instances[0].concrete_types, instances[1].concrete_types);
    let mut vm = Vm::new(BufferHost::new());
    vm.load(p, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "8\n9\n");
}

#[test]
fn readonly_pairs_share_the_class_budget_and_reuse_duplicate_tuples() {
    let mut decls = String::from("class One<T> { readonly value:T; } ");
    let mut body = String::new();
    for i in 0..32 {
        decls.push_str(&format!("class Duo{i}<A,B> {{ readonly x:A; readonly y:B; }} "));
        body.push_str(&format!(
            "let a{i} = new Duo{i} {{ x:1, y:true }}; \
             let b{i} = new Duo{i} {{ x:true, y:1 }}; \
             let c{i} = new Duo{i} {{ y:false, x:2 }}; "
        ));
    }
    check(&format!("{decls} fn main() {{ {body} }}")).unwrap();
    rejects(&format!("{decls} fn main() {{ {body} let last = new One {{ value:1 }}; }}"),
        "E_GENERIC_CLASS_BUDGET");
}
