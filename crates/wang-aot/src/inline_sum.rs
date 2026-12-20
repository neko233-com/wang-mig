//! The private native carriers of checked inline sums. Only typed sum arms
//! may pack or decode them; the split shape is not a Wang vector.
use super::*;
use wang_core::types::{FloatTy, InlineSum, InlineVariant, SumCarrier, SumPayload};

pub(super) fn register(layout: InlineSum) -> ClTy {
    match layout.carrier() {
        SumCarrier::Packed { .. } | SumCarrier::RcNiche | SumCarrier::OwnedResult => ClTy::I64,
        SumCarrier::SplitU64 => ClTy::I32x4,
    }
}

pub(super) fn uses_split_carrier(ty: &Type) -> bool {
    ty.direct_inline_sum()
        .is_some_and(|layout| layout.carrier() == SumCarrier::SplitU64)
}

pub(super) fn pack(
    builder: &mut FunctionBuilder,
    layout: InlineSum,
    variant: InlineVariant,
    payload: Option<Value>,
) -> Result<Value, String> {
    if layout.family() != variant.family() {
        return Err("AOT invalid checked inline-sum variant".into());
    }
    if layout.owns_rc() {
        return match (variant, payload) {
            (InlineVariant::None, None) => Ok(builder.ins().iconst(types::I64, 0)),
            _ => Err("AOT an owned Some requires Weak.Upgrade".into()),
        };
    }
    let bits = match (layout.payload(variant), payload) {
        (None, None) => builder.ins().iconst(types::I64, 0),
        (Some(codec), Some(value)) => {
            let wide = match (codec, builder.func.dfg.value_type(value)) {
                (SumPayload::Float(FloatTy::F32), types::F64) => {
                    let single = builder.ins().fdemote(types::F32, value);
                    let bits = builder.ins().bitcast(types::I32, MemFlagsData::new(), single);
                    builder.ins().uextend(types::I64, bits)
                }
                (SumPayload::Float(FloatTy::F64), types::F64) => {
                    builder.ins().bitcast(types::I64, MemFlagsData::new(), value)
                }
                (SumPayload::Bool, types::I8) => builder.ins().uextend(types::I64, value),
                (SumPayload::Bool | SumPayload::Signed(_) | SumPayload::Unsigned(_), types::I64) => value,
                _ => return Err("AOT invalid checked inline-sum payload register".into()),
            };
            builder.ins().band_imm_u(wide, codec.mask() as i64)
        }
        _ => return Err("AOT invalid checked inline-sum payload".into()),
    };
    Ok(match layout.carrier() {
        SumCarrier::Packed { .. } => {
            let tag = builder.ins().iconst(types::I64, layout.tag(variant) as i64);
            builder.ins().bor(tag, bits)
        }
        SumCarrier::SplitU64 => pack_split(builder, bits, variant.is_high_tag()),
        SumCarrier::RcNiche => unreachable!("owned Some is produced only by weak upgrade"),
        SumCarrier::OwnedResult => return Err("AOT owned Result must use the boxed result constructor".into()),
    })
}

// The existing private 128-bit call carrier contains the low and high
// payload words, an independent variant bit, and a canonical zero lane.
fn pack_split(builder: &mut FunctionBuilder, bits: Value, high_tag: bool) -> Value {
    let zero = builder.ins().iconst(types::I32, 0);
    let mut value = builder.ins().splat(types::I32X4, zero);
    let shift = builder.ins().iconst(types::I64, 32);
    let upper = builder.ins().ushr(bits, shift);
    let lo = builder.ins().ireduce(types::I32, bits);
    let hi = builder.ins().ireduce(types::I32, upper);
    let tag = builder.ins().iconst(types::I32, i64::from(high_tag));
    value = builder.ins().insertlane(value, lo, 0);
    value = builder.ins().insertlane(value, hi, 1);
    builder.ins().insertlane(value, tag, 2)
}

pub(super) fn is_variant(
    builder: &mut FunctionBuilder,
    layout: InlineSum,
    value: Value,
    variant: InlineVariant,
) -> Value {
    debug_assert_eq!(layout.family(), variant.family());
    if layout.owns_rc() {
        let cc = if variant == InlineVariant::None { IntCC::Equal } else { IntCC::NotEqual };
        return builder.ins().icmp_imm_s(cc, value, 0);
    }
    let (tag, expected) = match layout.carrier() {
        SumCarrier::Packed { tag_mask } => {
            let tag = builder.ins().band_imm_u(value, tag_mask as i64);
            (tag, layout.tag(variant) as i64)
        }
        SumCarrier::SplitU64 => (
            builder.ins().extractlane(value, 2),
            i64::from(variant.is_high_tag()),
        ),
        SumCarrier::RcNiche => unreachable!("the checked pointer niche is tested directly"),
        SumCarrier::OwnedResult => return builder.ins().iconst(types::I8, 0),
    };
    builder.ins().icmp_imm_s(IntCC::Equal, tag, expected)
}

/// Decode the checked variant's typed scalar only on that variant's branch.
pub(super) fn payload(
    builder: &mut FunctionBuilder,
    layout: InlineSum,
    value: Value,
    variant: InlineVariant,
) -> Result<(Value, SumPayload), String> {
    let codec = layout
        .payload(variant)
        .ok_or("AOT checked sum variant has no payload")?;
    let raw = match layout.carrier() {
        SumCarrier::Packed { .. } => value,
        SumCarrier::SplitU64 => split_payload(builder, value),
        SumCarrier::RcNiche => return Err("a retained handle is not a scalar payload".into()),
        SumCarrier::OwnedResult => return Err("owned Result payloads are decoded by the result runtime".into()),
    };
    let typed = match codec {
        SumPayload::Bool => {
            let bit = builder.ins().band_imm_u(raw, 1);
            builder.ins().ireduce(types::I8, bit)
        }
        SumPayload::Float(FloatTy::F32) => {
            let bits = builder.ins().ireduce(types::I32, raw);
            let single = builder.ins().bitcast(types::F32, MemFlagsData::new(), bits);
            // Scalar float32 uses the same promoted private register as its
            // ordinary checked arguments and operations.
            builder.ins().fpromote(types::F64, single)
        }
        SumPayload::Float(FloatTy::F64) => builder.ins().bitcast(types::F64, MemFlagsData::new(), raw),
        _ => AotCompiler::normalize_number(builder, raw, &codec.ty()),
    };
    Ok((typed, codec))
}

fn split_payload(builder: &mut FunctionBuilder, value: Value) -> Value {
    let lo = builder.ins().extractlane(value, 0);
    let hi = builder.ins().extractlane(value, 1);
    let lo = builder.ins().uextend(types::I64, lo);
    let hi = builder.ins().uextend(types::I64, hi);
    let shift = builder.ins().iconst(types::I64, 32);
    let hi = builder.ins().ishl(hi, shift);
    builder.ins().bor(hi, lo)
}

/// Same-width Option float equality. Only a pair of present values reaches
/// the ordinary IEEE equality operation; identical NaN bits are not equal.
pub(super) fn compare_float_option(
    builder: &mut FunctionBuilder,
    layout: InlineSum,
    lhs: Value,
    rhs: Value,
    eq: bool,
) -> Result<Value, String> {
    let some = InlineVariant::Some;
    let left_some = is_variant(builder, layout, lhs, some);
    let right_some = is_variant(builder, layout, rhs, some);
    let both_some = builder.ins().band(left_some, right_some);
    let compare = builder.create_block();
    let tags = builder.create_block();
    let done = builder.create_block();
    builder.append_block_param(done, types::I8);
    builder.ins().brif(both_some, compare, &[], tags, &[]);

    builder.switch_to_block(compare);
    builder.seal_block(compare);
    let (left, _) = payload(builder, layout, lhs, some)?;
    let (right, _) = payload(builder, layout, rhs, some)?;
    let equal = builder.ins().fcmp(FloatCC::Equal, left, right);
    builder.ins().jump(done, &[equal.into()]);

    builder.switch_to_block(tags);
    builder.seal_block(tags);
    let equal_tags = builder.ins().icmp(IntCC::Equal, left_some, right_some);
    builder.ins().jump(done, &[equal_tags.into()]);

    builder.switch_to_block(done);
    builder.seal_block(done);
    let equal = builder.block_params(done)[0];
    Ok(if eq { equal } else { builder.ins().icmp_imm_s(IntCC::Equal, equal, 0) })
}

/// Checked f32 scoring Result equality. Never decode the payload of an
/// inactive variant or compare floating payload bits as integer identity.
pub(super) fn compare_float32_result(
    builder: &mut FunctionBuilder,
    layout: InlineSum,
    lhs: Value,
    rhs: Value,
    eq: bool,
) -> Result<Value, String> {
    debug_assert!(layout.is_float32_result());
    let left_ok = is_variant(builder, layout, lhs, InlineVariant::Ok);
    let right_ok = is_variant(builder, layout, rhs, InlineVariant::Ok);
    let same_tag = builder.ins().icmp(IntCC::Equal, left_ok, right_ok);
    let same = builder.create_block();
    let different = builder.create_block();
    let oks = builder.create_block();
    let errs = builder.create_block();
    let done = builder.create_block();
    builder.append_block_param(done, types::I8);
    builder.ins().brif(same_tag, same, &[], different, &[]);

    builder.switch_to_block(same);
    builder.seal_block(same);
    builder.ins().brif(left_ok, oks, &[], errs, &[]);

    builder.switch_to_block(different);
    builder.seal_block(different);
    let unequal = builder.ins().iconst(types::I8, 0);
    builder.ins().jump(done, &[unequal.into()]);

    builder.switch_to_block(oks);
    builder.seal_block(oks);
    let (left, _) = payload(builder, layout, lhs, InlineVariant::Ok)?;
    let (right, _) = payload(builder, layout, rhs, InlineVariant::Ok)?;
    let equal = builder.ins().fcmp(FloatCC::Equal, left, right);
    builder.ins().jump(done, &[equal.into()]);

    builder.switch_to_block(errs);
    builder.seal_block(errs);
    let (left, _) = payload(builder, layout, lhs, InlineVariant::Err)?;
    let (right, _) = payload(builder, layout, rhs, InlineVariant::Err)?;
    let equal = builder.ins().icmp(IntCC::Equal, left, right);
    builder.ins().jump(done, &[equal.into()]);

    builder.switch_to_block(done);
    builder.seal_block(done);
    let equal = builder.block_params(done)[0];
    Ok(if eq { equal } else { builder.ins().icmp_imm_s(IntCC::Equal, equal, 0) })
}

pub(super) fn compare_split(
    builder: &mut FunctionBuilder,
    lhs: Value,
    rhs: Value,
    eq: bool,
) -> Value {
    let lanes_equal = builder.ins().icmp(IntCC::Equal, lhs, rhs);
    let equal = builder.ins().vall_true(lanes_equal);
    if eq {
        equal
    } else {
        builder.ins().icmp_imm_s(IntCC::Equal, equal, 0)
    }
}
