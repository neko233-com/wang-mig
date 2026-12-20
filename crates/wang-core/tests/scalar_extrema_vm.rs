//! Scalar float64 extrema (`Math.Min` / `Math.Max`) VM gold vectors.
//!
//! The Win64 PE side is pinned by `crates/wang-cli/tests/math_extrema.rs`; this
//! file protects the hosted VM oracle on every supported backend. Rule: a NaN
//! operand yields the other numeric operand in either order; two NaNs canonicalize
//! to the positive quiet NaN. Mixed-sign zeros: min keeps `-0`, max keeps `+0`.
//! This is the minNum/maxNum policy, distinct from the propagating-NaN rule of
//! `Simd.MinFloat32` / `Simd.MaxFloat32`.

use wang_core::{driver::build_sources, BufferHost, Value, Vm};

const QNAN: u64 = 0x7ff8_0000_0000_0000;
const NEG_ZERO: u64 = 0x8000_0000_0000_0000;
const TWELVE: u64 = 0x4028_0000_0000_0000;

fn checked() -> Vm<BufferHost> {
    let source = r#"
let nan = Math.Float64FromBits(0x7ff8_0000_0000_0000);
let mz = Math.Float64FromBits(0x8000_0000_0000_0000);
let min_nan_12 = Math.Min(nan, 12.0);
let min_12_nan = Math.Min(12.0, nan);
let max_nan_12 = Math.Max(nan, 12.0);
let max_12_nan = Math.Max(12.0, nan);
let min_nan_nan = Math.Min(nan, nan);
let max_nan_nan = Math.Max(nan, nan);
let min_mz_nan = Math.Min(mz, nan);
let min_pz_mz = Math.Min(0.0, mz);
let max_pz_mz = Math.Max(0.0, mz);
fn main() {}
"#;
    let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    vm
}

fn bits(vm: &Vm<BufferHost>, name: &str) -> u64 {
    let Value::Float(value) = vm.globals()[name] else {
        panic!("expected a float payload for {name}");
    };
    value.to_bits()
}

#[test]
fn nan_yields_the_numeric_operand_in_both_orders() {
    let vm = checked();
    assert_eq!(bits(&vm, "m0::min_nan_12"), TWELVE);
    assert_eq!(bits(&vm, "m0::min_12_nan"), TWELVE);
    assert_eq!(bits(&vm, "m0::max_nan_12"), TWELVE);
    assert_eq!(bits(&vm, "m0::max_12_nan"), TWELVE);
    // NaN bypass keeps the numeric operand's zero sign.
    assert_eq!(bits(&vm, "m0::min_mz_nan"), NEG_ZERO);
}

#[test]
fn two_nans_canonicalize_to_positive_quiet_nan() {
    let vm = checked();
    assert_eq!(bits(&vm, "m0::min_nan_nan"), QNAN);
    assert_eq!(bits(&vm, "m0::max_nan_nan"), QNAN);
}

#[test]
fn mixed_and_signed_zero_ties_are_pinned() {
    let vm = checked();
    assert_eq!(bits(&vm, "m0::min_pz_mz"), NEG_ZERO);
    assert_eq!(bits(&vm, "m0::max_pz_mz"), 0);
}
