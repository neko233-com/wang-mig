//! Compile-only proofs for the checked Win64 class equality route.
use super::tests::in_memory_build;
use super::*;
use cranelift_object::object::{self, Object, ObjectSymbol};

const FIXTURE: &str =
    include_str!("../../wang-core/tests/support/class_equality_windows.wang.txt");

fn win64_class_object(source: &str) -> Result<Vec<u8>, String> {
    let build = in_memory_build(source);
    AotCompiler::new(&build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false)?
        .compile().map(|(object, _, _, _)| object)
}

#[test]
fn native_class_equality_compiles_checked_slots() {
    let bytes = win64_class_object(FIXTURE).unwrap();
    let coff = object::File::parse(bytes.as_slice()).unwrap();
    assert!(coff.symbols().any(|symbol| symbol.is_undefined()
        && symbol.name().ok() == Some("wang_obj_get")));
}

#[test]
fn native_class_equality_accepts_regular_enum_fields_in_proved_constructors() {
    let source = include_str!("../../../tests/fixtures/ClassEqualityRegularEnum.wang");
    let object = win64_class_object(source).unwrap();
    let coff = object::File::parse(object.as_slice()).unwrap();
    assert!(coff.symbols().any(|s| s.is_undefined() && s.name().ok() == Some("wang_obj_get")));
}

#[test]
fn native_regular_enum_equality_preserves_provenance_and_reflection_denials() {
    let indirect = r#"
        enum State { Ready = 4294967297 }
        class Ticket { state: State; }
        fn compare(a: Ticket, b: Ticket) { AssertEq(a, b); }
        fn main() {
            compare(new Ticket { state: State.Ready }, new Ticket { state: State.Ready });
        }
    "#;
    assert_eq!(win64_class_object(indirect).unwrap_err(), CLASS_EQUALITY_ERROR);

    let unproved_write = r#"
        enum State { Ready = 4294967297 }
        class Ticket { state: State; }
        fn main() {
            let a = new Ticket { state: State.Ready };
            let b = new Ticket { state: State.Ready };
            let erased: any = a;
            AssertEq(a, b);
            Reflect.FieldSet(erased, "state", 17);
        }
    "#;
    assert_eq!(win64_class_object(unproved_write).unwrap_err(),
        wang_core::ir::CLASS_EQUALITY_WRITE_ERROR);
}

#[test]
fn native_class_equality_rejects_unproved_layout_or_origin() {
    // Every input is legal Wang. A parser/checker failure or a generated
    // object is not the native refusal being asserted. No program executes.
    for source in [
        r#"
            class Quote { cents: int32; }
            class Cart { quote: Quote; }
            fn main() {
                let a = new Cart { quote: new Quote { cents: 18 } };
                let b = new Cart { quote: new Quote { cents: 18 } };
                Io.Println(a == b);
            }
        "#,
        r#"
            class Quote { cents: int32; }
            fn compare(a: Quote, b: Quote) { AssertEq(a, b); }
            fn main() {
                compare(new Quote { cents: 18 }, new Quote { cents: 18 });
            }
        "#,
        r#"
            class Quote { cents: int32; }
            fn main() {
                var a = new Quote { cents: 18 };
                a = new Quote { cents: 19 };
                let b = new Quote { cents: 18 };
                AssertNe(a, b);
            }
        "#,
        r#"
            class Quote { cents: int32; }
            fn main() {
                let a = new Quote { cents: 18 };
                let erased: any = a;
                let restored = erased as Quote;
                Io.Println(restored != a);
            }
        "#,
        r#"
            class Quote {
                a: bool; b: bool; c: bool; d: bool; e: bool;
                f: bool; g: bool; h: bool; i: bool;
            }
            fn main() {
                let a = new Quote { a: true, b: true, c: true, d: true, e: true,
                    f: true, g: true, h: true, i: true };
                let b = a;
                Io.Println(a == b);
            }
        "#,
    ] {
        assert_eq!(win64_class_object(source).unwrap_err(), CLASS_EQUALITY_ERROR);
    }
    let unchecked_write = r#"
        class Quote { cents: int32; }
        fn main() {
            let a = new Quote { cents: 18 };
            let b = new Quote { cents: 18 };
            Io.Println(a == b);
            let erased: any = a;
            Reflect.FieldSet(erased, "cents", 18);
        }
    "#;
    assert_eq!(win64_class_object(unchecked_write).unwrap_err(),
        wang_core::ir::CLASS_EQUALITY_WRITE_ERROR);
}

#[test]
fn native_class_equality_never_matches_short_names() {
    let sources = [
        ("main.wang".into(), r#"
            import "left.wang" as left;
            import "right.wang" as right;
            fn main() {
                let a = new left.Quote { cents: 18 };
                let b = new right.Quote { cents: 18 };
                Io.Println(a == b);
            }
        "#.into()),
        ("left.wang".into(), "pub class Quote { cents: int32; }".into()),
        ("right.wang".into(), "pub class Quote { cents: int32; }".into()),
    ];
    let errors = wang_core::driver::build_sources("main.wang", &sources).unwrap_err();
    assert!(errors.iter().any(|error| error.message.starts_with("cannot compare ")));
}
