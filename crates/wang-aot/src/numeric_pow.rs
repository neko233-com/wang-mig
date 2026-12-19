//! Exact classification and dyadic construction for checked binary64 Math.Pow.
use crate::{AotCompiler, RuntimeId};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{types, BlockArg, InstBuilder, MemFlagsData, Value};
use cranelift_frontend::FunctionBuilder;
use wang_core::ir::{
    DyadicFloat64Pow as D, F64_INFINITY_BITS, F64_MAGNITUDE_BITS, F64_QUIET_NAN_BITS,
};

struct IntegralPower {
    integral: Value,
    odd: Value,
    bounded: Value,
    signed: Value,
}

fn classify_power(
    builder: &mut FunctionBuilder,
    magnitude: Value,
    negative: Value,
) -> IntegralPower {
    let word = types::I64;
    let zero = builder.ins().iconst(word, 0);
    let one = builder.ins().iconst(word, D::ONE_BITS as i64);
    let width = builder.ins().iconst(word, D::FRACTION_WIDTH);
    let nonzero_min = builder.ins().icmp_imm_u(
        IntCC::UnsignedGreaterThanOrEqual, magnitude, D::ONE_BITS as i64,
    );
    let may_be_odd = builder.ins().icmp_imm_u(
        IntCC::UnsignedLessThan, magnitude, D::FIRST_EVEN_ONLY_POWER_BITS as i64,
    );
    let may_be_fraction = builder.ins().band(nonzero_min, may_be_odd);
    let finite = builder.ins().icmp_imm_u(
        IntCC::UnsignedLessThan, magnitude, F64_INFINITY_BITS as i64,
    );
    let even_by_spacing = builder.ins().icmp_imm_u(
        IntCC::UnsignedGreaterThanOrEqual, magnitude, D::FIRST_EVEN_ONLY_POWER_BITS as i64,
    );
    let large_even = builder.ins().band(even_by_spacing, finite);

    // The decode selects 1.0 on every out-of-domain path. Both dynamic
    // shifts therefore see 0..52, never a machine-masked out-of-range count.
    let decode = builder.ins().select(may_be_fraction, magnitude, one);
    let field = builder.ins().ushr(decode, width);
    let shift_base = builder.ins().iconst(word, D::POWER_SHIFT_BASE);
    let shift = builder.ins().isub(shift_base, field);
    let fraction = builder.ins().band_imm_s(decode, D::FRACTION_MASK as i64);
    let implicit = builder.ins().iconst(word, D::IMPLICIT_BIT as i64);
    let significand = builder.ins().bor(fraction, implicit);
    let whole = builder.ins().ushr(significand, shift);
    let restored = builder.ins().ishl(whole, shift);
    let exact = builder.ins().icmp(IntCC::Equal, restored, significand);
    let small_integer = builder.ins().band(may_be_fraction, exact);
    let zero_power = builder.ins().icmp_imm_s(IntCC::Equal, magnitude, 0);
    let integral = builder.ins().bor(small_integer, large_even);
    let integral = builder.ins().bor(integral, zero_power);
    let parity = builder.ins().band_imm_s(whole, 1);
    let odd = builder.ins().icmp_imm_s(IntCC::NotEqual, parity, 0);
    let odd = builder.ins().band(small_integer, odd);
    let within_product = builder.ins().icmp_imm_u(
        IntCC::UnsignedLessThanOrEqual, magnitude, D::MAX_PRODUCT_POWER_BITS as i64,
    );
    let bounded = builder.ins().band(integral, within_product);
    // Only |n| <= 2048 can reach multiplication, even on speculative paths.
    let bounded_whole = builder.ins().band(bounded, small_integer);
    let n = builder.ins().select(bounded_whole, whole, zero);
    let negated = builder.ins().ineg(n);
    let signed = builder.ins().select(negative, negated, n);
    IntegralPower { integral, odd, bounded, signed }
}

fn encode_exponent(builder: &mut FunctionBuilder, exponent: Value) -> Value {
    let word = types::I64;
    let zero = builder.ins().iconst(word, 0);
    let one = builder.ins().iconst(word, 1);
    let inf = builder.ins().iconst(word, F64_INFINITY_BITS as i64);
    let width = builder.ins().iconst(word, D::FRACTION_WIDTH);
    let under_normal = builder.ins().icmp_imm_s(IntCC::SignedLessThan, exponent, D::MIN_NORMAL_EXP);
    let overflow = builder.ins().icmp_imm_s(IntCC::SignedGreaterThan, exponent, D::MAX_NORMAL_EXP);
    let not_normal = builder.ins().bor(under_normal, overflow);
    let normal = builder.ins().select(not_normal, zero, exponent);
    let field = builder.ins().iadd_imm_s(normal, D::BIAS);
    let normal_bits = builder.ins().ishl(field, width);
    let sub_index = builder.ins().iadd_imm_s(exponent, -D::MIN_SUBNORMAL_EXP);
    let is_sub = builder.ins().icmp_imm_u(IntCC::UnsignedLessThan, sub_index, D::FRACTION_WIDTH);
    let shift = builder.ins().select(is_sub, sub_index, zero);
    let sub_bits = builder.ins().ishl(one, shift);
    let sub_or_zero = builder.ins().select(is_sub, sub_bits, zero);
    let finite = builder.ins().select(under_normal, sub_or_zero, normal_bits);
    builder.ins().select(overflow, inf, finite)
}

impl AotCompiler<'_> {
    pub(super) fn dyadic_float64_pow(
        &mut self,
        builder: &mut FunctionBuilder,
        fallback_id: RuntimeId,
        base: Value,
        power: Value,
    ) -> Result<Value, String> {
        let word = types::I64;
        let zero = builder.ins().iconst(word, 0);
        let one = builder.ins().iconst(word, D::ONE_BITS as i64);
        let inf = builder.ins().iconst(word, F64_INFINITY_BITS as i64);
        let nan = builder.ins().iconst(word, F64_QUIET_NAN_BITS as i64);
        let bits = builder.ins().bitcast(word, MemFlagsData::new(), base);
        let power_bits = builder.ins().bitcast(word, MemFlagsData::new(), power);
        let magnitude = builder.ins().band_imm_s(bits, F64_MAGNITUDE_BITS as i64);
        let power_magnitude = builder.ins().band_imm_s(power_bits, F64_MAGNITUDE_BITS as i64);
        let negative_power = builder.ins().icmp_imm_s(IntCC::SignedLessThan, power_bits, 0);
        let IntegralPower { integral, odd, bounded, signed } =
            classify_power(builder, power_magnitude, negative_power);
        let base_sign = builder.ins().band_imm_s(bits, D::SIGN_BIT as i64);
        let sign = builder.ins().select(odd, base_sign, zero);

        let power_zero = builder.ins().icmp_imm_s(IntCC::Equal, power_magnitude, 0);
        let positive_one = builder.ins().icmp_imm_s(IntCC::Equal, bits, D::ONE_BITS as i64);
        let identity = builder.ins().bor(power_zero, positive_one);
        let base_nan = builder.ins().icmp_imm_u(IntCC::UnsignedGreaterThan, magnitude, F64_INFINITY_BITS as i64);
        let power_nan = builder.ins().icmp_imm_u(IntCC::UnsignedGreaterThan, power_magnitude, F64_INFINITY_BITS as i64);
        let any_nan = builder.ins().bor(base_nan, power_nan);
        let power_inf = builder.ins().icmp_imm_s(IntCC::Equal, power_magnitude, F64_INFINITY_BITS as i64);
        let base_inf = builder.ins().icmp_imm_s(IntCC::Equal, magnitude, F64_INFINITY_BITS as i64);
        let base_zero = builder.ins().icmp_imm_s(IntCC::Equal, magnitude, 0);
        let base_edge = builder.ins().bor(base_inf, base_zero);
        let base_negative = builder.ins().icmp_imm_s(IntCC::SignedLessThan, bits, 0);
        let fractional_power = builder.ins().icmp_imm_s(IntCC::Equal, integral, 0);
        let outside_real_domain = builder.ins().band(base_negative, fractional_power);
        let signed_edge_infinite = builder.ins().bxor(base_inf, negative_power);
        let signed_edge_magnitude = builder.ins().select(signed_edge_infinite, inf, zero);
        let signed_edge = builder.ins().bor(signed_edge_magnitude, sign);

        let base_abs_one = builder.ins().icmp_imm_s(IntCC::Equal, magnitude, D::ONE_BITS as i64);
        let base_abs_gt_one = builder.ins().icmp_imm_u(IntCC::UnsignedGreaterThan, magnitude, D::ONE_BITS as i64);
        let infinite_power_grows = builder.ins().bxor(base_abs_gt_one, negative_power);
        let infinite_power_magnitude = builder.ins().select(infinite_power_grows, inf, zero);
        let infinite_power = builder.ins().select(base_abs_one, one, infinite_power_magnitude);
        // Low to high precedence, matching the checked evaluator. In
        // particular a signed zero / infinity base is not a finite base.
        let special_word = builder.ins().select(base_edge, signed_edge, nan);
        let special_word = builder.ins().select(power_inf, infinite_power, special_word);
        let special_word = builder.ins().select(any_nan, nan, special_word);
        let special_word = builder.ins().select(identity, one, special_word);
        let special = builder.ins().bor(base_edge, outside_real_domain);
        let special = builder.ins().bor(special, power_inf);
        let special = builder.ins().bor(special, any_nan);
        let special = builder.ins().bor(special, identity);

        let finish_special = builder.create_block();
        let inspect_dyad = builder.create_block();
        let exact = builder.create_block();
        let fallback = builder.create_block();
        let done = builder.create_block();
        let result = builder.append_block_param(done, types::F64);
        builder.ins().brif(special, finish_special, &[], inspect_dyad, &[]);

        builder.switch_to_block(finish_special);
        let value = builder.ins().bitcast(types::F64, MemFlagsData::new(), special_word);
        builder.ins().jump(done, &[BlockArg::Value(value)]);

        builder.switch_to_block(inspect_dyad);
        let width = builder.ins().iconst(word, D::FRACTION_WIDTH);
        let field = builder.ins().ushr(magnitude, width);
        let fraction = builder.ins().band_imm_s(magnitude, D::FRACTION_MASK as i64);
        let field_zero = builder.ins().icmp_imm_s(IntCC::Equal, field, 0);
        let field_nonzero = builder.ins().icmp_imm_s(IntCC::NotEqual, field, 0);
        let fraction_zero = builder.ins().icmp_imm_s(IntCC::Equal, fraction, 0);
        let fraction_nonzero = builder.ins().icmp_imm_s(IntCC::NotEqual, fraction, 0);
        let less_one = builder.ins().iadd_imm_s(fraction, -1);
        let lower_bits = builder.ins().band(fraction, less_one);
        let at_most_one_bit = builder.ins().icmp_imm_s(IntCC::Equal, lower_bits, 0);
        let one_bit = builder.ins().band(fraction_nonzero, at_most_one_bit);
        let subnormal_dyad = builder.ins().band(field_zero, one_bit);
        let normal_dyad = builder.ins().band(field_nonzero, fraction_zero);
        let dyad = builder.ins().bor(normal_dyad, subnormal_dyad);
        let can_construct = builder.ins().band(integral, dyad);
        builder.ins().brif(can_construct, exact, &[], fallback, &[]);

        builder.switch_to_block(exact);
        let normal_base_exp = builder.ins().iadd_imm_s(field, -D::BIAS);
        let low_bit = builder.ins().iconst(word, 1);
        let nonzero_fraction = builder.ins().select(subnormal_dyad, fraction, low_bit);
        let bit_index = builder.ins().ctz(nonzero_fraction);
        let sub_base_exp = builder.ins().iadd_imm_s(bit_index, D::MIN_SUBNORMAL_EXP);
        let base_exp = builder.ins().select(subnormal_dyad, sub_base_exp, normal_base_exp);
        let small = builder.ins().imul(base_exp, signed);
        let base_exp_positive = builder.ins().icmp_imm_s(IntCC::SignedGreaterThan, base_exp, 0);
        let growth = builder.ins().bxor(base_exp_positive, negative_power);
        let beyond_high = builder.ins().iconst(word, D::MAX_NORMAL_EXP + 1);
        let below_low = builder.ins().iconst(word, D::MIN_SUBNORMAL_EXP - 1);
        let saturated = builder.ins().select(growth, beyond_high, below_low);
        let base_exp_zero = builder.ins().icmp_imm_s(IntCC::Equal, base_exp, 0);
        let large = builder.ins().select(base_exp_zero, zero, saturated);
        let exponent = builder.ins().select(bounded, small, large);
        let exact_magnitude = encode_exponent(builder, exponent);
        let exact_word = builder.ins().bor(exact_magnitude, sign);
        let value = builder.ins().bitcast(types::F64, MemFlagsData::new(), exact_word);
        builder.ins().jump(done, &[BlockArg::Value(value)]);

        builder.switch_to_block(fallback);
        let value = self.call_runtime(builder, fallback_id, &[base, power])
            .ok_or_else(|| "AOT Math.Pow returned no value".to_string())?;
        builder.ins().jump(done, &[BlockArg::Value(value)]);
        builder.switch_to_block(done);
        Ok(result)
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod tests {
    use crate::{tests::in_memory_build, AotCompiler};
    use cranelift_object::object::{self, Object, ObjectSection, ObjectSymbol, RelocationTarget};

    #[test]
    fn native_checked_dynamic_pow_retains_one_finite_fallback_site() {
        let build = in_memory_build(include_str!("../../../tests/fixtures/CheckedDynamicFloat64Pow.wang"));
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        assert!(compiler.self_link_win64);
        let (bytes, _, _, _) = compiler.compile().unwrap();
        let object = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(object.format(), object::BinaryFormat::Coff);
        assert_eq!(object.architecture(), object::Architecture::X86_64);
        let mut fallback_relocs = 0;
        for section in object.sections() {
            for (_, relocation) in section.relocations() {
                if let RelocationTarget::Symbol(index) = relocation.target() {
                    let symbol = object.symbol_by_index(index).unwrap();
                    if symbol.is_undefined() && symbol.name().ok() == Some("wang_math_pow") {
                        fallback_relocs += 1;
                    }
                }
            }
        }
        assert_eq!(fallback_relocs, 1);
    }
}
