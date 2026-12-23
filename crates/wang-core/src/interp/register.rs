//! Execute verified register instructions, not checked expression trees.
use super::*;
use crate::ir::register::{Kind, Op, Program, Reg};

impl<H: Host> Vm<H> {
    fn register_mode_allowed(&self) -> bool {
        // Watcher/reload publication and scoped schedulers have their own
        // checked epoch and statement rules. Retain their existing executor.
        if !matches!(
            self.publication_phase,
            PublicationPhase::Idle | PublicationPhase::RestartableMain
        ) || Arc::strong_count(&self.reload_slot) != 1
            || self.current_task.is_some()
            || self.cancel_flag.is_some()
            || self.fallible_task
        {
            return false;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.in_worker {
            return false;
        }
        true
    }

    pub(super) fn eligible_register_program<'a>(
        &self,
        f: &'a FnDef,
        args: &[Value],
    ) -> Option<&'a Program> {
        if !self.register_mode_allowed() {
            return None;
        }
        let program = crate::ir::register_program(self.project.as_deref()?, f)?;
        // The word-frame executor stores one i64 per register; string handles
        // and builtin calls stay on the checked expression/VM path for now.
        if program
            .kinds
            .iter()
            .any(|kind| {
                matches!(
                    kind,
                    Kind::Str | Kind::Ref | Kind::PayloadEnum | Kind::InlineSum | Kind::Void
                )
            })
            || matches!(
                program.result,
                Kind::Str | Kind::Ref | Kind::PayloadEnum | Kind::InlineSum | Kind::Void
            )
        {
            return None;
        }
        let supported = |op: &Op| {
            matches!(
                op,
                Op::Statement(_)
                    | Op::EndStatement
                    | Op::Const(..)
                    | Op::Copy(..)
                    | Op::CastInteger { .. }
                    | Op::Unary { .. }
                    | Op::Binary { .. }
                    | Op::If { .. }
                    | Op::Jump(_)
                    | Op::RangeStart { .. }
                    | Op::RangeCheck { .. }
                    | Op::WhileHead { .. }
                    | Op::WhileCheck { .. }
                    | Op::LoopNext { .. }
                    | Op::Call { .. }
                    | Op::Return(_)
            )
        };
        if program.ops.iter().any(|op| !supported(op)) {
            return None;
        }
        if args.len() != program.params
            || program
                .kinds
                .iter()
                .zip(args)
                .any(|(kind, value)| kind.bits(value).is_none())
        {
            return None;
        }
        Some(program)
    }

    pub(super) fn invoke_register(
        &mut self,
        module: usize,
        program: &Program,
        args: &[Value],
        span: Span,
    ) -> Result<Value, RuntimeError> {
        let word = self.with_register_frame(module, program, span, |words, frame| {
            for (index, value) in args.iter().enumerate() {
                words[frame + index] = program.kinds[index]
                    .bits(value)
                    .expect("admitted scalar argument");
            }
        })?;
        program.result.value(word).ok_or_else(|| {
            RuntimeError::new(
                module,
                span,
                "invalid checked scalar register result",
            )
        })
    }

    fn invoke_direct_register_leaf(
        &mut self,
        f: &FnDef,
        program: &Program,
        caller_frame: usize,
        args: &[Reg],
        span: Span,
    ) -> Result<i64, RuntimeError> {
        self.with_named_call(f, f.module, span, |vm| {
            vm.observe_invocation(f, InvocationTier::DirectRegisterLeaf, |vm| {
                vm.with_register_frame(f.module, program, span, |words, frame| {
                    // Offsets remain valid even if appending the frame grew
                    // the vector. The argument snapshot is in caller registers.
                    for (ordinal, arg) in args.iter().enumerate() {
                        words[frame + ordinal] = words[caller_frame + arg.index()];
                    }
                })
            })
        })
    }

    fn with_register_frame(
        &mut self,
        module: usize,
        program: &Program,
        span: Span,
        initialize: impl FnOnce(&mut Vec<i64>, usize),
    ) -> Result<i64, RuntimeError> {
        let frame = self.register_words.len();
        self.register_words.resize(frame + program.kinds.len(), 0);
        initialize(&mut self.register_words, frame);
        let outcome = self.run_register(module, program, frame, span);
        // Includes failures in a numeric instruction or any call.
        self.register_words.truncate(frame);
        outcome
    }

    fn run_register(
        &mut self,
        module: usize,
        program: &Program,
        frame: usize,
        span: Span,
    ) -> Result<i64, RuntimeError> {
        let mut pc = 0;
        loop {
            let op = &program.ops[pc];
            pc += 1;
            let value = |reg: Reg, span: Span| {
                program.kinds[reg.index()]
                    .value(self.register_words[frame + reg.index()])
                    .ok_or_else(|| {
                        RuntimeError::new(module, span, "invalid checked scalar register word")
                    })
            };
            match *op {
                Op::Statement(span) => self.check_cancelled(module, span)?,
                Op::EndStatement => self.observe_statement(),
                Op::Const(dst, bits) => self.register_words[frame + dst.index()] = bits,
                Op::StrConst(_, _)
                | Op::BytesConst(_, _)
                | Op::NewObj { .. }
                | Op::GetField { .. }
                | Op::SetField { .. }
                | Op::CallMethod { .. }
                | Op::CallInterface { .. }
                | Op::FnRef { .. }
                | Op::TaskLaunch { .. }
                | Op::ReturnVoid
                | Op::GlobalGet { .. }
                | Op::GlobalSet { .. }
                | Op::PayloadPack { .. }
                | Op::PayloadTest { .. }
                | Op::PayloadExtract { .. }
                | Op::InlineSumPack { .. }
                | Op::InlineSumVariant { .. }
                | Op::InlineSumPayload { .. }
                | Op::InlineSumEquals { .. }
                | Op::IntegerShift { .. }
                | Op::FloatWiden { .. }
                | Op::RecordSetLane { .. }
                | Op::RecordGetLane { .. }
                | Op::RecordGetLaneDynamic { .. }
                | Op::Builtin { .. } => {
                    return Err(RuntimeError::new(
                        module,
                        span,
                        "reference register operation requires WBC/VM path",
                    ));
                }
                Op::Copy(dst, src) => {
                    self.register_words[frame + dst.index()] =
                        self.register_words[frame + src.index()]
                }
                Op::CastInteger { dst, input } => {
                    let from = program.kinds[input.index()];
                    let to = program.kinds[dst.index()];
                    let bits = self.register_words[frame + input.index()];
                    let value = from.value(bits).ok_or_else(|| {
                        RuntimeError::new(module, Span::default(), "invalid checked cast operand")
                    })?;
                    let converted = match to {
                        Kind::Integer(width) => {
                            let raw = match (&width, &value) {
                                (crate::ir::Integer::Unsigned(_), Value::Float(v)) => {
                                    (*v as u64) as i64
                                }
                                (_, Value::Float(v)) => *v as i64,
                                (_, Value::UInt(v)) => *v as i64,
                                _ => value.as_i64().unwrap_or(0),
                            };
                            let wrapped = width.wrap(raw);
                            match width {
                                crate::ir::Integer::Unsigned(_) => Value::UInt(wrapped as u64),
                                crate::ir::Integer::Signed(_) => Value::Int(wrapped),
                            }
                        }
                        Kind::Float(crate::types::FloatTy::F32) => {
                            Value::Float((value.as_f64().unwrap_or(0.0) as f32) as f64)
                        }
                        Kind::Float(crate::types::FloatTy::F64) => {
                            Value::Float(value.as_f64().unwrap_or(0.0))
                        }
                        _ => {
                            return Err(RuntimeError::new(
                                module,
                                Span::default(),
                                "invalid checked cast destination",
                            ))
                        }
                    };
                    self.register_words[frame + dst.index()] = to.bits(&converted).ok_or_else(|| {
                        RuntimeError::new(module, Span::default(), "invalid checked cast result")
                    })?;
                }
                Op::Unary {
                    dst,
                    operator,
                    input,
                } => {
                    let bits = self.register_words[frame + input.index()];
                    self.register_words[frame + dst.index()] = match operator {
                        UnOp::Neg => match program.kinds[dst.index()] {
                            // Float registers hold IEEE-754 bit patterns, not two's
                            // complement integers: integer wrapping_neg flips exponent
                            // bits and corrupts values such as -1e-10.
                            Kind::Float(crate::types::FloatTy::F64) => {
                                (-f64::from_bits(bits as u64)).to_bits() as i64
                            }
                            Kind::Float(crate::types::FloatTy::F32) => {
                                i64::from((-(f32::from_bits(bits as u32))).to_bits())
                            }
                            _ => bits.wrapping_neg(),
                        },
                        UnOp::Not => i64::from(bits == 0),
                    };
                }
                Op::Binary {
                    dst,
                    operator,
                    left,
                    right,
                    width,
                    span,
                } => {
                    let (a, b) = (value(left, span)?, value(right, span)?);
                    let kind = program.kinds[dst.index()];
                    let ty = width.map_or_else(|| kind.ty(), crate::ir::Integer::ty);
                    // Share existing scalar arithmetic and trap handling
                    // (including signed MIN/-1). No AST dispatch or boxed slots.
                    let result = self.binary_values(module, span, operator, a, b, &ty)?;
                    self.register_words[frame + dst.index()] =
                        kind.bits(&result).ok_or_else(|| {
                            RuntimeError::new(
                                module,
                                span,
                                "checked register operation returned the wrong scalar",
                            )
                        })?;
                }
                Op::If {
                    input,
                    equals,
                    target,
                } => {
                    if (self.register_words[frame + input.index()] != 0) == equals {
                        pc = target;
                    }
                }
                Op::Jump(target) => pc = target,
                Op::RangeStart {
                    cursor,
                    limit,
                    start,
                    end,
                } => {
                    let first = self.register_words[frame + start.index()];
                    let last = self.register_words[frame + end.index()];
                    self.register_words[frame + cursor.index()] = first;
                    self.register_words[frame + limit.index()] = last;
                }
                Op::RangeCheck {
                    cursor,
                    limit,
                    exit,
                    span,
                } => {
                    if self.register_words[frame + cursor.index()]
                        < self.register_words[frame + limit.index()]
                    {
                        self.check_cancelled(module, span)?;
                    } else {
                        pc = exit;
                    }
                }
                Op::WhileHead { span, .. } => self.check_cancelled(module, span)?,
                Op::WhileCheck { header, input } => {
                    if self.register_words[frame + input.index()] == 0 {
                        let Op::WhileHead { exit, .. } = program.ops[header] else {
                            unreachable!("verified while guard")
                        };
                        pc = exit;
                    }
                }
                Op::LoopNext { header } => {
                    match program.ops[header] {
                        Op::RangeCheck { cursor, .. } => {
                            let slot = &mut self.register_words[frame + cursor.index()];
                            // This path passed the signed exclusive test. The cursor
                            // is protected and cannot be written by the body.
                            *slot = slot.wrapping_add(1);
                        }
                        Op::WhileHead { .. } => {}
                        _ => unreachable!("verified loop latch"),
                    }
                    pc = header;
                }
                Op::Call {
                    dst,
                    module: target,
                    ref name,
                    ref args,
                    span,
                    ..
                } => {
                    let project = self.project.clone();
                    let key = format!("m{target}::{name}");
                    let f = project
                        .as_ref()
                        .and_then(|p| p.functions.get(&key))
                        .ok_or_else(|| {
                            RuntimeError::new(target, span, format!("unknown function `{name}`"))
                        })?;
                    let direct = if target == module && self.register_mode_allowed() {
                        crate::ir::register_program(project.as_deref().expect("known callee"), f)
                            .filter(|callee| {
                                callee.direct_leaf
                                    && callee.params == args.len()
                                    && callee.result == program.kinds[dst.index()]
                                    && args.iter().zip(callee.kinds.iter()).all(|(arg, kind)| {
                                        *kind == program.kinds[arg.index()]
                                            && kind
                                                .canonical(self.register_words[frame + arg.index()])
                                    })
                            })
                    } else {
                        None
                    };
                    let bits = if let Some(callee) = direct {
                        self.invoke_direct_register_leaf(f, callee, frame, args, span)?
                    } else {
                        let args = args
                            .iter()
                            .map(|&reg| value(reg, span))
                            .collect::<Result<Vec<_>, _>>()?;
                        let result = self.invoke_resolved_function(f, target, args, span, true)?;
                        program.kinds[dst.index()].bits(&result).ok_or_else(|| {
                            RuntimeError::new(
                                module,
                                span,
                                "checked register call returned the wrong scalar",
                            )
                        })?
                    };
                    self.register_words[frame + dst.index()] = bits;
                }
                Op::Return(reg) => {
                    let word = self.register_words[frame + reg.index()];
                    if !program.result.canonical(word) {
                        return Err(RuntimeError::new(
                            module,
                            span,
                            "invalid checked scalar register result",
                        ));
                    }
                    return Ok(word);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{driver::build_sources, BufferHost};

    #[test]
    fn direct_register_leaf_obeys_named_depth_and_releases_both_frames() {
        let source = "fn leaf(n: int) -> int { return n; } fn outer(n: int) -> int { return leaf(n); } fn main() {}";
        let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
        let sink = AnalysisSink::new();
        let mut vm = Vm::new(BufferHost::new());
        vm.attach_analysis(sink.clone());
        vm.load(project, false).unwrap();

        vm.call_depth = MAX_CALL_DEPTH - 1;
        let errors = vm
            .run_function(0, "outer", vec![Value::Int(19)])
            .unwrap_err();
        let at = source.find("leaf(n);").unwrap();
        assert!(
            errors
                .iter()
                .any(|error| error.message.contains("maximum call depth")
                    && error.span == Some(Span::new(at, at + "leaf(n)".len()))),
            "{errors:?}"
        );
        assert_eq!(vm.call_depth, MAX_CALL_DEPTH - 1);
        assert!(vm.register_words.is_empty());
        assert_eq!(sink.snapshot().calls, 1);
        assert_eq!(sink.snapshot().register_calls, 1);
        assert_eq!(sink.snapshot().direct_register_leaf_calls, 0);
        assert!(sink.snapshot().stack.is_empty());

        vm.call_depth = MAX_CALL_DEPTH - 2;
        assert!(matches!(
            vm.run_function(0, "outer", vec![Value::Int(19)]).unwrap(),
            Value::Int(19)
        ));
        assert_eq!(vm.call_depth, MAX_CALL_DEPTH - 2);
        assert!(vm.register_words.is_empty());
        assert_eq!(sink.snapshot().calls, 3);
        assert_eq!(sink.snapshot().register_calls, 3);
        assert_eq!(sink.snapshot().direct_register_leaf_calls, 1);
        assert!(sink.snapshot().stack.is_empty());
    }
}
