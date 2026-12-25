/* Run against the production byte-op source with an allocator that must never
 * be entered while a caller-stack read window is constructed. */
#include <assert.h>
#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#undef _WIN32

typedef uint64_t t_u64;
typedef struct TWangStr {
    char *data;
    uint64_t len, cap, owner_len;
    struct TWangStr *owner;
} TWangStr;
static unsigned allocations, releases, failures;

static void *t_alloc(size_t n) { ++allocations; return malloc(n); }
static void t_free(void *p) { ++releases; free(p); }
static void t_copy(void *dst, const void *src, size_t n) { memcpy(dst, src, n); }
static void t_zero(void *dst, size_t n) { memset(dst, 0, n); }
static TWangStr *t_wstr_new(const char *s, int64_t n) {
    TWangStr *out = (TWangStr *)t_alloc(sizeof(*out));
    if (!out) return NULL;
    out->data = (char *)t_alloc((size_t)n + 1u);
    if (!out->data) { t_free(out); return NULL; }
    if (s && n) t_copy(out->data, s, (size_t)n);
    out->data[n] = 0;
    out->len = out->cap = (uint64_t)n;
    out->owner_len = 0;
    out->owner = 0;
    return out;
}
static TWangStr *t_decode_crypto_hex(const TWangStr *s) {
    (void)s; ++allocations; return NULL;
}
static void wang_fail(const char *msg, size_t n) { (void)msg; (void)n; ++failures; }
#include "../../src/bytes_runtime.inc"

int main(void) {
    char marker[] = "abcd";
    TWangStr owner = { marker, 4, 4, 0, 0 };
    TWangStr view = { 0, 0, 0, 0, 0 };
    int64_t owner_ptr = (intptr_t)&owner, view_ptr = (intptr_t)&view;
    assert(wang_bytes_op(12, owner_ptr, 1, 3, view_ptr) == view_ptr);
    assert(view.data == marker + 1 && view.len == 2 && view.cap == 2);
    marker[1] = 'X';
    assert(wang_bytes_op(2, view_ptr, 0, 0, 0) == 'X');
    assert(wang_bytes_op(12, owner_ptr, 4, 4, view_ptr) == view_ptr);
    assert(view.data == marker + 4 && view.len == 0);
    assert(wang_bytes_op(12, owner_ptr, -1, 4, view_ptr) == 0);
    assert(wang_bytes_op(12, owner_ptr, 2, INT64_MAX, view_ptr) == 0);
    assert(failures == 2 && allocations == 0);

    const int64_t some_u8 = 1 << 8;
    marker[0] = 0;
    ((unsigned char *)marker)[1] = 255;
    assert(wang_bytes_op(13, owner_ptr, 0, some_u8, 0) == some_u8);
    assert(wang_bytes_op(13, owner_ptr, 1, some_u8, 0) == (some_u8 | 255));
    assert(wang_bytes_op(13, owner_ptr, INT64_MIN, some_u8, 0) == 0);
    assert(wang_bytes_op(13, owner_ptr, INT64_MAX, some_u8, 0) == 0);
    assert(wang_bytes_op(13, owner_ptr, 4, some_u8, 0) == 0);
    TWangStr empty = { 0, 0, 0, 0, 0 };
    assert(wang_bytes_op(13, (intptr_t)&empty, 0, some_u8, 0) == 0);
    assert(failures == 2 && allocations == 0);
    /* Independent op0 allocation, not the stack owner or view above. */
    int64_t owned = wang_bytes_op(0, 2, 0, 0, 0);
    TWangStr *bytes = (TWangStr *)(intptr_t)owned;
    assert(bytes && allocations == 2 && releases == 0);
    bytes->data[0] = 'A';
    bytes->data[1] = (char)255;
    assert(wang_bytes_op(14, owned, 5, 0, 0) == 1);
    assert(bytes->len == 5 && bytes->cap == 5 && allocations == 3 && releases == 1);
    assert(bytes->data[0] == 'A' && (unsigned char)bytes->data[1] == 255);
    for (size_t i = 2; i <= 5; ++i) assert(bytes->data[i] == 0);
    assert(wang_bytes_op(14, owned, 5, 0, 0) == 1);
    assert(wang_bytes_op(14, owned, 3, 0, 0) == 0);
    assert(bytes->len == 5 && allocations == 3 && releases == 1 && failures == 2);
    t_free(bytes->data);
    t_free(bytes);
    assert(allocations == releases);
    return 0;
}
