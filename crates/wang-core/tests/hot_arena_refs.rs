use std::{rc::Rc, sync::Arc};
use wang_core::{driver::build_sources, BufferHost, CheckedProject, Value, Vm};

const LIVE: &str = r#"
hot var frame = Arena.Begin();
hot var slot: ArenaRef<int64> = frame.Alloc(41 as int64);
fn expire() { frame.End(); }
fn main() { Io.Println(slot.Get()); }
"#;

const CHECK_MARKER: &str = r#"
fn candidate_effect() -> int64 { Io.Println("must not execute"); return 1; }
let marker: int64 = candidate_effect();
"#;

fn checked(source: &str) -> Arc<CheckedProject> {
    build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap()
}

fn reject(
    vm: &mut Vm<BufferHost>, next: Arc<CheckedProject>, installed: &Arc<CheckedProject>,
    why: &str,
) {
    let fail = vm.load(next, true).unwrap_err();
    assert_eq!(fail[0].code.as_deref(), Some("E_HOT_SCHEMA_INCOMPATIBLE"), "{fail:?}");
    assert!(fail[0].message.contains(why), "{fail:?}");
    assert!(Arc::ptr_eq(vm.project().unwrap(), installed));
    assert_eq!(vm.reload_count, 0);
    assert!(vm.host().take_out().is_empty());
}

#[test]
fn typed_slot_cannot_change_contract_or_lose_original_owner() {
    let old = checked(LIVE);
    let mut vm = Vm::new(BufferHost::new());
    vm.load(old.clone(), false).unwrap();
    for (candidate, why) in [
        (LIVE.replace("ArenaRef<int64>", "ArenaRef<string>")
            .replace("41 as int64", "\"replacement\""),
            "incompatible hot arena slot type"),
        (LIVE.replace("hot var frame", "let frame"), "requires its original direct hot Arena owner"),
    ] {
        reject(&mut vm, checked(&format!("{CHECK_MARKER}\n{candidate}")), &old, why);
        vm.run().unwrap();
        assert_eq!(vm.host().take_out(), "41\n");
    }
}

#[test]
fn exact_live_slot_survives_failed_initializer_and_keeps_frame_identity() {
    let old = checked(LIVE);
    let mut vm = Vm::new(BufferHost::new());
    vm.load(old.clone(), false).unwrap();
    let Value::Arena(owner) = &vm.globals()["m0::frame"] else { panic!("expected arena") };
    let owner = Rc::downgrade(owner);
    let Value::ArenaRef(slot) = &vm.globals()["m0::slot"] else { panic!("expected slot") };
    let slot = Rc::downgrade(slot);

    let bad = checked(&format!(r#"
fn reject_init() -> int64 {{ Panic("candidate failed"); return 0; }}
let failed: int64 = reject_init();
{LIVE}
"#));
    let errors = vm.load(bad, true).unwrap_err();
    assert!(errors[0].message.contains("candidate failed"), "{errors:?}");
    assert!(Arc::ptr_eq(vm.project().unwrap(), &old));
    assert_eq!(vm.reload_count, 0);
    assert!(vm.host().take_out().is_empty());
    assert!(matches!(&vm.globals()["m0::frame"], Value::Arena(v) if owner.as_ptr() == Rc::as_ptr(v)));
    assert!(matches!(&vm.globals()["m0::slot"], Value::ArenaRef(v) if slot.as_ptr() == Rc::as_ptr(v)));

    let next = checked(&LIVE.replace("41 as int64", "99 as int64"));
    vm.load(next.clone(), true).unwrap();
    assert!(Arc::ptr_eq(vm.project().unwrap(), &next));
    assert!(matches!(&vm.globals()["m0::frame"], Value::Arena(v) if owner.as_ptr() == Rc::as_ptr(v)));
    assert!(matches!(&vm.globals()["m0::slot"], Value::ArenaRef(v) if slot.as_ptr() == Rc::as_ptr(v)));
    assert_eq!(vm.reload_count, 1);
    vm.run().unwrap();
    assert_eq!(vm.host().take_out(), "41\n");
}

#[test]
fn busy_live_frame_is_retryable_but_ended_or_wrong_scalar_slot_is_not() {
    let old = checked(LIVE);
    let mut vm = Vm::new(BufferHost::new());
    vm.load(old.clone(), false).unwrap();
    let Value::Arena(frame) = vm.globals()["m0::frame"].clone() else { panic!("expected arena") };
    {
        let _held = frame.borrow_mut();
        reject(&mut vm, checked(LIVE), &old, "hot state is busy");
    }
    vm.load(checked(LIVE), true).unwrap();
    assert_eq!(vm.reload_count, 1);
    vm.run().unwrap();
    assert_eq!(vm.host().take_out(), "41\n");

    let mut vm = Vm::new(BufferHost::new());
    vm.load(old.clone(), false).unwrap();
    vm.run_function(0, "expire", vec![]).unwrap();
    reject(&mut vm, checked(LIVE), &old, "original frame already ended");

    let broken = LIVE.replace("41 as int64", "\"not an int\"");
    let errors = build_sources("main.wang", &[("main.wang".into(), broken)])
        .err()
        .expect("typed hot arena slot rejects a mismatched payload before execution");
    assert!(errors.iter().any(|error| error.message.contains("type mismatch")
        && error.message.contains("arenaref")), "{errors:?}");
}
