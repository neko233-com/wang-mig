//! Interpreter-side FFI binding.
//!
//! The native AOT path resolves exports through the runtime thunk; this module
//! gives the interpreter a narrower checked call surface. Library
//! loading goes through the cross-platform loader in `ffi_loader`
//! (Windows `LoadLibraryW`/`GetProcAddress`/`FreeLibrary`, Unix
//! `dlopen`/`dlsym`/`dlclose`). The host ABI is selected by the target Rust
//! target: Win64 on Windows x64, System V AMD64 on Linux x86_64, AAPCS64 on
//! ARM64; the slot model lives in `ffi_abi`.
//!
//! Library declarations accept signed and unsigned integer, floating-point
//! and ptr slots. Only a return may be void. Buffer/view arguments can bind
//! to a ptr parameter. Bare host callbacks have their own value contract.
//! A VM DLL import uses exact zero/one-argument integer and pointer slots,
//! with void permitted as a result. Windows x64 MSVC also supports both
//! floating widths at that same arity, and a fixed pair of numeric slots
//! (int32/uint32/int64/uint64/float32/float64) with a numeric result in that
//! same set or void. Native lowering has its own positional ABI adapter.
//! Neither changes the raw pointer API.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::checker::FnDef;
use crate::interp::RuntimeError;
use crate::source::Span;
use crate::types::Type;
use crate::value::Value;

use crate::ffi_loader;

mod signature;
mod vm_import;
pub(crate) use signature::{declaration_error, library_name_error, LIBRARY_NAME_CODE};

type R<T> = Result<T, RuntimeError>;

/// Module-policy capability token for the host boundary: an `extern` host
/// callback or a bound dynamic-library (DLL) import. A restricted policy must
/// list `Ffi` before a checked program may declare or call either form.
pub const FFI_CAPABILITY: &str = "Ffi";

/// Module-policy capability token for the raw native pointer surface: `Ptr.*`
/// allocation/dereference/call thunks and `Lib.Open`/`Lib.Sym`/`Lib.Close`
/// dynamic-symbol resolution. A restricted policy must list `NativePointer`
/// before a checked program may use either root.
pub const NATIVE_POINTER_CAPABILITY: &str = "NativePointer";

/// Map a builtin root namespace to its policy token. Raw pointer roots are
/// admitted under the dedicated native-pointer token instead of their root
/// spelling; every other root keeps its own module token.
pub fn root_capability(root: &str) -> &str {
    match root {
        "Ptr" | "Lib" => NATIVE_POINTER_CAPABILITY,
        other => other,
    }
}

fn err(module: usize, span: Span, message: impl Into<String>) -> RuntimeError {
    RuntimeError::new(module, span, message)
}

/// Maximum scalar arguments a single FFI call may carry.
///
/// This bounds packing storage, not the calling convention. The independent
/// floating-point cap below is also enforced; mixed-lane parity is separate.
pub const MAX_ARGS: usize = 14;
/// Maximum floating-point arguments; any ABI in this module exposes at most 8.
pub const MAX_FLOAT_ARGS: usize = 8;
/// Integer slots in the fixed thunks (14 covers Win32 calls such as
/// CreateWindowExW, which takes 12 parameters).
const INT_SLOTS: usize = MAX_ARGS;
/// Float slots in the fixed thunks.
const FLOAT_SLOTS: usize = MAX_FLOAT_ARGS;

struct ProcCache {
    procs: HashMap<String, usize>,
}

fn proc_cache() -> &'static Mutex<ProcCache> {
    static CACHE: OnceLock<Mutex<ProcCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(ProcCache { procs: HashMap::new() }))
}

/// Resolve a dynamic-library export to its raw machine address (used by
/// `ptr.resolve` and the extern thunk).
pub fn resolve_export(dll: &str, fn_name: &str) -> R<usize> {
    let key = format!("{}!{}", dll, fn_name);
    if let Some(addr) = proc_cache().lock().unwrap().procs.get(&key) {
        return Ok(*addr);
    }
    let handle = ffi_loader::open(dll)?;
    let addr = ffi_loader::sym(handle, dll, fn_name)?;
    proc_cache().lock().unwrap().procs.insert(key, addr);
    Ok(addr)
}

/// Recheck the imported signature before constructing a target-specific
/// adapter. This checks the declared binding, not availability of a symbol.
pub fn validate_dll_signature(f: &FnDef) -> Result<(), String> {
    if let Some(reason) = f.dll.as_deref().and_then(library_name_error) {
        return Err(reason.into());
    }
    signature::binding(f).map(|_| ())
}

/// Return the raw machine address an argument carries when it binds to a C
/// pointer. `Ptr` passes through; a `byte[]`/`memview` exposes the backing
/// buffer's address zero-copy (no clone), with the `MemView` offset applied.
pub fn value_ffi_ptr(v: &Value, module: usize, span: Span) -> R<u64> {
    match v {
        Value::Ptr(p) => Ok(*p),
        Value::Bytes(b) => Ok(b.borrow().as_ptr() as u64),
        Value::MemView(m) => Ok(m.data.borrow().as_ptr() as u64 + m.offset as u64),
        other => Err(err(module, span, format!("expected pointer/byte[], found `{}`", other.type_name()))),
    }
}

fn marshal_int(v: &Value, module: usize, span: Span) -> R<i64> {
    match v {
        Value::Int(i) => Ok(*i),
        Value::UInt(u) => Ok(*u as i64),
        Value::Ptr(p) => Ok(*p as i64),
        Value::Bytes(_) | Value::MemView(_) => Ok(value_ffi_ptr(v, module, span)? as i64),
        other => Err(err(module, span, format!("expected integer/ptr, found `{}`", other.type_name()))),
    }
}

fn marshal_float(v: &Value, module: usize, span: Span) -> R<f64> {
    match v {
        Value::Float(f) => Ok(*f),
        Value::Int(i) => Ok(*i as f64),
        Value::UInt(u) => Ok(*u as f64),
        other => Err(err(module, span, format!("expected float64, found `{}`", other.type_name()))),
    }
}

/// Call the bound dynamic-library export under the host ABI.
pub fn call_dll(f: &FnDef, args: &[Value], span: Span) -> R<Value> {
    let dll = f.dll.as_deref().ok_or_else(|| {
        err(f.module, span, format!("extern function `{}` has no library binding", f.name))
    })?;
    vm_import::call(f, dll, args, span)
}

/// Fixed thunks for the separate raw pointer API only. Typed library imports
/// must never enter these padded signatures.
type ThunkI64 = extern "system" fn(
    i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64,
    f64, f64, f64, f64, f64, f64, f64, f64,
) -> i64;
type ThunkF64 = extern "system" fn(
    i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64,
    f64, f64, f64, f64, f64, f64, f64, f64,
) -> f64;

unsafe fn invoke_thunk_i64(addr: usize, i: &[i64; INT_SLOTS], f: &[f64; FLOAT_SLOTS]) -> i64 {
    let fp: ThunkI64 = std::mem::transmute(addr);
    fp(
        i[0], i[1], i[2], i[3], i[4], i[5], i[6], i[7], i[8], i[9], i[10], i[11], i[12], i[13],
        f[0], f[1], f[2], f[3], f[4], f[5], f[6], f[7],
    )
}

unsafe fn invoke_thunk_f64(addr: usize, i: &[i64; INT_SLOTS], f: &[f64; FLOAT_SLOTS]) -> f64 {
    let fp: ThunkF64 = std::mem::transmute(addr);
    fp(
        i[0], i[1], i[2], i[3], i[4], i[5], i[6], i[7], i[8], i[9], i[10], i[11], i[12], i[13],
        f[0], f[1], f[2], f[3], f[4], f[5], f[6], f[7],
    )
}

/// Return convention for a raw function-pointer call.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RawRet {
    I32,
    I64,
    F64,
    Ptr,
    Void,
}

/// Invoke a raw function pointer (`ptr.call_*`) under the host ABI.
///
/// `args` are the C-side arguments (the fn pointer itself is `addr`). A null
/// `addr` is rejected before any call. This is not the VM DLL adapter.
pub fn call_raw(addr: usize, args: &[Value], ret: RawRet, module: usize, span: Span) -> R<Value> {
    if addr == 0 {
        return Err(err(module, span, "ptr.call: null function pointer"));
    }
    if args.len() > MAX_ARGS {
        return Err(err(
            module,
            span,
            format!("ptr.call: more than {} arguments (unsupported)", MAX_ARGS),
        ));
    }
    let mut ints: Vec<i64> = Vec::with_capacity(args.len());
    let mut floats: Vec<f64> = Vec::with_capacity(args.len());
    for v in args {
        match v {
            Value::Float(_) => floats.push(marshal_float(v, module, span)?),
            _ => ints.push(marshal_int(v, module, span)?),
        }
    }
    if floats.len() > MAX_FLOAT_ARGS {
        return Err(err(
            module,
            span,
            format!("ptr.call: more than {} floating-point arguments (unsupported)", MAX_FLOAT_ARGS),
        ));
    }
    unsafe { call_raw_foreign(addr, &ints, &floats, ret, module, span) }
}

unsafe fn call_raw_foreign(
    addr: usize,
    ints: &[i64],
    floats: &[f64],
    ret: RawRet,
    _module: usize,
    _span: Span,
) -> R<Value> {
    let mut i = [0i64; INT_SLOTS];
    let mut f = [0f64; FLOAT_SLOTS];
    for (k, v) in ints.iter().enumerate() {
        i[k] = *v;
    }
    for (k, v) in floats.iter().enumerate() {
        f[k] = *v;
    }

    if ret == RawRet::F64 {
        return Ok(Value::Float(invoke_thunk_f64(addr, &i, &f)));
    }
    let raw = invoke_thunk_i64(addr, &i, &f);
    match ret {
        RawRet::Void => Ok(Value::Void),
        RawRet::I32 => Ok(Value::Int(raw as i32 as i64)),
        RawRet::I64 => Ok(Value::Int(raw)),
        RawRet::Ptr => Ok(Value::ptr(raw as u64)),
        RawRet::F64 => Ok(Value::Float(raw as f64)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "system" fn sum14(
        a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64,
        h: i64, i: i64, j: i64, k: i64, l: i64, m: i64, n: i64,
    ) -> i64 {
        a + b + c + d + e + f + g + h + i + j + k + l + m + n
    }

    #[test]
    fn raw_call_forwards_fourteen_integer_arguments() {
        let args: Vec<Value> = (1i64..=14).map(Value::Int).collect();
        let got = call_raw(sum14 as *const () as usize, &args, RawRet::I64, 0, Span::default())
            .expect("14 integer arguments must be supported");
        match got {
            Value::Int(v) => assert_eq!(v, 105),
            other => panic!("expected Int(105), got {:?}", other),
        }
    }
}
