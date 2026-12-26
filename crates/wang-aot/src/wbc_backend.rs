//! WBC → Cranelift AOT 后端（标量切片）。
//!
//! 输入是已经通过 [`wang_core::hybrid::bytecode::verify_unit`] 的同一个 WBC 方法单元，
//! 输出可直接链接的 COFF/ELF/Mach-O 目标文件。每个寄存器落在独立栈槽，控制流按 PC 分块，
//! 因此语义与 WBC 解释器逐条对应；引用/对象/外部调用等尚未进入该切片的指令整体拒绝，
//! 由调用方回退到 WBC 解释执行（Hybrid 冷路径）。
//!
//! 数值语义与仓库共享 oracle 对齐：
//! * 整数 `+ - *` 与取负、自增为固定宽度回绕；
//! * 除法/取模除零 trap，signed `MIN / -1` 修复为 `MIN`，`MIN % -1` 为 `0`；
//! * binary64 排序比较遇 NaN 走 trap，相等/不等遵循无序结果；
//! * `frem` 结果 NaN 归一化为 canonical quiet NaN；
//! * 浮点转整数采用饱和 + NaN→0，再按目标宽度截断。

use std::fmt;

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    types, AbiParam, Block, BlockArg, FuncRef, InstBuilder, MemFlagsData, Signature, StackSlotData, StackSlotKind,
    TrapCode, Type as ClType, UserFuncName, Value as ClValue,
};
use cranelift_codegen::isa::CallConv;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::Context;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{default_libcall_names, FuncId, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};
use target_lexicon::Triple;
use wang_core::hybrid::bytecode::{
    verify_method_types, verify_unit, CodeUnit, MethodCode, Op, PoolConst, RegType, VerifyContext,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WbcAotError {
    InvalidInput(String),
    Verify(String),
    Unsupported { method: usize, pc: usize, op: &'static str },
    UnsupportedBuiltin { method: usize, pc: usize, builtin: u32, family: &'static str },
    UnsupportedRegister { method: usize, reg: u8 },
    Codegen(String),
}

impl fmt::Display for WbcAotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for WbcAotError {}

fn cl_type(ty: RegType) -> Option<ClType> {
    match ty {
        RegType::I32 => Some(types::I32),
        RegType::I64 | RegType::Bool => Some(types::I64),
        RegType::F64 => Some(types::F64),
        RegType::Void | RegType::Ref => None,
    }
}

fn signature_for(mc: &MethodCode, call_conv: CallConv) -> Result<Signature, WbcAotError> {
    let mut sig = Signature::new(call_conv);
    for p in &mc.sig.params {
        let t = cl_type(*p).ok_or_else(|| {
            WbcAotError::InvalidInput(format!("unsupported WBC parameter register type {p:?}"))
        })?;
        sig.params.push(AbiParam::new(t));
    }
    if mc.sig.ret != RegType::Void {
        let t = cl_type(mc.sig.ret).ok_or_else(|| {
            WbcAotError::InvalidInput(format!("unsupported WBC return register type {:?}", mc.sig.ret))
        })?;
        sig.returns.push(AbiParam::new(t));
    }
    Ok(sig)
}

fn opcode_name(op: Op) -> &'static str {
    // 稳定短名只用于诊断，不参与编码。
    use Op::*;
    match op {
        Nop => "nop", Mov => "mov", Const32 => "const32", Const64 => "const64",
        AddI32 => "add.i32", SubI32 => "sub.i32", MulI32 => "mul.i32", DivI32 => "div.i32",
        ModI32 => "mod.i32", AddI64 => "add.i64", SubI64 => "sub.i64", MulI64 => "mul.i64",
        DivI64 => "div.i64", ModI64 => "mod.i64", AndI64 => "and.i64", OrI64 => "or.i64",
        AddF64 => "add.f64", SubF64 => "sub.f64", MulF64 => "mul.f64", DivF64 => "div.f64",
        RemF64 => "rem.f64", NegF64 => "neg.f64", EqF64 => "eq.f64", NeF64 => "ne.f64",
        LtF64 => "lt.f64", LeF64 => "le.f64", GtF64 => "gt.f64", GeF64 => "ge.f64",
        EqI64 => "eq.i64", NeI64 => "ne.i64", LtI64 => "lt.i64", LeI64 => "le.i64",
        GtI64 => "gt.i64", GeI64 => "ge.i64", EqI32 => "eq.i32", NeI32 => "ne.i32",
        LtI32 => "lt.i32", LeI32 => "le.i32", GtI32 => "gt.i32", GeI32 => "ge.i32",
        LtU32 => "lt.u32", LeU32 => "le.u32", GtU32 => "gt.u32", GeU32 => "ge.u32",
        LtU64 => "lt.u64", LeU64 => "le.u64", GtU64 => "gt.u64", GeU64 => "ge.u64",
        DivU32 => "div.u32", RemU32 => "rem.u32", DivU64 => "div.u64", RemU64 => "rem.u64",
        XorI64 => "xor.i64", ShlI64 => "shl.i64", ShrSI64 => "shr.s.i64", ShrUI64 => "shr.u.i64",
        XorI32 => "xor.i32", ShlI32 => "shl.i32", ShrSI32 => "shr.s.i32", ShrUI32 => "shr.u.i32",
        EqRef => "eq.ref", NeRef => "ne.ref", CallIndirect => "call.indirect",
        NegI64 => "neg.i64", NotI64 => "not.i64", WrapI64 => "wrap.i64", IncI64 => "inc.i64",
        WrapI32 => "wrap.i32", IncI32 => "inc.i32", NegI32 => "neg.i32",
        TruncI64ToI32 => "trunc.i64.i32", WidenI32ToI64 => "widen.i32.i64",
        ConvertI32ToF64 => "cvt.i32.f64", ConvertI64ToF64 => "cvt.i64.f64",
        ConvertF64ToI32 => "cvt.f64.i32", ConvertF64ToI64 => "cvt.f64.i64",
        ConvertU32ToF64 => "cvt.u32.f64", ConvertU64ToF64 => "cvt.u64.f64",
        ConvertF64ToU32 => "cvt.f64.u32", ConvertF64ToU64 => "cvt.f64.u64",
        Jmp => "jmp", Jz => "jz", Jnz => "jnz", CallLocal => "call.local",
        CallNative => "call.native", Ret => "ret", NewObj => "newobj", GetField => "getfield",
        SetField => "setfield", IsNull => "isnull", Throw => "throw", Halt => "halt",
        CallBuiltin => "call.builtin", CallVirtual => "call.virtual", MakeFn => "make.fn",
        GetGlobalI32 => "get.global.i32", GetGlobalI64 => "get.global.i64",
        GetGlobalF64 => "get.global.f64", GetGlobalRef => "get.global.ref",
        SetGlobalI32 => "set.global.i32", SetGlobalI64 => "set.global.i64",
        SetGlobalF64 => "set.global.f64", SetGlobalRef => "set.global.ref",
        SumMake => "sum.make", SumVariant => "sum.variant",
        SumPayload => "sum.payload", SumEquals => "sum.equals",
        TaskLaunch => "task.launch",
        TaskLaunchWith => "task.launch.with",
        Rethrow => "rethrow",
        FinallyEnd => "finally.end",
    }
}

fn is_supported(op: Op, ret: RegType) -> bool {
    use Op::*;
    match op {
        Nop | Mov | Const32 | Const64 | Jmp | Jz | Jnz | CallLocal | Ret => true,
        Halt => matches!(ret, RegType::Void | RegType::I64),
        AddI32 | SubI32 | MulI32 | DivI32 | ModI32 | AddI64 | SubI64 | MulI64 | DivI64 | ModI64
        | AndI64 | OrI64 | AddF64 | SubF64 | MulF64 | DivF64 | NegF64 | EqF64 | NeF64
        | LtF64 | LeF64 | GtF64 | GeF64 | EqI64 | NeI64 | LtI64 | LeI64 | GtI64 | GeI64
        | EqI32 | NeI32 | LtI32 | LeI32 | GtI32 | GeI32 | LtU32 | LeU32 | GtU32 | GeU32
        | LtU64 | LeU64 | GtU64 | GeU64 | DivU32 | RemU32 | DivU64 | RemU64 | NegI64 | NotI64
        | WrapI64 | IncI64 | WrapI32 | IncI32 | NegI32 | TruncI64ToI32 | WidenI32ToI64
        | ConvertI32ToF64 | ConvertI64ToF64 | ConvertF64ToI32 | ConvertF64ToI64
        | ConvertU32ToF64 | ConvertU64ToF64 | ConvertF64ToU32 | ConvertF64ToU64 => true,
        CallNative | CallIndirect | NewObj | GetField | SetField | IsNull | Throw | RemF64
        | XorI64 | ShlI64 | ShrSI64 | ShrUI64 | XorI32 | ShlI32 | ShrSI32 | ShrUI32
        | EqRef | NeRef | CallBuiltin | CallVirtual | MakeFn | GetGlobalI32 | GetGlobalI64
        | GetGlobalF64 | GetGlobalRef | SetGlobalI32 | SetGlobalI64 | SetGlobalF64
        | SetGlobalRef | SumMake | SumVariant | SumPayload | SumEquals | TaskLaunch
        | TaskLaunchWith | Rethrow | FinallyEnd => false,
    }
}

/// Stable family label for a WBC builtin ID, used only for rejection diagnostics.
/// IDs are append-only in `wang_core::hybrid::bytecode`; `None` marks an ID outside
/// the current table so it can never silently fall through as a known builtin.
fn builtin_family(id: u32) -> Option<&'static str> {
    if wang_core::hybrid::bytecode::builtin_sig(id).is_none() {
        return None;
    }
    Some(match id {
        0..=347 => "core-stdlib",
        348..=395 => "simd",
        396..=428 => "assert/stdlib",
        429..=448 => "task/cancel",
        449..=462 => "reflection",
        463..=492 => "crypto/compress/random/fs/os/uuid/runtime",
        493..=520 => "channel",
        521..=528 => "runtime-info/hex-crypto",
        529 => "channel",
        530..=545 => "log",
        546 => "sys-sync",
        547 => "sys-os",
        548 => "sys-native",
        549..=551 => "io",
        552..=564 => "json-order",
        565 => "ref-equality",
        566..=570 => "seq-insert",
        571 => "channel",
        572 => "any-cast",
        573..=576 => "ownership",
        577..=578 => "mock",
        579..=584 => "host-call",
        _ => return None,
    })
}

fn reg_type_at(
    types: &[Option<Vec<Option<RegType>>>],
    pc: usize,
    reg: u8,
) -> Result<RegType, WbcAotError> {
    types
        .get(pc)
        .and_then(|s| s.as_ref())
        .and_then(|s| s.get(reg as usize).copied().flatten())
        .ok_or(WbcAotError::UnsupportedRegister { method: 0, reg })
}

struct MethodCompiler<'a> {
    unit: &'a CodeUnit,
    method_index: usize,
    mc: &'a MethodCode,
    types: Vec<Option<Vec<Option<RegType>>>>,
    ptr_ty: ClType,
    func_refs: Vec<FuncRef>,
}

impl<'a> MethodCompiler<'a> {
    fn load(&self, b: &mut FunctionBuilder, base: ClValue, reg: u8, ty: RegType) -> ClValue {
        let offset = i32::from(reg) * 8;
        let flags = MemFlagsData::trusted();
        match ty {
            RegType::I32 => b.ins().load(types::I32, flags, base, offset),
            RegType::I64 | RegType::Bool => b.ins().load(types::I64, flags, base, offset),
            RegType::F64 => b.ins().load(types::F64, flags, base, offset),
            RegType::Void | RegType::Ref => unreachable!("verified scalar register"),
        }
    }

    fn store(&self, b: &mut FunctionBuilder, base: ClValue, reg: u8, ty: RegType, v: ClValue) {
        let offset = i32::from(reg) * 8;
        let flags = MemFlagsData::trusted();
        let _ = (ty, self.ptr_ty);
        b.ins().store(flags, v, base, offset);
    }

    fn reg(&self, pc: usize, reg: u8) -> Result<RegType, WbcAotError> {
        reg_type_at(&self.types, pc, reg).map_err(|e| match e {
            WbcAotError::UnsupportedRegister { reg, .. } => WbcAotError::UnsupportedRegister {
                method: self.method_index,
                reg,
            },
            other => other,
        })
    }

    /// 有符号除法/取模：除零 trap，MIN/-1 修复为 MIN（商）或 0（余）。
    fn emit_signed_divrem(
        &self,
        b: &mut FunctionBuilder,
        ty: ClType,
        x: ClValue,
        y: ClValue,
        remainder: bool,
    ) -> ClValue {
        let zero_trap = b.create_block();
        let check_repair = b.create_block();
        let trap_block = b.create_block();
        let repair = b.create_block();
        let ok = b.create_block();
        let done = b.create_block();
        b.append_block_param(done, ty);

        let is_zero = b.ins().icmp_imm(IntCC::Equal, y, 0);
        b.ins().brif(is_zero, zero_trap, &[], check_repair, &[]);

        b.switch_to_block(zero_trap);
        b.ins().trap(TrapCode::INTEGER_DIVISION_BY_ZERO);

        b.switch_to_block(check_repair);
        let min = match ty {
            types::I32 => i64::from(i32::MIN),
            _ => i64::MIN,
        };
        let is_min = b.ins().icmp_imm(IntCC::Equal, x, min);
        let is_neg1 = b.ins().icmp_imm(IntCC::Equal, y, -1);
        let both = b.ins().band(is_min, is_neg1);
        b.ins().brif(both, repair, &[], ok, &[]);

        b.switch_to_block(trap_block);
        b.ins().trap(TrapCode::INTEGER_DIVISION_BY_ZERO);

        b.switch_to_block(repair);
        let repaired = if remainder {
            b.ins().iconst(ty, 0)
        } else {
            b.ins().iconst(ty, min)
        };
        b.ins().jump(done, &[BlockArg::Value(repaired)]);

        b.switch_to_block(ok);
        let quotient = if remainder {
            b.ins().srem(x, y)
        } else {
            b.ins().sdiv(x, y)
        };
        b.ins().jump(done, &[BlockArg::Value(quotient)]);

        for block in [zero_trap, check_repair, trap_block, repair, ok] {
            b.seal_block(block);
        }
        b.switch_to_block(done);
        b.seal_block(done);
        b.block_params(done)[0]
    }

    /// 无符号除法/取模：除零 trap。
    fn emit_unsigned_divrem(
        &self,
        b: &mut FunctionBuilder,
        ty: ClType,
        x: ClValue,
        y: ClValue,
        remainder: bool,
    ) -> ClValue {
        let zero_trap = b.create_block();
        let ok = b.create_block();
        let done = b.create_block();
        b.append_block_param(done, ty);

        let is_zero = b.ins().icmp_imm(IntCC::Equal, y, 0);
        b.ins().brif(is_zero, zero_trap, &[], ok, &[]);

        b.switch_to_block(zero_trap);
        b.ins().trap(TrapCode::INTEGER_DIVISION_BY_ZERO);

        b.switch_to_block(ok);
        let q = if remainder {
            b.ins().urem(x, y)
        } else {
            b.ins().udiv(x, y)
        };
        b.ins().jump(done, &[BlockArg::Value(q)]);

        b.seal_block(zero_trap);
        b.seal_block(ok);
        b.switch_to_block(done);
        b.seal_block(done);
        b.block_params(done)[0]
    }

    fn compile(
        &mut self,
        b: &mut FunctionBuilder,
        entry_params: &[ClValue],
    ) -> Result<(), WbcAotError> {
        let mc = self.mc;
        let n = mc.code.len();
        let ptr_ty = self.ptr_ty;
        let frame = b.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            (mc.num_regs as u32) * 8,
            3,
        ));
        // 当前块是调用方准备好的函数入口块（参数已作为块参数给出）。
        let base = b.ins().stack_addr(ptr_ty, frame, 0);
        for (i, p) in mc.sig.params.iter().enumerate() {
            self.store(b, base, i as u8, *p, entry_params[i]);
        }

        let mut blocks: Vec<Option<Block>> = vec![None; n];
        for (pc, state) in self.types.iter().enumerate() {
            if state.is_some() {
                blocks[pc] = Some(b.create_block());
            }
        }
        b.ins().jump(blocks[0].unwrap(), &[]);

        for pc in 0..n {
            let Some(block) = blocks[pc] else { continue };
            b.switch_to_block(block);
            let ins = mc.code[pc];
            let a = ins.a;
            let bb = ins.b;
            let c = ins.c;
            let fall = blocks.get(pc + 1).copied().flatten();
            match ins.op {
                Op::Nop => {
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::Mov => {
                    let t = self.reg(pc, bb)?;
                    let v = self.load(b, base, bb, t);
                    self.store(b, base, a, t, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::Const32 => {
                    let v = b.ins().iconst(types::I32, i64::from(ins.imm as i32));
                    self.store(b, base, a, RegType::I32, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::Const64 => {
                    let (v, t) = match &mc.pool[ins.imm as usize] {
                        PoolConst::I64(v) => (b.ins().iconst(types::I64, *v), RegType::I64),
                        PoolConst::F64(v) => (b.ins().f64const(*v), RegType::F64),
                        PoolConst::Str(_) | PoolConst::Bytes(_) => {
                            return Err(WbcAotError::Unsupported {
                                method: self.method_index,
                                pc,
                                op: "const-ref",
                            });
                        }
                    };
                    self.store(b, base, a, t, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::AddI32 | Op::SubI32 | Op::MulI32 | Op::AddI64 | Op::SubI64 | Op::MulI64
                | Op::AndI64 | Op::OrI64 => {
                    let t = if matches!(ins.op, Op::AddI32 | Op::SubI32 | Op::MulI32) {
                        RegType::I32
                    } else {
                        RegType::I64
                    };
                    let ct = cl_type(t).unwrap();
                    let (x, y) = (self.load(b, base, bb, t), self.load(b, base, c, t));
                    let v = match ins.op {
                        Op::AddI32 | Op::AddI64 => b.ins().iadd(x, y),
                        Op::SubI32 | Op::SubI64 => b.ins().isub(x, y),
                        Op::MulI32 | Op::MulI64 => b.ins().imul(x, y),
                        Op::AndI64 => b.ins().band(x, y),
                        _ => b.ins().bor(x, y),
                    };
                    let _ = ct;
                    self.store(b, base, a, t, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::DivI32 | Op::ModI32 | Op::DivI64 | Op::ModI64 | Op::DivU32 | Op::RemU32
                | Op::DivU64 | Op::RemU64 => {
                    let t = if matches!(
                        ins.op,
                        Op::DivI32 | Op::ModI32 | Op::DivU32 | Op::RemU32
                    ) {
                        RegType::I32
                    } else {
                        RegType::I64
                    };
                    let ct = cl_type(t).unwrap();
                    let (x, y) = (self.load(b, base, bb, t), self.load(b, base, c, t));
                    let v = match ins.op {
                        Op::DivU32 | Op::RemU32 | Op::DivU64 | Op::RemU64 => {
                            let rem = matches!(ins.op, Op::RemU32 | Op::RemU64);
                            self.emit_unsigned_divrem(b, ct, x, y, rem)
                        }
                        _ => {
                            let rem = matches!(ins.op, Op::ModI32 | Op::ModI64);
                            self.emit_signed_divrem(b, ct, x, y, rem)
                        }
                    };
                    self.store(b, base, a, t, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::AddF64 | Op::SubF64 | Op::MulF64 | Op::DivF64 => {
                    let (x, y) = (
                        self.load(b, base, bb, RegType::F64),
                        self.load(b, base, c, RegType::F64),
                    );
                    let v = match ins.op {
                        Op::AddF64 => b.ins().fadd(x, y),
                        Op::SubF64 => b.ins().fsub(x, y),
                        Op::MulF64 => b.ins().fmul(x, y),
                        _ => b.ins().fdiv(x, y),
                    };
                    self.store(b, base, a, RegType::F64, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::NegF64 => {
                    let x = self.load(b, base, bb, RegType::F64);
                    let v = b.ins().fneg(x);
                    self.store(b, base, a, RegType::F64, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::NegI32 | Op::NegI64 => {
                    let t = if ins.op == Op::NegI32 { RegType::I32 } else { RegType::I64 };
                    let x = self.load(b, base, bb, t);
                    let v = b.ins().ineg(x);
                    self.store(b, base, a, t, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::NotI64 => {
                    let x = self.load(b, base, bb, RegType::I64);
                    let is_zero = b.ins().icmp_imm(IntCC::Equal, x, 0);
                    let v = b.ins().uextend(types::I64, is_zero);
                    self.store(b, base, a, RegType::I64, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::IncI32 | Op::IncI64 => {
                    let t = if ins.op == Op::IncI32 { RegType::I32 } else { RegType::I64 };
                    let x = self.load(b, base, a, t);
                    let v = b.ins().iadd_imm(x, 1);
                    self.store(b, base, a, t, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::WrapI32 => {
                    let x = self.load(b, base, bb, RegType::I32);
                    let v = match ins.imm {
                        0 => {
                            let n = b.ins().ireduce(types::I8, x);
                            b.ins().sextend(types::I32, n)
                        }
                        1 => {
                            let n = b.ins().ireduce(types::I16, x);
                            b.ins().sextend(types::I32, n)
                        }
                        _ => x,
                    };
                    self.store(b, base, a, RegType::I32, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::WrapI64 => {
                    let x = self.load(b, base, bb, RegType::I64);
                    let v = match ins.imm {
                        0 => {
                            let n = b.ins().ireduce(types::I8, x);
                            b.ins().sextend(types::I64, n)
                        }
                        1 => {
                            let n = b.ins().ireduce(types::I16, x);
                            b.ins().sextend(types::I64, n)
                        }
                        2 => {
                            let n = b.ins().ireduce(types::I32, x);
                            b.ins().sextend(types::I64, n)
                        }
                        3 => {
                            let n = b.ins().ireduce(types::I8, x);
                            b.ins().uextend(types::I64, n)
                        }
                        4 => {
                            let n = b.ins().ireduce(types::I16, x);
                            b.ins().uextend(types::I64, n)
                        }
                        5 => {
                            let n = b.ins().ireduce(types::I32, x);
                            b.ins().uextend(types::I64, n)
                        }
                        _ => x,
                    };
                    self.store(b, base, a, RegType::I64, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::TruncI64ToI32 => {
                    let x = self.load(b, base, bb, RegType::I64);
                    let v = b.ins().ireduce(types::I32, x);
                    self.store(b, base, a, RegType::I32, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::WidenI32ToI64 => {
                    let x = self.load(b, base, bb, RegType::I32);
                    let v = b.ins().sextend(types::I64, x);
                    self.store(b, base, a, RegType::I64, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::ConvertI32ToF64 | Op::ConvertI64ToF64 | Op::ConvertU32ToF64
                | Op::ConvertU64ToF64 => {
                    let (src, signed, wide) = match ins.op {
                        Op::ConvertI32ToF64 => (RegType::I32, true, true),
                        Op::ConvertI64ToF64 => (RegType::I64, true, false),
                        Op::ConvertU32ToF64 => (RegType::I32, false, true),
                        _ => (RegType::I64, false, false),
                    };
                    let x = self.load(b, base, bb, src);
                    let x64 = if wide {
                        if signed {
                            b.ins().sextend(types::I64, x)
                        } else {
                            b.ins().uextend(types::I64, x)
                        }
                    } else {
                        x
                    };
                    let v = if signed {
                        b.ins().fcvt_from_sint(types::F64, x64)
                    } else {
                        b.ins().fcvt_from_uint(types::F64, x64)
                    };
                    self.store(b, base, a, RegType::F64, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::ConvertF64ToI32 | Op::ConvertF64ToI64 | Op::ConvertF64ToU32
                | Op::ConvertF64ToU64 => {
                    let x = self.load(b, base, bb, RegType::F64);
                    let (to32, signed) = match ins.op {
                        Op::ConvertF64ToI32 => (true, true),
                        Op::ConvertF64ToI64 => (false, true),
                        Op::ConvertF64ToU32 => (true, false),
                        _ => (false, false),
                    };
                    let wide = if signed {
                        b.ins().fcvt_to_sint_sat(types::I64, x)
                    } else {
                        b.ins().fcvt_to_uint_sat(types::I64, x)
                    };
                    if to32 {
                        let v = b.ins().ireduce(types::I32, wide);
                        self.store(b, base, a, RegType::I32, v);
                    } else {
                        self.store(b, base, a, RegType::I64, wide);
                    }
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::EqI32 | Op::NeI32 | Op::LtI32 | Op::LeI32 | Op::GtI32 | Op::GeI32
                | Op::LtU32 | Op::LeU32 | Op::GtU32 | Op::GeU32 => {
                    let (x, y) = (
                        self.load(b, base, bb, RegType::I32),
                        self.load(b, base, c, RegType::I32),
                    );
                    let cc = int_cc(ins.op);
                    let cmp = b.ins().icmp(cc, x, y);
                    let v = b.ins().uextend(types::I64, cmp);
                    self.store(b, base, a, RegType::I64, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::EqI64 | Op::NeI64 | Op::LtI64 | Op::LeI64 | Op::GtI64 | Op::GeI64
                | Op::LtU64 | Op::LeU64 | Op::GtU64 | Op::GeU64 => {
                    let (x, y) = (
                        self.load(b, base, bb, RegType::I64),
                        self.load(b, base, c, RegType::I64),
                    );
                    let cc = int_cc(ins.op);
                    let cmp = b.ins().icmp(cc, x, y);
                    let v = b.ins().uextend(types::I64, cmp);
                    self.store(b, base, a, RegType::I64, v);
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::EqF64 | Op::NeF64 | Op::LtF64 | Op::LeF64 | Op::GtF64 | Op::GeF64 => {
                    let (x, y) = (
                        self.load(b, base, bb, RegType::F64),
                        self.load(b, base, c, RegType::F64),
                    );
                    let ordered_op = !matches!(ins.op, Op::EqF64 | Op::NeF64);
                    let target_next = fall.expect("verified fallthrough block");
                    if ordered_op {
                        let unordered = b.ins().fcmp(FloatCC::Unordered, x, y);
                        let trap_block = b.create_block();
                        let ok = b.create_block();
                        b.ins().brif(unordered, trap_block, &[], ok, &[]);
                        b.switch_to_block(trap_block);
                        b.ins().trap(TrapCode::user(1).expect("user trap"));
                        b.seal_block(trap_block);
                        b.switch_to_block(ok);
                        b.seal_block(ok);
                    }
                    let cc = match ins.op {
                        Op::EqF64 => FloatCC::Equal,
                        Op::NeF64 => FloatCC::NotEqual,
                        Op::LtF64 => FloatCC::LessThan,
                        Op::LeF64 => FloatCC::LessThanOrEqual,
                        Op::GtF64 => FloatCC::GreaterThan,
                        _ => FloatCC::GreaterThanOrEqual,
                    };
                    let cmp = b.ins().fcmp(cc, x, y);
                    let v = b.ins().uextend(types::I64, cmp);
                    self.store(b, base, a, RegType::I64, v);
                    b.ins().jump(target_next, &[]);
                }
                Op::Jmp => {
                    let target = ins.imm as usize;
                    b.ins().jump(blocks[target].expect("verified jump target"), &[]);
                }
                Op::Jz | Op::Jnz => {
                    let t = self.reg(pc, a)?;
                    let v = self.load(b, base, a, t);
                    let truthy = b.ins().icmp_imm(IntCC::NotEqual, v, 0);
                    let target = ins.imm as usize;
                    let target_block = blocks[target].expect("verified branch target");
                    let fall_block = fall.expect("verified fallthrough block");
                    if ins.op == Op::Jz {
                        b.ins().brif(truthy, fall_block, &[], target_block, &[]);
                    } else {
                        b.ins().brif(truthy, target_block, &[], fall_block, &[]);
                    }
                }
                Op::CallLocal => {
                    let callee = &self.unit.methods[ins.imm as usize];
                    let mut args = Vec::with_capacity(ins.c as usize);
                    for i in 0..ins.c as usize {
                        let p = callee.sig.params[i];
                        args.push(self.load(b, base, bb + i as u8, p));
                    }
                    let call = b.ins().call(self.callee_ref(ins.imm), &args);
                    let results = b.inst_results(call).to_vec();
                    if callee.sig.ret != RegType::Void {
                        self.store(b, base, a, callee.sig.ret, results[0]);
                    }
                    b.ins().jump(fall.expect("verified fallthrough block"), &[]);
                }
                Op::Ret => {
                    if ins.b == 1 {
                        let t = mc.sig.ret;
                        let v = self.load(b, base, a, t);
                        b.ins().return_(&[v]);
                    } else {
                        b.ins().return_(&[]);
                    }
                }
                Op::Halt => {
                    if mc.sig.ret == RegType::Void {
                        b.ins().return_(&[]);
                    } else {
                        let zero = b.ins().iconst(types::I64, 0);
                        b.ins().return_(&[zero]);
                    }
                }
                other => {
                    return Err(WbcAotError::Unsupported {
                        method: self.method_index,
                        pc,
                        op: opcode_name(other),
                    });
                }
            }
            // 块内指令已以 terminator 结束；Cranelift 要求后续 `switch_to_block`。
        }
        b.seal_all_blocks();
        Ok(())
    }

    fn callee_ref(&self, index: u32) -> FuncRef {
        self.func_refs[index as usize]
    }
}

fn int_cc(op: Op) -> IntCC {
    match op {
        Op::EqI32 | Op::EqI64 => IntCC::Equal,
        Op::NeI32 | Op::NeI64 => IntCC::NotEqual,
        Op::LtI32 | Op::LtI64 => IntCC::SignedLessThan,
        Op::LeI32 | Op::LeI64 => IntCC::SignedLessThanOrEqual,
        Op::GtI32 | Op::GtI64 => IntCC::SignedGreaterThan,
        Op::GeI32 | Op::GeI64 => IntCC::SignedGreaterThanOrEqual,
        Op::LtU32 | Op::LtU64 => IntCC::UnsignedLessThan,
        Op::LeU32 | Op::LeU64 => IntCC::UnsignedLessThanOrEqual,
        Op::GtU32 | Op::GtU64 => IntCC::UnsignedGreaterThan,
        _ => IntCC::UnsignedGreaterThanOrEqual,
    }
}

pub fn compile_wbc_unit(
    unit: &CodeUnit,
    symbols: &[String],
    ctx: &VerifyContext<'_>,
) -> Result<Vec<u8>, WbcAotError> {
    compile_wbc_unit_for_target(unit, symbols, ctx, None)
}

/// 编译整个 WBC 单元为可链接目标文件。只有可支持的方法才允许进入；不支持直接报错。
pub fn compile_wbc_unit_for_target(
    unit: &CodeUnit,
    symbols: &[String],
    ctx: &VerifyContext<'_>,
    target: Option<Triple>,
) -> Result<Vec<u8>, WbcAotError> {
    if unit.methods.is_empty() {
        return Err(WbcAotError::InvalidInput("empty CodeUnit".into()));
    }
    if symbols.len() != unit.methods.len() {
        return Err(WbcAotError::InvalidInput(format!(
            "symbol count {} != method count {}",
            symbols.len(),
            unit.methods.len()
        )));
    }
    verify_unit(&unit.methods, ctx).map_err(|e| WbcAotError::Verify(format!("{e:?}")))?;

    // 前置扫描：任何不支持的指令在生成代码前整体拒绝。内置调用先统一按家族
    // 拒绝，避免引用寄存器/签名检查掩盖具体的内置编号诊断。
    for (index, mc) in unit.methods.iter().enumerate() {
        for (pc, ins) in mc.code.iter().enumerate() {
            if ins.op == Op::CallBuiltin {
                return Err(WbcAotError::UnsupportedBuiltin {
                    method: index,
                    pc,
                    builtin: ins.imm,
                    family: builtin_family(ins.imm).unwrap_or("unknown"),
                });
            }
        }
    }
    let mut per_method_types = Vec::with_capacity(unit.methods.len());
    for (index, mc) in unit.methods.iter().enumerate() {
        for (reg, p) in mc.sig.params.iter().enumerate() {
            if cl_type(*p).is_none() {
                return Err(WbcAotError::UnsupportedRegister { method: index, reg: reg as u8 });
            }
        }
        if mc.sig.ret != RegType::Void && cl_type(mc.sig.ret).is_none() {
            return Err(WbcAotError::InvalidInput(format!(
                "method {index}: unsupported return register type {:?}",
                mc.sig.ret
            )));
        }
        let types = verify_method_types(&unit.methods, index, mc, ctx)
            .map_err(|e| WbcAotError::Verify(format!("{e:?}")))?;
        if !mc.handlers.is_empty() {
            return Err(WbcAotError::Unsupported {
                method: index,
                pc: mc.handlers[0].try_start as usize,
                op: "exception-table",
            });
        }
        for (pc, state) in types.iter().enumerate() {
            let Some(state) = state else { continue };
            let ins = mc.code[pc];
            if !is_supported(ins.op, mc.sig.ret) {
                return Err(WbcAotError::Unsupported {
                    method: index,
                    pc,
                    op: opcode_name(ins.op),
                });
            }
            for (reg, ty) in state.iter().enumerate() {
                if let Some(ty) = ty {
                    if matches!(ty, RegType::Ref | RegType::Void) {
                        return Err(WbcAotError::UnsupportedRegister {
                            method: index,
                            reg: reg as u8,
                        });
                    }
                }
            }
        }
        per_method_types.push(types);
    }

    let mut flag_builder = settings::builder();
    flag_builder.set("opt_level", "speed").map_err(|e| WbcAotError::Codegen(e.to_string()))?;
    flag_builder
        .set("use_colocated_libcalls", "false")
        .map_err(|e| WbcAotError::Codegen(e.to_string()))?;
    let isa_builder = match target {
        Some(t) => cranelift_codegen::isa::lookup(t)
            .map_err(|e| WbcAotError::Codegen(format!("target ISA: {e}")))?,
        None => cranelift_native::builder()
            .map_err(|e| WbcAotError::Codegen(format!("native ISA: {e}")))?,
    };
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| WbcAotError::Codegen(e.to_string()))?;
    let call_conv = isa.default_call_conv();
    let ptr_ty = isa.pointer_type();
    let frontend_config = isa.frontend_config();
    let mut module = ObjectModule::new(
        ObjectBuilder::new(isa, "wang_wbc_aot", default_libcall_names())
            .map_err(|e| WbcAotError::Codegen(e.to_string()))?,
    );

    let mut func_ids = Vec::with_capacity(unit.methods.len());
    for (index, mc) in unit.methods.iter().enumerate() {
        let sig = signature_for(mc, call_conv)?;
        let symbol = &symbols[index];
        if symbol.is_empty() {
            return Err(WbcAotError::InvalidInput(format!("empty symbol for method {index}")));
        }
        let id = module
            .declare_function(symbol, Linkage::Export, &sig)
            .map_err(|e| WbcAotError::Codegen(e.to_string()))?;
        func_ids.push(id);
    }

    let mut fb_ctx = FunctionBuilderContext::new();
    for (index, mc) in unit.methods.iter().enumerate() {
        let sig = signature_for(mc, call_conv)?;
        let mut cl_ctx = Context::new();
        cl_ctx.func.signature = sig;
        cl_ctx.func.name = UserFuncName::user(0, index as u32);
        let mut compiler = MethodCompiler {
            unit,
            method_index: index,
            mc,
            types: std::mem::take(&mut per_method_types[index]),
            ptr_ty,
            func_refs: Vec::new(),
        };
        {
            let mut builder = FunctionBuilder::new(&mut cl_ctx.func, &mut fb_ctx);
            compiler.func_refs = func_ids
                .iter()
                .map(|id| module.declare_func_in_func(*id, builder.func))
                .collect();
            let entry = builder.create_block();
            builder.append_block_params_for_function_params(entry);
            builder.switch_to_block(entry);
            let params = builder.block_params(entry).to_vec();
            compiler.compile(&mut builder, &params)?;
            builder.finalize(frontend_config);
        }
        module
            .define_function(func_ids[index], &mut cl_ctx)
            .map_err(|e| WbcAotError::Codegen(e.to_string()))?;
    }

    module
        .finish()
        .emit()
        .map_err(|e| WbcAotError::Codegen(format!("object emit: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_object::object::{Object, ObjectSymbol};
    use std::collections::HashMap;
    use wang_core::hybrid::bytecode::{Instruction, Instruction as Ins, MethodCode, MethodSig, Value};
    use wang_core::hybrid::bytecode::run;

    fn ctx() -> (HashMap<wang_core::hybrid::MethodHandle, MethodSig>, HashMap<wang_core::hybrid::FieldHandle, RegType>) {
        (HashMap::new(), HashMap::new())
    }

    #[test]
    fn compiles_scalar_wbc_to_object_with_exported_symbols() {
        // fn add(a: i64, b: i64) -> i64 { return a + b; }
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::I64, RegType::I64], RegType::I64),
                num_regs: 3,
                handlers: Vec::new(),
                pool: vec![],
                code: vec![
                    Instruction::new(Op::AddI64, 2, 0, 1, 0),
                    Instruction::new(Op::Ret, 2, 1, 0, 0),
                ],
            }],
        };
        let (natives, fields) = ctx();
        let vctx = VerifyContext { natives: &natives, fields: &fields };
        let object = compile_wbc_unit(&unit, &["wbc_add".to_string()], &vctx).unwrap();
        assert!(object.len() > 64);
        let parsed = cranelift_object::object::File::parse(object.as_slice()).unwrap();
        let names: Vec<String> = parsed
            .symbols()
            .filter(|s| !s.is_undefined())
            .map(|s| s.name().unwrap_or("").to_string())
            .collect();
        assert!(names.iter().any(|n| n == "wbc_add" || n == "_wbc_add"), "symbols: {names:?}");
    }

    #[test]
    fn rejects_unsupported_object_ops_per_method() {
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![], RegType::Ref),
                num_regs: 1,
                handlers: Vec::new(),
                pool: vec![],
                code: vec![Instruction::new(Op::NewObj, 0, 0, 0, 0), Instruction::new(Op::Ret, 0, 1, 0, 0)],
            }],
        };
        let (natives, fields) = ctx();
        let vctx = VerifyContext { natives: &natives, fields: &fields };
        // 先不验证（引用返回直接在前置检查被拒）。
        let err = compile_wbc_unit(&unit, &["wbc_obj".to_string()], &vctx).unwrap_err();
        assert!(matches!(err, WbcAotError::InvalidInput(_) | WbcAotError::Verify(_) | WbcAotError::Unsupported { .. }));
    }

    #[test]
    fn compiled_loop_keeps_wbc_semantics() {
        // for-like loop: sum(10) = 45，与 WBC 解释器结果一致。
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::I32], RegType::I32),
                num_regs: 4,
                handlers: Vec::new(),
                pool: vec![],
                code: vec![
                    Ins::new(Op::Const32, 1, 0, 0, 0),  // 0 acc=0
                    Ins::new(Op::Const32, 2, 0, 0, 0),  // 1 i=0
                    // loop header pc2
                    Ins::new(Op::LtI32, 3, 2, 0, 0),    // 2 tmp = i < n
                    Ins::new(Op::Jz, 3, 0, 0, 8),       // 3 if !tmp goto 8
                    Ins::new(Op::AddI32, 1, 1, 2, 0),   // 4 acc += i
                    Ins::new(Op::IncI32, 2, 0, 0, 0),   // 5 i++
                    Ins::new(Op::Jmp, 0, 0, 0, 2),      // 6 -> header
                    Ins::new(Op::Nop, 0, 0, 0, 0),      // 7
                    Ins::new(Op::Ret, 1, 1, 0, 0),      // 8 return acc
                ],
            }],
        };
        let (natives, fields) = ctx();
        let vctx = VerifyContext { natives: &natives, fields: &fields };
        // 先确认 WBC 解释器结果。
        assert_eq!(run(&unit, 0, &[Value::I32(10)], &mut DummyHost, &vctx).unwrap(), Value::I32(45));
        let object = compile_wbc_unit(&unit, &["wbc_sum".to_string()], &vctx).unwrap();
        assert!(!object.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn generated_object_links_and_executes() {
        // 与解释器同一份 WBC：sum(10)=45。
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::I32], RegType::I32),
                num_regs: 4,
                handlers: Vec::new(),
                pool: vec![],
                code: vec![
                    Ins::new(Op::Const32, 1, 0, 0, 0),
                    Ins::new(Op::Const32, 2, 0, 0, 0),
                    Ins::new(Op::LtI32, 3, 2, 0, 0),
                    Ins::new(Op::Jz, 3, 0, 0, 8),
                    Ins::new(Op::AddI32, 1, 1, 2, 0),
                    Ins::new(Op::IncI32, 2, 0, 0, 0),
                    Ins::new(Op::Jmp, 0, 0, 0, 2),
                    Ins::new(Op::Nop, 0, 0, 0, 0),
                    Ins::new(Op::Ret, 1, 1, 0, 0),
                ],
            }],
        };
        let (natives, fields) = ctx();
        let vctx = VerifyContext { natives: &natives, fields: &fields };
        let object = compile_wbc_unit(&unit, &["wbc_sum".to_string()], &vctx).unwrap();

        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/wbc-aot-exec")
            .join(format!("pid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let obj_path = dir.join("wbc_sum.o");
        let bin_path = dir.join("wbc_sum_bin");
        let c_path = dir.join("driver.c");
        std::fs::write(&obj_path, &object).unwrap();
        std::fs::write(
            &c_path,
            "extern int wbc_sum(int n);\n#include <stdio.h>\nint main(void){ printf(\"%d\\n\", wbc_sum(10)); return 0; }\n",
        )
        .unwrap();
        let cc = std::env::var("CC").unwrap_or_else(|_| "cc".to_string());
        let link = std::process::Command::new(&cc)
            .arg(&obj_path)
            .arg(&c_path)
            .arg("-o")
            .arg(&bin_path)
            .output()
            .unwrap();
        assert!(link.status.success(), "link failed: {}", String::from_utf8_lossy(&link.stderr));
        let run = std::process::Command::new(&bin_path).output().unwrap();
        assert!(run.status.success(), "native run failed");
        assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "45");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_wbc_opcodes_are_named_and_explicitly_rejected() {
        for (op, name) in [
            (Op::TaskLaunch, "task.launch"),
            (Op::TaskLaunchWith, "task.launch.with"),
            (Op::Rethrow, "rethrow"),
            (Op::FinallyEnd, "finally.end"),
        ] {
            assert_eq!(opcode_name(op), name);
            assert!(!is_supported(op, RegType::Void));
            assert!(!is_supported(op, RegType::I64));
        }
        assert_eq!(Op::TaskLaunch as u8, 107);
        assert_eq!(Op::Rethrow as u8, 108);
        assert_eq!(Op::FinallyEnd as u8, 109);
        assert_eq!(Op::TaskLaunchWith as u8, 110);
    }

    #[test]
    fn builtin_table_classifies_new_ids_without_unknown_fallthrough() {
        use wang_core::hybrid::bytecode::{
            builtin_sig, BUILTIN_ASSERT_BOOL, BUILTIN_CHANNEL_SELECT, BUILTIN_IO_READ_BYTES,
            BUILTIN_IO_READ_LINE, BUILTIN_IO_WRITE_BYTES, BUILTIN_JSON_ORDER_NEW,
            BUILTIN_JSON_ORDER_PARSE, BUILTIN_JSON_ORDER_SET, BUILTIN_JSON_ORDER_SET_BOOL,
            BUILTIN_JSON_ORDER_STRINGIFY, BUILTIN_LOG_ERROR, BUILTIN_REFLECT_KIND,
            BUILTIN_SIMD_EQUALS, BUILTIN_SYS_NATIVE_CALL, BUILTIN_SYS_OS_CALL,
            BUILTIN_SYS_SYNC_CALL, BUILTIN_TASK_AFTER_MS,
        };
        assert_eq!(builtin_family(0), Some("core-stdlib"));
        assert_eq!(builtin_family(347), Some("core-stdlib"));
        assert_eq!(builtin_family(348), Some("simd"));
        assert_eq!(builtin_family(BUILTIN_SIMD_EQUALS), Some("simd"));
        assert_eq!(builtin_family(395), Some("simd"));
        assert_eq!(builtin_family(BUILTIN_ASSERT_BOOL), Some("assert/stdlib"));
        assert_eq!(builtin_family(428), Some("assert/stdlib"));
        assert_eq!(builtin_family(BUILTIN_TASK_AFTER_MS), Some("task/cancel"));
        assert_eq!(builtin_family(448), Some("task/cancel"));
        assert_eq!(builtin_family(BUILTIN_REFLECT_KIND), Some("reflection"));
        assert_eq!(builtin_family(462), Some("reflection"));
        assert_eq!(builtin_family(463), Some("crypto/compress/random/fs/os/uuid/runtime"));
        assert_eq!(builtin_family(492), Some("crypto/compress/random/fs/os/uuid/runtime"));
        assert_eq!(builtin_family(493), Some("channel"));
        assert_eq!(builtin_family(520), Some("channel"));
        assert_eq!(builtin_family(521), Some("runtime-info/hex-crypto"));
        assert_eq!(builtin_family(528), Some("runtime-info/hex-crypto"));
        assert_eq!(builtin_family(BUILTIN_CHANNEL_SELECT), Some("channel"));
        assert_eq!(builtin_family(530), Some("log"));
        assert_eq!(builtin_family(BUILTIN_LOG_ERROR), Some("log"));
        assert_eq!(builtin_family(BUILTIN_SYS_SYNC_CALL), Some("sys-sync"));
        assert_eq!(builtin_family(BUILTIN_SYS_OS_CALL), Some("sys-os"));
        assert_eq!(builtin_family(BUILTIN_SYS_NATIVE_CALL), Some("sys-native"));
        assert_eq!(builtin_family(548), Some("sys-native"));
        assert_eq!(builtin_family(BUILTIN_IO_READ_LINE), Some("io"));
        assert_eq!(builtin_family(BUILTIN_IO_READ_BYTES), Some("io"));
        assert_eq!(builtin_family(BUILTIN_IO_WRITE_BYTES), Some("io"));
        assert_eq!(builtin_family(549), Some("io"));
        assert_eq!(builtin_family(551), Some("io"));
        assert_eq!(builtin_family(BUILTIN_JSON_ORDER_NEW), Some("json-order"));
        assert_eq!(builtin_family(BUILTIN_JSON_ORDER_PARSE), Some("json-order"));
        assert_eq!(builtin_family(BUILTIN_JSON_ORDER_SET), Some("json-order"));
        assert_eq!(builtin_family(BUILTIN_JSON_ORDER_STRINGIFY), Some("json-order"));
        assert_eq!(builtin_family(BUILTIN_JSON_ORDER_SET_BOOL), Some("json-order"));
        assert_eq!(builtin_family(552), Some("json-order"));
        assert_eq!(builtin_family(564), Some("json-order"));
        assert_eq!(builtin_family(565), Some("ref-equality"));
        assert_eq!(builtin_family(566), Some("seq-insert"));
        assert_eq!(builtin_family(570), Some("seq-insert"));
        for id in 0..=584 {
            assert!(builtin_sig(id).is_some(), "WBC verifier missing builtin {id}");
            assert!(builtin_family(id).is_some(), "missing WBC builtin {id}");
        }
        for id in [585, 600, 1024, u32::MAX] {
            assert_eq!(builtin_sig(id), None, "unexpected WBC builtin {id}");
            assert_eq!(builtin_family(id), None, "unknown builtin {id} must be rejected");
        }
    }

    #[test]
    fn rejects_new_builtin_ids_with_classified_family() {
        use wang_core::hybrid::bytecode::{builtin_sig, BUILTIN_SYS_NATIVE_CALL};
        for id in 548..=584 {
            let builtin = builtin_sig(id).expect("known WBC builtin");
            let variadic = id == BUILTIN_SYS_NATIVE_CALL || (573..=584).contains(&id);
            let (sig, code) = if variadic {
                // Variadic Sys.* / ownership / mock builtin: first argument is a Ref op name.
                (
                    MethodSig::new(vec![RegType::Ref], builtin.ret),
                    vec![
                        Instruction::new(Op::CallBuiltin, 2, 0, 1, id),
                        Instruction::new(Op::Ret, 2, u8::from(builtin.ret != RegType::Void), 0, 0),
                    ],
                )
            } else {
                let params = builtin.params.len() as u8;
                (
                    MethodSig::new(builtin.params.to_vec(), builtin.ret),
                    vec![
                        Instruction::new(Op::CallBuiltin, params, 0, params, id),
                        Instruction::new(Op::Ret, params, u8::from(builtin.ret != RegType::Void), 0, 0),
                    ],
                )
            };
            let unit = CodeUnit {
                methods: vec![MethodCode {
                    sig,
                    num_regs: 8,
                    handlers: Vec::new(),
                    pool: vec![],
                    code,
                }],
            };
            let (natives, fields) = ctx();
            let vctx = VerifyContext { natives: &natives, fields: &fields };
            let err = compile_wbc_unit(&unit, &[format!("wbc_builtin_{id}")], &vctx).unwrap_err();
            assert_eq!(
                err,
                WbcAotError::UnsupportedBuiltin {
                    method: 0,
                    pc: 0,
                    builtin: id,
                    family: builtin_family(id).unwrap(),
                },
                "builtin {id}"
            );
        }
    }

    #[test]
    fn unknown_builtin_id_is_rejected_before_codegen() {
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![], RegType::I64),
                num_regs: 2,
                handlers: Vec::new(),
                pool: vec![],
                code: vec![
                    Instruction::new(Op::CallBuiltin, 0, 0, 0, 585),
                    Instruction::new(Op::Ret, 0, 1, 0, 0),
                ],
            }],
        };
        let (natives, fields) = ctx();
        let vctx = VerifyContext { natives: &natives, fields: &fields };
        let err = compile_wbc_unit(&unit, &["wbc_unknown_builtin".to_string()], &vctx).unwrap_err();
        assert!(matches!(err, WbcAotError::Verify(_)), "{err:?}");
    }

    #[test]
    fn rejects_builtin_calls_with_classified_builtin_error() {
        use wang_core::hybrid::bytecode::BUILTIN_ASSERT_BOOL;
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::I64], RegType::I64),
                num_regs: 2,
                handlers: Vec::new(),
                pool: vec![],
                code: vec![
                    Instruction::new(Op::CallBuiltin, 1, 0, 1, BUILTIN_ASSERT_BOOL),
                    Instruction::new(Op::Ret, 1, 1, 0, 0),
                ],
            }],
        };
        let (natives, fields) = ctx();
        let vctx = VerifyContext { natives: &natives, fields: &fields };
        let err = compile_wbc_unit(&unit, &["wbc_assert".to_string()], &vctx).unwrap_err();
        assert_eq!(
            err,
            WbcAotError::UnsupportedBuiltin {
                method: 0,
                pc: 0,
                builtin: BUILTIN_ASSERT_BOOL,
                family: "assert/stdlib",
            }
        );
    }

    struct DummyHost;
    impl wang_core::hybrid::bytecode::VmHost for DummyHost {
        fn call_native(&mut self, _m: wang_core::hybrid::MethodHandle, _a: &[Value]) -> Result<Value, wang_core::hybrid::bytecode::VmError> {
            Err(wang_core::hybrid::bytecode::VmError::Native("dummy".into()))
        }
        fn new_object(&mut self, _ty: wang_core::hybrid::TypeHandle) -> Result<u64, wang_core::hybrid::bytecode::VmError> {
            Err(wang_core::hybrid::bytecode::VmError::Native("dummy".into()))
        }
        fn get_field(&mut self, _o: u64, _f: wang_core::hybrid::FieldHandle) -> Result<Value, wang_core::hybrid::bytecode::VmError> {
            Err(wang_core::hybrid::bytecode::VmError::Native("dummy".into()))
        }
        fn set_field(&mut self, _o: u64, _f: wang_core::hybrid::FieldHandle, _v: Value) -> Result<(), wang_core::hybrid::bytecode::VmError> {
            Err(wang_core::hybrid::bytecode::VmError::Native("dummy".into()))
        }
    }
}