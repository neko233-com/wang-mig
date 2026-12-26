//! 标量寄存器图（`ir::ScalarRegisterGraph`）→ WBC v1 字节码。
//!
//! 只接受可被 WyABI 标量字精确表达的指令子集：
//! - `i32`（Wang 默认 `int`）、`i64` 与 `bool`（在 WBC 中占一个 I64 寄存器，取 0/1）；
//! - 有符号 `i32`/`i64` 算术（溢出/除零语义与 VM `Integer::checked_arithmetic` 一致）、
//!   binary64 算术/取负/比较/取余、有符号/无符号整数排序比较、标量转换、
//!   `bool` 的 `And`/`Or`/`Eq`/`Ne`，以及整数间 `CastInteger`（窄化用回绕）；
//! - 其余宽度、无符号移位、binary32、字符串、对象和非标量调用一律返回
//!   `Err(Unsupported…)`，由调用方决定该函数只走 AOT 或保留 WBC 解释兜底。
//!
//! 调用约定：实参先 `Mov` 到连续 scratch 窗口，再 `CallLocal`/`CallNative`；
//! scratch 窗口按实参 `RegType` 序列共享，既避免寄存器预算膨胀，又保证控制流
//! 汇合时同一 scratch 槽位的类型始终一致。

use crate::ast::{BinOp, UnOp};
use crate::hybrid::abi::{FieldHandle, MethodHandle, TypeHandle};
use crate::hybrid::bytecode::{
    Instruction, MethodCode, MethodSig, Op, PoolConst, RegType, MAX_REGS,
    BUILTIN_RECORD_GET_F64, BUILTIN_RECORD_GET_I32, BUILTIN_RECORD_GET_I64,
    BUILTIN_RECORD_GET_REF, BUILTIN_RECORD_SET_F64, BUILTIN_RECORD_SET_I32,
    BUILTIN_RECORD_SET_I64, BUILTIN_RECORD_SET_REF, BUILTIN_REF_EQUALS,
};
use crate::ir::{
    Integer, IntegerShiftOp, ScalarRegisterGraph, ScalarRegisterKind, ScalarRegisterOp,
};
use crate::types::{FloatTy, IntTy, UIntTy};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LowerError {
    UnsupportedKind(&'static str),
    UnsupportedOp(&'static str),
    UnsupportedBinary(&'static str),
    UnsupportedCast,
    UnsupportedCall(String),
    TooManyRegisters(usize),
    BadShape(&'static str),
    UnknownSymbol(String),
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
        ScalarRegisterKind::Integer(
            Integer::Signed(IntTy::I8 | IntTy::I16 | IntTy::I32)
            | Integer::Unsigned(UIntTy::U8 | UIntTy::U16 | UIntTy::U32),
        ) => Ok(RegType::I32),
        ScalarRegisterKind::Integer(
            Integer::Signed(IntTy::I64) | Integer::Unsigned(UIntTy::U64),
        ) => Ok(RegType::I64),
        ScalarRegisterKind::Float(FloatTy::F32 | FloatTy::F64) => Ok(RegType::F64),
        ScalarRegisterKind::Bool => Ok(RegType::I64),
        ScalarRegisterKind::Str | ScalarRegisterKind::Ref => Ok(RegType::Ref),
        ScalarRegisterKind::PayloadEnum => Ok(RegType::I64),
        ScalarRegisterKind::InlineSum => Ok(RegType::Ref),
        ScalarRegisterKind::Void => Ok(RegType::Void),
        _ => Err(LowerError::UnsupportedKind("register")),
    }
}

fn intern_scratch_pattern(
    patterns: &mut Vec<(Vec<RegType>, usize)>,
    total: &mut usize,
    pattern: Vec<RegType>,
) -> usize {
    if pattern.is_empty() {
        return 0;
    }
    if let Some((_, offset)) = patterns
        .iter()
        .find(|(existing, _)| *existing == pattern)
    {
        return *offset;
    }
    let offset = *total;
    *total += pattern.len();
    patterns.push((pattern, offset));
    offset
}

fn intern_i64_pool(pool: &mut Vec<PoolConst>, value: i64) -> u32 {
    if let Some(index) = pool
        .iter()
        .position(|c| matches!(c, PoolConst::I64(x) if *x == value))
    {
        return index as u32;
    }
    pool.push(PoolConst::I64(value));
    (pool.len() - 1) as u32
}

fn emit_narrow_normalize(
    code: &mut Vec<Instruction>,
    dst: u8,
    kind: ScalarRegisterKind,
    tmp_i64: u8,
) {
    match kind {
        ScalarRegisterKind::Integer(Integer::Signed(IntTy::I8)) => {
            code.push(Instruction::new(Op::WrapI32, dst, dst, 0, 0));
        }
        ScalarRegisterKind::Integer(Integer::Signed(IntTy::I16)) => {
            code.push(Instruction::new(Op::WrapI32, dst, dst, 0, 1));
        }
        ScalarRegisterKind::Integer(Integer::Unsigned(UIntTy::U8)) => {
            code.push(Instruction::new(Op::WidenI32ToI64, tmp_i64, dst, 0, 0));
            code.push(Instruction::new(Op::WrapI64, tmp_i64, tmp_i64, 0, 3));
            code.push(Instruction::new(Op::TruncI64ToI32, dst, tmp_i64, 0, 0));
        }
        ScalarRegisterKind::Integer(Integer::Unsigned(UIntTy::U16)) => {
            code.push(Instruction::new(Op::WidenI32ToI64, tmp_i64, dst, 0, 0));
            code.push(Instruction::new(Op::WrapI64, tmp_i64, tmp_i64, 0, 4));
            code.push(Instruction::new(Op::TruncI64ToI32, dst, tmp_i64, 0, 0));
        }
        _ => {}
    }
}

fn signed_width(kind: ScalarRegisterKind) -> Option<IntTy> {
    match kind {
        ScalarRegisterKind::Integer(Integer::Signed(w)) => Some(w),
        _ => None,
    }
}

fn unsigned_width(kind: ScalarRegisterKind) -> Option<UIntTy> {
    match kind {
        ScalarRegisterKind::Integer(Integer::Unsigned(w)) => Some(w),
        _ => None,
    }
}

struct Patch {
    instr_pc: usize,
    old_target: usize,
}

/// 类/接口符号映射：寄存器图只携带源码键，镜像句柄由构建期解析。
#[derive(Default)]
pub struct LowerMaps<'a> {
    pub type_handles: Option<&'a HashMap<String, TypeHandle>>,
    pub field_handles: Option<&'a HashMap<(String, String), FieldHandle>>,
    pub method_handles: Option<&'a HashMap<String, MethodHandle>>,
    pub global_slots: Option<&'a HashMap<String, u32>>,
}

/// 降低一个已验证的标量寄存器图。`resolve(module, name)` 负责解析调用目标；
/// 返回 `None` 表示被调函数不可用，整个方法不可降低。
pub fn lower_scalar_graph(
    graph: &ScalarRegisterGraph,
    resolve: &dyn Fn(usize, &str) -> Option<CallTarget>,
) -> Result<MethodCode, LowerError> {
    lower_scalar_graph_mapped(graph, resolve, &LowerMaps::default())
}

/// 同 [`lower_scalar_graph`]，并提供类/接口/字段/方法的镜像句柄解析。
pub fn lower_scalar_graph_mapped(
    graph: &ScalarRegisterGraph,
    resolve: &dyn Fn(usize, &str) -> Option<CallTarget>,
    maps: &LowerMaps<'_>,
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

    let mut scratch_patterns: Vec<(Vec<RegType>, usize)> = Vec::new();
    let mut scratch_total = 0usize;
    let mut has_range = false;
    let mut has_payload = false;
    let mut has_shift = false;
    for op in ops {
        match op {
            ScalarRegisterOp::Call { args, .. }
            | ScalarRegisterOp::Builtin { args, .. }
            | ScalarRegisterOp::CallMethod { args, .. }
            | ScalarRegisterOp::CallInterface { args, .. } => {
                let pattern = args
                    .iter()
                    .map(|arg| kind_reg(kinds[arg.index()]))
                    .collect::<Result<Vec<_>, _>>()?;
                intern_scratch_pattern(&mut scratch_patterns, &mut scratch_total, pattern);
            }
            ScalarRegisterOp::TaskLaunch { args, token, .. } => {
                let mut pattern = Vec::with_capacity(args.len() + usize::from(token.is_some()));
                if let Some(token) = token {
                    pattern.push(kind_reg(kinds[token.index()])?);
                }
                for arg in args {
                    pattern.push(kind_reg(kinds[arg.index()])?);
                }
                intern_scratch_pattern(&mut scratch_patterns, &mut scratch_total, pattern);
            }
            ScalarRegisterOp::RecordSetLane { input, .. } => {
                let pattern = vec![
                    RegType::Ref,
                    RegType::I32,
                    RegType::I32,
                    kind_reg(kinds[input.index()])?,
                ];
                intern_scratch_pattern(&mut scratch_patterns, &mut scratch_total, pattern);
            }
            ScalarRegisterOp::RecordGetLane { .. } => {
                let pattern = vec![RegType::Ref, RegType::I32, RegType::I32];
                intern_scratch_pattern(&mut scratch_patterns, &mut scratch_total, pattern);
            }
            ScalarRegisterOp::RecordGetLaneDynamic { index, .. } => {
                let pattern = vec![
                    RegType::Ref,
                    RegType::I32,
                    kind_reg(kinds[index.index()])?,
                ];
                intern_scratch_pattern(&mut scratch_patterns, &mut scratch_total, pattern);
            }
            ScalarRegisterOp::Binary {
                operator: BinOp::Eq | BinOp::Ne,
                left,
                right,
                ..
            } if matches!(kind_reg(kinds[left.index()]), Ok(RegType::Ref))
                && matches!(kind_reg(kinds[right.index()]), Ok(RegType::Ref)) =>
            {
                intern_scratch_pattern(
                    &mut scratch_patterns,
                    &mut scratch_total,
                    vec![RegType::Ref, RegType::Ref],
                );
            }
            ScalarRegisterOp::RangeCheck { .. } => has_range = true,
            ScalarRegisterOp::IntegerShift { .. } => has_shift = true,
            ScalarRegisterOp::PayloadPack { .. }
            | ScalarRegisterOp::PayloadTest { .. }
            | ScalarRegisterOp::PayloadExtract { .. } => has_payload = true,
            _ => {}
        }
    }
    let has_narrow = kinds.iter().any(|kind| {
        matches!(
            kind,
            ScalarRegisterKind::Integer(
                Integer::Signed(IntTy::I8 | IntTy::I16)
                    | Integer::Unsigned(UIntTy::U8 | UIntTy::U16)
            )
        )
    });
    let range_tmp = kinds.len() + scratch_total;
    let payload_tmp = range_tmp + usize::from(has_range);
    let total_regs = payload_tmp + if has_payload || has_narrow || has_shift { 4 } else { 0 };
    if total_regs > MAX_REGS {
        return Err(LowerError::TooManyRegisters(total_regs));
    }

    let mut code: Vec<Instruction> = Vec::new();
    let mut pool: Vec<PoolConst> = Vec::new();
    let mut labels: Vec<usize> = Vec::with_capacity(ops.len());
    let mut patches: Vec<Patch> = Vec::new();
    let scratch_window = |pattern: &[RegType]| -> usize {
        if pattern.is_empty() {
            return 0;
        }
        scratch_patterns
            .iter()
            .find(|(existing, _)| existing.as_slice() == pattern)
            .map(|(_, offset)| kinds.len() + *offset)
            .unwrap_or(0)
    };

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
                if kind_reg(kind)? == RegType::I32 {
                    emit(
                        &mut code,
                        Op::Const32,
                        dst.index() as u8,
                        0,
                        0,
                        *bits as i32 as u32,
                    );
                } else {
                    let constant = match kind {
                        ScalarRegisterKind::Float(FloatTy::F32) => {
                            PoolConst::F64(f64::from(f32::from_bits(*bits as u32)))
                        }
                        ScalarRegisterKind::Float(FloatTy::F64) => {
                            PoolConst::F64(f64::from_bits(*bits as u64))
                        }
                        _ => PoolConst::I64(*bits),
                    };
                    let pool_index = match pool.iter().position(|c| match (c, &constant) {
                        (PoolConst::I64(x), PoolConst::I64(y)) => x == y,
                        // Compare IEEE bits so distinct NaN payloads are not merged.
                        (PoolConst::F64(x), PoolConst::F64(y)) => x.to_bits() == y.to_bits(),
                        _ => false,
                    }) {
                        Some(i) => i,
                        None => {
                            pool.push(constant);
                            pool.len() - 1
                        }
                    };
                    emit(
                        &mut code,
                        Op::Const64,
                        dst.index() as u8,
                        0,
                        0,
                        pool_index as u32,
                    );
                }
            }
            ScalarRegisterOp::BytesConst(dst, bytes) => {
                let constant = PoolConst::Bytes(bytes.to_vec());
                let pool_index = match pool.iter().position(|c| match (c, &constant) {
                    (PoolConst::Bytes(a), PoolConst::Bytes(b)) => a == b,
                    _ => false,
                }) {
                    Some(i) => i,
                    None => {
                        pool.push(constant);
                        pool.len() - 1
                    }
                };
                emit(
                    &mut code,
                    Op::Const64,
                    dst.index() as u8,
                    0,
                    0,
                    pool_index as u32,
                );
            }
            ScalarRegisterOp::StrConst(dst, text) => {
                let constant = PoolConst::Str(text.to_string());
                let pool_index = match pool.iter().position(|c| match (c, &constant) {
                    (PoolConst::Str(a), PoolConst::Str(b)) => a == b,
                    _ => false,
                }) {
                    Some(i) => i,
                    None => {
                        pool.push(constant);
                        pool.len() - 1
                    }
                };
                emit(
                    &mut code,
                    Op::Const64,
                    dst.index() as u8,
                    0,
                    0,
                    pool_index as u32,
                );
            }
            ScalarRegisterOp::NewObj { dst, key, .. } => {
                let handle = maps
                    .type_handles
                    .and_then(|m| m.get(key.as_ref()))
                    .ok_or_else(|| LowerError::UnknownSymbol(format!("type {key}")))?;
                emit(&mut code, Op::NewObj, dst.index() as u8, 0, 0, handle.0);
            }
            ScalarRegisterOp::GetField {
                dst,
                base,
                owner,
                field,
                ..
            } => {
                let handle = maps
                    .field_handles
                    .and_then(|m| m.get(&(owner.to_string(), field.to_string())))
                    .ok_or_else(|| LowerError::UnknownSymbol(format!("field {owner}.{field}")))?;
                emit(
                    &mut code,
                    Op::GetField,
                    dst.index() as u8,
                    base.index() as u8,
                    0,
                    handle.0,
                );
            }
            ScalarRegisterOp::SetField {
                base,
                owner,
                field,
                input,
                ..
            } => {
                let handle = maps
                    .field_handles
                    .and_then(|m| m.get(&(owner.to_string(), field.to_string())))
                    .ok_or_else(|| LowerError::UnknownSymbol(format!("field {owner}.{field}")))?;
                emit(
                    &mut code,
                    Op::SetField,
                    base.index() as u8,
                    input.index() as u8,
                    0,
                    handle.0,
                );
            }
            ScalarRegisterOp::CallMethod { dst, key, args, .. }
            | ScalarRegisterOp::CallInterface { dst, key, args, .. } => {
                let handle = maps
                    .method_handles
                    .and_then(|m| m.get(key.as_ref()))
                    .ok_or_else(|| LowerError::UnknownSymbol(format!("method {key}")))?;
                let pattern = args
                    .iter()
                    .map(|arg| kind_reg(kinds[arg.index()]))
                    .collect::<Result<Vec<_>, _>>()?;
                let base = scratch_window(&pattern);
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
                emit(
                    &mut code,
                    Op::CallVirtual,
                    dst.index() as u8,
                    base as u8,
                    args.len() as u8,
                    handle.0,
                );
            }
            ScalarRegisterOp::FnRef {
                dst,
                module,
                name,
                ..
            } => {
                if resolve(*module, name).is_none() {
                    return Err(LowerError::UnsupportedCall(format!("m{module}::{name}")));
                }
                let key = format!("m{module}::{name}");
                let handle = maps
                    .method_handles
                    .and_then(|handles| handles.get(&key))
                    .copied()
                    .ok_or_else(|| LowerError::UnknownSymbol(key))?;
                emit(
                    &mut code,
                    Op::MakeFn,
                    dst.index() as u8,
                    0,
                    0,
                    handle.0,
                );
            }
            ScalarRegisterOp::TaskLaunch {
                dst,
                func,
                ref args,
                token,
                ..
            } => {
                let mut pattern = Vec::with_capacity(args.len() + usize::from(token.is_some()));
                if let Some(token) = token {
                    pattern.push(kind_reg(kinds[token.index()])?);
                }
                for arg in args {
                    pattern.push(kind_reg(kinds[arg.index()])?);
                }
                let base = scratch_window(&pattern);
                let total = pattern.len();
                let mut offset = 0usize;
                if let Some(token) = token {
                    emit(
                        &mut code,
                        Op::Mov,
                        base as u8,
                        token.index() as u8,
                        0,
                        0,
                    );
                    offset = 1;
                }
                for (i, arg) in args.iter().enumerate() {
                    emit(
                        &mut code,
                        Op::Mov,
                        (base + offset + i) as u8,
                        arg.index() as u8,
                        0,
                        0,
                    );
                }
                emit(
                    &mut code,
                    if token.is_some() { Op::TaskLaunchWith } else { Op::TaskLaunch },
                    dst.index() as u8,
                    func.index() as u8,
                    total as u8,
                    base as u32,
                );
            }
            ScalarRegisterOp::GlobalGet {
                dst,
                module,
                ref name,
                ..
            } => {
                let key = format!("m{module}::{name}");
                let slot = maps
                    .global_slots
                    .and_then(|slots| slots.get(&key))
                    .copied()
                    .ok_or_else(|| LowerError::UnknownSymbol(format!("global {key}")))?;
                let op = match kind_reg(kinds[dst.index()])? {
                    RegType::I32 => Op::GetGlobalI32,
                    RegType::I64 => Op::GetGlobalI64,
                    RegType::F64 => Op::GetGlobalF64,
                    RegType::Ref => Op::GetGlobalRef,
                    _ => return Err(LowerError::UnsupportedOp("global get")),
                };
                emit(&mut code, op, dst.index() as u8, 0, 0, slot);
            }
            ScalarRegisterOp::GlobalSet {
                module,
                ref name,
                input,
                ..
            } => {
                let key = format!("m{module}::{name}");
                let slot = maps
                    .global_slots
                    .and_then(|slots| slots.get(&key))
                    .copied()
                    .ok_or_else(|| LowerError::UnknownSymbol(format!("global {key}")))?;
                let op = match kind_reg(kinds[input.index()])? {
                    RegType::I32 => Op::SetGlobalI32,
                    RegType::I64 => Op::SetGlobalI64,
                    RegType::F64 => Op::SetGlobalF64,
                    RegType::Ref => Op::SetGlobalRef,
                    _ => return Err(LowerError::UnsupportedOp("global set")),
                };
                emit(&mut code, op, input.index() as u8, 0, 0, slot);
            }
            ScalarRegisterOp::PayloadPack {
                dst,
                input,
                tag_word,
                mask,
                ..
            } => {
                let tag = intern_i64_pool(&mut pool, *tag_word);
                let Some(input) = *input else {
                    emit(
                        &mut code,
                        Op::Const64,
                        dst.index() as u8,
                        0,
                        0,
                        tag,
                    );
                    continue;
                };
                let tag_reg = payload_tmp as u8;
                let mask_reg = (payload_tmp + 1) as u8;
                let value_reg = (payload_tmp + 2) as u8;
                emit(&mut code, Op::Const64, tag_reg, 0, 0, tag);
                let mask_index = intern_i64_pool(&mut pool, !*mask);
                emit(&mut code, Op::Const64, mask_reg, 0, 0, mask_index);
                match kind_reg(kinds[input.index()])? {
                    RegType::I64 => {
                        emit(
                            &mut code,
                            Op::AndI64,
                            dst.index() as u8,
                            input.index() as u8,
                            mask_reg,
                            0,
                        );
                        emit(
                            &mut code,
                            Op::OrI64,
                            dst.index() as u8,
                            dst.index() as u8,
                            tag_reg,
                            0,
                        );
                    }
                    RegType::I32 => {
                        emit(
                            &mut code,
                            Op::WidenI32ToI64,
                            value_reg,
                            input.index() as u8,
                            0,
                            0,
                        );
                        emit(
                            &mut code,
                            Op::AndI64,
                            value_reg,
                            value_reg,
                            mask_reg,
                            0,
                        );
                        emit(
                            &mut code,
                            Op::OrI64,
                            dst.index() as u8,
                            value_reg,
                            tag_reg,
                            0,
                        );
                    }
                    _ => return Err(LowerError::UnsupportedOp("payload pack input")),
                }
            }
            ScalarRegisterOp::PayloadTest {
                dst,
                input,
                tag_word,
                mask,
                ..
            } => {
                let mask_reg = payload_tmp as u8;
                let masked_reg = (payload_tmp + 1) as u8;
                let tag_reg = (payload_tmp + 2) as u8;
                let mask_index = intern_i64_pool(&mut pool, *mask);
                let tag_index = intern_i64_pool(&mut pool, *tag_word);
                emit(&mut code, Op::Const64, mask_reg, 0, 0, mask_index);
                emit(
                    &mut code,
                    Op::AndI64,
                    masked_reg,
                    input.index() as u8,
                    mask_reg,
                    0,
                );
                emit(&mut code, Op::Const64, tag_reg, 0, 0, tag_index);
                emit(
                    &mut code,
                    Op::EqI64,
                    dst.index() as u8,
                    masked_reg,
                    tag_reg,
                    0,
                );
            }
            ScalarRegisterOp::PayloadExtract {
                dst,
                input,
                mask,
                ..
            } => {
                let mask_reg = payload_tmp as u8;
                let masked_reg = (payload_tmp + 1) as u8;
                let mask_index = intern_i64_pool(&mut pool, *mask);
                emit(&mut code, Op::Const64, mask_reg, 0, 0, mask_index);
                match kind_reg(kinds[dst.index()])? {
                    RegType::I64 => {
                        emit(
                            &mut code,
                            Op::AndI64,
                            dst.index() as u8,
                            input.index() as u8,
                            mask_reg,
                            0,
                        );
                    }
                    RegType::I32 => {
                        emit(
                            &mut code,
                            Op::AndI64,
                            masked_reg,
                            input.index() as u8,
                            mask_reg,
                            0,
                        );
                        emit(
                            &mut code,
                            Op::TruncI64ToI32,
                            dst.index() as u8,
                            masked_reg,
                            0,
                            0,
                        );
                        emit_narrow_normalize(
                            &mut code,
                            dst.index() as u8,
                            kinds[dst.index()],
                            payload_tmp as u8,
                        );
                    }
                    _ => return Err(LowerError::UnsupportedOp("payload extract output")),
                }
            }
            ScalarRegisterOp::IntegerShift {
                dst,
                input,
                operation,
                integer,
                count,
                ..
            } => {
                let reg_type = kind_reg(kinds[input.index()])?;
                let d = dst.index() as u8;
                let s = input.index() as u8;
                match reg_type {
                    RegType::I32 => {
                        let count_reg = (payload_tmp + 3) as u8;
                        emit(
                            &mut code,
                            Op::Const32,
                            count_reg,
                            0,
                            0,
                            u32::from(*count),
                        );
                        let op = match operation {
                            IntegerShiftOp::Left => Op::ShlI32,
                            IntegerShiftOp::ArithmeticRight => Op::ShrSI32,
                            IntegerShiftOp::LogicalRight => Op::ShrUI32,
                        };
                        emit(&mut code, op, d, s, count_reg, 0);
                        emit_narrow_normalize(&mut code, d, kinds[dst.index()], payload_tmp as u8);
                    }
                    RegType::I64 => {
                        let count_reg = payload_tmp as u8;
                        let index = intern_i64_pool(&mut pool, i64::from(*count));
                        emit(&mut code, Op::Const64, count_reg, 0, 0, index);
                        let op = match operation {
                            IntegerShiftOp::Left => Op::ShlI64,
                            IntegerShiftOp::ArithmeticRight => Op::ShrSI64,
                            IntegerShiftOp::LogicalRight => Op::ShrUI64,
                        };
                        emit(&mut code, op, d, s, count_reg, 0);
                    }
                    _ => return Err(LowerError::UnsupportedOp("integer shift width")),
                }
            }
            ScalarRegisterOp::InlineSumPack {
                dst,
                variant,
                layout,
                input,
                ..
            } => {
                let b = input.map_or(0, |reg| reg.index() as u8);
                emit(
                    &mut code,
                    Op::SumMake,
                    dst.index() as u8,
                    b,
                    u8::from(variant.is_high_tag()),
                    layout.code(),
                );
            }
            ScalarRegisterOp::InlineSumVariant {
                dst,
                input,
                variant,
                layout,
                ..
            } => {
                emit(
                    &mut code,
                    Op::SumVariant,
                    dst.index() as u8,
                    input.index() as u8,
                    u8::from(variant.is_high_tag()),
                    layout.code(),
                );
            }
            ScalarRegisterOp::InlineSumPayload {
                dst,
                input,
                variant,
                layout,
                ..
            } => {
                emit(
                    &mut code,
                    Op::SumPayload,
                    dst.index() as u8,
                    input.index() as u8,
                    u8::from(variant.is_high_tag()),
                    layout.code(),
                );
            }
            ScalarRegisterOp::InlineSumEquals {
                dst,
                left,
                right,
                layout,
                ..
            } => {
                emit(
                    &mut code,
                    Op::SumEquals,
                    dst.index() as u8,
                    left.index() as u8,
                    right.index() as u8,
                    layout.code(),
                );
            }
            ScalarRegisterOp::FloatWiden { dst, input } => {
                emit(
                    &mut code,
                    Op::Mov,
                    dst.index() as u8,
                    input.index() as u8,
                    0,
                    0,
                );
            }
            ScalarRegisterOp::RecordSetLane {
                base,
                ref owner,
                ref field,
                lane,
                input,
                ..
            } => {
                let handle = maps
                    .field_handles
                    .and_then(|m| m.get(&(owner.to_string(), field.to_string())))
                    .ok_or_else(|| LowerError::UnknownSymbol(format!("field {owner}.{field}")))?;
                let pattern = vec![
                    RegType::Ref,
                    RegType::I32,
                    RegType::I32,
                    kind_reg(kinds[input.index()])?,
                ];
                let window = scratch_window(&pattern);
                emit(
                    &mut code,
                    Op::Mov,
                    window as u8,
                    base.index() as u8,
                    0,
                    0,
                );
                emit(&mut code, Op::Const32, (window + 1) as u8, 0, 0, handle.0);
                emit(&mut code, Op::Const32, (window + 2) as u8, 0, 0, u32::from(*lane));
                emit(
                    &mut code,
                    Op::Mov,
                    (window + 3) as u8,
                    input.index() as u8,
                    0,
                    0,
                );
                let builtin = match kind_reg(kinds[input.index()])? {
                    RegType::I32 => BUILTIN_RECORD_SET_I32,
                    RegType::I64 => BUILTIN_RECORD_SET_I64,
                    RegType::F64 => BUILTIN_RECORD_SET_F64,
                    RegType::Ref => BUILTIN_RECORD_SET_REF,
                    _ => return Err(LowerError::UnsupportedOp("record lane set")),
                };
                emit(
                    &mut code,
                    Op::CallBuiltin,
                    window as u8,
                    window as u8,
                    4,
                    builtin,
                );
            }
            ScalarRegisterOp::RecordGetLane {
                dst,
                base,
                ref owner,
                ref field,
                lane,
                ..
            } => {
                let handle = maps
                    .field_handles
                    .and_then(|m| m.get(&(owner.to_string(), field.to_string())))
                    .ok_or_else(|| LowerError::UnknownSymbol(format!("field {owner}.{field}")))?;
                let pattern = vec![RegType::Ref, RegType::I32, RegType::I32];
                let window = scratch_window(&pattern);
                emit(
                    &mut code,
                    Op::Mov,
                    window as u8,
                    base.index() as u8,
                    0,
                    0,
                );
                emit(&mut code, Op::Const32, (window + 1) as u8, 0, 0, handle.0);
                emit(&mut code, Op::Const32, (window + 2) as u8, 0, 0, u32::from(*lane));
                let builtin = match kind_reg(kinds[dst.index()])? {
                    RegType::I32 => BUILTIN_RECORD_GET_I32,
                    RegType::I64 => BUILTIN_RECORD_GET_I64,
                    RegType::F64 => BUILTIN_RECORD_GET_F64,
                    RegType::Ref => BUILTIN_RECORD_GET_REF,
                    _ => return Err(LowerError::UnsupportedOp("record lane get")),
                };
                emit(
                    &mut code,
                    Op::CallBuiltin,
                    dst.index() as u8,
                    window as u8,
                    3,
                    builtin,
                );
            }
            ScalarRegisterOp::RecordGetLaneDynamic {
                dst,
                base,
                index,
                ref owner,
                ref field,
                ..
            } => {
                let handle = maps
                    .field_handles
                    .and_then(|m| m.get(&(owner.to_string(), field.to_string())))
                    .ok_or_else(|| LowerError::UnknownSymbol(format!("field {owner}.{field}")))?;
                let pattern = vec![
                    RegType::Ref,
                    RegType::I32,
                    kind_reg(kinds[index.index()])?,
                ];
                let window = scratch_window(&pattern);
                emit(
                    &mut code,
                    Op::Mov,
                    window as u8,
                    base.index() as u8,
                    0,
                    0,
                );
                emit(&mut code, Op::Const32, (window + 1) as u8, 0, 0, handle.0);
                emit(
                    &mut code,
                    Op::Mov,
                    (window + 2) as u8,
                    index.index() as u8,
                    0,
                    0,
                );
                let builtin = match kind_reg(kinds[dst.index()])? {
                    RegType::I32 => BUILTIN_RECORD_GET_I32,
                    RegType::I64 => BUILTIN_RECORD_GET_I64,
                    RegType::F64 => BUILTIN_RECORD_GET_F64,
                    RegType::Ref => BUILTIN_RECORD_GET_REF,
                    _ => return Err(LowerError::UnsupportedOp("record lane get")),
                };
                emit(
                    &mut code,
                    Op::CallBuiltin,
                    dst.index() as u8,
                    window as u8,
                    3,
                    builtin,
                );
            }
            ScalarRegisterOp::Builtin {
                dst,
                builtin,
                args,
                ..
            } => {
                let pattern = args
                    .iter()
                    .map(|arg| kind_reg(kinds[arg.index()]))
                    .collect::<Result<Vec<_>, _>>()?;
                let base = scratch_window(&pattern);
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
                emit(
                    &mut code,
                    Op::CallBuiltin,
                    dst.index() as u8,
                    base as u8,
                    args.len() as u8,
                    *builtin,
                );
            }
            ScalarRegisterOp::Copy(dst, src) => {
                emit(
                    &mut code,
                    Op::Mov,
                    dst.index() as u8,
                    src.index() as u8,
                    0,
                    0,
                );
            }
            ScalarRegisterOp::CastInteger { dst, input } => {
                let from = kinds[input.index()];
                let to = kinds[dst.index()];
                let d = dst.index() as u8;
                let src = input.index() as u8;
                let tmp_i64 = payload_tmp as u8;
                let from_i32 = kind_reg(from)? == RegType::I32;
                let to_i32 = kind_reg(to)? == RegType::I32;
                match (from, to) {
                    (
                        ScalarRegisterKind::Integer(_),
                        ScalarRegisterKind::Integer(_),
                    ) => {
                        if from_i32 && to_i32 {
                            code.push(Instruction::new(Op::WrapI32, d, src, 0, 2));
                        } else if !from_i32 && to_i32 {
                            code.push(Instruction::new(Op::TruncI64ToI32, d, src, 0, 0));
                        } else if from_i32 && !to_i32 {
                            code.push(Instruction::new(Op::WidenI32ToI64, d, src, 0, 0));
                            if matches!(from, ScalarRegisterKind::Integer(Integer::Unsigned(_))) {
                                code.push(Instruction::new(Op::WrapI64, d, d, 0, 5));
                            }
                        } else {
                            code.push(Instruction::new(Op::WrapI64, d, src, 0, 6));
                        }
                        if to_i32 {
                            emit_narrow_normalize(&mut code, d, to, tmp_i64);
                        }
                    }
                    (
                        ScalarRegisterKind::Integer(from_width),
                        ScalarRegisterKind::Float(FloatTy::F64),
                    ) => {
                        let op = match from_width {
                            Integer::Signed(IntTy::I8 | IntTy::I16 | IntTy::I32) => {
                                Op::ConvertI32ToF64
                            }
                            Integer::Signed(IntTy::I64) => Op::ConvertI64ToF64,
                            Integer::Unsigned(UIntTy::U8 | UIntTy::U16 | UIntTy::U32) => {
                                Op::ConvertU32ToF64
                            }
                            Integer::Unsigned(UIntTy::U64) => Op::ConvertU64ToF64,
                        };
                        code.push(Instruction::new(op, d, src, 0, 0));
                    }
                    (
                        ScalarRegisterKind::Float(FloatTy::F32 | FloatTy::F64),
                        ScalarRegisterKind::Integer(to_width),
                    ) => {
                        let op = match to_width {
                            Integer::Signed(IntTy::I8 | IntTy::I16 | IntTy::I32) => {
                                Op::ConvertF64ToI32
                            }
                            Integer::Signed(IntTy::I64) => Op::ConvertF64ToI64,
                            Integer::Unsigned(UIntTy::U8 | UIntTy::U16 | UIntTy::U32) => {
                                Op::ConvertF64ToU32
                            }
                            Integer::Unsigned(UIntTy::U64) => Op::ConvertF64ToU64,
                        };
                        code.push(Instruction::new(op, d, src, 0, 0));
                        if to_i32 {
                            emit_narrow_normalize(&mut code, d, to, tmp_i64);
                        }
                    }
                    _ => return Err(LowerError::UnsupportedCast),
                }
            }
            ScalarRegisterOp::Unary {
                dst,
                operator,
                input,
            } => {
                let kind = kinds[input.index()];
                if kinds[dst.index()] != kind {
                    return Err(LowerError::UnsupportedOp("unary kind"));
                }
                let op = match (operator, kind) {
                    (UnOp::Neg, ScalarRegisterKind::Integer(Integer::Signed(IntTy::I64))) => {
                        Op::NegI64
                    }
                    (UnOp::Neg, ScalarRegisterKind::Integer(Integer::Signed(IntTy::I32))) => {
                        Op::NegI32
                    }
                    (UnOp::Neg, ScalarRegisterKind::Float(FloatTy::F32 | FloatTy::F64)) => Op::NegF64,
                    (UnOp::Not, ScalarRegisterKind::Bool) => Op::NotI64,
                    _ => return Err(LowerError::UnsupportedOp("unary operator/kind")),
                };
                emit(&mut code, op, dst.index() as u8, input.index() as u8, 0, 0);
            }
            ScalarRegisterOp::Binary {
                dst,
                operator,
                left,
                right,
                width,
                ..
            } => {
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
                    if matches!(kl, ScalarRegisterKind::Float(FloatTy::F32 | FloatTy::F64))
                        && matches!(kr, ScalarRegisterKind::Float(FloatTy::F32 | FloatTy::F64))
                    {
                        Some(match operator {
                            BinOp::Eq => Op::EqF64,
                            BinOp::Ne => Op::NeF64,
                            BinOp::Lt => Op::LtF64,
                            BinOp::Le => Op::LeF64,
                            BinOp::Gt => Op::GtF64,
                            BinOp::Ge => Op::GeF64,
                            _ => unreachable!(),
                        })
                    } else if let Some(unsigned) = unsigned_width(kl) {
                        if kr != kl {
                            return Err(LowerError::UnsupportedBinary(
                                "unsigned compare operand kinds differ",
                            ));
                        }
                        let equality = matches!(operator, BinOp::Eq | BinOp::Ne);
                        Some(match (unsigned, operator) {
                            (UIntTy::U8 | UIntTy::U16 | UIntTy::U32, BinOp::Eq) => Op::EqI32,
                            (UIntTy::U8 | UIntTy::U16 | UIntTy::U32, BinOp::Ne) => Op::NeI32,
                            (UIntTy::U8 | UIntTy::U16 | UIntTy::U32, BinOp::Lt) => Op::LtU32,
                            (UIntTy::U8 | UIntTy::U16 | UIntTy::U32, BinOp::Le) => Op::LeU32,
                            (UIntTy::U8 | UIntTy::U16 | UIntTy::U32, BinOp::Gt) => Op::GtU32,
                            (UIntTy::U8 | UIntTy::U16 | UIntTy::U32, BinOp::Ge) => Op::GeU32,
                            (UIntTy::U64, BinOp::Eq) => Op::EqI64,
                            (UIntTy::U64, BinOp::Ne) => Op::NeI64,
                            (UIntTy::U64, BinOp::Lt) => Op::LtU64,
                            (UIntTy::U64, BinOp::Le) => Op::LeU64,
                            (UIntTy::U64, BinOp::Gt) => Op::GtU64,
                            (UIntTy::U64, BinOp::Ge) => Op::GeU64,
                            _ if equality => unreachable!(),
                            _ => return Err(LowerError::UnsupportedBinary("unsigned compare op")),
                        })
                    } else if matches!(signed, Some(IntTy::I8 | IntTy::I16 | IntTy::I32)) {
                        Some(match operator {
                            BinOp::Eq => Op::EqI32,
                            BinOp::Ne => Op::NeI32,
                            BinOp::Lt => Op::LtI32,
                            BinOp::Le => Op::LeI32,
                            BinOp::Gt => Op::GtI32,
                            BinOp::Ge => Op::GeI32,
                            _ => unreachable!(),
                        })
                    } else if signed == Some(IntTy::I64) {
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
                    Some(if *operator == BinOp::And {
                        Op::AndI64
                    } else {
                        Op::OrI64
                    })
                } else if matches!(kl, ScalarRegisterKind::Float(FloatTy::F32 | FloatTy::F64))
                    && matches!(kr, ScalarRegisterKind::Float(FloatTy::F32 | FloatTy::F64))
                    && matches!(kd, ScalarRegisterKind::Float(FloatTy::F32 | FloatTy::F64))
                {
                    if dl != RegType::F64 || dr != RegType::F64 || dd != RegType::F64 {
                        return Err(LowerError::UnsupportedBinary("f64 register type"));
                    }
                    Some(match operator {
                        BinOp::Add => Op::AddF64,
                        BinOp::Sub => Op::SubF64,
                        BinOp::Mul => Op::MulF64,
                        BinOp::Div => Op::DivF64,
                        BinOp::Mod => Op::RemF64,
                        _ => return Err(LowerError::UnsupportedBinary("f64 operator")),
                    })
                } else if let Some(Integer::Unsigned(w)) = width {
                    if kl != kd || kr != kd {
                        return Err(LowerError::UnsupportedBinary(
                            "unsigned arithmetic kind mismatch",
                        ));
                    }
                    if matches!(w, UIntTy::U8 | UIntTy::U16 | UIntTy::U32) {
                        if dl != RegType::I32 || dr != RegType::I32 || dd != RegType::I32 {
                            return Err(LowerError::UnsupportedBinary("u32 register type"));
                        }
                    } else if dl != RegType::I64
                        || dr != RegType::I64
                        || dd != RegType::I64
                    {
                        return Err(LowerError::UnsupportedBinary("u64 register type"));
                    }
                    Some(match (w, operator) {
                        (UIntTy::U8 | UIntTy::U16 | UIntTy::U32, BinOp::Add) => Op::AddI32,
                        (UIntTy::U8 | UIntTy::U16 | UIntTy::U32, BinOp::Sub) => Op::SubI32,
                        (UIntTy::U8 | UIntTy::U16 | UIntTy::U32, BinOp::Mul) => Op::MulI32,
                        (UIntTy::U8 | UIntTy::U16 | UIntTy::U32, BinOp::Div) => Op::DivU32,
                        (UIntTy::U8 | UIntTy::U16 | UIntTy::U32, BinOp::Mod) => Op::RemU32,
                        (UIntTy::U64, BinOp::Add) => Op::AddI64,
                        (UIntTy::U64, BinOp::Sub) => Op::SubI64,
                        (UIntTy::U64, BinOp::Mul) => Op::MulI64,
                        (UIntTy::U64, BinOp::Div) => Op::DivU64,
                        (UIntTy::U64, BinOp::Mod) => Op::RemU64,
                        _ => {
                            return Err(LowerError::UnsupportedBinary(
                                "unsigned operator/width",
                            ))
                        }
                    })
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
                        (IntTy::I8 | IntTy::I16 | IntTy::I32, BinOp::Add) => Op::AddI32,
                        (IntTy::I8 | IntTy::I16 | IntTy::I32, BinOp::Sub) => Op::SubI32,
                        (IntTy::I8 | IntTy::I16 | IntTy::I32, BinOp::Mul) => Op::MulI32,
                        (IntTy::I8 | IntTy::I16 | IntTy::I32, BinOp::Div) => Op::DivI32,
                        (IntTy::I8 | IntTy::I16 | IntTy::I32, BinOp::Mod) => Op::ModI32,
                        _ => return Err(LowerError::UnsupportedBinary("operator/width")),
                    };
                    if matches!(w, IntTy::I8 | IntTy::I16 | IntTy::I32) {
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
                if compares && dl == RegType::Ref && dr == RegType::Ref {
                    if kd != ScalarRegisterKind::Bool || dd != RegType::I64 {
                        return Err(LowerError::UnsupportedBinary("ref compare dst kind"));
                    }
                    let base = scratch_window(&[RegType::Ref, RegType::Ref]);
                    emit(&mut code, Op::Mov, base as u8, left.index() as u8, 0, 0);
                    emit(&mut code, Op::Mov, (base + 1) as u8, right.index() as u8, 0, 0);
                    emit(
                        &mut code,
                        Op::CallBuiltin,
                        dst.index() as u8,
                        base as u8,
                        2,
                        BUILTIN_REF_EQUALS,
                    );
                    if *operator == BinOp::Ne {
                        emit(&mut code, Op::NotI64, dst.index() as u8, dst.index() as u8, 0, 0);
                    }
                    continue;
                }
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
                if !compares {
                    emit_narrow_normalize(&mut code, dst.index() as u8, kd, payload_tmp as u8);
                }
            }
            ScalarRegisterOp::If {
                input,
                equals,
                target,
            } => {
                let op = if *equals { Op::Jnz } else { Op::Jz };
                let pc = emit(&mut code, op, input.index() as u8, 0, 0, 0);
                patches.push(Patch {
                    instr_pc: pc,
                    old_target: *target,
                });
            }
            ScalarRegisterOp::Jump(target) => {
                let pc = emit(&mut code, Op::Jmp, 0, 0, 0, 0);
                patches.push(Patch {
                    instr_pc: pc,
                    old_target: *target,
                });
            }
            ScalarRegisterOp::RangeStart {
                cursor,
                limit,
                start,
                end,
            } => {
                emit(
                    &mut code,
                    Op::Mov,
                    cursor.index() as u8,
                    start.index() as u8,
                    0,
                    0,
                );
                emit(
                    &mut code,
                    Op::Mov,
                    limit.index() as u8,
                    end.index() as u8,
                    0,
                    0,
                );
            }
            ScalarRegisterOp::RangeCheck {
                cursor,
                limit,
                exit,
                ..
            } => {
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
                patches.push(Patch {
                    instr_pc: pc,
                    old_target: *exit,
                });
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
                patches.push(Patch {
                    instr_pc: pc,
                    old_target: exit,
                });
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
                    patches.push(Patch {
                        instr_pc: pc,
                        old_target: *header,
                    });
                }
                Some(ScalarRegisterOp::WhileHead { .. }) => {
                    let pc = emit(&mut code, Op::Jmp, 0, 0, 0, 0);
                    patches.push(Patch {
                        instr_pc: pc,
                        old_target: *header,
                    });
                }
                _ => return Err(LowerError::BadShape("loop next header")),
            },
            ScalarRegisterOp::Call {
                dst,
                module,
                name,
                args,
                ..
            } => {
                let target = resolve(*module, name)
                    .ok_or_else(|| LowerError::UnsupportedCall(format!("m{module}::{name}")))?;
                let pattern = args
                    .iter()
                    .map(|arg| kind_reg(kinds[arg.index()]))
                    .collect::<Result<Vec<_>, _>>()?;
                let base = scratch_window(&pattern);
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
            ScalarRegisterOp::ReturnVoid => {
                emit(&mut code, Op::Ret, 0, 0, 0, 0);
            }
        }
    }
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
        handlers: Vec::new(),
        code,
        pool,
    })
}

// 窄宽度类型只出现在寄存器 kind 中（物理槽仍是 i32）；UIntTy 引用保持与宽窄判断同源。
#[allow(dead_code)]
fn _width_domain(kind: ScalarRegisterKind) -> Option<u32> {
    match kind {
        ScalarRegisterKind::Integer(i) => Some(i.bits()),
        ScalarRegisterKind::Float(_)
        | ScalarRegisterKind::Bool
        | ScalarRegisterKind::Str
        | ScalarRegisterKind::Ref
        | ScalarRegisterKind::PayloadEnum
        | ScalarRegisterKind::InlineSum
        | ScalarRegisterKind::Void => None,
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
        fn call_native(
            &mut self,
            _m: MethodHandle,
            _a: &[Value],
        ) -> Result<Value, crate::hybrid::bytecode::VmError> {
            Err(crate::hybrid::bytecode::VmError::Native(
                "unexpected".into(),
            ))
        }
        fn new_object(&mut self, _t: TypeHandle) -> Result<u64, crate::hybrid::bytecode::VmError> {
            Err(crate::hybrid::bytecode::VmError::Native(
                "unexpected".into(),
            ))
        }
        fn get_field(
            &mut self,
            _o: u64,
            _f: FieldHandle,
        ) -> Result<Value, crate::hybrid::bytecode::VmError> {
            Err(crate::hybrid::bytecode::VmError::Native(
                "unexpected".into(),
            ))
        }
        fn set_field(
            &mut self,
            _o: u64,
            _f: FieldHandle,
            _v: Value,
        ) -> Result<(), crate::hybrid::bytecode::VmError> {
            Err(crate::hybrid::bytecode::VmError::Native(
                "unexpected".into(),
            ))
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
        let unit = crate::hybrid::bytecode::CodeUnit {
            methods: vec![m_sum, m_add],
        };
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives,
            fields: &fields,
        };
        verify_unit(&unit.methods, &ctx).unwrap();
        let mut host = NoHost;
        assert_eq!(
            run(&unit, 0, &[Value::I32(10)], &mut host, &ctx).unwrap(),
            Value::I32(45)
        );
        assert_eq!(
            run(&unit, 0, &[Value::I32(0)], &mut host, &ctx).unwrap(),
            Value::I32(0)
        );
        // 与 AST/寄存器 oracle 一致：当前整数 +,-,* 为固定宽度回绕。
        assert_eq!(
            run(
                &unit,
                1,
                &[Value::I32(i32::MAX), Value::I32(1)],
                &mut host,
                &ctx
            )
            .unwrap(),
            Value::I32(i32::MIN)
        );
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
        let unit = crate::hybrid::bytecode::CodeUnit {
            methods: vec![m_add, m_total],
        };
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives,
            fields: &fields,
        };
        verify_unit(&unit.methods, &ctx).unwrap();
        let mut host = NoHost;
        assert_eq!(
            run(&unit, 1, &[Value::I64(10)], &mut host, &ctx).unwrap(),
            Value::I64(45)
        );
    }

    #[test]
    fn lowers_i64_bool_and_casts() {
        let source = "fn mix(n: int64, flag: bool) -> int64 { var acc: int64 = n; if (!flag) { acc = acc - 1; } let small: int32 = acc as int32; let back: int64 = small as int64; return acc + back; } fn main() {}";
        let project = load(source);
        let method = lower_named(&project, "m0::mix", &HashMap::new());
        let unit = crate::hybrid::bytecode::CodeUnit {
            methods: vec![method],
        };
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives,
            fields: &fields,
        };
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
    fn lowers_f64_arithmetic_compare_and_negation() {
        let source = "fn choose(x: float64, y: float64) -> float64 {\n\
    var z: float64 = x * 2.0 + y;\n\
    if (z >= 0.0) { return -z; }\n\
    return z / 2.0;\n\
}\n\
fn main() {}";
        let project = load(source);
        let method = lower_named(&project, "m0::choose", &HashMap::new());
        let unit = crate::hybrid::bytecode::CodeUnit {
            methods: vec![method],
        };
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives,
            fields: &fields,
        };
        verify_unit(&unit.methods, &ctx).unwrap();
        let mut host = NoHost;
        assert_eq!(
            run(
                &unit,
                0,
                &[Value::F64(3.0), Value::F64(1.0)],
                &mut host,
                &ctx
            )
            .unwrap(),
            Value::F64(-7.0)
        );
        assert_eq!(
            run(
                &unit,
                0,
                &[Value::F64(-3.0), Value::F64(1.0)],
                &mut host,
                &ctx
            )
            .unwrap(),
            Value::F64(-2.5)
        );
        assert!(matches!(
            run(
                &unit,
                0,
                &[Value::F64(f64::NAN), Value::F64(1.0)],
                &mut host,
                &ctx
            ),
            Err(crate::hybrid::bytecode::VmError::FloatUnorderedComparison)
        ));
    }

    #[test]
    fn lowers_signed_int_f64_casts() {
        let source = "fn conv(n: int32, x: float64) -> float64 {\n\
    var truncated32: int32 = x as int32;\n\
    var truncated64: int64 = x as int64;\n\
    return (n as float64) + (truncated32 as float64) + (truncated64 as float64);\n\
}\n\
fn main() {}";
        let project = load(source);
        let method = lower_named(&project, "m0::conv", &HashMap::new());
        let unit = crate::hybrid::bytecode::CodeUnit {
            methods: vec![method],
        };
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives,
            fields: &fields,
        };
        verify_unit(&unit.methods, &ctx).unwrap();
        let mut host = NoHost;
        assert_eq!(
            run(
                &unit,
                0,
                &[Value::I32(3), Value::F64(2.9)],
                &mut host,
                &ctx
            )
            .unwrap(),
            Value::F64(7.0)
        );
        assert_eq!(
            run(
                &unit,
                0,
                &[Value::I32(3), Value::F64(-2.9)],
                &mut host,
                &ctx
            )
            .unwrap(),
            Value::F64(-1.0)
        );
    }

    #[test]
    fn lowers_unsigned_int_f64_casts() {
        let source = "fn conv(n: uint32, x: float64) -> float64 {\n\
    var truncated32: uint32 = x as uint32;\n\
    var truncated64: uint64 = x as uint64;\n\
    return (n as float64) + (truncated32 as float64) + (truncated64 as float64);\n\
}\n\
fn main() {}";
        let project = load(source);
        let method = lower_named(&project, "m0::conv", &HashMap::new());
        let unit = crate::hybrid::bytecode::CodeUnit {
            methods: vec![method],
        };
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives,
            fields: &fields,
        };
        verify_unit(&unit.methods, &ctx).unwrap();
        let mut host = NoHost;
        assert_eq!(
            run(
                &unit,
                0,
                &[Value::I32(3), Value::F64(2.9)],
                &mut host,
                &ctx
            )
            .unwrap(),
            Value::F64(7.0)
        );
        assert_eq!(
            run(
                &unit,
                0,
                &[Value::I32(3), Value::F64(-2.9)],
                &mut host,
                &ctx
            )
            .unwrap(),
            Value::F64(3.0)
        );
    }

    #[test]
    fn lowers_unsigned_ordering_as_unsigned_wbc_ops() {
        let source = "fn wide(n: uint64, threshold: uint64) -> bool { return n >= threshold; }\n\
fn narrow(n: uint32, threshold: uint32) -> bool { return n < threshold; }\n\
fn main() {}";
        let project = load(source);
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives,
            fields: &fields,
        };

        let wide = lower_named(&project, "m0::wide", &HashMap::new());
        assert!(wide.code.iter().any(|i| matches!(i.op, Op::GeU64)));
        let unit = crate::hybrid::bytecode::CodeUnit {
            methods: vec![wide],
        };
        verify_unit(&unit.methods, &ctx).unwrap();
        let mut host = NoHost;
        assert_eq!(
            run(
                &unit,
                0,
                &[Value::I64(-1), Value::I64(-1)],
                &mut host,
                &ctx
            )
            .unwrap(),
            Value::I64(1)
        );
        assert_eq!(
            run(
                &unit,
                0,
                &[Value::I64(0), Value::I64(-1)],
                &mut host,
                &ctx
            )
            .unwrap(),
            Value::I64(0)
        );

        let narrow = lower_named(&project, "m0::narrow", &HashMap::new());
        assert!(narrow.code.iter().any(|i| matches!(i.op, Op::LtU32)));
        let unit = crate::hybrid::bytecode::CodeUnit {
            methods: vec![narrow],
        };
        verify_unit(&unit.methods, &ctx).unwrap();
        assert_eq!(
            run(&unit, 0, &[Value::I32(2), Value::I32(3)], &mut host, &ctx).unwrap(),
            Value::I64(1)
        );
        assert_eq!(
            run(&unit, 0, &[Value::I32(-1), Value::I32(3)], &mut host, &ctx).unwrap(),
            Value::I64(0)
        );
    }

    #[test]
    fn lowers_unsigned_div_rem_with_unsigned_bit_semantics() {
        let source = "fn wide(a: uint64, b: uint64) -> uint64 { return (a / b) + (a % b); }\n\
fn narrow(a: uint32, b: uint32) -> uint32 { return (a / b) + (a % b); }\n\
fn main() {}";
        let project = load(source);
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives,
            fields: &fields,
        };

        let wide = lower_named(&project, "m0::wide", &HashMap::new());
        assert!(wide.code.iter().any(|i| matches!(i.op, Op::DivU64)));
        assert!(wide.code.iter().any(|i| matches!(i.op, Op::RemU64)));
        let unit = crate::hybrid::bytecode::CodeUnit {
            methods: vec![wide],
        };
        verify_unit(&unit.methods, &ctx).unwrap();
        let expected = ((u64::MAX / 10) + (u64::MAX % 10)) as i64;
        let mut host = NoHost;
        assert_eq!(
            run(&unit, 0, &[Value::I64(-1), Value::I64(10)], &mut host, &ctx).unwrap(),
            Value::I64(expected)
        );

        let narrow = lower_named(&project, "m0::narrow", &HashMap::new());
        assert!(narrow.code.iter().any(|i| matches!(i.op, Op::DivU32)));
        assert!(narrow.code.iter().any(|i| matches!(i.op, Op::RemU32)));
        let unit = crate::hybrid::bytecode::CodeUnit {
            methods: vec![narrow],
        };
        verify_unit(&unit.methods, &ctx).unwrap();
        let expected = ((u32::MAX / 10) + (u32::MAX % 10)) as i32;
        assert_eq!(
            run(&unit, 0, &[Value::I32(-1), Value::I32(10)], &mut host, &ctx).unwrap(),
            Value::I32(expected)
        );
    }

    #[test]
    fn lowers_f64_remainder_with_shared_oracle() {
        let source = "fn rem(x: float64, y: float64) -> float64 { return x % y; }\n\
fn main() {}";
        let project = load(source);
        let method = lower_named(&project, "m0::rem", &HashMap::new());
        let unit = crate::hybrid::bytecode::CodeUnit {
            methods: vec![method],
        };
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives,
            fields: &fields,
        };
        verify_unit(&unit.methods, &ctx).unwrap();
        let mut host = NoHost;
        assert_eq!(
            run(
                &unit,
                0,
                &[Value::F64(5.5), Value::F64(2.0)],
                &mut host,
                &ctx
            )
            .unwrap(),
            Value::F64(1.5)
        );
        let nan = run(
            &unit,
            0,
            &[Value::F64(1.0), Value::F64(0.0)],
            &mut host,
            &ctx,
        )
        .unwrap();
        match nan {
            Value::F64(v) => assert!(v.is_nan()),
            other => panic!("expected float, got {other:?}"),
        }
    }

    #[test]
    fn unsupported_ops_are_rejected_explicitly() {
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
