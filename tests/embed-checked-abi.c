/* Independent Windows x64 C11 consumer. Link wang_embed.dll.lib, NOT the
 * static library. Only the installed public declarations cross this boundary. */
#include "wang_embed.h"
#include <stdio.h>
#include <string.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "embed ABI check at %d: %s\n", __LINE__, #expr); \
    return 0; \
} } while (0)
#define BYTES(s) (s), (sizeof(s) - 1u)
#define LAYOUT(t, size) _Static_assert(sizeof(t) == (size) && _Alignof(t) == 8, #t)
#define OFFSET(t, field, n) _Static_assert(offsetof(t, field) == (n), #t "." #field)

/* Host-side MSVC x64 checks, not a cross-target wire format. */
_Static_assert(WANG_EMBED_ABI_VERSION == 2 && WANG_ERR_ABI_MISMATCH == 10, "abi v2");
LAYOUT(WangConfig, 80);
OFFSET(WangConfig, sandbox_root, 0);
OFFSET(WangConfig, sandbox_root_len, 8);
OFFSET(WangConfig, allowed_modules, 16);
OFFSET(WangConfig, allowed_count, 24);
OFFSET(WangConfig, allowed_paths, 32);
OFFSET(WangConfig, allowed_path_count, 40);
OFFSET(WangConfig, allow_ffi, 48);
OFFSET(WangConfig, allow_native_pointer, 52);
OFFSET(WangConfig, single_thread, 56);
OFFSET(WangConfig, error_cb, 64);
OFFSET(WangConfig, error_user, 72);
LAYOUT(WangValue, 48);
OFFSET(WangValue, kind, 0);
OFFSET(WangValue, i, 8);
OFFSET(WangValue, u, 16);
OFFSET(WangValue, f, 24);
OFFSET(WangValue, s, 32);
OFFSET(WangValue, s_len, 40);
LAYOUT(WangError, 56);
OFFSET(WangError, code, 0);
OFFSET(WangError, module, 8);
OFFSET(WangError, module_len, 16);
OFFSET(WangError, path, 24);
OFFSET(WangError, path_len, 32);
OFFSET(WangError, message, 40);
OFFSET(WangError, message_len, 48);

typedef struct {
    int errors, calls, wrong_reply;
    int32_t code;
    char message[512];
} Probe;

static void diagnostic(void* ctx, const WangError* err) {
    Probe* p = ctx;
    ++p->errors;
    p->message[0] = '\0';
    if (!err || !err->message || !err->message_len ||
        (err->module_len && !err->module) || (err->path_len && !err->path)) return;
    p->code = err->code;
    size_t n = err->message_len;
    if (n >= sizeof(p->message)) n = sizeof(p->message) - 1u;
    memcpy(p->message, err->message, n);
    p->message[n] = '\0';
}

static WangValue integer(int64_t n) {
    WangValue v = {0};
    v.kind = WANG_KIND_INT;
    v.i = n;
    return v;
}

static WangValue handle(wang_value_handle_t id) {
    WangValue v = {0};
    v.kind = WANG_KIND_HANDLE;
    v.u = id;
    return v;
}

static int opaque(WangValue v, int kind) {
    return v.kind == kind && v.i == 0 && v.u == 0 && v.f == 0 &&
           v.s == NULL && v.s_len == 0;
}

static const char payload[] = "x\0\xe7\x8c\xab";
static int same_text(WangValue v) {
    return v.kind == WANG_KIND_STR && v.s_len == sizeof(payload) - 1u &&
           v.s && memcmp(v.s, payload, v.s_len) == 0;
}

static int32_t echo(void* ctx, const WangValue* args, size_t argc, WangValue* out) {
    Probe* p = ctx;
    if (!args || argc != 1 || !out || !same_text(args[0])) return WANG_ERR_INVALID;
    ++p->calls;
    *out = p->wrong_reply ? integer(7) : args[0];
    return WANG_OK;
}

static int open_engine(const WangConfig* cfg, WangEngine** out) {
    return wang_embed_init_checked(WANG_EMBED_ABI_VERSION, sizeof(WangConfig),
        sizeof(WangValue), sizeof(WangError), cfg, out) == WANG_OK && *out;
}

static int refuse_mismatches(const WangConfig* cfg, WangEngine* live, const Probe* p) {
    static const struct {
        uint32_t version;
        size_t config, value, error;
    } requests[] = {
        {0, sizeof(WangConfig), sizeof(WangValue), sizeof(WangError)},
        {1, sizeof(WangConfig), sizeof(WangValue), sizeof(WangError)},
        {3, sizeof(WangConfig), sizeof(WangValue), sizeof(WangError)},
        {2, sizeof(WangConfig) - 1u, sizeof(WangValue), sizeof(WangError)},
        {2, sizeof(WangConfig), sizeof(WangValue) + 1u, sizeof(WangError)},
        {2, sizeof(WangConfig), sizeof(WangValue), sizeof(WangError) - 1u}
    };
    for (size_t i = 0; i < sizeof(requests) / sizeof(requests[0]); ++i) {
        WangEngine* slot = live;
        int32_t status = wang_embed_init_checked(requests[i].version,
            requests[i].config, requests[i].value, requests[i].error, cfg, &slot);
        CHECK(status == WANG_ERR_ABI_MISMATCH && slot == live && p->errors == 0);
        WangValue value = {0};
        CHECK(wang_embed_call(live, NULL, 0, BYTES("count"), NULL, 0, &value) == WANG_OK);
        CHECK(value.kind == WANG_KIND_INT && value.i == 0);
    }
    return 1;
}

static const char writer[] =
    "@WangRecord(id=\"a\",version=1) class Entry { @WangField(id=1) label:string; }"
    "var saved:Entry = new Entry { label:\"x\\0猫\" };"
    "var touched:int32 = 0;"
    "pub fn count()->int32 { return touched; }"
    "pub fn optional()->Option<bool> { touched += 1; return Option.Some(false); }"
    "fn mark(n:int8)->int8 { touched += 1; return n; }"
    "extern fn host_echo(text:string)->string;"
    "fn relay(text:string)->string { return host_echo(text); }"
    "fn identity(text:string)->string { return text; }"
    "fn document()->json { return Json.Array(); }"
    "fn documents()->List<json> {"
    "  let docs:List<json> = List.New(); docs.Push(Json.Array()); return docs;"
    "}"
    "class Hero { bag:List<int>; }"
    "fn party()->List<Hero> {"
    "  let items:List<int> = List.New(); items.Push(21);"
    "  let heroes:List<Hero> = List.New(); heroes.Push(new Hero { bag:items }); return heroes;"
    "}"
    "fn equipped(hero:Hero)->int { return hero.bag.Get(0); }";
static const char reader[] =
    "@WangRecord(id=\"a\",version=1) class Entry { @WangField(id=1) label:string; }"
    "var saved:Entry = new Entry { label:\"base\" };"
    "fn count()->int32 { return 99; }";

static int observe(WangEngine* e, WangEngine* other, Probe* p) {
    WangValue v = {0};
    /* Existing JSON classification is not permission to retain a nested JSON value. */
    CHECK(wang_embed_call(e, NULL, 0, BYTES("document"), NULL, 0, &v) == WANG_OK);
    CHECK(opaque(v, WANG_KIND_OBJ));
    wang_value_handle_t json = wang_embed_result_handle(e);
    CHECK(json && wang_embed_value_release(e, json) == WANG_OK);
    CHECK(wang_embed_call(e, NULL, 0, BYTES("documents"), NULL, 0, &v) == WANG_OK);
    wang_value_handle_t docs = wang_embed_result_handle(e), child = 0;
    CHECK(docs && wang_embed_value_retain_index(e, docs, 0, &child) == WANG_ERR_UNSUPPORTED_VALUE);
    CHECK(!child && wang_embed_value_release(e, docs) == WANG_OK);

    CHECK(wang_embed_call(e, NULL, 0, BYTES("party"), NULL, 0, &v) == WANG_OK);
    CHECK(opaque(v, WANG_KIND_ARRAY));
    const wang_value_handle_t party = wang_embed_result_handle(e);
    CHECK(party != 0);

    /* Two pre-body refusals; neither the caller's slot nor its last result moves. */
    v = integer(113);
    WangValue wide = integer(128);
    CHECK(wang_embed_call(e, NULL, 0, BYTES("mark"), &wide, 1, &v) == WANG_ERR_INVALID);
    CHECK(v.kind == WANG_KIND_INT && v.i == 113 && wang_embed_result_handle(e) == party);
    CHECK(p->errors == 1 && p->code == WANG_ERR_INVALID && strstr(p->message, "out of range"));
    CHECK(wang_embed_call(e, NULL, 0, BYTES("optional"), NULL, 0, &v) == WANG_ERR_UNSUPPORTED_VALUE);
    CHECK(v.kind == WANG_KIND_INT && v.i == 113 && wang_embed_result_handle(e) == party);
    CHECK(p->errors == 2 && p->code == WANG_ERR_UNSUPPORTED_VALUE && strstr(p->message, "Option/Result"));

    /* A bad callback reply is a runtime error AFTER the callback itself. */
    char input[sizeof(payload) - 1u];
    memcpy(input, payload, sizeof(input));
    WangValue text = {0};
    text.kind = WANG_KIND_STR;
    text.s = input;
    text.s_len = sizeof(input);
    p->wrong_reply = 1;
    CHECK(wang_embed_call(e, NULL, 0, BYTES("relay"), &text, 1, &v) == WANG_ERR_RUNTIME);
    CHECK(v.kind == WANG_KIND_INT && v.i == 113 && wang_embed_result_handle(e) == party);
    CHECK(p->calls == 1 && p->errors == 3 && p->code == WANG_ERR_RUNTIME);
    CHECK(strstr(p->message, "incompatible scalar kind") != NULL);
    p->wrong_reply = 0;

    /* No payload pointer or child token in a borrowed getter. */
    wang_value_handle_t hero = 0, bag = 0, alias = 0, replacement = 0;
    CHECK(wang_embed_value_get_index(e, party, 0, &v) == WANG_OK && opaque(v, WANG_KIND_OBJ));
    CHECK(wang_embed_value_retain_index(e, party, 0, &hero) == WANG_OK && hero && hero != party);
    CHECK(wang_embed_value_get_key(e, hero, BYTES("bag"), &v) == WANG_OK && opaque(v, WANG_KIND_ARRAY));
    CHECK(wang_embed_value_retain_key(e, hero, BYTES("bag"), &bag) == WANG_OK && bag);
    CHECK(wang_embed_value_retain_key(e, hero, BYTES("bag"), &alias) == WANG_OK && alias && alias != bag);
    CHECK(wang_embed_result_handle(e) == party && wang_embed_value_release(e, party) == WANG_OK);
    CHECK(wang_embed_value_release(other, bag) == WANG_ERR_STALE_HANDLE);
    wang_value_handle_t sentinel = hero;
    CHECK(wang_embed_value_retain_index(e, bag, 0, &sentinel) == WANG_ERR_UNSUPPORTED_VALUE);
    CHECK(sentinel == hero);

    WangValue item = integer(37);
    WangValue owner = handle(hero);
    CHECK(wang_embed_value_set_index(e, bag, 0, &item) == WANG_OK);
    CHECK(wang_embed_call(e, NULL, 0, BYTES("equipped"), &owner, 1, &v) == WANG_OK);
    CHECK(v.kind == WANG_KIND_INT && v.i == 37 && wang_embed_result_handle(e) == 0);
    CHECK(wang_embed_value_new_list(e, &replacement) == WANG_OK && replacement);
    item = integer(99);
    CHECK(wang_embed_value_push(e, replacement, &item) == WANG_OK);
    item = handle(replacement);
    CHECK(wang_embed_value_set_key(e, hero, BYTES("bag"), &item) == WANG_OK);
    CHECK(wang_embed_value_release(e, replacement) == WANG_OK);
    CHECK(wang_embed_call(e, NULL, 0, BYTES("equipped"), &owner, 1, &v) == WANG_OK && v.i == 99);
    CHECK(wang_embed_value_release(e, hero) == WANG_OK);
    CHECK(wang_embed_value_release(e, bag) == WANG_OK);
    CHECK(wang_embed_value_get_index(e, alias, 0, &v) == WANG_OK && v.i == 37);
    CHECK(wang_embed_value_release(e, alias) == WANG_OK);
    CHECK(wang_embed_value_release(e, alias) == WANG_ERR_STALE_HANDLE);

    CHECK(wang_embed_call(e, NULL, 0, BYTES("count"), NULL, 0, &v) == WANG_OK && v.i == 0);
    CHECK(wang_embed_call(e, NULL, 0, "relay-extra", 5, &text, 1, &v) == WANG_OK);
    input[0] = '!';
    WangValue second = {0};
    CHECK(wang_embed_call(other, NULL, 0, BYTES("count"), NULL, 0, &second) == WANG_OK);
    CHECK(second.i == 99 && p->calls == 2 && same_text(v));
    text.s = "not empty";
    text.s_len = 0;
    CHECK(wang_embed_call(e, NULL, 0, BYTES("identity"), &text, 1, &v) == WANG_OK);
    CHECK(v.kind == WANG_KIND_STR && v.s_len == 0 && p->errors == 3);
    return 1;
}

/* Separate format, separate owner: a V1 record of one UTF-8 field. */
static const uint8_t golden[] = {
    'W','N','G','R',1, 1,'a', 1,0,0,0, 1,0,
    1,0,0,0, 12, 5,0,0,0, 'x',0,0xe7,0x8c,0xab
};

static int transfer(WangEngine** a, WangEngine* b) {
    uint8_t bytes[sizeof(golden) + 1u];
    uint8_t untouched[sizeof(bytes)];
    size_t needed = 0;
    memset(bytes, 0xa5, sizeof(bytes));
    memcpy(untouched, bytes, sizeof(bytes));
    CHECK(wang_embed_record_preflight(*a, b, BYTES("a")) == WANG_OK);
    CHECK(wang_embed_record_export(*a, NULL, 0, BYTES("saved"), NULL, 0, &needed) == WANG_OK);
    CHECK(needed == sizeof(golden));
    CHECK(wang_embed_record_export(*a, NULL, 0, BYTES("saved"), bytes, sizeof(golden) - 1u,
                                  &needed) == WANG_ERR_INVALID);
    CHECK(needed == sizeof(golden) && memcmp(bytes, untouched, sizeof(bytes)) == 0);
    CHECK(wang_embed_record_export(*a, NULL, 0, BYTES("saved"), bytes, sizeof(bytes),
                                  &needed) == WANG_OK);
    wang_embed_shutdown(*a);
    *a = NULL;
    CHECK(needed == sizeof(golden) && memcmp(bytes, golden, sizeof(golden)) == 0);
    CHECK(bytes[sizeof(golden)] == 0xa5);

    wang_value_handle_t imported = 0;
    CHECK(wang_embed_record_import(b, BYTES("a"), bytes, needed, &imported) == WANG_OK);
    memset(bytes, 0, sizeof(bytes));
    WangValue label = {0};
    CHECK(imported && wang_embed_value_get_key(b, imported, BYTES("label"), &label) == WANG_OK);
    CHECK(same_text(label));
    CHECK(wang_embed_value_release(b, imported) == WANG_OK);
    return 1;
}

static int exercise(WangEngine** a, WangEngine** b, Probe* p) {
    WangConfig cfg = {0};
    cfg.error_cb = diagnostic;
    cfg.error_user = p;
    cfg.allow_ffi = 1;
    cfg.allow_native_pointer = 1;
    CHECK(wang_embed_abi_version() == WANG_EMBED_ABI_VERSION);
    CHECK(open_engine(&cfg, a));
    CHECK(wang_embed_register_host_fn(*a, BYTES("host_echo"), echo, p) == WANG_OK);
    CHECK(wang_embed_eval(*a, BYTES(writer), NULL) == WANG_OK);
    CHECK(refuse_mismatches(&cfg, *a, p));
    CHECK(open_engine(&cfg, b) && *a != *b);
    CHECK(wang_embed_eval(*b, BYTES(reader), NULL) == WANG_OK);
    CHECK(observe(*a, *b, p));
    CHECK(transfer(a, *b));
    return 1;
}

int main(void) {
    WangEngine *a = NULL, *b = NULL;
    Probe p = {0};
    int ok = exercise(&a, &b, &p);
    if (b && b != a) wang_embed_shutdown(b);
    if (a) wang_embed_shutdown(a);
    if (!ok || p.errors != 3 || p.calls != 2) {
        fprintf(stderr, "diagnostics=%d calls=%d last=%d %s\n", p.errors, p.calls,
                (int)p.code, p.message);
        return 1;
    }
    puts("embed-abi: 6 mismatches refused; callbacks, opaque children and WNGR1 passed");
    return 0;
}
