/* Standalone Windows C consumer of the shipped Wang C header/DLL. */
#include "wang_embed.h"

static WangEngine* open_engine(const WangConfig* cfg) {
    WangEngine* out = NULL;
    return wang_embed_init_checked(WANG_EMBED_ABI_VERSION, sizeof(WangConfig),
        sizeof(WangValue), sizeof(WangError), cfg, &out) == WANG_OK ? out : NULL;
}
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

static uint8_t* read_file(const wchar_t* path, size_t* len) {
    FILE* file = NULL;
    assert(_wfopen_s(&file, path, L"rb") == 0);
    assert(fseek(file, 0, SEEK_END) == 0);
    long end = ftell(file);
    assert(end > 0 && end <= 1048576);
    assert(fseek(file, 0, SEEK_SET) == 0);
    *len = (size_t)end;
    uint8_t* data = malloc(*len);
    assert(data != NULL && fread(data, 1, *len, file) == *len);
    assert(fclose(file) == 0);
    return data;
}

static WangValue call(WangEngine* engine, const char* name, const WangValue* args, size_t n) {
    WangValue result = {0};
    assert(wang_embed_call(engine, NULL, 0, name, strlen(name), args, n, &result) == WANG_OK);
    return result;
}

static int64_t current(WangEngine* engine) {
    WangValue result = call(engine, "current", NULL, 0);
    assert(result.kind == WANG_KIND_INT);
    return result.i;
}

static void write_record(WangEngine* engine, const wchar_t* path) {
    size_t needed = 0;
    assert(wang_embed_record_export(engine, NULL, 0, "saved", 5, NULL, 0, &needed) == WANG_OK);
    assert(needed > 12 && needed <= 1048576);
    uint8_t* data = malloc(needed);
    assert(data != NULL);
    memset(data, 0xa5, needed);
    size_t second_size = 0;
    assert(wang_embed_record_export(engine, NULL, 0, "saved", 5, data, needed - 1, &second_size) == WANG_ERR_INVALID);
    assert(second_size == needed);
    for (size_t i = 0; i != needed; ++i) assert(data[i] == 0xa5);
    assert(wang_embed_record_export(engine, NULL, 0, "saved", 5, data, needed, &second_size) == WANG_OK);
    assert(second_size == needed);
    FILE* file = NULL;
    assert(_wfopen_s(&file, path, L"wb") == 0);
    assert(fwrite(data, 1, needed, file) == needed);
    assert(fclose(file) == 0);
    free(data);
}

static void read_record(WangEngine* engine, const wchar_t* path, const wchar_t* expected) {
    int64_t cold = current(engine);
    size_t len = 0;
    uint8_t* data = read_file(path, &len);
    uint64_t handle = UINT64_MAX;
    int32_t status = wang_embed_record_import(engine, "game.room", 9, data, len, &handle);
    assert(current(engine) == cold);
    free(data);

    if (wcscmp(expected, L"reject") == 0) {
        assert(status == WANG_ERR_INVALID && handle == UINT64_MAX);
        (void)call(engine, "expose", NULL, 0);
        /* A following valid call still returns an owned, opaque result. */
        uint64_t after = wang_embed_result_handle(engine);
        assert(after != 0);
        assert(wang_embed_value_release(engine, after) == WANG_OK);
        return;
    }

    assert(status == WANG_OK && handle != 0);
    WangValue value = {0};
    value.kind = WANG_KIND_HANDLE;
    value.u = handle;
    (void)call(engine, "apply", &value, 1);
    assert(current(engine) == _wcstoi64(expected, NULL, 10));
    assert(wang_embed_value_release(engine, handle) == WANG_OK);
    assert(current(engine) == _wcstoi64(expected, NULL, 10));
}

int wmain(int argc, wchar_t** argv) {
    assert(argc == 5);
    WangConfig config = {0};
    WangEngine* engine = open_engine(&config);
    assert(engine != NULL && wang_embed_abi_version() == WANG_EMBED_ABI_VERSION);
    size_t len = 0;
    uint8_t* archive = read_file(argv[2], &len);
    assert(wang_embed_load_bytecode(engine, archive, len) == WANG_OK);
    free(archive);
    if (wcscmp(argv[1], L"write") == 0) {
        write_record(engine, argv[3]);
    } else {
        assert(wcscmp(argv[1], L"read") == 0);
        read_record(engine, argv[3], argv[4]);
    }
    wang_embed_shutdown(engine);
    return 0;
}
