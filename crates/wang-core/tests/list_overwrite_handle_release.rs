//! List element overwrite must release the replaced strong handle.
//!
//! A `List<Option<Rc<A>>>` slot owns an optional strong reference. Replacing
//! the slot through `List.Set` or a direct index assignment drops the outgoing
//! owner: the replaced control block loses one strong count while the incoming
//! handle gains one. The core VM drops the replaced `Value` on slot assignment;
//! this regression pins that contract (method Set path and index-assignment
//! path).

use wang_core::driver::build_sources;
use wang_core::{BufferHost, Vm};

const SOURCE: &str = "
class A { n: int32; }

@Test
fn probe_set_release() {
    let a = Rc.New(new A { n: 7 });
    let wa = a.Downgrade();
    let b = Rc.New(new A { n: 8 });
    let wb = b.Downgrade();
    let list: List<Option<Rc<A>>> = List.New();
    list.Push(wa.Upgrade());
    AssertEq(wa.StrongCount(), 2);
    list.Set(0, wb.Upgrade());
    AssertEq(wa.StrongCount(), 1);
    AssertEq(wb.StrongCount(), 2);
    let back = match (list.Get(0)) {
        Option.Some(x) => x.Get().n,
        Option.None() => -1,
    };
    AssertEq(back, 8);
}

@Test
fn probe_index_assignment_release() {
    let a = Rc.New(new A { n: 5 });
    let wa = a.Downgrade();
    let b = Rc.New(new A { n: 6 });
    let wb = b.Downgrade();
    let list: List<Option<Rc<A>>> = List.New();
    list.Push(wa.Upgrade());
    AssertEq(wa.StrongCount(), 2);
    list[0] = wb.Upgrade();
    AssertEq(wa.StrongCount(), 1);
    AssertEq(wb.StrongCount(), 2);
}

fn main() {
    probe_set_release();
    probe_index_assignment_release();
    Io.Println(\"list release ok\");
}
";

#[test]
fn overwritten_list_slot_releases_old_strong_handle() {
    let project = build_sources("main.wang", &[("main.wang".into(), SOURCE.into())])
        .expect("list release source must check");
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "list release ok\n");
}
