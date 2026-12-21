/* C11 host for the checked scalar-call contract. Link against the same
 * candidate's import library and run beside its matching Wang Embed DLL. */
#include "wang_embed.h"

static WangEngine* open_engine(const WangConfig* cfg) {
    WangEngine* out = NULL;
    return wang_embed_init_checked(WANG_EMBED_ABI_VERSION, sizeof(WangConfig),
        sizeof(WangValue), sizeof(WangError), cfg, &out) == WANG_OK ? out : NULL;
}
#include <float.h>
#include <stdio.h>
#include <string.h>

#define CHECK(condition) do { \
    if (!(condition)) { \
        fprintf(stderr, "embed scalar call check failed at line %d\n", __LINE__); \
        goto done; \
    } \
} while (0)

static WangValue integer(int64_t n) {
    WangValue value = {0};
    value.kind = WANG_KIND_INT;
    value.i = n;
    return value;
}

static WangValue natural(uint64_t n) {
    WangValue value = {0};
    value.kind = WANG_KIND_UINT;
    value.u = n;
    return value;
}

static int32_t call(WangEngine* engine, const char* name, const WangValue* args,
                    size_t count, WangValue* out) {
    return wang_embed_call(engine, NULL, 0, name, strlen(name), args, count, out);
}

static int rejected(WangEngine* engine, const char* name, const WangValue* args,
                    size_t count, uint64_t retained) {
    WangValue out = integer(-777);
    return call(engine, name, args, count, &out) == WANG_ERR_INVALID &&
           out.kind == WANG_KIND_INT && out.i == -777 &&
           wang_embed_result_handle(engine) == retained;
}

static int32_t observe(void* user, const WangValue* args, size_t count, WangValue* out) {
    if (user == NULL) return WANG_ERR_INVALID;
    ++*(int*)user;
    if (count != 1 || args == NULL || args[0].kind != WANG_KIND_INT || out == NULL)
        return WANG_ERR_INVALID;
    *out = integer(args[0].i);
    return WANG_OK;
}

int main(void) {
    static const char program[] =
        "var calls:int64 = 0;"
        "fn make() -> [int] { return [73]; }"
        "fn mark(a:int8, b:uint8) -> int64 { calls += 1; return calls; }"
        "fn seen() -> int64 { return calls; }"
        "fn narrow(n:float32) -> float32 { return n; }"
        "extern fn observe(n:int16) -> int64;";
    WangConfig config = {0};
    config.allow_ffi = 1;
    WangEngine* engine = open_engine(&config);
    WangValue out = {0};
    WangValue pair[] = { integer(-128), natural(255), integer(0) };
    WangValue number = {0};
    uint64_t retained = 0;
    int visits = 0;
    int status = 1;

    CHECK(engine != NULL && wang_embed_abi_version() == WANG_EMBED_ABI_VERSION);
    CHECK(wang_embed_register_host_fn(engine, "observe", 7, observe, &visits) == WANG_OK);
    CHECK(wang_embed_eval(engine, program, sizeof(program) - 1, NULL) == WANG_OK);
    CHECK(call(engine, "make", NULL, 0, &out) == WANG_OK && out.kind == WANG_KIND_ARRAY);
    retained = wang_embed_result_handle(engine);
    CHECK(retained != 0);

    CHECK(rejected(engine, "mark", pair, 1, retained));
    CHECK(rejected(engine, "mark", pair, 3, retained));
    pair[0] = natural(1);
    CHECK(rejected(engine, "mark", pair, 2, retained));
    pair[0] = integer(-129);
    CHECK(rejected(engine, "mark", pair, 2, retained));
    pair[0] = integer(-128);
    pair[1] = natural(256);
    CHECK(rejected(engine, "mark", pair, 2, retained));
    number.kind = WANG_KIND_FLOAT;
    number.f = DBL_MAX;
    CHECK(rejected(engine, "narrow", &number, 1, retained));
    CHECK(rejected(engine, "observe", &number, 1, retained));
    CHECK(visits == 0);
    CHECK(wang_embed_value_get_index(engine, retained, 0, &out) == WANG_OK);
    CHECK(out.kind == WANG_KIND_INT && out.i == 73);
    CHECK(wang_embed_value_release(engine, retained) == WANG_OK);
    CHECK(call(engine, "seen", NULL, 0, &out) == WANG_OK && out.kind == WANG_KIND_INT && out.i == 0);

    pair[1] = natural(255);
    CHECK(call(engine, "mark", pair, 2, &out) == WANG_OK && out.kind == WANG_KIND_INT && out.i == 1);
    CHECK(call(engine, "observe", pair, 1, &out) == WANG_OK);
    CHECK(out.kind == WANG_KIND_INT && out.i == -128 && visits == 1);
    number.f = 16777217.0;
    CHECK(call(engine, "narrow", &number, 1, &out) == WANG_OK);
    CHECK(out.kind == WANG_KIND_FLOAT && out.f == 16777216.0);
    status = 0;
    puts("embed scalar calls: ok");
done:
    if (engine != NULL) wang_embed_shutdown(engine);
    return status;
}
