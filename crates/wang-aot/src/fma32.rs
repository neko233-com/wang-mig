//! Lower one shared exact binary32 recipe to a private integer helper.
use super::*;
use wang_core::ir::{fma32_recipe, Fma32, Fma32Words};

struct ClifWords<'b, 'f>(&'b mut FunctionBuilder<'f>);

impl Fma32Words for ClifWords<'_, '_> {
    type Word = Value;

    fn word(&mut self, n: u64) -> Value { self.0.ins().iconst(types::I64, n as i64) }
    fn add(&mut self, a: Value, b: Value) -> Value { self.0.ins().iadd(a, b) }
    fn sub(&mut self, a: Value, b: Value) -> Value { self.0.ins().isub(a, b) }
    fn mul(&mut self, a: Value, b: Value) -> Value { self.0.ins().imul(a, b) }
    fn and(&mut self, a: Value, b: Value) -> Value { self.0.ins().band(a, b) }
    fn or(&mut self, a: Value, b: Value) -> Value { self.0.ins().bor(a, b) }
    fn xor(&mut self, a: Value, b: Value) -> Value { self.0.ins().bxor(a, b) }
    fn shl(&mut self, a: Value, n: Value) -> Value { self.0.ins().ishl(a, n) }
    fn shr(&mut self, a: Value, n: Value) -> Value { self.0.ins().ushr(a, n) }
    fn clz(&mut self, a: Value) -> Value { self.0.ins().clz(a) }
    fn eq(&mut self, a: Value, b: Value) -> Value {
        let b = self.0.ins().icmp(IntCC::Equal, a, b);
        self.0.ins().uextend(types::I64, b)
    }
    fn lt(&mut self, a: Value, b: Value) -> Value {
        let b = self.0.ins().icmp(IntCC::UnsignedLessThan, a, b);
        self.0.ins().uextend(types::I64, b)
    }
    fn choose(&mut self, flag: Value, yes: Value, no: Value) -> Value {
        let flag = self.0.ins().ireduce(types::I8, flag);
        self.0.ins().select(flag, yes, no)
    }
}

// No valid result uses a noncanonical NaN word. The private return carrier
// thus reports an internal proof mismatch without a second Win64 ABI result.
const INVALID_CARRIER: u64 = 0x7ff8_0000_0000_0001;

impl AotCompiler<'_> {
    pub(super) fn emit_fma32(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        args: &[Expr],
    ) -> Result<Value, String> {
        self.require_builtin_module(Fma32::MODULE, Fma32::NAME)?;
        let [a, b, c] = args else { return Err("AOT invalid checked Fma32 arity".into()) };
        for arg in [a, b, c] {
            if self.expr_type(arg.id)? != Fma32::ty() {
                return Err("AOT invalid checked Fma32 operand type".into());
            }
        }
        let mut words = [None; 3];
        for (slot, arg) in words.iter_mut().zip([a, b, c]) {
            let value = self.expr(builder, state, arg)?;
            if builder.func.dfg.value_type(value) != types::F64 {
                return Err("AOT invalid checked Fma32 carrier type".into());
            }
            *slot = Some(builder.ins().bitcast(types::I64, MemFlagsData::new(), value));
        }
        let [Some(a), Some(b), Some(c)] = words else { return Err("AOT incomplete Fma32 operands".into()) };
        let helper = self.fma32_helper()?;
        let callee = self.module.declare_func_in_func(helper, builder.func);
        let call = builder.ins().call(callee, &[a, b, c]);
        let bits = builder.inst_results(call)[0];
        let invalid = builder.ins().icmp_imm_s(IntCC::Equal, bits, INVALID_CARRIER as i64);
        self.numeric_guard(
            builder, state, invalid, NumericTrap::InvalidFma32Carrier, types::F64,
            |builder| builder.ins().bitcast(types::F64, MemFlagsData::new(), bits),
        )
    }

    fn fma32_helper(&mut self) -> Result<FuncId, String> {
        if let Some(id) = self.fma32_id {
            return Ok(id);
        }
        let mut sig = Signature::new(self.call_conv);
        sig.params.extend([AbiParam::new(types::I64); 3]);
        sig.returns.push(AbiParam::new(types::I64));
        let id = self.module.declare_function("wang_local_fma32_exact_v1", Linkage::Local, &sig)
            .map_err(|error| format!("cannot declare private Fma32 helper: {error}"))?;
        let mut ctx = Context::new();
        ctx.func = cranelift_codegen::ir::Function::with_name_signature(
            UserFuncName::user(0, id.as_u32()), sig,
        );
        let mut fc = FunctionBuilderContext::new();
        {
            let mut builder = FunctionBuilder::new(&mut ctx.func, &mut fc);
            let entry = builder.create_block();
            builder.append_block_params_for_function_params(entry);
            builder.switch_to_block(entry);
            builder.seal_block(entry);
            let &[a, b, c] = builder.block_params(entry) else {
                return Err("AOT invalid private Fma32 signature".into());
            };
            let (bits, valid) = fma32_recipe(&mut ClifWords(&mut builder), [a, b, c]);
            let valid = builder.ins().ireduce(types::I8, valid);
            let rejected = builder.ins().iconst(types::I64, INVALID_CARRIER as i64);
            let out = builder.ins().select(valid, bits, rejected);
            builder.ins().return_(&[out]);
            builder.finalize(self.module.target_config());
        }
        self.module.define_function(id, &mut ctx)
            .map_err(|error| format!("cannot define private Fma32 helper: {error:?}"))?;
        self.fma32_id = Some(id);
        Ok(id)
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod tests {
    use super::*;
    use cranelift_object::object::{self, Object, ObjectSymbol, SymbolScope};

    #[test]
    fn one_local_integer_helper_and_no_float_fma_imports() {
        // Two reachable Fma32 sites, one in the wider result context.
        let build = crate::tests::in_memory_build(include_str!(
            "../../../tests/CheckedBinary32Fma.test.wang"
        ));
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let (bytes, _, _, _) = compiler.compile().unwrap();
        let object = object::File::parse(bytes.as_slice()).unwrap();
        let helpers: Vec<_> = object.symbols().filter(|symbol| {
            symbol.name().ok() == Some("wang_local_fma32_exact_v1")
        }).collect();
        assert_eq!(helpers.len(), 1);
        assert!(helpers[0].is_definition() && helpers[0].scope() == SymbolScope::Compilation);
        assert!(!object.symbols().any(|symbol| {
            symbol.is_undefined() && symbol.name().is_ok_and(|name| {
                matches!(name.trim_start_matches('_'), "fma" | "fmaf" | "imp_fma" | "imp_fmaf")
            })
        }), "Fma32 does not import a host FMA");
    }
}
