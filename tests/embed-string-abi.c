/* Compile against examples/embed/wang_embed.h and the matching library.
 * Only successful calls yield text. Never keep a returned string across
 * another call on the same engine. All lengths below are byte lengths. */
#include "wang_embed.h"

static WangEngine* open_engine(const WangConfig* cfg) {
    WangEngine* out = NULL;
    return wang_embed_init_checked(WANG_EMBED_ABI_VERSION, sizeof(WangConfig),
        sizeof(WangValue), sizeof(WangError), cfg, &out) == WANG_OK ? out : NULL;
}
#include <stdio.h>
#include <string.h>

#define BYTES(s) (s), (sizeof(s) - 1u)
#define CHECK(condition) do { \
    if (!(condition)) { \
        fprintf(stderr, "embed string lifetime check failed at line %d\n", __LINE__); \
        goto done; \
    } \
} while (0)

static const char label[] = "\xe6\xa0\x87" "\0" "key";
static const char body[] = "text / \xe6\x96\x87 / a second, longer string" "\0" "tail";
static const char suffix[] = "\xf0\x9f\x8c\xb1";

static WangValue text(const char* bytes, size_t length) {
    WangValue result = {0};
    result.kind = WANG_KIND_STR;
    result.s = bytes;
    result.s_len = length;
    return result;
}

static int matches(const WangValue* value, const char* expected, size_t length) {
    return value->kind == WANG_KIND_STR && value->s_len == length &&
           (length == 0 || (value->s != NULL && memcmp(value->s, expected, length) == 0));
}

static int32_t echo_first(void* user, const WangValue* args, size_t count, WangValue* out) {
    if (user == NULL || count != 3 || args == NULL || out == NULL ||
        !matches(&args[2], BYTES(suffix)) || !matches(&args[1], BYTES(body)) ||
        !matches(&args[0], BYTES(label))) {
        return WANG_ERR_INVALID;
    }
    ++*(int*)user;
    *out = args[0];
    return WANG_OK;
}

int main(void) {
    static const char source[] =
        "extern fn choose_text(a:string, b:string, c:string) -> string;"
        "fn relay(a:string, b:string, c:string) -> string {"
        "    return choose_text(a, b, c);"
        "}";
    WangConfig config = {0};
    config.allow_ffi = 1;
    WangEngine* left = open_engine(&config);
    WangEngine* right = open_engine(&config);
    uint64_t map = 0;
    size_t cursor = 0;
    WangValue args[] = { text(BYTES(label)), text(BYTES(body)), text(BYTES(suffix)) };
    WangValue key = {0}, item = {0}, echo = {0};
    int visits = 0;
    int status = 1;

    CHECK(left != NULL && right != NULL);
    CHECK(wang_embed_abi_version() == WANG_EMBED_ABI_VERSION);
    CHECK(wang_embed_value_new_map(left, &map) == WANG_OK && map != 0);
    CHECK(wang_embed_value_set_key(left, map, BYTES(label), &args[1]) == WANG_OK);
    CHECK(wang_embed_value_next(left, map, &cursor, &key, &item) == WANG_OK);
    CHECK(cursor == 1);

    CHECK(wang_embed_register_host_fn(right, BYTES("choose_text"), echo_first, &visits) == WANG_OK);
    CHECK(wang_embed_eval(right, BYTES(source), NULL) == WANG_OK);
    CHECK(wang_embed_call(right, NULL, 0, BYTES("relay"), args, 3, &echo) == WANG_OK);
    CHECK(visits == 1 && matches(&echo, BYTES(label)));
    CHECK(matches(&item, BYTES(body)) && matches(&key, BYTES(label)));

    key.kind = WANG_KIND_INT;
    item.kind = WANG_KIND_UINT;
    CHECK(wang_embed_value_next(left, map, &cursor, &key, &item) == WANG_ERR_INVALID);
    CHECK(cursor == 1 && key.kind == WANG_KIND_INT && item.kind == WANG_KIND_UINT);
    CHECK(wang_embed_value_release(left, map) == WANG_OK);
    status = 0;
    puts("embed string lifetime: ok");
done:
    if (right != NULL) wang_embed_shutdown(right);
    if (left != NULL) wang_embed_shutdown(left);
    return status;
}
