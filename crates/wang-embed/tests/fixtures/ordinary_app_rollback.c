/* Focused Win64 C SDK acceptance, against the ordinary wang_embed import library.
 * Arguments: exact A/App archive, B/App archive, failed/App archive, loaded DLL path.
 * A and B use tests/fixtures/d07-client; the third uses the same main and
 * ordinary_app_rollback_logic.wang as logic.wang. Enter through the C header.
 * No worker, persistent output, signature/crypto proof, or unload claim. */
#include "wang_embed.h"
#include <windows.h>
#include <string.h>

#define SPAN(s) (s), (sizeof(s) - 1u)
#define ARCHIVE_MAX 4096u

typedef struct {
    size_t reports;
    int32_t last_code;
    int failed_initializer;
} Diagnostics;

static void report_error(void *user, const WangError *error)
{
    Diagnostics *seen = (Diagnostics *)user;
    const char marker[] = "failed to initialize global";
    const char global[] = "poisoned";
    size_t i;
    int step = 0, name = 0;
    ++seen->reports;
    seen->last_code = error->code;
    if (error->message != NULL && error->message_len >= sizeof(marker) - 1u) {
        for (i = 0; i <= error->message_len - (sizeof(marker) - 1u); ++i) {
            if (memcmp(error->message + i, marker, sizeof(marker) - 1u) == 0) {
                step = 1;
                break;
            }
        }
        for (i = 0; i <= error->message_len - (sizeof(global) - 1u); ++i) {
            if (memcmp(error->message + i, global, sizeof(global) - 1u) == 0) {
                name = 1;
                break;
            }
        }
    }
    seen->failed_initializer = step && name;
}

static int call_expect(WangEngine *engine, const char *module, size_t module_len,
                       const char *name, size_t name_len, int64_t want)
{
    WangValue out = {0};
    return wang_embed_call(engine, module, module_len, name, name_len, NULL, 0, &out) == WANG_OK &&
           out.kind == WANG_KIND_INT && out.i == want;
}

static int refused_app(WangEngine *engine, const uint8_t *bytes, size_t len,
                       const Diagnostics *seen)
{
    const size_t before = seen->reports;
    return wang_embed_hot_reload(engine, bytes, len) == WANG_ERR_RUNTIME &&
           seen->reports == before + 1u && seen->last_code == WANG_ERR_RUNTIME &&
           seen->failed_initializer;
}

static int exercise(const uint8_t *a, size_t an, const uint8_t *b, size_t bn,
                    const uint8_t *bad, size_t badn)
{
    const uint8_t malformed[] = {0};
    Diagnostics diagnostics = {0};
    WangConfig config = {0};
    WangEngine *engine = NULL;
    int status = 1;
    config.single_thread = 1;
    config.error_cb = report_error;
    config.error_user = &diagnostics;
    if (wang_embed_abi_version() != WANG_EMBED_ABI_VERSION ||
        wang_embed_init(&config, &engine) != WANG_OK || engine == NULL)
        goto done;
    if (wang_embed_load_bytecode(engine, malformed, sizeof malformed) != WANG_ERR_COMPILE ||
        diagnostics.reports != 1u || diagnostics.last_code != WANG_ERR_COMPILE ||
        wang_embed_load_bytecode(engine, a, an) != WANG_OK ||
        !call_expect(engine, SPAN("logic.wang"), SPAN("inspect"), 40) ||
        !call_expect(engine, NULL, 0, SPAN("main"), 42) ||
        !refused_app(engine, bad, badn, &diagnostics) ||
        !call_expect(engine, SPAN("logic.wang"), SPAN("inspect"), 42) ||
        !call_expect(engine, NULL, 0, SPAN("frame"), 44) ||
        wang_embed_hot_reload(engine, b, bn) != WANG_OK ||
        !call_expect(engine, SPAN("logic.wang"), SPAN("inspect"), 44) ||
        !call_expect(engine, NULL, 0, SPAN("frame"), 49) ||
        wang_embed_hot_reload(engine, b, bn) != WANG_OK ||
        !call_expect(engine, NULL, 0, SPAN("frame"), 54) ||
        !refused_app(engine, bad, badn, &diagnostics) ||
        !call_expect(engine, SPAN("logic.wang"), SPAN("inspect"), 54) ||
        !call_expect(engine, NULL, 0, SPAN("frame"), 59) ||
        diagnostics.reports != 3u)
        goto done;
    status = 0;
done:
    if (engine != NULL) wang_embed_shutdown(engine);
    return status;
}

static int read_fixture(const wchar_t *path, uint8_t *bytes, size_t *length)
{
    HANDLE file = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING,
                              FILE_ATTRIBUTE_NORMAL, NULL);
    LARGE_INTEGER size;
    DWORD read = 0, extra = 0;
    uint8_t tail;
    int ok;
    if (file == INVALID_HANDLE_VALUE) return 0;
    ok = GetFileSizeEx(file, &size) && size.QuadPart > 0 && size.QuadPart <= ARCHIVE_MAX &&
         ReadFile(file, bytes, (DWORD)size.QuadPart, &read, NULL) &&
         read == (DWORD)size.QuadPart && ReadFile(file, &tail, 1, &extra, NULL) && extra == 0;
    if (!CloseHandle(file) || !ok) return 0;
    *length = (size_t)read;
    return 1;
}

int wmain(int argc, wchar_t **argv)
{
    const char marker[] = "ordinary-app-c/1 ticks=42,44,49,54,59\n";
    HMODULE dll = GetModuleHandleW(L"wang_embed.dll");
    wchar_t actual[4096];
    uint8_t a[ARCHIVE_MAX], b[ARCHIVE_MAX], bad[ARCHIVE_MAX];
    size_t an = 0, bn = 0, badn = 0;
    DWORD chars, wrote = 0;
    if (argc != 5 || dll == NULL) return 2;
    chars = GetModuleFileNameW(dll, actual, (DWORD)(sizeof actual / sizeof actual[0]));
    if (chars == 0 || chars >= (DWORD)(sizeof actual / sizeof actual[0]) ||
        CompareStringOrdinal(actual, -1, argv[4], -1, TRUE) != CSTR_EQUAL)
        return 3;
    if (!read_fixture(argv[1], a, &an) || !read_fixture(argv[2], b, &bn) ||
        !read_fixture(argv[3], bad, &badn))
        return 4;
    if (exercise(a, an, b, bn, bad, badn) != 0) return 5;
    if (!WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), marker, (DWORD)(sizeof marker - 1u), &wrote, NULL) ||
        wrote != (DWORD)(sizeof marker - 1u))
        return 6;
    return 0;
}
