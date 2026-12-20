use std::sync::Arc;
use wang_core::{
    driver::build_sources,
    types::{InlineFamily, InlineSum, InlineVariant, SumPayload, SumWidth},
    value::{values_equal, InlineSumValue, Value},
    BufferHost, CheckedProject, Diagnostic, Vm,
};

fn checked(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

fn rejects(source: &str, code: &str) {
    let errors = match checked(source) { Ok(_) => panic!("unexpectedly accepted: {source}"), Err(e) => e };
    assert!(
        errors
            .iter()
            .any(|error| error.code.as_deref() == Some(code)),
        "{source}: {errors:?}"
    );
}

#[test]
fn all_finite_scalar_payloads_encode_canonical_words() {
    use SumPayload::{Bool, Signed, Unsigned};
    use SumWidth::{W16, W32, W8};
    assert!(std::mem::size_of::<InlineSumValue>() <= 16);
    let cases = [
        (Bool, Value::Bool(false), 0),
        (Bool, Value::Bool(true), 1),
        (Signed(W8), Value::Int(-128), 0x80),
        (Signed(W16), Value::Int(-32768), 0x8000),
        (Signed(W32), Value::Int(i32::MIN.into()), 0x8000_0000),
        (Unsigned(W8), Value::UInt(255), 0xff),
        (Unsigned(W16), Value::UInt(65535), 0xffff),
        (Unsigned(W32), Value::UInt(u32::MAX.into()), 0xffff_ffff),
    ];
    for (codec, input, bits) in cases {
        let shape = InlineSum::Option(codec);
        let none = InlineSumValue::new(shape, InlineVariant::None, None).unwrap();
        let some = InlineSumValue::new(shape, InlineVariant::Some, Some(&input)).unwrap();
        assert_eq!(none.bits(), 0);
        assert!(none.payload().is_none());
        assert_eq!(some.bits(), shape.tag_mask() | bits);
        assert!(values_equal(&some.payload().unwrap(), &input));
        assert_ne!(none, some);
    }
}

#[test]
fn mixed_arms_zero_unused_bits_and_keep_legacy_positions() {
    let mixed = InlineSum::Result(
        SumPayload::Signed(SumWidth::W8),
        SumPayload::Unsigned(SumWidth::W32),
    );
    let ok = InlineSumValue::new(mixed, InlineVariant::Ok, Some(&Value::Int(-128))).unwrap();
    let err = InlineSumValue::new(
        mixed,
        InlineVariant::Err,
        Some(&Value::UInt(u32::MAX.into())),
    )
    .unwrap();
    assert_eq!(ok.bits(), 0x80);
    assert_eq!(err.bits(), (1u64 << 32) | u64::from(u32::MAX));
    assert!(matches!(ok.payload(), Some(Value::Int(-128))));
    assert!(matches!(err.payload(), Some(Value::UInt(4294967295))));
    assert_eq!(InlineFamily::Option.default_layout().tag_mask(), 2);
    assert_eq!(InlineFamily::Result.default_layout().tag_mask(), 1u64 << 32);
    let truth = Value::Bool(true);
    let some = InlineSumValue::new(
        InlineSum::Option(SumPayload::Bool),
        InlineVariant::Some,
        Some(&truth),
    )
    .unwrap();
    let err = InlineSumValue::new(
        InlineSum::Result(SumPayload::Bool, SumPayload::Bool),
        InlineVariant::Err,
        Some(&truth),
    )
    .unwrap();
    assert_eq!(some.bits(), err.bits());
    assert!(!values_equal(
        &Value::InlineSum(some),
        &Value::InlineSum(err)
    ));
}

#[test]
fn scoped_wang_calls_match_using_checked_payload_domains() {
    let project = checked(include_str!("../../../tests/F2ScalarSums.test.wang")).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "scalar sum specialization passed\n");
}

#[test]
fn unsupported_shapes_erasure_aliases_and_shadowed_payloads_are_rejected() {
    for source in [
        "fn f(x:Option< Arc<int64> >) {}",
        "fn f(x:Option<string>) {}",
        "class Alias { value: int32; } fn f(x:Option<Alias>) {}",
        "fn f<T>(x:Option<T>) {}",
    ] {
        rejects(source, "E_OPTION_PAYLOAD");
    }
    rejects("fn f(x:Result<Result<bool,int32>, int32>) {}", "E_RESULT_PAYLOAD");
    rejects(
        "fn f(x:Result<int32, Option<uint8>>) {}",
        "E_RESULT_PAYLOAD",
    );
    rejects("fn f(x: [Option<uint32>]) {}", "E_OPTION_CONTEXT");
    rejects(
        "fn f(x: Result<int8,uint32>) -> any { return x; }",
        "E_RESULT_CONTEXT",
    );
    rejects("class Cell { item: Option<uint64>; }", "E_OPTION_CONTEXT");
    rejects(
        "fn f<T>(x:T) {} fn g(opt:Option<uint32>) { f(opt); }",
        "E_OPTION_CONTEXT",
    );
    rejects(
        "fn f(opt:Option<uint32>) {} fn g() { wang func f(Option.Some(1)); }",
        "E_OPTION_CONTEXT",
    );
    rejects("fn f(x: Option<uint32>, payload:uint32)->uint32 { return match(x) { Option.Some(payload) => payload, Option.None() => 0 }; }", "E_OPTION_PATTERN_SHADOW");
    rejects("fn f(x:Result<int8,uint32>)->uint32 { return match(x) { Result.Error(v) if (v!=0) => v, Result.Ok(_) => 0 }; }", "E_MATCH_MISSING");
    for source in [
        "fn f() -> Option<uint32> { return Option.Some(-1); }",
        "fn f() -> Option<uint32> { return Option.Some(4294967296); }",
        "fn f() -> Option<int32> { return Option.Some(2147483648); }",
        "fn f() -> Result<uint8,int8> { return Result.Error(-129); }",
    ] {
        assert!(checked(source)
            .unwrap_err()
            .iter()
            .any(|error| error.message.contains("does not fit")));
    }
    let bad = "fn f(x:int8) -> Result<int8,uint32> { return Result.Error(x); }";
    assert!(checked(bad)
        .unwrap_err()
        .iter()
        .any(|error| error.message.contains("type mismatch")));
}
