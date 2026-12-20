//! P0 types: same short nominal name in two modules must keep a qualified
//! identity in nested composites and on real VM objects. Display names are
//! human-only; the checked key never collapses two owners.
use std::sync::Arc;

use wang_core::driver::build_sources;
use wang_core::{BufferHost, CheckedProject, Diagnostic, Type, Value, Vm};

const MAIN: &str = r#"
import "left.wang" as left;
import "right.wang" as right;

fn make_left() -> left.Packet { return new left.Packet { score: 1 }; }
fn make_right() -> right.Packet { return new right.Packet { score: 2 }; }

fn main() {}
"#;
const PACKET: &str = "pub class Packet { score: int32; }";

fn project() -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[
        ("main.wang".into(), MAIN.into()),
        ("left.wang".into(), PACKET.into()),
        ("right.wang".into(), PACKET.into()),
    ])
}

#[test]
fn nested_composites_keep_distinct_qualified_keys_per_module() {
    let project = project().unwrap();
    let left = project.modules[project.entry].aliases["left"];
    let right = project.modules[project.entry].aliases["right"];
    let left_pkt = Type::Struct(format!("m{left}::Packet"));
    let right_pkt = Type::Struct(format!("m{right}::Packet"));

    // The short display name agrees; the structural key does not.
    assert_eq!(left_pkt.display_name(), right_pkt.display_name());
    assert_ne!(left_pkt.key(), right_pkt.key());

    let composites: [Box<dyn Fn(Type) -> Type>; 7] = [
        Box::new(|ty| Type::List(Box::new(ty))),
        Box::new(|ty| Type::ReadOnlyList(Box::new(ty))),
        Box::new(|ty| Type::Array(Box::new(ty))),
        Box::new(|ty| Type::Set(Box::new(ty))),
        Box::new(|ty| Type::Queue(Box::new(ty))),
        Box::new(|ty| Type::Arc(Box::new(ty))),
        Box::new(|ty| Type::Fn(vec![ty.clone()], Box::new(Type::Void))),
    ];
    for wrap in composites {
        let left_key = wrap(left_pkt.clone()).key();
        let right_key = wrap(right_pkt.clone()).key();
        assert_ne!(left_key, right_key, "nested composite collapsed two module owners");
        assert_eq!(wrap(left_pkt.clone()).key(), left_key);
    }

    let map_left = Type::Map(Box::new(Type::Str), Box::new(left_pkt.clone()));
    let map_right = Type::Map(Box::new(Type::Str), Box::new(right_pkt.clone()));
    assert_ne!(map_left.key(), map_right.key());

    // Both declarations remain visible under their own qualified keys.
    let visible: Vec<&str> = project.reflection.types.iter().map(|t| t.key.as_str()).collect();
    assert!(visible.contains(&format!("m{left}::Packet").as_str()));
    assert!(visible.contains(&format!("m{right}::Packet").as_str()));
}

#[test]
fn vm_objects_carry_qualified_keys_not_display_short_names() {
    let project = project().unwrap();
    let left = project.modules[project.entry].aliases["left"];
    let right = project.modules[project.entry].aliases["right"];
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project.clone(), false).unwrap();

    let left_value = vm.run_function(project.entry, "make_left", vec![]).unwrap();
    let right_value = vm.run_function(project.entry, "make_right", vec![]).unwrap();
    let Value::Obj(left_handle) = left_value else { panic!("expected left object: {left_value:?}") };
    let Value::Obj(right_handle) = right_value else { panic!("expected right object: {right_value:?}") };
    let left_obj = left_handle.borrow();
    let right_obj = right_handle.borrow();

    assert_eq!(left_obj.name, "Packet");
    assert_eq!(right_obj.name, "Packet");
    assert_eq!(left_obj.key, format!("m{left}::Packet"));
    assert_eq!(right_obj.key, format!("m{right}::Packet"));
    assert_ne!(left_obj.key, right_obj.key);
}

#[test]
fn cross_module_nominal_values_do_not_coerce_into_each_other() {
    let swapped = format!(
        r#"
        import "left.wang" as left;
        import "right.wang" as right;
        fn swap(a: left.Packet) -> right.Packet {{ return a; }}
        fn main() {{}}
        "#
    );
    let errors = build_sources("main.wang", &[
        ("main.wang".into(), swapped),
        ("left.wang".into(), PACKET.into()),
        ("right.wang".into(), PACKET.into()),
    ]).unwrap_err();
    assert!(
        errors.iter().any(|d| d.message.contains("Packet")),
        "{errors:?}"
    );
}
