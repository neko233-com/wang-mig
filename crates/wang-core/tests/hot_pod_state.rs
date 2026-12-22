#![cfg(not(target_arch = "wasm32"))]

use std::sync::Arc;

use wang_core::{
    driver::{build_hosted_sources, build_sources, HostedSources},
    interp::LoadFailure,
    BufferHost, Value, Vm,
};

fn checked(source: &str) -> HostedSources {
    build_hosted_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap()
}

#[test]
fn direct_flat_pod_hot_state_keeps_exact_bits_and_rejects_a_reordered_layout() {
    let first = r#"
        struct Position { x: int32; y: int32; }
        hot var state: Position = new Position { x: 7, y: 31 };
        fn main() { Io.Println("first"); Io.Println(state.x); Io.Println(state.y); }
    "#;
    let ordinary = build_sources("main.wang", &[("main.wang".into(), first.into())]).unwrap_err();
    assert!(ordinary
        .iter()
        .any(|d| d.message == "globals cannot contain a value struct"));
    for refused in [
        first.replace("hot var", "var"),
        first.replace("hot var", "pub hot var"),
        first.replace("state: Position =", "state ="),
    ] {
        let errors =
            build_hosted_sources("main.wang", &[("main.wang".into(), refused)]).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|d| d.message == "globals cannot contain a value struct"),
            "{errors:?}"
        );
    }
    for extra in [
        "fn worker() {} fn attempt() { wang func worker(); }",
        "fn worker() {} fn attempt() { let token = Task.Launch(worker); }",
        "fn attempt(handle: Task) -> bool { return handle.Join(); }",
        "async fn attempt() {}",
    ] {
        let source = format!("{first}\n{extra}");
        let errors =
            build_hosted_sources("main.wang", &[("main.wang".into(), source)]).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|d| d.code.as_deref() == Some("E_HOSTED_SOURCE_TASK")),
            "{errors:?}"
        );
    }

    let original = build_sources(
        "main.wang",
        &[(
            "main.wang".into(),
            "struct Position { x: int32; } var state: int32 = 7; fn main() {}".into(),
        )],
    )
    .unwrap();
    let mut altered = (*original).clone();
    altered.globals.get_mut("m0::state").unwrap().ty =
        wang_core::Type::Struct("m0::Position".into());
    let altered = Arc::new(altered);
    assert!(!altered.is_hosted_source_only());
    let mut untouched = Vm::new(BufferHost::new());
    let denied = untouched.load(altered.clone(), false).unwrap_err();
    assert_eq!(denied[0].code.as_deref(), Some("E_HOSTED_SOURCE_ADMISSION"));
    assert!(untouched.project().is_none() && untouched.globals().is_empty());

    let next = first
        .replace("x: 7, y: 31", "x: 87, y: 99")
        .replace("first", "next");
    let incompatible = next
        .replace("x: int32; y: int32;", "y: int32; x: int32;")
        .replace("fn main()", "fn bad(n: int32) -> int32 { return 1 / n; } var must_not_start: int32 = bad(0); fn main()")
        .replace("next", "bad");
    let first = checked(first);
    let next = checked(&next);
    let incompatible = checked(&incompatible);
    let mut vm = Vm::new(BufferHost::new());
    vm.load_hosted_sources(first, false).unwrap();
    assert_eq!(
        vm.project()
            .unwrap()
            .value_layout("m0::Position")
            .unwrap()
            .size,
        8
    );
    let escaped = vm.project().unwrap().clone();
    assert!(escaped.is_hosted_source_only());
    let mut outsider = Vm::new(BufferHost::new());
    let denied = outsider.load(escaped.clone(), false).unwrap_err();
    assert_eq!(denied[0].code.as_deref(), Some("E_HOSTED_SOURCE_ADMISSION"));
    let denial = outsider.load_for_embedding(escaped.clone()).unwrap_err();
    let LoadFailure::Preflight(diags) = denial else {
        panic!("outside load reached initialization")
    };
    assert_eq!(diags[0].code.as_deref(), Some("E_HOSTED_SOURCE_ADMISSION"));
    assert!(outsider.project().is_none() && outsider.globals().is_empty());
    vm.run().unwrap();
    assert_eq!(vm.host().take_out(), "first\n7\n31\n");

    vm.load_hosted_sources(next, true).unwrap();
    let installed_next = vm.project().unwrap().clone();
    vm.run().unwrap();
    assert_eq!(vm.host().take_out(), "next\n7\n31\n");
    let Value::Record(saved) = vm.globals()["m0::state"] else {
        panic!("missing direct POD carrier")
    };
    assert_eq!(saved, [7, 31, 0, 0]);

    let errors = vm.load_hosted_sources(incompatible, true).unwrap_err();
    assert!(
        errors.iter().any(|d| {
            d.code.as_deref() == Some("E_HOT_SCHEMA_INCOMPATIBLE")
                && d.message.contains("`state`")
                && d.message.contains("flat POD")
        }),
        "{errors:?}"
    );
    assert_eq!(vm.reload_count, 1);
    assert!(Arc::ptr_eq(vm.project().unwrap(), &installed_next));
    assert!(matches!(vm.globals()["m0::state"], Value::Record(bits) if bits == saved));
    vm.run().unwrap();
    assert_eq!(vm.host().take_out(), "next\n7\n31\n");
}

#[test]
fn one_level_nested_hosted_hot_pod_preserves_exact_bits() {
    let first = r#"
        struct XY { x: float32; y: float32; }
        struct Transform { xy: XY; frame: int32; }
        hot var state: Transform = new Transform { xy: new XY { x: -0.0, y: 31.0 }, frame: 7 };
        fn main() {
            if (state.xy.y == 31.0) {
                Io.Println(state.frame);
            }
        }
    "#;
    let ordinary = build_sources("main.wang", &[("main.wang".into(), first.into())]).unwrap_err();
    assert!(ordinary.iter().any(|d| d.message == "globals cannot contain a value struct"));

    let next = first.replace("x: -0.0, y: 31.0", "x: 0.0, y: 99.0")
        .replace("frame: 7", "frame: 25")
        .replace("Io.Println(state.frame);", "Io.Println(state.frame + 10);");
    assert_ne!(next, first);
    let incompatible = next.replace("XY", "OtherXY")
        .replace("fn main()", "fn bad(n: int32) -> int32 { return 1 / n; } var must_not_start: int32 = bad(0); fn main()");
    let first = checked(first);
    let next = checked(&next);
    let incompatible = checked(&incompatible);
    let expected = [0x8000_0000, 31.0f32.to_bits(), 7, 0];

    let mut vm = Vm::new(BufferHost::new());
    vm.load_hosted_sources(first, false).unwrap();
    assert!(matches!(vm.globals()["m0::state"], Value::Record(bits) if bits == expected));
    vm.run().unwrap();
    assert_eq!(vm.host().take_out(), "7\n");

    vm.load_hosted_sources(next, true).unwrap();
    let installed = vm.project().unwrap().clone();
    assert!(matches!(vm.globals()["m0::state"], Value::Record(bits) if bits == expected));
    vm.run().unwrap();
    assert_eq!(vm.host().take_out(), "17\n");

    let errors = vm.load_hosted_sources(incompatible, true).unwrap_err();
    assert!(errors.iter().any(|d| d.code.as_deref() == Some("E_HOT_SCHEMA_INCOMPATIBLE")
        && d.message.contains("`state`")), "{errors:?}");
    assert!(vm.host().take_out().is_empty());
    assert_eq!(vm.reload_count, 1);
    assert!(Arc::ptr_eq(vm.project().unwrap(), &installed));
    assert!(matches!(vm.globals()["m0::state"], Value::Record(bits) if bits == expected));
    vm.run().unwrap();
    assert_eq!(vm.host().take_out(), "17\n");
}
