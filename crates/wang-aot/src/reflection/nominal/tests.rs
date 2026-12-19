//! In-memory compiler checks only. No rejected input is linked or run.
use crate::tests::in_memory_build;
use crate::{AotCompiler, Build};
use std::collections::HashSet;
use std::path::PathBuf;
use wang_core::driver::build_sources;

fn lower(build: &Build) -> Result<(), String> {
    AotCompiler::new(build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false)?
        .compile()
        .map(|_| ())
}

#[test]
fn native_nominal_accepts_constructed_classes_and_same_value_aliases() {
    let program = build_sources("main.wang", &[
        ("main.wang".into(),
            include_str!("../../../../../tests/fixtures/NativeNominalProbe.wang").into()),
        ("reflect-nominal-probe/Bids.wang".into(),
            include_str!("../../../../../tests/fixtures/reflect-nominal-probe/Bids.wang").into()),
        ("reflect-nominal-probe/Asks.wang".into(),
            include_str!("../../../../../tests/fixtures/reflect-nominal-probe/Asks.wang").into()),
    ]).unwrap();
    lower(&Build::from_checked(program, PathBuf::new(), "orders", "0.1.0")).unwrap();
}

#[test]
fn native_nominal_requires_both_constructor_evidence_and_a_literal_declaration() {
    for body in [
        r#"fn probe(x: any) -> bool { return Reflect.IsType(x, "Quote"); }
           fn main() { Assert(probe(new Quote { units: 1 })); }"#,
        r#"class Other { units: int32; }
           fn choose(flag: bool) -> bool {
               var x: any = new Quote { units: 1 };
               if (flag) { x = new Other { units: 2 }; }
               return Reflect.IsType(x, "Quote");
           }
           fn main() { Assert(choose(false)); }"#,
        r#"fn make() -> Quote { return new Quote { units: 1 }; }
           fn main() { let x: any = make(); Assert(Reflect.IsType(x, "Quote")); }"#,
        r#"fn main() { let x: any = new Quote { units: 1 };
           let name = "Quote"; Assert(Reflect.IsType(x, name)); }"#,
        r#"fn main() { let x = new Quote { units: 1 }; Assert(!Reflect.IsType(x, "Missing")); }"#,
        r#"fn main() { let x = new Quote { units: 1 }; Assert(Reflect.IsType(x, "Any")); }"#,
    ] {
        let src = format!("class Quote {{ units: int32; }}\n{body}");
        let error = lower(&in_memory_build(&src)).unwrap_err();
        assert!(error.contains("E_NATIVE_IS_TYPE: Reflect.IsType") && error.contains("at bytes"),
            "{body}: {error}");
    }
}

#[test]
fn native_nominal_checks_pruning_even_for_a_known_nonmatch() {
    for (constructor, selector) in [("Quote", "Other"), ("catalog.Other", "Quote")] {
        let main = format!(r#"
            import "catalog.wang" as catalog;
            class Quote {{ units: int32; }}
            fn main() {{
                let x: any = new {constructor} {{ units: 1 }};
                Assert(!Reflect.IsType(x, "{selector}"));
            }}
        "#);
        let p = build_sources("main.wang", &[
            ("main.wang".into(), main),
            ("catalog.wang".into(), "pub class Other { units: int32; }".into()),
        ]).unwrap();
        let mut build = Build::from_checked(p, PathBuf::new(), "trim", "0.1.0");
        build.prune_modules(&HashSet::from(["catalog".to_owned()]));
        let error = lower(&build).unwrap_err();
        assert!(
            (error.contains("E_TRIM_REFLECTION: Reflect.IsType")
                && error.contains("pruned module `catalog`"))
                || (error.contains("module `catalog` is pruned from the product")
                    && error.contains("constructor `m1::Other`")),
            "{error}"
        );
    }

    let mut build = in_memory_build(r#"
        class Quote { units: int32; }
        fn main() { let x = new Quote { units: 1 }; Assert(Reflect.IsType(x, "Quote")); }
    "#);
    build.prune_modules(&HashSet::from(["reflect".to_owned()]));
    let error = lower(&build).unwrap_err();
    assert!(error.contains("builtin module `reflect` is pruned"), "{error}");
}
