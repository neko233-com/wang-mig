//! P0 generics: unsupported generic shapes are rejected with explicit
//! diagnostics, never silently erased or left as a phantom declaration.
use std::sync::Arc;

use wang_core::driver::build_sources;
use wang_core::{CheckedProject, Diagnostic};

fn rejects(source: &str, code: &str) {
    let errors = match build_sources("main.wang", &[("main.wang".into(), source.into())]) {
        Ok(_) => panic!("unexpectedly accepted: {source}"),
        Err(errors) => errors,
    };
    assert!(
        errors.iter().any(|d| d.code.as_deref() == Some(code)),
        "{source}\n{errors:?}"
    );
}

#[test]
fn recursive_generic_class_declarations_are_rejected() {
    rejects(
        "class Node<T> { next: Node<T>; value: T; } fn main() {}",
        "E_GENERIC_CLASS_DECL",
    );
    rejects(
        "class Node<T> { next: List<Node<T>>; } fn main() {}",
        "E_GENERIC_CLASS_DECL",
    );
}

#[test]
fn recursive_generic_function_calls_are_rejected_as_cycles() {
    rejects(
        "fn rec<T>(x: T) -> T { return rec(x); } fn main() {}",
        "E_GENERIC_DECL",
    );
}

#[test]
fn non_interface_bounds_are_rejected() {
    rejects(
        "fn id<T: int32>(x: T) -> T { return x; } fn main() {}",
        "E_GENERIC_BOUND_DECL",
    );
}

#[test]
fn plain_non_generic_self_reference_still_compiles() {
    let project: Result<Arc<CheckedProject>, Vec<Diagnostic>> =
        build_sources("main.wang", &[("main.wang".into(), "class Node { next: Node; } fn main() {}".into())]);
    assert!(project.is_ok(), "{:?}", project.as_ref().err());
}
