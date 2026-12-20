use wang_core::{
    driver::build_sources,
    ir::{executable_body, ResultSuccess, Statement},
    types::{InlineFamily, InlineSum, InlineVariant, SumCarrier, SumPayload, SumWidth},
    value::InlineSumValue,
    BufferHost, Value, Vm,
};

#[test]
fn split_result_preserves_canonical_payload_words_and_an_independent_tag() {
    let layout = InlineSum::Result(
        SumPayload::Unsigned(SumWidth::W64),
        SumPayload::Signed(SumWidth::W32),
    );
    assert_eq!(layout.carrier(), SumCarrier::SplitU64);
    assert!(std::mem::size_of::<InlineSumValue>() <= 16);
    #[cfg(target_pointer_width = "64")]
    assert_eq!(std::mem::size_of::<InlineSumValue>(), 16);
    let err_zero = InlineSumValue::new(layout, InlineVariant::Err, Some(&Value::Int(0))).unwrap();
    assert_eq!(err_zero.split_words(), Some((0, 1)));
    for bits in [0, u64::from(u32::MAX), 1u64 << 63, u64::MAX] {
        let ok = InlineSumValue::new(layout, InlineVariant::Ok, Some(&Value::UInt(bits))).unwrap();
        assert_eq!(ok.split_words(), Some((bits, 0)));
        assert_ne!(ok, err_zero);
        assert!(matches!(ok.payload(), Some(Value::UInt(value)) if value == bits));
    }
    for code in [i32::MIN, -1, 0, i32::MAX] {
        let err = InlineSumValue::new(
            layout,
            InlineVariant::Err,
            Some(&Value::Int(i64::from(code))),
        )
        .unwrap();
        assert_eq!(err.split_words(), Some((u64::from(code as u32), 1)));
        assert!(matches!(err.payload(), Some(Value::Int(value)) if value == i64::from(code)));
    }

    let packed = InlineFamily::Result.default_layout();
    let legacy_err =
        InlineSumValue::new(packed, InlineVariant::Err, Some(&Value::Int(-1))).unwrap();
    assert_eq!(legacy_err.bits(), (1u64 << 32) | u64::from(u32::MAX));
    assert!(legacy_err.split_words().is_none());
}

#[test]
fn wide_result_rejects_unsupported_payloads_and_escape_contexts() {
    for (source, code) in [
        ("fn f(x:Result<uint64,float32>) {}", "E_RESULT_PAYLOAD"),
        ("fn f(x:Result<memview,int32>) {}", "E_RESULT_PAYLOAD"),
        ("fn f(x:Result<float64,uint64>) {}", "E_RESULT_PAYLOAD"),
        ("fn f(x:Result<uint64,int32>)->any { return x; }", "E_RESULT_CONTEXT"),
        ("let g:Result<uint64,int32> = Result.Ok(0);", "E_RESULT_CONTEXT"),
        ("class R { value: Result<uint64,int32>; }", "E_RESULT_CONTEXT"),
        ("fn f(x:[Result<uint64,int32>]) {}", "E_RESULT_CONTEXT"),
        ("extern fn f(x:Result<uint64,int32>);", "E_RESULT_CONTEXT"),
        ("async fn f()->Result<uint64,int32> { return Result.Ok(0); }", "E_RESULT_CONTEXT"),
        (
            "fn f(x:Result<uint64,int32>) -> Result<uint32,int32> { return Result.Ok(Result.Try(x)); }",
            "E_RESULT_PROPAGATION_SUCCESS_TYPE",
        ),
        (
            "fn f(x:Result<uint64,int32>) -> Result<uint32,uint32> { let value = Result.Try(x); return Result.Ok(0); }",
            "E_RESULT_PROPAGATION_ERROR_TYPE",
        ),
        (
            "fn f(x:Result<uint64,int32>) -> Result<uint64,int32> { let value:uint32 = Result.Try(x); return Result.Ok(0); }",
            "E_RESULT_PROPAGATION_BINDING",
        ),
        (
            "fn f(x:Result<uint64,int32>) -> uint64 { return match (x) { Result.Ok(y) => y }; }",
            "E_MATCH_MISSING",
        ),
        (
            "fn f(x:Result<uint64,int32>, e:int32)->int32 { return match (x) { Result.Ok(_) => 0, Result.Error(e) => e }; }",
            "E_RESULT_PATTERN_SHADOW",
        ),
    ] {
        let errors = build_sources("main.wang", &[("main.wang".into(), source.into())]).expect_err(source);
        assert!(errors.iter().any(|d| d.code.as_deref() == Some(code)), "{source}: {errors:?}");
    }
    let negative = "fn f()->Result<uint64,int32> { return Result.Ok(-1); }";
    let errors = build_sources("main.wang", &[("main.wang".into(), negative.into())]).unwrap_err();
    assert!(
        errors.iter().any(|d| d.message.contains("does not fit")),
        "{errors:?}"
    );
}

#[test]
fn source_vm_uses_the_same_checked_plan_to_propagate_into_the_split_carrier() {
    let project = build_sources(
        "main.wang",
        &[
            (
                "main.wang".into(),
                include_str!("../../../tests/F2WideResult.test.wang").into(),
            ),
            (
                "fixtures/f2-wide-result/Bridge.wang".into(),
                include_str!("../../../tests/fixtures/f2-wide-result/Bridge.wang").into(),
            ),
        ],
    )
    .unwrap();
    let body = executable_body(&project, &project.functions["m0::widen"])
        .unwrap()
        .unwrap();
    let Statement::PropagateResult {
        success: ResultSuccess::ReturnOk,
        plan,
        ..
    } = &body.instructions[0].op
    else {
        panic!("expected the existing Result.Try plan")
    };
    assert_eq!(
        plan.input().carrier(),
        SumCarrier::Packed {
            tag_mask: 1u64 << 32
        }
    );
    assert_eq!(plan.output().carrier(), SumCarrier::SplitU64);

    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    vm.run().unwrap();
    assert_eq!(vm.host().take_out(), "full width Result passed\n");
}

#[test]
fn binary32_result_preserves_the_existing_packed_carrier_and_typed_propagation() {
    use wang_core::types::{FloatTy, IntTy, Type};

    let layout = InlineSum::from_result_types(&Type::Float(FloatTy::F32), &Type::Int(IntTy::I32))
        .expect("one ordinary binary32 Result shape");
    assert!(layout.is_float32_result());
    assert!(!layout.is_bool_int_result());
    assert!(SumPayload::from_type(&Type::Float(FloatTy::F32)).is_none());
    assert_eq!(layout.carrier(), SumCarrier::Packed { tag_mask: 1u64 << 32 });
    let minus_zero = InlineSumValue::new(layout, InlineVariant::Ok, Some(&Value::Float(-0.0))).unwrap();
    assert_eq!(minus_zero.bits(), 0x8000_0000);
    assert!(matches!(minus_zero.payload(), Some(Value::Float(value)) if value.to_bits() == (-0.0f64).to_bits()));
    let zero_err = InlineSumValue::new(layout, InlineVariant::Err, Some(&Value::Int(0))).unwrap();
    assert_eq!(zero_err.bits(), 1u64 << 32);
    assert_eq!(zero_err.variant(), InlineVariant::Err);
    let minimum = InlineSumValue::new(layout, InlineVariant::Err, Some(&Value::Int(i64::from(i32::MIN)))).unwrap();
    assert_eq!(minimum.bits(), (1u64 << 32) | 0x8000_0000);
    assert!(matches!(minimum.payload(), Some(Value::Int(value)) if value == i64::from(i32::MIN)));

    let text = "fn score(x:Result<float32,int32>) -> Result<float32,int32> { let result = Result.Try(x); return Result.Ok(result); }";
    let project = build_sources("main.wang", &[("main.wang".into(), text.into())]).expect("checked synchronous score");
    let body = executable_body(&project, &project.functions["m0::score"]).unwrap().unwrap();
    let Statement::PropagateResult { success: ResultSuccess::Bind(_), plan, .. } = &body.instructions[0].op
    else { panic!("expected the shared checked Result edge") };
    assert_eq!(plan.input(), layout);
    assert_eq!(plan.output(), layout);
    assert_eq!(plan.success().ty(), Type::Float(FloatTy::F32));
    assert_eq!(plan.error().ty(), Type::Int(IntTy::I32));
}

#[test]
fn binary32_result_does_not_admit_other_payloads_or_ownership_authority() {
    for (text, code) in [
        ("fn f(x:Result<float64,int32>) {}", "E_RESULT_PAYLOAD"),
        ("fn f(x:Result<float32,uint32>) {}", "E_RESULT_PAYLOAD"),
        ("fn f(x:Result<int32,float32>) {}", "E_RESULT_PAYLOAD"),
        ("fn f(x:Result<float32,int32>)->any { return x; }", "E_RESULT_CONTEXT"),
        ("class R { value: Result<float32,int32>; }", "E_RESULT_CONTEXT"),
        ("extern fn f(x:Result<float32,int32>);", "E_RESULT_CONTEXT"),
        ("async fn f()->Result<float32,int32> { return Result.Ok(0.0); }", "E_RESULT_CONTEXT"),
        (
            "fn f(x:Result<float32,int32>)->Result<uint32,uint32> { let y = Result.Try(x); return Result.Ok(0); }",
            "E_RESULT_PROPAGATION_ERROR_TYPE",
        ),
        (
            "fn inspect(p:Arc<int64>)->Result<float32,int32> { return Result.Error(3); } fn f(p:Arc<int64>)->Result<float32,int32> { let value = Result.Try(inspect(p.Clone())); return Result.Ok(value); }",
            "E_RESULT_TEMP_BORROW",
        ),
    ] {
        let issues = build_sources("main.wang", &[("main.wang".into(), text.into())]).expect_err(text);
        assert!(issues.iter().any(|d| d.code.as_deref() == Some(code)), "{text}: {issues:?}");
    }
}
