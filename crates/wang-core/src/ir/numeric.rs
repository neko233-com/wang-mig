//! Shared numeric decisions for the VM, folder, and native guards.
use crate::ast::BinOp;
use crate::types::{FloatTy, Type};
use crate::value::Value;

/// Materialize a contextually typed integer literal in the shared f64 carrier.
/// Near a binary32 midpoint, first converting the integer to f64 can erase the
/// deciding low bit. Widen only *after* rounding to the checked width.
pub fn integer_literal_as_float(value: i64, width: FloatTy) -> f64 {
    match width {
        FloatTy::F32 => f64::from(value as f32),
        FloatTy::F64 => value as f64,
    }
}

/// The operand family of a checked explicit cast to binary32. It is fixed
/// before a surrounding binary64 context can replace the expression type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Float32Cast {
    Signed,
    Unsigned,
    Floating,
}

impl Float32Cast {
    pub(crate) fn lower(from: &Type, to: &Type) -> Option<Self> {
        if *to != Type::Float(FloatTy::F32) {
            return None;
        }
        match from {
            Type::Int(_) | Type::LitInt(_) => Some(Self::Signed),
            Type::UInt(_) => Some(Self::Unsigned),
            Type::Float(_) | Type::LitFloat(_) => Some(Self::Floating),
            _ => None,
        }
    }

    pub(crate) fn evaluate(self, value: &Value) -> Option<f64> {
        let rounded = match (self, value) {
            (Self::Signed, Value::Int(n)) => *n as f32,
            (Self::Unsigned, Value::UInt(n)) => *n as f32,
            (Self::Floating, Value::Float(n)) => *n as f32,
            _ => return None,
        };
        // Preserve the existing F64 scalar carrier, but only after rounding.
        Some(f64::from(rounded))
    }
}

/// A checked scalar operator whose result is rounded in binary32 before it
/// enters the existing binary64 value carrier.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Float32Arithmetic {
    Add,
    Sub,
    Mul,
    Div,
}

impl Float32Arithmetic {
    pub(crate) fn for_operator(op: BinOp) -> Option<Self> {
        Some(match op {
            BinOp::Add => Self::Add,
            BinOp::Sub => Self::Sub,
            BinOp::Mul => Self::Mul,
            BinOp::Div => Self::Div,
            _ => return None,
        })
    }

    pub(crate) fn opcode(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Sub => "sub",
            Self::Mul => "mul",
            Self::Div => "div",
        }
    }

    pub(crate) fn evaluate(self, left: f64, right: f64) -> f64 {
        let (a, b) = (left as f32, right as f32);
        let rounded = match self {
            Self::Add => a + b,
            Self::Sub => a - b,
            Self::Mul => a * b,
            Self::Div => a / b,
        };
        f64::from(rounded)
    }
}

/// Signed integer -> binary64 conversion used by the AST, register IR and WBC.
/// Large integers may round according to IEEE binary64 round-to-nearest-even.
pub fn signed_integer_to_f64(value: i64) -> f64 {
    value as f64
}

/// Unsigned integer -> binary64 conversion.
pub fn unsigned_integer_to_f64(value: u64) -> f64 {
    value as f64
}

/// binary64 -> the shared signed i64 carrier.
///
/// This intentionally preserves the current scalar language behavior: NaN
/// becomes zero and out-of-range finite values saturate to i64 min/max. The
/// target integer width is applied afterwards by the caller's `wrap`.
/// A future checked-cast mode must change this one oracle plus its spec.
pub fn f64_to_signed_integer_carrier(value: f64) -> i64 {
    value as i64
}

/// binary64 -> the shared unsigned u64 bit carrier.
///
/// NaN becomes zero and negative/out-of-range values saturate according to
/// Rust's float-to-unsigned cast. Narrow target widths wrap afterwards.
pub fn f64_to_unsigned_integer_carrier(value: f64) -> u64 {
    value as u64
}

/// Both bit patterns fit without alteration in every fixed integer width.
pub const fn boolean_integer_bits(value: bool) -> i64 {
    value as i64
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NumericTrap {
    ZeroDivisor,
    UnorderedComparison,
    InvalidFma32Carrier,
}

impl NumericTrap {
    pub const fn message(self) -> &'static str {
        match self {
            Self::ZeroDivisor => "division by zero",
            Self::UnorderedComparison => "cannot compare NaN",
            Self::InvalidFma32Carrier => "invalid checked binary32 Fma32 carrier",
        }
    }

    /// Stable shared diagnostic code, identical for the VM and the AOT/native
    /// trap path.
    pub const fn diagnostic_code(self) -> &'static str {
        match self {
            Self::ZeroDivisor => crate::trap::DIV_ZERO,
            Self::UnorderedComparison => crate::trap::NAN_ORDER,
            Self::InvalidFma32Carrier => crate::trap::FMA32_CARRIER,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DivisionResult {
    Quotient,
    Remainder,
}

/// Values use a sign- or zero-extended i64 carrier. The checked result
/// width is applied by the caller after executing the operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Division {
    pub result: DivisionResult,
    pub unsigned: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DivisorRepair {
    pub dividend: i64,
    pub divisor: i64,
    pub replacement: i64,
}

impl Division {
    pub fn lower(op: BinOp, unsigned: bool) -> Option<Self> {
        let result = match op {
            BinOp::Div => DivisionResult::Quotient,
            BinOp::Mod => DivisionResult::Remainder,
            _ => return None,
        };
        Some(Self { result, unsigned })
    }

    pub const fn zero_trap(self) -> NumericTrap {
        NumericTrap::ZeroDivisor
    }

    /// MIN / +1 and MIN % +1 give the Wang results for MIN and -1.
    pub fn repair(self) -> Option<DivisorRepair> {
        (!self.unsigned).then_some(DivisorRepair {
            dividend: i64::MIN,
            divisor: -1,
            replacement: 1,
        })
    }

    pub fn evaluate(self, left: i64, mut right: i64) -> Result<i64, NumericTrap> {
        if right == 0 {
            return Err(self.zero_trap());
        }
        if let Some(repair) = self.repair() {
            if left == repair.dividend && right == repair.divisor {
                right = repair.replacement;
            }
        }
        Ok(match (self.result, self.unsigned) {
            (DivisionResult::Quotient, true) => ((left as u64) / (right as u64)) as i64,
            (DivisionResult::Remainder, true) => ((left as u64) % (right as u64)) as i64,
            (DivisionResult::Quotient, false) => left / right,
            (DivisionResult::Remainder, false) => left % right,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FloatRelation {
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
}

impl FloatRelation {
    pub fn lower(op: BinOp) -> Option<Self> {
        Some(match op {
            BinOp::Eq => Self::Equal,
            BinOp::Ne => Self::NotEqual,
            BinOp::Lt => Self::Less,
            BinOp::Le => Self::LessEqual,
            BinOp::Gt => Self::Greater,
            BinOp::Ge => Self::GreaterEqual,
            _ => return None,
        })
    }

    pub const fn unordered_trap(self) -> Option<NumericTrap> {
        match self {
            Self::Equal | Self::NotEqual => None,
            Self::Less | Self::LessEqual | Self::Greater | Self::GreaterEqual => {
                Some(NumericTrap::UnorderedComparison)
            }
        }
    }

    pub fn evaluate(self, left: f64, right: f64) -> Result<bool, NumericTrap> {
        if let Some(trap) = self.unordered_trap() {
            if left.is_nan() || right.is_nan() {
                return Err(trap);
            }
        }
        Ok(match self {
            Self::Equal => left == right,
            Self::NotEqual => left != right,
            Self::Less => left < right,
            Self::LessEqual => left <= right,
            Self::Greater => left > right,
            Self::GreaterEqual => left >= right,
        })
    }
}

/// Canonical numeric binary64 encoding shared with native bitcast lowering.
pub const F32_MAGNITUDE_BITS: u32 = 0x7fff_ffff;
pub const F32_INFINITY_BITS: u32 = 0x7f80_0000;
pub const F32_QUIET_NAN_BITS: u32 = 0x7fc0_0000;

/// Canonical binary32 NaN for explicit arithmetic results, not raw copies.
pub const fn canonical_f32_bits(bits: u32) -> u32 {
    if (bits & F32_MAGNITUDE_BITS) > F32_INFINITY_BITS {
        F32_QUIET_NAN_BITS
    } else {
        bits
    }
}

pub const F64_MAGNITUDE_BITS: u64 = 0x7fff_ffff_ffff_ffff;
pub const F64_INFINITY_BITS: u64 = 0x7ff0_0000_0000_0000;
pub const F64_QUIET_NAN_BITS: u64 = 0x7ff8_0000_0000_0000;

pub const fn canonical_f64_bits(bits: u64) -> u64 {
    if (bits & F64_MAGNITUDE_BITS) > F64_INFINITY_BITS {
        F64_QUIET_NAN_BITS
    } else {
        bits
    }
}

/// Rust's binary64 remainder is the VM oracle. Normalize only NaN payloads
/// so native and VM agree when the resulting bits are observed.
pub fn float_remainder(dividend: f64, divisor: f64) -> f64 {
    f64::from_bits(canonical_f64_bits((dividend % divisor).to_bits()))
}


/// Deterministic part of checked binary64 Math.Pow: IEEE special operands,
/// the real domain of negative finite bases, and every integral exponent of
/// an exact power of two. Other finite inputs retain the backend's pow.
pub struct DyadicFloat64Pow;

impl DyadicFloat64Pow {
    pub const FRACTION_WIDTH: i64 = 52;
    pub const FRACTION_MASK: u64 = F64_MAGNITUDE_BITS ^ F64_INFINITY_BITS;
    pub const SIGN_BIT: u64 = !F64_MAGNITUDE_BITS;
    pub const BIAS: i64 = 1023;
    pub const SPECIAL_EXP_FIELD: i64 = (F64_INFINITY_BITS >> Self::FRACTION_WIDTH) as i64;
    pub const ONE_BITS: u64 = (Self::BIAS as u64) << Self::FRACTION_WIDTH;
    pub const MIN_NONZERO_POWER_BITS: u64 = Self::ONE_BITS;
    // 2048 exceeds the magnitude of every finite nonzero result exponent.
    pub const MAX_PRODUCT_POWER_BITS: u64 = ((Self::BIAS + 11) as u64) << Self::FRACTION_WIDTH;
    pub const MAX_NONZERO_POWER_BITS: u64 = Self::MAX_PRODUCT_POWER_BITS;
    // At and above 2^53 every representable finite binary64 integer is even.
    pub const FIRST_EVEN_ONLY_POWER_BITS: u64 = ((Self::BIAS + 53) as u64) << Self::FRACTION_WIDTH;
    pub const IMPLICIT_BIT: u64 = 1 << Self::FRACTION_WIDTH;
    pub const POWER_SHIFT_BASE: i64 = Self::BIAS + Self::FRACTION_WIDTH;
    pub const MIN_NORMAL_EXP: i64 = 1 - Self::BIAS;
    pub const MAX_NORMAL_EXP: i64 = Self::BIAS;
    pub const MIN_SUBNORMAL_EXP: i64 = Self::MIN_NORMAL_EXP - Self::FRACTION_WIDTH;

    /// If the power is integral, return its parity and a signed exponent only
    /// when small enough to multiply by a binary64 base exponent.
    fn integer_power(bits: u64) -> Option<(bool, Option<i64>)> {
        let magnitude = bits & F64_MAGNITUDE_BITS;
        if magnitude == 0 {
            return Some((false, Some(0)));
        }
        if !(Self::ONE_BITS..F64_INFINITY_BITS).contains(&magnitude) {
            return None;
        }
        if magnitude >= Self::FIRST_EVEN_ONLY_POWER_BITS {
            return Some((false, None));
        }
        // The guard admits unbiased exponents 0..52, so the shift is 0..52.
        let shift = Self::POWER_SHIFT_BASE - (magnitude >> Self::FRACTION_WIDTH) as i64;
        let significand = Self::IMPLICIT_BIT | (magnitude & Self::FRACTION_MASK);
        let whole = significand >> shift;
        if (whole << shift) != significand {
            return None;
        }
        let bounded = (magnitude <= Self::MAX_PRODUCT_POWER_BITS).then(|| {
            if bits & Self::SIGN_BIT != 0 {
                -(whole as i64)
            } else {
                whole as i64
            }
        });
        Some((whole & 1 != 0, bounded))
    }

    /// Encode 2^exponent without FP arithmetic, rounding exactly half a
    /// minimum subnormal to even (zero) and saturating distant exponents.
    fn encode_exponent(exponent: i64) -> u64 {
        if exponent > Self::MAX_NORMAL_EXP {
            F64_INFINITY_BITS
        } else if exponent >= Self::MIN_NORMAL_EXP {
            ((exponent + Self::BIAS) as u64) << Self::FRACTION_WIDTH
        } else if exponent >= Self::MIN_SUBNORMAL_EXP {
            1_u64 << (exponent - Self::MIN_SUBNORMAL_EXP)
        } else {
            0
        }
    }

    pub fn evaluate(base: f64, power: f64) -> Option<f64> {
        Self::evaluate_bits(base.to_bits(), power.to_bits()).map(f64::from_bits)
    }

    fn evaluate_bits(base: u64, power: u64) -> Option<u64> {
        let magnitude = base & F64_MAGNITUDE_BITS;
        let power_magnitude = power & F64_MAGNITUDE_BITS;
        let negative_power = power & Self::SIGN_BIT != 0;
        if power_magnitude == 0 || base == Self::ONE_BITS {
            return Some(Self::ONE_BITS);
        }
        if magnitude > F64_INFINITY_BITS || power_magnitude > F64_INFINITY_BITS {
            return Some(F64_QUIET_NAN_BITS);
        }
        if power_magnitude == F64_INFINITY_BITS {
            return Some(if magnitude == Self::ONE_BITS {
                Self::ONE_BITS
            } else if (magnitude > Self::ONE_BITS) ^ negative_power {
                F64_INFINITY_BITS
            } else {
                0
            });
        }

        let integral = Self::integer_power(power);
        let sign = if integral.is_some_and(|(odd, _)| odd) {
            base & Self::SIGN_BIT
        } else {
            0
        };
        if magnitude == 0 || magnitude == F64_INFINITY_BITS {
            let infinity = (magnitude == F64_INFINITY_BITS) ^ negative_power;
            return Some(sign | if infinity { F64_INFINITY_BITS } else { 0 });
        }
        if integral.is_none() && base & Self::SIGN_BIT != 0 {
            return Some(F64_QUIET_NAN_BITS);
        }
        let (_, bounded) = integral?;
        let field = (magnitude >> Self::FRACTION_WIDTH) as i64;
        let fraction = magnitude & Self::FRACTION_MASK;
        let base_exponent = if field == 0 && fraction.is_power_of_two() {
            Self::MIN_SUBNORMAL_EXP + i64::from(fraction.trailing_zeros())
        } else if field != 0 && fraction == 0 {
            field - Self::BIAS
        } else {
            return None;
        };
        let exponent = match bounded {
            // At most 1074 * 2048; larger powers are never converted.
            Some(n) => base_exponent * n,
            None if base_exponent == 0 => 0,
            None if (base_exponent > 0) ^ negative_power => Self::MAX_NORMAL_EXP + 1,
            None => Self::MIN_SUBNORMAL_EXP - 1,
        };
        Some(sign | Self::encode_exponent(exponent))
    }
}

#[cfg(test)]
mod pow_tests {
    use super::{DyadicFloat64Pow as Pow, F64_QUIET_NAN_BITS};

    #[test]
    fn checked_dynamic_pow_exact_binary64_domain() {
        let tiny = f64::from_bits(1);
        let min_normal = f64::from_bits(1_u64 << 52);
        let sign = Pow::SIGN_BIT;
        let infinity = f64::INFINITY.to_bits();
        let one = 1.0_f64.to_bits();
        let table = [
            (-2.0, f64::INFINITY, infinity),
            (-2.0, f64::NEG_INFINITY, 0),
            (-0.5, f64::INFINITY, 0),
            (-0.5, f64::NEG_INFINITY, infinity),
            (-1.0, f64::INFINITY, one),
            (f64::NEG_INFINITY, 0.5, infinity),
            (f64::NEG_INFINITY, -0.5, 0),
            (f64::NEG_INFINITY, 3.0, sign | infinity),
            (-0.0, -3.0, sign | infinity),
            (-0.0, 2.0, 0),
            (-0.0, 3.0, sign),
            (f64::NAN, -0.0, one),
            (1.0, f64::NAN, one),
            (-2.0, f64::NAN, F64_QUIET_NAN_BITS),
            (-2.0, 0.5, F64_QUIET_NAN_BITS),
            (tiny, 1.0, 1),
            (-tiny, 1.0, sign | 1),
            (-tiny, -1.0, sign | infinity),
            (min_normal, 1.0, 1_u64 << 52),
            (-0.5, 1073.0, sign | 2),
            (-0.5, 1074.0, 1),
            (-0.5, 1075.0, sign),
            (-2.0, 2049.0, sign | infinity),
            (-2.0, 9_007_199_254_740_991.0, sign | infinity),
            (-0.5, 9_007_199_254_740_992.0, 0),
            (-1.0, 9_007_199_254_740_991.0, (-1.0_f64).to_bits()),
            (-1.0, f64::MAX, one),
        ];
        for (base, exponent, bits) in table {
            assert_eq!(
                Pow::evaluate(base, exponent).map(f64::to_bits),
                Some(bits),
                "{base:?}^{exponent:?}",
            );
        }
        assert_eq!(Pow::evaluate(3.0, 2.0), None);
        assert_eq!(Pow::evaluate(-3.0, 3.0), None);
        assert_eq!(Pow::evaluate(2.0, 0.5), None);
        assert_eq!(Pow::evaluate(f64::from_bits(3), 2.0), None);
    }
}
