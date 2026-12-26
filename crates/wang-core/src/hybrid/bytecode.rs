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

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};

use crate::hybrid::abi::{FieldHandle, MethodHandle, TypeHandle};
use crate::types::{InlineSum, InlineVariant, SumPayload, SumWidth};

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

    pub(crate) fn reg_type(self) -> RegType {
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
    /// `a <- -b` for binary64.
    NegF64 = 64,
    /// binary64 comparisons; ordering follows the shared NaN trap oracle.
    EqF64 = 65,
    NeF64 = 66,
    LtF64 = 67,
    LeF64 = 68,
    GtF64 = 69,
    GeF64 = 70,
    /// Signed integer <-> binary64 conversions. Float-to-int saturates to the
    /// shared carrier and then truncates/wraps to the target width.
    ConvertI32ToF64 = 71,
    ConvertI64ToF64 = 72,
    ConvertF64ToI32 = 73,
    ConvertF64ToI64 = 74,
    /// IEEE binary64 remainder with canonical NaN payload normalization.
    RemF64 = 75,
    /// Unsigned integer <-> binary64 conversions.
    ConvertU32ToF64 = 76,
    ConvertU64ToF64 = 77,
    ConvertF64ToU32 = 78,
    ConvertF64ToU64 = 79,
    /// Unsigned ordering comparisons. Equality reuses the integer Eq/Ne ops.
    LtU32 = 80,
    LeU32 = 81,
    GtU32 = 82,
    GeU32 = 83,
    LtU64 = 84,
    LeU64 = 85,
    GtU64 = 86,
    GeU64 = 87,
    /// Unsigned integer division/remainder with divide-by-zero traps.
    DivU32 = 88,
    RemU32 = 89,
    DivU64 = 90,
    RemU64 = 91,
    /// 宿主内置调用：`a=dst, b=arg_base, c=argc, imm=builtin id`。
    /// 参数窗口是连续的 `b..b+c`（含 receiver），具体签名由 [`builtin_sig`] 给出。
    CallBuiltin = 92,
    /// 接口/虚方法分发：`a=dst, b=arg_base, c=argc, imm=分发方法句柄`。
    /// 实参窗口 `b..b+c`，`b` 为 receiver；运行时由宿主按对象实际类型解析到具体方法。
    CallVirtual = 93,
    /// 函数值构造：`a=dst(Ref), imm=镜像方法句柄`。WBC 内部以方法句柄表达函数引用。
    MakeFn = 94,
    /// 全局变量读写：`a=reg, imm=全局槽位`。按寄存器类型分 4 条读写指令。
    GetGlobalI32 = 95,
    GetGlobalI64 = 96,
    GetGlobalF64 = 97,
    GetGlobalRef = 98,
    SetGlobalI32 = 99,
    SetGlobalI64 = 100,
    SetGlobalF64 = 101,
    SetGlobalRef = 102,
    /// Inline sum construction: `a=dst(Ref), b=payload, c=variant_high, imm=layout_code`.
    SumMake = 103,
    /// Inline sum variant test: `a=dst(I64 bool), b=sum(Ref), c=variant_high, imm=layout_code`.
    SumVariant = 104,
    /// Inline sum payload extraction: `a=dst, b=sum(Ref), c=variant_high, imm=layout_code`.
    SumPayload = 105,
    /// Inline sum equality: `a=dst(I64 bool), b=left(Ref), c=right(Ref), imm=layout_code`.
    SumEquals = 106,
    /// Detached/async task launch: `a=dst(Ref), b=func(Ref), c=arg_count, imm=arg_window_base`.
    TaskLaunch = 107,
    /// Explicit rethrow of the value in register `a` (same observable semantics as Throw).
    Rethrow = 108,
    /// End of a `finally` cleanup block; resumes the pending catch or propagates.
    FinallyEnd = 109,
    /// Task launch with an explicit cancellation token in the first arg-window slot.
    TaskLaunchWith = 110,
}

/// 宿主内置（字符串/集合等）静态签名，供验证器检查调用点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinSig {
    pub params: &'static [RegType],
    pub ret: RegType,
}

/// WBC 内置编号：保持只增不改，避免旧字节码含义漂移。
pub const BUILTIN_STRING_LEN: u32 = 0;
pub const BUILTIN_STRING_CONCAT: u32 = 1;
pub const BUILTIN_STRING_CONTAINS: u32 = 2;
pub const BUILTIN_STRING_STARTS_WITH: u32 = 3;
pub const BUILTIN_STRING_ENDS_WITH: u32 = 4;
pub const BUILTIN_STRING_SUBSTR: u32 = 5;
pub const BUILTIN_STRING_SPLIT: u32 = 6;
pub const BUILTIN_STRING_TRIM: u32 = 7;
pub const BUILTIN_STRING_TO_UPPER: u32 = 8;
pub const BUILTIN_STRING_TO_LOWER: u32 = 9;
pub const BUILTIN_STRING_TO_INT: u32 = 10;
pub const BUILTIN_STRING_TO_I64: u32 = 11;
pub const BUILTIN_STRING_TO_F64: u32 = 12;
pub const BUILTIN_STRING_REPLACE: u32 = 13;
pub const BUILTIN_STRING_INDEX_OF: u32 = 14;
pub const BUILTIN_STRING_AS_BYTES: u32 = 15;
pub const BUILTIN_COLLECTION_LEN: u32 = 16;
pub const BUILTIN_BYTES_LEN: u32 = 17;
pub const BUILTIN_BYTES_AS_STRING: u32 = 18;
pub const BUILTIN_BYTES_GET: u32 = 19;
pub const BUILTIN_LIST_NEW: u32 = 20;
pub const BUILTIN_MAP_NEW: u32 = 21;
pub const BUILTIN_SET_NEW: u32 = 22;
pub const BUILTIN_QUEUE_NEW: u32 = 23;
pub const BUILTIN_SEQ_PUSH_REF: u32 = 24;
pub const BUILTIN_SEQ_PUSH_I32: u32 = 25;
pub const BUILTIN_SEQ_PUSH_I64: u32 = 26;
pub const BUILTIN_SEQ_PUSH_F64: u32 = 27;
pub const BUILTIN_SEQ_PUSH_BOOL: u32 = 28;
pub const BUILTIN_SEQ_POP_REF: u32 = 29;
pub const BUILTIN_SEQ_POP_I32: u32 = 30;
pub const BUILTIN_SEQ_POP_I64: u32 = 31;
pub const BUILTIN_SEQ_POP_F64: u32 = 32;
pub const BUILTIN_SEQ_POP_BOOL: u32 = 33;
pub const BUILTIN_SEQ_GET_REF: u32 = 34;
pub const BUILTIN_SEQ_GET_I32: u32 = 35;
pub const BUILTIN_SEQ_GET_I64: u32 = 36;
pub const BUILTIN_SEQ_GET_F64: u32 = 37;
pub const BUILTIN_SEQ_GET_BOOL: u32 = 38;
pub const BUILTIN_SEQ_SET_REF: u32 = 39;
pub const BUILTIN_SEQ_SET_I32: u32 = 40;
pub const BUILTIN_SEQ_SET_I64: u32 = 41;
pub const BUILTIN_SEQ_SET_F64: u32 = 42;
pub const BUILTIN_SEQ_SET_BOOL: u32 = 43;
pub const BUILTIN_SEQ_CONTAINS_REF: u32 = 44;
pub const BUILTIN_SEQ_CONTAINS_I32: u32 = 45;
pub const BUILTIN_SEQ_CONTAINS_I64: u32 = 46;
pub const BUILTIN_SEQ_CONTAINS_F64: u32 = 47;
pub const BUILTIN_SEQ_CONTAINS_BOOL: u32 = 48;
pub const BUILTIN_COLLECTION_CLEAR: u32 = 49;
pub const BUILTIN_SEQ_JOIN_REF: u32 = 50;
pub const BUILTIN_MAP_SET_REF: u32 = 51;
pub const BUILTIN_MAP_GET_REF: u32 = 52;
pub const BUILTIN_MAP_GETOR_REF: u32 = 53;
pub const BUILTIN_MAP_HAS_REF: u32 = 54;
pub const BUILTIN_MAP_REMOVE_REF: u32 = 55;
pub const BUILTIN_SET_ADD_REF: u32 = 56;
pub const BUILTIN_SET_HAS_REF: u32 = 57;
pub const BUILTIN_SET_REMOVE_REF: u32 = 58;
pub const BUILTIN_ARRAY_NEW: u32 = 59;
pub const BUILTIN_BYTES_NEW: u32 = 60;
pub const BUILTIN_BYTES_FROM_STRING: u32 = 61;
pub const BUILTIN_BYTES_SET: u32 = 62;
pub const BUILTIN_BYTES_SLICE: u32 = 63;
pub const BUILTIN_BYTES_CLEAR: u32 = 64;
pub const BUILTIN_MAP_KEYS_REF: u32 = 65;
pub const BUILTIN_MAP_VALUES_REF: u32 = 66;
pub const BUILTIN_SET_VALUES_REF: u32 = 67;
pub const BUILTIN_SEQ_IS_EMPTY: u32 = 68;
/// Scalar/string display conversions used by string interpolation and ToString.
pub const BUILTIN_I32_TO_STRING: u32 = 69;
pub const BUILTIN_I64_TO_STRING: u32 = 70;
pub const BUILTIN_F64_TO_STRING: u32 = 71;
pub const BUILTIN_BOOL_TO_STRING: u32 = 72;
pub const BUILTIN_U32_TO_STRING: u32 = 73;
pub const BUILTIN_U64_TO_STRING: u32 = 74;
/// Format any host reference value using the shared `Value::display` rules.
pub const BUILTIN_REF_TO_STRING: u32 = 75;

/// Typed map/set operations. Element tags: 0=Ref/Str, 1=I32, 2=I64, 3=F64, 4=Bool.
/// Map IDs encode `key_tag * 5 + value_tag`; IDs stay append-only.
pub const BUILTIN_MAP_SET_BASE: u32 = 76;
pub const BUILTIN_MAP_GET_BASE: u32 = 101;
pub const BUILTIN_MAP_GETOR_BASE: u32 = 126;
pub const BUILTIN_MAP_HAS_BASE: u32 = 151;
pub const BUILTIN_MAP_REMOVE_BASE: u32 = 176;
pub const BUILTIN_SET_ADD_BASE: u32 = 201;
pub const BUILTIN_SET_HAS_BASE: u32 = 206;
pub const BUILTIN_SET_REMOVE_BASE: u32 = 211;
pub const BUILTIN_TYPED_LIMIT: u32 = 216;
/// Json/Yaml host builtins (append-only).
pub const BUILTIN_JSON_PARSE: u32 = 216;
pub const BUILTIN_JSON_STRINGIFY: u32 = 217;
pub const BUILTIN_JSON_PRETTY: u32 = 218;
pub const BUILTIN_JSON_GET: u32 = 219;
pub const BUILTIN_JSON_SET: u32 = 220;
pub const BUILTIN_JSON_REMOVE: u32 = 221;
pub const BUILTIN_JSON_HAS: u32 = 222;
pub const BUILTIN_JSON_AS_STRING: u32 = 223;
pub const BUILTIN_JSON_AS_I64: u32 = 224;
pub const BUILTIN_JSON_AS_F64: u32 = 225;
pub const BUILTIN_JSON_AS_BOOL: u32 = 226;
pub const BUILTIN_JSON_TYPE: u32 = 227;
pub const BUILTIN_JSON_LEN: u32 = 228;
pub const BUILTIN_JSON_KEYS: u32 = 229;
pub const BUILTIN_JSON_ARRAY: u32 = 230;
pub const BUILTIN_JSON_OBJECT: u32 = 231;
pub const BUILTIN_JSON_NULL: u32 = 232;
pub const BUILTIN_JSON_FROM_STRING: u32 = 233;
pub const BUILTIN_JSON_FROM_I64: u32 = 234;
pub const BUILTIN_JSON_FROM_F64: u32 = 235;
pub const BUILTIN_JSON_FROM_BOOL: u32 = 236;
pub const BUILTIN_JSON_PUSH: u32 = 237;
pub const BUILTIN_JSON_PUT: u32 = 238;
pub const BUILTIN_YAML_PARSE: u32 = 239;
pub const BUILTIN_YAML_STRINGIFY: u32 = 240;

// Linq 回调内置：按元素标签分块，标签 0=Ref/Str,1=I32,2=I64,3=F64,4=Bool。
// 解释器用宿主集合快照 + 本地字节码回调执行，不把回调闭包跨宿主边界封送。
pub const BUILTIN_LINQ_WHERE_BASE: u32 = 241;
pub const BUILTIN_LINQ_ANY_BASE: u32 = 246;
pub const BUILTIN_LINQ_ALL_BASE: u32 = 251;
pub const BUILTIN_LINQ_COUNT_BASE: u32 = 256;
pub const BUILTIN_LINQ_COUNT_PRED_BASE: u32 = 261;
pub const BUILTIN_LINQ_FIRST_BASE: u32 = 266;
pub const BUILTIN_LINQ_FIRST_PRED_BASE: u32 = 271;
/// Map 需要输入/输出元素标签组合：`imm = base + in_tag*5 + out_tag`。
pub const BUILTIN_LINQ_MAP_BASE: u32 = 276;
pub const BUILTIN_LINQ_LIMIT: u32 = 301;
/// UTF-8 string content equality (append-only).
pub const BUILTIN_STRING_EQUALS: u32 = 301;
/// Runtime type name of a host reference value (append-only).
pub const BUILTIN_REFLECT_TYPE_OF: u32 = 302;
/// Scalar binary64/integer math builtins (append-only).
pub const BUILTIN_MATH_ABS: u32 = 303;
pub const BUILTIN_MATH_SQRT: u32 = 304;
pub const BUILTIN_MATH_FLOOR: u32 = 305;
pub const BUILTIN_MATH_CEIL: u32 = 306;
pub const BUILTIN_MATH_ROUND: u32 = 307;
pub const BUILTIN_MATH_SIN: u32 = 308;
pub const BUILTIN_MATH_COS: u32 = 309;
pub const BUILTIN_MATH_TAN: u32 = 310;
pub const BUILTIN_MATH_LOG: u32 = 311;
pub const BUILTIN_MATH_EXP: u32 = 312;
pub const BUILTIN_MATH_ATAN2: u32 = 313;
pub const BUILTIN_MATH_POW: u32 = 314;
pub const BUILTIN_MATH_MIN: u32 = 315;
pub const BUILTIN_MATH_MAX: u32 = 316;
pub const BUILTIN_MATH_IABS: u32 = 317;
pub const BUILTIN_MATH_IMIN: u32 = 318;
pub const BUILTIN_MATH_IMAX: u32 = 319;
pub const BUILTIN_MATH_PI: u32 = 320;
/// Value-record field/lane access builtins (append-only).
pub const BUILTIN_RECORD_GET_I32: u32 = 321;
pub const BUILTIN_RECORD_GET_I64: u32 = 322;
pub const BUILTIN_RECORD_GET_F64: u32 = 323;
pub const BUILTIN_RECORD_GET_REF: u32 = 324;
pub const BUILTIN_RECORD_SET_I32: u32 = 325;
pub const BUILTIN_RECORD_SET_I64: u32 = 326;
pub const BUILTIN_RECORD_SET_F64: u32 = 327;
pub const BUILTIN_RECORD_SET_REF: u32 = 328;
/// Binary32 arithmetic/casts (append-only); values use the F64 WBC carrier
/// after rounding to binary32.
pub const BUILTIN_F32_ADD: u32 = 329;
pub const BUILTIN_F32_SUB: u32 = 330;
pub const BUILTIN_F32_MUL: u32 = 331;
pub const BUILTIN_F32_DIV: u32 = 332;
pub const BUILTIN_F32_FROM_SIGNED_I64: u32 = 333;
pub const BUILTIN_F32_FROM_UNSIGNED_U64: u32 = 334;
pub const BUILTIN_F32_FROM_F64: u32 = 335;
pub const BUILTIN_F32_FMA: u32 = 336;
pub const BUILTIN_FLOAT64_TO_BITS: u32 = 337;
pub const BUILTIN_FLOAT64_FROM_BITS: u32 = 338;
pub const BUILTIN_FLOAT32_TO_BITS: u32 = 339;
pub const BUILTIN_FLOAT32_FROM_BITS: u32 = 340;
/// MemView / byte-window builtins (append-only).
pub const BUILTIN_MEMVIEW_NEW: u32 = 341;
pub const BUILTIN_MEMVIEW_LEN: u32 = 342;
pub const BUILTIN_MEMVIEW_GET: u32 = 343;
pub const BUILTIN_MEMVIEW_SET: u32 = 344;
pub const BUILTIN_MEMVIEW_SUB: u32 = 345;
pub const BUILTIN_MEMVIEW_AS_STRING: u32 = 346;
pub const BUILTIN_BYTES_VIEW: u32 = 347;
/// SIMD vector builtins (append-only). Vectors travel as Ref handles.
pub const BUILTIN_SIMD_INT32X4: u32 = 348;
pub const BUILTIN_SIMD_FLOAT32X4: u32 = 349;
pub const BUILTIN_SIMD_ADD_FLOAT32: u32 = 350;
pub const BUILTIN_SIMD_MUL_FLOAT32: u32 = 351;
pub const BUILTIN_SIMD_ADD_FLOAT32_CANONICAL: u32 = 352;
pub const BUILTIN_SIMD_SUB_FLOAT32_CANONICAL: u32 = 353;
pub const BUILTIN_SIMD_MUL_FLOAT32_CANONICAL: u32 = 354;
pub const BUILTIN_SIMD_DIV_FLOAT32_CANONICAL: u32 = 355;
pub const BUILTIN_SIMD_FLOAT32X4_TO_RAW_BITS: u32 = 356;
pub const BUILTIN_SIMD_FLOAT32X4_FROM_RAW_BITS: u32 = 357;
pub const BUILTIN_SIMD_PERMUTE_INT32: u32 = 358;
pub const BUILTIN_SIMD_PERMUTE_FLOAT32: u32 = 359;
pub const BUILTIN_SIMD_AND_INT32: u32 = 360;
pub const BUILTIN_SIMD_OR_INT32: u32 = 361;
pub const BUILTIN_SIMD_XOR_INT32: u32 = 362;
pub const BUILTIN_SIMD_NOT_INT32: u32 = 363;
pub const BUILTIN_SIMD_BITSELECT_INT32: u32 = 364;
pub const BUILTIN_SIMD_SHL_INT32: u32 = 365;
pub const BUILTIN_SIMD_SHR_LOGICAL_INT32: u32 = 366;
pub const BUILTIN_SIMD_SHR_ARITHMETIC_INT32: u32 = 367;
pub const BUILTIN_SIMD_LESS_FLOAT32: u32 = 368;
pub const BUILTIN_SIMD_SELECT_FLOAT32: u32 = 369;
pub const BUILTIN_SIMD_LESS_INT32: u32 = 370;
pub const BUILTIN_SIMD_SELECT_INT32: u32 = 371;
pub const BUILTIN_SIMD_MASK_BITS: u32 = 372;
pub const BUILTIN_SIMD_MIN_INT32: u32 = 373;
pub const BUILTIN_SIMD_MAX_INT32: u32 = 374;
pub const BUILTIN_SIMD_CLAMP_INT32: u32 = 375;
pub const BUILTIN_SIMD_SUM_WIDE_INT32: u32 = 376;
pub const BUILTIN_SIMD_SUM_FLOAT32: u32 = 377;
pub const BUILTIN_SIMD_MIN_FLOAT32: u32 = 378;
pub const BUILTIN_SIMD_MAX_FLOAT32: u32 = 379;
pub const BUILTIN_SIMD_LANE_FLOAT32: u32 = 380;
pub const BUILTIN_SIMD_ADD: u32 = 381;
pub const BUILTIN_SIMD_SUB: u32 = 382;
pub const BUILTIN_SIMD_MUL: u32 = 383;
pub const BUILTIN_SIMD_LANE: u32 = 384;
pub const BUILTIN_SIMD_SIZE_OF: u32 = 385;
pub const BUILTIN_SIMD_ALIGN_OF: u32 = 386;
pub const BUILTIN_SIMD_LOAD: u32 = 387;
pub const BUILTIN_SIMD_STORE: u32 = 388;
pub const BUILTIN_SIMD_LOAD_FLOAT32: u32 = 389;
pub const BUILTIN_SIMD_STORE_FLOAT32: u32 = 390;
pub const BUILTIN_SIMD_LOAD_FLOAT32_TAIL: u32 = 391;
pub const BUILTIN_SIMD_STORE_FLOAT32_TAIL: u32 = 392;
pub const BUILTIN_SIMD_LOAD_INT32_TAIL: u32 = 393;
pub const BUILTIN_SIMD_STORE_INT32_TAIL: u32 = 394;
pub const BUILTIN_SIMD_EQUALS: u32 = 395;
/// Assertions and host stdlib builtins (append-only).
pub const BUILTIN_ASSERT_BOOL: u32 = 396;
pub const BUILTIN_ASSERT_EQ_BOOL: u32 = 397;
pub const BUILTIN_ASSERT_EQ_I32: u32 = 398;
pub const BUILTIN_ASSERT_EQ_I64: u32 = 399;
pub const BUILTIN_ASSERT_EQ_F64: u32 = 400;
pub const BUILTIN_ASSERT_EQ_REF: u32 = 401;
pub const BUILTIN_ASSERT_NE_BOOL: u32 = 402;
pub const BUILTIN_ASSERT_NE_I32: u32 = 403;
pub const BUILTIN_ASSERT_NE_I64: u32 = 404;
pub const BUILTIN_ASSERT_NE_F64: u32 = 405;
pub const BUILTIN_ASSERT_NE_REF: u32 = 406;
pub const BUILTIN_IO_PRINT: u32 = 407;
pub const BUILTIN_IO_PRINTLN: u32 = 408;
pub const BUILTIN_IO_EPRINTLN: u32 = 409;
pub const BUILTIN_IO_FLUSH: u32 = 410;
pub const BUILTIN_REFLECT_IS_TYPE: u32 = 411;
pub const BUILTIN_MATH_RANDOM: u32 = 412;
pub const BUILTIN_TIME_NOW_MS: u32 = 413;
pub const BUILTIN_TIME_NOW_US: u32 = 414;
pub const BUILTIN_TIME_SLEEP_MS: u32 = 415;
pub const BUILTIN_THREAD_ID: u32 = 416;
pub const BUILTIN_THREAD_AVAILABLE_PARALLELISM: u32 = 417;
pub const BUILTIN_THREAD_YIELD_NOW: u32 = 418;
pub const BUILTIN_CRYPTO_HEX_ENCODE: u32 = 419;
pub const BUILTIN_CRYPTO_HEX_DECODE_BYTES: u32 = 420;
pub const BUILTIN_BYTES_TRY_GROW: u32 = 421;
pub const BUILTIN_BYTES_IS_VALID_UTF8: u32 = 422;
pub const BUILTIN_BYTES_SNAPSHOT_UTF8_WINDOW: u32 = 423;
pub const BUILTIN_BYTES_TRY_GET_OPTION: u32 = 424;
pub const BUILTIN_PARSE_I32: u32 = 425;
pub const BUILTIN_PARSE_I64: u32 = 426;
pub const BUILTIN_PARSE_F64: u32 = 427;
pub const BUILTIN_PANIC: u32 = 428;
/// Task / cancellation builtins (append-only).
pub const BUILTIN_TASK_AFTER_MS: u32 = 429;
pub const BUILTIN_TASK_DEADLINE_FAILURE_CODE: u32 = 430;
pub const BUILTIN_TASK_JOIN: u32 = 431;
pub const BUILTIN_TASK_CANCEL: u32 = 432;
pub const BUILTIN_TASK_IS_DONE: u32 = 433;
pub const BUILTIN_TASK_IS_CANCELLED: u32 = 434;
pub const BUILTIN_TASK_IS_COMPLETED: u32 = 435;
pub const BUILTIN_TASK_IS_FAILED: u32 = 436;
pub const BUILTIN_TASK_JOIN_RESULT: u32 = 437;
pub const BUILTIN_TASK_CANCEL_AND_JOIN: u32 = 438;
pub const BUILTIN_TASK_AWAIT_I32: u32 = 439;
pub const BUILTIN_TASK_AWAIT_I64: u32 = 440;
pub const BUILTIN_TASK_AWAIT_F64: u32 = 441;
pub const BUILTIN_TASK_AWAIT_REF: u32 = 442;
pub const BUILTIN_TASK_AWAIT_BOOL: u32 = 443;
pub const BUILTIN_CANCEL_TOKEN: u32 = 444;
pub const BUILTIN_CANCEL_CANCEL: u32 = 445;
pub const BUILTIN_CANCEL_IS_CANCELLED: u32 = 446;
pub const BUILTIN_CANCEL_THROW_IF_CANCELLED: u32 = 447;
pub const BUILTIN_TASK_JOIN_ALL: u32 = 448;
/// Dynamic reflection query builtins: first arg is the encoded row table.
pub const BUILTIN_REFLECT_KIND: u32 = 449;
pub const BUILTIN_REFLECT_FIELDS: u32 = 450;
pub const BUILTIN_REFLECT_ANNOTATIONS: u32 = 451;
pub const BUILTIN_REFLECT_HAS: u32 = 452;
pub const BUILTIN_REFLECT_GET: u32 = 453;
pub const BUILTIN_REFLECT_FIELD_TYPE: u32 = 454;
pub const BUILTIN_REFLECT_FIELD_ANNOTATIONS: u32 = 455;
pub const BUILTIN_REFLECT_FIELD_GET: u32 = 456;
pub const BUILTIN_REFLECT_NEW: u32 = 457;
pub const BUILTIN_REFLECT_FIELD_SET_I32: u32 = 458;
pub const BUILTIN_REFLECT_FIELD_SET_I64: u32 = 459;
pub const BUILTIN_REFLECT_FIELD_SET_F64: u32 = 460;
pub const BUILTIN_REFLECT_FIELD_SET_BOOL: u32 = 461;
pub const BUILTIN_REFLECT_FIELD_SET_REF: u32 = 462;
/// Host stdlib namespaces: crypto / compress / random / fs / os / uuid / runtime.
pub const BUILTIN_CRYPTO_SHA256: u32 = 463;
pub const BUILTIN_CRYPTO_SHA1: u32 = 464;
pub const BUILTIN_CRYPTO_SHA512: u32 = 465;
pub const BUILTIN_CRYPTO_SHA1_HEX: u32 = 466;
pub const BUILTIN_CRYPTO_SHA256_HEX: u32 = 467;
pub const BUILTIN_CRYPTO_HMAC_SHA256: u32 = 468;
pub const BUILTIN_CRYPTO_PBKDF2_SHA256: u32 = 469;
pub const BUILTIN_CRYPTO_BASE64_ENCODE: u32 = 470;
pub const BUILTIN_CRYPTO_BASE64_DECODE: u32 = 471;
pub const BUILTIN_CRYPTO_HEX_DECODE: u32 = 472;
pub const BUILTIN_COMPRESS_GZIP_BASE64: u32 = 473;
pub const BUILTIN_COMPRESS_GUNZIP_BASE64: u32 = 474;
pub const BUILTIN_COMPRESS_ZLIB_BASE64: u32 = 475;
pub const BUILTIN_COMPRESS_UNZLIB_BASE64: u32 = 476;
pub const BUILTIN_RANDOM_INT: u32 = 477;
pub const BUILTIN_RANDOM_FLOAT: u32 = 478;
pub const BUILTIN_FS_READ_TO_STRING: u32 = 479;
pub const BUILTIN_FS_WRITE_STRING: u32 = 480;
pub const BUILTIN_FS_EXISTS: u32 = 481;
pub const BUILTIN_FS_REMOVE: u32 = 482;
pub const BUILTIN_FS_CREATE_DIR_ALL: u32 = 483;
pub const BUILTIN_FS_LIST_DIR: u32 = 484;
pub const BUILTIN_FS_CWD: u32 = 485;
pub const BUILTIN_FS_CANONICALIZE: u32 = 486;
pub const BUILTIN_OS_GETENV: u32 = 487;
pub const BUILTIN_OS_ARGS: u32 = 488;
pub const BUILTIN_OS_PLATFORM: u32 = 489;
pub const BUILTIN_UUID_NEW: u32 = 490;
pub const BUILTIN_UUID_V7: u32 = 491;
pub const BUILTIN_RUNTIME_VERSION: u32 = 492;
/// Channel basics (append-only). Channels are host Obj values with a queue.
pub const BUILTIN_CHANNEL_CREATE: u32 = 493;
pub const BUILTIN_CHANNEL_UNLIMITED: u32 = 494;
pub const BUILTIN_CHANNEL_SEND_REF: u32 = 495;
pub const BUILTIN_CHANNEL_SEND_I32: u32 = 496;
pub const BUILTIN_CHANNEL_SEND_I64: u32 = 497;
pub const BUILTIN_CHANNEL_SEND_F64: u32 = 498;
pub const BUILTIN_CHANNEL_SEND_BOOL: u32 = 499;
pub const BUILTIN_CHANNEL_TRY_SEND_REF: u32 = 500;
pub const BUILTIN_CHANNEL_TRY_SEND_I32: u32 = 501;
pub const BUILTIN_CHANNEL_TRY_SEND_I64: u32 = 502;
pub const BUILTIN_CHANNEL_TRY_SEND_F64: u32 = 503;
pub const BUILTIN_CHANNEL_TRY_SEND_BOOL: u32 = 504;
pub const BUILTIN_CHANNEL_RECEIVE_REF: u32 = 505;
pub const BUILTIN_CHANNEL_RECEIVE_I32: u32 = 506;
pub const BUILTIN_CHANNEL_RECEIVE_I64: u32 = 507;
pub const BUILTIN_CHANNEL_RECEIVE_F64: u32 = 508;
pub const BUILTIN_CHANNEL_RECEIVE_BOOL: u32 = 509;
pub const BUILTIN_CHANNEL_CAPACITY: u32 = 510;
pub const BUILTIN_CHANNEL_CLOSED: u32 = 511;
pub const BUILTIN_CHANNEL_LENGTH: u32 = 512;
pub const BUILTIN_CHANNEL_CLOSE: u32 = 513;
pub const BUILTIN_CHANNEL_RECEIVE_OR_REF: u32 = 514;
pub const BUILTIN_CHANNEL_RECEIVE_OR_I32: u32 = 515;
pub const BUILTIN_CHANNEL_RECEIVE_OR_I64: u32 = 516;
pub const BUILTIN_CHANNEL_RECEIVE_OR_F64: u32 = 517;
pub const BUILTIN_CHANNEL_RECEIVE_OR_BOOL: u32 = 518;
pub const BUILTIN_CHANNEL_TRY_RECEIVE_OPTION_I64: u32 = 519;
pub const BUILTIN_CHANNEL_TRY_RECEIVE_OPTION_U64: u32 = 520;
/// Runtime introspection JSON and hex-in crypto aliases (append-only).
pub const BUILTIN_RUNTIME_PLATFORM: u32 = 521;
pub const BUILTIN_RUNTIME_CPU: u32 = 522;
pub const BUILTIN_RUNTIME_MEMORY: u32 = 523;
pub const BUILTIN_RUNTIME_DISKS: u32 = 524;
pub const BUILTIN_RUNTIME_GPUS: u32 = 525;
pub const BUILTIN_RUNTIME_INFO: u32 = 526;
pub const BUILTIN_CRYPTO_HMAC_SHA256_HEX: u32 = 527;
pub const BUILTIN_CRYPTO_PBKDF2_SHA256_HEX: u32 = 528;
pub const BUILTIN_CHANNEL_SELECT: u32 = 529;
/// Structured logging namespace (append-only).
pub const BUILTIN_LOG_CONFIGURE: u32 = 530;
pub const BUILTIN_LOG_SET_LEVEL: u32 = 531;
pub const BUILTIN_LOG_SET_FORMAT: u32 = 532;
pub const BUILTIN_LOG_SET_APPENDER: u32 = 533;
pub const BUILTIN_LOG_SET_LOGGER: u32 = 534;
pub const BUILTIN_LOG_SET_MAX_LINES: u32 = 535;
pub const BUILTIN_LOG_SET_CLOCK: u32 = 536;
pub const BUILTIN_LOG_LEVEL: u32 = 537;
pub const BUILTIN_LOG_FLUSH: u32 = 538;
pub const BUILTIN_LOG_INFO_FIELDS: u32 = 539;
pub const BUILTIN_LOG_EVENT: u32 = 540;
pub const BUILTIN_LOG_TRACE: u32 = 541;
pub const BUILTIN_LOG_DEBUG: u32 = 542;
pub const BUILTIN_LOG_INFO: u32 = 543;
pub const BUILTIN_LOG_WARN: u32 = 544;
pub const BUILTIN_LOG_ERROR: u32 = 545;
/// Generic `Sys.Sync*` call: arg 0 is the builtin name, remaining args are values.
pub const BUILTIN_SYS_SYNC_CALL: u32 = 546;
/// Generic `Sys.Os*` call: arg 0 is the builtin name, remaining args are values.
pub const BUILTIN_SYS_OS_CALL: u32 = 547;
/// Generic remaining `Sys.*` call: arg 0 is the builtin name, remaining args are values.
pub const BUILTIN_SYS_NATIVE_CALL: u32 = 548;
/// Handle-based IO builtins (append-only): line input and raw byte streams.
pub const BUILTIN_IO_READ_LINE: u32 = 549;
pub const BUILTIN_IO_READ_BYTES: u32 = 550;
pub const BUILTIN_IO_WRITE_BYTES: u32 = 551;
/// Ordered JSON object namespace (`Json.Order.*`, append-only).
pub const BUILTIN_JSON_ORDER_NEW: u32 = 552;
pub const BUILTIN_JSON_ORDER_PARSE: u32 = 553;
pub const BUILTIN_JSON_ORDER_SET: u32 = 554;
pub const BUILTIN_JSON_ORDER_GET: u32 = 555;
pub const BUILTIN_JSON_ORDER_HAS: u32 = 556;
pub const BUILTIN_JSON_ORDER_KEYS: u32 = 557;
pub const BUILTIN_JSON_ORDER_REMOVE: u32 = 558;
pub const BUILTIN_JSON_ORDER_STRINGIFY: u32 = 559;
pub const BUILTIN_JSON_ORDER_AS_I64: u32 = 560;
pub const BUILTIN_JSON_ORDER_AS_F64: u32 = 561;
pub const BUILTIN_JSON_ORDER_AS_BOOL: u32 = 562;
pub const BUILTIN_JSON_ORDER_AS_STRING: u32 = 563;
pub const BUILTIN_JSON_ORDER_SET_BOOL: u32 = 564;
pub const BUILTIN_REF_EQUALS: u32 = 565;
pub const BUILTIN_SEQ_INSERT_REF: u32 = 566;
pub const BUILTIN_SEQ_INSERT_I32: u32 = 567;
pub const BUILTIN_SEQ_INSERT_I64: u32 = 568;
pub const BUILTIN_SEQ_INSERT_F64: u32 = 569;
pub const BUILTIN_SEQ_INSERT_BOOL: u32 = 570;
pub const BUILTIN_CHANNEL_TRY_RECEIVE_ANY: u32 = 571;
pub const BUILTIN_ANY_AS_I64: u32 = 572;
pub const BUILTIN_OWNERSHIP_REF: u32 = 573;
pub const BUILTIN_OWNERSHIP_I32: u32 = 574;
pub const BUILTIN_OWNERSHIP_I64: u32 = 575;
pub const BUILTIN_OWNERSHIP_F64: u32 = 576;
pub const BUILTIN_MOCK_REF: u32 = 577;
pub const BUILTIN_MOCK_I64: u32 = 578;
/// 类型化宿主内建分发：参数 0 为操作名字符串，其余为操作数；
/// 各变体以固定返回寄存器类型让加载期类型格精确校验 Sys/Net/Http/WS 调用。
pub const BUILTIN_HOST_CALL_REF: u32 = 579;
pub const BUILTIN_HOST_CALL_STR: u32 = 580;
pub const BUILTIN_HOST_CALL_I32: u32 = 581;
pub const BUILTIN_HOST_CALL_I64: u32 = 582;
pub const BUILTIN_HOST_CALL_VOID: u32 = 583;
pub const BUILTIN_HOST_CALL_F64: u32 = 584;

const TYPED_ELEM_REGS: &[RegType] = &[
    RegType::Ref,
    RegType::I32,
    RegType::I64,
    RegType::F64,
    RegType::I64,
];

pub fn builtin_sig(id: u32) -> Option<BuiltinSig> {
    const R: RegType = RegType::Ref;
    const I32: RegType = RegType::I32;
    const I64: RegType = RegType::I64;
    const F64: RegType = RegType::F64;
    const R1: &[RegType] = &[R];
    const R2: &[RegType] = &[R, R];
    const R3: &[RegType] = &[R, R, R];
    const R_I32_I32: &[RegType] = &[R, I32, I32];
    const R_I32: &[RegType] = &[R, I32];
    const R0: &[RegType] = &[];
    let p = |kind: u32| -> Option<&'static [RegType]> {
        Some(match kind {
            0 => &[R, R],
            1 => &[R, I32],
            2 => &[R, I64],
            3 => &[R, F64],
            4 => &[R, R, R],
            5 => &[R, I32, R],
            6 => &[R, I32, I32],
            7 => &[R, I32, I64],
            8 => &[R, I32, F64],
            _ => return None,
        })
    };
    Some(match id {
        BUILTIN_STRING_LEN => BuiltinSig { params: R1, ret: I32 },
        BUILTIN_STRING_CONCAT => BuiltinSig { params: R2, ret: R },
        BUILTIN_STRING_CONTAINS => BuiltinSig { params: R2, ret: I64 },
        BUILTIN_STRING_EQUALS => BuiltinSig { params: R2, ret: I64 },
        BUILTIN_REFLECT_TYPE_OF => BuiltinSig { params: R1, ret: R },
        BUILTIN_MATH_ABS | BUILTIN_MATH_SQRT | BUILTIN_MATH_FLOOR | BUILTIN_MATH_CEIL
        | BUILTIN_MATH_ROUND | BUILTIN_MATH_SIN | BUILTIN_MATH_COS | BUILTIN_MATH_TAN
        | BUILTIN_MATH_LOG | BUILTIN_MATH_EXP => BuiltinSig { params: &[F64], ret: F64 },
        BUILTIN_MATH_ATAN2 | BUILTIN_MATH_POW | BUILTIN_MATH_MIN | BUILTIN_MATH_MAX => {
            BuiltinSig { params: &[F64, F64], ret: F64 }
        }
        BUILTIN_MATH_IABS => BuiltinSig { params: &[I64], ret: I64 },
        BUILTIN_MATH_IMIN | BUILTIN_MATH_IMAX => BuiltinSig { params: &[I64, I64], ret: I64 },
        BUILTIN_MATH_PI => BuiltinSig { params: R0, ret: F64 },
        BUILTIN_RECORD_GET_I32 => BuiltinSig { params: R_I32_I32, ret: I32 },
        BUILTIN_RECORD_GET_I64 => BuiltinSig { params: R_I32_I32, ret: I64 },
        BUILTIN_RECORD_GET_F64 => BuiltinSig { params: R_I32_I32, ret: F64 },
        BUILTIN_RECORD_GET_REF => BuiltinSig { params: R_I32_I32, ret: R },
        BUILTIN_RECORD_SET_I32 => BuiltinSig { params: &[R, I32, I32, I32], ret: I64 },
        BUILTIN_RECORD_SET_I64 => BuiltinSig { params: &[R, I32, I32, I64], ret: I64 },
        BUILTIN_RECORD_SET_F64 => BuiltinSig { params: &[R, I32, I32, F64], ret: I64 },
        BUILTIN_RECORD_SET_REF => BuiltinSig { params: &[R, I32, I32, R], ret: I64 },
        BUILTIN_F32_ADD | BUILTIN_F32_SUB | BUILTIN_F32_MUL | BUILTIN_F32_DIV => {
            BuiltinSig { params: &[F64, F64], ret: F64 }
        }
        BUILTIN_F32_FROM_SIGNED_I64 | BUILTIN_F32_FROM_UNSIGNED_U64 => {
            BuiltinSig { params: &[I64], ret: F64 }
        }
        BUILTIN_F32_FROM_F64 => BuiltinSig { params: &[F64], ret: F64 },
        BUILTIN_F32_FMA => BuiltinSig { params: &[F64, F64, F64], ret: F64 },
        BUILTIN_FLOAT64_TO_BITS => BuiltinSig { params: &[F64], ret: I64 },
        BUILTIN_FLOAT64_FROM_BITS => BuiltinSig { params: &[I64], ret: F64 },
        BUILTIN_FLOAT32_TO_BITS => BuiltinSig { params: &[F64], ret: I32 },
        BUILTIN_FLOAT32_FROM_BITS => BuiltinSig { params: &[I32], ret: F64 },
        BUILTIN_MEMVIEW_NEW => BuiltinSig { params: &[R, I64, I64], ret: R },
        BUILTIN_MEMVIEW_LEN => BuiltinSig { params: R1, ret: I32 },
        BUILTIN_MEMVIEW_GET => BuiltinSig { params: R_I32, ret: I32 },
        BUILTIN_MEMVIEW_SET => BuiltinSig { params: p(6)?, ret: I64 },
        BUILTIN_MEMVIEW_SUB => BuiltinSig { params: R_I32_I32, ret: R },
        BUILTIN_MEMVIEW_AS_STRING => BuiltinSig { params: R1, ret: R },
        BUILTIN_BYTES_VIEW => BuiltinSig { params: R1, ret: R },
        BUILTIN_SIMD_INT32X4 => BuiltinSig { params: &[I32, I32, I32, I32], ret: R },
        BUILTIN_SIMD_FLOAT32X4 => BuiltinSig { params: &[F64, F64, F64, F64], ret: R },
        BUILTIN_SIMD_ADD_FLOAT32 | BUILTIN_SIMD_MUL_FLOAT32
        | BUILTIN_SIMD_ADD_FLOAT32_CANONICAL | BUILTIN_SIMD_SUB_FLOAT32_CANONICAL
        | BUILTIN_SIMD_MUL_FLOAT32_CANONICAL | BUILTIN_SIMD_DIV_FLOAT32_CANONICAL
        | BUILTIN_SIMD_AND_INT32 | BUILTIN_SIMD_OR_INT32 | BUILTIN_SIMD_XOR_INT32
        | BUILTIN_SIMD_LESS_FLOAT32 | BUILTIN_SIMD_LESS_INT32
        | BUILTIN_SIMD_MIN_INT32 | BUILTIN_SIMD_MAX_INT32
        | BUILTIN_SIMD_ADD | BUILTIN_SIMD_SUB | BUILTIN_SIMD_MUL => {
            BuiltinSig { params: R2, ret: R }
        }
        BUILTIN_SIMD_FLOAT32X4_TO_RAW_BITS | BUILTIN_SIMD_FLOAT32X4_FROM_RAW_BITS
        | BUILTIN_SIMD_NOT_INT32 => BuiltinSig { params: R1, ret: R },
        BUILTIN_SIMD_BITSELECT_INT32 | BUILTIN_SIMD_SELECT_FLOAT32
        | BUILTIN_SIMD_SELECT_INT32 | BUILTIN_SIMD_CLAMP_INT32 => {
            BuiltinSig { params: R3, ret: R }
        }
        BUILTIN_SIMD_PERMUTE_INT32 | BUILTIN_SIMD_PERMUTE_FLOAT32
        | BUILTIN_SIMD_SHL_INT32 | BUILTIN_SIMD_SHR_LOGICAL_INT32
        | BUILTIN_SIMD_SHR_ARITHMETIC_INT32 => BuiltinSig { params: &[R, I64], ret: R },
        BUILTIN_SIMD_LANE_FLOAT32 => BuiltinSig { params: &[R, I64], ret: F64 },
        BUILTIN_SIMD_LANE => BuiltinSig { params: &[R, I64], ret: I32 },
        BUILTIN_SIMD_MASK_BITS | BUILTIN_SIMD_SIZE_OF | BUILTIN_SIMD_ALIGN_OF => {
            BuiltinSig { params: R1, ret: I32 }
        }
        BUILTIN_SIMD_SUM_WIDE_INT32 => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_SIMD_SUM_FLOAT32 | BUILTIN_SIMD_MIN_FLOAT32 | BUILTIN_SIMD_MAX_FLOAT32 => {
            BuiltinSig { params: R1, ret: F64 }
        }
        BUILTIN_SIMD_LOAD | BUILTIN_SIMD_LOAD_FLOAT32 => {
            BuiltinSig { params: R_I32, ret: R }
        }
        BUILTIN_SIMD_STORE | BUILTIN_SIMD_STORE_FLOAT32 => {
            BuiltinSig { params: p(5)?, ret: I64 }
        }
        BUILTIN_SIMD_LOAD_FLOAT32_TAIL | BUILTIN_SIMD_LOAD_INT32_TAIL => {
            BuiltinSig { params: R_I32_I32, ret: R }
        }
        BUILTIN_SIMD_STORE_FLOAT32_TAIL | BUILTIN_SIMD_STORE_INT32_TAIL => {
            BuiltinSig { params: &[R, I32, I32, R], ret: I64 }
        }
        BUILTIN_SIMD_EQUALS => BuiltinSig { params: R2, ret: I64 },
        BUILTIN_ASSERT_BOOL => BuiltinSig { params: &[I64], ret: I64 },
        BUILTIN_ASSERT_EQ_BOOL | BUILTIN_ASSERT_NE_BOOL => {
            BuiltinSig { params: &[I64, I64], ret: I64 }
        }
        BUILTIN_ASSERT_EQ_I32 | BUILTIN_ASSERT_NE_I32 => {
            BuiltinSig { params: &[I32, I32], ret: I64 }
        }
        BUILTIN_ASSERT_EQ_I64 | BUILTIN_ASSERT_NE_I64 => {
            BuiltinSig { params: &[I64, I64], ret: I64 }
        }
        BUILTIN_ASSERT_EQ_F64 | BUILTIN_ASSERT_NE_F64 => {
            BuiltinSig { params: &[F64, F64], ret: I64 }
        }
        BUILTIN_ASSERT_EQ_REF | BUILTIN_ASSERT_NE_REF => {
            BuiltinSig { params: R2, ret: I64 }
        }
        BUILTIN_IO_PRINT | BUILTIN_IO_PRINTLN | BUILTIN_IO_EPRINTLN => {
            BuiltinSig { params: R1, ret: I64 }
        }
        BUILTIN_IO_FLUSH | BUILTIN_THREAD_YIELD_NOW => BuiltinSig { params: R0, ret: I64 },
        BUILTIN_REFLECT_IS_TYPE => BuiltinSig { params: R2, ret: I64 },
        BUILTIN_MATH_RANDOM => BuiltinSig { params: R0, ret: F64 },
        BUILTIN_TIME_NOW_MS | BUILTIN_TIME_NOW_US | BUILTIN_THREAD_ID
        | BUILTIN_THREAD_AVAILABLE_PARALLELISM => BuiltinSig { params: R0, ret: I64 },
        BUILTIN_TIME_SLEEP_MS => BuiltinSig { params: &[I32], ret: I64 },
        BUILTIN_CRYPTO_HEX_ENCODE => BuiltinSig { params: R1, ret: R },
        BUILTIN_CRYPTO_HEX_DECODE_BYTES => BuiltinSig { params: R1, ret: R },
        BUILTIN_BYTES_TRY_GROW => BuiltinSig { params: &[R, I32], ret: I64 },
        BUILTIN_BYTES_IS_VALID_UTF8 => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_BYTES_SNAPSHOT_UTF8_WINDOW => BuiltinSig { params: &[R, I64, I64], ret: R },
        BUILTIN_BYTES_TRY_GET_OPTION => BuiltinSig { params: &[R, I64], ret: R },
        BUILTIN_PARSE_I32 => BuiltinSig { params: R1, ret: I32 },
        BUILTIN_PARSE_I64 => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_PARSE_F64 => BuiltinSig { params: R1, ret: F64 },
        BUILTIN_PANIC => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_TASK_AFTER_MS => BuiltinSig { params: &[I32], ret: R },
        BUILTIN_TASK_DEADLINE_FAILURE_CODE => BuiltinSig { params: R1, ret: I32 },
        BUILTIN_TASK_JOIN | BUILTIN_TASK_CANCEL | BUILTIN_TASK_IS_DONE
        | BUILTIN_TASK_IS_CANCELLED | BUILTIN_TASK_IS_COMPLETED
        | BUILTIN_TASK_IS_FAILED | BUILTIN_TASK_CANCEL_AND_JOIN => {
            BuiltinSig { params: R1, ret: I64 }
        }
        BUILTIN_TASK_JOIN_RESULT => BuiltinSig { params: &[R, I64], ret: R },
        BUILTIN_TASK_AWAIT_I32 => BuiltinSig { params: R1, ret: I32 },
        BUILTIN_TASK_AWAIT_I64 | BUILTIN_TASK_AWAIT_BOOL => {
            BuiltinSig { params: R1, ret: I64 }
        }
        BUILTIN_TASK_AWAIT_F64 => BuiltinSig { params: R1, ret: F64 },
        BUILTIN_TASK_AWAIT_REF => BuiltinSig { params: R1, ret: R },
        BUILTIN_CANCEL_TOKEN => BuiltinSig { params: R0, ret: R },
        BUILTIN_CANCEL_CANCEL | BUILTIN_CANCEL_IS_CANCELLED
        | BUILTIN_CANCEL_THROW_IF_CANCELLED => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_TASK_JOIN_ALL => BuiltinSig { params: R2, ret: R },
        BUILTIN_REFLECT_KIND | BUILTIN_REFLECT_FIELDS | BUILTIN_REFLECT_ANNOTATIONS => {
            BuiltinSig { params: R2, ret: R }
        }
        BUILTIN_REFLECT_HAS => BuiltinSig { params: R3, ret: I64 },
        BUILTIN_REFLECT_GET => BuiltinSig { params: &[R, R, R, R], ret: R },
        BUILTIN_REFLECT_FIELD_TYPE | BUILTIN_REFLECT_FIELD_ANNOTATIONS => {
            BuiltinSig { params: R3, ret: R }
        }
        BUILTIN_REFLECT_FIELD_GET => BuiltinSig { params: &[R, R, R, R, R], ret: R },
        BUILTIN_REFLECT_NEW => BuiltinSig { params: R2, ret: R },
        BUILTIN_REFLECT_FIELD_SET_I32 => BuiltinSig { params: &[R, R, I32], ret: I64 },
        BUILTIN_REFLECT_FIELD_SET_I64 => BuiltinSig { params: &[R, R, I64], ret: I64 },
        BUILTIN_REFLECT_FIELD_SET_F64 => BuiltinSig { params: &[R, R, F64], ret: I64 },
        BUILTIN_REFLECT_FIELD_SET_BOOL => BuiltinSig { params: &[R, R, I64], ret: I64 },
        BUILTIN_REFLECT_FIELD_SET_REF => BuiltinSig { params: R3, ret: I64 },
        BUILTIN_CRYPTO_SHA256 | BUILTIN_CRYPTO_SHA1 | BUILTIN_CRYPTO_SHA512
        | BUILTIN_CRYPTO_SHA1_HEX | BUILTIN_CRYPTO_SHA256_HEX
        | BUILTIN_CRYPTO_BASE64_ENCODE | BUILTIN_CRYPTO_BASE64_DECODE
        | BUILTIN_CRYPTO_HEX_DECODE | BUILTIN_COMPRESS_GZIP_BASE64
        | BUILTIN_COMPRESS_GUNZIP_BASE64 | BUILTIN_COMPRESS_ZLIB_BASE64
        | BUILTIN_COMPRESS_UNZLIB_BASE64 | BUILTIN_FS_READ_TO_STRING
        | BUILTIN_FS_CANONICALIZE | BUILTIN_OS_GETENV | BUILTIN_FS_LIST_DIR => {
            BuiltinSig { params: R1, ret: R }
        }
        BUILTIN_OS_PLATFORM | BUILTIN_UUID_NEW | BUILTIN_UUID_V7
        | BUILTIN_RUNTIME_VERSION | BUILTIN_FS_CWD | BUILTIN_OS_ARGS => {
            BuiltinSig { params: R0, ret: R }
        }
        BUILTIN_CRYPTO_HMAC_SHA256 => BuiltinSig { params: R2, ret: R },
        BUILTIN_CRYPTO_PBKDF2_SHA256 => BuiltinSig { params: &[R, R, I64], ret: R },
        BUILTIN_RANDOM_INT => BuiltinSig { params: &[I32, I32], ret: I32 },
        BUILTIN_RANDOM_FLOAT => BuiltinSig { params: R0, ret: F64 },
        BUILTIN_FS_WRITE_STRING => BuiltinSig { params: R2, ret: I64 },
        BUILTIN_FS_EXISTS | BUILTIN_FS_REMOVE | BUILTIN_FS_CREATE_DIR_ALL => {
            BuiltinSig { params: R1, ret: I64 }
        }
        BUILTIN_CHANNEL_CREATE => BuiltinSig { params: &[I32], ret: R },
        BUILTIN_CHANNEL_UNLIMITED => BuiltinSig { params: R0, ret: R },
        BUILTIN_CHANNEL_SEND_REF => BuiltinSig { params: R2, ret: I64 },
        BUILTIN_CHANNEL_SEND_I32 => BuiltinSig { params: &[R, I32], ret: I64 },
        BUILTIN_CHANNEL_SEND_I64 => BuiltinSig { params: &[R, I64], ret: I64 },
        BUILTIN_CHANNEL_SEND_F64 => BuiltinSig { params: &[R, F64], ret: I64 },
        BUILTIN_CHANNEL_SEND_BOOL => BuiltinSig { params: &[R, I64], ret: I64 },
        BUILTIN_CHANNEL_TRY_SEND_REF => BuiltinSig { params: R2, ret: I64 },
        BUILTIN_CHANNEL_TRY_SEND_I32 => BuiltinSig { params: &[R, I32], ret: I64 },
        BUILTIN_CHANNEL_TRY_SEND_I64 => BuiltinSig { params: &[R, I64], ret: I64 },
        BUILTIN_CHANNEL_TRY_SEND_F64 => BuiltinSig { params: &[R, F64], ret: I64 },
        BUILTIN_CHANNEL_TRY_SEND_BOOL => BuiltinSig { params: &[R, I64], ret: I64 },
        BUILTIN_CHANNEL_RECEIVE_REF => BuiltinSig { params: R1, ret: R },
        BUILTIN_CHANNEL_RECEIVE_I32 => BuiltinSig { params: R1, ret: I32 },
        BUILTIN_CHANNEL_RECEIVE_I64 => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_CHANNEL_RECEIVE_F64 => BuiltinSig { params: R1, ret: F64 },
        BUILTIN_CHANNEL_RECEIVE_BOOL => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_CHANNEL_CAPACITY | BUILTIN_CHANNEL_LENGTH => {
            BuiltinSig { params: R1, ret: I32 }
        }
        BUILTIN_CHANNEL_CLOSED | BUILTIN_CHANNEL_CLOSE => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_CHANNEL_RECEIVE_OR_REF => BuiltinSig { params: R2, ret: R },
        BUILTIN_CHANNEL_RECEIVE_OR_I32 => BuiltinSig { params: &[R, I32], ret: I32 },
        BUILTIN_CHANNEL_RECEIVE_OR_I64 => BuiltinSig { params: &[R, I64], ret: I64 },
        BUILTIN_CHANNEL_RECEIVE_OR_F64 => BuiltinSig { params: &[R, F64], ret: F64 },
        BUILTIN_CHANNEL_RECEIVE_OR_BOOL => BuiltinSig { params: &[R, I64], ret: I64 },
        BUILTIN_CHANNEL_TRY_RECEIVE_OPTION_I64
        | BUILTIN_CHANNEL_TRY_RECEIVE_OPTION_U64 => BuiltinSig { params: R1, ret: R },
        BUILTIN_CHANNEL_TRY_RECEIVE_ANY => BuiltinSig { params: R1, ret: R },
        BUILTIN_ANY_AS_I64 => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_OWNERSHIP_REF => BuiltinSig { params: &[], ret: R },
        BUILTIN_OWNERSHIP_I32 => BuiltinSig { params: &[], ret: I32 },
        BUILTIN_OWNERSHIP_I64 => BuiltinSig { params: &[], ret: I64 },
        BUILTIN_OWNERSHIP_F64 => BuiltinSig { params: &[], ret: F64 },
        BUILTIN_MOCK_REF => BuiltinSig { params: &[], ret: R },
        BUILTIN_MOCK_I64 => BuiltinSig { params: &[], ret: I64 },
        BUILTIN_HOST_CALL_REF | BUILTIN_HOST_CALL_STR => BuiltinSig { params: R0, ret: R },
        BUILTIN_HOST_CALL_I32 => BuiltinSig { params: R0, ret: I32 },
        BUILTIN_HOST_CALL_I64 | BUILTIN_HOST_CALL_VOID => BuiltinSig { params: R0, ret: I64 },
        BUILTIN_HOST_CALL_F64 => BuiltinSig { params: R0, ret: F64 },
        BUILTIN_RUNTIME_PLATFORM
        | BUILTIN_RUNTIME_CPU
        | BUILTIN_RUNTIME_MEMORY
        | BUILTIN_RUNTIME_DISKS
        | BUILTIN_RUNTIME_GPUS
        | BUILTIN_RUNTIME_INFO => BuiltinSig { params: R0, ret: R },
        BUILTIN_CRYPTO_HMAC_SHA256_HEX => BuiltinSig { params: R2, ret: R },
        BUILTIN_CRYPTO_PBKDF2_SHA256_HEX => BuiltinSig { params: &[R, R, I64], ret: R },
        BUILTIN_CHANNEL_SELECT => BuiltinSig { params: R2, ret: I32 },
        BUILTIN_LOG_CONFIGURE => BuiltinSig { params: &[R, R, I64, I64], ret: I64 },
        BUILTIN_LOG_SET_LEVEL
        | BUILTIN_LOG_SET_FORMAT
        | BUILTIN_LOG_SET_APPENDER
        | BUILTIN_LOG_SET_LOGGER => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_LOG_SET_MAX_LINES | BUILTIN_LOG_SET_CLOCK => {
            BuiltinSig { params: &[I64], ret: I64 }
        }
        BUILTIN_LOG_LEVEL => BuiltinSig { params: R0, ret: R },
        BUILTIN_LOG_FLUSH => BuiltinSig { params: R0, ret: I64 },
        BUILTIN_LOG_INFO_FIELDS => BuiltinSig { params: R2, ret: I64 },
        BUILTIN_LOG_EVENT => BuiltinSig { params: R3, ret: I64 },
        BUILTIN_LOG_TRACE | BUILTIN_LOG_DEBUG | BUILTIN_LOG_INFO | BUILTIN_LOG_WARN
        | BUILTIN_LOG_ERROR => BuiltinSig { params: R0, ret: I64 },
        BUILTIN_SYS_SYNC_CALL | BUILTIN_SYS_OS_CALL | BUILTIN_SYS_NATIVE_CALL => {
            BuiltinSig { params: R0, ret: R }
        }
        BUILTIN_IO_READ_LINE => BuiltinSig { params: R0, ret: R },
        BUILTIN_IO_READ_BYTES => BuiltinSig { params: &[R, I64], ret: R },
        BUILTIN_IO_WRITE_BYTES => BuiltinSig { params: R2, ret: I64 },
        BUILTIN_JSON_ORDER_NEW => BuiltinSig { params: R0, ret: R },
        BUILTIN_JSON_ORDER_PARSE => BuiltinSig { params: R1, ret: R },
        BUILTIN_JSON_ORDER_SET => BuiltinSig { params: R3, ret: I64 },
        BUILTIN_JSON_ORDER_GET => BuiltinSig { params: R2, ret: R },
        BUILTIN_JSON_ORDER_HAS => BuiltinSig { params: R2, ret: I64 },
        BUILTIN_JSON_ORDER_KEYS => BuiltinSig { params: R1, ret: R },
        BUILTIN_JSON_ORDER_REMOVE => BuiltinSig { params: R2, ret: I64 },
        BUILTIN_JSON_ORDER_STRINGIFY => BuiltinSig { params: R1, ret: R },
        BUILTIN_JSON_ORDER_AS_I64 => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_JSON_ORDER_AS_F64 => BuiltinSig { params: R1, ret: F64 },
        BUILTIN_JSON_ORDER_AS_BOOL => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_JSON_ORDER_AS_STRING => BuiltinSig { params: R1, ret: R },
        BUILTIN_JSON_ORDER_SET_BOOL => BuiltinSig { params: R3, ret: I64 },
        BUILTIN_STRING_STARTS_WITH => BuiltinSig { params: R2, ret: I64 },
        BUILTIN_STRING_ENDS_WITH => BuiltinSig { params: R2, ret: I64 },
        BUILTIN_STRING_SUBSTR => BuiltinSig { params: R_I32_I32, ret: R },
        BUILTIN_STRING_SPLIT => BuiltinSig { params: R2, ret: R },
        BUILTIN_STRING_TRIM => BuiltinSig { params: R1, ret: R },
        BUILTIN_STRING_TO_UPPER => BuiltinSig { params: R1, ret: R },
        BUILTIN_STRING_TO_LOWER => BuiltinSig { params: R1, ret: R },
        BUILTIN_STRING_TO_INT => BuiltinSig { params: R1, ret: I32 },
        BUILTIN_STRING_TO_I64 => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_STRING_TO_F64 => BuiltinSig { params: R1, ret: F64 },
        BUILTIN_STRING_REPLACE => BuiltinSig { params: R3, ret: R },
        BUILTIN_STRING_INDEX_OF => BuiltinSig { params: R2, ret: I32 },
        BUILTIN_STRING_AS_BYTES => BuiltinSig { params: R1, ret: R },
        BUILTIN_COLLECTION_LEN => BuiltinSig { params: R1, ret: I32 },
        BUILTIN_BYTES_LEN => BuiltinSig { params: R1, ret: I32 },
        BUILTIN_BYTES_AS_STRING => BuiltinSig { params: R1, ret: R },
        BUILTIN_BYTES_GET => BuiltinSig { params: R_I32, ret: I32 },
        BUILTIN_LIST_NEW | BUILTIN_MAP_NEW | BUILTIN_SET_NEW | BUILTIN_QUEUE_NEW
        | BUILTIN_ARRAY_NEW => BuiltinSig { params: R0, ret: R },
        BUILTIN_SEQ_PUSH_REF => BuiltinSig { params: p(0)?, ret: I64 },
        BUILTIN_SEQ_PUSH_I32 => BuiltinSig { params: p(1)?, ret: I64 },
        BUILTIN_SEQ_PUSH_I64 => BuiltinSig { params: p(2)?, ret: I64 },
        BUILTIN_SEQ_PUSH_F64 => BuiltinSig { params: p(3)?, ret: I64 },
        BUILTIN_SEQ_PUSH_BOOL => BuiltinSig { params: p(2)?, ret: I64 },
        BUILTIN_SEQ_POP_REF | BUILTIN_SEQ_GET_REF => {
            BuiltinSig { params: if id == BUILTIN_SEQ_POP_REF { R1 } else { R_I32 }, ret: R }
        }
        BUILTIN_SEQ_POP_I32 => BuiltinSig { params: R1, ret: I32 },
        BUILTIN_SEQ_POP_I64 => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_SEQ_POP_F64 => BuiltinSig { params: R1, ret: F64 },
        BUILTIN_SEQ_POP_BOOL => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_SEQ_GET_I32 => BuiltinSig { params: R_I32, ret: I32 },
        BUILTIN_SEQ_GET_I64 => BuiltinSig { params: R_I32, ret: I64 },
        BUILTIN_SEQ_GET_F64 => BuiltinSig { params: R_I32, ret: F64 },
        BUILTIN_SEQ_GET_BOOL => BuiltinSig { params: R_I32, ret: I64 },
        BUILTIN_SEQ_SET_REF => BuiltinSig { params: p(5)?, ret: I64 },
        BUILTIN_SEQ_SET_I32 => BuiltinSig { params: p(6)?, ret: I64 },
        BUILTIN_SEQ_SET_I64 => BuiltinSig { params: p(7)?, ret: I64 },
        BUILTIN_SEQ_SET_F64 => BuiltinSig { params: p(8)?, ret: I64 },
        BUILTIN_SEQ_SET_BOOL => BuiltinSig { params: p(7)?, ret: I64 },
        BUILTIN_REF_EQUALS => BuiltinSig { params: R2, ret: I64 },
        BUILTIN_SEQ_INSERT_REF => BuiltinSig { params: p(5)?, ret: I64 },
        BUILTIN_SEQ_INSERT_I32 => BuiltinSig { params: p(6)?, ret: I64 },
        BUILTIN_SEQ_INSERT_I64 => BuiltinSig { params: p(7)?, ret: I64 },
        BUILTIN_SEQ_INSERT_F64 => BuiltinSig { params: p(8)?, ret: I64 },
        BUILTIN_SEQ_INSERT_BOOL => BuiltinSig { params: p(7)?, ret: I64 },
        BUILTIN_SEQ_CONTAINS_REF | BUILTIN_SEQ_CONTAINS_I32 => {
            BuiltinSig { params: p(0)?, ret: I64 }
        }
        BUILTIN_SEQ_CONTAINS_I64 | BUILTIN_SEQ_CONTAINS_BOOL => {
            BuiltinSig { params: p(2)?, ret: I64 }
        }
        BUILTIN_SEQ_CONTAINS_F64 => BuiltinSig { params: p(3)?, ret: I64 },
        BUILTIN_COLLECTION_CLEAR => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_SEQ_JOIN_REF => BuiltinSig { params: R2, ret: R },
        BUILTIN_MAP_SET_REF => BuiltinSig { params: p(4)?, ret: I64 },
        BUILTIN_MAP_GET_REF | BUILTIN_MAP_HAS_REF | BUILTIN_MAP_REMOVE_REF => {
            BuiltinSig { params: R2, ret: if id == BUILTIN_MAP_HAS_REF { I64 } else { R } }
        }
        BUILTIN_MAP_GETOR_REF => BuiltinSig { params: p(4)?, ret: R },
        BUILTIN_SET_ADD_REF | BUILTIN_SET_HAS_REF | BUILTIN_SET_REMOVE_REF => {
            BuiltinSig { params: R2, ret: I64 }
        }
        BUILTIN_BYTES_NEW => BuiltinSig { params: &[I64], ret: R },
        BUILTIN_BYTES_FROM_STRING => BuiltinSig { params: R1, ret: R },
        BUILTIN_BYTES_SET => BuiltinSig { params: p(6)?, ret: I64 },
        BUILTIN_BYTES_SLICE => BuiltinSig { params: R_I32_I32, ret: R },
        BUILTIN_BYTES_CLEAR => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_MAP_KEYS_REF | BUILTIN_MAP_VALUES_REF | BUILTIN_SET_VALUES_REF => {
            BuiltinSig { params: R1, ret: R }
        }
        BUILTIN_SEQ_IS_EMPTY => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_I32_TO_STRING => BuiltinSig { params: &[I32], ret: R },
        BUILTIN_I64_TO_STRING => BuiltinSig { params: &[I64], ret: R },
        BUILTIN_U32_TO_STRING => BuiltinSig { params: &[I32], ret: R },
        BUILTIN_U64_TO_STRING => BuiltinSig { params: &[I64], ret: R },
        BUILTIN_F64_TO_STRING => BuiltinSig { params: &[F64], ret: R },
        BUILTIN_BOOL_TO_STRING => BuiltinSig { params: &[I64], ret: R },
        BUILTIN_REF_TO_STRING => BuiltinSig { params: R1, ret: R },
        id if (BUILTIN_MAP_SET_BASE..BUILTIN_TYPED_LIMIT).contains(&id) => {
            return typed_builtin_sig(id);
        }
        BUILTIN_JSON_PARSE | BUILTIN_JSON_STRINGIFY | BUILTIN_JSON_PRETTY
        | BUILTIN_JSON_AS_STRING | BUILTIN_JSON_TYPE | BUILTIN_JSON_KEYS
        | BUILTIN_YAML_PARSE | BUILTIN_YAML_STRINGIFY => {
            BuiltinSig { params: R1, ret: R }
        }
        BUILTIN_JSON_GET => BuiltinSig { params: R2, ret: R },
        BUILTIN_JSON_SET | BUILTIN_JSON_PUT => BuiltinSig { params: R3, ret: I64 },
        BUILTIN_JSON_REMOVE | BUILTIN_JSON_PUSH => BuiltinSig { params: R2, ret: I64 },
        BUILTIN_JSON_HAS => BuiltinSig { params: R2, ret: I64 },
        BUILTIN_JSON_AS_I64 => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_JSON_AS_F64 => BuiltinSig { params: R1, ret: F64 },
        BUILTIN_JSON_AS_BOOL => BuiltinSig { params: R1, ret: I64 },
        BUILTIN_JSON_LEN => BuiltinSig { params: R1, ret: I32 },
        BUILTIN_JSON_ARRAY | BUILTIN_JSON_OBJECT | BUILTIN_JSON_NULL => {
            BuiltinSig { params: R0, ret: R }
        }
        BUILTIN_JSON_FROM_STRING => BuiltinSig { params: R1, ret: R },
        BUILTIN_JSON_FROM_I64 => BuiltinSig { params: &[I64], ret: R },
        BUILTIN_JSON_FROM_F64 => BuiltinSig { params: &[F64], ret: R },
        BUILTIN_JSON_FROM_BOOL => BuiltinSig { params: &[I64], ret: R },
        id if (BUILTIN_LINQ_WHERE_BASE..BUILTIN_LINQ_LIMIT).contains(&id) => {
            let tag_ret = |tag: u32| -> Option<RegType> {
                Some(match tag {
                    0 => RegType::Ref,
                    1 => RegType::I32,
                    2 => RegType::I64,
                    3 => RegType::F64,
                    4 => RegType::I64,
                    _ => return None,
                })
            };
            if (BUILTIN_LINQ_WHERE_BASE..BUILTIN_LINQ_ANY_BASE).contains(&id) {
                BuiltinSig { params: R2, ret: R }
            } else if (BUILTIN_LINQ_ANY_BASE..BUILTIN_LINQ_COUNT_BASE).contains(&id) {
                BuiltinSig { params: R2, ret: I64 }
            } else if (BUILTIN_LINQ_COUNT_BASE..BUILTIN_LINQ_COUNT_PRED_BASE).contains(&id) {
                BuiltinSig { params: R1, ret: I32 }
            } else if (BUILTIN_LINQ_COUNT_PRED_BASE..BUILTIN_LINQ_FIRST_BASE).contains(&id) {
                BuiltinSig { params: R2, ret: I32 }
            } else if (BUILTIN_LINQ_FIRST_BASE..BUILTIN_LINQ_FIRST_PRED_BASE).contains(&id) {
                let tag = id - BUILTIN_LINQ_FIRST_BASE;
                BuiltinSig { params: R1, ret: tag_ret(tag)? }
            } else if (BUILTIN_LINQ_FIRST_PRED_BASE..BUILTIN_LINQ_MAP_BASE).contains(&id) {
                let tag = id - BUILTIN_LINQ_FIRST_PRED_BASE;
                BuiltinSig { params: R2, ret: tag_ret(tag)? }
            } else {
                let out_tag = (id - BUILTIN_LINQ_MAP_BASE) % 5;
                let _ = tag_ret(out_tag)?;
                BuiltinSig { params: R2, ret: R }
            }
        }
        _ => return None,
    })
}

fn typed_builtin_sig(id: u32) -> Option<BuiltinSig> {
    const R: RegType = RegType::Ref;
    const A: RegType = RegType::I32;
    const B: RegType = RegType::I64;
    const F: RegType = RegType::F64;
    const E: RegType = RegType::I64;
    const REGS: [RegType; 5] = [R, A, B, F, E];

    const P1: [&[RegType]; 5] = [&[R, R], &[R, A], &[R, B], &[R, F], &[R, E]];
    const P2: [[&[RegType]; 5]; 5] = [
        [&[R, R, R], &[R, R, A], &[R, R, B], &[R, R, F], &[R, R, E]],
        [&[R, A, R], &[R, A, A], &[R, A, B], &[R, A, F], &[R, A, E]],
        [&[R, B, R], &[R, B, A], &[R, B, B], &[R, B, F], &[R, B, E]],
        [&[R, F, R], &[R, F, A], &[R, F, B], &[R, F, F], &[R, F, E]],
        [&[R, E, R], &[R, E, A], &[R, E, B], &[R, E, F], &[R, E, E]],
    ];

    // Set operations: base + tag.
    for (base, _) in [
        (BUILTIN_SET_ADD_BASE, 0u8),
        (BUILTIN_SET_HAS_BASE, 1u8),
        (BUILTIN_SET_REMOVE_BASE, 2u8),
    ] {
        if id >= base && id < base + 5 {
            let tag = (id - base) as usize;
            let _ = REGS[tag];
            return Some(BuiltinSig { params: P1[tag], ret: RegType::I64 });
        }
    }
    // Map operations: base + key*5 + value.
    let maps = [
        (BUILTIN_MAP_SET_BASE, 0u8),
        (BUILTIN_MAP_GET_BASE, 1u8),
        (BUILTIN_MAP_GETOR_BASE, 2u8),
        (BUILTIN_MAP_HAS_BASE, 3u8),
        (BUILTIN_MAP_REMOVE_BASE, 4u8),
    ];
    for (base, kind) in maps {
        if id >= base && id < base + 25 {
            let combo = (id - base) as usize;
            let (k, v) = (combo / 5, combo % 5);
            let ret = match kind {
                0 | 3 => RegType::I64,
                _ => REGS[v],
            };
            let params = match kind {
                0 | 2 => P2[k][v],
                1 | 3 | 4 => P1[k],
                _ => return None,
            };
            return Some(BuiltinSig { params, ret });
        }
    }
    None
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
            64 => Op::NegF64,
            65 => Op::EqF64,
            66 => Op::NeF64,
            67 => Op::LtF64,
            68 => Op::LeF64,
            69 => Op::GtF64,
            70 => Op::GeF64,
            71 => Op::ConvertI32ToF64,
            72 => Op::ConvertI64ToF64,
            73 => Op::ConvertF64ToI32,
            74 => Op::ConvertF64ToI64,
            75 => Op::RemF64,
            76 => Op::ConvertU32ToF64,
            77 => Op::ConvertU64ToF64,
            78 => Op::ConvertF64ToU32,
            79 => Op::ConvertF64ToU64,
            80 => Op::LtU32,
            81 => Op::LeU32,
            82 => Op::GtU32,
            83 => Op::GeU32,
            84 => Op::LtU64,
            85 => Op::LeU64,
            86 => Op::GtU64,
            87 => Op::GeU64,
            88 => Op::DivU32,
            89 => Op::RemU32,
            90 => Op::DivU64,
            91 => Op::RemU64,
            92 => Op::CallBuiltin,
            93 => Op::CallVirtual,
            94 => Op::MakeFn,
            95 => Op::GetGlobalI32,
            96 => Op::GetGlobalI64,
            97 => Op::GetGlobalF64,
            98 => Op::GetGlobalRef,
            99 => Op::SetGlobalI32,
            100 => Op::SetGlobalI64,
            101 => Op::SetGlobalF64,
            102 => Op::SetGlobalRef,
            103 => Op::SumMake,
            104 => Op::SumVariant,
            105 => Op::SumPayload,
            106 => Op::SumEquals,
            107 => Op::TaskLaunch,
            108 => Op::Rethrow,
            109 => Op::FinallyEnd,
            110 => Op::TaskLaunchWith,
            _ => return None,
        })
    }

    fn is_terminator(self) -> bool {
        matches!(
            self,
            Op::Ret | Op::Jmp | Op::Throw | Op::Rethrow | Op::Halt | Op::FinallyEnd
        )
    }

    /// 可能跨宿主/运行时边界或抛出异常的指令，需要精确 safepoint 栈图。
    pub fn is_safepoint(self) -> bool {
        matches!(
            self,
            Op::CallNative
                | Op::CallVirtual
                | Op::CallIndirect
                | Op::CallBuiltin
                | Op::Throw
                | Op::Rethrow
                | Op::TaskLaunch
                | Op::TaskLaunchWith
        )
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
    /// 原始字节字面量（`b"..."`）；解释执行时由宿主分配 byte[] 句柄。
    Bytes(Vec<u8>),
}

impl PoolConst {
    fn reg_type(&self) -> RegType {
        match self {
            PoolConst::I64(_) => RegType::I64,
            PoolConst::F64(_) => RegType::F64,
            PoolConst::Str(_) | PoolConst::Bytes(_) => RegType::Ref,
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
    UnknownBuiltin { method: usize, pc: usize, id: u32 },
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
    FloatUnorderedComparison,
    Thrown(Value),
    Native(String),
    NoReturn,
    /// Host requested a cooperative reload at the next statement boundary.
    Reload,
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

    /// 分配字节串常量句柄（`b"..."` 字面量）。
    fn intern_bytes(&mut self, _value: &[u8]) -> Result<u64, VmError> {
        Err(VmError::Native(
            "byte constants are not supported by this WBC host".into(),
        ))
    }

    /// 宿主内置调用（字符串/集合/字节串等）。默认拒绝，生产宿主必须显式实现。
    fn call_builtin(&mut self, builtin: u32, _args: &[Value]) -> Result<Value, VmError> {
        Err(VmError::Native(format!(
            "WBC builtin {builtin} is not supported by this host"
        )))
    }

    /// 读取数组/列表元素快照并按 WBC 元素标签（0=Ref,1=I32,2=I64,3=F64,4=Bool）
    /// 转换，供解释器执行带回调的 Linq 内置。
    fn collection_snapshot(
        &mut self,
        _value: &Value,
        _tag: u32,
    ) -> Result<Vec<Value>, VmError> {
        Err(VmError::Native(
            "collection callbacks are not supported by this WBC host".into(),
        ))
    }

    /// 以模板集合（Array/List）的容器种类构造新集合，元素按元素标签转换。
    fn make_collection_like(
        &mut self,
        _template: &Value,
        _tag: u32,
        _items: Vec<Value>,
    ) -> Result<Value, VmError> {
        Err(VmError::Native(
            "collection callbacks are not supported by this WBC host".into(),
        ))
    }

    /// 按 receiver 的运行时类型解析虚方法/接口方法目标句柄。
    fn resolve_virtual(
        &mut self,
        _receiver: &Value,
        _method: MethodHandle,
    ) -> Result<MethodHandle, VmError> {
        Err(VmError::Native(format!(
            "virtual dispatch for method {} is not supported by this host",
            _method.0
        )))
    }

    /// 判断抛出值是否可被静态异常类型捕获（含子类/接口实现）。
    /// catch-all（`u32::MAX`）不经过此方法；默认拒绝 typed catch。
    fn exception_is_type(&mut self, _thrown: &Value, _catch_type: TypeHandle) -> bool {
        false
    }

    /// 读取全局变量槽位；未初始化时返回 `expected` 的零值。
    fn get_global(&mut self, slot: u32, expected: RegType) -> Result<Value, VmError> {
        Err(VmError::Native(format!(
            "WBC global slot {slot} ({expected:?}) is not supported by this host"
        )))
    }

    /// 写入全局变量槽位。
    fn set_global(&mut self, slot: u32, _value: Value) -> Result<(), VmError> {
        Err(VmError::Native(format!(
            "WBC global slot {slot} is not supported by this host"
        )))
    }

    /// Construct a checked inline sum (`Option`/`Result`) value and return a Ref handle.
    fn inline_sum_make(
        &mut self,
        _layout_code: u32,
        _variant_high: u32,
        _payload: Option<Value>,
    ) -> Result<Value, VmError> {
        Err(VmError::Native(
            "inline sum values are not supported by this WBC host".into(),
        ))
    }

    /// Return the inline sum's high tag bit (0=low variant, 1=high variant).
    fn inline_sum_variant(
        &mut self,
        _value: Value,
        _layout_code: u32,
    ) -> Result<u32, VmError> {
        Err(VmError::Native(
            "inline sum values are not supported by this WBC host".into(),
        ))
    }

    /// Extract a matched inline sum payload, normalized to its WBC register type.
    fn inline_sum_payload(
        &mut self,
        _value: Value,
        _layout_code: u32,
        _variant_high: u32,
    ) -> Result<Value, VmError> {
        Err(VmError::Native(
            "inline sum values are not supported by this WBC host".into(),
        ))
    }

    /// Structural equality of two checked inline sum values of the same layout.
    fn inline_sum_equals(
        &mut self,
        _left: Value,
        _right: Value,
        _layout_code: u32,
    ) -> Result<bool, VmError> {
        Err(VmError::Native(
            "inline sum values are not supported by this WBC host".into(),
        ))
    }

    /// Construct a read-only list of int32 values (Task.JoinAll result).
    fn make_i32_list(&mut self, _items: Vec<i32>) -> Result<Value, VmError> {
        Err(VmError::Native(
            "i32 list construction is not supported by this WBC host".into(),
        ))
    }

    /// Cooperative watch/hot-reload boundary. Hosts return `VmError::Reload`
    /// when a validated replacement image is queued.
    fn poll_reload(&mut self) -> Result<(), VmError> {
        Ok(())
    }

    /// Spawn a WBC task on a host-provided worker thread. Returning `None`
    /// keeps the interpreter's lazy inline task fallback.
    fn spawn_task(
        &mut self,
        _method: u64,
        _args: Vec<Value>,
        _token: Option<u64>,
        _unit: &CodeUnit,
        _method_codes: &HashMap<MethodHandle, u32>,
    ) -> Option<u64> {
        None
    }
}

/// 验证上下文：本单元被调方法、外部方法签名、字段静态类型。
pub struct VerifyContext<'a> {
    pub natives: &'a HashMap<MethodHandle, MethodSig>,
    pub fields: &'a HashMap<FieldHandle, RegType>,
}

fn sum_variant(layout: InlineSum, high: u8) -> Option<InlineVariant> {
    match high {
        0 => Some(layout.family().variants()[0]),
        1 => Some(layout.family().variants()[1]),
        _ => None,
    }
}

fn sum_payload_reg(layout: InlineSum, variant: InlineVariant) -> Option<RegType> {
    if layout == InlineSum::RcOptionI64 {
        return (variant == InlineVariant::Some).then_some(RegType::Ref);
    }
    let payload = layout.payload(variant)?;
    Some(match payload {
        SumPayload::Bool => RegType::I64,
        SumPayload::Signed(SumWidth::W8 | SumWidth::W16 | SumWidth::W32)
        | SumPayload::Unsigned(SumWidth::W8 | SumWidth::W16 | SumWidth::W32) => RegType::I32,
        SumPayload::Signed(SumWidth::W64) | SumPayload::Unsigned(SumWidth::W64) => RegType::I64,
        SumPayload::Float(_) => RegType::F64,
        SumPayload::OwnedStr | SumPayload::OwnedBytes => RegType::Ref,
    })
}

/// 验证整个方法单元。任何方法失败即整体拒绝。
pub fn verify_unit(methods: &[MethodCode], ctx: &VerifyContext) -> Result<(), BytecodeError> {
    if methods.len() > MAX_METHODS_PER_UNIT {
        return Err(BytecodeError::TooManyMethods(methods.len()));
    }
    for (index, method) in methods.iter().enumerate() {
        verify_method_types(methods, index, method, ctx)?;
    }
    Ok(())
}

pub fn verify_method_types(
    methods: &[MethodCode],
    method: usize,
    mc: &MethodCode,
    ctx: &VerifyContext,
) -> Result<Vec<Option<Vec<Option<RegType>>>>, BytecodeError> {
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
            Op::Const32 | Op::NewObj | Op::GetGlobalI32 | Op::GetGlobalI64
            | Op::GetGlobalF64 | Op::GetGlobalRef => reg(ins.a, pc)?,
            Op::MakeFn => reg(ins.a, pc)?,
            Op::TaskLaunch => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
                let start = ins.imm as usize;
                if start + ins.c as usize > regs {
                    return Err(BytecodeError::ArgWindowOutOfRange { method, pc });
                }
            }
            Op::SetGlobalI32 | Op::SetGlobalI64 | Op::SetGlobalF64 | Op::SetGlobalRef => {
                reg(ins.a, pc)?;
            }
            Op::AddI32 | Op::SubI32 | Op::MulI32 | Op::DivI32 | Op::ModI32
            | Op::DivU32 | Op::RemU32 => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
                reg(ins.c, pc)?;
            }
            Op::NegI32 | Op::WrapI32 | Op::TruncI64ToI32 | Op::WidenI32ToI64
            | Op::NegF64
            | Op::ConvertI32ToF64 | Op::ConvertI64ToF64
            | Op::ConvertF64ToI32 | Op::ConvertF64ToI64
            | Op::ConvertU32ToF64 | Op::ConvertU64ToF64
            | Op::ConvertF64ToU32 | Op::ConvertF64ToU64 => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
            }
            Op::IncI32 => reg(ins.a, pc)?,
            Op::AddI64 | Op::SubI64 | Op::MulI64 | Op::DivI64 | Op::ModI64
            | Op::DivU64 | Op::RemU64
            | Op::AndI64 | Op::OrI64
            | Op::AddF64 | Op::SubF64 | Op::MulF64 | Op::DivF64 | Op::RemF64
            | Op::EqF64 | Op::NeF64 | Op::LtF64 | Op::LeF64 | Op::GtF64 | Op::GeF64
            | Op::EqI64 | Op::NeI64 | Op::LtI64 | Op::LeI64 | Op::GtI64 | Op::GeI64
            | Op::EqI32 | Op::NeI32 | Op::LtI32 | Op::LeI32 | Op::GtI32 | Op::GeI32
            | Op::LtU32 | Op::LeU32 | Op::GtU32 | Op::GeU32
            | Op::LtU64 | Op::LeU64 | Op::GtU64 | Op::GeU64 => {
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
            Op::CallNative | Op::CallVirtual => {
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
            Op::CallBuiltin => {
                reg(ins.a, pc)?;
                check_arg_window(*ins, regs, method, pc)?;
                let sig = builtin_sig(ins.imm)
                    .ok_or(BytecodeError::UnknownBuiltin { method, pc, id: ins.imm })?;
                let variadic_log = (BUILTIN_LOG_TRACE..=BUILTIN_LOG_ERROR).contains(&ins.imm);
                let variadic_sys = ins.imm == BUILTIN_SYS_SYNC_CALL
                    || ins.imm == BUILTIN_SYS_OS_CALL
                    || ins.imm == BUILTIN_SYS_NATIVE_CALL
                    || (BUILTIN_OWNERSHIP_REF..=BUILTIN_HOST_CALL_F64).contains(&ins.imm);
                if variadic_log || variadic_sys {
                    if ins.c == 0 {
                        return Err(BytecodeError::UnknownBuiltin { method, pc, id: ins.imm });
                    }
                } else if sig.params.len() != ins.c as usize {
                    return Err(BytecodeError::UnknownBuiltin { method, pc, id: ins.imm });
                }
            }
            Op::SumMake => {
                reg(ins.a, pc)?;
                let layout = InlineSum::from_code(ins.imm)
                    .ok_or(BytecodeError::BadTag(ins.imm as u8))?;
                let variant = sum_variant(layout, ins.c)
                    .ok_or(BytecodeError::BadTag(ins.c))?;
                if sum_payload_reg(layout, variant).is_some() {
                    reg(ins.b, pc)?;
                }
            }
            Op::SumVariant => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
                if InlineSum::from_code(ins.imm).is_none() || ins.c > 1 {
                    return Err(BytecodeError::BadTag(ins.c));
                }
            }
            Op::SumPayload => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
                let layout = InlineSum::from_code(ins.imm)
                    .ok_or(BytecodeError::BadTag(ins.imm as u8))?;
                let variant = sum_variant(layout, ins.c)
                    .ok_or(BytecodeError::BadTag(ins.c))?;
                if sum_payload_reg(layout, variant).is_none() {
                    return Err(BytecodeError::BadTag(ins.c));
                }
            }
            Op::SumEquals => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
                reg(ins.c, pc)?;
                if InlineSum::from_code(ins.imm).is_none() {
                    return Err(BytecodeError::BadTag(ins.imm as u8));
                }
            }
            Op::Throw | Op::Rethrow => reg(ins.a, pc)?,
            Op::TaskLaunchWith => {
                reg(ins.a, pc)?;
                reg(ins.b, pc)?;
                let start = ins.imm as usize;
                if start + ins.c as usize > regs {
                    return Err(BytecodeError::ArgWindowOutOfRange { method, pc });
                }
            }
            Op::FinallyEnd | Op::Nop | Op::Halt => {}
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
            || (h.cleanup_pc != u32::MAX && h.cleanup_pc as usize >= n)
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
            Op::AddI32 | Op::SubI32 | Op::MulI32 | Op::DivI32 | Op::ModI32
            | Op::DivU32 | Op::RemU32 => {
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
            | Op::DivU64 | Op::RemU64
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
            Op::AddF64 | Op::SubF64 | Op::MulF64 | Op::DivF64 | Op::RemF64 => {
                read(&state, ins.b, RegType::F64, pc)?;
                read(&state, ins.c, RegType::F64, pc)?;
                write(&mut out, ins.a, RegType::F64);
            }
            Op::NegF64 => {
                read(&state, ins.b, RegType::F64, pc)?;
                write(&mut out, ins.a, RegType::F64);
            }
            Op::EqF64 | Op::NeF64 | Op::LtF64 | Op::LeF64 | Op::GtF64 | Op::GeF64 => {
                read(&state, ins.b, RegType::F64, pc)?;
                read(&state, ins.c, RegType::F64, pc)?;
                write(&mut out, ins.a, RegType::I64);
            }
            Op::ConvertI32ToF64 => {
                read(&state, ins.b, RegType::I32, pc)?;
                write(&mut out, ins.a, RegType::F64);
            }
            Op::ConvertI64ToF64 => {
                read(&state, ins.b, RegType::I64, pc)?;
                write(&mut out, ins.a, RegType::F64);
            }
            Op::ConvertF64ToI32 => {
                read(&state, ins.b, RegType::F64, pc)?;
                write(&mut out, ins.a, RegType::I32);
            }
            Op::ConvertF64ToI64 => {
                read(&state, ins.b, RegType::F64, pc)?;
                write(&mut out, ins.a, RegType::I64);
            }
            Op::ConvertU32ToF64 => {
                read(&state, ins.b, RegType::I32, pc)?;
                write(&mut out, ins.a, RegType::F64);
            }
            Op::ConvertU64ToF64 => {
                read(&state, ins.b, RegType::I64, pc)?;
                write(&mut out, ins.a, RegType::F64);
            }
            Op::ConvertF64ToU32 => {
                read(&state, ins.b, RegType::F64, pc)?;
                write(&mut out, ins.a, RegType::I32);
            }
            Op::ConvertF64ToU64 => {
                read(&state, ins.b, RegType::F64, pc)?;
                write(&mut out, ins.a, RegType::I64);
            }
            Op::LtU32 | Op::LeU32 | Op::GtU32 | Op::GeU32 => {
                read(&state, ins.b, RegType::I32, pc)?;
                read(&state, ins.c, RegType::I32, pc)?;
                write(&mut out, ins.a, RegType::I64);
            }
            Op::LtU64 | Op::LeU64 | Op::GtU64 | Op::GeU64 => {
                read(&state, ins.b, RegType::I64, pc)?;
                read(&state, ins.c, RegType::I64, pc)?;
                write(&mut out, ins.a, RegType::I64);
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
            Op::CallNative | Op::CallVirtual => {
                let sig = &ctx.natives[&MethodHandle(ins.imm)];
                check_arg_types(method, pc, &state, ins, &sig.params)?;
                if sig.ret != RegType::Void {
                    write(&mut out, ins.a, sig.ret);
                }
            }
            Op::CallBuiltin => {
                let sig = builtin_sig(ins.imm)
                    .ok_or(BytecodeError::UnknownBuiltin { method, pc, id: ins.imm })?;
                let variadic = (BUILTIN_LOG_TRACE..=BUILTIN_LOG_ERROR).contains(&ins.imm)
                    || ins.imm == BUILTIN_SYS_SYNC_CALL
                    || ins.imm == BUILTIN_SYS_OS_CALL
                    || ins.imm == BUILTIN_SYS_NATIVE_CALL
                    || (BUILTIN_OWNERSHIP_REF..=BUILTIN_HOST_CALL_F64).contains(&ins.imm);
                if variadic {
                    if ins.c == 0 {
                        return Err(BytecodeError::UnknownBuiltin { method, pc, id: ins.imm });
                    }
                    for r in ins.b..ins.b.saturating_add(ins.c) {
                        read_known(&state, r, pc)?;
                    }
                    let first = read_known(&state, ins.b, pc)?;
                    if first != RegType::Ref {
                        return Err(BytecodeError::TypeMismatch {
                            method,
                            pc,
                            expected: RegType::Ref,
                            found: first,
                        });
                    }
                } else {
                    check_arg_types(method, pc, &state, ins, sig.params)?;
                }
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
            Op::MakeFn => write(&mut out, ins.a, RegType::Ref),
            Op::TaskLaunch => {
                read(&state, ins.b, RegType::Ref, pc)?;
                let start = ins.imm as usize;
                for r in start..start + ins.c as usize {
                    if state.get(r).copied().flatten().is_none() {
                        return Err(BytecodeError::UninitializedRegister {
                            method,
                            pc,
                            reg: r as u8,
                        });
                    }
                }
                write(&mut out, ins.a, RegType::Ref);
            }
            Op::GetGlobalI32 => write(&mut out, ins.a, RegType::I32),
            Op::GetGlobalI64 => write(&mut out, ins.a, RegType::I64),
            Op::GetGlobalF64 => write(&mut out, ins.a, RegType::F64),
            Op::GetGlobalRef => write(&mut out, ins.a, RegType::Ref),
            Op::SetGlobalI32 => {
                read(&state, ins.a, RegType::I32, pc)?;
            }
            Op::SetGlobalI64 => {
                read(&state, ins.a, RegType::I64, pc)?;
            }
            Op::SetGlobalF64 => {
                read(&state, ins.a, RegType::F64, pc)?;
            }
            Op::SetGlobalRef => {
                read(&state, ins.a, RegType::Ref, pc)?;
            }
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
            Op::SumMake => {
                let layout = InlineSum::from_code(ins.imm)
                    .ok_or(BytecodeError::BadTag(ins.imm as u8))?;
                let variant = sum_variant(layout, ins.c)
                    .ok_or(BytecodeError::BadTag(ins.c))?;
                if let Some(expected) = sum_payload_reg(layout, variant) {
                    read(&state, ins.b, expected, pc)?;
                }
                write(&mut out, ins.a, RegType::Ref);
            }
            Op::SumVariant => {
                read(&state, ins.b, RegType::Ref, pc)?;
                write(&mut out, ins.a, RegType::I64);
            }
            Op::SumPayload => {
                let layout = InlineSum::from_code(ins.imm)
                    .ok_or(BytecodeError::BadTag(ins.imm as u8))?;
                let variant = sum_variant(layout, ins.c)
                    .ok_or(BytecodeError::BadTag(ins.c))?;
                let expected = sum_payload_reg(layout, variant)
                    .ok_or(BytecodeError::BadTag(ins.c))?;
                read(&state, ins.b, RegType::Ref, pc)?;
                write(&mut out, ins.a, expected);
            }
            Op::SumEquals => {
                read(&state, ins.b, RegType::Ref, pc)?;
                read(&state, ins.c, RegType::Ref, pc)?;
                write(&mut out, ins.a, RegType::I64);
            }
            Op::Throw | Op::Rethrow => {
                read_known(&state, ins.a, pc)?;
            }
            Op::FinallyEnd => {}
            Op::TaskLaunchWith => {
                read(&state, ins.b, RegType::Ref, pc)?;
                let start = ins.imm as usize;
                for r in start..start + ins.c as usize {
                    if state.get(r).copied().flatten().is_none() {
                        return Err(BytecodeError::UninitializedRegister {
                            method,
                            pc,
                            reg: r as u8,
                        });
                    }
                }
                write(&mut out, ins.a, RegType::Ref);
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
            Op::NegI64 | Op::NotI64 | Op::WrapI64 | Op::NegF64
            | Op::NegI32 | Op::WrapI32 | Op::TruncI64ToI32 | Op::WidenI32ToI64
            | Op::ConvertI32ToF64 | Op::ConvertI64ToF64
            | Op::ConvertF64ToI32 | Op::ConvertF64ToI64
            | Op::ConvertU32ToF64 | Op::ConvertU64ToF64
            | Op::ConvertF64ToU32 | Op::ConvertF64ToU64 => check(ins.b)?,
            Op::IncI64 | Op::IncI32 => check(ins.a)?,
            Op::AddI32 | Op::SubI32 | Op::MulI32 | Op::DivI32 | Op::ModI32
            | Op::DivU32 | Op::RemU32
            | Op::AddI64 | Op::SubI64 | Op::MulI64 | Op::DivI64 | Op::ModI64
            | Op::DivU64 | Op::RemU64
            | Op::AndI64 | Op::OrI64
            | Op::AddF64 | Op::SubF64 | Op::MulF64 | Op::DivF64 | Op::RemF64
            | Op::EqF64 | Op::NeF64 | Op::LtF64 | Op::LeF64 | Op::GtF64 | Op::GeF64
            | Op::EqI64 | Op::NeI64 | Op::LtI64 | Op::LeI64 | Op::GtI64 | Op::GeI64
            | Op::EqI32 | Op::NeI32 | Op::LtI32 | Op::LeI32 | Op::GtI32 | Op::GeI32
            | Op::LtU32 | Op::LeU32 | Op::GtU32 | Op::GeU32
            | Op::LtU64 | Op::LeU64 | Op::GtU64 | Op::GeU64 => {
                check(ins.b)?;
                check(ins.c)?;
            }
            Op::Jz | Op::Jnz => check(ins.a)?,
            Op::CallLocal | Op::CallNative | Op::CallBuiltin | Op::CallVirtual => {
                for r in ins.b as usize..ins.b as usize + ins.c as usize {
                    check(r as u8)?;
                }
            }
            Op::TaskLaunch => {
                check(ins.b)?;
                let start = ins.imm as usize;
                for r in start..start + ins.c as usize {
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
            Op::SetGlobalI32 | Op::SetGlobalI64 | Op::SetGlobalF64 | Op::SetGlobalRef => {
                check(ins.a)?
            }
            Op::SetField => {
                check(ins.a)?;
                check(ins.b)?;
            }
            Op::SumMake => {
                let layout = InlineSum::from_code(ins.imm)
                    .ok_or(BytecodeError::BadTag(ins.imm as u8))?;
                let variant = sum_variant(layout, ins.c)
                    .ok_or(BytecodeError::BadTag(ins.c))?;
                if sum_payload_reg(layout, variant).is_some() {
                    check(ins.b)?;
                }
            }
            Op::SumVariant | Op::SumPayload => check(ins.b)?,
            Op::SumEquals => {
                check(ins.b)?;
                check(ins.c)?;
            }
            Op::Throw | Op::Rethrow => check(ins.a)?,
            Op::TaskLaunchWith => {
                check(ins.b)?;
                let start = ins.imm as usize;
                for r in start..start + ins.c as usize {
                    check(r as u8)?;
                }
            }
            _ => {}
        }
    }
    Ok(in_types)
}

fn check_arg_window(ins: Instruction, regs: usize, method: usize, pc: usize) -> Result<(), BytecodeError> {
    let start = ins.b as usize;
    let end = start + ins.c as usize;
    if end > regs {
        return Err(BytecodeError::ArgWindowOutOfRange { method, pc });
    }
    Ok(())
}

fn builtin_any_arg(id: u32, index: usize) -> bool {
    match id {
        BUILTIN_JSON_ORDER_SET | BUILTIN_JSON_ORDER_SET_BOOL => index == 2,
        BUILTIN_JSON_ORDER_STRINGIFY
        | BUILTIN_JSON_ORDER_AS_I64
        | BUILTIN_JSON_ORDER_AS_F64
        | BUILTIN_JSON_ORDER_AS_BOOL
        | BUILTIN_JSON_ORDER_AS_STRING => index == 0,
        _ => false,
    }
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
            Some(found) if found != *expected && !builtin_any_arg(ins.imm, i) => {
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
        Op::Ret | Op::Throw | Op::Rethrow | Op::Halt | Op::FinallyEnd => vec![],
        Op::Jmp => vec![ins.imm as usize],
        Op::Jz | Op::Jnz => vec![pc + 1, ins.imm as usize],
        _ => vec![pc + 1],
    }
}

fn writes_reg(ins: Instruction) -> Option<u8> {
    match ins.op {
        Op::Mov | Op::Const32 | Op::Const64
        | Op::AddI32 | Op::SubI32 | Op::MulI32 | Op::DivI32 | Op::ModI32
        | Op::DivU32 | Op::RemU32
        | Op::NegI32 | Op::WrapI32 | Op::TruncI64ToI32 | Op::WidenI32ToI64
        | Op::AddI64 | Op::SubI64 | Op::MulI64 | Op::DivI64 | Op::ModI64
        | Op::DivU64 | Op::RemU64
        | Op::AndI64 | Op::OrI64 | Op::NegI64 | Op::NotI64 | Op::WrapI64
        | Op::AddF64 | Op::SubF64 | Op::MulF64 | Op::DivF64 | Op::RemF64 | Op::NegF64
        | Op::EqF64 | Op::NeF64 | Op::LtF64 | Op::LeF64 | Op::GtF64 | Op::GeF64
        | Op::ConvertI32ToF64 | Op::ConvertI64ToF64
        | Op::ConvertF64ToI32 | Op::ConvertF64ToI64
        | Op::ConvertU32ToF64 | Op::ConvertU64ToF64
        | Op::ConvertF64ToU32 | Op::ConvertF64ToU64
        | Op::EqI64 | Op::NeI64 | Op::LtI64 | Op::LeI64 | Op::GtI64 | Op::GeI64
        | Op::EqI32 | Op::NeI32 | Op::LtI32 | Op::LeI32 | Op::GtI32 | Op::GeI32
        | Op::LtU32 | Op::LeU32 | Op::GtU32 | Op::GeU32
        | Op::LtU64 | Op::LeU64 | Op::GtU64 | Op::GeU64
        | Op::NewObj | Op::MakeFn | Op::TaskLaunch | Op::TaskLaunchWith
        | Op::GetGlobalI32 | Op::GetGlobalI64 | Op::GetGlobalF64
        | Op::GetGlobalRef | Op::GetField | Op::IsNull
        | Op::CallLocal | Op::CallNative | Op::CallIndirect | Op::CallBuiltin | Op::CallVirtual
        | Op::XorI64 | Op::ShlI64 | Op::ShrSI64 | Op::ShrUI64
        | Op::XorI32 | Op::ShlI32 | Op::ShrSI32 | Op::ShrUI32
        | Op::EqRef | Op::NeRef
        | Op::SumMake | Op::SumVariant | Op::SumPayload | Op::SumEquals => Some(ins.a),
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
                    PoolConst::Bytes(v) => {
                        out.push(3);
                        out.extend_from_slice(&(v.len() as u32).to_le_bytes());
                        out.extend_from_slice(v);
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
                    3 => {
                        let len = r.u32()?;
                        if len as usize > MAX_STRING_CONST_BYTES {
                            return Err(UnitError::StringTooLarge(len));
                        }
                        let bytes = r.take(len as usize)?.to_vec();
                        PoolConst::Bytes(bytes)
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
    let method_codes = HashMap::new();
    run_with_methods(unit, entry, args, host, ctx, &method_codes)
}

/// 同 [`run`]，并携带 `MethodHandle -> code.method` 表以支持虚/接口方法分发到本单元字节码。
pub fn run_with_methods(
    unit: &CodeUnit,
    entry: usize,
    args: &[Value],
    host: &mut dyn VmHost,
    ctx: &VerifyContext,
    method_codes: &HashMap<MethodHandle, u32>,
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
    run_method(unit, entry, args, host, ctx, method_codes, &mut depth)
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

enum PendingUnwind {
    Catch(ExceptionHandler, Value),
    Propagate(Value),
}

fn dispatch_thrown(
    mc: &MethodCode,
    pc: usize,
    thrown: Value,
    host: &mut dyn VmHost,
    regs: &mut [Value],
    next_pc: &mut usize,
    pending: &mut Option<PendingUnwind>,
) -> bool {
    if let Some(handler) = find_exception_handler(mc, pc, &thrown, host) {
        if handler.cleanup_pc != u32::MAX {
            *pending = Some(PendingUnwind::Catch(handler, thrown));
            *next_pc = handler.cleanup_pc as usize;
        } else {
            regs[handler.exception_reg as usize] = thrown;
            *next_pc = handler.handler_pc as usize;
        }
        return true;
    }
    if let Some(handler) = mc.handlers.iter().find(|handler| {
        handler.cleanup_pc != u32::MAX
            && (handler.try_start as usize..handler.try_end as usize).contains(&pc)
    }) {
        *pending = Some(PendingUnwind::Propagate(thrown));
        *next_pc = handler.cleanup_pc as usize;
        return true;
    }
    false
}

fn linq_builtin_shape(id: u32) -> Option<(u8, u32, u32)> {
    let tag = |base: u32| Some((id.checked_sub(base)?, id.checked_sub(base)?));
    if (BUILTIN_LINQ_WHERE_BASE..BUILTIN_LINQ_ANY_BASE).contains(&id) {
        let (input, output) = tag(BUILTIN_LINQ_WHERE_BASE)?;
        Some((0, input, output))
    } else if (BUILTIN_LINQ_ANY_BASE..BUILTIN_LINQ_ALL_BASE).contains(&id) {
        let (input, _) = tag(BUILTIN_LINQ_ANY_BASE)?;
        Some((1, input, 0))
    } else if (BUILTIN_LINQ_ALL_BASE..BUILTIN_LINQ_COUNT_BASE).contains(&id) {
        let (input, _) = tag(BUILTIN_LINQ_ALL_BASE)?;
        Some((2, input, 0))
    } else if (BUILTIN_LINQ_COUNT_BASE..BUILTIN_LINQ_COUNT_PRED_BASE).contains(&id) {
        let (input, _) = tag(BUILTIN_LINQ_COUNT_BASE)?;
        Some((3, input, 0))
    } else if (BUILTIN_LINQ_COUNT_PRED_BASE..BUILTIN_LINQ_FIRST_BASE).contains(&id) {
        let (input, _) = tag(BUILTIN_LINQ_COUNT_PRED_BASE)?;
        Some((4, input, 0))
    } else if (BUILTIN_LINQ_FIRST_BASE..BUILTIN_LINQ_FIRST_PRED_BASE).contains(&id) {
        let (input, output) = tag(BUILTIN_LINQ_FIRST_BASE)?;
        Some((5, input, output))
    } else if (BUILTIN_LINQ_FIRST_PRED_BASE..BUILTIN_LINQ_MAP_BASE).contains(&id) {
        let (input, _) = tag(BUILTIN_LINQ_FIRST_PRED_BASE)?;
        Some((6, input, input))
    } else if (BUILTIN_LINQ_MAP_BASE..BUILTIN_LINQ_LIMIT).contains(&id) {
        let combo = id - BUILTIN_LINQ_MAP_BASE;
        Some((7, combo / 5, combo % 5))
    } else {
        None
    }
}

fn linq_callback(unit: &CodeUnit, callback: Value, item: Value, host: &mut dyn VmHost,
    ctx: &VerifyContext, method_codes: &HashMap<MethodHandle, u32>, depth: &mut usize,
) -> Result<Value, VmError> {
    let Value::Ref(raw) = callback else {
        return Err(VmError::TypeFault {
            expected: RegType::Ref,
            found: callback.reg_type(),
        });
    };
    if raw > u32::MAX as u64 {
        return Err(VmError::Native(format!(
            "WBC callback is not a function reference: {raw:#x}"
        )));
    }
    let handle = MethodHandle(raw as u32);
    if let Some(&local) = method_codes.get(&handle) {
        run_method(unit, local as usize, &[item], host, ctx, method_codes, depth)
    } else {
        host.call_native(handle, &[item])
    }
}

fn linq_truthy(value: Value) -> Result<bool, VmError> {
    match value {
        Value::Bool(v) => Ok(v),
        Value::I64(v) => Ok(v != 0),
        Value::I32(v) => Ok(v != 0),
        other => Err(VmError::TypeFault {
            expected: RegType::Bool,
            found: other.reg_type(),
        }),
    }
}

const WBC_TASK_HANDLE_TAG: u32 = 0xFFFF_FFFF;
const WBC_CANCEL_HANDLE_TAG: u32 = 0xFFFF_FFFE;
const WBC_TASK_HANDLE_BASE: u64 = (WBC_TASK_HANDLE_TAG as u64) << 32;
const WBC_CANCEL_HANDLE_BASE: u64 = (WBC_CANCEL_HANDLE_TAG as u64) << 32;
static WBC_TASK_NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WbcTaskState {
    Pending,
    Completed,
    Failed,
    Cancelled,
}

struct WbcTask {
    method: u64,
    args: Vec<Value>,
    token: Option<u64>,
    state: WbcTaskState,
    cancel_requested: bool,
    result: Option<Value>,
    thrown: Option<Value>,
    deadline_at: Option<std::time::Instant>,
    deadline_failure: i32,
    spawned: bool,
}

fn wbc_task_table() -> &'static Mutex<HashMap<u64, WbcTask>> {
    static TABLE: OnceLock<Mutex<HashMap<u64, WbcTask>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn wbc_task_condvar() -> &'static Condvar {
    static COND: OnceLock<Condvar> = OnceLock::new();
    COND.get_or_init(Condvar::new)
}

thread_local! {
    static WBC_CURRENT_TASK: Cell<Option<u64>> = const { Cell::new(None) };
}

/// True when the worker currently executing on this thread was cancelled.
pub(crate) fn wbc_current_task_cancelled() -> bool {
    WBC_CURRENT_TASK.with(|slot| {
        let Some(id) = slot.get() else { return false };
        let table = wbc_task_table().lock().expect("task table poisoned");
        let Some(task) = table.get(&id) else { return true };
        if task.cancel_requested || task.state == WbcTaskState::Cancelled {
            return true;
        }
        task.token.is_some_and(|handle| {
            let cancel_id = handle & 0xFFFF_FFFF;
            *wbc_cancel_table()
                .lock()
                .expect("cancel table poisoned")
                .get(&cancel_id)
                .unwrap_or(&true)
        })
    })
}

fn wbc_cancel_table() -> &'static Mutex<HashMap<u64, bool>> {
    static TABLE: OnceLock<Mutex<HashMap<u64, bool>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn create_wbc_task(function: u64, args: Vec<Value>, token: Option<u64>) -> u64 {
    let id = WBC_TASK_NEXT.fetch_add(1, Ordering::Relaxed);
    let handle = WBC_TASK_HANDLE_BASE | id;
    wbc_task_table().lock().expect("task table poisoned").insert(
        id,
        WbcTask {
            method: function,
            args,
            token,
            state: WbcTaskState::Pending,
            cancel_requested: false,
            result: None,
            thrown: None,
            deadline_at: None,
            deadline_failure: 0,
            spawned: false,
        },
    );
    handle
}

pub(crate) fn spawn_wbc_task_with<F>(
    method: u64,
    args: Vec<Value>,
    token: Option<u64>,
    runner: F,
) -> u64
where
    F: FnOnce() -> Result<Value, VmError> + Send + 'static,
{
    let id = WBC_TASK_NEXT.fetch_add(1, Ordering::Relaxed);
    let handle = WBC_TASK_HANDLE_BASE | id;
    wbc_task_table().lock().expect("task table poisoned").insert(
        id,
        WbcTask {
            method,
            args,
            token,
            state: WbcTaskState::Pending,
            cancel_requested: false,
            result: None,
            thrown: None,
            deadline_at: None,
            deadline_failure: 0,
            spawned: true,
        },
    );
    let spawned = std::thread::Builder::new()
        .name(format!("wang-wbc-task-{id}"))
        .spawn(move || {
            WBC_CURRENT_TASK.with(|slot| slot.set(Some(id)));
            let outcome = runner();
            let token_cancelled = {
                let table = wbc_task_table().lock().expect("task table poisoned");
                table.get(&id).and_then(|task| task.token).is_some_and(|handle| {
                    let cancel_id = handle & 0xFFFF_FFFF;
                    *wbc_cancel_table()
                        .lock()
                        .expect("cancel table poisoned")
                        .get(&cancel_id)
                        .unwrap_or(&true)
                })
            };
            let mut table = wbc_task_table().lock().expect("task table poisoned");
            if let Some(task) = table.get_mut(&id) {
                let cancelled = task.cancel_requested || token_cancelled;
                if cancelled {
                    task.state = WbcTaskState::Cancelled;
                } else {
                    match outcome {
                        Ok(value) => {
                            task.state = WbcTaskState::Completed;
                            task.result = Some(value);
                        }
                        Err(VmError::Thrown(value)) => {
                            task.state = WbcTaskState::Failed;
                            task.thrown = Some(value);
                        }
                        Err(_) => {
                            task.state = WbcTaskState::Failed;
                            task.thrown = Some(Value::I64(0));
                        }
                    }
                }
            }
            wbc_task_condvar().notify_all();
            WBC_CURRENT_TASK.with(|slot| slot.set(None));
        });
    if spawned.is_err() {
        let mut table = wbc_task_table().lock().expect("task table poisoned");
        if let Some(task) = table.get_mut(&id) {
            task.state = WbcTaskState::Failed;
            task.thrown = Some(Value::I64(0));
        }
        wbc_task_condvar().notify_all();
    }
    handle
}

fn create_wbc_after_ms_task(delay_ms: i64) -> u64 {
    let id = WBC_TASK_NEXT.fetch_add(1, Ordering::Relaxed);
    let handle = WBC_TASK_HANDLE_BASE | id;
    let (state, deadline_at, deadline_failure) = if (0..=60_000).contains(&delay_ms) {
        (
            WbcTaskState::Pending,
            Some(std::time::Instant::now() + std::time::Duration::from_millis(delay_ms as u64)),
            0,
        )
    } else {
        (WbcTaskState::Failed, None, 1)
    };
    wbc_task_table().lock().expect("task table poisoned").insert(
        id,
        WbcTask {
            method: u64::MAX,
            args: Vec::new(),
            token: None,
            state,
            cancel_requested: false,
            result: None,
            thrown: None,
            deadline_at,
            deadline_failure,
            spawned: false,
        },
    );
    handle
}

fn refresh_wbc_deadline(task: &mut WbcTask) {
    if task.state == WbcTaskState::Pending
        && task.deadline_at.is_some_and(|deadline| std::time::Instant::now() >= deadline)
    {
        task.state = WbcTaskState::Completed;
        task.result = Some(Value::I64(0));
    }
}

fn wbc_task_id(value: Value) -> Result<u64, VmError> {
    match value {
        Value::Ref(handle) if (handle >> 32) as u32 == WBC_TASK_HANDLE_TAG => {
            Ok(handle & 0xFFFF_FFFF)
        }
        _ => Err(VmError::Native("expected a Task receiver".into())),
    }
}

fn wbc_cancel_id(value: Value) -> Result<u64, VmError> {
    match value {
        Value::Ref(handle) if (handle >> 32) as u32 == WBC_CANCEL_HANDLE_TAG => {
            Ok(handle & 0xFFFF_FFFF)
        }
        _ => Err(VmError::Native("expected a CancellationToken receiver".into())),
    }
}

fn join_wbc_task(
    id: u64,
    unit: &CodeUnit,
    host: &mut dyn VmHost,
    ctx: &VerifyContext,
    method_codes: &HashMap<MethodHandle, u32>,
    depth: &mut usize,
) -> Result<(WbcTaskState, Option<Value>, Option<Value>), VmError> {
    let (method, worker_args, deadline_at) = {
        let mut guard = wbc_task_table().lock().expect("task table poisoned");
        loop {
            let Some(task) = guard.get_mut(&id) else {
                return Err(VmError::Native(format!("unknown task id {id}")));
            };
            refresh_wbc_deadline(task);
            if task.state != WbcTaskState::Pending {
                return Ok((task.state, task.result, task.thrown));
            }
            if task.spawned {
                let (next, _) = wbc_task_condvar()
                    .wait_timeout(guard, std::time::Duration::from_millis(10))
                    .expect("task table poisoned");
                guard = next;
                continue;
            }
            let token_cancelled = task.token.is_some_and(|handle| {
                let cancel_id = handle & 0xFFFF_FFFF;
                *wbc_cancel_table()
                    .lock()
                    .expect("cancel table poisoned")
                    .get(&cancel_id)
                    .unwrap_or(&true)
            });
            if task.cancel_requested || token_cancelled {
                task.state = WbcTaskState::Cancelled;
                return Ok((WbcTaskState::Cancelled, None, None));
            }
            break (task.method, task.args.clone(), task.deadline_at);
        }
    };
    let outcome = if method == u64::MAX {
        if let Some(deadline) = deadline_at {
            let now = std::time::Instant::now();
            if deadline > now {
                std::thread::sleep(deadline - now);
            }
        }
        Ok(Value::I64(0))
    } else {
        match method_codes.get(&MethodHandle(method as u32)) {
            Some(&local) => {
                run_method(unit, local as usize, &worker_args, host, ctx, method_codes, depth)
            }
            None => Err(VmError::Thrown(Value::I64(0))),
        }
    };
    let token_cancelled = {
        let table = wbc_task_table().lock().expect("task table poisoned");
        table.get(&id).and_then(|task| task.token).is_some_and(|handle| {
            let cancel_id = handle & 0xFFFF_FFFF;
            *wbc_cancel_table()
                .lock()
                .expect("cancel table poisoned")
                .get(&cancel_id)
                .unwrap_or(&true)
        })
    };
    let (state, result, thrown) = if token_cancelled {
        (WbcTaskState::Cancelled, None, None)
    } else {
        match outcome {
            Ok(value) => (WbcTaskState::Completed, Some(value), None),
            Err(VmError::Thrown(value)) => (WbcTaskState::Failed, None, Some(value)),
            Err(_) => (WbcTaskState::Failed, None, Some(Value::I64(0))),
        }
    };
    let mut table = wbc_task_table().lock().expect("task table poisoned");
    if let Some(task) = table.get_mut(&id) {
        task.state = state;
        task.result = result;
        task.thrown = thrown;
    }
    Ok((state, result, thrown))
}

fn coerce_task_result(value: Value, expected: RegType) -> Result<Value, VmError> {
    Ok(match (expected, value) {
        (RegType::I32, Value::I32(v)) => Value::I32(v),
        (RegType::I32, Value::I64(v)) => Value::I32(v as i32),
        (RegType::I64, Value::I64(v)) => Value::I64(v),
        (RegType::I64, Value::I32(v)) => Value::I64(i64::from(v)),
        (RegType::I64, Value::Bool(v)) => Value::I64(i64::from(v)),
        (RegType::Bool, Value::Bool(v)) => Value::Bool(v),
        (RegType::Bool, Value::I64(v)) => Value::Bool(v != 0),
        (RegType::Bool, Value::I32(v)) => Value::Bool(v != 0),
        (RegType::F64, Value::F64(v)) => Value::F64(v),
        (RegType::Ref, Value::Ref(v)) => Value::Ref(v),
        (RegType::Ref, Value::I64(v)) => Value::Ref(v as u64),
        (_, value) => value,
    })
}

fn run_wbc_task_builtin(
    unit: &CodeUnit,
    builtin: u32,
    args: &[Value],
    host: &mut dyn VmHost,
    ctx: &VerifyContext,
    method_codes: &HashMap<MethodHandle, u32>,
    depth: &mut usize,
) -> Result<Value, VmError> {
    let int_arg = |i: usize| -> Result<i64, VmError> {
        match args.get(i) {
            Some(Value::I32(v)) => Ok(i64::from(*v)),
            Some(Value::I64(v)) => Ok(*v),
            _ => Err(VmError::Native(format!(
                "WBC task builtin {builtin} arg {i}: expected integer"
            ))),
        }
    };
    let task_arg = |i: usize| -> Result<u64, VmError> {
        wbc_task_id(
            args.get(i)
                .copied()
                .ok_or_else(|| VmError::Native("missing Task argument".into()))?,
        )
    };
    match builtin {
        BUILTIN_TASK_AFTER_MS => Ok(Value::Ref(create_wbc_after_ms_task(int_arg(0)?))),
        BUILTIN_TASK_DEADLINE_FAILURE_CODE => {
            let id = task_arg(0)?;
            let table = wbc_task_table().lock().expect("task table poisoned");
            let code = table.get(&id).map_or(0, |task| task.deadline_failure);
            Ok(Value::I32(code))
        }
        BUILTIN_TASK_JOIN => {
            let id = task_arg(0)?;
            let (state, _, _) =
                join_wbc_task(id, unit, host, ctx, method_codes, depth)?;
            Ok(Value::I64(i64::from(state == WbcTaskState::Completed)))
        }
        BUILTIN_TASK_CANCEL => {
            let id = task_arg(0)?;
            let token = {
                let mut table = wbc_task_table().lock().expect("task table poisoned");
                let Some(task) = table.get_mut(&id) else {
                    return Err(VmError::Native(format!("unknown task id {id}")));
                };
                refresh_wbc_deadline(task);
                let accepted = task.state == WbcTaskState::Pending && !task.cancel_requested;
                if accepted {
                    task.cancel_requested = true;
                }
                (accepted, task.token)
            };
            if let Some(handle) = token.1 {
                let cancel_id = handle & 0xFFFF_FFFF;
                let mut cancels = wbc_cancel_table().lock().expect("cancel table poisoned");
                if let Some(flag) = cancels.get_mut(&cancel_id) {
                    *flag = true;
                }
            }
            Ok(Value::I64(i64::from(token.0)))
        }
        BUILTIN_TASK_IS_DONE => {
            let id = task_arg(0)?;
            let mut table = wbc_task_table().lock().expect("task table poisoned");
            let done = match table.get_mut(&id) {
                Some(task) => {
                    refresh_wbc_deadline(task);
                    task.state != WbcTaskState::Pending
                }
                None => true,
            };
            Ok(Value::I64(i64::from(done)))
        }
        BUILTIN_TASK_IS_CANCELLED => {
            let id = task_arg(0)?;
            let (cancelled, token) = {
                let mut table = wbc_task_table().lock().expect("task table poisoned");
                let cancelled = match table.get_mut(&id) {
                    Some(task) => {
                        refresh_wbc_deadline(task);
                        task.cancel_requested || task.state == WbcTaskState::Cancelled
                    }
                    None => true,
                };
                (cancelled, table.get(&id).and_then(|task| task.token))
            };
            let token_cancelled = token.is_some_and(|handle| {
                let cancel_id = handle & 0xFFFF_FFFF;
                *wbc_cancel_table()
                    .lock()
                    .expect("cancel table poisoned")
                    .get(&cancel_id)
                    .unwrap_or(&true)
            });
            Ok(Value::I64(i64::from(cancelled || token_cancelled)))
        }
        BUILTIN_TASK_IS_COMPLETED => {
            let id = task_arg(0)?;
            let mut table = wbc_task_table().lock().expect("task table poisoned");
            let done = table.get_mut(&id).is_some_and(|task| {
                refresh_wbc_deadline(task);
                task.state == WbcTaskState::Completed
            });
            Ok(Value::I64(i64::from(done)))
        }
        BUILTIN_TASK_IS_FAILED => {
            let id = task_arg(0)?;
            let table = wbc_task_table().lock().expect("task table poisoned");
            let failed = table
                .get(&id)
                .is_some_and(|task| task.state == WbcTaskState::Failed);
            Ok(Value::I64(i64::from(failed)))
        }
        BUILTIN_TASK_CANCEL_AND_JOIN => {
            let id = task_arg(0)?;
            let token = {
                let mut table = wbc_task_table().lock().expect("task table poisoned");
                let mut token = None;
                if let Some(task) = table.get_mut(&id) {
                    refresh_wbc_deadline(task);
                    if task.state == WbcTaskState::Pending {
                        task.cancel_requested = true;
                        token = task.token;
                    }
                }
                token
            };
            if let Some(handle) = token {
                let cancel_id = handle & 0xFFFF_FFFF;
                if let Some(flag) = wbc_cancel_table()
                    .lock()
                    .expect("cancel table poisoned")
                    .get_mut(&cancel_id)
                {
                    *flag = true;
                }
            }
            let (state, _, _) =
                join_wbc_task(id, unit, host, ctx, method_codes, depth)?;
            Ok(Value::I64(i64::from(state == WbcTaskState::Cancelled)))
        }
        BUILTIN_TASK_JOIN_RESULT => {
            let id = task_arg(0)?;
            let layout_code = int_arg(1)? as u32;
            let (state, result, thrown) =
                join_wbc_task(id, unit, host, ctx, method_codes, depth)?;
            let (variant_high, payload) = match state {
                WbcTaskState::Completed => (0u32, result.unwrap_or(Value::I64(0))),
                WbcTaskState::Failed => (
                    1u32,
                    match thrown {
                        Some(Value::I32(v)) => Value::I32(v),
                        Some(Value::I64(v)) => Value::I32(v as i32),
                        _ => Value::I32(0),
                    },
                ),
                _ => (1u32, Value::I32(0)),
            };
            host.inline_sum_make(layout_code, variant_high, Some(payload))
        }
        BUILTIN_TASK_AWAIT_I32
        | BUILTIN_TASK_AWAIT_I64
        | BUILTIN_TASK_AWAIT_F64
        | BUILTIN_TASK_AWAIT_REF
        | BUILTIN_TASK_AWAIT_BOOL => {
            let id = task_arg(0)?;
            let (state, result, thrown) =
                join_wbc_task(id, unit, host, ctx, method_codes, depth)?;
            match state {
                WbcTaskState::Completed => {
                    let expected = match builtin {
                        BUILTIN_TASK_AWAIT_I32 => RegType::I32,
                        BUILTIN_TASK_AWAIT_I64 => RegType::I64,
                        BUILTIN_TASK_AWAIT_F64 => RegType::F64,
                        BUILTIN_TASK_AWAIT_REF => RegType::Ref,
                        _ => RegType::Bool,
                    };
                    coerce_task_result(result.unwrap_or(Value::I64(0)), expected)
                }
                WbcTaskState::Failed => Err(VmError::Thrown(thrown.unwrap_or(Value::I64(0)))),
                WbcTaskState::Cancelled => Err(VmError::Native("task cancelled".into())),
                WbcTaskState::Pending => Err(VmError::Native("task did not complete".into())),
            }
        }
        BUILTIN_CANCEL_TOKEN => {
            let id = WBC_TASK_NEXT.fetch_add(1, Ordering::Relaxed);
            wbc_cancel_table()
                .lock()
                .expect("cancel table poisoned")
                .insert(id, false);
            Ok(Value::Ref(WBC_CANCEL_HANDLE_BASE | id))
        }
        BUILTIN_CANCEL_CANCEL => {
            let id = wbc_cancel_id(args.first().copied().unwrap_or(Value::Ref(0)))?;
            let mut table = wbc_cancel_table().lock().expect("cancel table poisoned");
            if let Some(flag) = table.get_mut(&id) {
                *flag = true;
            }
            Ok(Value::I64(0))
        }
        BUILTIN_CANCEL_IS_CANCELLED => {
            let id = wbc_cancel_id(args.first().copied().unwrap_or(Value::Ref(0)))?;
            let table = wbc_cancel_table().lock().expect("cancel table poisoned");
            Ok(Value::I64(i64::from(*table.get(&id).unwrap_or(&true))))
        }
        BUILTIN_CANCEL_THROW_IF_CANCELLED => {
            let id = wbc_cancel_id(args.first().copied().unwrap_or(Value::Ref(0)))?;
            let table = wbc_cancel_table().lock().expect("cancel table poisoned");
            if *table.get(&id).unwrap_or(&true) {
                return Err(VmError::Native("operation cancelled".into()));
            }
            Ok(Value::I64(0))
        }
        BUILTIN_TASK_JOIN_ALL => {
            let first = task_arg(0)?;
            let second = task_arg(1)?;
            let mut items = Vec::with_capacity(2);
            for id in [first, second] {
                let (state, result, _) =
                    join_wbc_task(id, unit, host, ctx, method_codes, depth)?;
                let value = if state == WbcTaskState::Completed {
                    match result {
                        Some(Value::I32(v)) => v,
                        Some(Value::I64(v)) => v as i32,
                        _ => 0,
                    }
                } else {
                    0
                };
                items.push(value);
            }
            host.make_i32_list(items)
        }
        _ => unreachable!(),
    }
}

fn run_builtin_with_callbacks(
    unit: &CodeUnit,
    builtin: u32,
    args: &[Value],
    host: &mut dyn VmHost,
    ctx: &VerifyContext,
    method_codes: &HashMap<MethodHandle, u32>,
    depth: &mut usize,
) -> Result<Value, VmError> {
    if (BUILTIN_TASK_AFTER_MS..=BUILTIN_TASK_JOIN_ALL).contains(&builtin) {
        return run_wbc_task_builtin(unit, builtin, args, host, ctx, method_codes, depth);
    }
    let Some((shape, input_tag, output_tag)) = linq_builtin_shape(builtin) else {
        return host.call_builtin(builtin, args);
    };
    let receiver = *args.first().ok_or_else(|| {
        VmError::Native(format!("WBC builtin {builtin}: missing receiver"))
    })?;
    if shape == 3 {
        let value = host.call_builtin(BUILTIN_COLLECTION_LEN, &[receiver])?;
        return match value {
            Value::I32(_) => Ok(value),
            _ => Err(VmError::Native(format!(
                "WBC builtin {builtin}: len returned non-i32"
            ))),
        };
    }
    let callback = if shape == 5 {
        None
    } else {
        Some(args.get(1).copied().ok_or_else(|| {
            VmError::Native(format!("WBC builtin {builtin}: missing callback"))
        })?)
    };
    match shape {
        0 => {
            let items = host.collection_snapshot(&receiver, input_tag)?;
            let mut out = Vec::new();
            for item in items {
                if linq_truthy(linq_callback(
                    unit, callback.unwrap(), item, host, ctx, method_codes, depth,
                )?)? {
                    out.push(item);
                }
            }
            host.make_collection_like(&receiver, output_tag, out)
        }
        1 => {
            let items = host.collection_snapshot(&receiver, input_tag)?;
            for item in items {
                if linq_truthy(linq_callback(
                    unit, callback.unwrap(), item, host, ctx, method_codes, depth,
                )?)? {
                    return Ok(Value::I64(1));
                }
            }
            Ok(Value::I64(0))
        }
        2 => {
            let items = host.collection_snapshot(&receiver, input_tag)?;
            for item in items {
                if !linq_truthy(linq_callback(
                    unit, callback.unwrap(), item, host, ctx, method_codes, depth,
                )?)? {
                    return Ok(Value::I64(0));
                }
            }
            Ok(Value::I64(1))
        }
        4 => {
            let items = host.collection_snapshot(&receiver, input_tag)?;
            let mut count = 0i32;
            for item in items {
                if linq_truthy(linq_callback(
                    unit, callback.unwrap(), item, host, ctx, method_codes, depth,
                )?)? {
                    count = count.wrapping_add(1);
                }
            }
            Ok(Value::I32(count))
        }
        5 | 6 => {
            let items = host.collection_snapshot(&receiver, input_tag)?;
            for item in items {
                let selected = if shape == 5 {
                    true
                } else {
                    linq_truthy(linq_callback(
                        unit, callback.unwrap(), item, host, ctx, method_codes, depth,
                    )?)?
                };
                if selected {
                    return Ok(item);
                }
            }
            Err(VmError::Native(format!(
                "WBC builtin {builtin}: first found no matching element"
            )))
        }
        7 => {
            let items = host.collection_snapshot(&receiver, input_tag)?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(linq_callback(
                    unit, callback.unwrap(), item, host, ctx, method_codes, depth,
                )?);
            }
            host.make_collection_like(&receiver, output_tag, out)
        }
        _ => unreachable!(),
    }
}

pub(crate) fn run_worker_method(
    unit: &CodeUnit,
    method_index: usize,
    args: &[Value],
    host: &mut dyn VmHost,
    ctx: &VerifyContext,
    method_codes: &HashMap<MethodHandle, u32>,
) -> Result<Value, VmError> {
    let mut depth = 0usize;
    run_method(unit, method_index, args, host, ctx, method_codes, &mut depth)
}

fn run_method(
    unit: &CodeUnit,
    method_index: usize,
    args: &[Value],
    host: &mut dyn VmHost,
    ctx: &VerifyContext,
    method_codes: &HashMap<MethodHandle, u32>,
    depth: &mut usize,
) -> Result<Value, VmError> {
    *depth += 1;
    if *depth > MAX_CALL_DEPTH {
        *depth -= 1;
        return Err(VmError::CallDepthExceeded);
    }
    let result = run_body(unit, method_index, args, host, ctx, method_codes, depth);
    *depth -= 1;
    result
}

fn run_body(
    unit: &CodeUnit,
    method_index: usize,
    args: &[Value],
    host: &mut dyn VmHost,
    ctx: &VerifyContext,
    method_codes: &HashMap<MethodHandle, u32>,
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
    let mut pending_unwind: Option<PendingUnwind> = None;
    while pc < mc.code.len() {
        let ins = mc.code[pc];
        let a = ins.a as usize;
        let b = ins.b as usize;
        let c = ins.c as usize;
        match ins.op {
            Op::Nop => host.poll_reload()?,
            Op::Mov => regs[a] = regs[b],
            Op::Const32 => regs[a] = Value::I32(ins.imm as i32),
            Op::Const64 => {
                regs[a] = match &mc.pool[ins.imm as usize] {
                    PoolConst::I64(v) => Value::I64(*v),
                    PoolConst::F64(v) => Value::F64(*v),
                    PoolConst::Str(v) => Value::Ref(host.intern_string(v)?),
                    PoolConst::Bytes(v) => Value::Ref(host.intern_bytes(v)?),
                };
            }
            Op::AddI32 | Op::SubI32 | Op::MulI32 | Op::DivI32 | Op::ModI32 => {
                let (x, y) = (expect_i32(regs[b])?, expect_i32(regs[c])?);
                let v = match ins.op {
                    Op::AddI32 => x.wrapping_add(y),
                    Op::SubI32 => x.wrapping_sub(y),
                    Op::MulI32 => x.wrapping_mul(y),
                    Op::ModI32 => {
                        if y == 0 {
                            return Err(VmError::DivideByZero);
                        }
                        x.wrapping_rem(y)
                    }
                    _ => {
                        if y == 0 {
                            return Err(VmError::DivideByZero);
                        }
                        x.wrapping_div(y)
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
                    Op::AddI64 => x.wrapping_add(y),
                    Op::SubI64 => x.wrapping_sub(y),
                    Op::MulI64 => x.wrapping_mul(y),
                    Op::AndI64 => x & y,
                    Op::OrI64 => x | y,
                    Op::ModI64 => {
                        if y == 0 {
                            return Err(VmError::DivideByZero);
                        }
                        x.wrapping_rem(y)
                    }
                    _ => {
                        if y == 0 {
                            return Err(VmError::DivideByZero);
                        }
                        x.wrapping_div(y)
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
            Op::AddF64 | Op::SubF64 | Op::MulF64 | Op::DivF64 | Op::RemF64 => {
                let (x, y) = (expect_f64(regs[b])?, expect_f64(regs[c])?);
                regs[a] = Value::F64(match ins.op {
                    Op::AddF64 => x + y,
                    Op::SubF64 => x - y,
                    Op::MulF64 => x * y,
                    Op::DivF64 => x / y,
                    Op::RemF64 => crate::ir::float_remainder(x, y),
                    _ => unreachable!(),
                });
            }
            Op::NegF64 => {
                let x = expect_f64(regs[b])?;
                regs[a] = Value::F64(-x);
            }
            Op::EqF64 | Op::NeF64 | Op::LtF64 | Op::LeF64 | Op::GtF64 | Op::GeF64 => {
                let (x, y) = (expect_f64(regs[b])?, expect_f64(regs[c])?);
                let relation = match ins.op {
                    Op::EqF64 => crate::ir::FloatRelation::Equal,
                    Op::NeF64 => crate::ir::FloatRelation::NotEqual,
                    Op::LtF64 => crate::ir::FloatRelation::Less,
                    Op::LeF64 => crate::ir::FloatRelation::LessEqual,
                    Op::GtF64 => crate::ir::FloatRelation::Greater,
                    Op::GeF64 => crate::ir::FloatRelation::GreaterEqual,
                    _ => unreachable!(),
                };
                let held = relation
                    .evaluate(x, y)
                    .map_err(|_| VmError::FloatUnorderedComparison)?;
                regs[a] = Value::I64(i64::from(held));
            }
            Op::ConvertI32ToF64 => {
                let x = expect_i32(regs[b])?;
                regs[a] = Value::F64(crate::ir::signed_integer_to_f64(i64::from(x)));
            }
            Op::ConvertI64ToF64 => {
                let x = expect_i64(regs[b])?;
                regs[a] = Value::F64(crate::ir::signed_integer_to_f64(x));
            }
            Op::ConvertF64ToI32 => {
                let x = expect_f64(regs[b])?;
                regs[a] = Value::I32(crate::ir::f64_to_signed_integer_carrier(x) as i32);
            }
            Op::ConvertF64ToI64 => {
                let x = expect_f64(regs[b])?;
                regs[a] = Value::I64(crate::ir::f64_to_signed_integer_carrier(x));
            }
            Op::ConvertU32ToF64 => {
                let x = expect_i32(regs[b])?;
                regs[a] = Value::F64(crate::ir::unsigned_integer_to_f64(x as u32 as u64));
            }
            Op::ConvertU64ToF64 => {
                let x = expect_i64(regs[b])?;
                regs[a] = Value::F64(crate::ir::unsigned_integer_to_f64(x as u64));
            }
            Op::ConvertF64ToU32 => {
                let x = expect_f64(regs[b])?;
                regs[a] = Value::I32(crate::ir::f64_to_unsigned_integer_carrier(x) as u32 as i32);
            }
            Op::ConvertF64ToU64 => {
                let x = expect_f64(regs[b])?;
                regs[a] = Value::I64(crate::ir::f64_to_unsigned_integer_carrier(x) as i64);
            }
            Op::LtU32 | Op::LeU32 | Op::GtU32 | Op::GeU32 => {
                let (x, y) = (expect_i32(regs[b])? as u32, expect_i32(regs[c])? as u32);
                let held = match ins.op {
                    Op::LtU32 => x < y,
                    Op::LeU32 => x <= y,
                    Op::GtU32 => x > y,
                    _ => x >= y,
                };
                regs[a] = Value::I64(i64::from(held));
            }
            Op::LtU64 | Op::LeU64 | Op::GtU64 | Op::GeU64 => {
                let (x, y) = (expect_i64(regs[b])? as u64, expect_i64(regs[c])? as u64);
                let held = match ins.op {
                    Op::LtU64 => x < y,
                    Op::LeU64 => x <= y,
                    Op::GtU64 => x > y,
                    _ => x >= y,
                };
                regs[a] = Value::I64(i64::from(held));
            }
            Op::DivU32 | Op::RemU32 => {
                let (x, y) = (expect_i32(regs[b])? as u32, expect_i32(regs[c])? as u32);
                if y == 0 {
                    return Err(VmError::DivideByZero);
                }
                let v = if ins.op == Op::DivU32 { x / y } else { x % y };
                regs[a] = Value::I32(v as i32);
            }
            Op::DivU64 | Op::RemU64 => {
                let (x, y) = (expect_i64(regs[b])? as u64, expect_i64(regs[c])? as u64);
                if y == 0 {
                    return Err(VmError::DivideByZero);
                }
                let v = if ins.op == Op::DivU64 { x / y } else { x % y };
                regs[a] = Value::I64(v as i64);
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
                match run_method(unit, callee, &call_args, host, ctx, method_codes, depth) {
                    Ok(value) => {
                        if unit.methods[callee].sig.ret != RegType::Void {
                            regs[a] = value;
                        }
                    }
                    Err(VmError::Thrown(thrown)) => {
                        if dispatch_thrown(
                            mc,
                            pc,
                            thrown,
                            host,
                            &mut regs,
                            &mut pc,
                            &mut pending_unwind,
                        ) {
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
            Op::CallVirtual => {
                let call_args = regs[b..b + c].to_vec();
                let receiver = call_args.first().copied().ok_or(VmError::TypeFault {
                    expected: RegType::Ref,
                    found: RegType::Void,
                })?;
                let target = host.resolve_virtual(&receiver, MethodHandle(ins.imm))?;
                if let Some(&local) = method_codes.get(&target) {
                    match run_method(unit, local as usize, &call_args, host, ctx, method_codes, depth) {
                        Ok(value) => {
                            if unit.methods[local as usize].sig.ret != RegType::Void {
                                regs[a] = value;
                            }
                        }
                        Err(VmError::Thrown(thrown)) => {
                            if dispatch_thrown(
                                mc,
                                pc,
                                thrown,
                                host,
                                &mut regs,
                                &mut pc,
                                &mut pending_unwind,
                            ) {
                                continue;
                            }
                            return Err(VmError::Thrown(thrown));
                        }
                        Err(error) => return Err(error),
                    }
                } else {
                    regs[a] = host.call_native(target, &call_args)?;
                }
            }
            Op::CallBuiltin => {
                let call_args = regs[b..b + c].to_vec();
                match run_builtin_with_callbacks(
                    unit,
                    ins.imm,
                    &call_args,
                    host,
                    ctx,
                    method_codes,
                    depth,
                ) {
                    Ok(value) => regs[a] = value,
                    Err(VmError::Thrown(thrown)) => {
                        if dispatch_thrown(
                            mc,
                            pc,
                            thrown,
                            host,
                            &mut regs,
                            &mut pc,
                            &mut pending_unwind,
                        ) {
                            continue;
                        }
                        return Err(VmError::Thrown(thrown));
                    }
                    Err(error) => return Err(error),
                }
            }
            Op::MakeFn => {
                regs[a] = Value::Ref(ins.imm as u64);
            }
            Op::TaskLaunch => {
                let function = expect_ref_opt(regs[b])?;
                let start = ins.imm as usize;
                let worker_args = regs[start..start + c].to_vec();
                let handle = host
                    .spawn_task(function, worker_args.clone(), None, unit, method_codes)
                    .unwrap_or_else(|| create_wbc_task(function, worker_args, None));
                regs[a] = Value::Ref(handle);
            }
            Op::TaskLaunchWith => {
                let function = expect_ref_opt(regs[b])?;
                let start = ins.imm as usize;
                let token = match regs[start] {
                    Value::Ref(handle) => Some(handle),
                    _ => None,
                };
                let worker_args = regs[start + 1..start + c].to_vec();
                let handle = host
                    .spawn_task(function, worker_args.clone(), token, unit, method_codes)
                    .unwrap_or_else(|| create_wbc_task(function, worker_args, token));
                regs[a] = Value::Ref(handle);
            }
            Op::GetGlobalI32 => {
                regs[a] = host.get_global(ins.imm, RegType::I32)?;
            }
            Op::GetGlobalI64 => {
                regs[a] = host.get_global(ins.imm, RegType::I64)?;
            }
            Op::GetGlobalF64 => {
                regs[a] = host.get_global(ins.imm, RegType::F64)?;
            }
            Op::GetGlobalRef => {
                regs[a] = host.get_global(ins.imm, RegType::Ref)?;
            }
            Op::SetGlobalI32 => host.set_global(ins.imm, regs[a])?,
            Op::SetGlobalI64 => host.set_global(ins.imm, regs[a])?,
            Op::SetGlobalF64 => host.set_global(ins.imm, regs[a])?,
            Op::SetGlobalRef => host.set_global(ins.imm, regs[a])?,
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
            Op::SumMake => {
                let layout = InlineSum::from_code(ins.imm)
                    .ok_or(BytecodeError::BadTag(ins.imm as u8))?;
                let variant = sum_variant(layout, ins.c)
                    .ok_or(BytecodeError::BadTag(ins.c))?;
                let payload = sum_payload_reg(layout, variant).map(|_| regs[b]);
                regs[a] = host.inline_sum_make(layout.code(), u32::from(ins.c), payload)?;
            }
            Op::SumVariant => {
                let found = host.inline_sum_variant(regs[b], ins.imm)?;
                regs[a] = Value::I64(i64::from(found == u32::from(ins.c)));
            }
            Op::SumPayload => {
                regs[a] = host.inline_sum_payload(regs[b], ins.imm, u32::from(ins.c))?;
            }
            Op::SumEquals => {
                let equal = host.inline_sum_equals(regs[b], regs[c], ins.imm)?;
                regs[a] = Value::I64(i64::from(equal));
            }
            Op::Throw | Op::Rethrow => {
                let thrown = regs[a];
                if dispatch_thrown(
                    mc,
                    pc,
                    thrown,
                    host,
                    &mut regs,
                    &mut pc,
                    &mut pending_unwind,
                ) {
                    continue;
                }
                return Err(VmError::Thrown(thrown));
            }
            Op::FinallyEnd => match pending_unwind.take() {
                None => {}
                Some(PendingUnwind::Catch(handler, thrown)) => {
                    regs[handler.exception_reg as usize] = thrown;
                    pc = handler.handler_pc as usize;
                    continue;
                }
                Some(PendingUnwind::Propagate(thrown)) => {
                    return Err(VmError::Thrown(thrown));
                }
            },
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
    fn finally_cleanup_runs_before_catch_and_rethrow_propagates() {
        let (natives, fields) = empty_ctx();
        let ctx = VerifyContext { natives: &natives, fields: &fields };

        let caught = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![], RegType::I32),
                num_regs: 3,
                pool: vec![],
                handlers: vec![ExceptionHandler {
                    catch_type: u32::MAX,
                    try_start: 2,
                    try_end: 3,
                    handler_pc: 5,
                    cleanup_pc: 3,
                    exception_reg: 1,
                }],
                code: vec![
                    Instruction::new(Op::Const32, 2, 0, 0, 0),
                    Instruction::new(Op::Const32, 0, 0, 0, 7),
                    Instruction::new(Op::Throw, 0, 0, 0, 0),
                    Instruction::new(Op::IncI32, 2, 0, 0, 0),
                    Instruction::new(Op::FinallyEnd, 0, 0, 0, 0),
                    Instruction::new(Op::Const32, 1, 0, 0, 41),
                    Instruction::new(Op::AddI32, 1, 1, 2, 0),
                    Instruction::new(Op::Ret, 1, 1, 0, 0),
                ],
            }],
        };
        let mut host = TypedExceptionHost { accept: false };
        assert_eq!(run(&caught, 0, &[], &mut host, &ctx).unwrap(), Value::I32(42));

        let propagated = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![], RegType::I32),
                num_regs: 3,
                pool: vec![],
                handlers: vec![ExceptionHandler {
                    catch_type: 7,
                    try_start: 2,
                    try_end: 3,
                    handler_pc: 5,
                    cleanup_pc: 3,
                    exception_reg: 1,
                }],
                code: vec![
                    Instruction::new(Op::Const32, 2, 0, 0, 0),
                    Instruction::new(Op::Const32, 0, 0, 0, 7),
                    Instruction::new(Op::Throw, 0, 0, 0, 0),
                    Instruction::new(Op::IncI32, 2, 0, 0, 0),
                    Instruction::new(Op::FinallyEnd, 0, 0, 0, 0),
                    Instruction::new(Op::Const32, 1, 0, 0, 99),
                    Instruction::new(Op::Ret, 1, 1, 0, 0),
                ],
            }],
        };
        let mut host = TypedExceptionHost { accept: false };
        assert!(matches!(
            run(&propagated, 0, &[], &mut host, &ctx),
            Err(VmError::Thrown(Value::I32(7)))
        ));

        let mut bad_cleanup = caught;
        bad_cleanup.methods[0].handlers[0].cleanup_pc = 99;
        assert!(matches!(
            verify_unit(&bad_cleanup.methods, &ctx).unwrap_err(),
            BytecodeError::HandlerOutOfRange { .. }
        ));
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