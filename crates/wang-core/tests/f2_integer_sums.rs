use wang_core::{
    driver::build_sources,
    types::{InlineSum, InlineVariant, SumCarrier, SumPayload, SumWidth::*},
    value::{values_equal, InlineSumValue},
    BufferHost, Value, Vm,
};

#[test]
fn all_integer_sum_pairs_keep_exact_domains_tags_and_legacy_words() {
    use SumPayload::{Bool, Signed, Unsigned};
    let cases = [
        (Bool, Value::Bool(true), 1),
        (Signed(W8), Value::Int(i8::MIN.into()), 1 << 7),
        (Signed(W16), Value::Int(i16::MIN.into()), 1 << 15),
        (Signed(W32), Value::Int(i32::MIN.into()), 1 << 31),
        (Signed(W64), Value::Int(i64::MIN), 1 << 63),
        (Unsigned(W8), Value::UInt(u8::MAX.into()), u8::MAX.into()),
        (Unsigned(W16), Value::UInt(u16::MAX.into()), u16::MAX.into()),
        (Unsigned(W32), Value::UInt(u32::MAX.into()), u32::MAX.into()),
        (Unsigned(W64), Value::UInt(u64::MAX), u64::MAX),
    ];
    let check = |layout: InlineSum, variant, value: &Value, bits: u64, high: bool| {
        let encoded = InlineSumValue::new(layout, variant, Some(value)).unwrap();
        assert_eq!(encoded.variant(), variant);
        assert!(
            values_equal(&encoded.payload().unwrap(), value),
            "{layout} {variant:?}"
        );
        match layout.carrier() {
            SumCarrier::Packed { tag_mask } => {
                assert_eq!(encoded.bits(), bits | if high { tag_mask } else { 0 });
                assert!(encoded.split_words().is_none());
            }
            SumCarrier::SplitU64 => {
                assert_eq!(encoded.split_words(), Some((bits, u64::from(high))))
            }
            SumCarrier::RcNiche => panic!("integer sums must not use a reference carrier"),
            SumCarrier::OwnedResult => panic!("integer sums must not use an owned Result carrier"),
        }
    };
    let carrier_for = |bits| {
        if bits == 64 {
            SumCarrier::SplitU64
        } else {
            SumCarrier::Packed {
                tag_mask: 1u64 << bits,
            }
        }
    };

    for (first, value, bits) in &cases {
        assert_eq!(SumPayload::from_type(&first.ty()), Some(*first));
        let option = InlineSum::Option(*first);
        assert_eq!(option.carrier(), carrier_for(first.bits()));
        let none = InlineSumValue::new(option, InlineVariant::None, None).unwrap();
        assert!(none.payload().is_none());
        assert_eq!(none.bits(), 0);
        check(option, InlineVariant::Some, value, *bits, true);

        for (second, error, err_bits) in &cases {
            let result = InlineSum::from_result_types(&first.ty(), &second.ty()).unwrap();
            assert_eq!(result, InlineSum::Result(*first, *second));
            assert_eq!(
                result.carrier(),
                carrier_for(first.bits().max(second.bits()))
            );
            check(result, InlineVariant::Ok, value, *bits, false);
            check(result, InlineVariant::Err, error, *err_bits, true);
        }
    }
}

#[test]
fn half_width_narrowing_and_private_carrier_escapes_are_not_new_conversions() {
    for (source, code) in [
        ("hot var x: Option<int64> = Option.None();", "E_OPTION_CONTEXT"),
        (
            "fn f<T>(value:T) { let result: Option<int64> = Option.Some(value); }",
            "E_OPTION_CONTEXT",
        ),
        (
            "fn make()->Result<bool,uint64> { return Result.Error(0); } fn f<T>(unused:T) { let result = make(); }",
            "E_RESULT_CONTEXT",
        ),
        ("fn f<T>(value:T) {} fn main() { let r: Result<int64,uint64> = Result.Ok(0); f(r); }", "E_RESULT_CONTEXT"),
        ("fn f(x:[Result<int64,uint64>]) {}", "E_RESULT_CONTEXT"),
        ("extern fn f(x:Result<int64,uint64>);", "E_RESULT_CONTEXT"),
        ("async fn f(x:Result<int64,uint64>) {}", "E_RESULT_CONTEXT"),
        ("fn f(x:Result<bool,int64>)->Result<bool,uint64> { return Result.Ok(Result.Try(x)); }", "E_RESULT_PROPAGATION_ERROR_TYPE"),
        ("fn f(x:Result<int64,uint64>)->Result<int32,uint64> { return Result.Ok(Result.Try(x)); }", "E_RESULT_PROPAGATION_SUCCESS_TYPE"),
        ("fn f(x:Result<int64,float64>) {}", "E_RESULT_PAYLOAD"),
        ("fn f(x:Option<Arc<int64>>) {}", "E_OPTION_PAYLOAD"),
    ] {
        let errors = build_sources("main.wang", &[("main.wang".into(), source.into())]).expect_err(source);
        assert!(errors.iter().any(|d| d.code.as_deref() == Some(code)), "{source}: {errors:?}");
    }
}

#[test]
fn packed_generic_locals_and_concretely_specialized_scalar_inputs_remain_usable() {
    let source = r#"
        fn legacy<T>(unused: T) -> int32 {
            let opt: Option<int32> = Option.Some(7);
            return match (opt) {
                Option.Some(value) => value,
                Option.None() => 0,
            };
        }
        @Specialize
        fn scalar<T>(value: T) -> T { return value; }
        fn main() -> int32 {
            let raw: int64 = -9223372036854775807 - 1;
            let opt: Option<int64> = Option.Some(scalar(raw));
            let value = match (opt) {
                Option.Some(payload) => payload,
                Option.None() => 0,
            };
            AssertEq(raw, value);
            return legacy(false) - 7;
        }
    "#;
    let program = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(program, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
}

#[test]
fn signed_optional_and_full_width_error_propagation_run_in_source_vm() {
    let program = build_sources(
        "main.wang",
        &[
            (
                "main.wang".into(),
                include_str!("../../../tests/F2IntegerSums.test.wang").into(),
            ),
            (
                "fixtures/f2-integer-sums/Bridge.wang".into(),
                include_str!("../../../tests/fixtures/f2-integer-sums/Bridge.wang").into(),
            ),
        ],
    )
    .unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(program, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "fixed integer sums passed\n");
}
