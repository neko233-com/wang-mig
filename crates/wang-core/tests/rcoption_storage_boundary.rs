//! Storage boundary for the class-lane `Option<Rc<Class>>` / `Weak<Class>.Upgrade()`
//! carrier.
//!
//! The optional owning strong reference follows the ordinary free-function
//! ownership rules and may live in a local, a plain parameter, a returned
//! optional, a generic or annotated free-function signature, an async/worker
//! frame, a class field, a module global, or a list element. It is refused
//! with `E_OPTION_CONTEXT` only where the host ABI carries no ownership or GC
//! rules (extern and entry signatures) or where a fixed array provides inline
//! scalar slots. The inline `Option<rc<int64>>` carrier keeps its own stricter
//! placement rules.

use std::sync::Arc;

use wang_core::driver::build_sources;

fn checked(source: &str) -> Arc<wang_core::CheckedProject> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
        .expect("boundary-positive source must check")
}

fn rejects_option_class(source: &str) {
    let errors = build_sources("main.wang", &[("main.wang".into(), source.into())])
        .expect_err("boundary-negative source must be rejected at compile time");
    assert!(
        errors
            .iter()
            .any(|d| d.code.as_deref() == Some("E_OPTION_CONTEXT")),
        "{source}: {errors:?}"
    );
}

// ---------------------------------------------------------------------------
// Rejected storage / crossing contexts.
// ---------------------------------------------------------------------------

#[test]
fn option_class_in_extern_signature_is_rejected() {
    rejects_option_class(
        "class A { n: int32; }
         extern fn f(x: Option<Rc<A>>);
         fn main() {}",
    );
}

#[test]
fn option_class_in_entry_signature_is_rejected() {
    rejects_option_class(
        "class A { n: int32; }
         fn main(x: Option<Rc<A>>) {}",
    );
}

#[test]
fn option_class_in_extern_return_is_rejected() {
    rejects_option_class(
        "class A { n: int32; }
         extern fn f() -> Option<Rc<A>>;
         fn main() {}",
    );
}

#[test]
fn option_class_in_extern_parameter_and_return_both_rejected() {
    rejects_option_class(
        "class A { n: int32; }
         extern fn f(x: Option<Rc<A>>) -> Option<Rc<A>>;
         fn main() {}",
    );
}

#[test]
fn option_class_in_fixed_array_is_rejected() {
    rejects_option_class(
        "class A { n: int32; }
         fn f(x: [Option<Rc<A>>]) {}
         fn main() {}",
    );
}

#[test]
fn inline_rc_option_in_class_field_still_rejected() {
    rejects_option_class(
        "class Cell { h: Option<rc<int64>>; }
         fn main() {}",
    );
}

// ---------------------------------------------------------------------------
// Admitted contexts.
// ---------------------------------------------------------------------------

#[test]
fn option_class_in_local_and_plain_parameter_is_admitted() {
    checked(
        "class A { n: int32; }
         fn relay(x: Option<Rc<A>>) -> Option<Rc<A>> { return x; }
         fn main() {
             let owner = Rc.New(new A { n: 1 });
             let w = owner.Downgrade();
             let back = relay(w.Upgrade());
             let _ = back;
         }",
    );
}

#[test]
fn option_class_in_generic_signature_is_admitted() {
    checked(
        "class A { n: int32; }
         fn generic_id<T>(x: Option<Rc<A>>) -> Option<Rc<A>> { return x; }
         fn main() {
             let owner = Rc.New(new A { n: 1 });
             let w = owner.Downgrade();
             let back = generic_id(w.Upgrade());
             let _ = back;
         }",
    );
}

#[test]
fn option_class_in_annotated_signature_is_admitted() {
    checked(
        "class A { n: int32; }
         @Test
         fn passthrough(x: Option<Rc<A>>) -> Option<Rc<A>> { return x; }
         fn main() {
             let owner = Rc.New(new A { n: 1 });
             let w = owner.Downgrade();
             let back = passthrough(w.Upgrade());
             let _ = back;
         }",
    );
}

#[test]
fn option_class_in_async_signature_is_admitted() {
    checked(
        "class A { n: int32; }
         async fn consume(x: Option<Rc<A>>) -> int32 {
             return match (x) { Option.Some(v) => v.Get().n, Option.None() => -1 };
         }
         fn main() {}",
    );
}

#[test]
fn option_class_in_class_field_is_admitted() {
    checked(
        "class A { n: int32; }
         class Holder { child: Option<Rc<A>>; }
         fn main() {}",
    );
}

#[test]
fn option_class_in_global_is_admitted() {
    checked(
        "class A { n: int32; }
         var g: Option<Rc<A>> = Option.None();
         fn main() {}",
    );
}

#[test]
fn option_class_in_list_element_is_admitted() {
    checked(
        "class A { n: int32; }
         fn push(list: List<Option<Rc<A>>>, x: Option<Rc<A>>) { list.Push(x); }
         fn main() {}",
    );
}

#[test]
fn generic_and_annotated_signatures_may_return_option_class() {
    checked(
        "class A { n: int32; }
         fn generic_relay<T>(x: Option<Rc<A>>) -> Option<Rc<A>> { return x; }
         @Test
         fn annotated_relay(x: Option<Rc<A>>) -> Option<Rc<A>> { return x; }
         fn main() {}",
    );
}

#[test]
fn weak_class_upgrade_round_trip_in_locals_and_params() {
    let source = "class A { n: int32; }
         fn relay(x: Option<Rc<A>>) -> Option<Rc<A>> { return x; }
         fn main() {
             let owner = Rc.New(new A { n: 7 });
             let w = owner.Downgrade();
             let maybe = relay(w.Upgrade());
             let back = match (maybe) {
                 Option.Some(strong) => strong.Get().n,
                 Option.None() => -1,
             };
             AssertEq(back, 7);
             Io.Println(\"OK upgrade boundary\");
         }";
    let project = checked(source);
    let mut vm = wang_core::Vm::new(wang_core::BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "OK upgrade boundary\n");
}
