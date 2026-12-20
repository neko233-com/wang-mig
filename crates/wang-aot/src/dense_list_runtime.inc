/* Private only: the checked Win64 tier owns the descriptor for the entire
 * synchronous scope. Checked callers pass canonical sign-extended int32
 * words; no generic List, erasure, borrow, or foreign caller uses this handle. */
typedef signed int TDenseI32Word;
typedef struct {
    TDenseI32Word *items;
    uint32_t len;
    uint32_t cap;
} TDenseI32;

/* The descriptor is small and uses the shared runtime allocator. Its backing
 * slots have exact lexical ownership and no aliases into storage, so use a
 * reclaimable allocator even when they exceed the runtime's largest bucket.
 * Process-heap slots never enter the Wang allocator or its counters. */
extern void *GetProcessHeap(void);
extern void *HeapAlloc(void *heap, unsigned long flags, uint64_t bytes);
extern void *HeapReAlloc(void *heap, unsigned long flags, void *p, uint64_t bytes);
extern int HeapFree(void *heap, unsigned long flags, void *p);

/* The supported Windows x64 object must compile with these actual widths. */
typedef char TDenseI32WordIsFourBytes[sizeof(TDenseI32Word) == 4 ? 1 : -1];
typedef char TDenseI32DescriptorIsSixteenBytes[sizeof(TDenseI32) == 16 ? 1 : -1];

#define T_DENSE_I32_MAX 2147483647u

/* Checked resource exhaustion reports failure; generic List is unchanged. */
static void t_dense_i32_allocation_failed(void) {
    wang_fail("collection allocation failed", sizeof("collection allocation failed") - 1);
}

int64_t wang_dense_i32_new(void) {
    TDenseI32 *s = (TDenseI32 *)t_alloc(sizeof(TDenseI32));
    if (s == 0) {
        t_dense_i32_allocation_failed();
        return 0;
    }
    s->items = 0;
    s->len = 0;
    s->cap = 0;
    return (int64_t)(intptr_t)s;
}

int64_t wang_dense_i32_len(int64_t h) {
    const TDenseI32 *s = (const TDenseI32 *)(intptr_t)h;
    return s == 0 ? 0 : (int64_t)s->len;
}

int64_t wang_dense_i32_get(int64_t h, int64_t index) {
    const TDenseI32 *s = (const TDenseI32 *)(intptr_t)h;
    if (s == 0 || s->items == 0 || index < 0 || index >= (int64_t)s->len) {
        wang_fail("[E_TRAP_BOUNDS] get index out of bounds", sizeof("[E_TRAP_BOUNDS] get index out of bounds") - 1);
        return 0;
    }
    return (int64_t)s->items[index];
}

void wang_dense_i32_set(int64_t h, int64_t index, int64_t value) {
    TDenseI32 *s = (TDenseI32 *)(intptr_t)h;
    if (s == 0 || s->items == 0 || index < 0 || index >= (int64_t)s->len) {
        wang_fail("[E_TRAP_BOUNDS] set index out of bounds", sizeof("[E_TRAP_BOUNDS] set index out of bounds") - 1);
        return;
    }
    s->items[index] = (TDenseI32Word)value;
}

static int t_dense_i32_grow(TDenseI32 *s) {
    const uint32_t cap = s->cap;
    const uint32_t next = cap == 0 ? 4u
        : (cap <= T_DENSE_I32_MAX / 2u ? cap * 2u : T_DENSE_I32_MAX);
    if (next <= cap) {
        return 0;
    }
    void *heap = GetProcessHeap();
    if (heap == 0) {
        return 0;
    }
    /* A failed HeapReAlloc preserves the old allocation, so publication
     * changes neither the descriptor nor its values until success. */
    uint64_t bytes = (uint64_t)next * sizeof(TDenseI32Word);
    TDenseI32Word *fresh = (TDenseI32Word *)(s->items
        ? HeapReAlloc(heap, 0, s->items, bytes)
        : HeapAlloc(heap, 0, bytes));
    if (fresh == 0) {
        return 0;
    }
    s->items = fresh;
    s->cap = next;
    return 1;
}

void wang_dense_i32_push(int64_t h, int64_t value) {
    TDenseI32 *s = (TDenseI32 *)(intptr_t)h;
    if (s == 0 || s->len >= T_DENSE_I32_MAX || (s->len == s->cap && !t_dense_i32_grow(s))) {
        t_dense_i32_allocation_failed();
        return;
    }
    s->items[s->len] = (TDenseI32Word)value;
    s->len += 1u;
}

void wang_dense_i32_drop(int64_t h) {
    TDenseI32 *s = (TDenseI32 *)(intptr_t)h;
    if (s != 0) {
        TDenseI32Word *items = s->items;
        void *heap = items ? GetProcessHeap() : 0;
        int released = !items || (heap && HeapFree(heap, 0, items));
        t_free(s);
        if (!released) {
            wang_fail("dense list slot release failed", sizeof("dense list slot release failed") - 1);
        }
    }
}

#undef T_DENSE_I32_MAX
