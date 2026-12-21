/*
 * wang_embed.h — stable C ABI for embedding the Wang interpreter.
 *
 * ABI version: WANG_EMBED_ABI_VERSION. Bump on incompatible layout changes.
 * WangValue.s_len counts UTF-8 bytes, including embedded zeros. Copy returned
 * text before another call on the same engine or shutdown. Diagnostic fields
 * and callback arguments are borrowed only during the callback.
 * Use one owner thread per live engine. Same-thread entry into an engine
 * already active on that thread returns WANG_ERR_BLOCKING on status-bearing
 * calls (no caller output or diagnostic callback). Void shutdown/callback
 * setters do nothing; value_kind/result_handle keep their VOID/zero sentinels.
 * Retry shutdown after the outside call returns. This is not a cross-thread
 * lock and does not validate stale or otherwise invalid raw pointers.
 * For source/name/key inputs supplied alongside sandbox_root, a non-null
 * pointer plus length zero denotes a C string. allowed_modules entries are C strings.
 * WangValue strings and record API inputs always use exact byte counts.
 *
 * Generated alongside crates/wang-embed. Keep this file in sync with
 * src/abi.rs.
 */
#ifndef WANG_EMBED_H
#define WANG_EMBED_H

#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

#define WANG_EMBED_ABI_VERSION 2

typedef struct WangEngine WangEngine;

/* Status codes returned by every entry point. */
typedef enum {
    WANG_OK = 0,
    WANG_ERR_NULL = 1,
    WANG_ERR_INVALID = 2,
    WANG_ERR_COMPILE = 3,
    WANG_ERR_RUNTIME = 4,
    WANG_ERR_NO_FUNCTION = 5,
    WANG_ERR_UNSUPPORTED_VALUE = 6,
    WANG_ERR_BLOCKING = 7,
    WANG_ERR_UNKNOWN = 8,
    WANG_ERR_STALE_HANDLE = 9,
    WANG_ERR_ABI_MISMATCH = 10
} wang_status_t;

typedef enum {
    WANG_KIND_VOID = 0,
    WANG_KIND_BOOL = 1,
    WANG_KIND_INT = 2,
    WANG_KIND_UINT = 3,
    WANG_KIND_FLOAT = 4,
    WANG_KIND_STR = 5,
    WANG_KIND_ARRAY = 6,
    WANG_KIND_OBJ = 7,
    WANG_KIND_UNSUPPORTED = 8,
    WANG_KIND_HANDLE = 9
} wang_value_kind_t;

/* Opaque host-side reference to an engine-owned container / class instance. */
typedef uint64_t wang_value_handle_t;

typedef struct {
    int32_t kind;
    int64_t i;
    uint64_t u;
    double f;
    const char* s;
    size_t s_len;
} WangValue;

typedef struct {
    int32_t code;
    const char* module;
    size_t module_len;
    const char* path;
    size_t path_len;
    const char* message;
    size_t message_len;
} WangError;

/*
 * Host-defined native function bound to a Wang `extern fn` declaration.
 * Fill `out` and return WANG_OK; any other code fails before decoding it.
 * Use the selected declaration's scalar kind and range (as for arguments),
 * or keep WANG_KIND_VOID for a void declaration. String results must be
 * readable until the VM copies them; an argument may be echoed directly.
 * A failed status or incompatible scalar reply stops wang_embed_call with
 * WANG_ERR_RUNTIME. The caller's result and last handle are not replaced;
 * the callback has already run and earlier effects are not undone.
 */
typedef int32_t (*WangHostFn)(void* user, const WangValue* args, size_t argc, WangValue* out);

/* Diagnostic callback fired on compile / runtime / binding failures. */
typedef void (*WangErrorCb)(void* user, const WangError* err);

/*
 * Engine construction configuration. Zero-initialize, then fill fields.
 *
 * Boolean switches are enabled only by the exact value 1; any other value
 * (including 0) disables the capability. The default keeps the Ffi and
 * native-pointer surfaces open for an unrestricted embedded host.
 *
 * - allowed_modules / allowed_count: up to 1024 registered embedded package
 *   names. A nonempty list restricts package imports through the checked
 *   module ceiling; zero count keeps the ordinary loader.
 * - allowed_paths / allowed_path_count: NUL-terminated virtual paths admitted
 *   under the sandbox root. A nonempty list restricts Fs.* builtins to those
 *   relative paths; zero count attaches no path restriction. Absolute paths
 *   and `..` escapes are refused.
 * - allow_ffi: 1 permits extern host callbacks and bound dynamic-library
 *   imports (Ffi token); 0 refuses registration and dispatch.
 * - allow_native_pointer: 1 permits Ptr.* / Lib.* raw native pointer surface
 *   (NativePointer token); 0 refuses it at dispatch with E_MODULE_DENIED.
 */
typedef struct {
    const char* sandbox_root;
    size_t sandbox_root_len;
    const char* const* allowed_modules;
    size_t allowed_count;
    const char* const* allowed_paths;
    size_t allowed_path_count;
    int32_t allow_ffi;
    int32_t allow_native_pointer;
    int32_t single_thread;
    WangErrorCb error_cb;
    void* error_user;
} WangConfig;

/* Current ABI version probe. */
uint32_t wang_embed_abi_version(void);

/*
 * Checked construction. Pass WANG_EMBED_ABI_VERSION from your header, plus
 * sizeof(WangConfig), sizeof(WangValue), sizeof(WangError), in this order.
 * A version or size mismatch returns WANG_ERR_ABI_MISMATCH before config
 * access, callbacks or construction. With a matching ABI, NULL cfg/out
 * returns WANG_ERR_NULL. Failure does not write *out.
 *
 * Use natural C layout and valid, initialized storage for the config and
 * its inputs. Supply a separate aligned writable slot for one engine pointer.
 * On success shut down that engine exactly once. Sizes do not authenticate
 * pointers, field offsets, ABI packing, or other optional exports.
 *
 * Invalid policy entries (null entry, non-UTF-8 name, unknown ceiling
 * package, oversized list) return WANG_ERR_INVALID before engine
 * construction.
 */
int32_t wang_embed_init_checked(uint32_t expected_abi, size_t config_size,
                                size_t value_size, size_t error_size,
                                const WangConfig* cfg, WangEngine** out);

/* Destroy the engine and release every interpreter-owned resource. */
void wang_embed_shutdown(WangEngine* engine);

/* Compile and run an in-memory source string; `out` receives `main`'s value. */
int32_t wang_embed_eval(WangEngine* engine, const char* src, size_t src_len, WangValue* out);

/* Load a .wanglib byte image as the initial program. For this and
 * wang_embed_hot_reload, len == 0 is an empty invalid archive
 * (WANG_ERR_COMPILE); buf may be NULL then. At positive lengths buf must be
 * readable for len bytes (NULL returns WANG_ERR_NULL). Lengths outside the
 * addressable slice range return WANG_ERR_INVALID. */
int32_t wang_embed_load_bytecode(WangEngine* engine, const uint8_t* buf, size_t len);

/*
 * Call a module-level function. `module` may be NULL / empty for the entry
 * module. Specify an exact archive-relative path to distinguish modules with
 * the same basename; an ambiguous basename returns WANG_ERR_NO_FUNCTION.
 * Supply exactly one argument per declared parameter. NULL args require
 * argc == 0. Use INT for signed integers, UINT for unsigned, FLOAT for
 * floats, BOOL for booleans, STR for sized UTF-8. Integer values must fit
 * their declared widths. A float32 rounds to single precision; a finite
 * input that rounds to infinity is rejected. Scalar mismatches return
 * WANG_ERR_INVALID before the function runs, leaving out unchanged.
 * For a valid call the out slot is required, including for void. Missing
 * out returns WANG_ERR_NULL before dispatch; the last result is unchanged.
 */
int32_t wang_embed_call(WangEngine* engine,
                       const char* module, size_t module_len,
                       const char* func, size_t func_len,
                       const WangValue* args, size_t argc,
                       WangValue* out);

/* Bind a native callback to an exact, case-sensitive extern function name.
 * A NULL fn removes this engine's binding, ignores user and succeeds even
 * if the name was not bound. With no binding, a later call to that extern
 * fails as an unbound function (WANG_ERR_RUNTIME). A callback cannot unbind
 * its own active engine: same-engine reentry returns WANG_ERR_BLOCKING.
 * The host owns callback code and user data. After successful unbind this
 * binding no longer references either; release them only when no other
 * binding, active call or external code uses them. */
int32_t wang_embed_register_host_fn(WangEngine* engine,
                                    const char* name, size_t name_len,
                                    WangHostFn fn, void* user);

/* Hot-swap a .wanglib image. Failure keeps the previous program serving. */
int32_t wang_embed_hot_reload(WangEngine* engine, const uint8_t* buf, size_t len);

/* Replace the diagnostic callback. */
void wang_embed_set_error_cb(WangEngine* engine, WangErrorCb cb, void* user);

/*
 * Check one installed @WangRecord writer -> reader declaration pair.
 * Engines must be live in this library and idle; the same engine is allowed.
 * Pass a sized UTF-8 schema ID (no trailing NUL). No records are read or
 * migrated. Declaration failures return WANG_ERR_INVALID and report to the
 * reader. An older build may lack this additive symbol.
 */
int32_t wang_embed_record_preflight(const WangEngine* writer, WangEngine* reader,
                                    const char* schema, size_t schema_len);

/*
 * Portable V1 scalar record, separate from .wanglib and the engine ABI version.
 * Export reads an initialized @WangRecord global. Empty module means entry;
 * otherwise pass the exact checked module path. All names are sized UTF-8.
 * output == NULL && capacity == 0 queries the required size. For a short
 * buffer returns WANG_ERR_INVALID, sets *needed and leaves output untouched.
 * Otherwise *needed and output must refer to non-overlapping storage.
 */
int32_t wang_embed_record_export(WangEngine* engine,
                                 const char* module, size_t module_len,
                                 const char* global, size_t global_len,
                                 uint8_t* output, size_t capacity, size_t* needed);

/*
 * Explicit WNGR1 migration only for adjacent versions with a new required
 * field. Provide two distinct live idle engines from this library, the
 * sized schema ID, exact writer bytes and a complete exact reader seed.
 * Retained IDs always come from input; only added IDs use the seed.
 * Returns caller-owned bytes, never a handle; no live object is updated.
 * Use the export size-query / short-buffer convention above. Other failures
 * leave both output and *needed untouched. Schema/data errors may report to
 * the reader. Do not reenter either engine or dispose it during this call.
 * All supplied ranges must be valid for their stated sizes; the writable
 * output and aligned needed slot must be separate from one another, both
 * engines and all input ranges. Older builds may lack this symbol.
 */
int32_t wang_embed_record_migrate(const WangEngine* writer, WangEngine* reader,
                                  const char* schema, size_t schema_len,
                                  const uint8_t* input, size_t len,
                                  const uint8_t* seed, size_t seed_len,
                                  uint8_t* output, size_t capacity, size_t* needed);

/*
 * Decode into a detached instance of the explicitly expected schema and
 * return an owned engine-local handle on success. Failure leaves *out and
 * engine values unchanged. Release with wang_embed_value_release.
 */
int32_t wang_embed_record_import(WangEngine* engine,
                                 const char* schema, size_t schema_len,
                                 const uint8_t* input, size_t len, uint64_t* out);

/* ---- Cross-boundary container / class-instance values ---------------------
 *
 * Value handles are opaque tokens, valid only on the live engine that issued
 * them; do not interpret their numeric value or persist them. Release each
 * token with `wang_embed_value_release`; shutdown drops all remaining entries.
 * A released/foreign token passed to a live engine yields WANG_ERR_STALE_HANDLE
 * (value_kind returns VOID). This does not permit using a destroyed engine pointer.
 */

/* Create an empty list owned by the engine. */
int32_t wang_embed_value_new_list(WangEngine* engine, uint64_t* out);

/* Create an empty map owned by the engine. */
int32_t wang_embed_value_new_map(WangEngine* engine, uint64_t* out);

/* Create an empty class instance. `class_name` may be NULL / empty. */
int32_t wang_embed_value_new_obj(WangEngine* engine,
                                 const char* class_name, size_t class_name_len,
                                 uint64_t* out);

/* Kind of the referenced value (wang_value_kind_t). Stale handles report void. */
int32_t wang_embed_value_kind(WangEngine* engine, uint64_t handle);

/* Number of elements / pairs / fields in the container. */
int32_t wang_embed_value_len(WangEngine* engine, uint64_t handle, size_t* out_len);

/* Read a sequence element by ordinal. */
int32_t wang_embed_value_get_index(WangEngine* engine, uint64_t handle,
                                   size_t index, WangValue* out);

/* Read a map pair or class field by name. */
int32_t wang_embed_value_get_key(WangEngine* engine, uint64_t handle,
                                 const char* key, size_t key_len, WangValue* out);

/*
 * Optional C ABI exports. Retain the array/list/map/set/queue or class
 * selected by zero-based index, string map key or field name. The original
 * getters and iterator do NOT issue tokens. Each successful retain writes a
 * fresh token for the same child, not a copy or a reference to a parent slot.
 * Release each token on its issuing engine, even after replacing the slot or
 * releasing the parent. No retain changes wang_embed_result_handle.
 *
 * A positive key_len counts UTF-8 bytes, including embedded zero bytes.
 * For key_len == 0 supply a NUL-terminated key, or NULL for the empty key.
 * Use a live idle engine exclusively; supply an aligned writable token slot
 * and readable key (if present), separate from each other and engine storage.
 * A missing selection is INVALID; a non-container/non-class child (including
 * JSON) is UNSUPPORTED_VALUE. A released or foreign parent is STALE_HANDLE.
 * Failure leaves *out unchanged. Older builds may lack both symbols.
 */
int32_t wang_embed_value_retain_index(WangEngine* engine, wang_value_handle_t parent,
                                      size_t index, wang_value_handle_t* out);
int32_t wang_embed_value_retain_key(WangEngine* engine, wang_value_handle_t parent,
                                    const char* key, size_t key_len, wang_value_handle_t* out);

/* Write a sequence element by ordinal. For a Set, replacing an element
 * with a value equal to another ordinal returns WANG_ERR_INVALID without
 * changing membership or order. A valid replacement keeps the ordinal. */
int32_t wang_embed_value_set_index(WangEngine* engine, uint64_t handle,
                                   size_t index, const WangValue* item);

/* Insert/replace a map pair or class field. */
int32_t wang_embed_value_set_key(WangEngine* engine, uint64_t handle,
                                 const char* key, size_t key_len,
                                 const WangValue* item);

/* Append to a sequence (array / list / set / queue). For a Set, pushing
 * an equal element succeeds without changing membership or order. Both Set
 * writes use the same equality as the Wang Set methods. */
int32_t wang_embed_value_push(WangEngine* engine, uint64_t handle,
                              const WangValue* item);

/* Iterate a container. `cursor` starts at 0; one entry per call. Past the end
 * the call returns WANG_ERR_INVALID. Sequences yield the ordinal string as the
 * key; maps / objects yield the stored pair. */
int32_t wang_embed_value_next(WangEngine* engine, uint64_t handle,
                              size_t* cursor, WangValue* out_key, WangValue* out_val);

/* Release a host-side handle. Twice on the same handle = stale-handle error. */
int32_t wang_embed_value_release(WangEngine* engine, uint64_t handle);

/* Handle of the most recent published container / object result. Returns 0
 * after a scalar/void result or release of that token, even if older result
 * tokens are still owned. Previously acquired live tokens are unaffected. */
uint64_t wang_embed_result_handle(WangEngine* engine);

#ifdef __cplusplus
}
#endif

#endif /* WANG_EMBED_H */
