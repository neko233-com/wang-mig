/* Independent Windows x64 C11 consumer of the public header. Link the
 * measured wang_embed.dll.lib, not wang_embed.lib; no private Rust symbols. */
#include "wang_embed.h"
#include <stdio.h>
#include <string.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "checked package ceiling at %d: %s\n", __LINE__, #expr); \
    return 0; \
} } while (0)
#define BYTES(s) (s), (sizeof(s) - 1u)

_Static_assert(WANG_EMBED_ABI_VERSION == 2, "abi v2");
_Static_assert(sizeof(WangConfig) == 80 && _Alignof(WangConfig) == 8, "x64 config");
_Static_assert(sizeof(WangValue) == 48 && _Alignof(WangValue) == 8, "x64 value");
_Static_assert(sizeof(WangError) == 56 && _Alignof(WangError) == 8, "x64 diagnostic");

typedef struct {
    unsigned calls;
    int64_t argument;
    unsigned errors;
    int32_t status;
    char message[512];
} Probe;

static WangValue integer(int64_t value) {
    WangValue out = {0};
    out.kind = WANG_KIND_INT;
    out.i = value;
    return out;
}

static int32_t echo_count(void* user, const WangValue* args, size_t argc, WangValue* out) {
    Probe* p = user;
    ++p->calls;
    if (argc != 1 || !args || !out || args[0].kind != WANG_KIND_INT) {
        return WANG_ERR_INVALID;
    }
    p->argument = args[0].i;
    *out = integer(p->argument);
    return WANG_OK;
}

static void record_error(void* user, const WangError* error) {
    Probe* p = user;
    ++p->errors;
    p->status = WANG_ERR_UNKNOWN;
    p->message[0] = '\0';
    if (!error || !error->message || !error->message_len ||
        error->message_len >= sizeof(p->message)) {
        return;
    }
    /* Engine-owned pointer is used only during this callback, never retained. */
    p->status = error->code;
    memcpy(p->message, error->message, error->message_len);
    p->message[error->message_len] = '\0';
}

static const char allowed[] =
    "import minstd as dice;\n"
    "extern fn echo_count(value: int64) -> int64;\n"
    "hot var saved: int64 = 11;\n"
    "fn main() -> int64 { return echo_count(dice.step(1)); }\n"
    "fn inspect() -> int64 { return saved; }\n"
    "fn bump() -> int64 { saved += 1; return saved; }\n";

/* Only submitted to checked evaluation expecting pre-initialization refusal.
 * The alternate body is benign and has no host callbacks or I/O. */
static const char refused[] =
    "import flags as command_flags;\n"
    "hot var saved: int64 = 99;\n"
    "fn main() -> int64 { return saved; }\n"
    "fn inspect() -> int64 { return saved; }\n";

static int exercise(WangEngine** engine, Probe* p) {
    static const char* const packages[] = { "minstd" };
    WangConfig config = {0};
    config.allowed_modules = packages;
    config.allowed_count = sizeof(packages) / sizeof(packages[0]);
    config.error_cb = record_error;
    config.error_user = p;
    config.allow_ffi = 1;
    config.allow_native_pointer = 1;

    CHECK(wang_embed_abi_version() == WANG_EMBED_ABI_VERSION);
    CHECK(wang_embed_init_checked(WANG_EMBED_ABI_VERSION, sizeof(WangConfig),
        sizeof(WangValue), sizeof(WangError), &config, engine) == WANG_OK && *engine);
    CHECK(wang_embed_register_host_fn(*engine, BYTES("echo_count"), echo_count, p) == WANG_OK);

    WangValue value = integer(-123);
    CHECK(wang_embed_eval(*engine, BYTES(allowed), &value) == WANG_OK);
    CHECK(value.kind == WANG_KIND_INT && value.i == 48271);
    CHECK(p->calls == 1 && p->argument == 48271 && p->errors == 0);

    CHECK(wang_embed_call(*engine, NULL, 0, BYTES("inspect"), NULL, 0, &value) == WANG_OK);
    CHECK(value.kind == WANG_KIND_INT && value.i == 11);
    CHECK(wang_embed_call(*engine, NULL, 0, BYTES("bump"), NULL, 0, &value) == WANG_OK);
    CHECK(value.kind == WANG_KIND_INT && value.i == 12);

    static const char marker[] = "caller-owned";
    WangValue sentinel = {0};
    sentinel.kind = WANG_KIND_STR;
    sentinel.s = marker;
    sentinel.s_len = sizeof(marker) - 1u;
    value = sentinel;
    CHECK(wang_embed_eval(*engine, BYTES(refused), &value) == WANG_ERR_COMPILE);
    CHECK(value.kind == sentinel.kind && value.i == sentinel.i && value.u == sentinel.u &&
          value.f == sentinel.f && value.s == sentinel.s && value.s_len == sentinel.s_len);
    CHECK(p->errors == 1 && p->status == WANG_ERR_COMPILE && p->calls == 1);
    CHECK(strstr(p->message, "checked host package ceiling does not authorize `flags`") != NULL);

    CHECK(wang_embed_call(*engine, NULL, 0, BYTES("inspect"), NULL, 0, &value) == WANG_OK);
    CHECK(value.kind == WANG_KIND_INT && value.i == 12 && p->calls == 1);
    CHECK(wang_embed_call(*engine, NULL, 0, BYTES("main"), NULL, 0, &value) == WANG_OK);
    CHECK(value.kind == WANG_KIND_INT && value.i == 48271);
    CHECK(p->calls == 2 && p->argument == 48271 && p->errors == 1);
    return 1;
}

int main(void) {
    WangEngine* engine = NULL;
    Probe p = {0};
    int ok = exercise(&engine, &p);
    if (engine) wang_embed_shutdown(engine);
    if (!ok) {
        fprintf(stderr, "callbacks=%u diagnostics=%u status=%d %s\n",
                p.calls, p.errors, (int)p.status, p.message);
        return 1;
    }
    puts("embed package ceiling: minstd=48271; flags refused; state=12; callbacks=2");
    return 0;
}
