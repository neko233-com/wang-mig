//! Strong/weak class rings and local `Option<Rc<Class>>` support.
//!
//! `A` holds `Rc<B>`, `B` keeps a weak back edge to `A`; `Weak<A>.Upgrade()`
//! returns `Option<Rc<A>>` without leaking or resurrecting an expired owner.
//! `Weak.New()` seeds the two-phase ring before the strong owner exists.

use std::sync::Arc;

use wang_core::driver::build_sources;
use wang_core::{BufferHost, Vm};

fn checked(source: &str) -> Arc<wang_core::CheckedProject> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
        .expect("class-lane weak/option source must check")
}

fn errors_for(source: &str) -> Vec<wang_core::Diagnostic> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
        .expect_err("unsupported weak/option source must be rejected at compile time")
}

#[test]
fn upgrade_on_class_typed_weak_checks() {
    checked(
        "class A { n: int32; }
         fn main() {
             let owner = Rc.New(new A { n: 1 });
             let w = owner.Downgrade();
             let strong = w.Upgrade();
         }",
    );
}

#[test]
fn option_over_class_handle_has_layout() {
    checked(
        "class A { n: int32; }
         fn f(x: Option<Rc<A>>) {}
         fn main() {
             let empty: Weak<A> = Weak.New();
             let maybe = empty.Upgrade();
             f(maybe);
         }",
    );
}

#[test]
fn rc_class_handle_is_a_permitted_type() {
    checked(
        "class A { n: int32; }
         fn f(x: Rc<A>) {}
         fn main() {
             let a = new A { n: 1 };
             let r = Rc.New(a);
             f(r);
         }",
    );
}

#[test]
fn class_ring_with_weak_new_checks() {
    let source = "class B { a: Weak<A>; }
         class A { b: Rc<B>; n: int32; }
         fn back(b: Rc<B>) -> int32 {
             return match (b.Get().a.Upgrade()) {
                 Option.Some(owner) => owner.Get().n,
                 Option.None() => -1,
             };
         }
         fn main() {
             let b = Rc.New(new B { a: Weak.New() });
             let a = Rc.New(new A { b: b, n: 7 });
             b.Get().a = a.Downgrade();
             AssertEq(back(b), 7);
             Io.Println(\"OK ring\");
         }";
    let project = checked(source);
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "OK ring\n");
}

#[test]
fn dropped_weak_upgrades_to_none_on_vm() {
    let source = "class A { n: int32; }
         fn dangling() -> Weak<A> {
             let owner = Rc.New(new A { n: 3 });
             return owner.Downgrade();
         }
         fn main() {
             let w = dangling();
             let got = match (w.Upgrade()) {
                 Option.Some(owner) => owner.Get().n,
                 Option.None() => -1,
             };
             AssertEq(got, -1);
             AssertEq(w.StrongCount(), 0);
             Io.Println(\"OK none\");
         }";
    let project = checked(source);
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "OK none\n");
}

#[test]
fn non_class_weak_upgrade_is_still_rejected() {
    let errors = errors_for(
        "fn main() {
             let w: Weak<string> = Weak.New();
             let strong = w.Upgrade();
         }",
    );
    assert!(
        errors
            .iter()
            .any(|d| d.code.as_deref() == Some("E_WEAK_UPGRADE_PAYLOAD")),
        "{errors:?}"
    );
}

#[test]
fn option_class_handle_in_class_field_is_rejected() {
    let errors = errors_for(
        "class A { n: int32; }
         class Holder { child: Option<Rc<A>>; }
         fn main() {}",
    );
    assert!(
        errors
            .iter()
            .any(|d| d.code.as_deref() == Some("E_OPTION_CONTEXT")),
        "{errors:?}"
    );
}

#[test]
fn weak_over_int64_upgrade_remains_supported() {
    checked(
        "fn main() {
        let strong: Arc<int64> = Arc.New(42);
        let w = strong.Downgrade();
        let value = match (w.Upgrade()) {
            Option.Some(owner) => owner.Get(),
            Option.None() => 0,
        };
        Io.Println(value);
    }",
    );
}
