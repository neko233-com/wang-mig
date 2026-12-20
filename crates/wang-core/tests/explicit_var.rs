use std::sync::Arc;
use wang_core::driver::build_sources;
use wang_core::{BufferHost, CheckedProject, Diagnostic, Host, Vm};

const DECL: &str = "class C { v:int32; } fn bump(var x:C) { x.v += 1; }";

fn check(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

fn rejects(code: &str, body: &str) {
    let source = format!("{DECL} {body}");
    let ds = check(&source).unwrap_err();
    assert!(ds.iter().any(|d| d.code.as_deref() == Some(code)), "{body}: {ds:?}");
}

#[test]
fn aliases_and_unproved_origins_are_rejected_in_ordinary_mode() {
    for input in [
        "fn f(x:C) { bump(x); }",
        "fn f() { let x = new C {v:1}; let a = x; bump(x); }",
        "fn f() { let x = new C {v:1}; let a = x; bump(a); }",
        "fn f() { let e:any = new C {v:1}; bump(e); }",
        "fn f() { let x = new C {v:1}; bump(x as C); }",
        "fn f() { bump(new C {v:1}); }",
        "var g = new C {v:1}; fn f() { bump(g); }",
        "class Box { child:C; } fn f(b:Box) { bump(b.child); }",
        "fn inspect(x:C) {} fn f() { let x = new C {v:1}; inspect(x); bump(x); }",
        "fn f(flag:bool) { var x = new C {v:1}; if (flag) { let a = x; } bump(x); }",
    ] {
        rejects("E_VAR_OWNER", input);
    }
}

#[test]
fn reserves_one_binding_in_actual_evaluation_order() {
    for input in [
        "fn pair(var x:C, var y:C) {} fn f() { let x = new C {v:1}; pair(x,x); }",
        "fn pair(var x:C, y:C) {} fn f() { let x = new C {v:1}; pair(x,x); }",
        "fn pair(var x:C, take y:C) {} fn f() { let x = new C {v:1}; pair(x,x); }",
        "fn pair(var x:C, n:int32) {} fn f() { let x = new C {v:1}; pair(x,x.v); }",
        "fn get(var x:C) -> int32 { return x.v; } fn pair(var x:C, n:int32) {} fn f() { let x = new C {v:1}; pair(x,get(x)); }",
    ] {
        rejects("E_VAR_EXCLUSIVE", input);
    }
    rejects("E_VAR_OWNER",
        "fn pair(y:C, var x:C) {} fn f() { let x = new C {v:1}; pair(x,x); }");
    rejects("E_MOVE_USE",
        "fn pair(take y:C, var x:C) {} fn f() { let x = new C {v:1}; pair(x,x); }");
    check(&format!("{DECL} fn f() {{ let x = new C {{v:1}}; let y = new C {{v:2}}; pair(x.v,x,y); }} fn pair(n:int32, var a:C, var b:C) {{ a.v = b.v+n; }}")).unwrap();
}

#[test]
fn the_borrowed_handle_cannot_be_materialized_or_forwarded() {
    for input in [
        "fn f(var x:C) -> C { return x; }",
        "fn f(var x:C) { let alias = x; }",
        "fn f(var x:C) { let erased:any = x; }",
        "fn f(var x:C) { let cells = [x]; }",
        "var g = new C {v:1}; fn f(var x:C) { g = x; }",
        "fn f(var x:C) { let retained = Arc.New(x); }",
        "fn helper(x:C) {} fn f(var x:C) { helper(x); }",
        "fn f(var x:C) { bump(x); }",
        "fn helper(take x:C) {} fn f(var x:C) { helper(x); }",
        "extern fn publish(x:any); fn f(var x:C) { publish(x); }",
    ] {
        rejects("E_BORROW_ESCAPE", input);
    }
    rejects("E_TASK_CAPTURE_UNSAFE",
        "fn background(x:C) {} fn f(var x:C) { Task.Launch(background, x); }");
    check(&format!("{DECL} fn copy(var x:C) -> int32 {{ return x.v; }}")).unwrap();
}

#[test]
fn unsupported_targets_are_closed() {
    for input in [
        "extern fn m(var x:C);",
        "fn m<T>(var x:C) {}",
        "async fn m(var x:C) {}",
        "fn main(var x:C) {}",
        "class Owner { fn m(var x:C) {} }",
        "interface I { fn m(var x:C); }",
        "@Extension pub fn M(var x:C) {}",
        "class Nested { c:C; } fn m(var x:Nested) {}",
        "struct Record { v:int32; } fn m(var x:Record) {}",
        "fn m(var x:int32) {}",
    ] {
        rejects("E_VAR_SIGNATURE", input);
    }
    for input in [
        "fn f() { let callback = bump; }",
        "fn f() { Task.Launch(bump, new C {v:1}); }",
        "fn f() { Task.LaunchScoped(bump, new C {v:1}); }",
        "fn f() { Task.LaunchFallible(bump, new C {v:1}); }",
        "fn f() { let x = new C {v:1}; Task.Launch(bump(x)); }",
        "fn f() { let x = new C {v:1}; Task.LaunchWith(Cancel.Token(), bump(x)); }",
        "fn f() { let cells = [new C {v:1}]; cells.Map(bump); }",
        "let init = bump(new C {v:1});",
    ] {
        rejects("E_VAR_TARGET", input);
    }
    let ds = check(&format!("{DECL} fn f() {{ let x = new C {{v:1}}; wang func bump(x); }}"))
        .unwrap_err();
    assert!(ds.iter().any(|d| d.message.contains("spawn cannot call a function with var parameters")), "{ds:?}");
}

#[test]
fn checked_imports_preserve_caller_handle_and_host_cannot_invoke_them() {
    let project = build_sources("main.wang", &[
        ("main.wang".into(), r#"import "side.wang" as s; fn main() {
            let c = new s.Cell {v: 20}; s.Bump(c); s.Bump(c); Io.Println(c.v);
        }"#.into()),
        ("side.wang".into(), "pub class Cell { v:int32; } pub fn Bump(var x:Cell) { x.v += 11; }".into()),
    ]).unwrap();
    assert!(wang_core::ownership::check(&project).is_empty());
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "42\n");
    let ds = vm.run_function(1, "Bump", Vec::new()).unwrap_err();
    assert!(ds[0].message.contains("host or indirect calls cannot invoke a function with var parameters"));
}

#[test]
fn vm_does_not_drop_the_caller_handle_after_the_mutating_call() {
    struct HeapProbe;
    impl Host for HeapProbe {
        fn print(&mut self, _: &str) {}
        fn eprint(&mut self, _: &str) {}
        fn now_ms(&mut self) -> i64 { wang_core::value::heap_live_count() as i64 }
    }
    let project = check(&format!("{DECL} {}", r#"
        fn main() {
            let before = Time.NowMs();
            {
                let x = new C {v:1};
                bump(x);
                AssertEq(Time.NowMs(),before+1);
                bump(x);
                AssertEq(x.v,3);
            }
            AssertEq(Time.NowMs(),before);
        }
    "#)).unwrap();
    let mut vm = Vm::new(HeapProbe);
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
}

#[test]
fn shared_editor_rename_and_formatter_parse_the_original_source() {
    use std::path::Path;
    use wang_core::{editor::Index, formatter::{format_source, validate_syntax}};
    let source = "class C { v:int32; }\nfn bump(var cell:C, take:int32) {\ncell.v += take;\n}\n";
    let index = Index::new(source).unwrap();
    let decl = source.find("cell:C").unwrap();
    let used = source.find("cell.v").unwrap();
    assert_eq!(index.query(decl, Some("item")).unwrap().offsets, vec![decl, used]);
    validate_syntax(Path::new("main.wang"), source).unwrap();
    let format = format_source(source);
    assert!(format.changed);
    assert!(format.text.contains("fn bump(var cell:C, take:int32) {\n    cell.v += take;"));
    assert!(!format_source(&format.text).changed);
    check(&format.text).unwrap();
}
