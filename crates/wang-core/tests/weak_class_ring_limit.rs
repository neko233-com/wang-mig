//! Strong/weak mutual-reference ring: current S1 type-system limit.
//!
//! The intended cycle is `A` strongly holding `B` and `B` keeping only a weak
//! back edge to `A`:
//!
//! ```text
//! A ──Rc<B>──▶ B ──Weak<A>──▶ A
//! ```
//!
//! While the strong edge lives, the weak back edge upgrades to the same object;
//! once the strong edge drops, `Weak<A>.Upgrade()` returns `None` and the pair
//! is reclaimed without a leak or use-after-free. This regression pins the
//! blockers that prevent writing such a ring in the current language, so the
//! gap is recorded rather than signed off as supported.
//!
//! Why the local `Rc<Class>` lane, not `Arc<Class>`: `Arc` payloads are the
//! cross-thread `Shared` plain-data subset (`value.rs` `Shared::from_value`),
//! which rejects class objects (`Value::Obj`). A class instance therefore has
//! to live behind a local `Rc<Class>`; the weak back edge is `Weak<Class>`.
//!
//! Blockers (precise, with code pointers):
//!   1. **Upgrade gate is int64-only.** `checker.rs` `Type::Weak(inner)` only
//!      accepts `Upgrade` when `inner == int64`, returning the fixed
//!      `RcOptionI64` layout. A `Weak<Class>` upgrade would need a generic
//!      `Option<Rc<Class>>` layout; the inline-sum enum (`types.rs`) only has
//!      the fixed `RcOptionI64` variant.
//!   2. **Option payload whitelist excludes class handles.** `from_option_type`
//!      admits scalars and `rc<int64>`; any other `Rc`/`Arc`/class payload is
//!      rejected with `E_OPTION_PAYLOAD` (`sum.rs`).
//!   3. **No empty weak for two-phase construction.** A weak reference can only
//!      be produced by `Downgrade` of a live strong owner; there is no
//!      `Weak.New()` / zero weak handle. Seeding `B.back: Weak<A>` before `A`
//!      exists (the chicken-and-egg cycle) cannot be written in one literal,
//!      and there is no mutable back-edge field two-phase init contract yet.
//!   4. **Generic ownership receipt is int64-specific.** `option_reference.rs`
//!      authenticates the local optional-reference receipt only for
//!      `RcOptionI64` / `Weak<int64>`; a class lane would need its own receipt
//!      decision (grant or explicitly withhold).
//!
//! Runtime note: both weak Upgrade paths already build a generic
//! `LocalRcOption` (`Local(Rc)` for the local Rc lane, `Shared(Arc)` for the
//! shared lane) and match on the None/Some variant, so the retaining/upgrade
//! machinery itself is not the blocker. The missing layers are the generic
//! inline option layout, checker typing and Option constructor rules, the IR
//! receipt decision, and an empty-weak / two-phase construction primitive.
//!
//! To close the gap the change set would be:
//!   * a Copy+Hash `RcOption(Type)` layout in `types.rs` (family, carrier,
//!     `owns_rc`, payload type, display, unary name all branched);
//!     checker `Upgrade` accepting `Weak<Rc<T>>` and the Option whitelist
//!     admitting `Rc<T>`/`Arc<T>` handles;
//!   * value/interp layout carried or relaxed to variant-only for owns_rc
//!     carriers, plus generic Some/None and match payload binding;
//!   * an empty weak handle or a two-phase mutable back-edge field;
//!   * AOT/embed: the rc option is already marked Unsupported
//!     (`embed/values.rs`, `wang-aot/inline_sum.rs` owns_rc unreachable), and
//!     must stay that way for the class lane rather than be miscompiled.

use wang_core::driver::build_sources;

fn errors_for(source: &str) -> Vec<wang_core::Diagnostic> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
        .expect_err("class-payload weak/option path must be rejected at compile time")
}

#[test]
fn upgrade_on_class_typed_weak_is_rejected() {
    let errors = errors_for(
        "class A { n: int32; }
         fn main() {
             let owner = Rc.New(new A { n: 1 });
             let w = owner.Downgrade();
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
fn option_over_class_handle_has_no_layout() {
    let errors = errors_for(
        "class A { n: int32; }
         fn f(x: Option<Rc<A>>) {}
         fn main() {}",
    );
    assert!(
        errors
            .iter()
            .any(|d| d.code.as_deref() == Some("E_OPTION_PAYLOAD")),
        "{errors:?}"
    );
}

#[test]
fn rc_class_handle_is_already_a_permitted_type() {
    // The local `Rc<Class>` wrapper type checks today; it is the carrier the
    // future class-weak lane would build on. Only the weak/option lifecycle is
    // blocked, not the wrapper type itself.
    let source = "class A { n: int32; }
         fn f(x: Rc<A>) {}
         fn main() {
             let a = new A { n: 1 };
             let r = Rc.New(a);
             f(r);
         }";
    build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
}

#[test]
fn weak_over_int64_upgrade_remains_supported() {
    // Positive control: the existing int64 weak/upgrade path is not blocked by
    // the class-payload limit.
    let source = "fn main() {
        let strong: Arc<int64> = Arc.New(42);
        let w = strong.Downgrade();
        let value = match (w.Upgrade()) {
            Option.Some(owner) => owner.Get(),
            Option.None() => 0,
        };
        Io.Println(value);
    }";
    build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
}
