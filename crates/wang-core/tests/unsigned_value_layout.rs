use std::sync::Arc;
use wang_core::{
    driver::build_sources,
    ir::{executable_body, packed_record_init, ConstructorPlan, FixedFieldIndex, Statement},
    types::{IntTy, UIntTy},
    BufferHost, CheckedProject, Diagnostic, Span, Type, Value, Vm,
};

const PROGRAM: &str = include_str!("../../../tests/CheckedUint32ValueWords.test.wang");

fn check(src: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), src.into())])
}

fn reject(src: &str, code: &str, needle: Option<&str>) {
    let errors = match check(src) { Ok(_) => panic!("unexpectedly accepted: {src}"), Err(e) => e };
    let expected = needle.map(|token| {
        let start = src.rfind(token).unwrap();
        Span::new(start, start + token.len())
    });
    assert!(
        errors.iter().any(|d| {
            d.code.as_deref() == Some(code) && d.span.is_some()
                && (expected.is_none() || d.span == expected)
        }),
        "{src}: expected {code} at {expected:?}, got {errors:?}"
    );
}

#[test]
fn logical_offsets_include_parent_and_child_alignment_not_the_register_size() {
    let p = check(PROGRAM).unwrap();
    let layout = |name: &str| p.value_layout(&format!("m0::{name}")).unwrap();
    let shape = |name: &str| {
        let row = layout(name);
        let fields = row.fields.iter().map(|f| (f.offset, f.size, f.align)).collect::<Vec<_>>();
        (row.size, row.align, fields)
    };
    assert_eq!(shape("Vector3"), (12, 4, vec![(0, 4, 4), (4, 4, 4), (8, 4, 4)]));
    assert_eq!(shape("MaskRow"), (12, 4, vec![(0, 4, 4), (4, 8, 4)]));
    assert_eq!(layout("MaskRow").fields[1].type_id, "fixed-array<uint32,2>");
    assert_eq!(shape("Packet"), (16, 4, vec![(0, 4, 4), (4, 12, 4)]));
    assert_eq!(shape("Counter"), (8, 8, vec![(0, 8, 8)]));
    assert_eq!(shape("Header"), (16, 8, vec![(0, 4, 4), (8, 8, 8)]));
    assert_eq!(shape("Stamp"), (16, 8, vec![(0, 8, 8), (8, 4, 4)]));
    assert_eq!(shape("Frame"), (16, 8, vec![(0, 8, 4), (8, 8, 8)]));
    assert_eq!(layout("Header").fields[1].nested_layout_hash, Some(layout("Counter").fingerprint()));
    assert_eq!(layout("Counter").fields[0].type_id, "uint64");
    let f = &p.functions["m0::replace_row"];
    let body = executable_body(&p, f).unwrap().unwrap();
    let Statement::Bind { init, .. } = &body.instructions[0].op else { panic!("rows") };
    let rows = packed_record_init(&p, init).unwrap().unwrap().layout;
    assert_eq!((rows.rows(), rows.stride(), rows.bytes(), rows.align()), (2, 12, 24, 4));
}

#[test]
fn unsignedness_changes_child_and_parent_fingerprints_without_changing_old_shapes() {
    let old = check("struct Sample { id: int32; x: float32; count: int32; scale: float32; } fn main() {}").unwrap();
    assert_eq!(old.value_layout("m0::Sample").unwrap().fingerprint(),
        "sha256:22cec7e5d790179f9055bd2516a22867a96f530063cc801343518fd5dae8fb08");
    let child = |word: &str| {
        let p = check(&format!(
            "struct Row {{ bits: [{word}; 2]; }} struct Frame {{ row: Row; n: uint64; }} fn main() {{}}"
        )).unwrap();
        let r = p.value_layout("m0::Frame").unwrap();
        assert_eq!((r.size, r.align, r.fields[1].offset), (16, 8, 8));
        (r.fields[0].nested_layout_hash.clone().unwrap(), r.fingerprint())
    };
    let a = child("int32");
    let b = child("uint32");
    assert_ne!(a.0, b.0);
    assert_ne!(a.1, b.1);
}

#[test]
fn execution_preserves_unsigned_high_bits_zero_padding_and_declared_order() {
    let program = check(PROGRAM).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(program, false).unwrap();
    let arg = Value::UInt(0x8000_0000_8123_4567);
    let header = vm.run_function(0, "header", vec![arg.clone()]).unwrap();
    assert!(matches!(header, Value::Record([0x8000_0000, 0, 0x8123_4567, 0x8000_0000])));
    let stamp = vm.run_function(0, "stamp", vec![arg]).unwrap();
    assert!(matches!(stamp, Value::Record([0x8123_4567, 0x8000_0000, u32::MAX, 0])));
    let position = vm.run_function(0, "position", vec![]).unwrap();
    assert!(matches!(position, Value::Record([0x3f80_0000, 0x4000_0000, 0x4040_0000, 0])));
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), concat!(
        "1234\n2147483648\n0\n4294967295\n-2147483648\n255\n65535\n0\n4294967295\n",
        "9223372039021348199\n9223372039021348199\n18446744073709551615\n4294967295\n",
    ));
}

#[test]
fn checked_operands_and_constant_lane_identity_cannot_be_replaced_by_equal_width() {
    let mut p = check(
        "struct R { x: uint32; ids: [uint32; 2]; }
         fn make() -> R { return new R { x: 2147483648, ids: [0, 4294967295] }; }
         fn last(r: R) -> uint32 { return r.ids[1]; } fn main() {}",
    ).unwrap();
    let returned = |key: &str| -> wang_core::ast::Expr {
        let body = executable_body(&p, &p.functions[key]).unwrap().unwrap();
        let Statement::Return(Some(expr)) = &body.instructions[0].op else { panic!("return") };
        expr.clone()
    };
    let make = returned("m0::make");
    let last = returned("m0::last");
    let (field, lane) = {
        let plan = ConstructorPlan::lower(&p, &make).unwrap();
        let mut operands = plan.initializers();
        let x = operands.next().unwrap().unwrap();
        let ids = operands.next().unwrap().unwrap();
        let (slot, item) = ids.fixed_elements().unwrap().unwrap().nth(1).unwrap();
        assert_eq!(slot.words(), 2..3);
        assert_eq!(p.types[x.expression.id as usize], Type::UInt(UIntTy::U32));
        assert_eq!(p.types[item.id as usize], Type::UInt(UIntTy::U32));
        (x.expression.id as usize, item.id as usize)
    };
    let p = Arc::get_mut(&mut p).unwrap();
    for id in [field, lane] {
        p.types[id] = Type::Int(IntTy::I32);
        let plan = ConstructorPlan::lower(p, &make).unwrap();
        assert!(plan.initializers().any(|item| item.is_err()));
        p.types[id] = Type::UInt(UIntTy::U32);
    }
    let index = FixedFieldIndex::lower(p, &last).unwrap().unwrap();
    assert_eq!(index.slot.words(), 2..3);
    p.resolutions[last.id as usize] = wang_core::checker::Res::FixedFieldIndex { lane: 0 };
    assert!(FixedFieldIndex::lower(p, &last).is_err());
}

#[test]
fn signed_sources_width_changes_and_nonliteral_lanes_are_not_implicit() {
    reject(
        include_str!("../../../tests/fixtures/value-uint32/negative.wang.txt"),
        "E_VALUE_UNSIGNED_INIT", Some("-1"),
    );
    reject(
        include_str!("../../../tests/fixtures/value-uint32/wide.wang.txt"),
        "E_VALUE_UNSIGNED_INIT", Some("wider"),
    );
    for (kind, value) in [("uint32", "4294967296"), ("uint32", "signed"), ("uint64", "signed"), ("uint64", "-1")] {
        reject(&format!(
            "struct R {{ x: {kind}; }} fn main() {{ let signed: int32 = 3; let r = new R {{ x: {value} }}; }}"
        ), "E_VALUE_UNSIGNED_INIT", Some(value));
    }
    for index in ["lane", "2", "-1", "lane + 1"] {
        reject(&format!(
            "struct R {{ x: [uint32; 2]; }} fn read(r: R, lane: int) -> uint32 {{ return r.x[{index}]; }} fn main() {{}}"
        ), "E_FIXED_ARRAY_INDEX", Some(index));
    }
}

#[test]
fn record_limit_is_four_words_and_eight_aligned_packed_places_are_supported() {
    reject(include_str!("../../../tests/fixtures/value-uint32/limit.wang.txt"), "E_VALUE_LAYOUT", None);
    reject(include_str!("../../../tests/fixtures/value-uint32/padded-overflow.wang.txt"), "E_VALUE_LAYOUT", None);
    let input = include_str!("../../../tests/fixtures/value-uint32/aligned-rows.wang.txt");
    wang_core::driver::build_sources("main.wang", &[("main.wang".into(), input.into())])
        .expect("checked eight-byte layout can be used as a packed place");
    let ok = check("struct One { x: [uint64; 1]; } fn main() {}").unwrap();
    let one = ok.value_layout("m0::One").unwrap();
    assert_eq!((one.size, one.align, one.fields[0].offset), (8, 8, 0));
    reject("struct Bad { x: [uint64; 3]; } fn main() {}", "E_VALUE_LAYOUT", None);
    reject(
        "struct S { x: uint64; tag: uint32; } struct T { s: S; y: uint32; } fn main() {}",
        "E_VALUE_LAYOUT", None,
    );
}

#[test]
fn unproved_ownership_or_call_boundaries_do_not_accept_aligned_records() {
    let base = "struct S { x: uint64; }";
    reject(&format!("{base} fn f(var x: S) {{}} fn main() {{}}"), "E_VAR_SIGNATURE", None);
    reject(&format!("{base} fn f(take x: S) {{}} fn main() {{}}"), "E_TAKE_SIGNATURE", None);
    reject("class C { n: uint32; } struct R { x: uint64; owner: C; } fn main() {}", "E_VALUE_LAYOUT", None);
    reject("struct R { x: uint64; owner: Rc<int>; } fn main() {}", "E_VALUE_LAYOUT", None);
    reject(&format!("{base} async fn f() {{ let s = new S {{ x: 2 }}; }} fn main() {{}}"), "E_VALUE_LAYOUT", None);
    for tail in [
        r#"extern "example.dll" { fn take_record(s: S); } fn main() {}"#,
        "fn main(value: S) {}",
        "fn erase(value: S) -> any { return value; } fn main() {}",
    ] {
        let errors = check(&format!("{base} {tail}")).unwrap_err();
        assert!(errors.iter().any(|d| d.message.contains("value struct")), "{errors:?}");
    }
}
