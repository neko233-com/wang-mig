use std::sync::Arc;
use wang_core::{driver::build_sources, BufferHost, CheckedProject, Diagnostic, Vm};

const READ: &str = "fn scan(w: memview) -> int32 { return w.Len(); }";

fn checked(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

fn rejects(source: &str, code: &str) {
    let errors = checked(source).expect_err(source);
    assert!(
        errors
            .iter()
            .any(|error| error.code.as_deref() == Some(code)),
        "{source}: expected {code}, got {errors:?}",
    );
}

#[test]
fn read_window_live_vm_and_existing_raw_view_coexist() {
    let project = checked(include_str!("../../../tests/F2ScopedWindow.test.wang")).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "read window passed\n");
}

#[test]
fn owner_aliasing_is_rejected_on_any_reachable_path() {
    let cases = [
        "fn f() { let owner = b\"abc\"; let alias = owner; Bytes.WithReadWindow(owner,0,1,scan); }",
        "fn f(flag: bool) { let owner = b\"abc\"; if (flag) { let alias = owner; } Bytes.WithReadWindow(owner,0,1,scan); }",
        "fn f() { let owner = b\"abc\"; let view = owner.View(); Bytes.WithReadWindow(owner,0,1,scan); }",
        "fn f() { let owner = b\"abc\"; let boxed: any = owner; Bytes.WithReadWindow(owner,0,1,scan); }",
        "fn f(owner: byte[]) { Bytes.WithReadWindow(owner,0,1,scan); }",
        "fn escape(owner: byte[]) -> int64 { return 0; } fn f() { let owner = b\"abc\"; Bytes.WithReadWindow(owner,escape(owner),1,scan); }",
    ];
    for case in cases {
        rejects(&format!("{READ} {case}"), "E_READ_WINDOW_OWNER");
    }
}

#[test]
fn reader_must_not_store_return_write_spawn_or_delegate_the_window() {
    let cases = [
        "fn scan(w: memview) -> int32 { w.Set(0,9); return 0; }",
        "fn scan(w: memview) -> int32 { w[0] = 9; return 0; }",
        "fn scan(w: memview) -> int32 { let alias = w; return alias.Get(0); }",
        "let stored_backing = b\"a\"; var stored:memview = stored_backing.View(); fn scan(w: memview) -> int32 { stored = w; return 0; }",
        "fn delegate(w:memview) -> int32 { return w.Get(0); } fn scan(w:memview) -> int32 { return delegate(w); }",
        "fn worker(w:memview) {} fn scan(w:memview) -> int32 { wang func worker(w); return 0; }",
        "var x:int32=0; fn scan(w:memview) -> int32 { return x; }",
        "fn scan(w:memview) -> int32 { return w.Sub(0,1).Get(0); }",
    ];
    let caller = "fn main() { let data = b\"abc\"; Bytes.WithReadWindow(data,0,1,scan); }";
    for reader in cases {
        rejects(&format!("{reader} {caller}"), "E_READ_WINDOW_READER");
    }
    rejects(
        &format!("fn scan(w:memview) -> memview {{ return w; }} {caller}"),
        "E_READ_WINDOW",
    );
    rejects(
        &format!("{READ} fn f() {{ let data = b\"a\"; let value = scan; Bytes.WithReadWindow(data, 0, 1, value); }}"),
        "E_READ_WINDOW",
    );
    rejects(
        &format!("{READ} let owner=b\"a\"; fn f() {{ Bytes.WithReadWindow(owner,0,1,scan); }}"),
        "E_READ_WINDOW",
    );
}

#[test]
fn scoped_window_checks_range_before_reader_and_requires_bytes_capability() {
    let source = format!("{READ} fn main() {{ let owner=b\"abcd\"; Io.Println(Bytes.WithReadWindow(owner,-1,4,scan)); }}");
    let project = checked(&source).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project.clone(), false).unwrap();
    let issue = vm.run().unwrap_err();
    assert!(issue
        .iter()
        .any(|d| d.message.contains("read window range out of bounds")));
    assert!(vm.host().take_out().is_empty());
    vm.set_allowed_modules(Some(&Default::default()));
    let issue = vm.load(project, false).unwrap_err();
    assert!(issue.iter().any(|d| d.message.contains("Bytes")));
}
