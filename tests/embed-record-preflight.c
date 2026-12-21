/* Single-process C11 consumer. The checked declarations and image bytes
 * compared here are produced by this candidate's live engines. */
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
        fprintf(stderr, "embed record preflight failed at line %d\n", __LINE__); \
        goto done; \
    } \
} while (0)

#define SCHEMA "game.room"
#define SCHEMA_LEN (sizeof(SCHEMA) - 1)

static void diagnostic(void* user, const WangError* error) {
    int* count = (int*)user;
    if (error && error->code == WANG_ERR_INVALID &&
        error->message && error->message_len > 0) ++*count;
    else *count = -100;
}

static int expose(WangEngine* engine, uint64_t* token) {
    WangValue value = {0};
    if (wang_embed_call(engine, NULL, 0, "expose", 6, NULL, 0, &value) != WANG_OK ||
        value.kind != WANG_KIND_OBJ) return 0;
    *token = wang_embed_result_handle(engine);
    return *token != 0;
}

static int health(WangEngine* engine, uint64_t token, const char* key, int64_t expected) {
    WangValue value = {0};
    return wang_embed_value_get_key(engine, token, key, strlen(key), &value) == WANG_OK &&
           value.kind == WANG_KIND_INT && value.i == expected;
}

int main(void) {
    static const char former[] =
        "@WangRecord(id=\"game.room\", version=1) class Room {"
        "@WangField(id=2) retired:bool; @WangField(id=1) hp:int32; }"
        "var saved:Room = new Room { hp:41, retired:true };"
        "fn expose()->Room { return saved; }";
    static const char next[] =
        "@WangRecord(id=\"game.room\", version=2) @WangReservedField(id=2, wire=\"bool\") "
        "class Renamed { @WangField(id=1) health:int32; }"
        "var saved:Renamed = new Renamed { health:77 };"
        "fn expose()->Renamed { return saved; }";
    static const char extended[] =
        "@WangRecord(id=\"game.room\", version=3) @WangReservedField(id=2, wire=\"bool\") "
        "class Extended { @WangField(id=1) health:int32; @WangField(id=4) @Default(9) level:int; }";
    WangConfig config = {0};
    WangEngine* writer = open_engine(&config);
    WangEngine* reader = open_engine(&config);
    WangEngine* added = open_engine(&config);
    int writer_errors = 0, reader_errors = 0, added_errors = 0;
    int status = 1;
    uint64_t old = 0, live = 0, imported = 0;
    size_t used = 0;
    uint8_t bytes[128];

    CHECK(writer && reader && added && wang_embed_abi_version() == WANG_EMBED_ABI_VERSION);
    CHECK(wang_embed_eval(writer, former, sizeof(former) - 1, NULL) == WANG_OK);
    CHECK(wang_embed_eval(reader, next, sizeof(next) - 1, NULL) == WANG_OK);
    CHECK(wang_embed_eval(added, extended, sizeof(extended) - 1, NULL) == WANG_OK);
    wang_embed_set_error_cb(writer, diagnostic, &writer_errors);
    wang_embed_set_error_cb(reader, diagnostic, &reader_errors);
    wang_embed_set_error_cb(added, diagnostic, &added_errors);
    CHECK(expose(writer, &old) && expose(reader, &live));
    CHECK(wang_embed_record_preflight(writer, writer, SCHEMA, SCHEMA_LEN) == WANG_OK);
    CHECK(wang_embed_record_preflight(writer, reader, SCHEMA, SCHEMA_LEN) == WANG_OK);
    CHECK(wang_embed_record_preflight(writer, added, SCHEMA, SCHEMA_LEN) == WANG_ERR_INVALID);
    CHECK(writer_errors == 0 && reader_errors == 0 && added_errors == 1);
    CHECK(wang_embed_record_preflight(reader, writer, SCHEMA, SCHEMA_LEN) == WANG_ERR_INVALID);
    CHECK(writer_errors == 1 && reader_errors == 0 && added_errors == 1);
    CHECK(wang_embed_result_handle(writer) == old && wang_embed_result_handle(reader) == live);
    CHECK(health(writer, old, "hp", 41) && health(reader, live, "health", 77));

    /* Normal import remains mandatory; it publishes only a detached object. */
    CHECK(wang_embed_record_export(writer, NULL, 0, "saved", 5, bytes, sizeof(bytes), &used) == WANG_OK);
    CHECK(used > 0 && used <= sizeof(bytes));
    CHECK(wang_embed_record_import(added, SCHEMA, SCHEMA_LEN, bytes, used, &imported) == WANG_ERR_INVALID);
    CHECK(imported == 0 && added_errors == 2);
    CHECK(wang_embed_record_import(reader, SCHEMA, SCHEMA_LEN, bytes, used, &imported) == WANG_OK);
    CHECK(imported != 0 && health(reader, imported, "health", 41));
    CHECK(health(reader, live, "health", 77));
    CHECK(wang_embed_value_release(reader, imported) == WANG_OK);
    CHECK(wang_embed_value_release(reader, live) == WANG_OK);
    CHECK(wang_embed_value_release(writer, old) == WANG_OK);
    status = 0;
    puts("embed record preflight: ok");
done:
    if (added) wang_embed_shutdown(added);
    if (reader) wang_embed_shutdown(reader);
    if (writer) wang_embed_shutdown(writer);
    return status;
}
