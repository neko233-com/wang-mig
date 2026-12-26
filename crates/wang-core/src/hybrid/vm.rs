//! wanglib/1 WBC 运行期模块：加载校验、导出分发、宿主适配与热更改绑。
//!
//! - [`LoadedLib`]：从 WANGWBC1 / `wanglib/1` 字节流加载并校验一个库（magic/版本/摘要/镜像/栈图），
//!   解析方法表与导出表，按导出名或方法句柄经 [`bytecode::run`] 执行 WBC。
//! - [`HybridRegistry`]：主 VM 侧的模块注册表。持有 [`MethodTable`]，首次加载 `bind`、
//!   重新加载 `rebind`（代际严格递增），旧代库归档保留，供在途帧退出前解析旧代码。
//! - [`HostHandleTable`]：跨边界引用句柄表。主 VM 的 Obj/Array/Map/Rc 等引用值以
//!   稳定 `u64` 句柄穿过边界；槽位复用时代际递增，旧句柄自动失效（ABA 防护），
//!   句柄表在热更 reload 期间不清空，旧句柄不悬垂。
//! - [`HybridHost`]：真实 [`VmHost`] 适配，操作主 VM 堆对象/字段表，Ref 返回值经句柄表
//!   映射回主 VM 引用；外部原生方法经闭包/钩子回跳。

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use crate::hybrid::abi::{
    AbiError, AbiScalar, AbiType, FieldHandle, ImageId, MethodHandle, MethodImpl, MethodKey,
    MethodTable, TypeHandle, WY_ABI_VERSION,
};
use crate::hybrid::bytecode::{
    BytecodeError, CodeUnit, MethodSig, RegType, Value as BcValue, VmError, VmHost, VerifyContext,
    BUILTIN_ARRAY_NEW, BUILTIN_BYTES_AS_STRING, BUILTIN_BYTES_GET, BUILTIN_BYTES_LEN,
    BUILTIN_COLLECTION_CLEAR, BUILTIN_COLLECTION_LEN, BUILTIN_LIST_NEW, BUILTIN_MAP_GET_REF,
    BUILTIN_MAP_GETOR_REF, BUILTIN_MAP_HAS_REF, BUILTIN_MAP_NEW, BUILTIN_MAP_REMOVE_REF,
    BUILTIN_MAP_SET_REF, BUILTIN_QUEUE_NEW, BUILTIN_SEQ_CONTAINS_BOOL, BUILTIN_SEQ_CONTAINS_F64,
    BUILTIN_SEQ_CONTAINS_I32, BUILTIN_SEQ_CONTAINS_I64, BUILTIN_SEQ_CONTAINS_REF,
    BUILTIN_SEQ_GET_BOOL, BUILTIN_SEQ_GET_F64, BUILTIN_SEQ_GET_I32, BUILTIN_SEQ_GET_I64,
    BUILTIN_SEQ_GET_REF, BUILTIN_SEQ_JOIN_REF, BUILTIN_SEQ_POP_BOOL, BUILTIN_SEQ_POP_F64,
    BUILTIN_SEQ_POP_I32, BUILTIN_SEQ_POP_I64, BUILTIN_SEQ_POP_REF, BUILTIN_SEQ_PUSH_BOOL,
    BUILTIN_SEQ_PUSH_F64, BUILTIN_SEQ_PUSH_I32, BUILTIN_SEQ_PUSH_I64, BUILTIN_SEQ_PUSH_REF,
    BUILTIN_SEQ_SET_BOOL, BUILTIN_SEQ_SET_F64, BUILTIN_SEQ_SET_I32, BUILTIN_SEQ_SET_I64,
    BUILTIN_SEQ_SET_REF, BUILTIN_SET_ADD_REF, BUILTIN_SET_HAS_REF, BUILTIN_SET_NEW,
    BUILTIN_SET_REMOVE_REF, BUILTIN_BYTES_NEW, BUILTIN_BYTES_FROM_STRING,
    BUILTIN_BYTES_SET, BUILTIN_BYTES_SLICE, BUILTIN_BYTES_CLEAR,
    BUILTIN_MAP_KEYS_REF, BUILTIN_MAP_VALUES_REF, BUILTIN_SET_VALUES_REF,
    BUILTIN_SEQ_IS_EMPTY, BUILTIN_STRING_AS_BYTES, BUILTIN_STRING_CONCAT,
    BUILTIN_STRING_CONTAINS, BUILTIN_STRING_ENDS_WITH, BUILTIN_STRING_INDEX_OF,
    BUILTIN_STRING_LEN, BUILTIN_STRING_REPLACE, BUILTIN_STRING_SPLIT,
    BUILTIN_STRING_STARTS_WITH, BUILTIN_STRING_SUBSTR, BUILTIN_STRING_TO_F64,
    BUILTIN_STRING_TO_I64, BUILTIN_STRING_TO_INT, BUILTIN_STRING_TO_LOWER,
    BUILTIN_STRING_TO_UPPER, BUILTIN_STRING_TRIM, BUILTIN_I32_TO_STRING,
    BUILTIN_I64_TO_STRING, BUILTIN_F64_TO_STRING, BUILTIN_BOOL_TO_STRING,
    BUILTIN_U32_TO_STRING, BUILTIN_U64_TO_STRING, BUILTIN_REF_TO_STRING,
    BUILTIN_MAP_SET_BASE, BUILTIN_MAP_GET_BASE, BUILTIN_MAP_GETOR_BASE,
    BUILTIN_MAP_HAS_BASE, BUILTIN_MAP_REMOVE_BASE, BUILTIN_SET_ADD_BASE,
    BUILTIN_SET_HAS_BASE, BUILTIN_SET_REMOVE_BASE,
    BUILTIN_JSON_PARSE, BUILTIN_JSON_STRINGIFY, BUILTIN_JSON_PRETTY,
    BUILTIN_JSON_GET, BUILTIN_JSON_SET, BUILTIN_JSON_REMOVE, BUILTIN_JSON_HAS,
    BUILTIN_JSON_AS_STRING, BUILTIN_JSON_AS_I64, BUILTIN_JSON_AS_F64,
    BUILTIN_JSON_AS_BOOL, BUILTIN_JSON_TYPE, BUILTIN_JSON_LEN, BUILTIN_JSON_KEYS,
    BUILTIN_JSON_ARRAY, BUILTIN_JSON_OBJECT, BUILTIN_JSON_NULL,
    BUILTIN_JSON_FROM_STRING, BUILTIN_JSON_FROM_I64, BUILTIN_JSON_FROM_F64,
    BUILTIN_JSON_FROM_BOOL, BUILTIN_JSON_PUSH, BUILTIN_JSON_PUT,
    BUILTIN_YAML_PARSE, BUILTIN_YAML_STRINGIFY, BUILTIN_STRING_EQUALS,
    BUILTIN_REF_EQUALS, BUILTIN_SEQ_INSERT_REF, BUILTIN_SEQ_INSERT_I32,
    BUILTIN_SEQ_INSERT_I64, BUILTIN_SEQ_INSERT_F64, BUILTIN_SEQ_INSERT_BOOL,
    BUILTIN_REFLECT_TYPE_OF, BUILTIN_MATH_ABS, BUILTIN_MATH_SQRT, BUILTIN_MATH_FLOOR,
    BUILTIN_MATH_CEIL, BUILTIN_MATH_ROUND, BUILTIN_MATH_SIN, BUILTIN_MATH_COS,
    BUILTIN_MATH_TAN, BUILTIN_MATH_LOG, BUILTIN_MATH_EXP, BUILTIN_MATH_ATAN2,
    BUILTIN_MATH_POW, BUILTIN_MATH_MIN, BUILTIN_MATH_MAX, BUILTIN_MATH_IABS,
    BUILTIN_MATH_IMIN, BUILTIN_MATH_IMAX, BUILTIN_MATH_PI,
    BUILTIN_RECORD_GET_I32, BUILTIN_RECORD_GET_I64, BUILTIN_RECORD_GET_F64,
    BUILTIN_RECORD_GET_REF, BUILTIN_RECORD_SET_I32, BUILTIN_RECORD_SET_I64,
    BUILTIN_RECORD_SET_F64, BUILTIN_RECORD_SET_REF, BUILTIN_F32_ADD, BUILTIN_F32_SUB,
    BUILTIN_F32_MUL, BUILTIN_F32_DIV, BUILTIN_F32_FROM_SIGNED_I64,
    BUILTIN_F32_FROM_UNSIGNED_U64, BUILTIN_F32_FROM_F64, BUILTIN_F32_FMA,
    BUILTIN_FLOAT64_TO_BITS, BUILTIN_FLOAT64_FROM_BITS, BUILTIN_FLOAT32_TO_BITS,
    BUILTIN_FLOAT32_FROM_BITS, BUILTIN_MEMVIEW_NEW, BUILTIN_MEMVIEW_LEN,
    BUILTIN_MEMVIEW_GET, BUILTIN_MEMVIEW_SET, BUILTIN_MEMVIEW_SUB,
    BUILTIN_MEMVIEW_AS_STRING, BUILTIN_BYTES_VIEW,
    BUILTIN_SIMD_INT32X4, BUILTIN_SIMD_FLOAT32X4, BUILTIN_SIMD_ADD_FLOAT32,
    BUILTIN_SIMD_MUL_FLOAT32, BUILTIN_SIMD_ADD_FLOAT32_CANONICAL,
    BUILTIN_SIMD_SUB_FLOAT32_CANONICAL, BUILTIN_SIMD_MUL_FLOAT32_CANONICAL,
    BUILTIN_SIMD_DIV_FLOAT32_CANONICAL, BUILTIN_SIMD_FLOAT32X4_TO_RAW_BITS,
    BUILTIN_SIMD_FLOAT32X4_FROM_RAW_BITS, BUILTIN_SIMD_PERMUTE_INT32,
    BUILTIN_SIMD_PERMUTE_FLOAT32, BUILTIN_SIMD_AND_INT32, BUILTIN_SIMD_OR_INT32,
    BUILTIN_SIMD_XOR_INT32, BUILTIN_SIMD_NOT_INT32, BUILTIN_SIMD_BITSELECT_INT32,
    BUILTIN_SIMD_SHL_INT32, BUILTIN_SIMD_SHR_LOGICAL_INT32,
    BUILTIN_SIMD_SHR_ARITHMETIC_INT32, BUILTIN_SIMD_LESS_FLOAT32,
    BUILTIN_SIMD_SELECT_FLOAT32, BUILTIN_SIMD_LESS_INT32, BUILTIN_SIMD_SELECT_INT32,
    BUILTIN_SIMD_MASK_BITS, BUILTIN_SIMD_MIN_INT32, BUILTIN_SIMD_MAX_INT32,
    BUILTIN_SIMD_CLAMP_INT32, BUILTIN_SIMD_SUM_WIDE_INT32, BUILTIN_SIMD_SUM_FLOAT32,
    BUILTIN_SIMD_MIN_FLOAT32, BUILTIN_SIMD_MAX_FLOAT32, BUILTIN_SIMD_LANE_FLOAT32,
    BUILTIN_SIMD_ADD, BUILTIN_SIMD_SUB, BUILTIN_SIMD_MUL, BUILTIN_SIMD_LANE,
    BUILTIN_SIMD_SIZE_OF, BUILTIN_SIMD_ALIGN_OF, BUILTIN_SIMD_LOAD,
    BUILTIN_SIMD_STORE, BUILTIN_SIMD_LOAD_FLOAT32, BUILTIN_SIMD_STORE_FLOAT32,
    BUILTIN_SIMD_LOAD_FLOAT32_TAIL, BUILTIN_SIMD_STORE_FLOAT32_TAIL,
    BUILTIN_SIMD_LOAD_INT32_TAIL, BUILTIN_SIMD_STORE_INT32_TAIL,
    BUILTIN_SIMD_EQUALS,
    BUILTIN_ASSERT_BOOL, BUILTIN_ASSERT_EQ_BOOL, BUILTIN_ASSERT_EQ_I32,
    BUILTIN_ASSERT_EQ_I64, BUILTIN_ASSERT_EQ_F64, BUILTIN_ASSERT_EQ_REF,
    BUILTIN_ASSERT_NE_BOOL, BUILTIN_ASSERT_NE_I32, BUILTIN_ASSERT_NE_I64,
    BUILTIN_ASSERT_NE_F64, BUILTIN_ASSERT_NE_REF, BUILTIN_IO_PRINT,
    BUILTIN_IO_PRINTLN, BUILTIN_IO_EPRINTLN, BUILTIN_IO_FLUSH,
    BUILTIN_IO_READ_LINE, BUILTIN_IO_READ_BYTES, BUILTIN_IO_WRITE_BYTES,
    BUILTIN_JSON_ORDER_NEW, BUILTIN_JSON_ORDER_PARSE, BUILTIN_JSON_ORDER_SET,
    BUILTIN_JSON_ORDER_GET, BUILTIN_JSON_ORDER_HAS, BUILTIN_JSON_ORDER_KEYS,
    BUILTIN_JSON_ORDER_REMOVE, BUILTIN_JSON_ORDER_STRINGIFY,
    BUILTIN_JSON_ORDER_AS_I64, BUILTIN_JSON_ORDER_AS_F64,
    BUILTIN_JSON_ORDER_AS_BOOL, BUILTIN_JSON_ORDER_AS_STRING, BUILTIN_JSON_ORDER_SET_BOOL,
    BUILTIN_REFLECT_IS_TYPE, BUILTIN_MATH_RANDOM, BUILTIN_TIME_NOW_MS,
    BUILTIN_TIME_NOW_US, BUILTIN_TIME_SLEEP_MS, BUILTIN_THREAD_ID,
    BUILTIN_THREAD_AVAILABLE_PARALLELISM, BUILTIN_THREAD_YIELD_NOW,
    BUILTIN_CRYPTO_HEX_ENCODE, BUILTIN_CRYPTO_HEX_DECODE_BYTES,
    BUILTIN_BYTES_TRY_GROW, BUILTIN_BYTES_IS_VALID_UTF8,
    BUILTIN_BYTES_SNAPSHOT_UTF8_WINDOW, BUILTIN_BYTES_TRY_GET_OPTION,
    BUILTIN_PARSE_I32, BUILTIN_PARSE_I64, BUILTIN_PARSE_F64, BUILTIN_PANIC,
    BUILTIN_REFLECT_KIND, BUILTIN_REFLECT_FIELDS, BUILTIN_REFLECT_ANNOTATIONS,
    BUILTIN_REFLECT_HAS, BUILTIN_REFLECT_GET, BUILTIN_REFLECT_FIELD_TYPE,
    BUILTIN_REFLECT_FIELD_ANNOTATIONS, BUILTIN_REFLECT_FIELD_GET,
    BUILTIN_REFLECT_NEW, BUILTIN_REFLECT_FIELD_SET_I32, BUILTIN_REFLECT_FIELD_SET_I64,
    BUILTIN_REFLECT_FIELD_SET_F64, BUILTIN_REFLECT_FIELD_SET_BOOL,
    BUILTIN_REFLECT_FIELD_SET_REF,
    BUILTIN_CRYPTO_SHA256, BUILTIN_CRYPTO_SHA1, BUILTIN_CRYPTO_SHA512,
    BUILTIN_CRYPTO_SHA1_HEX, BUILTIN_CRYPTO_SHA256_HEX, BUILTIN_CRYPTO_HMAC_SHA256,
    BUILTIN_CRYPTO_PBKDF2_SHA256, BUILTIN_CRYPTO_BASE64_ENCODE,
    BUILTIN_CRYPTO_BASE64_DECODE, BUILTIN_CRYPTO_HEX_DECODE,
    BUILTIN_COMPRESS_GZIP_BASE64, BUILTIN_COMPRESS_GUNZIP_BASE64,
    BUILTIN_COMPRESS_ZLIB_BASE64, BUILTIN_COMPRESS_UNZLIB_BASE64,
    BUILTIN_RANDOM_INT, BUILTIN_RANDOM_FLOAT, BUILTIN_FS_READ_TO_STRING,
    BUILTIN_FS_WRITE_STRING, BUILTIN_FS_EXISTS, BUILTIN_FS_REMOVE,
    BUILTIN_FS_CREATE_DIR_ALL, BUILTIN_FS_LIST_DIR, BUILTIN_FS_CWD,
    BUILTIN_FS_CANONICALIZE, BUILTIN_OS_GETENV, BUILTIN_OS_ARGS,
    BUILTIN_OS_PLATFORM, BUILTIN_UUID_NEW, BUILTIN_UUID_V7, BUILTIN_RUNTIME_VERSION,
    BUILTIN_CHANNEL_CREATE, BUILTIN_CHANNEL_UNLIMITED, BUILTIN_CHANNEL_SEND_REF,
    BUILTIN_CHANNEL_SEND_I32, BUILTIN_CHANNEL_SEND_I64, BUILTIN_CHANNEL_SEND_F64,
    BUILTIN_CHANNEL_SEND_BOOL, BUILTIN_CHANNEL_TRY_SEND_REF, BUILTIN_CHANNEL_TRY_SEND_I32,
    BUILTIN_CHANNEL_TRY_SEND_I64, BUILTIN_CHANNEL_TRY_SEND_F64, BUILTIN_CHANNEL_TRY_SEND_BOOL,
    BUILTIN_CHANNEL_RECEIVE_REF, BUILTIN_CHANNEL_RECEIVE_I32, BUILTIN_CHANNEL_RECEIVE_I64,
    BUILTIN_CHANNEL_RECEIVE_F64, BUILTIN_CHANNEL_RECEIVE_BOOL, BUILTIN_CHANNEL_CAPACITY,
    BUILTIN_CHANNEL_CLOSED, BUILTIN_CHANNEL_LENGTH, BUILTIN_CHANNEL_CLOSE,
    BUILTIN_CHANNEL_RECEIVE_OR_REF, BUILTIN_CHANNEL_RECEIVE_OR_I32,
    BUILTIN_CHANNEL_RECEIVE_OR_I64, BUILTIN_CHANNEL_RECEIVE_OR_F64,
    BUILTIN_CHANNEL_RECEIVE_OR_BOOL, BUILTIN_CHANNEL_TRY_RECEIVE_OPTION_I64,
    BUILTIN_CHANNEL_TRY_RECEIVE_OPTION_U64,
    BUILTIN_CHANNEL_TRY_RECEIVE_ANY, BUILTIN_ANY_AS_I64,
    BUILTIN_OWNERSHIP_REF, BUILTIN_OWNERSHIP_I32, BUILTIN_OWNERSHIP_I64, BUILTIN_OWNERSHIP_F64,
    BUILTIN_MOCK_REF, BUILTIN_MOCK_I64,
    BUILTIN_RUNTIME_PLATFORM, BUILTIN_RUNTIME_CPU, BUILTIN_RUNTIME_MEMORY,
    BUILTIN_RUNTIME_DISKS, BUILTIN_RUNTIME_GPUS, BUILTIN_RUNTIME_INFO,
    BUILTIN_CRYPTO_HMAC_SHA256_HEX, BUILTIN_CRYPTO_PBKDF2_SHA256_HEX,
    BUILTIN_CHANNEL_SELECT,
    BUILTIN_LOG_CONFIGURE, BUILTIN_LOG_SET_LEVEL, BUILTIN_LOG_SET_FORMAT,
    BUILTIN_LOG_SET_APPENDER, BUILTIN_LOG_SET_LOGGER, BUILTIN_LOG_SET_MAX_LINES,
    BUILTIN_LOG_SET_CLOCK, BUILTIN_LOG_LEVEL, BUILTIN_LOG_FLUSH,
    BUILTIN_LOG_INFO_FIELDS, BUILTIN_LOG_EVENT, BUILTIN_LOG_TRACE,
    BUILTIN_LOG_DEBUG, BUILTIN_LOG_INFO, BUILTIN_LOG_WARN, BUILTIN_LOG_ERROR,
    BUILTIN_SYS_SYNC_CALL, BUILTIN_SYS_OS_CALL, BUILTIN_SYS_NATIVE_CALL,
    BUILTIN_HOST_CALL_REF, BUILTIN_HOST_CALL_STR, BUILTIN_HOST_CALL_I32,
    BUILTIN_HOST_CALL_I64, BUILTIN_HOST_CALL_VOID, BUILTIN_HOST_CALL_F64,
};
use crate::hybrid::container::{Lib2Error, Lib2Image};
use crate::hybrid::image::{ExportKind, FieldDef, TypeDef, TypeKind, TypeRef, WangImage};
use crate::hybrid::program::GlobalEntry;
use crate::hybrid::slab::{
    FallbackEntry, MethodFallbackTable, NativeSlab, ResolvedDispatch, SlabError, WbcFallback,
    WBC_ABI_VERSION,
};
use crate::hybrid::execution::ExecutionMode;
use crate::hybrid::stackmap::{SlotKind, StackMap, STACKMAP_VERSION};
use crate::value::{values_equal, LocalRcOption, Obj, Value as HostValue};
use crate::types::{InlineSum, InlineVariant, SumPayload, SumWidth};
use crate::wanglib::ArchiveTarget;

#[cfg(not(target_arch = "wasm32"))]
type NetRegistryArc = Arc<Mutex<crate::net::NetRegistry>>;
#[cfg(target_arch = "wasm32")]
type NetRegistryArc = ();

// ------------------------- 错误类型 -------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum VmModuleError {
    /// 容器解码 / 校验失败（magic、版本、摘要、镜像、栈图等）。
    Load(Lib2Error),
    /// 导出名不存在。
    ExportNotFound(String),
    /// 导出项不是方法（类型导出不可直接调用）。
    ExportNotMethod(String),
    /// 方法槽未绑定实现。
    UnboundMethod(MethodHandle),
    /// 方法存在但没有字节码实现（纯 AOT 方法）。
    NoCode(MethodHandle),
    ArgCountMismatch { expected: usize, found: usize },
    TypeFault { expected: RegType, found: RegType },
    Verify(BytecodeError),
    Run(VmError),
    /// 方法槽表操作失败（未绑定、代际回退、重复绑定等）。
    Abi(AbiError),
    /// 装载期自洽校验失败（导出悬空、代码下标越界、外部符号未解析等）。
    BadImage(String),
    /// Hybrid 回退表/native slab 自洽校验失败。
    Slab(SlabError),
    /// Method has no host/native ABI (e.g. named payload enum signatures).
    SourceOnlyMethod(MethodHandle),
}

impl From<Lib2Error> for VmModuleError {
    fn from(e: Lib2Error) -> Self {
        VmModuleError::Load(e)
    }
}

impl From<BytecodeError> for VmModuleError {
    fn from(e: BytecodeError) -> Self {
        VmModuleError::Verify(e)
    }
}

impl From<AbiError> for VmModuleError {
    fn from(e: AbiError) -> Self {
        VmModuleError::Abi(e)
    }
}

impl std::fmt::Display for VmModuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for VmModuleError {}

// ------------------------- 中间值形态 -------------------------

/// 与宿主 Value 解耦的适配值。跨边界转换由宿主侧完成；这里只做 WBC 标量/引用映射。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AdapterValue {
    Void,
    Bool(bool),
    I32(i32),
    I64(i64),
    F64(f64),
    /// 宿主对象句柄键；`0` 表示空引用。
    Ref(u64),
}

impl AdapterValue {
    pub fn from_bc(v: BcValue) -> Self {
        match v {
            BcValue::I32(i) => AdapterValue::I32(i),
            BcValue::I64(i) => AdapterValue::I64(i),
            BcValue::F64(x) => AdapterValue::F64(x),
            BcValue::Bool(b) => AdapterValue::Bool(b),
            BcValue::Ref(r) => AdapterValue::Ref(r),
        }
    }

    pub fn to_bc(self) -> BcValue {
        match self {
            AdapterValue::Void => BcValue::I64(0),
            AdapterValue::Bool(b) => BcValue::Bool(b),
            AdapterValue::I32(i) => BcValue::I32(i),
            AdapterValue::I64(i) => BcValue::I64(i),
            AdapterValue::F64(x) => BcValue::F64(x),
            AdapterValue::Ref(r) => BcValue::Ref(r),
        }
    }

    pub fn reg_type(&self) -> RegType {
        match self {
            AdapterValue::Void => RegType::Void,
            AdapterValue::Bool(_) => RegType::Bool,
            AdapterValue::I32(_) => RegType::I32,
            AdapterValue::I64(_) => RegType::I64,
            AdapterValue::F64(_) => RegType::F64,
            AdapterValue::Ref(_) => RegType::Ref,
        }
    }
}

// ------------------------- 镜像符号表 -------------------------

fn abi_type_to_reg(ty: AbiType) -> RegType {
    match ty {
        AbiType::Void => RegType::Void,
        AbiType::Scalar(AbiScalar::Bool) => RegType::I64,
        AbiType::Scalar(s) if s.is_float() => RegType::F64,
        AbiType::Scalar(AbiScalar::I32 | AbiScalar::U8 | AbiScalar::U16 | AbiScalar::U32) => {
            RegType::I32
        }
        AbiType::Scalar(_) => RegType::I64,
        AbiType::Ref | AbiType::Aggregate { .. } => RegType::Ref,
    }
}

fn type_ref_to_reg(ty: &TypeRef) -> RegType {
    match ty {
        TypeRef::Void => RegType::Void,
        TypeRef::Bool => RegType::I64,
        TypeRef::F32 | TypeRef::F64 => RegType::F64,
        TypeRef::I32 | TypeRef::U8 | TypeRef::U16 | TypeRef::U32 => RegType::I32,
        TypeRef::I64 | TypeRef::U64 | TypeRef::I8 | TypeRef::I16 => RegType::I64,
        TypeRef::Ref(_) | TypeRef::Array(_) | TypeRef::FixedArray(_, _) | TypeRef::Generic(_) => {
            RegType::Ref
        }
    }
}

/// 从镜像派生的验证/运行期符号表：外部方法签名、字段类型、字段名与类型定义解析。
#[derive(Debug, Clone, Default)]
pub struct LoadedSymbols {
    natives: HashMap<MethodHandle, MethodSig>,
    fields: HashMap<FieldHandle, RegType>,
    field_names: HashMap<FieldHandle, (TypeHandle, String)>,
    method_names: HashMap<MethodHandle, String>,
    method_owners: HashMap<MethodHandle, TypeHandle>,
    concrete_methods: HashMap<(TypeHandle, String), MethodHandle>,
    types: HashMap<TypeHandle, TypeDef>,
    types_by_name: HashMap<String, TypeHandle>,
}

impl LoadedSymbols {
    pub(crate) fn from_image(image: &WangImage) -> Self {
        let mut natives = HashMap::new();
        let mut method_names = HashMap::new();
        let mut method_owners = HashMap::new();
        let mut concrete_methods = HashMap::new();
        let type_kinds: HashMap<TypeHandle, TypeKind> =
            image.types.iter().map(|t| (t.id, t.kind)).collect();
        for m in &image.methods {
            let params = m.abi.params.iter().map(|p| abi_type_to_reg(*p)).collect();
            let ret = abi_type_to_reg(m.abi.ret);
            natives.insert(m.handle, MethodSig::new(params, ret));
            method_names.insert(m.handle, m.name.clone());
            method_owners.insert(m.handle, m.owner);
            if matches!(type_kinds.get(&m.owner), Some(TypeKind::Class)) {
                if let Some((_, simple)) = m.name.rsplit_once('.') {
                    concrete_methods.insert((m.owner, simple.to_string()), m.handle);
                }
            }
        }
        let mut fields = HashMap::new();
        let mut field_names = HashMap::new();
        let mut fid = 0u32;
        for t in &image.types {
            for f in &t.fields {
                let h = FieldHandle(fid);
                fields.insert(h, type_ref_to_reg(&f.ty));
                field_names.insert(h, (t.id, f.name.clone()));
                fid += 1;
            }
        }
        let types = image.types.iter().map(|t| (t.id, t.clone())).collect();
        let types_by_name = image
            .types
            .iter()
            .map(|t| (t.name.clone(), t.id))
            .collect();
        Self {
            natives,
            fields,
            field_names,
            method_names,
            method_owners,
            concrete_methods,
            types,
            types_by_name,
        }
    }

    pub(crate) fn verify_context(&self) -> crate::hybrid::bytecode::VerifyContext<'_> {
        crate::hybrid::bytecode::VerifyContext {
            natives: &self.natives,
            fields: &self.fields,
        }
    }

    pub fn native_sig(&self, handle: MethodHandle) -> Option<&MethodSig> {
        self.natives.get(&handle)
    }

    pub fn field_type(&self, field: FieldHandle) -> Option<RegType> {
        self.fields.get(&field).copied()
    }

    pub fn field_name(&self, field: FieldHandle) -> Option<&(TypeHandle, String)> {
        self.field_names.get(&field)
    }

    pub fn method_name(&self, handle: MethodHandle) -> Option<&str> {
        self.method_names.get(&handle).map(String::as_str)
    }

    pub fn type_def(&self, ty: TypeHandle) -> Option<&TypeDef> {
        self.types.get(&ty)
    }

    pub fn type_by_name(&self, name: &str) -> Option<TypeHandle> {
        self.types_by_name.get(name).copied()
    }

    /// 运行期虚/接口分发：按 receiver 的实际类型解析具体方法句柄。
    pub fn resolve_virtual(
        &self,
        receiver_ty: TypeHandle,
        method: MethodHandle,
    ) -> Result<MethodHandle, VmError> {
        let owner = *self
            .method_owners
            .get(&method)
            .ok_or_else(|| VmError::Native(format!("unknown virtual method {}", method.0)))?;
        let owner_kind = self.types.get(&owner).map(|t| t.kind);
        let method_name = self
            .method_names
            .get(&method)
            .cloned()
            .ok_or_else(|| VmError::Native(format!("unknown virtual method {}", method.0)))?;
        if owner_kind == Some(TypeKind::Interface) {
            let receiver_def = self.types.get(&receiver_ty).ok_or_else(|| {
                VmError::Native(format!(
                    "virtual dispatch: receiver type {} has no metadata",
                    receiver_ty.0
                ))
            })?;
            if !receiver_def.interfaces.contains(&owner) {
                return Err(VmError::Native(format!(
                    "virtual dispatch: type `{}` does not implement interface {}",
                    receiver_def.name, owner.0
                )));
            }
            return self
                .concrete_methods
                .get(&(receiver_ty, method_name.clone()))
                .copied()
                .ok_or_else(|| {
                    VmError::Native(format!(
                        "virtual dispatch: type `{}` has no method `{method_name}`",
                        receiver_def.name
                    ))
                });
        }
        if receiver_ty == owner {
            return Ok(method);
        }
        if let Some((_, simple)) = method_name.rsplit_once('.') {
            if let Some(handle) = self.concrete_methods.get(&(receiver_ty, simple.to_string())) {
                return Ok(*handle);
            }
        }
        Err(VmError::Native(format!(
            "virtual dispatch: receiver type {} is not owner {}",
            receiver_ty.0, owner.0
        )))
    }
}

// ------------------------- 跨边界句柄表 -------------------------

fn pack_handle(index: u32, generation: u32) -> u64 {
    (generation as u64) << 32 | index as u64
}

fn unpack_handle(handle: u64) -> (u32, u32) {
    (handle as u32, (handle >> 32) as u32)
}

#[derive(Debug, Clone)]
struct HostSlot {
    generation: u32,
    occupied: bool,
    pinned: bool,
    value: HostValue,
    ty: TypeHandle,
}

/// 代际句柄表：主 VM 引用值穿过 WBC 边界的存放处。
///
/// 句柄 = 低 32 位槽下标 | 高 32 位代际；槽位复用时代际递增，旧句柄自动失效（ABA 防护）。
/// 句柄表随注册表存活，热更 reload 不清空，已在册句柄跨代际保持有效。
#[derive(Debug, Default, Clone)]
pub struct HostHandleTable {
    slots: Vec<HostSlot>,
    free: Vec<u32>,
    live: usize,
    /// 字符串常量驻留缓存；句柄失效后惰性重建。
    strings: HashMap<String, u64>,
    /// Test-only mock registry backing WBC `Mock.*` builtins.
    mocks: HashMap<String, HostValue>,
}

impl HostHandleTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记一个主 VM 引用值，返回稳定句柄；`0` 保留为空引用。
    pub fn insert(&mut self, value: HostValue, ty: TypeHandle) -> u64 {
        self.insert_with_pin(value, ty, false)
    }

    /// 登记宿主显式持有的句柄；在宿主调用 `remove` 前不会被内部清理回收。
    pub fn insert_pinned(&mut self, value: HostValue, ty: TypeHandle) -> u64 {
        self.insert_with_pin(value, ty, true)
    }

    fn insert_with_pin(&mut self, value: HostValue, ty: TypeHandle, pinned: bool) -> u64 {
        self.live += 1;
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.generation = slot.generation.wrapping_add(1).max(1);
            slot.occupied = true;
            slot.pinned = pinned;
            slot.value = value;
            slot.ty = ty;
            return pack_handle(index, slot.generation);
        }
        let index = self.slots.len() as u32;
        self.slots.push(HostSlot {
            generation: 1,
            occupied: true,
            pinned,
            value,
            ty,
        });
        pack_handle(index, 1)
    }

    /// 驻留不可变字符串常量，命中有效句柄时不重复分配。
    pub fn intern_string(&mut self, value: &str) -> u64 {
        if let Some(handle) = self.strings.get(value).copied() {
            if self.resolve(handle).is_some() {
                return handle;
            }
        }
        let handle = self.insert(HostValue::str(value), TypeHandle(0));
        self.strings.insert(value.to_owned(), handle);
        handle
    }

    pub fn resolve(&self, handle: u64) -> Option<&HostValue> {
        self.slot(handle).map(|slot| &slot.value)
    }

    /// 返回有效句柄登记时的静态类型。
    pub fn type_of(&self, handle: u64) -> Option<TypeHandle> {
        self.slot(handle).map(|slot| slot.ty)
    }

    fn slot(&self, handle: u64) -> Option<&HostSlot> {
        let (index, generation) = unpack_handle(handle);
        let slot = self.slots.get(index as usize)?;
        if !slot.occupied || slot.generation != generation {
            return None;
        }
        Some(slot)
    }

    pub fn resolve_mut(&mut self, handle: u64) -> Option<&mut HostValue> {
        let (index, generation) = unpack_handle(handle);
        let slot = self.slots.get_mut(index as usize)?;
        if !slot.occupied || slot.generation != generation {
            return None;
        }
        Some(&mut slot.value)
    }

    /// 显式释放句柄；返回是否命中在册槽位。
    pub fn remove(&mut self, handle: u64) -> bool {
        let (index, generation) = unpack_handle(handle);
        let Some(slot) = self.slots.get_mut(index as usize) else {
            return false;
        };
        if !slot.occupied || slot.generation != generation {
            return false;
        }
        slot.occupied = false;
        slot.pinned = false;
        slot.value = HostValue::Void;
        self.free.push(index);
        self.live -= 1;
        self.strings.retain(|_, cached| *cached != handle);
        true
    }

    /// 是否为宿主显式持有、必须由宿主 `remove` 释放的句柄。
    pub fn is_pinned(&self, handle: u64) -> bool {
        self.slot(handle).is_some_and(|slot| slot.pinned)
    }

    pub fn live(&self) -> usize {
        self.live
    }

    /// 返回当前仍在册的有效句柄（含槽下标与代际）。
    pub fn live_handles(&self) -> Vec<u64> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| {
                slot.occupied
                    .then(|| pack_handle(index as u32, slot.generation))
            })
            .collect()
    }

    /// 句柄当前代际；已失效句柄返回 `None`。
    pub fn generation_of(&self, handle: u64) -> Option<u32> {
        let (index, generation) = unpack_handle(handle);
        let slot = self.slots.get(index as usize)?;
        if !slot.occupied || slot.generation != generation {
            return None;
        }
        Some(generation)
    }
}

// ------------------------- 外部原生方法 -------------------------

/// 注册表内显式注册的原生闭包。
pub struct RegisteredNative {
    pub sig: MethodSig,
    pub call: Box<
        dyn FnMut(&[BcValue], &mut HostHandleTable) -> Result<BcValue, VmError> + Send,
    >,
}

impl std::fmt::Debug for RegisteredNative {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisteredNative")
            .field("sig", &self.sig)
            .finish()
    }
}

// ------------------------- 值映射 -------------------------

/// 主 VM 值 → WBC 值；引用类型进入句柄表，返回句柄。
pub fn host_to_bc(value: &HostValue, handles: &mut HostHandleTable) -> BcValue {
    match value {
        HostValue::Void => BcValue::I64(0),
        HostValue::Bool(b) => BcValue::I64(i64::from(*b)),
        HostValue::Int(i) => BcValue::I64(*i),
        HostValue::UInt(u) => BcValue::I64(*u as i64),
        HostValue::Float(f) => BcValue::F64(*f),
        HostValue::Ptr(p) => BcValue::Ref(*p),
        other => {
            let h = handles.insert(other.clone(), TypeHandle(0));
            BcValue::Ref(h)
        }
    }
}

fn host_field_to_bc(value: HostValue, ty: RegType, handles: &mut HostHandleTable) -> BcValue {
    match (ty, &value) {
        (RegType::I32, HostValue::Int(v)) => BcValue::I32(*v as i32),
        (RegType::I32, HostValue::UInt(v)) => BcValue::I32(*v as i32),
        (RegType::I64, HostValue::Int(v)) => BcValue::I64(*v),
        (RegType::I64, HostValue::UInt(v)) => BcValue::I64(*v as i64),
        (RegType::I64, HostValue::Bool(v)) => BcValue::I64(i64::from(*v)),
        (RegType::F64, HostValue::Float(v)) => BcValue::F64(*v),
        (RegType::Ref, _) => BcValue::Ref(handles.insert(value, TypeHandle(0))),
        (RegType::Bool, HostValue::Bool(v)) => BcValue::I64(i64::from(*v)),
        (RegType::Bool, HostValue::Int(v)) => BcValue::I64(i64::from(*v != 0)),
        _ => host_to_bc(&value, handles),
    }
}

fn type_ref_words(ty: &TypeRef, symbols: &LoadedSymbols) -> Option<usize> {
    Some(match ty {
        TypeRef::Bool | TypeRef::I8 | TypeRef::U8 | TypeRef::I16 | TypeRef::U16
        | TypeRef::I32 | TypeRef::U32 | TypeRef::F32 => 1,
        TypeRef::I64 | TypeRef::U64 | TypeRef::F64 => 2,
        TypeRef::Ref(handle) => {
            let def = symbols.type_def(*handle)?;
            if def.kind == TypeKind::Struct {
                ((def.layout.size_bytes as usize) + 3) / 4
            } else {
                1
            }
        }
        TypeRef::FixedArray(inner, count) => {
            type_ref_words(inner, symbols)? * (*count as usize)
        }
        TypeRef::Void | TypeRef::Generic(_) | TypeRef::Array(_) => return None,
    })
}

fn field_def_for(symbols: &LoadedSymbols, field: FieldHandle) -> Result<FieldDef, VmError> {
    let (owner, name) = symbols
        .field_name(field)
        .ok_or_else(|| VmError::Native(format!("unknown field handle {}", field.0)))?;
    symbols
        .type_def(*owner)
        .and_then(|def| def.fields.iter().find(|f| &f.name == name))
        .cloned()
        .ok_or_else(|| VmError::Native(format!("missing field definition {}", field.0)))
}

fn field_words(field: &FieldDef) -> Result<std::ops::Range<usize>, VmError> {
    let start = (field.offset as usize) / 4;
    let end = ((field.offset + field.size) as usize) / 4;
    if start >= end || end > 4 {
        return Err(VmError::Native("value record field exceeds four words".into()));
    }
    Ok(start..end)
}

fn bc_to_typed_host(
    value: BcValue,
    ty: &TypeRef,
    handles: &mut HostHandleTable,
) -> Result<HostValue, VmError> {
    Ok(match ty {
        TypeRef::I32 => match value {
            BcValue::I32(v) => HostValue::Int(i64::from(v)),
            BcValue::I64(v) => HostValue::Int(v),
            _ => return Err(VmError::Native("value record field expects i32".into())),
        },
        TypeRef::U32 => match value {
            BcValue::I32(v) => HostValue::UInt(u64::from(v as u32)),
            BcValue::I64(v) => HostValue::UInt(v as u64),
            _ => return Err(VmError::Native("value record field expects u32".into())),
        },
        TypeRef::I64 => match value {
            BcValue::I64(v) => HostValue::Int(v),
            BcValue::I32(v) => HostValue::Int(i64::from(v)),
            _ => return Err(VmError::Native("value record field expects i64".into())),
        },
        TypeRef::U64 => match value {
            BcValue::I64(v) => HostValue::UInt(v as u64),
            BcValue::I32(v) => HostValue::UInt(u64::from(v as u32)),
            _ => return Err(VmError::Native("value record field expects u64".into())),
        },
        TypeRef::F32 | TypeRef::F64 => match value {
            BcValue::F64(v) => HostValue::Float(v),
            _ => return Err(VmError::Native("value record field expects float".into())),
        },
        TypeRef::Ref(_) => match value {
            BcValue::Ref(handle) => handles
                .resolve(handle)
                .cloned()
                .ok_or_else(|| VmError::Native("invalid value record nested handle".into()))?,
            _ => return Err(VmError::Native("value record field expects record ref".into())),
        },
        _ => return Err(VmError::Native("unsupported value record field type".into())),
    })
}

fn pack_typed_record(
    bits: &mut [u32; 4],
    ty: &TypeRef,
    words: std::ops::Range<usize>,
    value: HostValue,
    symbols: &LoadedSymbols,
) -> Result<(), VmError> {
    if words.end > 4 || words.start >= words.end || words.len() != type_ref_words(ty, symbols).unwrap_or(0) {
        return Err(VmError::Native("value record field range mismatch".into()));
    }
    match ty {
        TypeRef::I32 => match value {
            HostValue::Int(v) => bits[words.start] = v as u32,
            HostValue::UInt(v) => bits[words.start] = v as u32,
            _ => return Err(VmError::Native("value record i32 mismatch".into())),
        },
        TypeRef::U32 => match value {
            HostValue::UInt(v) => {
                bits[words.start] = u32::try_from(v)
                    .map_err(|_| VmError::Native("value record u32 out of range".into()))?
            }
            HostValue::Int(v) if v >= 0 => bits[words.start] = v as u32,
            _ => return Err(VmError::Native("value record u32 mismatch".into())),
        },
        TypeRef::I64 => match value {
            HostValue::Int(v) => {
                let raw = v as u64;
                bits[words.start] = raw as u32;
                bits[words.start + 1] = (raw >> 32) as u32;
            }
            HostValue::UInt(v) => {
                bits[words.start] = v as u32;
                bits[words.start + 1] = (v >> 32) as u32;
            }
            _ => return Err(VmError::Native("value record i64 mismatch".into())),
        },
        TypeRef::U64 => match value {
            HostValue::UInt(v) => {
                bits[words.start] = v as u32;
                bits[words.start + 1] = (v >> 32) as u32;
            }
            HostValue::Int(v) => {
                let raw = v as u64;
                bits[words.start] = raw as u32;
                bits[words.start + 1] = (raw >> 32) as u32;
            }
            _ => return Err(VmError::Native("value record u64 mismatch".into())),
        },
        TypeRef::F32 => match value {
            HostValue::Float(v) => bits[words.start] = (v as f32).to_bits(),
            _ => return Err(VmError::Native("value record f32 mismatch".into())),
        },
        TypeRef::Ref(_) => match value {
            HostValue::Record(child) => {
                bits[words.start..words.end].copy_from_slice(&child[..words.len()]);
            }
            _ => return Err(VmError::Native("value record nested mismatch".into())),
        },
        _ => return Err(VmError::Native("unsupported value record field type".into())),
    }
    Ok(())
}

fn unpack_typed_record(
    bits: &[u32; 4],
    ty: &TypeRef,
    words: std::ops::Range<usize>,
    symbols: &LoadedSymbols,
) -> Result<HostValue, VmError> {
    if words.end > 4 || words.start >= words.end || words.len() != type_ref_words(ty, symbols).unwrap_or(0) {
        return Err(VmError::Native("value record field range mismatch".into()));
    }
    let first = bits[words.start];
    Ok(match ty {
        TypeRef::I32 => HostValue::Int(i64::from(first as i32)),
        TypeRef::U32 => HostValue::UInt(u64::from(first)),
        TypeRef::I64 => {
            let hi = bits[words.start + 1];
            HostValue::Int((u64::from(first) | (u64::from(hi) << 32)) as i64)
        }
        TypeRef::U64 => {
            let hi = bits[words.start + 1];
            HostValue::UInt(u64::from(first) | (u64::from(hi) << 32))
        }
        TypeRef::F32 => HostValue::Float(f64::from(f32::from_bits(first))),
        TypeRef::Ref(_) => {
            let mut copy = [0u32; 4];
            copy[..words.len()].copy_from_slice(&bits[words.start..words.end]);
            HostValue::Record(copy)
        }
        _ => return Err(VmError::Native("unsupported value record field type".into())),
    })
}

const WBC_CHANNEL_HANDLE_TAG: u32 = 0xFFFF_FFFD;
const WBC_CHANNEL_HANDLE_BASE: u64 = (WBC_CHANNEL_HANDLE_TAG as u64) << 32;
static WBC_CHANNEL_NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Clone, Debug)]
enum WbcChannelValue {
    I32(i32),
    I64(i64),
    F64(f64),
    Bool(bool),
    Str(String),
    Bytes(Vec<u8>),
    Ref(u64),
}

struct WbcChannelState {
    capacity: usize,
    closed: bool,
    queue: VecDeque<WbcChannelValue>,
}

struct WbcChannel {
    state: Mutex<WbcChannelState>,
    not_empty: Condvar,
    not_full: Condvar,
}

struct WbcChannelWake {
    version: Mutex<u64>,
    condvar: Condvar,
}

fn wbc_channel_wake() -> &'static WbcChannelWake {
    static WAKE: OnceLock<WbcChannelWake> = OnceLock::new();
    WAKE.get_or_init(|| WbcChannelWake {
        version: Mutex::new(0),
        condvar: Condvar::new(),
    })
}

fn wbc_channel_bump() {
    let wake = wbc_channel_wake();
    let mut version = wake.version.lock().expect("channel wake poisoned");
    *version = version.wrapping_add(1);
    wake.condvar.notify_all();
}

fn wbc_channel_wait_wake() {
    let wake = wbc_channel_wake();
    let version = wake.version.lock().expect("channel wake poisoned");
    let observed = *version;
    let _ = wake
        .condvar
        .wait_timeout_while(version, std::time::Duration::from_millis(10), |current| {
            *current == observed
        })
        .expect("channel wake poisoned");
}

fn wbc_channel_table() -> &'static Mutex<HashMap<u64, Arc<WbcChannel>>> {
    static TABLE: OnceLock<Mutex<HashMap<u64, Arc<WbcChannel>>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn create_wbc_channel(capacity: usize) -> u64 {
    let id = WBC_CHANNEL_NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let channel = Arc::new(WbcChannel {
        state: Mutex::new(WbcChannelState {
            capacity,
            closed: false,
            queue: VecDeque::new(),
        }),
        not_empty: Condvar::new(),
        not_full: Condvar::new(),
    });
    wbc_channel_table()
        .lock()
        .expect("channel table poisoned")
        .insert(id, channel);
    WBC_CHANNEL_HANDLE_BASE | id
}

fn wbc_channel_lookup(value: BcValue) -> Result<Arc<WbcChannel>, VmError> {
    let BcValue::Ref(handle) = value else {
        return Err(VmError::Native("expected a Channel receiver".into()));
    };
    if (handle >> 32) as u32 != WBC_CHANNEL_HANDLE_TAG {
        return Err(VmError::Native("expected a Channel receiver".into()));
    }
    let id = handle & 0xFFFF_FFFF;
    wbc_channel_table()
        .lock()
        .expect("channel table poisoned")
        .get(&id)
        .cloned()
        .ok_or_else(|| VmError::Native("unknown channel handle".into()))
}

fn wbc_channel_send_value(
    id: u32,
    args: &[BcValue],
    handles: &HostHandleTable,
) -> Result<WbcChannelValue, VmError> {
    let arg = args.get(1).copied().unwrap_or(BcValue::I64(0));
    Ok(match id {
        BUILTIN_CHANNEL_SEND_REF | BUILTIN_CHANNEL_TRY_SEND_REF => match arg {
            BcValue::Ref(0) => WbcChannelValue::Ref(0),
            BcValue::Ref(handle) => {
                let tag = (handle >> 32) as u32;
                if tag == 0xFFFF_FFFF || tag == 0xFFFF_FFFE || tag == 0xFFFF_FFFD {
                    WbcChannelValue::Ref(handle)
                } else {
                    match handles.resolve(handle) {
                        Some(HostValue::Str(text)) => WbcChannelValue::Str(text.to_string()),
                        Some(HostValue::Bytes(bytes)) => WbcChannelValue::Bytes(bytes.borrow().clone()),
                        Some(HostValue::Int(value)) => WbcChannelValue::I64(*value),
                        Some(HostValue::UInt(value)) => WbcChannelValue::I64(*value as i64),
                        Some(HostValue::Float(value)) => WbcChannelValue::F64(*value),
                        Some(HostValue::Bool(value)) => WbcChannelValue::Bool(*value),
                        Some(_) => WbcChannelValue::Ref(handle),
                        None => return Err(VmError::Native("invalid channel ref".into())),
                    }
                }
            }
            other => WbcChannelValue::I64(match other {
                BcValue::I32(v) => i64::from(v),
                BcValue::I64(v) => v,
                BcValue::Bool(v) => i64::from(v),
                _ => 0,
            }),
        },
        BUILTIN_CHANNEL_SEND_I32 | BUILTIN_CHANNEL_TRY_SEND_I32 => match arg {
            BcValue::I32(v) => WbcChannelValue::I32(v),
            BcValue::I64(v) => WbcChannelValue::I32(v as i32),
            _ => return Err(VmError::Native("channel send expects i32".into())),
        },
        BUILTIN_CHANNEL_SEND_I64 | BUILTIN_CHANNEL_TRY_SEND_I64 => match arg {
            BcValue::I64(v) => WbcChannelValue::I64(v),
            BcValue::I32(v) => WbcChannelValue::I64(i64::from(v)),
            _ => return Err(VmError::Native("channel send expects i64".into())),
        },
        BUILTIN_CHANNEL_SEND_F64 | BUILTIN_CHANNEL_TRY_SEND_F64 => match arg {
            BcValue::F64(v) => WbcChannelValue::F64(v),
            _ => return Err(VmError::Native("channel send expects f64".into())),
        },
        _ => match arg {
            BcValue::Bool(v) => WbcChannelValue::Bool(v),
            BcValue::I64(v) => WbcChannelValue::Bool(v != 0),
            BcValue::I32(v) => WbcChannelValue::Bool(v != 0),
            _ => return Err(VmError::Native("channel send expects bool".into())),
        },
    })
}

fn wbc_channel_send(
    channel: &Arc<WbcChannel>,
    value: WbcChannelValue,
    try_only: bool,
) -> Result<bool, VmError> {
    let mut state = channel.state.lock().expect("channel poisoned");
    loop {
        if state.closed {
            if try_only {
                return Ok(false);
            }
            return Err(VmError::Native("channel is closed".into()));
        }
        if state.queue.len() < state.capacity {
            state.queue.push_back(value);
            channel.not_empty.notify_one();
            wbc_channel_bump();
            return Ok(true);
        }
        if try_only {
            return Ok(false);
        }
        if crate::hybrid::bytecode::wbc_current_task_cancelled() {
            return Err(VmError::Native("task cancelled".into()));
        }
        let (next, _) = channel
            .not_full
            .wait_timeout(state, std::time::Duration::from_millis(10))
            .expect("channel poisoned");
        state = next;
    }
}

fn wbc_channel_try_receive(channel: &Arc<WbcChannel>) -> Option<WbcChannelValue> {
    let mut state = channel.state.lock().expect("channel poisoned");
    let value = state.queue.pop_front();
    if value.is_some() {
        channel.not_full.notify_one();
    }
    value
}

fn wbc_channel_receive(channel: &Arc<WbcChannel>) -> Result<WbcChannelValue, VmError> {
    let mut state = channel.state.lock().expect("channel poisoned");
    loop {
        if let Some(value) = state.queue.pop_front() {
            channel.not_full.notify_one();
            return Ok(value);
        }
        if state.closed {
            return Err(VmError::Native("channel is empty or closed".into()));
        }
        if crate::hybrid::bytecode::wbc_current_task_cancelled() {
            return Err(VmError::Native("task cancelled".into()));
        }
        let (next, _) = channel
            .not_empty
            .wait_timeout(state, std::time::Duration::from_millis(10))
            .expect("channel poisoned");
        state = next;
    }
}

fn wbc_channel_close(channel: &Arc<WbcChannel>) {
    let mut state = channel.state.lock().expect("channel poisoned");
    state.closed = true;
    channel.not_empty.notify_all();
    channel.not_full.notify_all();
    wbc_channel_bump();
}

fn wbc_channel_ready(channel: &Arc<WbcChannel>) -> bool {
    let state = channel.state.lock().expect("channel poisoned");
    !state.queue.is_empty() || state.closed
}

fn wbc_channel_select(left: &Arc<WbcChannel>, right: &Arc<WbcChannel>) -> Result<i32, VmError> {
    let same = Arc::ptr_eq(left, right);
    loop {
        if wbc_channel_ready(left) {
            return Ok(0);
        }
        if !same && wbc_channel_ready(right) {
            return Ok(1);
        }
        if crate::hybrid::bytecode::wbc_current_task_cancelled() {
            return Err(VmError::Native("task cancelled".into()));
        }
        wbc_channel_wait_wake();
    }
}

fn wbc_channel_to_bc(
    id: u32,
    value: WbcChannelValue,
    handles: &mut HostHandleTable,
) -> Result<BcValue, VmError> {
    Ok(match id {
        BUILTIN_CHANNEL_RECEIVE_REF | BUILTIN_CHANNEL_RECEIVE_OR_REF => match value {
            WbcChannelValue::Ref(handle) => BcValue::Ref(handle),
            WbcChannelValue::Str(text) => BcValue::Ref(handles.insert(HostValue::str(text), TypeHandle(0))),
            WbcChannelValue::Bytes(bytes) => BcValue::Ref(handles.insert(HostValue::bytes(bytes), TypeHandle(0))),
            WbcChannelValue::I32(v) => BcValue::Ref(handles.insert(HostValue::Int(i64::from(v)), TypeHandle(0))),
            WbcChannelValue::I64(v) => BcValue::Ref(handles.insert(HostValue::Int(v), TypeHandle(0))),
            WbcChannelValue::F64(v) => BcValue::Ref(handles.insert(HostValue::Float(v), TypeHandle(0))),
            WbcChannelValue::Bool(v) => BcValue::Ref(handles.insert(HostValue::Bool(v), TypeHandle(0))),
        },
        BUILTIN_CHANNEL_RECEIVE_I32 | BUILTIN_CHANNEL_RECEIVE_OR_I32 => match value {
            WbcChannelValue::I32(v) => BcValue::I32(v),
            WbcChannelValue::I64(v) => BcValue::I32(v as i32),
            _ => return Err(VmError::Native("channel element is not i32".into())),
        },
        BUILTIN_CHANNEL_RECEIVE_I64 | BUILTIN_CHANNEL_RECEIVE_OR_I64 => match value {
            WbcChannelValue::I64(v) => BcValue::I64(v),
            WbcChannelValue::I32(v) => BcValue::I64(i64::from(v)),
            _ => return Err(VmError::Native("channel element is not i64".into())),
        },
        BUILTIN_CHANNEL_RECEIVE_F64 | BUILTIN_CHANNEL_RECEIVE_OR_F64 => match value {
            WbcChannelValue::F64(v) => BcValue::F64(v),
            _ => return Err(VmError::Native("channel element is not f64".into())),
        },
        _ => match value {
            WbcChannelValue::Bool(v) => BcValue::I64(i64::from(v)),
            WbcChannelValue::I64(v) => BcValue::I64(i64::from(v != 0)),
            WbcChannelValue::I32(v) => BcValue::I64(i64::from(v != 0)),
            _ => return Err(VmError::Native("channel element is not bool".into())),
        },
    })
}

fn next_wbc_random_u64() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEED: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    let mut x = SEED.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    x.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

fn check_memview(view: &crate::value::MemView) -> Result<(), VmError> {
    if crate::value::bytes_generation(&view.data) != view.generation {
        return Err(VmError::Native(
            "memview window no longer covers backing storage (backing changed)".into(),
        ));
    }
    let data = view.data.borrow();
    let end = view
        .offset
        .checked_add(view.len)
        .ok_or_else(|| VmError::Native("memview window overflow".into()))?;
    if end > data.len() {
        return Err(VmError::Native(format!(
            "memview window {}..{} no longer covers backing length {}",
            view.offset,
            end,
            data.len()
        )));
    }
    Ok(())
}

/// WBC 值 → 主 VM 值；引用句柄回查句柄表，失效句柄映射为空引用。
pub fn bc_to_host(value: BcValue, handles: &HostHandleTable) -> HostValue {
    match value {
        BcValue::I32(i) => HostValue::Int(i as i64),
        BcValue::I64(i) => HostValue::Int(i),
        BcValue::F64(f) => HostValue::Float(f),
        BcValue::Bool(b) => HostValue::Bool(b),
        BcValue::Ref(0) => HostValue::Void,
        BcValue::Ref(h) => handles.resolve(h).cloned().unwrap_or(HostValue::Void),
    }
}

fn wbc_mock_call(
    name: &str,
    args: &[BcValue],
    handles: &mut HostHandleTable,
) -> Result<HostValue, VmError> {
    let key = |i: usize| -> Result<String, VmError> {
        match args.get(i) {
            Some(BcValue::Ref(h)) => match handles.resolve(*h) {
                Some(HostValue::Str(text)) => Ok(text.to_string()),
                _ => Err(VmError::Native("WBC mock key expects a string".into())),
            },
            _ => Err(VmError::Native("WBC mock key expects a string".into())),
        }
    };
    match name {
        "Mock.Set" => {
            let k = key(1)?;
            let value = bc_to_host(args.get(2).copied().unwrap_or(BcValue::Ref(0)), handles);
            handles.mocks.insert(k, value);
            Ok(HostValue::Void)
        }
        "Mock.Get" => {
            let k = key(1)?;
            match handles.mocks.get(&k) {
                Some(HostValue::Str(text)) => Ok(HostValue::Str(text.clone())),
                Some(_) => Err(VmError::Native(format!("mock value `{k}` is not a string"))),
                None => Err(VmError::Native(format!("mock value `{k}` is not registered"))),
            }
        }
        "Mock.GetI64" => {
            let k = key(1)?;
            match handles.mocks.get(&k) {
                Some(HostValue::Int(value)) => Ok(HostValue::Int(*value)),
                Some(_) => Err(VmError::Native(format!("mock value `{k}` is not an integer"))),
                None => Err(VmError::Native(format!("mock value `{k}` is not registered"))),
            }
        }
        "Mock.Has" => Ok(HostValue::Bool(handles.mocks.contains_key(&key(1)?))),
        "Mock.Clear" => {
            handles.mocks.clear();
            Ok(HostValue::Void)
        }
        other => Err(VmError::Native(format!("WBC mock builtin `{other}` is not supported"))),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn wbc_host_call_values(
    op: &str,
    args: &[HostValue],
    cli_args: Option<&[String]>,
    net: Option<&Arc<Mutex<crate::net::NetRegistry>>>,
) -> Result<HostValue, VmError> {
    if op.starts_with("Sys.") {
        static WBC_HOST_SYS_GRANTS: std::sync::atomic::AtomicU8 =
            std::sync::atomic::AtomicU8::new(1 | 2 | 8);
        let mut host_args = args.to_vec();
        if op == "Sys.FsStat" {
            if let Some(HostValue::Int(value)) = host_args.get(1).cloned() {
                host_args[1] = HostValue::Bool(value != 0);
            }
        }
        return crate::builtins::sys_host_call_values(
            op,
            &host_args,
            &WBC_HOST_SYS_GRANTS,
            cli_args,
        )
        .map_err(|error| VmError::Native(error.message));
    }
    if op.starts_with("Net.") || op.starts_with("Websocket") {
        let Some(net) = net else {
            return Err(VmError::Native("WBC network registry is not installed".into()));
        };
        let mut registry = net.lock().map_err(|_| {
            VmError::Native("WBC network registry lock poisoned".into())
        })?;
        return crate::builtins::net_call_registry(&mut registry, op, args, 0, Default::default())
            .map_err(|error| VmError::Native(error.message));
    }
    let text = |i: usize| -> Result<&str, VmError> {
        match args.get(i) {
            Some(HostValue::Str(value)) => Ok(value),
            _ => Err(VmError::Native(format!(
                "WBC {op} arg {i}: expected string"
            ))),
        }
    };
    let integer = |i: usize| -> Result<i64, VmError> {
        match args.get(i) {
            Some(HostValue::Int(value)) => Ok(*value),
            _ => Err(VmError::Native(format!(
                "WBC {op} arg {i}: expected integer"
            ))),
        }
    };
    match op {
        "Http.Method" => Ok(HostValue::Str(crate::builtins::http_request_method(text(0)?).into())),
        "Http.Path" => Ok(HostValue::Str(crate::builtins::http_request_path(text(0)?).into())),
        "Http.Query" => Ok(HostValue::Str(crate::builtins::http_request_query(text(0)?).into())),
        "Http.Header" => Ok(HostValue::Str(
            crate::builtins::http_request_header(text(0)?, text(1)?).into(),
        )),
        "Http.Response" => Ok(HostValue::Str(
            crate::builtins::http_response_text(integer(0)?, text(1)?, text(2)?).into(),
        )),
        other => Err(VmError::Native(format!(
            "WBC host builtin `{other}` is not supported"
        ))),
    }
}

fn wbc_ownership_call(
    name: &str,
    args: &[BcValue],
    handles: &mut HostHandleTable,
) -> Result<HostValue, VmError> {
    use crate::value::{ArenaBox, ArenaRefInner, Shared};
    let host = |i: usize| -> HostValue {
        bc_to_host(args.get(i).copied().unwrap_or(BcValue::Ref(0)), handles)
    };
    let err = |message: &str| VmError::Native(message.to_string());
    match name {
        "Rc.New" => return Ok(HostValue::Rc(Rc::new(RefCell::new(host(1))))),
        "Arc.New" => {
            let shared = Shared::from_value(&host(1)).map_err(VmError::Native)?;
            return Ok(HostValue::Arc(Arc::new(Mutex::new(shared))));
        }
        "Weak.New" => return Ok(HostValue::WeakRc(std::rc::Weak::new())),
        "Arena.Begin" => {
            let arena = ArenaBox {
                slots: RefCell::new(Vec::new()),
                alive: std::cell::Cell::new(true),
            };
            return Ok(HostValue::Arena(Rc::new(RefCell::new(arena))));
        }
        _ => {}
    }
    match host(1) {
        HostValue::Rc(inner) => match name {
            "Clone" => Ok(HostValue::Rc(Rc::clone(&inner))),
            "Get" => Ok(inner.borrow().clone()),
            "StrongCount" => Ok(HostValue::Int(Rc::strong_count(&inner) as i64)),
            "Downgrade" => Ok(HostValue::WeakRc(Rc::downgrade(&inner))),
            other => Err(err(&format!("`rc` has no method `{other}`"))),
        },
        HostValue::WeakRc(weak) => match name {
            "Upgrade" => Ok(HostValue::LocalRcOption(match weak.upgrade() {
                Some(strong) => LocalRcOption::Local(strong),
                None => LocalRcOption::None,
            })),
            "StrongCount" => Ok(HostValue::Int(weak.strong_count() as i64)),
            other => Err(err(&format!("`weak` has no method `{other}`"))),
        },
        owner @ (HostValue::Arc(_) | HostValue::RcFromArc(_)) => {
            let (HostValue::Arc(inner) | HostValue::RcFromArc(inner)) = &owner else {
                unreachable!("only shared backing reaches this arm");
            };
            match name {
                "Clone" => Ok(owner),
                "Get" => Ok(inner.lock().expect("arc poisoned").clone().into_value()),
                "StrongCount" => Ok(HostValue::Int(Arc::strong_count(inner) as i64)),
                "Downgrade" => Ok(HostValue::WeakArc(Arc::downgrade(inner))),
                other => Err(err(&format!("`arc` has no method `{other}`"))),
            }
        }
        HostValue::WeakArc(weak) => match name {
            "Upgrade" => Ok(HostValue::LocalRcOption(match weak.upgrade() {
                Some(strong) => LocalRcOption::Shared(strong),
                None => LocalRcOption::None,
            })),
            "StrongCount" => Ok(HostValue::Int(weak.strong_count() as i64)),
            other => Err(err(&format!("`weak` has no method `{other}`"))),
        },
        HostValue::Arena(arena) => match name {
            "Alloc" => {
                if !arena.borrow().alive.get() {
                    return Err(err("arena slot released: `end()` already ran on this arena"));
                }
                let value = host(2);
                let index = {
                    let arena_ref = arena.borrow();
                    let mut slots = arena_ref.slots.borrow_mut();
                    let index = slots.len();
                    slots.push(value);
                    index
                };
                Ok(HostValue::ArenaRef(Rc::new(ArenaRefInner {
                    arena: Rc::downgrade(&arena),
                    index,
                })))
            }
            "End" => {
                ArenaBox::end(&arena);
                Ok(HostValue::Void)
            }
            "Len" => Ok(HostValue::Int(arena.borrow().slots.borrow().len() as i64)),
            other => Err(err(&format!("`arena` has no method `{other}`"))),
        },
        HostValue::ArenaRef(reference) => match name {
            "Get" => {
                let Some(strong) = reference.arena.upgrade() else {
                    return Err(err("arena reference expired: arena was dropped"));
                };
                let boxed = strong.borrow();
                if !boxed.alive.get() {
                    return Err(err("arena reference released: `end()` already ran on this arena"));
                }
                let slots = boxed.slots.borrow();
                slots
                    .get(reference.index)
                    .cloned()
                    .ok_or_else(|| err("arena reference index out of bounds"))
            }
            other => Err(err(&format!("`arenaref` has no method `{other}`"))),
        },
        other => Err(err(&format!("`{}` has no ownership method `{name}`", other.type_name()))),
    }
}

// ------------------------- 已加载库 -------------------------

/// 一个装载完成、可直接分发调用的 WANGWBC1 / `wanglib/1` 库。
#[derive(Debug, Clone)]
pub struct LoadedLib {
    target: ArchiveTarget,
    image: WangImage,
    code: CodeUnit,
    stackmaps: Vec<StackMap>,
    source: Option<String>,
    symbols: LoadedSymbols,
    /// 可选全语言程序段（模块/类型/函数/导入/异常/async/调试）。
    program: Option<crate::hybrid::program::WbcProgram>,
    /// 全局变量元数据（来自程序段）。
    globals: Vec<GlobalEntry>,
    /// 全局初始化方法句柄。
    global_init: Option<MethodHandle>,
    /// 可选首发包 native slab（热更准入拒绝携带 slab 的包）。
    native_slab: Option<NativeSlab>,
    /// 方法级 native/WBC 回退表。
    fallback: MethodFallbackTable,
    /// 导出名 → (句柄, 导出种类)。
    exports: HashMap<String, (MethodHandle, ExportKind)>,
}

/// 加载期栈图验证：每个实际 safepoint（跨边界调用/抛出/任务启动）以及
/// 异常处理器入口/清理 PC 都必须有精确栈图，且只能出现这些 PC；每个
/// safepoint 必须落在有效指令边界、帧宽等于方法寄存器数，且 Ref 槽与类型格一致。
fn validate_stackmaps(
    lib: &Lib2Image,
    ctx: &crate::hybrid::bytecode::VerifyContext<'_>,
) -> Result<(), VmModuleError> {
    let bad = |detail: String| VmModuleError::BadImage(format!("stackmap: {detail}"));
    for (index, (mc, map)) in lib.code.methods.iter().zip(lib.stackmaps.iter()).enumerate() {
        if map.version != STACKMAP_VERSION {
            return Err(bad(format!("method {index} has version {}", map.version)));
        }
        map.validate().map_err(|e| bad(format!("method {index}: {e}")))?;
        let mut required = std::collections::BTreeSet::new();
        for (pc, instruction) in mc.code.iter().enumerate() {
            if instruction.op.is_safepoint() {
                required.insert(pc as u32);
            }
        }
        for handler in &mc.handlers {
            if handler.catch_type != u32::MAX
                && !lib.image.types.iter().any(|t| t.id.0 == handler.catch_type)
            {
                return Err(bad(format!(
                    "method {index} exception catch type {} is not in the image",
                    handler.catch_type
                )));
            }
            required.insert(handler.handler_pc);
            if handler.cleanup_pc != u32::MAX {
                required.insert(handler.cleanup_pc);
            }
        }
        let mut present = std::collections::BTreeSet::new();
        for sp in &map.safepoints {
            if !present.insert(sp.pc) {
                return Err(bad(format!(
                    "method {index} duplicate safepoint pc {}",
                    sp.pc
                )));
            }
            if !required.contains(&sp.pc) {
                return Err(bad(format!(
                    "method {index} stackmap names non-safepoint pc {}",
                    sp.pc
                )));
            }
        }
        if let Some(missing) = required.iter().find(|pc| !present.contains(pc)) {
            return Err(bad(format!(
                "method {index} missing required safepoint pc {missing}"
            )));
        }
        if map.safepoints.is_empty() {
            continue;
        }
        let types = crate::hybrid::bytecode::verify_method_types(&lib.code.methods, index, mc, ctx)
            .map_err(|e| bad(format!("method {index} type lattice failed: {e}")))?;
        for sp in &map.safepoints {
            let pc = sp.pc as usize;
            if pc >= mc.code.len() {
                return Err(bad(format!(
                    "method {index} safepoint pc {} out of {} instructions",
                    sp.pc,
                    mc.code.len()
                )));
            }
            if sp.slots.len() != mc.num_regs as usize {
                return Err(bad(format!(
                    "method {index} safepoint pc {} has {} slots, expected {}",
                    sp.pc,
                    sp.slots.len(),
                    mc.num_regs
                )));
            }
            let state = types[pc]
                .as_ref()
                .ok_or_else(|| bad(format!("method {index} safepoint pc {pc} unreachable")))?;
            for (reg, (slot, ty)) in sp.slots.iter().zip(state.iter()).enumerate() {
                let expect_ref = *ty == Some(RegType::Ref);
                if slot.is_ref() != expect_ref {
                    return Err(bad(format!(
                        "method {index} safepoint pc {} reg {} slot {:?} conflicts with type {:?}",
                        sp.pc, reg, slot, ty
                    )));
                }
                if matches!(slot, SlotKind::Dead) && ty.is_some() {
                    return Err(bad(format!(
                        "method {index} safepoint pc {} reg {} live {:?} marked Dead",
                        sp.pc, reg, ty
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Validate WBC program exception and async resume tables against the actual
/// method bytecode lengths/registers/image type handles before installation.
fn validate_program_tables(lib: &Lib2Image) -> Result<(), VmModuleError> {
    let Some(program) = &lib.program else {
        return Ok(());
    };
    let bad = |detail: String| VmModuleError::BadImage(format!("program: {detail}"));
    for entry in &program.functions {
        if entry.exception_table != u32::MAX
            && entry.exception_table as usize >= program.exceptions.len()
        {
            return Err(bad(format!(
                "function {} exception table {} out of {}",
                entry.id, entry.exception_table, program.exceptions.len()
            )));
        }
    }
    let method_for = |function: u32| -> Result<&crate::hybrid::bytecode::MethodCode, VmModuleError> {
        let entry = program
            .functions
            .get(function as usize)
            .ok_or_else(|| bad(format!("unknown function {function}")))?;
        if entry.id != function {
            return Err(bad(format!(
                "function table index {function} carries id {}",
                entry.id
            )));
        }
        if entry.exception_table != u32::MAX
            && entry.exception_table as usize >= program.exceptions.len()
        {
            return Err(bad(format!(
                "function {function} exception table {} out of {}",
                entry.exception_table,
                program.exceptions.len()
            )));
        }
        if entry.code_index == u32::MAX {
            return Err(bad(format!("function {function} has no code for table entry")));
        }
        lib.code
            .methods
            .get(entry.code_index as usize)
            .ok_or_else(|| bad(format!(
                "function {function} code index {} out of {}",
                entry.code_index,
                lib.code.methods.len()
            )))
    };
    for table in &program.exceptions {
        let mc = method_for(table.function)?;
        let len = mc.code.len();
        for h in &table.handlers {
            if h.try_start as usize >= len
                || h.try_end as usize > len
                || h.try_start >= h.try_end
                || h.handler_pc as usize >= len
                || (h.cleanup_pc != u32::MAX && h.cleanup_pc as usize >= len)
            {
                return Err(bad(format!(
                    "function {} exception handler pc {} outside {len} instructions",
                    table.function, h.handler_pc
                )));
            }
            if h.catch_type != u32::MAX
                && !lib.image.types.iter().any(|t| t.id.0 == h.catch_type)
            {
                return Err(bad(format!(
                    "function {} exception catch type {} is not in the image",
                    table.function, h.catch_type
                )));
            }
        }
    }
    for resume in &program.resumes {
        let mc = method_for(resume.function)?;
        if resume.await_pc as usize >= mc.code.len() {
            return Err(bad(format!(
                "function {} resume await pc {} outside {} instructions",
                resume.function,
                resume.await_pc,
                mc.code.len()
            )));
        }
        if resume.result_slot != u8::MAX && resume.result_slot as usize >= mc.num_regs as usize {
            return Err(bad(format!(
                "function {} resume result reg {} outside frame {}",
                resume.function, resume.result_slot, mc.num_regs
            )));
        }
        if resume
            .live_slots
            .iter()
            .any(|slot| *slot as usize >= mc.num_regs as usize)
        {
            return Err(bad(format!(
                "function {} resume live slot outside frame {}",
                resume.function, mc.num_regs
            )));
        }
    }
    Ok(())
}

impl LoadedLib {
    /// 解码并校验字节流。
    pub fn decode(bytes: &[u8]) -> Result<Self, VmModuleError> {
        let lib = Lib2Image::decode(bytes)?;
        Self::from_image(lib)
    }

    pub fn from_image(lib: Lib2Image) -> Result<Self, VmModuleError> {
        // 导出表自洽：方法导出必须能在方法表中解析。
        let mut exports = HashMap::new();
        for e in &lib.image.exports {
            let handle = MethodHandle(e.handle);
            if e.kind == ExportKind::Method {
                let Some(method) = lib.image.method_by_handle(handle) else {
                    return Err(VmModuleError::BadImage(format!(
                        "export `{}` points to missing method {}",
                        e.name, e.handle
                    )));
                };
                if method.flags.contains(crate::hybrid::image::MethodFlags::SOURCE_ONLY) {
                    return Err(VmModuleError::SourceOnlyMethod(handle));
                }
            }
            exports.insert(e.name.clone(), (handle, e.kind));
        }
        // 代码下标自洽：有 code 引用的方法必须落在代码单元范围内。
        for m in &lib.image.methods {
            if let Some(code) = m.code {
                if code.method as usize >= lib.code.methods.len() {
                    return Err(VmModuleError::BadImage(format!(
                        "method {} references code index {} out of {} methods",
                        m.handle.0,
                        code.method,
                        lib.code.methods.len()
                    )));
                }
            }
        }
        // 程序段若存在，必须与镜像方法表一一对应；WBC 执行下标以镜像 `code` 为准。
        if let Some(program) = &lib.program {
            if program.functions.len() != lib.image.methods.len() {
                return Err(VmModuleError::BadImage(format!(
                    "program has {} functions but image has {} methods",
                    program.functions.len(),
                    lib.image.methods.len()
                )));
            }
            for m in &lib.image.methods {
                let f = program
                    .functions
                    .get(m.handle.0 as usize)
                    .ok_or_else(|| {
                        VmModuleError::BadImage(format!(
                            "program has no function entry for method {}",
                            m.handle.0
                        ))
                    })?;
                if f.id != m.handle.0 {
                    return Err(VmModuleError::BadImage(format!(
                        "program function {} does not match method {}",
                        f.id, m.handle.0
                    )));
                }
                let expected = m.code.map(|c| c.method).unwrap_or(u32::MAX);
                if f.code_index != expected {
                    return Err(VmModuleError::BadImage(format!(
                        "program function {} code index {} != image code {}",
                        f.id, f.code_index, expected
                    )));
                }
            }
        }
        let symbols = LoadedSymbols::from_image(&lib.image);
        // Reject malformed bytecode before any install/activation. Previously
        // verification only ran on the first call, so a bad candidate could
        // publish method slots before failing.
        let verify = VerifyContext {
            natives: &symbols.natives,
            fields: &symbols.fields,
        };
        crate::hybrid::bytecode::verify_unit(&lib.code.methods, &verify)?;
        validate_stackmaps(&lib, &verify)?;
        validate_program_tables(&lib)?;
        let globals = lib
            .program
            .as_ref()
            .map(|p| p.globals.clone())
            .unwrap_or_default();
        let global_init = lib
            .program
            .as_ref()
            .filter(|p| p.global_init != u32::MAX)
            .map(|p| MethodHandle(p.global_init));
        let mut slab_by_handle: HashMap<MethodHandle, u32> = HashMap::new();
        if let Some(slab) = &lib.native_slab {
            for (index, entry) in slab.methods.iter().enumerate() {
                slab_by_handle.insert(entry.method, index as u32);
            }
        }
        let mut entries = Vec::new();
        for m in &lib.image.methods {
            let native = slab_by_handle.remove(&m.handle);
            let wbc = m
                .code
                .map(|c| WbcFallback::Local(c.method))
                .unwrap_or(WbcFallback::None);
            if native.is_some() || !matches!(wbc, WbcFallback::None) {
                entries.push(FallbackEntry { method: m.handle, native, wbc });
            }
        }
        if !slab_by_handle.is_empty() {
            return Err(VmModuleError::BadImage(format!(
                "native slab references method(s) absent from image: {:?}",
                slab_by_handle.keys().map(|h| h.0).collect::<Vec<_>>()
            )));
        }
        let fallback = MethodFallbackTable { entries };
        let mode = if lib.native_slab.is_some() {
            ExecutionMode::Hybrid
        } else {
            ExecutionMode::Wbc
        };
        fallback
            .validate(mode, lib.native_slab.as_ref())
            .map_err(VmModuleError::Slab)?;
        Ok(Self {
            target: lib.target,
            image: lib.image,
            code: lib.code,
            stackmaps: lib.stackmaps,
            source: lib.source,
            symbols,
            program: lib.program,
            globals,
            global_init,
            native_slab: lib.native_slab,
            fallback,
            exports,
        })
    }

    pub fn program(&self) -> Option<&crate::hybrid::program::WbcProgram> {
        self.program.as_ref()
    }

    pub fn globals(&self) -> &[GlobalEntry] {
        &self.globals
    }

    pub fn global_init(&self) -> Option<MethodHandle> {
        self.global_init
    }

    pub fn native_slab(&self) -> Option<&NativeSlab> {
        self.native_slab.as_ref()
    }

    pub fn fallback_table(&self) -> &MethodFallbackTable {
        &self.fallback
    }

    pub fn image(&self) -> &WangImage {
        &self.image
    }

    pub fn code(&self) -> &CodeUnit {
        &self.code
    }

    pub fn target(&self) -> ArchiveTarget {
        self.target
    }

    pub fn stackmaps(&self) -> &[StackMap] {
        &self.stackmaps
    }

    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    pub fn generation(&self) -> u32 {
        self.image.generation
    }

    pub fn image_id(&self) -> u32 {
        self.image.image_id.0
    }

    pub fn symbols(&self) -> &LoadedSymbols {
        &self.symbols
    }

    pub fn export_names(&self) -> Vec<String> {
        self.exports.keys().cloned().collect()
    }

    pub fn find_export(&self, name: &str) -> Option<(MethodHandle, ExportKind)> {
        self.exports.get(name).copied()
    }

    /// 按导出名调用。
    pub fn call_export(
        &self,
        name: &str,
        args: &[BcValue],
        host: &mut dyn VmHost,
    ) -> Result<BcValue, VmModuleError> {
        let (handle, kind) = self
            .find_export(name)
            .ok_or_else(|| VmModuleError::ExportNotFound(name.to_string()))?;
        if kind == ExportKind::Type {
            return Err(VmModuleError::ExportNotMethod(name.to_string()));
        }
        self.call_method(handle, args, host)
    }

    /// 按方法句柄调用。
    pub fn call_method(
        &self,
        handle: MethodHandle,
        args: &[BcValue],
        host: &mut dyn VmHost,
    ) -> Result<BcValue, VmModuleError> {
        let method = self
            .image
            .method_by_handle(handle)
            .ok_or(VmModuleError::UnboundMethod(handle))?;
        if method.flags.contains(crate::hybrid::image::MethodFlags::SOURCE_ONLY) {
            return Err(VmModuleError::SourceOnlyMethod(handle));
        }
        let code_ref = method.code.ok_or(VmModuleError::NoCode(handle))?;
        let method_index = code_ref.method as usize;
        let mc = self
            .code
            .methods
            .get(method_index)
            .ok_or(VmModuleError::BadImage(format!("code index {method_index} missing")))?;
        if args.len() != mc.sig.params.len() {
            return Err(VmModuleError::ArgCountMismatch {
                expected: mc.sig.params.len(),
                found: args.len(),
            });
        }
        for (arg, expected) in args.iter().zip(mc.sig.params.iter()) {
            if bc_reg_type(*arg) != *expected {
                return Err(VmModuleError::TypeFault {
                    expected: *expected,
                    found: bc_reg_type(*arg),
                });
            }
        }

        // 验证上下文由镜像符号表填充：外部方法签名、字段静态类型全部来自本库镜像；
        // 验证器遇到符号表之外的 CallNative / GetField / SetField 即拒绝装载。
        let ctx = VerifyContext {
            natives: &self.symbols.natives,
            fields: &self.symbols.fields,
        };
        let method_codes: HashMap<MethodHandle, u32> = self
            .image
            .methods
            .iter()
            .filter_map(|m| m.code.map(|c| (m.handle, c.method)))
            .collect();
        crate::hybrid::bytecode::run_with_methods(
            &self.code,
            method_index,
            args,
            host,
            &ctx,
            &method_codes,
        )
        .map_err(map_run_err)
    }
}

fn bc_reg_type(v: BcValue) -> RegType {
    match v {
        BcValue::I32(_) => RegType::I32,
        BcValue::I64(_) => RegType::I64,
        BcValue::F64(_) => RegType::F64,
        BcValue::Bool(_) => RegType::Bool,
        BcValue::Ref(_) => RegType::Ref,
    }
}

fn map_run_err(e: VmError) -> VmModuleError {
    match e {
        VmError::TypeFault { expected, found } => VmModuleError::TypeFault { expected, found },
        VmError::ArgCountMismatch { expected, found } => {
            VmModuleError::ArgCountMismatch { expected, found }
        }
        VmError::Bytecode(b) => VmModuleError::Verify(b),
        other => VmModuleError::Run(other),
    }
}

// ------------------------- 全局变量存储 -------------------------

fn global_reg_type(code: u8) -> Option<RegType> {
    Some(match code {
        0 => RegType::I32,
        1 => RegType::I64,
        2 => RegType::F64,
        3 => RegType::Ref,
        _ => return None,
    })
}

fn default_global_value(ty: RegType) -> BcValue {
    match ty {
        RegType::I32 => BcValue::I32(0),
        RegType::I64 => BcValue::I64(0),
        RegType::F64 => BcValue::F64(0.0),
        RegType::Bool => BcValue::I64(0),
        RegType::Ref | RegType::Void => BcValue::Ref(0),
    }
}

/// 每个已加载代库的全局变量槽位状态。
#[derive(Debug, Clone)]
pub(crate) struct GlobalStorage {
    slots: Vec<BcValue>,
    kinds: Vec<RegType>,
}

impl GlobalStorage {
    pub(crate) fn from_entries(entries: &[GlobalEntry]) -> Self {
        let mut storage = Self {
            slots: Vec::with_capacity(entries.len()),
            kinds: Vec::with_capacity(entries.len()),
        };
        for g in entries {
            let ty = global_reg_type(g.reg_type).unwrap_or(RegType::Ref);
            storage.slots.push(default_global_value(ty));
            storage.kinds.push(ty);
        }
        storage
    }

    pub(crate) fn get(&self, slot: u32, expected: RegType) -> Result<BcValue, VmError> {
        let index = slot as usize;
        let kind = *self
            .kinds
            .get(index)
            .ok_or_else(|| VmError::Native(format!("WBC global slot {slot} does not exist")))?;
        if kind != expected && !(matches!(kind, RegType::I64) && matches!(expected, RegType::Bool)) {
            return Err(VmError::TypeFault {
                expected,
                found: kind,
            });
        }
        Ok(self.slots[index])
    }

    pub(crate) fn set(&mut self, slot: u32, value: BcValue) -> Result<(), VmError> {
        let index = slot as usize;
        let kind = *self
            .kinds
            .get(index)
            .ok_or_else(|| VmError::Native(format!("WBC global slot {slot} does not exist")))?;
        let found = match value {
            BcValue::I32(_) => RegType::I32,
            BcValue::I64(_) => RegType::I64,
            BcValue::F64(_) => RegType::F64,
            BcValue::Bool(_) => RegType::Bool,
            BcValue::Ref(_) => RegType::Ref,
        };
        if kind != found && !(matches!(kind, RegType::I64) && matches!(found, RegType::Bool)) {
            return Err(VmError::TypeFault {
                expected: kind,
                found,
            });
        }
        self.slots[index] = value;
        Ok(())
    }

    /// 热更新时按逻辑模块路径 + 名称保留标记为 `hot` 且类型一致的全局值。
    /// 类型冲突必须拒绝候选，而不是静默丢弃状态。
    fn copy_hot_from(
        &mut self,
        old: &GlobalStorage,
        old_lib: &LoadedLib,
        new_lib: &LoadedLib,
    ) -> Result<(), VmModuleError> {
        let module_name = |lib: &LoadedLib, module: u32| -> Option<String> {
            lib.program()
                .and_then(|program| program.modules.iter().find(|entry| entry.id == module))
                .map(|entry| entry.name.clone())
                .or_else(|| {
                    lib.symbols()
                        .type_def(TypeHandle(module))
                        .map(|def| def.name.clone())
                })
        };
        for new in new_lib.globals() {
            if !new.hot {
                continue;
            }
            let Some(new_module) = module_name(new_lib, new.module) else { continue };
            let Some(old_entry) = old_lib.globals().iter().find(|o| {
                o.hot
                    && o.name == new.name
                    && module_name(old_lib, o.module).as_deref() == Some(new_module.as_str())
            }) else {
                continue;
            };
            if old_entry.reg_type != new.reg_type {
                return Err(VmModuleError::BadImage(format!(
                    "E_HOT_SCHEMA_INCOMPATIBLE: hot global `{new_module}::{}` type changed",
                    new.name
                )));
            }
            let old_slot = old_entry.slot as usize;
            let new_slot = new.slot as usize;
            if let (Some(&value), Some(&kind)) = (old.slots.get(old_slot), old.kinds.get(old_slot)) {
                if new_slot >= self.slots.len() || self.kinds[new_slot] != kind {
                    return Err(VmModuleError::BadImage(format!(
                        "E_HOT_SCHEMA_INCOMPATIBLE: hot global `{new_module}::{}` slot type changed",
                        new.name
                    )));
                }
                self.slots[new_slot] = value;
            }
        }
        Ok(())
    }
}

// ------------------------- 宿主适配 -------------------------

/// 真实 [`VmHost`] 适配：操作主 VM 堆对象/字段表，外部原生方法经注册表闭包回跳。
/// Shared mailbox for validated WBC replacement images.
pub type WbcReloadSlot = Arc<Mutex<Option<Vec<u8>>>>;

pub struct HybridHost<'a> {
    handles: &'a mut HostHandleTable,
    natives: Option<Arc<Mutex<HashMap<MethodHandle, RegisteredNative>>>>,
    symbols: Option<&'a LoadedSymbols>,
    /// 与主调用及同代 worker 共享的全局槽位状态。
    globals: Option<Arc<Mutex<GlobalStorage>>>,
    host_args: Option<Arc<Vec<String>>>,
    reload_slot: Option<WbcReloadSlot>,
    /// 网络/WS 句柄注册表，与 WBC 宿主同代存活。
    net: Option<NetRegistryArc>,
}

impl<'a> HybridHost<'a> {
    pub fn new(
        handles: &'a mut HostHandleTable,
        natives: Option<Arc<Mutex<HashMap<MethodHandle, RegisteredNative>>>>,
        symbols: Option<&'a LoadedSymbols>,
    ) -> Self {
        Self {
            handles,
            natives,
            symbols,
            globals: None,
            host_args: None,
            reload_slot: None,
            net: None,
        }
    }

    pub(crate) fn with_net(mut self, net: Option<NetRegistryArc>) -> Self {
        self.net = net;
        self
    }

    pub(crate) fn with_reload_slot(mut self, slot: Option<WbcReloadSlot>) -> Self {
        self.reload_slot = slot;
        self
    }

    pub(crate) fn with_host_args(mut self, args: Option<Arc<Vec<String>>>) -> Self {
        self.host_args = args;
        self
    }

    pub(crate) fn new_with_globals(
        handles: &'a mut HostHandleTable,
        natives: Option<Arc<Mutex<HashMap<MethodHandle, RegisteredNative>>>>,
        symbols: Option<&'a LoadedSymbols>,
        globals: Option<Arc<Mutex<GlobalStorage>>>,
    ) -> Self {
        Self {
            handles,
            natives,
            symbols,
            globals,
            host_args: None,
            reload_slot: None,
            net: None,
        }
    }

    fn default_field_value(ty: RegType) -> HostValue {
        match ty {
            RegType::I32 => HostValue::Int(0),
            RegType::I64 => HostValue::Int(0),
            RegType::F64 => HostValue::Float(0.0),
            RegType::Bool => HostValue::Bool(false),
            RegType::Ref | RegType::Void => HostValue::Void,
        }
    }
}

fn seq_index(
    coll: &HostValue,
    builtin: u32,
    index: i64,
) -> Result<HostValue, VmError> {
    let len = match coll {
        HostValue::Array(items) | HostValue::List(items) | HostValue::Set(items) => {
            items.borrow().len()
        }
        HostValue::Queue(items) => items.borrow().len(),
        _ => {
            return Err(VmError::Native(format!(
                "WBC builtin {builtin} arg 0: expected array/list/queue"
            )))
        }
    };
    if index < 0 || index as usize >= len {
        return Err(VmError::Native(format!(
            "WBC builtin {builtin} index {index} out of bounds (length {len})"
        )));
    }
    let index = index as usize;
    Ok(match coll {
        HostValue::Array(items) | HostValue::List(items) | HostValue::Set(items) => {
            items.borrow()[index].clone()
        }
        HostValue::Queue(items) => items.borrow()[index].clone(),
        _ => unreachable!(),
    })
}

fn seq_index_mut<'a>(
    coll: &'a HostValue,
    builtin: u32,
    index: i64,
) -> Result<std::cell::RefMut<'a, HostValue>, VmError> {
    let items = match coll {
        HostValue::Array(items) | HostValue::List(items) => items,
        _ => {
            return Err(VmError::Native(format!(
                "WBC builtin {builtin} arg 0: expected array/list"
            )))
        }
    };
    let len = items.borrow().len();
    if index < 0 || index as usize >= len {
        return Err(VmError::Native(format!(
            "WBC builtin {builtin} set index {index} out of bounds (length {len})"
        )));
    }
    Ok(std::cell::RefMut::map(items.borrow_mut(), |v| {
        &mut v[index as usize]
    }))
}

fn pop_or_get_result(
    builtin: u32,
    handles: &mut HostHandleTable,
    item: HostValue,
) -> Result<BcValue, VmError> {
    match builtin {
        BUILTIN_SEQ_POP_REF | BUILTIN_SEQ_GET_REF => {
            Ok(BcValue::Ref(handles.insert(item, TypeHandle(0))))
        }
        BUILTIN_SEQ_POP_I32 | BUILTIN_SEQ_GET_I32 => match item {
            HostValue::Int(v) => Ok(BcValue::I32(v as i32)),
            HostValue::UInt(v) => Ok(BcValue::I32(v as i32)),
            _ => Err(VmError::Native(format!(
                "WBC builtin {builtin}: expected integer element"
            ))),
        },
        BUILTIN_SEQ_POP_I64 | BUILTIN_SEQ_GET_I64 => match item {
            HostValue::Int(v) => Ok(BcValue::I64(v)),
            HostValue::UInt(v) => Ok(BcValue::I64(v as i64)),
            _ => Err(VmError::Native(format!(
                "WBC builtin {builtin}: expected integer element"
            ))),
        },
        BUILTIN_SEQ_POP_F64 | BUILTIN_SEQ_GET_F64 => match item {
            HostValue::Float(v) => Ok(BcValue::F64(v)),
            _ => Err(VmError::Native(format!(
                "WBC builtin {builtin}: expected f64 element"
            ))),
        },
        BUILTIN_SEQ_POP_BOOL | BUILTIN_SEQ_GET_BOOL => match item {
            HostValue::Bool(v) => Ok(BcValue::I64(i64::from(v))),
            HostValue::Int(v) => Ok(BcValue::I64(i64::from(v != 0))),
            _ => Err(VmError::Native(format!(
                "WBC builtin {builtin}: expected bool element"
            ))),
        },
        _ => unreachable!(),
    }
}

fn serde_yaml_to_json(yaml: serde_yaml::Value) -> Result<serde_json::Value, VmError> {
    use serde_json::{Map as JsonMap, Number as JsonNumber, Value as JsonValue};
    Ok(match yaml {
        serde_yaml::Value::Null => JsonValue::Null,
        serde_yaml::Value::Bool(b) => JsonValue::Bool(b),
        serde_yaml::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                JsonValue::Number(JsonNumber::from(i))
            } else if let Some(u) = n.as_u64() {
                JsonValue::Number(JsonNumber::from(u))
            } else if let Some(f) = n.as_f64() {
                JsonValue::Number(JsonNumber::from_f64(f).ok_or_else(|| {
                    VmError::Native("cannot convert non-finite yaml number".into())
                })?)
            } else {
                return Err(VmError::Native("unsupported yaml number".into()));
            }
        }
        serde_yaml::Value::String(s) => JsonValue::String(s),
        serde_yaml::Value::Sequence(items) => JsonValue::Array(
            items
                .into_iter()
                .map(serde_yaml_to_json)
                .collect::<Result<Vec<_>, _>>()?,
        ),
        serde_yaml::Value::Mapping(map) => {
            let mut out = JsonMap::new();
            for (k, v) in map {
                let key = match k {
                    serde_yaml::Value::String(s) => s,
                    other => serde_yaml::to_string(&other)
                        .map_err(|e| VmError::Native(format!("cannot convert yaml key: {e}")))?
                        .trim()
                        .to_string(),
                };
                out.insert(key, serde_yaml_to_json(v)?);
            }
            JsonValue::Object(out)
        }
        serde_yaml::Value::Tagged(t) => serde_yaml_to_json(t.value)?,
    })
}

fn typed_elem_to_host(
    value: &BcValue,
    handles: &HostHandleTable,
    tag: u32,
) -> Result<HostValue, VmError> {
    Ok(match tag {
        0 => match value {
            BcValue::Ref(h) => handles
                .resolve(*h)
                .cloned()
                .ok_or_else(|| VmError::Native("invalid reference handle".into()))?,
            _ => return Err(VmError::Native("expected reference element".into())),
        },
        1 => match value {
            BcValue::I32(v) => HostValue::Int(*v as i64),
            BcValue::I64(v) => HostValue::Int(*v),
            _ => return Err(VmError::Native("expected i32 element".into())),
        },
        2 => match value {
            BcValue::I64(v) => HostValue::Int(*v),
            BcValue::I32(v) => HostValue::Int(*v as i64),
            _ => return Err(VmError::Native("expected i64 element".into())),
        },
        3 => match value {
            BcValue::F64(v) => HostValue::Float(*v),
            _ => return Err(VmError::Native("expected f64 element".into())),
        },
        4 => match value {
            BcValue::I64(v) => HostValue::Bool(*v != 0),
            BcValue::Bool(v) => HostValue::Bool(*v),
            BcValue::I32(v) => HostValue::Bool(*v != 0),
            _ => return Err(VmError::Native("expected bool element".into())),
        },
        _ => return Err(VmError::Native("unknown element tag".into())),
    })
}

fn typed_elem_to_bc(
    value: HostValue,
    handles: &mut HostHandleTable,
    tag: u32,
) -> Result<BcValue, VmError> {
    Ok(match tag {
        0 => BcValue::Ref(handles.insert(value, TypeHandle(0))),
        1 => match value {
            HostValue::Int(v) => BcValue::I32(v as i32),
            HostValue::UInt(v) => BcValue::I32(v as i32),
            _ => return Err(VmError::Native("map/set value is not integer".into())),
        },
        2 => match value {
            HostValue::Int(v) => BcValue::I64(v),
            HostValue::UInt(v) => BcValue::I64(v as i64),
            _ => return Err(VmError::Native("map/set value is not integer".into())),
        },
        3 => match value {
            HostValue::Float(v) => BcValue::F64(v),
            _ => return Err(VmError::Native("map/set value is not f64".into())),
        },
        4 => match value {
            HostValue::Bool(v) => BcValue::I64(i64::from(v)),
            HostValue::Int(v) => BcValue::I64(i64::from(v != 0)),
            _ => return Err(VmError::Native("map/set value is not bool".into())),
        },
        _ => return Err(VmError::Native("unknown element tag".into())),
    })
}

fn typed_collection_op(id: u32) -> Option<(u8, u32, u32)> {
    // kind: 0 map set, 1 map get, 2 map getor, 3 map has, 4 map remove,
    // 5 set add, 6 set has, 7 set remove
    let maps = [
        (BUILTIN_MAP_SET_BASE, 0u8),
        (BUILTIN_MAP_GET_BASE, 1),
        (BUILTIN_MAP_GETOR_BASE, 2),
        (BUILTIN_MAP_HAS_BASE, 3),
        (BUILTIN_MAP_REMOVE_BASE, 4),
    ];
    for (base, kind) in maps {
        if id >= base && id < base + 25 {
            let combo = (id - base) as usize;
            return Some((kind, (combo / 5) as u32, (combo % 5) as u32));
        }
    }
    let sets = [
        (BUILTIN_SET_ADD_BASE, 5u8),
        (BUILTIN_SET_HAS_BASE, 6),
        (BUILTIN_SET_REMOVE_BASE, 7),
    ];
    for (base, kind) in sets {
        if id >= base && id < base + 5 {
            let tag = id - base;
            return Some((kind, tag, tag));
        }
    }
    None
}

impl VmHost for HybridHost<'_> {
    fn call_native(
        &mut self,
        method: MethodHandle,
        args: &[BcValue],
    ) -> Result<BcValue, VmError> {
        let Some(natives) = self.natives.as_ref() else {
            return Err(VmError::Native(format!(
                "hybrid host: native trampoline not installed for method {}",
                method.0
            )));
        };
        let mut natives = natives.lock().map_err(|_| {
            VmError::Native("hybrid host: native registry lock poisoned".into())
        })?;
        let Some(native) = natives.get_mut(&method) else {
            return Err(VmError::Native(format!(
                "hybrid host: no registered native for method {}",
                method.0
            )));
        };
        (native.call)(args, self.handles)
    }

    fn spawn_task(
        &mut self,
        method: u64,
        args: Vec<BcValue>,
        token: Option<u64>,
        unit: &CodeUnit,
        method_codes: &HashMap<MethodHandle, u32>,
    ) -> Option<u64> {
        let symbols = self.symbols?.clone();
        let globals = self.globals.clone();
        let host_args = self.host_args.clone();
        let natives = self.natives.clone();
        let net = self.net.clone();
        let unit = unit.clone();
        let method_codes = method_codes.clone();
        let Some(&local) = method_codes.get(&MethodHandle(method as u32)) else {
            return None;
        };
        enum WorkerInput {
            Scalar(BcValue),
            Null,
            Shared(crate::interp::SendValue),
        }
        let mut worker_inputs = Vec::with_capacity(args.len());
        for arg in &args {
            match arg {
                BcValue::Ref(0) => worker_inputs.push(WorkerInput::Null),
                BcValue::Ref(handle)
                    if matches!(
                        (handle >> 32) as u32,
                        WBC_CHANNEL_HANDLE_TAG | 0xFFFF_FFFE | 0xFFFF_FFFF
                    ) =>
                {
                    // Channel/cancellation/task handles live in process-wide
                    // tables and keep their exact identity across worker threads.
                    worker_inputs.push(WorkerInput::Scalar(BcValue::Ref(*handle)));
                }
                BcValue::Ref(handle) => {
                    let value = self.handles.resolve(*handle)?;
                    let shared = crate::interp::SendValue::from_value(value).ok()?;
                    worker_inputs.push(WorkerInput::Shared(shared));
                }
                scalar => worker_inputs.push(WorkerInput::Scalar(*scalar)),
            }
        }
        Some(crate::hybrid::bytecode::spawn_wbc_task_with(
            method,
            args,
            token,
            move || {
                let mut handles = HostHandleTable::default();
                let worker_args: Vec<BcValue> = worker_inputs
                    .into_iter()
                    .map(|input| match input {
                        WorkerInput::Scalar(value) => value,
                        WorkerInput::Null => BcValue::Ref(0),
                        WorkerInput::Shared(shared) => {
                            BcValue::Ref(handles.insert(shared.into_value(), TypeHandle(0)))
                        }
                    })
                    .collect();
                let natives_map = HashMap::new();
                let fields = HashMap::new();
                let ctx = VerifyContext { natives: &natives_map, fields: &fields };
                let mut host = HybridHost::new_with_globals(
                    &mut handles,
                    natives.clone(),
                    Some(&symbols),
                    globals.clone(),
                )
                .with_host_args(host_args.clone())
                .with_net(net.clone());
                crate::hybrid::bytecode::run_worker_method(
                    &unit,
                    local as usize,
                    &worker_args,
                    &mut host,
                    &ctx,
                    &method_codes,
                )
            },
        ))
    }

    fn resolve_virtual(
        &mut self,
        receiver: &BcValue,
        method: MethodHandle,
    ) -> Result<MethodHandle, VmError> {
        let BcValue::Ref(h) = receiver else {
            return Err(VmError::TypeFault {
                expected: RegType::Ref,
                found: receiver.reg_type(),
            });
        };
        let mut ty = self.handles.type_of(*h).unwrap_or(TypeHandle(0));
        if ty.0 == 0 {
            let name = match self.handles.resolve(*h) {
                Some(HostValue::Obj(obj)) => Some(obj.borrow().name.clone()),
                _ => None,
            };
            if let (Some(symbols), Some(name)) = (self.symbols, name) {
                if let Some(found) = symbols.type_by_name(&name) {
                    ty = found;
                }
            }
        }
        let symbols = self.symbols.ok_or_else(|| {
            VmError::Native("hybrid host: virtual dispatch requires image symbols".into())
        })?;
        symbols.resolve_virtual(ty, method)
    }

    fn new_object(&mut self, ty: TypeHandle) -> Result<u64, VmError> {
        let def = self
            .symbols
            .and_then(|s| s.type_def(ty))
            .ok_or_else(|| VmError::Native(format!("unknown type handle {}", ty.0)))?;
        if def.kind == TypeKind::Struct {
            return Ok(self.handles.insert(HostValue::Record([0u32; 4]), ty));
        }
        let fields = def
            .fields
            .iter()
            .map(|f| {
                let reg = type_ref_to_reg(&f.ty);
                (f.name.clone(), Self::default_field_value(reg))
            })
            .collect();
        let obj = Obj {
            key: def.name.clone(),
            name: def.name.clone(),
            fields,
        };
        let handle = self.handles.insert(HostValue::obj(obj), ty);
        Ok(handle)
    }

    fn get_field(&mut self, object: u64, field: FieldHandle) -> Result<BcValue, VmError> {
        let field_ty = self
            .symbols
            .and_then(|s| s.field_type(field))
            .unwrap_or(RegType::Ref);
        let (_, name) = self
            .symbols
            .and_then(|s| s.field_name(field))
            .ok_or_else(|| VmError::Native(format!("unknown field handle {}", field.0)))?
            .clone();
        let slot = {
            let value = self
                .handles
                .resolve(object)
                .ok_or(VmError::NullReference)?;
            match value {
                HostValue::Obj(obj) => obj
                    .borrow()
                    .get(&name)
                    .cloned()
                    .ok_or_else(|| VmError::Native(format!("object has no field `{name}`")))?,
                HostValue::Record(bits) => {
                    let symbols = self
                        .symbols
                        .ok_or_else(|| VmError::Native("record field access requires symbols".into()))?;
                    let field_def = field_def_for(symbols, field)?;
                    if matches!(field_def.ty, TypeRef::FixedArray(..)) {
                        return Err(VmError::Native("inline array requires a checked index".into()));
                    }
                    let words = field_words(&field_def)?;
                    unpack_typed_record(bits, &field_def.ty, words, symbols)?
                }
                _ => {
                    return Err(VmError::Native(
                        "field access is only supported on object references".into(),
                    ))
                }
            }
        };
        Ok(host_field_to_bc(slot, field_ty, self.handles))
    }

    fn set_field(
        &mut self,
        object: u64,
        field: FieldHandle,
        value: BcValue,
    ) -> Result<(), VmError> {
        let (_, name) = self
            .symbols
            .and_then(|s| s.field_name(field))
            .ok_or_else(|| VmError::Native(format!("unknown field handle {}", field.0)))?
            .clone();
        let is_record = matches!(
            self.handles.resolve(object),
            Some(HostValue::Record(_))
        );
        let record_write = if is_record {
            let symbols = self
                .symbols
                .ok_or_else(|| VmError::Native("record field write requires symbols".into()))?;
            let field_def = field_def_for(symbols, field)?;
            if matches!(field_def.ty, TypeRef::FixedArray(..)) {
                return Err(VmError::Native("inline array requires a checked index".into()));
            }
            let host = bc_to_typed_host(value, &field_def.ty, self.handles)?;
            Some((field_def, host))
        } else {
            None
        };
        let class_value = if is_record {
            None
        } else {
            Some(bc_to_host(value, self.handles))
        };
        let slot = self
            .handles
            .resolve_mut(object)
            .ok_or(VmError::NullReference)?;
        match slot {
            HostValue::Obj(obj) => {
                let host_value = class_value
                    .ok_or_else(|| VmError::Native("object field write expected object receiver".into()))?;
                let mut borrow = obj.borrow_mut();
                if let Some(existing) = borrow.get_mut(&name) {
                    *existing = host_value;
                } else {
                    borrow.fields.push((name.clone(), host_value));
                }
            }
            HostValue::Record(bits) => {
                let symbols = self
                    .symbols
                    .ok_or_else(|| VmError::Native("record field write requires symbols".into()))?;
                let (field_def, host_value) = record_write.ok_or_else(|| {
                    VmError::Native("record field write expected record receiver".into())
                })?;
                let words = field_words(&field_def)?;
                pack_typed_record(bits, &field_def.ty, words, host_value, symbols)?;
            }
            _ => {
                return Err(VmError::Native(
                    "field access is only supported on object references".into(),
                ))
            }
        }
        Ok(())
    }

    fn intern_string(&mut self, value: &str) -> Result<u64, VmError> {
        Ok(self.handles.intern_string(value))
    }

    fn intern_bytes(&mut self, value: &[u8]) -> Result<u64, VmError> {
        Ok(self
            .handles
            .insert(HostValue::bytes(value.to_vec()), TypeHandle(0)))
    }

    fn call_builtin(&mut self, builtin: u32, args: &[BcValue]) -> Result<BcValue, VmError> {
        let symbols = self.symbols;
        let host_args = self.host_args.clone();
        let handles = &mut *self.handles;
        let ref_arg = |handles: &HostHandleTable, i: usize| -> Result<HostValue, VmError> {
            let Some(BcValue::Ref(h)) = args.get(i) else {
                return Err(VmError::Native(format!(
                    "WBC builtin {builtin} arg {i}: expected ref"
                )));
            };
            handles
                .resolve(*h)
                .cloned()
                .ok_or_else(|| VmError::Native(format!("WBC builtin {builtin}: invalid handle")))
        };
        let str_arg = |handles: &HostHandleTable, i: usize| -> Result<Rc<str>, VmError> {
            match ref_arg(handles, i)? {
                HostValue::Str(s) => Ok(s),
                _ => Err(VmError::Native(format!(
                    "WBC builtin {builtin} arg {i}: expected string"
                ))),
            }
        };
        let int_arg = |i: usize| -> Result<i64, VmError> {
            match args.get(i) {
                Some(BcValue::I32(v)) => Ok(*v as i64),
                Some(BcValue::I64(v)) => Ok(*v),
                _ => Err(VmError::Native(format!(
                    "WBC builtin {builtin} arg {i}: expected integer"
                ))),
            }
        };
        let ret_str = |handles: &mut HostHandleTable, s: String| -> BcValue {
            BcValue::Ref(handles.intern_string(&s))
        };
        let ret_value = |handles: &mut HostHandleTable, v: HostValue| -> BcValue {
            BcValue::Ref(handles.insert(v, TypeHandle(0)))
        };
        let json_arg = |handles: &HostHandleTable, i: usize| -> Result<Rc<RefCell<serde_json::Value>>, VmError> {
            match ref_arg(handles, i)? {
                HostValue::Json(j) => Ok(j),
                _ => Err(VmError::Native(format!(
                    "WBC builtin {builtin} arg {i}: expected json"
                ))),
            }
        };
        let ret_json = |handles: &mut HostHandleTable, v: serde_json::Value| -> BcValue {
            BcValue::Ref(handles.insert(HostValue::json(v), TypeHandle(0)))
        };
        match builtin {
            BUILTIN_STRING_LEN => {
                let s = str_arg(handles, 0)?;
                Ok(BcValue::I32(crate::simd_bytes::count_utf8_chars(s.as_bytes()) as i32))
            }
            BUILTIN_STRING_CONCAT => {
                let a = str_arg(handles, 0)?;
                let b = str_arg(handles, 1)?;
                Ok(ret_str(handles, format!("{a}{b}")))
            }
            BUILTIN_STRING_CONTAINS => {
                let s = str_arg(handles, 0)?;
                let needle = str_arg(handles, 1)?;
                Ok(BcValue::I64(i64::from(
                    crate::simd_bytes::find_subslice(s.as_bytes(), needle.as_bytes()).is_some(),
                )))
            }
            BUILTIN_REF_EQUALS => {
                let left = ref_arg(handles, 0)?;
                let right = ref_arg(handles, 1)?;
                Ok(BcValue::I64(i64::from(values_equal(&left, &right))))
            }
            BUILTIN_STRING_EQUALS => {
                let a = str_arg(handles, 0)?;
                let b = str_arg(handles, 1)?;
                Ok(BcValue::I64(i64::from(a == b)))
            }
            BUILTIN_REFLECT_TYPE_OF => {
                let value = ref_arg(handles, 0)?;
                Ok(ret_str(handles, value.type_name()))
            }
            id if (BUILTIN_ASSERT_BOOL..=BUILTIN_PANIC).contains(&id) => {
                match id {
                    BUILTIN_ASSERT_BOOL => {
                        let ok = match args.first() {
                            Some(BcValue::I64(v)) => *v != 0,
                            Some(BcValue::I32(v)) => *v != 0,
                            Some(BcValue::Bool(v)) => *v,
                            _ => return Err(VmError::Native("Assert expects a bool".into())),
                        };
                        if !ok {
                            return Err(VmError::Native("assertion failed".into()));
                        }
                        Ok(BcValue::I64(0))
                    }
                    id if (BUILTIN_ASSERT_EQ_BOOL..=BUILTIN_ASSERT_NE_REF).contains(&id) => {
                        let negative = id >= BUILTIN_ASSERT_NE_BOOL;
                        let (equal, label) = match id {
                            BUILTIN_ASSERT_EQ_BOOL | BUILTIN_ASSERT_NE_BOOL => {
                                let left = match args.first() {
                                    Some(BcValue::I64(v)) => *v != 0,
                                    Some(BcValue::I32(v)) => *v != 0,
                                    Some(BcValue::Bool(v)) => *v,
                                    _ => return Err(VmError::Native("AssertEq expects bool".into())),
                                };
                                let right = match args.get(1) {
                                    Some(BcValue::I64(v)) => *v != 0,
                                    Some(BcValue::I32(v)) => *v != 0,
                                    Some(BcValue::Bool(v)) => *v,
                                    _ => return Err(VmError::Native("AssertEq expects bool".into())),
                                };
                                (left == right, format!("{left} vs {right}"))
                            }
                            BUILTIN_ASSERT_EQ_I32 | BUILTIN_ASSERT_NE_I32 => {
                                let left = int_arg(0)? as i32;
                                let right = int_arg(1)? as i32;
                                (left == right, format!("{left} vs {right}"))
                            }
                            BUILTIN_ASSERT_EQ_I64 | BUILTIN_ASSERT_NE_I64 => {
                                let left = int_arg(0)?;
                                let right = int_arg(1)?;
                                (left == right, format!("{left} vs {right}"))
                            }
                            BUILTIN_ASSERT_EQ_F64 | BUILTIN_ASSERT_NE_F64 => {
                                let left = match args.first() {
                                    Some(BcValue::F64(v)) => *v,
                                    _ => return Err(VmError::Native("AssertEq expects f64".into())),
                                };
                                let right = match args.get(1) {
                                    Some(BcValue::F64(v)) => *v,
                                    _ => return Err(VmError::Native("AssertEq expects f64".into())),
                                };
                                (left == right, format!("{left} vs {right}"))
                            }
                            BUILTIN_ASSERT_EQ_REF | BUILTIN_ASSERT_NE_REF => {
                                let left = ref_arg(handles, 0)?;
                                let right = ref_arg(handles, 1)?;
                                (values_equal(&left, &right), format!("{left:?} vs {right:?}"))
                            }
                            _ => unreachable!(),
                        };
                        let passed = if negative { !equal } else { equal };
                        if !passed {
                            return Err(VmError::Native(format!(
                                "assertion failed: {label}"
                            )));
                        }
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_IO_PRINT => {
                        let text = str_arg(handles, 0)?;
                        print!("{text}");
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_IO_PRINTLN => {
                        let text = str_arg(handles, 0)?;
                        println!("{text}");
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_IO_EPRINTLN => {
                        let text = str_arg(handles, 0)?;
                        eprintln!("{text}");
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_IO_FLUSH => {
                        use std::io::Write as _;
                        let _ = std::io::stdout().flush();
                        let _ = std::io::stderr().flush();
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_REFLECT_IS_TYPE => {
                        let value = if matches!(args.first(), Some(BcValue::Ref(0))) {
                            HostValue::Void
                        } else {
                            ref_arg(handles, 0)?
                        };
                        let target = str_arg(handles, 1)?;
                        if target.as_ref() == "Any" || value.type_name() == target.as_ref() {
                            return Ok(BcValue::I64(1));
                        }
                        let mut matches = false;
                        if let HostValue::Obj(obj) = &value {
                            let borrowed = obj.borrow();
                            if borrowed.key == target.as_ref() || borrowed.name == target.as_ref() {
                                matches = true;
                            }
                            if !matches {
                                if let Some(symbols) = symbols {
                                    if let Some(target_handle) = symbols.type_by_name(&target) {
                                        if let Some(actual_handle) = symbols
                                            .type_by_name(&borrowed.name)
                                            .or_else(|| symbols.type_by_name(&borrowed.key))
                                        {
                                            if let Some(def) = symbols.type_def(actual_handle) {
                                                matches = def.interfaces.contains(&target_handle)
                                                    || def.name == target.as_ref();
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        Ok(BcValue::I64(i64::from(matches)))
                    }
                    BUILTIN_MATH_RANDOM => {
                        use std::sync::atomic::{AtomicU64, Ordering};
                        static SEED: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
                        let mut x = SEED.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
                        x ^= x >> 12;
                        x ^= x << 25;
                        x ^= x >> 27;
                        let r = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
                        let value = f64::from_bits(0x3FF0_0000_0000_0000 | (r >> 12)) - 1.0;
                        Ok(BcValue::F64(value))
                    }
                    BUILTIN_TIME_NOW_MS => {
                        let ms = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis() as i64)
                            .unwrap_or(0);
                        Ok(BcValue::I64(ms))
                    }
                    BUILTIN_TIME_NOW_US => {
                        let us = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_micros() as i64)
                            .unwrap_or(0);
                        Ok(BcValue::I64(us))
                    }
                    BUILTIN_TIME_SLEEP_MS => {
                        let ms = int_arg(0)?;
                        if ms > 0 {
                            std::thread::sleep(std::time::Duration::from_millis(ms as u64));
                        }
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_THREAD_ID => Ok(BcValue::I64(1)),
                    BUILTIN_THREAD_AVAILABLE_PARALLELISM => {
                        let n = std::thread::available_parallelism()
                            .map(|n| n.get() as i64)
                            .unwrap_or(1);
                        Ok(BcValue::I64(n))
                    }
                    BUILTIN_THREAD_YIELD_NOW => {
                        std::thread::yield_now();
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_CRYPTO_HEX_ENCODE => {
                        let value = ref_arg(handles, 0)?;
                        let raw: Vec<u8> = match &value {
                            HostValue::Str(s) => s.as_bytes().to_vec(),
                            HostValue::Bytes(b) => b.borrow().clone(),
                            HostValue::MemView(m) => {
                                check_memview(m)?;
                                m.data.borrow()[m.offset..m.offset + m.len].to_vec()
                            }
                            _ => {
                                return Err(VmError::Native(
                                    "Crypto.HexEncode expects string, byte[] or memview".into(),
                                ))
                            }
                        };
                        Ok(ret_str(handles, hex::encode(raw)))
                    }
                    BUILTIN_CRYPTO_HEX_DECODE_BYTES => {
                        let text = str_arg(handles, 0)?;
                        let bytes = hex::decode(text.trim())
                            .map_err(|e| VmError::Native(format!("Crypto.HexDecodeBytes: {e}")))?;
                        Ok(ret_value(handles, HostValue::bytes(bytes)))
                    }
                    BUILTIN_BYTES_TRY_GROW => {
                        let owner = match ref_arg(handles, 0)? {
                            HostValue::Bytes(owner) => owner,
                            _ => return Err(VmError::Native("Bytes.TryGrow expects byte[]".into())),
                        };
                        let length = int_arg(1)?;
                        if !(0..=i64::from(i32::MAX)).contains(&length) {
                            return Ok(BcValue::I64(0));
                        }
                        let end = length as usize;
                        let old_len = owner.borrow().len();
                        let ok = {
                            let mut data = owner.borrow_mut();
                            if end <= data.len() {
                                end == data.len()
                            } else {
                                let mut next = Vec::new();
                                if next.try_reserve_exact(end).is_err() {
                                    false
                                } else {
                                    next.extend_from_slice(&data);
                                    next.resize(end, 0);
                                    *data = next;
                                    true
                                }
                            }
                        };
                        if ok && end > old_len {
                            crate::value::bump_bytes_generation(&owner);
                        }
                        Ok(BcValue::I64(i64::from(ok)))
                    }
                    BUILTIN_BYTES_IS_VALID_UTF8 => {
                        let owner = match ref_arg(handles, 0)? {
                            HostValue::Bytes(owner) => owner,
                            _ => return Err(VmError::Native("Bytes.IsValidUtf8 expects byte[]".into())),
                        };
                        let ok = std::str::from_utf8(&owner.borrow()).is_ok();
                        Ok(BcValue::I64(i64::from(ok)))
                    }
                    BUILTIN_BYTES_SNAPSHOT_UTF8_WINDOW => {
                        let owner = match ref_arg(handles, 0)? {
                            HostValue::Bytes(owner) => owner,
                            _ => {
                                return Err(VmError::Native(
                                    "Bytes.SnapshotUtf8Window expects byte[]".into(),
                                ))
                            }
                        };
                        let start = int_arg(1)?;
                        let end = int_arg(2)?;
                        let data = owner.borrow();
                        if !(start >= 0 && end >= start && end - start <= i64::from(i32::MAX)) {
                            return Err(VmError::Native("read window range out of bounds".into()));
                        }
                        let window = data
                            .get(start as usize..end as usize)
                            .ok_or_else(|| VmError::Native("read window range out of bounds".into()))?;
                        let text = std::str::from_utf8(window).map_err(|e| {
                            VmError::Native(format!(
                                "bytes.as_string: invalid UTF-8 at byte {}",
                                e.valid_up_to()
                            ))
                        })?;
                        Ok(ret_str(handles, text.to_owned()))
                    }
                    BUILTIN_BYTES_TRY_GET_OPTION => {
                        use crate::types::{InlineSum, InlineVariant, SumPayload, SumWidth};
                        let owner = match ref_arg(handles, 0)? {
                            HostValue::Bytes(owner) => owner,
                            _ => {
                                return Err(VmError::Native(
                                    "Bytes.TryGetOption expects byte[]".into(),
                                ))
                            }
                        };
                        let index = int_arg(1)?;
                        let byte = usize::try_from(index)
                            .ok()
                            .and_then(|index| owner.borrow().get(index).copied());
                        let payload = byte.map(|byte| HostValue::UInt(u64::from(byte)));
                        let variant = if byte.is_some() {
                            InlineVariant::Some
                        } else {
                            InlineVariant::None
                        };
                        let layout = InlineSum::Option(SumPayload::Unsigned(SumWidth::W8));
                        let value = HostValue::sum_value(layout, variant, payload.as_ref())
                            .ok_or_else(|| VmError::Native("invalid option layout".into()))?;
                        Ok(ret_value(handles, value))
                    }
                    BUILTIN_PARSE_I32 => {
                        let text = str_arg(handles, 0)?;
                        let value = text
                            .trim()
                            .parse::<i32>()
                            .map_err(|_| VmError::Native(format!("cannot parse `{text}` as i32")))?;
                        Ok(BcValue::I32(value))
                    }
                    BUILTIN_PARSE_I64 => {
                        let text = str_arg(handles, 0)?;
                        let value = text
                            .trim()
                            .parse::<i64>()
                            .map_err(|_| VmError::Native(format!("cannot parse `{text}` as i64")))?;
                        Ok(BcValue::I64(value))
                    }
                    BUILTIN_PARSE_F64 => {
                        let text = str_arg(handles, 0)?;
                        let value = text
                            .trim()
                            .parse::<f64>()
                            .map_err(|_| VmError::Native(format!("cannot parse `{text}` as f64")))?;
                        Ok(BcValue::F64(value))
                    }
                    BUILTIN_PANIC => {
                        let text = str_arg(handles, 0)?;
                        Err(VmError::Native(text.to_string()))
                    }
                    _ => unreachable!(),
                }
            }
            BUILTIN_ANY_AS_I64 => {
                let Some(BcValue::Ref(h)) = args.first().copied() else {
                    return Err(VmError::Native("WBC any-to-i64 expects a reference".into()));
                };
                let value = if h == 0 {
                    HostValue::Void
                } else {
                    handles.resolve(h).cloned().unwrap_or(HostValue::Void)
                };
                let number = match value {
                    HostValue::Int(v) => v,
                    HostValue::UInt(v) => v as i64,
                    HostValue::Bool(v) => i64::from(v),
                    HostValue::Float(v) => v as i64,
                    other => {
                        return Err(VmError::Native(format!(
                            "cannot cast `{}` to int64",
                            other.type_name()
                        )))
                    }
                };
                Ok(BcValue::I64(number))
            }
            id if (BUILTIN_HOST_CALL_REF..=BUILTIN_HOST_CALL_F64).contains(&id) => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let op = str_arg(handles, 0)?.to_string();
                    let mut values = Vec::with_capacity(args.len().saturating_sub(1));
                    for value in args.iter().skip(1) {
                        values.push(bc_to_host(*value, handles));
                    }
                    let result = wbc_host_call_values(
                        &op,
                        &values,
                        self.host_args.as_ref().map(|a| a.as_slice()),
                        self.net.as_ref(),
                    )?;
                    let ty = match id {
                        BUILTIN_HOST_CALL_I32 => RegType::I32,
                        BUILTIN_HOST_CALL_I64 | BUILTIN_HOST_CALL_VOID => RegType::I64,
                        BUILTIN_HOST_CALL_F64 => RegType::F64,
                        _ => RegType::Ref,
                    };
                    Ok(host_field_to_bc(result, ty, handles))
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let _ = (handles, args, id);
                    Err(VmError::Native(
                        "typed WBC host-call builtins are not available on WebAssembly".into(),
                    ))
                }
            }
            id if (BUILTIN_MOCK_REF..=BUILTIN_MOCK_I64).contains(&id) => {
                let name = str_arg(handles, 0)?.to_string();
                let value = wbc_mock_call(&name, args, handles)?;
                let ty = if id == BUILTIN_MOCK_I64 {
                    RegType::I64
                } else {
                    RegType::Ref
                };
                Ok(host_field_to_bc(value, ty, handles))
            }
            id if (BUILTIN_OWNERSHIP_REF..=BUILTIN_OWNERSHIP_F64).contains(&id) => {
                let name = str_arg(handles, 0)?.to_string();
                let value = wbc_ownership_call(&name, args, handles)?;
                let ty = match id {
                    BUILTIN_OWNERSHIP_REF => RegType::Ref,
                    BUILTIN_OWNERSHIP_I32 => RegType::I32,
                    BUILTIN_OWNERSHIP_I64 => RegType::I64,
                    BUILTIN_OWNERSHIP_F64 => RegType::F64,
                    _ => unreachable!(),
                };
                Ok(host_field_to_bc(value, ty, handles))
            }
            id if (BUILTIN_CHANNEL_CREATE..=BUILTIN_CHANNEL_TRY_RECEIVE_OPTION_U64).contains(&id)
                || id == BUILTIN_CHANNEL_TRY_RECEIVE_ANY =>
            {
                let channel_of = |args: &[BcValue]| -> Result<Arc<WbcChannel>, VmError> {
                    let value = args.first().copied().unwrap_or(BcValue::Ref(0));
                    wbc_channel_lookup(value)
                };
                match id {
                    BUILTIN_CHANNEL_CREATE | BUILTIN_CHANNEL_UNLIMITED => {
                        let capacity = if id == BUILTIN_CHANNEL_UNLIMITED {
                            1_000_000
                        } else {
                            int_arg(0)?.max(1)
                        };
                        let handle = create_wbc_channel(capacity as usize);
                        Ok(BcValue::Ref(handle))
                    }
                    id if (BUILTIN_CHANNEL_SEND_REF..=BUILTIN_CHANNEL_TRY_SEND_BOOL).contains(&id) => {
                        let try_only = id >= BUILTIN_CHANNEL_TRY_SEND_REF;
                        let channel = channel_of(args)?;
                        let value = wbc_channel_send_value(id, args, handles)?;
                        let accepted = wbc_channel_send(&channel, value, try_only)?;
                        Ok(BcValue::I64(if try_only { i64::from(accepted) } else { 0 }))
                    }
                    id if (BUILTIN_CHANNEL_RECEIVE_REF..=BUILTIN_CHANNEL_RECEIVE_BOOL).contains(&id) => {
                        let channel = channel_of(args)?;
                        let value = wbc_channel_receive(&channel)?;
                        wbc_channel_to_bc(id, value, handles)
                    }
                    BUILTIN_CHANNEL_CAPACITY => {
                        let channel = channel_of(args)?;
                        let capacity = channel.state.lock().expect("channel poisoned").capacity;
                        Ok(BcValue::I32(capacity as i32))
                    }
                    BUILTIN_CHANNEL_CLOSED => {
                        let channel = channel_of(args)?;
                        let closed = channel.state.lock().expect("channel poisoned").closed;
                        Ok(BcValue::I64(i64::from(closed)))
                    }
                    BUILTIN_CHANNEL_LENGTH => {
                        let channel = channel_of(args)?;
                        let len = channel.state.lock().expect("channel poisoned").queue.len() as i32;
                        Ok(BcValue::I32(len))
                    }
                    BUILTIN_CHANNEL_CLOSE => {
                        let channel = channel_of(args)?;
                        wbc_channel_close(&channel);
                        Ok(BcValue::I64(0))
                    }
                    id if (BUILTIN_CHANNEL_RECEIVE_OR_REF..=BUILTIN_CHANNEL_RECEIVE_OR_BOOL)
                        .contains(&id) =>
                    {
                        let channel = channel_of(args)?;
                        let maybe = wbc_channel_try_receive(&channel);
                        match maybe {
                            Some(value) => wbc_channel_to_bc(id, value, handles),
                            None => match id {
                                BUILTIN_CHANNEL_RECEIVE_OR_REF => match args.get(1).copied() {
                                    Some(value @ BcValue::Ref(_)) => Ok(value),
                                    Some(BcValue::I64(v)) => Ok(BcValue::Ref(v as u64)),
                                    _ => Ok(BcValue::Ref(0)),
                                },
                                BUILTIN_CHANNEL_RECEIVE_OR_I32 => match args.get(1) {
                                    Some(BcValue::I32(v)) => Ok(BcValue::I32(*v)),
                                    Some(BcValue::I64(v)) => Ok(BcValue::I32(*v as i32)),
                                    _ => Ok(BcValue::I32(0)),
                                },
                                BUILTIN_CHANNEL_RECEIVE_OR_I64 => match args.get(1) {
                                    Some(BcValue::I64(v)) => Ok(BcValue::I64(*v)),
                                    Some(BcValue::I32(v)) => Ok(BcValue::I64(i64::from(*v))),
                                    _ => Ok(BcValue::I64(0)),
                                },
                                BUILTIN_CHANNEL_RECEIVE_OR_F64 => match args.get(1) {
                                    Some(BcValue::F64(v)) => Ok(BcValue::F64(*v)),
                                    _ => Ok(BcValue::F64(0.0)),
                                },
                                _ => match args.get(1) {
                                    Some(BcValue::I64(v)) => Ok(BcValue::I64(*v)),
                                    Some(BcValue::Bool(v)) => Ok(BcValue::I64(i64::from(*v))),
                                    _ => Ok(BcValue::I64(0)),
                                },
                            },
                        }
                    }
                    BUILTIN_CHANNEL_TRY_RECEIVE_ANY => {
                        let channel = channel_of(args)?;
                        Ok(match wbc_channel_try_receive(&channel) {
                            Some(value) => {
                                wbc_channel_to_bc(BUILTIN_CHANNEL_RECEIVE_REF, value, handles)?
                            }
                            None => BcValue::Ref(0),
                        })
                    }
                    BUILTIN_CHANNEL_TRY_RECEIVE_OPTION_I64
                    | BUILTIN_CHANNEL_TRY_RECEIVE_OPTION_U64 => {
                        use crate::types::{InlineSum, InlineVariant, SumPayload, SumWidth};
                        let channel = channel_of(args)?;
                        let maybe = wbc_channel_try_receive(&channel);
                        let (layout, payload) = if id == BUILTIN_CHANNEL_TRY_RECEIVE_OPTION_I64 {
                            let payload = maybe.map(|value| match value {
                                WbcChannelValue::I64(v) => HostValue::Int(v),
                                WbcChannelValue::I32(v) => HostValue::Int(i64::from(v)),
                                _ => HostValue::Int(0),
                            });
                            (InlineSum::Option(SumPayload::Signed(SumWidth::W64)), payload)
                        } else {
                            let payload = maybe.map(|value| match value {
                                WbcChannelValue::I64(v) => HostValue::UInt(v as u64),
                                WbcChannelValue::I32(v) => HostValue::UInt(v as u32 as u64),
                                _ => HostValue::UInt(0),
                            });
                            (InlineSum::Option(SumPayload::Unsigned(SumWidth::W64)), payload)
                        };
                        let variant = if payload.is_some() {
                            InlineVariant::Some
                        } else {
                            InlineVariant::None
                        };
                        let sum = HostValue::sum_value(layout, variant, payload.as_ref())
                            .ok_or_else(|| VmError::Native("invalid channel option layout".into()))?;
                        Ok(ret_value(handles, sum))
                    }
                    other => Err(VmError::Native(format!(
                        "WBC channel builtin {other} is not implemented"
                    ))),
                }
            }
            id if id == BUILTIN_SYS_OS_CALL => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let op = str_arg(handles, 0)?.to_string();
                    let mut host_args = Vec::with_capacity(args.len().saturating_sub(1));
                    for value in args.iter().skip(1) {
                        host_args.push(bc_to_host(*value, handles));
                    }
                    let result = crate::builtins::sys_os_call_values_with_args(
                        &op,
                        &host_args,
                        self.host_args.as_ref().map(|args| args.as_slice()),
                    )
                    .map_err(|error| VmError::Native(error.message))?;
                    Ok(ret_value(handles, result))
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let _ = (handles, args);
                    Err(VmError::Native(
                        "Sys.Os* builtins are not available in the WebAssembly runtime".into(),
                    ))
                }
            }
            id if id == BUILTIN_SYS_NATIVE_CALL => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    // Matches FsGrants::default(): Read | Write | Traverse.
                    static WBC_SYS_FS_GRANTS: std::sync::atomic::AtomicU8 =
                        std::sync::atomic::AtomicU8::new(1 | 2 | 8);
                    let op = str_arg(handles, 0)?.to_string();
                    let mut host_args = Vec::with_capacity(args.len().saturating_sub(1));
                    for value in args.iter().skip(1) {
                        host_args.push(bc_to_host(*value, handles));
                    }
                    if op == "Sys.FsStat" {
                        if let Some(HostValue::Int(value)) = host_args.get(1).cloned() {
                            host_args[1] = HostValue::Bool(value != 0);
                        }
                    }
                    let result = crate::builtins::sys_native_call_values(
                        &op,
                        &host_args,
                        &WBC_SYS_FS_GRANTS,
                    )
                    .map_err(|error| VmError::Native(error.message))?;
                    Ok(ret_value(handles, result))
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let _ = (handles, args);
                    Err(VmError::Native(
                        "Sys.* builtins are not available in the WebAssembly runtime".into(),
                    ))
                }
            }
            id if id == BUILTIN_SYS_SYNC_CALL => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let op = str_arg(handles, 0)?.to_string();
                    let mut host_args = Vec::with_capacity(args.len().saturating_sub(1));
                    for value in args.iter().skip(1) {
                        host_args.push(bc_to_host(*value, handles));
                    }
                    let bool_positions: &[usize] = match op.as_str() {
                        "Sys.SyncAtomBoolNew" => &[0],
                        "Sys.SyncAtomBoolStore" => &[1],
                        "Sys.SyncAtomBoolCas" => &[1, 2],
                        _ => &[],
                    };
                    for &index in bool_positions {
                        if let Some(HostValue::Int(value)) = host_args.get(index).cloned() {
                            host_args[index] = HostValue::Bool(value != 0);
                        }
                    }
                    let result = crate::builtins::sys_sync_call_values(&op, &host_args)
                        .map_err(|error| VmError::Native(error.message))?;
                    Ok(ret_value(handles, result))
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let _ = (handles, args);
                    Err(VmError::Native(
                        "Sys.Sync* builtins are not available in the WebAssembly runtime".into(),
                    ))
                }
            }
            id if (BUILTIN_LOG_CONFIGURE..=BUILTIN_LOG_ERROR).contains(&id) => {
                use crate::logging::{self, Appender, Format, Level};
                let emit = |level: Level, line: &str| {
                    if line.is_empty() {
                        return;
                    }
                    if level >= Level::Warn {
                        eprintln!("{line}");
                    } else {
                        println!("{line}");
                    }
                };
                let level_arg = |index: usize| -> Result<Level, VmError> {
                    let text = str_arg(handles, index)?;
                    Level::parse(text.as_ref())
                        .ok_or_else(|| VmError::Native(format!("unknown log level `{text}`")))
                };
                match id {
                    BUILTIN_LOG_CONFIGURE => {
                        let path = str_arg(handles, 0)?.to_string();
                        let level = level_arg(1)?;
                        let max_bytes = int_arg(2)?;
                        let max_files = int_arg(3)?;
                        let path = if path.is_empty() {
                            None
                        } else {
                            Some(std::path::PathBuf::from(path))
                        };
                        logging::configure(path, level, max_bytes, max_files, false)
                            .map_err(VmError::Native)?;
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_LOG_SET_LEVEL => {
                        logging::set_level(level_arg(0)?).map_err(VmError::Native)?;
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_LOG_SET_FORMAT => {
                        let text = str_arg(handles, 0)?;
                        let format = Format::parse(text.as_ref()).ok_or_else(|| {
                            VmError::Native(format!("unknown log format `{text}`"))
                        })?;
                        logging::set_format(format).map_err(VmError::Native)?;
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_LOG_SET_APPENDER => {
                        let text = str_arg(handles, 0)?;
                        let appender = Appender::parse(text.as_ref()).ok_or_else(|| {
                            VmError::Native(format!("unknown log appender `{text}`"))
                        })?;
                        logging::set_appender(appender).map_err(VmError::Native)?;
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_LOG_SET_LOGGER => {
                        logging::set_logger(str_arg(handles, 0)?.to_string())
                            .map_err(VmError::Native)?;
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_LOG_SET_MAX_LINES => {
                        logging::set_max_lines(int_arg(0)?).map_err(VmError::Native)?;
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_LOG_SET_CLOCK => {
                        let ms = int_arg(0)?;
                        logging::set_clock(if ms < 0 { None } else { Some(ms) })
                            .map_err(VmError::Native)?;
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_LOG_LEVEL => Ok(ret_str(handles, logging::level_name())),
                    BUILTIN_LOG_FLUSH => Ok(BcValue::I64(0)),
                    BUILTIN_LOG_INFO_FIELDS | BUILTIN_LOG_EVENT => {
                        let (level, message, fields) = if id == BUILTIN_LOG_INFO_FIELDS {
                            (
                                Level::Info,
                                str_arg(handles, 0)?.to_string(),
                                ref_arg(handles, 1)?,
                            )
                        } else {
                            (
                                level_arg(0)?,
                                str_arg(handles, 1)?.to_string(),
                                ref_arg(handles, 2)?,
                            )
                        };
                        let line = logging::record(level, &message, Some(&fields))
                            .map_err(VmError::Native)?;
                        if logging::console_enabled() {
                            emit(level, &line);
                        }
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_LOG_TRACE
                    | BUILTIN_LOG_DEBUG
                    | BUILTIN_LOG_INFO
                    | BUILTIN_LOG_WARN
                    | BUILTIN_LOG_ERROR => {
                        let level = match id {
                            BUILTIN_LOG_TRACE => Level::Trace,
                            BUILTIN_LOG_DEBUG => Level::Debug,
                            BUILTIN_LOG_INFO => Level::Info,
                            BUILTIN_LOG_WARN => Level::Warn,
                            _ => Level::Error,
                        };
                        if !logging::enabled(level) {
                            return Ok(BcValue::I64(0));
                        }
                        let template = str_arg(handles, 0)?.to_string();
                        let mut values = Vec::with_capacity(args.len().saturating_sub(1));
                        for value in args.iter().skip(1) {
                            values.push(bc_to_host(*value, handles));
                        }
                        let message = logging::format_message(&template, &values)
                            .map_err(VmError::Native)?;
                        let line = logging::record(level, &message, None)
                            .map_err(VmError::Native)?;
                        if logging::console_enabled() {
                            emit(level, &line);
                        }
                        Ok(BcValue::I64(0))
                    }
                    _ => unreachable!(),
                }
            }
            id if id == BUILTIN_CHANNEL_SELECT => {
                let left = wbc_channel_lookup(args.first().copied().unwrap_or(BcValue::Ref(0)))?;
                let right = wbc_channel_lookup(args.get(1).copied().unwrap_or(BcValue::Ref(0)))?;
                let index = wbc_channel_select(&left, &right)?;
                Ok(BcValue::I32(index))
            }
            id if (BUILTIN_CRYPTO_SHA256..=BUILTIN_RUNTIME_VERSION).contains(&id)
                || (BUILTIN_RUNTIME_PLATFORM..=BUILTIN_CRYPTO_PBKDF2_SHA256_HEX)
                    .contains(&id) =>
            {
                use base64::Engine as _;
                use sha2::Digest as _;
                let text_arg = |handles: &HostHandleTable, i: usize| -> Result<String, VmError> {
                    Ok(str_arg(handles, i)?.to_string())
                };
                match id {
                    BUILTIN_CRYPTO_SHA256 => {
                        let text = text_arg(handles, 0)?;
                        Ok(ret_str(handles, hex::encode(sha2::Sha256::digest(text.as_bytes()))))
                    }
                    BUILTIN_CRYPTO_SHA1 => {
                        let text = text_arg(handles, 0)?;
                        Ok(ret_str(handles, hex::encode(sha1::Sha1::digest(text.as_bytes()))))
                    }
                    BUILTIN_CRYPTO_SHA512 => {
                        let text = text_arg(handles, 0)?;
                        Ok(ret_str(handles, hex::encode(sha2::Sha512::digest(text.as_bytes()))))
                    }
                    BUILTIN_CRYPTO_SHA1_HEX | BUILTIN_CRYPTO_SHA256_HEX => {
                        let text = text_arg(handles, 0)?;
                        let bytes = hex::decode(text.trim())
                            .map_err(|e| VmError::Native(format!("Crypto hash hex: {e}")))?;
                        let digest = if id == BUILTIN_CRYPTO_SHA1_HEX {
                            hex::encode(sha1::Sha1::digest(&bytes))
                        } else {
                            hex::encode(sha2::Sha256::digest(&bytes))
                        };
                        Ok(ret_str(handles, digest))
                    }
                    BUILTIN_CRYPTO_HMAC_SHA256 => {
                        let key = text_arg(handles, 0)?;
                        let message = text_arg(handles, 1)?;
                        let bytes = crate::builtins::hmac_sha256_bytes(key.as_bytes(), message.as_bytes())
                            .map_err(VmError::Native)?;
                        Ok(ret_str(handles, hex::encode(bytes)))
                    }
                    BUILTIN_CRYPTO_PBKDF2_SHA256 => {
                        let password = text_arg(handles, 0)?;
                        let salt = text_arg(handles, 1)?;
                        let iterations = int_arg(2)?;
                        if iterations <= 0 || iterations > i64::from(u32::MAX) {
                            return Err(VmError::Native(
                                "crypto.pbkdf2_sha256: iterations must be between 1 and 4294967295"
                                    .into(),
                            ));
                        }
                        let text = crate::builtins::pbkdf2_sha256_hex(
                            password.as_bytes(),
                            salt.as_bytes(),
                            iterations as u32,
                        )
                        .map_err(VmError::Native)?;
                        Ok(ret_str(handles, text))
                    }
                    BUILTIN_CRYPTO_BASE64_ENCODE => {
                        let text = text_arg(handles, 0)?;
                        Ok(ret_str(
                            handles,
                            base64::engine::general_purpose::STANDARD.encode(text.as_bytes()),
                        ))
                    }
                    BUILTIN_CRYPTO_BASE64_DECODE => {
                        let text = text_arg(handles, 0)?;
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(text.as_bytes())
                            .map_err(|e| VmError::Native(format!("crypto.base64_decode: {e}")))?;
                        Ok(ret_str(handles, String::from_utf8_lossy(&bytes).to_string()))
                    }
                    BUILTIN_CRYPTO_HEX_DECODE => {
                        let text = text_arg(handles, 0)?;
                        let bytes = hex::decode(text.trim())
                            .map_err(|e| VmError::Native(format!("crypto.hex_decode: {e}")))?;
                        Ok(ret_str(handles, String::from_utf8_lossy(&bytes).to_string()))
                    }
                    BUILTIN_COMPRESS_GZIP_BASE64 | BUILTIN_COMPRESS_ZLIB_BASE64 => {
                        use flate2::write::{GzEncoder, ZlibEncoder};
                        use std::io::Write as _;
                        let text = text_arg(handles, 0)?;
                        let bytes = if id == BUILTIN_COMPRESS_GZIP_BASE64 {
                            let mut encoder =
                                GzEncoder::new(Vec::new(), flate2::Compression::default());
                            encoder
                                .write_all(text.as_bytes())
                                .map_err(|e| VmError::Native(format!("compress: {e}")))?;
                            encoder
                                .finish()
                                .map_err(|e| VmError::Native(format!("compress: {e}")))?
                        } else {
                            let mut encoder =
                                ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                            encoder
                                .write_all(text.as_bytes())
                                .map_err(|e| VmError::Native(format!("compress: {e}")))?;
                            encoder
                                .finish()
                                .map_err(|e| VmError::Native(format!("compress: {e}")))?
                        };
                        Ok(ret_str(
                            handles,
                            base64::engine::general_purpose::STANDARD.encode(bytes),
                        ))
                    }
                    BUILTIN_COMPRESS_GUNZIP_BASE64 | BUILTIN_COMPRESS_UNZLIB_BASE64 => {
                        use flate2::read::{GzDecoder, ZlibDecoder};
                        use std::io::Read as _;
                        let text = text_arg(handles, 0)?;
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(text.as_bytes())
                            .map_err(|e| VmError::Native(format!("compress: {e}")))?;
                        let mut out = Vec::new();
                        if id == BUILTIN_COMPRESS_GUNZIP_BASE64 {
                            GzDecoder::new(bytes.as_slice())
                                .read_to_end(&mut out)
                                .map_err(|e| VmError::Native(format!("compress: {e}")))?;
                        } else {
                            ZlibDecoder::new(bytes.as_slice())
                                .read_to_end(&mut out)
                                .map_err(|e| VmError::Native(format!("compress: {e}")))?;
                        }
                        Ok(ret_str(handles, String::from_utf8_lossy(&out).to_string()))
                    }
                    BUILTIN_RANDOM_INT => {
                        let min = int_arg(0)? as i32;
                        let max = int_arg(1)? as i32;
                        if max <= min {
                            return Ok(BcValue::I32(min));
                        }
                        let range = (i64::from(max) - i64::from(min)) as u64;
                        let value = next_wbc_random_u64() % range;
                        Ok(BcValue::I32(min.wrapping_add(value as i32)))
                    }
                    BUILTIN_RANDOM_FLOAT => {
                        let value = (next_wbc_random_u64() >> 11) as f64 / ((1u64 << 53) as f64);
                        Ok(BcValue::F64(value))
                    }
                    BUILTIN_FS_READ_TO_STRING => {
                        let path = text_arg(handles, 0)?;
                        let text = std::fs::read_to_string(&path).map_err(|e| {
                            VmError::Native(format!("fs.read_to_string({path}): {e}"))
                        })?;
                        Ok(ret_str(handles, text))
                    }
                    BUILTIN_FS_WRITE_STRING => {
                        let path = text_arg(handles, 0)?;
                        let text = text_arg(handles, 1)?;
                        std::fs::write(&path, text).map_err(|e| {
                            VmError::Native(format!("fs.write_string({path}): {e}"))
                        })?;
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_FS_EXISTS => {
                        let path = text_arg(handles, 0)?;
                        Ok(BcValue::I64(i64::from(std::path::Path::new(&path).exists())))
                    }
                    BUILTIN_FS_REMOVE => {
                        let path = text_arg(handles, 0)?;
                        let p = std::path::Path::new(&path);
                        let result = if p.is_dir() {
                            std::fs::remove_dir_all(p)
                        } else {
                            std::fs::remove_file(p)
                        };
                        result.map_err(|e| VmError::Native(format!("fs.remove({path}): {e}")))?;
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_FS_CREATE_DIR_ALL => {
                        let path = text_arg(handles, 0)?;
                        std::fs::create_dir_all(&path).map_err(|e| {
                            VmError::Native(format!("fs.create_dir_all({path}): {e}"))
                        })?;
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_FS_LIST_DIR => {
                        let path = text_arg(handles, 0)?;
                        let mut entries = Vec::new();
                        for entry in std::fs::read_dir(&path).map_err(|e| {
                            VmError::Native(format!("fs.list_dir({path}): {e}"))
                        })? {
                            entries.push(entry.map_err(|e| VmError::Native(format!("fs.list_dir: {e}")))?.file_name().to_string_lossy().to_string());
                        }
                        entries.sort();
                        let values = entries.into_iter().map(HostValue::str).collect();
                        Ok(ret_value(handles, HostValue::array(values)))
                    }
                    BUILTIN_FS_CWD => {
                        let cwd = std::env::current_dir()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default();
                        Ok(ret_str(handles, cwd))
                    }
                    BUILTIN_FS_CANONICALIZE => {
                        let path = text_arg(handles, 0)?;
                        let canon = std::fs::canonicalize(&path).map_err(|e| {
                            VmError::Native(format!("fs.canonicalize({path}): {e}"))
                        })?;
                        Ok(ret_str(handles, canon.display().to_string()))
                    }
                    BUILTIN_OS_GETENV => {
                        let key = text_arg(handles, 0)?;
                        Ok(ret_str(handles, std::env::var(&key).unwrap_or_default()))
                    }
                    BUILTIN_OS_ARGS => {
                        let values = host_args
                            .as_deref()
                            .map(|args| args.iter().cloned().map(HostValue::str).collect())
                            .unwrap_or_default();
                        Ok(ret_value(handles, HostValue::array(values)))
                    }
                    BUILTIN_OS_PLATFORM => {
                        Ok(ret_str(handles, std::env::consts::OS.to_string()))
                    }
                    BUILTIN_UUID_NEW | BUILTIN_UUID_V7 => {
                        let mut bytes = [0u8; 16];
                        for chunk in bytes.chunks_mut(8) {
                            chunk.copy_from_slice(&next_wbc_random_u64().to_le_bytes());
                        }
                        if id == BUILTIN_UUID_V7 {
                            let millis = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_millis() as u64)
                                .unwrap_or(0);
                            let stamp = millis.to_be_bytes();
                            bytes[..6].copy_from_slice(&stamp[2..]);
                            bytes[6] = (bytes[6] & 0x0f) | 0x70;
                        } else {
                            bytes[6] = (bytes[6] & 0x0f) | 0x40;
                        }
                        bytes[8] = (bytes[8] & 0x3f) | 0x80;
                        let hex = hex::encode(bytes);
                        let uuid = format!(
                            "{}-{}-{}-{}-{}",
                            &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]
                        );
                        Ok(ret_str(handles, uuid))
                    }
                    BUILTIN_RUNTIME_VERSION => {
                        Ok(ret_str(handles, crate::runtime_info::LANGUAGE_VERSION.to_string()))
                    }
                    BUILTIN_RUNTIME_PLATFORM
                    | BUILTIN_RUNTIME_CPU
                    | BUILTIN_RUNTIME_MEMORY
                    | BUILTIN_RUNTIME_DISKS
                    | BUILTIN_RUNTIME_GPUS
                    | BUILTIN_RUNTIME_INFO => {
                        let name = match id {
                            BUILTIN_RUNTIME_PLATFORM => "Runtime.Platform",
                            BUILTIN_RUNTIME_CPU => "Runtime.Cpu",
                            BUILTIN_RUNTIME_MEMORY => "Runtime.Memory",
                            BUILTIN_RUNTIME_DISKS => "Runtime.Disks",
                            BUILTIN_RUNTIME_GPUS => "Runtime.Gpus",
                            _ => "Runtime.Info",
                        };
                        let value = crate::runtime_info::call(name)
                            .ok_or_else(|| VmError::Native(format!("unknown runtime builtin {name}")))?;
                        Ok(ret_json(handles, value))
                    }
                    BUILTIN_CRYPTO_HMAC_SHA256_HEX => {
                        let key_hex = text_arg(handles, 0)?;
                        let msg_hex = text_arg(handles, 1)?;
                        let key = hex::decode(key_hex.trim()).map_err(|e| {
                            VmError::Native(format!("Crypto.HmacSha256Hex: {e}"))
                        })?;
                        let msg = hex::decode(msg_hex.trim()).map_err(|e| {
                            VmError::Native(format!("Crypto.HmacSha256Hex: {e}"))
                        })?;
                        let bytes = crate::builtins::hmac_sha256_bytes(&key, &msg)
                            .map_err(VmError::Native)?;
                        Ok(ret_str(handles, hex::encode(bytes)))
                    }
                    BUILTIN_CRYPTO_PBKDF2_SHA256_HEX => {
                        let password_hex = text_arg(handles, 0)?;
                        let salt_hex = text_arg(handles, 1)?;
                        let iterations = int_arg(2)?;
                        if iterations <= 0 || iterations > i64::from(u32::MAX) {
                            return Err(VmError::Native(
                                "crypto.pbkdf2_sha256_hex: iterations must be between 1 and 4294967295"
                                    .into(),
                            ));
                        }
                        let password = hex::decode(password_hex.trim()).map_err(|e| {
                            VmError::Native(format!("Crypto.Pbkdf2Sha256Hex: {e}"))
                        })?;
                        let salt = hex::decode(salt_hex.trim()).map_err(|e| {
                            VmError::Native(format!("Crypto.Pbkdf2Sha256Hex: {e}"))
                        })?;
                        let text = crate::builtins::pbkdf2_sha256_hex(
                            &password,
                            &salt,
                            iterations as u32,
                        )
                        .map_err(VmError::Native)?;
                        Ok(ret_str(handles, text))
                    }
                    _ => unreachable!(),
                }
            }
            BUILTIN_REFLECT_NEW => {
                let target = str_arg(handles, 0)?.to_string();
                let table_text = str_arg(handles, 1)?;
                let table: serde_json::Value = serde_json::from_str(&table_text)
                    .map_err(|e| VmError::Native(format!("invalid reflection constructor table: {e}")))?;
                let Some(entry) = table
                    .get("classes")
                    .and_then(|classes| classes.get(&target))
                else {
                    return Err(VmError::Native(format!("unknown type `{target}`")));
                };
                if entry.get("ok").and_then(|value| value.as_bool()) != Some(true) {
                    let message = entry
                        .get("error")
                        .and_then(|value| value.as_str())
                        .unwrap_or("Reflect.New cannot initialize this class");
                    return Err(VmError::Native(message.to_string()));
                }
                let key = entry
                    .get("key")
                    .and_then(|value| value.as_str())
                    .unwrap_or(&target)
                    .to_string();
                let name = entry
                    .get("name")
                    .and_then(|value| value.as_str())
                    .unwrap_or(&target)
                    .to_string();
                let mut fields = Vec::new();
                for field in entry
                    .get("fields")
                    .and_then(|value| value.as_array())
                    .into_iter()
                    .flatten()
                {
                    let Some(field_name) = field.get(0).and_then(|value| value.as_str()) else {
                        continue;
                    };
                    let kind = field.get(1).and_then(|value| value.as_str()).unwrap_or("void");
                    let value = match kind {
                        "bool" => HostValue::Bool(false),
                        "signed" => HostValue::Int(0),
                        "unsigned" => HostValue::UInt(0),
                        "float" => HostValue::Float(0.0),
                        "string" => HostValue::str(""),
                        "json" => HostValue::json(serde_json::Value::Null),
                        "array" => HostValue::array(Vec::new()),
                        "list" => HostValue::list(Vec::new()),
                        "map" => HostValue::map(Vec::new()),
                        "set" => HostValue::set(Vec::new()),
                        "queue" => HostValue::queue(VecDeque::new()),
                        "ptr" => HostValue::Ptr(0),
                        _ => HostValue::Void,
                    };
                    fields.push((field_name.to_string(), value));
                }
                let object = Obj { key, name, fields };
                Ok(ret_value(handles, HostValue::obj(object)))
            }
            id if (BUILTIN_REFLECT_FIELD_SET_I32..=BUILTIN_REFLECT_FIELD_SET_REF)
                .contains(&id) =>
            {
                let receiver = ref_arg(handles, 0)?;
                let field = str_arg(handles, 1)?;
                let value = match id {
                    BUILTIN_REFLECT_FIELD_SET_I32 => {
                        HostValue::Int(i64::from(int_arg(2)? as i32))
                    }
                    BUILTIN_REFLECT_FIELD_SET_I64 => HostValue::Int(int_arg(2)?),
                    BUILTIN_REFLECT_FIELD_SET_F64 => match args.get(2) {
                        Some(BcValue::F64(v)) => HostValue::Float(*v),
                        _ => return Err(VmError::Native("field_set expects f64".into())),
                    },
                    BUILTIN_REFLECT_FIELD_SET_BOOL => match args.get(2) {
                        Some(BcValue::I64(v)) => HostValue::Bool(*v != 0),
                        Some(BcValue::Bool(v)) => HostValue::Bool(*v),
                        _ => return Err(VmError::Native("field_set expects bool".into())),
                    },
                    _ => match args.get(2).copied() {
                        Some(BcValue::Ref(0)) => HostValue::Void,
                        Some(BcValue::Ref(h)) => handles
                            .resolve(h)
                            .cloned()
                            .ok_or_else(|| VmError::Native("invalid field_set handle".into()))?,
                        Some(other) => bc_to_host(other, handles),
                        None => HostValue::Void,
                    },
                };
                let HostValue::Obj(object) = receiver else {
                    return Err(VmError::Native("Reflect.FieldSet expects a class instance".into()));
                };
                let mut borrowed = object
                    .try_borrow_mut()
                    .map_err(|_| VmError::Native("Reflect.FieldSet receiver is borrowed".into()))?;
                let Some((_, slot)) = borrowed
                    .fields
                    .iter_mut()
                    .find(|(name, _)| name == field.as_ref())
                else {
                    return Ok(BcValue::I64(0));
                };
                *slot = value;
                Ok(BcValue::I64(1))
            }
            id if (BUILTIN_REFLECT_KIND..=BUILTIN_REFLECT_FIELD_GET).contains(&id) => {
                let table_text = str_arg(handles, 0)?;
                let table: serde_json::Value = serde_json::from_str(&table_text)
                    .map_err(|e| VmError::Native(format!("invalid reflection table: {e}")))?;
                let arity = match id {
                    BUILTIN_REFLECT_KIND | BUILTIN_REFLECT_FIELDS | BUILTIN_REFLECT_ANNOTATIONS => 1,
                    BUILTIN_REFLECT_HAS | BUILTIN_REFLECT_FIELD_TYPE
                    | BUILTIN_REFLECT_FIELD_ANNOTATIONS => 2,
                    BUILTIN_REFLECT_GET => 3,
                    BUILTIN_REFLECT_FIELD_GET => 4,
                    _ => unreachable!(),
                };
                let mut runtime_args = Vec::with_capacity(arity);
                for i in 0..arity {
                    runtime_args.push(str_arg(handles, i + 1)?.to_string());
                }
                if table.get("normalize_last").and_then(|v| v.as_bool()) == Some(true) {
                    if let Some(last) = runtime_args.last_mut() {
                        if let Some(index) = crate::ast::parse_reflect_index(last) {
                            *last = index.to_string();
                        }
                    }
                }
                let mut selected = table.get("fallback");
                if let Some(rows) = table.get("rows").and_then(|v| v.as_array()) {
                    for row in rows {
                        let Some(selectors) = row.get("selectors").and_then(|v| v.as_array()) else {
                            continue;
                        };
                        if selectors.len() != runtime_args.len() {
                            continue;
                        }
                        if selectors.iter().zip(runtime_args.iter()).all(|(selector, arg)| {
                            selector.as_str() == Some(arg.as_str())
                        }) {
                            selected = row.get("answer");
                            break;
                        }
                    }
                }
                let answer = selected
                    .ok_or_else(|| VmError::Native("reflection table has no answer".into()))?;
                let kind = answer.get("kind").and_then(|v| v.as_str()).unwrap_or("text");
                match kind {
                    "text" => {
                        let text = answer
                            .get("value")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        Ok(ret_str(handles, text.to_owned()))
                    }
                    "flag" => {
                        let flag = answer
                            .get("value")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        Ok(BcValue::I64(i64::from(flag)))
                    }
                    "names" => {
                        let names = answer
                            .get("value")
                            .and_then(|v| v.as_array())
                            .cloned()
                            .unwrap_or_default();
                        let values = names
                            .into_iter()
                            .filter_map(|v| v.as_str().map(|s| HostValue::str(s.to_owned())))
                            .collect();
                        Ok(ret_value(handles, HostValue::array(values)))
                    }
                    _ => Err(VmError::Native("unknown reflection answer kind".into())),
                }
            }
            id if (BUILTIN_SIMD_INT32X4..=BUILTIN_SIMD_EQUALS).contains(&id) => {
                if id == BUILTIN_SIMD_EQUALS {
                    let left = ref_arg(handles, 0)?;
                    let right = ref_arg(handles, 1)?;
                    return Ok(BcValue::I64(i64::from(values_equal(&left, &right))));
                }
                use crate::ir::{SimdLanePermutation, SimdOp, SimdWordBits, SimdWordShift, SimdWordShiftKind};
                let immediate = match id {
                    BUILTIN_SIMD_PERMUTE_INT32 | BUILTIN_SIMD_PERMUTE_FLOAT32
                    | BUILTIN_SIMD_SHL_INT32 | BUILTIN_SIMD_SHR_LOGICAL_INT32
                    | BUILTIN_SIMD_SHR_ARITHMETIC_INT32 | BUILTIN_SIMD_LANE_FLOAT32
                    | BUILTIN_SIMD_LANE => Some(int_arg(1)?),
                    _ => None,
                };
                let immediate_value = immediate.unwrap_or(0);
                let op = match id {
                    BUILTIN_SIMD_INT32X4 => SimdOp::Int32x4,
                    BUILTIN_SIMD_FLOAT32X4 => SimdOp::Float32x4,
                    BUILTIN_SIMD_ADD_FLOAT32 => SimdOp::AddFloat32,
                    BUILTIN_SIMD_MUL_FLOAT32 => SimdOp::MulFloat32,
                    BUILTIN_SIMD_ADD_FLOAT32_CANONICAL => SimdOp::AddFloat32Canonical,
                    BUILTIN_SIMD_SUB_FLOAT32_CANONICAL => SimdOp::SubFloat32Canonical,
                    BUILTIN_SIMD_MUL_FLOAT32_CANONICAL => SimdOp::MulFloat32Canonical,
                    BUILTIN_SIMD_DIV_FLOAT32_CANONICAL => SimdOp::DivFloat32Canonical,
                    BUILTIN_SIMD_FLOAT32X4_TO_RAW_BITS => SimdOp::Float32x4ToRawBits,
                    BUILTIN_SIMD_FLOAT32X4_FROM_RAW_BITS => SimdOp::Float32x4FromRawBits,
                    BUILTIN_SIMD_PERMUTE_INT32 => SimdOp::PermuteInt32(
                        SimdLanePermutation::from_bits(immediate_value as u8),
                    ),
                    BUILTIN_SIMD_PERMUTE_FLOAT32 => SimdOp::PermuteFloat32(
                        SimdLanePermutation::from_bits(immediate_value as u8),
                    ),
                    BUILTIN_SIMD_AND_INT32 => SimdOp::Int32WordBits(SimdWordBits::And),
                    BUILTIN_SIMD_OR_INT32 => SimdOp::Int32WordBits(SimdWordBits::Or),
                    BUILTIN_SIMD_XOR_INT32 => SimdOp::Int32WordBits(SimdWordBits::Xor),
                    BUILTIN_SIMD_NOT_INT32 => SimdOp::Int32WordBits(SimdWordBits::Not),
                    BUILTIN_SIMD_BITSELECT_INT32 => SimdOp::Int32WordBits(SimdWordBits::Select),
                    BUILTIN_SIMD_SHL_INT32 => SimdOp::Int32WordShift(SimdWordShift::from_parts(
                        SimdWordShiftKind::Left,
                        immediate_value as u8,
                    )),
                    BUILTIN_SIMD_SHR_LOGICAL_INT32 => {
                        SimdOp::Int32WordShift(SimdWordShift::from_parts(
                            SimdWordShiftKind::RightLogical,
                            immediate_value as u8,
                        ))
                    }
                    BUILTIN_SIMD_SHR_ARITHMETIC_INT32 => {
                        SimdOp::Int32WordShift(SimdWordShift::from_parts(
                            SimdWordShiftKind::RightArithmetic,
                            immediate_value as u8,
                        ))
                    }
                    BUILTIN_SIMD_LESS_FLOAT32 => SimdOp::LessFloat32,
                    BUILTIN_SIMD_SELECT_FLOAT32 => SimdOp::SelectFloat32,
                    BUILTIN_SIMD_LESS_INT32 => SimdOp::LessInt32,
                    BUILTIN_SIMD_SELECT_INT32 => SimdOp::SelectInt32,
                    BUILTIN_SIMD_MASK_BITS => SimdOp::MaskBits,
                    BUILTIN_SIMD_MIN_INT32 => SimdOp::MinInt32,
                    BUILTIN_SIMD_MAX_INT32 => SimdOp::MaxInt32,
                    BUILTIN_SIMD_CLAMP_INT32 => SimdOp::ClampInt32,
                    BUILTIN_SIMD_SUM_WIDE_INT32 => SimdOp::SumWideInt32,
                    BUILTIN_SIMD_SUM_FLOAT32 => SimdOp::SumFloat32,
                    BUILTIN_SIMD_MIN_FLOAT32 => SimdOp::MinFloat32,
                    BUILTIN_SIMD_MAX_FLOAT32 => SimdOp::MaxFloat32,
                    BUILTIN_SIMD_LANE_FLOAT32 => SimdOp::LaneFloat32(immediate_value as u8),
                    BUILTIN_SIMD_ADD => SimdOp::Add,
                    BUILTIN_SIMD_SUB => SimdOp::Sub,
                    BUILTIN_SIMD_MUL => SimdOp::Mul,
                    BUILTIN_SIMD_LANE => SimdOp::Lane(immediate_value as u8),
                    BUILTIN_SIMD_SIZE_OF => SimdOp::SizeOf,
                    BUILTIN_SIMD_ALIGN_OF => SimdOp::AlignOf,
                    BUILTIN_SIMD_LOAD => SimdOp::Load,
                    BUILTIN_SIMD_STORE => SimdOp::Store,
                    BUILTIN_SIMD_LOAD_FLOAT32 => SimdOp::LoadFloat32,
                    BUILTIN_SIMD_STORE_FLOAT32 => SimdOp::StoreFloat32,
                    BUILTIN_SIMD_LOAD_FLOAT32_TAIL => SimdOp::LoadFloat32Tail,
                    BUILTIN_SIMD_STORE_FLOAT32_TAIL => SimdOp::StoreFloat32Tail,
                    BUILTIN_SIMD_LOAD_INT32_TAIL => SimdOp::LoadInt32Tail,
                    BUILTIN_SIMD_STORE_INT32_TAIL => SimdOp::StoreInt32Tail,
                    _ => unreachable!(),
                };
                let sig = crate::hybrid::bytecode::builtin_sig(id)
                    .ok_or_else(|| VmError::Native(format!("unknown SIMD builtin {id}")))?;
                let runtime_len = if immediate.is_some() {
                    sig.params.len() - 1
                } else {
                    sig.params.len()
                };
                let mut host_args = Vec::with_capacity(runtime_len);
                for i in 0..runtime_len {
                    let value = args
                        .get(i)
                        .copied()
                        .ok_or_else(|| VmError::Native(format!("missing SIMD arg {i}")))?;
                    host_args.push(bc_to_host(value, handles));
                }
                let value = crate::builtins::call_simd(
                    op,
                    &host_args,
                    0,
                    crate::Span::default(),
                )
                .map_err(|e| VmError::Native(e.message))?;
                let result = match sig.ret {
                    RegType::I32 => match value {
                        HostValue::Int(v) => BcValue::I32(v as i32),
                        HostValue::UInt(v) => BcValue::I32(v as u32 as i32),
                        HostValue::Void => BcValue::I32(0),
                        _ => return Err(VmError::Native("SIMD result is not i32".into())),
                    },
                    RegType::I64 => match value {
                        HostValue::Int(v) => BcValue::I64(v),
                        HostValue::UInt(v) => BcValue::I64(v as i64),
                        HostValue::Bool(v) => BcValue::I64(i64::from(v)),
                        HostValue::Void => BcValue::I64(0),
                        _ => return Err(VmError::Native("SIMD result is not i64".into())),
                    },
                    RegType::F64 => match value {
                        HostValue::Float(v) => BcValue::F64(v),
                        _ => return Err(VmError::Native("SIMD result is not f64".into())),
                    },
                    RegType::Ref => BcValue::Ref(handles.insert(value, TypeHandle(0))),
                    RegType::Bool => match value {
                        HostValue::Bool(v) => BcValue::Bool(v),
                        HostValue::Int(v) => BcValue::Bool(v != 0),
                        _ => return Err(VmError::Native("SIMD result is not bool".into())),
                    },
                    RegType::Void => BcValue::I64(0),
                };
                Ok(result)
            }
            id if (BUILTIN_MEMVIEW_NEW..=BUILTIN_BYTES_VIEW).contains(&id) => {
                match id {
                    BUILTIN_MEMVIEW_NEW => {
                        let data = match ref_arg(handles, 0)? {
                            HostValue::Bytes(data) => data,
                            _ => return Err(VmError::Native("window owner must be byte[]".into())),
                        };
                        let start = int_arg(1)?;
                        let end = int_arg(2)?;
                        let n = data.borrow().len() as i64;
                        if start < 0 || end < start || end > n {
                            return Err(VmError::Native("window range out of bounds".into()));
                        }
                        let value = HostValue::memview(data, start as usize, (end - start) as usize);
                        Ok(BcValue::Ref(handles.insert(value, TypeHandle(0))))
                    }
                    BUILTIN_BYTES_VIEW => {
                        let data = match ref_arg(handles, 0)? {
                            HostValue::Bytes(data) => data,
                            _ => return Err(VmError::Native("View expects byte[]".into())),
                        };
                        let len = data.borrow().len();
                        let value = HostValue::memview(data, 0, len);
                        Ok(BcValue::Ref(handles.insert(value, TypeHandle(0))))
                    }
                    BUILTIN_MEMVIEW_LEN => {
                        let view = match ref_arg(handles, 0)? {
                            HostValue::MemView(view) => view,
                            _ => return Err(VmError::Native("memview.Len expects memview".into())),
                        };
                        check_memview(&view)?;
                        Ok(BcValue::I32(view.len as i32))
                    }
                    BUILTIN_MEMVIEW_GET => {
                        let view = match ref_arg(handles, 0)? {
                            HostValue::MemView(view) => view,
                            _ => return Err(VmError::Native("memview.Get expects memview".into())),
                        };
                        check_memview(&view)?;
                        let index = int_arg(1)?;
                        if index < 0 || index as usize >= view.len {
                            return Err(VmError::Native(format!(
                                "memview index {index} out of bounds (view length {})",
                                view.len
                            )));
                        }
                        let byte = view.data.borrow()[view.offset + index as usize];
                        Ok(BcValue::I32(i32::from(byte)))
                    }
                    BUILTIN_MEMVIEW_SET => {
                        let view = match ref_arg(handles, 0)? {
                            HostValue::MemView(view) => view,
                            _ => return Err(VmError::Native("memview.Set expects memview".into())),
                        };
                        check_memview(&view)?;
                        let index = int_arg(1)?;
                        let value = int_arg(2)? as u8;
                        if index < 0 || index as usize >= view.len {
                            return Err(VmError::Native(format!(
                                "memview index {index} out of bounds (view length {})",
                                view.len
                            )));
                        }
                        view.data.borrow_mut()[view.offset + index as usize] = value;
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_MEMVIEW_SUB => {
                        let view = match ref_arg(handles, 0)? {
                            HostValue::MemView(view) => view,
                            _ => return Err(VmError::Native("memview.Sub expects memview".into())),
                        };
                        check_memview(&view)?;
                        let start = int_arg(1)?;
                        let end = int_arg(2)?;
                        if start < 0 || end < start || end > view.len as i64 {
                            return Err(VmError::Native(format!(
                                "memview sub {start}..{end} out of bounds (view length {})",
                                view.len
                            )));
                        }
                        let value = HostValue::memview(
                            view.data.clone(),
                            view.offset + start as usize,
                            (end - start) as usize,
                        );
                        Ok(BcValue::Ref(handles.insert(value, TypeHandle(0))))
                    }
                    BUILTIN_MEMVIEW_AS_STRING => {
                        let view = match ref_arg(handles, 0)? {
                            HostValue::MemView(view) => view,
                            _ => return Err(VmError::Native("memview.AsString expects memview".into())),
                        };
                        check_memview(&view)?;
                        let text = std::str::from_utf8(
                            &view.data.borrow()[view.offset..view.offset + view.len],
                        )
                        .map_err(|e| {
                            VmError::Native(format!(
                                "memview.as_string: invalid UTF-8 at byte {}",
                                e.valid_up_to()
                            ))
                        })?
                        .to_owned();
                        Ok(ret_str(handles, text))
                    }
                    _ => unreachable!(),
                }
            }
            id if (BUILTIN_RECORD_GET_I32..=BUILTIN_RECORD_SET_REF).contains(&id) => {
                let symbols = self
                    .symbols
                    .ok_or_else(|| VmError::Native("value record builtins require symbols".into()))?;
                let record_handle = match args.first() {
                    Some(BcValue::Ref(handle)) => *handle,
                    _ => return Err(VmError::Native(format!("WBC builtin {id}: expected record ref"))),
                };
                let field_handle = FieldHandle(int_arg(1)? as u32);
                let lane = int_arg(2)?;
                let field_def = field_def_for(symbols, field_handle)?;
                let TypeRef::FixedArray(element_ty, count) = &field_def.ty else {
                    return Err(VmError::Native(format!(
                        "WBC builtin {id}: field is not an inline array"
                    )));
                };
                if lane < 0 || lane as usize >= *count as usize {
                    return Err(VmError::Native(format!(
                        "WBC builtin {id}: value record index {lane} out of bounds"
                    )));
                }
                let stride = type_ref_words(element_ty, symbols)
                    .ok_or_else(|| VmError::Native("invalid inline element layout".into()))?;
                let start = (field_def.offset as usize) / 4 + (lane as usize) * stride;
                let words = start..start + stride;
                let element_ty = (**element_ty).clone();
                match id {
                    BUILTIN_RECORD_GET_I32 | BUILTIN_RECORD_GET_I64
                    | BUILTIN_RECORD_GET_F64 | BUILTIN_RECORD_GET_REF => {
                        let bits = match handles.resolve(record_handle) {
                            Some(HostValue::Record(bits)) => *bits,
                            _ => {
                                return Err(VmError::Native(format!(
                                    "WBC builtin {id}: expected value record"
                                )))
                            }
                        };
                        let value = unpack_typed_record(&bits, &element_ty, words, symbols)?;
                        let ty = match id {
                            BUILTIN_RECORD_GET_I32 => RegType::I32,
                            BUILTIN_RECORD_GET_I64 => RegType::I64,
                            BUILTIN_RECORD_GET_F64 => RegType::F64,
                            _ => RegType::Ref,
                        };
                        Ok(host_field_to_bc(value, ty, handles))
                    }
                    _ => {
                        let value = args.get(3).copied().ok_or_else(|| {
                            VmError::Native(format!("WBC builtin {id}: missing value"))
                        })?;
                        let host_value = bc_to_typed_host(value, &element_ty, handles)?;
                        let slot = handles
                            .resolve_mut(record_handle)
                            .ok_or_else(|| VmError::Native("invalid value record handle".into()))?;
                        let HostValue::Record(bits) = slot else {
                            return Err(VmError::Native(format!(
                                "WBC builtin {id}: expected value record"
                            )));
                        };
                        pack_typed_record(bits, &element_ty, words, host_value, symbols)?;
                        Ok(BcValue::I64(0))
                    }
                }
            }
            id if (BUILTIN_FLOAT64_TO_BITS..=BUILTIN_FLOAT32_FROM_BITS).contains(&id) => {
                match id {
                    BUILTIN_FLOAT64_TO_BITS => match args.first() {
                        Some(BcValue::F64(v)) => Ok(BcValue::I64(v.to_bits() as i64)),
                        _ => Err(VmError::Native("Float64ToBits expects float64".into())),
                    },
                    BUILTIN_FLOAT64_FROM_BITS => match args.first() {
                        Some(BcValue::I64(v)) => Ok(BcValue::F64(f64::from_bits(*v as u64))),
                        _ => Err(VmError::Native("Float64FromBits expects uint64".into())),
                    },
                    BUILTIN_FLOAT32_TO_BITS => match args.first() {
                        Some(BcValue::F64(v)) => {
                            Ok(BcValue::I32((*v as f32).to_bits() as i32))
                        }
                        _ => Err(VmError::Native("Float32ToBits expects float32".into())),
                    },
                    BUILTIN_FLOAT32_FROM_BITS => match args.first() {
                        Some(BcValue::I32(v)) => {
                            Ok(BcValue::F64(f64::from(f32::from_bits(*v as u32))))
                        }
                        _ => Err(VmError::Native("Float32FromBits expects uint32".into())),
                    },
                    _ => unreachable!(),
                }
            }
            id if (BUILTIN_F32_ADD..=BUILTIN_F32_FMA).contains(&id) => {
                let f64_arg = |i: usize| -> Result<f64, VmError> {
                    match args.get(i) {
                        Some(BcValue::F64(v)) => Ok(*v),
                        _ => Err(VmError::Native(format!(
                            "WBC builtin {id} arg {i}: expected f64"
                        ))),
                    }
                };
                match id {
                    BUILTIN_F32_ADD => {
                        let a = f64_arg(0)? as f32;
                        let b = f64_arg(1)? as f32;
                        Ok(BcValue::F64(f64::from(a + b)))
                    }
                    BUILTIN_F32_SUB => {
                        let a = f64_arg(0)? as f32;
                        let b = f64_arg(1)? as f32;
                        Ok(BcValue::F64(f64::from(a - b)))
                    }
                    BUILTIN_F32_MUL => {
                        let a = f64_arg(0)? as f32;
                        let b = f64_arg(1)? as f32;
                        Ok(BcValue::F64(f64::from(a * b)))
                    }
                    BUILTIN_F32_DIV => {
                        let a = f64_arg(0)? as f32;
                        let b = f64_arg(1)? as f32;
                        Ok(BcValue::F64(f64::from(a / b)))
                    }
                    BUILTIN_F32_FROM_SIGNED_I64 => Ok(BcValue::F64(f64::from(int_arg(0)? as f32))),
                    BUILTIN_F32_FROM_UNSIGNED_U64 => {
                        Ok(BcValue::F64(f64::from((int_arg(0)? as u64) as f32)))
                    }
                    BUILTIN_F32_FROM_F64 => Ok(BcValue::F64(f64::from(f64_arg(0)? as f32))),
                    BUILTIN_F32_FMA => {
                        let value = crate::ir::Fma32::evaluate([f64_arg(0)?, f64_arg(1)?, f64_arg(2)?])
                            .ok_or_else(|| VmError::Native("invalid Fma32 operands".into()))?;
                        Ok(BcValue::F64(value))
                    }
                    _ => unreachable!(),
                }
            }
            id if (BUILTIN_MATH_ABS..=BUILTIN_MATH_PI).contains(&id) => {
                let f64_arg = |i: usize| -> Result<f64, VmError> {
                    match args.get(i) {
                        Some(BcValue::F64(v)) => Ok(*v),
                        _ => Err(VmError::Native(format!(
                            "WBC builtin {id} arg {i}: expected f64"
                        ))),
                    }
                };
                match id {
                    BUILTIN_MATH_ABS => Ok(BcValue::F64(f64_arg(0)?.abs())),
                    BUILTIN_MATH_SQRT => Ok(BcValue::F64(f64_arg(0)?.sqrt())),
                    BUILTIN_MATH_FLOOR => Ok(BcValue::F64(f64_arg(0)?.floor())),
                    BUILTIN_MATH_CEIL => Ok(BcValue::F64(f64_arg(0)?.ceil())),
                    BUILTIN_MATH_ROUND => Ok(BcValue::F64(f64_arg(0)?.round_ties_even())),
                    BUILTIN_MATH_SIN => Ok(BcValue::F64(f64_arg(0)?.sin())),
                    BUILTIN_MATH_COS => Ok(BcValue::F64(f64_arg(0)?.cos())),
                    BUILTIN_MATH_TAN => Ok(BcValue::F64(f64_arg(0)?.tan())),
                    BUILTIN_MATH_LOG => Ok(BcValue::F64(f64_arg(0)?.ln())),
                    BUILTIN_MATH_EXP => Ok(BcValue::F64(f64_arg(0)?.exp())),
                    BUILTIN_MATH_ATAN2 => Ok(BcValue::F64(f64_arg(0)?.atan2(f64_arg(1)?))),
                    BUILTIN_MATH_POW => {
                        let a = f64_arg(0)?;
                        let b = f64_arg(1)?;
                        let value = crate::ir::DyadicFloat64Pow::evaluate(a, b)
                            .unwrap_or_else(|| a.powf(b));
                        Ok(BcValue::F64(value))
                    }
                    BUILTIN_MATH_MIN => {
                        let a = f64_arg(0)?;
                        let b = f64_arg(1)?;
                        Ok(BcValue::F64(if a == 0.0 && b == 0.0 {
                            f64::from_bits(a.to_bits() | b.to_bits())
                        } else {
                            a.min(b)
                        }))
                    }
                    BUILTIN_MATH_MAX => {
                        let a = f64_arg(0)?;
                        let b = f64_arg(1)?;
                        Ok(BcValue::F64(if a == 0.0 && b == 0.0 {
                            f64::from_bits(a.to_bits() & b.to_bits())
                        } else {
                            a.max(b)
                        }))
                    }
                    BUILTIN_MATH_IABS => Ok(BcValue::I64(int_arg(0)?.wrapping_abs())),
                    BUILTIN_MATH_IMIN => Ok(BcValue::I64(int_arg(0)?.min(int_arg(1)?))),
                    BUILTIN_MATH_IMAX => Ok(BcValue::I64(int_arg(0)?.max(int_arg(1)?))),
                    BUILTIN_MATH_PI => Ok(BcValue::F64(std::f64::consts::PI)),
                    _ => unreachable!(),
                }
            }
            BUILTIN_STRING_STARTS_WITH => {
                let s = str_arg(handles, 0)?;
                let needle = str_arg(handles, 1)?;
                Ok(BcValue::I64(i64::from(s.starts_with(&*needle))))
            }
            BUILTIN_STRING_ENDS_WITH => {
                let s = str_arg(handles, 0)?;
                let needle = str_arg(handles, 1)?;
                Ok(BcValue::I64(i64::from(s.ends_with(&*needle))))
            }
            BUILTIN_STRING_SUBSTR => {
                let s = str_arg(handles, 0)?;
                let start = int_arg(1)?;
                let len = int_arg(2)?;
                if start < 0 || len < 0 {
                    return Err(VmError::Native(
                        "substr start and length must be non-negative".into(),
                    ));
                }
                let chars: Vec<char> = s.chars().collect();
                let start = start as usize;
                if start > chars.len() {
                    return Err(VmError::Native("substr start is out of bounds".into()));
                }
                let end = (start + len as usize).min(chars.len());
                Ok(ret_str(handles, chars[start..end].iter().collect()))
            }
            BUILTIN_STRING_SPLIT => {
                let s = str_arg(handles, 0)?;
                let sep = str_arg(handles, 1)?;
                let parts: Vec<HostValue> = if sep.is_empty() {
                    s.chars().map(|c| HostValue::str(c.to_string())).collect()
                } else {
                    s.split(&*sep).map(HostValue::str).collect()
                };
                Ok(ret_value(handles, HostValue::array(parts)))
            }
            BUILTIN_STRING_TRIM => Ok(ret_str(handles, str_arg(handles, 0)?.trim().to_string())),
            BUILTIN_STRING_TO_UPPER => Ok(ret_str(
                handles,
                crate::unicode_case::uppercase(&str_arg(handles, 0)?),
            )),
            BUILTIN_STRING_TO_LOWER => Ok(ret_str(
                handles,
                crate::unicode_case::lowercase(&str_arg(handles, 0)?),
            )),
            BUILTIN_STRING_TO_INT => {
                let s = str_arg(handles, 0)?;
                s.parse::<i32>()
                    .map(BcValue::I32)
                    .map_err(|_| VmError::Native(format!("cannot parse `{s}` as i32")))
            }
            BUILTIN_STRING_TO_I64 => {
                let s = str_arg(handles, 0)?;
                s.parse::<i64>()
                    .map(BcValue::I64)
                    .map_err(|_| VmError::Native(format!("cannot parse `{s}` as i64")))
            }
            BUILTIN_STRING_TO_F64 => {
                let s = str_arg(handles, 0)?;
                s.trim()
                    .parse::<f64>()
                    .map(BcValue::F64)
                    .map_err(|_| VmError::Native(format!("cannot parse `{s}` as f64")))
            }
            BUILTIN_STRING_REPLACE => {
                let s = str_arg(handles, 0)?;
                let from = str_arg(handles, 1)?;
                let to = str_arg(handles, 2)?;
                Ok(ret_str(handles, s.replace(&*from, &*to)))
            }
            BUILTIN_STRING_INDEX_OF => {
                let s = str_arg(handles, 0)?;
                let needle = str_arg(handles, 1)?;
                let index = crate::simd_bytes::find_subslice(s.as_bytes(), needle.as_bytes())
                    .map(|i| crate::simd_bytes::count_utf8_chars(&s.as_bytes()[..i]) as i32)
                    .unwrap_or(-1);
                Ok(BcValue::I32(index))
            }
            BUILTIN_STRING_AS_BYTES => {
                let s = str_arg(handles, 0)?;
                Ok(ret_value(handles, HostValue::bytes(s.as_bytes().to_vec())))
            }
            BUILTIN_COLLECTION_LEN => {
                let value = ref_arg(handles, 0)?;
                let len = match &value {
                    HostValue::Array(items) | HostValue::List(items) => items.borrow().len(),
                    HostValue::Map(items) => items.borrow().len(),
                    HostValue::Set(items) => items.borrow().len(),
                    HostValue::Queue(items) => items.borrow().len(),
                    HostValue::Str(s) => s.chars().count(),
                    HostValue::Bytes(b) => b.borrow().len(),
                    _ => {
                        return Err(VmError::Native(
                            "len expects a string or collection value".into(),
                        ))
                    }
                };
                Ok(BcValue::I32(len as i32))
            }
            BUILTIN_BYTES_LEN => match ref_arg(handles, 0)? {
                HostValue::Bytes(b) => Ok(BcValue::I32(b.borrow().len() as i32)),
                _ => Err(VmError::Native("bytes.len expects byte[]".into())),
            },
            BUILTIN_BYTES_AS_STRING => match ref_arg(handles, 0)? {
                HostValue::Bytes(b) => {
                    let text = std::str::from_utf8(&b.borrow())
                        .map_err(|e| {
                            VmError::Native(format!(
                                "bytes.as_string: invalid UTF-8 at byte {}",
                                e.valid_up_to()
                            ))
                        })?
                        .to_owned();
                    Ok(ret_str(handles, text))
                }
                _ => Err(VmError::Native("bytes.as_string expects byte[]".into())),
            },
            BUILTIN_BYTES_GET => {
                let data = match ref_arg(handles, 0)? {
                    HostValue::Bytes(b) => b,
                    _ => return Err(VmError::Native("bytes.get expects byte[]".into())),
                };
                let index = int_arg(1)?;
                let bytes = data.borrow();
                if index < 0 || index as usize >= bytes.len() {
                    return Err(VmError::Native(format!(
                        "byte[] index {index} out of bounds (length {})",
                        bytes.len()
                    )));
                }
                Ok(BcValue::I32(bytes[index as usize] as i32))
            }
            BUILTIN_LIST_NEW => Ok(ret_value(handles, HostValue::list(Vec::new()))),
            BUILTIN_ARRAY_NEW => Ok(ret_value(handles, HostValue::array(Vec::new()))),
            BUILTIN_MAP_NEW => Ok(ret_value(handles, HostValue::map(Vec::new()))),
            BUILTIN_SET_NEW => Ok(ret_value(handles, HostValue::set(Vec::new()))),
            BUILTIN_QUEUE_NEW => Ok(ret_value(handles, HostValue::queue(VecDeque::new()))),
            BUILTIN_SEQ_PUSH_REF
            | BUILTIN_SEQ_PUSH_I32
            | BUILTIN_SEQ_PUSH_I64
            | BUILTIN_SEQ_PUSH_F64
            | BUILTIN_SEQ_PUSH_BOOL => {
                let coll = ref_arg(handles, 0)?;
                let value = match builtin {
                    BUILTIN_SEQ_PUSH_REF => ref_arg(handles, 1)?,
                    BUILTIN_SEQ_PUSH_I32 | BUILTIN_SEQ_PUSH_I64 => HostValue::Int(int_arg(1)?),
                    BUILTIN_SEQ_PUSH_F64 => match args.get(1) {
                        Some(BcValue::F64(v)) => HostValue::Float(*v),
                        _ => {
                            return Err(VmError::Native(format!(
                                "WBC builtin {builtin} arg 1: expected f64"
                            )))
                        }
                    },
                    _ => HostValue::Bool(int_arg(1)? != 0),
                };
                match &coll {
                    HostValue::Array(items) | HostValue::List(items) => {
                        items.borrow_mut().push(value);
                    }
                    HostValue::Queue(items) => items.borrow_mut().push_back(value),
                    _ => {
                        return Err(VmError::Native(format!(
                            "WBC builtin {builtin} arg 0: expected array/list/queue"
                        )))
                    }
                }
                Ok(BcValue::I64(0))
            }
            BUILTIN_SEQ_POP_REF
            | BUILTIN_SEQ_POP_I32
            | BUILTIN_SEQ_POP_I64
            | BUILTIN_SEQ_POP_F64
            | BUILTIN_SEQ_POP_BOOL => {
                let coll = ref_arg(handles, 0)?;
                let item = match &coll {
                    HostValue::Array(items) | HostValue::List(items) => {
                        items.borrow_mut().pop()
                    }
                    HostValue::Queue(items) => items.borrow_mut().pop_front(),
                    _ => {
                        return Err(VmError::Native(format!(
                            "WBC builtin {builtin} arg 0: expected array/list/queue"
                        )))
                    }
                }
                .ok_or_else(|| {
                    VmError::Native(format!("WBC builtin {builtin}: pop from empty collection"))
                })?;
                pop_or_get_result(builtin, handles, item)
            }
            BUILTIN_SEQ_GET_REF
            | BUILTIN_SEQ_GET_I32
            | BUILTIN_SEQ_GET_I64
            | BUILTIN_SEQ_GET_F64
            | BUILTIN_SEQ_GET_BOOL => {
                let coll = ref_arg(handles, 0)?;
                let index = int_arg(1)?;
                let item = seq_index(&coll, builtin, index)?;
                pop_or_get_result(builtin, handles, item)
            }
            BUILTIN_SEQ_SET_REF
            | BUILTIN_SEQ_SET_I32
            | BUILTIN_SEQ_SET_I64
            | BUILTIN_SEQ_SET_F64
            | BUILTIN_SEQ_SET_BOOL => {
                let coll = ref_arg(handles, 0)?;
                let index = int_arg(1)?;
                let value = match builtin {
                    BUILTIN_SEQ_SET_REF => ref_arg(handles, 2)?,
                    BUILTIN_SEQ_SET_I32 | BUILTIN_SEQ_SET_I64 => {
                        HostValue::Int(match args.get(2) {
                            Some(BcValue::I32(v)) => *v as i64,
                            Some(BcValue::I64(v)) => *v,
                            _ => {
                                return Err(VmError::Native(format!(
                                    "WBC builtin {builtin} arg 2: expected integer"
                                )))
                            }
                        })
                    }
                    BUILTIN_SEQ_SET_F64 => match args.get(2) {
                        Some(BcValue::F64(v)) => HostValue::Float(*v),
                        _ => {
                            return Err(VmError::Native(format!(
                                "WBC builtin {builtin} arg 2: expected f64"
                            )))
                        }
                    },
                    _ => HostValue::Bool(match args.get(2) {
                        Some(BcValue::I64(v)) => *v != 0,
                        Some(BcValue::Bool(v)) => *v,
                        _ => {
                            return Err(VmError::Native(format!(
                                "WBC builtin {builtin} arg 2: expected bool"
                            )))
                        }
                    }),
                };
                let mut slot = seq_index_mut(&coll, builtin, index)?;
                *slot = value;
                Ok(BcValue::I64(0))
            }
            BUILTIN_SEQ_INSERT_REF
            | BUILTIN_SEQ_INSERT_I32
            | BUILTIN_SEQ_INSERT_I64
            | BUILTIN_SEQ_INSERT_F64
            | BUILTIN_SEQ_INSERT_BOOL => {
                let coll = ref_arg(handles, 0)?;
                let index = int_arg(1)?;
                let value = match builtin {
                    BUILTIN_SEQ_INSERT_REF => ref_arg(handles, 2)?,
                    BUILTIN_SEQ_INSERT_I32 | BUILTIN_SEQ_INSERT_I64 => {
                        HostValue::Int(match args.get(2) {
                            Some(BcValue::I32(v)) => *v as i64,
                            Some(BcValue::I64(v)) => *v,
                            _ => {
                                return Err(VmError::Native(format!(
                                    "WBC builtin {builtin} arg 2: expected integer"
                                )))
                            }
                        })
                    }
                    BUILTIN_SEQ_INSERT_F64 => match args.get(2) {
                        Some(BcValue::F64(v)) => HostValue::Float(*v),
                        _ => {
                            return Err(VmError::Native(format!(
                                "WBC builtin {builtin} arg 2: expected f64"
                            )))
                        }
                    },
                    _ => HostValue::Bool(match args.get(2) {
                        Some(BcValue::I64(v)) => *v != 0,
                        Some(BcValue::Bool(v)) => *v,
                        _ => {
                            return Err(VmError::Native(format!(
                                "WBC builtin {builtin} arg 2: expected bool"
                            )))
                        }
                    }),
                };
                let (HostValue::Array(items) | HostValue::List(items)) = &coll else {
                    return Err(VmError::Native(format!(
                        "WBC builtin {builtin} arg 0: expected array/list"
                    )));
                };
                let mut items = items.borrow_mut();
                if index < 0 || index as usize > items.len() {
                    return Err(VmError::Native("insert index out of bounds".into()));
                }
                items.insert(index as usize, value);
                Ok(BcValue::I64(0))
            }
            BUILTIN_SEQ_CONTAINS_REF
            | BUILTIN_SEQ_CONTAINS_I32
            | BUILTIN_SEQ_CONTAINS_I64
            | BUILTIN_SEQ_CONTAINS_F64
            | BUILTIN_SEQ_CONTAINS_BOOL => {
                let coll = ref_arg(handles, 0)?;
                let needle = match builtin {
                    BUILTIN_SEQ_CONTAINS_REF => ref_arg(handles, 1)?,
                    BUILTIN_SEQ_CONTAINS_I32 | BUILTIN_SEQ_CONTAINS_I64 => {
                        HostValue::Int(int_arg(1)?)
                    }
                    BUILTIN_SEQ_CONTAINS_F64 => match args.get(1) {
                        Some(BcValue::F64(v)) => HostValue::Float(*v),
                        _ => {
                            return Err(VmError::Native(format!(
                                "WBC builtin {builtin} arg 1: expected f64"
                            )))
                        }
                    },
                    _ => HostValue::Bool(int_arg(1)? != 0),
                };
                let found = match &coll {
                    HostValue::Array(items)
                    | HostValue::List(items)
                    | HostValue::Set(items) => {
                        items.borrow().iter().any(|v| values_equal(v, &needle))
                    }
                    HostValue::Queue(items) => {
                        items.borrow().iter().any(|v| values_equal(v, &needle))
                    }
                    _ => {
                        return Err(VmError::Native(format!(
                            "WBC builtin {builtin} arg 0: expected collection"
                        )))
                    }
                };
                Ok(BcValue::I64(i64::from(found)))
            }
            BUILTIN_COLLECTION_CLEAR => {
                let coll = ref_arg(handles, 0)?;
                match &coll {
                    HostValue::Array(items) | HostValue::List(items) => items.borrow_mut().clear(),
                    HostValue::Map(items) => items.borrow_mut().clear(),
                    HostValue::Set(items) => items.borrow_mut().clear(),
                    HostValue::Queue(items) => items.borrow_mut().clear(),
                    _ => {
                        return Err(VmError::Native(
                            "WBC clear arg 0: expected collection".into(),
                        ))
                    }
                }
                Ok(BcValue::I64(0))
            }
            BUILTIN_SEQ_JOIN_REF => {
                let coll = ref_arg(handles, 0)?;
                let sep = str_arg(handles, 1)?;
                let parts: Vec<String> = match &coll {
                    HostValue::Array(items) | HostValue::List(items) => {
                        items.borrow().iter().map(|v| v.display()).collect()
                    }
                    HostValue::Queue(items) => {
                        items.borrow().iter().map(|v| v.display()).collect()
                    }
                    _ => {
                        return Err(VmError::Native(
                            "WBC join arg 0: expected array/list/queue".into(),
                        ))
                    }
                };
                Ok(ret_str(handles, parts.join(&*sep)))
            }
            id if (BUILTIN_JSON_ORDER_NEW..=BUILTIN_JSON_ORDER_SET_BOOL).contains(&id) => {
                let map_arg = |handles: &HostHandleTable, index: usize| -> Result<Rc<RefCell<Vec<(HostValue, HostValue)>>>, VmError> {
                    match ref_arg(handles, index)? {
                        HostValue::Map(map) => Ok(map),
                        other => Err(VmError::Native(format!(
                            "json.order object expected, found `{}`",
                            other.type_name()
                        ))),
                    }
                };
                match id {
                    BUILTIN_JSON_ORDER_NEW => Ok(ret_value(handles, HostValue::map(Vec::new()))),
                    BUILTIN_JSON_ORDER_PARSE => {
                        let text = str_arg(handles, 0)?;
                        let parsed = crate::json_order::parse(text.as_ref())
                            .map_err(|e| VmError::Native(format!("invalid json: {e}")))?;
                        Ok(ret_value(handles, crate::builtins::wj_to_value(parsed)))
                    }
                    BUILTIN_JSON_ORDER_SET | BUILTIN_JSON_ORDER_SET_BOOL => {
                        let map = map_arg(handles, 0)?;
                        let key = str_arg(handles, 1)?.to_string();
                        let value = if id == BUILTIN_JSON_ORDER_SET_BOOL {
                            match args.get(2).copied().unwrap_or(BcValue::I64(0)) {
                                BcValue::Bool(flag) => HostValue::Bool(flag),
                                BcValue::I64(bits) => HostValue::Bool(bits != 0),
                                BcValue::I32(bits) => HostValue::Bool(bits != 0),
                                other => bc_to_host(other, handles),
                            }
                        } else {
                            bc_to_host(
                                args.get(2).copied().unwrap_or(BcValue::I64(0)),
                                handles,
                            )
                        };
                        let mut map = map.borrow_mut();
                        if let Some((_, slot)) = map.iter_mut().find(|(candidate, _)| {
                            matches!(candidate, HostValue::Str(text) if text.as_ref() == key)
                        }) {
                            *slot = value;
                        } else {
                            map.push((HostValue::str(key), value));
                        }
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_JSON_ORDER_GET => {
                        let map = map_arg(handles, 0)?;
                        let key = str_arg(handles, 1)?;
                        let found = map
                            .borrow()
                            .iter()
                            .find(|(candidate, _)| {
                                matches!(candidate, HostValue::Str(text) if text.as_ref() == key.as_ref())
                            })
                            .map(|(_, value)| value.clone())
                            .unwrap_or(HostValue::Void);
                        Ok(ret_value(handles, found))
                    }
                    BUILTIN_JSON_ORDER_HAS => {
                        let map = map_arg(handles, 0)?;
                        let key = str_arg(handles, 1)?;
                        let exists = map.borrow().iter().any(|(candidate, _)| {
                            matches!(candidate, HostValue::Str(text) if text.as_ref() == key.as_ref())
                        });
                        Ok(BcValue::I64(i64::from(exists)))
                    }
                    BUILTIN_JSON_ORDER_KEYS => {
                        let map = map_arg(handles, 0)?;
                        let keys: Vec<HostValue> =
                            map.borrow().iter().map(|(key, _)| key.clone()).collect();
                        Ok(ret_value(handles, HostValue::array(keys)))
                    }
                    BUILTIN_JSON_ORDER_REMOVE => {
                        let map = map_arg(handles, 0)?;
                        let key = str_arg(handles, 1)?;
                        let mut map = map.borrow_mut();
                        if let Some(pos) = map.iter().position(|(candidate, _)| {
                            matches!(candidate, HostValue::Str(text) if text.as_ref() == key.as_ref())
                        }) {
                            map.remove(pos);
                        }
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_JSON_ORDER_STRINGIFY => {
                        let value = bc_to_host(
                            args.first().copied().unwrap_or(BcValue::Ref(0)),
                            handles,
                        );
                        let mut out = String::new();
                        crate::builtins::value_json_write(
                            &value,
                            &mut out,
                            0,
                            crate::Span::default(),
                        )
                        .map_err(|error| VmError::Native(error.message))?;
                        Ok(ret_str(handles, out))
                    }
                    BUILTIN_JSON_ORDER_AS_I64 => {
                        let value = bc_to_host(
                            args.first().copied().unwrap_or(BcValue::Ref(0)),
                            handles,
                        );
                        value.as_i64().map(BcValue::I64).ok_or_else(|| {
                            VmError::Native(format!(
                                "expected an integer, found `{}`",
                                value.type_name()
                            ))
                        })
                    }
                    BUILTIN_JSON_ORDER_AS_F64 => {
                        let value = bc_to_host(
                            args.first().copied().unwrap_or(BcValue::Ref(0)),
                            handles,
                        );
                        value.as_f64().map(BcValue::F64).ok_or_else(|| {
                            VmError::Native(format!(
                                "expected a number, found `{}`",
                                value.type_name()
                            ))
                        })
                    }
                    BUILTIN_JSON_ORDER_AS_BOOL => {
                        let value = bc_to_host(
                            args.first().copied().unwrap_or(BcValue::Ref(0)),
                            handles,
                        );
                        match value {
                            HostValue::Bool(flag) => Ok(BcValue::I64(i64::from(flag))),
                            other => Err(VmError::Native(format!(
                                "expected `bool`, found `{}`",
                                other.type_name()
                            ))),
                        }
                    }
                    BUILTIN_JSON_ORDER_AS_STRING => {
                        let value = bc_to_host(
                            args.first().copied().unwrap_or(BcValue::Ref(0)),
                            handles,
                        );
                        let text = match &value {
                            HostValue::Str(text) => text.to_string(),
                            other => other.display(),
                        };
                        Ok(ret_str(handles, text))
                    }
                    _ => unreachable!(),
                }
            }
            id if (BUILTIN_JSON_PARSE..=BUILTIN_YAML_STRINGIFY).contains(&id) => {
                use crate::builtins::{json_get, json_remove, json_set, parse_json_path};
                use serde_json::{Map as JsonMap, Value as JsonValue};
                match id {
                    BUILTIN_JSON_PARSE => {
                        let text = str_arg(handles, 0)?;
                        let value: JsonValue = serde_json::from_str(&text)
                            .map_err(|e| VmError::Native(format!("invalid json: {e}")))?;
                        Ok(ret_json(handles, value))
                    }
                    BUILTIN_JSON_STRINGIFY => {
                        let j = json_arg(handles, 0)?;
                        let text = serde_json::to_string(&*j.borrow())
                            .map_err(|e| VmError::Native(format!("cannot serialize json: {e}")))?;
                        Ok(ret_str(handles, text))
                    }
                    BUILTIN_JSON_PRETTY => {
                        let j = json_arg(handles, 0)?;
                        let text = serde_json::to_string_pretty(&*j.borrow())
                            .map_err(|e| VmError::Native(format!("cannot serialize json: {e}")))?;
                        Ok(ret_str(handles, text))
                    }
                    BUILTIN_JSON_GET => {
                        let j = json_arg(handles, 0)?;
                        let path = str_arg(handles, 1)?;
                        let segments = parse_json_path(&path);
                        let found = json_get(&j.borrow(), &segments)
                            .cloned()
                            .unwrap_or(JsonValue::Null);
                        Ok(ret_json(handles, found))
                    }
                    BUILTIN_JSON_HAS => {
                        let j = json_arg(handles, 0)?;
                        let path = str_arg(handles, 1)?;
                        let segments = parse_json_path(&path);
                        let found = json_get(&j.borrow(), &segments).is_some();
                        Ok(BcValue::I64(i64::from(found)))
                    }
                    BUILTIN_JSON_SET => {
                        let j = json_arg(handles, 0)?;
                        let path = str_arg(handles, 1)?;
                        let new_value = json_arg(handles, 2)?;
                        let value = new_value.borrow().clone();
                        let segments = parse_json_path(&path);
                        json_set(&mut j.borrow_mut(), &segments, value)
                            .map_err(VmError::Native)?;
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_JSON_REMOVE => {
                        let j = json_arg(handles, 0)?;
                        let path = str_arg(handles, 1)?;
                        let segments = parse_json_path(&path);
                        json_remove(&mut j.borrow_mut(), &segments)
                            .map_err(VmError::Native)?;
                        Ok(BcValue::I64(0))
                    }
                    BUILTIN_JSON_AS_STRING => {
                        let j = json_arg(handles, 0)?;
                        let j = j.borrow();
                        let text = match &*j {
                            JsonValue::String(s) => s.clone(),
                            JsonValue::Null => String::new(),
                            JsonValue::Bool(b) => b.to_string(),
                            JsonValue::Number(n) => n.to_string(),
                            other => serde_json::to_string(other).unwrap_or_default(),
                        };
                        Ok(ret_str(handles, text))
                    }
                    BUILTIN_JSON_AS_I64 => {
                        let j = json_arg(handles, 0)?;
                        let j = j.borrow();
                        if let Some(v) = j.as_i64() {
                            Ok(BcValue::I64(v))
                        } else if let Some(v) = j.as_f64() {
                            Ok(BcValue::I64(v as i64))
                        } else if let Some(s) = j.as_str() {
                            s.trim()
                                .parse::<i64>()
                                .map(BcValue::I64)
                                .map_err(|_| VmError::Native(format!("cannot parse `{s}` as i64")))
                        } else {
                            Err(VmError::Native("json value is not a number".into()))
                        }
                    }
                    BUILTIN_JSON_AS_F64 => {
                        let j = json_arg(handles, 0)?;
                        let j = j.borrow();
                        if let Some(v) = j.as_f64() {
                            Ok(BcValue::F64(v))
                        } else if let Some(s) = j.as_str() {
                            s.trim()
                                .parse::<f64>()
                                .map(BcValue::F64)
                                .map_err(|_| VmError::Native(format!("cannot parse `{s}` as f64")))
                        } else {
                            Err(VmError::Native("json value is not a number".into()))
                        }
                    }
                    BUILTIN_JSON_AS_BOOL => {
                        let j = json_arg(handles, 0)?;
                        let j = j.borrow();
                        if let Some(v) = j.as_bool() {
                            Ok(BcValue::I64(i64::from(v)))
                        } else if let Some(v) = j.as_i64() {
                            Ok(BcValue::I64(i64::from(v != 0)))
                        } else {
                            Err(VmError::Native("json value is not a bool".into()))
                        }
                    }
                    BUILTIN_JSON_TYPE => {
                        let j = json_arg(handles, 0)?;
                        let j = j.borrow();
                        let ty = match &*j {
                            JsonValue::Null => "null",
                            JsonValue::Bool(_) => "bool",
                            JsonValue::Number(n) if n.is_i64() || n.is_u64() => "int",
                            JsonValue::Number(_) => "float",
                            JsonValue::String(_) => "string",
                            JsonValue::Array(_) => "array",
                            JsonValue::Object(_) => "object",
                        };
                        Ok(ret_str(handles, ty.to_string()))
                    }
                    BUILTIN_JSON_LEN => {
                        let j = json_arg(handles, 0)?;
                        let j = j.borrow();
                        let len = match &*j {
                            JsonValue::Array(a) => a.len(),
                            JsonValue::Object(o) => o.len(),
                            JsonValue::String(s) => s.chars().count(),
                            _ => 0,
                        };
                        Ok(BcValue::I32(len as i32))
                    }
                    BUILTIN_JSON_KEYS => {
                        let j = json_arg(handles, 0)?;
                        let keys: Vec<String> = match &*j.borrow() {
                            JsonValue::Object(o) => o.keys().cloned().collect(),
                            JsonValue::Array(a) => (0..a.len()).map(|i| i.to_string()).collect(),
                            _ => Vec::new(),
                        };
                        let items: Vec<HostValue> =
                            keys.into_iter().map(HostValue::str).collect();
                        Ok(ret_value(handles, HostValue::array(items)))
                    }
                    BUILTIN_JSON_ARRAY => Ok(ret_json(handles, JsonValue::Array(Vec::new()))),
                    BUILTIN_JSON_OBJECT => Ok(ret_json(handles, JsonValue::Object(JsonMap::new()))),
                    BUILTIN_JSON_NULL => Ok(ret_json(handles, JsonValue::Null)),
                    BUILTIN_JSON_FROM_STRING => {
                        let s = str_arg(handles, 0)?;
                        Ok(ret_json(handles, JsonValue::String(s.to_string())))
                    }
                    BUILTIN_JSON_FROM_I64 => Ok(ret_json(handles, JsonValue::from(int_arg(0)?))),
                    BUILTIN_JSON_FROM_F64 => {
                        let value = match args.first() {
                            Some(BcValue::F64(v)) => *v,
                            _ => return Err(VmError::Native("expected f64".into())),
                        };
                        Ok(ret_json(handles, JsonValue::from(value)))
                    }
                    BUILTIN_JSON_FROM_BOOL => {
                        let value = match args.first() {
                            Some(BcValue::I64(v)) => *v != 0,
                            Some(BcValue::Bool(v)) => *v,
                            _ => return Err(VmError::Native("expected bool".into())),
                        };
                        Ok(ret_json(handles, JsonValue::Bool(value)))
                    }
                    BUILTIN_JSON_PUSH => {
                        let j = json_arg(handles, 0)?;
                        let value = json_arg(handles, 1)?.borrow().clone();
                        let mut guard = j.borrow_mut();
                        match &mut *guard {
                            JsonValue::Array(items) => {
                                items.push(value);
                                Ok(BcValue::I64(0))
                            }
                            _ => Err(VmError::Native("json.push requires an array".into())),
                        }
                    }
                    BUILTIN_JSON_PUT => {
                        let j = json_arg(handles, 0)?;
                        let key = str_arg(handles, 1)?;
                        let value = json_arg(handles, 2)?.borrow().clone();
                        let mut guard = j.borrow_mut();
                        match &mut *guard {
                            JsonValue::Object(obj) => {
                                obj.insert(key.to_string(), value);
                                Ok(BcValue::I64(0))
                            }
                            _ => Err(VmError::Native("json.put requires an object".into())),
                        }
                    }
                    BUILTIN_YAML_PARSE => {
                        let text = str_arg(handles, 0)?;
                        let yaml: serde_yaml::Value = serde_yaml::from_str(&text)
                            .map_err(|e| VmError::Native(format!("invalid yaml: {e}")))?;
                        let json = serde_yaml_to_json(yaml)?;
                        Ok(ret_json(handles, json))
                    }
                    BUILTIN_YAML_STRINGIFY => {
                        let j = json_arg(handles, 0)?;
                        let text = serde_yaml::to_string(&*j.borrow())
                            .map_err(|e| VmError::Native(format!("cannot serialize yaml: {e}")))?;
                        Ok(ret_str(handles, text))
                    }
                    _ => unreachable!(),
                }
            }
            id if typed_collection_op(id).is_some() => {
                let (kind, key_tag, val_tag) = typed_collection_op(id).unwrap();
                let coll = ref_arg(handles, 0)?;
                match kind {
                    0 => {
                        let key = typed_elem_to_host(
                            args.get(1).ok_or_else(|| VmError::Native("missing key".into()))?,
                            handles,
                            key_tag,
                        )?;
                        let value = typed_elem_to_host(
                            args.get(2).ok_or_else(|| VmError::Native("missing value".into()))?,
                            handles,
                            val_tag,
                        )?;
                        let HostValue::Map(map) = &coll else {
                            return Err(VmError::Native("map.set expects map".into()));
                        };
                        let mut map = map.borrow_mut();
                        if let Some((_, slot)) =
                            map.iter_mut().find(|(k, _)| values_equal(k, &key))
                        {
                            *slot = value;
                        } else {
                            map.push((key, value));
                        }
                        Ok(BcValue::I64(0))
                    }
                    1 | 2 | 4 => {
                        let key = typed_elem_to_host(
                            args.get(1).ok_or_else(|| VmError::Native("missing key".into()))?,
                            handles,
                            key_tag,
                        )?;
                        let HostValue::Map(map) = &coll else {
                            return Err(VmError::Native("map op expects map".into()));
                        };
                        if kind == 4 {
                            let removed = {
                                let mut map = map.borrow_mut();
                                map.iter()
                                    .position(|(k, _)| values_equal(k, &key))
                                    .map(|index| map.remove(index).1)
                            };
                            let removed = removed.ok_or_else(|| {
                                VmError::Native("map key not found".into())
                            })?;
                            return typed_elem_to_bc(removed, handles, val_tag);
                        }
                        let found = map
                            .borrow()
                            .iter()
                            .find(|(k, _)| values_equal(k, &key))
                            .map(|(_, v)| v.clone());
                        let value = match found {
                            Some(v) => v,
                            None if kind == 2 => typed_elem_to_host(
                                args.get(2).ok_or_else(|| {
                                    VmError::Native("missing default value".into())
                                })?,
                                handles,
                                val_tag,
                            )?,
                            None => return Err(VmError::Native("map key not found".into())),
                        };
                        typed_elem_to_bc(value, handles, val_tag)
                    }
                    3 => {
                        let key = typed_elem_to_host(
                            args.get(1).ok_or_else(|| VmError::Native("missing key".into()))?,
                            handles,
                            key_tag,
                        )?;
                        let HostValue::Map(map) = &coll else {
                            return Err(VmError::Native("map.has expects map".into()));
                        };
                        let found = map.borrow().iter().any(|(k, _)| values_equal(k, &key));
                        Ok(BcValue::I64(i64::from(found)))
                    }
                    5 | 6 | 7 => {
                        let value = typed_elem_to_host(
                            args.get(1)
                                .ok_or_else(|| VmError::Native("missing element".into()))?,
                            handles,
                            key_tag,
                        )?;
                        let HostValue::Set(set) = &coll else {
                            return Err(VmError::Native("set op expects set".into()));
                        };
                        let mut set = set.borrow_mut();
                        match kind {
                            5 => {
                                if set.iter().any(|v| values_equal(v, &value)) {
                                    Ok(BcValue::I64(0))
                                } else {
                                    set.push(value);
                                    Ok(BcValue::I64(1))
                                }
                            }
                            6 => {
                                let found =
                                    set.iter().any(|v| values_equal(v, &value));
                                Ok(BcValue::I64(i64::from(found)))
                            }
                            _ => {
                                if let Some(pos) =
                                    set.iter().position(|v| values_equal(v, &value))
                                {
                                    set.remove(pos);
                                    Ok(BcValue::I64(1))
                                } else {
                                    Ok(BcValue::I64(0))
                                }
                            }
                        }
                    }
                    _ => unreachable!(),
                }
            }
            BUILTIN_MAP_SET_REF => {
                let coll = ref_arg(handles, 0)?;
                let key = ref_arg(handles, 1)?;
                let value = ref_arg(handles, 2)?;
                let HostValue::Map(map) = &coll else {
                    return Err(VmError::Native("WBC map set arg 0: expected map".into()));
                };
                let mut map = map.borrow_mut();
                if let Some((_, slot)) = map.iter_mut().find(|(k, _)| values_equal(k, &key)) {
                    *slot = value;
                } else {
                    map.push((key, value));
                }
                Ok(BcValue::I64(0))
            }
            BUILTIN_MAP_GET_REF | BUILTIN_MAP_GETOR_REF => {
                let coll = ref_arg(handles, 0)?;
                let key = ref_arg(handles, 1)?;
                let HostValue::Map(map) = &coll else {
                    return Err(VmError::Native(
                        "WBC map get arg 0: expected map".into(),
                    ));
                };
                let found = map
                    .borrow()
                    .iter()
                    .find(|(k, _)| values_equal(k, &key))
                    .map(|(_, v)| v.clone());
                let value = match found {
                    Some(v) => v,
                    None if builtin == BUILTIN_MAP_GETOR_REF => ref_arg(handles, 2)?,
                    None => return Err(VmError::Native("map key not found".into())),
                };
                Ok(ret_value(handles, value))
            }
            BUILTIN_MAP_HAS_REF => {
                let coll = ref_arg(handles, 0)?;
                let key = ref_arg(handles, 1)?;
                let HostValue::Map(map) = &coll else {
                    return Err(VmError::Native(
                        "WBC map has arg 0: expected map".into(),
                    ));
                };
                let found = map.borrow().iter().any(|(k, _)| values_equal(k, &key));
                Ok(BcValue::I64(i64::from(found)))
            }
            BUILTIN_MAP_REMOVE_REF => {
                let coll = ref_arg(handles, 0)?;
                let key = ref_arg(handles, 1)?;
                let HostValue::Map(map) = &coll else {
                    return Err(VmError::Native(
                        "WBC map remove arg 0: expected map".into(),
                    ));
                };
                let removed = {
                    let mut map = map.borrow_mut();
                    map.iter()
                        .position(|(k, _)| values_equal(k, &key))
                        .map(|index| map.remove(index).1)
                }
                .ok_or_else(|| VmError::Native("map key not found".into()))?;
                Ok(ret_value(handles, removed))
            }
            BUILTIN_SET_ADD_REF | BUILTIN_SET_REMOVE_REF => {
                let coll = ref_arg(handles, 0)?;
                let value = ref_arg(handles, 1)?;
                let HostValue::Set(set) = &coll else {
                    return Err(VmError::Native(
                        "WBC set op arg 0: expected set".into(),
                    ));
                };
                let mut set = set.borrow_mut();
                if builtin == BUILTIN_SET_ADD_REF {
                    if set.iter().any(|v| values_equal(v, &value)) {
                        Ok(BcValue::I64(0))
                    } else {
                        set.push(value);
                        Ok(BcValue::I64(1))
                    }
                } else if let Some(pos) = set.iter().position(|v| values_equal(v, &value)) {
                    set.remove(pos);
                    Ok(BcValue::I64(1))
                } else {
                    Ok(BcValue::I64(0))
                }
            }
            BUILTIN_SET_HAS_REF => {
                let coll = ref_arg(handles, 0)?;
                let value = ref_arg(handles, 1)?;
                let HostValue::Set(set) = &coll else {
                    return Err(VmError::Native(
                        "WBC set has arg 0: expected set".into(),
                    ));
                };
                let found = set.borrow().iter().any(|v| values_equal(v, &value));
                Ok(BcValue::I64(i64::from(found)))
            }
            BUILTIN_BYTES_NEW => {
                let n = int_arg(0)?;
                let n = n.max(0) as usize;
                Ok(ret_value(handles, HostValue::bytes(vec![0u8; n])))
            }
            BUILTIN_BYTES_FROM_STRING => {
                let s = str_arg(handles, 0)?;
                Ok(ret_value(handles, HostValue::bytes(s.as_bytes().to_vec())))
            }
            BUILTIN_BYTES_SET => {
                let data = match ref_arg(handles, 0)? {
                    HostValue::Bytes(b) => b,
                    _ => return Err(VmError::Native("bytes.set expects byte[]".into())),
                };
                let index = int_arg(1)?;
                let value = int_arg(2)? as u8;
                let mut bytes = data.borrow_mut();
                if index < 0 || index as usize >= bytes.len() {
                    return Err(VmError::Native(format!(
                        "byte[] index {index} out of bounds (length {})",
                        bytes.len()
                    )));
                }
                bytes[index as usize] = value;
                Ok(BcValue::I64(0))
            }
            BUILTIN_BYTES_SLICE => {
                let data = match ref_arg(handles, 0)? {
                    HostValue::Bytes(b) => b,
                    _ => return Err(VmError::Native("bytes.slice expects byte[]".into())),
                };
                let start = int_arg(1)?;
                let end = int_arg(2)?;
                let bytes = data.borrow();
                let n = bytes.len() as i64;
                if start < 0 || end < 0 || start > end || end > n {
                    return Err(VmError::Native(format!(
                        "byte[] slice {start}..{end} out of bounds (length {n})"
                    )));
                }
                let slice = bytes[start as usize..end as usize].to_vec();
                drop(bytes);
                Ok(ret_value(handles, HostValue::bytes(slice)))
            }
            BUILTIN_BYTES_CLEAR => {
                let data = match ref_arg(handles, 0)? {
                    HostValue::Bytes(b) => b,
                    _ => return Err(VmError::Native("bytes.clear expects byte[]".into())),
                };
                data.borrow_mut().clear();
                crate::value::bump_bytes_generation(&data);
                Ok(BcValue::I64(0))
            }
            BUILTIN_MAP_KEYS_REF | BUILTIN_MAP_VALUES_REF => {
                let coll = ref_arg(handles, 0)?;
                let HostValue::Map(map) = &coll else {
                    return Err(VmError::Native(
                        "WBC map keys/values arg 0: expected map".into(),
                    ));
                };
                let map = map.borrow();
                let items: Vec<HostValue> = if builtin == BUILTIN_MAP_KEYS_REF {
                    map.iter().map(|(k, _)| k.clone()).collect()
                } else {
                    map.iter().map(|(_, v)| v.clone()).collect()
                };
                drop(map);
                Ok(ret_value(handles, HostValue::array(items)))
            }
            BUILTIN_SET_VALUES_REF => {
                let coll = ref_arg(handles, 0)?;
                let HostValue::Set(set) = &coll else {
                    return Err(VmError::Native(
                        "WBC set.values arg 0: expected set".into(),
                    ));
                };
                let items = set.borrow().clone();
                Ok(ret_value(handles, HostValue::array(items)))
            }
            BUILTIN_I32_TO_STRING | BUILTIN_U32_TO_STRING => {
                let text = match args.first() {
                    Some(BcValue::I32(v)) => {
                        if builtin == BUILTIN_U32_TO_STRING {
                            (*v as u32).to_string()
                        } else {
                            v.to_string()
                        }
                    }
                    _ => {
                        return Err(VmError::Native(format!(
                            "WBC builtin {builtin} arg 0: expected i32"
                        )))
                    }
                };
                Ok(ret_str(handles, text))
            }
            BUILTIN_I64_TO_STRING | BUILTIN_U64_TO_STRING => {
                let text = match args.first() {
                    Some(BcValue::I64(v)) => {
                        if builtin == BUILTIN_U64_TO_STRING {
                            (*v as u64).to_string()
                        } else {
                            v.to_string()
                        }
                    }
                    _ => {
                        return Err(VmError::Native(format!(
                            "WBC builtin {builtin} arg 0: expected i64"
                        )))
                    }
                };
                Ok(ret_str(handles, text))
            }
            BUILTIN_F64_TO_STRING => match args.first() {
                Some(BcValue::F64(v)) => Ok(ret_str(handles, crate::value::format_float(*v))),
                _ => Err(VmError::Native("WBC builtin f64_to_string: expected f64".into())),
            },
            BUILTIN_BOOL_TO_STRING => {
                let value = match args.first() {
                    Some(BcValue::Bool(v)) => *v,
                    Some(BcValue::I64(v)) => *v != 0,
                    Some(BcValue::I32(v)) => *v != 0,
                    _ => {
                        return Err(VmError::Native(
                            "WBC builtin bool_to_string: expected bool".into(),
                        ))
                    }
                };
                Ok(ret_str(handles, value.to_string()))
            }
            BUILTIN_REF_TO_STRING => {
                let value = ref_arg(handles, 0)?;
                Ok(ret_str(handles, value.display()))
            }
            BUILTIN_SEQ_IS_EMPTY => {
                let coll = ref_arg(handles, 0)?;
                let empty = match &coll {
                    HostValue::Array(items)
                    | HostValue::List(items)
                    | HostValue::Set(items) => items.borrow().is_empty(),
                    HostValue::Map(items) => items.borrow().is_empty(),
                    HostValue::Queue(items) => items.borrow().is_empty(),
                    HostValue::Bytes(b) => b.borrow().is_empty(),
                    HostValue::Str(s) => s.is_empty(),
                    _ => {
                        return Err(VmError::Native(
                            "WBC is_empty arg 0: expected collection".into(),
                        ))
                    }
                };
                Ok(BcValue::I64(i64::from(empty)))
            }
            BUILTIN_IO_READ_LINE => Ok(ret_str(
                handles,
                crate::builtins::io_read_line_default(),
            )),
            BUILTIN_IO_READ_BYTES | BUILTIN_IO_WRITE_BYTES => {
                let mut host_args = Vec::with_capacity(args.len());
                for value in args.iter() {
                    host_args.push(bc_to_host(*value, handles));
                }
                let result = if builtin == BUILTIN_IO_READ_BYTES {
                    crate::builtins::io_read_bytes_values(&host_args, 0, crate::Span::default())
                } else {
                    crate::builtins::io_write_bytes_values(&host_args, 0, crate::Span::default())
                }
                .map_err(|error| VmError::Native(error.message))?;
                Ok(host_to_bc(&result, handles))
            }
            other => Err(VmError::Native(format!(
                "WBC builtin {other} is not supported by hybrid host"
            ))),
        }
    }

    fn collection_snapshot(
        &mut self,
        value: &BcValue,
        tag: u32,
    ) -> Result<Vec<BcValue>, VmError> {
        let BcValue::Ref(handle) = *value else {
            return Err(VmError::Native(
                "WBC collection callback: receiver is not a reference".into(),
            ));
        };
        let collection = self
            .handles
            .resolve(handle)
            .cloned()
            .ok_or_else(|| VmError::Native("WBC collection callback: invalid receiver handle".into()))?;
        let items = match collection {
            HostValue::Array(items) | HostValue::List(items) => items.borrow().clone(),
            _ => {
                return Err(VmError::Native(
                    "WBC collection callback: receiver is not an array/list".into(),
                ))
            }
        };
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let converted = match tag {
                0 => host_to_bc(&item, self.handles),
                1 => match item {
                    HostValue::Int(v) => BcValue::I32(v as i32),
                    HostValue::UInt(v) => BcValue::I32(v as i32),
                    _ => return Err(VmError::Native("WBC collection callback: expected i32".into())),
                },
                2 => match item {
                    HostValue::Int(v) => BcValue::I64(v),
                    HostValue::UInt(v) => BcValue::I64(v as i64),
                    _ => return Err(VmError::Native("WBC collection callback: expected i64".into())),
                },
                3 => match item {
                    HostValue::Float(v) => BcValue::F64(v),
                    _ => return Err(VmError::Native("WBC collection callback: expected f64".into())),
                },
                4 => match item {
                    HostValue::Bool(v) => BcValue::I64(i64::from(v)),
                    HostValue::Int(v) => BcValue::I64(i64::from(v != 0)),
                    HostValue::UInt(v) => BcValue::I64(i64::from(v != 0)),
                    _ => return Err(VmError::Native("WBC collection callback: expected bool".into())),
                },
                _ => return Err(VmError::Native("WBC collection callback: unknown element tag".into())),
            };
            out.push(converted);
        }
        Ok(out)
    }

    fn make_collection_like(
        &mut self,
        template: &BcValue,
        tag: u32,
        items: Vec<BcValue>,
    ) -> Result<BcValue, VmError> {
        let BcValue::Ref(handle) = *template else {
            return Err(VmError::Native(
                "WBC collection callback: template is not a reference".into(),
            ));
        };
        let is_array = match self.handles.resolve(handle) {
            Some(HostValue::Array(_)) => true,
            Some(HostValue::List(_)) => false,
            _ => {
                return Err(VmError::Native(
                    "WBC collection callback: template is not an array/list".into(),
                ))
            }
        };
        let mut converted = Vec::with_capacity(items.len());
        for item in items {
            let host = match tag {
                0 => match item {
                    BcValue::Ref(h) => self
                        .handles
                        .resolve(h)
                        .cloned()
                        .ok_or_else(|| VmError::Native("WBC collection callback: invalid element handle".into()))?,
                    _ => return Err(VmError::Native("WBC collection callback: expected reference element".into())),
                },
                1 => match item {
                    BcValue::I32(v) => HostValue::Int(v as i64),
                    BcValue::I64(v) => HostValue::Int(v),
                    _ => return Err(VmError::Native("WBC collection callback: expected i32 element".into())),
                },
                2 => match item {
                    BcValue::I64(v) => HostValue::Int(v),
                    BcValue::I32(v) => HostValue::Int(v as i64),
                    _ => return Err(VmError::Native("WBC collection callback: expected i64 element".into())),
                },
                3 => match item {
                    BcValue::F64(v) => HostValue::Float(v),
                    _ => return Err(VmError::Native("WBC collection callback: expected f64 element".into())),
                },
                4 => match item {
                    BcValue::I64(v) => HostValue::Bool(v != 0),
                    BcValue::I32(v) => HostValue::Bool(v != 0),
                    BcValue::Bool(v) => HostValue::Bool(v),
                    _ => return Err(VmError::Native("WBC collection callback: expected bool element".into())),
                },
                _ => return Err(VmError::Native("WBC collection callback: unknown element tag".into())),
            };
            converted.push(host);
        }
        let value = if is_array {
            HostValue::array(converted)
        } else {
            HostValue::list(converted)
        };
        Ok(BcValue::Ref(self.handles.insert(value, TypeHandle(0))))
    }

    fn exception_is_type(&mut self, thrown: &BcValue, catch_type: TypeHandle) -> bool {
        let BcValue::Ref(handle) = thrown else {
            return false;
        };
        let Some(actual) = self.handles.type_of(*handle) else {
            return false;
        };
        if actual == catch_type {
            return true;
        }
        // 当前 WangMeta 类型段只直接记录接口实现；类继承字段接入后在此继续沿父类链判定。
        self.symbols
            .and_then(|symbols| symbols.type_def(actual))
            .is_some_and(|def| def.interfaces.contains(&catch_type))
    }

    fn get_global(&mut self, slot: u32, expected: RegType) -> Result<BcValue, VmError> {
        let Some(globals) = self.globals.as_ref() else {
            return Err(VmError::Native(format!(
                "hybrid host: global slots are not attached (slot {slot})"
            )));
        };
        let storage = globals.lock().map_err(|_| {
            VmError::Native("hybrid host: global storage lock poisoned".into())
        })?;
        storage.get(slot, expected)
    }

    fn set_global(&mut self, slot: u32, value: BcValue) -> Result<(), VmError> {
        let Some(globals) = self.globals.as_ref() else {
            return Err(VmError::Native(format!(
                "hybrid host: global slots are not attached (slot {slot})"
            )));
        };
        let mut storage = globals.lock().map_err(|_| {
            VmError::Native("hybrid host: global storage lock poisoned".into())
        })?;
        storage.set(slot, value)
    }

    fn inline_sum_make(
        &mut self,
        layout_code: u32,
        variant_high: u32,
        payload: Option<BcValue>,
    ) -> Result<BcValue, VmError> {
        let layout = InlineSum::from_code(layout_code)
            .ok_or_else(|| VmError::Native(format!("invalid inline sum layout {layout_code}")))?;
        let variant = match variant_high {
            0 => layout.family().variants()[0],
            1 => layout.family().variants()[1],
            _ => return Err(VmError::Native("invalid inline sum variant".into())),
        };
        let host_payload = match payload {
            Some(value) => {
                if layout == InlineSum::RcOptionI64 {
                    Some(bc_to_host(value, &*self.handles))
                } else {
                    let codec = layout
                        .payload(variant)
                        .ok_or_else(|| VmError::Native("inline sum variant has no payload".into()))?;
                    Some(match (codec, value) {
                        (SumPayload::Bool, BcValue::I64(value)) => HostValue::Bool(value != 0),
                        (SumPayload::Bool, BcValue::Bool(value)) => HostValue::Bool(value),
                        (SumPayload::Bool, BcValue::I32(value)) => HostValue::Bool(value != 0),
                        (SumPayload::Signed(width), BcValue::I32(value)) => {
                            if matches!(width, SumWidth::W64) {
                                HostValue::Int(i64::from(value))
                            } else {
                                HostValue::Int(i64::from(value))
                            }
                        }
                        (SumPayload::Signed(_), BcValue::I64(value)) => HostValue::Int(value),
                        (SumPayload::Unsigned(width), BcValue::I32(value)) => {
                            if matches!(width, SumWidth::W64) {
                                HostValue::UInt(u64::from(value as u32))
                            } else {
                                HostValue::UInt(u64::from(value as u32))
                            }
                        }
                        (SumPayload::Unsigned(_), BcValue::I64(value)) => {
                            HostValue::UInt(value as u64)
                        }
                        (SumPayload::Float(_), BcValue::F64(value)) => HostValue::Float(value),
                        (SumPayload::OwnedStr, BcValue::Ref(handle))
                        | (SumPayload::OwnedBytes, BcValue::Ref(handle)) => self
                            .handles
                            .resolve(handle)
                            .cloned()
                            .ok_or_else(|| VmError::Native("invalid inline sum payload handle".into()))?,
                        _ => {
                            return Err(VmError::Native(
                                "inline sum payload does not match its declared layout".into(),
                            ))
                        }
                    })
                }
            }
            None => None,
        };
        let value = if layout == InlineSum::RcOptionI64 {
            match variant {
                InlineVariant::None => HostValue::LocalRcOption(LocalRcOption::None),
                _ => {
                    return Err(VmError::Native(
                        "an owned Some requires Weak.Upgrade".into(),
                    ))
                }
            }
        } else {
            HostValue::sum_value(layout, variant, host_payload.as_ref())
                .ok_or_else(|| VmError::Native("invalid checked inline-sum payload".into()))?
        };
        Ok(BcValue::Ref(self.handles.insert(value, TypeHandle(0))))
    }

    fn inline_sum_variant(
        &mut self,
        value: BcValue,
        layout_code: u32,
    ) -> Result<u32, VmError> {
        let layout = InlineSum::from_code(layout_code)
            .ok_or_else(|| VmError::Native(format!("invalid inline sum layout {layout_code}")))?;
        let BcValue::Ref(handle) = value else {
            return Err(VmError::TypeFault {
                expected: RegType::Ref,
                found: value.reg_type(),
            });
        };
        let host = self
            .handles
            .resolve(handle)
            .ok_or_else(|| VmError::Native("invalid inline sum handle".into()))?;
        if host.inline_layout() != Some(layout) {
            return Err(VmError::Native("inline sum layout mismatch".into()));
        }
        let variant = host
            .inline_variant()
            .ok_or_else(|| VmError::Native("expected an inline sum value".into()))?;
        Ok(u32::from(matches!(
            variant,
            InlineVariant::Some | InlineVariant::Err
        )))
    }

    fn inline_sum_payload(
        &mut self,
        value: BcValue,
        layout_code: u32,
        variant_high: u32,
    ) -> Result<BcValue, VmError> {
        let layout = InlineSum::from_code(layout_code)
            .ok_or_else(|| VmError::Native(format!("invalid inline sum layout {layout_code}")))?;
        let BcValue::Ref(handle) = value else {
            return Err(VmError::TypeFault {
                expected: RegType::Ref,
                found: value.reg_type(),
            });
        };
        let host = self
            .handles
            .resolve(handle)
            .cloned()
            .ok_or_else(|| VmError::Native("invalid inline sum handle".into()))?;
        if host.inline_layout() != Some(layout) {
            return Err(VmError::Native("inline sum layout mismatch".into()));
        }
        let variant = match variant_high {
            0 => layout.family().variants()[0],
            1 => layout.family().variants()[1],
            _ => return Err(VmError::Native("invalid inline sum variant".into())),
        };
        if host.inline_variant() != Some(variant) {
            return Err(VmError::Native("inline sum variant mismatch".into()));
        }
        let payload = host
            .inline_payload()
            .ok_or_else(|| VmError::Native("inline sum payload missing".into()))?;
        if layout == InlineSum::RcOptionI64 {
            return Ok(BcValue::Ref(self.handles.insert(payload, TypeHandle(0))));
        }
        let codec = layout
            .payload(variant)
            .ok_or_else(|| VmError::Native("inline sum variant has no payload".into()))?;
        Ok(match (codec, payload) {
            (SumPayload::Bool, HostValue::Bool(value)) => BcValue::I64(i64::from(value)),
            (SumPayload::Signed(width), HostValue::Int(value)) => {
                if matches!(width, SumWidth::W64) {
                    BcValue::I64(value)
                } else {
                    BcValue::I32(value as i32)
                }
            }
            (SumPayload::Signed(width), HostValue::UInt(value)) => {
                if matches!(width, SumWidth::W64) {
                    BcValue::I64(value as i64)
                } else {
                    BcValue::I32(value as i32)
                }
            }
            (SumPayload::Unsigned(width), HostValue::UInt(value)) => {
                if matches!(width, SumWidth::W64) {
                    BcValue::I64(value as i64)
                } else {
                    BcValue::I32(value as i32)
                }
            }
            (SumPayload::Unsigned(width), HostValue::Int(value)) => {
                if matches!(width, SumWidth::W64) {
                    BcValue::I64(value)
                } else {
                    BcValue::I32(value as i32)
                }
            }
            (SumPayload::Float(_), HostValue::Float(value)) => BcValue::F64(value),
            (SumPayload::OwnedStr, payload @ HostValue::Str(_))
            | (SumPayload::OwnedBytes, payload @ HostValue::Bytes(_)) => {
                BcValue::Ref(self.handles.insert(payload, TypeHandle(0)))
            }
            _ => {
                return Err(VmError::Native(
                    "inline sum payload does not match its declared layout".into(),
                ))
            }
        })
    }

    fn poll_reload(&mut self) -> Result<(), VmError> {
        if let Some(slot) = &self.reload_slot {
            if slot.lock().expect("reload slot poisoned").is_some() {
                return Err(VmError::Reload);
            }
        }
        Ok(())
    }

    fn make_i32_list(&mut self, items: Vec<i32>) -> Result<BcValue, VmError> {
        let values = items
            .into_iter()
            .map(|item| HostValue::Int(i64::from(item)))
            .collect();
        Ok(BcValue::Ref(
            self.handles.insert(HostValue::list(values), TypeHandle(0)),
        ))
    }

    fn inline_sum_equals(
        &mut self,
        left: BcValue,
        right: BcValue,
        layout_code: u32,
    ) -> Result<bool, VmError> {
        let layout = InlineSum::from_code(layout_code)
            .ok_or_else(|| VmError::Native(format!("invalid inline sum layout {layout_code}")))?;
        let (BcValue::Ref(left_handle), BcValue::Ref(right_handle)) = (left, right) else {
            return Err(VmError::TypeFault {
                expected: RegType::Ref,
                found: left.reg_type(),
            });
        };
        let left = self
            .handles
            .resolve(left_handle)
            .ok_or_else(|| VmError::Native("invalid inline sum handle".into()))?;
        let right = self
            .handles
            .resolve(right_handle)
            .ok_or_else(|| VmError::Native("invalid inline sum handle".into()))?;
        if left.inline_layout() != Some(layout) || right.inline_layout() != Some(layout) {
            return Err(VmError::Native("inline sum layout mismatch".into()));
        }
        Ok(values_equal(left, right))
    }
}

// ------------------------- 注册表 / 热更改绑 -------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct LoadSummary {
    pub image_id: u32,
    pub generation: u32,
    pub exports: Vec<String>,
    pub method_count: usize,
    /// 本次改绑（rebind）的方法槽数量；首次加载为 0。
    pub rebound: usize,
}

/// 宿主侧 slab 匹配上下文：target / CPU 特性 / 布局摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlabHostContext {
    pub target: ArchiveTarget,
    pub cpu_features: String,
    pub layout_digest: String,
}

struct PreparedLoad {
    lib: LoadedLib,
    generation: u32,
    storage: Arc<Mutex<GlobalStorage>>,
}

/// 主 VM 持有的 hybrid 模块注册表。
#[derive(Default)]
pub struct HybridRegistry {
    table: MethodTable,
    libs: HashMap<u32, LoadedLib>,
    exports: HashMap<String, (u32, MethodHandle, ExportKind)>,
    /// 归档的旧代库；在途帧退出前保留其代码与镜像，不参与新调用分发。
    archived: Vec<LoadedLib>,
    /// 跨边界引用句柄表（跨 reload 存活，不清空）。
    handles: HostHandleTable,
    /// 显式注册的原生方法闭包。
    natives: Arc<Mutex<HashMap<MethodHandle, RegisteredNative>>>,
    /// 当前在途 WBC 帧计数；热更归档的旧代库在计数归零前不回收。
    inflight: u32,
    /// 宿主匹配上下文；未设置时 native slab 一律回退 WBC。
    slab_context: Option<SlabHostContext>,
    /// `(image_id, generation)` → 全局变量槽位状态；同代主调用与 worker 共享。
    globals: HashMap<(u32, u32), Arc<Mutex<GlobalStorage>>>,
    /// 已校验的替换镜像邮箱；由宿主 watch 线程写入，WBC 在语句边界协作重载。
    reload_slot: WbcReloadSlot,
    /// 当前宿主进程参数，供 WBC `Sys.OsArgs`/`Os.Args` 与 VM 对齐。
    host_args: Option<Arc<Vec<String>>>,
    /// 网络/WS 句柄注册表，跨 WBC 调用存活。
    net: NetRegistryArc,
}

impl HybridRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_host_args(&mut self, args: Vec<String>) {
        self.host_args = Some(Arc::new(args));
    }

    pub fn reload_slot(&self) -> WbcReloadSlot {
        self.reload_slot.clone()
    }

    pub fn offer_reload(&self, bytes: Vec<u8>) {
        *self.reload_slot.lock().expect("reload slot poisoned") = Some(bytes);
    }

    pub fn take_reload(&self) -> Option<Vec<u8>> {
        self.reload_slot.lock().expect("reload slot poisoned").take()
    }

    pub fn set_slab_context(&mut self, context: SlabHostContext) {
        self.slab_context = Some(context);
    }

    pub fn clear_slab_context(&mut self) {
        self.slab_context = None;
    }

    /// 原生 slab 是否可在当前宿主执行，且存在已注册的原生闭包。
    fn native_usable(&self, lib: &LoadedLib, handle: MethodHandle) -> bool {
        let Some(slab) = lib.native_slab() else {
            return false;
        };
        let Some(ctx) = &self.slab_context else {
            return false;
        };
        if slab
            .check_host(
                ctx.target,
                WY_ABI_VERSION,
                WBC_ABI_VERSION,
                &ctx.cpu_features,
                &ctx.layout_digest,
            )
            .is_err()
        {
            return false;
        }
        // 没有可执行原生入口时，按方法级回退表继续走 WBC 冷路径。
        self.natives.lock().map(|n| n.contains_key(&handle)).unwrap_or(false)
    }

    /// 查询某个库中方法的实际分发决策（Native / Wbc）。
    pub fn resolve_dispatch(
        &self,
        image_id: u32,
        handle: MethodHandle,
    ) -> Option<ResolvedDispatch> {
        let lib = self.resolve_lib(image_id)?;
        let native_usable = self.native_usable(lib, handle);
        lib.fallback_table().resolve(handle, native_usable)
    }

    pub fn table(&self) -> &MethodTable {
        &self.table
    }

    pub fn export_names(&self) -> Vec<String> {
        self.exports.keys().cloned().collect()
    }

    /// 显式注册一个原生方法闭包；若已加载镜像包含同一方法句柄，注册签名
    /// 必须与镜像 ABI 签名一致，否则拒绝注册。
    pub fn register_native(
        &mut self,
        handle: MethodHandle,
        sig: MethodSig,
        call: Box<
            dyn FnMut(&[BcValue], &mut HostHandleTable) -> Result<BcValue, VmError> + Send,
        >,
    ) -> Result<(), VmModuleError> {
        for lib in self.libs.values().chain(self.archived.iter()) {
            if let Some(expected) = lib.symbols().native_sig(handle) {
                if *expected != sig {
                    return Err(VmModuleError::BadImage(format!(
                        "E_NATIVE_SIGNATURE_MISMATCH: native signature for method {} is {:?}, image requires {:?}",
                        handle.0, sig, expected
                    )));
                }
            }
        }
        self.natives
            .lock()
            .expect("native registry poisoned")
            .insert(handle, RegisteredNative { sig, call });
        Ok(())
    }

    pub fn native_sig(&self, handle: MethodHandle) -> Option<MethodSig> {
        self.natives
            .lock()
            .ok()
            .and_then(|n| n.get(&handle).map(|native| native.sig.clone()))
    }

    pub fn handles(&self) -> &HostHandleTable {
        &self.handles
    }

    pub fn handles_mut(&mut self) -> &mut HostHandleTable {
        &mut self.handles
    }

    /// 登记主 VM 引用值，返回跨边界句柄。
    pub fn register_handle(&mut self, value: HostValue) -> u64 {
        self.handles.insert_pinned(value, TypeHandle(0))
    }

    /// 回查句柄对应的主 VM 引用值（克隆）；失效返回 `None`。
    pub fn resolve_handle(&self, handle: u64) -> Option<HostValue> {
        self.handles.resolve(handle).cloned()
    }

    pub fn release_handle(&mut self, handle: u64) -> bool {
        self.handles.remove(handle)
    }

    pub fn handle_count(&self) -> usize {
        self.handles.live()
    }

    /// 该句柄是否仍被任一当前/归档代全局槽引用。
    pub fn handle_referenced_by_globals(&self, handle: u64) -> bool {
        self.globals.values().any(|storage| {
            storage
                .lock()
                .map(|storage| {
                    storage
                        .slots
                        .iter()
                        .any(|slot| matches!(*slot, BcValue::Ref(held) if held == handle))
                })
                // A poisoned lock cannot prove the handle unreferenced.
                .unwrap_or(true)
        })
    }

    /// 仅释放候选中未被全局槽引用的句柄；返回实际释放数量。
    pub fn release_handles_unreferenced(&mut self, candidates: &[u64]) -> usize {
        let mut removed = 0usize;
        for &handle in candidates {
            if self.handles.is_pinned(handle) || self.handle_referenced_by_globals(handle) {
                continue;
            }
            if self.handles.remove(handle) {
                removed += 1;
            }
        }
        removed
    }

    /// 进入一个在途 WBC 帧；返回代际计数快照。
    pub fn enter_frame(&mut self) -> u32 {
        self.inflight += 1;
        self.inflight
    }

    /// 退出一个在途 WBC 帧；归零后可回收归档旧代库。
    pub fn exit_frame(&mut self) {
        self.inflight = self.inflight.saturating_sub(1);
    }

    pub fn inflight(&self) -> u32 {
        self.inflight
    }

    /// 在途帧全部退出后，回收归档的旧代库代码与镜像。
    pub fn drain_archived(&mut self) {
        if self.inflight == 0 {
            self.archived.clear();
            let live: std::collections::HashSet<(u32, u32)> = self
                .libs
                .iter()
                .map(|(id, lib)| (*id, lib.generation()))
                .collect();
            self.globals.retain(|key, _| live.contains(key));
        }
    }

    /// Verify a signed WBC hot-update envelope, enforce strict WBC / target /
    /// ABI / pure-interpreter / anti-rollback admission, then install the
    /// payload and commit the security epoch.
    #[cfg(feature = "publisher-archives")]
    pub fn load_signed_update(
        &mut self,
        envelope: &[u8],
        policy: &crate::hybrid::update::signed::UpdateSigningPolicy<'_>,
        host: crate::hybrid::update::HotUpdateHost,
        store: Option<&dyn crate::hybrid::update::RollbackStore>,
    ) -> Result<LoadSummary, VmModuleError> {
        let verified = crate::hybrid::update::signed::verify_envelope(envelope, policy)
            .map_err(|e| VmModuleError::BadImage(format!("signed update rejected: {e:?}")))?;
        self.load_verified_update(&verified, host, store)
    }

    /// Install an envelope already verified by a [`TrustProvider`]. The caller
    /// must only pass a `VerifiedEnvelope` produced by a trusted provider.
    #[cfg(feature = "publisher-archives")]
    pub(crate) fn load_verified_update(
        &mut self,
        verified: &crate::hybrid::update::signed::VerifiedEnvelope<'_>,
        host: crate::hybrid::update::HotUpdateHost,
        store: Option<&dyn crate::hybrid::update::RollbackStore>,
    ) -> Result<LoadSummary, VmModuleError> {
        use crate::hybrid::update::{admit_wbc_update, HotUpdateFacts, RollbackStore};
        let image = Lib2Image::decode(verified.payload).map_err(VmModuleError::Load)?;
        if image.native_slab.is_some() {
            return Err(VmModuleError::BadImage(
                "E_UPDATE_NATIVE_FORBIDDEN: hot updates contain WBC only".into(),
            ));
        }
        let contract = crate::hybrid::ExecutionContract {
            requested: crate::hybrid::ExecutionMode::Wbc,
            wbc_methods: image.code.methods.len(),
            unresolved_methods: 0,
            skipped_functions: 0,
            native_slab_present: false,
            hot_update_native_allowed: false,
            apple_pure_interpreter_required: host.pure_interpreter_only,
            wbc_complete: true,
        };
        let facts = HotUpdateFacts {
            target: verified.target,
            wbc_abi: verified.wbc_abi,
            security_epoch: verified.security_epoch,
            contract: &contract,
        };
        let installed = match store {
            Some(store) => store
                .load()
                .map_err(|e| VmModuleError::BadImage(format!("E_UPDATE_ROLLBACK: {e}")))?,
            None => 0,
        };
        let admitted = admit_wbc_update(&facts, installed, &host)
            .map_err(|e| VmModuleError::BadImage(format!("signed update rejected: {e}")))?;
        // Preflight the complete load (decode, imports, global init) before
        // advancing the rollback epoch or touching installed image state.
        let handles_before = self.handles.clone();
        let prepared = match self.prepare_load(verified.payload, true) {
            Ok(prepared) => prepared,
            Err(error) => {
                self.handles = handles_before;
                return Err(error);
            }
        };
        if let Some(store) = store {
            if let Err(error) = store.commit(admitted.security_epoch) {
                self.handles = handles_before;
                return Err(VmModuleError::BadImage(format!(
                    "E_UPDATE_ROLLBACK: {error}"
                )));
            }
        }
        self.install_prepared(prepared)
    }

    /// 解码、解析外部符号并执行全局初始化；不提交方法表或替换当前库代。
    fn prepare_load(&mut self, bytes: &[u8], preserve_hot: bool) -> Result<PreparedLoad, VmModuleError> {
        let lib = LoadedLib::decode(bytes)?;
        let image_id = lib.image_id();

        // 外部符号解析：镜像 imports 声明的 MethodKey 必须能在本库方法表或既有槽表中解析；
        // 未知符号拒绝装载。
        for imp in &lib.image.imports {
            let known = self.table.handle_of(&imp.key).is_some()
                || lib.image.methods.iter().any(|m| {
                    m.key(ImageId(image_id)) == imp.key
                });
            if !known {
                return Err(VmModuleError::BadImage(format!(
                    "unresolved native import: owner={}, name_hash={:016x}, sig_hash={:016x}",
                    imp.key.owner.0, imp.key.name_hash, imp.key.signature_hash
                )));
            }
        }

        // 初始化全局槽位（在提交方法表前执行；失败不污染当前代）。
        let generation = lib.generation();
        let storage = Arc::new(Mutex::new(GlobalStorage::from_entries(lib.globals())));
        if let Some(init) = lib.global_init() {
            let symbols = lib.symbols().clone();
            let mut host = HybridHost::new_with_globals(
                &mut self.handles,
                Some(self.natives.clone()),
                Some(&symbols),
                Some(Arc::clone(&storage)),
            )
            .with_host_args(self.host_args.clone())
            .with_net(Some(self.net.clone()));
            lib.call_method(init, &[], &mut host)?;
        }
        if preserve_hot {
            if let Some(old) = self.libs.get(&image_id) {
                let old_gen = old.generation();
                if let Some(old_storage) = self.globals.get(&(image_id, old_gen)) {
                    let old_guard = old_storage.lock().map_err(|_| {
                        VmModuleError::Run(VmError::Native(
                            "hybrid registry: old global storage lock poisoned".into(),
                        ))
                    })?;
                    let mut new_guard = storage.lock().map_err(|_| {
                        VmModuleError::Run(VmError::Native(
                            "hybrid registry: new global storage lock poisoned".into(),
                        ))
                    })?;
                    new_guard.copy_hot_from(&old_guard, old, &lib)?;
                }
            }
        }
        Ok(PreparedLoad {
            lib,
            generation,
            storage,
        })
    }

    fn install_prepared(&mut self, prepared: PreparedLoad) -> Result<LoadSummary, VmModuleError> {
        let PreparedLoad {
            lib,
            generation,
            storage,
        } = prepared;
        let image_id = lib.image_id();
        let mut rebound = 0usize;
        let mut snapshots: Vec<(MethodHandle, crate::hybrid::abi::MethodEntry)> = Vec::new();
        let bind_result = (|| -> Result<(), VmModuleError> {
            for m in &lib.image.methods {
                let key = MethodKey::new(
                    ImageId(image_id),
                    m.owner,
                    &m.name,
                    &m.abi,
                );
                let handle = self.table.declare(key);
                let Some(code) = m.code else { continue };
                let imp = MethodImpl::Interpreted {
                    unit: code.unit,
                    method: code.method,
                };
                let entry = self.table.get(handle)?;
                snapshots.push((handle, entry));
                if entry.imp == MethodImpl::Unresolved {
                    self.table.bind(handle, imp)?;
                } else {
                    let next_generation = entry.generation + 1;
                    self.table.rebind(handle, next_generation, imp)?;
                    rebound += 1;
                }
            }
            Ok(())
        })();
        if let Err(err) = bind_result {
            // 回滚：已改绑的槽位恢复旧代实现与代际；旧代库不归档、句柄表不动。
            for (handle, entry) in snapshots {
                self.table.restore(handle, entry);
            }
            return Err(err);
        }

        // 归档被替换的旧代库。在途帧退出前保留；句柄表不清空，旧句柄继续有效。
        if let Some(old) = self.libs.remove(&image_id) {
            self.archived.push(old);
        }
        // 重建导出名 → 当前代库映射。
        for e in &lib.image.exports {
            self.exports.insert(
                e.name.clone(),
                (image_id, MethodHandle(e.handle), e.kind),
            );
        }
        let export_names = lib.export_names();
        let method_count = lib.image.methods.len();
        self.globals.insert((image_id, generation), storage);
        self.libs.insert(image_id, lib);
        Ok(LoadSummary {
            image_id,
            generation,
            exports: export_names,
            method_count,
            rebound,
        })
    }

    /// 冷加载一个库：首次加载 `bind`，替换时按代际 `rebind` 但重置 hot 全局。
    pub fn load_cold(&mut self, bytes: &[u8]) -> Result<LoadSummary, VmModuleError> {
        let prepared = self.prepare_load(bytes, false)?;
        self.install_prepared(prepared)
    }

    /// 加载或重新加载一个库并保留兼容的 hot 全局。首次加载 `bind`，后续同槽 `rebind`（代际严格递增）。
    pub fn load(&mut self, bytes: &[u8]) -> Result<LoadSummary, VmModuleError> {
        let prepared = self.prepare_load(bytes, true)?;
        self.install_prepared(prepared)
    }

    fn resolve_lib(&self, image_id: u32) -> Option<&LoadedLib> {
        self.libs
            .get(&image_id)
            .or_else(|| self.archived.iter().find(|l| l.image_id() == image_id))
    }

    /// 按导出名分发到当前代库执行。
    pub fn call_export(
        &mut self,
        name: &str,
        args: &[BcValue],
    ) -> Result<BcValue, VmModuleError> {
        let (image_id, handle, kind) = self
            .exports
            .get(name)
            .copied()
            .ok_or_else(|| VmModuleError::ExportNotFound(name.to_string()))?;
        if kind == ExportKind::Type {
            return Err(VmModuleError::ExportNotMethod(name.to_string()));
        }
        self.call_method_handle(image_id, handle, args)
    }

    /// 按方法句柄经槽表分发：先当前代库，再归档旧代库（在途帧兼容）。
    pub fn call_method_handle(
        &mut self,
        image_id: u32,
        handle: MethodHandle,
        args: &[BcValue],
    ) -> Result<BcValue, VmModuleError> {
        let lib = self
            .resolve_lib(image_id)
            .cloned()
            .ok_or_else(|| VmModuleError::ExportNotFound(format!("image {image_id}")))?;
        if lib
            .image
            .method_by_handle(handle)
            .is_some_and(|m| m.flags.contains(crate::hybrid::image::MethodFlags::SOURCE_ONLY))
        {
            return Err(VmModuleError::SourceOnlyMethod(handle));
        }
        let native_usable = self.native_usable(&lib, handle);
        let dispatch = lib
            .fallback_table()
            .resolve(handle, native_usable)
            .ok_or_else(|| VmModuleError::BadImage(format!(
                "method {} has neither native entry nor WBC fallback",
                handle.0
            )))?;
        if let ResolvedDispatch::Native(_) = dispatch {
            let sig = lib
                .symbols()
                .native_sig(handle)
                .ok_or_else(|| VmModuleError::UnboundMethod(handle))?
                .clone();
            if args.len() != sig.params.len() {
                return Err(VmModuleError::ArgCountMismatch {
                    expected: sig.params.len(),
                    found: args.len(),
                });
            }
            for (arg, expected) in args.iter().zip(sig.params.iter()) {
                if bc_reg_type(*arg) != *expected {
                    return Err(VmModuleError::TypeFault {
                        expected: *expected,
                        found: bc_reg_type(*arg),
                    });
                }
            }
            self.enter_frame();
            let call_result = {
                let mut natives = self.natives.lock().map_err(|_| {
                    VmModuleError::Run(VmError::Native(
                        "hybrid registry: native registry lock poisoned".into(),
                    ))
                })?;
                match natives.get_mut(&handle) {
                    Some(native) => (native.call)(args, &mut self.handles),
                    None => Err(VmError::Native(format!(
                        "hybrid registry: native slot {} missing",
                        handle.0
                    ))),
                }
            };
            self.exit_frame();
            return call_result.map_err(VmModuleError::Run);
        }
        let symbols = lib.symbols().clone();
        let global_key = (image_id, lib.generation());
        self.enter_frame();
        let result = {
            let storage = self.globals.get(&global_key).cloned();
            let mut host = HybridHost::new_with_globals(
                &mut self.handles,
                Some(self.natives.clone()),
                Some(&symbols),
                storage,
            )
            .with_reload_slot(Some(self.reload_slot.clone()))
            .with_host_args(self.host_args.clone())
            .with_net(Some(self.net.clone()));
            lib.call_method(handle, args, &mut host)
        };
        self.exit_frame();
        result
    }

    /// 按方法句柄全局分发：当前代库优先，归档旧代库兜底（在途帧兼容）。
    pub fn call_method_global(
        &mut self,
        handle: MethodHandle,
        args: &[BcValue],
    ) -> Result<BcValue, VmModuleError> {
        let current = self
            .libs
            .values()
            .find(|l| l.image.method_by_handle(handle).is_some())
            .map(|l| l.image_id());
        let image_id = current.or_else(|| {
            self.archived
                .iter()
                .find(|l| l.image.method_by_handle(handle).is_some())
                .map(|l| l.image_id())
        });
        let image_id = image_id.ok_or(VmModuleError::UnboundMethod(handle))?;
        self.call_method_handle(image_id, handle, args)
    }

    /// 已归档的旧代库数量（供诊断/代际清理）。
    pub fn archived_count(&self) -> usize {
        self.archived.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hybrid::bytecode::{Instruction, MethodCode, Op};

    fn demo_lib() -> (Vec<u8>, String, String) {
        let source = "pub fn fib(n: int) -> int { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); }\n\
pub fn add(a: int, b: int) -> int { return a + b; }\nfn main() { let _x = add(1, 2); }";
        let project = crate::driver::build_sources(
            "main.wang",
            &[("main.wang".into(), source.into())],
        )
        .unwrap();
        let (_lib, bytes, _report) =
            crate::hybrid::build::build_lib2_project(project, "demo").unwrap();
        let decoded = LoadedLib::decode(&bytes).unwrap();
        let fib = decoded
            .export_names()
            .into_iter()
            .find(|n| n.ends_with(".fib"))
            .unwrap();
        let add = decoded
            .export_names()
            .into_iter()
            .find(|n| n.ends_with(".add"))
            .unwrap();
        (bytes, fib, add)
    }

    #[test]
    fn decode_rejects_bad_magic_and_tampered() {
        let (bytes, _, _) = demo_lib();
        assert!(matches!(
            LoadedLib::decode(b"junkjunkjunk"),
            Err(VmModuleError::Load(Lib2Error::BadMagic))
        ));
        let mut bad = bytes.clone();
        let idx = bad.len() / 2;
        bad[idx] ^= 0x01;
        assert!(matches!(
            LoadedLib::decode(&bad),
            Err(VmModuleError::Load(Lib2Error::DigestMismatch))
        ));
        assert!(LoadedLib::decode(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn registry_rejects_invalid_bytecode_before_install() {
        let (bytes, fib, _) = demo_lib();
        let mut bad = Lib2Image::decode(&bytes).unwrap();
        bad.code.methods[0].code = vec![
            Instruction::new(Op::CallNative, 0, 0, 0, 424242),
            Instruction::new(Op::Ret, 0, 0, 0, 0),
        ];
        let bad_bytes = bad.encode().unwrap();
        let mut registry = HybridRegistry::new();
        registry.load(&bytes).unwrap();
        assert_eq!(
            registry.call_export(&fib, &[BcValue::I64(10)]).unwrap(),
            BcValue::I64(55)
        );
        let err = registry.load(&bad_bytes).unwrap_err();
        assert!(
            matches!(err, VmModuleError::Verify(BytecodeError::UnknownNative { handle: 424242, .. })),
            "{err:?}"
        );
        assert_eq!(
            registry.call_export(&fib, &[BcValue::I64(10)]).unwrap(),
            BcValue::I64(55)
        );
    }

    #[test]
    fn registry_loads_calls_and_rebinds() {
        let (bytes, fib, add) = demo_lib();
        let mut registry = HybridRegistry::new();
        let first = registry.load(&bytes).unwrap();
        assert_eq!(first.rebound, 0);
        assert!(first.exports.iter().any(|n| n == &fib));

        assert_eq!(
            registry.call_export(&fib, &[BcValue::I64(10)]).unwrap(),
            BcValue::I64(55)
        );
        assert_eq!(
            registry
                .call_export(&add, &[BcValue::I64(20), BcValue::I64(22)])
                .unwrap(),
            BcValue::I64(42)
        );

        // 热更：同槽 rebind，代际递增，旧代归档。
        let second = registry.load(&bytes).unwrap();
        assert_eq!(second.rebound, first.exports.len());
        assert_eq!(registry.archived_count(), 1);
        assert_eq!(
            registry.call_export(&fib, &[BcValue::I64(10)]).unwrap(),
            BcValue::I64(55)
        );
    }

    #[test]
    fn symbols_populate_native_and_field_tables_from_image() {
        let symbols = symbols_with_hero();
        assert_eq!(symbols.field_type(FieldHandle(0)), Some(RegType::I64));
        let (ty, name) = symbols.field_name(FieldHandle(0)).unwrap();
        assert_eq!(*ty, TypeHandle(3));
        assert_eq!(name, "hp");
        assert!(symbols.field_type(FieldHandle(99)).is_none());
    }

    #[test]
    fn call_method_global_dispatches_by_handle() {
        let (bytes, fib, _) = demo_lib();
        let mut registry = HybridRegistry::new();
        registry.load(&bytes).unwrap();
        let (_, handle, _) = registry.exports[&fib];
        let result = registry
            .call_method_global(handle, &[BcValue::I64(10)])
            .unwrap();
        assert_eq!(result, BcValue::I64(55));
    }

    #[test]
    fn unknown_export_errors() {
        let (bytes, _, _) = demo_lib();
        let mut registry = HybridRegistry::new();
        registry.load(&bytes).unwrap();
        assert!(matches!(
            registry.call_export("nope", &[]),
            Err(VmModuleError::ExportNotFound(_))
        ));
    }

    #[test]
    fn adapter_value_roundtrip() {
        for bc in [
            BcValue::I32(-3),
            BcValue::I64(42),
            BcValue::F64(1.5),
            BcValue::Bool(true),
            BcValue::Ref(7),
        ] {
            assert_eq!(AdapterValue::from_bc(bc).to_bc(), bc);
        }
        assert_eq!(AdapterValue::Void.to_bc(), BcValue::I64(0));
    }

    // ---- 句柄表：稳定、代际回收、跨 reload 不悬垂 ----

    #[test]
    fn handle_table_generation_rejects_stale_and_reuses_slots() {
        fn eq(v: Option<&HostValue>, expect: &HostValue) -> bool {
            v.map(|x| crate::value::values_equal(x, expect))
                .unwrap_or(false)
        }
        let mut table = HostHandleTable::new();
        let a = table.insert(HostValue::Int(1), TypeHandle(1));
        let b = table.insert(HostValue::Int(2), TypeHandle(1));
        assert_ne!(a, 0);
        assert!(eq(table.resolve(a), &HostValue::Int(1)));
        assert_eq!(table.live(), 2);

        assert!(table.remove(a));
        assert!(table.resolve(a).is_none());
        assert!(!table.remove(a));

        // 槽位复用：新句柄复用下标但代际递增，旧句柄仍失效。
        let c = table.insert(HostValue::Int(3), TypeHandle(2));
        assert!(table.resolve(a).is_none());
        assert!(eq(table.resolve(c), &HostValue::Int(3)));
        assert_eq!(table.live(), 2);
        assert!(table.remove(b));
        assert_eq!(table.live(), 1);
    }

    #[test]
    fn string_constants_are_interned_until_handle_removed() {
        let mut table = HostHandleTable::new();
        let a = table.intern_string("王/WBC");
        let b = table.intern_string("王/WBC");
        assert_eq!(a, b);
        assert!(matches!(table.resolve(a), Some(HostValue::Str(s)) if &**s == "王/WBC"));

        assert!(table.remove(a));
        let c = table.intern_string("王/WBC");
        assert_ne!(a, c);
    }

    #[test]
    fn handles_survive_reload_and_ref_roundtrip() {
        let (bytes, fib, _) = demo_lib();
        let mut registry = HybridRegistry::new();
        registry.load(&bytes).unwrap();

        // reload 前登记一个主 VM 对象引用；reload 不清空句柄表。
        let obj = HostValue::obj(Obj {
            key: "Hero".into(),
            name: "Hero".into(),
            fields: vec![("hp".into(), HostValue::Int(99))],
        });
        let handle = registry.register_handle(obj);
        assert!(registry.resolve_handle(handle).is_some());

        registry.reload_hybrid_for_test(&bytes);
        assert_eq!(registry.handle_count(), 1);
        let back = registry.resolve_handle(handle).unwrap();
        let HostValue::Obj(o) = back else { panic!("handle must map back to object") };
        let hp = o.borrow().get("hp").cloned().unwrap();
        assert!(crate::value::values_equal(&hp, &HostValue::Int(99)));

        assert_eq!(
            registry.call_export(&fib, &[BcValue::I64(10)]).unwrap(),
            BcValue::I64(55)
        );
        registry.release_handle(handle);
        assert_eq!(registry.handle_count(), 0);
    }

    // ---- 跨边界对象调用：传对象进 WBC、字段读写、返回引用 ----

    fn object_field_unit() -> CodeUnit {
        // fn make(v: i64) -> i64 { let o = new Hero; o.hp = v; o.hp }
        CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::I64], RegType::I64),
                num_regs: 4,
                pool: vec![],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::NewObj, 1, 0, 0, 3), // r1 = new Hero (TypeHandle 3)
                    Instruction::new(Op::IsNull, 2, 1, 0, 0), // r2 = r1 == null
                    Instruction::new(Op::Jz, 2, 0, 0, 5),    // if not null continue
                    Instruction::new(Op::Const32, 3, 0, 0, 0),
                    Instruction::new(Op::Throw, 3, 0, 0, 0),
                    Instruction::new(Op::SetField, 1, 0, 0, 0), // o.hp = v
                    Instruction::new(Op::GetField, 2, 1, 0, 0), // r2 = o.hp
                    Instruction::new(Op::Ret, 2, 1, 0, 0),
                ],
            }],
        }
    }

    fn symbols_with_hero() -> LoadedSymbols {
        use crate::hybrid::image::{FieldDef, TypeDef, TypeKind, TypeLayout};
        let fields = vec![FieldDef {
            name: "hp".into(),
            ty: TypeRef::I64,
            offset: 0,
            size: 8,
        }];
        let types = vec![TypeDef {
            id: TypeHandle(3),
            name: "Hero".into(),
            kind: TypeKind::Struct,
            generic_params: 0,
            fields: fields.clone(),
            interfaces: vec![],
            layout: TypeLayout {
                size_bytes: 8,
                align_bytes: 8,
                ref_offsets: vec![],
            },
            layout_hash: [0u8; 32],
        }];
        let image = WangImage {
            image_id: ImageId(7),
            generation: 1,
            abi_version: 1,
            compiler_abi: 1,
            types,
            methods: vec![],
            exports: vec![],
            imports: vec![],
        };
        LoadedSymbols::from_image(&image)
    }

    #[test]
    fn host_adapter_object_field_roundtrip() {
        let mut handles = HostHandleTable::new();
        let symbols = symbols_with_hero();
        let natives: Arc<Mutex<HashMap<MethodHandle, RegisteredNative>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let mut host = HybridHost::new(&mut handles, Some(natives), Some(&symbols));

        let unit = object_field_unit();
        let fields: HashMap<FieldHandle, RegType> =
            [(FieldHandle(0), RegType::I64)].into_iter().collect();
        let natives_map: HashMap<MethodHandle, MethodSig> = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives_map,
            fields: &fields,
        };
        let result = crate::hybrid::bytecode::run(&unit, 0, &[BcValue::I64(99)], &mut host, &ctx)
            .unwrap();
        assert_eq!(result, BcValue::I64(99));
        // new_object 产生的对象留在句柄表内。
        assert_eq!(handles.live(), 1);
    }

    #[test]
    fn host_adapter_passes_host_object_through_boundary() {
        let mut handles = HostHandleTable::new();
        let symbols = symbols_with_hero();
        // 主 VM 侧已有一个对象，登记句柄后传入 WBC；WBC 读取字段并把引用带回。
        let obj = HostValue::obj(Obj {
            key: "Hero".into(),
            name: "Hero".into(),
            fields: vec![("hp".into(), HostValue::Int(42))],
        });
        let handle = handles.insert(obj, TypeHandle(3));
        let mut host = HybridHost::new(&mut handles, None, Some(&symbols));

        // 直接经适配器读字段：句柄 → 主 VM 对象 → 字段值映射回 WBC。
        let value = host.get_field(handle, FieldHandle(0)).unwrap();
        assert_eq!(value, BcValue::I64(42));

        // 写回主 VM 对象。
        host.set_field(handle, FieldHandle(0), BcValue::I64(77))
            .unwrap();
        let back = handles.resolve(handle).unwrap();
        let HostValue::Obj(o) = back else { panic!() };
        let hp = o.borrow().get("hp").cloned().unwrap();
        assert!(crate::value::values_equal(&hp, &HostValue::Int(77)));
    }

    // ---- 外部原生方法回跳 ----

    #[test]
    fn registered_native_closure_called_from_wbc() {
        let mut registry = HybridRegistry::new();
        let sig = MethodSig::new(vec![RegType::I64], RegType::I64);
        registry
            .register_native(
                MethodHandle(9),
                sig,
                Box::new(|args: &[BcValue], _h| Ok(BcValue::I64(args[0].as_i64_for_test() * 2))),
            )
            .unwrap();

        // fn caller(x: i64) -> i64 { NativeTwice(x) }
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::I64], RegType::I64),
                num_regs: 2,
                pool: vec![],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::CallNative, 1, 0, 1, 9),
                    Instruction::new(Op::Ret, 1, 1, 0, 0),
                ],
            }],
        };
        let mut natives = HashMap::new();
        natives.insert(
            MethodHandle(9),
            MethodSig::new(vec![RegType::I64], RegType::I64),
        );
        let fields = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives,
            fields: &fields,
        };
        let symbols = LoadedSymbols::default();
        let natives_map = registry.natives.clone();
        let mut host = HybridHost::new(
            &mut registry.handles,
            Some(natives_map),
            Some(&symbols),
        );
        let result = crate::hybrid::bytecode::run(&unit, 0, &[BcValue::I64(21)], &mut host, &ctx)
            .unwrap();
        assert_eq!(result, BcValue::I64(42));
    }

    #[test]
    fn unknown_native_and_field_rejected_by_verifier() {
        let unit = CodeUnit {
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
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives,
            fields: &fields,
        };
        let mut handles = HostHandleTable::new();
        let mut host = HybridHost::new(&mut handles, None, None);
        let err = crate::hybrid::bytecode::verify_unit(&unit.methods, &ctx).unwrap_err();
        assert!(matches!(err, BytecodeError::UnknownNative { handle: 42, .. }));

        // 未知字段同样拒绝。
        let field_unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::Ref], RegType::I64),
                num_regs: 2,
                pool: vec![],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::GetField, 1, 0, 0, 7),
                    Instruction::new(Op::Ret, 1, 1, 0, 0),
                ],
            }],
        };
        let err = crate::hybrid::bytecode::verify_unit(&field_unit.methods, &ctx).unwrap_err();
        assert!(matches!(err, BytecodeError::UnknownField { handle: 7, .. }));
        let _ = &mut host;
    }

    // ---- 异常传播：WBC 错误映射后注册表状态不坏 ----

    #[test]
    fn thrown_error_propagates_and_registry_stays_usable() {
        let (bytes, fib, _) = demo_lib();
        let mut registry = HybridRegistry::new();
        registry.load(&bytes).unwrap();

        // 构造一个必然 Throw 的单元；错误经 run 上抛。
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![], RegType::Void),
                num_regs: 1,
                pool: vec![],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::Const32, 0, 0, 0, 7),
                    Instruction::new(Op::Throw, 0, 0, 0, 0),
                ],
            }],
        };
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives,
            fields: &fields,
        };
        let mut handles = HostHandleTable::new();
        let mut host = HybridHost::new(&mut handles, None, None);
        let err = crate::hybrid::bytecode::run(&unit, 0, &[], &mut host, &ctx).unwrap_err();
        assert!(matches!(err, VmError::Thrown(BcValue::I32(7))));

        // 注册表未被错误弄坏：后续正常调用仍走当前代代码。
        assert_eq!(
            registry.call_export(&fib, &[BcValue::I64(10)]).unwrap(),
            BcValue::I64(55)
        );
    }

    // ---- 热更在途帧隔离 ----

    #[test]
    fn archived_old_lib_retained_while_inflight_and_drains_afterward() {
        let (bytes, _, _) = demo_lib();
        let mut registry = HybridRegistry::new();
        registry.load(&bytes).unwrap();
        registry.load(&bytes).unwrap();
        assert_eq!(registry.archived_count(), 1);

        // 模拟旧代帧仍在执行：在途计数 > 0 时归档不回收。
        registry.enter_frame();
        registry.drain_archived();
        assert_eq!(registry.archived_count(), 1);

        // 旧代帧退出后归档可回收。
        registry.exit_frame();
        registry.drain_archived();
        assert_eq!(registry.archived_count(), 0);
    }

    impl HybridRegistry {
        fn reload_hybrid_for_test(&mut self, bytes: &[u8]) {
            self.load(bytes).unwrap();
        }
    }

    // 测试辅助：避免在测试里暴露 as_i64 私有访问器。
    trait TestBcValue {
        fn as_i64_for_test(self) -> i64;
    }

    impl TestBcValue for BcValue {
        fn as_i64_for_test(self) -> i64 {
            match self {
                BcValue::I64(v) => v,
                BcValue::I32(v) => v as i64,
                other => panic!("not an int: {other:?}"),
            }
        }
    }
    #[test]
    fn host_builtin_string_and_bytes_ops_match_shared_semantics() {
        use crate::hybrid::bytecode::{
            Instruction, MethodCode, Op, PoolConst, BUILTIN_BYTES_AS_STRING, BUILTIN_BYTES_LEN,
            BUILTIN_STRING_AS_BYTES, BUILTIN_STRING_CONTAINS, BUILTIN_STRING_INDEX_OF,
            BUILTIN_STRING_LEN, BUILTIN_STRING_REPLACE, BUILTIN_STRING_SPLIT,
            BUILTIN_STRING_SUBSTR, BUILTIN_STRING_TO_F64, BUILTIN_STRING_TO_INT,
            BUILTIN_STRING_TO_UPPER, BUILTIN_STRING_TRIM,
        };
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![], RegType::I32),
                num_regs: 16,
                pool: vec![
                    PoolConst::Str("  wang  ".into()),
                    PoolConst::Str("Wang".into()),
                    PoolConst::Str("\u{738b}WBC".into()),
                ],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::Const64, 0, 0, 0, 0),
                    Instruction::new(Op::Const64, 1, 0, 0, 1),
                    Instruction::new(Op::CallBuiltin, 2, 0, 1, BUILTIN_STRING_TRIM),
                    Instruction::new(Op::CallBuiltin, 3, 2, 1, BUILTIN_STRING_TO_UPPER),
                    Instruction::new(Op::Mov, 4, 1, 0, 0),
                    Instruction::new(Op::CallBuiltin, 5, 3, 2, BUILTIN_STRING_CONTAINS),
                    Instruction::new(Op::CallBuiltin, 6, 3, 2, BUILTIN_STRING_INDEX_OF),
                    Instruction::new(Op::CallBuiltin, 7, 3, 1, BUILTIN_STRING_LEN),
                    Instruction::new(Op::Const64, 8, 0, 0, 2),
                    Instruction::new(Op::Const32, 9, 0, 0, 1),
                    Instruction::new(Op::Const32, 10, 0, 0, 2),
                    Instruction::new(Op::CallBuiltin, 11, 8, 3, BUILTIN_STRING_SUBSTR),
                    Instruction::new(Op::CallBuiltin, 0, 3, 1, BUILTIN_STRING_AS_BYTES),
                    Instruction::new(Op::CallBuiltin, 12, 0, 1, BUILTIN_BYTES_LEN),
                    Instruction::new(Op::CallBuiltin, 13, 0, 1, BUILTIN_BYTES_AS_STRING),
                    Instruction::new(Op::Ret, 7, 1, 0, 0),
                ],
            }],
        };
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext { natives: &natives, fields: &fields };
        let mut handles = HostHandleTable::new();
        let mut host = HybridHost::new(&mut handles, None, None);
        let result = crate::hybrid::bytecode::run(&unit, 0, &[], &mut host, &ctx).unwrap();
        assert_eq!(result, BcValue::I32(4));

        let mut handles = HostHandleTable::new();
        let s = handles.intern_string("a,b,c");
        let sep = handles.intern_string(",");
        let split = HybridHost::new(&mut handles, None, None)
            .call_builtin(BUILTIN_STRING_SPLIT, &[BcValue::Ref(s), BcValue::Ref(sep)])
            .unwrap();
        let BcValue::Ref(split_h) = split else { panic!() };
        let HostValue::Array(items) = handles.resolve(split_h).unwrap() else { panic!() };
        assert_eq!(items.borrow().len(), 3);

        let from = handles.intern_string("b");
        let to = handles.intern_string("WBC");
        let mut host = HybridHost::new(&mut handles, None, None);
        let replaced = host
            .call_builtin(BUILTIN_STRING_REPLACE, &[BcValue::Ref(s), BcValue::Ref(from), BcValue::Ref(to)])
            .unwrap();
        let BcValue::Ref(rh) = replaced else { panic!() };
        assert!(matches!(handles.resolve(rh), Some(HostValue::Str(v)) if &**v == "a,WBC,c"));
        let num = handles.intern_string("42");
        let parsed = HybridHost::new(&mut handles, None, None)
            .call_builtin(BUILTIN_STRING_TO_INT, &[BcValue::Ref(num)])
            .unwrap();
        assert_eq!(parsed, BcValue::I32(42));
        let flt = handles.intern_string(" 1.5 ");
        let parsed = HybridHost::new(&mut handles, None, None)
            .call_builtin(BUILTIN_STRING_TO_F64, &[BcValue::Ref(flt)])
            .unwrap();
        assert_eq!(parsed, BcValue::F64(1.5));
    }

    #[test]
    fn host_builtin_collection_ops_match_shared_semantics() {
        use crate::hybrid::bytecode::{
            BUILTIN_ARRAY_NEW, BUILTIN_COLLECTION_CLEAR, BUILTIN_COLLECTION_LEN,
            BUILTIN_LIST_NEW, BUILTIN_MAP_GET_REF, BUILTIN_MAP_GETOR_REF, BUILTIN_MAP_HAS_REF,
            BUILTIN_MAP_NEW, BUILTIN_MAP_REMOVE_REF, BUILTIN_MAP_SET_REF, BUILTIN_QUEUE_NEW,
            BUILTIN_SEQ_CONTAINS_I64, BUILTIN_SEQ_GET_I64, BUILTIN_SEQ_GET_REF,
            BUILTIN_SEQ_JOIN_REF, BUILTIN_SEQ_POP_I64, BUILTIN_SEQ_POP_REF,
            BUILTIN_SEQ_PUSH_I64, BUILTIN_SEQ_PUSH_REF, BUILTIN_SEQ_SET_I64,
            BUILTIN_SET_ADD_REF, BUILTIN_SET_HAS_REF, BUILTIN_SET_NEW, BUILTIN_SET_REMOVE_REF,
        };
        let mut handles = HostHandleTable::new();
        let call = |handles: &mut HostHandleTable, id, args: &[BcValue]| {
            HybridHost::new(handles, None, None)
                .call_builtin(id, args)
                .unwrap()
        };
        let list = call(&mut handles, BUILTIN_LIST_NEW, &[]);
        let BcValue::Ref(list_h) = list else { panic!() };
        call(&mut handles, BUILTIN_SEQ_PUSH_I64, &[BcValue::Ref(list_h), BcValue::I64(7)]);
        call(&mut handles, BUILTIN_SEQ_PUSH_I64, &[BcValue::Ref(list_h), BcValue::I64(9)]);
        assert_eq!(
            call(&mut handles, BUILTIN_COLLECTION_LEN, &[BcValue::Ref(list_h)]),
            BcValue::I32(2)
        );
        assert_eq!(
            call(&mut handles, BUILTIN_SEQ_GET_I64, &[BcValue::Ref(list_h), BcValue::I32(1)]),
            BcValue::I64(9)
        );
        call(
            &mut handles,
            BUILTIN_SEQ_SET_I64,
            &[BcValue::Ref(list_h), BcValue::I32(0), BcValue::I64(11)],
        );
        assert_eq!(
            call(&mut handles, BUILTIN_SEQ_CONTAINS_I64, &[BcValue::Ref(list_h), BcValue::I64(11)]),
            BcValue::I64(1)
        );
        assert_eq!(
            call(&mut handles, BUILTIN_SEQ_POP_I64, &[BcValue::Ref(list_h)]),
            BcValue::I64(9)
        );
        // 空集合弹出/越界访问拒绝。
        assert_eq!(
            call(&mut handles, BUILTIN_SEQ_POP_I64, &[BcValue::Ref(list_h)]),
            BcValue::I64(11)
        );
        let empty_err = HybridHost::new(&mut handles, None, None)
            .call_builtin(BUILTIN_SEQ_POP_REF, &[BcValue::Ref(list_h)]);
        assert!(empty_err.is_err());
        let oob = HybridHost::new(&mut handles, None, None)
            .call_builtin(BUILTIN_SEQ_GET_I64, &[BcValue::Ref(list_h), BcValue::I32(5)]);
        assert!(oob.is_err());

        // 引用元素与 join。
        let list2 = call(&mut handles, BUILTIN_LIST_NEW, &[]);
        let BcValue::Ref(list2_h) = list2 else { panic!() };
        let a = handles.intern_string("a");
        let b = handles.intern_string("b");
        call(&mut handles, BUILTIN_SEQ_PUSH_REF, &[BcValue::Ref(list2_h), BcValue::Ref(a)]);
        call(&mut handles, BUILTIN_SEQ_PUSH_REF, &[BcValue::Ref(list2_h), BcValue::Ref(b)]);
        let sep = handles.intern_string("-");
        let joined = call(
            &mut handles,
            BUILTIN_SEQ_JOIN_REF,
            &[BcValue::Ref(list2_h), BcValue::Ref(sep)],
        );
        let BcValue::Ref(jh) = joined else { panic!() };
        assert!(matches!(handles.resolve(jh), Some(HostValue::Str(v)) if &**v == "a-b"));
        let got = call(
            &mut handles,
            BUILTIN_SEQ_GET_REF,
            &[BcValue::Ref(list2_h), BcValue::I32(0)],
        );
        let BcValue::Ref(gh) = got else { panic!() };
        assert!(matches!(handles.resolve(gh), Some(HostValue::Str(v)) if &**v == "a"));

        // map/set/queue 基础语义。
        let map = call(&mut handles, BUILTIN_MAP_NEW, &[]);
        let BcValue::Ref(map_h) = map else { panic!() };
        let k = handles.intern_string("k");
        let v = handles.intern_string("v");
        call(
            &mut handles,
            BUILTIN_MAP_SET_REF,
            &[BcValue::Ref(map_h), BcValue::Ref(k), BcValue::Ref(v)],
        );
        assert_eq!(
            call(&mut handles, BUILTIN_MAP_HAS_REF, &[BcValue::Ref(map_h), BcValue::Ref(k)]),
            BcValue::I64(1)
        );
        let got = call(&mut handles, BUILTIN_MAP_GET_REF, &[BcValue::Ref(map_h), BcValue::Ref(k)]);
        let BcValue::Ref(mh) = got else { panic!() };
        assert!(matches!(handles.resolve(mh), Some(HostValue::Str(v)) if &**v == "v"));
        let missing = handles.intern_string("missing");
        let fallback = handles.intern_string("fb");
        let got = call(
            &mut handles,
            BUILTIN_MAP_GETOR_REF,
            &[BcValue::Ref(map_h), BcValue::Ref(missing), BcValue::Ref(fallback)],
        );
        let BcValue::Ref(mh) = got else { panic!() };
        assert!(matches!(handles.resolve(mh), Some(HostValue::Str(v)) if &**v == "fb"));
        let _ = call(&mut handles, BUILTIN_MAP_REMOVE_REF, &[BcValue::Ref(map_h), BcValue::Ref(k)]);
        assert_eq!(
            call(&mut handles, BUILTIN_MAP_HAS_REF, &[BcValue::Ref(map_h), BcValue::Ref(k)]),
            BcValue::I64(0)
        );
        let set = call(&mut handles, BUILTIN_SET_NEW, &[]);
        let BcValue::Ref(set_h) = set else { panic!() };
        assert_eq!(
            call(&mut handles, BUILTIN_SET_ADD_REF, &[BcValue::Ref(set_h), BcValue::Ref(a)]),
            BcValue::I64(1)
        );
        assert_eq!(
            call(&mut handles, BUILTIN_SET_ADD_REF, &[BcValue::Ref(set_h), BcValue::Ref(a)]),
            BcValue::I64(0)
        );
        assert_eq!(
            call(&mut handles, BUILTIN_SET_HAS_REF, &[BcValue::Ref(set_h), BcValue::Ref(a)]),
            BcValue::I64(1)
        );
        assert_eq!(
            call(&mut handles, BUILTIN_SET_REMOVE_REF, &[BcValue::Ref(set_h), BcValue::Ref(a)]),
            BcValue::I64(1)
        );
        let queue = call(&mut handles, BUILTIN_QUEUE_NEW, &[]);
        let BcValue::Ref(queue_h) = queue else { panic!() };
        call(&mut handles, BUILTIN_SEQ_PUSH_I64, &[BcValue::Ref(queue_h), BcValue::I64(1)]);
        call(&mut handles, BUILTIN_SEQ_PUSH_I64, &[BcValue::Ref(queue_h), BcValue::I64(2)]);
        assert_eq!(
            call(&mut handles, BUILTIN_SEQ_POP_I64, &[BcValue::Ref(queue_h)]),
            BcValue::I64(1)
        );
        let array = call(&mut handles, BUILTIN_ARRAY_NEW, &[]);
        let BcValue::Ref(array_h) = array else { panic!() };
        call(&mut handles, BUILTIN_SEQ_PUSH_I64, &[BcValue::Ref(array_h), BcValue::I64(5)]);
        call(&mut handles, BUILTIN_COLLECTION_CLEAR, &[BcValue::Ref(array_h)]);
        assert_eq!(
            call(&mut handles, BUILTIN_COLLECTION_LEN, &[BcValue::Ref(array_h)]),
            BcValue::I32(0)
        );
    }
    #[test]
    fn malformed_stackmaps_are_rejected_at_load_time() {
        use crate::hybrid::stackmap::{Safepoint, SlotKind, ANY_TYPE};

        let source = "pub fn join(a: string, b: string) -> string { return a + b; }\n\
            fn main() { Io.Println(join(\"a\", \"b\")); }";
        let project = crate::driver::build_sources(
            "main.wang",
            &[("main.wang".into(), source.into())],
        )
        .unwrap();
        let (_, bytes, _) =
            crate::hybrid::build::build_lib2_project(project, "stackmap-demo").unwrap();
        let base = Lib2Image::decode(&bytes).unwrap();
        // Pick a method whose code has a reference-typed register at some pc.
        let method_index = base
            .code
            .methods
            .iter()
            .position(|m| m.num_regs > 0 && m.code.iter().any(|i| i.op == Op::CallBuiltin))
            .expect("demo lib has a method calling a builtin");
        let mc = &base.code.methods[method_index];
        let symbols = LoadedSymbols::from_image(&base.image);
        let ctx = VerifyContext { natives: &symbols.natives, fields: &symbols.fields };
        let types = crate::hybrid::bytecode::verify_method_types(
            &base.code.methods,
            method_index,
            mc,
            &ctx,
        )
        .unwrap();
        let pc = mc
            .code
            .iter()
            .position(|i| i.op == Op::CallBuiltin)
            .unwrap() as u32;
        let mut slots = vec![SlotKind::Dead; mc.num_regs as usize];
        for (r, ty) in types[pc as usize].as_ref().unwrap().iter().enumerate() {
            slots[r] = if *ty == Some(RegType::Ref) {
                SlotKind::Ref(ANY_TYPE)
            } else {
                SlotKind::Scalar
            };
        }
        assert!(slots.iter().any(|s| s.is_ref()), "expected a live ref");

        let mut good = base.clone();
        good.stackmaps[method_index] = StackMap::new(vec![Safepoint { pc, slots: slots.clone() }]).unwrap();
        assert!(LoadedLib::from_image(good.clone()).is_ok());

        // 越界 pc 必须拒绝。
        let mut bad_pc = base.clone();
        bad_pc.stackmaps[method_index] = StackMap::new(vec![Safepoint {
            pc: mc.code.len() as u32,
            slots: slots.clone(),
        }])
        .unwrap();
        assert!(matches!(LoadedLib::from_image(bad_pc), Err(VmModuleError::BadImage(_))));

        // 帧字数与方法寄存器数不一致必须拒绝。
        let mut bad_width = base.clone();
        bad_width.stackmaps[method_index] = StackMap::new(vec![Safepoint {
            pc,
            slots: slots[..slots.len() - 1].to_vec(),
        }])
        .unwrap();
        assert!(matches!(LoadedLib::from_image(bad_width), Err(VmModuleError::BadImage(_))));

        // 引用槽漏标（Dead/Scalar）必须拒绝。
        let ref_reg = slots.iter().position(|s| s.is_ref()).unwrap();
        let mut bad_ref = base.clone();
        let mut wrong = slots.clone();
        wrong[ref_reg] = SlotKind::Dead;
        bad_ref.stackmaps[method_index] =
            StackMap::new(vec![Safepoint { pc, slots: wrong }]).unwrap();
        assert!(matches!(LoadedLib::from_image(bad_ref), Err(VmModuleError::BadImage(_))));

        // 标量槽误标为引用必须拒绝。
        let scalar_reg = slots.iter().position(|s| !s.is_ref()).unwrap();
        let mut bad_scalar = base.clone();
        let mut wrong = slots;
        wrong[scalar_reg] = SlotKind::Ref(ANY_TYPE);
        bad_scalar.stackmaps[method_index] =
            StackMap::new(vec![Safepoint { pc, slots: wrong }]).unwrap();
        assert!(matches!(LoadedLib::from_image(bad_scalar), Err(VmModuleError::BadImage(_))));

        // 缺少必需 safepoint 栈图（包括空栈图）必须在加载期拒绝。
        let mut missing_map = base.clone();
        missing_map.stackmaps[method_index] = StackMap::new(Vec::new()).unwrap();
        assert!(matches!(
            LoadedLib::from_image(missing_map),
            Err(VmModuleError::BadImage(message)) if message.contains("missing required safepoint")
        ));

        // 异常处理器入口/清理 PC 也必须由栈图覆盖。
        let non_safepoint = mc
            .code
            .iter()
            .enumerate()
            .find(|(_, ins)| !ins.op.is_safepoint() && !matches!(ins.op, Op::Nop))
            .map(|(index, _)| index as u32)
            .expect("demo method has a non-safepoint instruction");
        let mut missing_handler = base.clone();
        missing_handler.code.methods[method_index]
            .handlers
            .push(crate::hybrid::bytecode::ExceptionHandler {
                catch_type: u32::MAX,
                try_start: 0,
                try_end: 1,
                handler_pc: non_safepoint,
                cleanup_pc: u32::MAX,
                exception_reg: 0,
            });
        assert!(matches!(
            LoadedLib::from_image(missing_handler),
            Err(VmModuleError::BadImage(message))
                if message.contains("missing required safepoint") && message.contains(&non_safepoint.to_string())
        ));
        let mut bad_catch_type = base.clone();
        bad_catch_type.code.methods[method_index]
            .handlers
            .push(crate::hybrid::bytecode::ExceptionHandler {
                catch_type: 999_999,
                try_start: 0,
                try_end: 1,
                handler_pc: pc,
                cleanup_pc: u32::MAX,
                exception_reg: 0,
            });
        assert!(matches!(
            LoadedLib::from_image(bad_catch_type),
            Err(VmModuleError::BadImage(message)) if message.contains("catch type")
        ));
        let mut missing_cleanup = base.clone();
        missing_cleanup.code.methods[method_index]
            .handlers
            .push(crate::hybrid::bytecode::ExceptionHandler {
                catch_type: u32::MAX,
                try_start: 0,
                try_end: 1,
                handler_pc: pc,
                cleanup_pc: non_safepoint,
                exception_reg: 0,
            });
        assert!(matches!(
            LoadedLib::from_image(missing_cleanup),
            Err(VmModuleError::BadImage(message))
                if message.contains("missing required safepoint") && message.contains(&non_safepoint.to_string())
        ));

        // 栈图不能凭空命名非 safepoint 指令。
        let mut extra_map = base.clone();
        let mut entries = good.stackmaps[method_index].safepoints.clone();
        entries.push(Safepoint {
            pc: non_safepoint,
            slots: vec![SlotKind::Dead; mc.num_regs as usize],
        });
        entries.sort_by_key(|sp| sp.pc);
        extra_map.stackmaps[method_index] = StackMap::new(entries).unwrap();
        assert!(matches!(
            LoadedLib::from_image(extra_map),
            Err(VmModuleError::BadImage(message)) if message.contains("non-safepoint")
        ));
    }

    #[test]
    fn program_section_must_align_with_image_methods() {
        let (bytes, _, _) = demo_lib();
        let lib = Lib2Image::decode(&bytes).unwrap();
        assert!(lib.program.is_some());
        // 正常镜像装载成功并保留程序段描述。
        let loaded = LoadedLib::from_image(lib.clone()).unwrap();
        assert!(loaded.program().is_some());
        // 程序段函数数与镜像不一致时拒绝装载。
        let mut broken = lib;
        broken.program.as_mut().unwrap().functions.pop();
        assert!(matches!(
            LoadedLib::from_image(broken),
            Err(VmModuleError::BadImage(_))
        ));

        // Program exception/resume tables must point inside real method code.
        let mut bad_handler = Lib2Image::decode(&bytes).unwrap();
        bad_handler.program.as_mut().unwrap().exceptions.push(
            crate::hybrid::program::ExceptionTable {
                function: 0,
                handlers: vec![crate::hybrid::program::ExceptionHandler {
                    catch_type: u32::MAX,
                    try_start: 0,
                    try_end: 1,
                    handler_pc: 999,
                    cleanup_pc: u32::MAX,
                }],
            },
        );
        assert!(matches!(
            LoadedLib::from_image(bad_handler),
            Err(VmModuleError::BadImage(message)) if message.contains("exception handler")
        ));

        let mut bad_exception_ref = Lib2Image::decode(&bytes).unwrap();
        bad_exception_ref
            .program
            .as_mut()
            .unwrap()
            .functions[0]
            .exception_table = 0;
        assert!(matches!(
            LoadedLib::from_image(bad_exception_ref),
            Err(VmModuleError::BadImage(message)) if message.contains("exception table")
        ));

        let mut bad_resume = Lib2Image::decode(&bytes).unwrap();
        bad_resume.program.as_mut().unwrap().resumes.push(
            crate::hybrid::program::AsyncResume {
                function: 0,
                await_pc: 999,
                live_slots: vec![],
                result_slot: u8::MAX,
                cancelable: false,
            },
        );
        assert!(matches!(
            LoadedLib::from_image(bad_resume),
            Err(VmModuleError::BadImage(message)) if message.contains("resume await pc")
        ));
    }

    #[test]
    fn native_slab_dispatch_and_method_fallback() {
        let (bytes, fib, _) = demo_lib();
        let mut decoded = Lib2Image::decode(&bytes).unwrap();
        let fib_handle = decoded
            .image
            .methods
            .iter()
            .find(|m| m.name == "fib")
            .unwrap()
            .handle;
        let target = decoded.target;
        let slab = NativeSlab::new(
            target,
            "avx2, sse4.2",
            "0123456789abcdef",
            vec![0x90; 8],
            vec![crate::hybrid::slab::NativeMethodEntry {
                method: fib_handle,
                symbol: "wang_fib".into(),
                code_offset: 0,
                code_len: 8,
            }],
        )
        .unwrap();
        decoded.set_native_slab(slab).unwrap();
        let slabbed = decoded.encode().unwrap();

        let mut registry = HybridRegistry::new();
        let summary = registry.load(&slabbed).unwrap();
        let image_id = summary.image_id;
        registry
            .register_native(
                fib_handle,
                MethodSig::new(vec![RegType::I64], RegType::I64),
                Box::new(|args: &[BcValue], _h| Ok(BcValue::I64(args[0].as_i64_for_test() + 1000))),
            )
            .unwrap();

        // 未设置宿主上下文：slab 不可用，方法级回退到 WBC。
        assert_eq!(
            registry.resolve_dispatch(image_id, fib_handle),
            Some(ResolvedDispatch::Wbc(
                registry
                    .resolve_lib(image_id)
                    .unwrap()
                    .image()
                    .method_by_handle(fib_handle)
                    .unwrap()
                    .code
                    .unwrap()
                    .method
            ))
        );
        assert_eq!(
            registry.call_export(&fib, &[BcValue::I64(10)]).unwrap(),
            BcValue::I64(55)
        );

        // 上下文匹配：走 native slab 方法槽，调用已注册原生实现。
        registry.set_slab_context(SlabHostContext {
            target,
            cpu_features: "sse4.2,avx2".into(),
            layout_digest: "0123456789abcdef".into(),
        });
        assert_eq!(
            registry.resolve_dispatch(image_id, fib_handle),
            Some(ResolvedDispatch::Native(0))
        );
        assert_eq!(
            registry.call_export(&fib, &[BcValue::I64(10)]).unwrap(),
            BcValue::I64(1010)
        );

        // CPU 特性或布局不匹配：回退 WBC。
        registry.set_slab_context(SlabHostContext {
            target,
            cpu_features: "sse4.2".into(),
            layout_digest: "0123456789abcdef".into(),
        });
        assert_eq!(
            registry.call_export(&fib, &[BcValue::I64(10)]).unwrap(),
            BcValue::I64(55)
        );
        registry.set_slab_context(SlabHostContext {
            target,
            cpu_features: "sse4.2,avx2".into(),
            layout_digest: "ffffffffffffffff".into(),
        });
        assert_eq!(
            registry.call_export(&fib, &[BcValue::I64(10)]).unwrap(),
            BcValue::I64(55)
        );
    }


    #[test]
    fn worker_task_shares_registered_native_registry() {
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let natives: Arc<Mutex<HashMap<MethodHandle, RegisteredNative>>> =
            Arc::new(Mutex::new(HashMap::new()));
        natives.lock().unwrap().insert(
            MethodHandle(9),
            RegisteredNative {
                sig: MethodSig::new(vec![], RegType::I64),
                call: Box::new(move |_args, _handles| {
                    counter.fetch_add(1, AtomicOrdering::SeqCst);
                    Ok(BcValue::I64(7))
                }),
            },
        );
        let unit = CodeUnit {
            methods: vec![
                MethodCode {
                    sig: MethodSig::new(vec![], RegType::I64),
                    num_regs: 5,
                    pool: Vec::new(),
                    handlers: Vec::new(),
                    code: vec![
                        Instruction::new(Op::MakeFn, 1, 0, 0, 100),
                        Instruction::new(Op::TaskLaunch, 2, 1, 0, 0),
                        Instruction::new(Op::Mov, 3, 2, 0, 0),
                        Instruction::new(
                            Op::CallBuiltin,
                            4,
                            3,
                            1,
                            crate::hybrid::bytecode::BUILTIN_TASK_JOIN,
                        ),
                        Instruction::new(Op::Ret, 4, 1, 0, 0),
                    ],
                },
                MethodCode {
                    sig: MethodSig::new(vec![], RegType::I64),
                    num_regs: 1,
                    pool: Vec::new(),
                    handlers: Vec::new(),
                    code: vec![
                        Instruction::new(Op::CallNative, 0, 0, 0, 9),
                        Instruction::new(Op::Ret, 0, 1, 0, 0),
                    ],
                },
            ],
        };
        let mut handles = HostHandleTable::default();
        let symbols = LoadedSymbols::default();
        let mut host = HybridHost::new(&mut handles, Some(natives), Some(&symbols));
        let natives_ctx = HashMap::from([(
            MethodHandle(9),
            MethodSig::new(vec![], RegType::I64),
        )]);
        let fields = HashMap::new();
        let ctx = VerifyContext { natives: &natives_ctx, fields: &fields };
        let method_codes = HashMap::from([(MethodHandle(100), 1u32)]);
        let value = crate::hybrid::bytecode::run_with_methods(
            &unit,
            0,
            &[],
            &mut host,
            &ctx,
            &method_codes,
        )
        .unwrap();
        assert_eq!(value, BcValue::I64(1));
        assert_eq!(calls.load(AtomicOrdering::SeqCst), 1);
    }

    #[test]
    fn task_join_result_and_join_all_builtins_execute_in_wbc() {
        use crate::hybrid::bytecode::{
            run_with_methods, BuiltinSig, CodeUnit, MethodSig, PoolConst, VerifyContext,
            BUILTIN_SEQ_GET_I32, BUILTIN_TASK_JOIN_ALL, BUILTIN_TASK_JOIN_RESULT,
        };
        use crate::types::{InlineSum, SumPayload, SumWidth};

        let layout = InlineSum::Result(
            SumPayload::Signed(SumWidth::W32),
            SumPayload::Signed(SumWidth::W32),
        );
        let layout_code = layout.code();
        let unit = CodeUnit {
            methods: vec![
                MethodCode {
                    sig: MethodSig::new(vec![], RegType::I32),
                    num_regs: 27,
                    pool: vec![PoolConst::I64(i64::from(layout_code))],
                    handlers: Vec::new(),
                    code: vec![
                        Instruction::new(Op::MakeFn, 1, 0, 0, 100),
                        Instruction::new(Op::Const32, 4, 0, 0, 41),
                        Instruction::new(Op::TaskLaunch, 3, 1, 1, 4),
                        Instruction::new(Op::Const64, 5, 0, 0, 0),
                        Instruction::new(Op::Mov, 7, 3, 0, 0),
                        Instruction::new(Op::Mov, 8, 5, 0, 0),
                        Instruction::new(Op::CallBuiltin, 6, 7, 2, BUILTIN_TASK_JOIN_RESULT),
                        Instruction::new(Op::SumPayload, 9, 6, 0, layout_code),
                        Instruction::new(Op::MakeFn, 10, 0, 0, 101),
                        Instruction::new(Op::Const32, 12, 0, 0, 5),
                        Instruction::new(Op::TaskLaunch, 13, 10, 1, 12),
                        Instruction::new(Op::Const32, 14, 0, 0, 7),
                        Instruction::new(Op::TaskLaunch, 15, 10, 1, 14),
                        Instruction::new(Op::Mov, 17, 13, 0, 0),
                        Instruction::new(Op::Mov, 18, 15, 0, 0),
                        Instruction::new(Op::CallBuiltin, 16, 17, 2, BUILTIN_TASK_JOIN_ALL),
                        Instruction::new(Op::Mov, 20, 16, 0, 0),
                        Instruction::new(Op::Const32, 21, 0, 0, 0),
                        Instruction::new(Op::CallBuiltin, 19, 20, 2, BUILTIN_SEQ_GET_I32),
                        Instruction::new(Op::Mov, 22, 16, 0, 0),
                        Instruction::new(Op::Const32, 23, 0, 0, 1),
                        Instruction::new(Op::CallBuiltin, 24, 22, 2, BUILTIN_SEQ_GET_I32),
                        Instruction::new(Op::AddI32, 25, 9, 19, 0),
                        Instruction::new(Op::AddI32, 26, 25, 24, 0),
                        Instruction::new(Op::Ret, 26, 1, 0, 0),
                    ],
                },
                MethodCode {
                    sig: MethodSig::new(vec![RegType::I32], RegType::I32),
                    num_regs: 2,
                    pool: Vec::new(),
                    handlers: Vec::new(),
                    code: vec![
                        Instruction::new(Op::Const32, 1, 0, 0, 1),
                        Instruction::new(Op::AddI32, 0, 0, 1, 0),
                        Instruction::new(Op::Ret, 0, 1, 0, 0),
                    ],
                },
                MethodCode {
                    sig: MethodSig::new(vec![RegType::I32], RegType::I32),
                    num_regs: 1,
                    pool: Vec::new(),
                    handlers: Vec::new(),
                    code: vec![
                        Instruction::new(Op::AddI32, 0, 0, 0, 0),
                        Instruction::new(Op::Ret, 0, 1, 0, 0),
                    ],
                },
            ],
        };
        let mut handles = HostHandleTable::default();
        let mut host = HybridHost::new(&mut handles, None, None);
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext { natives: &natives, fields: &fields };
        let method_codes = HashMap::from([
            (MethodHandle(100), 1u32),
            (MethodHandle(101), 2u32),
        ]);
        let value = run_with_methods(&unit, 0, &[], &mut host, &ctx, &method_codes).unwrap();
        assert_eq!(value, BcValue::I32(66));
    }
    #[test]
    fn host_handle_lifecycle_listing_and_global_roots() {
        let mut table = HostHandleTable::new();
        let first = table.insert(HostValue::Int(1), TypeHandle(0));
        let second = table.insert(HostValue::Int(2), TypeHandle(0));
        assert_eq!(table.live_handles(), vec![first, second]);
        assert!(table.remove(first));
        assert_eq!(table.live_handles(), vec![second]);
        let replaced = table.insert(HostValue::Int(3), TypeHandle(0));
        assert_ne!(replaced, first, "slot reuse advances the generation");
        assert_eq!(table.live_handles(), vec![replaced, second]);

        let mut registry = HybridRegistry::new();
        let kept = registry.register_handle(HostValue::str("kept"));
        let temp = registry
            .handles_mut()
            .insert(HostValue::Int(9), TypeHandle(0));
        let entries = [GlobalEntry {
            slot: 0,
            module: 0,
            name: "g".into(),
            reg_type: 3,
            mutable: false,
            hot: false,
        }];
        let mut storage = GlobalStorage::from_entries(&entries);
        storage.set(0, BcValue::Ref(kept)).unwrap();
        registry
            .globals
            .insert((1, 1), Arc::new(Mutex::new(storage)));
        assert!(registry.handle_referenced_by_globals(kept));
        assert!(!registry.handle_referenced_by_globals(temp));
        assert_eq!(registry.release_handles_unreferenced(&[kept, temp]), 1);
        assert!(registry.handles().resolve(kept).is_some());
        assert!(registry.handles().resolve(temp).is_none());
        assert_eq!(registry.handles().live_handles(), vec![kept]);
    }

    #[test]
    fn register_native_rejects_image_signature_mismatch() {
        let (bytes, _fib, _add) = demo_lib();
        let decoded = Lib2Image::decode(&bytes).unwrap();
        let fib_handle = decoded
            .image
            .methods
            .iter()
            .find(|m| m.name == "fib")
            .unwrap()
            .handle;
        let mut registry = HybridRegistry::new();
        registry.load(&bytes).unwrap();
        let error = registry
            .register_native(
                fib_handle,
                MethodSig::new(vec![RegType::I32], RegType::I64),
                Box::new(|_args, _handles| Ok(BcValue::I64(0))),
            )
            .unwrap_err();
        assert!(
            matches!(&error, VmModuleError::BadImage(message)
                if message.contains("E_NATIVE_SIGNATURE_MISMATCH")),
            "{error:?}"
        );
        assert!(registry.native_sig(fib_handle).is_none());
        registry
            .register_native(
                fib_handle,
                MethodSig::new(vec![RegType::I64], RegType::I64),
                Box::new(|_args, _handles| Ok(BcValue::I64(0))),
            )
            .unwrap();
        assert!(registry.native_sig(fib_handle).is_some());
    }

    #[cfg(feature = "publisher-archives")]
    #[test]
    fn signed_update_is_transactional_on_commit_and_preflight_failure() {
        use crate::driver::{build_sources, Build};
        use crate::hybrid::abi::{
            AbiSignature, AbiType, ImageId, MethodKey, TypeHandle as AbiTypeHandle,
        };
        use crate::hybrid::image::ImportRequirement;
        use crate::hybrid::update::signed::{
            UpdateSigningPolicy,
        };
        use crate::hybrid::update::{HotUpdateHost, RollbackStore, RollbackStoreError};
        use ring::signature::{Ed25519KeyPair, KeyPair};
        use std::cell::Cell;

        struct FailingCommitStore;
        impl RollbackStore for FailingCommitStore {
            fn load(&self) -> Result<u64, RollbackStoreError> {
                Ok(0)
            }
            fn commit(&self, _epoch: u64) -> Result<(), RollbackStoreError> {
                Err(RollbackStoreError::Io("injected commit failure".into()))
            }
        }
        struct RecordingStore {
            epoch: Cell<u64>,
        }
        impl RollbackStore for RecordingStore {
            fn load(&self) -> Result<u64, RollbackStoreError> {
                Ok(self.epoch.get())
            }
            fn commit(&self, epoch: u64) -> Result<(), RollbackStoreError> {
                self.epoch.set(epoch);
                Ok(())
            }
        }

        let payload = |source: &str| -> Vec<u8> {
            let project = build_sources(
                "main.wang",
                &[("main.wang".into(), source.into())],
            )
            .unwrap();
            let build =
                Build::from_checked(project, std::path::PathBuf::from("."), "demo", "0.0.0");
            let (_image, payload, _report) =
                crate::hybrid::build::build_lib2(&build, ArchiveTarget::Server).unwrap();
            payload
        };
        let first_payload = payload("pub fn version() -> int { return 1; } fn main() {}");
        let next_payload = payload("pub fn version() -> int { return 2; } fn main() {}");

        let key = Ed25519KeyPair::from_seed_unchecked(&[73; 32]).unwrap();
        let public = key.public_key().as_ref().try_into().unwrap();
        let policy =
            UpdateSigningPolicy::new(public, "game-1", "stable", ArchiveTarget::Server).unwrap();
        let sign = |epoch: u64, body: &[u8]| -> Vec<u8> {
            let transcript = policy.transcript(epoch, 1, body).unwrap();
            let signature = key.sign(&transcript);
            let mut envelope = transcript;
            envelope.extend_from_slice(signature.as_ref());
            envelope
        };
        let host = HotUpdateHost {
            target: ArchiveTarget::Server,
            wbc_abi: 1,
            pure_interpreter_only: false,
        };

        let mut registry = HybridRegistry::new();
        registry.load(&first_payload).unwrap();
        let version = registry
            .export_names()
            .into_iter()
            .find(|name| name.ends_with(".version"))
            .unwrap();
        assert_eq!(
            registry.call_export(&version, &[]).unwrap(),
            BcValue::I64(1)
        );

        // A failing commit leaves the previous generation serving.
        let error = registry
            .load_signed_update(
                &sign(5, &next_payload),
                &policy,
                host,
                Some(&FailingCommitStore),
            )
            .unwrap_err();
        assert!(
            matches!(&error, VmModuleError::BadImage(message)
                if message.contains("E_UPDATE_ROLLBACK")),
            "{error:?}"
        );
        assert_eq!(
            registry.call_export(&version, &[]).unwrap(),
            BcValue::I64(1)
        );

        // A payload that passes envelope/container decoding but fails load
        // preflight must not install or advance the rollback epoch.
        let mut bad_image = Lib2Image::decode(&next_payload).unwrap();
        bad_image.image.imports.push(ImportRequirement {
            key: MethodKey::new(
                ImageId(99),
                AbiTypeHandle(99),
                "missing",
                &AbiSignature::new(vec![], AbiType::Void),
            ),
        });
        let bad_payload = bad_image.encode().unwrap();
        let recording = RecordingStore {
            epoch: Cell::new(0),
        };
        let error = registry
            .load_signed_update(
                &sign(6, &bad_payload),
                &policy,
                host,
                Some(&recording),
            )
            .unwrap_err();
        assert!(
            matches!(&error, VmModuleError::BadImage(message)
                if message.contains("unresolved native import")),
            "{error:?}"
        );
        assert_eq!(recording.load().unwrap(), 0);
        assert_eq!(
            registry.call_export(&version, &[]).unwrap(),
            BcValue::I64(1)
        );

        // A valid preflight commits the epoch and installs the new generation.
        registry
            .load_signed_update(
                &sign(7, &next_payload),
                &policy,
                host,
                Some(&recording),
            )
            .unwrap();
        assert_eq!(recording.load().unwrap(), 7);
        assert_eq!(
            registry.call_export(&version, &[]).unwrap(),
            BcValue::I64(2)
        );
    }

    #[test]
    fn os_args_builtin_uses_injected_host_args_not_process_args() {
        let mut handles = HostHandleTable::new();
        let host_args = Arc::new(vec!["first".to_string(), "".to_string()]);
        let mut host = HybridHost::new(&mut handles, None, None)
            .with_host_args(Some(host_args));
        let result = host.call_builtin(crate::hybrid::bytecode::BUILTIN_OS_ARGS, &[]);
        let BcValue::Ref(handle) = result.unwrap() else {
            panic!("Os.Args must return an array handle")
        };
        let Some(HostValue::Array(values)) = host.handles.resolve(handle) else {
            panic!("Os.Args handle must resolve to an array")
        };
        let values = values.borrow().clone();
        assert_eq!(values.len(), 2);
        assert!(matches!(&values[0], HostValue::Str(v) if &**v == "first"));
        assert!(matches!(&values[1], HostValue::Str(v) if v.is_empty()));
    }

}
