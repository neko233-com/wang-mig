//! Native engine FFI: keep raw addresses unboxed. Never reinterpret Wang
//! strings, collections or other object handles as native pointers.
use super::*;

impl AotCompiler<'_> {
    fn supports_pointer_abi(&self) -> bool {
        let target = self.module.isa().triple();
        match target.operating_system {
            OperatingSystem::Windows => self.call_conv == CallConv::WindowsFastcall
                && target.architecture == target_lexicon::Architecture::X86_64,
            OperatingSystem::Linux | OperatingSystem::Darwin(_) | OperatingSystem::MacOSX(_) =>
                self.module.target_config().pointer_type() == types::I64,
            _ => false,
        }
    }

    // An extern has no Wang body. Emit a real ABI adapter instead of falling
    // through the ordinary function epilogue (which returns a zero value).
    pub(super) fn compile_extern(
        &mut self,
        builder: &mut FunctionBuilder,
        entry: Block,
        f: &FnDef,
    ) -> Result<(), String> {
        let dll = f
            .dll
            .as_ref()
            .ok_or_else(|| format!("extern function `{}` is not bound by the host", f.name))?;
        if !self.supports_pointer_abi() || is_method_key(&f.key) {
            return Err(format!("AOT unsupported extern binding for {}", f.name));
        }
        wang_core::ffi::validate_dll_signature(f)?;
        let mut sig = Signature::new(self.call_conv);
        let mut values = Vec::with_capacity(f.params.len());
        for (i, (_, ty)) in f.params.iter().enumerate() {
            let abi = scalar_abi(ty)?;
            sig.params.push(AbiParam::new(abi));
            let v = builder.block_params(entry)[i];
            values.push(match abi {
                types::I64 | types::F64 => v,
                types::F32 => builder.ins().fdemote(abi, v),
                _ => builder.ins().ireduce(abi, v),
            });
        }
        if f.ret != Type::Void {
            sig.returns.push(AbiParam::new(scalar_abi(&f.ret)?));
        }
        let library = self.make_c_str(builder, dll.as_bytes())?;
        let symbol = self.make_c_str(builder, f.name.as_bytes())?;
        let target = if self.module.isa().triple().operating_system == OperatingSystem::Windows {
            let resolver = self.runtime.ffi_resolve_typed_utf8
                .ok_or("AOT typed UTF-8 DLL resolver is unavailable")?;
            let library_len = builder.ins().iconst(types::I64, dll.len() as i64);
            let symbol_len = builder.ins().iconst(types::I64, f.name.len() as i64);
            self.call_runtime(builder, resolver, &[library, library_len, symbol, symbol_len])
        } else {
            self.call_runtime(builder, self.runtime.ffi_resolve, &[library, symbol])
        }.ok_or("AOT DLL resolver returned no address")?;
        let signature = builder.import_signature(sig);
        let call = builder.ins().call_indirect(signature, target, &values);
        if let Some(&raw) = builder.inst_results(call).first() {
            let result = match builder.func.dfg.value_type(raw) {
                types::I64 | types::F64 => raw,
                types::F32 => builder.ins().fpromote(types::F64, raw),
                _ if matches!(f.ret, Type::Int(_)) => builder.ins().sextend(types::I64, raw),
                _ => builder.ins().uextend(types::I64, raw),
            };
            builder.ins().return_(&[result]);
        } else {
            builder.ins().return_(&[]);
        }
        Ok(())
    }

    pub(super) fn pointer_call(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        name: &str,
        args: &[Expr],
    ) -> Result<Value, String> {
        if !self.supports_pointer_abi()
        {
            return Err(format!("AOT {name} requires Windows x64 or 64-bit Linux/macOS"));
        }
        if name == "Ptr.Null" {
            return Ok(builder.ins().iconst(types::I64, 0));
        }
        let Some((first, rest)) = args.split_first() else {
            return Err(format!("AOT {name} expects an argument"));
        };
        let first_ty = self.expr_type(first.id)?;
        let valid = match name {
            "Ptr.ToCstr" | "Ptr.Resolve" => first_ty == Type::Str,
            "Ptr.Alloc" => integer(&first_ty),
            _ => first_ty == Type::Ptr,
        };
        if !valid {
            return Err(format!(
                "AOT {name} cannot use {first_ty} as its first argument"
            ));
        }
        let p = self.expr(builder, state, first)?;
        self.emit_fail_loc(builder, state)?;
        if name.starts_with("Ptr.Call") {
            return self.indirect_call(builder, state, name, p, rest);
        }
        let helper = match name {
            "Ptr.Alloc" => Some(self.runtime.ptr_alloc),
            "Ptr.Free" => Some(self.runtime.ptr_free),
            "Ptr.ReadCstr" => Some(self.runtime.ptr_read_cstr),
            "Ptr.ReadWide" => Some(self.runtime.ptr_read_wide),
            "Ptr.ToCstr" => Some(self.runtime.ptr_to_cstr),
            "Ptr.Resolve" => Some(self.runtime.ptr_resolve),
            _ => None,
        };
        if let Some(id) = helper {
            let result = if name == "Ptr.Resolve" {
                if rest.len() != 1 || self.expr_type(rest[0].id)? != Type::Str {
                    return Err("AOT Ptr.Resolve expects two strings".into());
                }
                let symbol = self.expr(builder, state, &rest[0])?;
                self.call_runtime(builder, id, &[p, symbol])
            } else {
                self.call_runtime(builder, id, &[p])
            };
            return Ok(result.unwrap_or_else(|| builder.ins().iconst(types::I64, 0)));
        }
        let ty = match name {
            "Ptr.Cast" => return Ok(p),
            "Ptr.IsNull" => return Ok(builder.ins().icmp_imm_s(IntCC::Equal, p, 0)),
            "Ptr.Add" if rest.len() == 1 && integer(&self.expr_type(rest[0].id)?) => {
                let offset = self.expr(builder, state, &rest[0])?;
                return Ok(builder.ins().iadd(p, offset));
            }
            "Ptr.LoadU8" => types::I8,
            "Ptr.LoadI32" | "Ptr.StoreI32" => types::I32,
            "Ptr.LoadI64" | "Ptr.StoreI64" | "Ptr.LoadPtr" | "Ptr.StorePtr" => types::I64,
            "Ptr.LoadF64" | "Ptr.StoreF64" => types::F64,
            _ => return Err(format!("AOT does not support {name} with these arguments")),
        };
        // Evaluate both operands before checking: the RHS may have side effects.
        let store = if name.starts_with("Ptr.Store") {
            let arg = rest
                .first()
                .ok_or_else(|| format!("AOT {name} missing value"))?;
            let source = self.expr_type(arg.id)?;
            let v = self.expr(builder, state, arg)?;
            Some(match name {
                "Ptr.StorePtr" if source == Type::Ptr => v,
                "Ptr.StoreI32" if integer(&source) => builder.ins().ireduce(types::I32, v),
                "Ptr.StoreI64" if integer(&source) => v,
                "Ptr.StoreF64" if matches!(source, Type::Float(_) | Type::LitFloat(_)) => v,
                "Ptr.StoreF64" if matches!(source, Type::UInt(_)) => {
                    builder.ins().fcvt_from_uint(types::F64, v)
                }
                "Ptr.StoreF64" if integer(&source) => builder.ins().fcvt_from_sint(types::F64, v),
                _ => return Err(format!("AOT {name} cannot store {source}")),
            })
        } else {
            None
        };
        let size = builder.ins().iconst(types::I64, i64::from(ty.bytes()));
        self.call_runtime(builder, self.runtime.ptr_check, &[p, size]);
        if let Some(value) = store {
            builder.ins().store(MemFlagsData::new(), value, p, 0);
            return Ok(builder.ins().iconst(types::I64, 0));
        }
        let value = builder.ins().load(ty, MemFlagsData::new(), p, 0);
        Ok(match ty {
            types::I8 => builder.ins().uextend(types::I64, value),
            types::I32 => builder.ins().sextend(types::I64, value),
            _ => value,
        })
    }

    fn indirect_call(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        name: &str,
        addr: Value,
        args: &[Expr],
    ) -> Result<Value, String> {
        // Cranelift assigns each argument a target ABI register or
        // stack slot, including Win64 shadow space when applicable. Do not group by register class.
        let mut sig = Signature::new(self.call_conv);
        let mut values = Vec::with_capacity(args.len());
        let mut floats = 0;
        for arg in args {
            let ty = self.expr_type(arg.id)?;
            let abi = match ty {
                Type::Float(_) | Type::LitFloat(_) => {
                    floats += 1;
                    types::F64
                }
                Type::Ptr => types::I64,
                _ if integer(&ty) => types::I64,
                _ => return Err(format!("AOT {name} cannot pass {ty} by value")),
            };
            sig.params.push(AbiParam::new(abi));
            values.push(self.expr(builder, state, arg)?);
        }
        if args.len() > wang_core::ffi::MAX_ARGS || floats > wang_core::ffi::MAX_FLOAT_ARGS {
            return Err(format!("AOT {name} exceeds the supported argument count"));
        }
        let ret = match name {
            "Ptr.CallI32" => Some(types::I32),
            "Ptr.CallI64" | "Ptr.CallPtr" => Some(types::I64),
            "Ptr.CallF64" => Some(types::F64),
            "Ptr.CallVoid" => None,
            _ => return Err(format!("AOT does not support {name}")),
        };
        if let Some(t) = ret {
            sig.returns.push(AbiParam::new(t));
        }
        let sig_ref = builder.import_signature(sig);
        let fail = builder.create_block();
        let invoke = builder.create_block();
        let done = builder.create_block();
        let result_ty = if ret == Some(types::F64) {
            types::F64
        } else {
            types::I64
        };
        builder.append_block_param(done, result_ty);
        let null = builder.ins().icmp_imm_s(IntCC::Equal, addr, 0);
        builder.ins().brif(null, fail, &[], invoke, &[]);
        builder.switch_to_block(fail);
        self.emit_fail(builder, "ptr.call: null function pointer")?;
        // The test harness can recover from a diagnostic. Never fall through
        // to a call at address zero even if the failure routine returns.
        let zero = if result_ty == types::F64 {
            builder.ins().f64const(0.0)
        } else {
            builder.ins().iconst(types::I64, 0)
        };
        builder.ins().jump(done, &[BlockArg::Value(zero)]);
        builder.switch_to_block(invoke);
        let call = builder.ins().call_indirect(sig_ref, addr, &values);
        let result = match ret {
            None => builder.ins().iconst(types::I64, 0),
            Some(types::I32) => {
                let value = builder.inst_results(call)[0];
                builder.ins().sextend(types::I64, value)
            }
            _ => builder.inst_results(call)[0],
        };
        builder.ins().jump(done, &[BlockArg::Value(result)]);
        builder.switch_to_block(done);
        Ok(builder.block_params(done)[0])
    }
}

fn integer(ty: &Type) -> bool {
    matches!(ty, Type::Int(_) | Type::UInt(_) | Type::LitInt(_))
}

fn scalar_abi(ty: &Type) -> Result<ClType, String> {
    let bits = match ty {
        Type::Ptr => return Ok(types::I64),
        Type::Int(i) => i.bits(),
        Type::UInt(i) => i.bits(),
        Type::Float(wang_core::types::FloatTy::F32) => return Ok(types::F32),
        Type::Float(wang_core::types::FloatTy::F64) => return Ok(types::F64),
        _ => return Err(format!("AOT extern cannot marshal {ty} by value")),
    };
    ClType::int(bits as u16).ok_or_else(|| format!("AOT unsupported ABI width {bits}"))
}
