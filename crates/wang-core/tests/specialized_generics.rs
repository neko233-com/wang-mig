use std::sync::Arc;
use wang_core::ast::Stmt;
use wang_core::checker::{Res, SCALAR_INSTANCE_LIMIT};
use wang_core::driver::build_sources;
use wang_core::types::{FloatTy, IntTy};
use wang_core::{BufferHost, CheckedProject, Diagnostic, Type, Vm};

const DECL: &str = "@Specialize fn pass<T>(value:T) -> T { return value; }";

fn check(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

fn rejects(source: &str, code: &str) {
    let ds = match check(source) { Ok(_) => panic!("unexpectedly accepted: {source}"), Err(e) => e };
    assert!(ds.iter().any(|d| d.code.as_deref() == Some(code)), "{source}: {ds:?}");
}

#[test]
fn creates_concrete_checked_bodies_with_fresh_ids_and_reuses_instances() {
    let project = check(&format!("{DECL} {}", r#"
        fn main() {
            Io.Println(pass(1.25));
            Io.Println(pass(true));
            Io.Println(pass(1.75));
            Io.Println(pass(7));
        }
    "#)).unwrap();
    let template = &project.functions["m0::pass"];
    let first_return = |key: &str| {
        let def = &project.functions[key];
        let Stmt::Return { value: Some(value), .. } = &def.body.as_ref().unwrap().stmts[0] else {
            panic!("expected checked return");
        };
        value.id
    };
    let mut ids = std::collections::HashSet::from([first_return(&template.key)]);
    let instances: Vec<_> = project.functions.values()
        .filter_map(|f| f.generic_instance.as_ref().map(|g| (f,g))).collect();
    assert_eq!(instances.len(), 3);
    for expected in [Type::Float(FloatTy::F64), Type::Bool, Type::Int(IntTy::I32)] {
        let (f, metadata) = instances.iter().find(|(f, _)| f.ret == expected).unwrap();
        assert_eq!(metadata.template, template.key);
        assert_eq!(metadata.concrete_types, [expected.clone()]);
        assert!(f.type_params.is_empty() && !f.is_pub);
        assert_eq!(f.params[0].1, expected);
        let id = first_return(&f.key);
        assert!(ids.insert(id));
        assert_eq!(project.types[id as usize], expected);
        let direct_calls = project.resolutions.iter()
            .filter(|r| matches!(r, Res::Fn { module, name, .. } if *module == f.module && *name == f.name)).count();
        assert_eq!(direct_calls, if expected == Type::Float(FloatTy::F64) { 2 } else { 1 });
    }
    assert_eq!(project.types[first_return(&template.key) as usize], Type::TypeParam);
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project.clone(), false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "1.25\ntrue\n1.75\n7\n");
    for function in std::iter::once(template).chain(instances.iter().map(|(f, _)| *f)) {
        let diagnostics = vm.run_function(function.module, &function.name, Vec::new()).unwrap_err();
        assert!(diagnostics[0].message.contains("direct checked call"), "{diagnostics:?}");
    }
}

#[test]
fn distinguishes_same_short_template_name_by_qualified_module() {
    let project = build_sources("main.wang", &[
        ("main.wang".into(), r#"import "a.wang" as a; import "b.wang" as b;
            fn main() { Io.Println(a.Choose(true,1.25,2.5)); Io.Println(b.Choose(true,1.25,2.5)); }"#.into()),
        ("a.wang".into(), "@Specialize pub fn Choose<T>(left:bool,a:T,b:T)->T { if (left) { return a; } return b; }".into()),
        ("b.wang".into(), "@Specialize pub fn Choose<T>(left:bool,a:T,b:T)->T { if (left) { return b; } return a; }".into()),
    ]).unwrap();
    let identities: std::collections::HashSet<_> = project.functions.values()
        .filter_map(|f| f.generic_instance.as_ref()).map(|g| &g.template).collect();
    assert_eq!(identities.len(), 2);
    assert!(identities.iter().all(|key| key.ends_with("::Choose")));
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "1.25\n2.5\n");
}

#[test]
fn unsupported_types_forms_and_indirect_escapes_fail_closed() {
    for (tail, code) in [
        ("fn main() { let raw:any = 1; pass(raw); }", "E_GENERIC_INFERENCE"),
        ("fn main() { pass(\"text\"); }", "E_GENERIC_INFERENCE"),
        ("fn main() { pass([1]); }", "E_GENERIC_INFERENCE"),
        ("fn main() { let handle = pass; }", "E_GENERIC_TARGET"),
        ("fn main() { Task.Launch(pass, 1); }", "E_GENERIC_TARGET"),
        ("fn main() { Task.Launch(pass(1)); }", "E_GENERIC_TARGET"),
        ("var init = pass(1);", "E_GENERIC_TARGET"),
        ("@Specialize fn wrong<T>(a:T,b:T)->T { return a; } fn main() { wrong(true,1); }", "E_GENERIC_INFERENCE"),
        ("@Specialize fn again<T>(x:T)->T { return again(x); }", "E_GENERIC_DECL"),
        ("fn erased<T>(x:T)->T { return x; } @Specialize fn forwards<T>(x:T)->T { return erased(x); }", "E_GENERIC_DECL"),
        ("@Specialize fn three<T,U,V>(x:T,y:U,z:V)->T { return x; }", "E_GENERIC_DECL"),
        ("class C<S> { @Specialize fn wrong<T>(x:T)->T { return x; } }", "E_GENERIC_DECL"),
        ("@Specialize async fn later<T>(x:T)->T { return x; }", "E_GENERIC_DECL"),
    ] {
        rejects(&format!("{DECL} {tail}"), code);
    }
    let ds = check(&format!("{DECL} fn main() {{ wang func pass(3); }}")).unwrap_err();
    assert!(ds.iter().any(|d| d.message.contains("spawn cannot call a specialized generic function")));
}

#[test]
fn caps_distinct_instances_and_keeps_other_signature_families_separate() {
    let mut templates = String::new();
    let mut calls = String::new();
    for i in 0..SCALAR_INSTANCE_LIMIT {
        templates.push_str(&format!("@Specialize fn f{i}<T>(x:T)->T {{ return x; }} "));
        calls.push_str(&format!("f{i}(7); "));
    }
    assert!(check(&format!("{templates} fn main() {{ {calls} f0(8); }}")).is_ok());
    rejects(&format!("{templates} {DECL} fn main() {{ {calls} pass(9); }}"), "E_GENERIC_BUDGET");
    let unmarked = check("fn ignored<T>(x:T)->bool { return true; } fn main() { Assert(ignored(7)); }").unwrap();
    assert!(unmarked.functions.values().all(|f| f.generic_instance.is_none()));
}


#[test]
fn concrete_generic_methods_reuse_normal_receiver_resolution_and_nominal_identity() {
    let project = check(r#"
        class Chooser {
            left: bool;
            @Specialize fn Pick<T>(a:T,b:T)->T { if (self.left) { return a; } return b; }
        }
        class Inverted {
            left: bool;
            @Specialize fn Pick<T>(a:T,b:T)->T { if (self.left) { return b; } return a; }
        }
        fn main() {
            let a = new Chooser { left:true };
            let b = new Inverted { left:true };
            Io.Println(a.Pick(1.25,2.5));
            Io.Println(b.Pick(1.25,2.5));
            Io.Println(a.Pick(false,true));
        }
    "#).unwrap();
    let instances: Vec<_> = project.functions.values().filter_map(|f| {
        f.generic_instance.as_ref().map(|i| (f,i))
    }).collect();
    assert_eq!(instances.len(), 3);
    for (f, instance) in &instances {
        let (expected_owner, _) = instance.template.rsplit_once("::").unwrap();
        let (actual_owner, _) = f.key.rsplit_once("::").unwrap();
        assert_eq!(actual_owner, expected_owner);
        assert!(f.params.iter().all(|(_, ty)| *ty == f.ret));
        assert!(project.resolutions.iter().any(|r| {
            matches!(r, Res::UserMethod { key, owner } if *key == f.key && owner == expected_owner)
        }));
    }
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project.clone(), false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "1.25\n2.5\nfalse\n");
    let errors = vm.run_function(0, "Chooser::Pick", Vec::new()).unwrap_err();
    assert!(errors[0].message.contains("direct checked call"));
}

#[test]
fn specialized_method_refuses_interface_non_bool_receiver_and_task_entry() {
    for (source, code) in [
        (r#"interface I { fn Pick(a:bool)->bool; }
            class C implements I { @Specialize fn Pick<T>(a:T)->T { return a; } }"#, "E_GENERIC_DECL"),
        (r#"class C { other:int32;
            @Specialize fn Pick<T>(a:T,b:T)->T { if (self.other) { return a; } return b; }
            }"#, "E_GENERIC_DECL"),
        (r#"class C { @Specialize fn Pick<T>(a:T)->T { return a; } }
            fn f() { let c = new C {}; Task.Launch(c.Pick(true)); }"#, "E_GENERIC_TARGET"),
        (r#"class C { @Specialize fn Pick<T>(a:T)->T { return self; } }"#, "E_GENERIC_DECL"),
    ] {
        rejects(source, code);
    }
}


#[test]
fn forwarding_uses_the_same_concrete_key_in_a_real_helper_body() {
    let project = check(r#"
        @Specialize fn leaf<T>(x:T)->T { return x; }
        @Specialize fn mid<T>(x:T)->T { return leaf(x); }
        @Specialize fn outer<T>(x:T)->T { return mid(x); }
        fn main() {
            Io.Println(outer(1.25));
            Io.Println(outer(true));
            Io.Println(leaf(2.5));
        }
    "#).unwrap();
    let mut concrete_instances = 0;
    for f in project.functions.values().filter(|f| f.generic_instance.is_some()) {
        concrete_instances += 1;
        let [Stmt::Return { value: Some(value), .. }] = f.body.as_ref().unwrap().stmts.as_slice() else {
            panic!("expected checked return");
        };
        let identity = f.generic_instance.as_ref().unwrap();
        assert_eq!(project.types[value.id as usize], f.ret);
        if !identity.template.ends_with("::leaf") {
            let Res::Fn { module, name, .. } = &project.resolutions[value.id as usize] else {
                panic!("forwarded checked call must have a real direct resolution");
            };
            let callee = &project.functions[&format!("m{module}::{name}")];
            let callee_identity = callee.generic_instance.as_ref().expect("no erased body in composition");
            assert_eq!(callee_identity.concrete_types, identity.concrete_types);
            assert_eq!(callee.ret, f.ret);
        }
    }
    assert_eq!(concrete_instances, 6, "leaf(2.5) reuses the downstream key");
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "1.25\ntrue\n2.5\n");
}


#[test]
fn forwarding_rejects_cycles_multiple_calls_methods_and_changed_payloads() {
    let ds = check(r#"
        @Specialize fn a<T>(x:T)->T { return b(x); }
        @Specialize fn b<T>(x:T)->T { return a(x); }
        fn main() {}
    "#).unwrap_err();
    assert!(ds.iter().any(|d| d.code.as_deref() == Some("E_GENERIC_DECL") && d.message.contains("cycle")));
    for source in [
        "@Specialize fn twice<T>(b:bool,x:T)->T { if (b) { return pass(x); } return pass(x); }",
        "@Specialize fn nested<T>(x:T)->T { return pass(pass(x)); }",
        "class C { @Specialize fn Pick<T>(x:T)->T { return pass(x); } }",
        "@Specialize fn fixed<T>(n:float64,x:T)->T { return x; } @Specialize fn disagree<T>(n:int32,x:T)->T { return fixed(n,x); }",
    ] {
        rejects(&format!("{DECL} {source}"), "E_GENERIC_DECL");
    }
}

#[test]
fn forwarding_has_a_fixed_hop_limit_and_counts_queued_instances() {
    let chain = |hops| {
        let mut source = String::new();
        for n in 0..hops {
            source.push_str(&format!("@Specialize fn f{n}<T>(x:T)->T {{ return f{}(x); }} ", n + 1));
        }
        source.push_str(&format!("@Specialize fn f{hops}<T>(x:T)->T {{ return x; }} fn main() {{ f0(true); }}"));
        source
    };
    assert!(check(&chain(16)).is_ok());
    rejects(&chain(17), "E_GENERIC_BUDGET");

    let mut declarations = format!("{DECL} @Specialize fn queue<T>(x:T)->T {{ return pass(x); }} ");
    let mut root_calls = String::new();
    for i in 0..SCALAR_INSTANCE_LIMIT - 1 {
        declarations.push_str(&format!("@Specialize fn used{i}<T>(x:T)->T {{ return x; }} "));
        root_calls.push_str(&format!("used{i}(7); "));
    }
    rejects(
        &format!("{declarations} fn main() {{ {root_calls} queue(7); }}"),
        "E_GENERIC_BUDGET",
    );
}


#[test]
fn pair_instances_infer_by_named_slot_in_declaration_order() {
    let project = check(r#"
        @Specialize fn first<T,U>(other:U,value:T)->T { return value; }
        @Specialize fn other<T,U>(value:T,selected:U)->U { return selected; }
        fn main() {
            let n:int16 = -7;
            Io.Println(first(1.25,n));
            Io.Println(first(n,1.25));
            Io.Println(first(2.5,n));
            Io.Println(other(1.25,false));
        }
    "#).unwrap();
    let instances: Vec<_> = project.functions.values()
        .filter_map(|f| f.generic_instance.as_ref().map(|g| (f,g))).collect();
    assert_eq!(instances.len(), 3);
    for expected in [
        vec![Type::Int(IntTy::I16), Type::Float(FloatTy::F64)],
        vec![Type::Float(FloatTy::F64), Type::Int(IntTy::I16)],
    ] {
        let (function, _) = instances.iter().find(|(_, g)| {
            g.template.ends_with("::first") && g.concrete_types == expected
        }).expect("declaration order, not operand order");
        assert_eq!(function.params[0].1, expected[1]);
        assert_eq!(function.params[1].1, expected[0]);
        assert_eq!(function.ret, expected[0]);
        let Stmt::Return { value: Some(value), .. } = &function.body.as_ref().unwrap().stmts[0] else {
            panic!("checked scalar return");
        };
        assert_eq!(project.types[value.id as usize], expected[0]);
    }
    let (function, g) = instances.iter().find(|(_, g)| g.template.ends_with("::other")).unwrap();
    assert_eq!(g.concrete_types, [Type::Float(FloatTy::F64), Type::Bool]);
    assert_eq!(function.ret, Type::Bool);
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "-7\n1.25\n-7\nfalse\n");
}

#[test]
fn pair_proof_does_not_conflate_wrong_missing_or_unsupported_slots() {
    for source in [
        "@Specialize fn wrong<T,U>(x:T,y:U)->T { return y; }",
        "@Specialize fn missing<T,U>(x:T)->T { return x; }",
        "@Specialize fn wrapped<T,U>(x:T,y:[U])->T { return x; }",
        "class C { @Specialize fn pair<T,U>(x:T,y:U)->T { return x; } }",
        "@Specialize fn inner<T>(x:T)->T { return x; } @Specialize fn pair<T,U>(x:T,y:U)->T { return inner(x); }",
        "@Specialize fn pair<T,U>(x:T,y:U)->T { return x; } @Specialize fn outer<T>(x:T)->T { return pair(x,x); }",
    ] {
        rejects(source, "E_GENERIC_DECL");
    }
    let pair = "@Specialize fn pair<T,U>(x:T,again:T,y:U)->T { return x; }";
    for call in ["pair(1,1);", "pair(1,true,1.5);", "pair(true,true,\"text\");"] {
        rejects(&format!("{pair} fn main() {{ {call} }}"), "E_GENERIC_INFERENCE");
    }
}

#[test]
fn closed_integer_add_rechecks_one_typed_compute_per_integer_shape() {
    use wang_core::ast::BinOp;
    use wang_core::ir::{Code, Compute, Integer};
    use wang_core::types::UIntTy;

    let project = check(r#"
        @Specialize fn merge<T>(a:T,b:T)->T { return b+a; }
        fn main() {
            let i:int8 = 127;
            let i_one:int8 = 1;
            let u:uint8 = 255;
            let u_one:uint8 = 1;
            Io.Println(merge(i,i_one));
            Io.Println(merge(u,u_one));
            Io.Println(merge(i_one,i_one));
        }
    "#).unwrap();
    let template = &project.functions["m0::merge"];
    assert!(template.is_specialization_template());
    let instances: Vec<_> = project.functions.values()
        .filter_map(|f| f.generic_instance.as_ref().map(|g| (f, g))).collect();
    assert_eq!(instances.len(), 2);
    for (ty, integer) in [
        (Type::Int(IntTy::I8), Integer::Signed(IntTy::I8)),
        (Type::UInt(UIntTy::U8), Integer::Unsigned(UIntTy::U8)),
    ] {
        let (function, instance) = instances.iter().find(|(f, _)| f.ret == ty).unwrap();
        assert_eq!(instance.concrete_types, [ty.clone()]);
        assert!(function.params.iter().all(|(_, param)| *param == ty));
        let Stmt::Return { value: Some(value), .. } = &function.body.as_ref().unwrap().stmts[0] else {
            panic!("concrete return");
        };
        assert_eq!(project.types[value.id as usize], ty);
        assert!(matches!(project.resolutions[value.id as usize],
            Res::Compute { op: Compute { code: Code::Binary(BinOp::Add), integer: Some(shape), .. } }
                if shape == integer));
    }
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "-128\n0\n2\n");
}

#[test]
fn integer_add_refuses_unproven_shapes_and_unchecked_callers() {
    let integer = "@Specialize fn merge<T>(a:T,b:T)->T { return a+b; }";
    for call in [
        "merge(true,false);",
        "merge(1.25,2.5);",
        "let a:any = 1; merge(a,a);",
        "let a:int8 = 1; let b:uint8 = 2; merge(a,b);",
        "let a:int8 = 1; let b:int16 = 2; merge(a,b);",
    ] {
        rejects(&format!("{integer} fn main() {{ {call} }}"), "E_GENERIC_INFERENCE");
    }
    rejects(&format!("{integer} fn outer<T>(a:T,b:T) {{ merge(a,b); }}"), "E_GENERIC_INFERENCE");
    rejects(&format!("{integer} fn outer<T>(a:T,b:T)->T {{ return merge(a,b); }}"), "E_GENERIC_DECL");
    rejects(&format!("{integer} fn main() {{ let f = merge; f(1,2); }}"), "E_GENERIC_TARGET");
    rejects(&format!("{integer} @Specialize fn outer<T>(a:T,b:T)->T {{ return merge(a,b); }}"), "E_GENERIC_DECL");
    for declaration in [
        "@Specialize fn merge<T>(a:T,b:T)->T { return a+a; }",
        "@Specialize fn merge<T>(a:T,b:T)->T { return a+1; }",
        "@Specialize fn merge<T>(a:T,b:T)->T { return a+(b+b); }",
        "@Specialize fn merge<T>(a:T,b:T,flag:bool)->T { if (flag) { return a+b; } return a; }",
        "@Specialize fn merge<T,U>(a:T,b:U)->T { return a+b; }",
        "class Acc { @Specialize fn merge<T>(a:T,b:T)->T { return a+b; } }",
    ] {
        rejects(declaration, "E_GENERIC_DECL");
    }
    for (op, expected) in [("+", 7), ("-", -1), ("*", 12), ("/", 0), ("%", 3)] {
        let declaration = format!("@Specialize fn merge<T>(a:T,b:T)->T {{ return a{op}b; }} fn main() {{ AssertEq(merge(3,4), {expected}); }}");
        assert!(check(&declaration).is_ok(), "{op}");
    }
    assert!(check("fn merge<T>(a:T,b:T)->T { return a+b; } fn main() { AssertEq(merge(3,4),7); }").is_ok());
}


#[test]
fn plain_generic_instances_keep_qualified_slots_and_operand_order() {
    let project = build_sources("main.wang", &[
        ("main.wang".into(), r#"
            import "a.wang" as a;
            import "b.wang" as b;
            fn main() {
                Io.Println(a.Pick(1.25,"player"));
                Io.Println(b.Pick(1.25,"player"));
                Io.Println(a.Pick(2.5,"npc"));
            }
        "#.into()),
        ("a.wang".into(), "pub fn Pick<T,U>(other: U, value: T) -> T { return value; }".into()),
        ("b.wang".into(), "pub fn Pick<T,U>(other: U, value: T) -> U { return other; }".into()),
    ]).unwrap();
    let templates: Vec<_> = project.functions.values()
        .filter(|f| f.is_specialization_template()).collect();
    assert_eq!(templates.len(), 2);
    for f in &templates {
        assert!(f.annotations.is_empty());
        assert_eq!(f.params[0].1, Type::GenericSlot { declaration: f.key.clone(), ordinal: 1 });
        assert_eq!(f.params[1].1, Type::GenericSlot { declaration: f.key.clone(), ordinal: 0 });
        let Stmt::Return { value: Some(value), .. } = &f.body.as_ref().unwrap().stmts[0] else {
            panic!("template must have a checked symbolic return");
        };
        assert_eq!(project.types[value.id as usize], f.ret);
    }
    assert_ne!(templates[0].params[0].1, templates[1].params[0].1);
    let instances: Vec<_> = project.functions.values()
        .filter_map(|f| f.generic_instance.as_ref().map(|g| (f, g))).collect();
    assert_eq!(instances.len(), 2, "three direct calls reuse two concrete identities");
    for (f, instance) in instances {
        assert_eq!(instance.concrete_types, [Type::Str, Type::Float(FloatTy::F64)]);
        assert_eq!(f.params[0].1, Type::Float(FloatTy::F64));
        assert_eq!(f.params[1].1, Type::Str);
        assert!(matches!(f.ret, Type::Str | Type::Float(FloatTy::F64)));
        assert!(!f.is_specialization_template());
    }
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "player\n1.25\nnpc\n");
}

#[test]
fn plain_generic_result_does_not_convert_between_distinct_slots() {
    let wrong = "fn first<T,U>(a:T,b:U)->T { return b; } fn main() { let x:bool = first(true,2718); }";
    let ds = check(wrong).unwrap_err();
    let diagnostic = ds.iter().find(|d| d.code.as_deref() == Some("E_GENERIC_SLOT")).unwrap();
    assert_eq!(diagnostic.message, "cannot return type parameter U as declared result parameter T");
    let occurrence = wrong.find("b;").unwrap();
    assert_eq!(diagnostic.span, Some(wang_core::Span::new(occurrence, occurrence + 1)));
    let id = "fn id<T>(x:T)->T { return x; }";
    for (source, code) in [
        (format!("{id} fn main() {{ let f = id; }}"), "E_GENERIC_TARGET"),
        (format!("{id} fn main() {{ id([1]); }}"), "E_GENERIC_INFERENCE"),
        (format!("{id} fn main() {{ let never:any = 7; id(never); }}"), "E_GENERIC_INFERENCE"),
        ("fn repeat<T>(x:T,y:T)->T { return x; } fn main() { repeat(1,true); }".to_owned(), "E_GENERIC_INFERENCE"),
        ("fn wrapped<T>(x:T,xs:[T])->T { return x; }".to_owned(), "E_GENERIC_DECL"),
        ("fn absent<T,U>(x:T)->T { return x; }".to_owned(), "E_GENERIC_DECL"),
    ] {
        rejects(&source, code);
    }
    let nested = check(&format!("{id} fn outer<T>(x:T)->T {{ return id(x); }}")).unwrap();
    assert!(nested.functions.values().any(|f| f.key == "m0::id"));
}

#[test]
fn integer_literals_reuse_only_the_concrete_width_of_the_same_slot() {
    let project = check(r#"
        fn pick<T,U>(other:U, a:T, b:T) -> T { return b; }
        fn main() {
            let score:int8 = 12;
            Io.Println(pick(7, score, -128));
            Io.Println(pick(8, 127, score));
            Io.Println(pick(9, 2, 3));
            Io.Println(pick(10, 2147483648, 2147483649));
        }
    "#).unwrap();
    let instances: Vec<_> = project.functions.values()
        .filter_map(|f| f.generic_instance.as_ref())
        .map(|instance| instance.concrete_types.clone())
        .collect();
    assert_eq!(instances.len(), 3);
    for width in [IntTy::I8, IntTy::I32, IntTy::I64] {
        assert!(instances.contains(&vec![Type::Int(width), Type::Int(IntTy::I32)]));
    }
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "-128\n12\n3\n2147483649\n");
}

#[test]
fn contextual_integer_literals_do_not_expand_the_existing_scalar_domains() {
    let decl = "fn sum<T>(a:T,b:T)->T { return a+b; }";
    for tail in [
        "let q:int8=0; let wide:int32=1; sum(q,wide);",
        "let q:int8=0; let u:uint8=1; sum(q,u);",
        "let q:int8=0; sum(q,1.0);",
        "sum(1,2147483648);",
    ] {
        rejects(&format!("{decl} fn main() {{ {tail} }}"), "E_GENERIC_INFERENCE");
    }
    for (tail, expected) in [
        ("let q:int8=0; sum(q,128);", "integer literal `128` does not fit in `int8`"),
        ("let q:int8=0; sum(-129,q);", "integer literal `-129` does not fit in `int8`"),
        ("let q:uint8=0; sum(-1,q);", "integer literal `-1` does not fit in `uint8`"),
        ("let q:uint8=0; sum(q,256);", "integer literal `256` does not fit in `uint8`"),
    ] {
        let ds = check(&format!("{decl} fn main() {{ {tail} }}")).unwrap_err();
        assert!(ds.iter().any(|d| d.message.contains(expected)), "{tail}: {ds:?}");
    }
}

#[test]
fn float_literals_anchor_only_to_their_own_concrete_float_slot() {
    let project = check(include_str!("../../../tests/fixtures/GenericContextualFloats.wang")).unwrap();
    let instances: Vec<_> = project.functions.values()
        .filter_map(|f| f.generic_instance.as_ref())
        .map(|instance| instance.concrete_types.clone())
        .collect();
    let single = Type::Float(FloatTy::F32);
    let double = Type::Float(FloatTy::F64);
    assert_eq!(instances.len(), 4, "both literal positions reuse one f32 instance");
    assert!(instances.contains(&vec![single.clone()]));
    assert!(instances.contains(&vec![double.clone()]));
    assert!(instances.contains(&vec![double, single.clone()]));
    assert!(instances.contains(&vec![single, Type::Bool]));
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "true\ntrue\nfalse\nfalse\ntrue\n");
}

#[test]
fn contextual_floats_do_not_coerce_typed_values_or_integer_literals() {
    let decl = "fn same<T>(a:T,b:T)->bool { return a == b; }";
    for args in ["a,b", "b,a", "a,1", "1,a", "i,1.0", "1.0,i"] {
        rejects(&format!("{decl} fn main() {{ let a:float32=1.0; let b:float64=1.0; \
            let i:int32=1; same({args}); }}"), "E_GENERIC_INFERENCE");
    }
}


#[test]
fn qualified_forwarding_maps_permuted_and_repeated_slots_to_concrete_calls() {
    let project = check(include_str!("../../../tests/fixtures/QualifiedGenericForwarding.wang")).unwrap();
    let returned = |key: &str| {
        let Stmt::Return { value: Some(value), .. } =
            &project.functions[key].body.as_ref().unwrap().stmts[0]
        else { panic!("forwarding must remain a direct return"); };
        value
    };
    let template = returned("m0::route");
    assert_eq!(
        project.types[template.id as usize],
        Type::GenericSlot { declaration: "m0::route".into(), ordinal: 1 }
    );
    let Type::GenericSlot { declaration, ordinal } = &project.functions["m0::pick"].ret else {
        panic!("callee must retain its own symbolic result slot");
    };
    assert_eq!((declaration.as_str(), *ordinal), ("m0::pick", 0));

    let mut routes = 0;
    let mut picks = 0;
    for f in project.functions.values() {
        let Some(instance) = f.generic_instance.as_ref() else { continue; };
        if instance.template == "m0::pick" {
            picks += 1;
        } else if instance.template == "m0::route" {
            routes += 1;
            let result = returned(&f.key);
            let Res::Fn { module, name, .. } = &project.resolutions[result.id as usize] else {
                panic!("concrete forwarding must be resolved directly");
            };
            let callee = &project.functions[&format!("m{module}::{name}")];
            assert!(callee.type_params.is_empty());
            let callee_instance = callee.generic_instance.as_ref().expect("concrete callee proof");
            assert_eq!(callee_instance.template, "m0::pick");
            assert_eq!(callee_instance.concrete_types, [
                instance.concrete_types[1].clone(), instance.concrete_types[0].clone()
            ]);
            assert_eq!(callee.params[0].1, callee.params[3].1);
            assert_eq!(callee.ret, f.ret);
            assert_eq!(project.types[result.id as usize], f.ret);
            assert_ne!(result.id, template.id);
        } else {
            panic!("unexpected concrete template: {}", instance.template);
        }
    }
    assert_eq!((routes, picks), (2, 2), "repeat calls reuse both concrete keys");
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "21\n37\n21\n37\nsecond\n");
}

#[test]
fn qualified_forwarding_refuses_misbound_slots_mixed_domains_and_cycles() {
    let pick = "fn pick<X,Y>(x:X,y:Y,other:X)->X { return other; }";
    for (source, marker) in [
        (format!("{pick} fn wrong<A,B>(x:A,y:B)->B {{ return pick(x,y,x); }} fn main() {{ wrong(1,2); }}"), "exact declared result slot"),
        (format!("{pick} fn wrong<A,B>(x:A,y:B)->A {{ return pick(x,y,y); }} fn main() {{ wrong(1,2); }}"), "input roles"),
        ("fn fixed<X>(v:X,flag:bool)->X { return v; } fn wrong<X>(v:X,n:int32)->X { return fixed(v,n); }".into(), "input roles"),
        ("@Specialize fn target<X>(v:X)->X { return v; } fn wrong<Y>(v:Y)->Y { return target(v); }".into(), "input roles"),
        ("fn target<X>(v:X)->X { return v; } @Specialize fn wrong<Y>(v:Y)->Y { return target(v); }".into(), "input roles"),
        ("fn plus<X>(a:X,b:X)->X { return a + b; } fn wrong<Y>(a:Y,b:Y)->Y { return plus(a,b); }".into(), "integer-only"),
        ("fn a<T>(x:T)->T { return b(x); } fn b<U>(x:U)->U { return a(x); }".into(), "cycle"),
    ] {
        let diagnostics = check(&source).unwrap_err();
        assert!(diagnostics.iter().any(|diag| {
            diag.code.as_deref() == Some("E_GENERIC_DECL") && diag.message.contains(marker)
        }), "{source}: {diagnostics:?}");
    }

    let chain = |hops| {
        let mut source = String::new();
        for n in 0..hops {
            source.push_str(&format!("fn f{n}<T>(x:T)->T {{ return f{}(x); }} ", n + 1));
        }
        source.push_str(&format!("fn f{hops}<T>(x:T)->T {{ return x; }} fn main() {{ f0(true); }}"));
        source
    };
    assert!(check(&chain(16)).is_ok());
    rejects(&chain(17), "E_GENERIC_BUDGET");

    let diagnostics = build_sources("main.wang", &[
        ("main.wang".into(), r#"import "lib.wang" as lib;
            fn wrong<T>(value:T)->T { return lib.target(value); }"#.into()),
        ("lib.wang".into(), "pub fn target<T>(value:T)->T { return value; }".into()),
    ]).unwrap_err();
    assert!(diagnostics.iter().any(|diag| diag.code.as_deref() == Some("E_GENERIC_DECL")
        && diag.message.contains("input roles")), "{diagnostics:?}");

    let mut decls = String::from("fn leaf<T>(x:T)->T { return x; } fn route<T>(x:T)->T { return leaf(x); } ");
    let mut calls = String::new();
    for n in 0..SCALAR_INSTANCE_LIMIT - 1 {
        decls.push_str(&format!("fn used{n}<T>(x:T)->T {{ return x; }} "));
        calls.push_str(&format!("used{n}(true); "));
    }
    rejects(&format!("{decls} fn main() {{ {calls} route(true); }}"), "E_GENERIC_BUDGET");
}

#[test]
fn certified_generic_literal_branches_prove_return_without_erasure() {
    let source = r#"
fn pick<T>(value: T) -> T {
    { if (true) { return value; } }
}
@Specialize fn marked<T>(value: T) -> T {
    if (false) {} else { return value; }
}
class Selector {
    unused: int32;
    fn Read<T,U>(other: U, value: T) -> T {
        if (false) {} else { return value; }
    }
}
fn main() {
    let selector = new Selector { unused: 0 };
    Io.Println(pick(31));
    Io.Println(marked(false));
    Io.Println(selector.Read(1, true));
}
"#;
    let project = check(source).unwrap();
    for (key, slots) in [
        ("m0::pick", vec![Type::Int(IntTy::I32)]),
        ("m0::marked", vec![Type::Bool]),
        ("m0::Selector::Read", vec![Type::Bool, Type::Int(IntTy::I32)]),
    ] {
        assert!(project.functions.values().any(|f| f.generic_instance.as_ref()
            .is_some_and(|origin| origin.template == key && origin.concrete_types == slots)));
    }
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "31\nfalse\ntrue\n");

    for declaration in [
        "fn pick<T>(yes: bool, value: T) -> T { if (yes) { return value; } }",
        "fn pick<T>(value: T) -> T { if (false) { return value; } }",
        "class C { yes: bool; fn Read<T>(value: T) -> T { if (self.yes) { return value; } } }",
    ] {
        rejects(&format!("{declaration} fn main() {{}}"), "E_GENERIC_DECL");
    }
    rejects("fn pick<T,U>(a:T,b:U)->T { if (true) { return a; } else { return b; } }
        fn main() { pick(1,2); }", "E_GENERIC_SLOT");
}

#[test]
fn closed_integer_sub_and_mul_specialize_within_closed_domain() {
    let project = check(r#"
@Specialize fn sub<T>(a: T, b: T) -> T { return a - b; }
@Specialize fn mul<T>(a: T, b: T) -> T { return a * b; }
@Specialize fn div<T>(a: T, b: T) -> T { return a / b; }
@Specialize fn rem<T>(a: T, b: T) -> T { return a % b; }
fn main() {
    Io.Println(sub(10, 3));
    Io.Println(mul(6, 7));
    Io.Println(sub(0, 5));
    Io.Println(sub(mul(4, 5), 2));
    Io.Println(div(7, 2));
    Io.Println(rem(7, 3));
}
"#).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "7\n42\n-5\n18\n3\n1\n");
    let err = check(r#"
@Specialize fn sub<T>(a: T, b: T) -> T { return a - b; }
fn main() { sub(2.5, 1.0); }
"#).unwrap_err();
    assert!(err.iter().any(|d| d.code.as_deref() == Some("E_GENERIC_INFERENCE")
        && d.message.contains("same concrete signed or unsigned integer type")), "{err:?}");
}
