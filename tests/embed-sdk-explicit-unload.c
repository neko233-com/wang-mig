/* Source-only SDK lifecycle fixture. Link only the Windows/CRT defaults.
 * The SDK DLL must be the exact admitted payload in an isolated directory. */
#define WIN32_LEAN_AND_MEAN
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0602
#endif
#include <windows.h>
#include <fcntl.h>
#include <io.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>
#include "wang_embed.h"

#if !defined(_MSC_VER) || !defined(_M_X64)
#error This SDK lifecycle fixture is only for Win64 MSVC
#endif

#define SPAN(s) (s), (sizeof(s) - 1u)

typedef struct {
    int32_t (*init_checked)(uint32_t, size_t, size_t, size_t, const WangConfig*, WangEngine**);
    void (*shutdown)(WangEngine*);
    int32_t (*eval)(WangEngine*, const char*, size_t, WangValue*);
    int32_t (*call)(WangEngine*, const char*, size_t, const char*, size_t,
                    const WangValue*, size_t, WangValue*);
    int32_t (*register_host_fn)(WangEngine*, const char*, size_t, WangHostFn, void*);
    uint64_t (*result_handle)(WangEngine*);
    int32_t (*value_get_index)(WangEngine*, uint64_t, size_t, WangValue*);
    int32_t (*value_release)(WangEngine*, uint64_t);
} Api;

typedef struct {
    unsigned calls;
    unsigned diagnostics;
    int32_t last_code;
} Probe;

static const char payload[] = "a\0b";
static const char source[] =
    "var state: int = 0;\n"
    "fn count() -> int { return state; }\n"
    "fn bump() -> int { state += 1; return state; }\n"
    "extern fn host_echo(text: string) -> string;\n"
    "fn relay(text: string) -> string { return host_echo(text); }\n"
    "fn item() -> List<int> { let out: List<int> = List.New(); out.Push(37); return out; }\n";

static int text_matches(const WangValue* v) {
    return v->kind == WANG_KIND_STR && v->s && v->s_len == sizeof(payload) - 1u
        && memcmp(v->s, payload, v->s_len) == 0;
}

static int32_t echo(void* user, const WangValue* args, size_t count, WangValue* out) {
    Probe* probe = user;
    if (!probe || !out || !args || count != 1 || !text_matches(&args[0]))
        return WANG_ERR_INVALID;
    ++probe->calls;
    *out = args[0]; /* Wang copies this borrowed string before the call returns. */
    return WANG_OK;
}

static void diagnostic(void* user, const WangError* error) {
    Probe* probe = user;
    ++probe->diagnostics;
    probe->last_code = error->code;
}

static int resolve(HMODULE dll, Api* api) {
    /* GetProcAddress is the only symbol source. Copy the pointer representation
       into the exact public signature, with no direct import of Wang. */
#define LOOKUP(field) do { \
    FARPROC address = GetProcAddress(dll, "wang_embed_" #field); \
    _Static_assert(sizeof(address) == sizeof(api->field), "Win64 function pointer"); \
    if (!address) return 0; \
    memcpy(&api->field, &address, sizeof(address)); \
} while (0)
    LOOKUP(init_checked);
    LOOKUP(shutdown);
    LOOKUP(eval);
    LOOKUP(call);
    LOOKUP(register_host_fn);
    LOOKUP(result_handle);
    LOOKUP(value_get_index);
    LOOKUP(value_release);
#undef LOOKUP
    return 1;
}

static int admitted_path(const wchar_t* path) {
    wchar_t canonical[MAX_PATH];
    const DWORD capacity = (DWORD)(sizeof(canonical) / sizeof(canonical[0]));
    const wchar_t* leaf;
    DWORD len, attr;
    if (wcslen(path) < 4 || !((path[0] >= L'A' && path[0] <= L'Z') ||
                              (path[0] >= L'a' && path[0] <= L'z')) ||
        path[1] != L':' || path[2] != L'\\' || wcschr(path + 2, L':'))
        return 0;
    wchar_t root[] = {path[0], L':', L'\\', L'\0'};
    len = GetFullPathNameW(path, capacity, canonical, NULL);
    if (!len || len >= capacity || _wcsicmp(path, canonical) != 0 ||
        GetDriveTypeW(root) != DRIVE_FIXED)
        return 0;
    leaf = wcsrchr(canonical, L'\\');
    attr = GetFileAttributesW(path);
    return leaf && _wcsicmp(leaf + 1, L"wang_embed.dll") == 0
        && attr != INVALID_FILE_ATTRIBUTES && !(attr & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT));
}

static int cycle(const wchar_t* path, Probe* probe, unsigned round) {
    HMODULE dll = NULL;
    wchar_t actual[MAX_PATH];
    const DWORD capacity = (DWORD)(sizeof(actual) / sizeof(actual[0]));
    DWORD actual_len;
    Api api = {0};
    WangConfig cfg = {0};
    WangEngine* engine = NULL;
    WangEngine* sentinel = NULL;
    WangValue value = {0};
    WangValue arg = {0};
    uint64_t handle = 0;
    int ok = 0;

#define CHECK(condition) do { if (!(condition)) { \
    fprintf(stderr, "embed SDK explicit unload: cycle %u check line %d\n", round, __LINE__); \
    goto finish; \
} } while (0)
    CHECK(GetModuleHandleW(path) == NULL);
    dll = LoadLibraryExW(path, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
    CHECK(dll != NULL);
    actual_len = GetModuleFileNameW(dll, actual, capacity);
    CHECK(actual_len && actual_len < capacity && _wcsicmp(actual, path) == 0);
    CHECK(GetModuleHandleW(path) == dll && resolve(dll, &api));

    cfg.single_thread = 1;
    cfg.allow_ffi = 1;
    cfg.allow_native_pointer = 1;
    cfg.error_cb = diagnostic;
    cfg.error_user = probe;
    CHECK(api.init_checked(WANG_EMBED_ABI_VERSION, sizeof(cfg), sizeof(WangValue),
                           sizeof(WangError), &cfg, &engine) == WANG_OK && engine);
    sentinel = engine;
    CHECK(api.init_checked(WANG_EMBED_ABI_VERSION + 1u, sizeof(cfg), sizeof(WangValue),
                           sizeof(WangError), &cfg, &sentinel) == WANG_ERR_ABI_MISMATCH);
    CHECK(sentinel == engine && !probe->diagnostics && !probe->calls);

    value.kind = WANG_KIND_INT;
    value.i = 99;
    CHECK(api.call(engine, NULL, 0, SPAN("count"), NULL, 0, &value) == WANG_ERR_NO_FUNCTION);
    CHECK(value.kind == WANG_KIND_INT && value.i == 99 && api.result_handle(engine) == 0);
    CHECK(probe->diagnostics == 1 && probe->last_code == WANG_ERR_NO_FUNCTION);

    CHECK(api.eval(engine, SPAN(source), NULL) == WANG_OK);
    CHECK(api.call(engine, NULL, 0, SPAN("count"), NULL, 0, &value) == WANG_OK);
    CHECK(value.kind == WANG_KIND_INT && value.i == 0);
    CHECK(api.call(engine, NULL, 0, SPAN("bump"), NULL, 0, &value) == WANG_OK);
    CHECK(value.kind == WANG_KIND_INT && value.i == 1);

    arg.kind = WANG_KIND_STR;
    arg.s = payload;
    arg.s_len = sizeof(payload) - 1u;
    CHECK(api.call(engine, NULL, 0, SPAN("relay"), &arg, 1, &value) == WANG_ERR_RUNTIME);
    CHECK(value.kind == WANG_KIND_INT && value.i == 1 && !probe->calls);
    CHECK(probe->diagnostics == 2 && probe->last_code == WANG_ERR_RUNTIME);
    CHECK(api.register_host_fn(engine, SPAN("host_echo"), echo, probe) == WANG_OK);
    CHECK(api.call(engine, NULL, 0, SPAN("relay"), &arg, 1, &value) == WANG_OK);
    CHECK(text_matches(&value) && probe->calls == 1);
    memset(&value, 0, sizeof(value)); /* No borrowed result crosses the next call. */
    {
        Probe replacement = {0};
        CHECK(api.register_host_fn(engine, SPAN("host_echo"), NULL, probe) == WANG_OK);
        CHECK(api.register_host_fn(engine, SPAN("host_echo"), NULL, NULL) == WANG_OK);
        value.kind = WANG_KIND_INT;
        value.i = -37;
        CHECK(api.call(engine, NULL, 0, SPAN("relay"), &arg, 1, &value) == WANG_ERR_RUNTIME);
        CHECK(value.kind == WANG_KIND_INT && value.i == -37 && probe->calls == 1);
        CHECK(probe->diagnostics == 3 && probe->last_code == WANG_ERR_RUNTIME);
        CHECK(api.register_host_fn(engine, SPAN("host_echo"), echo, &replacement) == WANG_OK);
        CHECK(api.call(engine, NULL, 0, SPAN("relay"), &arg, 1, &value) == WANG_OK);
        CHECK(text_matches(&value) && replacement.calls == 1 && probe->calls == 1);
        CHECK(api.register_host_fn(engine, SPAN("host_echo"), NULL, NULL) == WANG_OK);
        memset(&value, 0, sizeof(value));
    }

    CHECK(api.call(engine, NULL, 0, SPAN("item"), NULL, 0, &value) == WANG_OK);
    CHECK(value.kind == WANG_KIND_ARRAY && !value.s && !value.s_len);
    handle = api.result_handle(engine);
    CHECK(handle != 0);
    CHECK(api.value_get_index(engine, handle, 0, &value) == WANG_OK);
    CHECK(value.kind == WANG_KIND_INT && value.i == 37);
    CHECK(api.value_release(engine, handle) == WANG_OK);
    CHECK(api.result_handle(engine) == 0);
    CHECK(api.value_release(engine, handle) == WANG_ERR_STALE_HANDLE);
    CHECK(api.result_handle(engine) == 0);
    CHECK(probe->calls == 1);
    ok = 1;

finish:
    if (engine && api.shutdown) api.shutdown(engine);
    /* All borrowed data and all function addresses die with this round. */
    engine = NULL;
    sentinel = NULL;
    handle = 0;
    memset(&api, 0, sizeof(api));
    memset(&value, 0, sizeof(value));
    if (dll && (!FreeLibrary(dll) || GetModuleHandleW(path) != NULL)) {
        fprintf(stderr, "embed SDK explicit unload: cycle %u DLL still loaded\n", round);
        ok = 0;
    }
#undef CHECK
    return ok;
}

int wmain(int argc, wchar_t** argv) {
    Probe probes[2] = {{0}, {0}};
    if (argc != 2 || !admitted_path(argv[1])) {
        fputs("embed SDK explicit unload: expected the owned absolute wang_embed.dll\n", stderr);
        return 2;
    }
    if (!cycle(argv[1], &probes[0], 1) || !cycle(argv[1], &probes[1], 2) ||
        probes[0].calls != 1 || probes[1].calls != 1)
        return 1;
    if (_setmode(_fileno(stdout), _O_BINARY) == -1 ||
        fputs("wang embed SDK explicit unload/reload: ok\n", stdout) == EOF ||
        fflush(stdout) != 0)
        return 1;
    return 0;
}
