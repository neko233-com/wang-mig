//! numbers / errors 契约拒绝门：AOT 编译前由检查器拒绝不合法收窄、移位形状与
//! 不受支持的 Result 上下文。接受侧金向量在 `tests/Numbers*.test.wang` 与
//! `tests/Errors*.test.wang` 中经 VM 与 native 双端执行。
use std::sync::Arc;

use wang_core::driver::build_sources;
use wang_core::{CheckedProject, Diagnostic};

fn checked(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

fn rejects_code(source: &str, code: &str) {
    let issues = checked(source).expect_err(source);
    assert!(
        issues.iter().any(|d| d.code.as_deref() == Some(code)),
        "{source}: {issues:?}"
    );
}

fn rejects_message(source: &str, excerpt: &str) {
    let issues = checked(source).expect_err(source);
    assert!(
        issues.iter().any(|d| d.message.contains(excerpt)),
        "{source}: {issues:?}"
    );
}

fn assert_located(d: &Diagnostic, source: &str) {
    let span = d.span.expect("rejected diagnostic keeps a source span");
    assert!(span.start < span.end, "span must be non-empty: {span:?}");
    assert!(
        span.end as usize <= source.len(),
        "span ends outside the source text"
    );
    let file = d.file.as_ref().expect("rejected diagnostic keeps a source file");
    let (line, column) = file.line_col(span.start);
    assert!(line >= 1 && column >= 1, "line/column must resolve");
    assert!(!d.message.is_empty(), "diagnostic message must not be empty");
}

fn reject_located(source: &str, code: &str) -> Diagnostic {
    let issues = checked(source).expect_err(source);
    let matched = issues
        .iter()
        .find(|d| d.code.as_deref() == Some(code))
        .unwrap_or_else(|| panic!("{source}: missing {code}: {issues:?}"));
    assert_located(matched, source);
    matched.clone()
}

#[test]
fn implicit_lossy_narrowing_is_rejected_at_check_time() {
    // 宽操作数收窄到更窄返回类型。
    rejects_message(
        "fn bad(a: int16, b: int8) -> int8 { return a + b; }",
        "expected `int8`, found `int16`",
    );
    // 有符号/无符号混算不收窄成另一侧。
    rejects_message(
        "fn bad(a: int8, b: uint8) -> int64 { return a + b; }",
        "expected `int64`, found `uint8`",
    );
    // 字面量放不下目标宽度。
    rejects_message(
        "fn bad(a: uint8) -> uint8 { return a + 256; }",
        "does not fit in `uint8`",
    );
}

#[test]
fn explicit_narrowing_cast_is_allowed_but_cross_family_casts_are_rejected() {
    // 显式 `as` 收窄是允许的逃生门：宽整数显式降到窄整数不被拒绝。
    checked("fn f(n: int64) -> int32 { return n as int32; }").unwrap();
    // bool 不能显式转浮点族。
    rejects_message(
        "fn f(b: bool) -> float32 { return b as float32; }",
        "cannot cast `bool` to `float32`",
    );
}

#[test]
fn shift_count_must_be_literal_in_range_and_operand_must_be_integer() {
    rejects_code("fn bad(n: int8) { Math.ShiftLeft(n, 8); }", "E_SHIFT_COUNT");
    rejects_code("fn bad(n: int64) { Math.ShiftRight(n, 64); }", "E_SHIFT_COUNT");
    rejects_code(
        "fn bad(n: int32, index: int32) { Math.ShiftLeft(n, index); }",
        "E_SHIFT_COUNT",
    );
    rejects_code("fn bad(flag: bool) { Math.ShiftLeft(flag, 1); }", "E_SHIFT_TYPE");
}

#[test]
fn removed_result_err_name_is_rejected_constructor_and_pattern() {
    rejects_code("fn f() -> Result<int32, int32> { return Result.Err(0); }", "E_RESULT_ERR_REMOVED");
    rejects_code(
        "fn f(r: Result<int32, int32>) -> int32 { return match(r) { Result.Ok(x) => x, Result.Err(e) => e }; }",
        "E_RESULT_ERR_REMOVED",
    );
}

#[test]
fn result_is_unsupported_in_storage_erasure_extern_async_and_channel() {
    for source in [
        "let global: Result<int32, int32> = Result.Ok(0);",
        "class T { v: Result<int32, int32>; }",
        "fn f() { let packed = [Result.Ok(0)]; }",
        "fn f() { let erased: any = Result.Error(0); }",
        "extern fn f(x: Result<int32, int32>);",
        "async fn f() { let r = Result.Ok(0); }",
        "fn f(v: Channel<Result<int32, int32>>) {}",
    ] {
        rejects_code(source, "E_RESULT_CONTEXT");
    }
}

#[test]
fn rejected_shift_and_result_context_diagnostics_keep_code_span_and_file() {
    let shift = reject_located("fn bad(n: int64) { Math.ShiftRight(n, 64); }", "E_SHIFT_COUNT");
    assert_eq!(shift.severity, wang_core::source::Severity::Error);
    reject_located("fn bad(n: int8) { Math.ShiftLeft(n, 8); }", "E_SHIFT_COUNT");
    reject_located("fn f() { let packed = [Result.Ok(0)]; }", "E_RESULT_CONTEXT");
    reject_located("class T { v: Result<int32, int32>; }", "E_RESULT_CONTEXT");
    let result = reject_located("class T { v: Result<int32, int32>; }", "E_RESULT_CONTEXT");
    assert_eq!(result.severity, wang_core::source::Severity::Error);
}

#[test]
fn simd_ordered_compare_in_fallible_worker_is_rejected() {
    rejects_code(
        "fn worker(out: Channel<int32>) { let a = Simd.Float32x4(1.0, 2.0, 3.0, 4.0); let b = Simd.Float32x4(5.0, 6.0, 7.0, 8.0); Simd.LessFloat32(a, b); } fn launch() { let out: Channel<int32> = Channel.Create(4); Task.LaunchFallible(worker, out); }",
        "E_TASK_FAILURE_UNPROVEN",
    );
}

#[cfg(not(windows))]
#[test]
fn win64_only_simd_reduction_is_structurally_rejected_on_hosted_backend() {
    let build = crate::tests::in_memory_build(
        r#"
fn reduce(v: int32x4) -> int64 { return Simd.SumWideInt32(v); }
fn main() { let v = Simd.Int32x4(1, 2, 3, 4); reduce(v); }
"#,
    );
    let compiler = crate::AotCompiler::new(&build, false, None, Vec::new(), false)
        .expect("checked source must construct a compiler");
    let err = compiler
        .compile()
        .expect_err("Win64-only reduction must not lower on the hosted backend");
    assert!(
        err.contains("requires the ordinary default Win64 backend"),
        "unexpected rejection: {err}"
    );
}

#[cfg(not(windows))]
#[test]
fn win64_only_float32_reduction_is_structurally_rejected_on_hosted_backend() {
    let build = crate::tests::in_memory_build(
        r#"
fn reduce(v: float32x4) -> float32 { return Simd.SumFloat32(v); }
fn main() { let v = Simd.Float32x4(1.0, 2.0, 3.0, 4.0); reduce(v); }
"#,
    );
    let compiler = crate::AotCompiler::new(&build, false, None, Vec::new(), false)
        .expect("checked source must construct a compiler");
    let err = compiler
        .compile()
        .expect_err("Win64-only float32 reduction must not lower on the hosted backend");
    assert!(
        err.contains("requires the ordinary default Win64 backend"),
        "unexpected rejection: {err}"
    );
}

#[cfg(not(windows))]
#[test]
fn win64_only_float32_extreme_is_structurally_rejected_on_hosted_backend() {
    for op in ["Simd.MinFloat32", "Simd.MaxFloat32"] {
        let build = crate::tests::in_memory_build(
            &format!(r#"
fn reduce(v: float32x4) -> float32 {{ return {op}(v); }}
fn main() {{ let v = Simd.Float32x4(1.0, 2.0, 3.0, 4.0); reduce(v); }}
"#),
        );
        let compiler = crate::AotCompiler::new(&build, false, None, Vec::new(), false)
            .expect("checked source must construct a compiler");
        let err = compiler
            .compile()
            .expect_err("Win64-only float32 extreme must not lower on the hosted backend");
        assert!(
            err.contains("requires the ordinary default Win64 backend"),
            "unexpected rejection: {err}"
        );
    }
}

#[cfg(not(windows))]
#[test]
fn win64_only_canonical_float_arithmetic_is_rejected_on_hosted_backend() {
    let build = crate::tests::in_memory_build(
        r#"
fn kernel(a: float32x4, b: float32x4) -> float32x4 {
    return Simd.AddFloat32Canonical(a, b);
}
fn main() {
    let v = Simd.Float32x4(1.0, 2.0, 3.0, 4.0);
    Io.Println(Simd.LaneFloat32(kernel(v, v), 0));
}
"#,
    );
    let compiler = crate::AotCompiler::new(&build, false, None, Vec::new(), false)
        .expect("checked source must construct a compiler");
    let err = compiler
        .compile()
        .expect_err("canonical float math must not lower on the hosted backend");
    assert!(
        err.contains("requires the ordinary default Win64 backend"),
        "unexpected rejection: {err}"
    );
}

#[cfg(not(windows))]
#[test]
fn win64_only_packed_list_is_rejected_on_hosted_backend() {
    let build = crate::tests::in_memory_build(
        r#"
fn exercise() {
    let samples: PackedList<float32> = List.NewPackedFloat32(1);
    Assert(samples.TryPush(1.5));
}
fn main() { exercise(); }
"#,
    );
    let compiler = crate::AotCompiler::new(&build, false, None, Vec::new(), false)
        .expect("checked source must construct a compiler");
    let err = compiler
        .compile()
        .expect_err("packed list must not lower on the hosted backend");
    assert!(
        err.contains("checked synchronous Win64 frame"),
        "unexpected rejection: {err}"
    );
}

#[test]
fn accepted_wrap_and_result_source_still_compiles_to_aot() {
    let build = crate::tests::in_memory_build(
        r#"
fn inner(value: int32) -> Result<int32, int16> {
    if (value < 0) { return Result.Error(-7); }
    return Result.Ok(value * 2);
}

fn outer(input: Result<int32, int16>) -> Result<int32, int16> {
    let passed = Result.Try(input);
    return Result.Ok(passed + 1);
}

fn read_int(result: Result<int32, int16>) -> int32 {
    return match (result) {
        Result.Ok(number) => number,
        Result.Error(code) => code as int32,
    };
}

fn main() {
    let ok = outer(inner(5));
    let err = outer(inner(-3));
    AssertEq(read_int(ok), 11);
    AssertEq(read_int(err), -7);
}
"#,
    );
    let compiler = crate::AotCompiler::new(
        &build,
        false,
        None,
        Vec::new(),
        false,
    )
    .expect("accepted numbers/errors source must build");
    compiler.compile().expect("accepted source must lower to native object");
}
