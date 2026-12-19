use wang_core::{driver::build_sources, formatter::format_source, host::BufferHost, ownership, Vm};

fn reject(source: &str, message: &str) {
    let files = [("main.wang".to_string(), source.to_string())];
    let errors = match build_sources("main.wang", &files) {
        Ok(_) => panic!("unexpectedly accepted: {source}"),
        Err(e) => e,
    };
    assert!(
        errors
            .iter()
            .any(|e| e.span.is_some() && e.message.contains(message)),
        "{source}: expected {message}, got {errors:?}"
    );
}

#[test]
fn small_record_is_a_nominal_copy_and_not_a_reflectable_object() {
    let source = format_source(
        r#"
struct Point { x: int32; y: float32; }
class Cell { n: int32; }
fn copy(p: Point) -> Point { return p; }
fn main() {
    let before = new Point { y: 2.5, x: -7 };
    let alias = before;
    var after = copy(before);
    after = new Point { x: 9, y: 0.25 };
    Io.Println(before.x);
    Io.Println(alias.y);
    Io.Println(after.x);
}
"#,
    )
    .text;
    assert!(source.contains("struct Point"));
    let program = build_sources("main.wang", &[("main.wang".into(), source)]).unwrap();
    assert!(program.structs["m0::Point"].is_value);
    assert!(!program.structs["m0::Cell"].is_value);
    assert!(!ownership::is_owning_struct(&program, "Point"));
    assert!(ownership::is_owning_struct(&program, "Cell"));
    assert!(ownership::check(&program).is_empty());
    assert!(program.reflection.types.iter().all(|t| t.name != "Point"));
    let mut vm = Vm::new(BufferHost::new());
    vm.load(program, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "-7\n2.5\n9\n");
}

#[test]
fn record_declarations_and_literals_are_checked() {
    for (decl, message) in [
        ("struct Empty {}", "1 to 4"),
        (
            "struct Big { a: int32; b: int32; c: int32; d: int32; e: int32; }",
            "1 to 4",
        ),
        ("struct Bad<T> { n: int32; }", "generics"),
        (
            "struct Bad { n: int32; fn read() -> int32 { return self.n; } }",
            "methods",
        ),
        ("struct Bad { n: string; }", "value struct fields require"),
        (
            "class P { a: int32; } struct Outer { p: P; }",
            "value struct fields require",
        ),
        (
            "class Cell { p: P; } struct P { a: int32; }",
            "class fields cannot contain",
        ),
    ] {
        reject(&format!("{decl} fn main() {{}}"), message);
    }
    for (body, message) in [
        ("let v = new P {};", "missing field"),
        ("let v = new P { n: 1, n: 2 };", "more than once"),
        ("var v = new P { n: 1 }; v.n = 4;", "readonly"),
        ("let x: Q = new P { n: 1 };", "type mismatch"),
    ] {
        reject(
            &format!("struct P {{ n: int32; }} struct Q {{ n: int32; }} fn main() {{ {body} }}"),
            message,
        );
    }
}

#[test]
fn record_cannot_escape_to_untyped_or_reference_slots() {
    for (src, fragment) in [
        ("var v = new P { n: 1 }; fn main() {}", "globals"),
        ("fn read(xs: List<P>) {} fn main() {}", "generic type argument"),
        ("fn read(xs: [P]) {} fn main() {}", "arrays cannot contain"),
        ("fn f(p: P) { let xs = [p]; } fn main() {}", "cannot store"),
        ("fn f(p: P) { let x: any = p; } fn main() {}", "type mismatch"),
        ("fn f(p: P) -> any { return p; } fn main() {}", "cannot return"),
        ("fn f(x: any) -> P { return x as P; } fn main() {}", "casts"),
        ("fn f(p: P) { Io.Println(p); } fn main() {}", "cannot accept"),
        ("fn f(p: P) { Assert(p == p); } fn main() {}", "individually"),
        ("fn f<T>(p: T) {} fn main() { f(new P { n: 1 }); }", "type mismatch"),
        ("fn f(p: P) {} fn main() { wang func f(new P { n: 1 }); }", "task slots"),
        ("fn main() { let p = Reflect.New(\"P\"); }", "cannot construct"),
        ("extern \"example.dll\" { fn f(p: P); } fn main() {}", "extern"),
        ("interface Factory { fn create() -> P; } fn main() {}", "interface signatures"),
        ("interface Sink { fn put(x: any); } class C implements Sink { fn put(x: P) {} } fn main() {}",
            "signature does not match"),
    ] {
        reject(&format!("struct P {{ n: int32; }} {src}"), fragment);
    }
}
