/* A normal Windows C host with two independently owned Wang engines. */
#include "wang_embed.h"

static WangEngine* open_engine(const WangConfig* cfg) {
    WangEngine* out = NULL;
    return wang_embed_init_checked(WANG_EMBED_ABI_VERSION, sizeof(WangConfig),
        sizeof(WangValue), sizeof(WangError), cfg, &out) == WANG_OK ? out : NULL;
}
#include <stdio.h>
#include <string.h>

#define CHECK(condition) do { \
    if (!(condition)) { \
        fprintf(stderr, "handle isolation check failed at line %d: %s\n", __LINE__, #condition); \
        return 1; \
    } \
} while (0)

static WangValue integer(int64_t number) {
    WangValue out = {0};
    out.kind = WANG_KIND_INT;
    out.i = number;
    return out;
}

static int32_t call(WangEngine* engine, const char* fn, const WangValue* args,
                    size_t count, WangValue* out) {
    return wang_embed_call(engine, NULL, 0, fn, strlen(fn), args, count, out);
}

int main(void) {
    const char program[] =
        "var visits:int = 0;"
        "fn accept(items: [int]) -> int { visits += 1; return items[0]; }"
        "fn visited() -> int { return visits; }"
        "fn make() -> [int] { return [21, 22]; }";
    WangConfig config = {0};
    WangEngine* left = open_engine(&config);
    WangEngine* right = open_engine(&config);
    CHECK(left != NULL && right != NULL);
    CHECK(wang_embed_abi_version() == WANG_EMBED_ABI_VERSION);
    CHECK(wang_embed_eval(left, program, sizeof(program) - 1, NULL) == WANG_OK);
    CHECK(wang_embed_eval(right, program, sizeof(program) - 1, NULL) == WANG_OK);

    WangValue result = {0};
    CHECK(call(left, "make", NULL, 0, &result) == WANG_OK);
    CHECK(result.kind == WANG_KIND_ARRAY);
    uint64_t a = wang_embed_result_handle(left);
    CHECK(call(right, "make", NULL, 0, &result) == WANG_OK);
    uint64_t b = wang_embed_result_handle(right);
    CHECK(a != 0 && b != 0);

    size_t len = 77;
    int32_t foreign = wang_embed_value_len(right, a, &len);
    if (foreign != WANG_ERR_STALE_HANDLE) {
        fprintf(stderr, "expected foreign value to be stale (%d); got %d\n",
                WANG_ERR_STALE_HANDLE, foreign);
        return 1;
    }
    CHECK(len == 77 && a != b);
    CHECK(wang_embed_value_kind(right, a) == WANG_KIND_VOID);
    CHECK(wang_embed_value_kind(left, b) == WANG_KIND_VOID);
    WangValue new_item = integer(77);
    CHECK(wang_embed_value_set_index(right, a, 0, &new_item) == WANG_ERR_STALE_HANDLE);
    CHECK(wang_embed_value_release(right, a) == WANG_ERR_STALE_HANDLE);

    WangValue ref = {0};
    ref.kind = WANG_KIND_HANDLE;
    ref.u = a;
    result = integer(-12);
    CHECK(call(right, "accept", &ref, 1, &result) == WANG_ERR_STALE_HANDLE);
    CHECK(result.kind == WANG_KIND_INT && result.i == -12);
    CHECK(wang_embed_result_handle(right) == b);
    CHECK(call(right, "visited", NULL, 0, &result) == WANG_OK && result.i == 0);
    CHECK(wang_embed_value_get_index(right, b, 0, &result) == WANG_OK && result.i == 21);
    CHECK(wang_embed_value_get_index(left, a, 1, &result) == WANG_OK && result.i == 22);

    ref.u = b;
    CHECK(call(right, "accept", &ref, 1, &result) == WANG_OK && result.i == 21);
    CHECK(call(right, "visited", NULL, 0, &result) == WANG_OK && result.i == 1);
    CHECK(wang_embed_value_release(right, b) == WANG_OK);
    CHECK(wang_embed_value_release(right, b) == WANG_ERR_STALE_HANDLE);
    wang_embed_shutdown(left);

    /* Only retain the opaque value number, never use a destroyed engine. */
    WangEngine* replacement = open_engine(&config);
    CHECK(replacement != NULL);
    uint64_t live = 0;
    CHECK(wang_embed_value_new_list(replacement, &live) == WANG_OK);
    CHECK(live != a && live != b);
    len = 77;
    CHECK(wang_embed_value_len(replacement, a, &len) == WANG_ERR_STALE_HANDLE && len == 77);
    CHECK(wang_embed_value_len(replacement, live, &len) == WANG_OK && len == 0);
    CHECK(wang_embed_value_release(replacement, live) == WANG_OK);
    wang_embed_shutdown(replacement);
    wang_embed_shutdown(right);
    puts("Windows Embed: owned results work, live foreign and retired handles stay stale.");
    return 0;
}
