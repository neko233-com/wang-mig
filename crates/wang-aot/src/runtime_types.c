/* AOT runtime object/container types for the Wang Cranelift backend.
 *
 * This file owns the heap handles lowered by the AOT type-system lane:
 * struct/class instances, lists/arrays, maps, sets, queues, the test-only
 * mock registry and float slot reinterpreting helpers. Allocations go
 * through the shared fs free-list heap (`wang_rt_alloc`/`wang_rt_free`), so
 * released temporaries are recycled rather than retained in a private bump.
 *
 * Slot encoding (64-bit int64_t bit pattern, passed across the C ABI):
 *   - int/bool : raw integer bits (bool 0/1)
 *   - string   : WangStr* (see runtime.c layout)
 *   - handle   : pointer to one of the structs below
 *   - float    : raw IEEE-754 bits, round-tripped through wang_f64_bits /
 *                wang_bits_f64
 *
 * Tag for structural equality (passed from generated code):
 *   0 = scalar int, 1 = string, 2 = opaque handle, 3 = floating-point equality
 */

#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if defined(WANG_FREESTANDING)
#if defined(_WIN32) && defined(WANG_TYPES_SOURCE_MARKER)
/* /Gy: the build checks this unreferenced definition; it is not a PE root. */
void WANG_TYPES_SOURCE_MARKER(void) {}
#endif
typedef unsigned char t_u8;
typedef long long t_i64;
typedef unsigned long long t_u64;
typedef void *t_ptr;
typedef const void *t_cptr;

extern t_ptr wang_rt_alloc(t_u64 size);
extern void wang_rt_free(t_ptr p);
extern void wang_fail(const char *ptr, t_i64 len);

/* All types-side strings/containers live on the shared fs free-list heap;
 * the bump arena is gone so released temporaries are recycled. */
static t_ptr t_alloc(t_u64 n) {
    return wang_rt_alloc(n);
}

static void t_free(t_ptr p) {
    wang_rt_free(p);
}

static void t_copy(void *dst, const void *src, t_u64 n) {
    t_u8 *d = (t_u8 *)dst;
    const t_u8 *s = (const t_u8 *)src;
    for (t_u64 i = 0; i < n; ++i) {
        d[i] = s[i];
    }
}

static void t_zero(void *dst, t_u64 n) {
    t_u8 *d = (t_u8 *)dst;
    for (t_u64 i = 0; i < n; ++i) {
        d[i] = 0;
    }
}

typedef t_i64 slot_t;

/* Freestanding branch has no <stdint.h>; define the ABI widths used below. */
typedef long long int64_t;
typedef unsigned long long uint64_t;
typedef long long intptr_t;
typedef unsigned int uint32_t;
typedef unsigned char uint8_t;

/* Freestanding has no <stdint.h> limit macros either. */
#ifndef INT64_MAX
#define INT64_MAX 9223372036854775807LL
#endif
#ifndef INT64_MIN
#define INT64_MIN (-INT64_MAX - 1LL)
#endif
#ifndef UINT64_MAX
#define UINT64_MAX 18446744073709551615ULL
#endif

#else
#define _CRT_SECURE_NO_WARNINGS 1
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#if defined(_WIN32)
#include <stdio.h>
#else
#include <unistd.h>
#include <errno.h>
#include <pthread.h>
#include <stdio.h>
#include <time.h>
#endif

extern void wang_fail(const char *ptr, int64_t len);
#define t_free(p) free(p)
#define t_zero(p, n) memset((p), 0, (n))
#define t_copy(p, src, n) memcpy((p), (src), (n))

typedef int64_t slot_t;

typedef int64_t t_i64;
typedef uint64_t t_u64;
typedef void *t_ptr;

static void *t_alloc(uint64_t n) {
    void *p = malloc((size_t)n);
    if (p == NULL) {
        abort();
    }
    return p;
}
#endif

/* Mirrors runtime.c WangStr: data, len, cap. A view additionally records its
 * ultimate owner header and the owner length snapshot taken at creation;
 * byte owners link themselves, immutable strings leave the owner link null. */
typedef struct TWangStr {
    char *data;
#if defined(WANG_FREESTANDING)
    t_u64 len;
    t_u64 cap;
    t_u64 owner_len;
#else
    size_t len;
    size_t cap;
    size_t owner_len;
#endif
    struct TWangStr *owner;
} TWangStr;

typedef struct WangObj {
    int64_t field_count;
    slot_t *slots;
    int64_t type_id; /* stable FNV-1a of the class/struct key; 0 = untyped */
} WangObj;

typedef struct WangSeq {
    int64_t tag; /* 2 = JSON array / list */
    int64_t len;
    int64_t cap;
    int64_t head; /* ring head, used by the queue only */
    slot_t *items;
} WangSeq;

typedef struct WangMapEntry {
    slot_t key;
    slot_t val;
    int64_t owned_key; /* 1 when key is a map-owned cloned TWangStr */
} WangMapEntry;

typedef struct WangMap {
    int64_t tag; /* 1 = JSON object / map */
    int64_t len;
    int64_t cap;
    WangMapEntry *entries;
    /* Open-addressing index into entries (entry index + 1, 0 = empty).
     * Entries stay dense and in insertion order for Keys/Values/JSON order. */
    slot_t *index;
    int64_t index_cap;
    int64_t key_tag;
} WangMap;

/* JSON value kinds (slot classification). */
enum {
    T_JSON_NULL = 0,
    T_JSON_OBJECT = 1,
    T_JSON_ARRAY = 2,
    T_JSON_STR = 3,
    T_JSON_NUM = 4,
    T_JSON_BOOL = 5,
    T_JSON_FLOAT = 6
};

/* ------------------------------------------------------------------ */
/* shared helpers                                                      */
/* ------------------------------------------------------------------ */

static int t_slot_eq(slot_t a, slot_t b, int64_t tag) {
    if (tag == 3) {
        union { slot_t bits; double value; } left, right;
        left.bits = a;
        right.bits = b;
        return left.value == right.value;
    }
    if (tag == 1) {
        const TWangStr *sa = (const TWangStr *)(intptr_t)a;
        const TWangStr *sb = (const TWangStr *)(intptr_t)b;
        if (sa == 0 || sb == 0) {
            return a == b;
        }
        if (sa->len != sb->len) {
            return 0;
        }
#if defined(WANG_FREESTANDING)
        for (t_u64 i = 0; i < sa->len; ++i) {
            if (sa->data[i] != sb->data[i]) {
                return 0;
            }
        }
        return 1;
#else
        return memcmp(sa->data, sb->data, sa->len) == 0;
#endif
    }
    return a == b;
}

/* Grow a slot array; returns the (possibly relocated) item pointer. */
static slot_t *t_slot_grow(slot_t *old, int64_t old_cap, int64_t new_cap) {
#if defined(WANG_FREESTANDING)
    slot_t *n = (slot_t *)t_alloc((t_u64)new_cap * sizeof(slot_t));
    if (n == 0) {
        wang_fail("collection allocation failed", 28);
        return old;
    }
    if (old != 0) {
        t_copy(n, old, (t_u64)old_cap * sizeof(slot_t));
    }
    return n;
#else
    slot_t *n = (slot_t *)realloc(old, (size_t)new_cap * sizeof(slot_t));
    if (n == NULL) wang_fail("collection allocation failed", 28);
    return n;
#endif
}

/* ------------------------------------------------------------------ */
/* struct / class instances                                            */
/* ------------------------------------------------------------------ */

int64_t wang_obj_new(int64_t field_count) {
    if (field_count < 0) {
        field_count = 0;
    }
    WangObj *obj = (WangObj *)t_alloc(sizeof(WangObj));
    if (obj == 0) {
        return 0;
    }
    obj->field_count = field_count;
    obj->type_id = 0;
    obj->slots = field_count > 0
        ? (slot_t *)t_alloc((t_u64)field_count * sizeof(slot_t))
        : 0;
#if defined(WANG_FREESTANDING)
    if (obj->slots != 0) {
        t_zero(obj->slots, (t_u64)field_count * sizeof(slot_t));
    }
#else
    for (int64_t i = 0; i < field_count; ++i) {
        obj->slots[i] = 0;
    }
#endif
    return (int64_t)(intptr_t)obj;
}

int64_t wang_obj_set_type(int64_t obj, int64_t type_id) {
    WangObj *o = (WangObj *)(intptr_t)obj;
    if (o != 0) {
        o->type_id = type_id;
    }
    return obj;
}

int64_t wang_obj_type(int64_t obj) {
    WangObj *o = (WangObj *)(intptr_t)obj;
    return o == 0 ? 0 : o->type_id;
}

slot_t wang_obj_get(int64_t obj, int64_t idx) {
    WangObj *o = (WangObj *)(intptr_t)obj;
    if (o == 0 || o->slots == 0 || idx < 0 || idx >= o->field_count) {
        return 0;
    }
    return o->slots[idx];
}

void wang_obj_set(int64_t obj, int64_t idx, slot_t slot) {
    WangObj *o = (WangObj *)(intptr_t)obj;
    if (o == 0 || o->slots == 0 || idx < 0 || idx >= o->field_count) {
        return;
    }
    o->slots[idx] = slot;
}

/* ------------------------------------------------------------------ */
/* list / array                                                        */
/* ------------------------------------------------------------------ */

static WangSeq *t_seq_alloc(int64_t cap) {
    WangSeq *s = (WangSeq *)t_alloc(sizeof(WangSeq));
    if (s == 0) {
        return 0;
    }
    s->tag = 2;
    s->len = 0;
    s->cap = cap;
    s->head = 0;
    s->items = (slot_t *)t_alloc((t_u64)cap * sizeof(slot_t));
#if defined(WANG_FREESTANDING)
    t_zero(s->items, (t_u64)cap * sizeof(slot_t));
#else
    for (int64_t i = 0; i < cap; ++i) {
        s->items[i] = 0;
    }
#endif
    return s;
}

int64_t wang_list_new(void) {
    WangSeq *s = t_seq_alloc(4);
    return s == 0 ? 0 : (int64_t)(intptr_t)s;
}

static void t_seq_grow(WangSeq *s) {
    if (s->len < s->cap) {
        return;
    }
    int64_t new_cap = s->cap * 2;
    slot_t *items = t_slot_grow(s->items, s->cap, new_cap);
    s->items = items;
    s->cap = new_cap;
    for (int64_t i = s->len; i < s->cap; ++i) {
        s->items[i] = 0;
    }
}

void wang_list_push(int64_t h, slot_t slot) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0) {
        return;
    }
    t_seq_grow(s);
    s->items[s->len++] = slot;
}

void wang_list_free(int64_t h) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0) {
        return;
    }
    if (s->items != 0) {
        t_free(s->items);
    }
    t_free(s);
}

void wang_list_clear(int64_t h) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0) {
        return;
    }
    s->len = 0;
    s->head = 0;
}

/* Join a List<string> with `sep`. Slots mirror WangStr* (data/len/cap), so a
 * null slot contributes an empty string. The accumulator is sized in one
 * pass to stay linear (no repeated growing concatenation). */
static int64_t t_join_strings(int64_t h, const TWangStr *sep, int brackets) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    int64_t n = s == 0 ? 0 : s->len;
    int64_t seplen = sep == 0 ? 0 : (int64_t)sep->len;

    int64_t total = brackets ? 2 : 0;
    for (int64_t i = 0; i < n; ++i) {
        TWangStr *v = (TWangStr *)(intptr_t)s->items[i];
        total += v == 0 ? 0 : (int64_t)v->len;
        if (i > 0) {
            total += seplen;
        }
    }

    TWangStr *out = (TWangStr *)t_alloc(sizeof(TWangStr));
    out->data = (char *)t_alloc((t_u64)total + 1u);
    out->len = (t_u64)total;
    out->owner = 0;
    out->owner_len = 0;
    out->cap = (t_u64)total;

    int64_t off = 0;
    if (brackets) out->data[off++] = '[';
    for (int64_t i = 0; i < n; ++i) {
        if (i > 0) {
            t_copy(out->data + off, sep->data, (t_u64)seplen);
            off += seplen;
        }
        TWangStr *v = (TWangStr *)(intptr_t)s->items[i];
        int64_t vl = v == 0 ? 0 : (int64_t)v->len;
        if (vl > 0) {
            t_copy(out->data + off, v->data, (t_u64)vl);
        }
        off += vl;
    }
    if (brackets) out->data[off++] = ']';
    out->data[total] = '\0';
    return (int64_t)(intptr_t)out;
}

int64_t wang_list_join(int64_t h, int64_t sep_h) {
    return t_join_strings(h, (const TWangStr *)(intptr_t)sep_h, 0);
}

int64_t wang_string_list_display(int64_t h) {
    TWangStr sep;
    sep.data = ", ";
    sep.len = sep.cap = 2;
    return t_join_strings(h, &sep, 1);
}

slot_t wang_list_pop(int64_t h) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0 || s->len <= 0) {
        wang_fail("pop from empty list", sizeof("pop from empty list") - 1);
        return 0;
    }
    return s->items[--s->len];
}

slot_t wang_list_get(int64_t h, int64_t i) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0 || s->items == 0 || i < 0 || i >= s->len) {
        wang_fail("[E_TRAP_BOUNDS] get index out of bounds", sizeof("[E_TRAP_BOUNDS] get index out of bounds") - 1);
        return 0;
    }
    return s->items[i];
}

slot_t wang_list_set(int64_t h, int64_t i, slot_t slot) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0 || s->items == 0 || i < 0 || i >= s->len) {
        wang_fail("[E_TRAP_BOUNDS] set index out of bounds", sizeof("[E_TRAP_BOUNDS] set index out of bounds") - 1);
        return 0;
    }
    slot_t previous = s->items[i];
    s->items[i] = slot;
    return previous;
}

int64_t wang_list_len(int64_t h) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    return s == 0 ? 0 : s->len;
}

#if defined(WANG_FREESTANDING) && defined(_WIN64) && defined(_M_X64)
#include "dense_list_runtime.inc"
#endif

/* ------------------------------------------------------------------ */
/* S1 ownership handles: rc / weak / arena (single-threaded native)    */
/*                                                                     */
/* The native AOT has no scope destructor, so `strong` is a manual     */
/* counter bumped on explicit clone; release-once lifecycle stays     */
/* the interpreter/Rust unit-test responsibility. `arc<T>` stays       */
/* unsupported in this backend.                                         */
/* ------------------------------------------------------------------ */

typedef struct WangRc {
    slot_t value;
    int64_t strong;
} WangRc;

typedef struct WangWeak {
    WangRc *rc; /* NULL once released; native has no scope drop hook */
} WangWeak;

typedef struct WangArenaRef {
    WangSeq *arena;
    int64_t index;
} WangArenaRef;

int64_t wang_rc_new(slot_t value) {
    WangRc *r = (WangRc *)t_alloc(sizeof(WangRc));
    if (r == 0) {
        return 0;
    }
    r->value = value;
    r->strong = 1;
    return (int64_t)(intptr_t)r;
}

int64_t wang_rc_clone(int64_t h) {
    WangRc *r = (WangRc *)(intptr_t)h;
    if (r != 0) {
        r->strong++;
    }
    return h;
}

slot_t wang_rc_get(int64_t h) {
    WangRc *r = (WangRc *)(intptr_t)h;
    return r == 0 ? 0 : r->value;
}

int64_t wang_rc_count(int64_t h) {
    WangRc *r = (WangRc *)(intptr_t)h;
    if (r == 0) {
        return 0;
    }
    /* Mirror the interpreter: the method-call receiver copy is a short-lived
     * strong handle held for the call, so `strong_count` observes one extra
     * live copy. Native has no separate counted receiver clone, hence +1. */
    return r->strong + 1;
}

int64_t wang_rc_downgrade(int64_t h) {
    WangRc *r = (WangRc *)(intptr_t)h;
    WangWeak *w = (WangWeak *)t_alloc(sizeof(WangWeak));
    if (w == 0) {
        return 0;
    }
    w->rc = r;
    return (int64_t)(intptr_t)w;
}

int64_t wang_weak_upgrade(int64_t h) {
    WangWeak *w = (WangWeak *)(intptr_t)h;
    if (w == 0 || w->rc == 0) {
        return 0;
    }
    w->rc->strong++;
    return (int64_t)(intptr_t)w->rc;
}

int64_t wang_weak_count(int64_t h) {
    WangWeak *w = (WangWeak *)(intptr_t)h;
    if (w == 0 || w->rc == 0) {
        return 0;
    }
    return w->rc->strong;
}

int64_t wang_arena_new(void) {
    WangSeq *s = t_seq_alloc(4);
    if (s == 0) {
        return 0;
    }
    s->tag = 9; /* arena alive */
    return (int64_t)(intptr_t)s;
}

int64_t wang_arena_alloc(int64_t h, slot_t value) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0 || s->tag != 9) {
        return 0;
    }
    t_seq_grow(s);
    int64_t idx = s->len;
    s->items[s->len++] = value;
    WangArenaRef *ref = (WangArenaRef *)t_alloc(sizeof(WangArenaRef));
    if (ref == 0) {
        return 0;
    }
    ref->arena = s;
    ref->index = idx;
    return (int64_t)(intptr_t)ref;
}

void wang_arena_end(int64_t h) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0) {
        return;
    }
    s->tag = 0;
    s->len = 0;
}

int64_t wang_arena_len(int64_t h) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    return (s == 0 || s->tag != 9) ? 0 : s->len;
}

slot_t wang_arena_ref_get(int64_t h) {
    WangArenaRef *ref = (WangArenaRef *)(intptr_t)h;
    if (ref == 0 || ref->arena == 0 || ref->arena->tag != 9) {
        return 0;
    }
    if (ref->index < 0 || ref->index >= ref->arena->len) {
        return 0;
    }
    return ref->arena->items[ref->index];
}

void wang_list_insert(int64_t h, int64_t i, slot_t slot) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0 || i < 0 || i > s->len) {
        wang_fail("[E_TRAP_BOUNDS] insert index out of bounds", sizeof("[E_TRAP_BOUNDS] insert index out of bounds") - 1);
        return;
    }
    t_seq_grow(s);
    for (int64_t j = s->len; j > i; --j) {
        s->items[j] = s->items[j - 1];
    }
    s->items[i] = slot;
    ++s->len;
}

slot_t wang_list_remove(int64_t h, int64_t i) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0 || i < 0 || i >= s->len) {
        wang_fail("[E_TRAP_BOUNDS] remove index out of bounds", sizeof("[E_TRAP_BOUNDS] remove index out of bounds") - 1);
        return 0;
    }
    slot_t out = s->items[i];
    for (int64_t j = i; j + 1 < s->len; ++j) {
        s->items[j] = s->items[j + 1];
    }
    --s->len;
    return out;
}

int64_t wang_list_contains(int64_t h, slot_t slot, int64_t tag) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0) {
        return 0;
    }
    for (int64_t i = 0; i < s->len; ++i) {
        if (t_slot_eq(s->items[i], slot, tag)) {
            return 1;
        }
    }
    return 0;
}

/* Index of the first element equal to `slot`, or -1. Same comparison contract
 * as wang_list_contains so IndexOf/Count and Contains never disagree. */
int64_t wang_list_index_of(int64_t h, slot_t slot, int64_t tag) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0) {
        return -1;
    }
    for (int64_t i = 0; i < s->len; ++i) {
        if (t_slot_eq(s->items[i], slot, tag)) {
            return i;
        }
    }
    return -1;
}

/* Number of elements equal to `slot`; 0 on an empty or null list. */
int64_t wang_list_count(int64_t h, slot_t slot, int64_t tag) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0) {
        return 0;
    }
    int64_t n = 0;
    for (int64_t i = 0; i < s->len; ++i) {
        if (t_slot_eq(s->items[i], slot, tag)) {
            ++n;
        }
    }
    return n;
}

/* Removes the first element equal to `slot`; 1 when something was removed. */
int64_t wang_list_remove_value(int64_t h, slot_t slot, int64_t tag) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0) {
        return 0;
    }
    for (int64_t i = 0; i < s->len; ++i) {
        if (t_slot_eq(s->items[i], slot, tag)) {
            for (int64_t j = i; j + 1 < s->len; ++j) {
                s->items[j] = s->items[j + 1];
            }
            --s->len;
            return 1;
        }
    }
    return 0;
}

int64_t wang_list_is_empty(int64_t h) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    return s == 0 || s->len == 0 ? 1 : 0;
}

slot_t wang_list_first(int64_t h) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0 || s->len <= 0) {
        wang_fail("First on an empty list", sizeof("First on an empty list") - 1);
        return 0;
    }
    return s->items[0];
}

slot_t wang_list_last(int64_t h) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0 || s->len <= 0) {
        wang_fail("Last on an empty list", sizeof("Last on an empty list") - 1);
        return 0;
    }
    return s->items[s->len - 1];
}

void wang_list_swap(int64_t h, int64_t i, int64_t j) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0 || i < 0 || j < 0 || i >= s->len || j >= s->len) {
        wang_fail("[E_TRAP_BOUNDS] swap index out of bounds", sizeof("[E_TRAP_BOUNDS] swap index out of bounds") - 1);
        return;
    }
    slot_t tmp = s->items[i];
    s->items[i] = s->items[j];
    s->items[j] = tmp;
}

void wang_list_reverse(int64_t h) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0) {
        return;
    }
    for (int64_t i = 0, j = s->len - 1; i < j; ++i, --j) {
        slot_t tmp = s->items[i];
        s->items[i] = s->items[j];
        s->items[j] = tmp;
    }
}

/* Sets every existing element; the length is unchanged, so Fill never grows a
 * list by accident. */
void wang_list_fill(int64_t h, slot_t slot) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0) {
        return;
    }
    for (int64_t i = 0; i < s->len; ++i) {
        s->items[i] = slot;
    }
}

/* Keeps the first `n` elements. A negative n clears, an oversized n is a no-op. */
void wang_list_truncate(int64_t h, int64_t n) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0) {
        return;
    }
    if (n < 0) {
        n = 0;
    }
    if (n < s->len) {
        s->len = n;
    }
}

/* Appends a copy of every element of `other`. Self-appending doubles the list
 * because the length is captured before the loop. */
void wang_list_add_range(int64_t h, int64_t other) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    WangSeq *o = (WangSeq *)(intptr_t)other;
    if (s == 0 || o == 0) {
        return;
    }
    int64_t n = o->len;
    for (int64_t i = 0; i < n; ++i) {
        t_seq_grow(s);
        s->items[s->len++] = o->items[i];
    }
}

/* ------------------------------------------------------------------ */
/* map                                                                 */
/* ------------------------------------------------------------------ */

static TWangStr *t_wstr_new(const char *src, int64_t len);

static uint64_t t_map_hash(slot_t key, int64_t tag) {
    uint64_t x;
    if (tag == 1) {
        const TWangStr *s = (const TWangStr *)(intptr_t)key;
        uint64_t h = 1469598103934665603ULL;
        if (s != 0) {
            for (t_u64 i = 0; i < s->len; ++i) {
                h ^= (uint64_t)(unsigned char)s->data[i];
                h *= 1099511628211ULL;
            }
        }
        return h;
    }
    if (tag == 3) {
        union { slot_t bits; double value; } v;
        v.bits = key;
        if (v.value == 0.0) {
            return 0x9e3779b97f4a7c15ULL;
        }
    }
    x = (uint64_t)key;
    x ^= x >> 33;
    x *= 0xff51afd7ed558ccdULL;
    x ^= x >> 33;
    x *= 0xc4ceb9fe1a85ec53ULL;
    x ^= x >> 33;
    return x;
}

int64_t wang_map_new(void) {
    WangMap *m = (WangMap *)t_alloc(sizeof(WangMap));
    if (m == 0) {
        return 0;
    }
    m->tag = 1;
    m->len = 0;
    m->cap = 8;
    m->entries = (WangMapEntry *)t_alloc(8 * sizeof(WangMapEntry));
#if defined(WANG_FREESTANDING)
    t_zero(m->entries, 8 * sizeof(WangMapEntry));
#else
    for (int64_t i = 0; i < 8; ++i) {
        m->entries[i].key = 0;
        m->entries[i].val = 0;
        m->entries[i].owned_key = 0;
    }
#endif
    m->index = 0;
    m->index_cap = 0;
    m->key_tag = 0;
    return (int64_t)(intptr_t)m;
}

static void t_map_rehash(WangMap *m, int64_t new_cap) {
    slot_t *table = (slot_t *)t_alloc((t_u64)new_cap * sizeof(slot_t));
    if (table == 0) {
        wang_fail("collection allocation failed", 28);
        return;
    }
    for (int64_t i = 0; i < new_cap; ++i) {
        table[i] = 0;
    }
    slot_t *old = m->index;
    m->index = table;
    m->index_cap = new_cap;
    uint64_t mask = (uint64_t)(new_cap - 1);
    for (int64_t i = 0; i < m->len; ++i) {
        uint64_t pos = t_map_hash(m->entries[i].key, m->key_tag) & mask;
        while (m->index[pos] != 0) {
            pos = (pos + 1) & mask;
        }
        m->index[pos] = i + 1;
    }
    if (old != 0) {
        t_free(old);
    }
}

static int t_map_find(WangMap *m, slot_t key, int64_t tag) {
    if (m->len == 0 || m->index == 0 || m->index_cap == 0) {
        return -1;
    }
    uint64_t mask = (uint64_t)(m->index_cap - 1);
    uint64_t pos = t_map_hash(key, tag) & mask;
    for (int64_t probes = 0; probes < m->index_cap; ++probes) {
        slot_t slot = m->index[pos];
        if (slot == 0) {
            return -1;
        }
        int64_t idx = slot - 1;
        if (idx >= 0 && idx < m->len && t_slot_eq(m->entries[idx].key, key, tag)) {
            return (int)idx;
        }
        pos = (pos + 1) & mask;
    }
    return -1;
}

static void t_map_index_add(WangMap *m, int64_t idx) {
    if (m->index == 0 || m->index_cap == 0) {
        t_map_rehash(m, 16);
        return;
    }
    if (m->len * 10 >= m->index_cap * 7) {
        t_map_rehash(m, m->index_cap * 2);
        return;
    }
    uint64_t mask = (uint64_t)(m->index_cap - 1);
    uint64_t pos = t_map_hash(m->entries[idx].key, m->key_tag) & mask;
    while (m->index[pos] != 0) {
        pos = (pos + 1) & mask;
    }
    m->index[pos] = idx + 1;
}

static WangMapEntry *t_map_grow(WangMap *m);

static int64_t t_map_insert_full(WangMap *m, slot_t key, slot_t val, int64_t tag, int64_t owned_key) {
    t_map_grow(m);
    int64_t idx = m->len;
    m->entries[idx].key = key;
    m->entries[idx].val = val;
    m->entries[idx].owned_key = owned_key;
    if (m->len == 0) {
        m->key_tag = tag;
    }
    ++m->len;
    t_map_index_add(m, idx);
    return idx;
}

static int64_t t_map_insert(WangMap *m, slot_t key, slot_t val, int64_t tag) {
    return t_map_insert_full(m, key, val, tag, 0);
}

static void t_map_free_key(WangMapEntry *entry) {
    if (entry->owned_key && entry->key != 0) {
        TWangStr *s = (TWangStr *)(intptr_t)entry->key;
        if (s->data != 0) {
            t_free(s->data);
        }
        t_free(s);
        entry->owned_key = 0;
    }
}

static WangMapEntry *t_map_grow(WangMap *m) {
    if (m->len < m->cap) {
        return m->entries;
    }
    int64_t new_cap = m->cap * 2;
#if defined(WANG_FREESTANDING)
    WangMapEntry *n =
        (WangMapEntry *)t_alloc((t_u64)new_cap * sizeof(WangMapEntry));
    if (n == 0) {
        wang_fail("collection allocation failed", 28);
        return m->entries;
    }
    t_copy(n, m->entries, (t_u64)m->cap * sizeof(WangMapEntry));
#else
    WangMapEntry *n = (WangMapEntry *)realloc(
        m->entries, (size_t)new_cap * sizeof(WangMapEntry));
    if (n == NULL) {
        wang_fail("collection allocation failed", 28);
        return m->entries;
    }
#endif
    m->entries = n;
    m->cap = new_cap;
    return n;
}

void wang_map_set(int64_t h, slot_t key, slot_t val, int64_t tag) {
    WangMap *m = (WangMap *)(intptr_t)h;
    if (m == 0) {
        return;
    }
    int hit = t_map_find(m, key, tag);
    if (hit >= 0) {
        m->entries[hit].val = val;
        return;
    }
    (void)t_map_insert(m, key, val, tag);
}

/* Codegen Map.Set entry point: string keys are copied into map-owned storage
 * so a caller's local string can be released at lexical scope exit. */
void wang_map_set_copy(int64_t h, slot_t key, slot_t val, int64_t tag) {
    WangMap *m = (WangMap *)(intptr_t)h;
    if (m == 0) {
        return;
    }
    int hit = t_map_find(m, key, tag);
    if (hit >= 0) {
        m->entries[hit].val = val;
        return;
    }
    if (tag == 1 && key != 0) {
        const TWangStr *src = (const TWangStr *)(intptr_t)key;
        TWangStr *copy = t_wstr_new(src->data, (int64_t)src->len);
        (void)t_map_insert_full(m, (slot_t)(intptr_t)copy, val, tag, 1);
        return;
    }
    (void)t_map_insert_full(m, key, val, tag, 0);
}

slot_t wang_map_get(int64_t h, slot_t key, int64_t tag) {
    WangMap *m = (WangMap *)(intptr_t)h;
    if (m == 0) {
        return 0;
    }
    int hit = t_map_find(m, key, tag);
    return hit >= 0 ? m->entries[hit].val : 0;
}

slot_t wang_map_get_or(int64_t h, slot_t key, int64_t tag, slot_t fallback) {
    WangMap *m = (WangMap *)(intptr_t)h;
    int hit = m ? t_map_find(m, key, tag) : -1;
    return hit >= 0 ? m->entries[hit].val : fallback;
}

void wang_map_free(int64_t h) {
    WangMap *m = (WangMap *)(intptr_t)h;
    if (m == 0) {
        return;
    }
    if (m->entries != 0) {
        for (int64_t i = 0; i < m->len; ++i) {
            t_map_free_key(&m->entries[i]);
        }
        t_free(m->entries);
    }
    if (m->index != 0) {
        t_free(m->index);
    }
    t_free(m);
}

void wang_map_clear(int64_t h) {
    WangMap *m = (WangMap *)(intptr_t)h;
    if (m == 0) {
        return;
    }
    for (int64_t i = 0; i < m->len; ++i) {
        t_map_free_key(&m->entries[i]);
    }
    m->len = 0;
    m->key_tag = 0;
    if (m->index != 0) {
        for (int64_t i = 0; i < m->index_cap; ++i) {
            m->index[i] = 0;
        }
    }
}

int64_t wang_map_has(int64_t h, slot_t key, int64_t tag) {
    WangMap *m = (WangMap *)(intptr_t)h;
    if (m == 0) {
        return 0;
    }
    return t_map_find(m, key, tag) >= 0 ? 1 : 0;
}

slot_t wang_map_remove(int64_t h, slot_t key, int64_t tag) {
    WangMap *m = (WangMap *)(intptr_t)h;
    if (m == 0) {
        return 0;
    }
    int hit = t_map_find(m, key, tag);
    if (hit < 0) {
        return 0;
    }
    slot_t out = m->entries[hit].val;
    t_map_free_key(&m->entries[hit]);
    for (int64_t j = hit; j + 1 < m->len; ++j) {
        m->entries[j] = m->entries[j + 1];
    }
    --m->len;
    if (m->index != 0) {
        for (int64_t i = 0; i < m->index_cap; ++i) {
            m->index[i] = 0;
        }
        uint64_t mask = (uint64_t)(m->index_cap - 1);
        for (int64_t i = 0; i < m->len; ++i) {
            uint64_t pos = t_map_hash(m->entries[i].key, m->key_tag) & mask;
            while (m->index[pos] != 0) {
                pos = (pos + 1) & mask;
            }
            m->index[pos] = i + 1;
        }
    }
    return out;
}

int64_t wang_map_len(int64_t h) {
    WangMap *m = (WangMap *)(intptr_t)h;
    return m == 0 ? 0 : m->len;
}

static int64_t t_map_snapshot(int64_t h, int values) {
    WangMap *m = (WangMap *)(intptr_t)h;
    int64_t list = wang_list_new();
    if (m == 0) {
        return list;
    }
    for (int64_t i = 0; i < m->len; ++i) {
        if (values) {
            wang_list_push(list, m->entries[i].val);
        } else if (m->entries[i].owned_key && m->entries[i].key != 0) {
            const TWangStr *src = (const TWangStr *)(intptr_t)m->entries[i].key;
            TWangStr *copy = t_wstr_new(src->data, (int64_t)src->len);
            wang_list_push(list, (slot_t)(intptr_t)copy);
        } else {
            wang_list_push(list, m->entries[i].key);
        }
    }
    return list;
}

int64_t wang_map_keys(int64_t h) { return t_map_snapshot(h, 0); }
int64_t wang_map_values(int64_t h) { return t_map_snapshot(h, 1); }

/* ------------------------------------------------------------------ */
/* set                                                                 */
/* ------------------------------------------------------------------ */

int64_t wang_set_new(void) {
    return wang_list_new();
}

int64_t wang_set_add(int64_t h, slot_t slot, int64_t tag) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0) {
        return 0;
    }
    if (wang_list_contains(h, slot, tag)) {
        return 0;
    }
    t_seq_grow(s);
    s->items[s->len++] = slot;
    return 1;
}

int64_t wang_set_has(int64_t h, slot_t slot, int64_t tag) {
    return wang_list_contains(h, slot, tag);
}

int64_t wang_set_remove(int64_t h, slot_t slot, int64_t tag) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0) {
        return 0;
    }
    for (int64_t i = 0; i < s->len; ++i) {
        if (t_slot_eq(s->items[i], slot, tag)) {
            wang_list_remove(h, i);
            return 1;
        }
    }
    return 0;
}

int64_t wang_set_len(int64_t h) {
    return wang_list_len(h);
}

int64_t wang_set_values(int64_t h) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    int64_t list = wang_list_new();
    if (s) {
        for (int64_t i = 0; i < s->len; ++i) wang_list_push(list, s->items[i]);
    }
    return list;
}

/* ------------------------------------------------------------------ */
/* queue (ring over WangSeq)                                           */
/* ------------------------------------------------------------------ */

int64_t wang_queue_new(void) {
    WangSeq *s = t_seq_alloc(4);
    return s == 0 ? 0 : (int64_t)(intptr_t)s;
}

void wang_queue_push(int64_t h, slot_t slot) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0) {
        return;
    }
    if (s->len == s->cap) {
        int64_t old_cap = s->cap;
        t_seq_grow(s);
        /* The wrapped prefix now follows the old last slot, not the new last slot. */
        for (int64_t i = 0; i < s->head; ++i) s->items[old_cap + i] = s->items[i];
    }
    int64_t tail = (s->head + s->len) % s->cap;
    s->items[tail] = slot;
    ++s->len;
}

slot_t wang_queue_pop(int64_t h) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0 || s->len <= 0) {
        return 0;
    }
    slot_t out = s->items[s->head];
    s->head = (s->head + 1) % s->cap;
    --s->len;
    return out;
}

slot_t wang_queue_peek(int64_t h) {
    WangSeq *s = (WangSeq *)(intptr_t)h;
    if (s == 0 || s->len <= 0) {
        return 0;
    }
    return s->items[s->head];
}

int64_t wang_queue_len(int64_t h) {
    return wang_list_len(h);
}

/* Called only for exact checked Queue<T>. Tag 0 is a canonical scalar
 * slot, tag 1 compares the bytes of a string, bytes or memview, and
 * tag 3 uses the existing ordered binary64 slot comparator.
 * Each ring has its own head and capacity. Do not materialize a snapshot,
 * invoke a user operation, or read physical list order. */
int64_t wang_queue_equal(int64_t a, int64_t b, int64_t tag) {
    if (tag != 0 && tag != 1 && tag != 3) return 0;
    if (a == b) return 1;
    const WangSeq *left = (const WangSeq *)(intptr_t)a;
    const WangSeq *right = (const WangSeq *)(intptr_t)b;
    if (left == 0 || right == 0 || left->len != right->len || left->len < 0) return 0;
    if (left->len == 0) return 1;
    if (left->len > left->cap || right->len > right->cap ||
        left->head < 0 || left->head >= left->cap ||
        right->head < 0 || right->head >= right->cap ||
        left->items == 0 || right->items == 0) return 0;

    int64_t l = left->head;
    int64_t r = right->head;
    for (int64_t remaining = left->len; remaining > 0; --remaining) {
        if (!t_slot_eq(left->items[l], right->items[r], tag)) return 0;
        if (++l == left->cap) l = 0;
        if (++r == right->cap) r = 0;
    }
    return 1;
}

/* ------------------------------------------------------------------ */
/* mock registry (test builtin only)                                   */
/* ------------------------------------------------------------------ */

#define T_MOCK_CAP 64

typedef struct TMockEntry {
    int64_t key;   /* WangStr* */
    slot_t value;
    int used;
} TMockEntry;

static TMockEntry t_mock[T_MOCK_CAP];

static int t_mock_find(int64_t key) {
    for (int i = 0; i < T_MOCK_CAP; ++i) {
        /* Keys are Wang strings: compare by contents. Comparing the raw
         * handles made `mock.set("a", ..)` invisible to `mock.get("a")`
         * whenever the two literals were distinct allocations. */
        if (t_mock[i].used && t_slot_eq(t_mock[i].key, key, 1)) {
            return i;
        }
    }
    return -1;
}

void wang_mock_set(int64_t key, slot_t value) {
    int hit = t_mock_find(key);
    if (hit >= 0) {
        t_mock[hit].value = value;
        return;
    }
    for (int i = 0; i < T_MOCK_CAP; ++i) {
        if (!t_mock[i].used) {
            t_mock[i].used = 1;
            t_mock[i].key = key;
            t_mock[i].value = value;
            return;
        }
    }
}

slot_t wang_mock_get(int64_t key) {
    int hit = t_mock_find(key);
    return hit >= 0 ? t_mock[hit].value : 0;
}

int64_t wang_mock_has(int64_t key) {
    return t_mock_find(key) >= 0 ? 1 : 0;
}

void wang_mock_clear(void) {
    for (int i = 0; i < T_MOCK_CAP; ++i) {
        t_mock[i].used = 0;
        t_mock[i].key = 0;
        t_mock[i].value = 0;
    }
}

/* ------------------------------------------------------------------ */
/* minimal JSON / YAML object parser (flat one-level objects only)       */
/*                                                                      */
/* The AOT slice lowers JSON documents to a WangMap handle. Nested      */
/* objects/arrays are stored as a null slot; full JSON value trees and  */
/* JSON serialization are still an interpreter-side capability.         */
/* ------------------------------------------------------------------ */

static TWangStr *t_wstr_new(const char *src, int64_t len) {
    TWangStr *s = (TWangStr *)t_alloc(sizeof(TWangStr));
    if (s == 0) {
        return 0;
    }
    s->data = (char *)t_alloc((t_u64)len + 1u);
    if (!s->data) return 0;
    if (len > 0 && src != 0) {
#if defined(WANG_FREESTANDING)
        t_copy(s->data, src, (t_u64)len);
#else
        memcpy(s->data, src, (size_t)len);
#endif
    }
    s->data[len] = '\0';
    s->len = (t_u64)len;
    s->cap = (t_u64)len;
    s->owner = 0;
    s->owner_len = 0;
    return s;
}

/* Read-only reflection projections. All lengths are little endian byte
 * counts; no alignment or NUL termination is assumed. A hit is a pointer
 * into compiler-owned constant data, never exposed as a Wang string. */
static uint32_t t_meta_len(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) |
           ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static const uint8_t *t_meta_next(const uint8_t *p, const uint8_t *end) {
    if (end - p < 4 || (uint64_t)t_meta_len(p) > (uint64_t)(end - p - 4)) {
        wang_fail("invalid metadata projection", sizeof("invalid metadata projection") - 1);
        return 0;
    }
    return p + 4 + t_meta_len(p);
}

/* Match Annotation::get_arg's unsigned position syntax without integer
 * overflow. An arbitrarily large key never matches a generated index. */
static uint64_t t_meta_skip(const TWangStr *s) {
    if (!s || !s->len) return 0;
    uint64_t start = s->data[0] == '+' ? 1 : 0;
    if (start == s->len) return 0;
    for (uint64_t i = start; i < s->len; i++) {
        if (s->data[i] < '0' || s->data[i] > '9') return 0;
    }
    while (start + 1 < s->len && s->data[start] == '0') start++;
    return start;
}

const uint8_t *wang_meta_find(const uint8_t *p, int64_t len,
        const TWangStr *a, const TWangStr *b, const TWangStr *c, const TWangStr *d) {
    if (!p || len < 2 || p[0] < 1 || p[0] > 4 || p[1] > 1) {
        wang_fail("invalid metadata header", sizeof("invalid metadata header") - 1);
        return 0;
    }
    const TWangStr *args[4] = {a, b, c, d};
    const uint8_t *end = p + len;
    unsigned width = p[0];
    uint64_t skip = p[1] ? t_meta_skip(args[width - 1]) : 0;
    p += 2;
    while (p < end) {
        int matched = 1;
        for (unsigned i = 0; i < width; i++) {
            const uint8_t *next = t_meta_next(p, end);
            if (!next) return 0;
            const TWangStr *s = args[i];
            uint64_t offset = i + 1 == width ? skip : 0;
            uint32_t size = t_meta_len(p);
            if (!s || s->len - offset != size) matched = 0;
            if (matched) {
                for (uint64_t j = 0; j < size; j++) {
                    if (p[4 + j] != (uint8_t)s->data[offset + j]) {
                        matched = 0;
                        break;
                    }
                }
            }
            p = next;
        }
        const uint8_t *next = t_meta_next(p, end);
        if (!next) return 0;
        if (matched) return p;
        p = next;
    }
    return 0;
}

int64_t wang_meta_text(const uint8_t *hit) {
    return (int64_t)(intptr_t)t_wstr_new(hit ? (const char *)(hit + 4) : "",
                                        hit ? t_meta_len(hit) : 0);
}

int64_t wang_meta_names(const uint8_t *hit) {
    int64_t list = wang_list_new();
    if (!hit) return list;
    const uint8_t *p = hit + 4;
    const uint8_t *end = p + t_meta_len(hit);
    while (p < end) {
        const uint8_t *next = t_meta_next(p, end);
        if (!next) return list;
        wang_list_push(list, wang_meta_text(p));
        p = next;
    }
    return list;
}

/* Non-destructive concat: allocates a fresh string and copies both operands;
 * neither source WangStr is mutated or freed. Runtime.c's `wang_str_concat`
 * consumes (frees) its left operand, which is wrong for borrowed strings
 * (parameters, constants) used as the left hand side of `+`. */
int64_t wang_str_concat_imm(int64_t ah, int64_t bh) {
    TWangStr *a = (TWangStr *)(intptr_t)ah;
    TWangStr *b = (TWangStr *)(intptr_t)bh;
    t_u64 al = a == 0 ? 0 : a->len;
    t_u64 bl = b == 0 ? 0 : b->len;
    /* Text length also crosses signed 64-bit runtime operations. Reserve
     * room for the terminator before adding or narrowing either length. */
    t_u64 max_len = 0x7ffffffffffffffeULL;
#if !defined(WANG_FREESTANDING)
    t_u64 alloc_max = (t_u64)((size_t)-1) - 1u;
    if (max_len > alloc_max) max_len = alloc_max;
#endif
    if (al > max_len || bl > max_len - al
        || (al != 0 && a->data == 0) || (bl != 0 && b->data == 0)) {
        return 0;
    }
    t_u64 n = al + bl;
    TWangStr *s = (TWangStr *)t_alloc(sizeof(TWangStr));
    if (s == 0) {
        return 0;
    }
    s->data = (char *)t_alloc(n + 1u);
    if (s->data == 0) {
        t_free(s);
        return 0;
    }
    if (al != 0) {
#if defined(WANG_FREESTANDING)
        t_copy(s->data, a->data, (t_u64)al);
#else
        memcpy(s->data, a->data, (size_t)al);
#endif
    }
    if (bl != 0) {
#if defined(WANG_FREESTANDING)
        t_copy(s->data + al, b->data, (t_u64)bl);
#else
        memcpy(s->data + al, b->data, (size_t)bl);
#endif
    }
    s->data[n] = '\0';
    s->len = (t_u64)n;
    s->cap = (t_u64)n;
    s->owner = 0;
    s->owner_len = 0;
    return (int64_t)(intptr_t)s;
}

/* JSON number/boolean slot encoders (defined with the slot classifier below;
 * the parser needs them earlier). */
static slot_t t_json_int(int64_t v);
static slot_t t_json_u64(uint64_t v);
static slot_t t_json_bool(int b);

typedef struct TJsonParser {
    const char *p;
    int64_t len;
    int64_t i;
} TJsonParser;

static void jp_ws(TJsonParser *j) {
    while (j->i < j->len) {
        char c = j->p[j->i];
        if (c == ' ' || c == '\t' || c == '\n' || c == '\r') {
            ++j->i;
        } else {
            break;
        }
    }
}

#include "json_parse.inc"

/* ---- slot classification ----
 *
 * JSON numbers and booleans are boxed in the slot word itself: heap handles
 * are 16-byte aligned (low two bits 00), so the low two bits carry a tag for
 * the value kinds that would otherwise be ambiguous with a pointer.
 *
 *   low bits 00 : pointer to WangStr / WangMap (tag 1) / WangSeq (tag 2) /
 *                 float box (tag 6), or 0 for JSON null
 *   low bits 01 : unboxed stray integer (not produced by json.from_i64)
 *   low bits 10 : JSON integer, value = arithmetic shift right by 2
 *   low bits 11 : JSON boolean, value = (bits >> 2) & 1
 *
 * The old heuristic ("values in the user-space pointer range are pointers")
 * misread every JSON integer >= 65536 as a pointer and dereferenced it, which
 * is exactly how `{"iat":1700000000}` crashed the JWT tests with an AV.
 */

#define T_JSON_INT_BITS 2
#define T_JSON_BOOL_BITS 3

typedef struct TJsonWide {
    int64_t tag; /* 7: signed, 8: unsigned above INT64_MAX */
    uint64_t value;
} TJsonWide;

static slot_t t_json_u64(uint64_t v) {
    if (v <= (uint64_t)INT64_MAX) return t_json_int((int64_t)v);
    TJsonWide *wide = (TJsonWide *)t_alloc(sizeof(TJsonWide));
    if (!wide) {
        wang_fail("json integer allocation failed", sizeof("json integer allocation failed") - 1);
        return 0;
    }
    wide->tag = 8;
    wide->value = v;
    return (slot_t)(intptr_t)wide;
}

static slot_t t_json_int(int64_t v) {
    if (v < -(1LL << 61) || v >= (1LL << 61)) {
        TJsonWide *wide = (TJsonWide *)t_alloc(sizeof(TJsonWide));
        if (!wide) {
            wang_fail("json integer allocation failed", sizeof("json integer allocation failed") - 1);
            return 0;
        }
        wide->tag = 7;
        wide->value = v;
        return (slot_t)(intptr_t)wide;
    }
    return (slot_t)(((uint64_t)v << 2) | (uint64_t)T_JSON_INT_BITS);
}

static int64_t t_json_int_value(slot_t s) {
    return (int64_t)s >> 2;
}

static slot_t t_json_bool(int b) {
    return (slot_t)(((uint64_t)(b != 0 ? 1u : 0u) << 2) | (uint64_t)T_JSON_BOOL_BITS);
}

typedef struct TJsonFloat {
    int64_t tag; /* 6 */
    double value;
} TJsonFloat;

static int t_json_kind(slot_t s) {
    if (s == 0) {
        return T_JSON_NULL;
    }
    uint64_t u = (uint64_t)(int64_t)s;
    switch (u & 3u) {
        case T_JSON_INT_BITS:
            return T_JSON_NUM;
        case T_JSON_BOOL_BITS:
            return T_JSON_BOOL;
        case 1u:
            return T_JSON_NUM;
        default:
            break;
    }
    int64_t tag = *(int64_t *)(intptr_t)s;
    if (tag == 1) {
        return T_JSON_OBJECT;
    }
    if (tag == 2) {
        return T_JSON_ARRAY;
    }
    if (tag == 6) {
        return T_JSON_FLOAT;
    }
    if (tag == 7 || tag == 8) return T_JSON_NUM;
    return T_JSON_STR;
}

int64_t wang_json_from_i64(int64_t v) {
    return t_json_int(v);
}

int64_t wang_json_as_i64(int64_t s) {
    if (s == 0) {
        return 0;
    }
    uint64_t u = (uint64_t)s;
    if ((u & 3u) == T_JSON_INT_BITS) {
        return t_json_int_value((slot_t)s);
    }
    if ((u & 3u) == T_JSON_BOOL_BITS) {
        return (int64_t)((u >> 2) & 1u);
    }
    if ((u & 3u) == 1u) {
        return s;
    }
    if (t_json_kind((slot_t)s) == T_JSON_FLOAT) {
        return (int64_t)((TJsonFloat *)(intptr_t)s)->value;
    }
    if (t_json_kind((slot_t)s) == T_JSON_NUM) {
        const TJsonWide *wide = (const TJsonWide *)(intptr_t)s;
        return wide->tag == 8 ? INT64_MAX : (int64_t)wide->value;
    }
    return 0;
}

int64_t wang_json_from_bool(int64_t b) {
    return t_json_bool(b != 0);
}

int64_t wang_json_as_bool(int64_t s) {
    if (s == 0) {
        return 0;
    }
    uint64_t u = (uint64_t)s;
    if ((u & 3u) == T_JSON_BOOL_BITS) {
        return (int64_t)((u >> 2) & 1u);
    }
    if ((u & 3u) == T_JSON_INT_BITS) {
        return t_json_int_value((slot_t)s) != 0 ? 1 : 0;
    }
    if ((u & 3u) == 1u) {
        return s != 0 ? 1 : 0;
    }
    return t_json_kind((slot_t)s) != T_JSON_NULL ? 1 : 0;
}

int64_t wang_json_from_f64(double v) {
    TJsonFloat *f = (TJsonFloat *)t_alloc(sizeof(TJsonFloat));
    f->tag = 6;
    f->value = v;
    return (int64_t)(intptr_t)f;
}

double wang_json_as_f64(int64_t s) {
    if (s == 0) {
        return 0.0;
    }
    uint64_t u = (uint64_t)s;
    if ((u & 3u) == T_JSON_INT_BITS) {
        return (double)t_json_int_value((slot_t)s);
    }
    if ((u & 3u) == T_JSON_BOOL_BITS) {
        return (double)((u >> 2) & 1u);
    }
    if ((u & 3u) == 1u) {
        return (double)s;
    }
    if (t_json_kind((slot_t)s) == T_JSON_FLOAT) {
        return ((TJsonFloat *)(intptr_t)s)->value;
    }
    if (t_json_kind((slot_t)s) == T_JSON_NUM) {
        const TJsonWide *wide = (const TJsonWide *)(intptr_t)s;
        return wide->tag == 8 ? (double)wide->value : (double)(int64_t)wide->value;
    }
    return 0.0;
}

int64_t wang_json_type(int64_t slot) {
    const char *k;
    int64_t n;
    switch (t_json_kind((slot_t)slot)) {
        case T_JSON_OBJECT:
            k = "object"; n = 6; break;
        case T_JSON_ARRAY:
            k = "array"; n = 5; break;
        case T_JSON_STR:
            k = "string"; n = 6; break;
        case T_JSON_BOOL:
            k = "bool"; n = 4; break;
        case T_JSON_FLOAT:
            k = "float"; n = 5; break;
        case T_JSON_NUM:
            k = "int"; n = 3; break;
        default:
            k = "null"; n = 4; break;
    }
    return (int64_t)(intptr_t)t_wstr_new(k, n);
}

/* ---- recursive JSON stringify ---- */

typedef struct {
    char *d;
    int64_t len;
    int64_t cap;
} TStrBuf;

static void t_buf_reserve(TStrBuf *b, int64_t need) {
    if (b->d != 0 && need <= b->cap) {
        return;
    }
    int64_t nc = b->cap * 2;
    if (nc < need) {
        nc = need;
    }
#if defined(WANG_FREESTANDING)
    char *nd = (char *)t_alloc((t_u64)nc);
    if (b->d != 0) {
        t_copy(nd, b->d, (t_u64)b->len);
    }
#else
    char *nd = (char *)realloc(b->d, (size_t)nc);
#endif
    b->d = nd;
    b->cap = nc;
}

static void t_buf_putc(TStrBuf *b, char c) {
    t_buf_reserve(b, b->len + 1);
    b->d[b->len++] = c;
}

static void t_buf_puts(TStrBuf *b, const char *s, int64_t n) {
    t_buf_reserve(b, b->len + n);
#if defined(WANG_FREESTANDING)
    t_copy(b->d + b->len, s, (t_u64)n);
#else
    memcpy(b->d + b->len, s, (size_t)n);
#endif
    b->len += n;
}

/* Byte lexicographic order of two JSON object keys, mirroring serde_json's
 * default BTreeMap<String> ordering. Null keys sort before any real key. */
static int t_json_key_ord(slot_t ka, slot_t kb) {
    const TWangStr *sa = (const TWangStr *)(intptr_t)ka;
    const TWangStr *sb = (const TWangStr *)(intptr_t)kb;
    if (sa == 0 && sb == 0) {
        return 0;
    }
    if (sa == 0) {
        return -1;
    }
    if (sb == 0) {
        return 1;
    }
    int64_t la = (int64_t)sa->len;
    int64_t lb = (int64_t)sb->len;
    int64_t n = la < lb ? la : lb;
    for (int64_t i = 0; i < n; ++i) {
        unsigned char ca = (unsigned char)sa->data[i];
        unsigned char cb = (unsigned char)sb->data[i];
        if (ca != cb) {
            return ca < cb ? -1 : 1;
        }
    }
    if (la < lb) {
        return -1;
    }
    if (la > lb) {
        return 1;
    }
    return 0;
}

/* Keep Json.Order in insertion order. Ordinary JSON has the VM's
 * lexicographic key order in Keys, Stringify and Pretty. */
static int64_t *t_json_sorted_keys(WangMap *m) {
    if (!m->len) return 0;
    int64_t *order = (int64_t *)t_alloc((t_u64)m->len * sizeof(int64_t));
    for (int64_t i = 0; i < m->len; ++i) {
        int64_t j = i;
        while (j > 0 && t_json_key_ord(m->entries[order[j - 1]].key, m->entries[i].key) > 0) {
            order[j] = order[j - 1];
            --j;
        }
        order[j] = i;
    }
    return order;
}

static void t_j_write_str(TStrBuf *b, const char *data, int64_t n) {
    t_buf_putc(b, '"');
    for (int64_t i = 0; i < n; ++i) {
        char c = data[i];
        if (c == '"' || c == '\\') {
            t_buf_putc(b, '\\');
            t_buf_putc(b, c);
        } else if (c == '\n') {
            t_buf_puts(b, "\\n", 2);
        } else if (c == '\r') {
            t_buf_puts(b, "\\r", 2);
        } else if (c == '\t') {
            t_buf_puts(b, "\\t", 2);
        } else if ((unsigned char)c < 0x20) {
            char esc[7];
            int e = 0;
            esc[e++] = '\\'; esc[e++] = 'u';
            static const char *h = "0123456789ABCDEF";
            esc[e++] = '0'; esc[e++] = '0';
            esc[e++] = h[((unsigned char)c >> 4) & 0xF];
            esc[e++] = h[(unsigned char)c & 0xF];
            t_buf_puts(b, esc, e);
        } else {
            t_buf_putc(b, c);
        }
    }
    t_buf_putc(b, '"');
}

static void t_write_magnitude(TStrBuf *b, uint64_t u, int neg) {
    char tmp[24];
    int64_t i = 24;
    if (u == 0) {
        t_buf_putc(b, '0');
        return;
    }
    while (u > 0) {
        tmp[--i] = (char)('0' + (u % 10));
        u /= 10;
    }
    if (neg) {
        tmp[--i] = '-';
    }
    t_buf_puts(b, tmp + i, 24 - i);
}

static void t_j_write_num(TStrBuf *b, int64_t v) {
    t_write_magnitude(b, v < 0 ? 0ULL - (uint64_t)v : (uint64_t)v, v < 0);
}

static void t_j_write(TStrBuf *b, slot_t s, int sorted) {
    switch (t_json_kind(s)) {
        case T_JSON_OBJECT: {
            WangMap *m = (WangMap *)(intptr_t)s;
            int64_t *order = sorted ? t_json_sorted_keys(m) : 0;
            t_buf_putc(b, '{');
            for (int64_t i = 0; i < m->len; ++i) {
                if (i > 0) {
                    t_buf_putc(b, ',');
                }
                const WangMapEntry *entry = &m->entries[order ? order[i] : i];
                TWangStr *ks = (TWangStr *)(intptr_t)entry->key;
                if (ks != 0) {
                    t_j_write_str(b, ks->data, (int64_t)ks->len);
                }
                t_buf_putc(b, ':');
                t_j_write(b, entry->val, sorted);
            }
            if (order) t_free(order);
            t_buf_putc(b, '}');
            break;
        }
        case T_JSON_ARRAY: {
            WangSeq *q = (WangSeq *)(intptr_t)s;
            t_buf_putc(b, '[');
            for (int64_t i = 0; i < q->len; ++i) {
                if (i > 0) {
                    t_buf_putc(b, ',');
                }
                t_j_write(b, q->items[i], sorted);
            }
            t_buf_putc(b, ']');
            break;
        }
        case T_JSON_STR: {
            TWangStr *str = (TWangStr *)(intptr_t)s;
            t_j_write_str(b, str->data, (int64_t)str->len);
            break;
        }
        case T_JSON_NULL:
            t_buf_puts(b, "null", 4);
            break;
        case T_JSON_BOOL:
            if (wang_json_as_bool((int64_t)s) != 0) {
                t_buf_puts(b, "true", 4);
            } else {
                t_buf_puts(b, "false", 5);
            }
            break;
        case T_JSON_FLOAT: {
            extern void *wang_str_from_float(double value);
            TWangStr *fs = (TWangStr *)wang_str_from_float(wang_json_as_f64((int64_t)s));
            if (fs != 0) {
                t_buf_puts(b, fs->data, (int64_t)fs->len);
            } else {
                t_buf_puts(b, "0.0", 3);
            }
            break;
        }
        default: {
            uint64_t u = (uint64_t)s;
            if ((u & 3u) == T_JSON_INT_BITS) {
                t_j_write_num(b, t_json_int_value(s));
            } else if ((u & 3u) == 1u) {
                t_j_write_num(b, (int64_t)s);
            } else {
                const TJsonWide *wide = (const TJsonWide *)(intptr_t)s;
                if (wide->tag == 8) t_write_magnitude(b, wide->value, 0);
                else t_j_write_num(b, (int64_t)wide->value);
            }
            break;
        }
    }
}

static int64_t t_json_render(int64_t slot, int sorted) {
    TStrBuf b = {0, 0, 0};
    t_j_write(&b, (slot_t)slot, sorted);
    TWangStr *out = t_wstr_new(b.d != 0 ? b.d : "", b.len);
    return (int64_t)(intptr_t)out;
}

int64_t wang_json_stringify(int64_t slot) { return t_json_render(slot, 0); }
int64_t wang_json_sorted(int64_t slot) { return t_json_render(slot, 1); }

/* Json.Order uses literal keys (including dots), not Json.Get paths. */
int64_t wang_json_order(int64_t op, slot_t doc, slot_t key, slot_t value) {
    int kind = t_json_kind(doc);
    if (op == 5) return kind == T_JSON_STR ? doc : wang_json_stringify(doc);
    if (kind != T_JSON_OBJECT) {
        wang_fail("json.order object expected", 26);
        return 0;
    }
    switch (op) {
        case 0: return wang_map_get(doc, key, 1);
        case 1: return wang_map_has(doc, key, 1);
        case 2: wang_map_remove(doc, key, 1); break;
        case 3: wang_map_set(doc, key, value, 1); break;
        case 4: return wang_map_keys(doc);
    }
    return 0;
}

static void t_j_write_indent(TStrBuf *b, int depth) {
    for (int i = 0; i < depth; ++i) {
        t_buf_puts(b, "  ", 2);
    }
}

/* Pretty-printed JSON, byte-compatible with serde_json::to_string_pretty:
   two-space indent, `: ` separator, newline after `{`/`[` and before the
   closing brace/bracket; empty containers stay on one line as `{}` / `[]`. */
static void t_j_write_pretty(TStrBuf *b, slot_t s, int depth) {
    switch (t_json_kind(s)) {
        case T_JSON_OBJECT: {
            WangMap *m = (WangMap *)(intptr_t)s;
            if (m->len == 0) {
                t_buf_puts(b, "{}", 2);
                break;
            }
            int64_t n = m->len;
            int64_t *order = t_json_sorted_keys(m);
            t_buf_putc(b, '{');
            for (int64_t i = 0; i < n; ++i) {
                int64_t e = order[i];
                TWangStr *ks = (TWangStr *)(intptr_t)m->entries[e].key;
                t_buf_putc(b, '\n');
                t_j_write_indent(b, depth + 1);
                if (ks != 0) {
                    t_j_write_str(b, ks->data, (int64_t)ks->len);
                }
                t_buf_puts(b, ": ", 2);
                t_j_write_pretty(b, m->entries[e].val, depth + 1);
                if (i < n - 1) {
                    t_buf_putc(b, ',');
                }
            }
            t_buf_putc(b, '\n');
            t_j_write_indent(b, depth);
            t_buf_putc(b, '}');
            t_free(order);
            break;
        }
        case T_JSON_ARRAY: {
            WangSeq *q = (WangSeq *)(intptr_t)s;
            if (q->len == 0) {
                t_buf_puts(b, "[]", 2);
                break;
            }
            t_buf_putc(b, '[');
            for (int64_t i = 0; i < q->len; ++i) {
                t_buf_putc(b, '\n');
                t_j_write_indent(b, depth + 1);
                t_j_write_pretty(b, q->items[i], depth + 1);
                if (i < q->len - 1) {
                    t_buf_putc(b, ',');
                }
            }
            t_buf_putc(b, '\n');
            t_j_write_indent(b, depth);
            t_buf_putc(b, ']');
            break;
        }
        default:
            t_j_write(b, s, 1);
            break;
    }
}

int64_t wang_json_pretty(int64_t slot) {
    TStrBuf b = {0, 0, 0};
    t_j_write_pretty(&b, (slot_t)slot, 0);
    TWangStr *out = t_wstr_new(b.d != 0 ? b.d : "", b.len);
    return (int64_t)(intptr_t)out;
}

/* ---- path-aware get: supports `a.b[i].c` ---- */

/* One-token lookahead distinguishes a missing intermediate path (no-op on
 * remove) from an invalid final index. Key views borrow the input string;
 * no allocation, and an explicit hit check preserves present JSON nulls. */
typedef struct {
    TWangStr key;
    uint64_t index;
    int indexed;
} TPathPart;

static int t_path_index(const char *p, int64_t n, uint64_t *out) {
    uint64_t v = 0;
    if (n && *p == '+') { ++p; --n; }
    if (!n) return 0;
    for (int64_t i = 0; i < n; ++i) {
        unsigned digit = (unsigned)(p[i] - '0');
        if (digit > 9 || v > (~(uint64_t)0 - digit) / 10) return 0;
        v = v * 10 + digit;
    }
    *out = v;
    return 1;
}

static void t_trim_bounds(const char *text, int64_t len, int64_t *begin, int64_t *end);

static int t_path_next(TWangStr *path, int64_t *offset, TPathPart *part) {
    if (!path || !path->data) return 0;
    char *p = path->data;
    int64_t n = (int64_t)path->len, i = *offset;
    while (i < n) {
        if (p[i] == '.') { ++i; continue; }
        if (p[i] == '[') {
            int64_t start = ++i;
            while (i < n && p[i] != ']') ++i;
            int64_t end = i;
            if (i < n) ++i;
            /* VM trims only bracket contents, never a bare key or the path. */
            int64_t left, right;
            t_trim_bounds(p + start, end - start, &left, &right);
            if (!t_path_index(p + start + left, right - left, &part->index)) continue;
            part->indexed = 1;
        } else {
            int64_t start = i;
            while (i < n && p[i] != '.' && p[i] != '[') ++i;
            part->key.data = p + start;
            part->key.len = part->key.cap = i - start;
            part->indexed = i == n && t_path_index(p + start, i - start, &part->index);
        }
        *offset = i;
        return 1;
    }
    return 0;
}

enum { T_PATH_GET, T_PATH_HAS, T_PATH_REMOVE };
extern void wang_fail(const char *ptr, int64_t len);
#define T_PATH_ERROR(msg) do { wang_fail(msg, sizeof(msg)-1); return 0; } while (0)

static slot_t t_path_walk(slot_t cur, TWangStr *path, int op) {
    int64_t offset = 0;
    TPathPart part = {0}, next = {0};
    if (!t_path_next(path, &offset, &part)) {
        if (op == T_PATH_REMOVE) T_PATH_ERROR("cannot remove the root json value");
        return op == T_PATH_HAS ? 1 : cur;
    }
    for (;;) {
        int more = t_path_next(path, &offset, &next);
        int remove = op == T_PATH_REMOVE && !more;
        if (part.indexed) {
            if (t_json_kind(cur) != T_JSON_ARRAY) {
                if (remove) T_PATH_ERROR("json path parent is not an array");
                return 0;
            }
            if (part.index >= (uint64_t)wang_list_len(cur)) {
                if (remove) T_PATH_ERROR("[E_TRAP_BOUNDS] json array index out of bounds");
                return 0;
            }
            if (remove) return wang_list_remove(cur, (int64_t)part.index);
            cur = wang_list_get(cur, (int64_t)part.index);
        } else {
            if (t_json_kind(cur) != T_JSON_OBJECT) {
                if (remove) T_PATH_ERROR("json path parent is not an object");
                return 0;
            }
            slot_t key = (slot_t)(intptr_t)&part.key;
            if (remove) return wang_map_remove(cur, key, 1);
            WangMap *m = (WangMap *)(intptr_t)cur;
            int hit = t_map_find(m, key, 1);
            if (hit < 0) return 0;
            cur = m->entries[hit].val;
        }
        if (!more) return op == T_PATH_HAS ? 1 : cur;
        part = next;
    }
}
#undef T_PATH_ERROR

/* Only language-level json values are shared mutable roots. Trees and
 * internal Sys envelopes keep the raw tagged slot layout. */
slot_t wang_json_root(slot_t value) {
    slot_t *cell = (slot_t *)t_alloc(sizeof(slot_t));
    *cell = value;
    return (slot_t)(intptr_t)cell;
}

slot_t wang_json_raw(slot_t root) {
    return root ? *(slot_t *)(intptr_t)root : 0;
}

/* Log.Event / InfoFields borrow the JSON root. Only the rendered byte buffer
 * escapes; the caller frees it after writing both sinks. */
char *wang_log_render_fields(int64_t root, int64_t as_json, int64_t *len) {
    slot_t value = wang_json_raw(root);
    TStrBuf b = {0, 0, 0};
    t_buf_reserve(&b, 128);
    if (as_json) {
        t_j_write(&b, value, 1);
    } else if (t_json_kind(value) == T_JSON_OBJECT) {
        WangMap *m = (WangMap *)(intptr_t)value;
        int64_t *order = t_json_sorted_keys(m);
        for (int64_t i = 0; i < m->len; ++i) {
            const WangMapEntry *entry = &m->entries[order[i]];
            const TWangStr *key = (const TWangStr *)(intptr_t)entry->key;
            if (i) t_buf_putc(&b, ' ');
            if (key && key->len) t_buf_puts(&b, key->data, (int64_t)key->len);
            t_buf_putc(&b, '=');
            t_j_write(&b, entry->val, 1);
        }
        if (order) t_free(order);
    } else {
        t_buf_puts(&b, "fields=", 7);
        t_j_write(&b, value, 1);
    }
    *len = b.len;
    return b.d;
}

static int t_json_equal(slot_t a, slot_t b) {
    if (a == b) return 1;
    int kind = t_json_kind(a);
    if (kind != t_json_kind(b)) return 0;
    switch (kind) {
        case T_JSON_ARRAY: {
            WangSeq *x = (WangSeq *)(intptr_t)a, *y = (WangSeq *)(intptr_t)b;
            if (x->len != y->len) return 0;
            for (int64_t i = 0; i < x->len; ++i)
                if (!t_json_equal(x->items[i], y->items[i])) return 0;
            return 1;
        }
        case T_JSON_OBJECT: {
            WangMap *x = (WangMap *)(intptr_t)a, *y = (WangMap *)(intptr_t)b;
            if (x->len != y->len) return 0;
            for (int64_t i = 0; i < x->len; ++i) {
                int j = t_map_find(y, x->entries[i].key, 1);
                if (j < 0 || !t_json_equal(x->entries[i].val, y->entries[j].val)) return 0;
            }
            return 1;
        }
        case T_JSON_NUM: {
            uint64_t ua = (uint64_t)a, ub = (uint64_t)b;
            int pa = a != 0 && (ua & 3u) == 0;
            int pb = b != 0 && (ub & 3u) == 0;
            if (pa || pb) {
                if (!pa || !pb) return 0;
                const TJsonWide *x = (const TJsonWide *)(intptr_t)a;
                const TJsonWide *y = (const TJsonWide *)(intptr_t)b;
                if (x->tag != y->tag) return 0;
                return x->value == y->value;
            }
            return wang_json_as_i64(a) == wang_json_as_i64(b);
        }
        case T_JSON_FLOAT: return wang_json_as_f64(a) == wang_json_as_f64(b);
        case T_JSON_STR: return t_slot_eq(a, b, 1);
        default: return 0;
    }
}

int64_t wang_json_equal(slot_t a, slot_t b) {
    return t_json_equal(wang_json_raw(a), wang_json_raw(b));
}

static slot_t t_json_snapshot(slot_t value) {
    switch (t_json_kind(value)) {
        case T_JSON_ARRAY: {
            WangSeq *a = (WangSeq *)(intptr_t)value;
            slot_t copy = wang_list_new();
            for (int64_t i = 0; i < a->len; ++i)
                wang_list_push(copy, t_json_snapshot(a->items[i]));
            return copy;
        }
        case T_JSON_OBJECT: {
            WangMap *m = (WangMap *)(intptr_t)value;
            slot_t copy = wang_map_new();
            for (int64_t i = 0; i < m->len; ++i) {
                wang_map_set(copy, m->entries[i].key,
                             t_json_snapshot(m->entries[i].val), 1);
            }
            return copy;
        }
        default: return value; /* strings, boxed numbers and immediate values are immutable */
    }
}

slot_t wang_json_get_path(int64_t doc, int64_t key) {
    return t_json_snapshot(t_path_walk(doc, (TWangStr *)(intptr_t)key, T_PATH_GET));
}

int64_t wang_json_len(slot_t value) {
    extern int64_t wang_str_len(int64_t);
    switch (t_json_kind(value)) {
        case T_JSON_OBJECT: return wang_map_len(value);
        case T_JSON_ARRAY: return wang_list_len(value);
        case T_JSON_STR: return wang_str_len(value);
        default: return 0;
    }
}

slot_t wang_json_keys(slot_t value) {
    slot_t keys = wang_list_new();
    if (t_json_kind(value) == T_JSON_OBJECT) {
        WangMap *m = (WangMap *)(intptr_t)value;
        int64_t *order = t_json_sorted_keys(m);
        for (int64_t i = 0; i < m->len; ++i) wang_list_push(keys, m->entries[order[i]].key);
        if (order) t_free(order);
    } else if (t_json_kind(value) == T_JSON_ARRAY) {
        extern void *wang_str_from_int(int64_t);
        for (int64_t i = 0; i < wang_list_len(value); ++i)
            wang_list_push(keys, (slot_t)(intptr_t)wang_str_from_int(i));
    }
    return keys;
}

slot_t wang_json_as_string(slot_t value) {
    if (!value) return (slot_t)(intptr_t)t_wstr_new("", 0);
    if (t_json_kind(value) == T_JSON_STR) return value;
    return wang_json_sorted(value);
}

int64_t wang_json_checked_bool(slot_t value) {
    switch (t_json_kind(value)) {
        case T_JSON_BOOL: return wang_json_as_bool(value);
        case T_JSON_NUM: return wang_json_as_i64(value) != 0;
        default:
            wang_fail("json value is not a bool", sizeof("json value is not a bool") - 1);
            return 0;
    }
}

int64_t wang_json_has_path(int64_t doc, int64_t key) {
    return t_path_walk(doc, (TWangStr *)(intptr_t)key, T_PATH_HAS);
}

int64_t wang_json_remove(int64_t doc, int64_t key) {
    return t_path_walk(doc, (TWangStr *)(intptr_t)key, T_PATH_REMOVE);
}

slot_t wang_json_get(int64_t doc, int64_t key) {
    return wang_map_get(doc, key, 1);
}

/* Internal system envelopes have literal field names and already own
 * their child values. They are not calls to the Wang Json.Set API. */
void wang_json_set(int64_t doc, int64_t key, slot_t val) {
    wang_map_set(doc, key, val, 1);
}

#define T_JSON_REJECT(msg) do { wang_fail(msg, sizeof(msg) - 1); return; } while (0)

/* op: 0 = Set path, 1 = Put literal key, 2 = Push. */
void wang_json_write(int64_t op, slot_t root, slot_t key, slot_t value) {
    if (!root) T_JSON_REJECT("uninitialized json root");
    slot_t *dst = (slot_t *)(intptr_t)root;
    if (op == 1) {
        if (t_json_kind(*dst) != T_JSON_OBJECT) T_JSON_REJECT("json.put requires an object");
        wang_map_set(*dst, key, t_json_snapshot(value), 1);
        return;
    }
    if (op == 2) {
        if (t_json_kind(*dst) != T_JSON_ARRAY) T_JSON_REJECT("json.push requires an array");
        wang_list_push(*dst, t_json_snapshot(value));
        return;
    }

    TWangStr *path = (TWangStr *)(intptr_t)key;
    TPathPart part = {0};
    int64_t offset = 0, depth = 0;
    while (t_path_next(path, &offset, &part)) {
        if (++depth > 128) T_JSON_REJECT("json set path too deep");
    }
    slot_t existing = *dst;
    uint64_t budget = 1048576;
    offset = 0;
    while (t_path_next(path, &offset, &part)) {
        if (part.indexed) {
            uint64_t len = t_json_kind(existing) == T_JSON_ARRAY ? (uint64_t)wang_list_len(existing) : 0;
            if (part.index >= len) {
                uint64_t gap = part.index - len;
                if (gap >= budget) T_JSON_REJECT("json set array growth limit exceeded");
                budget -= gap + 1;
                existing = 0;
            } else existing = wang_list_get(existing, (int64_t)part.index);
        } else {
            existing = t_json_kind(existing) == T_JSON_OBJECT
                ? wang_map_get(existing, (slot_t)(intptr_t)&part.key, 1) : 0;
        }
    }

    /* Capture self-insertion before creating any intermediate parents. */
    slot_t snapshot = t_json_snapshot(value);
    offset = 0;
    while (t_path_next(path, &offset, &part)) {
        if (part.indexed) {
            if (t_json_kind(*dst) != T_JSON_ARRAY) *dst = wang_list_new();
            while ((uint64_t)wang_list_len(*dst) <= part.index) wang_list_push(*dst, 0);
            WangSeq *a = (WangSeq *)(intptr_t)*dst;
            dst = &a->items[part.index];
        } else {
            if (t_json_kind(*dst) != T_JSON_OBJECT) *dst = wang_map_new();
            WangMap *m = (WangMap *)(intptr_t)*dst;
            int64_t pos = t_map_find(m, (slot_t)(intptr_t)&part.key, 1);
            if (pos < 0) {
                slot_t key = (slot_t)(intptr_t)t_wstr_new(part.key.data, part.key.len);
                pos = t_map_insert(m, key, 0, 1);
            }
            dst = &m->entries[pos].val;
        }
    }
    *dst = snapshot;
}
#undef T_JSON_REJECT

/* The native YAML reader supports flat, single-line mappings. Use the
 * strict scalar codec below, not JSON escapes: YAML accepts \U0001F642
 * and rejects surrogate code points individually, even in adjacent \u's. */
static int t_case_decode(const char *text, int64_t len, uint32_t *cp);
static int t_case_width(uint32_t cp);
static void t_case_put(char *out, uint32_t cp, int width);
static int t_hex_nibble(char c);

static int t_yaml_escape(const char *s, int64_t len, int64_t *at, uint32_t *cp) {
    if (*at >= len) return 0;
    char esc = s[(*at)++];
    switch (esc) {
        case '"': case '\\': case '/': case ' ': case '\t': *cp = (unsigned char)esc; break;
        case '0': *cp = 0; break;
        case 'a': *cp = 7; break;
        case 'b': *cp = 8; break;
        case 't': *cp = 9; break;
        case 'n': *cp = 10; break;
        case 'v': *cp = 11; break;
        case 'f': *cp = 12; break;
        case 'r': *cp = 13; break;
        case 'e': *cp = 27; break;
        case 'N': *cp = 0x85; break;
        case '_': *cp = 0xa0; break;
        case 'L': *cp = 0x2028; break;
        case 'P': *cp = 0x2029; break;
        case 'x': case 'u': case 'U': {
            int digits = esc == 'x' ? 2 : (esc == 'u' ? 4 : 8);
            if (len - *at < digits) return 0;
            uint32_t value = 0;
            for (int j = 0; j < digits; ++j) {
                int nibble = t_hex_nibble(s[(*at)++]);
                if (nibble < 0) return 0;
                value = (value << 4) | (uint32_t)nibble;
            }
            if (value > 0x10ffff || (value >= 0xd800 && value <= 0xdfff)) return 0;
            *cp = value;
            break;
        }
        default: return 0;
    }
    return 1;
}

/* s starts with the opening quote. Validate and measure before allocating:
 * \L and \P expand to three UTF-8 bytes each. Never construct a Wang string
 * by subtracting one byte for a presumed final quote. */
static int64_t t_yaml_quoted(const char *s, int64_t len, char *out, int64_t capacity) {
    int64_t written = 0;
    for (int64_t i = 1; i < len;) {
        if (s[i] == '"') {
            ++i;
            if (i < len && s[i] != ' ' && s[i] != '\t') return -1;
            while (i < len && (s[i] == ' ' || s[i] == '\t')) ++i;
            return i == len || s[i] == '#' ? written : -1;
        }
        uint32_t cp;
        if (s[i] == '\\') {
            ++i;
            if (!t_yaml_escape(s, len, &i, &cp)) return -1;
        } else {
            int consumed = t_case_decode(s + i, len - i, &cp);
            /* Literal line breaks require folding, outside this reader. */
            if (!consumed || (cp < 0x20 && cp != '\t') || (cp >= 0x7f && cp < 0xa0) ||
                cp == 0x2028 || cp == 0x2029 || cp == 0xfffe || cp == 0xffff) return -1;
            i += consumed;
        }
        int width = t_case_width(cp);
        if (width > capacity - written) return -1;
        if (out) t_case_put(out + written, cp, width);
        written += width;
    }
    return -1;
}

/* Match the complete plain token; only the six forms used by the VM are
 * booleans. A length or an initial letter is not a discriminator. */
static int t_yaml_word(const char *s, int64_t len, const char *word) {
    int64_t i = 0;
    while (i < len && word[i] && s[i] == word[i]) ++i;
    return i == len && !word[i];
}

static slot_t t_yaml_plain(const char *s, int64_t len) {
    if (len == 4 && (t_yaml_word(s, len, "true") || t_yaml_word(s, len, "True") ||
                     t_yaml_word(s, len, "TRUE"))) return t_json_bool(1);
    if (len == 5 && (t_yaml_word(s, len, "false") || t_yaml_word(s, len, "False") ||
                     t_yaml_word(s, len, "FALSE"))) return t_json_bool(0);

    /* Classify before accumulating: a long digit prefix can still be text.
     * An optional sign does not turn a zero-padded identifier into a number. */
    TJsonParser j = {s, len, 0};
    if (!jp_take(&j, '+')) jp_take(&j, '-');
    int64_t first = j.i;
    while (jp_digit(&j)) ++j.i;
    if (first == len || j.i != len || (len - first > 1 && s[first] == '0')) {
        TWangStr *text = t_wstr_new(s, len);
        if (!text) wang_fail("cannot convert yaml: string allocation failed",
                             sizeof("cannot convert yaml: string allocation failed") - 1);
        return (slot_t)(intptr_t)text;
    }

    /* YAML's -0 denotes integer zero, unlike JSON's preserved negative zero.
     * Only a complete nonzero decimal can reach the shared signed-i64 path. */
    if (s[first] == '0') return t_json_int(0);
    j.i = s[0] == '+' ? 1 : 0;
    slot_t value;
    if (!jp_number(&j, &value) || j.i != len) {
        wang_fail("cannot convert yaml: integer outside native signed 64-bit range",
                  sizeof("cannot convert yaml: integer outside native signed 64-bit range") - 1);
        return 0;
    }
    return value;
}

int64_t wang_yaml_parse(int64_t str_handle) {
    TWangStr *doc = (TWangStr *)(intptr_t)str_handle;
    int64_t map = wang_map_new();
    if (doc == 0 || doc->data == 0) {
        return map;
    }
    if (doc->len > 0x7ffffffffffffffeULL) {
        wang_fail("invalid yaml: input too long", sizeof("invalid yaml: input too long") - 1);
        return 0;
    }
    const char *p = doc->data;
    int64_t len = (int64_t)doc->len;
    int64_t line_start = 0;
    for (int64_t i = 0; i <= len; ++i) {
        if (i < len && !p[i]) {
            wang_fail("invalid yaml: raw NUL", sizeof("invalid yaml: raw NUL") - 1);
            return 0;
        }
        if (i == len || p[i] == '\n') {
            int64_t ls = line_start;
            int64_t le = i;
            while (ls < le && (p[ls] == ' ' || p[ls] == '\t')) {
                ++ls;
            }
            while (le > ls && (p[le - 1] == ' ' || p[le - 1] == '\r' || p[le - 1] == '\t')) {
                --le;
            }
            if (ls < le && p[ls] != '#') {
                int64_t colon = -1;
                for (int64_t k = ls; k < le; ++k) {
                    if (p[k] == ':') {
                        colon = k;
                        break;
                    }
                }
                if (colon > ls) {
                    int64_t ks = ls;
                    int64_t ke = colon;
                    while (ke > ks && (p[ke - 1] == ' ' || p[ke - 1] == '\t')) {
                        --ke;
                    }
                    int64_t vs = colon + 1;
                    while (vs < le && (p[vs] == ' ' || p[vs] == '\t')) {
                        ++vs;
                    }
                    int64_t ve = le;
                    while (ve > vs && (p[ve - 1] == ' ' || p[ve - 1] == '\t')) {
                        --ve;
                    }
                    slot_t key = (slot_t)(intptr_t)t_wstr_new(p + ks, ke - ks);
                    /* value: quoted string, bool, int, else string */
                    slot_t val;
                    if (vs < ve && p[vs] == '"') {
                        int64_t size = t_yaml_quoted(p + vs, ve - vs, 0, 0x7ffffffffffffffeLL);
                        if (size < 0) {
                            wang_fail("invalid yaml: expected a complete single-line double-quoted scalar",
                                      sizeof("invalid yaml: expected a complete single-line double-quoted scalar") - 1);
                            return 0;
                        }
                        TWangStr *text = t_wstr_new(0, size);
                        if (!text || t_yaml_quoted(p + vs, ve - vs, text->data, size) != size) {
                            if (text) { t_free(text->data); t_free(text); }
                            wang_fail("cannot convert yaml: string allocation or length mismatch",
                                      sizeof("cannot convert yaml: string allocation or length mismatch") - 1);
                            return 0;
                        }
                        val = (slot_t)(intptr_t)text;
                    } else {
                        val = t_yaml_plain(p + vs, ve - vs);
                        if (!val) return 0;
                    }
                    wang_map_set(map, key, val, 1);
                }
            }
            line_start = i + 1;
        }
    }
    return map;
}

/* `Yaml.Stringify`: emit the serde_yaml block style used by the VM for JSON
 * values, with sorted mapping keys. Strings whose scalar style cannot be
 * reproduced exactly are rejected with a stable error code instead of
 * silently emitting different YAML. */
static const char t_yaml_unsupported[] =
    "[E_NATIVE_YAML_UNSUPPORTED] cannot serialize yaml string";
static int bytes_valid_utf8(const unsigned char *s, t_u64 n);

static int t_yaml_eq(const char *s, int64_t n, const char *word) {
    int64_t w = (int64_t)strlen(word);
    return n == w && memcmp(s, word, (size_t)n) == 0;
}

static int t_yaml_numeric_like(const char *s, int64_t n) {
    int64_t i = 0;
    if (n <= 0) return 0;
    if (s[0] == '+' || s[0] == '-') i = 1;
    if (i >= n) return 0;
    if (s[i] == '.') {
        if (i + 1 >= n || s[i + 1] < '0' || s[i + 1] > '9') return 0;
        ++i;
    }
    int digits = 0, dots = 0, exp = 0;
    for (; i < n; ++i) {
        char c = s[i];
        if (c >= '0' && c <= '9') { ++digits; continue; }
        if (c == '.') { if (dots || exp) return 0; ++dots; continue; }
        if ((c == 'e' || c == 'E') && digits && !exp) {
            exp = 1;
            if (i + 1 < n && (s[i + 1] == '+' || s[i + 1] == '-')) ++i;
            continue;
        }
        return 0;
    }
    return digits > 0;
}

static int t_yaml_plain_safe(const char *s, int64_t n) {
    if (n <= 0 || !bytes_valid_utf8((const unsigned char *)s, (t_u64)n)) return 0;
    static const char *indicators = "-?:,[]{}#&*!|>'\"%@`";
    unsigned char first = (unsigned char)s[0], last = (unsigned char)s[n - 1];
    if (first == ' ' || first == '\t' || last == ' ' || last == '\t') return 0;
    if (strchr(indicators, first) != 0) return 0;
    for (int64_t i = 0; i < n; ++i) {
        unsigned char c = (unsigned char)s[i];
        if (c < 0x20 || c == 0x7f) return 0;
        if (c == ':' && (i + 1 == n || s[i + 1] == ' ')) return 0;
        if (c == '#' && i > 0 && s[i - 1] == ' ') return 0;
    }
    static const char *reserved[] = {
        "null", "Null", "NULL", "~", "true", "True", "TRUE",
        "false", "False", "FALSE", ".inf", ".Inf", ".INF",
        "+.inf", "+.Inf", "+.INF", "-.inf", "-.Inf", "-.INF",
        ".nan", ".NaN", ".NAN"
    };
    for (size_t i = 0; i < sizeof(reserved) / sizeof(reserved[0]); ++i) {
        if (t_yaml_eq(s, n, reserved[i])) return 0;
    }
    return !t_yaml_numeric_like(s, n);
}

static int t_yaml_emit_str(TStrBuf *b, const char *s, int64_t n, int64_t indent, int newline) {
    if (!bytes_valid_utf8((const unsigned char *)s, (t_u64)n)) {
        wang_fail(t_yaml_unsupported, sizeof(t_yaml_unsupported) - 1);
        return 0;
    }
    if (t_yaml_plain_safe(s, n)) {
        t_buf_puts(b, s, n);
        if (newline) t_buf_putc(b, '\n');
        return 1;
    }
    int has_newline = 0, bad_control = 0;
    for (int64_t i = 0; i < n; ++i) {
        unsigned char c = (unsigned char)s[i];
        if (c == '\n') has_newline = 1;
        else if (c < 0x20 || c == 0x7f) bad_control = 1;
    }
    if (has_newline && !bad_control && newline) {
        int keep = n >= 2 && s[n - 1] == '\n' && s[n - 2] == '\n';
        int clip = !keep && s[n - 1] == '\n';
        t_buf_puts(b, keep ? "|+\n" : clip ? "|\n" : "|-\n", clip ? 2 : 3);
        for (int64_t i = 0; i < n;) {
            int64_t end = i;
            while (end < n && s[end] != '\n') ++end;
            if (end > i && (s[i] == ' ' || s[end - 1] == ' ')) {
                wang_fail(t_yaml_unsupported, sizeof(t_yaml_unsupported) - 1);
                return 0;
            }
            if (end > i) {
                for (int64_t k = 0; k < indent + 2; ++k) t_buf_putc(b, ' ');
                t_buf_puts(b, s + i, end - i);
            }
            t_buf_putc(b, '\n');
            i = end < n ? end + 1 : n;
        }
        return 1;
    }
    if (bad_control || (has_newline && !newline)) {
        static const char hex[] = "0123456789ABCDEF";
        t_buf_putc(b, '"');
        for (int64_t i = 0; i < n; ++i) {
            unsigned char c = (unsigned char)s[i];
            if (c == '\0') t_buf_puts(b, "\\0", 2);
            else if (c == '\t') t_buf_puts(b, "\\t", 2);
            else if (c == '\r') t_buf_puts(b, "\\r", 2);
            else if (c == '\n') t_buf_puts(b, "\\n", 2);
            else if (c == '"' || c == '\\') { t_buf_putc(b, '\\'); t_buf_putc(b, (char)c); }
            else if (c < 0x20 || c == 0x7f) {
                char esc[4] = { '\\', 'x', hex[c >> 4], hex[c & 15] };
                t_buf_puts(b, esc, 4);
            } else t_buf_putc(b, (char)c);
        }
        t_buf_putc(b, '"');
        if (newline) t_buf_putc(b, '\n');
        return 1;
    }
    t_buf_putc(b, '\'');
    for (int64_t i = 0; i < n; ++i) {
        if (s[i] == '\'') t_buf_putc(b, '\'');
        t_buf_putc(b, s[i]);
    }
    t_buf_putc(b, '\'');
    if (newline) t_buf_putc(b, '\n');
    return 1;
}

static void t_yaml_indent(TStrBuf *b, int64_t indent) {
    for (int64_t i = 0; i < indent; ++i) t_buf_putc(b, ' ');
}

static int t_yaml_scalar_or_empty(slot_t s) {
    int kind = t_json_kind(s);
    if (kind == T_JSON_OBJECT) return ((WangMap *)(intptr_t)s)->len == 0;
    if (kind == T_JSON_ARRAY) return ((WangSeq *)(intptr_t)s)->len == 0;
    return 1;
}

static int t_yaml_emit(TStrBuf *b, slot_t s, int64_t indent, int inline_first) {
    int kind = t_json_kind(s);
    if (kind == T_JSON_OBJECT) {
        WangMap *m = (WangMap *)(intptr_t)s;
        if (m->len == 0) {
            t_buf_puts(b, "{}\n", 3);
            return 1;
        }
        int64_t *order = t_json_sorted_keys(m);
        if (!order) {
            wang_fail(t_yaml_unsupported, sizeof(t_yaml_unsupported) - 1);
            return 0;
        }
        for (int64_t i = 0; i < m->len; ++i) {
            const WangMapEntry *e = &m->entries[order[i]];
            if (i > 0 || !inline_first) t_yaml_indent(b, indent);
            TWangStr *ks = (TWangStr *)(intptr_t)e->key;
            if (!ks || !t_yaml_emit_str(b, ks->data, (int64_t)ks->len, indent, 0)) {
                t_free(order);
                return 0;
            }
            t_buf_putc(b, ':');
            if (t_yaml_scalar_or_empty(e->val)) {
                t_buf_putc(b, ' ');
                if (!t_yaml_emit(b, e->val, indent, 1)) {
                    t_free(order);
                    return 0;
                }
            } else {
                t_buf_putc(b, '\n');
                /* serde_yaml keeps a sequence under a mapping key at the
                 * mapping's own indent, while a nested mapping adds two. */
                int child_indent = t_json_kind(e->val) == T_JSON_ARRAY ? indent : indent + 2;
                if (!t_yaml_emit(b, e->val, child_indent, 0)) {
                    t_free(order);
                    return 0;
                }
            }
        }
        t_free(order);
        return 1;
    }
    if (kind == T_JSON_ARRAY) {
        WangSeq *q = (WangSeq *)(intptr_t)s;
        if (q->len == 0) {
            t_buf_puts(b, "[]\n", 3);
            return 1;
        }
        for (int64_t i = 0; i < q->len; ++i) {
            if (i > 0 || !inline_first) t_yaml_indent(b, indent);
            t_buf_puts(b, "- ", 2);
            if (!t_yaml_emit(b, q->items[i],
                             t_yaml_scalar_or_empty(q->items[i]) ? indent : indent + 2, 1))
                return 0;
        }
        return 1;
    }
    if (kind == T_JSON_STR) {
        TWangStr *str = (TWangStr *)(intptr_t)s;
        return t_yaml_emit_str(b, str ? str->data : "", str ? (int64_t)str->len : 0, indent, 1);
    }
    if (kind == T_JSON_NULL) {
        t_buf_puts(b, "null\n", 5);
        return 1;
    }
    if (kind == T_JSON_BOOL) {
        int yes = wang_json_as_bool(s) != 0;
        t_buf_puts(b, yes ? "true\n" : "false\n", yes ? 5 : 6);
        return 1;
    }
    if (kind == T_JSON_FLOAT) {
        extern void *wang_str_from_float(double value);
        TWangStr *fs = (TWangStr *)wang_str_from_float(wang_json_as_f64(s));
        if (!fs) {
            wang_fail(t_yaml_unsupported, sizeof(t_yaml_unsupported) - 1);
            return 0;
        }
        t_buf_puts(b, fs->data, (int64_t)fs->len);
        t_buf_putc(b, '\n');
        return 1;
    }
    uint64_t u = (uint64_t)s;
    if ((u & 3u) == T_JSON_INT_BITS) t_j_write_num(b, t_json_int_value(s));
    else if ((u & 3u) == 1u) t_j_write_num(b, (int64_t)s);
    else {
        const TJsonWide *wide = (const TJsonWide *)(intptr_t)s;
        if (wide->tag == 8) t_write_magnitude(b, wide->value, 0);
        else t_j_write_num(b, (int64_t)wide->value);
    }
    t_buf_putc(b, '\n');
    return 1;
}

int64_t wang_yaml_stringify(int64_t json_handle) {
    TStrBuf b = {0, 0, 0};
    if (!t_yaml_emit(&b, wang_json_raw((slot_t)json_handle), 0, 1)) {
        if (b.d) t_free(b.d);
        return 0;
    }
    TWangStr *out = t_wstr_new(b.d ? b.d : "", b.len);
    if (b.d) t_free(b.d);
    return (int64_t)(intptr_t)out;
}

/* ------------------------------------------------------------------ */
/* string methods (mirror runtime.c WangStr layout)                      */
/* ------------------------------------------------------------------ */

static const char *t_sdata(TWangStr *s) { return s == 0 ? 0 : s->data; }
static int64_t t_slen(TWangStr *s) { return s == 0 ? 0 : (int64_t)s->len; }

/* MSVC freestanding cannot include emmintrin.h (it pulls CRT headers such as
   malloc.h). Keep the portable scalar path there; GCC/Clang and NEON targets
   still use the SIMD paths below. WANG_RUNTIME_SCALAR_ONLY is a test-only
   switch that exercises the same fallback on SIMD-capable hosts. */
#if !defined(WANG_RUNTIME_SCALAR_ONLY)
#if defined(__SSE2__) && !defined(_MSC_VER)
#include <emmintrin.h>
#define T_HAVE_SSE2 1
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
#include <immintrin.h>
#if defined(__clang__) && (defined(__x86_64__) || defined(__i386__))
#include <cpuid.h>
#endif
#define T_HAVE_AVX2 1
#endif
#elif defined(__ARM_NEON) || defined(__ARM_NEON__)
#include <arm_neon.h>
#define T_HAVE_NEON 1
#endif
#endif

static int t_ctz32(unsigned v) {
#if !defined(_MSC_VER) && (defined(__GNUC__) || defined(__clang__))
    return __builtin_ctz(v);
#else
    int n = 0;
    if (v == 0) {
        return 0;
    }
    while ((v & 1u) == 0) {
        v >>= 1;
        ++n;
    }
    return n;
#endif
}

static int t_popcount32(unsigned v) {
    v = v - ((v >> 1) & 0x55555555u);
    v = (v & 0x33333333u) + ((v >> 2) & 0x33333333u);
    return (int)((((v + (v >> 4)) & 0x0F0F0F0Fu) * 0x01010101u) >> 24);
}

static int t_cp_len(unsigned char c);

#if defined(T_HAVE_AVX2)
__attribute__((target("avx2")))
static int64_t t_find_byte_avx2(const char *hay, int64_t from, int64_t limit,
                                char c) {
    int64_t i = from;
    __m256i target = _mm256_set1_epi8(c);
    while (i + 32 <= limit) {
        __m256i chunk = _mm256_loadu_si256((const __m256i *)(const void *)(hay + i));
        unsigned mask = (unsigned)_mm256_movemask_epi8(_mm256_cmpeq_epi8(chunk, target));
        if (mask != 0) {
            return i + (int64_t)t_ctz32(mask);
        }
        i += 32;
    }
    if (i + 16 <= limit) {
        __m128i target128 = _mm_set1_epi8(c);
        __m128i chunk = _mm_loadu_si128((const __m128i *)(const void *)(hay + i));
        unsigned mask = (unsigned)_mm_movemask_epi8(_mm_cmpeq_epi8(chunk, target128));
        if (mask != 0) {
            return i + (int64_t)t_ctz32(mask);
        }
        i += 16;
    }
    while (i < limit) {
        if (hay[i] == c) {
            return i;
        }
        ++i;
    }
    return -1;
}

__attribute__((target("avx2")))
static int64_t t_cp_count_avx2(const char *d, int64_t n) {
    int64_t c = 0;
    int64_t i = 0;
    __m256i class_mask = _mm256_set1_epi8((char)0xC0);
    __m256i cont_mask = _mm256_set1_epi8((char)0x80);
    for (; i + 32 <= n; i += 32) {
        __m256i chunk = _mm256_loadu_si256((const __m256i *)(const void *)(d + i));
        __m256i is_cont = _mm256_cmpeq_epi8(_mm256_and_si256(chunk, class_mask), cont_mask);
        unsigned mask = (unsigned)_mm256_movemask_epi8(is_cont);
        c += 32 - (int64_t)t_popcount32(mask);
    }
    if (i + 16 <= n) {
        __m128i chunk = _mm_loadu_si128((const __m128i *)(const void *)(d + i));
        __m128i is_cont = _mm_cmpeq_epi8(
            _mm_and_si128(chunk, _mm_set1_epi8((char)0xC0)), _mm_set1_epi8((char)0x80));
        unsigned mask = (unsigned)_mm_movemask_epi8(is_cont) & 0xFFFFu;
        c += 16 - (int64_t)t_popcount32(mask);
        i += 16;
    }
    /* The final vector chunk may split a UTF-8 scalar. Its leading byte was
       already counted; skip trailing continuation bytes instead of counting
       them as separate scalars in the scalar tail. */
    while (i < n && (((unsigned char)d[i]) & 0xC0) == 0x80) {
        ++i;
    }
    while (i < n) {
        int k = t_cp_len((unsigned char)d[i]);
        if (k > n - i) {
            k = (int)(n - i);
        }
        i += k;
        ++c;
    }
    return c;
}

static int t_have_avx2(void) {
    static int cached = -1;
    if (cached < 0) {
#if defined(__clang__)
        /* zig cc / clang compiler-rt does not export GCC's __cpu_model symbols
           for __builtin_cpu_supports; use CPUID + XGETBV directly (no ext refs). */
        unsigned int a, b, c, d, xa = 0, xd = 0;
        __cpuid(0, a, b, c, d);
        unsigned int max_leaf = a;
        __cpuid_count(1, 0, a, b, c, d);
        int osxsave = (c & (1u << 27)) != 0, avx = (c & (1u << 28)) != 0;
        if (osxsave) __asm__ volatile("xgetbv" : "=a"(xa), "=d"(xd) : "c"(0));
        int avx2 = 0;
        if (max_leaf >= 7) {
            __cpuid_count(7, 0, a, b, c, d);
            avx2 = (avx && osxsave && (xa & 6u) == 6u && (b & (1u << 5))) ? 1 : 0;
        }
        cached = avx2;
#else
        __builtin_cpu_init();
        cached = __builtin_cpu_supports("avx2") ? 1 : 0;
#endif
    }
    return cached;
}
#endif

/* Return the first index >= from with hay[i] == c, bounded by limit (exclusive). */
static int64_t t_find_byte(const char *hay, int64_t from, int64_t limit,
                           char c) {
    int64_t i = from;
#if defined(T_HAVE_AVX2)
    if (t_have_avx2()) {
        return t_find_byte_avx2(hay, from, limit, c);
    }
#endif
#if defined(T_HAVE_SSE2)
    __m128i target = _mm_set1_epi8(c);
    while (i + 16 <= limit) {
        __m128i chunk = _mm_loadu_si128((const __m128i *)(const void *)(hay + i));
        unsigned mask = (unsigned)_mm_movemask_epi8(_mm_cmpeq_epi8(chunk, target));
        if (mask != 0) {
            return i + (int64_t)t_ctz32(mask);
        }
        i += 16;
    }
#elif defined(T_HAVE_NEON)
    uint8x16_t target = vdupq_n_u8((uint8_t)c);
    while (i + 16 <= limit) {
        uint8x16_t chunk = vld1q_u8((const uint8_t *)(hay + i));
        uint8x16_t eq = vceqq_u8(chunk, target);
        /* Common miss path has no stack spill. */
        if (vmaxvq_u8(eq) != 0) {
            uint8_t lanes[16];
            vst1q_u8(lanes, eq);
            for (int lane = 0; lane < 16; ++lane) {
                if (lanes[lane] != 0) {
                    return i + lane;
                }
            }
        }
        i += 16;
    }
#endif
    while (i < limit) {
        if (hay[i] == c) {
            return i;
        }
        ++i;
    }
    return -1;
}

static int64_t t_find(const char *hay, int64_t hlen, const char *needle,
                      int64_t nlen) {
    if (nlen <= 0) {
        return 0;
    }
    if (hlen < nlen) {
        return -1;
    }
    int64_t last = hlen - nlen;
    int64_t from = 0;
    char first = needle[0];
    while (from <= last) {
        int64_t pos = t_find_byte(hay, from, last + 1, first);
        if (pos < 0) {
            return -1;
        }
        int64_t j = 1;
        while (j < nlen && hay[pos + j] == needle[j]) {
            ++j;
        }
        if (j == nlen) {
            return pos;
        }
        from = pos + 1;
    }
    return -1;
}

static int t_cp_len(unsigned char c) {
    if ((c & 0x80) == 0) {
        return 1;
    }
    if ((c & 0xE0) == 0xC0) {
        return 2;
    }
    if ((c & 0xF0) == 0xE0) {
        return 3;
    }
    if ((c & 0xF8) == 0xF0) {
        return 4;
    }
    return 1;
}

static int64_t t_cp_count(const char *d, int64_t n) {
    /* Valid UTF-8 scalar count: every byte that is not a continuation byte. */
#if defined(T_HAVE_AVX2)
    if (t_have_avx2()) {
        return t_cp_count_avx2(d, n);
    }
#endif
    int64_t c = 0;
    int64_t i = 0;
#if defined(T_HAVE_SSE2)
    __m128i class_mask = _mm_set1_epi8((char)0xC0);
    __m128i cont_mask = _mm_set1_epi8((char)0x80);
    for (; i + 16 <= n; i += 16) {
        __m128i chunk = _mm_loadu_si128((const __m128i *)(const void *)(d + i));
        __m128i is_cont = _mm_cmpeq_epi8(_mm_and_si128(chunk, class_mask), cont_mask);
        unsigned mask = (unsigned)_mm_movemask_epi8(is_cont) & 0xFFFFu;
        c += 16 - (int64_t)t_popcount32(mask);
    }
#elif defined(T_HAVE_NEON)
    uint8x16_t class_mask = vdupq_n_u8(0xC0);
    uint8x16_t cont_mask = vdupq_n_u8(0x80);
    for (; i + 16 <= n; i += 16) {
        uint8x16_t chunk = vld1q_u8((const uint8_t *)(d + i));
        uint8x16_t is_cont = vceqq_u8(vandq_u8(chunk, class_mask), cont_mask);
        c += 16 - (int64_t)vaddvq_u8(vshrq_n_u8(is_cont, 7));
    }
#endif
    /* A partial vector chunk can end inside a multibyte scalar; finish its
       continuation bytes without counting another scalar. */
    while (i < n && (((unsigned char)d[i]) & 0xC0) == 0x80) {
        ++i;
    }
    while (i < n) {
        int k = t_cp_len((unsigned char)d[i]);
        if (k > n - i) {
            k = (int)(n - i);
        }
        i += k;
        ++c;
    }
    return c;
}

/* Byte offset after `idx` Unicode scalars (clamped to n). */
static int64_t t_cp_offset(const char *d, int64_t n, int64_t idx) {
    int64_t i = 0;
    int64_t c = 0;
    while (i < n && c < idx) {
        int k = t_cp_len((unsigned char)d[i]);
        if (k > n - i) {
            k = (int)(n - i);
        }
        i += k;
        ++c;
    }
    return i;
}

int64_t wang_str_len(int64_t h) {
    TWangStr *s = (TWangStr *)(intptr_t)h;
    if (s == 0) {
        return 0;
    }
    return t_cp_count(s->data, (int64_t)s->len);
}

int64_t wang_str_contains(int64_t a, int64_t b) {
    const char *ha = t_sdata((TWangStr *)(intptr_t)a);
    const char *nb = t_sdata((TWangStr *)(intptr_t)b);
    if (ha == 0 || nb == 0) {
        return 0;
    }
    return t_find(ha, t_slen((TWangStr *)(intptr_t)a), nb,
                 t_slen((TWangStr *)(intptr_t)b)) >= 0
               ? 1
               : 0;
}

int64_t wang_str_starts(int64_t a, int64_t b) {
    TWangStr *sa = (TWangStr *)(intptr_t)a;
    TWangStr *sb = (TWangStr *)(intptr_t)b;
    if (sa == 0 || sb == 0) {
        return 0;
    }
    if ((int64_t)sb->len > (int64_t)sa->len) {
        return 0;
    }
#if defined(WANG_FREESTANDING)
    for (t_u64 i = 0; i < sb->len; ++i) {
        if (sa->data[i] != sb->data[i]) {
            return 0;
        }
    }
    return 1;
#else
    return memcmp(sa->data, sb->data, sb->len) == 0;
#endif
}

int64_t wang_str_ends(int64_t a, int64_t b) {
    TWangStr *sa = (TWangStr *)(intptr_t)a;
    TWangStr *sb = (TWangStr *)(intptr_t)b;
    if (sa == 0 || sb == 0) {
        return 0;
    }
    if ((int64_t)sb->len > (int64_t)sa->len) {
        return 0;
    }
    int64_t off = (int64_t)sa->len - (int64_t)sb->len;
#if defined(WANG_FREESTANDING)
    for (t_u64 i = 0; i < sb->len; ++i) {
        if (sa->data[off + i] != sb->data[i]) {
            return 0;
        }
    }
    return 1;
#else
    return memcmp(sa->data + off, sb->data, sb->len) == 0;
#endif
}

int64_t wang_str_index_of(int64_t a, int64_t b) {
    const char *ha = t_sdata((TWangStr *)(intptr_t)a);
    const char *nb = t_sdata((TWangStr *)(intptr_t)b);
    if (ha == 0 || nb == 0) {
        return -1;
    }
    int64_t hit = t_find(ha, t_slen((TWangStr *)(intptr_t)a), nb,
                         t_slen((TWangStr *)(intptr_t)b));
    if (hit < 0) {
        return -1;
    }
    return t_cp_count(ha, hit);
}

int64_t wang_str_substr(int64_t h, int64_t start, int64_t len) {
    TWangStr *s = (TWangStr *)(intptr_t)h;
    if (s == 0) {
        return 0;
    }
    int64_t total_b = (int64_t)s->len;
    int64_t total_c = t_cp_count(s->data, total_b);
    if (start < 0 || len < 0) {
        const char msg[] = "[E_TRAP_BOUNDS] substr start and length must be non-negative";
        wang_fail(msg, sizeof(msg) - 1);
        return 0;
    }
    if (start > total_c) {
        const char msg[] = "[E_TRAP_BOUNDS] substr start is out of bounds";
        wang_fail(msg, sizeof(msg) - 1);
        return 0;
    }
    if (len > total_c - start) {
        len = total_c - start;
    }
    int64_t b0 = t_cp_offset(s->data, total_b, start);
    int64_t b1 = t_cp_offset(s->data, total_b, start + len);
    return (int64_t)(intptr_t)t_wstr_new(s->data + b0, b1 - b0);
}

int64_t wang_str_replace(int64_t h, int64_t old, int64_t new) {
    TWangStr *s = (TWangStr *)(intptr_t)h;
    TWangStr *so = (TWangStr *)(intptr_t)old;
    TWangStr *sn = (TWangStr *)(intptr_t)new;
    if (s == 0 || so == 0 || sn == 0) {
        return h;
    }
    /* Measure the non-overlapping matches first. Write directly to the
     * result so both runtime modes support multi-page text without a
     * scratch buffer or any reallocations during copying. */
    const int64_t slen = (int64_t)s->len;
    const int64_t olen = (int64_t)so->len;
    const int64_t nlen = (int64_t)sn->len;
    if (!olen) {
        /* An empty needle matches scalar boundaries, including both ends. */
        int64_t count = 1;
        for (int64_t i = 0; i < slen; i++) {
            if ((s->data[i] & 0xc0) != 0x80) ++count;
        }
        if (nlen > (0x7ffffffffffffffeLL - slen) / count) {
            const char msg[] = "Replace result too large";
            wang_fail(msg, sizeof(msg) - 1);
            return 0;
        }
        TWangStr *result = t_wstr_new(0, slen + count * nlen);
        if (!result) return 0;
        int64_t pos = 0;
        for (int64_t i = 0; i <= slen; i++) {
            if (i == slen || (s->data[i] & 0xc0) != 0x80) {
                if (nlen) t_copy(result->data + pos, sn->data, (t_u64)nlen);
                pos += nlen;
            }
            if (i < slen) result->data[pos++] = s->data[i];
        }
        return (int64_t)(intptr_t)result;
    }
    int64_t size = slen;
    int64_t i = 0;
    while (i < slen) {
        int64_t hit = t_find(s->data + i, slen - i, so->data, olen);
        if (hit < 0) break;
        size -= olen;
        if (nlen > 0x7ffffffffffffffeLL - size) {
#if defined(WANG_FREESTANDING)
            const char msg[] = "Replace result too large";
            wang_fail(msg, sizeof(msg) - 1);
            return 0;
#else
            abort();
#endif
        }
        size += nlen;
        i += hit + olen;
    }
    if (i == 0) return (int64_t)(intptr_t)t_wstr_new(s->data, slen);

    TWangStr *out = t_wstr_new(0, size);
    if (out == 0) return 0;
    int64_t w = 0;
    i = 0;
    while (i < slen) {
        int64_t hit = t_find(s->data + i, slen - i, so->data, olen);
        int64_t gap = hit < 0 ? slen - i : hit;
#if defined(WANG_FREESTANDING)
        if (gap) t_copy(out->data + w, s->data + i, (t_u64)gap);
        if (hit >= 0 && nlen) t_copy(out->data + w + gap, sn->data, (t_u64)nlen);
#else
        if (gap) memcpy(out->data + w, s->data + i, (size_t)gap);
        if (hit >= 0 && nlen) memcpy(out->data + w + gap, sn->data, (size_t)nlen);
#endif
        if (hit < 0) break;
        w += gap + nlen;
        i += gap + olen;
    }
    return (int64_t)(intptr_t)out;
}

/* Private, little-endian WC17 table emitted by the compiler on demand.
 * Map rows carry a scalar key and up to three 21-bit output scalars.
 * Context rows carry inclusive endpoints and the effective UCD class. */
#define T_CASE_SCALAR_MASK 0x1fffffU
#define T_CASE_CASED 1
#define T_CASE_IGNORABLE 2
#define T_CASE_MAX_BYTES 0x7ffffffffffffffeLL

typedef struct TCaseTable {
    const uint8_t *mapping, *classes;
    uint32_t maps, ranges;
} TCaseTable;

static uint32_t t_case_word(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) |
           ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static int t_case_table(TCaseTable *out, const uint8_t *bytes, int64_t size, int upper) {
    if (!bytes || size < 16 || bytes[0] != 'W' || bytes[1] != 'C' ||
        bytes[2] != '1' || bytes[3] != '7') return 0;
    uint32_t up = t_case_word(bytes + 4), down = t_case_word(bytes + 8);
    uint32_t ranges = t_case_word(bytes + 12);
    t_u64 end = 16 + 12 * ((t_u64)up + down);
    if (end + 8 * (t_u64)ranges != (t_u64)size) return 0;
    out->mapping = bytes + 16 + (upper ? 0 : 12 * (t_u64)up);
    out->maps = upper ? up : down;
    out->classes = bytes + end;
    out->ranges = ranges;
    return 1;
}

static int t_case_class(const TCaseTable *table, uint32_t cp) {
    uint32_t lo = 0, hi = table->ranges;
    while (lo < hi) {
        uint32_t mid = lo + (hi - lo) / 2;
        const uint8_t *row = table->classes + 8 * (t_u64)mid;
        uint32_t end = t_case_word(row + 4);
        if (cp < t_case_word(row)) hi = mid;
        else if (cp > (end & T_CASE_SCALAR_MASK)) lo = mid + 1;
        else return (int)(end >> 21);
    }
    return 0;
}

static t_u64 t_case_map(const TCaseTable *table, uint32_t cp) {
    uint32_t lo = 0, hi = table->maps;
    while (lo < hi) {
        uint32_t mid = lo + (hi - lo) / 2;
        const uint8_t *row = table->mapping + 12 * (t_u64)mid;
        uint32_t key = t_case_word(row);
        if (cp < key) hi = mid;
        else if (cp > key) lo = mid + 1;
        else return (t_u64)t_case_word(row + 4) | ((t_u64)t_case_word(row + 8) << 32);
    }
    return cp;
}

static int t_case_decode(const char *text, int64_t len, uint32_t *cp) {
    const uint8_t *s = (const uint8_t *)text;
    if (!len) return 0;
    if (s[0] < 0x80) { *cp = s[0]; return 1; }
    if (s[0] < 0xc2 || s[0] > 0xf4) return 0;
    int width = t_cp_len(s[0]);
    if (width > len) return 0;
    uint32_t value = s[0] & (0x7fU >> width);
    for (int i = 1; i < width; ++i) {
        if ((s[i] & 0xc0) != 0x80) return 0;
        value = (value << 6) | (s[i] & 0x3f);
    }
    if ((width == 3 && value < 0x800) || (width == 4 && value < 0x10000) ||
        value > 0x10ffff || (value >= 0xd800 && value <= 0xdfff)) return 0;
    *cp = value;
    return width;
}

static int t_case_width(uint32_t cp) {
    return cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
}

static void t_case_put(char *out, uint32_t cp, int width) {
    if (width == 1) { out[0] = (char)cp; return; }
    for (int i = width - 1; i > 0; --i) {
        out[i] = (char)(0x80 | (cp & 0x3f));
        cp >>= 6;
    }
    out[0] = (char)((0xffU << (8 - width)) | cp);
}

static int t_case_following_cased(const TCaseTable *table, const char *text, int64_t len) {
    for (int64_t i = 0; i < len;) {
        uint32_t cp;
        int width = t_case_decode(text + i, len - i, &cp);
        if (!width) return -1;
        int kind = t_case_class(table, cp);
        if (kind != T_CASE_IGNORABLE) return kind == T_CASE_CASED;
        i += width;
    }
    return 0;
}

/* Return -1 on invalid input or output overflow. A marked sigma is not
 * ignorable, so lookahead cannot repeatedly scan the same ignorable run. */
static int64_t t_case_convert(const TCaseTable *table, const char *text, int64_t len,
                              char *out, int64_t limit, int upper) {
    int64_t written = 0;
    int preceding_cased = 0;
    for (int64_t i = 0; i < len;) {
        uint32_t cp;
        int width = t_case_decode(text + i, len - i, &cp);
        if (!width) return -1;
        i += width;
        t_u64 mapped = t_case_map(table, cp);
        if (!upper) {
            if (cp == 0x03a3 && preceding_cased) {
                int following = t_case_following_cased(table, text + i, len - i);
                if (following < 0) return -1;
                if (!following) mapped = 0x03c2;
            }
            int kind = t_case_class(table, cp);
            if (kind != T_CASE_IGNORABLE) preceding_cased = kind == T_CASE_CASED;
        }
        do {
            uint32_t output = (uint32_t)(mapped & T_CASE_SCALAR_MASK);
            int n = t_case_width(output);
            if (n > limit - written) return -1;
            if (out) t_case_put(out + written, output, n);
            written += n;
            mapped >>= 21;
        } while (mapped);
    }
    return written;
}

int64_t wang_str_case_unicode17(int64_t h, const uint8_t *bytes, int64_t size, int64_t upper) {
    TWangStr *s = (TWangStr *)(intptr_t)h;
    if (!s) return 0;
    TCaseTable table;
    if (!t_case_table(&table, bytes, size, upper != 0)) {
        wang_fail("invalid Unicode casing table", sizeof("invalid Unicode casing table") - 1);
        return 0;
    }
    if (s->len <= (t_u64)T_CASE_MAX_BYTES) {
        t_u64 i = 0;
        while (i < s->len && (unsigned char)s->data[i] < 0x80) ++i;
        if (i == s->len) {
            TWangStr *ascii = t_wstr_new(s->data, (int64_t)s->len);
            if (!ascii) return 0;
            for (i = 0; i < ascii->len; ++i) {
                char c = ascii->data[i];
                if (upper && c >= 'a' && c <= 'z') ascii->data[i] = (char)(c - 32);
                if (!upper && c >= 'A' && c <= 'Z') ascii->data[i] = (char)(c + 32);
            }
            return (int64_t)(intptr_t)ascii;
        }
        int64_t n = t_case_convert(&table, s->data, (int64_t)s->len, 0, T_CASE_MAX_BYTES, upper != 0);
        if (n >= 0) {
            TWangStr *result = t_wstr_new(0, n);
            if (!result) return 0;
            if (t_case_convert(&table, s->data, (int64_t)s->len, result->data, n, upper != 0) == n)
                return (int64_t)(intptr_t)result;
            t_free(result->data);
            t_free(result);
        }
    }
    wang_fail("invalid UTF-8 or oversized Unicode casing result",
              sizeof("invalid UTF-8 or oversized Unicode casing result") - 1);
    return 0;
}

/* Unicode 17.0 White_Space, matching Rust str::trim. */
static int t_trim_space_width(const char *text, int64_t size) {
    if (size <= 0) return 0;
    const unsigned char *b = (const unsigned char *)text;
    unsigned int cp;
    int width;
    if (b[0] < 0x80) {
        width = 1;
        cp = b[0];
    } else if (b[0] == 0xc2 && size >= 2 && (b[1] & 0xc0) == 0x80) {
        width = 2;
        cp = ((b[0] & 0x1fU) << 6) | (b[1] & 0x3fU);
    } else if (b[0] >= 0xe0 && b[0] <= 0xef && size >= 3 &&
               (b[1] & 0xc0) == 0x80 && (b[2] & 0xc0) == 0x80) {
        width = 3;
        cp = ((b[0] & 0x0fU) << 12) | ((b[1] & 0x3fU) << 6) | (b[2] & 0x3fU);
        if (cp < 0x800) return 0;
    } else {
        return 0;
    }
    if ((cp >= 0x0009 && cp <= 0x000d) || cp == 0x0020 || cp == 0x0085 ||
        cp == 0x00a0 || cp == 0x1680 || (cp >= 0x2000 && cp <= 0x200a) ||
        cp == 0x2028 || cp == 0x2029 || cp == 0x202f || cp == 0x205f ||
        cp == 0x3000) {
        return width;
    }
    return 0;
}

static void t_trim_bounds(const char *text, int64_t len, int64_t *begin, int64_t *end) {
    int64_t l = 0;
    int64_t r = len;
    int width;
    while (l < r && (width = t_trim_space_width(text + l, r - l)) != 0) {
        l += width;
    }
    while (r > l) {
        int64_t start = r - 1;
        /* All White_Space scalars fit in three bytes. A four-byte
         * scalar or an incomplete sequence cannot match the suffix. */
        while (start > l && r - start < 3 &&
               ((unsigned char)text[start] & 0xc0) == 0x80) {
            --start;
        }
        width = t_trim_space_width(text + start, r - start);
        if (width == 0 || width != r - start) break;
        r = start;
    }
    *begin = l;
    *end = r;
}

int64_t wang_str_trim(int64_t h) {
    TWangStr *s = (TWangStr *)(intptr_t)h;
    if (!s) return 0;
    int64_t l, r;
    t_trim_bounds(s->data, (int64_t)s->len, &l, &r);
    return (int64_t)(intptr_t)t_wstr_new(s->data + l, r - l);
}

int64_t wang_str_split(int64_t h, int64_t sep) {
    int64_t list = wang_list_new();
    TWangStr *s = (TWangStr *)(intptr_t)h;
    TWangStr *ss = (TWangStr *)(intptr_t)sep;
    if (s == 0) {
        return list;
    }
    if (ss == 0 || ss->len == 0) {
        int64_t i = 0;
        int64_t slen = (int64_t)s->len;
        while (i < slen) {
            int k = t_cp_len((unsigned char)s->data[i]);
            if (k > slen - i) {
                k = (int)(slen - i);
            }
            wang_list_push(list,
                           (int64_t)(intptr_t)t_wstr_new(s->data + i, k));
            i += k;
        }
        return list;
    }
    int64_t slen = (int64_t)s->len;
    int64_t plen = (int64_t)ss->len;
    int64_t i = 0;
    while (i <= slen) {
        int64_t hit = t_find(s->data + i, slen - i, ss->data, plen);
        int64_t end = hit < 0 ? slen : i + hit;
        wang_list_push(list, (int64_t)(intptr_t)t_wstr_new(s->data + i, end - i));
        if (hit < 0) {
            break;
        }
        i = end + plen;
    }
    return list;
}

/* Normal process failure; existing native test reporting may return.
 * Keep the original untrimmed input in the diagnostic, as on the VM.
 * A small failure message fits on the stack; success never allocates. */
static void t_fail_number_text(const TWangStr *s, const char *suffix, const char *fallback) {
    const char prefix[] = "cannot parse `";
    const t_u64 prefix_len = sizeof(prefix) - 1;
    /* All three diagnostic suffixes have this fixed length. */
    const t_u64 suffix_len = sizeof("` as i32") - 1;
    if (s && s->data && s->len <= 0x7fffffffffffffffULL - prefix_len - suffix_len) {
        const t_u64 len = prefix_len + (t_u64)s->len + suffix_len;
        char storage[256];
        char *message = len <= sizeof(storage) ? storage : (char *)t_alloc(len);
        if (message) {
            t_copy(message, prefix, prefix_len);
            t_copy(message + prefix_len, s->data, (t_u64)s->len);
            t_copy(message + prefix_len + s->len, suffix, suffix_len);
            wang_fail(message, (int64_t)len);
            if (message != storage) t_free(message);
            return;
        }
    }
    wang_fail(fallback, sizeof("cannot parse text as i32") - 1);
}

static int64_t t_decimal_fail(const TWangStr *s, int narrow) {
    t_fail_number_text(s, narrow ? "` as i32" : "` as i64",
                       narrow ? "cannot parse text as i32" : "cannot parse text as i64");
    return 0;
}

static int64_t t_decimal_signed(int64_t h, int narrow) {
    const TWangStr *s = (const TWangStr *)(intptr_t)h;
    if (!s || !s->data || s->len > 0x7fffffffffffffffULL) return t_decimal_fail(s, narrow);

    int64_t i, end;
    t_trim_bounds(s->data, (int64_t)s->len, &i, &end);
    int negative = 0;
    if (i < end && (s->data[i] == '-' || s->data[i] == '+')) {
        negative = s->data[i] == '-';
        ++i;
    }
    if (i == end) return t_decimal_fail(s, narrow);

    const uint64_t limit = (narrow ? 0x7fffffffULL : 0x7fffffffffffffffULL) + (uint64_t)negative;
    const uint64_t cutoff = limit / 10;
    const uint64_t remainder = limit % 10;
    uint64_t magnitude = 0;
    for (; i < end; ++i) {
        const unsigned char byte = (unsigned char)s->data[i];
        if (byte < '0' || byte > '9') return t_decimal_fail(s, narrow);
        const uint64_t digit = (uint64_t)(byte - '0');
        if (magnitude > cutoff || (magnitude == cutoff && digit > remainder))
            return t_decimal_fail(s, narrow);
        magnitude = magnitude * 10 + digit;
    }
    if (negative && magnitude == 0x8000000000000000ULL)
        return -9223372036854775807LL - 1;
    return negative ? -(int64_t)magnitude : (int64_t)magnitude;
}

/* Narrow results are sign-extended in the existing scalar carrier. */
int64_t wang_str_to_i32(int64_t h) { return t_decimal_signed(h, 1); }
int64_t wang_str_to_i64(int64_t h) { return t_decimal_signed(h, 0); }

/* A bounded normal binary64 lane for fully checked decimal tokens.
 * Compute from the integer significand, not the already rounded fallback.
 * A plain token has no exponent suffix and uses an implicit exponent zero.
 * Other inputs retain the old conversion, including its error policy. */
static int t_f64_decimal_exact(const char *text, int64_t begin,
                               int64_t significand_end, int64_t end, double *out) {
    const uint64_t exact_limit = 1ULL << 53;
    const uint64_t shift_limit = 15;
    uint64_t significand = 0, frac_digits = 0;
    int saw_digit = 0, after_dot = 0;
    for (int64_t i = begin; i < significand_end; ++i) {
        const char c = text[i];
        if (c == '.' && !after_dot) {
            after_dot = 1;
            continue;
        }
        if (c < '0' || c > '9') return 0;
        const uint64_t digit = (uint64_t)(c - '0');
        if (significand > (exact_limit - digit) / 10) return 0;
        significand = significand * 10 + digit;
        saw_digit = 1;
        if (after_dot) ++frac_digits;
    }
    if (!saw_digit) return 0;

    uint64_t exponent = 0;
    int exponent_negative = 0;
    int exponent_fits = 1;
    if (significand_end < end) {
        int64_t i = significand_end + 1;
        if (i < end && (text[i] == '-' || text[i] == '+')) {
            exponent_negative = text[i] == '-';
            ++i;
        }
        if (i == end) return 0;
        // A positive explicit exponent can cancel the fractional digit count.
        // frac_digits is bounded by the length of the signed-index input range.
        const uint64_t exponent_limit = frac_digits + shift_limit;
        for (; i < end; ++i) {
            const char c = text[i];
            if (c < '0' || c > '9') return 0;
            const uint64_t digit = (uint64_t)(c - '0');
            if (exponent_fits) {
                if (exponent > (exponent_limit - digit) / 10)
                    exponent_fits = 0;
                else
                    exponent = exponent * 10 + digit;
            }
        }
    }
    if (!significand) {
        // Lexically valid zero stays zero even for an exponent too large
        // to accumulate. The caller applies the original sign.
        *out = 0.0;
        return 1;
    }
    if (!exponent_fits) return 0;

    if (!exponent_negative && exponent >= frac_digits) {
        uint64_t shift = exponent - frac_digits; // bounded by exponent_limit
        for (; shift; --shift) {
            if (significand > exact_limit / 10) return 0;
            significand *= 10;
        }
        *out = (double)(int64_t)significand;
        return 1;
    }

    uint64_t shift;
    if (exponent_negative) {
        if (exponent > shift_limit || frac_digits > shift_limit - exponent) return 0;
        shift = frac_digits + exponent;
    } else {
        shift = frac_digits - exponent;
        if (shift > shift_limit) return 0;
    }
    int64_t divisor = 1;
    for (; shift; --shift) divisor *= 10;
    // Both integer casts are exact; hardware division rounds only once.
    *out = (double)(int64_t)significand / (double)divisor;
    return 1;
}

static int t_f64_ascii_token(const char *text, int64_t len, const char *token, int64_t n) {
    if (len != n) return 0;
    for (int64_t i = 0; i < n; ++i) {
        unsigned char c = (unsigned char)text[i];
        if (c >= 'A' && c <= 'Z') c = (unsigned char)(c + ('a' - 'A'));
        if (c != (unsigned char)token[i]) return 0;
    }
    return 1;
}

static double t_f64_text_failure(void) {
    const char msg[] = "cannot parse text as f64";
    wang_fail(msg, sizeof(msg) - 1);
    return 0.0; /* The native test wrapper may return after latching failure. */
}

/* Decimal order is the exponent of the first nonzero significant digit.
 * The near-overflow order 308 and near-zero order -324 are not decided
 * by order alone. The caller gives magnitudes so subtraction cannot
 * overflow, even when an explicit exponent cancels mantissa position. */
static int t_f64_extreme_order(uint64_t position, int position_negative,
                               uint64_t exponent, int exponent_negative) {
    if (position_negative == exponent_negative) {
        const uint64_t edge = exponent_negative ? 325 : 309;
        if (exponent >= edge || position >= edge - exponent)
            return exponent_negative ? -1 : 1;
        return 0;
    }

    if (exponent >= position) {
        const uint64_t edge = exponent_negative ? 325 : 309;
        if (exponent - position >= edge)
            return exponent_negative ? -1 : 1;
    } else {
        const uint64_t edge = position_negative ? 325 : 309;
        if (position - exponent >= edge)
            return position_negative ? -1 : 1;
    }
    return 0;
}

enum TF64TextResult { T_F64_INVALID, T_F64_VALUE, T_F64_UNVERIFIED };

/* One scanner decides complete syntax and verified numeric forms. The
 * pre-existing approximation belongs only to the legacy string caller. */
static enum TF64TextResult t_f64_text(const TWangStr *s, int allow_legacy, double *value) {
    if (!s || !s->data || s->len > 0x7fffffffffffffffULL) return T_F64_INVALID;
    int64_t i, len;
    t_trim_bounds(s->data, (int64_t)s->len, &i, &len);
    int neg = 0;
    if (i < len && (s->data[i] == '-' || s->data[i] == '+')) {
        neg = s->data[i] == '-';
        ++i;
    }
    const int64_t begin = i;
    uint64_t special = 0;
    if (t_f64_ascii_token(s->data + i, len - i, "inf", 3) ||
        t_f64_ascii_token(s->data + i, len - i, "infinity", 8)) {
        special = 0x7ff0000000000000ULL;
    } else if (t_f64_ascii_token(s->data + i, len - i, "nan", 3)) {
        special = 0x7ff8000000000000ULL;
    }
    if (special) {
        union { uint64_t bits; double value; } decoded;
        decoded.bits = special | ((uint64_t)neg << 63);
        *value = decoded.value;
        return T_F64_VALUE;
    }

    double whole = 0.0;
    int64_t first_whole = -1;
    while (i < len && s->data[i] >= '0' && s->data[i] <= '9') {
        if (first_whole < 0 && s->data[i] != '0') first_whole = i;
        if (allow_legacy) whole = whole * 10.0 + (s->data[i] - '0');
        ++i;
    }
    int saw_digit = i != begin;
    uint64_t position = first_whole < 0 ? 0 : (uint64_t)(i - first_whole - 1);
    int64_t first_fractional = -1;
    double frac = 0.0;
    double scale = 10.0;
    if (i < len && s->data[i] == '.') {
        const int64_t fractional_begin = ++i;
        while (i < len && s->data[i] >= '0' && s->data[i] <= '9') {
            if (first_whole < 0 && first_fractional < 0 && s->data[i] != '0') {
                first_fractional = i;
                position = (uint64_t)(i - fractional_begin) + 1;
            }
            if (allow_legacy) {
                frac += (s->data[i] - '0') / scale;
                scale *= 10.0;
            }
            ++i;
        }
        saw_digit |= i != fractional_begin;
    }
    if (!saw_digit) return T_F64_INVALID;

    double v;
    if (i < len) {
        if (s->data[i] != 'e' && s->data[i] != 'E') return T_F64_INVALID;
        int64_t j = i + 1;
        int exponent_negative = 0;
        if (j < len && (s->data[j] == '-' || s->data[j] == '+')) {
            exponent_negative = s->data[j] == '-';
            ++j;
        }
        const int64_t digits_begin = j;
        // s->len <= INT64_MAX, so the cap fits in uint64_t. Even the
        // largest possible opposing position leaves a magnitude of 325
        // at this cap. Keep validating every digit after saturation.
        const uint64_t cap = (uint64_t)s->len + 325;
        uint64_t exponent = 0;
        while (j < len && s->data[j] >= '0' && s->data[j] <= '9') {
            const uint64_t digit = (uint64_t)(s->data[j] - '0');
            if (exponent > (cap - digit) / 10)
                exponent = cap;
            else
                exponent = exponent * 10 + digit;
            ++j;
        }
        if (j == digits_begin || j != len) return T_F64_INVALID;

        int extreme = first_whole < 0 && first_fractional < 0 ? -1 :
            t_f64_extreme_order(position, first_whole < 0, exponent, exponent_negative);
        if (extreme != 0) {
            // Order >= 309 is above binary64's overflow midpoint.
            // Order <= -325 is below 1e-324, itself below half the
            // least subnormal. Use exact bits, including signed zero.
            union { uint64_t bits; double value; } decoded;
            decoded.bits = ((uint64_t)neg << 63) |
                (extreme > 0 ? 0x7ff0000000000000ULL : 0ULL);
            *value = decoded.value;
            return T_F64_VALUE;
        }
    }

    if (!t_f64_decimal_exact(s->data, begin, i, len, &v)) {
        if (!allow_legacy) return T_F64_UNVERIFIED;
        v = whole + frac;
    }
    *value = neg ? -v : v;
    return T_F64_VALUE;
}

double wang_str_to_f64(int64_t h) {
    const TWangStr *s = (const TWangStr *)(intptr_t)h;
    if (!s || !s->data) return 0.0;
    double value = 0.0;
    if (t_f64_text(s, 1, &value) != T_F64_VALUE) return t_f64_text_failure();
    return value;
}

/* ------------------------------------------------------------------ */
/* panic forwarder. runtime.c owns wang_fail; this bridge accepts a     */
/* WangStr handle and forwards its data/len.                           */
/* ------------------------------------------------------------------ */

extern void wang_fail(const char *ptr, int64_t len);

extern int64_t wang_task_record_panic(const char *ptr, int64_t len);

/* Only explicit Panic sites in the checked fallible closure call this bridge.
 * The ordinary wang_fail ABI and the native test harness are unchanged. */
void wang_task_panic_str(int64_t h) {
    TWangStr *s = (TWangStr *)(intptr_t)h;
    const char *ptr = s != 0 && s->data != 0 ? s->data : "";
    int64_t len = s != 0 && s->data != 0 ? (int64_t)s->len : 0;
    if (!wang_task_record_panic(ptr, len)) wang_fail(ptr, len);
}

void wang_panic_str(int64_t h) {
    TWangStr *s = (TWangStr *)(intptr_t)h;
    if (s == 0 || s->data == 0) {
        wang_fail("", 0);
        return;
    }
    wang_fail(s->data, (int64_t)s->len);
}

/* ------------------------------------------------------------------ */
/* float slot reinterpretation (IEEE-754 bits <-> int64)                */
/* ------------------------------------------------------------------ */

int64_t wang_f64_bits(double value) {
    union {
        double f;
        int64_t i;
    } u;
    u.f = value;
    return u.i;
}

#if defined(WANG_FREESTANDING)
/* runtime.c's CRT branch already exports wang_bits_f64; the freestanding
 * build does not, so this slice provides it there only. */
double wang_bits_f64(int64_t bits) {
    union {
        double f;
        int64_t i;
    } u;
    u.i = bits;
    return u.f;
}
#endif

/* Ordinary JSON conversions read an unwrapped root. Json.Order and internal
 * numeric operations keep their existing raw slot reader. */
int64_t wang_json_checked_i64(slot_t value) {
    switch (t_json_kind(value)) {
        case T_JSON_NUM:
            return wang_json_as_i64(value);
        case T_JSON_STR:
            return wang_str_to_i64(value);
        case T_JSON_FLOAT: {
            const double number = ((const TJsonFloat *)(intptr_t)value)->value;
            const uint64_t exponent = 0x7ff0000000000000ULL;
            /* The VM boxes nonfinite values as JSON null. For finite numbers
             * Rust's as i64 saturates; +2^63 is not a valid cast operand. */
            if (((uint64_t)wang_f64_bits(number) & exponent) == exponent) break;
            if (number >= 9223372036854775808.0) return 9223372036854775807LL;
            if (number < -9223372036854775808.0) return -9223372036854775807LL - 1;
            return (int64_t)number;
        }
    }
    wang_fail("json value is not a number", sizeof("json value is not a number") - 1);
    return 0;
}

double wang_json_checked_f64(slot_t value) {
    switch (t_json_kind(value)) {
        case T_JSON_NUM:
            return wang_json_as_f64(value);
        case T_JSON_FLOAT: {
            const double number = ((const TJsonFloat *)(intptr_t)value)->value;
            const uint64_t exponent = 0x7ff0000000000000ULL;
            // The VM represents a nonfinite JSON constructor input as null.
            if (((uint64_t)wang_f64_bits(number) & exponent) == exponent) break;
            return number;
        }
        case T_JSON_STR: {
            const TWangStr *text = (const TWangStr *)(intptr_t)value;
            double parsed = 0.0;
            switch (t_f64_text(text, 0, &parsed)) {
                case T_F64_VALUE:
                    return parsed;
                case T_F64_UNVERIFIED: {
                    const char message[] = "JSON float text is outside the verified native decimal range";
                    wang_fail(message, sizeof(message) - 1);
                    return 0.0;
                }
                case T_F64_INVALID:
                    t_fail_number_text(text, "` as f64", "cannot parse text as f64");
                    return 0.0;
            }
            break;
        }
    }
    wang_fail("json value is not a number", sizeof("json value is not a number") - 1);
    return 0.0;
}

/* ------------------------------------------------------------------ */
/* crypto: SHA-256 / SHA-1 / HMAC-SHA256 / base64 (self-contained)      */
/* ------------------------------------------------------------------ */

static int t_hex_nibble(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return 10 + c - 'a';
    if (c >= 'A' && c <= 'F') return 10 + c - 'A';
    return -1;
}

static int t_hex_decode(const char *src, int64_t len, unsigned char *out,
                        int64_t cap) {
    int64_t n = 0;
    for (int64_t i = 0; i + 1 < len; i += 2) {
        int hi = t_hex_nibble(src[i]);
        int lo = t_hex_nibble(src[i + 1]);
        if (hi < 0 || lo < 0) return -1;
        if (n >= cap) return -1;
        out[n++] = (unsigned char)((hi << 4) | lo);
    }
    return (int)n;
}

static void t_to_hex(const unsigned char *in, int64_t n, char *out) {
    static const char *h = "0123456789abcdef";
    for (int64_t i = 0; i < n; ++i) {
        out[2 * i] = h[(in[i] >> 4) & 0xF];
        out[2 * i + 1] = h[in[i] & 0xF];
    }
    out[2 * n] = '\0';
}

static uint32_t t_rotr(uint32_t x, int n) { return (x >> n) | (x << (32 - n)); }

static const uint32_t t_k256[64] = {
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1,
    0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
    0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
    0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
    0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
    0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
    0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2};

static void t_sha256_compress(uint32_t h[8], const unsigned char block[64]) {
    uint32_t w[64];
    for (int i = 0; i < 16; ++i) {
        w[i] = ((uint32_t)block[4 * i] << 24) |
               ((uint32_t)block[4 * i + 1] << 16) |
               ((uint32_t)block[4 * i + 2] << 8) | block[4 * i + 3];
    }
    for (int i = 16; i < 64; ++i) {
        uint32_t s0 = t_rotr(w[i - 15], 7) ^ t_rotr(w[i - 15], 18) ^ (w[i - 15] >> 3);
        uint32_t s1 = t_rotr(w[i - 2], 17) ^ t_rotr(w[i - 2], 19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16] + s0 + w[i - 7] + s1;
    }
    uint32_t a = h[0], b = h[1], c = h[2], d = h[3], e = h[4], f = h[5],
             g = h[6], hh = h[7];
    for (int i = 0; i < 64; ++i) {
        uint32_t S1 = t_rotr(e, 6) ^ t_rotr(e, 11) ^ t_rotr(e, 25);
        uint32_t ch = (e & f) ^ (~e & g);
        uint32_t t1 = hh + S1 + ch + t_k256[i] + w[i];
        uint32_t S0 = t_rotr(a, 2) ^ t_rotr(a, 13) ^ t_rotr(a, 22);
        uint32_t mj = (a & b) ^ (a & c) ^ (b & c);
        uint32_t t2 = S0 + mj;
        hh = g; g = f; f = e; e = d + t1; d = c; c = b; b = a; a = t1 + t2;
    }
    h[0] += a; h[1] += b; h[2] += c; h[3] += d; h[4] += e; h[5] += f;
    h[6] += g; h[7] += hh;
}

static void t_sha256(const unsigned char *data, int64_t len, unsigned char out[32]) {
    uint32_t h[8] = {0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                     0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19};
    uint64_t bitlen = (uint64_t)len * 8;
    int64_t processed = 0;
    unsigned char block[64];
    /* Full 64-byte blocks, no padding. */
    while (len - processed >= 64) {
        t_sha256_compress(h, data + processed);
        processed += 64;
    }
    /* Final block(s): remainder || 0x80 || zero pad || 64-bit big-endian length. */
    int64_t rem = len - processed;
    for (int64_t i = 0; i < rem; ++i) block[i] = data[processed + i];
    block[rem] = 0x80;
    /* A two-block suffix still contains message bytes beyond offset 55. */
    for (int64_t i = rem + 1; i < 64; ++i) block[i] = 0;
    if (rem >= 56) {
        t_sha256_compress(h, block);
        for (int i = 0; i < 56; ++i) block[i] = 0;
    }
    for (int i = 0; i < 8; ++i) block[56 + i] =
        (unsigned char)(bitlen >> (56 - 8 * i));
    t_sha256_compress(h, block);
    for (int i = 0; i < 8; ++i) {
        out[4 * i] = (unsigned char)(h[i] >> 24);
        out[4 * i + 1] = (unsigned char)(h[i] >> 16);
        out[4 * i + 2] = (unsigned char)(h[i] >> 8);
        out[4 * i + 3] = (unsigned char)h[i];
    }
}

static void t_sha1_compress(uint32_t h[5], const unsigned char block[64]) {
    uint32_t w[80];
    for (int i = 0; i < 16; ++i) {
        w[i] = ((uint32_t)block[4 * i] << 24) |
               ((uint32_t)block[4 * i + 1] << 16) |
               ((uint32_t)block[4 * i + 2] << 8) | block[4 * i + 3];
    }
    for (int i = 16; i < 80; ++i) {
        uint32_t v = w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16];
        w[i] = (v << 1) | (v >> 31);
    }
    uint32_t a = h[0], b = h[1], c = h[2], d = h[3], e = h[4];
    for (int i = 0; i < 80; ++i) {
        uint32_t f, k;
        if (i < 20) { f = (b & c) | (~b & d); k = 0x5A827999; }
        else if (i < 40) { f = b ^ c ^ d; k = 0x6ED9EBA1; }
        else if (i < 60) { f = (b & c) | (b & d) | (c & d); k = 0x8F1BBCDC; }
        else { f = b ^ c ^ d; k = 0xCA62C1D6; }
        uint32_t t = ((a << 5) | (a >> 27)) + f + e + k + w[i];
        e = d; d = c; c = (b << 30) | (b >> 2); b = a; a = t;
    }
    h[0] += a; h[1] += b; h[2] += c; h[3] += d; h[4] += e;
}

static void t_sha1(const unsigned char *data, int64_t len, unsigned char out[20]) {
    uint32_t h[5] = {0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0};
    uint64_t bitlen = (uint64_t)len * 8;
    int64_t processed = 0;
    unsigned char block[64];
    while (len - processed >= 64) {
        t_sha1_compress(h, data + processed);
        processed += 64;
    }
    int64_t rem = len - processed;
    for (int64_t i = 0; i < rem; ++i) block[i] = data[processed + i];
    block[rem] = 0x80;
    /* A two-block suffix still contains message bytes beyond offset 55. */
    for (int64_t i = rem + 1; i < 64; ++i) block[i] = 0;
    if (rem >= 56) {
        t_sha1_compress(h, block);
        for (int i = 0; i < 56; ++i) block[i] = 0;
    }
    for (int i = 0; i < 8; ++i) block[56 + i] =
        (unsigned char)(bitlen >> (56 - 8 * i));
    t_sha1_compress(h, block);
    out[0] = (unsigned char)(h[0] >> 24); out[1] = (unsigned char)(h[0] >> 16);
    out[2] = (unsigned char)(h[0] >> 8); out[3] = (unsigned char)h[0];
    out[4] = (unsigned char)(h[1] >> 24); out[5] = (unsigned char)(h[1] >> 16);
    out[6] = (unsigned char)(h[1] >> 8); out[7] = (unsigned char)h[1];
    out[8] = (unsigned char)(h[2] >> 24); out[9] = (unsigned char)(h[2] >> 16);
    out[10] = (unsigned char)(h[2] >> 8); out[11] = (unsigned char)h[2];
    out[12] = (unsigned char)(h[3] >> 24); out[13] = (unsigned char)(h[3] >> 16);
    out[14] = (unsigned char)(h[3] >> 8); out[15] = (unsigned char)h[3];
    out[16] = (unsigned char)(h[4] >> 24); out[17] = (unsigned char)(h[4] >> 16);
    out[18] = (unsigned char)(h[4] >> 8); out[19] = (unsigned char)h[4];
}

static uint64_t t_rotr64(uint64_t x, int n) { return (x >> n) | (x << (64 - n)); }

static const uint64_t t_k512[80] = {
    0x428a2f98d728ae22ULL, 0x7137449123ef65cdULL, 0xb5c0fbcfec4d3b2fULL, 0xe9b5dba58189dbbcULL,
    0x3956c25bf348b538ULL, 0x59f111f1b605d019ULL, 0x923f82a4af194f9bULL, 0xab1c5ed5da6d8118ULL,
    0xd807aa98a3030242ULL, 0x12835b0145706fbeULL, 0x243185be4ee4b28cULL, 0x550c7dc3d5ffb4e2ULL,
    0x72be5d74f27b896fULL, 0x80deb1fe3b1696b1ULL, 0x9bdc06a725c71235ULL, 0xc19bf174cf692694ULL,
    0xe49b69c19ef14ad2ULL, 0xefbe4786384f25e3ULL, 0x0fc19dc68b8cd5b5ULL, 0x240ca1cc77ac9c65ULL,
    0x2de92c6f592b0275ULL, 0x4a7484aa6ea6e483ULL, 0x5cb0a9dcbd41fbd4ULL, 0x76f988da831153b5ULL,
    0x983e5152ee66dfabULL, 0xa831c66d2db43210ULL, 0xb00327c898fb213fULL, 0xbf597fc7beef0ee4ULL,
    0xc6e00bf33da88fc2ULL, 0xd5a79147930aa725ULL, 0x06ca6351e003826fULL, 0x142929670a0e6e70ULL,
    0x27b70a8546d22ffcULL, 0x2e1b21385c26c926ULL, 0x4d2c6dfc5ac42aedULL, 0x53380d139d95b3dfULL,
    0x650a73548baf63deULL, 0x766a0abb3c77b2a8ULL, 0x81c2c92e47edaee6ULL, 0x92722c851482353bULL,
    0xa2bfe8a14cf10364ULL, 0xa81a664bbc423001ULL, 0xc24b8b70d0f89791ULL, 0xc76c51a30654be30ULL,
    0xd192e819d6ef5218ULL, 0xd69906245565a910ULL, 0xf40e35855771202aULL, 0x106aa07032bbd1b8ULL,
    0x19a4c116b8d2d0c8ULL, 0x1e376c085141ab53ULL, 0x2748774cdf8eeb99ULL, 0x34b0bcb5e19b48a8ULL,
    0x391c0cb3c5c95a63ULL, 0x4ed8aa4ae3418acbULL, 0x5b9cca4f7763e373ULL, 0x682e6ff3d6b2b8a3ULL,
    0x748f82ee5defb2fcULL, 0x78a5636f43172f60ULL, 0x84c87814a1f0ab72ULL, 0x8cc702081a6439ecULL,
    0x90befffa23631e28ULL, 0xa4506cebde82bde9ULL, 0xbef9a3f7b2c67915ULL, 0xc67178f2e372532bULL,
    0xca273eceea26619cULL, 0xd186b8c721c0c207ULL, 0xeada7dd6cde0eb1eULL, 0xf57d4f7fee6ed178ULL,
    0x06f067aa72176fbaULL, 0x0a637dc5a2c898a6ULL, 0x113f9804bef90daeULL, 0x1b710b35131c471bULL,
    0x28db77f523047d84ULL, 0x32caab7b40c72493ULL, 0x3c9ebe0a15c9bebcULL, 0x431d67c49c100d4cULL,
    0x4cc5d4becb3e42b6ULL, 0x597f299cfc657e2aULL, 0x5fcb6fab3ad6faecULL, 0x6c44198c4a475817ULL,
};

static void t_sha512_compress(uint64_t h[8], const unsigned char block[128]) {
    uint64_t w[80];
    for (int i = 0; i < 16; ++i) {
        w[i] = ((uint64_t)block[8 * i] << 56) | ((uint64_t)block[8 * i + 1] << 48) |
               ((uint64_t)block[8 * i + 2] << 40) | ((uint64_t)block[8 * i + 3] << 32) |
               ((uint64_t)block[8 * i + 4] << 24) | ((uint64_t)block[8 * i + 5] << 16) |
               ((uint64_t)block[8 * i + 6] << 8) | (uint64_t)block[8 * i + 7];
    }
    for (int i = 16; i < 80; ++i) {
        uint64_t s0 = t_rotr64(w[i - 15], 1) ^ t_rotr64(w[i - 15], 8) ^ (w[i - 15] >> 7);
        uint64_t s1 = t_rotr64(w[i - 2], 19) ^ t_rotr64(w[i - 2], 61) ^ (w[i - 2] >> 6);
        w[i] = w[i - 16] + s0 + w[i - 7] + s1;
    }
    uint64_t a = h[0], b = h[1], c = h[2], d = h[3], e = h[4], f = h[5],
             g = h[6], hh = h[7];
    for (int i = 0; i < 80; ++i) {
        uint64_t S1 = t_rotr64(e, 14) ^ t_rotr64(e, 18) ^ t_rotr64(e, 41);
        uint64_t ch = (e & f) ^ (~e & g);
        uint64_t t1 = hh + S1 + ch + t_k512[i] + w[i];
        uint64_t S0 = t_rotr64(a, 28) ^ t_rotr64(a, 34) ^ t_rotr64(a, 39);
        uint64_t mj = (a & b) ^ (a & c) ^ (b & c);
        uint64_t t2 = S0 + mj;
        hh = g; g = f; f = e; e = d + t1; d = c; c = b; b = a; a = t1 + t2;
    }
    h[0] += a; h[1] += b; h[2] += c; h[3] += d; h[4] += e; h[5] += f;
    h[6] += g; h[7] += hh;
}

static void t_sha512(const unsigned char *data, int64_t len, unsigned char out[64]) {
    uint64_t h[8] = {0x6a09e667f3bcc908ULL, 0xbb67ae8584caa73bULL,
                     0x3c6ef372fe94f82bULL, 0xa54ff53a5f1d36f1ULL,
                     0x510e527fade682d1ULL, 0x9b05688c2b3e6c1fULL,
                     0x1f83d9abfb41bd6bULL, 0x5be0cd19137e2179ULL};
    uint64_t bitlen = (uint64_t)len * 8;
    int64_t processed = 0;
    unsigned char block[128];
    while (len - processed >= 128) {
        t_sha512_compress(h, data + processed);
        processed += 128;
    }
    int64_t rem = len - processed;
    for (int64_t i = 0; i < rem; ++i) block[i] = data[processed + i];
    block[rem] = 0x80;
    for (int64_t i = rem + 1; i < 128; ++i) block[i] = 0;
    if (rem >= 112) {
        t_sha512_compress(h, block);
        for (int i = 0; i < 112; ++i) block[i] = 0;
    }
    for (int i = 0; i < 8; ++i) block[112 + i] = 0;
    for (int i = 0; i < 8; ++i) block[120 + i] =
        (unsigned char)(bitlen >> (56 - 8 * i));
    t_sha512_compress(h, block);
    for (int i = 0; i < 8; ++i) {
        for (int j = 0; j < 8; ++j) {
            out[8 * i + j] = (unsigned char)(h[i] >> (56 - 8 * j));
        }
    }
}

static void t_hmac_sha256(const unsigned char *key, int64_t klen,
                          const unsigned char *msg, int64_t mlen,
                          unsigned char out[32]) {
    unsigned char k[64], ipad[64], opad[64];
    int64_t i;
    for (i = 0; i < 64; ++i) k[i] = 0;
    if (klen > 64) {
        unsigned char kh[32];
        t_sha256(key, klen, kh);
        for (i = 0; i < 32; ++i) k[i] = kh[i];
    } else {
        for (i = 0; i < klen; ++i) k[i] = key[i];
    }
    for (i = 0; i < 64; ++i) {
        ipad[i] = k[i] ^ 0x36;
        opad[i] = k[i] ^ 0x5C;
    }
    unsigned char inner[1024];
    for (i = 0; i < 64; ++i) inner[i] = ipad[i];
    int64_t inner_len = 64;
    for (i = 0; i < mlen && inner_len < (int64_t)sizeof(inner); ++i)
        inner[inner_len++] = msg[i];
    unsigned char ih[32];
    t_sha256(inner, inner_len, ih);
    unsigned char outer[96];
    for (i = 0; i < 64; ++i) outer[i] = opad[i];
    for (i = 0; i < 32; ++i) outer[64 + i] = ih[i];
    t_sha256(outer, 96, out);
}

static TWangStr *t_hex_str(const unsigned char *digest, int64_t n) {
    char *buf = (char *)t_alloc((t_u64)n * 2 + 1u);
    t_to_hex(digest, n, buf);
    TWangStr *s = (TWangStr *)t_alloc(sizeof(TWangStr));
    s->data = buf;
    s->len = (t_u64)(n * 2);
    s->cap = (t_u64)(n * 2);
    s->owner = 0;
    s->owner_len = 0;
    return s;
}

int64_t wang_sha256_hex(int64_t h) {
    TWangStr *s = (TWangStr *)(intptr_t)h;
    if (s == 0) return (int64_t)(intptr_t)t_hex_str((const unsigned char *)"", 0);
    unsigned char d[32];
    t_sha256((const unsigned char *)s->data, (int64_t)s->len, d);
    return (int64_t)(intptr_t)t_hex_str(d, 32);
}

int64_t wang_sha1_hex(int64_t h) {
    TWangStr *s = (TWangStr *)(intptr_t)h;
    if (s == 0) return (int64_t)(intptr_t)t_hex_str((const unsigned char *)"", 0);
    unsigned char d[20];
    t_sha1((const unsigned char *)s->data, (int64_t)s->len, d);
    return (int64_t)(intptr_t)t_hex_str(d, 20);
}

int64_t wang_sha512_hex(int64_t h) {
    TWangStr *s = (TWangStr *)(intptr_t)h;
    if (s == 0) return (int64_t)(intptr_t)t_hex_str((const unsigned char *)"", 0);
    unsigned char d[64];
    t_sha512((const unsigned char *)s->data, (int64_t)s->len, d);
    return (int64_t)(intptr_t)t_hex_str(d, 64);
}

int64_t wang_sha256_hex_bytes(int64_t h) {
    TWangStr *s = (TWangStr *)(intptr_t)h;
    int64_t cap = (s != 0) ? (int64_t)s->len / 2 + 1 : 1;
    unsigned char *bytes = (unsigned char *)t_alloc((t_u64)cap);
    if (bytes == 0) return (int64_t)(intptr_t)t_hex_str((const unsigned char *)"", 0);
    int64_t n = 0;
    if (s != 0) n = t_hex_decode(s->data, (int64_t)s->len, bytes, cap);
    if (n < 0) n = 0;
    unsigned char d[32];
    t_sha256(bytes, n, d);
    t_free(bytes);
    return (int64_t)(intptr_t)t_hex_str(d, 32);
}

int64_t wang_sha1_hex_bytes(int64_t h) {
    TWangStr *s = (TWangStr *)(intptr_t)h;
    int64_t cap = (s != 0) ? (int64_t)s->len / 2 + 1 : 1;
    unsigned char *bytes = (unsigned char *)t_alloc((t_u64)cap);
    if (bytes == 0) return (int64_t)(intptr_t)t_hex_str((const unsigned char *)"", 0);
    int64_t n = 0;
    if (s != 0) n = t_hex_decode(s->data, (int64_t)s->len, bytes, cap);
    if (n < 0) n = 0;
    unsigned char d[20];
    t_sha1(bytes, n, d);
    t_free(bytes);
    return (int64_t)(intptr_t)t_hex_str(d, 20);
}

int64_t wang_hmac_sha256_hex(int64_t key_h, int64_t msg_h) {
    TWangStr *k = (TWangStr *)(intptr_t)key_h;
    TWangStr *m = (TWangStr *)(intptr_t)msg_h;
    const unsigned char *kd = k ? (const unsigned char *)k->data : (const unsigned char *)"";
    const unsigned char *md = m ? (const unsigned char *)m->data : (const unsigned char *)"";
    int64_t kl = k ? (int64_t)k->len : 0;
    int64_t ml = m ? (int64_t)m->len : 0;
    unsigned char d[32];
    t_hmac_sha256(kd, kl, md, ml, d);
    return (int64_t)(intptr_t)t_hex_str(d, 32);
}

int64_t wang_pbkdf2_sha256_hex(int64_t pw_h, int64_t salt_h, int64_t iterations) {
    TWangStr *pw = (TWangStr *)(intptr_t)pw_h;
    TWangStr *salt = (TWangStr *)(intptr_t)salt_h;
    const unsigned char *pd = pw ? (const unsigned char *)pw->data : (const unsigned char *)"";
    const unsigned char *sd = salt ? (const unsigned char *)salt->data : (const unsigned char *)"";
    int64_t pl = pw ? (int64_t)pw->len : 0;
    int64_t sl = salt ? (int64_t)salt->len : 0;
    if (iterations < 1) {
        iterations = 1;
    }
    int64_t bs_len = sl + 4;
    unsigned char *bs = (unsigned char *)t_alloc((t_u64)bs_len);
#if defined(WANG_FREESTANDING)
    t_copy(bs, sd, (t_u64)sl);
#else
    memcpy(bs, sd, (size_t)sl);
#endif
    bs[sl] = 0;
    bs[sl + 1] = 0;
    bs[sl + 2] = 0;
    bs[sl + 3] = 1; /* block index 1, big-endian */
    unsigned char u[32];
    unsigned char out[32];
    t_hmac_sha256(pd, pl, bs, bs_len, u);
    for (int i = 0; i < 32; ++i) {
        out[i] = u[i];
    }
    for (int64_t it = 1; it < iterations; ++it) {
        t_hmac_sha256(pd, pl, u, 32, u);
        for (int i = 0; i < 32; ++i) {
            out[i] ^= u[i];
        }
    }
    return (int64_t)(intptr_t)t_hex_str(out, 32);
}

/* Hex-in / hex-out HMAC and PBKDF2, matching the interpreter's
 * `crypto.hmac_sha256_hex` / `crypto.pbkdf2_sha256_hex`: the arguments are hex
 * text and are decoded to raw bytes before hashing. The non-`_hex` variants
 * above hash the UTF-8 bytes directly. Feeding hex text to the raw-bytes
 * routine produced a wrong-but-plausible MAC, which is silent corruption for
 * wire protocols (Postgres SCRAM). */
static int64_t t_hex_into(const TWangStr *s, unsigned char **out) {
    int64_t n = s == 0 ? 0 : (int64_t)s->len;
    int64_t bytes = n / 2;
    unsigned char *buf = (unsigned char *)t_alloc((t_u64)(bytes + 1));
    int64_t got = 0;
    if (s != 0 && bytes > 0) {
        got = t_hex_decode(s->data, n, buf, bytes);
        if (got < 0) {
            got = 0;
        }
    }
    *out = buf;
    return got;
}

int64_t wang_hmac_sha256_hex_bytes(int64_t key_h, int64_t msg_h) {
    unsigned char *kd = 0;
    unsigned char *md = 0;
    int64_t kl = t_hex_into((const TWangStr *)(intptr_t)key_h, &kd);
    int64_t ml = t_hex_into((const TWangStr *)(intptr_t)msg_h, &md);
    unsigned char d[32];
    t_hmac_sha256(kd, kl, md, ml, d);
    return (int64_t)(intptr_t)t_hex_str(d, 32);
}

int64_t wang_pbkdf2_sha256_hex_bytes(int64_t pw_h, int64_t salt_h, int64_t iterations) {
    unsigned char *pd = 0;
    unsigned char *sd = 0;
    int64_t pl = t_hex_into((const TWangStr *)(intptr_t)pw_h, &pd);
    int64_t sl = t_hex_into((const TWangStr *)(intptr_t)salt_h, &sd);
    if (iterations < 1) {
        iterations = 1;
    }
    int64_t bs_len = sl + 4;
    unsigned char *bs = (unsigned char *)t_alloc((t_u64)(bs_len + 1));
#if defined(WANG_FREESTANDING)
    t_copy(bs, sd, (t_u64)sl);
#else
    memcpy(bs, sd, (size_t)sl);
#endif
    bs[sl] = 0;
    bs[sl + 1] = 0;
    bs[sl + 2] = 0;
    bs[sl + 3] = 1;
    unsigned char u[32];
    unsigned char out[32];
    t_hmac_sha256(pd, pl, bs, bs_len, u);
    for (int i = 0; i < 32; ++i) {
        out[i] = u[i];
    }
    for (int64_t it = 1; it < iterations; ++it) {
        t_hmac_sha256(pd, pl, u, 32, u);
        for (int i = 0; i < 32; ++i) {
            out[i] ^= u[i];
        }
    }
    return (int64_t)(intptr_t)t_hex_str(out, 32);
}

#if defined(_WIN32)
/* Minimal sys bindings. CreateDirectoryA from kernel32. */
extern int CreateDirectoryA(const char *path, void *sec);
static slot_t t_win_process_args(void);
static TWangStr *t_win_process_cwd(void);
static const char t_args_error[] = "cannot decode process arguments";

int64_t wang_fs_mkdir(int64_t h) {
    TWangStr *s = (TWangStr *)(intptr_t)h;
    if (s == 0 || s->data == 0) {
        return -1;
    }
    int ok = CreateDirectoryA(s->data, 0);
    return ok != 0 ? 1 : 0;
}
#else
/* argc and argv have process lifetime. Expose a fresh, independently
 * mutable list on every call, not a pointer to a cached Wang container. */
static int t_argc;
static char **t_argv;
void wang_capture_args(int argc, char **argv) {
    t_argc = argc;
    t_argv = argv;
}
#endif

/* Every read returns an independent list, without the image name.
 * The bare Os.Args cannot return an error envelope. Sys.OsArgs uses
 * the same collector below but reports a decoding failure as IoError. */
int64_t wang_os_args(void) {
#if defined(_WIN32)
    slot_t list = t_win_process_args();
    if (!list) wang_fail(t_args_error, sizeof(t_args_error) - 1);
#else
    slot_t list = (slot_t)(intptr_t)wang_list_new();
    for (int i = 1; i < t_argc; ++i) {
        wang_list_push(list, (intptr_t)t_wstr_new(t_argv[i], strlen(t_argv[i])));
    }
#endif
    return (int64_t)list;
}

static const char *t_b64 =
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

int64_t wang_b64_encode(int64_t h) {
    TWangStr *s = (TWangStr *)(intptr_t)h;
    int64_t n = s == 0 ? 0 : (int64_t)s->len;
    const unsigned char *in = s ? (const unsigned char *)s->data : (const unsigned char *)"";
    int64_t out_len = ((n + 2) / 3) * 4;
    char *buf = (char *)t_alloc((t_u64)out_len + 1u);
    int64_t o = 0, i = 0;
    while (i + 3 <= n) {
        uint32_t v = ((uint32_t)in[i] << 16) | ((uint32_t)in[i + 1] << 8) | in[i + 2];
        buf[o++] = t_b64[(v >> 18) & 0x3F];
        buf[o++] = t_b64[(v >> 12) & 0x3F];
        buf[o++] = t_b64[(v >> 6) & 0x3F];
        buf[o++] = t_b64[v & 0x3F];
        i += 3;
    }
    int64_t rem = n - i;
    if (rem == 1) {
        uint32_t v = (uint32_t)in[i] << 16;
        buf[o++] = t_b64[(v >> 18) & 0x3F];
        buf[o++] = t_b64[(v >> 12) & 0x3F];
        buf[o++] = '='; buf[o++] = '=';
    } else if (rem == 2) {
        uint32_t v = ((uint32_t)in[i] << 16) | ((uint32_t)in[i + 1] << 8);
        buf[o++] = t_b64[(v >> 18) & 0x3F];
        buf[o++] = t_b64[(v >> 12) & 0x3F];
        buf[o++] = t_b64[(v >> 6) & 0x3F];
        buf[o++] = '=';
    }
    buf[o] = '\0';
    TWangStr *out = (TWangStr *)t_alloc(sizeof(TWangStr));
    out->data = buf;
    out->len = (t_u64)o;
    out->cap = (t_u64)o;
    out->owner = 0;
    out->owner_len = 0;
    return (int64_t)(intptr_t)out;
}

static int t_b64_val(char c) {
    if (c >= 'A' && c <= 'Z') return c - 'A';
    if (c >= 'a' && c <= 'z') return c - 'a' + 26;
    if (c >= '0' && c <= '9') return c - '0' + 52;
    if (c == '+') return 62;
    if (c == '/') return 63;
    return -1;
}

/* STANDARD base64, including canonical padding and zero trailing bits.
 * Keep this binary-safe for compressed payloads; the caller owns the result. */
static TWangStr *t_decode_base64(const TWangStr *s) {
    t_u64 n = s ? s->len : 0;
    if (n % 4 != 0) return 0;
    if (!n) return t_wstr_new("", 0);
    const char *in = s->data;
    int pad = in[n - 1] == '=' ? (in[n - 2] == '=' ? 2 : 1) : 0;
    t_u64 end = n - pad;
    if ((pad == 1 && (t_b64_val(in[end - 1]) & 3)) ||
        (pad == 2 && (t_b64_val(in[end - 1]) & 15))) return 0;
    TWangStr *out = t_wstr_new(0, (int64_t)(n / 4 * 3 - pad));
    if (!out) return 0;
    uint32_t acc = 0;
    int bits = 0;
    t_u64 o = 0;
    for (t_u64 i = 0; i < end; ++i) {
        int v = t_b64_val(in[i]);
        if (v < 0) {
            t_free(out->data);
            t_free(out);
            return 0;
        }
        acc = (acc << 6) | (uint32_t)v;
        bits += 6;
        if (bits >= 8) {
            bits -= 8;
            out->data[o++] = (char)(acc >> bits);
        }
    }
    return out;
}

static int bytes_valid_utf8(const unsigned char *s, t_u64 n);
static slot_t t_utf8_lossy(TStrBuf data);

static void t_drop_owned_string(TWangStr *s) {
    t_free(s->data);
    t_free(s);
}

/* Take ownership only at a text exit. Valid input is already in the right
 * layout; malformed prefixes use the same grouping as from_utf8_lossy. */
static TWangStr *t_decoded_text(TWangStr *raw) {
    if (bytes_valid_utf8((const unsigned char *)raw->data, raw->len)) return raw;
    TStrBuf bytes = {raw->data, (int64_t)raw->len, (int64_t)raw->cap};
    slot_t text = t_utf8_lossy(bytes);
    t_drop_owned_string(raw);
    return (TWangStr *)(intptr_t)text;
}

int64_t wang_b64_decode(int64_t h) {
    TWangStr *out = t_decode_base64((TWangStr *)(intptr_t)h);
    if (!out) {
        const char msg[] = "crypto.base64_decode: invalid Base64";
        wang_fail(msg, sizeof(msg) - 1);
        return 0;
    }
    return (int64_t)(intptr_t)t_decoded_text(out);
}

#if defined(WANG_FREESTANDING)
/* ------------------------------------------------------------------ */
/* freestanding IEEE-754 math: no libm, no CRT                        */
/* ------------------------------------------------------------------ */

static double t_bits_d(uint64_t b) {
    union { double f; uint64_t u; } u;
    u.u = b;
    return u.f;
}

static uint64_t t_d_bits(double v) {
    union { double f; uint64_t u; } u;
    u.f = v;
    return u.u;
}

static int t_nan_d(double v) { return v != v; }

static int t_inf_d(double v) {
    return (t_d_bits(v) & 0x7FFFFFFFFFFFFFFFULL) == 0x7FF0000000000000ULL;
}

static int t_finite_d(double v) {
    return (t_d_bits(v) & 0x7FF0000000000000ULL) != 0x7FF0000000000000ULL;
}

static double t_pos_inf_d(void) { return t_bits_d(0x7FF0000000000000ULL); }
static double t_neg_inf_d(void) { return t_bits_d(0xFFF0000000000000ULL); }
static double t_nan_val(void) { return t_bits_d(0x7FF8000000000000ULL); }

/* v = m * 2^e with m in [1, 2); v must be finite and non-zero. */
static void t_split_d(double v, double *pm, int *pe) {
    uint64_t b = t_d_bits(v);
    int biased = (int)((b >> 52) & 0x7FF);
    int base = 0;
    if (biased == 0) {
        v *= 4503599627370496.0; /* 2^52, exact: normalises a subnormal */
        base = -52;
        b = t_d_bits(v);
        biased = (int)((b >> 52) & 0x7FF);
    }
    *pm = t_bits_d((b & 0x800FFFFFFFFFFFFFULL) | 0x3FF0000000000000ULL);
    *pe = biased - 1023 + base;
}

#define T_LN2 0.69314718055994530941723212145818

/* ln2 with the low 32 significand bits cleared, so n * hi is exact for
 * every |n| <= 1075 (21 significant bits + 11). */
static double t_ln2_hi(void) { return t_bits_d(0x3FE62E4200000000ULL); }

/* The rest of ln2. Using `T_LN2 - hi` instead drops ln2's own rounding error
 * (2.3e-17 per unit of exponent, i.e. up to 0.25 ulp once |e| approaches
 * 1075), which is exactly the 1-ULP drift seen against the interpreter. */
static const double t_ln2_lo = 4.7493250390316726e-07;

/* ln(m) + e*ln2 with a single final rounding: e*hi is exact and Fast2Sum
 * recovers the rounding of ln(m) + e*hi instead of discarding it. */
static double t_ln_scale(double ln_m, int e) {
    double n = (double)e;
    double x = ln_m;
    double y = n * t_ln2_hi();
    double ax = x < 0.0 ? -x : x;
    double ay = y < 0.0 ? -y : y;
    double big = ax >= ay ? x : y;
    double small = ax >= ay ? y : x;
    double s = big + small;
    double err = (big - (s - small)) + (small - (s - big));
    return s + (err + n * t_ln2_lo);
}

/* natural log; matches C log() / Rust f64::ln() on every special value */
static double t_ln(double x) {
    double m, y, y2, sum, term;
    int e, k;
    if (t_nan_d(x)) return x;
    if (x < 0.0) return t_nan_val();
    if (x == 0.0) return t_neg_inf_d();
    if (t_inf_d(x)) return t_pos_inf_d();
    t_split_d(x, &m, &e);
    /* ln(m) = 2 * atanh((m-1)/(m+1)); |y| <= 1/3 so the series is fast. */
    y = (m - 1.0) / (m + 1.0);
    y2 = y * y;
    sum = y;
    term = y;
    for (k = 3; k <= 63; k += 2) {
        double t;
        term *= y2;
        t = term / (double)k;
        sum += t;
        if (t == 0.0) break;
        if ((t < 0.0 ? -t : t) < 1e-20 * (sum < 0.0 ? -sum : sum)) break;
    }
    return t_ln_scale(2.0 * sum, e);
}

/* scale m by 2^n, including the denormal tail */
static double t_ldexp(double m, int n) {
    uint64_t b;
    long long e;
    uint64_t M;
    if (m == 0.0) return m;
    b = t_d_bits(m);
    e = (long long)((b >> 52) & 0x7FF);
    if (e == 0) {
        /* subnormal input: normalise first, then pay the 2^52 back */
        m *= 4503599627370496.0;
        n -= 52;
        b = t_d_bits(m);
        e = (long long)((b >> 52) & 0x7FF);
        if (e == 0) return 0.0;
    }
    e += n;
    if (e >= 2047) return t_pos_inf_d();
    M = (b & 0xFFFFFFFFFFFFFULL) | (1ULL << 52);
    if (e >= 1) {
        /* normal result: only the exponent field moves, so this is exact */
        return t_bits_d((b & 0x8000000000000000ULL) | ((uint64_t)e << 52) |
                        (M & 0xFFFFFFFFFFFFFULL));
    }
    /* e <= 0: the result is subnormal. value = M * 2^(e-1075) has to be
     * re-expressed as m * 2^-1074, i.e. right-shifted by (1 - e) with
     * round-half-up, because the low bits no longer fit. */
    {
        int shift = (int)(1 - e);
        uint64_t m2;
        if (shift >= 64) return 0.0;
        m2 = M >> shift;
        if (((M >> (shift - 1)) & 1u) != 0) m2 += 1;
        if (m2 >= (1ULL << 52)) {
            /* rounding carried into the smallest normal */
            return t_bits_d((b & 0x8000000000000000ULL) | (1ULL << 52));
        }
        return t_bits_d((b & 0x8000000000000000ULL) | m2);
    }
}

/* exp(z) with range reduction z = n*ln2 + r and a Taylor series in r */
static double t_exp(double z) {
    double hi, lo, r, sum, term;
    long long n;
    int i;
    if (t_nan_d(z)) return z;
    if (z > 709.782712893385) return t_pos_inf_d();
    if (z < -745.1332191019411) return 0.0;
    if (t_inf_d(z)) return z > 0.0 ? t_pos_inf_d() : 0.0;
    n = (long long)(z / T_LN2 >= 0.0 ? z / T_LN2 + 0.5 : z / T_LN2 - 0.5);
    hi = t_ln2_hi();
    lo = t_ln2_lo;
    r = (z - (double)n * hi) - (double)n * lo;
    sum = 1.0;
    term = 1.0;
    for (i = 1; i <= 24; ++i) {
        term *= r / (double)i;
        sum += term;
        if (term == 0.0) break;
    }
    return t_ldexp(sum, (int)n);
}

/* a^b for a >= 0, b finite and non-zero */
static double t_pow_pos(double a, double b) {
    if (a == 1.0) return 1.0;
    if (a == 0.0) return b > 0.0 ? 0.0 : t_pos_inf_d();
    if (t_inf_d(b)) return ((a > 1.0) == (b > 0.0)) ? t_pos_inf_d() : 0.0;
    if (t_inf_d(a)) return b > 0.0 ? t_pos_inf_d() : 0.0;
    if (t_finite_d(a) && b >= -1023.0 && b <= 1023.0 && b == (double)(int64_t)b) {
        int64_t n = (int64_t)b;
        double r = 1.0;
        double base = a;
        uint64_t un = (uint64_t)(n < 0 ? -n : n);
        while (un != 0) {
            if ((un & 1u) != 0) r *= base;
            un >>= 1;
            if (un != 0) base *= base;
        }
        /* Reciprocal of an overflowed positive power is not necessarily
         * zero: the final magnitude can still be a nonzero subnormal.
         * Leave that infinity for the existing exp/log scaled path. */
        if (n < 0 && t_finite_d(r)) r = 1.0 / r;
        if (t_finite_d(r)) return r;
    }
    return t_exp(b * t_ln(a));
}

static int t_is_int(double b) {
    if (t_nan_d(b) || t_inf_d(b)) return 0;
    if (b >= -9007199254740992.0 && b <= 9007199254740992.0) {
        return b == (double)(int64_t)b;
    }
    return 1; /* every finite double with |b| > 2^53 is a whole number */
}

static int t_is_odd_int(double b) {
    if (!t_is_int(b)) return 0;
    if (b < 0.0) b = -b;
    if (b > 9007199254740992.0) return 0; /* >= 2^53: always even */
    return ((int64_t)b & 1) != 0;
}

/* pow(a, b) with IEEE-754 / C99 edge cases, so it agrees with the
 * interpreter's f64::powf on every special value. */
static double t_pow(double a, double b) {
    if (b == 0.0) return 1.0; /* pow(x, +-0) is 1 even for x = NaN */
    if (a == 1.0) return 1.0; /* pow(1, y) is 1 even for y = NaN */
    if (t_nan_d(a) || t_nan_d(b)) return t_nan_val();
    if (a == 0.0) {
        /* signed-zero base: the sign only survives an odd integer power */
        int odd = t_is_odd_int(b);
        int aneg = (t_d_bits(a) >> 63) != 0;
        if (b > 0.0) return (aneg && odd) ? -0.0 : 0.0;
        return (aneg && odd) ? t_neg_inf_d() : t_pos_inf_d();
    }
    if (a < 0.0) {
        double r;
        if (t_inf_d(b)) return a == -1.0 ? 1.0 : t_nan_val();
        if (!t_is_int(b)) return t_nan_val();
        r = t_pow_pos(-a, b);
        return t_is_odd_int(b) ? -r : r;
    }
    return t_pow_pos(a, b);
}
#endif

double wang_math_pow(double a, double b) {
#if defined(WANG_FREESTANDING)
    return t_pow(a, b);
#else
    extern double pow(double, double);
    return pow(a, b);
#endif
}

double wang_math_log(double a) {
#if defined(WANG_FREESTANDING)
#if defined(_WIN64) && defined(_M_X64)
    /* Use the x64 PE linker's existing msvcrt log import for the positive
     * finite domain; the freestanding reduction loses precision near 1. */
    if (t_finite_d(a) && a > 0.0) {
        extern double log(double);
        return log(a);
    }
#endif
    return t_ln(a);
#else
    extern double log(double);
    return log(a);
#endif
}

/* Freestanding: the self-written PE linker records these as msvcrt.dll
 * imports (see linker/coff.rs dll_for); non-free links the host libm/CRT. */
double wang_math_sqrt(double a) {
    extern double sqrt(double);
    return sqrt(a);
}
double wang_math_sin(double a) {
    extern double sin(double);
    return sin(a);
}
double wang_math_cos(double a) {
    extern double cos(double);
    return cos(a);
}
double wang_math_tan(double a) {
    extern double tan(double);
    return tan(a);
}
double wang_math_floor(double a) {
    extern double floor(double);
    return floor(a);
}
double wang_math_ceil(double a) {
    extern double ceil(double);
    return ceil(a);
}
double wang_math_exp(double a) {
    extern double exp(double);
    return exp(a);
}
double wang_math_abs(double a) {
    extern double fabs(double);
    return fabs(a);
}
double wang_math_atan2(double y, double x) {
    extern double atan2(double, double);
    return atan2(y, x);
}
#if defined(_WIN64) && defined(WANG_FREESTANDING)
/* Scalar extrema ignore a single NaN. Equal zeros need an explicit sign
 * choice; plain comparison would return whichever operand came last. */
static double t_numeric_extreme(double a, double b, int maximum) {
    if (t_nan_d(a)) return b;
    if (t_nan_d(b)) return a;
    if (a == 0.0 && b == 0.0) {
        uint64_t x = t_d_bits(a), y = t_d_bits(b);
        return t_bits_d(maximum ? (x & y) : (x | y));
    }
    return (maximum ? a > b : a < b) ? a : b;
}
double wang_math_min(double a, double b) { return t_numeric_extreme(a, b, 0); }
double wang_math_max(double a, double b) { return t_numeric_extreme(a, b, 1); }
#else
double wang_math_min(double a, double b) { return a < b ? a : b; }
double wang_math_max(double a, double b) { return a > b ? a : b; }
#endif

/* Exact binary64 truncation remainder. The significands start as 53-bit
 * integers. After one subtraction the partial remainder is below the
 * divisor significand; doubling it needs at most 54 bits. This avoids
 * a floating quotient rounding to the wrong integer or infinity. */
static uint64_t t_frem_normalize(uint64_t magnitude, int *exponent) {
    const uint64_t hidden = 1ULL << 52;
    uint64_t significand = magnitude & (hidden - 1);
    int stored = (int)(magnitude >> 52);
    if (stored != 0) {
        *exponent = stored - 1023;
        return significand | hidden;
    }
    *exponent = -1022;
    while (significand < hidden) {
        significand <<= 1;
        --*exponent;
    }
    return significand;
}

double wang_numeric_float_rem(double dividend, double divisor) {
    const uint64_t sign_bit = 1ULL << 63;
    const uint64_t hidden = 1ULL << 52;
    const uint64_t infinity = 0x7ff0000000000000ULL;
    union { double value; uint64_t bits; } left, right, out;
    left.value = dividend;
    right.value = divisor;
    uint64_t sign = left.bits & sign_bit;
    uint64_t a = left.bits & ~sign_bit;
    uint64_t b = right.bits & ~sign_bit;
    if (b == 0 || a >= infinity || b > infinity) {
        /* Match the VM's canonical positive quiet NaN. */
        out.bits = 0x7ff8000000000000ULL;
        return out.value;
    }
    if (a < b) return dividend; /* Includes a finite value modulo infinity. */
    if (a == b) {
        out.bits = sign;
        return out.value;
    }
    int ae, be;
    uint64_t am = t_frem_normalize(a, &ae);
    uint64_t bm = t_frem_normalize(b, &be);
    while (ae > be) {
        if (am >= bm) am -= bm;
        if (am == 0) {
            out.bits = sign;
            return out.value;
        }
        am <<= 1;
        --ae;
    }
    if (am >= bm) am -= bm;
    if (am == 0) {
        out.bits = sign;
        return out.value;
    }

    /* The inputs, and thus their exact integer-multiple difference, are
     * multiples of the smallest subnormal. No rounding step is needed. */
    while (am < hidden) {
        am <<= 1;
        --be;
    }
    if (be >= -1022) {
        out.bits = sign | ((uint64_t)(be + 1023) << 52) | (am & (hidden - 1));
    } else {
        out.bits = sign | (am >> (-1022 - be));
    }
    return out.value;
}

/* Round the original binary64 fraction, not the rounded sum a +/- 0.5.
 * Halfway cases round to even (IEEE 754 roundTiesToEven), matching the VM's f64::round_ties_even. */
double wang_math_round(double a) {
    const double integral_limit = 4503599627370496.0; /* 2^52 */
    /* This also passes through NaN, infinities and both signed zeros. */
    if (!(a > -integral_limit && a < integral_limit) || a == 0.0) return a;

    double whole = (double)(int64_t)a; /* finite, in range, and exact */
    double fraction = a - whole;      /* exact difference from the truncated part */
    if (fraction == 0.5) {
        return (((int64_t)whole & 1) == 0) ? whole : whole + 1.0;
    }
    if (fraction == -0.5) {
        if (((int64_t)whole & 1) != 0) return whole - 1.0;
        return whole == 0.0 && a < 0.0 ? -0.0 : whole;
    }
    if (fraction > 0.5) return whole + 1.0;
    if (fraction < -0.5) return whole - 1.0;
    return whole == 0.0 && a < 0.0 ? -0.0 : whole;
}

/* Shared Random.Int / Random.Float / Math.Random stream: xorshift64 with
 * shifts 13, 7, 17, matching the interpreter's explicit seed contract. The
 * native process seeds once from the wall clock on the first draw. A small
 * spin lock keeps concurrent AOT workers from repeating or tearing draws. */
#if defined(_WIN32)
extern int64_t _InterlockedCompareExchange64(volatile int64_t *, int64_t, int64_t);
extern int64_t _InterlockedExchange64(volatile int64_t *, int64_t);
#pragma intrinsic(_InterlockedCompareExchange64)
#pragma intrinsic(_InterlockedExchange64)
#endif

static volatile int64_t t_random_lock = 0;
static uint64_t t_random_state = 0;

static void t_random_enter(void) {
#if defined(_WIN32)
    while (_InterlockedCompareExchange64(&t_random_lock, 1, 0) != 0) {}
#else
    while (__sync_lock_test_and_set(&t_random_lock, 1) != 0) {}
#endif
}

static void t_random_leave(void) {
#if defined(_WIN32)
    _InterlockedExchange64(&t_random_lock, 0);
#else
    __sync_lock_release(&t_random_lock);
#endif
}

static uint64_t t_random_seed_clock(void) {
#if defined(_WIN32)
    unsigned long long ft[2] = {0, 0};
    extern void GetSystemTimeAsFileTime(void *ft);
    GetSystemTimeAsFileTime(ft);
    return (uint64_t)ft[0];
#elif defined(WANG_FREESTANDING)
    return 0x9e3779b97f4a7c15ULL;
#else
    struct timespec ts;
    ts.tv_sec = 0;
    ts.tv_nsec = 0;
    clock_gettime(CLOCK_REALTIME, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
#endif
}

static uint64_t t_random_draw(void) {
    t_random_enter();
    if (t_random_state == 0) {
        t_random_state = (t_random_seed_clock() ^ 0x9e3779b97f4a7c15ULL) | 1ULL;
    }
    uint64_t x = t_random_state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    t_random_state = x;
    t_random_leave();
    return x;
}

double wang_math_random(void) {
    return (double)(t_random_draw() >> 11) / 9007199254740992.0;
}

int64_t wang_random_int(int64_t min, int64_t max) {
    if (max <= min) return min;
    uint64_t range = (uint64_t)max - (uint64_t)min;
    return (int64_t)((uint64_t)min + t_random_draw() % range);
}

#if defined(_WIN64) && defined(WANG_FREESTANDING)
static int64_t t_sys_now_ms(void);
extern void *LoadLibraryExW(const unsigned short *, void *, unsigned long);
extern void *GetProcAddress(void *, const char *);
extern int FreeLibrary(void *);

/* Borrow no caller state. A successful load owns exactly one reference, even
 * if the symbol is absent or the random provider fails. Do not cache a pointer
 * past FreeLibrary, or fall back to fabricated ID bytes. */
static int t_uuid_fill(unsigned char bytes[16]) {
    typedef long (*GenRandom)(void *, unsigned char *, unsigned long, unsigned long);
    void *lib = LoadLibraryExW(L"bcrypt.dll", 0, 0x800u /* LOAD_LIBRARY_SEARCH_SYSTEM32 */);
    if (!lib) return 0;
    GenRandom generate = (GenRandom)GetProcAddress(lib, "BCryptGenRandom");
    int ok = generate && generate(0, bytes, 16, 2u /* BCRYPT_USE_SYSTEM_PREFERRED_RNG */) == 0;
    if (!FreeLibrary(lib)) return 0;
    return ok;
}
#endif

static int64_t t_uuid(int version) {
    unsigned char u[16];
#if defined(_WIN64) && defined(WANG_FREESTANDING)
    if (!t_uuid_fill(u)) {
        const char message[] = "uuid: system random source unavailable";
        wang_fail(message, sizeof(message) - 1);
        return 0;
    }
    if (version == 7) {
        uint64_t millis = (uint64_t)t_sys_now_ms();
        for (int i = 0; i < 6; ++i) u[i] = (unsigned char)(millis >> (40 - 8 * i));
    }
#elif defined(WANG_FREESTANDING)
    for (int i = 0; i < 16; ++i) u[i] = (unsigned char)((i * 2654435761u) >> (i % 8));
#else
    for (int i = 0; i < 16; ++i) u[i] = (unsigned char)rand();
#endif
    u[6] = (unsigned char)((u[6] & 0x0F) | ((unsigned char)version << 4));
    u[8] = (unsigned char)((u[8] & 0x3F) | 0x80);
    char buf[37];
    static const char *h = "0123456789abcdef";
    int o = 0;
    for (int i = 0; i < 16; ++i) {
        if (i == 4 || i == 6 || i == 8 || i == 10) buf[o++] = '-';
        buf[o++] = h[(u[i] >> 4) & 0xF];
        buf[o++] = h[u[i] & 0xF];
    }
    buf[o] = '\0';
    TWangStr *s = (TWangStr *)t_alloc(sizeof(TWangStr));
    s->data = (char *)t_alloc(37u);
    for (int i = 0; i <= 36; ++i) s->data[i] = buf[i];
    s->len = 36;
    s->cap = 36;
    s->owner = 0;
    s->owner_len = 0;
    return (int64_t)(intptr_t)s;
}

int64_t wang_uuid_new(void) { return t_uuid(4); }

int64_t wang_uuid_v7(void) { return t_uuid(7); }

/* ------------------------------------------------------------------ */
/* sys env envelopes + http.response                                   */
/* ------------------------------------------------------------------ */

static int64_t t_strlen_(const char *s) {
    int64_t n = 0;
    if (s != 0) {
        while (s[n] != 0) {
            ++n;
        }
    }
    return n;
}

static slot_t t_env_map(int ok, const char *kind, const char *message, const char *path,
                        slot_t value) {
    slot_t m = (slot_t)(intptr_t)wang_map_new();
    wang_json_set(m, (slot_t)(intptr_t)t_wstr_new("ok", 2), t_json_bool(ok));
    wang_json_set(m, (slot_t)(intptr_t)t_wstr_new("kind", 4),
                  (slot_t)(intptr_t)t_wstr_new(kind, (int64_t)t_strlen_(kind)));
    wang_json_set(m, (slot_t)(intptr_t)t_wstr_new("message", 7),
                  (slot_t)(intptr_t)t_wstr_new(message, (int64_t)t_strlen_(message)));
    wang_json_set(m, (slot_t)(intptr_t)t_wstr_new("path", 4),
                  (slot_t)(intptr_t)t_wstr_new(path, (int64_t)t_strlen_(path)));
    wang_json_set(m, (slot_t)(intptr_t)t_wstr_new("value", 5), value);
    return m;
}

int64_t wang_os_cwd(void) {
#if defined(_WIN32)
    /* This is a display value, not the filesystem's authority root. */
    TWangStr *cwd = t_win_process_cwd();
    if (!cwd) return t_env_map(0, "IoError", "cannot read current directory", "", 0);
    return t_env_map(1, "", "", cwd->data, (slot_t)(intptr_t)cwd);
#else
    char buf[1024];
    buf[0] = 0;
    if (getcwd(buf, sizeof(buf)) == 0) {
        buf[0] = 0;
    }
    return t_env_map(1, "", "", buf, (slot_t)(intptr_t)t_wstr_new(buf, (int64_t)t_strlen_(buf)));
#endif
}

/* Io.ReadLine: read one line from stdin. Trailing \r and \n are stripped;
 * EOF or a read error returns the empty string, matching the interpreter
 * host contract (host.rs read_line -> None -> ""). */
TWangStr *wang_read_line(void) {
#if defined(WANG_FREESTANDING)
    /* Freestanding PE build has no stdio bound to the AOT entry; return the
     * empty string so the declared symbol still links. */
    return t_wstr_new("", 0);
#else
#if defined(_WIN32)
    static char line[65536];
    if (fgets(line, (int)sizeof(line), stdin) == NULL) {
        return t_wstr_new("", 0);
    }
    const char *src = line;
    size_t n = strlen(line);
#else
    char *buf = NULL;
    size_t cap = 0;
    ssize_t n = getline(&buf, &cap, stdin);
    if (n < 0) {
        free(buf);
        return t_wstr_new("", 0);
    }
    const char *src = buf;
#endif
    while (n > 0 && (src[n - 1] == '\n' || src[n - 1] == '\r')) {
        --n;
    }
    TWangStr *s = t_wstr_new(src, (int64_t)n);
#if !defined(_WIN32)
    free(buf);
#endif
    return s;
#endif
}

/* Io.ReadAllStdin: read all bytes from stdin until EOF, keeping newlines and
 * blank lines intact. Works in freestanding Win64 PE via kernel32 ReadFile
 * (loaded through LoadLibraryA/GetProcAddress like local_io_fs.inc) and via
 * stdio fread everywhere else. */
TWangStr *wang_read_all_stdin(void) {
    size_t cap = 65536;
    size_t len = 0;
    char *buf = (char *)t_alloc((t_u64)(cap + 1u));
    if (buf == 0) {
        return t_wstr_new("", 0);
    }
#if defined(WANG_FREESTANDING) && defined(_WIN32)
    extern void *LoadLibraryA(const char *name);
    extern void *GetProcAddress(void *module, const char *name);
    typedef void *(*t_gsh_fn)(unsigned long);
    typedef int (*t_rf_fn)(void *, void *, unsigned long, unsigned long *, void *);
    void *lib = LoadLibraryA("kernel32.dll");
    if (!lib) {
        t_free(buf);
        return t_wstr_new("", 0);
    }
    t_gsh_fn get_std = (t_gsh_fn)GetProcAddress(lib, "GetStdHandle");
    t_rf_fn read_file = (t_rf_fn)GetProcAddress(lib, "ReadFile");
    if (!get_std || !read_file) {
        t_free(buf);
        return t_wstr_new("", 0);
    }
    void *hin = get_std((unsigned long)-10);
    for (;;) {
        if (cap - len < 16384u) {
            size_t ncap = cap * 2u;
            char *nbuf = (char *)t_alloc((t_u64)(ncap + 1u));
            if (!nbuf) { break; }
            t_copy(nbuf, buf, len);
            t_free(buf);
            buf = nbuf;
            cap = ncap;
        }
        unsigned long nr = 0;
        int ok = read_file(hin, buf + len, (unsigned long)(cap - len), &nr, 0);
        if (!ok || nr == 0) { break; }
        len += (size_t)nr;
    }
#else
    for (;;) {
        if (cap - len < 16384u) {
            size_t ncap = cap * 2u;
            char *nbuf = (char *)t_alloc((t_u64)(ncap + 1u));
            if (!nbuf) { break; }
            t_copy(nbuf, buf, len);
            t_free(buf);
            buf = nbuf;
            cap = ncap;
        }
        size_t nr = fread(buf + len, 1, cap - len, stdin);
        len += nr;
        if (nr == 0) { break; }
    }
#endif
    buf[len] = 0;
    TWangStr *out = t_wstr_new(buf, (int64_t)len);
    t_free(buf);
    return out;
}

/* Io.ReadChunk: read up to max bytes from raw stdin once (pipe-friendly: returns
 * immediately with the bytes currently available instead of waiting to fill
 * max or reach EOF). Returns a mutable byte[] buffer whose length is the count
 * actually read; EOF/error returns a zero-length byte[]. */
int64_t wang_read_stdin_chunk(int64_t max) {
    if (max < 1) max = 1;
    if (max > 4 * 1024 * 1024) max = 4 * 1024 * 1024;
    char *buf = (char *)t_alloc((t_u64)max);
    if (!buf) return (intptr_t)t_wstr_new("", 0);
    long got = 0;
#if defined(_WIN32)
    extern void *LoadLibraryA(const char *name);
    extern void *GetProcAddress(void *module, const char *name);
    typedef void *(*t_gsh_fn)(unsigned long);
    typedef int (*t_rf_fn)(void *, void *, unsigned long, unsigned long *, void *);
    void *lib = LoadLibraryA("kernel32.dll");
    if (lib) {
        t_gsh_fn get_std = (t_gsh_fn)GetProcAddress(lib, "GetStdHandle");
        t_rf_fn read_file = (t_rf_fn)GetProcAddress(lib, "ReadFile");
        if (get_std && read_file) {
            void *hin = get_std((unsigned long)-10);
            unsigned long nr = 0;
            int ok = read_file(hin, buf, (unsigned long)max, &nr, 0);
            if (ok && nr > 0) got = (long)nr;
        }
    }
#else
    extern long read(int fd, void *b, unsigned long n);
    got = read(0, buf, (unsigned long)max);
    if (got < 0) got = 0;
#endif
    TWangStr *out = t_wstr_new(buf, (int64_t)got);
    out->owner = out;
    out->owner_len = 0;
    t_free(buf);
    return (intptr_t)out;
}

static const char *t_http_reason(int64_t status) {
    /* if-chain, not a switch: MSVC lowers a dense switch to a .rdata jump
     * table of 32-bit absolute offsets, and the in-tree PE linker only
     * relocates 64-bit absolute/relative fixups in data. A jump table there
     * produced an untreated relocation and crashed the first http.response. */
    if (status == 200) return "OK";
    if (status == 201) return "Created";
    if (status == 204) return "No Content";
    if (status == 301) return "Moved Permanently";
    if (status == 302) return "Found";
    if (status == 304) return "Not Modified";
    if (status == 400) return "Bad Request";
    if (status == 401) return "Unauthorized";
    if (status == 403) return "Forbidden";
    if (status == 404) return "Not Found";
    if (status == 405) return "Method Not Allowed";
    if (status == 409) return "Conflict";
    if (status == 429) return "Too Many Requests";
    if (status == 500) return "Internal Server Error";
    if (status == 502) return "Bad Gateway";
    if (status == 503) return "Service Unavailable";
    return "OK";
}
int64_t wang_http_response(int64_t status, int64_t content_type, int64_t body_h) {
    static const char type_header[] = "\r\nContent-Type: ";
    static const char length_header[] = "\r\nContent-Length: ";
    static const char close_header[] = "\r\nConnection: close\r\n\r\n";
    extern void *wang_str_concat(void *a, void *b);
    extern void *wang_str_from_int(int64_t v);
    TWangStr *ct = (TWangStr *)(intptr_t)content_type;
    TWangStr *body = (TWangStr *)(intptr_t)body_h;
    TWangStr *s = t_wstr_new("HTTP/1.1 ", 9);
    s = (TWangStr *)wang_str_concat(s, wang_str_from_int(status));
    s = (TWangStr *)wang_str_concat(s, t_wstr_new(" ", 1));
    s = (TWangStr *)wang_str_concat(
        s, t_wstr_new(t_http_reason(status), t_strlen_(t_http_reason(status))));
    s = (TWangStr *)wang_str_concat(s, t_wstr_new(type_header, sizeof(type_header) - 1));
    if (ct != 0) {
        s = (TWangStr *)wang_str_concat(s, ct);
    }
    s = (TWangStr *)wang_str_concat(s, t_wstr_new(length_header, sizeof(length_header) - 1));
    s = (TWangStr *)wang_str_concat(
        s, wang_str_from_int(body != 0 ? (int64_t)body->len : 0));
    s = (TWangStr *)wang_str_concat(s, t_wstr_new(close_header, sizeof(close_header) - 1));
    if (body != 0) {
        s = (TWangStr *)wang_str_concat(s, body);
    }
    return (int64_t)(intptr_t)s;
}




/* ------------------------------------------------------------------ */
/* sys.* runtime for the AOT backend (filesystem / os / sockets)       */
/*                                                                     */
/* The interpreter implements `sys.fs_*`, `sys.os_*` in Rust            */
/* (crates/wang-core/src/builtins.rs). Native builds need the same      */
/* envelopes without a Rust runtime, so the primitives are reimplemented */
/* here over kernel32. Semantics mirrored from the interpreter:         */
/*   - every primitive returns { ok, kind, message, path, value }       */
/*   - paths resolve against the sandbox root (cwd at first use)        */
/*   - `..` / absolute escapes / symlink redirects -> SandboxViolation  */
/*   - capabilities: read/write/traverse granted, delete revoked        */
/* ------------------------------------------------------------------ */

typedef struct TWangStr t_sys_wstr;

#if defined(_WIN32)
extern void *CreateFileA(const char *name, unsigned long access, unsigned long share,
                         void *sec, unsigned long disp, unsigned long flags, void *tmpl);
extern int ReadFile(void *h, void *buf, unsigned long n, unsigned long *got, void *ov);
extern int WriteFile(void *h, const void *buf, unsigned long n, unsigned long *put, void *ov);
extern int CloseHandle(void *h);
extern unsigned long WaitForSingleObject(void *h, unsigned long ms);
extern unsigned long GetFileType(void *h);
extern int GetFileInformationByHandleEx(void *h, int kind, void *info, unsigned long size);
typedef unsigned short TWide;
extern int MoveFileExW(const TWide *from, const TWide *to, unsigned long flags);
extern int CopyFileW(const TWide *from, const TWide *to, int fail_if_exists);
extern int DeleteFileW(const TWide *path);
extern int RemoveDirectoryW(const TWide *path);
extern unsigned char CreateSymbolicLinkW(const TWide *link, const TWide *target, unsigned long flags);
extern int MultiByteToWideChar(unsigned int cp, unsigned long flags, const char *src,
                               int bytes, TWide *dst, int chars);
extern int WideCharToMultiByte(unsigned int cp, unsigned long flags, const TWide *src,
                               int chars, char *dst, int bytes, const char *fallback, int *used);
extern unsigned long GetFileAttributesW(const TWide *path);
extern void *CreateFileW(const TWide *name, unsigned long access, unsigned long share,
                         void *sec, unsigned long disp, unsigned long flags, void *tmpl);
extern int SetCurrentDirectoryW(const TWide *p);
extern int CreateDirectoryW(const TWide *p, void *sec);

extern unsigned long long GetTickCount64(void);
extern void GetSystemTimeAsFileTime(void *ft);
extern void *GetStdHandle(unsigned long which);
extern void ExitProcess(unsigned int code);
extern int FindClose(void *h);
extern unsigned long GetLastError(void);
extern int GetFileSizeEx(void *h, void *out);
extern unsigned long GetLastError(void);
extern int GetFileSizeEx(void *h, void *out);
extern int SetFilePointerEx(void *h, long long dist, long long *new_pos, unsigned long method);
extern int GetFileTime(void *h, void *creation, void *access, void *last_write);

/* std.sync plain primitives implemented in `sync_runtime.c`. */
extern int64_t syncrt_mutex_new(void);
extern int syncrt_mutex_lock(int64_t id, int64_t timeout_ms);
extern void syncrt_mutex_unlock(int64_t id);
extern int64_t syncrt_rwlock_new(void);
extern int syncrt_rlock(int64_t id, int64_t timeout_ms);
extern int syncrt_wlock(int64_t id, int64_t timeout_ms);
extern void syncrt_runlock(int64_t id);
extern void syncrt_wunlock(int64_t id);
extern int64_t syncrt_sem_new(int64_t permits);
extern int syncrt_sem_acquire(int64_t id, int64_t timeout_ms);
extern void syncrt_sem_release(int64_t id, int64_t n);
extern int64_t syncrt_cond_new(void);
extern int syncrt_cond_wait(int64_t cond_id, int64_t mutex_id, int64_t timeout_ms);
extern int syncrt_cond_signal(int64_t id);
extern int syncrt_cond_broadcast(int64_t id);
extern int64_t syncrt_once_new(void);
extern int syncrt_once_enter(int64_t id);
extern int syncrt_once_done(int64_t id);
extern int64_t syncrt_wg_new(void);
extern void syncrt_wg_add(int64_t id, int64_t delta);
extern void syncrt_wg_done(int64_t id);
extern int syncrt_wg_wait(int64_t id, int64_t timeout_ms);
extern int64_t syncrt_barrier_new(int64_t parties);
extern int64_t syncrt_barrier_wait(int64_t id, int64_t timeout_ms);
extern int64_t syncrt_atom_i64_new(int64_t v);
extern int64_t syncrt_atom_bool_new(int64_t v);
extern int syncrt_atom_ordered(int op, int64_t id, uint64_t a, uint64_t b,
                               int order, uint64_t *result);

#define T_SYS_MAX_HANDLES 64
#define T_SYS_JOIN_INLINE 512
/* Drive-absolute local paths use the extended Win32 namespace internally.
 * Count its four-unit prefix and NUL in the bound. UTF-8 can occupy up to
 * three bytes per UTF-16 code unit. Never put these maxima on the stack. */
#define T_SYS_WIN_UNITS 32767
#define T_SYS_WIN_UTF8 (T_SYS_WIN_UNITS * 3 + 1)
#define T_FILE_ATTRIBUTE_DIRECTORY 0x10ul
#define T_FILE_ATTRIBUTE_REPARSE 0x400ul
#define T_INVALID_ATTRIBUTES 0xFFFFFFFFul

/* Sequential Win64 file table. Wang sees a lifetime id, never an index
 * or an OS handle. The token space is independent of temporary file names. */
enum TSysFileKind { TS_FILE_IDLE, TS_FILE_READER, TS_FILE_WRITER, TS_FILE_LOCK, TS_FILE_ANY_STREAM };
typedef struct TSysFileSlot {
    void *handle;
    int64_t id;
    enum TSysFileKind kind;
} TSysFileSlot;
static TSysFileSlot t_sys_handles[T_SYS_MAX_HANDLES];
static int64_t t_sys_last_handle;
static char t_sys_root[T_SYS_WIN_UTF8];
static int t_sys_root_ready = 0;
static int t_sys_cap_read = 1;
static int t_sys_cap_write = 1;
static int t_sys_cap_delete = 0;
static int t_sys_cap_traverse = 1;
static int64_t t_sys_next_id = 1;

static int64_t t_sys_len(const char *s) {
    int64_t n = 0;
    if (s != 0) {
        while (s[n] != 0) {
            ++n;
        }
    }
    return n;
}

static void t_sys_copy(char *dst, int64_t cap, const char *src) {
    int64_t i = 0;
    if (cap <= 0) {
        return;
    }
    while (src != 0 && src[i] != 0 && i + 1 < cap) {
        dst[i] = src[i];
        ++i;
    }
    dst[i] = 0;
}


static int t_sys_lower(int c) {
    if (c >= 'A' && c <= 'Z') {
        return c - 'A' + 'a';
    }
    return c;
}

static int t_sys_is_sep(char c) { return c == '\\' || c == '/'; }

/* Only a complete local drive path supersedes the preceding join input.
 * A current-drive root or a drive-relative name has no stable meaning
 * across process cwd changes. Do not turn C:foo into C:\foo. */
static int t_sys_drive_path(const char *p) {
    if (!p || !p[0]) return 0;
    int drive = t_sys_lower((unsigned char)p[0]);
    return drive >= 'a' && drive <= 'z' && p[1] == ':' && t_sys_is_sep(p[2]);
}

static int t_sys_partial_path(const char *p) {
    return p && p[0] && (t_sys_is_sep(p[0]) || (p[1] == ':' && !t_sys_drive_path(p)));
}


static int t_sys_eq_ci(const char *a, const char *b, int64_t n) {
    for (int64_t i = 0; i < n; ++i) {
        if (t_sys_lower((unsigned char)a[i]) != t_sys_lower((unsigned char)b[i])) {
            return 0;
        }
    }
    return 1;
}

/* Lexically normalize `in` into `out` (drive + "\a\b"). Returns 0, or -1 when
 * `..` climbs above the drive root. */
static int t_sys_norm(const char *in, char *out, int64_t cap) {
    int64_t o = 0;
    int64_t i = 0;
    if (cap < 4) {
        return -1;
    }
    if (in[0] != 0 && in[1] == ':') {
        out[o++] = in[0];
        out[o++] = ':';
        i = 2;
    }
    while (t_sys_is_sep(in[i])) {
        ++i;
    }
    out[o++] = '\\';
    int64_t seg_start = o;
    while (in[i] != 0) {
        while (t_sys_is_sep(in[i])) {
            ++i;
        }
        if (in[i] == 0) {
            break;
        }
        int64_t s = i;
        while (in[i] != 0 && !t_sys_is_sep(in[i])) {
            ++i;
        }
        int64_t n = i - s;
        if (n == 1 && in[s] == '.') {
            continue;
        }
        if (n == 2 && in[s] == '.' && in[s + 1] == '.') {
            if (o <= seg_start) {
                return -1;
            }
            /* Pop the segment including its separator, but keep the drive root. */
            while (o > seg_start && out[o - 1] != '\\') {
                --o;
            }
            if (o > seg_start) --o;
            out[o] = 0;
            continue;
        }
        if (o > 1 && out[o - 1] != '\\') {
            out[o++] = '\\';
        }
        if (o + n + 1 >= cap) {
            return -1;
        }
        for (int64_t k = 0; k < n; ++k) {
            out[o++] = in[s + k];
        }
        out[o] = 0;
    }
    out[o] = 0;
    if (o == 0) {
        out[o++] = '\\';
        out[o] = 0;
    }
    return 0;
}

static int t_sys_path_text_fits(const TWangStr *s, t_u64 limit) {
    return s && s->data && s->len < limit &&
           (t_u64)t_sys_len(s->data) == s->len &&
           bytes_valid_utf8((const unsigned char *)s->data, s->len);
}

static const char *t_sys_root_ptr(void);

#endif

static int64_t t_sys_str(const char *s, int64_t n) {
    return (int64_t)(intptr_t)t_wstr_new(s, n);
}

/* JSON environment entries are [key, value] arrays, not "key=value" strings. */
static void t_env_push_pair(slot_t list, slot_t key, slot_t value) {
    slot_t pair = wang_list_new();
    wang_list_push(pair, key);
    wang_list_push(pair, value);
    wang_list_push(list, pair);
}

static slot_t t_sys_ok(slot_t value) { return t_env_map(1, "", "", "", value); }

static slot_t t_sys_err(const char *kind, const char *message, const char *path) {
    return t_env_map(0, kind, message, path != 0 ? path : "", 0);
}

#if defined(_WIN32)
static const char *t_sys_kind_of_error(unsigned long e) {
    if (e == 2 || e == 3) return "NotFound";
    if (e == 5) return "PermissionDenied";
    if (e == 32) return "PermissionDenied";
    if (e == 80 || e == 183) return "AlreadyExists";
    if (e == 87 || e == 123 || e == 161 || e == 267 || e == 206) return "InvalidPath";
    if (e == 112) return "IoError";
    return "IoError";
}

static unsigned long t_sys_last_error(void) { return GetLastError(); }

static slot_t t_sys_io_err(const char *path) {
    unsigned long e = t_sys_last_error();
    return t_sys_err(t_sys_kind_of_error(e), "filesystem operation failed", path);
}

static slot_t t_sys_root_error(void) {
    if (t_sys_root_ready == -1)
        return t_sys_err("IoError", "cannot read filesystem root", "");
    return t_sys_err("InvalidPath", "unsupported or overlong filesystem root", "");
}

enum TSysPathUse { TS_FOLLOW, TS_LSTAT, TS_DELETE, TS_SET_ROOT, TS_READ_FILE };

/* Normalization, containment, all returned paths and error text are UTF-8.
 * Never compare a projected byte offset against a Wang string. */
static int t_sys_lexical(const TWangStr *arg, char *out, slot_t *err, enum TSysPathUse use,
                         char *tmp, char *joined, int64_t cap) {
    if (!t_sys_path_text_fits(arg, (t_u64)cap)) {
        *err = t_sys_err("InvalidPath", "invalid or overlong filesystem path", "");
        return -1;
    }
    const char *root = t_sys_root_ptr();
    if (!root) {
        *err = t_sys_root_error();
        return -1;
    }
    if (t_sys_len(root) >= cap) {
        *err = t_sys_err("InvalidPath", "filesystem root exceeds operation limit", "");
        return -1;
    }
    const char *input = arg->data;
    const char *raw = input;
    int64_t len = (int64_t)arg->len;
    while (len > 0 && (raw[0] == ' ' || raw[0] == '\t')) {
        ++raw;
        --len;
    }
    while (len > 0 && (raw[len - 1] == ' ' || raw[len - 1] == '\t')) {
        --len;
    }
    if (len == 0) {
        *err = t_sys_err("InvalidPath", "empty path", "");
        return -1;
    }
    t_sys_copy(tmp, cap, raw);
    tmp[len] = 0;
    if (tmp[0] == '\\' && tmp[1] == '\\' && tmp[2] == '?' && tmp[3] == '\\') {
        if (!t_sys_drive_path(tmp + 4)) {
            *err = t_sys_err("InvalidPath", "unsupported filesystem prefix", input);
            return -1;
        }
        t_sys_copy(tmp, cap, tmp + 4);
    } else if (t_sys_partial_path(tmp)) {
        *err = t_sys_err("SandboxViolation", "unsupported filesystem prefix", input);
        return -1;
    }
    if (t_sys_drive_path(tmp)) {
        t_sys_copy(joined, cap, tmp);
    } else {
        t_sys_copy(joined, cap, root);
        int64_t at = t_sys_len(joined);
        if (at + 1 + t_sys_len(tmp) >= cap) {
            *err = t_sys_err("InvalidPath", "path too long", "");
            return -1;
        }
        joined[at++] = '\\';
        joined[at] = 0;
        t_sys_copy(joined + at, cap - at, tmp);
    }
    if (t_sys_norm(joined, out, cap) != 0) {
        *err = t_sys_err("SandboxViolation", "path escapes the sandbox root", input);
        return -1;
    }
    /* A root prefix is already normalized by the only two root writers. */
    int64_t rn = t_sys_len(root);
    if (rn >= 3 && root[rn - 1] == '\\') --rn;
    if (t_sys_len(out) < rn || !t_sys_eq_ci(out, root, rn) ||
        (out[rn] && out[rn] != '\\')) {
        *err = t_sys_err("SandboxViolation", "path escapes the sandbox root", input);
        return -1;
    }
    if (!t_sys_cap_traverse) {
        *err = t_sys_err("PermissionDenied", "traverse capability is revoked", input);
        return -1;
    }
    if (use == TS_DELETE && (!out[rn] || (rn == 2 && !out[3]))) {
        *err = t_sys_err("SandboxViolation", "cannot remove the sandbox root", input);
        return -1;
    }

    return 0;
}

static slot_t t_sys_need(int cap, const char *path) {
    if (cap == 0 && !t_sys_cap_read) {
        return t_sys_err("PermissionDenied", "read capability is revoked", path);
    }
    if (cap == 1 && !t_sys_cap_write) {
        return t_sys_err("PermissionDenied", "write capability is revoked", path);
    }
    if (cap == 2 && !t_sys_cap_delete) {
        return t_sys_err("PermissionDenied", "delete capability is revoked", path);
    }
    return 0;
}

/* Decide independently of error-envelope construction. A zero error slot
 * is never permission to copy. The VM checks the source before the target. */
static int t_sys_copy_guard(const char *from, const char *to, slot_t *err) {
    if (!t_sys_cap_read) {
        *err = t_sys_need(0, from);
        return 0;
    }
    if (!t_sys_cap_write) {
        *err = t_sys_need(1, to);
        return 0;
    }
    return 1;
}

/* Check the normalized UTF-8 path before projecting it to ANSI. Only lock
 * files have this narrower namespace; the shared resolver is unchanged. */
static int t_sys_lock_component(const char *start, const char *end) {
    if (start == end || end[-1] == ' ' || end[-1] == '.') return 0;
    const char *stem = end;
    for (const char *p = start; p < end; ++p) {
        unsigned char c = (unsigned char)*p;
        if (c < 32 || c == ':' || c == '*' || c == '?' || c == '"' ||
            c == '<' || c == '>' || c == '|') return 0;
        if (c == '.' && stem == end) stem = p;
    }
    while (stem > start && stem[-1] == ' ') --stem;
    int64_t n = stem - start;
    if (n < 3 || n > 7) return 1;
    unsigned char lower[7];
    for (int64_t i = 0; i < n; ++i) lower[i] = (unsigned char)t_sys_lower((unsigned char)start[i]);
    if (n == 3 &&
        ((lower[0] == 'c' && lower[1] == 'o' && lower[2] == 'n') ||
         (lower[0] == 'p' && lower[1] == 'r' && lower[2] == 'n') ||
         (lower[0] == 'a' && lower[1] == 'u' && lower[2] == 'x') ||
         (lower[0] == 'n' && lower[1] == 'u' && lower[2] == 'l'))) return 0;
    if (lower[0] == 'c' && lower[1] == 'o' && lower[2] == 'n' &&
        ((n == 6 && lower[3] == 'i' && lower[4] == 'n' && lower[5] == '$') ||
         (n == 7 && lower[3] == 'o' && lower[4] == 'u' && lower[5] == 't' && lower[6] == '$')))
        return 0;
    if (!((lower[0] == 'c' && lower[1] == 'o' && lower[2] == 'm') ||
          (lower[0] == 'l' && lower[1] == 'p' && lower[2] == 't'))) return 1;
    if (n == 4 && lower[3] >= '1' && lower[3] <= '9') return 0;
    return !(n == 5 && lower[3] == 194 &&
        (lower[4] == 185 || lower[4] == 178 || lower[4] == 179));
}

static int t_sys_plain_lock_path(const char *path) {
    if (!t_sys_drive_path(path) || path[3] == 0) return 0;
    const char *start = path + 3;
    for (const char *p = start; ; ++p) {
        if (*p != '\\' && *p != 0) continue;
        if (!t_sys_lock_component(start, p)) return 0;
        if (*p == 0) return 1;
        start = p + 1;
    }
}

typedef struct {
    unsigned long attributes;
    unsigned long tag;
} TSysLockAttributeTagInfo;
typedef char TSysLockAttributeTagInfoSize[(sizeof(TSysLockAttributeTagInfo) == 8) ? 1 : -1];

/* Call only after the existing capability and path checks. Claim capacity
 * before CreateFileW: closing an excess handle cannot undo truncation. */
static slot_t t_sys_open_file(const char *raw, const TWide *path, unsigned long access,
                              unsigned long creation, enum TSysFileKind kind) {
    if (t_sys_last_handle == 0x7fffffffffffffffLL) {
        return t_sys_err("IoError", "file handle ids exhausted", raw);
    }
    for (int i = 0; i < T_SYS_MAX_HANDLES; ++i) {
        TSysFileSlot *slot = &t_sys_handles[i];
        if (slot->id != 0) continue;
        slot->id = ++t_sys_last_handle;
        int locking = kind == TS_FILE_LOCK;
        void *h = CreateFileW(path, access | 0x80ul /* FILE_READ_ATTRIBUTES */,
            locking ? 1ul /* FILE_SHARE_READ */ : 7ul, 0,
            creation, 0x00200080ul /* OPEN_REPARSE_POINT | NORMAL */, 0);
        if (h == (void *)(intptr_t)-1 || h == 0) {
            unsigned long code = GetLastError();
            slot->id = 0;
            if (locking && code == 32ul /* ERROR_SHARING_VIOLATION */)
                return t_sys_err("AlreadyExists", "filesystem lock is already held", raw);
            return t_sys_err(t_sys_kind_of_error(code), "filesystem operation failed", raw);
        }
        {
            TSysLockAttributeTagInfo info;
            const char *kind_error = 0;
            const char *message = locking ? "filesystem lock needs a plain local file"
                                          : "stream needs a plain local file";
            if (GetFileType(h) != 1ul /* FILE_TYPE_DISK */) {
                kind_error = "InvalidPath";
            } else if (!GetFileInformationByHandleEx(h, 9 /* FileAttributeTagInfo */, &info, sizeof(info))) {
                kind_error = t_sys_kind_of_error(GetLastError());
                message = "cannot inspect local file handle";
            } else if (info.attributes & T_FILE_ATTRIBUTE_REPARSE) {
                kind_error = "SandboxViolation";
                message = "cannot follow a sandbox redirect";
            } else if (info.attributes & T_FILE_ATTRIBUTE_DIRECTORY) {
                kind_error = "InvalidPath";
            }
            if (kind_error) {
                CloseHandle(h);
                slot->id = 0;
                return t_sys_err(kind_error, message, raw);
            }
        }
        slot->kind = kind;
        slot->handle = h;
        return t_sys_ok(t_json_int(slot->id));
    }
    return t_sys_err("IoError", "too many open handles", raw);
}

static TSysFileSlot *t_sys_handle_get(int64_t id) {
    if (id <= 0) return 0;
    for (int i = 0; i < T_SYS_MAX_HANDLES; ++i) {
        TSysFileSlot *slot = &t_sys_handles[i];
        if (slot->id == id && slot->handle) return slot;
    }
    return 0;
}

static void *t_sys_stream(int64_t id, enum TSysFileKind expected, slot_t *err) {
    TSysFileSlot *slot = t_sys_handle_get(id);
    if (!slot || slot->kind == TS_FILE_LOCK) {
        *err = t_sys_err("InvalidPath", "unknown reader/writer handle", "");
    } else if (expected == TS_FILE_READER && slot->kind != TS_FILE_READER) {
        *err = t_sys_err("InvalidPath", "handle is not a reader", "");
    } else if (expected == TS_FILE_WRITER && slot->kind != TS_FILE_WRITER) {
        *err = t_sys_err("InvalidPath", "handle is not a writer", "");
    } else {
        return slot->handle;
    }
    return 0;
}

/* Like removing a key from the VM's separate stream and lock tables:
 * missing, already retired and wrong-category ids are harmless no-ops. */
static void t_sys_handle_drop(int64_t id, int unlocking) {
    TSysFileSlot *slot = t_sys_handle_get(id);
    if (!slot || (slot->kind == TS_FILE_LOCK) != unlocking) return;
    CloseHandle(slot->handle);
    slot->handle = 0;
    slot->kind = TS_FILE_IDLE;
    slot->id = 0;
}

/* A normalized Wang path never contains a device prefix. Add the prefix
 * only after drive, component and containment checks. Short paths need no
 * heap storage. Long ones borrow one size-class block, released by caller. */
typedef struct {
    char *text;
    TWide *wide;
    int length; /* UTF-16 units including extended prefix, excluding NUL */
    TWide small[1284]; /* 3 x 512 UTF-8 bytes + 516 UTF-16 units */
} TSysLocalPath;

static void t_sys_release_local(TSysLocalPath *p) {
    if (p->wide && p->wide != p->small) t_free(p->wide);
    p->wide = 0;
    p->text = 0;
}

static int t_sys_local_path(const TWangStr *arg, TSysLocalPath *p, slot_t *err,
                            enum TSysPathUse use) {
    p->wide = 0;
    p->text = 0;
    if (!arg || !arg->data || arg->len >= T_SYS_WIN_UTF8) {
        *err = t_sys_err("InvalidPath", "invalid or overlong filesystem path", "");
        return 0;
    }
    const char *root = use == TS_SET_ROOT ? "" : t_sys_root_ptr();
    if (!root) {
        *err = t_sys_root_error();
        return 0;
    }
    int64_t want = t_sys_len(root) + (int64_t)arg->len + 4;
    int64_t cap = 512;
    while (cap < want && cap < T_SYS_WIN_UTF8) cap *= 2;
    if (cap > T_SYS_WIN_UTF8) cap = T_SYS_WIN_UTF8;
    int units = (int)cap + 4;
    if (units > T_SYS_WIN_UNITS) units = T_SYS_WIN_UNITS;
    p->wide = cap == 512 ? p->small :
        (TWide *)t_alloc((t_u64)units * sizeof(TWide) + (t_u64)cap * 3);
    if (!p->wide) {
        *err = t_sys_err("IoError", "cannot allocate local path", "");
        return 0;
    }
    char *text = (char *)(p->wide + units);
    p->text = text;
    if (use == TS_SET_ROOT) {
        /* Existing test hook. Never publish a root until the entire new
         * ancestry and directory have been checked. */
        if (!t_sys_path_text_fits(arg, T_SYS_WIN_UTF8) || !t_sys_drive_path(arg->data) ||
            t_sys_norm(arg->data, text, cap) != 0) {
            *err = t_sys_err("InvalidPath", "invalid sandbox root", "");
            goto reject;
        }
    } else if (t_sys_lexical(arg, text, err, use, text + cap, text + cap * 2, cap) != 0) {
        goto reject;
    }
    if (!t_sys_drive_path(text) || (text[3] && !t_sys_plain_lock_path(text))) {
        *err = t_sys_err("InvalidPath", "expected a local drive path", arg->data);
        goto reject;
    }
    TWide *wide = p->wide;
    wide[0] = '\\'; wide[1] = '\\'; wide[2] = '?'; wide[3] = '\\';
    int count = MultiByteToWideChar(65001, 8, text, -1, wide + 4, units - 4);
    if (count < 4) {
        *err = t_sys_err("InvalidPath", "path exceeds Unicode limit", arg->data);
        goto reject;
    }
    p->length = count + 3;
    /* Probe each full component in place, including the root ancestry.
     * LSTAT observes a reparse leaf but cannot traverse a reparse parent. */
    int start = 7;
    for (int i = start; i < count + 4; ++i) {
        if (wide[i] != '\\' && wide[i] != 0) continue;
        if (i - start > 255) {
            *err = t_sys_err("InvalidPath", "component exceeds Unicode limit", arg->data);
            goto reject;
        }
        start = i + 1;
        TWide saved = wide[i];
        if (!saved && (use == TS_LSTAT || use == TS_DELETE)) break;
        wide[i] = 0;
        unsigned long attrs = GetFileAttributesW(wide);
        wide[i] = saved;
        if (attrs == T_INVALID_ATTRIBUTES) {
            unsigned long code = GetLastError();
            if (code != 2 && code != 3) {
                *err = t_sys_err(t_sys_kind_of_error(code), "cannot inspect filesystem path", arg->data);
                goto reject;
            }
        } else if (attrs & T_FILE_ATTRIBUTE_REPARSE) {
            *err = t_sys_err("SandboxViolation", "cannot follow a sandbox redirect", arg->data);
            goto reject;
        } else if (!saved && use == TS_READ_FILE && (attrs & T_FILE_ATTRIBUTE_DIRECTORY)) {
            *err = t_sys_err("InvalidPath", "expected a plain local file", arg->data);
            goto reject;
        }
    }
    return 1;
reject:
    t_sys_release_local(p);
    return 0;
}

/* Concatenation is only an intermediate step. Feed the result to the
 * same lexical and component checks as a caller-supplied absolute path. */
static TWangStr *t_sys_relative_at(const char *base, int64_t n, const TWangStr *value) {
    int sep = n && !t_sys_is_sep(base[n - 1]);
    int64_t bytes = n + sep + (int64_t)value->len;
    if (!n || bytes >= T_SYS_WIN_UTF8) return 0;
    TWangStr *name = t_wstr_new(0, bytes);
    if (name) {
        t_copy(name->data, base, (t_u64)n);
        if (sep) name->data[n++] = '\\';
        t_copy(name->data + n, value->data, value->len);
    }
    return name;
}

extern unsigned long GetEnvironmentVariableW(const TWide *name, TWide *value, unsigned long cap);
static TWangStr *t_win_process_utf8(const TWide *text, int count);

/* Only a missing or explicitly empty setting selects cwd. A malformed,
 * unavailable or concurrently changed configured root must not silently
 * authorize the process directory instead. */
static TWangStr *t_sys_initial_root(void) {
    static const TWide key[] = {'W','A','N','G','_','S','A','N','D','B','O','X',0};
    unsigned long cap = GetEnvironmentVariableW(key, 0, 0);
    if (!cap) return GetLastError() == 203 /* ERROR_ENVVAR_NOT_FOUND */ ? t_win_process_cwd() : 0;
    if (cap == 1) return t_win_process_cwd();
    if (cap > T_SYS_WIN_UNITS) return 0;
    TWide *wide = (TWide *)t_alloc((t_u64)cap * sizeof(TWide));
    if (!wide) return 0;
    unsigned long n = GetEnvironmentVariableW(key, wide, cap);
    int offset = n >= 7 && n < cap && wide[0] == '\\' && wide[1] == '\\' &&
        wide[2] == '?' && wide[3] == '\\' && wide[5] == ':' && wide[6] == '\\' ? 4 : 0;
    TWangStr *value = n && n + 1 == cap ? t_win_process_utf8(wide + offset, (int)n - offset) : 0;
    t_free(wide);
    if (!value || t_sys_drive_path(value->data) || t_sys_partial_path(value->data)) return value;
    TWangStr *cwd = t_win_process_cwd();
    TWangStr *full = cwd ? t_sys_relative_at(cwd->data, (int64_t)cwd->len, value) : 0;
    if (cwd) t_drop_owned_string(cwd);
    t_drop_owned_string(value);
    return full;
}

static const char *t_sys_root_ptr(void) {
    if (!t_sys_root_ready) {
        t_sys_root_ready = -1;
        TWangStr *input = t_sys_initial_root();
        if (input) {
            TSysLocalPath local;
            slot_t err = 0;
            t_sys_root_ready = -2;
            if (t_sys_local_path(input, &local, &err, TS_SET_ROOT)) {
                unsigned long attrs = GetFileAttributesW(local.wide);
                if (attrs != T_INVALID_ATTRIBUTES && (attrs & T_FILE_ATTRIBUTE_DIRECTORY) &&
                    !(attrs & T_FILE_ATTRIBUTE_REPARSE)) {
                    t_sys_copy(t_sys_root, T_SYS_WIN_UTF8, local.text);
                    t_sys_root_ready = 1;
                }
                t_sys_release_local(&local);
            }
            t_drop_owned_string(input);
        }
    }
    return t_sys_root_ready == 1 ? t_sys_root : 0;
}

/* Open exactly one local file and validate the held handle. Preserve the
 * system error before returning path storage to the runtime free list. */
static void *t_sys_open_read(const TWangStr *arg, slot_t *err) {
    const char *input = arg && arg->data ? arg->data : "";
    TSysLocalPath local;
    if (!t_sys_local_path(arg, &local, err, TS_READ_FILE)) return 0;
    void *h = CreateFileW(local.wide, 0x80000000ul, 7ul, 0, 3ul,
                         0x00200080ul /* OPEN_REPARSE_POINT | NORMAL */, 0);
    if (h == (void *)(intptr_t)-1 || !h) {
        *err = t_sys_io_err(input);
        t_sys_release_local(&local);
        return 0;
    }
    t_sys_release_local(&local);
    TSysLockAttributeTagInfo info;
    if (GetFileType(h) != 1ul /* FILE_TYPE_DISK */) {
        *err = t_sys_err("InvalidPath", "expected a plain local file", input);
    } else if (!GetFileInformationByHandleEx(h, 9, &info, sizeof(info))) {
        *err = t_sys_io_err(input);
    } else if (info.attributes & T_FILE_ATTRIBUTE_REPARSE) {
        *err = t_sys_err("SandboxViolation", "cannot follow a sandbox redirect", input);
    } else if (info.attributes & T_FILE_ATTRIBUTE_DIRECTORY) {
        *err = t_sys_err("InvalidPath", "expected a plain local file", input);
    } else {
        return h;
    }
    CloseHandle(h);
    return 0;
}

/* All three whole-file exits must pass the same read and traversal
 * checks. The owned header is also the byte-buffer layout: these bytes
 * have no text interpretation until the caller explicitly validates them. */
static slot_t t_sys_read_raw(const TWangStr *arg, TWangStr **out) {
    const char *input = arg ? arg->data : "";
    slot_t err = t_sys_need(0, input);
    if (err) return err;
    void *h = t_sys_open_read(arg, &err);
    if (!h) return err;

    TWangStr *buf = t_wstr_new(0, 4096);
    if (!buf) {
        CloseHandle(h);
        return t_sys_err("IoError", "file buffer allocation failed", input);
    }
    buf->len = 0;
    for (;;) {
        if (buf->len == buf->cap) {
            /* Leave room for the signed 2*n hex length and trailing NUL. */
            t_u64 next = buf->cap * 2;
            char *grown = next < (1ULL << 62) ? (char *)t_alloc(next + 1) : 0;
            if (!grown) {
                err = t_sys_err("IoError", "file buffer allocation failed", input);
                break;
            }
            t_copy(grown, buf->data, buf->len);
            t_free(buf->data);
            buf->data = grown;
            buf->cap = next;
        }
        t_u64 left = buf->cap - buf->len;
        unsigned long got = 0;
        if (!ReadFile(h, buf->data + buf->len, (unsigned long)(left < 4096 ? left : 4096), &got, 0)) {
            err = t_sys_io_err(input); /* preserve GetLastError before close */
            break;
        }
        if (!got) break;
        buf->len += got;
    }
    CloseHandle(h);
    if (err) {
        t_drop_owned_string(buf);
        return err;
    }
    buf->data[buf->len] = '\0';
    *out = buf;
    return 0;
}

static unsigned long t_sys_write_all(const TWide *path, const char *data, int64_t n, int append) {
    // Appending must use FILE_APPEND_DATA: with GENERIC_WRITE + OPEN_ALWAYS the
    // file pointer starts at 0 and the write silently replaces the prefix.
    unsigned long access = append ? 0x4ul : 0x40000000ul;
    unsigned long disp = append ? 4ul : 2ul; /* OPEN_ALWAYS : CREATE_ALWAYS */
    void *h = CreateFileW(path, access, 7ul, 0, disp, 0x00200080ul, 0);
    if (h == (void *)(intptr_t)-1 || h == 0) {
        return GetLastError();
    }
    int64_t off = 0;
    while (off < n) {
        unsigned long put = 0;
        unsigned long chunk = (unsigned long)(n - off > 65536 ? 65536 : n - off);
        int done = WriteFile(h, data + off, chunk, &put, 0);
        if (!done || !put || put > chunk) {
            unsigned long cause = done ? 29 /* ERROR_WRITE_FAULT */ : GetLastError();
            CloseHandle(h);
            return cause ? cause : 29;
        }
        off += (int64_t)put;
    }
    return CloseHandle(h) ? 0 : GetLastError();
}

#endif
static const char *t_hex_digits = "0123456789abcdef";

static int64_t t_sys_hex_enc(const unsigned char *in, int64_t n) {
    TWangStr *out = t_wstr_new(0, n * 2);
    char *buf = out->data;
    for (int64_t i = 0; i < n; ++i) {
        buf[i * 2] = t_hex_digits[(in[i] >> 4) & 0xF];
        buf[i * 2 + 1] = t_hex_digits[in[i] & 0xF];
    }
    buf[n * 2] = 0;
    return (intptr_t)out;
}

#if defined(_WIN32)
extern void *GetProcessHeap(void);
extern void *HeapAlloc(void *heap, unsigned long flags, uint64_t bytes);
extern void *HeapReAlloc(void *heap, unsigned long flags, void *p, uint64_t bytes);
extern int HeapFree(void *heap, unsigned long flags, void *p);

static slot_t t_sys_read_hex_limited(const TWangStr *arg, int64_t max) {
    const char *input = arg ? arg->data : "";
    if (!t_sys_cap_read) return t_sys_need(0, input);
    if (max < 0 || max > 1048576)
        return t_sys_err("InvalidLimit", "file byte limit must be 0..1048576", input);

    slot_t err = 0;
    void *h = t_sys_open_read(arg, &err);
    if (!h) return err;

    const char *kind = 0, *message = 0;
    char *hex = 0;
    void *heap = 0;
    uint64_t capacity = 0;
    /* The maximum was checked before widening and multiplying. */
    const uint64_t ceiling = (uint64_t)max * 2u + 1u;
    int64_t total = 0;


    unsigned char scratch[4096];
    while (total < max) {
        int64_t left = max - total;
        unsigned long want = (unsigned long)(left < (int64_t)sizeof(scratch) ? left : sizeof(scratch));
        unsigned long got = 0;
        if (!ReadFile(h, scratch, want, &got, 0)) {
            kind = t_sys_kind_of_error(GetLastError()); message = "bounded file read failed";
            goto finish;
        }
        if (got > want) {
            kind = "IoError"; message = "file returned an invalid read length";
            goto finish;
        }
        if (!got) break;
        // The read count is bounded by want <= max - total. Grow only after
        // reading actual bytes and keep temporary storage out of the Wang arena.
        uint64_t need = ((uint64_t)total + got) * 2u + 1u;
        if (need > capacity) {
            if (!heap) heap = GetProcessHeap();
            // Clamp before doubling. Both capacity and need are <= ceiling.
            uint64_t grow = capacity > ceiling - capacity ? ceiling : capacity * 2u;
            if (grow < need) grow = need;
            char *next = heap ? (char *)(hex ? HeapReAlloc(heap, 0, hex, grow)
                                              : HeapAlloc(heap, 0, grow)) : 0;
            if (!next) {
                kind = "IoError"; message = "bounded file buffer allocation failed";
                goto finish;
            }
            hex = next;
            capacity = grow;
        }
        for (unsigned long i = 0; i < got; ++i) {
            unsigned char value = scratch[i];
            hex[(total + i) * 2] = t_hex_digits[value >> 4];
            hex[(total + i) * 2 + 1] = t_hex_digits[value & 15];
        }
        total += got;
    }
    if (total == max) {
        unsigned long got = 0;
        if (!ReadFile(h, scratch, 1, &got, 0)) {
            kind = t_sys_kind_of_error(GetLastError()); message = "bounded file EOF probe failed";
        } else if (got) {
            kind = "LimitExceeded"; message = "file exceeds the byte limit";
        }
    }

finish:
    if (!CloseHandle(h) && !kind) {
        kind = t_sys_kind_of_error(GetLastError()); message = "bounded file close failed";
    }
    slot_t value = 0;
    if (!kind) {
        /* t_sys_str copies exactly these bytes into an owned Wang string.
         * No temporary storage is allocated at all for an empty file. */
        value = t_sys_str(hex ? hex : "", total * 2);
        if (!value) {
            kind = "IoError"; message = "bounded file result allocation failed";
        }
    }
    if (hex) HeapFree(heap, 0, hex);
    if (kind) return t_sys_err(kind, message, input);
    return t_sys_ok(value);
}
#endif

static int t_sys_hex_val(int c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

static int t_sys_hex_dec(const char *s, int64_t n, unsigned char *out) {
    if ((n & 1) != 0) {
        return -1;
    }
    for (int64_t i = 0; i < n; i += 2) {
        int hi = t_sys_hex_val((unsigned char)s[i]);
        int lo = t_sys_hex_val((unsigned char)s[i + 1]);
        if (hi < 0 || lo < 0) {
            return -1;
        }
        out[i / 2] = (unsigned char)((hi << 4) | lo);
    }
    return 0;
}

/* Only Crypto.HexDecode{,Bytes} trim their input. Keep the strict pair
 * decoder itself untrimmed for filesystem and network payloads. */
static TWangStr *t_decode_crypto_hex(const TWangStr *s) {
    const char *src = s ? s->data : "";
    int64_t begin, end;
    t_trim_bounds(src, s ? (int64_t)s->len : 0, &begin, &end);
    int64_t n = end - begin;
    if (n & 1) return 0;
    TWangStr *raw = t_wstr_new(0, n / 2);
    if (!raw) return 0;
    if (t_sys_hex_dec(src + begin, n, (unsigned char *)raw->data)) {
        t_drop_owned_string(raw);
        return 0;
    }
    return raw;
}

TWangStr *wang_hex_decode(const TWangStr *s) {
    TWangStr *raw = t_decode_crypto_hex(s);
    if (!raw) {
        const char msg[] = "crypto.hex_decode: invalid hex data";
        wang_fail(msg, sizeof(msg) - 1);
        return 0;
    }
    return t_decoded_text(raw);
}

#if defined(_WIN32)
static int64_t t_sys_now_ms(void) {
    unsigned long long ft[2];
    ft[0] = 0;
    ft[1] = 0;
    GetSystemTimeAsFileTime(ft);
    /* 100ns ticks since 1601-01-01 -> ms since 1970-01-01 */
    uint64_t ticks = (uint64_t)ft[0] | ((uint64_t)ft[1] << 32);
    if (ticks < 116444736000000000ull) {
        return 0;
    }
    return (int64_t)((ticks - 116444736000000000ull) / 10000ull);
}

/* WIN32_FILE_ATTRIBUTE_DATA: DWORDs and FILETIME pairs, with no
 * 64-bit alignment padding. A failed query never becomes a zero-byte file. */
typedef struct TSysFileData {
    unsigned long attributes, created[2], accessed[2], written[2], size_high, size_low;
} TSysFileData;
typedef char TSysFileDataSize[(sizeof(TSysFileData) == 36) ? 1 : -1];
extern int GetFileAttributesExW(const TWide *path, int level, TSysFileData *out);

static slot_t t_sys_stat_value(const TWide *path, const char *input, int follow) {
    TSysFileData info;
    if (!GetFileAttributesExW(path, 0 /* GetFileExInfoStandard */, &info))
        return t_sys_io_err(input);
    int is_dir = (info.attributes & T_FILE_ATTRIBUTE_DIRECTORY) != 0;
    int is_link = (info.attributes & T_FILE_ATTRIBUTE_REPARSE) != 0;
    if (follow && is_link)
        return t_sys_err("SandboxViolation", "cannot follow a sandbox redirect", input);
    int64_t size = is_dir || is_link ? 0 :
        (int64_t)(((uint64_t)info.size_high << 32) | info.size_low);
    uint64_t ticks = (uint64_t)info.written[0] | ((uint64_t)info.written[1] << 32);
    int64_t mtime = ticks < 116444736000000000ull ? 0 :
        (int64_t)((ticks - 116444736000000000ull) / 10000ull);
    slot_t m = (slot_t)(intptr_t)wang_map_new();
    wang_json_set(m, (slot_t)(intptr_t)t_wstr_new("size", 4), t_json_int(size));
    wang_json_set(m, (slot_t)(intptr_t)t_wstr_new("is_file", 7),
                  t_json_bool(!is_dir && !is_link));
    wang_json_set(m, (slot_t)(intptr_t)t_wstr_new("is_dir", 6), t_json_bool(is_dir));
    wang_json_set(m, (slot_t)(intptr_t)t_wstr_new("is_symlink", 10), t_json_bool(is_link));
    wang_json_set(m, (slot_t)(intptr_t)t_wstr_new("modified", 8),
                  t_json_int(mtime));
    wang_json_set(m, (slot_t)(intptr_t)t_wstr_new("permissions", 11), t_json_int(0644));
    return t_sys_ok(m);
}

/* ---- dispatch ------------------------------------------------------ */

#endif
enum {
    T_SYS_FS_NORMALIZE = 1,
    T_SYS_FS_JOIN,
    T_SYS_FS_IS_ABS,
    T_SYS_FS_ROOT,
    T_SYS_FS_SET_ROOT,
    T_SYS_FS_READ_TEXT,
    T_SYS_FS_READ_BYTES,
    T_SYS_FS_WRITE_TEXT,
    T_SYS_FS_WRITE_BYTES,
    T_SYS_FS_APPEND_TEXT,
    T_SYS_FS_WRITE_TEXT_ATOMIC,
    T_SYS_FS_OPEN_READER,
    T_SYS_FS_OPEN_WRITER,
    T_SYS_FS_OPEN_APPEND,
    T_SYS_FS_READ_CHUNK,
    T_SYS_FS_WRITE_CHUNK,
    T_SYS_FS_CLOSE,
    T_SYS_FS_STAT,
    T_SYS_FS_EXISTS,
    T_SYS_FS_MKDIR,
    T_SYS_FS_MKDIR_ALL,
    T_SYS_FS_REMOVE,
    T_SYS_FS_REMOVE_ALL,
    T_SYS_FS_RENAME,
    T_SYS_FS_COPY,
    T_SYS_FS_WALK,
    T_SYS_FS_TEMP_DIR,
    T_SYS_FS_CREATE_TEMP,
    T_SYS_FS_SYMLINK,
    T_SYS_FS_LOCK,
    T_SYS_FS_UNLOCK,
    T_SYS_FS_GRANT,
    T_SYS_FS_REVOKE,
    T_SYS_FS_CAPS,
    T_SYS_OS_ENV,
    T_SYS_OS_ENV_ALL,
    T_SYS_OS_ARGS,
    T_SYS_OS_CWD,
    T_SYS_OS_SET_CWD,
    T_SYS_OS_NOW_MS,
    T_SYS_OS_MONOTONIC_MS,
    T_SYS_OS_PLATFORM,
    T_SYS_OS_LOCALE,
    T_SYS_OS_STDIO_WRITE,
    T_SYS_OS_EXIT,
    T_SYS_NET_CONNECT,
    T_SYS_NET_LISTEN,
    T_SYS_NET_ACCEPT,
    T_SYS_NET_SEND,
    T_SYS_NET_SEND_HEX,
    T_SYS_NET_RECV,
    T_SYS_NET_RECV_HEX,
    T_SYS_NET_CLOSE,
    T_SYS_NET_SET_TIMEOUT,
    T_SYS_NET_LOCAL_ADDR,
    T_SYS_NET_PEER_ADDR,
    T_SYS_NET_UDP_BIND,
    T_SYS_NET_UDP_SEND,
    T_SYS_NET_UDP_RECV,
    T_SYS_FS_SEEK,
    T_SYS_EXEC,      /* 61: unwrapped {code,stdout,stderr} */
    T_FS_EXISTS,     /* 62: plain bool, distinct from Sys.FsExists */
    T_SYS_FS_READ_HEX_LIMITED = 64 /* 63 is the existing raw buffer read */,
    T_SYS_NET_TRY_CONNECT = 65 /* recoverable connect -> packed Result<bool,int32> */,
    T_SYS_NET_TRY_EXCHANGE = 66 /* recoverable connect+send+recv -> boxed Result<string,int32> */,
    T_SYS_NET_TRY_SEND = 67 /* recoverable send -> packed Result<int32,int32> */,
    T_SYS_NET_TRY_RECV = 68 /* recoverable receive -> boxed Result<string,int32> */,
    /* Direct legacy `Os.*` / `Fs.*` builtins: raw Wang values, trap on failure. */
    T_DIRECT_OS_PLATFORM = 217,
    T_DIRECT_OS_GETENV,
    T_DIRECT_FS_READ_TO_STRING,
    T_DIRECT_FS_WRITE_STRING,
    T_DIRECT_FS_REMOVE,
    T_DIRECT_FS_CREATE_DIR_ALL,
    T_DIRECT_FS_LIST_DIR,
    T_DIRECT_FS_CWD,
    T_DIRECT_FS_CANONICALIZE
};

static slot_t t_net_bad_window(int64_t off, int64_t len, uint64_t cap) {
    TStrBuf msg = {0};
    t_buf_puts(&msg, "recv_into range ", 16);
    t_j_write_num(&msg, off);
    t_buf_puts(&msg, "..", 2);
    /* Format the mathematical end even when the sum exceeds int64. */
    if (off >= 0 && len >= 0) {
        t_write_magnitude(&msg, (uint64_t)off + (uint64_t)len, 0);
    } else if (off < 0 && len < 0) {
        uint64_t magnitude = 0ULL - (uint64_t)off - (uint64_t)len;
        if (!magnitude) t_buf_puts(&msg, "-18446744073709551616", 21);
        else t_write_magnitude(&msg, magnitude, 1);
    } else {
        t_j_write_num(&msg, off + len);
    }
    t_buf_puts(&msg, " out of bounds (buffer length ", 30);
    t_write_magnitude(&msg, cap, 0);
    t_buf_putc(&msg, ')');
    wang_fail(msg.d, msg.len);
    t_free(msg.d);
    return 0;
}
#if defined(_WIN32)
/* ---- sockets -----------------------------------------------------------
 * `net.*` mirrors the interpreter: handles and byte counts stay integers,
 * `recv*` returns a string, and failures raise through `wang_fail` (a test
 * records the message and continues, a release build exits non-zero). No CRT:
 * winsock2 is imported directly and buffers come from the shared arena. */
extern int WSAStartup(unsigned short version, void *data);
extern int WSAGetLastError(void);
extern unsigned long long socket(int af, int type, int protocol);
extern int closesocket(unsigned long long s);
extern int connect(unsigned long long s, const void *name, int namelen);
extern int send(unsigned long long s, const char *buf, int len, int flags);
extern int recv(unsigned long long s, char *buf, int len, int flags);
extern int sendto(unsigned long long s, const char *buf, int len, int flags, const void *to, int tolen);
extern int recvfrom(unsigned long long s, char *buf, int len, int flags, void *from, int *fromlen);
extern int bind(unsigned long long s, const void *name, int namelen);
extern int listen(unsigned long long s, int backlog);
extern unsigned long long accept(unsigned long long s, void *addr, int *addrlen);
extern int setsockopt(unsigned long long s, int level, int optname, const char *optval, int optlen);
extern int getsockname(unsigned long long s, void *name, int *namelen);
extern int getpeername(unsigned long long s, void *name, int *namelen);
extern int getaddrinfo(const char *node, const char *service, const void *hints, void **res);
extern void freeaddrinfo(void *res);
extern const char *inet_ntop(int af, const void *addr, char *dst, int size);

#define T_AF_INET 2
#define T_SOCK_STREAM 1
#define T_SOCK_DGRAM 2
#define T_SOL_SOCKET 0xFFFF
#define T_SO_RCVTIMEO 0x1006
#define T_WSAEMSGSIZE 10040
#define T_NET_INVALID (~0ULL)

extern void AcquireSRWLockExclusive(void **);
extern void ReleaseSRWLockExclusive(void **);
enum TNetKind { TN_ANY, TN_LISTENER, TN_STREAM, TN_UDP };
typedef struct TNetHandle {
    struct TNetHandle *next;
    int64_t id;
    t_u64 socket;
    enum TNetKind kind;
} TNetHandle;

static void *t_net_lock;
static TNetHandle *t_net_handles;
static int64_t t_net_next;
static int t_net_ready;

static void t_net_fail(const char *what) {
    wang_fail(what, t_sys_len(what));
}

static void t_net_handle_error(int64_t id, const char *suffix) {
    TStrBuf message = {0};
    if (suffix) t_buf_puts(&message, "handle ", 7);
    else t_buf_puts(&message, "unknown network handle ", 23);
    t_j_write_num(&message, id);
    if (suffix) t_buf_puts(&message, suffix, t_sys_len(suffix));
    wang_fail(message.d, message.len);
    t_free(message.d);
}

static int t_net_init(void) {
    AcquireSRWLockExclusive(&t_net_lock);
    if (!t_net_ready) {
        unsigned char data[512];
        t_net_ready = WSAStartup((unsigned short)0x0202, data) == 0;
    }
    int ready = t_net_ready;
    ReleaseSRWLockExclusive(&t_net_lock);
    return ready ? 0 : -1;
}

static int64_t t_net_add(t_u64 socket, enum TNetKind kind) {
    TNetHandle *entry = (TNetHandle *)t_alloc(sizeof(*entry));
    if (!entry) { closesocket(socket); return -1; }
    AcquireSRWLockExclusive(&t_net_lock);
    int64_t id = ++t_net_next;
    entry->id = id;
    entry->socket = socket;
    entry->kind = kind;
    entry->next = t_net_handles;
    t_net_handles = entry;
    ReleaseSRWLockExclusive(&t_net_lock);
    return id;
}

static t_u64 t_net_lookup(int64_t id, enum TNetKind expected, enum TNetKind *actual, int trap) {
    AcquireSRWLockExclusive(&t_net_lock);
    TNetHandle *entry = t_net_handles;
    while (entry && entry->id != id) entry = entry->next;
    t_u64 socket = entry ? entry->socket : 0;
    enum TNetKind kind = entry ? entry->kind : TN_ANY;
    ReleaseSRWLockExclusive(&t_net_lock);
    if (actual) *actual = kind;
    if (!kind) {
        if (trap) t_net_handle_error(id, 0);
    } else if (expected && kind != expected) {
        if (trap)
            t_net_handle_error(id, expected == TN_STREAM ? " is not a TCP stream" :
                expected == TN_LISTENER ? " is not a TCP listener" : " is not a UDP socket");
        return 0;
    }
    return socket;
}

static void t_net_drop(int64_t id) {
    AcquireSRWLockExclusive(&t_net_lock);
    TNetHandle **link = &t_net_handles;
    while (*link && (*link)->id != id) link = &(*link)->next;
    TNetHandle *entry = *link;
    if (entry) *link = entry->next;
    ReleaseSRWLockExclusive(&t_net_lock);
    if (!entry) { t_net_handle_error(id, 0); return; }
    closesocket(entry->socket);
    t_free(entry);
}

/* Splits the interpreter's `host:port` form. IPv6 literals are not part of the
 * current `net.*` contract in either backend, so the last colon wins. */
static int t_net_split(const char *spec, char *host, int hcap, char *port, int pcap) {
    int n = (int)t_sys_len(spec);
    int cut = -1;
    for (int i = 0; i < n; ++i) {
        if (spec[i] == ':') {
            cut = i;
        }
    }
    if (cut <= 0 || cut >= n - 1) {
        return -1;
    }
    int hl = cut;
    if (hl >= hcap) {
        hl = hcap - 1;
    }
    for (int i = 0; i < hl; ++i) {
        host[i] = spec[i];
    }
    host[hl] = 0;
    int pl = n - cut - 1;
    if (pl >= pcap) {
        pl = pcap - 1;
    }
    for (int i = 0; i < pl; ++i) {
        port[i] = spec[cut + 1 + i];
    }
    port[pl] = 0;
    return 0;
}

/* Resolves to a sockaddr_in (16 bytes) using getaddrinfo, which keeps hostname
 * connects working exactly like the interpreter's ToSocketAddrs path. */
static int t_net_resolve(const char *spec, int socktype, char *addr_out, int *len_out) {
    char host[256];
    char port[16];
    if (t_net_split(spec, host, 256, port, 16) != 0) {
        return -1;
    }
    unsigned char hints[48];
    for (int i = 0; i < 48; ++i) {
        hints[i] = 0;
    }
    *(int *)(hints + 4) = T_AF_INET;
    *(int *)(hints + 8) = socktype;
    void *res = 0;
    if (getaddrinfo(host, port, hints, &res) != 0 || res == 0) {
        return -1;
    }
    int alen = *(int *)((char *)res + 16);
    void *sa = *(void **)((char *)res + 32);
    if (sa == 0 || alen <= 0) {
        freeaddrinfo(res);
        return -1;
    }
    if (alen > 16) {
        alen = 16;
    }
    for (int i = 0; i < alen; ++i) {
        addr_out[i] = ((char *)sa)[i];
    }
    *len_out = alen;
    freeaddrinfo(res);
    return 0;
}

static slot_t t_net_addr_str(unsigned long long s, int peer) {
    char sa[16];
    for (int i = 0; i < 16; ++i) {
        sa[i] = 0;
    }
    int len = 16;
    int rc = peer ? getpeername(s, sa, &len) : getsockname(s, sa, &len);
    if (rc != 0) {
        t_net_fail(peer ? "net: peer_addr failed" : "net: local_addr failed");
        return 0;
    }
    char ip[46];
    if (inet_ntop(T_AF_INET, sa + 4, ip, 46) == 0) {
        t_net_fail("net: inet_ntop failed");
        return 0;
    }
    int plen = (int)(unsigned char)sa[2] * 256 + (int)(unsigned char)sa[3];
    char out[64];
    int n = 0;
    while (ip[n] != 0 && n < 46) {
        out[n] = ip[n];
        ++n;
    }
    out[n++] = ':';
    char digits[8];
    int m = 0;
    if (plen == 0) {
        digits[m++] = '0';
    }
    while (plen > 0) {
        digits[m++] = (char)('0' + (plen % 10));
        plen /= 10;
    }
    while (m > 0) {
        out[n++] = digits[--m];
    }
    return (slot_t)t_sys_str(out, (int64_t)n);
}

static int t_net_space(char c) {
    return c == ' ' || (c >= '\t' && c <= '\r');
}

static char *t_net_hex_decode(const char *src, int64_t *len) {
    int64_t n = *len;
    while (n && t_net_space(*src)) { ++src; --n; }
    while (n && t_net_space(src[n - 1])) --n;
    unsigned char *out = (unsigned char *)t_alloc((t_u64)(n / 2 + 1));
    if (!out) return 0;
    if (t_sys_hex_dec(src, n, out)) { t_free(out); return 0; }
    *len = n / 2;
    return (char *)out;
}

#endif /* _WIN32 sockets */

#if defined(_WIN32)
slot_t wang_win_net(int64_t op, slot_t a, slot_t b, slot_t c);
int64_t wang_result_new(int64_t tag, slot_t payload);
#endif
#include "server_runtime.inc"
#include "ownership_runtime.inc"

static slot_t t_exec_result(int64_t code, slot_t out, slot_t err) {
    int64_t m = wang_map_new();
    wang_json_set(m, t_sys_str("code", 4), t_json_int(code));
    wang_json_set(m, t_sys_str("stdout", 6), out);
    wang_json_set(m, t_sys_str("stderr", 6), err);
    return (slot_t)m;
}

#if defined(_WIN32)
static t_sys_wstr *t_sys_arg_str(slot_t a) { return (t_sys_wstr *)(intptr_t)a; }

/* std.sync bridge: wrap plain sync_runtime.c results in sys envelopes. */
slot_t wang_win_sync(int64_t op, slot_t a, slot_t b, slot_t c) {
    int64_t ai = (int64_t)a;
    int64_t bi = (int64_t)b;
    int64_t ci = (int64_t)c;
    switch (op) {
        case 100: return t_sys_ok(t_json_int(syncrt_mutex_new()));
        case 101: return t_sys_ok(t_json_bool(syncrt_mutex_lock(ai, bi)));
        case 102: syncrt_mutex_unlock(ai); return t_sys_ok(0);
        case 103: return t_sys_ok(t_json_int(syncrt_rwlock_new()));
        case 104: return t_sys_ok(t_json_bool(syncrt_rlock(ai, bi)));
        case 105: return t_sys_ok(t_json_bool(syncrt_wlock(ai, bi)));
        case 106: syncrt_runlock(ai); return t_sys_ok(0);
        case 107: syncrt_wunlock(ai); return t_sys_ok(0);
        case 108: return t_sys_ok(t_json_int(syncrt_sem_new(ai)));
        case 109: return t_sys_ok(t_json_bool(syncrt_sem_acquire(ai, bi)));
        case 110: syncrt_sem_release(ai, bi); return t_sys_ok(0);
        case 111: return t_sys_ok(t_json_int(syncrt_cond_new()));
        case 112: case 113: case 114: {
            int result = op == 112 ? syncrt_cond_wait(ai, bi, ci)
                       : op == 113 ? syncrt_cond_signal(ai) : syncrt_cond_broadcast(ai);
            if (result < 0) return t_sys_err("InvalidState", "invalid condition or mutex", "");
            return t_sys_ok(op == 112 ? t_json_bool(result) : 0);
        }
        case 115: return t_sys_ok(t_json_int(syncrt_once_new()));
        case 116: return t_sys_ok(t_json_bool(syncrt_once_enter(ai)));
        case 117: return t_sys_ok(t_json_bool(syncrt_once_done(ai)));
        case 118: return t_sys_ok(t_json_int(syncrt_wg_new()));
        case 119: syncrt_wg_add(ai, bi); return t_sys_ok(0);
        case 120: syncrt_wg_done(ai); return t_sys_ok(0);
        case 121: return t_sys_ok(t_json_bool(syncrt_wg_wait(ai, bi)));
        case 122: return t_sys_ok(t_json_int(syncrt_barrier_new(ai)));
        case 123: return t_sys_ok(t_json_int(syncrt_barrier_wait(ai, bi)));
        case 124: return t_sys_ok(t_json_int(syncrt_atom_i64_new(ai)));
        case 130: return t_sys_ok(t_json_int(syncrt_atom_bool_new(ai)));
        default: return t_sys_err("InvalidState", "unknown sync operation", "");
    }
}

/* Codes must match syncrt_atom_order in the Windows atomic runtime. Compare
 * explicit lengths: a trailing zero byte is not part of any order name. */
#if defined(WANG_FREESTANDING)
extern int memcmp(const void *a, const void *b, size_t len);
#endif
static int t_win_atomic_order(slot_t raw) {
    static const struct { const char *name; size_t len; } names[] = {
        { "relaxed", 7 }, { "acquire", 7 }, { "release", 7 },
        { "acq_rel", 7 }, { "seq_cst", 7 }
    };
    const t_sys_wstr *s = t_sys_arg_str(raw);
    if (s != 0 && s->data != 0) {
        for (int i = 0; i < (int)(sizeof(names) / sizeof(names[0])); ++i) {
            if (s->len == names[i].len && memcmp(s->data, names[i].name, s->len) == 0) {
                return i;
            }
        }
    }
    return -1;
}

/* Separate private bridge because CAS has four operands. The generic syscall
 * ABI and the hosted POSIX bridge do not change. */
slot_t wang_win_atomic(int64_t op, slot_t id, slot_t a, slot_t b, slot_t raw_order) {
    int order = t_win_atomic_order(raw_order);
    switch (op) {
        case 125: case 131:
            if (order < 0 || order == 2 || order == 3) {
                return t_sys_err("InvalidArgument", "invalid memory order for atomic load", "");
            }
            break;
        case 126: case 132:
            if (order < 0 || order == 1 || order == 3) {
                return t_sys_err("InvalidArgument", "invalid memory order for atomic store", "");
            }
            break;
        case 127: case 128: case 129: case 133:
            if (order < 0) {
                return t_sys_err("InvalidArgument", "invalid memory order for atomic read-modify-write", "");
            }
            break;
        default: return t_sys_err("InvalidState", "unknown atomic operation", "");
    }
    uint64_t result = 0;
    if (!syncrt_atom_ordered((int)op, id, (uint64_t)a, (uint64_t)b, order, &result)) {
        return t_sys_err("InvalidState", "unknown atomic handle", "");
    }
    switch (op) {
        case 126: case 132: return t_sys_ok(0);
        case 125: case 127: case 128: return t_sys_ok(t_json_int((int64_t)result));
        default: return t_sys_ok(t_json_bool(result != 0));
    }
}

#if defined(_WIN32)
/* ---- process exec -----------------------------------------------------
 * sys.exec(program, argv, cwd) mirrors the interpreter return shape: a bare
 * { code, stdout, stderr } object, NOT the ok/value envelope, because the
 * stdlib os.exec wrapper forwards it unchanged. argv is a List<string> handle.
 * The child gets CREATE_NO_WINDOW and piped stdout/stderr; both pipes are
 * drained while the process runs so a chatty child cannot deadlock us. */

/* Reject embedded NULs rather than silently truncating a path or argument. */
static TWide *t_sys_wide(const char *s, int64_t n) {
    if (!s || n <= 0 || n > 4 * 32767) return 0;
    for (int64_t i = 0; i < n; ++i) if (!s[i]) return 0;
    int chars = MultiByteToWideChar(65001, 8, s, (int)n, 0, 0);
    if (!chars || chars >= 32767) return 0;
    TWide *w = (TWide *)t_alloc((chars + 1) * sizeof(TWide));
    if (!w) return 0;
    if (MultiByteToWideChar(65001, 8, s, (int)n, w, chars) != chars) {
        t_free(w);
        return 0;
    }
    w[chars] = 0;
    return w;
}

/* Legacy Fs.Exists uses Path::exists on the process path. Do not route the
 * sandboxed fs.exists wrapper here: it needs Sys.FsExists and its envelope. */
static int t_fs_exists(const TWangStr *s) {
    TWide *path = s ? t_sys_wide(s->data, (int64_t)s->len) : 0;
    if (!path) return 0;
    for (int i = 0; path[i]; ++i) if (path[i] == '/') path[i] = '\\';
    unsigned long attrs = GetFileAttributesW(path);
    int found = attrs != T_INVALID_ATTRIBUTES;
    if (found && (attrs & T_FILE_ATTRIBUTE_REPARSE)) {
        /* Directory entries also exist for broken links; follow the target. */
        void *h = CreateFileW(path, 0, 7, 0, 3, 0x02000000 /* BACKUP_SEMANTICS */, 0);
        found = h != (void *)(intptr_t)-1;
        if (found) CloseHandle(h);
    }
    t_free(path);
    return found;
}

typedef struct {
    unsigned long cb;
    TWide *lpReserved, *lpDesktop, *lpTitle;
    unsigned long dwX, dwY, dwXSize, dwYSize, dwXCountChars, dwYCountChars;
    unsigned long dwFillAttribute, dwFlags;
    unsigned short wShowWindow, cbReserved2;
    unsigned char *lpReserved2;
    void *hStdInput, *hStdOutput, *hStdError;
    void *attributes;
} TStartupInfoExW;

typedef struct {
    void *hProcess, *hThread;
    unsigned long dwProcessId, dwThreadId;
} TProcessInfo;

typedef struct {
    unsigned long nLength;
    void *lpSecurityDescriptor;
    int bInheritHandle;
} TSecAttr;

extern int CreatePipe(void **readp, void **writep, TSecAttr *sa, unsigned long size);
extern int SetHandleInformation(void *h, unsigned long mask, unsigned long flags);
extern int InitializeProcThreadAttributeList(void *list, unsigned long count, unsigned long flags, t_u64 *size);
extern int UpdateProcThreadAttribute(void *list, unsigned long flags, t_u64 key,
                                     void *value, t_u64 size, void *prev, t_u64 *len);
extern void DeleteProcThreadAttributeList(void *list);
extern int CreateProcessW(const TWide *app, TWide *cmd, void *psec, void *tsec, int inherit,
                          unsigned long flags, void *env, const TWide *cwd,
                          TStartupInfoExW *si, TProcessInfo *pi);
extern int PeekNamedPipe(void *h, void *buf, unsigned long n, unsigned long *read,
                         unsigned long *avail, unsigned long *left);
extern int GetExitCodeProcess(void *h, unsigned long *code);

#define T_EXEC_MAX (16 * 1024 * 1024)
typedef struct {
    char *data;
    int64_t len, cap;
    int failed;
} TExecBuf;

static void t_exec_add(TExecBuf *b, const char *src, int64_t n) {
    if (n <= 0 || b->failed) return;
    if (n > T_EXEC_MAX - b->len) {
        b->failed = 1;
        return;
    }
    if (b->len + n > b->cap) {
        int64_t cap = b->cap ? b->cap : 256;
        while (b->len + n > cap) cap *= 2;
        char *nd = (char *)t_alloc((t_u64)cap);
        if (!nd) {
            b->failed = 1;
            return;
        }
        t_copy(nd, b->data, (t_u64)b->len);
        t_free(b->data);
        b->data = nd;
        b->cap = cap;
    }
    t_copy(b->data + b->len, src, (t_u64)n);
    b->len += n;
}

/* Microsoft CRT rules: double a backslash run only before a quote or the
 * closing delimiter. A literal quote also needs one escaping backslash.
 * argv[0] follows separate rules; quotes are not legal in an image path. */
static int t_exec_quote(TExecBuf *cmd, const TWangStr *arg, int image) {
    if (!arg || arg->len > 4 * 32767 || cmd->len > 4 * 32767) return 0;
    const char *s = arg->data;
    int64_t n = (int64_t)arg->len;
    if (image && (!n || s[n-1] == ' ' || s[n-1] == '.')) return 0;
    if (image && n >= 4 && (t_sys_eq_ci(s+n-4, ".cmd", 4) || t_sys_eq_ci(s+n-4, ".bat", 4))) {
        return 0; /* shell scripts do not obey CRT argument quoting */
    }
    if (!image) t_exec_add(cmd, " ", 1);
    t_exec_add(cmd, "\"", 1);
    int64_t slashes = 0;
    for (int64_t i = 0; i < n; ++i) {
        if (!s[i] || (image && s[i] == '"')) return 0;
        if (s[i] == '"') {
            t_exec_add(cmd, s + i - slashes, slashes);
            t_exec_add(cmd, "\\", 1);
        }
        t_exec_add(cmd, s + i, 1);
        slashes = s[i] == '\\' ? slashes + 1 : 0;
    }
    if (!image && slashes) t_exec_add(cmd, s + n - slashes, slashes);
    t_exec_add(cmd, "\"", 1);
    return !cmd->failed;
}

/* Capture with explicit byte counts (including embedded NULs). For invalid
 * UTF-8 use Windows' replacement-character decoding, never the ANSI code page. */
static slot_t t_exec_text(TExecBuf *b) {
    if (!b->len || MultiByteToWideChar(65001, 8, b->data, (int)b->len, 0, 0)) {
        return t_sys_str(b->data, b->len);
    }
    int chars = MultiByteToWideChar(65001, 0, b->data, (int)b->len, 0, 0);
    TWide *wide = (TWide *)t_alloc((t_u64)chars * sizeof(TWide));
    if (!chars || !wide || !MultiByteToWideChar(65001, 0, b->data, (int)b->len, wide, chars)) {
        t_free(wide);
        return 0;
    }
    int n = WideCharToMultiByte(65001, 0, wide, chars, 0, 0, 0, 0);
    TWangStr *s = t_wstr_new(0, n);
    int ok = n && s && WideCharToMultiByte(65001, 0, wide, chars, s->data, n, 0, 0) == n;
    t_free(wide);
    return ok ? (slot_t)(intptr_t)s : 0;
}

/* Read at most one block per turn to avoid starving the other pipe. Continue
 * draining both after overflow so a full pipe cannot block the child forever. */
static int t_exec_drain(void *h, TExecBuf *b) {
    char tmp[4096];
    unsigned long avail = 0, got = 0;
    if (!PeekNamedPipe(h, 0, 0, 0, &avail, 0)) {
        if (GetLastError() != 109 /* ERROR_BROKEN_PIPE */) b->failed = 1;
        return 0;
    }
    if (!avail) return 0;
    if (avail > sizeof(tmp)) avail = sizeof(tmp);
    if (!ReadFile(h, tmp, avail, &got, 0) || !got) {
        b->failed = 1;
        return 0;
    }
    t_exec_add(b, tmp, got);
    return 1;
}

static int t_exec_pipe(void **readp, void **writep, TSecAttr *sa) {
    return CreatePipe(readp, writep, sa, 0) && SetHandleInformation(*readp, 1, 0);
}

static slot_t t_sys_exec(slot_t a, slot_t b, slot_t c) {
    TWangStr *cwd = t_sys_arg_str(c);
    TExecBuf cmd = {0}, out = {0}, err = {0};
    TSecAttr sa = {sizeof(sa), 0, 1};
    TStartupInfoExW si = {0};
    TProcessInfo pi = {0};
    TWide *line = 0, *wd = 0;
    void *out_rd = 0, *err_rd = 0;
    void *handles[3] = {0};
    t_u64 size = 0;
    int attrs_ready = 0;
    unsigned long code = 0;
    slot_t stdout_text = 0, stderr_text = 0;
    const char *failure = "sys.exec: invalid program, argv or cwd";

    if (!t_exec_quote(&cmd, t_sys_arg_str(a), 1)) goto cleanup;
    int64_t argc = wang_list_len(b);
    for (int64_t i = 0; i < argc; ++i) {
        if (!t_exec_quote(&cmd, t_sys_arg_str(wang_list_get(b, i)), 0)) goto cleanup;
    }
    line = t_sys_wide(cmd.data, cmd.len);
    if (!line) goto cleanup;
    if (cwd && cwd->len) {
        wd = t_sys_wide(cwd->data, (int64_t)cwd->len);
        if (!wd) goto cleanup;
    }

    failure = "sys.exec: pipe or handle setup failed";
    if (!t_exec_pipe(&out_rd, &handles[1], &sa) || !t_exec_pipe(&err_rd, &handles[2], &sa)) goto cleanup;
    handles[0] = CreateFileA("NUL", 0x80000000, 3, &sa, 3, 0, 0);
    if (handles[0] == (void *)(intptr_t)-1) goto cleanup;
    si.cb = sizeof(si);
    si.dwFlags = 0x100; /* STARTF_USESTDHANDLES */
    si.hStdInput = handles[0];
    si.hStdOutput = handles[1];
    si.hStdError = handles[2];
    /* In concurrent tests only these three handles may reach this child. */
    InitializeProcThreadAttributeList(0, 1, 0, &size);
    if (!size || !(si.attributes = t_alloc(size))) goto cleanup;
    attrs_ready = InitializeProcThreadAttributeList(si.attributes, 1, 0, &size);
    if (!attrs_ready || !UpdateProcThreadAttribute(si.attributes, 0, 0x20002 /* HANDLE_LIST */,
                                                   handles, sizeof(handles), 0, 0)) goto cleanup;
    failure = "sys.exec: CreateProcessW failed";
    if (!CreateProcessW(0, line, 0, 0, 1, 0x08080000 /* NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT */,
                        0, wd, &si, &pi)) goto cleanup;
    for (int i = 0; i < 3; ++i) {
        CloseHandle(handles[i]);
        handles[i] = 0;
    }

    failure = "sys.exec: process wait failed";
    for (;;) {
        int progress = t_exec_drain(out_rd, &out);
        progress |= t_exec_drain(err_rd, &err);
        if (progress) continue;
        unsigned long result = WaitForSingleObject(pi.hProcess, 1);
        if (result == 0) break;
        if (result != 258 /* WAIT_TIMEOUT */) goto cleanup;
    }
    while (t_exec_drain(out_rd, &out)) {}
    while (t_exec_drain(err_rd, &err)) {}
    if (!GetExitCodeProcess(pi.hProcess, &code)) goto cleanup;
    failure = "sys.exec: pipe read failed or output exceeded 16 MiB per stream";
    if (out.failed || err.failed) goto cleanup;
    stdout_text = t_exec_text(&out);
    stderr_text = t_exec_text(&err);
    if (stdout_text && stderr_text) failure = 0;

cleanup:
    if (attrs_ready) DeleteProcThreadAttributeList(si.attributes);
    t_free(si.attributes);
    if (pi.hThread) CloseHandle(pi.hThread);
    if (pi.hProcess) CloseHandle(pi.hProcess);
    for (int i = 0; i < 3; ++i) {
        if (handles[i] && handles[i] != (void *)(intptr_t)-1) CloseHandle(handles[i]);
    }
    if (out_rd) CloseHandle(out_rd);
    if (err_rd) CloseHandle(err_rd);
    t_free(line);
    t_free(wd);
    t_free(cmd.data);
    t_free(out.data);
    t_free(err.data);
    if (failure) return t_exec_result(-1, t_sys_str("", 0), t_sys_str(failure, t_sys_len(failure)));
    return t_exec_result((int64_t)(long)code, stdout_text, stderr_text);
}
#endif

/* Each exported operation domain is its own link root. Do not route
 * through an umbrella dispatcher: that retains every branch and DLL. */
slot_t wang_win_exec(int64_t op, slot_t a, slot_t b, slot_t c) {
    (void)op;
    return t_sys_exec(a, b, c);
}

/* One parent-creation path for mkdir_all and same-directory atomic writes.
 * The wide path is already normalized, checked and rooted. */
static slot_t t_sys_directories(TSysLocalPath *local, int include_leaf, const char *raw) {
    const char *root = t_sys_root_ptr();
    int units = MultiByteToWideChar(65001, 8, root, -1, 0, 0);
    if (units <= 0) return t_sys_err("InvalidPath", "invalid root", raw);
    int at = 4 + units - 1;
    TWide *wide = local->wide;
    if (at >= local->length)
        return include_leaf ? 0 : t_sys_err("InvalidPath", "destination needs a file name", raw);
    if (wide[at] == '\\') ++at;
    for (int i = at; i < local->length + include_leaf; ++i) {
        if (wide[i] && wide[i] != '\\') continue;
        TWide saved = wide[i];
        wide[i] = 0;
        unsigned long attrs = GetFileAttributesW(wide);
        if (attrs == T_INVALID_ATTRIBUTES) {
            unsigned long cause = GetLastError();
            if ((cause == 2 || cause == 3) &&
                (CreateDirectoryW(wide, 0) || GetLastError() == 183)) {
                attrs = GetFileAttributesW(wide);
            }
        }
        wide[i] = saved;
        if (attrs == T_INVALID_ATTRIBUTES) return t_sys_io_err(raw);
        if (attrs & T_FILE_ATTRIBUTE_REPARSE)
            return t_sys_err("SandboxViolation", "cannot create through a redirect", raw);
        if (!(attrs & T_FILE_ATTRIBUTE_DIRECTORY))
            return t_sys_err("AlreadyExists", "directory path is a file", raw);
    }
    return 0;
}

/* Win64 FILE_RENAME_INFO for FileRenameInfo (3). The name is variable,
 * length counts bytes without NUL, and RootDirectory stays null. */
typedef struct TSysRenameInfo {
    unsigned long replace;
    void *root;
    unsigned long bytes;
    TWide name[];
} TSysRenameInfo;

extern int FlushFileBuffers(void *h);
extern int SetFileInformationByHandle(void *h, int kind, void *info, unsigned long size);

/* A name is not proof of ownership. Mark only this new file for deletion
 * while its exclusive handle is still open. Never unlink a path on failure. */
static slot_t t_sys_abort_atomic(void *h, const char *raw, unsigned long cause) {
    unsigned char remove = 1; /* FILE_DISPOSITION_INFO.DeleteFile */
    int marked = SetFileInformationByHandle(h, 4 /* FileDispositionInfo */, &remove, sizeof(remove));
    int closed = CloseHandle(h);
    const char *message = marked && closed ? "atomic replacement failed"
        : "atomic replacement failed; staging cleanup uncertain";
    return t_sys_err(t_sys_kind_of_error(cause), message, raw);
}

/* Keep CREATE_NEW and the same open handle until replacement. Never use
 * a name-based delete for an unsuccessful stage. */
static slot_t t_sys_commit_atomic(const char *raw, TWide *stage, int digit,
                                   TSysRenameInfo *target, unsigned long info_size,
                                   const char *text, int64_t size) {
    void *h = 0;
    for (int i = 0; i < 16; ++i) {
        stage[digit] = "0123456789abcdef"[i];
        h = CreateFileW(stage, 0x40010000ul /* GENERIC_WRITE | DELETE */, 0, 0,
                        1ul /* CREATE_NEW */, 0x80ul, 0);
        if (h && h != (void *)(intptr_t)-1) break;
        unsigned long cause = GetLastError();
        if (cause != 80 && cause != 183)
            return t_sys_err(t_sys_kind_of_error(cause), "cannot stage atomic write", raw);
        h = 0;
    }
    if (!h) return t_sys_err("AlreadyExists", "atomic staging names occupied", raw);

    for (int64_t pos = 0; pos < size; ) {
        unsigned long chunk = size - pos > 65536 ? 65536ul : (unsigned long)(size - pos);
        unsigned long wrote = 0;
        if (!WriteFile(h, text + pos, chunk, &wrote, 0))
            return t_sys_abort_atomic(h, raw, GetLastError());
        if (!wrote || wrote > chunk)
            return t_sys_abort_atomic(h, raw, 29 /* ERROR_WRITE_FAULT */);
        pos += wrote;
    }
    if (!FlushFileBuffers(h)) return t_sys_abort_atomic(h, raw, GetLastError());
    if (!SetFileInformationByHandle(h, 3 /* FileRenameInfo */, target, info_size))
        return t_sys_abort_atomic(h, raw, GetLastError());

    /* Committed: a cleanup error must not erase or retry the replacement. */
    if (!CloseHandle(h))
        return t_sys_err("IoError", "atomic replacement committed; close failed", raw);
    return t_sys_ok(0);
}

static slot_t t_sys_write_atomic(const char *raw, TSysLocalPath *local, const char *text, int64_t size) {
    int n = local->length, leaf = n;
    while (leaf > 0 && local->wide[leaf - 1] != '\\') --leaf;
    if (leaf == n) return t_sys_err("InvalidPath", "missing atomic destination", raw);
    /* Preserve the 16 established collision names on ordinary paths.
     * At a full component, choose a bounded, independent sibling instead.
     * Use a shorter spelling near the total path limit. The stage and
     * the destination must always have different component lengths. */
    int suffix = n;
    const char *end = ".tmp-00";
    int extra = 7;
    if (n - leaf > 248 || n + extra >= T_SYS_WIN_UNITS) {
        suffix = leaf;
        if (n - leaf <= extra || suffix + extra >= T_SYS_WIN_UNITS) {
            end = ".w0"; extra = 3;
            if (n - leaf == 3) { end = ".0"; extra = 2; }
        }
    }
    int staged = suffix + extra;
    if (staged >= T_SYS_WIN_UNITS || staged == n)
        return t_sys_err("InvalidPath", "no room for atomic staging name", raw);
    unsigned long info_size = (unsigned long)(sizeof(TSysRenameInfo) + (n + 1) * sizeof(TWide));
    t_u64 bytes = info_size + (t_u64)(staged + 1) * sizeof(TWide);
    uint64_t small[272];
    void *block = bytes <= sizeof(small) ? (void *)small : t_alloc(bytes);
    if (!block) return t_sys_err("IoError", "atomic path allocation failed", raw);
    TSysRenameInfo *target = (TSysRenameInfo *)block;
    t_zero(target, info_size);
    target->replace = 1;
    target->bytes = (unsigned long)(n * sizeof(TWide));
    t_copy(target->name, local->wide, target->bytes);
    TWide *stage = (TWide *)((char *)block + info_size);
    t_copy(stage, local->wide, (t_u64)suffix * sizeof(TWide));
    for (int i = 0; i <= extra; ++i) stage[suffix + i] = (TWide)end[i];
    slot_t result = t_sys_directories(local, 0, raw);
    if (!result) result = t_sys_commit_atomic(raw, stage, staged - 1, target, info_size, text, size);
    if (block != small) t_free(block);
    return result;
}

/* One bounded, non-recursive inventory for walking and removal. A reparse
 * point can appear as a leaf but is never a directory to descend into. */
typedef struct TWalkFindData {
    unsigned long attrs, times_and_sizes[10]; /* WIN32_FIND_DATAW: name at byte 44 */
    TWide name[260], alternate[14];
} TWalkFindData;

extern void *FindFirstFileW(const TWide *spec, TWalkFindData *data);
extern int FindNextFileW(void *h, TWalkFindData *data);

enum { T_WALK_ROWS = 1048576, T_WALK_BYTES = 64 * 1024 * 1024 };

typedef struct TWalkRow {
    TWangStr *name;
    int descend;
} TWalkRow;

typedef struct TWalkScan {
    void *heap;
    TWalkRow *rows;
    int len, cap, bytes;
    TWide *path;
    int capacity;
    TWide small[512];
} TWalkScan;

/* Return an error kind or null. The parent is a separately owned string,
 * never a pointer into the vector that HeapReAlloc may move. */
static const char *t_walk_add(TWalkScan *scan, const TWangStr *parent,
                              const TWalkFindData *entry, int base) {
    const TWide *name = entry->name;
    int n = 0;
    while (n < 260 && name[n]) ++n;
    if (!n || n == 260) return "InvalidPath";
    if (name[0] == '.' && (n == 1 || (n == 2 && name[1] == '.'))) return 0;
    if (n > 255 || base + n >= T_SYS_WIN_UNITS) return "InvalidPath";
    if (scan->len >= T_WALK_ROWS) return "IoError";
    int descend = (entry->attrs & T_FILE_ATTRIBUTE_DIRECTORY) &&
                  !(entry->attrs & T_FILE_ATTRIBUTE_REPARSE);
    /* Do not re-open an ambiguously normalized directory name. */
    if (descend && (name[n - 1] == '.' || name[n - 1] == ' ')) return "InvalidPath";
    for (int i = 0; i < n; ++i) {
        if (name[i] == '\\' || name[i] == '/' || name[i] == ':') return "InvalidPath";
    }
    char utf8[3 * 260]; /* each valid UTF-16 unit contributes at most three bytes */
    int bytes = WideCharToMultiByte(65001, 0x80 /* WC_ERR_INVALID_CHARS */, name, n,
                                    utf8, sizeof(utf8), 0, 0);
    if (bytes <= 0) return "InvalidPath";
    int prefix = parent ? (int)parent->len + 1 : 0;
    if (prefix > T_WALK_BYTES - scan->bytes ||
        bytes > T_WALK_BYTES - scan->bytes - prefix) return "IoError";

    if (scan->len == scan->cap) {
        int cap = scan->cap ? 2 * scan->cap : 16; /* bounded power of two */
        uint64_t size = (uint64_t)cap * sizeof(TWalkRow);
        void *next = scan->rows ? HeapReAlloc(scan->heap, 0, scan->rows, size)
                                : HeapAlloc(scan->heap, 0, size);
        if (!next) return "IoError";
        scan->rows = (TWalkRow *)next;
        scan->cap = cap;
    }
    TWangStr *rel = t_wstr_new(0, prefix + bytes);
    if (!rel) return "IoError";
    if (parent) {
        t_copy(rel->data, parent->data, parent->len);
        rel->data[prefix - 1] = '/';
    }
    t_copy(rel->data + prefix, utf8, bytes);
    scan->rows[scan->len].name = rel;
    scan->rows[scan->len].descend = descend;
    ++scan->len;
    scan->bytes += prefix + bytes;
    return 0;
}

/* One scratch allocation class for each maximum depth reached. Rebuild
 * from the immutable root before every OS call, including sibling removal. */
static const char *t_walk_path(TWalkScan *scan, const TSysLocalPath *root,
                               const TWangStr *child, int wildcard, int *length) {
    int n = root->length;
    int units = 0;
    if (child) {
        units = MultiByteToWideChar(65001, 8, child->data, (int)child->len, 0, 0);
        if (units < 1) return "InvalidPath";
    }
    int sep = root->wide[n - 1] != '\\';
    int need = n + (child ? sep + units : 0) + (wildcard ? 2 : 0) + 1;
    if (need > T_SYS_WIN_UNITS) return "InvalidPath";
    if (scan->capacity < need) {
        int capacity = scan->capacity;
        while (capacity < need) capacity *= 2;
        if (capacity > T_SYS_WIN_UNITS) capacity = T_SYS_WIN_UNITS;
        TWide *new_path = (TWide *)t_alloc((t_u64)capacity * sizeof(TWide));
        if (!new_path) return "IoError";
        if (scan->path != scan->small) t_free(scan->path);
        scan->path = new_path;
        scan->capacity = capacity;
    }
    TWide *path = scan->path;
    t_copy(path, root->wide, (t_u64)n * sizeof(TWide));
    if (child) {
        if (sep) path[n++] = '\\';
        if (MultiByteToWideChar(65001, 8, child->data, (int)child->len, path + n, units) != units)
            return "InvalidPath";
        for (int i = n; i < n + units; ++i) {
            if (path[i] == '/') path[i] = '\\';
        }
        n += units;
    }
    path[n] = 0;
    /* A directory may have changed since enumeration. Never intentionally
     * traverse a replacement reparse point. No concurrent-writer guarantee. */
    for (int i = 7; i < n; ++i) {
        if (path[i] != '\\') continue;
        path[i] = 0;
        unsigned long attrs = GetFileAttributesW(path);
        path[i] = '\\';
        if (attrs == T_INVALID_ATTRIBUTES) return t_sys_kind_of_error(GetLastError());
        if (attrs & T_FILE_ATTRIBUTE_REPARSE) return "SandboxViolation";
        if (!(attrs & T_FILE_ATTRIBUTE_DIRECTORY)) return "InvalidPath";
    }
    *length = n;
    return 0;
}

/* At most one live search. A failed next/close must not publish a partial
 * list or begin removal. Only an existing, plain, empty directory is empty. */
static const char *t_walk_dir(TWalkScan *scan, const TSysLocalPath *root, const TWangStr *parent) {
    int n;
    const char *kind = t_walk_path(scan, root, parent, 1, &n);
    if (kind) return kind;
    TWide *path = scan->path;
    unsigned long attrs = GetFileAttributesW(path);
    if (attrs == T_INVALID_ATTRIBUTES) return t_sys_kind_of_error(GetLastError());
    if (attrs & T_FILE_ATTRIBUTE_REPARSE) return "SandboxViolation";
    if (!(attrs & T_FILE_ATTRIBUTE_DIRECTORY)) return "IoError";
    if (path[n - 1] != '\\') path[n++] = '\\';
    path[n] = '*';
    path[n + 1] = 0;
    TWalkFindData entry;
    void *h = FindFirstFileW(path, &entry);
    if (!h || h == (void *)(intptr_t)-1) {
        unsigned long code = GetLastError();
        if (code == 2) {
            path[n] = 0;
            unsigned long check = GetFileAttributesW(path);
            if (check != T_INVALID_ATTRIBUTES && (check & T_FILE_ATTRIBUTE_DIRECTORY) &&
                !(check & T_FILE_ATTRIBUTE_REPARSE)) return 0;
        }
        return t_sys_kind_of_error(code);
    }
    for (;;) {
        kind = t_walk_add(scan, parent, &entry, n);
        if (kind) break;
        if (!FindNextFileW(h, &entry)) {
            unsigned long cause = GetLastError();
            if (cause != 18 /* ERROR_NO_MORE_FILES */) kind = t_sys_kind_of_error(cause);
            break;
        }
    }
    if (!FindClose(h) && !kind) kind = t_sys_kind_of_error(GetLastError());
    return kind;
}

static const char *t_sys_remove_leaf(const TWide *path, unsigned long attrs) {
    int ok = (attrs & T_FILE_ATTRIBUTE_DIRECTORY) ? RemoveDirectoryW(path) : DeleteFileW(path);
    return ok ? 0 : t_sys_kind_of_error(GetLastError());
}

static const char *t_walk_delete(TWalkScan *scan, const TSysLocalPath *root) {
    /* Breadth-first discovery always appends a child after its parent.
     * Iterate backwards without sorting or constructing a second list. */
    for (int i = scan->len - 1; i >= 0; --i) {
        int n;
        const char *kind = t_walk_path(scan, root, scan->rows[i].name, 0, &n);
        if (kind) return kind;
        unsigned long attrs = GetFileAttributesW(scan->path);
        if (attrs == T_INVALID_ATTRIBUTES) return t_sys_kind_of_error(GetLastError());
        kind = t_sys_remove_leaf(scan->path, attrs);
        if (kind) return kind;
    }
    unsigned long attrs = GetFileAttributesW(root->wide);
    if (attrs == T_INVALID_ATTRIBUTES) return t_sys_kind_of_error(GetLastError());
    if (attrs & T_FILE_ATTRIBUTE_REPARSE) return "SandboxViolation";
    if (!(attrs & T_FILE_ATTRIBUTE_DIRECTORY)) return "InvalidPath";
    return t_sys_remove_leaf(root->wide, attrs);
}

/* End of path < separator < other bytes. Thus a, a/child, a.txt, b,
 * exactly as if every directory's children were sorted before descent. */
static int t_walk_less(const TWalkRow *x, const TWalkRow *y) {
    const unsigned char *a = (const unsigned char *)x->name->data;
    const unsigned char *b = (const unsigned char *)y->name->data;
    while (*a && *a == *b) { ++a; ++b; }
    if (!*a || !*b) return *a < *b;
    if (*a == '/' || *b == '/') return *a == '/';
    return *a < *b;
}

static void t_walk_sift(TWalkRow *rows, int i, int len) {
    while (i < len / 2) {
        int j = 2 * i + 1;
        if (j + 1 < len && t_walk_less(&rows[j], &rows[j + 1])) ++j;
        if (!t_walk_less(&rows[i], &rows[j])) break;
        TWalkRow tmp = rows[i]; rows[i] = rows[j]; rows[j] = tmp;
        i = j;
    }
}

static slot_t t_sys_tree(const char *raw, const TSysLocalPath *root, int deleting) {
    TWalkScan scan = {0};
    scan.heap = GetProcessHeap();
    if (!scan.heap) return t_sys_err("IoError", "cannot allocate walk inventory", raw);
    scan.path = scan.small;
    scan.capacity = sizeof(scan.small) / sizeof(scan.small[0]);
    const char *kind = t_walk_dir(&scan, root, 0);
    for (int i = 0; !kind && i < scan.len; ++i) {
        if (scan.rows[i].descend)
            kind = t_walk_dir(&scan, root, scan.rows[i].name);
    }
    if (deleting && !kind) kind = t_walk_delete(&scan, root);
    if (scan.path != scan.small) t_free(scan.path);
    if (deleting) {
        for (int i = 0; i < scan.len; ++i) t_drop_owned_string(scan.rows[i].name);
        if (scan.rows && !HeapFree(scan.heap, 0, scan.rows) && !kind) kind = "IoError";
        return kind ? t_sys_err(kind, "cannot remove complete directory tree", raw) : t_sys_ok(0);
    }

    WangSeq *list = 0;
    if (!kind) {
        /* Reserve the possibly large result block explicitly. No collection
         * growth or partially published array on a failed reservation. */
        list = t_seq_alloc(4);
        if (!list) kind = "IoError";
        else if (scan.len > list->cap) {
            slot_t *items = (slot_t *)t_alloc((uint64_t)scan.len * sizeof(slot_t));
            t_free(list->items);
            if (!items) {
                t_free(list);
                kind = "IoError";
            } else {
                list->items = items;
                list->cap = scan.len;
            }
        }
    }
    if (kind) {
        for (int i = 0; i < scan.len; ++i) t_drop_owned_string(scan.rows[i].name);
        if (scan.rows) HeapFree(scan.heap, 0, scan.rows);
        return t_sys_err(kind, "cannot enumerate complete directory tree", raw);
    }
    TWalkRow *rows = scan.rows;
    for (int i = scan.len / 2; i > 0; --i) t_walk_sift(rows, i - 1, scan.len);
    for (int i = scan.len - 1; i > 0; --i) {
        TWalkRow tmp = rows[0]; rows[0] = rows[i]; rows[i] = tmp;
        t_walk_sift(rows, 0, i);
    }
    for (int i = 0; i < scan.len; ++i)
        wang_list_push((intptr_t)list, (intptr_t)rows[i].name);
    if (rows && !HeapFree(scan.heap, 0, rows)) {
        for (int i = 0; i < scan.len; ++i)
            t_drop_owned_string((TWangStr *)(intptr_t)list->items[i]);
        t_free(list->items);
        t_free(list);
        return t_sys_err("IoError", "cannot release walk inventory", raw);
    }
    return t_sys_ok((intptr_t)list);
}

/* Validate the complete relative candidate including generated suffixes
 * before creating the .wang-tmp parent, even with a deep sandbox root. */
static slot_t t_sys_temp(const TWangStr *prefix, int directory) {
    slot_t err = t_sys_need(1, "");
    if (err) return err;
    if (!t_sys_path_text_fits(prefix, 3 * 255 + 1))
        return t_sys_err("InvalidPath", "invalid temp prefix", "");
    for (t_u64 i = 0; i < prefix->len; ++i) {
        char ch = prefix->data[i];
        if ((unsigned char)ch < 32 || t_sys_is_sep(ch) || ch == ':' || ch == '<' || ch == '>' ||
            ch == '"' || ch == '*' || ch == '?' || ch == '|')
            return t_sys_err("InvalidPath", "invalid temp prefix", prefix->data);
    }
    if (t_sys_next_id == 0x7fffffffffffffffLL)
        return t_sys_err("IoError", "temporary name ids exhausted", "");
    char name[10 + 3 * 255 + 2 * 21 + 1] = ".wang-tmp\\";
    int n = 10;
    t_copy(name + n, prefix->data, prefix->len);
    n += (int)prefix->len;
    for (int i = 0; i < 2; ++i) {
        t_u64 value = i ? (t_u64)t_sys_next_id : GetTickCount64();
        char digits[20];
        int count = 0;
        do {
            digits[count++] = (char)('0' + value % 10);
            value /= 10;
        } while (value);
        name[n++] = '-';
        while (count) name[n++] = digits[--count];
    }
    name[n] = 0;
    TWangStr rel = { name, (t_u64)n, (t_u64)n };
    TSysLocalPath local;
    if (!t_sys_local_path(&rel, &local, &err, TS_FOLLOW)) return err;
    err = t_sys_directories(&local, 0, prefix->data);
    if (!err) {
        ++t_sys_next_id;
        if (directory) {
            if (!CreateDirectoryW(local.wide, 0)) err = t_sys_io_err(prefix->data);
        } else {
            void *h = CreateFileW(local.wide, 0x40000000ul, 7ul, 0, 1ul /* CREATE_NEW */, 0x80ul, 0);
            if (!h || h == (void *)(intptr_t)-1) err = t_sys_io_err(prefix->data);
            else if (!CloseHandle(h)) err = t_sys_err("IoError", "temp file created; close failed", local.text);
        }
    }
    slot_t result = err ? err : t_sys_ok(t_sys_str(local.text, t_sys_len(local.text)));
    t_sys_release_local(&local);
    return result;
}

/* Keep the caller's relative link text relative. Only use the extended
 * absolute name for an explicitly absolute source. Never change privileges. */
static slot_t t_sys_symlink(const TWangStr *source, const TWangStr *link) {
    const char *raw = link ? link->data : "";
    slot_t err = t_sys_need(1, raw);
    if (err) return err;
    TSysLocalPath dst, src;
    if (!t_sys_local_path(link, &dst, &err, TS_FOLLOW)) return err;
    if (!t_sys_path_text_fits(source, T_SYS_WIN_UTF8) || !source->len || t_sys_partial_path(source->data)) {
        t_sys_release_local(&dst);
        return t_sys_err("InvalidPath", "expected a local link target", raw);
    }
    TWangStr *resolved = 0;
    if (!t_sys_drive_path(source->data)) {
        /* Relative symbolic links are relative to the link's directory,
         * not to process cwd and not to the top of the sandbox. */
        int64_t at = t_sys_len(dst.text);
        while (at && dst.text[at - 1] != '\\') --at;
        resolved = t_sys_relative_at(dst.text, at, source);
        if (!resolved) {
            t_sys_release_local(&dst);
            return t_sys_err("InvalidPath", "relative link target too long", raw);
        }
    }
    if (t_sys_local_path(resolved ? resolved : source, &src, &err, TS_FOLLOW)) {
        unsigned long attrs = GetFileAttributesW(src.wide);
        unsigned long flags = attrs != T_INVALID_ATTRIBUTES && (attrs & T_FILE_ATTRIBUTE_DIRECTORY)
                            ? 1ul /* SYMBOLIC_LINK_FLAG_DIRECTORY */ : 0ul;
        if (resolved) {
            /* Use a second checked conversion: normalization may shorten
             * the target and the original text can be longer than src.wide. */
            int need = MultiByteToWideChar(65001, 8, source->data, -1, 0, 0);
            if (need <= 1 || need > T_SYS_WIN_UNITS) {
                err = t_sys_err("InvalidPath", "invalid relative link target", source->data);
            } else {
                TWide small[256];
                TWide *relative = need <= 256 ? small : (TWide *)t_alloc((t_u64)need * sizeof(TWide));
                if (!relative) {
                    err = t_sys_err("IoError", "cannot allocate link target", raw);
                } else {
                    if (MultiByteToWideChar(65001, 8, source->data, -1, relative, need) != need)
                        err = t_sys_err("InvalidPath", "invalid relative link target", source->data);
                    else if (!CreateSymbolicLinkW(dst.wide, relative, flags)) err = t_sys_io_err(raw);
                    if (relative != small) t_free(relative);
                }
            }
        } else if (!CreateSymbolicLinkW(dst.wide, src.wide, flags)) {
            err = t_sys_io_err(raw);
        }
        t_sys_release_local(&src);
    }
    if (resolved) t_drop_owned_string(resolved);
    if (!err) {
        unsigned long attrs = GetFileAttributesW(dst.wide);
        if (attrs == T_INVALID_ATTRIBUTES || !(attrs & T_FILE_ATTRIBUTE_REPARSE))
            err = t_sys_err("IoError", "symbolic link was not created", raw);
    }
    t_sys_release_local(&dst);
    return err ? err : t_sys_ok(0);
}

static int t_win_str_less(const void *a, const void *b) {
    const TWangStr *x = *(const TWangStr *const *)a;
    const TWangStr *y = *(const TWangStr *const *)b;
    return strcmp(x->data, y->data);
}

slot_t wang_win_fs(int64_t op, slot_t a, slot_t b, slot_t c) {
    if (op >= T_DIRECT_FS_READ_TO_STRING && op <= T_DIRECT_FS_CANONICALIZE) {
        static const char *unsupported[] = {
            0, 0, 0, 0, 0, 0,
            "[E_NATIVE_UNSUPPORTED] Fs.Canonicalize is not supported on native Windows"
        };
        if (op == T_DIRECT_FS_CANONICALIZE) {
            wang_fail(unsupported[op - T_DIRECT_FS_READ_TO_STRING],
                      (int64_t)strlen(unsupported[op - T_DIRECT_FS_READ_TO_STRING]));
            return 0;
        }
        static const int64_t mapped[] = {
            T_SYS_FS_READ_TEXT, T_SYS_FS_WRITE_TEXT, T_SYS_FS_REMOVE_ALL,
            T_SYS_FS_MKDIR_ALL, T_SYS_FS_WALK, 0, 0
        };
        static const char *names[] = {
            "read_to_string", "write_string", "remove", "create_dir_all",
            "list_dir", "", "canonicalize"
        };
        slot_t envelope = wang_win_fs(mapped[op - T_DIRECT_FS_READ_TO_STRING], a, b, c);
        slot_t ok_key = (slot_t)(intptr_t)t_wstr_new("ok", 2);
        if (wang_json_as_bool(wang_json_get(envelope, ok_key))) {
            slot_t value = wang_json_get(envelope, (slot_t)(intptr_t)t_wstr_new("value", 5));
            if (op != T_DIRECT_FS_LIST_DIR) return value;
            WangSeq *walk = (WangSeq *)(intptr_t)value;
            TWangStr **items = walk && walk->len
                ? (TWangStr **)t_alloc((uint64_t)walk->len * sizeof(TWangStr *)) : 0;
            if (walk && walk->len && !items) {
                wang_fail("[E_TRAP_IO_UNAVAILABLE] fs.list_dir: allocation failed", 53);
                return 0;
            }
            int64_t count = 0;
            for (int64_t i = 0; walk && i < walk->len; ++i) {
                TWangStr *entry = (TWangStr *)(intptr_t)walk->items[i];
                if (entry && entry->data && !strchr(entry->data, '/')) items[count++] = entry;
            }
            if (count > 1) qsort(items, (size_t)count, sizeof(TWangStr *), t_win_str_less);
            slot_t out = (slot_t)(intptr_t)wang_list_new();
            for (int64_t i = 0; i < count; ++i) wang_list_push(out, (intptr_t)items[i]);
            if (items) t_free(items);
            return out;
        }
        TWangStr *message = (TWangStr *)(intptr_t)wang_json_get(
            envelope, (slot_t)(intptr_t)t_wstr_new("message", 7));
        TWangStr *path = (TWangStr *)(intptr_t)a;
        TStrBuf b = {0, 0, 0};
        if (op == T_DIRECT_FS_READ_TO_STRING) t_buf_puts(&b, "[E_TRAP_IO_UNAVAILABLE] ", 24);
        t_buf_puts(&b, "fs.", 3);
        const char *name = names[op - T_DIRECT_FS_READ_TO_STRING];
        t_buf_puts(&b, name, (int64_t)strlen(name));
        t_buf_putc(&b, '(');
        if (path) t_buf_puts(&b, path->data, (int64_t)path->len);
        t_buf_puts(&b, "): ", 3);
        if (message) t_buf_puts(&b, message->data, (int64_t)message->len);
        else t_buf_puts(&b, "io error", 8);
        wang_fail(b.d ? b.d : "fs: io error", b.d ? b.len : 12);
        if (b.d) t_free(b.d);
        return 0;
    }
    slot_t err = 0;
    t_sys_wstr *sa = t_sys_arg_str(a);
    t_sys_wstr *sb = t_sys_arg_str(b);
    t_sys_wstr *sc = t_sys_arg_str(c);

    if (op == T_FS_EXISTS) {
        return t_fs_exists(sa);
    }
    if (op == T_SYS_OS_SET_CWD || op == T_SYS_FS_NORMALIZE) {
        TSysLocalPath local;
        if (!t_sys_local_path(sa, &local, &err, TS_FOLLOW)) return err;
        slot_t result;
        if (op == T_SYS_OS_SET_CWD) {
            result = SetCurrentDirectoryW(local.wide) ? t_sys_ok(0) : t_sys_io_err(sa->data);
        } else {
            result = t_sys_ok(t_sys_str(local.text, t_sys_len(local.text)));
        }
        t_sys_release_local(&local);
        return result;
    }
    else if (op == T_SYS_FS_JOIN) {
        /* Lexical only. An absolute component supersedes preceding parts. */
        if (!t_sys_path_text_fits(sa, T_SYS_WIN_UTF8) || !t_sys_path_text_fits(sb, T_SYS_WIN_UTF8))
            return t_sys_err("InvalidPath", "invalid or overlong join component", "");
        const char *root = t_sys_root_ptr();
        if (!root) return t_sys_root_error();
        const char *parts[3] = { root, sa->data, sb->data };
        int64_t need = 0;
        int start = 0;
        for (int k = 0; k < 3; ++k) {
            const char *part = parts[k];
            if (!part[0]) continue;
            if (t_sys_partial_path(part))
                return t_sys_err("InvalidPath", "unsupported join prefix", part);
            if (t_sys_drive_path(part)) { start = k; need = 0; }
            need += t_sys_len(part) + 1;
        }
        if (need < 1 || need > T_SYS_WIN_UTF8)
            return t_sys_err("InvalidPath", "path too long", "");
        int64_t cap = need + 3;
        char short_join[T_SYS_JOIN_INLINE * 2];
        char *joined = cap <= T_SYS_JOIN_INLINE ? short_join : (char *)t_alloc((t_u64)cap * 2);
        if (!joined) return t_sys_err("IoError", "join allocation failed", "");
        char *normalized = joined + cap;
        int64_t n = 0;
        for (int k = start; k < 3; ++k) {
            const char *part = parts[k];
            if (!part[0]) continue;
            if (n && !t_sys_is_sep(joined[n - 1])) joined[n++] = '\\';
            t_sys_copy(joined + n, cap - n, part);
            n += t_sys_len(part);
        }
        int units = !n || t_sys_norm(joined, normalized, cap) != 0 ? 0 :
            MultiByteToWideChar(65001, 8, normalized, -1, 0, 0);
        slot_t result = units > 0 && units + 4 <= T_SYS_WIN_UNITS
            ? t_sys_ok(t_sys_str(normalized, t_sys_len(normalized)))
            : t_sys_err("InvalidPath", "cannot normalize joined path", "");
        if (joined != short_join) t_free(joined);
        return result;
    }
    else if (op == T_SYS_FS_IS_ABS) {
        if (!t_sys_path_text_fits(sa, T_SYS_WIN_UTF8))
            return t_sys_err("InvalidPath", "invalid filesystem path", "");
        return t_sys_ok(t_json_bool(t_sys_drive_path(sa->data)));
    }
    else if (op == T_SYS_FS_ROOT) {
        const char *root = t_sys_root_ptr();
        if (!root) return t_sys_root_error();
        return t_sys_ok(t_sys_str(root, t_sys_len(root)));
    }
    else if (op == T_SYS_FS_SET_ROOT) {
        TSysLocalPath local;
        if (!t_sys_local_path(sa, &local, &err, TS_SET_ROOT)) return err;
        unsigned long attrs = GetFileAttributesW(local.wide);
        if (attrs == T_INVALID_ATTRIBUTES) err = t_sys_io_err(sa->data);
        else if (!(attrs & T_FILE_ATTRIBUTE_DIRECTORY) || (attrs & T_FILE_ATTRIBUTE_REPARSE))
            err = t_sys_err("InvalidPath", "sandbox root must be a directory", sa->data);
        else {
            t_sys_copy(t_sys_root, T_SYS_WIN_UTF8, local.text);
            t_sys_root_ready = 1;
        }
        t_sys_release_local(&local);
        if (err) return err;
        return t_sys_ok(t_sys_str(t_sys_root, t_sys_len(t_sys_root)));
    }
    else if (op == T_SYS_FS_READ_HEX_LIMITED) {
        return t_sys_read_hex_limited(sa, (int64_t)b);
    }
    else if (op == T_SYS_FS_READ_TEXT || op == T_SYS_FS_READ_BYTES) {
        const char *input = sa ? sa->data : "";
        TWangStr *buf;
        err = t_sys_read_raw(sa, &buf);
        if (err) return err;
        const unsigned char *data = (const unsigned char *)buf->data;
        if (op == T_SYS_FS_READ_BYTES) {
            slot_t hex = t_sys_hex_enc(data, (int64_t)buf->len);
            t_drop_owned_string(buf);
            return t_sys_ok(hex);
        }
        if (!bytes_valid_utf8(data, buf->len)) {
            t_drop_owned_string(buf);
            return t_sys_err("IoError", "stream did not contain valid UTF-8", input);
        }
        return t_sys_ok((intptr_t)buf);
    }
    else if (op == T_SYS_FS_WRITE_TEXT || op == T_SYS_FS_APPEND_TEXT || op == T_SYS_FS_WRITE_TEXT_ATOMIC || op == T_SYS_FS_WRITE_BYTES) {
        const char *raw = sa ? sa->data : "";
        slot_t cap_err = t_sys_need(1, raw);
        if (cap_err) return cap_err;
        const char *text = sb ? sb->data : "";
        int64_t size = sb ? (int64_t)sb->len : 0;
        TSysLocalPath local;
        if (!t_sys_local_path(sa, &local, &err, TS_FOLLOW)) return err;
        if (op == T_SYS_FS_WRITE_TEXT_ATOMIC) {
            slot_t result = t_sys_write_atomic(raw, &local, text, size);
            t_sys_release_local(&local);
            return result;
        }
        unsigned char *decoded = 0;
        if (op == T_SYS_FS_WRITE_BYTES) {
            decoded = (unsigned char *)t_alloc((t_u64)size / 2 + 1);
            if (!decoded || t_sys_hex_dec(text, size, decoded) != 0) {
                t_sys_release_local(&local);
                if (!decoded) return t_sys_err("IoError", "payload allocation failed", raw);
                t_free(decoded);
                return t_sys_err("InvalidPath", "payload is not valid lowercase hex", raw);
            }
            text = (const char *)decoded;
            size /= 2;
        }
        unsigned long failed = t_sys_write_all(local.wide, text, size, op == T_SYS_FS_APPEND_TEXT);
        slot_t result = failed ? t_sys_err(t_sys_kind_of_error(failed), "file write failed", raw) : t_sys_ok(0);
        if (decoded) t_free(decoded);
        t_sys_release_local(&local);
        return result;
    }
    else if (op == T_SYS_FS_OPEN_READER || op == T_SYS_FS_OPEN_WRITER || op == T_SYS_FS_OPEN_APPEND ||
             op == T_SYS_FS_LOCK) {
        const char *raw = sa ? sa->data : "";
        int reading = op == T_SYS_FS_OPEN_READER;
        int locking = op == T_SYS_FS_LOCK;
        int append = op == T_SYS_FS_OPEN_APPEND;
        err = t_sys_need(reading ? 0 : 1, raw);
        if (err) return err;
        TSysLocalPath local;
        if (!t_sys_local_path(sa, &local, &err, TS_READ_FILE)) return err;
        /* FILE_APPEND_DATA makes each write append independently of seek. */
        unsigned long access = reading ? 0x80000000ul : append ? 4ul : 0x40000000ul;
        unsigned long creation = reading ? 3ul : (locking || append) ? 4ul : 2ul;
        slot_t result = t_sys_open_file(raw, local.wide, access, creation,
            reading ? TS_FILE_READER : locking ? TS_FILE_LOCK : TS_FILE_WRITER);
        t_sys_release_local(&local);
        return result;
    }
    else if (op == T_SYS_FS_READ_CHUNK) {
        {
            int64_t id = (int64_t)a;
            int64_t max = (int64_t)b;
            void *h = t_sys_stream(id, TS_FILE_READER, &err);
            if (!h) return err;
            if (max < 1) max = 1;
            if (max > (1 << 20)) max = 1 << 20;
            char *buf = (char *)t_alloc((t_u64)max);
            if (!buf) return t_sys_err("IoError", "file buffer allocation failed", "");
            unsigned long got = 0;
            if (!ReadFile(h, buf, (unsigned long)max, &got, 0)) {
                err = t_sys_io_err("");
                t_free(buf);
                return err;
            }
            /* Each read stands alone: a split scalar is lossy on both
             * sides of the boundary. EOF depends on bytes, not text. */
            TStrBuf chunk = {buf, (int64_t)got, max};
            slot_t data = t_utf8_lossy(chunk);
            t_free(buf);
            slot_t m = (slot_t)(intptr_t)wang_map_new();
            wang_json_set(m, (slot_t)(intptr_t)t_wstr_new("data", 4), data);
            wang_json_set(m, (slot_t)(intptr_t)t_wstr_new("eof", 3), t_json_bool(got == 0));
            return t_sys_ok(m);
        }
    }
    else if (op == T_SYS_FS_WRITE_CHUNK) {
        {
            int64_t id = (int64_t)a;
            void *h = t_sys_stream(id, TS_FILE_WRITER, &err);
            if (!h) return err;
            int64_t n = sb != 0 ? (int64_t)sb->len : 0;
            unsigned long put = 0;
            if (n > 0 && (!WriteFile(h, sb->data, (unsigned long)n, &put, 0))) {
                return t_sys_io_err("");
            }
            return t_sys_ok(t_json_int((int64_t)put));
        }
    }
    else if (op == T_SYS_FS_CLOSE) {
        t_sys_handle_drop((int64_t)a, 0);
        return t_sys_ok(0);
    }
    else if (op == T_SYS_FS_SEEK) {
        {
            int64_t id = (int64_t)a;
            int64_t offset = (int64_t)b;
            int64_t whence = (int64_t)c;
            void *h = t_sys_stream(id, TS_FILE_ANY_STREAM, &err);
            if (!h) return err;
            unsigned long method;
            if (whence == 0) { method = 0ul; }        /* FILE_BEGIN */
            else if (whence == 1) { method = 1ul; }   /* FILE_CURRENT */
            else if (whence == 2) { method = 2ul; }   /* FILE_END */
            else {
                return t_sys_err("InvalidPath", "unknown seek whence (0=set, 1=cur, 2=end)", "");
            }
            long long new_pos = 0;
            if (!SetFilePointerEx(h, (long long)offset, &new_pos, method)) {
                return t_sys_io_err("");
            }
            return t_sys_ok(t_json_int((int64_t)new_pos));
        }
    }
    else if (op == T_SYS_FS_STAT || op == T_SYS_FS_EXISTS || op == T_SYS_FS_WALK) {
        {
            const char *raw = sa != 0 ? sa->data : "";
            slot_t cap_err = t_sys_need(0, raw);
            if (cap_err != 0) {
                return cap_err;
            }
            TSysLocalPath local;
            enum TSysPathUse mode = op == T_SYS_FS_STAT && !b ? TS_LSTAT : TS_FOLLOW;
            if (!t_sys_local_path(sa, &local, &err, mode))
                return op == T_SYS_FS_EXISTS ? t_sys_ok(t_json_bool(0)) : err;
            slot_t result = op == T_SYS_FS_WALK ? t_sys_tree(raw, &local, 0) : op == T_SYS_FS_STAT
                ? t_sys_stat_value(local.wide, local.text, (int)b != 0)
                : t_sys_ok(t_json_bool(GetFileAttributesW(local.wide) != T_INVALID_ATTRIBUTES));
            t_sys_release_local(&local);
            return result;
        }
    }
    else if (op == T_SYS_FS_MKDIR || op == T_SYS_FS_MKDIR_ALL || op == T_SYS_FS_REMOVE || op == T_SYS_FS_REMOVE_ALL) {
        {
            const char *raw = sa != 0 ? sa->data : "";
            int is_delete = op == T_SYS_FS_REMOVE || op == T_SYS_FS_REMOVE_ALL;
            slot_t cap_err = t_sys_need(is_delete ? 2 : 1, raw);
            if (cap_err != 0) {
                return cap_err;
            }
            if (!is_delete) {
                TSysLocalPath local;
                if (!t_sys_local_path(sa, &local, &err, TS_FOLLOW)) return err;
                if (op == T_SYS_FS_MKDIR) {
                    if (!CreateDirectoryW(local.wide, 0)) err = t_sys_io_err(raw);
                } else {
                    err = t_sys_directories(&local, 1, raw);
                }
                t_sys_release_local(&local);
                return err ? err : t_sys_ok(0);
            }
            TSysLocalPath local;
            if (!t_sys_local_path(sa, &local, &err, TS_DELETE)) return err;
            unsigned long attrs = GetFileAttributesW(local.wide);
            slot_t result;
            if (attrs == T_INVALID_ATTRIBUTES) {
                result = t_sys_io_err(raw);
            } else if (op == T_SYS_FS_REMOVE_ALL && (attrs & T_FILE_ATTRIBUTE_DIRECTORY) &&
                       !(attrs & T_FILE_ATTRIBUTE_REPARSE)) {
                result = t_sys_tree(raw, &local, 1);
            } else {
                const char *kind = t_sys_remove_leaf(local.wide, attrs);
                result = kind ? t_sys_err(kind, "cannot remove filesystem item", raw) : t_sys_ok(0);
            }
            t_sys_release_local(&local);
            return result;
        }
    }
    else if (op == T_SYS_FS_RENAME || op == T_SYS_FS_COPY) {
        const char *from = sa ? sa->data : "";
        if (op == T_SYS_FS_COPY) {
            if (!t_sys_copy_guard(from, sb ? sb->data : "", &err)) return err;
        } else {
            err = t_sys_need(1, from);
            if (err) return err;
        }
        TSysLocalPath source, target;
        if (!t_sys_local_path(sa, &source, &err, TS_FOLLOW)) return err;
        if (t_sys_local_path(sb, &target, &err, TS_FOLLOW)) {
            int ok = op == T_SYS_FS_RENAME
                ? MoveFileExW(source.wide, target.wide, 1ul /* REPLACE_EXISTING */)
                : CopyFileW(source.wide, target.wide, 0);
            if (!ok) err = t_sys_io_err(from);
            t_sys_release_local(&target);
        }
        t_sys_release_local(&source);
        return err ? err : t_sys_ok(0);
    }
    else if (op == T_SYS_FS_TEMP_DIR || op == T_SYS_FS_CREATE_TEMP) {
        return t_sys_temp(sa, op == T_SYS_FS_TEMP_DIR);
    }
    else if (op == T_SYS_FS_SYMLINK) {
        return t_sys_symlink(sa, sb);
    }
    else if (op == T_SYS_FS_UNLOCK) {
        t_sys_handle_drop((int64_t)a, 1);
        return t_sys_ok(0);
    }
    else if (op == T_SYS_FS_GRANT || op == T_SYS_FS_REVOKE) {
        {
            const char *cap = sa != 0 ? sa->data : "";
            int on = op == T_SYS_FS_GRANT;
            if (t_sys_len(cap) == 3 && cap[0] == 'a' && cap[1] == 'l' && cap[2] == 'l') {
                t_sys_cap_read = on;
                t_sys_cap_write = on;
                t_sys_cap_delete = on;
                t_sys_cap_traverse = on;
                return t_sys_ok(0);
            }
            if (t_sys_len(cap) == 4 && cap[0] == 'r' && cap[1] == 'e' && cap[2] == 'a' && cap[3] == 'd') {
                t_sys_cap_read = on;
                return t_sys_ok(0);
            }
            if (t_sys_len(cap) == 5 && cap[0] == 'w') {
                t_sys_cap_write = on;
                return t_sys_ok(0);
            }
            if (t_sys_len(cap) == 6 && cap[0] == 'd') {
                t_sys_cap_delete = on;
                return t_sys_ok(0);
            }
            if (t_sys_len(cap) == 8 && cap[0] == 't') {
                t_sys_cap_traverse = on;
                return t_sys_ok(0);
            }
            return t_sys_err("InvalidPath", "unknown capability", cap);
        }
    }
    else if (op == T_SYS_FS_CAPS) {
        {
            slot_t arr = (slot_t)(intptr_t)wang_list_new();
            if (t_sys_cap_read) {
                wang_list_push(arr, (slot_t)(intptr_t)t_wstr_new("read", 4));
            }
            if (t_sys_cap_write) {
                wang_list_push(arr, (slot_t)(intptr_t)t_wstr_new("write", 5));
            }
            if (t_sys_cap_delete) {
                wang_list_push(arr, (slot_t)(intptr_t)t_wstr_new("delete", 6));
            }
            if (t_sys_cap_traverse) {
                wang_list_push(arr, (slot_t)(intptr_t)t_wstr_new("traverse", 8));
            }
            return t_sys_ok(arr);
        }
    }
    return t_sys_err("IoError", "unknown filesystem operation", "");
}

slot_t wang_win_read_buffer(int64_t op, slot_t a, slot_t b, slot_t c) {
    (void)op; (void)b; (void)c;
    t_sys_wstr *sa = t_sys_arg_str(a);
    TWangStr *buf;
    if (t_sys_read_raw(sa, &buf)) {
        const char *msg = "fs: read_byte_buf failed";
        wang_fail(msg, t_sys_len(msg));
        return 0;
    }
    return (intptr_t)buf;
}

/* Read-only Win64 process text. The environment and stream decoders
 * have their own policies. No path returned here authorizes file I/O. */
extern const TWide *GetCommandLineW(void);
extern unsigned long GetCurrentDirectoryW(unsigned long cap, TWide *dst);

enum { T_WIN_STRICT_UTF16 = 0x80 }; /* WC_ERR_INVALID_CHARS */

static TWangStr *t_win_process_utf8(const TWide *text, int count) {
    if (!count) return t_wstr_new("", 0);
    int bytes = WideCharToMultiByte(65001, T_WIN_STRICT_UTF16, text, count, 0, 0, 0, 0);
    if (!bytes) return 0;
    TWangStr *s = t_wstr_new(0, bytes);
    if (!s) return 0;
    if (WideCharToMultiByte(65001, T_WIN_STRICT_UTF16, text, count, s->data, bytes, 0, 0) != bytes) {
        t_free(s->data);
        t_free(s);
        return 0;
    }
    return s;
}

static TWangStr *t_win_process_cwd(void) {
    /* Insufficient space reports a size including NUL; success excludes it.
     * A concurrent cwd change may invalidate a previous size query. */
    unsigned long cap = GetCurrentDirectoryW(0, 0);
    for (int attempt = 0; attempt < 3 && cap && cap <= 32768; ++attempt) {
        TWide *buf = (TWide *)t_alloc((t_u64)cap * sizeof(TWide));
        if (!buf) return 0;
        unsigned long n = GetCurrentDirectoryW(cap, buf);
        /* Return the ordinary drive spelling even if SetCurrentDirectoryW
         * received an extended-length local path. Never relabel UNC paths. */
        int offset = n < cap && n >= 7 && buf[0] == '\\' && buf[1] == '\\' &&
            buf[2] == '?' && buf[3] == '\\' && buf[5] == ':' && buf[6] == '\\' ? 4 : 0;
        TWangStr *value = n && n < cap ? t_win_process_utf8(buf + offset, (int)n - offset) : 0;
        t_free(buf);
        if (n < cap) return value;
        cap = n == cap ? cap + 1 : n;
    }
    return 0;
}

/* Match Rust's Windows argv convention, not shell syntax. Emit a compact
 * sequence of NUL-terminated tokens. Decoding never expands a token and
 * each separator (or the final NUL) supplies space for its terminator. */
static int t_win_split_args(const TWide *p, TWide *out) {
    int quoted = 0, argc = 0;
    /* argv[0] alone has no backslash escapes. Leading whitespace ends an
     * empty image argument; it must not swallow the first real argument. */
    while (*p && (quoted || (*p != ' ' && *p != '\t'))) {
        if (*p++ == '"') quoted = !quoted;
    }
    for (;;) {
        while (*p == ' ' || *p == '\t') ++p;
        if (!*p) return argc;
        quoted = 0;
        ++argc;
        while (*p && (quoted || (*p != ' ' && *p != '\t'))) {
            if (*p == '\\') {
                const TWide *run = p;
                while (*p == '\\') ++p;
                int n = (int)(p - run);
                int keep = *p == '"' ? n / 2 : n;
                while (keep-- > 0) *out++ = '\\';
                if (*p == '"' && (n & 1)) *out++ = *p++;
            } else if (*p == '"') {
                ++p;
                if (quoted && *p == '"') *out++ = *p++;
                else quoted = !quoted;
            } else {
                *out++ = *p++;
            }
        }
        *out++ = 0; /* includes a final empty quoted argument */
    }
}

static slot_t t_win_process_args(void) {
    const TWide *cmd = GetCommandLineW();
    if (!cmd) return 0;
    int size = 0;
    while (size < 32767 && cmd[size]) ++size;
    if (size == 32767) return 0; /* Windows limit includes the NUL */
    /* Reject malformed input before quote removal can pair two stray halves. */
    if (size && !WideCharToMultiByte(65001, T_WIN_STRICT_UTF16, cmd, size, 0, 0, 0, 0)) return 0;
    TWide *buf = (TWide *)t_alloc((t_u64)(size + 1) * sizeof(TWide));
    if (!buf) return 0;
    int argc = t_win_split_args(cmd, buf);
    WangSeq *args = t_seq_alloc(argc < 4 ? 4 : argc);
    if (!args) {
        t_free(buf);
        return 0;
    }
    const TWide *p = buf;
    for (int i = 0; i < argc; ++i) {
        const TWide *start = p;
        while (*p) ++p;
        TWangStr *s = t_win_process_utf8(start, (int)(p - start));
        if (!s) {
            /* Do not publish a partially decoded list. */
            for (int j = 0; j < i; ++j) {
                TWangStr *old = (TWangStr *)(intptr_t)args->items[j];
                t_free(old->data);
                t_free(old);
            }
            t_free(args->items);
            t_free(args);
            t_free(buf);
            return 0;
        }
        args->items[args->len++] = (slot_t)(intptr_t)s;
        ++p;
    }
    t_free(buf);
    return (slot_t)(intptr_t)args;
}

extern unsigned long GetEnvironmentVariableW(const TWide *name, TWide *value, unsigned long cap);
extern TWide *GetEnvironmentStringsW(void);
extern int FreeEnvironmentStringsW(TWide *block);

static slot_t t_env_utf8(const TWide *src, int chars) {
    if (!chars) return t_sys_str("", 0);
    int bytes = WideCharToMultiByte(65001, 0, src, chars, 0, 0, 0, 0);
    if (!bytes) return 0;
    TWangStr *s = t_wstr_new(0, bytes);
    if (!s || WideCharToMultiByte(65001, 0, src, chars, s->data, bytes, 0, 0) != bytes) return 0;
    return (slot_t)(intptr_t)s;
}

/* Zero means absent; an explicitly empty variable is a real string. */
static slot_t t_win_env(const char *name, int64_t len) {
    TWide *key = t_sys_wide(name, len);
    if (!key) return 0;
    unsigned long cap = GetEnvironmentVariableW(key, 0, 0);
    TWide *buf = cap ? (TWide *)t_alloc((t_u64)cap * sizeof(TWide)) : 0;
    unsigned long n = buf ? GetEnvironmentVariableW(key, buf, cap) : 0;
    slot_t value = buf && n < cap ? t_env_utf8(buf, (int)n) : 0;
    if (buf) t_free(buf);
    t_free(key);
    return value;
}


typedef struct TWinMemStatus {
    unsigned long length;
    unsigned long memory_load;
    unsigned long long total_phys;
    unsigned long long avail_phys;
    unsigned long long total_page_file;
    unsigned long long avail_page_file;
    unsigned long long total_virtual;
    unsigned long long avail_virtual;
    unsigned long long avail_extended_virtual;
} TWinMemStatus;
extern int GlobalMemoryStatusEx(TWinMemStatus *status);

static void t_win_rt_set(slot_t m, const char *key, slot_t value) {
    wang_json_set((int64_t)m, t_sys_str(key, t_sys_len(key)), value);
}

#if defined(WANG_FREESTANDING)
extern long strtol(const char *text, char **end, int base);
#endif
static int64_t t_win_env_i64(const char *name, int64_t fallback) {
    slot_t value = t_win_env(name, t_sys_len(name));
    if (!value) return fallback;
    TWangStr *s = (TWangStr *)(intptr_t)value;
    if (!s->data || !s->len) return fallback;
    char *end = 0;
    long parsed = strtol(s->data, &end, 10);
    return end != s->data && parsed > 0 ? (int64_t)parsed : fallback;
}

static slot_t t_win_rt_platform(void) {
    slot_t m = (slot_t)wang_map_new();
    t_win_rt_set(m, "os", t_sys_str("windows", 7));
#if defined(_M_ARM64) || defined(__aarch64__)
    t_win_rt_set(m, "arch", t_sys_str("aarch64", 7));
#elif defined(_M_X64) || defined(__x86_64__)
    t_win_rt_set(m, "arch", t_sys_str("x86_64", 6));
#else
    t_win_rt_set(m, "arch", t_sys_str("x86", 3));
#endif
    t_win_rt_set(m, "family", t_sys_str("windows", 7));
    t_win_rt_set(m, "endian", t_sys_str("little", 6));
    t_win_rt_set(m, "pointer_bits", t_json_int((int64_t)(sizeof(void *) * 8)));
#if defined(_M_ARM64)
    t_win_rt_set(m, "target", t_sys_str("aarch64-pc-windows-msvc", 24));
#elif defined(_M_X64)
    t_win_rt_set(m, "target", t_sys_str("x86_64-pc-windows-msvc", 23));
#elif defined(_M_IX86)
    t_win_rt_set(m, "target", t_sys_str("i686-pc-windows-msvc", 21));
#else
    t_win_rt_set(m, "target", t_sys_str("unknown", 7));
#endif
    return m;
}

static slot_t t_win_rt_cpu(void) {
    slot_t m = (slot_t)wang_map_new();
    int64_t cores = t_win_env_i64("NUMBER_OF_PROCESSORS", 1);
    t_win_rt_set(m, "logical_cores", t_json_int(cores));
#if defined(_M_ARM64) || defined(__aarch64__)
    t_win_rt_set(m, "arch", t_sys_str("aarch64", 7));
#elif defined(_M_X64) || defined(__x86_64__)
    t_win_rt_set(m, "arch", t_sys_str("x86_64", 6));
#else
    t_win_rt_set(m, "arch", t_sys_str("x86", 3));
#endif
    slot_t brand = t_win_env("PROCESSOR_IDENTIFIER", 19);
    t_win_rt_set(m, "brand", brand ? brand : t_sys_str("unknown", 7));
    slot_t features = wang_list_new();
#if defined(_M_X64) || defined(__x86_64__)
    wang_list_push(features, t_sys_str("sse2", 4));
#endif
#if defined(_M_ARM64) || defined(__aarch64__)
    wang_list_push(features, t_sys_str("neon", 4));
#endif
    t_win_rt_set(m, "features", features);
    t_win_rt_set(m, "simd_baseline", t_sys_str("vector-baseline+runtime-dispatch", 31));
    return m;
}

static slot_t t_win_rt_memory(void) {
    TWinMemStatus status;
    t_zero(&status, sizeof(status));
    status.length = (unsigned long)sizeof(status);
    uint64_t total = 0, available = 0;
    if (GlobalMemoryStatusEx(&status)) {
        total = (uint64_t)status.total_phys;
        available = (uint64_t)status.avail_phys;
        if (available > total) available = total;
    }
    slot_t m = (slot_t)wang_map_new();
    t_win_rt_set(m, "total_bytes", t_json_int((int64_t)total));
    t_win_rt_set(m, "available_bytes", t_json_int((int64_t)available));
    t_win_rt_set(m, "used_bytes", t_json_int((int64_t)(total - available)));
    return m;
}

static slot_t t_win_rt_info(void) {
    slot_t m = (slot_t)wang_map_new();
    t_win_rt_set(m, "version", t_sys_str("1.0.2", 5));
    t_win_rt_set(m, "language", t_sys_str("wang/1.0.2", 10));
    t_win_rt_set(m, "platform", t_win_rt_platform());
    t_win_rt_set(m, "cpu", t_win_rt_cpu());
    t_win_rt_set(m, "memory", t_win_rt_memory());
    t_win_rt_set(m, "gpus", wang_list_new());
    t_win_rt_set(m, "disks", wang_list_new());
    return m;
}

slot_t wang_win_os(int64_t op, slot_t a, slot_t b, slot_t c) {
    (void)c;
    t_sys_wstr *sa = t_sys_arg_str(a);
    if (op == T_DIRECT_OS_PLATFORM) return t_sys_str("windows", 7);
    if (op == T_DIRECT_OS_GETENV) {
        slot_t value = sa ? t_win_env(sa->data, (int64_t)sa->len) : 0;
        return value ? value : t_sys_str("", 0);
    }
    if (op == T_DIRECT_FS_CWD) {
        slot_t env = (slot_t)wang_os_cwd();
        if (wang_json_as_bool(wang_json_get(env, (slot_t)(intptr_t)t_wstr_new("ok", 2))))
            return wang_json_get(env, (slot_t)(intptr_t)t_wstr_new("value", 5));
        return t_sys_str("", 0);
    }
    t_sys_wstr *sb = t_sys_arg_str(b);
    if (op == T_SYS_OS_ENV) {
        slot_t value = sa ? t_win_env(sa->data, (int64_t)sa->len) : 0;
        return t_sys_ok(value ? value : t_sys_str("", 0));
    }
    else if (op == T_SYS_OS_ENV_ALL) {
        TWide *block = GetEnvironmentStringsW();
        if (!block) return t_sys_err("IoError", "cannot enumerate environment", "");
        slot_t list = wang_list_new();
        for (const TWide *p = block; *p; ) {
            const TWide *eq = p;
            while (*eq && *eq != '=') ++eq;
            const TWide *end = eq;
            while (*end) ++end;
            /* Skip drive-current-directory entries such as =C:=... */
            if (*eq && eq != p) {
                slot_t key = t_env_utf8(p, (int)(eq - p));
                slot_t value = t_env_utf8(eq + 1, (int)(end - eq - 1));
                if (!key || !value) {
                    FreeEnvironmentStringsW(block);
                    return t_sys_err("IoError", "cannot decode environment", "");
                }
                t_env_push_pair(list, key, value);
            }
            p = end + 1;
        }
        FreeEnvironmentStringsW(block);
        return t_sys_ok(list);
    }
    else if (op == T_SYS_OS_ARGS) {
        slot_t list = t_win_process_args();
        return list ? t_sys_ok(list) : t_sys_err("IoError", t_args_error, "");
    }
    else if (op == T_SYS_OS_CWD) {
        {
            slot_t env = (slot_t)wang_os_cwd();
            return env;
        }
    }
    else if (op == T_SYS_OS_NOW_MS) {
            return t_sys_ok(t_json_int(t_sys_now_ms()));
    }
    else if (op == T_SYS_OS_MONOTONIC_MS) {
            return t_sys_ok(t_json_int((int64_t)GetTickCount64()));
    }
    else if (op == T_SYS_OS_PLATFORM) {
            return t_sys_ok(t_sys_str("windows", 7));
    }
    else if (op == T_SYS_OS_LOCALE) {
        slot_t locale = t_win_env("LC_ALL", 6);
        if (!locale) locale = t_win_env("LC_MESSAGES", 11);
        if (!locale) locale = t_win_env("LANG", 4);
        return t_sys_ok(locale ? locale : t_sys_str("C", 1));
    }
    else if (op == T_SYS_OS_STDIO_WRITE) {
        {
            const char *stream = sa != 0 ? sa->data : "";
            int64_t n = sb != 0 ? (int64_t)sb->len : 0;
            unsigned long which = (stream[0] == 's' && stream[1] == 't' && stream[2] == 'd' && stream[3] == 'e')
                                      ? (unsigned long)-12
                                      : (unsigned long)-11;
            void *h = GetStdHandle(which);
            if (h != 0 && n > 0) {
                unsigned long put = 0;
                WriteFile(h, sb->data, (unsigned long)n, &put, 0);
            }
            return t_sys_ok(0);
        }
    }
    else if (op == T_SYS_OS_EXIT) {
            ExitProcess((unsigned int)a);
            return 0;
    }
    else if (op == 210) return t_sys_str("1.0.2", 5);
    else if (op == 211) return t_win_rt_platform();
    else if (op == 212) return t_win_rt_cpu();
    else if (op == 213) return t_win_rt_memory();
    else if (op == 214 || op == 215) return wang_list_new();
    else if (op == 216) return t_win_rt_info();
    return t_sys_err("IoError", "unknown OS operation", "");
}

slot_t wang_win_net(int64_t op, slot_t a, slot_t b, slot_t c) {
    t_sys_wstr *sa = t_sys_arg_str(a);
    t_sys_wstr *sb = t_sys_arg_str(b);
    t_sys_wstr *sc = t_sys_arg_str(c);
    if (op == T_SYS_NET_CONNECT || op == T_SYS_NET_LISTEN || op == T_SYS_NET_UDP_BIND) {
        {
            const char *spec = sa != 0 ? sa->data : "";
            char addr[16];
            int len = 0;
            int socktype = op == T_SYS_NET_UDP_BIND ? T_SOCK_DGRAM : T_SOCK_STREAM;
            if (t_net_init() != 0) {
                t_net_fail("net: WSAStartup failed");
                return 0;
            }
            if (t_net_resolve(spec, socktype, addr, &len) != 0) {
                t_net_fail("net: cannot resolve address");
                return 0;
            }
            unsigned long long s = socket(T_AF_INET, socktype, 0);
            if (s == T_NET_INVALID) {
                t_net_fail("net: socket() failed");
                return 0;
            }
            if (op == T_SYS_NET_CONNECT) {
                if (connect(s, addr, len) != 0) {
                    closesocket(s);
                    t_net_fail("net: connect failed");
                    return 0;
                }
            } else if (bind(s, addr, len) != 0) {
                closesocket(s);
                t_net_fail("net: bind failed");
                return 0;
            }
            if (op == T_SYS_NET_LISTEN && listen(s, 64) != 0) {
                closesocket(s);
                t_net_fail("net: listen failed");
                return 0;
            }
            int64_t id = t_net_add(s, op == T_SYS_NET_LISTEN ? TN_LISTENER :
                op == T_SYS_NET_CONNECT ? TN_STREAM : TN_UDP);
            if (id < 0) {
                t_net_fail("net: too many open sockets");
                return 0;
            }
            return (slot_t)id;
        }
    }
    else if (op == T_SYS_NET_TRY_CONNECT || op == T_SYS_NET_TRY_EXCHANGE
        || op == T_SYS_NET_TRY_SEND || op == T_SYS_NET_TRY_RECV) {
        /* Recoverable transport probes: connect/send/recv failures return a
         * checked Result value instead of crossing the trap boundary. */
        if (op == T_SYS_NET_TRY_SEND) {
            t_u64 s = t_net_lookup(a, TN_STREAM, 0, 0);
            if (!s) return (slot_t)((1LL << 32) | 2);
            const char *data = sb != 0 ? sb->data : "";
            int64_t n = sb != 0 ? (int64_t)sb->len : 0;
            int64_t sent = 0;
            while (sent < n) {
                int put = send(s, data + sent, (int)(n - sent), 0);
                if (put <= 0) return (slot_t)((1LL << 32) | 2);
                sent += put;
            }
            return (slot_t)sent;
        }
        if (op == T_SYS_NET_TRY_RECV) {
            t_u64 s = t_net_lookup(a, TN_STREAM, 0, 0);
            if (!s) return wang_result_new(1, 3);
            int64_t max = (int)b;
            if (max < 1) max = 1;
            if (max > 65536) max = 65536;
            char *buf = (char *)t_alloc((t_u64)max + 1);
            if (buf == 0) return wang_result_new(1, 3);
            int got = recv(s, buf, (int)max, 0);
            if (got < 0) {
                t_free(buf);
                return wang_result_new(1, 3);
            }
            TStrBuf data = {buf, got, max};
            slot_t reply = t_utf8_lossy(data);
            t_free(buf);
            return wang_result_new(0, reply);
        }
        const char *spec = sa != 0 ? sa->data : "";
        char addr[16];
        int len = 0;
        if (t_net_init() != 0) {
            return op == T_SYS_NET_TRY_CONNECT
                ? (slot_t)((1LL << 32) | 1) : wang_result_new(1, 1);
        }
        if (t_net_resolve(spec, T_SOCK_STREAM, addr, &len) != 0) {
            return op == T_SYS_NET_TRY_CONNECT
                ? (slot_t)((1LL << 32) | 1) : wang_result_new(1, 1);
        }
        unsigned long long s = socket(T_AF_INET, T_SOCK_STREAM, 0);
        if (s == T_NET_INVALID || connect(s, addr, len) != 0) {
            if (s != T_NET_INVALID) closesocket(s);
            return op == T_SYS_NET_TRY_CONNECT
                ? (slot_t)((1LL << 32) | 1) : wang_result_new(1, 1);
        }
        if (op == T_SYS_NET_TRY_CONNECT) {
            closesocket(s);
            return 1;
        }
        if (op == T_SYS_NET_TRY_EXCHANGE) {
            const char *data = sb != 0 ? sb->data : "";
            int64_t n = sb != 0 ? (int64_t)sb->len : 0;
            int64_t sent = 0;
            while (sent < n) {
                int put = send(s, data + sent, (int)(n - sent), 0);
                if (put <= 0) {
                    closesocket(s);
                    return wang_result_new(1, 2);
                }
                sent += put;
            }
            char *buf = (char *)t_alloc(65537);
            if (buf == 0) {
                closesocket(s);
                return wang_result_new(1, 3);
            }
            int got = recv(s, buf, 65536, 0);
            closesocket(s);
            if (got < 0) {
                t_free(buf);
                return wang_result_new(1, 3);
            }
            TStrBuf reply = {buf, got, 65536};
            slot_t text = t_utf8_lossy(reply);
            t_free(buf);
            return wang_result_new(0, text);
        }
        closesocket(s);
        return wang_result_new(1, 1);
    }
    else if (op == T_SYS_NET_ACCEPT) {
        {
            t_u64 s = t_net_lookup(a, TN_LISTENER, 0, 1);
            if (!s) return 0;
            char addr[16];
            for (int i = 0; i < 16; ++i) {
                addr[i] = 0;
            }
            int len = 16;
            unsigned long long c = accept(s, addr, &len);
            if (c == T_NET_INVALID) {
                t_net_fail("net: accept failed");
                return 0;
            }
            int64_t id = t_net_add(c, TN_STREAM);
            if (id < 0) {
                t_net_fail("net: too many open sockets");
                return 0;
            }
            return (slot_t)id;
        }
    }
    else if (op == T_SYS_NET_SEND || op == T_SYS_NET_SEND_HEX) {
        {
            t_u64 s = t_net_lookup(a, TN_STREAM, 0, 1);
            if (!s) return 0;
            const char *data = sb != 0 ? sb->data : "";
            int64_t n = sb != 0 ? (int64_t)sb->len : 0;
            if (op == T_SYS_NET_SEND_HEX) {
                char *decoded = t_net_hex_decode(data, &n);
                if (decoded == 0) {
                    t_net_fail("net: tcp_send_hex expects hex digits");
                    return 0;
                }
                data = decoded;
            }
            int64_t sent = 0;
            while (sent < n) {
                int put = send(s, data + sent, (int)(n - sent), 0);
                if (put <= 0) {
                    if (op == T_SYS_NET_SEND_HEX) t_free((void *)data);
                    t_net_fail("net: send failed");
                    if (op == T_SYS_NET_SEND_HEX) t_free((void *)data);
            return (slot_t)sent;
                }
                sent += put;
            }
            return (slot_t)sent;
        }
    }
    else if (op == T_SYS_NET_RECV || op == T_SYS_NET_RECV_HEX) {
        {
            t_u64 s = t_net_lookup(a, TN_STREAM, 0, 1);
            if (!s) return 0;
            int64_t max = (int)b;
            if (max < 1) max = 1;
            if (max > 16777216) max = 16777216;
            char *buf = (char *)t_alloc((t_u64)max + 1);
            if (buf == 0) {
                t_net_fail("net: out of memory");
                return 0;
            }
            int got = recv(s, buf, (int)max, 0);
            if (got < 0) {
                t_free(buf);
                t_net_fail("net: recv failed");
                return 0;
            }
            TStrBuf data = {buf, got, max};
            slot_t result = op == T_SYS_NET_RECV_HEX ?
                t_sys_hex_enc((const unsigned char *)buf, got) : t_utf8_lossy(data);
            t_free(buf);
            return result;
        }
    }
    else if (op == T_SYS_NET_CLOSE) {
        {
            t_net_drop(a);
            return 0;
        }
    }
    else if (op == T_SYS_NET_SET_TIMEOUT) {
        {
            enum TNetKind kind;
            t_u64 s = t_net_lookup(a, TN_ANY, &kind, 1);
            if (!s) return 0;
            if (kind == TN_LISTENER) {
                t_net_handle_error(a, " does not support timeouts");
                return 0;
            }
            unsigned int ms = (int)b > 0 ? (unsigned int)b : 0;
            if (setsockopt(s, T_SOL_SOCKET, T_SO_RCVTIMEO, (const char *)&ms, 4))
                t_net_fail("net: set_timeout failed");
            return 0;
        }
    }
    else if (op == T_SYS_NET_LOCAL_ADDR || op == T_SYS_NET_PEER_ADDR) {
        {
            enum TNetKind kind;
            t_u64 s = t_net_lookup(a, TN_ANY, &kind, 1);
            if (!s) return 0;
            if (kind == TN_LISTENER && op == T_SYS_NET_PEER_ADDR) return t_sys_str("", 0);
            return t_net_addr_str(s, op == T_SYS_NET_PEER_ADDR);
        }
    }
    else if (op == T_SYS_NET_UDP_SEND) {
        {
            t_u64 s = t_net_lookup(a, TN_UDP, 0, 1);
            if (!s) return 0;
            const char *spec = sb != 0 ? sb->data : "";
            const char *data = sc != 0 ? sc->data : "";
            int64_t n = sc != 0 ? (int64_t)sc->len : 0;
            char addr[16];
            int len = 0;
            if (t_net_resolve(spec, T_SOCK_DGRAM, addr, &len) != 0) {
                t_net_fail("net: udp_send cannot resolve address");
                return 0;
            }
            int put = sendto(s, data, (int)n, 0, addr, len);
            if (put < 0) {
                t_net_fail("net: udp_send failed");
                return 0;
            }
            return (slot_t)put;
        }
    }
    else if (op == T_SYS_NET_UDP_RECV) {
        {
            t_u64 s = t_net_lookup(a, TN_UDP, 0, 1);
            if (!s) return 0;
            int64_t max = (int)b;
            if (max < 1) max = 1;
            if (max > 65535) max = 65535;
            char *buf = (char *)t_alloc((t_u64)max + 1);
            if (buf == 0) {
                t_net_fail("net: out of memory");
                return 0;
            }
            char from[16];
            for (int i = 0; i < 16; ++i) {
                from[i] = 0;
            }
            int from_len = 16;
            int got = recvfrom(s, buf, (int)max, 0, from, &from_len);
            if (got < 0 && WSAGetLastError() == T_WSAEMSGSIZE) got = (int)max;
            if (got < 0) {
                t_free(buf);
                t_net_fail("net: udp_recv failed");
                return 0;
            }
            TStrBuf data = {buf, got, max};
            slot_t result = t_utf8_lossy(data);
            t_free(buf);
            return result;
        }
    }
    t_net_fail("net: unknown socket operation");
    return 0;
}

#endif
#include "bytes_runtime.inc"
#include "compress_runtime.inc"

/* As in String::from_utf8_lossy, replace an ill-formed prefix once, not
 * once per continuation byte. A valid prefix ending at EOF is also lossy. */
static slot_t t_utf8_lossy(TStrBuf data) {
    const unsigned char *s = (const unsigned char *)data.d;
    if (bytes_valid_utf8(s, data.len)) return t_sys_str(data.d, data.len);
    TStrBuf out = {0};
    for (int64_t i = 0; i < data.len;) {
        unsigned char lead = s[i];
        if (lead < 0x80) { t_buf_putc(&out, data.d[i++]); continue; }
        int n = lead < 0xc2 || lead > 0xf4 ? 0 : lead < 0xe0 ? 2 : lead < 0xf0 ? 3 : 4;
        int used = 1;
        while (used < n && i + used < data.len) {
            unsigned char c = s[i + used];
            if ((c & 0xc0) != 0x80) break;
            if (used == 1 && ((lead == 0xe0 && c < 0xa0) || (lead == 0xed && c >= 0xa0) ||
                              (lead == 0xf0 && c < 0x90) || (lead == 0xf4 && c >= 0x90))) break;
            ++used;
        }
        if (used == n) t_buf_puts(&out, data.d + i, n);
        else t_buf_puts(&out, "\xef\xbf\xbd", 3);
        i += used;
    }
    slot_t text = t_sys_str(out.d, out.len);
    t_free(out.d);
    return text;
}
#if !defined(_WIN32)
#include "posix_sync.inc"
#include "posix_os.inc"
#include "posix_fs.inc"
#include "posix_net.inc"
#include "posix_server.inc"
#if defined(__linux__) || defined(__APPLE__)
#include "posix_exec.inc"
#endif
#endif

#if defined(_WIN32) && (defined(_M_X64) || defined(__x86_64__))
/* Private typed DLL bridge. The raw Ptr.Resolve ANSI cache in runtime.c is
 * deliberately independent: equal UTF-8/ANSI bytes need not name one DLL. */
extern void *LoadLibraryW(const TWide *name);
extern int FreeLibrary(void *module);
extern void *GetProcAddress(void *module, const char *name);

typedef struct TTypedDll {
    struct TTypedDll *next;
    void *module;
    t_u64 len;
    char name[1];
} TTypedDll;

static void *t_typed_dll_lock;
static TTypedDll *t_typed_dll_cache;

static void *t_typed_dll_find(const char *name, t_u64 len) {
    for (TTypedDll *it = t_typed_dll_cache; it; it = it->next) {
        if (it->len != len) continue;
        t_u64 i = 0;
        while (i < len && name[i] == it->name[i]) ++i;
        if (i == len) return it->module;
    }
    return 0;
}

static void t_typed_dll_write(const char *p, t_u64 len) {
    void *err = GetStdHandle((unsigned long)0xFFFFFFF4); /* STD_ERROR_HANDLE */
    if (!err || err == (void *)(intptr_t)-1) return;
    while (len) {
        unsigned long part = len > 65536 ? 65536 : (unsigned long)len;
        unsigned long written = 0;
        if (!WriteFile(err, p, part, &written, 0) || written == 0 || written > part) return;
        p += written;
        len -= written;
    }
}

#define T_TYPED_DLL_TEXT(s) t_typed_dll_write((s), sizeof(s) - 1)
static void t_typed_dll_os_error(unsigned long code) {
    char digits[10];
    unsigned int at = sizeof(digits);
    do {
        digits[--at] = (char)('0' + code % 10);
        code /= 10;
    } while (code);
    t_typed_dll_write(digits + at, sizeof(digits) - at);
}

static void *t_typed_dll_error(const char *message, t_u64 len) {
    T_TYPED_DLL_TEXT("wang: ffi: ");
    t_typed_dll_write(message, len);
    T_TYPED_DLL_TEXT("\n");
    ExitProcess(1);
    return 0;
}
#define T_TYPED_DLL_FAIL(s) t_typed_dll_error((s), sizeof(s) - 1)

/* The lowering supplies immutable terminated strings plus their exact byte
 * extents. Never infer what to load by scanning for the first zero. Windows
 * pays for conversion only on a cache miss, and never falls back to ACP. */
void *wang_ffi_resolve_typed_utf8(const char *dll, t_u64 dll_len, const char *symbol, t_u64 symbol_len) {
    const t_u64 max_wide = 32766; /* units excluding the final NUL */
    if (!dll || !dll_len || dll_len > 4 * max_wide
        || !symbol || !symbol_len || symbol_len > 0x7fffffffu)
        return T_TYPED_DLL_FAIL("invalid typed DLL name or export length");
    for (t_u64 i = 0; i < dll_len; ++i)
        if (!dll[i]) return T_TYPED_DLL_FAIL("typed DLL name contains NUL");
    for (t_u64 i = 0; i < symbol_len; ++i)
        if (!symbol[i]) return T_TYPED_DLL_FAIL("typed DLL export contains NUL");
    if (dll[dll_len] || symbol[symbol_len])
        return T_TYPED_DLL_FAIL("typed DLL name or export is not terminated");

    AcquireSRWLockExclusive(&t_typed_dll_lock);
    void *module = t_typed_dll_find(dll, dll_len);
    ReleaseSRWLockExclusive(&t_typed_dll_lock);
    if (!module) {
        int count = MultiByteToWideChar(65001, 8 /* MB_ERR_INVALID_CHARS */, dll, (int)dll_len, 0, 0);
        if (count <= 0 || (t_u64)count > max_wide)
            return T_TYPED_DLL_FAIL("invalid UTF-8 typed DLL name or UTF-16 length");
        void *heap = GetProcessHeap();
        if (!heap) return T_TYPED_DLL_FAIL("typed DLL loader could not allocate");
        TWide *wide = (TWide *)HeapAlloc(heap, 0, ((t_u64)count + 1) * sizeof(*wide));
        if (!wide) return T_TYPED_DLL_FAIL("typed DLL loader could not allocate");
        if (MultiByteToWideChar(65001, 8, dll, (int)dll_len, wide, count) != count) {
            HeapFree(heap, 0, wide);
            return T_TYPED_DLL_FAIL("invalid UTF-8 typed DLL name");
        }
        wide[count] = 0;
        TTypedDll *entry = (TTypedDll *)HeapAlloc(heap, 0, sizeof(*entry) + dll_len);
        if (!entry) {
            HeapFree(heap, 0, wide);
            return T_TYPED_DLL_FAIL("typed DLL loader could not allocate");
        }
        t_copy(entry->name, dll, dll_len + 1);
        entry->len = dll_len;
        /* Loading can invoke library code. Never do it with the cache locked. */
        void *loaded = LoadLibraryW(wide);
        unsigned long cause = loaded ? 0 : GetLastError();
        HeapFree(heap, 0, wide);
        if (!loaded) {
            HeapFree(heap, 0, entry);
            T_TYPED_DLL_TEXT("wang: ffi: cannot open library \"");
            t_typed_dll_write(dll, dll_len);
            T_TYPED_DLL_TEXT("\": os error ");
            t_typed_dll_os_error(cause);
            T_TYPED_DLL_TEXT(" (symbol: ");
            t_typed_dll_write(symbol, symbol_len);
            T_TYPED_DLL_TEXT(")\n");
            ExitProcess(1);
            return 0;
        }
        AcquireSRWLockExclusive(&t_typed_dll_lock);
        module = t_typed_dll_find(dll, dll_len);
        if (!module) {
            entry->module = loaded;
            entry->next = t_typed_dll_cache;
            t_typed_dll_cache = entry;
            module = loaded;
            entry = 0; /* process-lifetime owned module and exact byte key */
        }
        ReleaseSRWLockExclusive(&t_typed_dll_lock);
        if (entry) {
            HeapFree(heap, 0, entry);
            FreeLibrary(loaded);
        }
    }
    void *address = GetProcAddress(module, symbol);
    if (!address) {
        T_TYPED_DLL_TEXT("wang: ffi: cannot resolve \x60");
        t_typed_dll_write(symbol, symbol_len);
        T_TYPED_DLL_TEXT("\x60 in library \"");
        t_typed_dll_write(dll, dll_len);
        T_TYPED_DLL_TEXT("\"\n");
        ExitProcess(1);
    }
    return address;
}
#undef T_TYPED_DLL_FAIL
#undef T_TYPED_DLL_TEXT
#endif

/* Boxed Result cell for owned (string / byte[]) payload lanes. The cell is
 * refcounted; payload copies are owned by the cell and freed once on death.
 * Pattern bindings / combinators clone the payload before handing it out. */
typedef struct WangResultBox {
    int64_t strong;
    int64_t tag; /* 0 = Ok, 1 = Err */
    slot_t payload;
} WangResultBox;

int64_t wang_result_new(int64_t tag, slot_t payload) {
    WangResultBox *box = (WangResultBox *)t_alloc(sizeof(WangResultBox));
    if (!box) wang_fail("result allocation failed", 24);
    box->strong = 1;
    box->tag = tag;
    box->payload = payload;
    return (int64_t)(intptr_t)box;
}

int64_t wang_result_retain(int64_t handle) {
    if (handle != 0) {
        WangResultBox *box = (WangResultBox *)(intptr_t)handle;
        box->strong += 1;
    }
    return handle;
}

int64_t wang_result_release(int64_t handle, int64_t free_tag) {
    if (handle == 0) return 0;
    WangResultBox *box = (WangResultBox *)(intptr_t)handle;
    box->strong -= 1;
    if (box->strong > 0) return 0;
    if (box->tag == free_tag && box->payload != 0) {
        TWangStr *payload = (TWangStr *)(intptr_t)box->payload;
        if (payload->data) t_free(payload->data);
        t_free(payload);
    }
    t_free(box);
    return 0;
}

int64_t wang_result_tag(int64_t handle) {
    if (handle == 0) return 1;
    return ((WangResultBox *)(intptr_t)handle)->tag;
}

int64_t wang_result_payload(int64_t handle) {
    if (handle == 0) return 0;
    return ((WangResultBox *)(intptr_t)handle)->payload;
}

int64_t wang_result_clone_payload(slot_t payload) {
    if (payload == 0) return 0;
    TWangStr *src = (TWangStr *)(intptr_t)payload;
    return (int64_t)(intptr_t)t_wstr_new(src->data, (int64_t)src->len);
}
