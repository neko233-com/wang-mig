//! `Result<string, int32>` 载荷门禁：当前 checked inline Result 只承认标量载荷，
//! string/bytes 句柄载荷在检查期以 E_RESULT_PAYLOAD 拒绝。native(AOT) 标量寄存器
//! 载体无法承载堆句柄；该门禁是本轮确认的剩余缺口（见交付说明的阻塞点与最小设计）。

use wang_core::driver::build_sources;

#[test]
fn string_payload_result_is_rejected_at_check_time() {
    let source = r#"
fn main() {
    let r: Result<string, int32> = Result.Error(1);
    Assert(!Result.IsOk(r));
}
"#;
    let Err(errors) = build_sources("main.wang", &[("main.wang".into(), source.into())]) else {
        panic!("Result<string, int32> must be rejected by the checker");
    };
    assert!(!errors.is_empty());
    assert!(
        errors[0].message.contains("Result requires bool or a signed/unsigned"),
        "{:?}",
        errors
    );
}
