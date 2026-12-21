//! `#[no_mangle]` C ABI entry points. Thin wrappers over [`WangEngine`];
//! all real logic lives in the safe Rust layer so panics stay contained.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::marker::PhantomData;
use std::ptr::NonNull;
use std::rc::Rc;
use std::ffi::{c_char, c_void};

use wang_core::driver::EmbedPackageCeiling;
use wang_core::value::Value;

use crate::abi::{
    sized_input_fits, WangConfig, WangErrorCb, WangHostFn, WangStatus, WangValue,
    WangValueHandle, WangValueKind, WANG_EMBED_ABI_VERSION,
};
use crate::engine::{EmbedPolicy, WangEngine};
use crate::host::EmbedHost;

/// Read a pointer + length string. Length 0 means NUL-terminated.
///
/// # Safety
/// A non-null pointer must be readable for the accepted byte length, or
/// through the terminating NUL when len is zero.
unsafe fn read_str<'a>(ptr: *const c_char, len: usize) -> Result<&'a str, WangStatus> {
    if ptr.is_null() {
        return Ok("");
    }
    let bytes = if len == 0 {
        std::ffi::CStr::from_ptr(ptr).to_bytes()
    } else {
        if !sized_input_fits::<u8>(ptr as usize, len) {
            return Err(WangStatus::Invalid);
        }
        std::slice::from_raw_parts(ptr.cast::<u8>(), len)
    };
    std::str::from_utf8(bytes).map_err(|_| WangStatus::Invalid)
}

std::thread_local! {
    // Address identity only. Keep no engine reference or registry borrow
    // across an external callback, including any diagnostic callback.
    static ACTIVE_ENGINES: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

struct EngineFrame {
    raw: NonNull<WangEngine>,
    _owner_thread: PhantomData<Rc<()>>,
}

impl EngineFrame {
    fn enter(raw: *const WangEngine) -> Result<Self, WangStatus> {
        let raw = NonNull::new(raw.cast_mut()).ok_or(WangStatus::Null)?;
        let address = raw.as_ptr() as usize;
        ACTIVE_ENGINES
            .try_with(|frames| {
                let mut frames = frames.try_borrow_mut().map_err(|_| WangStatus::Blocking)?;
                if frames.contains(&address) {
                    return Err(WangStatus::Blocking);
                }
                frames.try_reserve(1).map_err(|_| WangStatus::Invalid)?;
                frames.push(address);
                Ok(())
            })
            .map_err(|_| WangStatus::Blocking)??;
        Ok(Self { raw, _owner_thread: PhantomData })
    }

    // Acquire both address leases before inspecting the caller's memory.
    // On a refused writer the reader lease is dropped without a borrow.
    fn pair(reader: *mut WangEngine, writer: *const WangEngine)
        -> Result<(Self, Option<Self>), WangStatus>
    {
        if reader.is_null() || writer.is_null() {
            return Err(WangStatus::Null);
        }
        let first = Self::enter(reader)?;
        let second = if std::ptr::eq(reader, writer) { None } else { Some(Self::enter(writer)?) };
        Ok((first, second))
    }

    /// Caller guarantees the engine is live and owned by this thread.
    unsafe fn borrow(&self) -> &WangEngine {
        unsafe { self.raw.as_ref() }
    }

    /// Caller guarantees the engine is live and exclusively owned here.
    unsafe fn borrow_mut(&mut self) -> &mut WangEngine {
        unsafe { self.raw.as_mut() }
    }
}

impl Drop for EngineFrame {
    fn drop(&mut self) {
        let address = self.raw.as_ptr() as usize;
        // Even shutdown releases only the address, without touching a
        // possibly already-destroyed WangEngine allocation.
        let _ = ACTIVE_ENGINES.try_with(|frames| {
            if let Ok(mut frames) = frames.try_borrow_mut() {
                if let Some(index) = frames.iter().position(|&held| held == address) {
                    frames.swap_remove(index);
                }
            }
        });
    }
}

/// Current ABI revision probe.
#[no_mangle]
pub extern "C" fn wang_embed_abi_version() -> u32 {
    WANG_EMBED_ABI_VERSION
}

/// Admit a C host before inspecting any ABI-dependent storage. Unrelated to
/// the archive ABI and record wire format.
///
/// # Safety
/// Supply a valid, initialized config and its referenced data, and a separate
/// aligned, writable engine-pointer slot. Success transfers one engine to the
/// caller; release it once with `wang_embed_shutdown`. No error changes `*out`.
#[no_mangle]
pub unsafe extern "C" fn wang_embed_init_checked(
    expected_abi: u32,
    config_size: usize,
    value_size: usize,
    error_size: usize,
    cfg: *const WangConfig,
    out: *mut *mut WangEngine,
) -> i32 {
    if expected_abi != WANG_EMBED_ABI_VERSION
        || config_size != std::mem::size_of::<WangConfig>()
        || value_size != std::mem::size_of::<WangValue>()
        || error_size != std::mem::size_of::<crate::abi::WangError>()
    {
        return WangStatus::AbiMismatch.as_i32();
    }
    if cfg.is_null() || out.is_null() {
        return WangStatus::Null.as_i32();
    }
    // ABI and null preflight precede reading the initialized caller config.
    let config = unsafe { &*cfg };
    let (policy, packages) = match unsafe { checked_config(config) } {
        Ok(value) => value,
        Err(status) => return status.as_i32(),
    };
    let host = EmbedHost::from_policy(&policy);
    let engine = Box::into_raw(WangEngine::new_configured(
        host,
        config.error_cb,
        config.error_user,
        packages,
    ));
    // SAFETY: the caller owns this separate output slot.
    unsafe { *out = engine };
    WangStatus::Ok.as_i32()
}

/// Read a NUL-terminated name list from a caller-supplied array. The caller
/// still supplies a valid initialized array and C strings as required by the
/// config; this rejects bad configuration, it does not probe pointers.
unsafe fn read_name_list(
    entries: *const *const c_char,
    count: usize,
    max: usize,
) -> Result<Vec<String>, WangStatus> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if entries.is_null() || count > max {
        return Err(WangStatus::Invalid);
    }
    let mut names = BTreeSet::new();
    for index in 0..count {
        let entry = unsafe { *entries.add(index) };
        if entry.is_null() {
            return Err(WangStatus::Invalid);
        }
        let name = unsafe { read_str(entry, 0) }?;
        if name.is_empty() {
            return Err(WangStatus::Invalid);
        }
        names.insert(name.to_owned());
    }
    Ok(names.into_iter().collect())
}

/// Parse and validate a config into a host policy plus optional module
/// ceiling. An invalid policy (null entry, non-UTF-8 name, unknown ceiling
/// package, oversized list) returns [`WangStatus::Invalid`] before any engine
/// is constructed.
unsafe fn checked_config(
    config: &WangConfig,
) -> Result<(EmbedPolicy, Option<EmbedPackageCeiling>), WangStatus> {
    let modules = read_name_list(config.allowed_modules, config.allowed_count, 1024)?;
    let paths = read_name_list(config.allowed_paths, config.allowed_path_count, 1024)?;
    let ceiling = if modules.is_empty() {
        None
    } else {
        EmbedPackageCeiling::embedded_only(modules.into_iter().collect())
            .map(Some)
            .ok_or(WangStatus::Invalid)?
    };
    let root = read_str(config.sandbox_root, config.sandbox_root_len)?;
    let policy = EmbedPolicy {
        single_thread: config.single_thread != 0,
        allow_ffi: config.allow_ffi == 1,
        allow_native_pointer: config.allow_native_pointer == 1,
        sandbox_root: (!root.is_empty()).then(|| root.to_owned()),
        allowed_paths: paths,
    };
    Ok((policy, ceiling))
}


/// Rust-only convenience constructor for tests and in-process hosts. This is
/// not a C ABI entry point: the checked entry above is the only negotiated
/// surface. A null config returns null.
pub fn wang_embed_init(cfg: *const WangConfig) -> *mut WangEngine {
    if cfg.is_null() {
        return std::ptr::null_mut();
    }
    // Safety: caller promises `cfg` points to a valid initialized config.
    let config = unsafe { &*cfg };
    let (policy, packages) = match unsafe { checked_config(config) } {
        Ok(value) => value,
        Err(_) => return std::ptr::null_mut(),
    };
    let host = EmbedHost::from_policy(&policy);
    Box::into_raw(WangEngine::new_configured(
        host,
        config.error_cb,
        config.error_user,
        packages,
    ))
}

/// Destroy an engine and release every interpreter-owned resource. A new
/// engine may be initialized afterwards; no globals or hot vars survive.
#[no_mangle]
pub extern "C" fn wang_embed_shutdown(engine: *mut WangEngine) {
    if let Ok(frame) = EngineFrame::enter(engine) {
        // The caller owns this live allocation. The address remains leased
        // throughout destruction; reentrant shutdown is a void no-op.
        drop(unsafe { Box::from_raw(frame.raw.as_ptr()) });
    }
}

/// Compile and run an in-memory source string. `out` receives `main`'s value.
#[no_mangle]
pub extern "C" fn wang_embed_eval(
    engine: *mut WangEngine,
    src: *const c_char,
    src_len: usize,
    out: *mut WangValue,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    // Safety: `src` valid for `src_len` bytes.
    let source = match unsafe { read_str(src, src_len) } {
        Ok(source) => source,
        Err(status) => return status.as_i32(),
    };
    engine.eval(source, out).as_i32()
}

/// Borrow only a representable, nonempty archive region; normalize an empty
/// input without constructing a slice from the host's pointer.
///
/// # Safety
/// For an accepted positive length, the caller guarantees a readable region
/// in one allocation, valid for the lifetime of this synchronous call.
unsafe fn archive_bytes<'a>(buf: *const u8, len: usize) -> Result<&'a [u8], WangStatus> {
    if len == 0 {
        return Ok(&[]);
    }
    if buf.is_null() {
        return Err(WangStatus::Null);
    }
    if !sized_input_fits::<u8>(buf as usize, len) {
        return Err(WangStatus::Invalid);
    }
    Ok(unsafe { std::slice::from_raw_parts(buf, len) })
}

/// Load a `.wanglib` byte image as the initial program.
#[no_mangle]
pub extern "C" fn wang_embed_load_bytecode(
    engine: *mut WangEngine,
    buf: *const u8,
    len: usize,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    let bytes = match unsafe { archive_bytes(buf, len) } {
        Ok(bytes) => bytes,
        Err(status) => return status.as_i32(),
    };
    engine.load_archive(bytes).as_i32()
}

/// Read an argument vector after rejecting layouts that cannot form a slice.
///
/// # Safety
/// An accepted nonempty vector must be readable in one allocation for the
/// synchronous call.
unsafe fn call_args<'a>(args: *const WangValue, argc: usize) -> Result<&'a [WangValue], WangStatus> {
    if argc == 0 {
        return Ok(&[]);
    }
    if args.is_null() || !sized_input_fits::<WangValue>(args as usize, argc) {
        return Err(WangStatus::Invalid);
    }
    Ok(unsafe { std::slice::from_raw_parts(args, argc) })
}

/// Call a module-level function. `module` may be null / empty for the entry
/// module. `args` may be null when `argc == 0`.
#[no_mangle]
pub extern "C" fn wang_embed_call(
    engine: *mut WangEngine,
    module: *const c_char,
    module_len: usize,
    func: *const c_char,
    func_len: usize,
    args: *const WangValue,
    argc: usize,
    out: *mut WangValue,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    // Safety: string pointers valid for their lengths.
    let module = match unsafe { read_str(module, module_len) } {
        Ok(module) => module,
        Err(status) => return status.as_i32(),
    };
    let func = match unsafe { read_str(func, func_len) } {
        Ok(func) => func,
        Err(status) => return status.as_i32(),
    };
    let argv = match unsafe { call_args(args, argc) } {
        Ok(argv) => argv,
        Err(status) => return status.as_i32(),
    };
    let module_opt = if module.is_empty() { None } else { Some(module) };
    engine.call(module_opt, func, argv, out).as_i32()
}

/// Bind a native callback to an exact extern function name. A null callback
/// removes the binding and forgets its user pointer; the new user is ignored.
#[no_mangle]
pub extern "C" fn wang_embed_register_host_fn(
    engine: *mut WangEngine,
    name: *const c_char,
    name_len: usize,
    callback: WangHostFn,
    user: *mut c_void,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    // Safety: `name` valid for `name_len` bytes.
    let name = match unsafe { read_str(name, name_len) } {
        Ok(name) => name,
        Err(status) => return status.as_i32(),
    };
    if name.is_empty() {
        return WangStatus::Invalid.as_i32();
    }
    engine.register_host_fn(name, callback, user).as_i32()
}

/// Hot-swap a `.wanglib` image. Failure keeps the previous program serving.
#[no_mangle]
pub extern "C" fn wang_embed_hot_reload(
    engine: *mut WangEngine,
    buf: *const u8,
    len: usize,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    let bytes = match unsafe { archive_bytes(buf, len) } {
        Ok(bytes) => bytes,
        Err(status) => return status.as_i32(),
    };
    engine.hot_reload(bytes).as_i32()
}

/// Replace the diagnostic callback.
#[no_mangle]
pub extern "C" fn wang_embed_set_error_cb(
    engine: *mut WangEngine,
    cb: WangErrorCb,
    user: *mut c_void,
) {
    if let Ok(mut frame) = EngineFrame::enter(engine) {
        unsafe { frame.borrow_mut() }.set_error_cb(cb, user);
    }
}

// ---- Portable host records -----------------------------------------------

/// Read an explicitly sized UTF-8 identifier; zero length never reads a C string.
unsafe fn record_name<'a>(ptr: *const c_char, len: usize) -> Result<&'a str, WangStatus> {
    if len == 0 {
        return Ok("");
    }
    if ptr.is_null() {
        return Err(WangStatus::Null);
    }
    if len > 4096 {
        return Err(WangStatus::Invalid);
    }
    std::str::from_utf8(std::slice::from_raw_parts(ptr.cast::<u8>(), len))
        .map_err(|_| WangStatus::Invalid)
}

/// Compare checked record declarations only. The two live engines may be
/// the same. A declaration error is reported on the reader, not the writer.
#[no_mangle]
pub extern "C" fn wang_embed_record_preflight(
    writer: *const WangEngine,
    reader: *mut WangEngine,
    schema: *const c_char,
    schema_len: usize,
) -> i32 {
    let (mut reader, writer) = match EngineFrame::pair(reader, writer) {
        Ok(pair) => pair,
        Err(status) => return status.as_i32(),
    };
    let verdict = {
        let schema = match unsafe { record_name(schema, schema_len) } {
            Ok(schema) => schema,
            Err(status) => return status.as_i32(),
        };
        let target = unsafe { reader.borrow() };
        let source = match &writer {
            Some(frame) => unsafe { frame.borrow() },
            None => target,
        };
        target.preflight_record(source, schema)
    };
    match verdict {
        Ok(()) => WangStatus::Ok.as_i32(),
        // Shared borrows ended; both address leases remain through reporting.
        Err(message) => unsafe { reader.borrow_mut() }.invalid_record(message).as_i32(),
    }
}

/// Export the record for a marked typed global. Zero-capacity null output
/// queries the size. A short output buffer receives no payload bytes.
#[no_mangle]
pub extern "C" fn wang_embed_record_export(
    engine: *mut WangEngine,
    module: *const c_char,
    module_len: usize,
    global: *const c_char,
    global_len: usize,
    output: *mut u8,
    capacity: usize,
    needed: *mut usize,
) -> i32 {
    if needed.is_null() || (output.is_null() && capacity != 0) {
        return WangStatus::Null.as_i32();
    }
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    let (module, global) = match unsafe { record_name(module, module_len).and_then(|m| record_name(global, global_len).map(|g| (m, g))) } {
        Ok(names) => names,
        Err(status) => return status.as_i32(),
    };
    let bytes = match engine.export_record(module, global) {
        Ok(bytes) => bytes,
        Err(status) => return status.as_i32(),
    };
    // Caller supplies non-overlapping output storage and written-size slot.
    unsafe { publish_record(&bytes, output, capacity, needed) }
}

/// Copy the finished, locally owned bytes, never a partially encoded record.
///
/// # Safety
/// The caller provides a writable size slot disjoint from the writable
/// output region, or null output and a zero capacity for a size query.
unsafe fn publish_record(
    bytes: &[u8],
    output: *mut u8,
    capacity: usize,
    needed: *mut usize,
) -> i32 {
    unsafe { *needed = bytes.len() };
    if output.is_null() {
        return WangStatus::Ok.as_i32();
    }
    if capacity < bytes.len() {
        return WangStatus::Invalid.as_i32();
    }
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
    WangStatus::Ok.as_i32()
}

// These are only overlap checks on caller-supplied regions, not validation
// of arbitrary pointers. Reject arithmetic overflow before writing anything.
fn record_regions_overlap((a, n): (usize, usize), (b, m): (usize, usize)) -> bool {
    if n == 0 || m == 0 {
        return false;
    }
    match (a.checked_add(n), b.checked_add(m)) {
        (Some(end_a), Some(end_b)) => a < end_b && b < end_a,
        _ => true,
    }
}

/// Migrate an exact WNGR1 record using an explicit complete reader seed.
///
/// # Safety
/// Engines must be live, idle and exclusively held for the entire call.
/// Inputs must be valid readable ranges; output and the aligned size slot
/// must be writable and disjoint from each other, all inputs and engines.
/// A null output with zero capacity requests the size. No callback may
/// reenter either engine.
#[no_mangle]
pub unsafe extern "C" fn wang_embed_record_migrate(
    writer: *const WangEngine,
    reader: *mut WangEngine,
    schema: *const c_char,
    schema_len: usize,
    input: *const u8,
    len: usize,
    seed: *const u8,
    seed_len: usize,
    output: *mut u8,
    capacity: usize,
    needed: *mut usize,
) -> i32 {
    if writer.is_null()
        || reader.is_null()
        || schema.is_null()
        || input.is_null()
        || seed.is_null()
        || needed.is_null()
        || (output.is_null() && capacity != 0)
    {
        return WangStatus::Null.as_i32();
    }
    let limit = wang_core::record::MAX_RECORD_BYTES;
    if std::ptr::eq(writer, reader)
        || !(1..=limit).contains(&len)
        || !(1..=limit).contains(&seed_len)
        || schema_len == 0
    {
        return WangStatus::Invalid.as_i32();
    }
    let out = (output as usize, capacity);
    let size = (needed as usize, std::mem::size_of::<usize>());
    let inputs = [
        (schema as usize, schema_len),
        (input as usize, len),
        (seed as usize, seed_len),
    ];
    if record_regions_overlap(out, size)
        || inputs.iter().any(|&range| {
            record_regions_overlap(range, out) || record_regions_overlap(range, size)
        })
    {
        return WangStatus::Invalid.as_i32();
    }

    let (mut reader, writer) = match EngineFrame::pair(reader, writer) {
        Ok((reader, Some(writer))) => (reader, writer),
        Ok((_, None)) => return WangStatus::Invalid.as_i32(),
        Err(status) => return status.as_i32(),
    };
    let result = {
        let id = match unsafe { record_name(schema, schema_len) } {
            Ok(id) => id,
            Err(status) => return status.as_i32(),
        };
        // Only shared reads while input slices or engine borrows exist.
        let saved = unsafe { std::slice::from_raw_parts(input, len) };
        let supplied = unsafe { std::slice::from_raw_parts(seed, seed_len) };
        unsafe { reader.borrow().migrate_record(writer.borrow(), id, saved, supplied) }
    };
    // Both outcomes are owned. No input or engine reference crosses this point;
    // keep both address leases during any reader diagnostic callback.
    match result {
        Ok(bytes) => unsafe { publish_record(&bytes, output, capacity, needed) },
        Err(message) => unsafe { reader.borrow_mut() }.invalid_record(message).as_i32(),
    }
}

/// Decode into a detached typed instance and register it only on success.
#[no_mangle]
pub extern "C" fn wang_embed_record_import(
    engine: *mut WangEngine,
    schema: *const c_char,
    schema_len: usize,
    input: *const u8,
    len: usize,
    out: *mut u64,
) -> i32 {
    if input.is_null() || out.is_null() {
        return WangStatus::Null.as_i32();
    }
    if len == 0 || len > wang_core::record::MAX_RECORD_BYTES {
        return WangStatus::Invalid.as_i32();
    }
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    let schema = match unsafe { record_name(schema, schema_len) } {
        Ok(schema) => schema,
        Err(status) => return status.as_i32(),
    };
    let bytes = unsafe { std::slice::from_raw_parts(input, len) };
    match engine.import_record(schema, bytes) {
        Ok(handle) => {
            unsafe { *out = handle };
            WangStatus::Ok.as_i32()
        }
        Err(status) => status.as_i32(),
    }
}

// ---------------------------------------------------------------------------
// Cross-boundary container / class-instance values.
//
// Handles are engine-local. The host must release every handle it takes; the
// engine also drops every entry on shutdown. Stale / released handles return
// `WANG_ERR_STALE_HANDLE` deterministically.

/// Read an ABI argument: either a scalar or a registry handle.
unsafe fn resolve_arg(
    engine: &WangEngine,
    destination: WangValueHandle,
    arg: &WangValue,
) -> Result<wang_core::value::Value, WangStatus> {
    if arg.kind == crate::abi::WangValueKind::Handle as i32 {
        engine.value_copy_for(arg.u, destination)
    } else {
        crate::values::abi_to_value(arg)
    }
}

/// Create an empty `List` owned by the engine.
#[no_mangle]
pub extern "C" fn wang_embed_value_new_list(
    engine: *mut WangEngine,
    out: *mut u64,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    if out.is_null() {
        return WangStatus::Null.as_i32();
    }
    register_value_out(engine, wang_core::value::Value::list(Vec::new()), out)
}

/// Create an empty `Map` owned by the engine.
#[no_mangle]
pub extern "C" fn wang_embed_value_new_map(
    engine: *mut WangEngine,
    out: *mut u64,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    if out.is_null() {
        return WangStatus::Null.as_i32();
    }
    register_value_out(engine, wang_core::value::Value::map(Vec::new()), out)
}

/// Create an empty class instance. `class_name` may be empty.
#[no_mangle]
pub extern "C" fn wang_embed_value_new_obj(
    engine: *mut WangEngine,
    class_name: *const c_char,
    class_name_len: usize,
    out: *mut u64,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    if out.is_null() {
        return WangStatus::Null.as_i32();
    }
    let name = match unsafe { read_str(class_name, class_name_len) } {
        Ok(name) => name,
        Err(status) => return status.as_i32(),
    };
    register_value_out(engine, crate::values_abi::new_obj(name), out)
}

fn register_value_out(engine: &mut WangEngine, value: wang_core::value::Value, out: *mut u64) -> i32 {
    write_handle_out(engine.value_register(value), out)
}

fn write_handle_out(handle: Result<WangValueHandle, WangStatus>, out: *mut u64) -> i32 {
    match handle {
        Ok(handle) => {
            // Callers have checked `out` is not null and the host owns the slot.
            unsafe { *out = handle };
            WangStatus::Ok.as_i32()
        }
        Err(status) => status.as_i32(),
    }
}

/// Kind of the referenced value (`WangValueKind`). Stale handles report void.
#[no_mangle]
pub extern "C" fn wang_embed_value_kind(
    engine: *mut WangEngine,
    handle: u64,
) -> i32 {
    let frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(_) => return WangValueKind::Void as i32,
    };
    let engine = unsafe { frame.borrow() };
    match engine.value_get(handle) {
        Ok(value) => {
            let mut scratch = String::new();
            crate::values::value_to_abi(value, &mut scratch).kind
        }
        Err(_) => WangValueKind::Void as i32,
    }
}

/// Number of elements / pairs / fields in the referenced container.
#[no_mangle]
pub extern "C" fn wang_embed_value_len(
    engine: *mut WangEngine,
    handle: u64,
    out_len: *mut usize,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    if out_len.is_null() {
        return WangStatus::Null.as_i32();
    }
    match engine.value_len(handle) {
        Ok(len) => {
            unsafe { *out_len = len };
            WangStatus::Ok.as_i32()
        }
        Err(status) => status.as_i32(),
    }
}

/// Read a sequence element by ordinal.
#[no_mangle]
pub extern "C" fn wang_embed_value_get_index(
    engine: *mut WangEngine,
    handle: u64,
    index: usize,
    out: *mut WangValue,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    if out.is_null() {
        return WangStatus::Null.as_i32();
    }
    let value = match engine.value_get(handle) {
        Ok(value) => value,
        Err(status) => return status.as_i32(),
    };
    match crate::values_abi::value_get_index(value, index) {
        Ok(item) => write_value_out(engine, out, &item).as_i32(),
        Err(status) => status.as_i32(),
    }
}

/// Read a map pair or class field by name.
#[no_mangle]
pub extern "C" fn wang_embed_value_get_key(
    engine: *mut WangEngine,
    handle: u64,
    key: *const c_char,
    key_len: usize,
    out: *mut WangValue,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    if out.is_null() {
        return WangStatus::Null.as_i32();
    }
    let key = match unsafe { read_str(key, key_len) } {
        Ok(key) => key,
        Err(status) => return status.as_i32(),
    };
    let value = match engine.value_get(handle) {
        Ok(value) => value,
        Err(status) => return status.as_i32(),
    };
    match crate::values_abi::value_get_key(value, key) {
        Ok(item) => write_value_out(engine, out, &item).as_i32(),
        Err(status) => status.as_i32(),
    }
}

// A getter reports the opaque boundary kind only. Explicit retention is
// separate so an existing getter or iterator never incurs a release duty.
fn retain_child(
    engine: &mut WangEngine,
    parent: WangValueHandle,
    out: *mut WangValueHandle,
    select: impl FnOnce(&Value) -> Result<Value, WangStatus>,
) -> i32 {
    if out.is_null() {
        return WangStatus::Null.as_i32();
    }
    // Projection clones the selected reference and drops the parent's
    // borrow before registration. The new entry follows the cell, not the
    // slot. Do not infer eligibility from the ABI kind (e.g. JSON is Obj).
    let child = match engine.value_get(parent).and_then(select) {
        Ok(child) => child,
        Err(status) => return status.as_i32(),
    };
    match child {
        Value::Array(_)
        | Value::List(_)
        | Value::Map(_)
        | Value::Set(_)
        | Value::Queue(_)
        | Value::Obj(_) => write_handle_out(engine.value_register_child(parent, child), out),
        _ => WangStatus::UnsupportedValue.as_i32(),
    }
}

/// Acquire a separately releasable reference to an indexed child.
///
/// # Safety
/// Use a live, exclusively held engine. A non-null output must be aligned,
/// writable for one token and disjoint from the engine and its storage.
#[no_mangle]
pub unsafe extern "C" fn wang_embed_value_retain_index(
    engine: *mut WangEngine,
    parent: WangValueHandle,
    index: usize,
    out: *mut WangValueHandle,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    retain_child(engine, parent, out, |value| {
        crate::values_abi::value_get_index(value, index)
    })
}

/// Acquire a separately releasable reference to a map value or class field.
///
/// # Safety
/// The engine and output requirements of [`wang_embed_value_retain_index`]
/// apply. A non-null key must be readable for key_len bytes, or through the
/// NUL terminator when key_len is zero, and disjoint from engine and output.
#[no_mangle]
pub unsafe extern "C" fn wang_embed_value_retain_key(
    engine: *mut WangEngine,
    parent: WangValueHandle,
    key: *const c_char,
    key_len: usize,
    out: *mut WangValueHandle,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    if key.is_null() && key_len != 0 {
        return WangStatus::Null.as_i32();
    }
    retain_child(engine, parent, out, |value| {
        // Same lookup convention as get_key: NULL + 0 selects ""; a
        // non-null key + 0 is a C string, not necessarily the empty key.
        let name = unsafe { read_str(key, key_len) }?;
        crate::values_abi::value_get_key(value, name)
    })
}

/// Write a sequence element by ordinal.
#[no_mangle]
pub extern "C" fn wang_embed_value_set_index(
    engine: *mut WangEngine,
    handle: u64,
    index: usize,
    item: *const WangValue,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    if item.is_null() {
        return WangStatus::Null.as_i32();
    }
    let item = match unsafe { resolve_arg(engine, handle, &*item) } {
        Ok(item) => item,
        Err(status) => return status.as_i32(),
    };
    let target = match engine.value_get_mut(handle) {
        Ok(target) => target,
        Err(status) => return status.as_i32(),
    };
    crate::values_abi::value_set_index(target, index, item)
        .map_or_else(|s| s.as_i32(), |_| WangStatus::Ok.as_i32())
}

/// Insert/replace a map pair or class field.
#[no_mangle]
pub extern "C" fn wang_embed_value_set_key(
    engine: *mut WangEngine,
    handle: u64,
    key: *const c_char,
    key_len: usize,
    item: *const WangValue,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    if item.is_null() {
        return WangStatus::Null.as_i32();
    }
    let key = match unsafe { read_str(key, key_len) } {
        Ok(key) => key,
        Err(status) => return status.as_i32(),
    };
    let arg = unsafe { &*item };
    let item = match unsafe { resolve_arg(engine, handle, arg) } {
        Ok(item) => item,
        Err(status) => return status.as_i32(),
    };
    engine.value_set_key(handle, key, arg, item)
        .map_or_else(|s| s.as_i32(), |_| WangStatus::Ok.as_i32())
}

/// Append to a sequence.
#[no_mangle]
pub extern "C" fn wang_embed_value_push(
    engine: *mut WangEngine,
    handle: u64,
    item: *const WangValue,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    if item.is_null() {
        return WangStatus::Null.as_i32();
    }
    let item = match unsafe { resolve_arg(engine, handle, &*item) } {
        Ok(item) => item,
        Err(status) => return status.as_i32(),
    };
    let target = match engine.value_get_mut(handle) {
        Ok(target) => target,
        Err(status) => return status.as_i32(),
    };
    crate::values_abi::value_push(target, item)
        .map_or_else(|s| s.as_i32(), |_| WangStatus::Ok.as_i32())
}

/// Iterate a container. `cursor` starts at 0 and is advanced by one per hit.
/// Returns `WANG_ERR_INVALID` past the end; otherwise `out_key` / `out_val`
/// receive the entry (key ordinal string for sequences, stored pair for
/// maps / objects).
#[no_mangle]
pub extern "C" fn wang_embed_value_next(
    engine: *mut WangEngine,
    handle: u64,
    cursor: *mut usize,
    out_key: *mut WangValue,
    out_val: *mut WangValue,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    if cursor.is_null() || out_key.is_null() || out_val.is_null() {
        return WangStatus::Null.as_i32();
    }
    let current = unsafe { *cursor };
    let value = match engine.value_get(handle) {
        Ok(value) => value,
        Err(status) => return status.as_i32(),
    };
    let Some((key, item)) = crate::values_abi::value_next(value, current) else {
        return WangStatus::Invalid.as_i32();
    };
    if crate::values::runtime_resource(&key) || crate::values::runtime_resource(&item) {
        return WangStatus::UnsupportedValue.as_i32();
    }
    let (key, item) = engine.iteration_pair(&key, &item);
    // SAFETY: the caller supplies writable slots. Both returned strings
    // are now backed by independent engine storage, not the local pair.
    unsafe {
        *out_key = key;
        *out_val = item;
        *cursor = current + 1;
    }
    WangStatus::Ok.as_i32()
}

/// Release a host-side handle. Twice on the same handle is a stale error.
#[no_mangle]
pub extern "C" fn wang_embed_value_release(
    engine: *mut WangEngine,
    handle: u64,
) -> i32 {
    let mut frame = match EngineFrame::enter(engine) {
        Ok(frame) => frame,
        Err(status) => return status.as_i32(),
    };
    let engine = unsafe { frame.borrow_mut() };
    match engine.value_release(handle) {
        Ok(()) => WangStatus::Ok.as_i32(),
        Err(status) => status.as_i32(),
    }
}

/// Handle of the most recent container / object result. Returns 0 when the
/// last result was a scalar or void, or its handle was released.
#[no_mangle]
pub extern "C" fn wang_embed_result_handle(engine: *mut WangEngine) -> u64 {
    match EngineFrame::enter(engine) {
        Ok(frame) => unsafe { frame.borrow() }.result_handle(),
        Err(_) => 0,
    }
}

/// Serialize a value into the caller's `WangValue` slot using the engine
/// scratch buffer.
fn write_value_out(
    engine: &mut WangEngine,
    out: *mut WangValue,
    value: &wang_core::value::Value,
) -> WangStatus {
    if out.is_null() {
        return WangStatus::Null;
    }
    if crate::values::runtime_resource(value) {
        return WangStatus::UnsupportedValue;
    }
    engine.clear_out_str();
    let abi = crate::values::value_to_abi(value, engine.out_str_scratch());
    // Safety: caller guarantees `out` is a valid slot.
    unsafe { *out = abi };
    WangStatus::Ok
}

#[cfg(test)]
mod sized_input_tests {
    use super::*;
    use crate::values::abi_to_value;
    use std::mem::{align_of, size_of};
    use std::ptr;

    #[test]
    fn sized_inputs_keep_legacy_empty_and_validate_representable_layout() {
        // Arithmetic-only checks: no invented address is converted to a pointer.
        let aligned = align_of::<WangValue>();
        let count_limit = isize::MAX as usize / size_of::<WangValue>();
        assert!(sized_input_fits::<WangValue>(aligned, count_limit));
        assert!(!sized_input_fits::<WangValue>(aligned, count_limit + 1));
        assert!(!sized_input_fits::<WangValue>(aligned, usize::MAX));
        assert!(!sized_input_fits::<WangValue>(aligned + 1, 1));
        assert!(!sized_input_fits::<u8>(usize::MAX - 1, 2));

        // Null branches and real backing arrays only.
        let name = b"x\0y\0";
        let text = name.as_ptr().cast::<c_char>();
        assert_eq!(unsafe { read_str(text, 0) }.unwrap(), "x");
        assert_eq!(unsafe { read_str(text, 3) }.unwrap(), "x\0y");
        assert_eq!(unsafe { read_str(ptr::null(), 3) }.unwrap(), "");
        assert!(unsafe { archive_bytes(ptr::null(), 0) }.unwrap().is_empty());
        assert_eq!(unsafe { archive_bytes(ptr::null(), 1) }, Err(WangStatus::Null));

        let args = [WangValue {
            kind: WangValueKind::Str as i32,
            s: text,
            s_len: 3,
            ..WangValue::default()
        }];
        let argv = unsafe { call_args(args.as_ptr(), args.len()) }.unwrap();
        assert_eq!(argv.len(), 1);
        assert!(unsafe { call_args(ptr::null(), 0) }.unwrap().is_empty());
        assert!(matches!(unsafe { call_args(ptr::null(), 1) }, Err(WangStatus::Invalid)));
        assert!(matches!(abi_to_value(&argv[0]), Ok(Value::Str(s)) if s.as_ref() == "x\0y"));
        let empty = WangValue { s_len: 0, ..argv[0] };
        assert!(matches!(abi_to_value(&empty), Ok(Value::Str(s)) if s.is_empty()));
        let missing = WangValue { s: ptr::null(), ..argv[0] };
        assert!(matches!(abi_to_value(&missing), Ok(Value::Str(s)) if s.is_empty()));
    }
}
