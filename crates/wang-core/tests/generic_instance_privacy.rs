//! P0 generics: concrete monomorphizations are private checked instances.
//! They must not enter reflection metadata or the source symbol table, and
//! real VM objects keep their qualified instance key rather than a display
//! short name.
use std::sync::Arc;

use wang_core::driver::build_sources;
use wang_core::types::IntTy;
use wang_core::{BufferHost, CheckedProject, Diagnostic, Type, Vm};

const SOURCE: &str = r#"
class Holder<T> { readonly value: T; fn get() -> T { return self.value; } }
@Specialize fn pass<T>(x: T) -> T { return x; }

fn main() {
    let n = new Holder { value: 7 };
    let b = new Holder { value: true };
    Io.Println(n.get());
    Io.Println(b.get());
    Io.Println(pass(1));
    Io.Println(pass(true));
}
"#;

fn check() -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), SOURCE.into())])
}

#[test]
fn concrete_instances_are_private_and_absent_from_reflection_metadata() {
    let project = check().unwrap();

    let class_instances: Vec<_> = project.structs.values()
        .filter(|def| def.generic_instance.is_some())
        .collect();
    assert_eq!(class_instances.len(), 2, "one Holder instance per concrete slot");
    for def in &class_instances {
        assert!(!def.is_pub, "generic class instance must stay private");
        assert!(def.type_params.is_empty());
        assert!(def.key.contains("$wang-class$"), "instance key carries the private prefix: {}", def.key);
        assert!(def.generic_instance.as_ref().unwrap().concrete_types.len() == 1);
    }

    let fn_instances: Vec<_> = project.functions.values()
        .filter(|def| def.generic_instance.is_some())
        .collect();
    assert!(fn_instances.len() >= 2, "specialized function instances: {fn_instances:?}");
    for def in &fn_instances {
        assert!(!def.is_pub, "generic function instance must stay private");
        assert!(def.type_params.is_empty());
        assert!(def.generic_instance.as_ref().unwrap().concrete_types.len() == 1);
    }

    // Reflection metadata is built from source declarations only.
    assert!(project.reflection.types.iter().all(|t| !t.key.contains("$wang-")));
    assert!(project.reflection.functions.iter().all(|f| {
        !f.key.contains("$wang-") && !f.name.contains("$wang-")
    }));
    let reflected_names: Vec<&str> = project.reflection.functions.iter().map(|f| f.name.as_str()).collect();
    assert!(reflected_names.contains(&"main"));
    assert!(reflected_names.contains(&"pass"));
    assert!(project.reflection.types.iter().any(|t| t.name == "Holder"));

    // The template itself remains a checked source declaration.
    assert!(project.structs.contains_key("m0::Holder"));
    assert!(project.functions.contains_key("m0::pass"));
}

#[test]
fn vm_executes_private_instances_without_promoting_their_symbols() {
    let project = check().unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "7\ntrue\n1\ntrue\n");

    let project = check().unwrap();
    let class_instances: Vec<_> = project.structs.values()
        .filter(|def| def.generic_instance.is_some())
        .map(|def| def.generic_instance.as_ref().unwrap().clone())
        .collect();
    let int32 = Type::Int(IntTy::I32);
    let boolean = Type::Bool;
    assert!(class_instances.iter().any(|g| g.concrete_types == [int32.clone()]));
    assert!(class_instances.iter().any(|g| g.concrete_types == [boolean.clone()]));
}
