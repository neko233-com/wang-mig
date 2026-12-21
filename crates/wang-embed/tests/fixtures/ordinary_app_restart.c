/* Ordinary unsigned ABI 2 App restore, through the released C API only.
 * Separate owned write/read process lifetimes. Only WNGR1 bytes cross them.
 * No publisher, trusted storage, automatic state restore, or rollback claim. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <string.h>
#include <wchar.h>
#include "wang_embed.h"

#define NAME(s) (s), (sizeof(s) - 1u)
#define ARCHIVE_MAX 4096u
#define RECORD_MAX 128u
#define RECORD_ID "client.restart"
#define OLDER L"predecessor.wngr"
#define ACTIVE L"accepted.wngr"

/* Independent small little-endian oracles. Both records use format v1
 * and schema version 1. Payload field 1 is the application's producer epoch. */
#define HEAD 'W','N','G','R',1,14,'c','l','i','e','n','t','.','r','e','s','t','a','r','t',1,0,0,0,2,0
#define FIELD(id,val) id,0,0,0,4,4,0,0,0,val,0,0,0
static const uint8_t from_a[] = { HEAD, FIELD(1,1), FIELD(2,42) };
static const uint8_t from_b[] = { HEAD, FIELD(1,2), FIELD(2,47) };

static int actual_dll(const wchar_t *expected)
{
    HMODULE dll = GetModuleHandleW(L"wang_embed.dll");
    wchar_t path[4096];
    DWORD n = dll == NULL ? 0 : GetModuleFileNameW(dll, path, (DWORD)(sizeof path / sizeof path[0]));
    return n > 0 && n < (DWORD)(sizeof path / sizeof path[0]) &&
           CompareStringOrdinal(path, -1, expected, -1, TRUE) == CSTR_EQUAL;
}

static int read_small(const wchar_t *path, uint8_t *data, DWORD cap, size_t *len)
{
    HANDLE file = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING,
                              FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT, NULL);
    BY_HANDLE_FILE_INFORMATION info = {0};
    LARGE_INTEGER size = {0};
    DWORD got = 0, extra = 0;
    uint8_t tail;
    int ok;
    if (file == INVALID_HANDLE_VALUE) return 0;
    ok = GetFileType(file) == FILE_TYPE_DISK && GetFileInformationByHandle(file, &info) &&
         !(info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)) &&
         GetFileSizeEx(file, &size) && size.QuadPart > 0 && size.QuadPart <= (LONGLONG)cap &&
         ReadFile(file, data, (DWORD)size.QuadPart, &got, NULL) && got == (DWORD)size.QuadPart &&
         ReadFile(file, &tail, 1, &extra, NULL) && extra == 0;
    if (!CloseHandle(file) || !ok) return 0;
    *len = (size_t)got;
    return 1;
}

static int write_new(const wchar_t *leaf, const uint8_t *data, size_t len)
{
    HANDLE file;
    DWORD wrote = 0;
    int ok;
    if (len == 0 || len > RECORD_MAX) return 0;
    file = CreateFileW(leaf, GENERIC_WRITE, 0, NULL, CREATE_NEW,
                       FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT, NULL);
    if (file == INVALID_HANDLE_VALUE) return 0;
    ok = GetFileType(file) == FILE_TYPE_DISK && WriteFile(file, data, (DWORD)len, &wrote, NULL) &&
         wrote == (DWORD)len && FlushFileBuffers(file);
    return CloseHandle(file) && ok;
}

static WangEngine *start(void)
{
    WangEngine *vm = NULL;
    WangConfig config = {0};
    config.single_thread = 1;
    if (wang_embed_abi_version() != WANG_EMBED_ABI_VERSION ||
        wang_embed_init(&config, &vm) != WANG_OK)
        return NULL;
    return vm;
}

static int call_expect(WangEngine *vm, const char *name, size_t len, int64_t expected)
{
    WangValue value = {0};
    return wang_embed_call(vm, NULL, 0, name, len, NULL, 0, &value) == WANG_OK &&
           value.kind == WANG_KIND_INT && value.i == expected;
}

static int export_new(WangEngine *vm, const wchar_t *leaf, const uint8_t *expected, size_t size)
{
    uint8_t data[RECORD_MAX];
    size_t len = 0;
    return wang_embed_record_export(vm, NULL, 0, NAME("saved"), data, sizeof data, &len) == WANG_OK &&
           len == size && !memcmp(data, expected, size) && write_new(leaf, data, len);
}

static int writer(const wchar_t *a_path, const wchar_t *b_path)
{
    uint8_t a[ARCHIVE_MAX], b[ARCHIVE_MAX];
    size_t an = 0, bn = 0;
    WangEngine *vm;
    int ok;
    if (!read_small(a_path, a, ARCHIVE_MAX, &an) || !read_small(b_path, b, ARCHIVE_MAX, &bn))
        return 0;
    vm = start();
    if (vm == NULL) return 0;
    ok = wang_embed_load_bytecode(vm, a, an) == WANG_OK &&
         call_expect(vm, NAME("app_version"), 1) &&
         call_expect(vm, NAME("inspect"), 40) && call_expect(vm, NAME("main"), 42) &&
         call_expect(vm, NAME("checkpoint"), 42) && export_new(vm, OLDER, from_a, sizeof from_a) &&
         wang_embed_hot_reload(vm, b, bn) == WANG_OK &&
         call_expect(vm, NAME("app_version"), 2) && call_expect(vm, NAME("inspect"), 42) &&
         call_expect(vm, NAME("frame"), 47) && call_expect(vm, NAME("checkpoint"), 47) &&
         export_new(vm, ACTIVE, from_b, sizeof from_b);
    wang_embed_shutdown(vm);
    return ok;
}

static int apply(WangEngine *vm, const uint8_t *data, size_t len, int64_t before, int64_t expected)
{
    uint64_t handle = 0;
    WangValue arg = {0}, out = {0};
    int ok;
    if (wang_embed_record_import(vm, NAME(RECORD_ID), data, len, &handle) != WANG_OK || handle == 0)
        return 0;
    arg.kind = WANG_KIND_HANDLE;
    arg.u = handle;
    /* Import alone must not restore anything. Application admission is the
       checked Wang function, not the type codec or a trusted release store. */
    ok = call_expect(vm, NAME("inspect"), before) &&
         wang_embed_call(vm, NULL, 0, NAME("restore"), &arg, 1, &out) == WANG_OK &&
         out.kind == WANG_KIND_INT && out.i == expected;
    return wang_embed_value_release(vm, handle) == WANG_OK && ok;
}

static int reader(const wchar_t *b_path)
{
    uint8_t b[ARCHIVE_MAX], older[RECORD_MAX], active[RECORD_MAX];
    size_t bn = 0, oldn = 0, active_n = 0;
    const uint64_t sentinel = 919u;
    uint64_t not_published = sentinel;
    WangEngine *vm;
    int ok;
    if (!read_small(b_path, b, ARCHIVE_MAX, &bn) || !read_small(OLDER, older, RECORD_MAX, &oldn) ||
        !read_small(ACTIVE, active, RECORD_MAX, &active_n) ||
        oldn != sizeof from_a || active_n != sizeof from_b ||
        memcmp(older, from_a, oldn) || memcmp(active, from_b, active_n))
        return 0;
    vm = start();
    if (vm == NULL) return 0;
    ok = wang_embed_load_bytecode(vm, b, bn) == WANG_OK &&
         call_expect(vm, NAME("app_version"), 2) && call_expect(vm, NAME("inspect"), 900) &&
         wang_embed_record_import(vm, NAME(RECORD_ID), active, active_n - 1u, &not_published) == WANG_ERR_INVALID &&
         not_published == sentinel && call_expect(vm, NAME("inspect"), 900) &&
         apply(vm, older, oldn, 900, 0) && call_expect(vm, NAME("inspect"), 900) &&
         apply(vm, active, active_n, 900, 1) && call_expect(vm, NAME("inspect"), 47) &&
         call_expect(vm, NAME("main"), 52) && call_expect(vm, NAME("frame"), 57);
    wang_embed_shutdown(vm);
    return ok;
}

static int report(const char *text, DWORD length)
{
    DWORD wrote = 0;
    return WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), text, length, &wrote, NULL) && wrote == length;
}

int wmain(int argc, wchar_t **argv)
{
    static const char wrote[] = "ordinary-app-restart-write/1 A=42 B=47\n";
    static const char read[] = "ordinary-app-restart-read/1 cold=900 restored=47 main=52 frame=57\n";
    if (argc == 5 && wcscmp(argv[1], L"write") == 0) {
        if (!actual_dll(argv[4])) return 2;
        if (!writer(argv[2], argv[3])) return 3;
        return report(wrote, (DWORD)(sizeof wrote - 1u)) ? 0 : 4;
    }
    if (argc == 4 && wcscmp(argv[1], L"read") == 0) {
        if (!actual_dll(argv[3])) return 2;
        if (!reader(argv[2])) return 5;
        return report(read, (DWORD)(sizeof read - 1u)) ? 0 : 4;
    }
    return 1;
}
