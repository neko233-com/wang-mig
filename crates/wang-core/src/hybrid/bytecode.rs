//! WBC v1：WangVM 寄存器字节码、验证器与参考解释器。
//!
//! 定位：完整语言字节码的地基切片（P0/P1 起点）。指令固定 8 字节：
//! `op:u8 | a:u8 | b:u8 | c:u8 | imm:u32`，寄存器寻址 0..=255，常量池承载 64 位常量。
//!
//! 验证分两遍：
//! 1. 类型格（worklist 不动点）：每条指令的操作数类型、写入类型、汇合一致；
//! 2. 确定赋值（正向 AND 汇合）：每个读点在所有入边上都已写入。
//!
//! 验证通过后解释器不再做类型检查；任何非法跳转 / 寄存器 / 类型在装载期被拒。

use std::collections::HashMap;

use crate::hybrid::abi::{FieldHandle, MethodHandle, TypeHandle};

pub const MAX_REGS: usize = 256;
pub const MAX_INSTRUCTIONS_PER_METHOD: usize = 1 << 20;
pub const MAX_METHODS_PER_UNIT: usize = 1 << 16;
pub const MAX_CALL_DEPTH: usize = 64;
pub const MAX_STRING_CONST_BYTES: usize = 16 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegType {
    Void,
    I32,
    I64,
    F64,
    Bool,
    Ref,
}

impl RegType {
    fn tag(self) -> u8 {
        match self {
            RegType::Void => 0,
            RegType::I32 => 1,
            RegType::I64 => 2,
            RegType::F64 => 3,
            RegType::Bool => 4,
            RegType::Ref => 5,
        }
    }

    fn from_tag(tag: u8) -> Option<Self> {
        Some(match tag {
            0 => RegType::Void,
            1 => RegType::I32,
            2 => RegType::I64,
            3 => RegType::F64,
            4 => RegType::Bool,
            5 => RegType::Ref,
            _ => return None,
        })
    }
}

/// 运行时值。`Ref(0)` 表示空引用；非零值是宿主对象表的键（不由 VM 解释）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    I32(i32),
    I64(i64),
    F64(f64),
    Bool(bool),
    Ref(u64),
}

impl Value {
    pub fn zero(ty: RegType) -> Value {
        match ty {
            RegType::Void => Value::I64(0),
            RegType::I32 => Value::I32(0),
            RegType::I64 => Value::I64(0),
            RegType::F64 => Value::F64(0.0),
            RegType::Bool => Value::Bool(false),
            RegType::Ref => Value::Ref(0),
        }
    }

    fn reg_type(self) -> RegType {
        match self {
            Value::I32(_) => RegType::I32,
            Value::I64(_) => RegType::I64,
            Value::F64(_) => RegType::F64,
            Value::Bool(_) => RegType::Bool,
            Value::Ref(_) => RegType::Ref,
        }
    }

    fn as_i32(self) -> Option<i32> {
        match self { Value::I32(v) => Some(v), _ => None }
    }
    fn as_i64(self) -> Option<i64> {
        match self { Value::I64(v) => Some(v), _ => None }
    }
    fn as_f64(self) -> Option<f64> {
        match self { Value::F64(v) => Some(v), _ => None }
    }
    fn as_bool(self) -> Option<bool> {
        match self { Value::Bool(v) => Some(v), _ => None }
    }
    fn as_ref(self) -> Option<u64> {
        match self { Value::Ref(v) => Some(v), _ => None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Op {
    Nop = 0,
    /// `a <- b`
    Mov = 1,
    /// `a <- imm as i32`
    Const32 = 2,
    /// `a <- pool[imm]`
    Const64 = 3,
    AddI32 = 4,
    SubI32 = 5,
    MulI32 = 6,
    DivI32 = 7,
    AddI64 = 8,
    SubI64 = 9,
    MulI64 = 10,
    DivI64 = 11,
    AddF64 = 12,
    SubF64 = 13,
    MulF64 = 14,
    DivF64 = 15,
    EqI64 = 16,
    LtI64 = 17,
    LeI64 = 18,
    GtI64 = 19,
    GeI64 = 20,
    EqI32 = 21,
    LtI32 = 22,
    /// 绝对 pc 跳转。
    Jmp = 23,
    /// `if !truthy(a) goto imm`
    Jz = 24,
    /// `if truthy(a) goto imm`
    Jnz = 25,
    /// `a=dst, b=arg_base, c=argc, imm=local method index`
    CallLocal = 26,
    /// `a=dst, b=arg_base, c=argc, imm=MethodHandle`
    CallNative = 27,
    /// `a=src, b=has_value`
    Ret = 28,
    /// `a=dst, imm=TypeHandle`
    NewObj = 29,
    /// `a=dst, b=obj, imm=FieldHandle`
    GetField = 30,
    /// `a=obj, b=value, imm=FieldHandle`
    SetField = 31,
    /// `a=dst(bool), b=Ref`
    IsNull = 32,
    /// 抛出；解释器立即以 `VmError::Thrown` 退出当前调用。
    Throw = 33,
    /// 终止当前执行（测试 / 顶层脚本用）。
    Halt = 34,
    /// `a = -b`（i64 回绕）。
    NegI64 = 35,
    /// `a = (b == 0)`（i64 0/1）。
    NotI64 = 36,
    ModI64 = 37,
    AndI64 = 38,
    OrI64 = 39,
    /// 按 `imm` 指定的目标宽度回绕窄化：0=I8,1=I16,2=I32,3=U8,4=U16,5=U32,6=恒等。
    WrapI64 = 40,
    /// `a += 1`（i64 回绕，range 游标用）。
    IncI64 = 41,
    NeI64 = 42,
    ModI32 = 43,
    /// i32 比较，结果写 i64 0/1（与 I64 比较统一）。
    NeI32 = 44,
    LeI32 = 45,
    GtI32 = 46,
    GeI32 = 47,
    NegI32 = 48,
    IncI32 = 49,
    /// `a: i32 <- wrap(b: i32)`，`imm` 同 `WrapI64`（只接受 0/1/2）。
    WrapI32 = 50,
    /// `a: i32 <- b: i64 as i32`
    TruncI64ToI32 = 51,
    /// `a: i64 <- b: i32 as i64`
    WidenI32ToI64 = 52,
    /// `a = b ^ c`（i64 按位异或）。
    XorI64 = 53,
    /// `a = b << c`（i64 逻辑左移，c 取低 6 位）。
    ShlI64 = 54,
    /// `a = b >> c`（i64 算术右移）。
    ShrSI64 = 55,
    /// `a = b >> c`（i64 逻辑右移）。
    ShrUI64 = 56,
    /// `a = b ^ c`（i32 按位异或）。
    XorI32 = 57,
    /// `a = b << c`（i32 逻辑左移，c 取低 5 位）。
    ShlI32 = 58,
    /// `a = b >> c`（i32 算术右移）。
    ShrSI32 = 59,
    /// `a = b >> c`（i32 逻辑右移）。
    ShrUI32 = 60,
    /// `a = (b == c)` 引用相等（Ref，结果 i64 0/1）。
    EqRef = 61,
    /// `a = (b != c)` 引用不等（Ref，结果 i64 0/1）。
    NeRef = 62,
    /// 间接调用：`b` 寄存器持有函数值 Ref，`c` 为实参基址，`imm` 为实参数量。
    CallIndirect = 63,
}

impl Op {
    fn from_u8(v: u8) -> Option<Op> {
        Some(match v {
            0 => Op::Nop,
            1 => Op::Mov,
            2 => Op::Const32,
            3 => Op::Const64,
            4 => Op::AddI32,
            5 => Op::SubI32,
            6 => Op::MulI32,
            7 => Op::DivI32,
            8 => Op::AddI64,
            9 => Op::SubI64,
            10 => Op::MulI64,
            11 => Op::DivI64,
            12 => Op::AddF64,
            13 => Op::SubF64,
            14 => Op::MulF64,
            15 => Op::DivF64,
            16 => Op::EqI64,
            17 => Op::LtI64,
            18 => Op::LeI64,
            19 => Op::GtI64,
            20 => Op::GeI64,
            21 => Op::EqI32,
            22 => Op::LtI32,
            23 => Op::Jmp,
            24 => Op::Jz,
            25 => Op::Jnz,
            26 => Op::CallLocal,
            27 => Op::CallNative,
            28 => Op::Ret,
            29 => Op::NewObj,
            30 => Op::GetField,
            31 => Op::SetField,
            32 => Op::IsNull,
            33 => Op::Throw,
            34 => Op::Halt,
            35 => Op::NegI64,
            36 => Op::NotI64,
            37 => Op::ModI64,
            38 => Op::AndI64,
            39 => Op::OrI64,
            40 => Op::WrapI64,
            41 => Op::IncI64,
            42 => Op::NeI64,
            43 => Op::ModI32,
            44 => Op::NeI32,
            45 => Op::LeI32,
            46 => Op::GtI32,
            47 => Op::GeI32,
            48 => Op::NegI32,
            49 => Op::IncI32,
            50 => Op::WrapI32,
            51 => Op::TruncI64ToI32,
            52 => Op::WidenI32ToI64,
            53 => Op::XorI64,
            54 => Op::ShlI64,
            55 => Op::ShrSI64,
            56 => Op::ShrUI64,
            57 => Op::XorI32,
            58 => Op::ShlI32,
            59 => Op::ShrSI32,
            60 => Op::ShrUI32,
            61 => Op::EqRef,
            62 => Op::NeRef,
            63 => Op::CallIndirect,
            _ => return None,
        })
    }

    fn is_terminator(self) -> bool {
        matches!(self, Op::Ret | Op::Jmp | Op::Throw | Op::Halt)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Instruction {
    pub op: Op,
    pub a: u8,
    pub b: u8,
    pub c: u8,
    pub imm: u32,
}

impl Instruction {
    pub fn new(op: Op, a: u8, b: u8, c: u8, imm: u32) -> Self {
        Self { op, a, b, c, imm }
    }

    pub fn encode(self) -> [u8; 8] {
        let mut out = [0u8; 8];
        out[0] = self.op as u8;
        out[1] = self.a;
        out[2] = self.b;
        out[3] = self.c;
        out[4..].copy_from_slice(&self.imm.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8; 8]) -> Result<Self, BytecodeError> {
        let op = Op::from_u8(bytes[0]).ok_or(BytecodeError::BadOp(bytes[0]))?;
        Ok(Self {
            op,
            a: bytes[1],
            b: bytes[2],
            c: bytes[3],
            imm: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PoolConst {
    I64(i64),
    F64(f64),
    /// UTF-8 字符串字面量；解释执行时由宿主驻留为对象句柄。
    Str(String),
}

impl PoolConst {
    fn reg_type(&self) -> RegType {
        match self {
            PoolConst::I64(_) => RegType::I64,
            PoolConst::F64(_) => RegType::F64,
            PoolConst::Str(_) => RegType::Ref,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodSig {
    pub params: Vec<RegType>,
    pub ret: RegType,
}

impl MethodSig {
    pub fn new(params: Vec<RegType>, ret: RegType) -> Self {
        Self { params, ret }
    }
}

/// 单方法异常处理器：try 区间 → 处理器 PC；捕获类型 `u32::MAX` 为任意类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExceptionHandler {
    pub catch_type: u32,
    pub try_start: u32,
    pub try_end: u32,
    pub handler_pc: u32,
    /// `finally` / 清理 PC；`u32::MAX` 表示无清理。
    pub cleanup_pc: u32,
    /// 异常值写入的寄存器。
    pub exception_reg: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MethodCode {
    pub sig: MethodSig,
    /// 含参数寄存器在内的寄存器总数，参数占用 `0..params.len()`。
    pub num_regs: u16,
    pub code: Vec<Instruction>,
    pub pool: Vec<PoolConst>,
    /// 异常处理器表（按 try 区间升序，装载期校验）。
    pub handlers: Vec<ExceptionHandler>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BytecodeError {
    BadOp(u8),
    Truncated,
    BadTag(u8),
    TooManyMethods(usize),
    TooManyInstructions(usize),
    TooManyRegisters { method: usize, regs: u16 },
    EmptyMethod(usize),
    NoTerminator { method: usize, pc: usize },
    ParamCountExceedsRegs { method: usize },
    PoolOutOfRange { method: usize, pc: usize, index: u32 },
    RegisterOutOfRange { method: usize, pc: usize, reg: u8 },
    ArgWindowOutOfRange { method: usize, pc: usize },
    JumpOutOfRange { method: usize, pc: usize, target: u32 },
    UninitializedRegister { method: usize, pc: usize, reg: u8 },
    TypeMismatch { method: usize, pc: usize, expected: RegType, found: RegType },
    TypeConflict { method: usize, pc: usize, first: RegType, second: RegType },
    UnknownLocal { method: usize, pc: usize, target: u32 },
    UnknownNative { method: usize, pc: usize, handle: u32 },
    UnknownField { method: usize, pc: usize, handle: u32 },
    ReturnTypeMismatch { method: usize, pc: usize },
    HandlerOutOfRange { method: usize, pc: usize },
    BadRetFlag { method: usize, pc: usize },
    BadBoolByte(u8),
}

impl std::fmt::Display for BytecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for BytecodeError {}

#[derive(Debug, Clone, PartialEq)]
pub enum VmError {
    Bytecode(BytecodeError),
    EntryOutOfRange(usize),
    ArgCountMismatch { expected: usize, found: usize },
    CallDepthExceeded,
    TypeFault { expected: RegType, found: RegType },
    NullReference,
    IntegerOverflow,
    DivideByZero,
    Thrown(Value),
    Native(String),
    NoReturn,
}

impl From<BytecodeError> for VmError {
    fn from(e: BytecodeError) -> Self {
        VmError::Bytecode(e)
    }
}

/// 宿主接口：对象与外部方法由宿主实现；VM 只持有引用键（`u64`）。
pub trait VmHost {
    fn call_native(&mut self, method: MethodHandle, args: &[Value]) -> Result<Value, VmError>;
    fn new_object(&mut self, ty: TypeHandle) -> Result<u64, VmError>;
    fn get_field(&mut self, object: u64, field: FieldHandle) -> Result<Value, VmError>;
    fn set_field(&mut self, object: u64, field: FieldHandle, value: Value) -> Result<(), VmError>;

    /// 驻留字符串常量。生产宿主应按模块/常量索引缓存句柄，避免重复分配。
    fn intern_string(&mut self, _value: &str) -> Result<u64, VmError> {
        Err(VmError::Native(
            "string constants are not supported by this WBC host".into(),
        ))
    }

    /// 判断抛出值是否可被静态异常类型捕获（含子类/接口实现）。
    /// catch-all（`u32::MAX`）不经过此方法；默认拒绝 typed catch。
    fn exception_is_type(&mut self, _thrown: &Value, _catch_type: TypeHandle) -> bool {
        false
    }
}

/// 验证上下文：本单元被调方法、外部方法签名、字段静态类型。
pub struct VerifyContext<'a> {
    pub natives: &'a HashMap<MethodHandle, MethodSig>,
    pub fields: &'a HashMap<FieldHandle, RegType>,
}

/// 验证整个方法单元。任何方法失败即整体拒绝。
pub fn verify_unit(methods: &[MethodCode], ctx: &VerifyContext) -> Result<(), BytecodeError> {
    if methods.len() > MAX_METHODS_PER_UNIT {
        return Err(BytecodeError::TooManyMethods(methods.len()));
    }
    for (index, method) in methods.iter().enumerate() {
        verify_method(methods, index, method, ctx)?;
    }
    Ok(())
}

fn verify_method(
    methods: &[MethodCode],
    method: usize,
    mc: &MethodCode,
    ctx: &VerifyContext,
) -> Result<(), BytecodeError> {
    let n = mc.code.len();
    if n == 0 {
        return Err(BytecodeError::EmptyMethod(method));
    }
    if n > MAX_INSTRUCTIONS_PER_METHOD {
        return Err(BytecodeError::TooManyInstructions(n));
    }
    if mc.num_regs as usize > MAX_REGS {
        return Err(BytecodeError::TooManyRegisters { method, regs: mc.num_regs });
    }
    if mc.sig.params.len() > mc.num_regs as usize || mc.sig.params.len() > MAX_REGS {
        return Err(BytecodeError::ParamCountExceedsRegs { method });
    }
    let regs = mc.num_regs as usize;

    // 基础结构检查：终止符、跳转目标、寄存器/常量池/调用索引、局部窗口。
    for (pc, ins) in mc.code.iter().enumerate() {
        let reg = |r: u8, pc: usize| -> Result<(), BytecodeError> {
            if (r as usize) < regs {
                Ok(())
            } else {
                Err(BytecodeError::RegisterOutOfRange { method, pc, reg: r })
            }
        };
        match ins.op {
            Op::Jmp | Op::Jz | Op::Jnz => {
                if ins.op == Op::Jz || ins.op == Op::Jnz {
                    reg(ins.a, pc)?;
                }
                if ins.imm as usize >= n {
                    return Err(BytecodeError::JumpOutOfRange { method, pc, target: ins.imm });
                }
            }
            Op::Const64 => {
                if ins.imm as usize >= mc.pool.len() {
                    return Err(BytecodeError::PoolOutOfRange { method, pc, index: ins.imm });
                }
                reg(ins.a, pc)?;
            }
            Op::Mov => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
            }
            Op::Const32 | Op::NewObj => reg(ins.a, pc)?,
            Op::AddI32 | Op::SubI32 | Op::MulI32 | Op::DivI32 | Op::ModI32 => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
                reg(ins.c, pc)?;
            }
            Op::NegI32 | Op::WrapI32 | Op::TruncI64ToI32 | Op::WidenI32ToI64 => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
            }
            Op::IncI32 => reg(ins.a, pc)?,
            Op::AddI64 | Op::SubI64 | Op::MulI64 | Op::DivI64 | Op::ModI64
            | Op::AndI64 | Op::OrI64
            | Op::AddF64 | Op::SubF64 | Op::MulF64 | Op::DivF64
            | Op::EqI64 | Op::NeI64 | Op::LtI64 | Op::LeI64 | Op::GtI64 | Op::GeI64
            | Op::EqI32 | Op::NeI32 | Op::LtI32 | Op::LeI32 | Op::GtI32 | Op::GeI32 => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
                reg(ins.c, pc)?;
            }
            Op::NegI64 | Op::NotI64 | Op::WrapI64 => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
            }
            Op::IncI64 => reg(ins.a, pc)?,
            Op::CallLocal => {
                reg(ins.a, pc)?;
                check_arg_window(*ins, regs, method, pc)?;
                let callee = methods.get(ins.imm as usize).ok_or(BytecodeError::UnknownLocal {
                    method,
                    pc,
                    target: ins.imm,
                })?;
                if callee.sig.params.len() != ins.c as usize {
                    return Err(BytecodeError::UnknownLocal { method, pc, target: ins.imm });
                }
            }
            Op::CallIndirect => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
                if ins.imm as usize + ins.c as usize > regs {
                    return Err(BytecodeError::ArgWindowOutOfRange { method, pc });
                }
            }
            Op::XorI64 | Op::ShlI64 | Op::ShrSI64 | Op::ShrUI64
            | Op::XorI32 | Op::ShlI32 | Op::ShrSI32 | Op::ShrUI32
            | Op::EqRef | Op::NeRef => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
                reg(ins.c, pc)?;
            }
            Op::CallNative => {
                reg(ins.a, pc)?;
                check_arg_window(*ins, regs, method, pc)?;
                let sig = ctx.natives.get(&MethodHandle(ins.imm)).ok_or(BytecodeError::UnknownNative {
                    method,
                    pc,
                    handle: ins.imm,
                })?;
                if sig.params.len() != ins.c as usize {
                    return Err(BytecodeError::UnknownNative { method, pc, handle: ins.imm });
                }
            }
            Op::Ret => {
                if ins.b > 1 {
                    return Err(BytecodeError::BadRetFlag { method, pc });
                }
                if ins.b == 1 {
                    reg(ins.a, pc)?;
                }
            }
            Op::GetField => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
                ctx.fields
                    .get(&FieldHandle(ins.imm))
                    .ok_or(BytecodeError::UnknownField { method, pc, handle: ins.imm })?;
            }
            Op::SetField => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
                ctx.fields
                    .get(&FieldHandle(ins.imm))
                    .ok_or(BytecodeError::UnknownField { method, pc, handle: ins.imm })?;
            }
            Op::IsNull => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
            }
            Op::Throw => reg(ins.a, pc)?,
            Op::Nop | Op::Halt => {}
        }
    }
    if !mc.code[n - 1].op.is_terminator() {
        return Err(BytecodeError::NoTerminator { method, pc: n - 1 });
    }
    for h in &mc.handlers {
        if h.handler_pc as usize >= n
            || h.try_start as usize >= n
            || h.try_end as usize > n
            || h.try_start >= h.try_end
            || h.exception_reg as usize >= regs
        {
            return Err(BytecodeError::HandlerOutOfRange { method, pc: h.handler_pc as usize });
        }
    }

    // ---- 第一遍：类型格 ----
    let mut in_types: Vec<Option<Vec<Option<RegType>>>> = vec![None; n];
    let mut entry = vec![None; regs];
    for (i, p) in mc.sig.params.iter().enumerate() {
        entry[i] = Some(*p);
    }
    in_types[0] = Some(entry);
    let mut work = std::collections::VecDeque::new();
    work.push_back(0usize);
    let mut steps = 0usize;
    while let Some(pc) = work.pop_front() {
        steps += 1;
        if steps > n.saturating_mul(64).max(1024) {
            // 不动点迭代必然收敛；上限只是防御。
            return Err(BytecodeError::TooManyInstructions(n));
        }
        let state = in_types[pc].clone().expect("queued block has state");
        let mut out = state.clone();
        let ins = mc.code[pc];
        let write = |out: &mut Vec<Option<RegType>>, r: u8, ty: RegType| {
            out[r as usize] = Some(ty);
        };
        let read = |state: &Vec<Option<RegType>>, r: u8, expect: RegType, pc: usize| -> Result<(), BytecodeError> {
            match state[r as usize] {
                None => Err(BytecodeError::UninitializedRegister { method, pc, reg: r }),
                Some(found) if found != expect => Err(BytecodeError::TypeMismatch { method, pc, expected: expect, found }),
                Some(_) => Ok(()),
            }
        };
        let read_known = |state: &Vec<Option<RegType>>, r: u8, pc: usize| -> Result<RegType, BytecodeError> {
            state[r as usize].ok_or(BytecodeError::UninitializedRegister { method, pc, reg: r })
        };

        match ins.op {
            Op::Nop | Op::Jmp | Op::Halt => {}
            Op::Mov => {
                let t = read_known(&state, ins.b, pc)?;
                write(&mut out, ins.a, t);
            }
            Op::Const32 => write(&mut out, ins.a, RegType::I32),
            Op::Const64 => {
                let t = mc.pool[ins.imm as usize].reg_type();
                write(&mut out, ins.a, t);
            }
            Op::AddI32 | Op::SubI32 | Op::MulI32 | Op::DivI32 | Op::ModI32 => {
                read(&state, ins.b, RegType::I32, pc)?;
                read(&state, ins.c, RegType::I32, pc)?;
                write(&mut out, ins.a, RegType::I32);
            }
            Op::NegI32 | Op::WrapI32 => {
                read(&state, ins.b, RegType::I32, pc)?;
                write(&mut out, ins.a, RegType::I32);
            }
            Op::IncI32 => {
                read(&state, ins.a, RegType::I32, pc)?;
                write(&mut out, ins.a, RegType::I32);
            }
            Op::TruncI64ToI32 => {
                read(&state, ins.b, RegType::I64, pc)?;
                write(&mut out, ins.a, RegType::I32);
            }
            Op::WidenI32ToI64 => {
                read(&state, ins.b, RegType::I32, pc)?;
                write(&mut out, ins.a, RegType::I64);
            }
            Op::AddI64 | Op::SubI64 | Op::MulI64 | Op::DivI64 | Op::ModI64
            | Op::AndI64 | Op::OrI64 => {
                read(&state, ins.b, RegType::I64, pc)?;
                read(&state, ins.c, RegType::I64, pc)?;
                write(&mut out, ins.a, RegType::I64);
            }
            Op::NegI64 | Op::NotI64 | Op::WrapI64 => {
                read(&state, ins.b, RegType::I64, pc)?;
                write(&mut out, ins.a, RegType::I64);
            }
            Op::IncI64 => {
                read(&state, ins.a, RegType::I64, pc)?;
                write(&mut out, ins.a, RegType::I64);
            }
            Op::AddF64 | Op::SubF64 | Op::MulF64 | Op::DivF64 => {
                read(&state, ins.b, RegType::F64, pc)?;
                read(&state, ins.c, RegType::F64, pc)?;
                write(&mut out, ins.a, RegType::F64);
            }
            // Wang 标量（含 bool）在 WBC 中统一为 i64 字；比较结果为 i64 0/1。
            Op::EqI64 | Op::NeI64 | Op::LtI64 | Op::LeI64 | Op::GtI64 | Op::GeI64 => {
                read(&state, ins.b, RegType::I64, pc)?;
                read(&state, ins.c, RegType::I64, pc)?;
                write(&mut out, ins.a, RegType::I64);
            }
            Op::EqI32 | Op::NeI32 | Op::LtI32 | Op::LeI32 | Op::GtI32 | Op::GeI32 => {
                read(&state, ins.b, RegType::I32, pc)?;
                read(&state, ins.c, RegType::I32, pc)?;
                write(&mut out, ins.a, RegType::I64);
            }
            Op::XorI64 | Op::ShlI64 | Op::ShrSI64 | Op::ShrUI64 => {
                read(&state, ins.b, RegType::I64, pc)?;
                read(&state, ins.c, RegType::I64, pc)?;
                write(&mut out, ins.a, RegType::I64);
            }
            Op::XorI32 | Op::ShlI32 | Op::ShrSI32 | Op::ShrUI32 => {
                read(&state, ins.b, RegType::I32, pc)?;
                read(&state, ins.c, RegType::I32, pc)?;
                write(&mut out, ins.a, RegType::I32);
            }
            Op::EqRef | Op::NeRef => {
                read(&state, ins.b, RegType::Ref, pc)?;
                read(&state, ins.c, RegType::Ref, pc)?;
                write(&mut out, ins.a, RegType::I64);
            }
            Op::CallIndirect => {
                read_known(&state, ins.b, pc)?;
                for r in ins.c as usize..ins.c as usize + ins.imm as usize {
                    state[r].ok_or(BytecodeError::UninitializedRegister { method, pc, reg: r as u8 })?;
                }
                write(&mut out, ins.a, RegType::Ref);
            }
            Op::Jz | Op::Jnz => {
                let t = read_known(&state, ins.a, pc)?;
                if !matches!(t, RegType::Bool | RegType::I32 | RegType::I64) {
                    return Err(BytecodeError::TypeMismatch {
                        method,
                        pc,
                        expected: RegType::Bool,
                        found: t,
                    });
                }
            }
            Op::CallLocal => {
                let callee = &methods[ins.imm as usize];
                check_arg_types(method, pc, &state, ins, &callee.sig.params)?;
                if callee.sig.ret != RegType::Void {
                    write(&mut out, ins.a, callee.sig.ret);
                }
            }
            Op::CallNative => {
                let sig = &ctx.natives[&MethodHandle(ins.imm)];
                check_arg_types(method, pc, &state, ins, &sig.params)?;
                if sig.ret != RegType::Void {
                    write(&mut out, ins.a, sig.ret);
                }
            }
            Op::Ret => {
                if ins.b == 0 {
                    if mc.sig.ret != RegType::Void {
                        return Err(BytecodeError::ReturnTypeMismatch { method, pc });
                    }
                } else {
                    let t = read_known(&state, ins.a, pc)?;
                    if mc.sig.ret != t {
                        return Err(BytecodeError::ReturnTypeMismatch { method, pc });
                    }
                }
            }
            Op::NewObj => write(&mut out, ins.a, RegType::Ref),
            Op::GetField => {
                read(&state, ins.b, RegType::Ref, pc)?;
                let t = ctx.fields[&FieldHandle(ins.imm)];
                write(&mut out, ins.a, t);
            }
            Op::SetField => {
                read(&state, ins.a, RegType::Ref, pc)?;
                let t = ctx.fields[&FieldHandle(ins.imm)];
                read(&state, ins.b, t, pc)?;
            }
            Op::IsNull => {
                read(&state, ins.b, RegType::Ref, pc)?;
                write(&mut out, ins.a, RegType::I64);
            }
            Op::Throw => {
                read_known(&state, ins.a, pc)?;
            }
        }

        for succ in successors(ins, pc) {
            merge_into(&mut in_types, succ, &out, method, succ, &mut work)?;
        }
    }

    // ---- 第二遍：确定赋值 ----
    let mut in_assigned: Vec<Option<Vec<bool>>> = vec![None; n];
    let mut initial = vec![false; regs];
    for i in 0..mc.sig.params.len() {
        initial[i] = true;
    }
    in_assigned[0] = Some(initial);
    let mut work = std::collections::VecDeque::new();
    work.push_back(0usize);
    while let Some(pc) = work.pop_front() {
        let state = in_assigned[pc].clone().expect("queued block has state");
        let ins = mc.code[pc];
        let mut out = state.clone();
        if let Some(dst) = writes_reg(ins) {
            out[dst as usize] = true;
        }
        for succ in successors(ins, pc) {
            let changed = match &mut in_assigned[succ] {
                None => {
                    in_assigned[succ] = Some(out.clone());
                    true
                }
                Some(existing) => {
                    let mut changed = false;
                    for (e, o) in existing.iter_mut().zip(out.iter()) {
                        let merged = *e && *o;
                        if merged != *e {
                            *e = merged;
                            changed = true;
                        }
                    }
                    changed
                }
            };
            if changed {
                work.push_back(succ);
            }
        }
    }

    // 检查每个读点在入口处已确定赋值。
    for (pc, ins) in mc.code.iter().enumerate() {
        // 不可达指令在第一遍已做结构检查，不参与确定赋值判定。
        let Some(state) = in_assigned[pc].as_ref() else {
            continue;
        };
        let check = |r: u8| -> Result<(), BytecodeError> {
            if state[r as usize] {
                Ok(())
            } else {
                Err(BytecodeError::UninitializedRegister { method, pc, reg: r })
            }
        };
        match ins.op {
            Op::Mov => check(ins.b)?,
            Op::NegI64 | Op::NotI64 | Op::WrapI64
            | Op::NegI32 | Op::WrapI32 | Op::TruncI64ToI32 | Op::WidenI32ToI64 => check(ins.b)?,
            Op::IncI64 | Op::IncI32 => check(ins.a)?,
            Op::AddI32 | Op::SubI32 | Op::MulI32 | Op::DivI32 | Op::ModI32
            | Op::AddI64 | Op::SubI64 | Op::MulI64 | Op::DivI64 | Op::ModI64
            | Op::AndI64 | Op::OrI64
            | Op::AddF64 | Op::SubF64 | Op::MulF64 | Op::DivF64
            | Op::EqI64 | Op::NeI64 | Op::LtI64 | Op::LeI64 | Op::GtI64 | Op::GeI64
            | Op::EqI32 | Op::NeI32 | Op::LtI32 | Op::LeI32 | Op::GtI32 | Op::GeI32 => {
                check(ins.b)?;
                check(ins.c)?;
            }
            Op::Jz | Op::Jnz => check(ins.a)?,
            Op::CallLocal | Op::CallNative => {
                for r in ins.b as usize..ins.b as usize + ins.c as usize {
                    check(r as u8)?;
                }
            }
            Op::CallIndirect => {
                check(ins.b)?;
                for r in ins.c as usize..ins.c as usize + ins.imm as usize {
                    check(r as u8)?;
                }
            }
            Op::XorI64 | Op::ShlI64 | Op::ShrSI64 | Op::ShrUI64
            | Op::XorI32 | Op::ShlI32 | Op::ShrSI32 | Op::ShrUI32
            | Op::EqRef | Op::NeRef => {
                check(ins.b)?;
                check(ins.c)?;
            }
            Op::Ret => {
                if ins.b == 1 {
                    check(ins.a)?;
                }
            }
            Op::GetField | Op::IsNull => check(ins.b)?,
            Op::SetField => {
                check(ins.a)?;
                check(ins.b)?;
            }
            Op::Throw => check(ins.a)?,
            _ => {}
        }
    }
    Ok(())
}

fn check_arg_window(ins: Instruction, regs: usize, method: usize, pc: usize) -> Result<(), BytecodeError> {
    let start = ins.b as usize;
    let end = start + ins.c as usize;
    if end > regs {
        return Err(BytecodeError::ArgWindowOutOfRange { method, pc });
    }
    Ok(())
}

fn check_arg_types(
    method: usize,
    pc: usize,
    state: &[Option<RegType>],
    ins: Instruction,
    params: &[RegType],
) -> Result<(), BytecodeError> {
    for (i, expected) in params.iter().enumerate() {
        let r = ins.b as usize + i;
        match state[r] {
            None => return Err(BytecodeError::UninitializedRegister { method, pc, reg: r as u8 }),
            Some(found) if found != *expected => {
                return Err(BytecodeError::TypeMismatch {
                    method,
                    pc,
                    expected: *expected,
                    found,
                });
            }
            Some(_) => {}
        }
    }
    Ok(())
}

fn successors(ins: Instruction, pc: usize) -> Vec<usize> {
    match ins.op {
        Op::Ret | Op::Throw | Op::Halt => vec![],
        Op::Jmp => vec![ins.imm as usize],
        Op::Jz | Op::Jnz => vec![pc + 1, ins.imm as usize],
        _ => vec![pc + 1],
    }
}

fn writes_reg(ins: Instruction) -> Option<u8> {
    match ins.op {
        Op::Mov | Op::Const32 | Op::Const64
        | Op::AddI32 | Op::SubI32 | Op::MulI32 | Op::DivI32 | Op::ModI32
        | Op::NegI32 | Op::WrapI32 | Op::TruncI64ToI32 | Op::WidenI32ToI64
        | Op::AddI64 | Op::SubI64 | Op::MulI64 | Op::DivI64 | Op::ModI64
        | Op::AndI64 | Op::OrI64 | Op::NegI64 | Op::NotI64 | Op::WrapI64
        | Op::AddF64 | Op::SubF64 | Op::MulF64 | Op::DivF64
        | Op::EqI64 | Op::NeI64 | Op::LtI64 | Op::LeI64 | Op::GtI64 | Op::GeI64
        | Op::EqI32 | Op::NeI32 | Op::LtI32 | Op::LeI32 | Op::GtI32 | Op::GeI32
        | Op::NewObj | Op::GetField | Op::IsNull
        | Op::CallLocal | Op::CallNative | Op::CallIndirect
        | Op::XorI64 | Op::ShlI64 | Op::ShrSI64 | Op::ShrUI64
        | Op::XorI32 | Op::ShlI32 | Op::ShrSI32 | Op::ShrUI32
        | Op::EqRef | Op::NeRef => Some(ins.a),
        // 读改写同一寄存器；槽位的确定赋值由读取检查覆盖。
        Op::IncI64 | Op::IncI32 => None,
        _ => None,
    }
}

fn merge_into(
    in_types: &mut [Option<Vec<Option<RegType>>>],
    succ: usize,
    incoming: &[Option<RegType>],
    method: usize,
    pc: usize,
    work: &mut std::collections::VecDeque<usize>,
) -> Result<(), BytecodeError> {
    match &mut in_types[succ] {
        None => {
            in_types[succ] = Some(incoming.to_vec());
            work.push_back(succ);
        }
        Some(existing) => {
            let mut changed = false;
            for (slot, inc) in existing.iter_mut().zip(incoming.iter()) {
                match (*slot, *inc) {
                    (_, None) => {}
                    (None, Some(t)) => {
                        *slot = Some(t);
                        changed = true;
                    }
                    (Some(a), Some(b)) if a == b => {}
                    (Some(first), Some(second)) => {
                        return Err(BytecodeError::TypeConflict { method, pc, first, second });
                    }
                }
            }
            if changed {
                work.push_back(succ);
            }
        }
    }
    Ok(())
}

// ------------------------- 单元与编解码 -------------------------

#[derive(Debug, Clone, PartialEq, Default)]
pub struct CodeUnit {
    pub methods: Vec<MethodCode>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UnitError {
    Bytecode(BytecodeError),
    Truncated,
    TooManyMethods(usize),
    TooManyInstructions(usize),
    StringTooLarge(u32),
    InvalidUtf8,
}

impl From<BytecodeError> for UnitError {
    fn from(e: BytecodeError) -> Self {
        UnitError::Bytecode(e)
    }
}

impl std::fmt::Display for UnitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for UnitError {}

impl CodeUnit {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(self.methods.len() as u32).to_le_bytes());
        for m in &self.methods {
            out.extend_from_slice(&m.num_regs.to_le_bytes());
            out.extend_from_slice(&(m.sig.params.len() as u16).to_le_bytes());
            for p in &m.sig.params {
                out.push(p.tag());
            }
            out.push(m.sig.ret.tag());
            out.extend_from_slice(&(m.code.len() as u32).to_le_bytes());
            for ins in &m.code {
                out.extend_from_slice(&ins.encode());
            }
            out.extend_from_slice(&(m.pool.len() as u32).to_le_bytes());
            for c in &m.pool {
                match c {
                    PoolConst::I64(v) => {
                        out.push(0);
                        out.extend_from_slice(&v.to_le_bytes());
                    }
                    PoolConst::F64(v) => {
                        out.push(1);
                        out.extend_from_slice(&v.to_bits().to_le_bytes());
                    }
                    PoolConst::Str(v) => {
                        let bytes = v.as_bytes();
                        out.push(2);
                        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                        out.extend_from_slice(bytes);
                    }
                }
            }
            out.extend_from_slice(&(m.handlers.len() as u32).to_le_bytes());
            for h in &m.handlers {
                out.extend_from_slice(&h.catch_type.to_le_bytes());
                out.extend_from_slice(&h.try_start.to_le_bytes());
                out.extend_from_slice(&h.try_end.to_le_bytes());
                out.extend_from_slice(&h.handler_pc.to_le_bytes());
                out.extend_from_slice(&h.cleanup_pc.to_le_bytes());
                out.push(h.exception_reg);
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, UnitError> {
        let mut r = ByteReader { bytes, pos: 0 };
        let count = r.u32()? as usize;
        if count > MAX_METHODS_PER_UNIT {
            return Err(UnitError::TooManyMethods(count));
        }
        let mut methods = Vec::with_capacity(count.min(64));
        for _ in 0..count {
            let num_regs = r.u16()?;
            let param_count = r.u16()? as usize;
            if param_count > MAX_REGS {
                return Err(UnitError::Bytecode(BytecodeError::Truncated));
            }
            let mut params = Vec::with_capacity(param_count);
            for _ in 0..param_count {
                let tag = r.u8()?;
                params.push(RegType::from_tag(tag).ok_or(UnitError::Bytecode(BytecodeError::BadTag(tag)))?);
            }
            let rt = r.u8()?;
            let ret = RegType::from_tag(rt).ok_or(UnitError::Bytecode(BytecodeError::BadTag(rt)))?;
            let code_len = r.u32()? as usize;
            if code_len > MAX_INSTRUCTIONS_PER_METHOD {
                return Err(UnitError::TooManyInstructions(code_len));
            }
            let raw = r.take(code_len.checked_mul(8).ok_or(UnitError::Truncated)?)?;
            let mut code = Vec::with_capacity(code_len);
            for chunk in raw.chunks_exact(8) {
                let mut arr = [0u8; 8];
                arr.copy_from_slice(chunk);
                code.push(Instruction::decode(&arr)?);
            }
            let pool_len = r.u32()? as usize;
            if pool_len > MAX_INSTRUCTIONS_PER_METHOD {
                return Err(UnitError::TooManyInstructions(pool_len));
            }
            let mut pool = Vec::with_capacity(pool_len.min(64));
            for _ in 0..pool_len {
                let tag = r.u8()?;
                let constant = match tag {
                    0 | 1 => {
                        let bits = r.u64()?;
                        match tag {
                            0 => PoolConst::I64(bits as i64),
                            _ => PoolConst::F64(f64::from_bits(bits)),
                        }
                    }
                    2 => {
                        let len = r.u32()?;
                        if len as usize > MAX_STRING_CONST_BYTES {
                            return Err(UnitError::StringTooLarge(len));
                        }
                        let bytes = r.take(len as usize)?;
                        let text = std::str::from_utf8(bytes).map_err(|_| UnitError::InvalidUtf8)?;
                        PoolConst::Str(text.to_owned())
                    }
                    _ => return Err(UnitError::Bytecode(BytecodeError::BadTag(tag))),
                };
                pool.push(constant);
            }
            let handler_count = r.u32()? as usize;
            if handler_count > MAX_INSTRUCTIONS_PER_METHOD {
                return Err(UnitError::TooManyInstructions(handler_count));
            }
            let mut handlers = Vec::with_capacity(handler_count.min(32));
            for _ in 0..handler_count {
                handlers.push(ExceptionHandler {
                    catch_type: r.u32()?,
                    try_start: r.u32()?,
                    try_end: r.u32()?,
                    handler_pc: r.u32()?,
                    cleanup_pc: r.u32()?,
                    exception_reg: r.u8()?,
                });
            }
            methods.push(MethodCode {
                sig: MethodSig::new(params, ret),
                num_regs,
                code,
                pool,
                handlers,
            });
        }
        if r.pos != bytes.len() {
            return Err(UnitError::Truncated);
        }
        Ok(CodeUnit { methods })
    }
}

struct ByteReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], UnitError> {
        let end = self.pos.checked_add(n).ok_or(UnitError::Truncated)?;
        let s = self.bytes.get(self.pos..end).ok_or(UnitError::Truncated)?;
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, UnitError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, UnitError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, UnitError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Result<u64, UnitError> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }
}

// ------------------------- 参考解释器 -------------------------

/// 从 `entry` 方法开始执行。`args` 数量与类型必须与签名一致。
pub fn run(
    unit: &CodeUnit,
    entry: usize,
    args: &[Value],
    host: &mut dyn VmHost,
    ctx: &VerifyContext,
) -> Result<Value, VmError> {
    verify_unit(&unit.methods, ctx)?;
    let method = unit.methods.get(entry).ok_or(VmError::EntryOutOfRange(entry))?;
    if args.len() != method.sig.params.len() {
        return Err(VmError::ArgCountMismatch {
            expected: method.sig.params.len(),
            found: args.len(),
        });
    }
    let mut depth = 0usize;
    run_method(unit, entry, args, host, &mut depth)
}

fn find_exception_handler(
    mc: &MethodCode,
    pc: usize,
    thrown: &Value,
    host: &mut dyn VmHost,
) -> Option<ExceptionHandler> {
    for handler in &mc.handlers {
        if !(handler.try_start as usize..handler.try_end as usize).contains(&pc) {
            continue;
        }
        let matches = handler.catch_type == u32::MAX
            || host.exception_is_type(thrown, TypeHandle(handler.catch_type));
        if matches {
            return Some(*handler);
        }
    }
    None
}

fn run_method(
    unit: &CodeUnit,
    method_index: usize,
    args: &[Value],
    host: &mut dyn VmHost,
    depth: &mut usize,
) -> Result<Value, VmError> {
    *depth += 1;
    if *depth > MAX_CALL_DEPTH {
        *depth -= 1;
        return Err(VmError::CallDepthExceeded);
    }
    let result = run_body(unit, method_index, args, host, depth);
    *depth -= 1;
    result
}

fn run_body(
    unit: &CodeUnit,
    method_index: usize,
    args: &[Value],
    host: &mut dyn VmHost,
    depth: &mut usize,
) -> Result<Value, VmError> {
    let mc = &unit.methods[method_index];
    let mut regs = vec![Value::zero(RegType::I64); mc.num_regs as usize];
    for (i, arg) in args.iter().enumerate() {
        let expected = mc.sig.params[i];
        if arg.reg_type() != expected {
            return Err(VmError::TypeFault {
                expected,
                found: arg.reg_type(),
            });
        }
        regs[i] = *arg;
    }
    let mut pc = 0usize;
    while pc < mc.code.len() {
        let ins = mc.code[pc];
        let a = ins.a as usize;
        let b = ins.b as usize;
        let c = ins.c as usize;
        match ins.op {
            Op::Nop => {}
            Op::Mov => regs[a] = regs[b],
            Op::Const32 => regs[a] = Value::I32(ins.imm as i32),
            Op::Const64 => {
                regs[a] = match &mc.pool[ins.imm as usize] {
                    PoolConst::I64(v) => Value::I64(*v),
                    PoolConst::F64(v) => Value::F64(*v),
                    PoolConst::Str(v) => Value::Ref(host.intern_string(v)?),
                };
            }
            Op::AddI32 | Op::SubI32 | Op::MulI32 | Op::DivI32 | Op::ModI32 => {
                let (x, y) = (expect_i32(regs[b])?, expect_i32(regs[c])?);
                let v = match ins.op {
                    Op::AddI32 => x.checked_add(y).ok_or(VmError::IntegerOverflow)?,
                    Op::SubI32 => x.checked_sub(y).ok_or(VmError::IntegerOverflow)?,
                    Op::MulI32 => x.checked_mul(y).ok_or(VmError::IntegerOverflow)?,
                    Op::ModI32 => {
                        if y == 0 {
                            return Err(VmError::DivideByZero);
                        }
                        x.checked_rem(y).ok_or(VmError::IntegerOverflow)?
                    }
                    _ => {
                        if y == 0 {
                            return Err(VmError::DivideByZero);
                        }
                        x.checked_div(y).ok_or(VmError::IntegerOverflow)?
                    }
                };
                regs[a] = Value::I32(v);
            }
            Op::NegI32 => {
                let x = expect_i32(regs[b])?;
                regs[a] = Value::I32(x.wrapping_neg());
            }
            Op::IncI32 => {
                let x = expect_i32(regs[a])?;
                regs[a] = Value::I32(x.wrapping_add(1));
            }
            Op::WrapI32 => {
                let x = expect_i32(regs[b])?;
                let v = match ins.imm {
                    0 => i32::from(x as i8),
                    1 => i32::from(x as i16),
                    _ => x,
                };
                regs[a] = Value::I32(v);
            }
            Op::TruncI64ToI32 => {
                let x = expect_i64(regs[b])?;
                regs[a] = Value::I32(x as i32);
            }
            Op::WidenI32ToI64 => {
                let x = expect_i32(regs[b])?;
                regs[a] = Value::I64(i64::from(x));
            }
            Op::AddI64 | Op::SubI64 | Op::MulI64 | Op::DivI64 | Op::ModI64
            | Op::AndI64 | Op::OrI64 => {
                let (x, y) = (expect_i64(regs[b])?, expect_i64(regs[c])?);
                let v = match ins.op {
                    Op::AddI64 => x.checked_add(y).ok_or(VmError::IntegerOverflow)?,
                    Op::SubI64 => x.checked_sub(y).ok_or(VmError::IntegerOverflow)?,
                    Op::MulI64 => x.checked_mul(y).ok_or(VmError::IntegerOverflow)?,
                    Op::AndI64 => x & y,
                    Op::OrI64 => x | y,
                    Op::ModI64 => {
                        if y == 0 {
                            return Err(VmError::DivideByZero);
                        }
                        x.checked_rem(y).ok_or(VmError::IntegerOverflow)?
                    }
                    _ => {
                        if y == 0 {
                            return Err(VmError::DivideByZero);
                        }
                        x.checked_div(y).ok_or(VmError::IntegerOverflow)?
                    }
                };
                regs[a] = Value::I64(v);
            }
            Op::NegI64 => {
                let x = expect_i64(regs[b])?;
                regs[a] = Value::I64(x.wrapping_neg());
            }
            Op::NotI64 => {
                let x = expect_i64(regs[b])?;
                regs[a] = Value::I64(i64::from(x == 0));
            }
            Op::IncI64 => {
                let x = expect_i64(regs[a])?;
                regs[a] = Value::I64(x.wrapping_add(1));
            }
            Op::WrapI64 => {
                let x = expect_i64(regs[b])?;
                let v = match ins.imm {
                    0 => i64::from(x as i8),
                    1 => i64::from(x as i16),
                    2 => i64::from(x as i32),
                    3 => i64::from(x as u8),
                    4 => i64::from(x as u16),
                    5 => i64::from(x as u32),
                    _ => x,
                };
                regs[a] = Value::I64(v);
            }
            Op::AddF64 | Op::SubF64 | Op::MulF64 | Op::DivF64 => {
                let (x, y) = (expect_f64(regs[b])?, expect_f64(regs[c])?);
                regs[a] = Value::F64(match ins.op {
                    Op::AddF64 => x + y,
                    Op::SubF64 => x - y,
                    Op::MulF64 => x * y,
                    _ => x / y,
                });
            }
            Op::EqI64 | Op::NeI64 | Op::LtI64 | Op::LeI64 | Op::GtI64 | Op::GeI64 => {
                let (x, y) = (expect_i64(regs[b])?, expect_i64(regs[c])?);
                let held = match ins.op {
                    Op::EqI64 => x == y,
                    Op::NeI64 => x != y,
                    Op::LtI64 => x < y,
                    Op::LeI64 => x <= y,
                    Op::GtI64 => x > y,
                    _ => x >= y,
                };
                regs[a] = Value::I64(i64::from(held));
            }
            Op::EqI32 | Op::NeI32 | Op::LtI32 | Op::LeI32 | Op::GtI32 | Op::GeI32 => {
                let (x, y) = (expect_i32(regs[b])?, expect_i32(regs[c])?);
                let held = match ins.op {
                    Op::EqI32 => x == y,
                    Op::NeI32 => x != y,
                    Op::LtI32 => x < y,
                    Op::LeI32 => x <= y,
                    Op::GtI32 => x > y,
                    _ => x >= y,
                };
                regs[a] = Value::I64(i64::from(held));
            }
            Op::XorI64 | Op::ShlI64 | Op::ShrSI64 | Op::ShrUI64 => {
                let (x, y) = (expect_i64(regs[b])?, expect_i64(regs[c])?);
                let v = match ins.op {
                    Op::XorI64 => x ^ y,
                    Op::ShlI64 => x << (y & 63),
                    Op::ShrSI64 => x >> (y & 63),
                    Op::ShrUI64 => (x as u64 >> (y & 63)) as i64,
                    _ => unreachable!(),
                };
                regs[a] = Value::I64(v);
            }
            Op::XorI32 | Op::ShlI32 | Op::ShrSI32 | Op::ShrUI32 => {
                let (x, y) = (expect_i32(regs[b])?, expect_i32(regs[c])?);
                let v = match ins.op {
                    Op::XorI32 => x ^ y,
                    Op::ShlI32 => x << (y & 31),
                    Op::ShrSI32 => x >> (y & 31),
                    Op::ShrUI32 => (x as u32 >> (y & 31)) as i32,
                    _ => unreachable!(),
                };
                regs[a] = Value::I32(v);
            }
            Op::EqRef | Op::NeRef => {
                let x = expect_ref_opt(regs[b])?;
                let y = expect_ref_opt(regs[c])?;
                let held = if ins.op == Op::EqRef { x == y } else { x != y };
                regs[a] = Value::I64(i64::from(held));
            }
            Op::CallIndirect => {
                let target = expect_ref_opt(regs[b])?;
                let call_args = regs[c..c + ins.imm as usize].to_vec();
                let value = host.call_native(MethodHandle(target as u32), &call_args)?;
                regs[a] = value;
            }
            Op::Jmp => {
                pc = ins.imm as usize;
                continue;
            }
            Op::Jz | Op::Jnz => {
                let truthy = match regs[a] {
                    Value::Bool(v) => v,
                    Value::I32(v) => v != 0,
                    Value::I64(v) => v != 0,
                    other => return Err(VmError::TypeFault { expected: RegType::I64, found: other.reg_type() }),
                };
                let take = if ins.op == Op::Jz { !truthy } else { truthy };
                if take {
                    pc = ins.imm as usize;
                    continue;
                }
            }
            Op::CallLocal => {
                let callee = ins.imm as usize;
                let call_args = regs[b..b + c].to_vec();
                match run_method(unit, callee, &call_args, host, depth) {
                    Ok(value) => {
                        if unit.methods[callee].sig.ret != RegType::Void {
                            regs[a] = value;
                        }
                    }
                    Err(VmError::Thrown(thrown)) => {
                        if let Some(handler) = find_exception_handler(mc, pc, &thrown, host) {
                            regs[handler.exception_reg as usize] = thrown;
                            pc = handler.handler_pc as usize;
                            continue;
                        }
                        return Err(VmError::Thrown(thrown));
                    }
                    Err(error) => return Err(error),
                }
            }
            Op::CallNative => {
                let call_args = regs[b..b + c].to_vec();
                let value = host.call_native(MethodHandle(ins.imm), &call_args)?;
                // 签名已在验证期检查；Void 返回时结果寄存器不会被读取。
                regs[a] = value;
            }
            Op::Ret => {
                if ins.b == 0 {
                    return Ok(Value::I64(0));
                }
                return Ok(regs[a]);
            }
            Op::NewObj => {
                let r = host.new_object(TypeHandle(ins.imm))?;
                regs[a] = Value::Ref(r);
            }
            Op::GetField => {
                let obj = expect_ref(regs[b])?;
                regs[a] = host.get_field(obj, FieldHandle(ins.imm))?;
            }
            Op::SetField => {
                let obj = expect_ref(regs[a])?;
                host.set_field(obj, FieldHandle(ins.imm), regs[b])?;
            }
            Op::IsNull => {
                let r = regs[b].as_ref().ok_or(VmError::TypeFault {
                    expected: RegType::Ref,
                    found: regs[b].reg_type(),
                })?;
                regs[a] = Value::I64(i64::from(r == 0));
            }
            Op::Throw => {
                let thrown = regs[a];
                if let Some(handler) = find_exception_handler(mc, pc, &thrown, host) {
                    regs[handler.exception_reg as usize] = thrown;
                    pc = handler.handler_pc as usize;
                    continue;
                }
                return Err(VmError::Thrown(thrown));
            }
            Op::Halt => return Ok(Value::I64(0)),
        }
        pc += 1;
    }
    Err(VmError::NoReturn)
}

fn expect_i32(v: Value) -> Result<i32, VmError> {
    v.as_i32().ok_or(VmError::TypeFault { expected: RegType::I32, found: v.reg_type() })
}
fn expect_i64(v: Value) -> Result<i64, VmError> {
    v.as_i64().ok_or(VmError::TypeFault { expected: RegType::I64, found: v.reg_type() })
}
fn expect_f64(v: Value) -> Result<f64, VmError> {
    v.as_f64().ok_or(VmError::TypeFault { expected: RegType::F64, found: v.reg_type() })
}
fn expect_ref(v: Value) -> Result<u64, VmError> {
    let r = v.as_ref().ok_or(VmError::TypeFault { expected: RegType::Ref, found: v.reg_type() })?;
    if r == 0 {
        return Err(VmError::NullReference);
    }
    Ok(r)
}
fn expect_ref_opt(v: Value) -> Result<u64, VmError> {
    v.as_ref().ok_or(VmError::TypeFault { expected: RegType::Ref, found: v.reg_type() })
}

// 防止未使用告警：保留 bool/ref 的便捷访问器供后续扩展。
#[allow(dead_code)]
fn _unused(v: Value) -> (Option<bool>, Option<u64>) {
    (v.as_bool(), v.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_ctx() -> (HashMap<MethodHandle, MethodSig>, HashMap<FieldHandle, RegType>) {
        (HashMap::new(), HashMap::new())
    }

    #[test]
    fn instruction_and_unit_roundtrip() {
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::I64], RegType::I64),
                num_regs: 2,
                code: vec![
                    Instruction::new(Op::Const64, 1, 0, 0, 0),
                    Instruction::new(Op::AddI64, 0, 0, 1, 0),
                    Instruction::new(Op::Ret, 0, 1, 0, 0),
                ],
                pool: vec![PoolConst::I64(41), PoolConst::F64(1.5)],
                handlers: Vec::new(),
            }],
        };
        let bytes = unit.encode();
        let back = CodeUnit::decode(&bytes).unwrap();
        assert_eq!(unit, back);
    }

    #[test]
    fn sum_loop_runs_and_verifies() {
        // fn sum(n: i64) -> i64 { let acc = 0; let i = 1; while i <= n { acc += i; i += 1 } acc }
        // r0 = n, r1 = acc, r2 = i, r3 = one, r4 = bool
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::I64], RegType::I64),
                num_regs: 5,
                pool: vec![PoolConst::I64(1)],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::Const64, 1, 0, 0, 0), // acc = 1? 用 0 常量另置
                    Instruction::new(Op::Const32, 1, 0, 0, 0),  // acc = 0 (I32!) -> 需要 I64
                    Instruction::new(Op::Const64, 2, 0, 0, 0),  // i = 1
                    Instruction::new(Op::Const64, 3, 0, 0, 0),  // one = 1
                    // loop head @4
                    Instruction::new(Op::LeI64, 4, 2, 0, 0),    // r4 = i <= n
                    Instruction::new(Op::Jz, 4, 0, 0, 11),      // if !(i<=n) goto 11
                    Instruction::new(Op::AddI64, 1, 1, 2, 0),   // acc += i
                    Instruction::new(Op::AddI64, 2, 2, 3, 0),   // i += 1
                    Instruction::new(Op::Jmp, 0, 0, 0, 4),
                    Instruction::new(Op::Nop, 0, 0, 0, 0),
                    Instruction::new(Op::Nop, 0, 0, 0, 0),
                    Instruction::new(Op::Ret, 1, 1, 0, 0),      // @11 return acc
                ],
            }],
        };
        // 修正：r1 需要 I64 常量 0。用 pool[1]=0 更简单；这里改 code 第一句为 Const64 pool 0? 直接重建。
        let mut unit = unit;
        unit.methods[0].pool = vec![PoolConst::I64(0), PoolConst::I64(1)];
        unit.methods[0].code[0] = Instruction::new(Op::Const64, 1, 0, 0, 0); // acc = 0
        unit.methods[0].code[1] = Instruction::new(Op::Nop, 0, 0, 0, 0);
        unit.methods[0].code[2] = Instruction::new(Op::Const64, 2, 0, 0, 1); // i = 1
        unit.methods[0].code[3] = Instruction::new(Op::Const64, 3, 0, 0, 1); // one = 1
        let (natives, fields) = empty_ctx();
        let ctx = VerifyContext { natives: &natives, fields: &fields };
        let mut host = DummyHost;
        assert_eq!(run(&unit, 0, &[Value::I64(10)], &mut host, &ctx).unwrap(), Value::I64(55));
        assert_eq!(run(&unit, 0, &[Value::I64(0)], &mut host, &ctx).unwrap(), Value::I64(0));
        // 参数类型错由运行时类型检查拦下（验证未依赖入口实参）。
        assert!(matches!(
            run(&unit, 0, &[Value::I32(3)], &mut host, &ctx),
            Err(VmError::TypeFault { .. })
        ));
    }

    #[test]
    fn string_constant_roundtrips_and_interns_as_ref() {
        let text = "王/WBC 🚀";
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![], RegType::Ref),
                num_regs: 1,
                code: vec![
                    Instruction::new(Op::Const64, 0, 0, 0, 0),
                    Instruction::new(Op::Ret, 0, 1, 0, 0),
                ],
                pool: vec![PoolConst::Str(text.to_owned())],
                handlers: Vec::new(),
            }],
        };
        let decoded = CodeUnit::decode(&unit.encode()).expect("string pool decode");
        assert_eq!(decoded, unit);

        let (natives, fields) = empty_ctx();
        let ctx = VerifyContext { natives: &natives, fields: &fields };
        let mut host = StringHost { seen: None };
        assert_eq!(run(&unit, 0, &[], &mut host, &ctx).unwrap(), Value::Ref(42));
        assert_eq!(host.seen.as_deref(), Some(text));
    }

    struct DummyHost;
    impl VmHost for DummyHost {
        fn call_native(&mut self, _m: MethodHandle, _args: &[Value]) -> Result<Value, VmError> {
            Err(VmError::Native("unexpected native call".into()))
        }
        fn new_object(&mut self, _ty: TypeHandle) -> Result<u64, VmError> {
            Err(VmError::Native("no heap".into()))
        }
        fn get_field(&mut self, _o: u64, _f: FieldHandle) -> Result<Value, VmError> {
            Err(VmError::Native("no heap".into()))
        }
        fn set_field(&mut self, _o: u64, _f: FieldHandle, _v: Value) -> Result<(), VmError> {
            Err(VmError::Native("no heap".into()))
        }
    }

    struct StringHost {
        seen: Option<String>,
    }

    impl VmHost for StringHost {
        fn call_native(&mut self, _m: MethodHandle, _args: &[Value]) -> Result<Value, VmError> {
            Err(VmError::Native("unexpected native call".into()))
        }
        fn new_object(&mut self, _ty: TypeHandle) -> Result<u64, VmError> {
            Err(VmError::Native("no heap".into()))
        }
        fn get_field(&mut self, _o: u64, _f: FieldHandle) -> Result<Value, VmError> {
            Err(VmError::Native("no heap".into()))
        }
        fn set_field(&mut self, _o: u64, _f: FieldHandle, _v: Value) -> Result<(), VmError> {
            Err(VmError::Native("no heap".into()))
        }
        fn intern_string(&mut self, value: &str) -> Result<u64, VmError> {
            self.seen = Some(value.to_owned());
            Ok(42)
        }
    }

    struct TypedExceptionHost {
        accept: bool,
    }

    impl VmHost for TypedExceptionHost {
        fn call_native(&mut self, _m: MethodHandle, _args: &[Value]) -> Result<Value, VmError> {
            Err(VmError::Native("unexpected native call".into()))
        }
        fn new_object(&mut self, _ty: TypeHandle) -> Result<u64, VmError> {
            Ok(1)
        }
        fn get_field(&mut self, _o: u64, _f: FieldHandle) -> Result<Value, VmError> {
            Err(VmError::Native("no heap".into()))
        }
        fn set_field(&mut self, _o: u64, _f: FieldHandle, _v: Value) -> Result<(), VmError> {
            Err(VmError::Native("no heap".into()))
        }
        fn exception_is_type(&mut self, thrown: &Value, catch_type: TypeHandle) -> bool {
            self.accept && matches!(thrown, Value::Ref(1)) && catch_type == TypeHandle(7)
        }
    }

    #[test]
    fn verifier_rejects_type_error_and_uninitialized_and_bad_jump() {
        let (mut natives, mut fields) = empty_ctx();
        fields.insert(FieldHandle(1), RegType::I64);
        let ctx = VerifyContext { natives: &natives, fields: &fields };

        // 类型错误：I32 + I64
        let bad_type = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::I32], RegType::I64),
                num_regs: 3,
                pool: vec![PoolConst::I64(1)],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::Const64, 1, 0, 0, 0),
                    Instruction::new(Op::AddI64, 2, 0, 1, 0),
                    Instruction::new(Op::Ret, 2, 1, 0, 0),
                ],
            }],
        };
        let err = verify_unit(&bad_type.methods, &ctx).unwrap_err();
        assert!(matches!(err, BytecodeError::TypeMismatch { .. }), "{err:?}");

        // 未初始化读取
        let uninit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::I64], RegType::I64),
                num_regs: 3,
                pool: vec![],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::Mov, 1, 2, 0, 0),
                    Instruction::new(Op::Ret, 1, 1, 0, 0),
                ],
            }],
        };
        assert!(matches!(
            verify_unit(&uninit.methods, &ctx).unwrap_err(),
            BytecodeError::UninitializedRegister { reg: 2, .. }
        ));

        // 单分支赋值后汇合：另一条路径未赋值必须拒绝（确定赋值 AND 汇合）。
        let partial = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::I32], RegType::I64),
                num_regs: 4,
                pool: vec![PoolConst::I64(1)],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::Const64, 1, 0, 0, 0), // r1 = 1
                    Instruction::new(Op::Jz, 0, 0, 0, 3),       // branch on param -> @3
                    Instruction::new(Op::Mov, 2, 1, 0, 0),      // r2 = r1 (仅顺序路径赋值)
                    Instruction::new(Op::Ret, 2, 1, 0, 0),      // @3 汇合点读取 r2
                ],
            }],
        };
        assert!(matches!(
            verify_unit(&partial.methods, &ctx).unwrap_err(),
            BytecodeError::UninitializedRegister { reg: 2, .. }
        ));

        // 越界跳转
        let bad_jump = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![], RegType::Void),
                num_regs: 1,
                pool: vec![],
                handlers: Vec::new(),
                code: vec![Instruction::new(Op::Jmp, 0, 0, 0, 9)],
            }],
        };
        assert!(matches!(
            verify_unit(&bad_jump.methods, &ctx).unwrap_err(),
            BytecodeError::JumpOutOfRange { .. }
        ));

        // 未知外部方法（先结束旧借用再清空 natives）
        drop(ctx);
        natives.clear();
        let ctx = VerifyContext { natives: &natives, fields: &fields };
        let unknown = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![], RegType::Void),
                num_regs: 1,
                pool: vec![],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::CallNative, 0, 0, 0, 42),
                    Instruction::new(Op::Ret, 0, 0, 0, 0),
                ],
            }],
        };
        assert!(matches!(
            verify_unit(&unknown.methods, &ctx).unwrap_err(),
            BytecodeError::UnknownNative { handle: 42, .. }
        ));
    }

    #[test]
    fn local_call_and_native_call_work() {
        // callee(i64 a, i64 b) -> i64 { a + b }; caller(x) = callee(x, NativeTwice(x))
        let unit = CodeUnit {
            methods: vec![
                MethodCode {
                    sig: MethodSig::new(vec![RegType::I64, RegType::I64], RegType::I64),
                    num_regs: 3,
                    pool: vec![],
                    handlers: Vec::new(),
                    code: vec![
                        Instruction::new(Op::AddI64, 2, 0, 1, 0),
                        Instruction::new(Op::Ret, 2, 1, 0, 0),
                    ],
                },
                MethodCode {
                    sig: MethodSig::new(vec![RegType::I64], RegType::I64),
                    num_regs: 4,
                    pool: vec![],
                    handlers: Vec::new(),
                    code: vec![
                        Instruction::new(Op::CallNative, 1, 0, 1, 7), // r1 = Twice(r0)
                        Instruction::new(Op::CallLocal, 2, 0, 2, 0),  // r2 = callee(r0, r1)
                        Instruction::new(Op::Ret, 2, 1, 0, 0),
                    ],
                },
            ],
        };
        let mut natives = HashMap::new();
        natives.insert(
            MethodHandle(7),
            MethodSig::new(vec![RegType::I64], RegType::I64),
        );
        let fields = HashMap::new();
        let ctx = VerifyContext { natives: &natives, fields: &fields };
        struct Host;
        impl VmHost for Host {
            fn call_native(&mut self, _m: MethodHandle, args: &[Value]) -> Result<Value, VmError> {
                Ok(Value::I64(args[0].as_i64().unwrap() * 2))
            }
            fn new_object(&mut self, _ty: TypeHandle) -> Result<u64, VmError> { Err(VmError::Native("x".into())) }
            fn get_field(&mut self, _o: u64, _f: FieldHandle) -> Result<Value, VmError> { Err(VmError::Native("x".into())) }
            fn set_field(&mut self, _o: u64, _f: FieldHandle, _v: Value) -> Result<(), VmError> { Err(VmError::Native("x".into())) }
        }
        assert_eq!(run(&unit, 1, &[Value::I64(7)], &mut Host, &ctx).unwrap(), Value::I64(21));
    }

    #[test]
    fn object_field_ops_and_null_check() {
        struct Heap {
            objects: Vec<Vec<(FieldHandle, Value)>>,
        }
        impl VmHost for Heap {
            fn call_native(&mut self, _m: MethodHandle, _a: &[Value]) -> Result<Value, VmError> {
                Err(VmError::Native("x".into()))
            }
            fn new_object(&mut self, _ty: TypeHandle) -> Result<u64, VmError> {
                self.objects.push(vec![(FieldHandle(1), Value::I64(0)), (FieldHandle(2), Value::Ref(0))]);
                Ok(self.objects.len() as u64)
            }
            fn get_field(&mut self, o: u64, f: FieldHandle) -> Result<Value, VmError> {
                self.objects[(o - 1) as usize]
                    .iter()
                    .find(|(k, _)| *k == f)
                    .map(|(_, v)| *v)
                    .ok_or(VmError::Native("no field".into()))
            }
            fn set_field(&mut self, o: u64, f: FieldHandle, v: Value) -> Result<(), VmError> {
                let slot = self.objects[(o - 1) as usize]
                    .iter_mut()
                    .find(|(k, _)| *k == f)
                    .ok_or(VmError::Native("no field".into()))?;
                slot.1 = v;
                Ok(())
            }
        }
        // fn make(v: i64) -> i64 { let o = new Hero; o.hp = v; o.hp }
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::I64], RegType::I64),
                num_regs: 4,
                pool: vec![],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::NewObj, 1, 0, 0, 3),  // r1 = new Hero (TypeHandle 3)
                    Instruction::new(Op::IsNull, 2, 1, 0, 0),   // r2 = r1 == null
                    Instruction::new(Op::Jz, 2, 0, 0, 5),       // if not null continue
                    Instruction::new(Op::Const32, 3, 0, 0, 0),
                    Instruction::new(Op::Throw, 3, 0, 0, 0),
                    Instruction::new(Op::SetField, 1, 0, 0, 1), // o.hp = v
                    Instruction::new(Op::GetField, 2, 1, 0, 1), // r2 = o.hp
                    Instruction::new(Op::Ret, 2, 1, 0, 0),
                ],
            }],
        };
        let mut fields = HashMap::new();
        fields.insert(FieldHandle(1), RegType::I64);
        fields.insert(FieldHandle(2), RegType::Ref);
        let natives = HashMap::new();
        let ctx = VerifyContext { natives: &natives, fields: &fields };
        let mut heap = Heap { objects: vec![] };
        assert_eq!(run(&unit, 0, &[Value::I64(99)], &mut heap, &ctx).unwrap(), Value::I64(99));
        assert_eq!(heap.objects.len(), 1);
    }

    #[test]
    fn bitwise_shift_and_ref_compare_run() {
        let (natives, fields) = empty_ctx();
        let ctx = VerifyContext { natives: &natives, fields: &fields };
        let unit = CodeUnit {
            methods: vec![
                MethodCode {
                    sig: MethodSig::new(vec![RegType::I64, RegType::I64], RegType::I64),
                    num_regs: 4,
                    pool: vec![],
                    handlers: Vec::new(),
                    code: vec![
                        Instruction::new(Op::XorI64, 2, 0, 1, 0), // r2 = a ^ b
                        Instruction::new(Op::Const32, 3, 0, 0, 1),
                        Instruction::new(Op::WidenI32ToI64, 3, 3, 0, 0),
                        Instruction::new(Op::ShlI64, 2, 2, 3, 0), // r2 = r2 << 1
                        Instruction::new(Op::ShrSI64, 2, 2, 3, 0), // r2 = r2 >> 1
                        Instruction::new(Op::Ret, 2, 1, 0, 0),
                    ],
                },
                MethodCode {
                    sig: MethodSig::new(vec![RegType::Ref, RegType::Ref], RegType::I64),
                    num_regs: 3,
                    pool: vec![],
                    handlers: Vec::new(),
                    code: vec![
                        Instruction::new(Op::EqRef, 2, 0, 1, 0),
                        Instruction::new(Op::Ret, 2, 1, 0, 0),
                    ],
                },
            ],
        };
        let mut host = DummyHost;
        // 7 ^ 3 = 4, <<1 = 8, >>1 = 4
        assert_eq!(run(&unit, 0, &[Value::I64(7), Value::I64(3)], &mut host, &ctx).unwrap(), Value::I64(4));
        assert_eq!(run(&unit, 1, &[Value::Ref(5), Value::Ref(5)], &mut host, &ctx).unwrap(), Value::I64(1));
        assert_eq!(run(&unit, 1, &[Value::Ref(5), Value::Ref(6)], &mut host, &ctx).unwrap(), Value::I64(0));
    }

    #[test]
    fn exception_handler_catches_and_propagates() {
        let (natives, fields) = empty_ctx();
        let ctx = VerifyContext { natives: &natives, fields: &fields };
        let unit = CodeUnit {
            methods: vec![
                MethodCode {
                    sig: MethodSig::new(vec![], RegType::I32),
                    num_regs: 2,
                    pool: vec![],
                    handlers: vec![ExceptionHandler {
                        catch_type: u32::MAX,
                        try_start: 0,
                        try_end: 2,
                        handler_pc: 3,
                        cleanup_pc: u32::MAX,
                        exception_reg: 0,
                    }],
                    code: vec![
                        Instruction::new(Op::Const32, 0, 0, 0, 7), // pc0
                        Instruction::new(Op::Throw, 0, 0, 0, 0),   // pc1
                        Instruction::new(Op::Nop, 0, 0, 0, 0),     // pc2
                        Instruction::new(Op::Mov, 1, 0, 0, 0),     // pc3 处理器：r1 = 异常
                        Instruction::new(Op::Ret, 1, 1, 0, 0),     // pc4
                    ],
                },
                MethodCode {
                    sig: MethodSig::new(vec![], RegType::I32),
                    num_regs: 1,
                    pool: vec![],
                    handlers: Vec::new(),
                    code: vec![
                        Instruction::new(Op::Const32, 0, 0, 0, 7),
                        Instruction::new(Op::Throw, 0, 0, 0, 0),
                    ],
                },
            ],
        };
        let mut host = DummyHost;
        assert_eq!(run(&unit, 0, &[], &mut host, &ctx).unwrap(), Value::I32(7));
        assert!(matches!(run(&unit, 1, &[], &mut host, &ctx), Err(VmError::Thrown(Value::I32(7)))));
    }

    #[test]
    fn typed_handlers_match_in_order_and_catch_across_call_frames() {
        let (natives, fields) = empty_ctx();
        let ctx = VerifyContext { natives: &natives, fields: &fields };

        let same_frame = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![], RegType::I32),
                num_regs: 2,
                pool: vec![],
                handlers: vec![
                    ExceptionHandler {
                        catch_type: 7,
                        try_start: 1,
                        try_end: 2,
                        handler_pc: 3,
                        cleanup_pc: u32::MAX,
                        exception_reg: 0,
                    },
                    ExceptionHandler {
                        catch_type: u32::MAX,
                        try_start: 1,
                        try_end: 2,
                        handler_pc: 5,
                        cleanup_pc: u32::MAX,
                        exception_reg: 0,
                    },
                ],
                code: vec![
                    Instruction::new(Op::NewObj, 0, 0, 0, 7),
                    Instruction::new(Op::Throw, 0, 0, 0, 0),
                    Instruction::new(Op::Halt, 0, 0, 0, 0),
                    Instruction::new(Op::Const32, 1, 0, 0, 11),
                    Instruction::new(Op::Ret, 1, 1, 0, 0),
                    Instruction::new(Op::Const32, 1, 0, 0, 42),
                    Instruction::new(Op::Ret, 1, 1, 0, 0),
                ],
            }],
        };

        let mut mismatch = TypedExceptionHost { accept: false };
        assert_eq!(run(&same_frame, 0, &[], &mut mismatch, &ctx).unwrap(), Value::I32(42));
        let mut matched = TypedExceptionHost { accept: true };
        assert_eq!(run(&same_frame, 0, &[], &mut matched, &ctx).unwrap(), Value::I32(11));

        let cross_frame = CodeUnit {
            methods: vec![
                MethodCode {
                    sig: MethodSig::new(vec![], RegType::I32),
                    num_regs: 2,
                    pool: vec![],
                    handlers: vec![ExceptionHandler {
                        catch_type: u32::MAX,
                        try_start: 0,
                        try_end: 1,
                        handler_pc: 2,
                        cleanup_pc: u32::MAX,
                        exception_reg: 1,
                    }],
                    code: vec![
                        Instruction::new(Op::CallLocal, 0, 0, 0, 1),
                        Instruction::new(Op::Halt, 0, 0, 0, 0),
                        Instruction::new(Op::Const32, 1, 0, 0, 42),
                        Instruction::new(Op::Ret, 1, 1, 0, 0),
                    ],
                },
                MethodCode {
                    sig: MethodSig::new(vec![], RegType::I32),
                    num_regs: 1,
                    pool: vec![],
                    handlers: Vec::new(),
                    code: vec![
                        Instruction::new(Op::NewObj, 0, 0, 0, 7),
                        Instruction::new(Op::Throw, 0, 0, 0, 0),
                    ],
                },
            ],
        };
        let mut host = TypedExceptionHost { accept: true };
        assert_eq!(run(&cross_frame, 0, &[], &mut host, &ctx).unwrap(), Value::I32(42));
    }

    #[test]
    fn handlers_roundtrip_and_reject_bad_pc() {
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![], RegType::Void),
                num_regs: 2,
                pool: vec![],
                handlers: vec![ExceptionHandler {
                    catch_type: 1,
                    try_start: 0,
                    try_end: 2,
                    handler_pc: 2,
                    cleanup_pc: u32::MAX,
                    exception_reg: 1,
                }],
                code: vec![
                    Instruction::new(Op::Nop, 0, 0, 0, 0),
                    Instruction::new(Op::Nop, 0, 0, 0, 0),
                    Instruction::new(Op::Ret, 0, 0, 0, 0),
                ],
            }],
        };
        let back = CodeUnit::decode(&unit.encode()).unwrap();
        assert_eq!(unit, back);

        let (natives, fields) = empty_ctx();
        let ctx = VerifyContext { natives: &natives, fields: &fields };
        let mut bad = unit;
        bad.methods[0].handlers[0].handler_pc = 99;
        assert!(matches!(
            verify_unit(&bad.methods, &ctx).unwrap_err(),
            BytecodeError::HandlerOutOfRange { .. }
        ));
    }
}