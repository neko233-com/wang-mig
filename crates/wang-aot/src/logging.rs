//! Console/file diagnostics for Windows x64 and hosted POSIX runtimes.
use super::*;
use cranelift_codegen::ir::{StackSlotData, StackSlotKind};

impl AotCompiler<'_> {
    // The logger ABI uses 64-bit integers and borrowed WangStr pointers only.
    // Import on demand: a program without logging needs no logger entry points.
    fn log_runtime(
        &mut self,
        builder: &mut FunctionBuilder,
        symbol: &str,
        args: &[Value],
        returns_value: bool,
    ) -> Result<Value, String> {
        let mut sig = Signature::new(self.call_conv);
        sig.params.resize(args.len(), AbiParam::new(types::I64));
        if returns_value {
            sig.returns.push(AbiParam::new(types::I64));
        }
        let id = self
            .module
            .declare_function(symbol, Linkage::Import, &sig)
            .map_err(|e| format!("cannot declare AOT runtime `{symbol}`: {e}"))?;
        let result = self.call_runtime(builder, RuntimeId::Bound(id), args);
        Ok(result.unwrap_or_else(|| builder.ins().iconst(types::I64, 0)))
    }

    pub(super) fn log_call(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        name: &str,
        args: &[Expr],
    ) -> Result<Value, String> {
        let target = self.module.isa().triple();
        if self.module.target_config().pointer_type() != types::I64
            || (target.operating_system == OperatingSystem::Windows
                && (target.architecture != target_lexicon::Architecture::X86_64
                    || !self.self_link_win64))
        {
            return Err(format!(
                "AOT `{name}` requires the Windows x64 in-tree linker or 64-bit POSIX runtime"
            ));
        }
        let symbol = match name {
            "Log.Configure" => "wang_log_configure",
            "Log.SetLevel" => "wang_log_set_level",
            "Log.SetFormat" => "wang_log_set_format",
            "Log.SetAppender" => "wang_log_set_appender",
            "Log.SetLogger" => "wang_log_set_logger",
            "Log.SetMaxLines" => "wang_log_set_max_lines",
            "Log.SetClock" => "wang_log_set_clock",
            "Log.Level" => return self.log_runtime(builder, "wang_log_level", &[], true),
            "Log.InfoFields" | "Log.Event" => {
                // Evaluate the level, literal message and JSON root exactly once,
                // even when the current level will suppress the record.
                let values = self.eval_args(builder, state, args)?;
                let (level, message, fields) = match values.as_slice() {
                    &[message, fields] => (builder.ins().iconst(types::I64, 0), message, fields),
                    &[level, message, fields] => (level, message, fields),
                    _ => return Err(format!("AOT invalid arguments for `{name}`")),
                };
                let result = self.log_runtime(
                    builder, "wang_log_event", &[level, message, fields], false,
                )?;
                self.release_log_literals(builder, state, args, &values);
                return Ok(result);
            }
            // Records are written synchronously, as in the interpreter.
            "Log.Flush" => return Ok(builder.ins().iconst(types::I64, 0)),
            _ => {
                let level = match name {
                    "Log.Trace" => 0,
                    "Log.Debug" => 1,
                    "Log.Info" => 2,
                    "Log.Warn" => 3,
                    "Log.Error" => 4,
                    _ => return Err(format!("AOT does not support builtin `{name}` yet")),
                };
                return self.log_record(builder, state, args, level);
            }
        };
        let values = self.eval_args(builder, state, args)?;
        let result = self.log_runtime(builder, symbol, &values, false)?;
        self.release_log_literals(builder, state, args, &values);
        Ok(result)
    }

    fn log_record(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        args: &[Expr],
        level: i64,
    ) -> Result<Value, String> {
        // Evaluate expressions once, including their side effects. Only convert
        // their values to strings when the record passes the runtime level gate.
        let values = self.eval_args(builder, state, args)?;
        let Some((&template, params)) = values.split_first() else {
            return Err("AOT log requires a template".into());
        };
        if !matches!(self.expr_type(args[0].id)?, Type::Str) {
            return Err("AOT log requires a string template".into());
        }
        let code = builder.ins().iconst(types::I64, level);
        let enabled = self.log_runtime(builder, "wang_log_enabled", &[code], true)?;
        let write = builder.create_block();
        let done = builder.create_block();
        builder.ins().brif(enabled, write, &[], done, &[]);
        builder.switch_to_block(write);
        builder.seal_block(write);
        let mut converted = Vec::new();
        let argv = if params.is_empty() {
            builder.ins().iconst(types::I64, 0)
        } else {
            let size = i32::try_from(params.len() * 8).map_err(|_| "too many log arguments")?;
            let slot = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                size as u32,
                3,
            ));
            for (i, &value) in params.iter().enumerate() {
                let ty = self.expr_type(args[i + 1].id)?;
                let text = if let Type::UInt(width) = ty {
                    // Unlike the generic interpolation path, never display a
                    // uint64 with its sign bit set as a negative number.
                    let bits = builder.ins().band_imm(value, width.max() as i64);
                    self.log_runtime(builder, "wang_log_uint", &[bits], true)?
                } else {
                    self.to_string(builder, value, &ty).map_err(|_| {
                        format!("AOT does not support log argument {} of type `{ty}`", i + 1)
                    })?
                };
                if !matches!(ty, Type::Str) {
                    converted.push(text);
                }
                builder
                    .ins()
                    .stack_store(types::I64, text, slot, (i * 8) as i32);
            }
            builder.ins().stack_addr(types::I64, slot, 0)
        };
        let argc = builder.ins().iconst(types::I64, params.len() as i64);
        self.log_runtime(
            builder,
            "wang_log_record",
            &[code, template, argv, argc],
            false,
        )?;
        for text in converted {
            self.free_rt(builder, text);
        }
        builder.ins().jump(done, &[]);
        builder.switch_to_block(done);
        builder.seal_block(done);
        self.release_log_literals(builder, state, args, &values);
        Ok(builder.ins().iconst(types::I64, 0))
    }

    fn release_log_literals(
        &mut self,
        builder: &mut FunctionBuilder,
        state: &mut FnState,
        args: &[Expr],
        values: &[Value],
    ) {
        // A single interpolation segment can be a borrowed variable. Release
        // only literals whose allocation belongs to this call.
        for (expr, &val) in args.iter().zip(values) {
            if matches!(&expr.kind, ExprKind::Str(parts) if parts.iter().all(|part| matches!(part, StrSeg::Text(_))))
                && state.temps.remove(&val)
            {
                self.free_rt(builder, val);
            }
        }
    }
}
