/* Standalone Windows x64 host. Run write, migrate, read as separate processes
 * in that order, with the same NEW private directory. No VM, handles, schema
 * pointers or heap allocations cross the boundary. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include "wang_embed.h"
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define CHECK(x) do { if (!(x)) { \
    fprintf(stderr, "WNGR1 persistence check failed at line %d: %s\n", __LINE__, #x); \
    return 0; \
} } while (0)
#define WR_ID "r", 1
#define WR_SOURCE L"original.wngr"
#define WR_SLOT L"slot.wngr"
#define WR_STAGE L"stage.wngr"

/* Independent expected byte images. No packing, C object layout, or Wang
 * serializer is used to compute the oracle. The title includes U+732B and NUL. */
#define WR_HEAD(v,n) 'W','N','G','R',1, 1,'r', v,0,0,0, n,0
#define WR_NUM(id,n) id,0,0,0, 4, 4,0,0,0, n,0,0,0
#define WR_RETIRED 2,0,0,0, 1, 1,0,0,0, 1
#define WR_TEXT(c) 3,0,0,0, 12, 1,0,0,0, c
#define WR_TITLE 3,0,0,0, 12, 5,0,0,0, 0xe7,0x8c,0xab,0,'!'

static const uint8_t original[] = {WR_HEAD(1,3), WR_NUM(1,41), WR_RETIRED, WR_TITLE};
static const uint8_t prior[] = {WR_HEAD(3,4), WR_NUM(1,91), WR_TEXT('P'), WR_NUM(4,92), WR_NUM(5,93)};
static const uint8_t middle[] = {WR_HEAD(2,3), WR_NUM(1,41), WR_TITLE, WR_NUM(4,7)};
static const uint8_t migrated[] = {WR_HEAD(3,4), WR_NUM(1,41), WR_TITLE, WR_NUM(4,7), WR_NUM(5,9)};
static const uint8_t reduced[] = {WR_HEAD(4,2), WR_NUM(1,41), WR_TITLE};

/* Each release installs its own checked declaration. Deliberately use different
 * initializer values from both files. V3 reuses "hp" for a NEW numeric ID. */
static const char *const sources[] = {
    "@WangRecord(id=\"r\",version=1) class OldSave {"
    "@WangField(id=3) label:string; @WangField(id=1) hp:int32; @WangField(id=2) active:bool; }"
    "var saved:OldSave = new OldSave {label:\"A\",hp:11,active:false};"
    "fn checkpoint(){saved = new OldSave {label:\"猫\\0!\",hp:41,active:true};}"
    "fn expose()->OldSave{return saved;} fn apply(v:OldSave){saved=v;}",

    "@WangRecord(id=\"r\",version=2) @WangReservedField(id=2,wire=\"bool\") class Upgrade {"
    "@WangField(id=4) level:int32; @WangField(id=3) title:string; @WangField(id=1) health:int32; }"
    "var saved:Upgrade = new Upgrade {level:7,title:\"B\",health:22};"
    "fn expose()->Upgrade{return saved;}",

    "@WangRecord(id=\"r\",version=3) @WangReservedField(id=2,wire=\"bool\") class Latest {"
    "@WangField(id=5) hp:int32; @WangField(id=1) score:int32;"
    "@WangField(id=4) level:int32; @WangField(id=3) title:string; }"
    "var saved:Latest = new Latest {hp:9,score:33,level:99,title:\"C\"};"
    "fn checkpoint(){saved = new Latest {hp:93,score:91,level:92,title:\"P\"};}"
    "fn expose()->Latest{return saved;} fn apply(v:Latest){saved=v;}",

    "@WangRecord(id=\"r\",version=4) @WangReservedField(id=2,wire=\"bool\")"
    "@WangReservedField(id=4,wire=\"int32\") @WangReservedField(id=5,wire=\"int32\") class Reader {"
    "@WangField(id=1) points:int32; @WangField(id=3) name:string; }"
    "var saved:Reader = new Reader {points:44,name:\"D\"};"
    "fn expose()->Reader{return saved;} fn apply(v:Reader){saved=v;}"
};

typedef struct { uint8_t data[96]; size_t n; } Image;
typedef struct {
    WangEngine *vm;
    uint64_t keeper;
    Image cold;
    const char *field;
    int64_t initial;
} Host;
enum { WR_OLD, WR_MID, WR_LATEST, WR_REDUCED, WR_HOSTS };
#define WR_IS(img,bytes) ((img).n == sizeof(bytes) && memcmp((img).data,(bytes),sizeof(bytes)) == 0)

static int load(const wchar_t *path, Image *out) {
    HANDLE file = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    LARGE_INTEGER size;
    DWORD got = 0;
    int ok = GetFileSizeEx(file, &size) && size.QuadPart > 0 &&
             size.QuadPart <= (LONGLONG)sizeof(out->data) &&
             ReadFile(file, out->data, (DWORD)size.QuadPart, &got, NULL) &&
             (LONGLONG)got == size.QuadPart;
    CHECK(CloseHandle(file) && ok);
    out->n = got;
    return 1;
}

static int create(const wchar_t *path, const Image *in) {
    CHECK(in->n && in->n <= sizeof(in->data));
    HANDLE file = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    int ok = WriteFile(file, in->data, (DWORD)in->n, &written, NULL) && written == in->n;
    CHECK(CloseHandle(file) && ok);
    return 1;
}

static int snapshot(Host *h, Image *out) {
    return wang_embed_record_export(h->vm, NULL, 0, "saved", 5, out->data, sizeof(out->data),
                                    &out->n) == WANG_OK && out->n && out->n <= sizeof(out->data);
}

static int keeper_ok(Host *h) {
    WangValue v = {0};
    return wang_embed_value_get_key(h->vm, h->keeper, h->field, strlen(h->field), &v) == WANG_OK &&
           v.kind == WANG_KIND_INT && v.i == h->initial;
}

static int unchanged(Host *h) {
    Image now;
    return wang_embed_result_handle(h->vm) == h->keeper && keeper_ok(h) &&
           snapshot(h, &now) && now.n == h->cold.n && !memcmp(now.data, h->cold.data, now.n);
}

static int install(Host *h, int which) {
    static const char *const fields[] = {"hp", "health", "score", "points"};
    static const int64_t initial[] = {11, 22, 33, 44};
    WangConfig config = {0};
    WangValue v = {0};
    h->field = fields[which];
    h->initial = initial[which];
    CHECK(wang_embed_init(&config, &h->vm) == WANG_OK && h->vm);
    CHECK(wang_embed_eval(h->vm, sources[which], strlen(sources[which]), NULL) == WANG_OK);
    CHECK(snapshot(h, &h->cold));
    CHECK(wang_embed_call(h->vm, NULL, 0, "expose", 6, NULL, 0, &v) == WANG_OK && v.kind == WANG_KIND_OBJ);
    h->keeper = wang_embed_result_handle(h->vm);
    CHECK(h->keeper && unchanged(h));
    return 1;
}

static int writer(Host *a, Host *c) {
    WangValue v = {0};
    Image source, slot;
    CHECK(wang_embed_call(a->vm, NULL, 0, "checkpoint", 10, NULL, 0, &v) == WANG_OK);
    CHECK(wang_embed_call(c->vm, NULL, 0, "checkpoint", 10, NULL, 0, &v) == WANG_OK);
    CHECK(snapshot(a, &source) && WR_IS(source, original));
    CHECK(snapshot(c, &slot) && WR_IS(slot, prior));
    CHECK(keeper_ok(a) && keeper_ok(c));
    CHECK(create(WR_SOURCE, &source) && create(WR_SLOT, &slot));
    return 1;
}

/* One real call per step. A refusal is distinct from a broken host or a
 * damaged output sentinel. On success, require the published byte image. */
static int step(Host *from, Host *to, const Image *in, const Image *seed, Image *out) {
    Image sentinel;
    memset(sentinel.data, 0xa5, sizeof(sentinel.data));
    sentinel.n = SIZE_MAX;
    *out = sentinel;
    int32_t status = wang_embed_record_migrate(from->vm, to->vm, WR_ID, in->data, in->n,
                                              seed->data, seed->n, out->data, sizeof(out->data), &out->n);
    if (status == WANG_ERR_INVALID && out->n == sentinel.n &&
        !memcmp(out->data, sentinel.data, sizeof(out->data))) return 0;
    return status == WANG_OK && out->n && out->n <= sizeof(out->data) ? 1 : -1;
}

enum { WR_REJECT_OLD = 1, WR_REJECT_MIDDLE, WR_PUBLISHED };

/* No flag telling the publisher which inputs are expected to fail. The
 * same host path withholds the file until BOTH conversions have succeeded. */
static int publish(Host *a, Host *b, Host *c, const Image *input, const Image *seed) {
    Image second, result;
    int rc = step(a, b, input, &b->cold, &second);
    if (rc == 0) return WR_REJECT_OLD;
    CHECK(rc == 1 && WR_IS(second, middle));
    rc = step(b, c, &second, seed, &result);
    if (rc == 0) return WR_REJECT_MIDDLE;
    CHECK(rc == 1 && WR_IS(result, migrated));
    CHECK(unchanged(a) && unchanged(b) && unchanged(c));
    CHECK(create(WR_STAGE, &result) && MoveFileExW(WR_STAGE, WR_SLOT, MOVEFILE_REPLACE_EXISTING));
    return WR_PUBLISHED;
}

static int intact(Host *a, Host *b, Host *c) {
    Image source, slot;
    CHECK(load(WR_SOURCE, &source) && WR_IS(source, original));
    CHECK(load(WR_SLOT, &slot) && WR_IS(slot, prior));
    CHECK(GetFileAttributesW(WR_STAGE) == INVALID_FILE_ATTRIBUTES && GetLastError() == ERROR_FILE_NOT_FOUND);
    CHECK(unchanged(a) && unchanged(b) && unchanged(c));
    return 1;
}

static int migrator(Host *a, Host *b, Host *c) {
    Image source = {0}, slot, out;
    CHECK(intact(a, b, c));
    CHECK(load(WR_SOURCE, &source) && WR_IS(source, original));
    CHECK(wang_embed_record_preflight(a->vm, b->vm, WR_ID) == WANG_ERR_INVALID);
    CHECK(wang_embed_record_preflight(b->vm, c->vm, WR_ID) == WANG_ERR_INVALID);
    CHECK(step(a, c, &source, &c->cold, &out) == 0); /* Can't skip the middle. */
    CHECK(load(WR_SLOT, &slot) && WR_IS(slot, prior));
    CHECK(step(c, b, &slot, &b->cold, &out) == 0); /* No downgrade. */
    CHECK(intact(a, b, c));

    Image bad = source;
    bad.data[30] = 2; /* ID 2: same-size int8 in place of bool, about to retire. */
    CHECK(publish(a, b, c, &bad, &c->cold) == WR_REJECT_OLD);
    CHECK(intact(a, b, c));

    bad = c->cold;
    CHECK(bad.n == sizeof(prior) && bad.data[35] == 'C');
    bad.data[35] = 0xff; /* Invalid UTF-8 in a retained, otherwise unused seed field. */
    CHECK(publish(a, b, c, &source, &bad) == WR_REJECT_MIDDLE);
    CHECK(intact(a, b, c));
    CHECK(publish(a, b, c, &source, &c->cold) == WR_PUBLISHED);
    CHECK(unchanged(a) && unchanged(b) && unchanged(c));
    CHECK(load(WR_SOURCE, &source) && WR_IS(source, original));
    CHECK(load(WR_SLOT, &slot) && WR_IS(slot, migrated));
    return 1;
}

static int refused(Host *h, const Image *in) {
    uint64_t slot = h->keeper;
    CHECK(wang_embed_record_import(h->vm, WR_ID, in->data, in->n, &slot) == WANG_ERR_INVALID);
    CHECK(slot == h->keeper && unchanged(h));
    return 1;
}

static int restore(Host *h, const Image *in, const uint8_t *expected, size_t n) {
    uint64_t token = 0;
    WangValue arg = {0}, out = {0};
    Image actual;
    CHECK(wang_embed_record_import(h->vm, WR_ID, in->data, in->n, &token) == WANG_OK);
    CHECK(token && token != h->keeper && unchanged(h));
    arg.kind = WANG_KIND_HANDLE;
    arg.u = token;
    CHECK(wang_embed_call(h->vm, NULL, 0, "apply", 5, &arg, 1, &out) == WANG_OK);
    CHECK(wang_embed_value_release(h->vm, token) == WANG_OK);
    CHECK(keeper_ok(h)); /* The original result is still owned, not rebound. */
    CHECK(snapshot(h, &actual) && actual.n == n && !memcmp(actual.data, expected, n));
    return 1;
}

static int reader(Host *a, Host *c, Host *d) {
    Image source = {0}, slot = {0};
    CHECK(load(WR_SOURCE, &source) && WR_IS(source, original));
    CHECK(load(WR_SLOT, &slot) && WR_IS(slot, migrated));
    CHECK(wang_embed_record_preflight(a->vm, d->vm, WR_ID) == WANG_OK);
    CHECK(wang_embed_record_preflight(c->vm, d->vm, WR_ID) == WANG_OK);
    CHECK(refused(a, &slot) && refused(c, &source));
    Image bad = source;
    bad.data[7] = 2; /* Future writer, every other byte equal. */
    CHECK(refused(a, &bad));
    bad = source;
    bad.data[30] = 2;
    CHECK(refused(d, &bad)); /* Pinned retired type, no missing required ID. */
    bad = slot;
    bad.data[6] = 's'; /* Another schema ID. */
    CHECK(refused(c, &bad));
    bad = slot;
    --bad.n;
    CHECK(refused(c, &bad));
    /* Keep every required field intact and append a sorted, well-formed
     * unknown one. Rejection must not be caused by a missing field. */
    static const uint8_t extra[] = {WR_NUM(6,8)};
    bad = slot;
    bad.data[11] = 5;
    CHECK(bad.n + sizeof(extra) <= sizeof(bad.data));
    memcpy(bad.data + bad.n, extra, sizeof(extra));
    bad.n += sizeof(extra);
    CHECK(refused(c, &bad));
    CHECK(restore(a, &source, original, sizeof(original)));
    CHECK(restore(c, &slot, migrated, sizeof(migrated)));
    CHECK(restore(d, &source, reduced, sizeof(reduced)));
    return 1;
}

int wmain(int argc, wchar_t **argv) {
    Host hosts[WR_HOSTS] = {0};
    int ok = 0;
    if (argc != 3) return 2;
    int writing = !wcscmp(argv[1], L"write");
    int migrating = !wcscmp(argv[1], L"migrate");
    int reading = !wcscmp(argv[1], L"read");
    if (!writing && !migrating && !reading) return 2;
    if ((writing && !CreateDirectoryW(argv[2], NULL)) || !SetCurrentDirectoryW(argv[2])) return 2;
    Host *a = &hosts[WR_OLD], *b = &hosts[WR_MID], *c = &hosts[WR_LATEST], *d = &hosts[WR_REDUCED];
    if (install(a, WR_OLD) && install(c, WR_LATEST)) {
        if (writing) ok = writer(a, c);
        else if (migrating) ok = install(b, WR_MID) && migrator(a, b, c);
        else ok = install(d, WR_REDUCED) && reader(a, c, d);
    }
    for (int i = 0; i < WR_HOSTS; ++i) {
        Host *h = &hosts[i];
        if (!h->vm) continue;
        if (h->keeper && wang_embed_value_release(h->vm, h->keeper) != WANG_OK) ok = 0;
        wang_embed_shutdown(h->vm);
    }
    if (!ok) return 1;
    puts(writing ? "WNGR1: original and prior written" :
         migrating ? "WNGR1: rejected before publish; 1->2->3 committed" :
                     "WNGR1: detached restore and rejection matrix passed");
    return 0;
}
