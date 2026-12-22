#ifndef WANG_HOST_SESSION_H
#define WANG_HOST_SESSION_H

/* Optional Win64 MSVC ABI. It does not replace mobile/include/wang_host.h. */
#if !defined(_WIN32) || !defined(_M_X64)
#error The Wang hosted game-loop SDK is Win64 MSVC only.
#endif

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Nonzero ID, not an address. Use and drop only on its creating thread
   and in the same loaded host library instance. Never reuse after unload. */
typedef uint64_t wang_host_session;

enum {
    WANG_HOST_SESSION_OK = 0,
    WANG_HOST_SESSION_UNCHANGED = 1, /* apply only */
    WANG_HOST_SESSION_COMMITTED = 2, /* apply only */
    WANG_HOST_SESSION_INVALID = -1,
    WANG_HOST_SESSION_UNAVAILABLE = -2, /* wrong thread, stale or poisoned */
    WANG_HOST_SESSION_BUSY = -3,        /* reentrant on the active token */
    WANG_HOST_SESSION_REJECTED = -4,    /* admission/initialization refusal */
    WANG_HOST_SESSION_STEP_FAILED = -5, /* Wang execution error */
    WANG_HOST_SESSION_INTERNAL = -6,    /* ordinary Rust unwind or internal error */
    WANG_HOST_SESSION_LIMIT = -7
};

/* Must equal 1. Dynamic SDK consumers separately resolve these exports.
   wang_host_abi_version and the old path-based exports are unchanged. */
uint32_t wang_host_session_abi_version(void);

/* Per owner thread, up to 16 live/reserved handles; per input span, at most
   64 MiB per archive and 256 UTF-8 bytes per nonempty entry name. These are
   not a process-wide session or VM-memory cap. Inputs are exact, not terminated
   strings. Caller owns readable stable buffers through the call; output is
   writable, aligned and does not overlap inputs. The host copies input and
   keeps no foreign buffer. Output is written only on OK.
   The caller establishes trust in ordinary .wanglib bytes. */
int32_t wang_host_session_create(
    const uint8_t *archive, size_t archive_len, const uint8_t *entry,
    size_t entry_len, wang_host_session *out_session);

/* Additive policy-aware creation: module spans are UTF-8 capability names
   (for example "Io" or "Net"); zero modules keeps the unrestricted default.
   Duplicate/empty/oversized entries and null pointers are INVALID. */
int32_t wang_host_session_create_with_modules(
    const uint8_t *archive, size_t archive_len, const uint8_t *entry,
    size_t entry_len, const uint8_t *const *modules,
    const size_t *module_lens, size_t module_count,
    wang_host_session *out_session);

/* Invokes one checked public synchronous () -> int32; out_value is required,
   aligned and writable, and untouched on failure. */
int32_t wang_host_session_tick(wang_host_session session, int32_t *out_value);

/* Only between ticks. REJECTED preserves the installed generation/state.
   When the Rust profile supports unwind, a caught live-operation panic
   poisons the token; only drop remains valid. A panic while disposing of
   the caught payload aborts. Release uses panic=abort.
   A COMMITTED update is installed, not just enqueued. */
int32_t wang_host_session_apply(
    wang_host_session session, const uint8_t *archive, size_t archive_len);

/* Explicitly release on the owner thread before thread exit. After successful
   drop the token is permanently stale. This is not a DLL unload certificate. */
int32_t wang_host_session_drop(wang_host_session session);

#ifdef __cplusplus
}
#endif

#endif
