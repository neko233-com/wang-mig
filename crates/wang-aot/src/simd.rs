//! Unboxed 128-bit vectors. Wang scalar integers cross the native ABI as i64;
//! reduce only at the lane boundary and sign-extend on extraction.
use super::*;
use cranelift_codegen::ir::Endianness;
use wang_core::ir::{
    SimdElement, SimdMemory, SimdOp, SimdWordBits, SimdWordShiftKind,
    F32_INFINITY_BITS, F32_MAGNITUDE_BITS, F32_QUIET_NAN_BITS,
};
use wang_core::value::Int32x4;

mod reduction;
#[cfg(test)]
mod float_reduction_tests;
#[cfg(all(test, windows, target_arch = "x86_64", target_env = "msvc"))]
mod windows_contract;

pub(super) fn check_type(ty: &Type) -> Result<(), String> {
    if !ty.is_simd128() && ty.contains_simd128() {
        return Err(format!("AOT cannot store a SIMD vector in `{ty}`"));
    }
    Ok(())
}

pub(super) fn check_abi(
    builder: &FunctionBuilder,
    value: Value,
    expected: Option<ClType>,
) -> Result<(), String> {
    let actual = builder.func.dfg.value_type(value);
    if (actual.is_vector() || expected.is_some_and(|ty| ty.is_vector())) && expected != Some(actual)
    {
        return Err(
            "AOT cannot convert among incompatible vector, value struct or scalar ABI slots".into(),
        );
    }
    Ok(())
}

fn signed_lane(builder: &mut FunctionBuilder, vector: Value, index: u8) -> Value {
    let lane = builder.ins().extractlane(vector, index);
    builder.ins().sextend(types::I64, lane)
}

fn nonzero_int32_lanes(builder: &mut FunctionBuilder, vector: Value) -> Value {
    let zero = builder.ins().iconst(types::I32, 0);
    let zero = builder.ins().splat(types::I32X4, zero);
    builder.ins().icmp(IntCC::NotEqual, vector, zero)
}

fn signed_int32_extreme(
    builder: &mut FunctionBuilder,
    a: Value,
    b: Value,
    minimum: bool,
) -> Value {
    // Packed compare + selection uses baseline SSE2. Do not lower this
    // contract through a SIMD min/max opcode that could require SSE4.1.
    let below = builder.ins().icmp(IntCC::SignedLessThan, a, b);
    let (yes, no) = if minimum { (a, b) } else { (b, a) };
    builder.ins().bitselect(below, yes, no)
}

pub(super) fn canonical_float32_lanes(builder: &mut FunctionBuilder, vector: Value) -> Value {
    let words = builder.ins().bitcast(types::I32X4, MemFlagsData::new(), vector);
    let signless = builder.ins().iconst(types::I32, i64::from(F32_MAGNITUDE_BITS));
    let signless = builder.ins().splat(types::I32X4, signless);
    let infinity = builder.ins().iconst(types::I32, i64::from(F32_INFINITY_BITS));
    let infinity = builder.ins().splat(types::I32X4, infinity);
    let canonical = builder.ins().iconst(types::I32, i64::from(F32_QUIET_NAN_BITS));
    let canonical = builder.ins().splat(types::I32X4, canonical);
    // After clearing the sign, signed packed comparison is sufficient.
    // Testing an existing lane word requires no floating-point operation.
    let magnitude = builder.ins().band(words, signless);
    let nan = builder.ins().icmp(IntCC::SignedGreaterThan, magnitude, infinity);
    let result = builder.ins().bitselect(nan, canonical, words);
    builder.ins().bitcast(types::F32X4, MemFlagsData::new(), result)
}

impl AotCompiler<'_> {
    // Current runtime globals and object fields are fixed-width 8-byte slots.
    // Reject before allocating them, even if there is no explicit initializer.
    pub(super) fn check_register_storage(&self) -> Result<(), String> {
        for global in self.program.globals.values() {
            if !self.pruned_modules.contains_key(&global.module)
                && (global.ty.contains_simd128() || self.is_value_type(&global.ty))
            {
                return Err(format!(
                    "AOT cannot store {} in global `{}`",
                    global.ty, global.key
                ));
            }
        }
        for def in self.program.structs.values() {
            if self.pruned_modules.contains_key(&def.module) {
                continue;
            }
            // Value struct fields are not runtime object slots. The checker
            // already proved an inline, reference-free four-word layout.
            if def.is_value {
                if self.program.value_layout(&def.key).is_none() {
                    return Err(format!("AOT missing checked layout for value struct {}", def.key));
                }
                continue;
            }
            for (field, ty, _) in &def.fields {
                if ty.contains_simd128() || self.is_value_type(ty) {
                    return Err(format!(
                        "AOT cannot store {ty} in field `{}.{field}`",
                        def.key
                    ));
                }
            }
        }
        Ok(())
    }

    pub(super) fn reject_vector_args(&self, name: &str, args: &[Expr]) -> Result<(), String> {
        for arg in args {
            if self
                .program
                .types
                .get(arg.id as usize)
                .is_some_and(Type::contains_simd128)
            {
                return Err(format!("AOT `{name}` cannot accept int32x4 or float32x4 arguments"));
            }
        }
        Ok(())
    }

    pub(super) fn simd_call(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        op: SimdOp,
        args: &[Expr],
    ) -> Result<Value, String> {
        self.require_builtin_module(SimdOp::MODULE, op.name())?;
        if args.len() != op.signature().0.len() {
            return Err(format!("AOT invalid arity for `{}`", op.name()));
        }
        // The checker has folded Lane's literal into the instruction. Other
        // operands, even those of layout queries, are evaluated once in order.
        if matches!(op, SimdOp::Lane(4..) | SimdOp::LaneFloat32(4..)) {
            return Err(format!("AOT {} index must be in 0..3", op.name()));
        }
        if op.integer_mask_pipeline() {
            for (arg, expected) in args.iter().zip(op.signature().0) {
                if self.expr_type(arg.id)? != *expected {
                    return Err(format!("AOT {} requires checked int32x4 operands", op.name()));
                }
            }
        }
        if op.is_tail() {
            if !self.self_link_win64 || state.fallible_task_frame {
                return Err(format!("AOT {} requires the ordinary default Win64 backend", op.name()));
            }
            for (arg, expected) in args.iter().zip(op.signature().0) {
                if self.expr_type(arg.id)? != *expected {
                    return Err(format!("AOT {} requires exact checked prefix operands", op.name()));
                }
            }
        }
        if op.canonical_float32_arithmetic() {
            if !self.self_link_win64 || state.fallible_task_frame {
                return Err(format!("AOT {} requires the ordinary default Win64 backend", op.name()));
            }
            for (arg, expected) in args.iter().zip(op.signature().0) {
                if self.expr_type(arg.id)? != *expected {
                    return Err(format!("AOT {} requires concrete float32x4 operands", op.name()));
                }
            }
        }
        if op.float32x4_raw_transport() {
            if !self.self_link_win64 || state.fallible_task_frame {
                return Err(format!("AOT {} requires the ordinary default Win64 backend", op.name()));
            }
            if self.expr_type(args[0].id)? != op.signature().0[0] {
                return Err(format!("AOT {} requires the exact checked vector operand", op.name()));
            }
        }
        if op.lane_permutation().is_some() {
            if !self.self_link_win64 || state.fallible_task_frame {
                return Err(format!("AOT {} requires the ordinary default Win64 backend", op.name()));
            }
            if self.expr_type(args[0].id)? != op.signature().0[0] {
                return Err(format!("AOT {} requires the exact checked vector operand", op.name()));
            }
        }
        if op.int32_word_op() {
            if !self.self_link_win64 || state.fallible_task_frame {
                return Err(format!("AOT {} requires the ordinary default Win64 backend", op.name()));
            }
            for (arg, expected) in args.iter().zip(op.signature().0) {
                if self.expr_type(arg.id)? != *expected {
                    return Err(format!("AOT {} requires exact checked word operands", op.name()));
                }
            }
        }
        if op == SimdOp::SumWideInt32 {
            if !self.self_link_win64 || state.fallible_task_frame {
                return Err(format!("AOT {} requires the ordinary default Win64 backend", op.name()));
            }
            if self.expr_type(args[0].id)? != Type::Int32x4 {
                return Err(format!("AOT {} requires the exact checked vector operand", op.name()));
            }
        }
        if op == SimdOp::SumFloat32
            || op == SimdOp::MinFloat32 || op == SimdOp::MaxFloat32
        {
            if !self.self_link_win64 || state.fallible_task_frame {
                return Err(format!("AOT {} requires the ordinary default Win64 backend", op.name()));
            }
            if self.expr_type(args[0].id)? != Type::Float32x4 {
                return Err(format!("AOT {} requires the exact checked vector operand", op.name()));
            }
        }
        let values = self.eval_args(builder, state, op.operands(args))?;
        if op.int32_word_op() && values.iter().any(|&v| builder.func.dfg.value_type(v) != types::I32X4) {
            return Err(format!("AOT {} requires int32x4 registers", op.name()));
        }
        if op.canonical_float32_arithmetic()
            && values.iter().any(|&v| builder.func.dfg.value_type(v) != types::F32X4)
        {
            return Err(format!("AOT {} requires float32x4 registers", op.name()));
        }

        if op.integer_mask_pipeline()
            && values.iter().any(|&v| builder.func.dfg.value_type(v) != types::I32X4)
        {
            return Err(format!("AOT {} requires int32x4 registers", op.name()));
        }
        if let Some(memory) = op.memory() {
            if op.is_tail() {
                return self.vector_tail_memory(builder, memory, op.name(), &values);
            }
            return self.vector_memory(builder, memory, op.name(), &values);
        }
        Ok(match op {
            SimdOp::Int32x4 => {
                let lanes = [values[0], values[1], values[2], values[3]]
                    .map(|v| builder.ins().ireduce(types::I32, v));
                let mut vector = builder.ins().splat(types::I32X4, lanes[0]);
                for (index, lane) in lanes.into_iter().enumerate().skip(1) {
                    vector = builder.ins().insertlane(vector, lane, index as u8);
                }
                vector
            }
            SimdOp::Float32x4 => {
                let lanes = [values[0], values[1], values[2], values[3]]
                    .map(|v| builder.ins().fdemote(types::F32, v));
                let mut vector = builder.ins().splat(types::F32X4, lanes[0]);
                for (index, lane) in lanes.into_iter().enumerate().skip(1) {
                    vector = builder.ins().insertlane(vector, lane, index as u8);
                }
                vector
            }
            SimdOp::AddFloat32 => builder.ins().fadd(values[0], values[1]),
            SimdOp::MulFloat32 => builder.ins().fmul(values[0], values[1]),
            SimdOp::AddFloat32Canonical | SimdOp::SubFloat32Canonical
            | SimdOp::MulFloat32Canonical | SimdOp::DivFloat32Canonical => {
                let (a, b) = (values[0], values[1]);
                let result = match op {
                    SimdOp::AddFloat32Canonical => builder.ins().fadd(a, b),
                    SimdOp::SubFloat32Canonical => builder.ins().fsub(a, b),
                    SimdOp::MulFloat32Canonical => builder.ins().fmul(a, b),
                    SimdOp::DivFloat32Canonical => builder.ins().fdiv(a, b),
                    _ => unreachable!(),
                };
                canonical_float32_lanes(builder, result)
            }
            SimdOp::Float32x4ToRawBits | SimdOp::Float32x4FromRawBits => {
                let (from, to) = if op == SimdOp::Float32x4ToRawBits {
                    (types::F32X4, types::I32X4)
                } else {
                    (types::I32X4, types::F32X4)
                };
                let value = values[0];
                if builder.func.dfg.value_type(value) != from {
                    return Err(format!("AOT {} requires the exact vector register", op.name()));
                }
                // Identical lane width and count: this changes only the view
                // of the packed register, never the bits or their lane order.
                builder.ins().bitcast(to, MemFlagsData::new(), value)
            }
            SimdOp::PermuteInt32(perm) | SimdOp::PermuteFloat32(perm) => {
                let width = if matches!(op, SimdOp::PermuteInt32(_)) { types::I32X4 } else { types::F32X4 };
                let value = values[0];
                if builder.func.dfg.value_type(value) != width {
                    return Err(format!("AOT {} requires the exact vector register", op.name()));
                }
                let flags = MemFlagsData::new().with_endianness(Endianness::Little);
                let bytes = builder.ins().bitcast(types::I8X16, flags, value);
                let mask = builder.func.dfg.immediates.push(perm.little_endian_shuffle().to_vec().into());
                // The immediate uses only complete low-input 32-bit lanes.
                // The x64 rule selects PSHUFD even without SSSE3/AVX.
                let shuffled = builder.ins().shuffle(bytes, bytes, mask);
                builder.ins().bitcast(width, flags, shuffled)
            }
            SimdOp::LessFloat32 => {
                let (lhs, rhs) = (values[0], values[1]);
                let unordered = builder.ins().fcmp(FloatCC::Unordered, lhs, rhs);
                let invalid = builder.ins().vany_true(unordered);
                let trap = op.ordered_relation().and_then(|relation| relation.unordered_trap())
                    .ok_or("AOT ordered SIMD predicate lacks a trap")?;
                self.numeric_guard(builder, state, invalid, trap, types::I32X4, |builder| {
                    builder.ins().fcmp(FloatCC::LessThan, lhs, rhs)
                })?
            }
            SimdOp::SelectFloat32 => {
                let zero = builder.ins().iconst(types::I32, 0);
                let zero = builder.ins().splat(types::I32X4, zero);
                // Ordinary int32x4 masks are accepted: any nonzero value
                // selects the entire lane, not individual bits or its sign.
                let mask = builder.ins().icmp(IntCC::NotEqual, values[0], zero);
                let yes = builder.ins().bitcast(types::I32X4, MemFlagsData::new(), values[1]);
                let no = builder.ins().bitcast(types::I32X4, MemFlagsData::new(), values[2]);
                let result = builder.ins().bitselect(mask, yes, no);
                builder.ins().bitcast(types::F32X4, MemFlagsData::new(), result)
            }
            SimdOp::Int32WordBits(logic) => match logic {
                SimdWordBits::And => builder.ins().band(values[0], values[1]),
                SimdWordBits::Or => builder.ins().bor(values[0], values[1]),
                SimdWordBits::Xor => builder.ins().bxor(values[0], values[1]),
                SimdWordBits::Not => builder.ins().bnot(values[0]),
                SimdWordBits::Select => builder.ins().bitselect(values[0], values[1], values[2]),
            },
            SimdOp::Int32WordShift(shift) => {
                // The source count is already checked and is not evaluated.
                // A scalar I32 constant is the packed shift operand, not a
                // lane-wise vector of counts or a scalar fallback.
                let count = builder.ins().iconst(types::I32, i64::from(shift.count()));
                match shift.kind() {
                    SimdWordShiftKind::Left => builder.ins().ishl(values[0], count),
                    SimdWordShiftKind::RightLogical => builder.ins().ushr(values[0], count),
                    SimdWordShiftKind::RightArithmetic => builder.ins().sshr(values[0], count),
                }
            }
            SimdOp::LessInt32 => builder.ins().icmp(IntCC::SignedLessThan, values[0], values[1]),
            SimdOp::SelectInt32 => {
                let mask = nonzero_int32_lanes(builder, values[0]);
                builder.ins().bitselect(mask, values[1], values[2])
            }
            SimdOp::MinInt32 | SimdOp::MaxInt32 => {
                signed_int32_extreme(builder, values[0], values[1], op == SimdOp::MinInt32)
            }
            SimdOp::ClampInt32 => {
                let clamped_low = signed_int32_extreme(builder, values[0], values[1], false);
                signed_int32_extreme(builder, clamped_low, values[2], true)
            }
            SimdOp::SumWideInt32 => {
                let words = values[0];
                if builder.func.dfg.value_type(words) != types::I32X4 {
                    return Err(format!("AOT {} requires an int32x4 register", op.name()));
                }
                reduction::sum_wide_int32(builder, words)
            }
            SimdOp::SumFloat32 => {
                let vector = values[0];
                if builder.func.dfg.value_type(vector) != types::F32X4 {
                    return Err(format!("AOT {} requires a float32x4 register", op.name()));
                }
                reduction::sum_float32(builder, vector)
            }
            SimdOp::MinFloat32 | SimdOp::MaxFloat32 => {
                let vector = values[0];
                if builder.func.dfg.value_type(vector) != types::F32X4 {
                    return Err(format!("AOT {} requires a float32x4 register", op.name()));
                }
                let is_min = op == SimdOp::MinFloat32;
                reduction::extreme_float32(builder, vector, is_min)
            }
            SimdOp::MaskBits => {
                let mask = nonzero_int32_lanes(builder, values[0]);
                // Vhigh_bits on I32X4 takes each lane's high bit in lane
                // order, lane 0 to bit 0. Compare first so positive masks
                // select just like negative masks, not only on their sign.
                let bits = builder.ins().vhigh_bits(types::I32, mask);
                builder.ins().uextend(types::I64, bits)
            }
            SimdOp::LaneFloat32(index) => {
                let lane = builder.ins().extractlane(values[0], index);
                builder.ins().fpromote(types::F64, lane)
            }
            SimdOp::Add => builder.ins().iadd(values[0], values[1]),
            SimdOp::Sub => builder.ins().isub(values[0], values[1]),
            SimdOp::Mul => builder.ins().imul(values[0], values[1]),
            SimdOp::Load | SimdOp::Store | SimdOp::LoadFloat32 | SimdOp::StoreFloat32
            | SimdOp::LoadFloat32Tail | SimdOp::StoreFloat32Tail
            | SimdOp::LoadInt32Tail | SimdOp::StoreInt32Tail => {
                unreachable!("memory handled through checked descriptor")
            }
            SimdOp::Lane(index) => signed_lane(builder, values[0], index),
            SimdOp::SizeOf => builder
                .ins()
                .iconst(types::I64, types::I32X4.bytes() as i64),
            SimdOp::AlignOf => builder
                .ins()
                .iconst(types::I64, std::mem::align_of::<Int32x4>() as i64),
        })
    }

    fn vector_memory(
        &mut self,
        builder: &mut FunctionBuilder,
        memory: SimdMemory,
        name: &str,
        operands: &[Value],
    ) -> Result<Value, String> {
        let (data, offset, store) = match (memory.writes, operands) {
            (false, &[data, offset]) => (data, offset, None),
            (true, &[data, offset, vector]) => (data, offset, Some(vector)),
            _ => return Err(format!("invalid operands for {name}")),
        };
        let vector_type = match memory.element {
            SimdElement::Int32 => types::I32X4,
            SimdElement::Float32 => types::F32X4,
        };
        if store.is_some_and(|v| builder.func.dfg.value_type(v) != vector_type) {
            return Err(format!("{name} store requires {vector_type}"));
        }
        // TWangStr in runtime_types.c: data pointer, byte length, capacity.
        if self.module.target_config().pointer_type() != types::I64 {
            return Err("AOT SIMD memory operations require a 64-bit byte buffer ABI".into());
        }
        let inspect = builder.create_block();
        let invalid = builder.create_block();
        let access = builder.create_block();
        let done = builder.create_block();
        let result_ty = if memory.writes { types::I64 } else { vector_type };
        builder.append_block_param(done, result_ty);
        let has_header = builder.ins().icmp_imm_s(IntCC::NotEqual, data, 0);
        // Check the unmodified carrier: reducing to i32 first could turn an
        // unproved input into a different, apparently valid byte offset.
        let last_offset = builder.ins().iconst(types::I64, i64::from(i32::MAX));
        let valid_offset = builder.ins().icmp(IntCC::UnsignedLessThanOrEqual, offset, last_offset);
        let checked_header = builder.ins().band(has_header, valid_offset);
        builder.ins().brif(checked_header, inspect, &[], invalid, &[]);

        builder.switch_to_block(inspect);
        let ptr = builder.ins().load(types::I64, MemFlagsData::new(), data, 0);
        let len = builder.ins().load(types::I64, MemFlagsData::new(), data, 8);
        // Subtract from len instead of adding to offset, and guard the
        // subtraction against short buffers.
        let width = builder.ins().iconst(types::I64, SimdMemory::WIDTH as i64);
        let enough = builder
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, len, width);
        let last = builder.ins().isub(len, width);
        let fits = builder
            .ins()
            .icmp(IntCC::UnsignedLessThanOrEqual, offset, last);
        let valid = builder.ins().band(enough, fits);
        let present = builder.ins().icmp_imm_s(IntCC::NotEqual, ptr, 0);
        let valid = builder.ins().band(valid, present);
        builder.ins().brif(valid, access, &[], invalid, &[]);

        builder.switch_to_block(invalid);
        self.emit_fail(builder, &format!("{name}: byte range out of bounds"))?;
        // wang_fail returns in test mode. Skip the entire memory operation.
        let fallback = zero_value(builder, result_ty);
        builder.ins().jump(done, &[BlockArg::Value(fallback)]);

        builder.switch_to_block(access);
        let address = builder.ins().iadd(ptr, offset);
        // Do not set aligned or notrap: offsets are byte-granular, and the
        // vector access must remain after the complete range check.
        let flags = MemFlagsData::new().with_endianness(Endianness::Little);
        let value = if let Some(vector) = store {
            builder.ins().store(flags, vector, address, 0);
            builder.ins().iconst(types::I64, 0)
        } else {
            builder.ins().load(vector_type, flags, address, 0)
        };
        builder.ins().jump(done, &[BlockArg::Value(value)]);
        builder.switch_to_block(done);
        Ok(builder.block_params(done)[0])
    }

    fn vector_tail_memory(
        &mut self,
        builder: &mut FunctionBuilder,
        memory: SimdMemory,
        name: &str,
        operands: &[Value],
    ) -> Result<Value, String> {
        let (data, offset, count, input) = match (memory.writes, operands) {
            (false, &[data, offset, count]) => (data, offset, count, None),
            (true, &[data, offset, count, value]) => (data, offset, count, Some(value)),
            _ => return Err(format!("AOT invalid prefix operands for {name}")),
        };
        let vector_type = match memory.element {
            SimdElement::Int32 => types::I32X4,
            SimdElement::Float32 => types::F32X4,
        };
        if [data, offset, count].into_iter().any(|v| builder.func.dfg.value_type(v) != types::I64)
            || input.is_some_and(|v| builder.func.dfg.value_type(v) != vector_type)
        {
            return Err(format!("AOT invalid prefix carriers for {name}"));
        }

        let invalid = builder.create_block();
        let inspect_len = builder.create_block();
        let range_ok = builder.create_block();
        let empty = builder.create_block();
        let inspect_pointer = builder.create_block();
        let dispatch = builder.create_block();
        let accesses: [_; 4] = std::array::from_fn(|_| builder.create_block());
        let done = builder.create_block();
        let result_ty = if input.is_some() { types::I64 } else { vector_type };
        builder.append_block_param(done, result_ty);

        let has_header = builder.ins().icmp_imm_s(IntCC::NotEqual, data, 0);
        let valid_offset = builder.ins().icmp_imm_s(
            IntCC::UnsignedLessThanOrEqual, offset, i64::from(i32::MAX),
        );
        let valid_count = builder.ins().icmp_imm_s(
            IntCC::UnsignedLessThanOrEqual, count, i64::from(SimdOp::TAIL_MAX),
        );
        let indices_ok = builder.ins().band(valid_offset, valid_count);
        let checked_header = builder.ins().band(has_header, indices_ok);
        builder.ins().brif(checked_header, inspect_len, &[], invalid, &[]);

        builder.switch_to_block(inspect_len);
        // The second word is the logical byte length. Capacity is never
        // consulted, and the count was proved in 0..=4 before multiplying.
        let len = builder.ins().load(types::I64, MemFlagsData::new(), data, 8);
        let width = builder.ins().ishl_imm(count, 2);
        let enough = builder.ins().icmp(IntCC::SignedGreaterThanOrEqual, len, width);
        let last = builder.ins().isub(len, width);
        let fits = builder.ins().icmp(IntCC::UnsignedLessThanOrEqual, offset, last);
        let inside = builder.ins().band(enough, fits);
        builder.ins().brif(inside, range_ok, &[], invalid, &[]);

        builder.switch_to_block(range_ok);
        let is_empty = builder.ins().icmp_imm_s(IntCC::Equal, count, 0);
        builder.ins().brif(is_empty, empty, &[], inspect_pointer, &[]);

        builder.switch_to_block(empty);
        // An empty prefix is valid at logical end, including an empty bytes
        // buffer. Do not read its payload pointer or form a payload address.
        let zero = zero_value(builder, result_ty);
        builder.ins().jump(done, &[BlockArg::Value(zero)]);

        builder.switch_to_block(inspect_pointer);
        let ptr = builder.ins().load(types::I64, MemFlagsData::new(), data, 0);
        let present = builder.ins().icmp_imm_s(IntCC::NotEqual, ptr, 0);
        builder.ins().brif(present, dispatch, &[], invalid, &[]);

        builder.switch_to_block(invalid);
        self.emit_fail(builder, &format!("{name}: byte range out of bounds"))?;
        // The native test reporter can return from wang_fail.
        let failed = zero_value(builder, result_ty);
        builder.ins().jump(done, &[BlockArg::Value(failed)]);

        builder.switch_to_block(dispatch);
        let address = builder.ins().iadd(ptr, offset);
        // The exact positive lane count picks one already bounded access
        // block. A short prefix never loads a whole vector and masks it later.
        for (i, &access) in accesses.iter().take(3).enumerate() {
            let next = if i == 2 { accesses[3] } else { builder.create_block() };
            let matches = builder.ins().icmp_imm_s(IntCC::Equal, count, i as i64 + 1);
            builder.ins().brif(matches, access, &[], next, &[]);
            if i != 2 {
                builder.switch_to_block(next);
            }
        }

        // Little endian and deliberately unaligned; no notrap on payload
        // accesses. A width below four uses only the addressed bytes and
        // produces a 128-bit register, not an allocated or scalarized value.
        let flags = MemFlagsData::new().with_endianness(Endianness::Little);
        let words_for_store = |builder: &mut FunctionBuilder, input| match memory.element {
            SimdElement::Int32 => input,
            SimdElement::Float32 => builder.ins().bitcast(types::I32X4, flags, input),
        };
        for (i, access) in accesses.into_iter().enumerate() {
            builder.switch_to_block(access);
            let lanes = i + 1;
            let value = if let Some(input) = input {
                match lanes {
                    1 => {
                        let words = words_for_store(builder, input);
                        let first = builder.ins().extractlane(words, 0);
                        builder.ins().store(flags, first, address, 0);
                    }
                    2 | 3 => {
                        let pairs = builder.ins().bitcast(types::I64X2, flags, input);
                        let first_two = builder.ins().extractlane(pairs, 0);
                        builder.ins().store(flags, first_two, address, 0);
                        if lanes == 3 {
                            let words = words_for_store(builder, input);
                            let third = builder.ins().extractlane(words, 2);
                            builder.ins().store(flags, third, address, 8);
                        }
                    }
                    4 => { builder.ins().store(flags, input, address, 0); }
                    _ => unreachable!("four private prefix blocks"),
                }
                builder.ins().iconst(types::I64, 0)
            } else {
                match lanes {
                    1 => {
                        let first = builder.ins().load(types::I32, flags, address, 0);
                        let words = builder.ins().scalar_to_vector(types::I32X4, first);
                        match memory.element {
                            SimdElement::Int32 => words,
                            SimdElement::Float32 => builder.ins().bitcast(types::F32X4, flags, words),
                        }
                    }
                    2 | 3 => {
                        let first_two = builder.ins().load(types::I64, flags, address, 0);
                        let mut pairs = builder.ins().scalar_to_vector(types::I64X2, first_two);
                        if lanes == 3 {
                            let third = builder.ins().load(types::I32, flags, address, 8);
                            let third_and_zero = builder.ins().uextend(types::I64, third);
                            pairs = builder.ins().insertlane(pairs, third_and_zero, 1);
                        }
                        builder.ins().bitcast(vector_type, flags, pairs)
                    }
                    4 => builder.ins().load(vector_type, flags, address, 0),
                    _ => unreachable!("four private prefix blocks"),
                }
            };
            builder.ins().jump(done, &[BlockArg::Value(value)]);
        }
        builder.switch_to_block(done);
        Ok(builder.block_params(done)[0])
    }

    pub(super) fn vector_string(
        &mut self,
        builder: &mut FunctionBuilder,
        vector: Value,
    ) -> Result<Value, String> {
        let mut text = self.make_string(builder, b"int32x4(")?;
        for index in 0..4 {
            let value = signed_lane(builder, vector, index);
            let number =
                self.to_string(builder, value, &Type::Int(wang_core::types::IntTy::I32))?;
            let suffix = self.make_string(builder, if index == 3 { b")" } else { b", " })?;
            for part in [number, suffix] {
                // The accumulator is a fresh string; concat consumes its left argument.
                text = self.string_binary(builder, text, BinOp::Add, part, true)?;
                self.free_rt(builder, part);
            }
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn signed_int32_extrema_use_baseline_packed_compare_and_selection() {
        use cranelift_codegen::control::ControlPlane;
        use cranelift_codegen::dominator_tree::DominatorTree;
        use cranelift_codegen::flowgraph::ControlFlowGraph;
        use cranelift_codegen::ir::{Function, Inst, InstructionData, Opcode};
        use cranelift_codegen::{isa, Context};
        use cranelift_object::object::{self, Architecture, Object, ObjectSymbol};

        fn pick(
            body: &Function,
            cmp: Inst,
            select: Inst,
            a: Value,
            b: Value,
            minimum: bool,
        ) -> Value {
            assert!(matches!(body.dfg.insts[cmp], InstructionData::IntCompare {
                cond: IntCC::SignedLessThan, ..
            }));
            assert_eq!(body.dfg.inst_args(cmp), [a, b]);
            let [mask] = body.dfg.inst_results(cmp) else { panic!("one packed mask"); };
            assert_eq!(body.dfg.value_type(*mask), types::I32X4);
            assert_eq!(body.dfg.insts[select].opcode(), Opcode::Bitselect);
            let (yes, no) = if minimum { (a, b) } else { (b, a) };
            assert_eq!(body.dfg.inst_args(select), [*mask, yes, no]);
            let [lanes] = body.dfg.inst_results(select) else { panic!("one packed result"); };
            assert_eq!(body.dfg.value_type(*lanes), types::I32X4);
            *lanes
        }

        let build = crate::tests::in_memory_build(r#"
            fn lower(a: int32x4, b: int32x4) -> int32x4 { return Simd.MinInt32(a, b); }
            fn upper(a: int32x4, b: int32x4) -> int32x4 { return Simd.MaxInt32(a, b); }
            fn limit(a: int32x4, lo: int32x4, hi: int32x4) -> int32x4 { return Simd.ClampInt32(a, lo, hi); }
            fn main() {
                let a = Simd.Int32x4(-7, 4, 5, 8);
                let b = Simd.Int32x4(9, -1, 0, 3);
                Io.Println(Simd.Lane(lower(a, b), 0));
                Io.Println(Simd.Lane(upper(a, b), 1));
                Io.Println(Simd.Lane(limit(a, b, a), 2));
            }
        "#);
        let cases = [("lower", 2, 1), ("upper", 2, 1), ("limit", 3, 2)];
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let baseline = isa::lookup(compiler.module.isa().triple().clone()).unwrap()
            .finish(settings::Flags::new(settings::builder())).unwrap();
        for (name, arity, compare_count) in cases {
            let key = format!("m{}::{name}", build.program.entry);
            let f = compiler.program.functions[&key].clone();
            let (id, sig) = compiler.funcs[&key].clone();
            assert_eq!(sig.params.len(), arity);
            assert!(sig.params.iter().all(|param| param.value_type == types::I32X4));
            assert_eq!(sig.returns.len(), 1);
            assert_eq!(sig.returns[0].value_type, types::I32X4);
            let mut body = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
            let mut builder_context = FunctionBuilderContext::new();
            let mut builder = FunctionBuilder::new(&mut body, &mut builder_context);
            let mut state = FnState::new();
            compiler.compile_function_body(&mut builder, &mut state, &f, None).unwrap();
            let abort = state.cancel_block.expect("compiler default-return stub");
            builder.seal_all_blocks();
            builder.finalize(compiler.module.target_config());

            let flow = ControlFlowGraph::with_function(&body);
            let dom = DominatorTree::with_function(&body, &flow);
            let entry = body.layout.entry_block().unwrap();
            assert_eq!(body.layout.blocks().collect::<Vec<_>>(), [entry, abort]);
            assert!(dom.is_reachable(entry));
            assert!(!dom.is_reachable(abort) && flow.pred_iter(abort).next().is_none());
            let normal: Vec<_> = body.layout.block_insts(entry).collect();
            let params = body.dfg.block_params(entry);
            // This proves every reachable instruction in the pure kernel;
            // there is no lane extraction, scalar loop, call or memory step.
            let (result, ret) = if name == "limit" {
                let [lower_cmp, lower_sel, upper_cmp, upper_sel, ret] = normal.as_slice() else {
                    panic!("clamp must contain exactly two packed choices and its return");
                };
                let raised = pick(&body, *lower_cmp, *lower_sel, params[0], params[1], false);
                (pick(&body, *upper_cmp, *upper_sel, raised, params[2], true), *ret)
            } else {
                let [cmp, select, ret] = normal.as_slice() else {
                    panic!("min/max must contain exactly one packed choice and its return");
                };
                (pick(&body, *cmp, *select, params[0], params[1], name == "lower"), *ret)
            };
            assert_eq!(body.dfg.insts[ret].opcode(), Opcode::Return);
            assert_eq!(body.dfg.inst_args(ret), [result]);

            let mut context = Context::for_function(body);
            context.set_disasm(true);
            let code = context.compile(baseline.as_ref(), &mut ControlPlane::default()).unwrap();
            assert!(!code.code_buffer().is_empty() && code.buffer.relocs().is_empty());
            let printed = code.vcode.as_deref().expect("actual baseline MachInst listing");
            let names: Vec<_> = printed.lines()
                .filter_map(|line| line.split_ascii_whitespace().next()).collect();
            assert_eq!(names.iter().filter(|&&op| op == "pcmpgtd").count(), compare_count, "{printed}");
            for packed in ["pand", "pandn", "por"] {
                assert!(names.contains(&packed), "{name} missing {packed}:\n{printed}");
            }
            assert!(!names.iter().any(|op| op.starts_with("call")
                || matches!(*op, "pminsd" | "pmaxsd" | "pblendvb")), "{printed}");
        }

        // The real checked object also retains each by-value kernel.
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let (bytes, _, _, _) = compiler.compile().unwrap();
        let coff = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(coff.architecture(), Architecture::X86_64);
        for (name, _, _) in cases {
            let label = symbol_for(&format!("m{}::{name}", build.program.entry));
            assert!(coff.symbols().any(|s| s.is_definition()
                && s.kind() == object::SymbolKind::Text && s.name().ok() == Some(label.as_str())));
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn int32_word_family_lowers_to_baseline_packed_arithmetic() {
        use cranelift_codegen::control::ControlPlane;
        use cranelift_codegen::dominator_tree::DominatorTree;
        use cranelift_codegen::flowgraph::ControlFlowGraph;
        use cranelift_codegen::ir::{Function, InstructionData, Opcode, SourceLoc};
        use cranelift_codegen::{isa, Context};
        use cranelift_object::object::{self, Architecture, Object, ObjectSymbol};

        let build = crate::tests::in_memory_build(r#"
            fn and_words(a: int32x4, b: int32x4) -> int32x4 { return Simd.BitAndInt32(a, b); }
            fn or_words(a: int32x4, b: int32x4) -> int32x4 { return Simd.BitOrInt32(a, b); }
            fn xor_words(a: int32x4, b: int32x4) -> int32x4 { return Simd.BitXorInt32(a, b); }
            fn not_words(a: int32x4) -> int32x4 { return Simd.BitNotInt32(a); }
            fn mix_words(m: int32x4, a: int32x4, b: int32x4) -> int32x4 { return Simd.BitSelectInt32(m, a, b); }
            fn shl_words(a: int32x4) -> int32x4 { return Simd.ShiftLeftInt32(a, 31); }
            fn lsr_words(a: int32x4) -> int32x4 { return Simd.ShiftRightLogicalInt32(a, 31); }
            fn asr_words(a: int32x4) -> int32x4 { return Simd.ShiftRightArithmeticInt32(a, 31); }
            fn main() {
                let a = Simd.Int32x4(1, -2, 3, 4);
                let b = Simd.Int32x4(4, 3, 2, 1);
                Io.Println(Simd.Lane(and_words(a, b), 0));
                Io.Println(Simd.Lane(or_words(a, b), 0));
                Io.Println(Simd.Lane(xor_words(a, b), 0));
                Io.Println(Simd.Lane(not_words(a), 0));
                Io.Println(Simd.Lane(mix_words(b, a, b), 0));
                Io.Println(Simd.Lane(shl_words(a), 0));
                Io.Println(Simd.Lane(lsr_words(a), 0));
                Io.Println(Simd.Lane(asr_words(a), 0));
            }
        "#);
        let cases: [(&str, usize, Opcode, &[&str], Option<u8>); 8] = [
            ("and_words", 2, Opcode::Band, &["pand"], None),
            ("or_words", 2, Opcode::Bor, &["por"], None),
            ("xor_words", 2, Opcode::Bxor, &["pxor"], None),
            ("not_words", 1, Opcode::Bnot, &["pcmpeqd", "pxor"], None),
            ("mix_words", 3, Opcode::Bitselect, &["pand", "pandn", "por"], None),
            ("shl_words", 1, Opcode::Ishl, &["pslld"], Some(6)),
            ("lsr_words", 1, Opcode::Ushr, &["psrld"], Some(2)),
            ("asr_words", 1, Opcode::Sshr, &["psrad"], Some(4)),
        ];
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let baseline = isa::lookup(compiler.module.isa().triple().clone()).unwrap()
            .finish(settings::Flags::new(settings::builder())).unwrap();
        for (name, arity, opcode, expected_mnemonics, shift_digit) in cases {
            let key = format!("m{}::{name}", build.program.entry);
            let f = compiler.program.functions[&key].clone();
            let (id, sig) = compiler.funcs[&key].clone();
            assert_eq!(sig.params.len(), arity);
            assert!(sig.params.iter().all(|param| param.value_type == types::I32X4));
            assert_eq!(sig.returns.len(), 1);
            assert_eq!(sig.returns[0].value_type, types::I32X4);
            let mut body = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
            let mut builder_context = FunctionBuilderContext::new();
            let mut builder = FunctionBuilder::new(&mut body, &mut builder_context);
            let mut state = FnState::new();
            compiler.compile_function_body(&mut builder, &mut state, &f, None).unwrap();
            let abort = state.cancel_block.expect("compiler default-return stub");
            builder.seal_all_blocks();
            builder.finalize(compiler.module.target_config());

            let flow = ControlFlowGraph::with_function(&body);
            let dom = DominatorTree::with_function(&body, &flow);
            let entry = body.layout.entry_block().unwrap();
            assert_eq!(body.layout.blocks().collect::<Vec<_>>(), [entry, abort]);
            assert!(dom.is_reachable(entry));
            assert!(!dom.is_reachable(abort) && flow.pred_iter(abort).next().is_none());
            let normal: Vec<_> = body.layout.block_insts(entry).collect();
            let [operation, ret] = if shift_digit.is_some() {
                let [constant, operation, ret] = normal.as_slice() else { panic!("one typed constant and packed shift"); };
                let InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } = body.dfg.insts[*constant] else {
                    panic!("expected the compiler's checked shift immediate");
                };
                assert_eq!(imm.bits(), 31);
                let [count] = body.dfg.inst_results(*constant) else { panic!("one constant value"); };
                assert_eq!(body.dfg.value_type(*count), types::I32);
                assert_eq!(body.dfg.inst_args(*operation), [body.dfg.block_params(entry)[0], *count]);
                [*operation, *ret]
            } else {
                let [operation, ret] = normal.as_slice() else { panic!("one packed operation"); };
                assert_eq!(body.dfg.inst_args(*operation), body.dfg.block_params(entry));
                [*operation, *ret]
            };
            assert_eq!(body.dfg.insts[operation].opcode(), opcode);
            let [result] = body.dfg.inst_results(operation) else { panic!("one packed result"); };
            assert_eq!(body.dfg.value_type(*result), types::I32X4);
            assert_eq!(body.dfg.insts[ret].opcode(), Opcode::Return);
            assert_eq!(body.dfg.inst_args(ret), [*result]);

            // This source location is only test instrumentation on the proven
            // shift instruction. Bitwise families are checked by the list of
            // register-allocated MachInsts that the baseline emitter emits,
            // not by searching arbitrary instruction bytes.
            let mark = SourceLoc::new(0x5332_5744);
            if shift_digit.is_some() {
                assert!(body.layout.blocks().flat_map(|b| body.layout.block_insts(b))
                    .all(|inst| body.srcloc(inst) != mark));
                body.set_srcloc(operation, mark);
            }
            let mut context = Context::for_function(body);
            context.set_disasm(true);
            let code = context.compile(baseline.as_ref(), &mut ControlPlane::default()).unwrap();
            assert!(!code.code_buffer().is_empty() && code.buffer.relocs().is_empty());
            let printed = code.vcode.as_deref().expect("emitter MachInst listing");
            let mnemonics: Vec<_> = printed.lines()
                .filter_map(|line| line.split_ascii_whitespace().next()).collect();
            for &mnemonic in expected_mnemonics {
                assert!(mnemonics.contains(&mnemonic), "{name} missing packed {mnemonic}:\n{printed}");
            }
            assert!(!mnemonics.iter().any(|m| m.starts_with("call") || *m == "pblendvb"));
            if let Some(digit) = shift_digit {
                let tagged: Vec<_> = code.buffer.get_srclocs_sorted().iter()
                    .filter(|r| r.loc.is_abs() && r.loc.as_abs() == mark).collect();
                let [range] = tagged.as_slice() else { panic!("one genuine shift emission range"); };
                let bytes = code.code_buffer().get(range.start as usize .. range.end as usize).unwrap();
                let (modrm, literal) = match bytes {
                    [0x66, 0x0f, 0x72, modrm, literal] |
                    [0x66, 0x41, 0x0f, 0x72, modrm, literal] => (*modrm, *literal),
                    _ => panic!("{name}: expected one SSE2 immediate register shift: {bytes:02x?}"),
                };
                assert_eq!(modrm & 0xf8, 0xc0 | (digit << 3), "{name}: wrong register /digit");
                assert_eq!(literal, 31);
            }
        }

        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let (bin, _, _, _) = compiler.compile().unwrap();
        let object = object::File::parse(bin.as_slice()).unwrap();
        assert_eq!(object.architecture(), Architecture::X86_64);
        for (name, _, _, _, _) in cases {
            let label = symbol_for(&format!("m{}::{name}", build.program.entry));
            assert!(object.symbols().any(|s| s.is_definition() && s.name().ok() == Some(label.as_str())));
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn static_lane_permutation_uses_baseline_packed_shuffle_and_exact_immediates() {
        use cranelift_codegen::control::ControlPlane;
        use cranelift_codegen::dominator_tree::DominatorTree;
        use cranelift_codegen::flowgraph::ControlFlowGraph;
        use cranelift_codegen::ir::{Function, InstructionData, Opcode, SourceLoc};
        use cranelift_codegen::{isa, Context};
        use cranelift_object::object::{self, Architecture, Object, ObjectSymbol};

        let build = crate::tests::in_memory_build(r#"
            fn perm_i(v: int32x4) -> int32x4 { return Simd.PermuteInt32(v, 2, 0, 3, 1); }
            fn perm_f(v: float32x4) -> float32x4 { return Simd.PermuteFloat32(v, 1, 3, 0, 1); }
            fn main() {
                let f = Simd.Float32x4(1.0, 2.0, 3.0, 4.0);
                let i = Simd.Int32x4(5, 6, 7, 8);
                Io.Println(Simd.Lane(perm_i(i), 0));
                Io.Println(Simd.LaneFloat32(perm_f(f), 0));
            }
        "#);
        let cases = [
            ("perm_i", types::I32X4, [8,9,10,11, 0,1,2,3, 12,13,14,15, 4,5,6,7], 0x72),
            ("perm_f", types::F32X4, [4,5,6,7, 12,13,14,15, 0,1,2,3, 4,5,6,7], 0x4d),
        ];
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        // An ISA lookup, not native feature discovery. The ordinary builder
        // creates the real product body; recompile that body for baseline x64.
        let baseline = isa::lookup(compiler.module.isa().triple().clone()).unwrap()
            .finish(settings::Flags::new(settings::builder())).unwrap();

        for (name, vector, expected_bytes, expected_imm) in cases {
            let key = format!("m{}::{name}", build.program.entry);
            let f = compiler.program.functions[&key].clone();
            let (id, sig) = compiler.funcs[&key].clone();
            let [param] = sig.params.as_slice() else { panic!("expected one native vector") };
            let [result] = sig.returns.as_slice() else { panic!("expected one returned vector") };
            assert_eq!(param.value_type, vector);
            assert_eq!(result.value_type, vector);
            let mut body = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
            let mut context = FunctionBuilderContext::new();
            let mut builder = FunctionBuilder::new(&mut body, &mut context);
            let mut state = FnState::new();
            compiler.compile_function_body(&mut builder, &mut state, &f, None).unwrap();
            let abort = state.cancel_block.expect("compiler default-return stub");
            builder.seal_all_blocks();
            builder.finalize(compiler.module.target_config());

            let cfg = ControlFlowGraph::with_function(&body);
            let dom = DominatorTree::with_function(&body, &cfg);
            let entry = body.layout.entry_block().unwrap();
            assert_eq!(body.layout.blocks().collect::<Vec<_>>(), [entry, abort]);
            assert!(dom.is_reachable(entry));
            assert!(!dom.is_reachable(abort) && cfg.pred_iter(abort).next().is_none());
            let stub: Vec<_> = body.layout.block_insts(abort).collect();
            let [zero, splat, stop] = stub.as_slice() else { panic!("wrong dead stub shape") };
            match (vector, &body.dfg.insts[*zero]) {
                (types::I32X4, InstructionData::UnaryImm { opcode: Opcode::Iconst, imm }) => {
                    assert_eq!(imm.bits(), 0);
                }
                (types::F32X4, InstructionData::UnaryIeee32 { opcode: Opcode::F32const, imm }) => {
                    assert_eq!(imm.bits(), 0);
                }
                _ => panic!("unexpected default return constant"),
            }
            assert_eq!(body.dfg.insts[*splat].opcode(), Opcode::Splat);
            assert_eq!(body.dfg.value_type(body.dfg.inst_results(*splat)[0]), vector);
            assert_eq!(body.dfg.inst_args(*splat), body.dfg.inst_results(*zero));
            assert_eq!(body.dfg.insts[*stop].opcode(), Opcode::Return);
            assert_eq!(body.dfg.inst_args(*stop), body.dfg.inst_results(*splat));

            let normal: Vec<_> = body.layout.block_insts(entry).collect();
            let [to_bytes, shuffle, from_bytes, finish] = normal.as_slice() else {
                panic!("expected only the register byte view, packed shuffle and return");
            };
            for bitcast in [*to_bytes, *from_bytes] {
                let InstructionData::LoadNoOffset { opcode: Opcode::Bitcast, flags, .. } = body.dfg.insts[bitcast] else {
                    panic!("missing actual packed bitcast");
                };
                assert_eq!(body.dfg.mem_flags[flags].explicit_endianness(), Some(Endianness::Little));
            }
            assert_eq!(body.dfg.inst_args(*to_bytes), body.dfg.block_params(entry));
            let byte_vector = body.dfg.inst_results(*to_bytes)[0];
            assert_eq!(body.dfg.value_type(byte_vector), types::I8X16);
            let InstructionData::Shuffle { imm, args, .. } = body.dfg.insts[*shuffle] else {
                panic!("missing real immediate shuffle");
            };
            assert_eq!(args, [byte_vector, byte_vector], "both internal inputs are the exact sole source");
            assert_eq!(body.dfg.immediates[imm].as_slice(), expected_bytes);
            assert_eq!(body.dfg.inst_args(*from_bytes), body.dfg.inst_results(*shuffle));
            let packed = body.dfg.inst_results(*from_bytes)[0];
            assert_eq!(body.dfg.value_type(packed), vector);
            assert_eq!(body.dfg.insts[*finish].opcode(), Opcode::Return);
            assert_eq!(body.dfg.inst_args(*finish), [packed]);

            // Tag the already checked live CLIF shuffle, not a replacement
            // machine leaf. The baseline emitter supplies the exact range of
            // instructions attributed to this mark, excluding other operations.
            let mark = SourceLoc::new(0x5349_4d44);
            assert!(body.layout.blocks().flat_map(|b| body.layout.block_insts(b))
                .all(|inst| body.srcloc(inst) != mark));
            body.set_srcloc(*shuffle, mark);

            let mut context = Context::for_function(body);
            let mut control = ControlPlane::default();
            let code = context.compile(baseline.as_ref(), &mut control).unwrap();
            assert!(code.buffer.relocs().is_empty(), "unexpected relocation in leaf");
            let tagged: Vec<_> = code.buffer.get_srclocs_sorted().iter()
                .filter(|r| r.loc.is_abs() && r.loc.as_abs() == mark)
                .collect();
            let [range] = tagged.as_slice() else {
                panic!("expected one baseline emission range tied to the actual shuffle");
            };
            let bytes = code.code_buffer()
                .get(range.start as usize .. range.end as usize)
                .expect("shuffle emission range belongs to the leaf");
            // Decode the entire single tagged instruction. SSE2 PSHUFD has
            // legacy 66 first, then optional REX.R/B (no W or X), 0F 70,
            // register-register ModRM and the complete lane selector.
            let (modrm, imm) = match bytes {
                [0x66, 0x0f, 0x70, modrm, imm] => (*modrm, *imm),
                [0x66, rex, 0x0f, 0x70, modrm, imm]
                    if matches!(*rex, 0x41 | 0x44 | 0x45) => (*modrm, *imm),
                _ => panic!("expected exactly one baseline register PSHUFD in its range: {bytes:02x?}"),
            };
            assert_eq!(modrm & 0xc0, 0xc0, "expected two registers, not memory");
            assert_eq!(imm, expected_imm, "wrong packed lane order");
        }

        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let (bytes, _, _, _) = compiler.compile().unwrap();
        let object = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(object.architecture(), Architecture::X86_64);
        for (name, _, _, _) in cases {
            let label = symbol_for(&format!("m{}::{name}", build.program.entry));
            assert!(object.symbols().any(|s| s.is_definition() && s.name().ok() == Some(label.as_str())));
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn float32_raw_bits_use_one_packed_bitcast_with_no_memory_or_float_operation() {
        use cranelift_codegen::dominator_tree::DominatorTree;
        use cranelift_codegen::flowgraph::ControlFlowGraph;
        use cranelift_codegen::ir::{Function, InstructionData, Opcode};
        use cranelift_object::object::{self, Architecture, Object, ObjectSymbol};

        let build = crate::tests::in_memory_build(r#"
            fn to_raw(v: float32x4) -> int32x4 { return Simd.Float32x4ToRawBits(v); }
            fn from_raw(v: int32x4) -> float32x4 { return Simd.Float32x4FromRawBits(v); }
            fn main() {
                let f = Simd.Float32x4(1.0, 2.0, 3.0, 4.0);
                let i = Simd.Int32x4(0, 1, -1, 2147483647);
                Io.Println(Simd.Lane(to_raw(f), 0));
                Io.Println(Simd.LaneFloat32(from_raw(i), 0));
            }
        "#);
        let cases = [
            ("to_raw", types::F32X4, types::I32X4),
            ("from_raw", types::I32X4, types::F32X4),
        ];
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        for (name, input, output) in cases {
            let key = format!("m{}::{name}", build.program.entry);
            let f = compiler.program.functions[&key].clone();
            let (id, sig) = compiler.funcs[&key].clone();
            let [param] = sig.params.as_slice() else { panic!("one native input") };
            let [result] = sig.returns.as_slice() else { panic!("one native output") };
            assert_eq!(param.value_type, input);
            assert_eq!(result.value_type, output);
            let mut body = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
            let mut context = FunctionBuilderContext::new();
            let mut builder = FunctionBuilder::new(&mut body, &mut context);
            let mut state = FnState::new();
            compiler.compile_function_body(&mut builder, &mut state, &f, None).unwrap();
            let abort = state.cancel_block.expect("known compiler default-return stub");
            builder.seal_all_blocks();
            builder.finalize(compiler.module.target_config());

            let cfg = ControlFlowGraph::with_function(&body);
            let dom = DominatorTree::with_function(&body, &cfg);
            let entry = body.layout.entry_block().unwrap();
            assert!(dom.is_reachable(entry));
            assert_ne!(abort, entry);
            assert!(!dom.is_reachable(abort) && cfg.pred_iter(abort).next().is_none());
            assert_eq!(body.layout.blocks().collect::<Vec<_>>(), [entry, abort]);
            // Only this identified dead compiler stub may have any other instructions.
            let stub: Vec<_> = body.layout.block_insts(abort).collect();
            let [zero, splat, stop] = stub.as_slice() else { panic!("unexpected stub shape") };
            match (output, &body.dfg.insts[*zero]) {
                (types::I32X4, InstructionData::UnaryImm { opcode: Opcode::Iconst, imm }) => {
                    assert_eq!(imm.bits(), 0);
                }
                (types::F32X4, InstructionData::UnaryIeee32 { opcode: Opcode::F32const, imm }) => {
                    assert_eq!(imm.bits(), 0);
                }
                _ => panic!("unexpected default result constant"),
            }
            assert_eq!(body.dfg.insts[*splat].opcode(), Opcode::Splat);
            assert_eq!(body.dfg.value_type(body.dfg.inst_results(*splat)[0]), output);
            assert_eq!(body.dfg.inst_args(*splat), body.dfg.inst_results(*zero));
            assert_eq!(body.dfg.insts[*stop].opcode(), Opcode::Return);
            assert_eq!(body.dfg.inst_args(*stop), body.dfg.inst_results(*splat));

            let normal: Vec<_> = body.layout.block_insts(entry).collect();
            let [reinterpret, finish] = normal.as_slice() else {
                panic!("expected exactly real register bitcast and return");
            };
            assert_eq!(body.dfg.insts[*reinterpret].opcode(), Opcode::Bitcast);
            assert_eq!(body.dfg.inst_args(*reinterpret), body.dfg.block_params(entry));
            let [packed] = body.dfg.inst_results(*reinterpret) else { panic!("one packed result") };
            assert_eq!(body.dfg.value_type(*packed), output);
            assert_eq!(body.dfg.insts[*finish].opcode(), Opcode::Return);
            assert_eq!(body.dfg.inst_args(*finish), [*packed]);
        }

        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let (bytes, _, _, _) = compiler.compile().unwrap();
        let object = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(object.architecture(), Architecture::X86_64);
        for (name, _, _) in cases {
            let label = symbol_for(&format!("m{}::{name}", build.program.entry));
            assert!(object.symbols().any(|s| s.is_definition() && s.name().ok() == Some(label.as_str())));
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn canonical_float_math_lowers_to_packed_word_selection_without_changing_plain_math() {
        use cranelift_codegen::control::ControlPlane;
        use cranelift_codegen::dominator_tree::DominatorTree;
        use cranelift_codegen::flowgraph::ControlFlowGraph;
        use cranelift_codegen::ir::{Function, Inst, InstructionData, Opcode, ValueDef};
        use cranelift_codegen::{isa, Context};
        use cranelift_object::object::{self, Architecture, Object, ObjectSymbol};

        fn def(body: &Function, value: Value, result_ty: ClType, opcode: Opcode) -> Inst {
            assert_eq!(body.dfg.value_type(value), result_ty);
            let ValueDef::Result(inst, _) = body.dfg.value_def(value) else {
                panic!("missing defining packed operation {opcode}");
            };
            assert_eq!(body.dfg.insts[inst].opcode(), opcode);
            inst
        }

        fn constant(body: &Function, value: Value, expected: u32) {
            let splat = def(body, value, types::I32X4, Opcode::Splat);
            let iconst = def(body, body.dfg.inst_args(splat)[0], types::I32, Opcode::Iconst);
            let InstructionData::UnaryImm { imm, .. } = body.dfg.insts[iconst] else {
                panic!("missing real SIMD constant");
            };
            assert_eq!(imm.bits(), i64::from(expected));
        }

        fn numeric_source(body: &Function, value: Value, opcode: Opcode) -> Inst {
            let to_float = def(body, value, types::F32X4, Opcode::Bitcast);
            let mask = def(body, body.dfg.inst_args(to_float)[0], types::I32X4, Opcode::Bitselect);
            let [predicate, positive_nan, original] = body.dfg.inst_args(mask) else {
                panic!("not a three-operand packed bitselect");
            };
            constant(body, *positive_nan, 0x7fc0_0000);
            let cmp = def(body, *predicate, types::I32X4, Opcode::Icmp);
            let InstructionData::IntCompare { cond, .. } = body.dfg.insts[cmp] else {
                panic!("expected unambiguous integer NaN test");
            };
            assert_eq!(cond, IntCC::SignedGreaterThan);
            let args = body.dfg.inst_args(cmp);
            constant(body, args[1], 0x7f80_0000);
            let masked = def(body, args[0], types::I32X4, Opcode::Band);
            let args = body.dfg.inst_args(masked);
            assert_eq!(args[0], *original, "predicate and else must use the same packed words");
            constant(body, args[1], 0x7fff_ffff);
            let to_words = def(body, *original, types::I32X4, Opcode::Bitcast);
            def(body, body.dfg.inst_args(to_words)[0], types::F32X4, opcode)
        }

        let build = crate::tests::in_memory_build(r#"
            fn add_plain(a: float32x4, b: float32x4) -> float32x4 {
                return Simd.AddFloat32(a, b);
            }
            fn mul_plain(a: float32x4, b: float32x4) -> float32x4 {
                return Simd.MulFloat32(a, b);
            }
            fn add_canonical(a: float32x4, b: float32x4) -> float32x4 {
                return Simd.AddFloat32Canonical(a, b);
            }
            fn mul_canonical(a: float32x4, b: float32x4) -> float32x4 {
                return Simd.MulFloat32Canonical(a, b);
            }
            fn sub_canonical(a: float32x4, b: float32x4) -> float32x4 {
                return Simd.SubFloat32Canonical(a, b);
            }
            fn div_canonical(a: float32x4, b: float32x4) -> float32x4 {
                return Simd.DivFloat32Canonical(a, b);
            }
            fn separate(a: float32x4, b: float32x4, c: float32x4) -> float32x4 {
                return Simd.AddFloat32Canonical(Simd.MulFloat32Canonical(a, b), c);
            }
            fn main() {
                let v = Simd.Float32x4(1.0, 2.0, 3.0, 4.0);
                Io.Println(Simd.LaneFloat32(add_plain(v, v), 0));
                Io.Println(Simd.LaneFloat32(mul_plain(v, v), 0));
                Io.Println(Simd.LaneFloat32(add_canonical(v, v), 0));
                Io.Println(Simd.LaneFloat32(mul_canonical(v, v), 0));
                Io.Println(Simd.LaneFloat32(sub_canonical(v, v), 0));
                Io.Println(Simd.LaneFloat32(div_canonical(v, v), 0));
                Io.Println(Simd.LaneFloat32(separate(v, v, v), 0));
            }
        "#);
        let cases = [
            ("add_plain", Opcode::Fadd, 0),
            ("mul_plain", Opcode::Fmul, 0),
            ("add_canonical", Opcode::Fadd, 1),
            ("mul_canonical", Opcode::Fmul, 1),
            ("sub_canonical", Opcode::Fsub, 1),
            ("div_canonical", Opcode::Fdiv, 1),
            ("separate", Opcode::Fadd, 2),
        ];
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let baseline = isa::lookup(compiler.module.isa().triple().clone())
            .unwrap()
            .finish(settings::Flags::new(settings::builder()))
            .unwrap();
        for (name, expected, masks) in cases {
            let key = format!("m{}::{name}", build.program.entry);
            let f = compiler.program.functions[&key].clone();
            let (id, sig) = compiler.funcs[&key].clone();
            assert_eq!(sig.params.len(), if masks == 2 { 3 } else { 2 });
            assert!(sig.params.iter().all(|p| p.value_type == types::F32X4));
            assert_eq!(sig.returns[0].value_type, types::F32X4);
            let mut body = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
            let mut context = FunctionBuilderContext::new();
            let mut builder = FunctionBuilder::new(&mut body, &mut context);
            let mut state = FnState::new();
            compiler.compile_function_body(&mut builder, &mut state, &f, None).unwrap();
            let abort = state.cancel_block.expect("ordinary backend abort stub");
            builder.seal_all_blocks();
            builder.finalize(compiler.module.target_config());

            // The ordinary compiler emits a default-return stub even when this
            // pure vector helper has no path to it. Prove the exact exception.
            let cfg = ControlFlowGraph::with_function(&body);
            let dom = DominatorTree::with_function(&body, &cfg);
            let entry = body.layout.entry_block().unwrap();
            assert_ne!(entry, abort);
            assert!(!dom.is_reachable(abort));
            assert!(cfg.pred_iter(abort).next().is_none());
            let abort_ops: Vec<_> = body.layout.block_insts(abort).collect();
            let [zero, splat, ret] = abort_ops.as_slice() else {
                panic!("unexpected code in unreachable default-return stub");
            };
            let InstructionData::UnaryIeee32 { opcode: Opcode::F32const, imm } = body.dfg.insts[*zero]
            else {
                panic!("default return does not construct an f32 zero");
            };
            assert_eq!(imm.bits(), 0, "default return must use positive zero");
            assert_eq!(body.dfg.insts[*splat].opcode(), Opcode::Splat);
            assert_eq!(body.dfg.value_type(body.dfg.inst_results(*splat)[0]), types::F32X4);
            assert_eq!(body.dfg.inst_args(*splat), body.dfg.inst_results(*zero));
            assert_eq!(body.dfg.insts[*ret].opcode(), Opcode::Return);
            assert_eq!(body.dfg.inst_args(*ret), body.dfg.inst_results(*splat));

            let mut returns = Vec::new();
            let mut selected = 0;
            let mut arithmetic = 0;
            for block in body.layout.blocks() {
                if block == abort {
                    continue;
                }
                assert!(dom.is_reachable(block), "unexpected second unreachable block");
                for inst in body.layout.block_insts(block) {
                    match body.dfg.insts[inst].opcode() {
                        Opcode::Extractlane | Opcode::Insertlane => panic!("FP kernel was scalarized"),
                        Opcode::Call | Opcode::CallIndirect => panic!("FP kernel called a helper"),
                        Opcode::Bitselect => selected += 1,
                        Opcode::Fadd | Opcode::Fsub | Opcode::Fmul | Opcode::Fdiv => arithmetic += 1,
                        Opcode::Return => returns.push(body.dfg.inst_args(inst)[0]),
                        _ => {}
                    }
                }
            }
            assert_eq!(selected, masks, "packed canonicalization is opt-in");
            assert_eq!(arithmetic, if masks == 2 { 2 } else { 1 });
            let [result] = returns.as_slice() else { panic!("expected a single real returned value") };
            if masks == 0 {
                def(&body, *result, types::F32X4, expected);
            } else {
                let operation = numeric_source(&body, *result, expected);
                if masks == 2 {
                    numeric_source(&body, body.dfg.inst_args(operation)[0], Opcode::Fmul);
                } else {
                    assert_eq!(body.dfg.inst_args(operation), body.dfg.block_params(entry));
                }
            }
            let packed_mnemonic = match expected {
                Opcode::Fsub => "subps",
                Opcode::Fdiv => "divps",
                _ => continue,
            };
            let mut context = Context::for_function(body);
            context.set_disasm(true);
            let code = context.compile(baseline.as_ref(), &mut ControlPlane::default()).unwrap();
            assert!(code.buffer.relocs().is_empty());
            let listing = code.vcode.as_deref().expect("baseline emitter listing");
            assert_eq!(listing.lines().filter(|line|
                line.split_ascii_whitespace().next() == Some(packed_mnemonic)
            ).count(), 1, "{listing}");
        }
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let (bytes, _, _, _) = compiler.compile().unwrap();
        let object = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(object.architecture(), Architecture::X86_64);
        for (name, _, _) in cases {
            let label = symbol_for(&format!("m{}::{name}", build.program.entry));
            assert!(object.symbols().any(|s| s.is_definition() && s.name().ok() == Some(label.as_str())));
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn float32_tail_accesses_are_bounded_before_any_payload_load_or_store() {
        assert_tail_memory_accesses(r#"
            fn read_tail(b: bytes, i: int32, n: int32) -> float32x4 {
                return Simd.LoadFloat32Tail(b, i, n);
            }
            fn write_tail(b: bytes, i: int32, n: int32, v: float32x4) {
                Simd.StoreFloat32Tail(b, i, n, v);
            }
            fn main() {
                let b = Bytes.New(17);
                let v = read_tail(b, 1, 4);
                write_tail(b, 1, 3, v);
            }
        "#, types::F32X4);
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn int32_tail_accesses_are_bounded_and_preserve_integer_registers() {
        assert_tail_memory_accesses(r#"
            fn read_tail(b: bytes, i: int32, n: int32) -> int32x4 {
                return Simd.LoadInt32Tail(b, i, n);
            }
            fn write_tail(b: bytes, i: int32, n: int32, v: int32x4) {
                Simd.StoreInt32Tail(b, i, n, v);
            }
            fn main() {
                let b = Bytes.New(17);
                let v = read_tail(b, 1, 4);
                write_tail(b, 1, 3, v);
            }
        "#, types::I32X4);
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    fn assert_tail_memory_accesses(source: &str, vector_type: ClType) {
        use cranelift_codegen::dominator_tree::DominatorTree;
        use cranelift_codegen::flowgraph::ControlFlowGraph;
        use cranelift_codegen::ir::{Block, Function, InstructionData, Opcode, ValueDef};
        use cranelift_object::object::{self, Architecture, Object, ObjectSymbol};

        let build = crate::tests::in_memory_build(source);
        let branches = |body: &Function, block: Block| {
            let last = body.layout.last_inst(block).expect("terminated prefix block");
            let InstructionData::Brif { blocks, .. } = body.dfg.insts[last] else {
                panic!("expected checked prefix branch in {block:?}");
            };
            blocks.map(|target| target.block(&body.dfg.value_lists))
        };

        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        for (name, writes) in [("read_tail", false), ("write_tail", true)] {
            let key = format!("m{}::{name}", build.program.entry);
            let f = compiler.program.functions[&key].clone();
            let (id, sig) = compiler.funcs[&key].clone();
            assert_eq!(sig.params.len(), if writes { 4 } else { 3 });
            assert!(sig.params[..3].iter().all(|param| param.value_type == types::I64));
            if writes {
                assert_eq!(sig.params[3].value_type, vector_type);
            } else {
                assert_eq!(sig.returns.len(), 1);
                assert_eq!(sig.returns[0].value_type, vector_type);
            }
            let mut body = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
            let mut context = FunctionBuilderContext::new();
            let mut builder = FunctionBuilder::new(&mut body, &mut context);
            compiler.compile_function_body(&mut builder, &mut FnState::new(), &f, None).unwrap();
            builder.seal_all_blocks();
            builder.finalize(compiler.module.target_config());

            let mut headers = Vec::new();
            let mut payloads = HashMap::new();
            for block in body.layout.blocks() {
                let mut accesses = Vec::new();
                for inst in body.layout.block_insts(block) {
                    if vector_type == types::I32X4 {
                        for &v in body.dfg.inst_args(inst).iter().chain(body.dfg.inst_results(inst)) {
                            assert!(!matches!(body.dfg.value_type(v), types::F32 | types::F64 | types::F32X4),
                                "signed prefix must not round trip through a float register");
                        }
                    }
                    let (value, addr, flags, offset, store) = match body.dfg.insts[inst] {
                        InstructionData::Load { arg, flags, offset, .. } => {
                            (body.dfg.inst_results(inst)[0], arg, flags, offset, false)
                        }
                        InstructionData::Store { args: [value, addr], flags, offset, .. } => {
                            (value, addr, flags, offset, true)
                        }
                        _ => continue,
                    };
                    let ty = body.dfg.value_type(value);
                    let offset = i32::from(offset);
                    let flags = body.dfg.mem_flags[flags];
                    if flags.explicit_endianness().is_none() {
                        assert!(!store && ty == types::I64 && matches!(offset, 0 | 8));
                        headers.push((block, offset));
                        continue;
                    }
                    assert_eq!(flags.explicit_endianness(), Some(Endianness::Little));
                    assert!(!flags.aligned() && !flags.notrap());
                    assert_eq!(store, writes);
                    let ValueDef::Result(add, _) = body.dfg.value_def(addr) else {
                        panic!("payload address not computed after checks");
                    };
                    assert_eq!(body.dfg.insts[add].opcode(), Opcode::Iadd);
                    accesses.push((ty, offset));
                }
                if !accesses.is_empty() {
                    assert!(payloads.insert(block, accesses).is_none());
                }
            }
            assert_eq!(headers.len(), 2, "no capacity header read");
            let len = headers.iter().find(|(_, off)| *off == 8).unwrap().0;
            let ptr = headers.iter().find(|(_, off)| *off == 0).unwrap().0;

            let [range_ok, invalid] = branches(&body, len);
            let [zero, positive] = branches(&body, range_ok);
            assert_eq!(positive, ptr, "zero must not even inspect the payload pointer");
            let [dispatch, missing] = branches(&body, ptr);
            assert_eq!(missing, invalid, "one common non-writing failure edge");
            assert!(!payloads.contains_key(&zero) && !payloads.contains_key(&invalid));

            let graph = ControlFlowGraph::with_function(&body);
            let dom = DominatorTree::with_function(&body, &graph);
            let mut next = dispatch;
            assert_eq!(payloads.len(), 4);
            for expected in [
                vec![(types::I32, 0)], vec![(types::I64, 0)],
                vec![(types::I64, 0), (types::I32, 8)], vec![(vector_type, 0)],
            ] {
                let block = if expected[0].0 == vector_type {
                    next
                } else {
                    let [access, rest] = branches(&body, next);
                    next = rest;
                    access
                };
                assert!(dom.dominates(dispatch, block, &body.layout));
                assert_eq!(payloads.remove(&block).expect("exact count access"), expected);
            }
            assert!(payloads.is_empty());
        }

        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let (bytes, _, _, _) = compiler.compile().unwrap();
        let object = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(object.architecture(), Architecture::X86_64);
        for name in ["read_tail", "write_tail"] {
            let symbol = symbol_for(&format!("m{}::{name}", build.program.entry));
            assert!(object.symbols().any(|s| s.is_definition() && s.name().ok() == Some(symbol.as_str())));
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn integer_mask_pipeline_lowers_to_vector_predicate_select_and_reduce() {
        use cranelift_codegen::ir::{Function, InstructionData, Opcode};
        use cranelift_object::object::{self, Architecture, Object, ObjectSection, ObjectSymbol, SymbolKind};

        let build = crate::tests::in_memory_build(r#"
            fn kernel(a: int32x4, b: int32x4, yes: int32x4, no: int32x4) -> uint32 {
                return Simd.MaskBits(Simd.SelectInt32(Simd.LessInt32(a, b), yes, no));
            }
            fn main() {
                let a = Simd.Int32x4(-1, 2, 0, 9);
                let b = Simd.Int32x4( 1, 2, 3, 4);
                Io.Println(kernel(a, b, a, b));
            }
        "#);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let key = format!("m{}::kernel", build.program.entry);
        let f = compiler.program.functions[&key].clone();
        let (id, sig) = compiler.funcs[&key].clone();
        assert_eq!(sig.params.len(), 4);
        assert!(sig.params.iter().all(|p| p.value_type == types::I32X4));
        assert_eq!(sig.returns[0].value_type, types::I64);
        let mut body = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
        let mut context = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut body, &mut context);
        compiler.compile_function_body(&mut builder, &mut FnState::new(), &f, None).unwrap();
        builder.seal_all_blocks();
        builder.finalize(compiler.module.target_config());

        let mut less = 0;
        let mut nonzero = 0;
        let mut selected = 0;
        let mut reduced = 0;
        for block in body.layout.blocks() {
            for inst in body.layout.block_insts(block) {
                let tys = || body.dfg.inst_args(inst).iter().map(|&v| body.dfg.value_type(v));
                match body.dfg.insts[inst].opcode() {
                    Opcode::Icmp => {
                        assert_eq!(tys().collect::<Vec<_>>(), [types::I32X4; 2]);
                        assert_eq!(body.dfg.value_type(body.dfg.inst_results(inst)[0]), types::I32X4);
                        let InstructionData::IntCompare { cond, .. } = body.dfg.insts[inst] else {
                            panic!("unexpected predicate representation");
                        };
                        match cond {
                            IntCC::SignedLessThan => less += 1,
                            IntCC::NotEqual => nonzero += 1,
                            _ => panic!("unexpected SIMD predicate: {cond:?}"),
                        }
                    }
                    Opcode::Bitselect => {
                        assert_eq!(tys().collect::<Vec<_>>(), [types::I32X4; 3]);
                        selected += 1;
                    }
                    Opcode::VhighBits => {
                        assert_eq!(tys().collect::<Vec<_>>(), [types::I32X4]);
                        assert_eq!(body.dfg.value_type(body.dfg.inst_results(inst)[0]), types::I32);
                        reduced += 1;
                    }
                    Opcode::Extractlane | Opcode::Insertlane => panic!("integer mask kernel scalarized"),
                    Opcode::Call => panic!("integer mask kernel must not call a helper or runtime"),
                    _ => {}
                }
            }
        }
        assert_eq!((less, nonzero, selected, reduced), (1, 2, 1, 1));

        // Compile a fresh object from the same checked kernel, not a
        // synthetic object based on the expected shape above.
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let (bytes, _, _, _) = compiler.compile().unwrap();
        let coff = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(coff.architecture(), Architecture::X86_64);
        let name = symbol_for(&key);
        let symbol = coff.symbols().find(|s| {
            s.is_definition() && s.kind() == SymbolKind::Text && s.name().ok() == Some(name.as_str())
        }).expect("checked kernel in object");
        let section_index = symbol.section_index().expect("kernel section");
        let section = coff.section_by_index(section_index).unwrap();
        let data = section.data().unwrap();
        let start = usize::try_from(symbol.address() - section.address()).unwrap();
        let next = coff.symbols().filter(|s| {
            s.is_definition() && s.kind() == SymbolKind::Text
                && s.section_index() == Some(section_index) && s.address() > symbol.address()
        }).map(|s| usize::try_from(s.address() - section.address()).unwrap())
            .min().unwrap_or(data.len());
        let code = &data[start..next];
        // Cranelift lowers I32X4 vhigh_bits to MOVMSKPS. Existing AVX
        // selection may choose the equivalent VEX encoding on this host.
        let register = |b: u8| b & 0xc0 == 0xc0;
        let legacy = code.windows(3).any(|w| w[..2] == [0x0f, 0x50] && register(w[2]));
        let vex2 = code.windows(4).any(|w| {
            w[0] == 0xc5 && w[1] & 7 == 0 && w[2] == 0x50 && register(w[3])
        });
        let vex3 = code.windows(5).any(|w| {
            w[0] == 0xc4 && w[1] & 0x1f == 1 && w[2] & 7 == 0
                && w[3] == 0x50 && register(w[4])
        });
        assert!(legacy || vex2 || vex3, "no packed mask extraction in the real kernel object");
    }

    #[test]
    fn float32x4_registers_remain_distinct_from_integer_and_private_sum_carriers() {
        let build = crate::tests::in_memory_build(r#"
            fn vector_sum(a: float32x4, b: float32x4) -> float32x4 {
                return Simd.AddFloat32(a, b);
            }
            fn integer(a: int32x4) -> int32x4 { return a; }
            fn wide(a: Option<uint64>) -> Option<uint64> { return a; }
            fn main() {
                let result = vector_sum(Simd.Float32x4(1.0, 2.0, 3.0, 4.0), Simd.Float32x4(1.0, 1.0, 1.0, 1.0));
                Io.Println(Simd.LaneFloat32(result, 3));
                integer(Simd.Int32x4(1, 2, 3, 4));
                wide(Option.Some(1 as uint64));
            }
        "#);
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        for (name, ty) in [
            ("vector_sum", types::F32X4),
            ("integer", types::I32X4),
            ("wide", types::I32X4),
        ] {
            let key = format!("m{}::{name}", build.program.entry);
            let sig = &compiler.funcs[&key].1;
            assert!(!sig.params.is_empty());
            assert!(sig.params.iter().all(|p| p.value_type == ty));
            assert_eq!(sig.returns[0].value_type, ty);
        }
        let (object, _, _, _) = compiler.compile().unwrap();
        assert!(!object.is_empty());
    }

    #[test]
    fn vector_abi_and_unaligned_memory_compile_to_an_object() {
        let source = r#"
            fn mix(a: int32x4, b: int32x4) -> int32x4 {
                return Simd.Sub(Simd.Mul(a, b), Simd.Add(a, b));
            }
            fn main() {
                let data = Bytes.New(17);
                let v = Simd.Int32x4(1, 2, 3, 4);
                Simd.Store(data, 1, mix(v, v));
                let loaded = Simd.Load(data, 1);
                Io.Println(Simd.Lane(loaded, 0));
                Io.Println(loaded == v);
                Io.Println(loaded);
            }
        "#;
        let build = crate::tests::in_memory_build(source);
        let key = format!("m{}::mix", build.program.entry);
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let sig = &compiler.funcs[&key].1;
        assert_eq!(sig.params.len(), 2);
        assert!(sig.params.iter().all(|p| p.value_type == types::I32X4));
        assert_eq!(sig.returns[0].value_type, types::I32X4);
        let (object, _, _, _) = compiler.compile().unwrap();
        assert!(!object.is_empty());
    }

    #[test]
    fn simd_uses_the_checked_lane_not_the_source_literal() {
        let mut build = crate::tests::in_memory_build(
            "fn main() { Io.Println(Simd.Lane(Simd.Int32x4(1, 2, 3, 4), 2)); }",
        );
        // A malformed IR immediate must be rejected before reaching Cranelift,
        // not silently repaired by re-reading the valid literal in the AST.
        let project = std::sync::Arc::make_mut(&mut build.program);
        let lane = project.resolutions.iter_mut().find_map(|res| match res {
            Res::Simd { op: SimdOp::Lane(index) } => Some(index),
            _ => None,
        }).expect("the checker must resolve the SIMD instruction");
        assert_eq!(*lane, 2);
        *lane = 4;
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        assert!(compiler.compile().unwrap_err().contains("Simd.Lane"));
    }

    #[test]
    fn layout_operands_retain_calls_without_retaining_a_simd_runtime() {
        let build = crate::tests::in_memory_build(r#"
            fn make_vector() -> int32x4 { return Simd.Int32x4(1, 2, 3, 4); }
            fn main() {
                Io.Println(Simd.SizeOf(make_vector()));
                Io.Println(Simd.AlignOf(make_vector()));
            }
        "#);
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let key = format!("m{}::make_vector", build.program.entry);
        assert_eq!(
            compiler.retained_by[&key],
            RetainedBy::Caller(build.program.main_key().unwrap()),
        );
        assert_eq!(compiler.retained_by.len(), 2);
        let (object, _, _, _) = compiler.compile().unwrap();
        let prefix = b"wang_simd";
        assert!(!object.windows(prefix.len()).any(|s| s == prefix));
    }

    #[test]
    fn simd_pruning_checks_reachable_instructions_only() {
        for (entry, rejected) in [("use_vector();", true), ("", false)] {
            let mut build = crate::tests::in_memory_build(&format!(
                "fn use_vector() {{ let v = Simd.Int32x4(1, 2, 3, 4); }} fn main() {{ {entry} }}"
            ));
            build.prune_modules(&HashSet::from(["SiMd".to_string()]));
            let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
            if rejected {
                let err = compiler.compile().unwrap_err();
                assert!(err.contains("builtin module `simd` is pruned"), "{err}");
                assert!(err.contains("Simd.Int32x4"), "{err}");
            } else {
                assert_eq!(compiler.retained_by.len(), 1);
                compiler.compile().unwrap();
            }
        }
    }

    #[test]
    fn vector_cannot_be_lowered_to_a_runtime_slot() {
        let ty = Type::List(Box::new(Type::Int32x4));
        assert!(cl_type(&ty).unwrap_err().contains("int32x4"));
        let nested = Type::Map(Box::new(Type::Str), Box::new(ty));
        assert!(cl_type(&nested).unwrap_err().contains("int32x4"));
    }
}
