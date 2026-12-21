//! 标量寄存器图（`ir::ScalarRegisterGraph`）→ WBC v1 字节码。
//!
//! 只接受可被 WyABI 标量字精确表达的指令子集：
//! - `i32`（Wang 默认 `int`）、`i64` 与 `bool`（在 WBC 中占一个 I64 寄存器，取 0/1）；
//! - 有符号 `i32`/`i64` 算术（溢出/除零语义与 VM `Integer::checked_arithmetic` 一致）、
//!   比较、`bool` 的 `And`/`Or`/`Eq`/`Ne`，以及整数间 `CastInteger`（窄化用回绕）；
//! - 其余宽度/无符号算术、浮点、字符串、非标量调用一律返回 `Err(Unsupported…)`，
//!   由调用方决定该函数只走 AOT（不生成错误字节码）。
//!
//! 调用约定：实参先 `Mov` 到该调用点独有的连续 scratch 窗口，再 `CallLocal`/`CallNative`；
//! 每个调用点独立窗口，避免控制流汇合时 scratch 寄存器类型冲突。

use crate::ast::{BinOp, UnOp};
use crate::hybrid::abi::MethodHandle;
use crate::hybrid::bytecode::{
    Instruction, MethodCode, MethodSig, Op, PoolConst, RegType, MAX_REGS,
};
use crate::ir::{Integer, ScalarRegisterGraph, ScalarRegisterKind, ScalarRegisterOp};
use crate::types::{IntTy, UIntTy};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LowerError {
    UnsupportedKind(&'static str),
    UnsupportedOp(&'static str),
    UnsupportedBinary(&'static str),
    UnsupportedCast,
    UnsupportedCall(String),
    TooManyRegisters(usize),
    BadShape(&'static str),
}

impl std::fmt::Display for LowerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for LowerError {}

/// 被调目标：本代码单元内的字节码方法，或由 AOT/宿主提供的方法槽。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallTarget {
    Local(u32),
    Native(MethodHandle),
}

/// Wang 标量种类 → WBC 寄存器类型。bool 以 I64 0/1 承载。
fn kind_reg(kind: ScalarRegisterKind) -> Result<RegType, LowerError> {
    match kind {
        ScalarRegisterKind::Integer(Integer::Signed(IntTy::I32)) => Ok(RegType::I32),
        ScalarRegisterKind::Integer(Integer::Signed(IntTy::I64)) => Ok(RegType::I64),
        ScalarRegisterKind::Bool => Ok(RegType::I64),
        _ => Err(LowerError::UnsupportedKind("register")),
    }
}

fn signed_width(kind: ScalarRegisterKind) -> Option<IntTy> {
    match kind {
        ScalarRegisterKind::Integer(Integer::Signed(w)) => Some(w),
        _ => None,
    }
}

struct Patch {
    instr_pc: usize,
    old_target: usize,
}

/// 降低一个已验证的标量寄存器图。`resolve(module, name)` 负责解析调用目标；
/// 返回 `None` 表示被调函数不可用，整个方法不可降低。
pub fn lower_scalar_graph(
    graph: &ScalarRegisterGraph,
    resolve: &dyn Fn(usize, &str) -> Option<CallTarget>,
) -> Result<MethodCode, LowerError> {
    let kinds = graph.register_kinds();
    let ops = graph.instructions();
    for k in kinds {
        kind_reg(*k)?;
    }
    let ret_type = kind_reg(graph.result())?;
    if kinds.len() + 2 >= MAX_REGS {
        return Err(LowerError::TooManyRegisters(kinds.len()));
    }

    let mut scratch_total = 0usize;
    let mut has_range = false;
    for op in ops {
        match op {
            ScalarRegisterOp::Call { args, .. } => scratch_total += args.len(),
            ScalarRegisterOp::RangeCheck { .. } => has_range = true,
            _ => {}
        }
    }
    let range_tmp = kinds.len() + scratch_total;
    let total_regs = range_tmp + usize::from(has_range);
    if total_regs > MAX_REGS {
        return Err(LowerError::TooManyRegisters(total_regs));
    }

    let mut code: Vec<Instruction> = Vec::new();
    let mut pool: Vec<PoolConst> = Vec::new();
    let mut labels: Vec<usize> = Vec::with_capacity(ops.len());
    let mut patches: Vec<Patch> = Vec::new();
    let mut next_scratch = kinds.len();

    let mut emit = |code: &mut Vec<Instruction>, op: Op, a: u8, b: u8, c: u8, imm: u32| -> usize {
        let pc = code.len();
        code.push(Instruction::new(op, a, b, c, imm));
        pc
    };

    for op in ops {
        labels.push(code.len());
        match op {
            ScalarRegisterOp::Statement(_) | ScalarRegisterOp::EndStatement => {
                emit(&mut code, Op::Nop, 0, 0, 0, 0);
            }
            ScalarRegisterOp::Const(dst, bits) => {
                let kind = kinds[dst.index()];
                if signed_width(kind) == Some(IntTy::I32) {
                    emit(&mut code, Op::Const32, dst.index() as u8, 0, 0, *bits as i32 as u32);
                } else {
                    let pool_index = match pool
                        .iter()
                        .position(|c| matches!(c, PoolConst::I64(v) if *v == *bits))
                    {
                        Some(i) => i,
                        None => {
                            pool.push(PoolConst::I64(*bits));
                            pool.len() - 1
                        }
                    };
                    emit(&mut code, Op::Const64, dst.index() as u8, 0, 0, pool_index as u32);
                }
            }
            ScalarRegisterOp::Copy(dst, src) => {
                emit(&mut code, Op::Mov, dst.index() as u8, src.index() as u8, 0, 0);
            }
            ScalarRegisterOp::CastInteger { dst, input } => {
                let from = kinds[input.index()];
                let to = kinds[dst.index()];
                let (op, imm) = match (from, to) {
                    (
                        ScalarRegisterKind::Integer(Integer::Signed(IntTy::I32)),
                        ScalarRegisterKind::Integer(Integer::Signed(IntTy::I32)),
                    ) => (Op::WrapI32, 2),
                    (
                        ScalarRegisterKind::Integer(Integer::Signed(IntTy::I64)),
                        ScalarRegisterKind::Integer(Integer::Signed(IntTy::I32)),
                    ) => (Op::TruncI64ToI32, 0),
                    (
                        ScalarRegisterKind::Integer(Integer::Signed(IntTy::I32)),
                        ScalarRegisterKind::Integer(Integer::Signed(IntTy::I64)),
                    ) => (Op::WidenI32ToI64, 0),
                    (
                        ScalarRegisterKind::Integer(Integer::Signed(IntTy::I64)),
                        ScalarRegisterKind::Integer(Integer::Signed(IntTy::I64)),
                    ) => (Op::WrapI64, 6),
                    _ => return Err(LowerError::UnsupportedCast),
                };
                emit(&mut code, op, dst.index() as u8, input.index() as u8, 0, imm);
            }
            ScalarRegisterOp::Unary { dst, operator, input } => {
                let kind = kinds[input.index()];
                if kinds[dst.index()] != kind {
                    return Err(LowerError::UnsupportedOp("unary kind"));
                }
                let op = match (operator, kind) {
                    (UnOp::Neg, ScalarRegisterKind::Integer(Integer::Signed(IntTy::I64))) => Op::NegI64,
                    (UnOp::Neg, ScalarRegisterKind::Integer(Integer::Signed(IntTy::I32))) => Op::NegI32,
                    (UnOp::Not, ScalarRegisterKind::Bool) => Op::NotI64,
                    _ => return Err(LowerError::UnsupportedOp("unary operator/kind")),
                };
                emit(&mut code, op, dst.index() as u8, input.index() as u8, 0, 0);
            }
            ScalarRegisterOp::Binary { dst, operator, left, right, width, .. } => {
                let kl = kinds[left.index()];
                let kr = kinds[right.index()];
                let kd = kinds[dst.index()];
                let dl = kind_reg(kl)?;
                let dr = kind_reg(kr)?;
                let dd = kind_reg(kd)?;
                if dl != dr {
                    return Err(LowerError::UnsupportedBinary("operand kinds differ"));
                }
                let compares = matches!(
                    operator,
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                );
                let mapped = if compares {
                    // 比较结果类型是 bool，Compute.integer 因此为 None；操作数宽度取自寄存器 kind。
                    if kd != ScalarRegisterKind::Bool || dd != RegType::I64 {
                        return Err(LowerError::UnsupportedBinary("compare dst kind"));
                    }
                    let signed = signed_width(kl);
                    if signed == Some(IntTy::I64) {
                        Some(match operator {
                            BinOp::Eq => Op::EqI64,
                            BinOp::Ne => Op::NeI64,
                            BinOp::Lt => Op::LtI64,
                            BinOp::Le => Op::LeI64,
                            BinOp::Gt => Op::GtI64,
                            BinOp::Ge => Op::GeI64,
                            _ => unreachable!(),
                        })
                    } else if signed == Some(IntTy::I32) {
                        Some(match operator {
                            BinOp::Eq => Op::EqI32,
                            BinOp::Ne => Op::NeI32,
                            BinOp::Lt => Op::LtI32,
                            BinOp::Le => Op::LeI32,
                            BinOp::Gt => Op::GtI32,
                            BinOp::Ge => Op::GeI32,
                            _ => unreachable!(),
                        })
                    } else if kl == ScalarRegisterKind::Bool && kr == ScalarRegisterKind::Bool {
                        match operator {
                            BinOp::Eq => Some(Op::EqI64),
                            BinOp::Ne => Some(Op::NeI64),
                            _ => None,
                        }
                    } else {
                        None
                    }
                } else if matches!(operator, BinOp::And | BinOp::Or) {
                    if kl != ScalarRegisterKind::Bool
                        || kr != ScalarRegisterKind::Bool
                        || kd != ScalarRegisterKind::Bool
                    {
                        return Err(LowerError::UnsupportedBinary("bool and/or kinds"));
                    }
                    Some(if *operator == BinOp::And { Op::AndI64 } else { Op::OrI64 })
                } else {
                    let Some(Integer::Signed(w)) = width else {
                        return Err(LowerError::UnsupportedBinary("arithmetic width"));
                    };
                    let op = match (w, operator) {
                        (IntTy::I64, BinOp::Add) => Op::AddI64,
                        (IntTy::I64, BinOp::Sub) => Op::SubI64,
                        (IntTy::I64, BinOp::Mul) => Op::MulI64,
                        (IntTy::I64, BinOp::Div) => Op::DivI64,
                        (IntTy::I64, BinOp::Mod) => Op::ModI64,
                        (IntTy::I32, BinOp::Add) => Op::AddI32,
                        (IntTy::I32, BinOp::Sub) => Op::SubI32,
                        (IntTy::I32, BinOp::Mul) => Op::MulI32,
                        (IntTy::I32, BinOp::Div) => Op::DivI32,
                        (IntTy::I32, BinOp::Mod) => Op::ModI32,
                        _ => return Err(LowerError::UnsupportedBinary("operator/width")),
                    };
                    if *w == IntTy::I32 {
                        if dl != RegType::I32 || dd != RegType::I32 {
                            return Err(LowerError::UnsupportedBinary("i32 operand/dst kind"));
                        }
                    } else if dl != RegType::I64 || dd != RegType::I64 {
                        return Err(LowerError::UnsupportedBinary("i64 operand/dst kind"));
                    }
                    if kl != kd || kr != kd {
                        return Err(LowerError::UnsupportedBinary("arithmetic kind mismatch"));
                    }
                    Some(op)
                };
                let Some(mapped) = mapped else {
                    return Err(LowerError::UnsupportedBinary("operator/kind"));
                };
                emit(
                    &mut code,
                    mapped,
                    dst.index() as u8,
                    left.index() as u8,
                    right.index() as u8,
                    0,
                );
            }
            ScalarRegisterOp::If { input, equals, target } => {
                let op = if *equals { Op::Jnz } else { Op::Jz };
                let pc = emit(&mut code, op, input.index() as u8, 0, 0, 0);
                patches.push(Patch { instr_pc: pc, old_target: *target });
            }
            ScalarRegisterOp::Jump(target) => {
                let pc = emit(&mut code, Op::Jmp, 0, 0, 0, 0);
                patches.push(Patch { instr_pc: pc, old_target: *target });
            }
            ScalarRegisterOp::RangeStart { cursor, limit, start, end } => {
                emit(&mut code, Op::Mov, cursor.index() as u8, start.index() as u8, 0, 0);
                emit(&mut code, Op::Mov, limit.index() as u8, end.index() as u8, 0, 0);
            }
            ScalarRegisterOp::RangeCheck { cursor, limit, exit, .. } => {
                let kind = kinds[cursor.index()];
                let cmp = match signed_width(kind) {
                    Some(IntTy::I32) => Op::LtI32,
                    Some(IntTy::I64) => Op::LtI64,
                    _ => return Err(LowerError::UnsupportedKind("range cursor")),
                };
                emit(
                    &mut code,
                    cmp,
                    range_tmp as u8,
                    cursor.index() as u8,
                    limit.index() as u8,
                    0,
                );
                let pc = emit(&mut code, Op::Jz, range_tmp as u8, 0, 0, 0);
                patches.push(Patch { instr_pc: pc, old_target: *exit });
            }
            ScalarRegisterOp::WhileHead { .. } => {
                emit(&mut code, Op::Nop, 0, 0, 0, 0);
            }
            ScalarRegisterOp::WhileCheck { header, input } => {
                let exit = match ops.get(*header) {
                    Some(ScalarRegisterOp::WhileHead { exit, .. }) => *exit,
                    _ => return Err(LowerError::BadShape("while check header")),
                };
                let pc = emit(&mut code, Op::Jz, input.index() as u8, 0, 0, 0);
                patches.push(Patch { instr_pc: pc, old_target: exit });
            }
            ScalarRegisterOp::LoopNext { header } => match ops.get(*header) {
                Some(ScalarRegisterOp::RangeCheck { cursor, .. }) => {
                    let inc = match signed_width(kinds[cursor.index()]) {
                        Some(IntTy::I32) => Op::IncI32,
                        Some(IntTy::I64) => Op::IncI64,
                        _ => return Err(LowerError::UnsupportedKind("range cursor")),
                    };
                    emit(&mut code, inc, cursor.index() as u8, 0, 0, 0);
                    let pc = emit(&mut code, Op::Jmp, 0, 0, 0, 0);
                    patches.push(Patch { instr_pc: pc, old_target: *header });
                }
                Some(ScalarRegisterOp::WhileHead { .. }) => {
                    let pc = emit(&mut code, Op::Jmp, 0, 0, 0, 0);
                    patches.push(Patch { instr_pc: pc, old_target: *header });
                }
                _ => return Err(LowerError::BadShape("loop next header")),
            },
            ScalarRegisterOp::Call { dst, module, name, args, .. } => {
                let target = resolve(*module, name).ok_or_else(|| {
                    LowerError::UnsupportedCall(format!("m{module}::{name}"))
                })?;
                let base = next_scratch;
                next_scratch += args.len();
                for (i, arg) in args.iter().enumerate() {
                    emit(
                        &mut code,
                        Op::Mov,
                        (base + i) as u8,
                        arg.index() as u8,
                        0,
                        0,
                    );
                }
                let (op, imm) = match target {
                    CallTarget::Local(index) => (Op::CallLocal, index),
                    CallTarget::Native(handle) => (Op::CallNative, handle.0),
                };
                emit(
                    &mut code,
                    op,
                    dst.index() as u8,
                    base as u8,
                    args.len() as u8,
                    imm,
                );
            }
            ScalarRegisterOp::Return(reg) => {
                emit(&mut code, Op::Ret, reg.index() as u8, 1, 0, 0);
            }
        }
    }
    debug_assert_eq!(next_scratch, range_tmp);
    for patch in patches {
        let new_target = *labels
            .get(patch.old_target)
            .ok_or(LowerError::BadShape("jump target"))?;
        code[patch.instr_pc].imm = new_target as u32;
    }
    if code.is_empty() {
        return Err(LowerError::BadShape("empty"));
    }
    let mut params = Vec::with_capacity(graph.parameter_count());
    for i in 0..graph.parameter_count() {
        params.push(kind_reg(kinds[i])?);
    }
    Ok(MethodCode {
        sig: MethodSig::new(params, ret_type),
        num_regs: total_regs as u16,
        code,
        pool,
        handlers: Vec::new(),
    })
}

// 窄宽度类型只出现在寄存器 kind 中（物理槽仍是 i32）；UIntTy 引用保持与宽窄判断同源。
#[allow(dead_code)]
fn _width_domain(kind: ScalarRegisterKind) -> Option<u32> {
    match kind {
        ScalarRegisterKind::Integer(i) => Some(i.bits()),
        ScalarRegisterKind::Bool => None,
    }
}

#[allow(dead_code)]
fn _unsigned_marker(_: UIntTy) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hybrid::abi::{FieldHandle, TypeHandle};
    use crate::hybrid::bytecode::{run, verify_unit, Value, VerifyContext, VmHost};
    use std::collections::HashMap;

    struct NoHost;
    impl VmHost for NoHost {
        fn call_native(&mut self, _m: MethodHandle, _a: &[Value]) -> Result<Value, crate::hybrid::bytecode::VmError> {
            Err(crate::hybrid::bytecode::VmError::Native("unexpected".into()))
        }
        fn new_object(&mut self, _t: TypeHandle) -> Result<u64, crate::hybrid::bytecode::VmError> {
            Err(crate::hybrid::bytecode::VmError::Native("unexpected".into()))
        }
        fn get_field(&mut self, _o: u64, _f: FieldHandle) -> Result<Value, crate::hybrid::bytecode::VmError> {
            Err(crate::hybrid::bytecode::VmError::Native("unexpected".into()))
        }
        fn set_field(&mut self, _o: u64, _f: FieldHandle, _v: Value) -> Result<(), crate::hybrid::bytecode::VmError> {
            Err(crate::hybrid::bytecode::VmError::Native("unexpected".into()))
        }
    }

    fn load(source: &str) -> std::sync::Arc<crate::checker::CheckedProject> {
        crate::driver::build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap()
    }

    fn lower_named(
        project: &crate::checker::CheckedProject,
        key: &str,
        local_indices: &HashMap<String, u32>,
    ) -> MethodCode {
        let f = project.functions.get(key).unwrap();
        let graph = crate::ir::checked_scalar_register_graph(project, f).unwrap();
        lower_scalar_graph(&graph, &|module, name| {
            local_indices
                .get(&format!("m{module}::{name}"))
                .copied()
                .map(CallTarget::Local)
        })
        .unwrap()
    }

    #[test]
    fn lowers_i32_loop_to_verified_wbc() {
        let project = load(
            "fn sum(n: int32) -> int32 { var acc: int32 = 0; var i: int32 = 0; while (i < n) { acc = acc + i; i = i + 1; } return acc; }\n\
fn add(a: int32, b: int32) -> int32 { return a + b; }\n\
fn main() {}",
        );
        let mut indices = HashMap::new();
        indices.insert("m0::add".to_string(), 1u32);
        let m_sum = lower_named(&project, "m0::sum", &indices);
        let m_add = lower_named(&project, "m0::add", &indices);
        let unit = crate::hybrid::bytecode::CodeUnit { methods: vec![m_sum, m_add] };
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext { natives: &natives, fields: &fields };
        verify_unit(&unit.methods, &ctx).unwrap();
        let mut host = NoHost;
        assert_eq!(run(&unit, 0, &[Value::I32(10)], &mut host, &ctx).unwrap(), Value::I32(45));
        assert_eq!(run(&unit, 0, &[Value::I32(0)], &mut host, &ctx).unwrap(), Value::I32(0));
        // 溢出语义与 VM 一致：i32 相加溢出必须失败而不是静默回绕。
        assert!(matches!(
            run(&unit, 1, &[Value::I32(i32::MAX), Value::I32(1)], &mut host, &ctx),
            Err(crate::hybrid::bytecode::VmError::IntegerOverflow)
        ));
    }

    #[test]
    fn lowers_range_loop_and_local_call() {
        let source = "fn add(a: int64, b: int64) -> int64 { return a + b; }\n\
fn total(n: int64) -> int64 { var s: int64 = 0; for i in 0..n { s = add(s, i); } return s; }\n\
fn main() {}";
        let project = load(source);
        let mut indices = HashMap::new();
        indices.insert("m0::add".to_string(), 0u32);
        let m_add = lower_named(&project, "m0::add", &indices);
        let m_total = lower_named(&project, "m0::total", &indices);
        let unit = crate::hybrid::bytecode::CodeUnit { methods: vec![m_add, m_total] };
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext { natives: &natives, fields: &fields };
        verify_unit(&unit.methods, &ctx).unwrap();
        let mut host = NoHost;
        assert_eq!(run(&unit, 1, &[Value::I64(10)], &mut host, &ctx).unwrap(), Value::I64(45));
    }

    #[test]
    fn lowers_i64_bool_and_casts() {
        let source = "fn mix(n: int64, flag: bool) -> int64 { var acc: int64 = n; if (!flag) { acc = acc - 1; } let small: int32 = acc as int32; let back: int64 = small as int64; return acc + back; } fn main() {}";
        let project = load(source);
        let method = lower_named(&project, "m0::mix", &HashMap::new());
        let unit = crate::hybrid::bytecode::CodeUnit { methods: vec![method] };
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext { natives: &natives, fields: &fields };
        verify_unit(&unit.methods, &ctx).unwrap();
        let mut host = NoHost;
        assert_eq!(
            run(&unit, 0, &[Value::I64(10), Value::I64(1)], &mut host, &ctx).unwrap(),
            Value::I64(20)
        );
        // false → acc 变成 9，small=9，back=9 → 18。
        assert_eq!(
            run(&unit, 0, &[Value::I64(10), Value::I64(0)], &mut host, &ctx).unwrap(),
            Value::I64(18)
        );
    }

    #[test]
    fn unsupported_widths_and_ops_are_rejected_explicitly() {
        // uint32 算术不在切片内：必须显式拒绝而不是错译。
        let project = load("fn shrunk(n: uint32) -> uint32 { return n + 1; } fn main() {}");
        let f = project.functions.get("m0::shrunk").unwrap();
        let graph = crate::ir::checked_scalar_register_graph(&project, f).unwrap();
        assert!(matches!(
            lower_scalar_graph(&graph, &|_, _| None),
            Err(LowerError::UnsupportedKind(_))
        ));

        // 未解析的调用必须整体拒绝。
        let project = load("fn callee(x: int) -> int { return x; } fn caller(x: int) -> int { return callee(x); } fn main() {}");
        let f = project.functions.get("m0::caller").unwrap();
        let graph = crate::ir::checked_scalar_register_graph(&project, f).unwrap();
        assert!(matches!(
            lower_scalar_graph(&graph, &|_, _| None),
            Err(LowerError::UnsupportedCall(_))
        ));
        // 同名调用在解析器给出目标后可以正常降低。
        let f = project.functions.get("m0::callee").unwrap();
        let callee_graph = crate::ir::checked_scalar_register_graph(&project, f).unwrap();
        let lowered = lower_scalar_graph(&callee_graph, &|_, _| None).unwrap();
        assert!(!lowered.code.is_empty());
    }
}
