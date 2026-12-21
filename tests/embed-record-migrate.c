/* Adjacent WNGR1 steps using only live engines, ordinary scalar records
 * and dedicated caller-owned buffers. No external data or files. */
#include "wang_embed.h"

static WangEngine* open_engine(const WangConfig* cfg) {
    WangEngine* out = NULL;
    return wang_embed_init_checked(WANG_EMBED_ABI_VERSION, sizeof(WangConfig),
        sizeof(WangValue), sizeof(WangError), cfg, &out) == WANG_OK ? out : NULL;
}
#include <stdio.h>
#include <string.h>

#define CHECK(expr) do { \
    if (!(expr)) { \
        fprintf(stderr, "record migration check failed at line %d\n", __LINE__); \
        goto done; \
    } \
} while (0)

#define ID "p", 1
#define HEADER(v, count) 'W','N','G','R',1, 1,'p', v,0,0,0, count,0
#define I32(key, n) key,0,0,0, 4, 4,0,0,0, n,0,0,0
/* The retained string is U+732B followed by an embedded zero and '!'. */
#define RETAINED 3,0,0,0, 12, 5,0,0,0, 0xe7,0x8c,0xab,0,'!'
#define NEW_TEXT 4,0,0,0, 12, 2,0,0,0, 'o','k'

static const uint8_t expected2[] = {HEADER(2,3), I32(1,41), RETAINED, NEW_TEXT};
static const uint8_t expected3[] = {HEADER(3,4), I32(1,41), RETAINED, NEW_TEXT, I32(5,9)};

/* Two individually valid records. The last field of each contains 512 KiB
 * of UTF-8 NULs via static zero initialization. Only their merge is too big. */
static const uint8_t big_old[13 + 13 + 10 + 9 + 524288] = {
    HEADER(1,3), I32(1,41), 2,0,0,0, 1, 1,0,0,0, 1, 3,0,0,0, 12, 0,0,8,0
};
static const uint8_t big_seed[13 + 13 + 9 + 9 + 524288] = {
    HEADER(2,3), I32(1,77), 3,0,0,0, 12, 0,0,0,0, 4,0,0,0, 12, 0,0,8,0
};

static const char first[] =
    "@WangRecord(id=\"p\",version=1) class A {"
    "@WangField(id=3) label:string; @WangField(id=1) hp:int32;"
    "@WangField(id=2) retired:bool; }"
    "var saved:A = new A { label:\"猫\\0!\", hp:41, retired:true };"
    "fn expose()->A { return saved; }";
static const char second[] =
    "@WangRecord(id=\"p\",version=2) @WangReservedField(id=2,wire=\"bool\") class B {"
    "@WangField(id=4) badge:string; @WangField(id=3) title:string;"
    "@WangField(id=1) health:int32; }"
    "var saved:B = new B { badge:\"ok\", title:\"seed\", health:77 };"
    "fn expose()->B { return saved; }";
static const char third[] =
    "@WangRecord(id=\"p\",version=3) @WangReservedField(id=2,wire=\"bool\") class C {"
    "@WangField(id=5) level:int32; @WangField(id=1) points:int32;"
    "@WangField(id=4) icon:string; @WangField(id=3) title:string; }"
    "var saved:C = new C { level:9, points:88, icon:\"unused\", title:\"other\" };";
static const char rename_only[] =
    "@WangRecord(id=\"p\",version=2) @WangReservedField(id=2,wire=\"bool\") class D {"
    "@WangField(id=1) hp:int32; @WangField(id=3) name:string; }"
    "var saved:D = new D { hp:99, name:\"placeholder\" };";
static const char bad_pin[] =
    "@WangRecord(id=\"p\",version=2) @WangReservedField(id=2,wire=\"int8\") class E {"
    "@WangField(id=1) hp:int32; @WangField(id=3) name:string;"
    "@WangField(id=4) badge:string; }";

typedef struct Record {
    uint8_t data[128];
    size_t len;
} Record;

static int snapshot(WangEngine* engine, Record* out) {
    return wang_embed_record_export(engine, NULL, 0, "saved", 5, out->data, sizeof(out->data),
                                    &out->len) == WANG_OK && out->len && out->len <= sizeof(out->data);
}

static int expose(WangEngine* engine, uint64_t* handle) {
    WangValue value = {0};
    if (wang_embed_call(engine, NULL, 0, "expose", 6, NULL, 0, &value) != WANG_OK ||
        value.kind != WANG_KIND_OBJ) return 0;
    *handle = wang_embed_result_handle(engine);
    return *handle != 0;
}

static int number(WangEngine* engine, uint64_t token, const char* field, int64_t n) {
    WangValue value = {0};
    return wang_embed_value_get_key(engine, token, field, strlen(field), &value) == WANG_OK &&
           value.kind == WANG_KIND_INT && value.i == n;
}

static int readable(WangEngine* engine, const uint8_t* bytes, size_t len) {
    uint64_t token = 0;
    return wang_embed_record_import(engine, ID, bytes, len, &token) == WANG_OK &&
           token != 0 && wang_embed_value_release(engine, token) == WANG_OK;
}

static int refused(WangEngine* from, WangEngine* to, const uint8_t* old, size_t old_len,
                   const uint8_t* seed, size_t seed_len, int32_t status) {
    uint8_t before[128], out[128];
    size_t needed = 999;
    memset(before, 0xa5, sizeof(before));
    memcpy(out, before, sizeof(out));
    return wang_embed_record_migrate(from, to, ID, old, old_len, seed, seed_len, out,
                                     sizeof(out), &needed) == status &&
           needed == 999 && memcmp(out, before, sizeof(out)) == 0;
}

static int step(WangEngine* from, WangEngine* to, const Record* old, const Record* seed,
                Record* out, const uint8_t* expected, size_t size) {
    size_t needed = 0;
    uint8_t before[128];
    if (size == 0 || size > sizeof(out->data)) return 0;
    if (wang_embed_record_migrate(from, to, ID, old->data, old->len, seed->data, seed->len,
                                  NULL, 0, &needed) != WANG_OK || needed != size) return 0;
    memset(before, 0xc3, sizeof(before));
    memcpy(out->data, before, sizeof(before));
    if (wang_embed_record_migrate(from, to, ID, old->data, old->len, seed->data, seed->len,
                                  out->data, size - 1, &out->len) != WANG_ERR_INVALID ||
        out->len != size || memcmp(out->data, before, sizeof(before)) != 0) return 0;
    out->len = 0;
    return wang_embed_record_migrate(from, to, ID, old->data, old->len, seed->data, seed->len,
                                      out->data, size, &out->len) == WANG_OK &&
           out->len == size && memcmp(out->data, expected, size) == 0 &&
           memcmp(out->data + size, before + size, sizeof(before) - size) == 0;
}

int main(void) {
    WangConfig cfg = {0};
    WangEngine *a = NULL, *b = NULL, *c = NULL, *d = NULL, *e = NULL;
    Record one = {0}, two = {0}, three = {0}, other = {0}, v2 = {0}, v3 = {0}, current = {0};
    uint64_t live_a = 0, live_b = 0, result = 0, token = 0;
    int status = 1;
    CHECK(wang_embed_abi_version() == WANG_EMBED_ABI_VERSION);
    a = open_engine(&cfg);
    b = open_engine(&cfg);
    c = open_engine(&cfg);
    d = open_engine(&cfg);
    e = open_engine(&cfg);
    CHECK(a && b && c && d && e);
    CHECK(wang_embed_eval(a, first, sizeof(first)-1, NULL) == WANG_OK);
    CHECK(wang_embed_eval(b, second, sizeof(second)-1, NULL) == WANG_OK);
    CHECK(wang_embed_eval(c, third, sizeof(third)-1, NULL) == WANG_OK);
    CHECK(wang_embed_eval(d, rename_only, sizeof(rename_only)-1, NULL) == WANG_OK);
    CHECK(wang_embed_eval(e, bad_pin, sizeof(bad_pin)-1, NULL) == WANG_OK);
    CHECK(snapshot(a, &one) && snapshot(b, &two) && snapshot(c, &three) && snapshot(d, &other));
    CHECK(expose(a, &live_a) && expose(b, &live_b));

    CHECK(wang_embed_record_preflight(a, b, ID) == WANG_ERR_INVALID);
    token = live_b;
    CHECK(wang_embed_record_import(b, ID, one.data, one.len, &token) == WANG_ERR_INVALID);
    CHECK(token == live_b);
    CHECK(step(a, b, &one, &two, &v2, expected2, sizeof(expected2)));
    CHECK(step(b, c, &v2, &three, &v3, expected3, sizeof(expected3)));
    CHECK(wang_embed_record_import(c, ID, v3.data, v3.len, &result) == WANG_OK);
    CHECK(result && number(c, result, "points", 41) && number(c, result, "level", 9));

    CHECK(refused(NULL, b, one.data, one.len, two.data, two.len, WANG_ERR_NULL));
    CHECK(refused(a, NULL, one.data, one.len, two.data, two.len, WANG_ERR_NULL));
    CHECK(refused(a, a, one.data, one.len, one.data, one.len, WANG_ERR_INVALID));
    CHECK(refused(a, c, one.data, one.len, three.data, three.len, WANG_ERR_INVALID));
    CHECK(refused(b, a, two.data, two.len, one.data, one.len, WANG_ERR_INVALID));
    CHECK(refused(a, b, one.data, one.len, three.data, three.len, WANG_ERR_INVALID));
    CHECK(refused(a, e, one.data, one.len, two.data, two.len, WANG_ERR_INVALID));

    /* D can already import A, so no seed is needed. A bytes are not an
     * exact D input for the subsequent D -> C step, despite being readable. */
    CHECK(wang_embed_record_preflight(a, d, ID) == WANG_OK);
    CHECK(readable(d, one.data, one.len));
    CHECK(refused(a, d, one.data, one.len, other.data, other.len, WANG_ERR_INVALID));
    CHECK(refused(d, c, one.data, one.len, three.data, three.len, WANG_ERR_INVALID));
    CHECK(readable(a, big_old, sizeof(big_old)) && readable(b, big_seed, sizeof(big_seed)));
    CHECK(refused(a, b, big_old, sizeof(big_old), big_seed, sizeof(big_seed), WANG_ERR_INVALID));

    CHECK(wang_embed_result_handle(a) == live_a && wang_embed_result_handle(b) == live_b);
    CHECK(number(a, live_a, "hp", 41) && number(b, live_b, "health", 77));
    CHECK(snapshot(b, &current) && current.len == two.len &&
          memcmp(current.data, two.data, two.len) == 0);
    CHECK(wang_embed_value_release(c, result) == WANG_OK);
    CHECK(wang_embed_value_release(a, live_a) == WANG_OK);
    CHECK(wang_embed_value_release(b, live_b) == WANG_OK);
    puts("WNGR1: two explicit adjacent migrations and strict read controls passed");
    status = 0;
done:
    if (e) wang_embed_shutdown(e);
    if (d) wang_embed_shutdown(d);
    if (c) wang_embed_shutdown(c);
    if (b) wang_embed_shutdown(b);
    if (a) wang_embed_shutdown(a);
    return status;
}
