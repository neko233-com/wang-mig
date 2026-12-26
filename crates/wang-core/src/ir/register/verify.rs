use super::*;
use std::{cell::Cell, collections::VecDeque};

use crate::hybrid::bytecode::{
    BUILTIN_ARRAY_NEW, BUILTIN_BYTES_AS_STRING, BUILTIN_BYTES_GET, BUILTIN_BYTES_LEN,
    BUILTIN_COLLECTION_CLEAR, BUILTIN_COLLECTION_LEN, BUILTIN_LIST_NEW, BUILTIN_MAP_GET_REF,
    BUILTIN_MAP_GETOR_REF, BUILTIN_MAP_HAS_REF, BUILTIN_MAP_NEW, BUILTIN_MAP_REMOVE_REF,
    BUILTIN_MAP_SET_REF, BUILTIN_QUEUE_NEW, BUILTIN_SEQ_CONTAINS_BOOL, BUILTIN_SEQ_CONTAINS_F64,
    BUILTIN_SEQ_CONTAINS_I32, BUILTIN_SEQ_CONTAINS_I64, BUILTIN_SEQ_CONTAINS_REF,
    BUILTIN_SEQ_GET_BOOL, BUILTIN_SEQ_GET_F64, BUILTIN_SEQ_GET_I32, BUILTIN_SEQ_GET_I64,
    BUILTIN_SEQ_GET_REF, BUILTIN_SEQ_INSERT_BOOL, BUILTIN_SEQ_INSERT_F64,
    BUILTIN_SEQ_INSERT_I32, BUILTIN_SEQ_INSERT_I64, BUILTIN_SEQ_INSERT_REF,
    BUILTIN_REF_EQUALS, BUILTIN_SEQ_JOIN_REF, BUILTIN_SEQ_POP_BOOL, BUILTIN_SEQ_POP_F64,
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
    BUILTIN_STRING_TO_UPPER, BUILTIN_STRING_TRIM,
    BUILTIN_I32_TO_STRING, BUILTIN_I64_TO_STRING, BUILTIN_F64_TO_STRING,
    BUILTIN_BOOL_TO_STRING, BUILTIN_U32_TO_STRING, BUILTIN_U64_TO_STRING,
    BUILTIN_REF_TO_STRING, BUILTIN_MAP_SET_BASE, BUILTIN_MAP_GET_BASE,
    BUILTIN_MAP_GETOR_BASE, BUILTIN_MAP_HAS_BASE, BUILTIN_MAP_REMOVE_BASE,
    BUILTIN_SET_ADD_BASE, BUILTIN_SET_HAS_BASE, BUILTIN_SET_REMOVE_BASE,
    BUILTIN_TYPED_LIMIT, BUILTIN_JSON_PARSE, BUILTIN_JSON_STRINGIFY,
    BUILTIN_JSON_PRETTY, BUILTIN_JSON_GET, BUILTIN_JSON_SET, BUILTIN_JSON_REMOVE,
    BUILTIN_JSON_HAS, BUILTIN_JSON_AS_STRING, BUILTIN_JSON_AS_I64,
    BUILTIN_JSON_AS_F64, BUILTIN_JSON_AS_BOOL, BUILTIN_JSON_TYPE,
    BUILTIN_JSON_LEN, BUILTIN_JSON_KEYS, BUILTIN_JSON_ARRAY, BUILTIN_JSON_OBJECT,
    BUILTIN_JSON_NULL, BUILTIN_JSON_FROM_STRING, BUILTIN_JSON_FROM_I64,
    BUILTIN_JSON_FROM_F64, BUILTIN_JSON_FROM_BOOL, BUILTIN_JSON_PUSH,
    BUILTIN_JSON_PUT, BUILTIN_YAML_PARSE, BUILTIN_YAML_STRINGIFY,
    BUILTIN_LINQ_WHERE_BASE, BUILTIN_LINQ_ANY_BASE, BUILTIN_LINQ_ALL_BASE,
    BUILTIN_LINQ_COUNT_BASE, BUILTIN_LINQ_COUNT_PRED_BASE, BUILTIN_LINQ_FIRST_BASE,
    BUILTIN_LINQ_FIRST_PRED_BASE, BUILTIN_LINQ_MAP_BASE, BUILTIN_LINQ_LIMIT,
    BUILTIN_STRING_EQUALS, BUILTIN_REFLECT_TYPE_OF, BUILTIN_MATH_ABS, BUILTIN_MATH_SQRT,
    BUILTIN_MATH_FLOOR, BUILTIN_MATH_CEIL, BUILTIN_MATH_ROUND, BUILTIN_MATH_SIN,
    BUILTIN_MATH_COS, BUILTIN_MATH_TAN, BUILTIN_MATH_LOG, BUILTIN_MATH_EXP,
    BUILTIN_MATH_ATAN2, BUILTIN_MATH_POW, BUILTIN_MATH_MIN, BUILTIN_MATH_MAX,
    BUILTIN_MATH_IABS, BUILTIN_MATH_IMIN, BUILTIN_MATH_IMAX, BUILTIN_MATH_PI,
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
    BUILTIN_REFLECT_IS_TYPE, BUILTIN_MATH_RANDOM, BUILTIN_TIME_NOW_MS,
    BUILTIN_TIME_NOW_US, BUILTIN_TIME_SLEEP_MS, BUILTIN_THREAD_ID,
    BUILTIN_THREAD_AVAILABLE_PARALLELISM, BUILTIN_THREAD_YIELD_NOW,
    BUILTIN_CRYPTO_HEX_ENCODE, BUILTIN_CRYPTO_HEX_DECODE_BYTES,
    BUILTIN_BYTES_TRY_GROW, BUILTIN_BYTES_IS_VALID_UTF8,
    BUILTIN_BYTES_SNAPSHOT_UTF8_WINDOW, BUILTIN_BYTES_TRY_GET_OPTION,
    BUILTIN_PARSE_I32, BUILTIN_PARSE_I64, BUILTIN_PARSE_F64, BUILTIN_PANIC,
    BUILTIN_TASK_AFTER_MS, BUILTIN_TASK_DEADLINE_FAILURE_CODE, BUILTIN_TASK_JOIN,
    BUILTIN_TASK_CANCEL, BUILTIN_TASK_IS_DONE, BUILTIN_TASK_IS_CANCELLED,
    BUILTIN_TASK_IS_COMPLETED, BUILTIN_TASK_IS_FAILED, BUILTIN_TASK_JOIN_RESULT,
    BUILTIN_TASK_CANCEL_AND_JOIN, BUILTIN_TASK_AWAIT_I32, BUILTIN_TASK_AWAIT_I64,
    BUILTIN_TASK_AWAIT_F64, BUILTIN_TASK_AWAIT_REF, BUILTIN_TASK_AWAIT_BOOL,
    BUILTIN_CANCEL_TOKEN, BUILTIN_CANCEL_CANCEL, BUILTIN_CANCEL_IS_CANCELLED,
    BUILTIN_CANCEL_THROW_IF_CANCELLED, BUILTIN_TASK_JOIN_ALL,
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
    BUILTIN_MOCK_REF, BUILTIN_MOCK_I64, BUILTIN_HOST_CALL_REF, BUILTIN_HOST_CALL_STR,
    BUILTIN_HOST_CALL_I32, BUILTIN_HOST_CALL_I64, BUILTIN_HOST_CALL_VOID, BUILTIN_HOST_CALL_F64,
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
    BUILTIN_IO_READ_LINE, BUILTIN_IO_READ_BYTES, BUILTIN_IO_WRITE_BYTES,
    BUILTIN_JSON_ORDER_NEW, BUILTIN_JSON_ORDER_PARSE, BUILTIN_JSON_ORDER_SET,
    BUILTIN_JSON_ORDER_GET, BUILTIN_JSON_ORDER_HAS, BUILTIN_JSON_ORDER_KEYS,
    BUILTIN_JSON_ORDER_REMOVE, BUILTIN_JSON_ORDER_STRINGIFY,
    BUILTIN_JSON_ORDER_AS_I64, BUILTIN_JSON_ORDER_AS_F64,
    BUILTIN_JSON_ORDER_AS_BOOL, BUILTIN_JSON_ORDER_AS_STRING, BUILTIN_JSON_ORDER_SET_BOOL,
};

fn builtin_signature(id: u32) -> Option<(Vec<Kind>, Kind)> {
    let s = Kind::Str;
    let r = Kind::Ref;
    let i32k = Kind::Integer(Integer::Signed(IntTy::I32));
    let i64k = Kind::Integer(Integer::Signed(IntTy::I64));
    let f64k = Kind::Float(crate::types::FloatTy::F64);
    let b = Kind::Bool;
    Some(match id {
        BUILTIN_STRING_LEN => (vec![s], i32k),
        BUILTIN_STRING_CONTAINS | BUILTIN_STRING_STARTS_WITH | BUILTIN_STRING_ENDS_WITH
        | BUILTIN_STRING_EQUALS => {
            (vec![s, s], b)
        }
        BUILTIN_REFLECT_TYPE_OF => (vec![r], s),
        BUILTIN_MATH_ABS | BUILTIN_MATH_SQRT | BUILTIN_MATH_FLOOR | BUILTIN_MATH_CEIL
        | BUILTIN_MATH_ROUND | BUILTIN_MATH_SIN | BUILTIN_MATH_COS | BUILTIN_MATH_TAN
        | BUILTIN_MATH_LOG | BUILTIN_MATH_EXP => (vec![f64k], f64k),
        BUILTIN_MATH_ATAN2 | BUILTIN_MATH_POW | BUILTIN_MATH_MIN | BUILTIN_MATH_MAX => {
            (vec![f64k, f64k], f64k)
        }
        BUILTIN_MATH_IABS => (vec![i64k], i64k),
        BUILTIN_MATH_IMIN | BUILTIN_MATH_IMAX => (vec![i64k, i64k], i64k),
        BUILTIN_MATH_PI => (vec![], f64k),
        BUILTIN_RECORD_GET_I32 => (vec![r, i32k, i32k], i32k),
        BUILTIN_RECORD_GET_I64 => (vec![r, i32k, i32k], i64k),
        BUILTIN_RECORD_GET_F64 => (vec![r, i32k, i32k], f64k),
        BUILTIN_RECORD_GET_REF => (vec![r, i32k, i32k], r),
        BUILTIN_RECORD_SET_I32 => (vec![r, i32k, i32k, i32k], i64k),
        BUILTIN_RECORD_SET_I64 => (vec![r, i32k, i32k, i64k], i64k),
        BUILTIN_RECORD_SET_F64 => (vec![r, i32k, i32k, f64k], i64k),
        BUILTIN_RECORD_SET_REF => (vec![r, i32k, i32k, r], i64k),
        BUILTIN_F32_ADD | BUILTIN_F32_SUB | BUILTIN_F32_MUL | BUILTIN_F32_DIV => {
            let f32k = Kind::Float(crate::types::FloatTy::F32);
            (vec![f32k, f32k], f32k)
        }
        BUILTIN_F32_FROM_SIGNED_I64 | BUILTIN_F32_FROM_UNSIGNED_U64 => {
            (vec![i64k], Kind::Float(crate::types::FloatTy::F32))
        }
        BUILTIN_F32_FROM_F64 => (
            vec![f64k],
            Kind::Float(crate::types::FloatTy::F32),
        ),
        BUILTIN_F32_FMA => {
            let f32k = Kind::Float(crate::types::FloatTy::F32);
            (vec![f32k, f32k, f32k], f32k)
        }
        BUILTIN_FLOAT64_TO_BITS => (
            vec![f64k],
            Kind::Integer(Integer::Unsigned(crate::types::UIntTy::U64)),
        ),
        BUILTIN_FLOAT64_FROM_BITS => (
            vec![Kind::Integer(Integer::Unsigned(crate::types::UIntTy::U64))],
            f64k,
        ),
        BUILTIN_FLOAT32_TO_BITS => (
            vec![Kind::Float(crate::types::FloatTy::F32)],
            Kind::Integer(Integer::Unsigned(crate::types::UIntTy::U32)),
        ),
        BUILTIN_FLOAT32_FROM_BITS => (
            vec![Kind::Integer(Integer::Unsigned(crate::types::UIntTy::U32))],
            Kind::Float(crate::types::FloatTy::F32),
        ),
        BUILTIN_MEMVIEW_NEW => (vec![r, i64k, i64k], r),
        BUILTIN_MEMVIEW_LEN => (vec![r], i32k),
        BUILTIN_MEMVIEW_GET => (vec![r, i32k], i32k),
        BUILTIN_MEMVIEW_SET => (vec![r, i32k, i32k], i64k),
        BUILTIN_MEMVIEW_SUB => (vec![r, i32k, i32k], r),
        BUILTIN_MEMVIEW_AS_STRING => (vec![r], s),
        BUILTIN_BYTES_VIEW => (vec![r], r),
        BUILTIN_SIMD_INT32X4 => (vec![i32k, i32k, i32k, i32k], r),
        BUILTIN_SIMD_FLOAT32X4 => {
            let f32k = Kind::Float(crate::types::FloatTy::F32);
            (vec![f32k, f32k, f32k, f32k], r)
        }
        BUILTIN_SIMD_ADD_FLOAT32 | BUILTIN_SIMD_MUL_FLOAT32
        | BUILTIN_SIMD_ADD_FLOAT32_CANONICAL | BUILTIN_SIMD_SUB_FLOAT32_CANONICAL
        | BUILTIN_SIMD_MUL_FLOAT32_CANONICAL | BUILTIN_SIMD_DIV_FLOAT32_CANONICAL
        | BUILTIN_SIMD_AND_INT32 | BUILTIN_SIMD_OR_INT32 | BUILTIN_SIMD_XOR_INT32
        | BUILTIN_SIMD_LESS_FLOAT32 | BUILTIN_SIMD_LESS_INT32
        | BUILTIN_SIMD_MIN_INT32 | BUILTIN_SIMD_MAX_INT32
        | BUILTIN_SIMD_ADD | BUILTIN_SIMD_SUB | BUILTIN_SIMD_MUL => (vec![r, r], r),
        BUILTIN_SIMD_FLOAT32X4_TO_RAW_BITS | BUILTIN_SIMD_FLOAT32X4_FROM_RAW_BITS
        | BUILTIN_SIMD_NOT_INT32 => (vec![r], r),
        BUILTIN_SIMD_BITSELECT_INT32 | BUILTIN_SIMD_SELECT_FLOAT32
        | BUILTIN_SIMD_SELECT_INT32 | BUILTIN_SIMD_CLAMP_INT32 => (vec![r, r, r], r),
        BUILTIN_SIMD_PERMUTE_INT32 | BUILTIN_SIMD_PERMUTE_FLOAT32
        | BUILTIN_SIMD_SHL_INT32 | BUILTIN_SIMD_SHR_LOGICAL_INT32
        | BUILTIN_SIMD_SHR_ARITHMETIC_INT32 => (vec![r, i64k], r),
        BUILTIN_SIMD_LANE_FLOAT32 => (
            vec![r, i64k],
            Kind::Float(crate::types::FloatTy::F32),
        ),
        BUILTIN_SIMD_LANE => (vec![r, i64k], i32k),
        BUILTIN_SIMD_MASK_BITS => (
            vec![r],
            Kind::Integer(Integer::Unsigned(crate::types::UIntTy::U32)),
        ),
        BUILTIN_SIMD_SIZE_OF | BUILTIN_SIMD_ALIGN_OF => (vec![r], i32k),
        BUILTIN_SIMD_SUM_WIDE_INT32 => (vec![r], i64k),
        BUILTIN_SIMD_SUM_FLOAT32 | BUILTIN_SIMD_MIN_FLOAT32 | BUILTIN_SIMD_MAX_FLOAT32 => (
            vec![r],
            Kind::Float(crate::types::FloatTy::F32),
        ),
        BUILTIN_SIMD_LOAD | BUILTIN_SIMD_LOAD_FLOAT32 => (vec![r, i32k], r),
        BUILTIN_SIMD_STORE | BUILTIN_SIMD_STORE_FLOAT32 => (vec![r, i32k, r], i64k),
        BUILTIN_SIMD_LOAD_FLOAT32_TAIL | BUILTIN_SIMD_LOAD_INT32_TAIL => {
            (vec![r, i32k, i32k], r)
        }
        BUILTIN_SIMD_STORE_FLOAT32_TAIL | BUILTIN_SIMD_STORE_INT32_TAIL => {
            (vec![r, i32k, i32k, r], i64k)
        }
        BUILTIN_SIMD_EQUALS => (vec![r, r], b),
        BUILTIN_ASSERT_BOOL => (vec![b], i64k),
        BUILTIN_ASSERT_EQ_BOOL | BUILTIN_ASSERT_NE_BOOL => (vec![b, b], i64k),
        BUILTIN_ASSERT_EQ_I32 | BUILTIN_ASSERT_NE_I32 => (vec![i32k, i32k], i64k),
        BUILTIN_ASSERT_EQ_I64 | BUILTIN_ASSERT_NE_I64 => (vec![i64k, i64k], i64k),
        BUILTIN_ASSERT_EQ_F64 | BUILTIN_ASSERT_NE_F64 => (vec![f64k, f64k], i64k),
        BUILTIN_ASSERT_EQ_REF | BUILTIN_ASSERT_NE_REF => (vec![r, r], i64k),
        BUILTIN_IO_PRINT | BUILTIN_IO_PRINTLN | BUILTIN_IO_EPRINTLN => {
            (vec![s], i64k)
        }
        BUILTIN_IO_FLUSH | BUILTIN_THREAD_YIELD_NOW => (vec![], i64k),
        BUILTIN_IO_READ_LINE => (vec![], s),
        BUILTIN_IO_READ_BYTES => (vec![r, i64k], r),
        BUILTIN_IO_WRITE_BYTES => (vec![r, r], i64k),
        BUILTIN_JSON_ORDER_NEW => (vec![], r),
        BUILTIN_JSON_ORDER_PARSE => (vec![s], r),
        BUILTIN_JSON_ORDER_SET => (vec![r, s, r], i64k),
        BUILTIN_JSON_ORDER_GET => (vec![r, s], r),
        BUILTIN_JSON_ORDER_HAS => (vec![r, s], b),
        BUILTIN_JSON_ORDER_KEYS => (vec![r], r),
        BUILTIN_JSON_ORDER_REMOVE => (vec![r, s], i64k),
        BUILTIN_JSON_ORDER_STRINGIFY => (vec![r], s),
        BUILTIN_JSON_ORDER_AS_I64 => (vec![r], i64k),
        BUILTIN_JSON_ORDER_AS_F64 => (vec![r], f64k),
        BUILTIN_JSON_ORDER_AS_BOOL => (vec![r], b),
        BUILTIN_JSON_ORDER_AS_STRING => (vec![r], s),
        BUILTIN_JSON_ORDER_SET_BOOL => (vec![r, s, b], i64k),
        BUILTIN_REFLECT_IS_TYPE => (vec![r, s], b),
        BUILTIN_MATH_RANDOM => (vec![], f64k),
        BUILTIN_TIME_NOW_MS | BUILTIN_TIME_NOW_US | BUILTIN_THREAD_ID
        | BUILTIN_THREAD_AVAILABLE_PARALLELISM => (vec![], i64k),
        BUILTIN_TIME_SLEEP_MS => (vec![i32k], i64k),
        BUILTIN_CRYPTO_HEX_ENCODE => (vec![r], s),
        BUILTIN_CRYPTO_HEX_DECODE_BYTES => (vec![s], r),
        BUILTIN_BYTES_TRY_GROW => (vec![r, i32k], b),
        BUILTIN_BYTES_IS_VALID_UTF8 => (vec![r], b),
        BUILTIN_BYTES_SNAPSHOT_UTF8_WINDOW => (vec![r, i64k, i64k], s),
        BUILTIN_BYTES_TRY_GET_OPTION => {
            (vec![r, i64k], Kind::InlineSum)
        }
        BUILTIN_PARSE_I32 => (vec![s], i32k),
        BUILTIN_PARSE_I64 => (vec![s], i64k),
        BUILTIN_PARSE_F64 => (vec![s], f64k),
        BUILTIN_PANIC => (vec![s], i64k),
        BUILTIN_TASK_AFTER_MS => (vec![i32k], r),
        BUILTIN_TASK_DEADLINE_FAILURE_CODE => (vec![r], i32k),
        BUILTIN_TASK_JOIN | BUILTIN_TASK_CANCEL | BUILTIN_TASK_IS_DONE
        | BUILTIN_TASK_IS_CANCELLED | BUILTIN_TASK_IS_COMPLETED
        | BUILTIN_TASK_IS_FAILED | BUILTIN_TASK_CANCEL_AND_JOIN => {
            (vec![r], b)
        }
        BUILTIN_TASK_JOIN_RESULT => (vec![r, i64k], Kind::InlineSum),
        BUILTIN_TASK_AWAIT_I32 => (vec![r], i32k),
        BUILTIN_TASK_AWAIT_I64 => (vec![r], i64k),
        BUILTIN_TASK_AWAIT_F64 => (vec![r], f64k),
        BUILTIN_TASK_AWAIT_REF => (vec![r], r),
        BUILTIN_TASK_AWAIT_BOOL => (vec![r], b),
        BUILTIN_CANCEL_TOKEN => (vec![], r),
        BUILTIN_CANCEL_CANCEL | BUILTIN_CANCEL_THROW_IF_CANCELLED => (vec![r], i64k),
        BUILTIN_CANCEL_IS_CANCELLED => (vec![r], b),
        BUILTIN_TASK_JOIN_ALL => (vec![r, r], r),
        BUILTIN_REFLECT_KIND | BUILTIN_REFLECT_FIELDS | BUILTIN_REFLECT_ANNOTATIONS => {
            (vec![r, r], r)
        }
        BUILTIN_REFLECT_HAS => (vec![r, r, r], b),
        BUILTIN_REFLECT_GET => (vec![r, r, r, r], r),
        BUILTIN_REFLECT_FIELD_TYPE | BUILTIN_REFLECT_FIELD_ANNOTATIONS => {
            (vec![r, r, r], r)
        }
        BUILTIN_REFLECT_FIELD_GET => (vec![r, r, r, r, r], r),
        BUILTIN_REFLECT_NEW => (vec![s, s], r),
        BUILTIN_REFLECT_FIELD_SET_I32 => (vec![r, s, i32k], b),
        BUILTIN_REFLECT_FIELD_SET_I64 => (vec![r, s, i64k], b),
        BUILTIN_REFLECT_FIELD_SET_F64 => (vec![r, s, f64k], b),
        BUILTIN_REFLECT_FIELD_SET_BOOL => (vec![r, s, b], b),
        BUILTIN_REFLECT_FIELD_SET_REF => (vec![r, s, r], b),
        BUILTIN_CRYPTO_SHA256 | BUILTIN_CRYPTO_SHA1 | BUILTIN_CRYPTO_SHA512
        | BUILTIN_CRYPTO_SHA1_HEX | BUILTIN_CRYPTO_SHA256_HEX
        | BUILTIN_CRYPTO_BASE64_ENCODE | BUILTIN_CRYPTO_BASE64_DECODE
        | BUILTIN_CRYPTO_HEX_DECODE | BUILTIN_COMPRESS_GZIP_BASE64
        | BUILTIN_COMPRESS_GUNZIP_BASE64 | BUILTIN_COMPRESS_ZLIB_BASE64
        | BUILTIN_COMPRESS_UNZLIB_BASE64 | BUILTIN_FS_READ_TO_STRING
        | BUILTIN_FS_CANONICALIZE | BUILTIN_OS_GETENV => (vec![s], s),
        BUILTIN_OS_PLATFORM | BUILTIN_UUID_NEW | BUILTIN_UUID_V7
        | BUILTIN_RUNTIME_VERSION => (vec![], s),
        BUILTIN_FS_LIST_DIR => (vec![s], r),
        BUILTIN_CRYPTO_HMAC_SHA256 => (vec![s, s], s),
        BUILTIN_CRYPTO_PBKDF2_SHA256 => (vec![s, s, i64k], s),
        BUILTIN_RANDOM_INT => (vec![i32k, i32k], i32k),
        BUILTIN_RANDOM_FLOAT => (vec![], f64k),
        BUILTIN_FS_WRITE_STRING => (vec![s, s], i64k),
        BUILTIN_FS_EXISTS => (vec![s], b),
        BUILTIN_FS_REMOVE | BUILTIN_FS_CREATE_DIR_ALL => (vec![s], i64k),
        BUILTIN_FS_CWD | BUILTIN_OS_ARGS => (vec![], r),
        BUILTIN_CHANNEL_CREATE => (vec![i32k], r),
        BUILTIN_CHANNEL_UNLIMITED => (vec![], r),
        BUILTIN_CHANNEL_SEND_REF => (vec![r, r], i64k),
        BUILTIN_CHANNEL_SEND_I32 => (vec![r, i32k], i64k),
        BUILTIN_CHANNEL_SEND_I64 => (vec![r, i64k], i64k),
        BUILTIN_CHANNEL_SEND_F64 => (vec![r, f64k], i64k),
        BUILTIN_CHANNEL_SEND_BOOL => (vec![r, b], i64k),
        BUILTIN_CHANNEL_TRY_SEND_REF => (vec![r, r], b),
        BUILTIN_CHANNEL_TRY_SEND_I32 => (vec![r, i32k], b),
        BUILTIN_CHANNEL_TRY_SEND_I64 => (vec![r, i64k], b),
        BUILTIN_CHANNEL_TRY_SEND_F64 => (vec![r, f64k], b),
        BUILTIN_CHANNEL_TRY_SEND_BOOL => (vec![r, b], b),
        BUILTIN_CHANNEL_RECEIVE_REF => (vec![r], r),
        BUILTIN_CHANNEL_RECEIVE_I32 => (vec![r], i32k),
        BUILTIN_CHANNEL_RECEIVE_I64 => (vec![r], i64k),
        BUILTIN_CHANNEL_RECEIVE_F64 => (vec![r], f64k),
        BUILTIN_CHANNEL_RECEIVE_BOOL => (vec![r], b),
        BUILTIN_CHANNEL_CAPACITY | BUILTIN_CHANNEL_LENGTH => (vec![r], i32k),
        BUILTIN_CHANNEL_CLOSED => (vec![r], b),
        BUILTIN_CHANNEL_CLOSE => (vec![r], i64k),
        BUILTIN_CHANNEL_RECEIVE_OR_REF => (vec![r, r], r),
        BUILTIN_CHANNEL_RECEIVE_OR_I32 => (vec![r, i32k], i32k),
        BUILTIN_CHANNEL_RECEIVE_OR_I64 => (vec![r, i64k], i64k),
        BUILTIN_CHANNEL_RECEIVE_OR_F64 => (vec![r, f64k], f64k),
        BUILTIN_CHANNEL_RECEIVE_OR_BOOL => (vec![r, b], b),
        BUILTIN_CHANNEL_TRY_RECEIVE_OPTION_I64
        | BUILTIN_CHANNEL_TRY_RECEIVE_OPTION_U64 => (vec![r], Kind::InlineSum),
        BUILTIN_CHANNEL_TRY_RECEIVE_ANY => (vec![r], Kind::Ref),
        BUILTIN_ANY_AS_I64 => (vec![r], i64k),
        BUILTIN_RUNTIME_PLATFORM
        | BUILTIN_RUNTIME_CPU
        | BUILTIN_RUNTIME_MEMORY
        | BUILTIN_RUNTIME_DISKS
        | BUILTIN_RUNTIME_GPUS
        | BUILTIN_RUNTIME_INFO => (vec![], r),
        BUILTIN_CRYPTO_HMAC_SHA256_HEX => (vec![s, s], s),
        BUILTIN_CRYPTO_PBKDF2_SHA256_HEX => (vec![s, s, i64k], s),
        BUILTIN_CHANNEL_SELECT => (vec![r, r], i32k),
        BUILTIN_LOG_CONFIGURE => (vec![s, s, i64k, i64k], i64k),
        BUILTIN_LOG_SET_LEVEL
        | BUILTIN_LOG_SET_FORMAT
        | BUILTIN_LOG_SET_APPENDER
        | BUILTIN_LOG_SET_LOGGER => (vec![s], i64k),
        BUILTIN_LOG_SET_MAX_LINES | BUILTIN_LOG_SET_CLOCK => (vec![i64k], i64k),
        BUILTIN_LOG_LEVEL => (vec![], s),
        BUILTIN_LOG_FLUSH => (vec![], i64k),
        BUILTIN_LOG_INFO_FIELDS => (vec![s, r], i64k),
        BUILTIN_LOG_EVENT => (vec![s, s, r], i64k),
        BUILTIN_LOG_TRACE | BUILTIN_LOG_DEBUG | BUILTIN_LOG_INFO | BUILTIN_LOG_WARN
        | BUILTIN_LOG_ERROR => (vec![], i64k),
        BUILTIN_SYS_SYNC_CALL | BUILTIN_SYS_OS_CALL | BUILTIN_SYS_NATIVE_CALL => {
            (vec![], r)
        }
        BUILTIN_OWNERSHIP_REF => (vec![], r),
        BUILTIN_OWNERSHIP_I32 => (vec![], i32k),
        BUILTIN_OWNERSHIP_I64 => (vec![], i64k),
        BUILTIN_OWNERSHIP_F64 => (vec![], f64k),
        BUILTIN_MOCK_REF => (vec![], r),
        BUILTIN_MOCK_I64 => (vec![], i64k),
        BUILTIN_HOST_CALL_REF | BUILTIN_HOST_CALL_STR => (vec![], r),
        BUILTIN_HOST_CALL_I32 => (vec![], i32k),
        BUILTIN_HOST_CALL_I64 | BUILTIN_HOST_CALL_VOID => (vec![], i64k),
        BUILTIN_HOST_CALL_F64 => (vec![], f64k),
        BUILTIN_STRING_SUBSTR => (vec![s, i32k, i32k], s),
        BUILTIN_STRING_TRIM | BUILTIN_STRING_TO_UPPER | BUILTIN_STRING_TO_LOWER => {
            (vec![s], s)
        }
        BUILTIN_STRING_TO_INT => (vec![s], i32k),
        BUILTIN_STRING_TO_I64 => (vec![s], i64k),
        BUILTIN_STRING_TO_F64 => (vec![s], f64k),
        BUILTIN_STRING_REPLACE => (vec![s, s, s], s),
        BUILTIN_STRING_INDEX_OF => (vec![s, s], i32k),
        BUILTIN_STRING_SPLIT => (vec![s, s], r),
        BUILTIN_STRING_AS_BYTES => (vec![s], r),
        BUILTIN_STRING_CONCAT => (vec![s, s], s),
        BUILTIN_COLLECTION_LEN => (vec![r], i32k),
        BUILTIN_BYTES_LEN => (vec![r], i32k),
        BUILTIN_BYTES_AS_STRING => (vec![r], s),
        BUILTIN_BYTES_GET => (vec![r, i32k], i32k),
        BUILTIN_LIST_NEW | BUILTIN_MAP_NEW | BUILTIN_SET_NEW | BUILTIN_QUEUE_NEW
        | BUILTIN_ARRAY_NEW => (vec![], r),
        BUILTIN_SEQ_PUSH_REF => (vec![r, r], i64k),
        BUILTIN_SEQ_PUSH_I32 => (vec![r, i32k], i64k),
        BUILTIN_SEQ_PUSH_I64 => (vec![r, i64k], i64k),
        BUILTIN_SEQ_PUSH_F64 => (vec![r, f64k], i64k),
        BUILTIN_SEQ_PUSH_BOOL => (vec![r, b], i64k),
        BUILTIN_SEQ_POP_REF => (vec![r], r),
        BUILTIN_SEQ_POP_I32 => (vec![r], i32k),
        BUILTIN_SEQ_POP_I64 => (vec![r], i64k),
        BUILTIN_SEQ_POP_F64 => (vec![r], f64k),
        BUILTIN_SEQ_POP_BOOL => (vec![r], b),
        BUILTIN_SEQ_GET_REF => (vec![r, i32k], r),
        BUILTIN_SEQ_GET_I32 => (vec![r, i32k], i32k),
        BUILTIN_SEQ_GET_I64 => (vec![r, i32k], i64k),
        BUILTIN_SEQ_GET_F64 => (vec![r, i32k], f64k),
        BUILTIN_SEQ_GET_BOOL => (vec![r, i32k], b),
        BUILTIN_SEQ_SET_REF => (vec![r, i32k, r], i64k),
        BUILTIN_SEQ_SET_I32 => (vec![r, i32k, i32k], i64k),
        BUILTIN_SEQ_SET_I64 => (vec![r, i32k, i64k], i64k),
        BUILTIN_SEQ_SET_F64 => (vec![r, i32k, f64k], i64k),
        BUILTIN_SEQ_SET_BOOL => (vec![r, i32k, b], i64k),
        BUILTIN_REF_EQUALS => (vec![r, r], b),
        BUILTIN_SEQ_INSERT_REF => (vec![r, i32k, r], i64k),
        BUILTIN_SEQ_INSERT_I32 => (vec![r, i32k, i32k], i64k),
        BUILTIN_SEQ_INSERT_I64 => (vec![r, i32k, i64k], i64k),
        BUILTIN_SEQ_INSERT_F64 => (vec![r, i32k, f64k], i64k),
        BUILTIN_SEQ_INSERT_BOOL => (vec![r, i32k, b], i64k),
        BUILTIN_SEQ_CONTAINS_REF => (vec![r, r], b),
        BUILTIN_SEQ_CONTAINS_I32 => (vec![r, i32k], b),
        BUILTIN_SEQ_CONTAINS_I64 => (vec![r, i64k], b),
        BUILTIN_SEQ_CONTAINS_F64 => (vec![r, f64k], b),
        BUILTIN_SEQ_CONTAINS_BOOL => (vec![r, b], b),
        BUILTIN_COLLECTION_CLEAR => (vec![r], i64k),
        BUILTIN_SEQ_JOIN_REF => (vec![r, s], s),
        BUILTIN_MAP_SET_REF => (vec![r, r, r], i64k),
        BUILTIN_MAP_GET_REF | BUILTIN_MAP_REMOVE_REF => (vec![r, r], r),
        BUILTIN_MAP_GETOR_REF => (vec![r, r, r], r),
        BUILTIN_MAP_HAS_REF => (vec![r, r], b),
        BUILTIN_SET_ADD_REF | BUILTIN_SET_HAS_REF | BUILTIN_SET_REMOVE_REF => {
            (vec![r, r], b)
        }
        BUILTIN_BYTES_NEW => (vec![i64k], r),
        BUILTIN_BYTES_FROM_STRING => (vec![s], r),
        BUILTIN_BYTES_SET => (vec![r, i32k, i32k], i64k),
        BUILTIN_BYTES_SLICE => (vec![r, i32k, i32k], r),
        BUILTIN_BYTES_CLEAR => (vec![r], i64k),
        BUILTIN_MAP_KEYS_REF | BUILTIN_MAP_VALUES_REF | BUILTIN_SET_VALUES_REF => {
            (vec![r], r)
        }
        BUILTIN_SEQ_IS_EMPTY => (vec![r], b),
        BUILTIN_I32_TO_STRING | BUILTIN_U32_TO_STRING => (vec![i32k], s),
        BUILTIN_I64_TO_STRING | BUILTIN_U64_TO_STRING => (vec![i64k], s),
        BUILTIN_F64_TO_STRING => (vec![f64k], s),
        BUILTIN_BOOL_TO_STRING => (vec![b], s),
        BUILTIN_REF_TO_STRING => (vec![r], s),
        id if (BUILTIN_MAP_SET_BASE..BUILTIN_TYPED_LIMIT).contains(&id) => {
            return typed_builtin_signature(id);
        }
        BUILTIN_JSON_PARSE | BUILTIN_JSON_STRINGIFY | BUILTIN_JSON_PRETTY
        | BUILTIN_JSON_AS_STRING | BUILTIN_JSON_TYPE | BUILTIN_JSON_KEYS
        | BUILTIN_YAML_PARSE | BUILTIN_YAML_STRINGIFY => (
            vec![if matches!(
                id,
                BUILTIN_JSON_PARSE | BUILTIN_YAML_PARSE | BUILTIN_JSON_STRINGIFY
                    | BUILTIN_JSON_PRETTY | BUILTIN_YAML_STRINGIFY
            ) {
                if matches!(id, BUILTIN_JSON_STRINGIFY | BUILTIN_JSON_PRETTY | BUILTIN_YAML_STRINGIFY) {
                    r
                } else {
                    s
                }
            } else {
                r
            }],
            if matches!(id, BUILTIN_JSON_PARSE | BUILTIN_JSON_STRINGIFY | BUILTIN_JSON_PRETTY | BUILTIN_JSON_TYPE | BUILTIN_JSON_KEYS | BUILTIN_YAML_PARSE | BUILTIN_YAML_STRINGIFY) {
                if matches!(id, BUILTIN_JSON_TYPE | BUILTIN_JSON_STRINGIFY | BUILTIN_JSON_PRETTY | BUILTIN_YAML_STRINGIFY) { s } else { r }
            } else { s },
        ),
        BUILTIN_JSON_GET => (vec![r, s], r),
        BUILTIN_JSON_SET | BUILTIN_JSON_PUT => (vec![r, s, r], i64k),
        BUILTIN_JSON_REMOVE | BUILTIN_JSON_PUSH => {
            (vec![r, if id == BUILTIN_JSON_REMOVE { s } else { r }], i64k)
        }
        BUILTIN_JSON_HAS => (vec![r, s], b),
        BUILTIN_JSON_AS_I64 => (vec![r], i64k),
        BUILTIN_JSON_AS_F64 => (vec![r], f64k),
        BUILTIN_JSON_AS_BOOL => (vec![r], b),
        BUILTIN_JSON_LEN => (vec![r], i32k),
        BUILTIN_JSON_ARRAY | BUILTIN_JSON_OBJECT | BUILTIN_JSON_NULL => (vec![], r),
        BUILTIN_JSON_FROM_STRING => (vec![s], r),
        BUILTIN_JSON_FROM_I64 => (vec![i64k], r),
        BUILTIN_JSON_FROM_F64 => (vec![f64k], r),
        BUILTIN_JSON_FROM_BOOL => (vec![b], r),
        id if (BUILTIN_LINQ_WHERE_BASE..BUILTIN_LINQ_LIMIT).contains(&id) => {
            let tag_kind = |tag: u32| -> Option<Kind> {
                Some(match tag {
                    0 => r,
                    1 => i32k,
                    2 => i64k,
                    3 => f64k,
                    4 => b,
                    _ => return None,
                })
            };
            if (BUILTIN_LINQ_WHERE_BASE..BUILTIN_LINQ_ANY_BASE).contains(&id)
                || (BUILTIN_LINQ_MAP_BASE..BUILTIN_LINQ_LIMIT).contains(&id)
            {
                (vec![r, r], r)
            } else if (BUILTIN_LINQ_ANY_BASE..BUILTIN_LINQ_COUNT_BASE).contains(&id) {
                (vec![r, r], b)
            } else if (BUILTIN_LINQ_COUNT_BASE..BUILTIN_LINQ_COUNT_PRED_BASE).contains(&id) {
                (vec![r], i32k)
            } else if (BUILTIN_LINQ_COUNT_PRED_BASE..BUILTIN_LINQ_FIRST_BASE).contains(&id) {
                (vec![r, r], i32k)
            } else if (BUILTIN_LINQ_FIRST_BASE..BUILTIN_LINQ_FIRST_PRED_BASE).contains(&id) {
                (vec![r], tag_kind(id - BUILTIN_LINQ_FIRST_BASE)?)
            } else {
                (vec![r, r], tag_kind(id - BUILTIN_LINQ_FIRST_PRED_BASE)?)
            }
        }
        _ => return None,
    })
}

fn typed_builtin_signature(id: u32) -> Option<(Vec<Kind>, Kind)> {
    let r = Kind::Ref;
    let i32k = Kind::Integer(Integer::Signed(IntTy::I32));
    let i64k = Kind::SIGNED64;
    let f64k = Kind::Float(crate::types::FloatTy::F64);
    let b = Kind::Bool;
    let elem = |tag: u32| -> Option<Kind> {
        Some(match tag {
            0 => r,
            1 => i32k,
            2 => i64k,
            3 => f64k,
            4 => b,
            _ => return None,
        })
    };
    for (base, _) in [
        (BUILTIN_SET_ADD_BASE, 0u8),
        (BUILTIN_SET_HAS_BASE, 1u8),
        (BUILTIN_SET_REMOVE_BASE, 2u8),
    ] {
        if id >= base && id < base + 5 {
            let k = elem(id - base)?;
            return Some((vec![r, k], b));
        }
    }
    let maps = [
        (BUILTIN_MAP_SET_BASE, 0u8),
        (BUILTIN_MAP_GET_BASE, 1u8),
        (BUILTIN_MAP_GETOR_BASE, 2u8),
        (BUILTIN_MAP_HAS_BASE, 3u8),
        (BUILTIN_MAP_REMOVE_BASE, 4u8),
    ];
    for (base, kind) in maps {
        if id >= base && id < base + 25 {
            let combo = id - base;
            let key = elem(combo / 5)?;
            let val = elem(combo % 5)?;
            return Some(match kind {
                0 => (vec![r, key, val], i64k),
                1 => (vec![r, key], val),
                2 => (vec![r, key, val], val),
                3 => (vec![r, key], b),
                4 => (vec![r, key], val),
                _ => return None,
            });
        }
    }
    None
}

/// 256 位寄存器集合（WBC 指令使用 u8 寄存器号），用于确定赋值数据流。
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
struct Mask([u64; 4]);

impl Mask {
    fn empty() -> Self {
        Self([0; 4])
    }

    fn params(count: usize) -> Self {
        let mut mask = Self::empty();
        for i in 0..count {
            mask.set(Reg(i as u8));
        }
        mask
    }

    fn set(&mut self, reg: Reg) {
        let index = reg.index();
        self.0[index / 64] |= 1u64 << (index % 64);
    }

    fn is_empty(self) -> bool {
        self.0.iter().all(|word| *word == 0)
    }
}

impl std::ops::BitOr for Mask {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i] | rhs.0[i]))
    }
}

impl std::ops::BitOrAssign for Mask {
    fn bitor_assign(&mut self, rhs: Self) {
        *self = *self | rhs;
    }
}

impl std::ops::BitAnd for Mask {
    type Output = Self;
    fn bitand(self, rhs: Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i] & rhs.0[i]))
    }
}

impl std::ops::Not for Mask {
    type Output = Self;
    fn not(self) -> Self {
        Self(std::array::from_fn(|i| !self.0[i]))
    }
}

struct Step {
    reads: Mask,
    writes: Mask,
    kills: Mask,
    target: Option<usize>,
    fallthrough: bool,
}

impl Step {
    fn successors(&self, pc: usize) -> impl Iterator<Item = usize> {
        self.target
            .into_iter()
            .chain(self.fallthrough.then_some(pc + 1))
    }
}

struct LoopRegion {
    header: usize,
    check: usize,
    exit: usize,
    range: Option<(Reg, Reg)>,
}

impl LoopRegion {
    fn range_reads(&self, pc: usize, op: &Op) -> Mask {
        let Some((cursor, limit)) = self.range else {
            return Mask::empty();
        };
        if pc == self.header {
            return bit(cursor) | bit(limit); // this range's checked guard
        }
        if !(self.header + 1..self.exit).contains(&pc) {
            return Mask::empty();
        }
        // The limit is private to the guard. The only source-visible
        // cursor access is a snapshot into an ordinary register inside
        // this exact loop body, including a lexically nested body.
        match op {
            Op::Copy(_, source) if *source == cursor => bit(cursor),
            Op::LoopNext { header } if *header == self.header => bit(cursor),
            _ => Mask::empty(),
        }
    }
}

fn bit(reg: Reg) -> Mask {
    let mut mask = Mask::empty();
    mask.set(reg);
    mask
}

/// Lane mask for a checked named-enum payload scalar.
fn payload_lane_bits(kind: Kind) -> Option<u32> {
    match kind {
        Kind::Bool => Some(1),
        Kind::Integer(Integer::Signed(IntTy::I8 | IntTy::I16 | IntTy::I32))
        | Kind::Integer(Integer::Unsigned(crate::types::UIntTy::U8 | crate::types::UIntTy::U16 | crate::types::UIntTy::U32)) => {
            Some(kind.integer()?.bits())
        }
        _ => None,
    }
}

fn payload_lane_mask(bits: u32) -> Option<i64> {
    match bits {
        1 | 8 | 16 | 32 => Some(((1u64 << bits) - 1) as i64),
        _ => None,
    }
}

fn payload_tag_mask(bits: u32) -> Option<i64> {
    Some(!payload_lane_mask(bits)?)
}

fn kind_compatible(actual: Kind, expected: Kind) -> bool {
    actual == expected
        || matches!(
            (actual, expected),
            (Kind::Str | Kind::Ref, Kind::Str | Kind::Ref)
        )
}

/// Only the matching latch of a closed checked loop can create a backward edge. A must-write
/// fixed point then checks reads against every incoming path, not just the
/// first predecessor or the source's lexical order.
fn value_field_kind(kind: crate::layout::ValueFieldKind) -> Option<Kind> {
    use crate::layout::ValueFieldKind;
    Some(match kind {
        ValueFieldKind::Int32 => Kind::Integer(Integer::Signed(IntTy::I32)),
        ValueFieldKind::UInt32 => Kind::Integer(Integer::Unsigned(crate::types::UIntTy::U32)),
        ValueFieldKind::Int64 => Kind::SIGNED64,
        ValueFieldKind::UInt64 => Kind::Integer(Integer::Unsigned(crate::types::UIntTy::U64)),
        ValueFieldKind::Record => Kind::Ref,
        ValueFieldKind::Float32 => Kind::Float(crate::types::FloatTy::F32),
        ValueFieldKind::FixedArray(_) | ValueFieldKind::OwnedArcI64 => return None,
    })
}

fn fixed_field_kind(
    project: &CheckedProject,
    owner: &str,
    field: &str,
    lane: Option<u8>,
    expected: crate::layout::ValueFieldKind,
) -> Option<()> {
    let def = project.structs.get(owner)?;
    if !def.is_value {
        return None;
    }
    let Type::FixedFieldArray(shape) = def.field_type(field)? else {
        return None;
    };
    if let Some(lane) = lane {
        if usize::from(lane) >= shape.count() {
            return None;
        }
    }
    let actual = match shape.element {
        crate::types::FixedArrayElement::Int32 => crate::layout::ValueFieldKind::Int32,
        crate::types::FixedArrayElement::UInt32 => crate::layout::ValueFieldKind::UInt32,
        crate::types::FixedArrayElement::Int64 => crate::layout::ValueFieldKind::Int64,
        crate::types::FixedArrayElement::UInt64 => crate::layout::ValueFieldKind::UInt64,
        crate::types::FixedArrayElement::Float32 => crate::layout::ValueFieldKind::Float32,
        crate::types::FixedArrayElement::Record(_) => crate::layout::ValueFieldKind::Record,
    };
    (actual == expected).then_some(())
}

impl Program {
    fn target_signature(&self, target: &FnDef) -> Option<(Vec<Kind>, Kind)> {
        super::signature_with_annotations(target, self.wbc_annotations)
    }

    pub(super) fn verify(&self, project: &CheckedProject) -> bool {
        self.verify_inner(project).is_some()
    }

    fn verify_inner(&self, project: &CheckedProject) -> Option<()> {
        if self.ops.is_empty()
            || self.ops.len() > MAX_OPS
            || self.kinds.len() > MAX_REGISTERS
            || self.params > MAX_ARGS
            || self.params > self.kinds.len()
        {
            return None;
        }
        let params = Mask::params(self.params);
        let (regions, hidden) = self.loop_regions()?;
        if !(hidden & params).is_empty() {
            return None;
        }
        let mut steps = Vec::with_capacity(self.ops.len());
        for pc in 0..self.ops.len() {
            let step = self.check_op(project, pc, hidden)?;
            let range_reads = step.reads & hidden;
            if !range_reads.is_empty() {
                let allowed = regions.iter().fold(Mask::empty(), |bits, region| {
                    bits | region.range_reads(pc, &self.ops[pc])
                });
                if !(range_reads & !allowed).is_empty() {
                    return None;
                }
            }
            for next in step.successors(pc) {
                if next >= self.ops.len()
                    || (next <= pc && !matches!(self.ops[pc], Op::LoopNext { .. }))
                {
                    return None;
                }
                for region in &regions {
                    let contains = |at| (region.header..region.exit).contains(&at);
                    if contains(next)
                        && !contains(pc)
                        && !(next == region.header && pc + 1 == region.header)
                    {
                        return None; // entry cannot skip a setup or guard
                    }
                    if (region.header..region.check).contains(&pc) && next > region.check {
                        return None; // a while guard must finish at its own check
                    }
                    if contains(pc) && next > region.exit {
                        return None; // a lexical loop cannot jump past its exit
                    }
                }
            }
            steps.push(step);
        }

        let mut incoming = vec![None; self.ops.len()];
        incoming[0] = Some(params);
        let mut queued = vec![false; self.ops.len()];
        queued[0] = true;
        let mut pending = VecDeque::from([0]);
        while let Some(pc) = pending.pop_front() {
            queued[pc] = false;
            let assigned = (incoming[pc]? & !steps[pc].kills) | steps[pc].writes;
            for next in steps[pc].successors(pc) {
                let old = incoming[next];
                let intersection = old.map_or(assigned, |prior| prior & assigned);
                // After the first visit a mask can only lose bits. Each PC
                // needs at most MAX_REGISTERS + 1 visits that change a mask.
                if old != Some(intersection) {
                    incoming[next] = Some(intersection);
                    if !queued[next] {
                        queued[next] = true;
                        pending.push_back(next);
                    }
                }
            }
        }
        for (step, input) in steps.iter().zip(incoming) {
            if !(step.reads & !input?).is_empty() {
                return None;
            }
        }
        Some(())
    }

    fn loop_regions(&self) -> Option<(Vec<LoopRegion>, Mask)> {
        let mut regions = Vec::new();
        let mut nesting = Vec::new();
        let mut hidden = Mask::empty();
        for (pc, op) in self.ops.iter().enumerate() {
            let (check, exit, range) = match *op {
                Op::RangeStart { cursor, limit, .. } => {
                    let cursor_kind = self.kinds.get(cursor.index()).copied();
                    let range_ok = matches!(
                        cursor_kind,
                        Some(Kind::Integer(Integer::Signed(IntTy::I32 | IntTy::I64)))
                    );
                    if !range_ok
                        || self.kinds.get(limit.index()) != cursor_kind.as_ref()
                        || cursor == limit
                        || !(hidden & (bit(cursor) | bit(limit))).is_empty()
                        || !matches!(self.ops.get(pc+1), Some(Op::RangeCheck {
                            cursor: c, limit: l, ..
                        }) if *c == cursor && *l == limit)
                    {
                        return None;
                    }
                    hidden = hidden | bit(cursor) | bit(limit);
                    continue;
                }
                Op::RangeCheck {
                    cursor,
                    limit,
                    exit,
                    ..
                } => {
                    if !matches!(self.ops.get(pc.checked_sub(1)?), Some(Op::RangeStart {
                        cursor: c, limit: l, ..
                    }) if *c == cursor && *l == limit)
                    {
                        return None;
                    }
                    (pc, exit, Some((cursor, limit)))
                }
                Op::WhileHead { check, exit, .. } => {
                    if check <= pc
                        || !matches!(self.ops.get(check), Some(Op::WhileCheck {
                        header, ..
                    }) if *header == pc)
                    {
                        return None;
                    }
                    for instruction in &self.ops[pc + 1..check] {
                        if !matches!(
                            instruction,
                            Op::Const(..)
                                | Op::StrConst(..)
                                | Op::BytesConst(..)
                                | Op::Copy(..)
                                | Op::CastInteger { .. }
                                | Op::Unary { .. }
                                | Op::Binary { .. }
                                | Op::If { .. }
                                | Op::Jump(_)
                                | Op::Call { .. }
                                | Op::Builtin { .. }
                                | Op::FnRef { .. }
                                | Op::GlobalGet { .. }
                                | Op::GetField { .. }
                                | Op::RecordGetLane { .. }
                                | Op::RecordGetLaneDynamic { .. }
                                | Op::FloatWiden { .. }
                                | Op::PayloadPack { .. }
                                | Op::PayloadTest { .. }
                                | Op::PayloadExtract { .. }
                                | Op::InlineSumPack { .. }
                                | Op::InlineSumVariant { .. }
                                | Op::InlineSumPayload { .. }
                                | Op::InlineSumEquals { .. }
                                | Op::IntegerShift { .. }
                        ) {
                            return None; // only forward scalar evaluation in a guard
                        }
                    }
                    (check, exit, None)
                }
                Op::WhileCheck { header, .. } => {
                    if !matches!(self.ops.get(header),
                        Some(Op::WhileHead { check, .. }) if *check == pc)
                    {
                        return None;
                    }
                    continue;
                }
                Op::LoopNext { header } => {
                    if header >= pc
                        || !matches!(self.ops.get(header),
                        Some(Op::RangeCheck { exit, .. } | Op::WhileHead { exit, .. })
                            if pc + 1 == *exit)
                    {
                        return None;
                    }
                    continue;
                }
                _ => continue,
            };
            if check + 1 >= exit || exit >= self.ops.len() {
                return None;
            }
            while nesting.last().is_some_and(|&end| end <= pc) {
                nesting.pop();
            }
            if nesting.last().is_some_and(|&end| exit >= end) {
                return None; // guarded intervals must nest or be disjoint
            }
            nesting.push(exit);
            regions.push(LoopRegion {
                header: pc,
                check,
                exit,
                range,
            });
        }
        Some((regions, hidden))
    }

    fn check_op(&self, project: &CheckedProject, pc: usize, hidden: Mask) -> Option<Step> {
        let kind = |reg: Reg| self.kinds.get(reg.index()).copied();
        let reads = Cell::new(Mask::empty());
        let read = |reg: Reg| {
            let ty = kind(reg)?;
            reads.set(reads.get() | bit(reg));
            Some(ty)
        };
        let mut fallthrough = true;
        let mut target = None;
        let mut range_writes = Mask::empty();
        let mut kills = Mask::empty();
        let wrote = match self.ops[pc] {
            Op::Statement(_) | Op::EndStatement => None,
            Op::Const(dst, bits) => {
                if !kind(dst)?.canonical(bits) {
                    return None;
                }
                Some(dst)
            }
            Op::StrConst(dst, _) => {
                if kind(dst)? != Kind::Str {
                    return None;
                }
                Some(dst)
            }
            Op::BytesConst(dst, _) => {
                if kind(dst)? != Kind::Ref {
                    return None;
                }
                Some(dst)
            }
            Op::PayloadPack {
                dst,
                input,
                tag_word,
                mask,
                ..
            } => {
                let unit_mask = -1i64;
                if kind(dst)? != Kind::PayloadEnum
                    || tag_word <= 0
                    || (tag_word & mask) != tag_word
                    || (tag_word & 0xffff_ffff) != 0
                    || tag_word >> 32 > 16
                {
                    return None;
                }
                match input {
                    None if mask == unit_mask => {}
                    Some(input) => {
                        let lane = read(input)?;
                        let bits = payload_lane_bits(lane)?;
                        if mask != payload_tag_mask(bits)? {
                            return None;
                        }
                    }
                    None => return None,
                }
                Some(dst)
            }
            Op::PayloadTest {
                dst,
                input,
                tag_word,
                mask,
                ..
            } => {
                let unit_mask = -1i64;
                let valid_mask = mask == unit_mask
                    || [1u32, 8, 16, 32]
                        .into_iter()
                        .any(|bits| payload_tag_mask(bits) == Some(mask));
                if kind(dst)? != Kind::Bool
                    || read(input)? != Kind::PayloadEnum
                    || tag_word <= 0
                    || (tag_word & mask) != tag_word
                    || (tag_word & 0xffff_ffff) != 0
                    || tag_word >> 32 > 16
                    || !valid_mask
                {
                    return None;
                }
                Some(dst)
            }
            Op::PayloadExtract {
                dst,
                input,
                mask,
                ..
            } => {
                if read(input)? != Kind::PayloadEnum {
                    return None;
                }
                let bits = payload_lane_bits(kind(dst)?)?;
                if mask != payload_lane_mask(bits)? {
                    return None;
                }
                Some(dst)
            }
            Op::InlineSumPack {
                dst,
                variant,
                layout,
                input,
                ..
            } => {
                if kind(dst)? != Kind::InlineSum || layout.family() != variant.family() {
                    return None;
                }
                match (layout.payload_type(variant), input) {
                    (None, None) => {}
                    (Some(ty), Some(input)) => {
                        let expected = Kind::of(&ty)?;
                        if !kind_compatible(read(input)?, expected) {
                            return None;
                        }
                    }
                    _ => return None,
                }
                Some(dst)
            }
            Op::InlineSumVariant {
                dst,
                input,
                variant,
                layout,
                ..
            } => {
                if kind(dst)? != Kind::Bool
                    || read(input)? != Kind::InlineSum
                    || layout.family() != variant.family()
                {
                    return None;
                }
                Some(dst)
            }
            Op::InlineSumPayload {
                dst,
                input,
                variant,
                layout,
                ..
            } => {
                if read(input)? != Kind::InlineSum || layout.family() != variant.family() {
                    return None;
                }
                let payload = layout.payload_type(variant)?;
                let expected = Kind::of(&payload)?;
                if !kind_compatible(kind(dst)?, expected) {
                    return None;
                }
                Some(dst)
            }
            Op::InlineSumEquals {
                dst,
                left,
                right,
                ..
            } => {
                if read(left)? != Kind::InlineSum
                    || read(right)? != Kind::InlineSum
                    || kind(dst)? != Kind::Bool
                {
                    return None;
                }
                Some(dst)
            }
            Op::FloatWiden { dst, input } => {
                if read(input)? != Kind::Float(crate::types::FloatTy::F32)
                    || kind(dst)? != Kind::Float(crate::types::FloatTy::F64)
                {
                    return None;
                }
                Some(dst)
            }
            Op::RecordSetLane {
                base,
                ref owner,
                ref field,
                lane,
                kind: field_kind,
                input,
                ..
            } => {
                if read(base)? != Kind::Ref
                    || fixed_field_kind(project, owner, field, Some(lane), field_kind).is_none()
                {
                    return None;
                }
                let expected = value_field_kind(field_kind)?;
                if !kind_compatible(read(input)?, expected) {
                    return None;
                }
                None
            }
            Op::RecordGetLane {
                dst,
                base,
                ref owner,
                ref field,
                lane,
                kind: field_kind,
                ..
            } => {
                if read(base)? != Kind::Ref
                    || fixed_field_kind(project, owner, field, Some(lane), field_kind).is_none()
                {
                    return None;
                }
                let expected = value_field_kind(field_kind)?;
                if !kind_compatible(kind(dst)?, expected) {
                    return None;
                }
                Some(dst)
            }
            Op::RecordGetLaneDynamic {
                dst,
                base,
                index,
                ref owner,
                ref field,
                kind: field_kind,
                ..
            } => {
                if read(base)? != Kind::Ref
                    || read(index)? != Kind::Integer(Integer::Signed(IntTy::I32))
                    || fixed_field_kind(project, owner, field, None, field_kind).is_none()
                {
                    return None;
                }
                let expected = value_field_kind(field_kind)?;
                if !kind_compatible(kind(dst)?, expected) {
                    return None;
                }
                Some(dst)
            }
            Op::IntegerShift {
                dst,
                input,
                operation,
                integer,
                count,
                ..
            } => {
                use crate::ir::IntegerShiftOp;
                if read(input)? != Kind::Integer(integer)
                    || kind(dst)? != Kind::Integer(integer)
                    || u32::from(count) >= integer.bits()
                {
                    return None;
                }
                if matches!(operation, IntegerShiftOp::ArithmeticRight)
                    && matches!(integer, Integer::Unsigned(_))
                {
                    return None;
                }
                if matches!(operation, IntegerShiftOp::LogicalRight)
                    && matches!(integer, Integer::Signed(_))
                {
                    return None;
                }
                Some(dst)
            }
            Op::NewObj { dst, ref key, .. } => {
                if kind(dst)? != Kind::Ref {
                    return None;
                }
                let def = project.structs.get(key.as_ref())?;
                if !def.type_params.is_empty() {
                    return None;
                }
                if def.is_value
                    && !project.value_layout(key.as_ref()).is_some_and(|layout| layout.is_pod())
                {
                    return None;
                }
                Some(dst)
            }
            Op::TaskLaunch {
                dst,
                func,
                ref args,
                token,
                ..
            } => {
                if kind(dst)? != Kind::Ref || read(func)? != Kind::Ref {
                    return None;
                }
                if let Some(token) = token {
                    if read(token)? != Kind::Ref {
                        return None;
                    }
                }
                for arg in args.iter() {
                    read(*arg)?;
                }
                Some(dst)
            }
            Op::FnRef {
                dst,
                module,
                ref name,
                ..
            } => {
                if kind(dst)? != Kind::Ref {
                    return None;
                }
                let target = project.functions.get(&format!("m{module}::{name}"))?;
                let _ = self.target_signature(target)?;
                Some(dst)
            }
            Op::GlobalGet { dst, module, ref name, .. } => {
                let g = project.globals.get(&format!("m{module}::{name}"))?;
                if kind(dst)? != Kind::of(&g.ty)? {
                    return None;
                }
                Some(dst)
            }
            Op::GlobalSet { module, ref name, input, .. } => {
                let g = project.globals.get(&format!("m{module}::{name}"))?;
                if kind(input)? != Kind::of(&g.ty)? {
                    return None;
                }
                read(input)?;
                None
            }
            Op::GetField {
                dst,
                base,
                ref owner,
                ref field,
                ..
            } => {
                if read(base)? != Kind::Ref {
                    return None;
                }
                let def = project.structs.get(owner.as_ref())?;
                if !def.type_params.is_empty() {
                    return None;
                }
                if def.is_value
                    && !project.value_layout(owner.as_ref()).is_some_and(|layout| layout.is_pod())
                {
                    return None;
                }
                let field_ty = def.field_type(field.as_ref())?;
                if matches!(field_ty, Type::FixedFieldArray(_)) {
                    return None;
                }
                let expected = Kind::of(field_ty)?;
                if !kind_compatible(kind(dst)?, expected) {
                    return None;
                }
                Some(dst)
            }
            Op::SetField {
                base,
                ref owner,
                ref field,
                input,
                ..
            } => {
                if read(base)? != Kind::Ref {
                    return None;
                }
                let def = project.structs.get(owner.as_ref())?;
                if !def.type_params.is_empty() {
                    return None;
                }
                if def.is_value
                    && !project.value_layout(owner.as_ref()).is_some_and(|layout| layout.is_pod())
                {
                    return None;
                }
                let field_ty = def.field_type(field.as_ref())?;
                if matches!(field_ty, Type::FixedFieldArray(_)) {
                    return None;
                }
                let expected = Kind::of(field_ty)?;
                if !kind_compatible(read(input)?, expected) {
                    return None;
                }
                None
            }
            Op::CallMethod {
                dst,
                ref key,
                ref args,
                ..
            } => {
                let target = project.functions.get(key.as_ref())?;
                if !is_class_method(target) {
                    return None;
                }
                let (params, returned) = self.target_signature(target)?;
                if params.len() != args.len() {
                    return None;
                }
                for (&reg, expected) in args.iter().zip(params.iter()) {
                    if !kind_compatible(read(reg)?, *expected) {
                        return None;
                    }
                }
                if !kind_compatible(kind(dst)?, returned) {
                    return None;
                }
                Some(dst)
            }
            Op::CallInterface {
                dst,
                ref key,
                ref args,
                ..
            } => {
                let (interface, method) = key.as_ref().rsplit_once("::")?;
                let target = project.interfaces.get(interface)?.method(method)?;
                let returned = Kind::of(&target.ret)?;
                if args.is_empty() || args.len() != target.params.len() + 1 {
                    return None;
                }
                if !kind_compatible(read(args[0])?, Kind::Ref) {
                    return None;
                }
                for (&reg, (_, ty)) in args[1..].iter().zip(target.params.iter()) {
                    if !kind_compatible(read(reg)?, Kind::of(ty)?) {
                        return None;
                    }
                }
                if !kind_compatible(kind(dst)?, returned) {
                    return None;
                }
                Some(dst)
            }
            Op::Builtin {
                dst,
                builtin,
                ref args,
                ..
            } => {
                let (params, returned) = builtin_signature(builtin)?;
                let variadic_log = (BUILTIN_LOG_TRACE..=BUILTIN_LOG_ERROR).contains(&builtin);
                let variadic_sys = builtin == BUILTIN_SYS_SYNC_CALL
                    || builtin == BUILTIN_SYS_OS_CALL
                    || builtin == BUILTIN_SYS_NATIVE_CALL
                    || (BUILTIN_OWNERSHIP_REF..=BUILTIN_HOST_CALL_F64).contains(&builtin);
                if variadic_log || variadic_sys {
                    let Some(first) = args.first() else { return None };
                    if !kind_compatible(read(*first)?, Kind::Str) {
                        return None;
                    }
                    let dst_ok = if builtin == BUILTIN_OWNERSHIP_REF {
                        matches!(kind(dst)?, Kind::Ref | Kind::Str | Kind::InlineSum)
                    } else if builtin == BUILTIN_MOCK_REF || builtin == BUILTIN_MOCK_I64 {
                        kind_compatible(kind(dst)?, returned)
                            || matches!(kind(dst)?, Kind::Void | Kind::Bool)
                    } else if builtin == BUILTIN_OWNERSHIP_I64
                        || builtin == BUILTIN_HOST_CALL_I64
                    {
                        kind_compatible(kind(dst)?, returned) || kind(dst)? == Kind::Bool
                    } else {
                        kind_compatible(kind(dst)?, returned)
                    };
                    if !dst_ok {
                        return None;
                    }
                    for reg in args.iter().skip(1) {
                        read(*reg)?;
                    }
                } else {
                    if args.len() != params.len() || !kind_compatible(kind(dst)?, returned) {
                        return None;
                    }
                    for (index, (&reg, expected)) in args.iter().zip(params).enumerate() {
                        let any_arg = match builtin {
                            BUILTIN_JSON_ORDER_SET | BUILTIN_JSON_ORDER_SET_BOOL => index == 2,
                            BUILTIN_JSON_ORDER_STRINGIFY
                            | BUILTIN_JSON_ORDER_AS_I64
                            | BUILTIN_JSON_ORDER_AS_F64
                            | BUILTIN_JSON_ORDER_AS_BOOL
                            | BUILTIN_JSON_ORDER_AS_STRING => index == 0,
                            _ => false,
                        };
                        let actual = read(reg)?;
                        let unsigned_display = matches!(
                            (builtin, actual, expected),
                            (
                                BUILTIN_U32_TO_STRING,
                                Kind::Integer(Integer::Unsigned(crate::types::UIntTy::U32)),
                                Kind::Integer(Integer::Signed(IntTy::I32))
                            ) | (
                                BUILTIN_U64_TO_STRING,
                                Kind::Integer(Integer::Unsigned(crate::types::UIntTy::U64)),
                                Kind::Integer(Integer::Signed(IntTy::I64))
                            )
                        );
                        if !any_arg && !kind_compatible(actual, expected) && !unsigned_display {
                            return None;
                        }
                    }
                }
                Some(dst)
            }
            Op::Copy(dst, src) => {
                if kind(dst)? != read(src)? {
                    return None;
                }
                Some(dst)
            }
            Op::CastInteger { dst, input } => {
                let from = read(input)?;
                let to = kind(dst)?;
                let integer_cast = from.integer().is_some() && to.integer().is_some();
                let numeric_float_cast = matches!(
                    (from, to),
                    (
                        Kind::Integer(
                            Integer::Signed(IntTy::I32 | IntTy::I64)
                                | Integer::Unsigned(
                                crate::types::UIntTy::U32 | crate::types::UIntTy::U64
                            )
                        ),
                        Kind::Float(crate::types::FloatTy::F64 | crate::types::FloatTy::F32)
                    ) | (
                        Kind::Float(crate::types::FloatTy::F64 | crate::types::FloatTy::F32),
                        Kind::Integer(
                            Integer::Signed(IntTy::I32 | IntTy::I64)
                                | Integer::Unsigned(
                                crate::types::UIntTy::U32 | crate::types::UIntTy::U64
                            )
                        )
                    )
                );
                if !(integer_cast || numeric_float_cast) {
                    return None;
                }
                Some(dst)
            }
            Op::Unary {
                dst,
                operator,
                input,
            } => {
                let input_kind = read(input)?;
                let expected = match (operator, input_kind) {
                    (UnOp::Neg, Kind::Integer(Integer::Signed(IntTy::I64))) => Kind::SIGNED64,
                    (
                        UnOp::Neg,
                        Kind::Float(crate::types::FloatTy::F64 | crate::types::FloatTy::F32),
                    ) => input_kind,
                    (UnOp::Not, Kind::Bool) => Kind::Bool,
                    _ => return None,
                };
                if kind(dst)? != expected {
                    return None;
                }
                Some(dst)
            }
            Op::Binary {
                dst,
                operator,
                left,
                right,
                width,
                ..
            } => {
                let input = read(left)?;
                if read(right)? != input {
                    return None;
                }
                let output = match (operator, input, width) {
                    (
                        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod,
                        Kind::Integer(kind),
                        Some(width),
                    ) if kind == width => input,
                    (
                        BinOp::Add
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::Div
                        | BinOp::Mod,
                        Kind::Float(crate::types::FloatTy::F64),
                        None,
                    ) => input,
                    (BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, Kind::Integer(_), None)
                    | (
                        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge,
                        Kind::Float(crate::types::FloatTy::F64 | crate::types::FloatTy::F32),
                        None,
                    )
                    | (BinOp::Eq | BinOp::Ne, _, None) => Kind::Bool,
                    _ => return None,
                };
                if kind(dst)? != output {
                    return None;
                }
                Some(dst)
            }
            Op::If {
                input,
                target: next,
                ..
            } => {
                if read(input)? != Kind::Bool {
                    return None;
                }
                target = Some(next);
                None
            }
            Op::Jump(next) => {
                fallthrough = false;
                target = Some(next);
                None
            }
            Op::RangeStart {
                cursor,
                limit,
                start,
                end,
            } => {
                let expected = kind(cursor)?;
                if !matches!(
                    expected,
                    Kind::Integer(Integer::Signed(IntTy::I32 | IntTy::I64))
                ) || kind(limit)? != expected
                    || read(start)? != expected
                    || read(end)? != expected
                {
                    return None;
                }
                range_writes = bit(cursor) | bit(limit);
                None
            }
            Op::RangeCheck {
                cursor,
                limit,
                exit,
                ..
            } => {
                let expected = read(cursor)?;
                if !matches!(
                    expected,
                    Kind::Integer(Integer::Signed(IntTy::I32 | IntTy::I64))
                ) || read(limit)? != expected
                {
                    return None;
                }
                target = Some(exit);
                None
            }
            Op::WhileHead { check, .. } => {
                let Op::WhileCheck { input, .. } = *self.ops.get(check)? else {
                    return None;
                };
                if kind(input)? != Kind::Bool {
                    return None;
                }
                // The check must receive a fresh result on every guard path,
                // not a Bool left over from before the header or last turn.
                kills = bit(input);
                None
            }
            Op::WhileCheck { header, input } => {
                let Op::WhileHead { exit, .. } = *self.ops.get(header)? else {
                    return None;
                };
                if read(input)? != Kind::Bool {
                    return None;
                }
                target = Some(exit);
                None
            }
            Op::LoopNext { header } => {
                match *self.ops.get(header)? {
                    Op::RangeCheck { cursor, .. } => {
                        let expected = read(cursor)?;
                        if !matches!(
                            expected,
                            Kind::Integer(Integer::Signed(IntTy::I32 | IntTy::I64))
                        ) {
                            return None;
                        }
                        range_writes = bit(cursor);
                    }
                    Op::WhileHead { .. } => {}
                    _ => return None,
                }
                target = Some(header);
                fallthrough = false;
                None
            }
            Op::Call {
                dst,
                module,
                ref name,
                ref args,
                ref source_file,
                ..
            } => {
                if let Some((caller, alias)) = source_file {
                    if !source_file_call_matches(project, *caller, module, alias, name) {
                        return None;
                    }
                }
                let function = project.functions.get(&format!("m{module}::{name}"))?;
                let (params, returned) = self.target_signature(function)?;
                if params.len() != args.len() || kind(dst)? != returned {
                    return None;
                }
                for (&reg, expected) in args.iter().zip(params) {
                    if !kind_compatible(read(reg)?, expected) {
                        return None;
                    }
                }
                Some(dst)
            }
            Op::Return(reg) => {
                if read(reg)? != self.result {
                    return None;
                }
                fallthrough = false;
                None
            }
            Op::ReturnVoid => {
                if self.result != Kind::Void {
                    return None;
                }
                fallthrough = false;
                None
            }
        };
        let writes = wrote.map_or(Mask::empty(), bit);
        if !(writes & hidden).is_empty() {
            return None;
        }
        Some(Step {
            reads: reads.get(),
            writes: writes | range_writes,
            kills,
            target,
            fallthrough,
        })
    }
}
