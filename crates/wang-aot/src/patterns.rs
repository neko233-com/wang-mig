//! Lower match to branches, not select: guards, calls and indexed reads can
//! have effects and an unmatched list may be shorter than either end pattern.
use super::*;
use cranelift_codegen::ir::TrapCode;
use wang_core::ir::{PatternIndex, PatternLength, PatternPlan};

fn require(builder: &mut FunctionBuilder, test: Value, miss: Block) {
    let pass = builder.create_block();
    builder.ins().brif(test, pass, &[], miss, &[]);
    builder.switch_to_block(pass);
}

impl AotCompiler<'_> {
    fn pattern_test(
        &mut self, builder: &mut FunctionBuilder, state: &mut FnState,
        subject: Value, ty: &Type, pattern: PatternPlan<'_>, miss: Block,
    ) -> Result<(), String> {
        match pattern {
            PatternPlan::Any => {}
            PatternPlan::InlineSum(variant, _) => {
                let layout = ty.option_reference_layout()
                    .or_else(|| ty.direct_inline_sum())
                    .filter(|sum| sum.family() == variant.family())
                    .ok_or("AOT invalid checked inline-sum pattern")?;
                let matched = if layout.has_owned_payload() {
                    self.result_matches(builder, subject, variant)?
                } else {
                    inline_sum::is_variant(builder, layout, subject, variant)
                };
                require(builder, matched, miss);
            }
            PatternPlan::PayloadCase(case, _) => {
                self.require_payload_module(case)?;
                if !matches!(ty, Type::PayloadEnum(key) if key == case.enum_key()) {
                    return Err("invalid checked named enum case".into());
                }
                let tag = builder.ins().band_imm_u(subject, case.tag_mask() as i64);
                let matched = builder.ins().icmp_imm_s(IntCC::Equal, tag, case.tag_word() as i64);
                require(builder, matched, miss);
            }
            PatternPlan::Constant(e) => {
                let expected = self.expr(builder, state, e)?;
                let equal = self.binary(builder, state, subject, ty, BinOp::Eq, expected, ty, false)?;
                if state.temps.remove(&expected) {
                    self.free_rt(builder, expected);
                }
                require(builder, equal, miss);
            }
            PatternPlan::Sequence(sequence) => {
                let elem = match ty {
                    Type::Array(t) | Type::List(t) | Type::ReadOnlyList(t) => t.as_ref(),
                    other => return Err(format!("AOT cannot match a list pattern against {other}")),
                };
                let len = self.call_runtime(builder, self.runtime.list_len, &[subject])
                    .ok_or("AOT list_len returned no length")?;
                let (comparison, count) = match sequence.length() {
                    PatternLength::Exactly(count) => (IntCC::Equal, count),
                    PatternLength::AtLeast(count) => (IntCC::UnsignedGreaterThanOrEqual, count),
                };
                let fits = builder.ins().icmp_imm_s(comparison, len, count as i64);
                require(builder, fits, miss);
                for (index, part) in sequence.parts() {
                    let index = match index {
                        PatternIndex::FromStart(index) => builder.ins().iconst(types::I64, index as i64),
                        PatternIndex::FromEnd(offset) => builder.ins().iadd_imm_s(len, -(offset as i64)),
                    };
                    let slot = self.call_runtime(builder, self.runtime.list_get, &[subject, index])
                        .ok_or("AOT list_get returned no slot")?;
                    let item = self.value_from_slot(builder, slot, elem);
                    self.pattern_test(builder, state, item, elem, part, miss)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn match_value(
        &mut self, builder: &mut FunctionBuilder, state: &mut FnState,
        plan: MatchPlan<'_>, result_ty: &Type,
    ) -> Result<Value, String> {
        let ct = self.register_type(result_ty)?.ok_or("AOT match requires a result value")?;
        let subject = plan.subject;
        let ty = self.expr_type(subject.id)?;
        let input = self.expr(builder, state, subject)?;
        let owned_subject_from = state.drops.len();
        let owned_result_subject = ty.direct_inline_sum().is_some_and(|l| l.has_owned_payload());
        let owns_subject = ty.owns_rc_handle() || owned_result_subject;
        let subject_op = drop_op(&ty).unwrap_or(222);
        let input = if owns_subject {
            let retained = self.own_result(builder, subject, input, subject_op)?;
            state.drops.push(Cleanup::Fixed(retained, subject_op));
            retained
        } else { input };
        let join = builder.create_block();
        builder.append_block_param(join, ct.ir());
        let mut fresh = matches!(result_ty, Type::Str);
        let mut fallback = false;
        for arm in plan.arms() {
            let miss = builder.create_block();
            self.pattern_test(builder, state, input, &ty, arm.pattern, miss)?;
            let binding_from = state.drops.len();
            let bound = if let PatternPlan::InlineSum(variant, Some(name)) = arm.pattern {
                let layout = ty.option_reference_layout()
                    .or_else(|| ty.direct_inline_sum())
                    .ok_or("AOT checked sum pattern has no layout")?;
                let payload_ty = ty.option_reference_payload_type()
                    .or_else(|| layout.payload_type(variant))
                    .ok_or("AOT checked sum pattern has no payload type")?;
                let payload = if layout.has_owned_payload() {
                    let (raw, codec) = self.result_payload_typed(builder, layout, input, variant)?;
                    if codec.is_owned() {
                        self.call_runtime(builder, self.runtime.result_clone_payload, &[raw])
                            .ok_or("AOT Result pattern payload clone failed")?
                    } else { raw }
                } else if layout.owns_rc() {
                    // Only the Some branch reaches this point. A fresh local
                    // owner is destroyed on both an arm hit and a guard miss.
                    let retained = self.own(builder, 221, input, None);
                    state.drops.push(Cleanup::Fixed(retained, 222));
                    retained
                } else {
                    inline_sum::payload(builder, layout, input, variant)?.0
                };
                let ct = cl_type(&payload_ty)?.ok_or("AOT checked sum pattern has no payload register")?;
                state.push_scope();
                let slot = state.bind_typed(builder, name, ct, payload_ty);
                builder.def_var(slot, payload);
                true
            } else if let PatternPlan::PayloadCase(case, Some(name)) = arm.pattern {
                let ty = case.lane().ty().ok_or("checked unit case has no payload")?;
                let ct = cl_type(&ty)?.ok_or("checked named case has no payload register")?;
                let payload = if ty == Type::Bool {
                    // The matched case has proved that the low byte is 0 or 1.
                    builder.ins().ireduce(types::I8, input)
                } else {
                    Self::normalize_number(builder, input, &ty)
                };
                state.push_scope();
                let slot = state.bind_typed(builder, name, ct, ty);
                builder.def_var(slot, payload);
                true
            } else {
                false
            };
            if let Some(guard) = arm.guard {
                let condition = self.expr(builder, state, guard)?;
                let pass = self.as_bool(builder, condition);
                if binding_from < state.drops.len() {
                    let rejected = builder.create_block();
                    require(builder, pass, rejected);
                    let accepted = builder.current_block().expect("checked guard success");
                    builder.switch_to_block(rejected);
                    self.cleanup(builder, state, binding_from);
                    builder.ins().jump(miss, &[]);
                    builder.switch_to_block(accepted);
                } else {
                    require(builder, pass, miss);
                }
            }
            let raw = self.expr(builder, state, arm.result)?;
            fresh &= state.temps.remove(&raw);
            let result = if let Some(op) = drop_op(result_ty) {
                self.own_result(builder, arm.result, raw, op)?
            } else if ct == ClTy::F64 {
                self.adapt_typed_operand(builder, arm.result, raw, ct.ir())?
            } else {
                self.coerce(builder, raw, ct)
            };
            self.cleanup(builder, state, binding_from);
            state.drops.truncate(binding_from);
            if bound { state.pop_scope(); }
            builder.ins().jump(join, &[BlockArg::Value(result)]);
            if arm.is_fallback() {
                fallback = true;
                break;
            }
            builder.switch_to_block(miss);
        }
        if !fallback {
            // Checked finite domains cannot miss. Never execute the last
            // result unconditionally if a foreign value violates that invariant.
            if owns_subject { self.cleanup(builder, state, owned_subject_from); }
            builder.ins().trap(TrapCode::unwrap_user(1));
        }
        builder.switch_to_block(join);
        if state.temps.remove(&input) { self.free_rt(builder, input); }
        if owns_subject {
            self.cleanup(builder, state, owned_subject_from);
            state.drops.truncate(owned_subject_from);
        } else if let Some(op) = drop_op(&ty) {
            if matches!(subject.kind, ExprKind::Call { .. } | ExprKind::Match { .. }) {
                self.own(builder, op, input, None);
            }
        }
        let result = builder.block_params(join)[0];
        if fresh { state.temps.insert(result); }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owned_weak_option_uses_one_private_handle_without_a_wrapper() {
        let build = crate::tests::in_memory_build(r#"
            pub fn upgrade(weak: Weak<int64>) -> Option<rc<int64>> { return weak.Upgrade(); }
            pub fn relay(value: Option<rc<int64>>) -> Option<rc<int64>> { return value; }
            fn main() -> int32 {
                let owner: Rc<int64> = Rc.New(42);
                let weak = owner.Downgrade();
                return match (relay(upgrade(weak))) {
                    Option.Some(_) => 0,
                    Option.None() => 1,
                };
            }
        "#);
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        for name in ["upgrade", "relay"] {
            let (id, signature) = &compiler.funcs[&format!("m0::{name}")];
            assert_eq!(signature.params[0].value_type, types::I64);
            assert_eq!(signature.returns[0].value_type, types::I64);
            assert_eq!(compiler.module.declarations().get_function_decl(*id).linkage, Linkage::Local);
        }
        let (object, _, _, _) = compiler.compile().unwrap();
        for name in ["malloc", "wang_rt_alloc", "wang_obj_new", "wang_list_new"] {
            assert!(!object.windows(name.len()).any(|part| part == name.as_bytes()), "{name}");
        }
    }

    #[test]
    fn class_weak_option_uses_one_private_handle_without_wrapper() {
        let build = crate::tests::in_memory_build(r#"
            class Boxed { n: int32; }
            pub fn upgrade(weak: Weak<Boxed>) -> Option<Rc<Boxed>> { return weak.Upgrade(); }
            pub fn relay(value: Option<Rc<Boxed>>) -> Option<Rc<Boxed>> { return value; }
            fn main() -> int32 {
                let owner = Rc.New(new Boxed { n: 7 });
                let weak = owner.Downgrade();
                return match (relay(upgrade(weak))) {
                    Option.Some(_) => 0,
                    Option.None() => 1,
                };
            }
        "#);
        let compiler = AotCompiler::new(
            &build, false, None, Vec::new(), false,
        ).unwrap();
        for name in ["upgrade", "relay"] {
            let (id, signature) = &compiler.funcs[&format!("m0::{name}")];
            assert_eq!(signature.params[0].value_type, types::I64);
            assert_eq!(signature.returns[0].value_type, types::I64);
        }
        let (object, _, _, _) = compiler.compile().unwrap();
        // The class object itself legitimately allocates via `wang_obj_new`;
        // the assertion only guards against an extra option-carrier wrapper.
        for name in ["malloc", "wang_rt_alloc", "wang_list_new"] {
            assert!(!object.windows(name.len()).any(|part| part == name.as_bytes()), "{name}");
        }
    }

    #[test]
    fn full_width_result_and_propagation_use_private_win64_registers() {
        let build = crate::tests::in_memory_build(r#"
            pub fn widen(input: Result<uint32, int32>) -> Result<uint64, int32> {
                return Result.Ok(Result.Try(input));
            }
            pub fn narrow(input: Result<uint64, int32>) -> Result<uint32, int32> {
                let value = Result.Try(input);
                return Result.Ok(value as uint32);
            }
            pub fn relay(input: Result<uint64, int32>) -> Result<uint64, int32> {
                return match (input) {
                    Result.Ok(raw) => Result.Ok(raw),
                    Result.Error(code) => Result.Error(code),
                };
            }
            fn main() -> int32 {
                let all: Result<uint64, int32> = Result.Ok((-1) as uint64);
                let error: Result<uint64, int32> = Result.Error(-2147483648);
                let packed: Result<uint32, int32> = Result.Error(-2147483648);
                if (widen(packed) != error || narrow(error) != packed) { return 2; }
                if (relay(all) == all) { return 0; }
                return 1;
            }
        "#);
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        for (name, input, output) in [
            ("widen", types::I64, types::I32X4),
            ("narrow", types::I32X4, types::I64),
            ("relay", types::I32X4, types::I32X4),
        ] {
            let (id, signature) = &compiler.funcs[&format!("m0::{name}")];
            assert_eq!(signature.params.len(), 1);
            assert_eq!(signature.returns.len(), 1);
            assert_eq!(signature.params[0].value_type, input);
            assert_eq!(signature.returns[0].value_type, output);
            assert_eq!(compiler.module.declarations().get_function_decl(*id).linkage, Linkage::Local);
        }
        let (object, _, _, _) = compiler.compile().unwrap();
        for name in ["malloc", "wang_rt_alloc", "wang_obj_new", "wang_list_new", "wang_ownership"] {
            assert!(!object.windows(name.len()).any(|part| part == name.as_bytes()), "{name}");
        }
    }

    #[test]
    fn full_width_option_uses_the_private_nonboxed_win64_carrier() {
        let build = crate::tests::in_memory_build(r#"
            pub fn relay(input: Option<uint64>, fallback: uint64) -> Option<uint64> {
                return match (input) {
                    Option.Some(value) => Option.Some(value),
                    Option.None() => Option.Some(fallback),
                };
            }
            fn main() -> int32 {
                let full: uint64 = (-1) as uint64;
                let none: Option<uint64> = Option.None();
                let forwarded = relay(none, full);
                if (forwarded == none) { return 3; }
                return match (forwarded) {
                    Option.Some(value) if (value == full) => 0,
                    Option.Some(_) => 1,
                    Option.None() => 2,
                };
            }
        "#);
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        let (relay, signature) = &compiler.funcs["m0::relay"];
        assert_eq!(signature.params[0].value_type, types::I32X4);
        assert_eq!(signature.params[1].value_type, types::I64);
        assert_eq!(signature.returns.len(), 1);
        assert_eq!(signature.returns[0].value_type, types::I32X4);
        assert_eq!(compiler.module.declarations().get_function_decl(*relay).linkage, Linkage::Local);
        let (object, _, _, _) = compiler.compile().unwrap();
        for name in ["malloc", "wang_rt_alloc", "wang_obj_new", "wang_list_new", "wang_ownership"] {
            assert!(!object.windows(name.len()).any(|part| part == name.as_bytes()), "{name}");
        }
    }

    #[test]
    fn heterogeneous_sum_calls_keep_one_native_word_each() {
        let build = crate::tests::in_memory_build(r#"
            pub fn combine(left: Option<uint32>, right: Result<int8, uint32>) -> Result<bool, uint32> {
                return match (right) {
                    Result.Ok(signed) => Result.Ok(signed < 0),
                    Result.Error(unsigned) => Result.Error(unsigned),
                };
            }
            fn main() -> int32 {
                let wide: Option<uint32> = Option.Some(4294967295);
                return match (combine(wide, Result.Ok(-128))) {
                    Result.Ok(flag) if (flag) => 0,
                    Result.Ok(_) => 1,
                    Result.Error(_) => 2,
                };
            }
        "#);
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let (function, sig) = &compiler.funcs["m0::combine"];
        assert_eq!(sig.params.len(), 2);
        assert!(sig.params.iter().all(|arg| arg.value_type == types::I64));
        assert_eq!(sig.returns.len(), 1);
        assert_eq!(sig.returns[0].value_type, types::I64);
        assert_eq!(compiler.module.declarations().get_function_decl(*function).linkage, Linkage::Local);
        let (object, _, _, _) = compiler.compile().unwrap();
        for name in ["malloc", "wang_obj_new", "wang_obj_set", "wang_list_new", "wang_ownership"] {
            assert!(!object.windows(name.len()).any(|part| part == name.as_bytes()), "{name}");
        }
    }

    #[test]
    fn int32_result_calls_are_scalar_local_symbols_without_boxing_imports() {
        let build = crate::tests::in_memory_build(r#"
            pub fn relay(value: Result<int32, int32>) -> Result<int32, int32> { return value; }
            fn choose(ok: bool) -> Result<int32, int32> {
                if (ok) { return Result.Ok(-2147483648); }
                return Result.Error(2147483647);
            }
            fn main() -> int32 {
                return match (relay(choose(true))) {
                    Result.Ok(payload) if (payload < 0) => 0,
                    Result.Ok(_) => 1,
                    Result.Error(_) => 2,
                };
            }
        "#);
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let (func, signature) = &compiler.funcs["m0::relay"];
        assert_eq!(signature.params.len(), 1);
        assert_eq!(signature.returns.len(), 1);
        assert_eq!(signature.params[0].value_type, types::I64);
        assert_eq!(signature.returns[0].value_type, types::I64);
        assert_eq!(compiler.module.declarations().get_function_decl(*func).linkage, Linkage::Local);
        let (object, _, _, _) = compiler.compile().unwrap();
        for name in ["malloc", "wang_obj_new", "wang_obj_set", "wang_list_new", "wang_ownership"] {
            assert!(!object.windows(name.len()).any(|part| part == name.as_bytes()), "{name}");
        }
    }

    #[test]
    fn bool_option_calls_are_scalar_local_symbols_without_boxing_imports() {
        let build = crate::tests::in_memory_build(r#"
            pub fn relay(value: Option<bool>) -> Option<bool> { return value; }
            fn choose(x: bool) -> Option<bool> {
                if (x) { return Option.Some(false); }
                return Option.None();
            }
            fn main() -> int32 {
                return match (relay(choose(true))) {
                    Option.Some(payload) if (!payload) => 0,
                    Option.Some(_) => 1,
                    Option.None() => 2,
                };
            }
        "#);
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let (func, signature) = &compiler.funcs["m0::relay"];
        assert_eq!(signature.params[0].value_type, types::I64);
        assert_eq!(signature.returns[0].value_type, types::I64);
        assert_eq!(compiler.module.declarations().get_function_decl(*func).linkage, Linkage::Local);
        let (object, _, _, _) = compiler.compile().unwrap();
        for name in ["malloc", "wang_obj_new", "wang_obj_set", "wang_list_new", "wang_ownership"] {
            assert!(!object.windows(name.len()).any(|part| part == name.as_bytes()), "{name}");
        }
    }
}
