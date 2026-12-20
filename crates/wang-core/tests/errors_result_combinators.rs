//! Result 组合子内置契约的 VM 正反例。
//!
//! `Result.IsOk` / `Result.IsErr` / `Result.UnwrapOr` / `Result.ErrorOr`
//! 在 VM 上判别 inline Result 变体并取出标量载荷；非 Result 操作数或
//!  arity 错误必须在检查期拒绝。native(AOT) 对拍见
//! `tests/ErrorsResultCombinatorApi.test.wang`。
use wang_core::driver::build_sources;
use wang_core::{BufferHost, Vm};

const POSITIVE: &str = r#"
fn ok() -> Result<int32, int16> { return Result.Ok(42); }
fn bad() -> Result<int32, int16> { return Result.Error(-7); }

fn main() {
    let a = ok();
    Assert(Result.IsOk(a));
    Assert(!Result.IsErr(a));
    AssertEq(Result.UnwrapOr(a, 0), 42);
    AssertEq(Result.ErrorOr(a, -1), -1);

    let b = bad();
    Assert(!Result.IsOk(b));
    Assert(Result.IsErr(b));
    AssertEq(Result.UnwrapOr(b, 0), 0);
    AssertEq(Result.ErrorOr(b, -1), -7);
}
"#;

#[test]
fn combinators_select_ok_payload_and_fallback_on_vm() {
    let checked = build_sources("main.wang", &[("main.wang".into(), POSITIVE.into())])
        .expect("combinators sample must check");
    let mut vm = Vm::new(BufferHost::new());
    vm.load(checked, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
}

#[test]
fn non_result_operand_is_rejected_at_check_time() {
    let source = "fn main() { let x = Result.IsOk(5); }";
    let Err(errors) = build_sources("main.wang", &[("main.wang".into(), source.into())]) else {
        panic!("non-Result operand should be rejected");
    };
    assert!(!errors.is_empty());
    assert!(errors[0].message.contains("Result"), "{:?}", errors[0]);
}

#[test]
fn arity_mismatch_is_rejected_at_check_time() {
    let source = r#"
fn ok() -> Result<int32, int16> { return Result.Ok(1); }
fn main() { let x = Result.UnwrapOr(ok()); }
"#;
    let Err(errors) = build_sources("main.wang", &[("main.wang".into(), source.into())]) else {
        panic!("arity mismatch should be rejected");
    };
    assert!(!errors.is_empty());
    assert!(errors[0].message.contains("two arguments"), "{:?}", errors[0]);
}
